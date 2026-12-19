//! Authored ([`Program`]) and compile-time bound ([`BoundProgram`]) policy programs.
//!
//! [`BoundProgram`] replaces definition and group names with [`DefId`] and
//! [`GroupId`]. Record identity during execution is [`RawId`], an index into
//! the sentence's canonical raw match slice.

use std::collections::BTreeMap;

use compact_str::CompactString;
use indexmap::IndexMap;

use super::compiler::model::{SourceId, SourceSpan};
use super::policy::Terminal;

/// Partition class per authored definition name, resolved at compile time from
/// catalog metadata. Definitions lacking the `partition:` key have no entry and
/// are excluded from the statement.
pub type PartitionMap = BTreeMap<CompactString, CompactString>;

/// Source location where a policy operation was declared (source ID and byte range).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PolicySpan(pub(crate) SourceSpan);

/// Index of a definition in the catalog's complete definition list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefId(pub(crate) usize);

impl DefId {
    /// This definition's index in the catalog's complete definition list.
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

/// A declared group's index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(pub(crate) usize);

impl GroupId {
    /// This group's index.
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

/// A raw match's index in the canonical slice for one sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RawId(pub(crate) usize);

impl RawId {
    /// This match's index in the sentence's canonical raw slice.
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

/// One catalog's authored policy program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    /// Operations in authored order. Order is semantic.
    pub ops: Vec<Op>,
    /// One label per entry in [`Self::ops`], at the same index.
    pub labels: Vec<StatementLabel>,
}

/// Target set of an operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    All,
    Patterns,
    Def(CompactString),
    Group(CompactString),
}

/// Operand referenced by an association.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operand {
    Def(CompactString),
    Group(CompactString),
}

/// Action taken by an association when its relation holds for a subject record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Exclude,
    Require,
    RequireStable,
    Detach,
}

/// Positional relation between a subject record and an operand match, always
/// evaluated on raw spans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    AtStart,
    AtEnd,
    After,
    Before,
    Within,
    InSentence,
}

/// Match set from which an association draws operands (required on every
/// association).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// Immutable canonical match set, including synthesized evidence.
    Raw,
    /// Survivor snapshot taken at this operation's entry.
    Current,
}

/// One ranking dimension for `resolve`.
///
/// A rank must be total. `[…, Start, End, Pattern]` is total only
/// because the emitter dedups on `(pattern, start, end)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Criterion {
    Longest,
    Shortest,
    PriorityOrder,
    MetadataOrder(MetadataOrder),
    Start,
    End,
    Pattern,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetadataOrder {
    pub(crate) key: CompactString,
    pub(crate) values: BTreeMap<CompactString, usize>,
    pub(crate) ranks: Vec<usize>,
}

/// One authored operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Resolve {
        subject: Subject,
        rank: Vec<Criterion>,
        /// Authored `partition:` metadata key, resolved into a [`PartitionMap`]
        /// during compilation.
        partition: Option<CompactString>,
        span: PolicySpan,
    },
    Associate {
        effect: Effect,
        subject: Subject,
        operand: Operand,
        relation: Relation,
        evidence: Evidence,
        span: PolicySpan,
    },
    Admit {
        subject: Subject,
        terminal: Terminal,
        anchor: CompactString,
        span: PolicySpan,
    },
}

impl Op {
    /// This operation's source span.
    #[must_use]
    pub fn span(&self) -> PolicySpan {
        let (Self::Resolve { span, .. } | Self::Associate { span, .. } | Self::Admit { span, .. }) =
            self;
        *span
    }

    /// This operation's subject.
    #[must_use]
    pub fn subject(&self) -> &Subject {
        let (Self::Resolve { subject, .. }
        | Self::Associate { subject, .. }
        | Self::Admit { subject, .. }) = self;
        subject
    }
}

/// Whitespace-collapsed source text and 1-based opening line of one policy statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementLabel {
    text: CompactString,
    line: u32,
    source: Option<std::sync::Arc<str>>,
    column: Option<u32>,
}

