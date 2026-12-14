use super::diagnostic::{DiagnosticSeverity, EndpointRepair};
use super::model::{ExecutionGraphBindingDecl, ExprTree as _};
use compact_str::CompactString;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

use super::diagnostic::{CompileError, Diagnostic, DiagnosticCode};
use super::model::{
    CaptureId, ExecutionDefinition, ExecutionEnhancedEndpoint, ExecutionExpr, ExecutionRelation,
    ExecutionRoute, RelationLabel, RelationLabels, RelationPolarity, RelationStem, RelationTarget,
    SourceRegistry, SourceSpan,
};
use super::width::{Width, execution_width, visit_execution_widths};

const MAX_BACKREFERENCED_WIDTH: usize = 8;

#[derive(Clone, Serialize)]
pub struct DefinitionInspection {
    name: CompactString,
    #[serde(flatten)]
    width: Width,
    bindings: Vec<Binding>,
    attributes: Vec<crate::token_match::AttributeKey>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Binding {
    Token {
        name: CompactString,
        #[serde(flatten)]
        width: Width,
    },
    Span {
        name: CompactString,
        #[serde(flatten)]
        width: Width,
    },
    Node {
        name: CompactString,
    },
    Edge {
        name: CompactString,
    },
    Count {
        name: CompactString,
    },
    Measure {
        name: CompactString,
    },
}

impl DefinitionInspection {
    fn new(
        definition: &ExecutionDefinition,
        width: Width,
        captures: Vec<(CaptureId, CompactString)>,
        widths: &BTreeMap<CaptureId, Width>,
    ) -> Self {
        let mut bindings = Vec::new();
        for (id, name) in captures {
            let width = widths[&id];
            bindings.push(if width == Width::ONE {
                Binding::Token { name, width }
            } else {
                Binding::Span { name, width }
            });
        }
        for binding in &definition.graph_bindings {
            bindings.push(match binding {
                ExecutionGraphBindingDecl::Node(name) => Binding::Node { name: name.clone() },
                ExecutionGraphBindingDecl::Edge(name) => Binding::Edge { name: name.clone() },
            });
        }
        for relation in &definition.relations {
            if let RelationTarget::Predicate { requirement, .. } = &relation.target
                && let Some(name) = requirement.binding()
            {
                bindings.push(Binding::Count { name: name.clone() });
            }
        }
        for measure in &definition.measures {
            bindings.push(Binding::Measure {
                name: measure.name.clone(),
            });
        }
        Self {
            name: definition.name.clone(),
            width,
            bindings,
            attributes: Vec::new(),
        }
    }

