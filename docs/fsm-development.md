# Matcher development guide

Where the compiler and matcher live, the invariants a change must keep, and the
procedure for changing matcher behavior. The pattern syntax itself is specified
in [pattern-language-reference.md](pattern-language-reference.md).

## Supported architecture

The public matcher has one atomic compiler/runtime boundary:

```text
lingrep patterns source → compile_catalog → CompileOutput → CompiledCatalog → matcher dispatch
```

`compile_catalog` strictly lowers one complete document, binds its definition graph,
checks compile budgets, and constructs the NFA. Success returns the complete
matcher, metadata catalog, warnings, and compiler statistics. Failure returns
structured diagnostics and no partial matcher. `FsmBuilder` is the incremental
form for registering exactly one definition per call; it delays binding until
the consuming `build()`, so references can point to definitions registered
later. `CompiledCatalog` is immutable and has no runtime engine or scheduling
flags.

Results are sorted in the canonical order `(start, end, pattern)`. `Match`
equality covers every field: `pattern`, `start`, `end`, captures, graph
bindings, and lexical identity.

```rust
use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};

let output = compile_catalog(
    PatternSource::named("verbs.lx", "verb := [upos=VERB]."),
    CompileLimits::default(),
)?;
let matcher = output.matcher;

let matches = matcher.try_find_matches(&tokens)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

Candidate generation, value binding, interpretation, and graph search share
4,000,000,000 work steps and 2 GiB of cumulative estimated allocation per
sentence. Even a pattern without graph clauses can exhaust this budget.
For example, `any_order` can evaluate many placements that yield the
same span. Graph search also limits each sentence to 16,777,216 completed
assignments and each recursive path to 128 relation clauses. Graph search
checks for cancellation every 65,536 work steps.

When a limit is exceeded, the fallible `try_*` APIs return an error and no
matches for that sentence. The `find_matches` convenience methods panic.
Narrow token or graph predicates, reduce repetition bounds, or constrain
the order of binders to reduce the search.

Matching output has a separate 64 MiB budget for cumulative estimated allocation
across a scheduled batch, shared by its sentence workers. A standalone matching
call uses this budget for its one sentence. Output buffers and owned match
payloads are charged before allocation; charges are not refunded within the
batch. Exhaustion returns `MatchResourceError::BatchOutput` and no batch
results. The executor then halves the batch and matches it again. A batch
reduced to one sentence has a 2 GiB budget. This budget bounds the charged
output allocation, not process RSS or all matcher scratch storage. Successful
complete matches and their ordering are unchanged.

For a body supplied through an inline CLI option, call `normalize_inline_pattern`
and compile the resulting document with `compile_catalog`. Supply the caller's real
source label to `PatternSource::named` so diagnostics identify the input boundary.

`CompiledCatalog` also contains a lexical recognizer for `lexicon` declarations.
It retains prefixes and overlaps, deduplicates by `(definition, start, end,
term)`, and merges its sorted records with the ordinary stream. Its per-worker
scratch is bounded by the largest sentence that worker has seen.

## lingrep patterns compiler contract

- Diagnostic codes, severity, source label, byte span, line/column, and related
  locations are the machine-facing protocol. Message text is presentation, and
  diagnostics do not retain submitted source or metadata.
- Definition syntax never compiles to an empty matcher. Empty or comment-only
  input is the only valid empty document.
- A `fragment` creates neither a final state nor a runtime-catalog entry; `set`
  and `test` declarations are values, not definitions.
- Lookaround bodies compile to direction-specialized Boolean fact programs
  evaluated at most once per sentence; they add no capture or history state to
  the NFA. Attributes used only by those programs are part of
  `required_attributes()`.
- Graph bindings participate in equality, ordering, deduplication, key
  projection, query/v2, and browser inspection.
- Ordered `key:` fields are carried as typed `(name, value)` values through
  policy and aggregation. Query/v2 represents summary groups as `surface`,
  `unit`, authored lexical `term`, or `key`; summarize-TSV/v1 renders a key group
  as compact JSON.

### Compile budgets

The default and hard-ceiling values are `SUPPORTED_DEFAULTS` and `HARD_CEILING`
in `lingrep-core/src/fsm/compiler/limits.rs`. Callers may tighten defaults with
`CompileLimits::tightened`; they cannot raise them. CLI and web surfaces always
use the defaults and expose no override flag. The generated-owned-byte budget
includes compatibility predicates, payloads duplicated across consuming
transitions, catalog names, and deep-cloned catalog metadata. Those items are
charged before each allocation; this counter does not measure RSS.

When a sequence joins two expressions, the compiler copies the suffix NFA at
each accepting endpoint of the prefix. Alternation and bounded repetition can
create many such endpoints, so a short sequence of fragment references can
exceed the state budget. The diagnostic names the emitting definition and
reports the first projected count that exceeds the limit. A trailing
`followed_by(@END)` checks for `@END` without including it in the match span
and without copying it at each accepting endpoint.

Boolean token tests have two independent budgets with separate diagnostics.
`TokenTestTooComplex` bounds the number of branches produced by distributing a
`[…]` into disjunctive normal form. `TokenTestExpansionTooLarge` bounds the node
count reached while substituting `test` references before distribution. For
example, `test a := @b & @b.` doubles the resolved tree at every level of a
chain while still distributing to one branch, so the branch budget cannot detect
it. Substitution nodes are charged twice: per `[…]`, which bounds one test's
shape and points the diagnostic at the offending chain, and against a
catalog-wide counter seeded from the expansion-work budget, which bounds a chain
referenced by many token tests.

## Repetition semantics

Each quantifier repeats its complete bound operand, whether it is a token,
group, or definition reference. Returned ends are exclusive and stop after the
last satisfying token. Top-level zero-width paths are not public matches. A
test-only bound-expression interpreter, `lingrep-core/src/fsm/compiler/oracle.rs`,
is the independent semantic oracle.

## Which executor recognizes a definition

`ExecutionRoute` records how each ordinary definition is recognized. Both
`compiler::nfa` and `matcher::compiled` use that route to build the recognizer.

| Route | Recognized by |
|---|---|
| `Dense` | dense NFA |
| `CaptureReplay` | dense NFA, with a program that replays the accepted span to recover bindings |
| `WholeDefinition` | `Program` (tree evaluator), which handles span equality, intersection, any-order groups, and constraints on candidates |

A Boolean token test (`&`, `|`, `!`, parentheses, and a named `test`
reference inside `[…]`) is normalized to disjunctive normal form at bind
time. A multi-branch DNF
becomes a `BoundExpr::Alternation` of `BoundExpr::Token`s, and a single-branch
one, including `!` over a single atom, stays one `BoundExpr::Token`. An
intersection-free, capture-free definition using `|` and `!` is therefore still
recognized by the dense NFA.

Use the [match publication rules](pattern-language-reference.md#which-matches-a-definition-publishes)
when changing either executor. The dense matcher applies the nested-match
filter in `filter_spans`, or in `retain_spans` for a sentence of at least
`MIN_AGGREGATION_TOKENS` tokens. The tree evaluator applies the filter
in `Program::matches` before building captures and records, when
`ExecutionDefinition::publishes_nested_matches` is false. Both paths use
`EarlierStarts` in `matcher/emit.rs`. The lexical recognizer publishes every
member occurrence.

`E1 & E2` is evaluated inside `evaluate` by intersecting its operands' candidate
end positions from a shared start position. `oracle.rs` states the same operator
by folding operand end-position sets, and a property test compares the two.

## Concurrency boundary

Use `SentenceMatcher` only to schedule independent sentences on a caller-owned
Rayon pool. The input is a current batch, not a whole corpus, and output remains
in input-sentence order.

```rust
use rayon::ThreadPool;
use lingrep_core::fsm::SentenceMatcher;

