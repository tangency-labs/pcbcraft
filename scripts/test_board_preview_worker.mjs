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
    const {readStep, importStats} = await import('../crates/app/src/render_workspace/browser.mjs?step-limit');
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
    // The trapped import is counted and released like the others.
    assert.deepEqual(importStats(), {cached: 0, started: 4, peak: 2, active: 0});
});

test('a diagnostic limit of four runs four STEP imports at once and reports the actual peak', async t => {
    const {readStep, importStats} = await import('../crates/app/src/render_workspace/browser.mjs?step-four');
    const url = 'https://pcbcraft.invalid/pcbcraft-step.js';
    t.mock.method(globalThis, 'fetch', async () => new Response(Uint8Array.of(0, 97, 115, 109, 1, 0, 0, 0)));
    const live = new Set();
    const started = [];
    let ready;
    const allStarted = new Promise(resolve => { ready = resolve; });
    globalThis.Worker = class {
        constructor() { live.add(this); }
        terminate() { live.delete(this); }
        postMessage({bytes}) {
            started.push({worker: this, id: bytes[0]});
            if (started.length === 4) ready();
        }
    };
    t.after(() => { delete globalThis.Worker; });
    const tick = () => new Promise(resolve => setImmediate(resolve));
    const finish = ({worker, id}) => worker.onmessage({data: Float64Array.of(id)});
    const requests = [1, 2, 3, 4, 5].map(id => readStep(url, String(id), Uint8Array.of(id), 4));
    await allStarted;
    await tick();
    assert.equal(started.length, 4);
    assert.equal(live.size, 4);
    assert.equal(importStats(false).active, 4);
    started.slice().forEach(finish);
    await tick();
    assert.equal(started.length, 5);
    assert.equal(live.size, 4);
    finish(started[4]);
    assert.deepEqual((await Promise.all(requests)).map(data => data[0]), [1, 2, 3, 4, 5]);
    // Nothing is left running, and reading the counts starts the next preview from zero.
    assert.deepEqual(importStats(), {cached: 0, started: 5, peak: 4, active: 0});
    assert.deepEqual(importStats(), {cached: 0, started: 0, peak: 0, active: 0});

    // Without a limit the same instance goes back to two imports at once.
    const before = started.length;
    const plain = [6, 7, 8].map(id => readStep(url, String(id), Uint8Array.of(id)));
    await tick();
    await tick();
    assert.equal(started.length, before + 2);
    started.slice(before).forEach(finish);
    await tick();
    finish(started[before + 2]);
    await Promise.all(plain);
    assert.deepEqual(importStats(), {cached: 0, started: 3, peak: 2, active: 0});
});

test('a probe chooses the import limit and receives timings and import counts', async t => {
    const {buildBoard, hasSnapshot, stepImports} = await import('../crates/app/src/render_workspace/browser.mjs?probe');
    assert.deepEqual([undefined, null, 0, -3, 'x', 1, 4.9, 8, 99].map(stepImports), [2, 2, 2, 2, 2, 1, 4, 8, 8]);
    const base = 'https://pcbcraft.invalid/app';
    globalThis.document = {querySelectorAll: selector => [
        {href: base + (selector.includes('application/wasm') ? '_bg.wasm' : '.js')},
    ]};
    let current;
    globalThis.Worker = class {
        constructor() { current = this; }
        postMessage(data) { this.posted = data; }
        terminate() {}
    };
    t.after(() => { delete globalThis.document; delete globalThis.Worker; delete globalThis.pcbcraftBoardProbe; });
    t.mock.timers.enable({apis: ['setTimeout']});
    const bare = () => [new Float64Array(9), new Uint8Array(1)];
    const steps = {cached: 0, started: 8, peak: 4, active: 0};

    const plain = buildBoard(null, new Uint8Array([1]), '{}', () => {});
    assert.equal(current.posted.imports, 2);
    current.onmessage({data: {mesh: ['plain'], steps}});
    assert.deepEqual(await plain, ['plain']);

    const reports = [];
    globalThis.pcbcraftBoardProbe = {imports: 4, report: report => reports.push(report)};
    hasSnapshot();
    const probed = buildBoard(null, new Uint8Array([1, 2, 3]), '{}', () => {});
    assert.equal(current.posted.imports, 4);
    current.onmessage({data: {partial: bare()}});
    const scene = [new Float64Array(9), Uint8Array.of(1, 2), Uint8Array.of(3), new Uint8Array(0)];
    current.onmessage({data: {mesh: scene, steps}});
    assert.equal(await probed, scene);
    assert.equal(reports.length, 1);
    const [report] = reports;
    assert.equal(report.imports, 4);
    assert.equal(report.project_bytes, 3);
    assert.deepEqual(report.steps, steps);
    assert.deepEqual([report.scene_bytes, report.scene_hash, report.skipped], [3, 1456420779, false]);
    assert.ok(report.packing_ms >= 0 && report.first_ms >= 0 && report.populated_ms >= report.first_ms, JSON.stringify(report));

    // A probe that throws is ignored, and an unusable limit falls back to two.
    globalThis.pcbcraftBoardProbe = {imports: 'many', report() { throw new Error('probe failed'); }};
    const guarded = buildBoard(null, new Uint8Array([]), '{}', () => {});
    assert.equal(current.posted.imports, 2);
    current.onmessage({data: {mesh: ['guarded'], steps}});
    assert.deepEqual(await guarded, ['guarded']);

    // A limit that cannot be read or converted still gets the board, at the default limit.
    for (const probe of [{get imports() { throw new Error('getter failed'); }}, {imports: Symbol('limit')}]) {
        globalThis.pcbcraftBoardProbe = probe;
        current.posted = undefined;
        const unreadable = buildBoard(null, new Uint8Array([]), '{}', () => {});
        assert.equal(current.posted?.imports, 2);
        current.onmessage({data: {mesh: ['unreadable'], steps}});
        assert.deepEqual(await unreadable, ['unreadable']);
    }
});

