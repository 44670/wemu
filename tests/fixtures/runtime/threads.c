/* PE32 runtime regression: real imports, bounded scenarios, normalized output.
 * The runner selects the scenario through the executable filename so the same
 * bytes work with the existing native and Wasm launch interfaces.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <process.h>
#include <errno.h>
#include <winternl.h>
#include <stddef.h>

_Static_assert(offsetof(TEB, TlsSlots) == 0xe10, "PE32 TEB TLS slots");
_Static_assert(offsetof(TEB, TlsExpansionSlots) == 0xf94, "PE32 TEB expanded TLS");

__declspec(dllimport) int __cdecl printf(const char *, ...);

static unsigned checks, failures;
static volatile DWORD entered, worker_id, worker_tls, ready;
static DWORD tls_index;
static HANDLE completed;
static HANDLE owned_mutex, counted, phase;
static CRITICAL_SECTION section;
static volatile DWORD synchronized_value;
static DWORD fls_index, cleanup_thread;
static volatile DWORD cleaned, cleanup_started;
static HANDLE cleanup_gate, cleanup_notice;
static DWORD (__cdecl *dll_tls)(DWORD);
static DWORD (__cdecl *dll_stat)(DWORD);
static DWORD expanded_tls_index;
static volatile DWORD worker_teb_tls, worker_teb_error;
static WORD worker_fpu_control, parent_fpu_control;

static DWORD *tls_address(DWORD slot) {
    TEB *teb;
    __asm__ volatile ("movl %%fs:0x18, %0" : "=r" (teb));
    if (slot < 64) return (DWORD *)&teb->TlsSlots[slot];
    return (DWORD *)teb->TlsExpansionSlots + slot - 64;
}

static void expect(const char *name, DWORD actual, DWORD expected) {
    ++checks;
    if (actual != expected) ++failures;
    printf("THREAD %s %lu %lu\n", name, (unsigned long)actual, (unsigned long)expected);
}

static int contains(const char *text, const char *part) {
    for (; *text; ++text) {
        const char *a = text, *b = part;
        while (*b && *a == *b) { ++a; ++b; }
        if (!*b) return 1;
    }
    return 0;
}

static void events(void) {
    HANDLE manual = CreateEventW(0, TRUE, FALSE, 0);
    HANDLE automatic = CreateEventA(0, FALSE, TRUE, 0);
    expect("event.manual.created", manual != 0, 1);
    expect("event.manual.initial", WaitForSingleObject(manual, 0), WAIT_TIMEOUT);
    expect("event.manual.set", SetEvent(manual), 1);
    expect("event.manual.signaled", WaitForSingleObject(manual, 0), WAIT_OBJECT_0);
    expect("event.manual.retained", WaitForSingleObject(manual, 0), WAIT_OBJECT_0);
    expect("event.manual.reset", ResetEvent(manual), 1);
    expect("event.manual.cleared", WaitForSingleObject(manual, 0), WAIT_TIMEOUT);
    expect("event.auto.created", automatic != 0, 1);
    expect("event.auto.initial", WaitForSingleObject(automatic, 0), WAIT_OBJECT_0);
    expect("event.auto.consumed", WaitForSingleObject(automatic, 0), WAIT_TIMEOUT);
    expect("event.auto.set", SetEvent(automatic), 1);
    expect("event.auto.acquired", WaitForSingleObject(automatic, 0), WAIT_OBJECT_0);
    expect("event.auto.consumed.again", WaitForSingleObject(automatic, 0), WAIT_TIMEOUT);
    SetLastError(0x12345678);
    expect("wait.invalid.result", WaitForSingleObject((HANDLE)0x123456, 0), WAIT_FAILED);
    expect("wait.invalid.error", GetLastError(), ERROR_INVALID_HANDLE);
    expect("event.manual.close", CloseHandle(manual), 1);
    expect("event.auto.close", CloseHandle(automatic), 1);
}

static DWORD WINAPI worker(void *argument) {
    __asm__ volatile ("fnstcw %0; fldz" : "=m" (worker_fpu_control));
    entered = (DWORD)argument;
    worker_id = GetCurrentThreadId();
    worker_tls = (DWORD)TlsGetValue(tls_index);
    TlsSetValue(tls_index, (void *)0x2222);
    worker_teb_tls = *tls_address(tls_index);
    TlsSetValue(expanded_tls_index, (void *)0x3333);
    *tls_address(expanded_tls_index) = 0x4444;
    if ((DWORD)TlsGetValue(expanded_tls_index) != 0x4444) worker_teb_tls = 0;
    __asm__ volatile ("movl $0x1234, %%fs:0x34" ::: "memory");
    worker_teb_error = GetLastError();
    SetEvent(completed);
    return 42;
}

static void lifecycle(void) {
    DWORD tid = 0, code = 0, parent = GetCurrentThreadId();
    HANDLE thread;
    DWORD extra[65], i;
    WORD control = 0x077f;
    DWORD floating_bits;
    __asm__ volatile ("fldcw %0; fld1" : : "m" (control));
    tls_index = TlsAlloc();
    expect("tls.allocate", tls_index != TLS_OUT_OF_INDEXES, 1);
    expect("tls.parent.set", TlsSetValue(tls_index, (void *)0x1111), 1);
    for (i = 0; i < 65; ++i) extra[i] = TlsAlloc();
    expanded_tls_index = extra[64];
    expect("tls.expansion.index", expanded_tls_index >= 64, 1);
    TlsSetValue(expanded_tls_index, (void *)0x5555);
    completed = CreateEventW(0, TRUE, FALSE, 0);
    thread = CreateThread(0, 0, worker, (void *)0x1234abcd, 0, &tid);
    expect("thread.created", thread != 0, 1);
    expect("thread.id.distinct", tid != 0 && tid != parent, 1);
    expect("thread.join", WaitForSingleObject(thread, 1000), WAIT_OBJECT_0);
    expect("thread.entry.argument", entered, 0x1234abcd);
    expect("thread.entry.identity", worker_id == tid && worker_id != parent, 1);
    expect("thread.event", WaitForSingleObject(completed, 0), WAIT_OBJECT_0);
    expect("thread.exit.query", GetExitCodeThread(thread, &code), 1);
    expect("thread.exit.code", code, 42);
    expect("tls.worker.initial", worker_tls, 0);
    expect("tls.parent.retained", (DWORD)TlsGetValue(tls_index), 0x1111);
    expect("tls.teb.worker", worker_teb_tls, 0x2222);
    expect("tls.teb.error", worker_teb_error, 0x1234);
    expect("tls.expansion.parent", *tls_address(expanded_tls_index), 0x5555);
    __asm__ volatile ("fnstcw %0; fstps %1; fninit" : "=m" (parent_fpu_control), "=m" (floating_bits));
    expect("thread.fpu.worker.initial", worker_fpu_control, 0x037f);
    expect("thread.fpu.parent.control", parent_fpu_control, 0x077f);
    expect("thread.fpu.parent.stack", floating_bits, 0x3f800000);
    expect("thread.handle.close", CloseHandle(thread), 1);
    expect("thread.event.close", CloseHandle(completed), 1);
    expect("tls.free", TlsFree(tls_index), 1);
    for (i = 0; i < 65; ++i) TlsFree(extra[i]);
}

static DWORD WINAPI release_spinner(void *argument) {
    ready = (DWORD)argument;
    return 7;
}

static void quota(void) {
    DWORD tid, code = 0;
    HANDLE thread = CreateThread(0, 0, release_spinner, (void *)1, 0, &tid);
    expect("quota.thread.created", thread != 0, 1);
    /* No guest API calls in this loop: only the instruction-quota fallback
     * can run the peer. The host runner bounds a broken implementation.
     */
    while (!ready) {}
    expect("quota.peer.ran", ready, 1);
    expect("quota.thread.join", WaitForSingleObject(thread, 1000), WAIT_OBJECT_0);
    expect("quota.thread.query", GetExitCodeThread(thread, &code), 1);
    expect("quota.thread.exit", code, 7);
    expect("quota.thread.close", CloseHandle(thread), 1);
}

