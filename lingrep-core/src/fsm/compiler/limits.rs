/// The reason a caller's requested limits cannot be applied safely.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{budget} budget cannot be raised above {maximum} (requested {requested})")]
pub struct CompileLimitError {
    budget: &'static str,
    requested: usize,
    maximum: usize,
}

impl CompileLimitError {
    fn raised(budget: &'static str, requested: usize, maximum: usize) -> Self {
        Self {
            budget,
            requested,
            maximum,
        }
    }

    /// Returns the budget whose value was raised.
    pub fn budget(&self) -> &'static str {
        self.budget
    }

    /// Returns the requested value that was rejected.
    pub fn requested(&self) -> usize {
        self.requested
    }

    /// Returns the maximum allowed value.
    pub fn maximum(&self) -> usize {
        self.maximum
    }
}

const SUPPORTED_DEFAULTS: TightenedCompileLimits = TightenedCompileLimits {
    max_source_bytes: 1 << 20,
    max_definitions: 4_096,
    max_lexicon_members: 65_536,
    max_expression_nodes: 65_536,
    max_nesting_depth: 256,
    max_metadata_bytes: 1 << 18,
    max_regex_bytes: 1 << 18,
    max_reference_edges: 65_536,
    max_expansion_work: 1 << 18,
    max_generated_owned_bytes: 1 << 26,
    max_nfa_states: 1 << 17,
    max_transitions: 1 << 18,
    max_token_test_branches: 64,
    max_resolved_test_nodes: 4_096,
};

// `max_nesting_depth` is capped at 512 (2x default rather than 4x) because
// nesting consumes parser and compiler call stack; do not raise without
// stack-usage evidence.
const HARD_CEILING: TightenedCompileLimits = TightenedCompileLimits {
    max_source_bytes: 1 << 22,
    max_definitions: 16_384,
    max_lexicon_members: 1 << 20,
    max_expression_nodes: 1 << 18,
    max_nesting_depth: 512,
    max_metadata_bytes: 1 << 20,
    max_regex_bytes: 1 << 20,
    max_reference_edges: 1 << 18,
    max_expansion_work: 1 << 20,
    max_generated_owned_bytes: 1 << 28,
    max_nfa_states: 1 << 19,
    max_transitions: 1 << 20,
    max_token_test_branches: 256,
    max_resolved_test_nodes: 16_384,
};

/// Deterministic ceilings for source-derived lingrep patterns compilation work.
///
/// Callers begin with [`Default`] and use [`Self::tightened`] to select a
/// smaller trust-domain budget. Returned values expose read-only accessors;
/// only a [`TightenedCompileLimits`] draft may be mutated. Source bytes are
/// the checked sum of lingrep patterns text bytes and UTF-8 diagnostic-label bytes; a
/// multi-call builder applies that budget cumulatively. Generated owned bytes
/// conservatively charge cloned compatibility predicates, transition payload
/// fan-out, catalog names, and final catalog metadata before allocation.
#[derive(Clone, Copy, Debug)]
pub struct CompileLimits {
    values: TightenedCompileLimits,
}

/// Mutable draft supplied only to [`CompileLimits::tightened`].
///
/// Its public fields let callers choose smaller budgets without making an
/// already-validated [`CompileLimits`] value mutable.
#[derive(Clone, Copy, Debug)]
pub struct TightenedCompileLimits {
    /// Maximum checked sum of lingrep patterns text and UTF-8 diagnostic-label bytes.
    ///
    /// [`crate::fsm::FsmBuilder`] applies this budget cumulatively across all
    /// registered definitions.
    pub max_source_bytes: usize,
    pub max_definitions: usize,
    pub max_lexicon_members: usize,
    pub max_expression_nodes: usize,
    pub max_nesting_depth: usize,
    pub max_metadata_bytes: usize,
    pub max_regex_bytes: usize,
    pub max_reference_edges: usize,
    /// Maximum expression and reference visits during NFA lowering.
    ///
    /// Also bounds catalog-wide resolved nodes produced by `test` reference
    /// substitution.
    pub max_expansion_work: usize,
    /// Maximum source-derived bytes owned by generated compatibility values,
    /// transition payloads, catalog names, and catalog metadata clones.
    pub max_generated_owned_bytes: usize,
    pub max_nfa_states: usize,
    pub max_transitions: usize,
    /// Maximum branches a token test's disjunctive normal form may distribute
    /// to.
    pub max_token_test_branches: usize,
    /// Maximum resolved-tree nodes a token test may expand to once its `test`
    /// references are substituted, checked before distribution runs.
    pub max_resolved_test_nodes: usize,
}

