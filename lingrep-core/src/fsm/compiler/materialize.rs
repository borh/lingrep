use super::diagnostic::DiagnosticSeverity;
use compact_str::CompactString;
use std::collections::{BTreeMap, BTreeSet};

use super::diagnostic::{CompileError, Diagnostic, DiagnosticCode, EndpointRepair};
use super::limits::CompileLimits;
use super::model::ExprTree as _;
use super::model::{
    BoundAnnotationConstraint, BoundExpr, BoundProgram, CaptureDeclId, CaptureId,
    ExecutionDefinition, ExecutionExpr, ExecutionRoute, NamedAnnotationConstraint,
    ParsedSpanOperand, RelationLabels, RelationPropertyTest, RelationTarget, SourceSpan,
    SpanOperand, SpanPosition,
};

pub(crate) fn materialize_program(
    bound: &BoundProgram,
    limits: &CompileLimits,
    assertion_occurrences: &super::assertion::OccurrenceSites,
) -> Result<Box<[ExecutionDefinition]>, CompileError> {
    materialize_for_inspection(
        bound,
        limits,
        assertion_occurrences,
        super::InspectionPlan::default(),
    )
}

pub(crate) fn materialize_for_inspection(
    bound: &BoundProgram,
    limits: &CompileLimits,
    assertion_occurrences: &super::assertion::OccurrenceSites,
    inspection: super::InspectionPlan,
) -> Result<Box<[ExecutionDefinition]>, CompileError> {
    let mut output = Vec::new();
    for definition in &bound.definitions {
        let mut state = Materializer {
            witnesses: inspection.witnesses.records(),
            origin: definition.span,
            branch: 0,
            bound,
            limits,
            visits: 0,
            owned_bytes: 0,
            next_capture: 0,
            assertion_occurrences,
        };
        if !definition.is_ordinary_pattern() {
            if let Some(entry) = ["within_span", "span_dependency"]
                .iter()
                .find_map(|key| definition.metadata.get(*key))
            {
                return Err(state.at(
                    entry.span,
                    DiagnosticCode::InvalidPolicyValue,
                    "span constraints require an emitting pattern",
                ));
            }
            continue;
        }
        let path = definition.name.clone();
        let expr = state.expand(
            definition
                .expr()
                .expect("ordinary patterns have expressions"),
            &path,
            CaptureScope::Local,
            &mut InclusionBindings::default(),
        )?;
        let (enhanced_relations, node_constraints, graph_bindings) = state
            .resolve_enhanced_relations(
                definition.enhanced_relations(),
                definition.node_constraints(),
                &expr,
            )?;
        let relations = state.resolve_relations(definition, &expr, &graph_bindings)?;
        for relation in &relations {
            if let RelationTarget::Predicate {
                requirement, span, ..
            } = &relation.target
                && let Some(name) = requirement.binding()
                && graph_bindings.iter().any(|decl| match decl {
                    super::model::ExecutionGraphBindingDecl::Node(other)
                    | super::model::ExecutionGraphBindingDecl::Edge(other) => other == name,
                })
            {
                return Err(state.at(
                    *span,
                    DiagnosticCode::EnhancedGraphBindingDuplicate,
                    &format!("duplicate count binding `${name}`"),
                ));
            }
        }
        use super::model::{ExecutionGraphBindingDecl, MeasureSource, NamedMeasure};
        let mut names = BTreeSet::new();
        let mut captures = BTreeMap::new();
        let has_document_bindings = definition
            .annotation_constraints()
            .iter()
            .any(|constraint| constraint.document_bindings().next().is_some());
        if !definition.measures.is_empty() || has_document_bindings {
            collect_capture_names(&expr, &mut captures);
            names.extend(captures.keys().copied());
            names.extend(graph_bindings.iter().map(|b| match b {
                ExecutionGraphBindingDecl::Node(n) | ExecutionGraphBindingDecl::Edge(n) => {
                    n.as_str()
                }
            }));
            names.extend(relations.iter().filter_map(|r| match &r.target {
                RelationTarget::Predicate { requirement, .. } => {
                    requirement.binding().map(CompactString::as_str)
                }
                _ => None,
            }));
        }
        for constraint in definition.annotation_constraints() {
            for name in constraint.document_bindings() {
                if !names.insert(name.as_str()) {
                    return Err(state.at(
                        annotation_source(constraint).unwrap_or(definition.span),
                        DiagnosticCode::EnhancedGraphBindingDuplicate,
                        &format!("duplicate document relation binding `${name}`"),
                    ));
                }
            }
        }
        let mut measures = Vec::new();
        for m in &definition.measures {
            if !names.insert(m.name.as_str()) {
                return Err(state.at(
                    m.span,
                    DiagnosticCode::EnhancedGraphBindingDuplicate,
                    &format!("duplicate measurement binding `${}`", m.name),
                ));
            }
            let mut bytes =
                size_of::<super::model::ExecutionMeasure>().saturating_add(m.name.len());
            if let Some(test) = m.source.test() {
                let label = bound.sources.source_label(m.span.source());
                for predicate in test {
                    bytes =
                        bytes.saturating_add(super::nfa::predicate_owned_bytes(predicate, &label)?);
                }
            }
            if let MeasureSource::Links {
                labels: RelationLabels::Listed(labels),
                ..
            } = &m.source
            {
                for label in labels {
                    bytes =
                        bytes.saturating_add(std::mem::size_of_val(label) + label.charged_bytes());
                }
            }
            if let MeasureSource::Tree(super::model::TreeLayer::Span(kind), _)
            | MeasureSource::Depth(super::model::TreeLayer::Span(kind), _) = &m.source
            {
                bytes = bytes.saturating_add(kind.len());
            }
            state.owned_bytes = state.owned_bytes.saturating_add(bytes);
            if state.owned_bytes > limits.max_generated_owned_bytes() {
                return Err(state.at(
                    m.span,
                    DiagnosticCode::LimitExceeded,
                    "occurrence measurements exceed the generated owned byte limit",
                ));
            }
            let source = match &m.source {
                MeasureSource::Tree(l, s) => MeasureSource::Tree(l.clone(), *s),
                MeasureSource::Depth(l, c) => MeasureSource::Depth(
                    l.clone(),
                    state.resolve_operand("measure", &expr, &captures, c, m.span)?,
                ),
                MeasureSource::Words(t) => MeasureSource::Words(t.clone()),
                MeasureSource::Links { head, labels, test } => MeasureSource::Links {
                    head: state.resolve_operand("measure", &expr, &captures, head, m.span)?,
                    labels: labels.clone(),
                    test: test.clone(),
                },
            };
            measures.push(NamedMeasure {
                name: m.name.clone(),
                span: m.span,
                reducer: m.reducer,
                source,
            });
        }
        output.push(ExecutionDefinition {
            inspection,
            measures: measures.into_boxed_slice(),
            interpretation: state.interpretation(definition.interpretation.as_ref(), &expr)?,
            annotation_constraints: state.annotation_constraints(
                &definition.metadata,
                definition.annotation_constraints(),
                &expr,
                definition.span,
            )?,
            name: definition.name.clone(),
            expr,
            route: ExecutionRoute::Dense,
            relations,
            enhanced_relations,
            node_constraints,
            graph_bindings,
            metadata: definition.metadata.clone(),
            key: definition.key.clone(),
            source: definition.source,
            span: definition.span,
        });
    }
    Ok(output.into_boxed_slice())
}

