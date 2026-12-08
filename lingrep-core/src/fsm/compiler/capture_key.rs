//! Validating captures referenced by policy projections.
//!
//! Keys, projected tags, and scoped transforms resolve a capture in the
//! definition's lexical scope and check the width their operation requires.
//! This runs after materialization, which supplies each declaration's path
//! and expression. At runtime publication reads the retained span.

use super::diagnostic::DiagnosticSeverity;
use compact_str::CompactString;
use indexmap::IndexMap;

use super::model::ExprTree as _;
use super::model::{
    BoundDefinition, DependencyLayer, ExecutionDefinition, ExecutionEnhancedEndpoint,
    ExecutionExpr, ExecutionGraphBindingDecl, RelationPolarity, SourceRegistry,
};
use super::width::{Width, definition_widths, execution_width};
use super::{Diagnostic, DiagnosticCode, RelatedDiagnosticLocation};
use crate::fsm::policy::{CatalogPolicy, KeyComponent, KeyTarget, PatternPolicy, TagSource};

pub(crate) fn match_projection_errors(
    entries: &IndexMap<CompactString, PatternPolicy>,
    definitions: &[BoundDefinition],
    sources: &SourceRegistry,
) -> Vec<Diagnostic> {
    let kind_errors = definitions.iter().filter_map(|definition| {
        let entry = entries.get(&definition.name)?;
        if entry.key.is_empty() { return None; }
        let lexical_definition = definition.expr().is_none();
        let has_lexical_projection = entry.key.iter().any(|field| matches!(field.target, KeyTarget::LexicalTerm | KeyTarget::LexicalSegments));
        let invalid = if lexical_definition { !has_lexical_projection || entry.key.iter().any(|field| matches!(field.target, KeyTarget::Match | KeyTarget::Capture { .. } | KeyTarget::Count { .. })) } else { has_lexical_projection };
        invalid.then(|| {
            let key = definition.key.as_ref().expect("policy key retains its source");
            let message = if lexical_definition {
                format!("`key:` on lexicon `{}` may contain only `term` and `segments(orth|norm)` projections", definition.name)
            } else {
                format!("`key:` on ordinary pattern `{}` cannot use lexical `term` or `segments(...)` projections", definition.name)
            };
            sources.diagnostic(key.source_span, DiagnosticCode::InvalidPolicyValue, message, DiagnosticSeverity::Error)
        })
    });
    let widths = definition_widths(definitions);
    let width_errors = definitions
        .iter()
        .zip(&widths)
        .filter_map(|(definition, width)| {
            definition.expr()?;
            let entry = entries.get(&definition.name)?;
            let field = entry
                .key
                .iter()
                .find(|field| matches!(field.target, KeyTarget::Match))?;
            (*width != Ok(Width::ONE)).then(|| {
                let key = definition
                    .key
                    .as_ref()
                    .expect("policy key retains its source");
                let mut diagnostic = sources.diagnostic(
                    key.source_span,
                    DiagnosticCode::MultiTokenMatchProjection,
                    format!(
                        "`key:` on `{}` projects `{}` from the whole match, but that definition \
                         is not proven to consume exactly one token",
                        definition.name,
                        field.attribute.pattern_key()
                    ),
                    DiagnosticSeverity::Error,
                );
                if key.inherited {
                    diagnostic = diagnostic.with_related_location(RelatedDiagnosticLocation::new(
                        sources.location(definition.span),
                        format!("definition `{}` inherits this key", definition.name),
                    ));
                }
                diagnostic
            })
        })
        .collect::<Vec<_>>();
    kind_errors.chain(width_errors).collect()
}

