//! Dialogs with a fixed action footer: the primary action is rightmost and every action stays
//! inside a window shorter than the dialog.
use super::*;
use pcbcraft_engine::{ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR};

/// A PCB Layout window with a net, a fabrication setup and an outline, so every board dialog
/// can open.
fn board<'a>(size: egui::Vec2) -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let run = |h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(command, &params);
        assert_eq!(h.state().message, None);
    };
    for x in [0, 25_400_000] {
        run(&mut h, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    run(&mut h, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    run(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let outline = h.state().session.project().unwrap().board_setup().unwrap().layers().iter().find(|layer| layer.name == "Board Outline").unwrap().id;
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":40_000_000,"y_nm":0},{"x_nm":40_000_000,"y_nm":20_000_000},{"x_nm":0,"y_nm":20_000_000}]);
    run(&mut h, ADD_DRAWING, json!({"layer":outline,"points":points,"closed":true}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.set_size(size);
    h.run();
    h
}

/// Open the Chamfer dialog for the board's outline.
fn begin_corners(app: &mut PcbApp) {
    let source = app.views.active.input(&app.session).unwrap();
    let drawing = app.session.project().unwrap().boards().next().unwrap().drawings()[0].id;
    app.begin_outline_corners(crate::board_outline_corners::OpenRequest {
        style: pcbcraft_engine::board::drawing::CornerStyle::Chamfer,
        source,
        drawing,
        corners: None,
    });
}

/// Where the visible button `label` is drawn.
fn button(h: &Harness<'_, PcbApp>, label: &str) -> egui::Rect {
    h.get_by_role_and_label(egui::accesskit::Role::Button, label).rect()
}

/// Each dialog keeps its actions in one row on the right, primary action last, and inside a
/// window that is too short for the whole form. Dismissing it edits nothing.
#[test]
fn board_dialogs_keep_their_actions_in_a_right_aligned_footer() {
    type Open = fn(&mut PcbApp);
    let dialogs: [(&str, Open, &str, &str); 5] = [
        ("New Zone", PcbApp::begin_zone, "Cancel", "Draw"),
        ("New QR Code", PcbApp::begin_code, "Cancel", "Place"),
        ("Chamfer Outline Corners", begin_corners, "Cancel", "Apply"),
        ("Board statistics", PcbApp::open_statistics, "Close", "Export file"),
        ("Fabrication check", PcbApp::open_fabrication_check, "Close", "Open profile…"),
    ];
    let size = egui::vec2(1000.0, 420.0);
    let mut h = board(size);
    let revision = h.state().session.revision();
    for (title, open, dismiss, primary) in dialogs {
        open(h.state_mut());
        h.run();
        assert!(!matches!(h.state().dialog, Dialog::None), "{title} opens: {:?}", h.state().message);
        let (left, right) = (button(&h, dismiss), button(&h, primary));
        assert!((left.center().y - right.center().y).abs() < 1.0, "{title}: one row, {left:?} {right:?}");
        assert!(left.right() < right.left(), "{title}: {primary} is right of {dismiss}, {left:?} {right:?}");
        assert!(left.left() > size.x / 2.0, "{title}: the row is on the right, {left:?}");
        assert!(left.top() > 0.0 && right.bottom() < size.y, "{title}: inside the window, {left:?} {right:?}");
        h.get_by_role_and_label(egui::accesskit::Role::Button, dismiss).click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None), "{title} closes");
    }
    assert_eq!(h.state().session.revision(), revision);
}

/// With a profile open, Fabrication check adds Close profile between Close and Open profile, in
/// the same visible row.
#[test]
fn an_open_fabrication_profile_adds_its_action_to_the_footer() {
    let size = egui::vec2(1000.0, 420.0);
    let mut h = board(size);
    h.state_mut().open_fabrication_check();
    let document = json!({"format":"pcbcraft-fabrication-profile/1","id":uuid::Uuid::from_u128(1),"revision":1,"name":"Limits",
        "version_date":"2026-12-13","provenance":{"document":"Synthetic"},"units":{"length":"nm","ratio":"1"},"constraints":{}});
    let profile = pcbcraft_engine::board::fabrication_profile::FabricationProfile::decode(&serde_json::to_vec(&document).unwrap()).unwrap();
    h.state_mut().adopt_fabrication_profile(profile);
    // The check runs on a worker and keeps asking for frames, so draw a fixed number.
    h.run_steps(4);
    let row = ["Close", "Close profile", "Open profile…"].map(|label| button(&h, label));
    assert!(row.windows(2).all(|pair| pair[0].right() < pair[1].left()), "{row:?}");
    assert!(row.iter().all(|rect| rect.top() > 0.0 && rect.bottom() < size.y && (rect.center().y - row[0].center().y).abs() < 1.0), "{row:?}");
}
