import * as zip from "./zip.min.js";

const WASM_URL = new URL("./wemu.wasm", import.meta.url);
const SCHEDULER_FPS = 30;
const SCHEDULER_MICROSECONDS_PER_TICK = Math.round(1_000_000 / SCHEDULER_FPS);
const RUN_TIMER_MS = 33;
const RUN_CALLBACK_BUDGET_MS = 500;
const IN_MEMORY_ZIP_LIMIT = 64 * 1024 * 1024;
const LOG_PREFIX = "[wemu]";
const SLOW_RUN_LOG_MS = 100;
const ERR_DISP_FEATURE = "err_disp";
const ERR_DISP_SCHEMA_VERSION = 1;
const ERR_DISP_MAX_REPORT_BYTES = 128 * 1024;
const RUN_TIMEOUT = 0;
const RUN_WAITING = 1;
const RUN_ASYNC_IO = 2;
const RUN_STOP_BASE = 10;
const STOP_EXIT_PROCESS = 10;

const STOP_NAMES = new Map([
  [0, "Running"],
  [10, "ExitProcess"],
  [11, "MaxInstructions"],
  [12, "Breakpoint"],
  [13, "HleBooted"],
  [14, "CpuHalted"],
  [15, "FrontendQuit"],
  [16, "Waiting"],
]);
const REG_EAX = 0;
const REG_ECX = 1;
const REG_EDX = 2;
const REG_EBX = 3;
const REG_ESP = 4;
const REG_EBP = 5;
const REG_ESI = 6;
const REG_EDI = 7;
const VFS_READ = 1;
const VFS_WRITE = 2;
const ERROR_FILE_NOT_FOUND = 2;
const ERROR_ACCESS_DENIED = 5;
const RUN_INPUT_RECORD_BYTES = 16;
const RUN_EVENT_KEY_DOWN = 7;
const RUN_EVENT_KEY_UP = 8;
const RUN_EVENT_TEXT_CHAR = 9;
const RUN_EVENT_MOUSE_MOVE_HWND = 10;
const RUN_EVENT_MOUSE_DOWN_HWND = 11;
const RUN_EVENT_MOUSE_UP_HWND = 12;
const RUN_EVENT_MOUSE_RIGHT_DOWN_HWND = 13;
const RUN_EVENT_MOUSE_RIGHT_UP_HWND = 14;
const RUN_EVENT_MENU_COMMAND = 15;
const WS_THICKFRAME = 0x0004_0000;
const WS_DLGFRAME = 0x0040_0000;
const WS_BORDER = 0x0080_0000;
const WS_CAPTION = WS_BORDER | WS_DLGFRAME;
const KEY_NAME_TO_VK = new Map([
  ["Backspace", 0x08],
  ["Tab", 0x09],
  ["Enter", 0x0d],
  ["Shift", 0x10],
  ["Control", 0x11],
  ["Alt", 0x12],
  ["Escape", 0x1b],
  [" ", 0x20],
  ["ArrowLeft", 0x25],
  ["ArrowUp", 0x26],
  ["ArrowRight", 0x27],
  ["ArrowDown", 0x28],
  ["Delete", 0x2e],
  ["Home", 0x24],
  ["End", 0x23],
  ["F1", 0x70],
  ["F2", 0x71],
  ["F3", 0x72],
  ["F4", 0x73],
  ["F5", 0x74],
  ["F6", 0x75],
  ["F7", 0x76],
  ["F8", 0x77],
  ["F9", 0x78],
  ["F10", 0x79],
  ["F11", 0x7a],
  ["F12", 0x7b],
]);

const encoder = new TextEncoder();
const decoder = new TextDecoder();
const errDispReportUrl = (() => {
  const params = new URLSearchParams(location.search);
  const queryUrl = params.get("err_disp_report");
  const metaUrl = document.querySelector("meta[name='wemu-err-disp-report-url']")?.content;
  const globalUrl = window.WEMU_ERR_DISP_REPORT_URL;
  const url = String(queryUrl || globalUrl || metaUrl || "").trim();
  return /^(0|false|off)$/i.test(url) ? "" : url;
})();
const gdiDecoder = (() => {
  const codepage = new URLSearchParams(location.search).get("codepage") || "big5";
  try {
    return new TextDecoder(codepage);
  } catch {
    return new TextDecoder("windows-1252");
  }
})();

const gdiTextRaster = {
  canvas: null,
  ctx: null,
  width: 0,
  height: 0,
};

function logInfo(message, detail) {
  if (detail === undefined) {
    console.info(`${LOG_PREFIX} ${message}`);
  } else {
    console.info(`${LOG_PREFIX} ${message}`, detail);
  }
}

function logWarn(message, detail) {
  if (detail === undefined) {
    console.warn(`${LOG_PREFIX} ${message}`);
  } else {
    console.warn(`${LOG_PREFIX} ${message}`, detail);
  }
}

function logError(message, err) {
  console.error(`${LOG_PREFIX} ${message}`, err);
}

function gdiRasterContext(width, height) {
  if (!gdiTextRaster.canvas) {
    gdiTextRaster.canvas = typeof OffscreenCanvas === "function"
      ? new OffscreenCanvas(width, height)
      : document.createElement("canvas");
    gdiTextRaster.ctx = gdiTextRaster.canvas.getContext("2d", { willReadFrequently: true });
  }
  if (gdiTextRaster.width !== width || gdiTextRaster.height !== height) {
    gdiTextRaster.canvas.width = width;
    gdiTextRaster.canvas.height = height;
    gdiTextRaster.width = width;
    gdiTextRaster.height = height;
  }
  return gdiTextRaster.ctx;
}

function colorrefRgb(colorref) {
  return {
    r: colorref & 0xff,
    g: (colorref >>> 8) & 0xff,
    b: (colorref >>> 16) & 0xff,
  };
}

function surfaceStride(bpp) {
  if (bpp <= 8) return 1;
  if (bpp <= 16) return 2;
  if (bpp <= 24) return 3;
  return 4;
}

function measureCanvasText(ctx, text, extra) {
  if (!extra) {
    return ctx.measureText(text).width;
  }
  let width = 0;
  let glyphs = 0;
  for (const ch of text) {
    if (glyphs) {
      width += extra;
    }
    width += ctx.measureText(ch).width;
    glyphs += 1;
  }
  return Math.max(0, width);
}

function fillCanvasText(ctx, text, x, y, extra) {
  if (!extra) {
    ctx.fillText(text, x, y);
    return;
  }
  let cursor = x;
  let glyphs = 0;
  for (const ch of text) {
    if (glyphs) {
      cursor += extra;
    }
    ctx.fillText(ch, cursor, y);
    cursor += ctx.measureText(ch).width;
    glyphs += 1;
  }
}

function blend(src, dst, alpha) {
  return Math.round((src * alpha + dst * (255 - alpha)) / 255);
}

function writeCanvasTextPixel(memory, offset, bpp, srcR, srcG, srcB, alpha, colorref) {
  if (!alpha || offset < 0 || offset + surfaceStride(bpp) > memory.length) {
    return;
  }
  if (bpp <= 8) {
    if (alpha > 64) {
      memory[offset] = Math.max(1, colorref & 0xff);
    }
    return;
  }
  if (bpp <= 16) {
    const old = memory[offset] | (memory[offset + 1] << 8);
    const dstR = ((old >>> 11) & 0x1f) * 255 / 31;
    const dstG = ((old >>> 5) & 0x3f) * 255 / 63;
    const dstB = (old & 0x1f) * 255 / 31;
    const r = blend(srcR, dstR, alpha);
    const g = blend(srcG, dstG, alpha);
    const b = blend(srcB, dstB, alpha);
    const packed = ((r >>> 3) << 11) | ((g >>> 2) << 5) | (b >>> 3);
    memory[offset] = packed & 0xff;
    memory[offset + 1] = packed >>> 8;
    return;
  }
  const dstB = memory[offset];
  const dstG = memory[offset + 1];
  const dstR = memory[offset + 2];
  memory[offset] = blend(srcB, dstB, alpha);
  memory[offset + 1] = blend(srcG, dstG, alpha);
  memory[offset + 2] = blend(srcR, dstR, alpha);
  if (bpp > 24) {
    memory[offset + 3] = 0;
  }
}

function drawCanvasTextToSurface(
  api,
  surfaceBuffer,
  surfaceWidth,
  surfaceHeight,
  pitch,
  bpp,
  textPtr,
  textLen,
  x,
  y,
  fontHeight,
  extra,
  colorref,
  clipLeft,
  clipTop,
  clipRight,
  clipBottom,
) {
  if (!api || !textLen || !surfaceWidth || !surfaceHeight) {
    return 0;
  }
  const ctx = gdiRasterContext(surfaceWidth, surfaceHeight);
  const memory = new Uint8Array(api.memory.buffer);
  const text = gdiDecoder.decode(new Uint8Array(api.memory.buffer, textPtr, textLen));
  const { r, g, b } = colorrefRgb(colorref);
  const size = Math.max(1, Math.min(fontHeight | 0, 200));
  const leftClip = Math.max(0, Math.min(surfaceWidth, clipLeft | 0));
  const topClip = Math.max(0, Math.min(surfaceHeight, clipTop | 0));
  const rightClip = Math.max(leftClip, Math.min(surfaceWidth, clipRight | 0));
  const bottomClip = Math.max(topClip, Math.min(surfaceHeight, clipBottom | 0));
  if (rightClip <= leftClip || bottomClip <= topClip) {
    return 1;
  }

  ctx.font = `${size}px "MingLiU", "PMingLiU", "SimSun", sans-serif`;
  ctx.textBaseline = "top";
  ctx.textAlign = "left";
  ctx.fillStyle = `rgb(${r} ${g} ${b})`;
  const width = Math.ceil(measureCanvasText(ctx, text, extra | 0)) + 4;
  const copyLeft = Math.max(leftClip, Math.floor(x) - 2);
  const copyTop = Math.max(topClip, Math.floor(y) - 2);
  const copyRight = Math.min(rightClip, Math.ceil(x + width) + 2);
  const copyBottom = Math.min(bottomClip, Math.ceil(y + size * 1.35) + 2);
  if (copyRight <= copyLeft || copyBottom <= copyTop) {
    return 1;
  }

  ctx.clearRect(copyLeft, copyTop, copyRight - copyLeft, copyBottom - copyTop);
  ctx.save();
  ctx.beginPath();
  ctx.rect(leftClip, topClip, rightClip - leftClip, bottomClip - topClip);
  ctx.clip();
  fillCanvasText(ctx, text, x, y, extra | 0);
  ctx.restore();

  const image = ctx.getImageData(copyLeft, copyTop, copyRight - copyLeft, copyBottom - copyTop);
  const data = image.data;
  const stride = surfaceStride(bpp);
  for (let row = 0; row < image.height; row += 1) {
    for (let col = 0; col < image.width; col += 1) {
      const src = (row * image.width + col) * 4;
      const alpha = data[src + 3];
      if (!alpha) {
        continue;
      }
      const dst = surfaceBuffer + (copyTop + row) * pitch + (copyLeft + col) * stride;
      writeCanvasTextPixel(memory, dst, bpp, data[src], data[src + 1], data[src + 2], alpha, colorref);
    }
  }
  return 1;
}

