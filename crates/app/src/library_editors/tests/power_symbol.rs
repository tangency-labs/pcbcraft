//! Making a symbol a power symbol through the named controls a live MCP client uses.
use super::*;

/// Run one live command as an attached client and keep its input authorized.
fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Value {
    let ctx = h.ctx.clone();
    let result = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    )
    .unwrap();
    if let Some(live) = &h.state().live_control {
        let owner = live.automation_owner(false, live.current());
        h.state_mut().automation.authorize(owner);
    }
    result
}

/// Click a named target and wait until the input is delivered.
fn click_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    command(h, "ui.click", json!({"window":0,"target":{"handle":handle}}));
    for _ in 0..130 {
        let ctx = h.ctx.clone();
        let mut input = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut input);
        *h.input_mut() = input;
        h.step();
        if !h.state().automation.busy() {
            assert_eq!(command(h, "ui.inspect", json!({}))["operation"]["state"], "completed");
            h.run();
            return;
        }
    }
    panic!("UI input did not finish");
}

/// The checkbox, the pin choice and each pin are named targets. One Apply sets the role, the pin
/// and the exclusions as one revision, and one Undo takes all of them back.
#[test]
fn named_power_symbol_controls_apply_and_undo_as_one_step() {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600.0, 950.0));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"symbol"})).unwrap();
    h.run();
    let id = *h.state().library_editors.documents.keys().next_back().unwrap();
    let before = h.state().library_editors.documents[&id].session.snapshot();
    let revision = h.state().library_editors.documents[&id].session.revision();
    let base = format!("definition_properties:{}:main:definition", h.state().views.active.id().0);

    click_handle(&mut h, &format!("{base}:power_symbol"));
    click_handle(&mut h, &format!("{base}:power_pin"));
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{base}:power_pin:")}));
    let mut names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, [format!("{base}:power_pin:1"), format!("{base}:power_pin:2")]);
    click_handle(&mut h, &format!("{base}:power_pin:2"));
    click_handle(&mut h, &format!("{base}:apply"));

    let session = &h.state().library_editors.documents[&id].session;
    assert_eq!(session.revision(), revision + 1);
    let native = session.snapshot().export_native().unwrap();
    assert_eq!(native["behavior"], json!({"type":"power","terminal":"2"}));
    assert_eq!(native["defaults"]["metadata"]["attributes"]["exclude_from_board"], true);

    h.state_mut().library_editors.edit(id, revision + 1, Action::Undo).unwrap();
    let undone = h.state().library_editors.documents[&id].session.snapshot();
    assert_eq!((&undone.behavior, &undone.defaults), (&before.behavior, &before.defaults));
}