static DWORD WINAPI synchronized_worker(void *unused) {
    (void)unused;
    entered = 1;
    expect("sync.worker.mutex", WaitForSingleObject(owned_mutex, INFINITE), WAIT_OBJECT_0);
    SetEvent(phase);
    EnterCriticalSection(&section);
    synchronized_value = 99;
    LeaveCriticalSection(&section);
    ReleaseSemaphore(counted, 1, 0);
    /* Deliberately leave the mutex owned: thread exit must abandon it. */
    return 23;
}

static void synchronization(void) {
    HANDLE thread, alias = 0, pair[2], event, named, opened;
    DWORD code = 0, started;
    LONG previous = -1;
    owned_mutex = CreateMutexW(0, TRUE, 0);
    counted = CreateSemaphoreA(0, 0, 2, 0);
    phase = CreateEventW(0, FALSE, FALSE, 0);
    InitializeCriticalSection(&section);
    EnterCriticalSection(&section);
    expect("sync.cs.recursive", TryEnterCriticalSection(&section), 1);
    expect("sync.mutex.recursive", WaitForSingleObject(owned_mutex, 0), WAIT_OBJECT_0);
    thread = CreateThread(0, 0, synchronized_worker, 0, CREATE_SUSPENDED, 0);
    Sleep(0);
    expect("sync.suspended", entered, 0);
    expect("sync.resume", ResumeThread(thread), 1);
    Sleep(0);
    expect("sync.worker.started", entered, 1);
    ReleaseMutex(owned_mutex);
    Sleep(0);
    expect("sync.mutex.still.owned", WaitForSingleObject(phase, 0), WAIT_TIMEOUT);
    ReleaseMutex(owned_mutex);
    expect("sync.mutex.handoff", WaitForSingleObject(phase, 1000), WAIT_OBJECT_0);
    GetExitCodeThread(thread, &code);
    expect("sync.worker.parked", code, STILL_ACTIVE);
    LeaveCriticalSection(&section);
    Sleep(0);
    expect("sync.cs.still.owned", synchronized_value, 0);
    expect("sync.thread.alias", DuplicateHandle(GetCurrentProcess(), thread, GetCurrentProcess(), &alias, 0, FALSE, DUPLICATE_SAME_ACCESS), 1);
    expect("sync.alias.distinct", alias != thread, 1);
    CloseHandle(thread);
    LeaveCriticalSection(&section);
    pair[0] = counted; pair[1] = alias;
    expect("sync.wait.all", WaitForMultipleObjects(2, pair, TRUE, 1000), WAIT_OBJECT_0);
    expect("sync.result", synchronized_value, 99);
    GetExitCodeThread(alias, &code);
    expect("sync.exit", code, 23);
    expect("sync.abandoned", WaitForSingleObject(owned_mutex, 0), WAIT_ABANDONED);
    expect("sync.mutex.release", ReleaseMutex(owned_mutex), 1);
    expect("sync.mutex.not.owner", ReleaseMutex(owned_mutex), 0);
    expect("sync.mutex.owner.error", GetLastError(), ERROR_NOT_OWNER);

    event = CreateEventA(0, FALSE, TRUE, 0);
    pair[0] = event; pair[1] = counted;
    expect("sync.all.unsatisfied", WaitForMultipleObjects(2, pair, TRUE, 0), WAIT_TIMEOUT);
    expect("sync.all.atomic", WaitForSingleObject(event, 0), WAIT_OBJECT_0);
    expect("sync.invalid.output", ReleaseSemaphore(counted, 1, (LONG *)1), 0);
    expect("sync.output.error", GetLastError(), ERROR_NOACCESS);
    expect("sync.invalid.no.change", WaitForSingleObject(counted, 0), WAIT_TIMEOUT);
    ReleaseSemaphore(counted, 2, &previous);
    expect("sync.semaphore.previous", previous, 0);
    expect("sync.semaphore.overflow", ReleaseSemaphore(counted, 1, 0), 0);
    expect("sync.semaphore.limit.error", GetLastError(), ERROR_TOO_MANY_POSTS);
    expect("sync.wait.any.index", WaitForMultipleObjectsEx(2, pair, FALSE, 0, FALSE), WAIT_OBJECT_0 + 1);
    SetEvent(event);
    expect("sync.wait.all.ex", WaitForMultipleObjectsEx(2, pair, TRUE, 0, FALSE), WAIT_OBJECT_0);
    started = GetTickCount();
    expect("sync.deadline", WaitForSingleObjectEx(event, 3, FALSE), WAIT_TIMEOUT);
    expect("sync.clock.advanced", GetTickCount() - started >= 3, 1);

    named = CreateEventA(0, TRUE, FALSE, "wemu-thread-event");
    opened = OpenEventW(EVENT_ALL_ACCESS, FALSE, L"wemu-thread-event");
    expect("sync.named.open", opened != 0 && opened != named, 1);
    CloseHandle(named);
    SetEvent(opened);
    expect("sync.named.alias", WaitForSingleObject(opened, 0), WAIT_OBJECT_0);
    CloseHandle(opened);
    expect("sync.named.destroyed", OpenEventA(EVENT_ALL_ACCESS, FALSE, "wemu-thread-event") == 0, 1);
    expect("sync.named.missing", GetLastError(), ERROR_FILE_NOT_FOUND);
    CloseHandle(alias); CloseHandle(event); CloseHandle(owned_mutex);
    CloseHandle(counted); CloseHandle(phase);
    DeleteCriticalSection(&section);
}

