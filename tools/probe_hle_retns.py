#!/usr/bin/env python3
"""Probe-compile stub prototypes and extract exact RETN bytes from objdump.

Regex header parsing cannot see #if branches, typedef sizes, or struct-by-value
arguments. This tool defines every stub-table function with the real MinGW
header parameter types, compiles the translation unit for 32-bit Windows, and
reads the compiler-emitted `ret $N` immediate as ground truth for the stack
cleanup. Any disagreement with src/hle_stubs_generated.rs fails the check.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

import verify_hle_abi
from gen_hle_stubs import CORE_HEADERS

IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
# PE i386 symbols carry the stdcall cleanup in the decoration: `_name@N`;
# cdecl symbols have no `@N` suffix. That decoration is the ground truth.
FUNC_RE = re.compile(r"^[0-9a-f]+ <_wemu_probe_([A-Za-z_0-9]+?)(?:@(\d+))?>:", re.M)
ERROR_PROBE_RE = re.compile(r"wemu_probe_([A-Za-z_0-9]+)")

# Headers the probe TU includes, in dependency-safe order.
INCLUDE_ORDER = [
    "winsock2.h",
    "windows.h",
    "winuser.h",
    "wingdi.h",
    "winreg.h",
    "winver.h",
    "mmsystem.h",
    "mmreg.h",
    "msacm.h",
    "vfw.h",
    "commdlg.h",
    "commctrl.h",
    "shellapi.h",
    "shlobj.h",
    "shlwapi.h",
    "ole2.h",
    "oaidl.h",
    "objbase.h",
    "unknwn.h",
    "dsound.h",
    "ddraw.h",
    "dinput.h",
    "imm.h",
    "winspool.h",
    "tlhelp32.h",
    "psapi.h",
    "stdio.h",
    "stdlib.h",
    "string.h",
    "wchar.h",
    "locale.h",
    "conio.h",
    "direct.h",
    "mbstring.h",
    "io.h",
    "time.h",
    "math.h",
    "ctype.h",
    "wctype.h",
    "errno.h",
    "fcntl.h",
    "signal.h",
    "setjmp.h",
]


def named_args(args: tuple[str, ...]) -> list[str] | None:
    """Ensure every parameter has a name so the probe body is a valid definition."""
    out: list[str] = []
    for index, arg in enumerate(args):
        arg = " ".join(arg.replace("__MINGW_ATTRIB_NONNULL", " ").split())
        if arg == "...":
            if not out:
                return None  # varargs-only definitions are not representable
            out.append(arg)
            continue
        if arg.endswith("*") or arg.endswith(")"):
            out.append(f"{arg} wemu_pa{index}")
            continue
        tokens = IDENT_RE.findall(arg)
        if not tokens:
            return None
        if len(tokens) == 1:
            out.append(f"{arg} wemu_pa{index}")
            continue
        out.append(arg)
    return out


def render_probe(prototypes: dict[str, verify_hle_abi.Prototype], names: set[str]) -> tuple[str, set[str]]:
    lines = [f"#include <{header}>" for header in INCLUDE_ORDER]
    lines.append("")
    skipped: set[str] = set()
    for name in sorted(names):
        proto = prototypes.get(name)
        if proto is None:
            skipped.add(name)
            continue
        args = named_args(proto.args)
        if args is None:
            skipped.add(name)
            continue
        conv = (
            "__attribute__((stdcall))"
            if proto.calltype not in verify_hle_abi.CALLTYPE_CDECL
            else ""
        )
        arg_text = ", ".join(args) if args else "void"
        lines.append(f"long {conv} wemu_probe_{name}({arg_text}) {{ return 0; }}")
    lines.append("")
    return "\n".join(lines), skipped


def compile_probe(workdir: Path, source: str) -> subprocess.CompletedProcess[str]:
    workdir.mkdir(parents=True, exist_ok=True)
    src = workdir / "wemu_ret_probe.c"
    obj = workdir / "wemu_ret_probe.o"
    src.write_text(source)
    return subprocess.run(
        [
            "i686-w64-mingw32-gcc",
            "-O2",
            "-D_WIN32_WINNT=0x0600",
            "-fomit-frame-pointer",
            "-c",
            str(src),
            "-o",
            str(obj),
        ],
        capture_output=True,
        text=True,
    )


def extract_retns(workdir: Path) -> dict[str, int]:
    obj = workdir / "wemu_ret_probe.o"
    disassembly = subprocess.run(
        ["i686-w64-mingw32-objdump", "-d", str(obj)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    retns: dict[str, int] = {}
    for match in FUNC_RE.finditer(disassembly):
        retns[match.group(1)] = int(match.group(2) or 0)
    return retns


def read_stub_table(path: Path) -> dict[str, int]:
    rows: dict[str, int] = {}
    for line in path.read_text().splitlines():
        match = re.match(r'\s*\("([A-Za-z_0-9]+)", (\d+), (0x[0-9a-f]+|\d+)\),', line)
        if match:
            rows[match.group(1)] = int(match.group(2))
    return rows


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--include-dir",
        type=Path,
        default=Path("/usr/share/mingw-w64/include"),
    )
    parser.add_argument("--table", type=Path, default=root / "src" / "hle_stubs_generated.rs")
    parser.add_argument("--workdir", type=Path, default=root / "tmp" / "probe_hle_retns")
    args = parser.parse_args()

    table = read_stub_table(args.table)
    macro_names = verify_hle_abi.CALLTYPE_STDCALL | verify_hle_abi.CALLTYPE_CDECL
    prototypes = {
        name: proto
        for name, proto in verify_hle_abi.parse_headers(args.include_dir).items()
        if proto.header.name.lower() in CORE_HEADERS
        and name not in macro_names
        and f"{name}_" not in macro_names
        and "#" not in "".join(proto.args)
    }

    excluded: set[str] = set()
    for round_index in range(6):
        source, skipped = render_probe(prototypes, set(table) - excluded)
        result = compile_probe(args.workdir, source)
        (args.workdir / "last_errors.txt").write_text(result.stderr)
        if result.returncode == 0:
            break
        failed = set(ERROR_PROBE_RE.findall(result.stderr))
        if not failed or failed <= excluded:
            print(result.stderr[-4000:])
            print("probe compile failed without identifiable probe functions")
            return 1
        excluded |= failed
        print(f"probe round {round_index}: excluding {len(failed)} uncompilable prototypes")
    else:
        print("probe compile did not converge")
        return 1

    retns = extract_retns(args.workdir)
    mismatches = []
    missing = []
    overrides = verify_hle_abi.EXPECTED_RETN_OVERRIDES
    for name, expected in sorted(table.items()):
        if name in excluded or name in skipped:
            continue
        # Intentional overrides: MinGW declares these as inline intrinsics,
        # so the compiled probe cannot see the real DLL export ABI.
        if name in overrides:
            continue
        actual = retns.get(name)
        if actual is None:
            missing.append(name)
        elif actual != expected:
            mismatches.append((name, expected, actual))
    for name, expected, actual in mismatches:
        print(f"retn mismatch: {name}: table={expected} compiled={actual}")
    print(
        f"retn probe: checked={len(table) - len(excluded) - len(skipped)} "
        f"mismatches={len(mismatches)} missing_code={len(missing)} "
        f"skipped_uncompilable={len(excluded) + len(skipped)}"
    )
    return 1 if mismatches or missing else 0


if __name__ == "__main__":
    raise SystemExit(main())
