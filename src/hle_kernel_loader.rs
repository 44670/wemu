// Loader bookkeeping stays on HLE boundaries. PE TLS templates and callbacks
// are process-owned; each thread owns its TLS vector, data and continuation.
#[derive(Clone)]
struct StaticTls {
    index: usize,
    template: Vec<u8>,
    zero_fill: u32,
    alignment: u32,
    callbacks: Vec<u32>,
}

struct LoaderModule {
    base: u32,
    entry: u32,
    dll: bool,
    tls: Option<StaticTls>,
    thread_calls: bool,
    initializing: bool,
    attached: bool,
    failed: bool,
}

struct LoaderState {
    modules: Vec<LoaderModule>,
    tls_count: usize,
    lock: ObjectRef,
    process_exit: Option<u32>,
    default_stack: u32,
    resource_only: std::collections::HashSet<u32>,
}

impl Default for LoaderState {
    fn default() -> Self {
        Self {
            modules: Vec::new(),
            tls_count: 0,
            lock: KernelObject::new(mutex_kind(0)),
            process_exit: None,
            default_stack: 0x10_0000,
            resource_only: std::collections::HashSet::new(),
        }
    }
}

fn loader_read_u32(memory: &Memory, address: u32) -> Result<u32> {
    memory.check_range(address, 4, "read")?;
    memory.read_u32(address)
}

fn mapped_optional_header(memory: &Memory, base: u32) -> Result<u32> {
    let offset = loader_read_u32(memory, base + 0x3c)?;
    base.checked_add(offset)
        .and_then(|address| address.checked_add(24))
        .ok_or_else(|| Error::Pe("PE header address overflow".to_owned()))
}

fn loader_tls(emu: &mut Emulator, image: &PeImage) -> Result<Option<StaticTls>> {
    let optional = mapped_optional_header(&emu.memory, image.image_base)?;
    let count = loader_read_u32(&emu.memory, optional + 92)?;
    if count <= 9 {
        return Ok(None);
    }
    let rva = loader_read_u32(&emu.memory, optional + 96 + 9 * 8)?;
    let size = loader_read_u32(&emu.memory, optional + 100 + 9 * 8)?;
    if rva == 0 || size == 0 {
        return Ok(None);
    }
    if size < 24 || rva > image.size_of_image.saturating_sub(24) {
        return Err(Error::Pe("invalid PE32 TLS directory".to_owned()));
    }
    let directory = image.image_base + rva;
    let start = loader_read_u32(&emu.memory, directory)?;
    let end = loader_read_u32(&emu.memory, directory + 4)?;
    let index_address = loader_read_u32(&emu.memory, directory + 8)?;
    let callbacks_address = loader_read_u32(&emu.memory, directory + 12)?;
    let zero_fill = loader_read_u32(&emu.memory, directory + 16)?;
    let alignment_code = (loader_read_u32(&emu.memory, directory + 20)? >> 20) & 15;
    if alignment_code == 15 {
        return Err(Error::Pe("invalid TLS alignment".to_owned()));
    }
    let alignment = if alignment_code == 0 {
        1
    } else {
        1 << (alignment_code - 1)
    };
    let length = end
        .checked_sub(start)
        .ok_or_else(|| Error::Pe("reversed TLS template".to_owned()))?;
    length
        .checked_add(zero_fill)
        .ok_or_else(|| Error::Pe("TLS size overflow".to_owned()))?;
    let template = if length == 0 {
        Vec::new()
    } else {
        emu.memory.read_bytes_checked(start, length as usize)?
    };
    let mut callbacks = Vec::new();
    if callbacks_address != 0 {
        let mut address = callbacks_address;
        loop {
            let entry = loader_read_u32(&emu.memory, address)?;
            if entry == 0 {
                break;
            }
            callbacks.push(entry);
            address = address
                .checked_add(4)
                .ok_or_else(|| Error::Pe("TLS callback array overflow".to_owned()))?;
            if callbacks.len() > image.size_of_image as usize / 4 {
                return Err(Error::Pe("unterminated TLS callback array".to_owned()));
            }
        }
    }
    let index = emu.hle.loader.tls_count;
    if index >= 1024 {
        return Err(Error::Hle("static TLS module limit exceeded".to_owned()));
    }
    emu.memory.write_u32_checked(index_address, index as u32)?;
    emu.hle.loader.tls_count += 1;
    Ok(Some(StaticTls {
        index,
        template,
        zero_fill,
        alignment,
        callbacks,
    }))
}

