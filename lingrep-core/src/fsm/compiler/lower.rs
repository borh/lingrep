use super::model::ExprTree as _;
use crate::analysis::{NormalizationPolicy, text_key};
use crate::fsm::{AttrValue, AttrValueType, KeyComponent, KeyProjection, PositionAssertion};
use crate::token_match::{AttributeKey, TokenAttributeIndex};
use compact_str::CompactString;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use tree_sitter::{Node, Parser};
use tree_sitter_lingrep::LANGUAGE;

use super::PatternSource;
use super::diagnostic::{
    CompileError, Diagnostic, DiagnosticCode, DiagnosticLocation, FullWidthCharacter,
    RelatedDiagnosticLocation,
};
use super::limits::{CompileLimits, CompilerStats};
use super::model::{
    CaptureProjection, CatalogVectors, DefinitionVisibility, GroupOperator, LookDirection,
    LookPolarity, LookaroundExpr, Metadata, MetadataEntry, NearQuery, NearResolution,
    ParsedAnalyzerConstraint, ParsedAttr, ParsedAttrValue, ParsedDefinition, ParsedDefinitionBody,
    ParsedExpr, ParsedGroupDecl, ParsedKey, ParsedLabelDeclaration, ParsedLabelTerm, ParsedProgram,
    ParsedRelation, ParsedRelationTarget, ParsedSet, ParsedSkip, ParsedTest, ParsedTestDecl,
    RelationLabel, RelationLabels, RelationPolarity, SimilarityThreshold, SourceId, SourceRegistry,
    SourceSpan,
};
use super::policy_program;
use super::schema::{self, CatalogSchema, MetadataType, SchemaEntry};
use super::source_text::parser_text;

/// Lowers one complete lingrep patterns document without resolving its references.
pub(super) fn lower_document(
    source: &PatternSource<'_>,
    limits: &CompileLimits,
) -> Result<ParsedProgram, CompileError> {
    lower_document_with_stats(source, limits).map(|output| output.program)
}

pub(super) struct LoweredProgram {
    pub(super) program: ParsedProgram,
    /// Every count except the NFA ones, which compilation adds.
    pub(super) stats: CompilerStats,
    pub(super) bundle_copy_bytes: usize,
    /// Non-fatal diagnostics raised while reading the syntax tree.
    ///
    /// Carried out beside the program rather than raised through `Result`,
    /// because a warning by definition does not stop the lowering that found
    /// it. Each one is already a resolved [`Diagnostic`] holding this
    /// document's own label, line and column.
    pub(super) warnings: Vec<Diagnostic>,
}

#[derive(Default)]
struct WhereClause {
    relations: Box<[ParsedRelation]>,
    enhanced_relations: Box<[super::model::ParsedEnhancedRelation]>,
    node_constraints: Box<[super::model::ParsedNodeConstraint]>,
    annotation_constraints: Box<[super::model::ParsedAnnotationConstraint]>,
}

enum AnnotationPropertyError {
    Unknown,
    ExpectedBoolean,
}

/// Lowers one complete lingrep patterns document as written: a pattern with
/// `skip:` keeps its authored expression instead of the rewritten one.
pub(super) fn lower_authored_document(
    source: &PatternSource<'_>,
    limits: &CompileLimits,
) -> Result<ParsedProgram, CompileError> {
    lower_document_in(source, limits, false, SourceId::new(0)).map(|output| output.program)
}

/// Lowers one complete lingrep patterns document and returns measurements made while
/// validating the strict syntax tree.
pub(super) fn lower_document_with_stats(
    source: &PatternSource<'_>,
    limits: &CompileLimits,
) -> Result<LoweredProgram, CompileError> {
    lower_document_at(source, limits, SourceId::new(0))
}

/// Pass the `source_id` assigned by the caller's source registry. Every
/// span in the result carries that ID.
pub(super) fn lower_document_at(
    source: &PatternSource<'_>,
    limits: &CompileLimits,
    source_id: SourceId,
) -> Result<LoweredProgram, CompileError> {
    lower_document_in(source, limits, true, source_id)
}

fn lower_document_in(
    source: &PatternSource<'_>,
    limits: &CompileLimits,
    rewrite_skip: bool,
    source_id: SourceId,
) -> Result<LoweredProgram, CompileError> {
    let source_bytes = source
        .text
        .len()
        .checked_add(source.name.len())
        .ok_or_else(|| source_byte_limit_error(source.text.len()))?;
    if source_bytes > limits.max_source_bytes() {
        return Err(source_byte_limit_error(source.text.len()));
    }

    // The source-byte budget includes both lingrep patterns text and its UTF-8 diagnostic
    // label. Admission is checked above before the compiler owns either the
    // label or its line index.
    let sources = SourceRegistry::single(source.name, source.text)
        .map_err(|_| source_registry_error(source.text.len()))?;
    let source_label = sources.source_label(SourceId::new(0));

    let mut parser = Parser::new();
    parser
        .set_language(&LANGUAGE.into())
        .map_err(|error| CompileError::new_with_source_label(Arc::clone(&source_label), error))?;
    // The pinned grammar's metadata token wins over `begin\r` when fed CRLF.
    // Replacing only the CR byte with LF gives the parser an equivalent,
    // same-length view while keeping every node offset aligned to the caller's
    // original source.
    let parser_text = parser_text(source.text);
    let tree = parser.parse(parser_text.as_ref(), None).ok_or_else(|| {
        CompileError::new_with_source_label(
            Arc::clone(&source_label),
            "failed to parse lingrep patterns source",
        )
    })?;
    let root = tree.root_node();
    let mut lowerer = Lowerer::new(
        source,
        limits,
        sources,
        source_label,
        source_bytes,
        source_id,
    );
    lowerer.rewrite_skip = rewrite_skip;

    if root.kind() != "source_file" {
        return Err(lowerer.error(
            root,
            DiagnosticCode::UnknownNode,
            "unknown lingrep patterns document root",
        ));
    }

    lowerer.lower_root(root)
}

/// Lowers exactly one definition and discards its measurements.
#[cfg(test)]
pub(super) fn lower_definition(
    source: &PatternSource<'_>,
    limits: &CompileLimits,
) -> Result<ParsedDefinition, CompileError> {
    lower_definition_document(source, limits, SourceId::new(0))
        .map(|mut output| output.program.definitions.remove(0))
}

/// Lowers a document holding exactly one definition and no catalog
/// declarations.
pub(super) fn lower_definition_document(
    source: &PatternSource<'_>,
    limits: &CompileLimits,
    source_id: SourceId,
) -> Result<LoweredProgram, CompileError> {
    let lowered = lower_document_at(source, limits, source_id)?;
    if lowered.program.definitions.len() == 1 && !lowered.program.declares_catalog() {
        return Ok(lowered);
    }
    Err(CompileError::from_diagnostics(vec![
        Diagnostic::error_with_source_label(
            DiagnosticCode::Syntax,
            lowered.program.sources.source_label(SourceId::new(0)),
            0..source.text.len(),
            "expected exactly one lingrep patterns definition and no catalog declarations",
            1,
            1,
        ),
    ]))
}

/// The node count of `expr`, and the depth of its deepest node, counting
/// `expr` as depth one.
fn extent(expr: &ParsedExpr) -> (usize, usize) {
    expr.children()
        .iter()
        .map(extent)
        .fold((1, 1), |(nodes, depth), (child_nodes, child_depth)| {
            (
                nodes.saturating_add(child_nodes),
                depth.max(child_depth + 1),
            )
        })
}

fn source_byte_limit_error(source_text_bytes: usize) -> CompileError {
    CompileError::from_diagnostics(vec![Diagnostic::error(
        DiagnosticCode::LimitExceeded,
        "<pattern>",
        0..source_text_bytes,
        "lingrep patterns source exceeds the source byte limit",
        1,
        1,
    )])
}

fn source_registry_error(source_text_bytes: usize) -> CompileError {
    CompileError::from_diagnostics(vec![Diagnostic::error(
        DiagnosticCode::LimitExceeded,
        "<pattern>",
        0..source_text_bytes,
        "source registry exceeds the supported offset range",
        1,
        1,
    )])
}

struct Lowerer<'a, 'src> {
    has_literal_bindings: bool,
    value_binding_sites: usize,
    source: &'a PatternSource<'src>,
    limits: &'a CompileLimits,
    sources: SourceRegistry,
    source_label: Arc<str>,
    source_id: SourceId,
    stats: CompilerStats,
    bundle_copy_bytes: usize,
    warnings: Vec<Diagnostic>,
    /// Literal warnings of the top-level node being lowered.
    literal_notes: Vec<LiteralNote>,
    rewrite_skip: bool,
    near: IndexMap<NearQuery, NearResolution>,
}

/// A literal warning whose message names the enclosing definition.
struct LiteralNote {
    range: Range<usize>,
    code: DiagnosticCode,
    /// The message, given the enclosing definition's label.
    message: Box<dyn FnOnce(&str) -> String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LiteralKey {
    /// `text`: the folded key.
    Text,
    /// A lexicon member read `by [text]`: NFC, since the same member serves
    /// `norm`; the lexicon compiler folds its `text` copy.
    LexiconText,
    /// `surface`: exactly as written.
    Surface,
    /// Every other attribute, and a `set` member: NFC.
    Other,
}

impl LiteralKey {
    fn of(attribute: &AttributeKey) -> Self {
        match attribute.as_str() {
            "text" => Self::Text,
            "surface" => Self::Surface,
            _ => Self::Other,
        }
    }
}

#[derive(Clone)]
enum LoweredEntry {
    MetadataSet(MetadataEntry),
    KeySet(ParsedKey),
    SkipSet(ParsedSkip),
    Unset { span: SourceSpan },
}

impl LoweredEntry {
    /// The span of the entry's key, whichever kind of entry it is.
    fn span(&self) -> SourceSpan {
        match self {
            Self::MetadataSet(entry) => entry.span,
            Self::KeySet(key) => key.source_span,
            Self::SkipSet(skip) => skip.key_span,
            Self::Unset { span } => *span,
        }
    }
}

struct AnnotationBundle {
    entries: HashMap<CompactString, LoweredEntry>,
    copy_bytes: usize,
}

#[derive(Default)]
struct DocumentDraft {
    definitions: Vec<ParsedDefinition>,
    /// The annotation run accumulated since the last definition. A run binds to
    /// the definition that follows it, so it is drained on a definition and
    /// must be empty at end of document.
    run: Vec<(CompactString, LoweredEntry)>,
    interpretation: Option<super::model::ParsedInterpretation>,
    defaults: Option<HashMap<CompactString, LoweredEntry>>,
    bundles: HashMap<CompactString, AnnotationBundle>,
    active_bundles: IndexMap<CompactString, SourceSpan>,
    bundle_entries: HashMap<CompactString, LoweredEntry>,
    schema: Option<CatalogSchema>,
    policy: Option<crate::fsm::policy_program::Program>,
    analyzers: Vec<ParsedAnalyzerConstraint>,
    vectors: Vec<CatalogVectors>,
    labels: Vec<ParsedLabelDeclaration>,
    sets: Vec<ParsedSet>,
    tests: Vec<ParsedTestDecl>,
    groups: Vec<ParsedGroupDecl>,
    saw_definition: bool,
}

/// A rule the draft can reach without knowing how to render it.
struct DraftRefusal {
    code: DiagnosticCode,
    span: SourceSpan,
    message: String,
}

impl DocumentDraft {
    /// Whether a header block may still arrive.
    ///
    /// `defaults`, `schema` and an `analyzer` declaration are inherited by the
    /// definitions that follow, so they must arrive before the first annotation
    /// or definition. A `policy` block is exempt and says why at its arm: it
    /// declares nothing a later definition inherits.
    fn headers_allowed(&self) -> bool {
        !self.saw_definition
            && self.run.is_empty()
            && self.active_bundles.is_empty()
            && self.interpretation.is_none()
    }

    fn admit_annotation(
        &mut self,
        key: CompactString,
        entry: LoweredEntry,
        explicit_override: bool,
    ) -> Result<(), DraftRefusal> {
        if self
            .run
            .iter()
            .any(|(existing, _)| existing.as_str() == key.as_str())
        {
            return Err(DraftRefusal {
                code: DiagnosticCode::Syntax,
                span: entry.span(),
                message: "duplicate metadata key".to_owned(),
            });
        }
        let inherited = self.bundle_entries.get(&key);
        if explicit_override && inherited.is_none() {
            return Err(DraftRefusal {
                code: DiagnosticCode::Syntax,
                span: entry.span(),
                message: format!("the bundle selection does not supply `{key}`"),
            });
        }
        if let Some(LoweredEntry::MetadataSet(shared)) = inherited
            && !explicit_override
            && !matches!(&entry, LoweredEntry::MetadataSet(local) if local.value == shared.value)
        {
            return Err(DraftRefusal {
                code: DiagnosticCode::BundleOverrideRequired,
                span: entry.span(),
                message: format!(
                    "to replace or remove the bundle value, write `override {key}: …`"
                ),
            });
        }
        if let LoweredEntry::Unset { span } = &entry {
            let has_default = self
                .defaults
                .as_ref()
                .is_some_and(|entries| entries.contains_key(&key));
            if !has_default && inherited.is_none() {
                return Err(DraftRefusal {
                    code: DiagnosticCode::UnsetWithoutDefault,
                    span: *span,
                    message: format!(
                        "`none` unsets a file default, and no file default supplies `{key}`"
                    ),
                });
            }
        }
        self.run.push((key, entry));
        Ok(())
    }

    /// Returns a `Syntax` error for a metadata run that no definition can absorb.
    ///
    /// Reached both before a catalog-value declaration (`set`, `test`, `group`
    /// take no metadata, so a run must not drift past them to the next
    /// definition) and at end of document.
    fn dangling_run(&self) -> Option<DraftRefusal> {
        if let Some(recipe) = &self.interpretation {
            let span = recipe
                .classify_by
                .as_ref()
                .map(|(_, s)| *s)
                .or_else(|| recipe.captures.values().next().map(|r| r.span))?;
            return Some(DraftRefusal {
                code: DiagnosticCode::Syntax,
                span,
                message: "interpretation annotates no pattern".into(),
            });
        }
        let span = self
            .active_bundles
            .first()
            .map(|(_, span)| *span)
            .or_else(|| self.run.first().map(|(_, entry)| entry.span()))?;
        Some(DraftRefusal {
            code: DiagnosticCode::Syntax,
            span,
            message: "metadata annotates no definition".to_owned(),
        })
    }

    /// Removes the `within_span` and `span_dependency` entries a fragment or
    /// lexicon took from `defaults`. An entry written on the definition stays,
    /// and materialization rejects it.
    fn drop_inherited_span_constraints(&self, metadata: &mut Metadata) {
        for key in ["within_span", "span_dependency"] {
            let Some(LoweredEntry::MetadataSet(default)) =
                self.defaults.as_ref().and_then(|entries| entries.get(key))
            else {
                continue;
            };
            if metadata
                .get(key)
                .is_some_and(|entry| entry.span == default.span)
            {
                Arc::make_mut(metadata).remove(key);
            }
        }
    }

    fn materialize_metadata(&mut self) -> (Metadata, Option<ParsedKey>, Option<ParsedSkip>) {
        let mut effective = self.defaults.clone().unwrap_or_default();
        if let Some(LoweredEntry::KeySet(key)) = effective.get_mut("key") {
            key.inherited = true;
        }
        if let Some(LoweredEntry::SkipSet(skip)) = effective.get_mut("skip") {
            skip.inherited = true;
        }
        self.active_bundles.clear();
        effective.extend(self.bundle_entries.drain());
        for entry in effective.values_mut() {
            if let LoweredEntry::MetadataSet(entry) = entry {
                entry.inherited = true;
            }
        }
        for (key, entry) in std::mem::take(&mut self.run) {
            match entry {
                LoweredEntry::Unset { .. } => {
                    effective.remove(&key);
                }
                LoweredEntry::MetadataSet(_)
                | LoweredEntry::KeySet(_)
                | LoweredEntry::SkipSet(_) => {
                    effective.insert(key, entry);
                }
            }
        }
        let key = effective.remove("key").and_then(|entry| match entry {
            LoweredEntry::KeySet(key) => Some(key),
            LoweredEntry::MetadataSet(_)
            | LoweredEntry::SkipSet(_)
            | LoweredEntry::Unset { .. } => None,
        });
        let skip = effective.remove("skip").and_then(|entry| match entry {
            LoweredEntry::SkipSet(skip) => Some(skip),
            LoweredEntry::MetadataSet(_) | LoweredEntry::KeySet(_) | LoweredEntry::Unset { .. } => {
                None
            }
        });
        let metadata: HashMap<CompactString, MetadataEntry> = effective
            .into_iter()
            .filter_map(|(name, entry)| match entry {
                LoweredEntry::MetadataSet(entry) => Some((name, entry)),
                LoweredEntry::KeySet(_) | LoweredEntry::SkipSet(_) | LoweredEntry::Unset { .. } => {
                    None
                }
            })
            .collect();
        (Arc::new(metadata), key, skip)
    }

    /// The catalog this document declares, plus the source registry the
    /// document's spans are relative to.
    fn into_program(self, sources: SourceRegistry) -> ParsedProgram {
        ParsedProgram {
            has_literal_bindings: false,
            definitions: self.definitions,
            sources,
            policy: self.policy,
            analyzers: self.analyzers,
            vectors: self.vectors,
            near: IndexMap::new(),
            labels: self.labels,
            sets: self.sets,
            tests: self.tests,
            groups: self.groups,
        }
    }
}

impl<'a, 'src> Lowerer<'a, 'src> {
    fn new(
        source: &'a PatternSource<'src>,
        limits: &'a CompileLimits,
        sources: SourceRegistry,
        source_label: Arc<str>,
        source_bytes: usize,
        source_id: SourceId,
    ) -> Self {
        Self {
            has_literal_bindings: false,
            value_binding_sites: 0,
            source,
            limits,
            sources,
            source_label,
            source_id,
            stats: CompilerStats {
                source_bytes,
                ..CompilerStats::default()
            },
            bundle_copy_bytes: 0,
            warnings: Vec::new(),
            literal_notes: Vec::new(),
            rewrite_skip: true,
            near: IndexMap::new(),
        }
    }

