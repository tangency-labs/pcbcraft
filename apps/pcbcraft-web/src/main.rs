//! PCBCraft in the browser: the same app as the desktop, through eframe's web runner (WebGPU where
//! the browser has it, WebGL2 otherwise). Build with `trunk build --release` from this directory.
//! The output goes to `dist/web`.

#[cfg(target_arch = "wasm32")]
fn main() {
    // Isolated board workers import the same module without bootstrapping the UI.
    if web_sys::window().is_none() {
        return;
    }
    use eframe::wasm_bindgen::JsCast as _;

    const CANVAS_ID: &str = "pcbcraft_canvas";
    const LOADING_ID: &str = "pcbcraft_loading";

    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        let started =
            eframe::WebRunner::new().start(canvas, eframe::WebOptions::default(), Box::new(|cc| Ok(Box::new(pcbcraft_app::PcbApp::new(cc))))).await;
        if let Some(loading) = document.get_element_by_id(LOADING_ID) {
            match started {
                Ok(()) => loading.remove(),
                Err(e) => {
                    log::error!("failed to start: {e:?}");
                    loading.set_text_content(Some("PCBCraft could not start in this browser. It needs WebGPU or WebGL2."));
                }
            }
        }
    });
}

/// Forward completed-zone counts while calculation stays in the isolated worker.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn pcbcraft_fill_worker(request: &str, progress: &js_sys::Function) -> String {
    pcbcraft_engine::board::fill::worker::execute_reporting(request, &mut |completed| {
        let _ = progress.call1(&wasm_bindgen::JsValue::NULL, &wasm_bindgen::JsValue::from(completed as u32));
    })
}

/// Run only the compact, read-only zone proof in a worker, with no Session or UI state.
/// Reject the whole request's shape and byte bounds before copying its payload into WASM.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn pcbcraft_reference_worker(
    manifest: &wasm_bindgen::JsValue,
    chunks: &wasm_bindgen::JsValue,
) -> Result<js_sys::Uint8Array, wasm_bindgen::JsValue> {
    use pcbcraft_engine::board::reference_check::{MAX_CHUNK_BYTES, MAX_ISLAND_BYTES, MAX_ISLANDS, MAX_MANIFEST_BYTES, evaluate_zone_worker};
    use std::sync::atomic::AtomicBool;
    use wasm_bindgen::{JsCast, JsValue};

    if web_sys::window().is_some() {
        return Err(JsValue::from_str("The isolated reference check must run in a worker."));
    }
    let manifest = reference_worker_bytes(manifest, MAX_MANIFEST_BYTES)?;
    let chunks = chunks.dyn_ref::<js_sys::Array>().ok_or_else(|| JsValue::from_str("Invalid isolated reference chunks."))?;
    let count = chunks.length();
    if count as usize > MAX_ISLANDS {
        return Err(JsValue::from_str("Too many isolated reference chunks."));
    }
    let mut inputs = Vec::with_capacity(count as usize);
    let mut total = 0;
    for index in 0..count {
        let chunk = chunks.get(index);
        let (chunk, len) = reference_worker_bytes(&chunk, MAX_CHUNK_BYTES.min(MAX_ISLAND_BYTES - total))?;
        total += len;
        inputs.push((chunk, len));
    }
    let copy = |(bytes, len): (js_sys::Uint8Array, usize)| {
        let mut buf = vec![0; len];
        bytes.copy_to(&mut buf);
        buf
    };
    let manifest = copy(manifest);
    let chunks = inputs.into_iter().map(copy).collect::<Vec<_>>();
    let reply = evaluate_zone_worker(&manifest, &chunks, &AtomicBool::new(false))
        .and_then(|report| report.encode())
        .map_err(|error| JsValue::from_str(&error.to_string()))?;
    Ok(js_sys::Uint8Array::from(reply.as_slice()))
}

/// Check the type and bounded length without constructing or copying a JavaScript array.
#[cfg(target_arch = "wasm32")]
fn reference_worker_bytes(value: &wasm_bindgen::JsValue, cap: usize) -> Result<(js_sys::Uint8Array, usize), wasm_bindgen::JsValue> {
    use wasm_bindgen::{JsCast, JsValue};

    let bytes = value.dyn_ref::<js_sys::Uint8Array>().ok_or_else(|| JsValue::from_str("Invalid isolated reference buffer."))?;
    let len = bytes.length() as usize;
    if len == 0 || len > cap {
        return Err(JsValue::from_str("Isolated reference buffer exceeds its transport bound."));
    }
    Ok((bytes.clone(), len))
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("pcbcraft-web only runs in a browser. Build it with `trunk build --release` from apps/pcbcraft-web.");
}
