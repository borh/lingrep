# Workspace Clippy lint policy

The lint policy is `[workspace.lints.clippy]` in the root `Cargo.toml`; every
member crate opts in with `[lints] workspace = true`. `clippy.toml` holds the
test allowances and thresholds. Test, benchmark and example files outside inline
`#[cfg(test)]` modules use a per-file exemption; see
[Test-target exemption](#test-target-exemption).

## The `deny` set is not a panic-free guarantee

The `deny` entries in [Cargo.toml](../Cargo.toml) fail a bare `cargo clippy`,
independently of CI's `-D warnings`.

A production site that triggers a denied lint carries an `#[expect]` attribute
with a `reason` stating the invariant.

Production code can still panic on indexing and slicing (`indexing_slicing`),
arithmetic overflow and division by zero (`arithmetic_side_effects`),
`.expect()` (`expect_used`), and macros outside the workspace, because none of
these is denied.

Default-on Clippy lints are not listed in `Cargo.toml`: they keep Clippy's
level, and CI's `-D warnings` turns their warnings into errors. Do not add
`= "allow"` for a default-on lint, because that lowers its enforcement.

## The `allow` entries

| Lint | Reason for `allow` |
|---|---|
| `expect_used` | Production `.expect("msg")` states an invariant in constructors and accessors that do not return `Result`, so `?` does not apply. Denying it would require an `#[expect(reason = "X")]` beside every `.expect("X")`. |
| `get_unwrap` | Every `.get(i).unwrap()` already triggers `unwrap_used`, and the suggested fix, indexing, still panics. |
| `unwrap_in_result` | Also fires on `.expect()`, which conflicts with `expect_used = "allow"`; the `.unwrap()` case is covered by `unwrap_used`. |

These three lints are default-off `restriction` lints; the entries record the
decision where the rule is configured.

`.unwrap()` is denied and `.expect("msg")` is allowed, although both panic. Do
not convert `.unwrap()` to `.expect("msg")` only to satisfy `unwrap_used`.

### Pedantic allow-list

The allow-list overrides `pedantic = deny` for two kinds of lint, both listed
in `Cargo.toml`:

- policy overrides that stay allowed even when the code is clean:
  `must_use_candidate`, `missing_errors_doc`, `missing_panics_doc`,
  `needless_pass_by_value`, `similar_names`, `float_cmp`, `cast_sign_loss`,
  `invalid_upcast_comparisons`, `large_futures`,
  `iter_not_returning_iterator`, `expl_impl_clone_on_copy`;
- lints with existing findings that have not been fixed.

If you remove an entry, `pedantic = deny` fails on every existing site. To move
a lint from the allow-list to `deny`, fix every site (`cargo clippy --fix` for
machine-applicable suggestions, then `cargo fmt` and the affected tests) and
delete its `allow` line in the same commit. Do not delete a policy override
simply because it has zero findings.

Lints are checked on the toolchain pinned in `rust-toolchain.toml`. An entry for
a lint that this toolchain does not recognize fails as `unknown_lints`.

## No `warn` level in `Cargo.toml`

With CI's `-D warnings`, a `warn` entry behaves as `deny` in CI but not locally.
`[workspace.lints.clippy]` in `Cargo.toml` therefore lists each lint as `deny`
or `allow` only. To change a lint to `deny`, fix its sites and change its level
in the same commit.

## Test-target exemption

The `allow-*-in-tests` keys in `clippy.toml` exempt inline `#[cfg(test)]`
modules in `src/`. They do not exempt integration tests (`tests/`), benchmarks
(`benches/`), or examples (`examples/`).

Each file in those directories that triggers a denied lint starts with a
combined `#![allow(clippy::string_slice, clippy::panic, …, clippy::unwrap_used)]`.
Only files that trigger a denied lint carry the header. If a change adds a bare
`.unwrap()`, `panic!`, `unreachable!`, or `&s[a..b]` to a test, benchmark, or
example file without the header, CI fails. Add allowances for the triggered
lints to the file header, or use a non-panicking form. `.expect("msg")`
requires no header.

## Lints absent from `Cargo.toml`

The `nursery` group is denied with an allow-list, like `pedantic`. Its lints
change between Clippy releases, so a toolchain update can add findings; the
commit that updates the pin fixes them or adds their `allow` lines.

A default-off `restriction` lint is listed as `deny` only when it has no
findings. Lints left out because they have findings include
`indexing_slicing`, `arithmetic_side_effects`, `as_conversions`,
`allow_attributes`, and `allow_attributes_without_reason`. Fix all findings for
a restriction lint before adding it as `deny`.

The `undocumented_unsafe_blocks` lint requires safety comments on unsafe blocks
and implementations in production and test targets. For mapped files, identify
the contract that keeps the backing bytes immutable for the lifetime of the
mapping.

`[workspace.lints.rust]` denies the default-allow rustc lints that have no
findings. `[workspace.lints.cargo]` denies unused package and workspace
dependencies separately from Clippy's `-D warnings`.

## Enforcement and toolchains

The `fast` job runs Clippy on all targets with all features and on workspace
libraries and binaries with default features disabled. Both passes use the
toolchain that `rust-toolchain.toml` pins. Run the same command locally.

```bash
nix develop .#ci -c ./ci.sh --fast
```

`.githooks/pre-push` runs the same lane through the default shell, which uses
the same toolchain, as does the `macos` CI job's Clippy with `-D warnings`.
`.#stable` is a compatibility shell for checking that the code builds on the
newest stable in the locked `rust-overlay`.
