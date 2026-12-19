# Performance and Functionality Requirements

These targets apply to the supported `CompiledCatalog` matcher and compressed
V1 artifacts. If a change misses a target, record the measurement, trade-off,
and plan. Use a fresh baseline on the same pinned workload.

## Global Requirements

### Memory Requirements

Use streaming, bounded chunks, lazy reads, or mappings. Owned working memory
must stay independent of corpus size. Stream the corpus through matching and
aggregation.

Complete under an enforced limit of
`max(2 × input file size, declared working-set budget)` without OOM or swap.
The default budget is 2 GiB. The upper 95% confidence bound for wall time
under the limit, divided by unconstrained wall time, must be at most 1.10.
Use fixed, predeclared balanced runs with the same binary, workload, workers,
affinity, and storage.

On Linux, use cgroup v2 with `memory.max` at the limit and `memory.swap.max=0`.
Give each arm fresh private input and dictionary inodes. Record
`memory.peak`, `memory.events`, `memory.stat`, and memory pressure stall
information. On other platforms, use equivalent enforcement or report the
capacity as unverified. Report anonymous, file-backed, and shared residency
separately.
[Pressure harness](PERFORMANCE_GUIDE.md#qualify-a-corpus-build-under-memory-pressure)

## Binary-Specific Requirements

### ling

#### Performance Bars

| Metric | Minimum | Target | Excellent |
|---|---:|---:|---:|
| First-run throughput | >500K tok/s | >1M tok/s | >2M tok/s |
| Prepared-artifact query throughput | >1.5M tok/s | >3M tok/s | >6M tok/s |
| Interactive startup | <2s | <1s | <0.5s |
| Memory relative to input | <2× | <1.5× | <1× |

Throughput bars are per worker: pin the run to one core (`taskset -c N`, which
also limits `ling` to one worker) and divide the corpus's token count by wall
time. First-run throughput measures runs that analyze text during execution;
prepared-artifact query throughput measures runs that read a `ling corpus build`
artifact.

Evaluate the memory row against the greater of the stated input multiple and
the declared working-set budget.

#### Prepared V1 artifact requirements

Preserve exact direct and prepared output parity for the same admitted source,
analyzer identity, token schema, and catalog. Open lazily for queries and
reserve complete component hashing for explicit verification. Prepared-corpus
matching must meet the prepared-artifact query throughput bar above. Keep
the compressed token component below 25 bytes per token.

### N-gram lingrep patterns profile

Use `ling summarize --patterns patterns/lexicon/ngrams.lx`. It covers orders one
through five within sentence boundaries and is subject to the CLI limits.

#### Sentence-final lingrep patterns profile

Use `ling summarize --patterns patterns/discourse/sentence-final.lx` with bounded
batches. Aim for more than 1M tokens/sec per worker end to end on text
analyzed during the run, within the working-set budget. Long-running
invocations report progress at least every 100K sentences.

### External gravity example

The [external gravity example](gravity-analysis.md) accepts canonical JSONL
from `ling summarize` or `ling matches`. It uses temporary SQLite storage.
The matches path also holds distinct terms and pairs in memory.

## Development Workflow

### Risk-adjusted performance evidence

Use a representative workload, one primary metric, and a measured bound or
explicit capacity or complexity justification. Choose a minimum useful
effect, evidence tier, and guardrails before final measurement. Include
correctness checks proportional to the risk and an optimized end-to-end
comparison.

Predeclare sample size, stopping rule, and interval method. For few pairs,
justify the distributional assumptions. A percentile bootstrap alone cannot
establish a tight guard. Treat unplanned extensions as exploratory. Confirm
near-threshold guards with an independent fixed-size run or a valid
sequential method.

| Tier | Use when | Default measurement |
|---|---|---|
| **Tier 1 — decisive simplifying substitution** | The candidate removes or preserves complexity, changes one mechanism, and adds no concurrency, unsafe code, weakened trust model, or persistent strategy surface. | One fresh-process A/B comparison for each materially different supported mode. Stop when every mode improves by at least 20% and all guardrails pass. |
| **Tier 2 — moderate effect** | The expected or first observed effect is 5–20%, or ordinary run variance could change the decision. | At least three balanced paired blocks, such as ABBA/BAAB; report the paired effect with an interval. |
| **Tier 3 — marginal, noisy, or costly** | The effect is near the minimum useful bar, the workload is unstable, or the change adds permanent complexity. | At least five balanced paired blocks, an interval, and the broader applicable guardrail matrix. |

Use system measurements for Tier 1. Escalate an inconclusive comparison.
Choose the tier before the final campaign. Use Tier 3 by default for
concurrency, unsafe code, caching, changes to
trust or freshness, and similar risks. Apply full design and correctness
review to those changes. A harness limitation narrows the supported claim.

For work elimination, choose relative bounds appropriate to the change,
such as ±2% user CPU and +5% peak RSS. For parallelism, use wall time as the
primary metric and the absolute working-set limit for memory. Declare a
ceiling on extra CPU-seconds per wall-second saved. The default recommendation
is two.

### Matcher catalog coverage

The guardrail suite includes every catalog in `patterns/`. The test
`every_pattern_catalog_has_a_pinned_guardrail_role` pins the roles and
runtime regimes. Every substantive catalog enters the equal-weight aggregate.
The floor catalog, `smoke-test.lx`, measures decode and publication
and provides a correctness smoke case.

1. Choose the profile-backed primary catalog and metric before implementation.
2. Compare complete canonical output for all substantive catalogs in
   compressed V1 mode. Normalize only
   `lingrep::protocol::query::RUN_VARIANT_FIELDS`.
3. For Tier 2, use at least three balanced blocks for the primary catalog and each
   catalog in an affected runtime regime. Run at least one fresh-process
   pair on every other catalog.
4. For Tier 3, use at least five balanced blocks on the primary catalog and at least
   three on each other substantive catalog.
5. Resolve guardrails per catalog. An interval admitting a regression beyond
   its predeclared ceiling remains unresolved even if the mean passes.
6. Report each catalog and the equal-weight geometric mean for substantive
   catalogs. Each per-catalog guardrail still applies.

### Running one

Use the pinned Akutagawa archive with Vibrato and CWJ for the morphology
fallback. Use NDC 815 for a short smoke run. See
[the pinned archives](testing-guide.md#soranoha-corpus-validation) and
[dependency workloads](#dependency-workloads) to prepare the inputs.

Set the Bash array `catalog_corpora` to one `--catalog-corpus CATALOG=ARTIFACT`
pair per catalog whose schema differs from the fallback. Set `profile_evidence`
to the profiling observation that identifies the bound.

```bash
just perf-campaign new --dir target/campaign-example --campaign example \
    --baseline HEAD~1 --corpus target/soranoha/akutagawa-vibrato.lingcorpus \
    "${catalog_corpora[@]}" \
    --bound memory-latency --runner-up-bound work \
    --profile-evidence "$profile_evidence" \
    --ladder-rung representation \
    --primary-catalog patterns/argument-structure/double-wo.lx --affected-regime Lookaround \
    --workers 8 --affinity 0-7
just perf-campaign suite   --dir target/campaign-example
just perf-campaign verdict --dir target/campaign-example
```

`new` seals the profile evidence, bound, rung, command, corpus map,
worker pool, affinity, minimum effect, and guardrails. Reuse that workload
for both arms. Repeat `--catalog-corpus` for catalogs that require a
different token schema. Declare a fresh baseline when changing archives.
Use the report's occupancy estimate before selecting a primary metric.

The `matches` template measures record emission. The `summarize` template
includes matching and publication without emitting every record. Both use
the query/v2 parity check. Declare `--stream-output` when disk capacity
requires it and the catalog has modest output. Hashing can determine wall time,
so adjudication flags catalogs whose CPU interval excludes parity while
their wall interval admits it. Keep the stream mode and hasher affinity in
the seal.

`suite` can escalate an unresolved catalog from 3 to 8 to 20 blocks.
An improvement after escalation requires fresh fixed-size confirmation.
Invalid or incomplete evidence fails validation before adjudication.

Screen counted work before a timing campaign.

```bash
just perf-work --json > before.json
just perf-work --baseline before.json
```

The screen counts matcher and publication work by catalog. A timing run
can establish lower costs even when the counts stay fixed. Use the
prepared pipeline for decode allocations and the real command for output
or queue measurements. Use synthetic workloads for characterization and
counted-work tests. Retention uses the catalog matrix above.
[Campaign instructions and calibration](PERFORMANCE_GUIDE.md#native-campaigns-on-linux-and-macos)

### Dependency workloads

Use GiNZA's `ja_ginza_bert_large` for the basic dependency workloads. Prepare
one artifact per pinned author archive with
`ling corpus build --input-format soranoha --analyzer-config FILE --output ARTIFACT ARCHIVE`.
[External analyzer setup](cli-usage-guide.md#use-an-external-protocol-adapter)

| Archive | Size | Catalogs |
|---|---|---|
| `soranoha-Natsume_Soseki-000148-plaintext.zip` | 112 documents, about 2.6M tokens | `comment-register.lx`, `double-wo-dependency.lx`, `noun-particle-verb.lx`, `passive-agent-dependency.lx`, `passive-oblique-realization.lx`, `basic-dependencies.lx`, `object-realization.lx`, `valency.lx`, `wo-predicate-dependency.lx` |
| `soranoha-Akutagawa_Ryunosuke-000879-plaintext.zip` | 378 documents, about 1.5M tokens | `nonprojectivity.lx`, `subtree-profiles.lx` |

#### Enhanced graphs and Japanese reading predictors

Use English EWT r2.18 for the three `enhanced-*` catalogs,
`english-agreement.lx` and `english-relative-clauses.lx`. Use Japanese GSD
r2.18 for `japanese-word-order.lx` and for the bunsetsu annotations in
`reading-predictors.lx`. For
each treebank, concatenate the train, dev, and test files in that order. In Japanese
GSD, keep sentences with at most 80 words to stay within the matcher’s graph
work limit. Count only rows with an integer word ID.
[English EWT](https://github.com/UniversalDependencies/UD_English-EWT/tree/b7711cce01cdd4f5fcc0a8199b8a50d951b16c0c) ·
[Japanese GSD](https://github.com/UniversalDependencies/UD_Japanese-GSD/tree/33e7310b58308e85fd2b33a2fc3ef3e434f821c7)

Build a prepared corpus for each treebank with
`ling corpus build --input-format conllu --output ARTIFACT INPUT`. Declare
the campaign with `--template summarize`. Use
`--catalog-corpus CATALOG=ARTIFACT` for each catalog that uses an artifact
other than the campaign’s default.

## Performance Regression Testing

### What Counts as Regression?

A slowdown above 20% is critical. Fix it before merge when feasible and
record an explanation and follow-up if it remains. For a moderate slowdown
of 5–20%, prefer a fix before merge and record the justification for keeping
the change. Differences below 5% fall within
the benchmark triage band for minor variance. The campaign's predeclared
guardrails still govern the decision.

### Benchmark Suite

```bash
cargo bench -p lingrep-corpus --bench prepared_tokens
cargo bench -p lingrep-core --bench fsm_performance
cargo bench -p lingrep-core --bench corpus_discovery
```

## Results Export Endpoint (XLSX)

The results-export endpoint (`GET /api/export/{workbench_id}/{revision}`) runs a
dedicated export scan over the prepared corpus. The scan performs matching only,
runs off the hot path, and uses the coordinator's scan permit. At
the default scan concurrency of `1`, at most one export or display scan runs at
a time; a higher `with_scan_concurrency` bound relaxes this serialization.

Memory for the export is bounded. Retained rows are capped by `MAX_EXPORT_ROWS`
(100,000) × `EXPORT_KWIC_CHAR_CAP` (256 chars per field), plus the in-memory
workbook buffer. Each sheet's row limit is the greater of 20 and its equal
share of `MAX_EXPORT_ROWS`, subject to the workbook-wide limit. The writer
also enforces Excel's 32,767-character per-cell limit. The ignored
`measure_peak_rss_full_export` test in `lingrep-web/src/export/workbook.rs`
measures peak RSS for a full export. The
scan permit serializes the scan phase, so scans do not stack; an operator who
requires a tighter bound can lower `MAX_EXPORT_ROWS`.

### Match context reading

`GET /api/hit-context/{workbench}/{revision}/{pattern}/{occurrence}/{scope}`
reads only the bound artifact's recorded document or authored paragraph range.
Each page contains at most 20 sentences and 256 KiB of displayed text. Sentence
text bytes plus four bytes per surface are limited to 128 KiB. Shared provenance
blocks are read through incremental SQLite BLOB access in chunks of at most 64 KiB,
with at most 8 MiB of Zstandard history, without caching the complete decoded block.
Reconstructed-word reads check recorded token residency before projection and cap
joined written forms at 128 KiB; token decoding retains its existing 64 MiB
raw-block scratch limit. These limits do not describe total resident memory.
Rendered HTML is capped at 2 MiB.

Requests to read match context share the coordinator's scan permit and retain
it through blocking decoding, including after request cancellation. No page
request loads an entire document or scans the corpus's document inventory.
Oversized sentences receive placeholders and remain addressable by paging.

### Permalinks

Permalink decode (`GET /?v=1&q=…`) inflates through a reader capped at the 1 MiB
pattern limit (`permalink::MAX_PATTERN_BYTES`), so a crafted small blob cannot
expand without bound. The complete request target is bounded by
`MAX_REQUEST_TARGET_LEN` (32,000 bytes); larger patterns are rejected at
copy time rather than truncated.
