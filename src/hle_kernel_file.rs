const DEFAULT_FILETIME: u64 = 133_485_408_000_000_000;
const TICKS_PER_MILLISECOND: u64 = 10_000;
const TICKS_PER_SECOND: u64 = 10_000_000;
const SECONDS_PER_DAY: u64 = 86_400;
const DAYS_1601_TO_1970: i64 = 134_774;

fn read_file_path_a(emu: &Emulator, address: u32) -> VfsResult<String> {
    let mut bytes = Vec::new();
    for offset in 0..32768 {
        let addr = address.checked_add(offset).ok_or(ERROR_NOACCESS)?;
        emu.memory
            .check_range(addr, 1, "read")
            .map_err(|_| ERROR_NOACCESS)?;
        let byte = emu.memory.read_u8(addr).map_err(|_| ERROR_NOACCESS)?;
        if byte == 0 {
            return Ok(crate::text_encoding::ansi_bytes_to_string_lossy(&bytes));
        }
        bytes.push(byte);
    }
    Err(206) // ERROR_FILENAME_EXCED_RANGE
}

fn read_file_path_w(emu: &Emulator, address: u32) -> VfsResult<String> {
    let mut units = Vec::new();
    for offset in 0..32768 {
        let addr = address.checked_add(offset * 2).ok_or(ERROR_NOACCESS)?;
        emu.memory
            .check_range(addr, 2, "read")
            .map_err(|_| ERROR_NOACCESS)?;
        let unit = emu.memory.read_u16(addr).map_err(|_| ERROR_NOACCESS)?;
        if unit == 0 {
            return Ok(String::from_utf16_lossy(&units));
        }
        units.push(unit);
    }
    Err(206)
}

fn return_file_result(emu: &mut Emulator, result: VfsResult<u32>, failure: u32) {
    match result {
        Ok(value) => ret(emu, value),
        Err(error) => {
            emu.hle.last_error = error;
            ret(emu, failure);
        }
    }
}

fn prepare_vfs_action(emu: &mut Emulator, result: VfsResult<VfsAction>) -> Option<u32> {
    match result {
        Ok(VfsAction::Pending(id)) => Some(id),
        Ok(VfsAction::Complete) => {
            ret(emu, 1);
            None
        }
        Err(error) => {
            emu.hle.last_error = error;
            ret(emu, 0);
            None
        }
    }
}

fn wait_vfs_mutation(request_id: u32, fail_value: u32, arg_bytes: u32) -> HleResult {
    HleResult::Wait(HleWaitState::VfsMutation {
        request_id,
        fail_value,
        arg_bytes,
        output: VfsMutationOutput::None,
    })
}

// Complete the ABI boundary after the byte store has acknowledged a request.
// Recheck output pointers because another guest task may have unmapped them.
pub(crate) fn finish_vfs_wait(
    emu: &mut Emulator,
    wait: HleWaitState,
    completion: CompletedVfsRequest,
) -> (u32, u32) {
    let mut status = completion.status;
    let (id, fail_value, arg_bytes, success) = match wait {
        HleWaitState::VfsRead {
            request_id,
            buf,
            read_out,
            ret_transferred,
            ret_item_size,
            fail_value,
            arg_bytes,
        } => {
            let count = completion.transferred;
            if emu
                .memory
                .write_bytes_checked(buf, &completion.data)
                .is_err()
                || (read_out != 0 && emu.memory.write_u32_checked(read_out, count).is_err())
            {
                status = ERROR_NOACCESS;
            }
            let value = if ret_transferred {
                count / ret_item_size.max(1)
            } else {
                1
            };
            // CRT fread may return complete items before an I/O error.
            let partial =
                ret_transferred && fail_value == 0 && count != 0 && status != ERROR_NOACCESS;
            (request_id, fail_value, arg_bytes, (value, partial))
        }
        HleWaitState::VfsWrite {
            request_id,
            written_out,
            minimum_written,
            ret_transferred,
            ret_item_size,
            fail_value,
            arg_bytes,
        } => {
            let count = completion.transferred;
            if status == 0 && count < minimum_written {
                status = 29; // ERROR_WRITE_FAULT: this API requires the complete string.
            }
            if written_out != 0 && emu.memory.write_u32_checked(written_out, count).is_err() {
                status = ERROR_NOACCESS;
            }
            let value = if ret_transferred {
                count / ret_item_size.max(1)
            } else {
                1
            };
            let partial =
                ret_transferred && fail_value == 0 && count != 0 && status != ERROR_NOACCESS;
            (request_id, fail_value, arg_bytes, (value, partial))
        }
        HleWaitState::VfsMutation {
            request_id,
            fail_value,
            arg_bytes,
            output,
        } => {
            if let Err(error) = finish_vfs_mutation_output(emu, output, completion.value, status) {
                status = error;
            }
            if status == 0 {
                if let Some(error) = completion.success_error {
                    emu.hle.last_error = error;
                }
            }
            let value = if output == VfsMutationOutput::LegacyZeroWrite {
                0
            } else {
                completion.value
            };
            (request_id, fail_value, arg_bytes, (value, false))
        }
        _ => panic!("VFS completion without a VFS wait"),
    };
    assert_eq!(id, completion.id, "VFS wait/completion request mismatch");
    if status != 0 {
        emu.hle.last_error = status;
    }
    if let Some(idle) = completion.idle {
        emu.notify_kernel_object(&idle).hle();
    }
    (
        if status == 0 || success.1 {
            success.0
        } else {
            fail_value
        },
        arg_bytes,
    )
}

// Synchronous operations sharing one file object serialize its seek position.
// The guest API frame stays intact until the preceding async operation commits.
fn wait_for_file_idle(emu: &mut Emulator, handle: u32) -> Option<HleResult> {
    let idle = match emu.hle.handle_mut(handle) {
        Some(Handle::File(file)) => file.idle.clone(),
        _ => return None,
    };
    if matches!(idle.borrow().kind, ObjectKind::Event { signaled: false, .. }) {
        Some(HleResult::Wait(emu.register_kernel_retry(idle)))
    } else { None }
}

fn finish_vfs_mutation_output(
    emu: &mut Emulator,
    output: VfsMutationOutput,
    handle: u32,
    error: u32,
) -> VfsResult<()> {
    match output {
        VfsMutationOutput::None | VfsMutationOutput::LegacyZeroWrite => Ok(()),
        VfsMutationOutput::LegacyOpen { info } => {
            if info == 0 {
                return Ok(());
            }
            emu.memory
                .write_bytes_checked(info + 2, &(error as u16).to_le_bytes())
                .map_err(|_| ERROR_NOACCESS)
        }
        VfsMutationOutput::MmioOpen { info } => {
            if info == 0 {
                return Ok(());
            }
            if error != 0 {
                return emu
                    .memory
                    .write_u32_checked(info + 8, 259)
                    .map_err(|_| ERROR_NOACCESS);
            }
            emu.memory
                .check_range(info, 72, "write")
                .map_err(|_| ERROR_NOACCESS)?;
            mmio_write_open_info(emu, info, handle, 0);
            Ok(())
        }
    }
}

fn finish_file_open(
    emu: &mut Emulator,
    opened: FileOpen,
    failure: u32,
    arg_bytes: u32,
    output: VfsMutationOutput,
) -> HleResult {
    let (value, status) = match opened {
        FileOpen::Pending(request_id) => {
            return HleResult::Wait(HleWaitState::VfsMutation {
                request_id,
                fail_value: failure,
                arg_bytes,
                output,
            })
        }
        FileOpen::Opened(handle) => (handle, 0),
        FileOpen::Failed(error) => (failure, error),
    };
    let result = finish_vfs_mutation_output(emu, output, value, status).and_then(|()| {
        if status == 0 {
            Ok(value)
        } else {
            Err(status)
        }
    });
    return_file_result(emu, result, failure);
    HleResult::Retn(arg_bytes)
}

fn write_path_buffer(
    emu: &mut Emulator,
    bytes: &[u8],
    unit_size: usize,
    capacity: u32,
    out: u32,
    file_part: u32,
    name_offset: Option<usize>,
) -> VfsResult<u32> {
    let required = bytes.len() / unit_size;
    if (capacity as usize) < required {
        return Ok(required as u32);
    }
    emu.memory
        .check_range(out, bytes.len(), "write")
        .map_err(|_| ERROR_NOACCESS)?;
    if file_part != 0 {
        emu.memory
            .check_range(file_part, 4, "write")
            .map_err(|_| ERROR_NOACCESS)?;
    }
    emu.memory
        .write_bytes_checked(out, bytes)
        .map_err(|_| ERROR_NOACCESS)?;
    if file_part != 0 {
        let pointer = name_offset.map_or(0, |offset| out + offset as u32);
        emu.memory
            .write_u32_checked(file_part, pointer)
            .map_err(|_| ERROR_NOACCESS)?;
    }
    Ok(required.saturating_sub(1) as u32)
}

fn write_path_a(
    emu: &mut Emulator,
    text: &str,
    capacity: u32,
    out: u32,
    file_part: u32,
) -> VfsResult<u32> {
    let mut bytes = crate::text_encoding::string_to_ansi_bytes_lossy(text);
    let offset = bytes
        .iter()
        .rposition(|byte| *byte == b'\\')
        .map(|i| i + 1)
        .filter(|i| *i < bytes.len());
    bytes.push(0);
    write_path_buffer(emu, &bytes, 1, capacity, out, file_part, offset)
}

fn write_path_w(
    emu: &mut Emulator,
    text: &str,
    capacity: u32,
    out: u32,
    file_part: u32,
) -> VfsResult<u32> {
    let units: Vec<_> = text.encode_utf16().collect();
    let offset = units
        .iter()
        .rposition(|unit| *unit == b'\\' as u16)
        .map(|i| i + 1)
        .filter(|i| *i < units.len())
        .map(|i| i * 2);
    let bytes: Vec<_> = units
        .into_iter()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    write_path_buffer(emu, &bytes, 2, capacity, out, file_part, offset)
}

fn full_path_text(hle: &Hle, raw: &str) -> VfsResult<String> {
    hle.vfs.validate_path(raw)?;
    let mut full = hle.full_guest_path(raw);
    if raw.ends_with(['\\', '/']) && !full.ends_with('\\') {
        full.push('\\');
    }
    Ok(full)
}

// BOOL AreFileApisANSI(void)
// Report ANSI file APIs; OEM mode is not distinguished by the HLE path layer.
fn hle_are_file_apis_ansi(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, 1);
    HleResult::Retn(0)
}

// void SetFileApisToANSI(void)
// Keep file APIs in the default ANSI-compatible mode.
fn hle_set_file_apis_to_ansi(_: &mut Emulator, _: &HleEntry) -> HleResult {
    HleResult::Retn(0)
}

// void SetFileApisToOEM(void)
// Accept OEM mode requests without changing path decoding yet.
fn hle_set_file_apis_to_oem(_: &mut Emulator, _: &HleEntry) -> HleResult {
    HleResult::Retn(0)
}

// HANDLE CreateFileA(LPCSTR name, DWORD access, DWORD share, void *sec, DWORD create, DWORD flags, HANDLE template)
// Translate the guest path and open a host file handle.
fn hle_create_file_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = arg(emu, 0);
    let raw_name = read_file_path_a(emu, name);
    let access = arg(emu, 1);
    let creation = arg(emu, 4);
    create_file_impl(emu, "CreateFileA", raw_name, access, creation)
}

