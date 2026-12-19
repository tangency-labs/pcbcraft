//! Real Rules controls and live MCP produce the same differential-pair project bytes.

use super::*;
use crate::tests::{click, click_tab};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_engine::{
    Session,
    command_api::COMMAND_API_VERSION,
    persistence::{Documents, encode_documents},
};

/// The board harness and its persistent net choices as (ID, chooser label).
type Fixture = (Harness<'static, PcbApp>, Vec<(Uuid, String)>);

/// Create a board with three independent, command-authored persistent nets for the two clients.
fn fixture() -> Result<Fixture, String> {
    let mut app = PcbApp::default();
    app.start_new_project_in(crate::Workspace::Board);
    let sheet = app.session.project().ok_or("new project is open")?.sheet_target().id();
    let pins = (0..6)
        .map(|index| -> Result<serde_json::Value, String> {
            app.run(
                pcbcraft_engine::PLACE_RESISTOR,
                &json!({"sheet":sheet,"x_nm":index*25_400_000,"y_nm":0,"expected_revision":app.session.revision()}),
            );
            assert!(app.message.is_none(), "{:?}", app.message);
            let symbol = app.session.project().and_then(|project| project.symbols().last()).ok_or("placed resistor")?.id();
            Ok(json!({"symbol":symbol,"terminal":"1"}))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for pair in pins.as_chunks::<2>().0 {
        app.run(pcbcraft_engine::CONNECT_PINS, &json!({"sheet":sheet,"from":pair[0],"to":pair[1],"expected_revision":app.session.revision()}));
        assert!(app.message.is_none(), "{:?}", app.message);
        app.run(nets::PROMOTE, &json!({"sheet":sheet,"anchor":pair[0],"expected_revision":app.session.revision()}));
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    // A published pair repaints every editor window and the main window, which can take more
    // than the default four steps to settle; other whole-app harnesses use the same bound.
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1200., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let registry = h.state().session.project().ok_or("project stays open")?.inspect_net_registry()?;
    let choices: Vec<_> =
        crate::board_net_choice::net_choices(&registry).into_iter().filter_map(|c| c.id.map(|id| (id, choice_label(&c.label, id)))).collect();
    assert_eq!(choices.len(), 3);
    Ok((h, choices))
}

/// Enter through the board's actual Analyze ribbon and its Rules form.
fn open(h: &mut Harness<'_, PcbApp>) {
    click_tab(h, "Analyze");
    click(h, "Edit net classes, assignments and board defaults.");
    click(h, "Differential pairs…");
    wait_for_choices(h);
}

/// Small fixtures finish their bounded capture and filter work before chooser interaction.
fn wait_for_choices(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..64 {
        if matches!(&h.state().dialog, Dialog::Pairs(edit) if edit.pages.is_some() && !edit.choices.busy()
            && edit.query_key.as_ref().is_some_and(|(selected, query)| *selected == edit.selected && query == &edit.search))
        {
            return;
        }
        h.step();
    }
    panic!("pair chooser did not prepare: {:?}", h.state().dialog);
}

/// Step the deferred review worker until it publishes its report or refusal.
fn wait_for_review(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..128 {
        if matches!(&h.state().dialog, Dialog::Pairs(edit) if edit.review.as_ref().is_some_and(|review| !review.busy())) {
            h.run();
            return;
        }
        h.step();
    }
    panic!("pair review did not finish: {:?}", h.state().dialog);
}

/// Choose exact UI rows, including polarity and record selection, through shared combo controls.
fn select(h: &mut Harness<'_, PcbApp>, field: &str, row: &str) {
    h.get_by_role_and_label(egui::Role::ComboBox, field).click();
    h.run();
    click(h, row);
    wait_for_choices(h);
}

/// Drive the ordinary text field with focused input rather than modifying the draft directly.
fn name(h: &mut Harness<'_, PcbApp>, text: &str) {
    h.get_by_role_and_label(egui::Role::TextInput, "Pair name").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.get_by_role_and_label(egui::Role::TextInput, "Pair name").type_text(text);
    h.run();
}

/// Deliver the same catalog command through live MCP, with only the live session's own revision.
fn mcp(app: &mut PcbApp, command: &str, mut params: serde_json::Value) -> Result<serde_json::Value, String> {
    if command != "edit.undo" {
        params["expected_revision"] = json!(app.session.revision());
    }
    let request = json!({"method":"engine.execute","params":{"command":command,"params":params,"inspect":false,"version":COMMAND_API_VERSION}});
    let ctx = egui::Context::default();
    let (reply, _) = app.begin_test_live_request(&ctx, request);
    for _ in 0..100 {
        app.poll_remote_pair(&ctx);
        if let Ok(value) = reply.try_recv() {
            assert!(value.get("error").is_none(), "{value}");
            return Ok(value["result"].clone());
        }
    }
    Err(format!("live command did not complete: {command}"))
}

/// Test frames advance one deterministic snapshot batch each.
fn wait_for_pair(h: &mut Harness<'_, PcbApp>, expected_revision: u64) -> Result<(), String> {
    for _ in 0..100 {
        if h.state().session.revision() == expected_revision {
            h.run();
            return Ok(());
        }
        h.run();
    }
    Err(format!("pair command did not publish: {:?}", h.state().dialog))
}

/// Compare native working documents, not only a view or a catalog projection.
fn bytes(app: &PcbApp) -> Result<Documents, String> {
    encode_documents(app.session.snapshot().ok_or("project snapshot")?)
}

/// Create, update and remove through actual GUI controls and the live MCP adapter. Replay the
/// GUI's allocated UUID in MCP to compare identity-bearing bytes after every action, then undo
/// one deletion in each client and recover the exact bytes from immediately before deletion.
#[test]
fn pair_editor_and_live_mcp_match_project_bytes_and_one_undo() {
    let (mut h, choices) = fixture().unwrap();
    let [(p, positive), (n, negative), (spare, spare_name)] = choices.as_slice() else { panic!("expected three nets") };
    let mut live = PcbApp::default();
    live.session.open_snapshot(h.state().session.snapshot().unwrap());
    let initial = bytes(h.state()).unwrap();
    open(&mut h);
    name(&mut h, "Data");
    select(&mut h, "Positive net", positive);
    select(&mut h, "Negative net", negative);
    let revision = h.state().session.revision();
    click(&mut h, "Save pair");
    wait_for_pair(&mut h, revision + 1).unwrap();
    let pair = h.state().session.project().unwrap().differential_pairs()[0].id;
    let create = json!({"pair":pair,"name":"Data","positive":p,"negative":n});
    let mut preview = create.clone();
    preview["dry_run"] = json!(true);
    let proposed = mcp(&mut live, nets::CREATE_PAIR, preview).unwrap();
    assert_eq!(proposed["pair_change"]["after"]["id"], json!(pair));
    assert_eq!(bytes(&live).unwrap(), initial);
    let created = mcp(&mut live, nets::CREATE_PAIR, create).unwrap();
    assert_eq!(created["pair"]["id"], json!(pair), "the live reply names the stored record");
    assert_eq!(created["pair"]["name"], json!("Data"));
    assert_eq!((created["pair"]["positive"].clone(), created["pair"]["negative"].clone()), (json!(p), json!(n)));
    assert!(created["pair"].get("state").is_none(), "an active pair omits review state");
    assert_eq!(bytes(h.state()).unwrap(), bytes(&live).unwrap());

    open(&mut h);
    select(&mut h, "Existing pair", &choice_label("Data", pair));
    name(&mut h, "Read data");
    select(&mut h, "Negative net", spare_name);
    let revision = h.state().session.revision();
    click(&mut h, "Save pair");
    wait_for_pair(&mut h, revision + 1).unwrap();
    mcp(&mut live, nets::UPDATE_PAIR, json!({"pair":pair,"name":"Read data","positive":p,"negative":spare})).unwrap();
    let edited = bytes(h.state()).unwrap();
    assert_eq!(edited, bytes(&live).unwrap());

    open(&mut h);
    select(&mut h, "Existing pair", &choice_label("Read data", pair));
    let revision = h.state().session.revision();
    click(&mut h, "Remove pair");
    wait_for_pair(&mut h, revision + 1).unwrap();
    mcp(&mut live, nets::REMOVE_PAIR, json!({"pair":pair})).unwrap();
    assert_eq!(bytes(h.state()).unwrap(), initial);
    assert_eq!(bytes(h.state()).unwrap(), bytes(&live).unwrap());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run();
    mcp(&mut live, "edit.undo", json!({})).unwrap();
    assert_eq!(bytes(h.state()).unwrap(), edited);
    assert_eq!(bytes(h.state()).unwrap(), bytes(&live).unwrap());
}

/// Submit a cold pair via the editor's browser queue. Observe actual native writer work for
/// several frame budgets on a large opened project, then revoke it while Save is still pending.
#[test]
fn large_browser_pair_capacity_yields_and_cancels_during_native_save() {
    use crate::board_drc::jobs::{Queue, Request, Work};
    use pcbcraft_engine::persistence::{ENTRY_POINT, decode_documents};

    const EXTRA_PARTS: u64 = 1024;
    let (h, choices) = fixture().unwrap();
    let mut docs = bytes(h.state()).unwrap();
    let mut project: serde_json::Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    let sheet_path = docs.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let mut sheet: serde_json::Value = serde_json::from_slice(&docs[&sheet_path]).unwrap();
    let part = project["components"][0].clone();
    let symbol = sheet["symbols"][0].clone();
    for i in 0..EXTRA_PARTS {
        let mut component = part.clone();
        let instance = 10_000 + 2 * i;
        component["id"] = json!(instance);
        component["reference_number"] = json!(100 + i);
        component["reference"] = json!(format!("R{}", 100 + i));
        project["components"].as_array_mut().unwrap().push(component);
        let mut placement = symbol.clone();
        placement["id"] = json!(instance + 1);
        placement["component"] = json!(instance);
        placement["x_nm"] = json!((i % 32) * 25_400_000);
        placement["y_nm"] = json!((i / 32 + 1) * 25_400_000);
        sheet["symbols"].as_array_mut().unwrap().push(placement);
    }
    project["numeric_id_high_water"] = json!(10_000 + 2 * EXTRA_PARTS);
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&project).unwrap());
    docs.insert(sheet_path, serde_json::to_vec(&sheet).unwrap());
    let mut session = pcbcraft_engine::Session::default();
    session.open_snapshot(decode_documents(&docs).unwrap());
    let original = session.snapshot().unwrap();
    assert_eq!(original.components().count(), 6 + EXTRA_PARTS as usize);
    let revision = session.revision();
    let pair = nets::new_pair_id().unwrap();
    let params = json!({"pair":pair,"name":"Cold pair","positive":choices[0].0,"negative":choices[1].0,"expected_revision":revision});
    let mut queue = Queue::default();
    queue.submit(Request { id: 1, job: session.prepare_pair_edit(nets::CREATE_PAIR, &params).unwrap() });
    let per_poll = <nets::PairEditJob as Work>::BROWSER_BATCH;
    let mut measured = 0;
    for _ in 0..64 {
        assert!(queue.poll().is_none());
        let progress = queue.progress().unwrap();
        if progress.stage == "Encoding native pair documents" {
            assert!(progress.completed - measured <= per_poll);
            measured = progress.completed;
        }
        if measured >= per_poll * 16 {
            break;
        }
    }
    assert_eq!(measured, per_poll * 16);
    assert!(measured < EXTRA_PARTS as usize);
    queue.cancel();
    let revoked = queue.poll().expect("cancellation returns on the next frame");
    assert_eq!(revoked.id, 1);
    assert!(revoked.report.unwrap().is_none());
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&original, &session.snapshot().unwrap()));
    assert!(session.project().unwrap().differential_pairs().is_empty());

    queue.submit(Request { id: 2, job: session.prepare_pair_edit(nets::CREATE_PAIR, &params).unwrap() });
    let complete = (0..4096).find_map(|_| queue.poll()).expect("fresh cold work finishes");
    let prepared = complete.report.unwrap().unwrap().unwrap();
    assert!(Arc::ptr_eq(&original, &session.snapshot().unwrap()));
    session.complete_pair_edit(prepared, false).unwrap();
    assert_eq!(session.revision(), revision + 1);
    let final_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(decode_documents(&final_docs).unwrap().differential_pairs()[0].id, pair);
}