impl CompileLimits {
    /// Returns a copy with a caller-supplied subset of budgets tightened.
    ///
    /// # Errors
    ///
    /// Returns [`CompileLimitError`] when the closure raises any value above
    /// the current limits or the compiler's hard ceiling.
    pub fn tightened(
        self,
        configure: impl FnOnce(&mut TightenedCompileLimits),
    ) -> Result<Self, CompileLimitError> {
        let mut values = self.values;
        configure(&mut values);

        Self::ensure_not_above_values(values, self.values)?;
        Self::ensure_not_above_values(values, HARD_CEILING)?;

        Ok(Self { values })
    }

    /// Returns the maximum checked sum of lingrep patterns text and diagnostic-label bytes.
    pub fn max_source_bytes(&self) -> usize {
        self.values.max_source_bytes
    }

    pub(crate) fn max_definitions(&self) -> usize {
        self.values.max_definitions
    }

    pub(crate) fn max_lexicon_members(&self) -> usize {
        self.values.max_lexicon_members
    }

    pub(crate) fn max_expression_nodes(&self) -> usize {
        self.values.max_expression_nodes
    }

    /// Every expanded expression or reference visit consumes one unit,
    /// including repeated visits through a reference DAG.
    pub(crate) fn max_expansion_work(&self) -> usize {
        self.values.max_expansion_work
    }

    pub(crate) fn max_generated_owned_bytes(&self) -> usize {
        self.values.max_generated_owned_bytes
    }

    pub(super) fn after_generated_payload(mut self, bytes: usize) -> Self {
        self.values.max_generated_owned_bytes =
            self.values.max_generated_owned_bytes.saturating_sub(bytes);
        self
    }

    pub(super) fn after_expansion_work(mut self, visits: usize) -> Self {
        self.values.max_expansion_work = self.values.max_expansion_work.saturating_sub(visits);
        self
    }

    pub(crate) fn max_nesting_depth(&self) -> usize {
        self.values.max_nesting_depth
    }

    pub(crate) fn max_metadata_bytes(&self) -> usize {
        self.values.max_metadata_bytes
    }

    pub(crate) fn max_regex_bytes(&self) -> usize {
        self.values.max_regex_bytes
    }

    pub(crate) fn max_reference_edges(&self) -> usize {
        self.values.max_reference_edges
    }

    pub(crate) fn max_nfa_states(&self) -> usize {
        self.values.max_nfa_states
    }

    pub(crate) fn max_transitions(&self) -> usize {
        self.values.max_transitions
    }

    pub(crate) fn max_token_test_branches(&self) -> usize {
        self.values.max_token_test_branches
    }

    /// Checked before DNF distribution to bound `test` substitution expansion
    /// independently of [`Self::max_token_test_branches`].
    pub(crate) fn max_resolved_test_nodes(&self) -> usize {
        self.values.max_resolved_test_nodes
    }

    fn ensure_not_above_values(
        requested: TightenedCompileLimits,
        maximum: TightenedCompileLimits,
    ) -> Result<(), CompileLimitError> {
        let check = |name, field: fn(&TightenedCompileLimits) -> usize| {
            check_limit(name, field(&requested), field(&maximum))
        };
        check("source bytes", |v| v.max_source_bytes)?;
        check("definitions", |v| v.max_definitions)?;
        check("lexicon members", |v| v.max_lexicon_members)?;
        check("expression nodes", |v| v.max_expression_nodes)?;
        check("nesting depth", |v| v.max_nesting_depth)?;
        check("metadata bytes", |v| v.max_metadata_bytes)?;
        check("regex bytes", |v| v.max_regex_bytes)?;
        check("reference edges", |v| v.max_reference_edges)?;
        check("NFA expansion work", |v| v.max_expansion_work)?;
        check("generated owned bytes", |v| v.max_generated_owned_bytes)?;
        check("NFA states", |v| v.max_nfa_states)?;
        check("transitions", |v| v.max_transitions)?;
        check("token test branches", |v| v.max_token_test_branches)?;
        check("resolved test nodes", |v| v.max_resolved_test_nodes)
    }
}

impl Default for CompileLimits {
    fn default() -> Self {
        Self {
            values: SUPPORTED_DEFAULTS,
        }
    }
}

