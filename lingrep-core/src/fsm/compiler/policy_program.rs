//! Lowers `policy` blocks from Tree-sitter CST into authored [`Program`] values
//! and runs static checks over the bound policy program.
//!
//! Argument domains are validated during lowering while CST node kinds still
//! distinguish bare identifiers (`policy_enum`) from quoted strings
//! (`metadata_string`).

use std::collections::BTreeMap;
use std::sync::Arc;

use compact_str::CompactString;
use tree_sitter::Node;

use super::PatternSource;
use super::diagnostic::{Diagnostic, DiagnosticCode, DiagnosticSeverity};
use super::lower::diagnostic_at;
use super::model::{DefinitionVisibility, ParsedDefinition, SourceId, SourceRegistry, SourceSpan};
use super::policy::quoted_list;
use super::width::Width;
use crate::fsm::policy::{Terminal, levenshtein_at_most_one};
use crate::fsm::policy_program::{
    BoundOp, BoundProgram, BoundSubject, Criterion, DefId, DefinitionDomain, Effect, Evidence,
    GroupIndex, MetadataOrder, Op, Operand, PolicySpan, Program, Relation, StatementLabel, Subject,
};

const RESOLVE_KEYS: &[&str] = &["rank", "partition"];
const ASSOCIATE_KEYS: &[&str] = &["with", "relation", "evidence"];
const REQUIRE_KEYS: &[&str] = &["with", "relation", "evidence", "until"];
const ADMIT_KEYS: &[&str] = &["terminal"];

pub(super) const RELATIONS: &[(&str, Relation)] = &[
    ("at_start", Relation::AtStart),
    ("at_end", Relation::AtEnd),
    ("after", Relation::After),
    ("before", Relation::Before),
    ("within", Relation::Within),
    ("in_sentence", Relation::InSentence),
];

pub(super) const EVIDENCES: &[(&str, Evidence)] =
    &[("raw", Evidence::Raw), ("current", Evidence::Current)];

pub(super) const CRITERIA: &[(&str, Criterion)] = &[
    ("longest", Criterion::Longest),
    ("shortest", Criterion::Shortest),
    ("priority_order", Criterion::PriorityOrder),
    ("start", Criterion::Start),
    ("end", Criterion::End),
    ("pattern", Criterion::Pattern),
];

/// Lowers one `policy_block` node into an authored [`Program`], collecting
/// diagnostics across statements and arguments.
///
/// Unknown argument keys short-circuit further argument checks for that
/// statement; see [`PolicyLowerer::check_argument_keys`].
pub(super) fn lower_policy_block(
    block: Node<'_>,
    source: &PatternSource<'_>,
    source_label: &Arc<str>,
    source_id: SourceId,
) -> Result<Program, Vec<Diagnostic>> {
    let lowerer = PolicyLowerer {
        source,
        source_label,
        source_id,
    };
    lowerer.lower_block(block)
}

