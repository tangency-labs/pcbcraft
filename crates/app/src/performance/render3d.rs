//! CPU service cost of the desktop 3D board view on a populated board: the display substrate,
//! the first complete scene from cold and cached STEP tessellation, a warm rebuild, component
//! reuse, the ray tracer's scene, a headless snapshot, drill measurement and a mid-plane
//! section. A separate viewport probe measures upload, drawing and orbit offscreen.

use super::*;
use crate::{
    board_snapshot::{self, BACKGROUND, StandardView, section},
    render_workspace::scene_bench::{Tessellation, Workload},
};
use pcbcraft_engine::{
    ADD_DRAWING, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, SET_BOARD_SETUP,
    board::{setup::LayerPurpose, track::ADD_TRACKS},
    library::{
        parts::{BOUND_PART_FORMAT, Reference},
        sources::{self, NativeSource},
    },
    persistence::encode_packed,
};
use pcbcraft_geometry::Body;
use serde_json::Value;
use std::{borrow::Cow, sync::Arc};

/// The populated board the done-test names: 1,500 parts on an eight-layer 300 × 250 mm board.
const RECIPE: &str = "populated-3d-v1";
/// The same construction with 16 parts, small enough for ordinary test runs.
const SMALL_RECIPE: &str = "populated-3d-small-v1";
const PARTS: usize = 1_500;
const SMALL_PARTS: usize = 16;
/// Twelve parts, each with its own generated STEP model: more distinct imports than the
/// browser viewer's largest import limit, for measuring that limit.
const DISTINCT_RECIPE: &str = "distinct-3d-v1";
const DISTINCT_PARTS: usize = 12;
/// Pins per row and column of a generated model. Each pin is its own solid, so one import is
/// long enough to time.
const DISTINCT_PINS: [i64; 2] = [16, 8];
const SCHEMA: &str = "pcbcraft-performance-3d/1";
const MAX_ITERATIONS: usize = 200;
const SEED: u64 = 237_240;
const WIDTH_NM: i64 = 300_000_000;
const HEIGHT_NM: i64 = 250_000_000;
const COPPER_LAYERS: usize = 8;
const THICKNESS_NM: i64 = 1_600_000;
/// Footprints per board row, and the schematic grid that places their parts.
const COLUMNS: usize = 50;
const PITCH_NM: [i64; 2] = [5_600_000, 7_500_000];
const ORIGIN_NM: i64 = 12_000_000;
const SHEET_PITCH_NM: i64 = 12_700_000;
/// Plated 3 mm holes near each corner, so drills reach the substrate, measurement and section.
const MOUNTING_HOLES: [[i64; 2]; 4] = [[5_000_000, 5_000_000], [295_000_000, 5_000_000], [295_000_000, 245_000_000], [5_000_000, 245_000_000]];
/// A closed outline-layer contour inside the board edge: a slot through the substrate.
const CUTOUT: [[i64; 2]; 4] = [[140_000_000, 238_000_000], [160_000_000, 238_000_000], [160_000_000, 246_000_000], [140_000_000, 246_000_000]];
/// One 255-track zigzag on each inner copper layer.
const TRACK_VERTICES: i64 = 256;
const LIBRARY: &str = "parts-demo";
const BOX: &[u8] = include_bytes!("../../../geometry/tests/fixtures/step/box.step");
const CYLINDER: &[u8] = include_bytes!("../../../geometry/tests/fixtures/step/cylinder.step");
const LIBRARY_DOCUMENTS: [(&str, &str); 4] = [
    ("library.json", include_str!("../../../../examples/native-parts/library.json")),
    ("symbols/resistor.json", include_str!("../../../../examples/native-parts/symbols/resistor.json")),
    ("footprints/resistor-0603.json", include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")),
    ("categories/resistor.json", include_str!("../../../../examples/native-parts/categories/resistor.json")),
];
const PART: &str = include_str!("../../../../examples/native-parts/parts/resistor.json");

/// A package of the example resistor bound to one STEP model. Offsets center each solid on
/// its footprint origin and rest it on the board face.
#[derive(Clone)]
struct Model {
    package: Cow<'static, str>,
    id: Cow<'static, str>,
    name: Cow<'static, str>,
    step: Cow<'static, [u8]>,
    offset_nm: [i64; 3],
}

const MODELS: [Model; 2] = [
    Model {
        package: Cow::Borrowed("0603"),
        id: Cow::Borrowed("box"),
        name: Cow::Borrowed("Box"),
        step: Cow::Borrowed(BOX),
        offset_nm: [-10_000_000, -12_500_000, 0],
    },
    Model {
        package: Cow::Borrowed("0603-tall"),
        id: Cow::Borrowed("cylinder"),
        name: Cow::Borrowed("Cylinder"),
        step: Cow::Borrowed(CYLINDER),
        offset_nm: [-10_000_000, 3_000_000, -1_000_000],
    },
];

/// Write one STEP pin field per part through the geometry kernel. Pin height grows with the
/// model's index, so every file has its own content hash and none shares a cached mesh.
fn distinct_models() -> Result<Vec<Model>> {
    let [columns, rows] = DISTINCT_PINS;
    (0..DISTINCT_PARTS as i64)
        .map(|index| {
            let mut pins = Vec::new();
            for column in 0..columns {
                for row in 0..rows {
                    let origin = [(2 * column - columns) * 500_000, (2 * row - rows) * 500_000, 0];
                    let size = [600_000, 600_000, 6_000_000 + index * 500_000];
                    pins.push(Body::cuboid(format!("pin-{column}-{row}"), origin, size).map_err(|e| e.to_string())?);
                }
            }
            let id = format!("pins-{index}");
            let step = pcbcraft_geometry::write_step(&id, &pins).map_err(|e| e.to_string())?;
            // The pin field ends 0.2 mm short of its origin on both axes; the offset centers it.
            let offset_nm = [200_000, 200_000, 0];
            Ok(Model { package: id.clone().into(), id: id.into(), name: format!("Pins {index}").into(), step: step.into(), offset_nm })
        })
        .collect()
}

/// The number of parts a populated 3D recipe places, or `None` for any other recipe.
pub(super) fn parts(recipe: &str) -> Option<usize> {
    match recipe {
        RECIPE => Some(PARTS),
        SMALL_RECIPE => Some(SMALL_PARTS),
        DISTINCT_RECIPE => Some(DISTINCT_PARTS),
        _ => None,
    }
}

/// Build a populated board only through shared commands and the production encoder: eight
/// copper layers, a declared finished thickness, an outline with a slot and four plated holes,
/// inner-layer tracks, and parts using two STEP-bound packages, placed in pairs
/// on alternate sides. The models are embedded and the library removed, so the saved project
/// draws without any installed library. `distinct-3d-v1` builds the same board with twelve
/// parts, each bound to its own generated model.
pub(super) fn generate_populated(recipe: &str, generator_revision: &str) -> Result<Artifact> {
    let count = parts(recipe).ok_or_else(|| format!("{recipe} is not a populated 3D recipe"))?;
    let models = if recipe == DISTINCT_RECIPE { distinct_models()? } else { MODELS.to_vec() };
    build_populated(recipe, count, models, generator_revision)
}

/// Assemble a populated fixture using `fixture_models`, embed them, and remove the temporary library.
fn build_populated(recipe: &str, count: usize, fixture_models: Vec<Model>, generator_revision: &str) -> Result<Artifact> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true,"name":recipe})).map_err(|e| e.to_string())?;
    fixture::apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": COPPER_LAYERS}))?;
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(THICKNESS_NM);
    setup["stackup"]["declared_minimum_thickness_nm"] = json!(THICKNESS_NM - 100_000);
    fixture::apply(&mut session, SET_BOARD_SETUP, json!({"setup": setup}))?;
    let board = session.project().and_then(|project| project.board_target()).ok_or("missing board")?;
    draw_board(&mut session, board)?;
    let definition_digest = install_library(&mut session, &fixture_models)?;
    // The distinct models are wider than one footprint column: give each part three.
    let stride = if recipe == DISTINCT_RECIPE { 3 } else { 1 };
    for index in 0..count {
        let (column, row) = (index * stride % COLUMNS, index * stride / COLUMNS);
        // Keep the curved solids in the first 16 placements. Repeating hundreds of
        // tessellated cylinders can exhaust the viewer's million-triangle budget.
        let package = if index < SMALL_PARTS { &fixture_models[index % fixture_models.len()].package } else { &fixture_models[0].package };
        fixture::apply(
            &mut session,
            "schematic.place_part",
            json!({"library":LIBRARY,"definition":"resistor","definition_revision":1,"definition_digest":definition_digest,"package":package,
            "x_nm":column as i64 * SHEET_PITCH_NM,"y_nm":row as i64 * SHEET_PITCH_NM}),
        )?;
        let component = session.project().and_then(|project| project.components().last().map(|part| part.id())).ok_or("missing placed part")?;
        let side = if (column / 2 + row).is_multiple_of(2) { "front" } else { "back" };
        fixture::apply(
            &mut session,
            PLACE_ASSIGNED_FOOTPRINT,
            json!({"component":component,"x_nm":ORIGIN_NM + column as i64 * PITCH_NM[0],"y_nm":ORIGIN_NM + row as i64 * PITCH_NM[1],
            "rotation":(index % 4) * 90,"side":side}),
        )?;
    }
    fixture::apply(&mut session, "project.set_model_storage", json!({"default":"embed"}))?;
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).map_err(|e| format!("{}: {e}", sources::REMOVE))?;
    let project = session.snapshot().ok_or("missing fixture")?;
    let models = project.placed_models();
    let placements: usize = models.iter().map(|model| model.placements.len()).sum();
    if placements != count || models.len() != fixture_models.len() || !models.iter().all(|model| model.is_embedded()) {
        return Err(format!("expected {count} placements of {} embedded models, found {placements} of {}", fixture_models.len(), models.len()));
    }
    let bytes = encode_packed(project)?;
    Ok(Artifact {
        schema: "pcbcraft-performance-fixture/1".into(),
        recipe: recipe.into(),
        generator_revision: generator_revision.into(),
        seed: SEED,
        board,
        project_sha256: digest(&bytes),
        project: bytes,
        trace_id: replay::STANDARD_TRACE_ID.into(),
        trace: replay::Step::standard(),
    })
}