static void WINAPI cleanup_value(void *value) {
    cleanup_started = 1;
    cleanup_thread = GetCurrentThreadId();
    SetEvent(cleanup_notice);
    expect("crt.cleanup.wait", WaitForSingleObject(cleanup_gate, INFINITE), WAIT_OBJECT_0);
    cleaned += (DWORD)value;
}

static unsigned WINAPI crt_worker(void *argument) {
    expect("crt.worker.errno.initial", errno, 0);
    errno = 34;
    expect("crt.worker.fls.initial", (DWORD)FlsGetValue(fls_index), 0);
    FlsSetValue(fls_index, (void *)3);
    return (DWORD)argument;
}

static void __cdecl crt_void_worker(void *argument) {
    FlsSetValue(fls_index, argument);
    _endthread();
}

static void crt_lifecycle(void) {
    unsigned tid;
    DWORD code = 0;
    HANDLE thread, alias = 0;
    errno = 17;
    fls_index = FlsAlloc(cleanup_value);
    FlsSetValue(fls_index, (void *)2);
    cleanup_gate = CreateEventA(0, TRUE, FALSE, 0);
    cleanup_notice = CreateEventW(0, FALSE, FALSE, 0);
    thread = (HANDLE)_beginthreadex(0, 0, crt_worker, (void *)73, 0, &tid);
    expect("crt.thread.created", thread != 0, 1);
    expect("crt.cleanup.started", WaitForSingleObject(cleanup_notice, 1000), WAIT_OBJECT_0);
    GetExitCodeThread(thread, &code);
    expect("crt.cleanup.not.exited", code, STILL_ACTIVE);
    expect("crt.cleanup.owner", cleanup_thread, tid);
    expect("crt.parent.errno", errno, 17);
    expect("crt.parent.fls", (DWORD)FlsGetValue(fls_index), 2);
    SetEvent(cleanup_gate);
    expect("crt.thread.join", WaitForSingleObject(thread, 1000), WAIT_OBJECT_0);
    GetExitCodeThread(thread, &code);
    expect("crt.exit", code, 73);
    expect("crt.cleaned", cleaned, 3);
    CloseHandle(thread);
    thread = (HANDLE)_beginthread(crt_void_worker, 0, (void *)5);
    expect("crt.void.created", thread != INVALID_HANDLE_VALUE, 1);
    DuplicateHandle(GetCurrentProcess(), thread, GetCurrentProcess(), &alias, 0, FALSE, DUPLICATE_SAME_ACCESS);
    expect("crt.void.join.alias", WaitForSingleObject(alias, 1000), WAIT_OBJECT_0);
    expect("crt.auto.closed", GetExitCodeThread(thread, &code), 0);
    GetExitCodeThread(alias, &code);
    expect("crt.void.exit", code, 0);
    CloseHandle(alias);
    expect("crt.fls.free", FlsFree(fls_index), 1);
    expect("crt.all.cleaned", cleaned, 10);
    expect("crt.free.callback.owner", cleanup_thread, GetCurrentThreadId());
    expect("crt.fls.key.invalid", FlsSetValue(fls_index, (void *)9), 0);
    CloseHandle(cleanup_gate); CloseHandle(cleanup_notice);
}

