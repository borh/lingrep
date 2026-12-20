#!/usr/bin/env bash

set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
if [[ ! -x "$repo_root/ci.sh" ]]; then
    echo "ci.sh must remain directly executable" >&2
    exit 1
fi
temporary=$(mktemp -d)
cleanup() {
    local status=$?
    if [[ $status -ne 0 ]]; then
        cat "$temporary/stdout.log" "$temporary/stderr.log" >&2
    fi
    rm -rf "$temporary"
    exit "$status"
}
trap cleanup EXIT

mkdir -p "$temporary/bin" "$temporary/scripts/test" "$temporary/inputs"
cp "$repo_root/ci.sh" "$temporary/ci.sh"
chmod +x "$temporary/ci.sh"

make_script_stub() {
    local name=$1
    cat >"$temporary/scripts/$name" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
name=${0##*/}
printf 'script:%s\n' "$name" >>"$LINGREP_CI_TEST_LOG"
if [[ $# -gt 0 ]]; then
    printf 'script-args:%s %s\n' "$name" "$*" >>"$LINGREP_CI_TEST_LOG"
fi
if [[ $name == check-*-adapter.sh && ${1:-} == full && -n ${LINGREP_CI_ADAPTER_BARRIER:-} ]]; then
    trap 'printf "adapter-terminated:%s\n" "$name" >>"$LINGREP_CI_TEST_LOG"; exit 143' TERM
    touch "$LINGREP_CI_ADAPTER_BARRIER/$name"
    deadline=$((SECONDS + 10))
    until [[ -f $LINGREP_CI_ADAPTER_BARRIER/check-spacy-adapter.sh &&
             -f $LINGREP_CI_ADAPTER_BARRIER/check-stanza-adapter.sh &&
             ! -f $LINGREP_CI_ADAPTER_BARRIER/hold ]]; do
        [[ $SECONDS -lt $deadline ]] || exit 43
        sleep 0.01
    done
fi
if [[ ${LINGREP_CI_FAIL_STEP:-} == "$name" || ${LINGREP_CI_FAIL_STEP:-} == "$name $*" ]]; then
    exit 42
fi
EOF
    chmod +x "$temporary/scripts/$name"
}

for script in "$repo_root"/scripts/*.sh "$repo_root"/scripts/*.py "$repo_root"/scripts/test/*.sh; do
    make_script_stub "${script#"$repo_root/scripts/"}"
done

for command_name in uv python python3 nix tsc cargo node; do
    cat >"$temporary/bin/$command_name" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
name=${0##*/}
printf '%s:%s\n' "$name" "$*" >>"$LINGREP_CI_TEST_LOG"
if [[ $name == python3 ]]; then
    printf 'warmup-estimator:%s\n' "${LINGREP_PERF_TEST_BIN:-missing}" >>"$LINGREP_CI_TEST_LOG"
fi
if [[ ${LINGREP_CI_FAIL_STEP:-} == "$name:$*" ]]; then
    exit 42
fi
if [[ $name == cargo && ${1:-} == metadata ]]; then
    printf '%s\n' '{"packages":[]}'
fi
EOF
    chmod +x "$temporary/bin/$command_name"
done

cat >"$temporary/bin/jq" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'jq:%s\n' "$*" >>"$LINGREP_CI_TEST_LOG"
cat >/dev/null
if [[ ${1:-} == -r ]]; then
    printf '%s\n' archived_campaigns additional_perf_suite
    exit 0
fi
exit 1
EOF

for command_name in chromium chromedriver cargo-fuzz; do
    cat >"$temporary/bin/$command_name" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
    chmod +x "$temporary/bin/$command_name"
done
chmod +x "$temporary/bin/jq"

touch "$temporary/inputs/corpus.jsonl" "$temporary/inputs/patterns.lx"

export PATH="$temporary/bin:$PATH"
unset CARGO_TARGET_DIR CHROMEDRIVER
export LINGREP_CI_TEST_LOG="$temporary/invocations.log"
export LINGREP_DICTIONARY_PATH="$temporary/inputs/dictionary.dic.zst"
export LINGREP_REAL_CORPUS_PATH="$temporary/inputs/corpus.jsonl"
export LINGREP_REAL_PATTERNS_PATH="$temporary/inputs/patterns.lx"

run_mode() {
    : >"$LINGREP_CI_TEST_LOG"
    (cd "$temporary" && "$temporary/ci.sh" "$@") \
        >"$temporary/stdout.log" 2>"$temporary/stderr.log"
}

assert_has() {
    grep -Fx -- "$1" "$LINGREP_CI_TEST_LOG" >/dev/null || {
        echo "missing invocation: $1" >&2
        return 1
    }
}

assert_lacks_prefix() {
    if grep -F -- "$1" "$LINGREP_CI_TEST_LOG" >/dev/null; then
        echo "unexpected invocation containing: $1" >&2
        cat "$LINGREP_CI_TEST_LOG" >&2
        exit 1
    fi
}

screen_test_command='cargo:test -p lingrep-core -p lingrep-perf --features lingrep-perf/screen --lib --bins --test archived_campaigns --test additional_perf_suite --config target."cfg(all())".runner=["scripts/cargo-test-selected.py","--screen"] --quiet'
screen_doctest_command='cargo:test -p lingrep-core -p lingrep-perf --features lingrep-perf/screen --doc --quiet'
workspace_test_command='cargo:test --config .cargo/test.toml --workspace --lib --bins --tests --example measure_spacy_process --locked --quiet'

full_test_command="$workspace_test_command --bench prepared_tokens"

assert_instrumentation_contract() {
    assert_has "$screen_test_command"
    assert_has "$screen_doctest_command"
    assert_lacks_prefix "cargo:test -p lingrep-perf --features screen"
    assert_lacks_prefix "script-args:cargo-test-selected.py -p lingrep-core"
}

assert_full_contract() {
    assert_instrumentation_contract
    assert_has "python:scripts/check-adapter-wheels.py${1:-}"
    assert_has "cargo:build -p lingrep-perf --bin lingrep-perf --quiet"
    assert_has "warmup-estimator:$temporary/target/debug/lingrep-perf"
    [[ $(grep -Fxc "python3:-m unittest scripts/test/test_perf_measure.py" "$LINGREP_CI_TEST_LOG") -eq 1 ]]
    assert_has "script-args:cargo-test-selected.py --config .cargo/test.toml --locked --workspace --test suite -- --ignored sudachi_contract::"
    assert_has "script-args:cargo-test-selected.py --config .cargo/test.toml --locked --workspace --lib -- --ignored --exact provenance::candidate_tests::canonical_sudachi_batches_round_trip_through_candidate_provenance"
    assert_has "script-args:check-spacy-adapter.sh full"
    assert_has "script-args:check-stanza-adapter.sh full"
    assert_lacks_prefix "script-args:check-stanza-adapter.sh static"
    assert_lacks_prefix "cargo:build -p lingrep --bin ling"
    [[ $(grep -Fxc "$full_test_command" "$LINGREP_CI_TEST_LOG") -eq 1 ]]
    assert_has "script:run_lingrep_web_layout_e2e.sh"
    assert_lacks_prefix "script:test_matcher_correctness.sh"
    assert_has "script:check-live-launchers.py"
    assert_lacks_prefix "cargo:test --release -p lingrep-corpus --bench prepared_tokens"
    assert_has "cargo:doc --no-deps"
    assert_lacks_prefix "script:run_fuzz_smoke.sh"
    assert_lacks_prefix "cargo:bench "
}

run_mode
assert_full_contract

mkdir "$temporary/adapter-barrier"
LINGREP_CI_ADAPTER_BARRIER="$temporary/adapter-barrier" run_mode --full
assert_full_contract

CARGO_TARGET_DIR="build cache" run_mode --full
assert_has "warmup-estimator:$temporary/build cache/debug/lingrep-perf"

CARGO_TARGET_DIR="$temporary/absolute cache" run_mode --fast
assert_has "warmup-estimator:$temporary/absolute cache/debug/lingrep-perf"

assert_bad_args() {
    if run_mode "$@"; then
        echo "unexpectedly accepted $*" >&2
        exit 1
    else
        [[ $? -eq 2 ]]
    fi
    [[ ! -s "$LINGREP_CI_TEST_LOG" ]]
    grep -F "usage:" "$temporary/stderr.log" >/dev/null
}
assert_bad_args --quick
assert_bad_args --unknown
assert_bad_args --fast extra

run_mode --fast
assert_instrumentation_contract
assert_has "python:scripts/check-adapter-wheels.py"
assert_has "script:check-build-env.sh"
assert_lacks_prefix "nix:run .#dependency-audit"
assert_has "script:test_ci_modes.sh"
assert_has "script:test_fuzz_smoke.sh"
assert_has "cargo:fmt --check --all"
assert_has "cargo:clippy --locked --workspace --all-targets --all-features -- -D warnings"
assert_has "cargo:clippy --locked --workspace --lib --bins --no-default-features -- -D warnings"
assert_has "cargo:test --config .cargo/test.toml --workspace --lib --bins --example measure_spacy_process --quiet"
assert_has "cargo:test --config .cargo/test.toml -p lingrep-core --test suite --locked --quiet"
assert_has "script-args:check-stanza-adapter.sh static"
assert_lacks_prefix "script-args:check-stanza-adapter.sh full"
assert_has "tsc:--project lingrep-web/browser"
assert_has "node:--test lingrep-web/js-tests/*.test.mjs lingrep-web/question-ui/*.test.mjs"
assert_has "cargo:test --workspace --doc"
assert_lacks_prefix "$workspace_test_command"
assert_lacks_prefix "cargo:test --config .cargo/test.toml --workspace --tests"
assert_lacks_prefix "script:run_lingrep_web_layout_e2e.sh"
assert_lacks_prefix "script:run_fuzz_smoke.sh"
assert_lacks_prefix "cargo:bench "

assert_step_failure() {
    local step=$1
    shift
    if LINGREP_CI_FAIL_STEP="$step" run_mode "$@"; then
        echo "failure at $step did not stop $*" >&2
        exit 1
    else
        [[ $? -eq 42 ]]
    fi
    if grep -Fq "CI lane passed" "$temporary/stdout.log"; then
        echo "failed lane reported success at $step" >&2
        exit 1
    fi
}

assert_step_failure test_fuzz_smoke.sh --fast
assert_has "script:test_fuzz_smoke.sh"
assert_lacks_prefix "cargo:build "

mkdir -p "$temporary/docs/release-notes"
printf '# Release 1.2.3\n' >"$temporary/docs/release-notes/v1.2.3.md"
run_mode --release v1.2.3
[[ $(head -n 1 "$LINGREP_CI_TEST_LOG") == 'nix:run .#dependency-audit' ]]
assert_full_contract " --tag v1.2.3"
assert_has "script-args:audit-python.sh --release"
assert_step_failure 'audit-python.sh --release' --release v1.2.3

assert_step_failure "$full_test_command" --release v1.2.3
assert_lacks_prefix "cargo:test --workspace --doc"

run_mode --workspace-tests
[[ $(cat "$LINGREP_CI_TEST_LOG") == "$workspace_test_command" ]]

assert_step_failure 'nix:run .#dependency-audit' --release v1.2.3
[[ $(cat "$LINGREP_CI_TEST_LOG") == 'nix:run .#dependency-audit' ]]

if run_mode --release v1.2.4; then
    echo "release checks must require notes for the proposed tag" >&2
    exit 1
fi
grep -F "docs/release-notes/v1.2.4.md is missing or empty" "$temporary/stderr.log" >/dev/null
[[ ! -s "$LINGREP_CI_TEST_LOG" ]]

run_mode --fuzz
assert_has "script:check-build-env.sh"
assert_has "script:run_fuzz_smoke.sh"
[[ $(wc -l <"$LINGREP_CI_TEST_LOG") -eq 2 ]]

(unset LINGREP_REAL_CORPUS_PATH LINGREP_REAL_PATTERNS_PATH; run_mode --performance)
assert_has "script:check-build-env.sh"
assert_has "cargo:bench -p lingrep-corpus --bench prepared_tokens"
assert_has "cargo:bench -p lingrep-core --bench fsm_performance"
assert_has "cargo:bench -p lingrep-core --bench corpus_discovery"
assert_has "script:measure_sentence_final_profile.sh"
[[ $(wc -l <"$LINGREP_CI_TEST_LOG") -eq 5 ]]

for failure in \
    'python:scripts/check-adapter-wheels.py' \
    'cargo:build -p lingrep-perf --bin lingrep-perf --quiet' \
    check-test-consolidation.sh \
    cargo-test-selected.py \
    'cargo:fmt --check --all' \
    "$full_test_command" \
    "$screen_test_command" \
    "$screen_doctest_command" \
    check-live-launchers.py
do
    assert_step_failure "$failure" --full
    assert_lacks_prefix "cargo:doc "
done

for adapter in spacy stanza; do
    assert_step_failure "check-$adapter-adapter.sh full" --full
    assert_has "script-args:check-spacy-adapter.sh full"
    assert_has "script-args:check-stanza-adapter.sh full"
    assert_lacks_prefix "-p test_interop.py"
done

mkdir "$temporary/adapter-cancellation"
touch "$temporary/adapter-cancellation/hold"
: >"$LINGREP_CI_TEST_LOG"
LINGREP_CI_ADAPTER_BARRIER="$temporary/adapter-cancellation" "$temporary/ci.sh" --full \
    >"$temporary/stdout.log" 2>"$temporary/stderr.log" &
ci_pid=$!
deadline=$((SECONDS + 10))
until [[ -f $temporary/adapter-cancellation/check-spacy-adapter.sh &&
         -f $temporary/adapter-cancellation/check-stanza-adapter.sh ]]; do
    if [[ $SECONDS -ge $deadline ]] || ! kill -0 "$ci_pid" 2>/dev/null; then
        kill -TERM "$ci_pid" 2>/dev/null || true
        wait "$ci_pid" || true
        echo "both adapter suites must start before CI is interrupted" >&2
        exit 1
    fi
    sleep 0.01
done
kill -TERM "$ci_pid"
if wait "$ci_pid"; then
    echo "interrupted CI must return a failure status" >&2
    exit 1
else
    [[ $? -eq 143 ]]
fi
assert_has "adapter-terminated:check-spacy-adapter.sh"
assert_has "adapter-terminated:check-stanza-adapter.sh"
assert_lacks_prefix "-p test_interop.py"

mv "$temporary/bin/chromedriver" "$temporary/alternate chromedriver"
cp "$repo_root/scripts/run_lingrep_web_layout_e2e.sh" "$temporary/scripts/"
printf '%s\n' '#!/usr/bin/env bash' 'echo "ChromeDriver was started successfully on port 1234."' 'exec sleep 15' >"$temporary/alternate chromedriver"
for command_name in bash cat dirname rm tee uname mktemp seq sed sleep; do
    ln -s "$(type -P "$command_name")" "$temporary/bin/$command_name"
done
original_path=$PATH
export PATH="$temporary/bin"
export HOME="$temporary"
CHROMEDRIVER="$temporary/alternate chromedriver" run_mode --full
if run_mode --full; then
    echo "full mode must fail when browser prerequisites are absent" >&2
    exit 1
fi
export PATH=$original_path
grep -Ei "browser checks.*require.*chromedriver" "$temporary/stderr.log" >/dev/null

rm "$temporary/bin/python3"
export PATH="$temporary/bin"
if run_mode --fast; then
    echo "missing python3 must fail the campaign test lane" >&2
    exit 1
fi
export PATH=$original_path
grep -F "python3 is required for performance campaign tests" "$temporary/stderr.log" >/dev/null
