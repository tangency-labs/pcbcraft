//! The fabrication check window: profiles side by side, results per limit and jumping to a place.
use super::{
    assembly_export::{live_click, live_harness},
    *,
};
use pcbcraft_engine::{board::fabrication_profile::FabricationProfile, persistence::encode_documents};

/// A profile that allows tracks from `track_nm` and plated holes from 0.25 mm.
fn profile(id: u128, name: &str, track_nm: i64) -> FabricationProfile {
    let document = json!({"format":"pcbcraft-fabrication-profile/1","id":uuid::Uuid::from_u128(id),"revision":1,"name":name,
        "version_date":"2026-12-13","provenance":{"document":"Synthetic capability table"},"units":{"length":"nm","ratio":"1"},
        "constraints":{"copper":{"min_trace_width_nm":track_nm},"holes":{"min_finished_plated_hole_nm":250_000}}});
    FabricationProfile::decode(&serde_json::to_vec(&document).unwrap()).unwrap()
}

/// Draw frames until the shown profile's check has finished, and return its outcome.
fn finished(h: &mut Harness<'_, PcbApp>) -> String {
    for _ in 0..500 {
        h.step();
        match h.state().fabrication_check_outcome() {
            Some(outcome) if outcome != "checking" => {
                h.run();
                return outcome;
            }
            _ => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    panic!("the check did not finish");
}

/// Two profiles give different results for one board. A click on a place selects and frames it,
/// reopening the window keeps the profiles, and nothing is edited.
#[test]
fn profiles_are_compared_and_places_are_shown() {
    let mut h = live_harness();
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let layer = h.state().session.project().unwrap().board_setup().unwrap().copper_stack().next().unwrap().layer;
    let points = json!([{"x_nm":30_000_000,"y_nm":0},{"x_nm":40_000_000,"y_nm":0}]);
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":points,"expected_revision":revision + 1}));
    assert_eq!(h.state().message, None);
    let track = h.state().session.project().unwrap().boards().next().unwrap().tracks()[0].id;
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Fab Check");
    assert_eq!(h.state().fabrication_check_outcome(), None, "no profile is open yet");

    h.state_mut().adopt_fabrication_profile(profile(1, "Fine", 90_000));
    assert_eq!(finished(&mut h), "fits");
    h.state_mut().adopt_fabrication_profile(profile(2, "Standard", 127_000));
    assert_eq!(finished(&mut h), "1 place outside its limits");
    live_click(&mut h, "dialog:fabrication_check:close");
    assert!(matches!(h.state().dialog, Dialog::None));

    live_click(&mut h, "toolbar:Reports:Fab Check");
    assert_eq!(finished(&mut h), "fits", "both profiles are still open, the first one shown");
    live_click(&mut h, "dialog:fabrication_check:remove");
    assert_eq!(finished(&mut h), "1 place outside its limits");
    live_click(&mut h, "dialog:fabrication_check:place:0");
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    let selected: Vec<_> = h.state().views.active.board.tracks.selected.iter().copied().collect();
    assert_eq!(selected, [track]);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}
