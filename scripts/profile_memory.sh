#!/usr/bin/env bash
# Profile heap and stack memory of a Cargo benchmark with Valgrind Massif.
#
# Usage: ./scripts/profile_memory.sh [benchmark_name] [--quick]
#
# Requires `jq`, `valgrind`, and `ms_print` on PATH. Writes
# target/profiling/memory/<benchmark_name>.{massif,txt}.

set -euo pipefail

BENCHMARK="${1:-fsm_performance}"
ARGS=(--bench)
OUTPUT_DIR="target/profiling/memory"

if [ "${2:-}" == "--quick" ]; then
    ARGS=(--test)
    echo "Quick mode runs each benchmark once."
fi

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

echo -e "${GREEN}Memory profiling: ${BENCHMARK}${NC}"
echo "Output directory: ${OUTPUT_DIR}"
echo ""

if ! command -v valgrind &> /dev/null; then
    echo -e "${RED}Error: valgrind not found${NC}"
    echo "Install with: nix-shell -p valgrind"
    exit 1
fi

mkdir -p "${OUTPUT_DIR}"

echo -e "${YELLOW}1. Building benchmark...${NC}"
BINARY=$(cargo build --release --bench "${BENCHMARK}" --message-format=json-render-diagnostics |
    jq -r --arg name "${BENCHMARK}" '
        select(.reason == "compiler-artifact" and .target.name == $name and .target.kind == ["bench"])
        | .executable // empty')

if [ ! -f "${BINARY}" ] || [ ! -x "${BINARY}" ]; then
    echo -e "${RED}Error: Benchmark binary not found for ${BENCHMARK}${NC}"
    echo "Available benchmarks:"
    ls lingrep-core/benches/*.rs 2>/dev/null | sed 's|lingrep-core/benches/||' | sed 's|.rs$||' || echo "  (none found)"
    exit 1
fi

echo "Found binary: ${BINARY}"

echo ""
echo -e "${YELLOW}2. Running valgrind massif...${NC}"
echo "Note: This will take significantly longer than normal benchmarks (10-50x slower)"
echo ""

valgrind --tool=massif \
    --massif-out-file="${OUTPUT_DIR}/${BENCHMARK}.massif" \
    --time-unit=ms \
    --stacks=yes \
    --depth=100 \
    "${BINARY}" "${ARGS[@]}"

if [ ! -f "${OUTPUT_DIR}/${BENCHMARK}.massif" ]; then
    echo -e "${RED}Error: Massif file not created${NC}"
    exit 1
fi

echo ""
echo -e "${YELLOW}3. Converting massif output to text format...${NC}"
ms_print "${OUTPUT_DIR}/${BENCHMARK}.massif" > "${OUTPUT_DIR}/${BENCHMARK}.txt"

awk -F= '
    $1 == "mem_heap_B" && $2 > peak { peak = $2 }
    END { printf "Peak heap memory: %.0f bytes (%.2f MiB)\n", peak, peak / 1048576 }
' "${OUTPUT_DIR}/${BENCHMARK}.massif"
echo "Massif file: ${OUTPUT_DIR}/${BENCHMARK}.massif"
echo "Text output: ${OUTPUT_DIR}/${BENCHMARK}.txt"
