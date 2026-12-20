#!/usr/bin/env bash
# scripts/worktree-disk.sh — report and, when explicitly asked, reclaim
# per-worktree target/ disk usage.
#
# Reclamation follows worktree lifecycle rather than artifact age: clean build
# output in idle trees or remove worktrees already merged into main.
#
# Report mode (no args) is read-only and is the default. --clean-targets and
# --remove-merged are gated: they print exactly what would be affected,
# skip any tree with a running cargo/rustc process, and prompt for
# confirmation unless --yes is given. The current tree and any dirty tree
# are never acted on, under any flag combination.
set -euo pipefail

SELF_REAL="$(realpath "$0")"
SCRIPT_NAME="$(basename "$SELF_REAL")"

usage() {
    cat <<EOF
Usage: $SCRIPT_NAME [--extents | [--clean-targets] [--remove-merged] [--yes]]

Run without arguments for a read-only report of target/ sizes and worktree status.

  --extents         add Btrfs total, exclusive, and set-shared extent sizes
                    to the read-only report (scans individual files)
  --clean-targets   remove target/ dirs for MAIN and ACTIVE trees
  --remove-merged   'git worktree remove' MERGED trees (reclaims target/
                     with them)
  --yes             skip the confirmation prompt

Never acts on the current tree or a tree with uncommitted changes (DIRTY),
even with --yes. Skips any tree with a running cargo/rustc process.
EOF
}

DO_CLEAN=0
DO_REMOVE=0
ASSUME_YES=0
SHOW_EXTENTS=0

for arg in "$@"; do
    case "$arg" in
        --clean-targets) DO_CLEAN=1 ;;
        --remove-merged) DO_REMOVE=1 ;;
        --yes) ASSUME_YES=1 ;;
        --extents) SHOW_EXTENTS=1 ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "error: unrecognized argument: $arg" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [ "$SHOW_EXTENTS" -eq 1 ] && { [ "$DO_CLEAN" -eq 1 ] || [ "$DO_REMOVE" -eq 1 ]; }; then
    echo "Use --extents in read-only report mode." >&2
    exit 2
fi

# Enumerate from `git worktree list --porcelain` so enumeration works from any
# worktree; the main checkout is always first.

WT_PATH=()
WT_BRANCH=() # empty string means detached HEAD

cur_path=""
cur_branch=""
have_record=0
flush_record() {
    if [ "$have_record" -eq 1 ]; then
        WT_PATH+=("$cur_path")
        WT_BRANCH+=("$cur_branch")
    fi
}
while IFS= read -r line; do
    case "$line" in
        "worktree "*)
            flush_record
            cur_path="${line#worktree }"
            cur_branch=""
            have_record=1
            ;;
        "branch refs/heads/"*)
            cur_branch="${line#branch refs/heads/}"
            ;;
        "detached")
            cur_branch=""
            ;;
        *) : ;;
    esac
done < <(git worktree list --porcelain)
flush_record

if [ "${#WT_PATH[@]}" -eq 0 ]; then
    echo "error: 'git worktree list' returned no entries" >&2
    exit 1
fi

CURRENT_REAL="$(realpath "$(git rev-parse --show-toplevel)")"
MAIN_TREE_REAL="$(realpath "${WT_PATH[0]}")"

MAIN_BRANCH=""
if ref="$(git symbolic-ref -q refs/remotes/origin/HEAD 2>/dev/null)"; then
    MAIN_BRANCH="${ref#refs/remotes/origin/}"
fi
[ -n "$MAIN_BRANCH" ] || MAIN_BRANCH="main"

# An outer target directory already accounts for its nested target directories.
target_dirs_for() {
    local tree="$1"
    mapfile -t TARGET_DIRS < <(find "$tree" -name .worktrees -prune -o -name target -type d -print -prune 2>/dev/null)
}

sum_target_mb() {
    local total=0 t sz
    for t in "${TARGET_DIRS[@]}"; do
        [ -n "$t" ] || continue
        # Guard with `if` because `set -eo pipefail` aborts on a non-zero `du`
        # exit before `${sz:-0}` runs.
        if ! sz="$(du -sm "$t" 2>/dev/null | cut -f1)"; then
            sz=0
        fi
        total=$((total + ${sz:-0}))
    done
    printf '%s\n' "$total"
}

# Classify a non-current, non-main tree as PRUNABLE, DIRTY, MERGED, or ACTIVE;
# detached HEAD or an unresolvable comparison against $MAIN_BRANCH is never MERGED.
classify_tree() {
    local tree="$1" branch="$2"
    local dirty unmerged

    # `git worktree list --porcelain` still lists prunable worktrees whose
    # directories are gone.
    if [ ! -d "$tree" ]; then
        printf 'PRUNABLE\n'
        return
    fi

    # Guard with `if` so `set -eo pipefail` does not abort the report on a git
    # status failure.
    if ! dirty="$(git -C "$tree" status --porcelain 2>/dev/null | wc -l)"; then
        printf 'DIRTY\n'
        return
    fi
    if [ "$dirty" -gt 0 ]; then
        printf 'DIRTY\n'
        return
    fi

    if [ -z "$branch" ]; then
        printf 'ACTIVE\n'
        return
    fi

    if ! unmerged="$(git -C "$tree" rev-list --count "$branch" "^$MAIN_BRANCH" 2>/dev/null)"; then
        printf 'ACTIVE\n'
        return
    fi

    if [ "$unmerged" -eq 0 ]; then
        printf 'MERGED\n'
    else
        printf 'ACTIVE\n'
    fi
}

