//! The full studio renderer generates material lighting tables synchronously
//! during construction. A board preview uses opaque and translucent triangles.
//! Keep the shared vertex ABI, camera and depth convention, and cache each
//! pane's offscreen picture independently of egui repaints.
use super::wgpu::*;
use solidcraft_viewport_gpu::view::{FACE_BIAS, Frame, TRI_SIZE};

const DEPTH: TextureFormat = TextureFormat::Depth24Plus;

pub(crate) struct Renderer {
    format: TextureFormat,
    triangles: RenderPipeline,
    translucent: RenderPipeline,
    copy: RenderPipeline,
    filter: RenderPipeline,
    uniform: Buffer,
    sampler: Sampler,
    mesh: Option<Mesh>,
    target: Option<Target>,
}

struct Mesh {
    key: u64,
    vertices: Option<Buffer>,
    count: u32,
    bindings: BindGroup,
    translucent: Option<Translucent>,
}

struct Translucent {
    vertices: Buffer,
    count: u32,
    bindings: BindGroup,
    order: super::transparency::FaceOrder,
    indices: Buffer,
}

struct Target {
    size: Extent3d,
    color: TextureView,
    depth: TextureView,
    resolve: BindGroup,
    scaled: bool,
    camera: Vec<u8>,
}

/// Build a depth-tested board or model pipeline. Transparent faces blend without writing depth.
fn pipeline(device: &Device, format: TextureFormat, module: &ShaderModule, entry: &str, board: bool, translucent: bool) -> RenderPipeline {
    const ATTRIBUTES: [VertexAttribute; 3] = vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Uint32];
    let buffers = [Some(VertexBufferLayout { array_stride: TRI_SIZE as u64, step_mode: VertexStepMode::Vertex, attributes: &ATTRIBUTES })];
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(if board { "Board faces" } else { "Board resolve" }),
        layout: None,
        vertex: VertexState { module, entry_point: Some("vs"), buffers: if board { &buffers } else { &[] }, compilation_options: Default::default() },
        primitive: Default::default(),
        depth_stencil: board.then_some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(!translucent),
            depth_compare: Some(CompareFunction::Less),
            stencil: Default::default(),
            bias: FACE_BIAS,
        }),
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: if translucent { Some(BlendState::ALPHA_BLENDING) } else { (!board).then_some(BlendState::PREMULTIPLIED_ALPHA_BLENDING) },
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn texture(device: &Device, size: Extent3d, format: TextureFormat, usage: TextureUsages) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("Board preview"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

impl Renderer {
    /// Create pipelines and camera resources for one pane and its output format.
    pub(super) fn new(device: &Device, format: TextureFormat) -> Self {
        let board = device.create_shader_module(include_wgsl!("board.wgsl"));
        let resolve = device.create_shader_module(include_wgsl!("resolve.wgsl"));
        Self {
            format,
            triangles: pipeline(device, format, &board, "fs", true, false),
            translucent: pipeline(device, format, &board, "fs", true, true),
            copy: pipeline(device, format, &resolve, "fs_copy", false, false),
            filter: pipeline(device, format, &resolve, "fs", false, false),
            uniform: device.create_buffer(&BufferDescriptor {
                label: Some("Board camera"),
                size: 80,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            sampler: device.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            }),
            mesh: None,
            target: None,
        }
    }

    /// Upload the frame geometry and palette, returning None if GPU buffers cannot be created.
    fn upload(&self, device: &Device, queue: &Queue, frame: &Frame) -> Option<Mesh> {
        let scene = frame.slot.lock().ok()?.take()?;
        let count = u32::try_from(scene.tris.len() / TRI_SIZE).ok()?;
        if count == 0 && scene.trans.is_empty() {
            return None;
        }
        let vertices = if count > 0 {
            Some(solidcraft_viewport_gpu::buffer_init(device, "Board triangles", &scene.tris, BufferUsages::VERTEX).ok()?)
        } else {
            None
        };
        let colors = scene.palette.entries();
        let size = Extent3d { width: 2048, height: colors.len().div_ceil(2048).max(1) as u32, depth_or_array_layers: 1 };
        let palette = texture(device, size, TextureFormat::R32Uint, TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST);
        let mut bytes = colors.as_flattened().to_vec();
        bytes.resize((size.width * size.height * 4) as usize, 0);
        queue.write_texture(
            palette.as_image_copy(),
            &bytes,
            TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.width * 4), rows_per_image: None },
            size,
        );
        let bind = |pipeline: &RenderPipeline| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("Board geometry"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry { binding: 0, resource: self.uniform.as_entire_binding() },
                    BindGroupEntry { binding: 1, resource: BindingResource::TextureView(&palette.create_view(&Default::default())) },
                ],
            })
        };
        let translucent = if scene.trans.is_empty() {
            None
        } else {
            let count = u32::try_from(scene.trans.len() / TRI_SIZE).ok()?;
            Some(Translucent {
                vertices: solidcraft_viewport_gpu::buffer_init(device, "Translucent board triangles", &scene.trans, BufferUsages::VERTEX).ok()?,
                count,
                bindings: bind(&self.translucent),
                order: super::transparency::FaceOrder::new(&scene.trans),
                indices: device.create_buffer(&BufferDescriptor {
                    label: Some("Translucent face order"),
                    size: u64::from(count) * 4,
                    usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
            })
        };
        Some(Mesh { key: frame.key, vertices, count, bindings: bind(&self.triangles), translucent })
    }

    fn allocate(&self, device: &Device, size: Extent3d, scaled: bool) -> Target {
        let color =
            texture(device, size, self.format, TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING).create_view(&Default::default());
        let depth = texture(device, size, DEPTH, TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
        let pipeline = if scaled { &self.filter } else { &self.copy };
        let resolve = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Board picture"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry { binding: 0, resource: BindingResource::TextureView(&color) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(&self.sampler) },
            ],
        });
        Target { size, color, depth, resolve, scaled, camera: Vec::new() }
    }

    /// Reuse this pane’s mesh and offscreen image until geometry, camera or target size changes.
    pub(super) fn prepare(&mut self, device: &Device, queue: &Queue, encoder: &mut CommandEncoder, frame: &Frame) {
        let changed = self.mesh.as_ref().is_none_or(|m| m.key != frame.key);
        if changed {
            self.mesh = self.upload(device, queue, frame);
        }
        if self.mesh.is_none() {
            self.target = None;
            return;
        };
        let max = device.limits().max_texture_dimension_2d;
        let [w, h] = frame.size_px.map(|n| (n.round() as u32).clamp(1, max));
        // Stay within 256 MiB for the RGBA and depth attachments together.
        let scaled = frame.ssaa > 1.0 && w <= max / 2 && h <= max / 2 && u64::from(w) * u64::from(h) <= 8 * 1024 * 1024;
        let factor = if scaled { 2 } else { 1 };
        let size = Extent3d { width: w * factor, height: h * factor, depth_or_array_layers: 1 };
        if self.target.as_ref().is_none_or(|t| t.size != size || t.scaled != scaled) {
            self.target = Some(self.allocate(device, size, scaled));
        }
        let Some(target) = &mut self.target else { return };
        let camera: Vec<u8> = frame
            .view_proj
            .iter()
            .flatten()
            .chain(&frame.back)
            .copied()
            .chain([u8::from(self.format.is_srgb()) as f32])
            .flat_map(f32::to_le_bytes)
            .collect();
        if !changed && target.camera == camera {
            return;
        }
        let Some(mesh) = &mut self.mesh else { return };
        if let Some(batch) = &mut mesh.translucent
            && let Some(bytes) = batch.order.update(frame.back)
        {
            queue.write_buffer(&batch.indices, 0, bytes);
        }
        queue.write_buffer(&self.uniform, 0, &camera);
        target.camera = camera;
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Board surfaces"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &target.color,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(Color::TRANSPARENT), store: StoreOp::Store },
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &target.depth,
                depth_ops: Some(Operations { load: LoadOp::Clear(1.0), store: StoreOp::Discard }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        if let Some(vertices) = &mesh.vertices {
            pass.set_pipeline(&self.triangles);
            pass.set_bind_group(0, &mesh.bindings, &[]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.draw(0..mesh.count, 0..1);
        }
        if let Some(batch) = &mesh.translucent {
            pass.set_pipeline(&self.translucent);
            pass.set_bind_group(0, &batch.bindings, &[]);
            pass.set_vertex_buffer(0, batch.vertices.slice(..));
            pass.set_index_buffer(batch.indices.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(0..batch.count, 0, 0..1);
        }
    }

    pub(super) fn paint(&self, _frame: &Frame, pass: &mut RenderPass<'_>, [x, y, w, h]: [f32; 4]) {
        let Some(target) = &self.target else { return };
        pass.set_viewport(x, y, w, h, 0., 1.);
        pass.set_pipeline(if target.scaled { &self.filter } else { &self.copy });
        pass.set_bind_group(0, &target.resolve, &[]);
        pass.draw(0..3, 0..1);
    }
}