static DWORD WINAPI dll_worker(void *unused) {
    (void)unused;
    expect("loader.thread.tls", dll_tls(0x7777), 0x3456);
    return 19;
}

static void loader_lifecycle(void) {
    HMODULE module = LoadLibraryW(L"thread-dll.dll");
    HANDLE worker, internal;
    DWORD code = 0;
    expect("loader.loaded", module != 0, 1);
    if (!module) return;
    dll_tls = (void *)GetProcAddress(module, "tls_value");
    dll_stat = (void *)GetProcAddress(module, "loader_stat");
    expect("loader.exports", dll_tls != 0 && dll_stat != 0, 1);
    if (!dll_tls || !dll_stat) return;
    expect("loader.process.tls.callback", dll_stat(1), 1);
    expect("loader.process.attach", dll_stat(2), 1);
    expect("loader.parent.tls", dll_tls(0x9999), 0x2222);
    expect("loader.static.tls.notifications", DisableThreadLibraryCalls(module), 0);
    internal = (HANDLE)dll_stat(7);
    expect("loader.internal.worker", WaitForSingleObject(internal, 1000), WAIT_OBJECT_0);
    GetExitCodeThread(internal, &code);
    expect("loader.internal.exit", code, 41);
    CloseHandle(internal);
    worker = CreateThread(0, 0, dll_worker, 0, 0, 0);
    expect("loader.worker.join", WaitForSingleObject(worker, 1000), WAIT_OBJECT_0);
    CloseHandle(worker);
    expect("loader.tls.callbacks", dll_stat(3), 2);
    expect("loader.thread.attach", dll_stat(4), 2);
    expect("loader.tls.detach", dll_stat(5), 2);
    expect("loader.thread.detach", dll_stat(6), 2);
    expect("loader.parent.retained", dll_tls(0x9999), 0x9999);
    expect("loader.order.and.isolation", dll_stat(0), 0);
}

