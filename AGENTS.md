# wemu Agent Notes

Write commented, testable Rust for a 32-bit Win32 API HLE emulator for old games.
Keep one crate with focused subsystems. Targets are Linux/i686 headless and
SDL2, `wasm32-unknown-unknown` for Node and the browser, and a standalone 3DOS ARM11 player.
Write source, comments, documentation and commits in English.
Develop all targets directly in this repository. It is the source of truth.
Keep local games, media, saves, input journals and captures in the ignored
`private/` directory. Do not commit game-derived files or generated WebAssembly.
Use the sibling `3dos` checkout for the SDK and ARM simulator.

## Documentation

This file owns repository rules and verification triggers. Read detailed docs
when the task touches their subject:

- Follow [the AOT guide](AOT_GUIDE.md) for offline profiling, cross-target builds and local ARM replays.
- [DEVELOPMENT.md](DEVELOPMENT.md): commands, local fixtures, references, and performance verification.
- [EMU_RUN_PLAN.md](EMU_RUN_PLAN.md): current scheduler contract and tuning defaults.
- [GRAPHICS_REFACTOR_PLAN.md](GRAPHICS_REFACTOR_PLAN.md): current presentation contract.
- [TODO.md](TODO.md): remaining work, not a second set of rules.
- [LESSONS.md](LESSONS.md): debugging notes; verify historical observations against the current build.

## CPU And Memory

- Keep one authoritative direct decoder, instruction implementation, memory
  model, and EFLAGS model. No decoded-instruction/op/block cache, threaded-code
  generator, JIT, or parallel implementation.
- Offline AOT specializes this same Rust CPU with LLVM. Keep one module
  per EXE and target. Covered calls, branches and returns stay inside
  that module across LLVM regions. Preserve block guards and exact fuel.
  Generate only control flow in LLVM IR. Keep instruction semantics and
  precise fault addresses in Rust. Compare both paths on the same profile.
  Keep the ordinary interpreter independent of AOT and profile builds.
  Use the sibling 3DOS simulator for ARM tests. Keep game files, traces
  and compiled sidecars private. Rank several layouts with one set
  of local call samples. Run full replay and cross-target checks on the
  combined candidate. Keep the sample files private as they contain RAM.
- Ordinary release execution stays in the fused CPU batch with retired count
  and prefix state resident. Ordinary guest calls stay in the batch; HLE,
  deadlines, stops, diagnostics, and errors use explicit side exits.
  Per-instruction scheduler, timer, journal, breakpoint-container, formatting,
  and trace work stays off the ordinary path.
- Guest addresses are directly usable in identity-backed host/wasm memory.
  Do not introduce long-term sparse backing or translation caches.
- Native Linux must leave guest-owned addresses free, including the PE hole
  `0x00100000..0x01000000`. Wasm guest RAM is `0x00010000..0x10010000`;
  use `--global-base=0x10010000` and keep `--stack-first` off.
- Keep page registration and guard metadata for allocation/mapping, debug
  assertions, and checked HLE/diagnostic helpers. Do not model page permissions
  beyond this.
- Release scalar guest accesses intentionally use unchecked, inlined host
  loads/stores. Do not add per-access page, range, wrap, or guard checks to
  that ordinary path.
- Assume unaligned halfword and word support for ordinary guest RAM. Keep
  Rust pointer accesses unaligned-safe. Apply ARM code generation options
  consistently to the player and offline modules. Exclude device registers,
  synchronization primitives and operations requiring stronger alignment.
- Small direct memory accessors should inline. Other explicit inlining needs
  profiles, side-by-side linked objdump, and matched native, Wasm and game
  end-to-end gains. No broad `#[inline(always)]` pass.
- Linked hot CPU/batch/completion/scalar-memory text must stay `<= 256 KiB`;
  all linked first-party function text per gate executable must stay `<= 1 MiB`,
  including closures, monomorphizations, and generated functions.
- Debug and explicit trace/watch execution retain the authoritative diagnostic
  path. Keep debug call/RETN balance and unmapped-access assertions. Missing
  instructions fail with opcode, EIP, and register context.
- Check Bochs before implementing an instruction, then manuals/FEX/QEMU as
  needed. Implement only the needed Win32 user-space subset; do not copy
  reference code. Comment opcode arms with the instruction/form.

## HLE

- Implement reusable Win32 behavior; no app-specific branches or success stubs.
  HLE only public Win32/runtime DLLs. Load game-shipped DLLs as PE images or fail
  loudly. Sound output is out of scope; audio stubs may maintain required state.
- Model return values, output memory, persistent state, callbacks, messages,
  timing, and failures. Do not skip guest work or final rendering for benchmarks.
  MIDI/CD completion must not create immediate replay loops; video notify may
  complete immediately where the modeled behavior permits it.
- Return exact i386 cleanup: cdecl `Retn(0)`, stdcall argument bytes, COM including
  `this`. Blocking APIs may return `Wait(HleWaitState)` to park an `HleTask`.
  Keep thunk dispatch indexed by address.
- Put two concise comment lines before each `hle_*` implementation: prototype,
  then behavior. Verify prototypes/cleanup before ABI edits (see verification).
