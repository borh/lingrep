#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repo_root"

if [[ $# == 1 && $1 == --smoke ]]; then
    set -- --exact \
        frequency_e2e_test::frequency_view_round_trips_its_address_and_keeps_labels_distinct \
        query_library_e2e_test::query_library_uses_real_indexeddb_and_enhanced_editor \
        sample_e2e_test::live_workbench_waits_for_composition_and_keeps_the_editor_focused \
        layout_e2e_test::exploration_preserves_the_original_search_and_applies_one_editor_change \
        frequency_e2e_test::superseded_frequency_requests_are_aborted
fi

platform=$(uname -s)
driver=${CHROMEDRIVER:-chromedriver}
if [ "$platform" = Darwin ]; then
    if ! command -v "$driver" >/dev/null; then
        echo "browser checks on macOS require Chrome and a matching ChromeDriver. Set CHROMEDRIVER to the driver executable." >&2
        exit 2
    fi
elif ! command -v chromium >/dev/null || ! command -v "$driver" >/dev/null; then
    echo "browser checks require chromium and chromedriver" >&2
    exit 2
fi

layout_log="$(mktemp)"
driver_stdout="$(mktemp)"
driver_pid=
cleanup() {
    if [ -n "$driver_pid" ]; then
        kill "$driver_pid" 2>/dev/null || true
    fi
    rm -f "$layout_log" "$driver_stdout"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

driver_port=
for _ in 1 2 3; do
    : >"$layout_log"
    TMPDIR="${TMPDIR:-/tmp}" "$driver" --port=0 --log-path="$layout_log" >"$driver_stdout" 2>&1 &
    driver_pid=$!
    for _ in $(seq 1 100); do
        driver_port=$(sed -n 's/^ChromeDriver was started successfully on port \([0-9][0-9]*\)\.$/\1/p' "$driver_stdout")
        if [ -n "$driver_port" ] || ! kill -0 "$driver_pid" 2>/dev/null; then
            break
        fi
        sleep 0.05
    done
    if [ -n "$driver_port" ] || kill -0 "$driver_pid" 2>/dev/null ||
        ! grep -qF 'Address already in use' "$driver_stdout" "$layout_log"; then
        break
    fi
    wait "$driver_pid" || true
    driver_pid=
done
if [ -z "$driver_port" ]; then
    echo "Chromedriver did not start"
    cat "$driver_stdout"
    sed -n '1,120p' "$layout_log"
    exit 1
fi

test_threads=1
if [ "$platform" = Linux ] && [ "${RUST_TEST_THREADS:-}" != 1 ]; then
    test_threads=2
    if [ "$(nproc)" -ge 4 ]; then
        test_threads=4
    fi
fi

export LINGREP_WEB_LAYOUT_CHROMEDRIVER_URL="http://127.0.0.1:$driver_port"
"$repo_root/scripts/cargo-test-selected.py" --config .cargo/test.toml --locked --workspace --test browser -- --ignored --test-threads="$test_threads" --nocapture "$@"
