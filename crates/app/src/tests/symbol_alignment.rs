//! Align and distribute in the schematic Modify menu, driven as an MCP client drives the editor:
//! the menu rows are found through `ui.handles` and chosen with named UI input.
use super::*;
use pcbcraft_engine::{PLACE_SYMBOL, schematic::GRID_NM as G, selection::Selection};

/// Run an engine or UI command through the live editor dispatcher, as the MCP endpoint does.
fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let answer = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    let live = h.state().live_control.as_ref().unwrap();
    let owner = live.automation_owner(false, live.current());
    h.state_mut().automation.authorize(owner);
    answer.map_err(|error| error.to_string())
}

/// Click a named control through live UI automation and wait until the input retires.
fn live_click(h: &mut Harness<'_, PcbApp>, handle: &str) {
    command(h, "ui.click", json!({"window":0,"target":{"handle":handle}})).unwrap();
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        let status = command(h, "ui.inspect", Value::Null).unwrap();
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "{status}");
            h.run();
            return;
        }
    }
    panic!("Input did not retire: {handle}");
}

/// Whether the open Modify menu publishes `label` as a live target, and whether it is enabled.
fn menu_row(h: &mut Harness<'_, PcbApp>, label: &str) -> Option<bool> {
    let handles = command(h, "ui.handles", json!({"window":0,"prefix":"toolbar:Modify:menu:"})).unwrap();
    let name = format!("toolbar:Modify:menu:{label}");
    handles["handles"].as_array().unwrap().iter().find(|item| item["name"] == name.as_str()).map(|item| item["enabled"] == true)
}

/// Three capacitors at (0, 0), (4, 2) and (12, 0) grid steps with live control running.
fn harness_with_capacitors() -> (Harness<'static, PcbApp>, Vec<String>) {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Arrange"}));
    for (x, y) in [(0, 0), (4, 2), (12, 0)] {
        app.run(PLACE_SYMBOL, &json!({"definition":"capacitor","x_nm":x * G,"y_nm":y * G,"expected_revision":app.session.revision()}));
        assert_eq!(app.message, None);
    }
    let caps: Vec<_> = app.session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    (h, caps)
}

/// The symbols' origins in grid steps, in placement order.
fn origins(h: &Harness<'_, PcbApp>, caps: &[String]) -> Vec<(i64, i64)> {
    let project = h.state().session.project().unwrap();
    caps.iter().map(|cap| project.symbol(cap).unwrap().position).map(|at| (at.x_nm / G, at.y_nm / G)).collect()
}

/// Modify › Distribute Horizontally and Align to Top publish live targets, are disabled until
/// enough symbols are selected, and each runs as one undo step through the shared commands.
#[test]
fn modify_menu_aligns_and_distributes_selected_symbols_through_named_input() {
    let (mut h, caps) = harness_with_capacitors();
    h.state_mut().select(Selection { symbols: caps[..2].iter().cloned().collect(), ..Selection::default() });
    h.run();
    live_click(&mut h, "toolbar:Modify:menu");
    assert_eq!(menu_row(&mut h, "Align to Top"), Some(true), "two symbols can be aligned");
    assert_eq!(menu_row(&mut h, "Distribute Horizontally"), Some(false), "distributing needs three symbols");
    h.key_press(Key::Escape);
    h.run();

    h.state_mut().select(Selection { symbols: caps.iter().cloned().collect(), ..Selection::default() });
    h.run();
    let revision = h.state().session.revision();
    live_click(&mut h, "toolbar:Modify:menu");
    assert_eq!(menu_row(&mut h, "Distribute Horizontally"), Some(true));
    live_click(&mut h, "toolbar:Modify:menu:Distribute Horizontally");
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit");
    assert_eq!(origins(&h, &caps), [(0, 0), (6, 2), (12, 0)]);

    live_click(&mut h, "toolbar:Modify:menu");
    live_click(&mut h, "toolbar:Modify:menu:Align to Top");
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 2);
    assert_eq!(origins(&h, &caps), [(0, 0), (6, 0), (12, 0)]);

    command(&mut h, "edit.undo", json!({})).unwrap();
    h.run();
    assert_eq!(origins(&h, &caps), [(0, 0), (6, 2), (12, 0)], "Undo restores one step");
}
