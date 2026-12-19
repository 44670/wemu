// USER queues and sent-message continuations belong to guest threads. Posted
// records keep their owner while the existing input/app priority is preserved.
struct ThreadMessages {
    changed: u32,
    mask: u32,
    all_input: bool,
    event: ObjectRef,
}

impl Default for ThreadMessages {
    fn default() -> Self {
        Self {
            changed: 0,
            mask: 0,
            all_input: false,
            event: KernelObject::new(ObjectKind::Event {
                manual: true,
                signaled: false,
            }),
        }
    }
}

#[derive(Default)]
struct SentMessages {
    next_id: u64,
    pending: std::collections::BTreeMap<u64, SentMessage>,
    incoming: std::collections::BTreeMap<u32, std::collections::VecDeque<u64>>,
}

struct SentMessage {
    sender: usize,
    receiver: u32,
    message: Message,
    wide: bool,
    result: Option<u32>,
    error: Option<u32>,
}

#[derive(Clone)]
struct SentMessageFrame {
    id: u64,
    cpu: crate::cpu::Cpu,
    wait: HleWaitState,
}

fn message_queue_bits(message: Message) -> u32 {
    match message.msg {
        0x0100..=0x0109 => 0x0001, // QS_KEY
        0x0200 => 0x0002,          // QS_MOUSEMOVE
        0x0201..=0x020e => 0x0004, // QS_MOUSEBUTTON
        0x0113 => 0x0010,          // QS_TIMER
        0x000f => 0x0020,          // QS_PAINT
        _ => 0x0108,               // QS_POSTMESSAGE | QS_ALLPOSTMESSAGE
    }
}

impl Hle {
    pub(crate) fn activate_thread_messages(&mut self, thread: u32) {
        if thread == self.active_thread_id {
            return;
        }
        if let Some(queue) = self.active_thread_messages.take() {
            let previous = self.thread_messages.insert(self.active_thread_id, queue);
            debug_assert!(previous.is_none(), "active queue has no inactive copy");
        }
        self.active_thread_messages = self.thread_messages.remove(&thread);
        self.active_thread_id = thread;
    }

    fn message_queue(&self, thread: u32) -> Option<&ThreadMessages> {
        if thread == self.active_thread_id {
            self.active_thread_messages.as_ref()
        } else {
            self.thread_messages.get(&thread)
        }
    }

    fn ensure_message_queue(&mut self, thread: u32) -> &mut ThreadMessages {
        if thread == self.active_thread_id {
            self.active_thread_messages.get_or_insert_with(ThreadMessages::default)
        } else {
            self.thread_messages.entry(thread).or_default()
        }
    }

    fn message_thread(&self, message: Message) -> u32 {
        if message.thread != 0 {
            message.thread
        } else {
            self.window(message.hwnd).map_or(1, |window| window.thread)
        }
    }

    fn thread_queue_bits(&self, thread: u32) -> u32 {
        let posted = self
            .input_messages
            .iter()
            .chain(&self.app_messages)
            .filter(|message| self.message_thread(**message) == thread)
            .fold(0, |bits, message| bits | message_queue_bits(*message));
        posted
            | if self.has_sent_message(thread) {
                0x0040
            } else {
                0
            }
    }

    fn acknowledge_message_queue(&mut self, mask: u32) {
        let thread = self.active_thread_id;
        let queue = self.ensure_message_queue(thread);
        // Repeated empty polls cannot change a new-input wait. An all-input
        // wait may still need its event refreshed as old messages are removed.
        if queue.changed & mask == 0 && !queue.all_input {
            return;
        }
        queue.changed &= !mask;
        let waiting = queue.event.borrow().has_waiters();
        if waiting {
            self.message_changes.insert(thread);
        }
    }

    fn message_wait_event(&mut self, mask: u32, all_input: bool) -> ObjectRef {
        let thread = self.active_thread_id;
        let state = self.ensure_message_queue(thread);
        state.mask = mask;
        state.all_input = all_input;
        self.refresh_message_event(thread)
    }

    fn refresh_message_event(&mut self, thread: u32) -> ObjectRef {
        let unread = self.thread_queue_bits(thread);
        let state = self.ensure_message_queue(thread);
        let bits = if state.all_input {
            unread
        } else {
            state.changed
        };
        state.event.borrow_mut().kind = ObjectKind::Event {
            manual: true,
            signaled: bits & state.mask != 0,
        };
        state.event.clone()
    }