fn create_file_impl(
    emu: &mut Emulator,
    api_name: &str,
    raw_name: VfsResult<String>,
    access: u32,
    creation: u32,
) -> HleResult {
    let raw_name = match raw_name {
        Ok(raw) => raw,
        Err(error) => {
            return_file_result(emu, Err(error), INVALID_HANDLE_VALUE);
            return HleResult::Retn(28);
        }
    };
    match emu
        .hle
        .open_file_handle_with_flags(&raw_name, access, creation, arg(emu, 5))
    {
        FileOpen::Opened(h) => {
            trace_fs!(
                "{api_name} name={raw_name:?} access={access:08x} create={creation} -> handle={h:08x}"
            );
            if emu.should_trace() {
                eprintln!("{api_name} {raw_name:?} -> {h:08x}");
            }
            ret(emu, h);
        }
        FileOpen::Failed(last_error) => {
            emu.hle.last_error = last_error;
            trace_fs!(
                "{api_name} name={raw_name:?} access={access:08x} create={creation} -> failed last_error={last_error}"
            );
            ret(emu, INVALID_HANDLE_VALUE);
        }
        FileOpen::Pending(id) => return wait_vfs_mutation(id, INVALID_HANDLE_VALUE, 28),
    }
    HleResult::Retn(28)
}

// BOOL ReadFile(HANDLE h, void *buf, DWORD len, DWORD *read, void *overlapped)
// Validate outputs before reading and resume async reads with actual byte counts.
fn hle_read_file(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let h = arg(emu, 0);
    let buf = arg(emu, 1);
    let len = arg(emu, 2) as usize;
    let read_out = arg(emu, 3);
    let prepared = (|| -> VfsResult<Vec<u8>> {
        if read_out != 0 {
            emu.memory
                .write_u32_checked(read_out, 0)
                .map_err(|_| ERROR_NOACCESS)?;
        }
        if arg(emu, 4) != 0 {
            return Err(50);
        }
        emu.memory
            .check_range(buf, len, "write")
            .map_err(|_| ERROR_NOACCESS)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| 8u32)?;
        bytes.resize(len, 0);
        Ok(bytes)
    })();
    let mut bytes = match prepared {
        Ok(bytes) => bytes,
        Err(error) => {
            return_file_result(emu, Err(error), 0);
            return HleResult::Retn(20);
        }
    };
    let read = match emu.hle.handle_mut(h) {
        Some(Handle::File(file)) => match file.read(&mut bytes) {
            FileReadResult::Ready(result) => {
                result.map_err(|error| vfs_io_error(&error, Path::new(&file.key)))
            }
            FileReadResult::Pending { key, offset, len } => {
                if len == 0 {
                    ret(emu, 1);
                    return HleResult::Retn(20);
                }
                let request_id = emu.hle.begin_vfs_read(h, &key, offset, len);
                return HleResult::Wait(HleWaitState::VfsRead {
                    request_id,
                    buf,
                    read_out,
                    ret_transferred: false,
                    ret_item_size: 1,
                    fail_value: 0,
                    arg_bytes: 20,
                });
            }
        },
        _ => Err(6),
    };
    let result = read.and_then(|count| {
        emu.memory
            .write_bytes_checked(buf, &bytes[..count])
            .map_err(|_| ERROR_NOACCESS)?;
        if read_out != 0 {
            emu.memory
                .write_u32_checked(read_out, count as u32)
                .map_err(|_| ERROR_NOACCESS)?;
        }
        Ok(1)
    });
    return_file_result(emu, result, 0);
    HleResult::Retn(20)
}

// BOOL WriteFile(HANDLE h, const void *buf, DWORD len, DWORD *written, void *overlapped)
// Validate inputs and counts before writing; reject invalid or read-only handles.
fn hle_write_file(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let h = arg(emu, 0);
    let buf = arg(emu, 1);
    let len = arg(emu, 2) as usize;
    let written_out = arg(emu, 3);
    let prepared = (|| -> VfsResult<Vec<u8>> {
        if written_out != 0 {
            emu.memory
                .write_u32_checked(written_out, 0)
                .map_err(|_| ERROR_NOACCESS)?;
        }
        if arg(emu, 4) != 0 {
            return Err(50);
        }
        emu.memory
            .read_bytes_checked(buf, len)
            .map_err(|_| ERROR_NOACCESS)
    })();
    let data = match prepared {
        Ok(data) => data,
        Err(error) => {
            return_file_result(emu, Err(error), 0);
            return HleResult::Retn(20);
        }
    };
    let written = match emu.hle.handle_mut(h) {
        Some(Handle::File(file)) => match file.write(data) {
            FileWriteResult::Ready(result) => {
                result.map_err(|error| vfs_io_error(&error, Path::new(&file.key)))
            }
            FileWriteResult::Pending { key, offset, data } => {
                let request_id = emu.hle.begin_vfs_write(h, &key, offset, data);
                return HleResult::Wait(HleWaitState::VfsWrite {
                    request_id,
                    written_out,
                    minimum_written: 0,
                    ret_transferred: false,
                    ret_item_size: 1,
                    fail_value: 0,
                    arg_bytes: 20,
                });
            }
        },
        // GetStdHandle currently returns this shared console handle.
        _ if h == 1 => {
            emu.hle
                .crt_output
                .push_str(&crate::text_encoding::ansi_bytes_to_string_lossy(&data));
            Ok(data.len())
        }
        _ => Err(6),
    };
    let result = written.and_then(|count| {
        if count != 0 {
            emu.hle.note_file_write(h);
        }
        if written_out != 0 {
            emu.memory
                .write_u32_checked(written_out, count as u32)
                .map_err(|_| ERROR_NOACCESS)?;
        }
        Ok(1)
    });
    return_file_result(emu, result, 0);
    HleResult::Retn(20)
}

// BOOL WriteConsoleW(HANDLE out, const WCHAR *buf, DWORD chars, DWORD *written, void *reserved)
// Append UTF-16 console text to the captured CRT output buffer.
fn hle_write_console_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let buf = arg(emu, 1);
    let chars = arg(emu, 2);
    let written_out = arg(emu, 3);
    let text = read_wide_counted(emu, buf, chars);
    emu.hle.crt_output.push_str(&text);
    if written_out != 0 {
        emu.memory.write_u32(written_out, chars).hle();
    }
    ret(emu, 1);
    HleResult::Retn(20)
}

// BOOL ReadConsoleW(HANDLE in, WCHAR *buf, DWORD chars, DWORD *read, void *reserved)
// Report end-of-input for console reads without blocking the emulator.
fn hle_read_console_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let read_out = arg(emu, 3);
    if read_out != 0 {
        emu.memory.write_u32(read_out, 0).hle();
    }
    ret(emu, 1);
    HleResult::Retn(20)
}

// BOOL CloseHandle(HANDLE h)
// Release one handle reference without stopping the underlying guest thread.
fn hle_close_handle(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let handle = arg(emu, 0);
    let result = if emu.hle.close_handle(handle) {
        Ok(1)
    } else {
        Err(6)
    };
    return_file_result(emu, result, 0);
    HleResult::Retn(4)
}

// DWORD GetFileSize(HANDLE h, DWORD *high)
// Return the host file length without changing the file position.
fn hle_get_file_size(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let handle = arg(emu, 0);
    let high = arg(emu, 1);
    let result = (|| -> VfsResult<u32> {
        if high != 0 {
            emu.memory
                .check_range(high, 4, "write")
                .map_err(|_| ERROR_NOACCESS)?;
        }
        let size = match emu.hle.handle_mut(handle) {
            Some(Handle::File(file)) => file.size(),
            _ => return Err(6),
        };
        if high != 0 {
            emu.memory
                .write_u32_checked(high, (size >> 32) as u32)
                .map_err(|_| ERROR_NOACCESS)?;
        }
        if size as u32 == u32::MAX {
            emu.hle.last_error = 0;
        }
        Ok(size as u32)
    })();
    return_file_result(emu, result, INVALID_HANDLE_VALUE);
    HleResult::Retn(8)
}

// DWORD GetFileType(HANDLE h)
// Report disk files for known file handles and unknown for others.
fn hle_get_file_type(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let h = arg(emu, 0);
    let value = match emu.hle.handle_mut(h) {
        Some(Handle::File(_)) => 1, // FILE_TYPE_DISK
        _ => 0,
    };
    ret(emu, value);
    HleResult::Retn(4)
}

fn seek_file_position(hle: &mut Hle, handle: u32, distance: i64, method: u32) -> VfsResult<u64> {
    let Some(Handle::File(file)) = hle.handle_mut(handle) else {
        return Err(6);
    };
    file_seek_target(file.current_pos(), file.size(), distance, method)?;
    file.seek(distance, method)
        .map_err(|error| vfs_io_error(&error, Path::new(&file.key)))
}

// DWORD SetFilePointer(HANDLE h, LONG dist, LONG *high, DWORD method)
// Seek with checked input/output and preserve position on invalid distances.
fn hle_set_file_pointer(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let high_ptr = arg(emu, 2);
    let result = (|| -> VfsResult<u32> {
        let high = if high_ptr != 0 {
            emu.memory
                .check_range(high_ptr, 4, "write")
                .map_err(|_| ERROR_NOACCESS)?;
            Some(
                emu.memory
                    .checked_read_u32(high_ptr)
                    .map_err(|_| ERROR_NOACCESS)?,
            )
        } else {
            None
        };
        let distance = set_file_pointer_distance(arg(emu, 1), high);
        let handle = arg(emu, 0);
        let method = arg(emu, 3);
        let pos = seek_file_position(&mut emu.hle, handle, distance, method)?;
        if high_ptr != 0 {
            emu.memory
                .write_u32_checked(high_ptr, (pos >> 32) as u32)
                .map_err(|_| ERROR_NOACCESS)?;
        }
        if pos as u32 == u32::MAX {
            emu.hle.last_error = 0;
        }
        Ok(pos as u32)
    })();
    return_file_result(emu, result, INVALID_HANDLE_VALUE);
    HleResult::Retn(16)
}

fn set_file_pointer_distance(low: u32, high: Option<u32>) -> i64 {
    match high {
        Some(high) => ((high as i32 as i64) << 32) | low as i64,
        None => low as i32 as i64,
    }
}

// BOOL SetFilePointerEx(HANDLE h, LARGE_INTEGER dist, LARGE_INTEGER *new_pos, DWORD method)
// Decode the by-value 64-bit distance and clean all five i386 argument words.
fn hle_set_file_pointer_ex(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let handle = arg(emu, 0);
    let distance = set_file_pointer_distance(arg(emu, 1), Some(arg(emu, 2)));
    let out = arg(emu, 3);
    let method = arg(emu, 4);
    let result = (|| -> VfsResult<u32> {
        if out != 0 {
            emu.memory
                .check_range(out, 8, "write")
                .map_err(|_| ERROR_NOACCESS)?;
        }
        let pos = seek_file_position(&mut emu.hle, handle, distance, method)?;
        if out != 0 {
            emu.memory
                .write_bytes_checked(out, &pos.to_le_bytes())
                .map_err(|_| ERROR_NOACCESS)?;
        }
        Ok(1)
    })();
    return_file_result(emu, result, 0);
    HleResult::Retn(20)
}

// BOOL SetEndOfFile(HANDLE h)
// Truncate or extend the current file at its current seek position.
fn hle_set_end_of_file(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let h = arg(emu, 0);
    let result = emu.hle.set_file_end(h);
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 4);
    }
    HleResult::Retn(4)
}

