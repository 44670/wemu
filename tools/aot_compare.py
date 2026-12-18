#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Compare trusted native AOT code against the interpreter or another build."""

import argparse
import hashlib
import json
import os
import re
import resource
import statistics
import subprocess
import time
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def sample(binary, args, out, cpu, aot):
    frame = out.with_suffix(".png")
    if frame.exists():
        raise ValueError(f"refusing a stale frame at {frame}")
    command = [
        "taskset",
        "-c",
        str(cpu),
        str(binary),
        *args,
        "--screenshot",
        str(frame),
    ]
    if aot:
        command += ["--aot-dir", str(aot)]
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.monotonic_ns()
    run = subprocess.run(command, check=False, capture_output=True, text=True)
    wall = time.monotonic_ns() - start
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    process = round(
        ((after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)) * 1e9
    )
    out.write_text(run.stderr + run.stdout)
    run.check_returncode()
    guest, sep, endpoint = run.stdout.rpartition("wemu stopped: ")
    if not sep or "insns=" not in endpoint:
        raise ValueError(f"missing stop report in {out}")
    stats = re.search(
        r"^AOT retired=(\d+) calls=(\d+) misses=(\d+)$", run.stderr, re.MULTILINE
    )
    if aot and (not stats or int(stats[1]) == 0):
        raise ValueError(f"no compiled instructions ran, see {out}")
    flags = re.search(r"^wemu eflags=([0-9a-f]+)$", run.stderr, re.MULTILINE)
    if not flags:
        raise ValueError(f"missing EFLAGS in {out}")
    return {
        "wall_ns": wall,
        "cpu_ns": process,
        "endpoint": endpoint.strip(),
        "flags": flags[1],
        "output_sha256": hashlib.sha256(guest.encode()).hexdigest(),
        "frame_sha256": digest(frame) if frame.exists() else None,
        "retired": int(stats[1]) if stats else 0,
        "calls": int(stats[2]) if stats else 0,
        "misses": int(stats[3]) if stats else 0,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--aot-dir", type=Path, required=True)
    parser.add_argument(
        "--baseline-aot-dir",
        type=Path,
        help="compare with this trusted build instead of the interpreter",
    )
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--cpu", type=int, default=min(os.sched_getaffinity(0)))
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--warmups", type=int, default=1)
    parser.add_argument("--frame-sha256", help="require a known reference frame")
    parser.add_argument(
        "runner", nargs=argparse.REMAINDER, help="-- followed by bounded wemu arguments"
    )
    args = parser.parse_args()
    runner = args.runner[1:] if args.runner[:1] == ["--"] else args.runner
    if args.runs <= 0 or args.warmups < 0 or "--max-insns" not in runner:
        parser.error("provide a positive run count and an instruction limit")
    if set(runner) & {
        "--frontend",
        "--sdl2",
        "--sdl-ws",
        "--screenshot",
        "--profile",
        "--aot-dir",
        "--record",
    }:
        parser.error("supply only deterministic headless guest options after --")
    binary = args.binary.resolve()
    args.out_dir.mkdir(exist_ok=False, parents=True)
    baseline = "baseline" if args.baseline_aot_dir else "interpreter"
    modules = {baseline: args.baseline_aot_dir, "aot": args.aot_dir}
    rows = {name: [] for name in modules}
    expected = None
    for index in range(-args.warmups, args.runs):
        for name in list(rows) if index % 2 == 0 else list(reversed(rows)):
            log = args.out_dir / f"{name}-{index + 1}.log"
            result = sample(binary, runner, log, args.cpu, modules[name])
            identity = {
                k: result[k]
                for k in ("endpoint", "flags", "output_sha256", "frame_sha256")
            }
            if expected is None:
                expected = identity
            if expected != identity or (
                args.frame_sha256 and identity["frame_sha256"] != args.frame_sha256
            ):
                raise RuntimeError(f"guest mismatch at {log}: {identity} vs {expected}")
            print(
                f"{name:11} {index + 1:2} wall={result['wall_ns'] / 1e9:.4f}s cpu={result['cpu_ns'] / 1e9:.4f}s retired={result['retired']}",
                flush=True,
            )
            if index >= 0:
                rows[name].append(result)
    medians = {
        name: {
            key: statistics.median(row[key] for row in samples)
            for key in ("wall_ns", "cpu_ns")
        }
        for name, samples in rows.items()
    }
    speedup = {
        key: medians[baseline][key] / medians["aot"][key] for key in medians["aot"]
    }
    report = {
        "binary_sha256": digest(binary),
        "baseline": baseline,
        "baseline_modules": {
            p.name: digest(p) for p in args.baseline_aot_dir.glob("*.wemu.aot")
        }
        if args.baseline_aot_dir
        else {},
        "modules": {p.name: digest(p) for p in args.aot_dir.glob("*.wemu.aot")},
        "args": runner,
        "cpu": args.cpu,
        "warmups": args.warmups,
        "samples": rows,
        "median": medians,
        "speedup": speedup,
        "result": expected,
    }
    (args.out_dir / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(
        f"matched, median speedup {speedup['wall_ns']:.3f}x wall / {speedup['cpu_ns']:.3f}x CPU"
    )


if __name__ == "__main__":
    main()