function eventKeyToVk(key) {
  if (KEY_NAME_TO_VK.has(key)) {
    return KEY_NAME_TO_VK.get(key);
  }
  if (key.length === 1) {
    const upper = key.toUpperCase();
    if (/^[A-Z0-9]$/.test(upper)) {
      return upper.charCodeAt(0);
    }
  }
  return null;
}

function isTextKey(event) {
  return event.key.length === 1 && !event.ctrlKey && !event.altKey && !event.metaKey;
}

async function loadWasmModule(onStatus) {
  onStatus("Loading emulator");
  const started = performance.now();
  logInfo("loading wasm", { url: String(WASM_URL) });
  const response = await fetch(WASM_URL);
  if (!response.ok) {
    throw new Error(`fetch ${WASM_URL}: HTTP ${response.status}`);
  }
  logInfo("wasm fetched", {
    status: response.status,
    bytes: Number(response.headers.get("content-length")) || null,
  });
  if (WebAssembly.compileStreaming) {
    try {
      onStatus("Preparing emulator");
      const module = await WebAssembly.compileStreaming(response.clone());
      logInfo("wasm compiled", { streaming: true, ms: Math.round(performance.now() - started) });
      return module;
    } catch (err) {
      if (!/mime|content-type/i.test(String(err))) {
        throw err;
      }
      logWarn("wasm compileStreaming fallback", String(err));
    }
  }
  onStatus("Preparing emulator");
  const module = await WebAssembly.compile(await response.arrayBuffer());
  logInfo("wasm compiled", { streaming: false, ms: Math.round(performance.now() - started) });
  return module;
}

function wasmImports(getApi) {
  return {
    env: {
      wemu_console_log(ptr, len) {
        const api = getApi();
        if (api) {
          console.log(`${LOG_PREFIX} ${decoder.decode(new Uint8Array(api.memory.buffer, ptr, len))}`);
        }
      },
      wemu_now_ms() {
        return performance.now();
      },
      wemu_canvas_text(...args) {
        return drawCanvasTextToSurface(getApi(), ...args);
      },
    },
  };
}

class Wemu {
  static preload(onStatus = () => {}) {
    if (!Wemu.modulePromise) {
      Wemu.modulePromise = loadWasmModule(onStatus);
    }
    return Wemu.modulePromise;
  }

  static async create() {
    const started = performance.now();
    const module = await Wemu.preload();
    let api = null;
    const instance = await WebAssembly.instantiate(module, wasmImports(() => api));
    api = instance.exports;
    const handle = api.wemu_new(640, 480);
    if (!handle) {
      throw new Error("wemu_new failed");
    }
    const timingRc = api.wemu_set_frontend_timing(
      handle,
      SCHEDULER_FPS,
      SCHEDULER_MICROSECONDS_PER_TICK,
    );
    if (timingRc < 0) {
      throw new Error("wemu_set_frontend_timing failed");
    }
    logInfo("emulator created", { handle, ms: Math.round(performance.now() - started) });
    return new Wemu(api, handle);
  }

  constructor(api, handle) {
    this.api = api;
    this.handle = handle;
    this.vfs = null;
    this.runInput = [];
  }

  destroy() {
    if (this.vfs?.close) {
      this.vfs.close();
    }
    this.vfs = null;
    if (this.handle) {
      this.api.wemu_destroy(this.handle);
      this.handle = 0;
    }
  }

  check(rc, label) {
    if (rc < 0) {
      const detail = this.readString(
        this.api.wemu_last_error_ptr(this.handle),
        this.api.wemu_last_error_len(this.handle),
      );
      throw new Error(detail ? `${label}: ${detail}` : `${label} failed`);
    }
    return rc;
  }

  addFile(guestPath, bytes) {
    this.withOwnedBytes(bytes, (dataPtr, dataLen) => {
      this.withString(guestPath, (pathPtr, pathLen) => {
        this.check(
          this.api.wemu_add_file_owned(this.handle, pathPtr, pathLen, dataPtr, dataLen),
          `add ${guestPath}`,
        );
      });
    });
  }

  addAsyncFile(guestPath, size, writable = false) {
    const lo = size >>> 0;
    const hi = Math.floor(size / 0x1_0000_0000) >>> 0;
    this.withString(guestPath, (pathPtr, pathLen) => {
      this.check(
        this.api.wemu_add_async_file(
          this.handle,
          pathPtr,
          pathLen,
          lo,
          hi,
          writable ? 1 : 0,
        ),
        `add async ${guestPath}`,
      );
    });
  }

  enableAsyncVfsWrites() {
    this.check(this.api.wemu_enable_async_vfs_writes(this.handle), "enable async VFS writes");
  }

  guestPathKey(guestPath) {
    return this.withString(guestPath, (pathPtr, pathLen) => {
      this.check(this.api.wemu_guest_path_key(this.handle, pathPtr, pathLen), `key ${guestPath}`);
      return this.readString(
        this.api.wemu_blob_ptr(this.handle),
        this.api.wemu_blob_len(this.handle),
      );
    });
  }

  setVfs(vfs) {
    this.vfs = vfs;
  }

  loadExe(guestPath, bytes) {
    const started = performance.now();
    this.withBytes(bytes, (exePtr, exeLen) => {
      this.withString(guestPath, (pathPtr, pathLen) => {
        this.check(
          this.api.wemu_load_exe(this.handle, pathPtr, pathLen, exePtr, exeLen),
          "load exe",
        );
      });
    });
    logInfo("exe loaded", {
      path: guestPath,
      bytes: bytes.length,
      ms: Math.round(performance.now() - started),
    });
  }

  emuRun() {
    const started = performance.now();
    const input = this.takeRunInputBytes();
    const result = this.withBytes(input, (ptr, len) => (
      this.check(this.api.wemu_run(this.handle, ptr, len), "emu_run")
    ));
    const ms = performance.now() - started;
    if (ms >= SLOW_RUN_LOG_MS && performance.now() - lastSlowRunLogAt >= 1000) {
      lastSlowRunLogAt = performance.now();
      logWarn("slow emu_run", { ms: Math.round(ms), result });
    }
    return result;
  }

  nextWakeMs() {
    return this.api.wemu_next_wake_ms
      ? this.api.wemu_next_wake_ms(this.handle) >>> 0
      : 0xffff_ffff;
  }

  pendingVfsRequest() {
    const id = this.api.wemu_pending_vfs_request_id(this.handle);
    const kind = this.api.wemu_pending_vfs_request_kind(this.handle);
    if (!id || !kind) {
      return null;
    }
    const lo = BigInt(this.api.wemu_pending_vfs_request_offset_lo(this.handle) >>> 0);
    const hi = BigInt(this.api.wemu_pending_vfs_request_offset_hi(this.handle) >>> 0);
    const dataPtr = this.api.wemu_pending_vfs_request_data_ptr(this.handle);
    const dataLen = this.api.wemu_pending_vfs_request_data_len(this.handle);
    const data = dataPtr && dataLen
      ? new Uint8Array(new Uint8Array(this.api.memory.buffer, dataPtr, dataLen))
      : new Uint8Array(0);
    return {
      id,
      kind,
      path: this.readString(
        this.api.wemu_pending_vfs_request_path_ptr(this.handle),
        this.api.wemu_pending_vfs_request_path_len(this.handle),
      ),
      offset: Number((hi << 32n) | lo),
      len: this.api.wemu_pending_vfs_request_len(this.handle),
      data,
    };
  }

  completeVfsRequest(id, status, transferred, data = new Uint8Array(0)) {
    this.withBytes(data, (ptr, len) => {
      this.check(
        this.api.wemu_complete_vfs_request(this.handle, id, status, transferred, ptr, len),
        `complete VFS request ${id}`,
      );
    });
  }

  async serviceVfsRequest() {
    const request = this.pendingVfsRequest();
    if (!request) {
      return false;
    }
    if (request.kind === VFS_READ) {
      const data = this.vfs ? await this.vfs.read(request.path, request.offset, request.len) : null;
      if (!data) {
        logWarn("vfs read miss", {
          id: request.id,
          path: request.path,
          offset: request.offset,
          len: request.len,
        });
        this.completeVfsRequest(request.id, ERROR_FILE_NOT_FOUND, 0);
        return true;
      }
      this.completeVfsRequest(request.id, 0, data.length, data);
      return true;
    }
    if (request.kind === VFS_WRITE) {
      if (!this.vfs) {
        logWarn("vfs write denied without mounted vfs", {
          id: request.id,
          path: request.path,
          offset: request.offset,
          len: request.data.length,
        });
        this.completeVfsRequest(request.id, ERROR_ACCESS_DENIED, 0);
        return true;
      }
      const written = await this.vfs.write(request.path, request.offset, request.data);
      this.completeVfsRequest(request.id, 0, written);
      return true;
    }
    logWarn("unknown vfs request", { id: request.id, kind: request.kind, path: request.path });
    this.completeVfsRequest(request.id, ERROR_ACCESS_DENIED, 0);
    return true;
  }

  mouseMoveHwnd(hwnd, x, y) {
    this.queueRunInput(RUN_EVENT_MOUSE_MOVE_HWND, hwnd, x, y);
  }

  mouseDownHwnd(hwnd, x, y) {
    this.queueRunInput(RUN_EVENT_MOUSE_DOWN_HWND, hwnd, x, y);
  }

  mouseUpHwnd(hwnd, x, y) {
    this.queueRunInput(RUN_EVENT_MOUSE_UP_HWND, hwnd, x, y);
  }

  mouseRightDownHwnd(hwnd, x, y) {
    this.queueRunInput(RUN_EVENT_MOUSE_RIGHT_DOWN_HWND, hwnd, x, y);
  }

  mouseRightUpHwnd(hwnd, x, y) {
    this.queueRunInput(RUN_EVENT_MOUSE_RIGHT_UP_HWND, hwnd, x, y);
  }

  menuCommand(hwnd, command) {
    this.queueRunInput(RUN_EVENT_MENU_COMMAND, hwnd, command);
  }

  keyDown(vk) {
    this.queueRunInput(RUN_EVENT_KEY_DOWN, vk);
  }

  keyUp(vk) {
    this.queueRunInput(RUN_EVENT_KEY_UP, vk);
  }

  text(value) {
    for (const ch of value) {
      this.queueRunInput(RUN_EVENT_TEXT_CHAR, ch.codePointAt(0));
    }
  }

  queueRunInput(kind, a = 0, b = 0, c = 0) {
    if (kind === RUN_EVENT_MOUSE_MOVE_HWND && this.runInput.length >= 4) {
      const index = this.runInput.length - 4;
      if (
        this.runInput[index] === kind &&
        this.runInput[index + 1] === (a >>> 0)
      ) {
        this.runInput[index + 1] = a >>> 0;
        this.runInput[index + 2] = b >>> 0;
        this.runInput[index + 3] = c >>> 0;
        return;
      }
    }
    this.runInput.push(kind >>> 0, a >>> 0, b >>> 0, c >>> 0);
  }