/// Reports every policy capture reference that cannot be projected
/// unambiguously.
pub(crate) fn key_projection_errors(
    entries: &mut IndexMap<CompactString, PatternPolicy>,
    execution: &[ExecutionDefinition],
    sources: &SourceRegistry,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for definition in execution {
        let Some(entry) = entries.get_mut(&definition.name) else {
            continue;
        };
        for field in &mut entry.key {
            if let KeyTarget::Count { name } = &field.target {
                if !definition.measures.iter().any(|m| m.name == name) && !definition.relations.iter().any(|relation| matches!(&relation.target, super::model::RelationTarget::Predicate { requirement, .. } if requirement.binding() == Some(name))) {
                    diagnostics.push(error(sources, definition, "key", DiagnosticCode::InvalidPolicyValue, format!("undefined count or measurement `${name}`")));
                }
                continue;
            }
            let KeyTarget::Capture { name, component } = &field.target else {
                continue;
            };
            let graph_declaration =
                definition
                    .graph_bindings
                    .iter()
                    .find(|declaration| match declaration {
                        ExecutionGraphBindingDecl::Node(candidate)
                        | ExecutionGraphBindingDecl::Edge(candidate) => candidate == name,
                    });
            if let Some(declaration) = graph_declaration {
                if *component != crate::fsm::KeyComponent::Sole {
                    diagnostics.push(error(
                        sources,
                        definition,
                        "key",
                        DiagnosticCode::InvalidPolicyValue,
                        format!(
                            "`key:` graph binding `${name}` has no token span, so it cannot use a span component"
                        ),
                    ));
                    continue;
                }
                match declaration {
                    ExecutionGraphBindingDecl::Node(_) => {
                        if !matches!(
                            field.attribute.as_str(),
                            "text" | "lemma" | "upos" | "xpos" | "node.kind" | "node.id"
                        ) && !graph_binding_is_word(definition, name)
                        {
                            diagnostics.push(error(
                                sources,
                                definition,
                                "key",
                                DiagnosticCode::InvalidPolicyValue,
                                format!(
                                    "`key:` graph node `${name}` is not proven to select only words; it can project node.kind, node.id, text, lemma, upos, or xpos, not `{}`",
                                    field.attribute
                                ),
                            ));
                            continue;
                        }
                        field.retarget_graph_node(name.clone());
                    }
                    ExecutionGraphBindingDecl::Edge(_) => {
                        if field.attribute.as_str() != "dep.rel" {
                            diagnostics.push(error(
                                sources,
                                definition,
                                "key",
                                DiagnosticCode::InvalidPolicyValue,
                                format!(
                                    "`key:` enhanced edge `${name}` can project only `rel`, not `{}`",
                                    field.attribute
                                ),
                            ));
                            continue;
                        }
                        field.retarget_graph_edge(name.clone());
                    }
                }
                continue;
            }
            if let Some(path) = check(
                &mut diagnostics,
                sources,
                definition,
                "key",
                &format!("`key:` on `{}`", definition.name),
                name,
                WidthRule::Component(*component),
            ) && binds_by_path(&definition.expr, name)
            {
                field.bind_capture_path(path);
            }
        }
        for step in &mut entry.transform {
            let Some(name) = step.scope.as_deref() else {
                continue;
            };
            if let Some(path) = check(
                &mut diagnostics,
                sources,
                definition,
                "transform",
                &format!("`transform:` scope on `{}`", definition.name),
                name,
                WidthRule::Scope,
            ) && binds_by_path(&definition.expr, name)
            {
                step.scope = Some(path);
            }
        }
        for (tag, source) in &mut entry.tags {
            match source {
                TagSource::Projection { capture, .. } => {
                    if let Some(path) = check(
                        &mut diagnostics,
                        sources,
                        definition,
                        "tags",
                        &format!("`tags:` field `{tag}` on `{}`", definition.name),
                        capture,
                        WidthRule::SingleToken,
                    ) && binds_by_path(&definition.expr, capture)
                    {
                        *capture = path;
                    }
                }
                TagSource::CapturePresence(values) => {
                    for (capture, _) in values {
                        if let Some(path) =
                            definition.expr.descendants().find_map(|node| match node {
                                ExecutionExpr::Capture {
                                    lookup: Some(name),
                                    path,
                                    ..
                                } if name == capture => Some(path.clone()),
                                _ => None,
                            })
                        {
                            if binds_by_path(&definition.expr, capture) {
                                *capture = path;
                            }
                        } else {
                            let hint = capture_scope_hint(&definition.expr, capture);
                            if !hint.is_empty() || capture.contains("::") {
                                diagnostics.push(error(
                                    sources,
                                    definition,
                                    "tags",
                                    DiagnosticCode::CaptureOutOfScope,
                                    format!(
                                        "`tags:` field `{tag}` cannot resolve `${capture}`.{hint}"
                                    ),
                                ));
                            }
                        }
                    }
                }
                TagSource::Static(_) => {}
            }
        }
    }
    diagnostics
}

fn binds_by_path(expr: &ExecutionExpr, name: &str) -> bool {
    name.contains("::")
        || expr.descendants().any(|node| {
            matches!(node, ExecutionExpr::Capture { lookup, name: capture, .. }
            if capture == name && lookup.as_deref() != Some(name))
        })
}

pub(super) fn capture_scope_hint(expr: &ExecutionExpr, name: &str) -> String {
    let candidates: Vec<_> = expr
        .descendants()
        .filter_map(|node| match node {
            ExecutionExpr::Capture {
                name: capture,
                path,
                ..
            } if capture == name => Some(path.as_str()),
            _ => None,
        })
        .collect();
    if candidates.is_empty() {
        String::new()
    } else {
        format!(
            " Included captures are private ({}). Name the inclusion with `@Definition::instance` and refer to `$instance::{name}`.",
            candidates.join(", ")
        )
    }
}

