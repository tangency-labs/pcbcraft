#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use pcbcraft_engine::{
    authoring::{
        Action, Item, Kind as DrawingKind, Primitive, Session as Drawing,
        publishing::{self, Publication},
    },
    board::definition::RectPad,
    library::{
        parts::{Package, ReleasedPad},
        sources::{self, Documents},
    },
    schematic::{ElectricalType, Point},
};
use serde_json::{Value, json};

/// Create original drawings and a draft through shared commands; optional extra lands all belong to terminal 3.
fn fixture(extra_lands: i32) -> (PcbApp, u64, Documents, PinMapEdit) {
    let mut app = PcbApp::default();
    app.session.execute("project.new", &json!({})).unwrap();
    let manifest = publishing::new_library("pin-map-test", "Synthetic pin map", "MIT OR Apache-2.0").unwrap();
    let mut symbol = Drawing::new(Item::new(DrawingKind::Symbol).unwrap(), false).unwrap();
    let mut footprint = Drawing::new(Item::new(DrawingKind::Footprint).unwrap(), false).unwrap();
    let Primitive::Pad { pad } = &footprint.snapshot().objects[&1] else { panic!("missing starter pad") };
    let sample = pad.clone();
    for n in 3..=8 {
        symbol
            .execute(
                symbol.revision(),
                Action::Insert {
                    primitive: Primitive::Pin {
                        number: n.to_string(),
                        name: Some(format!("IO{n}")),
                        electrical_type: if n == 3 { ElectricalType::Input } else { ElectricalType::Output },
                        alternates: Vec::new(),
                        internal_pull: None,
                        pull_resistance_range: None,
                        at: Point { x_nm: -5_080_000, y_nm: i64::from(n - 2) * 1_270_000 },
                        appearance: None,
                    },
                },
            )
            .unwrap();
        footprint
            .execute(
                footprint.revision(),
                Action::Insert {
                    primitive: Primitive::Pad {
                        pad: RectPad { number: n.to_string(), center: Point { x_nm: i64::from(n) * 1_000_000, y_nm: 0 }, ..sample.clone() },
                    },
                },
            )
            .unwrap();
    }
    let extra: Vec<_> = (1..=extra_lands).map(|n| format!("LAND{n:04}")).collect();
    for (index, number) in extra.iter().enumerate() {
        footprint
            .execute(
                footprint.revision(),
                Action::Insert {
                    primitive: Primitive::Pad {
                        pad: RectPad { number: number.clone(), center: Point { x_nm: 1_000_000 * index as i64, y_nm: 2_000_000 }, ..sample.clone() },
                    },
                },
            )
            .unwrap();
    }
    let symbol = publishing::prepare(symbol.snapshot(), &manifest, 0, None, false).unwrap();
    let footprint = publishing::prepare(footprint.snapshot(), &manifest, 0, None, false).unwrap();
    let mut docs = Documents::from([("library.json".into(), manifest)]);
    docs.extend(symbol.documents().clone());
    docs.extend(footprint.documents().clone());
    app.session.execute(sources::LOAD, &json!({"source":"pin-map-test","documents":docs})).unwrap();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.part_new", &json!({"symbol":publishing::Publication::reference(&symbol)})).unwrap();
    let id = *app.library_editors.parts.keys().next().unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!("missing generic part") };
    part.name = "Eight-contact synthetic part".into();
    part.packages.insert(
        "eight".into(),
        Package {
            name: "Eight pads".into(),
            footprint: publishing::Publication::reference(&footprint),
            mapping: (1..=8)
                .map(|n| {
                    let mut pads = vec![n.to_string()];
                    if n == 3 {
                        pads.extend(extra.iter().cloned());
                    }
                    (n.to_string(), pads)
                })
                .collect(),
            unconnected_pads: Vec::new(),
            model: None,
        },
    );
    app.run_window_command(&ctx, "app.part_edit", &json!({"document":id,"expected_revision":1,"record":record})).unwrap();
    let edit = PinMapEdit { package: "eight".into(), terminal: "3".into(), old_pad: "3".into(), new_pad: "5".into(), released: ReleasedPad::Swap };
    (app, id, docs, edit)
}

/// Exercise the live MCP adapter rather than setting review or history fields directly.
fn command(app: &mut PcbApp, id: &str, params: Value) -> Result<Value, pcbcraft_mcp::Failure> {
    pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app, ctx: &egui::Context::default() },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    )
}

/// Load the prepared native bytes through the shared commands without confirming a host save.
/// The second preparation explicitly consents to publishing over the loaded first revision.
fn query(app: &mut PcbApp, id: u64, drawings: &Documents, previous: Option<&Documents>) -> (Value, Documents) {
    let mut docs = previous.unwrap_or(drawings).clone();
    let has_previous = previous.is_some();
    let prepared = app.library_editors.parts[&id]
        .session
        .prepare(app.session.libraries(), &docs["library.json"], u32::from(has_previous), has_previous, false)
        .unwrap();
    let address = publishing::Publication::reference(&prepared);
    docs.extend(prepared.documents().clone());
    app.session.execute(sources::LOAD, &json!({"source":"pin-map-test","documents":docs})).unwrap();
    let rows = command(
        app,
        sources::PART_PIN_MAP,
        json!({
            "library":address.library,"definition":address.id,"definition_revision":address.revision,"package":"eight"
        }),
    )
    .unwrap();
    (rows, docs)
}

