//! Group Grab (G) on mixed box selections: attachments to unselected geometry stretch, internal
//! routes move rigidly, power symbols and named-net anchors keep their nets, Escape restores the
//! saved content, and a completed gesture previews its result and undoes as one step.
use super::*;
use pcbcraft_engine::{
    CONNECT_PINS, DRAW_WIRE, PLACE_RESISTOR, PLACE_SYMBOL,
    library::sources,
    net_labels, persistence,
    schematic::{GRID_NM, Point, WireEndpoint},
    selection::Selection,
};
use std::collections::BTreeSet;

/// Keep floating panels away from the real canvas.
fn editor() -> Harness<'static, PcbApp> {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.state_mut().properties_open = false;
    h.run();
    h
}

fn point(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// Resolve model coordinates through the active canvas instead of assuming pixel positions.
fn screen(h: &Harness<'_, PcbApp>, at: Point) -> egui::Pos2 {
    h.state().views.active.camera.screen(at, h.get_by_label("Schematic canvas").rect())
}

/// Run one shared command at the current revision and require it to succeed.
fn run(h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(command, &params);
    assert!(h.state().message.is_none(), "{command}: {:?}", h.state().message);
    h.run();
}

/// Place a horizontal resistor (pins at x-4 and x+4) and return its symbol ID.
fn resistor(h: &mut Harness<'_, PcbApp>, x: i64, y: i64) -> String {
    run(h, PLACE_RESISTOR, json!({"x_nm":x*GRID_NM,"y_nm":y*GRID_NM}));
    h.state().session.project().unwrap().symbols().last().unwrap().id()
}

/// Place a bundled power symbol whose single pin sits at its origin.
fn power(h: &mut Harness<'_, PcbApp>, definition: &str, value: &str, x: i64, y: i64) -> String {
    let d = h.state().session.libraries().latest_symbol("power", definition).unwrap();
    let digest = sources::symbol_digest(&d).unwrap();
    run(
        h,
        PLACE_SYMBOL,
        json!({"library":"power","definition":definition,"definition_revision":d.revision(),"definition_digest":digest,"value":value,"x_nm":x*GRID_NM,"y_nm":y*GRID_NM}),
    );
    h.state().session.project().unwrap().symbols().last().unwrap().id()
}

/// Place a named-net anchor and return its selection object ID and endpoint.
fn label(h: &mut Harness<'_, PcbApp>, name: &str, style: &str, x: i64, y: i64) -> (String, u64) {
    run(h, net_labels::ADD, json!({"name":name,"style":style,"x_nm":x*GRID_NM,"y_nm":y*GRID_NM}));
    let p = h.state().session.project().unwrap();
    let label = p.net_labels().iter().find(|label| label.name == name).unwrap();
    (label.object_id(), label.id)
}

fn pin(symbol: &str, terminal: &str) -> Value {
    json!({"symbol":symbol,"terminal":terminal})
}

/// Draw one straight wire between two endpoints, keeping both attachments.
fn wire(h: &mut Harness<'_, PcbApp>, from: Value, to: Value) {
    run(h, DRAW_WIRE, json!({"from":from,"to":to,"bends":[]}));
}

/// A left-to-right primary box, which selects only fully enclosed items.
fn box_select(h: &mut Harness<'_, PcbApp>, from: Point, to: Point) -> Selection {
    let (from, to) = (screen(h, from), screen(h, to));
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run();
    h.hover_at(to);
    h.run();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    h.state().views.active.schematic.selection.clone()
}

/// Readable endpoint names grouped by net, so two snapshots compare by electrical meaning.
fn nets(p: &pcbcraft_engine::Project) -> BTreeSet<BTreeSet<String>> {
    let c = p.connectivity();
    let mut ends: Vec<(WireEndpoint, String)> = p
        .symbols()
        .iter()
        .flat_map(|s| {
            s.terminals().into_iter().enumerate().map(|(i, t)| (WireEndpoint::Terminal(t), format!("{}:{}.{}", s.definition.id, s.id(), i + 1)))
        })
        .collect();
    ends.extend(p.net_labels().iter().map(|l| (WireEndpoint::NetLabel(l.id), format!("label {}", l.name))));
    let mut groups = std::collections::BTreeMap::<usize, BTreeSet<String>>::new();
    for (end, name) in ends {
        groups.entry(c.net_index_for_endpoint(end).unwrap_or(usize::MAX - groups.len())).or_default().insert(name);
    }
    groups.into_values().collect()
}

/// Painted polylines of the last frame.
fn painted_paths(h: &Harness<'_, PcbApp>) -> Vec<Vec<egui::Pos2>> {
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Path(path) => Some(path.points.clone()),
            egui::Shape::LineSegment { points, .. } => Some(points.to_vec()),
            _ => None,
        })
        .collect()
}

