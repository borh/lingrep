# Lexical gravity from LX counts

Use [gravity.lx](../examples/gravity.lx) to count nouns and their next
selected neighbors within each sentence. Run from the repository root with
Python 3.10 or later and SQLite with JSON support. The examples use
[`lingrep.read_counts`](python-guide.md#read-grouped-counts) from the matching
Python package. A checkout without the package loads the same reader
through the `examples/export_contract.py` symlink.

```bash
ling --json summarize --corpus corpus.lingcorpus \
  --patterns examples/gravity.lx --top all \
  | python3 examples/gravity.py
```

The catalog requires `upos` and `text`. To change the selection, edit the
`keep` test in the catalog. The `word` pattern counts every selected token,
including singletons. The `pair` pattern skips only tokens that fail `keep`.
In 猫と犬と鳥 it counts 猫→犬 and 犬→鳥. It never counts 猫→鳥 or crosses a
sentence boundary. The keys use folded `text`.

The script emits one JSON object per observed pair, ordered by left and then
right text. For two sentences that each select only 猫 followed by 犬, it emits

```json
{"left":"猫","right":"犬","count":2,"score":0.0}
```

## Interpreting the score

[Gries and Mukherjee (2010), equations 1 and 2](https://stgries.info/research/2010_STG-JM_LexGravityVarieties_IJCL.pdf#page=9)
give the measure and a worked example. For the selected sequence, let
`f(x)` count tokens of x and `f(x,y)` count ordered adjacent occurrences.
Let `R(x)` count distinct followers of x and `L(y)` count distinct
predecessors of y. [gravity.sql](../examples/gravity.sql) computes

```text
G(x,y) = log2(f(x,y) × R(x) / f(x)) + log2(f(x,y) × L(y) / f(y))
```

In the two-sentence example, both ratios equal one. A third sentence containing
only 猫 increases the frequency of 猫 to three. The pair count and neighbor sets
stay fixed, so the score falls to log2(2/3).

## Selecting arbitrary spans

When selection depends on whole matches, pipe the match evidence instead.
The script merges overlapping spans by token index within each sentence,
then pairs consecutive selected tokens. Use `[].` to include every token.

```bash
ling --json matches --corpus corpus.lingcorpus \
  --pattern '[upos=NOUN].' --context 0 \
  | python3 examples/gravity.py
```

Both paths require full coverage through EOF and reject sampling, retention
and inconsistent record counts. The summary path loads grouped counts into
a temporary SQLite database. The match path also holds distinct words and
pairs in Python memory. Keep `aggregate.py`, `export_contract.py` and
`gravity.sql` alongside `gravity.py` when copying the example.

## Reusing counts for other analyses

[aggregate.py](../examples/aggregate.py) runs one trusted SQLite query on
a corpus-wide `ling summarize --json --top all` stream. Each row of
`counts(pattern, key, n)` holds the pattern name, a JSON array of scalar
strings in declared key order, and an integer frequency. The combination
of pattern and key is unique. The loader rejects unkeyed matches, duplicate
groups and partial results before running SQL. It provides `ln` and `log2`.
Use unique result column names for JSONL output.

For example, save this as `followers.sql` to find words with the most diverse
followers. Each distinct pair contributes one row.

```sql
SELECT json_extract(key, '$[0]') AS word,
       count(*) AS distinct_followers, sum(n) AS occurrences
FROM counts
WHERE pattern = 'pair'
GROUP BY word
ORDER BY distinct_followers DESC, word
LIMIT 20;
```

```bash
ling --json summarize --corpus corpus.lingcorpus \
  --patterns examples/gravity.lx --top all \
  | python3 examples/aggregate.py followers.sql
```

For another catalog, adapt the pattern names and key positions in the SQL.
The generic runner checks the stream and key structure. The gravity wrapper
also checks the expected projections and verifies that each endpoint occurs
at least as often as its incoming or outgoing pairs.