    fn lower_root(mut self, root: Node<'_>) -> Result<LoweredProgram, CompileError> {
        self.check_recovery_node(root)?;
        let mut draft = DocumentDraft::default();
        let mut cursor = root.walk();
        for child in root.named_children(&mut cursor) {
            match child.kind() {
                "comment" => {}
                "bundle_block" => {
                    self.refuse_dangling_run(&draft)?;
                    let name = required_field(
                        self.source,
                        &self.source_label,
                        child,
                        "name",
                        "identifier",
                    )?;
                    let bundle_name = CompactString::from(self.text(name)?);
                    if draft.bundles.contains_key(&bundle_name) {
                        return Err(self.error(
                            name,
                            DiagnosticCode::Syntax,
                            "duplicate annotation bundle",
                        ));
                    }
                    let entries = self.lower_entry_block(child)?;
                    let mut copy_bytes = 0usize;
                    for (key, entry) in &entries {
                        if let LoweredEntry::MetadataSet(metadata) = entry {
                            copy_bytes =
                                copy_bytes.saturating_add(super::nfa::metadata_entry_owned_bytes(
                                    key,
                                    &metadata.value,
                                    &self.source_label,
                                )?);
                        }
                    }
                    draft.bundles.insert(
                        bundle_name,
                        AnnotationBundle {
                            entries,
                            copy_bytes,
                        },
                    );
                }
                "bundle_use" => {
                    self.check_recovery_node(child)?;
                    if !draft.run.is_empty() || draft.interpretation.is_some() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "`use @name` starts an annotation run before local entries",
                        ));
                    }
                    let name = required_field(
                        self.source,
                        &self.source_label,
                        child,
                        "name",
                        "identifier",
                    )?;
                    let bundle_name = self.text(name)?;
                    let bundle = draft.bundles.get(bundle_name).ok_or_else(|| self.error(
                        name, DiagnosticCode::Syntax,
                        format!("unknown annotation bundle `{bundle_name}`; declare it before use in this file")
                    ))?;
                    if draft.active_bundles.contains_key(bundle_name) {
                        return Err(self.error(
                            name,
                            DiagnosticCode::Syntax,
                            format!("duplicate use of annotation bundle `{bundle_name}`"),
                        ));
                    }
                    self.bundle_copy_bytes =
                        self.bundle_copy_bytes.saturating_add(bundle.copy_bytes);
                    if self.bundle_copy_bytes > self.limits.max_generated_owned_bytes() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::LimitExceeded,
                            "expanding this bundle exceeds the generated owned bytes budget",
                        ));
                    }
                    let conflict = bundle
                        .entries
                        .iter()
                        .filter_map(|(key, entry)| {
                            let LoweredEntry::MetadataSet(previous) =
                                draft.bundle_entries.get(key)?
                            else {
                                return None;
                            };
                            let LoweredEntry::MetadataSet(next) = entry else {
                                return None;
                            };
                            (previous.value != next.value).then_some((next.span, key))
                        })
                        .min();
                    if let Some((_, key)) = conflict {
                        return Err(self.error(name, DiagnosticCode::Syntax, format!("annotation bundles supply conflicting values for `{key}` at `use @{bundle_name}`")));
                    }
                    draft
                        .active_bundles
                        .insert(bundle_name.into(), self.span_of(name)?);
                    for (key, entry) in &bundle.entries {
                        draft
                            .bundle_entries
                            .entry(key.clone())
                            .or_insert_with(|| entry.clone());
                    }
                }
                "metadata_entry" | "key_entry" | "skip_entry" | "override_entry" => {
                    let explicit_override = child.kind() == "override_entry";
                    let node = if explicit_override {
                        self.check_recovery_node(child)?;
                        required_field(
                            self.source,
                            &self.source_label,
                            child,
                            "entry",
                            "metadata_entry",
                        )?
                    } else {
                        child
                    };
                    let (key, entry) = self.lower_entry(node)?;
                    draft
                        .admit_annotation(key, entry, explicit_override)
                        .map_err(|refusal| self.refuse_draft(refusal))?;
                }
                "interpret_entry" | "classify_entry" => {
                    self.lower_interpretation_entry(
                        child,
                        draft.interpretation.get_or_insert_with(Default::default),
                    )?;
                }
                "defaults_block" => {
                    if draft.defaults.is_some() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "a catalog declares at most one `defaults` block",
                        ));
                    }
                    if !draft.headers_allowed() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "a `defaults` block must precede the first annotation or definition",
                        ));
                    }
                    draft.defaults = Some(self.lower_entry_block(child)?);
                }
                "schema_block" => {
                    if draft.schema.is_some() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "a catalog declares at most one `schema` block",
                        ));
                    }
                    if !draft.headers_allowed() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "a `schema` block must precede the first annotation or definition",
                        ));
                    }
                    draft.schema = Some(self.lower_schema_block(child)?);
                }
                "policy_block" => {
                    // Uniqueness is per **accumulated catalog**, not per file,
                    // so a second block in one document is caught here and a
                    // second block across two documents is caught at
                    // `DefinitionAccumulator::build`. Placement is
                    // unconstrained: unlike `defaults` and
                    // `schema`, a policy block declares nothing that a later
                    // definition could inherit, so there is nothing for a
                    // placement rule to protect.
                    if draft.policy.is_some() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "a catalog declares at most one `policy` block",
                        ));
                    }
                    self.check_recovery_subtree(child)?;
                    draft.policy = Some(
                        policy_program::lower_policy_block(
                            child,
                            self.source,
                            &self.source_label,
                            self.source_id,
                        )
                        .map_err(CompileError::from_diagnostics)?,
                    );
                }
                "analyzer_entry" => {
                    if !draft.headers_allowed() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "analyzer declarations must precede annotations and definitions",
                        ));
                    }
                    draft.analyzers.push(self.lower_analyzer_entry(child)?);
                }
                "vectors_entry" => {
                    if !draft.headers_allowed() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "vectors declarations must precede annotations and definitions",
                        ));
                    }
                    draft.vectors.push(self.lower_vectors_entry(child)?);
                }
                "labels_entry" => {
                    if !draft.labels.is_empty() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "a catalog file may declare at most one `labels:` entry",
                        ));
                    }
                    if !draft.headers_allowed() {
                        return Err(self.error(
                            child,
                            DiagnosticCode::Syntax,
                            "a `labels:` entry must precede annotations and definitions",
                        ));
                    }
                    draft.labels = self.lower_labels_entry(child)?;
                }
                "set_definition" => {
                    self.refuse_dangling_run(&draft)?;
                    draft.sets.push(self.lower_set_definition(child)?);
                }
                "test_definition" => {
                    self.refuse_dangling_run(&draft)?;
                    draft.tests.push(self.lower_test_definition(child)?);
                }
                "group_definition" => {
                    self.refuse_dangling_run(&draft)?;
                    draft.groups.push(self.lower_group_definition(child)?);
                }
                "pattern_definition" | "lexicon_definition" => {
                    draft.saw_definition = true;
                    let (metadata, key, skip) = draft.materialize_metadata();
                    let mut definition = self.lower_definition_node(child, metadata, key, skip)?;
                    if !definition.is_ordinary_pattern() {
                        draft.drop_inherited_span_constraints(&mut definition.metadata);
                    }
                    if let Some(recipe) = draft.interpretation.take() {
                        if !definition.is_ordinary_pattern() {
                            return Err(self.error(
                                child,
                                DiagnosticCode::InvalidInterpretation,
                                "interpret and classify require an emitting pattern",
                            ));
                        }
                        definition.interpretation = Some(recipe);
                    }
                    draft.definitions.push(definition);
                }
                _ => {
                    return Err(self.error(
                        child,
                        DiagnosticCode::UnknownNode,
                        "unknown named node in lingrep patterns document",
                    ));
                }
            }
            let label = child
                .kind()
                .ends_with("_definition")
                .then(|| child.child_by_field_name("name"))
                .flatten()
                .and_then(|name| self.text(name).ok())
                .map_or_else(
                    || "the catalog header".to_owned(),
                    |name| format!("definition `{name}`"),
                );
            let warnings = self.literal_warnings(&label);
            self.warnings.extend(warnings);
        }

        self.refuse_dangling_run(&draft)?;

        // Checked last, over every definition's *effective* metadata:
        // requiredness cannot be answered while a definition is still being
        // built, because a `defaults` key satisfies it exactly as an annotation
        // does.
        if let Some(schema) = &draft.schema {
            let violations = schema::check_definitions(schema, &draft.definitions);
            if let Some(first) = violations.first() {
                return Err(self.error_at_span(
                    first.span,
                    DiagnosticCode::Syntax,
                    first.message.clone(),
                ));
            }
        }

        if draft.definitions.is_empty() && draft.saw_definition {
            return Err(CompileError::from_diagnostics(vec![
                Diagnostic::error_with_source_label(
                    DiagnosticCode::DefinitionDropped,
                    Arc::clone(&self.source_label),
                    0..self.source.text.len(),
                    "definition syntax lowered to no definitions",
                    1,
                    1,
                ),
            ]));
        }

        let mut program = draft.into_program(self.sources);
        program.near = self.near;
        program.has_literal_bindings = self.has_literal_bindings;
        Ok(LoweredProgram {
            program,
            stats: self.stats,
            bundle_copy_bytes: self.bundle_copy_bytes,
            warnings: self.warnings,
        })
    }

    fn lower_interpretation_entry(
        &mut self,
        node: Node<'_>,
        recipe: &mut super::model::ParsedInterpretation,
    ) -> Result<(), CompileError> {
        use crate::fsm::AnalyticalValue;
        self.check_recovery_subtree(node)?;
        self.charge_metadata_bytes(node)?;
        let role_node =
            required_field(self.source, &self.source_label, node, "role", "identifier")?;
        let role = self.text(role_node)?.into();
        if node.kind() == "classify_entry" {
            if recipe
                .classify_by
                .replace((role, self.span_of(role_node)?))
                .is_some()
            {
                return Err(self.error(
                    node,
                    DiagnosticCode::InvalidInterpretation,
                    "a pattern can classify by one role",
                ));
            }
            return Ok(());
        }
        let capture = required_field(
            self.source,
            &self.source_label,
            node,
            "capture",
            "capture_reference",
        )?;
        let map = required_field(
            self.source,
            &self.source_label,
            node,
            "labels",
            "metadata_map",
        )?;
        let mut labels = std::collections::BTreeMap::new();
        for pair in map
            .named_children(&mut map.walk())
            .filter(|child| child.kind() != "comment")
        {
            let key = required_field(self.source, &self.source_label, pair, "key", "identifier")?;
            let value = pair.child_by_field_name("value").ok_or_else(|| {
                self.error(
                    pair,
                    DiagnosticCode::InvalidInterpretation,
                    "missing role label value",
                )
            })?;
            let invalid = || {
                self.error(
                    value,
                    DiagnosticCode::InvalidInterpretation,
                    "a role label requires a string, boolean, or signed 64-bit integer",
                )
            };
            let scalar = match value.kind() {
                "metadata_string" => {
                    AnalyticalValue::String(self.metadata_string_text(value)?.into())
                }
                "metadata_boolean" => AnalyticalValue::Boolean(self.text(value)? == "true"),
                "metadata_number" => {
                    AnalyticalValue::Integer(self.text(value)?.parse().map_err(|_| invalid())?)
                }
                _ => return Err(invalid()),
            };
            if labels.insert(self.text(key)?.into(), scalar).is_some() {
                return Err(self.error(
                    key,
                    DiagnosticCode::InvalidInterpretation,
                    "duplicate analytical label",
                ));
            }
        }
        let role = super::model::ParsedRole {
            role,
            labels,
            span: self.span_of(capture)?,
        };
        if recipe
            .captures
            .insert(self.capture_name(capture)?, role)
            .is_some()
        {
            return Err(self.error(
                capture,
                DiagnosticCode::InvalidInterpretation,
                "a capture can declare one analytical role",
            ));
        }
        Ok(())
    }

    fn lower_labels_entry(
        &mut self,
        node: Node<'_>,
    ) -> Result<Vec<ParsedLabelDeclaration>, CompileError> {
        self.check_recovery_subtree(node)?;
        let map = required_field(self.source, &self.source_label, node, "value", "labels_map")?;
        let mut declarations: Vec<ParsedLabelDeclaration> = Vec::new();
        let mut cursor = map.walk();
        for field in map.named_children(&mut cursor) {
            let attribute_node = required_field(
                self.source,
                &self.source_label,
                field,
                "attribute",
                "attribute_key",
            )?;
            let attribute_name = self.text(attribute_node)?;
            let attribute = AttributeKey::new(attribute_name).map_err(|error| {
                self.error(
                    attribute_node,
                    DiagnosticCode::Syntax,
                    format!("invalid token attribute `{attribute_name}`: {error}"),
                )
            })?;
            if declarations
                .iter()
                .any(|declared| declared.attribute == attribute)
            {
                return Err(self.error(
                    attribute_node,
                    DiagnosticCode::Syntax,
                    format!("`labels:` declares `{attribute_name}` twice"),
                ));
            }
            let value = field.child_by_field_name("value").ok_or_else(|| {
                self.error(field, DiagnosticCode::Syntax, "labels field has no value")
            })?;
            let set = match value.kind() {
                "metadata_string" | "labels_name_list" => {
                    let names: Vec<Node<'_>> = if value.kind() == "metadata_string" {
                        vec![value]
                    } else {
                        let mut names_cursor = value.walk();
                        value.named_children(&mut names_cursor).collect()
                    };
                    let mut sets: Vec<&'static crate::fsm::labels::NamedLabelSet> = Vec::new();
                    for name_node in names {
                        let name = self.metadata_string_text(name_node)?;
                        let set = crate::fsm::labels::named_label_set(&name, &attribute).map_err(
                            |message| self.error(name_node, DiagnosticCode::Syntax, message),
                        )?;
                        if sets.contains(&set) {
                            return Err(self.error(
                                name_node,
                                DiagnosticCode::Syntax,
                                format!("`labels:` names the set \"{name}\" twice"),
                            ));
                        }
                        sets.push(set);
                    }
                    crate::fsm::labels::LabelSet::Named(sets.into_boxed_slice())
                }
                "value_set" => crate::fsm::labels::LabelSet::explicit(self.lower_finite_values(
                    value,
                    false,
                    LiteralKey::Other,
                )?),
                _ => {
                    return Err(self.error(
                        value,
                        DiagnosticCode::UnknownNode,
                        "labels field has an unknown value node",
                    ));
                }
            };
            declarations.push(ParsedLabelDeclaration {
                attribute,
                set,
                span: self.span_of(field)?,
            });
        }
        Ok(declarations)
    }

    fn lower_vectors_entry(&mut self, node: Node<'_>) -> Result<CatalogVectors, CompileError> {
        self.check_recovery_subtree(node)?;
        let map = required_field(
            self.source,
            &self.source_label,
            node,
            "value",
            "vectors_map",
        )?;
        let (mut resource, mut blake3) = (None, None);
        let mut cursor = map.walk();
        for field in map.named_children(&mut cursor) {
            let value = field.child_by_field_name("value").ok_or_else(|| {
                self.error(
                    field,
                    DiagnosticCode::Syntax,
                    "vectors field is missing its value",
                )
            })?;
            let slot = match field.kind() {
                "vectors_resource_field" => &mut resource,
                "vectors_digest_field" => &mut blake3,
                _ => {
                    return Err(self.error(
                        field,
                        DiagnosticCode::UnknownNode,
                        "unknown vectors field",
                    ));
                }
            };
            if slot.is_some() {
                return Err(self.error(field, DiagnosticCode::Syntax, "duplicate vectors field"));
            }
            *slot = Some(CompactString::from(self.metadata_string_text(value)?));
        }
        match (resource, blake3) {
            (Some(resource), Some(blake3)) => Ok(CatalogVectors { resource, blake3 }),
            _ => Err(self.error(
                node,
                DiagnosticCode::Syntax,
                "a vectors declaration requires both `resource` and `blake3`",
            )),
        }
    }

    fn lower_analyzer_entry(
        &mut self,
        node: Node<'_>,
    ) -> Result<ParsedAnalyzerConstraint, CompileError> {
        self.check_recovery_subtree(node)?;
        let map = required_field(
            self.source,
            &self.source_label,
            node,
            "value",
            "analyzer_map",
        )?;
        let mut family = None;
        let mut resource = None;
        let mut split = None;
        let mut segmentation = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor = map.walk();
        for field in map.named_children(&mut cursor) {
            let key_node =
                required_field(self.source, &self.source_label, field, "key", "identifier")?;
            let key = self.text(key_node)?;
            if !seen.insert(key) {
                return Err(self.error(
                    key_node,
                    DiagnosticCode::Syntax,
                    "duplicate analyzer field",
                ));
            }
            match field.kind() {
                "analyzer_family_field" => {
                    let value = required_field(
                        self.source,
                        &self.source_label,
                        field,
                        "value",
                        "analyzer_identifier",
                    )?;
                    family = Some(self.metadata_string_text(value)?.into());
                }
                "analyzer_resource_field" => {
                    let value = required_field(
                        self.source,
                        &self.source_label,
                        field,
                        "value",
                        "analyzer_identifier",
                    )?;
                    resource = Some(self.metadata_string_text(value)?.into());
                }
                "analyzer_split_field" => {
                    let value = required_field(
                        self.source,
                        &self.source_label,
                        field,
                        "value",
                        "sudachi_split",
                    )?;
                    split = Some(self.metadata_string_text(value)?.into());
                }
                "analyzer_segmentation_field" => {
                    let mut values = field.walk();
                    for value in field.children_by_field_name("value", &mut values) {
                        let decoded: CompactString = self.metadata_string_text(value)?.into();
                        if segmentation.contains(&decoded) {
                            return Err(self.error(
                                value,
                                DiagnosticCode::Syntax,
                                "duplicate analyzer segmentation mode",
                            ));
                        }
                        segmentation.push(decoded);
                    }
                }
                _ => {
                    return Err(self.error(
                        field,
                        DiagnosticCode::UnknownNode,
                        "unknown analyzer field",
                    ));
                }
            }
        }
        let family = family.ok_or_else(|| {
            self.error(
                map,
                DiagnosticCode::Syntax,
                "analyzer declaration requires `family`",
            )
        })?;
        Ok(ParsedAnalyzerConstraint {
            family,
            resource,
            split,
            segmentation: segmentation.into_boxed_slice(),
        })
    }

    /// Lowers a `schema` block into the catalog's declarations.
    ///
    /// An empty block is legal and meaningful: it closes the catalog to
    /// compiler-owned keys alone.
    fn lower_schema_block(&mut self, block: Node<'_>) -> Result<CatalogSchema, CompileError> {
        self.check_recovery_node(block)?;
        let mut schema = CatalogSchema::default();
        let mut cursor = block.walk();
        for child in block.named_children(&mut cursor) {
            match child.kind() {
                "comment" => {}
                "schema_entry" => {
                    let (key, entry) = self.lower_schema_entry(child)?;
                    schema.insert(key, entry).map_err(|violation| {
                        self.error_at_span(
                            violation.span,
                            DiagnosticCode::Syntax,
                            violation.message,
                        )
                    })?;
                }
                _ => {
                    return Err(self.error(
                        child,
                        DiagnosticCode::UnknownNode,
                        "unknown named node in schema block",
                    ));
                }
            }
        }
        Ok(schema)
    }

    fn lower_schema_entry(
        &mut self,
        node: Node<'_>,
    ) -> Result<(CompactString, SchemaEntry), CompileError> {
        self.check_recovery_node(node)?;
        self.charge_metadata_bytes(node)?;

        let visibility = match node.child_by_field_name("visibility") {
            None => None,
            Some(kind) => Some(match self.text(kind)? {
                "pattern" => DefinitionVisibility::Pattern,
                "fragment" => DefinitionVisibility::Fragment,
                other => {
                    return Err(self.error(
                        kind,
                        DiagnosticCode::UnknownNode,
                        format!("unknown definition kind `{other}`"),
                    ));
                }
            }),
        };
        let key_node = required_field(self.source, &self.source_label, node, "key", "identifier")?;
        let type_node = required_field(
            self.source,
            &self.source_label,
            node,
            "type",
            "metadata_type",
        )?;
        let type_name = self.text(type_node)?;
        let declared = MetadataType::parse(type_name).ok_or_else(|| {
            self.error(
                type_node,
                DiagnosticCode::UnknownNode,
                format!(
                    "unknown metadata type `{type_name}`; expected one of {}",
                    MetadataType::ALL
                        .map(|declared| format!("`{}`", declared.name()))
                        .join(", ")
                ),
            )
        })?;
        let required = node.child_by_field_name("required").is_some();

        let mut members = None;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() != "metadata_value_set" {
                continue;
            }
            let mut values = Vec::new();
            let mut set_cursor = child.walk();
            for member in child.named_children(&mut set_cursor) {
                if member.kind() != "metadata_string" {
                    continue;
                }
                values.push(self.metadata_string_text(member)?);
            }
            members = Some(values);
        }

        Ok((
            CompactString::from(self.text(key_node)?),
            SchemaEntry {
                visibility,
                declared,
                required,
                members,
                span: self.span_of(key_node)?,
            },
        ))
    }

    /// Lowers a block's `metadata_entry` children into one keyed map.
    ///
    /// Rejects a repeated key at the later of the two, which is the one the
    /// author added. Rejects an `Unset` outright: a `defaults` entry declares
    /// the very value a per-definition `none` deletes, so an unset here has
    /// nothing it could mean.
    fn lower_entry_block(
        &mut self,
        block: Node<'_>,
    ) -> Result<HashMap<CompactString, LoweredEntry>, CompileError> {
        self.check_recovery_node(block)?;
        let mut entries = HashMap::new();
        let mut cursor = block.walk();
        for child in block.named_children(&mut cursor) {
            match child.kind() {
                "comment" => {}
                "identifier" if block.kind() == "bundle_block" => {}
                "metadata_entry" | "key_entry" | "skip_entry" => {
                    if block.kind() == "bundle_block" {
                        let key = required_field(
                            self.source,
                            &self.source_label,
                            child,
                            "key",
                            "identifier",
                        )?;
                        let text = self.text(key)?;
                        if schema::compiler_owned(text)
                            || matches!(text, "analyzer" | "vectors" | "labels")
                        {
                            return Err(self.error(key, DiagnosticCode::Syntax, format!("bundles supply descriptive metadata; write `{text}` on its definition")));
                        }
                    }
                    let (key, entry) = self.lower_entry(child)?;
                    let entry = match entry {
                        LoweredEntry::MetadataSet(entry) => LoweredEntry::MetadataSet(entry),
                        LoweredEntry::KeySet(key) => LoweredEntry::KeySet(key),
                        LoweredEntry::SkipSet(skip) => LoweredEntry::SkipSet(skip),
                        LoweredEntry::Unset { .. } => {
                            return Err(self.error_at_key(
                                child,
                                DiagnosticCode::UnsetOutsideAnnotation,
                                if block.kind() == "bundle_block" {
                                    "a bundle supplies values; write `override KEY: none` on a definition to remove a bundled value"
                                } else {
                                    "`none` unsets a file default from a definition's \
                                     annotation run; a `defaults` entry declares that \
                                     default and cannot unset it"
                                },
                            ));
                        }
                    };
                    if entries.insert(key, entry).is_some() {
                        return Err(self.error_at_key(
                            child,
                            DiagnosticCode::Syntax,
                            "duplicate metadata key",
                        ));
                    }
                }
                _ => {
                    return Err(self.error(
                        child,
                        DiagnosticCode::UnknownNode,
                        "unknown named node in metadata block",
                    ));
                }
            }
        }
        Ok(entries)
    }

    /// Lowers one `metadata_entry` to its key, typed value, and the key's span.
    ///
    /// Charges the entry's source bytes exactly once, here, where the author
    /// wrote them. Materializing a default into many definitions copies the
    /// *value*, not the source, so it must not charge again — see
    /// `charges_a_defaults_entry_source_bytes_once`.
    fn lower_metadata_entry(
        &mut self,
        node: Node<'_>,
    ) -> Result<(CompactString, LoweredEntry), CompileError> {
        self.check_recovery_subtree(node)?;
        self.charge_metadata_bytes(node)?;

        let key_node = required_field(self.source, &self.source_label, node, "key", "identifier")?;
        let value_node = node.child_by_field_name("value").ok_or_else(|| {
            self.error(node, DiagnosticCode::Syntax, "metadata entry has no value")
        })?;
        let span = self.span_of(key_node)?;
        let key = CompactString::from(self.text(key_node)?);
        if key == "key" {
            return Err(self.error_at_span(
                span,
                DiagnosticCode::Syntax,
                "`key:` uses a non-empty ordered projection list, for example `key: [unidic.pos1, $head.norm]`",
            ));
        }
        if value_node.kind() == "metadata_none" {
            return Ok((key, LoweredEntry::Unset { span }));
        }
        let value = self.lower_metadata_value(value_node)?;
        Ok((
            key,
            LoweredEntry::MetadataSet(MetadataEntry {
                value,
                span,
                inherited: false,
            }),
        ))
    }

    fn lower_entry(
        &mut self,
        node: Node<'_>,
    ) -> Result<(CompactString, LoweredEntry), CompileError> {
        match node.kind() {
            "metadata_entry" => self.lower_metadata_entry(node),
            "key_entry" => self.lower_key_entry(node),
            "skip_entry" => self.lower_skip_entry(node),
            _ => Err(self.error(
                node,
                DiagnosticCode::UnknownNode,
                "unknown annotation entry",
            )),
        }
    }

    /// Rejects a `skip:` written on a definition that never matches on its
    /// own. One inherited from `defaults` does not apply there.
    fn reject_explicit_skip(
        &self,
        skip: Option<&ParsedSkip>,
        kind: &str,
    ) -> Result<(), CompileError> {
        match skip {
            Some(skip) if !skip.inherited => Err(self.error_at_span(
                skip.key_span,
                DiagnosticCode::SkipUnsupported,
                format!("`skip:` applies only to patterns, not to {kind}"),
            )),
            _ => Ok(()),
        }
    }

    fn lower_skip_entry(
        &mut self,
        node: Node<'_>,
    ) -> Result<(CompactString, LoweredEntry), CompileError> {
        self.check_recovery_subtree(node)?;
        self.charge_metadata_bytes(node)?;
        let key_node = required_field(self.source, &self.source_label, node, "key", "identifier")?;
        let value_node = node
            .child_by_field_name("value")
            .ok_or_else(|| self.error(node, DiagnosticCode::Syntax, "skip entry has no value"))?;
        let key_span = self.span_of(key_node)?;
        if value_node.kind() == "metadata_none" {
            return Ok(("skip".into(), LoweredEntry::Unset { span: key_span }));
        }
        let name_node = value_node.child_by_field_name("name").ok_or_else(|| {
            self.error(
                value_node,
                DiagnosticCode::Syntax,
                "skip entry names no test",
            )
        })?;
        Ok((
            "skip".into(),
            LoweredEntry::SkipSet(ParsedSkip {
                test: self.text(name_node)?.into(),
                test_span: self.span_of(value_node)?,
                key_span,
                inherited: false,
            }),
        ))
    }

    fn lower_key_entry(
        &mut self,
        node: Node<'_>,
    ) -> Result<(CompactString, LoweredEntry), CompileError> {
        self.check_recovery_subtree(node)?;
        self.charge_metadata_bytes(node)?;
        let key_node = required_field(self.source, &self.source_label, node, "key", "identifier")?;
        let value_node = node
            .child_by_field_name("value")
            .ok_or_else(|| self.error(node, DiagnosticCode::Syntax, "key entry has no value"))?;
        let source_span = self.span_of(key_node)?;
        if value_node.kind() == "metadata_none" {
            return Ok(("key".into(), LoweredEntry::Unset { span: source_span }));
        }

        let mut projections = Vec::new();
        let mut attribute_spans = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor = value_node.walk();
        for projection_node in value_node.named_children(&mut cursor) {
            let deep = projection_node.kind() == "deep_key_projection";
            let projection_node = if deep {
                required_field(
                    self.source,
                    &self.source_label,
                    projection_node,
                    "relation",
                    "capture_key_projection",
                )?
            } else {
                projection_node
            };
            if matches!(
                projection_node.kind(),
                "lexical_term_projection" | "count_key_projection"
            ) {
                let projection = if projection_node.kind() == "count_key_projection" {
                    let capture = required_field(
                        self.source,
                        &self.source_label,
                        projection_node,
                        "capture",
                        "capture_reference",
                    )?;
                    KeyProjection::count(&self.binding_name(capture)?)
                } else {
                    KeyProjection::lexical_term()
                };
                if !seen.insert(projection.name()) {
                    return Err(self.error(
                        projection_node,
                        DiagnosticCode::InvalidPolicyValue,
                        "duplicate key projection",
                    ));
                }
                projections.push(projection);
                attribute_spans.push(None);
                continue;
            }
            let attribute_node = projection_node
                .child_by_field_name("attribute")
                .ok_or_else(|| {
                    self.error(
                        projection_node,
                        DiagnosticCode::Syntax,
                        "key projection has no attribute",
                    )
                })?;
            let edge_relation_syntax = match attribute_node.kind() {
                "attribute_key" => false,
                "edge_relation" => true,
                _ => {
                    return Err(self.error(
                        attribute_node,
                        DiagnosticCode::UnknownNode,
                        "key projection attribute has an unknown named node",
                    ));
                }
            };
            let attribute_span = self.span_of(attribute_node)?;
            let attribute_name = self.text(attribute_node)?;
            let attribute = (!edge_relation_syntax)
                .then(|| AttributeKey::new(attribute_name))
                .transpose()
                .map_err(|error| {
                    self.error(
                        attribute_node,
                        DiagnosticCode::InvalidPolicyValue,
                        format!("invalid token attribute `{attribute_name}`: {error}"),
                    )
                })?;
            let projection = match projection_node.kind() {
                "match_key_projection" => KeyProjection::match_attribute(
                    attribute.expect("match projections use an attribute_key"),
                ),
                "capture_key_projection" => {
                    let capture_node = required_field(
                        self.source,
                        &self.source_label,
                        projection_node,
                        "capture",
                        "capture_reference",
                    )?;
                    let component = match projection_node.child_by_field_name("component") {
                        None => KeyComponent::Sole,
                        Some(component_node) => {
                            let name = self.text(component_node)?;
                            KeyComponent::from_name(name).ok_or_else(|| {
                                self.error(
                                    component_node,
                                    DiagnosticCode::InvalidPolicyValue,
                                    format!(
                                        "`{name}` is not a key component; expected one of {}",
                                        KeyComponent::EXPLICIT_NAMES.join(", ")
                                    ),
                                )
                            })?
                        }
                    };
                    let name = self.capture_name(capture_node)?;
                    if edge_relation_syntax {
                        if component != KeyComponent::Sole {
                            return Err(self.error(
                                projection_node,
                                DiagnosticCode::InvalidPolicyValue,
                                "an enhanced edge relation has no span component",
                            ));
                        }
                        KeyProjection::unresolved_edge_relation(name)
                    } else {
                        KeyProjection::capture(
                            name,
                            component,
                            attribute.expect("ordinary capture projections use an attribute_key"),
                        )
                    }
                }
                "lexical_segments_projection" => KeyProjection::lexical_segments(
                    attribute.expect("lexical projections use an attribute_key"),
                ),
                _ => {
                    return Err(self.error(
                        projection_node,
                        DiagnosticCode::UnknownNode,
                        "unknown key projection",
                    ));
                }
            };
            let projection = if deep {
                if projection.attribute.as_str() != "dep.rel"
                    || !matches!(
                        projection.target,
                        crate::fsm::KeyTarget::Capture {
                            component: KeyComponent::Sole,
                            ..
                        }
                    )
                {
                    return Err(self.error(
                        projection_node,
                        DiagnosticCode::InvalidPolicyValue,
                        "deep(...) requires a single-token dependency relation or a named edge relation",
                    ));
                }
                projection.with_deep_feature()
            } else {
                projection
            };
            let canonical = projection.name();
            if !seen.insert(canonical.clone()) {
                return Err(self.error(
                    projection_node,
                    DiagnosticCode::InvalidPolicyValue,
                    format!("duplicate key projection `{canonical}`"),
                ));
            }
            projections.push(projection);
            attribute_spans.push(Some(attribute_span));
        }
        Ok((
            "key".into(),
            LoweredEntry::KeySet(ParsedKey {
                attribute_spans,
                projections,
                source_span,
                inherited: false,
            }),
        ))
    }

    /// Charges one authored metadata node against the source-byte budget.
    ///
    /// Leading indentation is outside the node, and `metadata_entry` ends at
    /// its value, so its byte range contains no line terminator.
    fn charge_metadata_bytes(&mut self, node: Node<'_>) -> Result<(), CompileError> {
        self.stats.metadata_bytes = self
            .stats
            .metadata_bytes
            .checked_add(node.byte_range().len())
            .ok_or_else(|| {
                self.error(
                    node,
                    DiagnosticCode::LimitExceeded,
                    "metadata byte count overflowed",
                )
            })?;
        if self.stats.metadata_bytes > self.limits.max_metadata_bytes() {
            return Err(self.error(
                node,
                DiagnosticCode::LimitExceeded,
                "lingrep patterns metadata exceeds the metadata byte limit",
            ));
        }
        Ok(())
    }

    fn lower_metadata_value(&mut self, node: Node<'_>) -> Result<Value, CompileError> {
        match node.kind() {
            "metadata_string" => Ok(Value::String(self.metadata_string_text(node)?)),
            "metadata_number" => {
                let text = self.text(node)?;
                let number = text.parse::<serde_json::Number>().map_err(|error| {
                    self.error(
                        node,
                        DiagnosticCode::Syntax,
                        format!("invalid metadata number: {error}"),
                    )
                })?;
                Ok(Value::Number(number))
            }
            "metadata_boolean" => Ok(Value::Bool(self.text(node)? == "true")),
            "metadata_list" => {
                let mut items = Vec::new();
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() == "comment" {
                        continue;
                    }
                    items.push(self.lower_metadata_value(child)?);
                }
                Ok(Value::Array(items))
            }
            "metadata_map" => {
                let mut map = serde_json::Map::new();
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() == "comment" {
                        continue;
                    }
                    // A map key is an identifier or a capture reference; the
                    // JSON key is the node's text either way, so `$head` stays
                    // `$head` and `key:`'s component spelling is unchanged.
                    let key_node = child.child_by_field_name("key").ok_or_else(|| {
                        self.error(child, DiagnosticCode::Syntax, "map entry has no key")
                    })?;
                    let key = if key_node.kind() == "capture_reference" {
                        format!("${}", self.capture_name(key_node)?)
                    } else if key_node.kind() == "qualified_capture_name" {
                        self.capture_name(key_node)?.into()
                    } else {
                        self.text(key_node)?.to_owned()
                    };
                    let value_node = child.child_by_field_name("value").ok_or_else(|| {
                        self.error(child, DiagnosticCode::Syntax, "map entry has no value")
                    })?;
                    let value = self.lower_metadata_value(value_node)?;
                    if map.insert(key.clone(), value).is_some() {
                        return Err(self.error(
                            key_node,
                            DiagnosticCode::Syntax,
                            format!("duplicate key `{key}` in metadata map"),
                        ));
                    }
                }
                Ok(Value::Object(map))
            }
            "metadata_none" => Err(self.error(
                node,
                DiagnosticCode::UnsetOutsideAnnotation,
                "`none` is legal only as an annotation entry's whole value, \
                 where it unsets the file default for that key",
            )),
            other => Err(self.error(
                node,
                DiagnosticCode::Syntax,
                format!("unknown metadata value node `{other}`"),
            )),
        }
    }

    /// The decoded contents of a `metadata_string` token.
    ///
    /// Handed to `serde_json`, which already implements JSON string semantics
    /// exactly. The grammar's token and JSON's string grammar agree, so
    /// hand-rolling escape handling here would only be a second, divergent
    /// implementation of one specification.
    fn metadata_string_text(&self, node: Node<'_>) -> Result<String, CompileError> {
        serde_json::from_str::<String>(self.text(node)?).map_err(|error| {
            self.error(
                node,
                DiagnosticCode::Syntax,
                format!("invalid metadata string: {error}"),
            )
        })
    }

    fn span_of(&self, node: Node<'_>) -> Result<SourceSpan, CompileError> {
        SourceSpan::new(self.source_id, node.byte_range()).map_err(|_| {
            self.error(
                node,
                DiagnosticCode::LimitExceeded,
                "source span exceeds the supported offset range",
            )
        })
    }

    /// Reports at an entry's `key` field rather than at the whole entry.
    ///
    /// A duplicate is a fact about the key, and the author fixes it by deleting
    /// or renaming that key — not the value beside it.
    fn error_at_key(
        &self,
        entry: Node<'_>,
        code: DiagnosticCode,
        message: impl Into<String>,
    ) -> CompileError {
        let target = entry.child_by_field_name("key").unwrap_or(entry);
        self.error(target, code, message)
    }

    fn error_at_span(
        &self,
        span: SourceSpan,
        code: DiagnosticCode,
        message: impl Into<String>,
    ) -> CompileError {
        let range = span.byte_range();
        error_at_range(
            self.source,
            Arc::clone(&self.source_label),
            range.start as usize..range.end as usize,
            code,
            message,
        )
    }

    fn refuse_draft(&self, refusal: DraftRefusal) -> CompileError {
        self.error_at_span(refusal.span, refusal.code, refusal.message)
    }

    /// Fails with the `dangling_run` error if the draft holds such a run.
    fn refuse_dangling_run(&self, draft: &DocumentDraft) -> Result<(), CompileError> {
        match draft.dangling_run() {
            Some(refusal) => Err(self.refuse_draft(refusal)),
            None => Ok(()),
        }
    }

    fn lower_set_definition(&mut self, node: Node<'_>) -> Result<ParsedSet, CompileError> {
        self.check_recovery_node(node)?;
        let name_node =
            required_field(self.source, &self.source_label, node, "name", "identifier")?;
        self.check_recovery_node(name_node)?;
        let name: CompactString = self.text(name_node)?.into();
        let members_node = required_field(
            self.source,
            &self.source_label,
            node,
            "members",
            "value_set",
        )?;
        self.check_recovery_node(members_node)?;

        // `commaSep1` makes an empty `{}` a parse error, so emptiness needs no
        // check of its own here.
        let mut members = Vec::new();
        let mut exact_members = Vec::new();
        let mut normalized_literals = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor = members_node.walk();
        for value_node in members_node.named_children(&mut cursor) {
            if value_node.kind() != "value" {
                return Err(self.error(
                    value_node,
                    DiagnosticCode::UnknownNode,
                    "unknown set member",
                ));
            }
            // As `surface` reads it, then as every other attribute does.
            let exact = self.decode_literal_value(value_node, false)?;
            let literal = self.nfc_literal(value_node, exact.clone());
            normalized_literals.extend(self.literal_warnings(&format!("definition `{name}`")));
            if !seen.insert(exact.clone()) {
                return Err(self.error(
                    value_node,
                    DiagnosticCode::Syntax,
                    "set members must be unique",
                ));
            }
            exact_members.push(exact);
            members.push(literal);
        }

        Ok(ParsedSet {
            name,
            members,
            exact_members,
            normalized_literals,
            span: self.span_of(node)?,
        })
    }

    /// Lowers `test NAME := <test>.` into a catalog-scoped predicate.
    ///
    /// The body goes through [`Self::lower_test`], the same function a `[…]`
    /// uses, which is what makes a named test mean exactly what writing it
    /// inline would have meant. Depth starts at 1 rather than at the depth of
    /// some enclosing expression: a declaration has no enclosing expression,
    /// and the nesting a reference contributes is bounded at resolution by the
    /// distribution budget instead.
    fn lower_test_definition(&mut self, node: Node<'_>) -> Result<ParsedTestDecl, CompileError> {
        self.check_recovery_node(node)?;
        let name_node =
            required_field(self.source, &self.source_label, node, "name", "identifier")?;
        self.check_recovery_node(name_node)?;
        let name: CompactString = self.text(name_node)?.into();
        let body_node = node.child_by_field_name("body").ok_or_else(|| {
            self.error(
                node,
                DiagnosticCode::Syntax,
                "test definition is missing its body",
            )
        })?;
        let body = self
            .lower_test(body_node, 1)
            .map_err(|diagnostic| CompileError::from_diagnostics(vec![diagnostic]))?;

        Ok(ParsedTestDecl {
            parameter: self.literal_parameter(node)?,
            name,
            body,
            span: self.span_of(node)?,
        })
    }

    /// Lowers `group NAME := key <op> value(s).` into a catalog-scoped
    /// membership predicate.
    ///
    /// Values are `metadata_string`s: the predicate reads metadata, and
    /// strings there are always quoted, so they decode through the same
    /// function an annotation value uses.
    fn lower_group_definition(&mut self, node: Node<'_>) -> Result<ParsedGroupDecl, CompileError> {
        self.check_recovery_node(node)?;
        let name_node =
            required_field(self.source, &self.source_label, node, "name", "identifier")?;
        self.check_recovery_node(name_node)?;
        let name: CompactString = self.text(name_node)?.into();
        let body = required_field(
            self.source,
            &self.source_label,
            node,
            "body",
            "group_predicate",
        )?;
        self.check_recovery_node(body)?;
        let key_node = required_field(self.source, &self.source_label, body, "key", "identifier")?;
        let key: CompactString = self.text(key_node)?.into();
        let operator_node = required_field(
            self.source,
            &self.source_label,
            body,
            "operator",
            "group_operator",
        )?;
        let operator = match operator_words(operator_node).as_slice() {
            ["="] => GroupOperator::Equals,
            ["!="] => GroupOperator::NotEquals,
            ["in"] => GroupOperator::In,
            ["not", "in"] => GroupOperator::NotIn,
            _ => {
                return Err(self.error(
                    operator_node,
                    DiagnosticCode::UnknownNode,
                    "unknown group operator",
                ));
            }
        };

        // `commaSep1` makes an empty `{}` a parse error, and the scalar forms
        // carry exactly one value, so emptiness needs no check of its own.
        let mut values: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor = body.walk();
        for value_node in body.children_by_field_name("value", &mut cursor) {
            if value_node.kind() != "metadata_string" {
                return Err(self.error(
                    value_node,
                    DiagnosticCode::UnknownNode,
                    "unknown group predicate value",
                ));
            }
            let value = self.metadata_string_text(value_node)?;
            // Rejected rather than deduplicated, exactly as a `set` member is:
            // the author meant one of them, and the compiler does not guess
            // which.
            if !seen.insert(value.clone()) {
                return Err(self.error(
                    value_node,
                    DiagnosticCode::Syntax,
                    "group predicate values must be unique",
                ));
            }
            values.push(value);
        }

        Ok(ParsedGroupDecl {
            name,
            key,
            operator,
            values,
            span: self.span_of(node)?,
        })
    }

    fn lower_definition_node(
        &mut self,
        node: Node<'_>,
        metadata: Metadata,
        key: Option<ParsedKey>,
        skip: Option<ParsedSkip>,
    ) -> Result<ParsedDefinition, CompileError> {
        self.check_recovery_node(node)?;
        let value_binding_sites = self.value_binding_sites;
        self.stats.definitions = self.stats.definitions.checked_add(1).ok_or_else(|| {
            self.error(
                node,
                DiagnosticCode::LimitExceeded,
                "definition count overflowed",
            )
        })?;
        if self.stats.definitions > self.limits.max_definitions() {
            return Err(self.error(
                node,
                DiagnosticCode::LimitExceeded,
                "lingrep patterns document exceeds the definition limit",
            ));
        }

        let name_node =
            required_field(self.source, &self.source_label, node, "name", "identifier")?;
        if node.kind() == "lexicon_definition" {
            self.reject_explicit_skip(skip.as_ref(), "a lexicon")?;
            let mut by = Vec::new();
            let mut members = Vec::new();
            let mut seen_by = HashSet::new();
            let mut seen_members = HashSet::new();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                match child.kind() {
                    "attribute_key" => {
                        let attribute_name = self.text(child)?;
                        let attribute = AttributeKey::new(attribute_name).map_err(|error| {
                            self.error(
                                child,
                                DiagnosticCode::InvalidPolicyValue,
                                format!("invalid token attribute `{attribute_name}`: {error}"),
                            )
                        })?;
                        if !matches!(attribute.as_str(), "text" | "norm") {
                            return Err(self.error(
                                child,
                                DiagnosticCode::InvalidPolicyValue,
                                "a lexicon `by` projection must be `text` or `norm`",
                            ));
                        }
                        if !seen_by.insert(attribute.clone()) {
                            return Err(self.error(
                                child,
                                DiagnosticCode::InvalidPolicyValue,
                                "duplicate lexicon `by` projection",
                            ));
                        }
                        by.push(attribute);
                    }
                    "metadata_string" => {
                        let decoded: CompactString = self.metadata_string_text(child)?.into();
                        let key = if by.iter().any(|key: &AttributeKey| key.as_str() == "text") {
                            LiteralKey::LexiconText
                        } else {
                            LiteralKey::Other
                        };
                        let decoded = self.normalized_literal(child, decoded, key);
                        if decoded.is_empty() {
                            return Err(self.error(
                                child,
                                DiagnosticCode::InvalidPolicyValue,
                                "a lexicon member must not be empty",
                            ));
                        }
                        if !seen_members.insert(decoded.clone()) {
                            return Err(self.error(
                                child,
                                DiagnosticCode::InvalidPolicyValue,
                                "duplicate decoded lexicon member",
                            ));
                        }
                        members.push(decoded);
                    }
                    _ => {}
                }
            }
            if by.is_empty() {
                return Err(self.error(
                    node,
                    DiagnosticCode::Syntax,
                    "a lexicon requires at least one `by` projection",
                ));
            }
            self.stats.lexicon_members = self
                .stats
                .lexicon_members
                .checked_add(members.len())
                .ok_or_else(|| {
                    self.error(
                        node,
                        DiagnosticCode::LimitExceeded,
                        "lexicon member count overflowed",
                    )
                })?;
            return Ok(ParsedDefinition {
                expression_range: None,
                has_value_binding: false,
                parameter: None,
                measures: Box::default(),
                interpretation: None,
                name: self.text(name_node)?.into(),
                body: ParsedDefinitionBody::Lexicon {
                    by: by.into_boxed_slice(),
                    members: members.into_boxed_slice(),
                },
                metadata,
                key,
                skip_test: None,
                span: self.span_of(node)?,
            });
        }
        let pattern_node = node.child_by_field_name("pattern").ok_or_else(|| {
            self.error(
                node,
                DiagnosticCode::Syntax,
                "pattern definition is missing its expression",
            )
        })?;
        let visibility = match node.child_by_field_name("kind") {
            None => DefinitionVisibility::Pattern,
            Some(kind) => match self.text(kind)? {
                "pattern" => DefinitionVisibility::Pattern,
                "fragment" => DefinitionVisibility::Fragment,
                _ => {
                    return Err(self.error(
                        kind,
                        DiagnosticCode::UnknownNode,
                        "unknown definition kind",
                    ));
                }
            },
        };
        if !is_expression_kind(pattern_node.kind()) {
            return Err(self.error(
                pattern_node,
                DiagnosticCode::UnknownNode,
                "unknown pattern expression node",
            ));
        }
        let parameter = self.literal_parameter(node)?;
        if parameter.is_some() && visibility != DefinitionVisibility::Fragment {
            return Err(self.error(
                node,
                DiagnosticCode::Syntax,
                "only fragments and tests may declare literal parameters",
            ));
        }
        let dependency = node.child_by_field_name("where");
        let focused = dependency.is_some_and(|n| n.kind() == "focused_dependency");
        let clause = match dependency {
            None => WhereClause::default(),
            Some(where_node) => {
                if visibility == DefinitionVisibility::Fragment {
                    return Err(self.error(
                        where_node,
                        DiagnosticCode::WhereOnFragment,
                        "a fragment may not declare a `where` clause: a \
                         fragment never emits, so the clause could act only \
                         through inclusion — declare it on the emitting \
                         pattern instead",
                    ));
                }
                if focused {
                    self.lower_focused_dependency(pattern_node, where_node)?
                } else {
                    self.lower_where_clause(where_node)?
                }
            }
        };

        let measures = match node.child_by_field_name("measure") {
            Some(clause) if visibility == DefinitionVisibility::Fragment => {
                return Err(self.error(
                    clause,
                    DiagnosticCode::WhereOnFragment,
                    "measure requires an emitting pattern",
                ));
            }
            Some(clause) => self.lower_measures(clause)?,
            None => Box::default(),
        };
        let before_expr = self.stats;
        let mut expr = if focused && pattern_node.kind() == "node_pattern" {
            self.enter_expr(pattern_node, 1)?;
            ParsedExpr::NamedGroup {
                name: "focus".into(),
                expr: Box::new(self.lower_expr(pattern_node, 2)?),
                span: self.span_of(pattern_node)?,
            }
        } else {
            self.lower_expr(pattern_node, 1)?
        };
        let mut skip_test = None;
        match (visibility, skip) {
            (_, None) => {}
            (DefinitionVisibility::Fragment, Some(skip)) => {
                self.reject_explicit_skip(Some(&skip), "a fragment")?;
            }
            (DefinitionVisibility::Pattern, Some(skip)) if !self.rewrite_skip => {
                skip_test = Some(skip.test);
            }
            (DefinitionVisibility::Pattern, Some(skip)) => {
                skip_test = Some(skip.test.clone());
                expr =
                    super::skip::SkipRewrite::new(&skip)
                        .pattern(expr)
                        .map_err(|unsupported| {
                            let (span, message) = match unsupported {
                                super::skip::Unsupported::Reference { name, span } => (
                                    span,
                                    format!(
                                        "`skip:` cannot rewrite the reference to `{name}`; write \
                                     the body of `{name}` in place of the reference"
                                    ),
                                ),
                                super::skip::Unsupported::SameAs { span } => {
                                    (span, "`skip:` cannot be combined with `same_as`".to_owned())
                                }
                            };
                            self.error_at_span(span, DiagnosticCode::SkipUnsupported, message)
                        })?;
                // The rewritten expression replaces the authored one in the
                // counts.
                let (nodes, depth) = extent(&expr);
                self.stats.expression_nodes = before_expr
                    .expression_nodes
                    .checked_add(nodes)
                    .ok_or_else(|| {
                        self.error(
                            node,
                            DiagnosticCode::LimitExceeded,
                            "expression node count overflowed",
                        )
                    })?;
                self.stats.max_depth = before_expr.max_depth.max(depth);
            }
        }

        let mut definition = ParsedDefinition {
            expression_range: Some(self.span_of(pattern_node)?.byte_range()),
            has_value_binding: false,
            parameter,
            measures,
            interpretation: None,
            name: self.text(name_node)?.into(),
            body: ParsedDefinitionBody::Pattern {
                visibility,
                expr,
                relations: clause.relations,
                enhanced_relations: clause.enhanced_relations,
                node_constraints: clause.node_constraints,
                annotation_constraints: clause.annotation_constraints,
            },
            metadata,
            key,
            skip_test,
            span: SourceSpan::new(self.source_id, node.byte_range()).map_err(|_| {
                self.error(
                    node,
                    DiagnosticCode::LimitExceeded,
                    "source span exceeds the supported offset range",
                )
            })?,
        };
        if self.value_binding_sites != value_binding_sites {
            definition.has_value_binding = super::value_variables::validate(
                &definition,
                &self.sources,
                visibility == DefinitionVisibility::Pattern,
            )?;
        }
        Ok(definition)
    }

    fn lower_measures(
        &mut self,
        clause: Node<'_>,
    ) -> Result<Box<[super::model::ParsedMeasure]>, CompileError> {
        use super::model::{MeasureSource, NamedMeasure, Reducer, TreeLayer, TreeSeries};
        if clause.has_error() {
            self.check_recovery_subtree(clause)?;
        }
        let mut measures = Vec::new();
        for item in clause
            .named_children(&mut clause.walk())
            .filter(|n| n.kind() == "named_measure")
        {
            fn field<'t>(n: Node<'t>, key: &str) -> Node<'t> {
                n.child_by_field_name(key).expect("measure grammar field")
            }
            let name = self.binding_name(field(item, "name"))?;
            let value = field(item, "value");
            let tree = |this: &Self, n: Node<'_>| -> Result<TreeLayer, CompileError> {
                let source = n
                    .named_children(&mut n.walk())
                    .find(|n| n.kind() == "tree_source")
                    .expect("tree source");
                let layer = field(source, "layer");
                let kind = this.lower_span_kind(layer)?;
                Ok(match kind.as_str() {
                    "word" if layer.kind() != "metadata_string" => TreeLayer::Word,
                    "bunsetsu" => TreeLayer::Bunsetsu,
                    _ => TreeLayer::Span(kind.into()),
                })
            };
            let (reducer, source) = if value.kind() == "capture_depth" {
                (
                    Reducer::Max,
                    MeasureSource::Depth(
                        tree(self, value)?,
                        self.capture_name(field(value, "capture"))?,
                    ),
                )
            } else {
                let reducer = match self.text(field(value, "operator"))? {
                    "count" => Reducer::Count,
                    "mean" => Reducer::Mean,
                    _ => Reducer::Max,
                };
                let collection = field(value, "collection");
                let source = match collection.kind() {
                    "tree_collection" => {
                        let property = collection
                            .child_by_field_name("property")
                            .map(|n| self.text(n))
                            .transpose()?;
                        let series =
                            match (self.text(field(collection, "items"))?, property) {
                                ("links", Some("length")) => TreeSeries::Length,
                                ("nodes", Some("depth")) => TreeSeries::Depth,
                                ("boundaries", Some("open_links")) => TreeSeries::OpenLinks,
                                ("links", None) if reducer == Reducer::Count => TreeSeries::Length,
                                ("nodes", None) if reducer == Reducer::Count => TreeSeries::Depth,
                                ("boundaries", None) if reducer == Reducer::Count => {
                                    TreeSeries::OpenLinks
                                }
                                _ => return Err(self.error(
                                    collection,
                                    DiagnosticCode::Syntax,
                                    "expected a numeric property of the selected tree collection",
                                )),
                            };
                        MeasureSource::Tree(tree(self, collection)?, series)
                    }
                    "match_words" if reducer == Reducer::Count => MeasureSource::Words(
                        self.lower_token_test(field(collection, "test"), 1)
                            .map_err(|d| CompileError::from_diagnostics(vec![d]))?,
                    ),
                    "link_selection" | "link_lengths" => {
                        if collection.kind() == "link_selection" && reducer != Reducer::Count {
                            return Err(self.error(
                                collection,
                                DiagnosticCode::Syntax,
                                "select .length to reduce dependency lengths",
                            ));
                        }
                        let edge = if collection.kind() == "link_lengths" {
                            collection
                                .named_children(&mut collection.walk())
                                .find(|n| n.kind() == "link_selection")
                                .expect("link selection")
                        } else {
                            collection
                        };
                        MeasureSource::Links {
                            head: self.capture_name(field(edge, "head"))?,
                            labels: self.lower_relation_labels(field(edge, "label"))?,
                            test: self
                                .lower_token_test(field(edge, "test"), 1)
                                .map_err(|d| CompileError::from_diagnostics(vec![d]))?,
                        }
                    }
                    _ => {
                        return Err(self.error(
                            collection,
                            DiagnosticCode::Syntax,
                            "a word selection supports count",
                        ));
                    }
                };
                (reducer, source)
            };
            measures.push(NamedMeasure {
                name,
                span: self.span_of(item)?,
                reducer,
                source,
            });
        }
        Ok(measures.into_boxed_slice())
    }

    fn lower_span_kind(&self, layer: Node<'_>) -> Result<String, CompileError> {
        let kind = if layer.kind() == "metadata_string" {
            self.metadata_string_text(layer)?
        } else {
            let mut cursor = layer.walk();
            layer
                .named_children(&mut cursor)
                .filter(|n| n.kind() == "identifier")
                .map(|n| self.text(n))
                .collect::<Result<Vec<_>, _>>()?
                .join(".")
        };
        if kind.is_empty() {
            return Err(self.error(layer, DiagnosticCode::Syntax, "span layer must be nonempty"));
        }
        Ok(kind)
    }

    fn lower_span_path(
        &self,
        node: Node<'_>,
    ) -> Result<super::model::ParsedAnnotationConstraint, CompileError> {
        use super::model::ParsedAnnotationConstraint;
        if node.has_error() {
            self.check_recovery_subtree(node)?;
        }
        let layer = node
            .child_by_field_name("layer")
            .ok_or_else(|| self.error(node, DiagnosticCode::Syntax, "expected a span layer"))?;
        let kind = self.lower_span_kind(layer)?;
        let mut cursor = node.walk();
        let mut operands = Vec::new();
        let mut incoming_label = None;
        for child in node.children(&mut cursor) {
            match child.kind() {
                "metadata_string" if child.id() != layer.id() => {
                    incoming_label = Some(self.metadata_string_text(child)?);
                }
                "span_operand" => {
                    let mut operand = self.lower_span_operand(child)?;
                    operand.incoming_label = incoming_label.take();
                    operands.push(operand);
                }
                _ => {}
            }
        }
        Ok(ParsedAnnotationConstraint::SpanPath {
            kind,
            nodes: operands.into_boxed_slice(),
        })
    }

    fn lower_annotation_tests<T>(
        &self,
        node: Node<'_>,
        property: impl Fn(&str, String) -> Result<T, AnnotationPropertyError>,
    ) -> Result<Vec<T>, CompileError> {
        let mut cursor = node.walk();
        node.children_by_field_name("property", &mut cursor)
            .map(|test| {
                let key_node = required_field(
                    self.source,
                    &self.source_label,
                    test,
                    "key",
                    "span_layer_name",
                )?;
                let key = self.lower_span_kind(key_node)?;
                let value = test.child_by_field_name("value").ok_or_else(|| {
                    self.error(
                        test,
                        DiagnosticCode::Syntax,
                        "expected an annotation property value",
                    )
                })?;
                let value = if value.kind() == "metadata_string" {
                    self.metadata_string_text(value)?
                } else {
                    self.text(value)?.to_owned()
                };
                property(&key, value).map_err(|error| match error {
                    AnnotationPropertyError::Unknown => self.error(
                        key_node,
                        DiagnosticCode::Syntax,
                        "unknown annotation property in this constraint",
                    ),
                    AnnotationPropertyError::ExpectedBoolean => self.error(
                        test,
                        DiagnosticCode::Syntax,
                        format!("{key} requires true or false"),
                    ),
                })
            })
            .collect()
    }

    fn lower_alternate_reading(
        &self,
        node: Node<'_>,
    ) -> Result<super::model::ParsedAnnotationConstraint, CompileError> {
        use super::model::{ParsedAnnotationConstraint, ReadingField, ReadingPropertyTest};
        let capture = required_field(
            self.source,
            &self.source_label,
            node,
            "capture",
            "capture_reference",
        )?;
        let mut cursor = node.walk();
        let selector = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "annotation_selector")
            .ok_or_else(|| {
                self.error(
                    node,
                    DiagnosticCode::Syntax,
                    "expected an alternate reading selector",
                )
            })?;
        let properties = self.lower_annotation_tests(selector, |key, value| {
            ReadingField::from_key(key)
                .map(|field| ReadingPropertyTest { field, value })
                .ok_or(AnnotationPropertyError::Unknown)
        })?;
        Ok(ParsedAnnotationConstraint::Alternate {
            capture: (self.capture_name(capture)?, self.span_of(capture)?),
            properties,
        })
    }

    fn lower_span_operand(
        &self,
        operand: Node<'_>,
    ) -> Result<super::model::ParsedSpanOperand, CompileError> {
        use super::model::{ParsedSpanOperand, SpanPosition, SpanPropertyTest};
        let capture = required_field(
            self.source,
            &self.source_label,
            operand,
            "capture",
            "capture_reference",
        )?;
        let position = match operand.child_by_field_name("position") {
            None => SpanPosition::Inside,
            Some(p) => match self.text(p)? {
                "inside" => SpanPosition::Inside,
                "whole" => SpanPosition::Whole,
                "head" => SpanPosition::Head,
                _ => {
                    return Err(self.error(
                        p,
                        DiagnosticCode::Syntax,
                        "expected inside, whole or head",
                    ));
                }
            },
        };
        let label = operand
            .child_by_field_name("label")
            .map(|label| {
                if label.kind() == "metadata_string" {
                    self.metadata_string_text(label)
                } else {
                    Ok(self.text(label)?.to_owned())
                }
            })
            .transpose()?;
        let mut cursor = operand.walk();
        let properties = operand
            .named_children(&mut cursor)
            .find(|child| child.kind() == "annotation_selector")
            .map(|selector| {
                self.lower_annotation_tests(selector, |key, value| {
                    Ok(match key {
                        "feature" => SpanPropertyTest::Feature(value),
                        "memo" => SpanPropertyTest::Memo(value),
                        "dependency_type" => SpanPropertyTest::DependencyType(value),
                        "head_source" => SpanPropertyTest::HeadSource(value),
                        "case_frame" => SpanPropertyTest::CaseFrame(value),
                        "unfilled_case" => SpanPropertyTest::UnfilledCase(value),
                        _ => return Err(AnnotationPropertyError::Unknown),
                    })
                })
            })
            .transpose()?
            .unwrap_or_default();
        Ok(ParsedSpanOperand {
            capture: self.capture_name(capture)?,
            source: self.span_of(capture)?,
            position,
            label,
            incoming_label: None,
            properties,
        })
    }

    fn lower_document_link(
        &self,
        node: Node<'_>,
    ) -> Result<super::model::ParsedAnnotationConstraint, CompileError> {
        use super::model::{
            DocumentRelationFilter, ParsedAnnotationConstraint, RelationAnchor,
            RelationPropertyTest,
        };
        use crate::corpus::document_relations::RelationLayer;

        let get = |field| {
            node.child_by_field_name(field).ok_or_else(|| {
                self.error(node, DiagnosticCode::Syntax, "incomplete document relation")
            })
        };
        let layer_node = get("layer")?;
        let layer = match self.lower_span_kind(layer_node)?.as_str() {
            "pas" => RelationLayer::Pas,
            "bridging" => RelationLayer::Bridging,
            "coreference" => RelationLayer::Coreference,
            "discourse" => RelationLayer::Discourse,
            _ => {
                return Err(self.error(
                    layer_node,
                    DiagnosticCode::Syntax,
                    "expected pas, bridging, coreference or discourse",
                ));
            }
        };
        let (source, target) = (get("source")?, get("target")?);
        let (anchor, peer, anchor_end) = match (source.kind(), target.kind()) {
            ("span_operand", _) => (source, target, RelationAnchor::Source),
            (_, "span_operand") => (target, source, RelationAnchor::Target),
            _ => {
                return Err(self.error(
                    node,
                    DiagnosticCode::Syntax,
                    "document relation requires a captured span at one endpoint",
                ));
            }
        };
        let endpoint_name = self.lower_document_peer(peer)?;
        let edge_name = node
            .child_by_field_name("edge")
            .map(|name| self.capture_name(name))
            .transpose()?;
        let label = get("label")?;
        let label = (label.kind() != "any_relation")
            .then(|| self.metadata_string_text(label))
            .transpose()?;
        use RelationLayer::{Bridging, Coreference, Discourse, Pas};
        let anchor = self.lower_span_operand(anchor)?;
        let properties = self.lower_annotation_tests(node, |key, value| {
            let boolean = || {
                value
                    .parse::<bool>()
                    .map_err(|_| AnnotationPropertyError::ExpectedBoolean)
            };
            Ok(match (layer, key) {
                (Pas | Bridging, "argument_type") => RelationPropertyTest::ArgumentType(value),
                (Pas | Bridging | Coreference, "mode") => RelationPropertyTest::Mode(value),
                (Pas | Bridging, "optional") => RelationPropertyTest::Optional(boolean()?),
                (Discourse, "tag") => RelationPropertyTest::Tag(value),
                (Discourse, "explicit") => RelationPropertyTest::Explicit(boolean()?),
                _ => return Err(AnnotationPropertyError::Unknown),
            })
        })?;
        Ok(ParsedAnnotationConstraint::Relation {
            anchor,
            filter: DocumentRelationFilter {
                layer,
                label,
                anchor_end,
                endpoint_name,
                edge_name,
                properties,
            },
        })
    }

    fn lower_document_peer(&self, peer: Node<'_>) -> Result<Option<CompactString>, CompileError> {
        match peer.kind() {
            "anonymous_dependency_node" => Ok(None),
            "graph_node_binding" => {
                let predicate = peer.child_by_field_name("predicate").ok_or_else(|| {
                    self.error(peer, DiagnosticCode::Syntax, "missing endpoint selector")
                })?;
                if predicate.named_child_count() != 0 {
                    return Err(self.error(
                        predicate,
                        DiagnosticCode::Syntax,
                        "document endpoint bindings require []",
                    ));
                }
                let name = peer.child_by_field_name("name").ok_or_else(|| {
                    self.error(peer, DiagnosticCode::Syntax, "missing endpoint name")
                })?;
                Ok(Some(CompactString::new(self.text(name)?)))
            }
            _ => Err(self.error(
                peer,
                DiagnosticCode::Syntax,
                "document peer must be _ or a named endpoint such as mention:[]",
            )),
        }
    }

    fn lower_same_entity(
        &self,
        node: Node<'_>,
    ) -> Result<super::model::ParsedAnnotationConstraint, CompileError> {
        use super::model::ParsedAnnotationConstraint;
        use crate::corpus::document_relations::MembershipKind;
        let get = |field| {
            node.child_by_field_name(field).ok_or_else(|| {
                self.error(
                    node,
                    DiagnosticCode::Syntax,
                    "incomplete same_entity clause",
                )
            })
        };
        let membership = node
            .child_by_field_name("membership")
            .map(|child| self.text(child))
            .transpose()?;
        let membership = if membership == Some("nonidentical") {
            MembershipKind::Nonidentical
        } else {
            MembershipKind::Identity
        };
        Ok(ParsedAnnotationConstraint::SharedEntity {
            anchor: self.lower_span_operand(get("anchor")?)?,
            membership,
            endpoint_name: self.lower_document_peer(get("peer")?)?,
        })
    }

    fn lower_focused_dependency(
        &mut self,
        anchor: Node<'_>,
        arrow: Node<'_>,
    ) -> Result<WhereClause, CompileError> {
        use super::model::{
            DependencyLayer, DependentRequirement, ParsedEnhancedEndpoint, ParsedEnhancedRelation,
            RelationExtent,
        };
        if arrow.has_error() {
            self.check_recovery_subtree(arrow)?;
        }
        let focus_name = if anchor.kind() == "named_group" {
            self.capture_name(anchor)?
        } else {
            CompactString::from("focus")
        };
        let incoming = arrow.child_by_field_name("incoming").is_some();
        let label = required_field(self.source, &self.source_label, arrow, "label", "label_set")?;
        let labels = self.lower_relation_labels(label)?;
        let label_span = self.span_of(label)?;
        let peer = arrow.child_by_field_name("peer").ok_or_else(|| {
            self.error(
                arrow,
                DiagnosticCode::Syntax,
                "end the arrow with a token test, `_` or a named node",
            )
        })?;
        let span = self.span_of(peer)?;
        let focus_span = self.span_of(anchor)?;
        let polarity = RelationPolarity::Positive;
        let peer = match peer.kind() {
            "graph_node_binding" => self.lower_enhanced_endpoint(peer)?,
            "anonymous_dependency_node" | "node_pattern" => {
                let anonymous = peer.kind() == "anonymous_dependency_node";
                let test = if anonymous {
                    ParsedTest::And(Vec::new())
                } else {
                    self.lower_token_test(peer, 0)
                        .map_err(|diagnostic| CompileError::from_diagnostics(vec![diagnostic]))?
                };
                if !incoming {
                    let target = if anonymous {
                        ParsedRelationTarget::Anonymous { polarity, span }
                    } else {
                        ParsedRelationTarget::Predicate {
                            test,
                            span,
                            requirement: DependentRequirement::Exists,
                        }
                    };
                    return Ok(WhereClause {
                        relations: Box::new([ParsedRelation {
                            head: focus_name,
                            head_span: focus_span,
                            labels,
                            label_span,
                            target,
                        }]),
                        ..WhereClause::default()
                    });
                }
                ParsedEnhancedEndpoint::Binding {
                    name: "head".into(),
                    test,
                    span,
                }
            }
            _ => {
                return Err(self.error(
                    peer,
                    DiagnosticCode::UnknownNode,
                    "unknown dependency endpoint",
                ));
            }
        };
        let focus = ParsedEnhancedEndpoint::Reference {
            name: focus_name,
            span: focus_span,
        };
        let (head, dependent) = if incoming {
            (peer, focus)
        } else {
            (focus, peer)
        };
        Ok(WhereClause {
            enhanced_relations: Box::new([ParsedEnhancedRelation {
                regular: None,
                extent: RelationExtent::Edge,
                layer: DependencyLayer::Basic,
                polarity,
                head,
                labels,
                label_span,
                edge: None,
                dependent,
            }]),
            ..WhereClause::default()
        })
    }

    fn lower_where_clause(&mut self, node: Node<'_>) -> Result<WhereClause, CompileError> {
        self.check_recovery_node(node)?;
        let mut relations = Vec::new();
        let mut enhanced_relations = Vec::new();
        let mut node_constraints = Vec::new();
        let mut annotation_constraints = Vec::new();
        let mut cursor = node.walk();
        let constraints: Vec<_> = node
            .children_by_field_name("constraint", &mut cursor)
            .collect();
        for constraint in constraints {
            self.check_recovery_node(constraint)?;
            if constraint.kind() == "document_relation_constraint" {
                annotation_constraints.push(self.lower_document_link(constraint)?);
                continue;
            }
            if constraint.kind() == "same_entity_constraint" {
                annotation_constraints.push(self.lower_same_entity(constraint)?);
                continue;
            }
            if constraint.kind() == "alternate_reading_constraint" {
                annotation_constraints.push(self.lower_alternate_reading(constraint)?);
                continue;
            }
            if constraint.kind() == "span_constraint" {
                annotation_constraints.push(self.lower_span_path(constraint)?);
                continue;
            }
            if matches!(
                constraint.kind(),
                "order_constraint" | "next_word_constraint"
            ) {
                let mut cursor = constraint.walk();
                let operands = constraint
                    .children_by_field_name("operand", &mut cursor)
                    .map(|operand| self.lower_node_operand(operand))
                    .collect::<Result<_, CompileError>>()?;
                node_constraints.push(super::model::ParsedNodeConstraint {
                    operands,
                    comparison: if constraint.kind() == "next_word_constraint" {
                        super::model::NodeComparison::NextWord
                    } else {
                        super::model::NodeComparison::SourceOrder
                    },
                });
                continue;
            }
            if constraint.kind() == "attribute_comparison" {
                let side = |this: &mut Self, name: &str| {
                    let side = required_field(
                        this.source,
                        &this.source_label,
                        constraint,
                        name,
                        "capture_attribute",
                    )?;
                    let capture = required_field(
                        this.source,
                        &this.source_label,
                        side,
                        "capture",
                        "capture_reference",
                    )?;
                    let attribute = required_field(
                        this.source,
                        &this.source_label,
                        side,
                        "attribute",
                        "attribute_key",
                    )?;
                    let key = AttributeKey::new(this.text(attribute)?).map_err(|error| {
                        this.error(attribute, DiagnosticCode::Syntax, error.to_string())
                    })?;
                    Ok::<_, CompileError>(((this.capture_name(capture)?, this.span_of(side)?), key))
                };
                let (left, left_key) = side(self, "left")?;
                let (right, right_key) = side(self, "right")?;
                let operator = required_field(
                    self.source,
                    &self.source_label,
                    constraint,
                    "operator",
                    "attribute_operator",
                )?;
                let equal = match operator_words(operator).as_slice() {
                    ["="] => true,
                    ["!="] => false,
                    _ => {
                        return Err(self.error(
                            operator,
                            DiagnosticCode::Syntax,
                            "a comparison operator is `=` or `!=`",
                        ));
                    }
                };
                node_constraints.push(super::model::ParsedNodeConstraint {
                    operands: Box::new([left, right]),
                    comparison: super::model::NodeComparison::Attributes {
                        keys: [left_key, right_key],
                        equal,
                    },
                });
                continue;
            }
            match self.lower_relation(constraint)? {
                LoweredRelation::Basic(relation) => relations.push(relation),
                LoweredRelation::Graph(relation) => enhanced_relations.push(relation),
            }
        }
        Ok(WhereClause {
            relations: relations.into_boxed_slice(),
            enhanced_relations: enhanced_relations.into_boxed_slice(),
            node_constraints: node_constraints.into_boxed_slice(),
            annotation_constraints: annotation_constraints.into_boxed_slice(),
        })
    }

    /// Lowers one `relation_constraint`, diagnosing the endpoint and modifier
    /// combinations the relation model does not take.
    fn lower_relation(&mut self, constraint: Node<'_>) -> Result<LoweredRelation, CompileError> {
        use super::model::{DependencyLayer, ParsedEnhancedRelation, RelationExtent};
        let syntax = RelationSyntax::read(self, constraint)?;
        let polarity = if syntax.negated {
            RelationPolarity::Negative
        } else {
            RelationPolarity::Positive
        };
        if let Endpoint::Anonymous(node) | Endpoint::Predicate(node) = syntax.head {
            return Err(self.error(
                node,
                DiagnosticCode::InvalidRelationEndpoint,
                "a relation head is a capture, a graph-node binder or `basic_head(…)`",
            ));
        }
        let regular = if syntax.label.kind() == "regular_path" {
            Some(self.lower_regular_path(syntax.label)?)
        } else {
            None
        };
        if syntax.enhanced {
            if let (Some(_), Some(edge)) = (syntax.path, syntax.edge) {
                return Err(self.error(
                    edge,
                    DiagnosticCode::InvalidRelationModifier,
                    "an enhanced path cannot bind a single edge",
                ));
            }
            if let Some((boundary, _)) = syntax.boundary {
                return Err(self.error(
                    boundary,
                    DiagnosticCode::InvalidRelationModifier,
                    "`first` and `last` select an edge of a basic `+` path",
                ));
            }
            if let Endpoint::Anonymous(node) | Endpoint::Predicate(node) = syntax.dependent {
                return Err(self.error(
                    node,
                    DiagnosticCode::InvalidRelationEndpoint,
                    if syntax.negated {
                        "use an existing node such as `$d` or `basic_head($d)` for a negative enhanced edge"
                    } else {
                        "name the enhanced dependent with `d:[]`, reuse a bound node or use `basic_head($d)`"
                    },
                ));
            }
            self.reject_count(&syntax, "an enhanced relation")?;
            if let (true, Some(edge)) = (syntax.negated, syntax.edge) {
                return Err(self.error(
                    edge,
                    DiagnosticCode::InvalidRelationModifier,
                    "a negative enhanced edge cannot bind an edge",
                ));
            }
            let head = self.lower_enhanced_endpoint(syntax.head.node())?;
            let labels = if regular.is_some() {
                RelationLabels::Any
            } else {
                self.lower_relation_labels(syntax.label)?
            };
            let label_span = self.span_of(syntax.label)?;
            let edge = syntax
                .edge
                .map(|node| Ok((self.binding_name(node)?, self.span_of(node)?)))
                .transpose()?;
            return Ok(LoweredRelation::Graph(ParsedEnhancedRelation {
                extent: if syntax.path.is_some() {
                    RelationExtent::Path
                } else {
                    RelationExtent::Edge
                },
                layer: DependencyLayer::Enhanced,
                polarity,
                head,
                labels,
                label_span,
                regular,
                edge,
                dependent: self.lower_enhanced_endpoint(syntax.dependent.node())?,
            }));
        }
        for endpoint in [syntax.head, syntax.dependent] {
            if let Endpoint::BasicHead(node) = endpoint {
                return Err(self.error(
                    node,
                    DiagnosticCode::InvalidRelationEndpoint,
                    "`basic_head(…)` is an endpoint of an enhanced relation only",
                ));
            }
        }
        if let Some(edge) = syntax.edge {
            return Err(self.error(
                edge,
                DiagnosticCode::InvalidRelationModifier,
                "only a positive enhanced edge binds an edge",
            ));
        }
        let graph_dependent = || {
            Err(self.error(
                syntax.dependent.node(),
                DiagnosticCode::InvalidRelationEndpoint,
                "a basic edge with a graph-node binder ends at a capture",
            ))
        };
        let extent = match (syntax.path, syntax.boundary, syntax.head, syntax.dependent) {
            (None, Some((boundary, _)), _, _) => {
                return Err(self.error(
                    boundary,
                    DiagnosticCode::InvalidRelationModifier,
                    "`first` and `last` select an edge of a basic `+` path",
                ));
            }
            (Some(_), _, _, Endpoint::Anonymous(node) | Endpoint::Predicate(node)) => {
                return Err(self.error(
                    node,
                    DiagnosticCode::InvalidRelationEndpoint,
                    "a basic path ends at a capture or a graph-node binder",
                ));
            }
            (Some(_), boundary, _, _) => Some(boundary),
            (None, None, Endpoint::Binding(_), Endpoint::Binding(_)) => return graph_dependent(),
            (None, None, Endpoint::Binding(_), Endpoint::Anonymous(_) | Endpoint::Predicate(_)) => {
                return graph_dependent();
            }
            (None, None, Endpoint::Binding(_), _) | (None, None, _, Endpoint::Binding(_)) => {
                Some(None)
            }
            (None, None, _, _) => None,
        };
        let Some(boundary) = extent else {
            return self
                .lower_basic_edge(&syntax, polarity)
                .map(LoweredRelation::Basic);
        };
        self.reject_count(&syntax, "a graph-node binder or a basic path")?;
        let label_node = syntax.label;
        let extent = match boundary {
            Some((boundary, labels_node)) => {
                let labels = (
                    self.lower_relation_labels(labels_node)?,
                    self.span_of(labels_node)?,
                );
                if boundary.kind() == "first" {
                    RelationExtent::First(labels)
                } else {
                    RelationExtent::Last(labels)
                }
            }
            None if syntax.path.is_some() => RelationExtent::Path,
            None => RelationExtent::Edge,
        };
        Ok(LoweredRelation::Graph(ParsedEnhancedRelation {
            extent,
            layer: DependencyLayer::Basic,
            polarity,
            head: self.lower_enhanced_endpoint(syntax.head.node())?,
            labels: if regular.is_some() {
                RelationLabels::Any
            } else {
                self.lower_relation_labels(label_node)?
            },
            label_span: self.span_of(label_node)?,
            regular,
            edge: None,
            dependent: self.lower_enhanced_endpoint(syntax.dependent.node())?,
        }))
    }

    fn reject_count(
        &self,
        syntax: &RelationSyntax<'_>,
        relation: &str,
    ) -> Result<(), CompileError> {
        match (syntax.count, syntax.count_binding) {
            (Some(node), _) | (None, Some(node)) => Err(self.error(
                node,
                DiagnosticCode::InvalidQuantifier,
                format!("count on {relation}. Use a positive basic edge with a dependent token test to count dependents"),
            )),
            (None, None) => Ok(()),
        }
    }

    fn lower_basic_edge(
        &mut self,
        syntax: &RelationSyntax<'_>,
        polarity: RelationPolarity,
    ) -> Result<ParsedRelation, CompileError> {
        let head_node = syntax.head.node();
        let head: CompactString = self.capture_name(head_node)?;
        let count_binding = syntax
            .count_binding
            .map(|binding| {
                if syntax.negated {
                    return Err(self.error(
                        binding,
                        DiagnosticCode::InvalidQuantifier,
                        "a named count requires a positive edge",
                    ));
                }
                self.binding_name(binding)
            })
            .transpose()?;
        let target = match syntax.dependent {
            Endpoint::Capture(dependent_node) => {
                if let Some(count) = syntax.count.or(syntax.count_binding) {
                    return Err(self.error(
                        count,
                        DiagnosticCode::InvalidQuantifier,
                        "count on a basic edge to a capture. Use a dependent token test to count dependents",
                    ));
                }
                let dependent: CompactString = self.capture_name(dependent_node)?;
                if head == dependent {
                    return Err(self.error(
                        syntax.node,
                        DiagnosticCode::WhereSelfEdge,
                        format!(
                            "both endpoints of this basic edge name `${head}`. Use distinct captures"
                        ),
                    ));
                }
                ParsedRelationTarget::Captured {
                    polarity,
                    capture: dependent,
                    span: self.span_of(dependent_node)?,
                }
            }
            Endpoint::Anonymous(dependent_node) => {
                if let Some(count) = syntax.count.or(syntax.count_binding) {
                    return Err(self.error(
                        count,
                        DiagnosticCode::InvalidQuantifier,
                        "use a token test before a count, for example `[]{2}` for exactly two dependents",
                    ));
                }
                ParsedRelationTarget::Anonymous {
                    polarity,
                    span: self.span_of(dependent_node)?,
                }
            }
            Endpoint::Predicate(dependent_node) => ParsedRelationTarget::Predicate {
                requirement: match (syntax.negated, syntax.count) {
                    (true, Some(count)) => {
                        return Err(self.error(
                            count,
                            DiagnosticCode::InvalidQuantifier,
                            "use a count range without `not`",
                        ));
                    }
                    (false, Some(count)) => {
                        let (min, max) = self.lower_quantifier(count)?;
                        super::model::DependentRequirement::Count {
                            min,
                            max,
                            binding: count_binding,
                        }
                    }
                    (true, None) => super::model::DependentRequirement::Absent,
                    (false, None) => count_binding.map_or(
                        super::model::DependentRequirement::Exists,
                        super::model::DependentRequirement::Measure,
                    ),
                },
                test: self
                    .lower_token_test(dependent_node, 0)
                    .map_err(|diagnostic| CompileError::from_diagnostics(vec![diagnostic]))?,
                span: self.span_of(dependent_node)?,
            },
            Endpoint::Binding(node) | Endpoint::BasicHead(node) => {
                return Err(self.error(
                    node,
                    DiagnosticCode::UnknownNode,
                    "field dependent has an unknown named node",
                ));
            }
        };
        Ok(ParsedRelation {
            head,
            head_span: self.span_of(head_node)?,
            labels: self.lower_relation_labels(syntax.label)?,
            label_span: self.span_of(syntax.label)?,
            target,
        })
    }

    fn lower_enhanced_endpoint(
        &mut self,
        node: Node<'_>,
    ) -> Result<super::model::ParsedEnhancedEndpoint, CompileError> {
        use super::model::ParsedEnhancedEndpoint;
        let span = self.span_of(node)?;
        match node.kind() {
            "capture_reference" => Ok(ParsedEnhancedEndpoint::Reference {
                name: self.capture_name(node)?,
                span,
            }),
            "graph_node_binding" => {
                let name_node =
                    required_field(self.source, &self.source_label, node, "name", "identifier")?;
                let predicate = required_field(
                    self.source,
                    &self.source_label,
                    node,
                    "predicate",
                    "node_pattern",
                )?;
                Ok(ParsedEnhancedEndpoint::Binding {
                    name: CompactString::from(self.text(name_node)?),
                    test: self
                        .lower_token_test(predicate, 0)
                        .map_err(|diagnostic| CompileError::from_diagnostics(vec![diagnostic]))?,
                    span,
                })
            }
            "basic_head_endpoint" => {
                let dependent = required_field(
                    self.source,
                    &self.source_label,
                    node,
                    "dependent",
                    "capture_reference",
                )?;
                Ok(ParsedEnhancedEndpoint::BasicHead {
                    dependent: self.capture_name(dependent)?,
                    span,
                })
            }
            _ => Err(self.error(
                node,
                DiagnosticCode::UnknownNode,
                "enhanced relation endpoint has an unknown named node",
            )),
        }
    }

    /// The name and span of a `$name` operand of a `where` node constraint.
    fn lower_node_operand(
        &self,
        operand: Node<'_>,
    ) -> Result<(CompactString, SourceSpan), CompileError> {
        Ok((self.capture_name(operand)?, self.span_of(operand)?))
    }

    fn lower_regular_path(
        &mut self,
        node: Node<'_>,
    ) -> Result<Box<[super::model::ParsedPathOp]>, CompileError> {
        use super::model::PathOp;
        let mut ops = vec![PathOp::Accept, PathOp::Accept];
        if self.lower_path_part(node, 0, 1, 1, &mut ops)? {
            return Err(self.error(
                node,
                DiagnosticCode::InvalidRelationModifier,
                "every alternative in path(...) must consume an edge. Use + for one or more steps",
            ));
        }
        Ok(ops.into_boxed_slice())
    }

    // Fill a reserved entry slot, continuing at exit. Return whether a route
    // can reach exit without consuming an edge, even if it tests a word.
    fn lower_path_part(
        &mut self,
        node: Node<'_>,
        entry: usize,
        exit: usize,
        depth: usize,
        ops: &mut Vec<super::model::ParsedPathOp>,
    ) -> Result<bool, CompileError> {
        use super::model::PathOp;
        self.enter_expr(node, depth)?;
        self.check_recovery_node(node)?;
        let field = |name: &str| {
            node.child_by_field_name(name).ok_or_else(|| {
                self.error(
                    node,
                    DiagnosticCode::Syntax,
                    format!("missing {name} in path"),
                )
            })
        };
        match node.kind() {
            "regular_path" | "path_group" => {
                self.lower_path_part(field("body")?, entry, exit, depth + 1, ops)
            }
            "path_choice" | "path_sequence" => {
                let choice = node.kind() == "path_choice";
                let mut cursor = node.walk();
                let mut children = node
                    .children_by_field_name(
                        if choice { "alternative" } else { "item" },
                        &mut cursor,
                    )
                    .peekable();
                let mut start = entry;
                let mut nullable = !choice;
                while let Some(child) = children.next() {
                    let more = children.peek().is_some();
                    let mut from = start;
                    let mut to = exit;
                    if more {
                        start = ops.len();
                        ops.push(PathOp::Accept);
                        if choice {
                            let branch = ops.len();
                            ops.push(PathOp::Accept);
                            ops[from] = PathOp::Split(branch, start);
                            from = branch;
                        } else {
                            to = start;
                        }
                    }
                    let empty = self.lower_path_part(child, from, to, depth + 1, ops)?;
                    nullable = if choice {
                        nullable || empty
                    } else {
                        nullable && empty
                    };
                }
                Ok(nullable)
            }
            "path_repeat" => {
                let operator = field("operator")?.kind();
                let body = field("body")?;
                let slot = ops.len();
                ops.push(PathOp::Accept);
                let (from, to) = match operator {
                    "+" => {
                        ops[slot] = PathOp::Split(entry, exit);
                        (entry, slot)
                    }
                    "*" => {
                        ops[entry] = PathOp::Split(slot, exit);
                        (slot, entry)
                    }
                    "?" => {
                        ops[entry] = PathOp::Split(slot, exit);
                        (slot, exit)
                    }
                    _ => {
                        return Err(self.error(
                            node,
                            DiagnosticCode::Syntax,
                            "expected +, * or ? in path",
                        ));
                    }
                };
                if self.lower_path_part(body, from, to, depth + 1, ops)? && operator != "?" {
                    return Err(self.error(
                        node,
                        DiagnosticCode::InvalidRelationModifier,
                        "each iteration of * or + must consume an edge. Include the step in the repeated group",
                    ));
                }
                Ok(operator != "+")
            }
            "path_step" => {
                ops[entry] = PathOp::Step {
                    labels: (self.lower_relation_labels(node)?, self.span_of(node)?),
                    inverse: node.child_by_field_name("inverse").is_some(),
                    next: exit,
                };
                Ok(false)
            }
            "node_pattern" => {
                let predicates = self
                    .lower_token_test(node, depth)
                    .map_err(|d| CompileError::from_diagnostics(vec![d]))?;
                ops[entry] = PathOp::Test {
                    predicates,
                    next: exit,
                };
                Ok(true)
            }
            _ => Err(self.error(node, DiagnosticCode::UnknownNode, "unknown path expression")),
        }
    }

    fn lower_relation_labels(
        &mut self,
        node: Node<'_>,
    ) -> Result<RelationLabels<ParsedLabelTerm>, CompileError> {
        self.check_recovery_node(node)?;
        if node
            .named_child(0)
            .is_some_and(|child| child.kind() == "any_relation")
        {
            return Ok(RelationLabels::Any);
        }
        let mut cursor = node.walk();
        let term_nodes: Vec<_> = if node.kind() == "path_step" {
            if node
                .child_by_field_name("label")
                .is_some_and(|n| n.kind() == "path_wildcard")
            {
                return Ok(RelationLabels::Any);
            }
            node.children_by_field_name("label", &mut cursor).collect()
        } else {
            node.children_by_field_name("term", &mut cursor).collect()
        };
        let mut terms: Vec<ParsedLabelTerm> = Vec::with_capacity(term_nodes.len());
        for term_node in term_nodes {
            self.check_recovery_node(term_node)?;
            if term_node.kind() == "set_reference" {
                let name_node = term_node.child_by_field_name("name").ok_or_else(|| {
                    self.error(
                        term_node,
                        DiagnosticCode::Syntax,
                        "set reference is missing its name",
                    )
                })?;
                terms.push(ParsedLabelTerm::SetReference {
                    name: self.text(name_node)?.into(),
                    span: self.span_of(term_node)?,
                });
            } else if matches!(term_node.kind(), "relation_label" | "deep_relation_label") {
                let text = self.text(term_node)?;
                let labels = RelationLabel::parse_term(text).ok_or_else(|| {
                    self.error(
                        term_node,
                        DiagnosticCode::InvalidRelationLabel,
                        format!("`{text}` is not a well-formed dependency relation label"),
                    )
                })?;
                for label in labels {
                    if terms.iter().any(
                        |seen| matches!(seen, ParsedLabelTerm::Label(other) if *other == label),
                    ) {
                        return Err(self.error(
                            term_node,
                            DiagnosticCode::DuplicateRelationLabel,
                            format!(
                                "`{}` appears twice in one `where` label set; a dependent carries \
                             one `dep.rel`, so the repeat adds nothing and is more likely a \
                             typo than intent",
                                label.authored()
                            ),
                        ));
                    }
                    terms.push(ParsedLabelTerm::Label(label));
                }
            } else {
                return Err(self.error(
                    term_node,
                    DiagnosticCode::UnknownNode,
                    "unknown dependency relation term",
                ));
            }
        }
        Ok(RelationLabels::Listed(terms.into_boxed_slice()))
    }

    fn lower_expr(&mut self, node: Node<'_>, depth: usize) -> Result<ParsedExpr, CompileError> {
        self.check_recovery_node(node)?;
        self.check_depth(node, depth)?;
        match node.kind() {
            "quantified_pattern" => self.lower_quantified(node, depth),
            "bare_element" => {
                self.enter_expr(node, depth)?;
                Ok(ParsedExpr::Token(
                    self.literal_test(node)?,
                    self.span_of(node)?,
                ))
            }
            "node_pattern" => {
                self.enter_expr(node, depth)?;
                let test = self
                    .lower_token_test(node, depth)
                    .map_err(|diagnostic| CompileError::from_diagnostics(vec![diagnostic]))?;
                Ok(ParsedExpr::Token(test, self.span_of(node)?))
            }
            "sentence_start" => {
                self.enter_expr(node, depth)?;
                Ok(ParsedExpr::Assertion(PositionAssertion::SentenceStart))
            }
            "sentence_end" => {
                self.enter_expr(node, depth)?;
                Ok(ParsedExpr::Assertion(PositionAssertion::SentenceEnd))
            }
            "preceded_by" => self.lower_lookaround(
                node,
                depth,
                LookDirection::PrecededBy,
                LookPolarity::Positive,
            ),
            "not_preceded_by" => self.lower_lookaround(
                node,
                depth,
                LookDirection::PrecededBy,
                LookPolarity::Negative,
            ),
            "followed_by" => self.lower_lookaround(
                node,
                depth,
                LookDirection::FollowedBy,
                LookPolarity::Positive,
            ),
            "not_followed_by" => self.lower_lookaround(
                node,
                depth,
                LookDirection::FollowedBy,
                LookPolarity::Negative,
            ),
            "same_as" => {
                self.enter_expr(node, depth)?;
                let capture = required_field(
                    self.source,
                    &self.source_label,
                    node,
                    "capture",
                    "capture_reference",
                )?;
                let projection = match node.child_by_field_name("attribute") {
                    None => CaptureProjection(
                        AttributeKey::new("text").expect("form is a canonical attribute key"),
                    ),
                    Some(attribute) => {
                        let key = self.text(attribute)?;
                        CaptureProjection(AttributeKey::new(key).map_err(|error| {
                            self.error(
                                attribute,
                                DiagnosticCode::InvalidCaptureProjection,
                                format!("invalid capture projection `{key}`: {error}"),
                            )
                        })?)
                    }
                };
                Ok(ParsedExpr::SameAs {
                    name: self.capture_name(capture)?,
                    projection,
                    span: SourceSpan::new(self.source_id, node.byte_range()).map_err(|_| {
                        self.error(
                            node,
                            DiagnosticCode::LimitExceeded,
                            "span-equality source span exceeds the supported offset range",
                        )
                    })?,
                })
            }
            "pattern_reference" | "named_pattern_reference" => {
                self.enter_expr(node, depth)?;
                self.stats.reference_edges =
                    self.stats.reference_edges.checked_add(1).ok_or_else(|| {
                        self.error(
                            node,
                            DiagnosticCode::LimitExceeded,
                            "reference-edge count overflowed",
                        )
                    })?;
                let identifier =
                    required_field(self.source, &self.source_label, node, "name", "identifier")?;
                Ok(ParsedExpr::Reference {
                    argument: self.literal_argument(node)?,
                    name: self.text(identifier)?.into(),
                    instance: node
                        .child_by_field_name("instance")
                        .map(|alias| self.text(alias).map(CompactString::from))
                        .transpose()?,
                    span: SourceSpan::new(self.source_id, node.byte_range()).map_err(|_| {
                        self.error(
                            node,
                            DiagnosticCode::LimitExceeded,
                            "reference span exceeds the supported offset range",
                        )
                    })?,
                })
            }
            "pattern_sequence" => {
                self.enter_expr(node, depth)?;
                Ok(ParsedExpr::Sequence(
                    self.lower_expression_children(node, depth + 1)?,
                ))
            }
            "alternation" => {
                self.enter_expr(node, depth)?;
                Ok(ParsedExpr::Alternation(
                    self.lower_expression_children(node, depth + 1)?,
                ))
            }
            "intersection" => {
                self.enter_expr(node, depth)?;
                Ok(ParsedExpr::Intersection {
                    operands: self.lower_expression_children(node, depth + 1)?,
                    span: SourceSpan::new(self.source_id, node.byte_range()).map_err(|_| {
                        self.error(
                            node,
                            DiagnosticCode::LimitExceeded,
                            "intersection span exceeds the supported offset range",
                        )
                    })?,
                })
            }
            "any_order" => {
                self.enter_expr(node, depth)?;
                Ok(ParsedExpr::AnyOrder {
                    operands: self.lower_expression_children(node, depth + 1)?,
                    span: SourceSpan::new(self.source_id, node.byte_range()).map_err(|_| {
                        self.error(
                            node,
                            DiagnosticCode::LimitExceeded,
                            "any-order source span exceeds the supported offset range",
                        )
                    })?,
                })
            }
            "parenthesized_pattern" => {
                self.enter_expr(node, depth)?;
                let child = only_expression_child(self.source, &self.source_label, node)?;
                Ok(ParsedExpr::Group(Box::new(
                    self.lower_expr(child, depth + 1)?,
                )))
            }
            "named_group" => {
                self.enter_expr(node, depth)?;
                let name =
                    required_field(self.source, &self.source_label, node, "name", "identifier")?;
                let pattern = node.child_by_field_name("pattern").ok_or_else(|| {
                    self.error(
                        node,
                        DiagnosticCode::Syntax,
                        "named group is missing its expression",
                    )
                })?;
                if !is_expression_kind(pattern.kind()) {
                    return Err(self.error(
                        pattern,
                        DiagnosticCode::UnknownNode,
                        "unknown named-group expression node",
                    ));
                }
                Ok(ParsedExpr::NamedGroup {
                    name: self.text(name)?.into(),
                    expr: Box::new(self.lower_expr(pattern, depth + 1)?),
                    span: SourceSpan::new(self.source_id, node.byte_range()).map_err(|_| {
                        self.error(
                            node,
                            DiagnosticCode::LimitExceeded,
                            "capture source span exceeds the supported offset range",
                        )
                    })?,
                })
            }
            _ => Err(self.error(
                node,
                DiagnosticCode::UnknownNode,
                "unknown named expression node",
            )),
        }
    }

    fn lower_lookaround(
        &mut self,
        node: Node<'_>,
        depth: usize,
        direction: LookDirection,
        polarity: LookPolarity,
    ) -> Result<ParsedExpr, CompileError> {
        self.enter_expr(node, depth)?;
        let body = node.child_by_field_name("body").ok_or_else(|| {
            self.error(
                node,
                DiagnosticCode::Syntax,
                "lookaround is missing its body",
            )
        })?;
        if !is_expression_kind(body.kind()) {
            return Err(self.error(
                body,
                DiagnosticCode::UnknownNode,
                "unknown lookaround body node",
            ));
        }
        let span = SourceSpan::new(self.source_id, node.byte_range()).map_err(|_| {
            self.error(
                node,
                DiagnosticCode::LimitExceeded,
                "lookaround source span exceeds the supported offset range",
            )
        })?;
        let scope = node
            .child_by_field_name("scope")
            .map(|scope| {
                self.text(scope).map(|name| match name {
                    "document" => crate::fsm::LookaroundScope::Document,
                    kind => crate::fsm::LookaroundScope::Division(kind.into()),
                })
            })
            .transpose()?;
        Ok(ParsedExpr::Lookaround(LookaroundExpr {
            direction,
            polarity,
            scope,
            skip_reach: None,
            body: Box::new(self.lower_expr(body, depth + 1)?),
            span,
        }))
    }

    fn lower_quantified(
        &mut self,
        node: Node<'_>,
        depth: usize,
    ) -> Result<ParsedExpr, CompileError> {
        let mut expression = None;
        let mut quantifier = None;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "comment" => {}
                "quantifier" if quantifier.replace(child).is_none() => {}
                kind if is_expression_kind(kind) && expression.replace(child).is_none() => {}
                _ => {
                    return Err(self.error(
                        child,
                        DiagnosticCode::UnknownNode,
                        "unknown or duplicate quantified-pattern child",
                    ));
                }
            }
        }
        let expression = expression.ok_or_else(|| {
            self.error(
                node,
                DiagnosticCode::Syntax,
                "quantified pattern is missing its expression",
            )
        })?;
        let quantifier = quantifier.ok_or_else(|| {
            self.error(
                node,
                DiagnosticCode::Syntax,
                "quantified pattern is missing its quantifier",
            )
        })?;
        self.enter_expr(node, depth)?;
        let (min, max) = self.lower_quantifier(quantifier)?;
        Ok(ParsedExpr::Repeat {
            expr: Box::new(self.lower_expr(expression, depth + 1)?),
            min,
            max,
        })
    }

    fn lower_quantifier(&self, node: Node<'_>) -> Result<(usize, Option<usize>), CompileError> {
        let text = self.text(node)?;
        let bounds = match text {
            "?" => Some((0, Some(1))),
            "*" => Some((0, None)),
            "+" => Some((1, None)),
            text if text.starts_with('{') && text.ends_with('}') => {
                // Guarded by `starts_with('{') && ends_with('}')`, so both ends
                // are single-byte ASCII braces and the interior is a char slice.
                #[expect(
                    clippy::string_slice,
                    reason = "guarded by {{...}} brace delimiters, ASCII char boundaries"
                )]
                let inner = &text[1..text.len() - 1];
                if let Some((min, max)) = inner.split_once(',') {
                    let min = min.parse::<usize>().ok();
                    let max = if max.is_empty() {
                        Some(None)
                    } else {
                        max.parse::<usize>().ok().map(Some)
                    };
                    min.zip(max)
                } else {
                    inner
                        .parse::<usize>()
                        .ok()
                        .map(|exact| (exact, Some(exact)))
                }
            }
            _ => None,
        };
        let Some((min, max)) = bounds else {
            return Err(self.error(
                node,
                DiagnosticCode::InvalidQuantifier,
                "invalid quantifier",
            ));
        };
        if max.is_some_and(|max| min > max) {
            return Err(self.error(
                node,
                DiagnosticCode::InvalidQuantifier,
                "quantifier minimum exceeds its maximum",
            ));
        }
        Ok((min, max))
    }

    fn lower_expression_children(
        &mut self,
        node: Node<'_>,
        depth: usize,
    ) -> Result<Vec<ParsedExpr>, CompileError> {
        let mut expressions = Vec::with_capacity(node.named_child_count());
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if is_expression_kind(child.kind()) {
                expressions.push(self.lower_expr(child, depth)?);
            } else if child.kind() != "comment" {
                return Err(self.error(
                    child,
                    DiagnosticCode::UnknownNode,
                    "unknown sequence or alternation child",
                ));
            }
        }
        Ok(expressions)
    }

    /// Lowers a `[…]` body, maps all token attributes and compiles all
    /// regexes at one strict boundary.
    ///
    /// An empty bracket pair is [`ParsedTest::And`] over no operands, which
    /// distributes to exactly one empty branch — the zero-attribute predicate
    /// the runtime has always compiled to `CompiledPredicate::Empty`.
    fn lower_token_test(&mut self, node: Node<'_>, depth: usize) -> Result<ParsedTest, Diagnostic> {
        let mut body = None;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "comment" {
                continue;
            }
            if body.replace(child).is_some() {
                return Err(diagnostic_at(
                    self.source,
                    Arc::clone(&self.source_label),
                    child,
                    DiagnosticCode::UnknownNode,
                    "unknown token-predicate child",
                ));
            }
        }
        match body {
            None => Ok(ParsedTest::And(Vec::new())),
            Some(body) => self.lower_test(body, depth),
        }
    }

    fn lower_test(&mut self, node: Node<'_>, depth: usize) -> Result<ParsedTest, Diagnostic> {
        self.check_recovery_node(node)
            .map_err(|error| self.first_diagnostic(error, node))?;
        self.check_depth(node, depth)
            .map_err(|error| self.first_diagnostic(error, node))?;
        match node.kind() {
            "attribute" => Ok(ParsedTest::Attr(
                self.lower_attribute(node)
                    .map_err(|error| self.first_diagnostic(error, node))?,
            )),
            "attribute_conjunction" => Ok(ParsedTest::And(self.lower_test_operands(node, depth)?)),
            "test_disjunction" => Ok(ParsedTest::Or(self.lower_test_operands(node, depth)?)),
            "test_negation" => {
                // `seq('!', choice($.parenthesized_test, $.test_reference))`,
                // so exactly one named child and no field on it.
                let operand = only_test_child(self.source, &self.source_label, node)?;
                Ok(ParsedTest::Not(Box::new(
                    self.lower_test(operand, depth.saturating_add(1))?,
                )))
            }
            // Pure syntax, like `parenthesized_pattern`: the parentheses have
            // already done their work by grouping, and keeping a node for them
            // would make `(a)` and `a` distinct parsed trees.
            "parenthesized_test" => {
                let inner = only_test_child(self.source, &self.source_label, node)?;
                self.lower_test(inner, depth.saturating_add(1))
            }
            "test_reference" => {
                let name_node = node.child_by_field_name("name").ok_or_else(|| {
                    diagnostic_at(
                        self.source,
                        Arc::clone(&self.source_label),
                        node,
                        DiagnosticCode::Syntax,
                        "test reference is missing its name",
                    )
                })?;
                Ok(ParsedTest::Reference {
                    argument: self
                        .literal_argument(node)
                        .map_err(|error| self.first_diagnostic(error, node))?,
                    name: self
                        .text(name_node)
                        .map_err(|error| self.first_diagnostic(error, name_node))?
                        .into(),
                    span: self
                        .span_of(node)
                        .map_err(|error| self.first_diagnostic(error, node))?,
                })
            }
            _ => Err(diagnostic_at(
                self.source,
                Arc::clone(&self.source_label),
                node,
                DiagnosticCode::UnknownNode,
                "unknown token-predicate child",
            )),
        }
    }

    /// The operands of a flat `&` or `|` list.
    ///
    /// Both rules are `repeat1`, so the operands are direct named children and
    /// the recursion never sees a right-nested spine — the shape
    /// `attribute_conjunction`'s grammar comment demands.
    fn lower_test_operands(
        &mut self,
        node: Node<'_>,
        depth: usize,
    ) -> Result<Vec<ParsedTest>, Diagnostic> {
        let mut operands = Vec::with_capacity(node.named_child_count());
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "comment" {
                continue;
            }
            operands.push(self.lower_test(child, depth.saturating_add(1))?);
        }
        Ok(operands)
    }

    fn first_diagnostic(&self, error: CompileError, fallback_node: Node<'_>) -> Diagnostic {
        error.diagnostics.into_iter().next().unwrap_or_else(|| {
            diagnostic_at(
                self.source,
                Arc::clone(&self.source_label),
                fallback_node,
                DiagnosticCode::Syntax,
                "token-predicate lowering failed without a diagnostic",
            )
        })
    }

    /// Lowers one `[key op operand]` test.
    ///
    /// Returns [`ParsedAttr`] rather than [`AttrValue`] because `in`/`not in`
    /// admit a `set_reference`, whose members live in another document until
    /// the catalog is accumulated. Every other operator produces a
    /// [`ParsedAttrValue::Resolved`] here and is final.
    fn lower_attribute(&mut self, node: Node<'_>) -> Result<ParsedAttr, CompileError> {
        self.check_recovery_node(node)?;
        let key_node = required_field(
            self.source,
            &self.source_label,
            node,
            "attribute",
            "attribute_key",
        )?;
        self.check_recovery_node(key_node)?;
        let key = self.text(key_node)?;
        let attr = AttributeKey::new(key).map_err(|error| {
            self.error(
                key_node,
                DiagnosticCode::UnknownNode,
                format!("invalid token attribute `{key}`: {error}"),
            )
        })?;

        let operator_node = node.child_by_field_name("operator").ok_or_else(|| {
            self.error(
                node,
                DiagnosticCode::Syntax,
                "attribute is missing field operator",
            )
        })?;
        self.check_recovery_node(operator_node)?;
        let operator = AttributeOperator::of(&operator_words(operator_node)).ok_or_else(|| {
            self.error(
                operator_node,
                DiagnosticCode::Syntax,
                "unsupported attribute operator",
            )
        })?;

        self.lower_attribute_value(node, operator, attr)
    }

    fn literal_parameter(&mut self, node: Node<'_>) -> Result<Option<CompactString>, CompileError> {
        self.has_literal_bindings |= node.child_by_field_name("parameter").is_some();
        node.child_by_field_name("parameter")
            .map(|parameter| self.text(parameter).map(CompactString::from))
            .transpose()
    }

    fn literal_argument(
        &mut self,
        node: Node<'_>,
    ) -> Result<Option<super::model::LiteralArgument>, CompileError> {
        self.has_literal_bindings |= node.child_by_field_name("argument").is_some();
        node.child_by_field_name("argument")
            .map(|argument| {
                Ok(super::model::LiteralArgument {
                    value: self.decode_literal_value(argument, false)?,
                    span: self.span_of(argument)?,
                })
            })
            .transpose()
    }

    fn lower_attribute_value(
        &mut self,
        node: Node<'_>,
        AttributeOperator { mode, negated }: AttributeOperator,
        attr: AttributeKey,
    ) -> Result<ParsedAttr, CompileError> {
        if let Some(operand) = node
            .child_by_field_name("value")
            .filter(|operand| operand.kind() == "value_variable")
        {
            if !matches!((mode, negated), (AttributeMode::Exact, false)) {
                return Err(self.error(
                    operand,
                    DiagnosticCode::Syntax,
                    "a value variable requires positive scalar equality",
                ));
            }
            let name = self
                .text(operand)?
                .strip_prefix("${?")
                .and_then(|name| name.strip_suffix('}'))
                .expect("the grammar delimits a value variable with ${? and }");
            self.value_binding_sites += 1;
            return Ok(ParsedAttr {
                attr,
                value: ParsedAttrValue::ValueVariable {
                    name: name.into(),
                    span: self.span_of(operand)?,
                },
            });
        }
        if let Some(operand) = node
            .child_by_field_name("value")
            .filter(|operand| operand.kind() == "literal_parameter")
        {
            use super::model::LiteralComparison;
            let comparison = match (mode, negated) {
                (AttributeMode::Exact, false) => LiteralComparison::Equal,
                (AttributeMode::Exact, true) => LiteralComparison::NotEqual,
                (AttributeMode::Search, false) => LiteralComparison::Contains,
                (AttributeMode::Search, true) => LiteralComparison::NotContains,
                _ => {
                    return Err(self.error(
                        operand,
                        DiagnosticCode::Syntax,
                        "a literal parameter requires a scalar equality or substring test",
                    ));
                }
            };
            self.has_literal_bindings = true;
            let name = self
                .text(operand)?
                .strip_prefix("${")
                .and_then(|name| name.strip_suffix('}'))
                .expect("the grammar delimits a literal parameter with ${ and }");
            return Ok(ParsedAttr {
                attr,
                value: ParsedAttrValue::LiteralParameter {
                    name: name.into(),
                    comparison,
                    span: self.span_of(operand)?,
                },
            });
        }
        let key = LiteralKey::of(&attr);
        let value = match mode {
            // Exact mode. Literals only: a regex operand here silently read as
            // an unanchored search, which is the defect `~` exists to fix.
            AttributeMode::Exact => {
                let value_node =
                    required_field(self.source, &self.source_label, node, "value", "value")?;
                let literal = self.lower_literal_value(value_node, negated, key)?;
                if negated {
                    AttrValueType::NotIn(Arc::from(vec![literal]))
                } else {
                    AttrValueType::Single(literal)
                }
            }
            // Search mode: literals use substring containment and regexes use
            // `is_match` semantics.
            AttributeMode::Search => {
                let value_node =
                    required_field(self.source, &self.source_label, node, "value", "value")?;
                match self.lower_scalar_value(value_node, key)? {
                    AttrValueType::Single(literal) if negated => {
                        AttrValueType::NotContains(literal)
                    }
                    AttrValueType::Single(literal) => AttrValueType::Contains(literal),
                    AttrValueType::Regex(regex) if negated => AttrValueType::NotRegex(regex),
                    AttrValueType::Regex(regex) => AttrValueType::Regex(regex),
                    AttrValueType::OneOf(_)
                    | AttrValueType::NotIn(_)
                    | AttrValueType::SetHas(_)
                    | AttrValueType::SetHasAny(_)
                    | AttrValueType::SetNotHas(_)
                    | AttrValueType::SetNotHasAny(_)
                    | AttrValueType::Contains(_)
                    | AttrValueType::NotContains(_)
                    | AttrValueType::NotRegex(_) => {
                        return Err(self.error(
                            value_node,
                            DiagnosticCode::Syntax,
                            "`~` and `!~` accept a literal or a regex, not a set",
                        ));
                    }
                }
            }
            AttributeMode::Near => {
                let value_node =
                    required_field(self.source, &self.source_label, node, "value", "value")?;
                // Resolve the `near` operand as a word-vector vocabulary key.
                let word = self.lower_literal_value(value_node, negated, LiteralKey::Other)?;
                let threshold_node = required_field(
                    self.source,
                    &self.source_label,
                    node,
                    "threshold",
                    "similarity_threshold",
                )?;
                self.check_recovery_node(threshold_node)?;
                let threshold =
                    SimilarityThreshold::parse(self.text(threshold_node)?).ok_or_else(|| {
                        self.error(
                            threshold_node,
                            DiagnosticCode::Syntax,
                            "a `near` threshold is a cosine similarity between 0 and 1 with at \
                             most six decimal places",
                        )
                    })?;
                self.near.insert(
                    NearQuery {
                        word: word.clone(),
                        threshold,
                    },
                    NearResolution::NoTable,
                );
                return Ok(ParsedAttr {
                    attr,
                    value: ParsedAttrValue::Near {
                        word,
                        threshold,
                        negated,
                        span: self.span_of(node)?,
                    },
                });
            }
            AttributeMode::Has => {
                let value_node =
                    required_field(self.source, &self.source_label, node, "value", "value")?;
                let literal = self.lower_literal_value(value_node, negated, key)?;
                if negated {
                    AttrValueType::SetNotHas(literal)
                } else {
                    AttrValueType::SetHas(literal)
                }
            }
            AttributeMode::HasAny => {
                if let Some(reference) = node.child_by_field_name("set") {
                    self.check_recovery_node(reference)?;
                    let name_node = reference.child_by_field_name("name").ok_or_else(|| {
                        self.error(
                            reference,
                            DiagnosticCode::Syntax,
                            "set reference is missing its name",
                        )
                    })?;
                    return Ok(ParsedAttr {
                        attr,
                        value: ParsedAttrValue::SetAny {
                            name: self.text(name_node)?.into(),
                            negated,
                            span: self.span_of(reference)?,
                        },
                    });
                }
                let values_node =
                    required_field(self.source, &self.source_label, node, "values", "value_set")?;
                let mut values = self.lower_finite_values(values_node, negated, key)?;
                values.sort_unstable();
                if negated {
                    AttrValueType::SetNotHasAny(Arc::from(values))
                } else {
                    AttrValueType::SetHasAny(Arc::from(values))
                }
            }
            AttributeMode::Set => {
                // `attribute` offers two operands here: an inline `value_set`
                // and a `set_reference`. A reference cannot resolve at this
                // point — the set may be declared in another accumulated
                // document — so it is carried to `bind` instead.
                if let Some(reference) = node.child_by_field_name("set") {
                    self.check_recovery_node(reference)?;
                    let name_node = reference.child_by_field_name("name").ok_or_else(|| {
                        self.error(
                            reference,
                            DiagnosticCode::Syntax,
                            "set reference is missing its name",
                        )
                    })?;
                    return Ok(ParsedAttr {
                        attr,
                        value: ParsedAttrValue::Set {
                            name: self.text(name_node)?.into(),
                            negated,
                            span: self.span_of(reference)?,
                        },
                    });
                }
                let values_node =
                    required_field(self.source, &self.source_label, node, "values", "value_set")?;
                let values = self.lower_finite_values(values_node, negated, key)?;
                if negated {
                    AttrValueType::NotIn(Arc::from(values))
                } else {
                    AttrValueType::OneOf(Arc::from(values))
                }
            }
        };
        Ok(ParsedAttr {
            attr,
            value: ParsedAttrValue::Resolved(value),
        })
    }

    fn lower_finite_values(
        &mut self,
        values_node: Node<'_>,
        negated: bool,
        key: LiteralKey,
    ) -> Result<Vec<CompactString>, CompileError> {
        self.check_recovery_node(values_node)?;
        let mut values = Vec::new();
        let mut seen = HashSet::new();
        let mut text_keys = HashSet::new();
        let mut cursor = values_node.walk();
        for value_node in values_node.named_children(&mut cursor) {
            if value_node.kind() != "value" {
                return Err(self.error(
                    value_node,
                    DiagnosticCode::UnknownNode,
                    "unknown finite-set member",
                ));
            }
            let exact = self.decode_literal_value(value_node, negated)?;
            let literal = if key == LiteralKey::Surface {
                exact
            } else {
                self.nfc_literal(value_node, exact)
            };
            if !seen.insert(literal.clone()) {
                return Err(self.error(
                    value_node,
                    DiagnosticCode::Syntax,
                    "finite-set members must be unique",
                ));
            }
            if key == LiteralKey::Text {
                let folded = self.fold_text_literal(value_node, literal, key);
                if text_keys.insert(folded.clone()) {
                    values.push(folded);
                }
            } else {
                values.push(literal);
            }
        }
        if values.is_empty() {
            return Err(self.error(
                values_node,
                DiagnosticCode::Syntax,
                "finite sets must contain at least one value",
            ));
        }
        Ok(values)
    }

    fn lower_scalar_value(
        &mut self,
        value_node: Node<'_>,
        key: LiteralKey,
    ) -> Result<AttrValueType, CompileError> {
        self.check_recovery_node(value_node)?;
        let value = match value_node.named_child_count() {
            0 => self.lower_leaf_value(value_node, key)?,
            1 => {
                let child = value_node.named_child(0).ok_or_else(|| {
                    self.error(
                        value_node,
                        DiagnosticCode::Syntax,
                        "attribute value is missing",
                    )
                })?;
                match child.kind() {
                    "identifier" => AttrValueType::Single(self.text(child)?.into()),
                    "regex" => self.lower_regex(child, key)?,
                    _ => {
                        return Err(self.error(
                            child,
                            DiagnosticCode::UnknownNode,
                            "unknown attribute value node",
                        ));
                    }
                }
            }
            _ => {
                return Err(self.error(
                    value_node,
                    DiagnosticCode::UnknownNode,
                    "attribute value contains multiple named nodes",
                ));
            }
        };
        Ok(value)
    }

    fn lower_literal_value(
        &mut self,
        value_node: Node<'_>,
        negated: bool,
        key: LiteralKey,
    ) -> Result<CompactString, CompileError> {
        let exact = self.decode_literal_value(value_node, negated)?;
        Ok(self.normalized_literal(value_node, exact, key))
    }

    /// Lowers a value node that must be a literal.
    ///
    /// Serves `=`, `!=`, `in`, and `not in` — every operator whose operand
    /// rules exclude a regex. `negated` selects which match-mode operator the
    /// diagnostic recommends: recommending `!~` for a positive `in {…}` would
    /// send the author to the complement of what they wrote.
    fn decode_literal_value(
        &self,
        value_node: Node<'_>,
        negated: bool,
    ) -> Result<CompactString, CompileError> {
        self.check_recovery_node(value_node)?;
        let literal_node = match value_node.named_child_count() {
            0 => value_node,
            1 => value_node.named_child(0).ok_or_else(|| {
                self.error(
                    value_node,
                    DiagnosticCode::Syntax,
                    "literal value is missing",
                )
            })?,
            _ => {
                return Err(self.error(
                    value_node,
                    DiagnosticCode::UnknownNode,
                    "literal value contains multiple named nodes",
                ));
            }
        };
        let text = self.text(literal_node)?;
        if literal_node.kind() == "regex"
            || (text.len() >= 2 && text.starts_with('/') && text.ends_with('/'))
        {
            let operator = if negated { "!~" } else { "~" };
            return Err(self.error(
                literal_node,
                DiagnosticCode::Syntax,
                format!(
                    "regex operands belong to `{operator}`: write `{operator} /…/` for a \
                     substring search, or `{operator} /\\A(?:…)\\z/` for a whole-value match"
                ),
            ));
        }
        self.decode_literal_escapes(literal_node, text)
    }

    fn lower_leaf_value(
        &mut self,
        node: Node<'_>,
        key: LiteralKey,
    ) -> Result<AttrValueType, CompileError> {
        let text = self.text(node)?;
        if text.len() >= 2 && text.starts_with('/') && text.ends_with('/') {
            self.lower_regex(node, key)
        } else {
            let exact = self.decode_literal_escapes(node, text)?;
            Ok(AttrValueType::Single(
                self.normalized_literal(node, exact, key),
            ))
        }
    }

    /// Decode `\uXXXX` and `\\` in a non-regex literal value.
    ///
    /// Regex values are excluded: their backslashes belong to the regex engine.
    /// Every unrecognised escape is an error rather than a literal backslash,
    /// which keeps the remaining spellings available for later use.
    ///
    /// This is also the one place every unquoted literal passes through — `=`,
    /// `!=`, `in`, `not in`, `~`, `!~` and a `set` member alike — which is why
    /// [`Self::refuse_unspaced_pipe`] is called from here rather than from
    /// each operator's arm. Reaching it at all is what proves the value is not
    /// a regex.
    fn decode_literal_escapes(
        &self,
        node: Node<'_>,
        text: &str,
    ) -> Result<CompactString, CompileError> {
        self.refuse_unspaced_pipe(node, text)?;
        self.refuse_quoted_value(node, text)?;
        if !text.contains('\\') {
            return Ok(text.into());
        }
        let mut decoded = String::with_capacity(text.len());
        let mut characters = text.chars();
        while let Some(character) = characters.next() {
            if character != '\\' {
                decoded.push(character);
                continue;
            }
            match characters.next() {
                Some('\\') => decoded.push('\\'),
                Some('u') => {
                    let digits: String = characters.by_ref().take(4).collect();
                    // `from_str_radix` alone would accept a leading sign, so
                    // `\u+123` would name U+0123. Four hex digits means four
                    // hex digits.
                    let code = (digits.len() == 4
                        && digits.chars().all(|digit| digit.is_ascii_hexdigit()))
                    .then(|| u32::from_str_radix(&digits, 16).ok())
                    .flatten();
                    let Some(character) = code.and_then(char::from_u32) else {
                        return Err(self.error(
                            node,
                            DiagnosticCode::Syntax,
                            "`\\u` takes exactly four hexadecimal digits naming a Unicode scalar",
                        ));
                    };
                    decoded.push(character);
                }
                _ => {
                    return Err(self.error(
                        node,
                        DiagnosticCode::Syntax,
                        "unrecognised escape in a literal value; `\\uXXXX` and `\\\\` are the \
                         only ones, and every other `\\x` is reserved",
                    ));
                }
            }
        }
        Ok(decoded.into())
    }

    /// The literal `value` as the attribute it is compared with reads it:
    /// a `text` literal as its folded key, a `surface` literal as written,
    /// and any other in NFC.
    fn normalized_literal(
        &mut self,
        node: Node<'_>,
        value: CompactString,
        key: LiteralKey,
    ) -> CompactString {
        if key == LiteralKey::Surface {
            return value;
        }
        let normalized = self.nfc_literal(node, value);
        if matches!(key, LiteralKey::Text | LiteralKey::LexiconText) {
            return self.fold_text_literal(node, normalized, key);
        }
        normalized
    }

    fn nfc_literal(&mut self, node: Node<'_>, value: CompactString) -> CompactString {
        if unicode_normalization::is_nfc(&value) {
            value
        } else {
            let normalized: CompactString =
                NormalizationPolicy::Nfc.apply(value.to_string()).into();
            let (shown, written) = (normalized.clone(), code_points(&normalized));
            self.warn(node, DiagnosticCode::NormalizedLiteral, move |label| {
                format!(
                    "In {label}, the literal `{value}` ({}) is normalized to `{shown}` ({written}) for matching",
                    code_points(&value),
                )
            });
            normalized
        }
    }

    fn fold_text_literal(
        &mut self,
        node: Node<'_>,
        normalized: CompactString,
        key: LiteralKey,
    ) -> CompactString {
        let folded = text_key(&normalized);
        if folded != normalized.as_str() {
            let (shown, written) = (normalized.clone(), folded.clone());
            self.warn(node, DiagnosticCode::FoldedLiteral, move |label| {
                format!(
                    "In {label}, the `text` literal `{shown}` ({}) matches as its folded key \
                     `{written}` ({}). Test `surface` to match the exact spelling",
                    code_points(&shown),
                    code_points(&written),
                )
            });
            if key == LiteralKey::Text {
                return folded.into();
            }
        }
        normalized
    }

    fn warn(
        &mut self,
        node: Node<'_>,
        code: DiagnosticCode,
        message: impl FnOnce(&str) -> String + 'static,
    ) {
        self.literal_notes.push(LiteralNote {
            range: node.byte_range(),
            code,
            message: Box::new(message),
        });
    }

    /// Drains the pending literal notes as warnings in the definition `label`.
    fn literal_warnings(&mut self, label: &str) -> Vec<Diagnostic> {
        std::mem::take(&mut self.literal_notes)
            .into_iter()
            .map(|note| {
                let (line, column) = source_line_column(self.source.text, note.range.start);
                Diagnostic::warning_with_source_label(
                    note.code,
                    Arc::clone(&self.source_label),
                    note.range,
                    (note.message)(label),
                    line,
                    column,
                )
            })
            .collect()
    }

    /// Reject an unquoted literal that contains a `|`.
    ///
    /// The grammar's bare `value` token stops at `&` and does **not** stop at
    /// `|`, so `[text=a|text=b]` lowers to one atom whose value is the seven
    /// characters `a|text=b`. That predicate matches no token, emits nothing,
    /// and is indistinguishable from the phenomenon being absent — while
    /// `[text=a & unidic.pos1=N]` written unspaced means exactly what it looks like,
    /// which is what makes the wrong reading the natural one to write.
    ///
    /// Rejecting this spelling prevents a silently empty result. Literal pipes
    /// remain expressible because escape decoding runs after tokenization.
    ///
    /// Regex operands never reach here — [`Self::lower_leaf_value`] routes them
    /// to [`Self::lower_regex`] first — which is what keeps `[text~/a|b/]`,
    /// where `|` is legitimate alternation, accepted.
    fn refuse_unspaced_pipe(&self, node: Node<'_>, text: &str) -> Result<(), CompileError> {
        if !text.contains('|') {
            return Ok(());
        }
        Err(self.error(
            node,
            DiagnosticCode::PipeInBareValue,
            format!(
                "`|` does not end an unquoted value, so this value would be the literal \
                 `{text}`. Write `\\u007C` for a pipe inside the literal, or space the \
                 operands (`a | b`) for a disjunction"
            ),
        ))
    }

    /// Reject an unquoted literal wrapped in double quotes, metadata's quoting
    /// convention.
    ///
    /// lingrep patterns quotes metadata values always and token-test values never, so
    /// `[text="の"]` is well-formed and matches the three-character literal
    /// `"の"`. No corpus holds one, so the catalog compiles with no warning
    /// and reports zero matches, the same empty result that
    /// [`Self::refuse_unspaced_pipe`] rejects.
    ///
    /// Reached from [`Self::decode_literal_escapes`], so it covers every
    /// unquoted literal position at once: `=`, `!=`, `in`, `not in`, `has`,
    /// `has any` and a `set` member. Regex operands never arrive here, so
    /// `[text~/"/]` is untouched.
    ///
    /// The quotes a Japanese IME or a word processor types, typographic
    /// and corner brackets included, are rejected the same way.
    ///
    /// A literal that begins and ends with a quote remains expressible,
    /// because escape decoding runs after tokenization.
    fn refuse_quoted_value(&self, node: Node<'_>, text: &str) -> Result<(), CompileError> {
        const QUOTES: &[(&[char], &[char])] = &[
            (&['"'], &['"']),
            (&['“', '”'], &['“', '”']),
            (&['‘', '’'], &['‘', '’']),
            (&['「'], &['」']),
            (&['『'], &['』']),
            (&['＂'], &['＂']),
            (&['＇'], &['＇']),
        ];
        // `strip_suffix` after `strip_prefix` is what makes a lone `"` not a
        // wrapping pair: stripping the prefix leaves nothing for the suffix.
        let Some((open, inner, close)) = QUOTES.iter().find_map(|(opens, closes)| {
            let open = text.chars().next().filter(|first| opens.contains(first))?;
            let rest = text.strip_prefix(open)?;
            let close = rest
                .chars()
                .next_back()
                .filter(|last| closes.contains(last))?;
            Some((open, rest.strip_suffix(close)?, close))
        }) else {
            return Ok(());
        };
        let (open, close) = (u32::from(open), u32::from(close));
        Err(self.error(
            node,
            DiagnosticCode::QuotedAttributeValue,
            format!(
                "a token-test value is never quoted, so this value would be the literal \
                 `{text}`, quotes included. Write `{inner}` for the value itself, or \
                 `\\u{open:04X}{inner}\\u{close:04X}` if the quotes belong inside it"
            ),
        ))
    }

    fn lower_regex(
        &mut self,
        node: Node<'_>,
        key: LiteralKey,
    ) -> Result<AttrValueType, CompileError> {
        let text = self.text(node)?;
        let Some(inner) = text
            .strip_prefix('/')
            .and_then(|text| text.strip_suffix('/'))
        else {
            return Err(self.error(
                node,
                DiagnosticCode::InvalidRegex,
                "regex value is missing delimiters",
            ));
        };
        self.stats.regex_bytes =
            self.stats
                .regex_bytes
                .checked_add(inner.len())
                .ok_or_else(|| {
                    self.error(
                        node,
                        DiagnosticCode::LimitExceeded,
                        "regex byte count overflowed",
                    )
                })?;
        if self.stats.regex_bytes > self.limits.max_regex_bytes() {
            return Err(self.error(
                node,
                DiagnosticCode::LimitExceeded,
                "lingrep patterns regexes exceed the regex byte limit",
            ));
        }

        if !unicode_normalization::is_nfc(inner) {
            let (written, nfc) = (
                inner.to_owned(),
                NormalizationPolicy::Nfc.apply(inner.to_owned()),
            );
            self.warn(node, DiagnosticCode::RegexNotNfc, move |label| {
                format!(
                    "In {label}, the regex `/{written}/` is used as written and may miss NFC-normalized \
                     text. Check whether the NFC spelling `/{nfc}/` matches what you intended",
                )
            });
        }
        if key == LiteralKey::Text {
            // NFC first: a character only NFC changes is `RegexNotNfc`'s.
            let normalized = NormalizationPolicy::Nfc.apply(inner.to_owned());
            let folded = text_key(&normalized);
            if folded != normalized {
                let written = inner.to_owned();
                self.warn(node, DiagnosticCode::RegexNotFolded, move |label| {
                    format!(
                        "In {label}, the regex `/{written}/` is used as written, but `text` is the folded \
                         key, which never contains a character the fold changes. Check whether the folded spelling `/{folded}/` matches what you \
                         intended, or test `surface` for the exact spelling",
                    )
                });
            }
        }
        Regex::new(inner)
            .map(AttrValueType::Regex)
            .map_err(|_| self.error(node, DiagnosticCode::InvalidRegex, "invalid Rust regex"))
    }

    fn literal_test(&mut self, node: Node<'_>) -> Result<ParsedTest, CompileError> {
        let text: CompactString = self.text(node)?.into();
        let value = self.normalized_literal(node, text, LiteralKey::Text);
        Ok(ParsedTest::Attr(resolved_attr(AttrValue {
            attr: TokenAttributeIndex::Orth,
            value: AttrValueType::Single(value),
            complement: false,
        })))
    }

    fn enter_expr(&mut self, node: Node<'_>, depth: usize) -> Result<(), CompileError> {
        self.check_depth(node, depth)?;
        self.stats.max_depth = self.stats.max_depth.max(depth);
        self.stats.expression_nodes =
            self.stats.expression_nodes.checked_add(1).ok_or_else(|| {
                self.error(
                    node,
                    DiagnosticCode::LimitExceeded,
                    "expression node count overflowed",
                )
            })?;
        if self.stats.expression_nodes > self.limits.max_expression_nodes() {
            return Err(self.error(
                node,
                DiagnosticCode::LimitExceeded,
                "lingrep patterns document exceeds the expression-node limit",
            ));
        }
        Ok(())
    }

    fn check_depth(&self, node: Node<'_>, depth: usize) -> Result<(), CompileError> {
        if depth > self.limits.max_nesting_depth() {
            return Err(self.error(
                node,
                DiagnosticCode::LimitExceeded,
                "lingrep patterns expression exceeds the nesting-depth limit",
            ));
        }
        Ok(())
    }

    /// [`Self::check_recovery_node`] over an entire subtree.
    ///
    /// The expression lowerer gets this for free — it calls
    /// `check_recovery_node` at every node it descends through. The policy
    /// lowerer is a separate module that does not carry this `Lowerer`'s
    /// recovery heuristics, so its block is checked whole before it is handed
    /// over rather than growing a second, weaker copy of them.
    fn check_recovery_subtree(&self, node: Node<'_>) -> Result<(), CompileError> {
        self.check_recovery_node(node)?;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.check_recovery_subtree(child)?;
        }
        Ok(())
    }

    fn check_recovery_node(&self, node: Node<'_>) -> Result<(), CompileError> {
        if node.is_error() || node.is_missing() {
            return Err(self.recovery_error(node));
        }

        let mut has_named_error_child = false;
        for index in 0..node.child_count() {
            let index = u32::try_from(index).map_err(|_| {
                self.error(
                    node,
                    DiagnosticCode::LimitExceeded,
                    "lingrep patterns syntax node has too many children",
                )
            })?;
            let Some(child) = node.child(index) else {
                continue;
            };
            if child.is_error() || child.is_missing() || (child.has_error() && !child.is_named()) {
                return Err(self.recovery_error(child));
            }
            has_named_error_child |= child.has_error();
        }

        if node.has_error() && !has_named_error_child {
            // Anonymous MISSING tokens are represented by their smallest
            // named ancestor, often a zero-width `value`.
            return Err(self.recovery_error(node));
        }
        Ok(())
    }

    fn recovery_message(&self, node: Node<'_>) -> String {
        if node.is_missing() && node.kind() == "anonymous_dependency_node" {
            return "missing dependency endpoint. Use `_` for any direct dependent or name a word with `d:[]`".into();
        }
        if node.is_missing() && !matches!(node.kind(), "literal_parameter" | "value_variable") {
            return format!("missing `{}`", node.kind());
        }
        let text = self.text(node).unwrap_or_default();
        if text.contains("-[]") {
            "supply a relation label such as `obj` or use `*` for any label".into()
        } else if text.contains("<-[") && text.contains("]->") {
            "choose one direction: `[] -[obj]-> []` or `[] <-[obj]- []`".into()
        } else if text.contains("<-[") {
            "in `where`, write the head first: `$head -[obj]-> $dependent`. Use `[] <-[obj]- []` for a focused search".into()
        } else if text.contains("count(") && text.contains("]->") {
            "count requires a dependent token test. Use `count($v -[obj]-> []) as $n` to count all objects".into()
        } else {
            "invalid lingrep patterns syntax".into()
        }
    }

    /// Report a recovery node, re-pointing the one shape tree-sitter gets
    /// unhelpfully wrong: a definition whose `.` is missing and which is
    /// followed by another definition.
    fn recovery_error(&self, node: Node<'_>) -> CompileError {
        let error = if let Some(offset) = self.unterminated_definition_offset(node) {
            error_at_offset(
                self.source,
                Arc::clone(&self.source_label),
                offset,
                DiagnosticCode::Syntax,
                "missing `.`",
            )
        } else {
            self.error(node, DiagnosticCode::Syntax, self.recovery_message(node))
        };
        self.note_full_width_character(error, node.byte_range())
    }

    fn note_full_width_character(
        &self,
        mut error: CompileError,
        range: Range<usize>,
    ) -> CompileError {
        let Some(character) = self
            .source
            .text
            .get(range.clone())
            .and_then(FullWidthCharacter::first_in)
        else {
            return error;
        };
        let start = range.start + character.offset;
        let (line, column) = source_line_column(self.source.text, start);
        let note = RelatedDiagnosticLocation::new(
            DiagnosticLocation::with_source_label(
                Arc::clone(&self.source_label),
                start..start + character.found.len_utf8(),
                line,
                column,
            ),
            character.note(),
        );
        error.diagnostics = error
            .diagnostics
            .into_iter()
            .map(|diagnostic| diagnostic.with_related_location(note.clone()))
            .collect();
        error
    }

    /// Recover a missing period only when a new header starts on a later
    /// line of the outermost sequence.
    fn unterminated_definition_offset(&self, node: Node<'_>) -> Option<usize> {
        if !node.is_error() {
            return None;
        }
        let parent = node.parent()?;
        let text = self.text(node).ok()?;
        let name = match parent.kind() {
            // A compact capture can absorb the colon of the next assignment.
            "named_group"
                if text.starts_with(":=")
                    || text.starts_with('=')
                        && node.prev_sibling().is_some_and(|prev| {
                            prev.kind() == ":" && prev.end_byte() == node.start_byte()
                        }) =>
            {
                parent
            }
            "pattern_sequence" if text == ":=" => node.prev_named_sibling()?,
            "pattern_definition" if text.starts_with(":=") => {
                let sequence = node.prev_named_sibling()?;
                sequence.named_children(&mut sequence.walk()).last()?
            }
            _ => return None,
        };
        let sequence = name.parent()?;
        if (name != parent && name.kind() != "bare_element")
            || sequence.kind() != "pattern_sequence"
            || sequence.parent()?.kind() != "pattern_definition"
        {
            return None;
        }

        // Consume ONE more node only when it is literally the `pattern` or
        // `fragment` keyword on the same line as the name. Consuming an
        // arbitrary run of `bare_element`s would eat a legitimate trailing
        // pattern reference — `a := ref` — and lose the real final term.
        let mut previous = name.prev_named_sibling()?;
        if previous.kind() == "bare_element"
            && matches!(self.text(previous).ok()?, "pattern" | "fragment")
            && previous.start_position().row == name.start_position().row
        {
            previous = previous.prev_named_sibling()?;
        }

        // `#…` runs to end of line, so a `.` placed after a comment would be
        // swallowed by it. Step back to the last real term.
        while previous.kind() == "comment" {
            previous = previous.prev_named_sibling()?;
        }

        // The absorbed header must start on a later line than the term ends.
        // Two definitions on one line are ambiguous; retain generic diagnostics.
        if name.start_position().row <= previous.end_position().row {
            return None;
        }

        Some(previous.end_byte())
    }

    fn binding_name(&self, node: Node<'_>) -> Result<CompactString, CompileError> {
        if node.child_by_field_name("instance").is_some() {
            return Err(self.error(
                node,
                DiagnosticCode::InvalidRelationModifier,
                "a binding declaration needs a local name",
            ));
        }
        self.capture_name(node)
    }

    fn capture_name(&self, node: Node<'_>) -> Result<CompactString, CompileError> {
        let name = required_field(self.source, &self.source_label, node, "name", "identifier")?;
        let name = self.text(name)?;
        match node.child_by_field_name("instance") {
            Some(instance) => Ok(CompactString::from(format!(
                "{}::{name}",
                self.text(instance)?
            ))),
            None => Ok(name.into()),
        }
    }

    fn text(&self, node: Node<'_>) -> Result<&'src str, CompileError> {
        node.utf8_text(self.source.text.as_bytes())
            .map_err(|error| {
                self.error(
                    node,
                    DiagnosticCode::Syntax,
                    format!("node text is not valid UTF-8: {error}"),
                )
            })
    }

    fn error(
        &self,
        node: Node<'_>,
        code: DiagnosticCode,
        message: impl Into<String>,
    ) -> CompileError {
        error_at(
            self.source,
            Arc::clone(&self.source_label),
            node,
            code,
            message,
        )
    }
}

