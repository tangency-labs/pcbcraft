use super::*;
use crate::tests::click;

/// Page navigation uses a rail on wide hosts and the same labelled chooser on compact hosts.
/// Advance bounded frames because an active file spinner intentionally never becomes idle.
fn page(h: &mut Harness<'_, PcbApp>, title: &str) {
    if h.query_by_label("Board setup page").is_some() {
        h.get_by_label("Board setup page").click();
        h.run_steps(2);
    }
    h.get_by_role_and_label(egui::accesskit::Role::Button, title).click();
    h.run_steps(2);
}

/// Copper counts all use the schema's single chooser, including the former starter presets.
fn count(h: &mut Harness<'_, PcbApp>, count: u64) {
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Copper layers").click();
    h.run();
    h.get_by_label(&count.to_string()).scroll_to_me();
    h.run();
    click(h, &count.to_string());
}

use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP,
    persistence::{decode_documents, encode_documents},
};

/// Exercise the real board ribbon and modal without a platform window or filesystem writes.
fn harness(width: f32) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.start_new_project_in(Workspace::Board);
    let mut h = Harness::builder().with_size(egui::vec2(width, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Replace or clear one real field through ordinary editing keys, retaining its accessible name.
fn replace(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(text);
    h.run();
}

/// Physical-stack role and group controls stage one shared edit and one Undo restores both.
#[test]
fn layer_group_controls_apply_and_undo_one_complete_candidate() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Board setup");
    page(&mut h, "Physical stackup");
    h.get_by_role_and_label(egui::Role::TextInput, "Top thickness").click();
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Copper role").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Copper role").click();
    h.run();
    click(&mut h, "Plane");
    h.get_by_label("Add group").scroll_to_me();
    h.run();
    click(&mut h, "Add group");
    replace(&mut h, "Group name", "Return layers");
    h.get_by_role_and_label(egui::Role::CheckBox, "Top").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::Role::CheckBox, "Top").click();
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Apply board setup");
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    let top = setup.copper_stack().next().unwrap();
    assert_eq!(top.role, Some(CopperRole::Plane));
    assert_eq!(setup.stackup().layer_groups[0].name, "Return layers");
    assert_eq!(setup.stackup().layer_groups[0].layers, vec![top.layer]);
    let grouped = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let board_path = h.state().session.project().unwrap().board_document_path().unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&grouped[&board_path]).unwrap()["format"],
        pcbcraft_engine::persistence::CURRENT_BOARD_FORMAT
    );
    click(&mut h, "Board setup");
    page(&mut h, "Physical stackup");
    h.get_by_label("Remove group").scroll_to_me();
    h.run();
    click(&mut h, "Remove group");
    click(&mut h, "Apply board setup");
    assert!(h.state().session.project().unwrap().board_setup().unwrap().stackup().layer_groups.is_empty());
    let cleared = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&cleared[&board_path]).unwrap()["format"],
        pcbcraft_engine::persistence::CURRENT_BOARD_FORMAT
    );
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), grouped);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Setup choices use the available value column; the prompt and standard preset names must
/// remain readable on both page layouts instead of clipping inside a default-width combo.
#[test]
fn stackup_dropdown_keeps_prompt_and_preset_names_readable() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        click(&mut h, "Board setup");
        page(&mut h, "Physical stackup");
        let untruncated = |h: &Harness<'_, PcbApp>, label: &str| {
            let text = h
                .output()
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{width}: missing {label}"));
            assert!(!text.galley.elided, "{width}: {label} must fit the field");
        };
        untruncated(&h, "Choose preset…");
        h.get_by_role_and_label(egui::Role::ComboBox, "Starting stackup").click();
        h.run();
        for preset in pcbcraft_engine::board::setup::StackupPreset::ALL {
            untruncated(&h, preset.name());
        }
    }
}

/// Setup creation is an explicit undoable edit; opening/cancelling does not dirty the project.
#[test]
fn board_setup_creation_cancel_and_undo_use_real_controls() {
    for (width, copper) in [(1200.0, 2), (700.0, 8)] {
        let mut h = harness(width);
        let before = h.state().session.inspect();
        click(&mut h, "Board setup");
        click(&mut h, "Cancel");
        assert_eq!(h.state().session.inspect(), before);
        click(&mut h, "Board setup…");
        count(&mut h, copper);
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        assert_eq!(setup.layers().iter().filter(|l| l.purpose == LayerPurpose::Copper).count(), copper as usize);
        assert_eq!(setup.stackup().strata[0].thickness_nm(), Some(35_000));
        if copper == 2 {
            assert_eq!(setup.laminate_thickness_nm(), Some(1_600_000));
        }
        let expected = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let roundtrip = decode_documents(&expected).unwrap();
        assert_eq!(encode_documents(roundtrip).unwrap(), expected);
        click(&mut h, "Undo");
        assert!(h.state().session.project().unwrap().board_setup().is_none());
        click(&mut h, "Redo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), expected);
    }
}

/// Short modals keep actions and editable names reachable. Escape dismisses the page chooser
/// before the draft, and dismissing the draft preserves the applied board setup.
#[test]
fn short_board_setup_forms_keep_actions_and_names_reachable() {
    let mut h = harness(700.0);
    h.set_size(egui::vec2(700.0, 520.0));
    h.run();
    click(&mut h, "Board setup");
    count(&mut h, 4);
    click(&mut h, "Apply board setup");
    click(&mut h, "Board setup");
    let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700.0, 520.0));
    assert!(viewport.contains_rect(h.get_by_label("Apply board setup").rect()));
    assert!(viewport.contains_rect(h.get_by_label("Cancel").rect()));
    assert!(h.get_by_label("Layer name Top").rect().width() > 200.0);
    page(&mut h, "Physical stackup");
    assert!(h.get_by_label("Top thickness").rect().width() > 100.0);
    assert!(viewport.contains_rect(h.get_by_label("Apply board setup").rect()));
    let before = h.state().session.inspect();
    click(&mut h, "Board setup page");
    h.get_by_label("Profiles");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert!(h.query_by_label("Profiles").is_none());
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.inspect(), before);
}

/// Wide but short windows retain the rail; scrolling its last page into view must expose a
/// clickable row inside the navigation viewport without changing the document.
#[test]
fn short_wide_setup_navigation_reaches_rule_pages() {
    for height in [360., 420.] {
        let mut h = harness(1200.);
        h.set_size(egui::vec2(1200., height));
        h.run();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        assert!(h.query_by_label("Board setup page").is_none());
        h.get_by_role_and_label(egui::Role::Button, "Net classes").scroll_to_me();
        h.run();
        assert!(crate::tests::fully_visible(&h, "Net classes"), "{height}: last navigation row must scroll into view");
        click(&mut h, "Net classes");
        click(&mut h, "New class");
        h.get_by_role_and_label(egui::Role::TextInput, "Class name");
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Invalid names cannot commit, while one valid name/thickness edit retains all IDs and is one undo step.
#[test]
fn board_setup_names_and_stackup_validate_before_atomic_apply() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let ids: Vec<_> = h.state().session.project().unwrap().board_setup().unwrap().layers().iter().map(|l| l.id).collect();
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name Top", "Bottom");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    replace(&mut h, "Layer name Top", "Signal");
    page(&mut h, "Physical stackup");
    replace(&mut h, "Signal thickness", "0");
    click(&mut h, "Apply board setup");
    assert_eq!(h.state().session.revision(), revision);
    replace(&mut h, "Signal thickness", "0.035 mm");
    replace(&mut h, "Dielectric 1 thickness", "1.53 mm");
    replace(&mut h, "Bottom thickness", "0.035 mm");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    assert_eq!(setup.layers().iter().map(|l| l.id).collect::<Vec<_>>(), ids);
    assert!(setup.layers().iter().any(|l| l.name == "Signal"));
    assert_eq!(setup.laminate_thickness_nm(), Some(1_600_000));
    assert_eq!(h.state().session.revision(), revision + 1);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Populated boards explicitly create setup through the same binding-resolution command;
/// existing names remain editable, and layer-membership changes retain the engine's guard.
#[test]
fn populated_board_setup_retains_engine_layer_binding_boundaries() {
    for initialized in [false, true] {
        let mut h = harness(1200.0);
        if initialized {
            click(&mut h, "Board setup");
            click(&mut h, "Apply board setup");
        }
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision}));
        let revision = h.state().session.revision();
        let symbol = h.state().session.project().unwrap().symbols().first().unwrap().id().to_owned();
        h.state_mut().run(
            pcbcraft_engine::PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0,"expected_revision":revision}),
        );
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        h.run();
        let before = h.state().session.inspect();
        click(&mut h, "Board setup");
        if initialized {
            assert!(h.query_by_label("Add layer").is_some());
        }
        if initialized {
            replace(&mut h, "Layer name Top", "Signal");
            click(&mut h, "Apply board setup");
            assert!(matches!(h.state().dialog, Dialog::None));
            assert!(h.state().session.project().unwrap().board_setup().unwrap().layers().iter().any(|l| l.name == "Signal"));
        } else {
            count(&mut h, 4);
            click(&mut h, "Apply board setup");
            assert!(matches!(h.state().dialog, Dialog::None));
            let after = h.state().session.inspect();
            assert_eq!(after["project"]["board"]["footprints"], before["project"]["board"]["footprints"]);
            assert_eq!(after["project"]["schematic"], before["project"]["schematic"]);
            assert!(h.state().session.project().unwrap().board_setup().is_some());
            click(&mut h, "Undo");
            assert!(h.state().session.project().unwrap().board_setup().is_none());
            click(&mut h, "Redo");
            click(&mut h, "Board setup");
            replace(&mut h, "Layer name Top", "Signal");
            click(&mut h, "Apply board setup");
            assert!(matches!(h.state().dialog, Dialog::None));
        }
    }
}

