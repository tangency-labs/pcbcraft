//! Opt-in native-window proof, using the same authenticated transport as a demonstration.
//! Each ignored scenario owns a winit event loop, which a process can create only once:
//! run one scenario per process, e.g. `cargo test -p pcbcraft-app -- --ignored native_window_resizes`.
use super::*;
use pcbcraft_mcp::{Backend, live::Remote};
use std::sync::{Arc, Mutex, mpsc};

/// Execute one accepted input exactly once, then poll its completion with a bounded deadline.
pub(super) fn input(remote: &mut Remote, id: &str, params: Value) -> Result<(), String> {
    let accepted = remote.call("engine.execute", json!({"command":id,"params":params})).map_err(|failure| failure.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        let status = remote.call("engine.execute", json!({"command":"ui.inspect","params":{}})).map_err(|failure| failure.to_string())?;
        let operation = &status["operation"];
        if operation["ticket"] == accepted["ticket"] {
            match operation["state"].as_str() {
                Some("completed") => return Ok(()),
                Some("cancelled") => return Err(status.to_string()),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    Err(format!("Native input did not complete: {id}"))
}

/// Capture only this isolated test display when an evidence destination was explicitly supplied.
pub(super) fn capture(name: &str) -> Result<(), String> {
    if let Some(root) = std::env::var_os("PCBCRAFT_UI_EVIDENCE") {
        // A completed ticket acknowledges UI processing, not compositor presentation.
        std::thread::sleep(Duration::from_millis(500));
        let destination = std::path::PathBuf::from(root).join(format!("native-{name}.png"));
        let status = std::process::Command::new("import").args(["-window", "root"]).arg(destination).status().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Native test capture failed".into());
        }
    }
    Ok(())
}

struct Window {
    app: PcbApp,
    done: mpsc::Receiver<Result<(), String>>,
    result: Arc<Mutex<Option<Result<(), String>>>>,
    saw_wire: bool,
    closing: bool,
}

impl eframe::App for Window {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut RawInput) {
        self.app.automation_input(ctx, raw);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.closing {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.app.frame(ui);
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title("PCBcraft UI automation test".into()));
        self.saw_wire |= matches!(self.app.views.active.schematic.tool, Some(crate::Tool::Wire { .. }));
        if let Ok(result) = self.done.try_recv() {
            let result = result.and_then(|()| {
                if !self.saw_wire {
                    return Err("Native button click did not arm Wire".into());
                }
                if self.app.session.project().is_none_or(|p| p.name != "Native recorded circuit") {
                    return Err("Native text input did not rename the project".into());
                }
                Ok(())
            });
            *self.result.lock().unwrap() = Some(result);
            self.closing = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
}

/// Run on an isolated X11 display; no user settings, projects or ordinary app windows are used.
#[test]
#[ignore = "requires isolated X11, a GPU/software adapter and local sockets"]
fn native_window_input_uses_real_controls() {
    use winit::platform::x11::EventLoopBuilderExtX11;
    let result = Arc::new(Mutex::new(None));
    let outcome = result.clone();
    let (send, done) = mpsc::sync_channel(1);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("PCBcraft UI automation test").with_inner_size([1600.0, 1000.0]).with_active(true),
        persist_window: false,
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_x11().with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "PCBcraft UI automation test",
        options,
        Box::new(move |cc| {
            pcbcraft_chrome::install(&cc.egui_ctx);
            let mut app = PcbApp::default();
            app.session.apply("project.new", &json!({})).map_err(|e| e.to_string())?;
            app.session
                .apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}))
                .map_err(|e| e.to_string())?;
            app.views.active.bind_opened_project(&app.session);
            app.automation.observing = true;
            let control = crate::live_control::LiveControl::start(&cc.egui_ctx)?;
            let (port, token) = (control.port(), control.secret().to_owned());
            app.live_control = Some(control);
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            std::thread::spawn(move || {
                let run = || -> Result<(), String> {
                    let mut remote = Remote::new(port, &token)?;
                    let deadline = Instant::now() + Duration::from_secs(10);
                    loop {
                        let handles = remote.call("engine.execute", json!({"command":"ui.handles","params":{"window":0}}));
                        if handles.as_ref().is_ok_and(|h| {
                            h["focused"] == true
                                && h["handles"].as_array().is_some_and(|targets| targets.iter().any(|t| t["name"] == "toolbar:Connect:Wire"))
                        }) {
                            break;
                        }
                        if Instant::now() > deadline {
                            return Err(format!("Native targets did not become ready/focused: {handles:?}"));
                        }
                        std::thread::sleep(Duration::from_millis(16));
                    }
                    input(&mut remote, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Connect:Wire"}}))?;
                    capture("wire")?;
                    input(&mut remote, "ui.key", json!({"window":0,"key":"Escape"}))?;
                    input(&mut remote, "ui.click", json!({"window":0,"target":{"handle":"menu:File"}}))?;
                    input(&mut remote, "ui.click", json!({"window":0,"target":{"handle":"menu:Rename Project…"}}))?;
                    input(&mut remote, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}}))?;
                    input(&mut remote, "ui.text", json!({"window":0,"text":"Native recorded circuit"}))?;
                    capture("dialog")?;
                    input(&mut remote, "ui.click", json!({"window":0,"target":{"handle":"button:OK"}}))?;
                    capture("completed")?;
                    Ok(())
                };
                let _ = send.send(run());
            });
            Ok(Box::new(Window { app, done, result: outcome, saw_wire: false, closing: false }))
        }),
    )
    .unwrap();
    result.lock().unwrap().take().expect("native window closed without a result").unwrap();
}