fn register_loader_modules(emu: &mut Emulator) -> Result<()> {
    let mut images: Vec<_> = emu
        .hle
        .module_load_order
        .iter()
        .filter_map(|base| {
            emu.hle
                .module_images
                .get(base)
                .map(|image| (image.clone(), true))
        })
        .collect();
    if let Some(image) = &emu.image {
        images.push((image.clone(), false));
    }
    for (image, dll) in images {
        if emu.hle.loader.resource_only.contains(&image.image_base) {
            continue;
        }
        if emu
            .hle
            .loader
            .modules
            .iter()
            .any(|module| module.base == image.image_base)
        {
            continue;
        }
        if !dll {
            let optional = mapped_optional_header(&emu.memory, image.image_base)?;
            emu.hle.loader.default_stack = loader_read_u32(&emu.memory, optional + 72)?.max(0x1000);
        }
        let tls = loader_tls(emu, &image)?;
        emu.hle.loader.modules.push(LoaderModule {
            base: image.image_base,
            entry: if dll && image.entry != image.image_base {
                image.entry
            } else {
                0
            },
            dll,
            tls,
            thread_calls: true,
            initializing: false,
            attached: false,
            failed: false,
        });
    }
    Ok(())
}

pub(crate) fn initialize_thread_static_tls(emu: &mut Emulator) -> Result<()> {
    let templates: Vec<_> = emu
        .hle
        .loader
        .modules
        .iter()
        .filter_map(|module| module.tls.clone())
        .collect();
    if templates.is_empty() {
        return Ok(());
    }
    let index = emu.current_hle_task;
    if emu.hle_tasks[index].static_tls_vector == 0 {
        let vector =
            emu.hle
                .alloc_private(&mut emu.memory, 4096, PagePerm::READ | PagePerm::WRITE)?;
        emu.hle_tasks[index].static_tls_vector = vector;
        emu.memory
            .write_u32_checked(emu.hle_tasks[index].teb + 0x2c, vector)?;
    }
    for tls in templates {
        if tls.index < emu.hle_tasks[index].static_tls_blocks.len() {
            continue;
        }
        let size = (tls.template.len() as u32)
            .checked_add(tls.zero_fill)
            .and_then(|size| size.max(1).checked_add(tls.alignment - 1))
            .ok_or_else(|| Error::Pe("TLS allocation size overflow".to_owned()))?;
        let allocation =
            emu.hle
                .alloc_private(&mut emu.memory, size, PagePerm::READ | PagePerm::WRITE)?;
        let data = align_up_to(allocation, tls.alignment)?;
        emu.hle_tasks[index].static_tls_blocks.push(allocation);
        emu.memory.write_bytes_checked(data, &tls.template)?;
        if tls.zero_fill != 0 {
            emu.memory
                .memset(data + tls.template.len() as u32, 0, tls.zero_fill)?;
        }
        let vector = emu.hle_tasks[index].static_tls_vector;
        emu.memory
            .write_u32_checked(vector + tls.index as u32 * 4, data)?;
    }
    Ok(())
}

fn loader_enter(emu: &mut Emulator) -> Option<HleWaitState> {
    let lock = emu.hle.loader.lock.clone();
    if emu
        .acquire_kernel_objects(emu.current_thread_id(), std::slice::from_ref(&lock), false)
        .is_some()
    {
        None
    } else {
        Some(emu.register_kernel_retry(lock))
    }
}

fn loader_leave(emu: &mut Emulator) {
    let lock = emu.hle.loader.lock.clone();
    {
        let mut state = lock.borrow_mut();
        let ObjectKind::Mutex { owner, depth, .. } = &mut state.kind else {
            unreachable!();
        };
        assert_eq!(*owner, emu.current_thread_id(), "loader lock owner");
        *depth -= 1;
        if *depth == 0 {
            *owner = 0;
        }
    }
    emu.notify_kernel_object(&lock).hle();
}

fn module_calls(module: &LoaderModule, reason: u32, calls: &mut Vec<RuntimeCall>) {
    if let Some(tls) = &module.tls {
        for &entry in &tls.callbacks {
            calls.push(RuntimeCall::new(
                entry,
                vec![module.base, reason, u32::from(reason == 0)],
            ));
        }
    }
    if module.entry != 0 {
        let mut call = RuntimeCall::new(
            module.entry,
            vec![module.base, reason, u32::from(reason == 0)],
        );
        if reason == 1 {
            call.process_attach = Some(module.base);
        }
        calls.push(call);
    }
}

fn process_attach_calls(emu: &mut Emulator) -> Vec<RuntimeCall> {
    let mut calls = Vec::new();
    for module in &mut emu.hle.loader.modules {
        if module.attached || module.initializing || module.failed {
            continue;
        }
        module.initializing = true;
        module_calls(module, 1, &mut calls);
        if module.entry == 0 {
            module.attached = true;
            module.initializing = false;
        }
    }
    calls
}

pub(crate) fn start_process_initialization(emu: &mut Emulator) -> Result<()> {
    register_loader_modules(emu)?;
    initialize_thread_static_tls(emu)?;
    assert!(
        loader_enter(emu).is_none(),
        "initial loader lock must be free"
    );
    let calls = process_attach_calls(emu);
    start_runtime_callbacks(emu, calls, RuntimeFinish::LoaderResume { library: false });
    Ok(())
}

