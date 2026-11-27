#!/usr/bin/env python3
"""Summarize Criterion results as Markdown and flag regressions.

Reads `$CRITERION_HOME` (or `engine/target/criterion`), prints a Markdown
table (appended to `$GITHUB_STEP_SUMMARY` when set), and emits a GitHub
`::warning::` annotation for each benchmark slower than its baseline by more
than `--threshold` (default 20%) with a confidence interval clear of noise.
Never fails the job.
"""

import argparse
import json
import os
import pathlib
import sys


def load(path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return None


def fmt_time(ns):
    for unit, scale in (("s", 1e9), ("ms", 1e6), ("µs", 1e3)):
        if ns >= scale:
            return f"{ns / scale:.2f} {unit}"
    return f"{ns:.0f} ns"


def collect(root, baseline):
    rows = []
    for bench_file in sorted(root.glob("**/new/benchmark.json")):
        bench_dir = bench_file.parent.parent
        meta = load(bench_file) or {}
        new = load(bench_dir / "new" / "estimates.json")
        if not new:
            continue
        row = {
            "id": meta.get("full_id", str(bench_dir.relative_to(root))),
            "mean": new["mean"]["point_estimate"],
            "elements": (meta.get("throughput") or {}).get("Elements"),
            "base": None,
            "change": None,
            "change_lo": None,
        }
        base = load(bench_dir / baseline / "estimates.json")
        change = load(bench_dir / "change" / "estimates.json")
        if base and change:
            row["base"] = base["mean"]["point_estimate"]
            row["change"] = change["mean"]["point_estimate"]
            ci = change["mean"]["confidence_interval"]
            row["change_lo"] = ci["lower_bound"]
        rows.append(row)
    return rows


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--baseline", default="base")
    parser.add_argument("--threshold", type=float, default=0.20)
    parser.add_argument("--title", default="Engine benchmarks")
    args = parser.parse_args()

    root = pathlib.Path(
        os.environ.get("CRITERION_HOME", "engine/target/criterion")
    )
    rows = collect(root, args.baseline)
    compared = any(r["change"] is not None for r in rows)

    lines = [f"## {args.title}", ""]
    if not rows:
        lines.append(f"No Criterion results found under `{root}`.")
    else:
        header = "| Benchmark | Mean | Per node |"
        sep = "| --- | ---: | ---: |"
        if compared:
            header += f" {args.baseline} | Change |"
            sep += " ---: | ---: |"
        lines += [header, sep]

    regressions = []
    for r in rows:
        per_node = (
            fmt_time(r["mean"] / r["elements"]) if r["elements"] else "—"
        )
        line = f"| `{r['id']}` | {fmt_time(r['mean'])} | {per_node} |"
        if compared:
            if r["change"] is None:
                line += " — | new |"
            else:
                pct = r["change"] * 100
                regressed = (
                    r["change"] > args.threshold
                    and r["change_lo"] > args.threshold / 2
                )
                improved = r["change"] < -args.threshold
                mark = " ⚠️" if regressed else (" ✅" if improved else "")
                line += f" {fmt_time(r['base'])} | {pct:+.1f}%{mark} |"
                if regressed:
                    regressions.append((r["id"], pct))
        lines.append(line)

    if compared:
        lines += [
            "",
            f"⚠️ = slower than `{args.baseline}` by more than "
            f"{args.threshold:.0%}; ✅ = faster by more than "
            f"{args.threshold:.0%}. Shared CI runners are noisy, so treat "
            "single-run swings as hints, not verdicts.",
        ]

    text = "\n".join(lines) + "\n"
    print(text)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as fh:
            fh.write(text)

    for bench_id, pct in regressions:
        print(
            f"::warning title=Benchmark regression::{bench_id} is "
            f"{pct:+.1f}% vs {args.baseline}"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
