#!/usr/bin/env bash
set -euo pipefail

replay=()
runs=1
scenario=runs
case ${1:-} in
    --superseded|--recovery) scenario=${1#--}; shift ;;
esac
if [[ $# -eq 2 && $1 == --reproduce ]]; then
    replay=(--reproduce "$(realpath "$2")")
elif [[ $# -eq 2 && $1 == --runs && $2 =~ ^[1-9][0-9]*$ ]] && (($2 > 0)) && [[ $(( $2 )) == "$2" ]]; then
    runs=$2
elif [[ $# -ne 0 ]]; then
    echo "usage: $0 [--superseded | --recovery] [--runs COUNT | --reproduce TRACE]" >&2
    exit 1
fi

bombadil=$(command -v "${BOMBADIL:-bombadil}") || {
    echo "Install Bombadil or set BOMBADIL to its executable" >&2
    exit 1
}
bombadil=$(realpath "$bombadil")
if [[ -n ${LINGREP_BIN:-} ]]; then
    ling=$(realpath "$LINGREP_BIN")
fi

cd "$(dirname "$0")/.."
if [[ -z ${ling:-} ]]; then
    cargo build --locked -p lingrep --bin ling
    ling="${CARGO_TARGET_DIR:-target}/debug/ling"
fi
if [[ -z ${CHROME:-} ]] && command -v chromium >/dev/null; then
    export CHROME="$(command -v chromium)"
fi

mkdir -p target
output=$(mktemp -d "$PWD/target/question-bombadil.XXXXXXXX")
scratch=$(mktemp -d "${TMPDIR:-/tmp}/question-bombadil.XXXXXXXX")
server_pid=
cleanup() {
    if [[ -n $server_pid ]]; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -r "$scratch"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

cat > "$scratch/corpus.conllu" <<'CORPUS'
# newdoc id = first
1	cat	cat	NOUN	_	_	0	root	_	_

# newdoc id = second
1	dog	dog	NOUN	_	_	0	root	_	_
2	fox	fox	NOUN	_	_	1	conj	_	_

# newdoc id = third
1	bird	bird	NOUN	_	_	0	root	_	_
2	crane	crane	NOUN	_	_	1	conj	_	_
3	crow	crow	NOUN	_	_	1	conj	_	_
CORPUS
"$ling" corpus build --output "$scratch/corpus.lingcorpus" "$scratch/corpus.conllu"
"$ling" serve --host 127.0.0.1 --port 0 --input "$scratch/corpus.lingcorpus" \
    --patterns patterns/portable-content-words.lx > "$output/server.log" 2>&1 &
server_pid=$!

url=
for ((attempt = 0; attempt < 100; attempt++)); do
    url=$(sed -n 's/^lingrep-web listening on //p' "$output/server.log")
    if [[ -n $url ]] || ! kill -0 "$server_pid" 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if [[ -z $url ]]; then
    cat "$output/server.log" >&2
    exit 1
fi

echo "Bombadil artifacts: $output"
options=(--exit-on-violation --time-limit 15s)
if (("${#replay[@]}")); then
    options=("${replay[@]}")
fi
for ((index = 0; index < runs; index++)); do
    suffix=
    if ((runs > 1)); then
        run=$((index + 1))
        suffix="-$run"
        echo "Question run $run/$runs"
    fi
    trace="$output/question$suffix.bin"
    log="$output/bombadil$suffix.log"
    if "$bombadil" browser test --headless --instrument-javascript "" \
        --output-path "$trace" "${options[@]}" "$url/" \
        "lingrep-web/question-ui/bombadil-$scenario.ts" > "$log" 2>&1; then
        :
    else
        status=$?
        tail -n 45 "$log" >&2
        exit "$status"
    fi

    if ! "$bombadil" trace --json "$trace" | jq -ers --arg scenario "$scenario" '
        [.[].metadata.snapshots[]?] |
        if $scenario == "superseded" then
            map(select(.name == "supersession") | .value) | last
            | select(.finished and .requestsMatch)
            | "Verified that the superseded scope never started after the cancel response"
        elif $scenario == "recovery" then
            map(select(.name == "recovery") | .value) | last
            | select(.finished and .retained and .retried and .obsoleteInspectionIgnored
                and .currentInspection and .keptInspection)
            | "Verified malformed-stream recovery, retry, and pending and open inspections"
        else
            map(select(.name == "scenario") | .value) | last
            | select(.finished and .cancelled and .obsoleteUpdate == true and .obsoleteError == true
                and .requested == .submitted and (.presentations | length) == 2)
            | "Verified scoped results, cancellation, display modes, and obsolete callbacks across \(.submitted | join(", "))"
        end
    '; then
        echo "Bombadil did not complete the Question run scenario in $trace" >&2
        exit 1
    fi
done
