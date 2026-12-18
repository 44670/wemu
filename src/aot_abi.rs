// SPDX-License-Identifier: Apache-2.0
// No Rust pointers, references, platform handles or variable-length fields.
// All targets exchange these sixteen little-endian words by value in memory.
pub const MAGIC: u32 = u32::from_le_bytes(*b"WAOT");
pub const VERSION: u32 = 1;
#[cfg(not(debug_assertions))]
pub const ERROR: u32 = u32::MAX;

#[repr(C)]
#[derive(Default)]
pub struct Frame {
    pub regs: [u32; 8],
    pub eip: u32,
    pub eflags: u32,
    pub segment_bases: [u32; 6],
}
const _: () = assert!(core::mem::size_of::<Frame>() == 64);