enum Finish {
    Click,
    Escape,
}

/// Press G with the pointer at `origin`, follow to `origin + delta`, then click or Escape.
/// Checks the gesture captured `items` as a connected grab and published nothing early.
/// Returns the snapshot before, the painted preview paths, the snapshot after and the revisions published.
fn grab(
    h: &mut Harness<'_, PcbApp>,
    items: &Selection,
    origin: Point,
    delta: (i64, i64),
    finish: Finish,
) -> (Arc<pcbcraft_engine::Project>, Vec<Vec<egui::Pos2>>, Arc<pcbcraft_engine::Project>, u64) {
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    h.hover_at(screen(h, origin));
    h.run();
    h.key_press(Key::G);
    h.run();
    assert!(
        matches!(&h.state().views.active.schematic.tool,Some(Tool::MoveItems{items:captured,pickup:true,disconnect:false,..}) if captured==items),
        "G must pick up the whole selection: {:?}",
        h.state().views.active.schematic.tool.is_some()
    );
    let to = screen(h, Point { x_nm: origin.x_nm + delta.0 * GRID_NM, y_nm: origin.y_nm + delta.1 * GRID_NM });
    h.hover_at(to);
    h.run();
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "hover must not publish");
    let preview = painted_paths(h);
    match finish {
        Finish::Click => {
            click_canvas_at(h, to);
            assert!(h.state().message.is_none(), "commit refused: {:?}", h.state().message);
        }
        Finish::Escape => {
            h.key_press(Key::Escape);
            h.run();
        }
    }
    assert!(h.state().views.active.schematic.tool.is_none());
    let published = h.state().session.revision() - revision;
    (before, preview, h.state().session.snapshot().unwrap(), published)
}

