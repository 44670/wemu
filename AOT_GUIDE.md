# Profile-guided AOT for wemu

Use this development guide to improve a game with a repeatable local experiment. Keep game files, profiles, generated code, libraries and screenshots in private scratch directories. The tools are separate so an agent can inspect each result and decide what to change. Run these commands from this repository. Put your own test files under the ignored `private/` directory.

## Execution contract

One EXE has **one target-specific module**. For `game.exe` the filename is `game.wemu.aot`. Only the final extension changes. Keep Linux, ARM and Wasm builds in separate directories.

- Maintain instruction semantics once in the Rust [CPU](src/cpu.rs) and [scalar accesses](src/scalar_memory.rs). The [backend](tools/aot/backend.rs) supplies constant instruction bytes to the same prefix decoder and `Cpu::exec_opcode`. Guest registers, flags, addresses and data stay dynamic. Keep operand effects, flag rules and faults out of the generator. The [LLVM IR generator](tools/aot_cfg.py) only connects blocks.
- A function candidate helps explain a hotspot. A basic block defines a legal entry. A region groups frequently connected blocks for LLVM. Neither region boundaries nor inferred function extents constrain guest control flow.
- The runtime calls `wemu_aot_run(frame, fuel)` once. Direct and indirect CALL, JMP, conditional branches and RET to covered entries stay inside the module. A local dispatch loop follows the actual next EIP across regions. Guest calls use the guest stack. Loops and recursion do not recursively invoke the host runtime.
- [The ABI](src/aot_abi.rs) has sixteen little-endian words. The result is unused fuel. The batch budget already accounts for scheduler deadlines. A short budget, unmapped AOT entry, changed block or unsupported operation leaves the next guest instruction to the interpreter. HLE returns to the ordinary scheduler. Invalid backend exits are errors. Preserve this contract when optimizing.
- Use `cpu.eflags()` and `cpu.set_eflags(word)` for architectural reads and writes. An ALU result carries the source for low-byte parity until an instruction or a frame export needs PF. The interpreter keeps CF, AF, ZF, SF and OF as booleans. ARM AOT packs those five bits into one word to reduce register pressure. The storage choice is static and both use the same Rust operations. The ABI still transfers a complete EFLAGS word, including on a guard or budget exit. Rebuild sidecars after changing CPU semantics. The EXE hash cannot detect stale compiler output.
- Eligible PE32 blocks use file-backed, read-only executable sections. Common integer operations include arithmetic, shifts, bit tests, conditional moves, multiply, divide, stack and string operations. A divide fault commits only the preceding instructions and retries at the faulting EIP in the interpreter. Cold code, x87, MMX and diagnostics stay in the interpreter. The first visit checks the entire original block. Within one region call the compiler may reuse that result until a guest write can overlap code. Packed code, asynchronous code edits and writes to later instructions within the executing block are outside the current model.
- Only run trusted modules. Executable SHA-256 and the ARM payload digest detect mismatches and damage. They provide no authentication. Linux loads a native library from the explicitly supplied directory, which can execute code when loaded. The 3DS player trusts a sidecar next to the EXE.

## 1. Establish a reference

