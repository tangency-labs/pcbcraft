// The editor serializes preview jobs. Keep a worker warm for layer changes,
// then release its WebAssembly memory and local component mesh cache on idle.
let worker, idle, retained = false;
export function hasSnapshot() { return retained; }

// Start shader setup after the editor has had a chance to paint the loading pane.
export function warmBoard(callback) {
    if (window.requestIdleCallback) window.requestIdleCallback(callback, {timeout: 120});
    else requestAnimationFrame(() => setTimeout(callback, 0));
}
function stop() {
    worker?.terminate();
    worker = undefined;
    retained = false;
}

function createWorker() {
    const wasm = [...document.querySelectorAll('link[rel="preload"][type="application/wasm"]')]
        .find(link => /_bg\.wasm$/.test(new URL(link.href).pathname));
    const glue = [...document.querySelectorAll('link[rel="modulepreload"]')]
        .find(link => link.href === wasm?.href.replace(/_bg\.wasm$/, '.js'));
    if (!glue) throw new Error('Board preview module is unavailable.');
    const step = new URL('pcbcraft-step.js', glue.href);
    const source = `import { initSync, pcbcraft_board_preview } from ${JSON.stringify(glue.href)};
        import { readStep } from ${JSON.stringify(import.meta.url)};
        let ready = false;
        const read = (hash, bytes) => readStep(${JSON.stringify(step.href)}, hash, bytes);
        function publish(mesh) {
            self.postMessage({partial: mesh}, [mesh[1].buffer, mesh[3].buffer]);
        }
        self.onmessage = async ({data}) => {
            try {
                if (!ready) initSync({module: data.module});
                ready = true;
                const mesh = await pcbcraft_board_preview(data.project, data.options, publish, read);
                self.postMessage({mesh}, [mesh[1].buffer, mesh[3].buffer]);
            } catch (e) { self.postMessage({error: String(e)}); }
        };`;
    const url = URL.createObjectURL(new Blob([source], {type: 'text/javascript'}));
    try { return new Worker(url, {type: 'module'}); }
    finally { URL.revokeObjectURL(url); }
}

export async function buildBoard(module, project, options, publish) {
    clearTimeout(idle);
    worker ??= createWorker();
    let timer, bare;
    try {
        return await new Promise((resolve, reject) => {
            timer = setTimeout(() => reject('Board preview timed out.'), 60000);
            worker.onmessage = ({data}) => {
                if (data.partial) {
                    bare = data.partial;
                    publish(bare);
                } else if (data.mesh) { retained = true; resolve(data.mesh); }
                else reject(data.error);
            };
            worker.onerror = event => reject(event.message || 'Board preview worker failed.');
            worker.onmessageerror = () => reject('Unreadable board preview.');
            worker.postMessage({module, project, options}, [project.buffer]);
        });
    } catch (error) {
        // A kernel trap must never poison another request or discard a usable board.
        stop();
        if (!bare) throw error;
        console.warn('Component preview unavailable', error);
        bare[0][7] = 1;
        return bare;
    } finally {
        clearTimeout(timer);
        if (worker) {
            worker.onmessage = worker.onerror = worker.onmessageerror = null;
            idle = setTimeout(stop, 60000);
        }
    }
}

// Raw local triangles precede source-frame and placement transforms. Bump the
// namespace for changes to STEP tessellation, units or the packed vertex layout.
const storeName = 'triangles';
const budget = 64 * 1024 * 1024;
let database;
function openCache() {
    return database ??= new Promise((resolve, reject) => {
        const request = indexedDB.open('pcbcraft-step-10um-v1', 1);
        request.onupgradeneeded = () => {
            const db = request.result;
            db.createObjectStore(storeName);
            db.createObjectStore('sizes');
        };
        request.onblocked = request.onerror = () => reject(new Error('Preview cache unavailable'));
        request.onsuccess = () => {
            const db = request.result;
            db.onversionchange = () => db.close();
            resolve(db);
        };
    });
}