/// The shared contract of a completed connected group grab:
/// selected symbols and anchors translate, unselected ones stay, every wire keeps its identity
/// and both attachments, routes owned wholly by the selection translate rigidly, the nets are
/// unchanged, the preview frame already painted every committed route, and Undo/Redo restore
/// the exact saved content in one step each.
fn check_committed(
    h: &mut Harness<'_, PcbApp>,
    items: &Selection,
    delta: (i64, i64),
    before: &Arc<pcbcraft_engine::Project>,
    preview: &[Vec<egui::Pos2>],
    after: &Arc<pcbcraft_engine::Project>,
    _published: u64,
) {
    let shift = |at: Point| Point { x_nm: at.x_nm + delta.0 * GRID_NM, y_nm: at.y_nm + delta.1 * GRID_NM };
    let mut fails = Vec::new();
    for (old, new) in before.symbols().iter().zip(after.symbols()) {
        let expected = if items.symbols.contains(&old.id()) { shift(old.position) } else { old.position };
        if new.position != expected {
            fails.push(format!("symbol {} at {:?}, expected {:?}", old.id(), new.position, expected));
        }
    }
    for (old, new) in before.net_labels().iter().zip(after.net_labels()) {
        let expected = if items.net_labels.contains(&old.object_id()) { shift(old.at) } else { old.at };
        if new.at != expected {
            fails.push(format!("label {} at {:?}, expected {:?}", old.name, new.at, expected));
        }
    }
    let moving = |end: WireEndpoint| match end {
        WireEndpoint::Terminal(t) => before.symbols().iter().any(|s| items.symbols.contains(&s.id()) && s.terminals().contains(&t)),
        WireEndpoint::NetLabel(id) => before.net_labels().iter().any(|l| l.id == id && items.net_labels.contains(&l.object_id())),
        _ => false,
    };
    for old in before.wires() {
        let Some(new) = after.wires().iter().find(|w| w.id() == old.id()) else {
            fails.push(format!("wire {} was removed", old.id()));
            continue;
        };
        if new.endpoints() != old.endpoints() {
            fails.push(format!("wire {} attachments {:?} became {:?}", old.id(), old.endpoints(), new.endpoints()));
        }
        for end in old.endpoints() {
            let at = before.endpoint_position(end).unwrap();
            let expected = if moving(end) { shift(at) } else { at };
            if after.endpoint_position(end) != Some(expected) {
                fails.push(format!("wire {} end {end:?} at {:?}, expected {:?}", old.id(), after.endpoint_position(end), expected));
            }
        }
        let rigid: Vec<_> = before.wire_path(old).into_iter().map(shift).collect();
        if items.wires.contains(&old.id()) && old.endpoints().into_iter().all(&moving) && after.wire_path(new) != rigid {
            fails.push(format!("internal wire {} path {:?}, expected rigid {:?}", old.id(), after.wire_path(new), rigid));
        }
    }
    let added: Vec<_> = after.wires().iter().filter(|w| !before.wires().iter().any(|old| old.id() == w.id())).map(|w| w.id()).collect();
    if !added.is_empty() {
        fails.push(format!("wires added by the grab: {added:?}"));
    }
    let (old_nets, new_nets) = (nets(before), nets(after));
    if new_nets != old_nets {
        fails.push(format!(
            "nets changed: lost {:?} gained {:?}",
            old_nets.difference(&new_nets).collect::<Vec<_>>(),
            new_nets.difference(&old_nets).collect::<Vec<_>>()
        ));
    }
    for wire in after.wires() {
        let points: Vec<_> = after.wire_path(wire).into_iter().map(|at| screen(h, at)).collect();
        if !preview.iter().any(|path| path.len() == points.len() && path.iter().zip(&points).all(|(a, b)| a.distance(*b) < 0.5)) {
            fails.push(format!("preview frame did not paint committed wire {} path", wire.id()));
        }
    }
    for fail in &fails {
        eprintln!("FAIL: {fail}");
    }
    let committed = persistence::encode_documents(after.clone()).unwrap();
    click(h, "Undo");
    assert_same_content(before, &h.state().session.snapshot().unwrap());
    click(h, "Redo");
    assert_eq!(persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), committed);
    assert!(fails.is_empty(), "{} contract failures, first: {}", fails.len(), fails[0]);
}

/// Two selected resistors joined by an internal wire, one unselected resistor on an external wire.
fn chain(h: &mut Harness<'_, PcbApp>) -> (String, String, String) {
    let a = resistor(h, 0, 0);
    let b = resistor(h, 20, 0);
    let c = resistor(h, 60, 0);
    run(h, CONNECT_PINS, json!({"from":pin(&a,"2"),"to":pin(&b,"1")}));
    run(h, CONNECT_PINS, json!({"from":pin(&b,"2"),"to":pin(&c,"1")}));
    (a, b, c)
}

/// Cases a, b, g, h: the external wire to the unselected symbol stretches, the internal one is rigid.
#[test]
fn group_grab_stretches_external_wires_and_keeps_internal_ones_rigid() {
    let mut h = editor();
    let (a, b, _) = chain(&mut h);
    let items = box_select(&mut h, point(-9, -6), point(29, 6));
    assert_eq!(items.symbols, [a, b].into());
    assert_eq!(items.wires.len(), 1);
    let (before, preview, after, published) = grab(&mut h, &items, point(0, 0), (4, 6), Finish::Click);
    check_committed(&mut h, &items, (4, 6), &before, &preview, &after, published);
}

