// SPDX-License-Identifier: Apache-2.0
//! This is a rustc input, compiled separately from the player. LLVM sees
//! constant instruction bytes but keeps every data operand and branch live.
#![allow(dead_code)]
#![deny(unsafe_op_in_unsafe_fn)]
#![cfg_attr(target_os = "none", no_std)]

#[cfg(target_os = "none")]
#[macro_use]
extern crate alloc;
#[cfg(target_os = "none")]
use alloc::string::String;

#[cfg(target_os = "none")]
mod handheld {
    pub mod prelude {
        pub use alloc::vec::Vec;
        pub use core as std;
        pub use num_traits::Float as _;
    }
}

#[cfg(debug_assertions)]
compile_error!("the offline backend requires the release memory model");

#[derive(Debug)]
enum Error {
    Cpu(String),
    DivideFault,
}
type Result<T> = core::result::Result<T, Error>;

// A separate native test build can record short ARM replay inputs.
#[cfg(wemu_aot_samples)]
mod capture {
    include!(env!("WEMU_AOT_SAMPLER"));
}

mod memory {
    use crate::Result;

    pub struct Memory {
        pub start: u32,
        pub operands: u128,
        pub verified: u32,
        pub watch: (u32, u32),
    }

    impl Memory {
        // A single guest thread owns RAM during a region. Any scalar store
        // that can reach checked code invalidates all local validation bits.
        // The compiler widens the interval for stores of up to four bytes.
        #[inline(always)]
        fn note_store(&mut self, addr: u32) {
            if addr.wrapping_sub(self.watch.0) < self.watch.1 {
                self.verified = 0;
            }
        }

        // Only the three instruction-fetch helpers consult this literal.
        // Loads and stores use the exact same guest addresses as the player.
        #[inline(always)]
        pub fn operand(&self, ip: u32) -> u128 {
            self.operands >> ((ip - self.start) * 8)
        }
    }

    include!("../../src/scalar_memory.rs");
}

#[path = "../../src/aot_abi.rs"]
mod abi;

#[no_mangle]
pub extern "C" fn wemu_aot_meta(index: u32) -> u32 {
    match index {
        0 => abi::MAGIC,
        1 => abi::VERSION,
        2..=9 => cpu::SHA256[(index - 2) as usize],
        10 => cpu::ENTRIES.len() as u32,
        _ => cpu::ENTRIES
            .get((index - 11) as usize)
            .copied()
            .unwrap_or(0),
    }
}

mod cpu {
    include!("../../src/cpu.rs");

    struct Local {
        cpu: Cpu,
        mem: Memory,
    }

    // Each invocation receives constants from the offline compiler. Prefix
    // decoding and all opcode effects use Cpu's normal implementation.
    #[inline(always)]
    fn specialize(
        cpu: &mut Cpu,
        mem: &mut Memory,
        ip: u32,
        prefix_len: u32,
        bytes: u128,
        remaining: u32,
    ) -> core::result::Result<(), u32> {
        let mut prefixes = Prefixes::default();
        for offset in 0..prefix_len {
            decode_byte!(prefixes, (bytes >> (offset * 8)) as u8, _opcode => return Err(crate::abi::ERROR));
        }
        let opcode = (bytes >> (prefix_len * 8)) as u8;
        let start = ip + prefix_len + 1;
        mem.start = start;
        mem.operands = bytes >> ((prefix_len + 1) * 8);
        cpu.eip = start;
        match cpu.exec_opcode(mem, prefixes, opcode, ip) {
            Ok(StepOutcome::Continue | StepOutcome::JumpedToHle) => Ok(()),
            // Preserve earlier effects and retry the faulting instruction
            // in the interpreter, which owns diagnostics.
            Err(Error::DivideFault) => Err(remaining),
            _ => Err(crate::abi::ERROR),
        }
    }

    // A local CPU lets LLVM keep registers and flags in SSA form across
    // nearby branches. Only the portable ABI frame crosses a region boundary.
    #[inline(always)]
    fn region(
        state: &mut crate::abi::Frame,
        fuel: u32,
        watch: (u32, u32),
        execute: impl FnOnce(&mut Local, u32) -> u32,
    ) -> u32 {
        // This entry supports integer-only blocks. The empty x87 vector
        // owns no allocation and the freestanding image has no allocator.
        let mut local = core::mem::ManuallyDrop::new(Local {
            cpu: Cpu::new(),
            mem: Memory {
                start: 0,
                operands: 0,
                verified: 0,
                watch,
            },
        });
        local.cpu.regs = state.regs;
        local.cpu.eip = state.eip;
        local.cpu.flags = Flags::from_word(state.eflags);
        local.cpu.seg_base = state.segment_bases;
        let left = execute(&mut local, fuel);
        state.regs = local.cpu.regs;
        state.eip = local.cpu.eip;
        state.eflags = local.cpu.eflags();
        left
    }

    // No region can run past the caller's next scheduler deadline.
    #[no_mangle]
    pub extern "C" fn wemu_aot_run(state: &mut crate::abi::Frame, fuel: u32) -> u32 {
        #[cfg(wemu_aot_samples)]
        crate::capture::begin(state, fuel);
        let left = execute(state, fuel);
        #[cfg(wemu_aot_samples)]
        crate::capture::end(state, left);
        left
    }

    include!(env!("WEMU_AOT_BLOCKS"));
}
