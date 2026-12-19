// A thread handle identifies a thread object; closing an alias does not stop
// its guest execution. Pseudo handles resolve in the current guest context.
fn thread_id_for_handle(emu: &Emulator, handle: u32) -> Option<u32> {
    if handle == 0xffff_fffe {
        return Some(emu.current_thread_id());
    }
    let index = handle.checked_sub(0x100)? as usize;
    let Handle::Kernel(object) = emu.hle.handles.get(index)?.as_ref()? else {
        return None;
    };
    let ObjectKind::Thread { id, .. } = object.borrow().kind else {
        return None;
    };
    Some(id)
}

// void wemu!__thread_return(void), with the ThreadProc result in EAX.
// Complete the same lifecycle as ExitThread after the guest procedure returns.
fn hle_thread_return(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let code = emu.cpu.reg(Reg::Eax);
    begin_thread_exit(emu, code);
    HleResult::Retn(0)
}

// void wemu!__crt_thread_return(void)
// A cdecl void thread procedure returns through _endthread with exit code zero.
fn hle_crt_thread_return(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    begin_thread_exit(emu, 0);
    HleResult::Retn(0)
}

#[derive(Clone)]
struct RuntimeCall {
    entry: u32,
    arguments: Vec<u32>,
    process_attach: Option<u32>,
}

impl RuntimeCall {
    fn new(entry: u32, arguments: Vec<u32>) -> Self {
        Self {
            entry,
            arguments,
            process_attach: None,
        }
    }
}

#[derive(Clone, Copy)]
enum RuntimeFinish {
    Resume,
    ThreadDetach(u32),
    ProcessDetach(u32),
    LoaderResume { library: bool },
    LoaderThreadExit(u32),
    LoaderProcessExit(u32),
}

#[derive(Clone)]
struct RuntimeCallbacks {
    resume_cpu: crate::cpu::Cpu,
    calls: std::collections::VecDeque<RuntimeCall>,
    finish: RuntimeFinish,
    pending_attach: Option<u32>,
}

// Runtime callbacks use the same LIFO continuation stack as USER callbacks.
// A callback may yield, wait or enter a nested callback before returning here.
fn start_runtime_callbacks(emu: &mut Emulator, calls: Vec<RuntimeCall>, finish: RuntimeFinish) {
    let callbacks = RuntimeCallbacks {
        resume_cpu: emu.cpu.clone(),
        calls: calls.into(),
        finish,
        pending_attach: None,
    };
    resume_runtime_callbacks(emu, callbacks);
}

fn resume_runtime_callbacks(emu: &mut Emulator, mut callbacks: RuntimeCallbacks) {
    if let Some(module) = callbacks.pending_attach.take() {
        let success = emu.cpu.reg(Reg::Eax) != 0;
        let state = emu
            .hle
            .loader
            .modules
            .iter_mut()
            .find(|state| state.base == module)
            .expect("initializing module exists");
        state.attached = success;
        state.failed = !success;
        state.initializing = false;
        if !success {
            assert!(
                matches!(
                    callbacks.finish,
                    RuntimeFinish::LoaderResume { library: true }
                ),
                "DllMain rejected process initialization for {module:08x}"
            );
            callbacks.calls.clear();
            for pending in &mut emu.hle.loader.modules {
                pending.initializing = false;
            }
            callbacks.resume_cpu.set_reg(Reg::Eax, 0);
            emu.hle.last_error = 1114;
        }
    }
    emu.cpu = callbacks.resume_cpu.clone();
    if let Some(call) = callbacks.calls.pop_front() {
        callbacks.pending_attach = call.process_attach;
        let return_thunk = emu.hle.async_return_thunk();
        let esp = emu
            .cpu
            .reg(Reg::Esp)
            .checked_sub(4 + call.arguments.len() as u32 * 4)
            .expect("callback stack underflow");
        emu.memory.write_u32_checked(esp, return_thunk).hle();
        for (index, value) in call.arguments.iter().copied().enumerate() {
            emu.memory
                .write_u32_checked(esp + 4 + index as u32 * 4, value)
                .hle();
        }
        emu.cpu
            .debug_push_synthetic_call(emu.cpu.eip, call.entry, return_thunk, esp + 4, esp)
            .hle();
        emu.cpu.set_reg(Reg::Esp, esp);
        emu.cpu.eip = call.entry;
        emu.hle.hle_callback_stack.push(HleCallbackFrame {
            return_value: 0,
            continuation: Some(HleCallbackContinuation::Runtime(Box::new(callbacks))),
        });
    } else {
        match callbacks.finish {
            RuntimeFinish::Resume => {}
            RuntimeFinish::ThreadDetach(code) => {
                emu.hle_tasks[emu.current_hle_task].exit_pending = code;
                emu.cpu.eip = emu.hle.thread_detach_thunk;
            }
            RuntimeFinish::ProcessDetach(code) => {
                emu.hle.loader.process_exit = Some(code);
                emu.cpu.eip = emu.hle.process_detach_thunk;
            }
            RuntimeFinish::LoaderResume { .. } => loader_leave(emu),
            RuntimeFinish::LoaderThreadExit(code) | RuntimeFinish::LoaderProcessExit(code) => {
                loader_leave(emu);
                emu.exit_current_guest_thread(code).hle();
            }
        }
    }
}