static HANDLE parent_handle;
static DWORD WINAPI survive_parent(void *unused) {
    DWORD code = 0;
    (void)unused;
    expect("exit.parent.wait", WaitForSingleObject(parent_handle, 1000), WAIT_OBJECT_0);
    GetExitCodeThread(parent_handle, &code);
    expect("exit.parent.code", code, 12);
    CloseHandle(parent_handle);
    printf("THREAD_RESULT checks=%u failures=%u\n", checks, failures);
    return failures ? 1 : 0;
}

static HANDLE io_done[2], io_shared;
static volatile DWORD io_hash[2], io_count[2], io_error[2], io_owner[2];
static volatile DWORD io_order[2], io_finished;

static DWORD WINAPI io_worker(void *argument) {
    DWORD index = (DWORD)argument, count = 0, hash = 5381, total = 0;
    BYTE bytes[2048];
    HANDLE file = index ? CreateFileW(L"input-b.bin", GENERIC_READ, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0)
                        : CreateFileA("input-a.bin", GENERIC_READ, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0);
    io_owner[index] = GetCurrentThreadId();
    if (file == INVALID_HANDLE_VALUE) return 101;
    while (ReadFile(file, bytes, sizeof bytes, &count, 0) && count) {
        DWORD i;
        for (i = 0; i < count; ++i) hash = (hash * 33) ^ bytes[i];
        total += count;
    }
    io_hash[index] = hash; io_count[index] = total;
    CloseHandle(file);
    /* Error state must survive other workers' API calls and deferred replies. */
    SetLastError(0x12340000 + index);
    Sleep(0);
    io_error[index] = GetLastError();
    io_order[io_finished++] = index;
    SetEvent(io_done[index]);
    return 70 + index;
}

static DWORD WINAPI shared_reader(void *argument) {
    DWORD index = (DWORD)argument, count = 0, hash = 5381, i;
    BYTE bytes[16];
    if (!ReadFile(io_shared, bytes, sizeof bytes, &count, 0)) return 102;
    for (i = 0; i < count; ++i) hash = (hash * 33) ^ bytes[i];
    io_hash[index] = hash; io_count[index] = count;
    return 80 + index;
}

static DWORD fixture_hash(DWORD multiplier, DWORD addend, DWORD begin, DWORD end) {
    DWORD hash = 5381, i;
    for (i = begin; i < end; ++i) hash = (hash * 33) ^ ((i * multiplier + addend) & 255);
    return hash;
}

