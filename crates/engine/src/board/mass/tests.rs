use super::*;
use crate::{
    ADD_TRACKS, INITIALIZE_BOARD_SETUP, SET_SYMBOL_FIELDS,
    board::{
        assembly::variants::{CREATE_VARIANT, SET_VARIANT_OVERRIDES, SET_VARIANT_POPULATION},
        drc::tests::outline_square,
        track::tests::{copper_layers, routed_fixture, view},
        zones::ADD_ZONE,
    },
};

const MM: i64 = 1_000_000;

fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Run the command, checking that it edits nothing.
fn report(s: &mut Session, params: Value) -> Value {
    let (before, revision) = (s.snapshot().unwrap(), s.revision());
    let reply = s.execute(BOARD_MASS, &params).unwrap();
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()), "the report must not edit");
    assert_eq!(reply["revision"], revision);
    reply["mass"].clone()
}

/// Give every copper layer and every dielectric these thicknesses, and the board this one.
fn thickness(s: &mut Session, copper: Option<i64>, dielectric: Option<i64>, finished: Option<i64>) {
    let mut setup = serde_json::to_value(view(s).setup().unwrap()).unwrap();
    for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
        let value = if stratum["kind"] == "copper" { copper } else { dielectric };
        match value {
            Some(value) => stratum["thickness_nm"] = json!(value),
            None => drop(stratum.as_object_mut().unwrap().remove("thickness_nm")),
        }
    }
    match finished {
        Some(value) => setup["stackup"]["finished_thickness_nm"] = json!(value),
        None => drop(setup["stackup"].as_object_mut().unwrap().remove("finished_thickness_nm")),
    }
    apply(s, crate::SET_BOARD_SETUP, json!({"setup":setup}));
}

/// A two-layer board of 40 × 40 mm without parts.
fn bare() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    outline_square(&mut s, 0, 0, 40);
    s
}

fn near(value: &Value, expected: f64) {
    let value = value.as_f64().unwrap_or_else(|| panic!("{value} is not a number"));
    assert!((value - expected).abs() <= expected.abs() * 1e-6 + 1e-9, "{value} is not {expected}");
}

/// A rectangular board with a cutout, two crossing tracks and a known stackup weighs what a hand calculation
/// gives. Copper that overlaps counts once.
#[test]
fn a_bare_board_weighs_its_laminate_and_copper() {
    let mut s = bare();
    thickness(&mut s, Some(35_000), Some(1_500_000), None);
    let layers = copper_layers(&s);
    let track = |s: &mut Session, points: [(i64, i64); 2]| {
        let points = points.map(|(x, y)| json!({"x_nm":x * MM,"y_nm":y * MM}));
        apply(s, ADD_TRACKS, json!({"layer":layers[0],"width_nm":MM,"points":points}));
    };
    track(&mut s, [(5, 10), (25, 10)]);
    track(&mut s, [(15, 5), (15, 15)]);
    outline_square(&mut s, 30, 30, 5);

    let mass = report(&mut s, json!({}));
    let board = &mass["bare_board"];
    // (1600 − 25) mm² × 1.5 mm × 1.85 mg/mm³.
    let laminate = 1_575. * 1.5 * 1.85;
    near(&board["laminate_mass_mg"]["value"], laminate);
    // Two round-ended strokes, less the square millimetre they share, × 0.035 mm × 8.96 mg/mm³.
    let area = 20. + 10. + std::f64::consts::PI * 0.5 - 1.;
    assert_eq!(board["copper"].as_array().unwrap().len(), 2);
    assert_eq!((&board["copper"][0]["layer"], &board["copper"][0]["thickness_nm"]), (&json!(layers[0]), &json!(35_000)));
    near(&board["copper"][0]["area_nm2"]["value"], area * 1e12);
    near(&board["copper"][0]["mass_mg"]["value"], area * 0.035 * 8.96);
    near(&board["copper"][1]["mass_mg"]["value"], 0.);
    near(&mass["total_mass_mg"], laminate + area * 0.035 * 8.96);
    assert_eq!((&mass["complete"], &mass["missing"], &mass["parts"]), (&json!(true), &json!([]), &json!([])));
    assert_eq!((&mass["version"], &mass["board"]), (&json!(REPORT_VERSION), &json!(view(&s).target.board)));

    // Another laminate density changes the laminate alone.
    let light = report(&mut s, json!({"laminate_density_kg_m3":1_420}));
    near(&light["bare_board"]["laminate_mass_mg"]["value"], laminate * 1.42 / 1.85);
    assert_eq!(light["bare_board"]["copper"], board["copper"]);
    for density in [json!(99), json!(10_001), json!("1850")] {
        assert!(s.execute(BOARD_MASS, &json!({"laminate_density_kg_m3":density})).is_err(), "{density}");
    }
}

