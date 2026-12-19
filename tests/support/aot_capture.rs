// SPDX-License-Identifier: Apache-2.0
// Included only by the private native sampler in aot_samples.py.
// Capture the first and last values of each touched guest cache line.
use crate::abi::Frame;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

type Line = [u8; 64];

struct Record {
    file: File,
    random: u32,
    mask: u32,
    active: bool,
    initial: BTreeMap<u32, Line>,
    bytes: Vec<u8>,
}

impl Record {
    fn new() -> Self {
        let file = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(std::env::var_os("WEMU_AOT_SAMPLES").unwrap())
            .expect("sample file must be new");
        let bits = env!("WEMU_AOT_BITS").parse::<u32>().unwrap();
        Self {
            file,
            random: 0x716e0012,
            mask: (1 << bits) - 1,
            active: false,
            initial: BTreeMap::new(),
            bytes: Vec::new(),
        }
    }

    fn frame(&mut self, state: &Frame, fuel: u32) {
        self.bytes.extend_from_slice(&fuel.to_le_bytes());
        // Frame is exactly 16 little-endian words without padding.
        self.bytes.extend_from_slice(unsafe {
            std::slice::from_raw_parts((state as *const Frame).cast(), 64)
        });
    }
}

std::thread_local! {
    static TRACE: RefCell<Record> = RefCell::new(Record::new());
}

pub fn begin(state: &Frame, fuel: u32) {
    TRACE.with_borrow_mut(|r| {
        r.random ^= r.random << 13;
        r.random ^= r.random >> 17;
        r.random ^= r.random << 5;
        r.active = r.random & r.mask == 0;
        if r.active {
            r.frame(state, fuel);
        }
    });
}

// Each aligned line lies entirely inside the guest page of a scalar access.
// A region runs synchronously with no mappings changed during the call.
fn line(address: u32) -> Line {
    unsafe { (address as usize as *const Line).read() }
}

#[inline(always)]
pub fn touch(addr: u32, size: u32) {
    TRACE.with_borrow_mut(|r| {
        if r.active {
            let first = addr & !63;
            let last = addr.wrapping_add(size - 1) & !63;
            r.initial.entry(first).or_insert_with(|| line(first));
            if last != first {
                r.initial.entry(last).or_insert_with(|| line(last));
            }
        }
    });
}

pub fn end(state: &Frame, left: u32) {
    TRACE.with_borrow_mut(|r| {
        if r.active {
            r.frame(state, left);
            r.bytes
                .extend_from_slice(&(r.initial.len() as u32).to_le_bytes());
            for (&address, before) in &r.initial {
                r.bytes.extend_from_slice(&address.to_le_bytes());
                r.bytes.extend_from_slice(before);
                r.bytes.extend_from_slice(&line(address));
            }
            r.file.write_all(&r.bytes).unwrap();
            r.initial.clear();
            r.bytes.clear();
        }
    });
}