impl StatementLabel {
    /// Builds a label from source text and opening line, collapsing whitespace
    /// runs to one space.
    pub(crate) fn new(source_text: &str, line: u32) -> Self {
        Self {
            text: source_text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .into(),
            line,
            source: None,
            column: None,
        }
    }

    pub(crate) fn with_source(mut self, source: std::sync::Arc<str>, column: u32) -> Self {
        self.source = Some(source);
        self.column = Some(column);
        self
    }

    pub(crate) fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    pub(crate) fn column(&self) -> Option<u32> {
        self.column
    }

    /// The statement as written, with runs of whitespace collapsed to one
    /// space.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The 1-based line the statement opens on, in the file that declared it.
    #[must_use]
    pub fn line(&self) -> u32 {
        self.line
    }
}

/// One catalog's bound policy program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoundProgram {
    pub ops: Vec<BoundOp>,
    /// One label per entry in [`Self::ops`], at the same index.
    labels: Vec<StatementLabel>,
}

impl BoundProgram {
    pub(crate) fn rank_table_bytes(&self) -> usize {
        self.ops
            .iter()
            .filter_map(|op| match op {
                BoundOp::Resolve { rank, .. } => Some(rank),
                _ => None,
            })
            .flatten()
            .map(|criterion| match criterion {
                Criterion::MetadataOrder(order) => order.ranks.len() * size_of::<usize>(),
                _ => 0,
            })
            .sum()
    }

    /// Pairs bound operations with their statement labels.
    ///
    /// # Panics
    ///
    /// Panics if `ops.len() != labels.len()`.
    #[must_use]
    pub(crate) fn new(ops: Vec<BoundOp>, labels: Vec<StatementLabel>) -> Self {
        assert_eq!(
            ops.len(),
            labels.len(),
            "one statement label per bound operation"
        );
        Self { ops, labels }
    }

    /// Each statement's label, in authored order and indexed alike with
    /// [`Self::ops`].
    #[must_use]
    pub fn labels(&self) -> &[StatementLabel] {
        &self.labels
    }

    fn declares_resolve(&self) -> bool {
        self.ops
            .iter()
            .any(|op| matches!(op, BoundOp::Resolve { .. }))
    }

    #[must_use]
    pub(crate) fn with_overlaps(mut self, overlaps: Overlaps) -> Self {
        match overlaps {
            Overlaps::Catalog => {}
            Overlaps::Keep => {
                let (ops, labels) = self
                    .ops
                    .into_iter()
                    .zip(self.labels)
                    .filter(|(op, _)| !matches!(op, BoundOp::Resolve { .. }))
                    .unzip();
                self = Self::new(ops, labels);
            }
            Overlaps::Longest if self.declares_resolve() => {}
            Overlaps::Longest => {
                self.ops.push(BoundOp::Resolve {
                    subject: BoundSubject::Patterns,
                    rank: vec![
                        Criterion::Longest,
                        Criterion::Start,
                        Criterion::End,
                        Criterion::Pattern,
                    ],
                    partition: None,
                    span: PolicySpan(
                        SourceSpan::new(SourceId::new(0), 0..0).expect("an empty range"),
                    ),
                });
                self.labels.push(StatementLabel::new(LONGEST_RESOLVE, 0));
            }
        }
        self
    }
}

const LONGEST_RESOLVE: &str = "resolve patterns rank: [longest, start, end, pattern].";

/// How one run treats overlapping records of different definitions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overlaps {
    /// Run the catalog's policy block as written.
    #[default]
    Catalog,
    /// Run the block without its `resolve` statements.
    Keep,
    /// Run the block, followed by `resolve patterns rank: [longest, start,
    /// end, pattern]` when it declares no `resolve` statement.
    Longest,
}

/// A resolved subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundSubject {
    All,
    Patterns,
    Def(DefId),
    Group(GroupId),
}

