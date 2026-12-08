mod directed;
mod document;
mod interpret;
mod measure;

use super::assertion::AssertionLookup;
use super::emit::EarlierStarts;
use super::predicate::{
    CompiledPositionAssertion, Members, PREDICATE_SITE_CAPTURE_PREVIOUS_TOKEN,
    PREDICATE_SITE_CAPTURE_TOKEN, PREDICATE_SITE_EVALUATED_PREVIOUS_TOKEN,
    PREDICATE_SITE_EVALUATED_TOKEN, PredicateCatalog, PredicateId, PredicateSession,
};
use super::resource::{MAX_RELATION_DEPTH, MatchBudget, MatchResourceError, OutputBudget};
use crate::corpus::conllu::{EnhancedGraph, EnhancedHead, EnhancedNodeId};
use crate::fsm::compiler::model::ExprTree as _;
use crate::fsm::compiler::model::{
    BoundAnnotationConstraint, CaptureId, DependencyLayer, ExecutionDefinition,
    ExecutionEnhancedEndpoint, ExecutionExpr, ExecutionGraphBindingDecl, RelationExtent,
    RelationLabel, RelationLabels, RelationPolarity, RelationTarget, TokenPredicate,
};
use crate::fsm::compiler::model::{DependentRequirement, NodeComparison, NodeConstraint};
use crate::fsm::{AttrValueType, Capture, GraphBinding, GraphNodeAttribute, PositionAssertion};
use crate::token_match::{
    AttributeKey, AttributeLocator, AttributeValueRef, BoundProjection, TokenSequence,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub(crate) struct Program {
    definition: ExecutionDefinition,
    measures: Box<[measure::RuntimeMeasure]>,
    runtime: RuntimeExpr,
    captures: Box<[CaptureDescriptor]>,
    variable_attributes: Box<[AttributeLocator]>,
    relations: Box<[RuntimeRelation]>,
    enhanced_relations: Box<[RuntimeEnhancedRelation]>,
    node_constraints: Box<[NodeConstraint<RuntimeEnhancedEndpoint>]>,
    /// The negation of [`ExecutionDefinition::publishes_nested_matches`].
    drops_nested: bool,
}

#[derive(Clone)]
struct RuntimeRelation {
    head: CaptureId,
    target: RuntimeRelationTarget,
    labels: RelationLabels<RelationLabel>,
    head_attribute: AttributeLocator,
    relation_attribute: AttributeLocator,
}

#[derive(Clone)]
enum RuntimeRelationTarget {
    Captured {
        capture: CaptureId,
        polarity: RelationPolarity,
    },
    Anonymous(RelationPolarity),
    Predicate {
        requirement: DependentRequirement,
        /// Each alternative with the scalar attributes it tests.
        predicates: Box<[(PredicateId, Box<[AttributeLocator]>)]>,
    },
}

#[derive(Clone)]
struct RuntimeEnhancedRelation {
    extent: RelationExtent<RelationLabels<RelationLabel>>,
    layer: RuntimeLayer,
    polarity: RelationPolarity,
    head: RuntimeEnhancedEndpoint,
    labels: RelationLabels<RelationLabel>,
    edge: Option<compact_str::CompactString>,
    dependent: RuntimeEnhancedEndpoint,
}

struct BasicPath<'a> {
    head_attribute: &'a AttributeLocator,
    relation_attribute: &'a AttributeLocator,
    repeated: &'a RelationLabels<RelationLabel>,
    first: &'a RelationLabels<RelationLabel>,
    last: Option<&'a RelationLabels<RelationLabel>>,
}

impl RuntimeEnhancedRelation {
    fn basic_path(&self) -> Option<BasicPath<'_>> {
        let RuntimeLayer::Basic {
            head_attribute,
            relation_attribute,
        } = &self.layer
        else {
            return None;
        };
        let (first, last) = match &self.extent {
            RelationExtent::Edge => return None,
            RelationExtent::Path => (&self.labels, None),
            RelationExtent::First(labels) => (labels, None),
            RelationExtent::Last(labels) => (&self.labels, Some(labels)),
        };
        Some(BasicPath {
            head_attribute,
            relation_attribute,
            repeated: &self.labels,
            first,
            last,
        })
    }
}

/// Where a graph relation reads its edges: the tokens' basic `dep.head` and
/// `dep.rel`, or the sentence's enhanced graph.
#[derive(Clone)]
enum RuntimeLayer {
    Basic {
        head_attribute: AttributeLocator,
        relation_attribute: AttributeLocator,
    },
    Enhanced,
}

#[derive(Clone)]
enum RuntimeEnhancedEndpoint {
    Surface(CaptureId),
    BasicHead {
        dependent: CaptureId,
        head_attribute: AttributeLocator,
    },
    Graph {
        name: compact_str::CompactString,
        symbolic: Box<[TokenPredicate]>,
        /// For each atom of each predicate in `symbolic`, the operands of
        /// its `in` or `not in` list; `None` for any other test.
        members: Box<[Box<[Option<Members>]>]>,
    },
}

#[derive(Clone)]
enum RuntimeExpr {
    Token(PredicateId),
    ValueTest {
        predicate: PredicateId,
        attribute: usize,
    },
    Assertion(CompiledPositionAssertion),
    Sequence(Box<[RuntimeExpr]>),
    Alternation(Box<[RuntimeExpr]>),
    Intersection(Box<[RuntimeExpr]>),
    AnyOrder(Box<[RuntimeExpr]>),
    Repeat {
        expr: Box<RuntimeExpr>,
        min: usize,
        max: Option<usize>,
    },
    Capture {
        id: CaptureId,
        expr: Box<RuntimeExpr>,
        relations: Box<[RuntimeRelation]>,
    },
    SameAs {
        capture: CaptureId,
        projection: AttributeLocator,
    },
}

#[derive(Clone)]
struct CaptureDescriptor {
    id: CaptureId,
    name: compact_str::CompactString,
    path: compact_str::CompactString,
}

#[derive(Clone)]
struct Candidate {
    position: usize,
    slots: Vec<Option<(usize, usize)>>,
    /// Authored operand indices in selected surface order for every completed
    /// `any_order` on this path. The complete path keeps composed constructs'
    /// implicit branches independent, exactly as explicit definitions are.
    any_order_branches: Vec<Box<[usize]>>,
}

#[derive(Clone)]
pub(crate) struct ProgramMatch {
    pub(crate) interpretations: Box<[crate::fsm::Interpretation]>,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) captures: Box<[Capture]>,
    pub(crate) graph_bindings: Box<[GraphBinding]>,
}

struct AcceptedCandidate {
    candidate: Candidate,
    assignments: Vec<GraphAssignment>,
    counts: Vec<GraphBinding>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct GraphAssignment {
    nodes: BTreeMap<compact_str::CompactString, EnhancedNodeId>,
    edges: BTreeMap<
        compact_str::CompactString,
        (EnhancedNodeId, EnhancedNodeId, compact_str::CompactString),
    >,
    document: Vec<GraphBinding>,
}

impl GraphAssignment {
    fn estimated_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(document::binding_bytes(&self.document))
            .saturating_add(btree_storage_bytes::<
                compact_str::CompactString,
                EnhancedNodeId,
            >(self.nodes.len()))
            .saturating_add(btree_storage_bytes::<
                compact_str::CompactString,
                (EnhancedNodeId, EnhancedNodeId, compact_str::CompactString),
            >(self.edges.len()))
            .saturating_add(
                self.nodes
                    .keys()
                    .map(compact_string_heap_bytes)
                    .sum::<usize>(),
            )
            .saturating_add(
                self.edges
                    .iter()
                    .map(|(name, (_, _, label))| {
                        compact_string_heap_bytes(name)
                            .saturating_add(compact_string_heap_bytes(label))
                    })
                    .sum::<usize>(),
            )
    }
}

fn compact_string_heap_bytes(value: &compact_str::CompactString) -> usize {
    if value.is_heap_allocated() {
        value.capacity()
    } else {
        0
    }
}

/// Upper storage estimate for maps constructed only by insertion and cloning.
pub(super) fn btree_storage_bytes<K, V>(entries: usize) -> usize {
    // Rust's alloc/collections/btree/node.rs uses eleven-slot nodes and a five-entry non-root minimum:
    // https://doc.rust-lang.org/src/alloc/collections/btree/node.rs.html
    const CAPACITY: usize = 11;
    const MIN_NON_ROOT: usize = 5;
    if entries == 0 {
        return 0;
    }
    let pointer_bytes = std::mem::size_of::<usize>();
    let leaf_bytes =
        2 * pointer_bytes + CAPACITY * (std::mem::size_of::<K>() + std::mem::size_of::<V>());
    if entries <= CAPACITY {
        return leaf_bytes;
    }
    let internal_bytes = leaf_bytes + (CAPACITY + 1) * pointer_bytes;
    entries
        .div_ceil(MIN_NON_ROOT)
        .saturating_mul(internal_bytes)
}

impl Program {
    pub(crate) fn new(definition: ExecutionDefinition, predicates: &mut PredicateCatalog) -> Self {
        let mut captures = Vec::new();
        collect_captures(&definition.expr, &mut captures);
        captures.sort_by_key(|capture| capture.id);
        captures.dedup_by_key(|capture| capture.id);
        let relations: Box<[RuntimeRelation]> = definition
            .relations
            .iter()
            .map(|relation| RuntimeRelation {
                head: relation.head,
                target: match &relation.target {
                    RelationTarget::Captured {
                        capture, polarity, ..
                    } => RuntimeRelationTarget::Captured {
                        capture: *capture,
                        polarity: *polarity,
                    },
                    RelationTarget::Anonymous { polarity, .. } => {
                        RuntimeRelationTarget::Anonymous(*polarity)
                    }
                    RelationTarget::Predicate {
                        requirement,
                        predicates: tests,
                        ..
                    } => RuntimeRelationTarget::Predicate {
                        requirement: requirement.clone(),
                        predicates: tests
                            .iter()
                            .map(|predicate| {
                                (
                                    predicates.intern(predicate),
                                    crate::fsm::scalar_attributes(predicate)
                                        .cloned()
                                        .map(AttributeLocator::symbolic)
                                        .collect(),
                                )
                            })
                            .collect(),
                    },
                },
                labels: relation.labels.clone(),
                head_attribute: AttributeLocator::symbolic(dependency_head_key()),
                relation_attribute: AttributeLocator::symbolic(dependency_relation_key()),
            })
            .collect();
        let mut assignments = BTreeMap::new();
        count_capture_assignments(&definition.expr, false, &mut assignments);
        let mut variable_attributes = Vec::new();
        let runtime = compile_runtime(
            &definition.expr,
            predicates,
            &relations,
            &assignments,
            &mut variable_attributes,
        );
        let enhanced_relations = definition
            .enhanced_relations
            .iter()
            .map(|relation| RuntimeEnhancedRelation {
                extent: relation.extent.clone(),
                layer: match relation.layer {
                    DependencyLayer::Basic => RuntimeLayer::Basic {
                        head_attribute: AttributeLocator::symbolic(dependency_head_key()),
                        relation_attribute: AttributeLocator::symbolic(dependency_relation_key()),
                    },
                    DependencyLayer::Enhanced => RuntimeLayer::Enhanced,
                },
                polarity: relation.polarity,
                head: compile_enhanced_endpoint(&relation.head),
                labels: relation.labels.clone(),
                edge: relation.edge.clone(),
                dependent: compile_enhanced_endpoint(&relation.dependent),
            })
            .collect();
        let node_constraints = definition
            .node_constraints
            .iter()
            .map(|order| NodeConstraint {
                operands: order
                    .operands
                    .iter()
                    .map(compile_enhanced_endpoint)
                    .collect(),
                comparison: order.comparison.clone(),
            })
            .collect();
        Self {
            measures: definition
                .measures
                .iter()
                .map(|m| measure::compile(m, predicates))
                .collect(),
            drops_nested: !definition.publishes_nested_matches(),
            definition,
            runtime,
            captures: captures.into_boxed_slice(),
            variable_attributes: variable_attributes.into_boxed_slice(),
            relations,
            enhanced_relations,
            node_constraints,
        }
    }

    pub(crate) fn definition(&self) -> &ExecutionDefinition {
        &self.definition
    }

    /// Whether this program enforces any dependency-edge constraint.
    pub(crate) fn has_relations(&self) -> bool {
        !self.relations.is_empty()
    }

    pub(crate) fn has_enhanced_relations(&self) -> bool {
        self.has_graph_relations_on(DependencyLayer::Enhanced)
    }

    pub(crate) fn has_basic_graph_relations(&self) -> bool {
        self.has_graph_relations_on(DependencyLayer::Basic)
    }

    fn has_graph_relations_on(&self, layer: DependencyLayer) -> bool {
        self.definition
            .enhanced_relations
            .iter()
            .any(|relation| relation.layer == layer)
    }

    pub(crate) fn bind_attributes(&mut self, projection: &BoundProjection) {
        bind_runtime_attributes(&mut self.runtime, projection);
        for attribute in &mut self.variable_attributes {
            if let Some(ordinal) = projection.ordinal_for_key(attribute.key()) {
                attribute.bind(ordinal);
            }
        }
        for relation in &mut self.relations {
            for attribute in [
                &mut relation.head_attribute,
                &mut relation.relation_attribute,
            ] {
                let ordinal = projection
                    .ordinal_for_key(attribute.key())
                    .expect("schema binding projected every relation key");
                attribute.bind(ordinal);
            }
            if let RuntimeRelationTarget::Predicate { predicates, .. } = &mut relation.target {
                for attribute in predicates.iter_mut().flat_map(|(_, scalars)| scalars) {
                    let ordinal = projection
                        .ordinal_for_key(attribute.key())
                        .expect("schema binding projected every predicate-target key");
                    attribute.bind(ordinal);
                }
            }
        }
        for relation in &mut self.enhanced_relations {
            if let RuntimeLayer::Basic {
                head_attribute,
                relation_attribute,
            } = &mut relation.layer
            {
                for attribute in [head_attribute, relation_attribute] {
                    let ordinal = projection
                        .ordinal_for_key(attribute.key())
                        .expect("schema binding projected every basic graph-relation key");
                    attribute.bind(ordinal);
                }
            }
            for endpoint in [&mut relation.head, &mut relation.dependent] {
                let RuntimeEnhancedEndpoint::BasicHead { head_attribute, .. } = endpoint else {
                    continue;
                };
                let ordinal = projection
                    .ordinal_for_key(head_attribute.key())
                    .expect("schema binding projected the derived basic-head key");
                head_attribute.bind(ordinal);
            }
        }
    }

