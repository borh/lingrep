# lingrep glossary

## What is searched

**token**: a unit of analyzed text at one position in a sentence. An analyzer
can split a word such as `食べた` into the tokens `食べ` and `た`.
The `words` field in `--evidence` lists tokens.

**attribute**: a named value on a token, such as `lemma`, `upos` or
`unidic.cform`. A token test such as `[lemma=走る]` compares one attribute.
Not metadata, which belongs to a document, a sentence or a definition.
Example: `[upos=NOUN]` tests an attribute; `--where '@document.year >= 2010'`
tests document metadata.

**sentence**: the unit that is matched. A match and its captures lie inside
one sentence.

**document**: a unit of a source that carries metadata and is the unit of
per-document counts.
A JSONL file can hold one document per line, and a Soranoha archive holds
one document per work. The Question page groups these matches by work.

**section**: a label that is active at a sentence; a Markdown corpus takes
it from a heading class. A sentence can carry several section labels.
Not a division, which is an authored range of sentences with a kind and its
own metadata.
Example: `@section = methods` tests the labels of a sentence;
`within(section, role=methods)` requires one enclosing division.

**source**: the files given to a command as `ROOT`, before analysis.

**corpus**: the collection of texts under study. A command reads a corpus
either as a source, which it analyzes during the run, or as an artifact.
A [corpus name](cli-usage-guide.md#name-a-corpus) resolves to an artifact.
In `ling serve --corpus KEY=essays`, `essays` is the corpus name and
`KEY` is the identifier in that server’s URLs.

**artifact**, also **prepared corpus**: a `.lingcorpus` directory that holds
the stored analysis of one source under one set of reader and analyzer
settings. An artifact is never modified after it is built.
One source can have several artifacts, called realizations. List them
with `ling corpus variants`.

**analysis identity**: the digest that an artifact records over its source
and its analysis settings. Sentence ordinals and token positions from two
results refer to the same text only when the analysis identities are equal.
Use `--corpus essays@0586af` to select a recorded analysis by its prefix
when the name also refers to a newer analysis.

## What is searched for

**definition**: one named statement in a catalog, written
`name := expression.`

**pattern**: a definition that publishes matches.
Fragments and sets are reusable definitions that publish no matches.

**catalog**: the definitions that are compiled together, usually one `.lx`
file. References resolve inside one catalog. `--pattern TEXT` accepts one
pattern definition.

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

**question**: a catalog with optional corpus, scope, and match selection.
Use `ling question run` to answer a [saved question](cli-usage-guide.md#saved-questions).
The Question library in Analysis tools stores the catalog source and corpus
digest in the browser. Supply the scope and overlap policy when reusing it.

**run**: one execution of a question over a corpus. A run writes one
result. The Search button of the Question page and the Search corpus
button of the Analysis tools page start a run.

**result**: the records from one run. In query JSONL, the run record
identifies the analysis, and a `complete` record marks completion.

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
Rebuild a count table when its analysis identity, catalog fingerprint,
or matcher revision changes.