/// A resolved operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundOperand {
    Def(DefId),
    Group(GroupId),
}

/// One bound operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundOp {
    Resolve {
        subject: BoundSubject,
        rank: Vec<Criterion>,
        /// Partition classes for `partition:`; the rank contest runs
        /// independently per class and skips definitions without an entry.
        /// Populated by the compiler after [`Program::bind`].
        partition: Option<PartitionMap>,
        span: PolicySpan,
    },
    Associate {
        effect: Effect,
        subject: BoundSubject,
        operand: BoundOperand,
        relation: Relation,
        evidence: Evidence,
        span: PolicySpan,
    },
    Admit {
        subject: BoundSubject,
        terminal: Terminal,
        anchor: CompactString,
        span: PolicySpan,
    },
}

impl BoundOp {
    /// This operation's source span.
    #[must_use]
    pub fn span(&self) -> PolicySpan {
        let (Self::Resolve { span, .. } | Self::Associate { span, .. } | Self::Admit { span, .. }) =
            self;
        *span
    }

    /// This operation's subject.
    #[must_use]
    pub fn subject(&self) -> BoundSubject {
        let (Self::Resolve { subject, .. }
        | Self::Associate { subject, .. }
        | Self::Admit { subject, .. }) = self;
        *subject
    }
}

/// An unresolved name, carrying the statement that named it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindError {
    pub name: CompactString,
    pub span: PolicySpan,
    pub kind: BindErrorKind,
}

/// Which namespace a [`BindError`]'s name failed to resolve in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindErrorKind {
    UnknownDefinition,
    UnknownGroup,
}

/// Group membership keyed by [`GroupId`], indexed over the catalog's complete
/// definition list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupIndex {
    names: Vec<CompactString>,
    members: Vec<Vec<DefId>>,
}

impl GroupIndex {
    /// An index declaring no groups.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds a group index from the catalog's complete definition list, where
    /// each slice index is a [`DefId`]. Group IDs are assigned in sorted-name
    /// order.
    #[must_use]
    pub fn from_definition_groups(groups: &[Vec<CompactString>]) -> Self {
        let mut names: Vec<CompactString> = groups.iter().flatten().cloned().collect();
        names.sort_unstable();
        names.dedup();

        let mut members = vec![Vec::new(); names.len()];
        for (index, declared) in groups.iter().enumerate() {
            for group in declared {
                let position = names
                    .binary_search(group)
                    .expect("every declared group name is in the sorted set");
                members[position].push(DefId(index));
            }
        }

        Self { names, members }
    }

    pub(crate) fn declare(&mut self, name: &CompactString) {
        if let Err(position) = self.names.binary_search(name) {
            self.names.insert(position, name.clone());
            self.members.insert(position, Vec::new());
        }
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, &[DefId])> {
        self.names
            .iter()
            .zip(&self.members)
            .map(|(name, members)| (name.as_str(), members.as_slice()))
    }

    /// This group's identifier, if it is declared.
    #[must_use]
    pub fn id(&self, name: &str) -> Option<GroupId> {
        self.names
            .binary_search_by(|held| held.as_str().cmp(name))
            .ok()
            .map(GroupId)
    }

    /// Returns every definition in `name`, ascending, or `None` if undeclared.
    #[must_use]
    pub fn members_of(&self, name: &str) -> Option<&[DefId]> {
        self.id(name).map(|group| self.members(group))
    }

    /// Returns every definition in `group`, ascending. Panics if `group` is out
    /// of bounds.
    #[must_use]
    pub(crate) fn members(&self, group: GroupId) -> &[DefId] {
        &self.members[group.0]
    }

    /// Returns `group`'s authored name. Panics if `group` is out of bounds.
    #[must_use]
    pub(crate) fn name(&self, group: GroupId) -> &str {
        &self.names[group.0]
    }

