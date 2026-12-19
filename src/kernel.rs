//! Shared Win32 synchronization objects and indexed cooperative waits.
//!
//! Handles and pending waits hold strong references. Names and mutex ownership
//! hold weak references, so closing an alias cannot strand another handle and
//! a closed name does not keep an unused object alive forever.

#[cfg(target_os = "none")]
use crate::handheld::prelude::*;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::{Rc, Weak};

use crate::hle::HleWaitState;
use crate::{Emulator, Result};

pub(crate) type ObjectRef = Rc<RefCell<KernelObject>>;
pub(crate) type ObjectWeak = Weak<RefCell<KernelObject>>;

#[derive(Debug)]
pub(crate) enum ObjectKind {
    Event {
        manual: bool,
        signaled: bool,
    },
    Mutex {
        owner: u32,
        depth: u32,
        abandoned: bool,
    },
    Semaphore {
        count: u32,
        maximum: u32,
    },
    Thread {
        id: u32,
        exit_code: Option<u32>,
    },
    CriticalSection {
        address: u32,
        owner: u32,
        depth: u32,
        spin: u32,
    },
}

impl ObjectKind {
    pub(crate) fn same_type(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    fn available(&self, thread: u32) -> bool {
        match *self {
            Self::Event { signaled, .. } => signaled,
            Self::Mutex { owner, .. } | Self::CriticalSection { owner, .. } => {
                owner == 0 || owner == thread
            }
            Self::Semaphore { count, .. } => count != 0,
            Self::Thread { exit_code, .. } => exit_code.is_some(),
        }
    }
}

pub(crate) struct KernelObject {
    pub(crate) kind: ObjectKind,
    waiters: VecDeque<u64>,
}

impl KernelObject {
    pub(crate) fn has_waiters(&self) -> bool {
        !self.waiters.is_empty()
    }

    pub(crate) fn has_waiter(&self, id: u64) -> bool {
        self.waiters.contains(&id)
    }

    pub(crate) fn new(kind: ObjectKind) -> ObjectRef {
        Rc::new(RefCell::new(Self {
            kind,
            waiters: VecDeque::new(),
        }))
    }
}

struct ObjectWait {
    thread: usize,
    objects: Vec<ObjectRef>,
    all: bool,
    deadline: Option<u64>,
    arg_bytes: u32,
    retry: bool,
}

#[derive(Default)]
pub(crate) struct KernelWaits {
    next_id: u64,
    pending: HashMap<u64, ObjectWait>,
    deadlines: BTreeSet<(u64, u64)>,
    owned_mutexes: HashMap<u32, Vec<ObjectWeak>>,
    pub(crate) critical_sections: HashMap<u32, ObjectRef>,
}

impl Emulator {
    pub(crate) fn remember_owned_mutex(&mut self, thread: u32, object: &ObjectRef) {
        let owned = self.kernel_waits.owned_mutexes.entry(thread).or_default();
        owned.retain(|weak| weak.strong_count() != 0);
        if !owned.iter().any(|weak| weak.ptr_eq(&Rc::downgrade(object))) {
            owned.push(Rc::downgrade(object));
        }
    }

    /// A wait-all checks every object before consuming any state. There is no
    /// guest execution between the check and acquisition on this host thread.
    pub(crate) fn acquire_kernel_objects(
        &mut self,
        thread: u32,
        objects: &[ObjectRef],
        all: bool,
    ) -> Option<u32> {
        let first = if all {
            if !objects
                .iter()
                .all(|object| object.borrow().kind.available(thread))
            {
                return None;
            }
            0
        } else {
            objects
                .iter()
                .position(|object| object.borrow().kind.available(thread))?
        };
        let end = if all { objects.len() } else { first + 1 };
        let mut result = first as u32;
        for (index, object) in objects.iter().enumerate().take(end).skip(first) {
            let mut state = object.borrow_mut();
            match &mut state.kind {
                ObjectKind::Event {
                    manual: false,
                    signaled,
                } => *signaled = false,
                ObjectKind::Mutex {
                    owner,
                    depth,
                    abandoned,
                } => {
                    if *abandoned {
                        result = 0x80 + if all { 0 } else { index as u32 };
                        *abandoned = false;
                    }
                    if *owner == 0 {
                        self.remember_owned_mutex(thread, object);
                    }
                    *owner = thread;
                    *depth = depth.checked_add(1).expect("mutex recursion overflow");
                }
                ObjectKind::Semaphore { count, .. } => *count -= 1,
                ObjectKind::CriticalSection { owner, depth, .. } => {
                    *owner = thread;
                    *depth = depth
                        .checked_add(1)
                        .expect("critical-section recursion overflow");
                }
                _ => {}
            }
            drop(state);
            self.sync_critical_section(object);
        }
        Some(result)
    }

    pub(crate) fn register_kernel_wait(
        &mut self,
        objects: Vec<ObjectRef>,
        all: bool,
        timeout: u32,
        arg_bytes: u32,
    ) -> HleWaitState {
        self.refresh_guest_time();
        let deadline =
            (timeout != u32::MAX).then(|| self.guest_time_ms.saturating_add(u64::from(timeout)));
        self.kernel_waits.next_id = self
            .kernel_waits
            .next_id
            .checked_add(1)
            .expect("wait ID exhausted");
        let id = self.kernel_waits.next_id;
        for object in &objects {
            object.borrow_mut().waiters.push_back(id);
            self.sync_critical_section(object);
        }
        if let Some(deadline) = deadline {
            self.kernel_waits.deadlines.insert((deadline, id));
        }
        self.kernel_waits.pending.insert(
            id,
            ObjectWait {
                thread: self.current_hle_task,
                objects,
                all,
                deadline,
                arg_bytes,
                retry: false,
            },
        );
        HleWaitState::Objects {
            id,
            until_ms: deadline,
        }
    }

