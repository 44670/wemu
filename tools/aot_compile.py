#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Specialize the existing wemu CPU with rustc/LLVM for selected PE blocks."""

import argparse
import collections
import hashlib
import json
import os
import struct
import subprocess
import tempfile
from pathlib import Path

import aot_cfg
import pefile
from aot_analyze import Discovery, Image, Trace, direct, sidecar
from iced_x86 import EncodingKind, InstructionInfoFactory, OpAccess
from iced_x86 import FlowControl as Flow

BACKEND = Path(__file__).resolve().parent / "aot" / "backend.rs"
PREFIXES = {0x26, 0x2E, 0x36, 0x3E, 0x64, 0x65, 0x66, 0xF0, 0xF2, 0xF3}
# Only instructions whose complete persistent state fits in the shared Frame.
# The original Rust opcode implementation remains responsible for execution.
SINGLE = {
    *(group + index for group in range(0, 0x40, 8) for index in range(6)),
    *range(0x40, 0x62),
    *range(0x68, 0x6C),
    *range(0x70, 0x82),
    *range(0x83, 0x8C),
    0x8D,
    0x8F,
    *range(0x90, 0x9A),
    *range(0x9B, 0xA0),
    *range(0xA0, 0xC4),
    0xC6,
    0xC7,
    0xC9,
    *range(0xD0, 0xD4),
    0xD7,
    *range(0xE0, 0xE4),
    0xE8,
    0xE9,
    0xEB,
    0xF5,
    0xF6,
    0xF7,
    0xF8,
    0xF9,
    0xFC,
    0xFD,
    0xFE,
    0xFF,
}
ESCAPED = {
    0x31,
    *range(0x40, 0x50),
    *range(0x80, 0xA0),
    0xA2,
    0xA3,
    0xA4,
    0xA5,
    0xAB,
    0xAC,
    0xAD,
    0xAF,
    0xB0,
    0xB1,
    0xB3,
    0xB6,
    0xB7,
    *range(0xBA, 0xC2),
    *range(0xC8, 0xD0),
}


def operands(data, ins):
    """Return the prefix byte count, or None for an interpreter-only form."""
    if ins.encoding != EncodingKind.LEGACY or ins.is_invalid:
        return None
    pos = 0
    while pos < len(data) and data[pos] in PREFIXES:
        pos += 1
    if pos >= len(data) or pos > 3:
        return None
    op = data[pos]
    if op == 0x0F:
        if pos + 1 >= len(data) or data[pos + 1] not in ESCAPED:
            return None
    elif op not in SINGLE:
        return None
    if op in (0xF6, 0xF7, 0xFE, 0xFF):
        group = (data[pos + 1] >> 3) & 7
        if op in (0xF6, 0xF7) and group == 1:
            return None
        if op == 0xFE and group > 1 or op == 0xFF and group not in (0, 1, 2, 4, 6):
            return None
    if 0x66 in data[:pos] and ins.flow_control != Flow.NEXT:
        return None
    return pos


def eligible(analysis, block):
    image, trace = analysis.image, analysis.trace
    if len(block.ips) > 64:
        return "long"
    for ip in block.ips:
        ins = analysis.insns[ip]
        if ip in analysis.conflicts or not trace.hits[ip]:
            return "unconfirmed"
        data = image.code(ip, ins.len, readonly=True)
        if len(data) != ins.len or operands(data, ins) is None:
            return "unsupported"
        if ins.flow_control in (
            Flow.NEXT,
            Flow.CONDITIONAL_BRANCH,
            Flow.UNCONDITIONAL_BRANCH,
            Flow.CALL,
        ):
            valid = (
                {ins.next_ip}
                if ins.flow_control in (Flow.NEXT, Flow.CONDITIONAL_BRANCH)
                else set()
            )
            valid.add(direct(ins))
            if any(dest not in valid for dest in trace.edges[ip]):
                return "unexpected-edge"
    return None


def select(analysis, limit, only, skip):
    blocked = collections.Counter()
    selected = []
    by_heat = sorted(analysis.blocks.values(), key=lambda b: (-b.retired, b.start))
    for block in by_heat:
        if (
            not block.retired
            or block.start in skip
            or (only and block.start not in only)
        ):
            continue
        reason = eligible(analysis, block)
        if reason:
            blocked[reason] += block.retired
        elif len(selected) < limit:
            selected.append(block)
    if not selected:
        raise ValueError("no eligible recorded blocks")
    return selected, dict(blocked)


