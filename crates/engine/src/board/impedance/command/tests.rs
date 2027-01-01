//! `pcb.estimate_impedance` through the shared command path. The stackup, materials and mask
//! enter through `pcb.set_board_setup` and the copper through `pcb.add_tracks`; every material
//! value here is synthetic test data, not a supplier's.

use super::ESTIMATE_IMPEDANCE;
use crate::{
    ADD_TRACKS, CONNECT_PINS, CommandError, INITIALIZE_BOARD_SETUP, PLACE_SYMBOL, SET_BOARD_SETUP, Session,
    board::{
        impedance::CALCULATE_IMPEDANCE,
        setup::LayerPurpose,
        zones::{ADD_ZONE, Hatch, Options},
    },
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Supply a fresh revision through the public command path.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// A four-layer board: 18 ± 2 µm copper, 200 ± 10 µm outer dielectrics and a 1 mm core. The
/// front prepreg pins a material with one Dk report (4.2 at 1 GHz) and carries a 20 µm Dk 3.8
/// mask; the back prepreg pins a material whose two reports disagree and has no mask.
fn fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    let source = json!({"document":"Synthetic impedance test values","locator":"impedance/command/tests.rs"});
    let single = json!({"id":Uuid::from_u128(101),"revision":1});
    let split = json!({"id":Uuid::from_u128(102),"revision":1});
    setup["materials"] = json!([
        {"id":single["id"],"revision":1,"name":"Synthetic prepreg A","dielectric":[
            {"dk_millionths":4_200_000,"frequency_hz":1_000_000_000,"basis":"typical","source":source}]},
        {"id":split["id"],"revision":1,"name":"Synthetic prepreg B","dielectric":[
            {"dk_millionths":4_000_000,"frequency_hz":1_000_000_000,"basis":"typical","source":source},
            {"dk_millionths":3_900_000,"frequency_hz":10_000_000_000_u64,"basis":"typical","source":source}]}
    ]);
    let strata = setup["stackup"]["strata"].as_array_mut().unwrap();
    for (index, stratum) in strata.iter_mut().enumerate() {
        if index % 2 == 0 {
            stratum["thickness_nm"] = json!(18_000);
            stratum["thickness_tolerance_nm"] = json!(2_000);
        } else {
            stratum["thickness_nm"] = json!(if index == 3 { 1_000_000 } else { 200_000 });
        }
    }
    strata[1]["thickness_tolerance_nm"] = json!(10_000);
    strata[1]["construction"] = json!({"kind":"prepreg","plies":[{"id":Uuid::from_u128(201),"material":single}]});
    strata[5]["construction"] = json!({"kind":"prepreg","plies":[{"id":Uuid::from_u128(202),"material":split}]});
    setup["stackup"]["front_solder_mask"] = json!({"thickness_nm":20_000,"dk_millionths":3_800_000});
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":setup}));
    s
}

/// Copper layer IDs in physical order, front first.
fn copper(s: &Session) -> Vec<Uuid> {
    let project = s.project().unwrap();
    let setup = project.board_setup().unwrap();
    let ids: Vec<Uuid> = setup.copper_stack().map(|facts| facts.layer).collect();
    assert!(ids.iter().all(|id| setup.layers().iter().any(|layer| layer.id == *id && layer.purpose == LayerPurpose::Copper)));
    ids
}

/// Add one straight track and return its ID.
fn track(s: &mut Session, layer: Uuid, width_nm: i64) -> Uuid {
    let before: Vec<Uuid> = s.project().unwrap().boards().next().unwrap().tracks().iter().map(|track| track.id).collect();
    apply(s, ADD_TRACKS, json!({"layer":layer,"width_nm":width_nm,"points":[{"x_nm":0,"y_nm":40_000_000},{"x_nm":10_000_000,"y_nm":40_000_000}]}));
    let tracks = s.project().unwrap().boards().next().unwrap().tracks();
    tracks.iter().map(|track| track.id).find(|id| !before.contains(id)).unwrap()
}

/// Run the estimate and return its `impedance` report.
fn estimate(s: &mut Session, params: Value) -> Result<Value, CommandError> {
    s.execute(ESTIMATE_IMPEDANCE, &params).map(|reply| reply["impedance"].clone())
}