    pub(crate) fn extract<S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        output: &OutputBudget,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        start: usize,
        end: usize,
        assertions: &mut A,
    ) -> Result<Option<Box<[Capture]>>, MatchResourceError> {
        self.candidates::<
            PREDICATE_SITE_CAPTURE_TOKEN,
            PREDICATE_SITE_CAPTURE_PREVIOUS_TOKEN,
            _,
            _,
            _,
        >(predicates, tokens, start, assertions, ())
            .into_iter()
            .find(|candidate| candidate.position == end)
            .map(|candidate| self.public_captures(&candidate, output)).transpose()
    }

    fn has_node_or_span_filters(&self) -> bool {
        !self.relations.is_empty()
            || !self.enhanced_relations.is_empty()
            || !self.node_constraints.is_empty()
            || !self.definition.annotation_constraints.is_empty()
    }

    fn span_constraints_hold(
        &self,
        candidate: &Candidate,
        start: usize,
        spans: &[crate::token_match::SentenceSpan],
    ) -> bool {
        self.definition
            .annotation_constraints
            .iter()
            .filter_map(|constraint| match constraint {
                BoundAnnotationConstraint::SpanPath { kind, nodes } => Some((kind, nodes)),
                _ => None,
            })
            .all(|(kind, nodes)| {
                spans.iter().any(|leaf| {
                    let mut current = Some(leaf);
                    nodes.iter().all(|operand| {
                        let Some(span) = current else {
                            return false;
                        };
                        current = span.governor.and_then(|id| spans.get(id));
                        span_matches(kind, operand, candidate, start, span)
                    })
                })
            })
    }

    fn alternate_constraints_hold<S: TokenSequence + ?Sized>(
        &self,
        candidate: &Candidate,
        tokens: &S,
        misc: &AttributeKey,
        budget: &mut MatchBudget<'_>,
    ) -> Result<bool, MatchResourceError> {
        use crate::fsm::compiler::model::alternate_reading_matches;
        for clause in &self.definition.annotation_constraints {
            let BoundAnnotationConstraint::Alternate {
                capture: (capture, _),
                properties,
            } = clause
            else {
                continue;
            };
            let Some((token, end)) = candidate.slots[capture.index()] else {
                return Ok(false);
            };
            if end != token + 1 {
                return Ok(false);
            }
            let Some(AttributeValueRef::StringSet(entries)) = tokens.value_key(token, misc) else {
                return Ok(false);
            };
            let mut found = false;
            for entry in entries {
                budget.work(&self.definition.name, 1 + entry.len())?;
                if alternate_reading_matches(entry, properties) {
                    found = true;
                    break;
                }
            }
            if !found {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) fn matches<S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        assertions: &mut A,
        enhanced_graph: Option<&EnhancedGraph>,
    ) -> Result<Vec<ProgramMatch>, MatchResourceError> {
        if self.variable_attributes.is_empty() {
            self.matches_in_mode::<false, _, _>(
                budget,
                predicates,
                tokens,
                assertions,
                enhanced_graph,
            )
        } else {
            self.matches_with_values(budget, predicates, tokens, assertions, enhanced_graph)
        }
    }

    #[inline(never)]
    fn matches_with_values<S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        assertions: &mut A,
        enhanced_graph: Option<&EnhancedGraph>,
    ) -> Result<Vec<ProgramMatch>, MatchResourceError> {
        self.matches_in_mode::<true, _, _>(budget, predicates, tokens, assertions, enhanced_graph)
    }

    fn matches_in_mode<const HAS_VALUES: bool, S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        assertions: &mut A,
        enhanced_graph: Option<&EnhancedGraph>,
    ) -> Result<Vec<ProgramMatch>, MatchResourceError> {
        budget.output.check()?;
        let spans = tokens.spans();
        let constraint_count = self
            .definition
            .annotation_constraints
            .iter()
            .filter_map(|constraint| match constraint {
                BoundAnnotationConstraint::SpanPath { nodes, .. } => {
                    Some(nodes.len().saturating_sub(1).max(1))
                }
                _ => None,
            })
            .sum::<usize>();
        if constraint_count > 0 && spans.is_empty() {
            return Ok(Vec::new());
        }
        let links = tokens.document_links();
        let alternate_projection = self
            .definition
            .annotation_constraints
            .iter()
            .any(BoundAnnotationConstraint::is_alternate)
            .then(|| AttributeKey::new("conllu.misc").expect("canonical MISC key"));
        let span_probes = spans.len().saturating_mul(constraint_count);
        let mut matches = Vec::new();
        let mut observations = measure::Observations::default();
        let mut basic_observation_usable = None;
        let mut earlier = EarlierStarts::default();
        let directed = if HAS_VALUES {
            None
        } else {
            directed::Search::for_sentence(self, tokens)
        };
        for start in 0..tokens.len() {
            let mut accepted = Vec::new();
            let candidates = if let Some(directed) = &directed {
                directed.candidates(predicates, start)
            } else if !HAS_VALUES {
                self.candidates::<PREDICATE_SITE_EVALUATED_TOKEN, PREDICATE_SITE_EVALUATED_PREVIOUS_TOKEN, _, _, _>(
                        predicates, tokens, start, assertions, (),
                    )
            } else {
                let mut variable = ValueEvaluation {
                    attributes: &self.variable_attributes,
                    pattern: &self.definition.name,
                    budget,
                    error: None,
                };
                let candidates = self.candidates::<PREDICATE_SITE_EVALUATED_TOKEN, PREDICATE_SITE_EVALUATED_PREVIOUS_TOKEN, _, _, _>(
                        predicates, tokens, start, assertions, &mut variable,
                    );
                if let Some(error) = variable.error {
                    return Err(error);
                }
                candidates
            };
            for candidate in candidates {
                // A definition that drops nested matches drops a candidate
                // that a span published from an earlier start extends past,
                // whichever branch selection it belongs to.
                if candidate.position <= start
                    || (self.drops_nested && earlier.extends_past(candidate.position))
                {
                    continue;
                }
                let mut counts = Vec::new();
                // Directed search checks each edge when its second capture is placed.
                if directed.is_none()
                    && !self.relations_hold(
                        predicates,
                        &candidate,
                        tokens,
                        &mut basic_observation_usable,
                        &mut counts,
                    )
                {
                    continue;
                }
                if span_probes > 0 {
                    budget.work(&self.definition.name, span_probes)?;
                    if !self.span_constraints_hold(&candidate, start, spans) {
                        continue;
                    }
                }
                if let Some(misc) = &alternate_projection
                    && !self.alternate_constraints_hold(&candidate, tokens, misc, budget)?
                {
                    continue;
                }
                let assignments =
                    self.enhanced_assignments(budget, &candidate, tokens, enhanced_graph)?;
                let assignments = document::extend_assignments(
                    budget,
                    &self.definition,
                    &candidate,
                    start,
                    spans,
                    links,
                    assignments,
                )?;
                if !assignments.is_empty() {
                    if !counts.is_empty() {
                        let bytes = counts
                            .iter()
                            .map(|binding| size_of::<GraphBinding>() + binding.name().len())
                            .sum();
                        budget.allocate(&self.definition.name, bytes)?;
                        counts.sort();
                    }
                    accepted.push(AcceptedCandidate {
                        candidate,
                        assignments,
                        counts,
                    });
                }
            }
            accepted.sort_by_key(|hit| std::cmp::Reverse(hit.candidate.position));
            if let Some(longest) = accepted.first() {
                earlier.publish(longest.candidate.position);
            }
            // The longest candidate of each branch selection is published. In
            // an interpreted pattern its other readings of that span join it
            // when they have the same measures, and are separate records of
            // the span when they differ.
            let mut longest = BTreeMap::new();
            let mut measured: Vec<Option<Vec<GraphBinding>>> = Vec::new();
            if !self.measures.is_empty() {
                budget.work(&self.definition.name, accepted.len())?;
                for (index, hit) in accepted.iter().enumerate() {
                    let candidate = &hit.candidate;
                    let (position, first) = *longest
                        .entry(&candidate.any_order_branches)
                        .or_insert((candidate.position, index));
                    let reading =
                        self.definition.interpretation.is_some() && position == candidate.position;
                    measured.push(if reading || first == index {
                        Some(self.measure(
                            candidate,
                            start,
                            &mut observations,
                            predicates,
                            tokens,
                            budget,
                        )?)
                    } else {
                        None
                    });
                }
            }
            let mut seen = BTreeSet::new();
            for (index, hit) in accepted.iter().enumerate() {
                let AcceptedCandidate {
                    candidate,
                    assignments,
                    counts,
                } = hit;
                let measures = measured.get(index).and_then(Option::as_ref);
                let branch_seen = seen
                    .iter()
                    .any(|(branches, _)| *branches == &candidate.any_order_branches);
                if (branch_seen && measures.is_none())
                    || !seen.insert((&candidate.any_order_branches, measures))
                {
                    continue;
                }
                for assignment in assignments {
                    let graph_bytes =
                        if self.enhanced_relations.is_empty() && assignment.document.is_empty() {
                            0
                        } else {
                            self.public_graph_bytes(budget, assignment, tokens, enhanced_graph)?
                        };
                    if !self.enhanced_relations.is_empty() {
                        budget.allocate(
                            self.definition.name.as_str(),
                            graph_bytes
                                .saturating_add(self.definition.name.len())
                                .saturating_add(
                                    self.captures
                                        .iter()
                                        .map(|capture| {
                                            128 + capture.name.len() + capture.path.len()
                                        })
                                        .sum::<usize>(),
                                ),
                        )?;
                    }
                    budget.output.reserve_vec(&mut matches, 1)?;
                    if !assignment.nodes.is_empty()
                        || !assignment.edges.is_empty()
                        || !assignment.document.is_empty()
                    {
                        budget.output.reserve(graph_bytes)?;
                    }
                    let (captures, interpretations) = if let Some(recipe) =
                        &self.definition.interpretation
                    {
                        self.interpreted_candidates(
                            recipe,
                            budget,
                            predicates,
                            tokens,
                            start..candidate.position,
                            |reading, budget| {
                                for (other_index, other) in accepted.iter().enumerate() {
                                    budget.interpretation(
                                        &self.definition.name,
                                        1 + reading.slots.len(),
                                        0,
                                    )?;
                                    if other.candidate.position == reading.position
                                        && other.candidate.slots == reading.slots
                                        && other.counts == *counts
                                        && measured.get(other_index).and_then(Option::as_ref)
                                            == measures
                                    {
                                        let comparisons = other.assignments.len().saturating_mul(
                                            1 + assignment.nodes.len()
                                                + assignment.edges.len()
                                                + assignment.document.len(),
                                        );
                                        budget.interpretation(
                                            &self.definition.name,
                                            comparisons,
                                            0,
                                        )?;
                                        return Ok(other.assignments.contains(assignment));
                                    }
                                }
                                Ok(false)
                            },
                        )?
                    } else {
                        (
                            self.public_captures(candidate, budget.output)?,
                            Box::default(),
                        )
                    };
                    let mut graph_bindings =
                        self.public_graph_bindings(assignment, tokens, enhanced_graph);
                    if !counts.is_empty() {
                        budget
                            .output
                            .reserve_buffer::<GraphBinding>(counts.len() + graph_bindings.len())?;
                        budget
                            .output
                            .reserve(counts.iter().map(|binding| binding.name().len()).sum())?;
                        let mut bindings = graph_bindings.into_vec();
                        bindings.extend(counts.iter().cloned());
                        graph_bindings = bindings.into_boxed_slice();
                    }
                    if let Some(measures) = measures {
                        budget.output.reserve_buffer::<GraphBinding>(
                            measures.len() + graph_bindings.len(),
                        )?;
                        budget
                            .output
                            .reserve(measures.iter().map(|m| m.name().len()).sum())?;
                        let mut bindings = graph_bindings.into_vec();
                        bindings.extend(measures.iter().cloned());
                        bindings.sort();
                        graph_bindings = bindings.into_boxed_slice();
                    }
                    matches.push(ProgramMatch {
                        interpretations,
                        start,
                        end: candidate.position,
                        captures,
                        graph_bindings,
                    });
                }
            }
        }
        Ok(matches)
    }

    /// Whether every `where` edge holds for one accepted candidate.
    ///
    /// `$head -[labels]-> $dependent` holds when the dependent token's
    /// `dep.rel` is matched by some member of the label set and its
    /// `dep.head` — CoNLL-U's one-based, sentence-local HEAD — designates the
    /// head token. A token carries exactly one `dep.rel`, so at most one
    /// member can match; the set is a disjunction with no ambiguity to
    /// resolve, and the matched label stays readable as the dependent
    /// capture's own `dep.rel`.
    ///
    /// The HEAD parse happens here, once per check, so a formatting oddity
    /// such as `"00"` cannot produce a string-inequality false negative. A
    /// token missing either attribute, or carrying an unparseable HEAD, fails
    /// the constraint: the existing three-valued attribute rule collapsed to
    /// a filter, never a match-time diagnostic.
    fn relations_hold<S: TokenSequence + ?Sized>(
        &self,
        predicates: &PredicateSession<'_>,
        candidate: &Candidate,
        tokens: &S,
        basic_observation_usable: &mut Option<bool>,
        counts: &mut Vec<GraphBinding>,
    ) -> bool {
        self.relations.iter().all(|relation| {
            let Some((head_start, _)) = candidate.slots[relation.head.index()] else {
                return false;
            };
            match &relation.target {
                RuntimeRelationTarget::Captured {
                    capture: dependent,
                    polarity,
                } => {
                    let Some((dependent_start, _)) = candidate.slots[dependent.index()] else {
                        return false;
                    };
                    if *polarity == RelationPolarity::Negative
                        && !*basic_observation_usable.get_or_insert_with(|| {
                            dependency_observation_is_usable(relation, tokens)
                        })
                    {
                        return false;
                    }
                    let exists =
                        relation_matches_token(relation, tokens, dependent_start, head_start);
                    match polarity {
                        RelationPolarity::Positive => exists,
                        RelationPolarity::Negative => !exists,
                    }
                }
                RuntimeRelationTarget::Anonymous(polarity) => {
                    if !dependency_observation_is_usable(relation, tokens) {
                        return false;
                    }
                    let exists = (0..tokens.len()).any(|dependent_start| {
                        relation_matches_token(relation, tokens, dependent_start, head_start)
                    });
                    match polarity {
                        RelationPolarity::Positive => exists,
                        RelationPolarity::Negative => !exists,
                    }
                }
                RuntimeRelationTarget::Predicate {
                    requirement,
                    predicates: target_predicates,
                } => {
                    let mut unknown = || {
                        if let DependentRequirement::Measure(name) = requirement {
                            counts.push(GraphBinding::Count {
                                name: name.clone(),
                                value: None,
                            });
                            true
                        } else {
                            false
                        }
                    };
                    if !*basic_observation_usable
                        .get_or_insert_with(|| dependency_observation_is_usable(relation, tokens))
                    {
                        return unknown();
                    }
                    let mut count = 0;
                    for dependent_start in 0..tokens.len() {
                        if !relation_matches_token(relation, tokens, dependent_start, head_start) {
                            continue;
                        }
                        let witness = target_predicates.iter().any(|(predicate, _)| {
                            predicates.matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(
                                *predicate,
                                tokens,
                                dependent_start,
                            )
                        });
                        if !witness
                            && *requirement != DependentRequirement::Exists
                            && target_predicates
                                .iter()
                                .flat_map(|(_, scalars)| scalars)
                                .any(|attribute| {
                                    tokens.value_locator(dependent_start, attribute).is_none()
                                })
                        {
                            return unknown();
                        }
                        if witness {
                            match requirement {
                                DependentRequirement::Exists => return true,
                                DependentRequirement::Absent => return false,
                                DependentRequirement::Count { .. }
                                | DependentRequirement::Measure(_) => count += 1,
                            }
                        }
                    }
                    if let Some(name) = requirement.binding() {
                        counts.push(GraphBinding::Count {
                            name: name.clone(),
                            value: Some(count),
                        });
                    }
                    match requirement {
                        DependentRequirement::Exists => false,
                        DependentRequirement::Absent | DependentRequirement::Measure(_) => true,
                        DependentRequirement::Count { min, max, .. } => {
                            count >= *min && max.is_none_or(|upper| count <= upper)
                        }
                    }
                }
            }
        })
    }

    /// The measures of one candidate, read from its own captures.
    fn measure<'a, S: TokenSequence + ?Sized>(
        &'a self,
        candidate: &Candidate,
        start: usize,
        observations: &mut measure::Observations<'a>,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        budget: &mut MatchBudget<'_>,
    ) -> Result<Vec<GraphBinding>, MatchResourceError> {
        budget.allocate(
            &self.definition.name,
            self.measures
                .iter()
                .map(|m| size_of::<GraphBinding>() + m.name.len())
                .sum(),
        )?;
        let mut bindings = Vec::with_capacity(self.measures.len());
        for m in &self.measures {
            observations.charge(
                m,
                candidate.position - start,
                tokens,
                budget,
                &self.definition.name,
            )?;
            let value = observations
                .observations(
                    m,
                    start..candidate.position,
                    |id| candidate.slots[id.index()].map(|slot| slot.0),
                    predicates,
                    tokens,
                )
                .map_or_else(|missing| missing, |values| values.reduce(m.reducer));
            bindings.push(GraphBinding::Measure {
                name: m.name.clone(),
                value,
            });
        }
        Ok(bindings)
    }

    fn enhanced_assignments<S: TokenSequence + ?Sized>(
        &self,
        budget: &mut MatchBudget<'_>,
        candidate: &Candidate,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
    ) -> Result<Vec<GraphAssignment>, MatchResourceError> {
        if self.enhanced_relations.is_empty() {
            let assignment = GraphAssignment::default();
            return Ok(self
                .node_constraints_hold(candidate, tokens, &assignment)
                .then_some(assignment)
                .into_iter()
                .collect());
        }
        if graph.is_none() && self.has_enhanced_relations() {
            return Ok(Vec::new());
        }
        let mut assignments = enhanced_assignments_from(
            budget,
            self.definition.name.as_str(),
            &self.enhanced_relations,
            0,
            candidate,
            tokens,
            graph,
            &GraphAssignment::default(),
            &|partial| {
                #[cfg(test)]
                if tests::UNPRUNED_ORACLE.get() {
                    return true;
                }
                basic_binders_are_distinct(&self.enhanced_relations, candidate, partial)
                    && self.partial_order_holds(candidate, tokens, partial)
            },
        )?;
        assignments.retain(|assignment| {
            basic_binders_are_distinct(&self.enhanced_relations, candidate, assignment)
                && self.node_constraints_hold(candidate, tokens, assignment)
        });
        let mut keyed = assignments
            .into_iter()
            .map(|assignment| {
                let graph_bytes = self.public_graph_bytes(budget, &assignment, tokens, graph)?;
                budget.allocate(self.definition.name.as_str(), graph_bytes)?;
                Ok((
                    self.public_graph_bindings(&assignment, tokens, graph),
                    assignment,
                ))
            })
            .collect::<Result<Vec<_>, MatchResourceError>>()?;
        keyed.sort_by(|(left, _), (right, _)| left.cmp(right));
        keyed.dedup_by(|(left, _), (right, _)| left == right);
        Ok(keyed
            .into_iter()
            .map(|(_, assignment)| assignment)
            .collect())
    }

    fn node_constraints_hold<S: TokenSequence + ?Sized>(
        &self,
        candidate: &Candidate,
        tokens: &S,
        assignment: &GraphAssignment,
    ) -> bool {
        self.node_constraints.iter().all(|order| {
            if let NodeComparison::Attributes { keys, equal } = &order.comparison {
                let value = |index: usize| {
                    let EnhancedNodeId::Word { token_index } = enhanced_endpoint_assignment(
                        &order.operands[index],
                        candidate,
                        tokens,
                        assignment,
                    )?
                    else {
                        return None;
                    };
                    tokens.scalar_key(token_index, &keys[index])
                };
                return value(0)
                    .zip(value(1))
                    .is_some_and(|(left, right)| (left == right) == *equal);
            }
            let nodes = order
                .operands
                .iter()
                .map(|operand| {
                    enhanced_endpoint_assignment(operand, candidate, tokens, assignment)
                        .map(EnhancedNodeId::source_order_key)
                })
                .collect::<Option<Vec<_>>>();
            nodes.is_some_and(|nodes| nodes.is_sorted_by(|before, after| before < after))
        })
    }

    fn partial_order_holds<S: TokenSequence + ?Sized>(
        &self,
        candidate: &Candidate,
        tokens: &S,
        assignment: &GraphAssignment,
    ) -> bool {
        self.node_constraints.iter().all(|order| {
            if !matches!(order.comparison, NodeComparison::SourceOrder) {
                return true;
            }
            order
                .operands
                .iter()
                .filter_map(|operand| {
                    enhanced_endpoint_assignment(operand, candidate, tokens, assignment)
                        .map(EnhancedNodeId::source_order_key)
                })
                .is_sorted_by(|before, after| before < after)
        })
    }

    pub(crate) fn compared_attributes(&self) -> impl Iterator<Item = AttributeKey> + '_ {
        self.node_constraints
            .iter()
            .filter_map(|constraint| match &constraint.comparison {
                NodeComparison::Attributes { keys, .. } => Some(keys),
                NodeComparison::SourceOrder => None,
            })
            .flatten()
            .cloned()
            .chain(
                self.variable_attributes
                    .iter()
                    .map(|attribute| attribute.key().clone()),
            )
    }

    pub(crate) fn required_attributes(&self) -> impl Iterator<Item = AttributeKey> + '_ {
        let mut attributes = Vec::new();
        collect_attributes(&self.definition.expr, &mut attributes);
        if self
            .definition
            .annotation_constraints
            .iter()
            .any(BoundAnnotationConstraint::is_alternate)
        {
            attributes.push(AttributeKey::new("conllu.misc").expect("canonical MISC key"));
        }
        for m in &self.definition.measures {
            use crate::fsm::compiler::model::{MeasureSource, TreeLayer};
            if matches!(
                m.source,
                MeasureSource::Links { .. }
                    | MeasureSource::Tree(TreeLayer::Word | TreeLayer::Bunsetsu, _)
                    | MeasureSource::Depth(TreeLayer::Word | TreeLayer::Bunsetsu, _)
            ) {
                attributes.extend([dependency_head_key(), dependency_relation_key()]);
            }
            if let Some(test) = m.source.test() {
                attributes.extend(test.iter().flatten().map(|a| a.attr.clone()));
            }
        }
        // The edge attributes join the projection exactly as lookaround-only
        // attributes do — and this is also the bind-time admission rule: a
        // relation-bearing catalog cannot bind against a schema that lacks
        // them, which `SchemaBindError::MissingKeys` reports by name before
        // any matching begins.
        if !self.relations.is_empty() {
            attributes.push(dependency_head_key());
            attributes.push(dependency_relation_key());
            for relation in &self.definition.relations {
                if let RelationTarget::Predicate { predicates, .. } = &relation.target {
                    for predicate in predicates {
                        attributes.extend(predicate.iter().map(|atom| atom.attr.clone()));
                    }
                }
            }
        }
        if self.has_enhanced_relations() {
            attributes.push(enhanced_graph_key());
        }
        if self.has_basic_graph_relations() {
            attributes.push(dependency_head_key());
            attributes.push(dependency_relation_key());
        }
        if !self.enhanced_relations.is_empty() {
            for relation in &self.definition.enhanced_relations {
                for endpoint in [&relation.head, &relation.dependent] {
                    match endpoint {
                        ExecutionEnhancedEndpoint::Graph { predicates, .. } => {
                            for predicate in predicates {
                                attributes.extend(
                                    predicate
                                        .iter()
                                        .filter(|atom| {
                                            !matches!(atom.attr.as_str(), "node.kind" | "node.id")
                                        })
                                        .map(|atom| atom.attr.clone()),
                                );
                            }
                        }
                        ExecutionEnhancedEndpoint::BasicHead(_) => {
                            attributes.push(dependency_head_key());
                        }
                        ExecutionEnhancedEndpoint::Surface(_) => {}
                    }
                }
            }
        }
        attributes.into_iter().chain(self.compared_attributes())
    }

    pub(crate) fn has_basic_head_endpoints(&self) -> bool {
        self.definition.enhanced_relations.iter().any(|relation| {
            [&relation.head, &relation.dependent]
                .into_iter()
                .any(|endpoint| matches!(endpoint, ExecutionEnhancedEndpoint::BasicHead(_)))
        })
    }

    fn candidates<
        const TOKEN_SITE: usize,
        const PREVIOUS_SITE: usize,
        S: TokenSequence + ?Sized,
        A: AssertionLookup,
        V: ValueSearch,
    >(
        &self,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        start: usize,
        assertions: &mut A,
        variable: V,
    ) -> Vec<Candidate> {
        let initial = Candidate {
            position: start,
            slots: vec![None; self.captures.len() + usize::from(V::HAS_VALUES)],
            any_order_branches: Vec::new(),
        };
        evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
            &self.runtime,
            predicates,
            tokens,
            initial,
            assertions,
            variable,
        )
    }

    fn public_captures(
        &self,
        candidate: &Candidate,
        output: &OutputBudget,
    ) -> Result<Box<[Capture]>, MatchResourceError> {
        let count = self
            .captures
            .iter()
            .filter(|descriptor| candidate.slots[descriptor.id.index()].is_some())
            .count();
        output.reserve_buffer::<Capture>(count.saturating_mul(2))?;
        let heap_bytes = self
            .captures
            .iter()
            .filter(|descriptor| candidate.slots[descriptor.id.index()].is_some())
            .fold(0usize, |bytes, descriptor| {
                bytes
                    .saturating_add(compact_string_heap_bytes(&descriptor.name))
                    .saturating_add(compact_string_heap_bytes(&descriptor.path))
            });
        output.reserve(heap_bytes)?;
        let mut captures = Vec::with_capacity(count);
        for descriptor in &self.captures {
            if let Some((start, end)) = candidate.slots[descriptor.id.index()] {
                captures.push(Capture {
                    name: descriptor.name.clone(),
                    path: descriptor.path.clone(),
                    start,
                    end,
                });
            }
        }
        captures.sort_by_key(|capture| (capture.start, capture.end));
        Ok(captures.into_boxed_slice())
    }

    fn public_graph_bytes<S: TokenSequence + ?Sized>(
        &self,
        budget: &mut MatchBudget<'_>,
        assignment: &GraphAssignment,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
    ) -> Result<usize, MatchResourceError> {
        for node in assignment.nodes.values() {
            let probes = match node {
                EnhancedNodeId::Word { .. } => 10,
                EnhancedNodeId::Empty { .. } => graph
                    .map_or(0, |graph| graph.empty_nodes().len())
                    .saturating_mul(2)
                    .saturating_add(10),
            };
            budget.work(self.definition.name.as_str(), probes)?;
        }
        Ok(assignment
            .nodes
            .values()
            .fold(assignment.estimated_bytes(), |bytes, node| {
                let values = match node {
                    EnhancedNodeId::Word { token_index } => {
                        ["text", "lemma", "norm", "upos", "xpos"]
                            .into_iter()
                            .filter_map(|name| {
                                tokens.scalar_key(
                                    *token_index,
                                    &AttributeKey::new(name).expect("canonical graph key"),
                                )
                            })
                            .map(str::len)
                            .sum::<usize>()
                    }
                    EnhancedNodeId::Empty { .. } => graph
                        .and_then(|graph| {
                            graph.empty_nodes().iter().find(|empty| empty.id() == *node)
                        })
                        .map_or(0, |empty| {
                            [empty.form(), empty.lemma(), empty.upos(), empty.xpos()]
                                .into_iter()
                                .flatten()
                                .map(str::len)
                                .sum()
                        }),
                };
                bytes.saturating_add(1024).saturating_add(values)
            }))
    }

    fn public_graph_bindings<S: TokenSequence + ?Sized>(
        &self,
        assignment: &GraphAssignment,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
    ) -> Box<[GraphBinding]> {
        self.definition
            .graph_bindings
            .iter()
            .filter_map(|declaration| match declaration {
                ExecutionGraphBindingDecl::Node(name) => {
                    let node = *assignment.nodes.get(name)?;
                    Some(GraphBinding::Node {
                        name: name.clone(),
                        node,
                        attributes: graph_node_scalar_attributes(node, tokens, graph),
                    })
                }
                ExecutionGraphBindingDecl::Edge(name) => {
                    let (head, dependent, relation) = assignment.edges.get(name)?;
                    Some(GraphBinding::Edge {
                        name: name.clone(),
                        head: *head,
                        dependent: *dependent,
                        relation: relation.clone(),
                    })
                }
            })
            .chain(assignment.document.iter().cloned())
            .collect()
    }
}

