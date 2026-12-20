#!/bin/bash
# Run the ling integration-test suite with captured output shown.

set -euo pipefail

echo "CLI integration test runner"
echo ""

echo "Running CLI integration test..."
echo ""

cargo test -p lingrep --tests -- --nocapture

echo ""
echo "Test complete"
