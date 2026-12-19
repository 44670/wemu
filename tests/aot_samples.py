#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Record native AOT calls and rank ARM layouts without booting a console."""

import argparse
import hashlib
import json
import os
import struct
import subprocess
import time
from pathlib import Path

from aot_3ds import count_blocks

ROOT = Path(__file__).resolve().parents[1]
HEADER = struct.Struct("<I64sI64sI")
LINE = struct.Struct("<I64s64s")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def record(args):
    module = args.module.resolve()
    source = Path(str(module) + ".rs")
    meta = json.loads(module.with_suffix(".build.json").read_text())
    if (meta["target"], meta["control_flow"]) != (
        "native",
        "rust",
    ) or not source.is_file():
        raise ValueError("use a native --keep build with Rust dispatch")
    if digest(module) != meta["artifact_sha256"]:
        raise ValueError("native module and metadata differ")
    if not args.guest or args.guest[0] != "--" or "--aot-dir" in args.guest:
        raise ValueError("supply guest arguments after -- without --aot-dir")
    folder = args.out_dir.resolve()
    folder.mkdir(parents=True, mode=0o700, exist_ok=False)
    data = folder / "calls.samples"
    subprocess.run(
        [
            "rustc",
            ROOT / "tools/aot/backend.rs",
            "--edition=2021",
            "--crate-type=cdylib",
            "--crate-name=wemu_aot",
            "--cfg=wemu_aot_codegen",
            "--cfg=wemu_aot_samples",
            "-Copt-level=3",
            "-Cpanic=abort",
            "-Ccodegen-units=1",
            "-o",
            folder / module.name,
        ],
        env=dict(
            os.environ,
            WEMU_AOT_BITS=str(args.bits),
            WEMU_AOT_BLOCKS=str(source),
            WEMU_AOT_SAMPLER=str(ROOT / "tests/support/aot_capture.rs"),
        ),
        check=True,
    )
    with (folder / "run.log").open("wb") as log:
        subprocess.run(
            [args.binary, "--aot-dir", folder, *args.guest[1:]],
            env=dict(os.environ, WEMU_AOT_SAMPLES=str(data)),
            stdout=log,
            stderr=subprocess.STDOUT,
            check=True,
        )
    if not data.exists() or not data.stat().st_size:
        raise ValueError("no samples recorded, check run.log or reduce --bits")
    info = {
        "version": 1,
        "bits": args.bits,
        "sha256": digest(data),
        "exe_sha256": meta["exe_sha256"],
        "entries": sorted(meta["blocks"]),
    }
    data.with_suffix(".json").write_text(json.dumps(info, indent=2) + "\n")
    print(data, data.stat().st_size, "bytes")


def cases(data):
    offset = 0
    while offset < len(data):
        fuel, initial, left, final, count = HEADER.unpack_from(data, offset)
        offset += HEADER.size
        end = offset + count * LINE.size
        if end > len(data) or left > fuel:
            raise ValueError("invalid sample")
        yield fuel, initial, left, final, list(LINE.iter_unpack(data[offset:end]))
        offset = end


def replay(path, info, image, samples):
    from unicorn import UC_ARCH_ARM, UC_MODE_ARM, Uc
    from unicorn import arm_const as arm

    blob = path.read_bytes()
    magic, version, isa, base, size, n = struct.unpack_from("<4sI4sIII", blob)
    if (
        (magic, version, isa, base) != (b"WAOT", 1, b"ARM6", 0x27C00000)
        or size > 256 * 1024
        or len(blob) != 96 + 4 * n + size
        or blob[32:64].hex() != info["exe_sha256"]
        or hashlib.sha256(blob[:64] + blob[96:]).digest() != blob[64:96]
        or n != len(info["entries"])
        or list(struct.unpack_from(f"<{n}I", blob, 96)) != info["entries"]
    ):
        raise ValueError(
            f"{path} needs a valid ARM module with the same EXE and entry set"
        )
    uc = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    uc.ctl_set_cpu_model(arm.UC_CPU_ARM_11MPCORE)
    uc.mem_map(0x10000, 0x10000000)
    uc.mem_map(0x7FF00000, 0x100000)
    uc.mem_write(image.OPTIONAL_HEADER.ImageBase, image.get_memory_mapped_image())
    frame = 0x21000000
    uc.mem_map(frame, 0x20000)
    uc.mem_map(base, 0x40000)
    uc.mem_write(base, blob[96 + 4 * n :])
    start = time.monotonic()
    with count_blocks(uc) as blocks:
        for index, (fuel, initial, left, final, lines) in enumerate(samples):
            for address, before, _ in lines:
                uc.mem_write(address, before)
            uc.mem_write(frame, initial)
            uc.reg_write(arm.UC_ARM_REG_SP, frame + 0x20000)
            uc.reg_write(arm.UC_ARM_REG_R0, frame)
            uc.reg_write(arm.UC_ARM_REG_R1, fuel)
            uc.reg_write(arm.UC_ARM_REG_LR, frame + 0x2000)
            uc.emu_start(base, frame + 0x2000)
            if (
                uc.reg_read(arm.UC_ARM_REG_R0) != left
                or uc.mem_read(frame, 64) != final
                or any(uc.mem_read(address, 64) != after for address, _, after in lines)
            ):
                ip = struct.unpack_from("<I", initial, 32)[0]
                raise ValueError(
                    f"{path} sample {index} differs at guest entry {ip:#x}"
                )
    return {
        "module": str(path),
        "sha256": digest(path),
        "bytes": len(blob),
        "arm_words": sum(row[2] for row in blocks),
        "arm_blocks": sum(row[1] for row in blocks),
        "replay_seconds": round(time.monotonic() - start, 4),
    }


def compare(args):
    import pefile

    info = json.loads(args.samples.with_suffix(".json").read_text())
    if (
        info["version"] != 1
        or digest(args.exe) != info["exe_sha256"]
        or digest(args.samples) != info["sha256"]
    ):
        raise ValueError("incompatible samples or executable")
    image = pefile.PE(str(args.exe), fast_load=True)
    samples = list(cases(args.samples.read_bytes()))
    if not samples or not any(fuel > left for fuel, _, left, _, _ in samples):
        raise ValueError("no compiled work in these samples")
    results = [replay(path, info, image, samples) for path in args.modules]
    print(
        json.dumps(
            {
                "samples": len(samples),
                "guest": sum(fuel - left for fuel, _, left, _, _ in samples),
                "modules": sorted(results, key=lambda r: r["arm_words"]),
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(required=True)
    take = sub.add_parser("record")
    take.add_argument("--module", type=Path, required=True)
    take.add_argument("--binary", type=Path, required=True)
    take.add_argument("--out-dir", type=Path, required=True)
    take.add_argument(
        "--bits",
        type=int,
        choices=range(21),
        default=10,
        help="sample one call per 2^bits on average",
    )
    take.add_argument("guest", nargs=argparse.REMAINDER)
    take.set_defaults(action=record)
    run = sub.add_parser("compare")
    run.add_argument("--exe", type=Path, required=True)
    run.add_argument("--samples", type=Path, required=True)
    run.add_argument("modules", type=Path, nargs="+")
    run.set_defaults(action=compare)
    options = parser.parse_args()
    options.action(options)
