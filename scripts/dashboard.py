#!/usr/bin/env python3
"""dx type checker dashboard — run with: watch -n5 python3 scripts/dashboard.py"""

import subprocess, re, os, time

from expected_markers import parse_expected_markers

DX = os.path.join(os.path.dirname(__file__), "..", "target", "release", "dx-cli")
TESTS = "/tmp/typing-conformance/conformance/tests"
INFER = os.path.join(os.path.dirname(__file__), "..", "crates", "dx-check", "src", "infer.rs")
INFER_DIR = os.path.join(os.path.dirname(__file__), "..", "crates", "dx-check", "src", "infer")


def has_expected_error_marker(line):
    stripped = line.lstrip()
    if stripped.startswith("#"):
        return False
    return re.search(r'#\s*E(\s|$|\[|\?|:)', line) is not None

# ── Conformance ──
passed_lenient, passed_strict = 0, 0
total_expected, total_found, total_unexpected = 0, 0, 0
total_files = 0
top_gaps = []

for name in sorted(os.listdir(TESTS)):
    if not name.endswith(".py"):
        continue
    path = os.path.join(TESTS, name)
    total_files += 1

    with open(path) as f:
        parsed = parse_expected_markers(list(f))
    expected_groups = parsed["groups"]
    expected_lines = parsed["expected_lines"]

    try:
        out = subprocess.run([DX, "check", path], capture_output=True, text=True, timeout=5)
        output = out.stdout + out.stderr
    except subprocess.TimeoutExpired:
        output = ""

    actual = set()
    for m in re.finditer(r':(\d+):\d+: error:', output):
        actual.add(int(m.group(1)))

    found = [group for group in expected_groups if any(line in actual for line in group["lines"])]
    unexpected = actual - expected_lines
    missing = [group for group in expected_groups if not any(line in actual for line in group["lines"])]

    total_expected += len(expected_groups)
    total_found += len(found)
    total_unexpected += len(unexpected)

    if not unexpected:
        passed_lenient += 1
    if not unexpected and not missing:
        passed_strict += 1

    if len(missing) > 0 and not unexpected:
        top_gaps.append((len(missing), name, len(found), len(expected_groups)))

top_gaps.sort(reverse=True)

# ── Code structure ──
infer_lines = 0
if os.path.exists(INFER):
    with open(INFER) as f:
        infer_lines = sum(1 for _ in f)

module_count = 0
module_lines = 0
if os.path.isdir(INFER_DIR):
    for fn in os.listdir(INFER_DIR):
        if fn.endswith(".rs"):
            module_count += 1
            with open(os.path.join(INFER_DIR, fn)) as f:
                module_lines += sum(1 for _ in f)

# ── Output ──
recall = total_found * 100 / total_expected if total_expected else 0
precision = total_found * 100 / (total_found + total_unexpected) if (total_found + total_unexpected) else 0
lenient_pct = passed_lenient * 100 / total_files if total_files else 0
strict_pct = passed_strict * 100 / total_files if total_files else 0

print("╔══════════════════════════════════════════════════════╗")
print("║           dx type checker — dashboard               ║")
print("╠══════════════════════════════════════════════════════╣")
print(f"║  Recall:    {total_found:4d} / {total_expected:4d}  ({recall:5.1f}%)               ║")
print(f"║  TP:        {total_found:4d}                                  ║")
print(f"║  FP:        {total_unexpected:4d}                                  ║")
print(f"║  FN:        {total_expected - total_found:4d}                                  ║")
print(f"║  Precision: {precision:5.1f}%                                ║")
print(f"║  Lenient:   {passed_lenient:3d} / {total_files:3d}   ({lenient_pct:5.1f}%)               ║")
print(f"║  Strict:    {passed_strict:3d} / {total_files:3d}   ({strict_pct:5.1f}%)               ║")
print("╠══════════════════════════════════════════════════════╣")
print(f"║  infer.rs:  {infer_lines:5d} lines                          ║")
print(f"║  Modules:   {module_count:5d} files  ({module_lines:5d} lines)           ║")
print(f"║  Total:     {infer_lines + module_lines:5d} lines                          ║")
print("╠══════════════════════════════════════════════════════╣")
print("║  Top gaps (0 FP files):                             ║")
for miss, name, found, total in top_gaps[:10]:
    short = name[:35].ljust(35)
    print(f"║  {miss:3d}  {short} ({found}/{total})  ║")
print("╠══════════════════════════════════════════════════════╣")

target_95 = int(total_expected * 0.95)
remaining = target_95 - total_found
bar_width = 40
bar_fill = int(recall / 100 * bar_width)
bar = "█" * bar_fill + "░" * (bar_width - bar_fill)
print(f"║  [{bar}]  ║")
print(f"║  Target 95%: need {remaining:+d} TP                          ║")
print("╚══════════════════════════════════════════════════════╝")
print(f"  {time.strftime('%H:%M:%S')}")