/// Query all eight typed rows, review the explicit 3/5 swap, apply once, and restore canonical bytes with one Undo.
#[test]
fn eight_pin_map_preview_apply_query_and_undo() {
    let (mut app, id, drawings, edit) = fixture(0);
    let project = app.session.snapshot().unwrap();
    let (initial_map, first_documents) = query(&mut app, id, &drawings, None);
    let rows = initial_map["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["terminal"], (i + 1).to_string());
        let ty = match i {
            0 | 1 => "passive",
            2 => "input",
            _ => "output",
        };
        assert_eq!(row["type"], ty);
        assert_eq!(row["pads"], json!([(i + 1).to_string()]));
    }
    assert_eq!(rows[2]["name"], "IO3");
    assert_eq!(initial_map["unconnected_pads"], json!([]));
    let encode = |app: &PcbApp| {
        let Record::Part(part) = app.library_editors.parts[&id].session.record() else { panic!("missing part") };
        part.encode().unwrap()
    };
    let original = encode(&app);
    let request = |action| json!({"document":id,"expected_revision":2,"action":action,"edit":edit});
    let result = command(&mut app, "app.part_pin_map", request("preview")).unwrap();
    let review = &result["library_editors"]["part_documents"][0]["pin_map_review"];
    assert_eq!(
        review["preview"]["changes"],
        json!([
            {"terminal":"3","before":["3"],"after":["5"]},
            {"terminal":"5","before":["5"],"after":["3"]}
        ])
    );
    assert_eq!(encode(&app), original);
    assert_eq!(app.library_editors.parts[&id].session.revision(), 2);
    command(&mut app, "app.part_pin_map", request("apply")).unwrap();
    assert_eq!(app.library_editors.parts[&id].session.revision(), 3);
    let (after, _) = query(&mut app, id, &drawings, Some(&first_documents));
    assert_eq!(after["rows"][2]["pads"], json!(["5"]));
    assert_eq!(after["rows"][4]["pads"], json!(["3"]));
    command(&mut app, "app.part_history", json!({"document":id,"expected_revision":3})).unwrap();
    assert_eq!(encode(&app), original);
    assert!(std::sync::Arc::ptr_eq(&project, &app.session.snapshot().unwrap()));
}

/// Unreviewed, mismatched, canceled, stale, and newly unavailable reviews cannot edit the draft.
#[test]
fn pin_map_review_refusals_leave_history_and_content_unchanged() {
    let (mut app, id, _, edit) = fixture(0);
    let inspect = |app: &PcbApp| app.library_editors.parts[&id].session.inspect();
    let original = inspect(&app);
    let request = |action, expected_revision| json!({"document":id,"expected_revision":expected_revision,"action":action,"edit":edit});
    let run = |app: &mut PcbApp, params| command(app, "app.part_pin_map", params);
    assert!(run(&mut app, request("apply", 2)).unwrap_err().message().contains("Preview the pin map"));
    let mut nc = request("preview", 2);
    nc["edit"]["released"] = json!("unconnected"); // would leave terminal 5 unmapped
    assert!(run(&mut app, nc).unwrap_err().message().contains("Terminal 5"));
    assert_eq!(inspect(&app), original);
    run(&mut app, request("preview", 2)).unwrap();
    let mut other = request("apply", 2);
    other["edit"]["new_pad"] = json!("6");
    assert!(run(&mut app, other).unwrap_err().message().contains("Pin map review changed"));
    assert!(run(&mut app, request("cancel", 2)).unwrap_err().message().contains("Cancel takes no edit"));
    run(&mut app, json!({"document":id,"expected_revision":2,"action":"cancel"})).unwrap();
    assert!(run(&mut app, request("apply", 2)).unwrap_err().message().contains("Preview the pin map"));
    run(&mut app, request("preview", 2)).unwrap();
    command(&mut app, "app.part_history", json!({"document":id,"expected_revision":2})).unwrap();
    command(&mut app, "app.part_history", json!({"document":id,"expected_revision":3,"redo":true})).unwrap();
    let later = inspect(&app);
    assert!(run(&mut app, request("apply", 2)).unwrap_err().message().contains("Part document changed"));
    assert!(run(&mut app, request("apply", 4)).unwrap_err().message().contains("Pin map review changed"));
    run(&mut app, request("preview", 4)).unwrap();
    app.session.execute(sources::REMOVE, &json!({"source":"pin-map-test"})).unwrap();
    assert!(run(&mut app, request("apply", 4)).unwrap_err().message().contains("Pin map review changed"));
    assert_eq!(inspect(&app), later);
}

