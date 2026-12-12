//! Explicit Linux-only experiment: PCBcraft's pane backed by upstream MockCAE.
//! No CPU pixel transfer. The Vulkan external ownership gap remains unqualified.
use craft_embed::{Host, HostConfig, HostEvent};
use egui_wgpu::{RenderState, wgpu};
use pcbcraft_app::hosted_panes::{Contribution, Event, FrameLease, Port, Provider, Request, Update};
use std::{
    path::PathBuf,
    process::Command,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

/// One immutable host-owned GPU copy, independent of the guest's reusable pool.
struct CopiedFrame {
    id: egui::TextureId,
    render: RenderState,
    _texture: wgpu::Texture,
}
impl FrameLease for CopiedFrame {
    fn texture_id(&self) -> egui::TextureId {
        self.id
    }
}
impl Drop for CopiedFrame {
    /// Deregistration only updates renderer bookkeeping; wgpu retains submitted resources.
    fn drop(&mut self) {
        self.render.renderer.write().free_texture(&self.id);
    }
}

/// Finish the foreign read before polling upstream again, which may release that source.
/// The copy remains on the GPU; UI painting samples only the immutable local texture.
fn copy_frame(render: &RenderState, frame: &craft_embed::host::Frame) -> Result<Arc<dyn FrameLease>, String> {
    let texture = render.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("PCBcraft imported frame snapshot"),
        size: wgpu::Extent3d { width: frame.width, height: frame.height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: craft_embed::surface::FORMAT,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let mut encoder = render.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_texture(frame.view.texture().as_image_copy(), texture.as_image_copy(), texture.size());
    let submission = render.queue.submit([encoder.finish()]);
    render
        .device
        .poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: Some(Duration::from_secs(2)) })
        .map_err(|error| format!("GPU copy did not complete: {error}"))?;
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let id = render.renderer.write().register_native_texture(&render.device, &view, wgpu::FilterMode::Linear);
    Ok(Arc::new(CopiedFrame { id, render: render.clone(), _texture: texture }))
}

/// Retry lifecycle events off the UI thread; frames themselves can be coalesced.
fn publish(provider: &Provider, mut event: Event) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match provider.publish(event) {
            Ok(()) => return true,
            Err(mpsc::TrySendError::Full(returned)) if !provider.cancelled() && Instant::now() < deadline => {
                event = returned;
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return false,
        }
    }
}

