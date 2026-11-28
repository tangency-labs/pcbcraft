//! Disposable same-build browser workers. Traps, timeouts and cancellation retire an instance.
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
const workers = new Map();
let serial = 0;
export function zone_worker_start(payload, board) {
    if (workers.size >= 2) throw 'Zone fill worker capacity reached';
    const preload = [...document.querySelectorAll('link[rel="preload"][type="application/wasm"]')];
    const scripts = [...document.querySelectorAll('link[rel="modulepreload"]')];
    const wasm = preload.find(link => /_bg\.wasm$/.test(new URL(link.href).pathname));
    if (!wasm) throw 'Zone fill worker WASM entry is unavailable';
    const moduleUrl = wasm.href.replace(/_bg\.wasm$/, '.js');
    if (!scripts.some(link => link.href === moduleUrl)) throw 'Zone fill worker module does not match the packaged WASM entry';
    const code = `import init, {pcbcraft_fill_worker, pcbcraft_check_worker} from ${JSON.stringify(moduleUrl)};
        const ready = init({module_or_path: ${JSON.stringify(wasm.href)}}).then(() => null, error => String(error));
        const docs = new Map();
        self.onmessage = async ({data}) => {
            try {
                if (data.chunk) {
                    let entry = docs.get(data.path);
                    if (!entry) {
                        entry = new Uint8Array(data.size);
                        docs.set(data.path, entry);
                    }
                    entry.set(data.chunk, data.offset);
                    return;
                }
                const loadError = await ready;
                if (loadError !== null) throw loadError;
                if (data.board) {
                    pcbcraft_check_worker(data.board, [...docs], frame => self.postMessage({frame}));
                    self.postMessage({ok:true, value:''});
                } else {
                    const report = completed => self.postMessage({completed});
                    self.postMessage({ok:true, value:pcbcraft_fill_worker(data, report)});
                }
            } catch (error) { self.postMessage({ok:false, value:String(error)}); }
        };`;
    const url = URL.createObjectURL(new Blob([code], {type:'text/javascript'}));
    let worker;
    try { worker = new Worker(url, {type:'module'}); }
    catch(error) { URL.revokeObjectURL(url); throw String(error); }
    const id = ++serial;
    const state = {worker,url,result:null,timer:null,completed:0,frames:new Map(),read:0,written:0,board};
    workers.set(id,state);
    const finish = (ok,value) => {
        if (!workers.has(id) || state.result !== null) return;
        clearTimeout(state.timer);worker.terminate();URL.revokeObjectURL(url);
        state.result = (ok?'O':'E') + value;
        if (!ok) state.frames.clear();
    };
    worker.onmessage = ({data}) => {
        if (typeof data.frame === 'string') {
            if (state.result === null) state.frames.set(state.written++, data.frame);
        } else if (Number.isSafeInteger(data.completed)) {
            if (state.result === null) state.completed = Math.max(state.completed, data.completed);
        } else {
            finish(data.ok,data.value);
        }
    };
    worker.onerror = event => { event.preventDefault();finish(false,event.message || 'Zone fill worker failed'); };
    state.arm = () => {
        state.timer=setTimeout(()=>finish(false,'Copper worker timed out after 30 seconds'),30000);
    };
    if (board === '') {
        state.arm();
        try { worker.postMessage(payload); } catch(error) { finish(false,String(error)); }
    }
    return id;
}
export function zone_worker_chunk(id, path, size, offset, bytes) {
    const state = workers.get(id);
    if (!state || state.result !== null) throw 'Checker worker is not ready for input';
    // Slice a single bounded view of WASM memory before transferring its copy.
    const chunk = bytes.slice();
    state.worker.postMessage({path,size,offset,chunk}, [chunk.buffer]);
}
export function zone_worker_check(id) {
    const state = workers.get(id);
    if (!state || state.result !== null) throw 'Checker worker is not ready to check';
    state.arm();
    state.worker.postMessage({board:state.board});
}
export function zone_worker_poll(id) {
    const state=workers.get(id);
    if (!state) return 'EZone fill worker was retired';
    if (state.frames.has(state.read)) {
        const index = state.read++;
        const frame = state.frames.get(index);
        state.frames.delete(index);
        return 'F' + frame;
    }
    if (state.result === null) return null;
    workers.delete(id);return state.result;
}
export function zone_worker_progress(id) {
    return workers.get(id)?.completed ?? 0;
}
export function zone_worker_cancel(id) {
    const state=workers.get(id);if(!state)return;
    clearTimeout(state.timer);state.worker.terminate();URL.revokeObjectURL(state.url);workers.delete(id);
}
"#)]
extern "C" {
    #[wasm_bindgen(catch)]
    fn zone_worker_start(payload: &str, board: &str) -> Result<u32, JsValue>;
    #[wasm_bindgen(catch)]
    fn zone_worker_chunk(id: u32, path: &str, size: u32, offset: u32, bytes: &[u8]) -> Result<(), JsValue>;
    #[wasm_bindgen(catch)]
    fn zone_worker_check(id: u32) -> Result<(), JsValue>;
    fn zone_worker_poll(id: u32) -> Option<String>;
    fn zone_worker_progress(id: u32) -> usize;
    fn zone_worker_cancel(id: u32);
}

/// Start only an isolated worker; inability to start is an error, never foreground fallback.
pub(super) fn start(payload: &str) -> Result<u32, String> {
    zone_worker_start(payload, "").map_err(error_text)
}

/// Spawn the same disposable worker with an explicit checker target but no document copies.
pub(super) fn start_check(target: pcbcraft_engine::board::view::BoardTarget) -> Result<u32, String> {
    let board = serde_json::to_string(&target).map_err(|e| e.to_string())?;
    zone_worker_start("", &board).map_err(error_text)
}

/// Send one bounded, transferable portion of a native document.
pub(super) fn send(id: u32, path: &str, size: usize, offset: usize, bytes: &[u8]) -> Result<(), String> {
    let size = u32::try_from(size).map_err(|e| e.to_string())?;
    let offset = u32::try_from(offset).map_err(|e| e.to_string())?;
    zone_worker_chunk(id, path, size, offset, bytes).map_err(error_text)
}

/// End input and start the worker's normal runtime deadline.
pub(super) fn run(id: u32) -> Result<(), String> {
    zone_worker_check(id).map_err(error_text)
}

/// Move one frame or terminal notice across the WASM boundary.
pub(super) fn next(id: u32) -> Option<String> {
    zone_worker_poll(id)
}

/// Preserve JS messages without assuming a thrown value is a string.
fn error_text(e: JsValue) -> String {
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

/// Pending work is nonblocking; every terminal result consumes and retires its worker handle.
pub(super) fn poll(id: u32) -> Option<Result<String, String>> {
    zone_worker_poll(id).map(|response| match response.strip_prefix('O') {
        Some(result) => Ok(result.to_owned()),
        None => Err(response.strip_prefix('E').unwrap_or(&response).to_owned()),
    })
}
/// Read the last complete zone count without draining the terminal result.
pub(super) fn progress(id: u32) -> usize {
    zone_worker_progress(id)
}
/// Immediate host cancellation needs no acknowledgement or join from an executing kernel.
pub(super) fn cancel(id: u32) {
    zone_worker_cancel(id);
}
