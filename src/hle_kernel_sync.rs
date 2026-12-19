// Names use the same checked ABI string decoders as file wrappers, without
// path normalization. Kernel object names are case sensitive, including A/W.
fn object_name_a(emu: &Emulator, pointer: u32) -> VfsResult<String> {
    if pointer == 0 {
        Ok(String::new())
    } else {
        read_file_path_a(emu, pointer)
    }
}

fn object_name_w(emu: &Emulator, pointer: u32) -> VfsResult<String> {
    if pointer == 0 {
        Ok(String::new())
    } else {
        read_file_path_w(emu, pointer)
    }
}

fn kernel_handle(emu: &Emulator, handle: u32) -> VfsResult<ObjectRef> {
    if handle == 0xffff_fffe {
        return Ok(emu.hle_tasks[emu.current_hle_task].object.clone());
    }
    let index = handle.checked_sub(0x100).ok_or(6u32)? as usize;
    match emu.hle.handles.get(index).and_then(Option::as_ref) {
        Some(Handle::Kernel(object)) => Ok(object.clone()),
        _ => Err(6),
    }
}

fn create_kernel_object(emu: &mut Emulator, name: VfsResult<String>, kind: ObjectKind) {
    let result = (|| -> VfsResult<u32> {
        let name = name?;
        if name.encode_utf16().count() >= 260 {
            return Err(206);
        }
        if let Some(named) = emu.hle.named_kernel_objects.get(&name) {
            match named {
                NamedKernelObject::Sync(weak) => {
                    if let Some(object) = weak.upgrade() {
                        if !object.borrow().kind.same_type(&kind) {
                            return Err(6);
                        }
                        emu.hle.last_error = 183; // ERROR_ALREADY_EXISTS
                        return Ok(emu.hle.alloc_handle(Handle::Kernel(object)));
                    }
                }
                NamedKernelObject::FileMapping(_) => return Err(6),
            }
        }
        if let ObjectKind::Semaphore { count, maximum } = kind {
            if maximum == 0 || maximum > i32::MAX as u32 || count > maximum {
                return Err(87);
            }
        }
        let object = KernelObject::new(kind);
        if let ObjectKind::Mutex { owner, .. } = object.borrow().kind {
            if owner != 0 {
                emu.remember_owned_mutex(owner, &object);
            }
        }
        if !name.is_empty() {
            emu.hle
                .named_kernel_objects
                .insert(name, NamedKernelObject::Sync(Rc::downgrade(&object)));
        }
        emu.hle.last_error = 0;
        Ok(emu.hle.alloc_handle(Handle::Kernel(object)))
    })();
    return_file_result(emu, result, 0);
}

fn open_kernel_object(emu: &mut Emulator, name: VfsResult<String>, kind: ObjectKind) {
    let result = (|| -> VfsResult<u32> {
        let name = name?;
        if name.is_empty() {
            return Err(87);
        }
        let named = emu.hle.named_kernel_objects.get(&name).ok_or(2u32)?;
        let NamedKernelObject::Sync(weak) = named else {
            return Err(6);
        };
        let object = weak.upgrade().ok_or(2u32)?;
        if !object.borrow().kind.same_type(&kind) {
            return Err(6);
        }
        Ok(emu.hle.alloc_handle(Handle::Kernel(object)))
    })();
    return_file_result(emu, result, 0);
}

// HANDLE CreateEventA(SECURITY_ATTRIBUTES *sa, BOOL manual, BOOL initial, LPCSTR name)
// Decode ANSI names and create or alias a shared manual/auto-reset event.
fn hle_create_event_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_a(emu, arg(emu, 3));
    let kind = ObjectKind::Event {
        manual: arg(emu, 1) != 0,
        signaled: arg(emu, 2) != 0,
    };
    create_kernel_object(emu, name, kind);
    HleResult::Retn(16)
}

// HANDLE CreateEventW(SECURITY_ATTRIBUTES *sa, BOOL manual, BOOL initial, LPCWSTR name)
// Decode UTF-16 names and create or alias a shared manual/auto-reset event.
fn hle_create_event_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_w(emu, arg(emu, 3));
    let kind = ObjectKind::Event {
        manual: arg(emu, 1) != 0,
        signaled: arg(emu, 2) != 0,
    };
    create_kernel_object(emu, name, kind);
    HleResult::Retn(16)
}

// HANDLE OpenEventA(DWORD access, BOOL inherit, LPCSTR name)
// Decode an ANSI name and acquire an independent handle to the existing event.
fn hle_open_event_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_a(emu, arg(emu, 2));
    open_kernel_object(
        emu,
        name,
        ObjectKind::Event {
            manual: false,
            signaled: false,
        },
    );
    HleResult::Retn(12)
}

