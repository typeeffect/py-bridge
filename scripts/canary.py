#!/usr/bin/env python3
"""dx canary runner — fast targeted test for specific conformance files.

Usage:
    python3 scripts/canary.py generics_basic tuples_type_compat
    python3 scripts/canary.py --watch generics_basic     # re-run on binary change
    python3 scripts/canary.py --all-fp                   # re-check only files with FP
    python3 scripts/canary.py --near-strict              # re-check files 1-3 away from strict
"""

import subprocess, re, os, sys, time, hashlib

from expected_markers import parse_expected_markers

DX = os.path.join(os.path.dirname(__file__), "..", "target", "release", "dx-cli")
TESTS = "/tmp/typing-conformance/conformance/tests"

RED = "\033[91m"
GREEN = "\033[92m"
YELLOW = "\033[93m"
CYAN = "\033[96m"
DIM = "\033[2m"
BOLD = "\033[1m"
RESET = "\033[0m"

def check_file(name):
    """Check a single conformance file, return detailed results."""
    if not name.endswith(".py"):
        name = name + ".py"
    path = os.path.join(TESTS, name)
    if not os.path.exists(path):
        # Try fuzzy match
        candidates = [f for f in os.listdir(TESTS) if name.replace(".py", "") in f and f.endswith(".py")]
        if len(candidates) == 1:
            name = candidates[0]
            path = os.path.join(TESTS, name)
        elif candidates:
            return {"name": name, "error": f"ambiguous: {', '.join(candidates)}"}
        else:
            return {"name": name, "error": "file not found"}

    with open(path) as f:
        lines = f.readlines()
    parsed = parse_expected_markers(lines)
    expected_groups = parsed["groups"]
    expected_lines = parsed["expected_lines"]

    t0 = time.time()
    try:
        out = subprocess.run([DX, "check", path], capture_output=True, text=True, timeout=5)
        output = out.stdout + out.stderr
    except subprocess.TimeoutExpired:
        output = ""
    elapsed_ms = (time.time() - t0) * 1000

    actual = {}
    for m in re.finditer(r':(\d+):\d+: error: (.+)', output):
        actual[int(m.group(1))] = m.group(2)

    actual_set = set(actual.keys())
    tp = [group for group in expected_groups if any(line in actual_set for line in group["lines"])]
    fn = [group for group in expected_groups if not any(line in actual_set for line in group["lines"])]
    fp = sorted(actual_set - expected_lines)

    return {
        "name": name,
        "tp": tp,
        "fp": fp,
        "fn": fn,
        "total": len(expected_groups),
        "elapsed_ms": elapsed_ms,
        "actual": actual,
        "lines": lines,
    }


def print_result(r):
    """Print a single file result with colors."""
    if "error" in r:
        print(f"  {RED}ERROR{RESET} {r['name']}: {r['error']}")
        return

    n_tp = len(r["tp"])
    n_fp = len(r["fp"])
    n_fn = len(r["fn"])
    total = r["total"]
    pct = n_tp * 100 / total if total else 0

    # Status icon
    if n_fp > 0:
        icon = f"{RED}FAIL{RESET}"
    elif n_fn == 0:
        icon = f"{GREEN}STRICT{RESET}"
    else:
        icon = f"{YELLOW}PASS{RESET}"

    print(f"  {icon}  {r['name']}")
    print(f"       TP: {GREEN}{n_tp}{RESET}/{total} ({pct:.0f}%)  FP: {RED if n_fp else DIM}{n_fp}{RESET}  FN: {YELLOW if n_fn else DIM}{n_fn}{RESET}  {DIM}{r['elapsed_ms']:.0f}ms{RESET}")

    # Show FP lines (always — these are bugs)
    for line_no in r["fp"]:
        msg = r["actual"].get(line_no, "")
        line_text = r["lines"][line_no - 1].rstrip() if line_no <= len(r["lines"]) else ""
        print(f"       {RED}FP L{line_no:3d}{RESET}: {msg}")
        print(f"              {DIM}{line_text[:70]}{RESET}")

    # Show FN lines
    for group in r["fn"]:
        line_no = group["lines"][0]
        line_text = group["texts"][0]
        is_opt = "# E?" in line_text
        tag = f"{DIM}opt{RESET}" if is_opt else f"{YELLOW}REQ{RESET}"
        suffix = ""
        if group["label"] and len(group["lines"]) > 1:
            suffix = f" {DIM}[E[{group['label']}] x{len(group['lines'])}]{RESET}"
        print(f"       {YELLOW}FN L{line_no:3d}{RESET} [{tag}]{suffix}: {DIM}{line_text[:70]}{RESET}")

    print()


