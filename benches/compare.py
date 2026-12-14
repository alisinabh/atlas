#!/usr/bin/env python3
"""Benchmarks two checkouts of Atlas against each other and writes a Markdown report.

Each side is built and measured with its own benches/ against its own source, and results are
matched by criterion benchmark id. Both sides are built first, then run in turns, main and then
the pull request, for a number of rounds. The report shows per benchmark the median over the
rounds of criterion's estimate of the time per iteration (the middle value criterion prints) and
the change of the pull request relative to main. A main without benches/Cargo.toml has nothing to
compare with, so the report then shows the pull request alone.

The `bench` label on a pull request runs this in .github/workflows/bench.yml. Locally:

    git worktree add ../atlas-main origin/main
    python3 benches/compare.py --main ../atlas-main --pr . > report.md

Exits with 1 when a side fails to build or run; the report then shows the end of its output.
Python 3 standard library only.
"""

from __future__ import annotations

import argparse
import collections
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from pathlib import Path

# The first line of the report, which the workflow finds its comment by
MARKER = "<!-- atlas-bench -->"

# GitHub refuses comments longer than 65536 characters
MAX_REPORT_LENGTH = 60000

TAIL_LINES = 40
TAIL_LINE_WIDTH = 300
ANSI_ESCAPE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")

UNITS = [("s", 1e9), ("ms", 1e6), ("µs", 1e3), ("ns", 1.0)]


@dataclass
class Side:
    title: str  # in sentences
    header: str  # in table headers
    checkout: Path
    commit: str = "unknown"
    has_benches: bool = True
    executables: list[Path] = field(default_factory=list)
    # One mapping of benchmark id to nanoseconds per round, in the order criterion ran them
    rounds: list[dict[str, float]] = field(default_factory=list)

    def ids(self) -> list[str]:
        ids: dict[str, None] = {}
        for results in self.rounds:
            ids.update(dict.fromkeys(results))
        return list(ids)

    def values(self, bench_id: str) -> list[float | None]:
        return [results.get(bench_id) for results in self.rounds]

    def median(self, bench_id: str) -> float | None:
        values = [value for value in self.values(bench_id) if value is not None]
        return statistics.median(values) if values else None


@dataclass
class Failure:
    side: Side
    what: str
    tail: list[str]


class SideFailed(Exception):
    def __init__(self, failure: Failure):
        super().__init__(failure.what)
        self.failure = failure


def log(message: str) -> None:
    print(message, file=sys.stderr, flush=True)


def start_group(title: str) -> None:
    log(f"::group::{title}" if os.environ.get("GITHUB_ACTIONS") == "true" else f"==> {title}")


def end_group() -> None:
    if os.environ.get("GITHUB_ACTIONS") == "true":
        log("::endgroup::")


def clean_line(line: str) -> str:
    line = ANSI_ESCAPE.sub("", line.rstrip("\r\n"))
    return line if len(line) <= TAIL_LINE_WIDTH else line[: TAIL_LINE_WIDTH - 1] + "…"