  takeRunInputBytes() {
    const words = this.runInput;
    this.runInput = [];
    const bytes = new Uint8Array((words.length / 4) * RUN_INPUT_RECORD_BYTES);
    const view = new DataView(bytes.buffer);
    for (let i = 0; i < words.length; i++) {
      view.setUint32(i * 4, words[i] >>> 0, true);
    }
    return bytes;
  }

  hasSnapshotRenderer() {
    return Boolean(
      this.api.wemu_snapshot_json_ptr &&
      this.api.wemu_snapshot_json_len &&
      this.api.wemu_surface_rgba_rect &&
      this.api.wemu_surface_rgba_ptr &&
      this.api.wemu_surface_rgba_len
    );
  }

  snapshot() {
    if (!this.hasSnapshotRenderer()) {
      return null;
    }
    const ptr = this.api.wemu_snapshot_json_ptr(this.handle);
    const len = this.api.wemu_snapshot_json_len(this.handle);
    if (!ptr || !len) {
      return null;
    }
    return JSON.parse(this.readString(ptr, len));
  }

  surfaceImage(surface, rect) {
    const width = Math.max(0, (rect.right | 0) - (rect.left | 0));
    const height = Math.max(0, (rect.bottom | 0) - (rect.top | 0));
    if (!width || !height) {
      return null;
    }
    this.check(
      this.api.wemu_surface_rgba_rect(
        this.handle,
        surface >>> 0,
        rect.left | 0,
        rect.top | 0,
        rect.right | 0,
        rect.bottom | 0,
      ),
      "surface readback",
    );
    const ptr = this.api.wemu_surface_rgba_ptr(this.handle);
    const len = this.api.wemu_surface_rgba_len(this.handle);
    const expected = width * height * 4;
    if (!ptr || len < expected) {
      throw new Error(`surface readback returned ${len} bytes, expected ${expected}`);
    }
    const rgba = new Uint8ClampedArray(this.api.memory.buffer, ptr, expected);
    return new ImageData(new Uint8ClampedArray(rgba), width, height);
  }

  ackSnapshot(snapshot) {
    if (!this.api.wemu_ack_present || !snapshot) {
      return;
    }
    const generation = BigInt(Math.trunc(snapshot.generation || 0));
    const lo = Number(generation & 0xffff_ffffn) >>> 0;
    const hi = Number((generation >> 32n) & 0xffff_ffffn) >>> 0;
    const rc = this.api.wemu_ack_present(this.handle, lo, hi);
    if (rc < 0) {
      this.check(rc, "ack present");
    }
  }

  pngBlob() {
    this.check(this.api.wemu_screenshot_png(this.handle), "screenshot");
    const ptr = this.api.wemu_blob_ptr(this.handle);
    const len = this.api.wemu_blob_len(this.handle);
    const bytes = new Uint8Array(this.api.memory.buffer, ptr, len);
    return new Blob([new Uint8Array(bytes)], { type: "image/png" });
  }

  output() {
    return this.readString(
      this.api.wemu_output_ptr(this.handle),
      this.api.wemu_output_len(this.handle),
    );
  }

  lastError() {
    return this.readString(
      this.api.wemu_last_error_ptr(this.handle),
      this.api.wemu_last_error_len(this.handle),
    );
  }

  lastHle() {
    return this.readString(
      this.api.wemu_last_hle_ptr(this.handle),
      this.api.wemu_last_hle_len(this.handle),
    );
  }

  missingHleReport() {
    return this.readString(
      this.api.wemu_missing_hle_report_ptr(this.handle),
      this.api.wemu_missing_hle_report_len(this.handle),
    );
  }

  stats() {
    const lo = BigInt(this.api.wemu_insns_lo(this.handle) >>> 0);
    const hi = BigInt(this.api.wemu_insns_hi(this.handle) >>> 0);
    const regs = {
      eax: this.api.wemu_reg(this.handle, REG_EAX),
      ecx: this.api.wemu_reg(this.handle, REG_ECX),
      edx: this.api.wemu_reg(this.handle, REG_EDX),
      ebx: this.api.wemu_reg(this.handle, REG_EBX),
      esp: this.api.wemu_reg(this.handle, REG_ESP),
      ebp: this.api.wemu_reg(this.handle, REG_EBP),
      esi: this.api.wemu_reg(this.handle, REG_ESI),
      edi: this.api.wemu_reg(this.handle, REG_EDI),
    };
    return {
      stop: this.api.wemu_stop_reason(this.handle),
      exitCode: this.api.wemu_exit_code(this.handle),
      insns: ((hi << 32n) | lo).toString(),
      eip: this.api.wemu_eip(this.handle),
      eflags: this.api.wemu_eflags(this.handle),
      ...regs,
      regs,
    };
  }

  withString(text, fn) {
    return this.withBytes(encoder.encode(text), fn);
  }

  withBytes(bytes, fn) {
    const ptr = this.api.wemu_alloc(bytes.length);
    if (!ptr && bytes.length) {
      throw new Error(`wemu_alloc(${bytes.length}) failed`);
    }
    new Uint8Array(this.api.memory.buffer, ptr, bytes.length).set(bytes);
    try {
      return fn(ptr, bytes.length);
    } finally {
      this.api.wemu_free(ptr, bytes.length);
    }
  }

  withOwnedBytes(bytes, fn) {
    const ptr = this.api.wemu_alloc(bytes.length);
    if (!ptr && bytes.length) {
      throw new Error(`wemu_alloc(${bytes.length}) failed`);
    }
    new Uint8Array(this.api.memory.buffer, ptr, bytes.length).set(bytes);
    let owned = true;
    try {
      const result = fn(ptr, bytes.length);
      owned = false;
      return result;
    } finally {
      if (owned) {
        this.api.wemu_free(ptr, bytes.length);
      }
    }
  }

  readString(ptr, len) {
    if (!ptr || !len) {
      return "";
    }
    return decoder.decode(new Uint8Array(this.api.memory.buffer, ptr, len));
  }
}

const MOUNT_ROOT = "C:\\mnt";

const els = {
  zipFile: document.getElementById("zipFile"),
  loadButton: document.getElementById("loadButton"),
  idleLoadButton: document.getElementById("idleLoadButton"),
  pauseButton: document.getElementById("pauseButton"),
  shotButton: document.getElementById("shotButton"),
  status: document.getElementById("status"),
  statusDetail: document.getElementById("statusDetail"),
  progress: document.getElementById("progress"),
  currentGame: document.getElementById("currentGame"),
  stopValue: document.getElementById("stopValue"),
  insnsValue: document.getElementById("insnsValue"),
  eipValue: document.getElementById("eipValue"),
  eaxValue: document.getElementById("eaxValue"),
  espValue: document.getElementById("espValue"),
  guestOutput: document.getElementById("guestOutput"),
  desktop: document.getElementById("desktop"),
  exeDialog: document.getElementById("exeDialog"),
  exeChoices: document.getElementById("exeChoices"),
  exeCancel: document.getElementById("exeCancel"),
  errDispDialog: document.getElementById("errDispDialog"),
  errDispTitle: document.getElementById("errDispTitle"),
  errDispSummary: document.getElementById("errDispSummary"),
  errDispJson: document.getElementById("errDispJson"),
  errDispReportStatus: document.getElementById("errDispReportStatus"),
  errDispReportButton: document.getElementById("errDispReportButton"),
  errDispClose: document.getElementById("errDispClose"),
};

const desktopWindows = new Map();
const suppressedMenuKeyups = new Set();
let popupMenuState = null;
let runtime = null;
let running = false;
let runTimer = 0;
let runBusy = false;
let layoutRefreshRaf = 0;
let lastSlowRunLogAt = 0;
let wasmReady = false;
let busy = true;
let exeChoiceResolve = null;
let currentApp = null;
let lastErrDispReport = null;
const useTouchEvents = "ontouchstart" in window || typeof TouchEvent !== "undefined";
const pointerButtons = new Map();
const pointerCaptureHwnds = new Map();

function scheduleRun() {
  if (runTimer) {
    return;
  }
  runTimer = window.setTimeout(runTimerCallback, RUN_TIMER_MS);
}

function stopRunLoop() {
  if (runTimer) {
    window.clearTimeout(runTimer);
    runTimer = 0;
  }
}

function scheduleLayoutRefresh() {
  if (!runtime || layoutRefreshRaf) {
    return;
  }
  layoutRefreshRaf = window.requestAnimationFrame(() => {
    layoutRefreshRaf = 0;
    if (runtime) {
      renderFrame();
    }
  });
}

function scheduleSettledLayoutRefresh() {
  scheduleLayoutRefresh();
  window.setTimeout(scheduleLayoutRefresh, 250);
}

function setStatus(text, detail = "", error = false) {
  if (els.status) {
    els.status.textContent = text;
    els.status.classList.toggle("error", error);
  }
  if (els.statusDetail) {
    els.statusDetail.textContent = detail;
    els.statusDetail.classList.toggle("error", error);
  }
}

function setBusy(value, progress = 0) {
  busy = value;
  document.body.classList.toggle("is-busy", busy);
  if (els.progress) {
    els.progress.hidden = !busy;
    els.progress.value = Math.max(0, Math.min(1, progress));
  }
  updateButtons();
}

function updateButtons() {
  if (els.loadButton) {
    els.loadButton.disabled = busy || !wasmReady;
  }
  if (els.idleLoadButton) {
    els.idleLoadButton.disabled = busy || !wasmReady;
  }
  if (els.pauseButton) {
    els.pauseButton.disabled = !runtime || busy;
    els.pauseButton.textContent = running ? "Pause" : "Resume";
  }
  if (els.shotButton) {
    els.shotButton.disabled = !runtime || busy;
  }
  document.body.classList.toggle("has-runtime", Boolean(runtime));
}

function hex32(value) {
  return (value >>> 0).toString(16).padStart(8, "0");
}

function stopLabel(code, exitCode = 0) {
  const label = STOP_NAMES.get(code) ?? `Unknown(${code})`;
  return code === STOP_EXIT_PROCESS ? `${label}(${exitCode})` : label;
}

function errDispStopKind(code) {
  switch (code) {
    case 10:
      return "process_exit";
    case 11:
      return "max_instructions";
    case 12:
      return "breakpoint";
    case 13:
      return "hle_booted";
    case 14:
      return "cpu_halted";
    case 15:
      return "frontend_quit";
    case 16:
      return "waiting";
    default:
      return "stopped";
  }
}

function errDispHasMissingHle(report) {
  return Boolean(report?.runtime?.missingHle) || /missing HLE/i.test(report?.message || "");
}

function errDispIsCpuError(report) {
  const message = report?.message || "";
  const wasmLastError = report?.runtime?.wasmLastError || "";
  return report?.kind === "cpu_halted" ||
    /(^|:\s*)cpu error:/i.test(message) ||
    /(^|:\s*)cpu error:/i.test(wasmLastError);
}

