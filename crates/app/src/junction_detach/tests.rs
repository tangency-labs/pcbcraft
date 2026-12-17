use crate::{Dialog, PcbApp, tests::click};
use egui::{Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_chrome::{Tokens, theme};
use pcbcraft_engine::{
    DRAW_WIRE,
    schematic::{GRID_NM, Point, WireEndpoint},
    wire::Side,
};
use serde_json::json;

/// A model point on the schematic grid.
fn grid(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// Draw one wire through the shared command at the current revision.
fn draw(app: &mut PcbApp, params: serde_json::Value) {
    let mut params = params;
    params["expected_revision"] = json!(app.session.revision());
    app.session.apply(DRAW_WIRE, &params).unwrap();
}

/// A T: a trunk (-4, 0)–(6, 0) with a branch from (1, 0) down to a free end at (1, 6), so three
/// wire ends meet at (1, 0). Beside it, a separate free wire (-8, 4)–(-5, 4).
fn tee() -> PcbApp {
    let mut app = PcbApp::default();
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    app.session.apply("project.new", &json!({"name":"Junctions"})).unwrap();
    draw(&mut app, json!({"from":grid(-4, 0),"to":grid(6, 0),"bends":[]}));
    let trunk = app.session.project().unwrap().wires()[0].id();
    draw(&mut app, json!({"from":{"wire":trunk,"at":grid(1, 0)},"to":grid(1, 6),"bends":[]}));
    draw(&mut app, json!({"from":grid(-8, 4),"to":grid(-5, 4),"bends":[]}));
    app
}

/// The T with one more wire from the branch's foot at (1, 6) round to the trunk's end at
/// (6, 0), so the branch still reaches the junction the other way.
fn looped() -> PcbApp {
    let mut app = tee();
    let project = app.session.project().unwrap();
    let end_at = |at: Point| project.junctions().find(|(_, point)| *point == at).map(|(id, _)| format!("junction-{id}")).unwrap();
    let (foot, corner) = (end_at(grid(1, 6)), end_at(grid(6, 0)));
    draw(&mut app, json!({"from":{"junction":foot},"to":{"junction":corner},"bends":[grid(6, 6)],"auto_heal":false}));
    app
}

/// Bridge the trunk tips so only detaching the labelled spur needs a new net identity.
/// Fill the registry with retired IDs in memory and reload it through native validation.
fn full_registry_tee() -> PcbApp {
    use pcbcraft_engine::{nets::MAX_RECORDS, persistence};
    use uuid::Uuid;

    let mut app = tee();
    // Give the schematic an instance document to persist its net identities.
    let params = json!({"definition":"resistor","x_nm":grid(12,0).x_nm,"y_nm":0,"expected_revision":app.session.revision()});
    app.session.apply(pcbcraft_engine::PLACE_SYMBOL, &params).unwrap();
    let project = app.session.project().unwrap();
    let end_at = |at: Point| project.junctions().find(|(_, point)| *point == at).map(|(id, _)| format!("junction-{id}")).unwrap();
    let (left, right) = (end_at(grid(-4, 0)), end_at(grid(6, 0)));
    draw(&mut app, json!({"from":{"junction":left},"to":{"junction":right},"bends":[grid(-4, -4),grid(6, -4)],"auto_heal":false}));
    for (name, at) in [("Tap", grid(1, 6)), ("Trunk", grid(-4, 0))] {
        let params = json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":app.session.revision()});
        app.session.apply(pcbcraft_engine::net_labels::ADD, &params).unwrap();
    }
    let project = app.session.snapshot().unwrap();
    let path = project.instances_document_path().unwrap_or_else(|| persistence::ENTRY_POINT.to_owned());
    let mut docs = persistence::encode_documents(project).unwrap();
    let mut instances: serde_json::Value = serde_json::from_slice(&docs[&path]).unwrap();
    let records = instances["net_registry"]["records"].as_array_mut().unwrap();
    let mut retired = records[0].clone();
    retired["state"] = json!({
        "kind":"retired", "reason":"removed", "successors":[],
        "snapshot":{"capture_id":Uuid::from_u128(1),"content_digest":"a".repeat(64)}
    });
    for n in records.len() + 1..=MAX_RECORDS {
        retired["id"] = json!(Uuid::from_u128(n as u128));
        retired["generated_number"] = json!(n);
        records.push(retired.clone());
    }
    records.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    docs.insert(path, serde_json::to_vec(&instances).unwrap());
    app.session.open_snapshot(persistence::decode_documents(&docs).unwrap());
    app
}

/// A desktop-sized harness on `app`, settled.
fn harness_on(app: PcbApp) -> Harness<'static, PcbApp> {
    let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(20).build_ui_state(|ui, app| app.frame(ui), app);
    h.run();
    h
}

/// A harness on the plain T.
fn harness() -> Harness<'static, PcbApp> {
    harness_on(tee())
}

/// The screen position of a model point through the actual canvas transform.
fn screen(h: &Harness<'_, PcbApp>, point: Point) -> Pos2 {
    h.state().views.active.camera.screen(point, h.get_by_label("Schematic canvas").rect())
}