// void wemu!__thread_start(void)
// Serialize DLL/TLS attach callbacks before entering the new guest ThreadProc.
fn hle_thread_start(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = loader_enter(emu) {
        return HleResult::Wait(wait);
    }
    initialize_thread_static_tls(emu).hle();
    let mut calls = Vec::new();
    for module in &emu.hle.loader.modules {
        if module.attached && module.thread_calls {
            module_calls(module, 2, &mut calls);
        }
    }
    emu.cpu.eip = emu.hle_tasks[emu.current_hle_task].start_entry;
    start_runtime_callbacks(emu, calls, RuntimeFinish::LoaderResume { library: false });
    HleResult::Retn(0)
}

// void wemu!__thread_detach(void)
// After FLS cleanup, serialize reverse DLL/TLS detach and then signal thread exit.
fn hle_thread_detach(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = loader_enter(emu) {
        return HleResult::Wait(wait);
    }
    let code = emu.hle_tasks[emu.current_hle_task].exit_pending;
    let mut calls = Vec::new();
    for module in emu.hle.loader.modules.iter().rev() {
        if module.attached && module.thread_calls {
            module_calls(module, 3, &mut calls);
        }
    }
    start_runtime_callbacks(emu, calls, RuntimeFinish::LoaderThreadExit(code));
    HleResult::Retn(0)
}

fn begin_process_exit(emu: &mut Emulator, code: u32) {
    if emu.hle.loader.process_exit.is_some() {
        emu.exit_current_guest_thread(code).hle();
        return;
    }
    emu.hle.loader.process_exit = Some(code);
    let caller = emu.current_hle_task;
    for index in 0..emu.hle_tasks.len() {
        if index != caller && emu.hle_tasks[index].exit_code.is_none() {
            emu.with_thread_context(index, |emu| emu.exit_current_guest_thread(code))
                .hle();
        }
    }
    emu.hle_tasks[caller].exiting = true;
    let calls = take_fls_cleanup_calls(emu);
    start_runtime_callbacks(emu, calls, RuntimeFinish::ProcessDetach(code));
}

// void wemu!__process_detach(void)
// Run process detach callbacks after other threads stop and release the final context.
fn hle_process_detach(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    if let Some(wait) = loader_enter(emu) {
        return HleResult::Wait(wait);
    }
    let code = emu.hle.loader.process_exit.expect("process exit requested");
    let mut calls = Vec::new();
    for module in emu.hle.loader.modules.iter().rev() {
        if module.attached {
            module_calls(module, 0, &mut calls);
        }
    }
    start_runtime_callbacks(emu, calls, RuntimeFinish::LoaderProcessExit(code));
    HleResult::Retn(0)
}

impl Hle {
    pub(crate) fn thread_start_thunk(&self) -> u32 {
        self.thread_start_thunk
    }
    pub(crate) fn default_thread_stack(&self) -> u32 {
        self.loader.default_stack
    }
}

fn load_library_runtime(
    emu: &mut Emulator,
    name: VfsResult<String>,
    flags: u32,
    arg_bytes: u32,
) -> Option<HleWaitState> {
    let name = match name {
        Ok(name) => name,
        Err(error) => {
            return_file_result(emu, Err(error), 0);
            return None;
        }
    };
    if let Some(wait) = loader_enter(emu) {
        return Some(wait);
    }
    let handle = load_library_common(emu, &name);
    ret(emu, handle);
    if handle == 0 || !emu.hle.module_images.contains_key(&handle) {
        loader_leave(emu);
        return None;
    }
    if flags & 0x62 != 0 {
        // LOAD_LIBRARY_AS_DATAFILE / IMAGE_RESOURCE / DATAFILE_EXCLUSIVE
        if !emu
            .hle
            .loader
            .modules
            .iter()
            .any(|module| module.base == handle)
        {
            emu.hle.loader.resource_only.insert(handle);
        }
        loader_leave(emu);
        return None;
    }
    emu.hle.loader.resource_only.remove(&handle);
    register_loader_modules(emu).hle();
    if emu
        .hle
        .loader
        .modules
        .iter()
        .any(|module| module.base == handle && module.failed)
    {
        emu.hle.last_error = 1114;
        ret(emu, 0);
        loader_leave(emu);
        return None;
    }
    // A dynamically loaded TLS image extends every existing thread's vector.
    // DLL_THREAD_ATTACH is reserved for subsequently created threads.
    for index in 0..emu.hle_tasks.len() {
        if emu.hle_tasks[index].exit_code.is_none() {
            emu.with_thread_context(index, initialize_thread_static_tls)
                .hle();
        }
    }
    let calls = process_attach_calls(emu);
    if calls.is_empty() {
        loader_leave(emu);
    } else {
        emu.complete_current_wait(handle, arg_bytes, "LoadLibrary callbacks")
            .hle();
        start_runtime_callbacks(emu, calls, RuntimeFinish::LoaderResume { library: true });
    }
    None
}
