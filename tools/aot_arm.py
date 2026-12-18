# SPDX-License-Identifier: Apache-2.0
"""Link a freestanding ARMv6K sidecar for the 3DOS player."""

import hashlib
import json
import os
import struct
import subprocess
from pathlib import Path

ARM = Path(__file__).resolve().parent / "aot" / "arm"
BASE = 0x27C00000
CAPACITY = 256 * 1024
TARGET = "armv6-none-eabihf"


def build(source, dest, digest, entries, keep, cfg=None):
    env = dict(
        os.environ,
        WEMU_AOT_BLOCKS=str(source),
        RUSTFLAGS="-Ctarget-cpu=mpcore -Cpanic=abort",
        CARGO_TARGET_DIR=str(ARM / "target"),
    )
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    work = source.parent
    obj, elf, body = (work / name for name in ("code.o", "code.elf", "code.bin"))
    if cfg:
        codegen = ["-Cno-prepopulate-passes", f"--emit=llvm-ir={work / 'blocks.ll'}"]
    else:
        emit = [f"obj={obj}"]
        if keep:
            emit.extend([f"llvm-ir={work / 'code.ll'}", f"asm={work / 'code.s'}"])
        codegen = ["--emit=" + ",".join(emit)]
    cmd = [
        "cargo",
        "+nightly",
        "rustc",
        "--locked",
        "-Zbuild-std=core,alloc",
        "-Zbuild-std-features=compiler-builtins-mem",
        "--release",
        "--target",
        TARGET,
        "--manifest-path",
        str(ARM / "Cargo.toml"),
        "--message-format=json-render-diagnostics",
        "--",
        "--cfg",
        "wemu_aot_codegen",
        # The player and the generated module access the same normal RAM.
        # 3DOS enables SCTLR.U and clears SCTLR.A before launching either.
        "-Ctarget-feature=-strict-align",
        *codegen,
    ]
    result = subprocess.run(cmd, check=True, env=env, stdout=subprocess.PIPE, text=True)
    builtins = []
    for line in result.stdout.splitlines():
        event = json.loads(line)
        if (
            event.get("reason") == "compiler-artifact"
            and event["target"]["name"] == "compiler_builtins"
        ):
            builtins.extend(f for f in event["filenames"] if f.endswith(".rlib"))
    if len(builtins) != 1:
        raise ValueError("could not identify the ARM compiler builtins")
    if cfg:
        from aot_cfg import compile_object

        compile_object("3ds", cfg, obj, keep)
    prefix = str(
        Path(os.getenv("DEVKITARM", "/opt/devkitpro/devkitARM")) / "bin/arm-none-eabi-"
    )
    subprocess.run(
        [
            prefix + "ld",
            "-T",
            ARM / "code.ld",
            "--gc-sections",
            obj,
            *builtins,
            "-o",
            elf,
        ],
        check=True,
    )
    subprocess.run([prefix + "objcopy", "-O", "binary", elf, body], check=True)
    code = body.read_bytes()
    if not 4 <= len(code) <= CAPACITY or len(code) % 4:
        raise ValueError("invalid ARM code length")
    header = struct.pack(
        "<4sI4s5I32s",
        b"WAOT",
        1,
        b"ARM6",
        BASE,
        len(code),
        len(entries),
        0,
        0,
        bytes.fromhex(digest),
    )
    payload = struct.pack(f"<{len(entries)}I", *sorted(entries)) + code
    dest.write_bytes(header + hashlib.sha256(header + payload).digest() + payload)