/// Own all upstream synchronous transport and child teardown on this worker.
fn worker(ctx: egui::Context, provider: Provider, render: RenderState, executable: PathBuf) {
    let mut host: Option<Host> = None;
    let mut generation = 0;
    let mut visible = true;
    let mut frames = 0_u64;
    let mut last_tick = Instant::now();
    let mut last_frame = Instant::now();
    let mut connected = false;
    while !provider.cancelled() {
        for _ in 0..8 {
            let command = match provider.commands.try_recv() {
                Ok(command) => command,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            };
            match command.request {
                Request::Start { visible: shown } => {
                    host.take();
                    generation = command.generation;
                    visible = shown;
                    connected = false;
                    frames = 0;
                    last_frame = Instant::now();
                    let wake = ctx.clone();
                    let config = HostConfig {
                        width: 640,
                        height: 480,
                        pixels_per_point: ctx.pixels_per_point(),
                        dark_mode: ctx.theme() == egui::Theme::Dark,
                        tool_sets: vec!["linear-static".into()],
                    };
                    match Host::spawn(Command::new(&executable), &render.device, &render.adapter, config, move || wake.request_repaint()) {
                        Ok(started) => {
                            eprintln!("experiment: start generation={generation} host={} guest={}", std::process::id(), started.child_pid());
                            host = Some(started);
                        }
                        Err(error) => {
                            publish(&provider, Event { generation, update: Update::Failed(error.to_string()) });
                            return;
                        }
                    }
                }
                _ if command.generation != generation => {}
                Request::Stop => {
                    // Drop may wait for the child; it is never called by the UI.
                    host.take();
                    eprintln!("experiment: stopped generation={generation} frames={frames}");
                    if !publish(&provider, Event { generation, update: Update::Stopped }) {
                        return;
                    }
                }
                Request::Visibility(shown) => {
                    visible = shown;
                    if !shown && let Some(host) = &mut host {
                        host.send_input(Vec::new(), false);
                    }
                    last_frame = Instant::now();
                    eprintln!("experiment: visibility={shown} frames={frames}");
                }
                Request::Resize { pixels, scale } => {
                    if let Some(host) = &mut host {
                        host.resize(pixels[0], pixels[1], scale);
                    }
                }
                Request::Input { events, focused } => {
                    if let Some(host) = &mut host {
                        host.send_input(events, focused);
                    }
                }
            }
        }
        let Some(current) = &mut host else {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        let mut exited = false;
        let mut fresh_frame = false;
        for event in current.poll() {
            match event {
                HostEvent::Connected { app, .. } => {
                    connected = true;
                    eprintln!("experiment: connected app={app}");
                    if !publish(&provider, Event { generation, update: Update::Ready }) {
                        return;
                    }
                }
                HostEvent::Exited(reason) => {
                    eprintln!("experiment: guest exited: {reason}");
                    exited = true;
                }
                HostEvent::Warning(message) => {
                    eprintln!("experiment: warning: {message}");
                    exited = true;
                }
                HostEvent::Frame => {
                    // Copy below after this trusted prototype message burst.
                    last_frame = Instant::now();
                    fresh_frame = true;
                }
                _ => {}
            }
        }
        if exited {
            host.take();
            if !publish(&provider, Event { generation, update: Update::Stopped }) {
                return;
            }
            continue;
        }
        // The last frame's key can repeat as the pool cycles. Copy only when a
        // fresh Frame event arrived, including repeated keys in later cycles.
        if visible
            && fresh_frame
            && let Some(frame) = current.frame()
        {
            match copy_frame(&render, frame) {
                Ok(frame) => {
                    let _ = provider.publish(Event { generation, update: Update::LeasedFrame(frame) });
                    frames += 1;
                    if frames.is_multiple_of(120) {
                        eprintln!("experiment: copied frames={frames}");
                    }
                }
                Err(error) => {
                    publish(&provider, Event { generation, update: Update::Failed(error) });
                    return;
                }
            }
        }
        if visible && last_tick.elapsed() >= Duration::from_millis(16) {
            current.begin_frame();
            last_tick = Instant::now();
        }
        if visible && connected && last_frame.elapsed() > Duration::from_secs(5) {
            publish(&provider, Event { generation, update: Update::Failed("The guest stopped producing frames.".into()) });
            return;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    eprintln!("experiment: cancelled generation={generation} frames={frames}");
}

/// Only an explicit executable argument launches the trusted prepared mock; no project selects it.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let executable = std::env::args_os().nth(1).ok_or("Pass the prepared mock-cae executable path")?;
    let executable = std::fs::canonicalize(executable)?;
    let project = PathBuf::from(env!("PCBCRAFT_SOURCE_ROOT")).join("examples/sensor-node/project.json");
    eframe::run_native(
        "PCBcraft cross-process pane experiment",
        eframe::NativeOptions {
            persist_window: false,
            viewport: pcbcraft_app::desktop_window_chrome(
                egui::ViewportBuilder::default().with_inner_size([1400.0, 900.0]).with_min_inner_size(pcbcraft_app::MAIN_WINDOW_MIN_SIZE),
            ),
            wgpu_options: eframe::egui_wgpu::WgpuConfiguration::default().with_surface_config(eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY),
            ..Default::default()
        },
        Box::new(move |cc| {
            let render = cc.wgpu_render_state.clone().ok_or("This experiment needs the hardware Vulkan renderer")?;
            if render.adapter.get_info().backend != wgpu::Backend::Vulkan {
                return Err("This experiment is Linux/Vulkan only".into());
            }
            eprintln!("experiment: adapter={:?}", render.adapter.get_info());
            let mut app = Box::new(pcbcraft_app::PcbApp::new(cc));
            app.set_integrated_titlebar(true);
            let (port, provider) = Port::channel(&cc.egui_ctx);
            app.register_hosted_pane(
                Contribution { owner: "pcbcraft".into(), id: "cross-process-mock".into(), title: "MockCAE experiment".into() },
                port,
            )?;
            let ctx = cc.egui_ctx.clone();
            std::thread::Builder::new().name("cross-process pane provider".into()).spawn(move || worker(ctx, provider, render, executable))?;
            app.set_startup_project(project);
            if let Some(path) = std::env::var_os("PCBCRAFT_HOST_PANE_CONNECTION") {
                app.set_startup_live_mcp(path.into());
            }
            Ok(app)
        }),
    )?;
    Ok(())
}
