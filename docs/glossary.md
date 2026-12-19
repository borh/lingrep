# lingrep glossary

## What is searched

**token**: a unit of analyzed text at one position in a sentence. An analyzer
can split a word such as `食べた` into the tokens `食べ` and `た`.
The `words` field in `--evidence` lists tokens.

**attribute**: a named value on a token, such as `lemma`, `upos` or
`unidic.cform`. A token test such as `[lemma=走る]` compares one attribute.
Metadata belongs to documents, sentences, or definitions. Use
`--where '@document.year >= 2010'` to select documents by metadata.

**sentence**: the unit that is matched. A match and its captures lie inside
one sentence.

**document**: a source unit with its own metadata and counts.
A JSONL file can hold one document per line, and a Soranoha archive holds
one document per work. The Question page groups matches by work.

**section**: a label assigned to a sentence. Markdown readers use heading
classes as section labels. A sentence can carry several labels.
Use `@section = methods` to test a label. Use
`within(section, role=methods)` to test the metadata of an enclosing division.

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
file. Pattern and fragment references resolve within a single catalog.
`--pattern TEXT` accepts an expression or an inline catalog with at least one
public pattern.

**example**: a sentence listed under a definition's `examples:` annotation
as an expected match. Check it with `ling check --verify-examples`.

## What is asked and what comes back

**scope**: the sentences that a run covers, selected by a `--where`
clause. `ling table` and `ling contrast` select documents, because a count
table stores counts per document. The Question page labels the clause
"Condition". The scope determines the denominator of a rate. In Analysis
tools, the surface filter narrows the display while preserving counts.
The CLI option `--pattern-filter` selects definitions.

**question**: a catalog with optional corpus, scope, and match selection.
Use `ling question run` to answer a [saved question](cli-usage-guide.md#saved-questions).
The Question library in Analysis tools stores the catalog source and corpus
digest in the browser. Supply the scope and overlap policy when reusing a
library entry.

**run**: one execution of a question over a corpus. A run writes one
result. The Search button of the Question page and the Search corpus
button of the Analysis tools page start a run.

**result**: the records from one run. In query JSONL, the run record
identifies the analysis, and a `complete` record marks completion.

**match**: one span of tokens in one sentence that a pattern publishes,
with its captures and bindings.
Use `--raw-matches` to see matches before the catalog's policy is applied.
The Analysis tools page retains a bounded number of matches per pattern,
and its corpus counts are exact. The `--align-hits` flag of
`ling matches` uses the term "hit" for a match.

**occurrence**: a match as a unit of counting. Each command or view that
reports a count states the unit.
Example: `ling diff --level span` treats two records with the same span as
one occurrence, and `--level roles` compares the tokens of their captures;
`ling mine` counts overlapping occurrences.

**entry**: one row of counts for a pattern and a grouping key, such as a
lemma or a matched surface. `ling summarize` uses the term "group" for an
entry.

**count table**: a `.lingtable` that stores, for one catalog over one
artifact, the count of every entry in every document.
`ling summarize --write-table` writes it, and `ling table` and
`ling contrast` read it under different scopes without matching again.
Rebuild a count table when its analysis identity, catalog fingerprint,
or matcher revision changes.
