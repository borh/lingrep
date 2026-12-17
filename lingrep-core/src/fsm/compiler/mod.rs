//! Atomic typed lingrep patterns compilation to capability-classified execution plans.

mod analysis;
mod analyze;
mod assertion;
mod bind;
mod capture_key;
mod definition_coverage;
#[cfg(test)]
mod detach_parity;
mod diagnostic;
mod diagram;
mod drift;
mod expand;
mod format;
mod guard;
pub(crate) mod kinds;
mod label_check;
mod limits;
mod lower;
mod materialize;
mod metadata_baseline;
pub(crate) mod model;
mod nfa;
mod no_match;
#[cfg(test)]
mod oracle;
mod parameters;
mod policy;
mod policy_program;
mod published_baseline;
mod render;
mod schema;
mod sentence_filter;
mod skip;
pub(crate) mod source_text;
mod static_checks;
mod text_key;
mod token_test;
mod value_variables;
mod width;

pub(crate) use sentence_filter::derive_sentence_filter;
pub use sentence_filter::{SentenceFilter, SentenceFilterTerm};

pub use analysis::{AttributeReferenceSite, CatalogAnalysis, ExclusionSite, LexiconProjectionSite};
pub use analyze::DefinitionInspection;
pub use capture_key::CaptureKeyEdit;
pub use definition_coverage::{
    DefinitionCoverage, DefinitionHits, EmittingCoverage, HelperCoverage,
};
pub use diagnostic::{
    CompileError, Diagnostic, DiagnosticCode, DiagnosticLocation, DiagnosticSeverity,
    EndpointRepair, FullWidthCharacter, RelatedDiagnosticLocation,
};
pub use diagram::{DiagramCatalog, DiagramError, PatternDiagram};
pub use drift::{
    CatalogDriftReport, DriftBody, DriftCarrier, DriftDefinitionKind, DriftEntry, PatternBody,
    report_catalog_drift, report_catalog_drift_with_vectors,
};
pub use expand::{
    DefinitionExpansion, ExpandError, ExpandedDefinitionKind, expand_pattern_definition,
    normalize_expanded_pattern, render_definition_diagram,
};
pub use format::{
    FormatError, FormatOutcome, PatternEdit, RewriteMode, format_pattern_source,
    rewrite_pattern_source,
};
pub use limits::{CompileLimitError, CompileLimits, CompilerStats, TightenedCompileLimits};
pub use model::{CatalogVectors, NearQuery, NearTest, SimilarityThreshold};
pub use no_match::{
    AttributeTestOutcome, ClaimSite, ConsumedToken, DefinitionExplanation, DefinitionOutcome,
    ElementLocation, NoMatchExplainer, NoMatchOutcome, NoMatchReport, Relaxation,
    RelaxationOutcome, RelaxedConstraint, StopReason, StoppedAttempt,
};
pub use render::{render_diagnostics, render_pattern_error};
pub use static_checks::{
    ContainedPair, Containment, ContainmentReport, SharedOutputSpan, Unsatisfiable,
    UnsatisfiableKind, WitnessAttribute, WitnessToken, WitnessValue,
};

use compact_str::CompactString;
use model::ExprTree as _;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use analyze::analyze_program;
use assertion::compile_assertions;
use bind::bind;
use lower::{lower_definition_document, lower_document_at, lower_document_with_stats};
use materialize::materialize_program;
use model::{
    BoundDefinition, BoundDefinitionBody, BoundExpr, BoundProgram, DefinitionId,
    DefinitionVisibility, ParsedDefinitionBody, ParsedProgram, SourceId, SourceRegistry,
};
use nfa::lower_to_nfa;

use crate::fsm::CompiledCatalog;
use crate::fsm::CompiledLexiconDefinition;
use crate::fsm::matcher::{CompiledCatalogParts, CompiledLexicons};

/// lingrep patterns text supplied by an application.
///
/// The compiler never performs file I/O; `name` is only a stable diagnostic
/// label supplied by the caller.
#[derive(Clone, Copy, Debug)]
pub struct PatternSource<'a> {
    pub(crate) name: &'a str,
    pub(crate) text: &'a str,
}

impl<'a> PatternSource<'a> {
    /// Associates lingrep patterns text with a caller-defined UTF-8 diagnostic label.
    ///
    /// The source-byte budget in [`CompileLimits`] charges both `name` and
    /// `text` before the compiler takes ownership of the label.
    pub fn named(name: &'a str, text: &'a str) -> Self {
        Self { name, text }
    }
}

/// A complete immutable matcher, non-fatal diagnostics, and compile metrics.
#[derive(Clone)]
pub struct CompileOutput {
    pub inspections: Vec<DefinitionInspection>,
    pub capture_key_edits: Vec<CaptureKeyEdit>,
    pub matcher: CompiledCatalog,
    pub diagnostics: Vec<Diagnostic>,
    pub stats: CompilerStats,
    /// The catalog as authored: absence-sensitive exclusions with provenance.
    /// Not part of `COMPILER_SCHEMA_IDENTITY` — it describes source, not
    /// compiled semantics, so moving it invalidates nothing.
    pub analysis: CatalogAnalysis,
    /// Reports where a definition's best attempt on a sentence stopped.
    pub no_match: NoMatchExplainer,
    deselected_emitters: BTreeSet<CompactString>,
}

