#!/usr/bin/env python3
"""Run dx, pyright, and mypy on a list of real-world repos and emit one report.

Usage:
    python3 scripts/compare_real_world.py scripts/compare_real_world.example.json
    python3 scripts/compare_real_world.py repos.json --tools dx,pyright
    python3 scripts/compare_real_world.py repos.json --out-dir /tmp/realworld-report

Config format:
{
  "tool_defaults": {
    "dx": {"binary": "target/release/dx-cli"},
    "pyright": {"binary": "pyright"},
    "mypy": {"binary": "mypy"}
  },
  "repos": [
    {
      "name": "my-repo",
      "path": "/abs/path/to/repo",
      "tools": {
        "dx": {"args": ["check", "src/main.py"]},
        "pyright": {"args": ["src"]},
        "mypy": {"args": ["src"]}
      }
    }
  ]
}
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


DEFAULT_TOOLS = ("dx", "pyright", "mypy")
DX_ERROR_RE = re.compile(r":\d+:\d+: error:")
MYPY_ERROR_RE = re.compile(r": error:")
PYRIGHT_TEXT_ERROR_RE = re.compile(r"\berror\b", re.IGNORECASE)


@dataclass
class RunResult:
    tool: str
    repo: str
    repo_path: str
    status: str
    exit_code: int | None
    duration_sec: float
    error_count: int | None
    command: list[str]
    log_path: str
    notes: list[str]


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", help="JSON config listing repos and tool args")
    parser.add_argument(
        "--tools",
        default=",".join(DEFAULT_TOOLS),
        help="Comma-separated subset of tools to run: dx,pyright,mypy",
    )
    parser.add_argument(
        "--out-dir",
        default=None,
        help="Report directory. Default: reports/realworld/<timestamp>",
    )
    parser.add_argument(
        "--timeout-sec",
        type=int,
        default=180,
        help="Per-tool timeout in seconds",
    )
    parser.add_argument(
        "--json-only",
        action="store_true",
        help="Skip markdown output and console table",
    )
    return parser.parse_args()


def load_config(path: Path) -> dict[str, Any]:
    with path.open() as f:
        return json.load(f)


def ensure_out_dir(path: Path | None) -> Path:
    if path is not None:
        path.mkdir(parents=True, exist_ok=True)
        return path
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    out_dir = Path("reports") / "realworld" / stamp
    out_dir.mkdir(parents=True, exist_ok=True)
    return out_dir


def slugify(text: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]+", "-", text).strip("-").lower() or "repo"


def normalize_command(value: Any) -> list[str] | None:
    if value is None:
        return None
    if isinstance(value, list):
        return [str(part) for part in value]
    if isinstance(value, str):
        return shlex.split(value)
    raise TypeError(f"unsupported command shape: {value!r}")


def expand_parts(parts: list[str], repo_path: Path, config_dir: Path) -> list[str]:
    placeholders = {
        "{repo_path}": str(repo_path),
        "{config_dir}": str(config_dir),
    }
    expanded: list[str] = []
    for part in parts:
        out = part
        for key, value in placeholders.items():
            out = out.replace(key, value)
        expanded.append(out)
    return expanded


def resolve_binary(name: str, tool_defaults: dict[str, Any], config_dir: Path) -> str:
    env_name = name.upper()
    if env_name == "DX":
        env_name = "DX"
    binary = os.environ.get(env_name)
    if binary:
        return binary
    configured = tool_defaults.get(name, {}).get("binary")
    if configured:
        configured_path = Path(configured)
        if not configured_path.is_absolute():
            config_candidate = (config_dir / configured_path).resolve()
            if config_candidate.exists():
                return str(config_candidate)
            cwd_candidate = (Path.cwd() / configured_path).resolve()
            if cwd_candidate.exists():
                return str(cwd_candidate)
        return str(configured)
    return name


def tool_default_args(tool: str, repo_tool_cfg: dict[str, Any]) -> list[str]:
    args = normalize_command(repo_tool_cfg.get("args")) or []
    if tool == "pyright":
        if "--outputjson" not in args:
            return ["--outputjson", *args]
        return args
    return args


def resolve_command(
    tool: str,
    repo_cfg: dict[str, Any],
    tool_defaults: dict[str, Any],
    config_dir: Path,
    repo_path: Path,
) -> list[str]:
    repo_tool_cfg = repo_cfg.get("tools", {}).get(tool, {})
    default_tool_cfg = tool_defaults.get(tool, {})
    explicit = normalize_command(repo_tool_cfg.get("command"))
    if explicit is not None:
        return expand_parts(explicit, repo_path, config_dir)

    binary = resolve_binary(tool, tool_defaults, config_dir)
    args = tool_default_args(tool, repo_tool_cfg)
    if not args:
        args = normalize_command(default_tool_cfg.get("args")) or []
        if tool == "pyright" and "--outputjson" not in args:
            args = ["--outputjson", *args]
    return expand_parts([binary, *args], repo_path, config_dir)


def resolve_repo_path(repo_cfg: dict[str, Any], config_dir: Path) -> Path:
    repo_path = Path(repo_cfg["path"])
    if repo_path.is_absolute():
        return repo_path
    return (config_dir / repo_path).resolve()


def command_exists(command: list[str], cwd: Path) -> bool:
    exe = command[0]
    exe_path = Path(exe)
    if exe_path.is_absolute():
        return exe_path.exists()
    if "/" in exe:
        return (cwd / exe_path).exists()
    return shutil.which(exe) is not None


def count_errors(tool: str, output: str) -> int | None:
    if tool == "dx":
        return len(DX_ERROR_RE.findall(output))
    if tool == "mypy":
        return len(MYPY_ERROR_RE.findall(output))
    if tool == "pyright":
        stripped = output.strip()
        if stripped.startswith("{"):
            try:
                payload = json.loads(stripped)
            except json.JSONDecodeError:
                return len(PYRIGHT_TEXT_ERROR_RE.findall(output))
            diagnostics = payload.get("generalDiagnostics", [])
            return sum(1 for item in diagnostics if item.get("severity") == "error")
        return len(re.findall(r"\berror\b", output, flags=re.IGNORECASE))
    return None


def run_tool(
    tool: str,
    repo_cfg: dict[str, Any],
    tool_defaults: dict[str, Any],
    config_dir: Path,
    out_dir: Path,
    timeout_sec: int,
) -> RunResult:
    repo_name = repo_cfg["name"]
    repo_path = resolve_repo_path(repo_cfg, config_dir)
    command = resolve_command(tool, repo_cfg, tool_defaults, config_dir, repo_path)
    notes: list[str] = []
    log_name = f"{slugify(repo_name)}__{tool}.log"
    log_path = out_dir / log_name

    if not repo_path.exists():
        notes.append("repo path does not exist")
        log_path.write_text("")
        return RunResult(
            tool=tool,
            repo=repo_name,
            repo_path=str(repo_path),
            status="missing_repo",
            exit_code=None,
            duration_sec=0.0,
            error_count=None,
            command=command,
            log_path=str(log_path),
            notes=notes,
        )

    if not command_exists(command, repo_path):
        notes.append("tool binary not found")
        log_path.write_text("")
        return RunResult(
            tool=tool,
            repo=repo_name,
            repo_path=str(repo_path),
            status="missing_tool",
            exit_code=None,
            duration_sec=0.0,
            error_count=None,
            command=command,
            log_path=str(log_path),
            notes=notes,
        )

    env = os.environ.copy()
    extra_env = repo_cfg.get("tools", {}).get(tool, {}).get("env", {})
    for key, value in extra_env.items():
        env[str(key)] = str(value)

    started = time.time()
    try:
        completed = subprocess.run(
            command,
            cwd=repo_path,
            capture_output=True,
            text=True,
            timeout=timeout_sec,
            env=env,
        )
        output = completed.stdout + completed.stderr
        duration = time.time() - started
        log_path.write_text(output)
        errors = count_errors(tool, output)
        status = "ok"
        if completed.returncode not in (0, 1):
            status = "crash"
            notes.append(f"unexpected exit code {completed.returncode}")
        elif completed.returncode == 1:
            status = "errors"
        return RunResult(
            tool=tool,
            repo=repo_name,
            repo_path=str(repo_path),
            status=status,
            exit_code=completed.returncode,
            duration_sec=duration,
            error_count=errors,
            command=command,
            log_path=str(log_path),
            notes=notes,
        )
    except subprocess.TimeoutExpired as exc:
        output = (exc.stdout or "") + (exc.stderr or "")
        log_path.write_text(output)
        notes.append(f"timed out after {timeout_sec}s")
        return RunResult(
            tool=tool,
            repo=repo_name,
            repo_path=str(repo_path),
            status="timeout",
            exit_code=None,
            duration_sec=time.time() - started,
            error_count=None,
            command=command,
            log_path=str(log_path),
            notes=notes,
        )


def aggregate_by_tool(results: list[RunResult]) -> list[dict[str, Any]]:
    out = []
    for tool in DEFAULT_TOOLS:
        tool_results = [result for result in results if result.tool == tool]
        if not tool_results:
            continue
        out.append(
            {
                "tool": tool,
                "repos": len(tool_results),
                "ok": sum(result.status == "ok" for result in tool_results),
                "errors": sum(result.status == "errors" for result in tool_results),
                "missing_tool": sum(result.status == "missing_tool" for result in tool_results),
                "timeout": sum(result.status == "timeout" for result in tool_results),
                "crash": sum(result.status == "crash" for result in tool_results),
                "total_errors": sum(result.error_count or 0 for result in tool_results),
                "total_duration_sec": round(sum(result.duration_sec for result in tool_results), 3),
            }
        )
    return out


def markdown_report(results: list[RunResult], aggregates: list[dict[str, Any]]) -> str:
    lines = [
        "# Real-World Checker Comparison",
        "",
        "## Tool Summary",
        "",
        "| Tool | Repos | OK | Errors | Missing Tool | Timeout | Crash | Total Errors | Total Sec |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for item in aggregates:
        lines.append(
            f"| {item['tool']} | {item['repos']} | {item['ok']} | {item['errors']} | "
            f"{item['missing_tool']} | {item['timeout']} | {item['crash']} | "
            f"{item['total_errors']} | {item['total_duration_sec']:.2f} |"
        )

    lines.extend(
        [
            "",
            "## Per-Run Detail",
            "",
            "| Repo | Tool | Status | Errors | Sec | Exit | Log |",
            "| --- | --- | --- | ---: | ---: | ---: | --- |",
        ]
    )
    for result in results:
        errors = "-" if result.error_count is None else str(result.error_count)
        exit_code = "-" if result.exit_code is None else str(result.exit_code)
        log_rel = Path(result.log_path).name
        lines.append(
            f"| {result.repo} | {result.tool} | {result.status} | {errors} | "
            f"{result.duration_sec:.2f} | {exit_code} | `{log_rel}` |"
        )
    return "\n".join(lines) + "\n"


def console_table(results: list[RunResult]) -> str:
    headers = ("Repo", "Tool", "Status", "Errors", "Sec")
    rows = []
    for result in results:
        rows.append(
            (
                result.repo,
                result.tool,
                result.status,
                "-" if result.error_count is None else str(result.error_count),
                f"{result.duration_sec:.2f}",
            )
        )
    widths = [len(header) for header in headers]
    for row in rows:
        for idx, cell in enumerate(row):
            widths[idx] = max(widths[idx], len(cell))
    parts = [
        "  ".join(header.ljust(widths[idx]) for idx, header in enumerate(headers)),
        "  ".join("-" * widths[idx] for idx in range(len(headers))),
    ]
    for row in rows:
        parts.append("  ".join(cell.ljust(widths[idx]) for idx, cell in enumerate(row)))
    return "\n".join(parts)


def main() -> int:
    args = parse_args()
    config_path = Path(args.config).resolve()
    config_dir = config_path.parent
    config = load_config(config_path)
    selected_tools = [tool.strip() for tool in args.tools.split(",") if tool.strip()]
    invalid = [tool for tool in selected_tools if tool not in DEFAULT_TOOLS]
    if invalid:
        print(f"unsupported tools: {', '.join(invalid)}", file=sys.stderr)
        return 2

    out_dir = ensure_out_dir(Path(args.out_dir) if args.out_dir else None)
    repos = config.get("repos", [])
    tool_defaults = config.get("tool_defaults", {})

    results: list[RunResult] = []
    for repo_cfg in repos:
        repo_name = repo_cfg.get("name")
        repo_path = repo_cfg.get("path")
        if not repo_name or not repo_path:
            print(f"skipping invalid repo entry: {repo_cfg!r}", file=sys.stderr)
            continue
        for tool in selected_tools:
            if tool not in repo_cfg.get("tools", {}):
                continue
            result = run_tool(
                tool=tool,
                repo_cfg=repo_cfg,
                tool_defaults=tool_defaults,
                config_dir=config_dir,
                out_dir=out_dir,
                timeout_sec=args.timeout_sec,
            )
            results.append(result)

    payload = {
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "config": str(config_path),
        "out_dir": str(out_dir.resolve()),
        "results": [asdict(result) for result in results],
        "aggregates": aggregate_by_tool(results),
    }

    json_path = out_dir / "report.json"
    json_path.write_text(json.dumps(payload, indent=2) + "\n")

    if not args.json_only:
        md_path = out_dir / "report.md"
        md_path.write_text(markdown_report(results, payload["aggregates"]))
        print(console_table(results))
        print()
        print(f"json: {json_path}")
        print(f"markdown: {md_path}")
    else:
        print(json_path)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
