// SPDX-License-Identifier: Apache-2.0
//! Optional native profiling. Count actual guest edges instead of writing
//! a register dump per instruction. No recorder exists in ordinary builds.
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::path::Path;

#[derive(Default)]
pub(crate) struct Profile {
    enabled: bool,
    digest: [u8; 32],
    edges: HashMap<(u32, u32), u64>,
    callbacks: HashMap<u32, u64>,
}

impl Profile {
    pub fn enable(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn identify(&mut self, image: &[u8]) {
        if !self.enabled {
            return;
        }
        self.digest = Sha256::digest(image).into();
        self.edges.clear();
        self.callbacks.clear();
    }

    pub fn step(&mut self, from: u32, to: u32) {
        if self.enabled {
            *self.edges.entry((from, to)).or_default() += 1;
        }
    }

    pub fn callback(&mut self, to: u32) {
        if self.enabled {
            *self.callbacks.entry(to).or_default() += 1;
        }
    }

    pub fn write(&self, path: &Path, fallback: bool) -> std::io::Result<()> {
        let mut out = BufWriter::new(std::fs::File::create_new(path)?);
        // The compiler must never treat a partial fallback trace as a
        // representative profile. Only interpreter steps reach this recorder.
        let kind = if fallback {
            "WEMU-FALLBACK"
        } else {
            "WEMU-PROFILE"
        };
        write!(out, "{kind} 1 ")?;
        for byte in self.digest {
            write!(out, "{byte:02x}")?;
        }
        writeln!(out)?;
        let mut callbacks: Vec<_> = self.callbacks.iter().collect();
        callbacks.sort_unstable();
        for (to, count) in callbacks {
            writeln!(out, "callback {to:08x} {count}")?;
        }
        let mut edges: Vec<_> = self.edges.iter().collect();
        edges.sort_unstable();
        for ((from, to), count) in edges {
            writeln!(out, "{from:08x} {to:08x} {count}")?;
        }
        out.flush()
    }
}