    fn remove_kernel_wait(&mut self, id: u64) -> Option<ObjectWait> {
        let wait = self.kernel_waits.pending.remove(&id)?;
        if let Some(deadline) = wait.deadline {
            self.kernel_waits.deadlines.remove(&(deadline, id));
        }
        for object in &wait.objects {
            object.borrow_mut().waiters.retain(|&waiter| waiter != id);
            self.sync_critical_section(object);
        }
        Some(wait)
    }

    fn finish_kernel_wait(&mut self, id: u64, result: u32) -> Result<()> {
        let Some(wait) = self.remove_kernel_wait(id) else {
            return Ok(());
        };
        // A stale completion must never return through a newer guest API frame.
        if !matches!(self.hle_tasks[wait.thread].wait, HleWaitState::Objects { id: active, .. } if active == id)
        {
            return Ok(());
        }
        if wait.retry {
            self.hle_tasks[wait.thread].wait = HleWaitState::Ready;
        } else {
            self.with_thread_context(wait.thread, |emu| {
                emu.complete_current_wait(result, wait.arg_bytes, "object-wait")
            })?;
        }
        self.enqueue_ready_thread(wait.thread);
        Ok(())
    }

    pub(crate) fn notify_kernel_object(&mut self, object: &ObjectRef) -> Result<()> {
        let candidates: Vec<_> = object.borrow().waiters.iter().copied().collect();
        for id in candidates {
            let Some(wait) = self.kernel_waits.pending.get(&id) else {
                continue;
            };
            let thread = wait.thread;
            let all = wait.all;
            let retry = wait.retry;
            let objects = wait.objects.clone();
            if !matches!(self.hle_tasks[thread].wait, HleWaitState::Objects { id: active, .. } if active == id)
            {
                continue;
            }
            let result = if retry {
                objects
                    .iter()
                    .all(|object| object.borrow().kind.available(self.hle_tasks[thread].id))
                    .then_some(0)
            } else {
                self.acquire_kernel_objects(self.hle_tasks[thread].id, &objects, all)
            };
            if let Some(result) = result {
                self.finish_kernel_wait(id, result)?;
            }
        }
        Ok(())
    }

    pub(crate) fn expire_kernel_waits(&mut self) -> Result<()> {
        while let Some(&(deadline, id)) = self.kernel_waits.deadlines.first() {
            if deadline > self.guest_time_ms {
                break;
            }
            self.finish_kernel_wait(id, 258)?; // WAIT_TIMEOUT
        }
        Ok(())
    }

    pub(crate) fn next_kernel_deadline(&self) -> Option<u64> {
        self.kernel_waits
            .deadlines
            .first()
            .map(|&(deadline, _)| deadline)
    }

    /// Loader entry retries its own thunk after the lock becomes available.
    /// It must neither consume that lock nor return through the guest API frame
    /// until it actually runs the serialized initialization work.
    pub(crate) fn register_kernel_retry(&mut self, object: ObjectRef) -> HleWaitState {
        let wait = self.register_kernel_wait(vec![object], false, u32::MAX, 0);
        let HleWaitState::Objects { id, .. } = wait else {
            unreachable!();
        };
        self.kernel_waits
            .pending
            .get_mut(&id)
            .expect("registered wait")
            .retry = true;
        wait
    }

    pub(crate) fn abandon_thread_mutexes(&mut self, thread: u32) -> Result<()> {
        let owned = self
            .kernel_waits
            .owned_mutexes
            .remove(&thread)
            .unwrap_or_default();
        for object in owned.into_iter().filter_map(|weak| weak.upgrade()) {
            {
                let mut state = object.borrow_mut();
                if let ObjectKind::Mutex {
                    owner,
                    depth,
                    abandoned,
                } = &mut state.kind
                {
                    if *owner != thread {
                        continue;
                    }
                    *owner = 0;
                    *depth = 0;
                    *abandoned = true;
                }
            }
            self.notify_kernel_object(&object)?;
        }
        Ok(())
    }

    pub(crate) fn cancel_kernel_wait(&mut self, wait: HleWaitState) {
        if let HleWaitState::Objects { id, .. } = wait {
            self.remove_kernel_wait(id);
        }
    }

    /// Keep the public i386 RTL_CRITICAL_SECTION fields coherent for CRT code
    /// that inspects them. An unmapped structure is guest misuse, not an unsafe
    /// write into the host; entry/mutation APIs check the boundary separately.
    pub(crate) fn sync_critical_section(&mut self, object: &ObjectRef) {
        let state = object.borrow();
        if let ObjectKind::CriticalSection {
            address,
            owner,
            depth,
            spin,
        } = state.kind
        {
            if self.memory.check_range(address, 24, "write").is_err() {
                return;
            }
            let lock_count = depth
                .wrapping_add(state.waiters.len() as u32)
                .wrapping_sub(1);
            for (offset, value) in [
                (0, 0),
                (4, lock_count),
                (8, depth),
                (12, owner),
                (16, 0),
                (20, spin),
            ] {
                self.memory
                    .write_u32_checked(address + offset, value)
                    .expect("checked critical section");
            }
        }
    }
}