/// Build a legal native snapshot with 1,000 active identities and 250 existing pairs, without
/// timing setup/decoding or executing thousands of individual topology transactions.
fn large_chooser_project() -> Arc<Project> {
    use pcbcraft_engine::persistence::{ENTRY_POINT, decode_documents};
    let (mut h, choices) = fixture().unwrap();
    mcp(h.state_mut(), nets::CREATE_PAIR, json!({"pair":nets::new_pair_id().unwrap(),"name":"Seed","positive":choices[0].0,"negative":choices[1].0}))
        .unwrap();
    let mut docs = bytes(h.state()).unwrap();
    let mut root: serde_json::Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    let instances_path = docs.keys().find(|path| path.ends_with("instances.json")).unwrap().clone();
    let mut instances: serde_json::Value = serde_json::from_slice(&docs[&instances_path]).unwrap();
    let sheet_path = docs.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let mut sheet: serde_json::Value = serde_json::from_slice(&docs[&sheet_path]).unwrap();
    let component = root["components"][0].clone();
    let symbol = sheet["symbols"][0].clone();
    let wire = sheet["wires"][0].clone();
    let record = instances["net_registry"]["records"][0].clone();
    for i in 0_u64..997 {
        let base = 10_000 + i * 5;
        let grid_index = i64::try_from(i).unwrap();
        let x = -965_200_000 + (grid_index % 35) * 50_800_000;
        let y = -952_500_000 + (grid_index / 35) * 50_800_000;
        for j in 0..2 {
            let mut part = component.clone();
            let reference = 100 + i * 2 + j;
            part["id"] = json!(base + j);
            part["reference_number"] = json!(reference);
            part["reference"] = json!(format!("R{reference}"));
            root["components"].as_array_mut().unwrap().push(part);
            let mut placed = symbol.clone();
            placed["id"] = json!(base + 2 + j);
            placed["component"] = json!(base + j);
            placed["x_nm"] = json!(x + i64::try_from(j).unwrap() * 25_400_000);
            placed["y_nm"] = json!(y);
            sheet["symbols"].as_array_mut().unwrap().push(placed);
        }
        let mut route = wire.clone();
        route["id"] = json!(base + 4);
        route["from"] = json!({"symbol":base+2,"pin":"1"});
        route["to"] = json!({"symbol":base+3,"pin":"1"});
        route.as_object_mut().unwrap().remove("bends");
        sheet["wires"].as_array_mut().unwrap().push(route);
        let mut identity = record.clone();
        identity["id"] = json!(Uuid::from_u128(u128::from(i) + 1));
        identity["generated_number"] = json!(i + 100);
        identity["primary"]["object"] = json!(base);
        identity["fallbacks"] = json!([]);
        instances["net_registry"]["records"].as_array_mut().unwrap().push(identity);
    }
    for i in 0_u128..249 {
        instances["net_registry"]["pairs"].as_array_mut().unwrap().push(json!({
            "id":Uuid::from_u128(10_000+i),"positive":Uuid::from_u128(2*i+1),"negative":Uuid::from_u128(2*i+2),"name":format!("Pair {i:03}")
        }));
    }
    for field in ["records", "pairs"] {
        instances["net_registry"][field].as_array_mut().unwrap().sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    }
    root["numeric_id_high_water"] = json!(10_000 + 5 * 997);
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&root).unwrap());
    docs.insert(instances_path, serde_json::to_vec(&instances).unwrap());
    docs.insert(sheet_path, serde_json::to_vec(&sheet).unwrap());
    decode_documents(&docs).unwrap()
}