/// A focused raw buffer is not an uncommitted edit. Only a successful remap may clear it.
#[test]
fn pin_map_commands_distinguish_applied_and_unapplied_buffers() {
    let (mut app, id, _, edit) = fixture(0);
    let doc = &app.library_editors.parts[&id];
    let mut record = doc.session.record().clone();
    let Record::Part(part) = &mut record else { panic!("missing part") };
    part.description = Some("Precision part".into());
    app.replace_part_document(id, doc.session.revision(), record).unwrap();

    let revision = app.library_editors.parts[&id].session.revision();
    let inspect = |app: &PcbApp| app.library_editors.parts[&id].session.inspect();
    let original = inspect(&app);
    let raw = "Precision part   ";
    let key = "metadata/description";
    let set_buffer = |app: &mut PcbApp, value: &str| {
        app.library_editors.parts.get_mut(&id).unwrap().pending.insert(key.into(), value.into());
    };
    let request = |action| json!({"document":id,"expected_revision":revision,"action":action,"edit":edit});
    let run = |app: &mut PcbApp, params| command(app, "app.part_pin_map", params);
    let check_buffer = |app: &PcbApp, value: &str, unapplied| {
        let doc = &app.library_editors.parts[&id];
        assert_eq!(doc.pending.len(), 1);
        assert_eq!(doc.pending.get(key).map(String::as_str), Some(value));
        assert_eq!(doc.has_unapplied(), unapplied);
        assert_eq!(inspect(app), original);
    };
    set_buffer(&mut app, raw);
    check_buffer(&app, raw, false);
    run(&mut app, request("preview")).unwrap();
    check_buffer(&app, raw, false);

    let mut other = request("apply");
    other["edit"]["new_pad"] = json!("6");
    assert!(run(&mut app, other).unwrap_err().message().contains("Pin map review changed"));
    check_buffer(&app, raw, false);

    let invalid = "Two\nlines";
    set_buffer(&mut app, invalid);
    for action in ["preview", "apply"] {
        assert!(run(&mut app, request(action)).unwrap_err().message().contains("Apply or reset typed fields"));
        check_buffer(&app, invalid, true);
        assert!(app.library_editors.parts[&id].pin_map_review.is_some());
    }
    run(&mut app, json!({"document":id,"expected_revision":revision,"action":"cancel"})).unwrap();
    check_buffer(&app, invalid, true);
    assert!(app.library_editors.parts[&id].pin_map_review.is_none());

    set_buffer(&mut app, raw);
    run(&mut app, request("preview")).unwrap();
    run(&mut app, request("apply")).unwrap();
    let doc = &app.library_editors.parts[&id];
    assert!(doc.pending.is_empty());
    assert_eq!(doc.session.revision(), revision + 1);
    let Record::Part(part) = doc.session.record() else { panic!("missing part") };
    assert_eq!(part.description.as_deref(), Some("Precision part"));
    assert_eq!(part.packages["eight"].mapping["3"], ["5"]);
}

/// Discovery and request validation agree about which action requires or forbids an edit.
#[test]
fn pin_map_discovery_and_validation_agree_on_actions() {
    let command = crate::window_commands::window_catalog().into_iter().find(|cmd| cmd["id"] == "app.part_pin_map").unwrap();
    assert_eq!(
        command["params"]["oneOf"],
        json!([
            {"properties":{"action":{"enum":["preview","apply"]}},"required":["edit"]},
            {"properties":{"action":{"const":"cancel"}},"not":{"required":["edit"]}}
        ])
    );
    for (action, needs_edit) in [("preview", true), ("apply", true), ("cancel", false)] {
        for has_edit in [true, false] {
            let mut params = json!({"document":1,"expected_revision":2,"action":action});
            if has_edit {
                params["edit"] = json!({"package":"eight","terminal":"3","old_pad":"3","new_pad":"5","released":"swap"});
            }
            let result = crate::window_commands::check_command("app.part_pin_map", &params);
            if has_edit == needs_edit {
                result.unwrap();
            } else {
                let err = result.unwrap_err();
                assert_eq!(err.code(), "invalid_params");
                assert!(err.message().contains("Cancel takes no edit"));
            }
        }
    }
}

/// Discovery advertises the portable package ID grammar, and window validation enforces its boundaries.
#[test]
fn pin_map_package_schema_and_validation_agree() {
    let command = crate::window_commands::window_catalog().into_iter().find(|cmd| cmd["id"] == "app.part_pin_map").unwrap();
    let schema = &command["params"]["properties"]["edit"]["properties"]["package"];
    assert_eq!(
        schema,
        &json!({"type":"string","minLength":1,"maxLength":64,
        "pattern":"^[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?$","not":{"pattern":"[^a-z0-9-]"}})
    );
    for field in ["terminal", "old_pad", "new_pad"] {
        let number = &command["params"]["properties"]["edit"]["properties"][field];
        assert_eq!(number, &json!({"type":"string","minLength":1,"maxLength":8,"not":{"pattern":"[^A-Za-z0-9+_-]"}}));
        for (id, valid) in [("01", true), ("+A-1_234", true), ("", false), ("1\n", false), ("123456789", false)] {
            let mut params = json!({"document":1,"expected_revision":2,"action":"preview",
                "edit":{"package":"eight","terminal":"3","old_pad":"3","new_pad":"5","released":"swap"}});
            params["edit"][field] = json!(id);
            assert_eq!(crate::window_commands::check_command("app.part_pin_map", &params).is_ok(), valid, "{field} = {id:?}");
        }
    }
    let max = "a".repeat(64);
    let too_long = "a".repeat(65);
    for (package, valid) in [
        ("eight-a", true),
        ("a", true),
        ("9", true),
        ("a--b", true),
        (&max, true),
        ("Eight", false),
        ("foo_bar", false),
        ("-eight", false),
        ("eight-", false),
        ("", false),
        (&too_long, false),
        ("eight\n", false),
        ("é", false),
    ] {
        let params = json!({"document":1,"expected_revision":2,"action":"preview",
            "edit":{"package":package,"terminal":"3","old_pad":"3","new_pad":"5","released":"swap"}});
        let result = crate::window_commands::check_command("app.part_pin_map", &params);
        if valid {
            assert!(result.is_ok(), "{package:?} did not pass portable ID validation");
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.code(), "invalid_params", "{package:?}");
            assert!(error.message().contains("A portable package ID is required"), "{package:?}");
        }
    }
}

