#!/usr/bin/env bash
#
# Run a paired performance campaign.
#
# This is the orchestration half of the tooling: build and freeze the arms,
# pin to one CCD, interleave the runs, read the numbers. The other half —
# digests, output normalization, the manifest seal, and the verdict — is
# `lingrep-perf`, because a shell should not own any of them.
#
#   scripts/perf_campaign.sh new --dir CAMPAIGN --campaign slug \
#       --baseline HEAD~1 --corpus artifact.vp \
#       --catalog-corpus patterns/dependency-structure/basic-dependencies.lx=dependency-artifact.vp \
#       --bound memory-latency --profile-evidence "perf …, close 21.6%" \
#       --ladder-rung representation --primary-catalog patterns/argument-structure/double-wo.lx \
#       --affected-regime Lookaround
#   scripts/perf_campaign.sh suite   --dir CAMPAIGN
#   scripts/perf_campaign.sh verdict --dir CAMPAIGN
#
# `--template matches|summarize` picks the subcommand every run executes.
# `matches` is the default and pays for serializing every record; `summarize`
# does the same matching and publication without that cost, so a change to the
# read or match path is not diluted by output the change never touches.
#
# `suite` runs every catalog to the coverage that its tier requires, as
# reported by `lingrep-perf plan --outstanding`. Drive one catalog by hand with:
#
#   scripts/perf_campaign.sh run --dir CAMPAIGN --catalog patterns/argument-structure/double-wo.lx --blocks 8
#
# `run` is resumable: it appends blocks starting after the ones already
# recorded, which is what escalating from 3 to 8 looks like.

set -euo pipefail

# Resolve the checkout from BASH_SOURCE[0]; `git rev-parse --show-toplevel`
# would target the caller's working directory instead of a worktree copy.
repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

cd "$repo_root"

# Isolate `lingrep-perf --features screen` from the arm target directory: Cargo
# unifies `lingrep-core/bench-instrumentation` across shared builds and would
# rebuild `ling` with instrumentation enabled.
tool_target="$repo_root/target/perf-tool"
tool="$tool_target/release/lingrep-perf"

usage() {
    awk 'NR > 2 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "${BASH_SOURCE[0]}" >&2
}

die() {
    echo "perf_campaign: $*" >&2
    exit 2
}

build_tool() {
    CARGO_TARGET_DIR="$tool_target" \
        cargo build --release -p lingrep-perf --features screen --quiet
}

find_time_bin() {
    local candidate=${TIME_BIN:-$(type -P time || true)}
    if [ -z "$candidate" ] || ! "$candidate" -v true >/dev/null 2>&1; then
        die "GNU time required; set TIME_BIN"
    fi
    printf '%s\n' "$candidate"
}

# Print the CPU range outside a `0-N` `--affinity` mask, or nothing for other
# forms so the output hasher is never pinned onto measured cores.
complement_affinity() {
    local affinity=$1 total
    total=$(nproc --all)
    [[ $affinity =~ ^0-([0-9]+)$ ]] || return 0
    local high=${BASH_REMATCH[1]}
    if [ "$high" -lt $((total - 1)) ]; then
        printf '%d-%d' $((high + 1)) $((total - 1))
    fi
}

# Alternate ABBA and BAAB across blocks so arm order is balanced across positions.
block_arms() {
    local block=$1
    if [ $((block % 2)) -eq 0 ]; then
        echo "a b b a"
    else
        echo "b a a b"
    fi
}

# Copy a built binary to a content-addressed path named by `lingrep-perf digest`
# so the frozen filename matches the digest that `record` verifies on each run.
freeze_arm() {
    local source_binary=$1 arms_dir=$2
    local digest frozen
    digest=$("$tool" digest "$source_binary")
    frozen="$arms_dir/${digest#blake3:}"
    cp -f "$source_binary" "$frozen"
    chmod +x "$frozen"
    echo "$frozen"
}

remove_baseline_worktree() {
    [ -n "${BASELINE_WORKTREE:-}" ] || return 0
    if [ -n "$(git -C "$BASELINE_WORKTREE" status --porcelain)" ]; then
        echo "perf_campaign: retained modified baseline worktree $BASELINE_WORKTREE" >&2
        return 0
    fi
    git -C "$repo_root" worktree remove --force "$BASELINE_WORKTREE"
    BASELINE_WORKTREE=""
}