/// Draw the outline and slot, add the mounting holes, and route one zigzag per inner layer.
fn draw_board(session: &mut Session, board: BoardTarget) -> Result<()> {
    let (outline, inner) = {
        let view = session.project().and_then(|project| project.board_view(board)).ok_or("missing board")?;
        let outline = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id);
        let inner: Vec<Uuid> = view
            .setup()
            .ok_or("missing setup")?
            .layers()
            .iter()
            .filter(|layer| layer.purpose == LayerPurpose::Copper && layer.side.is_none())
            .map(|layer| layer.id)
            .collect();
        (outline.ok_or("fixture requires an outline layer")?, inner)
    };
    if inner.len() != COPPER_LAYERS - 2 {
        return Err(format!("fixture requires {} inner copper layers, found {}", COPPER_LAYERS - 2, inner.len()));
    }
    for contour in [[[0, 0], [WIDTH_NM, 0], [WIDTH_NM, HEIGHT_NM], [0, HEIGHT_NM]], CUTOUT] {
        let points = contour.map(|[x_nm, y_nm]| json!({"x_nm": x_nm, "y_nm": y_nm}));
        fixture::apply(session, ADD_DRAWING, json!({"layer":outline,"points":points,"closed":true,"stroke_nm":250_000}))?;
    }
    for [x_nm, y_nm] in MOUNTING_HOLES {
        fixture::apply(session, "pcb.add_via", json!({"at":{"x_nm":x_nm,"y_nm":y_nm},"via_diameter_nm":4_000_000,"via_drill_nm":3_000_000}))?;
    }
    for (index, layer) in (0_i64..).zip(&inner) {
        let points: Vec<_> = (0..TRACK_VERTICES)
            .map(|v| Point { x_nm: 20_000_000 + (v / 2) * 1_270_000, y_nm: 20_000_000 + index * 36_000_000 + (v % 2) * 20_320_000 })
            .collect();
        fixture::apply(session, ADD_TRACKS, json!({"board":board.board,"layer":layer,"width_nm":150_000,"points":points}))?;
    }
    Ok(())
}

