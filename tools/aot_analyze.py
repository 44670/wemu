#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Find PE32 function entries and rank basic blocks by wemu execution counts."""

import argparse
import collections
import dataclasses
import hashlib
import json
import re
from pathlib import Path

import pefile
from iced_x86 import Decoder, OpKind
from iced_x86 import FlowControl as Flow

DIRECT = {Flow.CALL, Flow.CONDITIONAL_BRANCH, Flow.UNCONDITIONAL_BRANCH}
CALLS = {Flow.CALL, Flow.INDIRECT_CALL}
FALLTHROUGH = {Flow.NEXT, Flow.CONDITIONAL_BRANCH, *CALLS}
# No linear sweep of code/data mixtures. A prologue is a weak seed only
# after stronger anchors have claimed all their reachable instructions.
PROLOGUE = re.compile(rb"(?:\x8b\xff)?\x55(?:\x8b\xec|\x89\xe5)|\x53\x56\x57(?:\x55)?")


def sidecar(path):
    return path.with_suffix(".wemu.aot")


class Image:
    def __init__(self, path):
        self.path = path
        raw = path.read_bytes()
        self.sha256 = hashlib.sha256(raw).hexdigest()
        pe = pefile.PE(data=raw, fast_load=True)
        if pe.FILE_HEADER.Machine != 0x14C or pe.OPTIONAL_HEADER.Magic != 0x10B:
            raise ValueError("expected a 32-bit i386 PE")
        header = pe.OPTIONAL_HEADER
        self.base = header.ImageBase
        self.entry = self.base + header.AddressOfEntryPoint
        self.sections = []
        for section in pe.sections:
            if not section.Characteristics & 0x20000000 or not section.SizeOfRawData:
                continue
            start = self.base + section.VirtualAddress
            data = section.get_data()
            if start + len(data) > 1 << 32 or len(data) != section.SizeOfRawData:
                raise ValueError("invalid executable section")
            self.sections.append(
                (start, data, bool(section.Characteristics & 0x80000000))
            )
        self.sections.sort()
        for (base, data, _), (next_base, _, _) in zip(self.sections, self.sections[1:]):
            if base + len(data) > next_base:
                raise ValueError("overlapping executable sections")
        pe.parse_data_directories(directories=[0, 9])
        self.exports = {
            self.base + symbol.address
            for symbol in getattr(
                getattr(pe, "DIRECTORY_ENTRY_EXPORT", None), "symbols", []
            )
            if not symbol.forwarder
        }
        self.tls = set()
        if hasattr(pe, "DIRECTORY_ENTRY_TLS"):
            rva = pe.DIRECTORY_ENTRY_TLS.struct.AddressOfCallBacks - self.base
            for _ in range(1024):
                if not 0 <= rva < header.SizeOfImage:
                    break
                callback = pe.get_dword_at_rva(rva)
                if not callback:
                    break
                self.tls.add(callback)
                rva += 4
        if not self.sections:
            raise ValueError("no file-backed executable sections")

    def code(self, ip, length=15, *, readonly=False):
        for start, data, writable in self.sections:
            offset = ip - start
            if 0 <= offset < len(data) and not (readonly and writable):
                return data[offset : offset + length]
        return b""


class Trace:
    """Aggregated edge counts. The destination always comes from Cpu::step."""

    def __init__(self, image, paths, *, fallback=False):
        kind = "WEMU-FALLBACK" if fallback else "WEMU-PROFILE"
        self.edges = collections.defaultdict(collections.Counter)
        self.hits = collections.Counter()
        self.callbacks = collections.Counter()
        for path in paths:
            with path.open(encoding="ascii") as stream:
                if stream.readline().split() != [kind, "1", image.sha256]:
                    raise ValueError(
                        f"{path}: wrong profile version or executable hash"
                    )
                for line in stream:
                    src, dst, count = line.split()
                    dst, count = int(dst, 16), int(count)
                    if not (0 <= dst < 1 << 32 and 0 < count < 1 << 64):
                        raise ValueError(f"{path}: bad trace edge")
                    if src == "callback":
                        self.callbacks[dst] += count
                    else:
                        src = int(src, 16)
                        if not 0 <= src < 1 << 32:
                            raise ValueError(f"{path}: bad trace address")
                        self.edges[src][dst] += count
                        self.hits[src] += count