/// Exercise the real modal from a current editor view, including unchanged frames and a
/// worst-case no-match search. Verify bounded visits and record elapsed times without thresholds.
#[test]
fn large_pair_chooser_reuses_capture_and_bounds_filter_frames() {
    use crate::board_drc::jobs::Work;
    use std::time::Instant;
    let project = large_chooser_project();
    assert_eq!((project.pair_chooser_identity_count(), project.differential_pairs().len()), (1000, 250));
    let (mut h, _) = fixture().unwrap();
    let app = h.state_mut();
    app.session.open_snapshot(project);
    app.views.active.bind_opened_project(&app.session);
    h.run();
    let source = h.state().views.active.input(&h.state().session).unwrap();
    let opening = Instant::now();
    h.state_mut().begin_pairs_from(source).unwrap();
    let Dialog::Pairs(edit) = &mut h.state_mut().dialog else { panic!("expected editor modal") };
    let admission = opening.elapsed();
    assert_eq!(edit.choices.progress().unwrap().completed, 0);
    assert!(edit.index.is_none());
    let batch = <choices::Job as Work>::BROWSER_BATCH;
    let mut progress = 0;
    let mut capture_frames = 0;
    while edit.index.is_none() && capture_frames < 64 {
        edit.poll_choices(true);
        if let Some(work) = edit.choices.progress() {
            assert!(work.completed - progress <= batch);
            progress = work.completed;
        }
        capture_frames += 1;
    }
    assert_eq!(progress, 1_250 / batch * batch);
    assert_eq!(capture_frames, 1_250 / batch + 1);
    let index = edit.index.clone().unwrap();
    assert_eq!(index.active_unpaired, 500);
    for _ in 0..64 {
        edit.poll_choices(true);
        if edit.pages.is_some() {
            break;
        }
    }
    assert_eq!(edit.pages.as_ref().unwrap().positive.len(), 51);
    let initial_pages = opening.elapsed();
    let stored = edit.choices.completed;
    let unchanged = Instant::now();
    for _ in 0..120 {
        edit.poll_choices(true);
        assert!(!edit.choices.busy());
    }
    assert_eq!(edit.choices.completed, stored);
    let unchanged = unchanged.elapsed();

    let filtering = Instant::now();
    edit.search = "no matching choice".into();
    progress = 0;
    let mut filter_frames = 0;
    while filter_frames < 64 {
        edit.poll_choices(true);
        filter_frames += 1;
        if let Some(work) = edit.choices.progress() {
            assert!(work.completed - progress <= batch);
            progress = work.completed;
        } else {
            break;
        }
    }
    assert_eq!(progress, 1_250 / batch * batch);
    assert_eq!(filter_frames, 1_250 / batch + 1);
    assert!(Arc::ptr_eq(&index, edit.index.as_ref().unwrap()));
    let pages = edit.pages.as_ref().unwrap();
    assert!(pages.pairs.is_empty() && pages.positive.is_empty() && pages.negative.is_empty());
    eprintln!(
        "1,000 identities/250 pairs: admission {admission:?}; initial pages {initial_pages:?}; 120 unchanged picker frames {unchanged:?}; no-match query {filter_frames} slices {:?}",
        filtering.elapsed()
    );
}