/// Runs catalog-level static checks over a bound policy program, collecting
/// both errors (unexecutable statements) and warnings (statements selecting
/// no publishable definition).
pub(super) fn check_policy_program(
    program: &BoundProgram,
    definitions: &[ParsedDefinition],
    groups: &GroupIndex,
    domain: &DefinitionDomain,
    sources: &SourceRegistry,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let fragment_name = |definition: DefId| {
        definitions
            .get(definition.index())
            .filter(|held| held.visibility() == Some(DefinitionVisibility::Fragment))
            .map(|held| &held.name)
    };
    let diagnostic = |span: PolicySpan, message: String| {
        super::policy::diagnostic_at(
            sources,
            span.0,
            DiagnosticCode::InvalidPolicyValue,
            message,
            DiagnosticSeverity::Error,
        )
    };
    let warning = |span: PolicySpan, message: String| {
        super::policy::diagnostic_at(
            sources,
            span.0,
            DiagnosticCode::IneffectivePolicy,
            message,
            DiagnosticSeverity::Warning,
        )
    };

    // Warn on any statement whose expanded subject set contains no publishable definition.
    for op in &program.ops {
        let subject = op.subject();
        if !groups
            .expand_subject(subject, domain.eligible_for(subject))
            .is_empty()
        {
            continue;
        }
        let cause = match subject {
            BoundSubject::All => "this catalog declares no publishable definition, so `all` selects nothing"
                .to_owned(),
            BoundSubject::Patterns => "this catalog declares no publishable ordinary pattern, so `patterns` selects nothing".to_owned(),
            BoundSubject::Def(id) => format!(
                "`{}` never emits a record, so no record can carry its name",
                domain.name(id)
            ),
            BoundSubject::Group(group) => format!(
                "no member of `%{}` emits a record: a group holding only fragments and                  synthesized evidence emitters selects nothing",
                groups.name(group)
            ),
        };
        diagnostics.push(warning(
            op.span(),
            format!(
                "this statement can never affect a record — {cause}; name a pattern, or delete                  the statement"
            ),
        ));
    }

    for op in &program.ops {
        let BoundOp::Associate {
            effect,
            operand,
            relation,
            evidence,
            span,
            ..
        } = op
        else {
            continue;
        };

        // Fragments never appear in the survivor set; `evidence: raw` reads their synthesized emitters.
        if *evidence == Evidence::Current {
            for definition in groups.expand_operand(*operand) {
                if let Some(name) = fragment_name(definition) {
                    diagnostics.push(diagnostic(
                        *span,
                        format!(
                            "this operand reaches the fragment `{name}`, and `evidence: current` \
                             draws from the surviving record set; a fragment never emits, so it \
                             has no survivor to be found there — declare `evidence: raw`, which \
                             is what its synthesized evidence emitter contributes to"
                        ),
                    ));
                }
            }
        }

        if *effect == Effect::Detach && !matches!(relation, Relation::AtStart | Relation::AtEnd) {
            let spelling = RELATIONS
                .iter()
                .find(|(_, held)| held == relation)
                .map_or("that relation", |(spelling, _)| spelling);
            diagnostics.push(diagnostic(
                *span,
                format!(
                    "`detach` removes a region at an edge of the published span, and \
                     `{spelling}` names no such region; `detach` takes `at_start` or `at_end`"
                ),
            ));
        }
    }

    for op in &program.ops {
        let BoundOp::Admit {
            terminal: Terminal::Within(within),
            span,
            ..
        } = op
        else {
            continue;
        };
        if *within > IMPLAUSIBLE_TERMINAL_WINDOW {
            diagnostics.push(super::policy::diagnostic_at(
                sources,
                span.0,
                DiagnosticCode::ImplausiblePolicyValue,
                format!(
                    "this `admit` accepts a record ending up to {within} tokens before its \
                     anchor, which is nearly every record; a sentence-final window is normally \
                     at most {IMPLAUSIBLE_TERMINAL_WINDOW} tokens"
                ),
                DiagnosticSeverity::Warning,
            ));
        }
    }

    diagnostics
}

/// Warning threshold for `admit` `within:` token windows.
const IMPLAUSIBLE_TERMINAL_WINDOW: u32 = 64;

/// Returns `true` when `rank` ends with `[Start, End, Pattern]`.
///
/// That tail is total because `matcher/emit.rs` deduplicates raw matches by
/// `MatchKey(pattern, start, end)`.
fn rank_is_total(rank: &[Criterion]) -> bool {
    rank.len() >= TOTAL_TAIL.len() && rank[rank.len() - TOTAL_TAIL.len()..] == TOTAL_TAIL
}

const TOTAL_TAIL: [Criterion; 3] = [Criterion::Start, Criterion::End, Criterion::Pattern];