// BOOL FlushFileBuffers(HANDLE h)
// Flush host file buffers for real file handles.
fn hle_flush_file_buffers(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let h = arg(emu, 0);
    if let Some(Handle::File(file)) = emu.hle.handle_mut(h) {
        if let FileBackend::Host(host) = &mut file.backend {
            host.flush().map_err(Error::Io).hle();
        }
    }
    ret(emu, 1);
    HleResult::Retn(4)
}

// BOOL GetOverlappedResult(HANDLE h, OVERLAPPED *ov, DWORD *transferred, BOOL wait)
// Complete synchronous fake file I/O immediately with zero pending bytes.
fn hle_get_overlapped_result(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let transferred = arg(emu, 2);
    if transferred != 0 {
        emu.memory.write_u32(transferred, 0).hle();
    }
    ret(emu, 1);
    HleResult::Retn(16)
}

// BOOL DeviceIoControl(HANDLE h, DWORD code, void *in, DWORD in_len, void *out, DWORD out_len, DWORD *ret, OVERLAPPED *ov)
// Reject device-specific controls while reporting no output bytes.
fn hle_device_io_control(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let returned = arg(emu, 6);
    if returned != 0 {
        emu.memory.write_u32(returned, 0).hle();
    }
    emu.hle.last_error = 1;
    ret(emu, 0);
    HleResult::Retn(32)
}

// HFILE _lopen(LPCSTR path, int mode)
// Open an existing guest file with legacy read/write access flags.
fn hle_lopen(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let access = match arg(emu, 1) & 3 {
        1 => 0x4000_0000,
        2 => 0xc000_0000,
        _ => 0x8000_0000,
    };
    let opened = match read_file_path_a(emu, arg(emu, 0)) {
        Ok(raw) => emu.hle.open_file_handle(&raw, access, 3),
        Err(error) => FileOpen::Failed(error),
    };
    finish_file_open(
        emu,
        opened,
        INVALID_HANDLE_VALUE,
        8,
        VfsMutationOutput::None,
    )
}

// HFILE _lcreat(LPCSTR path, int attrs)
// Create or truncate a guest file, waiting for async storage confirmation.
fn hle_lcreat(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let attrs = arg(emu, 1);
    let opened = match read_file_path_a(emu, arg(emu, 0)) {
        Ok(raw) => emu
            .hle
            .open_file_handle_with_flags(&raw, 0xc000_0000, 2, attrs),
        Err(error) => FileOpen::Failed(error),
    };
    finish_file_open(
        emu,
        opened,
        INVALID_HANDLE_VALUE,
        8,
        VfsMutationOutput::None,
    )
}

// HFILE OpenFile(LPCSTR path, OFSTRUCT *info, UINT style)
// Open a legacy file and fill OFSTRUCT only through checked guest outputs.
fn hle_open_file(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let info = arg(emu, 1);
    let style = arg(emu, 2);
    let opened = (|| -> VfsResult<FileOpen> {
        let raw = read_file_path_a(emu, arg(emu, 0))?;
        if info != 0 {
            let mut bytes = [0u8; 136];
            bytes[0] = 136;
            bytes[1] = 1;
            let path = crate::text_encoding::string_to_ansi_bytes_lossy(&raw);
            let len = path.len().min(127);
            bytes[8..8 + len].copy_from_slice(&path[..len]);
            emu.memory
                .write_bytes_checked(info, &bytes)
                .map_err(|_| ERROR_NOACCESS)?;
        }
        let access = if style & 0x1000 != 0 {
            0xc000_0000
        } else {
            match style & 3 {
                1 => 0x4000_0000,
                2 => 0xc000_0000,
                _ => 0x8000_0000,
            }
        };
        let creation = if style & 0x1000 != 0 { 2 } else { 3 };
        Ok(emu.hle.open_file_handle(&raw, access, creation))
    })();
    let opened = opened.unwrap_or_else(FileOpen::Failed);
    finish_file_open(
        emu,
        opened,
        INVALID_HANDLE_VALUE,
        12,
        VfsMutationOutput::LegacyOpen { info },
    )
}

// UINT _lread(HFILE h, void *buf, UINT len)
// Read bytes from a compatibility file handle into guest memory.
fn hle_lread(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let h = arg(emu, 0);
    let buf = arg(emu, 1);
    let len = arg(emu, 2) as usize;
    if emu.memory.check_range(buf, len, "write").is_err() {
        return_file_result(emu, Err(ERROR_NOACCESS), INVALID_HANDLE_VALUE);
        return HleResult::Retn(12);
    }
    let mut tmp = vec![0; len];
    let read = match emu.hle.handle_mut(h) {
        Some(Handle::File(file)) => match file.read(&mut tmp) {
            FileReadResult::Ready(Ok(count)) => count,
            FileReadResult::Ready(Err(error)) => {
                let error = vfs_io_error(&error, Path::new(&file.key));
                return_file_result(emu, Err(error), INVALID_HANDLE_VALUE);
                return HleResult::Retn(12);
            }
            FileReadResult::Pending { key, offset, len } => {
                if len == 0 {
                    ret(emu, 0);
                    return HleResult::Retn(12);
                }
                let request_id = emu.hle.begin_vfs_read(h, &key, offset, len);
                return HleResult::Wait(HleWaitState::VfsRead {
                    request_id,
                    buf,
                    read_out: 0,
                    ret_transferred: true,
                    ret_item_size: 1,
                    fail_value: u32::MAX,
                    arg_bytes: 12,
                });
            }
        },
        _ => {
            emu.hle.last_error = 6;
            ret(emu, INVALID_HANDLE_VALUE);
            return HleResult::Retn(12);
        }
    };
    emu.memory.write_bytes_checked(buf, &tmp[..read]).hle();
    ret(emu, read as u32);
    HleResult::Retn(12)
}

// UINT _lwrite(HFILE h, const void *buf, UINT len)
// Write bytes, or truncate at the current position for a zero-length write.
fn hle_lwrite(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let h = arg(emu, 0);
    let buf = arg(emu, 1);
    let len = arg(emu, 2) as usize;
    if len == 0 {
        let result = match emu.hle.set_file_end(h) {
            Ok(VfsAction::Complete) => Ok(0),
            Ok(VfsAction::Pending(request_id)) => {
                return HleResult::Wait(HleWaitState::VfsMutation {
                    request_id,
                    fail_value: INVALID_HANDLE_VALUE,
                    arg_bytes: 12,
                    output: VfsMutationOutput::LegacyZeroWrite,
                });
            }
            Err(error) => Err(error),
        };
        return_file_result(emu, result, INVALID_HANDLE_VALUE);
        return HleResult::Retn(12);
    }
    let data = match emu.memory.read_bytes_checked(buf, len) {
        Ok(bytes) => bytes,
        Err(_) => {
            return_file_result(emu, Err(ERROR_NOACCESS), INVALID_HANDLE_VALUE);
            return HleResult::Retn(12);
        }
    };
    let written = match emu.hle.handle_mut(h) {
        Some(Handle::File(file)) => match file.write(data) {
            FileWriteResult::Ready(Ok(written)) => written,
            FileWriteResult::Ready(Err(err)) => {
                emu.hle.last_error = if err.kind() == std::io::ErrorKind::PermissionDenied {
                    5
                } else {
                    6
                };
                ret(emu, INVALID_HANDLE_VALUE);
                return HleResult::Retn(12);
            }
            FileWriteResult::Pending { key, offset, data } => {
                let request_id = emu.hle.begin_vfs_write(h, &key, offset, data);
                return HleResult::Wait(HleWaitState::VfsWrite {
                    request_id,
                    written_out: 0,
                    minimum_written: 0,
                    ret_transferred: true,
                    ret_item_size: 1,
                    fail_value: u32::MAX,
                    arg_bytes: 12,
                });
            }
        },
        _ => {
            return_file_result(emu, Err(6), INVALID_HANDLE_VALUE);
            return HleResult::Retn(12);
        }
    };
    if written != 0 {
        emu.hle.note_file_write(h);
    }
    ret(emu, written as u32);
    HleResult::Retn(12)
}

// LONG _llseek(HFILE h, LONG offset, int origin)
// Seek a compatibility file handle and return the low 32-bit position.
fn hle_llseek(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = wait_for_file_idle(emu, arg(emu, 0)) { return wait; }
    let h = arg(emu, 0);
    let offset = arg(emu, 1) as i32 as i64;
    let origin = arg(emu, 2);
    let result = seek_file_position(&mut emu.hle, h, offset, origin).map(|pos| pos as u32);
    return_file_result(emu, result, INVALID_HANDLE_VALUE);
    HleResult::Retn(12)
}

// HFILE _lclose(HFILE h)
// Close a compatibility file handle and return zero on success.
fn hle_lclose(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let closed = emu.hle.close_handle(arg(emu, 0));
    ret(emu, if closed { 0 } else { INVALID_HANDLE_VALUE });
    HleResult::Retn(4)
}

// DWORD GetLogicalDrives(void)
// Return a bitmask of currently mounted guest drives.
fn hle_get_logical_drives(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let mut mask = 0u32;
    for index in 0..26 {
        if emu.hle.drive_mounted_at(index) {
            mask |= 1 << index;
        }
    }
    ret(emu, mask);
    HleResult::Retn(0)
}

// DWORD GetLogicalDriveStringsA(DWORD len, LPSTR out)
// Write a multi-string of mounted guest drive roots.
fn hle_get_logical_drive_strings_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let len = arg(emu, 0) as usize;
    let out = arg(emu, 1);
    let mut bytes = Vec::new();
    for index in 0..26 {
        if emu.hle.drive_mounted_at(index) {
            bytes.push(b'A' + index as u8);
            bytes.extend_from_slice(b":\\\0");
        }
    }
    bytes.push(0);

    if out != 0 && len >= bytes.len() {
        emu.memory.write_bytes(out, &bytes).hle();
        ret(emu, bytes.len().saturating_sub(1) as u32);
    } else {
        ret(emu, bytes.len() as u32);
    }
    HleResult::Retn(8)
}

// BOOL DeleteFileA(LPCSTR name)
// Decode ANSI text and remove a file after the storage operation succeeds.
fn hle_delete_file_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = read_file_path_a(emu, arg(emu, 0)).and_then(|raw| emu.hle.delete_file_path(&raw));
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 4);
    }
    HleResult::Retn(4)
}

// BOOL DeleteFileW(LPCWSTR name)
// Decode UTF-16 text and remove a file after the storage operation succeeds.
fn hle_delete_file_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = read_file_path_w(emu, arg(emu, 0)).and_then(|raw| emu.hle.delete_file_path(&raw));
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 4);
    }
    HleResult::Retn(4)
}

fn move_file_paths(
    hle: &mut Hle,
    source: VfsResult<String>,
    target: VfsResult<Option<String>>,
    flags: u32,
) -> VfsResult<VfsAction> {
    hle.rename_file_path(&source?, target?.as_deref(), flags)
}

// BOOL MoveFileA(LPCSTR old, LPCSTR new)
// Rename an ANSI file path through shared collision and storage policy.
fn hle_move_file_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let source = read_file_path_a(emu, arg(emu, 0));
    let target = read_file_path_a(emu, arg(emu, 1)).map(Some);
    let result = move_file_paths(&mut emu.hle, source, target, 0);
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 8);
    }
    HleResult::Retn(8)
}

// BOOL MoveFileW(LPCWSTR old, LPCWSTR new)
// Rename a UTF-16 file path through shared collision and storage policy.
fn hle_move_file_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let source = read_file_path_w(emu, arg(emu, 0));
    let target = read_file_path_w(emu, arg(emu, 1)).map(Some);
    let result = move_file_paths(&mut emu.hle, source, target, 0);
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 8);
    }
    HleResult::Retn(8)
}