fn begin_thread_exit(emu: &mut Emulator, code: u32) {
    if emu.hle_tasks[emu.current_hle_task].exiting {
        emu.exit_current_guest_thread(code).hle();
        return;
    }
    if emu
        .hle_tasks
        .iter()
        .filter(|thread| thread.exit_code.is_none())
        .count()
        == 1
    {
        begin_process_exit(emu, code);
        return;
    }
    emu.hle_tasks[emu.current_hle_task].exiting = true;
    let calls = take_fls_cleanup_calls(emu);
    start_runtime_callbacks(emu, calls, RuntimeFinish::ThreadDetach(code));
}

fn take_fls_cleanup_calls(emu: &mut Emulator) -> Vec<RuntimeCall> {
    let mut calls = Vec::new();
    for (index, value) in emu.hle.fls_slots.iter_mut().enumerate() {
        let value = std::mem::take(value);
        if value != 0 {
            if let Some(Some(callback)) = emu.hle.fls_callbacks.get(index) {
                if *callback != 0 {
                    calls.push(RuntimeCall::new(*callback, vec![value]));
                }
            }
        }
    }
    calls
}

impl Hle {
    pub(crate) fn close_thread_auto_handle(&mut self, handle: u32, object: &ObjectRef) {
        // An incorrectly closed _beginthread handle might already be reused.
        // Never close another object's slot during the eventual thread exit.
        if matches!(self.handle_mut(handle), Some(Handle::Kernel(alias)) if Rc::ptr_eq(alias, object))
        {
            self.close_handle(handle);
        }
    }

    pub(crate) fn free_current_thread_allocations(&mut self, memory: &mut Memory) -> Result<()> {
        for pointer in [
            std::mem::take(&mut self.crt_thread_data),
            std::mem::take(&mut self.winsock_inet_ntoa_buffer),
        ] {
            if pointer != 0 {
                self.free_alloc(memory, pointer)?;
            }
        }
        self.hle_callback_stack.clear();
        self.fls_slots.clear();
        Ok(())
    }
}

fn create_thread_handle(
    emu: &mut Emulator,
    start: u32,
    parameter: u32,
    stack_size: u32,
    flags: u32,
    tid_out: u32,
    cdecl: bool,
) -> VfsResult<u32> {
    if emu.hle.loader.process_exit.is_some() {
        return Err(5);
    }
    if flags & !0x0001_0004 != 0 {
        return Err(87);
    }
    if tid_out != 0 {
        emu.memory
            .check_range(tid_out, 4, "write")
            .map_err(|_| ERROR_NOACCESS)?;
    }
    let return_thunk = if cdecl {
        emu.hle.crt_thread_return_thunk
    } else {
        emu.hle.thread_return_thunk
    };
    let stack_size = if flags & 0x10000 == 0 {
        stack_size.max(emu.hle.default_thread_stack())
    } else if stack_size == 0 {
        emu.hle.default_thread_stack()
    } else {
        stack_size
    };
    let stack_size = stack_size
        .checked_add(0xffff)
        .map(|size| size & !0xffff)
        .ok_or(8u32)?;
    let id = emu
        .create_guest_thread(start, parameter, stack_size, flags & 4 != 0, return_thunk)
        .map_err(|_| 8u32)?;
    let index = emu.thread_index(id).expect("created thread exists");
    if tid_out != 0 {
        emu.memory
            .write_u32_checked(tid_out, id)
            .map_err(|_| ERROR_NOACCESS)?;
    }
    let handle = emu
        .hle
        .alloc_handle(Handle::Kernel(emu.hle_tasks[index].object.clone()));
    if cdecl {
        emu.hle_tasks[index].auto_close_handle = handle;
    }
    Ok(handle)
}

fn crt_thread_data(emu: &mut Emulator) -> u32 {
    if emu.hle.crt_thread_data == 0 {
        emu.hle.crt_thread_data = emu
            .hle
            .alloc_private(&mut emu.memory, 8, PagePerm::READ | PagePerm::WRITE)
            .hle();
    }
    emu.hle.crt_thread_data
}

