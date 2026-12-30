//! The Auto-heal wires preference over live MCP (#61): `app.set_preferences` sets it and
//! `inspect_editor` reports it as `auto_heal_wires`, in step with the Modify menu toggle. It
//! never touches the document, and a command's own `auto_heal` keeps its meaning.
use super::*;

/// What `inspect_editor` reports for the preference.
fn inspected(h: &Harness<'_, PcbApp>) -> Value {
    crate::window_commands::inspect_editor(h.state())["preferences"]["auto_heal_wires"].clone()
}

/// The preference as the next start of the editor reads it from the saved settings.
fn remembered(h: &Harness<'_, PcbApp>) -> bool {
    crate::preferences::Preferences::parse(&h.state().preferences.to_text()).auto_heal_wires
}

/// The command and the Modify menu toggle change one setting: each reads what the other set,
/// and inspection and the saved settings follow both. Neither changes the project, its
/// revision, its unsaved state or its history.
#[test]
fn the_command_and_the_ribbon_toggle_share_one_inspected_setting() {
    let mut h = ready();
    click_handle(&mut h, "tab:Capture");
    let project = h.state().session.snapshot().unwrap();
    let document = document_state(&h);
    assert_eq!(inspected(&h), true, "on by default");

    command(&mut h, "app.set_preferences", json!({"auto_heal_wires": false})).unwrap();
    h.run();
    assert!(!h.state().preferences.auto_heal_wires);
    assert_eq!(inspected(&h), false);
    assert!(!remembered(&h));

    click_handle(&mut h, "toolbar:Modify:Auto-heal wires");
    assert_eq!(inspected(&h), true, "the toggle turns on what the command turned off");
    assert!(remembered(&h));
    click_handle(&mut h, "toolbar:Modify:Auto-heal wires");
    assert_eq!(inspected(&h), false);

    command(&mut h, "app.set_preferences", json!({"auto_heal_wires": true})).unwrap();
    h.run();
    assert!(h.state().preferences.auto_heal_wires, "the command turns on what the toggle turned off");
    assert_eq!(inspected(&h), true);
    command(&mut h, "app.set_preferences", json!({"auto_heal_wires": true})).unwrap();
    assert_eq!(inspected(&h), true, "sending the current value keeps it");
    command(&mut h, "app.set_preferences", json!({"auto_heal_wires": false, "units": "mm"})).unwrap();
    command(&mut h, "app.set_preferences", json!({"units": "mil"})).unwrap();
    assert_eq!(inspected(&h), false, "a call that does not name it keeps it");

    assert!(std::sync::Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
    assert_eq!(document_state(&h), document);
}

/// A value that is not a boolean is refused with the reason before anything changes,
/// including a valid setting sent in the same call.
#[test]
fn a_value_that_is_not_a_boolean_changes_nothing() {
    let mut h = ready();
    let before = (h.state().preferences.clone(), document_state(&h));
    for bad in [json!("off"), json!(0), Value::Null, json!({"enabled": false})] {
        let refused = command(&mut h, "app.set_preferences", json!({"auto_heal_wires": bad, "units": "mm"})).unwrap_err();
        assert!(refused.contains("`auto_heal_wires` must be true or false"), "{bad}: {refused}");
        assert_eq!((h.state().preferences.clone(), document_state(&h)), before, "{bad}");
    }
    assert_eq!(inspected(&h), true);
}

/// The preference is what the editor's own controls pass. A command sent over the live
/// connection keeps its own `auto_heal`, on when left out, whatever the preference is.
#[test]
fn a_live_command_keeps_its_own_auto_heal_whatever_the_preference_is() {
    use pcbcraft_engine::{DRAW_WIRE, schematic::GRID_NM as G};
    let at = |x: i64, y: i64| json!({"x_nm": x * G, "y_nm": y * G});
    // A route with a detour, set by `preference`, then a shortcut across the detour: healed,
    // the shortcut replaces the detour; kept, the loop stays as more wires. Returns the wire
    // count after the shortcut, sent by a live client or (`editor`) by the editor's own path.
    let wires_after_shortcut = |preference: bool, auto_heal: Option<bool>, editor: bool| {
        let mut h = ready();
        command(&mut h, "app.set_preferences", json!({"auto_heal_wires": preference})).unwrap();
        let detour = [at(6, 20), at(6, 26), at(-4, 26), at(-4, 32)];
        let route =
            json!({"from": at(-10, 20), "to": at(20, 32), "bends": detour, "auto_heal": true, "expected_revision": h.state().session.revision()});
        command(&mut h, DRAW_WIRE, route).unwrap();
        let wire = h.state().session.project().unwrap().wires().last().unwrap().id();
        let mut shortcut = json!({"from": {"wire": wire, "at": at(6, 26)}, "to": {"wire": wire, "at": at(6, 32)}, "bends": [], "expected_revision": h.state().session.revision()});
        if let Some(auto_heal) = auto_heal {
            shortcut["auto_heal"] = json!(auto_heal);
        }
        if editor {
            assert!(h.state_mut().run_project_command(DRAW_WIRE, &shortcut, None).is_none());
        } else {
            command(&mut h, DRAW_WIRE, shortcut).unwrap();
        }
        h.state().session.project().unwrap().wires().len()
    };
    let healed = wires_after_shortcut(true, Some(true), false);
    let kept = wires_after_shortcut(true, Some(false), false);
    assert!(healed < kept, "healing removes the detour: {healed} wires against {kept}");
    for preference in [true, false] {
        assert_eq!(wires_after_shortcut(preference, None, false), healed, "a live command heals by default with the preference {preference}");
        assert_eq!(wires_after_shortcut(preference, Some(true), false), healed, "preference {preference}");
        assert_eq!(wires_after_shortcut(preference, Some(false), false), kept, "preference {preference}");
        assert_eq!(
            wires_after_shortcut(preference, Some(!preference), true),
            if preference { kept } else { healed },
            "the editor keeps a given value too"
        );
    }
    assert_eq!(wires_after_shortcut(true, None, true), healed, "the editor's own edit heals with the preference on");
    assert_eq!(wires_after_shortcut(false, None, true), kept, "the editor's own edit follows the preference the command set");
}