fn check_limit(
    budget: &'static str,
    requested: usize,
    maximum: usize,
) -> Result<(), CompileLimitError> {
    if requested > maximum {
        return Err(CompileLimitError::raised(budget, requested, maximum));
    }
    Ok(())
}

/// Measurements gathered through compiler phases for selecting final limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompilerStats {
    pub(crate) source_bytes: usize,
    pub(crate) definitions: usize,
    pub(crate) lexicon_members: usize,
    pub(crate) expression_nodes: usize,
    pub(crate) max_depth: usize,
    pub(crate) metadata_bytes: usize,
    pub(crate) regex_bytes: usize,
    pub(crate) reference_edges: usize,
    pub(crate) expansion_work: usize,
    pub(crate) generated_owned_bytes: usize,
    pub(crate) nfa_states: usize,
    pub(crate) transitions: usize,
}

impl CompilerStats {
    /// Returns the checked sum of accepted lingrep patterns text and UTF-8 label bytes.
    ///
    /// A source label is charged once regardless of its definition count;
    /// builder output reports the cumulative total across registrations.
    pub fn source_bytes(&self) -> usize {
        self.source_bytes
    }

    /// Returns the number of named definitions.
    pub fn definitions(&self) -> usize {
        self.definitions
    }

    /// Returns the number of decoded members across inline lexicons.
    pub fn lexicon_members(&self) -> usize {
        self.lexicon_members
    }

    /// Returns the number of typed expression nodes.
    pub fn expression_nodes(&self) -> usize {
        self.expression_nodes
    }

    /// Returns the deepest typed expression level.
    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Returns the metadata source bytes charged by the compiler.
    pub fn metadata_bytes(&self) -> usize {
        self.metadata_bytes
    }

    /// Returns the number of regex pattern bytes.
    pub fn regex_bytes(&self) -> usize {
        self.regex_bytes
    }

    /// Returns the number of bound definition-reference edges.
    pub fn reference_edges(&self) -> usize {
        self.reference_edges
    }

    /// Returns the expression/reference visits performed by NFA lowering.
    pub fn expansion_work(&self) -> usize {
        self.expansion_work
    }

    /// Returns the conservative source-derived owned-byte charge generated by
    /// compatibility lowering, transition payload fan-out, and catalog clones.
    ///
    /// This is a deterministic compiler budget, not an allocator or RSS
    /// measurement. Fixed state/transition structure is bounded separately by
    /// the NFA count budgets.
    pub fn generated_owned_bytes(&self) -> usize {
        self.generated_owned_bytes
    }

    /// Returns the number of generated NFA states, excluding global state zero.
    pub fn nfa_states(&self) -> usize {
        self.nfa_states
    }

    /// Returns the number of generated NFA transitions.
    pub fn transitions(&self) -> usize {
        self.transitions
    }
}

impl std::fmt::Display for CompilerStats {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "definitions={} lexicon-members={} expressions={} references={} depth={} regex-bytes={} metadata-bytes={} expansion-work={} nfa-states={} transitions={} generated-bytes={} source-bytes={}",
            self.definitions,
            self.lexicon_members,
            self.expression_nodes,
            self.reference_edges,
            self.max_depth,
            self.regex_bytes,
            self.metadata_bytes,
            self.expansion_work,
            self.nfa_states,
            self.transitions,
            self.generated_owned_bytes,
            self.source_bytes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_can_tighten_but_not_raise_the_hard_ceiling() {
        assert!(
            CompileLimits::default()
                .tightened(|limits| limits.max_definitions = 1)
                .is_ok()
        );
        assert!(
            CompileLimits::default()
                .tightened(|limits| limits.max_definitions = usize::MAX)
                .is_err()
        );
    }

    #[test]
    fn tightened_limits_cannot_relax_an_existing_limit() {
        let tightened = CompileLimits::default()
            .tightened(|limits| limits.max_source_bytes = 128)
            .expect("tightening a default limit must succeed");

        assert!(
            tightened
                .tightened(|limits| limits.max_source_bytes = 129)
                .is_err()
        );
    }

    #[test]
    fn tightened_limits_expose_configured_values_without_mutability() {
        let tightened = CompileLimits::default()
            .tightened(|limits| limits.max_definitions = 1)
            .expect("tightening a default limit must succeed");

        assert_eq!(tightened.max_definitions(), 1);
    }