cmd_new() {
    local dir="" baseline="" corpus="" input="" affinity="" workers=""
    if [ "$(uname -s)" = Linux ]; then affinity=0-7; fi
    local -a declare_args=() target_flags=() catalog_corpora=()
    local template=matches
    local stream_output=0 digest_affinity= calibration=0
    while [ $# -gt 0 ]; do
        case "$1" in
            --dir) dir=$2; shift 2 ;;
            --baseline) baseline=$2; shift 2 ;;
            --calibration-wall-tolerance-pct)
                [ $# -ge 2 ] || die "$1 requires a tolerance"
                calibration=1; declare_args+=("$1" "$2"); shift 2 ;;
            --calibration-wall-tolerance-pct=*)
                calibration=1; declare_args+=("$1"); shift ;;
            --corpus) corpus=$2; shift 2 ;;
            # Repeatable CATALOG=ARTIFACT override sealed into the manifest and
            # resolved by `lingrep-perf`.
            --catalog-corpus) catalog_corpora+=("$2"); shift 2 ;;
            --input) input=$2; shift 2 ;;
            --affinity) affinity=$2; shift 2 ;;
            --workers) workers=$2; shift 2 ;;
            --target-flag) target_flags+=("$2"); shift 2 ;;
            # Subcommand sealed into the command template (`matches` or `summarize`).
            --template) template=$2; shift 2 ;;
            # Hash output as it streams instead of writing a temporary output file.
            --stream-output) stream_output=1; shift ;;
            # CPU mask for the streaming output hasher; defaults to the
            # complement of `0-N` `--affinity` so the consumer stays off measured cores.
            --digest-affinity) digest_affinity=$2; shift 2 ;;
            *) declare_args+=("$1"); shift ;;
        esac
    done
    [ -n "$dir" ] || die "--dir is required"
    if [ "$calibration" -eq 1 ]; then
        if [ -n "$baseline" ] &&
            [ "$(git -C "$repo_root" rev-parse --verify --end-of-options "$baseline^{commit}")" != \
              "$(git -C "$repo_root" rev-parse HEAD)" ]; then
            die "A/A calibration uses the working tree; omit --baseline or use HEAD"
        fi
    else
        [ -n "$baseline" ] || die "--baseline REF is required: the arm this change is measured against"
    fi
    [ -n "$corpus" ] || [ -n "$input" ] || die "--corpus ARTIFACT or --input FILE is required"
    [ -e "$dir" ] && die "$dir already exists; a campaign directory is created once"
    if [ -n "$corpus" ] && [ -n "$input" ]; then
        die "--corpus and --input select different workload kinds; use exactly one"
    fi
    if [ -n "$input" ] && [ ${#catalog_corpora[@]} -ne 0 ]; then
        die "--catalog-corpus overrides require a default --corpus ARTIFACT"
    fi

    # Validate catalog overrides before building arms; artifact contents are
    # verified below once the candidate arm is built.
    local -A corpus_for_catalog=()
    local entry catalog_path artifact_path
    for entry in "${catalog_corpora[@]}"; do
        if [[ $entry != *=* ]]; then
            die "--catalog-corpus takes CATALOG=ARTIFACT, not '$entry'"
        fi
        catalog_path=${entry%%=*}
        artifact_path=${entry#*=}
        [ -n "$catalog_path" ] && [ -n "$artifact_path" ] ||
            die "--catalog-corpus takes non-empty CATALOG=ARTIFACT, not '$entry'"
        if [ "${corpus_for_catalog[$catalog_path]+present}" = present ]; then
            die "--catalog-corpus names $catalog_path more than once"
        fi
        [ -e "$artifact_path" ] || die "catalog corpus $artifact_path does not exist"
        corpus_for_catalog["$catalog_path"]=$artifact_path
    done
    if [ -n "$corpus" ]; then
        [ -e "$corpus" ] || die "default corpus $corpus does not exist"
    fi
    case "$template" in
        matches|summarize) ;;
        *) die "--template takes matches or summarize, not '$template'" ;;
    esac

    if ! command -v taskset >/dev/null; then
        [ -z "$affinity" ] || die \
            "--affinity requires taskset, which is not installed on this host; pass --affinity '' to measure unpinned"
        [ -z "$digest_affinity" ] || die \
            "--digest-affinity requires taskset, which is not installed on this host"
    fi

    build_tool
    mkdir -p "$dir/arms"
    cp "$repo_root/scripts/perf_measure.py" "$dir/measure.py"
    python3 "$dir/measure.py" host > "$dir/host.json"
    cp "$(find_time_bin)" "$dir/gnu-time"

    # Build arm B (working tree) first so compile errors fail before creating
    # the baseline worktree.
    echo "perf_campaign: building the candidate arm from the working tree" >&2
    (cd "$repo_root" && cargo build --release -p lingrep --quiet)
    local candidate_source="$repo_root/target/release/ling"
    local arm_b
    arm_b=$(freeze_arm "$candidate_source" "$dir/arms")

    local candidate_commit
    candidate_commit=$(git -C "$repo_root" rev-parse --short HEAD)
    if ! git -C "$repo_root" diff --quiet HEAD; then
        candidate_commit="$candidate_commit+worktree"
    fi

    local arm_a baseline_commit
    if [ "$calibration" -eq 1 ]; then
        arm_a=$arm_b
        baseline_commit=$candidate_commit
    else
        # Build the baseline from the requested ref, isolated from local edits.
        local worktree="$dir/.baseline-worktree"
        echo "perf_campaign: building the baseline arm from $baseline" >&2
        git -C "$repo_root" worktree add --detach "$worktree" "$baseline" >/dev/null
        BASELINE_WORKTREE=$worktree
        trap remove_baseline_worktree EXIT
        baseline_commit=$(git -C "$worktree" rev-parse --short HEAD)
        (cd "$worktree" && cargo build --release -p lingrep --quiet)
        arm_a=$(freeze_arm "$worktree/target/release/ling" "$dir/arms")
        remove_baseline_worktree
        trap - EXIT
    fi

    # Verify and seal workload identities into the manifest rather than relying
    # on mutable paths.
    local -a workload_flags=()
    if [ -n "$corpus" ]; then
        # Verify full component digests once at declare time; `record` re-reads
        # the artifact manifest per run.
        local -A verified_corpora=()
        local candidate_corpus
        local -a corpora_in_authored_order=("$corpus")
        for entry in "${catalog_corpora[@]}"; do
            corpora_in_authored_order+=("${entry#*=}")
        done
        for candidate_corpus in "${corpora_in_authored_order[@]}"; do
            if [ "${verified_corpora[$candidate_corpus]+present}" = present ]; then
                continue
            fi
            echo "perf_campaign: verifying $candidate_corpus (once, at declare time)" >&2
            "$arm_b" corpus inspect --verify "$candidate_corpus" >/dev/null
            verified_corpora["$candidate_corpus"]=1
        done
        workload_flags=(--workload-artifact "$corpus" --default-corpus "$corpus")
        local -A declared_corpora=(["$corpus"]=1)
        for entry in "${catalog_corpora[@]}"; do
            artifact_path=${entry#*=}
            if [ "${declared_corpora[$artifact_path]+present}" != present ]; then
                workload_flags+=(--workload-artifact "$artifact_path")
                declared_corpora["$artifact_path"]=1
            fi
            workload_flags+=(--catalog-corpus "$entry")
        done
    else
        workload_flags=(--workload-file "$input")
    fi

    cat > "$dir/workload.env" <<ENV
ARM_A=$arm_a
ARM_B=$arm_b
AFFINITY=$affinity
WORKERS=$workers
STREAM_OUTPUT=$stream_output
DIGEST_AFFINITY=$digest_affinity
ENV

    # Seal the command template with `{catalog}` (and `{corpus}` for prepared
    # workloads) into the manifest so `run` cannot drift from the declared command.
    local -a command_template=("$template" --patterns "{catalog}")
    if [ -n "$corpus" ]; then
        command_template+=(--corpus "{corpus}")
    else
        command_template+=("$input")
    fi
    command_template+=(
        ${target_flags[@]+"${target_flags[@]}"}
    )
    # `--limit` applies only to `matches`; `summarize` aggregates all matches.
    if [ "$template" = matches ]; then
        command_template+=(--limit all)
    fi
    command_template+=(
        --json
        --progress never
    )
    # Guard with `if` rather than `[ ... ] && ...` so `set -e` does not exit
    # when `workers` is empty.
    if [ -n "$workers" ]; then
        command_template+=(--workers "$workers")
    fi

    local -a stream_flag=()
    if [ "$stream_output" -eq 1 ]; then
        stream_flag=(--stream-output)
        if [ -z "$digest_affinity" ]; then
            digest_affinity=$(complement_affinity "$affinity")
        fi
    fi

    # Seal the worker count numerically for occupancy (`user / (wall * workers)`).
    local -a workers_flag=()
    if [ -n "$workers" ]; then
        workers_flag=(--workers "$workers")
    fi

    "$tool" declare \
        --out "$dir/campaign.json" \
        --affinity "$affinity" \
        --workload-file "$dir/host.json" \
        --workload-file "$dir/measure.py" \
        --workload-file "$dir/gnu-time" \
        --arm-a "$arm_a" --arm-a-commit "$baseline_commit" \
        --arm-b "$arm_b" --arm-b-commit "$candidate_commit" \
        "${workload_flags[@]}" \
        ${workers_flag[@]+"${workers_flag[@]}"} \
        ${stream_flag[@]+"${stream_flag[@]}"} \
        "${declare_args[@]}" \
        -- "${command_template[@]}"
    echo "perf_campaign: declared. Next: $0 run --dir $dir --catalog <path> --blocks N" >&2
}

# Run all outstanding catalogs reported by `lingrep-perf plan --outstanding`.
cmd_suite() {
    local dir=""
    while [ $# -gt 0 ]; do
        case "$1" in
            --dir) dir=$2; shift 2 ;;
            *) die "unknown flag $1" ;;
        esac
    done
    [ -n "$dir" ] || die "--dir is required"
    [ -f "$dir/campaign.json" ] || die "$dir is not a campaign directory; run new first"
    build_tool

    # Loop because completing a catalog can trigger tier escalation on the next
    # plan pass; 20 passes is an upper bound against non-termination.
    local pass=0
    while [ "$pass" -lt 20 ]; do
        local plan
        plan=$("$tool" plan --campaign "$dir/campaign.json" --outstanding) ||
            die "planning failed for $dir/campaign.json"
        local -a outstanding=()
        while IFS= read -r row; do
            [ -n "$row" ] || continue
            outstanding+=("$row")
        done <<< "$plan"

        if [ ${#outstanding[@]} -eq 0 ]; then
            echo "perf_campaign: nothing outstanding. Next: $0 verdict --dir $dir" >&2
            return 0
        fi

        local entry
        for entry in "${outstanding[@]}"; do
            IFS=$'\t' read -r catalog kind required complete partial _ _ _ reason <<< "$entry"
            echo "perf_campaign: $catalog owes $required $kind (complete $complete, partial $partial) — $reason" >&2
            if [ "$kind" = "screen" ]; then
                cmd_run --dir "$dir" --catalog "$catalog" --screen
            else
                cmd_run --dir "$dir" --catalog "$catalog" --blocks "$required"
            fi
        done
        pass=$((pass + 1))
    done
    die "planning did not converge after 20 passes; this is a bug, not a long campaign"
}

cmd_run() {
    local dir="" catalog="" blocks="" screen=0 mode=""
    while [ $# -gt 0 ]; do
        case "$1" in
            --dir) dir=$2; shift 2 ;;
            --catalog) catalog=$2; shift 2 ;;
            --blocks) blocks=$2; shift 2 ;;
            --screen) screen=1; shift ;;
            --mode) mode=$2; shift 2 ;;
            *) die "unknown flag $1" ;;
        esac
    done
    [ -n "$dir" ] || die "--dir is required"
    [ -n "$catalog" ] || die "--catalog is required"
    if [ "$screen" -eq 0 ] && [ -z "$blocks" ]; then
        die "--blocks N or --screen is required"
    fi
    [ -f "$dir/campaign.json" ] || die "$dir is not a campaign directory; run \`new\` first"

    [ -f "$dir/measure.py" ] || die "campaign has no frozen measurement helper; declare a new campaign"
    local backend
    backend=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("measurement_backend", ""))' "$dir/host.json")
    [ "$backend" = gnu-time ] || die "measurement backend changed; declare a new campaign"
    [ -x "$dir/gnu-time" ] || die "campaign has no frozen GNU time"
    local calibration_blocks
    calibration_blocks=$(python3 -c 'import json,sys; m=json.load(open(sys.argv[1]))["manifest"]; print(m["escalation_ladder"][0] if m.get("calibration_wall_tolerance_pct") is not None else "")' "$dir/campaign.json")
    if [ -n "$calibration_blocks" ]; then
        [ "$screen" -eq 0 ] && [ "$blocks" = "$calibration_blocks" ] || die "calibration block count is fixed by its manifest"
    fi
    build_tool
    # shellcheck disable=SC1091
    source "$dir/workload.env"

    python3 - "$dir/campaign.json" "$AFFINITY" "$backend" <<'PYRIG' || die "execution settings differ from the sealed measurement rig"