/// Run the part form inside a test harness with PCBcraft's interface fonts and chrome installed.
fn part_form_harness(size: egui::Vec2, app: PcbApp, id: u64) -> egui_kittest::Harness<'static, PcbApp> {
    let mut installed = false;
    egui_kittest::Harness::builder().with_size(size).with_max_steps(64).build_ui_state(
        move |ui, app: &mut PcbApp| {
            if !installed {
                pcbcraft_chrome::install(ui.ctx());
                installed = true;
            }
            app.part_document_form(ui, id);
        },
        app,
    )
}

/// Read terminal details in two packages of a clean published part without leaving a dirty draft.
#[test]
fn terminal_map_browses_two_packages_without_blocking_close() {
    use egui_kittest::kittest::Queryable;
    let (mut app, old_id, _, edit) = fixture(0);
    let mut record = app.library_editors.parts[&old_id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!("missing part") };
    let mut second = part.packages["eight"].clone();
    second.name = "Second package".into();
    second.mapping.insert("3".into(), vec!["5".into()]);
    second.mapping.insert("5".into(), vec!["3".into()]);
    part.packages.insert("second".into(), second);
    app.library_editors.close_part(old_id, true).unwrap();
    let id = app.library_editors.open_part(record.clone(), true, None).unwrap();
    let mut host = part_form_harness(egui::vec2(750., 1100.), app, id);
    host.run();
    host.get_by_label("Terminal pin map").click();
    host.run();
    for (package, details) in [("eight", "Pads for terminal 3: 3"), ("second", "Pads for terminal 3: 5")] {
        host.state_mut().library_editors.parts.get_mut(&id).unwrap().package = Some(package.into());
        host.run();
        host.get_by_label("Select terminal 3").focus();
        host.run();
        host.key_press(egui::Key::Enter);
        host.run();
        assert!(host.query_all_by_label(details).next().is_some(), "{package}");
        let doc = &host.state().library_editors.parts[&id];
        assert!(!doc.dirty(), "browsing {package} dirtied the published part");
        assert_eq!(doc.pin_map_input, PinMapEdit::default());
        assert!(doc.pin_map_review.is_none());
    }
    let app = host.state_mut();
    app.library_editors.close_part(id, false).unwrap();

    let id = app.library_editors.open_part(record, true, None).unwrap();
    let catalog = app.session.libraries();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    doc.pin_map_action(doc.session.revision(), catalog, super::pin_map::Action::Preview(edit)).unwrap();
    assert!(app.library_editors.close_part(id, false).unwrap_err().contains("unpublished changes"));
}

/// Drive the displayed terminal table and its review buttons through the actual part form.
#[test]
fn terminal_map_form_shows_and_applies_reviewed_swap() {
    use egui_kittest::kittest::Queryable;
    let (app, id, _, _) = fixture(0);
    let mut host = part_form_harness(egui::vec2(750., 1100.), app, id);
    host.run();
    host.get_by_label("Terminal pin map").click();
    host.run();
    assert!(host.query_all_by_label("Electrical type").next().is_some());
    for (label, input) in [("Terminal ID", "3"), ("Current pad", "3"), ("Replacement pad", "5")] {
        host.get_by_role_and_label(egui::accesskit::Role::TextInput, label).focus();
        host.run();
        host.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(input);
        host.run();
    }
    host.get_by_label("Preview remap").click();
    host.run();
    assert!(host.query_all_by_label("Terminal 3: 3 → 5").next().is_some());
    assert!(host.query_all_by_label("Terminal 5: 5 → 3").next().is_some());
    assert_eq!(host.state().library_editors.parts[&id].session.revision(), 2);
    host.get_by_label("Apply remap").click();
    host.run();
    let session = &host.state().library_editors.parts[&id].session;
    let Record::Part(part) = session.record() else { panic!("missing part") };
    assert_eq!(part.packages["eight"].mapping["3"], ["5"]);
    assert_eq!(session.revision(), 3);
}

