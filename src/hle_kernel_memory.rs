// LPVOID VirtualAlloc(LPVOID addr, SIZE_T size, DWORD type, DWORD protect)
// Commit tracked virtual memory; new pages are zeroed and existing bytes survive.
fn hle_virtual_alloc(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let requested = arg(emu, 0);
    let size = arg(emu, 1).max(1);
    let protect = arg(emu, 3);
    let perm = win_protect_to_perm(protect);
    let addr = match emu
        .hle
        .virtual_alloc(&mut emu.memory, requested, size, protect, perm)
    {
        Ok(addr) => addr,
        Err(err) => {
            trace_alloc!(
                "VirtualAlloc req={requested:08x} size={size:x} type={:08x} protect={protect:08x} -> failed {err}",
                arg(emu, 2)
            );
            emu.hle.last_error = 487;
            ret(emu, 0);
            return HleResult::Retn(16);
        }
    };
    trace_alloc!(
        "VirtualAlloc req={requested:08x} size={size:x} type={:08x} protect={protect:08x} -> {addr:08x}",
        arg(emu, 2)
    );
    ret(emu, addr);
    HleResult::Retn(16)
}

// BOOL VirtualFree(LPVOID addr, SIZE_T size, DWORD type)
// Release or decommit a tracked virtual region.
fn hle_virtual_free(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let addr = arg(emu, 0);
    let size = arg(emu, 1);
    let free_type = arg(emu, 2);
    trace_alloc!("VirtualFree addr={addr:08x} size={size:x} type={free_type:08x}");
    let ok = emu
        .hle
        .virtual_free(&mut emu.memory, addr, size, free_type)
        .hle();
    if ok {
        ret(emu, 1);
    } else {
        emu.hle.last_error = 487;
        ret(emu, 0);
    }
    HleResult::Retn(12)
}

// BOOL VirtualProtect(LPVOID addr, SIZE_T size, DWORD protect, DWORD *old)
// Update page mapping metadata and report a readable/writable old protect.
fn hle_virtual_protect(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let addr = arg(emu, 0);
    let size = arg(emu, 1);
    let protect = arg(emu, 2);
    let old_out = arg(emu, 3);
    let perm = win_protect_to_perm(protect);
    let old = if addr != 0 && size != 0 {
        emu.hle
            .virtual_protect(&mut emu.memory, addr, size, protect, perm)
            .unwrap_or(0x04)
    } else {
        0x04
    };
    if old_out != 0 {
        emu.memory.write_u32(old_out, old).hle();
    }
    ret(emu, 1);
    HleResult::Retn(16)
}

// SIZE_T VirtualQuery(LPCVOID addr, MEMORY_BASIC_INFORMATION *mbi, SIZE_T len)
// Describe tracked virtual regions or return a default committed page.
fn hle_virtual_query(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let addr = arg(emu, 0);
    let mbi = arg(emu, 1);
    let len = arg(emu, 2);
    if mbi != 0 && len >= 28 {
        let base = align_down(addr);
        if let Some(region) = emu.hle.virtual_region(addr) {
            let end = region.base.saturating_add(region.size);
            emu.memory.write_u32(mbi, base).hle();
            emu.memory.write_u32(mbi + 4, region.base).hle();
            emu.memory.write_u32(mbi + 8, region.protect).hle();
            emu.memory
                .write_u32(mbi + 12, (end - base).max(0x1000))
                .hle();
            emu.memory.write_u32(mbi + 16, 0x1000).hle();
            emu.memory.write_u32(mbi + 20, region.protect).hle();
        } else {
            emu.memory.write_u32(mbi, base).hle();
            emu.memory.write_u32(mbi + 4, base).hle();
            emu.memory.write_u32(mbi + 8, 0x04).hle();
            emu.memory.write_u32(mbi + 12, 0x1000).hle();
            emu.memory.write_u32(mbi + 16, 0x1000).hle();
            emu.memory.write_u32(mbi + 20, 0x04).hle();
        }
        emu.memory.write_u32(mbi + 24, 0x20000).hle();
        ret(emu, 28);
    } else {
        ret(emu, 0);
    }
    HleResult::Retn(12)
}