fn span_matches(
    kind: &str,
    operand: &crate::fsm::compiler::model::SpanOperand,
    candidate: &Candidate,
    start: usize,
    span: &crate::token_match::SentenceSpan,
) -> bool {
    use crate::fsm::compiler::model::SpanPosition;
    let range = match operand.capture {
        Some(id) => candidate.slots[id.index()],
        None => Some((start, candidate.position)),
    };
    kind == span.kind.as_str()
        && operand.metadata_matches(span)
        && range.is_some_and(|(a, b)| match operand.position {
            SpanPosition::Inside => a < b && span.start <= a && b <= span.end,
            SpanPosition::Whole => (a, b) == (span.start, span.end),
            SpanPosition::Head => span.head == Some(a) && b - a == 1,
        })
}

fn dependency_observation_is_usable<S: TokenSequence + ?Sized>(
    relation: &RuntimeRelation,
    tokens: &S,
) -> bool {
    (0..tokens.len()).all(|index| {
        let Some(AttributeValueRef::Scalar(label)) =
            tokens.value_locator(index, &relation.relation_attribute)
        else {
            return false;
        };
        if label.is_empty() || label == "_" {
            return false;
        }
        let Some(AttributeValueRef::Scalar(head)) =
            tokens.value_locator(index, &relation.head_attribute)
        else {
            return false;
        };
        if head == "_" {
            return false;
        }
        head.parse::<usize>().is_ok_and(|head| head <= tokens.len())
    })
}