/// Build a legal multi-sheet native snapshot with 1,000 distinct `AnchorKind::Label` named nets
/// (`SIG_0000`..`SIG_0999`) across five sheets (200 local labels per sheet, within `MAX_LABELS`),
/// then warm `named_graph` while leaving `overview_interfaces` cold so the chooser must warm the
/// shared interface index incrementally rather than linearly scanning `graph.interfaces`.
fn large_warm_labeled_chooser_project() -> Arc<Project> {
    use pcbcraft_engine::persistence::{ENTRY_POINT, decode_documents};
    let mut app = PcbApp::default();
    app.start_new_project_in(crate::Workspace::Board);
    for sheet_num in 2..=5 {
        app.run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name": format!("Sheet {sheet_num}"), "expected_revision": app.session.revision()}));
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    let sheets: Vec<_> = app.session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    assert_eq!(sheets.len(), 5);
    for (sheet_idx, target) in sheets.iter().enumerate() {
        let name = format!("SIG_{:04}", sheet_idx * 200);
        app.run(
            pcbcraft_engine::net_labels::ADD,
            &json!({"sheet": target.id(), "name": name, "style": "local", "x_nm": 0, "y_nm": 0, "expected_revision": app.session.revision()}),
        );
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    let mut docs = bytes(&app).unwrap();
    let mut root: serde_json::Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    let instances_path = docs.keys().find(|path| path.ends_with("instances.json")).unwrap().clone();
    let mut instances: serde_json::Value = serde_json::from_slice(&docs[&instances_path]).unwrap();
    for (sheet_idx, target) in sheets.iter().enumerate() {
        let sheet_path = format!("sheets/{}.json", target.id());
        let mut sheet: serde_json::Value = serde_json::from_slice(&docs[&sheet_path]).unwrap();
        let seed_label = sheet["net_labels"][0].clone();
        let seed_label_id = seed_label["id"].as_u64().unwrap();
        let seed_record = instances["net_registry"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["primary"]["object"].as_u64() == Some(seed_label_id))
            .unwrap()
            .clone();
        assert_eq!(seed_record["primary"]["kind"], "label");
        for local_idx in 1_u64..200 {
            let global_idx = (sheet_idx as u64) * 200 + local_idx;
            let label_id = 20_000 + global_idx;
            let mut label = seed_label.clone();
            label["id"] = json!(label_id);
            label["name"] = json!(format!("SIG_{global_idx:04}"));
            label["at"] = json!({
                "x_nm": i64::try_from(local_idx % 20).unwrap() * 25_400_000,
                "y_nm": i64::try_from(local_idx / 20 + 1).unwrap() * 25_400_000,
            });
            sheet["net_labels"].as_array_mut().unwrap().push(label);
            let mut identity = seed_record.clone();
            identity["id"] = json!(Uuid::from_u128(u128::from(global_idx) + 1));
            identity["generated_number"] = json!(global_idx + 100);
            identity["primary"]["object"] = json!(label_id);
            identity["fallbacks"] = json!([]);
            instances["net_registry"]["records"].as_array_mut().unwrap().push(identity);
        }
        docs.insert(sheet_path, serde_json::to_vec(&sheet).unwrap());
    }
    instances["net_registry"]["records"].as_array_mut().unwrap().sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    root["numeric_id_high_water"] = json!(20_000 + 1_000);
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&root).unwrap());
    docs.insert(instances_path, serde_json::to_vec(&instances).unwrap());
    let decoded = decode_documents(&docs).unwrap();
    // `decode_documents` validates `net_registry` via `GraphBuilder`, which populates
    // `overview_interfaces`. Use a legal no-op preview clone to reset `named_graph`, then warm
    // `named_graph` alone so `overview_interfaces` starts genuinely cold.
    let first_label = decoded.net_labels()[0].clone();
    let project = Arc::new(decoded.preview_net_label(first_label.id, first_label.at, first_label.rotation).unwrap());
    let _ = project.electrical_connectivity();
    project
}

/// Opening the pair chooser on a warm 1,000-named-net snapshot warms `overview_interfaces`
/// incrementally within `BROWSER_BATCH` frames, resolves authored `AnchorKind::Label` display
/// names accurately without nested linear `graph.interfaces` scans, and reuses the cached
/// interface index on subsequent opens of the same snapshot.
#[test]
fn large_warm_labeled_pair_chooser_indexes_interfaces_without_linear_scan() {
    use crate::board_drc::jobs::Work;
    let project = large_warm_labeled_chooser_project();
    assert_eq!(project.pair_chooser_identity_count(), 1000);
    assert!(project.pair_chooser_identity_needs_interface_index(0));

    let (mut h, _) = fixture().unwrap();
    let app = h.state_mut();
    app.session.open_snapshot(project);
    app.views.active.bind_opened_project(&app.session);
    h.run();
    let snapshot = h.state().session.snapshot().unwrap();
    assert!(snapshot.pair_chooser_identity_needs_interface_index(0));

    let source = h.state().views.active.input(&h.state().session).unwrap();
    h.state_mut().begin_pairs_from(source).unwrap();
    let Dialog::Pairs(edit) = &mut h.state_mut().dialog else { panic!("expected editor modal") };
    assert_eq!(edit.choices.progress().unwrap().completed, 0);
    assert!(edit.index.is_none());

    let batch = <choices::Job as Work>::BROWSER_BATCH;
    let mut progress = 0;
    let mut capture_frames = 0;
    while edit.index.is_none() && capture_frames < 96 {
        edit.poll_choices(true);
        if let Some(work) = edit.choices.progress() {
            assert!(work.completed - progress <= batch);
            progress = work.completed;
        }
        capture_frames += 1;
    }
    assert_eq!(progress, 2_000 / batch * batch);
    assert_eq!(capture_frames, 2_000 / batch + 1);
    let index = edit.index.clone().unwrap();
    assert_eq!(index.active_unpaired, 1000);
    for (id, name) in [(Uuid::from_u128(2), "SIG_0001"), (Uuid::from_u128(501), "SIG_0500"), (Uuid::from_u128(1000), "SIG_0999")] {
        assert_eq!(index.label(id), Some(choice_label(name, id).as_str()));
    }

    edit.search = "SIG_0999".into();
    let mut filter_frames = 0;
    while filter_frames < 64 {
        edit.poll_choices(true);
        filter_frames += 1;
        if !edit.choices.busy() {
            break;
        }
    }
    let positive = &edit.pages.as_ref().unwrap().positive;
    assert_eq!(positive.len(), 1);
    assert_eq!(positive[0].0, Uuid::from_u128(1000));
    assert_eq!(positive[0].1.as_ref(), choice_label("SIG_0999", Uuid::from_u128(1000)));

    // Re-opening the chooser on the same warm snapshot reuses the cached interface index.
    assert!(!snapshot.pair_chooser_identity_needs_interface_index(0));
    h.state_mut().begin_pairs_from(source).unwrap();
    let Dialog::Pairs(reopened) = &mut h.state_mut().dialog else { panic!("expected editor modal") };
    let mut second_progress = 0;
    let mut second_capture_frames = 0;
    while reopened.index.is_none() && second_capture_frames < 64 {
        reopened.poll_choices(true);
        if let Some(work) = reopened.choices.progress() {
            assert!(work.completed - second_progress <= batch);
            second_progress = work.completed;
        }
        second_capture_frames += 1;
    }
    assert_eq!(second_progress, 1_000 / batch * batch);
    assert_eq!(second_capture_frames, 1_000 / batch + 1);
    assert_eq!(reopened.index.as_ref().unwrap().label(Uuid::from_u128(1000)), Some(choice_label("SIG_0999", Uuid::from_u128(1000)).as_str()));
}

/// An existing pair adds controls at the top; a short host can still scroll to edit the
/// lower picker or discard the draft while the fixed footer stays visible.
#[test]
fn existing_pair_can_edit_lower_controls_in_short_host() {
    let (mut h, choices) = fixture().unwrap();
    let pair = nets::new_pair_id().unwrap();
    mcp(h.state_mut(), nets::CREATE_PAIR, json!({"pair":pair,"name":"Data","positive":choices[0].0,"negative":choices[1].0})).unwrap();
    open(&mut h);
    select(&mut h, "Existing pair", &choice_label("Data", pair));
    h.set_size(egui::vec2(640., 300.));
    h.run();
    let visible = crate::tests::fully_visible;
    assert!(visible(&h, "Save pair"));
    let discard = "Discard pair changes";
    assert!(!visible(&h, discard));
    h.get_by_role_and_label(egui::Role::ComboBox, "Negative net").scroll_to_me();
    h.run();
    select(&mut h, "Negative net", &choices[2].1);
    assert!(!h.get_by_role_and_label(egui::Role::Button, "Save pair").accesskit_node().is_disabled());
    h.get_by_label(discard).scroll_to_me();
    h.run();
    assert!(visible(&h, discard));
    click(&mut h, discard);
    assert!(h.get_by_role_and_label(egui::Role::Button, "Save pair").accesskit_node().is_disabled());
    assert!(visible(&h, "Save pair"));
    assert_eq!(h.state().session.project().unwrap().differential_pairs()[0].negative, choices[1].0);
}