def direct(ins):
    if ins.flow_control in DIRECT and ins.op_kind(0) == OpKind.NEAR_BRANCH32:
        return ins.near_branch_target
    return None


@dataclasses.dataclass
class Block:
    start: int
    ips: list
    successors: list
    hits: int
    retired: int


class Discovery:
    def __init__(self, image, trace):
        self.image = image
        self.trace = trace
        self.insns = {}
        self.evidence = collections.defaultdict(set)
        self.succ = collections.defaultdict(set)
        self.claimed = {}
        self.conflicts = set()
        self.entries = set()
        self.calls = collections.Counter()
        self.pending = collections.deque()

        self.seed(image.entry, "entry")
        for va in sorted(image.exports):
            self.seed(va, "export")
        for va in sorted(image.tls):
            self.seed(va, "tls")
        for va in trace.callbacks:
            self.seed(va, "callback")
        # Executed addresses take precedence over guessed static boundaries.
        self.pending.extend(trace.hits)
        self.walk()
        for base, data, _ in image.sections:
            for match in PROLOGUE.finditer(data):
                off = match.start()
                if base + off in self.claimed:
                    continue
                if (
                    off
                    and data[off - 1] not in (0, 0x90, 0xCC, 0xC3)
                    and (base + off) % 16
                ):
                    continue
                self.seed(base + off, "prologue")
                self.walk()
        self.entries = set(self.evidence) & self.insns.keys()
        self.blocks = self.make_blocks()
        self.owners = self.attribute()

    def seed(self, ip, reason):
        if self.image.code(ip):
            self.evidence[ip].add(reason)
            self.pending.append(ip)

    def walk(self):
        while self.pending:
            ip = self.pending.popleft()
            while ip not in self.insns:
                data = self.image.code(ip)
                if not data:
                    break
                ins = Decoder(32, data, ip=ip).decode()
                if ins.is_invalid or ins.next_ip > 0xFFFFFFFF:
                    break
                span = range(ip, ins.next_ip)
                overlaps = {self.claimed[byte] for byte in span if byte in self.claimed}
                if overlaps:
                    self.conflicts.update(overlaps | {ip})
                    break
                self.insns[ip] = ins
                for byte in span:
                    self.claimed[byte] = ip
                op = ins.flow_control
                target = direct(ins)
                actual = self.trace.edges.get(ip, {})
                if op in CALLS:
                    # CALL $+5 / POP is a common way to materialize the PC.
                    if target is not None and target != ins.next_ip:
                        self.seed(target, "direct-call")
                    for dest, n in actual.items():
                        if dest != ins.next_ip and self.image.code(dest):
                            self.seed(
                                dest,
                                "observed-call" if op == Flow.CALL else "indirect-call",
                            )
                            self.calls[dest] += n
                elif op in (Flow.CONDITIONAL_BRANCH, Flow.UNCONDITIONAL_BRANCH):
                    if target is not None:
                        self.succ[ip].add(target)
                        self.pending.append(target)
                elif op == Flow.INDIRECT_BRANCH:
                    for dest in actual:
                        if self.image.code(dest):
                            self.succ[ip].add(dest)
                            self.pending.append(dest)
                if op not in FALLTHROUGH:
                    break
                self.succ[ip].add(ins.next_ip)
                ip = ins.next_ip

    def make_blocks(self):
        starts = set(self.entries)
        fallthroughs = set()
        for ip, ins in self.insns.items():
            if ins.flow_control != Flow.NEXT:
                starts.update(self.succ[ip])
                # Include observed RET and computed jump targets even if the
                # static walk also reached them through ordinary fallthrough.
                starts.update(self.trace.edges.get(ip, ()))
            else:
                fallthroughs.add(ins.next_ip)
        starts.update(self.insns.keys() - fallthroughs)
        blocks = {}
        for ip in sorted(starts & self.insns.keys()):
            ips = [ip]
            while True:
                last = self.insns[ips[-1]]
                if (
                    last.flow_control != Flow.NEXT
                    or last.next_ip in starts
                    or last.next_ip not in self.insns
                ):
                    break
                ips.append(last.next_ip)
            blocks[ip] = Block(
                ip,
                ips,
                sorted(self.succ[ips[-1]]),
                self.trace.hits[ip],
                sum(self.trace.hits[a] for a in ips),
            )
        return blocks

    def attribute(self):
        # Do not assign an instruction to an arbitrary nearest entry. Shared
        # epilogues and tails reached by several callers get a separate total.
        owners = collections.defaultdict(set)
        for entry in sorted(self.entries):
            todo = [entry]
            while todo:
                ip = todo.pop()
                if ip not in self.blocks or entry in owners[ip]:
                    continue
                owners[ip].add(entry)
                todo.extend(
                    i for i in self.blocks[ip].successors if i not in self.entries
                )
        return owners

    def report(self):
        counts = collections.Counter()
        shared = covered = 0
        for ip, block in self.blocks.items():
            covered += block.retired
            owners = self.owners[ip]
            if len(owners) == 1:
                counts[next(iter(owners))] += block.retired
            elif owners:
                shared += block.retired
        total = sum(self.trace.hits.values())
        functions = [
            {
                "va": entry,
                "rva": entry - self.image.base,
                "evidence": sorted(self.evidence[entry]),
                "calls": self.calls[entry],
                "hits": self.trace.hits[entry],
                "retired": counts[entry],
            }
            for entry in sorted(self.entries, key=lambda va: (-counts[va], va))
        ]
        return {
            "sha256": self.image.sha256,
            "image_base": self.image.base,
            "guest_instructions": total,
            "mapped": covered,
            "shared": shared,
            "unassigned": total - sum(counts.values()) - shared,
            "conflicts": sorted(self.conflicts),
            "functions": functions,
            "blocks": [
                {
                    **dataclasses.asdict(block),
                    "owners": sorted(self.owners[block.start]),
                    "edges": [
                        {"to": dest, "count": count}
                        for dest, count in self.trace.edges[block.ips[-1]].most_common()
                    ],
                }
                for block in self.blocks.values()
            ],
        }


