//! How many tokens an expression can consume.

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

    fn or(self, other: Self) -> Self {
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
enum Shape<'e, E> {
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
    /// A capture or group, as wide as its body.
    Group(&'e E),
    /// A `same_as` or a definition reference, whose width the caller supplies.
    Reference,
}

trait Shaped: Sized {
    fn shape(&self) -> Shape<'_, Self>;
}

/// The width of `expr`, with `reference` measuring each [`Shape::Reference`].
fn width<E: Shaped>(
    expr: &E,
    reference: &mut impl FnMut(&E) -> Result<Width, Overflow>,
) -> Result<Width, Overflow> {
    match expr.shape() {
        Shape::Fixed(fixed) => Ok(fixed),
        Shape::Sequence(parts) => parts.iter().try_fold(Width::ZERO, |total, part| {
            total.then(width(part, reference)?)
        }),
        Shape::Alternation(parts) => Ok(parts
            .iter()
            .map(|part| width(part, reference))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .reduce(Width::or)
            .unwrap_or(Width::ZERO)),
        Shape::Intersection(parts) => parts.iter().try_fold(Width::UNKNOWN, |total, part| {
            Ok(total.and(width(part, reference)?))
        }),
        Shape::AnyOrder(parts) => {
            let nodes = parts.iter().try_fold(Width::ZERO, |total, part| {
                total.then(width(part, reference)?)
            })?;
            Ok(Width {
                min: nodes.min,
                max: None,
            })
        }
        Shape::Repeat { body, min, max } => width(body, reference)?.repeat(min, max),
        Shape::Group(body) => width(body, reference),
        Shape::Reference => reference(expr),
    }
}

impl Shaped for ParsedExpr {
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
    fn shape(&self) -> Shape<'_, Self> {
        match self {
            Self::Token(_) => Shape::Fixed(Width::ONE),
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
            Self::Capture { expr, .. } => Shape::Group(expr),
            Self::SameAs { .. } | Self::Definition { .. } => Shape::Reference,
        }
    }
}

impl Shaped for ExecutionExpr {
    fn shape(&self) -> Shape<'_, Self> {
        match self {
            Self::Token(_) => Shape::Fixed(Width::ONE),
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
            Self::Capture { expr, .. } => Shape::Group(expr),
            Self::SameAs { .. } => Shape::Reference,
        }
    }
}

/// The width of a parsed expression, measuring `same_as` and references as
/// unknown.
pub(crate) fn parsed_width(expr: &ParsedExpr) -> Result<Width, Overflow> {
    width(expr, &mut |_| Ok(Width::UNKNOWN))
}

/// The width of `expr` inside definition body `root`, which holds every
/// capture a `same_as` in `expr` repeats.
pub(crate) fn execution_width(
    expr: &ExecutionExpr,
    root: &ExecutionExpr,
) -> Result<Width, Overflow> {
    width(expr, &mut |reference| match reference {
        ExecutionExpr::SameAs { capture, .. } => execution_capture(root, *capture)
            .map_or(Ok(Width::UNKNOWN), |body| execution_width(body, root)),
        _ => Ok(Width::UNKNOWN),
    })
}

/// The body of capture `id` in `expr`.
fn execution_capture(expr: &ExecutionExpr, id: CaptureId) -> Option<&ExecutionExpr> {
    expr.descendants().find_map(|node| match node {
        ExecutionExpr::Capture { id: held, expr, .. } if *held == id => Some(&**expr),
        _ => None,
    })
}

/// Each definition's width, indexed like `definitions`.
///
/// A lexicon definition consumes at least one token per occurrence, with no
/// upper bound, because each member spans as many tokens as the analyzer
/// segments it into.
pub(crate) fn definition_widths(definitions: &[BoundDefinition]) -> Vec<Result<Width, Overflow>> {
    let mut slots = vec![Slot::Unvisited; definitions.len()];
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
    let mut slots = vec![Slot::Unvisited; definitions.len()];
    measure(body, body, definitions, &mut slots)
}

#[derive(Clone, Copy)]
enum Slot {
    Unvisited,
    InProgress,
    Done(Result<Width, Overflow>),
}

fn definition_width(
    index: usize,
    definitions: &[BoundDefinition],
    slots: &mut [Slot],
) -> Result<Width, Overflow> {
    match slots[index] {
        Slot::Done(width) => return width,
        // Binding rejects reference cycles.
        Slot::InProgress => return Ok(Width::UNKNOWN),
        Slot::Unvisited => {}
    }
    slots[index] = Slot::InProgress;
    let measured = definitions[index]
        .expr()
        .map_or(Ok(Width::LEXICON), |expr| {
            measure(expr, expr, definitions, slots)
        });
    slots[index] = Slot::Done(measured);
    measured
}

/// The width of `expr` inside definition body `root`.
fn measure(
    expr: &BoundExpr,
    root: &BoundExpr,
    definitions: &[BoundDefinition],
    slots: &mut [Slot],
) -> Result<Width, Overflow> {
    width(expr, &mut |reference| match reference {
        BoundExpr::SameAs { declaration, .. } => bound_capture(root, *declaration)
            .map_or(Ok(Width::UNKNOWN), |body| {
                measure(body, root, definitions, slots)
            }),
        BoundExpr::Definition { id, .. } => definition_width(id.index(), definitions, slots),
        _ => Ok(Width::UNKNOWN),
    })
}

/// The body of the capture of `declaration` in `expr`.
fn bound_capture(expr: &BoundExpr, declaration: CaptureDeclId) -> Option<&BoundExpr> {
    match expr {
        BoundExpr::Capture {
            declaration: held,
            expr,
            ..
        } if *held == declaration => Some(expr),
        BoundExpr::Capture { expr, .. } | BoundExpr::Repeat { expr, .. } => {
            bound_capture(expr, declaration)
        }
        BoundExpr::Sequence(parts)
        | BoundExpr::Alternation(parts)
        | BoundExpr::Intersection {
            operands: parts, ..
        }
        | BoundExpr::AnyOrder {
            operands: parts, ..
        } => parts
            .iter()
            .find_map(|part| bound_capture(part, declaration)),
        BoundExpr::Token(_)
        | BoundExpr::Assertion(_)
        | BoundExpr::Lookaround(_)
        | BoundExpr::SameAs { .. }
        | BoundExpr::Definition { .. } => None,
    }
}

#[cfg(test)]
#[path = "width_tests.rs"]
mod tests;
