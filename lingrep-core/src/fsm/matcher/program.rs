mod directed;
mod document;
mod interpret;
mod measure;
mod regular;

use super::assertion::AssertionLookup;
use super::emit::EarlierStarts;
use super::predicate::{
    CompiledPositionAssertion, Members, PREDICATE_SITE_CAPTURE_PREVIOUS_TOKEN,
    PREDICATE_SITE_CAPTURE_TOKEN, PREDICATE_SITE_EVALUATED_PREVIOUS_TOKEN,
    PREDICATE_SITE_EVALUATED_TOKEN, PredicateCatalog, PredicateId, PredicateSession,
};
use super::resource::{MAX_RELATION_DEPTH, MatchBudget, MatchResourceError, OutputBudget};
use crate::corpus::conllu::{EnhancedEdge, EnhancedGraph, EnhancedHead, EnhancedNodeId};
use crate::fsm::compiler::model::ExprTree as _;
use crate::fsm::compiler::model::{
    BoundAnnotationConstraint, BoundPath, CaptureId, DependencyLayer, ExecutionDefinition,
    ExecutionEnhancedEndpoint, ExecutionExpr, ExecutionGraphBindingDecl, PathOp, RelationExtent,
    RelationLabel, RelationLabels, RelationPolarity, RelationTarget, TokenPredicate,
};
use crate::fsm::compiler::model::{DependentRequirement, NodeComparison, NodeConstraint};
use crate::fsm::{AttrValueType, Capture, GraphBinding, GraphNodeAttribute, PositionAssertion};
use crate::fsm::{Witness, WitnessKind, compiler::model::WitnessSite};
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
    value_slots: usize,
    variable_attributes: Box<[(AttributeLocator, usize)]>,
    relations: Box<[RuntimeRelation]>,
    graph_filters: Box<[RuntimeRelation<usize>]>,
    enhanced_relations: Box<[RuntimeEnhancedRelation]>,
    requires_empty_node: bool,
    /// Positive enhanced relations in ascending order of label count.
    required_enhanced_labels: Box<[usize]>,
    single_capture: Option<SingleCapture>,
    basic_binder_names: Box<[compact_str::CompactString]>,
    basic_surface_captures: Box<[CaptureId]>,
    node_constraints: Box<[NodeConstraint<RuntimeEnhancedEndpoint>]>,
    /// The negation of [`ExecutionDefinition::publishes_nested_matches`].
    drops_nested: bool,
}

#[derive(Clone, Copy)]
struct SingleCapture {
    /// `None` for unconstrained `[]`, `Some(predicate)` otherwise.
    predicate: Option<PredicateId>,
    /// Most-selective positive `RuntimeLayer::Enhanced` `Edge` relation with a
    /// listed label set whose head or dependent is `Surface(capture)`.
    anchor_relation: Option<(usize, AnchorRole)>,
}

#[derive(Clone, Copy)]
enum AnchorRole {
    Head,
    Dependent,
}

#[derive(Clone)]
struct RuntimeRelation<H = CaptureId> {
    head: H,
    target: RuntimeRelationTarget,
    labels: RelationLabels<RelationLabel>,
    head_attribute: AttributeLocator,
    relation_attribute: AttributeLocator,
}