/// A mismatched pin takes precedence over the revision check, including on an
/// inspection-suppressed dry run. Neither refusal changes the session or its bytes.
#[test]
fn pair_preview_checks_mcp_api_version_before_revision() {
    let (h, choices) = fixture().unwrap();
    let mut live = PcbApp::default();
    live.session.open_snapshot(h.state().session.snapshot().unwrap());
    let before = bytes(&live).unwrap();
    let revision = live.session.revision();
    let ctx = egui::Context::default();
    let wrong_version = COMMAND_API_VERSION + 1;
    let mut request = json!({"method":"engine.execute","params":{
        "command":nets::CREATE_PAIR,"inspect":false,"version":wrong_version,"params":{
            "dry_run":true,"expected_revision":revision+1,"pair":nets::new_pair_id().unwrap(),
            "name":"Data","positive":choices[0].0,"negative":choices[1].0
        }
    }});
    let mismatch = live.begin_test_live_request(&ctx, request.clone()).0.try_recv().unwrap();
    assert_eq!(mismatch["code"], "version_mismatch");
    assert_eq!(mismatch["details"], json!({"command":nets::CREATE_PAIR,"stated_version":wrong_version,"current_version":COMMAND_API_VERSION}));
    request["params"]["version"] = json!(COMMAND_API_VERSION);
    let stale = live.begin_test_live_request(&ctx, request).0.try_recv().unwrap();
    assert_eq!(stale["code"], "stale_revision");
    assert_eq!(stale["details"], json!({"current_revision":revision}));
    assert_eq!(live.session.revision(), revision);
    assert_eq!(bytes(&live).unwrap(), before);
}

/// A cold first-pair request must yield and cannot publish if the peer disconnects or the
/// project changes before the deferred result reaches its owner.
#[test]
fn pair_editor_live_cold_work_rejects_revoked_or_stale_requests() {
    use std::sync::mpsc::TryRecvError;
    let (h, choices) = fixture().unwrap();
    let ctx = egui::Context::default();
    for (disconnect, expected) in [(true, "cancelled"), (false, "stale_revision")] {
        let mut live = PcbApp::default();
        let original = h.state().session.snapshot().unwrap();
        live.session.open_snapshot(original.clone());
        let revision = live.session.revision();
        let request = json!({"method":"engine.execute","params":{"command":nets::CREATE_PAIR,"inspect":false,"params":{
            "pair":nets::new_pair_id().unwrap(),"name":"First pair","positive":choices[0].0,"negative":choices[1].0,"expected_revision":revision
        }}});
        let (reply, drop_peer) = live.begin_test_live_request(&ctx, request);
        assert_eq!(reply.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(live.session.revision(), revision);
        live.poll_remote_pair(&ctx);
        assert_eq!(reply.try_recv(), Err(TryRecvError::Empty));
        if disconnect {
            drop_peer();
        } else {
            live.session.apply("project.rename", &json!({"name":"Changed while measuring"})).unwrap();
        }
        for _ in 0..100 {
            live.poll_remote_pair(&ctx);
        }
        let refusal = reply.try_recv().unwrap();
        assert_eq!(refusal["code"], expected, "{refusal}");
        assert_eq!(live.session.revision(), revision + u64::from(!disconnect));
        assert!(live.session.project().unwrap().differential_pairs().is_empty());
        if !disconnect {
            mcp(&mut live, "edit.undo", json!({})).unwrap();
        }
        assert_eq!(bytes(&live).unwrap(), encode_documents(original).unwrap());
    }
}

/// Live MCP respects modal ownership. If the session revision changes independently, the open
/// draft retains its fields and cannot submit into the newer revision.
#[test]
fn pair_form_respects_modal_ownership_and_expires_on_revision_change() {
    let (mut h, choices) = fixture().unwrap();
    open(&mut h);
    name(&mut h, "Pending");
    select(&mut h, "Positive net", &choices[0].1);
    select(&mut h, "Negative net", &choices[1].1);
    let before = h.state().session.revision();
    let request = json!({"method":"engine.execute","params":{"command":"project.rename","params":{"name":"Newer project name"}}});
    let ctx = egui::Context::default();
    let refused = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &request).unwrap_err();
    assert_eq!(refused.code(), "unavailable");
    assert!(refused.message().contains("Differential pairs dialog is open"), "{refused}");
    assert!(refused.message().contains("`dialog:differential_pairs:cancel`"), "{refused}");
    assert_eq!(refused.details()["dialog"]["kind"], "differential_pairs", "{refused:?}");
    assert_eq!(h.state().session.revision(), before);
    h.state_mut().session.apply("project.rename", &json!({"name":"Newer project name"})).unwrap();
    h.run();
    let button = h.get_by_role_and_label(egui::Role::Button, "Save pair");
    assert!(button.accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), before + 1);
    assert!(h.state().session.project().unwrap().differential_pairs().is_empty());
}

