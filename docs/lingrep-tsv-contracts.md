# `ling` TSV contracts

All TSV projections are UTF-8, headerless, and terminated by LF. Each field
uses RFC-4180-style quoting when it contains TAB, LF, CR, or `"`; embedded
quotes are doubled. No row contains terminal styling. If stdout is closed,
`ling` exits with a nonzero status and writes no diagnostic; the rows read are
not complete evidence.

<!-- BEGIN GENERATED TSV CONTRACTS -->
| Contract | Command | Columns in order | Ordering | Coverage |
|---|---|---|---|---|
| `lingrep.attributes-tsv/v1` | `coverage` | `attribute`, `present`, `unspecified`, `absent`, `admitted_tokens` | TokenAttributeIndex::ALL order. | Every attribute, always. Exclusions require --json. |
| `lingrep.evidence-tsv/v1` | `matches` | `sequence`, `pattern`, `source_name`, `document_ordinal`, `document_sentence_ordinal`, `corpus_sentence_ordinal`, `match_start`, `match_end`, `word`, `roles`, `in_span`, `text`, `lemma`, `norm`, `upos`, `xpos`, `head`, `rel`, `sentence` | Canonical match order; within a match, sentence word order. | Complete evidence or the requested first-N prefix of matches. |
| `lingrep.matches-tsv/v1` | `matches` | `sequence`, `pattern`, `source_name`, `document_ordinal`, `document_sentence_ordinal`, `corpus_sentence_ordinal`, `match_start`, `match_end`, `left_surface`, `surface`, `right_surface` | Canonical match order. | Complete evidence or the requested first-N prefix. |
| `lingrep.sources-tsv/v1` | `corpus inventory` | `ordinal`, `logical_name`, `target_group_ordinal`, `external_target`, `target_multiplicity` | Stable source ordinal order. | Live-discovered or recorded inventory as selected by the command. |
| `lingrep.summarize-tsv/v1` | `summarize` | `pattern`, `rank`, `group`, `count` | Sort by authored definition, token width if selected (ascending), count (descending), and group kind (surface, rendered unit, lexical term, projected key). For projected keys, compare field names in authored order, then field values. | Exact aggregate, optionally top N per pattern. With `--by-token-width`, the group cell contains the typed group and its `token_width`. Top N applies to each width. |
| `lingrep.tokenize-tsv/v1` | `tokenize` | `corpus_sentence_ordinal`, `source_name`, `document_ordinal`, `document_sentence_ordinal`, `token_index`, `orth`, `lemma`, `pos`, `cform` | Canonical corpus sentence and token order. | Complete token evidence unless the command fails. |
<!-- END GENERATED TSV CONTRACTS -->

In `ling tokenize --tsv`, the sixth column, `orth`, contains the source
spelling from `surface` when available. When `surface` is absent, `orth` falls
back to `text`, and is empty when neither attribute is available. Use
`attributes.text` in JSONL for the match key.

For a projected key, the TSV `group` field is a compact JSON object whose
properties retain authored projection order. `lingrep.query/v2` JSONL
represents the same typed value as a `fields` array.

TSV has no completion row, so a consumer must reject the output of a run that
exits nonzero, even if rows were read.