static void vfs_workers(void) {
    HANDLE threads[2];
    DWORD ids[2], code, i, parent_error;
    for (i = 0; i < 2; ++i) {
        io_done[i] = CreateEventW(0, TRUE, FALSE, 0);
        threads[i] = CreateThread(0, 0, io_worker, (void *)i, 0, &ids[i]);
    }
    SetLastError(0x98765432);
    code = WaitForMultipleObjects(2, io_done, TRUE, 5000);
    parent_error = GetLastError();
    expect("vfs.events", code, WAIT_OBJECT_0);
    expect("vfs.parent.error", parent_error, 0x98765432);
    expect("vfs.join", WaitForMultipleObjects(2, threads, TRUE, 5000), WAIT_OBJECT_0);
    for (i = 0; i < 2; ++i) {
        expect("vfs.owner", io_owner[i], ids[i]);
        expect("vfs.bytes", io_count[i], 4093);
        expect("vfs.hash", io_hash[i], fixture_hash(i ? 7 : 3, i ? 11 : 1, 0, 4093));
        expect("vfs.error", io_error[i], 0x12340000 + i);
        GetExitCodeThread(threads[i], &code);
        expect("vfs.exit", code, 70 + i);
        CloseHandle(threads[i]); CloseHandle(io_done[i]);
    }
    printf("VFS_COMPLETION_ORDER first=%lu second=%lu\n", (unsigned long)io_order[0], (unsigned long)io_order[1]);
    io_shared = CreateFileW(L"input-a.bin", GENERIC_READ, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0);
    for (i = 0; i < 2; ++i) threads[i] = CreateThread(0, 0, shared_reader, (void *)i, 0, 0);
    expect("vfs.shared.join", WaitForMultipleObjects(2, threads, TRUE, 5000), WAIT_OBJECT_0);
    for (i = 0; i < 2; ++i) {
        expect("vfs.shared.bytes", io_count[i], 16);
        expect("vfs.shared.hash", io_hash[i], fixture_hash(3, 1, i * 16, (i + 1) * 16));
        CloseHandle(threads[i]);
    }
    expect("vfs.shared.position", SetFilePointer(io_shared, 0, 0, FILE_CURRENT), 32);
    CloseHandle(io_shared);
}

static HWND main_window, worker_window;
static DWORD ui_phase, ui_thread;

static LRESULT CALLBACK ui_window_proc(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_PAINT) {
        PAINTSTRUCT paint;
        RECT area;
        HDC dc = BeginPaint(hwnd, &paint);
        HBRUSH brush = CreateSolidBrush(ui_phase == 2 ? RGB(216, 244, 224) : RGB(236, 240, 246));
        const char *title = ui_phase == 2 ? "PASS: two workers read and joined" : "Cooperative Win32 workers";
        const char *detail = ui_phase == 2 ? "8186 input bytes verified; shared file offset = 32" : "Click to read two VFS files on separate guest threads";
        GetClientRect(hwnd, &area);
        FillRect(dc, &area, brush); DeleteObject(brush);
        SetBkMode(dc, TRANSPARENT); SetTextColor(dc, RGB(24, 42, 55));
        TextOutA(dc, 22, 30, title, lstrlenA(title));
        TextOutA(dc, 22, 64, detail, lstrlenA(detail));
        if (ui_phase == 2) TextOutA(dc, 22, 105, "Click again to exit", 19);
        EndPaint(hwnd, &paint);
        return 0;
    }
    if (msg == WM_LBUTTONUP || (msg == WM_KEYDOWN && w == VK_RETURN)) {
        if (ui_phase == 0) {
            ui_phase = 1;
            expect("ui.callback.owner", GetCurrentThreadId(), ui_thread);
            vfs_workers();
            ui_phase = 2;
            SetWindowTextA(hwnd, failures ? "Cooperative workers - FAIL" : "Cooperative workers - PASS");
            InvalidateRect(hwnd, 0, TRUE);
        } else if (ui_phase == 2) PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(hwnd, msg, w, l);
}

static void user_interface(void) {
    WNDCLASSA cls = {0};
    MSG msg;
    HWND window;
    ui_thread = GetCurrentThreadId();
    cls.lpfnWndProc = ui_window_proc; cls.lpszClassName = "CooperativeFixture";
    cls.hInstance = GetModuleHandleA(0);
    RegisterClassA(&cls);
    window = CreateWindowExA(0, cls.lpszClassName, "Cooperative workers - READY", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        30, 30, 580, 220, 0, 0, cls.hInstance, 0);
    ShowWindow(window, SW_SHOW);
    InvalidateRect(window, 0, TRUE);
    while (GetMessageA(&msg, 0, 0, 0) > 0) DispatchMessageA(&msg);
}

