//! Token widths of every expression construct, as each compiler pass that
//! reads a width projects it.
//!
//! A row is one construct; a column is one pass. Each cell is that pass's
//! projection of the construct's width in the form the pass reads: `a..b` for
//! an interval, `a..` for an unbounded one, `..b` or `a..?` where the pass
//! reads only one end, and `overflow` and `empty` for a rejected width.

use std::collections::BTreeMap;

use super::super::PatternSource;
use super::super::assertion::compile_assertions;
use super::super::bind::bind;
use super::super::diagnostic::DiagnosticCode;
use super::super::limits::CompileLimits;
use super::super::lower::lower_document;
use super::super::materialize::materialize_program;
use super::super::model::{
    BoundDefinitionBody, BoundExpr, BoundProgram, ExecutionDefinition, ExecutionExpr,
    ParsedDefinitionBody, ParsedExpr, ParsedProgram,
};
use super::{Width, definition_widths};

/// A construct no source spelling produces, built over `p := [].`.
#[derive(Clone, Copy)]
enum Synthetic {
    EmptyAlternation,
    /// `([]{H}){2}` with `H` above half of `usize::MAX`.
    RepeatProductOverflow,
    /// `[]{H} []{H}` with `H` above half of `usize::MAX`.
    SequenceSumOverflow,
    /// `([]{0})*`, which binding rejects as a quantified nullable expression.
    ZeroWidthStar,
}

const HUGE: usize = usize::MAX / 2 + 1;

trait Build: Sized {
    fn repeat(self, count: usize) -> Self;
    fn star(self) -> Self;
    fn sequence(parts: Vec<Self>) -> Self;
    fn empty_alternation() -> Self;

    fn synthesize(self, kind: Synthetic) -> Self
    where
        Self: Clone,
    {
        match kind {
            Synthetic::EmptyAlternation => Self::empty_alternation(),
            Synthetic::RepeatProductOverflow => self.repeat(HUGE).repeat(2),
            Synthetic::SequenceSumOverflow => {
                Self::sequence(vec![self.clone().repeat(HUGE), self.repeat(HUGE)])
            }
            Synthetic::ZeroWidthStar => self.repeat(0).star(),
        }
    }
}

impl Build for ParsedExpr {
    fn repeat(self, count: usize) -> Self {
        Self::Repeat {
            expr: Box::new(self),
            min: count,
            max: Some(count),
        }
    }
    fn star(self) -> Self {
        Self::Repeat {
            expr: Box::new(self),
            min: 0,
            max: None,
        }
    }
    fn sequence(parts: Vec<Self>) -> Self {
        Self::Sequence(parts)
    }
    fn empty_alternation() -> Self {
        Self::Alternation(Vec::new())
    }
}

impl Build for BoundExpr {
    fn repeat(self, count: usize) -> Self {
        Self::Repeat {
            expr: Box::new(self),
            min: count,
            max: Some(count),
        }
    }
    fn star(self) -> Self {
        Self::Repeat {
            expr: Box::new(self),
            min: 0,
            max: None,
        }
    }
    fn sequence(parts: Vec<Self>) -> Self {
        Self::Sequence(parts.into())
    }
    fn empty_alternation() -> Self {
        Self::Alternation(Box::default())
    }
}

impl Build for ExecutionExpr {
    fn repeat(self, count: usize) -> Self {
        Self::Repeat {
            expr: Box::new(self),
            min: count,
            max: Some(count),
        }
    }
    fn star(self) -> Self {
        Self::Repeat {
            expr: Box::new(self),
            min: 0,
            max: None,
        }
    }
    fn sequence(parts: Vec<Self>) -> Self {
        Self::Sequence(parts.into())
    }
    fn empty_alternation() -> Self {
        Self::Alternation(Box::default())
    }
}

struct Forms {
    parsed: ParsedProgram,
    bound: BoundProgram,
    execution: Box<[ExecutionDefinition]>,
}

fn forms(source: &str, synthetic: Option<Synthetic>) -> Forms {
    let limits = CompileLimits::default();
    let mut parsed = lower_document(&PatternSource::named("width.lx", source), &limits)
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let mut bound =
        bind(parsed.clone(), &limits).unwrap_or_else(|error| panic!("{source}: {error}"));
    let assertions = compile_assertions(&bound, &limits, &BTreeMap::new())
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let mut execution = materialize_program(&bound, &limits, &assertions.occurrences)
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    if let Some(kind) = synthetic {
        for definition in &mut parsed.definitions {
            if let ParsedDefinitionBody::Pattern { expr, .. } = &mut definition.body {
                *expr = expr.clone().synthesize(kind);
            }
        }
        for definition in &mut bound.definitions {
            if let BoundDefinitionBody::Pattern { expr, .. } = &mut definition.body {
                *expr = expr.clone().synthesize(kind);
            }
        }
        for definition in &mut execution {
            definition.expr = definition.expr.clone().synthesize(kind);
        }
    }
    Forms {
        parsed,
        bound,
        execution,
    }
}

fn interval(min: usize, max: Option<usize>) -> String {
    max.map_or_else(|| format!("{min}.."), |max| format!("{min}..{max}"))
}