/// Compiles one complete lingrep patterns document into an immutable NFA matcher.
///
/// Parsing, strict lowering, binding, budget checks, and NFA construction are
/// local to this call. Any error discards all intermediate state.
pub fn compile_catalog(
    source: PatternSource<'_>,
    limits: CompileLimits,
) -> Result<CompileOutput, CompileError> {
    compile_catalog_selection(source, limits, None, None)
}

/// A word-vector table used to resolve `near` tests.
pub trait WordVectors {
    /// For each query, in order: the distinct values whose vector has a
    /// cosine similarity to the query word's vector of at least the query's
    /// threshold, or `None` when the table has no vector for the word. The
    /// order of the values is part of the compiled catalog's identity, so it
    /// must be the same on every call.
    ///
    /// # Errors
    ///
    /// A message describing why the table could not be read.
    fn similar_values(
        &self,
        queries: &[NearQuery],
    ) -> Result<Vec<Option<Arc<[CompactString]>>>, String>;
}

/// [`compile_catalog`] with `vectors` resolving the catalog's `near` tests.
/// Without a table, a catalog that contains a `near` test does not compile.
///
/// # Errors
///
/// Every error of [`compile_catalog`]; a
/// `near` test whose word has no vector, as `WordVectorUnavailable`; and a
/// table that cannot be read, as `WordVectorTableUnreadable` at each `near`
/// test.
pub fn compile_catalog_with_vectors(
    source: PatternSource<'_>,
    limits: CompileLimits,
    vectors: &dyn WordVectors,
) -> Result<CompileOutput, CompileError> {
    compile_catalog_selection(source, limits, None, Some(vectors))
}

/// Compiles `source` publishing the definitions whose published name, their
/// `output_name` or else their own, is `pattern`, with the other patterns
/// compiled as fragments. Lexicons stay published. A catalog that declares a
/// `policy` block compiles whole, since its policy may relate records of
/// different patterns.
///
/// # Errors
///
/// Every error of [`compile_catalog`], and a catalog in which no pattern or
/// lexicon publishes `pattern`.
pub fn compile_catalog_pattern(
    source: PatternSource<'_>,
    limits: CompileLimits,
    pattern: &str,
) -> Result<CompileOutput, CompileError> {
    compile_catalog_selection(source, limits, Some(pattern), None)
}

