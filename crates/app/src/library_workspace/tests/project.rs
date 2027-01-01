use super::*;

/// Place an original native part through the same validated transaction used by the catalog.
#[allow(clippy::unwrap_used)]
fn place(app: &mut PcbApp) {
    let resolved = app.session.libraries().resolve_part(&Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 }).unwrap();
    let digest = sources::part_digest(resolved);
    app.session.apply(pcbcraft_engine::part_instances::PLACE_PART, &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()})).unwrap();
}

/// Live inspection returns the same visible kinds, query matches and ordering as Project rows.
#[test]
fn inspected_project_rows_follow_type_query_and_category_visibility() {
    let mut h = fixture(1800.);
    place(h.state_mut());
    let before = h.state().session.snapshot().unwrap();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    for (kind, query, count) in [(0, "", 4), (2, "", 1), (0, "  R1  ", 4), (1, "RESISTOR", 1), (2, "Generic", 0), (4, "", 0)] {
        h.state_mut()
            .run_window_command(
                &ctx,
                "app.library_browse",
                &json!({"view":view.0,"scope":"project","library":"parts-demo","type":kind,"query":query}),
            )
            .unwrap();
        h.run();
        let app = h.state();
        let state = app.views.active.library.as_ref().unwrap();
        let inspected = app.inspect_library_workspace(state);
        let rows = inspected["items"].as_array().unwrap();
        assert_eq!(rows.len(), count, "type={kind}, query={query}, rows={rows:?}");
        assert_eq!(rows.iter().filter(|row| row["item"]["key"]["kind"] == "category").count(), usize::from(kind == 0));
        if kind == 2 && count == 1 {
            assert_eq!(rows[0]["item"]["key"]["id"], "resistor-0603");
            h.get_by_label("Project Footprint parts-demo/resistor-0603 r1");
        }
    }
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Shared tree rows and project previews work in both themes and compact/wide layouts offline.
#[test]
fn project_tree_browses_pins_without_mutating_or_requiring_a_source() {
    for (width, theme) in [(1800., crate::ThemeChoice::Dark), (620., crate::ThemeChoice::Light)] {
        let mut h = fixture(width);
        h.state_mut().preferences.theme = theme;
        place(h.state_mut());
        h.state_mut().session.execute(sources::REMOVE, &json!({"source":"example-parts"})).unwrap();
        h.state_mut().views.active.library.as_mut().unwrap().opened.insert("project/parts-demo".into());
        h.run();
        let before = h.state().session.inspect();
        let snapshot = h.state().session.snapshot().unwrap();
        click(&mut h, "Project libraries");
        if width < 1050. {
            click(&mut h, "Browser");
        }
        if width < 1050. {
            click(&mut h, "Project Generic parts in Native Parts Demo");
        } else {
            click(&mut h, "Project library Native Parts Demo");
            assert_eq!(h.state().views.active.library.as_ref().unwrap().kind, kind_index(Kind::Part));
        }
        h.get_by_label("Project copy");
        click(&mut h, "Project Generic part parts-demo/resistor r1");
        if width < 1050. {
            click(&mut h, "Preview");
        }
        h.get_by_label("Depends on");
        assert!(h.query_all_by_label("Project Orderable parts in Native Parts Demo").next().is_none());
        assert!(h.query_all_by_label("Source unavailable").next().is_some());
        assert_eq!(h.state().session.inspect(), before);
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        assert!(h.state().views.active.library.as_ref().unwrap().source_id().is_none());
    }
}

/// The preview only queries on request and drops results after an edit, without editing itself.
#[test]
fn where_used_preview_is_read_only_and_does_not_show_stale_rows() {
    let mut h = fixture(1800.);
    place(h.state_mut());
    let before = h.state().session.inspect();
    let snapshot = h.state().session.snapshot().unwrap();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"scope":"project","type":1,"item":"resistor"})).unwrap();
    h.run();
    assert!(h.query_all_by_label("Instances: 1").next().is_none());
    h.get_by_label("Search in");
    h.get_by_label("All revisions");
    click(&mut h, "Where used");
    h.get_by_label("Instances: 1");
    h.get_by_label("R1 · Schematic only");
    let selected = h.state().views.active.library.as_ref().unwrap().selected.clone();
    click(&mut h, "Expand");
    h.get_by_label("Clear filter");
    h.get_by_label("R1 · Schematic only");
    click(&mut h, "Collapse");
    h.get_by_label("R1 · Schematic only");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().selected, selected);
    assert_eq!(h.state().session.inspect(), before);
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    place(h.state_mut());
    h.run();
    assert!(h.query_all_by_label("Instances: 1").next().is_none());
    click(&mut h, "Where used");
    h.get_by_label("Instances: 2");
}

