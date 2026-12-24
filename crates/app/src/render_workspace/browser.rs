//! Only the UI owns the GPU. The board worker builds both frames and transfers
//! vertex buffers and their matching palettes through the usual revision checks.
use super::{Bodies, Built, Mesh, Progress, RenderState, Request, SceneInput, Thickness, build_progressive, gpu, mpsc, pack_scene};
use crate::render_workspace::scene::Colors;
use js_sys::{Array, Float64Array, Function, Promise, Uint8Array};
use pcbcraft_engine::Project;
use pcbcraft_engine::{board::fill, persistence};
use solidcore_record::Vec3;
use solidcraft_viewport::vec::Bounds;
use solidcraft_viewport_gpu::view::{GpuScene, Palette};
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
};

use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

thread_local! {
    // A Weak prevents address reuse but does not keep a closed editor's project alive.
    static SENT: RefCell<Weak<Project>> = RefCell::default();
    // This second slot lives in the worker instance only.
    static LAST: RefCell<Option<Snapshot>> = const {RefCell::new(None)};
}

struct Snapshot {
    input: SceneInput,
    generation: Option<u64>,
    cache: Option<gpu::PreviewCache>,
}

#[wasm_bindgen(module = "/src/render_workspace/browser.mjs")]
extern "C" {
    #[wasm_bindgen(js_name = hasSnapshot)]
    fn has_snapshot() -> bool;
    #[wasm_bindgen(js_name = warmBoard)]
    fn warm_board(callback: &Function);
    #[wasm_bindgen(catch, js_name = buildBoard)]
    fn start(module: JsValue, project: Uint8Array, options: &str, partial: &Function) -> Result<Promise, JsValue>;
}

fn error(e: JsValue) -> String {
    format!("Board preview failed: {}", js_sys::JsString::from(e))
}

/// Send the current snapshot or reuse the worker copy. Forward partial frames and report
/// serialization, worker and frame decoding failures to the pane.
pub(super) async fn build(
    input: SceneInput,
    request: Request,
    render: Option<RenderState>,
    frames: mpsc::SyncSender<(Mesh, Option<gpu::Pipeline>)>,
    progress: &Progress,
    first: bool,
) -> Built {
    let options = serde_json::to_string(&(request, input.colors.as_ref())).map_err(|e| e.to_string())?;
    let source = Arc::downgrade(&input.project);
    let reuse = has_snapshot() && SENT.with_borrow(|old| old.ptr_eq(&source));
    let bytes = if reuse { Vec::new() } else { persistence::encode_packed(input.project)? };
    let background = progress.clone();
    let pipeline = std::rc::Rc::new(std::cell::OnceCell::new());
    let partial_pipeline = pipeline.clone();
    let renderer = render.clone();
    let partial = Closure::<dyn FnMut(JsValue)>::new(move |value| {
        if first && let Ok(mesh) = unpack(value) {
            let p = partial_pipeline.get_or_init(|| renderer.as_ref().map(gpu::pipeline));
            let _ = frames.try_send((mesh, p.clone()));
        }
        background.report("Loading 3D components…");
    });
    let promise = start(wasm_bindgen::module(), Uint8Array::from(bytes.as_slice()), &options, partial.as_ref().unchecked_ref()).map_err(error)?;
    drop(bytes);
    // Start compiling the pane's pipelines while the worker is building the board.
    if let Some(rs) = render.clone() {
        let warm = pipeline.clone();
        warm_board(
            &Closure::once_into_js(move || {
                warm.get_or_init(|| Some(gpu::pipeline(&rs)));
            })
            .unchecked_into(),
        );
    }
    let result = JsFuture::from(promise).await.map_err(error)?;
    SENT.set(source);
    let mesh = unpack(result)?;
    Ok((mesh, pipeline.get_or_init(|| render.as_ref().map(gpu::pipeline)).clone()))
}