    pub(super) fn attach_attributes(inspections: &mut [Self], analysis: &super::CatalogAnalysis) {
        let mut by_name: BTreeMap<_, _> = inspections
            .iter_mut()
            .map(|item| (&item.name, &mut item.attributes))
            .collect();
        for site in analysis.attribute_references() {
            if let Some(attributes) = by_name.get_mut(&site.definition) {
                attributes.push(site.attribute.clone());
            }
        }
    }
}

pub(crate) fn analyze_program(
    definitions: &mut [ExecutionDefinition],
    sources: &SourceRegistry,
) -> Result<Vec<DefinitionInspection>, CompileError> {
    let mut inspections = Vec::with_capacity(definitions.len());
    for definition in definitions {
        let width = checked_width(&definition.expr, sources)?;
        let mut captures = Vec::new();
        let mut capture_widths = BTreeMap::new();
        let mut same_as_widths = BTreeMap::new();
        visit_execution_widths(&definition.expr, &mut |node, width| match node {
            ExecutionExpr::Capture { id, lookup, .. } => {
                capture_widths
                    .entry(*id)
                    .and_modify(|prior: &mut Width| *prior = prior.or(width))
                    .or_insert_with(|| {
                        if let Some(name) = lookup {
                            captures.push((*id, name.clone()));
                        }
                        width
                    });
            }
            ExecutionExpr::SameAs { .. } => {
                same_as_widths.insert(std::ptr::from_ref(node), width);
            }
            _ => {}
        })
        .map_err(|_| width_overflow())?;
        let mut referenced = BTreeSet::new();
        let mut diagnostics = Vec::new();
        inspect_intersection_operands(&definition.expr, false, sources, &mut diagnostics);
        inspect_any_order_operands(
            &definition.expr,
            &definition.expr,
            sources,
            &mut diagnostics,
        )?;
        inspect_same_as(
            &definition.expr,
            false,
            &same_as_widths,
            &mut referenced,
            sources,
            &mut diagnostics,
        );
        if referenced.len() > 1
            && let Some(span) = first_same_as_span(&definition.expr)
        {
            diagnostics.push(diagnostic(
                sources,
                span,
                DiagnosticCode::MultipleBackreferencedCaptures,
                "one definition may use only one capture identity for span equality",
            ));
        }
        use super::model::{BoundAnnotationConstraint, SpanPosition};
        for constraint in &definition.annotation_constraints {
            let alternate = match constraint {
                BoundAnnotationConstraint::Alternate {
                    capture: (capture, source),
                    ..
                } => capture_widths
                    .get(capture)
                    .filter(|width| width.min != 1 || width.max != Some(1))
                    .map(|_| {
                        (
                            *source,
                            "an alternate reading requires a capture of exactly one token",
                        )
                    }),
                _ => None,
            };
            let invalid_heads = constraint.span_operands().iter().filter_map(|operand| {
                let width = capture_widths.get(&operand.capture?)?;
                (operand.position == SpanPosition::Head && (width.min > 1 || width.max == Some(0)))
                    .then_some((
                        operand.source?,
                        "a span head requires a capture that can cover one token",
                    ))
            });
            for (source, message) in invalid_heads.chain(alternate) {
                diagnostics.push(diagnostic(
                    sources,
                    source,
                    DiagnosticCode::WhereCaptureNotSingleToken,
                    message,
                ));
            }
        }
        let mut check_endpoint = |id: CaptureId, span| {
            let width = capture_widths.get(&id).copied().unwrap_or(Width::UNKNOWN);
            if width == Width::ONE {
                return;
            }
            let width = match width.max {
                Some(_) if width.is_empty() => "∅".to_owned(),
                Some(max) if max == width.min => max.to_string(),
                Some(max) => format!("{}–{max}", width.min),
                None => format!("{}+", width.min),
            };
            let repair = EndpointRepair::SingleWord { width };
            diagnostics.push(
                diagnostic(
                    sources,
                    span,
                    DiagnosticCode::WhereCaptureNotSingleToken,
                    &repair.to_string(),
                )
                .with_endpoint_repair(repair),
            );
        };
        for m in &definition.measures {
            use super::model::MeasureSource;
            if let MeasureSource::Depth(_, id) | MeasureSource::Links { head: id, .. } = &m.source {
                check_endpoint(*id, m.span);
            }
        }
        for relation in &definition.relations {
            if let super::model::RelationHead::Surface(head) = relation.head {
                check_endpoint(head, relation.head_span);
            }
            if let RelationTarget::Captured { capture, span, .. } = &relation.target {
                check_endpoint(*capture, *span);
            }
        }
        for endpoint in graph_constraint_endpoints(definition) {
            match endpoint {
                ExecutionEnhancedEndpoint::Surface(id)
                | ExecutionEnhancedEndpoint::BasicHead(id) => {
                    check_endpoint(*id, definition.span);
                }
                ExecutionEnhancedEndpoint::Graph { .. } => {}
            }
        }
        for (index, relation) in definition.relations.iter().enumerate() {
            for other in &definition.relations[index + 1..] {
                let (
                    RelationTarget::Captured {
                        capture: dependent,
                        polarity,
                        ..
                    },
                    RelationTarget::Captured {
                        capture: other_dependent,
                        polarity: other_polarity,
                        ..
                    },
                ) = (&relation.target, &other.target)
                else {
                    continue;
                };
                if other_dependent != dependent {
                    continue;
                }
                let intersects = relation_labels_intersect(&relation.labels, &other.labels);
                if *polarity == RelationPolarity::Positive
                    && *other_polarity == RelationPolarity::Positive
                    && !intersects
                {
                    diagnostics.push(diagnostic(
                        sources,
                        other.label_span,
                        DiagnosticCode::WhereContradictoryLabels,
                        "two `where` constraints share a dependent capture with disjoint \
                         label sets; a token carries exactly one `dep.rel`, so both can \
                         never hold and this pattern could never match — write one \
                         constraint with `-[a|b]->` if either label will do",
                    ));
                }
                let contradictory = relation.head == other.head
                    && match (polarity, other_polarity) {
                        (RelationPolarity::Positive, RelationPolarity::Negative) => {
                            relation_labels_subset(&relation.labels, &other.labels)
                        }
                        (RelationPolarity::Negative, RelationPolarity::Positive) => {
                            relation_labels_subset(&other.labels, &relation.labels)
                        }
                        _ => false,
                    };
                if contradictory {
                    diagnostics.push(diagnostic(
                        sources,
                        other.label_span,
                        DiagnosticCode::WhereContradictoryExistence,
                        "a negative basic edge covers every label admitted by a positive \
                         edge between the same captured endpoints",
                    ));
                }
            }
        }
        // Anonymous negative existence is a conjunction-wide exclusion. It is
        // contradictory only when it covers every label admitted by a
        // positive constraint on the same head; mere overlap still allows the
        // positive witness to use a label outside the exclusion.
        for (index, relation) in definition.relations.iter().enumerate() {
            for other in &definition.relations[index + 1..] {
                if relation.head != other.head {
                    continue;
                }
                let relation_polarity = relation_existence_polarity(relation);
                let other_polarity = relation_existence_polarity(other);
                let contradictory = if relation_polarity == Some(RelationPolarity::Negative)
                    && other_polarity == Some(RelationPolarity::Positive)
                {
                    relation_labels_subset(&other.labels, &relation.labels)
                } else if relation_polarity == Some(RelationPolarity::Positive)
                    && other_polarity == Some(RelationPolarity::Negative)
                {
                    relation_labels_subset(&relation.labels, &other.labels)
                } else {
                    false
                };
                if contradictory {
                    diagnostics.push(diagnostic(
                        sources,
                        other.label_span,
                        DiagnosticCode::WhereContradictoryExistence,
                        "a negative `where` constraint on this head covers every label \
                         admitted by a positive constraint, so no complete dependency \
                         observation can satisfy both",
                    ));
                }
            }
        }
        for (index, relation) in definition.enhanced_relations.iter().enumerate() {
            for other in &definition.enhanced_relations[index + 1..] {
                if relation.extent != other.extent
                    || relation.layer != other.layer
                    || relation.head != other.head
                    || relation.dependent != other.dependent
                {
                    continue;
                }
                let contradictory = if relation.polarity == RelationPolarity::Negative
                    && other.polarity == RelationPolarity::Positive
                {
                    relation_labels_subset(&other.labels, &relation.labels)
                } else if relation.polarity == RelationPolarity::Positive
                    && other.polarity == RelationPolarity::Negative
                {
                    relation_labels_subset(&relation.labels, &other.labels)
                } else {
                    false
                };
                if contradictory {
                    diagnostics.push(diagnostic(
                        sources,
                        definition.span,
                        DiagnosticCode::WhereContradictoryExistence,
                        "a negative enhanced edge covers every label admitted by a positive \
                         edge between the same endpoints, so no complete enhanced observation \
                         can satisfy both",
                    ));
                }
            }
        }
        // A clause is a conjunction, so every capture it names must be bound
        // in one match. Two operands in different branches of a single-entry
        // alternation never are, and `relations_hold` reads an unbound slot as
        // false — so the definition compiles, binds, and matches nothing with
        // no diagnostic anywhere. The `WhereSelfEdge` defect class again.
        //
        // Checked across the whole clause rather than per constraint:
        // `$c -[x]-> $a, $c -[y]-> $b` fails for exactly the reason
        // `$a -[x]-> $b` does.
        if !definition.relations.is_empty()
            || !definition.enhanced_relations.is_empty()
            || !definition.node_constraints.is_empty()
        {
            let guards = branch_guards(&definition.expr);
            let mut operands: Vec<(CaptureId, SourceSpan)> = Vec::new();
            for relation in &definition.relations {
                if let super::model::RelationHead::Surface(head) = relation.head {
                    operands.push((head, relation.head_span));
                }
                if let RelationTarget::Captured { capture, span, .. } = &relation.target {
                    operands.push((*capture, *span));
                }
            }
            for endpoint in graph_constraint_endpoints(definition) {
                match endpoint {
                    ExecutionEnhancedEndpoint::Surface(capture) => {
                        operands.push((*capture, definition.span));
                    }
                    ExecutionEnhancedEndpoint::BasicHead(dependent) => {
                        operands.push((*dependent, definition.span));
                    }
                    ExecutionEnhancedEndpoint::Graph { .. } => {}
                }
            }
            for (index, (capture, _)) in operands.iter().enumerate() {
                for (other, span) in &operands[index + 1..] {
                    if !provably_exclusive(guards.get(capture), guards.get(other)) {
                        continue;
                    }
                    diagnostics.push(diagnostic(
                        sources,
                        *span,
                        DiagnosticCode::WhereExclusiveCaptures,
                        "two `where` operands are in different branches of one \
                         alternation, so no match can bind both and this pattern \
                         could never match — a clause needs every operand it names \
                         bound in the same match",
                    ));
                }
            }
        }
        if !diagnostics.is_empty() {
            return Err(CompileError::from_diagnostics(diagnostics));
        }
        definition.route = if !referenced.is_empty()
            || definition
                .expr
                .descendants()
                .any(|node| matches!(node, ExecutionExpr::ValueTest { .. }))
            || contains_intersection(&definition.expr)
            || definition.expr.contains_any_order()
            || !definition.measures.is_empty()
            || !definition.annotation_constraints.is_empty()
            || !definition.relations.is_empty()
            || !definition.enhanced_relations.is_empty()
            || !definition.node_constraints.is_empty()
        {
            ExecutionRoute::WholeDefinition
        } else if contains_capture(&definition.expr) {
            ExecutionRoute::CaptureReplay
        } else {
            ExecutionRoute::Dense
        };
        inspections.push(DefinitionInspection::new(
            definition,
            width,
            captures,
            &capture_widths,
        ));
    }
    Ok(inspections)
}

fn graph_constraint_endpoints(
    definition: &ExecutionDefinition,
) -> impl Iterator<Item = &ExecutionEnhancedEndpoint> {
    definition
        .enhanced_relations
        .iter()
        .flat_map(|relation| [&relation.head, &relation.dependent])
        .chain(
            definition
                .node_constraints
                .iter()
                .flat_map(|constraint| constraint.operands.iter()),
        )
}

fn relation_labels_intersect(
    left: &RelationLabels<RelationLabel>,
    right: &RelationLabels<RelationLabel>,
) -> bool {
    match (left, right) {
        (RelationLabels::Any, _) | (_, RelationLabels::Any) => true,
        (RelationLabels::Listed(left), RelationLabels::Listed(right)) => left.iter().any(|left| {
            right
                .iter()
                .any(|right| relation_label_intersects(left, right))
        }),
    }
}

fn stems_intersect(left: &RelationStem, right: &RelationStem) -> bool {
    match (left, right) {
        (RelationStem::Exact(exact), _) => right.matches(exact),
        (_, RelationStem::Exact(exact)) => left.matches(exact),
        (RelationStem::SubtypeOf(left), RelationStem::SubtypeOf(right)) => left == right,
    }
}

fn relation_label_intersects(left: &RelationLabel, right: &RelationLabel) -> bool {
    use RelationLabel::{Deep, Plain};
    use RelationPolarity::{Negative, Positive};

    match (left, right) {
        (Plain(left), Plain(right)) => stems_intersect(left, right),
        (Plain(RelationStem::Exact(exact)), Deep(_)) => right.matches(exact),
        (Deep(_), Plain(RelationStem::Exact(exact))) => left.matches(exact),
        (Plain(stem), Deep(deep)) | (Deep(deep), Plain(stem)) => deep
            .stem
            .as_ref()
            .is_none_or(|expected| stems_intersect(stem, expected)),
        (Deep(left), Deep(right)) => {
            let compatible = match (left.polarity, right.polarity) {
                (Positive, Positive) => left.feature == right.feature,
                (Negative, Negative) => true,
                _ => left.feature != right.feature,
            };
            compatible
                && left
                    .stem
                    .as_ref()
                    .zip(right.stem.as_ref())
                    .is_none_or(|(left, right)| stems_intersect(left, right))
        }
    }
}

fn relation_labels_subset(
    subset: &RelationLabels<RelationLabel>,
    superset: &RelationLabels<RelationLabel>,
) -> bool {
    match (subset, superset) {
        (_, RelationLabels::Any) => true,
        (RelationLabels::Any, RelationLabels::Listed(_)) => false,
        (RelationLabels::Listed(subset), RelationLabels::Listed(superset)) => {
            subset.iter().all(|candidate| {
                superset
                    .iter()
                    .any(|cover| relation_label_subset(candidate, cover))
            })
        }
    }
}

fn stem_subset(subset: &RelationStem, superset: &RelationStem) -> bool {
    match (subset, superset) {
        (RelationStem::Exact(exact), _) => superset.matches(exact),
        (RelationStem::SubtypeOf(left), RelationStem::SubtypeOf(right)) => left == right,
        (RelationStem::SubtypeOf(_), RelationStem::Exact(_)) => false,
    }
}

fn relation_label_subset(subset: &RelationLabel, superset: &RelationLabel) -> bool {
    use RelationLabel::{Deep, Plain};
    use RelationPolarity::{Negative, Positive};

    match (subset, superset) {
        (Plain(left), Plain(right)) => stem_subset(left, right),
        (Plain(RelationStem::Exact(exact)), Deep(_)) => superset.matches(exact),
        (Plain(RelationStem::SubtypeOf(_)), Deep(_)) => false,
        (Deep(_), Plain(RelationStem::Exact(_))) => false,
        (Deep(deep), Plain(stem)) => deep
            .stem
            .as_ref()
            .is_some_and(|left| stem_subset(left, stem)),
        (Deep(left), Deep(right)) => {
            let covers_feature = match (left.polarity, right.polarity) {
                (Positive, Positive) | (Negative, Negative) => left.feature == right.feature,
                (Positive, Negative) => left.feature != right.feature,
                (Negative, Positive) => false,
            };
            covers_feature
                && right.stem.as_ref().is_none_or(|right| {
                    left.stem
                        .as_ref()
                        .is_some_and(|left| stem_subset(left, right))
                })
        }
    }
}

fn relation_existence_polarity(relation: &ExecutionRelation) -> Option<RelationPolarity> {
    match &relation.target {
        RelationTarget::Captured {
            polarity: RelationPolarity::Positive,
            ..
        } => Some(RelationPolarity::Positive),
        RelationTarget::Captured {
            polarity: RelationPolarity::Negative,
            ..
        } => None,
        RelationTarget::Anonymous { polarity, .. } => Some(*polarity),
        RelationTarget::Predicate {
            requirement: super::model::DependentRequirement::Count { min: 1.., .. },
            ..
        } => Some(RelationPolarity::Positive),
        RelationTarget::Predicate {
            requirement: super::model::DependentRequirement::Exists,
            ..
        } => Some(RelationPolarity::Positive),
        RelationTarget::Predicate {
            requirement:
                super::model::DependentRequirement::Measure(_)
                | super::model::DependentRequirement::Absent
                | super::model::DependentRequirement::Count { .. },
            ..
        } => None,
    }
}

/// One alternation branch a capture sits inside, as `(alternation, branch)`.
///
/// The alternation is identified by a pre-order ordinal rather than by
/// pointer, so two structurally identical alternations in one definition stay
/// distinct.
type BranchGuard = (usize, usize);

fn branch_guards(expr: &ExecutionExpr) -> BTreeMap<CaptureId, Vec<BranchGuard>> {
    fn walk(
        expr: &ExecutionExpr,
        reentrant: bool,
        guards: &mut Vec<BranchGuard>,
        next_alternation: &mut usize,
        out: &mut BTreeMap<CaptureId, Vec<BranchGuard>>,
    ) {
        match expr {
            ExecutionExpr::Alternation(branches) => {
                let ordinal = *next_alternation;
                *next_alternation += 1;
                for (index, branch) in branches.iter().enumerate() {
                    if reentrant {
                        walk(branch, reentrant, guards, next_alternation, out);
                        continue;
                    }
                    guards.push((ordinal, index));
                    walk(branch, reentrant, guards, next_alternation, out);
                    guards.pop();
                }
                return;
            }
            // Nested captures inherit their parent's alternation guards.
            ExecutionExpr::Capture { id, .. } => {
                out.entry(*id)
                    .and_modify(|common| common.retain(|guard| guards.contains(guard)))
                    .or_insert_with(|| guards.clone());
            }
            _ => {}
        }
        // At most one iteration of an optional body can select a branch.
        let reentrant =
            reentrant || matches!(expr, ExecutionExpr::Repeat { max, .. } if *max != Some(1));
        for child in expr.children() {
            walk(child, reentrant, guards, next_alternation, out);
        }
    }

    let mut out = BTreeMap::new();
    walk(expr, false, &mut Vec::new(), &mut 0, &mut out);
    out
}

fn provably_exclusive(left: Option<&Vec<BranchGuard>>, right: Option<&Vec<BranchGuard>>) -> bool {
    let (Some(left), Some(right)) = (left, right) else {
        return false;
    };
    left.iter().any(|(alternation, branch)| {
        right
            .iter()
            .any(|(other, taken)| other == alternation && taken != branch)
    })
}

/// The width of definition body `root`, rejecting an overflowing width and
/// an intersection whose operands admit no common width.
pub(super) fn checked_width(
    root: &ExecutionExpr,
    sources: &SourceRegistry,
) -> Result<Width, CompileError> {
    let width = measured(root, root)?;
    match first_empty_intersection(root, root) {
        Some((span, empty)) => Err(CompileError::from_diagnostics(vec![diagnostic(
            sources,
            span,
            DiagnosticCode::EmptyIntersection,
            &format!(
                "this intersection can never match: its operands need spans of at least \
                 {} and at most {} tokens, and no span is both",
                empty.min,
                empty.max.unwrap_or_default()
            ),
        )])),
        None => Ok(width),
    }
}

fn measured(expr: &ExecutionExpr, root: &ExecutionExpr) -> Result<Width, CompileError> {
    execution_width(expr, root).map_err(|_| width_overflow())
}

/// The innermost, leftmost intersection in `expr` whose operands admit no
/// common width.
///
/// Disjoint width intervals rule out a shared match. Overlapping intervals
/// leave the existence of a shared match unresolved.
fn first_empty_intersection(
    expr: &ExecutionExpr,
    root: &ExecutionExpr,
) -> Option<(SourceSpan, Width)> {
    let nested = expr
        .children()
        .iter()
        .find_map(|child| first_empty_intersection(child, root));
    nested.or_else(|| match expr {
        ExecutionExpr::Intersection { span, .. } => execution_width(expr, root)
            .ok()
            .filter(|width| width.is_empty())
            .map(|width| (*span, width)),
        _ => None,
    })
}

fn inspect_any_order_operands(
    expr: &ExecutionExpr,
    root: &ExecutionExpr,
    sources: &SourceRegistry,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), CompileError> {
    let nodes = expr.descendants_with(None, |parent, _| match parent {
        ExecutionExpr::AnyOrder { span, .. } => Some(*span),
        _ => None,
    });
    for (operand, any_order) in nodes {
        let Some(span) = any_order else { continue };
        if let ExecutionExpr::Capture {
            expr: body,
            span: capture_span,
            ..
        } = operand
        {
            let operand_width = measured(body, root)?;
            if operand_width.min != 1 || operand_width.max != Some(1) {
                diagnostics.push(diagnostic(
                    sources,
                    *capture_span,
                    DiagnosticCode::AnyOrderOperandNotSingleToken,
                    "an `any_order` operand must capture statically exactly one token",
                ));
            }
            if let Some(nested_span) = first_capture_span(body) {
                diagnostics.push(diagnostic(
                    sources,
                    nested_span,
                    DiagnosticCode::AnyOrderNestedCapture,
                    "an `any_order` node capture may not contain another capture",
                ));
            }
        } else {
            diagnostics.push(diagnostic(
                sources,
                span,
                DiagnosticCode::AnyOrderOperandMustBeCapture,
                "every `any_order` operand must materialize as a named capture",
            ));
        }
    }
    Ok(())
}

fn first_capture_span(expr: &ExecutionExpr) -> Option<SourceSpan> {
    expr.descendants().find_map(|node| match node {
        ExecutionExpr::Capture { span, .. } => Some(*span),
        _ => None,
    })
}

fn inspect_same_as(
    expr: &ExecutionExpr,
    beneath_unbounded: bool,
    widths: &BTreeMap<*const ExecutionExpr, Width>,
    referenced: &mut BTreeSet<CaptureId>,
    sources: &SourceRegistry,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let nodes = expr.descendants_with(beneath_unbounded, |node, beneath_unbounded| {
        *beneath_unbounded || matches!(node, ExecutionExpr::Repeat { max: None, .. })
    });
    for (node, beneath_unbounded) in nodes {
        let ExecutionExpr::SameAs { capture, span, .. } = node else {
            continue;
        };
        referenced.insert(*capture);
        let width = widths[&std::ptr::from_ref(node)];
        let failure = if width.min == 0 {
            Some((
                DiagnosticCode::BackreferencedCaptureNullable,
                "span-equality capture may be empty",
            ))
        } else if width.max.is_none() {
            Some((
                DiagnosticCode::BackreferencedCaptureUnbounded,
                "span-equality capture is unbounded",
            ))
        } else if width.max.is_some_and(|max| max > MAX_BACKREFERENCED_WIDTH) {
            Some((
                DiagnosticCode::BackreferencedCaptureTooWide,
                "span-equality capture exceeds eight tokens",
            ))
        } else if beneath_unbounded {
            Some((
                DiagnosticCode::UnboundedSpanEqualityRepeat,
                "span equality may not occur beneath unbounded repetition",
            ))
        } else {
            None
        };
        if let Some((code, message)) = failure {
            diagnostics.push(diagnostic(sources, *span, code, message));
        }
    }
}

fn inspect_intersection_operands(
    expr: &ExecutionExpr,
    inside: bool,
    sources: &SourceRegistry,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let nodes = expr.descendants_with(inside, |node, inside| {
        *inside || matches!(node, ExecutionExpr::Intersection { .. })
    });
    for (node, _) in nodes.filter(|(_, inside)| *inside) {
        match node {
            ExecutionExpr::Capture {
                witness: None,
                span,
                ..
            } => diagnostics.push(diagnostic(
                sources,
                *span,
                DiagnosticCode::CaptureInsideIntersection,
                "capture inside an intersection. Bind the capture around the full `&` expression",
            )),
            ExecutionExpr::SameAs { span, .. } => diagnostics.push(diagnostic(
                sources,
                *span,
                DiagnosticCode::SpanEqualityInsideIntersection,
                "`same_as` may not appear inside `&`",
            )),
            _ => {}
        }
    }
}

fn contains_intersection(expr: &ExecutionExpr) -> bool {
    expr.descendants()
        .any(|node| matches!(node, ExecutionExpr::Intersection { .. }))
}

fn contains_capture(expr: &ExecutionExpr) -> bool {
    expr.descendants()
        .any(|node| matches!(node, ExecutionExpr::Capture { .. }))
}

fn first_same_as_span(expr: &ExecutionExpr) -> Option<SourceSpan> {
    expr.descendants().find_map(|node| match node {
        ExecutionExpr::SameAs { span, .. } => Some(*span),
        _ => None,
    })
}

fn diagnostic(
    sources: &SourceRegistry,
    span: SourceSpan,
    code: DiagnosticCode,
    message: &str,
) -> Diagnostic {
    sources.diagnostic(span, code, message, DiagnosticSeverity::Error)
}

fn width_overflow() -> CompileError {
    CompileError::new("<pattern>", "expression width overflowed")
}

#[cfg(test)]
mod relation_label_tests {
    use super::*;