/// A capture name, or `None` for the whole match, with the span position and
/// label it must satisfy.
pub(super) type AnnotatedSpanOperand = (Option<CompactString>, SpanPosition, Option<String>);

/// One `within_span` or `span_dependency` constraint before capture resolution.
pub(super) struct AnnotatedSpanPath {
    pub(super) kind: String,
    /// Governor first, the operand order of
    /// [`ParsedAnnotationConstraint`](super::model::ParsedAnnotationConstraint).
    pub(super) operands: Vec<AnnotatedSpanOperand>,
    /// The annotation entry that declared the constraint.
    pub(super) span: SourceSpan,
}

/// Reads the span constraints that a definition's `within_span` and
/// `span_dependency` annotations declare.
///
/// # Errors
///
/// Returns the entry's span and a message for a value that is not one of the
/// documented forms.
pub(super) fn annotated_span_paths(
    metadata: &super::model::Metadata,
) -> Result<Vec<AnnotatedSpanPath>, (SourceSpan, String)> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Within {
        kind: String,
        label: Option<String>,
        capture: Option<CompactString>,
        #[serde(default)]
        position: SpanPosition,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Dependency {
        kind: String,
        governor: CompactString,
        dependent: CompactString,
    }

    let mut constraints = Vec::new();
    for key in ["within_span", "span_dependency"] {
        let Some(entry) = metadata.get(key) else {
            continue;
        };
        let span = entry.span;
        let invalid = |message: &str| (span, format!("invalid `{key}`: {message}"));
        if key == "span_dependency" && !entry.value.is_object() {
            let paths = match entry.value.as_array() {
                Some(paths) if paths.is_empty() => {
                    return Err(invalid("expected at least one path"));
                }
                Some(paths) => paths.as_slice(),
                None => std::slice::from_ref(&entry.value),
            };
            for path in paths {
                let path = path
                    .as_str()
                    .ok_or_else(|| invalid("expected a quoted span path"))?;
                let (kind, operands) = parse_span_path(path).map_err(invalid)?;
                constraints.push(AnnotatedSpanPath {
                    kind,
                    operands,
                    span,
                });
            }
            continue;
        }
        let (kind, operands) = if key == "within_span" {
            let within = if let Some(kind) = entry.value.as_str() {
                Within {
                    kind: kind.into(),
                    label: None,
                    capture: None,
                    position: SpanPosition::default(),
                }
            } else {
                serde_json::from_value(entry.value.clone()).map_err(|e| invalid(&e.to_string()))?
            };
            if within.kind.is_empty() {
                return Err(invalid("kind must be nonempty"));
            }
            (
                within.kind,
                vec![(within.capture, within.position, within.label)],
            )
        } else {
            let edge: Dependency =
                serde_json::from_value(entry.value.clone()).map_err(|e| invalid(&e.to_string()))?;
            if edge.kind.is_empty() || edge.governor == edge.dependent {
                return Err(invalid(
                    "a dependency requires a kind and two distinct captures",
                ));
            }
            (
                edge.kind,
                vec![
                    (Some(edge.governor), SpanPosition::Inside, None),
                    (Some(edge.dependent), SpanPosition::Inside, None),
                ],
            )
        };
        constraints.push(AnnotatedSpanPath {
            kind,
            operands,
            span,
        });
    }
    Ok(constraints)
}

fn parse_span_path(path: &str) -> Result<(String, Vec<AnnotatedSpanOperand>), &'static str> {
    let (kind, chain) = path
        .split_once(':')
        .ok_or("expected 'kind: $capture -> $capture'")?;
    let kind = kind.trim();
    if kind.is_empty() {
        return Err("kind must be nonempty");
    }
    let mut operands = Vec::new();
    for operand in chain.split("->") {
        let (selector, label) = match operand.split_once('@') {
            Some((selector, label)) => (selector, Some(label.trim())),
            None => (operand, None),
        };
        if label == Some("") {
            return Err("expected a label after @");
        }
        let label = label.map(str::to_owned);
        let (name, position) = selector.split_once('.').unwrap_or((selector, "inside"));
        let position = match position.trim() {
            "inside" => SpanPosition::Inside,
            "whole" => SpanPosition::Whole,
            "head" => SpanPosition::Head,
            _ => return Err("expected .inside, .whole or .head"),
        };
        let name = name
            .trim()
            .strip_prefix('$')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or("each path operand must name a $capture")?;
        operands.push((Some(name.into()), position, label));
    }
    Ok((kind.to_owned(), operands))
}

#[derive(Clone, Copy)]
enum CaptureScope<'a> {
    Local,
    Instance(&'a str),
    Private,
}

struct Materializer<'a> {
    witnesses: bool,
    origin: SourceSpan,
    branch: usize,
    bound: &'a BoundProgram,
    limits: &'a CompileLimits,
    visits: usize,
    owned_bytes: usize,
    next_capture: u32,
    assertion_occurrences: &'a super::assertion::OccurrenceSites,
}

fn annotation_source(constraint: &NamedAnnotationConstraint) -> Option<SourceSpan> {
    match constraint {
        NamedAnnotationConstraint::Alternate {
            capture: (_, source),
            ..
        } => Some(*source),
        _ => constraint
            .span_operands()
            .first()
            .map(|operand| operand.source),
    }
}

