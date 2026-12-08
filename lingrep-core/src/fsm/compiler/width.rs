//! How many tokens an expression can consume.

use std::collections::BTreeMap;

use super::model::ExprTree as _;
use super::model::{
    BoundDefinition, BoundExpr, CaptureDeclId, CaptureId, ExecutionExpr, ParsedExpr,
};

/// The interval of token counts an expression can consume.
///
/// `max` is `None` when unbounded. An intersection whose operands admit no
/// common width has `max` below `min`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Width {
    pub(crate) min: usize,
    pub(crate) max: Option<usize>,
}

/// A width exceeds `usize`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Overflow;

impl Width {
    pub(crate) const ZERO: Self = Self::exactly(0);
    pub(crate) const ONE: Self = Self::exactly(1);
    /// No lower bound beyond zero and no upper bound.
    pub(crate) const UNKNOWN: Self = Self { min: 0, max: None };
    const LEXICON: Self = Self { min: 1, max: None };

    const fn exactly(count: usize) -> Self {
        Self {
            min: count,
            max: Some(count),
        }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.max.is_some_and(|max| max < self.min)
    }

    fn then(self, next: Self) -> Result<Self, Overflow> {
        Ok(Self {
            min: self.min.checked_add(next.min).ok_or(Overflow)?,
            max: match (self.max, next.max) {
                (Some(left), Some(right)) => Some(left.checked_add(right).ok_or(Overflow)?),
                _ => None,
            },
        })
    }

    pub(crate) fn or(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.zip(other.max).map(|(left, right)| left.max(right)),
        }
    }

    /// An unbounded operand bounds nothing above, so it leaves the other
    /// operand's maximum in place.
    fn and(self, other: Self) -> Self {
        Self {
            min: self.min.max(other.min),
            max: match (self.max, other.max) {
                (Some(left), Some(right)) => Some(left.min(right)),
                (bounded, None) | (None, bounded) => bounded,
            },
        }
    }

    fn repeat(self, min: usize, max: Option<usize>) -> Result<Self, Overflow> {
        Ok(Self {
            min: self.min.checked_mul(min).ok_or(Overflow)?,
            max: match (self.max, max) {
                (Some(0), _) => Some(0),
                (Some(each), Some(times)) => Some(each.checked_mul(times).ok_or(Overflow)?),
                _ => None,
            },
        })
    }
}

