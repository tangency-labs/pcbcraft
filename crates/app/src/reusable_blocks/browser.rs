//! Browser transfer glue. Yield while encoding the source and run the actual block
//! command in a private worker, never as an inline fallback on the editor thread.
use super::{Arc, AtomicBool, BlockJob, CommandError, Context, Ordering, PreparedBlock, mpsc};
use js_sys::{Array, Promise, Uint8Array};
use pcbcraft_engine::persistence::PackedEncoder;
use std::sync::atomic::AtomicU32;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen(module = "/src/reusable_blocks/browser.mjs")]
extern "C" {
    #[wasm_bindgen(js_name = yieldBlock)]
    fn yield_block() -> Promise;
    #[wasm_bindgen(js_name = cancelBlock)]
    fn cancel_block(id: u32);
    #[wasm_bindgen(js_name = prepareBlock)]
    fn prepare_block(module: JsValue, id: u32, snapshot: Uint8Array, request: &str) -> Promise;
}

pub(super) struct Worker(u32);

impl Drop for Worker {
    fn drop(&mut self) {
        cancel_block(self.0);
    }
}

impl Worker {
    /// Queue transfer only after the current UI callback installs the pending job.
    pub(super) fn start(
        ctx: Context,
        job: BlockJob,
        cancel: Arc<AtomicBool>,
        tx: mpsc::SyncSender<Result<Option<PreparedBlock>, CommandError>>,
    ) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        wasm_bindgen_futures::spawn_local(async move {
            let outcome = run(id, job, &cancel).await.map_err(CommandError::Unavailable);
            let _ = tx.try_send(outcome);
            ctx.request_repaint();
        });
        Self(id)
    }
}

/// A browser task boundary between encoder steps lets paint, Cancel and edits run.
async fn resume(cancel: &AtomicBool) -> bool {
    JsFuture::from(yield_block()).await.is_ok() && !cancel.load(Ordering::Relaxed)
}

/// Transfer one job. A dropped job cannot start a worker or adopt a late result.
async fn run(id: u32, job: BlockJob, cancel: &AtomicBool) -> Result<Option<PreparedBlock>, String> {
    if !resume(cancel).await {
        return Ok(None);
    }
    let (mut encoder, request) = job.browser_input()?;
    let documents = loop {
        if let Some(documents) = encoder.step(256)? {
            break documents;
        }
        if !resume(cancel).await {
            return Ok(None);
        }
    };
    let mut archive = PackedEncoder::new(documents)?;
    let snapshot = loop {
        if !resume(cancel).await {
            return Ok(None);
        }
        if let Some(bytes) = archive.step()? {
            let transfer = Uint8Array::new_with_length(bytes.len() as u32);
            let mut offset = 0;
            for chunk in bytes.chunks(256 * 1024) {
                if !resume(cancel).await {
                    return Ok(None);
                }
                let end = offset + chunk.len() as u32;
                transfer.subarray(offset, end).copy_from(chunk);
                offset = end;
            }
            break transfer;
        }
    };
    drop(archive);
    let result = JsFuture::from(prepare_block(wasm_bindgen::module(), id, snapshot, &request))
        .await
        .map_err(|error| error.as_string().unwrap_or_else(|| format!("Block worker failed: {error:?}")))?;
    if !resume(cancel).await {
        return Ok(None);
    }
    let result = result.dyn_into::<Array>().map_err(|_| "Invalid worker response.")?;
    let buffers = result.get(0).dyn_into::<Array>().map_err(|_| "Missing worker batches.")?;
    let output = result.get(1).as_string().ok_or("Missing worker report.")?;
    let batches = (0..buffers.length()).map(|i| {
        let bytes = buffers.get(i).dyn_into::<Uint8Array>().map_err(|_| "Invalid worker batch.")?;
        Ok(bytes.to_vec())
    });
    job.browser_result(batches, &output, || resume(cancel)).await
}

/// Entry point in the worker's own WebAssembly instance. Only native data crosses heaps.
#[wasm_bindgen]
pub fn pcbcraft_prepare_block(snapshot: Vec<u8>, request: String) -> Result<Array, JsValue> {
    let (batches, report) = BlockJob::browser_prepare(&snapshot, &request)?;
    let buffers = Array::new();
    for batch in batches {
        buffers.push(&Uint8Array::from(batch.as_slice()));
    }
    Ok(Array::of2(&buffers, &JsValue::from_str(&report)))
}