/// Wraps an inline-literal attribute as already resolved.
///
/// Used where the lowerer synthesizes a predicate itself rather than reading
/// one out of `attribute`: a bare literal token, and the tests' expectations.
/// [`Lowerer::lower_attribute`] builds its own variant, because only it can
/// see whether the operand was a `set_reference`.
fn resolved_attr(attribute: AttrValue) -> ParsedAttr {
    ParsedAttr {
        attr: attribute.attr.into(),
        value: ParsedAttrValue::Resolved(attribute.value),
    }
}

fn is_expression_kind(kind: &str) -> bool {
    matches!(
        kind,
        "alternation"
            | "intersection"
            | "any_order"
            | "quantified_pattern"
            | "bare_element"
            | "named_group"
            | "node_pattern"
            | "sentence_start"
            | "sentence_end"
            | "preceded_by"
            | "not_preceded_by"
            | "followed_by"
            | "not_followed_by"
            | "same_as"
            | "parenthesized_pattern"
            | "pattern_reference"
            | "named_pattern_reference"
            | "pattern_sequence"
    )
}

fn only_expression_child<'tree>(
    source: &PatternSource<'_>,
    source_label: &Arc<str>,
    node: Node<'tree>,
) -> Result<Node<'tree>, CompileError> {
    let mut expression = None;
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "comment" {
            continue;
        }
        if !is_expression_kind(child.kind()) || expression.replace(child).is_some() {
            return Err(error_at(
                source,
                Arc::clone(source_label),
                child,
                DiagnosticCode::UnknownNode,
                "parenthesized pattern must contain one known expression",
            ));
        }
    }
    expression.ok_or_else(|| {
        error_at(
            source,
            Arc::clone(source_label),
            node,
            DiagnosticCode::Syntax,
            "parenthesized pattern is empty",
        )
    })
}

