#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

status=0
for lock in python/*/uv.lock; do
    echo "Auditing $lock"
    uv audit --locked --project "${lock%/uv.lock}" || status=1
done
echo "Auditing the dataset adapter"
uv audit --locked --script scripts/huggingface_dataset.py || status=1
exit "$status"
