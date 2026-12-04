//! Disposable same-build browser workers. Fill, DRC and reference checks share two page slots.
use js_sys::Uint8Array;
use pcbcraft_engine::board::reference_check::{
    MAX_CHUNK_BYTES, MAX_ISLAND_BYTES, MAX_ISLANDS, MAX_MANIFEST_BYTES, MAX_REPORT_BYTES, ZoneWorkerError, ZoneWorkerReport,
};
use wasm_bindgen::{JsCast, prelude::*};

#[wasm_bindgen(inline_js = r#"
const workers = new Map();
const timeoutMs = 30000;
let serial = 0;

function nextId() {
    // A retired handle must never alias a later request, even on an unusually long-lived page.
    if (serial === 0xffffffff) throw 'Browser worker handles exhausted';
    return ++serial;
}

function launch(exportName, handler) {
    const preload = [...document.querySelectorAll('link[rel="preload"][type="application/wasm"]')];
    const scripts = [...document.querySelectorAll('link[rel="modulepreload"]')];
    const wasm = preload.find(link => /_bg\.wasm$/.test(new URL(link.href).pathname));
    if (!wasm) throw 'Zone fill worker WASM entry is unavailable';
    const moduleUrl = wasm.href.replace(/_bg\.wasm$/, '.js');
    if (!scripts.some(link => link.href === moduleUrl)) throw 'Zone fill worker module does not match the packaged WASM entry';
    const code = `import init, {${exportName} as run} from ${JSON.stringify(moduleUrl)};
        self.onmessage = async ({data}) => {
            try { await init({module_or_path: ${JSON.stringify(wasm.href)}});
                ${handler}
            } catch (error) { self.postMessage({ok:false, value:String(error).slice(0,1024)}); }
        };`;
    const url = URL.createObjectURL(new Blob([code], {type:'text/javascript'}));
    try { return {worker:new Worker(url, {type:'module'}), url}; }
    catch (error) { URL.revokeObjectURL(url); throw error; }
}

function stopWorker(state) {
    if (!state.worker) return;
    state.worker.terminate();
    URL.revokeObjectURL(state.url);
    state.worker = null;
    state.url = null;
}

function release(id, state) {
    if (workers.get(id) !== state) return;
    workers.delete(id);
    clearTimeout(state.timer);
    stopWorker(state);
    // Even callbacks queued before termination must not keep buffers from this request.
    state.staged = null;
    state.result = null;
}

export function zone_worker_start(payload) {
    reapReferences();
    if (workers.size >= 2) throw 'Zone fill worker capacity reached';
    const id = nextId();
    const {worker,url} = launch('pcbcraft_fill_worker', `
        const report = completed => self.postMessage({completed});
        self.postMessage({ok:true, value:run(data, report)});`);
    const state = {kind:'legacy',worker,url,result:null,timer:null,completed:0};
    const finish = (ok,value) => {
        if (workers.get(id) !== state || state.result !== null) return;
        clearTimeout(state.timer);
        stopWorker(state);
        state.result = (ok?'O':'E') + value;
    };
    worker.onmessage = ({data}) => {
        if (Number.isSafeInteger(data.completed)) {
            if (state.result === null) state.completed = Math.max(state.completed, data.completed);
        } else {
            finish(data.ok,data.value);
        }
    };
    worker.onerror = event => { event.preventDefault(); finish(false,event.message || 'Zone fill worker failed'); };
    state.timer = setTimeout(() => finish(false,'Zone fill worker timed out after 30 seconds'), timeoutMs);
    workers.set(id,state);
    try { worker.postMessage(payload); } catch (error) { finish(false,String(error)); }
    return id;
}

export function zone_worker_poll(id) {
    const state = workers.get(id);
    if (state?.kind !== 'legacy') return 'EZone fill worker was retired';
    if (state.result === null) return null;
    const result = state.result;
    release(id,state);
    return result;
}

export function zone_worker_progress(id) {
    return workers.get(id)?.completed ?? 0;
}

export function zone_worker_cancel(id) {
    const state = workers.get(id);
    if (state) release(id,state);
}

// A missing or broken clock must not reserve, copy, start, or publish a reference request.
export function reference_worker_now() {
    try {
        const now = globalThis.performance?.now?.();
        return Number.isFinite(now) && now >= 0 ? now : NaN;
    } catch { return NaN; }
}

function reapReferences(now = reference_worker_now()) {
    if (!Number.isFinite(now)) return;
    for (const [id,state] of workers) {
        if (state.kind === 'reference' && now >= state.deadline) release(id,state);
    }
}