/// Press and release the secondary button `offset` points from a model point.
fn right_click(h: &mut Harness<'_, PcbApp>, point: Point, offset: egui::Vec2) {
    let pos = screen(h, point) + offset;
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

/// The junction at (1, 0).
fn junction(h: &Harness<'_, PcbApp>) -> u64 {
    let project = h.state().session.project().unwrap();
    let ends = project.wires().iter().flat_map(|wire| wire.endpoints()).collect::<Vec<_>>();
    ends.into_iter()
        .find_map(|end| match end {
            WireEndpoint::Junction(id) if project.endpoint_position(end) == Some(grid(1, 0)) && project.junction_degree(id) > 1 => Some(id),
            _ => None,
        })
        .unwrap()
}

/// The ID of the wire that runs from (1, 0) down to (1, 6).
fn branch(h: &Harness<'_, PcbApp>) -> String {
    let project = h.state().session.project().unwrap();
    project.wires().iter().find(|wire| [grid(1, 0), grid(1, 6)].iter().all(|point| project.wire_path(wire).contains(point))).unwrap().id()
}

/// Whether `wire` still ends at `junction`.
fn attached(h: &Harness<'_, PcbApp>, wire: &str, junction: u64) -> bool {
    let project = h.state().session.project().unwrap();
    project.wires().iter().find(|w| w.id() == wire).unwrap().endpoints().contains(&WireEndpoint::Junction(junction))
}

/// Every wire's drawn route.
fn routes(h: &Harness<'_, PcbApp>) -> Vec<Vec<Point>> {
    let project = h.state().session.project().unwrap();
    project.wires().iter().map(|wire| project.wire_path(wire)).collect()
}

/// Whether the last frame drew an accent highlight or selection outline along exactly `points`
/// (screen positions).
fn accent_path(h: &Harness<'_, PcbApp>, points: &[Pos2]) -> bool {
    h.output().shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Path(path) => {
            path.points == points
                && path.stroke.width > theme::SCHEMATIC_SYMBOL_STROKE
                && path.stroke.color == egui::epaint::ColorMode::Solid(Tokens::drawing().accent)
        }
        _ => false,
    })
}

/// Whether the last frame drew the accent free-end square centred at `at`: the open square a
/// wire end gets once it comes free, distinct from the larger selection handles.
fn free_end_mark(h: &Harness<'_, PcbApp>, at: Pos2) -> bool {
    let size = 2.0 * theme::SCHEMATIC_DANGLING_HALF_SIZE;
    h.output().shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Rect(rect) => {
            rect.rect.center().distance(at) < 0.5
                && (rect.rect.width() - size).abs() < 0.01
                && rect.stroke.width == 1.0
                && rect.stroke.color == Tokens::drawing().accent
        }
        _ => false,
    })
}

/// The open dialog's state.
fn edit<'a>(h: &'a Harness<'_, PcbApp>) -> &'a super::Edit {
    match &h.state().dialog {
        Dialog::DetachBranch(edit) => edit,
        other => panic!("no dialog: {other:?}, message {:?}", h.state().message),
    }
}

/// The wire chosen in the open dialog.
fn chosen(h: &Harness<'_, PcbApp>) -> String {
    let edit = edit(h);
    edit.branches.get(edit.selected).unwrap().wire.clone()
}

/// Whether the canvas selection is `wire`'s leg at the junction, marked as the end to free.
fn canvas_follows(h: &Harness<'_, PcbApp>, wire: &str) -> bool {
    let view = &h.state().views.active.schematic;
    view.selection.single_wire() == Some(wire) && view.selected_leg.as_ref().is_some_and(|leg| leg.wire == wire && leg.detaching)
}

/// Right-click the branch near the junction and open the dialog.
fn open(h: &mut Harness<'_, PcbApp>) {
    right_click(h, grid(1, 2), vec2(2.0, 0.0));
    click(h, "Detach Branch…");
    assert!(matches!(h.state().dialog, Dialog::DetachBranch(_)), "{:?}", h.state().message);
}

/// Shot "menu hover": hovering the row highlights the clicked leg and marks the end at the
/// junction that will come free, before anything changes.
#[test]
fn hovering_the_menu_row_previews_the_end_that_comes_free() {
    let mut h = harness();
    let (at, foot) = (screen(&h, grid(1, 0)), screen(&h, grid(1, 6)));
    let revision = h.state().session.revision();
    right_click(&mut h, grid(1, 2), vec2(2.0, 0.0));
    assert!(!h.get_by_label("Detach Branch…").accesskit_node().is_disabled());
    assert!(!free_end_mark(&h, at), "no mark before hovering the row");
    h.hover_at(h.get_by_label("Detach Branch…").rect().center());
    h.run();
    assert!(free_end_mark(&h, at));
    assert!(accent_path(&h, &[at, foot]));
    assert_eq!(h.state().session.revision(), revision);
}

/// Shot "menu disabled": a leg with no junction at either end offers the row disabled.
#[test]
fn the_menu_row_is_disabled_away_from_a_junction() {
    let mut h = harness();
    right_click(&mut h, grid(-6, 4), vec2(2.0, 2.0));
    assert!(h.get_by_label("Detach Branch…").accesskit_node().is_disabled());
    for row in ["Slice", "Delete Wire"] {
        assert!(!h.get_by_label(row).accesskit_node().is_disabled(), "the rest of the menu stays usable: {row}");
    }
}

/// Shot "junction entry": right-clicking the junction dot itself offers Detach Branch… and
/// opens the dialog on that junction.
#[test]
fn right_clicking_the_junction_dot_opens_the_dialog() {
    let mut h = harness();
    let junction = junction(&h);
    right_click(&mut h, grid(1, 0), vec2(0.0, 0.0));
    assert!(!h.get_by_label("Detach Branch…").accesskit_node().is_disabled());
    click(&mut h, "Detach Branch…");
    let edit = edit(&h);
    assert_eq!(edit.junction, junction);
    assert_eq!(edit.branches.len(), 3);
    assert!(edit.preview.is_some());
    h.get_by_label("3 wire ends meet at this junction. Choose the branch to detach.");
}