/// Live rows and the saved report below them keep their place relative to the viewport,
/// even if the expanded pane could fit the entire live list without scrolling.
#[test]
fn where_used_keeps_scrolled_rows_across_expand_and_collapse() {
    use pcbcraft_storage::where_used::{Input, Outcome, Report};
    let mut h = fixture(1800.);
    for _ in 0..24 {
        place(h.state_mut());
    }
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"scope":"project","type":1,"item":"resistor"})).unwrap();
    h.run();
    click(&mut h, "Where used");
    // Keep the filter bar as a fixed landmark immediately above both viewport sizes.
    h.state_mut().views.active.library.as_mut().unwrap().uses_filter = "r".into();
    h.run();
    h.get_by_label("Search in").scroll_to_me();
    h.run();
    let offset = |h: &Harness<'_, PcbApp>, label: &str| h.get_by_label(label).rect().top() - h.get_by_label("Clear filter").rect().bottom();
    let live = (1..=24).map(|i| format!("R{i} · Schematic only")).find(|label| h.query_by_label(label).is_some() && offset(&h, label) >= 0.).unwrap();
    assert_ne!(live, "R1 · Schematic only");
    let before = offset(&h, &live);
    for action in ["Expand", "Collapse"] {
        click(&mut h, action);
        assert!((offset(&h, &live) - before).abs() < 2., "{action}: {live}");
    }

    let inputs = (0..24)
        .map(|i| Input {
            path: format!("/saved/{i}.pc"),
            outcome: Outcome::Searched {
                project: i.to_string(),
                name: format!("Controller {i}"),
                instance_count: 0,
                boards: vec![],
                instances: vec![],
            },
        })
        .collect();
    let item = Key { kind: Kind::Part, library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    h.state_mut().views.active.library.as_mut().unwrap().saved_where_used =
        saved_uses::SavedUses::from_report(Report { item, all_revisions: false, incomplete: false, cancelled: false, instance_count: 0, inputs });
    h.run();
    let saved = "Controller 23 · 0 instances";
    h.get_by_label(saved).scroll_to_me();
    h.run();
    let before = offset(&h, saved);
    assert!((0.0..400.).contains(&before));
    for action in ["Expand", "Collapse"] {
        click(&mut h, action);
        assert!((offset(&h, saved) - before).abs() < 2., "{action}: {saved}");
    }
}