# List gitignored files outside `target/` because `git status --porcelain` omits
# ignored files and `git worktree remove` deletes them without warning.
ignored_keepers() {
    local tree="$1"
    git -C "$tree" status --porcelain --ignored 2>/dev/null \
        | sed -n 's/^!! //p' \
        | grep -vE '(^|/)target/$' || true
}

action_for_class() {
    case "$1" in
        CURRENT) printf 'never touched, any mode\n' ;;
        PRUNABLE) printf 'directory gone -- run: git worktree prune\n' ;;
        MAIN) printf 'clean target/ only, never remove\n' ;;
        MERGED) printf 'safe to remove entirely\n' ;;
        DIRTY) printf 'report only -- never acted on, even with --yes\n' ;;
        ACTIVE) printf 'clean target/ only\n' ;;
    esac
}

CLASS=()
SIZE_MB=()
EXTENT_TARGETS=()

for i in "${!WT_PATH[@]}"; do
    tree="${WT_PATH[$i]}"
    branch="${WT_BRANCH[$i]}"
    tree_real="$(realpath -e "$tree" 2>/dev/null || printf '%s' "$tree")"

    if [ "$tree_real" = "$CURRENT_REAL" ]; then
        class="CURRENT"
    elif [ "$tree_real" = "$MAIN_TREE_REAL" ]; then
        class="MAIN"
    else
        class="$(classify_tree "$tree" "$branch")"
    fi
    CLASS+=("$class")

    target_dirs_for "$tree"
    SIZE_MB+=("$(sum_target_mb)")
    if [ "$SHOW_EXTENTS" -eq 1 ]; then
        EXTENT_TARGETS+=("${TARGET_DIRS[@]}")
    fi
done

print_report() {
    local total_mb=0
    printf '%-58s %-24s %11s %-8s %s\n' "WORKTREE" "BRANCH" "TARGET/ MiB" "CLASS" "ACTION"
    for i in "${!WT_PATH[@]}"; do
        local branch_disp="${WT_BRANCH[$i]:-(detached)}"
        printf '%-58s %-24s %11s %-8s %s\n' \
            "${WT_PATH[$i]}" "$branch_disp" "${SIZE_MB[$i]}" "${CLASS[$i]}" "$(action_for_class "${CLASS[$i]}")"
        total_mb=$((total_mb + SIZE_MB[i]))
    done
    echo
    awk -v mb="$total_mb" 'BEGIN { printf "Sum of target directory sizes: %d MiB (%.1f GiB, shared extents can be counted more than once)\n", mb, mb / 1024 }'
}

print_extents() {
    local dir filesystem
    local btrfs_targets=()

    if ! command -v btrfs >/dev/null; then
        echo "The --extents report requires the btrfs command." >&2
        return 1
    fi

    echo
    for dir in "${EXTENT_TARGETS[@]}"; do
        filesystem="$(stat -f -c %T -- "$dir")"
        if [ "$filesystem" = btrfs ]; then
            btrfs_targets+=("$dir")
        else
            printf 'Excluded from Btrfs accounting (%s) %s\n' "$filesystem" "$dir"
        fi
    done

    if [ "${#btrfs_targets[@]}" -eq 0 ]; then
        echo "No Btrfs target directories found."
        return 0
    fi
    echo "Btrfs extents by target directory. Set shared counts overlapping shared extents once within each directory."
    btrfs filesystem du --summarize "${btrfs_targets[@]}"
}

if [ "$DO_CLEAN" -eq 0 ] && [ "$DO_REMOVE" -eq 0 ]; then
    print_report
    if [ "$SHOW_EXTENTS" -eq 1 ]; then
        print_extents
    fi
    exit 0
fi

print_report
echo

command -v pgrep >/dev/null || {
    echo "error: pgrep not found; cannot verify no build is running, aborting" >&2
    exit 1
}

# Verify /proc/<pid>/cwd is readable; without procfs, per-PID probes would miss
# running builds.
readlink -f /proc/self/cwd >/dev/null 2>&1 || {
    echo "error: /proc is unavailable; cannot verify no build is running, aborting" >&2
    exit 1
}

