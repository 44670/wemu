// SPDX-License-Identifier: Apache-2.0
// Exercise the portable sidecar ABI with a separate Node linear memory.
import assert from "node:assert/strict";
import fs from "node:fs";

const [library, textPath, entry, stop] = process.argv.slice(2);
const memory = new WebAssembly.Memory({initial: 256});
const { instance } = await WebAssembly.instantiate(fs.readFileSync(library), {env: {memory}});
const {wemu_aot_run: run, wemu_aot_meta: meta, __heap_base: heapBase} = instance.exports;
assert.equal(meta(0), 0x544f4157);
assert.equal(meta(1), 1);
assert.ok(meta(10) > 0);
const base = Number(entry);
const address = 0xf000;
assert.ok(heapBase.value < address);
const bytes = new Uint8Array(memory.buffer);
const code = fs.readFileSync(textPath);
bytes.set(code, base);
const frame = new Uint32Array(memory.buffer, address, 16);
frame[4] = 0x900000;
frame[8] = base;
frame[9] = 0x202;
const initial = frame.slice();
for (const flags of [0, 4, 0xffffffff, 0x202]) {
    frame[9] = flags;
    assert.equal(run(address, 2), 2);
    const expected = initial.slice();
    expected[9] = flags;
    assert.deepEqual(frame, expected);
}
bytes[base + 6] ^= 1;
assert.equal(run(address, 100), 100);
assert.deepEqual(frame, initial);
bytes[base + 6] ^= 1;
// Enter the callee with too little fuel. Replacing its code must produce
// exactly the same architecture state with three instructions consumed.
assert.equal(run(address, 4), 1);
const afterCall = frame.slice();
assert.equal(afterCall[4], initial[4] - 4);
assert.equal(new DataView(memory.buffer).getUint32(afterCall[4], true), base + 15);
frame.set(initial);
bytes[afterCall[8] + 1] ^= 1;
assert.equal(run(address, 100), 97);
assert.deepEqual(frame, afterCall);
bytes[afterCall[8] + 1] ^= 1;
frame.set(initial);
assert.equal(run(address, 100), 57);
assert.equal(frame[0], 32);
assert.equal(frame[4], initial[4]);
assert.equal(frame[8], Number(stop));
// Each store can overwrite a previously validated loop head.
const target = afterCall[8];
for (const [displacement, offset] of [[4, 3], [28, -1], [52, -3], [52, 1]]) {
    frame.set(initial);
    frame[0] = 0x55555550;
    frame[1] = 5;
    frame[4] = target + displacement + offset;
    frame[8] = target;
    assert.equal(run(address, 50), 44);
    assert.deepEqual([frame[0], frame[1], frame[8]], [0x55555555, 4, target]);
    assert.equal(bytes[target + Math.max(0, offset)], 0x55);
    bytes.set(code, base);
}
const integer = base + code.indexOf(Buffer.from("bbdf9b5713f7f9", "hex"));
initial[8] = integer;
for (const [eax, edx, ecx] of [[10, 0, 0], [0x80000000, -1, -1], [0, 0x80000000, -1]]) {
    frame.set(initial);
    frame.set([eax, ecx, edx]);
    const expected = frame.slice();
    expected[3] = 0x13579bdf;
    expected[8] = integer + 5;
    assert.equal(run(address, 100), 99);
    assert.deepEqual(frame, expected);
}
for (const sp of [0x900000, 0x8fe011, 0x8fe012, 0x8fe013]) {
    frame.set(initial);
    frame.set([10, 3, 0]);
    frame[4] = sp;
    bytes.fill(0xaa, sp - 33, sp);
    assert.equal(run(address, 100), 5);
    assert.deepEqual([...frame.slice(1, 4)], [0xa56, 0x601, 0]);
    assert.equal(frame[5], 0x101);
    assert.equal(frame[9], 0x217);
    assert.equal(frame[0], 10);
    assert.equal(frame[4], sp);
    assert.equal(frame[6], 0x33);
    assert.equal(frame[7], 0x44112233);
    assert.equal(bytes[frame[8]], 0xcc);
    assert.equal(bytes[sp - 33], 0xaa);
    assert.equal(Buffer.from(bytes.subarray(sp - 32, sp)).toString("hex"), "33221144".repeat(8));
}
console.log("Wasm budget, code guards, integer operations, divide faults, strings, parity, borrow and in-loop invalidation passed");