/// Compiles a catalog with an optional published-name selection and vector table.
/// Selection follows [`compile_catalog_pattern`]. All `near` tests use the supplied table.
///
/// # Errors
///
/// The diagnostics of [`compile_catalog_pattern`] and [`compile_catalog_with_vectors`].
pub fn compile_catalog_selection(
    source: PatternSource<'_>,
    limits: CompileLimits,
    pattern: Option<&str>,
    vectors: Option<&dyn WordVectors>,
) -> Result<CompileOutput, CompileError> {
    compile_catalog_for_inspection(source, limits, pattern, vectors, Inspection::default())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Inspection {
    /// Keep shorter and nested spans accepted by each pattern.
    pub candidates: bool,
    /// Record successful events separately from authored captures.
    pub witnesses: bool,
    /// Keep distinct histories tied at a selected span.
    pub derivations: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InspectionPlan {
    pub(crate) candidates: bool,
    pub(crate) witnesses: WitnessMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WitnessMode {
    #[default]
    Off,
    Selected,
    Derivations,
}

impl WitnessMode {
    pub(crate) fn records(self) -> bool {
        self != Self::Off
    }

    pub(crate) fn keeps_derivations(self) -> bool {
        self == Self::Derivations
    }
}

impl From<Inspection> for InspectionPlan {
    fn from(request: Inspection) -> Self {
        Self {
            candidates: request.candidates,
            witnesses: if request.derivations {
                WitnessMode::Derivations
            } else if request.witnesses {
                WitnessMode::Selected
            } else {
                WitnessMode::Off
            },
        }
    }
}

/// Compiles a catalog for raw match inspection.
///
/// # Errors
/// Returns the same diagnostics as [`compile_catalog_selection`].
pub fn compile_catalog_for_inspection(
    source: PatternSource<'_>,
    limits: CompileLimits,
    pattern: Option<&str>,
    vectors: Option<&dyn WordVectors>,
    inspection: Inspection,
) -> Result<CompileOutput, CompileError> {
    let lowered = lower_document_with_stats(&source, &limits)?;
    let mut program = lowered.program;
    let mut deselected_emitters = BTreeSet::new();
    if let Some(pattern) = pattern.filter(|_| program.policy.is_none()) {
        let mut found = false;
        for definition in &mut program.definitions {
            let publishes = definition
                .metadata
                .get("output_name")
                .and_then(|entry| entry.value.as_str())
                .unwrap_or(&definition.name)
                == pattern;
            match &mut definition.body {
                ParsedDefinitionBody::Pattern { visibility, .. }
                    if *visibility == DefinitionVisibility::Pattern =>
                {
                    if publishes {
                        found = true;
                    } else {
                        deselected_emitters.insert(definition.name.clone());
                        *visibility = DefinitionVisibility::Fragment;
                        definition.key = None;
                    }
                }
                ParsedDefinitionBody::Lexicon { .. } => found |= publishes,
                ParsedDefinitionBody::Pattern { .. } => {}
            }
        }
        if !found {
            return Err(CompileError::new(
                source.name,
                format!("no pattern named {pattern}"),
            ));
        }
    }
    let mut output = compile_program(
        program,
        &limits,
        lowered.stats,
        lowered.warnings,
        inspection.into(),
        vectors,
    )?;
    output.deselected_emitters = deselected_emitters;
    Ok(output)
}

/// Lowered documents accumulated by [`crate::fsm::FsmBuilder`].
pub(crate) struct DefinitionAccumulator {
    /// Each registered document, lowered against the [`SourceId`] its
    /// position assigns, in registration order.
    programs: Vec<ParsedProgram>,
    stats: CompilerStats,
    bundle_copy_bytes: usize,
    /// Every non-fatal lowering diagnostic contributed so far, each holding
    /// its own document's label, line and column.
    lowering_warnings: Vec<Diagnostic>,
}

impl DefinitionAccumulator {
    pub(crate) fn new() -> Self {
        Self {
            programs: Vec::new(),
            stats: CompilerStats::default(),
            bundle_copy_bytes: 0,
            lowering_warnings: Vec::new(),
        }
    }

    /// Registers a document holding exactly one definition and no catalog
    /// declarations.
    pub(crate) fn add(
        &mut self,
        source: PatternSource<'_>,
        limits: &CompileLimits,
    ) -> Result<(), CompileError> {
        let lowered = lower_definition_document(
            &source,
            &limits.after_generated_payload(self.bundle_copy_bytes),
            self.next_source(),
        )?;
        self.register(lowered, limits)
    }

    pub(crate) fn add_document(
        &mut self,
        source: PatternSource<'_>,
        limits: &CompileLimits,
    ) -> Result<(), CompileError> {
        let lowered = lower_document_at(
            &source,
            &limits.after_generated_payload(self.bundle_copy_bytes),
            self.next_source(),
        )?;
        self.register(lowered, limits)
    }

    fn next_source(&self) -> SourceId {
        SourceId::new(u32::try_from(self.programs.len()).unwrap_or(u32::MAX))
    }

    fn register(
        &mut self,
        lowered: lower::LoweredProgram,
        limits: &CompileLimits,
    ) -> Result<(), CompileError> {
        let source_label = lowered.program.sources.source_label(SourceId::new(0));
        let stats = checked_stats_add(self.stats, lowered.stats, &source_label)?;
        enforce_accumulated_limits(stats, limits, &source_label)?;
        if u32::try_from(self.programs.len()).is_err() {
            return Err(limit_error(
                source_label,
                "lingrep patterns source identity exceeds the supported range",
            ));
        }
        self.programs.push(lowered.program);
        self.lowering_warnings.extend(lowered.warnings);
        self.stats = stats;
        self.bundle_copy_bytes += lowered.bundle_copy_bytes;
        Ok(())
    }

    pub(crate) fn build(
        self,
        limits: &CompileLimits,
        vectors: Option<&dyn WordVectors>,
    ) -> Result<CompileOutput, CompileError> {
        compile_program(
            merge(self.programs)?,
            limits,
            self.stats,
            self.lowering_warnings,
            InspectionPlan::default(),
            vectors,
        )
    }
}

/// The catalog the documents declare together, in registration order, over
/// one source registry.
///
/// Fails when two documents declare a `policy` block: operations never
/// concatenate across blocks, since registration order is a property of the
/// caller and operation order is semantic.
fn merge(programs: Vec<ParsedProgram>) -> Result<ParsedProgram, CompileError> {
    let mut merged = ParsedProgram::default();
    let mut policies = Vec::new();
    for program in programs {
        let ParsedProgram {
            has_literal_bindings,
            definitions,
            sources,
            policy,
            analyzers,
            vectors,
            near,
            labels,
            sets,
            tests,
            groups,
        } = program;
        let source_label = sources.source_label(SourceId::new(0));
        let source = merged.sources.append_single(sources).map_err(|_| {
            limit_error(
                source_label,
                "lingrep patterns source identity exceeds the supported range",
            )
        })?;
        policies.extend(policy.map(|policy| (policy, source)));
        merged.has_literal_bindings |= has_literal_bindings;
        merged.definitions.extend(definitions);
        merged.analyzers.extend(analyzers);
        merged.vectors.extend(vectors);
        merged.near.extend(near);
        merged.labels.extend(labels);
        merged.sets.extend(sets);
        merged.tests.extend(tests);
        merged.groups.extend(groups);
    }
    if let [(_, first), .., (_, last)] = policies.as_slice() {
        return Err(second_policy_block(&merged.sources, *first, *last));
    }
    merged.policy = policies.pop().map(|(policy, _)| policy);
    Ok(merged)
}

pub(super) fn resolve_near(program: &mut ParsedProgram, vectors: Option<&dyn WordVectors>) {
    let Some(vectors) = vectors else {
        return;
    };
    if program.near.is_empty() {
        return;
    }
    let queries: Vec<NearQuery> = program.near.keys().cloned().collect();
    match vectors.similar_values(&queries) {
        Ok(answers) => {
            for (resolution, answer) in program.near.values_mut().zip(answers) {
                *resolution = answer.map_or(
                    model::NearResolution::NoVector,
                    model::NearResolution::Values,
                );
            }
        }
        Err(message) => {
            let message: Arc<str> = Arc::from(message);
            for resolution in program.near.values_mut() {
                *resolution = model::NearResolution::Unreadable(Arc::clone(&message));
            }
        }
    }
}

fn compile_program(
    mut program: ParsedProgram,
    limits: &CompileLimits,
    lowered_stats: CompilerStats,
    mut lowering_warnings: Vec<Diagnostic>,
    inspection: InspectionPlan,
    vectors: Option<&dyn WordVectors>,
) -> Result<CompileOutput, CompileError> {
    lowering_warnings.extend(text_key::check_set_references(&program)?);
    resolve_near(&mut program, vectors);
    let near_tests: Vec<model::NearTest> = program
        .near
        .iter()
        .filter_map(|(query, resolution)| match resolution {
            model::NearResolution::Values(values) => Some(model::NearTest {
                word: query.word.clone(),
                threshold: query.threshold,
                values: Arc::clone(values),
            }),
            _ => None,
        })
        .collect();
    let catalog_vectors = std::mem::take(&mut program.vectors);
    let parsed_labels = std::mem::take(&mut program.labels);
    let analyzer_constraints = program
        .analyzers
        .iter()
        .map(|constraint| {
            crate::fsm::CatalogAnalyzerConstraint::new(
                constraint.family.clone(),
                constraint.resource.clone(),
                constraint.split.clone(),
                constraint.segmentation.clone(),
            )
        })
        .collect();
    // Result policy is read before binding: every input it needs is already in
    // the parsed program, and its errors are about what the catalog *declares*
    // rather than about what its bodies resolve to. Reporting them first means
    // a malformed `policy` statement does not have to wait behind an unrelated
    // body error to be seen.
    let mut policy_errors = policy::reserved_name_errors(&program);
    policy_errors.extend(policy::lexicon_definition_policy_errors(&program));
    let (mut policy_draft, authored_groups, policy_diagnostics) = policy::extract_policy(&program);
    let mut policy_warnings = Vec::new();
    for diagnostic in policy_diagnostics {
        if diagnostic.severity() == DiagnosticSeverity::Error {
            policy_errors.push(diagnostic);
        } else {
            policy_warnings.push(diagnostic);
        }
    }
    if !policy_errors.is_empty() {
        return Err(CompileError::from_diagnostics(policy_errors));
    }
    // Minted before binding so the synthesized emitters are bound, materialized
    // and lowered with everything else. A catalog declaring no
    // `policy` block mints nothing and is unaffected.
    // Takes `authored_groups` because a `%group` operand must be expanded to
    // decide which fragments need an emitter, and the `GroupIndex` that would
    // normally do that cannot exist yet: it is built over the definition list
    // this call appends to.
    let hidden_emitters = policy::synthesize_hidden_emitters(&mut program, &authored_groups);

    // After synthesis, never before: `DefId` indexes the complete definition
    // list and synthesis appends to it.
    let group_index = policy::build_group_index(&program, authored_groups);
    let definition_domain = policy::build_definition_domain(&program);

    // After the index, because `%name` resolves through it. Both `DefId` and
    // `GroupId` are therefore assigned over the post-synthesis catalog.
    let (bound_policy_program, program_warnings) =
        policy::bind_policy_program(&program, &group_index, &definition_domain, limits)
            .map_err(CompileError::from_diagnostics)?;
    policy_warnings.extend(program_warnings);

    let remaining_limits = limits.after_generated_payload(bound_policy_program.rank_table_bytes());
    let (parameter_visits, parameter_bytes) =
        parameters::instantiate(&mut program, &remaining_limits)?;
    let remaining_limits = remaining_limits
        .after_generated_payload(parameter_bytes)
        .after_expansion_work(parameter_visits);
    let limits = &remaining_limits;
    let bound = bind(program, limits)?;
    let compiled_lexicon_definitions = bound
        .definitions
        .iter()
        .filter_map(|definition| {
            let BoundDefinitionBody::Lexicon { by, members } = &definition.body else {
                return None;
            };
            Some(CompiledLexiconDefinition {
                name: definition.name.clone(),
                by: by.clone(),
                members: members.clone(),
                metadata: definition
                    .metadata
                    .iter()
                    .map(|(name, entry)| (name.clone(), entry.value.clone()))
                    .collect(),
            })
        })
        .collect::<Vec<_>>();
    let compiled_lexicons = CompiledLexicons::compile(compiled_lexicon_definitions)
        .map_err(|error| limit_error("<pattern>", &error.0))?;
    let lexicon_owned_bytes = compiled_lexicons
        .as_ref()
        .map_or(0, CompiledLexicons::owned_bytes);
    // After binding, because a definition's width is a property of its resolved
    // body: until then the reference inside it is a name. This is the one
    // policy-program rule that cannot live with the others in
    // `bind_policy_program`, which runs before the expressions exist.
    policy::check_detach_widths(
        &bound_policy_program,
        &group_index,
        &definition_domain,
        &bound,
    )
    .map_err(CompileError::from_diagnostics)?;
    // After binding, because whether an `exclude` fragment is nullable or names
    // a capture is a property of its resolved body. The digest is computed here
    // for the same reason: it hashes the transitive expansion, which only the
    // bound program has.
    // Resolved once, here, and carried: the digest and the assertion compiler
    // both need each `exclude`'s body, and taking a `DefinitionId` is what stops
    // them looking it up by name again.
    let anchors = policy::resolve_anchors(policy_draft.anchors(), &bound)
        .map_err(CompileError::from_diagnostics)?;
    let anchor_digest = policy::anchor_set_digest(&anchors, &bound);
    // After `resolve_anchors` and not merged into it: an `exclude` that cannot
    // work at all — nullable, or naming a capture — is the diagnostic its author
    // needs, and being told to document the depth of a recognizer that will
    // never be built is advice about the wrong mistake. Nothing here reads what
    // binding produced; the placement buys the ordering, not information.
    let nesting_claims = policy::read_nesting_claims(policy_draft.anchors(), &bound)
        .map_err(CompileError::from_diagnostics)?;

    // Reachability is a question about the bound program and the declarations
    // over it, so nothing downstream of here can change the answer.
    let (mut diagnostics, evaluated) = unused_fragment_warnings(&bound, policy_draft.anchors());
    let analysis = analysis::analyze(&bound, &evaluated);
    let attribute_kind_sites = kinds::attribute_kind_sites(&bound, &evaluated)?;
    let label_declarations = label_check::label_declarations(&parsed_labels, &bound);
    let label_errors = label_check::literal_errors(&parsed_labels, &label_declarations, &bound);
    if !label_errors.is_empty() {
        return Err(CompileError::from_diagnostics(label_errors));
    }

    let match_projection_errors = capture_key::match_projection_errors(
        policy_draft.entries(),
        &bound.definitions,
        &bound.sources,
    );
    if !match_projection_errors.is_empty() {
        return Err(CompileError::from_diagnostics(match_projection_errors));
    }

    let assertions = compile_assertions(&bound, limits, &anchors)?;
    let nfa_limits = limits_after_assertions(*limits, &assertions.cost);
    let mut execution = materialize::materialize_for_inspection(
        &bound,
        limits,
        &assertions.occurrences,
        inspection,
    )?;
    // After materialization: the checks need expanded capture occurrences and
    // their paths, which binding alone does not provide.
    let reference_errors =
        capture_key::key_projection_errors(policy_draft.entries_mut(), &execution, &bound.sources);
    if !reference_errors.is_empty() {
        return Err(CompileError::from_diagnostics(reference_errors));
    }
    let catalog_policy = policy_draft.finish(
        hidden_emitters,
        group_index,
        definition_domain,
        bound_policy_program,
        anchor_digest,
        nesting_claims,
    );
    let capture_key_edits =
        capture_key::editable_capture_keys(&catalog_policy, &execution, &bound.sources);
    let mut inspections = analyze_program(&mut execution, &bound.sources)?;
    DefinitionInspection::attach_attributes(&mut inspections, &analysis);
    if inspection.candidates || inspection.witnesses.records() {
        for definition in &mut execution {
            definition.route = model::ExecutionRoute::WholeDefinition;
        }
    }
    let lowered = lower_to_nfa(&bound, &nfa_limits, &execution, &assertions.occurrences)?;
    let matcher = CompiledCatalog::from_parts(CompiledCatalogParts {
        patterns: lowered.patterns,
        state_machine: lowered.state_machine,
        assertions: assertions.catalog,
        anchor_programs: assertions.anchor_programs,
        execution: execution.into_vec(),
        lexicons: compiled_lexicons,
        catalog_policy,
        analyzer_constraints,
        vectors: catalog_vectors,
        near_tests,
        label_declarations,
        attribute_kind_sites,
    });
    check_assertion_spawn_budget(&matcher, &bound)?;
    let stats = CompilerStats {
        expansion_work: parameter_visits + lowered.expansion_work + assertions.cost.expansion_work,
        generated_owned_bytes: parameter_bytes
            + lowered.generated_owned_bytes
            + assertions.cost.generated_owned_bytes
            + lexicon_owned_bytes,
        nfa_states: lowered.states + assertions.cost.states,
        transitions: lowered.transitions + assertions.cost.transitions,
        ..lowered_stats
    };

    diagnostics.extend(unverifiable_examples_warnings(&bound));
    diagnostics.append(&mut policy_warnings);
    // Raised while reading the syntax tree, long before any of the above, but
    // reported here: `CompileOutput::diagnostics` is one sorted list, and a
    // lowering warning has no reason to sit outside it.
    diagnostics.extend(lowering_warnings);
    diagnostics.sort_by(|left: &Diagnostic, right| {
        left.location()
            .source_name()
            .cmp(right.location().source_name())
            .then_with(|| {
                left.location()
                    .byte_range()
                    .start
                    .cmp(&right.location().byte_range().start)
            })
            .then_with(|| left.code().cmp(&right.code()))
            .then_with(|| left.message.cmp(&right.message))
    });

    Ok(CompileOutput {
        inspections,
        capture_key_edits,
        matcher,
        diagnostics,
        stats,
        analysis,
        no_match: NoMatchExplainer::new(bound, *limits),
        deselected_emitters: BTreeSet::new(),
    })
}

/// Warn about every `fragment` that no definition references.
///
/// A `fragment` is referenceable syntax only — it is absent from runtime
/// catalogs and never emits a match. One that nothing references therefore
/// cannot affect any result, but it still costs the reader: the checked-in
/// catalogs run to four figures of lines, and a fragment kept alive by a
/// reference that was edited away is indistinguishable from one that is load
/// bearing.
///
/// This is a warning, not an error: the program is well-formed and its matches
/// are unchanged. It is the first non-fatal diagnostic the compiler produces,
/// so it is also what makes `CompileOutput::diagnostics` non-empty.
///
/// Reachability is computed as a fixpoint from the definitions that can emit,
/// so deleting a fragment's only consumer reports the whole orphaned cascade in
/// one run rather than one link per run.
///
/// A declared anchor's `exclude` fragment seeds the walk as well. It *is*
/// referenced — by the `anchor:` declaration rather than by a body — and both
/// halves of "never referenced, so it can never match" are false of it.
///
/// Returns the warnings and the set of definitions that are actually
/// evaluated. The internal `reachable` fixpoint holds *referenced fragments*;
/// an emitting definition is excluded from the diagnostic by the visibility
/// test below, not by absence from that set. A caller asking "is this
/// definition evaluated?" therefore needs the union, and getting the raw set
/// would answer `false` for every pattern.
fn unused_fragment_warnings(
    bound: &BoundProgram,
    anchors: &std::collections::BTreeMap<CompactString, CompactString>,
) -> (Vec<Diagnostic>, BTreeSet<DefinitionId>) {
    // Seeding from *every* definition — as this once did — lets an unreferenced
    // fragment keep its own callees alive, so a deletion surfaces one link of
    // the cascade per run instead of all of it at once.
    let by_id: HashMap<DefinitionId, &BoundDefinition> = bound
        .definitions
        .iter()
        .map(|definition| (definition.id, definition))
        .collect();
    let by_name: HashMap<&str, DefinitionId> = bound
        .definitions
        .iter()
        .map(|definition| (definition.name.as_str(), definition.id))
        .collect();

    let mut seed = BTreeSet::new();
    for definition in &bound.definitions {
        if definition.is_emitting()
            && let Some(expr) = definition.expr()
        {
            collect_references(expr, &mut seed);
        }
    }
    for exclude in anchors.values() {
        if let Some(id) = by_name.get(exclude.as_str()) {
            seed.insert(*id);
        }
    }

    let mut reachable = BTreeSet::new();
    let mut frontier: Vec<DefinitionId> = seed.into_iter().collect();
    while let Some(id) = frontier.pop() {
        if !reachable.insert(id) {
            continue;
        }
        if let Some(definition) = by_id.get(&id) {
            let mut referenced = BTreeSet::new();
            if let Some(expr) = definition.expr() {
                collect_references(expr, &mut referenced);
            }
            frontier.extend(referenced);
        }
    }

    let referenced_specializations: BTreeSet<&str> = reachable
        .iter()
        .map(|id| &bound.definitions[id.index()].name)
        .filter_map(|name| {
            let authored = parameters::authored_name(name);
            (authored != name.as_str()).then_some(authored)
        })
        .collect();
    let mut diagnostics: Vec<Diagnostic> = bound
        .definitions
        .iter()
        .filter(|definition| {
            let name = definition.name.as_str();
            definition.visibility() == Some(DefinitionVisibility::Fragment)
                && !reachable.contains(&definition.id)
                && parameters::authored_name(&definition.name) == name
                && !referenced_specializations.contains(name)
        })
        .map(|definition| {
            bound.sources.diagnostic(
                definition.span,
                DiagnosticCode::UnusedFragment,
                format!(
                    "fragment `{}` is never referenced, so it can never match",
                    definition.name
                ),
                DiagnosticSeverity::Warning,
            )
        })
        .collect();

    // Every non-fragment definition always runs, so it is reachable on its own
    // account — `reachable` above only tracks definitions *referenced from*
    // an emitting body, not the emitting bodies themselves. A pattern's own
    // direct `@SET` use would otherwise be invisible here.
    //
    // Collected rather than left as an iterator because both the set block and
    // the test block below chain it onto `reachable`, and `Chain` consumes its
    // second operand.
    let always_reachable: Vec<DefinitionId> = bound
        .definitions
        .iter()
        .filter(|definition| definition.is_emitting())
        .map(|definition| definition.id)
        .collect();

    // `reachable` is the fixpoint the fragment warning already computed, so
    // this reuses the answer rather than re-deriving it. A set held only by an
    // unreachable definition is therefore unused in the same run that reports
    // the definition, avoiding a follow-on diagnostic in a later run.
    let used: BTreeSet<&CompactString> = reachable
        .iter()
        .copied()
        .chain(always_reachable.iter().copied())
        .filter_map(|id| bound.set_uses.get(&id))
        .flatten()
        .collect();

    diagnostics.extend(
        bound
            .sets
            .iter()
            .filter(|set| !used.contains(&set.name))
            .map(|set| {
                bound.sources.diagnostic(
                    set.span,
                    DiagnosticCode::UnusedSet,
                    format!("set `{}` is never referenced", set.name),
                    DiagnosticSeverity::Warning,
                )
            }),
    );

    // Same shape as the set block above, over `bound.tests`/`bound.test_uses`
    // instead of `bound.sets`/`bound.set_uses`, and sharing the same
    // `reachable`/`always_reachable` fixpoint: a test held only by an
    // unreachable definition is unused in the same run that reports the
    // definition, exactly as for a set.
    let used_tests: BTreeSet<&str> = reachable
        .iter()
        .copied()
        .chain(always_reachable.iter().copied())
        .filter_map(|id| bound.test_uses.get(&id))
        .flatten()
        .map(parameters::authored_name)
        .collect();

    diagnostics.extend(
        bound
            .tests
            .iter()
            .filter(|test| {
                let name = test.name.as_str();
                parameters::authored_name(&test.name) == name && !used_tests.contains(name)
            })
            .map(|test| {
                bound.sources.diagnostic(
                    test.span,
                    DiagnosticCode::UnusedTest,
                    format!("test `{}` is never referenced", test.name),
                    DiagnosticSeverity::Warning,
                )
            }),
    );

    // The set a *caller* means by "evaluated". `reachable` alone holds only
    // definitions referenced from an emitting body, so it answers `false` for
    // every pattern — see this function's doc comment.
    let evaluated: BTreeSet<DefinitionId> =
        reachable.iter().copied().chain(always_reachable).collect();

    (diagnostics, evaluated)
}

fn limits_after_assertions(
    limits: CompileLimits,
    cost: &assertion::AssertionCost,
) -> CompileLimits {
    limits
        .tightened(|remaining| {
            remaining.max_expansion_work -= cost.expansion_work;
            remaining.max_generated_owned_bytes -= cost.generated_owned_bytes;
            remaining.max_nfa_states -= cost.states;
            remaining.max_transitions -= cost.transitions;
        })
        .expect("assertion costs were checked against the active compile limits")
}

fn check_assertion_spawn_budget(
    matcher: &CompiledCatalog,
    bound: &BoundProgram,
) -> Result<(), CompileError> {
    if matcher.requires_assertion_session()
        && let Some(decline) = matcher.spawn_decline()
    {
        return Err(CompileError::from_diagnostics(vec![
            Diagnostic::error_with_source_label(
                DiagnosticCode::LimitExceeded,
                bound.sources.source_label(SourceId::new(0)),
                0..0,
                format!(
                    "{} exceeded: requested {}, maximum {}",
                    decline.budget, decline.requested, decline.maximum
                ),
                1,
                1,
            ),
        ]));
    }
    Ok(())
}

/// Byte ranges in the original source, before expression rewriting.
pub struct DefinitionSource<'a> {
    pub name: &'a str,
    pub source: Arc<str>,
    pub declaration: std::ops::Range<usize>,
    /// Lexicons have no pattern expression.
    pub expression: Option<std::ops::Range<usize>>,
}

impl CompileOutput {
    /// Emitting patterns and lexicons in declaration order, excluding internal policy rules.
    pub fn definition_sources(&self) -> impl Iterator<Item = DefinitionSource<'_>> {
        let program = self.no_match.program();
        program
            .definitions
            .iter()
            .filter(|d| d.is_emitting() && !crate::fsm::policy::is_hidden(&d.name))
            .map(|d| {
                let range = d.span.byte_range();
                DefinitionSource {
                    name: d.name.as_str(),
                    source: program.sources.source_label(d.span.source()),
                    declaration: range.start as usize..range.end as usize,
                    expression: d
                        .expression_range
                        .as_ref()
                        .map(|r| r.start as usize..r.end as usize),
                }
            })
    }

    /// Restricts publication to one published name, after evaluating catalog policy.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic if no compiled definition publishes `name`.
    pub fn select_publication(&mut self, name: &str) -> Result<(), CompileError> {
        if self.matcher.select_published_name(name) {
            Ok(())
        } else {
            Err(CompileError::new(
                &self.no_match.program.sources.source_label(SourceId::new(0)),
                format!("no pattern named {name}"),
            ))
        }
    }

    /// Whether the name can be selected for example verification.
    #[must_use]
    pub fn has_example_definition(&self, name: &str) -> bool {
        self.matcher.patterns().contains_key(name)
            || self.no_match.program.definitions.iter().any(|definition| {
                definition.name == name
                    && definition.visibility() == Some(DefinitionVisibility::Fragment)
            })
    }

    pub(crate) fn fragment_example_matcher(
        &self,
        selected: &dyn Fn(&str) -> bool,
    ) -> Result<Option<CompiledCatalog>, CompileError> {
        let is_target = |definition: &BoundDefinition| {
            definition.visibility() == Some(DefinitionVisibility::Fragment)
                && selected(&definition.name)
                && super::examples::has_examples(|key| definition.metadata.contains_key(key))
        };
        if !self.no_match.program.definitions.iter().any(is_target) {
            return Ok(None);
        }
        // Keep bound reference IDs and source locations. Give only the selected
        // fragments a final state in this verifier-local recognizer.
        let mut bound = self.no_match.program.clone();
        for definition in &mut bound.definitions {
            let target = is_target(definition);
            if let BoundDefinitionBody::Pattern { visibility, .. } = &mut definition.body {
                *visibility = if target {
                    DefinitionVisibility::Pattern
                } else {
                    DefinitionVisibility::Fragment
                };
            }
            if !target {
                definition.metadata = Default::default();
            }
        }
        let limits = self.no_match.limits;
        let assertions = assertion::compile_assertions_for(
            &bound,
            &limits,
            &Default::default(),
            bound
                .definitions
                .iter()
                .filter(|definition| definition.is_ordinary_pattern()),
        )?;
        let nfa_limits = limits_after_assertions(limits, &assertions.cost);
        let mut execution = materialize_program(&bound, &limits, &assertions.occurrences)?;
        analyze_program(&mut execution, &bound.sources)?;
        let lowered = lower_to_nfa(&bound, &nfa_limits, &execution, &assertions.occurrences)?;
        let matcher = CompiledCatalog::from_parts(CompiledCatalogParts {
            patterns: lowered.patterns,
            state_machine: lowered.state_machine,
            assertions: assertions.catalog,
            anchor_programs: assertions.anchor_programs,
            execution: execution.into_vec(),
            lexicons: None,
            catalog_policy: Default::default(),
            analyzer_constraints: Vec::new(),
            vectors: Vec::new(),
            near_tests: Vec::new(),
            label_declarations: Vec::new(),
            attribute_kind_sites: Default::default(),
        });
        check_assertion_spawn_budget(&matcher, &bound)?;
        Ok(Some(matcher))
    }
}

fn unverifiable_examples_warnings(bound: &BoundProgram) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for definition in &bound.definitions {
        for (key, positive) in super::examples::VERIFIED_KEYS {
            let Some(entry) = definition.metadata.get(*key) else {
                continue;
            };
            let value = &entry.value;
            if !value.as_array().is_some_and(|entries| {
                entries
                    .iter()
                    .all(|entry| super::examples::Claim::parse(entry, *positive).is_some())
            }) {
                let expected = if *positive {
                    "strings or {text, spans} examples with nonempty, distinct [start, end) token intervals"
                } else {
                    "strings"
                };
                diagnostics.push(bound.sources.diagnostic(
                    entry.span,
                    DiagnosticCode::UnverifiableExamples,
                    format!(
                        "`{key}:` on `{}` must be a list of {expected} to be verifiable; found {value}",
                        definition.name
                    ),
                    DiagnosticSeverity::Warning,
                ));
            }
        }
    }
    diagnostics
}