fn spelling_of<T: PartialEq>(value: &T, domain: &[(&'static str, T)]) -> &'static str {
    domain
        .iter()
        .find(|(_, held)| held == value)
        .map_or("that criterion", |(spelling, _)| *spelling)
}

fn quoted_list_of<T>(domain: &[(&str, T)]) -> String {
    let spellings: Vec<&str> = domain.iter().map(|(spelling, _)| *spelling).collect();
    quoted_list(&spellings)
}

struct PolicyLowerer<'a, 'src> {
    source: &'a PatternSource<'src>,
    source_label: &'a Arc<str>,
    source_id: SourceId,
}

/// Unparsed `policy_argument`; keeps the CST value node so lowering can inspect node kinds.
struct Argument<'tree> {
    key: CompactString,
    key_node: Node<'tree>,
    value: Node<'tree>,
}

impl<'src> PolicyLowerer<'_, 'src> {
    fn lower_block(&self, block: Node<'_>) -> Result<Program, Vec<Diagnostic>> {
        let mut ops = Vec::new();
        let mut labels = Vec::new();
        let mut diagnostics = Vec::new();
        let mut cursor = block.walk();
        for child in block.named_children(&mut cursor) {
            match child.kind() {
                "comment" => {}
                "policy_statement" => match self.lower_statement(child) {
                    Ok(op) => {
                        ops.push(op);
                        labels.push(self.label_for(child));
                    }
                    Err(reported) => diagnostics.extend(reported),
                },
                other => diagnostics.push(self.error(
                    child,
                    DiagnosticCode::UnknownNode,
                    format!("unknown named node `{other}` in a `policy` block"),
                )),
            }
        }

        if diagnostics.is_empty() {
            Ok(Program { ops, labels })
        } else {
            Err(diagnostics)
        }
    }

    fn label_for(&self, node: Node<'_>) -> StatementLabel {
        let text = node
            .utf8_text(self.source.text.as_bytes())
            .unwrap_or_default();
        let line = u32::try_from(node.start_position().row.saturating_add(1)).unwrap_or(u32::MAX);
        let column =
            u32::try_from(node.start_position().column.saturating_add(1)).unwrap_or(u32::MAX);
        StatementLabel::new(text, line).with_source(Arc::clone(self.source_label), column)
    }

    fn lower_statement(&self, node: Node<'_>) -> Result<Op, Vec<Diagnostic>> {
        let span = self.span_of(node)?;
        let verb_node = self.field(node, "verb")?;
        let verb = self.text(verb_node)?;
        let subject = self.lower_subject(self.field(node, "subject")?)?;
        let mut arguments = self.collect_arguments(node)?;

        // Check argument keys first so a misspelled key does not cascade into missing-key errors.
        let table = match verb {
            "resolve" => RESOLVE_KEYS,
            "require" => REQUIRE_KEYS,
            "exclude" | "detach" => ASSOCIATE_KEYS,
            "admit" => ADMIT_KEYS,
            other => {
                return Err(vec![self.error(
                    verb_node,
                    DiagnosticCode::UnknownNode,
                    format!("unknown policy verb `{other}`"),
                )]);
            }
        };
        self.check_argument_keys(&arguments, verb, table)?;

        let mut reported = Vec::new();
        let op = match verb {
            "resolve" => {
                let partition = match take_optional(&mut arguments, "partition") {
                    Some(argument) => self
                        .partition_key(argument.value)
                        .map_err(|errors| reported.extend(errors))
                        .ok(),
                    None => None,
                };
                let rank = self
                    .take_required(&mut arguments, "rank", node)
                    .and_then(|rank| self.lower_rank(rank.value))
                    .map_err(|errors| reported.extend(errors))
                    .ok();
                match rank {
                    Some(rank) if reported.is_empty() => Some(Op::Resolve {
                        subject,
                        rank,
                        partition,
                        span,
                    }),
                    _ => None,
                }
            }
            "exclude" | "require" | "detach" => {
                let effect = match verb {
                    "exclude" => Effect::Exclude,
                    "require" => Effect::Require,
                    _ => Effect::Detach,
                };
                let operand = self
                    .take_required(&mut arguments, "with", node)
                    .and_then(|with| self.lower_operand(with.value))
                    .map_err(|errors| reported.extend(errors))
                    .ok();
                let relation = self
                    .take_required(&mut arguments, "relation", node)
                    .and_then(|held| self.lower_enum(held.value, "relation", RELATIONS))
                    .map_err(|errors| reported.extend(errors))
                    .ok();
                let evidence = self
                    .take_required(&mut arguments, "evidence", node)
                    .and_then(|held| self.lower_enum(held.value, "evidence", EVIDENCES))
                    .map_err(|errors| reported.extend(errors))
                    .ok();
                let mut effect = effect;
                if let Some(argument) = take_optional(&mut arguments, "until") {
                    match self.lower_enum(argument.value, "until", &[("stable", ())]) {
                        Ok(())
                            if relation == Some(Relation::Before)
                                && evidence == Some(Evidence::Current) =>
                        {
                            effect = Effect::RequireStable;
                        }
                        Ok(()) if relation.is_some() && evidence.is_some() => reported
                            .push(self.error(
                            argument.value,
                            DiagnosticCode::InvalidPolicyValue,
                            "`until: stable` requires `relation: before` and `evidence: current`",
                        )),
                        Ok(()) => {}
                        Err(errors) => reported.extend(errors),
                    }
                }
                match (operand, relation, evidence) {
                    (Some(operand), Some(relation), Some(evidence)) if reported.is_empty() => {
                        Some(Op::Associate {
                            effect,
                            subject,
                            operand,
                            relation,
                            evidence,
                            span,
                        })
                    }
                    _ => None,
                }
            }
            "admit" => self
                .take_required(&mut arguments, "terminal", node)
                .and_then(|terminal| self.lower_terminal(terminal.value))
                .map(|(distance, anchor)| Op::Admit {
                    subject,
                    terminal: distance,
                    anchor,
                    span,
                })
                .map_err(|errors| reported.extend(errors))
                .ok(),
            other => {
                return Err(vec![self.error(
                    verb_node,
                    DiagnosticCode::UnknownNode,
                    format!("unknown policy verb `{other}`"),
                )]);
            }
        };

        let Some(op) = op else {
            debug_assert!(
                !reported.is_empty(),
                "a statement that fails to lower must record at least one diagnostic"
            );
            return Err(reported);
        };
        debug_assert!(
            arguments.is_empty(),
            "every key admitted by the verb's table is consumed by its arm"
        );
        debug_assert!(reported.is_empty(), "a lowered statement reports nothing");
        Ok(op)
    }

    /// Rejects argument keys outside `table`, suggesting single-edit matches.
    fn check_argument_keys(
        &self,
        arguments: &[Argument<'_>],
        verb: &str,
        table: &[&str],
    ) -> Result<(), Vec<Diagnostic>> {
        let mut diagnostics = Vec::new();
        for argument in arguments {
            if table.contains(&argument.key.as_str()) {
                continue;
            }
            if argument.key == "partition" {
                diagnostics.push(self.error(
                    argument.key_node,
                    DiagnosticCode::PartitionOnNonResolve,
                    format!(
                        "`partition:` subdivides a resolve contest into per-class contests, and \
                         `{verb}` holds no contest; only `resolve` takes it"
                    ),
                ));
                continue;
            }
            let suggestion = table
                .iter()
                .find(|candidate| levenshtein_at_most_one(&argument.key, candidate))
                .map_or_else(
                    || format!("its arguments are {}", quoted_list(table)),
                    |candidate| format!("did you mean `{candidate}:`?"),
                );
            diagnostics.push(self.error(
                argument.key_node,
                DiagnosticCode::Syntax,
                format!("`{verb}` has no argument `{}`; {suggestion}", argument.key),
            ));
        }

        if diagnostics.is_empty() {
            Ok(())
        } else {
            Err(diagnostics)
        }
    }

    fn lower_subject(&self, node: Node<'_>) -> Result<Subject, Vec<Diagnostic>> {
        let Some(reference) = node.named_child(0) else {
            return Ok(if self.text(node)?.trim() == "patterns" {
                Subject::Patterns
            } else {
                Subject::All
            });
        };
        match reference.kind() {
            "pattern_reference" => Ok(Subject::Def(self.reference_name(reference)?)),
            "group_ref" => Ok(Subject::Group(self.reference_name(reference)?)),
            other => Err(vec![self.error(
                reference,
                DiagnosticCode::UnknownNode,
                format!("unknown subject node `{other}`"),
            )]),
        }
    }

    fn lower_operand(&self, node: Node<'_>) -> Result<Operand, Vec<Diagnostic>> {
        match node.kind() {
            "pattern_reference" => Ok(Operand::Def(self.reference_name(node)?)),
            "group_ref" => Ok(Operand::Group(self.reference_name(node)?)),
            _ => Err(vec![self.error(
                node,
                DiagnosticCode::Syntax,
                "`with:` takes a definition (`@name`) or a group (`%name`)",
            )]),
        }
    }

    /// The identifier a `@name` or `%name` reference carries.
    fn reference_name(&self, node: Node<'_>) -> Result<CompactString, Vec<Diagnostic>> {
        let identifier = node.child_by_field_name("name").ok_or_else(|| {
            vec![self.error(node, DiagnosticCode::Syntax, "reference has no name")]
        })?;
        Ok(CompactString::from(self.text(identifier)?))
    }

    fn lower_rank(&self, node: Node<'_>) -> Result<Vec<Criterion>, Vec<Diagnostic>> {
        if node.kind() != "policy_list" {
            return Err(vec![self.error(
                node,
                DiagnosticCode::Syntax,
                "`rank:` takes a list of criteria",
            )]);
        }
        let mut criteria = Vec::new();
        let mut diagnostics = Vec::new();
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "comment" {
                continue;
            }
            let criterion = if child.kind() == "policy_map" {
                self.lower_metadata_order(child)
                    .map(Criterion::MetadataOrder)
            } else {
                self.lower_enum(child, "rank", CRITERIA)
            };
            match criterion {
                Ok(criterion) => criteria.push(criterion),
                Err(reported) => diagnostics.extend(reported),
            }
        }
        if !diagnostics.is_empty() {
            return Err(diagnostics);
        }
        self.check_rank(&criteria, node)?;
        Ok(criteria)
    }

    fn lower_metadata_order(&self, node: Node<'_>) -> Result<MetadataOrder, Vec<Diagnostic>> {
        let mut cursor = node.walk();
        let mut entries = node
            .named_children(&mut cursor)
            .filter(|child| child.kind() != "comment");
        let Some(entry) = entries.next().filter(|_| entries.next().is_none()) else {
            return Err(vec![self.error(
                node,
                DiagnosticCode::InvalidPolicyValue,
                "a metadata rank takes one key and an ordered list of values",
            )]);
        };
        let key = self.text(self.field(entry, "key")?)?.into();
        let list = self.field(entry, "value")?;
        let mut cursor = list.walk();
        let mut values = std::collections::BTreeMap::new();
        if list.kind() == "policy_list" {
            for value in list
                .named_children(&mut cursor)
                .filter(|child| child.kind() != "comment")
            {
                let label = serde_json::from_str::<String>(self.text(value)?).map_err(|_| {
                    vec![self.error(
                        value,
                        DiagnosticCode::InvalidPolicyValue,
                        "metadata rank values must be quoted strings",
                    )]
                })?;
                let position = values.len();
                if values.insert(label.into(), position).is_some() {
                    return Err(vec![self.error(
                        value,
                        DiagnosticCode::InvalidPolicyValue,
                        "duplicate metadata rank value",
                    )]);
                }
            }
        }
        if values.is_empty() {
            return Err(vec![self.error(
                list,
                DiagnosticCode::InvalidPolicyValue,
                "a metadata rank requires a nonempty list of quoted strings",
            )]);
        }
        Ok(MetadataOrder {
            key,
            values,
            ranks: Vec::new(),
        })
    }

    fn check_rank(&self, rank: &[Criterion], node: Node<'_>) -> Result<(), Vec<Diagnostic>> {
        let mut diagnostics = Vec::new();

        for (index, criterion) in rank.iter().enumerate() {
            let duplicate = rank[..index]
                .iter()
                .any(|previous| match (previous, criterion) {
                    (Criterion::MetadataOrder(left), Criterion::MetadataOrder(right)) => {
                        left.key == right.key
                    }
                    _ => previous == criterion,
                });
            if duplicate {
                let name = match criterion {
                    Criterion::MetadataOrder(order) => order.key.as_str(),
                    _ => spelling_of(criterion, CRITERIA),
                };
                diagnostics.push(self.error(
                    node,
                    DiagnosticCode::Syntax,
                    format!("duplicate ranking criterion `{name}`. Include each criterion once in `rank:`"),
                ));
            }
        }

        if rank.contains(&Criterion::Longest) && rank.contains(&Criterion::Shortest) {
            diagnostics.push(self.error(
                node,
                DiagnosticCode::Syntax,
                "both `longest` and `shortest` in `rank:`. Select one order for spans of different widths",
            ));
        }

        if !rank_is_total(rank) {
            if rank
                .windows(TOTAL_TAIL.len())
                .any(|window| window == TOTAL_TAIL)
            {
                diagnostics.push(self.error(
                    node,
                    DiagnosticCode::Syntax,
                    "criteria after `pattern` are unreachable. End `rank:` with those three criteria",
                ));
            } else {
                diagnostics.push(self.error(
                    node,
                    DiagnosticCode::Syntax,
                    "a `rank:` must be total — it must order every pair of distinct records, or \
                     a resolve contest has no determinate winner; end it with \
                     `start, end, pattern`, which the language will not append for you",
                ));
            }
        }

        if diagnostics.is_empty() {
            Ok(())
        } else {
            Err(diagnostics)
        }
    }

    fn lower_terminal(&self, node: Node<'_>) -> Result<(Terminal, CompactString), Vec<Diagnostic>> {
        if node.kind() != "policy_map" {
            return Err(vec![self.error(
                node,
                DiagnosticCode::Syntax,
                "`terminal:` takes a mapping naming a distance and an anchor, as in \
                 `{exact: true, anchor: propositional_end}`",
            )]);
        }

        let mut exact = None;
        let mut within = None;
        let mut anchor = None;
        let mut diagnostics = Vec::new();
        let mut cursor = node.walk();
        for entry in node.named_children(&mut cursor) {
            if entry.kind() == "comment" {
                continue;
            }
            let key_node = match self.field(entry, "key") {
                Ok(found) => found,
                Err(reported) => {
                    diagnostics.extend(reported);
                    continue;
                }
            };
            let value = match self.field(entry, "value") {
                Ok(found) => found,
                Err(reported) => {
                    diagnostics.extend(reported);
                    continue;
                }
            };
            let key = match self.text(key_node) {
                Ok(found) => found,
                Err(reported) => {
                    diagnostics.extend(reported);
                    continue;
                }
            };
            match key {
                "exact" => match self.boolean(value) {
                    Ok(flag) => exact = Some((flag, value)),
                    Err(reported) => diagnostics.extend(reported),
                },
                "within" => match self.token_count(value) {
                    Ok(count) => within = Some(count),
                    Err(reported) => diagnostics.extend(reported),
                },
                "anchor" => match self.anchor_name(value) {
                    Ok(name) => anchor = Some(name),
                    Err(reported) => diagnostics.extend(reported),
                },
                other => diagnostics.push(self.error(
                    key_node,
                    DiagnosticCode::Syntax,
                    format!(
                        "a `terminal:` mapping has no field `{other}`; its fields are `exact`, \
                         `within` and `anchor`"
                    ),
                )),
            }
        }

        if !diagnostics.is_empty() {
            return Err(diagnostics);
        }

        let distance = match (exact, within) {
            (Some((true, _)), None) => Terminal::Exact,
            (None, Some(count)) => Terminal::Within(count),
            (Some((false, node)), _) => {
                return Err(vec![self.error(
                    node,
                    DiagnosticCode::InvalidPolicyValue,
                    "`exact: false` switches nothing off; delete the whole `admit` statement",
                )]);
            }
            (Some(_), Some(_)) => {
                return Err(vec![self.error(
                    node,
                    DiagnosticCode::Syntax,
                    "a `terminal:` mapping declares `exact` or `within`, not both",
                )]);
            }
            (None, None) => {
                return Err(vec![self.error(
                    node,
                    DiagnosticCode::Syntax,
                    "a `terminal:` mapping declares a distance: `exact: true` or `within: <n>`",
                )]);
            }
        };

        let anchor = anchor.ok_or_else(|| {
            vec![self.error(
                node,
                DiagnosticCode::Syntax,
                "a `terminal:` mapping names the anchor it measures against, as in \
                 `anchor: propositional_end`",
            )]
        })?;

        Ok((distance, anchor))
    }

    /// Resolves a bare identifier against a closed compiler-owned domain.
    fn lower_enum<T: Clone>(
        &self,
        node: Node<'_>,
        key: &str,
        domain: &[(&str, T)],
    ) -> Result<T, Vec<Diagnostic>> {
        if node.kind() != "policy_enum" {
            return Err(vec![self.quoting_error(node, key, domain)]);
        }
        let text = self.text(node)?;
        domain
            .iter()
            .find(|(spelling, _)| *spelling == text)
            .map(|(_, value)| value.clone())
            .ok_or_else(|| {
                let suggestion = domain
                    .iter()
                    .find(|(spelling, _)| levenshtein_at_most_one(text, spelling))
                    .map_or_else(
                        || format!("its values are {}", quoted_list_of(domain)),
                        |(spelling, _)| format!("did you mean `{spelling}`?"),
                    );
                vec![self.error(
                    node,
                    DiagnosticCode::Syntax,
                    format!("`{key}:` has no value `{text}`; {suggestion}"),
                )]
            })
    }

    fn quoting_error<T>(&self, node: Node<'_>, key: &str, domain: &[(&str, T)]) -> Diagnostic {
        if node.kind() == "metadata_string"
            && let Ok(text) = self.text(node)
            && let Ok(decoded) = serde_json::from_str::<String>(text)
            && domain.iter().any(|(spelling, _)| *spelling == decoded)
        {
            return self.error(
                node,
                DiagnosticCode::Syntax,
                format!("`{key}:` takes the bare spelling; write `{key}: {decoded}`"),
            );
        }
        self.error(
            node,
            DiagnosticCode::Syntax,
            format!(
                "`{key}:` takes one of its bare spellings, not {}; they are {}",
                self.shape(node),
                quoted_list_of(domain)
            ),
        )
    }

    fn partition_key(&self, node: Node<'_>) -> Result<CompactString, Vec<Diagnostic>> {
        if node.kind() != "policy_enum" {
            return Err(vec![self.error(
                node,
                DiagnosticCode::Syntax,
                format!(
                    "`partition:` names a metadata key without quoting it, not {}",
                    self.shape(node)
                ),
            )]);
        }
        Ok(CompactString::from(self.text(node)?))
    }

    fn anchor_name(&self, node: Node<'_>) -> Result<CompactString, Vec<Diagnostic>> {
        if node.kind() != "policy_enum" {
            return Err(vec![self.error(
                node,
                DiagnosticCode::Syntax,
                format!(
                    "`anchor:` names a declared anchor without quoting it, not {}",
                    self.shape(node)
                ),
            )]);
        }
        Ok(CompactString::from(self.text(node)?))
    }

    fn boolean(&self, node: Node<'_>) -> Result<bool, Vec<Diagnostic>> {
        if node.kind() != "metadata_boolean" {
            return Err(vec![self.error(
                node,
                DiagnosticCode::Syntax,
                format!("expected `true` or `false`, not {}", self.shape(node)),
            )]);
        }
        Ok(self.text(node)? == "true")
    }

    fn token_count(&self, node: Node<'_>) -> Result<u32, Vec<Diagnostic>> {
        if node.kind() != "metadata_number" {
            return Err(vec![self.error(
                node,
                DiagnosticCode::Syntax,
                format!("expected a token count, not {}", self.shape(node)),
            )]);
        }
        self.text(node)?.parse::<u32>().map_err(|_| {
            vec![self.error(
                node,
                DiagnosticCode::Syntax,
                format!("expected a token count in 0..={}", u32::MAX),
            )]
        })
    }

    fn shape(&self, node: Node<'_>) -> &'static str {
        match node.kind() {
            "metadata_string" => "a quoted string",
            "metadata_number" => "a number",
            "metadata_boolean" => "a boolean",
            "policy_list" => "a list",
            "policy_map" => "a mapping",
            "pattern_reference" => "a definition reference",
            "group_ref" => "a group reference",
            "policy_enum" => "a bare identifier",
            _ => "that",
        }
    }

    fn collect_arguments<'tree>(
        &self,
        statement: Node<'tree>,
    ) -> Result<Vec<Argument<'tree>>, Vec<Diagnostic>> {
        let mut arguments: Vec<Argument<'tree>> = Vec::new();
        let mut diagnostics = Vec::new();
        let mut cursor = statement.walk();
        for node in statement.children_by_field_name("argument", &mut cursor) {
            let key_node = match self.field(node, "key") {
                Ok(found) => found,
                Err(reported) => {
                    diagnostics.extend(reported);
                    continue;
                }
            };
            let value = match self.field(node, "value") {
                Ok(found) => found,
                Err(reported) => {
                    diagnostics.extend(reported);
                    continue;
                }
            };
            let key = match self.text(key_node) {
                Ok(found) => CompactString::from(found),
                Err(reported) => {
                    diagnostics.extend(reported);
                    continue;
                }
            };
            if arguments.iter().any(|held| held.key == key) {
                diagnostics.push(self.error(
                    key_node,
                    DiagnosticCode::Syntax,
                    format!("duplicate argument `{key}`"),
                ));
                continue;
            }
            arguments.push(Argument {
                key,
                key_node,
                value,
            });
        }

        if diagnostics.is_empty() {
            Ok(arguments)
        } else {
            Err(diagnostics)
        }
    }

    fn take_required<'tree>(
        &self,
        arguments: &mut Vec<Argument<'tree>>,
        key: &str,
        statement: Node<'_>,
    ) -> Result<Argument<'tree>, Vec<Diagnostic>> {
        arguments
            .iter()
            .position(|held| held.key == key)
            .map(|index| arguments.remove(index))
            .ok_or_else(|| {
                vec![self.error(
                    statement,
                    DiagnosticCode::Syntax,
                    format!("this statement declares no `{key}:`"),
                )]
            })
    }

    fn field<'tree>(&self, node: Node<'tree>, name: &str) -> Result<Node<'tree>, Vec<Diagnostic>> {
        node.child_by_field_name(name).ok_or_else(|| {
            vec![self.error(
                node,
                DiagnosticCode::Syntax,
                format!("a `{}` node has no `{name}`", node.kind()),
            )]
        })
    }

    fn text(&self, node: Node<'_>) -> Result<&'src str, Vec<Diagnostic>> {
        node.utf8_text(self.source.text.as_bytes()).map_err(|_| {
            vec![self.error(
                node,
                DiagnosticCode::Syntax,
                "policy syntax is not valid UTF-8",
            )]
        })
    }

    fn span_of(&self, node: Node<'_>) -> Result<PolicySpan, Vec<Diagnostic>> {
        SourceSpan::new(self.source_id, node.byte_range())
            .map(PolicySpan)
            .map_err(|_| {
                vec![self.error(
                    node,
                    DiagnosticCode::LimitExceeded,
                    "source span exceeds the supported offset range",
                )]
            })
    }

    fn error(
        &self,
        node: Node<'_>,
        code: DiagnosticCode,
        message: impl Into<String>,
    ) -> Diagnostic {
        diagnostic_at(
            self.source,
            Arc::clone(self.source_label),
            node,
            code,
            message,
        )
    }
}