/// A newly staged technical layer has no model effect until Apply, and a concurrent edit cannot
/// turn its old form into authority over the new project revision.
#[test]
fn technical_layer_draft_and_stale_form_preserve_authored_data() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name", "Assembly notes");
    click(&mut h, "Add layer");
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name", "Assembly notes");
    click(&mut h, "Add layer");
    click(&mut h, "Apply board setup");
    assert!(
        h.state()
            .session
            .project()
            .unwrap()
            .board_setup()
            .unwrap()
            .layers()
            .iter()
            .any(|l| l.name == "Assembly notes" && l.purpose == LayerPurpose::User)
    );
    click(&mut h, "Board setup");
    h.state_mut().run("project.rename", &json!({"name":"Changed while editing"}));
    h.run();
    let current = h.state().session.inspect();
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert_eq!(h.state().session.inspect(), current);
    click(&mut h, "Cancel");
}

/// Untouched unit strings retain nanometer precision and existing dielectric tolerance metadata.
#[test]
fn rounded_display_does_not_rewrite_exact_setup_dimensions() {
    let mut s = pcbcraft_engine::Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let mut value = serde_json::to_value(s.project().unwrap().board_setup().unwrap()).unwrap();
    value["stackup"]["strata"][0]["thickness_nm"] = json!(1_234_567);
    value["stackup"]["strata"][1]["thickness_nm"] = json!(1_000_000);
    value["stackup"]["strata"][1]["thickness_tolerance_nm"] = json!(100_000);
    s.apply(SET_BOARD_SETUP, &json!({"setup":value,"expected_revision":s.revision()})).unwrap();
    let setup = s.project().unwrap().board_setup().unwrap();
    for unit in [units::Unit::Mm, units::Unit::Mil] {
        assert_eq!(&Candidate::new(setup.clone(), unit).value(unit).unwrap(), setup);
    }
}

/// Material characterization is staged through real controls and pinned by explicit revision;
/// changing copper count and adding Tg/Dk/Df never commits until the overall Apply action.
#[test]
fn expanded_count_and_sourced_material_reports_use_the_real_form() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    count(&mut h, 6);
    click(&mut h, "Apply board setup");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Board setup");
    count(&mut h, 8);
    page(&mut h, "Materials");
    click(&mut h, "Add material");
    click(&mut h, "Technical properties");
    for (label, value) in [
        ("Material name", "Test laminate"),
        ("Tg (°C)", "180"),
        ("Dk", "4.2"),
        ("Df", "0.018"),
        ("Frequency (Hz)", "1000000000"),
        ("Source document", "Original test specification"),
    ] {
        replace(&mut h, label, value);
    }
    for (field, choice) in [("Tg method", "DSC"), ("Basis", "Typical")] {
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, field).scroll_to_me();
        h.run();
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, field).click();
        h.run();
        click(&mut h, choice);
    }
    h.get_by_label("Save material to draft").scroll_to_me();
    h.run();
    click(&mut h, "Save material to draft");
    assert_eq!(h.state().session.revision(), revision);
    if let Dialog::BoardSetup(edit) = &h.state().dialog {
        assert!(edit.material_edit.is_none(), "{:?}", edit.error);
        assert_eq!(edit.candidate.materials.len(), 2);
    }
    page(&mut h, "Physical stackup");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Dielectric 1").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Construction").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Construction").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Core").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Material specification").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Material specification").click();
    h.run();
    click(&mut h, "Test laminate · r1");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    assert_eq!(setup.stackup().strata.len(), 15);
    let material = setup.materials().iter().find(|m| m.name == "Test laminate").unwrap();
    assert_eq!(material.tg[0].temperature_milli_c, 180000);
    assert_eq!(material.dielectric[0].dk_millionths, Some(4200000));
    assert_eq!(material.dielectric[0].df_millionths, Some(18000));
    assert!(
        matches!(&setup.stackup().strata[1],Stratum::Dielectric{construction:Some(Construction::Core{material:Some(reference),..}),..} if *reference==material.reference())
    );
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&bytes).unwrap()).unwrap(), bytes);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Thickness fitting preserves locked dielectric dimensions and all copper, distributes the
/// exact residual nanometers, and rejects impossible targets without partial draft changes.
#[test]
fn dielectric_fitting_respects_locks_and_rejects_invalid_targets() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    count(&mut h, 6);
    click(&mut h, "Apply board setup");
    click(&mut h, "Board setup");
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    let candidate = &mut edit.candidate;
    for i in (0..candidate.thickness.len()).step_by(2) {
        candidate.thickness[i] = Length::new(Some(35000), edit.unit);
    }
    let Stratum::Dielectric { id, .. } = candidate.setup.stackup().strata[1] else { panic!("gap") };
    candidate.thickness[1] = Length::new(Some(300000), edit.unit);
    edit.locked.insert(id.to_string());
    edit.target_thickness = "1.6 mm".into();
    edit.fit().unwrap();
    let value = edit.candidate.value(edit.unit).unwrap();
    assert_eq!(value.laminate_thickness_nm(), Some(1600000));
    assert_eq!(value.stackup().strata[1].thickness_nm(), Some(300000));
    edit.target_thickness = "0.1 mm".into();
    assert!(edit.fit().is_err());
    assert_eq!(edit.candidate.value(edit.unit).unwrap(), value);
    edit.target_thickness = "-1 mm".into();
    assert!(edit.fit().is_err());
    assert_eq!(edit.candidate.value(edit.unit).unwrap(), value);
}

/// Navigating between layer and print pages retains a single draft; invalid print settings
/// publish neither edit, and a successful Apply/Undo changes and restores them together.
#[test]
fn layer_and_silkscreen_drafts_share_validation_and_undo() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        click(&mut h, "Board setup");
        click(&mut h, "Apply board setup");
        assert!(h.query_by_label("Edit silkscreen settings").is_none());
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        click(&mut h, "Board setup…");
        replace(&mut h, "Layer name Top", "Signal");
        page(&mut h, "Silkscreen");
        replace(&mut h, "Stroke width", "2 mm");
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        replace(&mut h, "Stroke width", "0.2 mm");
        page(&mut h, "Board editor layers");
        assert_eq!(h.get_by_label("Layer name Top").value().as_deref(), Some("Signal"));
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().session.revision(), revision + 1);
        assert_eq!(h.state().session.inspect()["project"]["board"]["silkscreen"]["stroke_width_nm"], 200_000);
        click(&mut h, "Undo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A board without saved setup opens the complete form immediately. All pages share one
/// disposable draft, and reopening after Apply exposes the same controls and adopted values.
#[test]
fn first_and_subsequent_setup_openings_share_the_complete_editor() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup…");
        assert!(h.get_by_label("Board setup…").rect().height() >= pcbcraft_chrome::Tokens::get().control_height);
        h.get_by_label("Apply board setup");
        replace(&mut h, "Layer name Top", "Signal");
        page(&mut h, "Physical stackup");
        replace(&mut h, "Signal thickness", "0.035 mm");
        page(&mut h, "Silkscreen");
        replace(&mut h, "Text height", "1.2 mm");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Board setup…");
        replace(&mut h, "Layer name Top", "Signal");
        page(&mut h, "Silkscreen");
        replace(&mut h, "Text height", "1.2 mm");
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        click(&mut h, "Board setup…");
        assert_eq!(h.get_by_label("Layer name Signal").value().as_deref(), Some("Signal"));
        page(&mut h, "Silkscreen");
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Text height");
        click(&mut h, "Cancel");
        click(&mut h, "Undo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Profile imports preview only in their owning form; Apply/Undo share the existing board
/// transaction. Closing/reopening, stale revisions and lost workers cannot adopt old results.
#[test]
fn profile_import_is_staged_revision_checked_and_owned_by_its_form() {
    use pcbcraft_engine::board::setup::{StackupPreset, profile::SetupProfile};
    let mut h = harness(1200.);
    let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let source =
        h.state().session.project().unwrap().boards().next().unwrap().setup_draft(2).unwrap().with_starting_stackup(StackupPreset::Fr4TwoOz).unwrap();
    let profile = SetupProfile::new("Shared heavy copper".into(), source, Default::default()).unwrap();
    click(&mut h, "Board setup");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::Imported(Box::new(profile.clone())))).unwrap();
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    page(&mut h, "Profiles");
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Profile name").value().as_deref(), Some("Shared heavy copper"));
    click(&mut h, "Apply board setup");
    assert_eq!(h.state().session.project().unwrap().board_setup().unwrap().stackup().strata[0].thickness_nm(), Some(70000));
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    click(&mut h, "Board setup");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    click(&mut h, "Cancel");
    assert!(h.state().board_profile_files.busy());
    send.send(Ok(profile_io::Outcome::Imported(Box::new(profile.clone())))).unwrap();
    click(&mut h, "Board setup");
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.profile_name, "Board setup");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    h.state_mut().run("project.rename", &json!({"name":"Changed while importing"}));
    assert!(h.state().message.is_none());
    send.send(Ok(profile_io::Outcome::Imported(Box::new(profile)))).unwrap();
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.profile_name, "Board setup");
    assert!(edit.error.as_ref().unwrap().contains("project or view changed"));
    click(&mut h, "Cancel");
    click(&mut h, "Undo");
    click(&mut h, "Board setup");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    drop(send);
    h.run();
    assert!(!h.state().board_profile_files.busy());
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert!(edit.error.as_ref().unwrap().contains("worker stopped"));
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
}

/// An abandoned picker reserves the one file slot, but only its owning form waits to Apply.
/// A reopened form can commit initial or existing setup without adopting the old result.
#[test]
fn abandoned_profile_job_does_not_block_reopened_setup_apply() {
    use pcbcraft_engine::board::setup::{StackupPreset, profile::SetupProfile};
    for width in [1200., 700.] {
        for initialized in [false, true] {
            let mut h = harness(width);
            click(&mut h, "Board setup");
            if initialized {
                click(&mut h, "Apply board setup");
                click(&mut h, "Board setup");
            }
            let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            let source = h
                .state()
                .session
                .project()
                .unwrap()
                .boards()
                .next()
                .unwrap()
                .setup_draft(2)
                .unwrap()
                .with_starting_stackup(StackupPreset::Fr4TwoOz)
                .unwrap();
            let profile = SetupProfile::new("Abandoned import".into(), source, Default::default()).unwrap();
            let (ticket, send) = h.state_mut().board_profile_files.stand_in();
            let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
            edit.profile_ticket = Some(ticket);
            h.run();
            assert!(h.get_by_label("Apply board setup").accesskit_node().is_disabled());
            click(&mut h, "Cancel");
            click(&mut h, "Board setup");
            assert!(h.state().board_profile_files.busy());
            assert!(!h.get_by_label("Apply board setup").accesskit_node().is_disabled());
            page(&mut h, "Profiles");
            assert!(h.get_by_label("Import profile…").accesskit_node().is_disabled());
            assert!(h.get_by_label("Export profile…").accesskit_node().is_disabled());
            page(&mut h, "Board editor layers");
            replace(&mut h, "Layer name Top", "Signal");
            click(&mut h, "Apply board setup");
            assert!(matches!(h.state().dialog, Dialog::None));
            assert!(h.state().board_profile_files.busy());
            let setup = h.state().session.project().unwrap().board_setup().unwrap();
            assert!(setup.layers().iter().any(|layer| layer.name == "Signal"));
            assert_eq!(setup.stackup().strata[0].thickness_nm(), Some(35_000));
            let after = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            send.send(Ok(profile_io::Outcome::Imported(Box::new(profile)))).unwrap();
            click(&mut h, "Board setup");
            assert!(!h.state().board_profile_files.busy());
            let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
            assert_eq!(edit.profile_name, "Board setup");
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), after);
            click(&mut h, "Cancel");
            click(&mut h, "Undo");
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
}

