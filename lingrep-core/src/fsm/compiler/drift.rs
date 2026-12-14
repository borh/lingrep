//! Cross-catalog drift: same-named definitions whose canonical,
//! reference-closed bodies differ across catalogs.
//!
//! Comparison happens on the **bound** IR, the last stage that still retains
//! fragments, visibility, capture names, and un-inlined references.
//! Attribute order and set-member order are not canonical under raw
//! structural equality, so normalization is mandatory; `patterns()` bodies are
//! already reference-closed but drop fragments and erase captures
//! (`compiler/nfa.rs`), which is why this does not compare compiled forms; and
//! `Debug` formatting is build-configuration-dependent with no stability
//! contract, so it is not a drift instrument.
//!
//! # Canonicalization decisions
//!
//! Token predicates have their `AttrValue` lists sorted with the existing
//! `Ord`, and `OneOf`/`NotIn` member lists are sorted — P2(a)/(b). Regexes
//! compare by `as_str()`, the `AttrValueType` manual-`Eq` precedent. Capture
//! *names* participate; hygienic paths do not, because a path encodes
//! reference-occurrence numbering, which is derived rather than authored.
//! Descriptive metadata is excluded. Analytical role assignments, the
//! whole-match classification, and the `within_span` and `span_dependency`
//! annotations of an emitting pattern participate because they change emitted
//! matches.
//!
//! ## Alternation branch order is preserved
//!
//! Branch order is observable output. `named_groups_test.rs`'s
//! `capture_selection_is_source_ordered_greedy_and_last_participating`
//! compiles `((?<left> [text=a]) | (?<right> [text=a]))` — two branches
//! matching the identical token — and pins the reported capture as `left`,
//! the first-listed branch. Swapping the branches therefore swaps the
//! published capture name, so `(a|b)` and `(b|a)` are different bodies and
//! reporting them as drift is correct.
//!
//! Scope that claim honestly: it is proven for branches carrying *captures*.
//! For a capture-free alternation the order is not observable in `Match`
//! output, so this comparator over-reports there. That is the deliberate
//! conservative direction for a notice-only report that the researcher
//! adjudicates: a reported non-difference costs a glance, an
//! unreported real difference costs a silent divergence. Both halves are
//! pinned by tests below — do not "fix" either without re-deriving them.

use super::model::ExprTree as _;
use std::collections::BTreeMap;
use std::sync::Arc;

use compact_str::CompactString;

use super::bind::bind;
use super::limits::CompileLimits;
use super::lower::lower_document;
use super::model::{
    BoundDefinition, BoundDefinitionBody, BoundExpr, BoundProgram, CaptureDeclId,
    CaptureProjection, DefinitionId, DefinitionVisibility, LookDirection, LookPolarity,
    RelationLabels,
};
use super::{CompileError, Diagnostic, DiagnosticCode, PatternSource};
use crate::fsm::{AttrValue, AttrValueType, PositionAssertion};

/// Whether a definition emits matches, reported alongside each carrier.
///
/// Kind is **reported, not compared** — bodies alone decide drift. A name
/// declared as a `fragment` in one catalog and as an emitting pattern in
/// another, with identical bodies, is not drift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriftDefinitionKind {
    Pattern,
    Fragment,
    Lexicon,
}

/// One catalog carrying one body.
///
/// A struct per carrier rather than parallel vectors: the catalog↔kind
/// correspondence is a type-level fact, not an index convention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriftCarrier {
    /// The `PatternSource::named` name.
    pub catalog: String,
    pub kind: DriftDefinitionKind,
}

/// One distinct canonical body and every catalog carrying it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriftBody {
    /// Catalogs carrying this body, in input order.
    pub carriers: Vec<DriftCarrier>,
}

/// One definition name and its distinct reference-closed canonical bodies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriftEntry {
    pub name: String,
    /// One entry per distinct canonical body, in first-seen catalog order.
    pub bodies: Vec<DriftBody>,
}

/// Reference-closed body groups and definitions that drift across catalogs.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CatalogDriftReport {
    /// All definition bodies grouped by name, including unchanged and one-sided definitions.
    pub definitions: Vec<DriftEntry>,
    /// Sorted by name; only names with ≥ 2 distinct bodies appear.
    pub entries: Vec<DriftEntry>,
}

