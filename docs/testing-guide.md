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
field lists, and invalid match or capture widths. A missing runtime field
drops the whole key and increments `records_unkeyed`.

### Kani prepared-corpus proofs

Run from the workspace root on x86-64 Linux.

```bash
nix develop .#verification --command cargo kani -p lingrep-corpus
```

The proofs check location lookup and slicing, and canonical location and token
directory entries. For a new proof, compare production code with an independent
specification over the stated input domain. Use wider arithmetic to check
overflow. Keep structural tests for mappings, layout, and checksums.

## Pre-Commit Validation

`./ci.sh --fast` runs the pre-push checks, including documentation and the
feature-gated screen lane. `./ci.sh --full` adds the complete integration,
adapter, and browser suites. Use `--fuzz` and `--performance` separately.
See [development environment](development-environment.md) for browser setup.

Reproduce the web test file limit with
`cargo test --config .cargo/test.toml -p lingrep-web`. For serial diagnosis
of the CLI suite, set `RUST_TEST_THREADS=1`.

Worktrunk runs browser and installed-wheel smoke checks when relevant paths
change. For a direct Git merge, run the same check on the committed branch.

```bash
nix develop --command scripts/check-merge-smoke.sh main
```

### Question search with Bombadil

Install [Bombadil](https://github.com/antithesishq/bombadil/releases/tag/v0.8.1)
and run the opt-in check in the Nix development shell.

```bash
nix develop .# --command scripts/run_question_bombadil.sh
```

Set `BOMBADIL` to an executable outside `PATH`, or `LINGREP_BIN` to an
existing `ling` build. The runner serves a synthetic corpus on loopback
and buffers real search updates in the browser. It checks that an explicit
Search or a burst of scope edits produces one request for the intended scope.
After cancelling the middle search, it varies the order of late callbacks and
switches between the live and comparison views while the third search runs.
The trace must show both callbacks, both views, and the completed final result.
The oracle checks the run labels, scopes, and match counts against the fixture.

Use `--runs COUNT` for multiple independent browser runs with different action
orders. In that mode, each run gets a numbered trace in the output directory.

Use `--superseded` to hold a cancellation response until a newer scope is
active. The trace must show that the intermediate search was never sent.

Use `--recovery` to deliver a malformed stream update, retry the failed
search, and start a new search while a token inspection is pending. The check
verifies that the previous results remain available after the failure and
that only the current match can open the inspector after the new search. It
also checks that Keep preserves an already-open match until Show latest is used.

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

Run the matcher properties to check invariants over generated inputs. After
parser or matcher changes, run the bounded fuzzing lane for crash-safety
when `cargo-fuzz` is available.

```bash
cargo test -p lingrep-core --test suite -- matcher_property_tests::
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
probe checks five 64 KiB records against the tokenized budget and verifies
that each 64 KiB + 1 variant fails before tokenization.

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
- Keep matcher snapshots under the compiler or integration suite that owns them.
  After a reviewed change to a catalog or to the matcher, `just repin-catalogs`
  regenerates every per-catalog snapshot; review the result with `git diff`.

### Browser tests

Use `crate::session` for cleanup, `crate::MOD` for platform shortcuts, and
`crate::resize` for viewport widths, including below 500 px. After a layout
event, wait for `two_frames` and poll any additional state that the
assertion requires. After an htmx swap, wait for `.htmx-added` to clear
before clicking a new htmx control. For a hover preview, test its dwell threshold.
