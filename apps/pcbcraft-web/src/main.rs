//! PCBCraft in the browser: the same app as the desktop, through eframe's web runner (WebGPU where
//! the browser has it, WebGL2 otherwise). Build with `trunk build --release` from this directory.
//! The output goes to `dist/web`.

#[cfg(target_arch = "wasm32")]
fn main() {
    // The same module is imported by an isolated fill worker; it must not bootstrap a UI there.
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

/// Check the shipped snapshot in the isolated worker and send bounded editor report frames.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn pcbcraft_check_worker(board: &str, docs: &js_sys::Array, send: &js_sys::Function) -> Result<(), wasm_bindgen::JsValue> {
    use pcbcraft_engine::{board::drc::browser, persistence::Documents};
    use wasm_bindgen::{JsCast as _, JsValue};

    let run = || -> Result<(), String> {
        let mut files = Documents::new();
        let mut bytes = 0_usize;
        for file in docs.iter() {
            let pair = file.dyn_into::<js_sys::Array>().map_err(|_| "Invalid checker document pair.")?;
            let path = pair.get(0).as_string().ok_or("Missing checker document path.")?;
            let data = pair.get(1).dyn_into::<js_sys::Uint8Array>().map_err(|_| "Missing checker document bytes.")?;
            bytes = bytes.saturating_add(data.length() as usize);
            if bytes > browser::MAX_BYTES || files.insert(path, data.to_vec()).is_some() {
                return Err("Invalid isolated checker document bundle.".into());
            }
        }
        browser::execute(&files, board, &mut |frame| {
            send.call1(&JsValue::UNDEFINED, &JsValue::from_str(frame)).map_err(|_| "Could not send isolated checker report.".to_owned()).map(drop)
        })
    };
    run().map_err(|error| JsValue::from_str(&error))
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("pcbcraft-web only runs in a browser. Build it with `trunk build --release` from apps/pcbcraft-web.");
}
