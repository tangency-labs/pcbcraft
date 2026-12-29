//! Choose Test Points from the Manufacture tab: the points it offers, its limits, Cancel, and one
//! undo step that marks them.
use super::*;
use pcbcraft_engine::{CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL};
use std::collections::BTreeSet;

/// Run one edit at the current revision.
fn edit(h: &mut Harness<'_, PcbApp>, command: &str, mut params: serde_json::Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(command, &params);
    assert_eq!(h.state().message, None, "{command}");
}

/// Three surface resistors in a row on the top, joined at two nodes, in an open PCB view.
pub(super) fn open_board<'a>() -> Harness<'a, PcbApp> {
    open_board_of(3, "2")
}

/// `parts` surface resistors on the top, 32 to a row, in an open PCB view. Pad 1 of each is
/// joined to pad `from` of the one before: "2" makes a chain of nodes, "1" one net of all.
fn open_board_of<'a>(parts: i64, from: &str) -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for index in 0..parts {
        let (column, row) = (index % 32, index / 32);
        edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":column * 10_000_000,"y_nm":row * 12_700_000}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        let place =
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":column * 10_000_000,"y_nm":row * 10_000_000});
        edit(&mut h, PLACE_FOOTPRINT, place);
        symbols.push(symbol);
    }
    for pair in symbols.windows(2) {
        edit(&mut h, CONNECT_PINS, json!({"from":{"symbol":pair[0],"terminal":from},"to":{"symbol":pair[1],"terminal":"1"}}));
    }
    edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    edit(&mut h, INITIALIZE_UPDATE_BASELINE, json!({}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Manufacture");
    h
}

fn open_form(h: &mut Harness<'_, PcbApp>) {
    click(h, "Choose test points for many nets from existing pads and vias");
    assert!(matches!(h.state().dialog, Dialog::TestPoints(_)), "{:?}", h.state().message);
    h.run();
}

/// Set a choice field by its label and the option's text.
fn choose(h: &mut Harness<'_, PcbApp>, field: &str, option: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, field).click();
    h.run();
    click(h, option);
    h.run();
}

/// Replace the text of a labelled field.
fn retype(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, label).click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(role, label).type_text(text);
    h.run();
}

/// How many points the open form shows on the canvas.
fn shown(h: &Harness<'_, PcbApp>) -> usize {
    let Dialog::TestPoints(edit) = &h.state().dialog else { panic!("the form is open") };
    edit.points().len()
}

/// The number of pads with a test point mark.
fn marked(h: &Harness<'_, PcbApp>) -> usize {
    let state = h.state().session.inspect();
    let parts = state["project"]["board"]["footprints"].as_array().unwrap();
    parts.iter().flat_map(|part| part["pins"].as_array().unwrap()).filter(|pin| !pin["test_point"].is_null()).count()
}

#[test]
fn chosen_points_are_shown_and_marked_in_one_undo_step() {
    let mut h = open_board();
    let revision = h.state().session.revision();
    open_form(&mut h);
    let off = |h: &Harness<'_, PcbApp>| h.get_by_label("Mark Test Points").accesskit_node().is_disabled();
    // From the bottom nothing reaches surface pads on the top.
    assert!(off(&h));
    h.get_by_label("No pad or via fits these limits.");
    h.get_by_label("Nets that stay short: 2");

    choose(&mut h, "Test", "Bare board");
    choose(&mut h, "Probe from", "Top");
    retype(&mut h, "Smallest land (mm)", "0.1");
    retype(&mut h, "Probe spacing (mm)", "0.1");
    retype(&mut h, "To board edge (mm)", "0");
    h.get_by_label("Marks 2 test points. Nets checked: 2");
    assert_eq!((shown(&h), marked(&h), h.state().session.revision()), (2, 0, revision), "the form changes nothing");
    retype(&mut h, "Points per net", "0");
    h.get_by_label("Points per net: enter 1 to 100.");
    assert!(off(&h));
    assert_eq!(shown(&h), 0);
    retype(&mut h, "Points per net", "1");

    click(&mut h, "Mark Test Points");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!((h.state().message.clone(), h.state().session.revision(), marked(&h)), (None, revision + 1, 2));
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(marked(&h), 0);
}

