#!/usr/bin/env python3
"""Run every perfbench item through its bench.sh and write BENCHMARKS.md.

usage: ./produce_md.py [--runs N] [--python-runs N] [--items a,b] [--out FILE]
                       [--timeout SECONDS]

The harness output is parsed line by line, so this script stays in sync with
harness.sh as long as the section headers and the two report lines keep their
shape. Anything unparsable degrades to a "-" cell and the raw log is kept for
the failing item.
"""

import argparse
import datetime
import os
import platform
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
# Column order for the tables; every name any bench.sh may print, oldest script
# variants included (loopmath still carries its own copy of the harness).
ALL_BACKENDS = ["C", "Sealion AOT", "Sealion (Cache)", "Sealion JIT", "NodeJS", "Python"]
TIMING_RE = re.compile(r"^(?P<name>.+?)\s+(?P<mean>[\d.]+) ms/run\s+worst\s+(?P<worst>[\d.]+) ms\s+\((?P<runs>\d+) runs\)$")
CHECKSUM_RE = re.compile(r"^(?P<name>.+?)\s\s+(?P<value>\S.*)$")


def discover(selected):
    items = sorted(p.name for p in HERE.iterdir() if p.is_dir() and (p / "bench.sh").is_file())
    if not selected:
        return items
    unknown = sorted(set(selected) - set(items))
    if unknown:
        sys.exit("unknown item(s): %s\nknown: %s" % (", ".join(unknown), ", ".join(items)))
    return [i for i in items if i in selected]


def shell(cmd, cwd=None):
    try:
        out = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=30)
        return out.stdout.strip() if out.returncode == 0 else ""
    except (OSError, subprocess.SubprocessError):
        return ""


def tool_versions():
    cc = shell([os.environ.get("CC") or "cc", "--version"]).splitlines()
    sealion = shell(["sealionjs", "--version"]).splitlines()
    node = shell(["node", "--version"])
    return {
        "cc": cc[0] if cc else "not found",
        "sealionjs": sealion[0] if sealion else "not found",
        "node": node or "not found",
    }


def git_info():
    top = shell(["git", "rev-parse", "--show-toplevel"], HERE)
    if not top:
        return {"commit": "unknown", "subject": "", "dirty": False, "branch": ""}
    log = shell(["git", "log", "-1", "--format=%h%n%s"], HERE).splitlines()
    dirty = bool(shell(["git", "status", "--porcelain", "--", ":(exclude)perfbench/*/build/"], HERE))
    return {
        "commit": log[0] if log else "unknown",
        "subject": log[1] if len(log) > 1 else "",
        "branch": shell(["git", "rev-parse", "--abbrev-ref", "HEAD"], HERE),
        "dirty": dirty,
    }


def parse(text):
    """Split harness.sh output into compile, checksum and timing maps."""
    result = {"compile": {}, "checksums": {}, "timings": {}, "checksum_ok": None, "notes": []}
    section = None
    for raw in text.splitlines():
        line = raw.rstrip()
        stripped = line.strip()
        if not stripped:
            continue
        if stripped.startswith("compile time"):
            for part in re.split(r"\s{3,}", stripped[len("compile time"):].strip()):
                name, _, value = part.partition(": ")
                name = name.strip().replace("(JIT artifact)", "JIT").replace("Sealion  ", "Sealion ")
                result["compile"][name] = value.strip()
            continue
        if stripped.lower().startswith(("note:", "warning:", "error:")):
            result["notes"].append(stripped)
            continue
        if stripped == "checksums":
            section = "checksums"
            continue
        if stripped.startswith("checksums match"):
            result["checksum_ok"] = True
            section = None
            continue
        if stripped.startswith("checksum mismatch"):
            result["checksum_ok"] = False
            section = None
            continue
        if stripped.startswith("timings"):
            section = "timings"
            continue
        if stripped.startswith("relative to C"):
            section = "ratios"
            continue
        if section == "checksums":
            match = CHECKSUM_RE.match(raw.rstrip())
            if match:
                result["checksums"][match["name"].strip()] = match["value"].strip()
        elif section == "timings":
            match = TIMING_RE.match(stripped)
            if match:
                result["timings"][match["name"]] = (float(match["mean"]), float(match["worst"]), int(match["runs"]))
    return result