/// Shot "dialog open": the dialog lists every branch with the clicked one chosen, previews the
/// split, and the canvas marks the end that will come free.
#[test]
fn the_dialog_opens_on_the_clicked_branch_with_its_preview() {
    let mut h = harness();
    let branch = branch(&h);
    let (at, foot) = (screen(&h, grid(1, 0)), screen(&h, grid(1, 6)));
    open(&mut h);
    let edit = edit(&h);
    assert_eq!(edit.branches.len(), 3);
    assert_eq!(chosen(&h), branch);
    let preview = edit.preview.as_ref().unwrap();
    assert_eq!(preview.wire, branch);
    assert_eq!(preview.separates.wires, vec![branch.clone()]);
    assert_eq!(preview.stays.wires.len(), 2);
    assert!(!preview.still_connected);
    h.get_by_label(&format!("Choose branch Down to a free end ({branch})"));
    assert!(h.query_by_label_contains("Separates with this branch: 1 wire").is_some());
    assert!(h.query_by_label_contains("Stays connected at the junction: 2 wires").is_some());
    assert!(h.query_by_label_contains("still reaches the junction").is_none());
    assert!(!h.get_by_role_and_label(egui::Role::Button, "Detach").accesskit_node().is_disabled());
    assert!(canvas_follows(&h, &branch));
    assert!(free_end_mark(&h, at));
    assert!(accent_path(&h, &[at, foot]));
}

/// The refused spur opens selected without a free-end mark. Switching back to it clears
/// a valid trunk preview, and the trunk can still be previewed again without editing.
#[test]
fn a_refused_split_keeps_the_list_but_only_valid_choices_mark_the_canvas() {
    let mut h = harness_on(full_registry_tee());
    let revision = h.state().session.revision();
    let spur = branch(&h);
    let at = screen(&h, grid(1, 0));
    open(&mut h);
    let row = |wire: &str| {
        let branch = edit(&h).branches.iter().find(|b| b.wire == wire).unwrap();
        format!("Choose branch {}", super::branch_text(branch))
    };
    let trunk = edit(&h).branches.iter().find(|b| b.wire != spur).unwrap().wire.clone();
    let (spur_row, trunk_row) = (row(&spur), row(&trunk));
    for initial in [true, false] {
        if !initial {
            click(&mut h, &spur_row);
        }
        assert_eq!(chosen(&h), spur);
        assert_eq!(edit(&h).branches.len(), 3);
        assert!(edit(&h).preview.is_none());
        h.get_by_label("Net identity registry is full.");
        assert!(h.get_by_role_and_label(egui::Role::Button, "Detach").accesskit_node().is_disabled());
        assert_eq!(h.state().views.active.schematic.selection.single_wire(), Some(spur.as_str()));
        assert!(h.state().views.active.schematic.selected_leg.is_none());
        assert!(!free_end_mark(&h, at));
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(chosen(&h), spur);
        click(&mut h, &trunk_row);
        assert!(edit(&h).error.is_none());
        assert!(edit(&h).preview.as_ref().unwrap().still_connected);
        assert!(!h.get_by_role_and_label(egui::Role::Button, "Detach").accesskit_node().is_disabled());
        assert!(canvas_follows(&h, &trunk));
        assert!(free_end_mark(&h, at));
        assert_eq!(h.state().session.revision(), revision);
    }
}

/// A failed junction read cannot recover a list or silently choose a different branch.
#[test]
fn a_missing_junction_reports_an_error_without_opening_the_dialog() {
    let mut h = harness();
    let revision = h.state().session.revision();
    let mut leg = crate::schematic_canvas::LegTarget::at_junction(h.state().session.project().unwrap(), &branch(&h), junction(&h), revision).unwrap();
    leg.junction = Some((9999, grid(1, 0)));
    h.state_mut().begin_detach_branch(&leg);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message.as_deref(), Some("junction does not exist"));
    assert_eq!(h.state().session.revision(), revision);
}

/// Shot "branch chosen": clicking another branch re-reads its preview, and the canvas
/// selection and free-end mark move to it.
#[test]
fn choosing_another_branch_moves_the_preview_and_the_canvas_mark() {
    let mut h = harness();
    let branch = branch(&h);
    // Screen points are taken before the dialog covers the canvas; the camera does not move.
    let points = [grid(-4, 0), grid(1, 0), grid(6, 0)].map(|point| (point, screen(&h, point)));
    let on_screen = |point: Point| points.iter().find(|(model, _)| *model == point).map(|(_, pos)| *pos).unwrap();
    open(&mut h);
    let other = edit(&h).branches.iter().find(|b| b.wire != branch).unwrap().clone();
    let row = format!("Choose branch {}", super::branch_text(&other));
    click(&mut h, &row);
    assert_eq!(chosen(&h), other.wire);
    let preview = edit(&h).preview.as_ref().unwrap();
    assert_eq!(preview.wire, other.wire);
    assert_eq!(preview.separates.wires, vec![other.wire.clone()]);
    assert!(canvas_follows(&h, &other.wire));
    assert!(!canvas_follows(&h, &branch));
    assert!(free_end_mark(&h, on_screen(grid(1, 0))));
    let route = h.state().views.active.schematic.selected_leg.as_ref().unwrap().route.clone();
    assert_eq!(route.len(), 2, "each trunk half is one leg");
    assert!(route.contains(&grid(1, 0)));
    assert!(accent_path(&h, &route.iter().map(|point| on_screen(*point)).collect::<Vec<_>>()));
}

/// Shot "still connected": a branch that loops back to the junction another way says so, and
/// detaching it leaves the net count unchanged.
#[test]
fn a_looped_branch_is_reported_as_still_connected() {
    let mut h = harness_on(looped());
    let branch = branch(&h);
    open(&mut h);
    assert_eq!(chosen(&h), branch);
    assert!(edit(&h).preview.as_ref().unwrap().still_connected);
    h.get_by_label("This branch still reaches the junction through another route.");
    assert!(!h.get_by_role_and_label(egui::Role::Button, "Detach").accesskit_node().is_disabled());
}