/// The Rules dialog renders the NeedsReview conflict banner with an undoable Mark reviewed
/// action (enabled only while both endpoints are live), keeps retained endpoints selectable
/// on the selected pair, and filters retired and already-paired nets out of New pair choosers.
#[test]
fn pair_editor_needs_review_mark_reviewed_and_chooser_filtering() {
    let (mut h, choices) = fixture().unwrap();
    let pair = nets::new_pair_id().unwrap();
    let (positive, negative, spare) = (choices[0].0, choices[1].0, choices[2].0);
    mcp(h.state_mut(), nets::CREATE_PAIR, json!({"pair":pair,"name":"Data","positive":positive,"negative":negative})).unwrap();

    // Registry rows follow each net's first anchor, not creation order, so find the wire and pin
    // of each chosen member through its own net instead of by list position.
    let (sheet, positive_pin, negative_wire) = {
        let project = h.state().session.project().unwrap();
        let electrical = project.electrical_connectivity();
        let registry = project.inspect_net_registry().unwrap();
        let net_id = |endpoint: pcbcraft_engine::schematic::WireEndpoint| -> Option<Uuid> {
            let name = electrical.net_name(electrical.net_index_for_endpoint(endpoint)?);
            let rows = registry["nets"].as_array()?;
            let mut matches = rows.iter().filter(|row| row["name"] == name.as_str());
            let row = matches.next()?;
            assert!(matches.next().is_none(), "fixture net names are distinct: {name}");
            row["id"].as_str()?.parse().ok()
        };
        let wire_of = |net: Uuid| {
            let mut owned = project.wires().iter().filter(|wire| wire.endpoints().into_iter().all(|end| net_id(end) == Some(net)));
            let wire = owned.next().expect("each fixture net owns a wire");
            assert!(owned.next().is_none(), "each fixture net owns exactly one wire");
            wire
        };
        let positive_pin = wire_of(positive).endpoints()[0].inspect();
        assert!(positive_pin["symbol"].is_string(), "fixture wires end on pins: {positive_pin}");
        (project.sheet_target().id(), positive_pin, wire_of(negative).id())
    };
    // Add a third pin to `positive`: both members stay Active, while endpoint membership changes -> NeedsReview.
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":152_400_000,"y_nm":0,"expected_revision":rev}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let extra = h.state().session.project().unwrap().symbols().last().unwrap().id();
    let rev = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::CONNECT_PINS, &json!({"sheet":sheet,"from":positive_pin,"to":{"symbol":extra,"terminal":"1"},"expected_revision":rev}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let live_reason = match &h.state().session.project().unwrap().differential_pairs()[0].state {
        nets::PairState::NeedsReview { reason } => reason.clone(),
        other => panic!("expected NeedsReview after endpoint change, got {other:?}"),
    };
    h.run();

    // Open Rules -> Differential pairs and select "Data": conflict banner visible, Mark reviewed enabled.
    let pair_label = choice_label("Data", pair);
    open(&mut h);
    select(&mut h, "Existing pair", &pair_label);
    h.get_by_label(&format!("Needs review: {live_reason}"));
    assert!(!h.get_by_role_and_label(egui::Role::Button, "Mark reviewed").accesskit_node().is_disabled());

    // Clicking Mark reviewed clears NeedsReview -> Active through the shared undoable edit path.
    let before_review = h.state().session.revision();
    click(&mut h, "Mark reviewed");
    wait_for_pair(&mut h, before_review + 1).unwrap();
    assert_eq!(h.state().session.project().unwrap().differential_pairs()[0].state, nets::PairState::Active {});
    h.state_mut().run("edit.undo", &json!({}));
    assert!(matches!(h.state().session.project().unwrap().differential_pairs()[0].state, nets::PairState::NeedsReview { .. }));
    h.state_mut().run("edit.redo", &json!({}));
    assert_eq!(h.state().session.project().unwrap().differential_pairs()[0].state, nets::PairState::Active {});

    // Retire `negative`: NeedsReview returns, Mark reviewed is disabled, retained endpoint stays selectable.
    let rev = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::DELETE_WIRE, &json!({"wire":negative_wire,"expected_revision":rev}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    let retired_reason = match &h.state().session.project().unwrap().differential_pairs()[0].state {
        nets::PairState::NeedsReview { reason } => reason.clone(),
        other => panic!("expected NeedsReview after retiring negative member, got {other:?}"),
    };
    h.run();

    open(&mut h);
    select(&mut h, "Existing pair", &pair_label);
    h.get_by_label(&format!("Needs review: {retired_reason}"));
    assert!(h.get_by_role_and_label(egui::Role::Button, "Mark reviewed").accesskit_node().is_disabled());
    let retained_label = choice_label("Retained net", negative);
    h.get_by_role_and_label(egui::Role::ComboBox, "Negative net").click();
    h.run();
    h.get_by_role_and_label(egui::Role::Button, &retained_label).click();
    h.run();

    // Switching to New pair filters out both the already-paired positive net and the retired negative net.
    click(&mut h, "New pair");
    wait_for_choices(&mut h);
    h.get_by_role_and_label(egui::Role::ComboBox, "Positive net").click();
    h.run();
    assert!(h.query_by_label(&choices[2].1).is_some(), "expected active unpaired net {spare}");
    assert!(h.query_by_label(&choices[0].1).is_none(), "already-paired positive net must be filtered out");
    assert!(h.query_by_label(&retained_label).is_none(), "retired negative net must be filtered out");
    click(&mut h, &choices[2].1);
    click(&mut h, "Discard pair changes");

    // End on the NeedsReview state so the harness leaves the conflict banner and disabled button visible.
    select(&mut h, "Existing pair", &pair_label);
    h.get_by_label(&format!("Needs review: {retired_reason}"));
    assert!(h.get_by_role_and_label(egui::Role::Button, "Mark reviewed").accesskit_node().is_disabled());
}

/// New pair counts active unpaired nets rather than all retained members, explains cleanly when
/// fewer than two active unpaired nets are available, and keeps existing pairs editable and removable.
#[test]
fn pair_editor_new_pair_explains_fewer_than_two_active_unpaired_nets_while_existing_pair_stays_editable() {
    const NOTICE: &str = "At least two active unpaired nets are needed to create a new pair.";
    let (mut h, choices) = fixture().unwrap();
    let pair = nets::new_pair_id().unwrap();
    let rev = h.state().session.revision();
    h.state_mut().run(nets::CREATE_PAIR, &json!({"pair":pair,"name":"Data","positive":choices[0].0,"negative":choices[1].0,"expected_revision":rev}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();

    // Three active nets exist, but two are already paired, leaving only one active unpaired net.
    open(&mut h);
    h.get_by_label(NOTICE);
    assert!(h.get_by_role_and_label(egui::Role::Button, "Save pair").accesskit_node().is_disabled());

    // Selecting the existing pair hides the new-pair notice and still allows editing and saving.
    let pair_label = choice_label("Data", pair);
    select(&mut h, "Existing pair", &pair_label);
    assert!(h.query_by_label(NOTICE).is_none());
    let before_rename = h.state().session.revision();
    name(&mut h, "DataRenamed");
    click(&mut h, "Save pair");
    wait_for_pair(&mut h, before_rename + 1).unwrap();
    assert_eq!(h.state().session.project().unwrap().differential_pairs()[0].name, "DataRenamed");

    // Reopening and selecting the renamed pair still allows removing it.
    let renamed_label = choice_label("DataRenamed", pair);
    open(&mut h);
    h.get_by_label(NOTICE);
    select(&mut h, "Existing pair", &renamed_label);
    assert!(h.query_by_label(NOTICE).is_none());
    let before_remove = h.state().session.revision();
    click(&mut h, "Remove pair");
    wait_for_pair(&mut h, before_remove + 1).unwrap();
    assert!(h.state().session.project().unwrap().differential_pairs().is_empty());

    // Once all three active nets are unpaired again, New pair shows no shortage notice.
    open(&mut h);
    assert!(h.query_by_label(NOTICE).is_none());
}

/// A deferred pair-edit error completes after the current frame has rendered the busy banner
/// and disabled form controls, so the dialog must request an immediate repaint instead of
/// leaving an idle editor stuck in the busy state.
#[test]
fn deferred_pair_error_requests_repaint_after_rendering_busy_state() {
    let (mut h, choices) = fixture().unwrap();
    open(&mut h);
    name(&mut h, " leading");
    select(&mut h, "Positive net", &choices[0].1);
    select(&mut h, "Negative net", &choices[1].1);
    let revision = h.state().session.revision();
    h.get_by_role_and_label(egui::Role::Button, "Save pair").click();

    let mut saw_error_after_busy = false;
    for _ in 0..32 {
        h.step();
        let finished_with_error = matches!(&h.state().dialog, Dialog::Pairs(edit) if !edit.preparation.busy() && edit.error.is_some());
        if finished_with_error {
            assert!(h.query_by_label("Checking native document capacity…").is_some());
            assert!(h.get_by_role_and_label(egui::Role::Button, "Discard pair changes").accesskit_node().is_disabled());
            assert_eq!(h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay, Duration::ZERO);
            saw_error_after_busy = true;
            break;
        }
    }
    assert!(saw_error_after_busy, "deferred pair edit did not store an error: {:?}", h.state().dialog);

    h.step();
    assert!(h.query_by_label("Checking native document capacity…").is_none());
    h.get_by_label("Pair names must be trimmed, nonempty, control-free and at most 200 characters.");
    assert!(!h.get_by_role_and_label(egui::Role::Button, "Discard pair changes").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().session.project().unwrap().differential_pairs().is_empty());
}

/// The Rules review uses the same read-only deferred query as pinned live MCP and adds no history.
#[test]
fn pair_suggestion_review_matches_live_mcp_without_authoring() {
    let (mut h, _) = fixture().unwrap();
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    for (i, name) in [(0, "CLK_P"), (0, "AA"), (1, "CLK_N"), (2, "MISS_P")] {
        let app = h.state_mut();
        app.run(
            pcbcraft_engine::net_labels::ADD,
            &json!({"sheet":sheet,"name":name,"style":"local","x_nm":i*2_540_000,"y_nm":40_640_000,"expected_revision":app.session.revision()}),
        );
        assert!(app.message.is_none(), "{:?}", app.message);
        let id = app.session.project().unwrap().net_labels().last().unwrap().object_id();
        app.run(nets::PROMOTE, &json!({"sheet":sheet,"anchor":{"net_label":id},"expected_revision":app.session.revision()}));
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    let mut live = PcbApp::default();
    live.session.open_snapshot(h.state().session.snapshot().unwrap());
    let result = mcp(&mut live, nets::PROPOSE_PAIRS, json!({})).unwrap();
    assert_eq!(result["pair_proposal"]["pairs"][0]["name"], "CLK");
    assert_eq!(result["pair_proposal"]["skipped"][0]["reason"], "missing_partner");
    let before = bytes(h.state()).unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Review pair suggestions…");
    click(&mut h, "Build review list");
    wait_for_review(&mut h);
    h.get_by_label("Suggested pairs: 1 · Skipped nets: 1");
    h.get_by_label("CLK: CLK_P (+), CLK_N (−)");
    let positive_id: Uuid = serde_json::from_value(result["pair_proposal"]["pairs"][0]["positive"].clone()).unwrap();
    let positive_choice = choice_label("AA", positive_id);
    h.get_by_label(&format!("Positive chooser: {positive_choice}"));
    h.get_by_label("Skipped MISS_P: No matching partner");
    click(&mut h, "Back to pairs");
    select(&mut h, "Positive net", &positive_choice);
    assert_eq!(bytes(h.state()).unwrap(), before);
    assert_eq!(h.state().session.revision(), revision);
}

/// The custom, paged review keeps Back clickable above long rows at the minimum viewport.
#[test]
fn custom_pair_review_can_go_back_at_minimum_viewport() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for i in 0..10 {
        let revision = session.revision();
        session
            .apply(
                pcbcraft_engine::net_labels::ADD,
                &json!({"name":format!("{i:02}{}.POS", "W".repeat(85)),"style":"local","x_nm":i*2_540_000,"y_nm":0,"expected_revision":revision}),
            )
            .unwrap();
    }
    let mut h = Harness::builder().with_context_setup(pcbcraft_chrome::install).with_size(egui::vec2(640., 400.)).build_ui_state(
        |ui, (session, review, back): &mut (Session, review::Review, bool)| {
            let revision = session.revision();
            let frame = review.show(ui.ctx(), session, revision, true, review::ChooserIndex::Loading, "differential_pairs:0:review");
            *back |= frame.close;
        },
        (session, review::Review::default(), false),
    );
    h.run();
    h.get_by_label("Use custom suffixes").click();
    h.run();
    for (label, suffix) in [("Positive suffix", ".POS"), ("Negative suffix", ".NEG")] {
        h.get_by_role_and_label(egui::Role::TextInput, label).click();
        h.run();
        h.get_by_role_and_label(egui::Role::TextInput, label).type_text(suffix);
        h.run();
    }
    h.get_by_label("Build review list").click();
    for _ in 0..128 {
        h.step();
        if !h.state().1.busy() {
            break;
        }
    }
    h.run();
    h.get_by_label("Page 1 of 2");
    h.get_by_label("Next page").click();
    h.run();
    h.get_by_label("Page 2 of 2");
    h.get_by_label("Back to pairs").click();
    h.run();
    assert!(h.state().2);
}

/// Building a pair review on a 1,000-net project yields bounded worker slices without blocking
/// the UI frame, stays cancellable via Back, and produces no history changes.
#[test]
fn large_pair_review_steps_incrementally_and_cancels_cleanly() {
    let project = large_chooser_project();
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let revision = session.revision();
    let mut h = Harness::builder().with_context_setup(pcbcraft_chrome::install).with_size(egui::vec2(800., 600.)).build_ui_state(
        |ui, (session, review, back): &mut (Session, review::Review, bool)| {
            let revision = session.revision();
            let frame = review.show(ui.ctx(), session, revision, true, review::ChooserIndex::Loading, "differential_pairs:0:review");
            *back |= frame.close;
        },
        (session, review::Review::default(), false),
    );
    h.run();
    h.get_by_label("Build review list").click();
    h.step();
    assert!(h.state().1.busy(), "1,000-net review should stay incremental across frames");
    let first_progress = h.state().1.progress().unwrap().completed;
    h.step();
    assert!(h.state().1.busy());
    assert!(h.state().1.progress().unwrap().completed > first_progress);
    h.get_by_label("Building pair review list…");
    // Going back while the review job is running cancels it cleanly without panicking or mutating.
    h.get_by_label("Back to pairs").click();
    h.run();
    assert!(h.state().2);
    assert!(!h.state().1.busy());
    assert_eq!(h.state().0.revision(), revision);
    assert!(Arc::ptr_eq(&h.state().0.snapshot().unwrap(), &project));
}

/// Build a board with promoted `CLK_P` and `CLK_N` labels and return their expected chooser labels.
fn labeled_pair_review_fixture() -> (Harness<'static, PcbApp>, String, String) {
    let (mut h, _) = fixture().unwrap();
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    for (i, name) in [(0, "CLK_P"), (1, "CLK_N")] {
        let app = h.state_mut();
        app.run(
            pcbcraft_engine::net_labels::ADD,
            &json!({"sheet":sheet,"name":name,"style":"local","x_nm":i*2_540_000,"y_nm":40_640_000,"expected_revision":app.session.revision()}),
        );
        assert!(app.message.is_none(), "{:?}", app.message);
        let id = app.session.project().unwrap().net_labels().last().unwrap().object_id();
        app.run(nets::PROMOTE, &json!({"sheet":sheet,"anchor":{"net_label":id},"expected_revision":app.session.revision()}));
        assert!(app.message.is_none(), "{:?}", app.message);
    }
    let mut live = PcbApp::default();
    live.session.open_snapshot(h.state().session.snapshot().unwrap());
    let result = mcp(&mut live, nets::PROPOSE_PAIRS, json!({})).unwrap();
    let positive: Uuid = serde_json::from_value(result["pair_proposal"]["pairs"][0]["positive"].clone()).unwrap();
    let negative: Uuid = serde_json::from_value(result["pair_proposal"]["pairs"][0]["negative"].clone()).unwrap();
    (h, choice_label("CLK_P", positive), choice_label("CLK_N", negative))
}

/// Deliver a terminal chooser completion into the open pair editor, dropping any prior index.
fn inject_chooser_failure(h: &mut Harness<'_, PcbApp>, schedule_failure: Option<jobs::ScheduleFailure>, message: &str) {
    let Dialog::Pairs(edit) = &mut h.state_mut().dialog else { panic!("expected open pair dialog") };
    edit.choices.cancel();
    while edit.choices.poll().is_some() {}
    edit.index = None;
    edit.pages = None;
    edit.query_key = None;
    edit.retry_choices = false;
    edit.choice_error = None;
    edit.finish_choice(jobs::Completion {
        id: edit.choice_generation,
        source: (),
        report: Err(message.into()),
        schedule_failure,
        queue_wait_ns: 0,
        run_ns: 0,
    });
}

/// Wait until the open review finishes its proposal job and the pair editor recovers its chooser index.
fn wait_for_review_and_index(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..128 {
        if matches!(
            &h.state().dialog,
            Dialog::Pairs(edit) if edit.index.is_some()
                && !edit.choices.busy()
                && !edit.retry_choices
                && edit.review.as_ref().is_some_and(|review| !review.busy())
        ) {
            h.run();
            return;
        }
        h.step();
    }
    panic!("pair review or chooser index did not recover: {:?}", h.state().dialog);
}

/// When the initial chooser capture fails for worker capacity, the pair editor retries capture
/// automatically so the suggestion review resolves real endpoint chooser labels instead of
/// staying stuck on pending placeholders.
#[test]
fn pair_review_recovers_after_retryable_chooser_capacity_failure() {
    let (mut h, positive_choice, negative_choice) = labeled_pair_review_fixture();
    let before = bytes(h.state()).unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Review pair suggestions…");
    // Simulate a capacity refusal on the initial chooser capture before building the review.
    inject_chooser_failure(
        &mut h,
        Some(jobs::ScheduleFailure::Capacity),
        "Snapshot worker capacity reached; retry after a running job completes",
    );
    assert!(matches!(&h.state().dialog, Dialog::Pairs(edit) if edit.index.is_none() && edit.retry_choices && edit.choice_error.is_none()));
    click(&mut h, "Build review list");
    wait_for_review_and_index(&mut h);
    assert!(h.query_by_label("Positive chooser: Preparing chooser label…").is_none());
    assert!(h.query_by_label("Negative chooser: Preparing chooser label…").is_none());
    h.get_by_label(&format!("Positive chooser: {positive_choice}"));
    h.get_by_label(&format!("Negative chooser: {negative_choice}"));

    // Even with a completed review already on screen, a retryable capacity failure recovers
    // automatically on subsequent frames without rebuilding or reopening the editor.
    inject_chooser_failure(
        &mut h,
        Some(jobs::ScheduleFailure::Capacity),
        "Snapshot worker capacity reached; retry after a running job completes",
    );
    assert!(matches!(&h.state().dialog, Dialog::Pairs(edit) if edit.index.is_none() && edit.retry_choices && edit.choice_error.is_none()));
    wait_for_review_and_index(&mut h);
    assert!(h.query_by_label("Positive chooser: Preparing chooser label…").is_none());
    assert!(h.query_by_label("Negative chooser: Preparing chooser label…").is_none());
    h.get_by_label(&format!("Positive chooser: {positive_choice}"));
    h.get_by_label(&format!("Negative chooser: {negative_choice}"));

    click(&mut h, "Back to pairs");
    wait_for_choices(&mut h);
    assert_eq!(bytes(h.state()).unwrap(), before);
    assert_eq!(h.state().session.revision(), revision);
}

/// A non-retryable chooser capture failure surfaces an explicit error with a retry action in
/// both the review and the pair form instead of leaving pending labels indefinitely, and
/// recovers cleanly on Retry or rebuilding the review.
#[test]
fn pair_review_displays_non_retryable_chooser_failure_and_recovers_on_retry_or_rebuild() {
    const FAILURE: &str = "Snapshot worker stopped before completing";
    let (mut h, positive_choice, negative_choice) = labeled_pair_review_fixture();
    open(&mut h);
    click(&mut h, "Review pair suggestions…");
    click(&mut h, "Build review list");
    wait_for_review(&mut h);

    inject_chooser_failure(&mut h, None, FAILURE);
    h.run();
    assert!(h.query_by_label("Positive chooser: Preparing chooser label…").is_none());
    assert!(h.query_by_label("Negative chooser: Preparing chooser label…").is_none());
    h.get_by_label(&format!("Chooser labels unavailable: {FAILURE}"));
    h.get_by_label("Positive chooser: Unavailable");
    h.get_by_label("Negative chooser: Unavailable");
    click(&mut h, "Retry chooser labels");
    wait_for_review_and_index(&mut h);
    assert!(h.query_by_label(&format!("Chooser labels unavailable: {FAILURE}")).is_none());
    assert!(h.query_by_label("Positive chooser: Unavailable").is_none());
    h.get_by_label(&format!("Positive chooser: {positive_choice}"));
    h.get_by_label(&format!("Negative chooser: {negative_choice}"));

    // Rebuilding the review after a failed chooser capture also recovers the index.
    inject_chooser_failure(&mut h, None, FAILURE);
    h.run();
    h.get_by_label(&format!("Chooser labels unavailable: {FAILURE}"));
    click(&mut h, "Build review list");
    wait_for_review_and_index(&mut h);
    assert!(h.query_by_label(&format!("Chooser labels unavailable: {FAILURE}")).is_none());
    h.get_by_label(&format!("Positive chooser: {positive_choice}"));
    h.get_by_label(&format!("Negative chooser: {negative_choice}"));

    // Returning to the pair form also shows a non-retryable chooser failure with a retry action.
    click(&mut h, "Back to pairs");
    wait_for_choices(&mut h);
    inject_chooser_failure(&mut h, None, FAILURE);
    h.run();
    assert!(h.query_by_label("Preparing pair choices…").is_none());
    h.get_by_label(&format!("Choices unavailable: {FAILURE}"));
    click(&mut h, "Retry choices");
    wait_for_choices(&mut h);
    assert!(h.query_by_label(&format!("Choices unavailable: {FAILURE}")).is_none());
}