def regions(analysis, blocks, limit):
    """Keep frequent successors together and bound LLVM's work per function."""
    group = {b.start: {b.start: b} for b in blocks}
    edges = collections.Counter()
    for b in blocks:
        for dest, count in analysis.trace.edges[b.ips[-1]].items():
            if dest in group and dest != b.start:
                edges[tuple(sorted((b.start, dest)))] += count
    for (src, dest), _ in sorted(edges.items(), key=lambda edge: (-edge[1], edge[0])):
        a, b = group[src], group[dest]
        if (
            a is b
            or sum(len(block.ips) for block in (*a.values(), *b.values())) > limit
        ):
            continue
        a.update(b)
        for ip in b:
            group[ip] = a
    seen = set()
    for block in blocks:
        if block.start in seen:
            continue
        members = group[block.start]
        seen.update(members)
        yield sorted(members.values(), key=lambda b: (-b.retired, b.start))


def code_guard(start, data, target):
    """Check the entire original span, including both unaligned edges."""
    if target != "3ds":
        yield f"let code = unsafe {{ core::slice::from_raw_parts({start:#x}usize as *const u8, {len(data)}) }};"
        yield f"if code != &{list(data)} {{ return left; }}"
        return
    # Avoid a bytewise memcmp on ARM. The final load can overlap the
    # preceding word, but neither edge reads past the original block.
    yield "let mut diff = 0u32;"
    size = next(n for n in (4, 2, 1) if n <= len(data))
    for offset in range(0, len(data), size):
        at = min(offset, len(data) - size)
        value = int.from_bytes(data[at : at + size], "little")
        yield f"diff |= unsafe {{ core::ptr::read_unaligned({start + at:#x}usize as *const u{size * 8}) }} as u32 ^ {value:#x};"
    yield "if diff != 0 { return left; }"


def guard_plan(analysis, members):
    """Reuse checks for repeated visits within a single region invocation."""
    local = {b.start for b in members}
    internal = sum(
        count
        for b in members
        for dest, count in analysis.trace.edges[b.ips[-1]].items()
        if dest in local
    )
    # Compare block hits with estimated region entries. Single-pass paths
    # have no checks to amortize. Up to 32 hot blocks share one bitmask.
    entries = max(1, sum(b.hits for b in members) - internal)
    repeated = [b for b in members if b.hits >= entries * 2][:32]
    if not repeated:
        return (0, 0), {}
    # All guest stores use the shared byte, halfword and word helpers.
    # A word starting up to three bytes before the region can change code.
    start = max(0, min(b.start for b in repeated) - 3)
    end = max(analysis.insns[b.ips[-1]].next_ip for b in repeated)
    if end - start > 0xFFFFFFFF:
        return (0, 0), {}
    return (start, end - start), {
        b.start: 1 << index for index, b in enumerate(repeated)
    }


def repeated_write(ins):
    if not ins.is_string_instruction or not (
        ins.has_repe_prefix or ins.has_repne_prefix
    ):
        return False
    return any(
        access.access in (OpAccess.WRITE, OpAccess.COND_WRITE)
        for access in InstructionInfoFactory().info(ins).used_memory()
    )


def emit_block(analysis, block, target, bit):
    """Share guards, instruction specialization and fuel across both layouts."""
    size = analysis.insns[block.ips[-1]].next_ip - block.start
    code = analysis.image.code(block.start, size)
    if len(code) != size:
        raise ValueError(f"block crosses a section at {block.start:#x}")
    yield f"if left < {len(block.ips)} {{ return left; }}"
    if bit:
        yield f"if mem.verified & {bit} == 0 {{"
    for line in code_guard(block.start, code, target):
        yield ("    " if bit else "") + line
    if bit:
        yield f"    mem.verified |= {bit};"
        yield "}"
    # Invalidate once before a bulk store. LLVM can then remove the
    # per-element alias test. Read-only string scans retain their guards.
    if any(repeated_write(analysis.insns[ip]) for ip in block.ips):
        yield "mem.verified = 0;"
    for done, ip in enumerate(block.ips):
        ins = analysis.insns[ip]
        raw = analysis.image.code(ip, ins.len)
        prefix = operands(raw, ins)
        literal = int.from_bytes(raw, "little")
        yield f"if let Err(exit) = specialize(cpu, mem, {ip:#x}, {prefix}, {literal:#x}, left - {done}) {{ return exit; }}"


def emit_region(bodies, index, watch):
    yield "#[inline(never)]"
    yield f"fn run_{index}(state: &mut crate::abi::Frame, fuel: u32) -> u32 {{"
    yield "    #[inline(always)]"
    yield "    fn run(Local { cpu, mem }: &mut Local, mut left: u32) -> u32 {"
    yield "        loop { match cpu.eip {"
    for block, body in bodies:
        yield f"            {block.start:#x} => {{"
        for line in body:
            yield "                " + line
        yield f"                left -= {len(block.ips)};"
        yield "            }"
    yield "            _ => break,"
    yield "        } }"
    yield "        left"
    yield "    }"
    yield f"    region(state, fuel, {watch}, run)"
    yield "}"