    fn label(text: &str) -> RelationLabel {
        RelationLabel::parse(text).expect("test label is valid")
    }

    fn listed(labels: &[&str]) -> RelationLabels<RelationLabel> {
        RelationLabels::Listed(
            labels
                .iter()
                .map(|label_text| label(label_text))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )
    }

    #[test]
    fn subtype_label_intersection_observes_exact_subtypes_but_not_bare_labels() {
        assert!(relation_labels_intersect(
            &listed(&["obl:*"]),
            &listed(&["obl:tmod"]),
        ));
        assert!(!relation_labels_intersect(
            &listed(&["obl:*"]),
            &listed(&["obl"]),
        ));
        assert!(!relation_labels_intersect(
            &listed(&["obl:*"]),
            &listed(&["nsubj:pass"]),
        ));
    }

    #[test]
    fn label_subset_is_directional_for_exact_and_family_matchers() {
        assert!(relation_labels_subset(
            &listed(&["obl:tmod"]),
            &listed(&["obl:*"]),
        ));
        assert!(!relation_labels_subset(
            &listed(&["obl:*"]),
            &listed(&["obl:tmod"]),
        ));
        assert!(relation_labels_subset(
            &listed(&["obj"]),
            &listed(&["obj", "obl"]),
        ));
        assert!(!relation_labels_subset(
            &RelationLabels::Any,
            &listed(&["obj"]),
        ));
    }

    #[test]
    fn deep_feature_intersection_and_coverage_distinguish_raw_labels() {
        for (left, right, intersect, subset) in [
            ("comp:aux@pass", "comp:aux", false, false),
            ("comp:aux@pass", "comp:*", true, true),
            ("comp:aux", "comp:aux@!pass", true, true),
            ("comp:aux@pass", "*@!pass", false, false),
            ("comp:aux@caus", "*@!pass", true, true),
            ("comp:aux@!pass", "comp:*@!caus", true, false),
            ("comp:aux@!pass", "comp:*@!pass", true, true),
            ("*@pass", "comp:aux@pass", true, false),
        ] {
            let patterns = (label(left), label(right));
            assert_eq!(
                relation_label_intersects(&patterns.0, &patterns.1),
                intersect,
                "{left}, {right}"
            );
            assert_eq!(
                relation_label_subset(&patterns.0, &patterns.1),
                subset,
                "{left}, {right}"
            );
        }
    }
}