/// Collect every definition this expression references, walking the expression
/// tree but not the referenced definitions' own bodies. The transitive closure
/// is the caller's job — see `unused_fragment_warnings`, which needs it seeded
/// from emitting definitions only.
fn collect_references(expr: &BoundExpr, out: &mut BTreeSet<DefinitionId>) {
    out.extend(expr.descendants().filter_map(|node| match node {
        BoundExpr::Definition { id, .. } => Some(*id),
        _ => None,
    }));
}

/// A catalog declaring two `policy` blocks.
///
/// Reported at `build` rather than at registration because the conflict is a
/// property of the **accumulated catalog**, not of either call: each document
/// is individually legal, and which one is "second" is decided by an order the
/// caller chose.
fn second_policy_block(
    sources: &SourceRegistry,
    first: SourceId,
    second: SourceId,
) -> CompileError {
    let earlier = sources.source_label(first);
    let later = sources.source_label(second);
    CompileError::from_diagnostics(vec![Diagnostic::error_with_source_label(
        DiagnosticCode::Syntax,
        Arc::clone(&later),
        0..0,
        format!(
            "this catalog declares a `policy` block in `{later}` and another in `{earlier}`; \
             operation order is semantic and never concatenates across blocks, so a catalog \
             declares at most one"
        ),
        1,
        1,
    )])
}

