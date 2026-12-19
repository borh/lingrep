#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# The 0.14.0 notes describe the affected model paths. Scheduled audits report every finding.
reviewed=false
if [[ ${1:-} == --release ]] && grep -Fxq 'version = "0.14.0"' Cargo.toml; then
    reviewed=true
fi

status=0
for lock in python/*/uv.lock; do
    flags=()
    if "$reviewed"; then
        case "$lock" in
            python/spacy-adapter/uv.lock)
                if grep -FxA1 'name = "transformers"' "$lock" | grep -Fxq 'version = "4.57.6"'; then
                    for id in 2025-217 2026-{2288,2289,2290,3929,4174}; do
                        flags+=(--ignore "PYSEC-$id")
                    done
                fi ;;
            python/stanza-adapter/uv.lock)
                if grep -FxA1 'name = "orjson"' "$lock" | grep -Fxq 'version = "3.13.0"'; then
                    for id in {4403..4406}; do
                        flags+=(--ignore-until-fixed "PYSEC-2026-$id")
                    done
                fi ;;
        esac
    fi
    echo "Auditing $lock ${flags[*]}"
    uv audit --locked --project "${lock%/uv.lock}" "${flags[@]}" || status=1
done
echo "Auditing the dataset adapter"
uv audit --locked --script scripts/huggingface_dataset.py || status=1
exit "$status"
