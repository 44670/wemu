# Run/Yield Scheduler Contract

This is the current runtime contract. The filename is retained for existing
links. Thread scheduling and shared waits live in [src/runtime.rs](src/runtime.rs)
and [src/kernel.rs](src/kernel.rs); execution/frontends live in [src/lib.rs](src/lib.rs),
[src/wasm_exports.rs](src/wasm_exports.rs), [web/wemu.js](web/wemu.js), and
[tools/wemu-node.mjs](tools/wemu-node.mjs). Validation requirements are in
[AGENTS.md](AGENTS.md#verification-by-change).

## Public Boundary

Native live execution uses `Emulator::run_until_yield(timeout_ms)` and returns
`RunOutcome`: `AsyncIo`, `Waiting { next_wake_ms }`, `Timeout`, or
`Stopped(StopReason)`.

Wasm exposes:

```c
int wemu_run(uint32_t handle, uint32_t input_ptr, uint32_t input_len);
uint32_t wemu_next_wake_ms(uint32_t handle);
```

| Wasm result | Meaning |
| --- | --- |
| `0` / `RUN_TIMEOUT` | Host budget reached, or runnable message polling yields to the host |
| `1` / `RUN_WAITING` | No guest thread can currently run; consult the next wake estimate |
| `2` / `RUN_ASYNC_IO` | Host must start the next queued Rust-issued VFS request |
| `3..9` | Reserved |
| `>= 10` | Guest stop code |
| `< 0` | Error; inspect the last-error buffer |

`wemu_next_wake_ms` returns the latest estimate. `UINT32_MAX` means indefinite
or unknown. Yield codes are separate from guest stop reasons; a presentation is
not a run boundary. Do not add public frame/chunk-shaped run APIs.

## Guest Threads And Host Slices

One host thread executes guest threads through the authoritative CPU. Inactive
threads own saved CPU and HLE state; activation transfers that state, including
segments/x87, errors, CRT/FLS state and nested callback continuations. Each thread
has its own stack and TEB/static/dynamic TLS. Process memory, kernel objects,
modules, and VFS policy remain shared.

The ready queue rotates when the running thread blocks, exits, explicitly yields
with `Sleep(0)`/`SwitchToThread`, or exhausts its guest instruction quota while a
peer is runnable. Ordinary HLE calls and immediately satisfied waits do not rotate.
The default quota is **16,777,216 retired instructions (2^24)**. Charge only
contended execution and preserve the remainder across host budgets, service
exits, and presentations. A handoff resets the quota; solo execution neither
charges it nor reports starvation. Cold-path fallback diagnostics include the
running thread/EIP and a peer's instruction-based ready age, with rate limiting.

Host callback timing is independent of guest thread selection. Empty message
polling may return `Timeout` while the same guest remains runnable; it must not
pretend that all threads are waiting. A completion makes its owner ready but
does not preempt a runnable guest outside these scheduling points.

## Slice Work And Waits

A scheduler slice applies frontend input, advances guest time, pumps timers and
journal, completes VFS work, wakes eligible threads, and executes runnable CPU
work. It returns for unstarted async I/O, all-waiting work, approximate timeout,
or a stop. Presentation is serviced opportunistically within the slice.

`RunWaitSummary` records `all_waiting`, `has_async_io`, and `next_wake_ms`.
For parked tasks:

- `Ready` is runnable when the thread is alive and its suspend count is zero.
- `VfsRead`/`VfsWrite`/`VfsMutation` wait for their indexed request ID.
- `Timeout` contributes its deadline, clamped to zero when due.
- `Message` becomes runnable only for a matching HWND/message-range filter;
  eligible USER timers and journal input can contribute the next wake estimate.
- `Objects` registers shared event/mutex/semaphore/thread/critical-section objects
  and an optional deadline. Wait-all acquisition is atomic. Handle aliases keep
  object identity; thread exit signals its object and abandons owned mutexes.
- `SentMessage` parks a cross-thread sender until the receiver's callback returns.

Message queues, HWNDs and USER timers have thread owners. `MsgWaitForMultipleObjects`
combines indexed object waits with that owner's queue event, including new-input
versus `MWMO_INPUTAVAILABLE` behavior. Cross-thread `SendMessage` runs the receiver's
WndProc when it services messages or accepts an incoming send while itself waiting
in a send. Nested callbacks can block and restore their previous wait LIFO. A
retained window snapshot whose owner exited cannot receive new sends/posts.
The active thread's queue state occupies one direct slot; inactive queue states
are indexed by thread ID. Context changes transfer queue ownership between those
locations, including temporary activation for completion handlers. USER queue
creation remains lazy, so a thread without a queue still rejects PostThreadMessage.

Queue change bits persist independently of a wait. Notify a queue's kernel event
only while a MsgWait is registered; ordinary message polling needs no event
allocation/refresh work. Only relevant, not-already-pending USER timer messages
contribute wake estimates. A timer cannot keep an unrelated indefinite wait spinning.
An empty wake set returns immediately. A sole runnable thread bypasses wait/ready
scans; a parked thread still takes the full completion path. Input and timer
service happen before this shortcut. The headless service boundary skips the
wake, handoff and idle-wait calls together when its only thread is runnable.
Solo execution does not rewrite quota accounting; a newly ready peer starts
charging at its first scheduling boundary. Polling with no changed input bits
avoids event work; all-input waits retain their refresh path.
USER timer registration/rearming maintains a lower bound for the next due
timer, allowing headless service to skip timer scans before that deadline.
An early bound after cancellation/delay causes only an extra check; pumping
recomputes it and still honors frame eligibility. Journal service similarly
skips exhausted scripts and future waits, while preserving trailing waits and
the first eligible input boundary. CPU batch deadlines are unchanged.

MM callbacks retain the cooperative HLE-border mechanism and execute in their
creating thread. They do not interrupt non-alertable object/I/O waits or shorten
those waits' deadlines. Alertable waits/APCs are explicitly unsupported.

Release CPU batching stops at explicit service deadlines/HLE borders. Host time
checks remain periodic and approximate; do not query time for every instruction.
The caller folds the thread quota into the batch endpoint. Linux x86/x86_64
release builds place the fused decoder in a 64-byte-aligned text section; no
thread accounting or new instruction checks are inserted into its body.
Debug/trace/watch execution retains the diagnostic path.
Headless time derives from retired instructions plus an idle-time offset. When
all threads wait, execution can advance that offset to the next finite deadline;
it never fabricates retired instructions. Indefinite all-waiting runs return to
the host instead of spinning. Live execution uses monotonic elapsed time.

## Concurrent VFS

Rust queues independent requests with stable IDs and indexes their owning waits.
The host copies `wemu_vfs_request_*` data and acknowledges that request with
`wemu_start_vfs_request(handle, id)` before resuming guest work. Several requests
may then be in flight; out-of-order completions wake only the matching owner.
Stale/duplicate replies cannot complete another request.

Read/write position changes commit before another operation on the same file
handle retries. A file identity serial prevents a closed/reused numeric handle
from receiving an old completion. Pending namespace mutations reserve affected
paths until success/failure commits. These rules stay in Rust; frontends provide
storage bytes and outcomes, including virtual ZIP data.

## Current Timing Defaults

| Setting | Value | Source |
| --- | --- | --- |
| `DEFAULT_RUN_TIMEOUT_MS` | 500 ms | `src/lib.rs` |
| `RUN_TIMER_MS` | 33 ms | `web/wemu.js` |
| `RUN_CALLBACK_BUDGET_MS` | 500 ms | `web/wemu.js` |
| `DEFAULT_THREAD_QUOTA` | 16,777,216 retired instructions | `src/runtime.rs` |

These are current tuning defaults, not return-code or ABI requirements. Changes
need scheduler/performance and live-interaction verification, with this table
updated. The timer cadence is not a promised frame rate, and budgets are not
hard real-time deadlines.

## Browser Loop

Browser execution uses a timer callback:

1. Apply pending input through `emuRun` and inspect the result.
2. On `RUN_ASYNC_IO`, start the Rust-issued request without awaiting it, then call
   `emuRun` again while budget remains. Completion schedules a later run; another
   guest thread can execute while storage is pending.
3. Update snapshot presentation and return control on `RUN_WAITING` or
   `RUN_TIMEOUT`; a near-zero wake estimate does not justify a spin loop.
4. Stop on stop/error results. Do not turn an unknown result into success.

`requestAnimationFrame` is for DOM/layout/painting. Wasm must yield to the host:
no blocking sleeps or MessageChannel execution loops. Native live loops may
sleep outside HLE after a wait or timeout.

Use run/yield names for execution and frame names for actual painting or
DirectDraw presentation. Internal `scheduler_frame` naming denotes timer/paint
eligibility and does not create a public frame-run API.

## Node Loop

The Node runner starts queued VFS requests, continues runnable work, and yields
to the event loop while requests are in flight. On `RUN_WAITING` it awaits an I/O
completion or the next finite wake estimate, then resumes. It ends an indefinite
wait only when no host request can complete, reporting `next_wake_ms`. It continues
after timeouts within its instruction limit and stops on stop/error codes.
It has no journal replay option yet; that is tracked in [TODO.md](TODO.md).

## Regression Coverage

Keep focused checks for:

- Async read/write yield and continuation without requiring a presentation.
- Filtered message waits, timed waits, and next-wake estimates.
- Guest quota carry across short host budgets, solo execution, and idle waits.
- Thread-owned TLS/errors, loader/CRT/FLS cleanup, and synchronization lifetimes.
- Nested cross-thread sends and callbacks that block before returning.
- Overlapping VFS replies, file-handle reuse, and shared-position serialization.
- Exact stop/instruction-limit behavior and approximate host timeout.
- Timer/journal ordering and HLE callback continuation.
- Snapshot updates independent of scheduler outcomes.

For browser changes, use real ZIP/input interaction to check async service/resume
and prompt return from waiting. Node tests isolate wasm/VFS behavior but do not
replace browser presentation/input checks. Commands and performance procedures
are in [DEVELOPMENT.md](DEVELOPMENT.md).
