#!/usr/bin/env python3
"""Attribute linked wemu text and audit generated interpreter code."""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import json
import pathlib
import re
import subprocess


HOT_TEXT_LIMIT = 256 * 1024
FIRST_PARTY_LIMIT = 1024 * 1024
HOT_NAMES = (
    "wemu::Emulator::run_plain_cpu_batch",
    "wemu::Emulator::run_one_instruction_inner",
    "wemu::Emulator::run_until_yield",
    "wemu::Emulator::run",
)
REPORT_NAMES = (
    "wemu::cpu::Cpu::exec_opcode",
    "wemu::cpu::Cpu::exec_0f",
    "wemu::cpu::Cpu::exec_group1",
    "wemu::Emulator::run_plain_cpu_batch",
    "wemu::Emulator::run_one_instruction_inner",
    "wemu::Emulator::run_until_yield",
    "wemu::Emulator::run",
)


@dataclasses.dataclass(frozen=True)
class Symbol:
    address: int
    size: int
    kind: str
    name: str


def run(args: list[str], *, cwd: pathlib.Path | None = None) -> str:
    return subprocess.run(
        args,
        cwd=cwd,
        check=True,
        text=True,
        stdout=subprocess.PIPE,
    ).stdout


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def parse_symbols(binary: pathlib.Path) -> list[Symbol]:
    pattern = re.compile(
        r"^(?P<address>[0-9a-fA-F]+)\s+(?P<size>[0-9a-fA-F]+)\s+"
        r"(?P<kind>\S)\s+(?P<name>.*)$"
    )
    symbols = []
    for line in run(["nm", "-S", "-n", "-C", "--defined-only", str(binary)]).splitlines():
        match = pattern.match(line)
        if match:
            symbols.append(
                Symbol(
                    int(match.group("address"), 16),
                    int(match.group("size"), 16),
                    match.group("kind"),
                    match.group("name"),
                )
            )
    return symbols


def text_section(binary: pathlib.Path) -> tuple[int, int]:
    for line in run(["size", "-A", str(binary)]).splitlines():
        fields = line.split()
        if len(fields) >= 3 and fields[0] == ".text":
            return int(fields[2]), int(fields[1])
    raise RuntimeError(f"no .text section in {binary}")


def source_frames(binary: pathlib.Path, symbols: list[Symbol]) -> dict[int, list[str]]:
    addresses = [symbol.address for symbol in symbols]
    frames: dict[int, list[str]] = {address: [] for address in addresses}
    for start in range(0, len(addresses), 2048):
        chunk = addresses[start : start + 2048]
        output = run(
            ["addr2line", "-a", "-f", "-i", "-C", "-e", str(binary)]
            + [f"0x{address:x}" for address in chunk]
        )
        current: int | None = None
        lines = output.splitlines()
        index = 0
        while index < len(lines):
            line = lines[index]
            if re.fullmatch(r"0x[0-9a-fA-F]+", line):
                current = int(line, 16)
                index += 1
                continue
            if current is not None and index + 1 < len(lines):
                frames[current].append(lines[index + 1].split(":", 1)[0])
                index += 2
            else:
                index += 1
    return frames


def symbol_category(symbol: Symbol, sources: list[str], repo: pathlib.Path) -> str:
    repo_prefix = str(repo.resolve()) + "/"
    if "wemu::" in symbol.name or "dhrystone_fixture" in symbol.name:
        return "first-party"
    if any(source.startswith(repo_prefix) for source in sources):
        return "first-party"
    if any("/.cargo/registry/" in source or "/cargo/registry/" in source for source in sources):
        return "third-party"
    return "runtime/other"


def union_size(ranges: list[tuple[int, int]]) -> int:
    if not ranges:
        return 0
    ranges.sort()
    total = 0
    start, end = ranges[0]
    for next_start, next_end in ranges[1:]:
        if next_start <= end:
            end = max(end, next_end)
        else:
            total += end - start
            start, end = next_start, next_end
    return total + end - start


def categorize_text(
    symbols: list[Symbol],
    frames: dict[int, list[str]],
    text_start: int,
    text_size: int,
    repo: pathlib.Path,
) -> dict[str, int]:
    text_end = text_start + text_size
    ranges: dict[str, list[tuple[int, int]]] = {
        "first-party": [],
        "third-party": [],
        "runtime/other": [],
    }
    all_symbol_ranges = []
    for symbol in symbols:
        if symbol.kind.lower() != "t" or symbol.size == 0:
            continue
        start = max(symbol.address, text_start)
        end = min(symbol.address + symbol.size, text_end)
        if start >= end:
            continue
        category = symbol_category(symbol, frames.get(symbol.address, []), repo)
        ranges[category].append((start, end))
        all_symbol_ranges.append((start, end))

    # Linked text symbols are normally disjoint. Resolve aliases conservatively
    # in favor of first-party, then third-party, and charge uncovered bytes to
    # padding so every .text byte is represented exactly.
    first = union_size(ranges["first-party"])
    covered = union_size(all_symbol_ranges)
    third = union_size(ranges["third-party"])
    runtime = union_size(ranges["runtime/other"])
    overlap = first + third + runtime - covered
    if overlap:
        # Alias overlap is rare and small; avoid double counting by removing it
        # from the least actionable runtime bucket first.
        remove = min(runtime, overlap)
        runtime -= remove
        overlap -= remove
        remove = min(third, overlap)
        third -= remove
        overlap -= remove
        if overlap:
            first -= overlap
    return {
        "first-party": first,
        "third-party": third,
        "runtime/other": runtime,
        "padding/unattributed": text_size - covered,
    }