/// The real form leaves both buttons enabled while the description retains its applied raw text.
#[test]
fn terminal_map_form_buttons_stay_enabled_with_applied_metadata() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let (mut app, id, _, edit) = fixture(0);
    app.library_editors.parts.get_mut(&id).unwrap().pin_map_input = edit.clone();
    let mut host = part_form_harness(egui::vec2(1000., 1300.), app, id);
    host.run();
    host.get_by_label("Terminal pin map").click();
    host.run();
    host.get_by_label("Expand Search metadata").click();
    host.run();
    host.get_by_label("Description").click();
    host.run();
    let raw = "Precision part   ";
    host.get_by_label("Description").type_text(raw);
    host.run();
    let doc = &host.state().library_editors.parts[&id];
    let revision = doc.session.revision();
    assert_eq!(doc.pending.get("metadata/description").map(String::as_str), Some(raw));
    assert!(!doc.has_unapplied());
    assert!(!host.get_by_label("Preview remap").accesskit_node().is_disabled());

    command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"preview","edit":edit})).unwrap();
    host.run();
    let doc = &host.state().library_editors.parts[&id];
    assert_eq!(doc.pending.get("metadata/description").map(String::as_str), Some(raw));
    assert!(!host.get_by_label("Preview remap").accesskit_node().is_disabled());
    assert!(!host.get_by_label("Apply remap").accesskit_node().is_disabled());
    host.get_by_label("Apply remap").click();
    host.run();
    let doc = &host.state().library_editors.parts[&id];
    assert!(doc.pending.is_empty());
    assert_eq!(doc.session.revision(), revision + 1);
    let Record::Part(part) = doc.session.record() else { panic!("missing part") };
    assert_eq!(part.description.as_deref(), Some("Precision part"));
    assert_eq!(part.packages["eight"].mapping["3"], ["5"]);
}

/// A compact form exposes every land outside clipped table cells and seeds the selected terminal's editor.
#[test]
fn compact_terminal_map_selects_and_displays_all_lands() {
    use egui_kittest::kittest::Queryable;
    let (app, id, _, _) = fixture(18);
    let mut host = part_form_harness(egui::vec2(440., 1100.), app, id);
    host.run();
    host.get_by_label("Terminal pin map").click();
    host.run();
    host.get_by_label("Select terminal 3").focus();
    host.run();
    host.key_press(egui::Key::Enter);
    host.run();
    let text = format!("Pads for terminal 3: 3, {}", (1..=18).map(|n| format!("LAND{n:04}")).collect::<Vec<_>>().join(", "));
    let details = host.get_by_label(&text);
    assert!(details.rect().width() <= 440.);
    let doc = &host.state().library_editors.parts[&id];
    assert_eq!(doc.pin_map_selection, Some(("eight".into(), "3".into())));
    assert_eq!(doc.pin_map_input, PinMapEdit::default());
    let current = host.get_by_role_and_label(egui::accesskit::Role::TextInput, "Current pad");
    assert!(current.value().unwrap_or_default().is_empty(), "multi-land edits must choose the released pad explicitly");
    assert_eq!(doc.session.revision(), 2);
}

/// Pointer clicks on terminal-map cell text must select the row instead of being captured by labels.
#[test]
fn terminal_map_pointer_clicks_select_rows() {
    use egui_kittest::kittest::Queryable;
    let (app, id, _, _) = fixture(0);
    let mut host = part_form_harness(egui::vec2(750., 1100.), app, id);
    host.run();
    host.get_by_label("Terminal pin map").click();
    host.run();
    assert_eq!(host.state().library_editors.parts[&id].pin_map_selection, None);
    for (cell_label, terminal, details) in [("IO3", "3", "Pads for terminal 3: 3"), ("IO5", "5", "Pads for terminal 5: 5")] {
        host.get_by_label(cell_label).click();
        host.run();
        let doc = &host.state().library_editors.parts[&id];
        assert_eq!(doc.pin_map_selection, Some(("eight".into(), terminal.into())));
        assert_eq!(doc.pin_map_input, PinMapEdit::default());
        assert_eq!(doc.session.revision(), 2);
        assert!(host.query_all_by_label(details).next().is_some(), "{cell_label}");
    }
}