/// With parts selected the form starts with their nets only. Cancel changes nothing, and the
/// window that shows the board owns the form.
#[test]
fn selected_parts_limit_the_nets() {
    let mut h = open_board();
    let revision = h.state().session.revision();
    let first = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id;
    h.state_mut().views.active.board.selection = BTreeSet::from([first]);
    h.run();
    open_form(&mut h);
    assert_eq!(h.state().window_dialog_host(), Some(h.state().views.main));
    h.get_by_label("Nets that stay short: 1");
    choose(&mut h, "Nets", "All with two or more pads");
    h.get_by_label("Nets that stay short: 2");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!((h.state().session.revision(), marked(&h)), (revision, 0));
}

/// A first Save adopts the project's new name in a new snapshot at the same revision. The name
/// can merge nets, so the shown proposal is computed again from that snapshot.
#[test]
fn a_saved_name_refreshes_the_proposal() {
    let mut h = open_board();
    open_form(&mut h);
    let revision = h.state().session.revision();
    let before = h.state().session.snapshot().unwrap();
    let Dialog::TestPoints(edit) = &h.state().dialog else { panic!("the form is open") };
    assert!(edit.previewed(&before));
    let renamed = std::sync::Arc::new(before.renamed("Merged").unwrap());
    assert!(h.state_mut().session.adopt_saved_name(&before, &renamed));
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    let after = h.state().session.snapshot().unwrap();
    let Dialog::TestPoints(edit) = &h.state().dialog else { panic!("the form is open") };
    assert!(edit.previewed(&after) && !edit.previewed(&before));
}

/// The first footprint's pad "1": its address for `pcb.set_test_point` and its center.
fn first_pad(h: &Harness<'_, PcbApp>) -> (serde_json::Value, pcbcraft_engine::schematic::Point) {
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let center = footprint.pads.iter().find(|pad| pad.number == "1").unwrap().center;
    (json!({"kind":"pad","footprint":footprint.id,"pad":"1"}), center)
}

/// Set or clear the assembly mark of an object through the engine command.
pub(super) fn set_mark(h: &mut Harness<'_, PcbApp>, target: &serde_json::Value, sides: serde_json::Value) {
    let board = h.state().views.active.board.target.unwrap().board;
    edit(h, pcbcraft_engine::SET_TEST_POINT, json!({"board":board,"target":target,"purpose":"assembly","sides":sides}));
    h.run();
}

/// Screen centers of the solid test point rings on the canvas in the last frame.
fn ring_centers(h: &Harness<'_, PcbApp>) -> Vec<egui::Pos2> {
    let canvas = h.get_by_label("PCB canvas").rect();
    let stroke = pcbcraft_chrome::board::test_point_stroke();
    let rings = h.output().shapes.iter().filter(|shape| shape.clip_rect == canvas);
    rings
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Circle(circle) if circle.stroke == stroke => Some(circle.center),
            _ => None,
        })
        .collect()
}

/// Whether a solid ring is drawn round a board point, also while a form fades the canvas colors.
fn ringed(h: &Harness<'_, PcbApp>, at: pcbcraft_engine::schematic::Point) -> bool {
    let (canvas, center) = (h.get_by_label("PCB canvas").rect(), on_screen(h, at));
    let width = pcbcraft_chrome::board::test_point_stroke().width;
    h.output().shapes.iter().filter(|shape| shape.clip_rect == canvas).any(|shape| match &shape.shape {
        egui::Shape::Circle(circle) => circle.stroke.width == width && circle.center.distance(center) < 0.5,
        _ => false,
    })
}

/// Frame the board and put `at` in the middle of the canvas, clear of the panels.
fn show_point(h: &mut Harness<'_, PcbApp>, at: pcbcraft_engine::schematic::Point) {
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    h.state_mut().views.active.camera.center_on(at);
    h.run();
}