function errDispTitle(report) {
  if (errDispHasMissingHle(report)) {
    return "HLE API Not Implemented";
  }
  if (report?.kind === "process_exit") {
    return "Process Exited";
  }
  if (errDispIsCpuError(report)) {
    return "CPU Error";
  }
  return ERR_DISP_FEATURE;
}

function safeRead(fn, fallback = null) {
  try {
    return fn();
  } catch {
    return fallback;
  }
}

function parseJsonOrNull(text) {
  if (!text) {
    return null;
  }
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

function errorToJson(err) {
  if (!err) {
    return null;
  }
  return {
    name: err.name || err.constructor?.name || "Error",
    message: err.message || String(err),
    stack: err.stack || "",
  };
}

function cpuReport(stats) {
  if (!stats) {
    return null;
  }
  return {
    eip: hex32(stats.eip),
    eflags: hex32(stats.eflags),
    regs: {
      eax: hex32(stats.eax),
      ecx: hex32(stats.ecx),
      edx: hex32(stats.edx),
      ebx: hex32(stats.ebx),
      esp: hex32(stats.esp),
      ebp: hex32(stats.ebp),
      esi: hex32(stats.esi),
      edi: hex32(stats.edi),
    },
  };
}

function browserReport() {
  return {
    href: `${location.origin}${location.pathname}`,
    userAgent: navigator.userAgent,
    platform: navigator.platform || "",
    language: navigator.language || "",
    pointerEvent: Boolean(window.PointerEvent),
    touchEvent: useTouchEvents,
    webAssembly: Boolean(window.WebAssembly),
    serviceWorker: "serviceWorker" in navigator,
  };
}

function runtimeReport(runtimeValue) {
  if (!runtimeValue) {
    return null;
  }
  const stats = safeRead(() => runtimeValue.stats());
  const wasmLastError = safeRead(() => runtimeValue.lastError(), "");
  const lastHle = safeRead(() => runtimeValue.lastHle(), "");
  const missingHleText = safeRead(() => runtimeValue.missingHleReport(), "");
  return {
    stop: stats ? {
      code: stats.stop,
      name: STOP_NAMES.get(stats.stop) ?? `Unknown(${stats.stop})`,
      exitCode: stats.exitCode,
    } : null,
    insns: stats?.insns ?? null,
    cpu: cpuReport(stats),
    lastHle,
    wasmLastError,
    missingHle: parseJsonOrNull(missingHleText) || missingHleText || null,
    guestOutput: safeRead(() => runtimeValue.output(), ""),
  };
}

function errDispReport(kind, message, runtimeValue, err = null, extra = {}) {
  const stats = safeRead(() => runtimeValue?.stats());
  return {
    v: ERR_DISP_SCHEMA_VERSION,
    feature: ERR_DISP_FEATURE,
    kind,
    message,
    stop: stats ? {
      code: stats.stop,
      name: stopLabel(stats.stop, stats.exitCode),
      exitCode: stats.exitCode,
    } : null,
    app: currentApp,
    runtime: runtimeReport(runtimeValue),
    error: errorToJson(err),
    browser: browserReport(),
    generatedAt: new Date().toISOString(),
    ...extra,
  };
}

function errDispSetReportStatus(text, error = false) {
  if (els.errDispReportStatus) {
    els.errDispReportStatus.textContent = text;
    els.errDispReportStatus.classList.toggle("error", error);
  }
}

async function errDispSend(report = lastErrDispReport) {
  if (!report) {
    return;
  }
  if (!errDispReportUrl) {
    errDispSetReportStatus("Report endpoint is not configured");
    return;
  }
  const body = JSON.stringify(report);
  if (body.length > ERR_DISP_MAX_REPORT_BYTES) {
    errDispSetReportStatus(`Report too large: ${body.length} bytes`, true);
    return;
  }
  errDispSetReportStatus("Reporting");
  try {
    const response = await fetch(errDispReportUrl, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body,
      keepalive: body.length <= 60 * 1024,
    });
    const text = await response.text();
    if (!response.ok) {
      throw new Error(`HTTP ${response.status}${text ? `: ${text}` : ""}`);
    }
    const reply = parseJsonOrNull(text);
    errDispSetReportStatus(reply?.id ? `Reported: ${reply.id}` : "Reported");
  } catch (err) {
    errDispSetReportStatus(`Report failed: ${err.message}`, true);
    logWarn("err_disp report failed", err);
  }
}

function errDispShow(report) {
  lastErrDispReport = report;
  const json = JSON.stringify(report, null, 2);
  if (els.errDispTitle) {
    els.errDispTitle.textContent = errDispTitle(report);
  }
  if (els.errDispSummary) {
    els.errDispSummary.textContent = `${report.kind}: ${report.message}`;
  }
  if (els.errDispJson) {
    els.errDispJson.textContent = json;
  }
  if (els.errDispReportButton) {
    els.errDispReportButton.disabled = !errDispReportUrl;
  }
  errDispSetReportStatus(errDispReportUrl ? "Report ready" : "Report endpoint is not configured");
  if (els.errDispDialog?.showModal && !els.errDispDialog.open) {
    els.errDispDialog.showModal();
  }
  if (report.kind === "process_exit") {
    logInfo(ERR_DISP_FEATURE, report);
  } else {
    console.error(`${LOG_PREFIX} ${ERR_DISP_FEATURE}`, report);
  }
}

function normalizeArchivePath(name) {
  const parts = String(name).replaceAll("\\", "/").split("/").filter(Boolean);
  if (!parts.length || parts.some((part) => part === "." || part === ".." || part.includes(":"))) {
    return "";
  }
  return parts.join("/");
}

function guestPath(archivePath) {
  return `${MOUNT_ROOT}\\${archivePath.replaceAll("/", "\\")}`;
}

function syncPeImportPath(archivePath) {
  return /\.(dll|ocx)$/i.test(archivePath);
}

async function readArchive(file) {
  const reader = new zip.ZipReader(new zip.BlobReader(file));
  try {
    const entries = await reader.getEntries();
    const files = [];
    for (const entry of entries) {
      if (entry.directory) {
        continue;
      }
      const path = normalizeArchivePath(entry.filename);
      if (path) {
        files.push({ path, lower: path.toLowerCase(), entry });
      }
    }
    const exes = files.filter((file) => file.lower.endsWith(".exe"));
    return { reader, file, files, exes };
  } catch (err) {
    await reader.close().catch(() => {});
    throw err;
  }
}

function zipEntrySize(entry) {
  return Number(entry.uncompressedSize ?? entry.uncompressedSize64 ?? entry.size ?? 0);
}

async function extract(entry) {
  const blob = await entry.getData(new zip.BlobWriter());
  return new Uint8Array(await blob.arrayBuffer());
}

function readLe16(view, offset) {
  return view.getUint16(offset, true);
}

function readLe32(view, offset) {
  return view.getUint32(offset, true);
}

async function readBlobBytes(blob, offset, len) {
  return new Uint8Array(await blob.slice(offset, offset + len).arrayBuffer());
}

function findEndOfCentralDirectory(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  for (let pos = bytes.length - 22; pos >= 0; pos -= 1) {
    if (readLe32(view, pos) === 0x06054b50) {
      return pos;
    }
  }
  return -1;
}

async function parseZipDirectory(blob) {
  const tailLen = Math.min(blob.size, 0xffff + 22);
  const tailOffset = blob.size - tailLen;
  const tail = await readBlobBytes(blob, tailOffset, tailLen);
  const eocd = findEndOfCentralDirectory(tail);
  if (eocd < 0) {
    throw new Error("ZIP central directory not found");
  }

  const tailView = new DataView(tail.buffer, tail.byteOffset, tail.byteLength);
  const totalEntries = readLe16(tailView, eocd + 10);
  const centralSize = readLe32(tailView, eocd + 12);
  const centralOffset = readLe32(tailView, eocd + 16);
  if (totalEntries === 0xffff || centralSize === 0xffff_ffff || centralOffset === 0xffff_ffff) {
    throw new Error("ZIP64 archives are not supported by the browser VFS yet");
  }

  const central = await readBlobBytes(blob, centralOffset, centralSize);
  const view = new DataView(central.buffer, central.byteOffset, central.byteLength);
  const entries = new Map();
  let allStored = true;
  let firstNonStored = "";
  let pos = 0;
  for (let index = 0; index < totalEntries; index += 1) {
    if (pos + 46 > central.length || readLe32(view, pos) !== 0x02014b50) {
      throw new Error("ZIP central directory is truncated");
    }
    const flags = readLe16(view, pos + 8);
    const method = readLe16(view, pos + 10);
    const compressedSize = readLe32(view, pos + 20);
    const uncompressedSize = readLe32(view, pos + 24);
    const nameLen = readLe16(view, pos + 28);
    const extraLen = readLe16(view, pos + 30);
    const commentLen = readLe16(view, pos + 32);
    const localOffset = readLe32(view, pos + 42);
    const nameStart = pos + 46;
    const nameEnd = nameStart + nameLen;
    if (nameEnd > central.length) {
      throw new Error("ZIP central directory filename is truncated");
    }
    const name = decoder.decode(central.subarray(nameStart, nameEnd));
    const normalized = normalizeArchivePath(name);
    if (method !== 0) {
      allStored = false;
      firstNonStored ||= normalized || name;
    }
    if (
      compressedSize === 0xffff_ffff ||
      uncompressedSize === 0xffff_ffff ||
      localOffset === 0xffff_ffff
    ) {
      throw new Error(`${normalized || name} uses ZIP64 metadata`);
    }
    if (normalized && method === 0) {
      const local = await readBlobBytes(blob, localOffset, 30);
      const localView = new DataView(local.buffer, local.byteOffset, local.byteLength);
      if (readLe32(localView, 0) !== 0x04034b50) {
        throw new Error(`${normalized} has an invalid local ZIP header`);
      }
      const localNameLen = readLe16(localView, 26);
      const localExtraLen = readLe16(localView, 28);
      entries.set(normalized.toLowerCase(), {
        offset: localOffset + 30 + localNameLen + localExtraLen,
        size: uncompressedSize,
        flags,
      });
    }
    pos = nameEnd + extraLen + commentLen;
  }
  return { entries, allStored, firstNonStored };
}

function idbRequest(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error || new Error("IndexedDB request failed"));
  });
}

function idbAllKeys(store) {
  if (store.getAllKeys) {
    return idbRequest(store.getAllKeys());
  }
  return new Promise((resolve, reject) => {
    const keys = [];
    const request = store.openCursor();
    request.onsuccess = () => {
      const cursor = request.result;
      if (!cursor) {
        resolve(keys);
        return;
      }
      keys.push(cursor.key);
      cursor.continue();
    };
    request.onerror = () => reject(request.error || new Error("IndexedDB cursor failed"));
  });
}

async function openVfsDb() {
  if (typeof indexedDB === "undefined") {
    return null;
  }
  const request = indexedDB.open("wemu-vfs", 1);
  request.onupgradeneeded = () => {
    request.result.createObjectStore("files");
  };
  return idbRequest(request);
}