fn relation_matches_token<S: TokenSequence + ?Sized>(
    relation: &RuntimeRelation,
    tokens: &S,
    dependent_start: usize,
    head_start: usize,
) -> bool {
    let Some(AttributeValueRef::Scalar(label)) =
        tokens.value_locator(dependent_start, &relation.relation_attribute)
    else {
        return false;
    };
    let label_matches = match &relation.labels {
        RelationLabels::Any => true,
        RelationLabels::Listed(labels) => labels.iter().any(|candidate| candidate.matches(label)),
    };
    if !label_matches {
        return false;
    }
    let Some(AttributeValueRef::Scalar(head)) =
        tokens.value_locator(dependent_start, &relation.head_attribute)
    else {
        return false;
    };
    head.parse::<usize>()
        .is_ok_and(|head| head == head_start + 1)
}

pub(crate) fn dependency_head_key() -> AttributeKey {
    AttributeKey::new("dep.head").expect("dep.head is a canonical attribute key")
}

pub(crate) fn dependency_relation_key() -> AttributeKey {
    AttributeKey::new("dep.rel").expect("dep.rel is a canonical attribute key")
}

pub(crate) fn enhanced_graph_key() -> AttributeKey {
    AttributeKey::new("dep.enhanced").expect("dep.enhanced is a canonical attribute key")
}