// HANDLE OpenEventW(DWORD access, BOOL inherit, LPCWSTR name)
// Decode a UTF-16 name and acquire an independent handle to the existing event.
fn hle_open_event_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_w(emu, arg(emu, 2));
    open_kernel_object(
        emu,
        name,
        ObjectKind::Event {
            manual: false,
            signaled: false,
        },
    );
    HleResult::Retn(12)
}

fn set_kernel_event(emu: &mut Emulator, signaled: bool, pulse: bool) {
    let result = (|| -> VfsResult<u32> {
        let object = kernel_handle(emu, arg(emu, 0))?;
        {
            let mut state = object.borrow_mut();
            let ObjectKind::Event {
                signaled: value, ..
            } = &mut state.kind
            else {
                return Err(6);
            };
            *value = signaled;
        }
        if signaled {
            emu.notify_kernel_object(&object).hle();
        }
        if pulse {
            if let ObjectKind::Event { signaled, .. } = &mut object.borrow_mut().kind {
                *signaled = false;
            }
        }
        Ok(1)
    })();
    return_file_result(emu, result, 0);
}

// BOOL SetEvent(HANDLE event)
// Signal the event and satisfy eligible indexed waits before returning.
fn hle_set_event(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    set_kernel_event(emu, true, false);
    HleResult::Retn(4)
}

// BOOL ResetEvent(HANDLE event)
// Clear an event without retracting waits that already acquired its signal.
fn hle_reset_event(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    set_kernel_event(emu, false, false);
    HleResult::Retn(4)
}

// BOOL PulseEvent(HANDLE event)
// Release currently eligible waiters and leave the event nonsignaled.
fn hle_pulse_event(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    set_kernel_event(emu, true, true);
    HleResult::Retn(4)
}

fn mutex_kind(owner: u32) -> ObjectKind {
    ObjectKind::Mutex {
        owner,
        depth: u32::from(owner != 0),
        abandoned: false,
    }
}

// HANDLE CreateMutexA(SECURITY_ATTRIBUTES *sa, BOOL owner, LPCSTR name)
// Create or alias a named recursive mutex with optional initial ownership.
fn hle_create_mutex_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_a(emu, arg(emu, 2));
    let owner = if arg(emu, 1) != 0 {
        emu.current_thread_id()
    } else {
        0
    };
    create_kernel_object(emu, name, mutex_kind(owner));
    HleResult::Retn(12)
}

// HANDLE CreateMutexW(SECURITY_ATTRIBUTES *sa, BOOL owner, LPCWSTR name)
// Decode UTF-16 and use the shared recursive-mutex creation policy.
fn hle_create_mutex_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_w(emu, arg(emu, 2));
    let owner = if arg(emu, 1) != 0 {
        emu.current_thread_id()
    } else {
        0
    };
    create_kernel_object(emu, name, mutex_kind(owner));
    HleResult::Retn(12)
}

// HANDLE OpenMutexA(DWORD access, BOOL inherit, LPCSTR name)
// Open an independent handle to an existing named mutex.
fn hle_open_mutex_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_a(emu, arg(emu, 2));
    open_kernel_object(emu, name, mutex_kind(0));
    HleResult::Retn(12)
}

// HANDLE OpenMutexW(DWORD access, BOOL inherit, LPCWSTR name)
// Decode UTF-16 and open an independent handle to an existing named mutex.
fn hle_open_mutex_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_w(emu, arg(emu, 2));
    open_kernel_object(emu, name, mutex_kind(0));
    HleResult::Retn(12)
}

// BOOL ReleaseMutex(HANDLE mutex)
// Release one ownership recursion and wake waiters after the final release.
fn hle_release_mutex(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = (|| -> VfsResult<u32> {
        let object = kernel_handle(emu, arg(emu, 0))?;
        {
            let mut state = object.borrow_mut();
            let ObjectKind::Mutex { owner, depth, .. } = &mut state.kind else {
                return Err(6);
            };
            if *owner != emu.current_thread_id() {
                return Err(288);
            } // ERROR_NOT_OWNER
            *depth -= 1;
            if *depth == 0 {
                *owner = 0;
            }
        }
        emu.notify_kernel_object(&object).hle();
        Ok(1)
    })();
    return_file_result(emu, result, 0);
    HleResult::Retn(4)
}

