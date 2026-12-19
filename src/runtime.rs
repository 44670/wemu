//! Guest thread contexts and scheduling, outside the ordinary CPU batch.
//!
//! The active CPU and HLE-local fields remain in the emulator's existing slots.
//! A non-current thread owns its saved context; the current thread has none.
//! Context transfers therefore move state instead of maintaining CPU mirrors.

#[cfg(target_os = "none")]
use crate::handheld::prelude::*;
use std::collections::VecDeque;

use crate::cpu::{Cpu, Reg};
use crate::hle::{HleThreadState, HleWaitState};
use crate::kernel::{KernelObject, ObjectKind, ObjectRef};
use crate::memory::PagePerm;
use crate::{Emulator, Result, StopReason};

pub(crate) const DEFAULT_THREAD_QUOTA: u64 = 1 << 24;

pub(crate) struct ThreadScheduler {
    ready: VecDeque<usize>,
    accounted_at: u64,
    remaining: u64,
    contended: bool,
    yield_requested: bool,
    pub(crate) quota: u64,
    pub(crate) fallback_count: u64,
    next_id: u32,
}

impl Default for ThreadScheduler {
    fn default() -> Self {
        Self {
            ready: VecDeque::new(),
            accounted_at: 0,
            remaining: DEFAULT_THREAD_QUOTA,
            contended: false,
            yield_requested: false,
            quota: DEFAULT_THREAD_QUOTA,
            fallback_count: 0,
            next_id: 2,
        }
    }
}

pub(crate) struct ThreadContext {
    cpu: Cpu,
    hle: HleThreadState,
}

pub struct GuestThread {
    pub id: u32,
    pub wait: HleWaitState,
    pub(crate) exit_code: Option<u32>,
    pub(crate) suspend_count: u32,
    pub(crate) object: ObjectRef,
    pub(crate) auto_close_handle: u32,
    pub(crate) exiting: bool,
    pub(crate) exit_pending: u32,
    pub(crate) start_entry: u32,
    pub(crate) static_tls_vector: u32,
    pub(crate) dynamic_tls_expansion: u32,
    pub(crate) static_tls_blocks: Vec<u32>,
    stack: u32,
    stack_size: u32,
    stack_private: bool,
    pub(crate) teb: u32,
    teb_private: bool,
    queued: bool,
    ready_since: u64,
    context: Option<ThreadContext>,
}

impl GuestThread {
    pub(crate) fn active(id: u32) -> Self {
        Self {
            id,
            wait: HleWaitState::Ready,
            exit_code: None,
            suspend_count: 0,
            object: KernelObject::new(ObjectKind::Thread {
                id,
                exit_code: None,
            }),
            auto_close_handle: 0,
            exiting: false,
            exit_pending: 0,
            start_entry: 0,
            static_tls_vector: 0,
            dynamic_tls_expansion: 0,
            static_tls_blocks: Vec::new(),
            stack: 0,
            stack_size: 0,
            stack_private: true,
            teb: 0,
            teb_private: true,
            queued: false,
            ready_since: 0,
            context: None,
        }
    }

    pub(crate) fn new(id: u32, cpu: Cpu) -> Self {
        Self {
            context: Some(ThreadContext {
                cpu,
                hle: HleThreadState::new(),
            }),
            ..Self::active(id)
        }
    }

    pub(crate) fn is_runnable(&self) -> bool {
        self.exit_code.is_none() && self.suspend_count == 0 && self.wait.is_ready()
    }
}

impl Emulator {
    pub(crate) fn current_thread_id(&self) -> u32 {
        self.hle_tasks[self.current_hle_task].id
    }

    pub(crate) fn read_current_teb_error(&mut self) -> Result<()> {
        let teb = self.hle_tasks[self.current_hle_task].teb;
        if teb != 0 {
            // The runtime owns this live TEB mapping. Scalar access retains
            // debug mapping assertions; this is not a guest-supplied buffer.
            self.hle.last_error = self.memory.read_u32(teb + 0x34)?;
        }
        Ok(())
    }

    pub(crate) fn write_current_teb_error(&mut self) -> Result<()> {
        let teb = self.hle_tasks[self.current_hle_task].teb;
        if teb != 0 {
            self.memory.write_u32(teb + 0x34, self.hle.last_error)?;
        }
        Ok(())
    }

    pub(crate) fn thread_index(&self, id: u32) -> Option<usize> {
        self.hle_tasks.iter().position(|thread| thread.id == id)
    }