fn compile_enhanced_endpoint(endpoint: &ExecutionEnhancedEndpoint) -> RuntimeEnhancedEndpoint {
    match endpoint {
        ExecutionEnhancedEndpoint::Surface(capture) => RuntimeEnhancedEndpoint::Surface(*capture),
        ExecutionEnhancedEndpoint::BasicHead(dependent) => RuntimeEnhancedEndpoint::BasicHead {
            dependent: *dependent,
            head_attribute: AttributeLocator::symbolic(dependency_head_key()),
        },
        ExecutionEnhancedEndpoint::Graph {
            name,
            predicates: tests,
        } => RuntimeEnhancedEndpoint::Graph {
            name: name.clone(),
            symbolic: tests.clone(),
            members: tests
                .iter()
                .map(|predicate| {
                    predicate
                        .iter()
                        .map(|atom| match &atom.value {
                            AttrValueType::OneOf(values) | AttrValueType::NotIn(values) => {
                                Some(Members::new(values))
                            }
                            _ => None,
                        })
                        .collect()
                })
                .collect(),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn enhanced_assignments_from<S: TokenSequence + ?Sized>(
    budget: &mut MatchBudget<'_>,
    pattern: &str,
    relations: &[RuntimeEnhancedRelation],
    index: usize,
    candidate: &Candidate,
    tokens: &S,
    graph: Option<&EnhancedGraph>,
    assignment: &GraphAssignment,
    admissible: &dyn Fn(&GraphAssignment) -> bool,
) -> Result<Vec<GraphAssignment>, MatchResourceError> {
    budget.output.check()?;
    if index > MAX_RELATION_DEPTH {
        return Err(MatchResourceError::Sentence {
            pattern: pattern.into(),
            resource: "graph relation depth",
            limit: MAX_RELATION_DEPTH,
        });
    }
    if index == relations.len() {
        if enhanced_negative_relations_hold(
            budget, pattern, relations, candidate, tokens, graph, assignment,
        )? {
            budget.assignment(pattern, assignment.estimated_bytes())?;
            return Ok(vec![assignment.clone()]);
        }
        return Ok(Vec::new());
    }
    let relation = &relations[index];
    if relation.polarity == RelationPolarity::Negative {
        return enhanced_assignments_from(
            budget,
            pattern,
            relations,
            index + 1,
            candidate,
            tokens,
            graph,
            assignment,
            admissible,
        );
    }
    let mut assignments = Vec::new();
    let mut visit = |budget: &mut MatchBudget,
                     head,
                     dependent,
                     label: Option<&str>|
     -> Result<(), MatchResourceError> {
        budget.allocate(pattern, assignment.estimated_bytes())?;
        let mut next = assignment.clone();
        if !enhanced_endpoint_accepts(
            budget,
            pattern,
            &relation.head,
            head,
            candidate,
            tokens,
            graph,
            &mut next.nodes,
        )? || !enhanced_endpoint_accepts(
            budget,
            pattern,
            &relation.dependent,
            dependent,
            candidate,
            tokens,
            graph,
            &mut next.nodes,
        )? {
            return Ok(());
        }
        if let (Some(name), Some(label)) = (&relation.edge, label) {
            let before = btree_storage_bytes::<
                compact_str::CompactString,
                (EnhancedNodeId, EnhancedNodeId, compact_str::CompactString),
            >(next.edges.len());
            let after =
                btree_storage_bytes::<
                    compact_str::CompactString,
                    (EnhancedNodeId, EnhancedNodeId, compact_str::CompactString),
                >(next.edges.len() + usize::from(!next.edges.contains_key(name)));
            budget.allocate(
                pattern,
                after
                    .saturating_sub(before)
                    .saturating_add(compact_string_heap_bytes(name))
                    .saturating_add(label.len()),
            )?;
            let value = (head, dependent, label.into());
            if next
                .edges
                .get(name)
                .is_some_and(|assigned| *assigned != value)
            {
                return Ok(());
            }
            next.edges.insert(name.clone(), value);
        }
        if !admissible(&next) {
            return Ok(());
        }
        assignments.extend(enhanced_assignments_from(
            budget,
            pattern,
            relations,
            index + 1,
            candidate,
            tokens,
            graph,
            &next,
            admissible,
        )?);
        Ok(())
    };
    if let Some(path) = relation.basic_path() {
        let bound_dependent =
            enhanced_endpoint_assignment(&relation.dependent, candidate, tokens, assignment);
        let range = match bound_dependent {
            Some(EnhancedNodeId::Word { token_index }) => token_index..token_index + 1,
            Some(EnhancedNodeId::Empty { .. }) => 0..0,
            None => 0..tokens.len(),
        };
        let bound_head =
            enhanced_endpoint_assignment(&relation.head, candidate, tokens, assignment);
        for token_index in range {
            let dependent = EnhancedNodeId::Word { token_index };
            basic_path_heads(
                budget,
                pattern,
                &path,
                tokens,
                token_index,
                |budget, head| {
                    let head = EnhancedNodeId::Word { token_index: head };
                    if bound_head.is_none_or(|bound| bound == head) {
                        visit(budget, head, dependent, None)?;
                    }
                    Ok(())
                },
            )?;
        }
    } else if relation.extent == RelationExtent::Path {
        if let Some(graph) = graph {
            let head = enhanced_endpoint_assignment(&relation.head, candidate, tokens, assignment);
            let dependent =
                enhanced_endpoint_assignment(&relation.dependent, candidate, tokens, assignment);
            if (head.is_none() && !matches!(relation.head, RuntimeEnhancedEndpoint::Graph { .. }))
                || (dependent.is_none()
                    && !matches!(relation.dependent, RuntimeEnhancedEndpoint::Graph { .. }))
            {
                return Ok(assignments);
            }
            enhanced_path_pairs(
                budget,
                pattern,
                graph,
                &relation.labels,
                head,
                dependent,
                |budget, head, dependent| visit(budget, head, dependent, None),
            )?;
        }
    } else {
        for edge in layer_edges(&relation.layer, tokens, graph) {
            budget.step(pattern)?;
            if let Some((head, dependent, label)) = edge
                && relation_label_matches(&relation.labels, label)
            {
                visit(budget, head, dependent, Some(label))?;
            }
        }
    }
    Ok(assignments)
}

#[allow(clippy::too_many_arguments)]
fn enhanced_path_pairs(
    budget: &mut MatchBudget<'_>,
    pattern: &str,
    graph: &EnhancedGraph,
    labels: &RelationLabels<RelationLabel>,
    head: Option<EnhancedNodeId>,
    dependent: Option<EnhancedNodeId>,
    mut visit: impl FnMut(
        &mut MatchBudget<'_>,
        EnhancedNodeId,
        EnhancedNodeId,
    ) -> Result<(), MatchResourceError>,
) -> Result<bool, MatchResourceError> {
    let reverse = head.is_none() && dependent.is_some();
    let start = head.or(dependent);
    let target = if reverse { None } else { dependent };
    let edge_count = graph.edges().len();
    budget.allocate(
        pattern,
        edge_count.saturating_mul(size_of::<(EnhancedNodeId, EnhancedNodeId)>()),
    )?;
    let mut adjacency = Vec::with_capacity(edge_count);
    for edge in graph.edges() {
        budget.step(pattern)?;
        if let EnhancedHead::Node(from) = edge.head()
            && relation_label_matches(labels, edge.relation())
        {
            let to = edge.dependent();
            adjacency.push(if reverse { (to, from) } else { (from, to) });
        }
    }
    let comparisons = adjacency.len().checked_ilog2().unwrap_or(0) as usize + 1;
    budget.work(pattern, adjacency.len().saturating_mul(comparisons))?;
    adjacency.sort_unstable();
    adjacency.dedup();
    if adjacency.is_empty() {
        return Ok(false);
    }

    budget.allocate(
        pattern,
        adjacency.len().saturating_mul(size_of::<EnhancedNodeId>()),
    )?;
    let mut pending = Vec::with_capacity(adjacency.len());
    let mut walk = |budget: &mut MatchBudget<'_>, origin| -> Result<bool, MatchResourceError> {
        let mut visited = BTreeSet::new();
        let mut found = false;
        pending.push(origin);
        while let Some(node) = pending.pop() {
            budget.work(pattern, comparisons)?;
            let first = adjacency.partition_point(|(from, _)| *from < node);
            for &(from, to) in &adjacency[first..] {
                budget.step(pattern)?;
                if from != node {
                    break;
                }
                if visited.contains(&to) {
                    continue;
                }
                let before = btree_storage_bytes::<EnhancedNodeId, ()>(visited.len());
                let after = btree_storage_bytes::<EnhancedNodeId, ()>(visited.len() + 1);
                budget.allocate(pattern, after.saturating_sub(before))?;
                visited.insert(to);
                if target.is_none_or(|target| target == to) {
                    let (head, dependent) = if reverse { (to, origin) } else { (origin, to) };
                    visit(budget, head, dependent)?;
                    if target.is_some() {
                        return Ok(true);
                    }
                    found = true;
                }
                pending.push(to);
            }
        }
        Ok(found)
    };
    if let Some(start) = start {
        return walk(budget, start);
    }
    let mut previous = None;
    let mut found = false;
    for &(origin, _) in &adjacency {
        if previous != Some(origin) {
            found |= walk(budget, origin)?;
            previous = Some(origin);
        }
    }
    Ok(found)
}

/// Visits matching ancestors only when this dependent has a fully observed chain to a root.
/// Returns false for an unusable chain, which also prevents a negative path match.
fn basic_path_heads<S: TokenSequence + ?Sized>(
    budget: &mut MatchBudget,
    pattern: &str,
    path: &BasicPath<'_>,
    tokens: &S,
    dependent: usize,
    mut visit: impl FnMut(&mut MatchBudget, usize) -> Result<(), MatchResourceError>,
) -> Result<bool, MatchResourceError> {
    let parent = |index| {
        let AttributeValueRef::Scalar(raw) = tokens.value_locator(index, path.head_attribute)?
        else {
            return None;
        };
        let id = raw.parse::<usize>().ok().filter(|id| *id <= tokens.len())?;
        let AttributeValueRef::Scalar(label) =
            tokens.value_locator(index, path.relation_attribute)?
        else {
            return None;
        };
        (!label.is_empty() && label != "_").then_some((id, label))
    };
    let mut word = dependent;
    let mut depth = 0;
    loop {
        budget.step(pattern)?;
        let Some((id, _)) = parent(word) else {
            return Ok(false);
        };
        if id == 0 {
            break;
        }
        depth += 1;
        if depth >= tokens.len() {
            return Ok(false);
        }
        word = id - 1;
    }
    word = dependent;
    for distance in 0..depth {
        budget.step(pattern)?;
        let (id, label) = parent(word).expect("validated immutable basic chain");
        word = id - 1;
        let (accept, more) = if let Some(last) = path.last.filter(|_| distance == 0) {
            let matches = relation_label_matches(last, label);
            (matches, matches)
        } else {
            (
                relation_label_matches(path.first, label),
                relation_label_matches(path.repeated, label),
            )
        };
        if accept {
            visit(budget, word)?;
        }
        if !more {
            break;
        }
    }
    Ok(true)
}

fn basic_binders_are_distinct(
    relations: &[RuntimeEnhancedRelation],
    candidate: &Candidate,
    assignment: &GraphAssignment,
) -> bool {
    let mut binders = BTreeSet::new();
    let mut surface = BTreeSet::new();
    for relation in relations
        .iter()
        .filter(|relation| matches!(relation.layer, RuntimeLayer::Basic { .. }))
    {
        for endpoint in [&relation.head, &relation.dependent] {
            match endpoint {
                RuntimeEnhancedEndpoint::Graph { name, .. } => {
                    binders.insert(name);
                }
                RuntimeEnhancedEndpoint::Surface(capture) => {
                    surface.extend(candidate.slots[capture.index()].map(|(start, _)| start));
                }
                RuntimeEnhancedEndpoint::BasicHead { .. } => {}
            }
        }
    }
    let mut occupied = surface
        .into_iter()
        .map(|token_index| EnhancedNodeId::Word { token_index })
        .collect::<BTreeSet<_>>();
    binders
        .into_iter()
        .filter_map(|name| assignment.nodes.get(name))
        .all(|node| occupied.insert(*node))
}

/// Yields one item per source row so the caller also charges skipped and root edges.
fn layer_edges<'a, S: TokenSequence + ?Sized>(
    layer: &'a RuntimeLayer,
    tokens: &'a S,
    graph: Option<&'a EnhancedGraph>,
) -> Box<dyn Iterator<Item = Option<(EnhancedNodeId, EnhancedNodeId, &'a str)>> + 'a> {
    match layer {
        RuntimeLayer::Basic {
            head_attribute,
            relation_attribute,
        } => Box::new((0..tokens.len()).map(|token_index| {
            let Some(AttributeValueRef::Scalar(head)) =
                tokens.value_locator(token_index, head_attribute)
            else {
                return None;
            };
            let head = head.parse::<usize>().ok()?;
            if !(1..=tokens.len()).contains(&head) {
                return None;
            }
            let Some(AttributeValueRef::Scalar(label)) =
                tokens.value_locator(token_index, relation_attribute)
            else {
                return None;
            };
            Some((
                EnhancedNodeId::Word {
                    token_index: head - 1,
                },
                EnhancedNodeId::Word { token_index },
                label,
            ))
        })),
        RuntimeLayer::Enhanced => Box::new(graph.into_iter().flat_map(EnhancedGraph::edges).map(
            |edge| match edge.head() {
                EnhancedHead::Node(head) => Some((head, edge.dependent(), edge.relation())),
                EnhancedHead::Root => None,
            },
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn enhanced_negative_relations_hold<S: TokenSequence + ?Sized>(
    budget: &mut MatchBudget<'_>,
    pattern: &str,
    relations: &[RuntimeEnhancedRelation],
    candidate: &Candidate,
    tokens: &S,
    graph: Option<&EnhancedGraph>,
    assignment: &GraphAssignment,
) -> Result<bool, MatchResourceError> {
    for relation in relations
        .iter()
        .filter(|relation| relation.polarity == RelationPolarity::Negative)
    {
        let Some(head) =
            enhanced_endpoint_assignment(&relation.head, candidate, tokens, assignment)
        else {
            return Ok(false);
        };
        let Some(dependent) =
            enhanced_endpoint_assignment(&relation.dependent, candidate, tokens, assignment)
        else {
            return Ok(false);
        };
        if let Some(path) = relation.basic_path() {
            let (
                EnhancedNodeId::Word { token_index: head },
                EnhancedNodeId::Word {
                    token_index: dependent,
                },
            ) = (head, dependent)
            else {
                return Ok(false);
            };
            let mut found = false;
            let observed =
                basic_path_heads(budget, pattern, &path, tokens, dependent, |_, ancestor| {
                    found |= ancestor == head;
                    Ok(())
                })?;
            if !observed || found {
                return Ok(false);
            }
            continue;
        }
        if relation.extent == RelationExtent::Path {
            let Some(graph) = graph else {
                return Ok(false);
            };
            if enhanced_path_pairs(
                budget,
                pattern,
                graph,
                &relation.labels,
                Some(head),
                Some(dependent),
                |_, _, _| Ok(()),
            )? {
                return Ok(false);
            }
            continue;
        }
        for edge in layer_edges(&relation.layer, tokens, graph) {
            budget.step(pattern)?;
            let Some((actual_head, actual_dependent, label)) = edge else {
                continue;
            };
            if actual_head == head
                && actual_dependent == dependent
                && relation_label_matches(&relation.labels, label)
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn enhanced_endpoint_assignment<S: TokenSequence + ?Sized>(
    endpoint: &RuntimeEnhancedEndpoint,
    candidate: &Candidate,
    tokens: &S,
    assignment: &GraphAssignment,
) -> Option<EnhancedNodeId> {
    match endpoint {
        RuntimeEnhancedEndpoint::Surface(capture) => candidate.slots[capture.index()]
            .and_then(|(start, end)| (end == start + 1).then_some(start))
            .map(|token_index| EnhancedNodeId::Word { token_index }),
        RuntimeEnhancedEndpoint::BasicHead {
            dependent,
            head_attribute,
        } => derived_basic_head(*dependent, head_attribute, candidate, tokens),
        RuntimeEnhancedEndpoint::Graph { name, .. } => assignment.nodes.get(name).copied(),
    }
}

fn relation_label_matches(labels: &RelationLabels<RelationLabel>, actual: &str) -> bool {
    match labels {
        RelationLabels::Any => true,
        RelationLabels::Listed(labels) => labels.iter().any(|label| label.matches(actual)),
    }
}

#[allow(clippy::too_many_arguments)]
fn enhanced_endpoint_accepts<S: TokenSequence + ?Sized>(
    budget: &mut MatchBudget<'_>,
    pattern: &str,
    endpoint: &RuntimeEnhancedEndpoint,
    node: EnhancedNodeId,
    candidate: &Candidate,
    tokens: &S,
    graph: Option<&EnhancedGraph>,
    assignments: &mut BTreeMap<compact_str::CompactString, EnhancedNodeId>,
) -> Result<bool, MatchResourceError> {
    Ok(match endpoint {
        RuntimeEnhancedEndpoint::Surface(capture) => {
            candidate.slots[capture.index()].is_some_and(|(start, end)| {
                end == start + 1 && node == EnhancedNodeId::Word { token_index: start }
            })
        }
        RuntimeEnhancedEndpoint::BasicHead {
            dependent,
            head_attribute,
        } => derived_basic_head(*dependent, head_attribute, candidate, tokens) == Some(node),
        RuntimeEnhancedEndpoint::Graph {
            name,
            symbolic,
            members,
        } => {
            if assignments
                .get(name)
                .is_some_and(|assigned| *assigned != node)
            {
                return Ok(false);
            }
            let mut matches = false;
            for (predicate, members) in symbolic.iter().zip(members) {
                if matches!(node, EnhancedNodeId::Empty { .. }) {
                    budget.work(pattern, graph.map_or(0, |graph| graph.empty_nodes().len()))?;
                }
                if graph_node_predicate_matches(node, tokens, graph, predicate, members) {
                    matches = true;
                    break;
                }
            }
            if matches && !assignments.contains_key(name) {
                let before = btree_storage_bytes::<compact_str::CompactString, EnhancedNodeId>(
                    assignments.len(),
                );
                let after = btree_storage_bytes::<compact_str::CompactString, EnhancedNodeId>(
                    assignments.len() + 1,
                );
                budget.allocate(
                    pattern,
                    after
                        .saturating_sub(before)
                        .saturating_add(compact_string_heap_bytes(name)),
                )?;
                assignments.insert(name.clone(), node);
            }
            matches
        }
    })
}

fn derived_basic_head<S: TokenSequence + ?Sized>(
    dependent: CaptureId,
    head_attribute: &AttributeLocator,
    candidate: &Candidate,
    tokens: &S,
) -> Option<EnhancedNodeId> {
    let (dependent_start, dependent_end) = candidate.slots[dependent.index()]?;
    if dependent_end != dependent_start + 1 {
        return None;
    }
    let AttributeValueRef::Scalar(head) = tokens.value_locator(dependent_start, head_attribute)?
    else {
        return None;
    };
    let one_based = head.parse::<usize>().ok()?;
    (1..=tokens.len())
        .contains(&one_based)
        .then(|| EnhancedNodeId::Word {
            token_index: one_based - 1,
        })
}

fn graph_node_predicate_matches<S: TokenSequence + ?Sized>(
    node: EnhancedNodeId,
    tokens: &S,
    graph: Option<&EnhancedGraph>,
    predicate: &TokenPredicate,
    members: &[Option<Members>],
) -> bool {
    let empty = match node {
        EnhancedNodeId::Word { .. } => None,
        EnhancedNodeId::Empty { .. } => {
            graph.and_then(|graph| graph.empty_nodes().iter().find(|empty| empty.id() == node))
        }
    };
    predicate.iter().zip(members).all(|(atom, members)| {
        let scalar_value_matches =
            |actual: &str, expected: &AttrValueType| match (expected, members) {
                (AttrValueType::OneOf(_), Some(members)) => members.contains(actual),
                (AttrValueType::NotIn(_), Some(members)) => !members.contains(actual),
                _ => scalar_value_matches(actual, expected),
            };
        let held = match atom.attr.as_str() {
            "node.kind" => {
                scalar_value_matches(if empty.is_some() { "empty" } else { "word" }, &atom.value)
            }
            "node.id" => scalar_value_matches(&node.spelling(), &atom.value),
            key => match node {
                EnhancedNodeId::Word { token_index } => tokens
                    .value_key(token_index, &atom.attr)
                    .is_some_and(|actual| match actual {
                        AttributeValueRef::Scalar(actual) => {
                            scalar_value_matches(actual, &atom.value)
                        }
                        AttributeValueRef::StringSet(_) => {
                            attribute_value_matches(actual, &atom.value)
                        }
                    }),
                EnhancedNodeId::Empty { .. } => empty.is_some_and(|empty| match key {
                    "text" => empty.form().is_some_and(|actual| {
                        scalar_value_matches(&crate::analysis::text_key(actual), &atom.value)
                    }),
                    "surface" => empty
                        .form()
                        .is_some_and(|actual| scalar_value_matches(actual, &atom.value)),
                    "lemma" => empty
                        .lemma()
                        .is_some_and(|actual| scalar_value_matches(actual, &atom.value)),
                    "upos" => empty
                        .upos()
                        .is_some_and(|actual| scalar_value_matches(actual, &atom.value)),
                    "xpos" => empty
                        .xpos()
                        .is_some_and(|actual| scalar_value_matches(actual, &atom.value)),
                    "conllu.feats" => set_value_matches(empty.raw_features(), &atom.value),
                    "conllu.misc" => set_value_matches(empty.misc(), &atom.value),
                    key if key.starts_with("feat.") => empty
                        .feature_values(key.strip_prefix("feat.").expect("prefix checked"))
                        .is_some_and(|values| set_value_matches(values, &atom.value)),
                    _ => false,
                }),
            },
        };
        held != atom.complement
    })
}

fn attribute_value_matches(actual: AttributeValueRef<'_>, expected: &AttrValueType) -> bool {
    match actual {
        AttributeValueRef::Scalar(actual) => scalar_value_matches(actual, expected),
        AttributeValueRef::StringSet(actual) => set_value_matches(
            actual.iter().map(compact_str::CompactString::as_str),
            expected,
        ),
    }
}

fn scalar_value_matches(actual: &str, expected: &AttrValueType) -> bool {
    match expected {
        AttrValueType::Single(value) => actual == value,
        AttrValueType::OneOf(values) => values.iter().any(|value| actual == value),
        AttrValueType::NotIn(values) => values.iter().all(|value| actual != value),
        AttrValueType::Contains(value) => actual.contains(value.as_str()),
        AttrValueType::NotContains(value) => !actual.contains(value.as_str()),
        AttrValueType::Regex(regex) => regex.is_match(actual),
        AttrValueType::NotRegex(regex) => !regex.is_match(actual),
        AttrValueType::SetHas(_)
        | AttrValueType::SetHasAny(_)
        | AttrValueType::SetNotHas(_)
        | AttrValueType::SetNotHasAny(_) => false,
    }
}

fn set_value_matches<'a>(actual: impl Iterator<Item = &'a str>, expected: &AttrValueType) -> bool {
    let actual = actual.collect::<Vec<_>>();
    match expected {
        AttrValueType::SetHas(value) => actual.iter().any(|item| *item == value),
        AttrValueType::SetHasAny(values) => actual
            .iter()
            .any(|item| values.iter().any(|value| item == value)),
        AttrValueType::SetNotHas(value) => actual.iter().all(|item| *item != value),
        AttrValueType::SetNotHasAny(values) => actual
            .iter()
            .all(|item| values.iter().all(|value| item != value)),
        // Existential over entries, mirroring `has`/`not has` above: an
        // entry is a string, so a containment or regex test has an answer
        // about it.
        AttrValueType::Contains(needle) => actual.iter().any(|item| item.contains(needle.as_str())),
        AttrValueType::NotContains(needle) => {
            actual.iter().all(|item| !item.contains(needle.as_str()))
        }
        AttrValueType::Regex(regex) => actual.iter().any(|item| regex.is_match(item)),
        AttrValueType::NotRegex(regex) => actual.iter().all(|item| !regex.is_match(item)),
        AttrValueType::Single(_) | AttrValueType::OneOf(_) | AttrValueType::NotIn(_) => false,
    }
}

fn graph_node_scalar_attributes<S: TokenSequence + ?Sized>(
    node: EnhancedNodeId,
    tokens: &S,
    graph: Option<&EnhancedGraph>,
) -> Box<[GraphNodeAttribute]> {
    const SCALARS: [&str; 5] = ["text", "lemma", "norm", "upos", "xpos"];
    let mut attributes = Vec::new();
    attributes.push(GraphNodeAttribute {
        name: AttributeKey::new("node.kind").expect("node.kind is canonical"),
        value: match node {
            EnhancedNodeId::Word { .. } => "word".into(),
            EnhancedNodeId::Empty { .. } => "empty".into(),
        },
    });
    attributes.push(GraphNodeAttribute {
        name: AttributeKey::new("node.id").expect("node.id is canonical"),
        value: node.spelling().into(),
    });
    match node {
        EnhancedNodeId::Word { token_index } => {
            for spelling in SCALARS {
                let key = AttributeKey::new(spelling).expect("canonical graph scalar key");
                if let Some(value) = tokens.scalar_key(token_index, &key) {
                    attributes.push(GraphNodeAttribute {
                        name: key,
                        value: value.into(),
                    });
                }
            }
        }
        EnhancedNodeId::Empty { .. } => {
            let Some(empty) =
                graph.and_then(|graph| graph.empty_nodes().iter().find(|empty| empty.id() == node))
            else {
                return Box::default();
            };
            let text = empty.form().map(crate::analysis::text_key);
            for (spelling, value) in [
                ("text", text.as_deref()),
                ("lemma", empty.lemma()),
                ("upos", empty.upos()),
                ("xpos", empty.xpos()),
            ] {
                if let Some(value) = value {
                    attributes.push(GraphNodeAttribute {
                        name: AttributeKey::new(spelling).expect("canonical graph scalar key"),
                        value: value.into(),
                    });
                }
            }
        }
    }
    attributes.into_boxed_slice()
}

fn count_capture_assignments(
    expr: &ExecutionExpr,
    repeated: bool,
    counts: &mut BTreeMap<CaptureId, usize>,
) {
    let nodes = expr.descendants_with(repeated, |node, repeated| {
        *repeated
            || matches!(node, ExecutionExpr::Repeat { max, .. } if max.is_none_or(|max| max > 1))
    });
    for (node, repeated) in nodes {
        if let ExecutionExpr::Capture { id, .. } = node {
            *counts.entry(*id).or_default() += if repeated { 2 } else { 1 };
        }
    }
}

fn compile_runtime(
    expr: &ExecutionExpr,
    predicates: &mut PredicateCatalog,
    relations: &[RuntimeRelation],
    assignments: &BTreeMap<CaptureId, usize>,
    variable_attributes: &mut Vec<AttributeLocator>,
) -> RuntimeExpr {
    match expr {
        ExecutionExpr::Token(predicate) => RuntimeExpr::Token(predicates.intern(predicate)),
        ExecutionExpr::ValueTest {
            predicate,
            attribute,
            ..
        } => {
            let index = variable_attributes
                .iter()
                .position(|locator| locator.key() == attribute)
                .unwrap_or_else(|| {
                    let index = variable_attributes.len();
                    variable_attributes.push(AttributeLocator::symbolic(attribute.clone()));
                    index
                });
            RuntimeExpr::ValueTest {
                predicate: predicates.intern(predicate),
                attribute: index,
            }
        }
        ExecutionExpr::Assertion(assertion) => {
            RuntimeExpr::Assertion(predicates.intern_position_assertion(assertion))
        }
        ExecutionExpr::Sequence(children) => RuntimeExpr::Sequence(
            children
                .iter()
                .map(|child| {
                    compile_runtime(
                        child,
                        predicates,
                        relations,
                        assignments,
                        variable_attributes,
                    )
                })
                .collect(),
        ),
        ExecutionExpr::Alternation(children) => RuntimeExpr::Alternation(
            children
                .iter()
                .map(|child| {
                    compile_runtime(
                        child,
                        predicates,
                        relations,
                        assignments,
                        variable_attributes,
                    )
                })
                .collect(),
        ),
        ExecutionExpr::Intersection { operands, .. } => RuntimeExpr::Intersection(
            operands
                .iter()
                .map(|operand| {
                    compile_runtime(
                        operand,
                        predicates,
                        relations,
                        assignments,
                        variable_attributes,
                    )
                })
                .collect(),
        ),
        ExecutionExpr::AnyOrder { operands, .. } => RuntimeExpr::AnyOrder(
            operands
                .iter()
                .map(|operand| {
                    compile_runtime(
                        operand,
                        predicates,
                        relations,
                        assignments,
                        variable_attributes,
                    )
                })
                .collect(),
        ),
        ExecutionExpr::Repeat { expr, min, max } => RuntimeExpr::Repeat {
            expr: Box::new(compile_runtime(
                expr,
                predicates,
                relations,
                assignments,
                variable_attributes,
            )),
            min: *min,
            max: *max,
        },
        ExecutionExpr::Capture { id, expr, .. } => RuntimeExpr::Capture {
            id: *id,
            expr: Box::new(compile_runtime(
                expr,
                predicates,
                relations,
                assignments,
                variable_attributes,
            )),
            relations: relations
                .iter()
                .filter(|relation| {
                    let RuntimeRelationTarget::Captured {
                        capture: dependent,
                        polarity: RelationPolarity::Positive,
                    } = &relation.target
                    else {
                        return false;
                    };
                    (relation.head == *id || *dependent == *id)
                        && assignments.get(&relation.head) == Some(&1)
                        && assignments.get(dependent) == Some(&1)
                })
                .cloned()
                .collect(),
        },
        ExecutionExpr::SameAs {
            capture,
            projection,
            ..
        } => RuntimeExpr::SameAs {
            capture: *capture,
            projection: AttributeLocator::symbolic(projection.attribute().clone()),
        },
    }
}

struct ValueEvaluation<'a, 'output> {
    attributes: &'a [AttributeLocator],
    pattern: &'a str,
    budget: &'a mut MatchBudget<'output>,
    error: Option<MatchResourceError>,
}

fn match_value_test<S: TokenSequence + ?Sized>(
    tokens: &S,
    slots: &mut [Option<(usize, usize)>],
    attributes: &[AttributeLocator],
    position: usize,
    attribute: usize,
) -> bool {
    let Some(AttributeValueRef::Scalar(value)) =
        tokens.value_locator(position, &attributes[attribute])
    else {
        return false;
    };
    let bound = slots.last_mut().expect("the candidate has a value slot");
    if let Some((bound_position, bound_attribute)) = *bound {
        tokens.value_locator(bound_position, &attributes[bound_attribute])
            == Some(AttributeValueRef::Scalar(value))
    } else {
        *bound = Some((position, attribute));
        true
    }
}

// The evaluator takes its search state by value so the ordinary path's unit
// state occupies no argument. The binding path reborrows its budget for each
// recursive call.
trait ValueSearch {
    const HAS_VALUES: bool;
    type Reborrow<'a>: ValueSearch
    where
        Self: 'a;

    fn reborrow(&mut self) -> Self::Reborrow<'_>;
    fn charge(&mut self, candidate: &Candidate, count: usize) -> bool;
    fn matches<S: TokenSequence + ?Sized>(
        &self,
        tokens: &S,
        slots: &mut [Option<(usize, usize)>],
        position: usize,
        attribute: usize,
    ) -> bool;
}

impl ValueSearch for () {
    const HAS_VALUES: bool = false;
    type Reborrow<'a> = Self;

    fn reborrow(&mut self) -> Self {}

    fn charge(&mut self, _candidate: &Candidate, _count: usize) -> bool {
        true
    }

    fn matches<S: TokenSequence + ?Sized>(
        &self,
        _tokens: &S,
        _slots: &mut [Option<(usize, usize)>],
        _position: usize,
        _attribute: usize,
    ) -> bool {
        false
    }
}

impl<'context, 'output> ValueSearch for &mut ValueEvaluation<'context, 'output> {
    const HAS_VALUES: bool = true;
    type Reborrow<'a>
        = &'a mut ValueEvaluation<'context, 'output>
    where
        Self: 'a;

    fn reborrow(&mut self) -> Self::Reborrow<'_> {
        self
    }

    fn charge(&mut self, candidate: &Candidate, count: usize) -> bool {
        if self.error.is_some() {
            return false;
        }
        let bytes = size_of::<Candidate>()
            .saturating_add(std::mem::size_of_val(candidate.slots.as_slice()))
            .saturating_mul(count);
        let outcome = self.budget.value_search(self.pattern, count, bytes);
        self.error = outcome.err();
        self.error.is_none()
    }

    fn matches<S: TokenSequence + ?Sized>(
        &self,
        tokens: &S,
        slots: &mut [Option<(usize, usize)>],
        position: usize,
        attribute: usize,
    ) -> bool {
        match_value_test(tokens, slots, self.attributes, position, attribute)
    }
}

fn evaluate<
    const TOKEN_SITE: usize,
    const PREVIOUS_SITE: usize,
    S: TokenSequence + ?Sized,
    A: AssertionLookup,
    V: ValueSearch,
>(
    expr: &RuntimeExpr,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    candidate: Candidate,
    assertions: &mut A,
    mut variable: V,
) -> Vec<Candidate> {
    if !variable.charge(&candidate, 1) {
        return Vec::new();
    }
    let result = match expr {
        RuntimeExpr::Token(predicate) => (candidate.position < tokens.len()
            && predicates.matches_at_site::<TOKEN_SITE, _>(*predicate, tokens, candidate.position))
        .then(|| Candidate {
            position: candidate.position + 1,
            ..candidate
        })
        .into_iter()
        .collect(),
        RuntimeExpr::ValueTest {
            predicate,
            attribute,
        } => {
            if !V::HAS_VALUES {
                return Vec::new();
            }
            let mut candidate = candidate;
            let position = candidate.position;
            if position < tokens.len()
                && predicates.matches_at_site::<TOKEN_SITE, _>(*predicate, tokens, position)
                && variable.matches(tokens, &mut candidate.slots, position, *attribute)
            {
                candidate.position += 1;
                vec![candidate]
            } else {
                Vec::new()
            }
        }
        RuntimeExpr::Assertion(assertion) => assertion_matches::<PREVIOUS_SITE, _, _>(
            assertion,
            predicates,
            tokens,
            candidate.position,
            assertions,
        )
        .then_some(candidate)
        .into_iter()
        .collect(),
        RuntimeExpr::Sequence(expressions) => {
            let mut candidates = vec![candidate];
            for expression in expressions {
                if let RuntimeExpr::Token(predicate) = expression {
                    if V::HAS_VALUES
                        && candidates
                            .first()
                            .is_some_and(|candidate| !variable.charge(candidate, candidates.len()))
                    {
                        return Vec::new();
                    }
                    candidates.retain_mut(|candidate| {
                        let matched = candidate.position < tokens.len()
                            && predicates.matches_at_site::<TOKEN_SITE, _>(
                                *predicate,
                                tokens,
                                candidate.position,
                            );
                        #[cfg(feature = "bench-instrumentation")]
                        predicates.record_candidates(usize::from(matched), usize::from(matched));
                        candidate.position += usize::from(matched);
                        matched
                    });
                } else {
                    candidates = match <[Candidate; 1]>::try_from(candidates) {
                        Ok([candidate]) => evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                            expression,
                            predicates,
                            tokens,
                            candidate,
                            assertions,
                            variable.reborrow(),
                        ),
                        Err(candidates) => candidates
                            .into_iter()
                            .flat_map(|candidate| {
                                evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                                    expression,
                                    predicates,
                                    tokens,
                                    candidate,
                                    assertions,
                                    variable.reborrow(),
                                )
                            })
                            .collect(),
                    };
                }
                if candidates.is_empty() {
                    break;
                }
            }
            candidates
        }
        RuntimeExpr::Alternation(expressions) => expressions
            .iter()
            .flat_map(|expression| {
                evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                    expression,
                    predicates,
                    tokens,
                    candidate.clone(),
                    assertions,
                    variable.reborrow(),
                )
            })
            .collect(),
        RuntimeExpr::Intersection(operands) => {
            let (first, rest) = operands
                .split_first()
                .expect("the grammar gives an intersection at least two operands");
            let mut held = evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                first,
                predicates,
                tokens,
                candidate.clone(),
                assertions,
                variable.reborrow(),
            );
            for operand in rest {
                if held.is_empty() {
                    break;
                }
                let reachable = evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                    operand,
                    predicates,
                    tokens,
                    candidate.clone(),
                    assertions,
                    variable.reborrow(),
                )
                .into_iter()
                .map(|other| other.position)
                .collect::<BTreeSet<_>>();
                held.retain(|next| reachable.contains(&next.position));
            }
            held
        }
        RuntimeExpr::AnyOrder(operands) => {
            let mut found = Vec::new();
            for first in 0..operands.len() {
                let remaining = (0..operands.len())
                    .filter(|index| *index != first)
                    .collect::<Vec<_>>();
                for next in evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                    &operands[first],
                    predicates,
                    tokens,
                    candidate.clone(),
                    assertions,
                    variable.reborrow(),
                ) {
                    let order = vec![first];
                    found.extend(
                        evaluate_any_order_tail::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                            operands,
                            &remaining,
                            &order,
                            predicates,
                            tokens,
                            next,
                            assertions,
                            variable.reborrow(),
                        ),
                    );
                }
            }
            found
        }
        RuntimeExpr::Repeat { expr, min, max } => repeat::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
            expr,
            *min,
            *max,
            predicates,
            tokens,
            candidate,
            assertions,
            variable.reborrow(),
        ),
        RuntimeExpr::Capture {
            id,
            expr,
            relations,
        } => {
            let start = candidate.position;
            let mut captured = evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                expr,
                predicates,
                tokens,
                candidate,
                assertions,
                variable.reborrow(),
            );
            captured.retain_mut(|candidate| {
                candidate.slots[id.index()] = Some((start, candidate.position));
                relations.iter().all(|relation| {
                    let RuntimeRelationTarget::Captured {
                        capture: dependent,
                        polarity: RelationPolarity::Positive,
                    } = &relation.target
                    else {
                        return true;
                    };
                    match (
                        candidate.slots[relation.head.index()],
                        candidate.slots[dependent.index()],
                    ) {
                        (Some((head, _)), Some((dependent, _))) => {
                            relation_matches_token(relation, tokens, dependent, head)
                        }
                        _ => true,
                    }
                })
            });
            captured
        }
        RuntimeExpr::SameAs {
            capture,
            projection,
            ..
        } => {
            let Some((captured_start, captured_end)) = candidate.slots[capture.index()] else {
                return Vec::new();
            };
            let width = captured_end - captured_start;
            let Some(end) = candidate.position.checked_add(width) else {
                return Vec::new();
            };
            if end > tokens.len()
                || !spans_equal(
                    tokens,
                    captured_start,
                    candidate.position,
                    width,
                    projection,
                )
            {
                Vec::new()
            } else {
                vec![Candidate {
                    position: end,
                    ..candidate
                }]
            }
        }
    };
    #[cfg(feature = "bench-instrumentation")]
    let produced = result.len();
    let result = deduplicate(result);
    #[cfg(feature = "bench-instrumentation")]
    predicates.record_candidates(produced, result.len());
    result
}