export function reference_worker_reserve(maxManifest, maxChunk, maxBytes, maxCount, maxReply) {
    const now = reference_worker_now();
    if (!Number.isFinite(now)) throw 'Reference worker clock unavailable';
    reapReferences(now);
    if (workers.size >= 2) return 0;
    const id = nextId();
    const state = {
        kind:'reference', deadline:now + timeoutMs, timer:null, worker:null, url:null, result:null,
        staged:{pages:[], used:maxChunk, lengths:null, count:0, bytes:0}, maxManifest, maxChunk, maxBytes, maxCount, maxReply,
    };
    state.timer = setTimeout(() => release(id,state), timeoutMs);
    workers.set(id,state);
    return id;
}

export function reference_worker_deadline(id) {
    return workers.get(id)?.deadline ?? NaN;
}

function liveReference(id, state) {
    if (state?.kind !== 'reference' || workers.get(id) !== state) return false;
    const now = reference_worker_now();
    if (Number.isFinite(now) && now < state.deadline) return true;
    release(id,state);
    return false;
}

function staging(id) {
    const state = workers.get(id);
    if (!liveReference(id,state)) throw 'Reference worker was retired';
    if (!state.staged) throw 'Reference worker already started';
    return state;
}

function ownedBytes(value, limit) {
    return value instanceof Uint8Array && value.byteLength > 0 && value.byteLength <= limit
        && value.buffer instanceof ArrayBuffer && value.byteOffset === 0 && value.byteLength === value.buffer.byteLength;
}

// Greedy whole-chunk packing keeps each push bounded and avoids copying a chunk on the
// worker. Any two consecutive pages together use more than one page's capacity, so a
// 16 MiB payload can occupy at most 127 of these 256 KiB pages, not 16,384 buffers.
export function reference_worker_push(id, bytes) {
    const state = staging(id);
    const staged = state.staged;
    if (!ownedBytes(bytes,state.maxChunk) || staged.count >= state.maxCount || bytes.byteLength > state.maxBytes - staged.bytes) {
        throw 'Reference worker chunk exceeds its transport bound';
    }
    staged.lengths ??= new Uint32Array(state.maxCount);
    if (bytes.byteLength > state.maxChunk - staged.used) {
        staged.pages.push(new Uint8Array(state.maxChunk));
        staged.used = 0;
    }
    staged.pages[staged.pages.length - 1].set(bytes,staged.used);
    staged.lengths[staged.count++] = bytes.byteLength;
    staged.used += bytes.byteLength;
    staged.bytes += bytes.byteLength;
}

// Self-contained: inserted into the disposable worker, not run on the foreground thread.
// Recreate the same greedy page boundaries using bounded views and require exact framing.
function unpackReferencePages(pages, lengths, pageBytes, maxBytes, maxCount) {
    const fail = () => { throw 'Invalid packed reference chunks'; };
    const pageBound = 2 * Math.floor((maxBytes - 1) / pageBytes) + 1;
    if (!Array.isArray(pages) || pages.length > pageBound || !(lengths instanceof Uint32Array)
        || !(lengths.buffer instanceof ArrayBuffer) || lengths.byteOffset !== 0 || lengths.buffer.byteLength > maxCount * 4
        || lengths.length > maxCount || pages.length > lengths.length) fail();
    const buffers = new Set();
    for (const page of pages) {
        if (!(page instanceof Uint8Array) || !(page.buffer instanceof ArrayBuffer) || page.byteOffset !== 0
            || page.byteLength !== pageBytes || page.buffer.byteLength !== pageBytes || buffers.has(page.buffer)) fail();
        buffers.add(page.buffer);
    }
    const chunks = new Array(lengths.length);
    let page = -1;
    let used = pageBytes;
    let total = 0;
    for (let index = 0; index < lengths.length; index++) {
        const len = lengths[index];
        if (len === 0 || len > pageBytes || len > maxBytes - total) fail();
        if (len > pageBytes - used) { page++; used = 0; }
        if (page >= pages.length) fail();
        chunks[index] = pages[page].subarray(used,used + len);
        used += len;
        total += len;
    }
    if (page + 1 !== pages.length) fail();
    return chunks;
}