/// Blank, malformed and out-of-range silkscreen dimensions explain the preview failure before
/// Apply. Apply/export share that error and cannot change authored bytes or launch a file job.
#[test]
fn silkscreen_validation_is_visible_before_apply_and_export() {
    for width in [1200., 700.] {
        for initialized in [false, true] {
            let mut h = harness(width);
            click(&mut h, "Board setup");
            if initialized {
                click(&mut h, "Apply board setup");
                click(&mut h, "Board setup");
            }
            let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            let revision = h.state().session.revision();
            page(&mut h, "Silkscreen");
            for (label, value, error) in [
                ("Text height", "", "Enter a text height."),
                ("Stroke width", "", "Enter a stroke width."),
                ("Pad clearance", "", "Enter a pad clearance."),
                ("Stroke width", "nope", "Invalid stroke width: Enter a number, such as 20 mil or 0.5 mm"),
                (
                    "Stroke width",
                    "2 mm",
                    "silkscreen requires positive text height up to 10 mm, stroke width up to half the text height, and clearance from 0 to 10 mm",
                ),
            ] {
                let original = h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).value().unwrap();
                replace(&mut h, label, value);
                h.get_by_label(error);
                assert_eq!(h.state().session.revision(), revision);
                click(&mut h, "Apply board setup");
                let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
                assert_eq!(edit.error.as_deref(), Some(error));
                assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
                page(&mut h, "Profiles");
                click(&mut h, "Export profile…");
                assert!(!h.state().board_profile_files.busy());
                let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
                assert_eq!(edit.error.as_deref(), Some(error));
                page(&mut h, "Silkscreen");
                replace(&mut h, label, &original);
            }
            click(&mut h, "Cancel");
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
}

/// Family and copper presets stay disposable until Apply, reuse immutable catalog pins, and
/// make no supplier measurements. Custom material editing keeps characterization optional.
#[test]
fn starting_material_and_copper_presets_stage_real_board_settings() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        page(&mut h, "Materials");
        click(&mut h, "Use High-Tg FR-4");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Use High-Tg FR-4");
        let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
        assert_eq!(edit.candidate.materials.len(), 2);
        assert!(edit.candidate.materials.iter().all(|m| m.tg.is_empty() && m.dielectric.is_empty()));
        click(&mut h, "Add material");
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Material name");
        assert!(h.query_by_role_and_label(egui::accesskit::Role::TextInput, "Tg (°C)").is_none());
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Board setup");
        page(&mut h, "Physical stackup");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Starting stackup").click();
        h.run();
        click(&mut h, "FR-4 · 2 oz copper · 1.6 mm");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Apply board setup");
        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        assert_eq!(setup.stackup().strata[0].thickness_nm(), Some(70000));
        assert_eq!(setup.laminate_thickness_nm(), Some(1600000));
        click(&mut h, "Undo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Embedded rule pages retain Setup navigation and publish the same one-step commands,
/// without applying an untouched initial layer/stackup suggestion.
#[test]
fn design_rules_pages_share_setup_host_and_command_history() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        page(&mut h, "Board defaults");
        h.run();
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Use built-in defaults");
        replace(&mut h, "Copper clearance", "0.4 mm");
        click(&mut h, "Apply board defaults");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert!(h.state().session.project().unwrap().board_setup().is_none());
        assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().effective_rules().values.clearance_nm, 400000);
        click(&mut h, "Cancel");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Board setup");
        page(&mut h, "Net classes");
        h.run();
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Signal");
        click(&mut h, "Copper clearance");
        replace(&mut h, "Copper clearance value", "0.35 mm");
        click(&mut h, "Save class");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert_eq!(h.state().session.project().unwrap().net_classes().definitions[0].name, "Signal");
        assert!(h.state().session.project().unwrap().board_setup().is_none());
        click(&mut h, "Cancel");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Page switches retain all fields; successful rule saves advance only the host's own revision,
/// leaving staged layer/stackup edits available for a subsequent explicit setup Apply.
#[test]
fn design_rules_pages_retain_drafts_across_owned_saves() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        replace(&mut h, "Layer name Top", "My copper");
        page(&mut h, "Board defaults");
        click(&mut h, "Use built-in defaults");
        replace(&mut h, "Copper clearance", "0.4 mm");
        page(&mut h, "Net classes");
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Signal");
        click(&mut h, "Copper clearance");
        replace(&mut h, "Copper clearance value", "0.35 mm");
        page(&mut h, "Board defaults");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance").value().as_deref(), Some("0.4 mm"));
        click(&mut h, "Apply board defaults");
        page(&mut h, "Net classes");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Class name").value().as_deref(), Some("Signal"));
        click(&mut h, "Save class");
        page(&mut h, "Board editor layers");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Layer name Top").value().as_deref(), Some("My copper"));
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        let project = h.state().session.project().unwrap();
        assert_eq!(
            project
                .board_setup()
                .unwrap()
                .layers()
                .iter()
                .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front))
                .unwrap()
                .name,
            "My copper"
        );
        assert_eq!(project.net_classes().definitions[0].name, "Signal");
        for _ in 0..3 {
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
        }
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Setup Apply cannot close over unsaved rule drafts; subsequent rule saves retain authority,
/// and native reopen sees all three explicit edits through their existing shared commands.
#[test]
fn setup_apply_keeps_pending_rule_pages_open() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name Top", "Saved copper");
    page(&mut h, "Board defaults");
    click(&mut h, "Use built-in defaults");
    replace(&mut h, "Copper clearance", "0.4 mm");
    page(&mut h, "Net classes");
    click(&mut h, "New class");
    replace(&mut h, "Class name", "Power");
    click(&mut h, "Copper clearance");
    replace(&mut h, "Copper clearance value", "0.5 mm");
    page(&mut h, "Board editor layers");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert!(h.state().session.project().unwrap().net_classes().definitions.is_empty());
    page(&mut h, "Net classes");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Class name").value().as_deref(), Some("Power"));
    click(&mut h, "Save class");
    page(&mut h, "Board defaults");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance").value().as_deref(), Some("0.4 mm"));
    click(&mut h, "Apply board defaults");
    click(&mut h, "Cancel");
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&bytes).unwrap();
    assert_eq!(
        reopened
            .board_setup()
            .unwrap()
            .layers()
            .iter()
            .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front))
            .unwrap()
            .name,
        "Saved copper"
    );
    assert_eq!(reopened.net_classes().definitions[0].name, "Power");
    assert_eq!(reopened.boards().next().unwrap().effective_rules().values.clearance_nm, 400000);
}

/// Partial invalid edits survive navigation and Cancel discards every uncommitted page.
/// An external edit never receives the owned-save rebinding used by these embedded editors.
#[test]
fn design_rules_pages_preserve_invalid_fields_and_refuse_external_revisions() {
    for width in [1200., 700.] {
        let mut h = harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        replace(&mut h, "Layer name Top", "Pending");
        page(&mut h, "Silkscreen");
        replace(&mut h, "Text height", "invalid");
        page(&mut h, "Net classes");
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Signal");
        click(&mut h, "Copper clearance");
        replace(&mut h, "Copper clearance value", "invalid");
        page(&mut h, "Board defaults");
        click(&mut h, "Use built-in defaults");
        replace(&mut h, "Copper clearance", "invalid");
        page(&mut h, "Silkscreen");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Text height").value().as_deref(), Some("invalid"));
        page(&mut h, "Net classes");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance value").value().as_deref(), Some("invalid"));
        assert!(h.get_by_role_and_label(egui::Role::Button, "Save class").accesskit_node().is_disabled());
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Cancel");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click(&mut h, "Board setup");
        page(&mut h, "Net classes");
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Preserved");
        h.state_mut().run("project.rename", &json!({"name":"Concurrent edit"}));
        h.run();
        let concurrent = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        page(&mut h, "Board defaults");
        page(&mut h, "Net classes");
        assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Class name").value().as_deref(), Some("Preserved"));
        assert!(h.get_by_role_and_label(egui::Role::Button, "Save class").accesskit_node().is_disabled());
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), concurrent);
    }
}