fn checked_stats_add(
    left: CompilerStats,
    right: CompilerStats,
    source_label: &Arc<str>,
) -> Result<CompilerStats, CompileError> {
    let add = |left: usize, right: usize, budget: &str| {
        left.checked_add(right)
            .ok_or_else(|| limit_error(Arc::clone(source_label), budget))
    };
    Ok(CompilerStats {
        source_bytes: add(
            left.source_bytes,
            right.source_bytes,
            "source byte count overflowed",
        )?,
        definitions: add(
            left.definitions,
            right.definitions,
            "definition count overflowed",
        )?,
        lexicon_members: add(
            left.lexicon_members,
            right.lexicon_members,
            "lexicon member count overflowed",
        )?,
        expression_nodes: add(
            left.expression_nodes,
            right.expression_nodes,
            "expression-node count overflowed",
        )?,
        max_depth: left.max_depth.max(right.max_depth),
        metadata_bytes: add(
            left.metadata_bytes,
            right.metadata_bytes,
            "metadata byte count overflowed",
        )?,
        regex_bytes: add(
            left.regex_bytes,
            right.regex_bytes,
            "regex byte count overflowed",
        )?,
        reference_edges: add(
            left.reference_edges,
            right.reference_edges,
            "reference-edge count overflowed",
        )?,
        expansion_work: 0,
        generated_owned_bytes: 0,
        nfa_states: 0,
        transitions: 0,
    })
}