import json, sys
rig = json.load(open(sys.argv[1]))["manifest"].get("measurement_rig")
if rig is not None and (rig["affinity"] != sys.argv[2] or rig["backend"] != sys.argv[3]):
    sys.exit("affinity or backend differs from the manifest")
PYRIG

    [ -n "${LINGREP_DICTIONARY_PATH:-}" ] || die "LINGREP_DICTIONARY_PATH is unset; run inside \`nix develop\`"

    # Resolve the sealed command from the manifest; `record` verifies each run
    # against it and re-reads workload identities.
    local sealed_command
    sealed_command=$("$tool" template --campaign "$dir/campaign.json" --catalog "$catalog") ||
        die "$dir seals no command for $catalog; it was declared before the command was sealed \
and its runs cannot be reproduced from it"
    [ -n "$sealed_command" ] || die "the sealed command for $catalog is empty"
    mapfile -t CAMPAIGN_ARGV <<< "$sealed_command"

    # Read block widths and positions from `lingrep-perf plan` (2 runs for a
    # screen block, 4 for a promoted block).
    local plan_row kind required complete partial next_block next_order next_width
    local guard=0 warmed=0
    while true; do
        plan_row=$("$tool" plan --campaign "$dir/campaign.json" |
            awk -F '\t' -v catalog="$catalog" '$1 == catalog') ||
            die "planning failed for $dir/campaign.json"
        [ -n "$plan_row" ] || die "$catalog is not in this campaign's suite"
        IFS=$'\t' read -r _ kind required complete partial next_block next_order next_width _ \
            <<< "$plan_row"
        # Reject rows without 9 tab-separated fields so a stale `lingrep-perf`
        # binary fails immediately.
        [ "$(awk -F'\t' '{print NF}' <<< "$plan_row")" -eq 9 ] ||
            die "the plan row for $catalog has $(awk -F'\t' '{print NF}' <<< "$plan_row") \
fields, not 9; the lingrep-perf build in $tool_target is stale"

        # Take the larger of the tier minimum from `plan` and the caller's
        # `--blocks` so a caller can escalate but not drop below the tier minimum.
        local wanted=$required
        if [ "$screen" -eq 0 ] && [ -n "$blocks" ] && [ "$blocks" -gt "$wanted" ]; then
            wanted=$blocks
        fi
        if [ "$complete" -ge "$wanted" ] && [ "$partial" -eq 0 ]; then
            [ "$guard" -eq 0 ] &&
                echo "perf_campaign: $catalog already has $complete of $wanted; nothing to do" >&2
            return 0
        fi

        if [ "$warmed" -eq 0 ]; then
            local warmups phase=warmup session
            warmups=$(python3 -c 'import json,sys; m=json.load(open(sys.argv[1]))["manifest"]; n=m.get("warmup_runs_per_arm"); print(n if type(n) is int and n > 0 else sys.exit("campaign has no positive sealed warm-up count; declare a new campaign"))' "$dir/campaign.json") || die "declare a campaign with a positive sealed warm-up count"
            if [ "$next_block" -gt 0 ] || [ "$next_order" -gt 0 ] || compgen -G "$dir/warmups/$(basename "$catalog").*" >/dev/null; then
                phase=resumed-warmup
            fi
            mkdir -p "$dir/warmups"
            session=$(mktemp -d "$dir/warmups/$(basename "$catalog").$phase.XXXXXX")
            local arm index expected actual
            for arm in a b; do
                expected=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["manifest"]["arms"][sys.argv[2]]["binary_digest"])' "$dir/campaign.json" "$arm")
                case "$arm" in a) actual=$("$tool" digest "$ARM_A");; b) actual=$("$tool" digest "$ARM_B");; esac
                [ "$actual" = "$expected" ] || die "arm $arm binary differs from the sealed warm-up binary"
                for ((index = 0; index < warmups; index++)); do
                    run_one "$dir" "$catalog" "$arm" "$next_block" "$index" "$mode" "$session/$arm-$index" "$phase" || die "warm-up failed for arm $arm; receipts in $session; no further runs recorded"
                done
            done
            warmed=1
        fi

        local -a arms
        if [ "$next_width" -eq 2 ]; then
            arms=(a b)
        else
            read -r -a arms <<< "$(block_arms "$next_block")"
        fi

        local order
        for ((order = next_order; order < next_width; order++)); do
            if ! run_one "$dir" "$catalog" "${arms[order]}" "$next_block" "$order" "$mode"; then
                die "stopping at $catalog block $next_block order $order; nothing further \
is measured until the reason above is resolved"
            fi
        done
        echo "perf_campaign: $catalog block $next_block complete (${arms[*]})" >&2

        guard=$((guard + 1))
        [ "$guard" -gt 200 ] && die "$catalog did not converge; this is a bug, not a long run"
    done
}