/// The screen position of a board point.
fn on_screen(h: &Harness<'_, PcbApp>, at: pcbcraft_engine::schematic::Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect())
}

/// Right-click a board point.
fn right_click(h: &mut Harness<'_, PcbApp>, at: pcbcraft_engine::schematic::Point) {
    let pos = on_screen(h, at);
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

/// A mark has a ring at its pad while the view shows test points and the marked side's copper.
#[test]
fn a_marked_pad_is_ringed_until_it_is_hidden_or_cleared() {
    let mut h = open_board();
    let (pad, center) = first_pad(&h);
    show_point(&mut h, center);
    assert!(ring_centers(&h).is_empty());
    set_mark(&mut h, &pad, json!("top"));
    let at = on_screen(&h, center);
    let rings = ring_centers(&h);
    assert!(matches!(rings.as_slice(), [ring] if ring.distance(at) < 0.5), "{rings:?} at {at:?}");

    click_tab(&mut h, "View");
    click(&mut h, "Display menu");
    click(&mut h, "Show test points");
    assert!(ring_centers(&h).is_empty(), "the overlay is off");
    h.state_mut().views.active.board.set_test_points_visible(true);
    h.run();
    assert_eq!(ring_centers(&h).len(), 1);

    let layer = |h: &Harness<'_, PcbApp>, name: &str| {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        board.layers().into_iter().find(|layer| layer.name == name).unwrap().id.to_string()
    };
    let (top, bottom) = (layer(&h, "Top"), layer(&h, "Bottom"));
    h.state_mut().views.active.board.hidden_layers.insert(bottom);
    h.run();
    assert_eq!(ring_centers(&h).len(), 1, "the mark is on the top");
    h.state_mut().views.active.board.hidden_layers.insert(top.clone());
    h.run();
    assert!(ring_centers(&h).is_empty(), "the marked side is hidden");
    h.state_mut().views.active.board.hidden_layers.remove(&top);
    h.run();
    assert_eq!(ring_centers(&h).len(), 1);

    h.state_mut().views.active.camera.center_on(pcbcraft_engine::schematic::Point { x_nm: 300_000_000, y_nm: 300_000_000 });
    h.run();
    assert!(ring_centers(&h).is_empty(), "rings out of view are not drawn");
    show_point(&mut h, center);
    set_mark(&mut h, &pad, serde_json::Value::Null);
    assert!(ring_centers(&h).is_empty());
}

/// The overlay switch belongs to the view: live control sets it, inspection reports it and a saved
/// view keeps it, without a change to the project.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_test_point_overlay_is_view_local() {
    let mut h = open_board();
    let (revision, view) = (h.state().session.revision(), h.state().views.active.id().0);
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "view.set_test_point_visibility", &json!({"view":view,"visible":false})).unwrap();
    let inspect = crate::window_commands::inspect_editor(h.state());
    let shown = inspect["views"].as_array().unwrap().iter().find(|row| row["workspace"] == "board").unwrap();
    assert_eq!(shown["board"]["test_points_visible"], json!(false));
    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let mut restored = crate::editor_view::EditorView::from_state(ViewId(99), &saved, &h.state().session);
    restored.sync(&h.state().session);
    assert!(!restored.board.test_points_visible());
    assert!(h.state_mut().run_window_command(&ctx, "view.set_test_point_visibility", &json!({"view":999,"visible":true})).is_err());
    assert_eq!(h.state().session.revision(), revision);
}