def find_fp_files():
    """Find all files with false positives."""
    names = []
    for name in sorted(os.listdir(TESTS)):
        if not name.endswith(".py") or name.startswith("_"):
            continue
        r = check_file(name)
        if "error" not in r and len(r["fp"]) > 0:
            names.append(name)
    return names


def find_near_strict(max_missing=3):
    """Find files within max_missing of strict."""
    names = []
    for name in sorted(os.listdir(TESTS)):
        if not name.endswith(".py") or name.startswith("_"):
            continue
        r = check_file(name)
        if "error" not in r and 0 < len(r["fn"]) <= max_missing and len(r["fp"]) == 0:
            names.append(name)
    return names


def binary_hash():
    """Hash of the dx-cli binary for change detection."""
    if not os.path.exists(DX):
        return None
    with open(DX, "rb") as f:
        return hashlib.md5(f.read()).hexdigest()


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    flags = [a for a in sys.argv[1:] if a.startswith("--")]

    if "--all-fp" in flags:
        print(f"{BOLD}  Checking all files with false positives...{RESET}")
        print()
        names = find_fp_files()
        if not names:
            print(f"  {GREEN}No files with FP!{RESET}")
            return
        args = names

    if "--near-strict" in flags:
        print(f"{BOLD}  Checking files 1-3 away from strict...{RESET}")
        print()
        names = find_near_strict(3)
        args = [n.replace(".py", "") for n in names]

    if "--watch" in flags and args:
        print(f"{BOLD}  Watching for binary changes... (Ctrl+C to stop){RESET}")
        print()
        last_hash = None
        try:
            while True:
                h = binary_hash()
                if h != last_hash:
                    last_hash = h
                    os.system("clear")
                    print(f"{BOLD}  dx canary — {time.strftime('%H:%M:%S')}{RESET}")
                    print()
                    total_tp, total_fn, total_fp, total_exp = 0, 0, 0, 0
                    for name in args:
                        r = check_file(name)
                        print_result(r)
                        if "error" not in r:
                            total_tp += len(r["tp"])
                            total_fn += len(r["fn"])
                            total_fp += len(r["fp"])
                            total_exp += r["total"]
                    if total_exp:
                        print(f"  {BOLD}Total: {total_tp}/{total_exp} TP, {total_fp} FP, {total_fn} FN{RESET}")
                time.sleep(1)
        except KeyboardInterrupt:
            print(f"\n  {DIM}Stopped.{RESET}")
        return

    if not args:
        print(f"{BOLD}  dx canary — fast targeted conformance test{RESET}")
        print()
        print(f"  Usage:")
        print(f"    python3 scripts/canary.py generics_basic tuples_type_compat")
        print(f"    python3 scripts/canary.py --watch generics_basic")
        print(f"    python3 scripts/canary.py --all-fp")
        print(f"    python3 scripts/canary.py --near-strict")
        print()
        return

    print(f"{BOLD}  dx canary — {time.strftime('%H:%M:%S')}{RESET}")
    print()

    total_tp, total_fn, total_fp, total_exp = 0, 0, 0, 0
    t0 = time.time()

    for name in args:
        r = check_file(name)
        print_result(r)
        if "error" not in r:
            total_tp += len(r["tp"])
            total_fn += len(r["fn"])
            total_fp += len(r["fp"])
            total_exp += r["total"]

    elapsed = (time.time() - t0) * 1000
    if total_exp:
        pct = total_tp * 100 / total_exp
        fp_status = f"{GREEN}0 FP{RESET}" if total_fp == 0 else f"{RED}{total_fp} FP{RESET}"
        print(f"  {BOLD}Total: {total_tp}/{total_exp} ({pct:.0f}%) TP, {fp_status}, {total_fn} FN  {DIM}[{elapsed:.0f}ms]{RESET}")


if __name__ == "__main__":
    main()