impl<H> RuntimeRelation<H> {
    fn compile(
        head: H,
        relation: &crate::fsm::compiler::model::ExecutionRelation,
        predicates: &mut PredicateCatalog,
    ) -> Self {
        Self {
            head,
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
        }
    }
    fn bind_attributes(&mut self, projection: &BoundProjection) {
        for attribute in [&mut self.head_attribute, &mut self.relation_attribute] {
            let ordinal = projection
                .ordinal_for_key(attribute.key())
                .expect("schema binding projected every relation key");
            attribute.bind(ordinal);
        }
        if let RuntimeRelationTarget::Predicate { predicates, .. } = &mut self.target {
            for attribute in predicates.iter_mut().flat_map(|(_, scalars)| scalars) {
                let ordinal = projection
                    .ordinal_for_key(attribute.key())
                    .expect("schema binding projected every predicate-target key");
                attribute.bind(ordinal);
            }
        }
    }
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

impl RuntimeRelationTarget {
    fn dependents_hold<S: TokenSequence + ?Sized>(
        &self,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        usable: bool,
        mut dependents: impl Iterator<Item = usize>,
        counts: &mut Vec<GraphBinding>,
    ) -> bool {
        match self {
            Self::Captured { .. } => false,
            Self::Anonymous(polarity) => {
                usable && (dependents.next().is_some() == (*polarity == RelationPolarity::Positive))
            }
            Self::Predicate {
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
                if !usable {
                    return unknown();
                }
                let mut count = 0;
                for dependent_start in dependents {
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
    }
}

#[derive(Clone)]
struct RuntimeEnhancedRelation {
    regular: Option<BoundPath>,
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
    fn positive_path(&self) -> bool {
        self.polarity == RelationPolarity::Positive && self.extent != RelationExtent::Edge
    }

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
    source_span: std::ops::Range<u32>,
    witness: Option<Box<WitnessSite>>,
    id: CaptureId,
    name: compact_str::CompactString,
    path: compact_str::CompactString,
}

#[derive(Clone)]
struct Candidate {
    history: Vec<(CaptureId, usize, usize)>,
    position: usize,
    slots: Vec<Option<(usize, usize)>>,
    /// Authored operand indices in selected surface order for every completed
    /// `any_order` on this path. The complete path keeps composed constructs'
    /// implicit branches independent, exactly as explicit definitions are.
    any_order_branches: Vec<Box<[usize]>>,
}

impl Candidate {
    fn bind_capture<S: TokenSequence + ?Sized>(
        &mut self,
        id: CaptureId,
        start: usize,
        relations: &[RuntimeRelation],
        tokens: &S,
        trace: bool,
    ) -> bool {
        self.slots[id.index()] = Some((start, self.position));
        if trace {
            self.history.push((id, start, self.position));
        }
        relations.iter().all(|relation| {
            let RuntimeRelationTarget::Captured {
                capture: dependent,
                polarity: RelationPolarity::Positive,
            } = &relation.target
            else {
                return true;
            };
            match (
                self.slots[relation.head.index()],
                self.slots[dependent.index()],
            ) {
                (Some((head, _)), Some((dependent, _))) => {
                    relation_matches_token(relation, tokens, dependent, head)
                }
                _ => true,
            }
        })
    }
}

#[derive(Clone)]
pub(crate) struct ProgramMatch {
    pub(crate) witnesses: Box<[Witness]>,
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
    extra: Vec<GraphBinding>,
}

impl GraphAssignment {
    fn estimated_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(document::binding_bytes(&self.extra))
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
        let mut relations = Vec::new();
        let mut graph_filters = Vec::new();
        for relation in &definition.relations {
            use crate::fsm::compiler::model::RelationHead;
            match relation.head {
                RelationHead::Surface(id) => {
                    relations.push(RuntimeRelation::compile(id, relation, predicates))
                }
                RelationHead::Node(index) => {
                    graph_filters.push(RuntimeRelation::compile(index, relation, predicates))
                }
            }
        }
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
        let enhanced_relations: Box<[RuntimeEnhancedRelation]> = definition
            .enhanced_relations
            .iter()
            .map(|relation| RuntimeEnhancedRelation {
                regular: relation.regular.clone(),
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
        let mut basic_binders = BTreeSet::new();
        let mut basic_surface = BTreeSet::new();
        for relation in enhanced_relations
            .iter()
            .filter(|relation| matches!(relation.layer, RuntimeLayer::Basic { .. }))
        {
            for endpoint in [&relation.head, &relation.dependent] {
                match endpoint {
                    RuntimeEnhancedEndpoint::Graph { name, .. } => {
                        basic_binders.insert(name.clone());
                    }
                    RuntimeEnhancedEndpoint::Surface(capture) => {
                        basic_surface.insert(*capture);
                    }
                    RuntimeEnhancedEndpoint::BasicHead { .. } => {}
                }
            }
        }
        let requires_empty_node = enhanced_relations.iter().any(|relation| {
            relation.polarity == RelationPolarity::Positive
                && [&relation.head, &relation.dependent]
                    .into_iter()
                    .any(endpoint_requires_empty_node)
        });
        let mut required_enhanced_labels: Vec<(usize, usize)> = enhanced_relations
            .iter()
            .enumerate()
            .filter_map(|(idx, relation)| {
                if relation.polarity == RelationPolarity::Positive
                    && matches!(relation.layer, RuntimeLayer::Enhanced)
                    && matches!(relation.extent, RelationExtent::Edge | RelationExtent::Path)
                    && let RelationLabels::Listed(labels) = &relation.labels
                {
                    Some((labels.len(), idx))
                } else {
                    None
                }
            })
            .collect();
        required_enhanced_labels.sort_unstable();
        let required_enhanced_labels: Box<[usize]> = required_enhanced_labels
            .into_iter()
            .map(|(_, idx)| idx)
            .collect();

        let single_capture = if captures.len() == 1
            && definition.interpretation.is_none()
            && let (
                ExecutionExpr::Capture {
                    expr: raw_inner, ..
                },
                RuntimeExpr::Capture {
                    id,
                    expr: rt_inner,
                    relations: cap_relations,
                },
            ) = (&definition.expr, &runtime)
            && cap_relations.is_empty()
            && id.index() == 0
            && let (ExecutionExpr::Token(raw_pred), RuntimeExpr::Token(predicate)) =
                (&**raw_inner, &**rt_inner)
        {
            let anchor_relation = enhanced_relations
                .iter()
                .enumerate()
                .filter_map(|(idx, relation)| {
                    if relation.polarity != RelationPolarity::Positive
                        || !matches!(relation.layer, RuntimeLayer::Enhanced)
                        || relation.extent != RelationExtent::Edge
                    {
                        return None;
                    }
                    let RelationLabels::Listed(labels) = &relation.labels else {
                        return None;
                    };
                    let role = match (&relation.head, &relation.dependent) {
                        (RuntimeEnhancedEndpoint::Surface(c), _) if *c == *id => AnchorRole::Head,
                        (_, RuntimeEnhancedEndpoint::Surface(c)) if *c == *id => {
                            AnchorRole::Dependent
                        }
                        _ => return None,
                    };
                    Some((labels.len(), idx, role))
                })
                .min_by_key(|&(len, idx, _)| (len, idx))
                .map(|(_, idx, role)| (idx, role));
            Some(SingleCapture {
                predicate: (!raw_pred.is_empty()).then_some(*predicate),
                anchor_relation,
            })
        } else {
            None
        };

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
            drops_nested: !definition.inspection.candidates
                && !definition.publishes_nested_matches(),
            definition,
            runtime,
            captures: captures.into_boxed_slice(),
            value_slots: variable_attributes
                .iter()
                .map(|(_, slot)| slot + 1)
                .max()
                .unwrap_or_default(),
            variable_attributes: variable_attributes.into_boxed_slice(),
            relations: relations.into_boxed_slice(),
            graph_filters: graph_filters.into_boxed_slice(),
            enhanced_relations,
            requires_empty_node,
            required_enhanced_labels,
            single_capture,
            basic_binder_names: basic_binders.into_iter().collect(),
            basic_surface_captures: basic_surface.into_iter().collect(),
            node_constraints,
        }
    }

    pub(crate) fn definition(&self) -> &ExecutionDefinition {
        &self.definition
    }

    /// Whether this program enforces any dependency-edge constraint.
    pub(crate) fn has_relations(&self) -> bool {
        !self.definition.relations.is_empty()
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
        for (attribute, _) in &mut self.variable_attributes {
            if let Some(ordinal) = projection.ordinal_for_key(attribute.key()) {
                attribute.bind(ordinal);
            }
        }
        for relation in &mut self.relations {
            relation.bind_attributes(projection);
        }
        for relation in &mut self.graph_filters {
            relation.bind_attributes(projection);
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
        output: &OutputBudget<'_>,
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
        !self.definition.relations.is_empty()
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

    pub(super) fn matches<S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        sentence: &mut EvaluatedSentence<'_, S>,
        assertions: &mut A,
    ) -> Result<Vec<ProgramMatch>, MatchResourceError> {
        if self.variable_attributes.is_empty()
            && !self.definition.inspection.candidates
            && !self.definition.inspection.witnesses
        {
            self.matches_in_mode::<false, _, _>(budget, predicates, sentence, assertions)
        } else {
            self.matches_with_values(budget, predicates, sentence, assertions)
        }
    }

    #[inline(never)]
    fn matches_with_values<S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        sentence: &mut EvaluatedSentence<'_, S>,
        assertions: &mut A,
    ) -> Result<Vec<ProgramMatch>, MatchResourceError> {
        self.matches_in_mode::<true, _, _>(budget, predicates, sentence, assertions)
    }

    fn matches_in_mode<const HAS_VALUES: bool, S: TokenSequence + ?Sized, A: AssertionLookup>(
        &self,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        sentence: &mut EvaluatedSentence<'_, S>,
        assertions: &mut A,
    ) -> Result<Vec<ProgramMatch>, MatchResourceError> {
        let tokens = sentence.tokens;
        let enhanced_graph = sentence.graph;
        budget.output.check()?;
        if enhanced_graph.is_none() && self.has_enhanced_relations() {
            return Ok(Vec::new());
        }
        #[cfg(test)]
        let use_oracle = tests::UNPRUNED_ORACLE.get();
        #[cfg(not(test))]
        let use_oracle = false;
        if !use_oracle {
            if self.requires_empty_node
                && enhanced_graph.is_none_or(|graph| graph.empty_nodes().is_empty())
            {
                return Ok(Vec::new());
            }
            if !self.required_enhanced_labels.is_empty() {
                let Some(graph) = enhanced_graph else {
                    return Ok(Vec::new());
                };
                let edges = graph.edges();
                for &rel_idx in &self.required_enhanced_labels {
                    let labels = &self.enhanced_relations[rel_idx].labels;
                    if !edges.iter().any(|edge| {
                        matches!(edge.head(), EnhancedHead::Node(_))
                            && relation_label_matches(labels, edge.relation())
                    }) {
                        return Ok(Vec::new());
                    }
                }
            }
        }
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
        let span_search = if HAS_VALUES || directed.is_some() || constraint_count == 0 {
            None
        } else {
            SpanSearch::for_sentence(self, tokens, spans, budget)?
        };
        let check_span_constraints = span_probes > 0
            && !span_search
                .as_ref()
                .is_some_and(SpanSearch::covers_all_spans);
        let local;
        let graph_index = if self.enhanced_relations.is_empty() {
            None
        } else if !use_oracle
            && self
                .enhanced_relations
                .iter()
                .all(|r| matches!(r.layer, RuntimeLayer::Basic { .. }) && r.regular.is_none())
        {
            if sentence.basic.is_none() {
                sentence.basic = Some(SentenceGraphIndex::build(
                    self,
                    tokens,
                    enhanced_graph,
                    budget,
                )?);
            }
            sentence.basic.as_ref()
        } else {
            sentence.basic = None;
            local = SentenceGraphIndex::build(self, tokens, enhanced_graph, budget)?;
            Some(&local)
        };
        if !HAS_VALUES
            && !use_oracle
            && directed.is_none()
            && span_search.is_none()
            && let Some(sc) = self.single_capture
        {
            return self.matches_single_capture(
                sc,
                budget,
                predicates,
                tokens,
                enhanced_graph,
                graph_index,
                alternate_projection.as_ref(),
                check_span_constraints,
                span_probes,
            );
        }
        let mut span_cursor = 0usize;
        for start in 0..tokens.len() {
            let candidates = if let Some(span_search) = &span_search {
                let candidates =
                    span_search.candidates_for_start(predicates, tokens, start, &mut span_cursor);
                if candidates.is_empty() {
                    continue;
                }
                candidates
            } else if let Some(directed) = &directed {
                directed.candidates(predicates, start)
            } else if !HAS_VALUES {
                self.candidates::<PREDICATE_SITE_EVALUATED_TOKEN, PREDICATE_SITE_EVALUATED_PREVIOUS_TOKEN, _, _, _>(
                        predicates, tokens, start, assertions, (),
                    )
            } else {
                let mut variable = ValueEvaluation {
                    trace: self.definition.inspection.witnesses,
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
            let mut accepted = Vec::new();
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
                        graph_index,
                        &mut basic_observation_usable,
                        &mut counts,
                    )
                {
                    continue;
                }
                if check_span_constraints {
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
                let assignments = self.enhanced_assignments(
                    predicates,
                    budget,
                    &candidate,
                    tokens,
                    enhanced_graph,
                    graph_index,
                )?;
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
            let selection_key = |candidate: &Candidate| {
                self.definition
                    .inspection
                    .candidates
                    .then_some(candidate.position)
            };
            let mut longest = BTreeMap::new();
            let mut measured: Vec<Option<Vec<GraphBinding>>> = Vec::new();
            if !self.measures.is_empty() {
                budget.work(&self.definition.name, accepted.len())?;
                for (index, hit) in accepted.iter().enumerate() {
                    let candidate = &hit.candidate;
                    let (position, first) = *longest
                        .entry((&candidate.any_order_branches, selection_key(candidate)))
                        .or_insert((candidate.position, index));
                    let reading = (self.definition.interpretation.is_some()
                        || self.definition.inspection.derivations)
                        && position == candidate.position;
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
            let mut selected = BTreeMap::new();
            let mut seen = BTreeSet::new();
            for (index, hit) in accepted.iter().enumerate() {
                let AcceptedCandidate {
                    candidate,
                    assignments,
                    counts,
                } = hit;
                let measures = measured.get(index).and_then(Option::as_ref);
                let key = (&candidate.any_order_branches, selection_key(candidate));
                // With measures, the earlier pass marks discarded spans with None.
                let history = self
                    .definition
                    .inspection
                    .derivations
                    .then_some(&candidate.history);
                if history.is_some()
                    && *selected.entry(key).or_insert(candidate.position) != candidate.position
                {
                    continue;
                }
                if (!measured.is_empty() && measures.is_none())
                    || !seen.insert((key, measures, history))
                {
                    continue;
                }
                for assignment in assignments {
                    let graph_bytes =
                        if self.enhanced_relations.is_empty() && assignment.extra.is_empty() {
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
                        || !assignment.extra.is_empty()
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
                                                + assignment.extra.len(),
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
                    let witnesses = if self.definition.inspection.witnesses {
                        self.public_witnesses(
                            assertions,
                            candidate,
                            assignment,
                            tokens,
                            enhanced_graph,
                            graph_index,
                            budget,
                        )?
                    } else {
                        Box::default()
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
                        if !assignment.extra.is_empty() {
                            bindings.sort();
                        }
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
                        witnesses,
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

    #[allow(clippy::too_many_arguments)]
    fn matches_single_capture<S: TokenSequence + ?Sized>(
        &self,
        sc: SingleCapture,
        budget: &mut MatchBudget<'_>,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        enhanced_graph: Option<&EnhancedGraph>,
        graph_index: Option<&SentenceGraphIndex<'_>>,
        alternate_projection: Option<&AttributeKey>,
        check_span_constraints: bool,
        span_probes: usize,
    ) -> Result<Vec<ProgramMatch>, MatchResourceError> {
        let spans = tokens.spans();
        let links = tokens.document_links();
        let mut matches = Vec::new();
        let mut observations = measure::Observations::default();
        let mut basic_observation_usable = None;
        let mut earlier = EarlierStarts::default();
        let mut candidate = Candidate {
            position: 0,
            slots: vec![None; 1],
            history: Vec::new(),
            any_order_branches: Vec::new(),
        };
        let mut counts = Vec::new();
        for start in 0..tokens.len() {
            let end = start + 1;
            if self.drops_nested && earlier.extends_past(end) {
                continue;
            }
            if let Some((rel_idx, role)) = sc.anchor_relation {
                let gi = graph_index.expect("graph index built when enhanced relations exist");
                let node = EnhancedNodeId::Word { token_index: start };
                let edges = match role {
                    AnchorRole::Head => gi.enh_edges_for_head(node),
                    AnchorRole::Dependent => gi.enh_edges_for_dep(node),
                };
                let labels = &self.enhanced_relations[rel_idx].labels;
                if !edges.iter().any(|&edge_idx| {
                    relation_label_matches(labels, gi.enhanced_edges[edge_idx as usize].relation())
                }) {
                    continue;
                }
            }
            if let Some(predicate) = sc.predicate
                && !predicates
                    .matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(predicate, tokens, start)
            {
                continue;
            }
            candidate.position = end;
            candidate.slots[0] = Some((start, end));
            counts.clear();
            if !self.relations_hold(
                predicates,
                &candidate,
                tokens,
                graph_index,
                &mut basic_observation_usable,
                &mut counts,
            ) {
                continue;
            }
            if check_span_constraints {
                budget.work(&self.definition.name, span_probes)?;
                if !self.span_constraints_hold(&candidate, start, spans) {
                    continue;
                }
            }
            if let Some(misc) = alternate_projection
                && !self.alternate_constraints_hold(&candidate, tokens, misc, budget)?
            {
                continue;
            }
            let assignments = self.enhanced_assignments(
                predicates,
                budget,
                &candidate,
                tokens,
                enhanced_graph,
                graph_index,
            )?;
            let assignments = document::extend_assignments(
                budget,
                &self.definition,
                &candidate,
                start,
                spans,
                links,
                assignments,
            )?;
            if assignments.is_empty() {
                continue;
            }
            if !counts.is_empty() {
                let bytes = counts
                    .iter()
                    .map(|binding| size_of::<GraphBinding>() + binding.name().len())
                    .sum();
                budget.allocate(&self.definition.name, bytes)?;
                counts.sort();
            }
            earlier.publish(end);
            let measures = if self.measures.is_empty() {
                None
            } else {
                budget.work(&self.definition.name, 1)?;
                Some(self.measure(
                    &candidate,
                    start,
                    &mut observations,
                    predicates,
                    tokens,
                    budget,
                )?)
            };
            for assignment in &assignments {
                let graph_bytes =
                    if self.enhanced_relations.is_empty() && assignment.extra.is_empty() {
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
                                    .map(|capture| 128 + capture.name.len() + capture.path.len())
                                    .sum::<usize>(),
                            ),
                    )?;
                }
                budget.output.reserve_vec(&mut matches, 1)?;
                if !assignment.nodes.is_empty()
                    || !assignment.edges.is_empty()
                    || !assignment.extra.is_empty()
                {
                    budget.output.reserve(graph_bytes)?;
                }
                let captures = self.public_captures(&candidate, budget.output)?;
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
                    if !assignment.extra.is_empty() {
                        bindings.sort();
                    }
                    graph_bindings = bindings.into_boxed_slice();
                }
                if let Some(measures) = measures.as_ref() {
                    budget
                        .output
                        .reserve_buffer::<GraphBinding>(measures.len() + graph_bindings.len())?;
                    budget
                        .output
                        .reserve(measures.iter().map(|m| m.name().len()).sum())?;
                    let mut bindings = graph_bindings.into_vec();
                    bindings.extend(measures.iter().cloned());
                    bindings.sort();
                    graph_bindings = bindings.into_boxed_slice();
                }
                matches.push(ProgramMatch {
                    witnesses: Box::default(),
                    interpretations: Box::default(),
                    start,
                    end,
                    captures,
                    graph_bindings,
                });
            }
        }
        Ok(matches)
    }

    pub(super) fn basic_dependency_example(
        &self,
        tokens: &dyn TokenSequence,
        record: crate::fsm::RecordView<'_>,
        predicates: &PredicateCatalog,
    ) -> Option<crate::fsm::BasicDependency> {
        let capture = |id: CaptureId| {
            let descriptor = self.captures.iter().find(|c| c.id == id)?;
            record
                .captures
                .iter()
                .find(|c| {
                    c.path == descriptor.path && c.start < tokens.len() && c.end == c.start + 1
                })
                .map(|c| c.start)
        };
        let endpoint =
            |node: &RuntimeEnhancedEndpoint| match node {
                RuntimeEnhancedEndpoint::Surface(id) => capture(*id),
                RuntimeEnhancedEndpoint::Graph { name, .. } => record
                    .graph_bindings
                    .iter()
                    .find_map(|binding| match binding {
                        GraphBinding::Node {
                            name: bound,
                            node: EnhancedNodeId::Word { token_index },
                            ..
                        } if name == bound && *token_index < tokens.len() => Some(*token_index),
                        _ => None,
                    }),
                RuntimeEnhancedEndpoint::BasicHead { .. } => None,
            };
        let edge = |head, dependent, attribute: &AttributeLocator| {
            let AttributeValueRef::Scalar(relation) = tokens.value_locator(dependent, attribute)?
            else {
                return None;
            };
            Some(crate::fsm::BasicDependency {
                head,
                dependent,
                relation: relation.into(),
            })
        };
        for relation in &self.relations {
            let Some(head) = capture(relation.head) else {
                continue;
            };
            let matches = |&index: &usize| relation_matches_token(relation, tokens, index, head);
            let dependent = match &relation.target {
                RuntimeRelationTarget::Captured {
                    capture: id,
                    polarity: RelationPolarity::Positive,
                } => capture(*id).filter(matches),
                RuntimeRelationTarget::Anonymous(RelationPolarity::Positive) => {
                    (0..tokens.len()).find(matches)
                }
                RuntimeRelationTarget::Predicate {
                    requirement,
                    predicates: tests,
                } if *requirement != DependentRequirement::Absent => {
                    if let Some(name) = requirement.binding()
                        && !record.graph_bindings.iter().any(|b| matches!(b, GraphBinding::Count { name: key, value: Some(n) } if key == name && *n > 0)) {
                        continue;
                    }
                    let session = PredicateSession::new(predicates);
                    (0..tokens.len()).filter(matches).find(|&index| {
                        tests.iter().any(|(predicate, _)| {
                            session.matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(
                                *predicate, tokens, index,
                            )
                        })
                    })
                }
                _ => None,
            };
            if let Some(dependent) = dependent {
                return edge(head, dependent, &relation.relation_attribute);
            }
        }
        self.enhanced_relations.iter().find_map(|relation| {
            let RuntimeLayer::Basic {
                head_attribute,
                relation_attribute,
            } = &relation.layer
            else {
                return None;
            };
            if relation.polarity != RelationPolarity::Positive
                || relation.extent != RelationExtent::Edge
            {
                return None;
            }
            let head = endpoint(&relation.head)?;
            let dependent = endpoint(&relation.dependent)?;
            let AttributeValueRef::Scalar(parent) =
                tokens.value_locator(dependent, head_attribute)?
            else {
                return None;
            };
            if parent.parse::<usize>().ok()? != head + 1 {
                return None;
            }
            edge(head, dependent, relation_attribute)
                .filter(|edge| relation_label_matches(&relation.labels, &edge.relation))
        })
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
    /// Both the sentence index and the fallback scan compare numeric HEAD
    /// values, so leading zeros do not change which token a head designates.
    fn relations_hold<S: TokenSequence + ?Sized>(
        &self,
        predicates: &PredicateSession<'_>,
        candidate: &Candidate,
        tokens: &S,
        graph_index: Option<&SentenceGraphIndex<'_>>,
        basic_observation_usable: &mut Option<bool>,
        counts: &mut Vec<GraphBinding>,
    ) -> bool {
        #[cfg(test)]
        let graph_index = graph_index.filter(|_| !tests::UNPRUNED_ORACLE.get());
        self.relations.iter().all(|relation| {
            let Some((head_start, _)) = candidate.slots[relation.head.index()] else {
                return false;
            };
            let basic = graph_index.filter(|index| head_start < index.basic_parent.len());
            match (&relation.target, basic) {
                (
                    RuntimeRelationTarget::Captured {
                        capture: dependent,
                        polarity,
                    },
                    _,
                ) => {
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
                (target, Some(index)) => target.dependents_hold(
                    predicates,
                    tokens,
                    index.basic_usable,
                    index.matching_children(head_start, &relation.labels),
                    counts,
                ),
                (target, None) => target.dependents_hold(
                    predicates,
                    tokens,
                    *basic_observation_usable
                        .get_or_insert_with(|| dependency_observation_is_usable(relation, tokens)),
                    (0..tokens.len())
                        .filter(|&i| relation_matches_token(relation, tokens, i, head_start)),
                    counts,
                ),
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

    fn graph_filters_hold<S: TokenSequence + ?Sized>(
        &self,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        index: &SentenceGraphIndex<'_>,
        assignment: &mut GraphAssignment,
        budget: &mut MatchBudget<'_>,
    ) -> Result<bool, MatchResourceError> {
        for filter in &self.graph_filters {
            let ExecutionGraphBindingDecl::Node(name) =
                &self.definition.graph_bindings[filter.head]
            else {
                return Ok(false);
            };
            let Some(&EnhancedNodeId::Word { token_index }) = assignment.nodes.get(name) else {
                return Ok(false);
            };
            let children = index.basic_children(token_index);
            budget.work(&self.definition.name, 1 + children.len())?;
            let dependents = index.matching_children(token_index, &filter.labels);
            if let RuntimeRelationTarget::Predicate { requirement, .. } = &filter.target
                && let Some(binding) = requirement.binding()
            {
                budget.allocate(
                    &self.definition.name,
                    size_of::<GraphBinding>() + binding.len(),
                )?;
            }
            if !filter.target.dependents_hold(
                predicates,
                tokens,
                index.basic_usable,
                dependents,
                &mut assignment.extra,
            ) {
                return Ok(false);
            }
        }
        assignment.extra.sort();
        Ok(true)
    }

    fn enhanced_assignments<S: TokenSequence + ?Sized>(
        &self,
        predicates: &PredicateSession<'_>,
        budget: &mut MatchBudget<'_>,
        candidate: &Candidate,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
        graph_index: Option<&SentenceGraphIndex<'_>>,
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
        let graph_index = graph_index.expect("graph index built when enhanced relations exist");
        let mut scratch = GraphAssignment::default();
        let mut assignments = Vec::new();
        enhanced_assignments_from(
            budget,
            self.definition.name.as_str(),
            &self.enhanced_relations,
            0,
            candidate,
            tokens,
            graph,
            graph_index,
            &mut scratch,
            &mut assignments,
            &|partial| {
                #[cfg(test)]
                if tests::UNPRUNED_ORACLE.get() {
                    return true;
                }
                self.basic_binders_are_distinct(candidate, partial)
                    && self.partial_order_holds(candidate, tokens, partial)
            },
        )?;
        assignments.retain(|assignment| {
            self.basic_binders_are_distinct(candidate, assignment)
                && self.node_constraints_hold(candidate, tokens, assignment)
        });
        if !self.graph_filters.is_empty() {
            let mut i = 0;
            while i < assignments.len() {
                if self.graph_filters_hold(
                    predicates,
                    tokens,
                    graph_index,
                    &mut assignments[i],
                    budget,
                )? {
                    i += 1;
                } else {
                    assignments.swap_remove(i);
                }
            }
        }
        if assignments.len() <= 1 {
            return Ok(assignments);
        }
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

    fn basic_binders_are_distinct(
        &self,
        candidate: &Candidate,
        assignment: &GraphAssignment,
    ) -> bool {
        if self.basic_binder_names.is_empty() {
            return true;
        }
        let mut occupied = [EnhancedNodeId::Word { token_index: 0 }; 16];
        let mut count = 0usize;
        let mut overflow: Option<Vec<EnhancedNodeId>> = None;
        for &capture in &self.basic_surface_captures {
            if let Some((token_index, _)) = candidate.slots[capture.index()] {
                let node = EnhancedNodeId::Word { token_index };
                if let Some(vec) = &mut overflow {
                    if !vec.contains(&node) {
                        vec.push(node);
                    }
                } else if !occupied[..count].contains(&node) {
                    if count < occupied.len() {
                        occupied[count] = node;
                        count += 1;
                    } else {
                        let mut vec = Vec::with_capacity(occupied.len() * 2);
                        vec.extend_from_slice(&occupied);
                        vec.push(node);
                        overflow = Some(vec);
                    }
                }
            }
        }
        for name in &self.basic_binder_names {
            let Some(&node) = assignment.nodes.get(name) else {
                continue;
            };
            if let Some(vec) = &mut overflow {
                if vec.contains(&node) {
                    return false;
                }
                vec.push(node);
            } else {
                if occupied[..count].contains(&node) {
                    return false;
                }
                if count < occupied.len() {
                    occupied[count] = node;
                    count += 1;
                } else {
                    let mut vec = Vec::with_capacity(occupied.len() * 2);
                    vec.extend_from_slice(&occupied);
                    vec.push(node);
                    overflow = Some(vec);
                }
            }
        }
        true
    }

    fn node_constraints_hold<S: TokenSequence + ?Sized>(
        &self,
        candidate: &Candidate,
        tokens: &S,
        assignment: &GraphAssignment,
    ) -> bool {
        self.node_constraints.iter().all(|order| {
            let resolve =
                |operand| enhanced_endpoint_assignment(operand, candidate, tokens, assignment);
            let word = |index: usize| match resolve(&order.operands[index])? {
                EnhancedNodeId::Word { token_index } => Some(token_index),
                EnhancedNodeId::Empty { .. } => None,
            };
            match &order.comparison {
                NodeComparison::NextWord => word(0)
                    .zip(word(1))
                    .is_some_and(|(a, b)| a.checked_add(1) == Some(b)),
                NodeComparison::Attributes { keys, equal } => {
                    let value = |index: usize| tokens.scalar_key(word(index)?, &keys[index]);
                    value(0)
                        .zip(value(1))
                        .is_some_and(|(left, right)| (left == right) == *equal)
                }
                NodeComparison::SourceOrder => {
                    let nodes = order
                        .operands
                        .iter()
                        .map(|operand| resolve(operand).map(EnhancedNodeId::source_order_key))
                        .collect::<Option<Vec<_>>>();
                    nodes.is_some_and(|nodes| nodes.is_sorted_by(|before, after| before < after))
                }
            }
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
                NodeComparison::SourceOrder | NodeComparison::NextWord => None,
            })
            .flatten()
            .cloned()
            .chain(
                self.variable_attributes
                    .iter()
                    .map(|(attribute, _)| attribute.key().clone()),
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
        if !self.definition.relations.is_empty() {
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
                let mut project = |predicates: &[TokenPredicate]| {
                    attributes.extend(
                        predicates
                            .iter()
                            .flatten()
                            .filter(|atom| !matches!(atom.attr.as_str(), "node.kind" | "node.id"))
                            .map(|atom| atom.attr.clone()),
                    );
                };
                for op in relation.regular.as_deref().unwrap_or_default() {
                    if let PathOp::Test { predicates, .. } = op {
                        project(predicates);
                    }
                }
                for endpoint in [&relation.head, &relation.dependent] {
                    if let ExecutionEnhancedEndpoint::Graph { predicates, .. } = endpoint {
                        project(predicates);
                    }
                }
            }
        }
        if self.has_basic_head_endpoints() {
            attributes.push(dependency_head_key());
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
            slots: vec![None; self.captures.len() + self.value_slots],
            history: Vec::new(),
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

    #[allow(clippy::too_many_arguments)]
    fn public_witnesses<S: TokenSequence + ?Sized>(
        &self,
        assertions: &mut impl AssertionLookup,
        candidate: &Candidate,
        assignment: &GraphAssignment,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
        graph_index: Option<&SentenceGraphIndex<'_>>,
        budget: &mut MatchBudget<'_>,
    ) -> Result<Box<[Witness]>, MatchResourceError> {
        let mut events = Vec::new();
        budget
            .output
            .reserve_buffer::<Witness>(candidate.history.len().saturating_mul(2))?;
        for &(id, mut start, mut end) in &candidate.history {
            let desc = &self.captures[id.index()];
            let mut value = None;
            let (mut context_before, mut context_after) = (0, 0);
            let kind = match desc.witness.as_deref() {
                Some(WitnessSite::Assertion {
                    reverse,
                    occurrence,
                    previous,
                }) => {
                    let distance = if let Some(id) = occurrence {
                        assertions.distance(*id, start, &mut |steps| {
                            budget.value_search(&self.definition.name, steps, 0)
                        })?
                    } else {
                        usize::from(*previous)
                    };
                    if *reverse {
                        context_before = distance.saturating_sub(start);
                        start = start.saturating_sub(distance);
                    } else {
                        let far = end.saturating_add(distance);
                        context_after = far.saturating_sub(tokens.len());
                        end = far.min(tokens.len());
                    }
                    WitnessKind::Assertion
                }
                Some(WitnessSite::Variable(key)) => {
                    if let Some(AttributeValueRef::Scalar(v)) = tokens.value_key(start, key) {
                        budget.output.reserve(v.len())?;
                        value = Some(v.into());
                    }
                    WitnessKind::Variable
                }
                Some(WitnessSite::Inclusion) => WitnessKind::Inclusion,
                Some(WitnessSite::Iteration) => WitnessKind::Iteration,
                Some(WitnessSite::Branch) => WitnessKind::Branch,
                None => WitnessKind::Capture,
            };
            budget.output.reserve(desc.name.len() + desc.path.len())?;
            events.push(Witness {
                source_span: desc.source_span.clone(),
                context_before,
                context_after,
                kind,
                name: desc.name.clone(),
                site: desc.path.clone(),
                start,
                end,
                value,
            });
        }
        self.visit_path_nodes(
            tokens,
            graph,
            graph_index,
            budget,
            |node| enhanced_endpoint_assignment(node, candidate, tokens, assignment),
            |budget, index, step, node| {
                let mut name = format!("path.{}.{}", index + 1, step);
                let (start, end) = match node {
                    EnhancedNodeId::Word { token_index } => (token_index, token_index + 1),
                    EnhancedNodeId::Empty { boundary, subindex } => {
                        name.push_str(&format!(".empty.{subindex}"));
                        (boundary, boundary)
                    }
                };
                budget
                    .output
                    .reserve(size_of::<Witness>() * 2 + name.len() + self.definition.name.len())?;
                events.push(Witness {
                    source_span: self.definition.span.byte_range(),
                    context_before: 0,
                    context_after: 0,
                    kind: WitnessKind::Path,
                    value: None,
                    name: name.into(),
                    site: self.definition.name.clone(),
                    start,
                    end,
                });
                Ok(())
            },
        )?;
        Ok(events.into_boxed_slice())
    }

    pub(super) fn dependency_routes<S: TokenSequence + ?Sized>(
        &self,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
        hit: &crate::fsm::Match,
    ) -> Result<Vec<Vec<EnhancedNodeId>>, MatchResourceError> {
        if !self
            .enhanced_relations
            .iter()
            .any(RuntimeEnhancedRelation::positive_path)
        {
            return Ok(Vec::new());
        }
        let output = OutputBudget::default();
        let mut budget = MatchBudget::with_output(&output);
        let index = SentenceGraphIndex::build(self, tokens, graph, &mut budget)?;
        let surface = |id: CaptureId| {
            let desc = self.captures.get(id.index())?;
            let cap = hit
                .captures
                .iter()
                .find(|c| c.path == desc.path && c.name == desc.name)?;
            (cap.start < tokens.len() && cap.end == cap.start + 1).then_some(cap.start)
        };
        let endpoint = |e: &RuntimeEnhancedEndpoint| match e {
            RuntimeEnhancedEndpoint::Surface(id) => Some(EnhancedNodeId::Word {
                token_index: surface(*id)?,
            }),
            RuntimeEnhancedEndpoint::BasicHead {
                dependent,
                head_attribute,
            } => basic_head_of(surface(*dependent)?, head_attribute, tokens),
            RuntimeEnhancedEndpoint::Graph { name, .. } => hit
                .graph_bindings
                .iter()
                .find_map(|b| match b {
                    GraphBinding::Node { name: n, node, .. } if n == name => Some(*node),
                    _ => None,
                })
                .filter(|n| match n {
                    EnhancedNodeId::Word { token_index } => *token_index < tokens.len(),
                    EnhancedNodeId::Empty { .. } => {
                        graph.is_some_and(|g| g.empty_nodes().iter().any(|e| e.id() == *n))
                    }
                }),
        };
        let mut routes = Vec::new();
        self.visit_path_nodes(
            tokens,
            graph,
            Some(&index),
            &mut budget,
            endpoint,
            |budget, _, step, node| {
                if step == 0 {
                    routes.push(Vec::new());
                }
                budget.output.reserve(size_of::<EnhancedNodeId>() * 2)?;
                if let Some(route) = routes.last_mut() {
                    route.push(node);
                }
                Ok(())
            },
        )?;
        for route in &mut routes {
            route.reverse();
        }
        Ok(routes)
    }

    fn visit_path_nodes<S: TokenSequence + ?Sized>(
        &self,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
        graph_index: Option<&SentenceGraphIndex<'_>>,
        budget: &mut MatchBudget<'_>,
        endpoint: impl Fn(&RuntimeEnhancedEndpoint) -> Option<EnhancedNodeId>,
        mut emit: impl FnMut(
            &mut MatchBudget<'_>,
            usize,
            usize,
            EnhancedNodeId,
        ) -> Result<(), MatchResourceError>,
    ) -> Result<(), MatchResourceError> {
        for (index, relation) in self.enhanced_relations.iter().enumerate() {
            if !relation.positive_path() {
                continue;
            }
            let (Some(head), Some(mut node)) =
                (endpoint(&relation.head), endpoint(&relation.dependent))
            else {
                continue;
            };
            if let Some(ops) = &relation.regular {
                let mut route = Vec::new();
                graph_index
                    .expect("index for graph relations")
                    .regular_pairs(
                        budget,
                        &self.definition.name,
                        &relation.layer,
                        ops,
                        tokens,
                        graph,
                        Some(head),
                        Some(node),
                        Some(&mut route),
                        |_, _, _| Ok(()),
                    )?;
                for (step, node) in route.into_iter().enumerate() {
                    emit(budget, index, step, node)?;
                }
                continue;
            }
            let basic = relation.basic_path();
            let mut parents = BTreeMap::new();
            if basic.is_none() {
                let Some(graph) = graph else { continue };
                enhanced_path_pairs(
                    budget,
                    &self.definition.name,
                    graph,
                    &relation.labels,
                    Some(head),
                    Some(node),
                    Some(&mut parents),
                    |_, _, _| Ok(()),
                )?;
            }
            for step in 0..=tokens.len().max(parents.len()) {
                budget.step(&self.definition.name)?;
                emit(budget, index, step, node)?;
                if node == head && step > 0 {
                    break;
                }
                node = if let Some(path) = &basic {
                    let EnhancedNodeId::Word { token_index } = node else {
                        break;
                    };
                    let Some(parent) = basic_head_of(token_index, path.head_attribute, tokens)
                    else {
                        break;
                    };
                    parent
                } else {
                    let Some(parent) = parents.get(&node) else {
                        break;
                    };
                    *parent
                };
            }
        }
        Ok(())
    }

    fn public_captures(
        &self,
        candidate: &Candidate,
        output: &OutputBudget<'_>,
    ) -> Result<Box<[Capture]>, MatchResourceError> {
        let count = self
            .captures
            .iter()
            .filter(|descriptor| {
                descriptor.witness.is_none() && candidate.slots[descriptor.id.index()].is_some()
            })
            .count();
        output.reserve_buffer::<Capture>(count.saturating_mul(2))?;
        let heap_bytes = self
            .captures
            .iter()
            .filter(|descriptor| {
                descriptor.witness.is_none() && candidate.slots[descriptor.id.index()].is_some()
            })
            .fold(0usize, |bytes, descriptor| {
                bytes
                    .saturating_add(compact_string_heap_bytes(&descriptor.name))
                    .saturating_add(compact_string_heap_bytes(&descriptor.path))
            });
        output.reserve(heap_bytes)?;
        let mut captures = Vec::with_capacity(count);
        for descriptor in &self.captures {
            if descriptor.witness.is_some() {
                continue;
            }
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
            .chain(assignment.extra.iter().cloned())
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
    range.is_some_and(|(a, b)| match operand.position {
        SpanPosition::Inside => a < b && span.start <= a && b <= span.end,
        SpanPosition::Whole => (a, b) == (span.start, span.end),
        SpanPosition::Head => span.head == Some(a) && b - a == 1,
    }) && kind == span.kind.as_str()
        && operand.metadata_matches(span)
}

enum SpanSearch {
    WholeRepeat {
        /// Deduplicated `(start, end)` span boundaries in ascending order.
        pairs: Vec<(usize, usize)>,
        predicate: Option<PredicateId>,
        single_span_constraint: bool,
    },
    HeadPair {
        /// Deduplicated `(first_pos, second_pos)` head pairs in ascending order.
        pairs: Vec<(usize, usize)>,
        first_capture: CaptureId,
        first_predicate: Option<PredicateId>,
        second_capture: CaptureId,
        second_predicate: Option<PredicateId>,
        single_span_constraint: bool,
    },
}

impl SpanSearch {
    fn for_sentence<S: TokenSequence + ?Sized>(
        program: &Program,
        tokens: &S,
        spans: &[crate::token_match::SentenceSpan],
        budget: &mut MatchBudget<'_>,
    ) -> Result<Option<Self>, MatchResourceError> {
        use crate::fsm::compiler::model::SpanPosition;
        #[cfg(test)]
        if tests::UNPRUNED_ORACLE.get() {
            return Ok(None);
        }
        if program.definition.interpretation.is_some() {
            return Ok(None);
        }
        let span_path_count = program
            .definition
            .annotation_constraints
            .iter()
            .filter(|constraint| matches!(constraint, BoundAnnotationConstraint::SpanPath { .. }))
            .count();
        if span_path_count == 0 {
            return Ok(None);
        }
        let single_span_constraint = span_path_count == 1;

        if program.captures.is_empty()
            && let (
                ExecutionExpr::Repeat {
                    expr: raw_inner, ..
                },
                RuntimeExpr::Repeat {
                    expr: rt_inner,
                    min,
                    max,
                },
            ) = (&program.definition.expr, &program.runtime)
            && let (ExecutionExpr::Token(raw_pred), RuntimeExpr::Token(predicate)) =
                (&**raw_inner, &**rt_inner)
        {
            for constraint in &program.definition.annotation_constraints {
                let BoundAnnotationConstraint::SpanPath { kind, nodes } = constraint else {
                    continue;
                };
                if nodes.len() != 1
                    || nodes[0].capture.is_some()
                    || nodes[0].position != SpanPosition::Whole
                {
                    continue;
                }
                budget.work(&program.definition.name, spans.len())?;
                let mut pairs = Vec::new();
                for span in spans {
                    if span.start < span.end
                        && span.end <= tokens.len()
                        && span.kind.as_str() == kind.as_str()
                        && nodes[0].metadata_matches(span)
                    {
                        let len = span.end - span.start;
                        if len >= *min && max.is_none_or(|upper| len <= upper) {
                            pairs.push((span.start, span.end));
                        }
                    }
                }
                pairs.sort_unstable();
                pairs.dedup();
                return Ok(Some(Self::WholeRepeat {
                    pairs,
                    predicate: (!raw_pred.is_empty()).then_some(*predicate),
                    single_span_constraint,
                }));
            }
        }

        if program.captures.len() == 2
            && let (ExecutionExpr::Sequence(src_seq), RuntimeExpr::Sequence(rt_seq)) =
                (&program.definition.expr, &program.runtime)
            && src_seq.len() == 3
            && rt_seq.len() == 3
            && matches!(
                &src_seq[1],
                ExecutionExpr::Repeat { expr, min: 0, max: None }
                    if matches!(&**expr, ExecutionExpr::Token(pred) if pred.is_empty())
            )
            && let (
                ExecutionExpr::Capture {
                    expr: src_first, ..
                },
                ExecutionExpr::Capture {
                    expr: src_second, ..
                },
                RuntimeExpr::Capture {
                    id: first_capture,
                    expr: rt_first,
                    relations: first_rels,
                },
                RuntimeExpr::Capture {
                    id: second_capture,
                    expr: rt_second,
                    relations: second_rels,
                },
            ) = (&src_seq[0], &src_seq[2], &rt_seq[0], &rt_seq[2])
            && first_rels.is_empty()
            && second_rels.is_empty()
            && first_capture != second_capture
            && first_capture.index() < 2
            && second_capture.index() < 2
            && let (
                ExecutionExpr::Token(raw_first),
                ExecutionExpr::Token(raw_second),
                RuntimeExpr::Token(first_pred),
                RuntimeExpr::Token(second_pred),
            ) = (&**src_first, &**src_second, &**rt_first, &**rt_second)
        {
            for constraint in &program.definition.annotation_constraints {
                let BoundAnnotationConstraint::SpanPath { kind, nodes } = constraint else {
                    continue;
                };
                if nodes.len() != 2
                    || nodes[0].position != SpanPosition::Head
                    || nodes[1].position != SpanPosition::Head
                {
                    continue;
                }
                let (Some(cap0), Some(cap1)) = (nodes[0].capture, nodes[1].capture) else {
                    continue;
                };
                let leaf_is_first = if cap0 == *first_capture && cap1 == *second_capture {
                    true
                } else if cap0 == *second_capture && cap1 == *first_capture {
                    false
                } else {
                    continue;
                };
                budget.work(&program.definition.name, spans.len())?;
                let mut pairs = Vec::new();
                for leaf in spans {
                    let Some(leaf_head) = leaf.head else {
                        continue;
                    };
                    let Some(gov_id) = leaf.governor else {
                        continue;
                    };
                    let Some(gov) = spans.get(gov_id) else {
                        continue;
                    };
                    let Some(gov_head) = gov.head else {
                        continue;
                    };
                    let (first, second) = if leaf_is_first {
                        (leaf_head, gov_head)
                    } else {
                        (gov_head, leaf_head)
                    };
                    if first < second
                        && second < tokens.len()
                        && leaf.kind.as_str() == kind.as_str()
                        && gov.kind.as_str() == kind.as_str()
                        && nodes[0].metadata_matches(leaf)
                        && nodes[1].metadata_matches(gov)
                    {
                        pairs.push((first, second));
                    }
                }
                pairs.sort_unstable();
                pairs.dedup();
                return Ok(Some(Self::HeadPair {
                    pairs,
                    first_capture: *first_capture,
                    first_predicate: (!raw_first.is_empty()).then_some(*first_pred),
                    second_capture: *second_capture,
                    second_predicate: (!raw_second.is_empty()).then_some(*second_pred),
                    single_span_constraint,
                }));
            }
        }

        Ok(None)
    }

    fn covers_all_spans(&self) -> bool {
        match self {
            Self::WholeRepeat {
                single_span_constraint,
                ..
            }
            | Self::HeadPair {
                single_span_constraint,
                ..
            } => *single_span_constraint,
        }
    }

    fn candidates_for_start<S: TokenSequence + ?Sized>(
        &self,
        predicates: &PredicateSession<'_>,
        tokens: &S,
        start: usize,
        cursor: &mut usize,
    ) -> Vec<Candidate> {
        let pairs = match self {
            Self::WholeRepeat { pairs, .. } | Self::HeadPair { pairs, .. } => pairs,
        };
        while *cursor < pairs.len() && pairs[*cursor].0 < start {
            *cursor += 1;
        }
        if *cursor >= pairs.len() || pairs[*cursor].0 != start {
            return Vec::new();
        }
        let mut found = Vec::new();
        match self {
            Self::WholeRepeat { predicate, .. } => {
                while *cursor < pairs.len() && pairs[*cursor].0 == start {
                    let end = pairs[*cursor].1;
                    *cursor += 1;
                    let ok = predicate.is_none_or(|pred| {
                        (start..end).all(|pos| {
                            predicates.matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(
                                pred, tokens, pos,
                            )
                        })
                    });
                    if ok {
                        found.push(Candidate {
                            position: end,
                            slots: Vec::new(),
                            history: Vec::new(),
                            any_order_branches: Vec::new(),
                        });
                    }
                }
            }
            Self::HeadPair {
                first_capture,
                first_predicate,
                second_capture,
                second_predicate,
                ..
            } => {
                let first_ok = first_predicate.is_none_or(|pred| {
                    predicates
                        .matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(pred, tokens, start)
                });
                while *cursor < pairs.len() && pairs[*cursor].0 == start {
                    let second = pairs[*cursor].1;
                    *cursor += 1;
                    if !first_ok {
                        continue;
                    }
                    let second_ok = second_predicate.is_none_or(|pred| {
                        predicates.matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(
                            pred, tokens, second,
                        )
                    });
                    if second_ok {
                        let mut slots = vec![None; 2];
                        slots[first_capture.index()] = Some((start, start + 1));
                        slots[second_capture.index()] = Some((second, second + 1));
                        found.push(Candidate {
                            position: second + 1,
                            slots,
                            history: Vec::new(),
                            any_order_branches: Vec::new(),
                        });
                    }
                }
            }
        }
        found
    }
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

fn endpoint_requires_empty_node(endpoint: &RuntimeEnhancedEndpoint) -> bool {
    let RuntimeEnhancedEndpoint::Graph {
        symbolic, members, ..
    } = endpoint
    else {
        return false;
    };
    !symbolic.is_empty()
        && symbolic.iter().zip(members).all(|(predicate, members)| {
            predicate.iter().zip(members).any(|(atom, members)| {
                if atom.attr.as_str() != "node.kind" {
                    return false;
                }
                let word_matches = match (&atom.value, members) {
                    (AttrValueType::OneOf(_), Some(members)) => members.contains("word"),
                    (AttrValueType::NotIn(_), Some(members)) => !members.contains("word"),
                    _ => scalar_value_matches("word", &atom.value),
                };
                word_matches == atom.complement
            })
        })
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

pub(super) struct EvaluatedSentence<'a, S: ?Sized> {
    tokens: &'a S,
    graph: Option<&'a EnhancedGraph>,
    // Regular paths charge rootedness checks to each definition's work budget.
    basic: Option<SentenceGraphIndex<'a>>,
}

impl<'a, S: ?Sized> EvaluatedSentence<'a, S> {
    pub(super) fn new(tokens: &'a S, graph: Option<&'a EnhancedGraph>) -> Self {
        Self {
            tokens,
            graph,
            basic: None,
        }
    }
}

struct SentenceGraphIndex<'a> {
    basic_usable: bool,
    basic_rooted: Vec<bool>,
    basic_parent: Vec<Option<(usize, &'a str)>>,
    basic_by_head_offsets: Vec<u32>,
    basic_by_head_deps: Vec<u32>,
    enhanced_edges: &'a [EnhancedEdge],
    enh_by_head_offsets: Vec<u32>,
    enh_by_head_edges: Vec<u32>,
    enh_by_dep_offsets: Vec<u32>,
    enh_by_dep_edges: Vec<u32>,
    enh_other_head_edges: Vec<u32>,
    enh_other_dep_edges: Vec<u32>,
}

impl<'a> SentenceGraphIndex<'a> {
    fn build<S: TokenSequence + ?Sized>(
        program: &Program,
        tokens: &'a S,
        graph: Option<&'a EnhancedGraph>,
        budget: &mut MatchBudget<'_>,
    ) -> Result<Self, MatchResourceError> {
        let n = tokens.len();
        let regular_basic = program
            .enhanced_relations
            .iter()
            .any(|r| r.regular.is_some() && matches!(r.layer, RuntimeLayer::Basic { .. }));
        let mut basic_rooted = Vec::new();
        let mut pending = Vec::new();
        if regular_basic {
            budget.work(&program.definition.name, n)?;
            budget.allocate(
                &program.definition.name,
                n.saturating_mul(size_of::<usize>() + size_of::<bool>()),
            )?;
            basic_rooted.resize(n, false);
            pending.reserve_exact(n);
        }
        let mut basic_parent = Vec::new();
        let mut basic_by_head_offsets = Vec::new();
        let mut basic_by_head_deps = Vec::new();
        let mut basic_usable = true;
        let basic_attributes = program
            .enhanced_relations
            .iter()
            .find_map(|relation| match &relation.layer {
                RuntimeLayer::Basic {
                    head_attribute,
                    relation_attribute,
                } => Some((head_attribute, relation_attribute)),
                _ => None,
            })
            .or_else(|| {
                program
                    .graph_filters
                    .first()
                    .map(|filter| (&filter.head_attribute, &filter.relation_attribute))
            });
        if let Some((head_attribute, relation_attribute)) = basic_attributes {
            basic_parent = Vec::with_capacity(n);
            let mut head_counts = vec![0u32; n];
            let mut total_basic = 0usize;
            for token_index in 0..n {
                let edge = if let (
                    Some(AttributeValueRef::Scalar(head)),
                    Some(AttributeValueRef::Scalar(label)),
                ) = (
                    tokens.value_locator(token_index, head_attribute),
                    tokens.value_locator(token_index, relation_attribute),
                ) {
                    let head = head.parse::<usize>().ok();
                    basic_usable &=
                        head.is_some_and(|id| id <= n) && !label.is_empty() && label != "_";
                    if regular_basic && head == Some(0) && !label.is_empty() && label != "_" {
                        pending.push(token_index);
                    }
                    head.filter(|head| (1..=n).contains(head))
                        .map(|head| (head - 1, label))
                } else {
                    basic_usable = false;
                    None
                };
                if let Some((head, _)) = edge {
                    head_counts[head] += 1;
                    total_basic += 1;
                }
                basic_parent.push(edge);
            }
            basic_by_head_offsets = Vec::with_capacity(n + 1);
            let mut offset = 0u32;
            for &count in &head_counts {
                basic_by_head_offsets.push(offset);
                offset += count;
            }
            basic_by_head_offsets.push(offset);
            basic_by_head_deps = vec![0u32; total_basic];
            let mut cursor = basic_by_head_offsets[..n].to_vec();
            for (dep, edge) in basic_parent.iter().enumerate() {
                if let Some((head, _)) = *edge {
                    let slot = cursor[head] as usize;
                    basic_by_head_deps[slot] = dep as u32;
                    cursor[head] += 1;
                }
            }
        }

        let enhanced_edges = graph.map_or(&[][..], EnhancedGraph::edges);
        let mut enh_by_head_offsets = Vec::new();
        let mut enh_by_head_edges = Vec::new();
        let mut enh_by_dep_offsets = Vec::new();
        let mut enh_by_dep_edges = Vec::new();
        let mut enh_other_head_edges = Vec::new();
        let mut enh_other_dep_edges = Vec::new();
        if program.has_enhanced_relations() && !enhanced_edges.is_empty() {
            let mut head_counts = vec![0u32; n];
            let mut dep_counts = vec![0u32; n];
            let mut total_word_heads = 0usize;
            let mut total_word_deps = 0usize;
            for (edge_idx, edge) in enhanced_edges.iter().enumerate() {
                let EnhancedHead::Node(head) = edge.head() else {
                    continue;
                };
                match head {
                    EnhancedNodeId::Word { token_index } if token_index < n => {
                        head_counts[token_index] += 1;
                        total_word_heads += 1;
                    }
                    _ => enh_other_head_edges.push(edge_idx as u32),
                }
                match edge.dependent() {
                    EnhancedNodeId::Word { token_index } if token_index < n => {
                        dep_counts[token_index] += 1;
                        total_word_deps += 1;
                    }
                    _ => enh_other_dep_edges.push(edge_idx as u32),
                }
            }
            enh_by_head_offsets = Vec::with_capacity(n + 1);
            let mut offset = 0u32;
            for &count in &head_counts {
                enh_by_head_offsets.push(offset);
                offset += count;
            }
            enh_by_head_offsets.push(offset);
            enh_by_head_edges = vec![0u32; total_word_heads];
            let mut head_cursor = enh_by_head_offsets[..n].to_vec();

            enh_by_dep_offsets = Vec::with_capacity(n + 1);
            let mut dep_offset = 0u32;
            for &count in &dep_counts {
                enh_by_dep_offsets.push(dep_offset);
                dep_offset += count;
            }
            enh_by_dep_offsets.push(dep_offset);
            enh_by_dep_edges = vec![0u32; total_word_deps];
            let mut dep_cursor = enh_by_dep_offsets[..n].to_vec();

            for (edge_idx, edge) in enhanced_edges.iter().enumerate() {
                let EnhancedHead::Node(head) = edge.head() else {
                    continue;
                };
                if let EnhancedNodeId::Word { token_index } = head
                    && token_index < n
                {
                    let slot = head_cursor[token_index] as usize;
                    enh_by_head_edges[slot] = edge_idx as u32;
                    head_cursor[token_index] += 1;
                }
                if let EnhancedNodeId::Word { token_index } = edge.dependent()
                    && token_index < n
                {
                    let slot = dep_cursor[token_index] as usize;
                    enh_by_dep_edges[slot] = edge_idx as u32;
                    dep_cursor[token_index] += 1;
                }
            }
        }

        let mut index = Self {
            basic_usable,
            basic_rooted,
            basic_parent,
            basic_by_head_offsets,
            basic_by_head_deps,
            enhanced_edges,
            enh_by_head_offsets,
            enh_by_head_edges,
            enh_by_dep_offsets,
            enh_by_dep_edges,
            enh_other_head_edges,
            enh_other_dep_edges,
        };
        while let Some(rooted) = pending.pop() {
            index.basic_rooted[rooted] = true;
            for &child in index.basic_children(rooted) {
                budget.step(&program.definition.name)?;
                let child = child as usize;
                if let Some((_, label)) = index.basic_parent[child]
                    && !label.is_empty()
                    && label != "_"
                {
                    pending.push(child);
                }
            }
        }
        Ok(index)
    }

    fn matching_children<'b>(
        &'b self,
        head: usize,
        labels: &'b RelationLabels<RelationLabel>,
    ) -> impl Iterator<Item = usize> + 'b {
        self.basic_children(head)
            .iter()
            .map(|&i| i as usize)
            .filter(|&i| {
                self.basic_parent[i].is_some_and(|(_, label)| relation_label_matches(labels, label))
            })
    }

    #[inline]
    fn basic_children(&self, head: usize) -> &[u32] {
        let Some(&start) = self.basic_by_head_offsets.get(head) else {
            return &[];
        };
        let end = self.basic_by_head_offsets[head + 1];
        &self.basic_by_head_deps[start as usize..end as usize]
    }

    #[inline]
    fn enh_edges_for_head(&self, node: EnhancedNodeId) -> &[u32] {
        match node {
            EnhancedNodeId::Word { token_index }
                if token_index + 1 < self.enh_by_head_offsets.len() =>
            {
                let start = self.enh_by_head_offsets[token_index] as usize;
                let end = self.enh_by_head_offsets[token_index + 1] as usize;
                &self.enh_by_head_edges[start..end]
            }
            _ => &self.enh_other_head_edges,
        }
    }

    #[inline]
    fn enh_edges_for_dep(&self, node: EnhancedNodeId) -> &[u32] {
        match node {
            EnhancedNodeId::Word { token_index }
                if token_index + 1 < self.enh_by_dep_offsets.len() =>
            {
                let start = self.enh_by_dep_offsets[token_index] as usize;
                let end = self.enh_by_dep_offsets[token_index + 1] as usize;
                &self.enh_by_dep_edges[start..end]
            }
            _ => &self.enh_other_dep_edges,
        }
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
    graph_index: &SentenceGraphIndex<'_>,
    assignment: &mut GraphAssignment,
    out: &mut Vec<GraphAssignment>,
    admissible: &dyn Fn(&GraphAssignment) -> bool,
) -> Result<(), MatchResourceError> {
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
            budget,
            pattern,
            relations,
            candidate,
            tokens,
            graph,
            graph_index,
            assignment,
        )? {
            budget.assignment(pattern, assignment.estimated_bytes())?;
            out.push(assignment.clone());
        }
        return Ok(());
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
            graph_index,
            assignment,
            out,
            admissible,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn visit_edge<S: TokenSequence + ?Sized>(
        budget: &mut MatchBudget<'_>,
        pattern: &str,
        relations: &[RuntimeEnhancedRelation],
        index: usize,
        relation: &RuntimeEnhancedRelation,
        candidate: &Candidate,
        tokens: &S,
        graph: Option<&EnhancedGraph>,
        graph_index: &SentenceGraphIndex<'_>,
        assignment: &mut GraphAssignment,
        out: &mut Vec<GraphAssignment>,
        admissible: &dyn Fn(&GraphAssignment) -> bool,
        head: EnhancedNodeId,
        dependent: EnhancedNodeId,
        label: Option<&str>,
    ) -> Result<(), MatchResourceError> {
        let Some(inserted_head) = try_bind_enhanced_endpoint(
            budget,
            pattern,
            &relation.head,
            head,
            candidate,
            tokens,
            graph,
            &mut assignment.nodes,
        )?
        else {
            return Ok(());
        };
        let inserted_dep = match try_bind_enhanced_endpoint(
            budget,
            pattern,
            &relation.dependent,
            dependent,
            candidate,
            tokens,
            graph,
            &mut assignment.nodes,
        ) {
            Ok(Some(inserted)) => inserted,
            Ok(None) => {
                if let Some(name) = inserted_head {
                    assignment.nodes.remove(name);
                }
                return Ok(());
            }
            Err(error) => {
                if let Some(name) = inserted_head {
                    assignment.nodes.remove(name);
                }
                return Err(error);
            }
        };
        let mut inserted_edge = None;
        let result = (|| -> Result<(), MatchResourceError> {
            if let (Some(name), Some(label)) = (&relation.edge, label) {
                if let Some((existing_head, existing_dep, existing_label)) =
                    assignment.edges.get(name)
                {
                    if *existing_head != head
                        || *existing_dep != dependent
                        || existing_label.as_str() != label
                    {
                        return Ok(());
                    }
                } else {
                    let before = btree_storage_bytes::<
                        compact_str::CompactString,
                        (EnhancedNodeId, EnhancedNodeId, compact_str::CompactString),
                    >(assignment.edges.len());
                    let after = btree_storage_bytes::<
                        compact_str::CompactString,
                        (EnhancedNodeId, EnhancedNodeId, compact_str::CompactString),
                    >(assignment.edges.len() + 1);
                    budget.allocate(
                        pattern,
                        after
                            .saturating_sub(before)
                            .saturating_add(compact_string_heap_bytes(name))
                            .saturating_add(label.len()),
                    )?;
                    assignment
                        .edges
                        .insert(name.clone(), (head, dependent, label.into()));
                    inserted_edge = Some(name);
                }
            }
            if !admissible(assignment) {
                return Ok(());
            }
            enhanced_assignments_from(
                budget,
                pattern,
                relations,
                index + 1,
                candidate,
                tokens,
                graph,
                graph_index,
                assignment,
                out,
                admissible,
            )
        })();
        if let Some(name) = inserted_edge {
            assignment.edges.remove(name);
        }
        if let Some(name) = inserted_dep {
            assignment.nodes.remove(name);
        }
        if let Some(name) = inserted_head {
            assignment.nodes.remove(name);
        }
        result
    }

    let bound_head = enhanced_endpoint_assignment(&relation.head, candidate, tokens, assignment);
    let bound_dependent =
        enhanced_endpoint_assignment(&relation.dependent, candidate, tokens, assignment);
    if (bound_head.is_none() && !matches!(relation.head, RuntimeEnhancedEndpoint::Graph { .. }))
        || (bound_dependent.is_none()
            && !matches!(relation.dependent, RuntimeEnhancedEndpoint::Graph { .. }))
    {
        return Ok(());
    }
    if relation.extent == RelationExtent::Edge {
        match &relation.layer {
            RuntimeLayer::Enhanced => {
                budget.work(pattern, graph_index.enhanced_edges.len())?;
                match (bound_head, bound_dependent) {
                    (Some(h), Some(d)) => {
                        let by_h = graph_index.enh_edges_for_head(h);
                        let by_d = graph_index.enh_edges_for_dep(d);
                        let candidates = if by_h.len() <= by_d.len() { by_h } else { by_d };
                        for &edge_idx in candidates {
                            let edge = &graph_index.enhanced_edges[edge_idx as usize];
                            if edge.head() == EnhancedHead::Node(h)
                                && edge.dependent() == d
                                && relation_label_matches(&relation.labels, edge.relation())
                            {
                                visit_edge(
                                    budget,
                                    pattern,
                                    relations,
                                    index,
                                    relation,
                                    candidate,
                                    tokens,
                                    graph,
                                    graph_index,
                                    assignment,
                                    out,
                                    admissible,
                                    h,
                                    d,
                                    Some(edge.relation()),
                                )?;
                            }
                        }
                    }
                    (Some(h), None) => {
                        for &edge_idx in graph_index.enh_edges_for_head(h) {
                            let edge = &graph_index.enhanced_edges[edge_idx as usize];
                            if edge.head() == EnhancedHead::Node(h)
                                && relation_label_matches(&relation.labels, edge.relation())
                            {
                                visit_edge(
                                    budget,
                                    pattern,
                                    relations,
                                    index,
                                    relation,
                                    candidate,
                                    tokens,
                                    graph,
                                    graph_index,
                                    assignment,
                                    out,
                                    admissible,
                                    h,
                                    edge.dependent(),
                                    Some(edge.relation()),
                                )?;
                            }
                        }
                    }
                    (None, Some(d)) => {
                        for &edge_idx in graph_index.enh_edges_for_dep(d) {
                            let edge = &graph_index.enhanced_edges[edge_idx as usize];
                            let EnhancedHead::Node(h) = edge.head() else {
                                continue;
                            };
                            if edge.dependent() == d
                                && relation_label_matches(&relation.labels, edge.relation())
                            {
                                visit_edge(
                                    budget,
                                    pattern,
                                    relations,
                                    index,
                                    relation,
                                    candidate,
                                    tokens,
                                    graph,
                                    graph_index,
                                    assignment,
                                    out,
                                    admissible,
                                    h,
                                    d,
                                    Some(edge.relation()),
                                )?;
                            }
                        }
                    }
                    (None, None) => {
                        for edge in graph_index.enhanced_edges {
                            let EnhancedHead::Node(h) = edge.head() else {
                                continue;
                            };
                            if relation_label_matches(&relation.labels, edge.relation()) {
                                visit_edge(
                                    budget,
                                    pattern,
                                    relations,
                                    index,
                                    relation,
                                    candidate,
                                    tokens,
                                    graph,
                                    graph_index,
                                    assignment,
                                    out,
                                    admissible,
                                    h,
                                    edge.dependent(),
                                    Some(edge.relation()),
                                )?;
                            }
                        }
                    }
                }
            }
            RuntimeLayer::Basic { .. } => {
                budget.work(pattern, tokens.len())?;
                if matches!(bound_head, Some(EnhancedNodeId::Empty { .. }))
                    || matches!(bound_dependent, Some(EnhancedNodeId::Empty { .. }))
                {
                    return Ok(());
                }
                match (bound_head, bound_dependent) {
                    (expected_head, Some(EnhancedNodeId::Word { token_index: dep })) => {
                        if let Some((head, label)) =
                            graph_index.basic_parent.get(dep).copied().flatten()
                        {
                            let head_node = EnhancedNodeId::Word { token_index: head };
                            if expected_head.is_none_or(|h| h == head_node)
                                && relation_label_matches(&relation.labels, label)
                            {
                                visit_edge(
                                    budget,
                                    pattern,
                                    relations,
                                    index,
                                    relation,
                                    candidate,
                                    tokens,
                                    graph,
                                    graph_index,
                                    assignment,
                                    out,
                                    admissible,
                                    head_node,
                                    EnhancedNodeId::Word { token_index: dep },
                                    Some(label),
                                )?;
                            }
                        }
                    }
                    (Some(EnhancedNodeId::Word { token_index: head }), None) => {
                        let head_node = EnhancedNodeId::Word { token_index: head };
                        for &dep_u32 in graph_index.basic_children(head) {
                            let dep = dep_u32 as usize;
                            let Some((_, label)) = graph_index.basic_parent[dep] else {
                                continue;
                            };
                            if relation_label_matches(&relation.labels, label) {
                                visit_edge(
                                    budget,
                                    pattern,
                                    relations,
                                    index,
                                    relation,
                                    candidate,
                                    tokens,
                                    graph,
                                    graph_index,
                                    assignment,
                                    out,
                                    admissible,
                                    head_node,
                                    EnhancedNodeId::Word { token_index: dep },
                                    Some(label),
                                )?;
                            }
                        }
                    }
                    (None, None) => {
                        for (dep, edge) in graph_index.basic_parent.iter().enumerate() {
                            let Some((head, label)) = *edge else {
                                continue;
                            };
                            if relation_label_matches(&relation.labels, label) {
                                visit_edge(
                                    budget,
                                    pattern,
                                    relations,
                                    index,
                                    relation,
                                    candidate,
                                    tokens,
                                    graph,
                                    graph_index,
                                    assignment,
                                    out,
                                    admissible,
                                    EnhancedNodeId::Word { token_index: head },
                                    EnhancedNodeId::Word { token_index: dep },
                                    Some(label),
                                )?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    } else {
        let mut visit = |budget: &mut MatchBudget<'_>, head, dependent| {
            visit_edge(
                budget,
                pattern,
                relations,
                index,
                relation,
                candidate,
                tokens,
                graph,
                graph_index,
                assignment,
                out,
                admissible,
                head,
                dependent,
                None,
            )
        };
        if let Some(ops) = &relation.regular {
            graph_index.regular_pairs(
                budget,
                pattern,
                &relation.layer,
                ops,
                tokens,
                graph,
                bound_head,
                bound_dependent,
                None,
                visit,
            )?;
        } else if let Some(path) = relation.basic_path() {
            let range = match bound_dependent {
                Some(EnhancedNodeId::Word { token_index }) => token_index..token_index + 1,
                Some(EnhancedNodeId::Empty { .. }) => 0..0,
                None => 0..tokens.len(),
            };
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
                            visit(budget, head, dependent)?;
                        }
                        Ok(())
                    },
                )?;
            }
        } else if let Some(graph) = graph {
            enhanced_path_pairs(
                budget,
                pattern,
                graph,
                &relation.labels,
                bound_head,
                bound_dependent,
                None,
                visit,
            )?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn enhanced_path_pairs(
    budget: &mut MatchBudget<'_>,
    pattern: &str,
    graph: &EnhancedGraph,
    labels: &RelationLabels<RelationLabel>,
    head: Option<EnhancedNodeId>,
    dependent: Option<EnhancedNodeId>,
    mut parents: Option<&mut BTreeMap<EnhancedNodeId, EnhancedNodeId>>,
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
                if let Some(parents) = parents.as_deref_mut() {
                    let bytes =
                        btree_storage_bytes::<EnhancedNodeId, EnhancedNodeId>(parents.len() + 1)
                            .saturating_sub(btree_storage_bytes::<EnhancedNodeId, EnhancedNodeId>(
                                parents.len(),
                            ));
                    budget.allocate(pattern, bytes)?;
                    parents.insert(to, node);
                }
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

#[allow(clippy::too_many_arguments)]
fn enhanced_negative_relations_hold<S: TokenSequence + ?Sized>(
    budget: &mut MatchBudget<'_>,
    pattern: &str,
    relations: &[RuntimeEnhancedRelation],
    candidate: &Candidate,
    tokens: &S,
    graph: Option<&EnhancedGraph>,
    graph_index: &SentenceGraphIndex<'_>,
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
        if let Some(ops) = &relation.regular {
            if matches!(relation.layer, RuntimeLayer::Basic { .. })
                && (!graph_index.rooted(head) || !graph_index.rooted(dependent))
            {
                return Ok(false);
            }
            if graph_index.regular_pairs(
                budget,
                pattern,
                &relation.layer,
                ops,
                tokens,
                graph,
                Some(head),
                Some(dependent),
                None,
                |_, _, _| Ok(()),
            )? {
                return Ok(false);
            }
            continue;
        }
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
                None,
                |_, _, _| Ok(()),
            )? {
                return Ok(false);
            }
            continue;
        }
        match &relation.layer {
            RuntimeLayer::Enhanced => {
                let by_h = graph_index.enh_edges_for_head(head);
                let by_d = graph_index.enh_edges_for_dep(dependent);
                let candidates = if by_h.len() <= by_d.len() { by_h } else { by_d };
                budget.work(pattern, candidates.len().max(1))?;
                for &edge_idx in candidates {
                    let edge = &graph_index.enhanced_edges[edge_idx as usize];
                    if edge.head() == EnhancedHead::Node(head)
                        && edge.dependent() == dependent
                        && relation_label_matches(&relation.labels, edge.relation())
                    {
                        return Ok(false);
                    }
                }
            }
            RuntimeLayer::Basic { .. } => {
                budget.step(pattern)?;
                if let (
                    EnhancedNodeId::Word { token_index: h },
                    EnhancedNodeId::Word { token_index: d },
                ) = (head, dependent)
                    && let Some((actual_head, label)) =
                        graph_index.basic_parent.get(d).copied().flatten()
                    && actual_head == h
                    && relation_label_matches(&relation.labels, label)
                {
                    return Ok(false);
                }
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

/// Returns the name of a newly inserted binding so the caller can undo it
/// during backtracking. The outer option indicates whether the endpoint matched.
#[allow(clippy::too_many_arguments)]
fn try_bind_enhanced_endpoint<'a, S: TokenSequence + ?Sized>(
    budget: &mut MatchBudget<'_>,
    pattern: &str,
    endpoint: &'a RuntimeEnhancedEndpoint,
    node: EnhancedNodeId,
    candidate: &Candidate,
    tokens: &S,
    graph: Option<&EnhancedGraph>,
    assignments: &mut BTreeMap<compact_str::CompactString, EnhancedNodeId>,
) -> Result<Option<Option<&'a compact_str::CompactString>>, MatchResourceError> {
    match endpoint {
        RuntimeEnhancedEndpoint::Surface(capture) => {
            if candidate.slots[capture.index()].is_some_and(|(start, end)| {
                end == start + 1 && node == EnhancedNodeId::Word { token_index: start }
            }) {
                Ok(Some(None))
            } else {
                Ok(None)
            }
        }
        RuntimeEnhancedEndpoint::BasicHead {
            dependent,
            head_attribute,
        } => {
            if derived_basic_head(*dependent, head_attribute, candidate, tokens) == Some(node) {
                Ok(Some(None))
            } else {
                Ok(None)
            }
        }
        RuntimeEnhancedEndpoint::Graph {
            name,
            symbolic,
            members,
        } => {
            let already_bound = if let Some(&assigned) = assignments.get(name) {
                if assigned != node {
                    return Ok(None);
                }
                true
            } else {
                false
            };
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
            if !matches {
                return Ok(None);
            }
            if already_bound {
                Ok(Some(None))
            } else {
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
                Ok(Some(Some(name)))
            }
        }
    }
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
    basic_head_of(dependent_start, head_attribute, tokens)
}

fn basic_head_of<S: TokenSequence + ?Sized>(
    dependent_start: usize,
    head_attribute: &AttributeLocator,
    tokens: &S,
) -> Option<EnhancedNodeId> {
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
    predicate.iter().enumerate().all(|(index, atom)| {
        let members = members.get(index).and_then(Option::as_ref);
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
    variable_attributes: &mut Vec<(AttributeLocator, usize)>,
) -> RuntimeExpr {
    match expr {
        ExecutionExpr::Token(predicate) => RuntimeExpr::Token(predicates.intern(predicate)),
        ExecutionExpr::ValueTest {
            slot,
            predicate,
            attribute,
            ..
        } => {
            let index = variable_attributes
                .iter()
                .position(|(locator, index)| index == slot && locator.key() == attribute)
                .unwrap_or_else(|| {
                    let index = variable_attributes.len();
                    variable_attributes
                        .push((AttributeLocator::symbolic(attribute.clone()), *slot));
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
    trace: bool,
    attributes: &'a [(AttributeLocator, usize)],
    pattern: &'a str,
    budget: &'a mut MatchBudget<'output>,
    error: Option<MatchResourceError>,
}

fn match_value_test<S: TokenSequence + ?Sized>(
    tokens: &S,
    slots: &mut [Option<(usize, usize)>],
    attributes: &[(AttributeLocator, usize)],
    position: usize,
    attribute: usize,
) -> bool {
    let Some(AttributeValueRef::Scalar(value)) =
        tokens.value_locator(position, &attributes[attribute].0)
    else {
        return false;
    };
    let index = slots.len() - 1 - attributes[attribute].1;
    let bound = &mut slots[index];
    if let Some((bound_position, bound_attribute)) = *bound {
        tokens.value_locator(bound_position, &attributes[bound_attribute].0)
            == Some(AttributeValueRef::Scalar(value))
    } else {
        *bound = Some((position, attribute));
        true
    }
}

trait ValueSearch {
    fn trace(&self) -> bool {
        false
    }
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
    fn trace(&self) -> bool {
        self.trace
    }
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
            .saturating_add(std::mem::size_of_val(candidate.history.as_slice()))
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
                // A single token produces at most one successor. Value searches
                // still need the separate charges for a capture and its child.
                let (step, capture) = match expression {
                    RuntimeExpr::Capture {
                        id,
                        expr,
                        relations,
                    } if !V::HAS_VALUES => (expr.as_ref(), Some((*id, relations.as_ref()))),
                    _ => (expression, None),
                };
                #[cfg(test)]
                let step = if tests::UNPRUNED_ORACLE.get() {
                    expression
                } else {
                    step
                };
                if let RuntimeExpr::Token(predicate) = step {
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
                        let start = candidate.position;
                        candidate.position += usize::from(matched);
                        let Some((id, relations)) = capture else {
                            return matched;
                        };
                        let retained = matched
                            && candidate.bind_capture(
                                id,
                                start,
                                relations,
                                tokens,
                                variable.trace(),
                            );
                        #[cfg(feature = "bench-instrumentation")]
                        predicates.record_candidates(usize::from(retained), usize::from(retained));
                        retained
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
                );
                if variable.trace() {
                    let mut joined = Vec::new();
                    for next in held {
                        for other in &reachable {
                            if !variable.charge(&next, 1) {
                                return Vec::new();
                            }
                            if next.position == other.position {
                                let mut path = next.clone();
                                path.history
                                    .extend_from_slice(&other.history[candidate.history.len()..]);
                                joined.push(path);
                            }
                        }
                    }
                    held = joined;
                } else {
                    let ends = reachable
                        .into_iter()
                        .map(|other| other.position)
                        .collect::<BTreeSet<_>>();
                    held.retain(|next| ends.contains(&next.position));
                }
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
                candidate.bind_capture(*id, start, relations, tokens, variable.trace())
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
                history: candidate.history.clone(),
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
        .filter(|candidate| {
            seen.insert((
                candidate.position,
                candidate.slots.clone(),
                candidate.history.clone(),
            ))
        })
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
        ExecutionExpr::Capture {
            id,
            name,
            path,
            witness,
            span,
            ..
        } => Some(CaptureDescriptor {
            source_span: span.byte_range(),
            witness: witness.clone(),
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
                include_str!("../../../../patterns/dependency-structure/nonprojectivity.lx"),
            ),
            (
                "ud-subtree-profile.lx",
                include_str!("../../../../patterns/dependency-structure/subtree-profiles.lx"),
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
        pattern echo := unit:[] []{0,2} same_as($unit, by=text).
        pattern bounded := h:[] []{0,2} d:[upos=NOUN] where $h -[*]-> $d.
        pattern pair := (?<h> [upos=VERB]) []* (?<d> [upos=NOUN]) where $h -[obj]-> $d.
        pattern pair_any := any_order((?<h> []), (?<d> [upos=NOUN])) where $h -[obj|nmod]-> $d.
        pattern nested := (?<a> []) []* (?<b> []) []* (?<c> []) []* (?<d> [])
            where $a -[*]-> $d, $b -[*]-> $c.
        pattern star := any_order((?<h> []), (?<a> []), (?<b> []), (?<c> []))
            where $h -[obj]-> $a, $h -[*]-> $b, $h -[nmod]-> $c.
        pattern chain := any_order((?<a> []), (?<b> []), (?<c> []), (?<d> []))
            where $a -[*]-> $b, $b -[*]-> $c, $c -[*]-> $d.
        pattern isolated := h:[] where parent:[] -[*]-> $h, not $h -[family(obj)]-> _.
        pattern children := h:[] where $h -[*]-> d:[], count($h -[obj|nmod]-> [upos=NOUN]) as $k.
        pattern mixed := h:[] where $h -[enhanced *]-> d:[], $h -[obj]-> [upos=NOUN].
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

    #[hegel::test(test_cases = 100, derandomize = true)]
    fn forward_and_inverse_regular_paths_publish_the_same_pairs_as_transitive_closure(
        tc: hegel::TestCase,
    ) {
        let sentence = draw_sentence(&tc);
        tc.note(&sentence);
        let read = crate::corpus::conllu::Reader::new(sentence.as_bytes(), "paths")
            .next()
            .unwrap()
            .unwrap();
        let query = |clause: String| {
            let source = format!("p := v:[] where {clause}.");
            let bound = compile_catalog(
                PatternSource::named("paths.lx", &source),
                CompileLimits::default(),
            )
            .unwrap()
            .matcher
            .bind(&crate::corpus::conllu::token_schema())
            .unwrap();
            let input = BoundSentenceInput::new(
                read.project(bound.projection()).unwrap(),
                EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
            );
            bound.find_matches_input(&input).unwrap()
        };
        for layer in ["", "enhanced "] {
            let expected = query(format!("$v -[{layer}+ *]-> d:[]"));
            assert_eq!(
                query(format!("$v -[{layer}path((obj | .)+)]-> d:[]")),
                expected
            );
            assert_eq!(query(format!("d:[] -[{layer}path(^.+)]-> $v")), expected);
        }
    }

    #[hegel::test(test_cases = 200, derandomize = true)]
    fn graph_head_filters_match_a_parent_walk_and_child_census(tc: hegel::TestCase) {
        let sentence = draw_sentence(&tc)
            .lines()
            .map(|line| {
                let mut fields = line.split('\t').collect::<Vec<_>>();
                if !fields[0].contains('.')
                    && tc.draw(generators::integers::<u8>().max_value(3)) == 0
                {
                    fields[3] = "_";
                }
                fields.join("\t") + "\n"
            })
            .collect::<String>();
        tc.note(&sentence);
        let expected = graph_filter_oracle(&sentence);
        tc.target(expected.len() as f64);
        let read = crate::corpus::conllu::Reader::new(sentence.as_bytes(), "filters")
            .next()
            .unwrap()
            .unwrap();
        for edge in [
            "$v -[path(nmod* obj)]-> n:[text=w & lemma=w]",
            "n:[text=w & lemma=w] -[path(^obj ^nmod*)]-> $v",
        ] {
            let source = format!(
                "
                absent := v:[] where {edge}, not $n -[obj]-> [upos=NOUN].
                present := v:[] where $n -[obj]-> [upos=NOUN], {edge}.
                census := v:[] where {edge}, count($n -[obj]-> [upos=NOUN]) as $k.
            "
            );
            let bound = compile_catalog(
                PatternSource::named("filters.lx", &source),
                CompileLimits::default(),
            )
            .unwrap()
            .matcher
            .bind(&crate::corpus::conllu::token_schema())
            .unwrap();
            let input = BoundSentenceInput::new(
                read.project(bound.projection()).unwrap(),
                EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
            );
            assert_eq!(
                bound.find_matches_input(&input).unwrap(),
                expected,
                "{edge}"
            );
        }
    }

    fn graph_filter_oracle(sentence: &str) -> Vec<crate::fsm::Match> {
        use crate::corpus::conllu::EnhancedNodeId;
        use crate::fsm::{Capture, GraphBinding, GraphNodeAttribute, Match};
        use crate::token_match::AttributeKey;

        let words: Vec<_> = sentence
            .lines()
            .map(|line| line.split('\t').collect::<Vec<_>>())
            .filter(|row| !row[0].contains('.'))
            .collect();
        let parent = |i: usize| words[i][6].parse::<usize>().unwrap().checked_sub(1);
        let mut expected = Vec::new();
        for (n, row) in words.iter().enumerate() {
            if row[7] != "obj" {
                continue;
            }
            let children =
                (0..words.len()).filter(|&i| parent(i) == Some(n) && words[i][7] == "obj");
            let missing = children.clone().any(|i| words[i][3] == "_");
            let count = children.filter(|&i| words[i][3] == "NOUN").count();
            let existence = match (count, missing) {
                (0, true) => None,
                (0, false) => Some("absent"),
                _ => Some("present"),
            };

            let attribute = |name: &str, value: &str| GraphNodeAttribute {
                name: AttributeKey::new(name).unwrap(),
                value: value.into(),
            };
            let node = GraphBinding::Node {
                name: "n".into(),
                node: EnhancedNodeId::Word { token_index: n },
                attributes: [
                    attribute("node.kind", "word"),
                    attribute("node.id", row[0]),
                    attribute("text", row[1]),
                    attribute("lemma", row[2]),
                    attribute("upos", row[3]),
                ]
                .into_iter()
                .filter(|a| a.value != "_")
                .collect(),
            };
            let mut v = parent(n).unwrap();
            loop {
                for pattern in std::iter::once("census").chain(existence) {
                    let mut bindings = vec![node.clone()];
                    if pattern == "census" {
                        bindings.push(GraphBinding::Count {
                            name: "k".into(),
                            value: (!missing).then_some(count),
                        });
                    }
                    expected.push(Match {
                        pattern: pattern.into(),
                        start: v,
                        end: v + 1,
                        captures: Box::new([Capture {
                            name: "v".into(),
                            path: format!("{pattern}/v").into(),
                            start: v,
                            end: v + 1,
                        }]),
                        graph_bindings: bindings.into_boxed_slice(),
                        witnesses: Box::default(),
                        interpretations: Box::default(),
                        lexical: None,
                    });
                }
                if words[v][7] != "nmod" {
                    break;
                }
                v = parent(v).unwrap();
            }
        }
        expected.sort_by(|a, b| {
            (a.start, &a.pattern, &a.graph_bindings).cmp(&(b.start, &b.pattern, &b.graph_bindings))
        });
        expected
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
    fn exhausting_a_negative_regular_path_search_returns_a_resource_error() {
        let (bound, input) =
            graph_fixture_with_clauses(1100, "$v -[obj]-> d:[], not $d -[path(^obj nmod)]-> $v");
        assert!(matches!(
            bound.find_matches_input(&input),
            Err(crate::fsm::BoundExecutionError::Resource(
                MatchResourceError::Sentence {
                    resource: "graph work steps",
                    ..
                }
            ))
        ));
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

    #[test]
    fn span_directed_search_publishes_the_unpruned_matches() {
        use crate::token_match::{
            AttributeKind, BoundTokenSentence, SchemaAttribute, SentenceSpan, TokenSchema,
        };
        let source = r#"
            within_span: {kind: "bunsetsu", position: "whole"}
            pattern whole_any := []+.

            within_span: {kind: "bunsetsu", position: "whole", label: "NP"}
            pattern whole_np := [text=x]{1,2}.

            pattern earlier_dep :=
                (?<dependent> []) []* (?<governor> [])
                where span(bunsetsu, $governor.head -> $dependent.head).

            pattern later_dep :=
                (?<governor> [text=x]) []* (?<dependent> [text=y])
                where span(bunsetsu, $governor.head -> $dependent.head).
        "#;
        let catalog = compile_catalog(
            PatternSource::named("span-directed.lx", source),
            CompileLimits::default(),
        )
        .unwrap()
        .matcher;
        let schema =
            TokenSchema::new([SchemaAttribute::new("text", AttributeKind::Scalar).unwrap()])
                .unwrap();
        let bound = catalog.bind(&schema).unwrap();
        let spans = vec![
            SentenceSpan {
                kind: "bunsetsu".into(),
                start: 0,
                end: 2,
                head: Some(0),
                governor: Some(2),
                label: Some("NP".into()),
                annotations: None,
            },
            SentenceSpan {
                kind: "bunsetsu".into(),
                start: 0,
                end: 3,
                head: Some(1),
                governor: Some(2),
                label: Some("VP".into()),
                annotations: None,
            },
            SentenceSpan {
                kind: "bunsetsu".into(),
                start: 2,
                end: 4,
                head: Some(3),
                governor: None,
                label: Some("VP".into()),
                annotations: None,
            },
            SentenceSpan {
                kind: "bunsetsu".into(),
                start: 4,
                end: 5,
                head: Some(4),
                governor: Some(0),
                label: Some("NP".into()),
                annotations: None,
            },
            SentenceSpan {
                kind: "other".into(),
                start: 1,
                end: 4,
                head: Some(1),
                governor: None,
                label: Some("NP".into()),
                annotations: None,
            },
        ];
        let words = BoundTokenSentence::from_projected_values(
            bound.projection(),
            5,
            vec![
                Some("x".into()),
                Some("x".into()),
                Some("y".into()),
                Some("x".into()),
                Some("y".into()),
            ],
        )
        .unwrap()
        .with_spans(spans)
        .unwrap();
        let input = BoundSentenceInput::new(words, EnhancedGraphInput::NotRequested);
        let directed = bound.find_matches_input(&input).unwrap();
        UNPRUNED_ORACLE.set(true);
        let unpruned = bound.find_matches_input(&input);
        UNPRUNED_ORACLE.set(false);
        assert_eq!(directed, unpruned.unwrap());
        assert!(
            directed.iter().any(|m| m.pattern == "whole_any")
                && directed.iter().any(|m| m.pattern == "whole_np")
                && directed.iter().any(|m| m.pattern == "earlier_dep")
                && directed.iter().any(|m| m.pattern == "later_dep"),
            "every span-directed shape must produce matches: {directed:?}"
        );
    }

    #[test]
    fn enhanced_preconditions_and_single_capture_match_unpruned_oracle() {
        let source = r#"
            pattern empty_gapping :=
                (?<overt> [])
                where $overt -[enhanced * as $link]-> (?<elided> [node.kind=empty]),
                      $elided -[enhanced nsubj|obj as $role]-> (?<arg> []).

            pattern relcl_head_anchor :=
                (?<antecedent> [])
                where $antecedent -[enhanced acl:relcl as $clause]-> (?<pred> []),
                      $pred -[enhanced nsubj|obj as $role]-> $antecedent.

            pattern ref_dep_anchor :=
                (?<dep> [dep.head!=0 & dep.rel~/.+/])
                where not basic_head($dep) -[enhanced *]-> $dep,
                      (?<antecedent> []) -[enhanced ref]-> $dep.

            pattern basic_pair :=
                (?<dep> [dep.head!=0 & dep.rel~/.+/])
                where basic_head($dep) -[enhanced * as $e]-> $dep.
        "#;
        let compiled = compile_catalog(
            PatternSource::named("enhanced-fastpath.lx", source),
            CompileLimits::default(),
        )
        .unwrap()
        .matcher;
        let bound = compiled
            .bind(&crate::corpus::conllu::token_schema())
            .unwrap();

        let conllu = concat!(
            "# sent_id = no_empty_no_relcl\n",
            "1\tDogs\tdog\tNOUN\tNNS\t_\t2\tnsubj\t2:nsubj\t_\n",
            "2\trun\trun\tVERB\tVBP\t_\t0\troot\t0:root\t_\n",
            "\n",
            "# sent_id = relcl_and_ref\n",
            "1\tThe\tthe\tDET\tDT\t_\t2\tdet\t2:det\t_\n",
            "2\tbook\tbook\tNOUN\tNN\t_\t0\troot\t0:root|5:obj\t_\n",
            "3\tthat\tthat\tPRON\tWDT\t_\t5\tobj\t2:ref\t_\n",
            "4\tshe\tshe\tPRON\tPRP\t_\t5\tnsubj\t5:nsubj\t_\n",
            "5\tread\tread\tVERB\tVBD\t_\t2\tacl:relcl\t2:acl:relcl\t_\n",
            "\n",
            "# sent_id = gapping_empty\n",
            "1\tSue\tSue\tPROPN\tNNP\t_\t2\tnsubj\t2:nsubj\t_\n",
            "2\tlikes\tlike\tVERB\tVBZ\t_\t0\troot\t0:root\t_\n",
            "3\tcoffee\tcoffee\tNOUN\tNN\t_\t2\tobj\t2:obj\t_\n",
            "4\tand\tand\tCCONJ\tCC\t_\t5\tcc\t5.1:cc\t_\n",
            "5\tBill\tBill\tPROPN\tNNP\t_\t2\tconj\t5.1:nsubj\t_\n",
            "5.1\tlikes\tlike\tVERB\tVBZ\t_\t_\t_\t2:conj:and\t_\n",
            "6\ttea\ttea\tNOUN\tNN\t_\t5\torphan\t5.1:obj\t_\n",
            "\n",
        );

        let mut total_matches = Vec::new();
        for read in crate::corpus::conllu::Reader::new(conllu.as_bytes(), "test") {
            let read = read.unwrap();
            let input = BoundSentenceInput::new(
                read.project(bound.projection()).unwrap(),
                EnhancedGraphInput::Observation(read.enhanced_graph().clone()),
            );
            let fast = bound.find_matches_input(&input).unwrap();
            UNPRUNED_ORACLE.set(true);
            let oracle = bound.find_matches_input(&input).unwrap();
            UNPRUNED_ORACLE.set(false);
            assert_eq!(fast, oracle);
            total_matches.extend(fast);
        }
        assert!(total_matches.iter().any(|m| m.pattern == "empty_gapping"));
        assert!(
            total_matches
                .iter()
                .any(|m| m.pattern == "relcl_head_anchor")
        );
        assert!(total_matches.iter().any(|m| m.pattern == "ref_dep_anchor"));
        assert!(total_matches.iter().any(|m| m.pattern == "basic_pair"));
    }
}
