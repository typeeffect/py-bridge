#!/usr/bin/env python3
"""dx type checker gap analyzer — detailed analysis of missing errors.

Usage:
    python3 scripts/analyzer.py                    # full analysis
    python3 scripts/analyzer.py --easy             # show easiest wins first
    python3 scripts/analyzer.py --file NAME        # deep dive on one file
    python3 scripts/analyzer.py --category         # group by error category
    python3 scripts/analyzer.py --diff             # compare with saved baseline
    python3 scripts/analyzer.py --save             # save current state as baseline
"""

import subprocess, re, os, sys, json, time

from expected_markers import parse_expected_markers

DX = os.path.join(os.path.dirname(__file__), "..", "target", "release", "dx-cli")
TESTS = "/tmp/typing-conformance/conformance/tests"
BASELINE_FILE = os.path.join(os.path.dirname(__file__), "..", ".conformance_baseline.json")

def classify_error(line_text):
    """Classify a missing error by what kind of check it needs."""
    t = line_text.lower()
    if "assert_type" in t:
        return "assert_type", "inference"
    if "# e?" in t:
        return "optional", "optional"
    if "isinstance" in t:
        return "isinstance", "narrowing"
    if "typevar" in t or "generic" in t or "protocol[" in t.lower():
        return "generics", "generics"
    if "overload" in t or "@overload" in t:
        return "overloads", "overloads"
    if "typeddict" in t.lower() or "required" in t.lower() or "readonly" in t.lower():
        return "typeddict", "typeddict"
    if "dataclass" in t.lower() or "@dataclass" in t:
        return "dataclass", "dataclasses"
    if "final" in t.lower() or "@final" in t:
        return "final", "qualifiers"
    if "classvar" in t.lower():
        return "classvar", "qualifiers"
    if "literal" in t.lower():
        return "literals", "literals"
    if "enum" in t.lower():
        return "enums", "enums"
    if "protocol" in t.lower():
        return "protocols", "protocols"
    if "override" in t.lower() or "@override" in t:
        return "override", "classes"
    if "deprecated" in t.lower():
        return "deprecated", "directives"
    if "type[" in t or "type(" in t:
        return "type_obj", "specialtypes"
    if "noreturn" in t.lower() or "never" in t.lower():
        return "never", "specialtypes"
    if "tuple" in t.lower():
        return "tuples", "tuples"
    if "callable" in t.lower():
        return "callables", "callables"
    if "narrowing" in t.lower() or "typeguard" in t.lower() or "typeis" in t.lower():
        return "narrowing", "narrowing"
    if "alias" in t.lower():
        return "aliases", "aliases"
    if "import" in t.lower():
        return "imports", "imports"
    if "undefined" in t.lower() or "is undefined" in t:
        return "undefined", "scoping"
    if "incompatible" in t.lower() or "mismatch" in t.lower() or "cannot" in t.lower():
        return "type_mismatch", "assignability"
    if "# e[" in t.lower() or "# e:" in t.lower():
        return "required_error", "various"
    return "other", "unknown"


def collect_results():
    """Collect all conformance results with detail."""
    results = []
    for name in sorted(os.listdir(TESTS)):
        if not name.endswith(".py"):
            continue
        path = os.path.join(TESTS, name)
        expected = {}
        with open(path) as f:
            lines = f.readlines()
        parsed = parse_expected_markers(lines)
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

        tp = [group for group in expected_groups if any(line in actual for line in group["lines"])]
        fp = actual - expected_lines
        fn = [group for group in expected_groups if not any(line in actual for line in group["lines"])]

        missing = []
        for group in fn:
            line_no = group["lines"][0]
            line_text = group["texts"][0]
            kind, module = classify_error(line_text)
            is_optional = "# E?" in line_text
            missing.append({
                "line": line_no,
                "text": line_text[:120],
                "kind": kind,
                "module": module,
                "optional": is_optional,
                "label": group["label"],
            })

        results.append({
            "name": name,
            "expected": len(expected_groups),
            "tp": len(tp),
            "fp": len(fp),
            "fn": len(fn),
            "missing": missing,
        })
    return results


