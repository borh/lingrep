#!/usr/bin/env bash
# scripts/check-test-consolidation.sh — verify consolidated Cargo test suites.
#
# Cargo auto-discovers top-level `tests/*.rs`, but compiles files under
# `tests/<target>/` only when `main.rs` declares them with `mod`. This script
# fails on undeclared suite files, missing declared modules, non-conforming
# `bench-instrumentation` test names, and unlisted standalone `tests/*.rs`.
set -euo pipefail

# Resolve the checkout from BASH_SOURCE[0]; `git rev-parse --show-toplevel`
# would target the caller's working directory instead of a worktree copy.
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Every consolidated suite: a directory holding main.rs plus one module per file.
SUITES=(
    lingrep-core/tests/suite
    lingrep-cli-common/tests/suite
    lingrep-corpus/tests/suite
    lingrep/tests/suite
    lingrep-web/tests/suite
    lingrep-web/tests/browser
)

status=0

for dir in "${SUITES[@]}"; do
    main="$dir/main.rs"
    if [ ! -f "$main" ]; then
        echo "error: $main does not exist — is SUITES out of date?" >&2
        status=1
        continue
    fi

    # Strip the directory prefix with sed because BSD/macOS find lacks -printf.
    files="$(find "$dir" -maxdepth 1 -name '*.rs' \
        | sed 's|.*/||; s|\.rs$||' | grep -vx main | sort)"

    # Sibling directories pulled in with #[path] have no local file in $dir.
    mods="$(grep -oE '^[[:space:]]*(pub )?mod [a-z_0-9]+' "$main" \
        | sed -E 's/.*mod //' | sort -u)"

    undeclared="$(comm -23 <(printf '%s\n' "$files") <(printf '%s\n' "$mods"))"
    if [ -n "$undeclared" ]; then
        status=1
        echo "error: $dir has .rs files that $main never declares." >&2
        echo "       Their tests are not compiled or run:" >&2
        printf '         %s.rs\n' $undeclared >&2
        echo "       Add a 'mod <name>;' line to $main for each." >&2
    fi

    for m in $mods; do
        [ -f "$dir/$m.rs" ] && continue
        [ -d "$dir/$m" ] && continue
        grep -qE "^#\[path *= *\"[^\"]*\"\]" "$main" && grep -qE "path *= *\"[^\"]*/$m(/mod)?\.rs\"" "$main" && continue
        status=1
        echo "error: $main declares 'mod $m' but $dir/$m.rs does not exist" >&2
    done
done

# ci.sh selects bench-instrumentation tests by the name filter `::instrumentation_`.
unselected="$(find lingrep-core/src lingrep/tests/suite -name '*.rs' -print0 | xargs -0 awk '
    FNR == 1 { gated = 0; test = 0 }
    /#\[cfg\(feature = "bench-instrumentation"\)\]/ { gated = FNR }
    /#\[test\]/ { test = (gated && FNR - gated <= 2) }
    /^[[:space:]]*(pub )?fn / {
        if (test && $0 !~ /fn instrumentation_/) print FILENAME ":" FNR ": " $0
        gated = 0; test = 0
    }
')"
if [ -n "$unselected" ]; then
    status=1
    echo "error: tests gated on bench-instrumentation must be named instrumentation_*," >&2
    echo "       or the screen lane in ci.sh does not run them:" >&2
    printf '%s\n' "$unselected" >&2
fi

# Standalone top-level `tests/*.rs` targets in consolidated crates require an
# entry here with a process-isolation reason (advisory file locks, fd table,
# fixed ports, env vars, cwd, signal handlers, PID), a measured property (RSS,
# mmap residency, wall-clock), or a --release-only gate.
declare -A ALLOWED_STANDALONE=(
    [lingrep-core/tests/external_process_contract.rs]="observes child PIDs, process groups, signals, pipes, and fixed wall-clock grace"
    [lingrep-web/tests/cli.rs]="trycmd harness; owns its own binary by design"
    [lingrep-web/tests/compound_derivation_bounds.rs]="lowers process-wide compound-derivation limits through lingrep_core::test_scale"
)

for dir in "${SUITES[@]}"; do
    crate_tests="$(dirname "$dir")"
    for f in "$crate_tests"/*.rs; do
        [ -e "$f" ] || continue
        if [ -z "${ALLOWED_STANDALONE[$f]:-}" ]; then
            status=1
            echo "error: $f is a standalone test target in a consolidated crate." >&2
            echo "       It builds and links its own binary, undoing the consolidation." >&2
            echo "       Either move it to $dir/ and add a 'mod' line to $dir/main.rs," >&2
            echo "       or, if it genuinely observes process-scoped state, add it to" >&2
            echo "       ALLOWED_STANDALONE in $0 with the reason." >&2
        fi
    done
done

if [ "$status" -eq 0 ]; then
    echo "✓ consolidated test suites declare every source file"
    echo "✓ no unlisted standalone test targets in consolidated crates"
fi

exit "$status"