/// Pending remap input on a clean published part keeps New-revision Publish disabled until applied.
#[test]
fn publish_dialog_requires_applied_part_changes_for_new_revision() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let (mut app, old_id, mut docs, edit) = fixture(0);
    let prepared = app.library_editors.parts[&old_id].session.prepare(app.session.libraries(), &docs["library.json"], 0, false, false).unwrap();
    let address = publishing::Publication::reference(&prepared);
    docs.extend(prepared.documents().clone());
    app.session.execute(sources::LOAD, &json!({"source":"pin-map-test","documents":docs})).unwrap();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "pin-map-test".into(),
        path: "synthetic-pin-map-test".into(),
        name: "Synthetic pin map".into(),
        writable: true,
    });
    let key = Key { library: address.library, id: address.id, revision: address.revision, kind: Kind::Part };
    let record = catalog_record(app.session.libraries(), &key).unwrap();
    app.library_editors.close_part(old_id, true).unwrap();
    let id = app.library_editors.open_part(record, true, Some("pin-map-test".into())).unwrap();

    let revision = app.library_editors.parts[&id].session.revision();
    command(&mut app, "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"preview","edit":edit})).unwrap();
    let doc = &app.library_editors.parts[&id];
    assert!(doc.dirty());
    assert!(!doc.session.dirty());
    assert!(!doc.has_unapplied());

    let mut installed = false;
    let mut host = egui_kittest::Harness::builder().with_size(egui::vec2(750., 900.)).with_max_steps(64).build_ui_state(
        move |ui, app: &mut PcbApp| {
            if !installed {
                pcbcraft_chrome::install(ui.ctx());
                installed = true;
            }
            app.part_document_form(ui, id);
            if let Dialog::LibraryPublish(draft) = std::mem::replace(&mut app.dialog, Dialog::None) {
                app.part_publish_dialog(ui.ctx(), draft);
            }
        },
        app,
    );
    host.run();
    host.get_by_label("Publish…").click();
    host.run();
    assert!(matches!(host.state().dialog, Dialog::LibraryPublish(_)));
    assert!(host.get_by_label("Publish").accesskit_node().is_disabled());

    host.get_by_role_and_label(egui::Role::ComboBox, "Save as").click();
    host.run();
    host.get_by_label("New item").click();
    host.run();
    assert!(!host.get_by_label("Publish copy").accesskit_node().is_disabled());

    host.get_by_label("Cancel").click();
    host.run();
    assert!(matches!(host.state().dialog, Dialog::None));

    command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"apply","edit":edit})).unwrap();
    assert!(host.state().library_editors.parts[&id].session.dirty());
    host.run();
    host.get_by_label("Publish…").click();
    host.run();
    assert!(matches!(host.state().dialog, Dialog::LibraryPublish(_)));
    assert!(!host.get_by_label("Publish").accesskit_node().is_disabled());
}

/// Editing form inputs after a preview blocks stale MCP apply without losing the newer input.
#[test]
fn gui_input_change_blocks_stale_mcp_pin_map_apply_until_fresh_preview() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let (app, id, _, edit) = fixture(0);
    let mut host = part_form_harness(egui::vec2(750., 1100.), app, id);
    host.run();
    host.get_by_label("Terminal pin map").click();
    host.run();
    let revision = host.state().library_editors.parts[&id].session.revision();
    command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"preview","edit":edit})).unwrap();
    host.run();
    assert!(!host.get_by_label("Apply remap").accesskit_node().is_disabled());

    host.get_by_role_and_label(egui::accesskit::Role::TextInput, "Replacement pad").click();
    host.run();
    host.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    host.key_press(egui::Key::Backspace);
    host.get_by_role_and_label(egui::accesskit::Role::TextInput, "Replacement pad").type_text("6");
    host.run();

    assert!(host.get_by_label("Apply remap").accesskit_node().is_disabled());
    assert!(host.query_all_by_label("Preview the current inputs again before applying.").next().is_some());
    let before = host.state().library_editors.parts[&id].session.inspect();
    assert_eq!(host.state().library_editors.parts[&id].pin_map_input.new_pad, "6");

    let err =
        command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"apply","edit":edit})).unwrap_err();
    assert!(err.message().contains("Pin map review changed"), "{}", err.message());
    let doc = &host.state().library_editors.parts[&id];
    assert_eq!(doc.session.inspect(), before);
    assert_eq!(doc.pin_map_input.new_pad, "6");

    let mut fresh = edit;
    fresh.new_pad = "6".into();
    command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"preview","edit":fresh})).unwrap();
    host.run();
    assert!(!host.get_by_label("Apply remap").accesskit_node().is_disabled());
    command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"apply","edit":fresh})).unwrap();
    let doc = &host.state().library_editors.parts[&id];
    assert_eq!(doc.session.revision(), revision + 1);
    assert_eq!(doc.pin_map_input, PinMapEdit::default());
    let Record::Part(part) = doc.session.record() else { panic!("missing part") };
    assert_eq!(part.packages["eight"].mapping["3"], ["6"]);
    assert_eq!(part.packages["eight"].mapping["6"], ["3"]);
}