def show_full(results):
    """Full analysis with categories."""
    total_tp = sum(r["tp"] for r in results)
    total_fn = sum(r["fn"] for r in results)
    total_fp = sum(r["fp"] for r in results)
    total_expected = sum(r["expected"] for r in results)

    print(f"{'='*70}")
    print(f"  dx gap analyzer — {total_tp}/{total_expected} ({total_tp*100/total_expected:.1f}%) recall, {total_fp} FP")
    print(f"  {total_fn} missing errors to analyze")
    print(f"{'='*70}")
    print()

    # Group missing by module
    by_module = {}
    for r in results:
        for m in r["missing"]:
            mod = m["module"]
            by_module.setdefault(mod, []).append((r["name"], m))

    print("  MISSING BY MODULE (where to work)")
    print(f"  {'─'*60}")
    for mod, items in sorted(by_module.items(), key=lambda x: -len(x[1])):
        required = sum(1 for _, m in items if not m["optional"])
        optional = sum(1 for _, m in items if m["optional"])
        bar = "█" * min(len(items), 40)
        print(f"  {mod:<20s} {len(items):3d} ({required} req, {optional} opt) {bar}")
    print()


def show_easy(results):
    """Show easiest wins — files closest to strict."""
    print(f"{'='*70}")
    print(f"  EASIEST WINS — files closest to strict completion")
    print(f"{'='*70}")
    print()

    # Files with 0 FP, sorted by fewest missing
    candidates = [r for r in results if r["fp"] == 0 and r["fn"] > 0]
    candidates.sort(key=lambda r: r["fn"])

    for r in candidates[:30]:
        pct = r["tp"] * 100 / r["expected"] if r["expected"] else 0
        opt = sum(1 for m in r["missing"] if m["optional"])
        req = r["fn"] - opt
        status = "★" if req == 0 else " "
        print(f"  {status} {r['fn']:2d} missing  {r['name']:<45s} ({r['tp']}/{r['expected']}) {pct:5.1f}%")
        if req == 0 and opt > 0:
            print(f"       └── all optional! Free TP if you emit errors")
        for m in r["missing"]:
            tag = "opt" if m["optional"] else "REQ"
            print(f"       L{m['line']:3d} [{tag}] [{m['kind']:<15s}] {m['text'][:70]}")
        print()


def show_file(results, filename):
    """Deep dive on a single file."""
    target = None
    for r in results:
        if filename in r["name"]:
            target = r
            break
    if not target:
        print(f"  File '{filename}' not found")
        return

    path = os.path.join(TESTS, target["name"])
    print(f"{'='*70}")
    print(f"  DEEP DIVE: {target['name']}")
    print(f"  TP: {target['tp']}  FP: {target['fp']}  FN: {target['fn']}  Total: {target['expected']}")
    print(f"{'='*70}")
    print()

    # Show actual errors
    try:
        out = subprocess.run([DX, "check", path], capture_output=True, text=True, timeout=5)
        output = out.stdout + out.stderr
    except:
        output = ""

    if output.strip():
        print("  ERRORS EMITTED:")
        for line in output.strip().split("\n"):
            # Extract just the line number and message
            m = re.search(r':(\d+):\d+: error: (.+)', line)
            if m:
                print(f"    L{m.group(1):>3s}: {m.group(2)}")
        print()

    if target["missing"]:
        print("  MISSING ERRORS:")
        for m in target["missing"]:
            tag = "opt" if m["optional"] else "REQ"
            print(f"    L{m['line']:3d} [{tag}] [{m['kind']:<15s}] {m['text'][:80]}")
        print()

    # Suggest which checker module to modify
    modules_needed = set(m["module"] for m in target["missing"])
    print(f"  MODULES TO MODIFY: {', '.join(sorted(modules_needed))}")
    print()


def show_category(results):
    """Group all missing errors by category with examples."""
    print(f"{'='*70}")
    print(f"  MISSING ERRORS BY CATEGORY")
    print(f"{'='*70}")
    print()

    by_kind = {}
    for r in results:
        for m in r["missing"]:
            kind = m["kind"]
            by_kind.setdefault(kind, []).append((r["name"], m))

    for kind, items in sorted(by_kind.items(), key=lambda x: -len(x[1])):
        required = sum(1 for _, m in items if not m["optional"])
        optional = sum(1 for _, m in items if m["optional"])
        print(f"  {kind:<20s} {len(items):3d} total ({required} req, {optional} opt)")
        # Show up to 3 examples
        seen_files = set()
        shown = 0
        for fname, m in items:
            if fname not in seen_files and shown < 3:
                print(f"    {fname}:L{m['line']}: {m['text'][:65]}")
                seen_files.add(fname)
                shown += 1
        print()


