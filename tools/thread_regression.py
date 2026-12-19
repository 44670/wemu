#!/usr/bin/env python3
"""Build a PE32 thread fixture and compare native and Node sync/async runs."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


REPO = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=REPO / "target/release/wemu")
    parser.add_argument("--wasm", type=Path, default=REPO / "web/wemu.wasm")
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--backends", nargs="+", default=["native", "node-sync", "node-async"],
                        choices=["native", "node-sync", "node-async"])
    cases = ["events", "lifecycle", "quota", "sync", "crt", "loader", "parent-exit", "vfs", "messages"]
    parser.add_argument("--cases", nargs="+", default=cases, choices=cases)
    parser.add_argument("--max-insns", type=int, default=100_000_000)
    parser.add_argument("--cc", default="i686-w64-mingw32-gcc")
    args = parser.parse_args()
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    exe = out / "threads.exe"
    source = REPO / "tests/fixtures/runtime/threads.c"
    compile_cmd = [args.cc, "-Os", "-fno-builtin", "-nostdlib", "-Wl,--entry=_entry@0",
                   "-Wl,--no-insert-timestamp", "-Wl,--subsystem,console", "-o", str(exe),
                   str(source), "-lkernel32", "-luser32", "-lgdi32", "-lmsvcrt"]
    subprocess.run(compile_cmd, cwd=REPO, check=True)
    report = {"compile": compile_cmd, "source_sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
              "fixture_sha256": hashlib.sha256(exe.read_bytes()).hexdigest(), "runs": {}}
    observations = {}
    dll = out / "thread-dll.dll"
    if "loader" in args.cases:
        dll_source = REPO / "tests/fixtures/runtime/thread-dll.c"
        dll_command = [args.cc, "-Os", "-fno-builtin", "-nostdlib", "-shared", "-Wl,--entry=_DllMain@12",
                       "-Wl,--no-insert-timestamp", "-o", str(dll), str(dll_source), "-lkernel32"]
        subprocess.run(dll_command, cwd=REPO, check=True)
        report["dll"] = {"command": dll_command, "source_sha256": hashlib.sha256(dll_source.read_bytes()).hexdigest(),
                         "sha256": hashlib.sha256(dll.read_bytes()).hexdigest()}
    for case in args.cases:
        observations[case] = []
        for backend in args.backends:
            label = f"{case}-{backend}"
            mount = Path(tempfile.mkdtemp(prefix=label + "-", dir=out))
            guest_exe = mount / f"threads-{case}.exe"
            guest_exe.write_bytes(exe.read_bytes())
            if case == "loader":
                (mount / dll.name).write_bytes(dll.read_bytes())
            if case == "vfs":
                for name, multiplier, addend in [("a", 3, 1), ("b", 7, 11)]:
                    (mount / f"input-{name}.bin").write_bytes(bytes((i * multiplier + addend) & 255 for i in range(4093)))
            guest_path = "C:\\" + guest_exe.name
            if backend == "native":
                artifact = args.binary.resolve()
                command = [str(artifact), "--mount", f"C:={mount}", "--cmdline", guest_path,
                           "--max-insns", str(args.max_insns), "--screenshot", str(mount / "frame.png")]
            else:
                artifact = args.wasm.resolve()
                command = ["node", "tools/wemu-node.mjs", "--wasm", str(artifact), "--exe", str(guest_exe),
                           "--guest-exe", guest_path, "--mount", f"C={mount}",
                           "--max-insns", str(args.max_insns), "--no-screenshot"]
                if backend == "node-async":
                    command.append("--async-vfs")
                    if case == "vfs":
                        command.extend(["--vfs-delay-first-ms", "100"])
            try:
                result = subprocess.run(command, cwd=REPO, text=True, stdout=subprocess.PIPE,
                                        stderr=subprocess.STDOUT, timeout=120)
                output, exit_code = result.stdout, result.returncode
            except subprocess.TimeoutExpired as error:
                output = error.stdout or b""
                if isinstance(output, bytes):
                    output = output.decode(errors="replace")
                output += "\nHOST_TIMEOUT\n"
                exit_code = None
            log = out / f"{label}.log"
            log.write_text(output)
            rows = re.findall(r"^THREAD .+$", output, re.M)
            summary = re.search(r"THREAD_RESULT checks=(\d+) failures=(\d+)", output)
            passed = exit_code == 0 and summary is not None and int(summary[1]) > 0 and int(summary[2]) == 0
            if case == "vfs" and backend == "node-async":
                peak = re.search(r"vfs_peak_in_flight=(\d+)", output)
                passed = passed and "VFS_COMPLETION_ORDER first=1 second=0" in output and peak is not None and int(peak[1]) >= 2
            report["runs"][label] = {"command": command, "log": str(log), "exit_code": exit_code,
                "artifact_sha256": hashlib.sha256(artifact.read_bytes()).hexdigest(),
                "passed": passed, "observations": rows}
            observations[case].append(rows)
            (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
            print(f"{label}: {'PASS' if passed else 'FAIL'} ({len(rows)} observations)", flush=True)
    report["matching_observations"] = all(group and group[0] and all(rows == group[0] for rows in group[1:])
                                          for group in observations.values())
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    raise SystemExit(0 if report["matching_observations"] and all(row["passed"] for row in report["runs"].values()) else 1)


if __name__ == "__main__":
    main()
