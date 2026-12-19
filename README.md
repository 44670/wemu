<div align="center">

# wemu

**An experimental 32-bit Win32 HLE emulator for classic Windows games.**

[![Rust](https://img.shields.io/badge/Rust-2021-orange.svg)](https://www.rust-lang.org/)
[![Targets](https://img.shields.io/badge/targets-iOS%20%7C%20iPadOS%20%7C%20Linux-blue.svg)](#building)
[![Status](https://img.shields.io/badge/status-experimental-yellow.svg)](#status)

</div>

## Try it Now

Play in your browser at **[wemu.dev](https://wemu.dev)**.

The web frontend supports desktop browsers and mobile Safari, including
**iOS and iPadOS**. Open the site, choose a supported ZIP archive, and run it
without installing a native app.

## About

wemu is a high-level Win32 API emulator focused on old 32-bit Windows games.
It loads PE executables directly, maps guest memory into the host address space,
and implements the small practical subset of x86, USER/GDI, Kernel32, WinMM,
DirectDraw, and runtime APIs needed by real games.

The project is not a Wine replacement. It is a compact compatibility runtime
with deterministic headless output, SDL2 live play, and a browser frontend for
ZIP-mounted games. Live frontends run through a yield-based scheduler and present
guest client surfaces through a snapshot/dirty-rect presentation ABI.

## Status

wemu is under active development. It is useful for trying classic 32-bit
Windows games in the browser, on iOS/iPadOS, or through the SDL2 frontend, but
it is not yet a general-purpose Windows emulator.

Current priorities:

1. Improve compatibility for more old Windows games.
2. Make live play smoother across browser, iOS/iPadOS, and SDL2.
3. Keep the `wemu_run` scheduler, async VFS path, and snapshot presentation
   stable across browser, Node wasm, SDL2, and headless runs.
4. Improve Win32 UI behavior, including messages, timers, dialogs, menus, and controls.
5. Improve GDI and DirectDraw rendering correctness.

Current limitations:

- Game compatibility is still incomplete; missing x86 instructions or Win32 APIs are expected.
- Sound output is not implemented yet.

Non-goals for now:

- Kernel drivers
- 16-bit Windows applications

## Screenshots

| Rich4 | Solitaire | WineMine |
| --- | --- | --- |
| ![Rich4](assets/rich4.png) | ![Solitaire](assets/sol.png) | ![WineMine](assets/mine.png) |

| Caesar 3 | Road Rash | Rats |
| --- | --- | --- |
| ![Caesar 3](assets/caesar3.png) | ![Road Rash](assets/roadrash.png) | ![Rats](assets/rats.png) |

## Optimized for WASM

wemu is designed to run old 32-bit Windows games efficiently in WebAssembly,
with the browser as a first-class target.

Different projects choose different compatibility layers:

- [v86](https://github.com/copy/v86) emulates an x86 PC and hardware in the browser.
- [BoxedWine](https://github.com/danoon2/Boxedwine) runs 32-bit Wine and emulates the Linux kernel and CPU.
- wemu skips the guest OS, kernel, and hardware layers, and implements the Win32 APIs old games need directly in Rust and WASM.

This trades broad system compatibility for a smaller runtime and a shorter path
from Win32 game code to browser graphics, including desktop browsers and mobile
Safari on iOS/iPadOS.

- Native Win32 HLE for common Kernel32, USER, GDI, WinMM, DirectDraw, CRT, and COM calls.
- GDI and DirectDraw calls run as host-side HLE code, avoiding a full guest Windows graphics stack for common 2D game paths.
- Fastmem-style guest memory: guest addresses are directly usable inside a reserved host or wasm address range.
- Release memory accessors inline unchecked host loads/stores for maximum performance; debug builds and explicit checked helpers provide guest-page validation.
- No SoftMMU on the hot memory path. Normal guest loads and stores avoid per-access page-table dispatch, which removes a large source of emulator overhead.
- Yield-based `wemu_run` scheduling lets the browser service async VFS I/O,
  parked waits, timeouts, and guest stops without blocking the event loop.
- Snapshot presentation exports HWND metadata, guest client surfaces, dirty
  rectangles, and RGBA readback; browser and SDL2 own host window presentation.
- A compact Rust and wasm runtime instead of bundling a full Wine environment.

## Features

- 32-bit PE loading with import resolution and mounted drive paths.
- i386 CPU interpreter for the user-space subset needed by target games.
- USER/GDI, Kernel32, WinMM, DirectDraw, CRT, and COM HLE coverage for common game paths.
- Cooperative Win32 guest threads, synchronization objects, waits and asynchronous file operations.
- Rust-owned guest path/VFS policy with native mounts, virtual ZIP files, async
  browser/Node file requests, and writable overlay behavior.
- Snapshot-based browser and SDL2 presentation of guest client surfaces.
- SDL2 live frontend, browser frontend, and Node wasm runner.

## Building

Install a recent Rust toolchain. SDL2 builds also need SDL2 development
libraries installed on the host.

```bash
cargo build
cargo build --release
cargo build --release --features sdl2
```

Build the browser module locally with `./build-wasm-release.sh`. See the
[web frontend instructions](#web-frontend) for setup.

## Running

The native CLI has no subcommands. Mount host directories as guest drives and
pass a guest executable path in `--cmdline`.

```bash
cargo run --release --features sdl2 -- \
  --mount C:=/path/to/game \
  --cmdline 'C:\GAME.EXE' \
  --frontend sdl2
```

Native CLI can also mount a browser-style game ZIP directly. ZIP contents are
exposed under `C:\mnt`, matching the web frontend. If the archive has exactly
one `.exe`, `--cmdline` may be omitted; otherwise pass the guest executable path
shown in the error message.

```bash
cargo run --release -- \
  --zip /path/to/game.zip
```

## 3DOS player

On Nintendo 3DS, wemu serves as a compatibility subsystem for 3DOS, a library OS for game consoles. The 3DS runs `wemu.3dox` as the sole active application. The player runs the guest x86 program, provides Win32 APIs and uses the 3DOS SDK for low-level hardware access. Game files and generated ARM modules stay separate from the player.

With a sibling 3dos checkout, devkitARM, nightly Rust and `rust-src` installed, build the standalone ARM11 application with `make -C 3ds`. Use a matching 3DOX v3 toolchain and FIRM. Install `3ds/build/wemu.3dox` as `/3dos/subsystems/wemu.3dox` on the console SD card. The build packs the [24 px icon](3ds/wemu.icon) into the fixed 64 KiB file header. The freestanding player links the GPLv3 3DS SDK. Keep its source and license materials with any binary distribution.

Select an EXE in the 3DOS browser to pass its absolute SD path as `argv[1]`. Spaces are preserved. Opening `wemu.3dox` directly shows a prompt to select an EXE. The browser has a built-in EXE association. Place a trusted `wemu.3dox` beside an EXE to override the default player for that directory. The guest uses the selected executable's folder and sibling media identified by App DB. Give each game its own directory.

For Rich4 use the following layout.

```text
/3dos/games/windows/rich4/Game/rich4.exe
/3dos/games/windows/rich4/Game/rich4.wemu.aot    (optional ARM code)
/3dos/games/windows/rich4/Media/
```

The executable directory becomes drive C. App DB locates the sibling media directory for drive D and selects Big5 text for Rich4. A 640 × 480 surface fits the wide top display with side borders. Press Y to toggle a magnified view that follows the pointer. The player uses the SDK stick calibration and applies its own mouse dead zone. Adjust the center and travel in the 3DOS browser under **START → Calibrate sticks**. The player draws an arrow while the guest cursor is visible. When the game moves the cursor, subsequent relative movement starts from that position. Games that hide it with `ShowCursor(FALSE)` or `SetCursor(NULL)` can draw their own. Sound output is unavailable.

Press **START** to pause. Select **Touchpad** for relative mouse movement, **Keyboard** to type, or **Game on lower screen** to click and drag directly on the picture. Choose **Exit game** twice to leave. The keyboard's Shift, Ctrl and Alt keys apply to the next touch key. **Fn** opens the function and navigation keys.

| Control | Action |
| --- | --- |
| Slide on the touchpad or move the Circle Pad | Move the pointer |
| C-stick on New 3DS | Fine pointer movement |
| Tap, or tap then hold and slide | Click or drag |
| L / R | Left / right mouse button |
| A / B / X | Enter / Escape / Space |
| D-pad / Y | Arrow keys / toggle zoom |
| SELECT | Toggle the keyboard and restore the previous view |
| START | Pause or resume |
| START + SELECT | Exit immediately to the launching menu or USB monitor |

After a launch from the menu, exiting restores the cursor on the selected EXE or player. If no EXE was selected or the game fails, press B or tap the lower screen to return.

With no usable ARM AOT file, the player explains how to build one. Press A or tap to continue with the slower interpreter, or B to go back. Put a matching `GAME.wemu.aot` beside `GAME.EXE` to enable native acceleration on the next launch.

The 3DOS debug console accepts `state`, `move X Y`, `click X Y`, `right X Y`, `key VK`, `zoom` and `quit`. Coordinates use guest client pixels. `state` includes SD activity, clock and cache status, presentation counts and compiled instruction counts when active.

For a USB launch with DSpico, press START in the 3DOS browser and select **USB Debug**. Wait for `USB READY` and run the following command from the wemu checkout.

```sh
python3 ../3dos/3ds/tools/d3ox.py console 3ds/build/wemu.3dox
```

At the selection prompt, enter `run /3dos/games/windows/rich4/Game/rich4.exe` or another absolute EXE path. The command takes the rest of the line as a single path, including spaces, up to 60 UTF-8 bytes. Enter `continue` to accept interpreter mode or `quit` to leave the prompt. Check the startup log for `AOT loaded` or `AOT fallback`. Use `state` to check that the retired AOT instruction count increases during play. On a direct USB launch, START + SELECT or `quit` returns from the player. The current 3DOS monitor shows the USB loader screen and retains the last frame for inspection. Use `:status` to check for normal stop `05` and `:restart` to launch the same image. Use `:quit` to detach the host while the player keeps running.

If SD reads fail after a rejected console command, update `/luma/payloads/3dos.firm` and launch it again through Luma. Warm reloads retain the current monitor.

## Optional offline compilation

On Linux, build the profiler and the player separately. Use a private working copy of the game. These commands need Python with [the compiler dependencies](tools/aot/requirements.txt) installed.

```bash
mkdir -p tmp
work=$(mktemp -d "$PWD/tmp/aot.XXXXXXXX")
game=/path/to/game
cargo build --release --features aot-profile --target-dir target/profile
target/profile/release/wemu --mount "C:=$game" --cmdline 'C:\GAME.EXE' \
  --max-insns 20000000 --profile "$work/game.trace"
python3 tools/aot_analyze.py "$game/GAME.EXE" --profile "$work/game.trace"
python3 tools/aot_compile.py "$game/GAME.EXE" --profile "$work/game.trace" \
  --target native --out-dir "$work/linux"
cargo build --release --features aot --target-dir target/player
target/player/release/wemu --mount "C:=$game" --cmdline 'C:\GAME.EXE' \
  --max-insns 20000000 --aot-dir "$work/linux"
```

Use `--target 3ds` in a separate output directory for the handheld. Copy only the ARM `GAME.wemu.aot` next to `GAME.EXE`. Uncovered code continues in the interpreter. See the [AOT guide](AOT_GUIDE.md) for a complete example.

Add `--llvm-cfg` to give LLVM explicit branches between hot blocks. All targets reuse the interpreter's Rust instruction and flag logic. The option needs `rustup component add llvm-tools` for Linux and Wasm, or `rustup component add --toolchain nightly llvm-tools` for 3DOS. Compilation runs entirely on the development host. The Wasm target currently supports standalone module tests.

**Load only trusted code.** Linux loads native libraries from the supplied host directory. The 3DS player automatically checks for a module beside the EXE unless built with `make -C 3ds CARGO_FLAGS=--no-default-features`. Hashes check compatibility and integrity. They cannot establish who built a module.

## Web Frontend

Build the module locally and serve just the website directory.

```bash
rustup target add wasm32-unknown-unknown
./build-wasm-release.sh
python3 -m http.server --bind 127.0.0.1 --directory web 8000
```

Open [the local player](http://127.0.0.1:8000/player/). Git ignores generated
Wasm binaries under `web/`.

The browser frontend loads `./wemu.wasm` from `web/`, supports virtual ZIP
mounting for game archives, and services Rust-issued async VFS requests from
JavaScript storage.

## Node Wasm Runner

The Node runner exercises the wasm API without a browser. It uses the same
`wemu_run` yield contract and async VFS request flow as the browser frontend:

```bash
node tools/wemu-node.mjs \
  --wasm target/wasm32-unknown-unknown/release/wemu.wasm \
  --exe /path/to/game/GAME.EXE \
  --guest-exe 'C:\GAME.EXE' \
  --mount C=/path/to/game \
  --max-insns 1000000 \
  --screenshot tmp/wasm-game.png
```

Use this for wasm regressions before debugging browser DOM behavior.

## Screenshot Policy

Headless, wasm, and SDL2 harness screenshots use guest client surfaces, not
Rust-drawn Win32 chrome. The selected surface is deterministic: prefer a
DirectDraw-owned top-level window, then the focused top-level window, then the
largest visible top-level client surface. If no client surface exists yet, the
screenshot request fails instead of using a raw backend framebuffer fallback.

## Testing

For Rust implementation changes, these source-only commands check the build
and embedded unit tests:

```bash
cargo fmt --check
git diff --check
cargo check
cargo test
cargo test --release
```

Check shared Rust changes on the other targets:

```bash
cargo check --features sdl2
cargo check --release --target wasm32-unknown-unknown
```

For HLE implementation, ABI, or import changes:

```bash
python3 tools/verify_hle_abi.py
python3 tools/gen_hle_stubs.py --check
python3 tools/probe_hle_retns.py
```

See [Development](DEVELOPMENT.md) for the thread, storage and browser fixtures.
Use the ignored `private/` directory for your own games, saves and input recordings.
Create it locally with `mkdir -p private` after cloning. Keep emulator logs, traces
and memory dumps out of commits and check reports for private paths before sharing.

## Compatibility Reports

Useful reports include:

- Game title, version, and language
- Exact command line
- Host OS and build target
- Screenshot or short replay
- Last printed stop reason and instruction count
- Missing HLE report, crash report, or console output

Remove private paths, personal information, game files and guest memory before sharing a report. Keep reports focused on reusable Win32 behavior. Avoid game-specific hacks when
describing or fixing compatibility issues.

## Credits

wemu references several open source projects and public interfaces to validate
Win32 behavior and x86 instruction semantics:

- [MinGW-w64 headers](https://www.mingw-w64.org/) for Win32 API prototypes,
  constants, and ABI details.
- [Wine](https://www.winehq.org/) for Win32 API behavior and compatibility
  research.
- [FEX](https://github.com/FEX-Emu/FEX) for x86 instruction behavior and
  emulator implementation references.
- [tiny386](https://github.com/hchunhui/tiny386) for learning and validating
  386 instruction behavior.

## Legal

wemu does not include games, copyrighted game data, Windows system files, or
runtime DLLs. Use only software and media that you are legally allowed to run.

Windows is a trademark of Microsoft Corporation. wemu is not affiliated with,
endorsed by, or sponsored by Microsoft.