// void GlobalMemoryStatus(MEMORYSTATUS *status)
// Fill stable memory totals for legacy capacity probes.
fn hle_global_memory_status(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let out = arg(emu, 0);
    if out != 0 {
        emu.memory.write_u32(out, 32).hle();
        emu.memory.write_u32(out + 4, 25).hle();
        emu.memory.write_u32(out + 8, 256 * 1024 * 1024).hle();
        emu.memory.write_u32(out + 12, 192 * 1024 * 1024).hle();
        emu.memory.write_u32(out + 16, 512 * 1024 * 1024).hle();
        emu.memory.write_u32(out + 20, 384 * 1024 * 1024).hle();
        emu.memory.write_u32(out + 24, 512 * 1024 * 1024).hle();
        emu.memory.write_u32(out + 28, 384 * 1024 * 1024).hle();
    }
    ret(emu, 0);
    HleResult::Retn(4)
}

// HANDLE HeapCreate(DWORD options, SIZE_T initial, SIZE_T maximum)
// Return a stable private-heap handle; allocations share the HLE heap arena.
fn hle_heap_create(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, 0x5000_0001);
    HleResult::Retn(12)
}

// BOOL HeapDestroy(HANDLE heap)
// Accept private-heap destruction without unmapping individual allocations.
fn hle_heap_destroy(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, 1);
    HleResult::Retn(4)
}

// LPVOID HeapAlloc(HANDLE heap, DWORD flags, SIZE_T size)
// Allocate zeroed guest heap memory and return its pointer.
fn hle_heap_alloc(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let size = arg(emu, 2).max(1);
    let ptr = emu
        .hle
        .alloc(&mut emu.memory, size, PagePerm::READ | PagePerm::WRITE)
        .hle();
    emu.memory.memset(ptr, 0, size).hle();
    ret(emu, ptr);
    HleResult::Retn(12)
}

// BOOL HeapFree(HANDLE heap, DWORD flags, LPVOID ptr)
// Release a guest heap allocation when it belongs to the HLE heap.
fn hle_heap_free(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let ptr = arg(emu, 2);
    emu.hle.free_alloc(&mut emu.memory, ptr).hle();
    ret(emu, 1);
    HleResult::Retn(12)
}

// LPVOID HeapReAlloc(HANDLE heap, DWORD flags, LPVOID ptr, SIZE_T size)
// Resize an HLE heap block, preserving the smaller of the old and new sizes.
fn hle_heap_re_alloc(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let flags = arg(emu, 1);
    let old = arg(emu, 2);
    let size = arg(emu, 3).max(1);
    let copy_len = emu.hle.alloc_size(old).unwrap_or(0).min(size);
    let ptr = emu
        .hle
        .alloc(&mut emu.memory, size, PagePerm::READ | PagePerm::WRITE)
        .hle();
    if (flags & 0x0000_0008) != 0 {
        emu.memory.memset(ptr, 0, size).hle();
    }
    if old != 0 {
        if copy_len != 0 {
            let bytes = emu.memory.read_bytes(old, copy_len as usize).hle();
            emu.memory.write_bytes(ptr, &bytes).hle();
        }
        emu.hle.free_alloc(&mut emu.memory, old).hle();
    }
    ret(emu, ptr);
    HleResult::Retn(16)
}

// SIZE_T HeapSize(HANDLE heap, DWORD flags, LPCVOID ptr)
// Return the tracked allocation size for HLE heap blocks.
fn hle_heap_size(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, emu.hle.alloc_size(arg(emu, 2)).unwrap_or(0));
    HleResult::Retn(12)
}

// BOOL HeapValidate(HANDLE heap, DWORD flags, LPCVOID ptr)
// Treat tracked fake heaps as valid for runtime debug probes.
fn hle_heap_validate(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, 1);
    HleResult::Retn(12)
}