class ZipBaseVfs {
  constructor(files, reader, blob, storedEntries, keyOf) {
    this.entries = new Map();
    this.reader = reader;
    this.blob = blob;
    this.keyOf = keyOf;
    for (const file of files) {
      const guest = guestPath(file.path);
      const stored = storedEntries.get(file.path.toLowerCase());
      if (!stored) {
        throw new Error(`${file.path} is missing from the ZIP central directory`);
      }
      this.entries.set(this.keyOf(guest), {
        offset: stored.offset,
        size: stored.size || zipEntrySize(file.entry),
      });
    }
  }

  size(path) {
    return this.entries.get(this.keyOf(path))?.size ?? null;
  }

  async read(path, offset, len) {
    const key = this.keyOf(path);
    const item = this.entries.get(key);
    if (!item) {
      return null;
    }
    const start = Math.max(0, Math.min(item.size, offset));
    const end = Math.max(start, Math.min(item.size, offset + len));
    return readBlobBytes(this.blob, item.offset + start, end - start);
  }

  close() {
    this.reader?.close().catch(() => {});
    this.reader = null;
    this.blob = null;
  }
}

class MemoryOverlayVfs {
  constructor(keyOf) {
    this.files = new Map();
    this.keyOf = keyOf;
  }

  async read(path, offset, len) {
    const bytes = this.files.get(this.keyOf(path));
    if (!bytes) {
      return null;
    }
    return bytes.slice(offset, offset + len);
  }

  async write(path, offset, data, base) {
    const key = this.keyOf(path);
    let bytes = this.files.get(key);
    if (!bytes) {
      const baseSize = base.size(path);
      bytes = baseSize == null ? new Uint8Array(0) : await base.read(path, 0, baseSize);
      if (!bytes) {
        bytes = new Uint8Array(0);
      }
    }
    const end = offset + data.length;
    if (bytes.length < end) {
      const grown = new Uint8Array(end);
      grown.set(bytes);
      bytes = grown;
    } else {
      bytes = new Uint8Array(bytes);
    }
    bytes.set(data, offset);
    this.files.set(key, bytes);
    return data.length;
  }

  async entries() {
    return Array.from(this.files, ([path, bytes]) => ({
      path,
      size: bytes.length,
    }));
  }
}

class IndexedDbOverlayVfs {
  constructor(db, keyOf) {
    this.db = db;
    this.keyOf = keyOf;
  }

  async get(key) {
    const tx = this.db.transaction("files", "readonly");
    const value = await idbRequest(tx.objectStore("files").get(key));
    return value ? new Uint8Array(value) : null;
  }

  async put(key, bytes) {
    const tx = this.db.transaction("files", "readwrite");
    await idbRequest(tx.objectStore("files").put(bytes, key));
  }

  async entries() {
    const tx = this.db.transaction("files", "readonly");
    const keys = await idbAllKeys(tx.objectStore("files"));
    const out = [];
    for (const key of keys) {
      if (typeof key !== "string") {
        continue;
      }
      const bytes = await this.get(key);
      if (bytes) {
        out.push({ path: key, size: bytes.length });
      }
    }
    return out;
  }

  async read(path, offset, len) {
    const bytes = await this.get(this.keyOf(path));
    if (!bytes) {
      return null;
    }
    return bytes.slice(offset, offset + len);
  }

  async write(path, offset, data, base) {
    const key = this.keyOf(path);
    let bytes = await this.get(key);
    if (!bytes) {
      const baseSize = base.size(path);
      bytes = baseSize == null ? new Uint8Array(0) : await base.read(path, 0, baseSize);
      if (!bytes) {
        bytes = new Uint8Array(0);
      }
    }
    const end = offset + data.length;
    if (bytes.length < end) {
      const grown = new Uint8Array(end);
      grown.set(bytes);
      bytes = grown;
    } else {
      bytes = new Uint8Array(bytes);
    }
    bytes.set(data, offset);
    await this.put(key, bytes);
    return data.length;
  }

  close() {
    this.db.close();
  }
}

class LayeredVfs {
  constructor(base, overlay, keyOf) {
    this.base = base;
    this.overlay = overlay;
    this.keyOf = keyOf;
  }

  size(path) {
    return this.base.size(path);
  }

  async sizeForRegistration(path) {
    if (this.overlay.get) {
      const bytes = await this.overlay.get(this.keyOf(path));
      if (bytes) {
        return bytes.length;
      }
    }
    return this.base.size(path) ?? 0;
  }

  async overlayOnlyEntriesForRegistration() {
    const entries = await this.overlay.entries?.() || [];
    return entries.filter((entry) => this.base.size(entry.path) == null);
  }

  async read(path, offset, len) {
    const overlayBytes = await this.overlay.read(path, offset, len);
    if (overlayBytes) {
      return overlayBytes;
    }
    return this.base.read(path, offset, len);
  }

  async write(path, offset, data) {
    return this.overlay.write(path, offset, data, this.base);
  }

  close() {
    this.base.close();
    this.overlay.close?.();
  }
}

async function createArchiveVfs(files, reader, blob, storedEntries, keyOf) {
  const base = new ZipBaseVfs(files, reader, blob, storedEntries, keyOf);
  const db = await openVfsDb().catch(() => null);
  const overlay = db ? new IndexedDbOverlayVfs(db, keyOf) : new MemoryOverlayVfs(keyOf);
  return new LayeredVfs(base, overlay, keyOf);
}

function exeTitle(path) {
  const parts = path.split("/");
  return parts[parts.length - 1] || path;
}

function finishExeChoice(exe) {
  const resolve = exeChoiceResolve;
  exeChoiceResolve = null;
  if (els.exeDialog.open) {
    els.exeDialog.close();
  }
  if (resolve) {
    resolve(exe);
  }
}

function chooseExe(exes) {
  if (exes.length === 1) {
    return Promise.resolve(exes[0]);
  }
  setStatus("Choose program", `${exes.length} EXE files found`);
  els.exeChoices.replaceChildren();
  for (const exe of exes) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "exe-choice";
    const title = document.createElement("strong");
    title.textContent = exeTitle(exe.path);
    const path = document.createElement("span");
    path.textContent = exe.path;
    button.append(title, path);
    button.addEventListener("click", () => finishExeChoice(exe));
    els.exeChoices.append(button);
  }
  els.exeDialog.showModal();
  return new Promise((resolve) => {
    exeChoiceResolve = resolve;
  });
}

function clearRuntime() {
  running = false;
  stopRunLoop();
  currentApp = null;
  if (runtime) {
    logInfo("destroy runtime");
    runtime.destroy();
    runtime = null;
  }
  updateButtons();
}

async function mountArchive(wemu, archive, exe) {
  const directory = await parseZipDirectory(archive.file);
  logInfo("zip directory", {
    file: archive.file.name,
    bytes: archive.file.size,
    files: archive.files.length,
    allStored: directory.allStored,
    exe: exe.path,
  });
  if (!directory.allStored) {
    if (archive.file.size >= IN_MEMORY_ZIP_LIMIT) {
      throw new Error(
        `${directory.firstNonStored} is compressed; ZIPs 64 MB or larger must use storage mode`,
      );
    }
    logInfo("mount mode", { mode: "memory", reason: directory.firstNonStored });
    return mountArchiveInMemory(wemu, archive, exe);
  }

  logInfo("mount mode", { mode: "async-vfs" });
  const vfs = await createArchiveVfs(
    archive.files,
    archive.reader,
    archive.file,
    directory.entries,
    (path) => wemu.guestPathKey(path),
  );
  wemu.setVfs(vfs);
  wemu.enableAsyncVfsWrites();
  for (let index = 0; index < archive.files.length; index += 1) {
    const file = archive.files[index];
    const done = index + 1;
    setBusy(true, done / archive.files.length);
    setStatus("Mounting ZIP", `${done}/${archive.files.length}`);
    const guest = guestPath(file.path);
    wemu.addAsyncFile(guest, await vfs.sizeForRegistration(guest), false);
    if (syncPeImportPath(file.path)) {
      const bytes = await vfs.read(guest, 0, await vfs.sizeForRegistration(guest));
      if (bytes) {
        logInfo("preload pe import", { path: guest, bytes: bytes.length });
        wemu.addFile(guest, bytes);
      }
    }
  }
  const overlayEntries = await vfs.overlayOnlyEntriesForRegistration();
  if (overlayEntries.length) {
    logInfo("mount overlay files", { files: overlayEntries.length });
  }
  for (const entry of overlayEntries) {
    wemu.addAsyncFile(entry.path, entry.size, true);
  }
  const exeGuest = guestPath(exe.path);
  const exeBytes = await vfs.read(exeGuest, 0, await vfs.sizeForRegistration(exeGuest));
  if (!exeBytes) {
    throw new Error(`${exe.path} is missing from the ZIP VFS`);
  }
  return exeBytes;
}

async function mountArchiveInMemory(wemu, archive, exe) {
  let exeBytes = null;
  for (let index = 0; index < archive.files.length; index += 1) {
    const file = archive.files[index];
    const done = index + 1;
    setBusy(true, done / archive.files.length);
    setStatus("Extracting ZIP", `${done}/${archive.files.length}`);
    const bytes = await extract(file.entry);
    if (file.path === exe.path) {
      exeBytes = bytes;
    }
    wemu.addFile(guestPath(file.path), bytes);
  }
  if (!exeBytes) {
    throw new Error(`${exe.path} is missing from the ZIP`);
  }
  await archive.reader.close().catch(() => {});
  archive.reader = null;
  return exeBytes;
}

async function loadZipFile(file) {
  let archive = null;
  let wemu = null;
  clearRuntime();
  setBusy(true, 0);
  setStatus("Reading ZIP", file.name);
  logInfo("open zip", { name: file.name, bytes: file.size });

  try {
    archive = await readArchive(file);
    if (!archive.exes.length) {
      throw new Error("ZIP has no .exe files");
    }

    const exe = await chooseExe(archive.exes);
    if (!exe) {
      setStatus("Ready", "Load a ZIP to start");
      return;
    }

    setStatus("Starting emulator", exe.path);
    logInfo("selected exe", { path: exe.path });
    currentApp = {
      zip: { name: file.name, bytes: file.size },
      exe: { path: exe.path, guestPath: guestPath(exe.path) },
    };
    wemu = await Wemu.create();
    const exeBytes = await mountArchive(wemu, archive, exe);
    const runningExe = guestPath(exe.path);
    setStatus("Running", runningExe);
    wemu.loadExe(runningExe, exeBytes);
    logInfo("run start", { path: runningExe });
    runtime = wemu;
    wemu = null;
    archive = null;
    if (els.currentGame) {
      els.currentGame.textContent = exe.path;
    }
    running = true;
    renderFrame();
    refreshStats();
    updateButtons();
    scheduleRun();
  } catch (err) {
    errDispShow(errDispReport("startup_error", err.message, wemu || runtime, err, {
      phase: "load_zip",
    }));
    if (wemu) {
      wemu.destroy();
    }
    setStatus("Could not start", err.message, true);
    logError("startup failed", err);
  } finally {
    if (archive?.reader) {
      await archive.reader.close().catch(() => {});
    }
    setBusy(false);
  }
}

