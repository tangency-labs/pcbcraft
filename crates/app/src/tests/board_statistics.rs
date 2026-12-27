//! The board statistics window: figures from the engine's report, jumping to a feature and the
//! file export.
use super::{
    assembly_export::{live_click, live_harness},
    board_views::board_harness,
    *,
};
use pcbcraft_engine::{board::statistics::STATISTICS, persistence::encode_documents};

/// Turn the wheel over the table until a row starting with `label` is in view.
fn scroll_to(h: &mut Harness<'_, PcbApp>, label: &str) {
    // The dialog stands in the middle of the window, so its table is under this point.
    let over = h.ctx.content_rect().center();
    h.hover_at(over);
    for _ in 0..40 {
        if h.query_by_label_contains(label).is_some() {
            return;
        }
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., -60.),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run();
    }
    let rows: Vec<_> = h.query_all_by_label_contains(": ").filter_map(|node| node.accesskit_node().label()).collect();
    panic!("no row {label} among {rows:?}");
}

/// The window opens from live control, saves the same CSV that MCP returns, selects and frames
/// the smallest drill on a click, and never edits the project.
#[test]
fn statistics_window_exports_and_jumps_to_a_feature() {
    let mut h = live_harness();
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2, "resolve_existing_footprints":true, "expected_revision":revision}));
    // The harness's own footprint has markers without copper or holes.
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"header-8","x_nm":50_800_000,"y_nm":0,"expected_revision":revision}));
    let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
    let mapping: serde_json::Map<_, _> = (1..=8).map(|pin| (pin.to_string(), json!(pin.to_string()))).collect();
    let header =
        json!({"symbol":symbol,"definition":"header-1x08-254","mapping":mapping,"x_nm":20_000_000,"y_nm":0,"expected_revision":revision + 1});
    h.state_mut().run(pcbcraft_engine::PLACE_FOOTPRINT, &header);
    assert_eq!(h.state().message, None);
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Statistics");
    assert!(matches!(h.state().dialog, Dialog::Statistics(_)), "{:?}", h.state().dialog);
    scroll_to(&mut h, "Through-hole pads: 8");

    live_click(&mut h, "dialog:statistics:export");
    assert_eq!(h.state().message, None);
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().expect("a file was handed to the save worker");
    let expected = h.state_mut().session.execute(STATISTICS, &json!({"format":"csv"})).unwrap()["file"].clone();
    assert_eq!((json!(name), json!(String::from_utf8(bytes).unwrap())), (expected["name"].clone(), expected["contents"].clone()));
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Statistics(_)), "the window stays open after a save starts");

    let report = h.state_mut().session.execute(STATISTICS, &json!({})).unwrap()["statistics"].clone();
    let item = report["smallest"]["drill"]["value"]["items"][0].as_str().unwrap().to_owned();
    let footprint = item.split(':').next().unwrap();
    scroll_to(&mut h, "Smallest drill or slot width: ");
    live_click(&mut h, "dialog:statistics:row:smallest_drill");
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    let selected: Vec<_> = h.state().views.active.board.selection.iter().cloned().collect();
    assert_eq!(selected, [footprint.to_owned()]);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A row without a position keeps the window open, and Close leaves the view alone.
#[test]
fn a_count_row_does_nothing() {
    let mut h = board_harness();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Analyze");
    click(&mut h, crate::board_statistics::DESCRIPTION);
    scroll_to(&mut h, "Vias: 0");
    h.get_by_label_contains("Vias: 0").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::Statistics(_)), "{:?}", h.state().dialog);
    let center = h.state().views.active.camera.center();
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.camera.center(), center);
}