// HGLOBAL GlobalFree(HGLOBAL mem)
// Free HLE-allocated memory and return NULL on success.
fn hle_global_free(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let ptr = arg(emu, 0);
    emu.hle.free_alloc(&mut emu.memory, ptr).hle();
    ret(emu, 0);
    HleResult::Retn(4)
}

// HLOCAL LocalAlloc(UINT flags, SIZE_T size)
// Allocate zeroed guest memory for local memory APIs.
fn hle_local_alloc(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let size = arg(emu, 1).max(1);
    let ptr = emu
        .hle
        .alloc(&mut emu.memory, size, PagePerm::READ | PagePerm::WRITE)
        .hle();
    emu.memory.memset(ptr, 0, size).hle();
    ret(emu, ptr);
    HleResult::Retn(8)
}

// HLOCAL LocalFree(HLOCAL mem)
// Release local memory and return NULL on success.
fn hle_local_free(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let ptr = arg(emu, 0);
    emu.hle.free_alloc(&mut emu.memory, ptr).hle();
    ret(emu, 0);
    HleResult::Retn(4)
}

// HLOCAL LocalReAlloc(HLOCAL mem, SIZE_T size, UINT flags)
// Resize a local block, preserving existing bytes and honoring LMEM_ZEROINIT.
fn hle_local_re_alloc(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let old = arg(emu, 0);
    let size = arg(emu, 1).max(1);
    let flags = arg(emu, 2);
    let copy_len = emu.hle.alloc_size(old).unwrap_or(0).min(size);
    let ptr = emu
        .hle
        .alloc(&mut emu.memory, size, PagePerm::READ | PagePerm::WRITE)
        .hle();
    if (flags & 0x0040) != 0 {
        emu.memory.memset(ptr, 0, size).hle();
    }
    if old != 0 {
        if copy_len != 0 {
            let bytes = emu.memory.read_bytes(old, copy_len as usize).hle();
            emu.memory.write_bytes(ptr, &bytes).hle();
        }
        emu.hle.free_alloc(&mut emu.memory, old).hle();
    }
    ret(emu, ptr);
    HleResult::Retn(12)
}

#[cfg(test)]
mod kernel_memory_tests {
    use super::*;

    const STACK: u32 = 0x0001_0000;

    fn prepare() -> Emulator {
        let mut emu = Emulator::new();
        emu.memory
            .map(STACK, PAGE_SIZE, PagePerm::READ | PagePerm::WRITE)
            .unwrap();
        emu.cpu.set_reg(Reg::Esp, STACK);
        emu
    }

    fn call(emu: &mut Emulator, name: &str, args: &[u32]) -> u32 {
        for (index, &value) in args.iter().enumerate() {
            emu.memory
                .write_u32(STACK + 4 + index as u32 * 4, value)
                .unwrap();
        }
        let addr = emu.hle.resolve_import("kernel32.dll", name);
        let entry = emu.hle.entry_at(addr).unwrap();
        assert_eq!(
            (entry.callback)(emu, &entry),
            HleResult::Retn(args.len() as u32 * 4),
            "{name} cleanup"
        );
        emu.cpu.reg(Reg::Eax)
    }

    fn check_realloc(local: bool) {
        let mut emu = prepare();
        let heap = call(&mut emu, "GetProcessHeap", &[]);
        let old = if local {
            call(&mut emu, "LocalAlloc", &[0, 8192])
        } else {
            call(&mut emu, "HeapAlloc", &[heap, 0, 8192])
        };
        let data: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();
        emu.memory.write_bytes(old, &data).unwrap();
        let mut current = old;
        for size in [12288, 6000] {
            let resized = if local {
                call(&mut emu, "LocalReAlloc", &[current, size, 0x02])
            } else {
                call(&mut emu, "HeapReAlloc", &[heap, 0, current, size])
            };
            assert_ne!(resized, 0);
            let kept = data.len().min(size as usize);
            assert_eq!(emu.memory.read_bytes(resized, kept).unwrap(), data[..kept]);
            assert!(emu.hle.alloc_size(current).is_none());
            current = resized;
        }
    }

