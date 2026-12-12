//! Run the real PCBcraft editor beside an original, disposable adapter test surface.
//! This backend is a thread-local mock, not SolidCraft or an external GPU guest.

#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_app::hosted_panes::{Command, Contribution, Event, Port, Provider, Request, Update};

#[cfg(not(target_arch = "wasm32"))]
/// Retry a lifecycle completion off the UI thread; cancellation ends a stalled publication.
fn publish(provider: &Provider, mut event: Event) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match provider.publish(event) {
            Ok(()) => return true,
            Err(std::sync::mpsc::TrySendError::Full(returned)) if !provider.cancelled() && std::time::Instant::now() < deadline => {
                event = returned;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(_) => return false,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Produce immutable sample frames without borrowing the application or its project session.
fn mock_provider(ctx: egui::Context, provider: Provider) {
    let mut running = false;
    let mut generation = 0;
    let mut alternate = false;
    let mut visible = true;
    while !provider.cancelled() {
        let command = match provider.commands.recv_timeout(std::time::Duration::from_millis(20)) {
            Ok(command) => command,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let Command { generation: requested, request } = command;
        let repaint = match request {
            Request::Start { visible: shown } => {
                visible = shown;
                generation = requested;
                running = true;
                if !publish(&provider, Event { generation, update: Update::Ready }) {
                    break;
                }
                true
            }
            _ if requested != generation => continue,
            Request::Stop => {
                running = false;
                if !publish(&provider, Event { generation, update: Update::Stopped }) {
                    break;
                }
                false
            }
            Request::Visibility(shown) => {
                visible = shown;
                shown
            }
            Request::Input { events, .. } => {
                let changed = events
                    .iter()
                    .any(|event| matches!(event, egui::Event::PointerButton { pressed: true, .. } | egui::Event::Key { pressed: true, .. }));
                if changed {
                    alternate = !alternate;
                }
                changed
            }
            Request::Resize { .. } => true,
        };
        if running && visible && repaint {
            let mut pixels = Vec::with_capacity(64 * 64);
            for y in 0..64 {
                for x in 0..64 {
                    let light = (x / 8 + y / 8) % 2 == 0;
                    pixels.push(match (alternate, light) {
                        (false, true) => egui::Color32::from_rgb(60, 125, 180),
                        (false, false) => egui::Color32::from_rgb(25, 60, 95),
                        (true, true) => egui::Color32::from_rgb(155, 100, 55),
                        (true, false) => egui::Color32::from_rgb(80, 45, 25),
                    });
                }
            }
            let image = egui::ColorImage::new([64, 64], pixels);
            let texture = ctx.load_texture("host adapter mock", image, egui::TextureOptions::NEAREST);
            if !publish(&provider, Event { generation, update: Update::Frame(texture) }) {
                break;
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Explicitly launch the opt-in experiment with a normal project and independent settings.
fn main() -> eframe::Result {
    let project = std::env::args_os()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/sensor-node/project.json"));
    let options = eframe::NativeOptions {
        persist_window: false,
        viewport: pcbcraft_app::desktop_window_chrome(
            egui::ViewportBuilder::default().with_inner_size([1400.0, 900.0]).with_min_inner_size(pcbcraft_app::MAIN_WINDOW_MIN_SIZE),
        ),
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration::default().with_surface_config(eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY),
        ..Default::default()
    };
    eframe::run_native(
        "PCBcraft host adapter experiment",
        options,
        Box::new(move |cc| {
            let mut app = Box::new(pcbcraft_app::PcbApp::new(cc));
            app.set_integrated_titlebar(true);
            let (port, provider) = Port::channel(&cc.egui_ctx);
            app.register_hosted_pane(
                Contribution { owner: "pcbcraft".into(), id: "host-adapter-demo".into(), title: "Host adapter demo".into() },
                port,
            )?;
            let ctx = cc.egui_ctx.clone();
            std::thread::Builder::new().name("host pane mock provider".into()).spawn(move || mock_provider(ctx, provider))?;
            app.set_startup_project(project);
            if let Some(path) = std::env::var_os("PCBCRAFT_HOST_PANE_CONNECTION") {
                app.set_startup_live_mcp(path.into());
            }
            Ok(app)
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {}