/// Page-local cancellation does not discard another setup page's pending fields.
#[test]
fn embedded_rule_reverts_keep_other_setup_drafts() {
    let mut h = harness(700.);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Board setup");
    replace(&mut h, "Layer name Top", "Keep this");
    page(&mut h, "Net classes");
    click(&mut h, "New class");
    replace(&mut h, "Class name", "Discard this");
    click(&mut h, "Discard class changes");
    assert!(h.query_by_label("Class name").is_none());
    assert!(!h.get_by_role_and_label(egui::Role::Button, "New class").accesskit_node().is_disabled());
    page(&mut h, "Board defaults");
    click(&mut h, "Use built-in defaults");
    replace(&mut h, "Copper clearance", "invalid");
    click(&mut h, "Revert changes");
    assert!(h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance").accesskit_node().is_disabled());
    page(&mut h, "Board editor layers");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Layer name Top").value().as_deref(), Some("Keep this"));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Invalid first-board settings remain a disposable draft; error correction creates the
/// configured board in one edit. The existing board-rule pages wait for physical ownership.
#[test]
fn first_board_setup_rejects_invalid_fields_without_creating_ownership() {
    let mut app = PcbApp::default();
    app.start_new_project_in(Workspace::Schematic);
    let view = app.views.active.id();
    app.apply_workspace(view, Workspace::Board, pcbcraft_chrome::workspace::Placement::Here);
    // The new board's side cards take a frame or two to share their columns by height.
    let mut h = Harness::builder().with_size(egui::vec2(1200., 900.)).with_max_steps(8).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Create board");
    assert!(h.get_by_role_and_label(egui::Role::Button, "Board defaults").accesskit_node().is_disabled());
    assert!(h.get_by_role_and_label(egui::Role::Button, "Net classes").accesskit_node().is_disabled());
    page(&mut h, "Silkscreen");
    replace(&mut h, "Text height", "0");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().session.project().unwrap().board_target().is_none());
    replace(&mut h, "Text height", "2 mm");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision + 1);
    let target = h.state().session.project().unwrap().board_target().unwrap();
    assert_eq!(h.state().session.project().unwrap().board_view(target).unwrap().silkscreen().text_height_nm, 2_000_000);
}

/// Selecting single-copper metal base in Board setup initializes and edits a metal-base board
/// through the shared setup commands, hides dielectric fitting, and undoes/redoes atomically.
#[test]
fn metal_base_board_setup_creates_edits_and_undoes() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Board construction").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Single-copper metal base").click();
    h.run();
    assert!(h.query_by_label("1 · front only").is_some());
    page(&mut h, "Physical stackup");
    assert!(h.query_by_label("Adjust dielectric thickness").is_none());
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Thermal dielectric").click();
    h.run();
    assert_eq!(h.query_all_by_label("Thickness tolerance").filter(|n| n.accesskit_node().role() == egui::accesskit::Role::TextInput).count(), 1);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Aluminium base").click();
    h.run();
    assert_eq!(h.query_all_by_label("Thickness tolerance").filter(|n| n.accesskit_node().role() == egui::accesskit::Role::TextInput).count(), 1);
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Base metal").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Base metal").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Copper").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Copper base");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pinned material");
    replace(&mut h, "Thermal dielectric thickness", "0.15 mm");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));

    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    assert!(setup.has_metal_base());
    assert_eq!(setup.copper_layer_count(), 1);
    assert!(matches!(setup.stackup().strata.get(1), Some(Stratum::ThermalDielectric { thickness_nm: 150_000, .. })));
    let Some(Stratum::MetalBase { metal: BaseMetal::Copper, material, .. }) = setup.stackup().strata.get(2) else {
        panic!("expected copper metal-base stratum");
    };
    assert_eq!(setup.materials().iter().find(|m| m.reference() == *material).map(|m| m.name.as_str()), Some("Copper base"));
    let expected = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let roundtrip = decode_documents(&expected).unwrap();
    assert_eq!(encode_documents(roundtrip).unwrap(), expected);

    click(&mut h, "Undo");
    assert!(h.state().session.project().unwrap().board_setup().is_none());
    click(&mut h, "Redo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), expected);

    click(&mut h, "Board setup");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Board construction").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Rigid").click();
    h.run();
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let rigid = h.state().session.project().unwrap().board_setup().unwrap();
    assert!(!rigid.has_metal_base());
    assert_eq!(rigid.copper_layer_count(), 2);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), expected);
}

/// Screenshot state: Board editor layers with single-copper metal base selected ("1 · front only").
#[test]
fn shots_metal_base_layers_open() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Board construction").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Single-copper metal base").click();
    h.run();
    assert!(h.query_by_label("1 · front only").is_some());
}

/// Screenshot state: Physical stackup with single-copper metal base strata, base metal and pinned material.
#[test]
fn shots_metal_base_stackup_open() {
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Board construction").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Single-copper metal base").click();
    h.run();
    page(&mut h, "Physical stackup");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Aluminium base").click();
    h.run();
    assert!(h.query_by_label("Adjust dielectric thickness").is_none());
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Base metal");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Pinned material");
}

/// On a metal-base board, the Materials page marks pinned thermal-dielectric and metal-base
/// materials "In use" and omits the badge for unused embedded materials before and after Apply.
#[test]
fn metal_base_materials_page_marks_pinned_materials_in_use() {
    let marked_in_use = |h: &Harness<'_, PcbApp>, name: &str| {
        let heading = h.get_by_label(name).rect();
        h.query_all_by_label("In use").any(|badge| heading.y_range().contains(badge.rect().center().y) && badge.rect().left() >= heading.right())
    };
    let mut h = harness(1200.0);
    click(&mut h, "Board setup");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Board construction").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Single-copper metal base").click();
    h.run();
    page(&mut h, "Materials");
    click(&mut h, "Add Polyimide laminate");
    assert_eq!(h.query_all_by_label("In use").count(), 2);
    assert!(marked_in_use(&h, "Thermal dielectric"));
    assert!(marked_in_use(&h, "Aluminium base"));
    assert!(!marked_in_use(&h, "Polyimide laminate"));

    page(&mut h, "Physical stackup");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Aluminium base").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Base metal").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Base metal").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Copper").click();
    h.run();
    page(&mut h, "Materials");
    assert_eq!(h.query_all_by_label("In use").count(), 2);
    assert!(marked_in_use(&h, "Thermal dielectric"));
    assert!(marked_in_use(&h, "Copper base"));
    assert!(!marked_in_use(&h, "Aluminium base"));
    assert!(!marked_in_use(&h, "Polyimide laminate"));

    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    click(&mut h, "Board setup");
    page(&mut h, "Materials");
    assert_eq!(h.query_all_by_label("In use").count(), 2);
    assert!(marked_in_use(&h, "Thermal dielectric"));
    assert!(marked_in_use(&h, "Copper base"));
    assert!(!marked_in_use(&h, "Aluminium base"));
    assert!(!marked_in_use(&h, "Polyimide laminate"));
}

/// UTC timestamps emitted for IPC-2581 export headers match strict YYYY-MM-DDTHH:MM:SSZ.
#[test]
fn utc_timestamp_formatting_matches_ipc2581_pattern() {
    assert_eq!(profiles::utc_timestamp_from_unix(0), "1970-01-01T00:00:00Z");
    assert_eq!(profiles::utc_timestamp_from_unix(1_709_164_800), "2024-02-29T00:00:00Z");
    assert_eq!(profiles::utc_timestamp_from_unix(1_767_225_600), "2026-01-01T00:00:00Z");
}

/// Seed a 6-layer board with complete thicknesses, tolerances and sourced material reports so
/// strict IPC-2581 export succeeds without invented dimensions.
fn exportable_ipc_harness(width: f32) -> (Harness<'static, PcbApp>, String) {
    let mut h = harness(width);
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":6,"expected_revision":rev}));
    assert!(h.state().message.is_none());
    let mut setup = json!(h.state().session.project().unwrap().board_setup().unwrap());
    let material = Material::new("Synthetic laminate".into()).unwrap();
    let reference = material.reference();
    let mut material_json = json!(material);
    material_json["dielectric"] = json!([{"dk_millionths":4_200_001,"df_millionths":15_001,"frequency_hz":1_000_000_000_u64,"basis":"typical","source":{"document":"Synthetic report"}}]);
    material_json["tg"] = json!([{"temperature_milli_c":170_001,"method":"dsc","basis":"measured","source":{"document":"Synthetic report"}}]);
    setup["materials"] = json!([material_json]);
    for (index, stratum) in setup["stackup"]["strata"].as_array_mut().unwrap().iter_mut().enumerate() {
        if index.is_multiple_of(2) {
            stratum["thickness_nm"] = json!(35_001);
            stratum["thickness_tolerance_nm"] = json!(100);
            stratum["role"] = json!(if index == 4 { "plane" } else { "signal" });
            stratum["base_copper"] = json!({"weight_milli_oz":1001});
        } else {
            stratum["thickness_nm"] = json!(200_003);
            stratum["thickness_tolerance_nm"] = json!(1001);
            stratum["construction"] = json!({"kind":"core","material":reference});
        }
    }
    setup["stackup"]["finished_thickness_nm"] = json!(1_210_021);
    setup["stackup"]["finished_thickness_tolerance_nm"] = json!(100_001);
    let rev = h.state().session.revision();
    h.state_mut().run(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":rev}));
    assert!(h.state().message.is_none());
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let rev = h.state().session.revision();
    let xml = h
        .state_mut()
        .session
        .execute(
            pcbcraft_engine::board::stack_exchange::EXPORT_STACKUP_IPC2581,
            &json!({"board":board,"timestamp":"2026-01-01T00:00:00Z","expected_revision":rev}),
        )
        .unwrap()["ipc2581"]["xml"]
        .as_str()
        .unwrap()
        .to_owned();
    (h, xml)
}

/// Produce a modified IPC-2581 XML with thicker top copper and an external material spec so
/// preview stages warnings and transient reported material properties.
fn modified_foreign_ipc_xml(h: &Harness<'_, PcbApp>, xml: &str) -> String {
    let mat = &h.state().session.project().unwrap().board_setup().unwrap().materials()[0];
    let spec_id = format!("material-{}-r{}", mat.id, mat.revision);
    xml.replacen("thickness=\"0.035001\"", "thickness=\"0.036001\"", 1)
        .replacen("overallThickness=\"1.210021\"", "overallThickness=\"1.211021\"", 1)
        .replace(&spec_id, "external-material")
}

/// IPC-2581 UI import/export stages previews without mutating the board, adopts via Apply +
/// plan_token with single-step Undo, revokes tokens on Discard/Cancel, and keeps export
/// refusals inside the form without opening a file dialog.
#[test]
fn ipc2581_import_preview_apply_undo_discard_and_export_errors() {
    // 1. Uninitialized board disables IPC-2581 controls; default board refuses strict export in-form.
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Import IPC-2581…").accesskit_node().is_disabled());
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Export IPC-2581…").accesskit_node().is_disabled());
    click(&mut h, "Apply board setup");
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    click(&mut h, "Export IPC-2581…");
    assert!(!h.state().board_profile_files.busy());
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert!(edit.error.as_deref().is_some_and(|e| e.contains("strict IPC-2581 export requires specified")));
    click(&mut h, "Cancel");

    // 2. Full exportable 6-layer board: stage preview, verify read-only, discard, re-stage, Apply, Undo.
    let (mut h, xml) = exportable_ipc_harness(1200.);
    let original = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let foreign_xml = modified_foreign_ipc_xml(&h, &xml);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(foreign_xml.clone()))).unwrap();
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    assert!(h.state().session.board_setup_preview().is_some());
    h.get_by_label("IPC-2581 preview");
    h.get_by_label("6 copper layers (11 strata)");
    h.get_by_label("Reported (not stored)");
    click(&mut h, "Discard IPC-2581 preview");
    assert!(h.state().session.board_setup_preview().is_none());
    h.get_by_label("IPC-2581 preview discarded.");

    // Re-import and Apply via plan_token, then Undo.
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(foreign_xml.clone()))).unwrap();
    h.run();
    assert!(h.state().session.board_setup_preview().is_some());
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.project().unwrap().board_setup().unwrap().stackup().strata[0].thickness_nm(), Some(36_001));
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);

    // Cancel revokes an active IPC-2581 preview token cleanly.
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(foreign_xml.clone()))).unwrap();
    h.run();
    assert!(h.state().session.board_setup_preview().is_some());
    click(&mut h, "Cancel");
    assert!(h.state().session.board_setup_preview().is_none());

    // Stale revision rejects late IPC-2581 import; export completion reports unmapped fields.
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    edit.ipc_export_unmapped = vec!["layer.id".into()];
    send.send(Ok(profile_io::Outcome::IpcExported)).unwrap();
    h.run();
    h.get_by_label("IPC-2581 stackup exported. Unmapped fields: layer.id.");

    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    h.state_mut().run("project.rename", &json!({"name":"Changed while importing IPC"}));
    send.send(Ok(profile_io::Outcome::IpcImported(foreign_xml))).unwrap();
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert!(edit.error.as_deref().is_some_and(|e| e.contains("project or view changed")));
    click(&mut h, "Cancel");
}

