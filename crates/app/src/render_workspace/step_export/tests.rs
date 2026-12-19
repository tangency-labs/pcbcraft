use std::collections::BTreeSet;

use pcbcraft_board_solid::assembly::AssemblyError;
use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, SET_SYMBOL_FIELDS, Session,
    board::view::BoardView,
    persistence::{decode_documents, encode_documents, is_model_asset_path},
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

/// A bound model whose embedded bytes the project does not carry, or whose bytes differ from its
/// record, is listed as unbound with that reason rather than as having no model; every other
/// part is still written.
#[test]
fn damaged_embedded_models_are_reported_with_their_reason() {
    let native = encode_documents(example().snapshot().unwrap()).unwrap();
    let mut assets = native.keys().filter(|path| is_model_asset_path(path)).cloned();
    let (path, other) = (assets.next().unwrap(), assets.next().unwrap());
    let mut missing = native.clone();
    missing.remove(&path);
    let mut tampered = native.clone();
    tampered.insert(path.clone(), native[&other].clone());
    for (documents, reason) in [(missing, format!("the project does not carry {path}")), (tampered, format!("{path} differs from the record"))] {
        let mut session = Session::default();
        session.open_snapshot(decode_documents(&documents).unwrap());
        let export = run(&session, Options::default()).unwrap();
        assert!(!export.unbound.is_empty(), "{path} is bound by at least one part");
        assert!(export.unbound.iter().all(|part| part.reason.as_deref() == Some(reason.as_str())), "{:?}", export.unbound);
        assert_eq!(export.components.len() + export.unbound.len(), 14);
        let names = occurrences(&export);
        assert_eq!(names.len(), 1 + export.components.len());
        assert!(export.unbound.iter().all(|part| !names.contains(&part.reference)), "{names:?}");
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