    #[test]
    fn all_limit_accessors_report_tightened_values() {
        let tightened = CompileLimits::default()
            .tightened(|limits| {
                limits.max_source_bytes = 101;
                limits.max_definitions = 102;
                limits.max_expression_nodes = 103;
                limits.max_nesting_depth = 104;
                limits.max_metadata_bytes = 105;
                limits.max_regex_bytes = 106;
                limits.max_reference_edges = 107;
                limits.max_expansion_work = 108;
                limits.max_generated_owned_bytes = 109;
                limits.max_nfa_states = 110;
                limits.max_transitions = 111;
                limits.max_token_test_branches = 63;
                limits.max_resolved_test_nodes = 112;
            })
            .expect("tightening every limit must succeed");

        assert_eq!(tightened.max_source_bytes(), 101);
        assert_eq!(tightened.max_definitions(), 102);
        assert_eq!(tightened.max_expression_nodes(), 103);
        assert_eq!(tightened.max_nesting_depth(), 104);
        assert_eq!(tightened.max_metadata_bytes(), 105);
        assert_eq!(tightened.max_regex_bytes(), 106);
        assert_eq!(tightened.max_reference_edges(), 107);
        assert_eq!(tightened.max_expansion_work(), 108);
        assert_eq!(tightened.max_generated_owned_bytes(), 109);
        assert_eq!(tightened.max_nfa_states(), 110);
        assert_eq!(tightened.max_transitions(), 111);
        assert_eq!(tightened.max_token_test_branches(), 63);
        assert_eq!(tightened.max_resolved_test_nodes(), 112);
    }

    #[test]
    fn compiler_stats_start_with_all_budget_measurements_at_zero() {
        assert_eq!(
            CompilerStats::default(),
            CompilerStats {
                source_bytes: 0,
                definitions: 0,
                lexicon_members: 0,
                expression_nodes: 0,
                max_depth: 0,
                metadata_bytes: 0,
                regex_bytes: 0,
                reference_edges: 0,
                expansion_work: 0,
                generated_owned_bytes: 0,
                nfa_states: 0,
                transitions: 0,
            }
        );
    }

    #[test]
    fn compiler_stats_display_is_compact_and_machine_scannable() {
        let stats = CompilerStats {
            definitions: 2,
            nfa_states: 3,
            transitions: 4,
            ..CompilerStats::default()
        };

        let rendered = stats.to_string();
        assert!(rendered.contains("definitions=2"));
        assert!(rendered.contains("nfa-states=3"));
        assert!(rendered.contains("transitions=4"));
        assert!(!rendered.contains('\n'));
    }

    #[test]
    fn supported_defaults_and_hard_ceilings_match_the_measured_policy() {
        let limits = CompileLimits::default();

        assert_eq!(limits.values.max_source_bytes, 1 << 20);
        assert_eq!(limits.values.max_definitions, 4_096);
        assert_eq!(limits.values.max_expression_nodes, 65_536);
        assert_eq!(limits.values.max_nesting_depth, 256);
        assert_eq!(limits.values.max_metadata_bytes, 1 << 18);
        assert_eq!(limits.values.max_regex_bytes, 1 << 18);
        assert_eq!(limits.values.max_reference_edges, 65_536);
        assert_eq!(limits.values.max_expansion_work, 1 << 18);
        assert_eq!(limits.values.max_generated_owned_bytes, 1 << 26);
        assert_eq!(limits.values.max_nfa_states, 1 << 17);
        assert_eq!(limits.values.max_transitions, 1 << 18);
        assert_eq!(limits.values.max_token_test_branches, 64);
        assert_eq!(limits.values.max_resolved_test_nodes, 4_096);

        assert_eq!(HARD_CEILING.max_source_bytes, 1 << 22);
        assert_eq!(HARD_CEILING.max_definitions, 16_384);
        assert_eq!(HARD_CEILING.max_expression_nodes, 1 << 18);
        assert_eq!(HARD_CEILING.max_nesting_depth, 512);
        assert_eq!(HARD_CEILING.max_metadata_bytes, 1 << 20);
        assert_eq!(HARD_CEILING.max_regex_bytes, 1 << 20);
        assert_eq!(HARD_CEILING.max_reference_edges, 1 << 18);
        assert_eq!(HARD_CEILING.max_expansion_work, 1 << 20);
        assert_eq!(HARD_CEILING.max_generated_owned_bytes, 1 << 28);
        assert_eq!(HARD_CEILING.max_nfa_states, 1 << 19);
        assert_eq!(HARD_CEILING.max_transitions, 1 << 20);
        assert_eq!(HARD_CEILING.max_token_test_branches, 256);
        assert_eq!(HARD_CEILING.max_resolved_test_nodes, 16_384);
    }
}