// BOOL MoveFileExA(LPCSTR old, LPCSTR new, DWORD flags)
// Rename or replace a file, rejecting unsupported delayed operations.
fn hle_move_file_ex_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let source = read_file_path_a(emu, arg(emu, 0));
    let target = if arg(emu, 1) == 0 {
        Ok(None)
    } else {
        read_file_path_a(emu, arg(emu, 1)).map(Some)
    };
    let flags = arg(emu, 2);
    let result = move_file_paths(&mut emu.hle, source, target, flags);
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 12);
    }
    HleResult::Retn(12)
}

// BOOL MoveFileExW(LPCWSTR old, LPCWSTR new, DWORD flags)
// Apply the same rename/replace policy to owned UTF-16 input text.
fn hle_move_file_ex_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let source = read_file_path_w(emu, arg(emu, 0));
    let target = if arg(emu, 1) == 0 {
        Ok(None)
    } else {
        read_file_path_w(emu, arg(emu, 1)).map(Some)
    };
    let flags = arg(emu, 2);
    let result = move_file_paths(&mut emu.hle, source, target, flags);
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 12);
    }
    HleResult::Retn(12)
}

// BOOL CreateDirectoryA(LPCSTR path, LPSECURITY_ATTRIBUTES attrs)
// Decode ANSI text and create one directory through the shared VFS policy.
fn hle_create_directory_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result =
        read_file_path_a(emu, arg(emu, 0)).and_then(|raw| emu.hle.vfs.create_directory(&raw));
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 8);
    }
    HleResult::Retn(8)
}

// BOOL CreateDirectoryW(LPCWSTR path, LPSECURITY_ATTRIBUTES attrs)
// Decode UTF-16 text and create one directory through the shared VFS policy.
fn hle_create_directory_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result =
        read_file_path_w(emu, arg(emu, 0)).and_then(|raw| emu.hle.vfs.create_directory(&raw));
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 8);
    }
    HleResult::Retn(8)
}

// BOOL RemoveDirectoryA(LPCSTR path)
// Remove an empty directory using shared VFS validation and errors.
fn hle_remove_directory_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result =
        read_file_path_a(emu, arg(emu, 0)).and_then(|raw| emu.hle.vfs.remove_directory(&raw));
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 4);
    }
    HleResult::Retn(4)
}

// BOOL RemoveDirectoryW(LPCWSTR path)
// Remove an empty directory using shared VFS validation and errors.
fn hle_remove_directory_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result =
        read_file_path_w(emu, arg(emu, 0)).and_then(|raw| emu.hle.vfs.remove_directory(&raw));
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 4);
    }
    HleResult::Retn(4)
}

// BOOL SetFileAttributesA(LPCSTR path, DWORD attrs)
// Persist supported file attributes and reject unsupported changes.
fn hle_set_file_attributes_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let attrs = arg(emu, 1);
    let result =
        read_file_path_a(emu, arg(emu, 0)).and_then(|raw| emu.hle.vfs.set_attributes(&raw, attrs));
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 8);
    }
    HleResult::Retn(8)
}

// BOOL SetFileAttributesW(LPCWSTR path, DWORD attrs)
// Persist supported attributes using the same policy for UTF-16 names.
fn hle_set_file_attributes_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let attrs = arg(emu, 1);
    let result =
        read_file_path_w(emu, arg(emu, 0)).and_then(|raw| emu.hle.vfs.set_attributes(&raw, attrs));
    if let Some(id) = prepare_vfs_action(emu, result) {
        return wait_vfs_mutation(id, 0, 8);
    }
    HleResult::Retn(8)
}

// HANDLE FindFirstFileA(LPCSTR pattern, WIN32_FIND_DATAA *out)
// Enumerate using shared VFS policy and checked ANSI output packing.
fn hle_find_first_file_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let raw = read_file_path_a(emu, arg(emu, 0));
    let result = find_first_file_impl(emu, raw, arg(emu, 1), write_find_data_a);
    return_file_result(emu, result, INVALID_HANDLE_VALUE);
    HleResult::Retn(8)
}

// HANDLE FindFirstFileW(LPCWSTR pattern, WIN32_FIND_DATAW *out)
// Enumerate using shared VFS policy and checked UTF-16 output packing.
fn hle_find_first_file_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let raw = read_file_path_w(emu, arg(emu, 0));
    let result = find_first_file_impl(emu, raw, arg(emu, 1), write_find_data_w);
    return_file_result(emu, result, INVALID_HANDLE_VALUE);
    HleResult::Retn(8)
}

type FindDataWriter = fn(&mut Emulator, u32, &FindEntry) -> VfsResult<()>;

fn find_first_file_impl(
    emu: &mut Emulator,
    raw: VfsResult<String>,
    out: u32,
    write_entry: FindDataWriter,
) -> VfsResult<u32> {
    let raw = raw?;
    let found = emu.hle.vfs.find_entries(&raw)?;
    write_entry(emu, out, &found.entries[0])?;
    trace_fs!(
        "FindFirstFile dir={:?} host={:?} pattern={:?} count={}",
        found.dir_raw,
        found.host_dir,
        found.pattern,
        found.entries.len()
    );
    Ok(emu.hle.alloc_handle(Handle::Find {
        entries: found.entries,
        index: 0,
    }))
}

// HANDLE FindFirstFileExW(LPCWSTR pattern, FINDEX_INFO_LEVELS level, void *out, FINDEX_SEARCH_OPS search, void *filter, DWORD flags)
// Enumerate standard/basic name matches with checked UTF-16 output packing.
fn hle_find_first_file_ex_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let raw = if arg(emu, 1) > 1 || arg(emu, 3) != 0 || arg(emu, 5) & !2 != 0 {
        Err(87)
    } else {
        read_file_path_w(emu, arg(emu, 0))
    };
    let result = find_first_file_impl(emu, raw, arg(emu, 2), write_find_data_w);
    return_file_result(emu, result, INVALID_HANDLE_VALUE);
    HleResult::Retn(24)
}

fn find_next_file_impl(
    emu: &mut Emulator,
    handle: u32,
    out: u32,
    write_entry: FindDataWriter,
) -> VfsResult<u32> {
    let (next, entry) = match emu.hle.handle_mut(handle) {
        Some(Handle::Find { entries, index }) => {
            let next = index.checked_add(1).ok_or(18u32)?;
            let entry = entries.get(next).ok_or(18u32)?;
            (
                next,
                FindEntry {
                    name: entry.name.clone(),
                    attrs: entry.attrs,
                    size: entry.size,
                },
            )
        }
        _ => return Err(6),
    };
    write_entry(emu, out, &entry)?;
    if let Some(Handle::Find { index, .. }) = emu.hle.handle_mut(handle) {
        *index = next;
    }
    Ok(1)
}

// BOOL FindNextFileA(HANDLE find, WIN32_FIND_DATAA *out)
// Advance an enumeration only after writing its ANSI entry successfully.
fn hle_find_next_file_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = find_next_file_impl(emu, arg(emu, 0), arg(emu, 1), write_find_data_a);
    return_file_result(emu, result, 0);
    HleResult::Retn(8)
}

// BOOL FindNextFileW(HANDLE find, WIN32_FIND_DATAW *out)
// Advance an enumeration only after writing its UTF-16 entry successfully.
fn hle_find_next_file_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = find_next_file_impl(emu, arg(emu, 0), arg(emu, 1), write_find_data_w);
    return_file_result(emu, result, 0);
    HleResult::Retn(8)
}

// BOOL FindClose(HANDLE find)
// Close a tracked directory enumeration handle.
fn hle_find_close(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let h = arg(emu, 0);
    let closed = emu.hle.close_handle(h) as u32;
    ret(emu, closed);
    HleResult::Retn(4)
}

// DWORD GetFileAttributesA(LPCSTR name)
// Return minimal directory/archive attributes for translated paths.
fn hle_get_file_attributes_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = read_file_path_a(emu, arg(emu, 0)).and_then(|raw| emu.hle.vfs.metadata(&raw));
    return_file_result(emu, result.map(|meta| meta.attrs), INVALID_HANDLE_VALUE);
    HleResult::Retn(4)
}

// DWORD GetFullPathNameA(LPCSTR name, DWORD len, LPSTR buf, LPSTR *filepart)
// Expand a guest path into the output buffer.
fn hle_get_full_path_name_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let text = read_file_path_a(emu, arg(emu, 0)).and_then(|raw| full_path_text(&emu.hle, &raw));
    let result =
        text.and_then(|text| write_path_a(emu, &text, arg(emu, 1), arg(emu, 2), arg(emu, 3)));
    return_file_result(emu, result, 0);
    HleResult::Retn(16)
}

// DWORD GetCurrentDirectoryA(DWORD len, LPSTR buf)
// Return the current guest drive/path string.
fn hle_get_current_directory_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let cwd = emu.hle.cwd_display();
    let result = write_path_a(emu, &cwd, arg(emu, 0), arg(emu, 1), 0);
    return_file_result(emu, result, 0);
    HleResult::Retn(8)
}

// DWORD GetCurrentDirectoryW(DWORD len, LPWSTR buf)
// Return the current guest drive/path string as UTF-16.
fn hle_get_current_directory_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let cwd = emu.hle.cwd_display();
    let result = write_path_w(emu, &cwd, arg(emu, 0), arg(emu, 1), 0);
    return_file_result(emu, result, 0);
    HleResult::Retn(8)
}

// BOOL SetCurrentDirectoryA(LPCSTR path)
// Validate and update the process current directory while retaining drive state.
fn hle_set_current_directory_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result =
        read_file_path_a(emu, arg(emu, 0)).and_then(|raw| emu.hle.set_current_directory(&raw));
    return_file_result(emu, result.map(|()| 1), 0);
    HleResult::Retn(4)
}

// BOOL SetCurrentDirectoryW(LPCWSTR path)
// Validate and update the process current directory while retaining drive state.
fn hle_set_current_directory_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result =
        read_file_path_w(emu, arg(emu, 0)).and_then(|raw| emu.hle.set_current_directory(&raw));
    return_file_result(emu, result.map(|()| 1), 0);
    HleResult::Retn(4)
}

// BOOL WritePrivateProfileStringA(LPCSTR section, LPCSTR key, LPCSTR value, LPCSTR file)
// Accept legacy INI writes without persistent profile storage.
fn hle_write_private_profile_string_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, 1);
    HleResult::Retn(16)
}

// UINT GetProfileIntA(LPCSTR section, LPCSTR key, INT default)
// Return the caller-supplied default for legacy WIN.INI reads.
fn hle_get_profile_int_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, arg(emu, 2));
    HleResult::Retn(12)
}

// UINT GetPrivateProfileIntA(LPCSTR section, LPCSTR key, INT default, LPCSTR file)
// Return the caller-supplied default for legacy INI reads.
fn hle_get_private_profile_int_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, arg(emu, 2));
    HleResult::Retn(16)
}

// UINT GetPrivateProfileIntW(LPCWSTR section, LPCWSTR key, INT default, LPCWSTR file)
// Return the caller-supplied default for legacy INI reads.
fn hle_get_private_profile_int_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, arg(emu, 2));
    HleResult::Retn(16)
}

