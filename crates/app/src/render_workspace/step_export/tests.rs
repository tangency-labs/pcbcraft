use std::collections::BTreeSet;

use pcbcraft_board_solid::assembly::AssemblyError;
use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, SET_SYMBOL_FIELDS, Session,
    board::view::BoardView,
    persistence::{ENTRY_POINT, decode_documents, document_format, encode_documents, is_model_asset_path},
};
use serde_json::{Value, json};

use super::{Export, Options, export};

/// The bundled dual-LED board: straight-edged (chamfered) outline, 14 placed parts on two copper
/// layers, every one with an embedded model.
const EXAMPLE: &str = "dual-led";

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

fn board_view(session: &Session) -> BoardView<'_> {
    let project = session.project().unwrap();
    project.board_view(project.board_target().unwrap()).unwrap()
}

/// A bundled example board, with the finished thickness the example leaves undeclared.
fn example() -> Session {
    let project = crate::example_projects::find(EXAMPLE).unwrap().decode().unwrap();
    let mut session = Session::default();
    session.open_snapshot(project);
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    apply(&mut session, SET_BOARD_SETUP, json!({"setup": setup}));
    session
}

fn run(session: &Session, options: Options) -> Result<Export, AssemblyError> {
    let catalog = session.model_catalog();
    export(session.project().unwrap(), board_view(session), Some(&*catalog), options)
}

fn text(export: &Export) -> String {
    String::from_utf8(export.step.clone()).unwrap()
}

/// The occurrence names written in the assembly, in file order.
fn occurrences(export: &Export) -> Vec<String> {
    let text = text(export);
    text.match_indices("NEXT_ASSEMBLY_USAGE_OCCURRENCE('")
        .map(|(at, prefix)| {
            let rest = &text[at + prefix.len()..];
            rest[..rest.find('\'').unwrap()].to_owned()
        })
        .collect()
}

/// Every placed footprint of the example is written as one component occurrence named by its
/// reference designator, after the board; none is unbound.
#[test]
fn example_board_exports_every_placed_part() {
    let session = example();
    let board = board_view(&session);
    let footprints: Vec<_> = board.footprints().map(|footprint| (footprint.id.clone(), footprint.reference.into_owned())).collect();
    assert_eq!(footprints.len(), 14);
    let export = run(&session, Options::default()).unwrap();
    assert!(export.unbound.is_empty(), "{:?}", export.unbound);
    assert!(export.excluded.is_empty());
    assert!(export.copper_layers.is_empty());
    assert_eq!(export.thickness_nm, 1_600_000);
    let exported: Vec<_> = export.components.iter().map(|part| (part.footprint.clone(), part.reference.clone())).collect();
    assert_eq!(exported, footprints);
    let mut names = vec!["board".to_owned()];
    names.extend(footprints.iter().map(|(_, reference)| reference.clone()));
    assert_eq!(occurrences(&export), names);
    let distinct: BTreeSet<_> = footprints.iter().map(|(_, reference)| reference).collect();
    assert_eq!(distinct.len(), footprints.len(), "the example's references are unique");
    assert_eq!(export.summary()["components"].as_array().unwrap().len(), 14);

    let read = pcbcraft_geometry::read_step(&export.step).unwrap();
    assert!(read.refused.is_empty(), "{:?}", read.refused);
    assert_eq!(read.bodies.len(), 6, "board solid plus five shared component models");
    assert_eq!(read.placements.len(), 1 + footprints.len());
    let board_body = read.bodies.iter().position(|body| body.name() == "Board substrate").unwrap();
    let board_placements: Vec<_> = read.placements.iter().filter(|placement| placement.body == board_body).collect();
    assert_eq!(board_placements.len(), 1);
    assert_eq!(board_placements[0].transform, pcbcraft_geometry::Transform::IDENTITY);
    let component_placements: Vec<_> = read.placements.iter().filter(|placement| placement.body != board_body).collect();
    assert_eq!(component_placements.len(), footprints.len());
    let positions: BTreeSet<_> = component_placements.iter().map(|placement| placement.transform.translation_nm).collect();
    assert_eq!(positions.len(), footprints.len(), "every placed component occurrence has its own position");
    assert!(!positions.contains(&[0; 3]), "component occurrences are placed on the board, not unplaced at the origin");
    assert_eq!(read.placed_bodies().unwrap().len(), 1 + footprints.len());
}