/// Shot "stale": a change made while the dialog is open disables Detach and says so, and
/// Enter does nothing.
#[test]
fn a_stale_dialog_cannot_detach() {
    let mut h = harness();
    let (junction, branch) = (junction(&h), branch(&h));
    open(&mut h);
    h.state_mut().session.apply("project.rename", &json!({"name":"Peer revision"})).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::DetachBranch(_)));
    h.get_by_label("The project changed. Reopen to inspect current branches.");
    assert!(h.get_by_role_and_label(egui::Role::Button, "Detach").accesskit_node().is_disabled());
    let revision = h.state().session.revision();
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert!(attached(&h, &branch, junction));
    assert!(matches!(h.state().dialog, Dialog::DetachBranch(_)), "the message stays until dismissed");
}

/// Shot "menu refused": a row picked from a menu captured before another change reports it
/// and opens nothing.
#[test]
fn a_stale_menu_row_reports_the_change_and_opens_nothing() {
    let mut h = harness();
    right_click(&mut h, grid(1, 2), vec2(2.0, 0.0));
    h.state_mut().session.apply("project.rename", &json!({"name":"Peer revision"})).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Detach Branch…");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("project changed")), "{:?}", h.state().message);
    assert_eq!(h.state().session.revision(), revision);
}

/// Shot "keyboard": Down or Up moves the choice, re-reads its preview and moves the canvas
/// mark, without detaching anything.
#[test]
fn the_keyboard_moves_the_choice_and_the_canvas_mark() {
    let mut h = harness();
    let revision = h.state().session.revision();
    open(&mut h);
    let (selected, last) = (edit(&h).selected, edit(&h).branches.len() - 1);
    let (key, expected) = if selected == last { (egui::Key::ArrowUp, last - 1) } else { (egui::Key::ArrowDown, selected + 1) };
    h.key_press(key);
    h.run();
    assert_eq!(edit(&h).selected, expected);
    let wire = chosen(&h);
    assert_eq!(edit(&h).preview.as_ref().map(|p| p.wire.as_str()), Some(wire.as_str()));
    assert!(canvas_follows(&h, &wire));
    assert_eq!(h.state().session.revision(), revision);
}

/// An arrow and Enter in one pass only change the preview. Holding Enter cannot activate
/// a different row, the focused Detach button or fallback confirmation. A new press can.
#[test]
fn simultaneous_choice_and_enter_only_changes_the_preview() {
    for focus_selected in [false, true] {
        let mut h = harness();
        open(&mut h);
        let revision = h.state().session.revision();
        if focus_selected {
            let row = edit(&h).rows()[0].key.clone();
            click(&mut h, &row);
            h.get_by_label(&row).focus();
            h.run();
            assert_eq!(edit(&h).selected, 0);
            assert!(h.get_by_label(&row).is_focused());
        }
        let selected = edit(&h).selected;
        let (arrow, expected) = if selected == 0 { (egui::Key::ArrowDown, 1) } else { (egui::Key::ArrowUp, selected - 1) };
        let wire = edit(&h).branches[expected].wire.clone();
        // Queue both presses in one RawInput; separate harness key presses can span frames.
        h.input_mut().events.extend([arrow, egui::Key::Enter].map(|key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }));
        h.step();
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(chosen(&h), wire);
        h.run();
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(edit(&h).preview.as_ref().unwrap().wire, wire);
        assert!(canvas_follows(&h, &wire));

        // egui detects a repeat when a second key-down arrives without an intervening release.
        h.key_up(arrow);
        h.run();
        let previous_row = edit(&h).rows()[selected].key.clone();
        for focus in [None, Some(previous_row.as_str()), Some("Detach")] {
            if let Some(label) = focus {
                h.get_by_label(label).focus();
                h.run();
                assert!(h.get_by_label(label).is_focused());
            }
            h.key_down(egui::Key::Enter);
            h.step();
            assert_eq!(h.state().session.revision(), revision);
            assert_eq!(chosen(&h), wire);
        }
        let junction = junction(&h);
        h.key_up(egui::Key::Enter);
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(!attached(&h, &wire, junction));
    }
}

/// Enter on the first pass drawing a new choice cannot confirm it, even via the focused footer.
#[test]
fn enter_waits_for_the_chosen_preview_to_be_drawn() {
    for focus_detach in [false, true] {
        let mut h = harness();
        open(&mut h);
        let revision = h.state().session.revision();
        let junction = junction(&h);
        let first = edit(&h).rows()[0].key.clone();
        click(&mut h, &first);
        if focus_detach {
            h.get_by_label("Detach").focus();
            h.run();
            assert!(h.get_by_label("Detach").is_focused());
        }
        let previous = chosen(&h);
        let arrow = egui::Key::ArrowDown;
        h.key_down(arrow);
        h.step();
        let wire = chosen(&h);
        assert_ne!(wire, previous);
        h.key_down(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(chosen(&h), wire);
        assert!(attached(&h, &wire, junction));
        h.key_up(arrow);
        h.key_up(egui::Key::Enter);
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(!attached(&h, &wire, junction));
    }
}

/// Enter after a keyboard choice detaches that branch.
#[test]
fn enter_detaches_the_branch_chosen_by_keyboard() {
    let mut h = harness();
    let junction = junction(&h);
    open(&mut h);
    let (selected, last) = (edit(&h).selected, edit(&h).branches.len() - 1);
    h.key_press(if selected == last { egui::Key::ArrowUp } else { egui::Key::ArrowDown });
    h.run();
    let wire = chosen(&h);
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!attached(&h, &wire, junction));
    assert_eq!(h.state().session.project().unwrap().junction_degree(junction), 2);
}