// HANDLE CreateSemaphoreA(SECURITY_ATTRIBUTES *sa, LONG initial, LONG maximum, LPCSTR name)
// Decode ANSI and create or alias a counted semaphore with bounded releases.
fn hle_create_semaphore_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_a(emu, arg(emu, 3));
    let kind = ObjectKind::Semaphore {
        count: arg(emu, 1),
        maximum: arg(emu, 2),
    };
    create_kernel_object(emu, name, kind);
    HleResult::Retn(16)
}

// HANDLE CreateSemaphoreW(SECURITY_ATTRIBUTES *sa, LONG initial, LONG maximum, LPCWSTR name)
// Decode UTF-16 and use the shared counted-semaphore creation policy.
fn hle_create_semaphore_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_w(emu, arg(emu, 3));
    let kind = ObjectKind::Semaphore {
        count: arg(emu, 1),
        maximum: arg(emu, 2),
    };
    create_kernel_object(emu, name, kind);
    HleResult::Retn(16)
}

// HANDLE OpenSemaphoreA(DWORD access, BOOL inherit, LPCSTR name)
// Open an independent handle to an existing named semaphore.
fn hle_open_semaphore_a(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_a(emu, arg(emu, 2));
    open_kernel_object(
        emu,
        name,
        ObjectKind::Semaphore {
            count: 0,
            maximum: 1,
        },
    );
    HleResult::Retn(12)
}

// HANDLE OpenSemaphoreW(DWORD access, BOOL inherit, LPCWSTR name)
// Decode UTF-16 and open an independent handle to an existing named semaphore.
fn hle_open_semaphore_w(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let name = object_name_w(emu, arg(emu, 2));
    open_kernel_object(
        emu,
        name,
        ObjectKind::Semaphore {
            count: 0,
            maximum: 1,
        },
    );
    HleResult::Retn(12)
}

// BOOL ReleaseSemaphore(HANDLE semaphore, LONG release, LONG *previous)
// Validate output/count before mutation, then wake as many eligible waits as permitted.
fn hle_release_semaphore(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = (|| -> VfsResult<u32> {
        let object = kernel_handle(emu, arg(emu, 0))?;
        let release = arg(emu, 1);
        let previous = arg(emu, 2);
        if previous != 0 {
            emu.memory
                .check_range(previous, 4, "write")
                .map_err(|_| ERROR_NOACCESS)?;
        }
        if release == 0 || release > i32::MAX as u32 {
            return Err(87);
        }
        {
            let mut state = object.borrow_mut();
            let ObjectKind::Semaphore { count, maximum } = &mut state.kind else {
                return Err(6);
            };
            let next = count
                .checked_add(release)
                .filter(|next| next <= maximum)
                .ok_or(298u32)?;
            if previous != 0 {
                emu.memory
                    .write_u32_checked(previous, *count)
                    .map_err(|_| ERROR_NOACCESS)?;
            }
            *count = next;
        }
        emu.notify_kernel_object(&object).hle();
        Ok(1)
    })();
    return_file_result(emu, result, 0);
    HleResult::Retn(12)
}

fn wait_kernel_handles(
    emu: &mut Emulator,
    handles: VfsResult<Vec<u32>>,
    all: bool,
    timeout: u32,
    alertable: bool,
    arg_bytes: u32,
) -> Option<HleWaitState> {
    let result = (|| -> VfsResult<Option<HleWaitState>> {
        if alertable {
            return Err(120);
        } // APC/alertable delivery is not implemented.
        let handles = handles?;
        let mut objects = Vec::with_capacity(handles.len());
        for (index, handle) in handles.iter().copied().enumerate() {
            let object = kernel_handle(emu, handle)?;
            if handles[..index].contains(&handle)
                || (all && objects.iter().any(|other| Rc::ptr_eq(other, &object)))
            {
                return Err(87);
            }
            objects.push(object);
        }
        if let Some(value) = emu.acquire_kernel_objects(emu.current_thread_id(), &objects, all) {
            ret(emu, value);
            Ok(None)
        } else if timeout == 0 {
            ret(emu, 258);
            Ok(None)
        } else {
            flush_gdi_present_if_pending(emu).hle();
            Ok(Some(
                emu.register_kernel_wait(objects, all, timeout, arg_bytes),
            ))
        }
    })();
    match result {
        Ok(wait) => wait,
        Err(error) => {
            emu.hle.last_error = error;
            ret(emu, u32::MAX);
            None
        }
    }
}

fn read_wait_handles(emu: &Emulator, count: u32, pointer: u32) -> VfsResult<Vec<u32>> {
    if count == 0 || count > 64 {
        return Err(87);
    }
    emu.memory
        .check_range(pointer, count as usize * 4, "read")
        .map_err(|_| ERROR_NOACCESS)?;
    (0..count)
        .map(|index| {
            emu.memory
                .read_u32(pointer + index * 4)
                .map_err(|_| ERROR_NOACCESS)
        })
        .collect()
}

