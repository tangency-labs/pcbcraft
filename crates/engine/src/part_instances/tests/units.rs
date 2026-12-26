//! Placing several units of a new part in one `schematic.place_part` (#917).
use super::*;
use crate::{CommandError, schematic::overlaps::symbol_extent};

/// A project with the original two-unit amplifier part loaded, and that part's placement params.
fn amplifier() -> (Session, Json) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session
        .execute(
            sources::LOAD,
            &json!({"source":"native-units","documents":{
                "library.json":include_str!("../../../../../examples/native-parts/library.json"),
                "symbols/dual-amplifier.json":include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json"),
                "parts/dual-amplifier.json":include_str!("../../../../../examples/native-parts/parts/dual-amplifier.json"),
                "footprints/illustrative-six-pad.json":include_str!("../../../../../examples/native-parts/footprints/illustrative-six-pad.json")
            }}),
        )
        .unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "dual-amplifier".into(), revision: 1 };
    let digest = sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let params = json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0});
    (session, params)
}

/// Run `schematic.place_part` with `extra` merged into `params` at the current revision.
fn place(session: &mut Session, params: &Json, extra: Json) -> Result<Json, CommandError> {
    let mut params = params.clone();
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    params["expected_revision"] = json!(session.revision());
    session.execute(PLACE_PART, &params)
}

/// No two placed symbol bodies share any area.
fn assert_no_overlaps(session: &Session) {
    let symbols: Vec<_> = session.project().unwrap().all_symbols().collect();
    for (index, a) in symbols.iter().enumerate() {
        for b in &symbols[index + 1..] {
            let (a, b) = (symbol_extent(a).unwrap(), symbol_extent(b).unwrap());
            assert!(!a.overlaps(&b), "{a:?} overlaps {b:?}");
        }
    }
}

/// `"all"` places every unit of one new part in a column, as one undo step, and names each
/// unit's symbol in the reply. Undo removes the whole part and Redo restores the same layout.
#[test]
fn all_units_place_in_one_undo_step_and_report_their_symbols() {
    let (mut session, params) = amplifier();
    let before = session.revision();
    let reply = place(&mut session, &params, json!({"units":"all","x_nm":2_540_000,"y_nm":5_080_000})).unwrap();
    // The revision moves past the new objects' IDs, so it can rise by more than one; Undo below checks the single step.
    assert!(session.revision() > before);
    let placed = &reply["placed_part"];
    let project = session.project().unwrap();
    assert_eq!(project.components().count(), 1);
    let part = project.components().next().unwrap();
    assert_eq!(placed["component"], part.id());
    assert_eq!(placed["reference"], part.reference());
    let units = placed["units"].as_array().unwrap();
    assert_eq!(units.iter().map(|unit| unit["unit"].as_str().unwrap()).collect::<Vec<_>>(), ["a", "b"]);
    let symbols: Vec<_> = project.all_symbols().collect();
    assert_eq!(symbols.len(), 2);
    for (row, symbol) in units.iter().zip(&symbols) {
        assert_eq!(row["symbol"], symbol.id());
        assert_eq!(row["display_reference"], format!("{} {}", part.reference(), symbol.unit.to_uppercase()));
        assert_eq!((row["x_nm"].as_i64().unwrap(), row["y_nm"].as_i64().unwrap()), (symbol.position.x_nm, symbol.position.y_nm));
    }
    // The first unit sits at the requested point; the second below it, on the grid.
    assert_eq!((symbols[0].position.x_nm, symbols[0].position.y_nm), (2_540_000, 5_080_000));
    assert_eq!(symbols[1].position.x_nm, 2_540_000);
    assert!(symbols[1].position.y_nm > symbols[0].position.y_nm);
    assert_eq!((symbols[1].position.y_nm - symbols[0].position.y_nm) % crate::schematic::GRID_NM, 0);
    assert!(project.available_units(&part.id()).is_empty());
    assert_no_overlaps(&session);
    let placed_project = session.inspect()["project"].clone();
    session.execute("edit.undo", &Json::Null).unwrap();
    assert_eq!(session.project().unwrap().components().count(), 0);
    assert_eq!(session.project().unwrap().all_symbols().count(), 0);
    session.execute("edit.redo", &Json::Null).unwrap();
    assert_eq!(session.inspect()["project"], placed_project);
    // The part reopens from its saved documents with both units.
    let reopened = decode_documents(&encode_documents(session.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(reopened.all_symbols().count(), 2);
}

/// A listed subset keeps its order and fills `columns` per row; omitted units stay available.
/// A zero gap still keeps bodies apart. The reply is the same without inspection.
#[test]
fn listed_units_fill_a_grid_in_their_own_order() {
    let (mut session, mut params) = amplifier();
    params["units"] = json!(["b", "a"]);
    params["columns"] = json!(2);
    params["spacing_nm"] = json!(0);
    params["expected_revision"] = json!(session.revision());
    let reply = session.execute_without_inspection(PLACE_PART, &params).unwrap();
    assert_eq!(reply["revision"], session.revision());
    let units = reply["placed_part"]["units"].as_array().unwrap();
    assert_eq!(units.iter().map(|unit| unit["unit"].as_str().unwrap()).collect::<Vec<_>>(), ["b", "a"]);
    assert_eq!((units[0]["x_nm"].as_i64(), units[0]["y_nm"].as_i64()), (Some(0), Some(0)));
    assert!(units[1]["x_nm"].as_i64().unwrap() > 0);
    assert_eq!(units[1]["y_nm"], 0);
    assert_no_overlaps(&session);

    let (mut session, params) = amplifier();
    let reply = place(&mut session, &params, json!({"units":["b"]})).unwrap();
    let units = reply["placed_part"]["units"].as_array().unwrap();
    assert_eq!(units.len(), 1);
    assert_eq!(units[0]["unit"], "b");
    let part = session.project().unwrap().components().next().unwrap().id();
    let available: Vec<_> = session.project().unwrap().available_units(&part).iter().map(|unit| unit.unit_id().to_owned()).collect();
    assert_eq!(available, ["a"]);
}

/// Unknown, repeated or conflicting unit choices and layouts past the schematic bounds are
/// refused before anything changes: same project, revision and Undo state.
#[test]
fn bad_unit_choices_and_off_bounds_layouts_change_nothing() {
    let (mut session, params) = amplifier();
    let max = crate::schematic::MAX_CENTER_NM;
    let cases = [
        (json!({"units":["a","zz"]}), "unit `zz`"),
        (json!({"units":["a","a"]}), "units"),
        (json!({"units":[]}), "units"),
        (json!({"units":"some"}), "units"),
        (json!({"units":"all","unit":"a"}), "not both"),
        (json!({"units":"all","columns":0}), "columns"),
        (json!({"units":"all","spacing_nm":-1}), "spacing_nm"),
        (json!({"units":"all","y_nm":max}), "outside the schematic bounds"),
        (json!({"units":"all","columns":2,"x_nm":max}), "outside the schematic bounds"),
    ];
    for (extra, expected) in cases {
        let before = session.snapshot();
        let revision = session.revision();
        let can_undo = session.inspect()["can_undo"].clone();
        let error = place(&mut session, &params, extra.clone()).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_) | CommandError::NotFound(_)), "{extra}: {error:?}");
        assert!(error.to_string().contains(expected), "{extra}: {error}");
        assert_eq!(session.revision(), revision, "{extra}");
        assert!(Arc::ptr_eq(&before.unwrap(), &session.snapshot().unwrap()), "{extra}");
        assert_eq!(session.inspect()["can_undo"], can_undo, "{extra}");
    }
}