/// Closing the owning native host revokes the form's token but not another caller's replacement.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ipc2581_native_host_close_cancels_only_its_own_review() {
    for (close_owner, replace) in [(false, false), (true, false), (true, true)] {
        let (mut h, xml) = exportable_ipc_harness(1200.);
        click(&mut h, "Board setup");
        page(&mut h, "Profiles");
        h.state_mut().deliver_ipc2581_import_for_test(xml);
        h.run();
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let revision = app.session.revision();
        let original = app.session.board_setup_preview().unwrap().plan_token;
        if replace {
            let params = json!({"setup": app.session.project().unwrap().board_setup().unwrap(), "expected_revision": revision});
            app.session.execute(pcbcraft_engine::PREVIEW_BOARD_SETUP, &params).unwrap();
        }
        let current = app.session.board_setup_preview().unwrap().plan_token;
        assert_eq!(original != current, replace);
        let owner = app.rule_dialog_host().unwrap();
        let other = app.views.open_window(app.views.active.id()).unwrap();
        app.close_editor_host(if close_owner { owner } else { other }, &ctx);
        assert_eq!(matches!(app.dialog, Dialog::None), close_owner);
        assert_eq!(app.session.board_setup_preview().map(|p| p.plan_token), (!close_owner || replace).then_some(current));
        assert_eq!(app.session.revision(), revision);
    }
}

/// Closing the sole native window on a dirty project or unsaved library, or displacing Board setup
/// from a popped-out Assistant, revokes only that form's preview token and leaves the board intact.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ipc2581_sole_host_close_and_assistant_settings_cancel_only_own_review() {
    for (library_unsaved, replace) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut h, xml) = exportable_ipc_harness(1200.);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        if library_unsaved {
            let record = pcbcraft_engine::part_authoring::Record::new_part(None).unwrap();
            h.state_mut().library_editors.open_part(record, false, None).unwrap();
        }
        click(&mut h, "Board setup");
        page(&mut h, "Profiles");
        h.state_mut().deliver_ipc2581_import_for_test(xml);
        h.run();
        let ctx = h.ctx.clone();
        let revision = h.state().session.revision();
        let original = h.state().session.board_setup_preview().unwrap().plan_token;
        if replace {
            let params = json!({"setup": h.state().session.project().unwrap().board_setup().unwrap(), "expected_revision": revision});
            h.state_mut().session.execute(pcbcraft_engine::PREVIEW_BOARD_SETUP, &params).unwrap();
        }
        let current = h.state().session.board_setup_preview().unwrap().plan_token;
        assert_eq!(original != current, replace);
        assert_eq!(h.state().views.hosts.len(), 1);
        assert!(h.state().files.dirty(&h.state().session));
        h.state_mut().close_editor_host(crate::editor_layout::HostId::ROOT, &ctx);
        if library_unsaved {
            assert!(matches!(h.state().dialog, Dialog::LibraryClose(None)));
        } else {
            assert!(matches!(h.state().dialog, Dialog::SaveChanges(crate::unsaved::Then::Close)));
        }
        assert_eq!(h.state().session.board_setup_preview().map(|p| p.plan_token), replace.then_some(current));
        h.run();
        click(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(!h.state().close_allowed);
        assert_eq!(h.state().session.board_setup_preview().map(|p| p.plan_token), replace.then_some(current));
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }

    for (add, replace) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut h, xml) = exportable_ipc_harness(1200.);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        page(&mut h, "Profiles");
        h.state_mut().deliver_ipc2581_import_for_test(xml);
        h.run();
        let revision = h.state().session.revision();
        let original = h.state().session.board_setup_preview().unwrap().plan_token;
        if replace {
            let params = json!({"setup": h.state().session.project().unwrap().board_setup().unwrap(), "expected_revision": revision});
            h.state_mut().session.execute(pcbcraft_engine::PREVIEW_BOARD_SETUP, &params).unwrap();
        }
        let current = h.state().session.board_setup_preview().unwrap().plan_token;
        assert_eq!(original != current, replace);
        h.state_mut().open_assistant_settings(if add {
            crate::assistant::SettingsRequest::Add(Box::default())
        } else {
            crate::assistant::SettingsRequest::Settings
        });
        assert!(if add { matches!(h.state().dialog, Dialog::Agent { .. }) } else { matches!(h.state().dialog, Dialog::Preferences(_)) });
        assert_eq!(h.state().session.board_setup_preview().map(|p| p.plan_token), replace.then_some(current));
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Save-changes prompts from `unless_unsaved` and `finish_waiting` displace Board setup and revoke
/// only that form's preview token, even after Cancel leaves the project unchanged.
#[test]
fn ipc2581_unsaved_prompts_cancel_only_own_review() {
    use crate::unsaved::{Then, Waiting};

    for (deferred, replace) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut h, xml) = exportable_ipc_harness(1200.);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        click(&mut h, "Board setup");
        page(&mut h, "Profiles");
        h.state_mut().deliver_ipc2581_import_for_test(xml);
        h.run();
        let ctx = h.ctx.clone();
        let revision = h.state().session.revision();
        let original = h.state().session.board_setup_preview().unwrap().plan_token;
        if replace {
            let params = json!({"setup": h.state().session.project().unwrap().board_setup().unwrap(), "expected_revision": revision});
            h.state_mut().session.execute(pcbcraft_engine::PREVIEW_BOARD_SETUP, &params).unwrap();
        }
        let current = h.state().session.board_setup_preview().unwrap().plan_token;
        assert_eq!(original != current, replace);
        if deferred {
            h.state_mut().waiting = Some(Waiting::ToDecide(Then::Close));
            h.state_mut().finish_waiting(&ctx);
            assert!(matches!(h.state().dialog, Dialog::SaveChanges(Then::Close)));
        } else {
            h.state_mut().unless_unsaved(Then::New, &ctx);
            assert!(matches!(h.state().dialog, Dialog::SaveChanges(Then::New)));
        }
        assert_eq!(h.state().session.board_setup_preview().map(|p| p.plan_token), replace.then_some(current));
        h.run();
        click(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().session.board_setup_preview().map(|p| p.plan_token), replace.then_some(current));
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// A failed refresh must not turn an imported draft into an ordinary edit. Recover with a fresh
/// review of the corrected physical setup and silkscreen, without allowing import to erase edits.
#[test]
fn ipc2581_failed_refresh_stays_blocked_until_reviewed() {
    let (mut h, xml) = exportable_ipc_harness(1200.);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let foreign = modified_foreign_ipc_xml(&h, &xml);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    h.state_mut().deliver_ipc2581_import_for_test(foreign);
    h.run();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.silkscreen[0].text.clear();
    h.run();
    click(&mut h, "Refresh IPC-2581 preview");
    assert!(h.state().session.board_setup_preview().is_none());
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    assert!(edit.ipc_preview.is_some());
    let height = &mut edit.silkscreen[0];
    height.text.clone_from(&height.initial);
    h.run();
    assert!(h.get_by_role_and_label(egui::Role::Button, "Apply board setup").accesskit_node().is_disabled());
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.candidate.finished.text = "1.7 mm".into();
    edit.silkscreen[0].text = "1.2 mm".into();
    h.run();
    click(&mut h, "Refresh IPC-2581 preview");
    assert!(h.state().session.board_setup_preview().unwrap().can_apply);
    assert!(h.get_by_role_and_label(egui::Role::Button, "Import IPC-2581…").accesskit_node().is_disabled());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Apply board setup");
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert_eq!(board.setup().unwrap().stackup().finished_thickness_nm, Some(1_700_000));
    assert_eq!(board.silkscreen().text_height_nm, 1_200_000);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Visual state `open`: Profiles page on an initialized board with IPC-2581 controls enabled.
#[test]
fn ipc2581_shot_open() {
    let (mut h, _xml) = exportable_ipc_harness(1200.);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    h.get_by_label("IPC-2581 stackup");
    assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Import IPC-2581…").accesskit_node().is_disabled());
    assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Export IPC-2581…").accesskit_node().is_disabled());
}

/// Visual state `filled`: Profiles page with a staged IPC-2581 preview showing warnings and
/// transient reported-not-stored material values.
#[test]
fn ipc2581_shot_filled() {
    let (mut h, xml) = exportable_ipc_harness(1200.);
    let foreign_xml = modified_foreign_ipc_xml(&h, &xml);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(foreign_xml))).unwrap();
    h.run();
    h.get_by_label("IPC-2581 preview");
    h.get_by_label("Reported (not stored)");
}