    /// Whether `subject` selects `definition`.
    #[must_use]
    pub(crate) fn selects(&self, subject: BoundSubject, definition: DefId) -> bool {
        match subject {
            BoundSubject::All => true,
            BoundSubject::Patterns => true, // narrowed by ExecContext at runtime
            BoundSubject::Def(id) => id == definition,
            BoundSubject::Group(group) => self.members(group).contains(&definition),
        }
    }

    /// Every definition an operand can select, ascending.
    ///
    /// A single definition yields one; a group yields its members.
    #[must_use]
    pub(crate) fn expand_operand(&self, operand: BoundOperand) -> Vec<DefId> {
        match operand {
            BoundOperand::Def(id) => vec![id],
            BoundOperand::Group(group) => self.members(group).to_vec(),
        }
    }

    #[must_use]
    pub(crate) fn expand_subject(&self, subject: BoundSubject, eligible: &[DefId]) -> Vec<DefId> {
        match subject {
            BoundSubject::All => eligible.to_vec(),
            BoundSubject::Patterns => eligible.to_vec(),
            BoundSubject::Def(id) => {
                if eligible.contains(&id) {
                    vec![id]
                } else {
                    Vec::new()
                }
            }
            BoundSubject::Group(group) => self
                .members(group)
                .iter()
                .filter(|member| eligible.contains(member))
                .copied()
                .collect(),
        }
    }
}

/// Catalog definition table mapping authored names to [`DefId`] values and
/// tracking subject-eligible and ordinary-pattern subsets.
///
/// Built from the complete definition list; synthesized `__policy__` emitters
/// receive their own IDs and are mapped back by `CatalogPolicy`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefinitionDomain {
    /// Authored name to identifier. Insertion order is [`DefId`] order.
    ids: IndexMap<CompactString, DefId>,
    /// The subject domain, ascending.
    eligible: Vec<DefId>,
    patterns: Vec<DefId>,
}

impl DefinitionDomain {
    /// A domain declaring no definitions.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds the domain from the complete definition list in declaration order; flags identify subject eligibility and ordinary patterns.
    pub fn new<'a>(definitions: impl IntoIterator<Item = (&'a str, bool, bool)>) -> Self {
        let mut ids = IndexMap::new();
        let mut eligible = Vec::new();
        let mut patterns = Vec::new();
        for (index, (name, subject_eligible, ordinary_pattern)) in
            definitions.into_iter().enumerate()
        {
            ids.insert(CompactString::new(name), DefId(index));
            if subject_eligible {
                eligible.push(DefId(index));
            }
            if ordinary_pattern {
                patterns.push(DefId(index));
            }
        }
        Self {
            ids,
            eligible,
            patterns,
        }
    }

    /// This definition's identifier, if the catalog declares it.
    #[must_use]
    pub fn id(&self, name: &str) -> Option<DefId> {
        self.ids.get(name).copied()
    }

    /// Returns `definition`'s authored name. Panics if `definition` is out of bounds.
    #[must_use]
    pub(crate) fn name(&self, definition: DefId) -> &str {
        self.ids
            .get_index(definition.0)
            .map(|(name, _)| name.as_str())
            .expect("a DefId issued by this domain indexes it")
    }

    /// Subject-eligible emitting definitions, ascending (the expansion of `all`).
    #[must_use]
    pub fn eligible(&self) -> &[DefId] {
        &self.eligible
    }

    /// Returns the subject domain for `subject` (`patterns` excludes lexicons;
    /// other subjects use `eligible`).
    #[must_use]
    pub(crate) fn eligible_for(&self, subject: BoundSubject) -> &[DefId] {
        if matches!(subject, BoundSubject::Patterns) {
            &self.patterns
        } else {
            &self.eligible
        }
    }

    #[must_use]
    pub fn patterns(&self) -> &[DefId] {
        &self.patterns
    }

    #[must_use]
    pub fn is_pattern(&self, definition: DefId) -> bool {
        self.patterns.contains(&definition)
    }
}