/// The context menu marks the pad under the pointer with the default selection filters, and then
/// offers to remove the mark. Each is one undo step.
#[test]
fn the_context_menu_marks_and_removes_a_test_point() {
    let mut h = open_board();
    let (pad, center) = first_pad(&h);
    show_point(&mut h, center);
    assert!(!h.state().views.active.filters.pads);
    let revision = h.state().session.revision();

    right_click(&mut h, center);
    assert!(h.query_by_label("Remove Test Point").is_none());
    click(&mut h, "Mark as Test Point");
    assert_eq!((h.state().message.clone(), h.state().session.revision(), marked(&h)), (None, revision + 1, 1));
    assert_eq!(ring_centers(&h).len(), 1);
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(marked(&h), 0);

    // The pad has copper on the top only, so that is the side the menu marks.
    right_click(&mut h, center);
    click(&mut h, "Mark as Test Point");
    let project = h.state().session.inspect();
    let pins = project["project"]["board"]["footprints"][0]["pins"].as_array().unwrap().clone();
    assert!(pins.iter().any(|pin| pin["test_point"] == json!({"assembly":"top"})), "{pins:?}");

    let revision = h.state().session.revision();
    right_click(&mut h, center);
    assert!(h.query_by_label("Mark as Test Point").is_none());
    click(&mut h, "Remove Test Point");
    assert_eq!((h.state().session.revision(), marked(&h)), (revision + 1, 0));

    // Two purposes are two marks, so each has its own row.
    let board = h.state().views.active.board.target.unwrap().board;
    for purpose in ["assembly", "fabrication"] {
        edit(&mut h, pcbcraft_engine::SET_TEST_POINT, json!({"board":board,"target":pad,"purpose":purpose,"sides":"top"}));
    }
    h.run();
    right_click(&mut h, center);
    h.get_by_label("Remove Bare Board Test Point");
    click(&mut h, "Remove Assembled Board Test Point");
    let project = h.state().session.inspect();
    let pins = project["project"]["board"]["footprints"][0]["pins"].as_array().unwrap().clone();
    assert!(pins.iter().any(|pin| pin["test_point"] == json!({"fabrication":"top"})), "{pins:?}");
}

/// The form counts kept and new points for each net, and a mark set by hand is kept.
#[test]
fn the_form_counts_kept_and_new_points_per_net() {
    let mut h = open_board();
    let board = h.state().views.active.board.target.unwrap().board;
    let (pad, net, center) = {
        let view = h.state().session.project().unwrap().boards().next().unwrap();
        // A net with two pads, so the form covers it.
        let pads: Vec<_> = view
            .footprints()
            .flat_map(|part| part.pads.into_iter().map(move |pad| (part.id.clone(), pad)))
            .filter(|(_, pad)| pad.net.is_some())
            .collect();
        let (part, pad) = pads.iter().find(|(_, pad)| pads.iter().filter(|(_, other)| other.net == pad.net).count() == 2).unwrap();
        (json!({"kind":"pad","footprint":part,"pad":pad.number}), pad.net.clone().unwrap(), pad.center)
    };
    edit(&mut h, pcbcraft_engine::SET_TEST_POINT, json!({"board":board,"target":pad,"purpose":"fabrication","sides":"top"}));
    show_point(&mut h, center);
    assert!(ringed(&h, center));
    open_form(&mut h);
    // The form starts with the assembled board, which does not count this mark.
    assert!(!ringed(&h, center));
    choose(&mut h, "Test", "Bare board");
    assert!(ringed(&h, center));
    choose(&mut h, "Probe from", "Top");
    retype(&mut h, "Smallest land (mm)", "0.1");
    retype(&mut h, "Probe spacing (mm)", "0.1");
    retype(&mut h, "To board edge (mm)", "0");
    h.get_by_label("Marked nets: 2");
    h.get_by_label(&format!("{net}: 1 kept"));
    assert_eq!(shown(&h), 1);
    click(&mut h, "Mark Test Points");
    assert_eq!(marked(&h), 2, "the mark set by hand stays");
}

