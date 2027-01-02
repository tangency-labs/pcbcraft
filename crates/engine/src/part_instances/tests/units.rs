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

/// A part given to `schematic.place_symbol` and a symbol given to `schematic.place_part` are refused
/// with the command that places them, also when a symbol and a part share an ID, and nothing is
/// placed. A record that does not exist, and a digest that fits neither, keep their own reasons.
#[test]
fn a_record_of_the_other_kind_is_refused_with_the_command_that_places_it() {
    let (mut session, part) = amplifier();
    let revision = session.revision();
    let refused = |session: &mut Session, command: &str, params: &Json, extra: Json| {
        let mut params = params.clone();
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        params["expected_revision"] = json!(session.revision());
        session.execute(command, &params).unwrap_err().to_string()
    };
    // The symbol with the part's ID and revision is found, but the digest is the part's.
    let error = refused(&mut session, crate::PLACE_SYMBOL, &part, json!({}));
    assert!(error.contains("the part parts-demo/dual-amplifier") && error.contains(PLACE_PART), "{error}");
    let error = refused(&mut session, crate::PLACE_SYMBOL, &part, json!({"definition_digest":"0".repeat(64)}));
    assert!(error.contains("symbol content changed"), "{error}");
    // And the part is found when the digest is the symbol's.
    let symbol = session.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = sources::symbol_digest(&symbol).unwrap();
    let error = refused(&mut session, PLACE_PART, &part, json!({"definition_digest":digest}));
    assert!(error.contains("the symbol parts-demo/dual-amplifier") && error.contains(crate::PLACE_SYMBOL), "{error}");
    let error = refused(&mut session, PLACE_PART, &part, json!({"definition_digest":"0".repeat(64)}));
    assert!(error.contains("Part or one of its dependencies changed"), "{error}");

    let reference = Reference { library: "basic-components".into(), id: "smd-capacitor-0402".into(), revision: 1 };
    let digest = sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
    let capacitor = json!({"library":reference.library,"definition":reference.id,"definition_digest":digest});
    let error = refused(&mut session, crate::PLACE_SYMBOL, &part, capacitor);
    assert!(error.contains("basic-components/smd-capacitor-0402 is a part, not a symbol") && error.contains(PLACE_PART), "{error}");
    let error = refused(&mut session, crate::PLACE_SYMBOL, &part, json!({"definition":"missing"}));
    assert!(error.contains("unknown symbol definition"), "{error}");

    let resistor = session.libraries.latest_symbol("basic-components", "resistor").unwrap();
    let symbol = json!({"library":"basic-components","definition":"resistor","definition_revision":resistor.revision});
    let error = refused(&mut session, PLACE_PART, &part, symbol);
    assert!(error.contains("basic-components/resistor is a symbol, not a part") && error.contains(crate::PLACE_SYMBOL), "{error}");
    let error = refused(&mut session, PLACE_PART, &part, json!({"definition":"missing"}));
    assert!(error.contains("Unavailable Part parts-demo/missing r1."), "{error}");

    assert_eq!(session.revision(), revision);
    assert!(session.project().unwrap().all_symbols().next().is_none());
    place(&mut session, &part, json!({})).unwrap();
}

/// A conflicting or refused record keeps its own reason, also when a usable record of the other kind
/// has the same address: the hint would hide what is wrong.
#[test]
fn a_broken_record_is_not_taken_for_one_of_the_other_kind() {
    let library = include_str!("../../../../../examples/native-parts/library.json");
    let symbol = include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json");
    let part = include_str!("../../../../../examples/native-parts/parts/dual-amplifier.json");
    let edited = |text: &str, edit: fn(&mut Json)| {
        let mut value: Json = serde_json::from_str(text).unwrap();
        edit(&mut value);
        value.to_string()
    };

    let (mut session, params) = amplifier();
    let other = edited(part, |part| part["name"] = json!("Another amplifier"));
    session.execute(sources::LOAD, &json!({"source":"native-other","documents":{"library.json":library,"parts/dual-amplifier.json":other}})).unwrap();
    let error = place(&mut session, &params, json!({})).unwrap_err().to_string();
    assert!(!error.contains(crate::PLACE_SYMBOL), "{error}");

    let (mut session, params) = amplifier();
    let refused = edited(part, |part| part["packages"] = json!("none"));
    session
        .execute(
            sources::LOAD,
            &json!({"source":"native-units","documents":{"library.json":library,"symbols/dual-amplifier.json":symbol,"parts/dual-amplifier.json":refused}}),
        )
        .unwrap();
    assert!(session.libraries.symbol("parts-demo", "dual-amplifier", 1).is_some());
    let error = place(&mut session, &params, json!({})).unwrap_err().to_string();
    assert!(error.contains("Unavailable Part parts-demo/dual-amplifier r1: "), "{error}");

    let (mut session, params) = amplifier();
    let other = edited(symbol, |symbol| symbol["name"] = json!("Another amplifier"));
    session
        .execute(sources::LOAD, &json!({"source":"native-other","documents":{"library.json":library,"symbols/dual-amplifier.json":other}}))
        .unwrap();
    let mut params = params.clone();
    params["expected_revision"] = json!(session.revision());
    let error = session.execute(crate::PLACE_SYMBOL, &params).unwrap_err().to_string();
    assert!(error.contains("unknown symbol definition"), "{error}");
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
