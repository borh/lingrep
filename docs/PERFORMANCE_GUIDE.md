# Performance Tuning Guide

`FsmBuilder` compiles immutable, capability-classified `CompiledCatalog`
values, and plain recognition runs on the NFA. Performance work must preserve
exact canonical full `Match` results, including context fields, and must meet the requirements in
[PERFORMANCE_REQUIREMENTS.md](PERFORMANCE_REQUIREMENTS.md).

## Measure before changing a supported path

Use the
[risk-adjusted performance evidence](PERFORMANCE_REQUIREMENTS.md#risk-adjusted-performance-evidence)
tiers rather than applying the longest campaign to every change:

1. Update the candidate from current `main` before freezing comparison
   binaries, and reuse an existing representative harness where possible.
2. Record the relevant baseline and identify the bound with `perf`, a
   flamegraph, a capacity target, or explicit complexity evidence.
3. Set the minimum useful effect, guardrails, and evidence tier before the
   final measurement.
4. Change one mechanism at a time and run focused correctness checks before
   expensive measurements.
5. Execute the selected tier and stop once its decision rule is met. Add
   another corpus only when it exercises a materially different bound.
6. Run full CI once on the integrated commit. Rerun performance after
   integration only when that integration changed the measured path.

For a simplifying primitive substitution, a microbenchmark can establish that
the candidate is plausible, but it cannot establish end-to-end impact. Tier 1
still requires a fresh-process comparison for each materially different
supported mode and all applicable guardrails. If the result is not decisive,
escalate the evidence tier instead of treating one favorable run as a win.

For a change to a prepared format, a digest, or another protocol primitive,
correctness is the main risk. Characterize and test:

- version and magic rejection;
- the exact authenticated byte ranges and verification ordering;
- identities and domain separation;
- corruption behavior and error precedence;
- output parity except for explicitly versioned fields; and
- rejection of obsolete artifacts with a documented rebuild path.

Trust weakening, concurrency, unsafe code, and caching or freshness changes do
not qualify for Tier 1 even when a local benchmark shows a large gain.

### Check throughput against the per-worker bars

`just throughput` runs each tracked catalog over one prepared artifact on one
pinned core and compares tokens per second with the
[prepared-artifact query bars](PERFORMANCE_REQUIREMENTS.md#performance-bars).

```bash
just throughput --corpus target/soranoha/akutagawa-vibrato.lingcorpus
just throughput --corpus gsd.lingcorpus --template matches patterns/dependency-structure/*.lx
```

Without catalog arguments the sweep covers every `.lx` file under `patterns/`.
A catalog that `ling` rejects for the artifact, such as a dependency catalog
over a morphology artifact, is listed as skipped with the diagnostic. The
report lists the slowest catalog first and is written with `throughput.json` to
`target/throughput/<time>`. Pass `--binary` to measure an existing executable
instead of building the release profile.

Both templates emit every row, so a catalog with one row per distinct key
measures output volume as well as matching. Use
[`just profile`](#profile-cpu-time) on a catalog below its bar to attribute the time.

### Count pipeline work in one CLI process

Use an instrumented build to check which operations a query performs. Give
each invocation a fresh report path. After a successful command, the CLI
writes all counters, including zeros, to that JSON file. An existing path
causes an I/O error and the file stays intact.

```bash
cargo build --locked -p lingrep --bin ling --features bench-instrumentation
report_dir=$(mktemp -d)
LINGREP_PIPELINE_WORK="$report_dir/work.json" target/debug/ling matches \
  --patterns patterns/dependency-structure/basic-dependencies.lx \
  --json --limit all lingrep/tests/fixtures/ud-ja-authored.conllu >/dev/null
cat "$report_dir/work.json"
```

Use `--corpus` with a prepared artifact to measure V1 decoding. The projected
column count sums physical source columns across blocks. String and UTF-8 byte
counts cover dictionary values materialized during decoding, including set
members. The candidate-copy counter counts whole clones. The slot and history
counters also include copies for deduplication. The graph-lookup counter counts
child and enhanced adjacency queries. The JSON-reuse counter counts tokens
emitted from cached encodings.

Policy counters distinguish matches moved into the result from matches and
components cloned for publication. Each summary value lookup counts as
either an insertion (`summary_values_interned`) or a hit
(`summary_values_reused`). Key expansion converts a compact group to text.
`window_partial_keys` counts unranked keys carried across a symbol table
rollover. `window_rows_materialized` counts named result rows, including rows
sent to callbacks. Spill counters cover records encoded
and decoded in both fixed-width window files and sorted count runs, including
compaction.

The reported totals include work across workers, retries, and speculative execution. Use a
default build for timing. It omits the counters and ignores
`LINGREP_PIPELINE_WORK`.

For sorted count runs, `spill_runs` includes both initial and merged runs.
`spill_merges` counts merged runs, `spill_run_bytes` sums their compressed
bytes and those of the initial runs, and `spill_peak_pending_keys` records
the largest pending key count in any one buffer. `postings_directory_heap_bytes`
counts heap storage for the directory index each time a corpus is opened.
It excludes mapped pages.

### Compare prepared queries on Linux

Use `scripts/bench_prepared.py` to isolate one workload before a
[catalog campaign](#native-campaigns-on-linux-and-macos). Supply two optimized
`ling` binaries, a prepared artifact and a new output directory. Build the
performance tool separately so that its feature flags stay out of timed runs.

```bash
cargo build --release --locked -p lingrep-perf --features screen --target-dir target/perf-tool
python3 scripts/bench_prepared.py unique stress.lingcorpus baseline/ling candidate/ling \
    --estimator target/perf-tool/release/lingrep-perf --cpu 4 --blocks 5 --output target/unique
```

| Workload | Input |
|---|---|
| `open` | Artifact with postings. Measures `corpus inspect`, including startup and JSON output |
| `zero` | CoNLL-U with no verbs |
| `unique` | Same as `zero`, with one distinct `newdoc_id` per document |
| `table` | CoNLL-U with distinct noun surfaces for a table keyed by text and lemma |
| `repeated` | Soranoha with a repeated author, such as Akutagawa with Vibrato and CWJ |
| `unidic` | [Japanese GSD](PERFORMANCE_REQUIREMENTS.md#enhanced-graphs-and-japanese-reading-predictors) with lemma, pronunciation and long-unit lemma annotations |
| `sections` | Markdown with overlapping section labels |

Generate inputs for the first four workloads and the section check in a fresh
directory. Vary the document count to compare vocabulary sizes.

```bash
python3 - <<'PY'
with open("stress.conllu", "x") as out:
    for i in range(360000):
        print(f"# newdoc id = doc{i}\n# sent_id = s{i}", file=out)
        for j in range(5):
            head = "1\tdep" if j else "0\troot"
            print(f"{j+1}\tword{i*5+j:07d}\tlemma{i:07d}\tNOUN\t_\t_\t{head}\t_\t_", file=out)
        print(file=out)
with open("paper.md", "x") as out:
    out.write("# Methods {.methods}\n\n猫が鳥を見る。\n\n")
    out.write("::: {.discussion}\n犬も鳥を見る。\n:::\n\n" * 10000)
PY
ling corpus build --input-format conllu --output stress.lingcorpus stress.conllu
ling corpus build --output sections.lingcorpus paper.md
```

The script pins both arms to one CPU. It checks each normalized JSONL digest
and every count table file after timing. Add `--instrumented target/debug/ling`
to collect `work.json` in a separate untimed run.
`plan.json` records binary and manifest hashes and the fixed ABBA/BAAB order.
`runs.jsonl` includes elapsed time, user CPU and peak RSS. Block -1 holds only
warm-ups, with anonymous, file and shared RSS sampled every 5 ms. Samples can
miss short peaks. `report.json` gives candidate/baseline ratios and 95% intervals
for wall time and peak RSS from `lingrep-perf estimate`. Use the
[pressure harness](#qualify-a-corpus-build-under-memory-pressure) for enforced
memory limits.

### Compare text and packed word-vector bundles

Build optimized baseline and candidate `ling` binaries. Pack the same pinned
text bundle with the candidate checkout's `pack-word-vectors` example. The
benchmark compares warm ranked and threshold queries with GNU time.

```bash
python3 scripts/bench-word-vectors.py baseline/ling candidate/ling \
  /path/to/text-bundle /path/to/packed-bundle --word 研究
```

The script verifies that both bundles return the same neighbors and scores.
It reports timing ratios and confidence intervals.
[Pack a word-vector bundle](cli-usage-guide.md#sets-of-similar-words-ling-neighbors)

## Memory and scheduling

The global matcher requirement is bounded memory: do not collect an entire
corpus before matching. `lingrep_core::execution::execute_analyzed` runs the
canonical pull/tokenize/match/publish lifecycle.
`BoundSentenceMatcher::match_in_windows` schedules the supplied physical batch
on a caller-owned Rayon pool and preserves sentence order.

The production defaults are:

| Limit | Default | Meaning |
|---|---:|---|
| `max_sentence_bytes` | 1 MiB in the library; automatic in the CLI | decoded UTF-8 bytes in one raw sentence; CLI defaults to the input-record memory bound |
| `max_input_record_bytes` | 1 MiB | bytes in one physical input record — a JSONL document, or a plaintext or Markdown line |
| `max_stage_sentences` | 2048 | sentences retained for one tokenization stage |
| `max_stage_input_bytes` | 128 KiB | target decoded raw UTF-8 in a stage; a larger accepted sentence runs alone |
| `max_tokenized_bytes` | 32 MiB | estimated `TokenInfo` inline storage plus owned string capacity in one sentence or physical match batch |

A pretokenized JSONL reader applies `max_tokenized_bytes` first to the encoded
record and again to the estimated decoded residency. An oversized raw record is
rejected before tokenization. Sources that already own the complete raw sentence
report its exact byte length. A bounded reader that stops early reports only the
proved lower bound, normally `max_sentence_bytes + 1`; it does not drain the
record merely to produce an exact diagnostic. A tokenized sentence that alone
exceeds the residency cap is rejected rather than split, because splitting
would change morphological and lingrep patterns semantics.

Physical resource batches are controlled by `--batch-sentences` and
`--batch-raw-bytes`. Several physical batches may feed one logical publication
stage without changing canonical output, sentence-final spill cadence, or
progress boundaries.

`--max-record-bytes` bounds one input record and is independent of
`--batch-raw-bytes`: a record larger than one execution batch feeds several
batches, or one larger sentence runs alone. The batch target stays unchanged
when the record bound changes. An explicit sentence bound is independent.
`lingrep-web` exposes the same flag, applied while its corpus artifact is staged.

Tune the batch bounds and `--workers` from measurements of the actual corpus.
A higher thread count is not itself a performance result.

## OOC execution coverage

The following paths pull bounded input and do not collect a corpus:

- `ling matches` from recursively discovered direct input or a compressed
  V1 artifact;
- `ling summarize`, with spillable exact surface aggregation;
- `ling tokenize`, `explore`, and `sentence-final`;
- `ling corpus build`, with bounded tokenization and explicit immutable
  publication;
- `lingrep-web` queries over V1 artifacts through the generic executor.

Direct `ling` commands accept `--max-sentence-bytes` and
`--max-tokenized-bytes`; prepared artifacts are already tokenized and are not
rebuilt to apply direct-input bounds. Traversal has separate explicit bounds.

`--batch-raw-bytes` is a batching target, so it may be smaller than an accepted
sentence. Library callers construct `ExecutionLimits` directly and may override
every field.

Within paths routed through the unified executor, limit, source, tokenization,
prepared-corpus, sink, observer, and temporary-budget failures are terminal and produce
a non-zero CLI exit; malformed input is never converted to EOF. Oversize
errors identify the limit and ordinal/source context when available. They
report an exact actual value only when the complete value is already known;
early bounded readers report `at least limit + 1`. V1 decode failures
remain typed source failures through `PreparedSentenceSource`; malformed prepared
artifacts never become clean EOF.

Lingrep artifacts use `tokens.v1.zst` (token schema 2), `locations.v1`,
`provenance.sqlite` (provenance schema 5), optional `enhanced.v1.zst`,
manifest schema 1, identity scheme a1, and artifact generation 3. An artifact
of any other generation requires rebuilding from source; there is no
compatibility reader or in-place converter. Stored component and block
digests use unkeyed BLAKE3 and are checked before decompression or structural
use. These digests detect
change relative to a separately trusted manifest; they are not a MAC or a
signature, and an attacker able to rewrite both content and metadata can make
a self-consistent artifact.

Authoritative JSONL output uses protocol suite V1. Component
verification is reported as `blake3_matches`.

Cancellation is cooperative at safe execution/publication boundaries.
`RunOutcome::Cancelled` reports only fully published logical batches; callers
must discard any partial later sink state. The matcher and sentence-final paths
emit no aggregate output or newly completed artifact after cancellation. SIGINT exits
130, SIGTERM exits 143, and non-signal programmatic cancellation exits 1.
Artifact creation publishes its private temporary directory only after a completed
run.

## Run the sentence-final profile

`./ci.sh --performance` uses the pinned Akutagawa plaintext archive and
`patterns/discourse/sentence-final.lx` for the sentence-final CLI profile. For a
shorter CPU run, use a pinned NDC archive such as NDC 815.

```bash
archive=$(python3 scripts/soranoha_archives.py fetch --downloads target/soranoha \
    soranoha-ndc-815-plaintext.zip)
LINGREP_REAL_CORPUS_PATH="$archive" ./ci.sh --performance
```

Use the same pinned archive and catalog for each arm of a comparison.
[Archive choices](testing-guide.md#soranoha-corpus-validation)

## Qualify a corpus build under memory pressure

The pressure harness requires Linux cgroup v2, a systemd user manager with
memory accounting, and disk storage that supports reflinks. Build optimized
binaries, then run a fixed three-block comparison:

```bash
cargo build --release -p lingrep -p lingrep-perf
python3 scripts/soranoha_archives.py fetch --downloads target/soranoha soranoha-plaintext.zip
python3 scripts/bench-corpus-pressure.py \
    --binary target/release/ling --estimator target/release/lingrep-perf \
    --source target/soranoha/soranoha-plaintext.zip --dictionary "$LINGREP_DICTIONARY_PATH" \
    --output /var/tmp/ling-pressure-qualification
```

Each arm uses fresh private input and dictionary inodes, with swap disabled.
The limited arm uses 2 GiB; the control has no cgroup memory limit. The
harness rejects inherited limits that invalidate the comparison. It records
the plan before measuring and compares complete artifact bytes and identities,
excluding only the build timestamp. The 95% Student-t interval uses balanced
block log-ratios; qualification requires an upper wall-time ratio of at most
1.10 and successful completion of every run.

The output directory must not exist. It retains plans, metrics and logs;
private inputs and built artifacts are removed after each run. If service
termination cannot be verified, the run directory is retained and reported.
After retaining the evidence that you need, delete the output directory to reclaim
its space. Choose the sample size before running; an inconclusive result does
not authorize extending the same campaign until it passes.

## Native campaigns on Linux and macOS

Run `scripts/perf_campaign.sh` inside `nix develop`, which supplies Bash 4+
and Python 3. The existing
[campaign commands](PERFORMANCE_REQUIREMENTS.md#running-one) support both
platforms. Linux defaults to `--affinity 0-7`; macOS defaults to unpinned
execution because it has no equivalent CPU-affinity API.

Before a comparison, run `scripts/perf_campaign.sh new` with
`--calibration-wall-tolerance-pct PCT` and omit `--baseline`. The script builds
and freezes one optimized executable from the working tree for both arms.
With `lingrep-perf declare` directly, pass the same executable to `--arm-a`
and `--arm-b`. Choose a single block count with `--ladder N`. For example,
`--ladder 6` with
`--calibration-wall-tolerance-pct 2` requires the full 95% interval to lie within
0.98–1.02 after exactly six balanced blocks. Calibration covers the primary
catalog only.

Check the timer resolution before sealing a short workload. With GNU time
reporting hundredths of a second, one tick is about 8% of a 0.13 s run.
For the UD agreement check, build a separate prepared corpus from six
individually named copies of the same English EWT input. Use that artifact
for `patterns/processing/english-agreement.lx` in both the calibration and
the comparison. Seal 16 balanced calibration blocks with `--ladder 16`
and `--calibration-wall-tolerance-pct 2`. This repetition lengthens
the timing sample without increasing linguistic coverage.

On Linux, peak RSS includes resident pages of the executable. If identical
builds give different peaks, compare the executable mappings in
`/proc/PID/smaps` separately from timed runs. To control file placement,
create both campaign directories on the same executable tmpfs with room
for the frozen binaries, outputs and measurements. Check the mount with
`findmnt -T "$parent"` before passing `--dir "$parent/calibration"` and
`--dir "$parent/comparison"`. Keep the full peak RSS ceiling. Archive both
directories before reboot and preserve the sealed paths for verification.

`--warmup-runs-per-arm N` seals the warm-up count when declaring a campaign
(default: 1; minimum: 1). Before recording measurements for a catalog, `run`
executes that many untimed runs of each arm with the measured command,
environment and affinity. Warm-up receipts remain under `warmups/` and do
not enter estimates or block counts. A failed warm-up stops the run.
When unfinished work is resumed, `run` repeats both arms' warm-ups and labels
their receipts `resumed-warmup`; when completed work is resumed, no additional
runs occur. Campaigns without a sealed warm-up count must be declared again
before running.

When declaring a comparison, pass `--calibration /path/to/calibration/campaign.json`
to `new` or `lingrep-perf declare`. The comparison seals that calibration's
manifest digest and the digest of its complete evidence file. Retain the file
at its recorded path; deletion or modification produces an unqualified label.

Comparison reports list whether the calibration passed and whether hostname,
CPU/kernel/toolchain, workers, affinity, warm-up count, timing backend and
primary catalog match. Missing configuration in older evidence is unknown,
not a match. New declarations seal the rig settings and a Unix timestamp;
the report shows the calibration's timestamp and its age at comparison
declaration when both timestamps are present. There is no automatic expiry.
Choose a fresh calibration after changes to host load or operating conditions.

Calibration qualification is a label separate from the optimization verdict.
A missing, unreadable, changed, failed or mismatched calibration produces an
unqualified label; it does not suppress the comparison or change its exit
status. `--verdict-only` includes this label too. Invalid comparison evidence
still fails validation. Library callers must load the calibration assessment
before rendering; an unchecked reference is labeled unqualified.

Run `verdict` after calibration: exit 0 means qualified, 1 means outside the
interval, and 2 means invalid evidence. A failed calibration does not qualify
the setup, even if a later campaign has a narrow interval. Use separate sealed
campaigns for confirmation and candidate comparisons; do not pool their runs.
The existing evidence tiers and fixed-confirmation rules apply on both systems.

Each campaign retains `host.json`, raw measurements and stderr under
`measurements/`. The host snapshot and frozen measurement helper are covered
by the campaign seal. Both platforms freeze GNU `time`, which supplies wall
time, CPU time and peak RSS. Campaigns without the recorded backend cannot
resume; declare a new campaign after changing backends.

Receipts store RSS in bytes; the recorder receives KiB. Full host probes run
once, when declaring the campaign. Darwin runs collect only thermal and host
swap observations before and after each timing. These probes run outside the
timed interval. The campaign records requested target affinity; the host
snapshot records the observer's effective affinity.

RSS is process residency, not physical footprint or compressed-memory usage.
Host swap observations cannot establish that a particular process never
swapped. Native measurements produce timing evidence; use the Linux pressure
harness above for enforced-memory qualification. A Linux VM on a Mac measures
the Linux guest, not the Darwin binary.

Keep the evidence directory on disk. Temporary query output is removed after
each run, including interrupted runs. Retain the receipts that you need, then
delete the campaign directory to reclaim its frozen binaries, measurements, and
logs.

## Compare Japanese tokenizers

Compare token boundaries before comparing speed. In the Akutagawa sample,
MeCab and fugashi matched Vibrato's token boundaries on nearly every line, while
Sudachi mode C differed on more lines.

## Profile CPU time

On Linux, profile one `ling` invocation with:

```bash
just profile -- --json summarize --patterns patterns/discourse/sentence-final.lx --corpus ARTIFACT
just profile --tokens 1509815 -- summarize --patterns patterns/discourse/sentence-final.lx \
    --input-format soranoha ARCHIVE
```

The command pins timing, hardware counters, and CPU sampling to one core
(`--cpu`) and runs them separately. The default build uses the release profile
with line tables and frame pointers. Use `--call-graph dwarf` for a supplied
binary without frame pointers. The recorded samples cover user-space CPU time.

The throughput calculation uses `--tokens` when supplied or the JSON
completion record’s `tokens_scanned`. Compare the result with the
[per-worker requirements](PERFORMANCE_REQUIREMENTS.md). The report checks
whether timed runs produced the same output after removing run IDs and elapsed times.

Open `target/profiles/<time>/report.md` for sample counts and shares weighted
by sample period. Attribution uses the innermost workspace frame or, for
jobs with no workspace frame, the innermost library module. Inlined work is
attributed to the enclosing function. Open `flamegraph.svg` to inspect the
merged call stacks.

The report warns when the working tree is dirty, when the core is not on the
`performance` governor, when more than 5% of stacks do not reach a thread
entry point, or when there are fewer than 1000 samples.

On macOS, sample a running native process separately from timing runs:

```bash
sample PID 10 -file /path/on/disk/ling.sample.txt
footprint -p PID
```

Collect a memory breakdown separately from timing:

```bash
python scripts/perf_measure.py memory PID --output /path/on/disk/ling-memory
```

On macOS, the snapshot retains byte-valued `footprint` data, region residency
from `vmmap`, current RSS from `ps`, and host compression and swap counters
from `vm_stat`. The `footprint` swapped column combines compressed and swapped
memory; these tools do not separate those quantities per process. On Linux,
the snapshot retains process `status` and `smaps_rollup` plus host `meminfo`.
Probe errors remain in `snapshot.json`; unavailable values are not zeroes.
These snapshots record sequential observations; they do not measure peak memory
or enforce a capacity limit.

Check access against the target process first; permissions can prevent
attachment. `xctrace` requires full Xcode; Command Line Tools alone do not
provide a working Time Profiler. Run profiling and memory inspection
separately from timing campaigns.

See [CLI Usage Guide](cli-usage-guide.md) for supported runtime controls and
[Matcher Development Guide](fsm-development.md) for the correctness contract.
