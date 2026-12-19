#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Cross-check the offline compiler with a redistributable synthetic PE32."""

import argparse
import hashlib
import json
import re
import struct
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pefile

ROOT = Path(__file__).resolve().parents[1]
LIMIT = 150
COMPILED = 138


def command(*args, ok=True):
    run = subprocess.run(
        args, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False
    )
    if (run.returncode == 0) != ok:
        raise AssertionError(f"{args}: status {run.returncode}\n{run.stdout}")
    return run.stdout


def test_arm(library, code, entry, stop):
    from unicorn import UC_ARCH_ARM, UC_MODE_ARM, Uc
    from unicorn.arm_const import (
        UC_ARM_REG_LR,
        UC_ARM_REG_R0,
        UC_ARM_REG_R1,
        UC_ARM_REG_SP,
        UC_CPU_ARM_11MPCORE,
    )

    data = library.read_bytes()
    magic, version, target, base, length, count = struct.unpack_from("<4sI4sIII", data)
    assert (magic, version, target) == (b"WAOT", 1, b"ARM6")
    assert len(data) == 96 + 4 * count + length
    assert hashlib.sha256(data[:64] + data[96:]).digest() == data[64:96]
    u = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    u.ctl_set_cpu_model(UC_CPU_ARM_11MPCORE)
    u.mem_map(base, 0x40000)
    u.mem_write(base, data[96 + 4 * count :])
    u.mem_map(entry, 0x1000)
    u.mem_write(entry, code)
    u.mem_map(0x8F0000, 0x10000)
    u.mem_map(0x21000000, 0x20000)
    state = 0x21000000
    initial = [0] * 16
    initial[4], initial[8], initial[9] = 0x900000, entry, 0x202

    def run(fuel):
        u.mem_write(state, struct.pack("<16I", *initial))
        u.reg_write(UC_ARM_REG_SP, 0x21020000)
        u.reg_write(UC_ARM_REG_R0, state)
        u.reg_write(UC_ARM_REG_R1, fuel)
        u.reg_write(UC_ARM_REG_LR, 0x21002000)
        u.emu_start(base, 0x21002000, count=500000)
        return u.reg_read(UC_ARM_REG_R0), list(
            struct.unpack("<16I", bytes(u.mem_read(state, 64)))
        )

    # A budget miss must preserve all input bits, even a clear bit 1.
    for flags in (0, 4, 0xFFFFFFFF, 0x202):
        initial[9] = flags
        assert run(2) == (2, initial)
    u.mem_write(entry + 6, bytes([code[6] ^ 1]))
    assert run(100) == (100, initial)
    u.mem_write(entry + 6, code[6:7])
    # The first block ends in CALL rel32. A short budget or changed
    # callee must leave the return address pushed exactly once.
    target = entry + 15 + struct.unpack_from("<i", code, 11)[0]
    left, after_call = run(4)
    assert (left, after_call[4], after_call[8]) == (1, initial[4] - 4, target)
    index = target - entry + 1
    u.mem_write(entry + index, bytes([code[index] ^ 1]))
    assert run(100) == (97, after_call)
    assert int.from_bytes(u.mem_read(initial[4] - 4, 4), "little") == entry + 15
    u.mem_write(entry + index, code[index : index + 1])
    left, frame = run(100)
    assert (left, frame[0], frame[4], frame[8]) == (57, 32, initial[4], stop), (
        left,
        frame,
    )
    original = initial.copy()
    # Exit immediately after ADD and JMP. Bit 8 flips the parity of the
    # whole result, so only a low-byte parity calculation passes every case.
    initial[1], initial[8], initial[9] = 0, target, 0xED7
    for low in range(256):
        initial[0] = 0x100 + low
        expected = initial.copy()
        expected[8] += 4
        expected[9] = 0x602 | (4 if low.bit_count() % 2 == 0 else 0)
        assert run(2) == (0, expected)
    initial[:] = original
    # Redirect each of the three stores to a previously checked block.
    # The unaligned dword at -3 touches exactly the first instruction byte.
    initial[0], initial[1], initial[8] = 0x55555550, 5, target
    for displacement, offset in ((4, 3), (28, -1), (52, -3), (52, 1)):
        initial[4] = target + displacement + offset
        remaining, frame = run(50)
        assert (remaining, frame[0], frame[1], frame[8]) == (44, 0x55555555, 4, target)
        assert u.mem_read(target + max(0, offset), 1) == b"\x55"
        u.mem_write(entry, code)
    initial[:] = original
    # One move must retire before a fault at IDIV. No partial writes.
    integer = entry + code.index(b"\xbb\xdf\x9b\x57\x13\xf7\xf9")
    initial[8] = integer
    for eax, edx, ecx in [
        (10, 0, 0),
        (0x80000000, 0xFFFFFFFF, 0xFFFFFFFF),
        (0, 0x80000000, 0xFFFFFFFF),
    ]:
        initial[:3] = [eax, ecx, edx]
        expected = initial.copy()
        expected[3], expected[8] = 0x13579BDF, integer + 5
        assert run(100) == (99, expected)
    # REP STOSD and MOVSD touch the 32 bytes below ESP. Include every
    # alignment and a word straddling two adjacent mapped RAM pages.
    initial[:3] = [10, 3, 0]
    for sp in (0x900000, 0x8FE011, 0x8FE012, 0x8FE013):
        initial[4] = sp
        u.mem_write(sp - 33, b"\xaa" * 33)
        left, frame = run(100)
        assert left == 5 and frame[0] == 10 and frame[4] == sp
        assert frame[1:4] == [0xA56, 0x601, 0] and frame[5] == 0x101
        assert frame[9] == 0x217
        assert frame[6:8] == [0x33, 0x44112233] and code[frame[8] - entry] == 0xCC
        assert u.mem_read(sp - 33, 33) == b"\xaa" + bytes.fromhex("33221144") * 8
    print(
        "ARM budget, code guards, integer operations, divide faults, strings, parity, borrow and in-loop invalidation passed"
    )