    pub(crate) fn enqueue_ready_thread(&mut self, index: usize) {
        let thread = &mut self.hle_tasks[index];
        if index != self.current_hle_task && thread.is_runnable() && !thread.queued {
            thread.queued = true;
            thread.ready_since = self.insns;
            self.thread_scheduler.ready.push_back(index);
        }
    }

    pub(crate) fn request_thread_yield(&mut self) -> bool {
        let ready = self
            .thread_scheduler
            .ready
            .iter()
            .any(|&index| self.hle_tasks[index].is_runnable());
        self.thread_scheduler.yield_requested = ready;
        ready
    }

    /// Charge and select only at batch/HLE boundaries. Host returns preserve
    /// this state, so arbitrarily short frontend budgets cannot defeat a quota.
    pub(crate) fn schedule_ready_threads(&mut self) -> bool {
        // No context can change before another thread exists. The first peer
        // starts accounting in the uncontended branch below, at that boundary.
        if self.hle_tasks.len() == 1 {
            return false;
        }
        self.schedule_multiple_threads()
    }

    fn schedule_multiple_threads(&mut self) -> bool {
        let scheduler = &mut self.thread_scheduler;
        let retired = self.insns.saturating_sub(scheduler.accounted_at);
        scheduler.accounted_at = self.insns;
        if scheduler.contended {
            scheduler.remaining = scheduler.remaining.saturating_sub(retired);
        }
        // Stale queue entries arise when a ready thread is suspended or exits.
        scheduler.ready.retain(|&index| {
            let thread = &mut self.hle_tasks[index];
            if !thread.is_runnable() {
                thread.queued = false;
                false
            } else {
                true
            }
        });
        let has_peer = !scheduler.ready.is_empty();
        let runnable = self.hle_tasks[self.current_hle_task].is_runnable();
        let quota_expired = runnable && has_peer && scheduler.contended && scheduler.remaining == 0;
        let handoff = !runnable || scheduler.yield_requested || quota_expired;
        scheduler.yield_requested = false;
        if handoff && has_peer {
            let next = scheduler.ready.pop_front().expect("ready peer exists");
            self.hle_tasks[next].queued = false;
            if quota_expired {
                scheduler.fallback_count += 1;
                if scheduler.fallback_count <= 4 || scheduler.fallback_count.is_power_of_two() {
                    eprintln!(
                        "wemu thread quota: tid={} eip={:08x} quota={} ready_tid={} ready_insns={} fallbacks={}",
                        self.hle_tasks[self.current_hle_task].id,
                        self.cpu.eip,
                        scheduler.quota,
                        self.hle_tasks[next].id,
                        self.insns.saturating_sub(self.hle_tasks[next].ready_since),
                        scheduler.fallback_count,
                    );
                }
            }
            let previous = self.current_hle_task;
            self.activate_thread_context(next);
            if self.hle_tasks[previous].exit_code.is_some() {
                // Exit queries live in the kernel object. Once cleanup and its
                // completion notifications finish, discard the obsolete frame.
                self.hle_tasks[previous].context = Some(ThreadContext {
                    cpu: Cpu::new(),
                    hle: HleThreadState::new(),
                });
            }
            self.enqueue_ready_thread(previous);
            self.thread_scheduler.remaining = self.thread_scheduler.quota.max(1);
            self.thread_scheduler.contended = !self.thread_scheduler.ready.is_empty();
            return true;
        }
        if !has_peer || !scheduler.contended {
            scheduler.remaining = scheduler.quota.max(1);
        }
        scheduler.contended = has_peer && runnable;
        false
    }

    pub(crate) fn thread_batch_end(&self, end: u64) -> u64 {
        if self.thread_scheduler.contended {
            end.min(self.insns.saturating_add(self.thread_scheduler.remaining))
        } else {
            end
        }
    }