Use a clean working copy of your own game files. This example expects `Game/game.exe` and the sibling `Media` directory. Exclude any old sidecar when preparing the reference card. Keep save files, configuration, mount layout, replay and limits fixed. Record an input journal as `private/turn.txt` with [the SDL2 frontend](DEVELOPMENT.md#local-runs). Change the filenames, paths and instruction budgets below to match the application.

```bash
mkdir -p tmp
work=$(mktemp -d "$PWD/tmp/aot.XXXXXXXX")
game="$PWD/private/example"
exe="$game/Game/game.exe"
python3 -m venv "$work/venv"
source "$work/venv/bin/activate"
python3 -m pip install -r tools/aot/requirements.txt
rustup component add llvm-tools
cargo build --locked --release --features aot-profile --target-dir target/profile
cargo build --locked --release --features aot --target-dir target/player
record="$PWD/target/profile/release/wemu"
player="$PWD/target/player/release/wemu"
guest=(--mount "C:=$game/Game" --mount "D:=$game/Media" --cmdline 'C:\game.exe')
turn=("${guest[@]}" --replay private/turn.txt --max-insns 700000000)
"$player" "${turn[@]}" --screenshot "$work/reference.png" >"$work/reference.log" 2>&1
sha256sum "$exe" "$player" "$work/reference.png" private/turn.txt
```

Inspect the image and stop report before accepting them. Use a journal that reaches the scene you want to optimize. Reserve a different input sequence for validation when tuning a profile. Headless time derives from guest instructions. Long waits can make message polling dominate elapsed time.

## 2. Discover and profile

```bash
python3 tools/aot_analyze.py "$exe" --report "$work/static.json"
"$record" "${turn[@]}" --profile "$work/turn.trace" --screenshot "$work/training.png"
cmp "$work/reference.png" "$work/training.png"
python3 tools/aot_analyze.py "$exe" --profile "$work/turn.trace" --report "$work/hot.json"
```

[Discovery](tools/aot_analyze.py) follows the PE entry, exports, TLS callbacks and direct calls, then considers observed indirect calls, callback targets and weaker prologues. The [recorder](src/profile.rs) aggregates actual source and destination addresses with counts. A profile must be a new file. Record with AOT off. Repeat `--profile` on analysis or compilation to add counts from other sessions of the same EXE.

Inspect function evidence, exclusive instruction totals, shared tails, unattributed instructions and conflicts. In `hot.json` each block has instruction addresses, owners, static successors and observed edges. Addresses are guest VAs. Profile counts exclude HLE dispatches and differ from the global instruction limit. A frequent call into a Win32 thunk belongs in an HLE or scheduler investigation. Adding nearby guest code cannot remove that API boundary.

## 3. Compile and compare

```bash
n=192
region=64
python3 tools/aot_compile.py "$exe" --profile "$work/turn.trace" --target native \
  --top "$n" --region-insns "$region" --out-dir "$work/native-$n" --keep --llvm-cfg
python3 tools/aot_compare.py --binary "$player" --aot-dir "$work/native-$n" \
  --out-dir "$work/compare-$n" --cpu 1 --runs 7 --warmups 1 \
  --frame-sha256 "$(sha256sum "$work/reference.png" | cut -d' ' -f1)" -- "${turn[@]}"
```

Pick a CPU in the host's affinity mask. Use a new comparison directory each time. [The compiler](tools/aot_compile.py) runs rustc and LLVM automatically. The build JSON records the compiler, control flow choice, hashes, blocks, regions, estimated coverage, skipped work, profiled cross-region traffic and exits. `--top` limits selected blocks. `--region-insns` bounds merging without splitting blocks. Its default is 128. Set it to 1 to force all transfers across region boundaries.

`reused_guards` lists blocks whose visits justify reusing validation. The bitmask belongs to one region call. Stores invalidate the mask across the entire watched interval, including unaligned words starting up to three bytes earlier. Bulk string writes clear it once before the loop. Use `--no-guard-reuse` to compare full checks on every visit. `hot_entries` lists common external entry addresses. All other covered addresses remain reachable through the module dispatcher.

The default path emits a Rust dispatch loop per region. Try `--llvm-cfg` on loops with frequent internal jumps. It inlines the same Rust blocks into an explicit LLVM graph using `llvm-link`, `opt` and `llc` from the matching Rust toolchain. A local branch always uses the resulting EIP. Unseen successors re-enter module dispatch. Use `WEMU_LLVM_BIN` only to select a compatible external LLVM tool directory. Native linking needs `cc`. All compilers run on the development computer.

`--keep` retains generated Rust, optimized LLVM IR and assembly, plus the ARM ELF and the explicit `.cfg.ll` graph when applicable. Inspect `.cfg.ll` for the intended backedges. Inspect `.ll` and the linked disassembly for actual loops, spills and guard cost. Calls to `block_ip`, `b_<address>`, `cfg_<index>` and the opcode decoder should disappear from hot code.

[The comparison tool](tools/aot_compare.py) alternates interpreter and AOT runs of the same release executable. It checks the stop reason, EIP, GPRs, EFLAGS, instruction count, guest stdout and PNG digest. Require nonzero compiled work. Compare wall and process CPU medians separately. A profiler build changes per-instruction cost, so use the player for both timings.

1. Rank blocks by retired instructions. Check `exits` and small missing connecting blocks before increasing the size limit.
2. Compare 64, 96, 128, 192 and 256 blocks. Compute retired instructions per successful module entry as `retired / (calls - misses)`. Here `calls` counts runtime entries, including no-progress attempts. Internal guest calls and region transitions do not increment it.
3. Change one variable. Use repeated `--only 0xVA` or `--skip 0xVA` for block isolation. Inspect the generated assembly for unnecessary register spills, repeated guards, expensive flag materialization or dispatch on hot backedges.
4. Screen variants together with the same input samples. Verify the combined candidate on both journals and inspect the resulting images. A larger module can cost more to compile and execute even when coverage rises. Record the binary hashes, compiler, sizes, inputs, medians, counts and rejected alternatives.

After checking against the interpreter, compare two modules directly. Use the same blocks, regions and binary to isolate the control flow change.

```bash
python3 tools/aot_compile.py "$exe" --profile "$work/turn.trace" --target native \
  --top "$n" --region-insns "$region" --out-dir "$work/rust-$n" --keep
python3 tools/aot_compare.py --binary "$player" --baseline-aot-dir "$work/rust-$n" \
  --aot-dir "$work/native-$n" --out-dir "$work/head-to-head-$n" --cpu 1 --runs 11 \
  --frame-sha256 "$(sha256sum "$work/reference.png" | cut -d' ' -f1)" -- "${turn[@]}"
```

### Screen ARM variants before a full replay

Record once with [the sampler](tests/aot_samples.py). It compiles the retained native Rust input into a diagnostic library. The [recorder](tests/support/aot_capture.rs) saves the initial and final frame, fuel and touched 64-byte guest memory ranges. Keep the output private. Use Linux, a C compiler, the Unicorn 2.1.4 wheel and the ARM prerequisites below.

```bash
python3 tests/aot_samples.py record --module "$work/rust-$n/game.wemu.aot" \
  --binary "$player" --out-dir "$work/samples" --bits 10 -- \
  "${turn[@]}" --screenshot "$work/sampled.png"
cmp "$work/reference.png" "$work/sampled.png"
for size in 64 96 128; do
  python3 tools/aot_compile.py "$exe" --profile "$work/turn.trace" --target 3ds \
    --top "$n" --region-insns "$size" --out-dir "$work/layout-$size" --llvm-cfg
done
python3 tests/aot_samples.py compare --exe "$exe" --samples "$work/samples/calls.samples" \
  "$work"/layout-*/game.wemu.aot
```

The sampler selects roughly one call in `2^bits`. Lower `--bits` for rare paths. Each candidate must use the same EXE and block entry set. Change the region size, branch layout or guard policy freely. Rank by `arm_words` and inspect `arm_blocks` and module size. Replay seconds include the host test harness. These samples cover individual calls and their recorded memory ranges. They can miss infrequent paths, writes to unobserved memory, and scheduler or display regressions. Use the full replay for acceptance and time uninstrumented builds only.

### Measure what still runs in the interpreter

Use a separate diagnostics binary. Keep the exact executable, journal and limits used to train the module.

```bash
cargo build --locked --release --features aot,aot-profile --target-dir target/diagnostics
diagnostics="$PWD/target/diagnostics/release/wemu"
"$diagnostics" "${turn[@]}" --aot-dir "$work/native-$n" \
  --profile "$work/fallback.trace" --screenshot "$work/fallback.png"
cmp "$work/reference.png" "$work/fallback.png"
python3 tools/aot_analyze.py "$exe" --profile "$work/turn.trace" \
  --fallback "$work/fallback.trace" --report "$work/remainder.json"
```

Read `fallback.retired`, `fallback.sites` and `fallback.mnemonics`. A frequently interpreted instruction can belong to an already compiled block. Check short budgets and jumps into block interiors before adding opcode support. For matching runs, compiled plus fallback retirements should equal the full profile count. A missing or incompatible module aborts diagnostic recording. The compiler rejects `WEMU-FALLBACK` traces as training input.

## 4. Prove control flow and fallback

Install MinGW i686 binutils for the synthetic PE. Add Node, the Rust Wasm target, nightly Rust with `rust-src`, devkitARM and Unicorn for the optional target checks.

```bash
rustup target add wasm32-unknown-unknown
rustup component add --toolchain nightly rust-src llvm-tools
python3 -m pip install unicorn==2.1.4
python3 tests/aot_regression.py --profiler "$record" --runner "$player" --diagnostics "$diagnostics" \
  --out-dir "$work/fixture" --arm --wasm --llvm-cfg
```

[The synthetic program](tests/aot_fixture.S) runs with isolated and merged regions. Its first compiled entry retires 43 instructions across direct and indirect calls, jumps, a loop and returns. An x87 reset forces fallback. A second entry covers integer and string operations, parity consumers, flag transfers and borrow boundaries. Expect 138 of 144 instructions in two compiled entries. Tests compare 150 native instruction limits, mutate code in an entry and a callee, and exhaust fuel after a CALL. They also check stack effects, precise divide faults, unaligned page-crossing copies, and stores into an already checked loop head. The ARM test checks all 256 low-byte parities at a budget exit. Keep this test independent of commercial game data.

`--target wasm32` produces a module importing `env.memory`. [The Node test](tests/aot_wasm.mjs) checks the ABI in isolation. The browser player does not load these modules yet.

## 5. Validate the actual ARM application locally

Use sibling `../3dos` and its `3ds/tools/d3sim.py` simulator. Install `dosfstools` and `mtools`. The following commands use disposable raw images. Adjust the image size to fit your files.

```bash
make -C ../3dos build/3dos-usb.firm
make -C 3ds replay JOURNAL=../private/turn.txt LIMIT=700000000
make -C 3ds
python3 tools/aot_compile.py "$exe" --profile "$work/turn.trace" --target 3ds \
  --top "$n" --region-insns "$region" --out-dir "$work/arm-$n" --keep --llvm-cfg
base="$work/plain.img"
fast="$work/arm-$n.img"
export PATH="$PATH:/usr/sbin"
truncate -s 1G "$base"
mkfs.fat -F 32 "$base"
mmd -i "$base" ::/3dos ::/3dos/games ::/3dos/games/windows ::/3dos/games/windows/example
mcopy -s -i "$base" "$game/Game" "$game/Media" ::/3dos/games/windows/example/
cp --sparse=always "$base" "$fast"
mcopy -i "$fast" "$work/arm-$n/game.wemu.aot" ::/3dos/games/windows/example/Game/
python3 tests/aot_3ds.py --exe /3dos/games/windows/example/Game/game.exe --card "$base" --limit 700000000 \
  --interpreter --out-dir "$work/arm-base"
python3 tests/aot_3ds.py --exe /3dos/games/windows/example/Game/game.exe --card "$fast" --limit 700000000 \
  --require-aot --reference "$work/arm-base/report.json" --out-dir "$work/arm-run-$n"
```

The replay 3DOX runs the supplied journal and presents the last frame through the actual LCD conversion. The [ARM runner](tests/aot_3ds.py) sends a USB launch command in the simulator. Compare the two reports, both screens and the debug log. Guest writes stay in a disposable overlay. For New 3DS, pass `--new-3ds` to both commands. Use the live player for interaction tests. See [3DOS controls](README.md#3dos-player).

To check generated ARM code, repeat the accelerated replay with `--arm-profile` and a fresh output directory. The optional [native counter](tests/aot_blocks.c) needs Linux, a C compiler and the Unicorn 2.1.4 wheel. It ranks translated blocks in `arm-blocks.csv` by dynamic instruction words. Look up the addresses in the retained ELF with `arm-none-eabi-objdump -d -C`. These counts include predicated words and cover only the ARM module. Use uninstrumented runs to measure time.

Use the same 3DOX and model for ARM comparisons. Native and handheld rendering and timing can differ. Host seconds measure the simulation. Neither virtual timer ticks nor simulated clock and L2 acknowledgements predict physical performance. Leave real hardware untouched for this workflow.

The [ARM linker](tools/aot/arm/code.ld) places at most 256 KiB of executable code at `0x27c00000`. [The loader](src/handheld/aot.rs) validates the 96-byte header, sorted entry table, addresses, lengths and hashes, then publishes the code with cache maintenance. Keep the target ABI synchronized. Rebuild sidecars after changes to the shared CPU. Run the [ordinary regression gates](AGENTS.md) for CPU, memory or scheduling changes.

Both ARM builds pass `-Ctarget-feature=-strict-align` to the player or specialization crate. 3DOS sets SCTLR.U and clears SCTLR.A. Ordinary guest RAM supports unaligned halfword and single-word transfers. Keep Rust pointer accesses unaligned-safe. Device registers, synchronization and multiple-word transfers have stricter rules. See [ARM11 MPCore TRM, section 4.2](https://documentation-service.arm.com/static/5e8e1cd9fd977155116a4a7a#page=198). Nightly rustc warns about this LLVM feature. Check the generated instructions and rerun the fixtures after toolchain changes.