// DWORD WaitForSingleObject(HANDLE object, DWORD milliseconds)
// Acquire a signaled object or park the calling thread with an indexed deadline.
fn hle_wait_for_single_object(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    match wait_kernel_handles(emu, Ok(vec![arg(emu, 0)]), false, arg(emu, 1), false, 8) {
        Some(wait) => HleResult::Wait(wait),
        None => HleResult::Retn(8),
    }
}

// DWORD WaitForSingleObjectEx(HANDLE object, DWORD milliseconds, BOOL alertable)
// Use object waits for non-alertable calls; explicitly reject unsupported APC waits.
fn hle_wait_for_single_object_ex(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    match wait_kernel_handles(
        emu,
        Ok(vec![arg(emu, 0)]),
        false,
        arg(emu, 1),
        arg(emu, 2) != 0,
        12,
    ) {
        Some(wait) => HleResult::Wait(wait),
        None => HleResult::Retn(12),
    }
}

// DWORD WaitForMultipleObjects(DWORD count, const HANDLE *objects, BOOL all, DWORD milliseconds)
// Atomically acquire all objects or the lowest available index, with an optional deadline.
fn hle_wait_for_multiple_objects(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let handles = read_wait_handles(emu, arg(emu, 0), arg(emu, 1));
    match wait_kernel_handles(emu, handles, arg(emu, 2) != 0, arg(emu, 3), false, 16) {
        Some(wait) => HleResult::Wait(wait),
        None => HleResult::Retn(16),
    }
}

// DWORD WaitForMultipleObjectsEx(DWORD count, const HANDLE *objects, BOOL all, DWORD milliseconds, BOOL alertable)
// Share the atomic wait engine for non-alertable calls and reject unsupported APC waits.
fn hle_wait_for_multiple_objects_ex(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let handles = read_wait_handles(emu, arg(emu, 0), arg(emu, 1));
    match wait_kernel_handles(
        emu,
        handles,
        arg(emu, 2) != 0,
        arg(emu, 3),
        arg(emu, 4) != 0,
        20,
    ) {
        Some(wait) => HleResult::Wait(wait),
        None => HleResult::Retn(20),
    }
}

// BOOL DuplicateHandle(HANDLE source_process, HANDLE source, HANDLE target_process, HANDLE *target, DWORD access, BOOL inherit, DWORD options)
// Create an independent synchronization/mapping alias; honor close-source even on failure.
fn hle_duplicate_handle(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let source = arg(emu, 1);
    let output = arg(emu, 3);
    let options = arg(emu, 6);
    let result = (|| -> VfsResult<u32> {
        if options & !3 != 0 {
            return Err(87);
        }
        for process in [arg(emu, 0), arg(emu, 2)] {
            if process != u32::MAX && !matches!(emu.hle.handle_mut(process), Some(Handle::Process))
            {
                return Err(6);
            }
        }
        emu.memory
            .check_range(output, 4, "write")
            .map_err(|_| ERROR_NOACCESS)?;
        let alias = if source == 0xffff_fffe {
            Handle::Kernel(emu.hle_tasks[emu.current_hle_task].object.clone())
        } else if source == u32::MAX {
            Handle::Process
        } else {
            match emu.hle.handle_mut(source) {
                Some(Handle::Kernel(object)) => Handle::Kernel(object.clone()),
                Some(Handle::FileMapping { data }) => Handle::FileMapping { data: data.clone() },
                Some(Handle::Process) => Handle::Process,
                Some(_) => return Err(120),
                None => return Err(6),
            }
        };
        let handle = emu.hle.alloc_handle(alias);
        emu.memory
            .write_u32_checked(output, handle)
            .map_err(|_| ERROR_NOACCESS)?;
        Ok(1)
    })();
    if options & 1 != 0 {
        emu.hle.close_handle(source);
    }
    return_file_result(emu, result, 0);
    HleResult::Retn(28)
}

fn initialize_critical_section(emu: &mut Emulator, address: u32, spin: u32) {
    if emu.memory.check_range(address, 24, "write").is_err() {
        emu.hle.last_error = ERROR_NOACCESS;
        ret(emu, 0);
        return;
    }
    let object = KernelObject::new(ObjectKind::CriticalSection {
        address,
        owner: 0,
        depth: 0,
        spin,
    });
    emu.sync_critical_section(&object);
    emu.kernel_waits.critical_sections.insert(address, object);
    ret(emu, 1);
}