# Return 0 if a live cargo/rustc process has cwd under $1 or an unreadable cwd;
# sets UNKNOWN_PROCESS_STATE=1 in the unreadable case.
UNKNOWN_PROCESS_STATE=0
running_build_in() {
    local tree_real="$1" pid cwd
    # Reset per call so an unreadable-cwd result on one tree does not mislabel
    # a later tree.
    UNKNOWN_PROCESS_STATE=0
    while IFS= read -r pid; do
        [ -n "$pid" ] || continue
        # Check `/proc/$pid` rather than `/proc/$pid/cwd`: `[ -e /proc/$pid/cwd ]`
        # is false on EACCES for another user's live process, whereas `/proc/$pid`
        # exists until the process exits.
        [ -d "/proc/$pid" ] || continue
        if ! cwd="$(readlink -f "/proc/$pid/cwd" 2>/dev/null)"; then
            # Re-check `/proc/$pid` in case the process exited after the first check.
            [ -d "/proc/$pid" ] || continue
            UNKNOWN_PROCESS_STATE=1
            return 0
        fi
        case "$cwd" in
            "$tree_real" | "$tree_real"/*) return 0 ;;
        esac
    done < <(pgrep -x cargo 2>/dev/null; pgrep -x rustc 2>/dev/null)
    return 1
}

to_clean_idx=()
to_remove_idx=()
for i in "${!WT_PATH[@]}"; do
    case "${CLASS[$i]}" in
        MAIN | ACTIVE)
            [ "$DO_CLEAN" -eq 1 ] && to_clean_idx+=("$i")
            ;;
        MERGED)
            [ "$DO_REMOVE" -eq 1 ] && to_remove_idx+=("$i")
            ;;
        *) : ;; # CURRENT, DIRTY: never acted on
    esac
done

if [ "${#to_clean_idx[@]}" -eq 0 ] && [ "${#to_remove_idx[@]}" -eq 0 ]; then
    echo "Nothing eligible to act on."
    exit 0
fi

echo "The following changes would be made:"
plan_mb=0
for i in "${to_clean_idx[@]}"; do
    printf '  clean target/  %-58s (%s MiB of target data)\n' "${WT_PATH[$i]}" "${SIZE_MB[$i]}"
    plan_mb=$((plan_mb + SIZE_MB[i]))
done
for i in "${to_remove_idx[@]}"; do
    printf '  remove worktree %-57s (%s MiB of target data)\n' "${WT_PATH[$i]}" "${SIZE_MB[$i]}"
    plan_mb=$((plan_mb + SIZE_MB[i]))
done
awk -v mb="$plan_mb" 'BEGIN { printf "Sum of selected target sizes: %d MiB (%.1f GiB, shared extents can be counted more than once)\n", mb, mb / 1024 }'
echo

confirm() {
    local prompt="$1" reply=""
    if { exec 3<>/dev/tty; } 2>/dev/null; then
        read -r -p "$prompt" reply <&3
        exec 3<&-
    else
        read -r -p "$prompt" reply
    fi
    case "$reply" in
        y | Y | yes | YES) return 0 ;;
        *) return 1 ;;
    esac
}

if [ "$ASSUME_YES" -eq 0 ]; then
    if ! confirm "Proceed with the above? [y/N] "; then
        echo "Aborted; nothing changed."
        exit 0
    fi
fi

for i in "${to_clean_idx[@]}"; do
    tree="${WT_PATH[$i]}"
    tree_real="$(realpath -e "$tree" 2>/dev/null || printf '%s' "$tree")"
    if [ "$tree_real" = "$CURRENT_REAL" ]; then
        echo "skipping: ${tree} is the current tree" >&2
        continue
    fi
    if running_build_in "$tree_real"; then
        if [ "$UNKNOWN_PROCESS_STATE" -eq 1 ]; then
            echo "skipping: could not determine process state for ${tree}" >&2
        else
            echo "skipping: a cargo/rustc process is running in ${tree}" >&2
        fi
        continue
    fi
    target_dirs_for "$tree"
    for t in "${TARGET_DIRS[@]}"; do
        [ -n "$t" ] || continue
        echo "removing $t"
        rm -rf -- "$t"
    done
done

for i in "${to_remove_idx[@]}"; do
    tree="${WT_PATH[$i]}"
    tree_real="$(realpath -e "$tree" 2>/dev/null || printf '%s' "$tree")"
    if [ "$tree_real" = "$CURRENT_REAL" ]; then
        echo "skipping: ${tree} is the current tree" >&2
        continue
    fi
    if running_build_in "$tree_real"; then
        if [ "$UNKNOWN_PROCESS_STATE" -eq 1 ]; then
            echo "skipping: could not determine process state for ${tree}" >&2
        else
            echo "skipping: a cargo/rustc process is running in ${tree}" >&2
        fi
        continue
    fi
    keepers="$(ignored_keepers "$tree")"
    if [ -n "$keepers" ]; then
        echo "skipping: ${tree} holds ignored files that are not build output;" >&2
        echo "          'git worktree remove' would delete these permanently:" >&2
        printf '            %s\n' $keepers >&2
        echo "          Move or delete them yourself, then re-run." >&2
        continue
    fi
    echo "removing worktree $tree"
    git worktree remove "$tree"
done

echo "Done."