/// Saving a project-local part refuses to drop pending remap input and succeeds once applied or cancelled.
#[test]
fn save_to_project_preserves_pending_remap_until_applied_or_cancelled() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let sheet = r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
           (symbol "R_1_1"
             (pin passive line (at -2.54 0 0) (length 1.27) (name "A") (number "1"))
             (pin passive line (at 2.54 0 180) (length 1.27) (name "B") (number "2")))))
        (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1") (property "Value" "1k")))"#;
    let board = r#"(kicad_pcb (version 20260206)
        (footprint "Test:R_0402" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
           (pad "1" smd rect (at -0.5 0) (size 0.5 0.5) (layers "F.Cu"))
           (pad "2" smd rect (at 0.5 0) (size 0.5 0.5) (layers "F.Cu"))))"#;
    let dir = tempfile::tempdir().unwrap();
    let sch_path = dir.path().join("LocalPart.kicad_sch");
    let pcb_path = sch_path.with_extension("kicad_pcb");
    std::fs::write(&sch_path, sheet).unwrap();
    std::fs::write(&pcb_path, board).unwrap();
    let project = pcbcraft_storage::kicad::import_with_models(&sch_path, Some(&pcb_path), None, None).unwrap().project;
    let project_id = project.id();

    let mut app = PcbApp::default();
    app.session.open_snapshot(project);
    let base = app.project_library_inventory().unwrap().entries().find(|entry| entry.item.key.kind == Kind::Part).unwrap().item.key.clone();
    let open_local = |app: &mut PcbApp, key: &Key| -> (u64, String) {
        let local = app.import_draft(Some(project_id), key, false).unwrap().unwrap();
        let inv = app.project_library_inventory().unwrap();
        let part = inv.item(key).unwrap().part().unwrap();
        let package = part.packages.keys().next().unwrap().clone();
        let id = app.library_editors.open_part(Record::Part((*part).clone()), true, None).unwrap();
        let doc = app.library_editors.parts.get_mut(&id).unwrap();
        doc.project = Some(project_id);
        doc.local = Some(local);
        (id, package)
    };

    let (id, package) = open_local(&mut app, &base);
    let edit = PinMapEdit { package: package.clone(), terminal: "1".into(), old_pad: "1".into(), new_pad: "2".into(), released: ReleasedPad::Swap };
    let revision = app.library_editors.parts[&id].session.revision();
    let project_revision = app.session.revision();

    // Unpreviewed pending remap input blocks Save to project and preserves the draft.
    app.library_editors.parts.get_mut(&id).unwrap().pin_map_input = edit.clone();
    assert!(app.library_editors.parts[&id].has_pending_pin_map());
    assert!(app.library_editors.parts[&id].dirty());
    assert!(!app.library_editors.parts[&id].has_unapplied());
    let err = app.begin_library_publish(id).unwrap_err();
    assert!(err.contains("Apply or cancel the pending pin-map remap"), "{err}");
    assert!(app.library_editors.parts.contains_key(&id));
    assert_eq!(app.library_editors.parts[&id].pin_map_input, edit);
    assert_eq!(app.session.revision(), project_revision);

    // Previewed remap input also disables the GUI footer button and blocks programmatic save.
    command(&mut app, "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"preview","edit":edit})).unwrap();
    let mut host = part_form_harness(egui::vec2(750., 1100.), app, id);
    host.run();
    assert!(host.query_all_by_label("Apply or cancel remap").next().is_some());
    assert!(host.get_by_role_and_label(egui::accesskit::Role::Button, "Save to project").accesskit_node().is_disabled());
    let err = host.state_mut().begin_library_publish(id).unwrap_err();
    assert!(err.contains("Apply or cancel the pending pin-map remap"), "{err}");
    assert!(host.state().library_editors.parts.contains_key(&id));
    assert!(host.state().library_editors.parts[&id].pin_map_review.is_some());
    assert_eq!(host.state().library_editors.parts[&id].pin_map_input, edit);
    assert_eq!(host.state().session.revision(), project_revision);

    // Cancel clears pending remap input and allows Save to project to commit the unchanged record.
    command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"cancel"})).unwrap();
    host.run();
    assert!(!host.state().library_editors.parts[&id].has_pending_pin_map());
    assert!(!host.get_by_role_and_label(egui::accesskit::Role::Button, "Save to project").accesskit_node().is_disabled());
    host.state_mut().begin_library_publish(id).unwrap();
    assert!(!host.state().library_editors.parts.contains_key(&id));
    let rev2 = Key { revision: base.revision + 1, ..base.clone() };
    let saved_after_cancel = host.state().project_library_inventory().unwrap().item(&rev2).unwrap().part().unwrap().clone();
    assert_eq!(saved_after_cancel.packages[&package].mapping["1"], ["1"]);
    assert_eq!(saved_after_cancel.packages[&package].mapping["2"], ["2"]);

    // After Preview + Apply, Save to project commits the remapped record and closes cleanly.
    let app = host.state_mut();
    let (id2, _) = open_local(app, &rev2);
    let revision2 = app.library_editors.parts[&id2].session.revision();
    command(app, "app.part_pin_map", json!({"document":id2,"expected_revision":revision2,"action":"preview","edit":edit})).unwrap();
    command(app, "app.part_pin_map", json!({"document":id2,"expected_revision":revision2,"action":"apply","edit":edit})).unwrap();
    assert!(!app.library_editors.parts[&id2].has_pending_pin_map());
    app.begin_library_publish(id2).unwrap();
    assert!(!app.library_editors.parts.contains_key(&id2));
    let rev3 = Key { revision: rev2.revision + 1, ..base };
    let saved_after_apply = app.project_library_inventory().unwrap().item(&rev3).unwrap().part().unwrap().clone();
    assert_eq!(saved_after_apply.packages[&package].mapping["1"], ["2"]);
    assert_eq!(saved_after_apply.packages[&package].mapping["2"], ["1"]);
}