/// Only copper on the board weighs: not a track inside a cutout or beside the board, and of one that
/// crosses the edge the part on the board.
#[test]
fn copper_off_the_board_weighs_nothing() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    thickness(&mut s, Some(35_000), Some(1_500_000), None);
    let layers = copper_layers(&s);
    for [(x1, y1), (x2, y2)] in [[(12, 25), (18, 25)], [(50, 10), (55, 10)], [(35, 10), (45, 10)], [(5, 30), (15, 30)]] {
        let points = [json!({"x_nm":x1 * MM,"y_nm":y1 * MM}), json!({"x_nm":x2 * MM,"y_nm":y2 * MM})];
        apply(&mut s, ADD_TRACKS, json!({"layer":layers[0],"width_nm":MM,"points":points}));
    }
    // Drawn after the tracks, as a track off the board is refused.
    outline_square(&mut s, 0, 0, 40);
    outline_square(&mut s, 10, 20, 15);

    let mass = report(&mut s, json!({}));
    // 5 mm of the track over the board edge and 5 mm of the one over the edge of the cutout, each with
    // one round end.
    let area = 2. * (5. + std::f64::consts::PI / 8.);
    near(&mass["bare_board"]["copper"][0]["area_nm2"]["value"], area * 1e12);
    near(&mass["bare_board"]["copper"][0]["mass_mg"]["value"], area * 0.035 * 8.96);
}

/// The finished thickness stands in for dielectrics without one. With neither, or with an unpoured
/// zone, the total is unknown and the reason says what to do.
#[test]
fn what_is_not_known_gives_its_reason() {
    let mut s = bare();
    thickness(&mut s, Some(35_000), None, Some(1_600_000));
    near(&report(&mut s, json!({}))["total_mass_mg"], 1_600. * 1.53 * 1.85);

    thickness(&mut s, Some(35_000), None, None);
    let mass = report(&mut s, json!({}));
    assert_eq!((&mass["total_mass_mg"], &mass["complete"]), (&Value::Null, &json!(false)));
    let reason = mass["bare_board"]["mass_mg"]["unavailable"].as_str().unwrap();
    assert!(reason.contains("dielectric layers in Board Setup"), "{reason}");

    thickness(&mut s, None, Some(1_500_000), None);
    let mass = report(&mut s, json!({}));
    let reason = mass["bare_board"]["copper"][0]["mass_mg"]["unavailable"].as_str().unwrap();
    assert!(reason.starts_with("Set the copper thickness of"), "{reason}");
    let nothing = [&mass["bare_board"]["copper"][0]["area_nm2"]["value"], &mass["parts_mass_mg"]].map(Value::to_string);
    assert_eq!(nothing, ["0.0", "0.0"], "no copper and no parts weigh nothing, without a sign");

    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    thickness(&mut s, Some(35_000), Some(1_500_000), None);
    let front = copper_layers(&s)[0];
    let net = s.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let corners = [(5, 5), (15, 5), (15, 15), (5, 15)].map(|(x, y)| json!({"x_nm":x * MM,"y_nm":y * MM}));
    apply(&mut s, ADD_ZONE, json!({"layer":front,"points":corners,"target":{"kind":"derived","anchor":net}}));
    let mass = report(&mut s, json!({}));
    let reason = mass["bare_board"]["copper"][0]["mass_mg"]["unavailable"].as_str().unwrap();
    assert!(reason.contains("Use Pour copper") && reason.ends_with("before estimating the mass."), "{reason}");
    assert_eq!(mass["total_mass_mg"], Value::Null);
}

/// Set the component fields and attributes of the fixture's part at `index`.
fn fields(s: &mut Session, index: usize, fields: Value, attributes: &[&str]) {
    let symbol = s.project().unwrap().symbols()[index].id();
    let mut flags = json!({"do_not_populate":false,"exclude_from_bom":false,"exclude_from_board":false,
        "exclude_from_simulation":false,"exclude_from_position_files":false});
    for attribute in attributes {
        flags[*attribute] = json!(true);
    }
    apply(s, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"metadata":{"fields":fields,"attributes":flags}}));
}