function renderFrame() {
  if (!runtime) {
    return;
  }
  if (!runtime.hasSnapshotRenderer()) {
    throw new Error("wemu.wasm does not export the snapshot presentation ABI");
  }
  renderSnapshotFrame();
}

function renderSnapshotFrame() {
  const snapshot = runtime.snapshot();
  if (!snapshot) {
    throw new Error("snapshot presentation returned no snapshot");
  }
  const surfaces = new Map((snapshot.surfaces || []).map((surface) => [surface.handle, surface]));
  const windows = (snapshot.windows || [])
    .filter((window) => !window.parent && window.visible && window.client_surface)
    .sort((a, b) => a.z - b.z);
  const layout = snapshotDisplayLayout(windows, surfaces);
  document.body.classList.add("has-snapshot-renderer");

  const live = new Set();
  for (const window of windows) {
    const surface = surfaces.get(window.client_surface);
    if (!surface) {
      continue;
    }
    live.add(window.hwnd);
    const state = ensureDesktopWindow(window);
    updateDesktopWindow(state, window, surface, layout);
    state.element.classList.toggle("wemu-window-active", window.hwnd === snapshot.active_hwnd);
  }
  for (const [hwnd, state] of desktopWindows) {
    if (!live.has(hwnd)) {
      state.element.remove();
      desktopWindows.delete(hwnd);
    }
  }
  updatePopupMenu(snapshot.popup_menu, layout);
  runtime.ackSnapshot(snapshot);
}

function snapshotDisplayLayout(windows, surfaces) {
  const hostWidth = Math.max(1, els.desktop?.clientWidth || window.innerWidth || 1);
  const hostHeight = Math.max(1, els.desktop?.clientHeight || window.innerHeight || 1);
  const display = snapshotDisplayRect(windows, surfaces);
  const scale = Math.max(0.001, Math.min(hostWidth / display.width, hostHeight / display.height));
  return {
    originX: display.left,
    originY: display.top,
    offsetX: Math.floor((hostWidth - display.width * scale) / 2),
    offsetY: Math.floor((hostHeight - display.height * scale) / 2),
    scale,
  };
}

function snapshotDisplayRect(windows, surfaces) {
  const surfaceWindows = windows
    .map((window) => ({ window, surface: surfaces.get(window.client_surface) }))
    .filter(({ surface }) => surface && surface.width > 0 && surface.height > 0);
  const ddraw = surfaceWindows
    .filter(({ window }) => window.ddraw_owned)
    .sort((a, b) => (b.surface.width * b.surface.height) - (a.surface.width * a.surface.height))[0];
  if (ddraw) {
    return {
      left: ddraw.window.rect.left | 0,
      top: ddraw.window.rect.top | 0,
      width: Math.max(1, ddraw.surface.width | 0),
      height: Math.max(1, ddraw.surface.height | 0),
    };
  }

  let left = 0;
  let top = 0;
  let right = 640;
  let bottom = 480;
  if (windows.length) {
    left = Math.min(...windows.map((window) => window.rect.left | 0));
    top = Math.min(...windows.map((window) => window.rect.top | 0));
    right = Math.max(...windows.map((window) => window.rect.right | 0));
    bottom = Math.max(...windows.map((window) => window.rect.bottom | 0));
  }
  return {
    left,
    top,
    width: Math.max(1, right - left),
    height: Math.max(1, bottom - top),
  };
}

function ensureDesktopWindow(window) {
  let state = desktopWindows.get(window.hwnd);
  if (state) {
    return state;
  }
  const element = document.createElement("div");
  element.className = "wemu-window";
  element.dataset.hwnd = String(window.hwnd);

  const titleBar = document.createElement("div");
  titleBar.className = "title-bar";
  const titleText = document.createElement("div");
  titleText.className = "title-bar-text";
  const titleControls = document.createElement("div");
  titleControls.className = "title-bar-controls";
  const closeButton = document.createElement("button");
  closeButton.type = "button";
  closeButton.tabIndex = -1;
  closeButton.setAttribute("aria-label", "Close");
  titleControls.append(closeButton);
  titleBar.append(titleText, titleControls);

  const body = document.createElement("div");
  body.className = "window-body";
  const menuBar = document.createElement("ul");
  menuBar.className = "wemu-menu-bar";
  menuBar.setAttribute("role", "menubar");
  menuBar.addEventListener("click", (event) => handleMenuClick(state, event));
  menuBar.addEventListener("pointerover", (event) => handleMenuPointerOver(state, event));
  menuBar.addEventListener("keydown", (event) => handleMenuKeyDown(state, event));
  const canvas = document.createElement("canvas");
  canvas.className = "window-client-canvas";
  canvas.dataset.hwnd = String(window.hwnd);
  const context = canvas.getContext("2d", { alpha: false });
  body.append(canvas);
  element.append(titleBar, menuBar, body);
  els.desktop.append(element);

  state = {
    hwnd: window.hwnd,
    element,
    titleText,
    menuBar,
    menuSignature: "",
    canvas,
    context,
    surface: 0,
    width: 0,
    height: 0,
    initialized: false,
    window,
  };
  desktopWindows.set(window.hwnd, state);
  return state;
}

function windowHasDecoration(window) {
  if (window.ddraw_owned) {
    return false;
  }
  return Boolean((window.style >>> 0) & (WS_CAPTION | WS_THICKFRAME));
}

function updateDesktopWindow(state, window, surface, layout) {
  state.window = window;
  const decorated = windowHasDecoration(window);
  state.element.classList.toggle("window", decorated);
  state.element.classList.toggle("wemu-window-frameless", !decorated);
  state.element.style.left = `${layout.offsetX + ((window.rect.left | 0) - layout.originX) * layout.scale}px`;
  state.element.style.top = `${layout.offsetY + ((window.rect.top | 0) - layout.originY) * layout.scale}px`;
  state.element.style.zIndex = String((window.z | 0) + 1);
  state.titleText.textContent = window.title || window.class_name || `HWND ${window.hwnd.toString(16)}`;
  updateWindowMenu(state, window.menu || []);
  if (state.surface !== surface.handle || state.width !== surface.width || state.height !== surface.height) {
    state.surface = surface.handle;
    state.width = surface.width;
    state.height = surface.height;
    state.canvas.width = Math.max(1, surface.width | 0);
    state.canvas.height = Math.max(1, surface.height | 0);
    state.canvas.dataset.surface = String(surface.handle);
    state.initialized = false;
  }
  state.canvas.style.width = `${Math.max(1, state.width * layout.scale)}px`;
  state.canvas.style.height = `${Math.max(1, state.height * layout.scale)}px`;
  state.menuBar.style.width = `${Math.max(1, state.width * layout.scale)}px`;

  const topWindowDirty = Boolean(surface.dirty_rects && surface.dirty_rects.length);
  if (!state.initialized || topWindowDirty) {
    const image = runtime.surfaceImage(surface.handle, {
      left: 0,
      top: 0,
      right: surface.width,
      bottom: surface.height,
    });
    if (image) {
      state.context.putImageData(image, 0, 0);
    }
  }
  state.initialized = true;
}

function menuTextParts(rawText) {
  const [rawLabel = "", ...shortcutParts] = String(rawText || "").split("\t");
  let label = "";
  let accessKey = "";
  let accessIndex = -1;
  for (let i = 0; i < rawLabel.length; i += 1) {
    if (rawLabel[i] !== "&") {
      label += rawLabel[i];
      continue;
    }
    if (rawLabel[i + 1] === "&") {
      label += "&";
      i += 1;
    } else if (i + 1 < rawLabel.length) {
      if (!accessKey) {
        accessKey = rawLabel[i + 1].toLocaleLowerCase();
        accessIndex = label.length;
      }
    }
  }
  return { label, shortcut: shortcutParts.join("\t"), accessKey, accessIndex };
}

function createMenuItems(items, root = false) {
  const fragment = document.createDocumentFragment();
  for (const item of items) {
    const row = document.createElement("li");
    if (item.separator) {
      row.className = "wemu-menu-separator";
      row.setAttribute("role", "separator");
      fragment.append(row);
      continue;
    }
    row.className = "wemu-menu-item";
    const children = Array.isArray(item.items) ? item.items : [];
    const button = document.createElement("button");
    const parts = menuTextParts(item.text);
    button.type = "button";
    button.className = "wemu-menu-button";
    button.tabIndex = root ? 0 : -1;
    button.disabled = !item.enabled;
    button.dataset.command = String(item.id >>> 0);
    button.dataset.accessKey = parts.accessKey;
    button.setAttribute("role", root ? "menuitem" : (item.checked ? "menuitemcheckbox" : "menuitem"));
    if (item.checked) {
      button.setAttribute("aria-checked", "true");
      row.classList.add("checked");
    }
    const label = document.createElement("span");
    label.className = "wemu-menu-label";
    if (parts.accessIndex >= 0) {
      label.append(document.createTextNode(parts.label.slice(0, parts.accessIndex)));
      const access = document.createElement("span");
      access.className = "wemu-menu-access";
      access.textContent = parts.label[parts.accessIndex];
      label.append(access, document.createTextNode(parts.label.slice(parts.accessIndex + 1)));
    } else {
      label.textContent = parts.label;
    }
    button.append(label);
    if (parts.shortcut) {
      const shortcut = document.createElement("span");
      shortcut.className = "wemu-menu-shortcut";
      shortcut.textContent = parts.shortcut;
      button.append(shortcut);
    }
    if (children.length) {
      row.classList.add("has-submenu");
      button.dataset.submenu = "1";
      button.setAttribute("aria-haspopup", "menu");
      button.setAttribute("aria-expanded", "false");
      const submenu = document.createElement("ul");
      submenu.className = "wemu-submenu";
      submenu.setAttribute("role", "menu");
      submenu.append(createMenuItems(children));
      row.append(button, submenu);
    } else {
      row.append(button);
    }
    fragment.append(row);
  }
  return fragment;
}

function updateWindowMenu(state, items) {
  const signature = JSON.stringify(items);
  if (state.menuSignature === signature) {
    return;
  }
  state.menuSignature = signature;
  state.menuBar.replaceChildren(createMenuItems(items, true));
  state.menuBar.hidden = items.length === 0;
  state.element.classList.toggle("has-menu", items.length !== 0);
}

function closeWindowMenu(state) {
  state.element.classList.remove("wemu-menu-active");
  for (const row of state.menuBar.querySelectorAll(".open")) {
    row.classList.remove("open");
    row.querySelector(":scope > .wemu-menu-button")?.setAttribute("aria-expanded", "false");
  }
  if (state.popup) {
    state.menuBar.hidden = true;
  }
}

function openMenuRow(state, row) {
  const parent = row.parentElement;
  for (const sibling of parent?.children || []) {
    if (sibling !== row && sibling.classList?.contains("open")) {
      sibling.classList.remove("open");
      sibling.querySelector(":scope > .wemu-menu-button")?.setAttribute("aria-expanded", "false");
    }
  }
  state.element.classList.add("wemu-menu-active");
  row.classList.add("open");
  row.querySelector(":scope > .wemu-menu-button")?.setAttribute("aria-expanded", "true");
}

