# Gap 06: directives_version_platform.py — 4 missing

## Missing Lines
26, 42, 67, 74 — ALL optional (`# E?`)

## What They Test

`sys.version_info` and `os.name` guard narrowing. When version/platform guards are supported, the checker narrows types in branches. When NOT supported (our case), some `assert_type` and variable references may or may not error.

## Root Cause

Checker doesn't implement `sys.version_info >= (3, x)` narrowing. Variables defined only in dead branches aren't flagged as undefined.

## Fix

Low priority — all optional. Would require:
- `narrowing.rs`: recognize `sys.version_info >= (3, x)` and `sys.platform == "..."` patterns
- Determine "current" version/platform to evaluate which branch is dead
- Flag variables defined only in dead branches as undefined

## Difficulty
Medium but low ROI — all 4 are optional `E?`.

## Canary

```bash
python3 scripts/canary.py directives_version_platform
# Expected: TP from 5 to 9
```

## Note esperto
- Attenzione: questo file e stato uno dei primi a riaprire FP quando si e provata la broad patch globale su `assert_type` union.
- Quindi non usarlo come bersaglio secondario mentre si toccano i path `assert_type`.


## Stato
TODO
