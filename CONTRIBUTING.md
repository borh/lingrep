# Contributing to lingrep

lingrep uses a Nix development environment and a workspace-wide validation
script. Start from a repository checkout:

```bash
nix develop
cargo test --workspace
./ci.sh --fast
```

The workspace minimum supported Rust version is declared in `Cargo.toml`.
The Nix shells provide the matching toolchains and native dependencies; a
non-Nix setup is possible but is maintained by the person using it.

## Before changing code

Read [AGENTS.md](AGENTS.md) for the architecture, prohibited APIs, and
repository workflow. It applies to human contributors and agents.

Then read the guide for the affected boundary:

- [Matcher development](docs/fsm-development.md)
- [lingrep patterns grammar/runtime co-development](docs/pattern-language-co-development.md)
- [Performance requirements](docs/PERFORMANCE_REQUIREMENTS.md)
- [Testing](docs/testing-guide.md)
- [Development environment](docs/development-environment.md)
- [Dictionary packages](DICTIONARIES.md)

## Make a change

- Keep the change scoped to one observable outcome.
- Add a regression or characterization test for behavior changes.
- Compare complete `Match` values for matcher changes, including contexts and
  captures.
- Preserve bounded corpus processing; do not collect an entire corpus.
- Update user documentation when a public command, format, or workflow changes.
- Update `AGENTS.md` and `ling check --help` when lingrep patterns or an agent-facing
  invariant changes.

Use standard Rust formatting and Clippy:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

When editing Rust documentation, also run the focused rustdoc lane:

```bash
RUSTDOCFLAGS="-D warnings" cargo doc -p <crate> --no-deps
```

## Test at the right scope

During iteration, run the smallest test that covers the changed boundary:

```bash
cargo test -p lingrep-core --test suite -- <module-or-test-name>
cargo test -p lingrep --test suite -- <module-or-test-name>
cargo test -p lingrep-web --lib <module-or-test-name>
```

Before pushing, run:

```bash
./ci.sh --fast
```

Before finishing a branch, run the complete correctness lane:

```bash
./ci.sh --full
```

Select `./ci.sh --fuzz` only for parser/matcher fuzz evidence and
`./ci.sh --performance` only when [docs/PERFORMANCE_REQUIREMENTS.md](docs/PERFORMANCE_REQUIREMENTS.md)
requires that evidence. Inside the Nix shell, a missing tool fails the lane
rather than skipping the check.

The optional repository pre-push hook runs the fast lane:

```bash
git config core.hooksPath .githooks
```

## Performance changes

[docs/PERFORMANCE_REQUIREMENTS.md](docs/PERFORMANCE_REQUIREMENTS.md) defines every
performance target, evidence tier, and acceptance rule. Record a representative
baseline and profile before making an optimization claim. Do not copy a numeric
threshold into another guide.

## lingrep patterns language changes

lingrep patterns syntax is split between the pinned `tree-sitter-lingrep`
grammar and this repository's compiler. Follow the complete checklist in
[pattern-language-co-development.md](docs/pattern-language-co-development.md),
including the runtime lowerer, compiler-contract tests, installed CLI reference,
browser assets, and grammar pin.

## Prepare a release

Set the release version in `Cargo.toml` and the three adapter/protocol `pyproject.toml`
files. Update both adapters' `lingrep-adapter-protocol==` dependencies to the
same version. Refresh the lockfiles and the exported requirements.

```bash
cargo update --workspace
cargo update --manifest-path lingrep-core/fuzz/Cargo.toml --workspace
uv lock --project python/lingrep
uv lock --project python/spacy-adapter
uv lock --project python/stanza-adapter
python3 scripts/check-adapter-wheels.py --update-exports
```

Write `docs/release-notes/v<VERSION>.md` and commit the release changes. Run the
local release checks from that commit. Use the default shell for the full
suite, including adapters and browser tests. The release lane also audits
dependencies and checks the adapter wheels against the proposed tag.

```bash
nix develop --command ./ci.sh --release v<VERSION>
```

Run the full [Soranoha validation](docs/testing-guide.md#soranoha-corpus-validation)
before tagging the checked commit.

```bash
git tag -a v<VERSION> -m "lingrep <VERSION>"
git push --atomic origin HEAD:main v<VERSION>
```

The tag push starts the Release workflow, which runs CI for the tagged
commit alongside the release builds. Publication requires those checks and
the packaged CLI tests for each target to pass, along with filesystem
checks on Linux, macOS, and WSL.

### Python binding releases

The `lingrep` distribution inherits the Cargo workspace version. The Release
workflow builds CPython stable-ABI wheels on the four Linux and macOS targets,
checks bare-wheel tokenization with the packaged CLI and UniDic, then installs
the Arrow and Polars extras and tests their APIs and typing on Python 3.10 and
3.14. Run a manual Release workflow with publication disabled
to inspect these wheels before enabling the first PyPI release.

Configure a PyPI trusted publisher for project `lingrep`, repository
`borh/lingrep`, workflow `release.yml`, and GitHub environment `pypi`.
Use a pending publisher for the first release of a new PyPI project. After
verifying the wheel runs, set the GitHub repository variable
`LINGREP_PYPI_ENABLED` to `true`. Subsequent successful release publications
upload the tested binding wheels through OIDC. The adapter distributions are
separate GitHub release assets.

## Commits

Use a short imperative subject that states the outcome, for example:

```text
fix(corpus): reject mismatched analyzer identity
docs(cli): describe each command in the default help
```

Keep unrelated local changes out of the commit.