// DWORD GetPrivateProfileStringA(LPCSTR section, LPCSTR key, LPCSTR default, LPSTR out, DWORD size, LPCSTR file)
// Copy the caller-supplied default for legacy INI string reads.
fn hle_get_private_profile_string_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let default_ptr = arg(emu, 2);
    let out = arg(emu, 3);
    let size = arg(emu, 4) as usize;
    let value = if default_ptr != 0 {
        emu.memory.cstr_lossy(default_ptr, 4096).hle()
    } else {
        String::new()
    };
    if out != 0 && size != 0 {
        emu.memory.write_cstr(out, &value, size).hle();
    }
    ret(emu, value.len().min(size.saturating_sub(1)) as u32);
    HleResult::Retn(24)
}

// DWORD GetPrivateProfileStringW(LPCWSTR section, LPCWSTR key, LPCWSTR default, LPWSTR out, DWORD size, LPCWSTR file)
// Copy the caller-supplied default for legacy INI string reads.
fn hle_get_private_profile_string_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let default_ptr = arg(emu, 2);
    let out = arg(emu, 3);
    let size = arg(emu, 4) as usize;
    let value = if default_ptr != 0 {
        emu.memory.utf16z_lossy(default_ptr, 4096).hle()
    } else {
        String::new()
    };
    let written = if out != 0 && size != 0 {
        emu.memory.write_utf16z(out, &value, size).hle()
    } else {
        0
    };
    ret(emu, written);
    HleResult::Retn(24)
}

// UINT GetSystemDirectoryA(LPSTR out, UINT size)
// Return the fake guest system directory used by legacy runtime DLLs.
fn hle_get_system_directory_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let out = arg(emu, 0);
    let size = arg(emu, 1) as usize;
    let path = "C:\\WINDOWS\\SYSTEM32";
    if out != 0 && size != 0 {
        emu.memory.write_cstr(out, path, size).hle();
    }
    ret(emu, path.len() as u32);
    HleResult::Retn(8)
}

// UINT GetWindowsDirectoryA(LPSTR out, UINT size)
// Return the fake guest Windows directory used by the process environment.
fn hle_get_windows_directory_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let out = arg(emu, 0);
    let size = arg(emu, 1) as usize;
    let path = "C:\\WINDOWS";
    if out != 0 && size != 0 {
        emu.memory.write_cstr(out, path, size).hle();
    }
    ret(emu, path.len() as u32);
    HleResult::Retn(8)
}

// UINT GetWindowsDirectoryW(LPWSTR out, UINT size)
// Return the fake guest Windows directory used by the process environment.
fn hle_get_windows_directory_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let out = arg(emu, 0);
    let size = arg(emu, 1) as usize;
    let path = "C:\\WINDOWS";
    if out != 0 && size != 0 {
        emu.memory.write_utf16z(out, path, size).hle();
    }
    ret(emu, path.encode_utf16().count() as u32);
    HleResult::Retn(8)
}

// UINT GetDriveTypeA(LPCSTR root)
// Report mounted drive devices, including app DB cdrom mounts.
fn hle_get_drive_type_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let root = arg(emu, 0);
    let s = emu.memory.cstr_lossy(root, 260).hle().to_ascii_uppercase();
    let drive = s.as_bytes().first().copied().unwrap_or(b'C') as char;
    let value = emu.hle.drive_type(drive).unwrap_or(1);
    ret(emu, value);
    HleResult::Retn(4)
}

// BOOL GetVolumeInformationA(LPCSTR root, LPSTR vol, DWORD vol_len, LPDWORD serial, LPDWORD max_name, LPDWORD flags, LPSTR fs, DWORD fs_len)
// Report stable FAT-style metadata for mounted guest drives.
fn hle_get_volume_information_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let root = arg(emu, 0);
    let volume_name = arg(emu, 1);
    let volume_name_len = arg(emu, 2) as usize;
    let serial = arg(emu, 3);
    let max_component_len = arg(emu, 4);
    let fs_flags = arg(emu, 5);
    let fs_name = arg(emu, 6);
    let fs_name_len = arg(emu, 7) as usize;
    let drive = guest_root_drive_a(emu, root);
    let volume = emu.hle.drive_volume_name(drive);

    if volume_name != 0 && volume_name_len != 0 {
        emu.memory
            .write_cstr(volume_name, volume, volume_name_len)
            .hle();
    }
    if serial != 0 {
        emu.memory.write_u32(serial, 0x5745_4d55).hle();
    }
    if max_component_len != 0 {
        emu.memory.write_u32(max_component_len, 255).hle();
    }
    if fs_flags != 0 {
        emu.memory.write_u32(fs_flags, 0x0000_0002).hle();
    }
    if fs_name != 0 && fs_name_len != 0 {
        emu.memory.write_cstr(fs_name, "FAT32", fs_name_len).hle();
    }
    ret(emu, 1);
    HleResult::Retn(32)
}

// BOOL GetDiskFreeSpaceA(LPCSTR root, LPDWORD sectors, LPDWORD bytes, LPDWORD free, LPDWORD total)
// Return deterministic nonzero capacity values for mounted guest drives.
fn hle_get_disk_free_space_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let sectors_per_cluster = arg(emu, 1);
    let bytes_per_sector = arg(emu, 2);
    let free_clusters = arg(emu, 3);
    let total_clusters = arg(emu, 4);
    if sectors_per_cluster != 0 {
        emu.memory.write_u32(sectors_per_cluster, 8).hle();
    }
    if bytes_per_sector != 0 {
        emu.memory.write_u32(bytes_per_sector, 512).hle();
    }
    if free_clusters != 0 {
        emu.memory.write_u32(free_clusters, 0x0002_0000).hle();
    }
    if total_clusters != 0 {
        emu.memory.write_u32(total_clusters, 0x0004_0000).hle();
    }
    ret(emu, 1);
    HleResult::Retn(20)
}

fn guest_root_drive_a(emu: &Emulator, root: u32) -> char {
    if root == 0 {
        return emu.hle.cwd_drive();
    }
    let raw = emu.memory.cstr_lossy(root, 260).unwrap_or_default();
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        bytes[0].to_ascii_uppercase() as char
    } else {
        emu.hle.cwd_drive()
    }
}

// DWORD GetModuleFileNameA(HMODULE mod, LPSTR buf, DWORD len)
// Return the guest executable path string.
fn hle_get_module_file_name_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let dst = arg(emu, 1);
    let len = arg(emu, 2) as usize;
    let name = emu.hle.module_file_name.as_str();
    if dst != 0 && len != 0 && emu.memory.write_cstr_checked(dst, name, len).is_err() {
        emu.hle.last_error = ERROR_NOACCESS;
        ret(emu, 0);
        return HleResult::Retn(12);
    }
    ret(emu, name.len() as u32);
    HleResult::Retn(12)
}

// DWORD GetModuleFileNameW(HMODULE mod, LPWSTR buf, DWORD len)
// Return the guest executable path as UTF-16.
fn hle_get_module_file_name_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let dst = arg(emu, 1);
    let len = arg(emu, 2) as usize;
    let name = emu.hle.module_file_name.as_str();
    if dst != 0 && len != 0 && emu.memory.write_utf16z_checked(dst, name, len).is_err() {
        emu.hle.last_error = ERROR_NOACCESS;
        ret(emu, 0);
        return HleResult::Retn(12);
    }
    ret(emu, name.encode_utf16().count() as u32);
    HleResult::Retn(12)
}

// BOOL WinHelpA(HWND hwnd, LPCSTR file, UINT command, ULONG_PTR data)
// Accept help requests without launching an external viewer.
fn hle_win_help_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, 1);
    HleResult::Retn(16)
}

// HWND WINAPIV MCIWndCreateA(HWND parent, HINSTANCE inst, DWORD style, LPCSTR file)
// Skip Video-for-Windows window creation when media playback is unavailable.
fn hle_mci_wnd_create_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    ret(emu, 0);
    HleResult::Retn(0)
}

// UINT DragQueryFileA(HDROP drop, UINT file, LPSTR out, UINT cch)
// Report an empty drag-file list for shell drop helpers.
fn hle_drag_query_file_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let out = arg(emu, 2);
    let cch = arg(emu, 3) as usize;
    if out != 0 && cch != 0 {
        emu.memory.write_u8(out, 0).hle();
    }
    ret(emu, 0);
    HleResult::Retn(16)
}

// BOOL GetSystemTimeAsFileTime(LPFILETIME out)
// Write a deterministic FILETIME derived from the emulator guest clock.
fn hle_get_system_time_as_file_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let out = arg(emu, 0);
    emu.refresh_guest_time();
    let filetime =
        116_444_736_000_000_000u64 + emu.guest_time_ms.saturating_mul(TICKS_PER_MILLISECOND);
    if out != 0 {
        write_filetime(emu, out, filetime);
    }
    ret(emu, 0);
    HleResult::Retn(4)
}

// BOOL FileTimeToLocalFileTime(const FILETIME *in, FILETIME *out)
// Copy UTC file time unchanged because timezone offsets are not modeled.
fn hle_file_time_to_local_file_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let input = arg(emu, 0);
    let out = arg(emu, 1);
    if input != 0 && out != 0 {
        write_filetime(emu, out, read_filetime(emu, input));
        ret(emu, 1);
    } else {
        ret(emu, 0);
    }
    HleResult::Retn(8)
}

// BOOL DosDateTimeToFileTime(WORD date, WORD time, LPFILETIME out)
// Convert a DOS date/time pair into a Windows FILETIME.
fn hle_dos_date_time_to_file_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let date = arg(emu, 0);
    let time = arg(emu, 1);
    let out = arg(emu, 2);
    if out == 0 {
        ret(emu, 0);
        return HleResult::Retn(12);
    }
    let day = date & 0x1f;
    let month = (date >> 5) & 0x0f;
    let year = ((date >> 9) & 0x7f) as i32 + 1980;
    let second = (time & 0x1f) * 2;
    let minute = (time >> 5) & 0x3f;
    let hour = (time >> 11) & 0x1f;
    if day == 0 || month == 0 || month > 12 || hour > 23 || minute > 59 || second > 59 {
        ret(emu, 0);
        return HleResult::Retn(12);
    }
    let days_since_1601 = days_from_civil(year, month, day) + DAYS_1601_TO_1970;
    let seconds = days_since_1601 as u64 * SECONDS_PER_DAY
        + hour as u64 * 3600
        + minute as u64 * 60
        + second as u64;
    write_filetime(emu, out, seconds.saturating_mul(TICKS_PER_SECOND));
    ret(emu, 1);
    HleResult::Retn(12)
}

// BOOL FileTimeToDosDateTime(const FILETIME *in, WORD *date, WORD *time)
// Convert a Windows FILETIME into DOS date/time fields.
fn hle_file_time_to_dos_date_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let input = arg(emu, 0);
    let date_out = arg(emu, 1);
    let time_out = arg(emu, 2);
    if input == 0 || date_out == 0 || time_out == 0 {
        ret(emu, 0);
        return HleResult::Retn(12);
    }
    let ticks = read_filetime(emu, input);
    let total_seconds = ticks / TICKS_PER_SECOND;
    let days_since_1601 = (total_seconds / SECONDS_PER_DAY) as i64;
    let seconds_of_day = total_seconds % SECONDS_PER_DAY;
    let (year, month, day) = civil_from_days(days_since_1601 - DAYS_1601_TO_1970);
    let dos_year = year.clamp(1980, 2107) as u32 - 1980;
    let hour = (seconds_of_day / 3600) as u32;
    let minute = ((seconds_of_day / 60) % 60) as u32;
    let second = (seconds_of_day % 60) as u32;
    let dos_date = (dos_year << 9) | ((month as u32) << 5) | day as u32;
    let dos_time = (hour << 11) | (minute << 5) | (second / 2);
    emu.memory.write_u16(date_out, dos_date as u16).hle();
    emu.memory.write_u16(time_out, dos_time as u16).hle();
    ret(emu, 1);
    HleResult::Retn(12)
}

