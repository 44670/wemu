# Remaining Work

Repository rules and validation triggers live in [AGENTS.md](AGENTS.md).
Commands and fixture setup live in [DEVELOPMENT.md](DEVELOPMENT.md).
This list tracks open work; confirm each gap in code before implementing it.

## Current Priorities

1. Extend game regression coverage from startup to sustained play.
2. Profile browser slowness by CPU, HLE, graphics, VFS, text, and canvas upload
   before changing timing or optimizing another subsystem.

## VFS Boundary

The [VFS tests](DEVELOPMENT.md#vfs-lifecycle-regression) exercise persistent file operations and recovery.

- Full sharing/locking and delete-pending file identity. Async rename/delete
  currently require closed handles and otherwise return a sharing violation;
  native/memory handles retain their original bytes after namespace changes.
- Directory subtree moves, cross-volume copy/move, complete timestamps, and
  persistence of non-readonly DOS attributes on native host mounts.
- Measure the cost of host metadata queries before optimizing file access.

## Threads, Synchronization, And Time

See the [scheduler contract](EMU_RUN_PLAN.md) and [worker fixtures](DEVELOPMENT.md#cooperative-thread-regression).

- Profile workloads with several active guest threads.
- Extend loader failure rollback and module unloading/refcount behavior when
  required by a real program; this goal does not rewrite the general loader.
- Extend window destruction beyond retained presentation metadata; dead owners
  already reject new sends/posts and release their queues/timers.
- Extend deterministic native/wasm scenarios around nested callbacks, USER/MM
  timers, and media completion. Preserve existing callback-stack and timing tests.

## Regressions And Observability

- Extend replay coverage to dice/turn flow, buying/selling, modal prompts,
  menu/popup cancellation and selection, text input, and save/load.
- Add a journal/input path to `tools/wemu-node.mjs` so native and wasm can run
  the same interaction scenarios through the existing run/yield contract.
- Convert inspected GUI regressions into stable pixel/region checks.
- Add verified app DB entries with game version, test date, method, and evidence.
- Add `wemu_canvas_text` counters for calls, copied pixels, total/worst time,
  and cache statistics if caching is introduced.
- Measure browser memory and input/presentation latency alongside execution time.

## CPU, Memory, And ABI Coverage

- Implement missing instruction forms when demonstrated by a game or test.
  Expand x87 tests for stack effects, status, conversions, rounding, comparisons,
  and memory formats.
- Audit Linux/i686 address layout with libc and SDL2 loaded; keep evidence that
  host mappings leave guest-owned ranges available.
- Audit remaining HLE output writes and migrate unchecked guest buffers to the
  checked boundary. Ordinary release CPU accesses remain unchecked as required
  by AGENTS.md.
- Finish prototype/behavior comments where missing.
- Classify the ABI verifier's skipped-header/dynamic entries, including COM,
  CRT internals, Winsock, OLE/OLEAUT, and DirectInput.

## Text And Locale

- Connect app DB locale/codepage data, including Big5, to ANSI filenames and text.
  `text_encoding.rs` currently supplies lossy single-byte primitives.
- Migrate legacy A/W helpers to shared W-oriented behavior during related fixes.
  There is no canonical stack-backed A-to-W forwarding helper yet; introduce
  guest staging only when an API needs a guest pointer.
- Expand conversion, size/truncation/null-termination, and A/W parity tests.

## Win32 UI, Graphics, And Modules

- Extend message/dialog/control behavior through concrete failing scenarios:
  posted versus sent messages, removal semantics, accelerators, focus/capture,
  default buttons, enabled/text/style state, and owner drawing.
- Continue dialog resource and control coverage through tracked HWNDs and
  guest callbacks. Menu snapshots and browser DOM menus already exist.
- Extend DirectDraw clipping, color-key, palette, attached/back-buffer, lock,
  and pitch coverage; profile blit/readback/text/upload costs before optimizing.
- Improve remaining INI/profile, file-sharing, and module-loading semantics with
  focused fixtures. Game-shipped DLLs remain mapped PE images, never HLE targets.
- Audit non-client drawing and common-control rendering limitations identified
  in [the presentation contract](GRAPHICS_REFACTOR_PLAN.md#limitations-and-open-work).

## Deferred

- Sound output remains deferred until graphics, input, timing, and regressions
  are stable. Current media work covers startup/probing/control flow.
- Broaden the game regression set as repeatable interaction coverage grows.
- Further CPU optimization remains within the single-decoder interpreter design.
  JITs and decoded caches are outside the current architecture.
