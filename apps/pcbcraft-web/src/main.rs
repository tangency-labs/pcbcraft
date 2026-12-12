//! PCBCraft in the browser: the same app as the desktop, through eframe's web runner (WebGPU where
//! the browser has it, WebGL2 otherwise). Build with `trunk build --release` from this directory.
//! The output goes to `dist/web`.

/// Start PCBCraft in the page's canvas. In the isolated fill worker, which imports this module
/// too, there is no window, so it returns at once without starting a UI. Without the canvas it
/// logs an error and stops. Once the app has started, the loading animation is dismissed with
/// [`dismiss_loading`]. If the app cannot start, the loader stays and shows why instead.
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
                Ok(()) => dismiss_loading(loading),
                Err(e) => {
                    log::error!("failed to start: {e:?}");
                    loading.set_text_content(Some("PCBCraft could not start in this browser. It needs WebGPU or WebGL2."));
                }
            }
        }
    });
}

/// The loading animation (`assets/branding/pcbcraft-loading.svg`) settles into the finished logo
/// and wordmark 2.0 s after it starts. This adds a short hold, so a fast load never cuts the stack
/// off halfway. A slower load dismisses as soon as the app is ready.
#[cfg(target_arch = "wasm32")]
const LOADING_MIN_MS: f64 = 2300.0;
/// The fade from the loading screen into the app, matching the page's CSS transition.
#[cfg(target_arch = "wasm32")]
const LOADING_FADE_MS: i32 = 300;

/// Take the loading screen away once its animation has reached the finished logo: wait out what
/// is left of `LOADING_MIN_MS` since the animation started, fade it, then remove it. The
/// animation's own clock is read rather than the page's, which also counts the time before the
/// loader was parsed. With no running animation, as under `prefers-reduced-motion` where the
/// still logo shows, there is nothing to wait for. Without a window it goes at once.
#[cfg(target_arch = "wasm32")]
fn dismiss_loading(el: web_sys::Element) {
    use eframe::wasm_bindgen::JsCast as _;
    let Some(window) = web_sys::window() else {
        el.remove();
        return;
    };
    let wait = (LOADING_MIN_MS - loading_animation_ms(&window)).max(0.0) as i32;
    let fade = wasm_bindgen::closure::Closure::once_into_js(move || {
        let _ = el.set_attribute("class", "done");
        let gone = wasm_bindgen::closure::Closure::once_into_js(move || el.remove());
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(gone.unchecked_ref(), LOADING_FADE_MS);
        }
    });
    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(fade.unchecked_ref(), wait);
}

/// How long the loading animation has run, in milliseconds: the longest-running animation on the
/// page, which before the app's first frame is only the loader's. Its keyframes all start
/// together and repeat, so this counts from the first stack. With no running animation it
/// reports `LOADING_MIN_MS`, so nothing waits.
#[cfg(target_arch = "wasm32")]
fn loading_animation_ms(window: &web_sys::Window) -> f64 {
    use eframe::wasm_bindgen::JsCast as _;
    let Some(document) = window.document() else { return LOADING_MIN_MS };
    document
        .get_animations()
        .iter()
        .filter_map(|animation| animation.dyn_into::<web_sys::Animation>().ok()?.current_time())
        .reduce(f64::max)
        .unwrap_or(LOADING_MIN_MS)
}

/// Forward completed-zone counts while calculation stays in the isolated worker.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn pcbcraft_fill_worker(request: &str, progress: &js_sys::Function) -> String {
    pcbcraft_engine::board::fill::worker::execute_reporting(request, &mut |completed| {
        let _ = progress.call1(&wasm_bindgen::JsValue::NULL, &wasm_bindgen::JsValue::from(completed as u32));
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("pcbcraft-web only runs in a browser. Build it with `trunk build --release` from apps/pcbcraft-web.");
}
