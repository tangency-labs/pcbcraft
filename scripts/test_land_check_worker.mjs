// Exercise the packaged worker bridge without a GPU or WASM build.
import assert from 'node:assert/strict';
import test from 'node:test';
import {startLandCheck} from '../crates/app/src/library_editors/land_pattern/browser.mjs';

test('dispatch, cancellation and refusal never run the check on the caller', async t => {
    const base = 'https://pcbcraft.invalid/build';
    globalThis.document = {querySelectorAll: selector => [{href: base + (selector.includes('application/wasm') ? '_bg.wasm' : '.js')}]};
    let current;
    globalThis.Worker = class {
        constructor(url, options) { assert.match(url, /^blob:/); assert.equal(options.type, 'module'); current = this; }
        postMessage(request) { this.request = request; }
        terminate() { this.stopped = (this.stopped ?? 0) + 1; }
    };
    t.after(() => { delete globalThis.document; delete globalThis.Worker; });
    const first = startLandCheck('immutable snapshot');
    assert.equal(current.request, 'immutable snapshot');
    assert.equal(current.stopped, undefined);
    current.onmessage({data: {reply: 'report'}});
    assert.equal(await first.promise, 'report');
    first.cancel();
    assert.equal(current.stopped, 1);

    const closing = startLandCheck('another snapshot');
    closing.cancel();
    current.onmessage({data: {reply: 'late'}});
    await assert.rejects(closing.promise, /canceled/);
    assert.equal(current.stopped, 1);

    const refused = startLandCheck('omitted land');
    current.onmessage({data: {error: 'pad 1 has no mounting copper to compare'}});
    await assert.rejects(refused.promise, /no mounting copper/);
    assert.equal(current.stopped, 1);
    globalThis.document.querySelectorAll = () => [];
    assert.throws(() => startLandCheck('no worker'), /unavailable/);
});