/// Read a report number.
fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or_else(|| panic!("not a number: {value}"))
}

/// A front track takes its width from the track and everything else from the stackup: the
/// prepreg's height and tolerance, the pinned material's single Dk report, the copper and the
/// mask by the stated rule. The values follow the published formula (49.70 Ω, spread 47.97 to
/// 51.39 Ω over the stated tolerances). The read changes nothing.
#[test]
fn estimates_a_front_track_from_the_stackup_and_mask() {
    let mut s = fixture();
    let front = copper(&s)[0];
    let id = track(&mut s, front, 360_000);
    let revision = s.revision();
    let before = s.snapshot().unwrap();
    let report = estimate(&mut s, json!({"track":id})).unwrap();
    assert_eq!(report["status"], "estimated", "{}", report["reasons"]);
    assert_eq!((report["side"].clone(), report["track"].clone()), (json!("front"), json!(id)));
    let inputs = &report["inputs"];
    assert_eq!(report["width_nm"], json!({"value":360_000,"source":"track"}));
    assert_eq!((inputs["height_nm"]["value"].clone(), inputs["height_nm"]["tolerance_nm"].clone()), (json!(200_000), json!(10_000)));
    assert_eq!(inputs["height_nm"]["source"], "stackup");
    assert_eq!(inputs["substrate_dk"]["source"], "stackup");
    assert_eq!(inputs["substrate_dk"]["dk_millionths"], 4_200_000);
    assert_eq!(inputs["substrate_dk"]["material"]["id"], json!(Uuid::from_u128(101)));
    assert_eq!(inputs["substrate_dk"]["frequency_hz"], 1_000_000_000);
    assert_eq!(
        (inputs["copper_thickness_nm"]["value"].clone(), inputs["copper_thickness_nm"]["tolerance_nm"].clone()),
        (json!(18_000), json!(2_000))
    );
    assert_eq!(inputs["cover"]["source"], "stackup_mask");
    assert_eq!(inputs["cover"]["rule"], "recorded_mask_thickness_as_cover_over_copper");
    assert_eq!((inputs["cover"]["thickness_nm"].clone(), inputs["cover"]["dk_millionths"].clone()), (json!(20_000), json!(3_800_000)));
    assert_eq!(report["method"]["name"], "hammerstad_jensen_1980_coated_v1");
    assert_eq!(report["method"]["topology"], "coated_microstrip");
    let z0 = number(&report["estimate"]["z0_ohms"]);
    assert!((z0 - 49.698_936).abs() < 1e-4, "{z0}");
    let effective = number(&report["estimate"]["effective_dk"]);
    assert!((effective - 3.325_807).abs() < 1e-4, "{effective}");
    assert!((number(&report["estimate"]["delay_ps_per_mm"]) - effective.sqrt() * 3.335_641).abs() < 1e-5);
    let spread = &report["tolerance_spread"];
    assert_eq!(spread["status"], "estimated");
    assert_eq!(spread["applied"], json!(["height_nm", "copper_thickness_nm"]));
    assert!((number(&spread["low"]["z0_ohms"]) - 47.969_824).abs() < 1e-4);
    assert!((number(&spread["high"]["z0_ohms"]) - 51.391_493).abs() < 1e-4);
    assert_eq!(report["interval_ohms"], Value::Null);
    assert_eq!(report["band"], Value::Null);
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A band is compared only against an interval qualified by the caller's explicit bound:
/// without one the decision is withheld with a reason, separately from too_close_to_call.
/// With 2% the interval is 47.03 to 52.44 Ω.
#[test]
fn band_decision_needs_an_explicit_error_bound() {
    let mut s = fixture();
    let base = json!({"side":"front","width_nm":360_000});
    let with = |band: (u64, u64), bound: Option<u32>| {
        let mut params = base.clone();
        params["target"] = json!({"min_milliohm":band.0,"max_milliohm":band.1});
        if let Some(bound) = bound {
            params["error_bound_millionths"] = json!(bound);
        }
        params
    };
    let unqualified = estimate(&mut s, with((45_000, 55_000), None)).unwrap();
    assert_eq!(unqualified["status"], "estimated");
    assert_eq!(unqualified["band"]["decision"], Value::Null);
    assert!(unqualified["band"]["reason"].as_str().unwrap().contains("error_bound_millionths"));
    assert_eq!(unqualified["interval_ohms"], Value::Null);
    for (band, decision) in [((45_000, 55_000), "keep"), ((56_000, 60_000), "change"), ((50_000, 55_000), "too_close_to_call")] {
        let report = estimate(&mut s, with(band, Some(20_000))).unwrap();
        assert_eq!(report["band"]["decision"], decision, "{band:?}");
        let interval = report["interval_ohms"].as_array().unwrap();
        assert!((number(&interval[0]) - 47.029_239).abs() < 1e-4 && (number(&interval[1]) - 52.440_299).abs() < 1e-4, "{interval:?}");
    }
}

/// The request's cover replaces the mask, `none` estimates an uncoated trace, and covering
/// lowers the impedance.
#[test]
fn request_cover_overrides_the_stackup_mask() {
    let mut s = fixture();
    let masked = estimate(&mut s, json!({"side":"front","width_nm":360_000})).unwrap();
    let bare = estimate(&mut s, json!({"side":"front","width_nm":360_000,"cover":"none"})).unwrap();
    assert_eq!(bare["inputs"]["cover"]["source"], "none");
    assert_eq!(bare["method"]["topology"], "surface_microstrip");
    assert!((number(&bare["estimate"]["z0_ohms"]) - 51.420_842).abs() < 1e-4);
    let thick = estimate(&mut s, json!({"side":"front","width_nm":360_000,"cover":{"thickness_nm":40_000,"dk_millionths":3_800_000}})).unwrap();
    assert_eq!(thick["inputs"]["cover"]["source"], "request");
    let z = |report: &Value| number(&report["estimate"]["z0_ohms"]);
    assert!(z(&thick) < z(&masked) && z(&masked) < z(&bare));
}

/// Unknown inputs and unsupported sections are statuses with reasons and no impedance: the back
/// has no recorded mask and an ambiguous Dk, an inner layer is stripline, and a narrow trace is
/// outside the validated w/h. Request overrides complete the back section.
#[test]
fn reports_missing_inputs_and_unsupported_sections() {
    let mut s = fixture();
    let back = estimate(&mut s, json!({"side":"back","width_nm":360_000})).unwrap();
    assert_eq!(back["status"], "missing_input");
    let reasons = back["reasons"].to_string();
    assert!(reasons.contains("back solder mask is not recorded") && reasons.contains("different values"), "{reasons}");
    assert_eq!(back["inputs"]["substrate_dk"]["source"], "unknown");
    assert!(back.get("estimate").is_none());
    let completed = estimate(&mut s, json!({"side":"back","width_nm":360_000,"section":{"dk_millionths":4_000_000},"cover":"none"})).unwrap();
    assert_eq!(completed["status"], "estimated", "{}", completed["reasons"]);
    assert_eq!(completed["inputs"]["substrate_dk"]["source"], "request");
    assert!((number(&completed["estimate"]["z0_ohms"]) - 52.532_138).abs() < 1e-4);

    let inner = copper(&s)[1];
    let id = track(&mut s, inner, 200_000);
    let report = estimate(&mut s, json!({"track":id})).unwrap();
    assert_eq!(report["status"], "unsupported");
    assert!(report["reasons"][0].as_str().unwrap().contains("stripline"));
    assert_eq!(report["band"], Value::Null, "no target, no band");

    let narrow = estimate(
        &mut s,
        json!({"side":"front","width_nm":150_000,"target":{"min_milliohm":45_000,"max_milliohm":55_000},"error_bound_millionths":20_000}),
    )
    .unwrap();
    assert_eq!(narrow["status"], "unsupported");
    assert!(narrow["reasons"][0].as_str().unwrap().starts_with("w/h = 0.750"), "{}", narrow["reasons"]);
    assert!(narrow.get("estimate").is_none());
    assert_eq!(narrow["band"]["decision"], Value::Null);
}

/// A target on an inner-layer track gets the same undecided band as any other unsupported
/// section, with or without an error bound: the target echoed, a null decision and a reason,
/// and still no impedance.
#[test]
fn inner_layer_target_gets_the_undecided_band() {
    let mut s = fixture();
    let inner = copper(&s)[1];
    let id = track(&mut s, inner, 200_000);
    let target = json!({"min_milliohm":45_000,"max_milliohm":55_000});
    let narrow = estimate(&mut s, json!({"side":"front","width_nm":150_000,"target":target})).unwrap();
    assert_eq!(narrow["status"], "unsupported");
    for params in [json!({"track":id,"target":target}), json!({"track":id,"target":target,"error_bound_millionths":20_000})] {
        let report = estimate(&mut s, params).unwrap();
        assert_eq!(report["status"], "unsupported");
        assert!(report["reasons"][0].as_str().unwrap().contains("stripline"), "{}", report["reasons"]);
        assert!(report.get("estimate").is_none());
        assert_eq!(report["band"]["target"], target);
        assert_eq!(report["band"]["decision"], Value::Null);
        assert!(report["band"]["reason"].as_str().is_some_and(|reason| !reason.is_empty()), "{}", report["band"]);
        assert_eq!(report["band"], narrow["band"], "the same shape as other unsupported sections");
    }
}

/// A hatched plane below the trace is not the unbroken plane the method needs, so there is no
/// impedance. A track beside the hatched zone, and an undrawn trace while a solid zone remains,
/// are still estimated. The calculation command agrees for the undrawn trace.
#[test]
fn a_hatched_plane_below_the_trace_is_unsupported() {
    let (mut s, layers, target) = zone_fixture();
    let track = track(&mut s, layers[0], 360_000);
    let zone = |s: &mut Session, left: i64, options: Options| {
        let points: Vec<Value> =
            [(left, 35), (left + 20, 35), (left + 20, 45), (left, 45)].map(|(x, y)| json!({"x_nm":x*1_000_000,"y_nm":y*1_000_000})).into();
        apply(s, ADD_ZONE, json!({"layer":layers[1],"target":target,"points":points,"options":options}));
    };
    let hatched = Options { hatch: Some(Hatch { line_width_nm: 250_000, gap_nm: 500_000, angle_mdeg: 0 }), ..Options::default() };
    let undrawn = json!({"side":"front","width_nm":360_000});
    let calculate_with = |s: &mut Session, selector: Value| {
        let params = json!({"signal_layer":layers[0],"reference_layers":[layers[1]],"topology":"surface_microstrip",
            "mode":"forward","width_nm":360_000,"selector":selector});
        s.execute(CALCULATE_IMPEDANCE, &params).unwrap()["impedance"].clone()
    };
    let calculate = |s: &mut Session| calculate_with(s, json!({"report_index":0}));
    zone(&mut s, 50, hatched.clone());
    assert_eq!(estimate(&mut s, json!({"track":track})).unwrap()["status"], "estimated", "the zone is elsewhere");
    assert_eq!(estimate(&mut s, undrawn.clone()).unwrap()["status"], "unsupported", "the layer has only hatched copper");
    let refused = calculate(&mut s);
    assert_eq!(refused["status"], "unsupported");
    assert!(refused["reasons"][0].as_str().unwrap().contains("hatched") && refused.get("estimate").is_none(), "{refused}");
    assert!(refused.get("cross_section").is_none(), "another width of the section would be estimated: {refused}");
    let incomplete = calculate_with(&mut s, json!({}));
    assert_eq!(incomplete["status"], "unsupported", "no missing input would help over hatched copper: {incomplete}");
    assert_eq!((&incomplete["reasons"], &incomplete["method"]), (&refused["reasons"], &refused["method"]));
    zone(&mut s, 80, Options::default());
    assert_eq!(calculate_with(&mut s, json!({}))["status"], "missing_input", "the Dk report is not chosen");
    let undrawn = estimate(&mut s, undrawn).unwrap();
    assert_eq!(undrawn["status"], "estimated");
    let calculated = calculate(&mut s);
    assert_eq!(calculated["estimate"]["z0_ohms"], undrawn["estimate"]["z0_ohms"]);
    assert!(calculated.get("cross_section").is_some());
    zone(&mut s, 5, hatched);
    let target = json!({"min_milliohm":45_000,"max_milliohm":55_000});
    let report = estimate(&mut s, json!({"track":track,"target":target,"error_bound_millionths":20_000})).unwrap();
    assert_eq!(report["status"], "unsupported");
    assert!(report["reasons"][0].as_str().unwrap().contains("hatched"), "{}", report["reasons"]);
    assert!(report.get("estimate").is_none());
    assert_eq!(report["band"]["decision"], Value::Null);
}

/// A board with one net and its copper layers, and the zone target for that net.
fn zone_fixture() -> (Session, Vec<Uuid>, Value) {
    let mut s = fixture();
    for x in 0..2 {
        apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x*25_400_000,"y_nm":0}));
    }
    let pins: Vec<Value> = s.project().unwrap().symbols().iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect();
    apply(&mut s, CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
    let layers = copper(&s);
    let project = s.project().unwrap();
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":project.net_registry.records[0].id});
    (s, layers, target)
}

