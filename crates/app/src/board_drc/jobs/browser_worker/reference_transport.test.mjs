// Run with: node --test crates/app/src/board_drc/jobs/browser_worker/reference_transport.test.mjs
// Exercise the shipping inline module, not a copied implementation. Fake Worker isolates host
// transport; real structuredClone supplies transfer/detachment. No elapsed-time sleeps.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';

const source = readFileSync(new URL('../browser_worker.rs', import.meta.url), 'utf8');
const js = source.match(/inline_js = r#"([\s\S]*?)"#/)[1];
// `reference_smoke_manifest_decodes_in_engine` exercises the exact zero-chunk payload in Rust.
const manifestBytes = readFileSync(new URL('reference_smoke_manifest.json', import.meta.url));

async function harness(context) {
    let now = 100;
    let timerSerial = 0;
    const timers = new Map();
    const workers = [];
    const revoked = new Set();
    const opened = [];
    const wasm = 'https://example.test/pcbcraft-0123_bg.wasm';
    let module = wasm.replace(/_bg\.wasm$/, '.js');
    let postFails = false;
    let bootElapsed = 0;
    context.mock.method(globalThis.performance, 'now', () => now);
    context.mock.method(URL, 'createObjectURL', blob => {
        opened.push(blob);
        return `blob:${opened.length}`;
    });
    context.mock.method(URL, 'revokeObjectURL', url => {
        assert.ok(!revoked.has(url), 'must not revoke a worker URL twice');
        revoked.add(url);
    });
    context.mock.method(globalThis, 'setTimeout', (callback, delay) => {
        assert.equal(delay, 30_000);
        timers.set(++timerSerial, callback);
        return timerSerial;
    });
    context.mock.method(globalThis, 'clearTimeout', id => timers.delete(id));
    globalThis.document = {querySelectorAll: selector => [{href: selector.includes('wasm') ? wasm : module}]};
    globalThis.Worker = class {
        constructor(url, {type}) {
            assert.equal(type, 'module');
            this.url = url;
            this.terminated = false;
            this.requests = [];
            this.transferCounts = [];
            workers.push(this);
            now += bootElapsed;
        }
        postMessage(value, transfer = []) {
            if (postFails) throw new DOMException('cannot transfer', 'DataCloneError');
            this.transferCounts.push(transfer.length);
            this.requests.push(structuredClone(value, {transfer}));
            assert.ok(transfer.every(buffer => buffer.detached), 'structuredClone must detach every sent buffer');
        }
        terminate() {
            assert.equal(this.terminated, false, 'worker must only be terminated once');
            this.terminated = true;
        }
        reply(data) { this.onmessage({data}); }
    };
    context.after(() => {
        delete globalThis.document;
        delete globalThis.Worker;
    });
    const api = await import(`data:text/javascript;base64,${Buffer.from(js).toString('base64')}#${context.name}`);
    const reserve = (maxManifest = 2048, maxChunk = 4, total = 6, count = 3, maxReply = 8) =>
        api.reference_worker_reserve(maxManifest, maxChunk, total, count, maxReply);
    return {api, reserve, workers, timers, revoked, opened, clock: value => { now = value; },
        bootElapsed: value => { bootElapsed = value; }, failPost: () => { postFails = true; }, mismatch: () => { module += '.other'; }};
}

const bytes = (...data) => Uint8Array.of(...data);

// Run the generated worker handler, replacing only its packaged Wasm import. The stub
// observes the exact views that would reach pcbcraft_reference_worker; the test does
// not duplicate unpacking logic.
async function executeReference(blob, data, run) {
    const script = (await blob.text()).replace(/^import[^\n]+\n/, '');
    let reply;
    const self = {postMessage(value, transfer = []) { reply = structuredClone(value, {transfer}); }};
    new Function('self', 'init', 'run', script)(self, async () => {}, run);
    await self.onmessage({data});
    return reply;
}

test('legacy string/progress behavior and shared two-slot capacity', async t => {
    const {api, reserve, workers, revoked, timers, opened} = await harness(t);
    const fill = api.zone_worker_start('legacy:fill');
    assert.equal(workers[0].requests[0], 'legacy:fill');
    assert.match(await opened[0].text(), /import init, \{pcbcraft_fill_worker as run\}/);
    const reference = reserve();
    assert.equal(api.reference_worker_deadline(reference), 30_100);
    assert.equal(workers.length, 1, 'reservation must not boot a worker');
    assert.equal(reserve(), 0);
    assert.throws(() => api.zone_worker_start('legacy:DRC'), /worker capacity/);
    workers[0].reply({completed: 5});
    workers[0].reply({completed: 2});
    assert.equal(api.zone_worker_progress(fill), 5);
    assert.equal(api.zone_worker_poll(fill), null);
    workers[0].reply({ok: true, value: 'legacy reply'});
    assert.equal(reserve(), 0, 'completed legacy report still owns its slot until polled');
    assert.equal(api.zone_worker_poll(fill), 'Olegacy reply');
    assert.equal(api.zone_worker_poll(fill), 'EZone fill worker was retired');
    assert.equal(workers[0].terminated, true);
    assert.ok(revoked.has(workers[0].url));
    const drc = api.zone_worker_start('legacy:DRC');
    api.zone_worker_cancel(drc);
    api.zone_worker_cancel(reference);
    assert.equal(timers.size, 0);
    assert.equal(workers[1].terminated, true);
    assert.ok(revoked.has(workers[1].url));
});

test('owned chunk count/total/per-buffer limits and one ordered transfer', async t => {
    const {api, reserve, workers, opened} = await harness(t);
    const id = reserve();
    assert.equal(api.reference_worker_poll(id), null);
    assert.throws(() => api.reference_worker_push(id, [1]), /transport bound/);
    assert.throws(() => api.reference_worker_push(id, bytes()), /transport bound/);
    assert.throws(() => api.reference_worker_push(id, bytes(1, 2, 3, 4, 5)), /transport bound/);
    assert.throws(() => api.reference_worker_push(id, bytes(1, 2, 3).subarray(1)), /transport bound/);
    const first = bytes(1, 2, 3, 4);
    const second = bytes(5, 6);
    api.reference_worker_push(id, first);
    api.reference_worker_push(id, second);
    assert.throws(() => api.reference_worker_push(id, bytes(7)), /transport bound/);
    const countBound = reserve(2048, 4, 16, 1);
    api.reference_worker_push(countBound, bytes(1));
    assert.throws(() => api.reference_worker_push(countBound, bytes(2)), /transport bound/);
    api.zone_worker_cancel(countBound);
    assert.throws(() => api.reference_worker_start(id, new Uint8Array(2049)), /transport bound/);
    assert.equal(workers.length, 0);
    const manifest = bytes(42);
    api.reference_worker_start(id, manifest);
    assert.match(await opened[0].text(), /import init, \{pcbcraft_reference_worker as run\}/);
    assert.match(await opened[0].text(), /self\.postMessage\(\{ok:true, value\}, \[value\.buffer\]\)/);
    assert.equal(manifest.byteLength, 0);
    // Push copied immediately; neither source array is retained or transferred.
    first.fill(0);
    second.fill(0);
    const request = workers[0].requests[0];
    assert.deepEqual(workers[0].transferCounts, [4]);
    assert.deepEqual(request.lengths, Uint32Array.of(4, 2));
    let ran = false;
    const result = await executeReference(opened[0], request, (manifest, chunks) => {
        ran = true;
        assert.deepEqual(manifest, bytes(42));
        assert.deepEqual(chunks, [bytes(1, 2, 3, 4), bytes(5, 6)]);
        assert.equal(chunks[1].buffer, request.pages[1].buffer, 'unpacking must not copy');
        return bytes(9);
    });
    assert.ok(ran);
    assert.deepEqual(result, {ok:true, value:bytes(9)});
    assert.throws(() => api.reference_worker_start(id, bytes(2)), /already started/);
    assert.throws(() => api.reference_worker_push(id, bytes(1)), /already started/);
    assert.equal(workers[0].requests.length, 1);
    const reply = new Uint8Array(8);
    workers[0].reply({ok: true, value: reply});
    workers[0].reply({ok: true, value: bytes(9)});
    assert.equal(api.reference_worker_poll(id), reply);
    assert.equal(api.reference_worker_poll(id), 'Reference worker was retired');
});

test('full count and fragmentation cases bound native transfers and preserve every byte', async t => {
    const {api, reserve, workers, opened} = await harness(t);
    const pageBytes = 256 * 1024;
    const maxBytes = 16 * 1024 * 1024;
    const maxCount = 16_384;
    const samples = [
        {sizes: Array(maxCount).fill(1024), transfers: 66},
        {sizes: Array.from({length: 127}, (_, index) => index % 2 === 0 ? 1 : pageBytes), transfers: 129},
    ];
    for (const {sizes, transfers} of samples) {
        const id = reserve(2048, pageBytes, maxBytes, maxCount);
        for (const [index, size] of sizes.entries()) {
            const chunk = new Uint8Array(size).fill(index & 255);
            if (size > 1) chunk[1] = index >>> 8;
            api.reference_worker_push(id, chunk);
        }
        api.reference_worker_start(id, bytes(42));
        const worker = workers.at(-1);
        const request = worker.requests[0];
        assert.deepEqual(worker.transferCounts, [transfers]);
        assert.equal(request.pages.length, transfers - 2);
        assert.deepEqual(Array.from(request.lengths), sizes);
        const buffers = new Set(request.pages.map(page => page.buffer));
        const result = await executeReference(opened.at(-1), request, (manifest, chunks) => {
            assert.deepEqual(manifest, bytes(42));
            assert.equal(chunks.length, sizes.length);
            for (const [index, chunk] of chunks.entries()) {
                assert.equal(chunk.byteLength, sizes[index]);
                assert.ok(buffers.has(chunk.buffer), 'worker must use views over transferred buffers');
                for (let offset = 0; offset < chunk.length; offset++) {
                    const expected = offset === 1 ? index >>> 8 : index & 255;
                    if (chunk[offset] !== expected) assert.fail(`chunk ${index} byte ${offset} does not match`);
                }
            }
            return bytes(23);
        });
        assert.deepEqual(result, {ok:true, value:bytes(23)});
        api.zone_worker_cancel(id);
    }
});

test('generated worker forwards the zero-chunk smoke payload and rejects malformed framing', async t => {
    const {api, reserve, workers, opened} = await harness(t);
    const id = reserve();
    api.reference_worker_start(id, Uint8Array.from(manifestBytes));
    const {manifest,pages,lengths} = workers[0].requests[0];
    assert.deepEqual(pages, []);
    assert.deepEqual(lengths, new Uint32Array());
    const result = await executeReference(opened[0], {manifest,pages,lengths}, (received, chunks) => {
        assert.deepEqual(received, Uint8Array.from(manifestBytes));
        assert.deepEqual(chunks, []);
        return bytes(9);
    });
    assert.deepEqual(result, {ok:true, value:bytes(9)});
    const a = new Uint8Array(4), b = new Uint8Array(4);
    const malformed = [
        [[a], Uint32Array.of(0)],                       // empty chunk
        [[a,b], Uint32Array.of(4, 3)],                  // aggregate above cap
        [[a], Uint32Array.of(5)],                       // overlong chunk
        [[a], Uint32Array.of(4, 1)],                    // missing page
        [[a,b], Uint32Array.of(2, 2)],                  // unused page
        [[a,a], Uint32Array.of(4, 2)],                  // aliased pages
        [[a.subarray(0, 3)], Uint32Array.of(3)],         // invalid fixed page size
        [[a], Uint32Array.of(1, 1, 1, 1)],              // count above cap
        [[a], new Uint32Array(4).subarray(0, 1)],        // oversized length backing buffer
        [[a], [1]],                                    // wrong table type
    ];
    for (const [pages, lengths] of malformed) {
        const reply = await executeReference(opened[0], {manifest,pages,lengths}, () => {
            assert.fail('invalid framing reached Wasm');
        });
        assert.deepEqual(reply, {ok:false, value:'Invalid packed reference chunks'});
    }
    api.zone_worker_cancel(id);
});

test('typed reply cap, malformed responses, error cap and message loss', async t => {
    const {api, reserve, workers} = await harness(t);
    for (const reply of [undefined, {ok: true, value: new Uint8Array(9)}, {ok: true, value: 'not bytes'},
        {ok: true, value: bytes(1, 2).subarray(0, 1)}, {ok: 1, value: bytes(1)}, {ok: true, value: bytes()}]) {
        const id = reserve();
        api.reference_worker_start(id, bytes(10));
        workers.at(-1).reply(reply);
        assert.match(api.reference_worker_poll(id), /Invalid or oversized/);
    }
    const workerError = reserve();
    api.reference_worker_start(workerError, bytes(1));
    workers.at(-1).reply({ok: false, value: 'a'.repeat(10_000)});
    assert.equal(api.reference_worker_poll(workerError).length, 1024);
    const decodeError = reserve();
    api.reference_worker_start(decodeError, bytes(1));
    workers.at(-1).onmessageerror();
    assert.match(api.reference_worker_poll(decodeError), /could not be received/);
});

test('clock admission, anchored expiry at every state, and synthetic late replies', async t => {
    const {api, reserve, workers, clock, timers, bootElapsed} = await harness(t);
    clock(NaN);
    assert.throws(() => reserve(), /clock unavailable/);
    assert.equal(timers.size, 0, 'clock refusal must precede state and timer effects');
    clock(100);
    const abandoned = reserve();
    assert.equal(abandoned, 1);
    const canceled = reserve();
    api.reference_worker_start(canceled, bytes(1));
    api.zone_worker_cancel(canceled);
    assert.equal(workers[0].terminated, true);
    const replacement = reserve();
    workers[0].reply({ok: true, value: bytes(1)});
    assert.equal(api.reference_worker_poll(replacement), null);
    assert.equal(api.reference_worker_poll(canceled), 'Reference worker was retired');
    clock(30_100); // Simulate a delayed timeout task: no timer callbacks have fired.
    assert.throws(() => api.reference_worker_push(abandoned, bytes(1)), /retired/);
    const running = reserve(); // Reaps expired reservations before admitting a new one.
    api.reference_worker_start(running, bytes(1));
    const complete = reserve();
    api.reference_worker_start(complete, bytes(1));
    workers.at(-1).reply({ok: true, value: bytes(1)});
    assert.equal(api.reference_worker_deadline(running), 60_100);
    clock(60_100);
    workers.at(-2).reply({ok: true, value: bytes(1)});
    assert.equal(api.reference_worker_poll(running), 'Reference worker was retired');
    assert.equal(api.reference_worker_poll(complete), 'Reference worker was retired');
    assert.equal(workers.at(-2).terminated, true);
    assert.equal(timers.size, 0);
    const startsTooLate = reserve();
    bootElapsed(30_000);
    const manifest = bytes(1);
    assert.throws(() => api.reference_worker_start(startsTooLate, manifest), /retired/);
    assert.equal(manifest.byteLength, 1, 'a worker that boots too late cannot transfer input');
    assert.equal(workers.at(-1).requests.length, 0);
    assert.equal(workers.at(-1).terminated, true);
    const timed = reserve();
    const fire = timers.values().next().value;
    fire();
    assert.equal(api.reference_worker_poll(timed), 'Reference worker was retired');
    assert.equal(timers.size, 0);
});

test('failed post or unpaired package releases its reservation without retry', async t => {
    const {api, reserve, workers, failPost, mismatch, revoked, timers} = await harness(t);
    const id = reserve();
    failPost();
    assert.throws(() => api.reference_worker_start(id, bytes(1)), /could not start/);
    assert.equal(workers[0].terminated, true);
    assert.ok(revoked.has(workers[0].url));
    assert.equal(api.reference_worker_poll(id), 'Reference worker was retired');
    const missing = reserve();
    mismatch();
    assert.throws(() => api.reference_worker_start(missing, bytes(1)), /does not match/);
    assert.equal(workers.length, 1);
    assert.equal(timers.size, 0);
});
