# Testing Guide for lingrep

Run focused checks in [the development shell](development-environment.md#start-a-shell).
Check that filtered Cargo commands run the intended tests. See
[the development workflow](../AGENTS.md#development-workflow) for workspace
validation.

## Quick Tests During Development

| Changed boundary | Focused check |
|---|---|
| Library behavior | `cargo test -p CRATE --lib` |
| Pattern compiler and matcher | `./scripts/test_matcher_correctness.sh` |
| Grammar pin and tracked catalogs | `cargo test -p lingrep-core --test suite -- pattern_compiler_contract::pinned_tree_sitter_parses_repository_catalogs --exact` |
| Resource limits and streaming | `cargo test -p lingrep-core --test suite -- execution_` |
| Prepared artifacts | `cargo test -p lingrep-corpus --test suite -- prepared_tokens` |
| CLI planning, arguments, and output | `cargo test -p lingrep --test suite -- cli_shape:: prepared_protocol:: direct_protocol::` |
| Terminal explorer | `cargo test -p lingrep tui` and `cargo test -p lingrep --test suite -- explore_characterization::` |
| Browser layout and interaction | `./scripts/run_lingrep_web_layout_e2e.sh` |

The matcher gate compares canonical full matches with an independent oracle.
For grammar changes, also follow the
[grammar and dependency update procedure](pattern-language-co-development.md).
When replacing a CST node, check that the tracked catalogs exercise its
replacement and contain no instances of the replaced node. For `key:`
changes, check authored order through lowering, matching, spill/merge
aggregation, JSONL, TSV, and editor tooling. At compilation, test empty or
duplicate projections, unknown attributes and components, maps in place of
field lists, and invalid match or capture widths. When a runtime field is
missing, the whole key is dropped and `records_unkeyed` is incremented.

### Kani prepared-corpus proofs

Run from the workspace root on x86-64 Linux.

```bash
nix develop .#verification --command cargo kani -p lingrep-corpus
```

The proofs check location lookup and slicing, and canonical location and token
directory entries. For a new proof, compare production code with an independent
specification over the stated input domain. Use wider arithmetic to check
overflow. Keep structural tests for mappings, layout, and checksums.

### Anneal kernel proofs

Run from the workspace root on x86-64 Linux.

```bash
just anneal                 # every unit under proofs/anneal
just anneal byte_range      # one unit
```

Each unit under `proofs/anneal` names a dependency-free Rust file as its crate
root and proves `Spec.lean` for the functions listed in `request.json`:
`byte_range` covers `range_fits` in `lingrep-corpus/src/byte_range.rs`, and
`descending_count` covers the three functions of
`lingrep/src/descending_count.rs`. The recipe exits nonzero if any unit fails.

The first run unpacks a 3.7 GB toolchain into
`$XDG_CACHE_HOME/lingrep-anneal` (default `~/.cache/lingrep-anneal`); set
`XDG_CACHE_HOME` to a disk with room. The recipe runs `cargo anneal` in a
bubblewrap sandbox with Debian's glibc mounted at `/usr/lib`, because the
tool rejects a loader or libc from the Nix store.

## Pre-Commit Validation

`./ci.sh --fast` includes workspace unit tests, the core integration suite,
JavaScript tests, documentation and the feature-gated screen lane.
`./ci.sh --full` adds the other integration, adapter and browser suites.
`./ci.sh --release v<VERSION>` runs the full lane plus release checks.
Use `--fuzz` and `--performance` separately.

Linux CI runs `scripts/run_lingrep_web_layout_e2e.sh --smoke` on pull requests
and pushes to main. Omit `--smoke` to reproduce the nightly and release browser
suite. For a property failure, set `PROPTEST_RNG_SEED` to the GitHub run ID
and rerun the failing test. Linux failure logs and generated regression files
are retained for seven days.

To estimate the cost of clearing local workspace build products while keeping
dependencies and release builds, run `just clean-dry-run`. Use `just clean` to
remove those artifacts, including recent builds. Hard links
can make the reported size larger than the space reclaimed.

For matcher changes, compare complete ordered matches against an independent
expectation. Two paths can return identical empty results. Use a table for a
finite set of cases and generate sequences when order or repetition matters.
See [development environment](development-environment.md) for browser setup.

Reproduce the web test file limit with
`cargo test --config .cargo/test.toml -p lingrep-web`. For serial diagnosis
of the CLI suite, set `RUST_TEST_THREADS=1`.

Worktrunk runs browser and installed-wheel smoke checks when relevant paths
change. For a direct Git merge, run the same check on the committed branch.

```bash
nix develop --command scripts/check-merge-smoke.sh main
```

### Ignored Rust tests

List the inventory with `cargo test --workspace --lib --bins --tests -- --ignored --list`.
The full lane selects the browser, dictionary, adversarial input and real
adapter cases. Parent tests launch the isolated workers.
Run individual local checks with
`scripts/cargo-test-selected.py -p CRATE --test suite -- --ignored --exact NAME`
(use `--lib` for library tests).

- Reader parity requires the [Markdown inputs below](#ooc-execution-validation).
  Orthography comparison uses `LINGREP_REAL_WORLD_CORPUS_PATH` and the shell
  dictionary. Question search uses `LINGREP_QUESTION_TEST_CORPUS` pointing to a
  prepared Soranoha author corpus.
- Proxy streaming requires `LINGREP_CADDY_BINARY`. Installed analyzer checks
  require `LINGREP_ADAPTER_WHEELS`, `LINGREP_SPACY_ADAPTER_PYTHON`, or
  `LINGREP_STANZA_ADAPTER_PYTHON` depending on the test, plus model access.
- Run capacity, RSS and provenance measurements separately. Avoid a blanket
  `--ignored` run because `durability::regenerate_fixtures` writes fixtures.

### Question search with Bombadil

Install [Bombadil](https://github.com/antithesishq/bombadil/releases/tag/v0.8.1)
and run the opt-in check in the Nix development shell.

```bash
nix develop .# --command scripts/run_question_bombadil.sh
```

Set `BOMBADIL` to an executable outside `PATH`, or `LINGREP_BIN` to an
existing `ling` build. The default scenario checks that scope edits
submit one search and that late updates from canceled searches leave
the final run, its scope, and its counts intact.

Use `--runs COUNT` for multiple independent browser runs with different action
orders. In that mode, the runner writes a numbered trace for each run in the
output directory.

Use `--superseded` to hold a cancellation response until a newer scope is
active. The trace must show that the intermediate search was never sent.

Use `--recovery` to test retry after a malformed stream update and
discard a stale inspection after a new search. The scenario also checks
that "Keep" preserves an open match until "Show latest" is selected.

Use `scripts/run_question_bombadil.sh --reproduce TRACE` in the same
shell to replay a trace at the path reported by the runner. Use the same
scenario flag, if any, before `--reproduce`.

### Soranoha corpus validation

For corpus or web changes, validate with a pinned Soranoha author archive.
Before a release, use the full corpus. For a UI change, also check the
affected view in a browser with the author corpus.

| Workflow | Archive |
|---|---|
| Web, metadata, debugger | `soranoha-Akutagawa_Ryunosuke-000879-plaintext.zip` |
| Student workflow | `soranoha-Natsume_Soseki-000148-plaintext.zip` and `soranoha-Mori_Ogai-000129-plaintext.zip` |
| Short CPU check | `soranoha-ndc-815-plaintext.zip` |
| Cross-author sample | `soranoha-ndc-6-plaintext.zip` |
| Full corpus | `soranoha-plaintext.zip` or `soranoha-tei.zip` for TEI |

[Archive pins](../scripts/soranoha-archives.sha256) ·
[Soranoha downloads](https://soranoha.org/)

```bash
cargo build -p lingrep --bin ling
archive=$(python3 scripts/soranoha_archives.py fetch --downloads target/soranoha \
  soranoha-Akutagawa_Ryunosuke-000879-plaintext.zip)
python3 scripts/check-soranoha.py target/debug/ling --archive "$archive"
```

Use `soranoha_archives.py verify PATH` for an existing download. Keep a cached
archive that matches the pin if the upstream bytes change. Use a fresh
performance baseline when switching archives.

The author check compares the first 20 complete direct and prepared records,
verifies the artifact, builds a count table, and checks NDC metadata,
frequencies, the search stream, concordance, and Japanese XLSX export.
With `--archive`, analyzer flags after `--` apply to both analysis paths.
Use Vibrato or Sudachi for the full archive and an author or NDC subset for
external analyzers. See `scripts/check-soranoha.py --help` for timeouts.

For release validation, reuse an artifact from the pinned full archive or build
one with the release binary.

```bash
cargo build --release -p lingrep --bin ling
archive=$(python3 scripts/soranoha_archives.py fetch --downloads target/soranoha \
  soranoha-plaintext.zip)
target/release/ling corpus build --input-format soranoha \
  --output target/soranoha/full.lingcorpus "$archive"
python3 scripts/check-soranoha.py target/release/ling \
  --corpus target/soranoha/full.lingcorpus
```

The full check verifies every component and scans every sentence for the count
table. Displayed rows are bounded. Report which corpus you tested and the
result. If the full release check cannot run, report it as pending.

### Matcher properties and fuzzing after parser or matcher changes

Run the matcher gate to compare complete matches against independent models
of sequence matching and dependency traversal. For prepared queries, also
check sparse token projections and compare direct and prepared match records
and summary counts across batch sizes.

```bash
./scripts/test_matcher_correctness.sh
cargo test -p lingrep-corpus --lib sparse_block_decoding
cargo test -p lingrep --test suite object_counts_and_summary_keys
```

With `cargo-fuzz` available, run the bounded fuzzing lane after parser or
matcher changes. It checks the compiler for crashes and compares noun,
verb and noun–verb matches with a direct scan.

```bash
./ci.sh --fuzz
```

## OOC Execution Validation

Use the execution and prepared-artifact checks above for parity, ordering,
bounded batches, cancellation, and publication. Use
[performance requirements](PERFORMANCE_REQUIREMENTS.md) for timing and
residency evidence. The executor's estimated residency is a separate
measurement from process RSS. For process RSS, record the GNU Time
executable, production command, input scope, redirection, exit status, wall
time, and peak RSS. Leave RSS unmeasured if GNU Time is unavailable.

Configure a dictionary before running the ignored adversarial probe. The
probe sets a 64 KiB sentence limit and checks five records at that limit
against the tokenized budget. Each variant with one extra byte must fail
before tokenization.

```bash
cargo test -p lingrep-core --test suite -- \
  execution_adversarial_probe::public_executor_bounds_adversarial_64k_records_and_rejects_64k_plus_one \
  --ignored --exact --nocapture
```

Use the ignored reader test to compare a local Markdown corpus's stored
reading sidecar with source rendering page by page. It reports counts
without printing corpus text.

```bash
LINGREP_READER_ARTIFACT=corpus.lingcorpus LINGREP_READER_SIDECAR=corpus.reading \
  LINGREP_READER_SOURCE_ROOT=corpus/ cargo test -p lingrep --test suite -- \
  document_reader::the_reader_matches_the_source_rendering_on_a_local_corpus \
  --ignored --exact --nocapture
```

## Writing Tests

Write fixture text specifically for the test. Keep source corpora, copied
passages, corpus-derived fixture records and prepared corpus outputs outside
Git. Use the pinned public downloads for real-text validation.

Use the library API for behavior inside a process. Use CLI tests for
arguments, exit status, and streams. Add integration tests to an existing
`tests/suite/` binary with a matching `mod` declaration.

- Use `lingrep_core::testing::strategies` with an explicit property or oracle.
- Use `lingrep_core::test_scale::ScaleKnob` to reach resource boundaries with
  small fixtures. In-process settings are process-wide and require an isolated
  test binary. Child processes read their `LINGREP_TEST_*` variables only in
  builds with the `testing` feature.
- Keep matcher snapshots under the corresponding compiler or integration suite.
  After a reviewed change to a catalog or to the matcher, `just repin-catalogs`
  regenerates every per-catalog snapshot; review the result with `git diff`.

### Browser tests

Use `crate::session` for cleanup, `crate::MOD` for platform shortcuts, and
`crate::resize` for viewport widths, including below 500 px. After a layout
event, wait for `two_frames` and poll any additional state that the
assertion requires. After an htmx swap, wait for `.htmx-added` to clear
before clicking a new htmx control. For a hover preview, test its dwell threshold.