/// Visual state `error`: Profiles page showing an in-form IPC-2581 export refusal.
#[test]
fn ipc2581_shot_error() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    click(&mut h, "Apply board setup");
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    click(&mut h, "Export IPC-2581…");
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert!(edit.error.as_deref().is_some_and(|e| e.contains("strict IPC-2581 export requires specified")));
}

/// Visual state `empty`: Profiles page on an uninitialized board with IPC-2581 buttons disabled.
#[test]
fn ipc2581_shot_empty() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Import IPC-2581…").accesskit_node().is_disabled());
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Export IPC-2581…").accesskit_node().is_disabled());
}

/// Visual state `keyboard-focus`: Profiles page with keyboard focus inside the IPC-2581 stackup
/// name field.
#[test]
fn ipc2581_shot_keyboard_focus() {
    let (mut h, _xml) = exportable_ipc_harness(1200.);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    replace(&mut h, "IPC-2581 stackup name", "MainStack");
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "IPC-2581 stackup name").value().as_deref(), Some("MainStack"));
}

/// Starting with the two-layer preset, supply the remaining strict export dimensions using
/// only the form. Explicit zero tolerance must not be mistaken for an unspecified value.
#[test]
fn ipc2581_physical_form_supplies_strict_export_dimensions() {
    let mut h = harness(1200.);
    click(&mut h, "Board setup");
    page(&mut h, "Physical stackup");
    for (name, tolerance) in [("Dielectric 1", "0.01 mm"), ("Top", "0 mm"), ("Bottom", "0.001 mm")] {
        let label = format!("{name} thickness");
        h.get_by_role_and_label(egui::Role::TextInput, &label).scroll_to_me();
        h.run();
        h.get_by_role_and_label(egui::Role::TextInput, &label).click();
        h.run();
        replace(&mut h, "Thickness tolerance", tolerance);
    }
    replace(&mut h, "Finished board thickness", "1.6 mm");
    replace(&mut h, "Finished board tolerance", "0.1 mm");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    assert_eq!(setup.stackup().finished_thickness_nm, Some(1_600_000));
    assert_eq!(setup.stackup().finished_thickness_tolerance_nm, Some(100_000));
    let tolerances: Vec<_> = setup.copper_stack().map(|c| c.finished.unwrap().tolerance_nm).collect();
    assert_eq!(tolerances, [Some(0), Some(1_000)]);
    pcbcraft_engine::board::stack_exchange::export(setup, "2026-01-01T00:00:00Z").unwrap();
}

/// A file completion cannot overwrite edits made during the picker or after staging. A second
/// import may replace the first preview while the staged physical draft remains untouched.
#[test]
fn ipc2581_import_protects_pending_physical_edits_and_allows_preview_replacement() {
    let (mut h, xml) = exportable_ipc_harness(1200.);
    let foreign = modified_foreign_ipc_xml(&h, &xml);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    h.state_mut().deliver_ipc2581_import_for_test(foreign.clone());
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    let first = edit.ipc_preview.as_ref().unwrap().plan_token.clone();
    assert!(!h.get_by_role_and_label(egui::Role::Button, "Import IPC-2581…").accesskit_node().is_disabled());
    h.state_mut().deliver_ipc2581_import_for_test(xml);
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    let second = edit.ipc_preview.as_ref().unwrap().plan_token.clone();
    assert_ne!(first, second);
    h.state_mut().deliver_ipc2581_import_for_test(foreign);
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.candidate.finished.text = "1.7 mm".into();
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.candidate.finished.text, "1.7 mm");
    assert_eq!(edit.ipc_preview.as_ref().unwrap().plan_token, second);
    assert!(edit.error.as_deref().is_some_and(|s| s.contains("Apply or discard")));
    assert!(h.get_by_role_and_label(egui::Role::Button, "Import IPC-2581…").accesskit_node().is_disabled());
    assert_eq!(h.state().session.board_setup_preview().unwrap().plan_token.to_string(), second);
}

/// Export and import both protect unapplied physical edits; only export blocks untouched previews.
#[test]
fn ipc2581_export_disables_until_draft_changes_are_applied_or_discarded() {
    let (mut h, xml) = exportable_ipc_harness(1200.);
    let foreign_xml = modified_foreign_ipc_xml(&h, &xml);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Export IPC-2581…").accesskit_node().is_disabled());

    // Editing a layer name makes the draft diverge from the applied setup and disables Export.
    page(&mut h, "Board editor layers");
    let original_top = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Layer name Top").value().unwrap();
    replace(&mut h, "Layer name Top", "SignalTop");
    page(&mut h, "Profiles");
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Export IPC-2581…").accesskit_node().is_disabled());

    assert!(h.get_by_role_and_label(egui::Role::Button, "Import IPC-2581…").accesskit_node().is_disabled());

    // Reverting the edit restores agreement with the applied setup and re-enables Export.
    page(&mut h, "Board editor layers");
    replace(&mut h, "Layer name Top", &original_top);
    page(&mut h, "Profiles");
    assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Export IPC-2581…").accesskit_node().is_disabled());

    // Staging an IPC-2581 preview disables Export until discarded or applied.
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(foreign_xml))).unwrap();
    h.run();
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Export IPC-2581…").accesskit_node().is_disabled());

    click(&mut h, "Discard IPC-2581 preview");
    assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Export IPC-2581…").accesskit_node().is_disabled());
    click(&mut h, "Cancel");
}

/// Retire the first two inner copper layers and their preceding dielectrics from the six-layer export.
fn retire_inner_pair(xml: &mut String) {
    let start = xml.match_indices("<StackupLayer ").nth(1).unwrap().0;
    let end = xml.match_indices("<StackupLayer ").nth(5).unwrap().0;
    xml.replace_range(start..end, "");
}