static HANDLE message_ready, callback_notice, callback_gate;
static volatile DWORD message_owner, inner_owner, posted_owner, timer_owner, thread_message;

static LRESULT CALLBACK thread_window_proc(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    if (msg == WM_APP + 1) {
        message_owner = GetCurrentThreadId();
        return 100 + SendMessageW(main_window, WM_APP + 2, w, l);
    }
    if (msg == WM_APP + 2) {
        inner_owner = GetCurrentThreadId();
        SetEvent(callback_notice);
        if (WaitForSingleObject(callback_gate, 1000) != WAIT_OBJECT_0) return 1000;
        return w + 10;
    }
    if (msg == WM_APP + 3) return 44;
    if (msg == WM_APP + 4) { posted_owner = GetCurrentThreadId(); return 0; }
    return DefWindowProcA(hwnd, msg, w, l);
}

static void CALLBACK worker_timer(HWND hwnd, UINT msg, UINT_PTR id, DWORD time) {
    (void)hwnd; (void)msg; (void)time;
    timer_owner = GetCurrentThreadId();
    KillTimer(0, id);
    PostQuitMessage(0);
}

static DWORD WINAPI message_worker(void *unused) {
    MSG msg;
    (void)unused;
    worker_window = CreateWindowExA(0, "ThreadFixture", "worker", 0, 0, 0, 64, 64, 0, 0, GetModuleHandleA(0), 0);
    PeekMessageW(&msg, 0, 0, 0, PM_NOREMOVE);
    SetEvent(message_ready);
    while (GetMessageW(&msg, 0, 0, 0) > 0) {
        if (msg.message == WM_APP + 5) {
            thread_message = GetCurrentThreadId();
            PostMessageA(main_window, WM_APP + 4, 0, 0);
        } else if (msg.message == WM_APP + 6) {
            SetTimer(0, 91, 2, worker_timer);
        } else DispatchMessageW(&msg);
    }
    DestroyWindow(worker_window);
    return 61;
}

static DWORD WINAPI callback_worker(void *unused) {
    (void)unused;
    WaitForSingleObject(callback_notice, INFINITE);
    SetEvent(callback_gate);
    return 62;
}