- Internal emulator invariant failures in helpers such as `arg()` should
  panic/assert. Guest output buffers are a separate boundary: use checked
  `Memory::*_checked`/`check_range` helpers and return API failure with
  `ERROR_NOACCESS` for invalid pointers instead of panicking or writing unchecked.
- Keep callback control transfer explicit. Tail callbacks may reuse the active
  HLE border. Non-tail callbacks push `hle_callback_stack` frames;
  `wemu!__async_return` pops them LIFO to resume nested HLE continuations.
- Guest `VirtualAlloc` uses a tracked 64K-aligned arena separate from small
  HLE allocations.
- Header-known missing APIs use generated stubs with exact cleanup, failure
  returns, `ERROR_CALL_NOT_IMPLEMENTED`, and called-symbol reporting in `unimpl`.
  Unknown symbols outside that table still fail through `hle_default`.
  Regenerate the table when real implementations replace stubs.
- New A/W pairs share W-oriented behavior: decode UTF-16 in W, convert ANSI in A,
  and pass Rust-owned text/slices to the common helper. Never cast temporary
  Rust `Vec` pointers to guest `LPSTR`/`LPWSTR`. Existing `wide: bool` and lossy
  string helpers are legacy patterns, not a template for new pairs.

## Scheduler, VFS, And Presentation

- `run_until_yield(timeout_ms)` / `wemu_run` is the live scheduling boundary:
  `AsyncIo`, `Waiting { next_wake_ms }`, `Timeout`, or `Stopped`. Service input,
  time, timers, journal, VFS completion, and ready HLE tasks before running CPU.
  Headless guest time derives from instruction count.
- Presentation is opportunistic, not a public run boundary. Browser/Node
  service async VFS and resume while budget remains; browser execution uses a
  timer, with `requestAnimationFrame` reserved for painting/layout. Wasm yields
  to the host: no blocking sleeps or MessageChannel spin loops. Native live
  loops may sleep outside HLE. Current timing values are in the scheduler doc.
- `GuestPath` owns guest path normalization; `hle_vfs.rs` owns file, mount,
  alias, and drive policy. HLE wrappers decode ABI inputs, call shared
  operations, write outputs, and set errors. Frontends provide bytes for
  Rust-issued requests. Keep ZIP mounting virtual on browser/Node.
- DirectDraw surfaces remain guest-visible memory. Rect-relative `Lock`
  pointers retain full-surface pitch. Route primary presentation to its owner
  HWND client surface when known; GDI `GetDC`/`BeginPaint` use client surfaces.
- Rust owns Win32 window/menu state, callbacks, command validation, and pixels.
  Browser/SDL2 own host chrome and presentation. Browser uses 98.css and one
  client canvas per visible top-level HWND; SDL2 uses one native window per HWND.
  Route input by HWND and honor guest-requested mode/size changes.
- Browser menus are DOM overlays from exported Rust state. Send only explicit
  owner/command or dismissal events; disabled, separator, parent-only, or stale
  items must never post `WM_COMMAND`. Details are in the presentation doc.
- Dirty windows that fail to validate paint receive generated `WM_PAINT` at
  most once per scheduler frame; do not auto-validate them.
- Keep wasm imports small and direct. Use narrow `println!`/`console.log`
  diagnostics for startup failures.

## Running And Publishing

- Native CLI has no subcommand: use `--mount C:=/host/dir` and
  `--cmdline 'C:\Game.exe'`. Executable and `--cwd` paths are guest paths;
  cwd defaults to the executable parent. Instructions are unlimited unless
  `--max-insns` bounds a regression. Node has its own documented CLI.
- Build browser wasm with `./build-wasm-release.sh`; it copies release output
  to `web/wemu.wasm`. Browser code always loads `./wemu.wasm`, never `target/`.
- Put ad hoc screenshots/logs in `tmp/`; default native screenshot is
  `/tmp/wemu.png`. Journal waits are seconds, not instruction counts.
- The browser, Node, 3DS player and synthetic test fixtures live in this tree.
  Keep private fixtures outside `web/` and out of distributable archives.
  Build browser Wasm locally. Check the staged file list for private inputs,
  generated modules and machine-specific paths before committing.

## Verification By Change

For 3DS changes, test on real hardware over DSpico USB by default. Use
simulation alone only for a specific reason such as unavailable hardware,
fault injection or a risk to user data. Report the reason and distinguish
hardware results from simulation.

Select the smallest checks that cover the change. See [Development](DEVELOPMENT.md)
for commands and [AOT](AOT_GUIDE.md) for cross-target comparisons.

- Check modified Markdown links and `git diff --check`.
- For Rust, run `cargo fmt --check` and the relevant Cargo tests. Check the
  affected targets, including `make -C 3ds` for the handheld player.
- Verify HLE signatures before ABI changes. Check the HLE table and generated stubs.
- Use the synthetic VFS and thread fixtures for changes to their contracts.
- For frontend changes, exercise the affected view and inspect its output.
  Keep private screenshots local.
- Use matched builds, instruction counts and representative input sequences for
  performance changes. Report which checks used real hardware.