fn take_optional<'tree>(
    arguments: &mut Vec<Argument<'tree>>,
    key: &str,
) -> Option<Argument<'tree>> {
    arguments
        .iter()
        .position(|held| held.key == key)
        .map(|index| arguments.remove(index))
}

pub(super) fn check_detach_non_emptiness(
    program: &BoundProgram,
    groups: &GroupIndex,
    domain: &DefinitionDomain,
    widths: &[Width],
    sources: &SourceRegistry,
    names: &dyn Fn(DefId) -> CompactString,
) -> Vec<Diagnostic> {
    /// The widest region either edge can lose, and where it was declared.
    #[derive(Default)]
    struct Edge {
        widest: Option<usize>,
        unbounded: bool,
        span: Option<PolicySpan>,
    }

    let mut edges: BTreeMap<DefId, (Edge, Edge)> = BTreeMap::new();
    for op in &program.ops {
        let BoundOp::Associate {
            effect: Effect::Detach,
            subject,
            operand,
            relation,
            span,
            ..
        } = op
        else {
            continue;
        };
        let at_start = match relation {
            Relation::AtStart => true,
            Relation::AtEnd => false,
            Relation::After | Relation::Before | Relation::Within | Relation::InSentence => {
                continue;
            }
        };

        // The widest member, because a `%group` operand removes one region per
        // edge and this must bound whichever member fires.
        let mut widest = Some(0usize);
        for member in groups.expand_operand(*operand) {
            match widths.get(member.index()).and_then(|width| width.max) {
                Some(max) => widest = widest.map(|held| held.max(max)),
                None => widest = None,
            }
        }

        for definition in groups.expand_subject(*subject, domain.eligible_for(*subject)) {
            let entry = edges.entry(definition).or_default();
            let edge = if at_start { &mut entry.0 } else { &mut entry.1 };
            match widest {
                Some(max) => edge.widest = Some(edge.widest.unwrap_or(0).max(max)),
                None => edge.unbounded = true,
            }
            edge.span = Some(*span);
        }
    }

    let mut diagnostics = Vec::new();
    for (definition, (start, end)) in &edges {
        // Both edges, or there is nothing to prove: a lone edge cannot empty a
        // record whatever its operand's width. Reported at the `at_end`
        // statement, which is the later of the two to be admitted.
        let (Some(_), Some(span)) = (start.span, end.span) else {
            continue;
        };
        let subject_min = widths.get(definition.index()).map_or(0, |width| width.min);
        let unbounded = start.unbounded || end.unbounded;
        let removed = start.widest.unwrap_or(0) + end.widest.unwrap_or(0);
        if !unbounded && removed < subject_min {
            continue;
        }

        let bound = if unbounded {
            "an operand of unbounded width".to_string()
        } else {
            format!("operands of up to {removed} tokens together")
        };
        diagnostics.push(super::policy::diagnostic_at(
            sources,
            span.0,
            DiagnosticCode::InvalidPolicyValue,
            format!(
                "`{}` is detached at both edges, and {bound} can meet inside a record of as \
                 few as {subject_min}; that would publish an empty span, which the language \
                 does not define — detach one edge, or narrow an operand",
                names(*definition)
            ),
            DiagnosticSeverity::Error,
        ));
    }
    diagnostics
}
