#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo "usage: $0 TARGET_BRANCH" >&2
    exit 2
fi

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repo_root"
target=$(git rev-parse --verify --end-of-options "$1^{commit}")
base=$(git merge-base "$target" HEAD)

changed() {
    local status=0
    git diff --quiet "$base" HEAD -- "$@" || status=$?
    case $status in
        0) return 1 ;;
        1) return 0 ;;
        *) exit "$status" ;;
    esac
}

common=(Cargo.toml Cargo.lock rust-toolchain.toml .cargo/ flake.nix flake.lock nix/ \
    lingrep-core/ lingrep-corpus/ lingrep-cli-common/ scripts/check-merge-smoke.sh .config/wt.toml)

if changed "${common[@]}" lingrep/ lingrep-web/ patterns/ scripts/run_lingrep_web_layout_e2e.sh \
    scripts/cargo-test-selected.py scripts/run-cargo-test.py; then
    scripts/run_lingrep_web_layout_e2e.sh --smoke
fi

if changed "${common[@]}" python/lingrep/; then
    echo "Checking the installed Python wheel before merge"
    PYTHONPATH="$repo_root/python/lingrep/tests" \
        uv run --project python/lingrep --isolated --locked --all-extras --no-editable \
        python -m unittest \
        test_bindings.BindingsTest.test_generated_batch_and_projection_matches_equal_single_sentence_results \
        test_tokenizer_cli.TokenizerCliTest.test_stdin_preserves_sentence_order_and_empty_lines
fi
