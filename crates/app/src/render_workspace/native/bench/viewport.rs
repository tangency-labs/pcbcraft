//! Offscreen equivalent of the preview's prepare and paint callbacks. Wait for each
//! submission so the reported rate cannot include frames still queued on the device.
use super::{BodySummary, Tessellation, Workload};
use crate::native_viewport;
use eframe::wgpu;
use serde_json::{Value, json};
use solidcraft_viewport::{Camera, StandardView};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FRAMES: u32 = 60;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

impl Workload {
    pub(crate) fn viewport(&mut self, models: usize) -> Result<Value, String> {
        let (warm, _) = self.first_frame(Tessellation::Cached)?;
        let bodies = warm.bodies().ok_or("missing component bodies")?;
        let cached = self.cached_tessellations();
        if bodies.skipped != 0 || bodies.above == 0 || bodies.below == 0 || cached != models {
            return Err(format!("incomplete populated scene: {bodies:?}, cached {cached} of {models} tessellations"));
        }
        drop(warm);
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(
            instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() }),
        )
        .map_err(|e| e.to_string())?;
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).map_err(|e| e.to_string())?;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("3D performance target"),
            size: wgpu::Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(WIDTH as f32, HEIGHT as f32));
        // Like opening a new pane in a running editor: the device exists, but neither
        // the pane's renderer nor its board mesh has been built.
        let start = Instant::now();
        let (frame, _cache) = self.first_frame(Tessellation::Cached)?;
        let mut renderer = native_viewport::renderer(&device, FORMAT);
        let bounds = frame.mesh.bounds;
        let slot = Arc::new(Mutex::new(Some(frame.mesh.scene)));
        let mut camera = Camera::default();
        camera.set_view(StandardView::Iso);
        if !camera.fit_aspect(&bounds, f64::from(rect.width() / rect.height())) {
            return Err("cannot fit populated board".into());
        }
        let mut draw = |camera: &Camera| -> Result<(), String> {
            let frame = native_viewport::frame(rect, 1.0, camera, &bounds, 1, &slot);
            let mut encoder = device.create_command_encoder(&Default::default());
            renderer.prepare(&device, &queue, &mut encoder, &frame);
            {
                let mut pass = encoder
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                renderer.paint(&frame, &mut pass, [0.0, 0.0, rect.width(), rect.height()]);
            }
            let submission = queue.submit([encoder.finish()]);
            device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).map_err(|e| e.to_string())?;
            Ok(())
        };
        draw(&camera)?;
        let first_ms = start.elapsed().as_secs_f64() * 1000.0;
        let orbit = Instant::now();
        for _ in 0..FRAMES {
            camera.orbit_unlimited(8.0, 0.0);
            draw(&camera)?;
        }
        let seconds = orbit.elapsed().as_secs_f64();
        if frame.mesh.bodies.as_deref().map(BodySummary::of) != Some(bodies) {
            return Err("cached viewport component counts differ from warm-up".into());
        }
        Ok(json!({
            "adapter": info.name, "backend": format!("{:?}", info.backend), "device_type": format!("{:?}", info.device_type),
            "driver": info.driver, "driver_info": info.driver_info,
            "size_px": [WIDTH, HEIGHT], "first_frame_ms": first_ms, "orbit_frames": FRAMES,
            "orbit_seconds": seconds, "orbit_fps": f64::from(FRAMES) / seconds, "body_triangles": bodies.triangles,
        }))
    }
}
