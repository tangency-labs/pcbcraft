//! Delete drops a new schematic item that still follows the pointer, and the shape being drawn
//! (#2283).
use super::*;
use crate::{hierarchy, sheet_graphics};
use pcbcraft_engine::{
    net_labels,
    schematic::{GRID_NM, Point},
};

/// An empty project with a clear canvas and the pointer over it.
fn empty_editor() -> Harness<'static, PcbApp> {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().browser.open = false;
    h.state_mut().properties_open = false;
    h.run();
    hover(&mut h, 0, 0);
    h
}

/// Move the pointer to a grid point of the schematic canvas.
fn hover(h: &mut Harness<'_, PcbApp>, x: i64, y: i64) {
    let rect = h.get_by_label("Schematic canvas").rect();
    let at = h.state().views.active.camera.screen(Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }, rect);
    h.hover_at(at);
    h.run();
}

/// Name a label in the dialog its key opened, so it follows the pointer.
fn name_label(h: &mut Harness<'_, PcbApp>, key: Key) {
    h.key_press(key);
    h.run();
    h.event(egui::Event::Text("SIG".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    hover(h, 4, 4);
}

fn tool<'a>(h: &'a Harness<'_, PcbApp>) -> Option<&'a Tool> {
    h.state().views.active.schematic.tool.as_ref()
}

/// Starts placing one kind of item.
type Begin = fn(&mut Harness<'_, PcbApp>);

/// Delete and Backspace drop each kind of new item and leave the project as it was.
#[test]
fn delete_drops_a_new_item_that_follows_the_pointer() {
    let begin: [(&str, Begin); 7] = [
        ("hierarchical label", |h| name_label(h, Key::H)),
        ("net label", |h| name_label(h, Key::L)),
        ("sheet", |h| h.state_mut().begin_hierarchy(hierarchy::Kind::Sheet)),
        ("text note", |h| {
            h.state_mut().begin_text();
            h.run();
            h.event(egui::Event::Text("Note".into()));
            h.run();
            click(h, "Place");
        }),
        ("bus entry", |h| h.state_mut().begin_bus_entry()),
        ("ground symbol", |h| {
            h.get_by_label("Place menu").scroll_to_me();
            h.run();
            click(h, "Place menu");
            click(h, "Ground");
        }),
        ("global label", |h| {
            h.state_mut().begin_net_label(net_labels::Style::Global);
            h.run();
            h.event(egui::Event::Text("SIG".into()));
            h.run();
            h.key_press(Key::Enter);
        }),
    ];
    for (name, begin) in begin {
        for key in [Key::Delete, Key::Backspace] {
            let mut h = empty_editor();
            let before = h.state().session.revision();
            begin(&mut h);
            h.run();
            assert!(tool(&h).is_some_and(Tool::places_new_item), "{name} follows the pointer");
            h.key_press(key);
            h.run();
            assert!(tool(&h).is_none(), "{key:?} drops the {name}");
            assert_eq!(h.state().message, None, "{name}");
            hover(&mut h, 6, 6);
            assert_eq!(h.state().session.revision(), before, "{name}");
        }
    }
}

/// Delete drops the shape drawn so far and keeps its tool; Backspace only removes the last point.
#[test]
fn delete_drops_a_started_drawing_and_keeps_the_tool() {
    let mut h = empty_editor();
    let before = h.state().session.revision();
    let point = |x, y| Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM };
    let begun = |h: &Harness<'_, PcbApp>| tool(h).is_some_and(|tool| tool.without_drawing().is_some());

    h.state_mut().views.active.schematic.tool = Some(Tool::Bus { revision: before, points: vec![point(0, 0), point(4, 0)] });
    h.run();
    h.key_press(Key::Backspace);
    h.run();
    assert!(matches!(tool(&h), Some(Tool::Bus { points, .. }) if points.len() == 1));
    h.key_press(Key::Delete);
    h.run();
    assert!(matches!(tool(&h), Some(Tool::Bus { points, .. }) if points.is_empty()));

    h.state_mut().begin_graphic(sheet_graphics::Kind::Line);
    h.run();
    for x in [0, 4] {
        hover(&mut h, x, 2);
        let at = h.ctx.input(|i| i.pointer.hover_pos()).unwrap();
        h.drag_at(at);
        h.run();
        h.drop_at(at);
        h.run();
    }
    assert!(begun(&h));
    h.key_press(Key::Delete);
    h.run();
    assert!(matches!(tool(&h), Some(Tool::Graphic { .. })) && !begun(&h));

    h.state_mut().begin_wire();
    h.run();
    hover(&mut h, 0, 4);
    let at = h.ctx.input(|i| i.pointer.hover_pos()).unwrap();
    h.drag_at(at);
    h.run();
    h.drop_at(at);
    h.run();
    hover(&mut h, 5, 4);
    assert!(begun(&h));
    h.key_press(Key::Delete);
    h.run();
    assert!(matches!(tool(&h), Some(Tool::Wire { start: None, .. })));
    assert_eq!(h.state().session.revision(), before, "nothing drawn reaches the project");
}

/// Delete while an existing label moves changes nothing: the label is neither dropped nor deleted.
#[test]
fn delete_leaves_a_moving_label_alone() {
    let mut h = empty_editor();
    let revision = h.state().session.revision();
    h.state_mut().run(net_labels::ADD, &json!({"name":"SIG","style":"local","x_nm":0,"y_nm":0,"expected_revision":revision}));
    h.run();
    let label = h.state().session.project().unwrap().net_labels()[0].clone();
    let revision = h.state().session.revision();
    h.state_mut().views.active.schematic.tool =
        Some(Tool::NetLabel { label, revision, orient_to_pin: false, drag: None, nudge: Point { x_nm: 0, y_nm: 0 } });
    hover(&mut h, 4, 4);
    h.key_press(Key::Delete);
    h.run();
    assert!(matches!(tool(&h), Some(Tool::NetLabel { .. })));
    assert_eq!(h.state().session.revision(), revision);
}