stop_measurement() {
    local code=$1
    if [ -n "${CAMPAIGN_MEASURE_PID:-}" ]; then
        kill -TERM "$CAMPAIGN_MEASURE_PID" 2>/dev/null || true
        wait "$CAMPAIGN_MEASURE_PID" || true
    fi
    rm -rf -- "${CAMPAIGN_RUN_TMP:-}"
    exit "$code"
}

run_one() {
    local dir=$1 catalog=$2 arm=$3 block=$4 order=$5 mode=$6
    local warmup_receipt=${7:-} phase=${8:-}

    local binary
    case "$arm" in
        a) binary=$ARM_A ;;
        b) binary=$ARM_B ;;
        *) die "unknown arm $arm" ;;
    esac

    local timing errors
    local measurements="$dir/measurements"
    mkdir -p "$measurements"
    timing="$measurements/$(basename "$catalog")-block$block-order$order.json"
    errors="$measurements/$(basename "$catalog")-block$block-order$order.stderr"
    if [ -n "$warmup_receipt" ]; then
        timing="$warmup_receipt.json"
        errors="$warmup_receipt.stderr"
    fi
    CAMPAIGN_RUN_TMP=$(mktemp -d "$dir/.run.XXXXXX")
    trap 'rm -rf -- "${CAMPAIGN_RUN_TMP:-}"' EXIT
    trap 'stop_measurement 130' INT
    trap 'stop_measurement 143' TERM
    trap 'stop_measurement 129' HUP

    # Must match the manifest template verified independently by `record`.
    local -a argv=("${CAMPAIGN_ARGV[@]}")

    local -a pin=()
    [ -n "$AFFINITY" ] && pin=(taskset -c "$AFFINITY")

    local -a timer_flags=()
    [ ! -x "$dir/gnu-time" ] || timer_flags=(--gnu-time "$dir/gnu-time")
    local ok=1
    local -a output_flag=()
    if [ "${STREAM_OUTPUT:-0}" -eq 1 ]; then
        # Write each run's digest to a fresh temporary file so a failed run
        # cannot reuse a prior digest.
        local digest_file
        digest_file=$(mktemp "$CAMPAIGN_RUN_TMP/digest.XXXXXX")
        local -a digest_flags=(--digest-tool "$tool")
        if [ -n "${DIGEST_AFFINITY:-}" ]; then
            digest_flags+=(--digest-affinity "$DIGEST_AFFINITY")
        fi
        python3 "$dir/measure.py" run --output "$timing" "${timer_flags[@]}" \
            "${digest_flags[@]}" -- "${pin[@]}" "$binary" "${argv[@]}" \
            > "$digest_file" 2>"$errors" &
        CAMPAIGN_MEASURE_PID=$!
        wait "$CAMPAIGN_MEASURE_PID" || ok=0
        CAMPAIGN_MEASURE_PID=""

        if [ "$ok" -eq 1 ]; then
            output_flag=(--output-digest "$(cat "$digest_file")")
        else
            # Placeholder digest for `record --failed`; adjudication rejects
            # failed observations.
            output_flag=(--output-digest "blake3:$(printf '0%.0s' {1..64})")
        fi
        rm -f "$digest_file"
    else
        local out
        out=$(mktemp "$CAMPAIGN_RUN_TMP/output.XXXXXX")
        python3 "$dir/measure.py" run --output "$timing" "${timer_flags[@]}" -- \
            "${pin[@]}" "$binary" "${argv[@]}" > "$out" 2>"$errors" &
        CAMPAIGN_MEASURE_PID=$!
        wait "$CAMPAIGN_MEASURE_PID" || ok=0
        CAMPAIGN_MEASURE_PID=""
        output_flag=(--output "$out")
    fi

    if [ -n "$warmup_receipt" ]; then
        python3 - "$timing" "$phase" "$arm" "$catalog" "$dir/campaign.json" "$AFFINITY" <<'PYMETA'