/// One expression node, as [`width`] reads it.
enum Shape<'e, E: Shaped> {
    Fixed(Width),
    Sequence(&'e [E]),
    Alternation(&'e [E]),
    Intersection(&'e [E]),
    /// Named nodes with unbounded gaps between them.
    AnyOrder(&'e [E]),
    Repeat {
        body: &'e E,
        min: usize,
        max: Option<usize>,
    },
    /// A group, as wide as its body.
    Group(&'e E),
    Capture(E::Capture, &'e E),
    SameAs(E::Capture),
    /// A definition reference, whose width the caller supplies.
    Reference,
}

trait Shaped: Sized {
    type Capture: Copy + Ord;

    fn shape(&self) -> Shape<'_, Self>;
}

type CaptureWidths<I> = BTreeMap<I, Width>;

struct VisibleWidths<I>(Vec<CaptureWidths<I>>);

impl<I: Copy + Ord> VisibleWidths<I> {
    fn new() -> Self {
        Self(vec![BTreeMap::new()])
    }

    fn get(&self, id: I) -> Width {
        self.0
            .iter()
            .rev()
            .find_map(|scope| scope.get(&id).copied())
            .unwrap_or(Width::UNKNOWN)
    }

    fn current(&mut self) -> &mut CaptureWidths<I> {
        self.0
            .last_mut()
            .expect("the root width scope is always present")
    }
}

fn width<E: Shaped>(
    expr: &E,
    visible: &mut VisibleWidths<E::Capture>,
    reference: &mut impl FnMut(&E, &mut CaptureWidths<E::Capture>) -> Result<Width, Overflow>,
    observe: &mut impl FnMut(&E, Width),
) -> Result<Width, Overflow> {
    let measured = match expr.shape() {
        Shape::Fixed(fixed) => fixed,
        Shape::Sequence(parts) => parts.iter().try_fold(Width::ZERO, |total, part| {
            total.then(width(part, visible, reference, observe)?)
        })?,
        Shape::Alternation(parts) | Shape::AnyOrder(parts) => {
            let any_order = matches!(expr.shape(), Shape::AnyOrder(_));
            let mut combined = None;
            let mut outgoing = BTreeMap::new();
            for part in parts {
                visible.0.push(BTreeMap::new());
                let part_width = width(part, visible, reference, observe)?;
                for (id, width) in visible.0.pop().expect("an operand has a width scope") {
                    outgoing
                        .entry(id)
                        .and_modify(|prior: &mut Width| *prior = prior.or(width))
                        .or_insert(width);
                }
                combined = Some(match combined {
                    None => part_width,
                    Some(prior) if any_order => Width::then(prior, part_width)?,
                    Some(prior) => Width::or(prior, part_width),
                });
            }
            visible.current().extend(outgoing);
            let total = combined.unwrap_or(Width::ZERO);
            if any_order {
                Width {
                    min: total.min,
                    max: None,
                }
            } else {
                total
            }
        }
        Shape::Intersection(parts) => parts.iter().try_fold(Width::UNKNOWN, |total, part| {
            Ok(total.and(width(part, visible, reference, observe)?))
        })?,
        Shape::Repeat { body, min, max } => {
            if min == 0 {
                visible.0.push(BTreeMap::new());
            }
            let body = width(body, visible, reference, observe)?;
            if min == 0 {
                visible.0.pop();
            }
            body.repeat(min, max)?
        }
        Shape::Group(body) => width(body, visible, reference, observe)?,
        Shape::Capture(id, body) => {
            let body = width(body, visible, reference, observe)?;
            visible.current().insert(id, body);
            body
        }
        Shape::SameAs(id) => visible.get(id),
        Shape::Reference => reference(expr, visible.current())?,
    };
    observe(expr, measured);
    Ok(measured)
}

impl Shaped for ParsedExpr {
    type Capture = ();

    fn shape(&self) -> Shape<'_, Self> {
        match self {
            Self::Token(..) => Shape::Fixed(Width::ONE),
            Self::Assertion(_) | Self::Lookaround(_) => Shape::Fixed(Width::ZERO),
            Self::Sequence(parts) => Shape::Sequence(parts),
            Self::Alternation(parts) => Shape::Alternation(parts),
            Self::Intersection { operands, .. } => Shape::Intersection(operands),
            Self::AnyOrder { operands, .. } => Shape::AnyOrder(operands),
            Self::Repeat { expr, min, max } => Shape::Repeat {
                body: expr,
                min: *min,
                max: *max,
            },
            Self::Group(expr) | Self::NamedGroup { expr, .. } => Shape::Group(expr),
            Self::SameAs { .. } | Self::Reference { .. } => Shape::Reference,
        }
    }
}

impl Shaped for BoundExpr {
    type Capture = CaptureDeclId;

    fn shape(&self) -> Shape<'_, Self> {
        match self {
            Self::Token(_) | Self::ValueTest { .. } => Shape::Fixed(Width::ONE),
            Self::Assertion(_) | Self::Lookaround(_) => Shape::Fixed(Width::ZERO),
            Self::Sequence(parts) => Shape::Sequence(parts),
            Self::Alternation(parts) => Shape::Alternation(parts),
            Self::Intersection { operands, .. } => Shape::Intersection(operands),
            Self::AnyOrder { operands, .. } => Shape::AnyOrder(operands),
            Self::Repeat { expr, min, max } => Shape::Repeat {
                body: expr,
                min: *min,
                max: *max,
            },
            Self::Capture {
                declaration, expr, ..
            } => Shape::Capture(*declaration, expr),
            Self::SameAs { declaration, .. } => Shape::SameAs(*declaration),
            Self::Definition { .. } => Shape::Reference,
        }
    }
}

impl Shaped for ExecutionExpr {
    type Capture = CaptureId;

    fn shape(&self) -> Shape<'_, Self> {
        match self {
            Self::Token(_) | Self::ValueTest { .. } => Shape::Fixed(Width::ONE),
            Self::Assertion(_) => Shape::Fixed(Width::ZERO),
            Self::Sequence(parts) => Shape::Sequence(parts),
            Self::Alternation(parts) => Shape::Alternation(parts),
            Self::Intersection { operands, .. } => Shape::Intersection(operands),
            Self::AnyOrder { operands, .. } => Shape::AnyOrder(operands),
            Self::Repeat { expr, min, max } => Shape::Repeat {
                body: expr,
                min: *min,
                max: *max,
            },
            Self::Capture { id, expr, .. } => Shape::Capture(*id, expr),
            Self::SameAs { capture, .. } => Shape::SameAs(*capture),
        }
    }
}

/// The width of a parsed expression, measuring `same_as` and references as
/// unknown.
pub(crate) fn parsed_width(expr: &ParsedExpr) -> Result<Width, Overflow> {
    width(
        expr,
        &mut VisibleWidths::new(),
        &mut |_, _| Ok(Width::UNKNOWN),
        &mut |_, _| {},
    )
}

/// The width of `expr` inside definition body `root`, which holds every
/// capture a `same_as` in `expr` repeats.
pub(crate) fn execution_width(
    expr: &ExecutionExpr,
    root: &ExecutionExpr,
) -> Result<Width, Overflow> {
    let local = std::ptr::eq(expr, root)
        || !expr
            .descendants()
            .any(|node| matches!(node, ExecutionExpr::SameAs { .. }));
    let mut measured = Width::UNKNOWN;
    let result = visit_execution_widths(if local { expr } else { root }, &mut |node, width| {
        if std::ptr::eq(expr, node) {
            measured = width;
        }
    })?;
    if local { Ok(result) } else { Ok(measured) }
}

pub(super) fn visit_execution_widths(
    root: &ExecutionExpr,
    observe: &mut impl FnMut(&ExecutionExpr, Width),
) -> Result<Width, Overflow> {
    width(
        root,
        &mut VisibleWidths::new(),
        &mut |_, _| Ok(Width::UNKNOWN),
        observe,
    )
}

/// Each definition's width, indexed like `definitions`.
///
/// A lexicon definition consumes at least one token per occurrence, with no
/// upper bound, because each member spans as many tokens as the analyzer
/// segments it into.
pub(crate) fn definition_widths(definitions: &[BoundDefinition]) -> Vec<Result<Width, Overflow>> {
    let mut slots = Vec::new();
    slots.resize_with(definitions.len(), || Slot::Unvisited);
    (0..definitions.len())
        .map(|index| definition_width(index, definitions, &mut slots))
        .collect()
}

/// The width of lookaround body `body`, whose `same_as` elements, if any,
/// repeat captures inside it.
pub(crate) fn bound_width(
    body: &BoundExpr,
    definitions: &[BoundDefinition],
) -> Result<Width, Overflow> {
    let mut slots = Vec::new();
    slots.resize_with(definitions.len(), || Slot::Unvisited);
    measure(body, &mut VisibleWidths::new(), definitions, &mut slots)
}

enum Slot {
    Unvisited,
    InProgress,
    Done(Result<Width, Overflow>, CaptureWidths<CaptureDeclId>),
}

fn definition_width(
    index: usize,
    definitions: &[BoundDefinition],
    slots: &mut [Slot],
) -> Result<Width, Overflow> {
    match slots[index] {
        Slot::Done(width, _) => return width,
        // Binding rejects reference cycles.
        Slot::InProgress => return Ok(Width::UNKNOWN),
        Slot::Unvisited => {}
    }
    slots[index] = Slot::InProgress;
    let mut visible = VisibleWidths::new();
    let measured = definitions[index]
        .expr()
        .map_or(Ok(Width::LEXICON), |expr| {
            measure(expr, &mut visible, definitions, slots)
        });
    slots[index] = Slot::Done(measured, visible.0.pop().expect("definition width scope"));
    measured
}

fn measure(
    expr: &BoundExpr,
    visible: &mut VisibleWidths<CaptureDeclId>,
    definitions: &[BoundDefinition],
    slots: &mut [Slot],
) -> Result<Width, Overflow> {
    width(
        expr,
        visible,
        &mut |reference, assigned| match reference {
            BoundExpr::Definition { id, exports, .. } => {
                let width = definition_width(id.index(), definitions, slots)?;
                if let Slot::Done(_, captures) = &slots[id.index()] {
                    for export in exports {
                        if let Some(&width) = captures.get(&export.source) {
                            assigned.insert(export.destination, width);
                        }
                    }
                }
                Ok(width)
            }
            _ => Ok(Width::UNKNOWN),
        },
        &mut |_, _| {},
    )
}

#[cfg(test)]
#[path = "width_tests.rs"]
mod tests;