/// The normalized draft no longer contains the retired member. A thickness edit must not
/// hide its removal, and one Undo must restore the saved group along with the stack.
#[test]
fn ipc2581_refresh_keeps_group_warning_after_thickness_edit() {
    let (mut h, mut xml) = exportable_ipc_harness(1200.);
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    let copper: Vec<_> = setup.copper_stack().map(|c| c.layer).collect();
    let (top, inner, second_inner) = (copper[0], copper[1], copper[2]);
    let group = UserLayerGroup::new().unwrap().id;
    let mut grouped = json!(setup);
    grouped["stackup"]["layer_groups"] = json!([{"id": group, "name": "Signals", "layers": [top, inner]}]);
    let rev = h.state().session.revision();
    h.state_mut().run(SET_BOARD_SETUP, &json!({"setup": grouped, "expected_revision": rev}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    retire_inner_pair(&mut xml);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    h.state_mut().deliver_ipc2581_import_for_test(xml);
    h.run();
    let warning = "1 layer-group membership will be pruned on Apply.";
    h.get_by_label(warning);
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    assert_eq!(edit.candidate.groups[0].layers, [top]);
    // The same pair in both reports counts once. A new pair counts separately; a deleted
    // group and a layer present in the draft do not carry over from an earlier report.
    let affected = [
        UserLayerGroup { id: group, name: "Signals".into(), layers: vec![top, inner] },
        UserLayerGroup { id: UserLayerGroup::new().unwrap().id, name: "Deleted".into(), layers: vec![inner] },
    ];
    let fresh = BTreeSet::from([(group, second_inner)]);
    assert_eq!(profiles::refreshed_pruning_count(&edit.candidate.setup, &affected, fresh), 2);
    let overlap = BTreeSet::from([(group, inner), (group, second_inner)]);
    assert_eq!(profiles::refreshed_pruning_count(&edit.candidate.setup, &affected, overlap), 2);
    edit.candidate.finished.text = "1.7 mm".into();
    h.run();
    click(&mut h, "Refresh IPC-2581 preview");
    h.get_by_label("Group updates");
    h.get_by_label(warning);
    assert!(h.state().session.board_setup_preview().unwrap().can_apply);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Apply board setup");
    let stack = h.state().session.project().unwrap().board_setup().unwrap().stackup();
    assert_eq!(stack.finished_thickness_nm, Some(1_700_000));
    assert_eq!(stack.layer_groups[0].id, group);
    assert_eq!(stack.layer_groups[0].layers, [top]);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Import retires Inner 1; reducing the unspecified four-layer draft to two also retires
/// Inner 3. Both memberships are gone before the ordinary preview sees the draft.
#[test]
fn ipc2581_refresh_counts_members_retired_by_import_and_layer_resize() {
    let mut h = harness(1200.);
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 6, "expected_revision": rev}));
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    let copper: Vec<_> = setup.copper_stack().map(|c| c.layer).collect();
    let (top, first, third) = (copper[0], copper[1], copper[3]);
    let group = UserLayerGroup::new().unwrap().id;
    let mut grouped = json!(setup);
    grouped["stackup"]["layer_groups"] = json!([{"id": group, "name": "Signals", "layers": [top, first, third]}]);
    let rev = h.state().session.revision();
    h.state_mut().run(SET_BOARD_SETUP, &json!({"setup": grouped, "expected_revision": rev}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let xml = r#"<IPC-2581 xmlns="http://webstds.ipc.org/2581" revision="C">
        <Ecad><CadHeader units="MM"/><CadData>
          <Layer name="Top" layerFunction="CONDUCTOR"/>
          <Layer name="D1" layerFunction="DIELBASE"/>
          <Layer name="Inner 3" layerFunction="CONDUCTOR"/>
          <Layer name="D2" layerFunction="DIELBASE"/>
          <Layer name="Inner 4" layerFunction="CONDUCTOR"/>
          <Layer name="D3" layerFunction="DIELBASE"/>
          <Layer name="Bottom" layerFunction="CONDUCTOR"/>
          <Stackup name="Four"><StackupGroup name="Laminate">
            <StackupLayer layerOrGroupRef="Top"/><StackupLayer layerOrGroupRef="D1"/>
            <StackupLayer layerOrGroupRef="Inner 3"/><StackupLayer layerOrGroupRef="D2"/>
            <StackupLayer layerOrGroupRef="Inner 4"/><StackupLayer layerOrGroupRef="D3"/>
            <StackupLayer layerOrGroupRef="Bottom"/>
          </StackupGroup></Stackup>
        </CadData></Ecad></IPC-2581>"#;
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    h.state_mut().deliver_ipc2581_import_for_test(xml.into());
    h.run();
    h.get_by_label("1 layer-group membership will be pruned on Apply.");
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.candidate.groups[0].layers, [top, third]);
    page(&mut h, "Board editor layers");
    count(&mut h, 2);
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.candidate.groups[0].layers, [top]);
    page(&mut h, "Profiles");
    click(&mut h, "Refresh IPC-2581 preview");
    h.get_by_label("2 layer-group memberships will be pruned on Apply.");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Apply board setup");
    let applied = h.state().session.project().unwrap().board_setup().unwrap();
    assert_eq!(applied.copper_stack().count(), 2);
    assert_eq!(applied.stackup().layer_groups[0].id, group);
    assert_eq!(applied.stackup().layer_groups[0].layers, [top]);
    click(&mut h, "Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// An unapplicable IPC-2581 preview (removing an occupied copper layer) surfaces the preview
/// refusal, affected object count and pruned layer-group membership count immediately, disables
/// Apply while unchanged, and never tells the user to click Apply to adopt.
#[test]
fn ipc2581_preview_surfaces_refusal_and_affected_objects_before_apply() {
    let (mut h, mut xml) = exportable_ipc_harness(1200.);
    let (top, inner, second_inner) = {
        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        let mut copper = setup.copper_stack();
        (copper.next().unwrap().layer, copper.next().unwrap().layer, copper.next().unwrap().layer)
    };
    let mut grouped = json!(h.state().session.project().unwrap().board_setup().unwrap());
    let group_id = UserLayerGroup::new().unwrap().id;
    grouped["stackup"]["layer_groups"] = json!([{"id": group_id, "name": "Inner pair", "layers": [top, inner, second_inner]}]);
    let rev = h.state().session.revision();
    h.state_mut().run(SET_BOARD_SETUP, &json!({"setup": grouped, "expected_revision": rev}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": inner,
            "width_nm": 200_000,
            "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0}],
            "expected_revision": rev,
        }),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    retire_inner_pair(&mut xml);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(xml))).unwrap();
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    let refusal = {
        let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
        let preview = edit.ipc_preview.as_ref().expect("preview");
        assert!(!preview.can_apply);
        assert_eq!(preview.affected_object_count, 1);
        assert_eq!(preview.pruned_membership_count, 2);
        let refusal = preview.refusal.as_deref().expect("refusal").to_owned();
        assert_eq!(edit.error.as_deref(), Some(refusal.as_str()));
        assert!(edit.ipc_notice.as_deref().is_some_and(|n| !n.contains("Click Apply board setup to adopt")));
        refusal
    };
    h.get_by_label("Apply status");
    h.get_by_label(&format!("Cannot apply as staged: {refusal}"));
    h.get_by_label("Affected objects");
    h.get_by_label("1 board object is affected by this stackup change.");
    h.get_by_label("Group updates");
    h.get_by_label("2 layer-group memberships will be pruned on Apply.");
    assert!(h.query_by_label("IPC-2581 stackup staged for review. Click Apply board setup to adopt.").is_none());
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Apply board setup").accesskit_node().is_disabled());
    click(&mut h, "Discard IPC-2581 preview");
    assert!(h.state().session.board_setup_preview().is_none());
    assert!(!h.get_by_role_and_label(egui::accesskit::Role::Button, "Apply board setup").accesskit_node().is_disabled());
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert!(edit.error.is_none());
    click(&mut h, "Cancel");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Large accepted IPC-2581 reported-property lists are capped per frame in the preview card
/// with an explicit remaining-count summary instead of creating unbounded label widgets.
#[test]
fn ipc2581_preview_bounds_displayed_reported_properties() {
    let (mut h, xml) = exportable_ipc_harness(1200.);
    let mat = &h.state().session.project().unwrap().board_setup().unwrap().materials()[0];
    let spec_id = format!("material-{}-r{}", mat.id, mat.revision);
    let foreign = xml.replace(&spec_id, "external-material");
    let extra: String = (1..=197).map(|i| format!("<Property value=\"4.{:06}\"/>", 100_000 + i)).collect();
    let many_props = foreign.replacen("</Spec>", &format!("<Dielectric type=\"DIELECTRIC_CONSTANT\">{extra}</Dielectric></Spec>"), 1);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(many_props))).unwrap();
    h.run();
    let (first, last_visible, first_hidden) = {
        let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
        let preview = edit.ipc_preview.as_ref().expect("preview");
        assert_eq!(preview.reported_properties.len(), 200);
        (
            preview.reported_properties[0].clone(),
            preview.reported_properties[profiles::MAX_DISPLAYED_REPORTED_PROPERTIES - 1].clone(),
            preview.reported_properties[profiles::MAX_DISPLAYED_REPORTED_PROPERTIES].clone(),
        )
    };
    h.get_by_label(&first);
    h.get_by_label(&last_visible);
    assert!(h.query_by_label(&first_hidden).is_none());
    h.get_by_label(&format!("… and {} more reported properties.", 200 - profiles::MAX_DISPLAYED_REPORTED_PROPERTIES));
    click(&mut h, "Cancel");
}

/// Owned Board defaults and Net classes saves inside Board setup refresh a staged IPC-2581
/// preview token against the new revision instead of leaving Apply stuck on a stale token,
/// while a succeeded Apply over pending rule drafts clears the session preview cleanly.
#[test]
fn ipc2581_preview_refreshes_across_owned_rule_saves() {
    for width in [1200., 700.] {
        let (mut h, xml) = exportable_ipc_harness(width);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let foreign_xml = modified_foreign_ipc_xml(&h, &xml);

        click(&mut h, "Board setup");
        page(&mut h, "Profiles");
        let (ticket, send) = h.state_mut().board_profile_files.stand_in();
        let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
        edit.profile_ticket = Some(ticket);
        send.send(Ok(profile_io::Outcome::IpcImported(foreign_xml.clone()))).unwrap();
        h.run();
        let (token_0, warnings_0, reported_0) = {
            let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
            let preview = edit.ipc_preview.as_ref().expect("preview");
            assert!(preview.can_apply);
            (preview.plan_token.clone(), preview.warnings.clone(), preview.reported_properties.clone())
        };
        assert_eq!(h.state().session.board_setup_preview().unwrap().plan_token.to_string(), token_0);

        page(&mut h, "Board defaults");
        click(&mut h, "Use built-in defaults");
        replace(&mut h, "Copper clearance", "0.4 mm");
        click(&mut h, "Apply board defaults");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        let token_1 = {
            let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
            let preview = edit.ipc_preview.as_ref().expect("refreshed preview after defaults");
            assert!(preview.can_apply);
            assert_ne!(preview.plan_token, token_0);
            assert_eq!(preview.warnings, warnings_0);
            assert_eq!(preview.reported_properties, reported_0);
            assert!(edit.error.is_none());
            preview.plan_token.clone()
        };
        assert_eq!(h.state().session.board_setup_preview().unwrap().plan_token.to_string(), token_1);

        page(&mut h, "Net classes");
        click(&mut h, "New class");
        replace(&mut h, "Class name", "Signal");
        click(&mut h, "Copper clearance");
        replace(&mut h, "Copper clearance value", "0.35 mm");
        click(&mut h, "Save class");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        let token_2 = {
            let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
            let preview = edit.ipc_preview.as_ref().expect("refreshed preview after net class");
            assert!(preview.can_apply);
            assert_ne!(preview.plan_token, token_1);
            assert_eq!(preview.warnings, warnings_0);
            assert_eq!(preview.reported_properties, reported_0);
            assert!(edit.error.is_none());
            preview.plan_token.clone()
        };
        assert_eq!(h.state().session.board_setup_preview().unwrap().plan_token.to_string(), token_2);

        page(&mut h, "Profiles");
        h.get_by_label("IPC-2581 preview");
        h.get_by_label("Reported (not stored)");
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().session.board_setup_preview().is_none());
        let project = h.state().session.project().unwrap();
        assert_eq!(project.board_setup().unwrap().stackup().strata[0].thickness_nm(), Some(36_001));
        assert_eq!(project.boards().next().unwrap().effective_rules().values.clearance_nm, 400_000);
        assert_eq!(project.net_classes().definitions[0].name, "Signal");
        for _ in 0..3 {
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
        }
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

        // Apply board setup while a Board defaults draft is still pending must not recreate a
        // dangling session preview token.
        click(&mut h, "Board setup");
        page(&mut h, "Profiles");
        let (ticket, send) = h.state_mut().board_profile_files.stand_in();
        let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
        edit.profile_ticket = Some(ticket);
        send.send(Ok(profile_io::Outcome::IpcImported(foreign_xml))).unwrap();
        h.run();
        page(&mut h, "Board defaults");
        click(&mut h, "Use built-in defaults");
        replace(&mut h, "Copper clearance", "0.45 mm");
        page(&mut h, "Profiles");
        click(&mut h, "Apply board setup");
        assert!(matches!(h.state().dialog, Dialog::BoardSetup(_)));
        assert_eq!(h.state().session.project().unwrap().board_setup().unwrap().stackup().strata[0].thickness_nm(), Some(36_001));
        assert!(h.state().session.board_setup_preview().is_none());
        let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
        assert!(edit.ipc_preview.is_none());
        click(&mut h, "Cancel");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }

    // An unapplicable IPC-2581 preview stays blocked after an owned Board defaults save, keeps its
    // pruned membership count, and revokes its refreshed token on Discard.
    let (mut h, mut xml) = exportable_ipc_harness(1200.);
    let (top, inner, second_inner) = {
        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        let mut copper = setup.copper_stack();
        (copper.next().unwrap().layer, copper.next().unwrap().layer, copper.next().unwrap().layer)
    };
    let mut grouped = json!(h.state().session.project().unwrap().board_setup().unwrap());
    let group_id = UserLayerGroup::new().unwrap().id;
    grouped["stackup"]["layer_groups"] = json!([{"id": group_id, "name": "Inner pair", "layers": [top, inner, second_inner]}]);
    let rev = h.state().session.revision();
    h.state_mut().run(SET_BOARD_SETUP, &json!({"setup": grouped, "expected_revision": rev}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_TRACKS,
        &json!({
            "layer": inner,
            "width_nm": 200_000,
            "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 1_000_000, "y_nm": 0}],
            "expected_revision": rev,
        }),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    retire_inner_pair(&mut xml);
    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(xml))).unwrap();
    h.run();
    let token_before = {
        let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
        let preview = edit.ipc_preview.as_ref().expect("preview");
        assert!(!preview.can_apply);
        preview.plan_token.clone()
    };
    page(&mut h, "Board defaults");
    click(&mut h, "Use built-in defaults");
    replace(&mut h, "Copper clearance", "0.4 mm");
    click(&mut h, "Apply board defaults");
    page(&mut h, "Profiles");
    let token_after = {
        let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
        let preview = edit.ipc_preview.as_ref().expect("refreshed blocked preview");
        assert!(!preview.can_apply);
        assert_eq!(preview.affected_object_count, 1);
        assert_eq!(preview.pruned_membership_count, 2);
        assert!(preview.refusal.is_some());
        assert_ne!(preview.plan_token, token_before);
        preview.plan_token.clone()
    };
    h.get_by_label("Group updates");
    h.get_by_label("2 layer-group memberships will be pruned on Apply.");
    assert_eq!(h.state().session.board_setup_preview().unwrap().plan_token.to_string(), token_after);
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Apply board setup").accesskit_node().is_disabled());
    click(&mut h, "Discard IPC-2581 preview");
    assert!(h.state().session.board_setup_preview().is_none());
    click(&mut h, "Cancel");
}

