#!/usr/bin/env python3
"""Run dx check across a Python repo file-by-file and aggregate the output."""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import time
from pathlib import Path


SKIP_DIRS = {
    ".git",
    ".hg",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".tox",
    ".venv",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "target",
    "venv",
}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", help="Path to the repo root")
    parser.add_argument(
        "--dx",
        default=os.environ.get(
            "DX",
            str((Path(__file__).resolve().parent.parent / "target" / "release" / "dx-cli").resolve()),
        ),
        help="Path to dx binary",
    )
    parser.add_argument(
        "--timeout-sec",
        type=int,
        default=10,
        help="Per-file timeout in seconds",
    )
    return parser.parse_args()


def iter_python_files(root: Path) -> list[Path]:
    files: list[Path] = []
    for path in root.rglob("*.py"):
        if any(part in SKIP_DIRS for part in path.parts):
            continue
        files.append(path)
    return sorted(files)


def main() -> int:
    args = parse_args()
    repo = Path(args.repo).resolve()
    if not repo.exists():
        print(f"repo not found: {repo}", file=sys.stderr)
        return 2

    dx_bin = Path(args.dx)
    if not dx_bin.exists():
        print(f"dx binary not found: {dx_bin}", file=sys.stderr)
        return 2

    python_files = iter_python_files(repo)
    if not python_files:
        print(f"no python files found under {repo}", file=sys.stderr)
        return 0

    started = time.time()
    had_errors = False
    timed_out = 0
    checked = 0

    for path in python_files:
        checked += 1
        try:
            result = subprocess.run(
                [str(dx_bin), "check", str(path)],
                capture_output=True,
                text=True,
                timeout=args.timeout_sec,
                cwd=repo,
            )
        except subprocess.TimeoutExpired:
            timed_out += 1
            print(f"{path}: timeout after {args.timeout_sec}s", file=sys.stderr)
            continue

        output = result.stdout + result.stderr
        if output:
            print(output, end="" if output.endswith("\n") else "\n")
        if result.returncode != 0:
            had_errors = True

    elapsed = time.time() - started
    print(
        f"dx-repo-summary: checked={checked} timeouts={timed_out} seconds={elapsed:.2f}",
        file=sys.stderr,
    )
    return 1 if had_errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