fn return_crt_thread_result(emu: &mut Emulator, result: VfsResult<u32>, failure: u32) {
    if let Err(error) = result {
        let data = crt_thread_data(emu);
        emu.memory
            .write_u32(data, if error == 8 { 11 } else { 22 })
            .hle(); // EAGAIN / EINVAL
        emu.memory.write_u32(data + 4, error).hle();
    }
    return_file_result(emu, result, failure);
}

// uintptr_t __cdecl _beginthread(void (__cdecl *start)(void *), unsigned stack_size, void *argument)
// Start a cdecl void worker whose runtime closes the original handle on exit.
fn hle_crt_beginthread(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let start = arg(emu, 0);
    let result = if start == 0 {
        Err(87)
    } else {
        create_thread_handle(emu, start, arg(emu, 2), arg(emu, 1), 0, 0, true)
    };
    return_crt_thread_result(emu, result, u32::MAX);
    HleResult::Retn(0)
}

// uintptr_t __cdecl _beginthreadex(void *security, unsigned stack_size, unsigned (__stdcall *start)(void *), void *argument, unsigned flags, unsigned *id)
// Start a stdcall worker and retain its caller-owned handle after termination.
fn hle_crt_beginthreadex(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let start = arg(emu, 2);
    let result = if start == 0 {
        Err(87)
    } else {
        create_thread_handle(
            emu,
            start,
            arg(emu, 3),
            arg(emu, 1),
            arg(emu, 4),
            arg(emu, 5),
            false,
        )
    };
    return_crt_thread_result(emu, result, 0);
    HleResult::Retn(0)
}

// void __cdecl _endthread(void)
// Run the current thread's cleanup and finish a void CRT worker with code zero.
fn hle_crt_endthread(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    begin_thread_exit(emu, 0);
    HleResult::Retn(0)
}

// void __cdecl _endthreadex(unsigned code)
// Run thread cleanup and publish the supplied exit code to waiting handles.
fn hle_crt_endthreadex(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    begin_thread_exit(emu, arg(emu, 0));
    HleResult::Retn(0)
}

// int *__cdecl _errno(void)
// Return guest memory holding the calling thread's CRT errno.
fn hle_crt_errno(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let data = crt_thread_data(emu);
    ret(emu, data);
    HleResult::Retn(0)
}

// unsigned long *__cdecl __doserrno(void)
// Return the calling thread's CRT operating-system error slot.
fn hle_crt_doserrno(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let data = crt_thread_data(emu);
    ret(emu, data + 4);
    HleResult::Retn(0)
}

// void __cdecl _initterm(void (__cdecl **begin)(void), void (__cdecl **end)(void))
// Execute each non-null guest initializer before resuming the CRT startup code.
fn hle_crt_initterm(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let begin = arg(emu, 0);
    let end = arg(emu, 1);
    let result = (|| -> VfsResult<Vec<RuntimeCall>> {
        let length = end
            .checked_sub(begin)
            .filter(|length| length % 4 == 0)
            .ok_or(87u32)?;
        emu.memory
            .check_range(begin, length as usize, "read")
            .map_err(|_| ERROR_NOACCESS)?;
        let mut calls = Vec::new();
        for address in (begin..end).step_by(4) {
            let entry = emu.memory.read_u32(address).map_err(|_| ERROR_NOACCESS)?;
            if entry != 0 {
                calls.push(RuntimeCall::new(entry, Vec::new()));
            }
        }
        Ok(calls)
    })();
    match result {
        Ok(calls) if !calls.is_empty() => {
            emu.complete_current_wait(0, 0, "CRT initializers").hle();
            start_runtime_callbacks(emu, calls, RuntimeFinish::Resume);
        }
        Ok(_) => {}
        Err(error) => {
            emu.hle.last_error = error;
            ret(emu, 0);
        }
    }
    HleResult::Retn(0)
}

// DWORD ResumeThread(HANDLE thread)
// Decrement the suspend count and enqueue a newly runnable guest thread.
fn hle_resume_thread(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let index = thread_id_for_handle(emu, arg(emu, 0)).and_then(|id| emu.thread_index(id));
    let value = if let Some(index) = index.filter(|&index| emu.hle_tasks[index].exit_code.is_none())
    {
        let count = emu.hle_tasks[index].suspend_count;
        emu.hle_tasks[index].suspend_count = count.saturating_sub(1);
        emu.enqueue_ready_thread(index);
        count
    } else {
        emu.hle.last_error = 6; // ERROR_INVALID_HANDLE
        u32::MAX
    };
    ret(emu, value);
    HleResult::Retn(4)
}

// BOOL SwitchToThread(void)
// Request an explicit guest handoff and report whether another thread is ready.
fn hle_switch_to_thread(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let ready = emu.request_thread_yield();
    ret(emu, u32::from(ready));
    HleResult::Retn(0)
}