function handleMenuClick(state, event) {
  const button = event.target.closest(".wemu-menu-button");
  if (!button || button.disabled) {
    return;
  }
  event.preventDefault();
  event.stopPropagation();
  const row = button.closest(".wemu-menu-item");
  if (button.dataset.submenu) {
    if (row.classList.contains("open")) {
      closeWindowMenu(state);
    } else {
      openMenuRow(state, row);
    }
    return;
  }
  const command = Number(button.dataset.command || 0) >>> 0;
  if (command) {
    runtime?.menuCommand(state.hwnd, command);
    scheduleRun();
  }
  closeWindowMenu(state);
  focusScreen();
}

function handleMenuPointerOver(state, event) {
  if (!state.element.classList.contains("wemu-menu-active")) {
    return;
  }
  const button = event.target.closest(".wemu-menu-button[data-submenu]");
  if (button && !button.disabled) {
    openMenuRow(state, button.closest(".wemu-menu-item"));
  }
}

function focusFirstMenuItem(row) {
  const button = row.querySelector(".wemu-submenu .wemu-menu-button:not(:disabled)");
  button?.focus({ preventScroll: true });
}

function handleMenuKeyDown(state, event) {
  const button = event.target.closest(".wemu-menu-button");
  if (!button) {
    return;
  }
  const row = button.closest(".wemu-menu-item");
  const list = row.parentElement;
  const buttons = Array.from(list.children)
    .map((child) => child.querySelector(":scope > .wemu-menu-button:not(:disabled)"))
    .filter(Boolean);
  const index = buttons.indexOf(button);
  const horizontalRoot = list === state.menuBar && !state.popup;
  const focusSibling = (offset) => {
    const next = buttons[(index + offset + buttons.length) % buttons.length];
    next?.focus({ preventScroll: true });
    if (horizontalRoot && state.element.classList.contains("wemu-menu-active")) {
      openMenuRow(state, next.closest(".wemu-menu-item"));
    }
  };
  if (event.key === "Escape") {
    closeWindowMenu(state);
    button.focus({ preventScroll: true });
  } else if (event.key === "Enter" || event.key === " " || event.key === "ArrowDown") {
    if (button.dataset.submenu) {
      openMenuRow(state, row);
      focusFirstMenuItem(row);
    } else if (event.key === "ArrowDown" && !horizontalRoot) {
      focusSibling(1);
    } else if (event.key !== "ArrowDown") {
      button.click();
    }
  } else if (event.key === "ArrowUp" && !horizontalRoot) {
    focusSibling(-1);
  } else if (event.key === "ArrowRight") {
    if (button.dataset.submenu && !horizontalRoot) {
      openMenuRow(state, row);
      focusFirstMenuItem(row);
    } else {
      focusSibling(1);
    }
  } else if (event.key === "ArrowLeft") {
    if (!horizontalRoot && !state.popup) {
      const parentButton = list.parentElement?.querySelector(":scope > .wemu-menu-button");
      list.parentElement?.classList.remove("open");
      parentButton?.focus({ preventScroll: true });
    } else {
      focusSibling(-1);
    }
  } else if (event.key.length === 1) {
    const match = buttons.find((candidate) => candidate.dataset.accessKey === event.key.toLocaleLowerCase());
    if (!match) {
      return;
    }
    if (match.dataset.submenu) {
      openMenuRow(state, match.closest(".wemu-menu-item"));
      focusFirstMenuItem(match.closest(".wemu-menu-item"));
    } else {
      match.click();
    }
  } else {
    return;
  }
  event.preventDefault();
  event.stopPropagation();
}

function handleDesktopMenuAccessKey(event) {
  const state = Array.from(desktopWindows.values()).find((entry) =>
    entry.element.classList.contains("wemu-window-active") && !entry.menuBar.hidden
  );
  if (!state) {
    return false;
  }
  const rootButtons = Array.from(state.menuBar.children)
    .map((row) => row.querySelector(":scope > .wemu-menu-button:not(:disabled)"))
    .filter(Boolean);
  if (event.key === "F10" || (event.key === "Alt" && !event.repeat)) {
    rootButtons[0]?.focus({ preventScroll: true });
    return rootButtons.length !== 0;
  }
  if (event.altKey && event.key.length === 1) {
    const button = rootButtons.find((candidate) =>
      candidate.dataset.accessKey === event.key.toLocaleLowerCase()
    );
    if (button) {
      openMenuRow(state, button.closest(".wemu-menu-item"));
      focusFirstMenuItem(button.closest(".wemu-menu-item"));
      return true;
    }
  }
  return false;
}

function updatePopupMenu(popup, layout) {
  if (!popup || !popup.items?.length) {
    popupMenuState?.element.remove();
    popupMenuState = null;
    return;
  }
  const signature = JSON.stringify(popup);
  if (!popupMenuState) {
    const element = document.createElement("ul");
    element.className = "wemu-submenu wemu-popup-menu";
    element.setAttribute("role", "menu");
    popupMenuState = {
      hwnd: popup.owner,
      element,
      menuBar: element,
      menuSignature: "",
      popup: true,
    };
    element.addEventListener("click", (event) => handleMenuClick(popupMenuState, event));
    element.addEventListener("pointerover", (event) => handleMenuPointerOver(popupMenuState, event));
    element.addEventListener("keydown", (event) => handleMenuKeyDown(popupMenuState, event));
    els.desktop.append(element);
  }
  const state = popupMenuState;
  state.hwnd = popup.owner;
  state.element.hidden = false;
  state.element.style.left = `${layout.offsetX + ((popup.rect.left | 0) - layout.originX) * layout.scale}px`;
  state.element.style.top = `${layout.offsetY + ((popup.rect.top | 0) - layout.originY) * layout.scale}px`;
  if (state.menuSignature !== signature) {
    state.menuSignature = signature;
    state.element.replaceChildren(createMenuItems(popup.items));
    state.element.querySelector(".wemu-menu-button:not(:disabled)")?.setAttribute("tabindex", "0");
  }
}

function refreshStats() {
  const hasStatsDom =
    els.stopValue ||
    els.insnsValue ||
    els.eipValue ||
    els.eaxValue ||
    els.espValue ||
    els.guestOutput;
  if (!hasStatsDom) {
    return;
  }
  if (!runtime) {
    if (els.stopValue) {
      els.stopValue.textContent = "-";
    }
    if (els.insnsValue) {
      els.insnsValue.textContent = "0";
    }
    if (els.eipValue) {
      els.eipValue.textContent = "00000000";
    }
    if (els.eaxValue) {
      els.eaxValue.textContent = "00000000";
    }
    if (els.espValue) {
      els.espValue.textContent = "00000000";
    }
    if (els.guestOutput) {
      els.guestOutput.textContent = "";
    }
    return;
  }
  const stats = runtime.stats();
  if (els.stopValue) {
    els.stopValue.textContent = stopLabel(stats.stop, stats.exitCode);
  }
  if (els.insnsValue) {
    els.insnsValue.textContent = stats.insns;
  }
  if (els.eipValue) {
    els.eipValue.textContent = hex32(stats.eip);
  }
  if (els.eaxValue) {
    els.eaxValue.textContent = hex32(stats.eax);
  }
  if (els.espValue) {
    els.espValue.textContent = hex32(stats.esp);
  }
  if (els.guestOutput) {
    els.guestOutput.textContent = runtime.output();
  }
}

async function runTimerCallback() {
  runTimer = 0;
  if (!runtime || !running) {
    return;
  }
  if (runBusy) {
    scheduleRun();
    return;
  }
  const activeRuntime = runtime;
  const deadline = performance.now() + RUN_CALLBACK_BUDGET_MS;
  runBusy = true;
  try {
    while (runtime === activeRuntime && running && performance.now() < deadline) {
      const result = activeRuntime.emuRun();
      if (runtime !== activeRuntime) {
        return;
      }
      if (result === RUN_ASYNC_IO) {
        const serviced = await activeRuntime.serviceVfsRequest();
        if (!serviced) {
          throw new Error("emu_run returned async I/O without a pending VFS request");
        }
        continue;
      }

      renderFrame();
      refreshStats();

      if (result === RUN_WAITING || result === RUN_TIMEOUT) {
        break;
      }

      if (isStopResult(result)) {
        running = false;
        renderFrame();
        refreshStats();
        const stats = runtime.stats();
        const label = stopLabel(result, stats.exitCode);
        logInfo("run stop", {
          stop: label,
          insns: stats.insns,
          eip: hex32(stats.eip),
          esp: hex32(stats.esp),
        });
        errDispShow(errDispReport(errDispStopKind(result), label, runtime));
        setStatus(label);
        updateButtons();
        return;
      }

      throw new Error(`unknown emu_run result ${result}`);
    }
  } catch (err) {
    if (runtime !== activeRuntime) {
      return;
    }
    running = false;
    errDispShow(errDispReport("runtime_error", err.message, activeRuntime, err));
    setStatus("Runtime stopped", err.message, true);
    updateButtons();
    logError("runtime stopped", err);
  } finally {
    runBusy = false;
    if (runtime === activeRuntime && running) {
      scheduleRun();
    }
  }
}

function isStopResult(result) {
  return result >= RUN_STOP_BASE;
}

function toggleRun() {
  if (!runtime) {
    return;
  }
  running = !running;
  logInfo(running ? "run resume" : "run pause");
  setStatus(running ? "Running" : "Paused");
  updateButtons();
  if (running) {
    scheduleRun();
  }
}

function desktopPointForState(state, clientX, clientY) {
  if (!state) {
    return null;
  }
  const rect = state.canvas.getBoundingClientRect();
  if (state.width <= 0 || state.height <= 0 || rect.width <= 0 || rect.height <= 0) {
    return null;
  }
  const x = Math.floor(((clientX - rect.left) / rect.width) * state.width);
  const y = Math.floor(((clientY - rect.top) / rect.height) * state.height);
  return {
    hwnd: state.hwnd,
    x: Math.max(0, Math.min(state.width - 1, x)),
    y: Math.max(0, Math.min(state.height - 1, y)),
  };
}

function desktopPointFromClient(clientX, clientY, captureHwnd = 0) {
  if (captureHwnd) {
    const point = desktopPointForState(desktopWindows.get(captureHwnd), clientX, clientY);
    if (point) {
      return point;
    }
  }
  const canvas = document.elementFromPoint(clientX, clientY)?.closest?.(".window-client-canvas");
  const hwnd = Number(canvas?.dataset.hwnd || 0);
  return desktopPointForState(desktopWindows.get(hwnd), clientX, clientY);
}

function desktopPoint(event, captureHwnd = 0) {
  return desktopPointFromClient(event.clientX, event.clientY, captureHwnd);
}

function displayPointFromClient(clientX, clientY, captureHwnd = 0) {
  return desktopPointFromClient(clientX, clientY, captureHwnd);
}

function runtimeMouseMove(point) {
  runtime.mouseMoveHwnd(point.hwnd, point.x, point.y);
}

function runtimeMouseDown(point) {
  runtime.mouseDownHwnd(point.hwnd, point.x, point.y);
}

