import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { NodeVfsStore, serviceNodeVfsRequest } from "../tools/wemu-node.mjs";

const root = fs.mkdtempSync(path.join(os.tmpdir(), "wemu-vfs-node-"));
try {
  const source = "c:\\source.bin";
  const target = "c:\\target.bin";
  const host = path.join(root, "source.bin");
  fs.writeFileSync(host, "abcdefgh");
  const store = new NodeVfsStore();
  store.files.set(source, host);
  store.overlay.set(target, new TextEncoder().encode("destination"));
  let reply;
  const complete = (id, status, count, data) => { reply = { id, status, count, data }; };
  // The registered length can exceed a file that was externally truncated.
  fs.truncateSync(host, 3);
  serviceNodeVfsRequest({ id: 1, kind: 1, path: source, offset: 0, len: 8 }, store, complete);
  assert.equal(reply.status, 0);
  assert.equal(reply.count, 3);
  assert.equal(new TextDecoder().decode(reply.data), "abc");
  // Rename requires actual source bytes. A missing host file must fail before
  // either the source tombstone or replacement destination is published.
  fs.unlinkSync(host);
  serviceNodeVfsRequest({ id: 2, kind: 5, path: source, target, attrs: 0x20 }, store, complete);
  assert.equal(reply.status, 2);
  assert.equal(new TextDecoder().decode(store.overlay.get(target)), "destination");
  assert.equal(store.overlay.has(source), false);
  fs.writeFileSync(host, "abcdefgh");
  serviceNodeVfsRequest({ id: 3, kind: 5, path: source, target, attrs: 0x20 }, store, complete);
  assert.equal(reply.status, 0);
  assert.equal(store.bytes(source), null);
  assert.equal(new TextDecoder().decode(store.bytes(target)), "abcdefgh");
  serviceNodeVfsRequest({ id: 4, kind: 4, path: target, offset: 2, attrs: 0x20 }, store, complete);
  assert.equal(reply.status, 0);
  assert.equal(new TextDecoder().decode(store.bytes(target)), "ab");
  const denied = new NodeVfsStore({ readFile() { throw Object.assign(new Error("denied"), { code: "EACCES" }); } });
  denied.files.set(source, host);
  serviceNodeVfsRequest({ id: 5, kind: 2, path: source, offset: 0, data: new Uint8Array([1]) }, denied, complete);
  assert.equal(reply.status, 5);
  assert.equal(reply.count, 0);
  assert.equal(denied.overlay.size, 0);
  console.log("Node VFS storage: short read, failed replacement, tombstone, truncate and denied write passed");
} finally {
  fs.rmSync(root, { recursive: true, force: true });
}
