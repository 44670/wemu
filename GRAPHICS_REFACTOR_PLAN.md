# Graphics And Presentation Contract

This document describes the current boundary. The filename is retained for
existing links; earlier migration phases and proposed rollback switches are
historical, not instructions to reintroduce the old compositor.
Open work is tracked in [TODO.md](TODO.md#win32-ui-graphics-and-modules).

## Ownership

| Concern | Owner |
| --- | --- |
| HWND hierarchy, styles, visibility, enabled state, focus/capture, messages | Rust HLE |
| Menu resources, hierarchy, checked/enabled state, popup ownership, command legality | Rust HLE |
| Guest surface memory, GDI/DirectDraw drawing, format conversion, dirty tracking | Rust HLE |
| Browser window chrome, DOM menus, layout, hover/focus/navigation, canvas upload | Browser frontend |
| Native top-level windows, SDL textures, host events | SDL2 frontend |

Rust keeps guest-visible GDI/DirectDraw behavior such as `BitBlt`, `TextOut`,
`StretchDIBits`, `Blt`, `Flip`, `Unlock`, palettes, and surface memory layout.
Top-level title bars, borders, desktop fill, menu bars, and popup overlays are
frontend presentation. `render_hle_windows` marks metadata dirty.

Dialogs still require resource parsing, tracked HWNDs/controls, guest messages
and callbacks, focus/enabled/text/style state, and client drawing through
GDI/DirectDraw. Built-in GDI text retains its 8x8 fallback; browser builds may
use Canvas 2D through `wemu_canvas_text`.

## Window And Surface State

[src/hle_base.rs](src/hle_base.rs) owns HLE state;
[src/hle_directx.rs](src/hle_directx.rs) defines surface/snapshot types,
dirty tracking, JSON serialization, readback, and presentation acknowledgement.

- `HleWindow` tracks logical Win32 window state and its client surface.
- `GuestSurface` tracks the guest pixel buffer, dimensions, pitch, format,
  palette, role, generation, and dirty rectangles.
- GDI `GetDC` and `BeginPaint` draw into client surfaces.
- DirectDraw primary surfaces route to their owner HWND client surface when
  known. Ownership follows cooperative-level/clipper state.
- Guest surface buffers remain addressable by guest code. A rect-relative
  `Lock` result still reports full-surface pitch.
- Mode changes resize the relevant client surface and its host canvas/window.

Keep guest pixels separate from host window chrome. Rust temporary readback or
text buffers are staging allocations, not guest pointers.

## Snapshot And Readback

The source definitions are authoritative for exact fields; the stable concepts are:

| Type | Contents |
| --- | --- |
| `PresentationSnapshot` | Windows, surfaces, active/focus/capture HWNDs, generation, active popup |
| `WindowSnapshot` | HWND/parent/z, title/class, window/client rects, visible/enabled/style state, client surface, DirectDraw ownership, menu tree |
| `SurfaceSnapshot` | Handle, dimensions, bpp, pitch, generation, dirty rects |
| `MenuItemSnapshot` | Command ID, text, separator/enabled/checked state, children |
| `PopupMenuSnapshot` | Owner HWND, popup rect, item tree |

Dirty rectangles are clipped to surface bounds. Empty/contained rectangles are
discarded, redundant rectangles are combined, and capacity overflow becomes
full-surface invalidation. Palette changes may require readback even when pixel
indices are unchanged.

Wasm exports in [src/wasm_exports.rs](src/wasm_exports.rs):

```text
wemu_present_generation_lo / wemu_present_generation_hi
wemu_snapshot_json_ptr / wemu_snapshot_json_len
wemu_surface_rgba_rect / wemu_surface_rgba_ptr / wemu_surface_rgba_len
wemu_ack_present
```

The frontend checks presentation generation, reads snapshot metadata, uploads
dirty RGBA rectangles, and acknowledges that generation. A stale acknowledgement
must not clear newer dirties. Readback uses instance-owned scratch storage;
consume/copy it before another readback overwrites it.

Snapshot presentation is opportunistic during scheduler execution.
`wemu_run` yields for scheduling reasons, not because a frame was presented.
Real DirectDraw primary presents still advance presentation state; decoupling
the run boundary must not suppress a present or its accounting.
See [EMU_RUN_PLAN.md](EMU_RUN_PLAN.md).

## Browser

[web/wemu.js](web/wemu.js) uses vendored 98.css and one canvas per visible
top-level client surface. Canvas pixels contain only the client area.
Dimensions follow surface metadata; input is routed by HWND and client
coordinates, including capture/focus and touch behavior.

Window menus and active popups are rendered as DOM from exported Rust state:

- Rust parses menu resources and controls hierarchy, enabled/checked state,
  active popup ownership, and command validation.
- The browser handles layout, focus, hover, keyboard/touch navigation, and
  presentation. It sends explicit `(HWND, command)` events.
- Popup cancellation and outside clicks send an explicit dismissal event.
- Disabled items, separators, parent-only entries, and stale commands never post
  `WM_COMMAND`. JS must not invent commands or mutate guest menu state.

Browser code loads `./wemu.wasm` from the deployed web tree.
`./build-wasm-release.sh` copies the release artifact there.
Execution uses the yield/timer contract; `requestAnimationFrame` is for layout
and painting.

## SDL2

[src/backend.rs](src/backend.rs) owns one native SDL window per visible
top-level HWND, with textures updated from snapshot surface rectangles.
Route host events by SDL window ID/HWND and follow guest mode/size changes.
SDL window chrome is native; browser DOM menu support does not imply equivalent
SDL menu UI.

## Paint Scheduling

- `InvalidateRect` marks logical update state.
- `BeginPaint` consumes the pending paint state and returns a client DC.
- GDI writes dirty the target client surface; paint completion may flush
  pending presentation.
- A window that stays dirty without validation receives generated `WM_PAINT`
  at most once per scheduler frame. Do not auto-validate it to hide overdraw.

## Headless Screenshots

Headless, Node/wasm, and SDL harness screenshots select a visible top-level
client surface deterministically:

1. Prefer a DirectDraw-owned window.
2. Otherwise prefer the focused top-level window.
3. Otherwise use the largest visible top-level client surface.

If no client surface exists, screenshot capture fails. There is no raw backend
framebuffer fallback or composed desktop screenshot contract. Record deliberate
changes to selection/pixels before updating expected hashes.

## Validation

Apply [AGENTS.md verification](AGENTS.md#verification-by-change).
For graphics/input/menu behavior, inspect an actual browser or SDL2 interaction
and its screenshot; exercise both when the shared contract changes.

Focused coverage includes dirty clipping/overflow, palette and pixel-format
readback, stale acknowledgements, client origins, DirectDraw owner routing,
resize/mode changes, paint generation, menu command legality/dismissal, and
HWND/capture coordinate translation. Use
[DEVELOPMENT.md](DEVELOPMENT.md#local-runs) for replay and live-control commands.

## Limitations And Open Work

Non-client drawing and `GetWindowDC` behavior, dialog/control rendering, and SDL
menu interaction need game-driven verification. Snapshot JSON describes the
current ABI; do not replace it with a speculative binary interface without a
measured need.