/// Places each remaining node after the previously consumed node, allowing an
/// arbitrary token gap. The first node is handled by `evaluate` at the
/// caller's exact start boundary, so the complete match has no implicit outer
/// gap and spans precisely from its earliest node to its latest.
fn evaluate_any_order_tail<
    const TOKEN_SITE: usize,
    const PREVIOUS_SITE: usize,
    S: TokenSequence + ?Sized,
    A: AssertionLookup,
    V: ValueSearch,
>(
    operands: &[RuntimeExpr],
    remaining: &[usize],
    order: &[usize],
    predicates: &PredicateSession<'_>,
    tokens: &S,
    candidate: Candidate,
    assertions: &mut A,
    mut variable: V,
) -> Vec<Candidate> {
    if remaining.is_empty() {
        let mut candidate = candidate;
        candidate.any_order_branches.push(order.into());
        return vec![candidate];
    }

    let mut found = Vec::new();
    for (choice, operand_index) in remaining.iter().copied().enumerate() {
        let mut next_remaining = remaining.to_vec();
        next_remaining.remove(choice);
        let mut next_order = order.to_vec();
        next_order.push(operand_index);
        // Mirrors the explicit spelling `operand []* operand`: the gap is
        // greedy, so equal-end candidates prefer the latest viable next node.
        for position in (candidate.position..tokens.len()).rev() {
            let placed = Candidate {
                position,
                slots: candidate.slots.clone(),
                any_order_branches: candidate.any_order_branches.clone(),
            };
            for next in evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                &operands[operand_index],
                predicates,
                tokens,
                placed,
                assertions,
                variable.reborrow(),
            ) {
                found.extend(
                    evaluate_any_order_tail::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                        operands,
                        &next_remaining,
                        &next_order,
                        predicates,
                        tokens,
                        next,
                        assertions,
                        variable.reborrow(),
                    ),
                );
            }
        }
    }
    found
}

fn repeat<
    const TOKEN_SITE: usize,
    const PREVIOUS_SITE: usize,
    S: TokenSequence + ?Sized,
    A: AssertionLookup,
    V: ValueSearch,
>(
    expr: &RuntimeExpr,
    min: usize,
    max: Option<usize>,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    initial: Candidate,
    assertions: &mut A,
    mut variable: V,
) -> Vec<Candidate> {
    let ceiling = max.unwrap_or(tokens.len().saturating_add(1));
    if let RuntimeExpr::Token(predicate) = expr {
        let mut count = 0;
        while count < ceiling
            && initial.position + count < tokens.len()
            && predicates.matches_at_site::<TOKEN_SITE, _>(
                *predicate,
                tokens,
                initial.position + count,
            )
        {
            if !variable.charge(&initial, 1) {
                return Vec::new();
            }
            count += 1;
        }
        #[cfg(feature = "bench-instrumentation")]
        predicates.record_candidates(count, count);
        return (min..=count)
            .rev()
            .map(|count| Candidate {
                position: initial.position + count,
                ..initial.clone()
            })
            .collect();
    }
    let mut levels = vec![vec![initial]];
    for _ in 0..ceiling {
        let next = levels
            .last()
            .expect("initial level exists")
            .iter()
            .cloned()
            .flat_map(|candidate| {
                let before = candidate.position;
                evaluate::<TOKEN_SITE, PREVIOUS_SITE, _, _, _>(
                    expr,
                    predicates,
                    tokens,
                    candidate,
                    assertions,
                    variable.reborrow(),
                )
                .into_iter()
                .filter(move |next| next.position > before)
            })
            .collect::<Vec<_>>();
        if next.is_empty() {
            break;
        }
        levels.push(next);
    }
    levels
        .into_iter()
        .enumerate()
        .rev()
        .filter(|(count, _)| *count >= min)
        .flat_map(|(_, candidates)| candidates)
        .collect()
}