/// Open `view` in a detached editor window, wait until that window is measured, close it
/// natively, then expect `ui.window` and `ui.resize` to refuse the same window ID.
fn closed_window(remote: &mut Remote, ctx: &egui::Context, view: u64) -> Result<(), String> {
    let mut call =
        |id: &str, params: Value| remote.call("engine.execute", json!({"command":id,"params":params})).map_err(|failure| failure.to_string());
    let ready =
        |status: Value| status["ready_windows"].as_array().map(|ids| ids.iter().filter_map(Value::as_u64).collect::<Vec<_>>()).unwrap_or_default();
    let before = ready(call("ui.inspect", json!({}))?);
    call("view.open_window", json!({"view":view}))?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let opened = loop {
        if let Some(id) = ready(call("ui.inspect", json!({}))?).into_iter().find(|id| !before.contains(id)) {
            break id;
        }
        if Instant::now() > deadline {
            return Err("No detached window was opened and measured".into());
        }
        std::thread::sleep(Duration::from_millis(16));
    };
    call("ui.window", json!({"window":opened}))?;
    ctx.send_viewport_cmd_to(crate::editor_windows::viewport(HostId(opened)), egui::ViewportCommand::Close);
    ctx.request_repaint();
    let refused = |result: Result<Value, String>| result.is_err_and(|error| error.contains("Unknown editor window"));
    while !refused(call("ui.window", json!({"window":opened}))) {
        if Instant::now() > deadline {
            return Err(format!("Detached window {opened} did not close"));
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    if !refused(call("ui.resize", json!({"window":opened,"width":1280.0,"height":800.0}))) {
        return Err(format!("Closed window {opened} accepted a resize"));
    }
    Ok(())
}

/// Request one size, then poll `ui.window` until the window reports it applied or constrained.
fn resize(remote: &mut Remote, width: f64, height: f64) -> Result<Value, String> {
    let call = |remote: &mut Remote, id: &str, params: Value| {
        remote.call("engine.execute", json!({"command":id,"params":params})).map_err(|failure| failure.to_string())
    };
    let requested = call(remote, "ui.resize", json!({"window":0,"width":width,"height":height}))?;
    if requested["state"] != "pending" {
        return Err(format!("Resize was not accepted: {requested}"));
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        let window = call(remote, "ui.window", json!({"window":0}))?;
        if window["resize"]["state"] != "pending" {
            return Ok(window);
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    Err(format!("Resize to {width}×{height} did not settle"))
}

pub(super) struct Sized {
    pub(super) app: PcbApp,
    pub(super) done: mpsc::Receiver<Result<(), String>>,
    pub(super) result: Arc<Mutex<Option<Result<(), String>>>>,
    pub(super) closing: bool,
}

impl eframe::App for Sized {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut RawInput) {
        self.app.automation_input(ctx, raw);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Skip the app once closing, so its unsaved-project guard cannot cancel the test's Close.
        if self.closing {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.app.frame(ui);
        if let Ok(result) = self.done.try_recv() {
            *self.result.lock().unwrap() = Some(result);
            self.closing = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
}

/// Run on an isolated X11 display of at least 1920×1080 logical points plus decorations, managed by a
/// window manager that enforces WM_NORMAL_HINTS (for example Openbox) so the constraint case is real.
#[test]
#[ignore = "requires isolated X11 of at least 1920×1080 with a hint-enforcing window manager, a GPU/software adapter and local sockets"]
fn native_window_resizes_to_recording_sizes() {
    use winit::platform::x11::EventLoopBuilderExtX11;
    let result = Arc::new(Mutex::new(None));
    let outcome = result.clone();
    let (send, done) = mpsc::sync_channel(1);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("PCBcraft window size test").with_inner_size([1600.0, 1000.0]).with_active(true),
        persist_window: false,
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_x11().with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "PCBcraft window size test",
        options,
        Box::new(move |cc| {
            pcbcraft_chrome::install(&cc.egui_ctx);
            let mut app = PcbApp::default();
            app.session.apply("project.new", &json!({})).map_err(|e| e.to_string())?;
            app.views.active.bind_opened_project(&app.session);
            app.automation.observing = true;
            let control = crate::live_control::LiveControl::start(&cc.egui_ctx)?;
            let (port, token) = (control.port(), control.secret().to_owned());
            app.live_control = Some(control);
            let (ctx, view) = (cc.egui_ctx.clone(), app.views.active.id().0);
            std::thread::spawn(move || {
                let run = || -> Result<(), String> {
                    let mut remote = Remote::new(port, &token)?;
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while remote.call("engine.execute", json!({"command":"ui.window","params":{"window":0}})).is_err() {
                        if Instant::now() > deadline {
                            return Err("Native window geometry did not become ready".into());
                        }
                        std::thread::sleep(Duration::from_millis(16));
                    }
                    for (width, height) in [(1280.0, 800.0), (1920.0, 1080.0)] {
                        let window = resize(&mut remote, width, height)?;
                        if window["resize"]["state"] != "applied" || window["client"] != json!({"width":width,"height":height}) {
                            return Err(format!("Window did not reach {width}×{height}: {window}"));
                        }
                        let at = remote
                            .call("engine.execute", json!({"command":"ui.at","params":{"window":0,"handle":"toolbar:Connect:Wire"}}))
                            .map_err(|failure| failure.to_string())?;
                        if at["layout"] != window["layout"]
                            || at["x"].as_f64().is_none_or(|x| x >= width)
                            || at["y"].as_f64().is_none_or(|y| y >= height)
                        {
                            return Err(format!("Targets were not measured at {width}×{height}: {at}"));
                        }
                        capture(&format!("{width}x{height}"))?;
                    }
                    // The window manager, not the app, keeps the window one point short of the request.
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::MaxInnerSize(egui::vec2(1279.0, 800.0)));
                    ctx.request_repaint();
                    let window = resize(&mut remote, 1280.0, 800.0)?;
                    let (width, height) = (window["client"]["width"].as_f64(), window["client"]["height"].as_f64());
                    if window["resize"]["state"] != "constrained"
                        || window["resize"]["requested"] != json!({"width":1280.0,"height":800.0})
                        || !width.is_some_and(|w| w <= 1279.5)
                        || !height.is_some_and(|h| h <= 800.5)
                    {
                        return Err(format!("A window-manager constraint was not reported with the measured size: {window}"));
                    }
                    closed_window(&mut remote, &ctx, view)
                };
                let _ = send.send(run());
            });
            Ok(Box::new(Sized { app, done, result: outcome, closing: false }))
        }),
    )
    .unwrap();
    result.lock().unwrap().take().expect("native window closed without a result").unwrap();
}

/// Decode a `ui.screenshot` reply's PNG, and save it as evidence when a destination was supplied.
fn picture(shot: &Value, name: &str) -> Result<image::RgbaImage, String> {
    use base64::Engine as _;
    let encoded = shot["png_base64"].as_str().ok_or_else(|| format!("No picture in {name}"))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|e| e.to_string())?;
    if let Some(root) = std::env::var_os("PCBCRAFT_UI_EVIDENCE") {
        std::fs::write(std::path::PathBuf::from(root).join(format!("native-screenshot-{name}.png")), &bytes).map_err(|e| e.to_string())?;
    }
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).map_err(|e| e.to_string())?.to_rgba8();
    if (Some(u64::from(image.width())), Some(u64::from(image.height()))) != (shot["width"].as_u64(), shot["height"].as_u64()) {
        return Err(format!("The {name} PNG is not the size the reply states"));
    }
    // A drawn editor has many colors; a blank or failed readback has one or two.
    let colors: std::collections::HashSet<[u8; 4]> = image.pixels().map(|pixel| pixel.0).collect();
    if colors.len() < 16 {
        return Err(format!("The {name} picture has only {} colors", colors.len()));
    }
    Ok(image)
}

/// A real window answers `ui.screenshot` with the frame it presented: the whole window at its
/// measured physical size, and the focused view cropped to its canvas.
#[test]
#[ignore = "requires isolated X11, a GPU/software adapter and local sockets"]
fn native_window_screenshots_its_presented_frame() {
    use winit::platform::x11::EventLoopBuilderExtX11;
    let result = Arc::new(Mutex::new(None));
    let outcome = result.clone();
    let (send, done) = mpsc::sync_channel(1);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("PCBcraft screenshot test").with_inner_size([1280.0, 800.0]).with_active(true),
        persist_window: false,
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_x11().with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "PCBcraft screenshot test",
        options,
        Box::new(move |cc| {
            pcbcraft_chrome::install(&cc.egui_ctx);
            let mut app = PcbApp::default();
            app.session.apply("project.new", &json!({})).map_err(|e| e.to_string())?;
            app.session
                .apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}))
                .map_err(|e| e.to_string())?;
            app.views.active.bind_opened_project(&app.session);
            app.automation.observing = true;
            let control = crate::live_control::LiveControl::start(&cc.egui_ctx)?;
            let (port, token) = (control.port(), control.secret().to_owned());
            app.live_control = Some(control);
            let view = app.views.active.id().0;
            std::thread::spawn(move || {
                let run = || -> Result<(), String> {
                    let mut remote = Remote::new(port, &token)?;
                    let mut call = |id: &str, params: Value| {
                        remote.call("engine.execute", json!({"command":id,"params":params})).map_err(|failure| failure.to_string())
                    };
                    let deadline = Instant::now() + Duration::from_secs(10);
                    let window = loop {
                        if let Ok(window) = call("ui.window", json!({"window":0})) {
                            break window;
                        }
                        if Instant::now() > deadline {
                            return Err("Native window geometry did not become ready".into());
                        }
                        std::thread::sleep(Duration::from_millis(16));
                    };
                    let whole = call("ui.screenshot", json!({"window":0,"max_side":4096}))?;
                    let scale = window["scale"].as_f64().unwrap_or(1.0);
                    let physical = |key: &str| window["client"][key].as_f64().map(|points| (points * scale).round() as u32);
                    let image = picture(&whole, "window")?;
                    if (Some(image.width()), Some(image.height())) != (physical("width"), physical("height")) {
                        return Err(format!("The window picture is not the window's physical size: {window}"));
                    }
                    let canvas = call("ui.screenshot", json!({"window":0,"view":view}))?;
                    let cropped = picture(&canvas, "view")?;
                    // The canvas lies below the ribbon; it can span the window's full width.
                    if canvas["view"]["id"] != view || cropped.width() > image.width() || cropped.height() >= image.height() {
                        return Err(format!("The view picture is not its canvas: {}", canvas["view"]));
                    }
                    Ok(())
                };
                let _ = send.send(run());
            });
            Ok(Box::new(Sized { app, done, result: outcome, closing: false }))
        }),
    )
    .unwrap();
    result.lock().unwrap().take().expect("native window closed without a result").unwrap();
}
