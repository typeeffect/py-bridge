#!/bin/bash
# Run Python typing conformance suite against dx check.
# A test passes if dx produces no unexpected errors on non-"# E" lines.

set -u

DX="${DX:-$(dirname "$0")/../target/release/dx-cli}"
TESTS="${1:-/tmp/typing-conformance/conformance/tests}"

PASS=0
FAIL=0
TOTAL=0
FAILED_LIST=""

for f in "$TESTS"/*.py; do
    name=$(basename "$f")
    TOTAL=$((TOTAL + 1))

    # Get expected-error line numbers (lines containing # E, # E?, # E[...])
    expected=$(grep -nE '#\s*E(\s|$|\[|\?|:)' "$f" 2>/dev/null | cut -d: -f1 | sort -n | tr '\n' ' ')

    # Get actual error line numbers from dx check (5s timeout per file)
    actual=$(timeout 5 "$DX" check "$f" 2>&1 | grep -oP ':\K\d+(?=:\d+: error:)' | sort -n -u | tr '\n' ' ')

    # Count unexpected: actual errors NOT in expected set
    unexpected=0
    for eline in $actual; do
        found=0
        for el in $expected; do
            if [ "$eline" = "$el" ]; then found=1; break; fi
        done
        if [ "$found" = "0" ]; then
            unexpected=$((unexpected + 1))
        fi
    done

    if [ "$unexpected" -eq 0 ]; then
        PASS=$((PASS + 1))
    else
        FAIL=$((FAIL + 1))
        FAILED_LIST="$FAILED_LIST  FAIL: $name ($unexpected unexpected)\n"
    fi
done

echo "=== dx Conformance Results ==="
echo "Pass: $PASS / $TOTAL"
echo "Fail: $FAIL"
RATE=$(echo "scale=1; $PASS * 100 / $TOTAL" | bc)
echo "Rate: $RATE%"

if [ "${VERBOSE:-0}" = "1" ] && [ -n "$FAILED_LIST" ]; then
    echo ""
    echo -e "$FAILED_LIST"
fi
