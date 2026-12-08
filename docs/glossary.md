# lingrep glossary

Every `ling` command and every lingrep-web page can be described with the
terms below. Each entry gives the meaning, the nearby concept that it is
most often confused with, and one case that separates the two. Where a
command, a page or a file format uses another word for the same thing, the
entry names that word.

## What is searched

**token**: one unit of analyzed text at one position in a sentence. Patterns
test tokens.
Not a word: the analyzer decides the units, so `食べた` is the two tokens
`食べ` and `た`. `--morpheme-separator` and the "words" of `--evidence`
output refer to tokens.

**attribute**: a named value on a token, such as `lemma`, `upos` or
`unidic.cform`. A token test such as `[lemma=走る]` compares one attribute.
Not metadata, which belongs to a document, a sentence or a definition.
Example: `[upos=NOUN]` tests an attribute; `--where '@document.year >= 2010'`
tests document metadata.

**sentence**: the unit that is matched. A match and its captures lie inside
one sentence.

**document**: a unit of a source that carries metadata and is the unit of
per-document counts.
Not a file: one JSONL file holds one document per line, and a Soranoha
archive holds one document per work. The Question page groups matches by
work.

**section**: a label that is active at a sentence; a Markdown corpus takes
it from a heading class. A sentence can carry several section labels.
Not a division, which is an authored range of sentences with a kind and its
own metadata.
Example: `@section = methods` tests the labels of a sentence;
`within(section, role=methods)` requires one enclosing division.

**source**: the files given to a command as `ROOT`, before analysis.

**corpus**: the collection of texts under study. A command reads a corpus
either as a source, which it analyzes during the run, or as an artifact.
A corpus name, given with `ling corpus build --name essays`, records the
source and its build options; `--corpus essays` resolves the name to the
artifact for the current source and release.
Not the `KEY` in `ling serve --corpus KEY=PATH`, which labels a corpus in
the links of that server only. `ling serve --corpus KEY=essays` serves the
named corpus under that key.

**artifact**, also **prepared corpus**: a `.lingcorpus` directory that holds
the stored analysis of one source under one set of reader and analyzer
settings. An artifact is never modified after it is built.
Not the corpus: one source has several artifacts when the analyzer, the
dictionary, the reader settings or the source content differ. The guides
call the artifacts of one source its realizations, and
`ling corpus variants` lists them.

**analysis identity**: the digest that an artifact records over its source
and its analysis settings. Sentence ordinals and token positions from two
results refer to the same text only when the analysis identities are equal.
Not the corpus name, which stays the same while the identity changes, and
not the source identity, which covers the source alone.
Example: after the files of `essays` change, `--corpus essays` reads a new
artifact, and `--corpus essays@0586af` reads the artifact with the earlier
identity.

## What is searched for

**definition**: one named statement in a catalog, written
`name := expression.`

**pattern**: a definition that publishes matches.
Not a fragment or a set, which are definitions that other definitions
refer to and that publish nothing. "lingrep patterns" is the name of the
language. `--a-pattern` and `--pattern-filter` select definitions by name
or metadata.

**catalog**: the definitions that are compiled together, usually one `.lx`
file. References resolve inside one catalog. `--pattern TEXT` is a catalog
of one pattern.
Not `catalog.csv` in a Soranoha archive, which is document metadata.

**example**: a sentence that a definition declares it matches, under the
`examples:` annotation. `ling check --verify-examples` tests the claim.
Not a match, which a run finds in a corpus.

## What is asked and what comes back

**scope**: the sentences that a run covers, selected by a `--where`
clause. `ling table` and `ling contrast` select documents, because a count
table stores counts per document. The Analysis tools page says "scope";
the Question page labels the clause "Condition".
Not a filter. In lingrep-web a filter narrows the display of a finished
result and leaves its counts unchanged; `--pattern-filter` selects
definitions.
Example: `--where '@document.year >= 2010'` changes the denominator of a
rate; the surface filter of the Analysis tools page does not.

**question**: a catalog, a corpus and optionally a scope and an overlap
choice. `ling question run` answers a question saved as
`lingrep.question/v2`.
The Question library of the Analysis tools page keeps, in the browser, the
catalog source of each question and the digest of its corpus; it does not
keep the scope or the overlap choice.
Not `lingrep.query/v2`, which is the format of a result.

**run**: one execution of a question over a corpus. A run writes one
result. The Search button of the Question page and the Search corpus
button of the Analysis tools page start a run.
Not a search box, such as "Search sections", which finds text on the page
and starts no run.

**result**: the records that one run writes: a run record with the analysis
identity, the definitions, the matches or counts, and a completion record.
Not evidence of a whole scan until the `complete` record is present.

**match**: one span of tokens in one sentence that a pattern publishes,
with its captures and bindings.
Not a raw match, which is a span before the catalog's policy block is
applied; `--raw-matches` prints raw matches.
The Analysis tools page retains a bounded number of matches per pattern,
and its corpus counts are exact. The `--align-hits` flag of
`ling matches` calls a match a hit.

**occurrence**: a match as a unit of counting. The place that reports a
count states the unit.
Example: `ling diff --level span` treats two records with the same span as
one occurrence, and `--level roles` compares the tokens of their captures;
`ling mine` counts overlapping occurrences.

**entry**: one row of a pattern's counts: the pattern together with one
grouping key, such as a lemma or a matched surface. `ling summarize` calls
an entry a group.

**count table**: a `.lingtable` that stores, for one catalog over one
artifact, the count of every entry in every document.
`ling summarize --write-table` writes it, and `ling table` and
`ling contrast` read it under different scopes without matching again.
Not a summary: a table is bound to the analysis identity, the catalog
fingerprint and the matcher revision, and must be rebuilt when one of them
changes.