/// A single-unit part with `"all"` is placed exactly as without it, and either way the reply
/// names its one symbol, whose `display_reference` is the plain reference.
#[test]
fn single_unit_part_with_all_units_matches_an_ordinary_placement() {
    let mut plain = fixture(true);
    let params = placement(&plain, false);
    let ordinary = place(&mut plain, &params, json!({})).unwrap();
    let mut all = fixture(true);
    let reply = place(&mut all, &params, json!({"units":"all","columns":3})).unwrap();
    assert_eq!(reply["placed_part"], ordinary["placed_part"]);
    let units = reply["placed_part"]["units"].as_array().unwrap();
    assert_eq!(units.len(), 1);
    assert_eq!(units[0]["display_reference"], reply["placed_part"]["reference"]);
    assert_eq!(all.revision(), plain.revision());
    let symbols = |session: &Session| {
        session
            .project()
            .unwrap()
            .all_symbols()
            .map(|symbol| (symbol.id(), symbol.unit.clone(), symbol.position.x_nm, symbol.position.y_nm))
            .collect::<Vec<_>>()
    };
    assert_eq!(symbols(&all), symbols(&plain));
}

/// A part placed as if (0, 0) were the paper corner can land off the sheet (#1497). The part is
/// kept and its reply names the paper's corners; with `units`, only the anchor is checked.
#[test]
fn placing_a_part_off_the_paper_is_kept_and_reported() {
    let (mut session, params) = amplifier();
    let reply = place(&mut session, &params, json!({"x_nm":300_000_000,"y_nm":200_000_000})).unwrap();
    let [top_left, bottom_right] = session.project().unwrap().page().unwrap().corners();
    assert_eq!(reply["off_sheet"]["x_nm"], 300_000_000, "{reply}");
    assert_eq!(reply["off_sheet"]["paper"]["top_left_nm"], json!([top_left.x_nm, top_left.y_nm]));
    assert_eq!(reply["off_sheet"]["paper"]["bottom_right_nm"], json!([bottom_right.x_nm, bottom_right.y_nm]));
    assert!(!session.project().unwrap().symbols().is_empty(), "the off-sheet part is kept");
    let on_paper = place(&mut session, &params, json!({"units":"all"})).unwrap();
    assert!(on_paper.get("off_sheet").is_none(), "{on_paper}");
}