/// Case c: selected and unselected power and ground symbols stay on their pins and nets.
/// A vertical move keeps every stretched leg clear of other wires.
#[test]
fn group_grab_keeps_power_and_ground_symbols_attached() {
    let mut h = editor();
    let (a, b, _) = chain(&mut h);
    let gs = power(&mut h, "gnd", "GND", -4, -6);
    let vs = power(&mut h, "vcc-bar", "VCC", 24, -5);
    let vu = power(&mut h, "vcc-bar", "VCC", 16, -14);
    let gu = power(&mut h, "gnd", "GND", 24, 20);
    run(&mut h, CONNECT_PINS, json!({"from":pin(&a,"1"),"to":pin(&gs,"1")}));
    run(&mut h, CONNECT_PINS, json!({"from":pin(&b,"2"),"to":pin(&vs,"1")}));
    run(&mut h, CONNECT_PINS, json!({"from":pin(&b,"1"),"to":pin(&vu,"1")}));
    run(&mut h, CONNECT_PINS, json!({"from":pin(&a,"1"),"to":pin(&gu,"1")}));
    let items = box_select(&mut h, point(-9, -9), point(29, 12));
    assert_eq!(items.symbols, [a, b, gs, vs].into());
    let (before, preview, after, published) = grab(&mut h, &items, point(0, 0), (0, 6), Finish::Click);
    check_committed(&mut h, &items, (0, 6), &before, &preview, &after, published);
}

/// Case d: local and global named-net anchors, selected and unselected, at wire ends and on wires.
#[test]
fn group_grab_keeps_named_net_anchors_on_their_wires() {
    let mut h = editor();
    let (a, b, _) = chain(&mut h);
    let (_, inner) = label(&mut h, "INNER", "local", 4, 8);
    wire(&mut h, pin(&a, "2"), json!({"net_label":format!("net-label-{inner}")}));
    let (_, outer) = label(&mut h, "OUTER", "global", -20, 0);
    wire(&mut h, pin(&a, "1"), json!({"net_label":format!("net-label-{outer}")}));
    label(&mut h, "MID", "local", 10, 0);
    label(&mut h, "FAR", "global", 40, 0);
    let items = box_select(&mut h, point(-9, -6), point(29, 12));
    assert_eq!(items.symbols, [a, b].into());
    assert_eq!(items.net_labels.len(), 2, "INNER and MID");
    let (before, preview, after, published) = grab(&mut h, &items, point(0, 0), (4, 6), Finish::Click);
    check_committed(&mut h, &items, (4, 6), &before, &preview, &after, published);
}

/// Case d, unselected anchor lying on a stretched external wire, alone.
#[test]
fn group_grab_keeps_an_unselected_label_on_a_stretched_wire() {
    let mut h = editor();
    let (a, b, _) = chain(&mut h);
    label(&mut h, "FAR", "global", 30, 0);
    let items = box_select(&mut h, point(-9, -6), point(29, 6));
    assert_eq!(items.symbols, [a, b].into());
    let (before, preview, after, published) = grab(&mut h, &items, point(0, 0), (0, 6), Finish::Click);
    check_committed(&mut h, &items, (0, 6), &before, &preview, &after, published);
}

/// A selected label on a wire that stays behind cannot keep its contact, so that grab has no
/// valid preview: the group does not follow the pointer and the click ends the tool without
/// changing the design.
#[test]
fn group_grab_refuses_to_pull_a_selected_label_off_an_unselected_wire() {
    let mut h = editor();
    let (a, b, _) = chain(&mut h);
    label(&mut h, "N", "local", 45, 0);
    let items = box_select(&mut h, point(-9, -6), point(51, 6));
    assert_eq!(items.symbols, [a, b].into());
    assert_eq!((items.wires.len(), items.net_labels.len()), (1, 1));
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let auto_heal = h.state().preferences.auto_heal_wires;
    let refused = items.transformed(&before, point(0, 6), false, revision, auto_heal);
    assert!(matches!(&refused, Err(e) if e.to_string().contains("label N") && e.to_string().contains("Select the wire too")), "{refused:?}");
    h.hover_at(screen(&h, point(0, 0)));
    h.run();
    h.key_press(Key::G);
    h.run();
    let to = screen(&h, point(0, 6));
    h.hover_at(to);
    h.run();
    let moved_pin = screen(&h, point(4, 6));
    assert!(!painted_paths(&h).iter().any(|path| path.iter().any(|p| p.distance(moved_pin) < 0.5)), "no preview of the refused grab");
    click_canvas_at(&mut h, to);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.revision(), revision);
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A single symbol picked up with G keeps a fixed label on its stretched wire too.
#[test]
fn symbol_grab_keeps_an_unselected_label_on_a_stretched_wire() {
    let mut h = editor();
    let (_, b, _) = chain(&mut h);
    label(&mut h, "FAR", "global", 30, 0);
    let before = h.state().session.snapshot().unwrap();
    let origin = point(20, 0);
    h.hover_at(screen(&h, origin));
    h.run();
    h.key_press(Key::G);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Move { disconnect: false, pickup: true, .. })));
    let to = screen(&h, point(20, 6));
    h.hover_at(to);
    h.run();
    let preview = painted_paths(&h);
    click_canvas_at(&mut h, to);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let after = h.state().session.snapshot().unwrap();
    check_committed(&mut h, &Selection::one_symbol(b), (0, 6), &before, &preview, &after, 1);
}

