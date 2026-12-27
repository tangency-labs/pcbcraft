//! The fitted ribbon (#993): every command stays reachable in order at every width, under the
//! same live name, and a named click reaches a folded command in one input call.
use super::*;
use pcbcraft_chrome::workspace::RIBBON_MORE_TARGET;

/// Schematic Capture groups as (group, buttons on the row, every command in order).
const CAPTURE: &[(&str, usize, &[&str])] = &[
    ("Place", 3, &["Symbol", "Ground", "Text"]),
    ("Connect", 4, &["Wire", "No connect", "Bus", "Net label"]),
    ("Clipboard", 2, &["Copy", "Paste", "Cut", "Paste Options…", "Save as Block…", "Insert Block…", "Duplicate"]),
    (
        "Modify",
        4,
        &[
            "Move",
            "Rotate",
            "Mirror X",
            "Mirror Y",
            "Delete",
            "Slice",
            "Heal",
            "Label Pins…",
            "Clean Up Wires…",
            "Find and Replace…",
            "Auto-heal wires",
        ],
    ),
    ("PCB", 1, &["Update PCB"]),
];

/// PCB Layout groups in the same form; Modify's alignment entries are left out.
const LAYOUT: &[(&str, usize, &[&str])] = &[
    ("Place", 2, &["Footprint", "Zone"]),
    ("Route", 3, &["Track", "Via", "Router Settings", "Follow circle", "Radius track", "Pair", "Track group", "Tune length"]),
    ("Board", 5, &["Update PCB", "Setup", "Pour copper", "Remove pours", "Output Setup", "Renumber by position…"]),
    ("Clipboard", 2, &["Copy", "Paste", "Cut", "Paste Options…", "Duplicate"]),
    ("Modify", 3, &["Move", "Rotate", "Flip", "Delete", "Merge Tracks", "Straighten Tracks…", "Arrange on Circle…", "Place Array…"]),
];

/// What `ui.handles` lists under a prefix: visible names with their centre's x, and folded
/// names with the control that reveals them.
struct Listed {
    visible: Vec<(String, f64)>,
    folded: Vec<(String, String)>,
}

fn listed(h: &mut Harness<'_, PcbApp>, prefix: &str) -> Listed {
    let handles = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
    let name = |t: &Value, key: &str| t[key].as_str().unwrap().to_owned();
    Listed {
        visible: handles["handles"].as_array().unwrap().iter().map(|t| (name(t, "name"), t["x"].as_f64().unwrap())).collect(),
        folded: handles["folded"].as_array().unwrap().iter().map(|t| (name(t, "name"), name(t, "reveal"))).collect(),
    }
}

/// Every command is listed exactly once, as a button or folded into its group's drop-down or
/// the » menu; buttons keep the commands' order from left to right, and only trailing groups
/// are in the » menu. Returns how many button commands are folded.
fn assert_reachable_in_order(listed: &Listed, groups: &[(&str, usize, &[&str])]) -> usize {
    let (mut last_x, mut in_more, mut folded_buttons) = (f64::NEG_INFINITY, false, 0);
    for (group, buttons, commands) in groups {
        let mut group_in_more = false;
        for (index, command) in commands.iter().enumerate() {
            let name = format!("toolbar:{group}:{command}");
            let visible: Vec<_> = listed.visible.iter().filter(|(n, _)| *n == name).collect();
            let folded: Vec<_> = listed.folded.iter().filter(|(n, _)| *n == name).collect();
            assert_eq!(visible.len() + folded.len(), 1, "{name}: visible {visible:?}, folded {folded:?}");
            if let Some((_, x)) = visible.first() {
                assert!(index < *buttons, "{name} is a menu entry but has a button");
                assert!(*x > last_x, "{name} is out of order");
                last_x = *x;
            }
            if let Some((_, reveal)) = folded.first() {
                assert!(*reveal == format!("toolbar:{group}:menu") || reveal == RIBBON_MORE_TARGET, "{name} revealed by {reveal}");
                group_in_more |= reveal == RIBBON_MORE_TARGET;
                folded_buttons += usize::from(index < *buttons);
            }
        }
        assert!(!in_more || group_in_more, "{group} is on the row after a group in the » menu");
        in_more |= group_in_more;
    }
    folded_buttons
}

/// Schematic Capture keeps every command at a wide and a narrow width, in both themes: all
/// buttons show when there is room, and the narrow row folds some without losing any.
#[test]
fn schematic_ribbon_keeps_every_command_reachable_in_order() {
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        for (width, folds) in [(1600., false), (640., true)] {
            let mut h = ready();
            h.set_size(egui::vec2(width, 850.));
            h.state_mut().preferences.theme = theme;
            h.run();
            click_handle(&mut h, "tab:Capture");
            let folded = assert_reachable_in_order(&listed(&mut h, "toolbar:"), CAPTURE);
            assert_eq!(folded > 0, folds, "{folded} button commands folded at {width}");
        }
    }
}

