#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Run an actual 3DOX replay through the sibling 3DOS ARM11 test model."""

import argparse
import csv
import ctypes
import json
import re
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


@contextmanager
def count_blocks(cpu):
    """Count dynamic ARM words in the module separately from host timings."""
    import unicorn
    from unicorn.unicorn_py3.unicorn import uc_hook_h, uclib

    sys.path.insert(0, str(ROOT / "tools"))
    from aot_arm import BASE, CAPACITY

    with tempfile.TemporaryDirectory() as tmp:
        library = Path(tmp) / "counter.so"
        subprocess.run(
            [
                "cc",
                "-O3",
                "-fPIC",
                "-shared",
                "-I",
                Path(unicorn.__file__).parent / "include",
                f"-DAOT_BASE={BASE}",
                f"-DAOT_SIZE={CAPACITY}",
                ROOT / "tests/aot_blocks.c",
                "-o",
                library,
            ],
            check=True,
        )
        counter = ctypes.CDLL(str(library))
        buckets = ((ctypes.c_uint64 * 2) * (CAPACITY // 4 + 1))()
        handle = uc_hook_h()
        # Unicorn 2.1.4 wraps public Python hooks in a Python trampoline.
        # Use the same library handle and unregister before unloading the C code.
        status = uclib.uc_hook_add(
            cpu._uch,
            ctypes.byref(handle),
            unicorn.UC_HOOK_BLOCK,
            counter.arm_block,
            buckets,
            BASE,
            BASE + CAPACITY - 1,
        )
        if status:
            raise unicorn.UcError(status)
        rows = []
        try:
            yield rows
        finally:
            status = uclib.uc_hook_del(cpu._uch, handle)
            if status:
                raise unicorn.UcError(status)
        if buckets[-1][0]:
            raise ValueError("non-ARM block or block crossing the module slot")
        rows.extend(
            (f"{BASE + 4 * offset:08x}", visits, words)
            for offset, (visits, words) in enumerate(buckets)
            if visits
        )
        rows.sort(key=lambda row: -row[2])


def run(args):
    sys.path.insert(0, str(args.sdk.resolve() / "3ds/tools"))
    from d3sim import Simulator

    if args.out_dir.exists():
        raise ValueError(f"{args.out_dir} already exists")
    with Simulator(args.app, card=args.card, new_3ds=args.new_3ds) as sim:
        sim.run(frames=1, timeout=args.timeout)
        if sim.machine.sd.cmds or b"Select an EXE" not in sim.log:
            raise RuntimeError("direct launch did not wait for an explicit EXE")
        sim.command("run " + args.exe)
        if args.arm_profile:
            with count_blocks(sim.machine.a11) as blocks:
                sim.run(timeout=args.timeout)
        else:
            sim.run(timeout=args.timeout)
        report = sim.save(args.out_dir)
        log = sim.log.decode(errors="replace")
        print(log)
        if "wemu finished" not in log or "top" not in report["screens"]:
            raise RuntimeError("ARM application did not finish and present a frame")
        match = re.search(
            r"replay (\w+) run_us=\d+ flags=([0-9a-f]+) regs=(\[.*?\])\s+ins=(\d+) eip=([0-9a-f]+)",
            log,
        )
        if not match or match[1] != "MaxInstructions" or int(match[4]) != args.limit:
            raise RuntimeError("replay did not reach the requested instruction limit")
        stats = re.search(r"AOT retired=(\d+) calls=(\d+) misses=(\d+)", log)
        if args.require_aot and (not stats or not int(stats[1])):
            raise RuntimeError("no AOT instructions executed")
        if args.interpreter and stats:
            raise RuntimeError("expected the interpreter only")
        endpoint = {
            "reason": match[1],
            "flags": match[2],
            "regs": match[3],
            "insns": int(match[4]),
            "eip": match[5],
            "frame_sha256": report["screens"]["top"],
        }
        data = {
            "result": endpoint,
            "app_sha256": report["app_sha256"],
            "aot_retired": int(stats[1]) if stats else 0,
            "aot_calls": int(stats[2]) if stats else 0,
            "aot_misses": int(stats[3]) if stats else 0,
            "sd_writes": report["sd_writes"],
            "host_wall_s": report["host_wall_s"],
            "host_cpu_s": report["host_cpu_s"],
        }
        if args.arm_profile:
            if not blocks or not data["aot_retired"]:
                raise RuntimeError("no ARM module blocks recorded")
            with (args.out_dir / "arm-blocks.csv").open("w", newline="") as table:
                writer = csv.writer(table)
                writer.writerow(["address", "visits", "instruction_words"])
                writer.writerows(blocks)
            data["arm_blocks"] = sum(row[1] for row in blocks)
            data["arm_words"] = sum(row[2] for row in blocks)
        (args.out_dir / "report.json").write_text(json.dumps(data, indent=2) + "\n")
        print(data)
        if args.reference:
            reference = json.loads(args.reference.read_text())
            expected = json.loads(args.reference.with_name("sim.json").read_text())
            if expected["new_3ds"] != report["new_3ds"]:
                raise RuntimeError("the reference used a different simulated console")
            if (
                reference["result"] != endpoint
                or expected["screens"] != report["screens"]
                or reference["sd_writes"] != data["sd_writes"]
            ):
                raise RuntimeError(f"ARM endpoint differs from {args.reference}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, default=ROOT.parent / "3dos")
    parser.add_argument("--app", type=Path, default=ROOT / "3ds/build/replay.3dox")
    parser.add_argument("--card", type=Path, required=True)
    parser.add_argument("--exe", required=True, help="absolute SD path to the guest executable")
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--limit", type=int, required=True)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--new-3ds", action="store_true")
    parser.add_argument(
        "--arm-profile",
        action="store_true",
        help="record AOT block visits and ARM instruction words (Linux, cc, Unicorn 2.1.4)",
    )
    parser.add_argument("--timeout", type=float, default=1800)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--require-aot", action="store_true")
    mode.add_argument("--interpreter", action="store_true")
    args = parser.parse_args()
    if args.arm_profile and args.interpreter:
        parser.error("--arm-profile needs a compiled module")
    run(args)