/// Missing embedded geometry omits its placements; mismatched geometry stops a component
/// export but does not prevent a board-only export.
#[test]
fn damaged_embedded_models_are_reported_with_their_reason() {
    let native = encode_documents(example().snapshot().unwrap()).unwrap();
    let mut assets = native.keys().filter(|path| is_model_asset_path(path)).cloned();
    let (path, other) = (assets.next().unwrap(), assets.next().unwrap());
    let mut missing = native.clone();
    missing.remove(&path);
    let mut tampered = native.clone();
    tampered.insert(path.clone(), native[&other].clone());
    let mut session = Session::default();
    session.open_snapshot(decode_documents(&tampered).unwrap());
    assert!(matches!(run(&session, Options::default()), Err(AssemblyError::ModelIntegrity(reason)) if reason.contains(&path)));
    let board = run(&session, Options { include_components: false, ..Options::default() }).unwrap();
    assert_eq!(occurrences(&board), ["board"]);
    let reason = format!("the project does not carry {path}");
    session.open_snapshot(decode_documents(&missing).unwrap());
    let export = run(&session, Options::default()).unwrap();
    assert!(!export.unbound.is_empty(), "{path} is bound by at least one part");
    assert!(export.unbound.iter().all(|part| part.reason.as_deref() == Some(reason.as_str())), "{:?}", export.unbound);
    assert_eq!(export.components.len() + export.unbound.len(), 14);
    let names = occurrences(&export);
    assert_eq!(names.len(), 1 + export.components.len());
    assert!(export.unbound.iter().all(|part| !names.contains(&part.reference)), "{names:?}");
}

/// A linked body can disappear between import and reopen. Do not present a partial
/// footprint as complete, or confuse an unresolved source path with a binding.
#[test]
fn offline_step_body_omits_the_whole_imported_footprint() {
    use pcbcraft_storage::kicad::{ModelOptions, import_with_models, restore_links};

    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("Board.kicad_pcb");
    let missing = dir.path().join("missing.step");
    std::fs::write(&missing, include_bytes!("../../../../geometry/tests/fixtures/step/cylinder.step")).unwrap();
    std::fs::write(dir.path().join("box.step"), include_bytes!("../../../../geometry/tests/fixtures/step/box.step")).unwrap();
    std::fs::write(
        &board,
        r#"(kicad_pcb (version 20260206) (general (thickness 1.6))
          (gr_rect (start 0 0) (end 40 20) (stroke (width 0.05) (type default)) (layer "Edge.Cuts"))
          (footprint "Test:Single" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
            (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
            (model "${KICAD10_3DMODEL_DIR}/missing.step"))
          (footprint "Test:Pair" (layer "F.Cu") (at 20 10) (attr board_only) (property "Reference" "H2")
            (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
            (model "${KICAD10_3DMODEL_DIR}/box.step") (model "${KICAD10_3DMODEL_DIR}/missing.step"))
          (footprint "Test:Visible" (layer "F.Cu") (at 30 10) (attr board_only) (property "Reference" "H3")
            (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
            (model "${KICAD10_3DMODEL_DIR}/box.step") (model "${KICAD10_3DMODEL_DIR}/never-bound.step")))"#,
    )
    .unwrap();
    let options = ModelOptions { embed: false, directories: vec![dir.path().to_owned()] };
    let imported = import_with_models(&board, None, None, Some(&options)).unwrap();
    assert_eq!(imported.project.placed_models().len(), 2);
    let docs = encode_documents(imported.project).unwrap();
    std::fs::remove_file(missing).unwrap();
    let mut project = decode_documents(&docs).unwrap();
    restore_links(&mut project, &board, &options.directories);
    let placed = project.placed_models();
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].placements.len(), 2);
    let mut session = Session::default();
    session.open_snapshot(project);
    let export = run(&session, Options::default()).unwrap();
    assert_eq!(occurrences(&export), ["board"]);
    assert_eq!(export.excluded.len(), 1);
    assert_eq!(export.excluded[0].reference, "H3");
    assert_eq!(export.excluded[0].reason.as_deref(), Some("redistribution_unknown"));
    let summary = export.summary();
    assert_eq!(summary["unbound"].as_array().unwrap().len(), 2);
    for part in &export.unbound {
        assert_eq!(part.reason.as_deref(), Some("linked STEP body unavailable"));
    }
    let notices = export.omissions();
    assert_eq!(notices.len(), 2);
    assert!(notices[1].contains("H3") && notices[1].contains("redistribution"));
    assert!(notices[0].contains("H1") && notices[0].contains("H2") && notices[0].contains("linked STEP body unavailable"));
}