// Keep the first candidate for each position and capture assignment, in
// input order. A later `where` or `same_as` can distinguish assignments at
// the same position.
fn deduplicate(candidates: Vec<Candidate>) -> Vec<Candidate> {
    if candidates.len() < 2
        || candidates
            .windows(2)
            .all(|pair| pair[0].position > pair[1].position)
    {
        return candidates;
    }
    let mut seen = BTreeSet::new();
    candidates
        .into_iter()
        .filter(|candidate| seen.insert((candidate.position, candidate.slots.clone())))
        .collect()
}

fn assertion_matches<const PREVIOUS_SITE: usize, S: TokenSequence + ?Sized, A: AssertionLookup>(
    assertion: &CompiledPositionAssertion,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    position: usize,
    assertions: &mut A,
) -> bool {
    match assertion {
        CompiledPositionAssertion::SentenceStart => position == 0,
        CompiledPositionAssertion::SentenceEnd => position == tokens.len(),
        CompiledPositionAssertion::PreviousToken(predicate) => {
            position.checked_sub(1).is_some_and(|index| {
                predicates.matches_at_site::<PREVIOUS_SITE, _>(*predicate, tokens, index)
            })
        }
        CompiledPositionAssertion::Lookaround(occurrence) => {
            assertions.holds(*occurrence, position)
        }
    }
}

fn spans_equal<S: TokenSequence + ?Sized>(
    tokens: &S,
    left: usize,
    right: usize,
    width: usize,
    projection: &AttributeLocator,
) -> bool {
    (0..width).all(|offset| {
        match (
            tokens.value_locator(left + offset, projection),
            tokens.value_locator(right + offset, projection),
        ) {
            (Some(left), Some(right)) => left == right,
            _ => false,
        }
    })
}

fn bind_runtime_attributes(expr: &mut RuntimeExpr, projection: &BoundProjection) {
    match expr {
        RuntimeExpr::Token(_) | RuntimeExpr::ValueTest { .. } | RuntimeExpr::Assertion(_) => {}
        RuntimeExpr::Sequence(children)
        | RuntimeExpr::Alternation(children)
        | RuntimeExpr::Intersection(children)
        | RuntimeExpr::AnyOrder(children) => {
            for child in children {
                bind_runtime_attributes(child, projection);
            }
        }
        RuntimeExpr::Repeat { expr, .. } => bind_runtime_attributes(expr, projection),
        RuntimeExpr::Capture {
            expr, relations, ..
        } => {
            bind_runtime_attributes(expr, projection);
            for relation in relations {
                for attribute in [
                    &mut relation.head_attribute,
                    &mut relation.relation_attribute,
                ] {
                    attribute.bind(
                        projection
                            .ordinal_for_key(attribute.key())
                            .expect("schema binding projected every relation key"),
                    );
                }
            }
        }
        RuntimeExpr::SameAs {
            projection: attribute,
            ..
        } => {
            // An unavailable `by` key stays unbound; `spans_equal` reads it as
            // absent on both spans and the equality never holds.
            if let Some(ordinal) = projection.ordinal_for_key(attribute.key()) {
                attribute.bind(ordinal);
            }
        }
    }
}

fn collect_captures(expr: &ExecutionExpr, captures: &mut Vec<CaptureDescriptor>) {
    captures.extend(expr.descendants().filter_map(|node| match node {
        ExecutionExpr::Capture { id, name, path, .. } => Some(CaptureDescriptor {
            id: *id,
            name: name.clone(),
            path: path.clone(),
        }),
        _ => None,
    }));
}