/// Starting expanded, dragging shorter than compact height, scrolling to the last page,
/// then collapsing and expanding again keeps the top visible row at the same offset.
#[test]
fn where_used_keeps_last_page_after_dragging_expanded_below_compact() {
    use pcbcraft_storage::where_used::{Input, Outcome, Report};
    let mut h = fixture(1800.);
    for _ in 0..24 {
        place(h.state_mut());
    }
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"scope":"project","type":1,"item":"resistor"})).unwrap();
    h.run();
    click(&mut h, "Where used");
    let inputs = (0..24)
        .map(|i| Input {
            path: format!("/saved/{i}.pc"),
            outcome: Outcome::Searched {
                project: i.to_string(),
                name: format!("Controller {i}"),
                instance_count: 0,
                boards: vec![],
                instances: vec![],
            },
        })
        .collect();
    let item = Key { kind: Kind::Part, library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.uses_filter = "r".into();
    state.saved_where_used =
        saved_uses::SavedUses::from_report(Report { item, all_revisions: false, incomplete: false, cancelled: false, instance_count: 0, inputs });
    h.run();
    click(&mut h, "Expand");
    let top = h.get_by_label("Clear filter").rect().bottom();
    let divider = h.get_by_label("Resize Where Used height").rect();
    let target = egui::pos2(divider.center().x, top + 100.);
    h.drag_at(divider.center());
    h.run();
    h.hover_at(target);
    h.run();
    h.drop_at(target);
    h.run();
    let dragged_height = h.state().views.active.library.as_ref().unwrap().uses_height.unwrap();
    assert!(dragged_height < 160., "dragged_height={dragged_height}");
    let last = "Controller 23 · 0 instances";
    h.get_by_label(last).scroll_to_me();
    h.run();
    let offset = |h: &Harness<'_, PcbApp>, label: &str| h.get_by_label(label).rect().top() - h.get_by_label("Clear filter").rect().bottom();
    let top_row =
        (0..24).map(|i| format!("Controller {i} · 0 instances")).find(|label| h.query_by_label(label).is_some() && offset(&h, label) >= 0.).unwrap();
    assert_ne!(top_row, "Controller 0 · 0 instances");
    let before_top = offset(&h, &top_row);
    let before_last = offset(&h, last);
    assert!((0.0..160.).contains(&before_last), "before_last={before_last}");
    for action in ["Collapse", "Expand"] {
        click(&mut h, action);
        h.run();
        assert!((offset(&h, &top_row) - before_top).abs() < 2., "{action}: {top_row} before={before_top} after={}", offset(&h, &top_row));
        assert!((offset(&h, last) - before_last).abs() < 2., "{action}: {last} before={before_last} after={}", offset(&h, last));
    }
    assert_eq!(h.state().views.active.library.as_ref().unwrap().uses_height, Some(dragged_height));
}

/// A source selection does not require inventing a live project to reach saved searches.
#[test]
fn saved_where_used_is_available_without_an_open_project() {
    let mut app = PcbApp::default();
    let source = pcbcraft_storage::library::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts"))).unwrap();
    app.session.install_library_source("example-parts", Arc::new(source)).unwrap();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"library"})).unwrap();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"scope":"sources","source":"example-parts","type":1,"item":"resistor"}))
        .unwrap();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 950.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    click(&mut h, "Expand");
    h.get_by_label("No open project · Search in saved files");
    click(&mut h, "Search in");
    h.get_by_label("Search saved projects");
    h.get_by_label("Recent (up to 12)");
    assert!(h.state().session.project().is_none());
}

/// A browse command that keeps the selected item keeps this pane's running saved search and its
/// progress. A copied pane never owns that search, and selecting another item cancels it.
#[test]
fn same_pane_navigation_keeps_a_running_saved_search() {
    let mut app = PcbApp::default();
    let source = pcbcraft_storage::library::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts"))).unwrap();
    app.session.install_library_source("example-parts", Arc::new(source)).unwrap();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"library"})).unwrap();
    let view = app.views.active.id().0;
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"example-parts","type":1,"item":"resistor"})).unwrap();
    let (search, progress) = saved_uses::SavedUses::pending(2, 5);
    app.views.active.library.as_mut().unwrap().saved_where_used = search;

    for request in [
        json!({"view":view,"preview_width":500}),
        json!({"view":view,"query":"res"}),
        json!({"view":view,"source":"example-parts","type":1,"item":"resistor"}),
    ] {
        app.run_window_command(&ctx, "app.library_browse", &request).unwrap();
        assert_eq!(progress(), Some((2, 5)), "{request}");
    }
    assert!(app.run_window_command(&ctx, "app.library_browse", &json!({"view":view,"preview_width":1})).is_err());
    assert_eq!(progress(), Some((2, 5)), "a refused request changes nothing");

    let fork = app.views.active.library.clone().unwrap();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"example-parts","type":1,"item":"connector-4"})).unwrap();
    assert_eq!(progress(), None, "neither the copied pane nor the new selection keeps the search");
    assert_eq!(fork.selected.as_ref().unwrap().id, "resistor");
}