import json, os, sys
from pathlib import Path
path = Path(sys.argv[1])
row = json.loads(path.read_text())
row.update(phase=sys.argv[2], arm=sys.argv[3], catalog=sys.argv[4],
           manifest_digest=json.loads(Path(sys.argv[5]).read_text()).get("manifest_digest"),
           affinity=sys.argv[6], environment={"LINGREP_DICTIONARY_PATH": os.environ["LINGREP_DICTIONARY_PATH"]})
path.write_text(json.dumps(row, indent=2, sort_keys=True) + "\n")
PYMETA
        local status=$?
        rm -rf -- "$CAMPAIGN_RUN_TMP"
        CAMPAIGN_RUN_TMP=""
        [ "$status" -eq 0 ] && [ "$ok" -eq 1 ]
        return $?
    fi

    local wall user sys rss
    IFS=$'\t' read -r wall user sys rss < <(
        python3 "$dir/measure.py" fields "$timing"
    )
    [ -n "$wall" ] && [ -n "$rss" ] || return 1

    local -a extra=()
    [ "$ok" -eq 0 ] && extra+=(--failed)
    [ -n "$mode" ] && extra+=(--mode "$mode")
    [ -n "$WORKERS" ] && extra+=(--workers "$WORKERS")

    # Identify the dictionary by its Nix store path via `--env` instead of
    # rehashing it per run.
    local recorded=0
    "$tool" record \
        --campaign "$dir/campaign.json" \
        --catalog "$catalog" --arm "$arm" --block "$block" --order "$order" \
        "${extra[@]}" \
        --wall "$wall" --user "$user" --sys "$sys" --peak-rss-kb "$rss" \
        --binary "$binary" "${output_flag[@]}" \
        --input "$catalog" \
        --env "LINGREP_DICTIONARY_PATH=$LINGREP_DICTIONARY_PATH" \
        --affinity "$AFFINITY" \
        -- "${argv[@]}" || recorded=1

    if [ "$ok" -eq 0 ]; then
        local kept="$dir/failed"
        mkdir -p "$kept"
        cp "$errors" "$kept/$(basename "$catalog")-block$block-order$order.stderr"
        echo "perf_campaign: that run exited non-zero; stderr in $kept" >&2
        tail -n 3 "$errors" >&2
    fi
    rm -rf -- "$CAMPAIGN_RUN_TMP"
    CAMPAIGN_RUN_TMP=""
    # Bash disables `set -e` inside an `if` condition, so return non-zero
    # explicitly when `record` fails.
    if [ "$recorded" -ne 0 ]; then
        return 1
    fi
    return "$((1 - ok))"
}

