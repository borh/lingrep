# Development environment

The supported development environment is the repository's Nix flake. It
provides Rust, native build dependencies, dictionaries, JavaScript tooling,
ChromeDriver, and the utilities used by repository scripts. It also provides
Chromium on Linux.

## Start a shell

```bash
nix develop
```

The default shell uses the Rust toolchain that `rust-toolchain.toml` pins,
which is also the toolchain that CI, release, and Nix package builds use;
rustup reads the same file outside Nix. The workspace `rust-version` is the
pin's minor version. A commit that updates the pin also raises `rust-version`
and fixes any new compiler or Clippy warnings that the updated toolchain
reports. Choose the shell for your task:

| Shell | Purpose |
| --- | --- |
| `nix develop` | Daily development and repository gates, on the pinned toolchain |
| `nix develop .#nightly` | Sanitizer fuzzing (`LINGREP_FUZZ_SANITIZER=address`) |
| `nix develop .#stable` | The newest stable in the locked `rust-overlay` |
| `nix develop .#ci` | Pinned toolchain and dependencies for `./ci.sh --fast` |
| `nix develop .#ci-browser` | `.#ci` plus Chromium and ChromeDriver on Linux (used by Linux CI) |
| `nix develop .#packaged` | User workflows: the default shell plus the packaged `ling` and `lingrep-web` on `PATH` |
| `nix develop .#verification` | Opt-in Kani and Verus proofs on x86-64 Linux |

`.#ci` omits Chromium and ChromeDriver, `perf`, `gdb`, `valgrind`, ROCm, and
the Sudachi Small and Full dictionaries. Use the default shell for the full
test lane, profiling, and browser checks.