def run(args):
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=False)
    exe = out / "Loop.Test.EXE"
    profile = out / "loop.trace"
    report = out / "loop.json"
    obj = out / "loop.o"
    command("i686-w64-mingw32-as", ROOT / "tests/aot_fixture.S", "-o", obj)
    command(
        "i686-w64-mingw32-ld",
        "--image-base",
        "0x400000",
        "--entry",
        "_start",
        "--subsystem",
        "console",
        obj,
        "-o",
        exe,
    )
    guest = [
        "--mount",
        f"C:={out}",
        "--cmdline",
        f"C:\\{exe.name}",
        "--screenshot",
        out / "frame.png",
    ]
    command(args.profiler, *guest, "--max-insns", str(LIMIT), "--profile", profile)
    command(
        sys.executable,
        ROOT / "tools/aot_analyze.py",
        exe,
        "--profile",
        profile,
        "--report",
        report,
    )
    findings = json.loads(report.read_text())
    evidence = {item for f in findings["functions"] for item in f["evidence"]}
    assert {
        "entry",
        "direct-call",
        "observed-call",
        "indirect-call",
        "prologue",
    } <= evidence, evidence
    assert findings["conflicts"] == []
    pe = pefile.PE(str(exe))
    entry = pe.OPTIONAL_HEADER.ImageBase + pe.OPTIONAL_HEADER.AddressOfEntryPoint
    code = pe.sections[0].get_data()
    stop = entry + code.index(b"\xb9\x03\0\0\0")
    (out / "text.bin").write_bytes(code)

    def compile_one(target, *, llvm_cfg=False, isolated=True, reuse=True):
        variant = ("-ir" if llvm_cfg else "") + ("" if isolated else "-merged")
        folder = out / (target + variant + ("" if reuse else "-recheck"))
        command(
            sys.executable,
            ROOT / "tools/aot_compile.py",
            exe,
            "--profile",
            profile,
            "--out-dir",
            folder,
            "--target",
            target,
            "--region-insns",
            "1" if isolated else "128",
            "--keep",
            *(["--llvm-cfg"] if llvm_cfg else []),
            *([] if reuse else ["--no-guard-reuse"]),
        )
        module = folder / "Loop.Test.wemu.aot"
        assert module.exists()
        metadata = json.loads(module.with_suffix(".build.json").read_text())
        assert metadata["control_flow"] == ("llvm-ir" if llvm_cfg else "rust")
        if reuse and not isolated:
            loop = entry + 15 + struct.unpack_from("<i", code, 11)[0]
            assert loop in metadata["reused_guards"]
        else:
            assert not metadata["reused_guards"]
        if isolated:
            assert len(metadata["regions"]) == len(metadata["blocks"]) >= 8
            assert metadata["cross_region_edges"] >= 7
        else:
            assert len(metadata["regions"]) < len(metadata["blocks"])
        if llvm_cfg:
            cfg = Path(str(module) + ".cfg.ll").read_text()
            optimized = Path(str(module) + ".ll").read_text()
            assert "call i32 @b_" in cfg
            assert not re.search(r"@(cfg_\d+|b_[0-9a-f]+|block_ip)\(", optimized)
        return module

    # Build different layouts of the same crate concurrently in one cwd.
    with ThreadPoolExecutor(max_workers=2) as pool:
        isolated = pool.submit(compile_one, "native")
        merged = compile_one("native", isolated=False)
        native = isolated.result()
    variants = [native, merged]
    if args.llvm_cfg:
        variants.append(
            compile_one("native", llvm_cfg=True, isolated=False, reuse=False)
        )
        variants.append(compile_one("native", llvm_cfg=True, isolated=False))

    def endpoint(log):
        return (
            re.search(r"wemu stopped: .*", log)[0],
            re.search(r"wemu eflags=\w+", log)[0],
        )

    for limit in range(1, LIMIT + 1):
        opts = [args.runner, *guest, "--max-insns", str(limit)]
        base = command(*opts)
        for module in variants:
            fast = command(*opts, "--aot-dir", module.parent)
            assert endpoint(base) == endpoint(fast), (module, limit, base, fast)
            assert "AOT loaded" in fast, fast
            if limit == 44:
                assert "AOT retired=43 calls=1 misses=0" in fast, fast
            if limit == LIMIT:
                assert "eax=0000000a ecx=00000a56 edx=00000601 ebx=00000000" in fast, (
                    fast
                )
                assert "ebp=00000101 esi=00000033 edi=44112233" in fast, fast
                assert "wemu eflags=00000217" in fast, fast
                assert f"AOT retired={COMPILED} calls=2 misses=0" in fast, fast
    print("One AOT entry covered cross-region direct/indirect CALL, JMP, loop and RET")
    if args.llvm_cfg:
        comparison = out / "comparison"
        command(
            sys.executable,
            ROOT / "tools/aot_compare.py",
            "--binary",
            args.runner,
            "--baseline-aot-dir",
            native.parent,
            "--aot-dir",
            variants[-1].parent,
            "--out-dir",
            comparison,
            "--runs",
            "1",
            "--warmups",
            "0",
            "--",
            *guest[:-2],
            "--max-insns",
            str(LIMIT),
        )
        run = json.loads((comparison / "report.json").read_text())
        for rows in run["samples"].values():
            assert rows[0]["retired"] == COMPILED and rows[0]["calls"] == 2
        assert run["baseline_modules"] and run["modules"]
    if args.diagnostics:
        fallback = out / "fallback.trace"
        argv = [
            args.diagnostics,
            *guest,
            "--max-insns",
            str(LIMIT),
            "--profile",
            fallback,
        ]
        command(*argv, "--aot-dir", native.parent)
        command(
            sys.executable,
            ROOT / "tools/aot_analyze.py",
            exe,
            "--profile",
            profile,
            "--fallback",
            fallback,
            "--report",
            report,
        )
        observed = json.loads(report.read_text())["fallback"]
        assert observed["retired"] == 6 and observed["mnemonics"]["fninit"] == 1
        command(
            sys.executable,
            ROOT / "tools/aot_analyze.py",
            exe,
            "--profile",
            fallback,
            ok=False,
        )
        command(
            args.diagnostics,
            *guest,
            "--max-insns",
            str(LIMIT),
            "--profile",
            out / "missing.trace",
            "--aot-dir",
            out / "absent",
            ok=False,
        )
        assert not (out / "missing.trace").exists()
        print("Fallback-only edge profile and training isolation passed")
    assert "AOT fallback" in command(*opts, "--aot-dir", out / "absent")
    original = exe.read_bytes()
    try:
        exe.write_bytes(original + b"changed")
        assert "hash mismatch" in command(*opts, "--aot-dir", native.parent)
        assert "wrong profile version or executable hash" in command(
            sys.executable,
            ROOT / "tools/aot_analyze.py",
            exe,
            "--profile",
            profile,
            ok=False,
        )
    finally:
        exe.write_bytes(original)
    print(
        "Native endpoints, metadata, exact fuel, fallback and profile identity passed"
    )
    if args.wasm:
        for ir in (False, True) if args.llvm_cfg else (False,):
            print(
                command(
                    "node",
                    ROOT / "tests/aot_wasm.mjs",
                    compile_one("wasm32", llvm_cfg=ir, isolated=False),
                    out / "text.bin",
                    str(entry),
                    str(stop),
                ).strip()
            )
    if args.arm:
        modules = [compile_one("3ds"), compile_one("3ds", isolated=False)]
        if args.llvm_cfg:
            for isolated in (True, False):
                modules.append(compile_one("3ds", llvm_cfg=True, isolated=isolated))
        for module in modules:
            test_arm(module, code, entry, stop)
        if args.llvm_cfg:
            print("LLVM IR local and cross-region control flow passed")
        sampler = ROOT / "tests/aot_samples.py"
        captured = out / "captured"
        command(
            sys.executable,
            sampler,
            "record",
            "--binary",
            args.runner,
            "--module",
            native,
            "--bits",
            "0",
            "--out-dir",
            captured,
            "--",
            *guest,
            "--max-insns",
            str(LIMIT),
        )
        data = captured / "calls.samples"
        replay = [
            sys.executable,
            sampler,
            "compare",
            "--exe",
            exe,
            "--samples",
            data,
            *modules,
        ]
        result = json.loads(command(*replay))
        assert result["samples"] == 2 and result["guest"] == COMPILED
        assert len(result["modules"]) == len(modules)
        assert all(m["arm_words"] > 0 for m in result["modules"])
        original = data.read_bytes()
        try:
            data.write_bytes(original[:-1])
            assert "incompatible samples" in command(*replay, ok=False)
        finally:
            data.write_bytes(original)
        print(
            "Sampled CPU frames, fuel and touched guest memory matched each ARM layout"
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", required=True, type=Path)
    parser.add_argument("--profiler", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    parser.add_argument(
        "--diagnostics", type=Path, help="player with both feature flags"
    )
    parser.add_argument("--wasm", action="store_true")
    parser.add_argument("--arm", action="store_true")
    parser.add_argument("--llvm-cfg", action="store_true")
    run(parser.parse_args())