// BOOL LocalFileTimeToFileTime(const FILETIME *in, FILETIME *out)
// Copy local file time unchanged because timezone offsets are not modeled.
fn hle_local_file_time_to_file_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let input = arg(emu, 0);
    let out = arg(emu, 1);
    if input != 0 && out != 0 {
        write_filetime(emu, out, read_filetime(emu, input));
        ret(emu, 1);
    } else {
        ret(emu, 0);
    }
    HleResult::Retn(8)
}

// BOOL SystemTimeToFileTime(const SYSTEMTIME *in, FILETIME *out)
// Convert a SYSTEMTIME structure into a Windows FILETIME tick count.
fn hle_system_time_to_file_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let input = arg(emu, 0);
    let out = arg(emu, 1);
    if input == 0 || out == 0 {
        ret(emu, 0);
        return HleResult::Retn(8);
    }

    let year = emu.memory.read_u16(input).hle() as i32;
    let month = emu.memory.read_u16(input + 2).hle() as u32;
    let day = emu.memory.read_u16(input + 6).hle() as u32;
    let hour = emu.memory.read_u16(input + 8).hle() as u64;
    let minute = emu.memory.read_u16(input + 10).hle() as u64;
    let second = emu.memory.read_u16(input + 12).hle() as u64;
    let millis = emu.memory.read_u16(input + 14).hle() as u64;
    let days_since_1601 = days_from_civil(year, month, day) + DAYS_1601_TO_1970;
    let seconds = days_since_1601 as u64 * SECONDS_PER_DAY + hour * 3600 + minute * 60 + second;
    let filetime = seconds
        .saturating_mul(TICKS_PER_SECOND)
        .saturating_add(millis.saturating_mul(TICKS_PER_MILLISECOND));
    write_filetime(emu, out, filetime);
    ret(emu, 1);
    HleResult::Retn(8)
}

// BOOL GetFileTime(HANDLE file, LPFILETIME create, LPFILETIME access, LPFILETIME write)
// Return deterministic timestamps for HLE-backed file handles.
fn hle_get_file_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let handle = arg(emu, 0);
    let creation = arg(emu, 1);
    let access = arg(emu, 2);
    let write = arg(emu, 3);
    let valid = matches!(emu.hle.handle_mut(handle), Some(Handle::File(_)));
    if !valid {
        emu.hle.last_error = 6;
        ret(emu, 0);
        return HleResult::Retn(16);
    }
    if creation != 0 {
        write_filetime(emu, creation, DEFAULT_FILETIME);
    }
    if access != 0 {
        write_filetime(emu, access, DEFAULT_FILETIME);
    }
    if write != 0 {
        write_filetime(emu, write, DEFAULT_FILETIME);
    }
    ret(emu, 1);
    HleResult::Retn(16)
}

// BOOL GetFileInformationByHandle(HANDLE file, BY_HANDLE_FILE_INFORMATION *info)
// Return deterministic metadata for real and virtual file handles.
fn hle_get_file_information_by_handle(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let handle = arg(emu, 0);
    let out = arg(emu, 1);
    let size = match emu.hle.handle_mut(handle) {
        Some(Handle::File(file)) => file.size(),
        _ => {
            emu.hle.last_error = 6;
            ret(emu, 0);
            return HleResult::Retn(8);
        }
    };
    if out != 0 {
        emu.memory.memset(out, 0, 52).hle();
        emu.memory.write_u32(out, 0x80).hle(); // FILE_ATTRIBUTE_NORMAL
        write_filetime(emu, out + 4, DEFAULT_FILETIME);
        write_filetime(emu, out + 12, DEFAULT_FILETIME);
        write_filetime(emu, out + 20, DEFAULT_FILETIME);
        emu.memory.write_u32(out + 28, 1).hle();
        emu.memory.write_u32(out + 32, (size >> 32) as u32).hle();
        emu.memory.write_u32(out + 36, size as u32).hle();
        emu.memory.write_u32(out + 40, 1).hle();
    }
    ret(emu, 1);
    HleResult::Retn(8)
}

// BOOL SetFileTime(HANDLE file, const FILETIME *create, const FILETIME *access, const FILETIME *write)
// Accept timestamp updates for HLE-backed file handles without mutating host metadata.
fn hle_set_file_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let handle = arg(emu, 0);
    let valid = matches!(emu.hle.handle_mut(handle), Some(Handle::File(_)));
    if !valid {
        emu.hle.last_error = 6;
        ret(emu, 0);
        return HleResult::Retn(16);
    }
    ret(emu, 1);
    HleResult::Retn(16)
}

// BOOL FileTimeToSystemTime(const FILETIME *ft, SYSTEMTIME *st)
// Convert a Windows FILETIME tick count into a UTC SYSTEMTIME structure.
fn hle_file_time_to_system_time(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let input = arg(emu, 0);
    let out = arg(emu, 1);
    if input == 0 || out == 0 {
        ret(emu, 0);
        return HleResult::Retn(8);
    }

    let ticks = read_filetime(emu, input);
    let total_seconds = ticks / TICKS_PER_SECOND;
    let days_since_1601 = (total_seconds / SECONDS_PER_DAY) as i64;
    let seconds_of_day = total_seconds % SECONDS_PER_DAY;
    let (year, month, day) = civil_from_days(days_since_1601 - DAYS_1601_TO_1970);
    let day_of_week = ((days_since_1601 + 1).rem_euclid(7)) as u16;
    let millis = ((ticks % TICKS_PER_SECOND) / TICKS_PER_MILLISECOND) as u16;

    emu.memory.write_u16(out, year as u16).hle();
    emu.memory.write_u16(out + 2, month as u16).hle();
    emu.memory.write_u16(out + 4, day_of_week).hle();
    emu.memory.write_u16(out + 6, day as u16).hle();
    emu.memory
        .write_u16(out + 8, (seconds_of_day / 3600) as u16)
        .hle();
    emu.memory
        .write_u16(out + 10, ((seconds_of_day / 60) % 60) as u16)
        .hle();
    emu.memory
        .write_u16(out + 12, (seconds_of_day % 60) as u16)
        .hle();
    emu.memory.write_u16(out + 14, millis).hle();
    ret(emu, 1);
    HleResult::Retn(8)
}

fn read_filetime(emu: &Emulator, addr: u32) -> u64 {
    let low = emu.memory.read_u32(addr).hle() as u64;
    let high = emu.memory.read_u32(addr + 4).hle() as u64;
    (high << 32) | low
}

fn write_filetime(emu: &mut Emulator, addr: u32, filetime: u64) {
    emu.memory.write_u32(addr, filetime as u32).hle();
    emu.memory
        .write_u32(addr + 4, (filetime >> 32) as u32)
        .hle();
}

fn write_file_attribute_data(emu: &mut Emulator, out: u32, attrs: u32, size: u64) -> VfsResult<()> {
    let mut data = [0; 36];
    data[..4].copy_from_slice(&attrs.to_le_bytes());
    for offset in [4, 12, 20] {
        data[offset..offset + 8].copy_from_slice(&DEFAULT_FILETIME.to_le_bytes());
    }
    data[28..32].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
    data[32..36].copy_from_slice(&(size as u32).to_le_bytes());
    emu.memory
        .write_bytes_checked(out, &data)
        .map_err(|_| ERROR_NOACCESS)
}

fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = year - (month <= 2) as i32;
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = month as i32;
    let day = day as i32;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) as i64
}

// HANDLE CreateFileW(LPCWSTR name, DWORD access, DWORD share, void *sec, DWORD create, DWORD flags, HANDLE template)
// Translate the wide guest path and open a host file handle.
fn hle_create_file_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = arg(emu, 0);
    let raw_name = read_file_path_w(emu, name);
    let access = arg(emu, 1);
    let creation = arg(emu, 4);
    create_file_impl(emu, "CreateFileW", raw_name, access, creation)
}

// HANDLE CreateFileMappingA(HANDLE file, void *sec, DWORD protect, DWORD hi, DWORD lo, LPCSTR name)
// Snapshot a readable file or create a named page-file backed fake mapping.
fn hle_create_file_mapping_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = emu.memory.cstr_lossy(arg(emu, 5), 256).unwrap_or_default();
    let handle = create_file_mapping_common(emu, &name);
    ret(emu, handle);
    HleResult::Retn(24)
}

// HANDLE CreateFileMappingW(HANDLE file, void *sec, DWORD protect, DWORD hi, DWORD lo, LPCWSTR name)
// Snapshot a readable file or create a named page-file backed fake mapping.
fn hle_create_file_mapping_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = emu
        .memory
        .utf16z_lossy(arg(emu, 5), 256)
        .unwrap_or_default();
    let handle = create_file_mapping_common(emu, &name);
    ret(emu, handle);
    HleResult::Retn(24)
}

// HANDLE OpenFileMappingA(DWORD access, BOOL inherit, LPCSTR name)
// Open an existing named fake file mapping and fail for missing names.
fn hle_open_file_mapping_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = emu.memory.cstr_lossy(arg(emu, 2), 256).unwrap_or_default();
    let handle = open_file_mapping_common(emu, &name);
    ret(emu, handle);
    HleResult::Retn(12)
}

// HANDLE OpenFileMappingW(DWORD access, BOOL inherit, LPCWSTR name)
// Open an existing named fake file mapping and fail for missing names.
fn hle_open_file_mapping_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = emu
        .memory
        .utf16z_lossy(arg(emu, 2), 256)
        .unwrap_or_default();
    let handle = open_file_mapping_common(emu, &name);
    ret(emu, handle);
    HleResult::Retn(12)
}

// LPVOID MapViewOfFile(HANDLE mapping, DWORD access, DWORD off_hi, DWORD off_lo, SIZE_T bytes)
// Copy fake file-mapping bytes into guest heap memory and return the mapped pointer.
fn hle_map_view_of_file(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let mapping = arg(emu, 0);
    let offset = arg(emu, 3) as usize;
    let requested = arg(emu, 4) as usize;
    let bytes = match emu.hle.handle_mut(mapping) {
        Some(Handle::FileMapping { data }) => {
            let data = data.borrow();
            let start = offset.min(data.len());
            let len = if requested == 0 {
                data.len().saturating_sub(start)
            } else {
                requested.min(data.len().saturating_sub(start))
            };
            data[start..start + len].to_vec()
        }
        _ => Vec::new(),
    };
    let size = bytes.len().max(1) as u32;
    let ptr = emu
        .hle
        .alloc(&mut emu.memory, size, PagePerm::READ | PagePerm::WRITE)
        .hle();
    if !bytes.is_empty() {
        emu.memory.write_bytes(ptr, &bytes).hle();
    }
    ret(emu, ptr);
    HleResult::Retn(20)
}

// BOOL UnmapViewOfFile(LPCVOID base)
// Release fake mapped view memory if it came from the HLE heap.
fn hle_unmap_view_of_file(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let ptr = arg(emu, 0);
    emu.hle.free_alloc(&mut emu.memory, ptr).hle();
    ret(emu, 1);
    HleResult::Retn(4)
}

// DWORD GetFileAttributesW(LPCWSTR name)
// Report host or virtual file attributes for a wide guest path.
fn hle_get_file_attributes_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = read_file_path_w(emu, arg(emu, 0)).and_then(|raw| emu.hle.vfs.metadata(&raw));
    return_file_result(emu, result.map(|meta| meta.attrs), INVALID_HANDLE_VALUE);
    HleResult::Retn(4)
}