def find_symbol(symbols: list[Symbol], name: str) -> Symbol | None:
    exact = [symbol for symbol in symbols if symbol.name == name]
    if exact:
        return max(exact, key=lambda symbol: symbol.size)
    matches = [symbol for symbol in symbols if name in symbol.name]
    return max(matches, key=lambda symbol: symbol.size) if matches else None


def is_hot_symbol(symbol: Symbol) -> bool:
    return "wemu::cpu::" in symbol.name or symbol.name in HOT_NAMES


def disassemble(binary: pathlib.Path, symbol: Symbol) -> str:
    return run(
        [
            "objdump",
            "-d",
            "-Mintel",
            "--no-show-raw-insn",
            f"--start-address=0x{symbol.address:x}",
            f"--stop-address=0x{symbol.address + symbol.size:x}",
            str(binary),
        ]
    )


def instruction_metrics(assembly: str) -> dict[str, int]:
    pattern = re.compile(r"^\s*[0-9a-fA-F]+:\s+(?P<mnemonic>[A-Za-z0-9_.]+)")
    result = {"instructions": 0, "branches": 0, "conditional": 0, "calls": 0}
    for line in assembly.splitlines():
        match = pattern.match(line)
        if not match:
            continue
        mnemonic = match.group("mnemonic").lower()
        result["instructions"] += 1
        if mnemonic.startswith("call"):
            result["calls"] += 1
            result["branches"] += 1
        elif mnemonic.startswith("j") or mnemonic.startswith("loop") or mnemonic.startswith("ret"):
            result["branches"] += 1
            if (mnemonic.startswith("j") and not mnemonic.startswith("jmp")) or mnemonic.startswith("loop"):
                result["conditional"] += 1
    return result


def write_markdown(report: dict, path: pathlib.Path) -> None:
    lines = [
        "# wemu Linked Objdump and Size Report",
        "",
        f"Binary: `{report['binary']['path']}`",
        f"SHA-256: `{report['binary']['sha256']}`",
        "",
        "## Size Gates",
        "",
        "| Metric | Bytes | Limit | Result |",
        "|---|---:|---:|---:|",
        f"| `.text` | {report['text_size']} | - | information |",
        f"| hot execution set | {report['hot_text_size']} | {HOT_TEXT_LIMIT} | {'PASS' if report['gates']['hot'] else 'FAIL'} |",
        f"| first-party function text | {report['categories']['first-party']} | {FIRST_PARTY_LIMIT} | {'PASS' if report['gates']['first_party'] else 'FAIL'} |",
        "",
        "## Complete Attribution",
        "",
        "| Category | Bytes |",
        "|---|---:|",
    ]
    for category, size in report["categories"].items():
        lines.append(f"| {category} | {size} |")
    lines.extend(
        [
            "",
            "## Generated Functions",
            "",
            "| Function | Bytes | Instructions | Branches | Conditional | Calls |",
            "|---|---:|---:|---:|---:|---:|",
        ]
    )
    for row in report["functions"]:
        lines.append(
            f"| `{row['name']}` | {row['bytes']} | {row['instructions']} | "
            f"{row['branches']} | {row['conditional']} | {row['calls']} |"
        )
    lines.append("")
    path.write_text("\n".join(lines), encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=pathlib.Path, default=pathlib.Path("target/release/wemu"))
    parser.add_argument("--repo", type=pathlib.Path, default=pathlib.Path.cwd())
    parser.add_argument("--out-dir", type=pathlib.Path, default=pathlib.Path("tmp/wemu-objdump"))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    binary = args.binary.resolve()
    repo = args.repo.resolve()
    if not binary.is_file():
        parser.error(f"binary not found: {binary}")
    out_dir = args.out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    symbols = parse_symbols(binary)
    text_start, text_size = text_section(binary)
    frames = source_frames(binary, symbols)
    categories = categorize_text(symbols, frames, text_start, text_size, repo)
    if sum(categories.values()) != text_size:
        raise RuntimeError(f"text attribution mismatch: {sum(categories.values())} != {text_size}")

    hot_ranges = [
        (symbol.address, symbol.address + symbol.size)
        for symbol in symbols
        if symbol.kind.lower() == "t"
        and symbol.size
        and is_hot_symbol(symbol)
    ]
    hot_size = union_size(hot_ranges)
    functions = []
    for name in REPORT_NAMES:
        symbol = find_symbol(symbols, name)
        if symbol is None:
            continue
        assembly = disassemble(binary, symbol)
        safe_name = re.sub(r"[^A-Za-z0-9_.-]+", "-", name).strip("-")
        (out_dir / f"{safe_name}.asm").write_text(assembly, encoding="utf-8")
        functions.append({"name": name, "bytes": symbol.size, **instruction_metrics(assembly)})

    full_objdump = run(["objdump", "-Cd", "-Mintel", str(binary)])
    (out_dir / "wemu.objdump.txt").write_text(full_objdump, encoding="utf-8")
    report = {
        "binary": {"path": str(binary), "sha256": sha256(binary)},
        "text_start": text_start,
        "text_size": text_size,
        "hot_text_size": hot_size,
        "categories": categories,
        "functions": functions,
        "gates": {
            "hot": hot_size <= HOT_TEXT_LIMIT,
            "first_party": categories["first-party"] <= FIRST_PARTY_LIMIT,
        },
    }
    (out_dir / "report.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    write_markdown(report, out_dir / "report.md")
    print(out_dir / "report.md")
    if args.check and not all(report["gates"].values()):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
