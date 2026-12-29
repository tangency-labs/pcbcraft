//! Properties edits the reference text settings of several selected footprints through one command.
use super::{board_tracks::routable, *};
use pcbcraft_engine::{SET_FOOTPRINT_REFERENCE_TEXT, board::reference::Text, persistence::encode_documents, schematic::Point};
use std::collections::BTreeSet;

/// One footprint's saved reference overrides and reference position.
fn local(h: &Harness<'_, PcbApp>, id: &str) -> (Option<Text>, Point) {
    let project = h.state().session.project().unwrap();
    let footprint = project.boards().next().unwrap().footprint(id).unwrap();
    (footprint.reference_text.clone(), footprint.reference_offset)
}

/// How many times the window paints `text`, such as a dropdown's shown choice or a field's hint.
fn painted(h: &Harness<'_, PcbApp>, text: &str) -> usize {
    let shapes = &h.output().shapes;
    shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(shape) if shape.galley.text() == text)).count()
}

/// With two footprints selected, a live client finds the reference settings by name, sees which
/// differ, and each named edit changes one setting on both footprints in one undo step. Positions
/// and custom text stay, Reset restores inheritance, and a refusal names the footprint and
/// leaves the board alone.
#[test]
fn properties_edit_reference_settings_of_several_footprints() {
    let mut h = routable();
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    let ids: Vec<String> = h.state().session.project().unwrap().boards().next().unwrap().footprints().map(|f| f.id.clone()).collect();
    let (first, second) = (ids[0].clone(), ids[1].clone());
    let own = json!({"text":"Local","font":"pcbcraft-stroke-1","size":{"height_nm":1_500_000,"stroke_width_nm":120_000}});
    let revision = h.state().session.revision();
    h.state_mut().run(
        SET_FOOTPRINT_REFERENCE_TEXT,
        &json!({"footprint":first,"appearance":own,"offset":{"x_nm":500_000,"y_nm":-250_000},"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    h.state_mut().views.active.board.selection = BTreeSet::from([first.clone(), second.clone()]);
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let command = |h: &mut Harness<'_, PcbApp>, command: &str, params: Value| -> Value {
        let ctx = h.ctx.clone();
        let result = pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":command,"params":params}}),
        )
        .unwrap();
        if let Some(live) = &h.state().live_control {
            let owner = live.automation_owner(false, live.current());
            h.state_mut().automation.authorize(owner);
        }
        result
    };
    let input = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| {
        command(h, id, params);
        for _ in 0..130 {
            let ctx = h.ctx.clone();
            let mut events = std::mem::take(h.input_mut());
            h.state_mut().automation_input(&ctx, &mut events);
            *h.input_mut() = events;
            h.step();
            if !h.state().automation.busy() {
                assert_eq!(command(h, "ui.inspect", json!({}))["operation"]["state"], "completed");
                h.run();
                return;
            }
        }
        panic!("UI input did not finish");
    };
    let scope = format!("reference_settings:{}", h.state().views.active.id().0);
    let target = |setting: &str| format!("{scope}:{setting}");
    let enabled = |h: &mut Harness<'_, PcbApp>, handle: &str| -> Option<bool> {
        let targets = command(h, "ui.handles", json!({"window":0,"prefix":"reference_settings:"}));
        targets["handles"].as_array().unwrap().iter().find(|target| target["name"] == handle).map(|target| target["enabled"] == true)
    };
    let click = |h: &mut Harness<'_, PcbApp>, handle: String| input(h, "ui.click", json!({"window":0,"target":{"handle":handle}}));
    let enter = |h: &mut Harness<'_, PcbApp>, handle: String, text: &str| {
        input(h, "ui.click", json!({"window":0,"target":{"handle":handle}}));
        input(h, "ui.text", json!({"window":0,"text":text}));
        input(h, "ui.key", json!({"window":0,"key":"Enter"}));
    };

    // Every setting is a named target. Only settings some footprint overrides offer a reset.
    for setting in ["visible", "font", "height", "stroke_width", "rotation", "align"] {
        assert_eq!(enabled(&mut h, &target(setting)), Some(true), "{setting}");
    }
    assert_eq!(enabled(&mut h, &target("reset_all")), Some(true));
    assert_eq!(enabled(&mut h, &target("font:reset")), Some(true));
    assert_eq!(enabled(&mut h, &target("rotation:reset")), Some(false));
    // Font, height and stroke width differ between the two footprints; the rest agree.
    assert_eq!(painted(&h, "Mixed"), 3, "font, height and stroke width");
    assert_eq!(h.get_by_label("Reference font").value().as_deref(), Some("Mixed"));
    assert_eq!(h.get_by_label("Reference visibility").value().as_deref(), Some("Shown"));
    assert_eq!(h.get_by_label("Reference height").value().as_deref(), Some(""));
    assert_eq!(h.get_by_label("Reference rotation").value().as_deref(), Some("0°"));

    // One choice changes the font of both and nothing else, in one undo step.
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let (old_first, old_second) = (local(&h, &first), local(&h, &second));
    click(&mut h, target("font"));
    click(&mut h, target("font:technical"));
    assert_eq!(h.state().message, None);
    let technical = Some("pcbcraft-technical-1".to_owned());
    assert_eq!(local(&h, &first), (Some(Text { font: technical.clone(), ..old_first.0.clone().unwrap() }), old_first.1));
    assert_eq!(local(&h, &second), (Some(Text { font: technical, ..Default::default() }), old_second.1));
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // Escape drops a typed height: no edit, the selection stays and the field shows Mixed again.
    let revision = h.state().session.revision();
    click(&mut h, target("height"));
    input(&mut h, "ui.text", json!({"window":0,"text":"3"}));
    assert_eq!(h.get_by_label("Reference height").value().as_deref(), Some("3"));
    input(&mut h, "ui.key", json!({"window":0,"key":"Escape"}));
    assert_eq!((h.state().session.revision(), h.state().message.clone()), (revision, None), "Escape applied the typed height");
    assert_eq!((local(&h, &first), local(&h, &second)), (old_first.clone(), old_second.clone()));
    assert_eq!(h.state().views.active.board.selection.len(), 2);
    assert_eq!(h.get_by_label("Reference height").value().as_deref(), Some(""));

    // A display unit change drops a typed length, so "0.1" typed as millimetres is never read as mils.
    click(&mut h, target("height"));
    input(&mut h, "ui.text", json!({"window":0,"text":"0.1"}));
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mil;
    h.run();
    input(&mut h, "ui.key", json!({"window":0,"key":"Enter"}));
    assert_eq!((h.state().session.revision(), h.state().message.clone()), (revision, None), "a length typed in millimetres was read in mils");
    assert_eq!((local(&h, &first), local(&h, &second)), (old_first.clone(), old_second.clone()));
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.run();

    // A typed height replaces "Mixed" on both; each footprint keeps its own stroke width.
    enter(&mut h, target("height"), "2");
    assert_eq!(h.state().message, None);
    let size = |h: &Harness<'_, PcbApp>, id: &str| local(h, id).0.unwrap().size.map(|size| (size.height_nm, size.stroke_width_nm));
    assert_eq!(size(&h, &first), Some((2_000_000, 120_000)));
    assert_eq!(size(&h, &second), Some((2_000_000, 150_000)));
    assert_eq!(h.get_by_label("Reference height").value().as_deref(), Some("2 mm"));

    // Reset returns one setting to its inherited value; Reset all keeps custom text and position.
    click(&mut h, target("size:reset"));
    assert_eq!((size(&h, &first), local(&h, &second).0), (None, None));
    assert_eq!(enabled(&mut h, &target("size:reset")), Some(false));
    click(&mut h, target("reset_all"));
    assert_eq!(local(&h, &first), (Some(Text { text: Some("Local".into()), ..Default::default() }), old_first.1));
    assert_eq!(enabled(&mut h, &target("reset_all")), Some(false));

    // A height one footprint's stroke cannot take changes nothing and names that footprint.
    let revision = h.state().session.revision();
    h.state_mut().run(
        SET_FOOTPRINT_REFERENCE_TEXT,
        &json!({"footprint":first,"appearance":{"size":{"height_nm":1_000_000,"stroke_width_nm":400_000}},"expected_revision":revision}),
    );
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let reference = h.state().session.project().unwrap().boards().next().unwrap().footprint(&first).unwrap().reference.into_owned();
    enter(&mut h, target("height"), "0.5");
    let refusal = h.state().message.clone().unwrap_or_default();
    assert!(refusal.contains(&format!("{reference} ({first})")) && !refusal.contains(&format!("({second})")), "{refusal}");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // A live client runs the same edit by command against the revision it read.
    let revision = h.state().session.revision();
    let hide = json!({"footprints":[first, second],"set":{"visible":false},"expected_revision":revision});
    command(&mut h, pcbcraft_engine::SET_FOOTPRINT_REFERENCE_SETTINGS, hide);
    h.run();
    for id in [&first, &second] {
        assert_eq!(local(&h, id).0.unwrap().visible, Some(false));
    }
    assert_eq!(h.get_by_label("Reference visibility").value().as_deref(), Some("Hidden"));
}

/// One selected footprint keeps its own Properties; the shared form needs two or more.
#[test]
fn one_selected_footprint_shows_no_shared_reference_settings() {
    let mut h = routable();
    let first = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id.clone();
    h.state_mut().views.active.board.selection = BTreeSet::from([first]);
    h.run();
    assert!(h.query_by_label("Reset all").is_none());
    assert!(h.query_by_label("Reference font").is_none());
}
