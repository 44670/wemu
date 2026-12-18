// SPDX-License-Identifier: Apache-2.0
//! Shared native execution boundary with a finite instruction budget.
use crate::aot_abi as abi;
#[cfg(target_os = "none")]
use crate::handheld::prelude::*;
#[cfg(not(debug_assertions))]
use crate::{cpu::Cpu, Error, Result};
#[cfg(target_os = "linux")]
use libloading::Library;
#[cfg(target_os = "linux")]
use sha2::{Digest, Sha256};
#[cfg(target_os = "linux")]
use std::path::Path;

#[cfg(target_os = "linux")]
type Metadata = unsafe extern "C" fn(u32) -> u32;
pub(crate) type Run = unsafe extern "C" fn(&mut abi::Frame, u32) -> u32;

#[cfg_attr(debug_assertions, allow(dead_code))]
pub(crate) struct Native {
    #[cfg(target_os = "linux")]
    _library: Library,
    run: Run,
    first: u32,
    starts: Vec<u64>,
    retired: u64,
    calls: u64,
    misses: u64,
}

impl Native {
    #[cfg(target_os = "linux")]
    pub fn open(dir: &Path, exe: &Path, bytes: &[u8]) -> std::result::Result<Self, String> {
        let name = exe.file_name().ok_or("no executable filename")?;
        let dir = dir
            .canonicalize()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join(name).with_extension("wemu.aot");
        let path = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if path.parent() != Some(dir.as_path()) {
            return Err("AOT path leaves the trusted directory".into());
        }
        // This is a native library, with the same trust requirements as wemu
        // itself. The EXE digest below checks compatibility, not authenticity.
        let library = unsafe { Library::new(&path) }.map_err(|e| e.to_string())?;
        let (meta, run) = unsafe {
            (
                *library
                    .get::<Metadata>(b"wemu_aot_meta")
                    .map_err(|e| e.to_string())?,
                *library
                    .get::<Run>(b"wemu_aot_run")
                    .map_err(|e| e.to_string())?,
            )
        };
        let query = |i| unsafe { meta(i) };
        if query(0) != abi::MAGIC || query(1) != abi::VERSION {
            return Err("unsupported AOT ABI".into());
        }
        for (i, expected) in Sha256::digest(bytes).chunks_exact(4).enumerate() {
            if query(2 + i as u32).to_le_bytes() != expected {
                return Err("AOT executable hash mismatch".into());
            }
        }
        let count = query(10);
        let native = Self::from_entries(run, count, |index| query(11 + index), library)?;
        eprintln!("AOT loaded {} ({count} blocks)", path.display());
        Ok(native)
    }

    pub fn from_entries(
        run: Run,
        count: u32,
        entry: impl Fn(u32) -> u32,
        #[cfg(target_os = "linux")] library: Library,
    ) -> core::result::Result<Self, &'static str> {
        if !(1..=4096).contains(&count) {
            return Err("invalid block count");
        }
        let first = entry(0);
        let span = entry(count - 1)
            .checked_sub(first)
            .filter(|n| *n < 1 << 25)
            .ok_or("invalid entry span")?;
        let mut starts = vec![0; (span / 64 + 1) as usize];
        let mut previous = None;
        for index in 0..count {
            let offset = entry(index).wrapping_sub(first);
            if offset > span || previous.is_some_and(|p| offset <= p) {
                return Err("invalid block address");
            }
            previous = Some(offset);
            starts[(offset >> 6) as usize] |= 1u64 << (offset & 63);
        }
        Ok(Self {
            #[cfg(target_os = "linux")]
            _library: library,
            run,
            first,
            starts,
            retired: 0,
            calls: 0,
            misses: 0,
        })
    }

    #[cfg(not(debug_assertions))]
    pub fn contains(&self, eip: u32) -> bool {
        let offset = eip.wrapping_sub(self.first);
        self.starts
            .get((offset >> 6) as usize)
            .is_some_and(|w| w & (1 << (offset & 63)) != 0)
    }

    #[cfg(not(debug_assertions))]
    pub fn execute(&mut self, cpu: &mut Cpu, remaining: u64) -> Result<u64> {
        let mut frame = cpu.aot_frame();
        let fuel = remaining.min(u64::from(abi::ERROR - 1)) as u32;
        let left = unsafe { (self.run)(&mut frame, fuel) };
        if left > fuel {
            return Err(Error::Cpu(format!("invalid AOT exit at {:08x}", frame.eip)));
        }
        self.calls += 1;
        if left == fuel {
            self.misses += 1;
            return Ok(0);
        }
        cpu.finish_aot(&frame);
        let count = u64::from(fuel - left);
        self.retired += count;
        Ok(count)
    }

    pub fn report(&self) {
        eprintln!(
            "AOT retired={} calls={} misses={}",
            self.retired, self.calls, self.misses
        );
    }
}