fn only_test_child<'tree>(
    source: &PatternSource<'_>,
    source_label: &Arc<str>,
    node: Node<'tree>,
) -> Result<Node<'tree>, Diagnostic> {
    let mut operand = None;
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "comment" {
            continue;
        }
        if operand.replace(child).is_some() {
            return Err(diagnostic_at(
                source,
                Arc::clone(source_label),
                child,
                DiagnosticCode::UnknownNode,
                format!("{} has more than one operand", node.kind()),
            ));
        }
    }
    operand.ok_or_else(|| {
        diagnostic_at(
            source,
            Arc::clone(source_label),
            node,
            DiagnosticCode::Syntax,
            format!("{} is empty", node.kind()),
        )
    })
}

/// A `relation_constraint` endpoint by node kind.
#[derive(Clone, Copy)]
enum Endpoint<'tree> {
    Capture(Node<'tree>),
    Binding(Node<'tree>),
    BasicHead(Node<'tree>),
    Anonymous(Node<'tree>),
    Predicate(Node<'tree>),
}

impl<'tree> Endpoint<'tree> {
    fn node(self) -> Node<'tree> {
        match self {
            Self::Capture(node)
            | Self::Binding(node)
            | Self::BasicHead(node)
            | Self::Anonymous(node)
            | Self::Predicate(node) => node,
        }
    }
}

/// Every field of one `relation_constraint`, read once.
struct RelationSyntax<'tree> {
    node: Node<'tree>,
    negated: bool,
    head: Endpoint<'tree>,
    enhanced: bool,
    path: Option<Node<'tree>>,
    label: Node<'tree>,
    /// The `first`/`last` token and its label set.
    boundary: Option<(Node<'tree>, Node<'tree>)>,
    edge: Option<Node<'tree>>,
    dependent: Endpoint<'tree>,
    count: Option<Node<'tree>>,
    count_binding: Option<Node<'tree>>,
}

impl<'tree> RelationSyntax<'tree> {
    fn read(lowerer: &Lowerer<'_, '_>, node: Node<'tree>) -> Result<Self, CompileError> {
        let field = |name: &str| node.child_by_field_name(name);
        let endpoint = |name: &str| {
            let endpoint = field(name).ok_or_else(|| {
                lowerer.error(
                    node,
                    DiagnosticCode::Syntax,
                    format!("relation_constraint is missing field {name}"),
                )
            })?;
            Ok(match endpoint.kind() {
                "capture_reference" => Endpoint::Capture(endpoint),
                "graph_node_binding" => Endpoint::Binding(endpoint),
                "basic_head_endpoint" => Endpoint::BasicHead(endpoint),
                "anonymous_dependency_node" => Endpoint::Anonymous(endpoint),
                "node_pattern" => Endpoint::Predicate(endpoint),
                _ => {
                    return Err(lowerer.error(
                        endpoint,
                        DiagnosticCode::UnknownNode,
                        format!("field {name} has an unknown named node"),
                    ));
                }
            })
        };
        Ok(Self {
            node,
            negated: field("polarity").is_some(),
            head: endpoint("head")?,
            enhanced: field("kind").is_some(),
            path: field("path").or_else(|| field("label").filter(|n| n.kind() == "regular_path")),
            label: field("label")
                .filter(|n| matches!(n.kind(), "label_set" | "regular_path"))
                .ok_or_else(|| {
                    lowerer.error(
                        node,
                        DiagnosticCode::Syntax,
                        "expected relation labels or path(...)",
                    )
                })?,
            boundary: field("boundary").zip(field("boundary_label")),
            edge: field("edge"),
            dependent: endpoint("dependent")?,
            count: field("count"),
            count_binding: field("count_binding"),
        })
    }
}

enum LoweredRelation {
    Basic(ParsedRelation),
    Graph(super::model::ParsedEnhancedRelation),
}

/// The tokens of an operator node, comments excluded, as written: `not has any`
/// is `["not", "has", "any"]`.
fn operator_words(node: Node<'_>) -> Vec<&'static str> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| !child.is_extra())
        .map(|child| child.kind())
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttributeMode {
    /// `=` and `!=`.
    Exact,
    /// `~` and `!~`.
    Search,
    /// `in` and `not in`.
    Set,
    Near,
    Has,
    HasAny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AttributeOperator {
    mode: AttributeMode,
    negated: bool,
}

impl AttributeOperator {
    fn of(words: &[&str]) -> Option<Self> {
        let (mode, negated) = match words {
            ["="] => (AttributeMode::Exact, false),
            ["!="] => (AttributeMode::Exact, true),
            ["~"] => (AttributeMode::Search, false),
            ["!~"] => (AttributeMode::Search, true),
            ["in"] => (AttributeMode::Set, false),
            ["not", "in"] => (AttributeMode::Set, true),
            ["near"] => (AttributeMode::Near, false),
            ["not", "near"] => (AttributeMode::Near, true),
            ["has"] => (AttributeMode::Has, false),
            ["not", "has"] => (AttributeMode::Has, true),
            ["has", "any"] => (AttributeMode::HasAny, false),
            ["not", "has", "any"] => (AttributeMode::HasAny, true),
            _ => return None,
        };
        Some(Self { mode, negated })
    }
}

fn required_field<'tree>(
    source: &PatternSource<'_>,
    source_label: &Arc<str>,
    node: Node<'tree>,
    field: &str,
    expected_kind: &str,
) -> Result<Node<'tree>, CompileError> {
    let child = node.child_by_field_name(field).ok_or_else(|| {
        error_at(
            source,
            Arc::clone(source_label),
            node,
            DiagnosticCode::Syntax,
            format!("{} is missing field {field}", node.kind()),
        )
    })?;
    if child.kind() != expected_kind {
        return Err(error_at(
            source,
            Arc::clone(source_label),
            child,
            DiagnosticCode::UnknownNode,
            format!("field {field} has an unknown named node"),
        ));
    }
    Ok(child)
}

/// Build an error at an explicit byte offset rather than at a node's range.
/// The resulting span is zero-width, matching what tree-sitter produces for a
/// MISSING token — the renderer already handles that shape.
fn error_at_offset(
    source: &PatternSource<'_>,
    source_label: Arc<str>,
    offset: usize,
    code: DiagnosticCode,
    message: impl Into<String>,
) -> CompileError {
    let (line, column) = source_line_column(source.text, offset);
    CompileError::from_diagnostics(vec![Diagnostic::error_with_source_label(
        code,
        source_label,
        offset..offset,
        message,
        line,
        column,
    )])
}

/// Build an error at an explicit byte range.
///
/// Used where the offending thing is a recorded `SourceSpan` rather than a live
/// CST node — a materialized default's key, for instance, whose node belongs to
/// the `defaults` block and not to the definition being reported.
fn error_at_range(
    source: &PatternSource<'_>,
    source_label: Arc<str>,
    range: Range<usize>,
    code: DiagnosticCode,
    message: impl Into<String>,
) -> CompileError {
    let (line, column) = source_line_column(source.text, range.start);
    CompileError::from_diagnostics(vec![Diagnostic::error_with_source_label(
        code,
        source_label,
        range,
        message,
        line,
        column,
    )])
}

fn error_at(
    source: &PatternSource<'_>,
    source_label: Arc<str>,
    node: Node<'_>,
    code: DiagnosticCode,
    message: impl Into<String>,
) -> CompileError {
    CompileError::from_diagnostics(vec![diagnostic_at(
        source,
        source_label,
        node,
        code,
        message,
    )])
}

/// One error diagnostic anchored at a node, with its line and column.
///
/// `pub(super)` because the policy lowerer is a sibling module rather than a
/// method on [`Lowerer`], and reporting through a second construction path
/// would let the two drift on how a position is computed.
pub(super) fn diagnostic_at(
    source: &PatternSource<'_>,
    source_label: Arc<str>,
    node: Node<'_>,
    code: DiagnosticCode,
    message: impl Into<String>,
) -> Diagnostic {
    let (line, column) = source_line_column(source.text, node.start_byte());
    Diagnostic::error_with_source_label(
        code,
        source_label,
        node.byte_range(),
        message,
        line,
        column,
    )
}

fn source_line_column(source: &str, offset: usize) -> (usize, usize) {
    // `offset` is a tree-sitter byte offset (diagnostic/`node.start_byte()`),
    // always char-aligned.
    #[expect(
        clippy::string_slice,
        reason = "`offset` is a tree-sitter byte offset, always a char boundary"
    )]
    let prefix = &source[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
    (line, offset - line_start + 1)
}

#[cfg(test)]
#[path = "lower_tests.rs"]
mod tests;

pub(super) fn code_points(text: &str) -> String {
    text.chars()
        .map(|character| format!("U+{:04X}", u32::from(character)))
        .collect::<Vec<_>>()
        .join(" ")
}