fn annotation_owned_bytes(constraint: &NamedAnnotationConstraint) -> usize {
    let bytes = match constraint {
        NamedAnnotationConstraint::SpanPath {
            kind,
            nodes,
            parent_label,
        } => kind
            .len()
            .saturating_add(parent_label.as_ref().map_or(0, String::len))
            .saturating_add(
                nodes
                    .len()
                    .saturating_mul(std::mem::size_of::<SpanOperand>()),
            ),
        NamedAnnotationConstraint::Alternate { properties, .. } => {
            property_bytes(properties, |test| test.value.len())
        }
        NamedAnnotationConstraint::Relation { filter, .. } => filter
            .label
            .as_ref()
            .map_or(0, String::len)
            .saturating_add(property_bytes(
                &filter.properties,
                RelationPropertyTest::string_bytes,
            )),
        NamedAnnotationConstraint::SharedEntity { .. } => 0,
    };
    let bytes = constraint.document_bindings().map(CompactString::len).fold(
        std::mem::size_of::<BoundAnnotationConstraint>().saturating_add(bytes),
        usize::saturating_add,
    );
    constraint
        .span_operands()
        .iter()
        .fold(bytes, |bytes, operand| {
            bytes
                .saturating_add(operand.label.as_ref().map_or(0, String::len))
                .saturating_add(operand.incoming_label.as_ref().map_or(0, String::len))
                .saturating_add(property_bytes(&operand.properties, |test| {
                    test.value.owned_bytes().unwrap_or(usize::MAX)
                }))
        })
}

fn property_bytes<T>(properties: &[T], string_bytes: impl Fn(&T) -> usize) -> usize {
    properties
        .iter()
        .map(string_bytes)
        .fold(std::mem::size_of_val(properties), usize::saturating_add)
}

#[derive(Default)]
struct InclusionBindings {
    references: BTreeMap<CompactString, usize>,
    captures: BTreeMap<CaptureDeclId, CaptureId>,
}