/// Compiles each source through lower+bind and compares canonical,
/// reference-closed bodies of same-named definitions.
///
/// Any source that fails to compile fails the whole call: drift measured over
/// a broken catalog is meaningless. Compilation stops at `bind` — proceeding
/// to materialization would drop fragments and erase captures.
pub fn report_catalog_drift(
    sources: &[PatternSource<'_>],
) -> Result<CatalogDriftReport, CompileError> {
    report_catalog_drift_with_vectors(sources, None)
}

/// [`report_catalog_drift`] with `vectors` resolving the catalogs' `near`
/// tests, so that two tests are the same body when they resolve to the same
/// values.
///
/// # Errors
///
/// Every error of [`report_catalog_drift`], and those
/// [`compile_catalog_with_vectors`](super::compile_catalog_with_vectors) adds.
pub fn report_catalog_drift_with_vectors(
    sources: &[PatternSource<'_>],
    vectors: Option<&dyn super::WordVectors>,
) -> Result<CatalogDriftReport, CompileError> {
    let limits = CompileLimits::default();
    let mut grouped: BTreeMap<
        CompactString,
        Vec<(String, DriftDefinitionKind, CanonicalDefinitionBody)>,
    > = BTreeMap::new();

    for source in sources {
        let mut lowered = lower_document(source, &limits)?;
        super::text_key::check_set_references(&lowered)?;
        super::resolve_near(&mut lowered, vectors);
        let (parameter_visits, parameter_bytes) =
            super::parameters::instantiate(&mut lowered, &limits)?;
        let effective_limits = limits
            .after_generated_payload(parameter_bytes)
            .after_expansion_work(parameter_visits);
        let program = bind(lowered, &effective_limits)?;
        // Reference closure inlines, so a chain of doubling references
        // (`a := @b @b. b := @c @c. …`) is exponential in depth. `bind` does
        // not bound expansion — only `materialize`/`nfa` do, and this stops
        // before both — so without an explicit budget a compared catalog that
        // `check` itself would reject with `LimitExceeded` could hang here.
        // Charge the same budget the compiler charges, so `--compare-with`
        // accepts exactly what compilation accepts.
        let mut canonicalizer = Canonicalizer {
            program: &program,
            budget: effective_limits.max_expansion_work(),
            visits: 0,
            capture_scopes: None,
        };
        for definition in &program.definitions {
            if super::parameters::authored_name(&definition.name) != definition.name {
                continue;
            }
            let (kind, canonical) = canonicalizer.definition(definition, source.name)?;
            grouped.entry(definition.name.clone()).or_default().push((
                source.name.to_owned(),
                kind,
                canonical,
            ));
        }
    }

    let definitions: Vec<DriftEntry> = grouped
        .into_iter()
        .map(|(name, carriers)| {
            let mut bodies: Vec<(CanonicalDefinitionBody, Vec<DriftCarrier>)> = Vec::new();
            for (catalog, kind, canonical) in carriers {
                let carrier = DriftCarrier { catalog, kind };
                match bodies.iter_mut().find(|(body, _)| *body == canonical) {
                    Some((_, carriers)) => carriers.push(carrier),
                    None => bodies.push((canonical, vec![carrier])),
                }
            }
            DriftEntry {
                name: name.into_string(),
                bodies: bodies
                    .into_iter()
                    .map(|(_, carriers)| DriftBody { carriers })
                    .collect(),
            }
        })
        .collect();
    let entries = definitions
        .iter()
        .filter(|entry| entry.bodies.len() >= 2)
        .cloned()
        .collect();
    Ok(CatalogDriftReport {
        definitions,
        entries,
    })
}

const fn kind_of(visibility: DefinitionVisibility) -> DriftDefinitionKind {
    match visibility {
        DefinitionVisibility::Pattern => DriftDefinitionKind::Pattern,
        DefinitionVisibility::Fragment => DriftDefinitionKind::Fragment,
    }
}

/// A normalized mirror of `BoundExpr` with references resolved in place.
///
/// Spans and definition IDs are absent by construction: both are positional
/// facts about one catalog's text, and neither is body identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CanonicalExpr {
    Token(Vec<crate::fsm::SymbolicAttrValue>),
    ValueTest {
        slot: usize,
        predicate: Vec<crate::fsm::SymbolicAttrValue>,
        attribute: crate::token_match::AttributeKey,
    },
    Assertion(CanonicalAssertion),
    Lookaround {
        direction: LookDirection,
        polarity: LookPolarity,
        scope: Option<crate::fsm::LookaroundScope>,
        body: Box<CanonicalExpr>,
    },
    Scoped(CompactString, Option<CompactString>, Box<CanonicalExpr>),
    Sequence(Vec<CanonicalExpr>),
    Alternation(Vec<CanonicalExpr>),
    /// Its own variant, never folded into [`Self::Alternation`]: two catalogs
    /// differing only in `&` where the other wrote `|` mean different things,
    /// and sharing a variant would make them canonicalize equal.
    Intersection(Vec<CanonicalExpr>),
    /// Operand order is not semantic: captures name the nodes, and the
    /// construct explores every surface permutation.
    AnyOrder(Vec<CanonicalExpr>),
    Repeat {
        expr: Box<CanonicalExpr>,
        min: usize,
        max: Option<usize>,
    },
    Capture {
        name: CompactString,
        expr: Box<CanonicalExpr>,
    },
    SameAs {
        name: CompactString,
        projection: CaptureProjection,
    },
}

/// A layer and its operands, governor first. Native `where span(...)` clauses
/// and the `within_span` and `span_dependency` annotations share this form.
type CanonicalAnnotationConstraint = super::model::AnnotationConstraint<
    (
        Option<CompactString>,
        super::model::SpanPosition,
        Option<String>,
        Option<String>,
        Vec<super::model::SpanPropertyTest>,
    ),
    CompactString,
>;

type CanonicalMeasure = (
    super::model::Reducer,
    super::model::MeasureSource<
        CompactString,
        Box<[super::model::TokenPredicate]>,
        super::model::RelationLabel,
    >,
);

fn canonical_measure(m: &super::model::BoundMeasure) -> (CompactString, CanonicalMeasure) {
    use super::model::MeasureSource;
    let mut source = m.source.clone();
    if let MeasureSource::Links {
        labels: RelationLabels::Listed(labels),
        ..
    } = &mut source
    {
        labels.sort_unstable();
    }
    if let MeasureSource::Words(test) | MeasureSource::Links { test, .. } = &mut source {
        *test = canonical_branches(test);
    }
    (m.name.clone(), (m.reducer, source))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CanonicalDefinitionBody {
    Pattern {
        expr: CanonicalExpr,
        /// `where` constraints, sorted: the clause is a conjunction, so two
        /// catalogs spelling the same constraints in different order carry
        /// one meaning and must not drift.
        relations: Box<[CanonicalRelation]>,
        enhanced_relations: Box<[CanonicalEnhancedRelation]>,
        node_constraints: Box<[(CompactString, CompactString, super::model::NodeComparison)]>,
        measures: BTreeMap<CompactString, CanonicalMeasure>,
        paths: Vec<CanonicalAnnotationConstraint>,
        interpretation: Option<CanonicalInterpretation>,
    },
    Lexicon {
        by: Box<[crate::token_match::AttributeKey]>,
        sorted_members: Box<[CompactString]>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CanonicalInterpretation {
    captures: Vec<CanonicalRole>,
    classify_by: Option<CompactString>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CanonicalRole {
    capture: CompactString,
    role: CompactString,
    labels: BTreeMap<CompactString, crate::fsm::AnalyticalValue>,
}

impl From<&super::model::ParsedInterpretation> for CanonicalInterpretation {
    fn from(recipe: &super::model::ParsedInterpretation) -> Self {
        Self {
            captures: recipe
                .captures
                .iter()
                .map(|(capture, role)| CanonicalRole {
                    capture: capture.clone(),
                    role: role.role.clone(),
                    labels: role.labels.clone(),
                })
                .collect(),
            classify_by: recipe.classify_by.as_ref().map(|(role, _)| role.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CanonicalEnhancedEndpoint {
    Reference(CompactString),
    Binding(CompactString, Box<[super::model::TokenPredicate]>),
    BasicHead(CompactString),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CanonicalEnhancedRelation {
    regular: Option<super::model::BoundPath>,
    extent: super::model::RelationExtent<RelationLabels<super::model::RelationLabel>>,
    layer: super::model::DependencyLayer,
    polarity: super::model::RelationPolarity,
    head: CanonicalEnhancedEndpoint,
    labels: RelationLabels<super::model::RelationLabel>,
    edge: Option<CompactString>,
    dependent: CanonicalEnhancedEndpoint,
}

/// One `where` edge in canonical form: operand capture names and the sorted
/// label set.
///
/// Capture *names* rather than identities, because drift stops at `bind`,
/// before capture identities exist — and names are the authored meaning here.
/// Labels are the *resolved* set, so a catalog that inlines `nsubj|csubj`
/// and one that names `@SUBJ` for the same two do not drift against each
/// other, which is the right answer: they mean the same thing.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CanonicalRelation {
    head: CompactString,
    labels: RelationLabels<super::model::RelationLabel>,
    target: CanonicalRelationTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CanonicalRelationTarget {
    Captured(CompactString),
    Anonymous(super::model::RelationPolarity),
    Predicate(
        super::model::DependentRequirement,
        Box<[super::model::TokenPredicate]>,
    ),
    CapturedNegative(CompactString),
}

/// `PositionAssertion` normalized the same way a token predicate is.
///
/// `Lookaround(AssertionOccurrenceId)` is omitted: the id is an occurrence
/// index assigned per catalog, which would make identical lookarounds in
/// separate catalogs drift. Bound lookaround bodies are carried by
/// `BoundExpr::Lookaround`, which is canonicalized structurally.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CanonicalAssertion {
    SentenceStart,
    SentenceEnd,
    PreviousToken(Vec<crate::fsm::SymbolicAttrValue>),
    /// Occurrence-indexed lookaround; the index itself is not body identity.
    LookaroundOccurrence,
}

fn expansion_limit_error(source_name: &str, definition: &str) -> CompileError {
    CompileError::from_diagnostics(vec![Diagnostic::error(
        DiagnosticCode::LimitExceeded,
        source_name,
        0..0,
        format!(
            "{source_name}: reference closure for definition {definition} exceeds the expansion budget"
        ),
        1,
        1,
    )])
}

/// A reference-closed pattern body before catalog-wide result policy.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PatternBody {
    body: CanonicalDefinitionBody,
    pub span_only: bool,
}

impl super::NoMatchExplainer {
    /// Compare emitting patterns independently of their names, retaining capture paths.
    pub fn pattern_bodies(&self) -> Result<BTreeMap<String, PatternBody>, CompileError> {
        let mut canonicalizer = Canonicalizer {
            program: self.program(),
            budget: self.limits.max_expansion_work(),
            visits: 0,
            capture_scopes: Some(0),
        };
        let mut bodies = BTreeMap::new();
        for def in &self.program().definitions {
            if def.visibility() != Some(DefinitionVisibility::Pattern)
                || crate::fsm::policy::is_hidden(&def.name)
            {
                continue;
            }
            let before = canonicalizer.capture_scopes;
            let (_, body) = canonicalizer.definition(def, &self.location(def.span).source)?;
            let span_only = before == canonicalizer.capture_scopes
                && def.measures.is_empty()
                && def.interpretation.is_none()
                && def.relations().is_empty()
                && def.enhanced_relations().is_empty();
            bodies.insert(def.name.to_string(), PatternBody { body, span_only });
        }
        Ok(bodies)
    }
}

/// Carries the expansion budget across one catalog's canonicalization.
struct Canonicalizer<'a> {
    program: &'a BoundProgram,
    budget: usize,
    visits: usize,
    capture_scopes: Option<usize>,
}

impl Canonicalizer<'_> {
    fn definition(
        &mut self,
        definition: &BoundDefinition,
        source_name: &str,
    ) -> Result<(DriftDefinitionKind, CanonicalDefinitionBody), CompileError> {
        Ok(match &definition.body {
            BoundDefinitionBody::Pattern {
                visibility,
                expr,
                relations,
                enhanced_relations,
                node_constraints,
                annotation_constraints,
            } => {
                use super::model::{ParsedAnnotationConstraint, ParsedSpanOperand};
                let operand = |n: &ParsedSpanOperand| {
                    (
                        Some(n.capture.clone()),
                        n.position,
                        n.label.clone(),
                        n.incoming_label.clone(),
                        n.properties.clone(),
                    )
                };
                let mut canonical_paths = annotation_constraints
                    .iter()
                    .map(|constraint| match constraint {
                        ParsedAnnotationConstraint::SpanPath { kind, nodes } => {
                            CanonicalAnnotationConstraint::SpanPath {
                                kind: kind.clone(),
                                nodes: nodes.iter().map(operand).collect(),
                            }
                        }
                        ParsedAnnotationConstraint::Alternate {
                            capture: (name, _),
                            properties,
                        } => CanonicalAnnotationConstraint::Alternate {
                            capture: name.clone(),
                            properties: properties.clone(),
                        },
                        ParsedAnnotationConstraint::Relation { anchor, filter } => {
                            CanonicalAnnotationConstraint::Relation {
                                anchor: operand(anchor),
                                filter: filter.clone(),
                            }
                        }
                        ParsedAnnotationConstraint::SharedEntity {
                            anchor,
                            membership,
                            endpoint_name,
                        } => CanonicalAnnotationConstraint::SharedEntity {
                            anchor: operand(anchor),
                            membership: *membership,
                            endpoint_name: endpoint_name.clone(),
                        },
                    })
                    .collect::<Vec<_>>();
                if *visibility == DefinitionVisibility::Pattern {
                    let annotated = super::materialize::annotated_span_paths(&definition.metadata)
                        .map_err(|(span, message)| {
                            CompileError::from_diagnostics(vec![super::policy::diagnostic_at(
                                &self.program.sources,
                                span,
                                DiagnosticCode::InvalidPolicyValue,
                                message,
                                super::DiagnosticSeverity::Error,
                            )])
                        })?;
                    canonical_paths.extend(annotated.into_iter().map(|path| {
                        CanonicalAnnotationConstraint::SpanPath {
                            kind: path.kind,
                            nodes: path
                                .operands
                                .into_iter()
                                .map(|(name, position, label)| {
                                    (name, position, label, None, Vec::new())
                                })
                                .collect(),
                        }
                    }));
                }
                canonical_paths.sort();
                canonical_paths.dedup();
                let mut canonical_node_constraints = node_constraints
                    .iter()
                    .flat_map(|order| {
                        order.operands.iter().zip(&order.operands[1..]).map(
                            |((before, _), (after, _))| {
                                (before.clone(), after.clone(), order.comparison.clone())
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                canonical_node_constraints.sort();
                canonical_node_constraints.dedup();
                let mut canonical_relations = relations
                    .iter()
                    .map(|relation| {
                        // Sorted, like the constraint list itself: a
                        // listed label set is a disjunction, so `-[a|b]->` and
                        // `-[b|a]->` are one meaning and must not drift.
                        let labels = match &relation.labels {
                            RelationLabels::Any => RelationLabels::Any,
                            RelationLabels::Listed(labels) => {
                                let mut labels = labels.to_vec();
                                labels.sort();
                                RelationLabels::Listed(labels.into_boxed_slice())
                            }
                        };
                        CanonicalRelation {
                            head: relation.head.clone(),
                            labels,
                            target: match &relation.target {
                                super::model::RelationTarget::Captured {
                                    capture,
                                    polarity: super::model::RelationPolarity::Positive,
                                    ..
                                } => CanonicalRelationTarget::Captured(capture.clone()),
                                super::model::RelationTarget::Captured {
                                    capture,
                                    polarity: super::model::RelationPolarity::Negative,
                                    ..
                                } => CanonicalRelationTarget::CapturedNegative(capture.clone()),
                                super::model::RelationTarget::Anonymous { polarity, .. } => {
                                    CanonicalRelationTarget::Anonymous(*polarity)
                                }
                                super::model::RelationTarget::Predicate {
                                    requirement,
                                    predicates,
                                    ..
                                } => {
                                    let predicates = canonical_branches(predicates);
                                    CanonicalRelationTarget::Predicate(
                                        requirement.clone(),
                                        predicates,
                                    )
                                }
                            },
                        }
                    })
                    .collect::<Vec<_>>();
                canonical_relations.sort();
                let mut canonical_enhanced_relations = enhanced_relations
                    .iter()
                    .map(|relation| {
                        let endpoint =
                            |endpoint: &super::model::BoundEnhancedEndpoint| match endpoint {
                                super::model::BoundEnhancedEndpoint::Reference { name, .. } => {
                                    CanonicalEnhancedEndpoint::Reference(name.clone())
                                }
                                super::model::BoundEnhancedEndpoint::Binding {
                                    name,
                                    predicates,
                                    ..
                                } => {
                                    let predicates = canonical_branches(predicates);
                                    CanonicalEnhancedEndpoint::Binding(name.clone(), predicates)
                                }
                                super::model::BoundEnhancedEndpoint::BasicHead {
                                    dependent,
                                    ..
                                } => CanonicalEnhancedEndpoint::BasicHead(dependent.clone()),
                            };
                        let sorted =
                            |labels: &RelationLabels<super::model::RelationLabel>| match labels {
                                RelationLabels::Any => RelationLabels::Any,
                                RelationLabels::Listed(labels) => {
                                    let mut labels = labels.to_vec();
                                    labels.sort();
                                    RelationLabels::Listed(labels.into_boxed_slice())
                                }
                            };
                        let labels = sorted(&relation.labels);
                        CanonicalEnhancedRelation {
                            regular: relation.regular.clone().map(|mut ops| {
                                use super::model::PathOp;
                                for op in std::sync::Arc::make_mut(&mut ops) {
                                    match op {
                                        PathOp::Step { labels, .. } => *labels = sorted(labels),
                                        PathOp::Test { predicates, .. } => {
                                            *predicates = canonical_branches(predicates)
                                        }
                                        _ => {}
                                    }
                                }
                                ops
                            }),
                            extent: relation.extent.map_ref(sorted),
                            layer: relation.layer,
                            polarity: relation.polarity,
                            head: endpoint(&relation.head),
                            labels,
                            edge: relation.edge.as_ref().map(|(name, _)| name.clone()),
                            dependent: endpoint(&relation.dependent),
                        }
                    })
                    .collect::<Vec<_>>();
                canonical_enhanced_relations.sort();
                (
                    kind_of(*visibility),
                    CanonicalDefinitionBody::Pattern {
                        expr: self
                            .canonicalize(expr, expr)
                            .map_err(|()| expansion_limit_error(source_name, &definition.name))?,
                        relations: canonical_relations.into_boxed_slice(),
                        enhanced_relations: canonical_enhanced_relations.into_boxed_slice(),
                        measures: definition.measures.iter().map(canonical_measure).collect(),
                        paths: canonical_paths,
                        interpretation: definition
                            .interpretation
                            .as_ref()
                            .map(CanonicalInterpretation::from),
                        node_constraints: canonical_node_constraints.into_boxed_slice(),
                    },
                )
            }
            BoundDefinitionBody::Lexicon { by, members } => {
                let mut sorted_members = members.to_vec();
                sorted_members.sort();
                (
                    DriftDefinitionKind::Lexicon,
                    CanonicalDefinitionBody::Lexicon {
                        by: by.clone(),
                        sorted_members: sorted_members.into_boxed_slice(),
                    },
                )
            }
        })
    }

    /// Canonicalizes `expr`, resolving `same_as` declarations against `owner`
    /// — the root body of the definition `expr` currently sits in.
    ///
    /// `bind` collects capture declarations per definition and numbers them by
    /// traversal position (`bind.rs:402-425`), so a `CaptureDeclId` is
    /// meaningful only relative to its own definition and is not body
    /// identity: an unrelated earlier capture shifts every later number.
    /// Resolving the id back to the authored name makes `same_as` compare the
    /// way captures themselves do. `owner` therefore changes whenever the
    /// closure crosses into a referenced definition.
    ///
    /// `Err(())` means the expansion budget ran out; the caller turns it into
    /// a `LimitExceeded` diagnostic naming the definition.
    fn canonicalize(&mut self, expr: &BoundExpr, owner: &BoundExpr) -> Result<CanonicalExpr, ()> {
        self.visits += 1;
        if self.visits > self.budget {
            return Err(());
        }
        Ok(match expr {
            BoundExpr::Token(predicate) => CanonicalExpr::Token(canonical_predicate(predicate)),
            BoundExpr::ValueTest {
                slot,
                predicate,
                attribute,
                ..
            } => CanonicalExpr::ValueTest {
                slot: *slot,
                predicate: canonical_predicate(predicate),
                attribute: attribute.clone(),
            },
            BoundExpr::Assertion(assertion) => CanonicalExpr::Assertion(match assertion {
                PositionAssertion::SentenceStart => CanonicalAssertion::SentenceStart,
                PositionAssertion::SentenceEnd => CanonicalAssertion::SentenceEnd,
                PositionAssertion::PreviousToken(predicate) => {
                    CanonicalAssertion::PreviousToken(canonical_predicate(predicate))
                }
                PositionAssertion::Lookaround(_) => CanonicalAssertion::LookaroundOccurrence,
            }),
            BoundExpr::Lookaround(lookaround) => CanonicalExpr::Lookaround {
                direction: lookaround.direction,
                polarity: lookaround.polarity,
                scope: lookaround.scope.clone(),
                // Recurse into the body: it contains token predicates, and
                // leaving them un-normalized would resurrect the P2(a) false
                // positive inside lookaround.
                body: Box::new(self.canonicalize(&lookaround.body, owner)?),
            },
            BoundExpr::Sequence(items) => {
                let mut sequence = Vec::new();
                for item in items {
                    match self.canonicalize(item, owner)? {
                        CanonicalExpr::Sequence(nested) => sequence.extend(nested),
                        atom => sequence.push(atom),
                    }
                }
                CanonicalExpr::Sequence(sequence)
            }
            BoundExpr::Alternation(branches) => {
                let branches = branches
                    .iter()
                    .map(|branch| self.canonicalize(branch, owner))
                    .collect::<Result<Vec<_>, ()>>()?;
                literal_choice(&branches).unwrap_or(CanonicalExpr::Alternation(branches))
            }
            // Operand order preserved, for the same reason branch order is:
            // `&` is commutative as a language operation, but drift compares
            // authored text, and reordering here would report two differently
            // written catalogs as the same one.
            BoundExpr::Intersection { operands, .. } => CanonicalExpr::Intersection(
                operands
                    .iter()
                    .map(|operand| self.canonicalize(operand, owner))
                    .collect::<Result<Vec<_>, ()>>()?,
            ),
            BoundExpr::AnyOrder { operands, .. } => {
                let mut operands = operands
                    .iter()
                    .map(|operand| self.canonicalize(operand, owner))
                    .collect::<Result<Vec<_>, ()>>()?;
                operands.sort();
                CanonicalExpr::AnyOrder(operands)
            }
            BoundExpr::Repeat {
                expr,
                min: 1,
                max: Some(1),
            } => self.canonicalize(expr, owner)?,
            BoundExpr::Repeat { expr, min, max } => CanonicalExpr::Repeat {
                expr: Box::new(self.canonicalize(expr, owner)?),
                min: *min,
                max: *max,
            },
            BoundExpr::Capture { name, expr, .. } => {
                if let Some(count) = &mut self.capture_scopes {
                    *count += 1;
                }
                CanonicalExpr::Capture {
                    name: name.clone(),
                    expr: Box::new(self.canonicalize(expr, owner)?),
                }
            }
            BoundExpr::SameAs {
                declaration,
                projection,
                ..
            } => CanonicalExpr::SameAs {
                name: capture_declaration_name(*declaration, owner),
                projection: projection.clone(),
            },
            // Closure: resolve the reference by canonicalizing the referenced
            // body in place. Termination is guaranteed because `bind` resolves
            // a reference only to an earlier accepted definition, so no cycle
            // exists. The referenced body becomes its own `owner`: its
            // captures and its `same_as` declarations are numbered within it.
            BoundExpr::Definition { id, instance, .. } => {
                let definition = definition_by_id(*id, self.program);
                let referenced = definition
                    .expr()
                    .expect("lexicon references are refused during binding");
                let before = self.capture_scopes;
                let body = self.canonicalize(referenced, referenced)?;
                if self.capture_scopes == before {
                    body
                } else {
                    CanonicalExpr::Scoped(definition.name.clone(), instance.clone(), Box::new(body))
                }
            }
        })
    }
}

/// Finds the authored name of the capture `declaration` refers to.
///
/// Returns a stable placeholder when the id resolves to nothing. `bind` emits
/// the `u32::MAX` sentinel only alongside a diagnostic, and this function runs
/// only on a `BoundProgram` that compiled, so the fallback is unreachable in
/// practice — it exists so an unresolved id can never be silently canonicalized
/// as equal to a *resolved* one.
fn capture_declaration_name(declaration: CaptureDeclId, owner: &BoundExpr) -> CompactString {
    fn search(expr: &BoundExpr, wanted: CaptureDeclId) -> Option<CompactString> {
        expr.descendants().find_map(|node| match node {
            BoundExpr::Capture {
                declaration, name, ..
            } if *declaration == wanted => Some(name.clone()),
            _ => None,
        })
    }

    search(owner, declaration).unwrap_or_else(|| CompactString::from("__unresolved_capture__"))
}

fn definition_by_id(id: DefinitionId, program: &BoundProgram) -> &BoundDefinition {
    program
        .definitions
        .iter()
        .find(|definition| definition.id == id)
        .expect("bind resolves references only to accepted definitions")
}

// Boolean disjunctions lower to sorted branches. Keep the incoming order so
// an authored pattern alternation still compares in capture-priority order.
fn literal_choice(branches: &[CanonicalExpr]) -> Option<CanonicalExpr> {
    let mut values = Vec::with_capacity(branches.len());
    let mut key = None;
    for branch in branches {
        let CanonicalExpr::Token(predicate) = branch else {
            return None;
        };
        let [
            AttrValue {
                attr,
                complement: false,
                value: AttrValueType::Single(word),
            },
        ] = predicate.as_slice()
        else {
            return None;
        };
        if key.replace(attr).is_some_and(|previous| previous != attr) {
            return None;
        }
        values.push(word.clone());
    }
    Some(CanonicalExpr::Token(vec![AttrValue {
        attr: key?.clone(),
        complement: false,
        value: AttrValueType::OneOf(values.into()),
    }]))
}

fn sorted_members(members: &[CompactString]) -> Arc<[CompactString]> {
    let mut sorted = members.to_vec();
    sorted.sort_unstable();
    sorted.into()
}

fn canonical_branches(
    branches: &[super::model::TokenPredicate],
) -> Box<[super::model::TokenPredicate]> {
    let mut sorted: Vec<_> = branches
        .iter()
        .map(|branch| canonical_predicate(branch).into_boxed_slice())
        .collect();
    sorted.sort_unstable();
    sorted.into_boxed_slice()
}

/// Sorts a token predicate's attributes and each set operand's members.
///
/// This is the normalization pass P2(a)/(b) mandates: neither authored
/// attribute order nor authored set-member order is body identity.
fn canonical_predicate(
    predicate: &[crate::fsm::SymbolicAttrValue],
) -> Vec<crate::fsm::SymbolicAttrValue> {
    let mut attrs: Vec<crate::fsm::SymbolicAttrValue> = predicate
        .iter()
        .map(|attr| AttrValue {
            attr: attr.attr.clone(),
            complement: attr.complement,
            value: match &attr.value {
                // Sorting needs an owned copy: the list is shared with every
                // other site that resolved to the same set, and drift
                // normalization must not reorder theirs.
                AttrValueType::OneOf(members) if members.len() == 1 => {
                    AttrValueType::Single(members[0].clone())
                }
                AttrValueType::OneOf(members) => AttrValueType::OneOf(sorted_members(members)),
                AttrValueType::NotIn(members) => AttrValueType::NotIn(sorted_members(members)),
                AttrValueType::SetHasAny(members) => {
                    AttrValueType::SetHasAny(sorted_members(members))
                }
                AttrValueType::SetNotHasAny(members) => {
                    AttrValueType::SetNotHasAny(sorted_members(members))
                }
                other => other.clone(),
            },
        })
        .collect();
    attrs.sort_unstable();
    attrs.dedup();
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drift(sources: &[(&str, &str)]) -> CatalogDriftReport {
        let sources: Vec<PatternSource<'_>> = sources
            .iter()
            .map(|(name, text)| PatternSource::named(name, text))
            .collect();
        report_catalog_drift(&sources).expect("catalogs compile")
    }

    fn names(report: &CatalogDriftReport) -> Vec<&str> {
        report
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect()
    }

    #[test]
    fn normalization_preserves_dependency_predicates_and_exact_repeats() {
        let original = "p := (?<h> [upos=VERB]){1} where $h -[obj]-> [upos in {PROPN, NOUN} & lemma=猫] as $n.";
        let normalized =
            "p := (?<h> [upos=VERB]) where $h -[obj]-> [lemma=猫 & upos in {NOUN, PROPN}] as $n.";
        let different =
            "p := (?<h> [upos=VERB]) where $h -[obj]-> [lemma=犬 & upos in {NOUN, PROPN}] as $n.";
        let report = drift(&[("a", original), ("b", normalized), ("c", different)]);
        assert_eq!(report.entries[0].bodies.len(), 2);
        assert_eq!(report.entries[0].bodies[0].carriers.len(), 2);
    }

    #[test]
    fn normalized_choices_and_spliced_sequences_compare_as_one_body() {
        let report = drift(&[
            (
                "a",
                "fragment pair := 猫 犬. p := @pair (?<x> [text=魚 | text=鳥]).",
            ),
            ("b", "p := 猫 犬 (?<x> [text in {鳥, 魚}])."),
            ("c", "p := 犬 猫 (?<x> [text in {鳥, 魚}])."),
        ]);
        assert_eq!(report.entries[0].bodies.len(), 2);
        assert_eq!(report.entries[0].bodies[0].carriers.len(), 2);
    }

    #[test]
    fn attribute_and_member_order_do_not_drift() {
        // P2(a)/(b): raw structural equality is order-sensitive; the canonical
        // comparator must not be.
        let report = drift(&[
            ("a.lx", "p := [upos=X & lemma=Y] [text in {A, B}]."),
            ("b.lx", "p := [lemma=Y & upos=X] [text in {B, A}]."),
        ]);
        assert!(report.entries.is_empty());
        assert_eq!(report.definitions.len(), 1);
        assert_eq!(report.definitions[0].bodies.len(), 1);
    }

    #[test]
    fn attribute_order_inside_lookaround_does_not_drift() {
        // A lookaround body contains token predicates; leaving them
        // un-normalized would resurrect the P2(a) false positive one level in.
        let report = drift(&[
            (
                "a.lx",
                "p := not_preceded_by([unidic.cform=X & upos=Y]) [text=Z].",
            ),
            (
                "b.lx",
                "p := not_preceded_by([upos=Y & unidic.cform=X]) [text=Z].",
            ),
        ]);
        assert!(report.entries.is_empty());
        assert_eq!(report.definitions.len(), 1);
        assert_eq!(report.definitions[0].bodies.len(), 1);
    }

    #[test]
    fn reference_closure_reaches_through_identical_shells() {
        // Same shell `@F ?`, divergent fragment bodies: unresolved comparison
        // would report equality; closure must not.
        let report = drift(&[
            ("a.lx", "fragment F := [text=た].\np := [upos=X] @F?."),
            ("b.lx", "fragment F := [text=だ].\np := [upos=X] @F?."),
        ]);
        // The fragment drifts AND the closed pattern drifts.
        assert_eq!(names(&report), ["F", "p"]);
    }

    #[test]
    fn fragment_versus_pattern_with_one_body_is_not_drift() {
        // Visibility is reported, not compared.
        let report = drift(&[
            ("a.lx", "fragment F := [text=た].\nuse := [upos=X] @F."),
            ("b.lx", "F := [text=た]."),
        ]);
        assert!(report.entries.is_empty(), "{report:?}");
    }

    #[test]
    fn capture_names_participate_in_identity() {
        // Captures are observable output; nfa lowering erases them, which is
        // why comparison happens at the bound layer where they still exist.
        let report = drift(&[
            ("a.lx", "p := (?<left> [upos=X]) [upos=Y]."),
            ("b.lx", "p := (?<right> [upos=X]) [upos=Y]."),
        ]);
        assert_eq!(report.entries.len(), 1, "{report:?}");
    }

    #[test]
    fn alternation_order_is_reported_as_drift() {
        // The premise for not sorting branches: with captures, first-listed
        // wins, so branch order is observable output. If a matcher change ever
        // makes this untrue, this test fails and the decision gets re-derived
        // rather than silently becoming false.
        let report = drift(&[
            ("a.lx", "p := ((?<l> [text=a]) | (?<r> [text=b]))."),
            ("b.lx", "p := ((?<r> [text=b]) | (?<l> [text=a]))."),
        ]);
        assert_eq!(names(&report), ["p"]);
    }

    #[test]
    fn any_order_operand_order_is_not_drift() {
        let report = drift(&[
            (
                "a.lx",
                "p := any_order((?<head> [text=h]), (?<dependent> [text=d])).",
            ),
            (
                "b.lx",
                "p := any_order((?<dependent> [text=d]), (?<head> [text=h])).",
            ),
        ]);
        assert!(report.entries.is_empty());
        assert_eq!(report.definitions.len(), 1);
        assert_eq!(report.definitions[0].bodies.len(), 1);
    }

    #[test]
    fn capture_free_alternation_order_is_reported_conservatively() {
        // Deliberate over-report: without captures the branch order is not
        // observable in `Match` output, so these two bodies are semantically
        // equal. The notice-only report errs toward showing the researcher a
        // structural difference rather than hiding one. See the module doc.
        let report = drift(&[
            ("a.lx", "p := ([text=a] | [text=b])."),
            ("b.lx", "p := ([text=b] | [text=a])."),
        ]);
        assert_eq!(names(&report), ["p"]);
    }

    #[test]
    fn self_comparison_reports_nothing() {
        let source = "fragment F := [text=た].\np := [upos=X] @F.";
        let report = drift(&[("a.lx", source), ("b.lx", source)]);
        assert!(report.entries.is_empty(), "{report:?}");
    }

    #[test]
    fn span_drift_ignores_clause_order_and_preserves_edge_direction() {
        let left = "p := (?<a> []) (?<b> []) where span(c, $a.head -> $b), span(luw, $b.whole).";
        let reordered =
            "p := (?<a> []) (?<b> []) where span(luw, $b.whole), span(c, $a.head -> $b).";
        let reversed = reordered.replace("$a.head -> $b", "$b -> $a.head");
        assert!(
            drift(&[("a.lx", left), ("b.lx", reordered)])
                .entries
                .is_empty()
        );
        assert_eq!(names(&drift(&[("a.lx", left), ("b.lx", &reversed)])), ["p"]);
    }

    #[test]
    fn span_annotations_drift_exactly_when_their_constraints_differ() {
        let body = "p := (?<a> []) (?<b> []).";
        let annotated = |annotation: &str| format!("{annotation}\n{body}");
        let native = |clause: &str| format!("p := (?<a> []) (?<b> []) where {clause}.");
        for (annotation, clause) in [
            (
                r#"span_dependency: "c: $a.head@X -> $b""#,
                "span(c, $a.head@X -> $b)",
            ),
            (
                r#"span_dependency: {kind: "c", governor: "a", dependent: "b"}"#,
                "span(c, $a -> $b)",
            ),
            (
                r#"span_dependency: ["c: $a -> $b", "luw: $b.whole"]"#,
                "span(luw, $b.whole), span(c, $a -> $b)",
            ),
            (
                r#"within_span: {kind: "c", capture: "a", position: "head", label: "X"}"#,
                "span(c, $a.head@X)",
            ),
        ] {
            let report = drift(&[("a.lx", &annotated(annotation)), ("b.lx", &native(clause))]);
            assert!(report.entries.is_empty(), "{annotation}: {report:?}");
            assert_eq!(
                names(&drift(&[("a.lx", &annotated(annotation)), ("b.lx", body)])),
                ["p"],
                "{annotation}"
            );
        }
        for (left, right) in [
            (r#"within_span: "c""#, r#"within_span: "d""#),
            (
                r#"within_span: "c""#,
                r#"within_span: {kind: "c", label: "X"}"#,
            ),
            (
                r#"within_span: "c""#,
                r#"within_span: {kind: "c", capture: "a"}"#,
            ),
            (
                r#"span_dependency: "c: $a -> $b""#,
                r#"span_dependency: "c: $b -> $a""#,
            ),
        ] {
            assert_eq!(
                names(&drift(&[
                    ("a.lx", &annotated(left)),
                    ("b.lx", &annotated(right))
                ])),
                ["p"],
                "{left} / {right}"
            );
        }
        let shorthand = annotated(r#"within_span: "c""#);
        let map = annotated(r#"within_span: {kind: "c", position: "inside"}"#);
        assert!(
            drift(&[("a.lx", &shorthand), ("b.lx", &map)])
                .entries
                .is_empty()
        );
    }

    #[test]
    fn enhanced_constraint_order_does_not_drift() {
        let left = "pattern p := (?<v> []) where \
                    $v -[enhanced obj as $edge_a]-> (?<a> []), \
                    $v -[enhanced obl as $edge_b]-> (?<b> []).";
        let right = "pattern p := (?<v> []) where \
                     $v -[enhanced obl as $edge_b]-> (?<b> []), \
                     $v -[enhanced obj as $edge_a]-> (?<a> []).";
        let unchanged = drift(&[("a.lx", left), ("b.lx", right)]);
        assert!(unchanged.entries.is_empty());
        assert_eq!(unchanged.definitions.len(), 1);
        assert_eq!(unchanged.definitions[0].bodies.len(), 1);

        let positive = format!("{left} pattern q := (?<v> []) where $v -[enhanced dep]-> $v.");
        let negative = format!("{left} pattern q := (?<v> []) where not $v -[enhanced dep]-> $v.");
        assert_eq!(
            names(&drift(&[("a.lx", &positive), ("b.lx", &negative)])),
            ["q"],
            "edge polarity is semantic even though constraint order is not",
        );
    }

    #[test]
    fn carriers_group_by_body_in_input_order() {
        let report = drift(&[
            ("a.lx", "p := [text=た]."),
            ("b.lx", "p := [text=だ]."),
            ("c.lx", "p := [text=た]."),
        ]);
        assert_eq!(
            report.entries,
            vec![DriftEntry {
                name: "p".to_owned(),
                bodies: vec![
                    DriftBody {
                        carriers: vec![
                            DriftCarrier {
                                catalog: "a.lx".to_owned(),
                                kind: DriftDefinitionKind::Pattern,
                            },
                            DriftCarrier {
                                catalog: "c.lx".to_owned(),
                                kind: DriftDefinitionKind::Pattern,
                            },
                        ],
                    },
                    DriftBody {
                        carriers: vec![DriftCarrier {
                            catalog: "b.lx".to_owned(),
                            kind: DriftDefinitionKind::Pattern,
                        }],
                    },
                ],
            }]
        );
    }

    #[test]
    fn descriptive_metadata_does_not_participate_in_body_identity() {
        let report = drift(&[
            ("a.lx", "note: \"one\"\np := [upos=X]."),
            ("b.lx", "note: \"two\"\np := [upos=X]."),
        ]);
        assert!(report.entries.is_empty(), "{report:?}");
    }

    #[test]
    fn interpretation_roles_labels_and_whole_match_projection_participate_in_drift() {
        let body = "p := (?<a> x) (?<b> y).";
        let recipe = "interpret $a as tense { past: true, rank: 1 }\ninterpret $b as kind {}\nclassify by tense";
        let first = format!("{recipe}\n{body}");
        let reordered = format!(
            "classify by tense\ninterpret $b as kind {{}}\ninterpret $a as tense {{rank: 1, past: true}}\n{body}"
        );
        assert!(
            drift(&[("first", &first), ("reordered", &reordered)])
                .entries
                .is_empty()
        );
        for changed in [
            body.to_owned(),
            first.replace("rank: 1", "rank: \"1\""),
            first.replace("as kind", "as other"),
            first.replace("classify by tense", "classify by kind"),
            first.replace("classify by tense", ""),
        ] {
            assert_eq!(
                names(&drift(&[("first", &first), ("changed", &changed)])),
                ["p"],
                "{changed}"
            );
        }
    }

    #[test]
    fn a_reference_chain_that_exceeds_the_expansion_budget_is_an_error() {
        let mut catalog = String::from("d0 := [text=a].\n");
        for depth in 1..40 {
            catalog.push_str(&format!("d{depth} := @d{} @d{}.\n", depth - 1, depth - 1));
        }
        let error = report_catalog_drift(&[PatternSource::named("deep.lx", &catalog)])
            .expect_err("the expansion budget must bind");
        // `bind`'s definition budget also reports `LimitExceeded`, so match the
        // message too — otherwise this test would pass vacuously if the
        // catalog were rejected before canonicalization ever ran.
        assert!(
            error.diagnostics.iter().any(|diagnostic| {
                diagnostic.code() == DiagnosticCode::LimitExceeded
                    && diagnostic.message.contains("reference closure")
            }),
            "{error:?}"
        );
    }

    #[test]
    fn broken_catalog_fails_the_call() {
        let sources = [
            PatternSource::named("a.lx", "p := [upos=X]."),
            PatternSource::named("b.lx", "p := @missing."),
        ];
        assert!(report_catalog_drift(&sources).is_err());
    }
}
