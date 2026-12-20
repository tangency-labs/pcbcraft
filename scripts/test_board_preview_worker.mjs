// The Rust editor serializes preview jobs. Verify what it can safely reuse
// after a worker returns a frame, traps, times out or is released on idle.
import assert from 'node:assert/strict';
import test from 'node:test';
import {buildBoard, hasSnapshot} from '../crates/app/src/render_workspace/browser.mjs';

test('a failed preview preserves the bare board and invalidates the retained snapshot', async t => {
    const base = 'https://pcbcraft.invalid/app';
    globalThis.document = {querySelectorAll: selector => [
        {href: base + (selector.includes('application/wasm') ? '_bg.wasm' : '.js')},
    ]};
    let current;
    globalThis.Worker = class {
        constructor() { current = this; }
        postMessage(data, transfer) {
            assert.equal(transfer[0], data.project.buffer);
            this.project = data.project;
        }
        terminate() { this.stopped = true; }
    };
    t.after(() => { delete globalThis.document; delete globalThis.Worker; });
    t.mock.method(console, 'warn', () => {});
    t.mock.timers.enable({apis: ['setTimeout']});
    const frames = [];
    const start = bytes => buildBoard(null, new Uint8Array(bytes), '{}', mesh => frames.push(mesh));
    const first = start([1]);
    const original = current;
    assert.equal(hasSnapshot(), false);
    current.onmessage({data: {mesh: ['complete']}});
    assert.deepEqual(await first, ['complete']);
    assert.equal(hasSnapshot(), true);

    const second = start([]);
    assert.equal(current, original);
    assert.equal(current.project.length, 0);
    const bare = [new Float64Array(8), new Uint8Array([42])];
    current.onmessage({data: {partial: bare}});
    assert.deepEqual(frames, [bare]);
    current.onerror({message: 'kernel trap'});
    const fallback = await second;
    assert.equal(fallback[0][7], 1);
    assert.equal(fallback[1][0], 42);
    assert.equal(original.stopped, true);
    assert.equal(hasSnapshot(), false);

    const stalled = start([2]);
    assert.notEqual(current, original);
    t.mock.timers.tick(60000);
    await assert.rejects(stalled, /timed out/);
    assert.equal(current.stopped, true);
    assert.equal(hasSnapshot(), false);

    const retry = start([3]);
    current.onmessage({data: {mesh: ['new board']}});
    assert.deepEqual(await retry, ['new board']);
    assert.equal(hasSnapshot(), true);
    t.mock.timers.tick(60000);
    assert.equal(current.stopped, true);
    assert.equal(hasSnapshot(), false);
});