/// Checks one `$capture` reference written at `site`, under metadata `key`.
///
/// `site` is the declaration named as the author wrote it, because the two
/// callers are otherwise indistinguishable in the message and telling a `tags:`
/// author about `key:` is worse than saying nothing. `key` is the metadata key
/// the reference is written inside, which is where the diagnostic points; the
/// two differ because a `tags:` site also names the tag field, and one key
/// carries every field.
fn check(
    diagnostics: &mut Vec<Diagnostic>,
    sources: &SourceRegistry,
    definition: &ExecutionDefinition,
    key: &str,
    site: &str,
    name: &str,
    rule: WidthRule,
) -> Option<CompactString> {
    let mut by_id = std::collections::BTreeMap::new();
    for node in definition.expr.descendants() {
        if let ExecutionExpr::Capture {
            id,
            lookup: Some(capture),
            path,
            expr,
            ..
        } = node
            && capture == name
        {
            let width = max_width(expr, &definition.expr);
            by_id
                .entry(*id)
                .and_modify(|occurrence: &mut Occurrence| {
                    occurrence.max_width = occurrence
                        .max_width
                        .zip(width)
                        .map(|(left, right)| left.max(right));
                })
                .or_insert_with(|| Occurrence {
                    path: path.clone(),
                    max_width: width,
                });
        }
    }
    let mut occurrences: Vec<_> = by_id.into_values().collect();
    match occurrences.as_slice() {
        [] => diagnostics.push(error(
            sources,
            definition,
            key,
            DiagnosticCode::AmbiguousCaptureReference,
            format!(
                "{site} references `${name}`, which is not a capture in this scope.{}",
                capture_scope_hint(&definition.expr, name)
            ),
        )),
        [occurrence] => {
            if let Some(refusal) = width_refusal(rule, occurrence) {
                diagnostics.push(error(
                    sources,
                    definition,
                    key,
                    DiagnosticCode::MultiTokenCaptureProjection,
                    format!(
                        "{site} projects an attribute off `${name}`, which can cover {} — \
                         {refusal}",
                        match occurrence.max_width {
                            None => "any number of tokens".to_owned(),
                            Some(0) => "no token".to_owned(),
                            Some(width) => format!("up to {width} tokens"),
                        }
                    ),
                ));
            }
        }
        many => diagnostics.push(error(
            sources,
            definition,
            key,
            DiagnosticCode::AmbiguousCaptureReference,
            format!(
                "{site} references `${name}`, which expands to {} captures ({}) — the reference \
                 does not say which",
                many.len(),
                many.iter()
                    .map(|occurrence| format!("`{}`", occurrence.path))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
    if occurrences.len() == 1 {
        occurrences.pop().map(|occurrence| occurrence.path)
    } else {
        None
    }
}

/// How many of a capture's tokens the site that referenced it can read.
#[derive(Clone, Copy)]
enum WidthRule {
    /// `key:`, whose component selects which reading of a wide capture is used.
    Component(KeyComponent),
    /// `tags:` form (c), which reads one token and has no syntax for more.
    ///
    /// Distinct from `Component(KeyComponent::Sole)` so that the rejection
    /// does not offer `{first|last|span}`, which `tags:` does not accept.
    SingleToken,
    /// A `transform:` `scope:`, which names a span to rewrite rather than a
    /// value to read. Any nonzero width is accepted: a zero-width scope would
    /// make every operation in the step a no-op.
    Scope,
}

fn width_refusal(rule: WidthRule, occurrence: &Occurrence) -> Option<&'static str> {
    match rule {
        WidthRule::Component(KeyComponent::Sole) | WidthRule::SingleToken
            if occurrence.max_width == Some(1) =>
        {
            None
        }
        WidthRule::Component(KeyComponent::Sole) => Some(
            "a bare key field needs exactly one token — write `{first: attr}`, `{last: attr}` or \
             `{span: attr}` to say which reading is meant",
        ),
        WidthRule::SingleToken => Some(
            "a tag projection reads one token, so the capture it names must cover exactly one; \
             narrow the capture, or annotate with a capture-presence mapping instead",
        ),
        WidthRule::Component(_) if occurrence.max_width == Some(0) => {
            Some("a projection needs a token to read, and this capture has none")
        }
        WidthRule::Scope if occurrence.max_width == Some(0) => Some(
            "a transform scope needs a token to rewrite, and this capture has none — every \
             operation confined to it would do nothing",
        ),
        WidthRule::Component(_) | WidthRule::Scope => None,
    }
}

struct Occurrence {
    path: CompactString,
    /// `None` when unbounded.
    max_width: Option<usize>,
}

/// The most tokens `expr` inside definition body `root` can consume, or
/// `None` when unbounded or overflowing.
pub(super) fn max_width(expr: &ExecutionExpr, root: &ExecutionExpr) -> Option<usize> {
    execution_width(expr, root).ok().and_then(|width| width.max)
}

fn key_error(
    sources: &SourceRegistry,
    definition: &ExecutionDefinition,
    code: DiagnosticCode,
    message: String,
) -> Diagnostic {
    let Some(key) = &definition.key else {
        return sources.diagnostic(definition.span, code, message, DiagnosticSeverity::Error);
    };
    let mut diagnostic =
        sources.diagnostic(key.source_span, code, message, DiagnosticSeverity::Error);
    if key.inherited {
        diagnostic = diagnostic.with_related_location(RelatedDiagnosticLocation::new(
            sources.location(definition.span),
            format!("definition `{}` inherits this key", definition.name),
        ));
    }
    diagnostic
}

/// Reports at the metadata key that carried the offending capture reference.
///
/// These diagnostics were built at `0..0` — no span at all — because metadata
/// was an opaque line with nothing to point at. The reference is written
/// inside a `key:` or `tags:` value, so that key is where it is reported.
fn error(
    sources: &SourceRegistry,
    definition: &ExecutionDefinition,
    key: &str,
    code: DiagnosticCode,
    message: String,
) -> Diagnostic {
    if key == "key" {
        return key_error(sources, definition, code, message);
    }
    let label = sources.source_label(definition.source);
    let Some(entry) = definition.metadata.get(key) else {
        return Diagnostic::error_with_source_label(code, label, 0..0, message, 1, 1);
    };
    sources.diagnostic(entry.span, code, message, DiagnosticSeverity::Error)
}

fn graph_binding_is_word(definition: &ExecutionDefinition, name: &str) -> bool {
    definition.enhanced_relations.iter().any(|relation| {
        relation.polarity == RelationPolarity::Positive
            && [&relation.head, &relation.dependent].iter().any(|endpoint| {
                let ExecutionEnhancedEndpoint::Graph { name: candidate, predicates } = endpoint else {
                    return false;
                };
                candidate == name
                    && (relation.layer == DependencyLayer::Basic
                        || !predicates.is_empty() && predicates.iter().all(|branch| {
                            branch.iter().any(|atom| {
                                !atom.complement && atom.attr.as_str() == "node.kind"
                                    && matches!(&atom.value, crate::fsm::AttrValueType::Single(value) if value == "word")
                            })
                        }))
            })
    })
}

/// One field of a local key whose attribute can be replaced at its original UTF-8 byte range.
///
/// A field is editable when it projects `text`, `lemma` or `norm` from a
/// statically single-token capture or from a graph node proven to be a word.
/// Inherited keys, span components, whole-match fields, other attributes and
/// graph nodes that may be empty have no descriptor, so they stay editable only
/// in the source.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CaptureKeyEdit {
    pub definition: String,
    pub published_name: String,
    /// Zero-based position of this field in the definition's `key:` list.
    pub field: usize,
    pub capture: String,
    pub attribute: String,
    pub attributes: [&'static str; 3],
    pub source_name: std::sync::Arc<str>,
    pub byte_range: std::ops::Range<usize>,
}

pub(crate) fn editable_capture_keys(
    policy: &CatalogPolicy,
    definitions: &[ExecutionDefinition],
    sources: &SourceRegistry,
) -> Vec<CaptureKeyEdit> {
    let attributes = ["text", "lemma", "norm"];
    definitions
        .iter()
        .filter_map(|definition| {
            let key = definition.key.as_ref().filter(|key| !key.inherited)?;
            let fields = &policy.get(&definition.name)?.key;
            Some(
                fields
                    .iter()
                    .zip(&key.attribute_spans)
                    .enumerate()
                    .filter_map(move |(index, (field, span))| {
                        let name = match &field.target {
                            KeyTarget::Capture {
                                name,
                                component: KeyComponent::Sole,
                            } => name,
                            KeyTarget::GraphNode { name }
                                if graph_binding_is_word(definition, name) =>
                            {
                                name
                            }
                            _ => return None,
                        };
                        if !attributes.contains(&field.attribute.as_str()) {
                            return None;
                        }
                        let span = (*span)?;
                        Some(CaptureKeyEdit {
                            definition: definition.name.to_string(),
                            published_name: policy.published_name(&definition.name).to_owned(),
                            field: index,
                            capture: name.to_string(),
                            attribute: field.attribute.to_string(),
                            attributes,
                            source_name: sources.source_label(span.source()),
                            byte_range: span.byte_range().start as usize
                                ..span.byte_range().end as usize,
                        })
                    }),
            )
        })
        .flatten()
        .collect()
}