    pub(crate) fn changed_message_events(&mut self) -> Vec<ObjectRef> {
        // This service runs at every HLE/batch border. Most borders have no
        // queued wake work; avoid constructing a consuming BTree iterator there.
        if self.message_changes.is_empty() {
            return Vec::new();
        }
        let changed = std::mem::take(&mut self.message_changes);
        changed
            .into_iter()
            .map(|thread| self.refresh_message_event(thread))
            .collect()
    }

    pub(crate) fn has_sent_message(&self, thread: u32) -> bool {
        self.sent_messages
            .incoming
            .get(&thread)
            .is_some_and(|queue| !queue.is_empty())
    }

    pub(crate) fn has_new_thread_messages(&self, thread: u32) -> bool {
        self.message_queue(thread)
            .is_some_and(|state| state.changed != 0)
    }

    pub(crate) fn next_thread_message_timer_ms(
        &self,
        thread: u32,
        filter: MessageFilter,
    ) -> Option<u64> {
        self.timers
            .iter()
            .filter(|timer| {
                let message = Message {
                    thread,
                    hwnd: timer.hwnd,
                    msg: 0x0113,
                    wparam: timer.id,
                    lparam: timer.proc,
                };
                timer.thread == thread
                    && self.message_matches_filter(message, filter)
                    && !self.app_messages.iter().any(|queued| {
                        self.message_thread(*queued) == thread
                            && queued.hwnd == timer.hwnd
                            && queued.msg == 0x0113
                            && queued.wparam == timer.id
                    })
            })
            .map(|timer| timer.next_ms)
            .min()
    }

    pub(crate) fn object_message_timer_ms(&self, thread: u32, wait: u64) -> Option<u64> {
        let queue = self.message_queue(thread)?;
        let event = queue.event.borrow();
        // Only a registered MsgWait that still needs timer input can wake here.
        // A pending WM_TIMER is coalesced, so it cannot supply another change.
        if queue.mask & 0x0010 == 0
            || !event.has_waiter(wait)
            || matches!(event.kind, ObjectKind::Event { signaled: true, .. })
        {
            return None;
        }
        self.next_thread_message_timer_ms(thread, MessageFilter::any())
    }
}

// DWORD GetQueueStatus(UINT flags)
// Return present/changed input bits for this thread, clearing queried change bits.
fn hle_get_queue_status(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    let flags = arg(emu, 0);
    if flags & !0x1dff != 0 {
        emu.hle.last_error = 87;
        ret(emu, 0);
    } else {
        let thread = emu.current_thread_id();
        let present = emu.hle.thread_queue_bits(thread);
        let changed = emu.hle.ensure_message_queue(thread).changed;
        emu.hle.acknowledge_message_queue(flags);
        ret(emu, ((present & flags) << 16) | (changed & flags));
    }
    HleResult::Retn(4)
}

fn message_object_wait(
    emu: &mut Emulator,
    count: u32,
    handles: u32,
    timeout: u32,
    mask: u32,
    flags: u32,
) -> HleResult {
    let result = (|| -> VfsResult<Option<HleWaitState>> {
        if flags & 2 != 0 {
            return Err(120);
        } // MWMO_ALERTABLE requires APC delivery.
        if count > 63 || flags & !5 != 0 || mask & !0x1dff != 0 {
            return Err(87);
        }
        let all = flags & 1 != 0;
        let handles = if count == 0 {
            Vec::new()
        } else {
            read_wait_handles(emu, count, handles)?
        };
        let mut objects = Vec::with_capacity(handles.len() + 1);
        for (index, handle) in handles.iter().copied().enumerate() {
            let object = kernel_handle(emu, handle)?;
            if handles[..index].contains(&handle)
                || (all && objects.iter().any(|other| Rc::ptr_eq(other, &object)))
            {
                return Err(87);
            }
            objects.push(object);
        }
        objects.push(emu.hle.message_wait_event(mask, flags & 4 != 0));
        if let Some(value) = emu.acquire_kernel_objects(emu.current_thread_id(), &objects, all) {
            ret(emu, value);
            Ok(None)
        } else if timeout == 0 {
            ret(emu, 258);
            Ok(None)
        } else {
            flush_gdi_present_if_pending(emu).hle();
            Ok(Some(emu.register_kernel_wait(objects, all, timeout, 20)))
        }
    })();
    match result {
        Ok(Some(wait)) => HleResult::Wait(wait),
        Ok(None) => HleResult::Retn(20),
        Err(error) => {
            emu.hle.last_error = error;
            ret(emu, u32::MAX);
            HleResult::Retn(20)
        }
    }
}

