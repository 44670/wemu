// Byte storage for Rust-issued VFS requests. Guest paths, flags, permissions,
// and collision policy have already been resolved by Rust.
function requestResult(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error || new Error("IndexedDB request failed"));
  });
}

function transactionDone(transaction) {
  return new Promise((resolve, reject) => {
    transaction.oncomplete = () => resolve();
    transaction.onabort = () => reject(transaction.error || new DOMException("Storage transaction aborted", "AbortError"));
    transaction.onerror = () => {}; // An error aborts the transaction unless explicitly prevented.
  });
}

export async function openVfsDb() {
  if (typeof indexedDB === "undefined") return null;
  const request = indexedDB.open("wemu-vfs", 2);
  request.onupgradeneeded = () => {
    // Retain the original byte store and its keys, including existing saves.
    if (!request.result.objectStoreNames.contains("files")) request.result.createObjectStore("files");
    if (!request.result.objectStoreNames.contains("nodes")) request.result.createObjectStore("nodes");
  };
  const db = await requestResult(request);
  db.onversionchange = () => db.close();
  return db;
}

function legacyRecord(path, bytes) {
  return { path, display: path, kind: "file", attrs: 0x80, size: bytes.length };
}

export class MemoryOverlayVfs {
  constructor() {
    this.files = new Map();
    this.nodes = new Map();
  }

  async get(key) {
    const bytes = this.files.get(key) ?? null;
    const record = this.nodes.get(key) || (bytes ? legacyRecord(key, bytes) : null);
    return record ? { record, bytes } : null;
  }

  async apply(changes) {
    for (const { key, record, bytes } of changes) {
      this.nodes.set(key, { ...record, path: key });
      if (bytes !== undefined) this.files.set(key, bytes);
      else if (record.kind !== "file") this.files.delete(key);
    }
  }

  async entries() {
    const entries = new Map(Array.from(this.files, ([key, bytes]) => [key, legacyRecord(key, bytes)]));
    for (const [key, record] of this.nodes) entries.set(key, { ...record, path: key });
    return [...entries.values()];
  }
}

export class IndexedDbOverlayVfs {
  constructor(db) { this.db = db; }

  async get(key) {
    const tx = this.db.transaction(["files", "nodes"], "readonly");
    const done = transactionDone(tx);
    const data = requestResult(tx.objectStore("files").get(key));
    const metadata = requestResult(tx.objectStore("nodes").get(key));
    const [value, node] = await Promise.all([data, metadata, done]);
    const bytes = value === undefined ? null : new Uint8Array(value);
    const record = node || (bytes ? legacyRecord(key, bytes) : null);
    return record ? { record, bytes } : null;
  }

  async apply(changes) {
    const tx = this.db.transaction(["files", "nodes"], "readwrite");
    const done = transactionDone(tx);
    try {
      // Enqueue the entire rename/replacement before yielding; all records and
      // bytes commit together. A successful put alone is not a durable success.
      const files = tx.objectStore("files");
      const nodes = tx.objectStore("nodes");
      for (const { key, record, bytes } of changes) {
        nodes.put({ ...record, path: key }, key);
        if (bytes !== undefined) files.put(bytes, key);
        else if (record.kind !== "file") files.delete(key);
      }
    } catch (error) {
      tx.abort();
      await done.catch(() => {});
      throw error;
    }
    await done;
  }

  async entries() {
    const tx = this.db.transaction(["files", "nodes"], "readonly");
    const done = transactionDone(tx);
    const files = tx.objectStore("files");
    const [keys, values, nodes] = await Promise.all([
      requestResult(files.getAllKeys()), requestResult(files.getAll()),
      requestResult(tx.objectStore("nodes").getAll()), done,
    ]);
    const entries = new Map();
    keys.forEach((key, index) => {
      if (typeof key === "string") entries.set(key, legacyRecord(key, new Uint8Array(values[index])));
    });
    for (const node of nodes) entries.set(node.path, node);
    return [...entries.values()];
  }

  close() { this.db.close(); }
}