const FIELD_ID: &str = "00000000-0000-4000-8000-00000000a551";

fn typed(text: &str) -> Value {
    json!({FIELD_ID:{"name":"mass","value":text}})
}

/// Each fitted part gives its own mass. Parts without one are named and make the total incomplete.
/// Parts that are not fitted, not on the board or left out of the BOM without a mass do not count.
#[test]
fn parts_add_up_and_missing_ones_are_named() {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    thickness(&mut s, Some(35_000), Some(1_500_000), None);
    fields(&mut s, 0, typed("0.6 mg"), &[]);
    fields(&mut s, 1, typed("2 g"), &[]);
    let mass = report(&mut s, json!({}));
    let parts = mass["parts"].as_array().unwrap();
    assert_eq!(parts.iter().map(|part| part["reference"].as_str().unwrap()).collect::<Vec<_>>(), ["R1", "R2", "R3"]);
    assert_eq!((&parts[0]["mass_mg"]["value"], &parts[0]["source"]), (&json!(0.6), &json!("component")));
    assert_eq!((&parts[2]["mass_mg"]["unavailable"], &parts[2]["source"]), (&json!("No Mass field"), &Value::Null));
    near(&mass["parts_mass_mg"], 2_000.6);
    assert_eq!((&mass["missing"], &mass["complete"]), (&json!(["R3"]), &json!(false)));
    near(&mass["total_mass_mg"], mass["bare_board"]["mass_mg"]["value"].as_f64().unwrap() + 2_000.6);

    for attribute in ["do_not_populate", "exclude_from_board", "exclude_from_bom"] {
        fields(&mut s, 2, json!({}), &[attribute]);
        let mass = report(&mut s, json!({}));
        assert_eq!((&mass["complete"], mass["parts"].as_array().unwrap().len()), (&json!(true), 2), "{attribute}");
    }
    fields(&mut s, 2, typed("1 mg"), &["exclude_from_bom"]);
    near(&report(&mut s, json!({}))["parts_mass_mg"], 2_001.6);

    fields(&mut s, 2, typed("12"), &[]);
    let mass = report(&mut s, json!({}));
    assert_eq!(mass["parts"][2]["mass_mg"]["unavailable"], "Mass \"12\" needs a unit: kg, g, mg or µg");
    assert_eq!(mass["missing"], json!(["R3"]));
}

/// A variant counts the parts it fits, with its own mass for a part.
#[test]
fn a_variant_weighs_what_it_fits() {
    let mut s = routed_fixture();
    outline_square(&mut s, -5, -5, 40);
    thickness(&mut s, Some(35_000), Some(1_500_000), None);
    for (index, text) in ["1 mg", "20 mg", "300 mg"].into_iter().enumerate() {
        fields(&mut s, index, typed(text), &[]);
    }
    let parts = report(&mut s, json!({}))["parts"].clone();
    let id = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0001);
    apply(&mut s, CREATE_VARIANT, json!({"variant":id,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":id,"population":{parts[2]["component"].as_str().unwrap():false}}));
    let mass = report(&mut s, json!({"variant":id}));
    near(&mass["parts_mass_mg"], 21.);
    assert_eq!((&mass["variant"], &mass["complete"]), (&json!(id), &json!(true)));
    apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":id,"overrides":{parts[0]["component"].as_str().unwrap():{FIELD_ID:"5 mg"}}}));
    near(&report(&mut s, json!({"variant":id}))["parts_mass_mg"], 25.);
    near(&report(&mut s, json!({"variant":null}))["parts_mass_mg"], 321.);
    assert!(s.execute(BOARD_MASS, &json!({"variant":Uuid::from_u128(0x9999_0000_0000_4000_8000_0000_0000_0001)})).is_err());
}

#[test]
fn masses_are_read_with_their_unit() {
    for (text, mg) in
        [("12 mg", 12.), ("12mg", 12.), (" 0.5 g ", 500.), ("1.2kg", 1.2e6), ("350 µg", 0.35), ("350 μg", 0.35), ("350 ug", 0.35), ("0 g", 0.)]
    {
        assert!(parse_mg(text).is_ok_and(|read| (read - mg).abs() < 1e-9), "{text}");
    }
    for text in ["", "g", "12", "-1 g", "1e3 g", "inf g", "nan g", "1.2.3 g", "1,5 g", "about 2 g", "1 lb", "101 kg"] {
        assert!(parse_mg(text).is_err(), "{text}");
    }
}
