# Use lingrep from Python

Install `lingrep` to tokenize Japanese with Vibrato and run lingrep patterns
from Python.

```bash
python -m pip install lingrep
```

In a uv project, use `uv add lingrep`.

## Use the UniDic dictionary

On first use, Python and the tokenizer command download and verify UniDic
CWJ if it is missing. The dictionary takes about 1.3 GB on disk and works
offline once installed. Python also uses a dictionary installed with
`ling dictionary install`. To use another dictionary, pass `dict_path=` in
Python, pass `--dict-path` to `tokenize`, or set `LINGREP_DICTIONARY_PATH`.

## Tokenize from the shell

Pass a sentence as an argument or pipe one sentence per line.

```bash
uvx lingrep tokenize '猫が眠る。'
printf '猫が眠る。\n犬が走る。\n' | uvx lingrep tokenize --workers 4
```

Each output line is a JSON array of token surfaces. The first command prints
`["猫", "が", "眠る", "。"]`.

To try the tokenizer from a checkout, run
`uvx --from ./python/lingrep lingrep tokenize '猫が眠る。'` in the
development shell from the repository root.

## Tokenize and analyze sentences in Python

Each input to `Tokenizer.pipe` is one sentence of at most 1 MiB of UTF-8.
The iterator yields results in input order.

```python
from lingrep import Tokenizer

tokenizer = Tokenizer(workers=4)
print(tokenizer.tokenize("猫が眠る。"))
for surfaces in tokenizer.pipe(["猫が眠る。", "犬が走る。"]):
    print(surfaces)
```

`tokenize` and `pipe` return surfaces. `analyze(text)` returns a `Sentence`
with source offsets and every attribute in `tokenizer.schema`. Pass
`attributes=` to keep fewer. Iterate over the sentence's tokens to read
attributes such as `token.lemma` and `token["unidic.cform"]`, or read a whole
column with `sentence.column("lemma")`.

## Read tokens from a prepared corpus

Install `lingrep[arrow]`, then pass a directory created by `ling corpus build`
to `prepared_token_batches`. The iterator uses the stored analysis and
yields one Arrow row per token in corpus order.

```python
from lingrep import prepared_token_batches

for batch in prepared_token_batches("corpus.lingcorpus", attributes=["lemma", "upos"]):
    # Process each batch before requesting the next.
    ...
```

Each row has zero-based document and sentence ordinals, a sentence-local
token index, and half-open character offsets when available. The column
names for the two sentence coordinates are `corpus_sentence_ordinal` and
`document_sentence_ordinal`. Pass `sentence_flags=["review"]` to repeat a
stored boolean sentence field as `@sentence.review`. Missing values become
null. The iterator can only read sentences present in the artifact.