def save_baseline(results):
    """Save current state as baseline for diff."""
    baseline = {}
    for r in results:
        baseline[r["name"]] = {
            "tp": r["tp"],
            "fp": r["fp"],
            "fn": r["fn"],
            "missing_lines": [m["line"] for m in r["missing"]],
        }
    baseline["_meta"] = {
        "timestamp": time.strftime("%Y-%m-%d %H:%M:%S"),
        "total_tp": sum(r["tp"] for r in results),
        "total_fp": sum(r["fp"] for r in results),
        "total_fn": sum(r["fn"] for r in results),
    }
    with open(BASELINE_FILE, "w") as f:
        json.dump(baseline, f, indent=2)
    meta = baseline["_meta"]
    print(f"  Baseline saved: {meta['total_tp']} TP, {meta['total_fp']} FP, {meta['total_fn']} FN")
    print(f"  Timestamp: {meta['timestamp']}")


def show_diff(results):
    """Compare current state with saved baseline."""
    if not os.path.exists(BASELINE_FILE):
        print("  No baseline saved. Run with --save first.")
        return

    with open(BASELINE_FILE) as f:
        baseline = json.load(f)

    meta = baseline.get("_meta", {})
    old_tp = meta.get("total_tp", 0)
    old_fp = meta.get("total_fp", 0)
    new_tp = sum(r["tp"] for r in results)
    new_fp = sum(r["fp"] for r in results)

    print(f"{'='*70}")
    print(f"  DIFF vs baseline ({meta.get('timestamp', '?')})")
    print(f"{'='*70}")
    tp_delta = new_tp - old_tp
    fp_delta = new_fp - old_fp
    print(f"  TP: {old_tp} → {new_tp}  ({'+' if tp_delta >= 0 else ''}{tp_delta})")
    print(f"  FP: {old_fp} → {new_fp}  ({'+' if fp_delta >= 0 else ''}{fp_delta})")
    print()

    # Per-file changes
    improved = []
    regressed = []
    new_fp_files = []
    for r in results:
        old = baseline.get(r["name"], {})
        old_r_tp = old.get("tp", 0)
        old_r_fp = old.get("fp", 0)
        delta_tp = r["tp"] - old_r_tp
        delta_fp = r["fp"] - old_r_fp
        if delta_tp > 0:
            improved.append((delta_tp, r["name"], old_r_tp, r["tp"], r["expected"]))
        if delta_tp < 0:
            regressed.append((delta_tp, r["name"], old_r_tp, r["tp"], r["expected"]))
        if delta_fp > 0:
            new_fp_files.append((delta_fp, r["name"]))

    if improved:
        print("  IMPROVED FILES:")
        for delta, name, old_v, new_v, total in sorted(improved, reverse=True):
            print(f"    +{delta:2d} TP  {name:<45s} ({old_v}→{new_v}/{total})")
        print()

    if regressed:
        print("  REGRESSED FILES:")
        for delta, name, old_v, new_v, total in sorted(regressed):
            print(f"    {delta:2d} TP  {name:<45s} ({old_v}→{new_v}/{total})")
        print()

    if new_fp_files:
        print("  NEW FALSE POSITIVES:")
        for delta, name in sorted(new_fp_files, reverse=True):
            print(f"    +{delta} FP  {name}")
        print()

    if not improved and not regressed and not new_fp_files:
        print("  No changes from baseline.")


def main():
    args = sys.argv[1:]
    results = collect_results()

    if "--save" in args:
        save_baseline(results)
    elif "--diff" in args:
        show_diff(results)
    elif "--easy" in args:
        show_easy(results)
    elif "--category" in args:
        show_category(results)
    elif "--file" in args:
        idx = args.index("--file")
        if idx + 1 < len(args):
            show_file(results, args[idx + 1])
        else:
            print("  Usage: --file FILENAME")
    else:
        show_full(results)
        print()
        show_easy(results)


if __name__ == "__main__":
    main()