/// A pad with its own land on the marked side is ringed round that land, at its center.
#[test]
fn a_ring_follows_the_land_of_the_marked_side() {
    use pcbcraft_engine::{
        board::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
        schematic::Point,
    };
    let mut h = open_board();
    let (pad, center) = first_pad(&h);
    show_point(&mut h, center);
    set_mark(&mut h, &pad, json!("top"));
    let ring = |h: &Harness<'_, PcbApp>| {
        let canvas = h.get_by_label("PCB canvas").rect();
        let stroke = pcbcraft_chrome::board::test_point_stroke();
        h.output()
            .shapes
            .iter()
            .filter(|shape| shape.clip_rect == canvas)
            .find_map(|shape| match &shape.shape {
                egui::Shape::Circle(circle) if circle.stroke == stroke => Some((circle.center, circle.radius)),
                _ => None,
            })
            .unwrap()
    };
    let (_, before) = ring(&h);

    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let mut properties = board.pad_properties(pad["footprint"].as_str().unwrap(), "1").unwrap().effective.clone();
    let mut geometry = properties.land();
    geometry.width_nm *= 2;
    geometry.height_nm *= 2;
    let offset = Point { x_nm: 60_000, y_nm: 0 };
    properties.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land: OffsetLand { geometry, offset } } }],
        ..PadStack::default()
    }));
    edit(&mut h, SET_PAD_PROPERTIES, json!({"footprint":pad["footprint"],"pad":"1","properties":properties}));
    h.run();
    let (at, after) = ring(&h);
    let expected = on_screen(&h, Point { x_nm: center.x_nm + offset.x_nm, y_nm: center.y_nm });
    assert!(at.distance(expected) < 0.5, "{at:?} instead of {expected:?}");
    assert!(after > before * 1.2, "{after} after {before}");
}

/// Fields typed for a pad but not applied stay when the context menu marks that pad and when a mark
/// is refused, and go when the pad's own properties change.
#[test]
fn a_mark_keeps_the_unapplied_fields_of_its_pad() {
    use pcbcraft_engine::board::{
        Pad,
        correspondence::{PadTarget, Source},
        padstack::SET_PAD_PROPERTIES,
    };
    let mut h = open_board();
    let (pad, center) = first_pad(&h);
    show_point(&mut h, center);
    let footprint = pad["footprint"].as_str().unwrap().to_owned();
    let target = h.state().views.active.board.target.unwrap();
    let source = Source::Pad(PadTarget { board: target, pad: Pad::parse(&footprint, "1").unwrap().on_board(target.board) });
    let view = h.state().views.active.id();
    h.state_mut().views.active.filters.pads = true;
    h.state_mut().views.active.board.properties_collapsed = false;
    h.state_mut().select_inspection(view, vec![source], "replace").unwrap();
    h.run();
    let staged = |h: &Harness<'_, PcbApp>| !h.get_by_role_and_label(egui::accesskit::Role::Button, "Apply").accesskit_node().is_disabled();
    assert!(!staged(&h));
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Width").click();
    h.run();
    h.event(egui::Event::Text("0.71".into()));
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(staged(&h), "the width is typed but not applied");

    right_click(&mut h, center);
    click(&mut h, "Mark as Test Point");
    h.run();
    assert_eq!((h.state().message.clone(), marked(&h)), (None, 1));
    assert!(staged(&h), "the mark left the typed width alone");

    let revision = h.state().session.revision();
    let refused = json!({"board":target.board,"target":pad,"purpose":"assembly","sides":null,"expected_revision":revision - 1});
    h.state_mut().run(pcbcraft_engine::SET_TEST_POINT, &refused);
    h.run();
    assert!(h.state().message.is_some() && h.state().session.revision() == revision);
    assert!(staged(&h), "a refused mark changes nothing");

    h.state_mut().views.active.board.properties_collapsed = true;
    h.run();
    for (choice, marks) in [("Remove Test Point", 0), ("Mark as Test Point", 1)] {
        right_click(&mut h, center);
        click(&mut h, choice);
        h.run();
        assert_eq!(marked(&h), marks, "{choice}");
    }
    assert_eq!((h.state().message.clone(), h.state().session.revision()), (None, revision + 2));
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    assert!(staged(&h), "several marks while the panel was collapsed keep the typed width");

    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let mut properties = board.pad_properties(&footprint, "1").unwrap().effective.clone();
    properties.width_nm += 20_000;
    edit(&mut h, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"1","properties":properties}));
    h.run();
    assert!(!staged(&h), "another change of the pad drops the typed width");
}