export function reference_worker_start(id, manifest) {
    const state = staging(id);
    if (!ownedBytes(manifest,state.maxManifest)) throw 'Reference worker manifest exceeds its transport bound';
    try {
        const {worker,url} = launch('pcbcraft_reference_worker', `
            const unpack = ${unpackReferencePages.toString()};
            const chunks = unpack(data.pages, data.lengths, ${state.maxChunk}, ${state.maxBytes}, ${state.maxCount});
            const value = run(data.manifest, chunks);
            self.postMessage({ok:true, value}, [value.buffer]);`);
        state.worker = worker;
        state.url = url;
        const finish = (result) => {
            if (!liveReference(id,state) || state.result !== null) return;
            stopWorker(state);
            state.result = result;
        };
        worker.onmessage = ({data}) => {
            if (data?.ok === true && ownedBytes(data.value,state.maxReply)) finish(data.value);
            else if (data?.ok === false && typeof data.value === 'string') finish(data.value.slice(0,1024));
            else finish('Invalid or oversized reference worker response');
        };
        worker.onerror = event => { event.preventDefault(); finish('Reference worker failed to load or execute'); };
        worker.onmessageerror = () => finish('Reference worker response could not be received');
        const {pages,lengths:table,count} = state.staged;
        // Keep the fixed page buffers and only expose the initialized entries of the length table.
        // Do not iterate over the individual chunks or copy their payloads at dispatch.
        const lengths = table ? table.subarray(0,count) : new Uint32Array(0);
        const transfer = [manifest.buffer, lengths.buffer, ...pages.map(page => page.buffer)];
        // Transfer once, with no re-send on failure. Recheck after construction and boot.
        if (!liveReference(id,state)) throw 'Reference worker was retired';
        state.staged = null;
        worker.postMessage({manifest,pages,lengths}, transfer);
    } catch (error) {
        release(id,state);
        throw typeof error === 'string' ? error.slice(0,1024) : 'Reference worker could not start';
    }
}

export function reference_worker_poll(id) {
    const state = workers.get(id);
    if (!liveReference(id,state)) return 'Reference worker was retired';
    if (state.result === null) return null;
    const result = state.result;
    release(id,state);
    return result;
}
"#)]
extern "C" {
    #[wasm_bindgen(catch)]
    fn zone_worker_start(payload: &str) -> Result<u32, JsValue>;
    fn zone_worker_poll(id: u32) -> Option<String>;
    fn zone_worker_progress(id: u32) -> usize;
    fn zone_worker_cancel(id: u32);

    fn reference_worker_now() -> f64;
    #[wasm_bindgen(catch)]
    fn reference_worker_reserve(max_manifest: usize, max_chunk: usize, max_bytes: usize, max_count: usize, max_reply: usize) -> Result<u32, JsValue>;
    fn reference_worker_deadline(id: u32) -> f64;
    #[wasm_bindgen(catch)]
    fn reference_worker_push(id: u32, bytes: &Uint8Array) -> Result<(), JsValue>;
    #[wasm_bindgen(catch)]
    fn reference_worker_start(id: u32, manifest: &Uint8Array) -> Result<(), JsValue>;
    fn reference_worker_poll(id: u32) -> JsValue;
}

/// Start only an isolated worker; inability to start is an error, never foreground fallback.
pub(super) fn start(payload: &str) -> Result<u32, String> {
    zone_worker_start(payload).map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))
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

/// The browser's monotonic clock; `NaN` means no safe elapsed-time bound is available.
pub(crate) fn now_ms() -> f64 {
    reference_worker_now()
}

/// A browser transport failure never represents an evaluated reference row.
#[derive(Debug)]
pub(crate) enum ReferenceWorkerError {
    /// Both page-wide slots are occupied by Fill, DRC, or reference work.
    Capacity,
    /// No valid monotonic clock is available to bound work.
    Clock,
    /// The one time allowance for preparation, execution and acceptance has elapsed.
    Timeout,
    /// The requested transport operation is not legal for this handle.
    Retired,
    /// The wire bytes exceed the engine transport limits.
    Limit,
    /// The isolated worker could not dispatch or return a valid reply.
    Transport(String),
    /// The bounded reply could not be decoded as an engine report.
    Report(ZoneWorkerError),
}

impl std::fmt::Display for ReferenceWorkerError {
    /// Explain the refusal without exposing an arbitrary worker payload.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Capacity => f.write_str("Browser worker capacity reached; retry after a running job completes."),
            Self::Clock => f.write_str("The browser reference check clock is unavailable."),
            Self::Timeout => f.write_str("The browser reference check timed out after 30 seconds."),
            Self::Retired => f.write_str("The browser reference worker was retired or already started."),
            Self::Limit => ZoneWorkerError::Limit.fmt(f),
            Self::Transport(reason) => f.write_str(reason),
            Self::Report(error) => error.fmt(f),
        }
    }
}

/// A reservation begins before host preparation and releases its page slot on drop.
#[derive(Debug)]
pub(crate) struct ReferenceWorker {
    id: Option<u32>,
    deadline: f64,
    staged: Option<(usize, usize)>, // (chunk count, island bytes); checked before copying
}