// BOOL GetFileAttributesExW(LPCWSTR name, GET_FILEEX_INFO_LEVELS level, void *data)
// Fill minimal wide file attribute data for host or virtual paths.
fn hle_get_file_attributes_ex_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let raw = read_file_path_w(emu, arg(emu, 0));
    get_file_attributes_ex_impl(emu, raw, arg(emu, 1), arg(emu, 2));
    HleResult::Retn(12)
}

// BOOL GetFileAttributesExA(LPCSTR name, GET_FILEEX_INFO_LEVELS level, void *data)
// Return shared VFS metadata through a checked output buffer.
fn hle_get_file_attributes_ex_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let raw = read_file_path_a(emu, arg(emu, 0));
    get_file_attributes_ex_impl(emu, raw, arg(emu, 1), arg(emu, 2));
    HleResult::Retn(12)
}

fn get_file_attributes_ex_impl(emu: &mut Emulator, raw: VfsResult<String>, level: u32, out: u32) {
    let result = raw.and_then(|raw| {
        if level != 0 {
            return Err(87);
        }
        let meta = emu.hle.vfs.metadata(&raw)?;
        write_file_attribute_data(emu, out, meta.attrs, meta.size)?;
        Ok(1)
    });
    return_file_result(emu, result, 0);
}

// DWORD GetFullPathNameW(LPCWSTR name, DWORD len, LPWSTR out, LPWSTR *filepart)
// Normalize a wide path through the mounted guest path rules.
fn hle_get_full_path_name_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let text = read_file_path_w(emu, arg(emu, 0)).and_then(|raw| full_path_text(&emu.hle, &raw));
    let result =
        text.and_then(|text| write_path_w(emu, &text, arg(emu, 1), arg(emu, 2), arg(emu, 3)));
    return_file_result(emu, result, 0);
    HleResult::Retn(16)
}

fn log_create_file(line: impl AsRef<str>) {
    let line = line.as_ref();
    #[cfg(target_arch = "wasm32")]
    unsafe {
        wemu_console_log(line.as_ptr(), line.len());
    }
    #[cfg(not(target_arch = "wasm32"))]
    println!("{line}");
}

fn create_file_mapping_common(emu: &mut Emulator, name: &str) -> u32 {
    let h = arg(emu, 0);
    if let Some(key) = kernel_object_key(name) {
        match emu.hle.named_kernel_objects.get(&key) {
            Some(NamedKernelObject::FileMapping(data)) => {
                emu.hle.last_error = 183;
                let handle = emu
                    .hle
                    .alloc_handle(Handle::FileMapping { data: data.clone() });
                trace_fs!("CreateFileMapping name={name:?} -> existing {handle:08x}");
                return handle;
            }
            Some(NamedKernelObject::Sync(object)) if object.strong_count() != 0 => {
                emu.hle.last_error = 6;
                trace_fs!("CreateFileMapping name={name:?} -> wrong object type");
                return 0;
            }
            _ => {}
        }
    }
    let data = match emu.hle.handle_mut(h) {
        Some(Handle::File(file)) => file.mapping_bytes(),
        _ => {
            let size = arg(emu, 4);
            vec![0; size.min(0x0100_0000) as usize]
        }
    };
    let data = Rc::new(RefCell::new(data));
    if let Some(key) = kernel_object_key(name) {
        emu.hle
            .named_kernel_objects
            .insert(key, NamedKernelObject::FileMapping(data.clone()));
        emu.hle.last_error = 0;
        trace_fs!("CreateFileMapping name={name:?} -> created");
    } else {
        emu.hle.last_error = 0;
    }
    emu.hle.alloc_handle(Handle::FileMapping { data })
}

fn open_file_mapping_common(emu: &mut Emulator, name: &str) -> u32 {
    let Some(key) = kernel_object_key(name) else {
        emu.hle.last_error = 87;
        trace_fs!("OpenFileMapping name={name:?} -> invalid");
        return 0;
    };
    match emu.hle.named_kernel_objects.get(&key) {
        Some(NamedKernelObject::FileMapping(data)) => {
            emu.hle.last_error = 0;
            let handle = emu
                .hle
                .alloc_handle(Handle::FileMapping { data: data.clone() });
            trace_fs!("OpenFileMapping name={name:?} -> {handle:08x}");
            handle
        }
        Some(NamedKernelObject::Sync(object)) if object.strong_count() != 0 => {
            emu.hle.last_error = 6;
            trace_fs!("OpenFileMapping name={name:?} -> wrong object type");
            0
        }
        _ => {
            emu.hle.last_error = 2;
            trace_fs!("OpenFileMapping name={name:?} -> missing");
            0
        }
    }
}

#[cfg(test)]
mod kernel_file_tests {
    use super::{
        hle_get_module_file_name_a, hle_read_file, hle_write_file, set_file_pointer_distance,
        FileOpen, Hle, HleCallback, HleEntry, HleResult, VfsAction, ERROR_NOACCESS,
        INVALID_HANDLE_VALUE,
    };
    use crate::cpu::Reg;
    use crate::memory::PagePerm;
    use crate::Emulator;
    use std::fs;

    const TEST_STACK: u32 = 0x0001_0000;

    fn prepare_stack(emu: &mut Emulator, args: &[u32]) {
        if !emu.memory.is_mapped(TEST_STACK, PagePerm::READ) {
            emu.memory
                .map(TEST_STACK, 0x3000, PagePerm::READ | PagePerm::WRITE)
                .unwrap();
        }
        emu.cpu.set_reg(Reg::Esp, TEST_STACK);
        emu.memory.write_u32(TEST_STACK, 0x0040_0000).unwrap();
        for (index, value) in args.iter().enumerate() {
            emu.memory
                .write_u32(TEST_STACK + 4 + index as u32 * 4, *value)
                .unwrap();
        }
    }

    fn test_entry(callback: HleCallback) -> HleEntry {
        HleEntry {
            addr: 0,
            dll: "test.dll",
            name: "test",
            callback,
        }
    }

    #[test]
    fn vfs_goal_virtual_metadata_reports_actual_size() {
        let mut hle = Hle::new();
        hle.add_virtual_file("C:\\Data\\File.bin", b"contents");
        hle.add_async_virtual_file("C:\\Data\\Remote.bin", 37, false);
        assert_eq!(hle.vfs.metadata("c:\\data\\file.BIN").unwrap().size, 8);
        assert_eq!(hle.vfs.metadata("c:\\DATA\\remote.bin").unwrap().size, 37);
    }

    #[test]
    fn vfs_goal_created_empty_directory_is_visible() {
        let mut emu = Emulator::new();
        emu.hle.add_virtual_file("C:\\seed.bin", b"seed");
        prepare_stack(&mut emu, &[TEST_STACK + 0x100, 0]);
        emu.memory
            .write_bytes(TEST_STACK + 0x100, b"C:\\Empty\0")
            .unwrap();
        let entry = test_entry(super::hle_create_directory_a);
        assert!(matches!(
            super::hle_create_directory_a(&mut emu, &entry),
            HleResult::Retn(8)
        ));
        assert_eq!(emu.cpu.reg(Reg::Eax), 1);
        assert_eq!(
            emu.hle
                .vfs
                .metadata("C:\\Empty")
                .map(|meta| (meta.attrs, meta.size)),
            Ok((0x10, 0))
        );
    }

    #[test]
    fn vfs_goal_missing_cwd_fails_without_changing_current_directory() {
        let mut emu = Emulator::new();
        emu.hle.add_virtual_file("C:\\Data\\seed.bin", b"seed");
        emu.hle.set_cwd('C', "\\Data".into());
        prepare_stack(&mut emu, &[TEST_STACK + 0x100]);
        emu.memory
            .write_bytes(TEST_STACK + 0x100, b"C:\\Missing\0")
            .unwrap();
        let entry = test_entry(super::hle_set_current_directory_a);
        super::hle_set_current_directory_a(&mut emu, &entry);
        assert_eq!(emu.cpu.reg(Reg::Eax), 0);
        assert_eq!(emu.hle.last_error, 2);
        assert_eq!(emu.hle.cwd_display(), "C:\\Data");
    }

    #[test]
    fn vfs_goal_each_drive_retains_its_relative_directory() {
        let mut hle = Hle::new();
        hle.set_cwd('D', "\\Media".into());
        hle.set_cwd('C', "\\Game".into());
        assert_eq!(hle.full_guest_path("D:file.bin"), "D:\\Media\\file.bin");
        assert_eq!(hle.full_guest_path("C:file.bin"), "C:\\Game\\file.bin");
        assert_eq!(hle.full_guest_path("\\root.bin"), "C:\\root.bin");
    }

    #[test]
    fn vfs_goal_process_cwd_does_not_overwrite_other_drive_state() {
        let mut hle = Hle::new();
        hle.add_virtual_file("C:\\Game\\seed", b"c");
        hle.add_virtual_file("D:\\Media\\seed", b"d");
        hle.set_current_directory("C:\\Game").unwrap();
        assert_eq!(hle.full_guest_path("C:file"), "C:\\Game\\file");
        hle.set_current_directory("D:\\Media").unwrap();
        assert_eq!(hle.full_guest_path("C:file"), "C:\\file");
        assert_eq!(hle.full_guest_path("D:file"), "D:\\Media\\file");
    }

    #[test]
    fn vfs_goal_path_output_counts_encoded_units_and_checks_filepart() {
        let mut emu = Emulator::new();
        prepare_stack(&mut emu, &[]);
        let out = TEST_STACK + 0x100;
        let part = TEST_STACK + 0x80;
        assert_eq!(
            super::write_path_a(&mut emu, "C:\\Café\\name.dat", 0, 0, 0),
            Ok(17)
        );
        assert_eq!(
            super::write_path_a(&mut emu, "C:\\Café\\name.dat", 260, out, part),
            Ok(16)
        );
        assert_eq!(emu.memory.read_u32(part).unwrap(), out + 8);
        assert_eq!(emu.memory.read_u8(out + 6).unwrap(), 0xe9);
        assert_eq!(
            super::write_path_w(&mut emu, "C:\\😺\\é.txt", 260, out, part),
            Ok(11)
        );
        assert_eq!(emu.memory.read_u32(part).unwrap(), out + 12);
        assert_eq!(emu.memory.utf16z_lossy(out + 12, 260).unwrap(), "é.txt");
        assert_eq!(
            super::write_path_w(&mut emu, "C:\\x", 260, out, 0x5000_0000),
            Err(ERROR_NOACCESS)
        );
        assert_eq!(
            super::write_path_a(&mut emu, "C:\\x", 260, 0x5000_0000, 0),
            Err(ERROR_NOACCESS)
        );
    }