use super::model::WitnessSite;
impl Materializer<'_> {
    fn witness(
        &mut self,
        expr: ExecutionExpr,
        path: &str,
        label: String,
        witness: WitnessSite,
        span: SourceSpan,
    ) -> Result<ExecutionExpr, CompileError> {
        let id = CaptureId::new(self.next_capture);
        self.next_capture = self
            .next_capture
            .checked_add(1)
            .ok_or_else(|| self.limit("capture identity overflowed"))?;
        let name = CompactString::from(label);
        let path = CompactString::from(format!("{path}/{name}:{}", id.index()));
        self.owned_bytes = self.owned_bytes.saturating_add(
            path.len() + name.len() + size_of::<ExecutionExpr>() + size_of::<WitnessSite>(),
        );
        if self.owned_bytes > self.limits.max_generated_owned_bytes() {
            return Err(self.limit("witnesses exceed the generated-owned-byte limit"));
        }
        Ok(ExecutionExpr::Capture {
            witness: Some(Box::new(witness)),
            id,
            name,
            path,
            lookup: None,
            span,
            expr: Box::new(expr),
        })
    }
    fn expand(
        &mut self,
        expr: &BoundExpr,
        path: &CompactString,
        scope: CaptureScope<'_>,
        bindings: &mut InclusionBindings,
    ) -> Result<ExecutionExpr, CompileError> {
        self.visits = self
            .visits
            .checked_add(1)
            .ok_or_else(|| self.limit("expansion work overflowed"))?;
        if self.visits > self.limits.max_expansion_work() {
            return Err(self.limit("lingrep patterns program exceeds the expansion work limit"));
        }
        let expanded = match expr {
            BoundExpr::Token(predicate) => ExecutionExpr::Token(predicate.clone()),
            BoundExpr::ValueTest {
                name: _,
                slot,
                predicate,
                attribute,
                span,
            } => ExecutionExpr::ValueTest {
                slot: *slot,
                predicate: predicate.clone(),
                attribute: attribute.clone(),
                span: *span,
            },
            BoundExpr::Assertion(assertion) => ExecutionExpr::Assertion(assertion.clone()),
            BoundExpr::Lookaround(lookaround) => {
                if let Some(predicate) = lookaround.specialized_previous_token() {
                    ExecutionExpr::Assertion(crate::fsm::PositionAssertion::PreviousToken(
                        predicate.clone(),
                    ))
                } else {
                    let occurrence = *self
                        .assertion_occurrences
                        .get(&std::ptr::from_ref(lookaround))
                        .expect("general lookaround occurrence is compiled before materialization");
                    ExecutionExpr::Assertion(crate::fsm::PositionAssertion::Lookaround(occurrence))
                }
            }
            BoundExpr::Sequence(expressions) => ExecutionExpr::Sequence(
                expressions
                    .iter()
                    .map(|expr| self.expand(expr, path, scope, bindings))
                    .collect::<Result<Vec<_>, _>>()?
                    .into_boxed_slice(),
            ),
            BoundExpr::Alternation(expressions) => {
                self.branch += 1;
                let site = self.branch;
                ExecutionExpr::Alternation(
                    expressions
                        .iter()
                        .enumerate()
                        .map(|(index, expr)| {
                            let arm = self.expand(expr, path, scope, bindings)?;
                            if self.witnesses {
                                self.witness(
                                    arm,
                                    path,
                                    format!("|{site}.{}", index + 1),
                                    WitnessSite::Branch,
                                    self.origin,
                                )
                            } else {
                                Ok(arm)
                            }
                        })
                        .collect::<Result<Vec<_>, _>>()?
                        .into_boxed_slice(),
                )
            }
            BoundExpr::Intersection { operands, span } => ExecutionExpr::Intersection {
                operands: operands
                    .iter()
                    .map(|expr| self.expand(expr, path, scope, bindings))
                    .collect::<Result<Vec<_>, _>>()?
                    .into_boxed_slice(),
                span: *span,
            },
            BoundExpr::AnyOrder { operands, span } => ExecutionExpr::AnyOrder {
                operands: operands
                    .iter()
                    .map(|expr| self.expand(expr, path, scope, bindings))
                    .collect::<Result<Vec<_>, _>>()?
                    .into_boxed_slice(),
                span: *span,
            },
            BoundExpr::Repeat { expr, min, max } => ExecutionExpr::Repeat {
                expr: Box::new({
                    let body = self.expand(expr, path, scope, bindings)?;
                    if self.witnesses {
                        self.witness(
                            body,
                            path,
                            "iteration".into(),
                            WitnessSite::Iteration,
                            self.origin,
                        )?
                    } else {
                        body
                    }
                }),
                min: *min,
                max: *max,
            },
            BoundExpr::Capture {
                declaration,
                name,
                expr,
                span,
            } => {
                let id = if let Some(&id) = bindings.captures.get(declaration) {
                    id
                } else {
                    let id = CaptureId::new(self.next_capture);
                    self.next_capture = self.next_capture.checked_add(1).ok_or_else(|| {
                        self.at(
                            *span,
                            DiagnosticCode::LimitExceeded,
                            "capture identity overflowed",
                        )
                    })?;
                    bindings.captures.insert(*declaration, id);
                    id
                };
                let display = CompactString::from(format!("{path}/{name}"));
                self.owned_bytes = self
                    .owned_bytes
                    .checked_add(display.len())
                    .ok_or_else(|| self.limit("generated owned bytes overflowed"))?;
                if self.owned_bytes > self.limits.max_generated_owned_bytes() {
                    return Err(self.at(
                        *span,
                        DiagnosticCode::LimitExceeded,
                        "lingrep patterns program exceeds the generated-owned-byte limit",
                    ));
                }
                ExecutionExpr::Capture {
                    witness: None,
                    id,
                    name: name.clone(),
                    lookup: match scope {
                        CaptureScope::Local => Some(name.clone()),
                        CaptureScope::Instance(instance) => {
                            let qualified = CompactString::from(format!("{instance}::{name}"));
                            self.owned_bytes = self.owned_bytes.saturating_add(qualified.len());
                            if self.owned_bytes > self.limits.max_generated_owned_bytes() {
                                return Err(self.at(
                                    *span,
                                    DiagnosticCode::LimitExceeded,
                                    "lingrep patterns program exceeds the generated-owned-byte limit",
                                ));
                            }
                            Some(qualified)
                        }
                        CaptureScope::Private => None,
                    },
                    path: display,
                    span: *span,
                    expr: Box::new(self.expand(expr, path, scope, bindings)?),
                }
            }
            BoundExpr::SameAs {
                declaration,
                projection,
                span,
            } => ExecutionExpr::SameAs {
                capture: *bindings
                    .captures
                    .get(declaration)
                    .expect("definite assignment guarantees a materialized capture"),
                projection: projection.clone(),
                span: *span,
            },
            BoundExpr::Definition {
                id,
                instance,
                exports,
                span,
            } => {
                let definition = &self.bound.definitions[id.index()];
                let name = super::parameters::authored_name(&definition.name);
                let count = bindings.references.entry(name.into()).or_default();
                *count = count.checked_add(1).ok_or_else(|| {
                    self.at(
                        *span,
                        DiagnosticCode::LimitExceeded,
                        "fragment occurrence overflowed",
                    )
                })?;
                let nested_path = CompactString::from(format!("{path}/{name}#{count}"));
                self.owned_bytes = self
                    .owned_bytes
                    .checked_add(nested_path.len())
                    .ok_or_else(|| self.limit("generated owned bytes overflowed"))?;
                let mut nested_bindings = InclusionBindings::default();
                let nested_scope = match (scope, instance.as_deref()) {
                    (CaptureScope::Local, Some(instance)) => CaptureScope::Instance(instance),
                    _ => CaptureScope::Private,
                };
                let owner = std::mem::replace(&mut self.origin, definition.span);
                let expanded = self.expand(
                    definition.expr().expect("lexicon references are rejected"),
                    &nested_path,
                    nested_scope,
                    &mut nested_bindings,
                )?;
                self.origin = owner;
                for export in exports {
                    let capture = nested_bindings.captures[&export.source];
                    bindings.captures.insert(export.destination, capture);
                }
                if self.witnesses {
                    return self.witness(
                        expanded,
                        &nested_path,
                        format!("@{name}"),
                        WitnessSite::Inclusion,
                        *span,
                    );
                }
                expanded
            }
        };
        if !self.witnesses {
            return Ok(expanded);
        }
        let (label, site) = match expr {
            BoundExpr::ValueTest {
                name, attribute, ..
            } => (
                format!("?{name}:{}", attribute.as_str()),
                WitnessSite::Variable(attribute.clone()),
            ),
            BoundExpr::Lookaround(test) => {
                use super::model::{LookDirection, LookPolarity};
                let direction = match test.direction {
                    LookDirection::PrecededBy => "preceded_by",
                    LookDirection::FollowedBy => "followed_by",
                };
                let negative = test.polarity == LookPolarity::Negative;
                let occurrence = match &expanded {
                    ExecutionExpr::Assertion(crate::fsm::PositionAssertion::Lookaround(id))
                        if !negative =>
                    {
                        Some(*id)
                    }
                    _ => None,
                };
                let previous = matches!(
                    expanded,
                    ExecutionExpr::Assertion(crate::fsm::PositionAssertion::PreviousToken(_))
                );
                let reverse = test.direction == LookDirection::PrecededBy;
                (
                    format!("{}{direction}", if negative { "!" } else { "" }),
                    WitnessSite::Assertion {
                        reverse,
                        occurrence,
                        previous,
                    },
                )
            }
            BoundExpr::Assertion(crate::fsm::PositionAssertion::SentenceStart) => (
                "sentence_start".into(),
                WitnessSite::Assertion {
                    reverse: false,
                    occurrence: None,
                    previous: false,
                },
            ),
            BoundExpr::Assertion(crate::fsm::PositionAssertion::SentenceEnd) => (
                "sentence_end".into(),
                WitnessSite::Assertion {
                    reverse: false,
                    occurrence: None,
                    previous: false,
                },
            ),
            _ => return Ok(expanded),
        };
        let span = match expr {
            BoundExpr::ValueTest { span, .. } => *span,
            BoundExpr::Lookaround(test) => test.span,
            _ => self.origin,
        };
        self.witness(expanded, path, label, site, span)
    }

    fn interpretation(
        &mut self,
        parsed: Option<&super::model::ParsedInterpretation>,
        expr: &ExecutionExpr,
    ) -> Result<Option<Box<super::model::InterpretationRecipe>>, CompileError> {
        use super::model::InterpretationRecipe;
        let Some(parsed) = parsed else {
            return Ok(None);
        };
        if let Some(first) = parsed.captures.values().next()
            && !supports_interpretation(expr)
        {
            return Err(self.at(first.span, DiagnosticCode::InvalidInterpretation, "interpret supports consuming tokens, captures, alternatives, sequences and repetitions; remove the unsupported assertion, intersection, comparison or any_order"));
        }
        let mut names = BTreeMap::new();
        collect_capture_names(expr, &mut names);
        let mut captures = BTreeMap::new();
        // Public role identity survives reordering and helper extraction.
        let mut templates = BTreeMap::new();
        for (capture, assignment) in &parsed.captures {
            let ids = names.get(capture.as_str()).ok_or_else(|| {
                self.at(
                    assignment.span,
                    DiagnosticCode::InvalidInterpretation,
                    &format!(
                        "interpret names unknown capture `${capture}`.{}",
                        super::capture_key::capture_scope_hint(expr, capture)
                    ),
                )
            })?;
            let mut bytes = ids
                .len()
                .saturating_mul(size_of::<(CaptureId, usize)>())
                .saturating_add(assignment.role.len());
            for (key, value) in &assignment.labels {
                bytes = bytes.saturating_add(key.len() + size_of::<crate::fsm::AnalyticalValue>());
                if let crate::fsm::AnalyticalValue::String(text) = value {
                    bytes = bytes.saturating_add(text.len());
                }
            }
            self.owned_bytes = self.owned_bytes.saturating_add(bytes);
            if self.owned_bytes > self.limits.max_generated_owned_bytes() {
                return Err(self.at(
                    assignment.span,
                    DiagnosticCode::LimitExceeded,
                    "analytical roles exceed the generated owned byte limit",
                ));
            }
            templates
                .entry((&assignment.role, &assignment.labels))
                .or_insert_with(Vec::new)
                .extend_from_slice(ids);
        }
        let mut roles = Vec::with_capacity(templates.len());
        for ((role, labels), ids) in templates {
            let index = roles.len();
            roles.push((role.clone(), labels.clone()));
            for id in ids {
                captures.insert(id, index);
            }
        }
        let classify_by = parsed
            .classify_by
            .as_ref()
            .map(|(name, span)| {
                roles
                    .iter()
                    .any(|(role, _)| role == name)
                    .then(|| name.clone())
                    .ok_or_else(|| {
                        self.at(
                            *span,
                            DiagnosticCode::InvalidInterpretation,
                            "classify by must name a role declared by interpret",
                        )
                    })
            })
            .transpose()?;
        Ok(Some(Box::new(InterpretationRecipe {
            captures,
            roles,
            classify_by,
        })))
    }

    fn annotation_constraints(
        &mut self,
        metadata: &super::model::Metadata,
        paths: &[NamedAnnotationConstraint],
        expr: &ExecutionExpr,
        definition_span: SourceSpan,
    ) -> Result<Box<[BoundAnnotationConstraint]>, CompileError> {
        let mut captures = BTreeMap::new();
        collect_capture_names(expr, &mut captures);
        let mut constraints = Vec::new();
        let annotated = annotated_span_paths(metadata).map_err(|(span, message)| {
            self.at(span, DiagnosticCode::InvalidPolicyValue, &message)
        })?;
        for path in annotated {
            let nodes = path
                .operands
                .into_iter()
                .rev()
                .map(|(capture, position, label)| {
                    Ok(SpanOperand {
                        source: None,
                        capture: capture
                            .map(|name| {
                                self.resolve_relation_operand(expr, &captures, &name, path.span)
                            })
                            .transpose()?,
                        position,
                        label,
                        ..SpanOperand::default()
                    })
                })
                .collect::<Result<Box<[_]>, CompileError>>()?;
            constraints.push(BoundAnnotationConstraint::SpanPath {
                kind: path.kind,
                parent_label: None,
                nodes,
            });
        }
        for path in paths {
            self.owned_bytes = self
                .owned_bytes
                .saturating_add(annotation_owned_bytes(path));
            if let Some(predicates) = path.peer_test() {
                let label = self
                    .bound
                    .sources
                    .source_label(annotation_source(path).unwrap_or(definition_span).source());
                self.owned_bytes = self
                    .owned_bytes
                    .saturating_add(size_of_val(predicates.as_ref()));
                for predicate in predicates {
                    self.owned_bytes = self
                        .owned_bytes
                        .saturating_add(super::nfa::predicate_owned_bytes(predicate, &label)?);
                }
            }
            if self.owned_bytes > self.limits.max_generated_owned_bytes() {
                return Err(self.at(
                    annotation_source(path).unwrap_or(definition_span),
                    DiagnosticCode::LimitExceeded,
                    "annotation constraints exceed the generated owned byte limit",
                ));
            }
            let bind_span = |operand: &ParsedSpanOperand| -> Result<SpanOperand, CompileError> {
                Ok(SpanOperand {
                    capture: Some(self.resolve_relation_operand(
                        expr,
                        &captures,
                        &operand.capture,
                        operand.source,
                    )?),
                    position: operand.position,
                    label: operand.label.clone(),
                    source: Some(operand.source),
                    incoming_label: operand.incoming_label.clone(),
                    properties: operand.properties.clone(),
                })
            };
            constraints.push(match path {
                NamedAnnotationConstraint::SpanPath {
                    kind,
                    nodes,
                    parent_label,
                } => BoundAnnotationConstraint::SpanPath {
                    kind: kind.clone(),
                    parent_label: parent_label.clone(),
                    nodes: nodes
                        .iter()
                        .rev()
                        .map(bind_span)
                        .collect::<Result<Box<[_]>, _>>()?,
                },
                NamedAnnotationConstraint::Alternate {
                    capture: (name, source),
                    properties,
                } => BoundAnnotationConstraint::Alternate {
                    capture: (
                        self.resolve_relation_operand(expr, &captures, name, *source)?,
                        *source,
                    ),
                    properties: properties.clone(),
                },
                NamedAnnotationConstraint::Relation {
                    anchor,
                    filter,
                    peer_test,
                } => BoundAnnotationConstraint::Relation {
                    anchor: bind_span(anchor)?,
                    filter: filter.clone(),
                    peer_test: peer_test.clone(),
                },
                NamedAnnotationConstraint::SharedEntity {
                    anchor,
                    membership,
                    endpoint_name,
                    peer_test,
                } => BoundAnnotationConstraint::SharedEntity {
                    anchor: bind_span(anchor)?,
                    membership: *membership,
                    endpoint_name: endpoint_name.clone(),
                    peer_test: peer_test.clone(),
                },
            });
        }
        Ok(constraints.into_boxed_slice())
    }

    fn resolve_relations(
        &mut self,
        definition: &super::model::BoundDefinition,
        expr: &ExecutionExpr,
        bindings: &[super::model::ExecutionGraphBindingDecl],
    ) -> Result<Box<[super::model::ExecutionRelation]>, CompileError> {
        use super::model::{ExecutionGraphBindingDecl, RelationHead};
        let relations = definition.relations();
        if relations.is_empty() {
            return Ok(Box::default());
        }
        let mut by_name: BTreeMap<&str, Vec<CaptureId>> = BTreeMap::new();
        collect_capture_names(expr, &mut by_name);
        let mut count_names = BTreeSet::new();
        let mut resolved = Vec::with_capacity(relations.len());
        for relation in relations {
            let head = if !matches!(relation.target, RelationTarget::Captured { .. })
                && let Some(index) = bindings.iter().position(|decl| {
                    matches!(decl, ExecutionGraphBindingDecl::Node(name) if name == relation.head)
                }) {
                RelationHead::Node(index)
            } else {
                RelationHead::Surface(self.resolve_relation_operand(expr, &by_name, &relation.head, relation.head_span)?)
            };
            let target = match &relation.target {
                RelationTarget::Captured {
                    polarity,
                    capture,
                    span,
                } => RelationTarget::Captured {
                    polarity: *polarity,
                    capture: if *polarity == super::model::RelationPolarity::Positive
                        && relations.len() == 1
                        && definition.enhanced_relations().is_empty()
                        && definition.node_constraints().is_empty()
                        && definition.key.is_none()
                        && !by_name.contains_key(capture.as_str())
                        && !capture.contains("::")
                        && super::capture_key::capture_scope_hint(expr, capture).is_empty()
                    {
                        return Err(self.endpoint_error(
                            *span,
                            DiagnosticCode::WhereCaptureUndefined,
                            EndpointRepair::BindOrTest {
                                name: capture.to_string(),
                            },
                        ));
                    } else {
                        self.resolve_relation_operand(expr, &by_name, capture, *span)?
                    },
                    span: *span,
                },
                RelationTarget::Anonymous { polarity, span } => RelationTarget::Anonymous {
                    polarity: *polarity,
                    span: *span,
                },
                RelationTarget::Predicate {
                    requirement,
                    predicates,
                    span,
                } => RelationTarget::Predicate {
                    requirement: requirement.clone(),
                    predicates: predicates.clone(),
                    span: *span,
                },
            };
            if let RelationTarget::Predicate {
                requirement, span, ..
            } = &target
                && let Some(name) = requirement.binding()
                && (by_name.contains_key(name.as_str()) || !count_names.insert(name.clone()))
            {
                return Err(self.at(
                    *span,
                    DiagnosticCode::EnhancedGraphBindingDuplicate,
                    &format!("duplicate count binding `${name}`"),
                ));
            }
            // Charge resolved label members rather than the reference spelling.
            let label_bytes = match &relation.labels {
                RelationLabels::Any => 0,
                RelationLabels::Listed(labels) => labels
                    .iter()
                    .try_fold(0usize, |total, label| {
                        total.checked_add(label.charged_bytes())
                    })
                    .ok_or_else(|| self.limit("generated owned bytes overflowed"))?,
            };
            self.owned_bytes = self
                .owned_bytes
                .checked_add(label_bytes)
                .and_then(|bytes| match &target {
                    RelationTarget::Predicate { requirement, .. } => {
                        bytes.checked_add(requirement.binding().map_or(0, CompactString::len))
                    }
                    _ => Some(bytes),
                })
                .ok_or_else(|| self.limit("generated owned bytes overflowed"))?;
            if self.owned_bytes > self.limits.max_generated_owned_bytes() {
                return Err(self.at(
                    relation.head_span,
                    DiagnosticCode::LimitExceeded,
                    "lingrep patterns program exceeds the generated owned byte limit",
                ));
            }
            resolved.push(super::model::ExecutionRelation {
                head,
                head_span: relation.head_span,
                labels: relation.labels.clone(),
                label_span: relation.label_span,
                target,
            });
        }
        Ok(resolved.into_boxed_slice())
    }

    fn resolve_enhanced_relations(
        &mut self,
        relations: &[super::model::BoundEnhancedRelation],
        node_constraints: &[super::model::ParsedNodeConstraint],
        expr: &ExecutionExpr,
    ) -> Result<
        (
            Box<[super::model::ExecutionEnhancedRelation]>,
            Box<[super::model::ExecutionNodeConstraint]>,
            Box<[super::model::ExecutionGraphBindingDecl]>,
        ),
        CompileError,
    > {
        use super::model::{
            BoundEnhancedEndpoint, ExecutionEnhancedEndpoint, ExecutionEnhancedRelation,
            ExecutionGraphBindingDecl,
        };
        if relations.is_empty() && node_constraints.is_empty() {
            return Ok((Box::default(), Box::default(), Box::default()));
        }
        let mut captures: BTreeMap<&str, Vec<CaptureId>> = BTreeMap::new();
        collect_capture_names(expr, &mut captures);
        let mut graph_bindings = BTreeMap::new();
        let mut declarations = Vec::new();
        for endpoint in relations
            .iter()
            .filter(|relation| relation.polarity == super::model::RelationPolarity::Positive)
            .flat_map(|relation| [&relation.head, &relation.dependent])
        {
            let BoundEnhancedEndpoint::Binding {
                name,
                predicates,
                span,
            } = endpoint
            else {
                continue;
            };
            if captures.contains_key(name.as_str()) || graph_bindings.contains_key(name.as_str()) {
                return Err(self.at(
                    *span,
                    DiagnosticCode::EnhancedGraphBindingDuplicate,
                    &format!("graph binding `${name}` duplicates another surface or graph binding"),
                ));
            }
            graph_bindings.insert(name.as_str(), (predicates.clone(), *span));
            declarations.push((*span, ExecutionGraphBindingDecl::Node(name.clone())));
        }
        let mut all_names = graph_bindings.keys().copied().collect::<BTreeSet<_>>();
        for relation in relations {
            if relation.polarity == super::model::RelationPolarity::Negative {
                continue;
            }
            let Some((name, span)) = &relation.edge else {
                continue;
            };
            if captures.contains_key(name.as_str()) || !all_names.insert(name.as_str()) {
                return Err(self.at(
                    *span,
                    DiagnosticCode::EnhancedGraphBindingDuplicate,
                    &format!(
                        "enhanced edge binding `${name}` duplicates another surface or graph binding"
                    ),
                ));
            }
            declarations.push((*span, ExecutionGraphBindingDecl::Edge(name.clone())));
        }
        let mut declared_graph_nodes = BTreeSet::new();
        for relation in relations {
            for endpoint in [&relation.head, &relation.dependent] {
                if relation.polarity == super::model::RelationPolarity::Negative {
                    let Some((name, span)) = (match endpoint {
                        BoundEnhancedEndpoint::Reference { name, span } => Some((name, span)),
                        BoundEnhancedEndpoint::Binding { span, .. } => {
                            let relation_kind = match (relation.layer, &relation.extent) {
                                (
                                    super::model::DependencyLayer::Basic,
                                    super::model::RelationExtent::Edge,
                                ) => "basic dependency edge",
                                (super::model::DependencyLayer::Basic, _) => {
                                    "basic dependency path"
                                }
                                (
                                    super::model::DependencyLayer::Enhanced,
                                    super::model::RelationExtent::Edge,
                                ) => "enhanced edge",
                                (super::model::DependencyLayer::Enhanced, _) => "enhanced path",
                            };
                            return Err(self.at(
                                *span,
                                DiagnosticCode::EnhancedGraphBindingUndefined,
                                &format!(
                                    "a negative {relation_kind} cannot introduce a graph binding"
                                ),
                            ));
                        }
                        BoundEnhancedEndpoint::BasicHead { .. } => None,
                    }) else {
                        continue;
                    };
                    if !captures.contains_key(name.as_str())
                        && !graph_bindings.contains_key(name.as_str())
                    {
                        return Err(self.unknown_graph_endpoint(expr, name, *span));
                    }
                    continue;
                }
                match endpoint {
                    BoundEnhancedEndpoint::Binding { name, .. } => {
                        declared_graph_nodes.insert(name.as_str());
                    }
                    BoundEnhancedEndpoint::Reference { name, span }
                        if !captures.contains_key(name.as_str())
                            && !declared_graph_nodes.contains(name.as_str()) =>
                    {
                        if graph_bindings.contains_key(name.as_str()) {
                            return Err(self.endpoint_error(
                                *span,
                                DiagnosticCode::EnhancedGraphBindingUndefined,
                                EndpointRepair::DeclareFirst {
                                    name: name.to_string(),
                                },
                            ));
                        }
                        return Err(self.unknown_graph_endpoint(expr, name, *span));
                    }
                    BoundEnhancedEndpoint::Reference { .. }
                    | BoundEnhancedEndpoint::BasicHead { .. } => {}
                }
            }
        }
        let resolve = |endpoint: &BoundEnhancedEndpoint,
                       this: &Self|
         -> Result<ExecutionEnhancedEndpoint, CompileError> {
            let (name, span) = match endpoint {
                BoundEnhancedEndpoint::Reference { name, span }
                | BoundEnhancedEndpoint::Binding { name, span, .. } => (name, *span),
                BoundEnhancedEndpoint::BasicHead { dependent, span } => {
                    return Ok(ExecutionEnhancedEndpoint::BasicHead(
                        this.resolve_relation_operand(expr, &captures, dependent, *span)?,
                    ));
                }
            };
            if let Some(ids) = captures.get(name.as_str()) {
                return match ids.as_slice() {
                    [id] => Ok(ExecutionEnhancedEndpoint::Surface(*id)),
                    _ => Err(this.at(
                        span,
                        DiagnosticCode::EnhancedGraphBindingUndefined,
                        &format!(
                            "enhanced endpoint `${name}` resolves to more than one materialized capture"
                        ),
                    )),
                };
            }
            graph_bindings
                .get(name.as_str())
                .map(|(predicates, _)| ExecutionEnhancedEndpoint::Graph {
                    name: name.clone(),
                    predicates: predicates.clone(),
                })
                .ok_or_else(|| this.unknown_graph_endpoint(expr, name, span))
        };
        let mut resolved = Vec::with_capacity(relations.len());
        for relation in relations {
            let is_path = relation.extent != super::model::RelationExtent::Edge;
            let ops = relation.regular.as_deref().unwrap_or_default();
            self.owned_bytes = self.owned_bytes.saturating_add(size_of_val(ops));
            for op in ops {
                if let super::model::PathOp::Test { predicates, .. } = op {
                    let label = self
                        .bound
                        .sources
                        .source_label(relation.label_span.source());
                    self.owned_bytes = self
                        .owned_bytes
                        .saturating_add(size_of_val(predicates.as_ref()));
                    for predicate in predicates {
                        self.owned_bytes = self
                            .owned_bytes
                            .saturating_add(super::nfa::predicate_owned_bytes(predicate, &label)?);
                    }
                }
            }
            let steps = ops.iter().filter_map(|op| match op {
                super::model::PathOp::Step { labels, .. } => Some(labels),
                _ => None,
            });
            for labels in std::iter::once(&relation.labels)
                .chain(relation.extent.boundary())
                .chain(steps)
            {
                if let RelationLabels::Listed(members) = labels {
                    for label in members {
                        let bytes = if is_path {
                            size_of_val(label) + label.charged_bytes()
                        } else if matches!(label, super::model::RelationLabel::Deep(_)) {
                            label.charged_bytes()
                        } else {
                            0
                        };
                        self.owned_bytes = self.owned_bytes.saturating_add(bytes);
                    }
                }
            }
            if self.owned_bytes > self.limits.max_generated_owned_bytes() {
                return Err(if is_path {
                    self.at(
                        relation.label_span,
                        DiagnosticCode::LimitExceeded,
                        match relation.layer {
                            super::model::DependencyLayer::Basic => {
                                "basic path labels exceed the generated owned byte limit"
                            }
                            super::model::DependencyLayer::Enhanced => {
                                "enhanced path labels exceed the generated owned byte limit"
                            }
                        },
                    )
                } else {
                    self.limit("enhanced relation labels exceed the generated owned byte limit")
                });
            }
            resolved.push(ExecutionEnhancedRelation {
                regular: relation.regular.clone(),
                extent: relation.extent.clone(),
                layer: relation.layer,
                polarity: relation.polarity,
                head: resolve(&relation.head, self)?,
                labels: relation.labels.clone(),
                edge: relation.edge.as_ref().map(|(name, _)| name.clone()),
                dependent: resolve(&relation.dependent, self)?,
            });
        }
        let node_constraints = node_constraints
            .iter()
            .map(|order| {
                let operands = order
                    .operands
                    .iter()
                    .map(|(name, span)| {
                        resolve(
                            &BoundEnhancedEndpoint::Reference {
                                name: name.clone(),
                                span: *span,
                            },
                            self,
                        )
                    })
                    .collect::<Result<_, CompileError>>()?;
                Ok(super::model::NodeConstraint {
                    operands,
                    comparison: order.comparison.clone(),
                })
            })
            .collect::<Result<_, CompileError>>()?;

        let mut reachable = BTreeSet::new();
        for relation in resolved
            .iter()
            .filter(|relation| relation.polarity == super::model::RelationPolarity::Positive)
        {
            if endpoint_is_surface_anchor(&relation.head)
                && let ExecutionEnhancedEndpoint::Graph { name, .. } = &relation.dependent
            {
                reachable.insert(name.clone());
            }
            if endpoint_is_surface_anchor(&relation.dependent)
                && let ExecutionEnhancedEndpoint::Graph { name, .. } = &relation.head
            {
                reachable.insert(name.clone());
            }
        }
        loop {
            let before = reachable.len();
            for relation in resolved
                .iter()
                .filter(|relation| relation.polarity == super::model::RelationPolarity::Positive)
            {
                let (
                    ExecutionEnhancedEndpoint::Graph { name: left, .. },
                    ExecutionEnhancedEndpoint::Graph { name: right, .. },
                ) = (&relation.head, &relation.dependent)
                else {
                    continue;
                };
                if reachable.contains(left) {
                    reachable.insert(right.clone());
                }
                if reachable.contains(right) {
                    reachable.insert(left.clone());
                }
            }
            if reachable.len() == before {
                break;
            }
        }
        if let Some((name, (_, span))) = graph_bindings
            .iter()
            .find(|(name, _)| !reachable.contains(**name))
        {
            return Err(self.at(
                *span,
                DiagnosticCode::EnhancedGraphComponentUnanchored,
                &format!(
                    "enhanced graph component containing `${name}` has no surface capture anchor"
                ),
            ));
        }
        // A `where` clause is a conjunction, so authored constraint order is
        // not semantic. Keep the observable binding vector canonical too:
        // nodes first, then edges, with names ordering each namespace.
        declarations.sort_by(|(_, left), (_, right)| match (left, right) {
            (ExecutionGraphBindingDecl::Node(left), ExecutionGraphBindingDecl::Node(right))
            | (ExecutionGraphBindingDecl::Edge(left), ExecutionGraphBindingDecl::Edge(right)) => {
                left.cmp(right)
            }
            (ExecutionGraphBindingDecl::Node(_), ExecutionGraphBindingDecl::Edge(_)) => {
                std::cmp::Ordering::Less
            }
            (ExecutionGraphBindingDecl::Edge(_), ExecutionGraphBindingDecl::Node(_)) => {
                std::cmp::Ordering::Greater
            }
        });
        Ok((
            resolved.into_boxed_slice(),
            node_constraints,
            declarations
                .into_iter()
                .map(|(_, declaration)| declaration)
                .collect(),
        ))
    }

    fn resolve_relation_operand(
        &self,
        expr: &ExecutionExpr,
        by_name: &BTreeMap<&str, Vec<CaptureId>>,
        name: &str,
        span: SourceSpan,
    ) -> Result<CaptureId, CompileError> {
        self.resolve_operand("where", expr, by_name, name, span)
    }

    fn resolve_operand(
        &self,
        clause: &str,
        expr: &ExecutionExpr,
        by_name: &BTreeMap<&str, Vec<CaptureId>>,
        name: &str,
        span: SourceSpan,
    ) -> Result<CaptureId, CompileError> {
        match by_name.get(name).map(Vec::as_slice) {
            Some([id]) => Ok(*id),
            Some(_) => Err(self.at(
                span,
                DiagnosticCode::WhereCaptureUndefined,
                &format!(
                    "`{clause}` operand `${name}` resolves to more than one \
                     materialized capture; a constraint requires exactly one"
                ),
            )),
            None => {
                let hint = super::capture_key::capture_scope_hint(expr, name);
                if hint.is_empty() && clause == "where" && !name.contains("::") {
                    return Err(self.endpoint_error(
                        span,
                        DiagnosticCode::WhereCaptureUndefined,
                        EndpointRepair::CaptureWord {
                            name: name.to_string(),
                        },
                    ));
                }
                Err(self.at(
                    span,
                    DiagnosticCode::WhereCaptureUndefined,
                    &format!("`{clause}` operand `${name}` names no capture in this definition's scope.{hint}"),
                ))
            }
        }
    }

    fn unknown_graph_endpoint(
        &self,
        expr: &ExecutionExpr,
        name: &str,
        span: SourceSpan,
    ) -> CompileError {
        let code = DiagnosticCode::EnhancedGraphBindingUndefined;
        let hint = super::capture_key::capture_scope_hint(expr, name);
        if hint.is_empty() && !name.contains("::") {
            return self.endpoint_error(
                span,
                code,
                EndpointRepair::CaptureWord {
                    name: name.to_string(),
                },
            );
        }
        self.at(
            span,
            code,
            &format!("undefined graph or surface binding `${name}`.{hint}"),
        )
    }

    fn endpoint_error(
        &self,
        span: SourceSpan,
        code: DiagnosticCode,
        repair: EndpointRepair,
    ) -> CompileError {
        let diagnostic = self.bound.sources.diagnostic(
            span,
            code,
            repair.to_string(),
            DiagnosticSeverity::Error,
        );
        CompileError::from_diagnostics(vec![diagnostic.with_endpoint_repair(repair)])
    }

    fn limit(&self, message: &str) -> CompileError {
        CompileError::from_diagnostics(vec![Diagnostic::error_with_source_label(
            DiagnosticCode::LimitExceeded,
            self.bound
                .sources
                .source_label(super::model::SourceId::new(0)),
            0..0,
            message,
            1,
            1,
        )])
    }

    fn at(&self, span: SourceSpan, code: DiagnosticCode, message: &str) -> CompileError {
        CompileError::from_diagnostics(vec![self.bound.sources.diagnostic(
            span,
            code,
            message,
            DiagnosticSeverity::Error,
        )])
    }
}