    #[test]
    fn heap_realloc_preserves_large_blocks_on_growth_and_shrink() {
        check_realloc(false);
    }

    #[test]
    fn local_realloc_preserves_large_blocks_on_growth_and_shrink() {
        check_realloc(true);
    }

    #[test]
    fn realloc_zero_init_preserves_old_data_and_clears_reused_tail() {
        for local in [false, true] {
            for old_size in [4096, 8192] {
                let mut emu = prepare();
                let heap = call(&mut emu, "GetProcessHeap", &[]);
                let old = if local {
                    call(&mut emu, "LocalAlloc", &[0, old_size])
                } else {
                    call(&mut emu, "HeapAlloc", &[heap, 0, old_size])
                };
                emu.memory.memset(old, 0x5a, old_size).unwrap();
                // Poison a freed destination so fresh native mmap zeroes cannot
                // hide a missing zero-init operation in the reallocation API.
                let spare = emu
                    .hle
                    .alloc(&mut emu.memory, 12288, PagePerm::READ | PagePerm::WRITE)
                    .unwrap();
                emu.memory.memset(spare, 0xa5, 12288).unwrap();
                emu.hle.free_alloc(&mut emu.memory, spare).unwrap();
                let resized = if local {
                    call(&mut emu, "LocalReAlloc", &[old, 12288, 0x42])
                } else {
                    call(&mut emu, "HeapReAlloc", &[heap, 0x08, old, 12288])
                };
                let data = emu.memory.read_bytes(resized, 12288).unwrap();
                assert!(data[..old_size as usize].iter().all(|&b| b == 0x5a));
                assert!(data[old_size as usize..].iter().all(|&b| b == 0));
            }
        }
    }

    #[test]
    fn virtual_commit_preserves_existing_pages_and_zeroes_recommitted_pages() {
        for requested in [0, VIRTUAL_HIGH_BASE] {
            let mut emu = prepare();
            let base = call(&mut emu, "VirtualAlloc", &[requested, 0x10000, 0x3000, 4]);
            assert_ne!(base, 0);
            emu.memory.memset(base, 0x5a, 0x10000).unwrap();
            assert_eq!(
                call(&mut emu, "VirtualAlloc", &[base, 0x10000, 0x1000, 4]),
                base
            );
            assert!(emu
                .memory
                .read_bytes(base, 0x10000)
                .unwrap()
                .iter()
                .all(|&b| b == 0x5a));

            assert_eq!(
                call(&mut emu, "VirtualFree", &[base + 0x1000, 0x1000, 0x4000]),
                1
            );
            // One unaligned commit spans both live data and a decommitted page.
            assert_ne!(
                call(&mut emu, "VirtualAlloc", &[base + 0x800, 0x2000, 0x1000, 4]),
                0
            );
            let data = emu.memory.read_bytes(base, 0x10000).unwrap();
            assert!(data[..0x1000].iter().all(|&b| b == 0x5a));
            assert!(data[0x1000..0x2000].iter().all(|&b| b == 0));
            assert!(data[0x2000..].iter().all(|&b| b == 0x5a));
        }
    }

    #[test]
    fn virtual_reallocation_zeroes_the_whole_new_page() {
        let mut emu = prepare();
        let base = call(&mut emu, "VirtualAlloc", &[0, 0x10000, 0x3000, 4]);
        emu.memory.memset(base, 0xa5, 0x10000).unwrap();
        assert_eq!(call(&mut emu, "VirtualFree", &[base, 0, 0x8000]), 1);
        assert_eq!(call(&mut emu, "VirtualAlloc", &[base, 1, 0x3000, 4]), base);
        assert!(emu
            .memory
            .read_bytes(base, PAGE_SIZE as usize)
            .unwrap()
            .iter()
            .all(|&b| b == 0));
    }
}