fn enforce_accumulated_limits(
    stats: CompilerStats,
    limits: &CompileLimits,
    source_label: &Arc<str>,
) -> Result<(), CompileError> {
    for (actual, maximum, budget) in [
        (
            stats.source_bytes,
            limits.max_source_bytes(),
            "source bytes",
        ),
        (stats.definitions, limits.max_definitions(), "definitions"),
        (
            stats.lexicon_members,
            limits.max_lexicon_members(),
            "lexicon members",
        ),
        (
            stats.expression_nodes,
            limits.max_expression_nodes(),
            "expression nodes",
        ),
        (stats.max_depth, limits.max_nesting_depth(), "nesting depth"),
        (
            stats.metadata_bytes,
            limits.max_metadata_bytes(),
            "metadata bytes",
        ),
        (stats.regex_bytes, limits.max_regex_bytes(), "regex bytes"),
        (
            stats.reference_edges,
            limits.max_reference_edges(),
            "reference edges",
        ),
    ] {
        if actual > maximum {
            return Err(limit_error(
                Arc::clone(source_label),
                &format!("lingrep patterns builder exceeds the {budget} budget"),
            ));
        }
    }
    Ok(())
}

fn limit_error(source_name: impl Into<Arc<str>>, message: &str) -> CompileError {
    CompileError::from_diagnostics(vec![Diagnostic::error_with_source_label(
        DiagnosticCode::LimitExceeded,
        source_name.into(),
        0..0,
        message,
        1,
        1,
    )])
}