test('a probe keeps a blocked worker readable and reports only the board that completes', async t => {
    const {buildBoard, hasSnapshot} = await import('../crates/app/src/render_workspace/browser.mjs?blocked-probe');
    const base = 'https://pcbcraft.invalid/app';
    globalThis.document = {querySelectorAll: selector => [
        {href: base + (selector.includes('application/wasm') ? '_bg.wasm' : '.js')},
    ]};
    t.after(() => { delete globalThis.document; delete globalThis.Worker; delete globalThis.pcbcraftBoardProbe; });
    const reports = [];
    globalThis.pcbcraftBoardProbe = {imports: 4, report: report => reports.push(report)};
    globalThis.Worker = class { constructor() { throw new Error('Workers are blocked'); } };
    const blocked = await buildBoard(null, new Uint8Array([1]), '{}', () => {}).catch(reason => reason);
    assert.equal(blocked, 'Workers are blocked');
    assert.deepEqual(reports, []);
    assert.equal(hasSnapshot(), false);

    // The next request starts a worker with the probe's limit and reports once.
    let current;
    globalThis.Worker = class {
        constructor() { current = this; }
        postMessage(data) { this.posted = data; }
        terminate() {}
    };
    t.mock.timers.enable({apis: ['setTimeout']});
    const retry = buildBoard(null, new Uint8Array([2, 3]), '{}', () => {});
    assert.equal(current.posted.imports, 4);
    const scene = [new Float64Array(9), Uint8Array.of(1), new Uint8Array(0), new Uint8Array(0)];
    current.onmessage({data: {mesh: scene, steps: {cached: 0, started: 0, peak: 0, active: 0}}});
    assert.equal(await retry, scene);
    assert.deepEqual(reports.map(report => [report.imports, report.project_bytes]), [[4, 2]]);
    t.mock.timers.tick(60000);
});

test('a probe is told why a preview stopped, and the viewer answers as it does without one', async t => {
    const {buildBoard} = await import('../crates/app/src/render_workspace/browser.mjs?failed-probe');
    const base = 'https://pcbcraft.invalid/app';
    globalThis.document = {querySelectorAll: selector => [
        {href: base + (selector.includes('application/wasm') ? '_bg.wasm' : '.js')},
    ]};
    let current;
    globalThis.Worker = class {
        constructor() { current = this; }
        postMessage() {}
        terminate() {}
    };
    t.after(() => { delete globalThis.document; delete globalThis.Worker; delete globalThis.pcbcraftBoardProbe; });
    t.mock.method(console, 'warn', () => {});
    t.mock.timers.enable({apis: ['setTimeout']});
    const reports = [], failures = [];
    globalThis.pcbcraftBoardProbe = {imports: 2, report: report => reports.push(report), failed: reason => failures.push(reason)};
    const start = () => buildBoard(null, new Uint8Array([1]), '{}', () => {});

    // The bare board arrived, the populated one did not: the pane keeps the bare board.
    const slow = start();
    const bare = [new Float64Array(9), new Uint8Array([42])];
    current.onmessage({data: {partial: bare}});
    t.mock.timers.tick(60000);
    assert.equal(await slow, bare);
    assert.equal(bare[0][7], 1);
    assert.deepEqual([reports, failures], [[], ['Board preview timed out.']]);

    // No board at all: the pane shows the reason, and the probe has it too.
    const trapped = start();
    current.onerror({message: 'kernel trap'});
    assert.equal(await trapped.catch(reason => reason), 'kernel trap');
    assert.deepEqual(failures, ['Board preview timed out.', 'kernel trap']);

    // A probe that throws costs nothing.
    globalThis.pcbcraftBoardProbe = {imports: 2, failed() { throw new Error('probe failed'); }};
    const again = start();
    const second = [new Float64Array(9), new Uint8Array([7])];
    current.onmessage({data: {partial: second}});
    current.onerror({message: 'kernel trap'});
    assert.equal(await again, second);
    const none = start();
    current.onerror({message: 'kernel trap'});
    assert.equal(await none.catch(reason => reason), 'kernel trap');
    t.mock.timers.tick(60000);
});