/// A linked model with no redistribution grant must not even reach the byte reader. The same
/// reader returning incorrect bytes for an allowed model must stop the entire assembly.
#[test]
fn linked_model_policy_precedes_verification() {
    use pcbcraft_engine::library::sources::{Catalog, NativeSource};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let mut session = example();
    let choices: Vec<_> =
        session.project().unwrap().placed_models().iter().map(|model| json!({"model":model.record.reference(),"mode":"link"})).collect();
    apply(&mut session, "project.set_model_storage", json!({"default":"link", "models": choices}));
    let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let manifest = json!({"format":"pcbcraft-library/1","id":"reader-demo","name":"Reader demo","license":"MIT"});
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let source = NativeSource::load(&[("library.json".into(), manifest.to_string())].into()).unwrap().with_model_reader(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        Ok(vec![0])
    });
    let mut catalog = Catalog::default();
    catalog.install("demo", Arc::new(source)).unwrap();
    for policy in ["not_allowed", "unknown", "allowed"] {
        for (_, bytes) in docs.iter_mut().filter(|(path, _)| path.starts_with("library/models/")) {
            let mut record: Value = serde_json::from_slice(bytes).unwrap();
            record["redistribution"] = json!(policy);
            *bytes = serde_json::to_vec(&record).unwrap();
        }
        session.open_snapshot(decode_documents(&docs).unwrap());
        let result = export(session.project().unwrap(), board_view(&session), Some(&catalog), Options::default());
        if policy == "allowed" {
            assert!(matches!(result, Err(AssemblyError::ModelIntegrity(_))));
            assert_eq!(reads.load(Ordering::Relaxed), 1);
        } else {
            let output = result.unwrap();
            assert_eq!(occurrences(&output), ["board"]);
            assert_eq!(output.excluded.len(), 14);
            let reason = format!("redistribution_{policy}");
            assert!(output.excluded.iter().all(|part| part.reason.as_deref() == Some(reason.as_str())));
            assert_eq!(reads.load(Ordering::Relaxed), 0);
        }
    }
}

/// The same snapshot and options give the same bytes, from a fresh session too.
#[test]
fn reruns_write_identical_bytes() {
    let first = run(&example(), Options::default()).unwrap();
    let session = example();
    let second = run(&session, Options::default()).unwrap();
    let third = run(&session, Options::default()).unwrap();
    assert!(first.step == second.step && second.step == third.step);
    let copper = Options { include_components: false, include_copper: true, ..Options::default() };
    assert!(run(&session, copper.clone()).unwrap().step == run(&session, copper).unwrap().step);
}

/// Two builds of one saved board. Give the alternative resistor C1's embedded body so the
/// STEP reader can tell from shared geometry (not just a product label) which binding won.
#[test]
fn variant_step_uses_fitted_parts_and_substitute_geometry() {
    let mut session = example();
    let single = "11110000-0000-4000-8000-000000000001";
    let pair = "22220000-0000-4000-8000-000000000002";
    for (id, name) in [(single, "Single"), (pair, "Pair")] {
        apply(&mut session, "project.create_variant", json!({"variant": id, "name": name}));
        let mut population = json!({});
        for fp in board_view(&session).footprints() {
            population[&fp.component] = json!(fp.reference == "R1" || (id == pair && fp.reference == "C1"));
        }
        apply(&mut session, "project.set_variant_population", json!({"variant": id, "population": population}));
    }
    let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut alternate: Value = serde_json::from_slice(&docs["library/parts/pcbcraft-demos/resistor.r1.json"]).unwrap();
    alternate["id"] = json!("alternate");
    alternate["packages"]["default"]["model"]["definition"]["id"] = json!("c-0603-1608metric");
    docs.insert("library/parts/pcbcraft-demos/alternate.r1.json".into(), serde_json::to_vec(&alternate).unwrap());
    let path = format!("variants/{pair}.json");
    let mut build: Value = serde_json::from_slice(&docs[&path]).unwrap();
    build["format"] = json!("pcbcraft-variant/2");
    build["overrides"] = json!([]);
    build["substitutions"] = json!([{"component": "component-8", "part": {
        "definition": {"library": "pcbcraft-demos", "id": "alternate", "revision": 1}, "package": "default"
    }}]);
    docs.insert(path, serde_json::to_vec(&build).unwrap());
    session.open_snapshot(decode_documents(&docs).unwrap());

    let selected = |name: &str| run(&session, Options { variant: Some(name.into()), ..Options::default() }).unwrap();
    let one = selected("Single");
    let two = selected("Pair");
    assert_eq!(one.components.len(), 1);
    assert_eq!(two.components.len(), 2);
    assert_eq!(one.excluded.len(), 13);
    assert_eq!(two.excluded.len(), 12);
    assert_eq!(occurrences(&one), ["board", "R1"]);
    let mut names = occurrences(&two);
    names.sort();
    assert_eq!(names, ["C1", "R1", "board"]);
    let read = pcbcraft_geometry::read_step(&two.step).unwrap();
    assert!(read.refused.is_empty());
    assert_eq!(read.placements.len(), 3);
    assert_eq!(read.bodies.len(), 2, "the board and a single shared model for C1 and alternate R1");
    assert!(one.step == selected("Single").step);
    assert!(two.step == selected(pair).step);
    assert_eq!(run(&session, Options::default()).unwrap().components.len(), 14);
}

