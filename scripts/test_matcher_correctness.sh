#!/usr/bin/env bash
# Build each target once and require every dictionary-free filter to run.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

runner='target."cfg(all())".runner=["scripts/cargo-test-selected.py","--each"]'
gate=(cargo test --config "$runner" --locked -p lingrep-core)
"${gate[@]}" --lib -- fsm::compiler::oracle fsm::matcher::program::tests:: fsm::sentence_matcher::tests::
"${gate[@]}" --test suite -- policy_property_tests:: dependency_repertoire_test:: matcher_contract:: \
    span_equality_test:: pattern_compiler_contract:: matcher_property_tests:: named_groups_test:: \
    fsm_kernel_characterization:: lookaround_union_contract:: scoped_lookaround_contract::
echo "✓ matcher correctness gate passed"
