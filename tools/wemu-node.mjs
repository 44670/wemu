#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "..");
const defaultWasm = path.join(repo, "target/wasm32-unknown-unknown/release/wemu.wasm");
const RUN_TIMEOUT = 0;
const RUN_WAITING = 1;
const RUN_ASYNC_IO = 2;
const RUN_STOP_BASE = 10;

function usage() {
  console.error(
    [
      "usage: node tools/wemu-node.mjs --exe HOST_EXE [--guest-exe C:\\\\game.exe]",
      "       [--wasm target/wasm32-unknown-unknown/release/wemu.wasm]",
      "       [--mount C=/host/dir] [--file C:\\\\path=host/file]",
      "       [--async-vfs] [--max-insns N] [--frontend-fps N] [--screenshot out.png]",
      "       [--vfs-delay-first-ms N] (async storage diagnostic)",
      "       [--no-screenshot]",
      "       [--snapshot-json out.json]",
      "       [--trace fs,gdi,ddraw,alloc]",
    ].join("\n"),
  );
}

function parseArgs(argv) {
  const cfg = {
    wasm: defaultWasm,
    exe: "",
    guestExe: "",
    mounts: [],
    files: [],
    asyncVfs: false,
    vfsDelayFirstMs: 0,
    maxInsns: 1_000_000,
    screenshot: "/tmp/wemu-wasm.png",
    snapshotJson: "",
    width: 640,
    height: 480,
    frontendFps: 60,
    traceFlags: 0,
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) {
        throw new Error(`${arg} needs a value`);
      }
      return argv[++i];
    };
    switch (arg) {
      case "--help":
      case "-h":
        usage();
        process.exit(0);
        break;
      case "--wasm":
        cfg.wasm = next();
        break;
      case "--exe":
        cfg.exe = next();
        break;
      case "--guest-exe":
        cfg.guestExe = next();
        break;
      case "--mount":
        cfg.mounts.push(parseMount(next()));
        break;
      case "--file":
        cfg.files.push(parseFile(next()));
        break;
      case "--async-vfs":
        cfg.asyncVfs = true;
        break;
      case "--vfs-delay-first-ms":
        cfg.vfsDelayFirstMs = parseCount(next(), arg);
        break;
      case "--max-insns":
        cfg.maxInsns = parseCount(next(), arg);
        break;
      case "--screenshot":
        cfg.screenshot = next();
        break;
      case "--no-screenshot":
        cfg.screenshot = "";
        break;
      case "--snapshot-json":
        cfg.snapshotJson = next();
        break;
      case "--width":
        cfg.width = parseCount(next(), arg);
        break;
      case "--height":
        cfg.height = parseCount(next(), arg);
        break;
      case "--frontend-fps":
        cfg.frontendFps = parseCount(next(), arg);
        break;
      case "--trace":
        cfg.traceFlags = parseTraceFlags(next());
        break;
      default:
        throw new Error(`unknown argument ${arg}`);
    }
  }
  if (!cfg.exe) {
    throw new Error("--exe is required");
  }
  return cfg;
}

function parseTraceFlags(value) {
  let flags = 0;
  for (const part of value.split(",")) {
    switch (part.trim().toLowerCase()) {
      case "":
        break;
      case "fs":
        flags |= 1 << 0;
        break;
      case "alloc":
        flags |= 1 << 1;
        break;
      case "ddraw":
        flags |= 1 << 2;
        break;
      case "gdi":
        flags |= 1 << 3;
        break;
      default:
        throw new Error(`unknown trace flag ${part}`);
    }
  }
  return flags >>> 0;
}

function parseCount(value, name) {
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed) || parsed < 0) {
    throw new Error(`invalid ${name}: ${value}`);
  }
  return parsed;
}

function parseMount(spec) {
  const at = spec.indexOf("=");
  if (at < 1) {
    throw new Error(`mount must look like C=/dir, got ${spec}`);
  }
  const drive = spec.slice(0, at).toUpperCase();
  if (!/^[A-Z]$/.test(drive)) {
    throw new Error(`invalid drive in mount ${spec}`);
  }
  return { drive, root: path.resolve(spec.slice(at + 1)) };
}