/// Live MCP preview cannot displace pending remap input or a retained review for another edit or package.
#[test]
fn live_pin_map_preview_preserves_pending_input_and_review() {
    use egui_kittest::kittest::Queryable;
    let (mut app, id, _, edit_eight) = fixture(0);
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!("missing generic part") };
    let mut second = part.packages["eight"].clone();
    second.name = "Second package".into();
    part.packages.insert("second".into(), second);
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.part_edit", &json!({"document":id,"expected_revision":2,"record":record})).unwrap();

    let revision = app.library_editors.parts[&id].session.revision();
    let before = app.library_editors.parts[&id].session.inspect();
    let edit_second = PinMapEdit { package: "second".into(), ..edit_eight.clone() };
    let edit_eight_six = PinMapEdit { new_pad: "6".into(), ..edit_eight.clone() };
    let preview = |app: &mut PcbApp, edit: &PinMapEdit| {
        command(app, "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"preview","edit":edit}))
    };

    // 1. Partial unpreviewed GUI input blocks live previews for both the same and another package.
    let partial = PinMapEdit { new_pad: String::new(), ..edit_eight.clone() };
    app.library_editors.parts.get_mut(&id).unwrap().pin_map_input = partial.clone();
    for candidate in [&edit_second, &edit_eight] {
        let err = preview(&mut app, candidate).unwrap_err();
        assert!(err.message().contains("Apply or cancel the pending pin-map remap"), "{}", err.message());
        let doc = &app.library_editors.parts[&id];
        assert_eq!(doc.pin_map_input, partial);
        assert!(doc.pin_map_review.is_none());
        assert_eq!(doc.session.inspect(), before);
    }

    // 2. Complete unpreviewed input blocks different edits/packages, but allows previewing itself.
    app.library_editors.parts.get_mut(&id).unwrap().pin_map_input = edit_eight.clone();
    for candidate in [&edit_second, &edit_eight_six] {
        let err = preview(&mut app, candidate).unwrap_err();
        assert!(err.message().contains("Apply or cancel the pending pin-map remap"), "{}", err.message());
        let doc = &app.library_editors.parts[&id];
        assert_eq!(doc.pin_map_input, edit_eight);
        assert!(doc.pin_map_review.is_none());
    }
    preview(&mut app, &edit_eight).unwrap();
    let retained_review = serde_json::to_value(app.library_editors.parts[&id].pin_map_review()).unwrap();

    // 3. Retained preview enforces the same boundary in both GUI and live MCP.
    let mut host = part_form_harness(egui::vec2(750., 1100.), app, id);
    host.state_mut().library_editors.parts.get_mut(&id).unwrap().package = Some("second".into());
    host.run();
    assert!(host.query_all_by_label("A remap is pending in package eight.").next().is_some());
    for candidate in [&edit_second, &edit_eight_six] {
        let err = preview(host.state_mut(), candidate).unwrap_err();
        assert!(err.message().contains("Apply or cancel the pending pin-map remap"), "{}", err.message());
        let doc = &host.state().library_editors.parts[&id];
        assert_eq!(doc.pin_map_input, edit_eight);
        assert_eq!(serde_json::to_value(doc.pin_map_review()).unwrap(), retained_review);
        assert_eq!(doc.session.inspect(), before);
    }
    // Re-previewing the exact same edit refreshes without displacing input.
    preview(host.state_mut(), &edit_eight).unwrap();
    assert_eq!(host.state().library_editors.parts[&id].pin_map_input, edit_eight);

    // 4. After editing the form input to pad 6, a stale preview for pad 5 or another package cannot overwrite it.
    host.state_mut().library_editors.parts.get_mut(&id).unwrap().pin_map_input = edit_eight_six.clone();
    for candidate in [&edit_eight, &edit_second] {
        let err = preview(host.state_mut(), candidate).unwrap_err();
        assert!(err.message().contains("Apply or cancel the pending pin-map remap"), "{}", err.message());
        let doc = &host.state().library_editors.parts[&id];
        assert_eq!(doc.pin_map_input, edit_eight_six);
        assert_eq!(serde_json::to_value(doc.pin_map_review()).unwrap(), retained_review);
    }
    // Previewing the exact current form input refreshes the stale review.
    preview(host.state_mut(), &edit_eight_six).unwrap();
    let updated_review = serde_json::to_value(host.state().library_editors.parts[&id].pin_map_review()).unwrap();
    assert_eq!(updated_review["edit"]["new_pad"], "6");

    // 5. Explicit cancel clears pending state so another package's preview and apply can proceed.
    command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"cancel"})).unwrap();
    assert!(!host.state().library_editors.parts[&id].has_pending_pin_map());
    preview(host.state_mut(), &edit_second).unwrap();
    command(host.state_mut(), "app.part_pin_map", json!({"document":id,"expected_revision":revision,"action":"apply","edit":edit_second})).unwrap();
    let doc = &host.state().library_editors.parts[&id];
    assert_eq!(doc.session.revision(), revision + 1);
    let Record::Part(part) = doc.session.record() else { panic!("missing generic part") };
    assert_eq!(part.packages["eight"].mapping["3"], ["3"]);
    assert_eq!(part.packages["second"].mapping["3"], ["5"]);
    assert_eq!(part.packages["second"].mapping["5"], ["3"]);
}