/// Preview parsing distinguishes memberships by group and layer UUID, not just group count.
#[test]
fn ipc2581_preview_counts_pruned_group_memberships_across_groups() {
    let [g1, g2, l1, l2] = [1, 2, 3, 4].map(uuid::Uuid::from_u128);
    let none = json!({"can_apply": true, "changes": {"pruned_group_memberships": []}});
    assert!(profiles::parse_board_setup_preview(Some(&none)).0.is_empty());

    let one = json!({"can_apply": true, "changes": {"pruned_group_memberships": [{"group": g1, "layers": [l1]}]}});
    assert_eq!(profiles::parse_board_setup_preview(Some(&one)).0, BTreeSet::from([(g1, l1)]));

    let two_in_one = json!({"can_apply": true, "changes": {"pruned_group_memberships": [{"group": g1, "layers": [l1, l2]}]}});
    assert_eq!(profiles::parse_board_setup_preview(Some(&two_in_one)).0, BTreeSet::from([(g1, l1), (g1, l2)]));

    let multi_group = json!({
        "can_apply": true,
        "changes": {
            "pruned_group_memberships": [
                {"group": g1, "layers": [l1, l2]},
                {"group": g2, "layers": [l2]}
            ]
        }
    });
    assert_eq!(profiles::parse_board_setup_preview(Some(&multi_group)).0, BTreeSet::from([(g1, l1), (g1, l2), (g2, l2)]));
}

#[cfg(not(target_arch = "wasm32"))]
mod reference;

/// At a compact Board Setup width, each solder mask card keeps its short labels, the thickness
/// unit beside the input and the empty-field examples unelided and inside their clip. The
/// examples are presentation only: applying the untouched cards stores no mask entry.
#[test]
fn solder_mask_cards_keep_labels_unit_and_examples_readable_when_narrow() {
    let mut h = harness(700.);
    click(&mut h, "Board setup");
    page(&mut h, "Physical stackup");
    // Return the visible text shapes for `text` on the row of `input`, failing if any is elided.
    let shown = |h: &Harness<'_, PcbApp>, text: &str, input: egui::Rect| -> Vec<egui::Rect> {
        h.output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(drawn) if drawn.galley.job.text == text => {
                    let rect = egui::Rect::from_min_size(drawn.pos, drawn.galley.size());
                    let on_row = rect.center().y > input.top() && rect.center().y < input.bottom();
                    (on_row && shape.clip_rect.contains_rect(rect)).then(|| {
                        assert!(!drawn.galley.elided, "{text} must not be elided");
                        rect
                    })
                }
                _ => None,
            })
            .collect()
    };
    let unit = h.state().preferences.units;
    for side in ["Front", "Back"] {
        for (field, label, example) in [
            ("thickness", "Thickness", solder_mask::thickness_example(unit)),
            ("Dk", "Dk", "e.g. 3.8"),
            ("loss tangent", "Loss tangent", "Optional, e.g. 0.02"),
        ] {
            let name = format!("{side} solder mask {field}");
            h.get_by_role_and_label(egui::Role::TextInput, &name).scroll_to_me();
            h.run();
            assert!(h.query_by_label_contains("Leave a side blank when its mask is unknown").is_some());
            let node = h.get_by_role_and_label(egui::Role::TextInput, &name);
            assert!(node.value().is_none_or(|value| value.is_empty()), "{name} must start blank");
            let input = node.rect();
            assert!(shown(&h, label, input).iter().any(|rect| rect.right() <= input.left()), "{name}: label {label} beside the input");
            assert!(shown(&h, example, input).iter().any(|rect| input.contains_rect(*rect)), "{name}: example inside the input");
            if field == "thickness" {
                assert!(shown(&h, unit.symbol(), input).iter().any(|rect| rect.left() >= input.right()), "{name}: unit beside the input");
            }
        }
    }
    click(&mut h, "Apply board setup");
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    assert!(setup.solder_mask(Side::Front).is_none() && setup.solder_mask(Side::Back).is_none());
}

/// The Silkscreen page lets the user choose reference-designator readability (Off, Bottom or
/// right, Bottom or left), applies it atomically with Undo, and carries it across profile imports.
#[test]
fn silkscreen_text_readability_selector_applies_undoes_and_imports_from_profile() {
    use pcbcraft_engine::board::{
        setup::profile::SetupProfile,
        silkscreen::{Settings, TextReadability},
    };

    let mut h = harness(1200.);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "Board setup");
    page(&mut h, "Silkscreen");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Keep readable").click();
    h.run();
    click(&mut h, "Bottom or right");
    click(&mut h, "Apply board setup");
    assert!(matches!(h.state().dialog, Dialog::None));
    let current = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().silkscreen().text_readability
    };
    assert_eq!(current(&h), TextReadability::BottomOrRight);

    // Reopening shows the saved choice, switching to Bottom or left applies, and Undo steps back.
    click(&mut h, "Board setup");
    page(&mut h, "Silkscreen");
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Keep readable").click();
    h.run();
    click(&mut h, "Bottom or left");
    click(&mut h, "Apply board setup");
    assert_eq!(current(&h), TextReadability::BottomOrLeft);

    click(&mut h, "Undo");
    assert_eq!(current(&h), TextReadability::BottomOrRight);
    click(&mut h, "Undo");
    assert_eq!(current(&h), TextReadability::Off);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // Profile import adopts text_readability into the staged draft and shows it in the summary.
    click(&mut h, "Board setup");
    let source = h.state().session.project().unwrap().boards().next().unwrap().setup_draft(2).unwrap();
    let profile =
        SetupProfile::new("Readable profile".into(), source, Settings { text_readability: TextReadability::BottomOrRight, ..Settings::default() })
            .unwrap();
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::Imported(Box::new(profile)))).unwrap();
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    assert_eq!(edit.text_readability, TextReadability::BottomOrRight);
    click(&mut h, "Apply board setup");
    assert_eq!(current(&h), TextReadability::BottomOrRight);
}

/// The Profiles dialog passes a nonempty IPC-2581 stackup selector verbatim so edge spaces select
/// the exact stackup matching the shared engine instead of silently adopting a trimmed name.
#[test]
fn ipc2581_stackup_selector_preserves_edge_spaces_matching_engine() {
    let (mut h, xml) = exportable_ipc_harness(1200.);
    let start = xml.find("<Stackup ").unwrap();
    let end = xml.find("</Stackup>").unwrap() + "</Stackup>".len();
    let stack_a = xml[start..end].replacen("name=\"stackup\"", "name=\"A\"", 1);
    let stack_space_a = xml[start..end]
        .replacen("name=\"stackup\"", "name=\" A\"", 1)
        .replacen("thickness=\"0.035001\"", "thickness=\"0.045001\"", 1)
        .replacen("overallThickness=\"1.210021\"", "overallThickness=\"1.220021\"", 1);
    let mut two_stacks = xml.clone();
    two_stacks.replace_range(start..end, &format!("{stack_a}{stack_space_a}"));

    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let rev = h.state().session.revision();
    let expected = h
        .state_mut()
        .session
        .execute(
            pcbcraft_engine::board::stack_exchange::PREVIEW_STACKUP_IPC2581,
            &json!({"board": board, "xml": two_stacks, "stackup": " A", "expected_revision": rev}),
        )
        .unwrap()["setup"]
        .clone();
    assert_eq!(expected["stackup"]["strata"][0]["thickness_nm"], json!(45_001));
    let token = h.state().session.board_setup_preview().unwrap().plan_token;
    h.state_mut().session.execute(pcbcraft_engine::CANCEL_BOARD_SETUP_PREVIEW, &json!({"plan_token": token})).unwrap();

    click(&mut h, "Board setup");
    page(&mut h, "Profiles");
    replace(&mut h, "IPC-2581 stackup name", " A");
    let (ticket, send) = h.state_mut().board_profile_files.stand_in();
    let Dialog::BoardSetup(edit) = &mut h.state_mut().dialog else { panic!("setup") };
    edit.profile_ticket = Some(ticket);
    send.send(Ok(profile_io::Outcome::IpcImported(two_stacks))).unwrap();
    h.run();
    let Dialog::BoardSetup(edit) = &h.state().dialog else { panic!("setup") };
    let preview = edit.ipc_preview.as_ref().expect("preview for \" A\"");
    assert_eq!(preview.staged_setup, expected);
    assert_eq!(edit.candidate.setup.stackup().strata[0].thickness_nm(), Some(45_001));
    click(&mut h, "Cancel");
}