Pass `exclude_sentences="exclude.json"` to use the same file as
`ling summarize --exclude-sentences`. By default, the iterator skips the
listed sentences and preserves the original ordinals. Set
`exclusion_mode="flag"` to keep all rows and add a boolean
`sentence_excluded` column.
[Sentence exclusion files](cli-usage-guide.md#skip-specific-prepared-sentences)

The default attributes, `surface` and `lemma`, carry corpus text. Pass
`attributes=[]` for positions and any requested sentence flags only. The caller
applies the corpus's text-use policy before writing or sharing results.

## Match patterns in Python

```python
from lingrep import Query, Tokenizer

tokenizer = Tokenizer(workers=4)
subject = Query("subject := noun:[upos=NOUN] [surface=が].").compile()
verb = Query("[upos=VERB].").compile()
for sentence in tokenizer.analyze_pipe(["猫が眠る。", "犬が走る。"]):
    print([(token.surface, token.lemma, token["unidic.cform"]) for token in sentence])
    for hit in subject.find_matches(sentence):
        noun = hit["captures"][0]["char_span"]
        print(sentence.text[noun["start"]:noun["end"]])
    print(verb.find_matches(sentence))
```

Compile a query with `Query.compile()` and run it with `find_matches(sentence)`
in the Python process. The sentence must use the compiled query's schema and
carry the attributes listed in `compiled.attributes`. `find_matches` returns
raw matches in canonical order. As in `ling --json` records, `span` is a
half-open token range such as `{"start": 0, "end": 1}`. The `char_span` field
is a half-open Python string range, or `None` for an empty span.

Run one query over many sentences with
`tokenizer.match_pipe(texts, "[upos=NOUN].")`. It compiles the query once
and yields a match list for every input sentence, including empty lists.
Use the capture’s token indices with `sentence[i]`,
`sentence.column("lemma")`, or `sentence.char_spans`.

## Search a corpus with the full CLI

Install the matching version of `ling` to use `Ling.search` and `Ling.check`.
[CLI installation](installation.md)

```python
from lingrep import Ling

with Ling().search("[upos=NOUN].", text="猫が眠る。") as results:
    for hit in results:
        print(hit["surface"])
    print(results.completion["coverage"])
```

`Ling().search(query, ...)` runs the `ling` executable and applies catalog
publication policy. Pass `Ling(path)` to select the executable by path. Use
`Query.from_file(path)` for a catalog, `search(path=...)` for a corpus source,
and `search(corpus=...)` for a prepared artifact. `source_metadata=` accepts
the CLI's selectors. Set `analyzer_config=` to the path of an analyzer
configuration file.
After iteration, `results.diagnostics` contains the warnings from `ling`.
The Python package also emits them through `warnings`. A failed run raises
`SearchError`, a `subprocess.CalledProcessError` that includes the reported errors.

## Read grouped counts

Run `ling --json summarize --top all` with a catalog that declares scalar
keys and save the output to `summary.jsonl`. To count occurrences by pattern,
consume the entire stream before using the totals.

```python
from collections import Counter
from lingrep import read_counts

totals = Counter()
with open("summary.jsonl", "rb") as source:
    for pattern, key, frequency in read_counts(source):
        totals[pattern] += frequency
print(totals)
```

Each key is a tuple of strings in catalog order. Pass
`keys={"word": ("text",)}` to accept only rows with that pattern and
projection. At the final `complete` event, `read_counts` checks coverage,
record counts, and whether every match contributed to a group. Discard
intermediate results if iteration fails. The [gravity example](gravity-analysis.md)
joins several patterns in SQLite and supplies a reducer for overlapping match spans.

For a saved match stream or a summary whose definitions and provenance you
need, iterate over `lingrep.read_export(source)`. It yields pairs of event type
and data, including the initial `run` and final `complete`. Wait for the
validated `complete` event before publishing results. The
[occurrence comparison](../examples/compare_occurrences.py) uses this reader
to check that both inputs cover the same analysis and scope.

## Count features in each unit

Which sentences end in ませんか or ましょうか? Keep all sentences ending
in `か。` so you can count how often neither form occurs.

```bash
printf '%s\n' '一緒に帰りませんか。' 'もう帰りましょうか。' '何時ですか。' > questions.txt
ling corpus build --output questions.lingcorpus questions.txt
cat > endings.lx <<'EOF'
question := ^ []* か [text=。] $.
masenka := ませ ん か [text=。] $.
mashouka := ましょう か [text=。] $.
EOF
```

With UniDic CWJ, 何時ですか。 contributes a row with two zeros.

```python
from lingrep import Ling, Query

ling = Ling()
corpus = "questions.lingcorpus"
query = Query.from_file("endings.lx")
features = ["masenka", "mashouka"]
with ling.search(query, corpus=corpus) as results:
    for row in results.observations("question", features):
        print(row["corpus_sentence_ordinal"], row["counts"])
    identity = results.identity
```

```text
0 {'masenka': 1, 'mashouka': 0}
1 {'masenka': 0, 'mashouka': 1}
2 {'masenka': 0, 'mashouka': 0}
```

Each row represents one distinct unit span. Each feature span counts once
per unit that fully contains it, even if several derivations match.
For a single total, use [`ling matches --opportunities`](cli-usage-guide.md#count-opportunities).

To save the rows as JSONL, use the Python package’s `lingrep` command
with `ling` on PATH. Check the exit status before using the file.
An interrupted run can leave partial output.

```bash
lingrep observations --corpus questions.lingcorpus --patterns endings.lx \
  --unit question --feature masenka --feature mashouka > units.jsonl
```

For Arrow, install the `arrow` extra and start a fresh search. Each batch
includes a `count.NAME` column per feature and the full row in `record_json`.

```python
from lingrep import record_batches

with ling.search(query, corpus=corpus) as results:
    units = results.observations("question", features)
    for batch in record_batches(units, features=features):
        print(batch.column("count.masenka").to_pylist())  # [1, 0, 0]
```

Use `results.record_batches()` for individual matches. Both streams check
completion at EOF. When iterating over matches directly, call
`results.require_complete()` after the loop. It checks coverage within the
selected scope and rejects early stops, retained samples, mismatched record
counts and, by default, sampled corpora.

For [raw matches](cli-usage-guide.md#inspect-candidate-spans-and-successful-matches),
pass `raw_matches=True` to `ling.search`. The options `candidates=True`,
`witnesses=True` and `derivations=True` each enable raw matches.
The `derivations=True` option also enables witnesses. Add `evidence=True` for context or
`opportunities=("masenka", "question")` for counts in
`results.completion["opportunities"]`.

## Join annotations and compare tokenizations

Get the corpus identity from `results.identity` after a complete search or
`Identity.from_event(data)` on event data containing both identities.
`identity.address(hit)` identifies a half-open span in one corpus sentence.
`identity.token(0, 1)` addresses the second token of the first sentence.
Use `identity.occurrence(hit, results.run)` to distinguish records at the same
address by run and sequence. Feed addresses and annotations in sentence
order to `join_annotations(addresses, annotations, identity)` for an exact
left join. Unmatched addresses yield an empty list.

Pair sentences from the same source at the same ordinal. Here 東京都
covers one token in the source and two in the target. Replace the sample
identities with those from your runs.

```python
from lingrep import Alignment, Identity

source = Identity("tokyo", "two_tokens")
target = Identity("tokyo", "three_tokens")
alignment = Alignment(source, target, 0, ["東京都", "に"], ["東京", "都", "に"])
projected = alignment.project(source.token(0, 0))  # target tokens [0, 2)
```

The concatenated surfaces must match exactly. Projection fails if either
endpoint falls inside a target token.

### Label an invitation

Label ませんか in the [first question](#count-features-in-each-unit) as
an invitation. Rebuild the corpus to search by intent.

```python
from lingrep import Annotation

with ling.search(query, corpus=corpus) as results:
    invitation = next(
        identity.address(hit) for hit in results
        if hit["corpus_sentence_ordinal"] == 0 and hit["definition"] == "masenka"
    )

labels = [Annotation(invitation, "intent", "invitation")]
with open("annotated.conllu", "w", encoding="utf-8") as output:
    output.writelines(ling.annotated_conllu(corpus, labels))
```

```bash
ling corpus build --output annotated.lingcorpus annotated.conllu
ling matches --corpus annotated.lingcorpus --pattern '
  within_span: {kind: "intent", label: "invitation", position: "whole"}
  invitation := ませ ん か [text=。] $.'
# 一緒に帰り ⟦ませんか。⟧
```

The exporter holds the annotations in memory and uses a temporary file for
two passes over the corpus. CoNLL-U can lose analyzer-specific attributes
and represents numeric scores as text labels. For JSONL, use
`Annotation.as_dict()` and `Annotation.from_dict()` to preserve strings,
finite numbers and optional relation targets.

Native relations accept `pas`, `bridging`, `coreference` and `discourse` with
a string label and a target address. Both endpoints require sentence IDs
in the same document. The exporter reuses matching endpoint spans or creates
`knp.base_phrase` spans (`knp.clause` for discourse).

## Export token tables with Arrow

Install the `arrow` extra for token tables. The example also uses the `polars`
extra. Each record batch materializes the selected columns and includes the
sentence index, token index, and sentence-relative character offsets as
unsigned integers. Process the result one batch at a time.

```python
import polars as pl
from lingrep import Tokenizer, token_batches

tokenizer = Tokenizer()
texts = ["猫が眠る。", "犬が走る。"]
for batch in token_batches(tokenizer.analyze_pipe(texts), attributes=["surface", "lemma"]):
    frame = pl.from_arrow(batch)
    print(frame)
```

## Search and tokenize columns in Polars

Install the `polars` extra to tokenize or search a sentence column in a lazy
query. Each expression returns one list per row and preserves nulls. The
example reads a Parquet file with a string column named `text`.

```python
import polars as pl
from lingrep import Query, Tokenizer
from lingrep.polars_expr import matches, tokenize

tokenizer = Tokenizer(workers=4)
nouns = Query("[upos=NOUN].")
sentences = pl.scan_parquet("sentences.parquet")
hits = sentences.with_columns(hits=matches(pl.col("text"), nouns, tokenizer=tokenizer))
tokens = sentences.with_columns(tokens=tokenize(
    pl.col("text"), tokenizer=tokenizer, attributes=["lemma", "upos", "char_start", "char_end"]
))
```

Omit `attributes` for a list of surfaces. Pass `attributes` to return one
struct per token. With a PyArrow version that supports string views, token and
match structs are converted to Polars in batches through Arrow. The `char_start`
and `char_end` fields are half-open Python string offsets into that row's
sentence. The `matches` expression accepts a pattern string, a `Query`, or a
`CompiledQuery`, compiles once for the expression, and analyzes only the
attributes that the query reads. Each span is a `{start, end}` struct of `UInt32`.

Each match includes the pattern, token and character spans, captures and lexical
identity. The `interpretations_json` and `graph_bindings_json` fields contain
JSON arrays so query-specific keys and value types survive across batches.
Graph bindings have the fields of `ling --json` match records in both the
Polars expression and `find_matches`.

## Match documents from spaCy or Stanza

Install the corresponding lingrep adapter and NLP library to match documents
from an existing pipeline. Construct the matcher once from a pattern string
or `Query.from_file(path)`. [Adapter setup](cli-usage-guide.md#use-an-external-protocol-adapter)

### spaCy and GiNZA

```python
from lingrep.spacy_matcher import Matcher

subjects = Matcher(
    "subject := noun:[upos=NOUN] where verb:[upos=VERB] -[nsubj]-> $noun.",
    attributes=("text", "upos", "dep.head", "dep.rel"),
)
for doc in nlp.pipe(texts):  # an existing spaCy or GiNZA pipeline
    doc.spans["subjects"] = [hit.span for hit in subjects(doc)]
```

`hit.span` and `hit.captures` are spans of the original spaCy document, labeled
with the pattern and capture names.

### Stanza

```python
from lingrep.stanza_matcher import Matcher

articles = Matcher("article := det:[upos=DET].")
for hit in articles(doc):  # an existing Stanza Document
    for word in hit.words:
        print(word.text, word.parent.text)
```

Stanza matches and captures retain the original syntactic words, including
components of a multiword token. Both matchers expose the complete lingrep
record as `hit.raw`, and both accept `dep.head` and `dep.rel` in `attributes=`
for `where` clauses over a parsed document. To work with lingrep sentences
directly, use `from_spacy(doc)` or `from_stanza(doc)` and compile with
`Query(...).compile(sentence.schema)`.