let scheduled = SentenceMatcher::new(&matcher).match_all(&pool, &sentences);
```

Callers must keep streaming and chunking bounded. Parallel scheduling changes
neither the pattern language nor match semantics.

## Changing matcher behavior

1. Read [Performance Requirements](PERFORMANCE_REQUIREMENTS.md) before making
   a proposal. Keep memory bounded by the current batch.
2. Add a characterization or regression test before changing semantics.
3. Test complete `Match` values, not only match counts or spans.
4. For an alternative executor, compare it with the NFA oracle across bounded
   patterns and token streams, including sequence, alternation, references,
   optional, star, plus, and overlap.
5. Run focused tests, `cargo test --workspace`, formatting, clippy, and the
   repository CI command before claiming completion.
6. Benchmark supported paths before and after performance work.

## Relevant source files

- `lingrep-core/src/fsm/compiler/`: strict lowering, binding, diagnostics, budgets,
  and NFA construction.
- `lingrep-core/src/fsm/matcher/builder.rs`: mutable definition collection.
- `lingrep-core/src/fsm/matcher/compiled.rs`: immutable public executor.
- `lingrep-core/src/fsm/matcher/exec.rs`: dense NFA execution.
- `lingrep-core/src/fsm/sentence_matcher.rs`: batch-scoped sentence scheduling.
- `lingrep-core/src/fsm/inline.rs`: inline-pattern construction helper.
- `lingrep-core/src/fsm/types.rs`: `Match`, patterns, and token specifications.

Parser changes are a coordinated change with the pinned `tree-sitter-lingrep`
dependency; see [pattern-language co-development](pattern-language-co-development.md).