function missingEntry() {
  return Object.assign(new Error("Missing VFS storage entry"), { win32Error: 2 });
}

export class LayeredVfs {
  constructor(base, overlay, keyOf) {
    this.base = base;
    this.overlay = overlay;
    this.keyOf = keyOf;
  }

  async sizeForRegistration(path) {
    const item = await this.overlay.get(this.keyOf(path));
    if (item) {
      if (item.record.kind !== "file") return null;
      if (item.bytes) return item.bytes.length;
    }
    return this.base.size(path);
  }

  async entriesForRegistration() {
    const entries = new Map(this.base.registrationEntries().map((entry) => [entry.path, entry]));
    for (const record of await this.overlay.entries()) {
      const key = this.keyOf(record.path);
      if (record.kind === "deleted") entries.delete(key);
      else {
        const size = record.kind === "file" ? await this.sizeForRegistration(key) : 0;
        if (size !== null) entries.set(key, { ...record, path: key, size });
      }
    }
    return [...entries.values()];
  }

  async read(path, offset, len) {
    const item = await this.overlay.get(this.keyOf(path));
    if (item) {
      if (item.record.kind !== "file") return null;
      if (item.bytes) return item.bytes.slice(offset, offset + len);
    }
    return this.base.read(path, offset, len);
  }

  async readAll(path) {
    const size = await this.sizeForRegistration(path);
    if (size === null) throw missingEntry();
    const bytes = await this.read(path, 0, size);
    if (bytes === null || bytes.length !== size) throw missingEntry();
    return bytes;
  }

  async execute(request) {
    const { kind, path: key, target, display, attrs, offset, len, data } = request;
    const record = { display, attrs, kind: attrs & 0x10 ? "directory" : "file" };
    let changes;
    let transferred = 0;
    switch (kind) {
      case 1: {
        const bytes = await this.read(key, offset, len);
        if (bytes === null) throw missingEntry();
        return { transferred: bytes.length, data: bytes };
      }
      case 2: {
        const source = await this.readAll(key);
        const bytes = new Uint8Array(Math.max(source.length, offset + data.length));
        bytes.set(source);
        bytes.set(data, offset);
        changes = [{ key, record: { ...record, size: bytes.length }, bytes }];
        transferred = data.length;
        break;
      }
      case 3:
        changes = [{ key, record: { ...record, size: 0 }, bytes: new Uint8Array(0) }];
        break;
      case 4: {
        const source = await this.readAll(key);
        const bytes = new Uint8Array(offset);
        bytes.set(source.subarray(0, offset));
        changes = [{ key, record: { ...record, size: bytes.length }, bytes }];
        break;
      }
      case 5: {
        const bytes = await this.readAll(key);
        changes = [{ key: target, record: { ...record, size: bytes.length }, bytes }];
        if (key !== target) changes.push({ key, record: { kind: "deleted" } });
        break;
      }
      case 6:
        if (await this.sizeForRegistration(key) === null) throw missingEntry();
        changes = [{ key, record: { kind: "deleted" } }];
        break;
      case 7:
      case 9:
        changes = [{ key, record }];
        break;
      case 8:
        changes = [{ key, record: { kind: "deleted" } }];
        break;
      default:
        throw Object.assign(new Error("Unsupported VFS storage request"), { win32Error: 50 });
    }
    await this.overlay.apply(changes);
    return { transferred };
  }

  close() {
    this.base.close();
    this.overlay.close?.();
  }
}

export async function serviceVfsStorageRequest(request, store, complete) {
  let reply;
  let status = 0;
  try {
    if (!store) throw Object.assign(new Error("No writable VFS"), { win32Error: 5 });
    reply = await store.execute(request);
  } catch (error) {
    status = error.win32Error || ({ QuotaExceededError: 112, NotAllowedError: 5, SecurityError: 5 }[error.name])
      || (error instanceof RangeError ? 8 : 31);
    reply = { transferred: 0 };
  }
  complete(request.id, status, reply.transferred, reply.data || new Uint8Array(0));
}