// DWORD MsgWaitForMultipleObjects(DWORD count, const HANDLE *handles, BOOL all, DWORD timeout, DWORD mask)
// Wait atomically for shared objects and newly queued input belonging to this thread.
fn hle_msg_wait_for_multiple_objects(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    message_object_wait(
        emu,
        arg(emu, 0),
        arg(emu, 1),
        arg(emu, 3),
        arg(emu, 4),
        (arg(emu, 2) != 0) as u32,
    )
}

// DWORD MsgWaitForMultipleObjectsEx(DWORD count, const HANDLE *handles, DWORD timeout, DWORD mask, DWORD flags)
// Support non-alertable wait-any/all and MWMO_INPUTAVAILABLE without consuming messages.
fn hle_msg_wait_for_multiple_objects_ex(emu: &mut Emulator, _: &HleEntry) -> HleResult {
    message_object_wait(
        emu,
        arg(emu, 0),
        arg(emu, 1),
        arg(emu, 2),
        arg(emu, 3),
        arg(emu, 4),
    )
}

// A same-thread send tail-calls the WndProc with the API's identical four-word
// stdcall frame. A cross-thread send parks that frame until its owner replies.
fn send_guest_message(emu: &mut Emulator, entry: &HleEntry, wide: bool) -> Option<HleResult> {
    let hwnd = arg(emu, 0);
    let Some(window) = emu.hle.window(hwnd) else {
        emu.hle.last_error = if hwnd == 0xffff { 120 } else { 1400 };
        ret(emu, 0);
        return Some(HleResult::Retn(16));
    };
    let owner = window.thread;
    let proc = window.proc;
    // A retained presentation snapshot is not a live message recipient after
    // its guest thread exits; never park a sender on that stale HWND owner.
    if !emu
        .thread_index(owner)
        .is_some_and(|index| emu.hle_tasks[index].exit_code.is_none())
    {
        emu.hle.last_error = 1400;
        ret(emu, 0);
        return Some(HleResult::Retn(16));
    }
    if owner != emu.current_thread_id() {
        let message = Message {
            thread: owner,
            hwnd,
            msg: arg(emu, 1),
            wparam: arg(emu, 2),
            lparam: arg(emu, 3),
        };
        let sent = &mut emu.hle.sent_messages;
        sent.next_id = sent
            .next_id
            .checked_add(1)
            .expect("sent-message ID exhausted");
        let id = sent.next_id;
        sent.pending.insert(
            id,
            SentMessage {
                sender: emu.current_hle_task,
                receiver: owner,
                message,
                wide,
                result: None,
                error: None,
            },
        );
        sent.incoming.entry(owner).or_default().push_back(id);
        let queue = emu.hle.ensure_message_queue(owner);
        queue.changed |= 0x0040;
        let waiting = queue.event.borrow().has_waiters();
        if waiting {
            emu.hle.message_changes.insert(owner);
        }
        return Some(HleResult::Wait(HleWaitState::SentMessage { id }));
    }
    if proc != 0 && !is_default_window_proc_thunk(emu, proc) {
        let esp = emu.cpu.reg(Reg::Esp);
        let ret_addr = emu.memory.read_u32(esp).hle();
        emu.cpu
            .debug_replace_top_call(entry.addr, proc, ret_addr, esp + 4, esp)
            .hle();
        emu.cpu.eip = proc;
        return Some(HleResult::Retn(16));
    }
    None
}

fn is_default_window_proc_thunk(emu: &Emulator, proc: u32) -> bool {
    emu.hle
        .entry_at(proc)
        .is_some_and(|entry| matches!(entry.name, "DefWindowProcA" | "DefWindowProcW"))
}

// Delivery is allowed only at a USER retrieval boundary, or while blocked in
// retrieval/SendMessage. Ordinary object and VFS waits stay non-alertable.
fn service_current_sent_message(emu: &mut Emulator) -> bool {
    if emu.hle.sent_messages.incoming.is_empty() {
        return false;
    }
    deliver_current_sent_message(emu)
}

