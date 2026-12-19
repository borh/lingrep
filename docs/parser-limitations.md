# lingrep patterns compiler limitations

This document lists what the pattern language cannot express and the budgets
that compilation enforces.
[pattern-language-reference.md](pattern-language-reference.md) defines the syntax.

## Regular context only

lingrep patterns supports exact sentence anchors (`^`, `$`) and four non-consuming lookaround
assertions: `preceded_by(E)`, `!preceded_by(E)`, `followed_by(E)`, and
`!followed_by(E)`. Their bodies accept regular lingrep expressions,
including nested lookaround within the compiler's depth budget. Both
`preceded_by([upos=NOUN] [upos=VERB])` and `preceded_by([]{2,3})` compile.
Captures and `same_as` are rejected inside a lookaround body. Because the bodies are
regular, no unbounded backreference or recursive context is expressible.

## Strict source acceptance

The compiler accepts only the CST shape produced by the pinned
`tree-sitter-lingrep` revision. Tree-sitter recovery nodes (`ERROR` or `MISSING`)
are compile errors. End every definition with a period.

Use unquoted values in token tests. Escape `.`, `(`, `)` or `|` in a literal, as
[Unquoted values and escapes](pattern-language-reference.md#unquoted-values-and-escapes)
describes.

## Unsupported constructs

- `same_as` compares exact attribute projections such as `text`, `lemma`, and
  `unidic.kana` over one definitely assigned 1–8-token capture per definition.
  Transformed equality and unbounded backreferences are unsupported.
- Regex values use Rust `regex` syntax, not PCRE. Lookaround and backreferences
  are unsupported by that engine and produce `InvalidRegex`. `~ /re/` is an
  unanchored search; for a whole-value match write `~ /\A(?:re)\z/`.
- Token attributes are scalars or sets of strings. A CCG category, LFG
  feature structure, or GF linearization record stored as a string supports
  ordinary string tests. For a query over an individual component, have the
  producer emit it as a separate namespaced attribute, such as
  `ccg.outer_argument`. Traversal of nested values, structural equality,
  and tests for shared substructures require external analysis.
- Basic and enhanced dependency paths follow a nonempty chain of matching
  edge labels. Only basic paths accept a separate first or last edge test.
  Intermediate node predicates and path bindings are unsupported.
- Zero-length top-level matches are unsupported.
- [Scoped lookaround](pattern-language-reference.md#lookaround) can test
  neighboring sentences. To bind a peer in another sentence, use an imported
  [document relation or shared entity](pattern-language-reference.md#document-relations).
  For links stored separately, [join the endpoints](cli-usage-guide.md#joining-annotated-relations-across-sentences)
  by document, sentence and token position.
- Span selectors test sentence-local intervals, labels, heads, and fixed paths
  of recorded governor links. Immediate dominance, sisterhood, phrase
  precedence, c-command, unary chains, and unbounded governor paths require
  external analysis.

## What an external analysis can recover

Choose the unit of analysis before exporting. A count of records, a count of
distinct spans and a count of readings can all differ for the same pattern.

| Question | Evidence to keep | What the output leaves out |
|---|---|---|
| Which candidate spans satisfy two expressions? | Use [intersection](pattern-language-reference.md#intersection-) or join spans from [`--raw-matches --candidates`](cli-usage-guide.md#inspect-candidate-spans-and-successful-matches). | Raw matches alone have already passed span selection. Use `--witnesses --derivations` as well for distinct histories tied at one span. |
| Which definition produced this hit? | Read `definition` in JSON for the authored name and `pattern` for the published name. | Streams from earlier versions may contain only the shared `output_name`. |
| Which repetitions or readings contributed? | Use `--raw-matches --witnesses` for ordered iterations and captures. Declare [interpretations](pattern-language-reference.md#analytical-interpretations) and read the role occurrences in JSONL. | An ordinary repeated capture retains only its final binding. Summaries count records. |
| Which words or links satisfied a test? | Use `--raw-matches --witnesses` for successful sites, scalar values and intermediate dependency nodes. Keep `--evidence` for context. | Negative assertions show only their boundary. Enhanced paths report one route. |
| How often does a construction occur per opportunity? | Define the eligible unit and use [`--opportunities HIT/UNIT`](cli-usage-guide.md#count-opportunities) for within-sentence containment or [export observation rows](python-guide.md#count-features-in-each-unit). | Other denominators or relations require a separate join. A missing grouping key can exclude a hit from grouped counts. |
| How do frequencies predict another outcome? | Join occurrence or document records to observations using the same corpus realization and coordinates. See the [psycholinguistics queries](../examples/psycholinguistics.sql) and [gravity calculation](gravity-analysis.md). | Reading times, judgments and other external observations require their own data. |

Fragment coverage measures reachability through references. For example, if
`choice := 猫 | @bird.` matches 猫, the summary counts `bird` as reachable
even when its branch never succeeded. Use `--raw-matches --witnesses`
to check which branch contributed to a selected match.

For a complete corpus analysis, check the final `complete` event and coverage,
the selected scope and exclusions, and any sampling or retention limits.
Check `--grouping-coverage` before treating missing groups as zeros. Use
[attribute coverage](cli-usage-guide.md#attribute-coverage-ling-coverage) to
distinguish missing annotation from an observed negative.

## Resource limits

Compilation enforces deterministic budgets for source bytes, definitions,
lexicon members, expression nodes, depth, metadata, regexes, reference edges,
expansion work, generated owned bytes, states, and transitions. If compilation
exceeds any budget, it returns `LimitExceeded` without a panic or partial
matcher. CLI and web callers use the defaults and cannot raise them.

Two further budgets are specific to Boolean token tests and return their own
codes rather than `LimitExceeded`: `TokenTestTooComplex` for the
disjunctive-normal-form branch count, and `TokenTestExpansionTooLarge` for the
node count reached while substituting `test` references (charged both per `[…]`
and across the whole catalog). See
[matcher architecture](fsm-development.md).