/// Shot "after detach": Detach gives only the chosen wire end a free end in place; nothing
/// moves, the junction keeps its other branches and the canvas mark is gone.
#[test]
fn detach_frees_only_the_chosen_end() {
    let mut h = harness();
    let (junction, branch) = (junction(&h), branch(&h));
    let before = routes(&h);
    open(&mut h);
    click(&mut h, "Detach");
    assert_eq!(h.state().message, None);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!attached(&h, &branch, junction));
    assert_eq!(h.state().session.project().unwrap().junction_degree(junction), 2);
    assert_eq!(routes(&h), before, "nothing moves");
    assert!(h.state().views.active.schematic.selected_leg.is_none());
}

/// Shot "after undo": Ctrl+Z undoes the detach in one step and Ctrl+Y redoes it.
#[test]
fn ctrl_z_restores_the_junction_in_one_step() {
    let mut h = harness();
    let (junction, branch) = (junction(&h), branch(&h));
    let before = h.state().session.inspect()["project"].clone();
    open(&mut h);
    click(&mut h, "Detach");
    let after = h.state().session.inspect()["project"].clone();
    assert_ne!(after, before);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.inspect()["project"], before);
    assert!(attached(&h, &branch, junction));
    assert_eq!(h.state().session.project().unwrap().junction_degree(junction), 3);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Y);
    h.run();
    assert_eq!(h.state().session.inspect()["project"], after);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert_eq!(h.state().session.inspect()["project"], before);
}

/// Shot "Cancel focused": keyboard focus can rest on Cancel with the dialog unchanged.
#[test]
fn cancel_takes_keyboard_focus() {
    let mut h = harness();
    open(&mut h);
    h.get_by_label("Cancel").focus();
    h.run();
    assert!(h.get_by_label("Cancel").is_focused());
    assert!(matches!(h.state().dialog, Dialog::DetachBranch(_)));
}

/// Enter on a focused Cancel cancels: nothing is detached, the dialog closes, and the canvas
/// mark is dropped while the wire stays selected.
#[test]
fn enter_on_a_focused_cancel_detaches_nothing() {
    let mut h = harness();
    let (junction, branch) = (junction(&h), branch(&h));
    let revision = h.state().session.revision();
    open(&mut h);
    h.get_by_label("Cancel").focus();
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
    assert!(attached(&h, &branch, junction));
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert_eq!(h.state().views.active.schematic.selection.single_wire(), Some(branch.as_str()));
}

/// Changing to a branch whose preview grows taller while Cancel has focus must still cancel
/// when Enter arrives in the immediately following frame, without relying on Cancel's previous
/// frame rectangle.
#[test]
fn enter_on_a_focused_cancel_still_cancels_when_preview_grows() {
    let mut app = tee();
    // Loop the trunk's left and right ends around above the junction so branches 0 and 1 stay
    // connected while branch 2 (the down branch) separates with its own labels far from (1, 2).
    let project = app.session.project().unwrap();
    let end_at = |at: Point| project.junctions().find(|(_, point)| *point == at).map(|(id, _)| format!("junction-{id}")).unwrap();
    let (left_end, right_end, foot) = (end_at(grid(-4, 0)), end_at(grid(6, 0)), end_at(grid(1, 6)));
    draw(&mut app, json!({"from":{"junction":left_end},"to":{"junction":right_end},"bends":[grid(-4, -4), grid(6, -4)],"auto_heal":false}));
    draw(&mut app, json!({"from":{"junction":foot},"to":grid(6, 6),"bends":[],"auto_heal":false}));
    for (offset, x) in (-4..=0).enumerate() {
        let at = grid(x, 0);
        let revision = app.session.revision();
        let params = json!({
            "name": format!("DETACH_PREVIEW_GROWTH_TRUNK_BRANCH_SIGNAL_LABEL_{:02}", offset + 1),
            "style": "local",
            "x_nm": at.x_nm,
            "y_nm": at.y_nm,
            "expected_revision": revision,
        });
        app.session.apply(pcbcraft_engine::net_labels::ADD, &params).unwrap();
    }
    for (offset, x) in (2..=6).enumerate() {
        let at = grid(x, 6);
        let revision = app.session.revision();
        let params = json!({
            "name": format!("DETACH_PREVIEW_GROWTH_DOWN_BRANCH_SIGNAL_LABEL_{:02}", offset + 1),
            "style": "local",
            "x_nm": at.x_nm,
            "y_nm": at.y_nm,
            "expected_revision": revision,
        });
        app.session.apply(pcbcraft_engine::net_labels::ADD, &params).unwrap();
    }
    let mut h = harness_on(app);
    let junction = junction(&h);
    let revision = h.state().session.revision();
    open(&mut h);
    let down = edit(&h).branches.iter().position(|branch| branch.far_at == Some(grid(1, 6))).unwrap();
    assert!(down > 0, "the separating down branch follows a looped trunk branch");
    // Start on the branch immediately before `down` so ArrowDown switches to the taller preview
    // while keeping focus on Cancel.
    let trunk = edit(&h).rows()[down - 1].key.clone();
    click(&mut h, &trunk);
    assert_eq!(edit(&h).selected, down - 1);
    assert!(edit(&h).preview.as_ref().unwrap().still_connected, "start on a shorter looped preview");
    h.get_by_label("Cancel").focus();
    h.run();
    assert!(h.get_by_label("Cancel").is_focused());
    // Each queued event gets its own frame. Hold ArrowDown so its release cannot redraw
    // the taller preview and refresh Cancel's rectangle before Enter.
    h.key_down(egui::Key::ArrowDown);
    h.step();
    assert_eq!(edit(&h).selected, down);
    assert!(h.get_by_label("Cancel").is_focused(), "Cancel stays focused on ArrowDown");
    assert!(edit(&h).preview.as_ref().is_some_and(|preview| !preview.still_connected && preview.separates.names.len() == 5));
    let wire = chosen(&h);
    h.key_down(egui::Key::Enter);
    h.step();
    assert!(matches!(h.state().dialog, Dialog::None));
    h.key_up(egui::Key::Enter);
    h.key_up(egui::Key::ArrowDown);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
    assert!(attached(&h, &wire, junction));
    assert_eq!(h.state().session.project().unwrap().junction_degree(junction), 3);
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert_eq!(h.state().views.active.schematic.selection.single_wire(), Some(wire.as_str()));
}