def fallback_report(analysis, fallback):
    """Count interpreter retirements separately from the training workload."""
    mnemonics = collections.Counter()
    sites = []
    for ip, hits in fallback.hits.most_common():
        ins = analysis.insns.get(ip)
        text = str(ins) if ins is not None else "<unmapped>"
        mnemonics[text.split()[0]] += hits
        sites.append({"va": ip, "instruction": text, "hits": hits})
    return {
        "retired": sum(fallback.hits.values()),
        "mnemonics": dict(mnemonics.most_common()),
        "sites": sites,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--profile", action="append", type=Path, default=[])
    parser.add_argument("--report", type=Path)
    parser.add_argument(
        "--fallback", type=Path, help="profile collected with an active AOT module"
    )
    args = parser.parse_args()
    try:
        image = Image(args.exe)
        analysis = Discovery(image, Trace(image, args.profile))
        report = analysis.report()
        if args.fallback:
            trace = Trace(image, [args.fallback], fallback=True)
            report["fallback"] = fallback_report(analysis, trace)
        if args.report:
            args.report.write_text(json.dumps(report, indent=2) + "\n")
    except (ValueError, OSError, pefile.PEFormatError) as exc:
        parser.error(str(exc))
    total = report["guest_instructions"]
    functions = report["functions"]
    print(f"{len(functions)} function candidates, {len(analysis.blocks)} blocks")
    print(
        f"{total} guest instructions, {report['shared']} shared, {report['unassigned']} unattributed"
    )
    print("Address      Calls      Instructions   Share  Evidence")
    for row in functions[:12]:
        print(
            f"{row['va']:08x} {row['calls']:9} {row['retired']:17} "
            f"{row['retired'] / max(total, 1):7.2%}  {','.join(row['evidence'])}"
        )

    if total:
        print("Block        Executions   Instructions  Share  Observed destinations")
        for row in sorted(report["blocks"], key=lambda b: -b["retired"])[:12]:
            if not row["retired"]:
                break
            edges = " ".join(f"{e['to']:08x}({e['count']})" for e in row["edges"][:3])
            print(
                f"{row['start']:08x} {row['hits']:14} {row['retired']:14} "
                f"{row['retired'] / total:6.2%}  {edges}"
            )

    if "fallback" in report:
        misses = report["fallback"]
        print(f"{misses['retired']} instructions executed by the interpreter")
        for row in misses["sites"][:12]:
            print(f"{row['va']:08x} {row['hits']:14}  {row['instruction']}")


if __name__ == "__main__":
    main()