async function cached(key) {
    const db = await openCache();
    return new Promise(resolve => {
        const request = db.transaction(storeName).objectStore(storeName).get(key);
        request.onerror = () => resolve(null);
        request.onsuccess = () => {
            const data = request.result;
            if (!(data instanceof Float64Array) || !data.length || data.length > 5000000 ||
                data.length % 10 || !data.every(Number.isFinite)) return resolve(null);
            resolve(data);
        };
    });
}

// Serialize eviction with insertion across tabs. Read only metadata when
// selecting old entries so eviction never loads the whole cache into memory.
async function remember(key, data) {
    if (!data.length || data.byteLength > budget) return;
    const db = await openCache();
    const tx = db.transaction([storeName, 'sizes'], 'readwrite');
    const meshes = tx.objectStore(storeName), sizes = tx.objectStore('sizes');
    const records = sizes.getAll();
    records.onsuccess = () => {
        let total = data.byteLength;
        for (const row of records.result.sort((a,b) => b.time - a.time)) {
            if (row.key === key) continue;
            if (total + row.size <= budget) total += row.size;
            else { sizes.delete(row.key); meshes.delete(row.key); }
        }
        sizes.put({key, size: data.byteLength, time: Date.now()}, key);
        meshes.put(data, key);
    };
}

// The board worker queues at most two independent models in placement order.
// Each import has its own kernel instance so a trap cannot affect the board.
const lanes = [{}, {}];
let compiled;
async function compileStep(url) {
    const response = await fetch(new URL('pcbcraft-step_bg.wasm', url));
    if (!response.ok) throw new Error('STEP module unavailable');
    if (response.headers.get('Content-Type') === 'application/wasm') {
        return WebAssembly.compileStreaming(response);
    }
    return WebAssembly.compile(await response.arrayBuffer());
}

function createLane(url) {
    const source = `import {initSync, step_preview} from ${JSON.stringify(url)};
        let ready = false;
        self.onmessage = ({data}) => {
            try {
                if (!ready) initSync({module: data.module});
                ready = true;
                const mesh = step_preview(data.bytes);
                self.postMessage(mesh, [mesh.buffer]);
            } catch (error) {
                if (error instanceof WebAssembly.RuntimeError) { self.postMessage(false); return; }
                self.postMessage(null);
            }
        };`;
    const blob = URL.createObjectURL(new Blob([source], {type: 'text/javascript'}));
    try { return new Worker(blob, {type: 'module'}); }
    finally { URL.revokeObjectURL(blob); }
}

async function importModel(url, bytes) {
    // Share the compiled code, but keep kernel memory isolated for each import lane.
    const module = await (compiled ??= compileStep(url).catch(error => {
        compiled = undefined;
        throw error;
    }));
    // Recheck after waking because several queued imports may see the same release.
    let lane;
    while (!(lane = lanes.find(l => !l.busy))) {
        await Promise.race(lanes.map(l => l.busy));
    }
    const worker = lane.worker ??= createLane(url);
    let release;
    lane.busy = new Promise(resolve => { release = resolve; });
    try {
        return await new Promise((resolve, reject) => {
            worker.onmessage = event => event.data === false ? reject() : resolve(event.data);
            worker.onerror = worker.onmessageerror = reject;
            worker.postMessage({module, bytes}, [bytes.buffer]);
        });
    } catch {
        worker.terminate();
        lane.worker = undefined;
        return null;
    } finally {
        worker.onmessage = worker.onerror = worker.onmessageerror = null;
        lane.busy = undefined;
        release();
    }
}

export async function readStep(url, hash, bytes) {
    const hit = await cached(hash).catch(() => null);
    if (hit) return hit;
    const data = await importModel(url, bytes).catch(() => null);
    if (data) remember(hash, data).catch(() => {});
    return data;
}