fn endpoint_is_surface_anchor(endpoint: &super::model::ExecutionEnhancedEndpoint) -> bool {
    matches!(
        endpoint,
        super::model::ExecutionEnhancedEndpoint::Surface(_)
            | super::model::ExecutionEnhancedEndpoint::BasicHead(_)
    )
}

fn collect_capture_names<'expr>(
    expr: &'expr ExecutionExpr,
    by_name: &mut BTreeMap<&'expr str, Vec<CaptureId>>,
) {
    for node in expr.descendants() {
        if let ExecutionExpr::Capture {
            id,
            lookup: Some(name),
            ..
        } = node
        {
            let captures = by_name.entry(name.as_str()).or_default();
            if !captures.contains(id) {
                captures.push(*id);
            }
        }
    }
}

fn supports_interpretation(expr: &ExecutionExpr) -> bool {
    match expr {
        ExecutionExpr::Token(_) | ExecutionExpr::ValueTest { .. } => true,
        ExecutionExpr::Sequence(parts) | ExecutionExpr::Alternation(parts) => {
            parts.iter().all(supports_interpretation)
        }
        ExecutionExpr::Capture { expr, .. } | ExecutionExpr::Repeat { expr, .. } => {
            supports_interpretation(expr)
        }
        ExecutionExpr::Assertion(_)
        | ExecutionExpr::AnyOrder { .. }
        | ExecutionExpr::SameAs { .. }
        | ExecutionExpr::Intersection { .. } => false,
    }
}