def run_streaming(cmd: list[str], *, cwd: Path | None = None, env=None, stdout=None):
    """Runs a command and copies its output to the log.

    Returns the exit status (None if it could not start) and the last lines of the output. With
    `stdout` given, only stderr is copied and kept, and stdout goes to that file.
    """
    tail: collections.deque[str] = collections.deque(maxlen=TAIL_LINES)
    try:
        process = subprocess.Popen(
            cmd,
            cwd=cwd,
            env=env,
            stdout=stdout if stdout is not None else subprocess.PIPE,
            stderr=subprocess.PIPE if stdout is not None else subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
    except OSError as error:
        return None, [f"{cmd[0]}: {error}"]

    output = process.stderr if stdout is not None else process.stdout
    for line in output:
        sys.stderr.write(line)
        tail.append(clean_line(line))
    sys.stderr.flush()

    return process.wait(), list(tail)


def git_commit(checkout: Path) -> str:
    try:
        commit = subprocess.run(
            ["git", "-C", str(checkout), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        changes = subprocess.run(
            ["git", "-C", str(checkout), "status", "--porcelain", "--untracked-files=no"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "unknown"

    return commit[:7] + (" with uncommitted changes" if changes else "")


def build(side: Side, target_dir: Path) -> None:
    """Builds the benchmarks of a side and records the paths of their executables"""
    cmd = [
        "cargo",
        "bench",
        "--manifest-path",
        str(side.checkout / "benches" / "Cargo.toml"),
        "--locked",
        "--no-run",
        "--message-format=json-render-diagnostics",
        "--target-dir",
        str(target_dir),
    ]

    with tempfile.TemporaryFile(mode="w+", encoding="utf-8") as messages:
        status, tail = run_streaming(cmd, stdout=messages)
        if status != 0:
            raise SideFailed(Failure(side, "failed to build", tail))

        messages.seek(0)
        for line in messages:
            try:
                message = json.loads(line)
            except ValueError:
                continue
            if (
                message.get("reason") == "compiler-artifact"
                and "bench" in message.get("target", {}).get("kind", [])
                and message.get("executable")
            ):
                executable = Path(message["executable"])
                if executable not in side.executables:
                    side.executables.append(executable)

    if not side.executables:
        raise SideFailed(Failure(side, "built no benchmark executable", tail))


def read_results(criterion_home: Path) -> dict[str, float]:
    """Reads the estimates criterion saved, by benchmark id, in the order they were measured.

    Criterion writes `<id>/new/estimates.json` even without its default features. Its typical
    estimate, the middle value it prints, is the slope of the linear regression when there is one
    and the mean otherwise.
    """
    found = []
    for benchmark_file in criterion_home.rglob("benchmark.json"):
        if benchmark_file.parent.name != "new":
            continue
        benchmark = json.loads(benchmark_file.read_text(encoding="utf-8"))
        estimates = json.loads(
            (benchmark_file.parent / "estimates.json").read_text(encoding="utf-8")
        )
        typical = estimates.get("slope") or estimates["mean"]
        found.append(
            (
                benchmark_file.stat().st_mtime_ns,
                benchmark["full_id"],
                float(typical["point_estimate"]),
            )
        )

    return {bench_id: value for _, bench_id, value in sorted(found)}


def run_round(side: Side, number: int, args, criterion_home: Path) -> None:
    if criterion_home.exists():
        shutil.rmtree(criterion_home)
    criterion_home.mkdir(parents=True)

    env = dict(os.environ, CRITERION_HOME=str(criterion_home))
    criterion_args = [
        "--bench",
        "--noplot",
        "--warm-up-time",
        f"{args.warm_up_time:g}",
        "--measurement-time",
        f"{args.measurement_time:g}",
    ]

    tail: list[str] = []
    for executable in side.executables:
        # Cargo runs benchmarks in the directory of their package
        status, tail = run_streaming(
            [str(executable), *criterion_args], cwd=side.checkout / "benches", env=env
        )
        if status != 0:
            what = f"failed in round {number} of {args.rounds}"
            if status is not None:
                what += f" (exit status {status})"
            raise SideFailed(Failure(side, what, tail))

    results = read_results(criterion_home)
    if not results:
        raise SideFailed(Failure(side, f"reported no results in round {number}", tail))
    side.rounds.append(results)


def pick_unit(values: list[float]) -> tuple[str, float]:
    smallest = min(values)
    for unit, scale in UNITS:
        if smallest >= scale:
            return unit, scale
    return UNITS[-1]


def format_time(value: float | None, unit: tuple[str, float]) -> str:
    if value is None:
        return "-"

    name, scale = unit
    scaled = value / scale
    decimals = 3 if scaled < 10 else 2 if scaled < 100 else 1 if scaled < 1000 else 0
    return f"{scaled:.{decimals}f} {name}"


def id_cell(bench_id: str) -> str:
    """A benchmark id as code in a table cell"""
    text = bench_id.replace("|", "\\|")
    return f"`` {text} ``" if "`" in text else f"`{text}`"


def change_percent(main: float | None, pr: float | None) -> float | None:
    if main is None or pr is None or main == 0:
        return None
    change = (pr - main) / main * 100
    # No "-0.0%"
    return change if round(change, 1) != 0 else 0.0


def code_block(lines: list[str]) -> list[str]:
    text = "\n".join(lines) if lines else "(no output)"
    longest = max((len(run) for run in re.findall(r"`+", text)), default=0)
    fence = "`" * max(3, longest + 1)
    return [fence + "text", text, fence]


def machine() -> str:
    """The runner's name, OS and architecture, CPU model and CPU count, as far as known"""
    parts = []
    if os.environ.get("GITHUB_ACTIONS") == "true":
        parts.append(os.environ.get("RUNNER_NAME", ""))
        parts.append(f"{os.environ.get('RUNNER_OS', '')} {os.environ.get('RUNNER_ARCH', '')}")
    else:
        parts.append(f"{platform.system()} {platform.machine()}")

    cpu = None
    try:
        with open("/proc/cpuinfo", encoding="utf-8") as cpuinfo:
            for line in cpuinfo:
                if line.startswith("model name"):
                    cpu = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    if cpu is None and platform.system() == "Darwin":
        try:
            cpu = subprocess.run(
                ["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True
            ).stdout.strip()
        except OSError:
            pass
    if cpu:
        parts.append(cpu)
    if os.cpu_count():
        parts.append(f"{os.cpu_count()} CPUs")

    return ", ".join(part for part in parts if part)


def rustc_version(checkout: Path) -> str | None:
    try:
        return subprocess.run(
            ["rustc", "--version"], cwd=checkout, capture_output=True, text=True, check=True
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def footer(main: Side, pr: Side, args, results: bool = True) -> list[str]:
    rounds = f"{args.rounds} round{'s' if args.rounds != 1 else ''}"
    if main.has_benches:
        sentences = [
            f"Pull request {pr.commit} against `main` {main.commit}.",
            f"{rounds}, each running `main` and then the pull request,",
        ]
    else:
        sentences = [f"Pull request {pr.commit}; `main` is {main.commit}.", f"{rounds},"]

    environment = machine()
    version = rustc_version(pr.checkout)
    if version:
        environment += f", {version}"
    sentences.append(
        f"{args.warm_up_time:g} s warm-up and {args.measurement_time:g} s measurement per "
        f"benchmark, on {environment}."
    )
    if results and main.has_benches:
        sentences.append(
            f"Hosted runners are noisy: a change within ±{args.threshold:g}% means nothing."
        )
    elif results:
        sentences.append("Hosted runners are noisy.")

    run_id = os.environ.get("GITHUB_RUN_ID")
    if run_id and os.environ.get("GITHUB_REPOSITORY"):
        server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
        url = f"{server}/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{run_id}"
        sentences.append(f"[Workflow run]({url})")

    return ["<sub>" + " ".join(sentences) + "</sub>"]


def results_report(main: Side, pr: Side, args) -> str:
    compared = main.has_benches
    ids = pr.ids() + [bench_id for bench_id in main.ids() if bench_id not in pr.ids()]
    units = {
        bench_id: pick_unit(
            [m for m in (main.median(bench_id), pr.median(bench_id)) if m is not None]
        )
        for bench_id in ids
    }

    lines = [MARKER]
    if compared:
        lines += [
            "### Benchmarks: pull request against `main`",
            "",
            "| Benchmark | `main` | PR | Change | Verdict |",
            "|:--|--:|--:|--:|:--|",
        ]
        one_sided = False
        for bench_id in ids:
            unit = units[bench_id]
            before, after = main.median(bench_id), pr.median(bench_id)
            change = change_percent(before, after)
            one_sided |= change is None
            verdict = ""
            if change is not None and abs(change) > args.threshold:
                verdict = "slower" if change > 0 else "faster"
            lines.append(
                f"| {id_cell(bench_id)} | {format_time(before, unit)} | {format_time(after, unit)} "
                f"| {'-' if change is None else f'{change:+.1f}%'} | {verdict} |"
            )
        lines += [
            "",
            "Median over the rounds of criterion's estimate of the time per iteration; lower is "
            f"better. A change beyond ±{args.threshold:g}% is marked faster or slower."
            + (" A dash: the benchmark does not exist on that side." if one_sided else ""),
        ]
    else:
        lines += [
            "### Benchmarks of the pull request",
            "",
            f"`main` ({main.commit}) has no benchmarks yet (no `benches/Cargo.toml`), so there "
            "is nothing to compare with. These are the numbers of the pull request alone.",
            "",
            "| Benchmark | PR |",
            "|:--|--:|",
        ]
        for bench_id in ids:
            median = format_time(pr.median(bench_id), units[bench_id])
            lines.append(f"| {id_cell(bench_id)} | {median} |")
        lines += [
            "",
            "Median over the rounds of criterion's estimate of the time per iteration; lower is "
            "better.",
        ]

    sides = [main, pr] if compared else [pr]
    details = [
        "",
        "<details>",
        "<summary>Values of each round</summary>",
        "",
        "| Benchmark | Side | "
        + " | ".join(f"Round {number}" for number in range(1, args.rounds + 1))
        + " | Spread |",
        "|:--|:--|" + "--:|" * (args.rounds + 1),
    ]
    for bench_id in ids:
        for side in sides:
            values = side.values(bench_id)
            present = [value for value in values if value is not None]
            if not present:
                continue
            median = statistics.median(present)
            spread = (max(present) - min(present)) / median * 100 if median else 0
            details.append(
                f"| {id_cell(bench_id)} | {side.header} | "
                + " | ".join(format_time(value, units[bench_id]) for value in values)
                + f" | {spread:.1f}% |"
            )
    details += [
        "",
        "Spread: the difference between the largest and the smallest value, relative to the "
        "median.",
        "</details>",
    ]

    tail = ["", *footer(main, pr, args), ""]
    report = "\n".join(lines + details + tail)
    if len(report) > MAX_REPORT_LENGTH:
        lines += ["", "The values of each round are left out: they do not fit in a comment."]
        report = "\n".join(lines + tail)
    return report


def failure_report(failures: list[Failure], main: Side, pr: Side, args) -> str:
    lines = [MARKER, "### Benchmarks: failed", ""]
    for failure in failures:
        lines += [
            f"The benchmarks of **{failure.side.title}** ({failure.side.commit}) {failure.what}. "
            "The end of the output:",
            "",
            *code_block(failure.tail),
            "",
        ]
    lines += footer(main, pr, args, results=False)
    return "\n".join(lines) + "\n"


def write_report(report: str, path: Path | None) -> None:
    if path is None:
        sys.stdout.write(report)
        sys.stdout.flush()
    else:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(report, encoding="utf-8")
        log(f"Report written to {path}")


def positive_float(text: str) -> float:
    value = float(text)
    if not value > 0:
        raise argparse.ArgumentTypeError(f"must be greater than 0: {text}")
    return value


def positive_int(text: str) -> int:
    value = int(text)
    if value < 1:
        raise argparse.ArgumentTypeError(f"must be at least 1: {text}")
    return value


def parse_args(argv: list[str] | None = None):
    parser = argparse.ArgumentParser(
        description="Benchmark a pull request against main and write a Markdown report."
    )
    parser.add_argument("--main", required=True, type=Path, help="checkout of main")
    parser.add_argument("--pr", required=True, type=Path, help="checkout of the pull request")
    parser.add_argument(
        "--report", type=Path, help="file to write the report to (default: standard output)"
    )
    parser.add_argument(
        "--work-dir",
        type=Path,
        help="directory for the build and the results (default: benches/target/compare "
        "in the checkout of the pull request)",
    )
    parser.add_argument("--rounds", type=positive_int, default=5, help="default: %(default)s")
    parser.add_argument(
        "--warm-up-time",
        type=positive_float,
        default=1.0,
        help="criterion's warm-up time per benchmark in seconds (default: %(default)s)",
    )
    parser.add_argument(
        "--measurement-time",
        type=positive_float,
        default=3.0,
        help="criterion's measurement time per benchmark in seconds (default: %(default)s)",
    )
    parser.add_argument(
        "--threshold",
        type=positive_float,
        default=5.0,
        help="change in percent beyond which a benchmark is marked faster or slower "
        "(default: %(default)s)",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    main_side = Side("`main`", "`main`", args.main.resolve())
    pr_side = Side("the pull request", "PR", args.pr.resolve())
    work_dir = (args.work_dir or pr_side.checkout / "benches" / "target" / "compare").resolve()

    for side in (main_side, pr_side):
        side.commit = git_commit(side.checkout)
        side.has_benches = (side.checkout / "benches" / "Cargo.toml").is_file()
    if not main_side.has_benches:
        log(f"{main_side.checkout} has no benches/Cargo.toml: measuring the pull request alone")

    failures = []
    if not pr_side.has_benches:
        failures.append(Failure(pr_side, "are missing", ["no benches/Cargo.toml"]))
    sides = [side for side in (main_side, pr_side) if side.has_benches]

    # Both sides share a target directory, so the second build reuses the dependencies of the first
    # that are the same.
    started = time.monotonic()
    for side in sides:
        start_group(f"Build the benchmarks of {side.title} ({side.commit})")
        try:
            build(side, work_dir / "target")
        except SideFailed as failed:
            failures.append(failed.failure)
        end_group()
    log(f"Built in {time.monotonic() - started:.0f} s")

    if not failures:
        started = time.monotonic()
        try:
            for number in range(1, args.rounds + 1):
                for side in sides:
                    start_group(f"Round {number} of {args.rounds}: {side.title}")
                    try:
                        key = "main" if side is main_side else "pr"
                        run_round(side, number, args, work_dir / "criterion" / key / str(number))
                    finally:
                        end_group()
        except SideFailed as failed:
            failures.append(failed.failure)
        log(f"Ran in {time.monotonic() - started:.0f} s")

    if failures:
        for failure in failures:
            log(f"The benchmarks of {failure.side.title} {failure.what}")
        write_report(failure_report(failures, main_side, pr_side, args), args.report)
        return 1

    write_report(results_report(main_side, pr_side, args), args.report)
    return 0


if __name__ == "__main__":
    sys.exit(main())