/// Decode metadata, opaque vertices, palette and translucent vertices. Reject invalid array types or metadata.
fn unpack(result: JsValue) -> Result<Mesh, String> {
    let result = result.dyn_into::<Array>().map_err(error)?;
    let info = result.get(0).dyn_into::<Float64Array>().map_err(error)?.to_vec();
    let [x, y, z, u, v, w, nm, skipped, net_applied] = info[..] else { return Err("Missing board preview bounds.".into()) };
    let bounds = Bounds { min: Vec3 { x, y, z }, max: Vec3 { x: u, y: v, z: w } };
    let thickness = if nm == 0. { Thickness::NominalFallback } else { Thickness::SpecifiedFinishedNm(nm as i64) };
    let colors = result.get(2).dyn_into::<Uint8Array>().map_err(error)?.to_vec();
    let mut scene = GpuScene::with_palette(Palette::with_stable(colors.as_chunks::<4>().0.to_vec()));
    scene.tris = result.get(1).dyn_into::<Uint8Array>().map_err(error)?.to_vec();
    scene.trans = result.get(3).dyn_into::<Uint8Array>().map_err(error)?.to_vec();
    Ok(Mesh { bounds, thickness, scene, skipped: skipped != 0., net_applied: net_applied != 0. })
}

/// Transfer bounds, thickness, skipped-model status and net emphasis in the first array, followed by
/// opaque vertex bytes, palette bytes and translucent vertex bytes.
fn pack(mesh: &Mesh) -> Array {
    let Bounds { min, max } = mesh.bounds;
    let nm = match mesh.thickness {
        Thickness::NominalFallback => 0,
        Thickness::SpecifiedFinishedNm(nm) => nm,
    };
    let info = Float64Array::from(
        [min.x, min.y, min.z, max.x, max.y, max.z, nm as f64, u8::from(mesh.skipped) as f64, u8::from(mesh.net_applied) as f64].as_slice(),
    );
    let triangles = Uint8Array::from(mesh.scene.tris.as_slice());
    let colors = Uint8Array::from(mesh.scene.palette.entries().as_flattened());
    Array::of4(&info, &triangles, &colors, &Uint8Array::from(mesh.scene.trans.as_slice()))
}

/// Build four-array frames from a new or cached worker snapshot. Return decoding, fill,
/// geometry or callback failures to JavaScript and retain the snapshot after success.
/// `imports` is how many STEP models may be in flight through `load`: two when it is absent,
/// and at most eight.
#[wasm_bindgen]
pub async fn pcbcraft_board_preview(
    bytes: Vec<u8>,
    options: String,
    publish: Function,
    load: Function,
    imports: Option<u32>,
) -> Result<Array, JsValue> {
    let (request, colors): (Request, Colors) = serde_json::from_str(&options).map_err(|e| e.to_string())?;
    let mut snapshot = if bytes.is_empty() {
        LAST.take().ok_or("Missing board worker snapshot.")?
    } else {
        let project = persistence::decode_packed(&bytes)?.project;
        Snapshot { input: SceneInput { project, fill: None, colors: Arc::default() }, generation: None, cache: None }
    };
    drop(bytes);
    let Snapshot { input, generation, cache } = &mut snapshot;
    input.colors = Arc::new(colors);
    if request.fill_generation.is_none() {
        input.fill = None;
        *generation = None;
    } else if *generation != request.fill_generation || !cache.as_ref().is_some_and(|cache| cache.matches(&input.project, request)) {
        let board = input.project.board_view(request.target).ok_or("Missing preview board.")?;
        input.fill = Some(fill::compute(board)?);
        *generation = request.fill_generation;
    }
    let mesh = build_progressive(input, request, cache, None)?;
    let result = populate(input, request, mesh, cache.as_ref(), publish, load, imports).await?;
    LAST.set(Some(snapshot));
    Ok(result)
}

/// Publish the bare board, then return it with its components. A board without visible
/// components or placed models is returned as it is, without a partial frame. At most `imports`
/// models are read at once.
async fn populate(
    input: &SceneInput,
    request: Request,
    mesh: Mesh,
    cache: Option<&gpu::PreviewCache>,
    publish: Function,
    read: Function,
    imports: Option<u32>,
) -> Result<Array, JsValue> {
    if !request.visibility.components || input.project.board_target() != Some(request.target) {
        return Ok(pack(&mesh));
    }
    let models = input.project.placed_models();
    if models.is_empty() {
        return Ok(pack(&mesh));
    }
    publish.call1(&JsValue::UNDEFINED, &pack(&mesh))?;

    let stock = &cache.ok_or("Missing board stock")?.stock;
    let bodies = Bodies::embedded(models, stock, mesh.thickness.nm(), &read, imports).await?;
    Ok(pack(&pack_scene(mesh.bounds, mesh.thickness, mesh.scene, Some(&bodies), mesh.net_applied)))
}