/// Install the example library with the resistor bound to `models`, and return the digest
/// that pins the bound part. A model's package that the example part lacks is added as a
/// copy of its 0603 package.
fn install_library(session: &mut Session, models: &[Model]) -> Result<String> {
    let mut documents: sources::Documents = LIBRARY_DOCUMENTS.iter().map(|&(path, text)| (path.to_owned(), text.to_owned())).collect();
    let mut part: Value = serde_json::from_str(PART).map_err(|e| e.to_string())?;
    part["format"] = json!(BOUND_PART_FORMAT);
    for model in models {
        let package = model.package.as_ref();
        if part["packages"].get(package).is_none() {
            let mut copy = part["packages"]["0603"].clone();
            copy["name"] = json!(package);
            part["packages"][package] = copy;
        }
        let [x_nm, y_nm, z_nm] = model.offset_nm;
        part["packages"][package]["model"] = json!({"kind":"library","definition":{"library":LIBRARY,"id":model.id,"revision":1},
            "alignment":{"offset":{"x_nm":x_nm,"y_nm":y_nm,"z_nm":z_nm}}});
        documents.insert(
            format!("models/{}.json", model.id),
            json!({"format":"pcbcraft-model/1","library":LIBRARY,"id":model.id,"revision":1,"name":model.name,"license":"CC0-1.0",
            "source":{"kind":"original","reference":"pcbcraft","locator":"tests"},"redistribution":"allowed",
            "geometry":{"kind":"step","sha256":digest(&model.step),"size_bytes":model.step.len()}})
            .to_string(),
        );
    }
    documents.insert("parts/resistor.json".into(), part.to_string());
    let models = models.to_vec();
    let source = NativeSource::load(&documents)?.with_model_reader(move |record| {
        models.iter().find(|model| model.id == record.id).map(|model| model.step.to_vec()).ok_or_else(|| format!("no fixture STEP for {}", record.id))
    });
    session.install_library_source("native-parts", Arc::new(source)).map_err(|e| e.to_string())?;
    let reference = Reference { library: LIBRARY.into(), id: "resistor".into(), revision: 1 };
    Ok(sources::part_digest(session.libraries().resolve_part(&reference)?))
}

