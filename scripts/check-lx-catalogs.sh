#!/usr/bin/env bash
# Two checks over the tracked lingrep patterns catalogs and the sources that embed them.
#
# 1. No `.lx` file may be a symlink; a symlink to an external path makes the
#    checkout non-reproducible across commits.
#
# 2. Fails if any tracked source writes a regex operand inside `[...]` with `=`
#    or `!=`, which the lingrep patterns compiler rejects (`=`/`!=` take
#    literals, `in`/`not in` take sets, `~`/`!~` take substrings or regexes).
#    Anchoring on `[...]` avoids flagging URLs such as `dict_path=/tmp/x`.
#
# Lines marked `legacy-lx-syntax-ok` are exempt for fixtures that test rejection
# of regex operands with `=` or `!=`. Only tracked files are scanned.
set -euo pipefail
# Resolve the checkout from BASH_SOURCE[0]; `git rev-parse --show-toplevel`
# would target the caller's working directory instead of a worktree copy.
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# 1. Catalogs must be regular files. Mode 120000 is a symlink in the index.
symlinked=$(git ls-files -s '*.lx' | awk '$1 == 120000 { print $4 }')
if [[ -n "$symlinked" ]]; then
  echo "lingrep patterns catalog tracked as a symlink (checkouts are not reproducible):" >&2
  echo "$symlinked" >&2
  echo >&2
  echo "Vendor the content as a regular file instead." >&2
  exit 1
fi

# 2. Regex operands belong to `~`/`!~`.
pattern='\[[^]]*[a-z0-9_]+[[:space:]]*!?=[[:space:]]*/[^/]*/'

# One grep over every file, so that its exit status separates no match (1) from
# an error (2 or more); xargs reports both as 123.
mapfile -d '' sources < <(git ls-files -z '*.rs' '*.lx')
status=0
matches=$(grep -nEH -- "$pattern" "${sources[@]}" < /dev/null) || status=$?
case $status in
  0 | 1) ;;
  *)
    echo "grep failed with exit status $status" >&2
    exit "$status"
    ;;
esac
offenders=$(grep -v 'legacy-lx-syntax-ok' <<< "$matches" || true)

if [[ -n "$offenders" ]]; then
  echo "Legacy lingrep patterns syntax (regex operand with = or !=):" >&2
  echo "$offenders" >&2
  echo >&2
  echo "Use '~' for a substring search, or '~ /\\A(?:...)\\z/' for a whole-value match." >&2
  exit 1
fi

echo "✓ lingrep patterns catalogs are regular files and free of legacy regex operands"