function parseFile(spec) {
  const at = spec.indexOf("=");
  if (at < 1) {
    throw new Error(`file must look like C:\\path=host/file, got ${spec}`);
  }
  return { guest: spec.slice(0, at), host: path.resolve(spec.slice(at + 1)) };
}

function guestPathForMount(mount, hostPath) {
  const rel = path.relative(mount.root, hostPath);
  if (rel.startsWith("..") || path.isAbsolute(rel)) {
    return null;
  }
  const guestRel = rel.split(path.sep).filter(Boolean).join("\\");
  return `${mount.drive}:\\${guestRel}`;
}

function syncPeImportPath(guest) {
  return /\.(dll|ocx)$/i.test(guest);
}

function inferGuestExe(cfg) {
  if (cfg.guestExe) {
    return cfg.guestExe;
  }
  const exe = path.resolve(cfg.exe);
  for (const mount of cfg.mounts) {
    const guest = guestPathForMount(mount, exe);
    if (guest) {
      return guest;
    }
  }
  return `C:\\${path.basename(exe)}`;
}

function listMountEntries(root) {
  const out = [root];
  const pending = [root];
  while (pending.length) {
    const current = pending.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        out.push(full);
        pending.push(full);
      } else if (entry.isFile()) {
        out.push(full);
      }
    }
  }
  return out;
}

function stopName(code) {
  return {
    0: "Running",
    10: "ExitProcess",
    11: "MaxInstructions",
    12: "Breakpoint",
    13: "HleBooted",
    14: "CpuHalted",
    15: "FrontendQuit",
    16: "Waiting",
  }[code] ?? `Unknown(${code})`;
}

function isStopResult(code) {
  return code >= RUN_STOP_BASE;
}

function runResultName(code) {
  switch (code) {
    case RUN_TIMEOUT:
      return "RunTimeout";
    case RUN_WAITING:
      return "RunWaiting";
    case RUN_ASYNC_IO:
      return "RunAsyncIo";
    default:
      return stopName(code);
  }
}

const encoder = new TextEncoder();
const decoder = new TextDecoder();

// This adapter only executes Rust-issued byte/record operations. Rust owns
// path normalization, creation dispositions, attributes, and collision checks.
export class NodeVfsStore {
  constructor({ readFile = fs.readFileSync } = {}) {
    this.readFile = readFile;
    this.files = new Map();
    this.overlay = new Map();
    this.nodes = new Map();
  }

  bytes(key) {
    if (this.overlay.has(key)) return this.overlay.get(key);
    return this.files.has(key) ? new Uint8Array(this.readFile(this.files.get(key))) : null;
  }

  execute(request) {
    const { kind, path: key, target, display, attrs, offset, len, data } = request;
    const requiredBytes = () => {
      const bytes = this.bytes(key);
      if (bytes === null) throw Object.assign(new Error("missing storage entry"), { code: "ENOENT" });
      return bytes;
    };
    const record = { display, attrs };
    switch (kind) {
      case 1: {
        const bytes = requiredBytes().slice(offset, offset + len);
        return { transferred: bytes.length, data: bytes };
      }
      case 2: {
        const source = requiredBytes();
        const end = offset + data.length;
        const bytes = new Uint8Array(Math.max(source.length, end));
        bytes.set(source);
        bytes.set(data, offset);
        this.overlay.set(key, bytes);
        this.nodes.set(key, record);
        return { transferred: data.length };
      }
      case 3:
        this.overlay.set(key, new Uint8Array(0));
        this.nodes.set(key, record);
        break;
      case 4: {
        const source = requiredBytes();
        const bytes = new Uint8Array(offset);
        bytes.set(source.subarray(0, offset));
        this.overlay.set(key, bytes);
        this.nodes.set(key, record);
        break;
      }
      case 5: {
        const bytes = requiredBytes().slice();
        this.overlay.set(target, bytes);
        this.nodes.set(target, record);
        if (target !== key) {
          this.overlay.set(key, null);
          this.nodes.set(key, null);
        }
        break;
      }
      case 6:
        requiredBytes();
        this.overlay.set(key, null);
        this.nodes.set(key, null);
        break;
      case 7:
      case 9:
        this.nodes.set(key, record);
        break;
      case 8:
        this.nodes.set(key, null);
        break;
      default:
        throw Object.assign(new Error("unsupported storage request"), { code: "ENOTSUP" });
    }
    return { transferred: 0 };
  }
}