/// Focusing a branch row or the Detach button preserves Enter confirmation: Enter on an
/// unselected row switches the preview first, Enter on the selected row detaches it, and Enter
/// on a focused Detach button detaches the chosen branch.
#[test]
fn enter_on_a_focused_branch_row_and_detach_button_still_confirms() {
    let mut h = harness();
    let junction_id = junction(&h);
    let revision = h.state().session.revision();
    open(&mut h);
    let other = edit(&h).branches.iter().find(|branch| branch.wire != chosen(&h)).unwrap().clone();
    let row = format!("Choose branch {}", super::branch_text(&other));
    h.get_by_label(&row).focus();
    h.run();
    assert!(h.get_by_label(&row).is_focused());
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(chosen(&h), other.wire);
    assert_eq!(h.state().session.revision(), revision);
    assert!(matches!(h.state().dialog, Dialog::DetachBranch(_)));
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!attached(&h, &other.wire, junction_id));
    assert_eq!(h.state().session.project().unwrap().junction_degree(junction_id), 2);

    let mut h = harness();
    let junction_id = junction(&h);
    open(&mut h);
    let wire = chosen(&h);
    h.get_by_label("Detach").focus();
    h.run();
    assert!(h.get_by_label("Detach").is_focused());
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(h.state().message, None);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!attached(&h, &wire, junction_id));
    assert_eq!(h.state().session.project().unwrap().junction_degree(junction_id), 2);
}

#[test]
fn cancelling_close_does_not_restore_the_detach_mark() {
    let mut h = harness();
    open(&mut h);
    let wire = chosen(&h);
    assert!(canvas_follows(&h, &wire));
    h.state_mut().begin_project_close(&egui::Context::default());
    h.run();
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(_)));
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert_eq!(h.state().views.active.schematic.selection.single_wire(), Some(wire.as_str()));
}

/// Either Assistant settings request clears the detach mark without editing the project or
/// dropping the wire selection.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn assistant_settings_replace_the_inspector_without_leaving_a_segment_selected() {
    use crate::assistant::SettingsRequest;

    for request in [SettingsRequest::Settings, SettingsRequest::Add(Box::default())] {
        let mut h = harness();
        open(&mut h);
        let wire = chosen(&h);
        let revision = h.state().session.revision();
        assert!(canvas_follows(&h, &wire));
        let add = matches!(request, SettingsRequest::Add(_));
        h.state_mut().open_assistant_settings_with_ctx(&egui::Context::default(), request);
        assert!(if add { matches!(h.state().dialog, Dialog::Agent { .. }) } else { matches!(h.state().dialog, Dialog::Preferences(_)) });
        let schematic = &h.state().views.active.schematic;
        assert!(schematic.selected_leg.is_none());
        assert_eq!(schematic.selection.single_wire(), Some(wire.as_str()));
        assert_eq!(h.state().session.revision(), revision);
    }
}

/// Esc closes without an edit and drops the canvas mark.
#[test]
fn escape_closes_without_an_edit() {
    let mut h = harness();
    let at = screen(&h, grid(1, 0));
    let revision = h.state().session.revision();
    open(&mut h);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().views.active.schematic.selected_leg.is_none());
    assert!(!free_end_mark(&h, at));
}

/// A preview line names at most five pins and labels and counts the rest; five or fewer are
/// all named.
#[test]
fn long_name_lists_are_capped() {
    let side = |names: usize| Side {
        wires: vec!["wire-1".into(), "wire-2".into()],
        names: (1..=names).map(|n| format!("U{n} pin 1")).collect(),
        ..Side::default()
    };
    assert_eq!(super::describe(&side(8)), "U1 pin 1, U2 pin 1, U3 pin 1, U4 pin 1, U5 pin 1 and 3 more (2 wires)");
    assert_eq!(super::describe(&side(5)), "U1 pin 1, U2 pin 1, U3 pin 1, U4 pin 1, U5 pin 1 (2 wires)");
    assert_eq!(super::describe(&Side { wires: vec!["wire-1".into()], ..Side::default() }), "1 wire");
}

/// Open Detach Branch in a second window and return to the main window to draw the dialog.
fn open_detached(h: &mut Harness<'_, PcbApp>) -> crate::editor_layout::HostId {
    let root = h.state().views.active.id();
    let junction = junction(h);
    let branch = branch(h);
    let revision = h.state().session.revision();

    let detached_host = h.state_mut().views.open_window(root).unwrap();
    let detached = h.state().views.hosts[&detached_host].focused;
    let leg = {
        let project = h.state().session.project().unwrap();
        crate::schematic_canvas::LegTarget::at_junction(project, &branch, junction, revision).unwrap()
    };
    h.state_mut().views.bind(detached);
    h.state_mut().begin_detach_branch(&leg);
    h.state_mut().views.bind(root);
    h.run();
    detached_host
}

/// Closing the source window disables Detach without claiming the project changed. Enter
/// cannot retarget the edit to the surviving window.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn closing_the_source_window_disables_detach_without_a_stale_project_warning() {
    let mut h = harness();
    let (junction, branch) = (junction(&h), branch(&h));
    let revision = h.state().session.revision();
    let host = open_detached(&mut h);
    let source = edit(&h).source.view();
    assert_eq!(source, h.state().views.hosts[&host].focused);
    h.state_mut().close_editor_host(host, &egui::Context::default());
    h.run();
    assert!(h.state().views.view(source).is_none());
    h.get_by_label("The source view closed. Cancel and reopen Detach Branch from a schematic view.");
    assert!(h.query_by_label_contains("The project changed").is_none());
    assert!(h.get_by_role_and_label(egui::Role::Button, "Detach").accesskit_node().is_disabled());
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::DetachBranch(_)));
    assert_eq!(h.state().session.revision(), revision);
    assert!(attached(&h, &branch, junction));
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.schematic.selected_leg.is_none());
}

