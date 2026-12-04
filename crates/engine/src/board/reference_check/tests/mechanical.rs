//! Exercise actual non-plated openings separately from the plated-bore path.
use super::{edit, strip_fixture, strip_geometry, view};
use crate::{
    ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL, SET_FOOTPRINT_TRANSFORM, Session,
    board::{
        definition::{CircularNpth, FootprintDefinition, NPTH_FORMAT, USER_ARTWORK_FORMAT, basic_components, write_saved},
        slot::MechanicalSlot,
        view::CopperLayers,
    },
    schematic::Point,
};
use serde_json::json;

/// Load a validated native SMD package, accept its schematic component, and place it.
fn place_opening(s: &mut Session, definition: &FootprintDefinition, x_nm: i64, y_nm: i64) -> String {
    let board = view(s).target.board;
    let manifest =
        json!({"format":crate::library::LIBRARY_FORMAT,"id":definition.library,"name":"Reference NPTH fixture","license":definition.license});
    let native = String::from_utf8(write_saved(definition).unwrap()).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":definition.library,"documents":{"library.json":manifest.to_string(),"footprints/resistor-0402.json":native}}),
    )
    .unwrap();
    edit(s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":127_000_000,"y_nm":0}));
    let component = format!("component-{}", s.project().unwrap().symbols().last().unwrap().component);
    edit(
        s,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":definition.library,"definition":definition.id,"definition_revision":definition.revision,
            "mapping":{"1":"1","2":"2"}}),
    );
    let plan = s.execute("pcb.preview_update", &json!({"board":board,"expected_revision":s.revision()})).unwrap();
    edit(s, "pcb.apply_update", json!({"board":board,"plan_token":plan["board_update_preview"]["plan_token"]}));
    edit(s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x_nm,"y_nm":y_nm}));
    view(s).footprints().find(|footprint| footprint.component == component).unwrap().id
}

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
    let footprint = place_opening(&mut s, &definition, 3_350_000, 14_000_000);
    let placement = view(&s).footprints().find(|item| item.id == footprint).unwrap();
    assert_eq!(placement.non_plated_holes.len(), 1);
    assert!(placement.pads.iter().all(|pad| {
        pad.drill_nm.is_none() && matches!(&pad.copper_layers, Some(CopperLayers::Resolved { layers: physical, .. }) if physical == &[layers[0]])
    }));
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

/// A through slot rotates with its footprint, not with the copper layer carrying its pads.
/// Compare its clipped projection with an analytic area and independently specified drill text.
#[test]
fn finished_npth_slot_tracks_back_side_rotation_at_fixed_center() {
    use crate::persistence::encode_documents;

    let (mut s, layers, nets, signal, _) = strip_fixture();
    let board = view(&s).target.board;
    let pristine = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(pristine["state"], "covered");
    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.library = "reference-slot-fixture".into();
    definition.mechanical_slots.push(MechanicalSlot {
        center: Point { x_nm: 3_000_000, y_nm: 3_000_000 },
        width_nm: 180_000,
        length_nm: 900_000,
        rotation_mdeg: 0,
        mounting_mask: false,
        opposite_mask: false,
    });
    let footprint = place_opening(&mut s, &definition, 1_060_000, 1_450_000);
    // Raw metric XNC coordinates are relative to board zero and reverse board Y. Decode
    // neither the projection nor the CAM expectation using the production slot transform.
    let fabrication = |s: &Session| {
        view(s).fabrication().unwrap().files.into_iter().map(|file| (file.name, file.contents)).collect::<std::collections::BTreeMap<_, _>>()
    };
    let drill = |files: &std::collections::BTreeMap<String, String>, route: &str| {
        let hits = files.iter().find(|(name, _)| name.ends_with("-NPTH.drl")).unwrap().1;
        assert!(hits.contains("TF.FileFunction,NonPlated,1,4,NPTH"), "{hits}");
        assert!(hits.contains("\nT1C0.180\n"), "{hits}");
        assert_eq!(hits.matches("M15\nG01").count(), 1, "{hits}");
        assert!(hits.contains(route), "{hits}");
        assert!(files.iter().filter(|(name, _)| name.ends_with("-PTH.drl")).all(|(_, file)| !file.contains("M15")));
    };
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    let files = fabrication(&s);
    drill(&files, "T1\nG00X3.700Y-4.450\nM15\nG01X4.420Y-4.450\nM16\nG05\n");
    // The horizontal slot clears the projection by 235 µm, its strip by 110 µm,
    // and the nearby 1.700 mm square and round header lands by at least 21 µm.
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0]), pristine);

    // Mirror X then rotate +90° on the back; local (+3,+3) maps back to (+3,+3).
    // Both the footprint origin and the center of the slot stay fixed.
    edit(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"board":board,"footprint":footprint,"side":"back","rotation":90,"x_nm":1_060_000,"y_nm":1_450_000}));
    let placement = view(&s).footprints().find(|item| item.id == footprint).unwrap();
    assert!(placement.pads.iter().all(|pad| {
        pad.drill_nm.is_none() && matches!(&pad.copper_layers, Some(CopperLayers::Resolved { layers: physical, .. }) if physical == &[layers[3]])
    }));
    let vertical = fabrication(&s);
    drill(&vertical, "T1\nG00X4.060Y-4.090\nM15\nG01X4.060Y-4.810\nM16\nG05\n");
    for suffix in ["-Inner_1.gbr", "-Inner_2.gbr", "-Outline.gbr", "-PTH.drl"] {
        let (name, text) = files.iter().find(|(name, _)| name.ends_with(suffix)).expect(suffix);
        assert_eq!(&vertical[name], text, "the raw artwork or plated tools changed: {name}");
    }

    let report = strip_geometry(&mut s, signal, layers[1], nets[0]);
    assert_eq!(report["state"], "uncovered", "{report}");
    let findings = report["findings"].as_array().unwrap();
    let cuts: Vec<_> = findings.iter().filter(|f| f["kind"] == "drill_opening").collect();
    let [cut] = cuts.as_slice() else { panic!("one physical slot witness: {report}") };
    assert_eq!(cut["object"], format!("{footprint}:np_slot:1"));
    // The y=4.125 mm projection edge cuts the straight section 35 µm from the
    // entering cap center (y=4.090 mm). Exactly a half disk and one rectangle survive.
    let area = std::f64::consts::PI / 2. * 90_000_f64.powi(2) + 35_000. * 180_000.;
    assert!((cut["area_nm2"].as_f64().unwrap() - area).abs() < 5_000., "{cut}");
    for (actual, exact) in cut["bounds_nm"].as_array().unwrap().iter().zip([3_970_000., 4_000_000., 4_150_000., 4_125_000.]) {
        assert!((actual.as_f64().unwrap() - exact).abs() <= 1., "{cut}");
    }
    assert!(findings.iter().any(|f| f["kind"] == "missing_expected" && f["bounds_nm"] == cut["bounds_nm"]));

    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(strip_geometry(&mut s, signal, layers[1], nets[0]), pristine);
    assert_eq!(fabrication(&s), files);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
}
