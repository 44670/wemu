/* Small PE32 fixture: call real Win32 imports and emit normalized observations.
 * The runner supplies a fresh C:\Data with Mixed.DAT (8 bytes), Cafe and Unicode
 * names. The same imports exercise native, memory and async storage paths.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

__declspec(dllimport) int __cdecl printf(const char *, ...);

static unsigned checks, failures;
static WCHAR fixture_root[260];
static DWORD root_length;

static void expect(const char *name, DWORD actual, DWORD expected) {
    ++checks;
    if (actual != expected) ++failures;
    printf("VFS %s %lu %lu\n", name, (unsigned long)actual, (unsigned long)expected);
}

static void expect_error(const char *name, BOOL result, DWORD error) {
    DWORD last = GetLastError();
    expect(name, result ? 0xffffffffUL : last, error);
}

static int wide_equal(const WCHAR *a, const WCHAR *b) {
    while (*a && *a == *b) { ++a; ++b; }
    return *a == *b;
}

static DWORD digest(const unsigned char *bytes, DWORD len) {
    DWORD hash = 2166136261UL;
    while (len--) hash = (hash ^ *bytes++) * 16777619UL;
    return hash;
}

static void expect_case(const char *prefix, DWORD number, DWORD actual, DWORD expected) {
    char label[80];
    unsigned i = 0;
    while (*prefix) label[i++] = *prefix++;
    label[i++] = '0' + number;
    label[i] = 0;
    expect(label, actual, expected);
}

static void expect_bytes(const char *label, const WCHAR *path, const char *expected, DWORD len) {
    unsigned char bytes[32] = {0};
    DWORD count = 0;
    HANDLE h = CreateFileW(path, GENERIC_READ, 0, 0, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0);
    BOOL ok = h != INVALID_HANDLE_VALUE && ReadFile(h, bytes, sizeof(bytes), &count, 0);
    expect(label, ok && count == len ? digest(bytes, count) : 0, digest((const unsigned char *)expected, len));
    if (h != INVALID_HANDLE_VALUE) CloseHandle(h);
}

static void dispositions(void) {
    char path[] = "Disposition0.bin";
    DWORD disposition, error, written, size;
    HANDLE h;
    for (disposition = CREATE_NEW; disposition <= TRUNCATE_EXISTING; ++disposition) {
        path[11] = '0' + disposition;
        SetLastError(0x12345678);
        h = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, 0, 0, disposition, FILE_ATTRIBUTE_NORMAL, 0);
        error = GetLastError();
        expect_case("open.absent.ok.", disposition, h != INVALID_HANDLE_VALUE, disposition == 1 || disposition == 2 || disposition == 4);
        if (disposition == 2 || disposition == 4 || h == INVALID_HANDLE_VALUE)
            expect_case("open.absent.error.", disposition, error, disposition == 2 || disposition == 4 ? 0 : ERROR_FILE_NOT_FOUND);
        if (h != INVALID_HANDLE_VALUE) CloseHandle(h);
        h = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
        if (h != INVALID_HANDLE_VALUE) {
            WriteFile(h, "abc", 3, &written, 0);
            CloseHandle(h);
        }
        SetLastError(0x12345678);
        h = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, 0, 0, disposition, FILE_ATTRIBUTE_NORMAL, 0);
        error = GetLastError();
        expect_case("open.present.ok.", disposition, h != INVALID_HANDLE_VALUE, disposition != CREATE_NEW);
        if (disposition == 1 || disposition == 2 || disposition == 4)
            expect_case("open.present.error.", disposition, error, disposition == 1 ? ERROR_FILE_EXISTS : ERROR_ALREADY_EXISTS);
        if (h != INVALID_HANDLE_VALUE) {
            size = GetFileSize(h, 0);
            expect_case("open.present.size.", disposition, size, disposition == 2 || disposition == 5 ? 0 : 3);
            CloseHandle(h);
        }
        expect_case("open.cleanup.", disposition, DeleteFileA(path), 1);
    }
}

static void legacy_io(void) {
    char bytes[8] = {0};
    OFSTRUCT info = {0};
    HFILE h = _lcreat("Legacy.bin", 0);
    expect("legacy.create", h != HFILE_ERROR, 1);
    if (h != HFILE_ERROR) {
        expect("legacy.write", _lwrite(h, "abcdef", 6), 6);
        expect("legacy.seek", _llseek(h, 0, FILE_BEGIN), 0);
        expect("legacy.read", _lread(h, bytes, 6), 6);
        expect("legacy.read.bytes", digest((const unsigned char *)bytes, 6), digest((const unsigned char *)"abcdef", 6));
        expect("legacy.truncate.seek", _llseek(h, 2, FILE_BEGIN), 2);
        expect("legacy.zero.write", _lwrite(h, 0, 0), 0);
        expect("legacy.close", _lclose(h), 0);
    }
    expect_bytes("legacy.truncate.bytes", L"Legacy.bin", "ab", 2);
    h = OpenFile("Legacy.bin", &info, OF_CREATE);
    expect("legacy.open.create", h != HFILE_ERROR, 1);
    expect("legacy.open.error", info.nErrCode, 0);
    if (h != HFILE_ERROR) {
        expect("legacy.open.empty", GetFileSize((HANDLE)h, 0), 0);
        expect("legacy.open.write", _lwrite(h, "XY", 2), 2);
        expect("legacy.open.seek", _llseek(h, 0, FILE_BEGIN), 0);
        expect("legacy.open.read", _lread(h, bytes, 2), 2);
        expect("legacy.open.bytes", digest((const unsigned char *)bytes, 2), digest((const unsigned char *)"XY", 2));
        _lclose(h);
    }
    expect("legacy.delete", DeleteFileA("Legacy.bin"), 1);
}

static void unicode_mutations(void) {
    WIN32_FILE_ATTRIBUTE_DATA info;
    WIN32_FIND_DATAW found;
    DWORD count;
    HANDLE h = CreateFileW(L"\u65b0.bin", GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_NEW, 0, 0);
    expect("unicode.create.w", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) {
        expect("unicode.write", WriteFile(h, "new", 3, &count, 0), 1);
        CloseHandle(h);
    }
    expect("unicode.rename.w", MoveFileW(L"\u65b0.bin", L"Caf\u00e9.bin"), 1);
    expect("unicode.stat.a", GetFileAttributesExA("Caf\xe9.bin", GetFileExInfoStandard, &info), 1);
    expect("unicode.size.a", info.nFileSizeLow, 3);
    expect("unicode.readonly.a", SetFileAttributesA("Caf\xe9.bin", FILE_ATTRIBUTE_READONLY), 1);
    expect("unicode.readonly.rename.a", MoveFileExA("Caf\xe9.bin", "CAF\xe9.bin", 0), 1);
    expect_bytes("unicode.rename.bytes", L"CAF\u00e9.bin", "new", 3);
    h = FindFirstFileW(L"CAF\u00e9.bin", &found);
    expect("unicode.find.w", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) {
        expect("unicode.find.display", wide_equal(found.cFileName, L"CAF\u00e9.bin"), 1);
        expect("unicode.find.readonly", found.dwFileAttributes & FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_READONLY);
        FindClose(h);
    }
    expect("unicode.writable.w", SetFileAttributesW(L"CAF\u00e9.bin", FILE_ATTRIBUTE_NORMAL), 1);
    expect("unicode.delete.a", DeleteFileA("CAF\xe9.bin"), 1);
}

static void lifecycle(void) {
    const WCHAR *source = L"Life\\Source.bin";
    const WCHAR *target = L"Life\\Target.bin";
    WIN32_FILE_ATTRIBUTE_DATA stat;
    WIN32_FIND_DATAW found;
    LARGE_INTEGER distance, position;
    HANDLE h, search;
    DWORD count;
    unsigned char buffer[16];

    expect("life.mkdir", CreateDirectoryA("Life", 0), 1);
    h = CreateFileA("Life\\Source.bin", GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
    expect("life.create", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) {
        expect("life.write", WriteFile(h, "abcdefgh", 8, &count, 0), 1);
        expect("life.write.count", count, 8);
        expect("life.close", CloseHandle(h), 1);
    }
    expect_bytes("life.reopen.bytes", source, "abcdefgh", 8);
    h = CreateFileW(source, GENERIC_READ | GENERIC_WRITE, 0, 0, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0);
    expect("life.reopen.w", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) {
        distance.QuadPart = 3;
        position.QuadPart = -1;
        expect("life.seek.ex", SetFilePointerEx(h, distance, &position, FILE_BEGIN), 1);
        expect("life.seek.low", position.LowPart, 3);
        expect("life.seek.high", position.HighPart, 0);
        expect("life.set.eof", SetEndOfFile(h), 1);
        expect("life.eof.size", GetFileSize(h, 0), 3);
        expect("life.eof.close", CloseHandle(h), 1);
    }
    expect_bytes("life.eof.bytes", source, "abc", 3);
    expect("life.eof.stat", GetFileAttributesExW(source, GetFileExInfoStandard, &stat), 1);
    expect("life.eof.stat.size", stat.nFileSizeLow, 3);
    search = FindFirstFileW(source, &found);
    expect("life.eof.find", search != INVALID_HANDLE_VALUE, 1);
    if (search != INVALID_HANDLE_VALUE) {
        expect("life.eof.find.size", found.nFileSizeLow, 3);
        FindClose(search);
    }
    h = CreateFileW(source, GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
    expect("life.truncate", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) {
        expect("life.truncate.size", GetFileSize(h, 0), 0);
        expect("life.rewrite", WriteFile(h, "XY", 2, &count, 0), 1);
        expect("life.rewrite.count", count, 2);
        CloseHandle(h);
    }
    expect_bytes("life.rewrite.bytes", source, "XY", 2);

    h = CreateFileW(target, GENERIC_WRITE, 0, 0, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
    expect("life.target.create", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) { WriteFile(h, "destination", 11, &count, 0); CloseHandle(h); }
    expect_error("life.rename.collision", MoveFileA("Life\\Source.bin", "Life\\Target.bin"), ERROR_ALREADY_EXISTS);
    expect_bytes("life.collision.source", source, "XY", 2);
    expect_bytes("life.collision.target", target, "destination", 11);
    expect_error("life.replace.missing", MoveFileExW(L"Life\\Missing.bin", target, MOVEFILE_REPLACE_EXISTING), ERROR_FILE_NOT_FOUND);
    expect_bytes("life.failed.replace.target", target, "destination", 11);
    expect("life.target.readonly", SetFileAttributesA("Life\\Target.bin", FILE_ATTRIBUTE_READONLY), 1);
    expect_error("life.replace.readonly", MoveFileExW(source, target, MOVEFILE_REPLACE_EXISTING), ERROR_ACCESS_DENIED);
    expect_bytes("life.readonly.source", source, "XY", 2);
    expect_bytes("life.readonly.target", target, "destination", 11);
    expect("life.target.writable", SetFileAttributesW(target, FILE_ATTRIBUTE_NORMAL), 1);
    expect("life.replace", MoveFileExW(source, target, MOVEFILE_REPLACE_EXISTING), 1);
    expect("life.rename.source.hidden", GetFileAttributesW(source), INVALID_FILE_ATTRIBUTES);
    expect_bytes("life.replace.bytes", target, "XY", 2);
    expect("life.rename.w", MoveFileW(target, L"Life\\Renamed.bin"), 1);
    expect_bytes("life.rename.bytes", L"Life\\Renamed.bin", "XY", 2);

    h = CreateFileA("Life\\Renamed.bin", GENERIC_READ, 0, 0, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0);
    expect("io.readonly.open", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) {
        expect_error("io.readonly.write", WriteFile(h, "bad", 3, &count, 0), ERROR_ACCESS_DENIED);
        expect("io.failed.count", count, 0);
        expect_error("io.readonly.eof", SetEndOfFile(h), ERROR_ACCESS_DENIED);
        distance.QuadPart = 0;
        expect("io.failed.seek", SetFilePointerEx(h, distance, &position, FILE_CURRENT), 1);
        expect("io.failed.position", position.LowPart, 0);
        expect_error("io.bad.output", ReadFile(h, (void *)0x50000000, 1, &count, 0), ERROR_NOACCESS);
        expect("io.bad.output.seek", SetFilePointerEx(h, distance, &position, FILE_CURRENT), 1);
        expect("io.bad.output.position", position.LowPart, 0);
        distance.QuadPart = 0x100000002LL;
        expect("io.seek64", SetFilePointerEx(h, distance, &position, FILE_BEGIN), 1);
        expect("io.seek64.low", position.LowPart, 2);
        expect("io.seek64.high", position.HighPart, 1);
        distance.QuadPart = -1;
        expect_error("io.negative.seek", SetFilePointerEx(h, distance, &position, FILE_BEGIN), ERROR_NEGATIVE_SEEK);
        distance.QuadPart = 0;
        expect("io.seek.unchanged", SetFilePointerEx(h, distance, &position, FILE_CURRENT), 1);
        expect("io.seek.unchanged.high", position.HighPart, 1);
        expect("io.read.beyond.eof", ReadFile(h, buffer, sizeof(buffer), &count, 0), 1);
        expect("io.read.beyond.count", count, 0);
        CloseHandle(h);
    }
    expect_error("io.bad.handle", WriteFile((HANDLE)0x1234, "bad", 3, &count, 0), ERROR_INVALID_HANDLE);
    expect("io.bad.handle.count", count, 0);
    expect("life.delete", DeleteFileA("Life\\Renamed.bin"), 1);
    expect_error("life.delete.missing", DeleteFileW(L"Life\\Renamed.bin"), ERROR_FILE_NOT_FOUND);
    expect("life.rmdir", RemoveDirectoryW(L"Life"), 1);
}

/* A second launch of this same PE checks committed storage after a remount. */
static void persistence(void) {
    HANDLE h;
    DWORD count;
    LARGE_INTEGER distance;
    expect("persist.dir", CreateDirectoryW(L"PersistEmpty", 0), 1);
    h = CreateFileW(L"Data\\Mixed.DAT", GENERIC_WRITE, 0, 0, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0);
    expect("persist.base.open", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) {
        expect("persist.base.write", WriteFile(h, "NEW", 3, &count, 0), 1);
        expect("persist.base.truncate", SetEndOfFile(h), 1);
        CloseHandle(h);
    }
    expect("persist.base.replace", MoveFileExW(L"Data\\Mixed.DAT", L"Data\\Caf\u00e9.bin", MOVEFILE_REPLACE_EXISTING), 1);
    expect("persist.base.delete", DeleteFileW(L"Data\\\u96ea.bin"), 1);
    h = CreateFileA("PersistOnly.bin", GENERIC_WRITE, 0, 0, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
    expect("persist.overlay.create", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) {
        expect("persist.overlay.write", WriteFile(h, "overlay-tail", 12, &count, 0), 1);
        distance.QuadPart = 7;
        expect("persist.overlay.seek", SetFilePointerEx(h, distance, 0, FILE_BEGIN), 1);
        expect("persist.overlay.truncate", SetEndOfFile(h), 1);
        CloseHandle(h);
    }
    expect("persist.overlay.rename", MoveFileA("PersistOnly.bin", "PersistFinal.bin"), 1);
    expect("persist.overlay.attrs", SetFileAttributesW(L"PersistFinal.bin", FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY), 1);
    h = CreateFileA("Persist.ready", GENERIC_WRITE, 0, 0, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
    expect("persist.marker", h != INVALID_HANDLE_VALUE, 1);
    if (h != INVALID_HANDLE_VALUE) CloseHandle(h);
}

static void persistence_verify(void) {
    WIN32_FILE_ATTRIBUTE_DATA info;
    WIN32_FIND_DATAW found;
    HANDLE search;
    expect("remount.source.deleted", GetFileAttributesW(L"Data\\Mixed.DAT"), INVALID_FILE_ATTRIBUTES);
    expect("remount.base.deleted", GetFileAttributesW(L"Data\\\u96ea.bin"), INVALID_FILE_ATTRIBUTES);
    expect_bytes("remount.base.replaced", L"Data\\Caf\u00e9.bin", "NEW", 3);
    expect("remount.overlay.old.deleted", GetFileAttributesA("PersistOnly.bin"), INVALID_FILE_ATTRIBUTES);
    expect_bytes("remount.overlay.bytes", L"PersistFinal.bin", "overlay", 7);
    expect("remount.overlay.stat", GetFileAttributesExW(L"PersistFinal.bin", GetFileExInfoStandard, &info), 1);
    expect("remount.overlay.size", info.nFileSizeLow, 7);
    expect("remount.overlay.attrs", info.dwFileAttributes, FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY);
    search = FindFirstFileW(L"PersistFinal.bin", &found);
    expect("remount.overlay.find", search != INVALID_HANDLE_VALUE, 1);
    if (search != INVALID_HANDLE_VALUE) {
        expect("remount.overlay.find.size", found.nFileSizeLow, 7);
        expect("remount.overlay.find.name", wide_equal(found.cFileName, L"PersistFinal.bin"), 1);
        FindClose(search);
    }
    expect("remount.empty.dir", GetFileAttributesW(L"PersistEmpty") & FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_DIRECTORY);
    expect_error("remount.readonly.delete", DeleteFileA("PersistFinal.bin"), ERROR_ACCESS_DENIED);
}

static void metadata(void) {
    WIN32_FILE_ATTRIBUTE_DATA info = {0};
    WIN32_FIND_DATAA find_a;
    WIN32_FIND_DATAW find_w;
    WCHAR path[260], expected[260];
    HANDLE search;
    DWORD count, attributes, length, i;

    expect_bytes("stat.empty.mounted", L"MountedEmpty.bin", "", 0);

    expect("stat.case.a", GetFileAttributesExA("dAtA\\mixed.dat", GetFileExInfoStandard, &info), 1);
    expect("stat.size.a", info.nFileSizeLow, 8);
    expect("stat.size.high", info.nFileSizeHigh, 0);
    expect("stat.unicode.w", GetFileAttributesExW(L"Data\\\u96ea.bin", GetFileExInfoStandard, &info), 1);
    expect("stat.unicode.size", info.nFileSizeLow, 4);
    expect("stat.ansi.a", GetFileAttributesExA("Data\\Caf\xe9.bin", GetFileExInfoStandard, &info), 1);
    expect("stat.ansi.size", info.nFileSizeLow, 3);

    expect("mkdir.a", CreateDirectoryA("Empty", 0), 1);
    attributes = GetFileAttributesW(L"Empty");
    expect("mkdir.visible", attributes == INVALID_FILE_ATTRIBUTES ? 0 : attributes & FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_DIRECTORY);
    expect_error("mkdir.exists", CreateDirectoryW(L"Empty", 0), ERROR_ALREADY_EXISTS);
    expect_error("mkdir.parent", CreateDirectoryA("Missing\\Child", 0), ERROR_PATH_NOT_FOUND);
    expect("mkdir.w", CreateDirectoryW(L"Empty\\\u96ea", 0), 1);
    expect_error("rmdir.nonempty", RemoveDirectoryA("Empty"), ERROR_DIR_NOT_EMPTY);
    expect("rmdir.w", RemoveDirectoryW(L"Empty\\\u96ea"), 1);
    expect("rmdir.a", RemoveDirectoryA("Empty"), 1);
    expect("rmdir.hidden", GetFileAttributesA("Empty"), INVALID_FILE_ATTRIBUTES);

    expect("cwd.w", SetCurrentDirectoryW(L"Data"), 1);
    expect_error("cwd.missing", SetCurrentDirectoryA("Missing"), ERROR_FILE_NOT_FOUND);
    length = GetCurrentDirectoryW(260, expected);
    for (i = 0; i <= 10; ++i) expected[length + i] = L"\\Mixed.DAT"[i];
    expect("path.relative.length", GetFullPathNameW(L"C:Mixed.DAT", 260, path, 0) - root_length, 14);
    expect("path.relative.value", wide_equal(path, expected), 1);
    expect_error("rmdir.file", RemoveDirectoryW(L"Mixed.DAT"), ERROR_DIRECTORY);

    search = FindFirstFileA("Caf*.bin", &find_a);
    expect("find.a", search != INVALID_HANDLE_VALUE, 1);
    if (search != INVALID_HANDLE_VALUE) {
        expect("find.a.size", find_a.nFileSizeLow, 3);
        expect("find.a.encoding", (unsigned char)find_a.cFileName[3], 0xe9);
        expect_error("find.a.end", FindNextFileA(search, &find_a), ERROR_NO_MORE_FILES);
        expect("find.a.close", FindClose(search), 1);
    }
    search = FindFirstFileW(L"*", &find_w);
    expect("find.w", search != INVALID_HANDLE_VALUE, 1);
    count = 0;
    if (search != INVALID_HANDLE_VALUE) {
        do {
            if (!(find_w.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) ++count;
        } while (FindNextFileW(search, &find_w));
        expect("find.w.end", GetLastError(), ERROR_NO_MORE_FILES);
        expect("find.w.close", FindClose(search), 1);
    }
    expect("find.w.count", count, 3);
    expect("cwd.a", SetCurrentDirectoryA("."), 1);
    expect("cwd.restore", SetCurrentDirectoryW(fixture_root), 1);
}

void __stdcall entry(void) {
    root_length = GetCurrentDirectoryW(260, fixture_root);
    if (root_length && fixture_root[root_length - 1] != '\\') {
        fixture_root[root_length++] = '\\';
        fixture_root[root_length] = 0;
    }
    if (GetFileAttributesA("Persist.ready") != INVALID_FILE_ATTRIBUTES) {
        persistence_verify();
    } else {
        metadata();
        dispositions();
        legacy_io();
        unicode_mutations();
        lifecycle();
        persistence();
        persistence_verify();
    }
    printf("VFS_RESULT checks=%u failures=%u\n", checks, failures);
    ExitProcess(failures ? 1 : 0);
}