export function serviceNodeVfsRequest(request, store, complete) {
  let reply;
  let status = 0;
  try {
    reply = store.execute(request);
  } catch (error) {
    status = { ENOENT: 2, ENOTDIR: 3, EACCES: 5, EPERM: 5, ENOSPC: 112, ENOTSUP: 50 }[error.code]
      || (error instanceof RangeError ? 8 : 31);
    reply = { transferred: 0 };
  }
  complete(request.id, status, reply.transferred, reply.data || new Uint8Array(0));
}

async function main() {
  const cfg = parseArgs(process.argv.slice(2));
  const wasmBytes = fs.readFileSync(cfg.wasm);
  let e = null;
  const imports = {
    env: {
      wemu_console_log(ptr, len) {
        if (e) {
          console.log(decoder.decode(new Uint8Array(e.memory.buffer, ptr, len)));
        }
      },
      wemu_now_ms() {
        return performance.now();
      },
      wemu_canvas_text() {
        return 0;
      },
    },
  };
  const instantiateStarted = performance.now();
  const { instance } = await WebAssembly.instantiate(wasmBytes, imports);
  const instantiateMs = performance.now() - instantiateStarted;
  e = instance.exports;
  const handle = e.wemu_new(cfg.width, cfg.height);
  if (!handle) {
    throw new Error("wemu_new failed");
  }
  if (cfg.traceFlags) {
    e.wemu_set_hle_trace_flags(cfg.traceFlags);
  }

  const readUtf8 = (ptr, len) => decoder.decode(new Uint8Array(e.memory.buffer, ptr, len));
  const lastError = () => readUtf8(e.wemu_last_error_ptr(handle), e.wemu_last_error_len(handle));
  const lastHle = () => readUtf8(e.wemu_last_hle_ptr(handle), e.wemu_last_hle_len(handle));
  const check = (rc, label) => {
    if (rc < 0) {
      throw new Error(`${label}: ${lastError()}`);
    }
    return rc;
  };
  if (cfg.frontendFps) {
    check(
      e.wemu_set_frontend_timing(
        handle,
        cfg.frontendFps,
        Math.round(1_000_000 / cfg.frontendFps),
      ),
      "set frontend timing",
    );
  }
  const withBytes = (bytes, fn) => {
    const ptr = e.wemu_alloc(bytes.length);
    if (!ptr && bytes.length) {
      throw new Error(`wemu_alloc(${bytes.length}) failed`);
    }
    new Uint8Array(e.memory.buffer, ptr, bytes.length).set(bytes);
    try {
      return fn(ptr, bytes.length);
    } finally {
      e.wemu_free(ptr, bytes.length);
    }
  };
  const withString = (text, fn) => withBytes(encoder.encode(text), fn);
  const lastBlob = () => readUtf8(e.wemu_blob_ptr(handle), e.wemu_blob_len(handle));
  const guestPathKey = (guest) => withString(guest, (pathPtr, pathLen) => {
    check(e.wemu_guest_path_key(handle, pathPtr, pathLen), `key ${guest}`);
    return lastBlob();
  });
  const addFile = (guest, host) => {
    const data = fs.readFileSync(host);
    withString(guest, (pathPtr, pathLen) => {
      const dataPtr = e.wemu_alloc(data.length);
      if (!dataPtr && data.length) throw new Error(`wemu_alloc(${data.length}) failed`);
      new Uint8Array(e.memory.buffer, dataPtr, data.length).set(data);
      // Transfer this allocation to Rust, avoiding a second full file copy in
      // the fixed wasm heap. Rust owns and frees it after the call.
      check(e.wemu_add_file_owned(handle, pathPtr, pathLen, dataPtr, data.length), `add ${guest}`);
    });
  };
  const addMetadata = (guest, attrs) => withString(guest, (ptr, len) => {
    check(e.wemu_add_vfs_metadata(handle, ptr, len, attrs), `metadata ${guest}`);
  });
  const vfsStore = new NodeVfsStore();
  const addAsyncFile = (guest, host) => {
    const size = fs.statSync(host).size;
    const lo = size >>> 0;
    const hi = Math.floor(size / 0x100000000) >>> 0;
    withString(guest, (pathPtr, pathLen) => {
      check(
        e.wemu_add_async_file(handle, pathPtr, pathLen, lo, hi, 0),
        `add async ${guest}`,
      );
    });
    vfsStore.files.set(guestPathKey(guest), host);
  };
  const completeVfs = (id, status, transferred, data = new Uint8Array(0)) => {
    withBytes(data, (ptr, len) => {
      check(
        e.wemu_complete_vfs_request(handle, id, status, transferred, ptr, len),
        `complete VFS ${id}`,
      );
    });
  };
  const vfsInFlight = new Map();
  let vfsFailure = null;
  let vfsRequests = 0;
  let vfsPeakInFlight = 0;
  let acceptVfsCompletions = true;
  const serviceVfsRequest = () => {
    const id = e.wemu_pending_vfs_request_id(handle);
    const kind = e.wemu_pending_vfs_request_kind(handle);
    if (!id || !kind) {
      return false;
    }
    const guest = readUtf8(
      e.wemu_pending_vfs_request_path_ptr(handle),
      e.wemu_pending_vfs_request_path_len(handle),
    );
    const readField = (field) => readUtf8(
      e[`wemu_pending_vfs_request_${field}_ptr`](handle),
      e[`wemu_pending_vfs_request_${field}_len`](handle),
    );
    const dataLen = e.wemu_pending_vfs_request_data_len(handle);
    const request = {
      id, kind, path: guest,
      target: readField("target"), display: readField("display"),
      attrs: e.wemu_pending_vfs_request_attrs(handle),
      offset: (e.wemu_pending_vfs_request_offset_lo(handle) >>> 0)
        + (e.wemu_pending_vfs_request_offset_hi(handle) >>> 0) * 0x100000000,
      len: e.wemu_pending_vfs_request_len(handle) >>> 0,
      data: new Uint8Array(e.memory.buffer, e.wemu_pending_vfs_request_data_ptr(handle), dataLen).slice(),
    };
    check(e.wemu_start_vfs_request(handle, id), `start VFS ${id}`);
    const delay = vfsRequests++ === 0 ? cfg.vfsDelayFirstMs : 0;
    const task = new Promise((resolve) => setTimeout(resolve, delay)).then(() => {
      serviceNodeVfsRequest(request, vfsStore, (...reply) => {
        if (acceptVfsCompletions) completeVfs(...reply);
      });
    }).catch((error) => { vfsFailure = error; }).finally(() => vfsInFlight.delete(id));
    vfsInFlight.set(id, task);
    vfsPeakInFlight = Math.max(vfsPeakInFlight, vfsInFlight.size);
    return true;
  };

  if (cfg.asyncVfs) {
    check(e.wemu_enable_async_vfs_writes(handle), "enable async VFS writes");
  }

  let mounted = 0;
  for (const mount of cfg.mounts) {
    for (const host of listMountEntries(mount.root)) {
      const guest = guestPathForMount(mount, host);
      const stat = fs.statSync(host);
      if (stat.isDirectory()) {
        addMetadata(guest, 0x10);
        continue;
      }
      if (cfg.asyncVfs) {
        addAsyncFile(guest, host);
        if (syncPeImportPath(guest)) {
          addFile(guest, host);
        }
      } else {
        addFile(guest, host);
      }
      addMetadata(guest, (stat.mode & 0o222) === 0 ? 1 : 0x80);
      mounted++;
    }
  }
  for (const file of cfg.files) {
    if (cfg.asyncVfs) {
      addAsyncFile(file.guest, file.host);
      if (syncPeImportPath(file.guest)) {
        addFile(file.guest, file.host);
      }
    } else {
      addFile(file.guest, file.host);
    }
    mounted++;
  }

  const guestExe = inferGuestExe(cfg);
  const exeBytes = fs.readFileSync(cfg.exe);
  withString(guestExe, (pathPtr, pathLen) => {
    withBytes(exeBytes, (exePtr, exeLen) => {
      check(e.wemu_load_exe(handle, pathPtr, pathLen, exePtr, exeLen), "load exe");
    });
  });

  const currentInsns = () => e.wemu_insns_lo(handle) + e.wemu_insns_hi(handle) * 0x1_0000_0000;
  let stop = 0;
  let lastRun = RUN_TIMEOUT;
  let nextWakeMs = 0xffffffff;
  const runStarted = performance.now();
  while (currentInsns() < cfg.maxInsns) {
    if (vfsFailure) throw vfsFailure;
    const result = check(e.wemu_run(handle, 0, 0), "emu_run");
    lastRun = result;
    if (result === RUN_ASYNC_IO) {
      if (!serviceVfsRequest()) {
        throw new Error("emu_run returned async I/O without a pending VFS request");
      }
      continue;
    }
    if (result === RUN_WAITING) {
      nextWakeMs = e.wemu_next_wake_ms(handle) >>> 0;
      if (vfsInFlight.size) {
        const ready = [...vfsInFlight.values()];
        let deadline;
        if (nextWakeMs !== 0xffffffff) ready.push(new Promise((resolve) => {
          deadline = setTimeout(resolve, Math.max(1, nextWakeMs));
        }));
        try { await Promise.race(ready); }
        finally { clearTimeout(deadline); }
        continue;
      }
      if (nextWakeMs !== 0xffffffff) {
        await new Promise((resolve) => setTimeout(resolve, Math.max(1, nextWakeMs)));
        continue;
      }
      break;
    }
    if (result === RUN_TIMEOUT) {
      // A runnable CPU worker must not keep Node storage completions queued
      // forever. This host yield preserves Rust's current guest and quota.
      if (vfsInFlight.size) await new Promise((resolve) => setImmediate(resolve));
      continue;
    }
    if (isStopResult(result)) {
      stop = result;
      break;
    }
    throw new Error(`unknown emu_run result ${result}`);
  }
  const runMs = performance.now() - runStarted;
  acceptVfsCompletions = false;
  await Promise.all(vfsInFlight.values());
  if (vfsFailure) throw vfsFailure;

  if (cfg.snapshotJson) {
    const snapshotPtr = e.wemu_snapshot_json_ptr(handle);
    const snapshotLen = e.wemu_snapshot_json_len(handle);
    fs.writeFileSync(cfg.snapshotJson, readUtf8(snapshotPtr, snapshotLen));
  }

  if (cfg.screenshot) {
    check(e.wemu_screenshot_png(handle), "screenshot");
    const pngPtr = e.wemu_blob_ptr(handle);
    const pngLen = e.wemu_blob_len(handle);
    fs.writeFileSync(cfg.screenshot, new Uint8Array(e.memory.buffer, pngPtr, pngLen));
  }

  const insns = currentInsns();
  const exitCode = e.wemu_exit_code(handle);
  process.stdout.write(readUtf8(e.wemu_output_ptr(handle), e.wemu_output_len(handle)));
  console.log(
    `wemu wasm stopped=${stopName(stop)} run_result=${runResultName(lastRun)} next_wake_ms=${nextWakeMs} exit_code=${exitCode} insns=${insns} instantiate_ms=${instantiateMs.toFixed(3)} run_ms=${runMs.toFixed(3)} eip=${e
      .wemu_eip(handle)
      .toString(16)
      .padStart(8, "0")} eax=${e.wemu_reg(handle, 0).toString(16).padStart(8, "0")} esp=${e
      .wemu_reg(handle, 4)
      .toString(16)
      .padStart(8, "0")} last_hle=${lastHle() || "-"} mounted_files=${mounted} vfs_requests=${vfsRequests} vfs_peak_in_flight=${vfsPeakInFlight} screenshot=${
      cfg.screenshot || "-"
    }`,
  );
  e.wemu_destroy(handle);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((err) => {
    console.error(err.message);
    process.exit(1);
  });
}
