use crate::support::full_match as m;
use lingrep_core::fsm::{
    Capture, CompileLimits, CompiledCatalog, GraphBinding, Match, Measurement, PatternSource,
    compile_catalog,
};
use lingrep_core::testing::token;
use lingrep_core::token_match::TokenInfo;

fn matcher(source: &str) -> CompiledCatalog {
    compile_catalog(
        PatternSource::named("golden.lx", source),
        CompileLimits::default(),
    )
    .expect("golden fixture compiles")
    .matcher
}

#[test]
fn quantified_run_keeps_longest_per_start_at_equal_end() {
    // tokens: [a, a, b] (len 3); [text=a]+ per-start longest = (0,2) and (1,2).
    let tokens = [token("a"), token("a"), token("b")];
    let got = matcher("q := [text=a]+.").find_matches(&tokens);
    assert_eq!(got, vec![m("q", 0, 2), m("q", 1, 2),],);
}

#[test]
fn no_match_returns_empty() {
    let tokens = [token("a"), token("a")];
    assert_eq!(
        matcher("p := [text=z].").find_matches(&tokens),
        Vec::<Match>::new()
    );
}

const NESTING: &str = "[text=の] | [text=猫] [text=の] [text=手]";

fn cat_s_paw() -> [TokenInfo; 3] {
    [token("猫"), token("の"), token("手")]
}

#[test]
fn a_match_nested_in_the_definition_s_earlier_match_is_dropped_by_either_executor() {
    let count = |value| {
        vec![GraphBinding::Measure {
            name: "n".into(),
            value: Measurement::Number {
                sum: value,
                count: std::num::NonZeroU64::MIN,
            },
        }]
        .into_boxed_slice()
    };
    let source = format!(
        "plain := {NESTING}.\n\
         meet := ({NESTING}) & []+.\n\
         measured := {NESTING} measure count(match.words[]) as $n.\n\
         inner := [text=の] measure count(match.words[]) as $n."
    );
    assert_eq!(
        matcher(&source).find_matches(&cat_s_paw()),
        vec![
            Match {
                graph_bindings: count(3),
                ..m("measured", 0, 3)
            },
            m("meet", 0, 3),
            m("plain", 0, 3),
            // Another definition's longer match drops nothing.
            Match {
                graph_bindings: count(1),
                ..m("inner", 1, 2)
            },
        ],
    );
}

#[test]
fn a_tree_evaluated_run_keeps_a_later_start_that_reaches_the_same_end() {
    let tokens = [token("a"), token("a"), token("b")];
    let got = matcher("q := [text=a]+ & []+.").find_matches(&tokens);
    assert_eq!(got, vec![m("q", 0, 2), m("q", 1, 2)]);
}

#[test]
fn any_order_publishes_each_permutation_s_longest_span_from_every_start() {
    let capture = |name: &str, start: usize| Capture {
        name: name.into(),
        path: format!("p/{name}").into(),
        start,
        end: start + 1,
    };
    let hit = |start: usize, end: usize, captures: [Capture; 2]| Match {
        captures: captures.into(),
        ..m("p", start, end)
    };
    let tokens = [token("y"), token("q"), token("y"), token("z")];
    assert_eq!(
        matcher("p := any_order((?<a> []), (?<b> [text=y])).").find_matches(&tokens),
        vec![
            hit(0, 3, [capture("a", 0), capture("b", 2)]),
            hit(0, 4, [capture("b", 0), capture("a", 3)]),
            // 1..3 lies inside 0..4 and is published all the same.
            hit(1, 3, [capture("a", 1), capture("b", 2)]),
            hit(2, 4, [capture("b", 2), capture("a", 3)]),
        ],
    );
}
