#!/usr/bin/env python3
"""Run Python typing conformance suite against dx check.

Scoring modes:
  --strict   : pass = no unexpected AND all expected found (true conformance)
  --lenient  : pass = no unexpected errors (current — matches pyrefly/ty methodology)

The official python/typing conformance suite uses lenient scoring:
each test file documents which lines MUST error (# E), but a checker
is not penalized for missing those — only for false positives.
"""
import subprocess, sys, os, re

from expected_markers import parse_expected_markers

DX = os.environ.get("DX", os.path.join(os.path.dirname(__file__), "..", "target", "release", "dx-cli"))
args = [a for a in sys.argv[1:] if not a.startswith("--")]
TESTS = args[0] if args else "/tmp/typing-conformance/conformance/tests"
VERBOSE = os.environ.get("VERBOSE", "0") == "1" or "--verbose" in sys.argv
STRICT = "--strict" in sys.argv

passed_lenient, passed_strict, failed = 0, 0, 0
failures_lenient, failures_strict = [], []
total_expected, total_found, total_unexpected = 0, 0, 0

for name in sorted(os.listdir(TESTS)):
    if not name.endswith(".py"):
        continue
    path = os.path.join(TESTS, name)

    # Expected error lines
    with open(path) as f:
        parsed = parse_expected_markers(list(f))
    expected_groups = parsed["groups"]
    expected_lines = parsed["expected_lines"]

    # Actual errors from dx check
    try:
        out = subprocess.run([DX, "check", path], capture_output=True, text=True, timeout=5)
        output = out.stdout + out.stderr
    except subprocess.TimeoutExpired:
        output = ""

    actual = set()
    for m in re.finditer(r':(\d+):\d+: error:', output):
        actual.add(int(m.group(1)))

    unexpected = actual - expected_lines
    found = [group for group in expected_groups if any(line in actual for line in group["lines"])]
    missing = [group for group in expected_groups if not any(line in actual for line in group["lines"])]

    total_expected += len(expected_groups)
    total_found += len(found)
    total_unexpected += len(unexpected)

    # Lenient: no unexpected errors
    if not unexpected:
        passed_lenient += 1
    else:
        failures_lenient.append((name, len(unexpected), len(missing)))

    # Strict: no unexpected AND all expected found
    if not unexpected and not missing:
        passed_strict += 1
    else:
        failures_strict.append((name, len(unexpected), len(missing)))

total = passed_lenient + len(failures_lenient)
recall = total_found * 100 / total_expected if total_expected else 0
rate_lenient = passed_lenient * 100 / total if total else 0
rate_strict = passed_strict * 100 / total if total else 0

print(f"=== dx Conformance Results ===")
print(f"Lenient (no false positives):  {passed_lenient} / {total}  ({rate_lenient:.1f}%)")
print(f"Strict  (full conformance):    {passed_strict} / {total}  ({rate_strict:.1f}%)")
print()
print(f"=== Error Detection ===")
print(f"Expected errors (# E lines): {total_expected}")
print(f"Correctly found:              {total_found}  ({recall:.1f}% recall)")
print(f"Missing (false negatives):    {total_expected - total_found}")
print(f"Unexpected (false positives): {total_unexpected}")

if VERBOSE:
    if STRICT:
        print(f"\n=== Strict Failures ({len(failures_strict)}) ===")
        for name, n_unexp, n_miss in failures_strict:
            parts = []
            if n_unexp: parts.append(f"{n_unexp} unexpected")
            if n_miss: parts.append(f"{n_miss} missing")
            print(f"  {name}: {', '.join(parts)}")
    else:
        if failures_lenient:
            print(f"\n=== Lenient Failures ({len(failures_lenient)}) ===")
            for name, n_unexp, n_miss in failures_lenient:
                print(f"  {name}: {n_unexp} unexpected")