function runtimeMouseUp(point) {
  runtime.mouseUpHwnd(point.hwnd, point.x, point.y);
}

function runtimeMouseRightDown(point) {
  runtime.mouseRightDownHwnd(point.hwnd, point.x, point.y);
}

function runtimeMouseRightUp(point) {
  runtime.mouseRightUpHwnd(point.hwnd, point.x, point.y);
}

function capturePointer(event) {
  if (els.desktop?.setPointerCapture && event.pointerId !== undefined) {
    els.desktop.setPointerCapture(event.pointerId);
  }
}

function focusScreen() {
  try {
    els.desktop.focus({ preventScroll: true });
  } catch {
    els.desktop.focus();
  }
}

function pointerHandledByTouchEvents(event) {
  return useTouchEvents && event.pointerType === "touch";
}

function pointerButton(event) {
  if (event.isPrimary === false) {
    return null;
  }
  if (pointerHandledByTouchEvents(event)) {
    return null;
  }
  if (event.pointerType === "touch" || event.pointerType === "pen" || event.button === 0) {
    return "left";
  }
  if (event.button === 2) {
    return "right";
  }
  return null;
}

function downloadPng() {
  if (!runtime) {
    return;
  }
  const url = URL.createObjectURL(runtime.pngBlob());
  const link = document.createElement("a");
  link.href = url;
  link.download = "wemu.png";
  link.click();
  URL.revokeObjectURL(url);
}

function openZipPicker() {
  if (!wasmReady || busy) {
    return;
  }
  els.zipFile.value = "";
  els.zipFile.click();
}

els.loadButton?.addEventListener("click", openZipPicker);
els.idleLoadButton?.addEventListener("click", openZipPicker);
els.zipFile.addEventListener("change", () => {
  const file = els.zipFile.files && els.zipFile.files.length ? els.zipFile.files[0] : null;
  if (file) {
    loadZipFile(file);
  }
});
els.pauseButton?.addEventListener("click", toggleRun);
els.shotButton?.addEventListener("click", downloadPng);
els.errDispReportButton?.addEventListener("click", () => errDispSend());
els.errDispClose?.addEventListener("click", () => els.errDispDialog?.close());
els.exeCancel.addEventListener("click", () => finishExeChoice(null));
els.exeDialog.addEventListener("cancel", (event) => {
  event.preventDefault();
  finishExeChoice(null);
});
els.desktop?.addEventListener("contextmenu", (event) => event.preventDefault());
document.addEventListener("pointerdown", (event) => {
  for (const state of desktopWindows.values()) {
    if (!state.menuBar.contains(event.target)) {
      closeWindowMenu(state);
    }
  }
  if (popupMenuState && !popupMenuState.menuBar.contains(event.target)) {
    const owner = popupMenuState.hwnd;
    closeWindowMenu(popupMenuState);
    runtime?.menuCommand(owner, 0);
    scheduleRun();
  }
}, true);
els.desktop?.addEventListener("pointermove", (event) => {
  if (!runtime || event.isPrimary === false || pointerHandledByTouchEvents(event)) {
    return;
  }
  const point = desktopPoint(event, pointerCaptureHwnds.get(event.pointerId) || 0);
  if (point) {
    runtimeMouseMove(point);
  }
});
els.desktop?.addEventListener("pointerdown", (event) => {
  const button = pointerButton(event);
  const point = desktopPoint(event);
  if (!runtime || !button || !point) {
    return;
  }
  event.preventDefault();
  focusScreen();
  capturePointer(event);
  pointerButtons.set(event.pointerId, button);
  pointerCaptureHwnds.set(event.pointerId, point.hwnd);
  runtimeMouseMove(point);
  if (button === "right") {
    runtimeMouseRightDown(point);
  } else {
    runtimeMouseDown(point);
  }
});
els.desktop?.addEventListener("pointerup", (event) => {
  const trackedButton = pointerButtons.get(event.pointerId);
  const button = pointerButton(event) || trackedButton;
  const captureHwnd = pointerCaptureHwnds.get(event.pointerId) || 0;
  if (trackedButton) {
    pointerButtons.delete(event.pointerId);
  }
  pointerCaptureHwnds.delete(event.pointerId);
  const point = desktopPoint(event, captureHwnd);
  if (!runtime || !button || !point) {
    return;
  }
  event.preventDefault();
  runtimeMouseMove(point);
  if (button === "right") {
    runtimeMouseRightUp(point);
  } else {
    runtimeMouseUp(point);
  }
});
els.desktop?.addEventListener("pointercancel", (event) => {
  const button = pointerButtons.get(event.pointerId);
  const captureHwnd = pointerCaptureHwnds.get(event.pointerId) || 0;
  pointerButtons.delete(event.pointerId);
  pointerCaptureHwnds.delete(event.pointerId);
  const point = desktopPoint(event, captureHwnd);
  if (!runtime || !button || !point) {
    return;
  }
  event.preventDefault();
  runtimeMouseMove(point);
  if (button === "right") {
    runtimeMouseRightUp(point);
  } else {
    runtimeMouseUp(point);
  }
});

if (useTouchEvents) {
  let activeTouchId = null;
  let activeTouchButton = null;
  let activeTouchHwnd = 0;
  let rightTouchIds = [];
  const touchOptions = { passive: false };
  const touchTargets = [els.desktop].filter(Boolean);
  const activeTouch = (event) => {
    if (activeTouchId === null) {
      return null;
    }
    for (const touch of event.changedTouches) {
      if (touch.identifier === activeTouchId) {
        return touch;
      }
    }
    for (const touch of event.touches) {
      if (touch.identifier === activeTouchId) {
        return touch;
      }
    }
    return null;
  };
  const touchById = (touches, id) => {
    for (const touch of touches) {
      if (touch.identifier === id) {
        return touch;
      }
    }
    return null;
  };
  const rightTouchPoint = (event) => {
    const first =
      touchById(event.touches, rightTouchIds[0]) ||
      touchById(event.changedTouches, rightTouchIds[0]) ||
      event.touches[0] ||
      event.changedTouches[0];
    const second =
      touchById(event.touches, rightTouchIds[1]) ||
      touchById(event.changedTouches, rightTouchIds[1]) ||
      event.touches[1] ||
      event.changedTouches[1] ||
      first;
    if (!first) {
      return null;
    }
    return displayPointFromClient(
      (first.clientX + second.clientX) / 2,
      (first.clientY + second.clientY) / 2,
      activeTouchHwnd,
    );
  };
  const clearTouch = () => {
    activeTouchId = null;
    activeTouchButton = null;
    activeTouchHwnd = 0;
    rightTouchIds = [];
  };
  const startRightTouch = (event) => {
    const point = rightTouchPoint(event);
    if (!runtime || !point) {
      return;
    }
    if (activeTouchButton === "left") {
      runtimeMouseMove(point);
      runtimeMouseUp(point);
    }
    if (activeTouchButton !== "right") {
      runtimeMouseMove(point);
      runtimeMouseRightDown(point);
    }
    activeTouchButton = "right";
    activeTouchHwnd = point.hwnd || 0;
    activeTouchId = event.touches[0]?.identifier ?? null;
    rightTouchIds = [
      event.touches[0]?.identifier,
      event.touches[1]?.identifier,
    ].filter((id) => id !== undefined);
  };
  const startTouch = (event) => {
    if (!runtime || event.changedTouches.length === 0) {
      return;
    }
    event.preventDefault();
    focusScreen();
    if (event.touches.length >= 2) {
      startRightTouch(event);
      return;
    }
    if (activeTouchId !== null) {
      return;
    }
    const touch = event.changedTouches[0];
    activeTouchId = touch.identifier;
    activeTouchButton = "left";
    const point = displayPointFromClient(touch.clientX, touch.clientY);
    if (!point) {
      clearTouch();
      return;
    }
    activeTouchHwnd = point.hwnd || 0;
    runtimeMouseMove(point);
    runtimeMouseDown(point);
  };
  const moveTouch = (event) => {
    if (!runtime) {
      return;
    }
    if (activeTouchButton === "right") {
      event.preventDefault();
      const point = rightTouchPoint(event);
      if (point) {
        runtimeMouseMove(point);
      }
      return;
    }
    const touch = activeTouch(event);
    if (!touch) {
      return;
    }
    event.preventDefault();
    const point = displayPointFromClient(touch.clientX, touch.clientY, activeTouchHwnd);
    if (!point) {
      return;
    }
    runtimeMouseMove(point);
  };
  const endTouch = (event) => {
    if (!runtime) {
      clearTouch();
      return;
    }
    if (activeTouchButton === "right") {
      event.preventDefault();
      const point = rightTouchPoint(event);
      if (point) {
        runtimeMouseMove(point);
        runtimeMouseRightUp(point);
      }
      clearTouch();
      return;
    }
    const touch = activeTouch(event);
    if (!touch) {
      return;
    }
    event.preventDefault();
    const point = displayPointFromClient(touch.clientX, touch.clientY, activeTouchHwnd);
    if (!point) {
      clearTouch();
      return;
    }
    runtimeMouseMove(point);
    runtimeMouseUp(point);
    clearTouch();
  };
  for (const target of touchTargets) {
    target.addEventListener("touchstart", startTouch, touchOptions);
    target.addEventListener("touchmove", moveTouch, touchOptions);
    target.addEventListener("touchend", endTouch, touchOptions);
    target.addEventListener("touchcancel", endTouch, touchOptions);
  }
}
els.desktop?.addEventListener("keydown", (event) => {
  if (!runtime) {
    return;
  }
  if (handleDesktopMenuAccessKey(event)) {
    suppressedMenuKeyups.add(event.code);
    event.preventDefault();
    event.stopPropagation();
    return;
  }
  const vk = eventKeyToVk(event.key);
  if (vk === null) {
    return;
  }
  event.preventDefault();
  if (!event.repeat) {
    runtime.keyDown(vk);
  }
  if (isTextKey(event)) {
    runtime.text(event.key);
  }
});
els.desktop?.addEventListener("keyup", (event) => {
  if (!runtime) {
    return;
  }
  if (suppressedMenuKeyups.delete(event.code)) {
    event.preventDefault();
    event.stopPropagation();
    return;
  }
  const vk = eventKeyToVk(event.key);
  if (vk === null) {
    return;
  }
  event.preventDefault();
  runtime.keyUp(vk);
});

window.addEventListener("beforeunload", () => {
  if (runtime) {
    runtime.destroy();
  }
});

window.addEventListener("resize", scheduleLayoutRefresh);
window.addEventListener("orientationchange", scheduleSettledLayoutRefresh);
window.visualViewport?.addEventListener("resize", scheduleLayoutRefresh);


renderFrame();
refreshStats();
updateButtons();
Wemu.preload((text) => setStatus(text, "Please wait"))
  .then(() => {
    wasmReady = true;
    setBusy(false);
    setStatus("Ready", "Load a ZIP to start");
  })
  .catch((err) => {
    setBusy(false);
    errDispShow(errDispReport("wasm_load_error", err.message, runtime, err));
    setStatus("Emulator failed to load", err.message, true);
    logError("emulator failed to load", err);
  });
