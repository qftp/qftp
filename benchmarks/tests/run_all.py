"""Unified runner for executing all (or a subset of) download benchmark scenarios."""

import argparse
from pathlib import Path
import subprocess
import sys
import time

import utils

ALL_TEST_IDS = list(range(1, 11))


def parse_test_selection(spec: str) -> list[int]:
    """Parse test IDs like `'1-10'`, `'1,3,6,9,10'`, or `'1-4,6,9-10'`."""
    selected: list[int] = []
    for raw in spec.split(","):
        token = raw.strip()
        if not token:
            continue
        if "-" in token:
            lo_s, hi_s = token.split("-", 1)
            lo, hi = int(lo_s), int(hi_s)
            if lo > hi:
                raise ValueError(f"Invalid test range '{token}'")
            for tid in range(lo, hi + 1):
                if tid not in ALL_TEST_IDS:
                    raise ValueError(f"Unknown test ID {tid} (valid: 1..10)")
                if tid not in selected:
                    selected.append(tid)
        else:
            tid = int(token)
            if tid not in ALL_TEST_IDS:
                raise ValueError(f"Unknown test ID {tid} (valid: 1..10)")
            if tid not in selected:
                selected.append(tid)
    if not selected:
        raise ValueError("No tests selected.")
    return selected


def main():
    tests_dir = Path(__file__).resolve().parent
    parser = argparse.ArgumentParser(
        description="Run the file transfer download benchmark suite (tests 1-10)."
    )
    parser.add_argument(
        "--tests",
        type=str,
        default="1-10",
        help="Comma-separated test numbers or ranges to run (e.g. '1-10', '3,6,9,10')",
    )
    parser.add_argument(
        "--tools",
        type=str,
        default="all",
        help=(
            "Comma-separated subset of tools or presets "
            f"(presets: {', '.join(utils.tool_presets.keys())})"
        ),
    )
    parser.add_argument(
        "--reps",
        type=int,
        default=1,
        help="Number of repetitions per data point",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=None,
        help="Optional per-transfer timeout override in seconds (defaults to each test's own timeout)",
    )
    parser.add_argument(
        "--output-dir",
        type=str,
        default=str(tests_dir),
        help="Directory where results<N>.csv files are written",
    )
    parser.add_argument(
        "--quick",
        action="store_true",
        help="Run reduced parameter grids for fast smoke verification",
    )
    args = parser.parse_args()

    try:
        test_ids = parse_test_selection(args.tests)
        selected_tools = utils.resolve_tools(args.tools)
    except ValueError as exc:
        parser.error(str(exc))

    out_dir = Path(args.output_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    tools_arg = ",".join(selected_tools)

    suite_start = time.monotonic()
    summary: list[tuple[int, str, float]] = []

    print(
        f"Running tests {test_ids} | tools={tools_arg} | reps={args.reps} | quick={args.quick}",
        flush=True,
    )

    for tid in test_ids:
        script = tests_dir / f"test{tid}.py"
        out_csv = out_dir / f"results{tid}.csv"
        cmd = [
            sys.executable,
            str(script),
            "--tools",
            tools_arg,
            "--reps",
            str(args.reps),
            "--output",
            str(out_csv),
        ]
        if args.timeout is not None:
            cmd += ["--timeout", str(args.timeout)]
        if args.quick:
            cmd.append("--quick")

        print(f"\n================ Starting Test {tid} ================", flush=True)
        t0 = time.monotonic()
        try:
            proc = subprocess.run(cmd)
            elapsed = time.monotonic() - t0
            status = "OK" if proc.returncode == 0 else f"EXIT {proc.returncode}"
            summary.append((tid, status, elapsed))
        except KeyboardInterrupt:
            elapsed = time.monotonic() - t0
            summary.append((tid, "INTERRUPTED", elapsed))
            break

    total_elapsed = time.monotonic() - suite_start
    print("\n================ Suite Summary ================")
    for tid, status, elapsed in summary:
        print(f"  test{tid}.py: {status} ({elapsed:.1f}s)")
    print(f"Total elapsed: {total_elapsed:.1f}s ({total_elapsed / 60.0:.2f} min)")

    if any(status != "OK" for _, status, _ in summary):
        sys.exit(1)


if __name__ == "__main__":
    main()