    #[test]
    fn vfs_goal_failed_replace_preserves_destination() {
        let root =
            std::env::temp_dir().join(format!("wemu-vfs-failed-replace-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("target.dat"), b"original destination").unwrap();
        let mut hle = Hle::new();
        hle.set_drive_mount('C', root.clone());
        let moved = hle
            .vfs
            .rename_file("C:\\missing.dat", Some("C:\\target.dat"), 1);
        let bytes = fs::read(root.join("target.dat"));
        fs::remove_dir_all(root).unwrap();
        assert_eq!(moved, Err(2));
        assert_eq!(bytes.unwrap(), b"original destination");
    }

    #[test]
    fn vfs_goal_directory_and_lookup_results_match_host_and_memory() {
        let root =
            std::env::temp_dir().join(format!("wemu-vfs-directories-{}", std::process::id()));
        fs::create_dir_all(root.join("Data")).unwrap();
        fs::write(root.join("Data/Mixed.DAT"), b"contents").unwrap();
        let mut native = Hle::new();
        native.set_drive_mount('C', root.clone());
        let mut memory = Hle::new();
        memory.add_virtual_file("C:\\Data\\Mixed.DAT", b"contents");
        for hle in [&mut native, &mut memory] {
            assert_eq!(
                hle.vfs.create_directory("c:\\data\\Empty"),
                Ok(VfsAction::Complete)
            );
            assert_eq!(hle.vfs.create_directory("C:\\DATA\\EMPTY"), Err(183));
            assert_eq!(hle.vfs.create_directory("C:\\Absent\\Child"), Err(3));
            assert_eq!(hle.vfs.remove_directory("C:\\Data\\Mixed.DAT"), Err(267));
            assert_eq!(hle.vfs.remove_directory("C:\\Data"), Err(145));
            let entries = hle.vfs.find_entries("C:\\dAtA\\*").unwrap().entries;
            assert_eq!(
                entries
                    .iter()
                    .map(|e| (e.name.as_str(), e.attrs, e.size))
                    .collect::<Vec<_>>(),
                vec![("Empty", 0x10, 0), ("Mixed.DAT", 0x80, 8)]
            );
            assert_eq!(
                hle.vfs.remove_directory("C:\\DATA\\empty"),
                Ok(VfsAction::Complete)
            );
            assert_eq!(hle.vfs.metadata("C:\\Data\\Empty"), Err(2));
            assert_eq!(hle.vfs.metadata("Q:\\Data\\Missing"), Err(3));
            assert_eq!(hle.vfs.metadata("0:\\invalid"), Err(123));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn vfs_goal_metadata_bad_output_preserves_enumeration_position() {
        let mut emu = Emulator::new();
        emu.hle.add_virtual_file("C:\\Data\\A.bin", b"a");
        emu.hle.add_virtual_file("C:\\Data\\B.bin", b"bb");
        prepare_stack(&mut emu, &[]);
        let handle = super::find_first_file_impl(
            &mut emu,
            Ok("C:\\Data\\*".into()),
            TEST_STACK + 0x100,
            super::write_find_data_w,
        )
        .unwrap();
        assert_eq!(
            super::find_next_file_impl(&mut emu, handle, 0x5000_0000, super::write_find_data_w),
            Err(ERROR_NOACCESS)
        );
        assert_eq!(
            super::find_next_file_impl(
                &mut emu,
                handle,
                TEST_STACK + 0x100,
                super::write_find_data_w
            ),
            Ok(1)
        );
        assert_eq!(
            emu.memory
                .utf16z_lossy(TEST_STACK + 0x100 + 44, 260)
                .unwrap(),
            "B.bin"
        );
        super::get_file_attributes_ex_impl(&mut emu, Ok("C:\\Data\\A.bin".into()), 0, 0x5000_0000);
        assert_eq!(emu.cpu.reg(Reg::Eax), 0);
        assert_eq!(emu.hle.last_error, ERROR_NOACCESS);
    }

    #[test]
    fn vfs_goal_file_mutations_preserve_names_and_errors() {
        let mut hle = Hle::new();
        hle.add_virtual_file("C:\\Data\\Source.bin", b"source");
        hle.add_virtual_file("C:\\Data\\Target.bin", b"target");
        assert_eq!(
            hle.vfs
                .rename_file("C:\\data\\source.bin", Some("C:\\Data\\Target.bin"), 0),
            Err(183)
        );
        assert_eq!(
            hle.virtual_file_bytes("C:\\Data\\Target.bin").unwrap(),
            b"target"
        );
        assert_eq!(
            hle.virtual_file_bytes("C:\\Data\\Source.bin").unwrap(),
            b"source"
        );
        assert_eq!(
            hle.vfs.rename_file("C:\\Data\\Source.bin", None, 4),
            Err(120)
        );
        assert_eq!(
            hle.virtual_file_bytes("C:\\Data\\Source.bin").unwrap(),
            b"source"
        );
        assert_eq!(
            hle.vfs
                .rename_file("C:\\Data\\Source.bin", Some("C:\\Data\\Renamed.bin"), 0),
            Ok(VfsAction::Complete)
        );
        let entries = hle.vfs.find_entries("C:\\Data\\*").unwrap().entries;
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Renamed.bin", "Target.bin"]
        );
        assert_eq!(
            hle.vfs.delete_file("c:\\DATA\\RENAMED.BIN"),
            Ok(VfsAction::Complete)
        );
        assert_eq!(
            hle.vfs.delete_file("C:\\Data\\Target.bin"),
            Ok(VfsAction::Complete)
        );
        assert_eq!(hle.vfs.directory("C:\\Data"), Ok(()));
        assert_eq!(
            hle.vfs.remove_directory("C:\\Data"),
            Ok(VfsAction::Complete)
        );
    }

    #[test]
    fn read_file_bad_buffer_fails_with_error_noaccess() {
        let mut emu = Emulator::new();
        emu.hle.add_virtual_file("C:\\Data\\v.dat", b"data");
        let handle = match emu.hle.open_file_handle("C:\\Data\\v.dat", 0x8000_0000, 3) {
            FileOpen::Opened(handle) => handle,
            FileOpen::Failed(err) => panic!("virtual file open failed: {err}"),
            FileOpen::Pending(_) => panic!("unexpected async open"),
        };
        prepare_stack(&mut emu, &[handle, 0x5000_0000, 4, 0]);
        let entry = test_entry(hle_read_file);
        let result = hle_read_file(&mut emu, &entry);
        assert!(matches!(result, HleResult::Retn(20)));
        assert_eq!(emu.cpu.reg(Reg::Eax), 0);
        assert_eq!(emu.hle.last_error, ERROR_NOACCESS);
    }

    #[test]
    fn write_file_bad_buffer_fails_with_error_noaccess() {
        let mut emu = Emulator::new();
        prepare_stack(&mut emu, &[0x1234, 0x5000_0000, 4, 0]);
        let entry = test_entry(hle_write_file);
        let result = hle_write_file(&mut emu, &entry);
        assert!(matches!(result, HleResult::Retn(20)));
        assert_eq!(emu.cpu.reg(Reg::Eax), 0);
        assert_eq!(emu.hle.last_error, ERROR_NOACCESS);
    }

    #[test]
    fn get_module_file_name_bad_buffer_fails_with_error_noaccess() {
        let mut emu = Emulator::new();
        emu.hle.module_file_name = "C:\\game.exe".to_string();
        prepare_stack(&mut emu, &[0, 0x5000_0000, 260]);
        let entry = test_entry(hle_get_module_file_name_a);
        let result = hle_get_module_file_name_a(&mut emu, &entry);
        assert!(matches!(result, HleResult::Retn(12)));
        assert_eq!(emu.cpu.reg(Reg::Eax), 0);
        assert_eq!(emu.hle.last_error, ERROR_NOACCESS);
    }

    #[test]
    fn set_file_pointer_null_high_uses_signed_long_distance() {
        assert_eq!(set_file_pointer_distance(0xffff_fffc, None), -4);
        assert_eq!(set_file_pointer_distance(0x0000_0004, None), 4);
    }

    #[test]
    fn set_file_pointer_high_pointer_uses_signed_i64_pair() {
        assert_eq!(
            set_file_pointer_distance(0xffff_fffc, Some(0xffff_ffff)),
            -4
        );
        assert_eq!(set_file_pointer_distance(0xffff_fffc, Some(0)), 0xffff_fffc);
    }

    #[test]
    fn attributes_and_delete_share_virtual_and_host_paths() {
        let root =
            std::env::temp_dir().join(format!("wemu-vfs-attrs-delete-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("host.dat"), b"host").unwrap();

        let mut hle = Hle::new();
        hle.set_drive_mount('C', root.clone());
        assert_eq!(
            hle.vfs
                .metadata("C:\\host.dat")
                .map_or(INVALID_HANDLE_VALUE, |meta| meta.attrs),
            0x80
        );
        assert_eq!(hle.vfs.delete_file("C:\\host.dat"), Ok(VfsAction::Complete));

        let mut hle = Hle::new();
        hle.add_virtual_file("C:\\Data\\Virtual.DAT", b"vfs");
        assert_eq!(
            hle.vfs
                .metadata("C:\\Data\\Virtual.DAT")
                .map_or(INVALID_HANDLE_VALUE, |meta| meta.attrs),
            0x80
        );
        assert_eq!(
            hle.vfs.delete_file("C:\\Data\\Virtual.DAT"),
            Ok(VfsAction::Complete)
        );
        assert_eq!(
            hle.vfs
                .metadata("C:\\Data\\Virtual.DAT")
                .map_or(INVALID_HANDLE_VALUE, |meta| meta.attrs),
            INVALID_HANDLE_VALUE
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn move_file_impl_handles_host_replace_and_virtual_delete() {
        let root = std::env::temp_dir().join(format!("wemu-vfs-move-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("from.dat"), b"from").unwrap();
        fs::write(root.join("to.dat"), b"to").unwrap();

        let mut hle = Hle::new();
        hle.set_drive_mount('C', root.clone());
        assert_eq!(
            hle.vfs.rename_file("C:\\from.dat", Some("C:\\to.dat"), 1),
            Ok(VfsAction::Complete)
        );
        assert_eq!(fs::read(root.join("to.dat")).unwrap(), b"from");

        let mut hle = Hle::new();
        hle.add_virtual_file("C:\\Data\\from.dat", b"vfs");
        assert_eq!(
            hle.vfs
                .rename_file("C:\\Data\\from.dat", Some("C:\\Data\\to.dat"), 0),
            Ok(VfsAction::Complete)
        );
        assert_eq!(
            hle.vfs
                .metadata("C:\\Data\\to.dat")
                .map_or(INVALID_HANDLE_VALUE, |meta| meta.attrs),
            0x80
        );
        // A null destination is not an immediate delete operation.
        assert_eq!(hle.vfs.rename_file("C:\\Data\\to.dat", None, 0), Err(87));
        assert_eq!(hle.virtual_file_bytes("C:\\Data\\to.dat").unwrap(), b"vfs");
        assert_eq!(
            hle.vfs.delete_file("C:\\Data\\to.dat"),
            Ok(VfsAction::Complete)
        );
        assert_eq!(
            hle.vfs
                .metadata("C:\\Data\\to.dat")
                .map_or(INVALID_HANDLE_VALUE, |meta| meta.attrs),
            INVALID_HANDLE_VALUE
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn open_file_handle_uses_host_candidates_and_creation_dispositions() {
        let root = std::env::temp_dir().join(format!("wemu-vfs-open-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("Mixed.DAT"), b"host").unwrap();

        let mut hle = Hle::new();
        hle.set_drive_mount('C', root.clone());
        match hle.open_file_handle("C:\\mixed.dat", 0x8000_0000, 3) {
            FileOpen::Opened(_) => {}
            FileOpen::Failed(err) => panic!("case-insensitive host open failed: {err}"),
            FileOpen::Pending(_) => panic!("unexpected async open"),
        }
        match hle.open_file_handle("C:\\Mixed.DAT", 0x4000_0000, 1) {
            FileOpen::Failed(80) => {}
            _ => panic!("CREATE_NEW existing file did not fail with ERROR_FILE_EXISTS"),
        }

        let _ = fs::remove_dir_all(root);
    }
}
