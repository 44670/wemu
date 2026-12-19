// Evaluated in a fresh Chromium origin by tools/vfs_browser_regression.py.
(async () => {
  const storage = await import("/vfs-storage.mjs");
  const checks = [];
  const assert = (name, condition) => {
    if (!condition) throw new Error(name);
    checks.push(name);
  };
  const utf8 = new TextEncoder();
  const decode = (bytes) => bytes === null ? null : new TextDecoder().decode(bytes);
  const requestDone = (request) => new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const transactionDone = (tx) => new Promise((resolve, reject) => {
    tx.oncomplete = resolve;
    tx.onabort = () => reject(tx.error);
  });
  const create = indexedDB.open("wemu-vfs", 1);
  create.onupgradeneeded = () => create.result.createObjectStore("files");
  let db = await requestDone(create);
  const tx = db.transaction("files", "readwrite");
  const saved = transactionDone(tx);
  tx.objectStore("files").put(utf8.encode("saved-before-upgrade"), "c:\\mnt\\legacy.bin");
  await saved;
  db.close();
  db = await storage.openVfsDb();
  const overlay = new storage.IndexedDbOverlayVfs(db);
  assert("schema.upgraded", db.version === 2);
  assert("schema.legacy.bytes", decode((await overlay.get("c:\\mnt\\legacy.bin")).bytes) === "saved-before-upgrade");
  assert("schema.legacy.enumeration", (await overlay.entries()).some((item) => item.path === "c:\\mnt\\legacy.bin"));

  const source = "c:\\storage\\source.bin";
  const target = "c:\\storage\\target.bin";
  const baseBytes = new Map([[source, utf8.encode("source-original")], [target, utf8.encode("target-original")]]);
  const base = {
    size: (path) => baseBytes.get(path)?.length ?? null,
    read: async (path, offset, len) => baseBytes.get(path)?.slice(offset, offset + len) ?? null,
    registrationEntries: () => [...baseBytes].map(([path, bytes]) => ({ path, display: path, kind: "file", attrs: 0x80, size: bytes.length })),
    close() {},
  };
  const vfs = new storage.LayeredVfs(base, overlay, (path) => path.toLowerCase());
  let completions = 0;
  let observedStatus;
  let putSucceeded = false;
  const transaction = db.transaction.bind(db);
  db.transaction = (...args) => {
    const current = transaction(...args);
    if (args[1] === "readwrite") {
      const objectStore = current.objectStore.bind(current);
      current.objectStore = (name) => {
        const store = objectStore(name);
        if (name === "files") {
          const put = store.put.bind(store);
          store.put = (...values) => {
            const request = put(...values);
            request.addEventListener("success", () => {
              putSucceeded = true;
              assert("abort.no.premature.completion", completions === 0);
              current.abort();
            });
            return request;
          };
        }
        return store;
      };
    }
    return current;
  };
  const rename = { id: 1, kind: 5, path: source, target, display: "C:\\Storage\\Target.bin", attrs: 0x20 };
  await storage.serviceVfsStorageRequest(rename, vfs, (_id, status) => { completions++; observedStatus = status; });
  db.transaction = transaction;
  assert("abort.after.put.success", putSucceeded);
  assert("abort.single.failed.completion", completions === 1 && observedStatus === 31);
  assert("abort.source.preserved", decode(await vfs.readAll(source)) === "source-original");
  assert("abort.target.preserved", decode(await vfs.readAll(target)) === "target-original");
  assert("abort.no.tombstone", await overlay.get(source) === null);

  await storage.serviceVfsStorageRequest(rename, vfs, (_id, status) => { observedStatus = status; });
  assert("rename.committed", observedStatus === 0);
  assert("rename.old.hidden", await vfs.read(source, 0, 100) === null);
  assert("rename.target.bytes", decode(await vfs.readAll(target)) === "source-original");
  await vfs.execute({ id: 2, kind: 4, path: target, display: "C:\\Storage\\Target.bin", attrs: 0x20, offset: 3 });
  assert("truncate.removes.tail", decode(await vfs.readAll(target)) === "sou");
  await vfs.execute({ id: 3, kind: 9, path: target, display: "C:\\Storage\\Target.bin", attrs: 3 });
  assert("attributes.retain.bytes", decode(await vfs.readAll(target)) === "sou");
  const entries = await vfs.entriesForRegistration();
  assert("registration.tombstone", !entries.some((entry) => entry.path === source));
  assert("registration.attrs.size", entries.some((entry) => entry.path === target && entry.attrs === 3 && entry.size === 3));
  db.close();
  db = await storage.openVfsDb();
  const reopened = new storage.LayeredVfs(base, new storage.IndexedDbOverlayVfs(db), (path) => path.toLowerCase());
  assert("reopen.tombstone", await reopened.read(source, 0, 100) === null);
  assert("reopen.truncated.bytes", decode(await reopened.readAll(target)) === "sou");
  assert("reopen.legacy.save", decode(await reopened.readAll("c:\\mnt\\legacy.bin")) === "saved-before-upgrade");
  reopened.close();
  return checks;
})
