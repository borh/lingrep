# ling CLI workflows

Run `ling --help` to find commands and `ling COMMAND --help-all` to look up
options and defaults. Use `ling describe COMMAND` for capabilities and examples,
`ling contracts` for machine output, and `ling check --help` for pattern syntax.

## Choose a workflow

| Goal | Start here |
|---|---|
| Install the CLI and a dictionary | [Installation](installation.md) |
| Validate a catalog and its examples | [Catalogs and matching](#catalogs-and-matching) |
| Search a source or prepare it for repeat runs | [Prepared corpora](#prepared-v1-corpora) |
| Count matches, windows, or documents | [Summary workflows](#what-summarize-groups-by) |
| Restrict a run to part of a corpus | [Scope conditioning](#scope-conditioning-with---where) |
| Compare occurrences from two patterns | [Occurrence comparison](#comparing-two-patterns-occurrences) |
| Set up an analyzer | [Analyzer selection](#choose-an-analyzer) |
| Browse results in a terminal or browser | [TUI](tui-guide.md) · [Web deployment](deployment-guide.md) |
| Share a frequency report as HTML | [Static reports](#static-reports) |
| Read machine output | [JSONL filtering](#filtering-a-framed-jsonl-stream) · [TSV contracts](lingrep-tsv-contracts.md) |

## Catalogs and matching

Find two ways to suggest going home together. With UniDic CWJ, ませんか
splits into three tokens and ましょうか into two.

```bash
printf '%s\n' '一緒に帰りませんか。' 'もう帰りましょうか。' |
  ling matches --pattern 'masenka := ませ ん か. mashouka := ましょう か.' -
```

```text
一緒に帰り ⟦ませんか⟧ 。
もう帰り ⟦ましょうか⟧ 。
```

`--pattern` accepts an expression or a catalog. End each definition with
a period. Inline catalogs allow helper fragments and require at least
one public pattern. Use `--patterns -` for a catalog on stdin when the
corpus comes from a file.

### Check examples against your dictionary

Save the pattern and its [expected token span](pattern-language-reference.md#checking-exact-example-spans)
in `catalog.lx`. With UniDic CWJ, ませんか spans tokens 3 through 5 (counting from zero).

```lingrep
examples: [{text: "一緒に帰りませんか。", spans: [[3, 6]]}]
masenka := ませ ん か.
```

Use the same analyzer and dictionary as for your corpus. For counterexample
suggestions, put one sentence per line in `sentences.txt`.

```bash
ling check --patterns catalog.lx --verify-examples
ling check --patterns catalog.lx --verify-examples --name masenka
ling check --patterns catalog.lx --verify-examples \
  --propose-counterexamples sentences.txt
```

Verification checks patterns before and after publication policy and
fragments in isolation. Unavailable attributes or analysis errors stop the check.

- `span_mismatch` includes `expected_spans` and `actual_spans` in JSON.
- `vacuous_counterexamples` means the sentence still fails to match after
  each supported relaxation of a single constraint. Use the reported
  stopping element to revise the example. The exit status stays unchanged.
- `shared_output_span` flags definitions with the same `output_name` when
  a bounded search finds a shared span before publication policy.

To inspect a match token by token, open it in the Sample debugger from
Analysis tools or choose **Debug sentence** in the reader. Links from
the current run preserve its scope. If you edit the text, the debugger switches
from stored tokens to
[live analysis](deployment-guide.md#configure-live-analysis-for-the-sample-debugger).

### Format a pattern file

`ling fmt` puts each definition on its own line. Use `-` to read from stdin.

```bash
printf '%s\n' 'masenka:=ませ ん か. mashouka:=ましょう か.' | ling fmt -
# masenka := ませ ん か.
# mashouka := ましょう か.
```

`ling fmt catalog.lx` writes to stdout and leaves the file unchanged.
`ling fmt --check catalog.lx` prints no source and exits with status 1
if formatting would change the file. Invalid input gives status 2 and
the location of the first error.

### Simplify and compare pattern source

Preview edits with `--lint`, then print the shorter form with `--simplify`.

```bash
ling check --lint --pattern 'mashouka := [text=ましょう] [text=か].'
printf '%s\n' 'mashouka := [text=ましょう] [text=か].' | ling fmt --simplify -
# mashouka := ましょう か.
```

Each `simplify_pattern` warning gives a byte range and a replacement.
For unnamed expressions, offsets refer to the generated `inline := ….`
definition. Simplification also removes redundant parentheses and duplicate
tests, shortens `{0,1}` to `?`, turns singleton sets into equality tests
and combines alternatives such as `[upos=VERB | upos=NOUN]` into
`[upos in {VERB, NOUN}]`.

For dependency searches, `--simplify` combines adjacent alternatives such
as `obj|obj:*` into `family(obj)`. It leaves literal sets alone. A single
positive basic edge can go directly after its named anchor. For example,
`v:[upos=VERB] where $v -[obj]-> _` becomes
`v:[upos=VERB] -[obj]-> _`. Both forms keep `$v` available in `key:`.

Find repetitions such as 降っても降っても by requiring the same lemma
before each ても. Compare two spellings of the pattern with `--normalize`.

```bash
for pattern in \
  'repeat := [upos=VERB & lemma=${?verb}] て も [lemma=${?verb}] て も.' \
  'repeat := [lemma=${?x} & upos=VERB] て も [lemma=${?x}] て も.'
do
  printf '%s\n' "$pattern" | ling fmt --normalize -
done
```

Both normalize to the same pattern.

```lingrep
repeat := [lemma=${?v1} & upos=VERB] て も [lemma=${?v1}] て も.
```

Normalization sorts token tests and set members and renames local variables.
Use `ling fmt --normalize --check catalog.lx` to check a file.

Both modes preserve capture names, token order and pattern alternatives.
They leave references in place and avoid moving terms across comments.
Different normalized outputs can still match the same inputs.

### Expand one pattern

```bash
printf '%s\n' 'fragment ending := か [text=。] $. masenka := ませ ん @ending.' |
  ling fmt --normalize --expand masenka -
# masenka := ませ ん (か [text=。] $).
```

The final `$` restricts the match to the end of the sentence.
`--expand` substitutes fragment, test and set references within compiler
limits, omits descriptive metadata and checks that the result compiles.
Use the original catalog if expansion fails because of scoped references,
captures in referenced definitions, literal parameters, skip rules,
publication policy or other constraints.

### Compare expressions and find duplicate patterns

```bash
ling check --pattern '[text=ましょう] [text=か]' --equivalent 'ましょう か'
ling check --pattern '[!(lemma=帰る)]' --equivalent '[lemma!=帰る]'
ling check --patterns catalog.lx --equivalent first second
ling check --patterns catalog.lx --duplicates
ling check --patterns catalog.lx --duplicates --compare-with other.lx
```

The first pair is equivalent. The second differs on a token with no
`lemma`. Only the negated equality test matches that token.

Compare two expressions or two emitting patterns from one catalog.
The comparison ignores names and runs before catalog-wide result policy.

- `equivalent` means that the resolved bodies and pattern policies match, or
  that both span-containment checks prove equality for patterns whose results
  depend only on the span and whose pattern policies match.
- `different` gives a token sequence, the side that matches and the half-open
  token span that only that side selects. Omitted attributes are absent.
- `unknown` means that the checks cannot determine equivalence. For example,
  equal spans alone cannot establish which capture wins when alternatives change
  order.

`--duplicates` groups emitting patterns by resolved body and pattern policy,
including capture names, key projections and output aliases. It lists file
names and byte ranges in catalog order. Include `--compare-with` to search
additional files as well. This structural check can miss equivalent
expressions that require a containment proof.

Use `--json` to read `data.equivalence.result` or `data.duplicates`.
The findings are informational and do not change the exit status.

### Pattern diagrams

```bash
ling check --patterns catalog.lx --diagram --diagram-format svg \
  --output-dir diagrams
```

The destination must be absent. `ling` stages the complete export beside it.
On a filesystem without a no-replace rename, another writer can race the
final rename and lose an empty destination directory. Use a destination
under your control.

### Filtering a framed JSONL stream

Keep the run, definition, and completion records when filtering matches.
Downstream tools use them to identify the catalog, corpus, and scan coverage.

```bash
ling --json matches --corpus corpus.lingcorpus --pattern '[upos=NOUN].' \
  | jq -c 'select(.type != "match" or .data.surface == "猫")' > cats.jsonl
```

The completion counters and sequence numbers still describe the original
scan. Require a `complete` record before using the stream as evidence of a
successful run. Use `ling contracts lingrep.query/v2 --json` for the schema.

### Dependency evidence

Use `--evidence` when a binding falls outside the published span. The
evidence includes the sentence and the words bound by captures and
dependency constraints, independent of `--context`. TSV provides one row per
evidence word. Save JSONL when you need the corpus identity and completion
record. [TSV evidence fields](lingrep-tsv-contracts.md)

Text output prints a record's graph bindings on the line before the match.
For `[upos=VERB] -[obj]-> o:[upos=NOUN]` over a verb with two objects, the two
records differ in that line. A word is shown as its surface and word ID.

```text
o=本#1
本と雑誌を ⟦読む⟧
o=雑誌#3
本と雑誌を ⟦読む⟧
```

Plain `--tsv` rows omit bindings. Use `--tsv --evidence` or `--json` to read them.

### Comparing two patterns' occurrences

```bash
ling --json matches --corpus corpus.lingcorpus --evidence \
  --patterns before.lx > before.jsonl
ling --json matches --corpus corpus.lingcorpus --evidence \
  --patterns after.lx > after.jsonl
ling diff --level roles before.jsonl after.jsonl
```

Use the same corpus, analysis, and sentence selection for both runs. Compare
two direct runs or two prepared runs. `diff` requires a completion record
on each side and rejects `--retain` output. With `--limit`, use a prepared
corpus so both runs record their analysis identity before the scan. The
comparison stops before the first incompletely scanned sentence.

To export all aligned roles as TSV, run
[`examples/compare_occurrences.py`](../examples/compare_occurrences.py) on two
complete, unsampled `--evidence` streams. For two annotations of the same
source, use the [paired treebank workflow](paired-treebank-comparison.md).

### Joining annotated relations across sentences

[Scoped lookaround](pattern-language-reference.md#lookaround) can test
neighboring text and emit a match in the current sentence. For imported
[document relations](pattern-language-reference.md#document-relations),
bind a named endpoint with `where relation(...)` or `same_entity(...)`.
In `lingrep.query/v2`, a document binding's `value.endpoint` identifies
a span by `sentence_ordinal` and `span_id`. Its optional `span` object
gives the peer's `surface` and zero-based token interval `[start, end)`
in that sentence. The same fields appear on `value.edge.source` and
`value.edge.target` for span endpoints. Older records can carry only IDs.

For annotations held in a
separate table, join both endpoints to sentence-local matches as below.

In JSONL `match.data`, `source_name` gives the source label and
`document_ordinal` identifies the document within the input. Use
`document_sentence_ordinal` for a sentence within that document or
`corpus_sentence_ordinal` for a sentence across the input. Within a sentence,
`span.start` is the zero-based token offset. Build the relation annotations
against the same corpus realization and token coordinates as the match run.

This CoNLL-U example has two sentences in one document. Save the following as
`mentions.conllu`.

```conllu
# newdoc id = demo
# text = 花子
1	花子	花子	PROPN	_	_	0	root	_	_

# text = 彼女
1	彼女	彼女	PRON	_	_	0	root	_	_
```

```bash
ling --json matches --input-format conllu \
  --pattern 'mention := [upos in {PROPN, PRON}].' mentions.conllu > mentions.jsonl
```

In DuckDB, use the annotated relation in `links` to find both endpoints. The
example annotation connects token 0 of sentence 1 to token 0 of sentence 0
in document 0.

```sql
WITH hits AS (
    SELECT data.document_ordinal AS doc, data.document_sentence_ordinal AS sent,
           data.span.start AS token, data.surface AS surface
    FROM read_json_auto('mentions.jsonl') WHERE type = 'match'
),
links(doc, antecedent_sent, antecedent_token, mention_sent, mention_token) AS (
    VALUES (0, 0, 0, 1, 0)
)
SELECT a.surface AS antecedent, m.surface AS mention
FROM links l
JOIN hits a ON (a.doc, a.sent, a.token) = (l.doc, l.antecedent_sent, l.antecedent_token)
JOIN hits m ON (m.doc, m.sent, m.token) = (l.doc, l.mention_sent, l.mention_token);
```

The result is `花子` → `彼女`. The annotation supplies the coreference relation
and the match records supply its endpoint evidence.

### Declared result policy in published records

Catalog declarations can set a grouping key or render a unit. Publication
policy can suppress matches. Use `--raw-matches` to inspect the input to
policy and `--trace-policy N` to inspect publication decisions. See the
[pattern reference](pattern-language-reference.md#policy-block) for each
statement and `ling contracts lingrep.query/v2 --json` for output fields.

Use `ling summarize --json --policy-drops` to add attribution to the
completion record. The report keys each removal by the effective statement
and the dropped definition's authored name. A resolve row names the first
blocking cohort's definition when it has one definition and both cohorts
have uniform raw spans. Statement totals remain available if the attribution
table exceeds its budget. In Analysis tools, enable **Attribute policy drops**
in Run options to see the same report.

### Inspect candidate spans and successful matches

Each JSON match carries the authored `definition` alongside the published
`pattern`. Two definitions can share an `output_name`. Group by `definition`
to keep them separate. Streams produced by earlier `ling` versions may omit
`definition`.

```bash
ling --json matches --corpus corpus.lingcorpus --patterns catalog.lx \
  --raw-matches --candidates --witnesses
```

* `--raw-matches` skips publication policy. The matcher has already selected
  spans at this stage.
* Add `--candidates` to see shorter alternatives at the same start and nested
  matches that passed the pattern's constraints. For `p := 猫 | 猫 の 手.` on
  three tokens, the spans are [0, 1) and [0, 3). Equivalent paths to the same
  span still share the usual tie rules. The matcher charges this search
  against its resource limits.
* Add `--witnesses` to see the selected derivation. Both inspection options
  require `--raw-matches` and JSON. They work independently.
* Add `--derivations` to `--witnesses` for distinct successful histories
  tied at a selected span. This option can produce several records per span.
  Combine `--derivations` with `--candidates` to include shorter and nested
  spans as well.

Each entry in `witnesses` has a `kind`, a `name`, a `site`, and a half-open
sentence token `span`. The catalog byte range `source_span` identifies the
enclosing definition when the site has no finer location. Authored captures
remain in `captures`. Count distinct matches
per site for observed coverage. Compare sites within the same catalog.

| Name | Evidence |
| --- | --- |
| `@noun` | A completed inclusion of `noun`. The site distinguishes repeated references. |
| `\|1.2` | The second arm of the first alternation, numbered from one in expansion order. |
| `?x:lemma` | The tested token and its scalar `value`. |
| `followed_by`, `preceded_by` | Positive tests report the nearest accepting boundary in the first successful arm. Negative tests mark only the assertion boundary. A leading `!` denotes a negative test. |
| `path.1.0` | A positive dependency path, numbered by relation and then by step from the dependent at zero to the head. Enhanced paths show one successful route. An empty node has a zero-width span and an `.empty.N` suffix. |

Repeated sites retain ordered events, including `iteration` and `capture`.
Ordinary captures still expose the last binding. For a scoped assertion,
`context_before` and `context_after` count tokens beyond the sentence.
`--evidence` includes local witness words without adding capture roles.
Failed paths, branches inside assertions and indistinguishable internal
paths are outside this report. Summary coverage follows
static references, including branches that the matcher never used.

### Count opportunities

How many sentences ending in `か。` also end in `ませんか。`?
For `--opportunities HIT/UNIT`, name the hit pattern first and the
eligible unit second. Both must emit matches.

```bash
printf '%s\n' '一緒に帰りませんか。' 'もう帰りましょうか。' '何時ですか。' |
  ling --json matches --pattern \
    'question := ^ []* か [text=。] $. masenka := ませ ん か [text=。] $.' \
    --opportunities masenka/question - |
  jq -c 'select(.type == "complete") | .data.opportunities'
```

```json
{"hit":"masenka","unit":"question","eligible":3,"hits":1}
```

Only the first sentence contains a complete `masenka` match. Each distinct
unit counts once, even with several hits. Overlapping units count independently.

Counts follow publication policy. Use `--raw-matches` to count before policy.
Sampling is allowed. Omit `--limit` and `--retain`.
For counts of several endings per sentence, see
[Python observation tables](python-guide.md#count-features-in-each-unit).

### Choose compound length in Analysis tools

Under **Run options**, enable **Derive compounds**. Choose **Pairs** to find
every pair of adjacent matches or **Pairs and triples** to include three-part
chains. **All lengths** includes every longer chain in the sentence too.
With two definitions matching every token, a 30-token sentence alone has
over a billion full-length combinations. Start with pairs for dense catalogs.

The server stops the run if it exceeds 16,384 distinct compound patterns or
the 128 MiB chain budget for one sentence. Shorten the chains or narrow the
catalog before retrying.

If an Analysis tools run reaches the compound limit, pass `--no-compounds` to
`ling summarize` or `ling matches` when using `--serve` or `--link`. The page
opens with **Derive compounds** turned off.

```bash
ling summarize --serve --no-compounds --overlaps keep \
  --corpus corpus.lingcorpus --patterns catalog.lx
```

### What `summarize` groups by

The grouping precedence is declared key, rendered unit, authored lexical
term, then matched surface. A match that cannot supply its declared key is
counted as unkeyed. Use `--grouping-coverage` to measure grouping coverage
before `--top` selects rows. These counters cover records presented to grouping
after publication policy.

For a corpus scan, `ling summarize --json` reports `definition_coverage` in
the complete record. It counts each authored emitting definition before output
renaming and lists definitions with no published matches. Fragment and set
coverage follows references in the matched definitions' bodies, including
indirect references and unvisited branches. Row limits such as `--top` do not
change these figures.

```bash
ling --json summarize --corpus corpus.lingcorpus --patterns catalog.lx \
  --grouping-coverage
```

### Counting by a sentence span

Choose the span kind from the analyzed corpus. A match outside every span
of that kind is unkeyed. For bunsetsu, use GiNZA or CoNLL-U with a complete
`BunsetuBILabel` sequence. Use the
[sentence span reference](pattern-language-reference.md#sentence-spans) for
the available annotation kinds and their coordinates.

### Occurrence measurements

The [occurrence measurement example](../examples/occurrence-measures.lx) and
[psycholinguistics catalog](../patterns/processing/reading-predictors.lx) provide reusable
patterns for sentence dependency complexity and Japanese reading predictors.
Prepare the input with the required token and span annotations. See
[occurrence measurements](pattern-language-reference.md#occurrence-measurements)
for the definitions and their interpretation.

### Counting per document

Use the `document` record's `tokens_admitted` as the denominator for that
document. Documents with admitted sentences have a record even when every
pattern has zero matches. Documents with zero admitted sentences contribute no
record.

### Counting per sentence-aligned token window

```bash
ling --json summarize --by-window 300 --corpus corpus.lingcorpus \
  --patterns catalog.lx
```

A sentence belongs to the window containing its first token. Divide the
document-local starting token position by the window size and round down.
Window ordinals restart in each document and can have gaps. Use
`--window-position-basis all-tokens` with exclusions when comparing window
ordinals against an unfiltered run. Both bases count only admitted sentences.
The stream contains windows with admitted sentences, including windows with
zero matches. [Output lookup](#machine-output)

### Counting by match width

Use `--by-token-width` to distinguish equal groups produced by spans of
different widths. For windowed counts, read `token_width_counts` alongside
the pattern totals in `ling contracts lingrep.window-counts/v1 --json`.

### Counting per section

```bash
ling --json summarize --by-section --corpus paper.lingcorpus \
  --patterns constructions.lx --pattern-filter tense=past \
  --group-patterns-by aspect
```

The scope applies first. A sentence carrying several labels contributes to
each label. Unlabeled sentences use the final `null` label. An artifact
must carry section labels to use this mode.

Grouped `pattern_sentences` sums each member pattern's matched-sentence
count. Two patterns matching the same sentence contribute two occurrences.
A rate using admitted sentences as the denominator can therefore exceed
100%. Definitions that share an `output_name` must have the same value for
the selected metadata key. If the grouping value is missing or is not a
string, the summary omits the pattern.

### Counting per metadata value

Use `--by-metadata @document.KEY` for a summary by metadata value. A document
with a list contributes to each distinct member, so totals across values
can exceed totals for the whole corpus. An absent key or empty list
contributes to `value: null`. The string `"1"` and the number `1` form
one value. Use each value's admitted token or sentence count as its
denominator.

### Discovering contiguous token sequences

```bash
ling mine --corpus corpus.lingcorpus --attribute upos --max-width 5 \
  --min-support 10 --bitmaps --output pos.lingmine
```

A sentence boundary or missing projected value ends a sequence. Occurrence
counts include overlaps. Support counts distinct units. By default each
document is one unit, including documents with no occurrences or no admitted
sentences. Contiguous and gapped sequences support widths 1 through 255, with
a default of 5. Lexical values and class labels allow up to 53 positions so
every `lexical_mask` and `class_mask` is exact in JSON readers that use
binary64 numbers. Dependency subtrees support widths 1 through 5.

To group documents, supply one artifact-bound `--unit-map` JSONL file per
corpus in argument order. In this example, documents 0 and 2 share a unit.

```jsonl
{"analysis_identity":"<artifact analysis identity>","unit_count":2}
0
1
0
```

Give each document an ordinal from zero to `unit_count - 1` and use every
declared unit. In pooled runs each corpus starts after the entire unit range
of its predecessors. Give `--include-units` one global ordinal per JSONL
line. The selected units retain their indices.

The bundle contains a manifest and `patterns.jsonl`. With `--bitmaps`, each
row's `bitmap.offset` and `bitmap.bytes` locate its portable Roaring bitmap
in `support.roaring`. With a unit map, `units.u32le` maps each global
document ordinal to its unit. Verify component sizes and digests before
reading the components. Consult the corpus's sharing terms before
distributing a bundle because its rows can contain source words and its
bitmaps identify where they occur. Use `ling contracts lingrep.mine/v1 --json`
for the manifest.

#### Mine token tuples and bounded gaps

Repeat `--attribute` to form one symbol from the exact scalar values in
argument order. For example, on a prepared CoNLL-U corpus:

```bash
ling mine --corpus treebank.lingcorpus --attribute upos --attribute dep.rel \
  --max-width 3 --max-gap 2 --min-support 5 --bitmaps --output tuples.lingmine
```

A tuple sequence has one array per selected token in `values`, such as
`{"values":[["VERB","root"],["NOUN","obj"]],"max_gap":2}`. The manifest
lists tuple fields in `attributes`. A scalar sequence uses a flat array.

`--max-gap` counts skipped token positions between successive selected
tokens. Zero requires adjacent positions. A skipped position can carry a
missing value, and every selected position must carry all selected
attributes. Each increasing tuple of token positions counts once, even
when multiple tuples share endpoints. A sequence stays within one sentence.
Support is the number of distinct units containing any such tuple, so an
extension cannot have greater support than its prefix.
If a sentence exceeds the mining work limit of 4,000,000,000 steps, the run
fails before publishing a bundle. Lower `--max-width` or `--max-gap` to narrow the search.

To count rows from `patterns.jsonl`, use the same attributes, width, and
gap settings as in discovery. Each row's `max_gap` must match the command.

#### Mix lexical values with another attribute

Use `--lexical-attribute` and a `--lexical-values` JSON string per line to
select which tokens use the lexical attribute. Other tokens use
`--attribute`. With `--lexical-by`, each row is a pair such as
`["助詞","が"]`, and both values must match on one token. The output
`lexical_mask` stores one bit per position from bit zero. Equal
strings with different masks identify different sequences.

With multiple selected attributes, a listed lexical value replaces the whole
tuple at that position. Other positions keep their tuples in attribute order.
For example, `{"values":[["VERB","INF"],"to"],"lexical_mask":2}` has a tuple
followed by a lexical string. The manifest identifies this representation as
`utf8_tuple_array_with_lexical_mask`. A set bit requires a string and a clear
bit requires a tuple with the selected arity. Keys compare positions from left
to right. At a position, lexical strings sort before tuples, and tuple fields
compare in attribute order.

#### Replace tokens with class labels

Use `--class-labels` to count tokens by labels from your own file, such as
thesaurus numbers or word-vector cluster IDs. Repeat `--class-key` to name the
scalar attributes that form each token's key, in key order. Each file row is
`[key, label]`. With one `--class-key` the key is a string. With several it is
an array in `--class-key` order. A label can be any string. A key listed twice
is an error.

```bash
ling mine --corpus corpus.lingcorpus --attribute lemma \
  --class-key lemma --class-key unidic.lform --class-key unidic.pos1 \
  --class-key unidic.pos2 --class-key unidic.pos3 --class-key unidic.pos4 \
  --class-labels classes.jsonl --max-width 3 --output classes.lingmine
```

```jsonl
[["猫","ネコ","名詞","普通名詞","一般","*"],"animal"]
```

UniDic stores an empty part-of-speech level as `*`, so keys contain `*` where
the dictionary does. With `--class-key unidic.lemmaid` the same row is
`["28806","animal"]`.

At each token, a value listed in `--lexical-values` takes precedence, then a
class label, then the `--attribute` value. A token gets a label only when it
carries every key attribute, and then it gets the label even if it lacks the
`--attribute` value. A label replaces the whole tuple at its position.
`class_mask` marks labeled positions in the same way as `lexical_mask`, and no
position is set in both. A label therefore forms a different sequence from an
attribute value or lexical value with the same string.

The manifest's `class_projection` records the key attributes and the row
count and digest of the file. `classified_tokens` counts the scanned tokens
that received a label. A zero count means that no key in the file equals the
values of the scanned tokens.

#### Count selected sequences by unit

Pass `--sequences selected.jsonl` with one row per sequence, such as
`{"values":["の","ため"]}`. With lexical values or class labels, use the same
options as discovery and retain each `lexical_mask` and `class_mask`, including
zero. Each row of `unit_counts.jsonl` gives the sequence ID, unit ordinal,
and nonzero count. Resolve IDs using the selection file's zero-based line
numbers. Parsed patterns stay in memory while the
corpus is scanned. Each row may be up to 8 MiB. Use
`--max-sequence-list-bytes` to cap the input file for a run. When splitting a
list to fit available memory, add the number of rows in preceding chunks to
each chunk's `sequence_id` and keep the same mining options and corpus order.

#### Count selected sequences by document window

Add `--by-window N` to `ling mine --sequences`. Window assignments follow
[windowed summaries](#counting-per-sentence-aligned-token-window), including
`--window-position-basis` and `--exclude-sentences`. A sequence belongs to
the window containing its sentence's first token.

- `window_counts.jsonl` lists nonzero counts by `sequence_id`,
  `document_ordinal`, and `window_ordinal`. Sequence IDs are zero-based
  input line numbers.
- `windows.jsonl` lists `tokens` and `sentences` for every window with an
  admitted sentence, including windows with no sequence counts.

With multiple corpora, document ordinals are global in corpus argument
order. If you supply unit maps, use the document-to-unit mapping in
`units.u32le` to sum window counts by support unit.

#### Mine basic dependency subtrees

Use `--dependency-subtrees` on a prepared CoNLL-U corpus. Set
`--max-width` to the largest number of selected nodes.

```bash
ling mine --corpus treebank.lingcorpus --attribute upos --dependency-subtrees \
  --max-width 4 --min-support 5 --bitmaps --output trees.lingmine
```

A subtree is a connected set of words linked by basic head-to-dependent
edges. A word can root a selected subtree anywhere in the sentence.
Each selected set counts once, including sets with interchangeable
children. A node's `values` array follows attribute order. Each child
carries its `relation` label and its own `node`. The canonical key
sorts children by relation and then by their canonical node, preserving
repeated children. The key is independent of token positions and sibling
order.

```jsonl
{"tree":{"values":["VERB"],"children":[{"relation":"obj","node":{"values":["NOUN"],"children":[]}}]}}
```

Pass rows in this form to `--sequences` with the same attributes and
`--dependency-subtrees` to count each subtree per unit. Discovery bundles
with `--bitmaps` also work with `mine-significance`. Nodes with missing
selected values are ineligible, and only edges with a basic head and label
participate. A run that exceeds the sentence work limit fails before
publishing a bundle. Use a smaller width to narrow the search.

#### Test support with stratified label permutations

Select candidates independently of the labels. Use a mining bundle with
`--bitmaps`. Supply a label and a stratum for each included unit in
ascending global order, headed by the bundle's selection identity.

```jsonl
{"selection_identity":"<mining selection identity>"}
{"unit":0,"label":"a","stratum":"short"}
{"unit":1,"label":"b","stratum":"short"}
```

```bash
ling mine-significance --bundle pos.lingmine --unit-labels labels.jsonl \
  --permutations 999 --seed 827 --alpha 0.05 --output significance
```

Choose strata in which labels are exchangeable under the null. Each
permutation preserves label counts within strata. Use the permutation
maxima for inference and the overall critical value when selecting across
labels. A score must exceed the cutoff. A null cutoff means no finite
cutoff was estimated. The normal tail printed per candidate is an
approximation.

In Pearson III mode, first restrict to candidates whose `maximum_score`
reaches the manifest's `testability_cut`, then compare observed scores
with `critical_overall`, the cutoff across all labels. Reuse a
`--testability-cut` only for the same candidate family. Use
`ling contracts lingrep.mine-significance/v1 --json` for the manifest.

### Saving per-document counts: count tables

```bash
ling summarize --write-table corpus.lingtable --corpus corpus.lingcorpus \
  --patterns catalog.lx
ling --json table corpus.lingtable --where '@document.year >= 1950' \
  --corpus corpus.lingcorpus --patterns catalog.lx
```

Build once over the full prepared corpus. Query the table with document
metadata conditions. Each read verifies the table and avoids matching and
tokenizing again. Rebuild after changing the corpus, catalog, or matcher
revision. Place the table on a disk with room for aggregation and sort
files beside the destination.

Use `--select PATTERN --key '$n.lemma=坂'` to filter exact compound fields.
The subset total includes all matching entries before `--top`. The pattern
total covers every entry under the scope. For `--entry PATTERN=KEY`,
use the JSON row's typed `group` object if several entries print the same
key.

To count without a saved table, pass `--recompute BINDING` to `ling table`
or `ling contrast` in place of the table. `BINDING` is a JSON object with
the `analysis_identity`, `catalog_fingerprint`, and `matcher_revision` from
the `run` record of an earlier run. The command fails if the local corpus,
catalog, or matcher differs. Otherwise it counts into a temporary table and
deletes it when the run ends, and the `run` record's `table` is an empty
string.

In web Frequencies and Compare, the copied command verifies the local
corpus and catalog, then rebuilds counts in a temporary table. Use
**Copy command using a count table** to reuse an existing table. For a
catalog with `near` tests, the command starts with
`LINGREP_VECTORS_PATH=VECTORS.vec`. Replace `VECTORS.vec` with the
word-vector file that the server uses.

### Exporting sparse document counts

```bash
ling --json table corpus.lingtable --by-document \
  --corpus corpus.lingcorpus --patterns catalog.lx \
  --source-metadata @document.identifier
```

Missing cells are zero. The entry dictionary includes entries with zero
occurrences in the scope. Keep the run and dictionary with the cells.
Resolve table-local entry IDs before joining independently created tables.
Use `ling contracts lingrep.table/v1 --json` for the record layouts.

### Comparing two scopes: `ling contrast`

Use the same table with `ling contrast --where CLAUSE --versus CLAUSE`.
Each clause selects documents. An omitted clause selects the entire corpus.
The scopes can overlap, so use the reported shared document and token
counts before interpreting the ranked differences. See
`ling contracts lingrep.contrast/v1 --json` for the output.

### Sets of similar words: `ling neighbors`

Use `ling neighbors --vectors vectors.vec --top 20 重要` to print a set.
Choose a catalog attribute whose spelling matches the vector vocabulary.
Check the selected words before using the set as a linguistic category.

The text file uses word2vec format, one `value x1 ... xn` row per value
with an optional `count dimensions` header. To pin a bundle, place
`vectors.vec` beside `manifest.json` and pass the directory to `--vectors`.

```json
{
  "schema": "lingrep.word-vectors/v1",
  "blake3": "<64 lowercase hex digits>",
  "provenance": {
    "resource": "my-english-lemmas",
    "attribute": "lemma",
    "vocabulary_sources": ["<immutable lexicon or corpus release>"],
    "selection": "<included values and frequency cutoff>",
    "encoding": "<model revision and vector transformations>"
  }
}
```

Use `b3sum vectors.vec` for the digest. Keep the installed bundle immutable
and retain its license. A packed bundle preserves scores and provenance.
Retain the original bundle if a saved question pins its digest.

```bash
cargo run --release --locked -p lingrep-corpus --example pack-word-vectors -- \
  ./vectors-text ./vectors-packed
```

[Similarity tests in patterns](pattern-language-reference.md#similarity-tests)

### Attributes the corpus cannot supply

Use `ling check --schema SCHEMA` before running a catalog on a different
kind of input. A schema-missing attribute is absent from every token.
Positive tests and absence-sensitive exclusions on that attribute match
nothing. A complemented predicate `!(…)` matches absent values.
Dependency constraints require edge attributes and fail binding when those
attributes are unavailable. Use `ling coverage` when the schema supplies
the key and the question is how often tokens carry it.
[Attribute tests](pattern-language-reference.md#token-tests)

## Scope conditioning with `--where`

`--where` restricts the sentences presented to matching by document and
sentence metadata, authored divisions, and the section labels active at each
sentence. The clause applies to the whole catalog. `table` and `contrast`
accept document metadata conditions.

```bash
ling matches --patterns patterns/discourse/sentence-final.lx \
  --where '@document.subject_area = 社会学 & (@document.year >= 2010 | @document.keywords contains 農学)' \
  corpus/
```

```ebnf
clause    = disjunct , { "&" , disjunct } ;
disjunct  = predicate | [ "not" ] , "within(" , kind , "," , clause , ")" | "(" , clause , { "|" , clause } , ")" ;
predicate = owned-key , op , value
          | key , ( "in" | "not in" ) , "{" , value , { "," , value } , "}"
          | key , ( "contains" | "not contains" ) , value
          | "@section" , ( "=" | "!=" ) , value
          | "@section" , ( "in" | "not in" ) , "{" , value , { "," , value } , "}" ;
op        = "=" | "!=" | "<" | "<=" | ">" | ">=" ;
```

Conjunction is the default and disjunction requires parentheses: `a & b | c`
is a parse error reporting the grouping to supply. Outside `not within`, negation
is per predicate, through `!=`, `not in` and `not contains`. Predicate values
are bare tokens, with `"…"` available for a value containing a delimiter or a
space.

### Section predicates

A sentence can carry several active section labels. A section predicate
tests membership in that set. `@section = x` and `@section != x` are
complements when the input records section labels. Ordered comparisons
and `contains` are invalid for section labels.

The reader applies its admission settings before the run applies the
scope. To select references with `@section = references`, configure the
Markdown reader to admit references. A scoped run may skip entire token
blocks.
Use `ling corpus inspect --verify` to check the whole artifact.
[Markdown admission rules](markdown-corpus-dialect.md)

### Skip specific prepared sentences

Pass `--exclude-sentences FILE` to `matches` or `summarize`, including
`summarize --by-window`. The JSON file lists zero-based
`corpus_sentence_ordinal` values from the artifact. Copy its analysis
identity from `ling corpus inspect --json` into the file. The identity covers
the source and analysis settings. Keep the file with the artifact whose
sentence order it uses.

```json
{"analysis_identity":"<artifact analysis identity>","sentence_ordinals":[12,45]}
```

In matches and grouped summaries, `--where` and the file both apply.
For windowed summaries, see [window positions](#counting-per-sentence-aligned-token-window).
A JSON run reports the list's digest and the number of distinct ordinals
under `sentence_exclusions`.

### What each operator accepts

| Operator | Rule | Shape mismatch when |
|---|---|---|
| `=`, `!=` | compares text, including `true` and `false` for booleans | the value is a list or a nested object |
| `<`, `<=`, `>`, `>=` | parses both operands as decimals, whatever type the value has | the value does not parse as a decimal (`pages: "47-56"`), or is a list or object |
| `in`, `not in` | set membership under the `=` rule | the value is a list or object |
| `contains`, `not contains` | membership in a list-valued key | the value is a scalar or object |

Ordered comparison accepts both `"2013"` and `2013`. A nonnumeric literal
such as `year >= abc` fails before the run. A nonnumeric stored value
counts as a shape mismatch for its document.

### Interpreting scope counts

For a missing metadata field or an incompatible value shape, both the
positive and negative predicates are false. For example, `year < 2010`
and `year >= 2010` leave out missing and nonnumeric years. Inspect
`excluded_missing_field` and `excluded_shape_mismatch` before treating
the scopes as a partition. A document can pass a metadata condition
while none of its sentences passes a section condition.

Use scope counts as corpus denominators only when `scope.basis` is
`corpus`. A direct run stopped by `--limit` reports an observed prefix.
Prepared scope counts cover the artifact even when matching stops early.
Prepared sentence ordinals stay fixed under a scope. Direct input
compacts ordinals as it admits sentences.
[Output lookup](#machine-output)

## Static reports

Render a completed corpus or per-document frequency summary to HTML.

```bash
ling --json summarize --corpus essays.lingcorpus --patterns catalog.lx \
  --by-document --top 20 > summary.jsonl
ling report render summary.jsonl --output report.html
```

Open the file in a browser or publish it on a static host. `--by-document`
includes admitted token counts, even for documents with zero matches. Use
`--top` in the summary to limit rows per partition. `ling report` warns above
50,000 frequency rows because large tables can load slowly in browsers.

To publish example sentences, use the same prepared corpus, catalog, scope,
and selection settings for both queries. If the two files record different
inputs or selections, rerun both queries with matching settings.

```bash
ling --json matches --corpus essays.lingcorpus --patterns catalog.lx \
  --evidence --limit 20 > examples.jsonl
ling report render summary.jsonl --examples examples.jsonl --output report-with-examples.html
```

Under **Reproduce this report**, copy the command to render the saved JSONL
again. Use a new output path each time.

To build the report from a saved frequency question, pin the corpus analysis
in the question. Use corpus-wide or per-document counts.

```bash
ling report build question.json --top 20 --example-limit 20 --output report.html
```

Omit `--example-limit` for frequencies alone. The report shows the command
to rerun the question. Keep `question.json` with the report if readers need
to rerun it. Pass `--corpus ./local.lingcorpus` to use a local copy.

## Saved questions

Use `ling question init > question.json` to generate an editable starter.
Pass `--pattern SOURCE` to embed your catalog source. Run
`ling --json contracts lingrep.question/v2` for the JSON Schema.

```json
{
  "format": "lingrep.question/v2",
  "catalog": {"source": "pattern noun := [upos=NOUN]."},
  "corpus": {"name": "essays", "analysis": "0586af49…"},
  "where": "@document.year >= 2010"
}
```

```bash
ling question run question.json
ling --json question run question.json --summarize -- --top 20
ling question run question.json --corpus ./local.lingcorpus
```

In web Search, download `question.json` and copy the command under **Query
and CLI command**. Use `--corpus NAME` or `--corpus PATH` to choose a local
corpus. If the question records an analysis, the CLI verifies it before
writing results.

To open a saved matching question in web Search, use the corpus name on the
server:

```bash
ling question run question.json -- --link essays=https://example.org/ling/
```

If the question records a corpus analysis, `--link` can use that identity
and let the server verify it. Use `-- --serve` to search a local corpus in
the browser.

Add `--any-analysis` to use a corpus whose analysis differs from the
recorded one, such as `--corpus novels --any-analysis` or a rebuilt corpus.
Questions with a document ordinal or sentence exclusions require their
recorded analysis.

Pass output options such as `--limit`, `--top`, or `--context` after `--`.
Set scope, sampling, overlap policy, and grouping in the question file.
If you pass an option such as `--where` after `--`, the diagnostic identifies
the question field to edit.

Save a complete prepared-corpus answer and count it later:

```bash
ling question run question.json --corpus essays.lingcorpus --save-match-set answer.lingmatches
ling --json summarize --match-set answer.lingmatches --corpus essays.lingcorpus --top 20
```

The destination must be new. It contains the resolved `question.json`, the
complete `matches.jsonl` query stream, grouping values, and a versioned
manifest that pins their digests and the prepared artifact. A canceled or
failed run discards its staged output. Save the complete published stream
with sampling, sentence exclusions, result limits, and retention disabled.

The summary verifies the saved files and the prepared artifact's recorded
identity. It counts the saved groups without rerunning the matcher or
decoding token batches, and preserves the group identities and ordering of a
live summary. The question's selection and grouping policy are fixed by the
saved run. You can choose an output format and a row limit when reading it.

Use `ling question run` for the following fields. The web interface rejects
questions that set any of them.

| Field | Meaning | Equivalent option |
|---|---|---|
| `sample` | `{"rate_per_million": 100000, "seed": 7}`, optionally `"blocks": true` | `--sample`, `--sample-seed`, `--sample-blocks` |
| `exclude_sentences` | Sentence ordinals to leave out; requires `corpus.analysis` | `--exclude-sentences` |
| `group_by` | `{"kind": "document"}`, `{"kind": "section"}`, `{"kind": "token_width"}`, `{"kind": "span", "span": KIND}`, `{"kind": "window", "tokens": N}` or `{"kind": "metadata", "key": "@document.year"}` | `summarize --by-*` |
| `contrast` | `{"versus": CLAUSE}`: compare the documents that `where` selects with those that `versus` selects; an absent clause selects every document | `ling contrast --where --versus` |

With `group_by`, the CLI runs `summarize`. For
[window grouping](#counting-per-sentence-aligned-token-window), `tokens`
sets the size of the window as in `--by-window N`. The CLI also accepts
`sentences`, the name for the same token count in older v2 files.

With `contrast`, the CLI builds a temporary count table, runs
`contrast`, and leaves `table` empty in the
run record. A contrast rejects `group_by`, `sample`, `exclude_sentences`,
`--summarize`, and TSV output. Set overlap policy in the catalog for
contrast questions. The `overlaps` field is available for matching and
summary questions.

The CLI and question interface both apply `catalog.pattern` to select a
published definition, and `corpus.document` to select one document from the
pinned `corpus.analysis`. Document selection cannot be combined with
`where`. For a question that pins `vectors_blake3`, set
`LINGREP_VECTORS_PATH` to the original word-vector file or bundle before
running the CLI. A missing or different table stops the run. Both runners
also apply the saved `overlaps` override. Pattern, document, and vector
selections are available for matching and summary questions.

Both readers accept v1 questions and reject unrecognized v2 answer fields.
The web interface preserves unfamiliar entries in `presentation` and uses
`where` when the saved form describes a different scope.

## Sampling a corpus with `--sample`

For comparisons, repeat the seed, sampling unit, and analyzed input. Use
JSONL to retain the run's sample declaration. Reported counts describe the
selected sample. Build a complete artifact before sampling prepared input.

Sentence sampling skips analysis of unselected direct input but may still
read most blocks of a prepared corpus. Use `--sample-blocks` to sample
whole stored blocks before decoding. Use the same artifact layout to
reproduce the result. The run records `token_component_blake3`. Adjacent sentences
in a block are correlated. Treat this as cluster sampling when estimating
uncertainty. The corpus inventory and scope population still describe the
whole admitted population.

## Direct roots and stdin

Supply a file or a directory as the input root. Use `-` for stdin. A
stdin run records a stream ID and digest, but cannot be reused as a prepared
corpus. Materialize the stream if you need repeat queries. Preview path
selection, aliases, and traversal with `ling corpus inventory --json ROOT`.
Use the [Markdown dialect](markdown-corpus-dialect.md) for reader admission
and [progress reporting](progress-reporting-guide.md) for terminal behavior.

Read sources and catalogs as UTF-8. For a CP932 source, convert it with
`iconv -f CP932 -t UTF-8`. Corpus readers remove one leading byte-order mark.
Canonically equivalent filenames contribute the same spelling to source
identity. Name collisions produce a diagnostic.

A resource limit can terminate a run after it has emitted records. With an
explicit sentence limit, direct Markdown `matches` can skip oversized
sentences and continue. Other direct inputs stop at the first oversized
sentence. Prepared queries that skip a sentence over the tokenized limit
also exit unsuccessfully. Check process status and the JSONL completion
record before using the output as a complete scan.

### CoNLL-U and UD treebanks

```bash
ling matches --input-format conllu \
  --pattern '[dep.head=0 & dep.rel=root].' treebank/
```

CoNLL-U uses the integer-ID word rows directly. Multiword-token range rows
and empty nodes are excluded from the linear token sequence. Enhanced
dependencies can still refer to empty nodes. CoNLL-U queries require no
analyzer or dictionary. `surface` preserves FORM, and `text` is the
corresponding folded key. Use `[feat.Person[psor] has 1]` for first-person
possessors or `[misc.lang=ja]` for a word marked `Lang=ja`. Direct input, stdin
and prepared CoNLL-U corpora resolve these fields from the stored entries.
The [CoNLL-U annotation reference](pattern-language-reference.md#conll-u-annotations)
covers repeated attributes, morphology and Japanese long units.

Analysis tools samples up to 12 sentences per prepared corpus for completion
suggestions, with a 128 KiB projection limit per sentence and at most 256
sampled keys. You can enter keys that the sample missed. The dependency explorer
uses the selected word’s annotations. Token inspection also shows the raw
FEATS and MISC entries.

Open **Annotations** beside the corpus name to count fields across all
word rows, including words outside the active search scope. Expand a field
to see how many words carry each displayed value. A repeated value counts
once per word. **Add pattern** appends a new definition to the editor.
The browser adds discovered keys to completion for the current page.

The server caches the inventory for the open artifact. Inventory counts cover
the whole corpus. The value list keeps the first 64 distinct values of up to
256 bytes per field within a shared 4 MiB budget and marks shortened lists.
A scan exceeding 4,096 field names fails without returning partial counts.

[Dependency constraints](pattern-language-reference.md#dependency-constraints)

### Soranoha bulk archives

Use the ZIP with its root `catalog.csv`. Select `soranoha` for plaintext
or `soranoha-tei` for the annotated edition.

```bash
ling matches --input-format soranoha \
  --patterns patterns/discourse/sentence-final.lx \
  --where '@document.ndc contains "913"' \
  --source-metadata @document.identifier --source-metadata @document.release \
  soranoha-Akutagawa_Ryunosuke-000879-plaintext.zip
```

Each work is a document. The reader joins the catalog by filename and
exposes its columns as document metadata. `ndc` is a list of codes with
leading zeros and the children's `K` prefix preserved. Use `contains`
for an NDC code and ordered comparisons for `source_edition_year` and
`body_character_count`. Fields such as `identifier` remain strings.
Empty fields are absent. For citations, select `identifier`,
`source_content_hash`, and `release`.

The Soranoha TEI reader preserves the principal text and sentence
boundaries of the paired plaintext edition. It reads ruby bases and the
apparatus lemma, and selects `choice` children in the order `corr`, `reg`,
`expan`, `sic`, `orig`, `abbr`. The TEI attributes are
`tei.ruby`, `tei.element`, `tei.rend`, and `tei.source`, all string sets.
For example, `[tei.ruby has ねこ]` tests a ruby reading. The annotation
must contain the whole analyzer surface token. Ruby spans preserve
whole-base readings and never force token boundaries.

Use `--input-format tei` for independent TEI P5 sources. Supply the TEI
namespace and one principal `text/body`. Grouped texts, DTDs, and
ambiguous apparatus or ruby targets are rejected. Use a TEI validator
for corpus schema validation. Prepare a Soranoha ZIP before serving it.
[Pinned test archives](testing-guide.md#soranoha-corpus-validation)

### Structured JSONL sentences

A document can carry a `text` field to frame into sentences, or a
`sentences` array of pre-segmented strings or objects. A paragraph's
`sentences` array uses the same forms.

```json
{"metadata":{"speaker":"A"},"sentences":[{"text":"猫がいる。","metadata":{"speaker":"B"}},"犬もいる。"]}
```

`@sentence.speaker = B` selects the first sentence. A document predicate
on `speaker = A` selects both. Metadata can sit beside a sentence's
`text` key or in its `metadata` object. A repeated key is invalid.

```json
{"sentences":["猫。","犬。"],"structure":{"observed_kinds":["part","section"],"divisions":[{"id":"p1","kind":"part","start":0,"end":2,"metadata":{"title":"Introduction"}},{"id":"s1","kind":"section","parent":"p1","start":0,"end":1,"metadata":{"role":"methods"}}]}}
```

Each division uses a half-open range of source sentences. A parent must precede
and contain its child in the same document. Empty, nested, and
overlapping divisions keep distinct IDs. A kind is observed if a
division declares it or `observed_kinds` names it. An observed kind
can have zero divisions. `within(section, role=methods & reviewer=A)`
requires one containing division to satisfy both predicates. Separate
`within` calls can use different divisions. `not within` preserves
unknown evidence, and nested `within` is invalid.

### Tokenize text with a supplied reading

Use `--match-reading` with direct JSONL input and Vibrato morphology.
Each record requires `text` and a nonempty `reading`. The `id` is optional.

```bash
printf '%s\n' '{"id":"title-1","text":"往来","reading":"おうらい"}' |
  ling --json tokenize --input-format jsonl --match-reading -
```

Lingrep joins the tokens' `unidic.kana` to check the reading. It treats
hiragana and katakana as equivalent, folds width variants, and ignores
whitespace. If the best path does not match, Lingrep checks the other paths
in Vibrato's lattice in order. Every token on a matching path must carry kana.

Each sentence reports `reading_status` as `matched` or `no_match`.
A miss has an empty token array and a `reading_not_found` warning.
Later records are still processed. Text and reading are limited to
1024 characters each, and exhausting the lattice-state budget reports
an error. The run record includes `ling_version` and the dictionary digest.

For a catalog of titles, use a script to extract furigana and write JSONL
with a unique `id` for each title. Join the results on `input_id`. Use
`reading_status` to send matches to romanization and misses to review.

To supply entries for readings absent from your system dictionary, pass
`--user-lexicon entries.csv`. Each row uses Vibrato's UniDic layout
(`surface,left_id,right_id,cost`, followed by the UniDic feature columns).
Supply the entries for the intended token boundaries and valid UniDic parts
of speech. The CSV replaces any user entries bundled into the dictionary.
The run records the supplemental CSV digest as `user_lexicon_blake3`.

### Hugging Face datasets

Use the [dataset adapter](../scripts/huggingface_dataset.py) to stream
an input or save it for reuse. Inspect nested fields with the adapter's
`--inspect` option. Pin a dataset revision for reproducible materialized
input. The CoNLL-U projection requires the canonical UD parallel columns.

```bash
scripts/huggingface_dataset.py \
  universal-dependencies/universal_dependencies \
  --config ja_gsd --split train --revision 2.18 --output-format conllu |
  ling matches --input-format conllu --patterns catalog.lx -
```

## Choose an analyzer

Use the corpus's recorded analyzer settings when interpreting `text`,
`surface`, dependencies, and span annotations. `surface` is the exact
source text. `text` is the folded match key. A different analyzer,
dictionary, or segmentation selects a different prepared artifact.
[Tokenizer attributes](pattern-language-reference.md#token-tests)

### Use Vibrato with UniDic

Run `ling dictionary list` to see the available editions and their licenses.
Install the default CWJ edition with `ling dictionary install`. To compare
the same text across editions, install each one and select it by name.

```bash
ling dictionary install novel
ling matches --dictionary cwj --pattern '[lemma=引き返す].' book.txt
ling matches --dictionary novel --pattern '[lemma=引き返す].' book.txt
```

An explicit edition overrides `LINGREP_DICTIONARY_PATH`. Use `--dict-path`
for a custom file. Prepared corpora already contain analyzed tokens.

[Dictionary editions and lookup order](../DICTIONARIES.md)

### Use native Sudachi

```bash
ling tokenize --analyzer sudachi --sudachi-dict system_core.dic corpus.txt
```

Use a dictionary in the `SudachiBinaryDic` container. The earlier
version-header container is rejected. Mode A supplies `sudachi.b`
and `sudachi.c` spans, and mode B supplies `sudachi.c` spans.
See `ling tokenize --help-all` for split modes and resources.

### Inspect or search a UniDic dictionary

Use `ling dictionary list` to see packaged editions and local install
status. `ling dictionary inspect` reports the selected file and its
digest. `ling dictionary search WORD` shows the stored morphological
entries for a surface. Use `--field lemma` to find its inflected forms.
See the [dictionary guide](../DICTIONARIES.md#inspect-and-search) for
reading search, name selection, and JSONL output.

### Use an external protocol adapter

Prepare a bundle, verify the catalog with it, then build the corpus once.
The prepared artifact can be queried independently of the Python bundle.

```bash
ling analyzer prepare ginza --output ./analyzers/ginza
CFG="$PWD/analyzers/ginza/analyzer.toml"
ling check --verify-examples --analyzer-config "$CFG" --patterns catalog.lx
ling corpus build --analyzer-config "$CFG" --output corpus.lingcorpus source.txt
ling matches --corpus corpus.lingcorpus --patterns catalog.lx
```

List the available Stanza languages, then look up the packages and defaults
for the target language. The command reads the Stanza resource catalog pinned for this lingrep release.
Model weights are downloaded during preparation. Use
`--resources FILE` to read a local copy of that catalog.
`ling analyzer packages ginza` shows the fixed GiNZA model.
For Stanza, include POS and lemma together for morphology and include
`mwt` when the selected tokenizer requires it.

```bash
ling analyzer packages stanza
ling analyzer packages stanza --language fr
ling analyzer prepare stanza --output ./analyzers/stanza-fr \
  --language fr --package tokenize=gsd_nocharlm --package mwt=gsd \
  --package pos=gsd_nocharlm --package lemma=gsd_nocharlm \
  --probe-text 'Je mange du pain.'
```

Keep the bundle at its original path. Run preparation with a new output
directory to change its packages, model, or release. Use
`--segmentation analyzer` to retain analyzer sentence boundaries. A build
stops when the analyzer returns more sentences for one batch than
`--batch-sentences` allows. Raise `--batch-sentences` if that happens.
`--adapter-workers` can speed up supported CPU builds. Each worker
loads a model, so choose a count that fits available memory.

#### Python environments and accelerators

`ling analyzer prepare` is the release-based setup for GiNZA and Stanza.
It uses uv to provision a pinned Python and install hash-locked wheels into
the output directory. Run the same command again to verify the existing bundle.
To use an existing CPython 3.14 with `venv` and `pip`, pass its executable to
`--python`. That mode installs the same CPU wheel set and keeps the supplied
base Python as a runtime dependency.

```bash
ling analyzer prepare ginza --output ./analyzers/ginza-pip \
  --python "$(command -v python3.14)"
```

For a source checkout, use `uv run --locked` to synchronize the adapter
environment from its project lock and run setup in one command. Set
`UV_PROJECT_ENVIRONMENT` to an absolute path so the generated analyzer
configuration can keep using that interpreter. Use a separate environment
and bundle for each backend.

```bash
UV_PROJECT_ENVIRONMENT="$PWD/analyzers/stanza-fr/runtime" \
  uv run --project python/stanza-adapter --locked --no-dev --python 3.14 \
  --extra cpu lingrep-stanza-setup --output ./analyzers/stanza-fr/bundle \
  --backend cpu --language fr --package tokenize=gsd_nocharlm --package mwt=gsd \
  --probe-text 'Je mange du pain.'
ling tokenize --profile text --analyzer-config ./analyzers/stanza-fr/bundle/analyzer.toml source.txt
```

For GiNZA, use `python/spacy-adapter` with `--extra spacy --extra ginza`
and run `lingrep-spacy-setup --model ja_ginza` with the same output and
probe-text options. Use `--backend cpu` to select CPU explicitly. For
compatible GPU hosts, select `--extra cuda` with `--backend cuda` or
`--extra rocm` with `--backend rocm`. The lockfiles select the matching wheel
sources. The host supplies the driver and a supported GPU. Stanza's ROCm
extra targets Linux x86-64. The spaCy adapter also supports `mps` on
supported Apple Silicon hosts with the `cpu` extra for Torch.
An isolated uv run is suitable for a one-off command such as setup help.
A prepared bundle requires its environment to persist across invocations.

A handmade configuration for a sealed spaCy bundle uses the following
fields. Paths in the configuration resolve relative to the TOML file. Choose a
configuration and executable you control.

```toml
version = 1
kind = "spacy"
python = "/path/to/environment/bin/python"
entrypoint = "/path/to/spacy-adapter/bin/lingrep-spacy-adapter"
model = "/path/to/sealed/model"
backend = "cpu"
```

For Stanza, set `kind = "stanza"` and select a sealed Stanza resource
directory. The standalone setup tools support custom model and backend
selection. Use their help for the options. For a custom protocol adapter,
use `kind = "protocol"`, an `entrypoint`, `language`, and a `schema` array
of `{ key, kind }` entries. Put literal argument strings in `arguments`
and declare additional files in `implementation` and `resources`. The
adapter implements `lingrep.external-morphology/v1`. Sentence responses may
include an optional `spans` array with the same coordinates as the
`lingrep_spans` CoNLL-U comment. If the adapter emits `text`,
`ling` derives `surface` from the source. Leave `surface` out of the
adapter's schema.

### Use CaboCha, KyTea, or KNP

Run the optional adapter helper from a Lingrep source checkout with Python
3.10 or newer. Live CaboCha, KyTea and KNP adapters use the Python standard
library, so you can use the system interpreter directly. Put the analyzer
executable on PATH or pass `--binary`. Vibrato, Sudachi, and CoNLL-U require
no Python.
The commands write an analyzer configuration that records the installed
executables and resources. Keep the checkout and the specified resources
available when analyzing raw text.

```bash
adapter=python/japanese-adapters/adapter.py

python3 "$adapter" setup cabocha --output cabocha.toml \
  --dictionary /path/to/mecab-unidic \
  --parser-model /path/to/dep.unidic.model \
  --chunker-model /path/to/chunk.unidic.model

python3 "$adapter" setup kytea --output kytea.toml \
  --model /path/to/kytea.model --pos-reading

python3 "$adapter" setup knp --output knp.toml \
  --model /path/to/jumandic.jppmdl --knprc /path/to/knprc \
  --resource /path/to/knp/dict

ling matches --analyzer-config cabocha.toml \
  --pattern 'word := [lemma=猫].' source.txt
ling corpus build --analyzer-config cabocha.toml --output parsed.lingcorpus source.txt
```

CaboCha requires a UTF-8 MeCab UniDic directory and the corresponding
UniDic parser and chunker models. Install the models and dictionary under
their distribution terms. It supplies `lemma`, native `xpos`,
`unidic.*` fields, and native `bunsetsu` span dependencies.
For KyTea, use `--pos-reading` with a UTF-8 model whose first two tag layers
are POS and pronunciation. The adapter publishes `xpos` and `kytea.pron`.
Omit the option for segmentation. KNP runs Juman++ and KNP `-tab` on input
sentences. List all dictionaries and other files selected by the KNP config
with repeatable `--resource` options. It supplies `lemma`, native `xpos`,
selected `juman.*` fields, `bunsetsu`, and `knp.base_phrase` spans.
[Query phrase boundaries and dependencies](pattern-language-reference.md#sentence-spans).

Convert saved UTF-8 KNP tabular output with Python alone. For a rhoknp
sentence or document, save the result of `to_knp()` as the input file.

```bash
python3 "$adapter" import-knp parsed.knp > parsed.conllu
ling corpus build --output parsed.lingcorpus parsed.conllu
```

The conversion reconstructs sentence text from the morpheme forms and
carries KNP sentence IDs as `sent_id`. Native POS and lemma go in XPOS
and LEMMA. Query the selected reading with `[juman.reading=ねこ]` or
`[juman.posid=6 & knp.feature has 漢字]`. Juman category IDs are available
as `juman.posid`, `juman.subposid`, `juman.ctypeid`, and `juman.cformid`.
`juman.semantics` carries the source field, including `NIL` when supplied.
`juman.semantic` contains individual entries. `conllu.misc` also retains
the escaped source entries and raw KNP alternate tags. Rebuild prepared
corpora built under an earlier CoNLL-U schema to query the typed Juman and
KNP fields. Use
[`where alternate(...)`](pattern-language-reference.md#alternate-morpheme-readings)
to query decoded alternatives. The `# lingrep_spans` sentence
comment carries the complete span table as JSON. Intervals and heads use
zero-based matcher-word positions, interval ends are exclusive, and
governors index another span of the same kind in that table. Use `.inside`
in a span query when the input has a phrase edge and omits its head marker.

### Import named entities and clauses from KWJA or KNP

Use `--semantic-spans` to read named entities and clauses with rhoknp and
emit them in the same CoNLL-U stream. Lingrep queries the `ner` and
`knp.clause` layers in direct or prepared corpora. A clause's token
head comes from its head base phrase when that phrase has a marked
morpheme head. Clause governor links follow the base-phrase dependencies.

```bash
uv run --no-project --with rhoknp==1.8.2 python "$adapter" \
  import-knp parsed.knp --semantic-spans > parsed.conllu

ling --json matches --pattern 'within_span: {kind: "ner", label: "PERSON", position: "whole"}
person := []+.' parsed.conllu
```

Use `--semantic-relations` to include those spans and preserve PAS,
bridging, explicit coreference, resolved entity memberships, and discourse
in the same CoNLL-U file. PAS also preserves the predicate's case-frame ID
and unfilled case slots when present; KWJA output has neither.
This mode uses rhoknp. All three import modes group consecutive sentences
by the document ID in the KNP S-ID. For example, `S-ID:doc-1-0` starts
`# newdoc id = doc-1`. A sentence without an ID stays in the current document.
Relation import accepts documents up to 64 MiB. Supplied sentence
IDs must be unique. Lingrep assigns IDs to sentences without IDs.
The corpus builder resolves the inline annotations within each document
and stores the links inside the prepared corpus.

```bash
uv run --no-project --with rhoknp==1.8.2 python "$adapter" \
  import-knp parsed.knp --semantic-relations > parsed.conllu
ling corpus build --output parsed.lingcorpus parsed.conllu
ling --json matches --corpus parsed.lingcorpus --pattern '
  object := predicate:[lemma=読む]
    where relation(pas, $predicate.head -["ヲ" as $case]-> argument:[]).'
```

The same pattern accepts `parsed.conllu` as filesystem input in place of
`--corpus parsed.lingcorpus`. Prepare the corpus once when running repeated
queries. Use [document relation constraints](pattern-language-reference.md#document-relations)
for directed links, [shared entity constraints](pattern-language-reference.md#shared-entities)
for resolved mention peers, and ordinary span patterns for NER and clauses.

For a non-uv import, create a venv, install the same rhoknp version and
invoke the helper with that interpreter.

```bash
python3 -m venv ./analyzers/rhoknp
./analyzers/rhoknp/bin/python -m pip install rhoknp==1.8.2
./analyzers/rhoknp/bin/python "$adapter" \
  import-knp parsed.knp --semantic-relations > parsed.conllu
```

`ling tokenize --output-format conllu` retains inline span and relation
annotations from files and prepared corpora. With `--limit N`, it retains
links between exported sentences and records each excluded target's
original sentence ID and span ID. An excluded target supplies no witness
after reimport.

### Recover offsets into the original KWJA document

Pass `--original-text` the UTF-8 text of the single document used to produce
the KNP file. The importer compares both texts after Unicode compatibility
normalization and removes whitespace for alignment. It stores the original
word ranges in CoNLL-U MISC as `LingrepOriginalSpan=START:END`.

```bash
python "$adapter" import-knp parsed.knp --original-text original.txt > aligned.conllu
ling --json matches --evidence --pattern 'window := [text=窓].' aligned.conllu
```

The match's `char_span` addresses the analyzed sentence.
`evidence.original_char_span` is a half-open range of Unicode code points
from the start of the original document and is available for prepared
corpora. If KWJA normalizes `ｶﾞﾗｽの窓` to `ガラスの窓`, a match on `窓`
has analyzed range `4..5` and original range `5..6`.

Lingrep includes the original range only when every matched word has a
source range. Words introduced entirely by correction and words with
ambiguous alignments have no source range. Imports with original text
support up to 65,536 code points and 64 edits after normalization.
The option also works with `--semantic-spans` and `--semantic-relations`.

### Use GiNZA bunsetsu spans

GiNZA's bunsetu recognizer supplies `spacy.ginza.bunsetu` on tokens and
`bunsetsu` spans. CoNLL-U can supply these intervals through
`BunsetuBILabel` in MISC. Complete `LUWBILabel` annotations supply `luw`
spans. See the [span reference](pattern-language-reference.md#sentence-spans).

```pattern
fragment BUNSETU := [spacy.ginza.bunsetu=B] [spacy.ginza.bunsetu=I]* !followed_by([spacy.ginza.bunsetu=I]).
pattern bunsetu := @BUNSETU.
pattern ga_bunsetu := [spacy.ginza.bunsetu=B] [spacy.ginza.bunsetu=I]* [text=が & spacy.ginza.bunsetu=I] !followed_by([spacy.ginza.bunsetu=I]).
pattern verb_bunsetu := head:[spacy.ginza.bunsetu=B & upos=VERB] [spacy.ginza.bunsetu=I]* !followed_by([spacy.ginza.bunsetu=I]).
```

In `猫が庭で寝ている。`, which GiNZA divides into `猫が`, `庭で` and `寝ている。`,
`bunsetu` matches all three, `ga_bunsetu` matches `猫が`, and `verb_bunsetu`
matches `寝ている。` with `head` on `寝`.

[Configure a live analyzer for the browser debugger](deployment-guide.md#configure-live-analysis-for-the-sample-debugger).

### Import NPCMJ treebank trees

Use Python to convert bracketed `.psd` files from the
[NINJAL Parsed Corpus of Modern Japanese](https://repository.ninjal.ac.jp/records/2000284)
(CC BY 4.0) to CoNLL-U. Each filename without its extension becomes a document ID.
Run the commands from the repository root.

```bash
adapter=python/japanese-adapters/adapter.py
unzip -d npcmj NPCMJ-bracketed-tree-kana-version.zip -x /
python3 "$adapter" import-npcmj npcmj/*.psd > npcmj.conllu
ling corpus build --output npcmj.lingcorpus npcmj.conllu
```

Each overt leaf becomes a token with its tag in `xpos`. The importer skips
`COMMENT` nodes and leaves beginning with `*` (empty categories, `*ICH*`
traces and words added by annotators). It preserves the full ID as `sent_id`.
NPCMJ supplies neither lemmas nor `upos`.

Each phrase containing a token becomes an `npcmj.phrase` span. Its label
omits the `-N` index and the sort information after `;`. The span stores the
sort information in `memo`. An arrow points from parent to child and
represents immediate dominance.

The importer follows KNP’s `<文節主辞>` convention for content-word heads.
It selects 食べ in 食べていた, 学生 in 学生だ and 彼 in 彼が.

1. Choose the rightmost eligible child word directly under the phrase.
   Exclude particles (`P`), auxiliaries
   (`AX`, `AXD`, `MD`, `NEG`, `PASS`, `PASS2`), subsidiary and light verbs
   (`VB2`, `VB0`), formal nouns (`FN`, such as の, わけ and はず), conjunctions
   (`CONJ`), punctuation and symbols.
2. If no word qualifies, use the head of the rightmost child phrase that
   has a head and no function tag other than `PRD`.
3. Otherwise, the span has no head. Use `.inside` or `.whole` to match it.
   A `.head` test cannot match a headless span.

Use `feature` to query the following annotations.

| Feature | Value |
|---|---|
| `category=` | The first label segment, or the first two for `IP` and `CP`: `IP-ADV`, `CP-THT`, `NP` |
| `function=` | Each remaining label segment: `SBJ`, `OB1`, `SCON` |
| `covert=` | Each child leaf beginning with `*`, written as label and leaf without sort information or index: `NP-SBJ *pro*`, `PP-LOC *ICH*`, `P-ROLE *に*` |
| `ich=` | On a phrase with index `-N`, the label of the node holding `*ICH*-N` |

The importer prints a warning for an index without its `*ICH*` partner and
for a bare tag without a leaf.

```pattern
within_span: {kind: "npcmj.phrase", label: "PP-SBJ", position: "whole"}
subject_pp := []+.

subject := (?<s> []+) where span(npcmj.phrase, $s.whole[feature="function=SBJ"]).

pro_drop_verb := v:[xpos=VB]
  where span(npcmj.phrase, $v.inside@"IP-MAT"[feature="covert=NP-SBJ *pro*"]).

rel_head_noun := v:[] []* n:[]
  where span(npcmj.phrase, $n.head[feature="category=NP"] -> $v.head@"IP-REL").
```

To find subject heads preceding object heads within one matrix clause,
require both phrases to share a parent. Swap the two captures in the body
for the reverse order. If an older import lacks phrase heads, reimport the
trees and rebuild the corpus before using `.head`.

```pattern
subject_before_object := s:[] []* o:[]
  where span(npcmj.phrase, $s.head[feature="function=SBJ"] <- @"IP-MAT" -> $o.head@"PP-OB1").
```

See the [NPCMJ catalog](../patterns/phrase-structure/npcmj-constructions.lx) for more queries.

## Prepared V1 corpora

Prepare once and reuse the stored analysis with any compatible catalog.

```bash
ling corpus build --output corpus.lingcorpus corpus/
ling corpus inspect --verify corpus.lingcorpus
ling matches --corpus corpus.lingcorpus --patterns catalog.lx
```

Use direct input for a one-off run. Use `--cache` to prepare or reuse an
artifact from a run over a filesystem source. Cache reuse checks the
source identity. An explicit `--corpus` run reads the artifact without
rescanning the source or loading a dictionary. Its stored reader and
analyzer settings apply, so pass different settings when rebuilding.

Plain text, JSONL `text`, Soranoha, and TEI use ja-segmenter on each line.
Existing artifacts retain the sentence boundaries recorded when they were built
until you rebuild them.

Without `--output`, the build derives the canonical name from the input
and settings and publishes beside the root. Its parent must be writable.
An explicit destination skips the initial naming pass and must be absent.
On a filesystem without a no-replace rename, use a destination under your
control, as with [diagram export](#pattern-diagrams).

A reused artifact must open successfully. Reuse checks structure, while
`corpus inspect --verify` hashes the stored components. A conflicting
identity at the canonical path fails the build. To choose among sibling
artifacts, use [realization discovery](#discovering-realizations).

### Name a corpus

`ling corpus build --name NAME` records the source and its build options
under a name, and a query then names the corpus instead of a path.

```bash
ling corpus build --name essays --md-recover-conversion-artifacts essays/
ling corpus list
ling corpus inspect essays --metadata --annotations
ling matches --corpus essays --patterns catalog.lx
```

`ling corpus list` shows the last recorded artifact and analysis for each
name, with any problem opening the artifact. Inspection opens the recorded
artifact without reading the source. An existing path takes precedence
over a name for `corpus inspect`.

Use `--metadata` to find fields available for `--where`. A prepared query
reports `scope_field_unavailable` for missing scope fields. Use
`--annotations` to list token attributes, span kinds, relation edges
and observed sentences by layer, and resolved entity memberships. A layer
can be observed with zero edges. If the inventory spans multiple pages,
pass the last displayed kind to `--after-span-kind`.

Commands that prepare a corpus use the recorded reader and analyzer
options, such as `--analyzer sudachi` or `--normalization nfc`. They reuse
an artifact for the current source and settings or build it if needed.

The spelling of a `--corpus` value determines whether `ling` treats it as a
name or a path. A value made only of
letters and digits of any script, `_` and `-`, beginning with a letter or
digit, is a name, whatever exists on disk, so `青空文庫` is a name; write an
artifact directory of that spelling as `./NAME`. Any value containing `/`
or `.` is a path. A name has at most 64 characters, and a longer value of
that spelling is an error.

Each name has one append-only file, `NAME.jsonl`, in
`$LINGREP_CORPUS_HOME`, or `lingrep/corpora` under `$XDG_DATA_HOME` or
`~/.local/share`; a relative value of either variable is ignored. Every
line records the active build options, the analysis identity that they
produced, and the artifact holding it. The name stands for its last line.
`--corpus NAME@ANALYSIS`, with a prefix of an analysis identity, reads the
artifact that an earlier line recorded without reading the source, and fails if
that artifact is gone. `ling doctor --corpus NAME` checks the latest
recorded artifact without rebuilding.

Name lookups skip an incomplete final line, and the next append replaces it.
An invalid complete line blocks use of the name. The error identifies
the line to repair or remove.

On a machine without the source, register a prepared copy with
`ling corpus name NAME ARTIFACT`. If a registered source is
unavailable, commands use its last recorded artifact. When that artifact
fails to open, the diagnostic gives the command to rebuild at the source.

`ling serve --corpus essays`, or `--corpus KEY=essays` to choose the key in
links, serves the artifact that the name last resolved to. The service reads the
record and does not rebuild: after the source changes, run a `ling` command
on the name, or `ling corpus build --name`, and restart the service.
`KEY=essays@0586af49` serves one recorded analysis. A relative path without
`/` or `.` is read as a name, so write `./essays` for such a path. A bare
`NAME` is also the key, which must match `[A-Za-z0-9_-]{1,64}`, so a name
such as `青空文庫` is served as `--corpus aozora=青空文庫`.

`ling corpus prune --name essays` selects the current artifact using the
recorded build options. Pruning keeps the latest artifact recorded for
each name and reports those artifacts as `named`.

### Browse corpus revisions

```bash
ling corpus history essays
ling --json corpus history essays --compare OLD_ANALYSIS NEW_ANALYSIS
```

History lists registrations in append order with Unix timestamps in seconds,
artifact paths, availability, and a full `NAME@ANALYSIS` selector. When the
same analysis was registered more than once, its selector uses the last
registration. Open an available artifact to read its source identity, analyzer
settings, dictionary digest, token schema, and annotation coverage. `--compare`
retains the recorded path and identity for a missing artifact and marks its
comparison fields unavailable. Span kinds use the same 256-kind page as
`corpus inspect --annotations`. An equal page with unlisted spans is marked
partial. JSONL uses `lingrep.corpus-history/v1`.

### Browse values of one metadata field

```bash
ling corpus inspect essays --field @document.genre
ling --json corpus inspect essays --field @sentence.speaker
```

The report gives the exact missing count and up to 50 typed values, ordered by
descending frequency, then by JSON type and value. An example ordinal
identifies the first document or sentence with each value. A scalar list
contributes each distinct member once per unit. Nulls and opaque values are
reported as stored. An empty list is present and contributes no members.

Copy a displayed `--where` argument to use the value in a query. Scalar
filters use `=` and member filters use `contains`. The scope language
compares scalar text, so a JSON string `"3"` and number `3` under the same
field and shape cannot have separate filters. Values without an exact
scope spelling have no clause. JSONL uses `lingrep.metadata-values/v1` and
reports omitted rows with `truncated`.

### Add standoff token labels

Pass `--token-labels ATTRIBUTE=FILE` to `ling corpus build` to store
labels as a namespaced string-set attribute. For example, use
`--token-labels sense.number=labels.tsv` and match
`[sense.number has 1\u002e1000]`.

The headerless UTF-8 TSV has four columns.

| Column | Meaning |
|---|---|
| Document ordinal | Zero-based corpus document position |
| Start | Inclusive Unicode code-point offset |
| End | Exclusive Unicode code-point offset |
| Label | A nonempty literal value |

Sort by document ordinal and then start offset. Use input segmentation.
For each document, concatenate its admitted sentences after normalization,
with no separators. Count offsets in that text. A row labels a token
only when their spans coincide. Several rows can label the same token. A partial row overlaps
a token without matching its boundaries. Use the build's matched, partial,
and unmatched counts to check the import. The label file contributes to
the artifact's analysis identity.

### Discovering realizations

Use `ling corpus variants ROOT` to list sibling realizations, or pass
the path to an artifact to compare its identity with its siblings. The
differences identify source, reader, admission, analyzer, token schema,
or trust. Two reader policies can give different realizations for the
same source and analyzer.

`corpus variants --prune` removes safe-to-delete canonical artifacts of
an earlier unsupported format for that source. Use `corpus prune` for
superseded artifacts. Preview the eligible paths first and preserve any
artifact still in use.

### Disk use of prepared artifacts

`ling corpus disk DIR` reports apparent size by summing file lengths at
each listed path. Use `--source ROOT` to restrict the report to one
source. Supply the build's settings or `--current` to classify which
realization a build would reuse. Classification reads the source.

A count table's binding is relative to the scanned directory. An
`absent` binding can refer to an artifact stored elsewhere.
[Interrupted build recovery](deployment-guide.md#interrupted-corpus-builds)

### Pruning superseded artifacts

Preview with `ling corpus prune --source ROOT` using the build's
analyzer and reader options. Stop processes using selected artifacts
or add those artifacts to `--keep` before adding `--execute`. The
preview does not detect which processes are using those artifacts.

The command retains the current or explicitly kept realization. Supply
`--keep` if eligible paths exist and no current realization is available.
By default, reader-only variants and other source revisions remain. Inspect
the plan before using `--include-all-superseded`. Other trust classes,
unrecognized or damaged artifacts, and directories with unexpected
contents remain protected. If a table must be kept, its binding stays.

Deletion removes tables before their bound artifacts. If deletion fails,
completed removals stand. Fix the reported cause and rerun `--execute`
to finish an interrupted prune. Use
`ling contracts lingrep.prune/v1 --json` to read a machine plan or receipt.

### Reading sidecars for Markdown corpora

Use the same Markdown source tree and reader settings that built the
artifact. The renderer checks source identity and stored sentence text
before publishing. The served artifact and sidecar are sufficient to open
a document without its source tree.
[Render and serve a sidecar](deployment-guide.md#rendered-documents)

## Export an analyzed corpus as CoNLL-U

```bash
ling tokenize --output-format conllu --corpus corpus.lingcorpus > export.conllu
```

FORM uses exact surfaces. Morphology-only analyses emit `_` for HEAD
and DEPREL. Pretokenized FEATS, MISC, and dependencies are preserved,
including enhanced empty nodes. Multiword-token range rows and unrelated
comments are omitted. Analyzed bunsetsu and long-unit spans are exported
as `BunsetuBILabel` and `LUWBILabel`.

For a nonempty export, the last sentence carries
`# lingrep_export = complete N` or `# lingrep_export = prefix N` after
an explicit limit. Check its word and empty-node row count and its final
blank line to detect interruption during publication. For an empty
export, check the process exit status.
`ling contracts lingrep.conllu/v1` describes the stream.

## Attribute coverage: `ling coverage`

Use `ling coverage --json --patterns catalog.lx ROOT` to inspect coverage
and absence-sensitive exclusions together. An unspecified value such as
UniDic's `*` is supplied by the analyzer. An absent value is unset.
An exclusion marked `exposed` can encounter a missing value. The
measurement alone cannot establish that an absent value changed a match.
For each lexicon, the JSONL output also includes a `projection` record
for each attribute in its `by` list, with counts of missing and empty values.

## Machine output

Use `ling describe COMMAND` to find a command's contracts. Request a
specific contract with `ling contracts CONTRACT --json` for its schema,
ordering, coverage, and exit semantics.
[TSV reference](lingrep-tsv-contracts.md)

Use `ling doctor` for a bounded check of selected resources. A
`doctor --corpus` probe checks whether the artifact opens. Use
`corpus inspect --verify` for content verification. For an analyzer
comparison, give `doctor` the bundle, artifact, and the profile,
normalization, and segmentation used for the build.

## Serving several corpora from `lingrep-web`

`ling serve` and `lingrep-web` use the same server options. For
`--corpus NAME=PATH` and preparation behavior, see
[multiple corpora](deployment-guide.md#multiple-corpora).

### Compare patterns across sections or document fields

In **Analysis tools**, run a search and open **Distributions**. Under **Compare
by**, choose Section or a document field such as author or NDC. Use **Rows and
columns** to select values. The table and plots use up to 12 selected values,
largest first by admitted sentence count. Documents without a value drop out.
A work with two NDC codes contributes to both columns.

Each cell counts sentences that match a pattern. A group’s count is the sum
of its patterns’ counts. A sentence that matches two patterns in the same
group counts twice.

In **Clusters & correspondence**, nearby circles represent rows with similar
distributions across columns. Nearby squares represent columns with similar
distributions across rows. Each axis shows the percentage of the total
variation (inertia) it explains. Overlapping columns and patterns can share
sentences, so use the map to explore differences.

Select **Full screen** to enlarge the map. Hover, tap or focus a point to see
its name and coordinates. Use the arrow keys to move between points. The map
labels up to 12 points of each kind, ordered from those farthest from the
origin.

The two trees use the displayed counts in different ways.

- **Patterns or groups** — Divide each count by the number of sentences in
  its column. Scale the rates in each row to sum to 1. Equal rates across
  columns give a uniform profile, even when column sizes differ.
- **Columns** — Divide each count by its row total across the displayed
  columns. Scale the shares in each column to sum to 1. A column with the
  same share of every nonempty row has a uniform profile.

**Average linkage** (UPGMA) uses the mean distance between members of two
clusters. Choose Jensen–Shannon distance or cosine distance (1 − cosine
similarity). Both range from 0 for identical profiles to 1 for no overlap.

Choose **HDBSCAN** to explore density. Minimum cluster size counts profiles.
Minimum samples includes the profile itself. Neither setting changes the map.

In both **Clusters & correspondence** and **Stylometry**, **EOM** (excess of
mass) selects stable groups. **Leaf** selects the finest surviving groups.
Check marks identify selected clusters in the condensed tree. Each branch
shows its initial membership and the mutual reachability distance at which
it splits or ends. Select a branch to inspect its members and mean profile.
Persistence (Δd) is the distance span from birth to end, in the chosen
metric. It measures a different property from recovery under resampling.

Switch to **Single linkage** to see individual profiles. Move **Cut distance**
to group profiles connected at or below that distance. The arrow keys step
between merge distances. Groups below the minimum size count as noise.
Cut groups have their own numbering and leave the automatic clusters and
stability scores unchanged.

### Compare works with Stylometry

Run a search with **Count documents reached** enabled. Open **Stylometry**,
choose features and select **Analyze works**. Each work is one document
within the search scope. The analysis accepts up to 1,024 patterns and 256
distinct pattern–measure pairs.

**Dispersion** covers every work with admitted tokens, including those with
no hits. For each pattern, [Gries’s DP](https://www.stgries.info/research/2016_STG_QCLWR2.pdf#page=191)
is half the sum of absolute differences between each work’s share of hits
and its share of tokens. A DP of zero means hits follow work lengths exactly.
Read it alongside the hit count and number of works reached. A single rare
hit can give a high DP.

**Cosine Delta** and **HDBSCAN** use a uniform sample without replacement of
up to 128 works with hits. Include works without hits to sample the entire
scope. Many identical zero profiles can form a cluster of their own. Keep the
seed and search unchanged to repeat the sample. Expand a work to see its
token count and feature values.

- **Hits per 1,000 tokens** uses all published occurrences of each pattern.
- **LX measures** averages each named measurement over occurrences with an
  observed value in a work. For example, the word profile in
  [occurrence measures](../examples/occurrence-measures.lx) gives each sentence
  equal weight when averaging dependency depth. The summary gives each
  observed work equal weight. Missing values stay missing.
- **Rates and measures** combines both sets. Distance calculations use only
  works with observations for every included measure.

[Cosine Delta](https://doi.org/10.1093/llc/fqx023) standardizes each feature
across complete works, then subtracts the cosine similarity from one.
Distances range from 0 to 2. The calculation requires at least two varying
features and no all-zero standardized profiles. Each row shows one nearest
work, with ties broken by document order.

**Stability** measures how well clusters survive changes to the sample.
Each of 30 trials keeps 80% of the works or 80% of the varying features
(rounded down, with at least two features). Each trial repeats standardization
and clustering. For each original cluster restricted to retained works,
the score is the largest [Jaccard similarity](https://search.r-project.org/CRAN/refmans/fpc/html/clusterboot.html)
with any new cluster. An all-noise fit scores zero. Parentheses show how
many trials contributed to the mean. Invalid fits and trials with no surviving
members are skipped. Stability alone cannot distinguish style from topic,
genre or shared preprocessing.

### Frequency view from count tables

[Install count tables and metadata labels](deployment-guide.md#frequencies-view).

### Rendered documents from reading sidecars

[Install reading sidecars](deployment-guide.md#rendered-documents).