/// Draw a board outline of 4096 edges, the most a board holds, around the parts of
/// [`open_board_of`]: a rectangle with a toothed top edge and 15 toothed slots above the parts.
fn draw_a_detailed_outline(h: &mut Harness<'_, PcbApp>) {
    let layers = h.state().session.project().unwrap().boards().next().unwrap().layers();
    let layer = layers.into_iter().find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id;
    let point = |x_um: i64, y_um: i64| json!({"x_nm":x_um * 1000,"y_nm":y_um * 1000});
    let mut outer = vec![point(-10_000, -10_000), point(330_000, -10_000)];
    outer.extend((0..254).map(|tooth| point(330_000 - 340_000 * tooth / 253, if tooth % 2 == 0 { 110_000 } else { 109_500 })));
    // A slot 3 mm long with 128 points along each toothed side.
    let hole = |index: i64| -> Vec<serde_json::Value> {
        let left = index * 20_000 - 1500;
        let top = (0..128).map(|tooth| point(left + 3000 * tooth / 127, 81_000 + 200 * (tooth % 2)));
        let bottom = (0..128).map(|tooth| point(left + 3000 - 3000 * tooth / 127, 79_000 - 200 * (tooth % 2)));
        top.chain(bottom).collect()
    };
    for points in std::iter::once(outer).chain((0..15).map(hole)) {
        assert_eq!(points.len(), 256);
        edit(h, pcbcraft_engine::ADD_DRAWING, json!({"layer":layer,"points":points,"closed":true}));
    }
}

/// A real request over the work limit, through the form. The board has one connected net of
/// 160 pads inside an outline of 4096 edges, so its survey alone needs more than the limit and
/// "All with two or more pads" is a request for that one net. The form shows the engine's
/// reason, offers no narrower request, sends hand marking to Properties, and marks nothing.
#[test]
fn a_request_over_the_work_limit_on_the_only_net_offers_no_narrower_request() {
    let mut h = open_board_of(160, "1");
    draw_a_detailed_outline(&mut h);
    h.run();
    let revision = h.state().session.revision();
    open_form(&mut h);
    choose(&mut h, "Test", "Bare board");
    choose(&mut h, "Probe from", "Top");
    // The smallest land the form starts with refuses every 0402 pad before the outline is asked.
    retype(&mut h, "Smallest land (mm)", "0.1");
    h.get_by_label_contains("The automatic choice is not available for this net");
    h.get_by_label_contains("under Test point in Properties");
    for narrower in ["fewer nets", "over MCP", "Mark as Test Point", "Points per net."] {
        assert!(h.query_by_label_contains(narrower).is_none(), "{narrower}");
    }
    click(&mut h, "Mark Test Points");
    assert!(matches!(h.state().dialog, Dialog::TestPoints(_)));
    assert_eq!((h.state().session.revision(), marked(&h)), (revision, 0));
}

/// "Nets of the selected parts" is offered as a narrower request only when the selection reaches
/// some of the nets with two or more pads and not all, as the engine resolves both: a selection
/// that reaches every net, no selection and a name no longer on the board are not narrower.
#[test]
fn the_selected_parts_are_narrower_only_when_they_reach_fewer_nets() {
    use crate::board_test_points::narrower;
    let h = open_board();
    let project = h.state().session.project().unwrap();
    let view = project.board_view(h.state().views.active.board.target.unwrap()).unwrap();
    let all: BTreeSet<String> = pcbcraft_engine::board::test_points::choose::covered(view, &json!({})).unwrap().into_values().collect();
    assert_eq!(all.len(), 2);
    let first: BTreeSet<String> = all.iter().take(1).cloned().collect();
    assert!(narrower(view, &first));
    assert!(!narrower(view, &all));
    assert!(!narrower(view, &BTreeSet::new()));
    assert!(!narrower(view, &BTreeSet::from(["NO SUCH NET".to_string()])));
}