static void messages(void) {
    WNDCLASSA cls = {0};
    MSG msg;
    HANDLE worker, helper, automatic;
    DWORD tid, parent = GetCurrentThreadId(), code = 0;
    cls.lpfnWndProc = thread_window_proc; cls.lpszClassName = "ThreadFixture";
    cls.hInstance = GetModuleHandleA(0);
    RegisterClassA(&cls);
    main_window = CreateWindowExA(0, cls.lpszClassName, "main", 0, 0, 0, 64, 64, 0, 0, cls.hInstance, 0);
    message_ready = CreateEventW(0, TRUE, FALSE, 0);
    callback_notice = CreateEventW(0, TRUE, FALSE, 0);
    callback_gate = CreateEventW(0, TRUE, FALSE, 0);
    worker = CreateThread(0, 0, message_worker, 0, CREATE_SUSPENDED, &tid);
    expect("message.queue.not.created", PostThreadMessageA(tid, WM_APP + 5, 0, 0), 0);
    expect("message.queue.error", GetLastError(), ERROR_INVALID_THREAD_ID);
    ResumeThread(worker);
    expect("message.ready", WaitForSingleObject(message_ready, 1000), WAIT_OBJECT_0);
    expect("message.window.owner", GetWindowThreadProcessId(worker_window, 0), tid);
    expect("message.same.thread", SendMessageA(main_window, WM_APP + 3, 0, 0), 44);
    helper = CreateThread(0, 0, callback_worker, 0, 0, 0);
    expect("message.cross.nested.result", SendMessageA(worker_window, WM_APP + 1, 3, 0), 113);
    expect("message.outer.owner", message_owner, tid);
    expect("message.inner.owner", inner_owner, parent);
    expect("message.callback.helper", WaitForSingleObject(helper, 1000), WAIT_OBJECT_0);
    CloseHandle(helper);
    expect("message.post.thread", PostThreadMessageW(tid, WM_APP + 5, 0, 0), 1);
    expect("message.get.posted", GetMessageA(&msg, main_window, WM_APP + 4, WM_APP + 4), 1);
    DispatchMessageA(&msg);
    expect("message.posted.owner", posted_owner, parent);
    expect("message.thread.owner", thread_message, tid);

    automatic = CreateEventA(0, FALSE, TRUE, 0);
    PeekMessageA(&msg, 0, WM_APP + 7, WM_APP + 7, PM_NOREMOVE);
    expect("message.wait.all.unsatisfied", MsgWaitForMultipleObjects(1, &automatic, TRUE, 0, QS_POSTMESSAGE), WAIT_TIMEOUT);
    PostThreadMessageA(parent, WM_APP + 7, 0, 0);
    expect("message.wait.all.atomic", MsgWaitForMultipleObjects(1, &automatic, TRUE, 0, QS_POSTMESSAGE), WAIT_OBJECT_0);
    expect("message.wait.event.consumed", WaitForSingleObject(automatic, 0), WAIT_TIMEOUT);
    expect("message.peek.retained", PeekMessageA(&msg, 0, WM_APP + 7, WM_APP + 7, PM_NOREMOVE), 1);
    expect("message.wait.old.input", MsgWaitForMultipleObjects(0, 0, FALSE, 0, QS_POSTMESSAGE), WAIT_TIMEOUT);
    expect("message.wait.available", MsgWaitForMultipleObjectsEx(0, 0, 0, QS_POSTMESSAGE, MWMO_INPUTAVAILABLE), WAIT_OBJECT_0);
    expect("message.queue.status", GetQueueStatus(QS_POSTMESSAGE), QS_POSTMESSAGE << 16);
    PeekMessageA(&msg, 0, WM_APP + 7, WM_APP + 7, PM_REMOVE);
    CloseHandle(automatic);
    PostThreadMessageW(tid, WM_APP + 6, 0, 0);
    expect("message.timer.join", MsgWaitForMultipleObjects(1, &worker, FALSE, 1000, QS_POSTMESSAGE), WAIT_OBJECT_0);
    expect("message.timer.owner", timer_owner, tid);
    GetExitCodeThread(worker, &code);
    expect("message.thread.exit", code, 61);
    CloseHandle(worker);
    expect("message.post.exited", PostThreadMessageA(tid, WM_APP + 5, 0, 0), 0);
    expect("message.send.exited", SendMessageW(worker_window, WM_APP + 1, 0, 0), 0);
    expect("message.send.exited.error", GetLastError(), ERROR_INVALID_WINDOW_HANDLE);
    expect("message.post.window.exited", PostMessageA(worker_window, WM_APP + 1, 0, 0), 0);
    expect("message.post.window.exited.error", GetLastError(), ERROR_INVALID_WINDOW_HANDLE);
    SetTimer(0, 92, 2, 0);
    expect("message.wait.timer", MsgWaitForMultipleObjectsEx(0, 0, INFINITE, QS_TIMER, MWMO_INPUTAVAILABLE), WAIT_OBJECT_0);
    expect("message.wait.timer.posted", PeekMessageW(&msg, 0, WM_TIMER, WM_TIMER, PM_REMOVE), 1);
    KillTimer(0, 92);
    CloseHandle(message_ready); CloseHandle(callback_notice); CloseHandle(callback_gate);
    DestroyWindow(main_window);
}

void WINAPI entry(void) {
    const char *command = GetCommandLineA();
    if (contains(command, "events")) events();
    else if (contains(command, "sync")) synchronization();
    else if (contains(command, "crt")) crt_lifecycle();
    else if (contains(command, "loader")) loader_lifecycle();
    else if (contains(command, "vfs")) vfs_workers();
    else if (contains(command, "messages")) messages();
    else if (contains(command, "-ui")) user_interface();
    else if (contains(command, "parent-exit")) {
        DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &parent_handle, 0, FALSE, DUPLICATE_SAME_ACCESS);
        CreateThread(0, 0, survive_parent, 0, 0, 0);
        ExitThread(12);
    }
    else if (contains(command, "quota")) quota();
    else lifecycle();
    printf("THREAD_RESULT checks=%u failures=%u\n", checks, failures);
    ExitProcess(failures ? 1 : 0);
}