/// PCB Layout keeps its commands in order at both widths, beside or above the persistent
/// routing size fields, which stay on screen.
#[test]
fn pcb_ribbon_keeps_commands_and_fields_reachable() {
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        for width in [1600., 700.] {
            let mut h = ready_board();
            h.set_size(egui::vec2(width, 850.));
            h.state_mut().preferences.theme = theme;
            h.run();
            click_handle(&mut h, "tab:Layout");
            assert_reachable_in_order(&listed(&mut h, "toolbar:"), LAYOUT);
            let view = h.state().views.active.id().0;
            let fields = listed(&mut h, &format!("routing_size:{view}:"));
            for kind in ["width", "via"] {
                assert!(fields.visible.iter().any(|(name, _)| *name == format!("routing_size:{view}:{kind}")), "{kind} field at {width}");
            }
            // One named click opens Router Settings whether its button is shown or folded.
            click_handle(&mut h, "toolbar:Route:Router Settings");
            assert!(h.state().views.active.board.router_settings_open);
        }
    }
}

/// Route › Pair's width, gap and corner radius take the place of the track and via sizes, and all
/// three stay on screen at a narrow width.
#[test]
fn pair_fields_stay_on_screen_at_every_width() {
    for width in [1600., 1280., 700.] {
        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(width, 850.));
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        h.state_mut().automation.observing = true;
        h.run();
        click_handle(&mut h, "tab:Layout");
        click_handle(&mut h, "toolbar:Route:Pair");
        assert!(h.state().views.active.board.tracks.pair.tool);
        let view = h.state().views.active.id().0;
        let fields = listed(&mut h, &format!("routing_size:{view}:"));
        let names: Vec<_> = fields.visible.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(names, ["pair_width", "pair_gap", "pair_radius"].map(|kind| format!("routing_size:{view}:{kind}")), "at {width}");
    }
}

/// Route › Track group's fields stay on screen at a narrow width, and its canvas menu names its rows.
#[test]
fn track_group_fields_and_menu_are_live_targets() {
    for width in [1600., 700.] {
        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(width, 850.));
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        h.state_mut().automation.observing = true;
        h.run();
        click_handle(&mut h, "tab:Layout");
        click_handle(&mut h, "toolbar:Route:Track group");
        assert!(h.state().views.active.board.tracks.bundle.tool);
        let view = h.state().views.active.id().0;
        let fields = listed(&mut h, &format!("routing_size:{view}:"));
        let names: Vec<_> = fields.visible.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(names, ["group_width", "group_gap", "group_radius"].map(|kind| format!("routing_size:{view}:{kind}")), "at {width}");
        for row in ["Keep pad spacing", "Cancel"] {
            command(&mut h, "ui.click", json!({"window":0,"button":"right","target":{"handle":format!("canvas:{view}")}})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            h.run();
            let rows = listed(&mut h, &format!("canvas_menu:{view}:route_bundle:"));
            let wider = format!("canvas_menu:{view}:route_bundle:Wider gap around this net");
            assert!(rows.visible.iter().any(|(name, _)| *name == wider), "shown away from a pad as well");
            click_handle(&mut h, &format!("canvas_menu:{view}:route_bundle:{row}"));
        }
        assert!(!h.state().views.active.board.tracks.bundle.tool);
    }
}

/// The corner radius joins the track width and the via size while the track tool is armed, and all
/// three stay on screen at a narrow width.
#[test]
fn track_fields_stay_on_screen_at_every_width() {
    for width in [1600., 1280., 700.] {
        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(width, 850.));
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        h.state_mut().automation.observing = true;
        h.run();
        click_handle(&mut h, "tab:Layout");
        click_handle(&mut h, "toolbar:Route:Track");
        assert!(h.state().views.active.board.tracks.tool);
        let view = h.state().views.active.id().0;
        let fields = listed(&mut h, &format!("routing_size:{view}:"));
        let names: Vec<_> = fields.visible.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(names, ["width", "via", "corner_radius"].map(|kind| format!("routing_size:{view}:{kind}")), "at {width}");
    }
}