/// Generate the full board and measure the native viewport on the named machine.
pub fn probe(machine: &str) -> Result<Value> {
    if machine.trim().is_empty() {
        return Err("name the reference machine".into());
    }
    let artifact = load_artifact(&super::generate(RECIPE, "render3d-probe")?)?;
    let project = decode_packed(&artifact.project)?.project;
    let mut report = Workload::new(project, artifact.board)?.viewport(MODELS.len())?;
    report["machine"] = json!(machine);
    report["debug_assertions"] = json!(cfg!(debug_assertions));
    report["board"] = json!({"recipe": RECIPE, "parts": PARTS, "layers": COPPER_LAYERS, "size_nm": [WIDTH_NM, HEIGHT_NM]});
    report["reference_check"] = reference_check(&report);
    Ok(report)
}

// Allow 25% more time than the software Vulkan sample, rounded outwards.
// Do not grade hardware GPUs, debug runs or other machines against this sample.
fn reference_check(report: &Value) -> Value {
    const MAX_FIRST_MS: f64 = 58_000.0;
    const MIN_ORBIT_FPS: f64 = 0.45;
    if report["machine"] != "windows-wsl WSL2 Intel Core i9-11900F"
        || report["debug_assertions"] != false
        || report["backend"] != "Vulkan"
        || report["device_type"] != "Cpu"
        || report["adapter"] != "llvmpipe (LLVM 20.1.2, 256 bits)"
        || report["driver_info"] != "Mesa 25.2.8-0ubuntu0.24.04.5 (LLVM 20.1.2)"
    {
        return Value::Null;
    }
    let pass = report["first_frame_ms"].as_f64().is_some_and(|ms| ms <= MAX_FIRST_MS)
        && report["orbit_fps"].as_f64().is_some_and(|fps| fps >= MIN_ORBIT_FPS);
    json!({"max_first_frame_ms": MAX_FIRST_MS, "min_orbit_fps": MIN_ORBIT_FPS, "pass": pass})
}