/// In a narrow Preview-only workspace with expanded Where Used, two items sharing display name,
/// library, ID and revision remain distinguishable by kind in the persistent identity header.
#[test]
fn expanded_where_used_distinguishes_same_address_items_by_kind_in_narrow_preview() {
    let mut symbol: Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/symbols/resistor.json")).unwrap();
    symbol["id"] = json!("shared-item");
    symbol["name"] = json!("Shared Item");
    symbol["revision"] = json!(1);
    let mut footprint: Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")).unwrap();
    footprint["id"] = json!("shared-item");
    footprint["name"] = json!("Shared Item");
    footprint["revision"] = json!(1);
    let documents = std::collections::BTreeMap::from([
        ("library.json".into(), include_str!("../../../../../examples/native-parts/library.json").into()),
        ("categories/resistor.json".into(), include_str!("../../../../../examples/native-parts/categories/resistor.json").into()),
        ("symbols/shared-item.json".into(), symbol.to_string()),
        ("footprints/shared-item.json".into(), footprint.to_string()),
    ]);
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.session.install_library_source("shared-kind", Arc::new(sources::NativeSource::load(&documents).unwrap())).unwrap();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"library"})).unwrap();
    let view = app.views.active.id().0;
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view,"scope":"sources","source":"shared-kind","type":1,"item":"shared-item"}))
        .unwrap();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(620., 600.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    click(&mut h, "Preview");
    click(&mut h, "Expand");
    let symbol_identity = "Symbol · Shared Item · parts-demo/shared-item · r1";
    let footprint_identity = "Footprint · Shared Item · parts-demo/shared-item · r1";
    h.get_by_label(symbol_identity);
    assert!(h.query_by_label(footprint_identity).is_none());

    let ctx = h.ctx.clone();
    h.state_mut()
        .run_window_command(&ctx, "app.library_browse", &json!({"view":view,"scope":"sources","source":"shared-kind","type":2,"item":"shared-item"}))
        .unwrap();
    h.run();
    click(&mut h, "Expand");
    assert!(h.state().views.active.library.as_ref().unwrap().uses_expanded);
    h.get_by_label(footprint_identity);
    assert!(h.query_by_label(symbol_identity).is_none());
}