impl ReferenceWorker {
    /// Claim a shared page slot for a single fixed window, without booting an isolated worker.
    pub(crate) fn reserve() -> Result<Self, ReferenceWorkerError> {
        let id = reference_worker_reserve(MAX_MANIFEST_BYTES, MAX_CHUNK_BYTES, MAX_ISLAND_BYTES, MAX_ISLANDS, MAX_REPORT_BYTES)
            .map_err(reference_error)?;
        if id == 0 {
            return Err(ReferenceWorkerError::Capacity);
        }
        let worker = Self { id: Some(id), deadline: reference_worker_deadline(id), staged: Some((0, 0)) };
        worker.check_deadline()?;
        Ok(worker)
    }

    /// Recheck before each foreground preparation unit and around host acceptance, even after polling a reply.
    pub(crate) fn check_deadline(&self) -> Result<(), ReferenceWorkerError> {
        let now = now_ms();
        if !self.deadline.is_finite() || !now.is_finite() {
            return Err(ReferenceWorkerError::Clock);
        }
        if now >= self.deadline {
            return Err(ReferenceWorkerError::Timeout);
        }
        Ok(())
    }

    /// Copy a single bounded chunk into independent JS storage; nothing aliases WASM memory.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<(), ReferenceWorkerError> {
        self.check_deadline()?;
        let id = self.id.ok_or(ReferenceWorkerError::Retired)?;
        let (count, total) = self.staged.ok_or(ReferenceWorkerError::Retired)?;
        if bytes.is_empty() || bytes.len() > MAX_CHUNK_BYTES || count >= MAX_ISLANDS || bytes.len() > MAX_ISLAND_BYTES - total {
            return Err(ReferenceWorkerError::Limit);
        }
        reference_worker_push(id, &Uint8Array::from(bytes)).map_err(|error| self.check_deadline().err().unwrap_or_else(|| reference_error(error)))?;
        self.staged = Some((count + 1, total + bytes.len()));
        Ok(())
    }

    /// Boot exactly once and transfer the bounded manifest and all staged buffers in order.
    pub(crate) fn start(&mut self, manifest: &[u8]) -> Result<(), ReferenceWorkerError> {
        self.check_deadline()?;
        let id = self.id.ok_or(ReferenceWorkerError::Retired)?;
        if self.staged.is_none() {
            return Err(ReferenceWorkerError::Retired);
        }
        if manifest.is_empty() || manifest.len() > MAX_MANIFEST_BYTES {
            return Err(ReferenceWorkerError::Limit);
        }
        self.staged = None;
        reference_worker_start(id, &Uint8Array::from(manifest)).map_err(|error| self.check_deadline().err().unwrap_or_else(|| reference_error(error)))
    }

    /// Pending work never waits. Terminal status consumes the slot; only a capped typed array goes to the decoder.
    pub(crate) fn poll(&mut self) -> Option<Result<ZoneWorkerReport, ReferenceWorkerError>> {
        let id = self.id?;
        if let Err(error) = self.check_deadline() {
            self.cancel();
            return Some(Err(error));
        }
        let response = reference_worker_poll(id);
        if response.is_null() {
            return None;
        }
        self.cancel();
        Some(self.check_deadline().and_then(|()| decode_reply(response)).and_then(|report| {
            self.check_deadline()?;
            Ok(report)
        }))
    }

    /// Cancel and release immediately, even during preparation or before a queued late reply.
    pub(crate) fn cancel(&mut self) {
        if let Some(id) = self.id.take() {
            zone_worker_cancel(id);
        }
        self.staged = None;
    }
}

impl Drop for ReferenceWorker {
    /// Unmounting a view retires its handle without waiting for browser tasks or worker acknowledgement.
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Convert only the bridge's bounded error strings; arbitrary exceptions are not displayed.
fn reference_error(value: JsValue) -> ReferenceWorkerError {
    if let Some(message) = value.as_string() {
        if message == "Reference worker clock unavailable" { ReferenceWorkerError::Clock } else { ReferenceWorkerError::Transport(message) }
    } else {
        ReferenceWorkerError::Transport("The isolated reference worker failed.".into())
    }
}

/// Bound the final byte copy independently of the JS slot's checks, then decode no source metadata.
fn decode_reply(value: JsValue) -> Result<ZoneWorkerReport, ReferenceWorkerError> {
    let bytes = value.dyn_into::<Uint8Array>().map_err(reference_error)?;
    if bytes.length() == 0 || bytes.length() as usize > MAX_REPORT_BYTES {
        return Err(ReferenceWorkerError::Limit);
    }
    ZoneWorkerReport::decode(&bytes.to_vec()).map_err(ReferenceWorkerError::Report)
}
