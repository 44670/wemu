#!/usr/bin/env python3
"""Build and compare one Win32 PE fixture under native and Node sync/async VFS."""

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
    parser.add_argument("--out-dir", type=Path, default=REPO / "tmp/vfs-current")
    parser.add_argument("--backends", nargs="+", choices=["native", "node-sync", "node-async"],
                        default=["native", "node-sync", "node-async"])
    parser.add_argument("--cc", default="i686-w64-mingw32-gcc")
    args = parser.parse_args()
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    exe = out / "vfs-lifecycle.exe"
    compile_cmd = [args.cc, "-Os", "-fno-builtin", "-nostdlib", "-Wl,--entry=_entry@0", "-Wl,--no-insert-timestamp",
                   "-Wl,--subsystem,console", "-o", str(exe),
                   str(REPO / "tests/fixtures/vfs/lifecycle.c"), "-lkernel32", "-lmsvcrt"]
    subprocess.run(compile_cmd, check=True, cwd=REPO)
    report = {"compile": compile_cmd, "fixture_sha256": hashlib.sha256(exe.read_bytes()).hexdigest(),
              "runs": {}}
    observed = []
    for backend in args.backends:
        root = Path(tempfile.mkdtemp(prefix=backend + "-", dir=out))
        (root / "Data").mkdir()
        (root / "Data/Mixed.DAT").write_bytes(b"contents")
        (root / "Data/Caf\u00e9.bin").write_bytes(b"caf")
        (root / "Data/\u96ea.bin").write_bytes(b"snow")
        (root / "MountedEmpty.bin").write_bytes(b"")
        guest_exe = root / exe.name
        guest_exe.write_bytes(exe.read_bytes())
        if backend == "native":
            artifact = args.binary.resolve()
            command = [str(artifact), "--mount", f"C:={root}", "--cmdline", r"C:\vfs-lifecycle.exe",
                       "--max-insns", "5000000"]
        else:
            artifact = args.wasm.resolve()
            command = ["node", "tools/wemu-node.mjs", "--wasm", str(artifact), "--exe", str(guest_exe),
                       "--guest-exe", r"C:\vfs-lifecycle.exe", "--mount", f"C={root}",
                       "--max-insns", "5000000", "--no-screenshot"]
            if backend == "node-async":
                command.append("--async-vfs")
        result = subprocess.run(command, cwd=REPO, text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=120)
        log = out / (backend + ".log")
        log.write_text(result.stdout)
        observations = re.findall(r"^VFS .+$", result.stdout, re.M)
        summary = re.search(r"VFS_RESULT checks=(\d+) failures=(\d+)", result.stdout)
        passed = result.returncode == 0 and summary is not None and int(summary[2]) == 0
        report["runs"][backend] = {"command": command, "log": str(log), "root": str(root),
            "artifact_sha256": hashlib.sha256(artifact.read_bytes()).hexdigest(),
            "exit_code": result.returncode, "passed": passed, "observations": observations}
        observed.append(observations)
        print(f"{backend}: {'PASS' if passed else 'FAIL'} ({log})", flush=True)
    report["matching_observations"] = bool(observed) and bool(observed[0]) and all(
        rows == observed[0] for rows in observed[1:])
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    raise SystemExit(0 if report["matching_observations"] and all(
        run["passed"] for run in report["runs"].values()) else 1)


if __name__ == "__main__":
    main()
