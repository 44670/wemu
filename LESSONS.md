# Debugging Notes

Use [AGENTS.md](AGENTS.md) for current rules and
[DEVELOPMENT.md](DEVELOPMENT.md) for commands. Historical failures below are
reproduction clues, not measurements or missing features of every later build.

## Build And Artifact Identity

- Compare the same build profile before attributing a difference to a frontend.
  The SDL2 helper uses release, and `./build-wasm-release.sh` produces the
  release artifact copied to `web/wemu.wasm`. The browser loads that file.
- Debug-only CPU assertions can expose failures hidden by release execution.
  Record the artifact/profile actually tested; a source change alone does not
  update the browser binary.

## HLE Callbacks

- The CPU shadow call stack is a debug aid that must remain consistent with
  guest control transfer. Correct synthetic callback frames rather than
  weakening assertions when HLE changes EIP/ESP.
- `wemu!__async_return` is a synthetic continuation trampoline. Non-tail
  callbacks use LIFO `hle_callback_stack` frames and may resume HLE to invoke
  further callbacks. Tail callbacks may return to the original caller directly.
  Do not apply ordinary thunk RETN handling blindly to either path.
- One historical async-trampoline failure occurred near `4,991,446`
  instructions in its recorded run. Regressions must reach the failing path;
  a successful startup screen alone is insufficient. Re-establish the endpoint
  for a different build, fixture, or replay.

## Files And Media

- Browser ZIP entries mount under `C:\mnt`. Rust VFS/app DB configuration may
  alias a media directory onto another drive. Entries are not universally
  duplicated onto both C: and D:.
- If a game requests `D:\OVER.AVI`, inspect its registered files, active alias,
  and Rust-generated path key. Use real media bytes unless specifically testing
  missing-file or open-only behavior.
- Use narrow startup/media diagnostics: native `println!` or browser
  `console.log` is sufficient for many cases. Add broader instrumentation only
  for a concrete debugging or profiling need.

## Reproduction

- Use Node wasm before browser debugging to isolate Rust, imports, exports, and
  async VFS from DOM/input presentation.
- Keep guest input, mounted data, instruction limits, stop reason, and screenshot
  evidence with the binary identity.
- Confirm browser/menu behavior through real interaction and inspected pixels;
  Node or JSON-only checks do not cover DOM behavior.