/// A category is an ordinary All-items row in both source and pinned Project browsing.
#[test]
fn where_used_category_is_reachable_from_source_and_offline_project() {
    let mut h = fixture(1800.);
    place(h.state_mut());
    let snapshot = h.state().session.snapshot().unwrap();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    // Set up the exact source and search without relying on the tree's disclosure hit target.
    // Do not preselect an item: the test must reach the category through its visible row.
    h.state_mut()
        .run_window_command(
            &ctx,
            "app.library_browse",
            &json!({"view":view.0,"scope":"sources","source":"example-parts","type":0,"query":"resistor"}),
        )
        .unwrap();
    h.run();
    assert_eq!(h.state().views.active.library.as_ref().unwrap().source_id(), Some("example-parts"));
    click(&mut h, "Category parts-demo/resistor r1");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().selected.as_ref().unwrap().kind, Kind::Category);
    click(&mut h, "Where used");
    h.get_by_label("R1 · Schematic only");
    h.state_mut().session.execute(sources::REMOVE, &json!({"source":"example-parts"})).unwrap();
    h.run();
    click(&mut h, "Project libraries");
    click(&mut h, "Project Category parts-demo/resistor r1");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().selected.as_ref().unwrap().kind, Kind::Category);
    click(&mut h, "Where used");
    h.get_by_label("R1 · Schematic only");
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// Project selection has no source authority; explicit copies use pinned geometry when offline.
#[test]
fn project_navigation_and_copy_are_owner_bound_and_source_actions_are_safe() {
    let mut h = fixture(1800.);
    place(h.state_mut());
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"scope":"project","library":"parts-demo","type":1,"item":"resistor"}))
        .unwrap();
    let state = app.views.active.library.as_ref().unwrap().inspect();
    for request in [
        json!({"view":view.0,"scope":"project","source":"example-parts"}),
        json!({"view":view.0,"scope":"project","library":"missing"}),
        json!({"view":view.0,"scope":"project","item":"missing","query":"changed"}),
    ] {
        assert!(app.run_window_command(&ctx, "app.library_browse", &request).is_err());
        assert_eq!(app.views.active.library.as_ref().unwrap().inspect(), state);
    }
    let before = app.session.snapshot().unwrap();
    for action in ["remove", "delete", "relocate", "refresh"] {
        assert!(app.run_window_command(&ctx, "app.library_source", &json!({"view":view.0,"action":action})).is_err());
    }
    assert!(app.session.libraries().source_items("example-parts").len() > 1);
    assert!(app.edit_catalog_selection(&ctx, false).is_err());
    app.session.execute(sources::REMOVE, &json!({"source":"example-parts"})).unwrap();
    app.edit_catalog_selection(&ctx, true).unwrap();
    let doc = app.library_editors.active.unwrap();
    assert_eq!(
        app.library_editors.inspect()["documents"].as_array().unwrap().iter().find(|entry| entry["document"] == doc).unwrap()["state"]["item"]["library"],
        "user"
    );
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    app.place_library_workspace(&ctx, Placement::Here).unwrap();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"scope":"project","type":1,"item":"resistor"})).unwrap();
    app.session.apply("project.new", &json!({})).unwrap();
    assert!(app.edit_catalog_selection(&ctx, true).is_err());
    h.run();
    assert!(h.state().views.active.library.as_ref().unwrap().selected.is_none());
    assert!(h.state().project_library_inventory().unwrap().entries().next().is_none());
}

/// Idle panes share the projection; edits and Undo select their own immutable snapshot cache.
#[test]
fn project_inventory_cache_tracks_snapshot_identity() {
    let mut h = fixture(1800.);
    let first = h.state().project_library_inventory().unwrap();
    assert!(Arc::ptr_eq(&first, &h.state().project_library_inventory().unwrap()));
    place(h.state_mut());
    let placed = h.state().project_library_inventory().unwrap();
    assert!(!Arc::ptr_eq(&first, &placed));
    assert!(placed.entries().next().is_some());
    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    assert!(h.state().project_library_inventory().unwrap().entries().next().is_none());
}

/// A project copy uses its own pins without installing a session-wide source.
#[test]
#[allow(clippy::unwrap_used)]
fn right_click_copies_the_clicked_project_part_with_embedded_dependencies() {
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        let mut h = fixture(1800.);
        let project = crate::example_projects::find("sensor-node").unwrap().decode().unwrap();
        let app = h.state_mut();
        app.preferences.theme = theme;
        app.session.open_snapshot(project.clone());
        let state = app.views.active.library.as_mut().unwrap();
        state.project = Some(project.id());
        state.source = None;
        state.kind = kind_index(Kind::Part);
        state.query = "bme280".into();
        h.run();
        h.get_by_label("Project Generic part pcbcraft-demos/bme280 r1").click_secondary();
        h.run();
        h.query_all_by_label("Edit copy").last().unwrap().click();
        h.run();
        let app = h.state();
        let id = app.views.active.library.as_ref().unwrap().part_document.unwrap();
        let doc = &app.library_editors.parts[&id];
        let catalog = app.draft_catalog(doc.project).unwrap();
        let (model, footprint, _) = doc.preview_binding().unwrap();
        assert_eq!(model.id, "bme280");
        assert!(catalog.footprint(&footprint.library, &footprint.id, footprint.revision).is_some());
        let key = Key { library: model.library, kind: Kind::Model, id: model.id, revision: model.revision };
        let record = catalog.item(&key).unwrap().model().unwrap();
        assert!(project.embedded_model_bytes(&record).is_some());
        assert!(catalog.search("bme280", Some(Kind::Model)).iter().any(|(_, item)| item.key == key));
        assert!(app.session.libraries().item(&key).is_err());
    }
}

