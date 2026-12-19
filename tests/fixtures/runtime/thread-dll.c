/* A small real PE DLL: explicit TLS directory, callbacks, and DllMain.
 * Avoid a CRT dependency so loader order and thread state are observable.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

static DWORD raw_tls __attribute__((section(".tls"))) = 0x1234;
DWORD _tls_index;
static volatile DWORD failures, process_callbacks, thread_callbacks, thread_detaches;
static volatile DWORD process_entry, thread_entries, detach_entries, helper_entered;
static HANDLE helper;

static DWORD *local_data(void) {
    DWORD **vector;
    __asm__("movl %%fs:0x2c,%0" : "=r"(vector));
    return vector[_tls_index];
}

static void NTAPI tls_callback(void *module, DWORD reason, void *reserved) {
    DWORD *data = local_data();
    (void)module; (void)reserved;
    if (reason == DLL_PROCESS_ATTACH || reason == DLL_THREAD_ATTACH) {
        if (data[0] != 0x1234 || data[1] != 0) ++failures;
        data[0] = 0x2345;
        if (reason == DLL_PROCESS_ATTACH) ++process_callbacks;
        else ++thread_callbacks;
    } else if (reason == DLL_THREAD_DETACH) {
        if (data[0] != 0x7777) ++failures;
        ++thread_detaches;
    }
}

static PIMAGE_TLS_CALLBACK callbacks[] = {tls_callback, 0};
const IMAGE_TLS_DIRECTORY32 _tls_used __attribute__((used)) = {
    (DWORD)&raw_tls, (DWORD)&raw_tls + sizeof(raw_tls),
    (DWORD)&_tls_index, (DWORD)&callbacks, sizeof(DWORD), 0
};

static DWORD WINAPI inside_loader(void *unused) {
    (void)unused;
    if (local_data()[0] != 0x3456) ++failures;
    local_data()[0] = 0x7777;
    helper_entered = 1;
    return 41;
}

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, void *reserved) {
    (void)module; (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        if (process_callbacks != 1 || local_data()[0] != 0x2345) ++failures;
        local_data()[0] = 0x2222;
        ++process_entry;
        helper = CreateThread(0, 0, inside_loader, 0, 0, 0);
        Sleep(0);
        /* The new thread may be scheduled, but its attach/entry must wait for
         * this DllMain to return and release the process loader lock. */
        if (helper_entered != 0 || thread_entries != 0) ++failures;
    } else if (reason == DLL_THREAD_ATTACH) {
        if (local_data()[0] != 0x2345) ++failures;
        local_data()[0] = 0x3456;
        ++thread_entries;
    } else if (reason == DLL_THREAD_DETACH) {
        ++detach_entries;
    }
    return TRUE;
}

__declspec(dllexport) DWORD __cdecl tls_value(DWORD value) {
    DWORD old = local_data()[0];
    local_data()[0] = value;
    return old;
}

__declspec(dllexport) DWORD __cdecl loader_stat(DWORD which) {
    switch (which) {
    case 0: return failures;
    case 1: return process_callbacks;
    case 2: return process_entry;
    case 3: return thread_callbacks;
    case 4: return thread_entries;
    case 5: return thread_detaches;
    case 6: return detach_entries;
    default: return (DWORD)helper;
    }
}
