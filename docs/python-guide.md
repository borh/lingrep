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
Results arrive in input order.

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
subject = Query("subject := (?<noun> [upos=NOUN]) [surface=が].").compile()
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

Omit `attributes` for a list of surfaces. Supplying it gives one struct per
token. With a PyArrow version that supports string views, token and match
structs are converted to Polars in batches through Arrow. The `char_start` and
`char_end` fields are half-open Python string offsets into that row's sentence. `matches` accepts a pattern string, a `Query` or a
`CompiledQuery`, compiles once for the expression, and analyzes only the
attributes that the query reads. Spans are `{start, end}` structs of `UInt32`.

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
    "subject := (?<noun> [upos=NOUN]) where (?<verb> [upos=VERB]) -[nsubj]-> $noun.",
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

articles = Matcher("article := (?<det> [upos=DET]).")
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