    pub(crate) fn create_guest_thread(
        &mut self,
        entry: u32,
        parameter: u32,
        stack_size: u32,
        suspended: bool,
        return_thunk: u32,
    ) -> Result<u32> {
        let stack_size = if stack_size == 0 {
            self.hle.default_thread_stack()
        } else {
            stack_size.max(0x1000)
        };
        let stack = self.hle.alloc_private(
            &mut self.memory,
            stack_size,
            PagePerm::READ | PagePerm::WRITE,
        )?;
        let teb =
            match self
                .hle
                .alloc_private(&mut self.memory, 0x1000, PagePerm::READ | PagePerm::WRITE)
            {
                Ok(teb) => teb,
                Err(error) => {
                    self.hle.free_alloc(&mut self.memory, stack)?;
                    return Err(error);
                }
            };
        let id = self.thread_scheduler.next_id;
        self.thread_scheduler.next_id = id.checked_add(1).expect("guest thread ID exhausted");
        let top = stack
            .checked_add(stack_size)
            .expect("allocated stack fits guest addresses")
            & !15;
        self.memory.write_u32(teb, u32::MAX)?;
        self.memory.write_u32(teb + 4, top)?;
        self.memory.write_u32(teb + 8, stack)?;
        self.memory.write_u32(teb + 0x18, teb)?;
        self.memory.write_u32(teb + 0x20, 1)?;
        self.memory.write_u32(teb + 0x24, id)?;
        self.memory.write_u32(teb + 0x30, self.process_peb_base)?;
        let esp = top - 16;
        self.memory.write_u32(esp, return_thunk)?;
        self.memory.write_u32(esp + 4, parameter)?;
        let mut cpu = Cpu::new();
        cpu.eip = self.hle.thread_start_thunk();
        cpu.set_reg(Reg::Esp, esp);
        cpu.set_segment_base(4, teb);
        cpu.debug_push_synthetic_call(return_thunk, entry, return_thunk, esp + 4, esp)?;
        let mut thread = GuestThread::new(id, cpu);
        thread.start_entry = entry;
        thread.stack = stack;
        thread.stack_size = stack_size;
        thread.teb = teb;
        thread.suspend_count = u32::from(suspended);
        let index = if let Some(index) = self
            .hle_tasks
            .iter()
            .enumerate()
            .position(|(index, old)| index != self.current_hle_task && old.exit_code.is_some())
        {
            self.thread_scheduler
                .ready
                .retain(|&queued| queued != index);
            self.hle_tasks[index] = thread;
            index
        } else {
            self.hle_tasks.push(thread);
            self.hle_tasks.len() - 1
        };
        if let Err(error) =
            self.with_thread_context(index, crate::hle::initialize_thread_static_tls)
        {
            // No handle or thread ID output has escaped yet. Failed TLS/stack
            // preparation releases every partial allocation without callbacks.
            self.with_thread_context(index, |emu| emu.exit_current_guest_thread(1))?;
            return Err(error);
        }
        self.enqueue_ready_thread(index);
        Ok(id)
    }

    pub(crate) fn exit_current_guest_thread(&mut self, code: u32) -> Result<()> {
        crate::hle::exit_thread_messages(self);
        let wait = self.hle_tasks[self.current_hle_task].wait;
        self.cancel_kernel_wait(wait);
        match wait {
            HleWaitState::VfsRead { request_id, .. }
            | HleWaitState::VfsWrite { request_id, .. }
            | HleWaitState::VfsMutation { request_id, .. } => {
                self.vfs_waiters.remove(&request_id);
                if let Some(idle) = self.hle.cancel_vfs_request(request_id) {
                    self.notify_kernel_object(&idle)?;
                }
            }
            _ => {}
        }
        let thread = &mut self.hle_tasks[self.current_hle_task];
        thread.exit_code = Some(code);
        thread.wait = HleWaitState::Ready;
        let stack = std::mem::take(&mut thread.stack);
        let teb = std::mem::take(&mut thread.teb);
        let stack_size = thread.stack_size;
        let stack_private = thread.stack_private;
        let teb_private = thread.teb_private;
        let auto_close = std::mem::take(&mut thread.auto_close_handle);
        let tls_vector = std::mem::take(&mut thread.static_tls_vector);
        let tls_expansion = std::mem::take(&mut thread.dynamic_tls_expansion);
        let tls_blocks = std::mem::take(&mut thread.static_tls_blocks);
        let object = thread.object.clone();
        let id = thread.id;
        object.borrow_mut().kind = ObjectKind::Thread {
            id,
            exit_code: Some(code),
        };
        self.abandon_thread_mutexes(id)?;
        self.notify_kernel_object(&object)?;
        if auto_close != 0 {
            self.hle.close_thread_auto_handle(auto_close, &object);
        }
        self.hle.free_current_thread_allocations(&mut self.memory)?;
        for block in tls_blocks
            .into_iter()
            .chain(std::iter::once(tls_vector))
            .chain(std::iter::once(tls_expansion))
            .filter(|block| *block != 0)
        {
            self.hle.free_alloc(&mut self.memory, block)?;
        }
        if stack != 0 {
            if stack_private {
                self.hle.free_alloc(&mut self.memory, stack)?;
            } else {
                self.memory.unmap(stack, stack_size)?;
            }
        }
        if teb != 0 {
            if teb_private {
                self.hle.free_alloc(&mut self.memory, teb)?;
            } else {
                self.memory.unmap(teb, 0x1000)?;
            }
        }
        if self
            .hle_tasks
            .iter()
            .all(|thread| thread.exit_code.is_some())
        {
            self.stopped = Some(StopReason::ExitProcess(code));
        }
        Ok(())
    }

