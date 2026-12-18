# SPDX-License-Identifier: Apache-2.0
"""Connect existing Rust block bodies with explicit LLVM control flow.

Only Rust accesses the CPU. LLVM gets a temporary opaque pointer and an
instruction budget. The C calls here are private compile-time boundaries.
"""

import os
import subprocess
from pathlib import Path

from aot_analyze import direct


def rust_region(bodies, index, watch):
    if index == 0:
        yield """use core::ffi::c_void;

#[no_mangle]
unsafe extern "C" fn block_ip(p: *const c_void) -> u32 {
    unsafe { (*p.cast::<Local>()).cpu.eip }
}
"""
    yield f"""unsafe extern "C" {{
    fn cfg_{index}(p: *mut c_void, left: u32) -> u32;
}}

#[inline(never)]
fn run_{index}(state: &mut crate::abi::Frame, fuel: u32) -> u32 {{
    region(state, fuel, {watch}, |local, left| unsafe {{
        cfg_{index}((local as *mut Local).cast(), left)
    }})
}}"""
    for block, body in bodies:
        yield "#[no_mangle]"
        yield f'unsafe extern "C" fn b_{block.start:x}(p: *mut c_void, left: u32) -> u32 {{'
        yield "    let Local { cpu, mem } = unsafe { &mut *p.cast::<Local>() };"
        for line in body:
            yield "    " + line
        yield f"    left - {len(block.ips)}"
        yield "}"


def control_flow(analysis, groups):
    """Branch on actual EIP. An unseen successor returns to module dispatch."""
    yield "declare dso_local i32 @block_ip(ptr)"
    for index, members in enumerate(groups):
        local = {block.start for block in members}
        for start in sorted(local):
            yield f"declare dso_local i32 @b_{start:x}(ptr, i32)"
        yield f"""define dso_local i32 @cfg_{index}(ptr noalias %cpu, i32 %fuel) #0 {{
entry:
  %budget = alloca i32, align 4
  store i32 %fuel, ptr %budget
  %cur = call i32 @block_ip(ptr %cpu) alwaysinline
  switch i32 %cur, label %out ["""
        for block in members:
            yield f"    i32 {block.start}, label %b{block.start:x}"
        yield """  ]
out:
  %result = load i32, ptr %budget
  ret i32 %result"""
        for block in members:
            tag = f"{block.start:x}"
            yield f"""b{tag}:
  %old{tag} = load i32, ptr %budget
  %new{tag} = call i32 @b_{tag}(ptr %cpu, i32 %old{tag}) alwaysinline
  store i32 %new{tag}, ptr %budget"""
            last = block.ips[-1]
            targets = set(analysis.trace.edges[last])
            targets.update(block.successors)
            targets.add(direct(analysis.insns[last]))
            targets &= local
            if not targets:
                yield "  br label %out"
                continue
            # A guard miss or short budget leaves EIP unchanged. Test progress
            # before a backedge, including a loop to the current block.
            yield f"""  %ok{tag} = icmp ult i32 %new{tag}, %old{tag}
  br i1 %ok{tag}, label %jump{tag}, label %out
jump{tag}:
  %ip{tag} = call i32 @block_ip(ptr %cpu) alwaysinline
  switch i32 %ip{tag}, label %out ["""
            for dest in sorted(targets):
                yield f"    i32 {dest}, label %b{dest:x}"
            yield "  ]"
        yield "}"


def libdir(*args):
    path = subprocess.check_output(
        ["rustc", *args, "--print", "target-libdir"], text=True
    )
    return Path(path.strip())


def llvm_bin(target):
    override = os.getenv("WEMU_LLVM_BIN")
    if override:
        return Path(override).resolve()
    channel = ["+nightly"] if target == "3ds" else []
    folder = libdir(*channel).parent / "bin"
    if not (folder / "llvm-link").is_file():
        option = "--toolchain nightly " if channel else ""
        raise ValueError(
            f"missing llvm-link. Run rustup component add {option}llvm-tools"
        )
    return folder


def compile_object(target, cfg, obj, keep):
    """Inline Rust block bodies and their explicit successor edges together."""
    tools = llvm_bin(target)
    work = cfg.parent
    linked, optimized = work / "linked.bc", work / "optimized.bc"
    module = work / "blocks.ll"
    # Copy only the target declaration. Cpu layout and Rust symbol names are
    # private to the block module and never enter the control flow generator.
    with module.open() as source:
        layout = []
        for line in source:
            if line.startswith("target "):
                layout.append(line)
            if not line.strip() and layout:
                break
    if not all(
        any(s.startswith(key) for s in layout)
        for key in ("target triple", "target datalayout")
    ):
        raise ValueError("rustc did not supply the target layout")
    attrs, options = "", []
    public = "wemu_aot_run"
    if target == "3ds":
        attrs = (
            ' "target-cpu"="mpcore" "target-features"="+v6k,+vfp2,-d32,-strict-align"'
        )
        options = ["-mcpu=mpcore", "-mattr=-strict-align,+v6k,+vfp2"]
    else:
        public += ",wemu_aot_meta"
        if target == "native":
            options.append("-relocation-model=pic")
    cfg.write_text(
        "".join(layout)
        + f"attributes #0 = {{ alwaysinline nounwind{attrs} }}\n"
        + cfg.read_text()
    )
    subprocess.run([tools / "llvm-link", module, cfg, "-o", linked], check=True)
    subprocess.run(
        [
            tools / "opt",
            linked,
            "-passes=internalize,globaldce,default<O3>",
            f"-internalize-public-api-list={public}",
            "-o",
            optimized,
        ],
        check=True,
    )
    llc = [
        tools / "llc",
        "-O3",
        *options,
        "-function-sections",
        "-data-sections",
        optimized,
    ]
    subprocess.run([*llc, "-filetype=obj", "-o", obj], check=True)
    if keep:
        subprocess.run(
            [tools / "llvm-dis", optimized, "-o", work / "code.ll"], check=True
        )
        subprocess.run([*llc, "-filetype=asm", "-o", work / "code.s"], check=True)


def link_player_module(target, obj, dest, wasm_options):
    """Link the same two public entry points as the rustc-only path."""
    if target == "native":
        subprocess.run(
            ["cc", "-shared", "-s", "-Wl,-z,defs,--gc-sections", "-o", dest, obj],
            check=True,
        )
        return
    builtins = list(
        libdir("--target=wasm32-unknown-unknown").glob("libcompiler_builtins-*.rlib")
    )
    if len(builtins) != 1:
        raise ValueError("could not identify the Wasm compiler builtins")
    subprocess.run(
        [
            libdir().parent / "bin" / "rust-lld",
            "-flavor",
            "wasm",
            "-o",
            dest,
            obj,
            "--strip-all",
            "--no-entry",
            *wasm_options,
            "--export=wemu_aot_run",
            "--export=wemu_aot_meta",
            "--export=__heap_base",
            *builtins,
        ],
        check=True,
    )