/// A track whose ends both lie in cutouts of a hatched zone still crosses the hatched copper
/// between them, so it is unsupported.
#[test]
fn a_track_between_cutouts_of_a_hatched_plane_is_unsupported() {
    let (mut s, layers, target) = zone_fixture();
    let track = track(&mut s, layers[0], 360_000);
    let mm = |x: i64, y: i64| json!({"x_nm":x*1_000_000,"y_nm":y*1_000_000});
    let points = [mm(-5, 30), mm(15, 30), mm(15, 50), mm(-5, 50)];
    let holes = [[mm(-1, 39), mm(1, 39), mm(1, 41), mm(-1, 41)], [mm(9, 39), mm(11, 39), mm(11, 41), mm(9, 41)]];
    let options = Options { hatch: Some(Hatch { line_width_nm: 250_000, gap_nm: 500_000, angle_mdeg: 0 }), ..Options::default() };
    apply(&mut s, ADD_ZONE, json!({"layer":layers[1],"target":target,"points":points,"holes":holes,"options":options}));
    let report = estimate(&mut s, json!({"track":track})).unwrap();
    assert_eq!(report["status"], "unsupported", "{report}");
}

/// Malformed requests are refused before any estimate.
#[test]
fn refuses_malformed_requests() {
    let mut s = fixture();
    let front = copper(&s)[0];
    let id = track(&mut s, front, 360_000);
    for params in [
        json!({"track":id,"side":"front"}),
        json!({"side":"front"}),
        json!({"width_nm":360_000}),
        json!({"side":"front","width_nm":360_000,"cover":{"thickness_nm":0,"dk_millionths":3_800_000}}),
        json!({"side":"front","width_nm":360_000,"cover":"bare"}),
        json!({"side":"front","width_nm":360_000,"section":{}}),
        json!({"side":"front","width_nm":360_000,"section":{"height_nm":null,"dk_millionths":4_200_000}}),
        json!({"side":"front","width_nm":360_000,"section":{"dk_millionths":null,"height_nm":200_000}}),
        json!({"side":"front","width_nm":360_000,"section":{"copper_thickness_nm":null,"height_nm":200_000}}),
        json!({"side":"front","width_nm":360_000,"target":{"min_milliohm":55_000,"max_milliohm":45_000}}),
        json!({"side":"front","width_nm":360_000,"error_bound_millionths":0}),
    ] {
        assert!(matches!(estimate(&mut s, params.clone()), Err(CommandError::InvalidParams(_))), "{params}");
    }
    assert!(matches!(estimate(&mut s, json!({"track":Uuid::from_u128(9)})), Err(CommandError::NotFound(_))));
}

/// `target`, `section` and the object form of `cover` take named fields only: positional
/// arrays that serde would otherwise read into the same structs are refused, and the string
/// cover `none` stays valid.
#[test]
fn refuses_positional_arrays_for_named_objects() {
    let mut s = fixture();
    for params in [
        json!({"side":"front","width_nm":360_000,"target":[45_000,55_000]}),
        json!({"side":"front","width_nm":360_000,"section":[200_000,4_200_000,18_000]}),
        json!({"side":"front","width_nm":360_000,"cover":[20_000,3_800_000]}),
    ] {
        assert!(matches!(estimate(&mut s, params.clone()), Err(CommandError::InvalidParams(_))), "{params}");
    }
    let bare = estimate(&mut s, json!({"side":"front","width_nm":360_000,"cover":"none"})).unwrap();
    assert_eq!(bare["inputs"]["cover"]["source"], "none");
}
