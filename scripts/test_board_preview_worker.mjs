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
    const bare = [new Float64Array(9), new Uint8Array([42])];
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

test('a browser that cannot start the preview worker rejects with a readable reason', async t => {
    globalThis.document = {querySelectorAll: () => []};
    t.after(() => { delete globalThis.document; delete globalThis.Worker; });
    // Rust formats the rejection for the pane. An Error object cannot be shown there.
    const missing = await buildBoard(null, new Uint8Array([1]), '{}', () => {}).catch(reason => reason);
    assert.equal(missing, 'Board preview module is unavailable.');
    assert.equal(hasSnapshot(), false);

    const base = 'https://pcbcraft.invalid/app';
    globalThis.document = {querySelectorAll: selector => [
        {href: base + (selector.includes('application/wasm') ? '_bg.wasm' : '.js')},
    ]};
    globalThis.Worker = class { constructor() { throw new Error('Workers are blocked'); } };
    const blocked = await buildBoard(null, new Uint8Array([1]), '{}', () => {}).catch(reason => reason);
    assert.equal(blocked, 'Workers are blocked');

    // The next request starts a new worker once the browser allows one.
    let current;
    globalThis.Worker = class {
        constructor() { current = this; }
        postMessage() {}
        terminate() {}
    };
    t.mock.timers.enable({apis: ['setTimeout']});
    const retry = buildBoard(null, new Uint8Array([2]), '{}', () => {});
    current.onmessage({data: {mesh: ['board']}});
    assert.deepEqual(await retry, ['board']);
    t.mock.timers.tick(60000);
});

test('overlapping STEP imports share two workers and a trapped lane can be replaced', async t => {
    const {readStep} = await import('../crates/app/src/render_workspace/browser.mjs?step-limit');
    const url = 'https://pcbcraft.invalid/pcbcraft-step.js';
    t.mock.method(globalThis, 'fetch', async () => new Response(Uint8Array.of(0, 97, 115, 109, 1, 0, 0, 0)));
    const live = new Set();
    const started = [];
    let ready;
    const bothStarted = new Promise(resolve => { ready = resolve; });
    globalThis.Worker = class {
        constructor() { live.add(this); }
        terminate() { live.delete(this); }
        postMessage({bytes}) {
            started.push({worker: this, id: bytes[0]});
            if (started.length === 2) ready();
        }
    };
    t.after(() => { delete globalThis.Worker; });
    const tick = () => new Promise(resolve => setImmediate(resolve));
    const requests = [1, 2, 3, 4].map(id => readStep(url, String(id), Uint8Array.of(id)));
    // Wait for real WebAssembly compilation before inspecting queued requests.
    await bothStarted;
    await tick();
    assert.equal(started.length, 2);
    assert.equal(live.size, 2);
    started[0].worker.onmessage({data: false});
    await tick();
    assert.equal(live.has(started[0].worker), false);
    assert.equal(live.size, 2);
    assert.equal(started.length, 3);
    const finish = ({worker, id}) => worker.onmessage({data: Float64Array.of(id)});
    finish(started[2]);
    await tick();
    assert.equal(started.length, 4);
    assert.equal(started[3].worker, started[2].worker);
    finish(started[3]);
    finish(started[1]);
    const results = await Promise.all(requests);
    assert.deepEqual(results.map(data => data?.[0]), [undefined, 2, 3, 4]);
});