    pub(crate) fn register_main_thread_memory(&mut self, stack: u32, stack_size: u32, teb: u32) {
        let thread = &mut self.hle_tasks[self.current_hle_task];
        thread.stack = stack;
        thread.stack_size = stack_size;
        thread.stack_private = false;
        thread.teb = teb;
        thread.teb_private = cfg!(target_arch = "wasm32");
    }

    /// Transfer the authoritative context without changing scheduling policy.
    /// Completion handlers also use this to write the owning thread's state.
    pub(crate) fn activate_thread_context(&mut self, index: usize) {
        if index == self.current_hle_task {
            return;
        }
        let mut context = self.hle_tasks[index]
            .context
            .take()
            .expect("non-current guest thread must own its saved context");
        debug_assert!(self.hle_tasks[self.current_hle_task].context.is_none());
        std::mem::swap(&mut self.cpu, &mut context.cpu);
        self.hle.swap_thread_state(&mut context.hle);
        self.hle_tasks[self.current_hle_task].context = Some(context);
        self.current_hle_task = index;
        self.hle.activate_thread_messages(self.hle_tasks[index].id);
    }

    /// Execute HLE bookkeeping in its owner's context, then restore the caller.
    /// This does not execute guest instructions or constitute a guest handoff.
    pub(crate) fn with_thread_context<T>(
        &mut self,
        index: usize,
        operation: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let caller = self.current_hle_task;
        self.activate_thread_context(index);
        let result = operation(self);
        self.activate_thread_context(caller);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_with_host_budgets(budget: u32, peer: bool) -> (u32, u32, u64) {
        let mut emu = Emulator::new();
        let code = 0x0040_0000;
        emu.memory
            .map(code, 0x1000, PagePerm::READ | PagePerm::WRITE)
            .unwrap();
        // INC EAX; JMP back to INC. Neither guest loop calls a yield API.
        emu.memory.write_bytes(code, &[0x40, 0xeb, 0xfd]).unwrap();
        emu.cpu.eip = code;
        emu.thread_scheduler.quota = 16;
        if peer {
            let mut cpu = Cpu::new();
            cpu.eip = code;
            emu.hle_tasks.push(GuestThread::new(2, cpu));
            emu.enqueue_ready_thread(1);
        }
        for _ in 0..80 / budget {
            assert_eq!(emu.run_for(budget).unwrap(), None);
        }
        let first = emu.with_thread_context(0, |emu| emu.cpu.reg(Reg::Eax));
        let second = if peer {
            emu.with_thread_context(1, |emu| emu.cpu.reg(Reg::Eax))
        } else {
            0
        };
        (first, second, emu.thread_scheduler.fallback_count)
    }

    #[test]
    fn guest_quota_survives_short_host_budgets_and_ignores_solo_execution() {
        let one_slice = count_with_host_budgets(80, true);
        let short_slices = count_with_host_budgets(1, true);
        assert_eq!(short_slices, one_slice);
        assert!(one_slice.0 > 0 && one_slice.1 > 0 && one_slice.2 > 0);
        let solo = count_with_host_budgets(1, false);
        assert_eq!(solo, (40, 0, 0));
    }

    #[test]
    fn first_peer_gets_a_fresh_quota_after_solo_execution() {
        let mut emu = Emulator::new();
        let code = 0x0040_0000;
        emu.memory
            .map(code, 0x1000, PagePerm::READ | PagePerm::WRITE)
            .unwrap();
        // INC EAX; JMP back to INC. The main thread first runs without peers.
        emu.memory.write_bytes(code, &[0x40, 0xeb, 0xfd]).unwrap();
        emu.cpu.eip = code;
        emu.thread_scheduler.quota = 16;
        emu.run_for(64).unwrap();
        assert!(!emu.request_thread_yield());

        let mut worker = Cpu::new();
        worker.eip = code;
        emu.hle_tasks.push(GuestThread::new(2, worker));
        emu.enqueue_ready_thread(1);
        emu.run_for(15).unwrap();
        assert_eq!(emu.current_thread_id(), 1);
        assert_eq!(emu.thread_scheduler.fallback_count, 0);
        emu.run_for(2).unwrap();
        assert_eq!(emu.current_thread_id(), 2);
        assert_eq!(emu.thread_scheduler.fallback_count, 1);
        assert_eq!(emu.cpu.reg(Reg::Eax), 1);
        assert_eq!(emu.with_thread_context(0, |emu| emu.cpu.reg(Reg::Eax)), 40);
    }
}