/// Time the desktop 3D view's CPU work on a saved, populated board. Every iteration builds the
/// first frame twice on new preview caches: once with an empty tessellation directory and once
/// with the directory a warm-up build filled, as a reopened project finds it. Scene hashes,
/// component counts, the ray tracer's bodies, snapshot pixels and the substrate section are
/// checked outside the timers. Only models embedded in the project are drawn.
pub fn run(artifact_json: &str, environment: Environment, iterations: usize) -> Result<Value> {
    environment.validate()?;
    if !(1..=MAX_ITERATIONS).contains(&iterations) {
        return Err(format!("render3d iterations must be between 1 and {MAX_ITERATIONS}"));
    }
    let artifact = load_artifact(artifact_json)?;
    let project = decode_packed(&artifact.project)?.project;
    let target = artifact.board;
    let board = project.board_view(target).ok_or("fixture board target does not exist")?;
    let models = project.placed_models();
    let embedded: Vec<_> = models.iter().filter(|model| model.is_embedded()).collect();
    let placements: usize = embedded.iter().map(|model| model.placements.len()).sum();
    if placements == 0 {
        return Err("render3d requires placed component models with embedded geometry".into());
    }
    let bottom = embedded.iter().flat_map(|model| &model.placements).filter(|placement| placement.bottom).count();
    let copper_layers = board.setup().map_or(0, |setup| setup.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).count());
    let mut geometry = json!({
        "footprints": board.footprints().count(),
        "copper_layers": copper_layers,
        "tracks": board.tracks().len(),
        "vias": board.vias().len(),
        "models": models.len(),
        "embedded_models": embedded.len(),
        "placements": placements,
        "bottom_placements": bottom,
    });

    let mut workload = Workload::new(Arc::clone(&project), target)?;
    // Fill the tessellation directory once, as an earlier session would have.
    let (reference, _) = workload.first_frame(Tessellation::Cached)?;
    let expected_keys: BTreeSet<_> = embedded.iter().map(|model| (model.record.geometry.sha256.as_str(), model.record.source_frame)).collect();
    let cached = workload.cached_tessellations();
    if cached != expected_keys.len() {
        return Err(format!("cached {cached} of {} STEP tessellations", expected_keys.len()));
    }
    let scene_sha256 = reference.scene_sha256();
    let expected = reference.bodies().ok_or("the scene built no component bodies")?;
    if expected.triangles == 0 || (placements > bottom && expected.above == 0) || (bottom > 0 && expected.below == 0) {
        return Err("component bodies are missing from a populated side of the board".into());
    }
    let thickness_nm = workload.substrate()?.thickness_nm();
    let plane = section::Plane::new(section::Axis::Z, -thickness_nm / 2, 0.0, section::Keep::Positive).map_err(|e| e.to_string())?;

    let mut samples = BTreeMap::new();
    let mut observed = None;
    for _ in 0..iterations {
        let stock = timed(&mut samples, "render3d.substrate", || workload.substrate())?;
        let (cold, _) = timed(&mut samples, "render3d.first_frame.cold_tessellation", || workload.first_frame(Tessellation::Cold))?;
        let (frame, mut cache) = timed(&mut samples, "render3d.first_frame.cached_tessellation", || workload.first_frame(Tessellation::Cached))?;
        let rebuilt = timed(&mut samples, "render3d.scene.cached", || workload.rebuild(&mut cache))?;
        let reused = timed(&mut samples, "render3d.bodies.reuse", || workload.reuse_bodies(&stock, &frame));
        let trace = timed(&mut samples, "render3d.trace_scene", || workload.trace_scene(&frame))?;
        let snapshot =
            timed(&mut samples, "render3d.snapshot.iso", || board_snapshot::render_board(board, StandardView::Iso, board_snapshot::DEFAULT_SIZE))?;
        let drills = timed(&mut samples, "render3d.measure.drills", || board_snapshot::drill_centres(board));
        let (section_thickness, cuts, section_skipped) =
            timed(&mut samples, "render3d.section.z_mid", || board_snapshot::section_board(&project, target, plane))?;

        for (name, scene) in [("cold", &cold), ("cached", &frame), ("rebuilt", &rebuilt)] {
            if scene.scene_sha256() != scene_sha256 {
                return Err(format!("the {name} 3D scene differed from the warm-up build"));
            }
        }
        let bodies = frame.bodies().ok_or("the scene built no component bodies")?;
        if [cold.bodies(), Some(bodies), rebuilt.bodies(), Some(reused.summary())].iter().any(|summary| *summary != Some(expected)) {
            return Err("component bodies differed between builds".into());
        }
        if !trace.has_components() {
            return Err("the ray-traced scene has no component bodies".into());
        }
        if !snapshot.image.rgba().as_chunks::<4>().0.iter().any(|pixel| pixel != &BACKGROUND) {
            return Err("the isometric snapshot drew no board pixels".into());
        }
        if section_thickness.nm() != stock.thickness_nm() || cuts.first().is_none_or(|substrate| substrate.segments_nm.is_empty()) {
            return Err("the mid-plane section missed the substrate".into());
        }
        if observed.is_none() {
            observed = Some(json!({
                "scene_upload_bytes": frame.upload_bytes(),
                "body_triangles": bodies.triangles,
                "body_triangles_above_board": bodies.above,
                "body_triangles_below_board": bodies.below,
                "skipped_placements": bodies.skipped,
                "complete": bodies.skipped == 0,
                "trace_triangles": trace.triangles(),
                "substrate_triangles": stock.triangles(),
                "thickness_nm": stock.thickness_nm(),
                "drills": drills.len(),
                "section_segments": cuts.iter().map(|cut| cut.segments_nm.len()).sum::<usize>(),
                "section_bodies": cuts.len().saturating_sub(1),
                "section_bodies_cut": cuts.iter().skip(1).filter(|cut| !cut.segments_nm.is_empty()).count(),
                "section_skipped_placements": section_skipped,
                "cached_tessellations": cached,
            }));
        }
    }
    geometry["observed"] = observed.unwrap_or_default();

    Ok(json!({
        "schema": SCHEMA,
        "environment": environment,
        "target": "native-3d-cpu",
        "debug_assertions": cfg!(debug_assertions),
        "artifact_sha256": digest(artifact_json.as_bytes()),
        "project_sha256": artifact.project_sha256,
        "recipe": artifact.recipe,
        "iterations": iterations,
        "snapshot_size": board_snapshot::DEFAULT_SIZE,
        "geometry": geometry,
        "metrics": samples.into_iter().map(|(id, values)| Metric::new(&id, values)).collect::<Vec<_>>(),
        "correctness": "identical packed scenes from cold, cached and rebuilt preview caches; equal component triangle counts above and below the board across builds and body reuse; components present in the ray-traced scene; non-background snapshot pixels; a substrate cut at mid-thickness",
        "unmeasured": [
            "GPU upload and compositor presentation",
            "orbit frame rate on a GPU",
            "intermediate progressive frames",
            "ray-trace convergence",
            "process memory (whole-process collection is separate)",
        ],
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn environment() -> Environment {
        Environment {
            revision: "test".into(),
            hardware: "test runner".into(),
            os: "test host".into(),
            runtime: "correctness only".into(),
            compiler: "test compiler".into(),
            profile: "test".into(),
            power: "unknown".into(),
            notes: String::new(),
        }
    }

    #[test]
    fn reference_limits_apply_only_to_the_measured_configuration() {
        let mut report = json!({
            "machine": "windows-wsl WSL2 Intel Core i9-11900F", "debug_assertions": false,
            "adapter": "llvmpipe (LLVM 20.1.2, 256 bits)", "backend": "Vulkan", "device_type": "Cpu",
            "driver_info": "Mesa 25.2.8-0ubuntu0.24.04.5 (LLVM 20.1.2)",
            "first_frame_ms": 46_339.431736, "orbit_fps": 0.567336352923651,
        });
        assert_eq!(reference_check(&report)["pass"], true);
        report["first_frame_ms"] = json!(58_001);
        assert_eq!(reference_check(&report)["pass"], false);
        report["first_frame_ms"] = json!(58_000);
        report["orbit_fps"] = json!(0.45);
        assert_eq!(reference_check(&report)["pass"], true);
        report["orbit_fps"] = json!(0.44);
        assert_eq!(reference_check(&report)["pass"], false);
        for key in ["machine", "debug_assertions", "adapter", "backend", "device_type", "driver_info"] {
            let mut other = report.clone();
            other[key] = Value::Null;
            assert!(reference_check(&other).is_null());
        }
    }

    fn small() -> String {
        crate::performance::generate(SMALL_RECIPE, "test").unwrap()
    }

    /// The saved board has the declared stack, outline, slot, holes, tracks and parts, with
    /// both models embedded so it draws without the removed library.
    #[test]
    fn small_recipe_saves_a_populated_eight_layer_board() {
        let artifact = load_artifact(&small()).unwrap();
        assert_eq!((artifact.recipe.as_str(), artifact.trace_id.as_str()), (SMALL_RECIPE, replay::STANDARD_TRACE_ID));
        let project = decode_packed(&artifact.project).unwrap().project;
        let board = project.board_view(artifact.board).unwrap();
        let setup = board.setup().unwrap();
        assert_eq!(setup.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).count(), COPPER_LAYERS);
        assert_eq!(setup.stackup().finished_thickness_nm, Some(THICKNESS_NM));
        assert_eq!(board.footprints().count(), SMALL_PARTS);
        assert_eq!(board.footprints().filter(|footprint| footprint.bottom).count(), SMALL_PARTS / 2);
        assert_eq!(board.tracks().len(), (COPPER_LAYERS - 2) * (TRACK_VERTICES as usize - 1));
        assert_eq!(board.vias().len(), MOUNTING_HOLES.len());
        let models = project.placed_models();
        assert_eq!(models.len(), MODELS.len());
        assert!(models.iter().all(|model| model.is_embedded()));
        assert_eq!(models.iter().map(|model| model.placements.len()).sum::<usize>(), SMALL_PARTS);
        let mut holes: Vec<[i64; 3]> = MOUNTING_HOLES.iter().map(|&[x, y]| [x, -y, 0]).collect();
        holes.sort_unstable();
        assert_eq!(board_snapshot::drill_centres(board), holes);
        let (stock, thickness) = pcbcraft_board_solid::display_board(board, 20_000).unwrap();
        assert_eq!(thickness.nm(), THICKNESS_NM);
        let reach =
            |axis: usize| stock.positions_nm.iter().fold((i64::MAX, i64::MIN), |(low, high), point| (low.min(point[axis]), high.max(point[axis])));
        assert_eq!([reach(0), reach(1), reach(2)], [(0, WIDTH_NM), (-HEIGHT_NM, 0), (-THICKNESS_NM, 0)]);
    }

    /// One iteration samples every boundary once and reports the complete scene it checked.
    #[test]
    fn small_recipe_report_samples_each_boundary() {
        let report = run(&small(), environment(), 1).unwrap();
        assert_eq!((report["schema"].as_str(), report["target"].as_str()), (Some(SCHEMA), Some("native-3d-cpu")));
        let metrics = report["metrics"].as_array().unwrap();
        let ids: Vec<_> = metrics.iter().map(|metric| metric["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            [
                "render3d.bodies.reuse",
                "render3d.first_frame.cached_tessellation",
                "render3d.first_frame.cold_tessellation",
                "render3d.measure.drills",
                "render3d.scene.cached",
                "render3d.section.z_mid",
                "render3d.snapshot.iso",
                "render3d.substrate",
                "render3d.trace_scene",
            ]
        );
        assert!(metrics.iter().all(|metric| metric["samples_ms"].as_array().unwrap().len() == 1));
        let geometry = &report["geometry"];
        assert_eq!((geometry["placements"].as_u64(), geometry["bottom_placements"].as_u64()), (Some(16), Some(8)));
        assert_eq!((geometry["copper_layers"].as_u64(), geometry["embedded_models"].as_u64()), (Some(8), Some(2)));
        let observed = &geometry["observed"];
        assert_eq!(observed["complete"], true);
        assert_eq!(observed["skipped_placements"], 0);
        assert_eq!(observed["thickness_nm"], THICKNESS_NM);
        assert_eq!(observed["drills"], 4);
        assert_eq!(observed["section_bodies"], 16);
        assert_eq!(observed["section_bodies_cut"], 0, "bodies rest on the faces, clear of the mid-plane");
        assert_eq!(observed["section_skipped_placements"], 0);
        assert_eq!(observed["cached_tessellations"], 2);
        for key in ["scene_upload_bytes", "body_triangles_above_board", "body_triangles_below_board", "trace_triangles", "section_segments"] {
            assert!(observed[key].as_u64().unwrap() > 0, "{key}");
        }
    }

    /// Distinct embedded model records that share STEP bytes and source frame produce one disk cache entry.
    #[test]
    fn shared_step_geometry_requires_one_cached_tessellation_per_key() {
        let shared = [("0603", "box-a", "Box A"), ("0603-tall", "box-b", "Box B")]
            .map(|(package, id, name)| Model { package: package.into(), id: id.into(), name: name.into(), ..MODELS[0].clone() })
            .to_vec();
        let artifact = serde_json::to_string(&build_populated("shared-step-test", 4, shared, "test").unwrap()).unwrap();
        let report = run(&artifact, environment(), 1).unwrap();
        assert_eq!(report["geometry"]["embedded_models"], 2);
        assert_eq!(report["geometry"]["observed"]["cached_tessellations"], 1);
    }

    #[test]
    fn refuses_unlabeled_unbounded_or_unpopulated_runs() {
        let artifact = small();
        for iterations in [0, MAX_ITERATIONS + 1] {
            assert!(run(&artifact, environment(), iterations).unwrap_err().contains("iterations"));
        }
        let unlabeled = Environment { hardware: " ".into(), ..environment() };
        assert!(run(&artifact, unlabeled, 1).unwrap_err().contains("environment"));
        let reference = include_str!("../../../../tools/performance/fixtures/reference-v1.json");
        assert!(run(reference, environment(), 1).unwrap_err().contains("placed component models"));
        assert!(generate_populated("populated-3d-v0", "test").is_err());
        assert_eq!((parts(RECIPE), parts(SMALL_RECIPE), parts("reference-v1")), (Some(PARTS), Some(SMALL_PARTS), None));
    }

    /// The distinct board gives every part its own embedded model, so a first load in the
    /// browser has twelve different files to import.
    #[test]
    fn distinct_recipe_embeds_a_different_model_for_every_part() {
        let artifact = load_artifact(&crate::performance::generate(DISTINCT_RECIPE, "test").unwrap()).unwrap();
        let project = decode_packed(&artifact.project).unwrap().project;
        let board = project.board_view(artifact.board).unwrap();
        assert_eq!(board.footprints().count(), DISTINCT_PARTS);
        let models = project.placed_models();
        assert!(models.iter().all(|model| model.is_embedded() && model.placements.len() == 1));
        let hashes: std::collections::BTreeSet<_> = models.iter().map(|model| model.record.geometry.sha256.clone()).collect();
        assert_eq!((models.len(), hashes.len()), (DISTINCT_PARTS, DISTINCT_PARTS));
        let report = run(&serde_json::to_string(&artifact).unwrap(), environment(), 1).unwrap();
        assert_eq!(report["geometry"]["observed"]["skipped_placements"], 0);
        assert_eq!(report["geometry"]["observed"]["cached_tessellations"], DISTINCT_PARTS);
    }

    /// The full board takes several minutes to generate in a debug build.
    #[test]
    #[ignore = "generates the 1,500-part board"]
    fn full_recipe_places_fifteen_hundred_parts_on_both_sides() {
        let artifact = load_artifact(&crate::performance::generate(RECIPE, "test").unwrap()).unwrap();
        let project = decode_packed(&artifact.project).unwrap().project;
        let board = project.board_view(artifact.board).unwrap();
        assert_eq!(board.footprints().count(), PARTS);
        assert_eq!(board.footprints().filter(|footprint| footprint.bottom).count(), PARTS / 2);
        assert_eq!(project.placed_models().iter().map(|model| model.placements.len()).sum::<usize>(), PARTS);
    }
}