/// Case d, hierarchical port: a wire from a selected pin to an unselected sheet pin stretches.
#[test]
fn group_grab_keeps_a_wire_to_an_unselected_sheet_pin() {
    let mut h = editor();
    let (a, b, _) = chain(&mut h);
    run(&mut h, pcbcraft_engine::hierarchy::CREATE_CHILD, json!({"name":"Child","x_nm":-60*GRID_NM,"y_nm":-30*GRID_NM}));
    let child = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    run(&mut h, pcbcraft_engine::hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"PORT","direction":"output","x_nm":0,"y_nm":0}));
    let p = h.state().session.project().unwrap();
    let port = WireEndpoint::SheetPin(p.sheet_pins(&p.sheet_symbols()[0]).next().unwrap().label.id);
    let at = p.endpoint_position(port).unwrap();
    let pin_a = p.symbols()[0].pins()[0];
    run(&mut h, DRAW_WIRE, json!({"from":port.inspect(),"to":pin(&a,"1"),"bends":[{"x_nm":pin_a.x_nm,"y_nm":at.y_nm}]}));
    let items = box_select(&mut h, point(-9, -6), point(29, 6));
    assert_eq!(items.symbols, [a, b].into());
    let (before, preview, after, published) = grab(&mut h, &items, point(0, 0), (4, 6), Finish::Click);
    check_committed(&mut h, &items, (4, 6), &before, &preview, &after, published);
}

/// Case e: a selected wire with a selected label on it, both ends on unselected pins.
#[test]
fn group_grab_of_a_wire_and_its_label_keeps_both_pins() {
    let mut h = editor();
    let d = resistor(&mut h, 0, 0);
    let e = resistor(&mut h, 30, 0);
    run(&mut h, CONNECT_PINS, json!({"from":pin(&d,"2"),"to":pin(&e,"1")}));
    label(&mut h, "MID", "local", 15, 0);
    let items = box_select(&mut h, point(4, -3), point(26, 3));
    assert!(items.symbols.is_empty());
    assert_eq!((items.wires.len(), items.net_labels.len()), (1, 1));
    let (before, preview, after, published) = grab(&mut h, &items, point(15, 0), (0, 6), Finish::Click);
    check_committed(&mut h, &items, (0, 6), &before, &preview, &after, published);
}

/// Case f: Escape after a preview leaves the saved content byte-identical and adds no history.
#[test]
fn group_grab_escape_restores_the_saved_content() {
    let mut h = editor();
    let (a, b, _) = chain(&mut h);
    let gs = power(&mut h, "gnd", "GND", -5, 6);
    run(&mut h, CONNECT_PINS, json!({"from":pin(&a,"1"),"to":pin(&gs,"1")}));
    let (_, outer) = label(&mut h, "OUTER", "global", -20, 0);
    wire(&mut h, pin(&a, "1"), json!({"net_label":format!("net-label-{outer}")}));
    let items = box_select(&mut h, point(-9, -6), point(29, 12));
    assert_eq!(items.symbols, [a, b, gs].into());
    let saved = persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let (_, _, after, published) = grab(&mut h, &items, point(0, 0), (4, 6), Finish::Escape);
    assert_eq!(published, 0);
    assert_eq!(persistence::encode_documents(after).unwrap(), saved);
}
