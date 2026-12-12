//! Transfer a bounded editor snapshot to a disposable, same-build browser worker.
use super::*;
use std::sync::mpsc::Sender;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen(module = "/src/library_editors/land_pattern/browser.mjs")]
extern "C" {
    #[derive(Debug)]
    type Job;
    #[wasm_bindgen(catch, js_name = startLandCheck)]
    fn start_job(payload: &str) -> Result<Job, JsValue>;
    #[wasm_bindgen(method, getter)]
    fn promise(this: &Job) -> js_sys::Promise;
    #[wasm_bindgen(method)]
    fn cancel(this: &Job);
}

/// Closing the dialog retires the worker even if it hasn't sent a reply.
#[derive(Debug)]
pub(super) struct Running(Job);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn message(error: JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("Land check worker: {error:?}"))
}

pub(super) fn start(item: &Item, params: &Value, tx: Sender<ReportResult>, ctx: Context) -> Result<Running, String> {
    let payload = serde_json::to_string(&(item, params)).map_err(|e| e.to_string())?;
    let job = start_job(&payload).map_err(message)?;
    let reply = JsFuture::from(job.promise());
    wasm_bindgen_futures::spawn_local(async move {
        let result = reply.await.map_err(message).and_then(|text| {
            let text = text.as_string().ok_or("Expected a land check report.")?;
            serde_json::from_str(&text).map_err(|e| e.to_string())
        });
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    Ok(Running(job))
}

/// Entry point imported by the isolated module worker, never called by the UI.
#[wasm_bindgen]
pub fn pcbcraft_land_check(payload: &str) -> Result<String, JsValue> {
    let (item, params): (Item, Value) = serde_json::from_str(payload).map_err(|e| e.to_string())?;
    let reply = check_authoring_item(&item, &params["input"], params.get("tolerance_nm"))?;
    serde_json::to_string(&ReportView::from_reply(&reply)?).map_err(|e| JsValue::from_str(&e.to_string()))
}