def run_item(item, runs, python_runs, timeout):
    env = dict(os.environ)
    if runs:
        env["RUNS"] = str(runs)
    if python_runs:
        env["PYTHON_RUNS"] = str(python_runs)
    script = HERE / item / "bench.sh"
    standalone = "harness.sh" not in script.read_text(encoding="utf-8", errors="replace")
    try:
        out = subprocess.run(["bash", str(script)], cwd=script.parent, env=env,
                             capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        out = None
        error = "timed out after %ds" % timeout
    else:
        error = "" if out.returncode == 0 else "exit status %d" % out.returncode
    parsed = parse(out.stdout) if out is not None else parse("")
    parsed.update(ok=not error, error=error, standalone=standalone,
                  log=(out.stdout + out.stderr) if out is not None else "")
    return parsed


def cell(result, backend):
    if not result.get("ok"):
        return "failed"
    timing = result["timings"].get(backend)
    if not timing:
        return "—"
    mean = timing[0]
    baseline = result["timings"].get("C")
    return "%.1f (%.2fx)" % (mean, mean / baseline[0]) if baseline else "%.1f" % mean


def compile_cell(result, backend):
    if backend == "C" and not result.get("ok"):
        return "failed"
    return result["compile"].get(backend, "—")


def checksum_cell(result):
    if not result.get("ok"):
        return "failed"
    if result["checksum_ok"] is None:
        return "—"
    return "ok" if result["checksum_ok"] else "**mismatch**"


def render(items, results, meta):
    used = [b for b in ALL_BACKENDS if any(b in results[item]["timings"] for item in items)]
    lines = ["# Benchmarks", ""]
    lines.append("Generated %s by `perfbench/produce_md.py`." % meta["timestamp"])
    commit = meta["git"]["commit"] + (" (dirty)" if meta["git"]["dirty"] else "")
    subject = (" " + meta["git"]["subject"]) if meta["git"]["subject"] else ""
    lines.append("")
    lines.append("* commit: `%s`%s" % (commit, subject))
    lines.append("* branch: `%s`" % meta["git"]["branch"])
    lines.append("* host: %s, %s, %d CPUs" % (meta["cpu"], meta["platform"], meta["cpus"]))
    lines.append("* runs: %d per backend, %d for Python; per-run means, each run is a fresh "
                 "process so startup (~1 ms) is included" % (meta["runs"], meta["python_runs"]))
    lines.append("* toolchain: %s | %s | node %s" % (meta["tools"]["cc"], meta["tools"]["sealionjs"], meta["tools"]["node"]))
    lines.append("* C reference built with `-O2 -fno-pic -no-pie`; Sealion AOT with `sealionjs --no-pic`")
    lines.append("")

    lines += ["## Runtime", "", "| item | " + " | ".join(used) + " | checksums |",
              "| --- | " + " | ".join("---:" for _ in used) + " | --- |"]
    for item in items:
        result = results[item]
        lines.append("| [%s](%s/bench.sh) | %s | %s |" % (
            item, item, " | ".join(cell(result, b) for b in used), checksum_cell(result)))
    lines += ["", "Cells are ms per run, with the ratio to the C reference in parentheses. "
              "A dash means the backend does not apply to that item."]

    lines += ["", "## Compile time", "", "| item | " + " | ".join(used) + " |",
              "| --- | " + " | ".join("---:" for _ in used) + " |"]
    for item in items:
        result = results[item]
        lines.append("| %s | %s |" % (item, " | ".join(compile_cell(result, b) for b in used)))

    notes = [(item, note) for item in items for note in results[item].get("notes", [])]
    notes += [(item, "standalone `bench.sh`, not `harness.sh`: its backend names and what they time are that script's own")
              for item in items if results[item].get("standalone")]
    if notes:
        lines += ["", "## Notes", ""]
        lines += ["* `%s`: %s" % (item, note) for item, note in notes]

    failures = [(item, results[item]) for item in items if not results[item].get("ok")]
    if failures:
        lines += ["", "## Failures", ""]
        for item, result in failures:
            lines.append("* `%s`: %s" % (item, result["error"]))
            tail = [line for line in result["log"].strip().splitlines()[-3:] if line.strip()]
            lines += ["  ```", *["  " + line for line in tail], "  ```"]

    return "\n".join(lines).rstrip() + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runs", type=int, default=int(os.environ.get("RUNS", 50)),
                        help="timed runs per backend (default 50)")
    parser.add_argument("--python-runs", type=int, default=int(os.environ.get("PYTHON_RUNS", 10)),
                        help="timed runs for Python (default 10)")
    parser.add_argument("--items", default="", help="comma separated item names (default: all)")
    parser.add_argument("--out", default=str(HERE / "BENCHMARKS.md"), help="output file")
    parser.add_argument("--timeout", type=int, default=1800, help="per-item timeout in seconds")
    args = parser.parse_args()

    selected = [part.strip() for part in args.items.split(",") if part.strip()]
    items = discover(selected)
    if not items:
        sys.exit("no items found")

    results = {}
    for index, item in enumerate(items, start=1):
        started = datetime.datetime.now()
        print("[%d/%d] %s ..." % (index, len(items), item), end=" ", file=sys.stderr, flush=True)
        results[item] = run_item(item, args.runs, args.python_runs, args.timeout)
        elapsed = (datetime.datetime.now() - started).total_seconds()
        print("%s (%.1fs)" % ("ok" if results[item]["ok"] else "FAILED", elapsed), file=sys.stderr, flush=True)

    now = datetime.datetime.now().astimezone()
    meta = {
        "timestamp": now.strftime("%Y-%m-%d %H:%M:%S %Z (UTC%z)"),
        "git": git_info(),
        "cpu": _cpu_model(),
        "platform": platform.platform(terse=True),
        "cpus": os.cpu_count() or 1,
        "runs": args.runs,
        "python_runs": args.python_runs,
        "tools": tool_versions(),
    }
    Path(args.out).write_text(render(items, results, meta), encoding="utf-8")
    print("wrote %s" % args.out, file=sys.stderr)
    return 0 if all(result["ok"] for result in results.values()) else 1


def _cpu_model():
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.machine()


if __name__ == "__main__":
    sys.exit(main())