impl Program {
    /// Resolves every name against the catalog's definitions and groups.
    ///
    /// `definitions` is the complete definition list; a name's index is its
    /// [`DefId`]. Collects all unresolved names in one pass.
    ///
    /// # Errors
    ///
    /// Returns every subject or operand naming an unknown definition or group.
    pub fn bind(
        &self,
        definitions: &[CompactString],
        groups: &GroupIndex,
    ) -> Result<BoundProgram, Vec<BindError>> {
        let mut errors = Vec::new();
        let mut ops = Vec::with_capacity(self.ops.len());
        let mut labels = Vec::with_capacity(self.ops.len());

        for (op, label) in self.ops.iter().zip(&self.labels) {
            let span = op.span();

            // Resolve both subject and operand before skipping so one compile
            // reports both unresolved names in the same statement.
            let subject = bind_subject(op.subject(), span, definitions, groups, &mut errors);
            let operand = match op {
                Op::Associate { operand, .. } => Some(bind_operand(
                    operand,
                    span,
                    definitions,
                    groups,
                    &mut errors,
                )),
                Op::Resolve { .. } | Op::Admit { .. } => None,
            };

            let Some(subject) = subject else { continue };

            ops.push(match op {
                Op::Resolve { rank, .. } => BoundOp::Resolve {
                    subject,
                    rank: rank.clone(),
                    partition: None,
                    span,
                },
                Op::Associate {
                    effect,
                    relation,
                    evidence,
                    ..
                } => {
                    let Some(Some(operand)) = operand else {
                        continue;
                    };
                    BoundOp::Associate {
                        effect: *effect,
                        subject,
                        operand,
                        relation: *relation,
                        evidence: *evidence,
                        span,
                    }
                }
                Op::Admit {
                    terminal, anchor, ..
                } => BoundOp::Admit {
                    subject,
                    terminal: *terminal,
                    anchor: anchor.clone(),
                    span,
                },
            });
            labels.push(label.clone());
        }

        if errors.is_empty() {
            Ok(BoundProgram::new(ops, labels))
        } else {
            Err(errors)
        }
    }
}

fn definition_id(
    name: &CompactString,
    span: PolicySpan,
    definitions: &[CompactString],
    errors: &mut Vec<BindError>,
) -> Option<DefId> {
    let found = definitions.iter().position(|held| held == name).map(DefId);
    if found.is_none() {
        errors.push(BindError {
            name: name.clone(),
            span,
            kind: BindErrorKind::UnknownDefinition,
        });
    }
    found
}

fn group_id(
    name: &CompactString,
    span: PolicySpan,
    groups: &GroupIndex,
    errors: &mut Vec<BindError>,
) -> Option<GroupId> {
    let found = groups.id(name);
    if found.is_none() {
        errors.push(BindError {
            name: name.clone(),
            span,
            kind: BindErrorKind::UnknownGroup,
        });
    }
    found
}

fn bind_subject(
    subject: &Subject,
    span: PolicySpan,
    definitions: &[CompactString],
    groups: &GroupIndex,
    errors: &mut Vec<BindError>,
) -> Option<BoundSubject> {
    match subject {
        Subject::All => Some(BoundSubject::All),
        Subject::Patterns => Some(BoundSubject::Patterns),
        Subject::Def(name) => definition_id(name, span, definitions, errors).map(BoundSubject::Def),
        Subject::Group(name) => group_id(name, span, groups, errors).map(BoundSubject::Group),
    }
}

