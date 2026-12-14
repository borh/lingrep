#!/usr/bin/env bash

set -euo pipefail

if [ "${LINGREP_RUN_REAL_SENTENCE_FINAL_CLI_BENCH:-}" != "1" ]; then
    echo "skipping real sentence-final CLI gate; set LINGREP_RUN_REAL_SENTENCE_FINAL_CLI_BENCH=1" >&2
    exit 0
fi

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repo_root"

if [[ ! -f ${LINGREP_DICTIONARY_PATH:-} ]]; then
    echo "LINGREP_DICTIONARY_PATH must name a dictionary file" >&2
    exit 2
fi

target_dir=${CARGO_TARGET_DIR:-target}
mkdir -p "$target_dir"
full_corpus=${LINGREP_REAL_CORPUS_PATH:-}
if [[ -z $full_corpus ]]; then
    full_corpus=$(python3 scripts/soranoha_archives.py fetch --downloads "$target_dir/soranoha" \
        soranoha-Akutagawa_Ryunosuke-000879-plaintext.zip)
fi
benchmark_corpus=${LINGREP_REAL_CLI_BENCH_CORPUS_PATH:-$full_corpus}
patterns=${LINGREP_REAL_PATTERNS_PATH:-patterns/discourse/sentence-final.lx}

cargo build --release -p lingrep

binary="$target_dir/release/ling"
full_arguments=(
    summarize
    --top all
    --patterns "$patterns"
    --dict-path "$LINGREP_DICTIONARY_PATH"
    --batch-sentences 1000
    --batch-raw-bytes 262144
    --progress always
    --tsv
)
case ${full_corpus##*/} in
    soranoha-plaintext.zip|soranoha-*-plaintext.zip) full_arguments+=(--input-format soranoha) ;;
esac
full_arguments+=("$full_corpus")

benchmark_arguments=(
    summarize
    --top all
    --patterns "$patterns"
    --dict-path "$LINGREP_DICTIONARY_PATH"
    --batch-sentences 1000
    --batch-raw-bytes 262144
    --progress always
    --json
)
case ${benchmark_corpus##*/} in
    soranoha-plaintext.zip|soranoha-*-plaintext.zip) benchmark_arguments+=(--input-format soranoha) ;;
esac
benchmark_arguments+=("$benchmark_corpus")

"$binary" "${full_arguments[@]}" >/dev/null 2>"$target_dir/sentence-final-profile.stderr"
completed_tokens=$("$binary" "${benchmark_arguments[@]}" 2>"$target_dir/sentence-final-profile-benchmark.stderr" | python3 -c '
import json, sys
for line in sys.stdin:
    record = json.loads(line)
    if record["type"] == "complete":
        print(record["data"]["counters"]["tokens_scanned"])
')
if [ -z "$completed_tokens" ] || [ "$completed_tokens" -eq 0 ]; then
    echo "sentence-final preflight did not report a positive completed token count" >&2
    exit 1
fi

time_bin=${TIME_BIN:-$(type -P time)}
if [ ! -x "$time_bin" ]; then
    echo "GNU time executable not found at $time_bin; set TIME_BIN explicitly" >&2
    exit 2
fi
"$time_bin" -o "$target_dir/sentence-final-profile-time.log" -v \
    "$binary" "${full_arguments[@]}" >/dev/null 2>"$target_dir/sentence-final-profile.stderr"