def hot_entries(analysis, groups):
    # Rank module entries by removing transitions already handled inside
    # the module. These usually follow returns from a small set of APIs.
    internal = collections.Counter()
    for group in groups:
        for b in group:
            internal.update(analysis.trace.edges[b.ips[-1]])
    counts = sorted(
        (
            (b.hits - internal[b.start], b.start, i)
            for i, group in enumerate(groups)
            for b in group
        ),
        reverse=True,
    )
    total = sum(n for n, _, _ in counts)
    return {ip: i for n, ip, i in counts[:4] if n * 10 > total}


def dispatch(groups, hot):
    for index, members in enumerate(groups):
        keys = " | ".join(hex(b.start) for b in members if b.start not in hot)
        if keys:
            yield f"            {keys} => run_{index}(state, left),"


def emit(analysis, groups, target, llvm_cfg, plans):
    digest = list(struct.unpack("<8I", bytes.fromhex(analysis.image.sha256)))
    entries = sorted(b.start for group in groups for b in group)
    yield f"pub(super) const SHA256: [u32; 8] = {digest};"
    yield f"pub(super) const ENTRIES: &[u32] = &{entries};"
    layout = aot_cfg.rust_region if llvm_cfg else emit_region
    for index, members in enumerate(groups):
        watch, bits = plans[index]
        bodies = [
            (block, emit_block(analysis, block, target, bits.get(block.start)))
            for block in members
        ]
        yield from layout(bodies, index, watch)
    hot = hot_entries(analysis, groups)
    if hot:
        yield "#[inline(never)]"
        yield "fn other(state: &mut crate::abi::Frame, left: u32) -> u32 {"
        yield "    match state.eip {"
        yield from dispatch(groups, hot)
        yield "        _ => left,"
        yield "    }"
        yield "}"
    yield "#[inline(always)]"
    yield "fn execute(state: &mut crate::abi::Frame, mut left: u32) -> u32 {"
    yield "    while left > 0 {"
    yield f"        if state.eip.wrapping_sub({entries[0]:#x}) > {entries[-1] - entries[0]:#x} {{ break; }}"
    yield "        let next = match state.eip {"
    if hot:
        for ip, index in hot.items():
            yield f"            {ip:#x} => run_{index}(state, left),"
        yield "            _ => other(state, left),"
    else:
        yield from dispatch(groups, hot)
        yield "            _ => break,"
    yield "        };"
    # If the next region cannot retire its first block, let the interpreter
    # handle that address. Never spin on a short budget or a failed guard.
    yield "        if next >= left { return next; }"
    yield "        left = next;"
    yield "    }"
    yield "    left"
    yield "}"


def transitions(analysis, groups):
    """Expose recorded exits separately from actual runtime dispatch counts."""
    owner = {b.start: index for index, g in enumerate(groups) for b in g}
    exits = []
    crossings = 0
    for block, index in owner.items():
        last = analysis.blocks[block].ips[-1]
        for dest, count in analysis.trace.edges[last].items():
            if dest not in owner:
                exits.append({"from": block, "to": dest, "count": count})
            elif owner[dest] != index:
                crossings += count
    exits.sort(key=lambda e: (-e["count"], e["from"], e["to"]))
    return {"cross_region_edges": crossings, "exits": exits}


def build_player_module(source, artifact, target, keep, cfg):
    work = source.parent
    wasm_options = [
        "--import-memory",
        "--no-stack-first",
        "--global-base=4096",
        "-zstack-size=32768",
    ]
    cmd = [
        "rustc",
        str(BACKEND),
        "--edition=2021",
        "--crate-name=wemu_aot",
        "--crate-type=cdylib",
        # rustc stages crate-named files even with explicit --emit paths.
        # Parallel compiles must never share those intermediate files.
        "--out-dir",
        str(work),
        "--cfg=wemu_aot_codegen",
        "-Copt-level=3",
        "-Cpanic=abort",
        "-Ccodegen-units=1",
    ]
    if target == "wasm32":
        cmd.append("--target=wasm32-unknown-unknown")
    if cfg:
        cmd.extend(["-Cno-prepopulate-passes", f"--emit=llvm-ir={work / 'blocks.ll'}"])
    else:
        cmd.extend(["-Clto=fat", "-Cstrip=symbols"])
        if target == "wasm32":
            cmd.extend(f"-Clink-arg={option}" for option in wasm_options)
        if keep:
            cmd.append(
                f"--emit=llvm-ir={work / 'code.ll'},asm={work / 'code.s'},link={artifact}"
            )
        else:
            cmd.append(f"--emit=link={artifact}")
    subprocess.run(cmd, env=dict(os.environ, WEMU_AOT_BLOCKS=str(source)), check=True)
    if cfg:
        obj = work / "code.o"
        aot_cfg.compile_object(target, cfg, obj, keep)
        aot_cfg.link_player_module(target, obj, artifact, wasm_options)


