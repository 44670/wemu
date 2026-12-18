// SPDX-License-Identifier: Apache-2.0
//! Load a trusted ARM sidecar from the same directory as the main PE.
//! The SHA-256 fields detect corruption and stale builds, not authorship.
use super::{fs, io::Read, memory::POOL_END, path::Path};
use crate::{
    aot::{Native, Run},
    aot_abi as abi,
};
use core::arch::asm;
use sha2::{Digest, Sha256};

const HEADER: usize = 96;
const MAX_CODE: usize = 256 * 1024;
const MAX_FILE: usize = HEADER + 4096 * 4 + MAX_CODE;

pub fn load(path: &Path, exe: &[u8]) -> Result<Native, &'static str> {
    let path = path.with_extension("wemu.aot");
    let mut file = fs::OpenOptions::new()
        .read(true)
        .open(&path)
        .map_err(|_| "no readable sidecar")?;
    let length = file.metadata().map_err(|_| "metadata")?.len() as usize;
    if !(HEADER..=MAX_FILE).contains(&length) {
        return Err("file size");
    }
    let mut data = vec![];
    file.read_to_end(&mut data).map_err(|_| "short read")?;
    if data.len() != length {
        return Err("file changed");
    }
    let word = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let len = word(16) as usize;
    let count = word(20);
    if word(0) != abi::MAGIC
        || word(4) != abi::VERSION
        || &data[8..12] != b"ARM6"
        || word(12) as usize != POOL_END
        || !(4..=MAX_CODE).contains(&len)
        || len & 3 != 0
        || !(1..=4096).contains(&count)
        || word(24) != 0
        || word(28) != 0
        || HEADER + count as usize * 4 + len != length
    {
        return Err("invalid ARM header");
    }
    if Sha256::digest(exe)[..] != data[32..64] {
        return Err("executable hash mismatch");
    }
    let mut sha = Sha256::new();
    sha.update(&data[..64]);
    sha.update(&data[HEADER..]);
    if sha.finalize()[..] != data[64..96] {
        return Err("payload hash mismatch");
    }
    // The guest frame allocator stops just below this fixed executable
    // FCRAM region. No CPU can enter the code until publication completes.
    let code = &data[length - len..];
    unsafe {
        let start = POOL_END as *mut u8;
        core::ptr::copy_nonoverlapping(code.as_ptr(), start, len);
        if !three_dos::clean_data_cache(core::slice::from_raw_parts(start, len)) {
            return Err("code cache clean");
        }
        asm!(
            "mcr p15, 0, {zero}, c7, c10, 4",
            "mcr p15, 0, {zero}, c7, c5, 0",
            "mcr p15, 0, {zero}, c7, c5, 6",
            "mcr p15, 0, {zero}, c7, c10, 4",
            "mcr p15, 0, {zero}, c7, c5, 4",
            zero = in(reg) 0u32, options(nostack, preserves_flags)
        );
    }
    let run = unsafe { core::mem::transmute::<usize, Run>(POOL_END) };
    let native = Native::from_entries(run, count, |i| word(HEADER + i as usize * 4))?;
    eprintln!("AOT loaded {} ({count} blocks, {len} bytes)", path.as_str());
    Ok(native)
}