/// Opening Detach Branch from a detached window binds its originating source view while the
/// dialog runs in the main window, so switching branches updates the detached canvas's free-end
/// mark and Cancel clears it without touching the main window's canvas.
#[test]
fn detached_window_branch_changes_and_cancel_update_the_source_canvas() {
    let mut h = harness();
    let root = h.state().views.active.id();
    let branch = branch(&h);
    let revision = h.state().session.revision();
    let host = open_detached(&mut h);
    let detached = h.state().views.hosts[&host].focused;

    assert!(matches!(h.state().dialog, Dialog::DetachBranch(_)));
    assert_eq!(h.state().views.active.id(), root);
    assert!(h.state().views.view(root).unwrap().schematic.selected_leg.is_none());
    let marked = h.state().views.view(detached).unwrap().schematic.selected_leg.as_ref().unwrap();
    assert_eq!(marked.wire, branch);
    assert!(marked.detaching);

    let other = edit(&h).branches.iter().find(|b| b.wire != branch).unwrap().clone();
    let row = format!("Choose branch {}", super::branch_text(&other));
    click(&mut h, &row);

    assert_eq!(chosen(&h), other.wire);
    assert_eq!(h.state().views.active.id(), root);
    assert!(h.state().views.view(root).unwrap().schematic.selected_leg.is_none());
    let updated = h.state().views.view(detached).unwrap().schematic.selected_leg.as_ref().unwrap();
    assert_eq!(updated.wire, other.wire);
    assert!(updated.detaching);
    assert_eq!(h.state().views.view(detached).unwrap().schematic.selection.single_wire(), Some(other.wire.as_str()));

    click(&mut h, "Cancel");

    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().views.active.id(), root);
    assert!(h.state().views.view(root).unwrap().schematic.selected_leg.is_none());
    assert!(h.state().views.view(detached).unwrap().schematic.selected_leg.is_none(), "Cancel must clear the detached canvas's free-end mark");
    assert_eq!(h.state().views.view(detached).unwrap().schematic.selection.single_wire(), Some(other.wire.as_str()));
}