#[test]
#[allow(clippy::unwrap_used)]
fn builtin_footprint_context_menu_opens_model_on_copy() {
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        let mut h = fixture(1800.);
        let ctx = h.ctx.clone();
        let view = h.state().views.active.id().0;
        h.state_mut().preferences.theme = theme;
        h.state_mut()
            .run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"bundled-basic-components","type":2,"query":"0603"}))
            .unwrap();
        h.run();
        h.get_by_label("Footprint basic-components/resistor-0603 r4").click_secondary();
        h.run();
        click(&mut h, "3D model on copy…");
        h.run();
        assert!(matches!(h.state().dialog, Dialog::FootprintModel(_)), "{:?}", h.state().message);
    }
}

#[test]
fn imported_part_previews_its_project_assets() {
    for embed in [false, true] {
        check_imported_preview(embed);
    }
}

#[allow(clippy::unwrap_used)]
fn check_imported_preview(embed: bool) {
    let sheet = r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
           (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
        (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")
           (property "Value" "1k") (property "Manufacturer" "Example") (property "MPN" "R-1000")))"#;
    let board = r#"(kicad_pcb (version 20260206)
        (footprint "Test:R_0402_1005Metric_Pad0.72x0.64mm_HandSolder" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
           (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
           (model "body.step")))"#;
    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("Preview.kicad_sch");
    let pcb = path.with_extension("kicad_pcb");
    std::fs::write(&path, sheet).unwrap();
    std::fs::write(&pcb, board).unwrap();
    std::fs::write(source.path().join("body.step"), include_bytes!("../../../../geometry/tests/fixtures/step/box.step")).unwrap();
    let options = pcbcraft_storage::kicad::ModelOptions { embed, directories: Vec::new() };
    let project = pcbcraft_storage::kicad::import_with_models(&path, Some(&pcb), None, Some(&options)).unwrap().project;
    let mut h = fixture(1800.);
    h.state_mut().session.open_snapshot(project.clone());
    h.run();
    click(&mut h, "Project library KiCad import");
    let inv = h.state().project_library_inventory().unwrap();
    assert!(inv.entries().all(|e| inv.project_collection(&e.item.key.library) == "KiCad import"));
    assert_eq!(h.state().views.active.library.as_ref().unwrap().kind, kind_index(Kind::Part));
    let generic = &inv.entries().find(|e| e.item.key.kind == Kind::Part).unwrap().item.key;
    click(&mut h, &format!("Project Generic part {}/{} r1", generic.library, generic.id));
    let status = if embed { "Embedded" } else { "Linked" };
    h.get_by_label(status);
    assert_step_geometry(&mut h);
    h.state_mut().views.active.library.as_mut().unwrap().opened.insert("project/KiCad import".into());
    h.run();
    click(&mut h, "Project Orderable parts in KiCad import");
    let entry = inv.entries().find(|e| e.item.manufacturer_part().is_some()).unwrap();
    let record = entry.item.manufacturer_part().unwrap();
    record.validate_part(inv.resolve_part(&record.part).unwrap()).unwrap();
    assert_eq!(record.manufacturer, "Example");
    assert_eq!(record.mpn, "R-1000");
    let key = &entry.item.key;
    click(&mut h, &format!("Project Orderable part {}/{} r1", key.library, key.id));
    h.get_by_label(status);
    assert_step_geometry(&mut h);
    h.get_by_label("Pin map");
    let button = egui::accesskit::Role::Button;
    h.get_by_role_and_label(button, "body.step").scroll_to_me();
    h.run();
    h.get_by_role_and_label(button, "body.step").click();
    h.run();
    assert_eq!(h.state().views.active.library.as_ref().unwrap().selected_key().unwrap().kind, Kind::Model);
    assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));

    // A project edit uses the same form as a published orderable but never needs a folder.
    let app = h.state_mut();
    app.views.active.library.as_mut().unwrap().selected = Some(key.clone());
    app.edit_catalog_selection(&egui::Context::default(), false).unwrap();
    let id = app.views.active.library.as_ref().unwrap().part_document.unwrap();
    let doc = &app.library_editors.parts[&id];
    let mut changed = (*record).clone();
    changed.mpn = "R-2000".into();
    app.replace_part_document(id, doc.session.revision(), pcbcraft_engine::part_authoring::Record::Orderable(changed)).unwrap();
    app.session.apply("project.rename", &serde_json::json!({"name":"Renamed during edit"})).unwrap();
    h.run();
    h.get_by_role_and_label(button, "Save to project").click();
    h.run();
    let app = h.state();
    let latest = Key { revision: 2, ..key.clone() };
    let reopened =
        pcbcraft_engine::persistence::decode_packed(&pcbcraft_engine::persistence::encode_packed(app.session.snapshot().unwrap()).unwrap())
            .unwrap()
            .project;
    let inventory = sources::inventory::Inventory::for_browser(&reopened).unwrap();
    assert_eq!(inventory.item(&latest).unwrap().manufacturer_part().unwrap().mpn, "R-2000");
    assert_eq!(inventory.item(key).unwrap().manufacturer_part().unwrap().mpn, "R-1000");
    assert!(app.session.libraries().item(&latest).is_err());
    assert_eq!(app.project_source_status(&inventory, inventory.item(key).unwrap()), "Update available");
    if embed {
        let model = inventory.entries().find_map(|entry| entry.item.model()).unwrap();
        let mut part = (*inventory.item(generic).unwrap().part().unwrap()).clone();
        part.format = pcbcraft_engine::library::parts::BOUND_PART_FORMAT.into();
        part.packages.values_mut().next().unwrap().model =
            Some(pcbcraft_engine::library::parts::ModelBinding::Library { definition: model.reference(), alignment: None });
        let mut session = pcbcraft_engine::Session::default();
        session.open_snapshot(reopened.clone());
        let saved =
            session.save_import_item(reopened.id(), session.revision(), Some(generic), Kind::Part, serde_json::to_value(part).unwrap()).unwrap();
        let mut docs = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        docs.retain(|path, _| !path.ends_with(".step"));
        let offline = pcbcraft_engine::persistence::decode_documents(&docs).unwrap();
        let items = sources::inventory::Inventory::for_browser(&offline).unwrap();
        assert_eq!(items.item(&latest).unwrap().manufacturer_part().unwrap().mpn, "R-2000");
        assert!(items.item(&saved).unwrap().part().unwrap().packages.values().any(|package| package.model.is_some()));
        assert!(items.entries().any(|entry| entry.item.model().is_some()));
    }
    let app = h.state_mut();
    app.run_window_command(&egui::Context::default(), "app.library_new", &serde_json::json!({"kind":"footprint"})).unwrap();
    h.run();
    h.get_by_role_and_label(button, "Save to project");
}

/// Wait for the preview worker so a binding without renderable geometry cannot pass.
#[allow(clippy::unwrap_used)]
fn assert_step_geometry(h: &mut Harness<'_, PcbApp>) {
    use std::time::{Duration, Instant};
    for prefix in ["Fit ", ""] {
        let symbol = h.get_by_label(&format!("{prefix}Symbol preview")).rect();
        let footprint = h.get_by_label(&format!("{prefix}Footprint preview")).rect();
        assert_eq!(symbol.y_range(), footprint.y_range());
    }
    assert!(h.get_by_label("Orderable parts").rect().bottom() <= h.get_by_label("body.step").rect().top());
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let preview = h.state().views.active.library.as_ref().unwrap().model_preview.inspect();
        if preview["status"] != "loading" || Instant::now() >= deadline {
            assert_eq!(preview["status"], "ready", "{preview}");
            assert_eq!(preview["selected"]["kind"], "model");
            assert!(preview["triangles"].as_u64().unwrap() >= 12);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
}