fn collect_attributes(expr: &ExecutionExpr, attributes: &mut Vec<AttributeKey>) {
    for node in expr.descendants() {
        if let ExecutionExpr::ValueTest { attribute, .. } = node {
            attributes.push(attribute.clone());
        }
        match node {
            ExecutionExpr::ValueTest { predicate, .. }
            | ExecutionExpr::Token(predicate)
            | ExecutionExpr::Assertion(PositionAssertion::PreviousToken(predicate)) => {
                attributes.extend(predicate.iter().map(|value| value.attr.clone()));
            }
            ExecutionExpr::SameAs { projection, .. } => {
                attributes.push(projection.attribute().clone());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::execution::{BoundSentenceInput, EnhancedGraphInput};
    use crate::fsm::{CompileLimits, MatchResourceError, PatternSource, compile_catalog};
    use hegel::generators;
    use std::cell::Cell;
    use std::fmt::Write as _;

    thread_local! {
        pub(super) static UNPRUNED_ORACLE: Cell<bool> = const { Cell::new(false) };
    }

    #[test]
    fn dependency_gaps_keep_the_latest_capture_with_the_same_end() {
        let source = r"
            pattern crossing := (?<h1> [text=a]) []* (?<h2> [text=b]) []*
                (?<d1> [upos=NOUN]) []* (?<d2> [text=e])
                where $h1 -[obj]-> $d1, $h2 -[obj]-> $d2.
            pattern fork := any_order((?<h> [text=a]), (?<l> [text=c]), (?<r> [text=d]))
                where $h -[obj]-> $l, $h -[obj]-> $r.
        ";
        let sentence = concat!(
            "1\ta\ta\tVERB\t_\t_\t0\troot\t_\t_\n",
            "2\tb\tb\tVERB\t_\t_\t1\tconj\t_\t_\n",
            "3\tc\tc\tNOUN\t_\t_\t1\tobj\t_\t_\n",
            "4\td\td\tNOUN\t_\t_\t1\tobj\t_\t_\n",
            "5\te\te\tNOUN\t_\t_\t2\tobj\t_\t_\n",
            "6\tf\tf\tNOUN\t_\t_\t_\tdep\t_\t_\n\n",
        );
        let catalog = compile_catalog(
            PatternSource::named("dependency-gaps.lx", source),
            CompileLimits::default(),
        )
        .unwrap()
        .matcher;
        let bound = catalog
            .bind(&crate::corpus::conllu::token_schema())
            .unwrap();
        let read = crate::corpus::conllu::Reader::new(sentence.as_bytes(), "dependency-gaps")
            .next()
            .unwrap()
            .unwrap();
        let input = BoundSentenceInput::new(
            read.project(bound.projection()).unwrap(),
            EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
        );
        let directed = bound.find_matches_input(&input).unwrap();
        UNPRUNED_ORACLE.set(true);
        let surface = bound.find_matches_input(&input);
        UNPRUNED_ORACLE.set(false);
        assert_eq!(directed, surface.unwrap());
        assert_eq!(directed.len(), 2);
        let crossing = directed.iter().find(|m| m.pattern == "crossing").unwrap();
        assert_eq!((crossing.start, crossing.end), (0, 5));
        let d1 = crossing.captures.iter().find(|c| c.name == "d1").unwrap();
        assert_eq!((d1.start, d1.end), (3, 4));
    }

    #[hegel::test(test_cases = 240, derandomize = true)]
    fn dependency_catalogs_publish_the_surface_evaluator_matches(tc: hegel::TestCase) {
        let sentence = draw_sentence(&tc);
        tc.note(&sentence);
        let mut published = 0;
        for (name, source) in [
            (
                "ud-nonprojectivity.lx",
                include_str!("../../../../patterns/ud-nonprojectivity.lx"),
            ),
            (
                "ud-subtree-profile.lx",
                include_str!("../../../../patterns/ud-subtree-profile.lx"),
            ),
        ] {
            let compiled =
                compile_catalog(PatternSource::named(name, source), CompileLimits::default())
                    .unwrap()
                    .matcher;
            let bound = compiled
                .bind(&crate::corpus::conllu::token_schema())
                .unwrap();
            let read = crate::corpus::conllu::Reader::new(sentence.as_bytes(), name)
                .next()
                .unwrap()
                .unwrap();
            let input = BoundSentenceInput::new(
                read.project(bound.projection()).unwrap(),
                EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
            );
            let directed = bound.find_matches_input(&input).unwrap();
            published += directed.len();
            UNPRUNED_ORACLE.set(true);
            let surface = bound.find_matches_input(&input);
            UNPRUNED_ORACLE.set(false);
            assert_eq!(directed, surface.unwrap(), "{name}\n{sentence}");
        }
        tc.target(published as f64);
    }

    const DIRECTED_SHAPES: &str = r"
        pattern pair := (?<h> [upos=VERB]) []* (?<d> [upos=NOUN]) where $h -[obj]-> $d.
        pattern pair_any := any_order((?<h> []), (?<d> [upos=NOUN])) where $h -[obj|nmod]-> $d.
        pattern nested := (?<a> []) []* (?<b> []) []* (?<c> []) []* (?<d> [])
            where $a -[*]-> $d, $b -[*]-> $c.
        pattern star := any_order((?<h> []), (?<a> []), (?<b> []), (?<c> []))
            where $h -[obj]-> $a, $h -[*]-> $b, $h -[nmod]-> $c.
        pattern chain := any_order((?<a> []), (?<b> []), (?<c> []), (?<d> []))
            where $a -[*]-> $b, $b -[*]-> $c, $c -[*]-> $d.
    ";

    #[hegel::test(test_cases = 240, derandomize = true)]
    fn dependency_shapes_publish_the_surface_evaluator_matches(tc: hegel::TestCase) {
        let mut sentence = draw_sentence(&tc);
        // Replace one head with `_`, an index past the sentence, or the word's own index.
        if tc.draw(generators::booleans()) {
            let lines = sentence.lines().map(str::to_owned).collect::<Vec<_>>();
            let at = tc.draw(generators::integers::<usize>().max_value(lines.len() - 1));
            let head = tc.draw(generators::sampled_from(vec!["_", "99", "self"]));
            sentence = lines
                .iter()
                .enumerate()
                .map(|(index, line)| {
                    let mut fields = line.split('\t').collect::<Vec<_>>();
                    if index == at && !fields[0].contains('.') {
                        fields[6] = if head == "self" { fields[0] } else { head };
                        fields[8] = "_";
                    }
                    fields.join("\t") + "\n"
                })
                .collect();
        }
        tc.note(&sentence);
        let bound = compile_catalog(
            PatternSource::named("shapes.lx", DIRECTED_SHAPES),
            CompileLimits::default(),
        )
        .unwrap()
        .matcher
        .bind(&crate::corpus::conllu::token_schema())
        .unwrap();
        let Some(Ok(read)) =
            crate::corpus::conllu::Reader::new(sentence.as_bytes(), "shapes").next()
        else {
            tc.assume(false);
            return;
        };
        let input = BoundSentenceInput::new(
            read.project(bound.projection()).unwrap(),
            EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
        );
        let directed = bound.find_matches_input(&input).unwrap();
        UNPRUNED_ORACLE.set(true);
        let surface = bound.find_matches_input(&input);
        UNPRUNED_ORACLE.set(false);
        assert_eq!(directed, surface.unwrap(), "{sentence}");
        tc.target(directed.len() as f64);
    }

    const UPOS: [&str; 3] = ["VERB", "NOUN", "NOUN"];
    const LABELS: [&str; 3] = ["obj", "obj", "nmod"];

    fn draw_sentence(tc: &hegel::TestCase) -> String {
        let words = tc.draw(generators::integers::<usize>().min_value(3).max_value(8));
        let order = tc.draw(generators::permutations((0..words).collect::<Vec<_>>()));
        let mut heads = vec![0; words];
        for (position, &word) in order.iter().enumerate().skip(1) {
            let parent = if tc.draw(generators::booleans()) {
                0
            } else {
                tc.draw(generators::integers::<usize>().max_value(position - 1))
            };
            heads[word] = order[parent] + 1;
        }
        let labels = heads
            .iter()
            .map(|head| {
                if *head == 0 {
                    "root"
                } else {
                    tc.draw(generators::sampled_from(LABELS.to_vec()))
                }
            })
            .collect::<Vec<_>>();
        let empty = tc.draw(generators::booleans()).then(|| {
            let at = tc.draw(
                generators::integers::<usize>()
                    .min_value(1)
                    .max_value(words),
            );
            let head = tc.draw(
                generators::integers::<usize>()
                    .min_value(1)
                    .max_value(words),
            );
            let dependent = tc.draw(
                generators::integers::<usize>()
                    .min_value(1)
                    .max_value(words),
            );
            (at, head, dependent)
        });
        let mut sentence = String::new();
        for word in 1..=words {
            let mut deps = vec![(heads[word - 1].to_string(), labels[word - 1].to_owned())];
            if let Some((at, _, dependent)) = empty
                && dependent == word
            {
                deps.push((format!("{at}.1"), "nmod".to_owned()));
            }
            deps.sort_by_key(|(head, _)| {
                let (whole, fraction) = head.split_once('.').unwrap_or((head, "0"));
                (
                    whole.parse::<usize>().unwrap(),
                    fraction.parse::<usize>().unwrap(),
                )
            });
            let deps = deps
                .iter()
                .map(|(head, label)| format!("{head}:{label}"))
                .collect::<Vec<_>>()
                .join("|");
            let upos = tc.draw(generators::sampled_from(UPOS.to_vec()));
            writeln!(
                sentence,
                "{word}\tw\tw\t{upos}\t_\t_\t{}\t{}\t{deps}\t_",
                heads[word - 1],
                labels[word - 1],
            )
            .unwrap();
            if let Some((at, head, _)) = empty
                && at == word
            {
                writeln!(sentence, "{word}.1\te\te\tNOUN\t_\t_\t_\t_\t{head}:obj\t_").unwrap();
            }
        }
        sentence
    }

    fn draw_pattern(tc: &hegel::TestCase) -> String {
        let node_test = || tc.draw(generators::sampled_from(vec!["[upos=NOUN]", "[]", "[]"]));
        let binders = tc.draw(generators::integers::<usize>().min_value(1).max_value(4));
        let mut nodes = vec!["v".to_owned()];
        let mut clauses = Vec::new();
        for binder in 1..=binders {
            let anchor = if tc.draw(generators::booleans()) {
                nodes[0].clone()
            } else {
                tc.draw(generators::sampled_from(nodes.clone()))
            };
            let name = format!("b{binder}");
            let test = node_test();
            let labels = tc.draw(generators::sampled_from(vec!["obj", "*", "*", "obj|nmod"]));
            let bracket = if tc.draw(generators::integers::<u8>().max_value(2)) == 0 {
                let edge = if tc.draw(generators::booleans()) {
                    format!(" as $e{binder}")
                } else {
                    String::new()
                };
                format!("enhanced {labels}{edge}")
            } else {
                labels.to_owned()
            };
            clauses.push(if tc.draw(generators::integers::<u8>().max_value(3)) > 0 {
                format!("${anchor} -[{bracket}]-> (?<{name}> {test})")
            } else {
                format!("(?<{name}> {test}) -[{bracket}]-> ${anchor}")
            });
            nodes.push(name);
        }
        if tc.draw(generators::integers::<u8>().max_value(3)) == 0 {
            let pair = tc.draw(generators::permutations(nodes.clone()));
            let labels = tc.draw(generators::sampled_from(vec!["obj", "nmod", "*"]));
            clauses.push(format!(
                "not ${} -[enhanced {labels}]-> ${}",
                pair[0], pair[1]
            ));
        }
        for _ in 0..tc.draw(generators::integers::<usize>().max_value(2)) {
            let chain = tc.draw(generators::permutations(nodes.clone()));
            let length = tc.draw(
                generators::integers::<usize>()
                    .min_value(2)
                    .max_value(chain.len().min(3)),
            );
            clauses.push(
                chain[..length]
                    .iter()
                    .map(|node| format!("${node}"))
                    .collect::<Vec<_>>()
                    .join(" < "),
            );
        }
        format!(
            "pattern p := (?<v> {}) where {}.",
            node_test(),
            clauses.join(", ")
        )
    }

    fn graph_fixture(
        words: usize,
        binders: usize,
    ) -> (crate::fsm::BoundCatalog, BoundSentenceInput) {
        let clauses = (0..binders)
            .map(|index| format!("$v -[*]-> (?<b{index}> [])"))
            .collect::<Vec<_>>()
            .join(", ");
        graph_fixture_with_clauses(words, &clauses)
    }

    fn graph_fixture_with_clauses(
        words: usize,
        clauses: &str,
    ) -> (crate::fsm::BoundCatalog, BoundSentenceInput) {
        let compiled = compile_catalog(
            PatternSource::named(
                "budget.lx",
                &format!("pattern p := (?<v> [upos=VERB]) where {clauses}."),
            ),
            CompileLimits::default(),
        )
        .unwrap()
        .matcher;
        let bound = compiled
            .bind(&crate::corpus::conllu::token_schema())
            .unwrap();
        let mut sentence = String::from("1\tv\tv\tVERB\t_\t_\t0\troot\t_\t_\n");
        for index in 2..=words {
            writeln!(sentence, "{index}\tn\tn\tNOUN\t_\t_\t1\tobj\t_\t_").unwrap();
        }
        sentence.push('\n');
        let read = crate::corpus::conllu::Reader::new(sentence.as_bytes(), "budget")
            .next()
            .unwrap()
            .unwrap();
        let input = BoundSentenceInput::new(
            read.project(bound.projection()).unwrap(),
            EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
        );
        (bound, input)
    }

    const GRAPH_BATCH_SENTENCES: usize = 8;

    #[test]
    fn output_limited_graph_batches_are_rejected_and_retried() {
        let module = module_path!().split_once("::").unwrap().1;
        let worker = format!("{module}::exercise_graph_batch_output_budget");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env(
                crate::test_scale::ScaleKnob::MatchOutputBytes.variable(),
                (64 * 1024).to_string(),
            )
            .args(["--ignored", "--exact", &worker])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    #[ignore = "subprocess with an isolated match-output budget"]
    fn exercise_graph_batch_output_budget() {
        let (bound, input) =
            graph_fixture_with_clauses(5, "$v -[obj]-> (?<a> []), $v -[obj]-> (?<b> []), $a < $b");
        let expected = bound.find_matches_input(&input).unwrap();
        assert_eq!(expected.len(), 6);
        assert_graph_batch_rejects_output(&bound, &input, &expected);
        assert_executor_retries_graph_batch(&bound, &input, &expected);
    }

    fn assert_graph_batch_rejects_output(
        bound: &crate::fsm::BoundCatalog,
        input: &BoundSentenceInput,
        expected: &[crate::fsm::Match],
    ) {
        for threads in [1, 4] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap();
            let small = crate::fsm::BoundSentenceMatcher::new(bound)
                .match_all(&pool, &[input.clone(), input.clone()])
                .unwrap();
            assert_eq!(small, vec![expected.to_vec(), expected.to_vec()]);
            let large = crate::fsm::BoundSentenceMatcher::new(bound)
                .match_all(&pool, &vec![input.clone(); GRAPH_BATCH_SENTENCES]);
            assert!(
                matches!(
                    large,
                    Err(crate::fsm::BoundExecutionError::Resource(
                        MatchResourceError::BatchOutput { .. }
                    ))
                ),
                "aggregate output must exceed the matching batch budget"
            );
            let fresh = crate::fsm::BoundSentenceMatcher::new(bound)
                .match_all(&pool, std::slice::from_ref(input))
                .unwrap();
            assert_eq!(fresh, vec![expected.to_vec()]);
        }
    }

    fn assert_executor_retries_graph_batch(
        bound: &crate::fsm::BoundCatalog,
        input: &BoundSentenceInput,
        expected: &[crate::fsm::Match],
    ) {
        use crate::execution::{
            AnalysisBinding, CancellationFlag, ExecutionBatch, ExecutionError, ExecutionLimits,
            ExecutionRun, ExecutionSentence, MatchSink, PolicySelection, SentenceAdmission,
            SentenceBatchSource, SentenceLocation, SinkControl, execute_analyzed,
        };
        struct Source(Option<ExecutionBatch>);
        impl SentenceBatchSource for Source {
            fn wants_lookahead(&self) -> bool {
                false
            }
            fn next_batch(
                &mut self,
                _: &ExecutionLimits,
            ) -> Result<Option<ExecutionBatch>, ExecutionError> {
                Ok(self.0.take())
            }
        }
        struct Sink {
            expected: Vec<crate::fsm::Match>,
            ordinal: u64,
        }
        impl MatchSink for Sink {
            type Error = ExecutionError;

            fn push(
                &mut self,
                location: &SentenceLocation,
                _: &dyn crate::token_match::TokenSequence,
                matches: &[crate::fsm::Match],
            ) -> Result<SinkControl, ExecutionError> {
                if location.corpus_sentence_ordinal != self.ordinal || matches != self.expected {
                    return Err(ExecutionError::Sink(format!(
                        "sentence {} differs from complete sequential graph matches",
                        self.ordinal
                    )));
                }
                self.ordinal += 1;
                Ok(SinkControl::Continue {
                    records_emitted: matches.len(),
                })
            }
        }
        let charge = input.resident_bytes().unwrap();
        for threads in [1, 4] {
            let source = Source(Some(ExecutionBatch::bound_tokenized_with_charges(
                (0..GRAPH_BATCH_SENTENCES as u64)
                    .map(|ordinal| ExecutionSentence {
                        location: SentenceLocation::run_local(ordinal),
                        value: input.clone(),
                    })
                    .collect(),
                vec![charge; GRAPH_BATCH_SENTENCES],
            )));
            let mut sink = Sink {
                expected: expected.to_vec(),
                ordinal: 0,
            };
            let outcome = execute_analyzed(
                ExecutionRun {
                    binding: AnalysisBinding::prepared(crate::corpus::conllu::token_schema()),
                    catalog: bound,
                    limits: ExecutionLimits::default(),
                    logical_batch_sentences: GRAPH_BATCH_SENTENCES,
                    admission: &SentenceAdmission::All,
                    publication: PolicySelection::Apply.into(),
                },
                source,
                &rayon::ThreadPoolBuilder::new()
                    .num_threads(threads)
                    .build()
                    .unwrap(),
                &CancellationFlag::new(),
                &mut sink,
                &mut (),
            )
            .unwrap();
            assert_eq!(sink.ordinal, GRAPH_BATCH_SENTENCES as u64);
            let crate::execution::RunOutcome::Completed(report) = outcome else {
                panic!("unexpected cancellation")
            };
            assert_eq!(
                report.counts.sentences_admitted,
                GRAPH_BATCH_SENTENCES as u64
            );
            assert_eq!(
                report.counts.matches_found,
                GRAPH_BATCH_SENTENCES as u64 * expected.len() as u64
            );
            assert_eq!(
                report.counts.records_emitted,
                GRAPH_BATCH_SENTENCES as u64 * expected.len() as u64
            );
        }
    }

    #[test]
    fn unordered_graph_binders_return_a_resource_error() {
        let (bound, input) = graph_fixture(32, 5);
        let error = bound.find_matches_input(&input).unwrap_err();
        assert!(
            matches!(error, crate::fsm::BoundExecutionError::Resource(_)),
            "{error}"
        );
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        assert!(matches!(
            crate::fsm::BoundSentenceMatcher::new(&bound).match_all(&pool, &[input]),
            Err(crate::fsm::BoundExecutionError::Resource(_))
        ));
    }

    #[test]
    fn graph_resource_failure_propagates_through_execution_without_publication() {
        use crate::execution::{
            AnalysisBinding, CancellationFlag, ExecutionBatch, ExecutionError, ExecutionLimits,
            ExecutionRun, ExecutionSentence, MatchSink, PolicySelection, SentenceAdmission,
            SentenceBatchSource, SentenceLocation, SinkControl, execute_analyzed,
        };
        struct Source(Option<ExecutionBatch>);
        impl SentenceBatchSource for Source {
            fn wants_lookahead(&self) -> bool {
                false
            }
            fn next_batch(
                &mut self,
                _: &ExecutionLimits,
            ) -> Result<Option<ExecutionBatch>, ExecutionError> {
                Ok(self.0.take())
            }
        }
        #[derive(Default)]
        struct Sink(usize);
        impl MatchSink for Sink {
            type Error = ExecutionError;

            fn push(
                &mut self,
                _: &SentenceLocation,
                _: &dyn crate::token_match::TokenSequence,
                _: &[crate::fsm::Match],
            ) -> Result<SinkControl, ExecutionError> {
                self.0 += 1;
                Ok(SinkControl::Continue { records_emitted: 0 })
            }
        }
        let (bound, input) = graph_fixture(32, 5);
        let charge = input.resident_bytes().unwrap();
        let source = Source(Some(ExecutionBatch::bound_tokenized_with_charges(
            vec![ExecutionSentence {
                location: SentenceLocation::run_local(0),
                value: input,
            }],
            vec![charge],
        )));
        let mut sink = Sink::default();
        let error = execute_analyzed(
            ExecutionRun {
                binding: AnalysisBinding::prepared(crate::corpus::conllu::token_schema()),
                catalog: &bound,
                limits: ExecutionLimits::default(),
                logical_batch_sentences: 1,
                admission: &SentenceAdmission::All,
                publication: PolicySelection::Apply.into(),
            },
            source,
            &rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
            &CancellationFlag::new(),
            &mut sink,
            &mut (),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                ExecutionError::Matching(crate::fsm::BoundExecutionError::Resource(_))
            ),
            "{error}"
        );
        assert_eq!(sink.0, 0);
    }

    #[test]
    fn wide_single_relation_with_a_rare_node_predicate_completes() {
        let (bound, input) =
            graph_fixture_with_clauses(20_000, "$v -[*]-> (?<b0> [node.id=20000])");
        let matches = bound.find_matches_input(&input).unwrap();
        assert_eq!(matches.len(), 1);
        assert!(matches[0].graph_bindings.iter().any(|binding| matches!(
            binding,
            crate::fsm::GraphBinding::Node {
                node: crate::corpus::conllu::EnhancedNodeId::Word {
                    token_index: 19_999
                },
                ..
            }
        )));
    }

    #[test]
    fn root_only_graph_scans_exhaust_the_work_budget() {
        for layer in ["", "enhanced "] {
            let catalog = compile_catalog(
                PatternSource::named(
                    "roots.lx",
                    &format!("pattern p := (?<v> []) where $v -[{layer}*]-> (?<b> [])."),
                ),
                CompileLimits::default(),
            )
            .unwrap()
            .matcher;
            let bound = catalog
                .bind(&crate::corpus::conllu::token_schema())
                .unwrap();
            let mut sentence = String::new();
            for index in 1..=2000 {
                writeln!(sentence, "{index}\tn\tn\tNOUN\t_\t_\t0\troot\t0:root\t_").unwrap();
            }
            sentence.push('\n');
            let read = crate::corpus::conllu::Reader::new(sentence.as_bytes(), "roots")
                .next()
                .unwrap()
                .unwrap();
            let input = BoundSentenceInput::new(
                read.project(bound.projection()).unwrap(),
                EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
            );
            let crate::fsm::BoundExecutionError::Resource(error) =
                bound.find_matches_input(&input).unwrap_err()
            else {
                panic!("graph work error expected");
            };
            let MatchResourceError::Sentence {
                resource, limit, ..
            } = error
            else {
                panic!("sentence graph error expected");
            };
            assert_eq!(resource, "graph work steps");
            assert_eq!(limit, 1_000_000);
        }
    }

    #[test]
    fn graph_chain_with_no_complete_assignment_returns_a_resource_error() {
        let (bound, input) =
            graph_fixture_with_clauses(1100, "$v -[*]-> (?<b0> []), $b0 -[*]-> (?<b1> [])");
        let error = bound.find_matches_input(&input).unwrap_err();
        assert!(
            matches!(error, crate::fsm::BoundExecutionError::Resource(_)),
            "{error}"
        );
    }

    #[test]
    fn bounded_graph_enumeration_preserves_complete_matches() {
        let (bound, input) = graph_fixture(5, 2);
        let bounded = bound.find_matches_input(&input).unwrap();
        UNPRUNED_ORACLE.set(true);
        let unpruned = bound.find_matches_input(&input);
        UNPRUNED_ORACLE.set(false);
        assert_eq!(bounded, unpruned.unwrap());
        assert_eq!(bounded.len(), 12);
        assert!(
            bounded
                .iter()
                .all(|matched| matched.graph_bindings.len() == 2
                    && matched.captures.len() == 1
                    && matched.lexical.is_none())
        );
    }

    #[hegel::test(test_cases = 400, derandomize = true)]
    fn pruned_binder_enumeration_publishes_the_unpruned_matches(tc: hegel::TestCase) {
        let sentence = draw_sentence(&tc);
        let source = draw_pattern(&tc);
        tc.note(&source);
        tc.note(&sentence);

        let compiled = match compile_catalog(
            PatternSource::named("pruning-oracle.lx", &source),
            CompileLimits::default(),
        ) {
            Ok(output) => output.matcher,
            Err(error) => {
                tc.assume(!error.diagnostics.iter().all(|diagnostic| {
                    diagnostic.code() == crate::fsm::DiagnosticCode::WhereContradictoryExistence
                }));
                panic!("{source} compiles: {:?}", error.diagnostics);
            }
        };
        let bound = compiled
            .bind(&crate::corpus::conllu::token_schema())
            .expect("the CoNLL-U schema carries dep.head, dep.rel and dep.enhanced");
        let read = crate::corpus::conllu::Reader::new(sentence.as_bytes(), "oracle")
            .next()
            .expect("one sentence")
            .expect("the generated sentence parses");
        let input = BoundSentenceInput::new(
            read.project(bound.projection())
                .expect("the generated sentence projects"),
            EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
        );

        let pruned = bound.find_matches_input(&input).expect("schema matches");
        tc.target(pruned.len() as f64);
        UNPRUNED_ORACLE.set(true);
        let unpruned = bound.find_matches_input(&input);
        UNPRUNED_ORACLE.set(false);
        assert_eq!(pruned, unpruned.expect("schema matches"));
    }
}