/// A contact-style net label placed at the T-junction keeps a detached branch on the trunk net,
/// so the dialog shows the still-connected warning rather than claiming the branch separates.
#[test]
fn a_contact_net_label_at_the_junction_warns_the_branch_stays_connected() {
    let mut app = tee();
    let at = grid(1, 0);
    let revision = app.session.revision();
    let params = json!({"name":"SIG","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision});
    app.session.apply(pcbcraft_engine::net_labels::ADD, &params).unwrap();
    let mut h = harness_on(app);
    let branch = branch(&h);
    open(&mut h);
    assert_eq!(chosen(&h), branch);
    assert!(edit(&h).preview.as_ref().unwrap().still_connected);
    h.get_by_label("This branch still reaches the junction through another route.");
    assert!(h.query_by_label_contains("Stays connected at the junction:").is_some());
    assert!(h.query_by_label_contains("Separates with this branch:").is_none());
}

/// A format-7 symbol whose pins share a declared contact keeps a detached branch connected to
/// the junction through its sibling pin, so the dialog warns instead of showing separation.
#[test]
fn a_shared_symbol_contact_warns_the_branch_stays_connected() {
    let mut app = PcbApp::default();
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    app.session.apply("project.new", &json!({"name":"SharedContactDialog"})).unwrap();
    let revision = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::PLACE_SYMBOL,
            &json!({"definition":"resistor","x_nm":grid(6, 6).x_nm,"y_nm":grid(6, 6).y_nm,"expected_revision":revision}),
        )
        .unwrap();
    let mut saved = pcbcraft_engine::persistence::encode_documents(app.session.snapshot().unwrap()).unwrap();
    let (_, bytes) = saved.iter_mut().find(|(path, _)| path.starts_with("library/symbols/")).unwrap();
    let mut symbol: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    symbol["format"] = json!(pcbcraft_engine::library::SYMBOL_FORMAT_V7);
    let pins = symbol["units"][0]["pins"].as_array_mut().unwrap();
    let shared_at = pins[0]["at_nm"].clone();
    pins[1]["at_nm"] = shared_at;
    *bytes = serde_json::to_vec(&symbol).unwrap();
    let loaded = pcbcraft_engine::persistence::decode_documents(&saved).unwrap();
    app.session.open_snapshot(loaded);

    let pins = app.session.project().unwrap().symbols()[0].terminals();
    let pin1 = *pins.iter().find(|t| t.number() == "1").unwrap();
    let pin2 = *pins.iter().find(|t| t.number() == "2").unwrap();
    let shared_at = app.session.project().unwrap().terminal_position(pin1).unwrap();
    draw(&mut app, json!({"from":grid(-4, 0),"to":grid(6, 0),"bends":[]}));
    let trunk = app.session.project().unwrap().wires()[0].id();
    let b1 = if shared_at.x_nm == grid(1, 0).x_nm { vec![] } else { vec![Point { x_nm: grid(1, 0).x_nm, y_nm: shared_at.y_nm }] };
    draw(&mut app, json!({"from":{"wire":trunk,"at":grid(1, 0)},"to":WireEndpoint::Terminal(pin1).inspect(),"bends":b1,"auto_heal":false}));
    let junction = app.session.project().unwrap().junctions().find(|(_, at)| *at == grid(1, 0)).unwrap().0;
    draw(
        &mut app,
        json!({
            "from":{"junction":format!("junction-{junction}")},
            "to":WireEndpoint::Terminal(pin2).inspect(),
            "bends":[grid(1, -4), grid(10, -4), Point { x_nm: grid(10, 0).x_nm, y_nm: shared_at.y_nm }],
            "auto_heal":false,
        }),
    );

    let mut h = harness_on(app);
    let branch_wire = {
        let project = h.state().session.project().unwrap();
        project.wires().iter().find(|w| w.endpoints().contains(&WireEndpoint::Terminal(pin1))).unwrap().id()
    };
    let leg = {
        let state = h.state();
        crate::schematic_canvas::LegTarget::at_junction(state.session.project().unwrap(), &branch_wire, junction, state.session.revision()).unwrap()
    };
    h.state_mut().begin_detach_branch(&leg);
    h.run();

    assert_eq!(chosen(&h), branch_wire);
    assert!(edit(&h).preview.as_ref().unwrap().still_connected);
    h.get_by_label("This branch still reaches the junction through another route.");
}

/// When another unit of the same multi-unit part on a second sheet bridges the branch's pin back
/// to the trunk's pin, the dialog warns that the branch stays connected instead of claiming it
/// separates.
#[test]
fn a_cross_sheet_unit_alias_warns_the_branch_stays_connected() {
    let mut app = PcbApp::default();
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    app.session.apply("project.new", &json!({"name":"CrossSheetDialog"})).unwrap();
    app.session
        .execute(
            "library.load_source",
            &json!({"source":"junction-fixture","documents":{
                "library.json":include_str!("../../../../examples/native-parts/library.json"),
                "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
            }}),
        )
        .unwrap();
    let definition = app.session.libraries().symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = pcbcraft_engine::library::sources::symbol_digest(&definition).unwrap();
    let rev = app.session.revision();
    app.session
        .apply(
            pcbcraft_engine::PLACE_SYMBOL,
            &json!({
                "library":"parts-demo",
                "definition":"dual-amplifier",
                "definition_revision":1,
                "definition_digest":digest,
                "unit":"a",
                "x_nm":0,
                "y_nm":0,
                "expected_revision":rev,
            }),
        )
        .unwrap();
    let part = app.session.project().unwrap().symbols()[0].component_id();
    let rev = app.session.revision();
    app.session.apply(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Second","expected_revision":rev})).unwrap();
    let sheet1 = app.session.project().unwrap().sheets().next().unwrap().target;
    let sheet2 = app.session.project().unwrap().sheets().nth(1).unwrap().target;
    let rev = app.session.revision();
    app.session
        .apply(pcbcraft_engine::PLACE_UNIT, &json!({"sheet":sheet2.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0,"expected_revision":rev}))
        .unwrap();

    let s1 = app.session.project().unwrap().for_sheet(sheet1).unwrap();
    let u1a_pin3 = s1.symbols()[0].terminals().into_iter().find(|t| t.number() == "3").unwrap();
    let u1a_pin4 = s1.symbols()[0].terminals().into_iter().find(|t| t.number() == "4").unwrap();
    let (at_a3, at_a4) = (s1.terminal_position(u1a_pin3).unwrap(), s1.terminal_position(u1a_pin4).unwrap());
    let j_at = grid(-8, 0);
    draw(
        &mut app,
        json!({
            "sheet":sheet1.id(),
            "from":j_at,
            "to":WireEndpoint::Terminal(u1a_pin3).inspect(),
            "bends":[Point { x_nm: j_at.x_nm, y_nm: at_a3.y_nm }],
            "auto_heal":false,
        }),
    );
    let junction = app.session.project().unwrap().for_sheet(sheet1).unwrap().junctions().find(|(_, at)| *at == j_at).unwrap().0;
    draw(
        &mut app,
        json!({
            "sheet":sheet1.id(),
            "from":{"junction":format!("junction-{junction}")},
            "to":WireEndpoint::Terminal(u1a_pin4).inspect(),
            "bends":[Point { x_nm: j_at.x_nm, y_nm: at_a4.y_nm }],
            "auto_heal":false,
        }),
    );
    let s2 = app.session.project().unwrap().for_sheet(sheet2).unwrap();
    let u1b_pin3 = s2.symbols()[0].terminals().into_iter().find(|t| t.number() == "3").unwrap();
    let u1b_pin4 = s2.symbols()[0].terminals().into_iter().find(|t| t.number() == "4").unwrap();
    let (at_b3, at_b4) = (s2.terminal_position(u1b_pin3).unwrap(), s2.terminal_position(u1b_pin4).unwrap());
    draw(
        &mut app,
        json!({
            "sheet":sheet2.id(),
            "from":WireEndpoint::Terminal(u1b_pin3).inspect(),
            "to":WireEndpoint::Terminal(u1b_pin4).inspect(),
            "bends":[Point { x_nm: j_at.x_nm, y_nm: at_b3.y_nm }, Point { x_nm: j_at.x_nm, y_nm: at_b4.y_nm }],
            "auto_heal":false,
        }),
    );

    let mut h = harness_on(app);
    let branch_wire = {
        let project = h.state().session.project().unwrap().for_sheet(sheet1).unwrap();
        project.wires().iter().find(|w| w.endpoints().contains(&WireEndpoint::Terminal(u1a_pin3))).unwrap().id()
    };
    let leg = {
        let state = h.state();
        let project = state.session.project().unwrap().for_sheet(sheet1).unwrap();
        crate::schematic_canvas::LegTarget::at_junction(&project, &branch_wire, junction, state.session.revision()).unwrap()
    };
    h.state_mut().begin_detach_branch(&leg);
    h.run();

    assert_eq!(chosen(&h), branch_wire);
    assert!(edit(&h).preview.as_ref().unwrap().still_connected);
    h.get_by_label("This branch still reaches the junction through another route.");
}
