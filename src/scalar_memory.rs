// SPDX-License-Identifier: Apache-2.0
// Shared by the interpreter and the offline specializer. Debug builds
// retain the page checks and write diagnostics on the original Memory.
impl Memory {
    #[inline(always)]
    pub fn read_u8(&self, addr: u32) -> Result<u8> {
        #[cfg(wemu_aot_samples)]
        crate::capture::touch(addr, 1);
        #[cfg(debug_assertions)]
        self.ensure_page_mapped(addr, "read")?;
        Ok(unsafe { core::ptr::read(addr as usize as *const u8) })
    }

    #[inline(always)]
    pub fn write_u8(&mut self, addr: u32, value: u8) -> Result<()> {
        #[cfg(wemu_aot_samples)]
        crate::capture::touch(addr, 1);
        #[cfg(wemu_aot_codegen)]
        self.note_store(addr);
        #[cfg(debug_assertions)]
        {
            self.trace_watched_write(addr, 1, value == 0, "write_u8", &[value]);
            self.ensure_page_mapped(addr, "write")?;
        }
        unsafe {
            core::ptr::write(addr as usize as *mut u8, value);
        }
        Ok(())
    }

    #[inline(always)]
    pub fn read_u16(&self, addr: u32) -> Result<u16> {
        #[cfg(wemu_aot_samples)]
        crate::capture::touch(addr, 2);
        // Scalar memory access intentionally checks only the starting page.
        // The emulator tracks valid/invalid pages, not permission bits or
        // cross-page sub-accesses; the host load then handles the raw bytes.
        #[cfg(debug_assertions)]
        self.ensure_page_mapped(addr, "read")?;
        let value = unsafe { core::ptr::read_unaligned(addr as usize as *const u16) };
        Ok(u16::from_le(value))
    }

    #[inline(always)]
    pub fn write_u16(&mut self, addr: u32, value: u16) -> Result<()> {
        #[cfg(wemu_aot_samples)]
        crate::capture::touch(addr, 2);
        #[cfg(wemu_aot_codegen)]
        self.note_store(addr);
        #[cfg(debug_assertions)]
        {
            let bytes = value.to_le_bytes();
            self.trace_watched_write(addr, bytes.len(), value == 0, "write_u16", &bytes);
            self.ensure_page_mapped(addr, "write")?;
        }
        unsafe {
            core::ptr::write_unaligned(addr as usize as *mut u16, value.to_le());
        }
        Ok(())
    }

    #[inline(always)]
    pub fn read_u32(&self, addr: u32) -> Result<u32> {
        #[cfg(wemu_aot_samples)]
        crate::capture::touch(addr, 4);
        #[cfg(debug_assertions)]
        self.ensure_page_mapped(addr, "read")?;
        let value = unsafe { core::ptr::read_unaligned(addr as usize as *const u32) };
        Ok(u32::from_le(value))
    }

    #[inline(always)]
    pub fn write_u32(&mut self, addr: u32, value: u32) -> Result<()> {
        #[cfg(wemu_aot_samples)]
        crate::capture::touch(addr, 4);
        #[cfg(wemu_aot_codegen)]
        self.note_store(addr);
        #[cfg(debug_assertions)]
        {
            let bytes = value.to_le_bytes();
            self.trace_watched_write(addr, bytes.len(), value == 0, "write_u32", &bytes);
            self.ensure_page_mapped(addr, "write")?;
        }
        unsafe {
            core::ptr::write_unaligned(addr as usize as *mut u32, value.to_le());
        }
        Ok(())
    }
}
