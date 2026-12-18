// SPDX-License-Identifier: Apache-2.0
//! Grow the native Rust heap up from the linked image and assign real
//! FCRAM pages to the guest from the opposite end. Reserve 256 KiB for optional ARM
//! code and over 2.7 MiB below the display pages for the foreground stack.
use crate::{Error, Result};
use core::{
    alloc::{GlobalAlloc, Layout},
    ptr,
};
use dlmalloc::{Allocator, Dlmalloc};
use three_dos::{
    mmu::{PageTable, PAGE_SIZE},
    require_core0,
};

pub(super) const POOL_END: usize = 0x27c0_0000;
const PAGE_COUNT: usize = (POOL_END - 0x2010_0000) / PAGE_SIZE;
extern "C" {
    static __d3_static_end: u8;
}
static mut HEAP_END: usize = 0;
static mut LOWEST_FRAME: usize = POOL_END;
static mut FREE: [u16; PAGE_COUNT] = [0; PAGE_COUNT];
static mut NFREE: usize = 0;
static mut TABLES: [PageTable; 257] = [const { PageTable::EMPTY }; 257];

fn heap_end() -> usize {
    let start = (&raw const __d3_static_end)
        .addr()
        .next_multiple_of(PAGE_SIZE);
    unsafe { HEAP_END.max(start) }
}

struct Fcram;
// dlmalloc manages reuse within the native arena. The platform never
// returns a native segment to the guest or assumes it was zero-filled.
unsafe impl Allocator for Fcram {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        let start = heap_end();
        let Some(end) = start.checked_add(size) else {
            return (ptr::null_mut(), 0, 0);
        };
        unsafe {
            if end > LOWEST_FRAME {
                return (ptr::null_mut(), 0, 0);
            }
            HEAP_END = end;
        }
        (start as *mut u8, size, 0)
    }
    fn remap(&self, _: *mut u8, _: usize, _: usize, _: bool) -> *mut u8 {
        ptr::null_mut()
    }
    fn free_part(&self, _: *mut u8, _: usize, _: usize) -> bool {
        false
    }
    fn free(&self, _: *mut u8, _: usize) -> bool {
        false
    }
    fn can_release_part(&self, _: u32) -> bool {
        false
    }
    fn allocates_zeros(&self) -> bool {
        false
    }
    fn page_size(&self) -> usize {
        PAGE_SIZE
    }
}

struct Heap;
static mut ARENA: Dlmalloc<Fcram> = Dlmalloc::new_with_allocator(Fcram);
// The SDK parks other cores and debug interrupts never allocate.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        require_core0();
        (*(&raw mut ARENA)).malloc(layout.size(), layout.align())
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        require_core0();
        (*(&raw mut ARENA)).free(ptr, layout.size(), layout.align())
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, n: usize) -> *mut u8 {
        require_core0();
        (*(&raw mut ARENA)).realloc(ptr, layout.size(), layout.align(), n)
    }
}

#[global_allocator]
static ALLOCATOR: Heap = Heap;

fn table(addr: u32) -> Result<*mut PageTable> {
    let i = match addr >> 20 {
        s @ 0..=0xff => s as usize,
        0x7ff => 256, // Win32 TEB and PEB
        _ => {
            return Err(Error::Memory(format!(
                "guest page outside the application map: {addr:08x}"
            )))
        }
    };
    Ok(unsafe { (&raw mut TABLES).cast::<PageTable>().add(i) })
}

pub(crate) fn map_identity_page(addr: u32) -> Result<()> {
    require_core0();
    let l2 = table(addr)?;
    unsafe {
        let pa = if NFREE != 0 {
            POOL_END - FREE[NFREE - 1] as usize * PAGE_SIZE
        } else {
            let pa = LOWEST_FRAME - PAGE_SIZE;
            if pa < heap_end() {
                return Err(Error::Memory(format!("FCRAM exhausted at {addr:08x}")));
            }
            pa
        };
        if !(*l2).map(addr as usize, pa) {
            return Err(Error::Memory(format!("cannot map {addr:08x} to {pa:08x}")));
        }
        if NFREE != 0 {
            NFREE -= 1;
        } else {
            LOWEST_FRAME = pa;
        }
        ptr::write_bytes(addr as *mut u8, 0, PAGE_SIZE);
    }
    Ok(())
}

pub(crate) fn unmap_identity_page(addr: u32) -> Result<()> {
    require_core0();
    let l2 = table(addr)?;
    unsafe {
        let pa = (*l2)
            .unmap(addr as usize)
            .ok_or_else(|| Error::Memory(format!("cannot unmap {addr:08x}")))?;
        FREE[NFREE] = ((POOL_END - pa) / PAGE_SIZE) as u16;
        NFREE += 1;
    }
    Ok(())
}

pub fn usage() -> (usize, usize) {
    unsafe {
        (
            heap_end() - (&raw const __d3_static_end).addr(),
            POOL_END - LOWEST_FRAME - NFREE * PAGE_SIZE,
        )
    }
}
