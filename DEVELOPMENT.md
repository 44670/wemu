# Development and verification

## Local runs

Keep your own games in `private/`. This directory is ignored by Git. The
examples use a game under `private/example/Game` with optional media under
`private/example/Media`. Create a writable copy before testing saves.

```bash
mkdir -p private tmp
cargo run --release --features sdl2 -- \
  --mount "C:=$PWD/private/example/Game" --mount "D:=$PWD/private/example/Media" \
  --cmdline 'C:\game.exe' --frontend sdl2 --record private/turn.txt
cargo run --release -- \
  --mount "C:=$PWD/private/example/Game" --mount "D:=$PWD/private/example/Media" \
  --cmdline 'C:\game.exe' --replay private/turn.txt --max-insns 500000000 \
  --screenshot tmp/frame.png
```

For interactive control, add `--sdl-ws 127.0.0.1:8765` to the SDL2 command.
Use `python3 tools/ws_cli.py ping` in another terminal. Journal waits use seconds.

## VFS Lifecycle Regression

The local VFS runner compiles the source-controlled PE fixture with MinGW and
uses fresh mounts for native, Node sync, and Node async execution:

```bash
cargo build --release
./build-wasm-release.sh
python3 tools/vfs_regression.py --out-dir tmp/vfs-current
```

It records commands, artifact hashes, logs, and normalized guest observations in
`report.json`, and fails on a guest assertion or backend mismatch. The fixture
covers creation dispositions, read/write/reopen/truncate, file rename/replace,
delete, metadata, directories, A/W paths, and failure buffers. A second launch
against the same persistent mount checks the saved namespace and contents.
`--backends native node-sync` can isolate a subset while debugging, but does
not establish async parity.

Run adapter fault tests and actual browser ZIP/remount checks with local Chromium
and Python Playwright (install the Python package in a local venv if needed):

```bash
node tests/vfs_node_storage.mjs
python3 tools/vfs_browser_regression.py \
  --exe tmp/vfs-current/vfs-lifecycle.exe \
  --out-dir tmp/vfs-browser-current
```

The browser harness uses `/usr/bin/chromium` by default (`--chromium` overrides
it). It tests stored/compressed ZIPs, IndexedDB transaction aborts, migration of
existing overlay saves, persistent remounts, and the memory-overlay fallback.
Reports and screenshots are saved under the output directory.

## Cooperative Thread Regression

The shared MinGW PE fixture exercises lifecycle/TLS/x87, synchronization,
CRT/FLS cleanup, PE DLL notifications, quota fallback, nested sends, and two
workers reading VFS data and joining. Build the native and Wasm artifacts once,
then run the integration matrix:

```bash
cargo build --release
./build-wasm-release.sh
python3 tools/thread_regression.py --out-dir tmp/threads-current
```

While developing, select only relevant cases/backends, for example
`--cases messages --backends native`. The async VFS case delays its first reply
and checks overlapping requests, reversed completion order, bytes/digests and
shared-handle position. The runner records exact commands and artifact hashes.
Use `--binary target/i686-unknown-linux-gnu/debug/wemu --backends native` after
`cargo build --target i686-unknown-linux-gnu` for diagnostic i686 execution.

The UI variant starts the same workers from a window callback and displays the
result. These harnesses need Python Playwright and Chromium;
SDL2 also needs Xvfb and xdotool:

```bash
python3 tools/thread_frontend_regression.py \
  --backend browser --out-dir tmp/threads-browser
CARGO_TARGET_DIR=target/sdl2-runtime cargo build --release --features sdl2
python3 tools/thread_frontend_regression.py \
  --backend sdl2 --out-dir tmp/threads-sdl2
```

Use a local Python virtual environment when Playwright is not installed in the
system interpreter. The browser mounts a compressed ZIP and delays one worker's
read. Both harnesses use actual window clicks and save result screenshots and
normalized guest observations. Inspect the screenshots as well as the reports.

## HLE ABI And Stub Checks

The verifier uses local MinGW headers. Check a function before changing its ABI:

```bash
python3 tools/verify_hle_abi.py --query FunctionName
python3 tools/verify_hle_abi.py
python3 tools/verify_hle_abi.py --list-skips
python3 tools/gen_hle_stubs.py --check
python3 tools/probe_hle_retns.py
```

Replace `FunctionName` with the API being edited. The skipped-header/dynamic
buckets are not verified prototypes. When implementing a generated stub,
regenerate with `python3 tools/gen_hle_stubs.py`, then inspect the table diff.
The generator also accepts `--wine-dlls` for Wine .spec cross-checking; the
probe checks compiler-emitted stdcall decorations.

Generated failures use zero for most APIs, `E_NOTIMPL` for HRESULT,
`WAIT_FAILED` for waits, and `ERROR_FILE_NOT_FOUND` for registry LSTATUS,
plus `last_error = ERROR_CALL_NOT_IMPLEMENTED`. Called stubs enter the missing-HLE
report's `unimpl` list. Import resolution alone is not implementation coverage.

## Performance verification

Use the same toolchain, CPU affinity, game files, journal and instruction limit
for reference and candidate. Compare the guest endpoint and final frame before
timing. Alternate builds and report separate process CPU and elapsed times.
Keep profiles and captured guest memory in `private/` or `tmp/`.

For linked code sizes, use `python3 tools/wemu_objdump.py --binary target/release/wemu --check`.
For offline code generation and ARM simulation, follow the [AOT guide](AOT_GUIDE.md).