// void InitializeCriticalSection(CRITICAL_SECTION *section)
// Initialize a recursive process-local lock and its guest-visible RTL structure.
fn hle_initialize_critical_section(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    initialize_critical_section(emu, arg(emu, 0), 0);
    HleResult::Retn(4)
}

// BOOL InitializeCriticalSectionAndSpinCount(CRITICAL_SECTION *section, DWORD spin)
// Store the requested spin hint; contention parks the cooperative guest thread.
fn hle_initialize_critical_section_and_spin_count(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    initialize_critical_section(emu, arg(emu, 0), arg(emu, 1));
    HleResult::Retn(8)
}

// BOOL InitializeCriticalSectionEx(CRITICAL_SECTION *section, DWORD spin, DWORD flags)
// Initialize the shared lock; no host debug-info allocation is required.
fn hle_initialize_critical_section_ex(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    initialize_critical_section(emu, arg(emu, 0), arg(emu, 1));
    HleResult::Retn(12)
}

fn critical_section(emu: &Emulator, address: u32) -> VfsResult<ObjectRef> {
    emu.memory
        .check_range(address, 24, "write")
        .map_err(|_| ERROR_NOACCESS)?;
    emu.kernel_waits
        .critical_sections
        .get(&address)
        .cloned()
        .ok_or(87)
}

// void EnterCriticalSection(CRITICAL_SECTION *section)
// Recursively acquire the lock or park until its current owner releases it.
fn hle_enter_critical_section(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    match critical_section(emu, arg(emu, 0)) {
        Ok(object) => {
            if emu
                .acquire_kernel_objects(
                    emu.current_thread_id(),
                    std::slice::from_ref(&object),
                    false,
                )
                .is_none()
            {
                return HleResult::Wait(emu.register_kernel_wait(vec![object], false, u32::MAX, 4));
            }
        }
        Err(error) => emu.hle.last_error = error,
    }
    HleResult::Retn(4)
}

// BOOL TryEnterCriticalSection(CRITICAL_SECTION *section)
// Attempt recursive acquisition without blocking or consuming a guest turn.
fn hle_try_enter_critical_section(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = critical_section(emu, arg(emu, 0)).map(|object| {
        u32::from(
            emu.acquire_kernel_objects(emu.current_thread_id(), &[object], false)
                .is_some(),
        )
    });
    return_file_result(emu, result, 0);
    HleResult::Retn(4)
}

// void LeaveCriticalSection(CRITICAL_SECTION *section)
// Release one recursion, updating the RTL fields and waking an eligible waiter.
fn hle_leave_critical_section(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = (|| -> VfsResult<u32> {
        let object = critical_section(emu, arg(emu, 0))?;
        {
            let mut state = object.borrow_mut();
            let ObjectKind::CriticalSection { owner, depth, .. } = &mut state.kind else {
                unreachable!();
            };
            if *owner != emu.current_thread_id() {
                return Err(288);
            }
            *depth -= 1;
            if *depth == 0 {
                *owner = 0;
            }
        }
        emu.sync_critical_section(&object);
        emu.notify_kernel_object(&object).hle();
        Ok(0)
    })();
    return_file_result(emu, result, 0);
    HleResult::Retn(4)
}

// void DeleteCriticalSection(CRITICAL_SECTION *section)
// Release an unused critical section and clear its guest-visible structure.
fn hle_delete_critical_section(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let address = arg(emu, 0);
    let result = critical_section(emu, address).and_then(|object| {
        if matches!(object.borrow().kind, ObjectKind::CriticalSection { depth, .. } if depth != 0) {
            return Err(170);
        }
        emu.kernel_waits.critical_sections.remove(&address);
        emu.memory
            .write_bytes_checked(address, &[0; 24])
            .map_err(|_| ERROR_NOACCESS)?;
        Ok(0)
    });
    return_file_result(emu, result, 0);
    HleResult::Retn(4)
}

// DWORD SetCriticalSectionSpinCount(CRITICAL_SECTION *section, DWORD spin)
// Update the stored scheduling hint and return its previous value.
fn hle_set_critical_section_spin_count(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let result = critical_section(emu, arg(emu, 0)).map(|object| {
        let previous = {
            let mut state = object.borrow_mut();
            let ObjectKind::CriticalSection { spin, .. } = &mut state.kind else {
                unreachable!();
            };
            std::mem::replace(spin, arg(emu, 1))
        };
        emu.sync_critical_section(&object);
        previous
    });
    return_file_result(emu, result, 0);
    HleResult::Retn(8)
}
