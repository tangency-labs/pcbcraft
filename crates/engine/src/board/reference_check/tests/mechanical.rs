//! Exercise actual non-plated openings separately from the plated-bore path.
use super::{edit, strip_fixture, strip_geometry, view};
use crate::{
    ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL, SET_FOOTPRINT_TRANSFORM,
    board::{
        definition::{CircularNpth, NPTH_FORMAT, basic_components, write_saved},
        view::CopperLayers,
    },
    schematic::Point,
};
use serde_json::json;

/// The same through hole can be irrelevant, invalidate inherited ownership outside the
/// projection, or cut a directly witnessed opening. The mounting lands stay off the inner layer.
#[test]
fn finished_npth_cuts_or_invalidates_only_where_it_reaches() {
    let (mut s, layers, nets, signal, strip) = strip_fixture();
    let board = view(&s).target.board;
    let covered = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(covered["state"], "covered");

    // Publish an ordinary native SMD package with one separate, unmachined through hole.
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = NPTH_FORMAT.into();
    definition.library = "reference-npth-fixture".into();
    definition.non_plated_holes.push(CircularNpth { center: Point { x_nm: 0, y_nm: 2_000_000 }, diameter_nm: 180_000, machining: Vec::new() });
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Reference NPTH fixture","license":definition.license});
    let native = String::from_utf8(write_saved(&definition).unwrap()).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"reference-npth-fixture","documents":{"library.json":manifest.to_string(),"footprints/resistor-0402.json":native}}),
    )
    .unwrap();
    edit(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":127_000_000,"y_nm":0}));
    let component = format!("component-{}", s.project().unwrap().symbols().last().unwrap().component);
    edit(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,
            "mapping":{"1":"1","2":"2"}}),
    );
    let plan = s.execute("pcb.preview_update", &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    edit(&mut s, "pcb.apply_update", json!({"board":board,"plan_token":plan["board_update_preview"]["plan_token"]}));
    edit(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":3_350_000,"y_nm":14_000_000}));
    let placement = view(&s).footprints().find(|footprint| footprint.component == component).unwrap();
    assert_eq!(placement.non_plated_holes.len(), 1);
    assert!(placement.pads.iter().all(|pad| {
        pad.drill_nm.is_none() && matches!(&pad.copper_layers, Some(CopperLayers::Resolved { layers: physical, .. }) if physical == &[layers[0]])
    }));
    let footprint = placement.id;
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0]), covered);

    let move_footprint = |s: &mut crate::Session, x_nm| {
        edit(s, SET_FOOTPRINT_TRANSFORM, json!({"board":board,"footprint":footprint,"x_nm":x_nm,"y_nm":2_000_000,"rotation":0}));
    };
    // The cut spans x=3.260–3.440 mm: past the seeding pad's bore at x<=3.230 mm,
    // and short of the projection's x>=3.475 mm. It still reaches the inherited strip.
    move_footprint(&mut s, 3_350_000);
    let remote = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(remote["state"], "uncovered", "{remote}");
    let findings = remote["findings"].as_array().unwrap();
    assert!(findings.iter().any(|f| f["kind"] == "unresolved_copper" && f["object"] == json!(strip)), "{remote}");
    assert!(!findings.iter().any(|f| f["kind"] == "drill_opening" || f["kind"] == "wrong_net_copper"), "{remote}");

    // The same disk now fits inside the projected capsule and records its own measured deficit.
    move_footprint(&mut s, 3_900_000);
    let direct = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(direct["state"], "uncovered", "{direct}");
    let findings = direct["findings"].as_array().unwrap();
    let opening = findings.iter().find(|f| f["kind"] == "drill_opening").unwrap();
    assert_eq!(opening["object"], format!("{footprint}:npth:1"));
    let area = std::f64::consts::PI * 90_000_f64.powi(2);
    assert!((opening["area_nm2"].as_f64().unwrap() - area).abs() < 5_000., "{opening}");
    assert!(findings.iter().any(|f| f["kind"] == "missing_expected" && f["bounds_nm"] == opening["bounds_nm"]));
}