fn deliver_current_sent_message(emu: &mut Emulator) -> bool {
    let thread = emu.current_thread_id();
    let Some(id) = emu
        .hle
        .sent_messages
        .incoming
        .get_mut(&thread)
        .and_then(|queue| queue.pop_front())
    else {
        return false;
    };
    let Some(request) = emu.hle.sent_messages.pending.get(&id) else {
        return service_current_sent_message(emu);
    };
    let message = request.message;
    let wide = request.wide;
    let frame = SentMessageFrame {
        id,
        cpu: emu.cpu.clone(),
        wait: emu.hle_tasks[emu.current_hle_task].wait,
    };
    let entry = emu.hle.resolve_import(
        "user32.dll",
        if wide { "SendMessageW" } else { "SendMessageA" },
    );
    let ret_addr = emu.hle.async_return_thunk();
    let esp = emu
        .cpu
        .reg(Reg::Esp)
        .checked_sub(20)
        .expect("sent-message callback stack underflow");
    for (index, value) in [
        ret_addr,
        message.hwnd,
        message.msg,
        message.wparam,
        message.lparam,
    ]
    .into_iter()
    .enumerate()
    {
        emu.memory
            .write_u32_checked(esp + index as u32 * 4, value)
            .hle();
    }
    emu.cpu
        .debug_push_synthetic_call(emu.cpu.eip, entry, ret_addr, esp + 4, esp)
        .hle();
    emu.cpu.set_reg(Reg::Esp, esp);
    emu.cpu.eip = entry;
    emu.hle.hle_callback_stack.push(HleCallbackFrame {
        return_value: 0,
        continuation: Some(HleCallbackContinuation::SentMessage(Box::new(frame))),
    });
    emu.hle_tasks[emu.current_hle_task].wait = HleWaitState::Ready;
    true
}

fn finish_sent_message(emu: &mut Emulator, frame: SentMessageFrame) {
    if let Some(request) = emu.hle.sent_messages.pending.get_mut(&frame.id) {
        request.result = Some(emu.cpu.reg(Reg::Eax));
    }
    emu.cpu = frame.cpu;
    emu.hle_tasks[emu.current_hle_task].wait = frame.wait;
}

pub(crate) fn service_sent_messages(emu: &mut Emulator) {
    if emu.hle.sent_messages.pending.is_empty() && emu.hle.sent_messages.incoming.is_empty() {
        return;
    }
    // Completions may arrive while a sender is executing an incoming nested
    // callback. Keep the reply until that sender restores the matching wait.
    let completed: Vec<_> = emu.hle.sent_messages.pending.iter().filter_map(|(&id, request)| {
        request.result.filter(|_| matches!(emu.hle_tasks[request.sender].wait, HleWaitState::SentMessage { id: active } if active == id))
            .map(|value| (id, request.sender, value, request.error))
    }).collect();
    for (id, sender, value, error) in completed {
        emu.hle.sent_messages.pending.remove(&id);
        emu.with_thread_context(sender, |emu| {
            if let Some(error) = error {
                emu.hle.last_error = error;
            }
            emu.complete_current_wait(value, 16, "sent-message")
        })
        .hle();
        emu.enqueue_ready_thread(sender);
    }
    let receivers: Vec<_> = emu
        .hle
        .sent_messages
        .incoming
        .iter()
        .filter_map(|(&thread, queue)| (!queue.is_empty()).then_some(thread))
        .collect();
    for thread in receivers {
        let Some(index) = emu.thread_index(thread) else {
            continue;
        };
        if emu.hle_tasks[index].exit_code.is_none()
            && matches!(
                emu.hle_tasks[index].wait,
                HleWaitState::Message { .. } | HleWaitState::SentMessage { .. }
            )
        {
            emu.with_thread_context(index, service_current_sent_message);
            emu.enqueue_ready_thread(index);
        }
    }
}

pub(crate) fn exit_thread_messages(emu: &mut Emulator) {
    let thread = emu.current_thread_id();
    let sender = emu.current_hle_task;
    emu.hle
        .sent_messages
        .pending
        .retain(|_, request| request.sender != sender);
    for request in emu
        .hle
        .sent_messages
        .pending
        .values_mut()
        .filter(|request| request.receiver == thread)
    {
        request.result = Some(0);
        request.error = Some(1400);
    }
    emu.hle.sent_messages.incoming.remove(&thread);
    // Resolve ownership from retained HWND metadata; neither queued work nor
    // periodic timer messages should outlive its owning execution context.
    let windows = &emu.hle.windows;
    let owned = |message: &Message| {
        if message.thread != 0 {
            message.thread == thread
        } else {
            windows
                .get(&message.hwnd)
                .map_or(thread == 1, |window| window.thread == thread)
        }
    };
    emu.hle.input_messages.retain(|message| !owned(message));
    emu.hle.app_messages.retain(|message| !owned(message));
    emu.hle.timers.retain(|timer| timer.thread != thread);
    emu.hle.mm_timers.retain(|timer| timer.thread != thread);
    emu.hle.active_thread_messages = None;
    emu.hle.message_changes.remove(&thread);
}