cmd_plan() {
    local dir=""
    while [ $# -gt 0 ]; do
        case "$1" in
            --dir) dir=$2; shift 2 ;;
            *) die "unknown flag $1" ;;
        esac
    done
    [ -n "$dir" ] || die "--dir is required"
    [ -f "$dir/campaign.json" ] || die "$dir is not a campaign directory"
    build_tool
    "$tool" plan --campaign "$dir/campaign.json"
}

cmd_verdict() {
    local dir=""
    while [ $# -gt 0 ]; do
        case "$1" in
            --dir) dir=$2; shift 2 ;;
            *) die "unknown flag $1" ;;
        esac
    done
    [ -n "$dir" ] || die "--dir is required"
    [ -f "$dir/campaign.json" ] || die "$dir is not a campaign directory"
    build_tool
    "$tool" adjudicate --campaign "$dir/campaign.json"
}

# Allow sourcing by tests without dispatching subcommands.
if [ "${PERF_CAMPAIGN_LIB_ONLY:-}" = "1" ]; then
    return 0
fi

case "${1:-}" in
    new) shift; cmd_new "$@" ;;
    suite) shift; cmd_suite "$@" ;;
    run) shift; cmd_run "$@" ;;
    plan) shift; cmd_plan "$@" ;;
    verdict) shift; cmd_verdict "$@" ;;
    -h|--help) usage; exit 0 ;;
    *) usage; exit 2 ;;
esac