fn upper(max: Option<usize>) -> String {
    max.map_or_else(|| "..".to_owned(), |max| format!("..{max}"))
}

/// Every pass's projection for definition `p`, in column order.
fn row(source: &str, synthetic: Option<Synthetic>) -> [String; 6] {
    let forms = forms(source, synthetic);
    let index = forms
        .bound
        .definitions
        .iter()
        .position(|definition| definition.name == "p")
        .expect("row defines `p`");
    let parsed = forms
        .parsed
        .definitions
        .iter()
        .find(|definition| definition.name == "p")
        .and_then(|definition| definition.expr())
        .expect("`p` is a pattern");
    let execution = &forms
        .execution
        .iter()
        .find(|definition| definition.name == "p")
        .expect("`p` materializes")
        .expr;
    let width = definition_widths(&forms.bound.definitions)[index];
    [
        match super::super::analyze::checked_width(execution, &forms.bound.sources) {
            Ok(width) => interval(width.min, width.max),
            Err(error)
                if error
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.code() == DiagnosticCode::EmptyIntersection) =>
            {
                "empty".to_owned()
            }
            Err(_) => "overflow".to_owned(),
        },
        upper(super::super::capture_key::max_width(execution, execution)),
        upper(width.ok().and_then(|width| width.max)),
        width
            .ok()
            .map_or_else(|| "?..".to_owned(), |width| format!("{}..?", width.min)),
        {
            let width = width.unwrap_or(Width::UNKNOWN);
            interval(width.min, width.max)
        },
        upper(super::super::skip::max_width(parsed)),
    ]
}

#[test]
fn width_analyses_per_construct() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, Option<Synthetic>, [&str; 6])] = &[
        // name, source, synthetic, [analyze, key max, bound max, bound min, detach, skip]
        ("token", "p := [].", None, ["1..1", "..1", "..1", "1..?", "1..1", "..1"]),
        ("assertion", "p := [] $.", None, ["1..1", "..1", "..1", "1..?", "1..1", "..1"]),
        ("lookaround", "p := followed_by([]) [].", None, ["1..1", "..1", "..1", "1..?", "1..1", "..1"]),
        ("sequence", "p := [] []{1,3}.", None, ["2..4", "..4", "..4", "2..?", "2..4", "..4"]),
        ("alternation", "p := [] | [] [].", None, ["1..2", "..2", "..2", "1..?", "1..2", "..2"]),
        ("empty alternation", "p := [].", Some(Synthetic::EmptyAlternation), ["0..0", "..0", "..0", "0..?", "0..0", "..0"]),
        ("bounded intersection", "p := []{1,2} & []{1,4}.", None, ["1..2", "..2", "..2", "1..?", "1..2", "..2"]),
        ("intersection with an unbounded operand", "p := []+ & []{1,3}.", None, ["1..3", "..3", "..3", "1..?", "1..3", "..3"]),
        ("disjoint intersection", "p := [] & [] [].", None, ["empty", "..1", "..1", "2..?", "2..1", "..1"]),
        ("any_order", "p := any_order((?<a> []), (?<b> [])).", None, ["2..", "..", "..", "2..?", "2..", ".."]),
        ("bounded repeat", "p := []{2,5}.", None, ["2..5", "..5", "..5", "2..?", "2..5", "..5"]),
        ("unbounded repeat", "p := [] []*.", None, ["1..", "..", "..", "1..?", "1..", ".."]),
        ("same_as of one token", "p := (?<x> []) same_as($x).", None, ["2..2", "..2", "..2", "2..?", "2..2", ".."]),
        ("same_as of two tokens", "p := (?<x> [] []) same_as($x).", None, ["4..4", "..4", "..4", "4..?", "4..4", ".."]),
        ("same_as of one or two tokens", "p := (?<x> []{1,2}) same_as($x).", None, ["2..4", "..4", "..4", "2..?", "2..4", ".."]),
        ("fragment reference", "fragment pair := [] [].\np := @pair.", None, ["2..2", "..2", "..2", "2..?", "2..2", ".."]),
        ("repeat product overflow", "p := [].", Some(Synthetic::RepeatProductOverflow), ["overflow", "..", "..", "?..", "0..", ".."]),
        ("sequence sum overflow", "p := [].", Some(Synthetic::SequenceSumOverflow), ["overflow", "..", "..", "?..", "0..", ".."]),
        ("star of a zero-width body", "p := [].", Some(Synthetic::ZeroWidthStar), ["0..0", "..0", "..0", "0..?", "0..0", "..0"]),
    ];
    let columns = [
        "analyze",
        "key max",
        "bound max",
        "bound min",
        "detach",
        "skip max",
    ];
    let actual = rows
        .iter()
        .map(|(name, source, synthetic, _)| (*name, row(source, *synthetic)))
        .collect::<Vec<_>>();
    let rendered = actual
        .iter()
        .map(|(name, cells)| format!("{name}: {}", cells.join(" | ")))
        .collect::<Vec<_>>()
        .join("\n");
    for ((name, _, _, expected), (_, cells)) in rows.iter().zip(&actual) {
        for (column, (expected, cell)) in columns.iter().zip(expected.iter().zip(cells)) {
            assert_eq!(cell, expected, "{name} / {column}\n{rendered}");
        }
    }
}