/// No Base part pins this body. The substitution edit must bring it into the Embed project,
/// and the saved build must still export its geometry without the source library.
#[test]
fn variant_step_reopens_a_substitute_only_body_offline() {
    use pcbcraft_engine::library::{parts::Reference, sources};
    use pcbcraft_geometry::{Body, read_step, write_step};
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    let mut session = example();
    let variant = "11110000-0000-4000-8000-000000000001";
    apply(&mut session, "project.create_variant", json!({"variant":variant,"name":"Tall"}));
    let mut population = json!({});
    for fp in board_view(&session).footprints() {
        population[&fp.component] = json!(fp.reference == "R1");
    }
    apply(&mut session, "project.set_variant_population", json!({"variant":variant,"population":population}));
    let base = run(&session, Options::default()).unwrap();
    let body = Body::cuboid("Tall resistor", [0; 3], [1_600_000, 800_000, 3_700_000]).unwrap();
    let expected = body.bounding_box().unwrap();
    let bytes = write_step("Tall", &[body]).unwrap();
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let path = format!("assets/{digest}.step");
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(!docs.contains_key(&path));
    let mut alternate: Value = serde_json::from_slice(&docs["library/parts/pcbcraft-demos/resistor.r1.json"]).unwrap();
    alternate["id"] = json!("alternate");
    alternate["packages"]["default"]["model"]["definition"]["id"] = json!("tall");
    let manifest = json!({"format":"pcbcraft-library/1","id":"pcbcraft-demos","name":"Demo","license":"MIT"});
    let model = json!({"format":"pcbcraft-model/1","library":"pcbcraft-demos","id":"tall","revision":1,
        "name":"Tall resistor","license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
        "redistribution":"allowed","geometry":{"kind":"step","sha256":digest,"size_bytes":bytes.len()}});
    let files = [
        ("library.json".into(), manifest.to_string()),
        ("parts/alternate.json".into(), alternate.to_string()),
        ("models/tall.json".into(), model.to_string()),
    ];
    let source = sources::NativeSource::load(&files.into()).unwrap().with_model_reader(move |_| Ok(bytes.clone()));
    session.install_library_source("alternate", Arc::new(source)).unwrap();
    let reference = Reference { library: "pcbcraft-demos".into(), id: "alternate".into(), revision: 1 };
    let part_digest = sources::part_digest(session.libraries().resolve_part(&reference).unwrap());
    let substitute = json!({"library":"pcbcraft-demos","definition":"alternate","definition_revision":1,"definition_digest":part_digest});
    apply(&mut session, "project.set_variant_substitution", json!({"variant":variant,"component":"component-8","substitute":substitute}));
    let mut saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(saved.contains_key(&path));
    assert_eq!(document_format(&saved[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/90"));
    let mut offline = Session::default();
    offline.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(encode_documents(offline.snapshot().unwrap()).unwrap(), saved);
    let options = Options { variant: Some("Tall".into()), ..Options::default() };
    let output = run(&offline, options.clone()).unwrap();
    assert_eq!(occurrences(&output), ["board", "R1"]);
    let read = read_step(&output.step).unwrap();
    assert!(read.refused.is_empty());
    assert_eq!(read.placements.len(), 2);
    let resistor = read.bodies.iter().find(|body| body.name() != "Board substrate").unwrap();
    assert!(resistor.bounding_box().unwrap().max_deviation_nm(&expected) <= 1_000);
    assert!(run(&offline, Options::default()).unwrap().step == base.step);
    saved.get_mut(&path).unwrap()[0] ^= 1;
    offline.open_snapshot(decode_documents(&saved).unwrap());
    assert!(matches!(run(&offline, options), Err(AssemblyError::ModelIntegrity(reason)) if reason.contains(&path)));
    apply(&mut session, "project.set_variant_substitution", json!({"variant":variant,"component":"component-8","substitute":null}));
    assert!(session.project().unwrap().asset_payload(&path).is_none());
    let cleared = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(document_format(&cleared[ENTRY_POINT]).as_deref(), Some("pcbcraft-project/72"));
}

/// A do-not-populate part is reported as excluded and has no occurrence; the others stay.
#[test]
fn exclude_dnp_removes_do_not_populate_parts() {
    let mut session = example();
    let (footprint, reference, component) = {
        let first = board_view(&session).footprints().next().unwrap();
        (first.id.clone(), first.reference.into_owned(), first.component.clone())
    };
    let project = session.project().unwrap();
    let part = project.components().find(|part| part.id() == component).unwrap();
    let symbol = project.symbols().iter().find(|symbol| symbol.component_id() == component).unwrap().id();
    let mut metadata = part.metadata.clone();
    metadata.attributes.do_not_populate = true;
    let params = json!({"symbol": symbol, "reference": part.reference(), "value": part.value(), "metadata": metadata});
    apply(&mut session, SET_SYMBOL_FIELDS, params);

    let kept = run(&session, Options::default()).unwrap();
    assert_eq!(kept.components.len(), 14, "without the option a DNP part is still exported");
    let export = run(&session, Options { exclude_dnp: true, ..Options::default() }).unwrap();
    assert_eq!(export.excluded.len(), 1);
    assert_eq!(export.excluded[0].footprint, footprint);
    assert_eq!(export.excluded[0].reference, reference);
    assert_eq!(export.excluded[0].reason.as_deref(), Some("do_not_populate"));
    assert_eq!(export.components.len(), 13);
    assert!(export.unbound.is_empty(), "{:?}", export.unbound);
    let names = occurrences(&export);
    assert_eq!(names.len(), 14);
    assert!(!names.contains(&reference), "{reference} is still in the assembly");
    let read = pcbcraft_geometry::read_step(&export.step).unwrap();
    assert!(read.refused.is_empty(), "{:?}", read.refused);
    assert_eq!(read.placements.len(), 14);
}

/// Without components only the board is written; nothing is reported unbound.
#[test]
fn board_only_export_writes_one_occurrence() {
    let export = run(&example(), Options { include_components: false, ..Options::default() }).unwrap();
    assert!(export.components.is_empty() && export.unbound.is_empty());
    assert_eq!(occurrences(&export), ["board"]);
}

/// Outer copper is written as one solid per outer layer after the board, in the board frame.
#[test]
fn copper_is_written_per_outer_layer() {
    let session = example();
    let export = run(&session, Options { include_components: false, include_copper: true, ..Options::default() }).unwrap();
    assert_eq!(export.copper_layers.len(), 2, "{:?}", export.copper_layers);
    let read = pcbcraft_geometry::read_step(&export.step).unwrap();
    assert!(read.refused.is_empty());
    let names: Vec<_> = read.placed_bodies().unwrap().iter().map(|body| body.name().to_owned()).collect();
    let expected: Vec<_> = export.copper_layers.iter().map(|layer| format!("Copper {layer}")).collect();
    for name in &expected {
        assert!(names.contains(name), "{name} in {names:?}");
    }
    let mut written = occurrences(&export);
    assert_eq!(written.remove(0), "board");
    assert_eq!(written, expected);
}

#[test]
fn unavailable_pours_are_not_absent_or_intentionally_removed() {
    use crate::render_workspace::snapshot::Pours;
    super::check_pours(&Pours::None, None).unwrap();
    super::check_pours(&Pours::Removed, None).unwrap();
    let error = super::check_pours(&Pours::Unavailable("invalid zone geometry".into()), None).unwrap_err();
    assert_eq!(error, AssemblyError::Copper("zone fill failed: invalid zone geometry".into()));
}

/// The blind via has a front annulus on its reached face; the buried via has no outer copper.
#[test]
fn outer_copper_only_opens_the_reached_face_of_a_blind_via() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    let setup = session.project().unwrap().board_setup().unwrap();
    let stack: Vec<_> = setup.copper_stack().map(|copper| copper.layer).collect();
    let front = setup.layers().iter().find(|layer| layer.id == stack[0]).unwrap().name.clone();
    for (x, start, end) in [(0, 0, 1), (2_000_000, 1, 2)] {
        apply(
            &mut session,
            pcbcraft_engine::ADD_VIA,
            json!({"at":{"x_nm":x,"y_nm":0},"span":{"start":stack[start],"end":stack[end]},"via_diameter_nm":600_000,"via_drill_nm":300_000}),
        );
    }
    let solids = super::copper_solids(board_view(&session), 1_600_000, &super::Never).unwrap_or_else(|_| panic!("cannot build via copper"));
    assert_eq!(solids.len(), 1);
    assert_eq!(solids[0].0, front);
    // The sole foil's upper face must be an annulus, not a filled disc or a second buried land.
    let mesh = pcbcraft_geometry::substrate::tessellate(&solids[0].1, 1_000).unwrap();
    let mut area = 0.;
    for triangle in mesh.triangles {
        let [a, b, c] = triangle.map(|i| mesh.positions_nm[i as usize]);
        if a[2] > 0 && a[2] == b[2] && b[2] == c[2] {
            let twice = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            area += twice.abs() as f64 / 2.;
        }
    }
    let expected = std::f64::consts::PI * (300_000_f64.powi(2) - 150_000_f64.powi(2));
    assert!((area - expected).abs() < expected * 0.02, "{area} vs {expected}");
}

#[test]
fn via_teardrops_refuse_only_copper_even_without_zones() {
    use pcbcraft_engine::board::{
        rules::Values,
        setup::LayerPurpose,
        teardrop::{EDIT_TEARDROPS, Length, Parameters, Record},
    };
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    apply(&mut session, SET_BOARD_SETUP, json!({"setup": setup}));
    let target = session.project().unwrap().board_target().unwrap();
    let layers = board_view(&session).layers();
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let copper = layers.iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
    let points = [[-5, -5], [5, -5], [5, 5], [-5, 5]].map(|[x, y]| json!({"x_nm": x * 1_000_000, "y_nm": y * 1_000_000}));
    apply(&mut session, pcbcraft_engine::ADD_DRAWING, json!({"layer": outline, "closed": true, "points": points}));
    apply(&mut session, pcbcraft_engine::SET_RULES, json!({"board": target.board, "rules": Values { clearance_nm: 35_000, ..Values::default() }}));
    apply(&mut session, pcbcraft_engine::ADD_VIA, json!({"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    apply(
        &mut session,
        pcbcraft_engine::ADD_TRACKS,
        json!({"layer":copper,"width_nm":100_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":600_000,"y_nm":0}]}),
    );
    let board = board_view(&session);
    assert!(board.zones().is_empty());
    let intent = Record {
        id: uuid::Uuid::from_u128(7),
        via: board.vias()[0].id,
        track: board.tracks()[0].id,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    apply(&mut session, EDIT_TEARDROPS, json!({"board":target.board,"edits":{"add":[intent],"remove":[]}}));
    let reason = board_view(&session).require_no_teardrops().unwrap_err();
    let error = run(&session, Options { include_copper: true, ..Options::default() }).unwrap_err();
    assert_eq!(error, AssemblyError::Copper(reason));
    run(&session, Options::default()).unwrap();
}

/// A board without a Board Outline is refused before anything is read, with a message that says
/// what to draw.
#[test]
fn a_board_without_an_outline_is_refused() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));
    let error = run(&session, Options::default()).unwrap_err();
    assert_eq!(error, AssemblyError::NoOutline);
    assert_eq!(error.to_string(), "the board has no outline; draw a closed Board Outline before exporting the assembly");
}

/// An undeclared finished thickness is refused rather than guessed.
#[test]
fn an_undeclared_thickness_is_refused() {
    let project = crate::example_projects::find(EXAMPLE).unwrap().decode().unwrap();
    let mut session = Session::default();
    session.open_snapshot(project);
    assert_eq!(run(&session, Options::default()).unwrap_err(), AssemblyError::NoFinishedThickness);
}

/// A set cancellation flag stops the export before it reads models or writes the STEP file.
#[test]
fn cancelled_export_returns_none() {
    let session = example();
    let project = session.project().unwrap();
    let catalog = session.model_catalog();
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    let result = super::export_cancellable(project, board_view(&session), Some(&*catalog), Options::default(), &cancelled).unwrap();
    assert!(result.is_none());
}