/// Radius routing and its radius/sweep fields remain reachable through named input in both
/// themes, including the narrow ribbon's folded action menu.
#[test]
fn radius_routing_has_named_controls_in_both_themes() {
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        let mut h = ready_board();
        h.state_mut().preferences.theme = theme;
        h.set_size(egui::vec2(700., 850.));
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::INITIALIZE_BOARD_SETUP,
            &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}),
        );
        h.run();
        // This fixture starts with technical layers; configure copper and make Top active.
        h.get_by_label("Activate layer Top").click();
        h.run();
        click_handle(&mut h, "tab:Layout");
        click_handle(&mut h, "toolbar:Route:Radius track");
        assert!(h.state().views.active.board.tracks.radius.active);
        let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"router:radius:"})).unwrap();
        for name in ["router:radius:value", "router:radius:sweep", "router:radius:close"] {
            assert!(handles["handles"].as_array().unwrap().iter().any(|h| h["name"] == name), "{handles}");
        }
        click_handle(&mut h, "router:radius:sweep");
        click_handle(&mut h, "router:radius:sweep:counterclockwise");
        click_handle(&mut h, "router:radius:close");
        assert!(h.state().views.active.board.tracks.radius.active);
        assert!(!h.state().views.active.board.router_settings_open);
        h.state_mut().start_circle_route();
        h.run();
        let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"router:guide:"})).unwrap();
        for name in ["router:guide:clearance", "router:guide:side", "router:guide:sweep", "router:guide:close"] {
            assert!(handles["handles"].as_array().unwrap().iter().any(|h| h["name"] == name), "{handles}");
        }
        click_handle(&mut h, "router:guide:side");
        click_handle(&mut h, "router:guide:side:inside");
        click_handle(&mut h, "router:guide:close");
    }
}

/// As the window narrows, Modify first collapses to one button and later moves into the »
/// menu. In both layouts one `ui.click` on a command in Modify's drop-down (Auto-heal wires)
/// opens the menu that holds it and runs it; `ui.at` refuses it and names the control to open.
#[test]
fn a_named_click_reaches_a_command_in_a_collapsed_group_and_in_the_more_menu() {
    let mut h = ready();
    click_handle(&mut h, "tab:Capture");
    let mut reached = [false, false];
    for width in [760., 700., 640., 600., 560., 520., 480., 440., 400., 360., 320.] {
        h.set_size(egui::vec2(width, 850.));
        h.run();
        let listed = listed(&mut h, "toolbar:");
        let reveal = listed.folded.iter().find(|(name, _)| name == "toolbar:Modify:Auto-heal wires").map(|(_, reveal)| reveal.clone());
        let collapsed = listed.visible.iter().any(|(name, _)| name == "toolbar:Modify:collapsed");
        let layout = match reveal.as_deref() {
            Some(RIBBON_MORE_TARGET) => 1,
            Some("toolbar:Modify:menu") if collapsed => 0,
            _ => continue,
        };
        if reached[layout] {
            continue;
        }
        let refused = command(&mut h, "ui.at", json!({"window":0,"handle":"toolbar:Modify:Auto-heal wires"})).unwrap_err();
        assert!(refused.contains("folded") && refused.contains(reveal.as_deref().unwrap_or_default()), "{refused}");
        let before = h.state().preferences.auto_heal_wires;
        let revision = h.state().session.revision();
        command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Modify:Auto-heal wires"}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed", "at {width}");
        h.run();
        assert_eq!(h.state().preferences.auto_heal_wires, !before, "at {width}");
        assert_eq!(h.state().session.revision(), revision);
        reached[layout] = true;
    }
    assert_eq!(reached, [true, true], "Modify should collapse and then move into the » menu");
}

/// A folded click cancelled before the next paint leaves its menu closed: the reveal lapses
/// with its ticket, so neither the menu nor the command acts on cancelled input.
#[test]
fn a_cancelled_folded_click_does_not_open_its_menu() {
    let mut h = ready();
    click_handle(&mut h, "tab:Capture");
    h.set_size(egui::vec2(320., 850.));
    h.run();
    let folded = |h: &mut Harness<'_, PcbApp>| listed(h, "toolbar:").folded.iter().any(|(name, _)| name == "toolbar:Modify:Auto-heal wires");
    assert!(folded(&mut h), "Auto-heal wires is folded at this width");
    let before = h.state().preferences.auto_heal_wires;
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Modify:Auto-heal wires"}})).unwrap();
    let cancelled = command(&mut h, "ui.cancel", json!({})).unwrap();
    assert_eq!(cancelled["operation"]["state"], "cancelled");
    for _ in 0..3 {
        h.run();
    }
    assert!(folded(&mut h), "the menu holding it stays closed");
    assert_eq!(h.state().preferences.auto_heal_wires, before);
}

/// A folded command that is disabled is refused before any input is queued, as a disabled
/// button is, and a click on a folded name never reaches another command.
#[test]
fn a_disabled_folded_command_is_refused_without_queueing_input() {
    let mut h = ready();
    click_handle(&mut h, "tab:Capture");
    // Slice needs a selected wire leg; it is only ever in Modify's drop-down.
    let listed = listed(&mut h, "toolbar:Modify:");
    assert!(listed.folded.iter().any(|(name, _)| name == "toolbar:Modify:Slice"), "{:?}", listed.folded);
    let refused = command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Modify:Slice"}})).unwrap_err();
    assert!(refused.contains("disabled"), "{refused}");
    assert!(h.state().automation.job.is_none());
}
