// Use the same Trunk module as the board preview, but a private worker per job.
// A superseded coordinate change can terminate CPU work, not just ignore its reply.
const jobs = new Map();
export function cancelBlock(id) { jobs.get(id)?.(); }
export function yieldBlock() { return new Promise(resolve => setTimeout(resolve, 0)); }

export async function prepareBlock(module, id, snapshot, request) {
    const wasm = [...document.querySelectorAll('link[rel="preload"][type="application/wasm"]')]
        .find(link => /_bg\.wasm$/.test(new URL(link.href).pathname));
    const glue = [...document.querySelectorAll('link[rel="modulepreload"]')]
        .find(link => link.href === wasm?.href.replace(/_bg\.wasm$/, '.js'));
    if (!glue) throw new Error('Reusable block module is unavailable.');
    const source = `import {initSync, pcbcraft_prepare_block} from ${JSON.stringify(glue.href)};
        self.onmessage = ({data}) => {
            try {
                initSync({module: data.module});
                const result = pcbcraft_prepare_block(data.snapshot, data.request);
                self.postMessage({result}, result[0].map(batch => batch.buffer));
            } catch (error) { self.postMessage({error: String(error)}); }
        };`;
    const url = URL.createObjectURL(new Blob([source], {type: 'text/javascript'}));
    let worker, timer;
    try {
        worker = new Worker(url, {type: 'module'});
        return await new Promise((resolve, reject) => {
            jobs.set(id, () => reject('Block preparation canceled.'));
            timer = setTimeout(() => reject('Block preparation timed out.'), 120000);
            worker.onerror = event => reject(event.message || 'Block worker failed.');
            worker.onmessageerror = () => reject('Unreadable block result.');
            worker.onmessage = ({data}) => data.result ? resolve(data.result) : reject(data.error);
            worker.postMessage({module, snapshot, request}, [snapshot.buffer]);
        });
    } finally {
        jobs.delete(id);
        clearTimeout(timer);
        worker?.terminate();
        URL.revokeObjectURL(url);
    }
}