The verification shell supplies each verifier's pinned compiler. Run the
[Kani corpus proofs](testing-guide.md#kani-prepared-corpus-proofs) or verify a
standalone Verus file with `nix develop .#verification --command verus path/to/proof.rs`.

## Build and run

Inside the shell:

```bash
cargo build --workspace
cargo build -p lingrep --release
cargo run -p lingrep -- --help
```

Use the packaged application when validating Nix output, installed completions,
or generated manual pages:

```bash
nix run .#lingrep -- --help
nix build .#lingrep
./result/bin/ling --help
```

`nix run .#lingrep-web -- --help` exercises the separately packaged browser
application.

### Build a portable macOS archive

On Apple silicon with Xcode Command Line Tools installed, run:

```bash
nix run .#darwin-release
```

The command uses the pinned Rust toolchain with Apple's SDK and linker. It
checks that the binary links only to macOS system libraries before writing
the archive to `target/darwin-package/`.

## Python bindings with uv

From the repository root, enter `nix develop`. Build the CLI for the tests
that exercise `Ling.search`, then switch to the bindings project:

```bash
cargo build -p lingrep --bin ling
export PATH="$PWD/target/debug:$PATH"
cd python/lingrep
uv sync --locked --all-extras
uv run --locked --all-extras lingrep tokenize '猫が眠る。'
uv run --locked --all-extras python -m unittest discover -s tests
uv run --locked --all-extras mypy --strict python/lingrep tests/typing_usage.py tests/typing_polars.py
```

`uv sync` installs the bindings in editable mode in `python/lingrep/.venv`.
Python edits take effect on the next invocation. Changes to the native bindings
or their workspace Rust dependencies trigger a rebuild on the next `uv run`.
`--all-extras` includes Arrow and Polars. The spaCy and Stanza adapter projects
have separate lockfiles and environments for their model tests. After changing
bindings dependencies or the workspace version, run `uv lock` in
`python/lingrep` and commit the updated lockfile.

## Dictionaries

`nix develop` exports `LINGREP_DICTIONARY_PATH` for the default CWJ dictionary.
Build or select another supported UniDic variant as described in
[DICTIONARIES.md](../DICTIONARIES.md).

```bash
dict_root="$(nix build .#vibrato-dictionaries --no-link --print-out-paths)"
export LINGREP_DICTIONARY_PATH="$dict_root/share/vibrato/unidic-cwj-202512.dic"
```

Direct corpus commands require a dictionary. Prepared `.lingcorpus` artifacts
already contain analyzed tokens and reject a dictionary override.

## Run the GiNZA command line on a GPU

`python/spacy-adapter/bin/ginza-gpu <rocm|cuda> <ginza arguments>` runs the
stock GiNZA command line on an AMD or NVIDIA GPU. Both backends have been
verified against CPU output. The `lingrep-spacy-adapter` adapter initializes
the GPU libraries itself and does not require this launcher.

1. Select `rocm` for AMD or `cuda` for NVIDIA and sync its extra into a
   separate environment. The GPU and CPU extras select different Torch builds
   and cannot be installed together:

   ```bash
   backend=rocm
   gpu_env=/path/to/venv-gpu
   UV_PROJECT_ENVIRONMENT="$gpu_env" \
     uv sync --project python/spacy-adapter --frozen \
     --extra "$backend" --extra spacy --extra ginza
   ```

   Add `--extra electra` or `--extra bert-large` for GiNZA's transformer models.

2. Run the launcher inside `nix develop`, which supplies `hipcc` for ROCm
   kernel compilation, and select the device with GiNZA's `-g` flag:

   For CUDA on NixOS, include the installed NVIDIA driver in the library
   search path before running the launcher:

   ```bash
   export LD_LIBRARY_PATH=/run/opengl-driver/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
   ```

   ```bash
   nix develop -c "$gpu_env/bin/python" \
     python/spacy-adapter/bin/ginza-gpu "$backend" \
     -g 0 -d -c print -f conllu sentences.txt > sentences.conllu
   ```

`LINGREP_SPACY_RUN_CUDA=1 scripts/check-spacy-adapter.sh full` compares the
launcher's complete CoNLL-U output with CPU execution on a Japanese fixture.
For ROCm, set `LINGREP_SPACY_RUN_ROCM=1` and
`LINGREP_SPACY_GINZA_MODEL=ja_ginza`; that lane also checks the Rust-owned
adapter's CPU/GPU parity. On Apple Silicon, `LINGREP_SPACY_RUN_MPS=1` with
`LINGREP_SPACY_GINZA_MODEL=ja_ginza_bert_large` and
`LINGREP_SPACY_MODEL_EXTRA=bert-large` runs the adapter on the `mps` backend;
it downloads the model weights and does not compare the output with CPU
execution.

Two ROCm failures have a known cause. `ValueError: Cannot use GPU, CuPy is not
installed` means CuPy was imported before Torch: the ROCm CuPy wheel loads its
HIP runtime from libraries bundled with the Torch wheel, and thinc probes CuPy
once at import time, so plain `ginza -g 0` fails. spaCy error E050 (`You need to install "ja-ginza"`) with `ja-ginza`
installed means CuPy could not find `hipcc`; re-run under `nix develop`.

## Test and validate

Use focused tests while iterating:

```bash
cargo test -p lingrep-core --test suite -- <module-or-test-name>
cargo test -p lingrep --test suite -- <module-or-test-name>
cargo test -p lingrep-web --lib <module-or-test-name>
```

The repository validation lanes are:

```bash
./ci.sh --fast         # routine and pre-push correctness
./ci.sh --full         # complete branch-finish correctness
./ci.sh --fuzz         # bounded parser/matcher fuzz smoke
./ci.sh --performance  # selected performance evidence
```

Bare `./ci.sh` is the same as `--full`.

When changing public Rust documentation, run the relevant rustdoc lane too:

```bash
RUSTDOCFLAGS="-D warnings" cargo doc -p <crate> --no-deps
```

## Debug Linux test flakes with RewindVM

RewindVM runs a single Rust test under different thread schedules and records
the runs for replay. On x86-64 Linux with KVM access, extract the Linux release
archive and add its `bin` directory to `PATH`. Run `rewind doctor` to check the
setup. [RewindVM v0.18.0 release](https://github.com/fzakaria/rewindvm/releases/tag/v0.18.0)

From the development shell, pass a package, a Cargo test target (`--lib` or
`--test TARGET`), and the full test name. This example runs a cancellation
test whose child process is a Python script.

```bash
test_name=handlers::live_summary::tests::a_dropped_summary_request_kills_its_child_and_frees_the_scan_permit
scripts/rewind-test.py -p lingrep-web --lib --python "$test_name"
```

The script builds the test and copies its runtime into a VM image. Use
`--python` for fixtures that invoke Python. Pass `--include PATH` for each
fixture file or directory, and pass `--env KEY=VALUE` for each environment
variable that the guest test requires. Included fixtures are copied into the
guest at their original absolute paths.

If a schedule fails, pass the reported run ID to `rewind replay RUN_ID` to
reproduce the recorded execution or to `rewind events RUN_ID` to inspect its
trace. Use `--schedules` to set the number of schedules that the script runs.

## Web development

SQLx query macros compile against the committed `.sqlx` metadata; ordinary
builds do not require a live database. Refresh the browser's lingrep patterns
assets only when the pinned grammar changes:

```bash
scripts/refresh-pattern-web-assets.sh
```

Write browser modules in strict TypeScript under `lingrep-web/browser/`.
The default `ling` build includes the web server and requires `tsc` on `PATH`.
The Nix shell supplies TypeScript. Cargo compiles the modules into its build
directory and embeds them in the binary. The vendored CodeMirror bundle has
its own [build procedure](../lingrep-web/editor/README.md).

For standalone Node tests, compile into the ignored asset directories first.
Use `--watch` during development.

```bash
tsc --project lingrep-web/browser
node --test lingrep-web/js-tests/*.test.mjs lingrep-web/question-ui/*.test.mjs
scripts/run_lingrep_web_layout_e2e.sh
```

Run the layout tests inside `nix develop`. On Linux, the shell provides
Chromium and ChromeDriver. On macOS, install Chrome in `/Applications`.
The runner checks `PATH` and then `~/Library/Caches/lingrep/chromedriver/<major>`
for a driver matching Chrome's major version. Set `CHROMEDRIVER` to select a
specific executable instead.
[ChromeDriver version selection](https://developer.chrome.com/docs/chromedriver/downloads/version-selection)

Tests that require WebDriver are marked `#[ignore]` by default. The layout
runner starts ChromeDriver and runs those tests.
The runner uses four browser test threads on Linux when at least four CPUs are
available, two on smaller Linux hosts, and one on macOS. Set
`RUST_TEST_THREADS=1` for serial execution.

## Performance work

Read [PERFORMANCE_REQUIREMENTS.md](PERFORMANCE_REQUIREMENTS.md) before changing
a performance-sensitive path. It specifies the measurement tiers, targets, and
campaign workflow.