def build(analysis, groups, out, target, keep, llvm_cfg, plans):
    out.mkdir(exist_ok=True, parents=True)
    dest = out / sidecar(analysis.image.path).name
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        source = Path(tmp).resolve() / "blocks.rs"
        source.write_text(
            "\n".join(emit(analysis, groups, target, llvm_cfg, plans)) + "\n"
        )
        work = source.parent
        artifact = work / dest.name
        cfg = None
        if llvm_cfg:
            cfg = source.with_suffix(".cfg.ll")
            cfg.write_text("\n".join(aot_cfg.control_flow(analysis, groups)) + "\n")
        if target == "3ds":
            from aot_arm import build as build_arm

            build_arm(
                source,
                artifact,
                analysis.image.sha256,
                [b.start for group in groups for b in group],
                keep,
                cfg,
            )
        else:
            build_player_module(source, artifact, target, keep, cfg)
        if keep:
            (out / (dest.name + ".rs")).write_bytes(source.read_bytes())
            if cfg:
                (out / (dest.name + ".cfg.ll")).write_bytes(cfg.read_bytes())
            for suffix in (".ll", ".s", ".elf") if target == "3ds" else (".ll", ".s"):
                (out / (dest.name + suffix)).write_bytes(
                    (work / ("code" + suffix)).read_bytes()
                )
        os.replace(artifact, dest)
    return dest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--profile", action="append", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument(
        "--target", choices=["native", "wasm32", "3ds"], default="native"
    )
    parser.add_argument("--top", type=int, default=96)
    parser.add_argument(
        "--llvm-cfg",
        action="store_true",
        help="connect Rust blocks with explicit LLVM IR branches (needs llvm-tools)",
    )
    parser.add_argument(
        "--no-guard-reuse",
        action="store_true",
        help="recheck every block on every visit, including local loop iterations",
    )
    parser.add_argument(
        "--region-insns",
        type=int,
        default=128,
        help="merge neighboring blocks up to this many guest instructions (1 isolates blocks)",
    )
    parser.add_argument("--only", action="append", type=lambda s: int(s, 0), default=[])
    parser.add_argument("--skip", action="append", type=lambda s: int(s, 0), default=[])
    parser.add_argument(
        "--keep",
        action="store_true",
        help="retain generated Rust, LLVM IR and assembly",
    )
    args = parser.parse_args()
    if not 1 <= args.top <= 4096:
        parser.error("--top must be between 1 and 4096")
    if not 1 <= args.region_insns <= 4096:
        parser.error("--region-insns must be between 1 and 4096")
    try:
        image = Image(args.exe)
        trace = Trace(image, args.profile)
        analysis = Discovery(image, trace)
        blocks, skipped = select(analysis, args.top, set(args.only), set(args.skip))
        groups = list(regions(analysis, blocks, args.region_insns))
        plans = [
            ((0, 0), {}) if args.no_guard_reuse else guard_plan(analysis, group)
            for group in groups
        ]
        dest = build(
            analysis, groups, args.out_dir, args.target, args.keep, args.llvm_cfg, plans
        )
    except (
        ValueError,
        OSError,
        subprocess.CalledProcessError,
        pefile.PEFormatError,
    ) as exc:
        parser.error(str(exc))
    covered = sum(b.retired for b in blocks)
    total = sum(trace.hits.values())
    report = {
        "exe_sha256": image.sha256,
        "target": args.target,
        "control_flow": "llvm-ir" if args.llvm_cfg else "rust",
        "reused_guards": [ip for _, bits in plans for ip in bits],
        "hot_entries": list(hot_entries(analysis, groups)),
        "artifact_sha256": hashlib.sha256(dest.read_bytes()).hexdigest(),
        "rustc": subprocess.check_output(
            ["rustc", *(["+nightly"] if args.target == "3ds" else []), "-Vv"], text=True
        ),
        "blocks": [b.start for b in blocks],
        "region_insns": args.region_insns,
        "regions": [[b.start for b in group] for group in groups],
        **transitions(analysis, groups),
        "estimated": covered,
        "total": total,
        "skipped": skipped,
    }
    dest.with_suffix(".build.json").write_text(json.dumps(report, indent=2) + "\n")
    print(
        f"{dest}: {len(blocks)} blocks, {len(groups)} regions, {covered / total:.2%} of recorded guest instructions, {dest.stat().st_size} bytes"
    )


if __name__ == "__main__":
    main()