fn bind_operand(
    operand: &Operand,
    span: PolicySpan,
    definitions: &[CompactString],
    groups: &GroupIndex,
    errors: &mut Vec<BindError>,
) -> Option<BoundOperand> {
    match operand {
        Operand::Def(name) => definition_id(name, span, definitions, errors).map(BoundOperand::Def),
        Operand::Group(name) => group_id(name, span, groups, errors).map(BoundOperand::Group),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsm::compiler::model::SourceId;

    fn span() -> PolicySpan {
        PolicySpan(SourceSpan::new(SourceId::new(0), 0..1).expect("a valid range"))
    }

    fn names(values: &[&str]) -> Vec<CompactString> {
        values
            .iter()
            .map(|value| CompactString::new(*value))
            .collect()
    }

    fn groups(values: &[Option<&str>]) -> Vec<Vec<CompactString>> {
        values
            .iter()
            .map(|value| value.map(CompactString::new).into_iter().collect())
            .collect()
    }

    fn total_rank() -> Vec<Criterion> {
        vec![
            Criterion::Longest,
            Criterion::Start,
            Criterion::End,
            Criterion::Pattern,
        ]
    }

    fn authored(ops: Vec<Op>) -> Program {
        let labels = (0..ops.len())
            .map(|index| StatementLabel::new(&format!("statement {index}"), 1))
            .collect();
        Program { ops, labels }
    }

    #[test]
    fn a_def_id_survives_an_ungrouped_definition_ahead_of_it() {
        let index = GroupIndex::from_definition_groups(&groups(&[None, Some("g")]));
        let g = index.id("g").expect("`g` is declared");
        assert_eq!(
            index.members(g),
            &[DefId(1)],
            "the grouped definition is the second in the catalog"
        );
    }

    #[test]
    fn a_group_id_is_a_property_of_the_catalog_not_of_read_order() {
        let forwards = GroupIndex::from_definition_groups(&groups(&[Some("a"), Some("z")]));
        let backwards = GroupIndex::from_definition_groups(&groups(&[Some("z"), Some("a")]));
        assert_eq!(
            forwards.id("a").expect("declared"),
            backwards.id("a").expect("declared"),
            "sorted-name numbering, so declaration order cannot leak into an id"
        );
    }

    #[test]
    fn an_undeclared_group_has_no_id() {
        let index = GroupIndex::from_definition_groups(&groups(&[Some("g")]));
        assert!(index.id("absent").is_none());
    }

    #[test]
    fn binding_resolves_a_subject_to_its_definition_id() {
        let program = authored(vec![Op::Resolve {
            subject: Subject::Def(CompactString::new("b")),
            rank: total_rank(),
            partition: None,
            span: span(),
        }]);
        let bound = program
            .bind(&names(&["a", "b"]), &GroupIndex::empty())
            .expect("resolves");
        assert_eq!(bound.ops[0].subject(), BoundSubject::Def(DefId(1)));
    }

    #[test]
    fn binding_reports_an_unresolved_definition_rather_than_dropping_it() {
        let program = authored(vec![Op::Resolve {
            subject: Subject::Def(CompactString::new("missing")),
            rank: total_rank(),
            partition: None,
            span: span(),
        }]);
        let errors = program
            .bind(&names(&["a"]), &GroupIndex::empty())
            .expect_err("must not silently drop");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].name, "missing");
        assert_eq!(errors[0].kind, BindErrorKind::UnknownDefinition);
    }

    #[test]
    fn binding_reports_an_unresolved_group_in_the_group_namespace() {
        let program = authored(vec![Op::Resolve {
            subject: Subject::Group(CompactString::new("nope")),
            rank: total_rank(),
            partition: None,
            span: span(),
        }]);
        let errors = program
            .bind(&names(&["a"]), &GroupIndex::empty())
            .expect_err("must not silently drop");
        assert_eq!(errors[0].kind, BindErrorKind::UnknownGroup);
    }

    #[test]
    fn binding_collects_every_unresolved_name_in_one_pass() {
        let program = authored(vec![
            Op::Resolve {
                subject: Subject::Def(CompactString::new("one")),
                rank: total_rank(),
                partition: None,
                span: span(),
            },
            Op::Resolve {
                subject: Subject::Def(CompactString::new("two")),
                rank: total_rank(),
                partition: None,
                span: span(),
            },
        ]);
        let errors = program
            .bind(&names(&["a"]), &GroupIndex::empty())
            .expect_err("both are unresolved");
        assert_eq!(errors.len(), 2, "one compile reports every unresolved name");
    }

    #[test]
    fn an_operand_group_expands_to_its_members() {
        let index = GroupIndex::from_definition_groups(&groups(&[Some("g"), None, Some("g")]));
        let g = index.id("g").expect("declared");
        assert_eq!(
            index.expand_operand(BoundOperand::Group(g)),
            vec![DefId(0), DefId(2)],
            "expansion is what the cumulative detach analysis reasons over"
        );
    }

    #[test]
    fn a_subject_selects_exactly_what_it_names() {
        let index = GroupIndex::from_definition_groups(&groups(&[Some("g"), None]));
        let g = index.id("g").expect("declared");
        assert!(index.selects(BoundSubject::All, DefId(1)));
        assert!(index.selects(BoundSubject::Group(g), DefId(0)));
        assert!(
            !index.selects(BoundSubject::Group(g), DefId(1)),
            "an ungrouped definition is not in any group"
        );
        assert!(index.selects(BoundSubject::Def(DefId(1)), DefId(1)));
        assert!(!index.selects(BoundSubject::Def(DefId(1)), DefId(0)));
    }

    #[test]
    fn one_statement_reports_its_unresolved_subject_and_operand_together() {
        let program = authored(vec![Op::Associate {
            effect: Effect::Exclude,
            subject: Subject::Def(CompactString::new("no_subject")),
            operand: Operand::Def(CompactString::new("no_operand")),
            relation: Relation::After,
            evidence: Evidence::Raw,
            span: span(),
        }]);
        let errors = program
            .bind(&names(&["a"]), &GroupIndex::empty())
            .expect_err("both names are unresolved");
        let reported: Vec<&str> = errors.iter().map(|error| error.name.as_str()).collect();
        assert!(reported.contains(&"no_subject"), "{reported:?}");
        assert!(reported.contains(&"no_operand"), "{reported:?}");
    }

    #[test]
    fn three_subject_spellings_can_select_the_same_definition() {
        let index = GroupIndex::from_definition_groups(&groups(&[Some("g"), None]));
        let g = index.id("g").expect("declared");
        let eligible = [DefId(0), DefId(1)];

        assert!(
            index
                .expand_subject(BoundSubject::All, &eligible)
                .contains(&DefId(0))
        );
        assert!(
            index
                .expand_subject(BoundSubject::Group(g), &eligible)
                .contains(&DefId(0))
        );
        assert!(
            index
                .expand_subject(BoundSubject::Def(DefId(0)), &eligible)
                .contains(&DefId(0))
        );
    }

    #[test]
    fn all_excludes_a_fragment_that_a_group_operand_still_reaches() {
        let index = GroupIndex::from_definition_groups(&groups(&[Some("g"), Some("g")]));
        let g = index.id("g").expect("declared");
        let eligible = [DefId(0)];

        assert_eq!(
            index.expand_subject(BoundSubject::All, &eligible),
            vec![DefId(0)],
            "`all` ranges over subject records, and a fragment has none"
        );
        assert_eq!(
            index.expand_subject(BoundSubject::Group(g), &eligible),
            vec![DefId(0)],
            "a group used as a subject is filtered to the subject domain too"
        );
        assert_eq!(
            index.expand_operand(BoundOperand::Group(g)),
            vec![DefId(0), DefId(1)],
            "the same group used as an operand still reaches the fragment"
        );
    }

    #[test]
    fn a_span_distinguishes_two_sources_at_the_same_offset() {
        let first = PolicySpan(SourceSpan::new(SourceId::new(0), 0..4).expect("valid"));
        let second = PolicySpan(SourceSpan::new(SourceId::new(1), 0..4).expect("valid"));
        assert_ne!(first, second);
    }
}
