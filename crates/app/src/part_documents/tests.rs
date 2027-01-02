use super::*;
use egui_kittest::kittest::NodeT;
use pcbcraft_engine::library::parts::Package;
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// Use original bundled definitions and a real unused native publication folder.
pub(crate) fn fixture() -> (PcbApp, tempfile::TempDir, u64) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workshop");
    let manifest = pcbcraft_engine::authoring::publishing::new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    pcbcraft_storage::library::publishing::create(&root, &manifest).unwrap();
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    app.session.install_library_source("workshop", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "workshop".into(),
        path: root.to_str().unwrap().into(),
        name: "Workshop".into(),
        writable: true,
    });
    let symbol = app.session.libraries().latest_symbol("basic-components", "connector").unwrap();
    let id = app
        .new_part_document(
            &egui::Context::default(),
            Some(Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision() }),
        )
        .unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(p) = &mut record else { panic!() };
    p.name = "Original connector".into();
    p.packages.insert(
        "header".into(),
        Package {
            model: None,
            name: "Header".into(),
            footprint: Reference { library: "basic-components".into(), id: "header-1x02-254".into(), revision: 3 },
            mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
            unconnected_pads: Vec::new(),
        },
    );
    app.replace_part_document(id, 1, record).unwrap();
    (app, temp, id)
}
/// Bounded test waits fail if a native publication slot does not release.
fn finish(app: &mut PcbApp, ctx: &egui::Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.library_editors.publisher.busy() && Instant::now() < deadline {
        app.poll_library_publication(ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!app.library_editors.publisher.busy());
}
/// The actual shared host path publishes native generic/orderable records without project edits.
#[test]
fn native_part_and_orderable_publication_reopen_and_stale_edits() {
    let (mut app, _temp, id) = fixture();
    let ctx = egui::Context::default();
    let before = app.session.inspect();
    let revision = app.library_editors.parts[&id].session.revision();
    app.publish_library_item(&ctx, id, revision, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let doc = &app.library_editors.parts[&id];
    assert!(!doc.dirty(), "{:?}", app.library_editors.notice());
    let reference = doc.session.record().reference();
    app.session.libraries().resolve_part(&reference).unwrap();
    assert_eq!(app.session.inspect(), before);
    let id = app.new_orderable_document(&ctx, reference).unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Orderable(m) = &mut record else { panic!() };
    m.manufacturer = "Synthetic test maker".into();
    m.mpn = "TEST-2PIN".into();
    app.replace_part_document(id, 1, record.clone()).unwrap();
    assert!(app.replace_part_document(id, 1, record).is_err());
    app.publish_library_item(&ctx, id, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!app.library_editors.parts[&id].dirty());
    assert_eq!(app.session.inspect(), before);
    let source = pcbcraft_storage::library::load(std::path::Path::new(&app.library_sources.registered[0].path)).unwrap();
    assert_eq!(source.items().len(), 2);
    assert!(source.problems().is_empty());
}
/// The shipped forms read one fixture without writing either native source or project state.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn published_and_placed_properties_display_dated_fixture_read_only() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::{part_instances::PLACE_PART, supply_fixtures::Snapshot};

    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    app.publish_library_item(&ctx, id, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let generic = app.library_editors.parts[&id].session.record().reference();
    let orderable = app.new_orderable_document(&ctx, generic.clone()).unwrap();
    let mut record = app.library_editors.parts[&orderable].session.record().clone();
    let Record::Orderable(m) = &mut record else { panic!() };
    m.manufacturer = "Synthetic maker".into();
    m.mpn = "FIXTURE-001".into();
    app.replace_part_document(orderable, 1, record).unwrap();
    app.publish_library_item(&ctx, orderable, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let saved_doc = &app.library_editors.parts[&orderable].session;
    assert!(!saved_doc.dirty());
    let exact = saved_doc.record().reference();
    let doc_revision = saved_doc.revision();
    let files = ["parts", "manufacturer-parts"].map(|dir| {
        let path = std::fs::read_dir(temp.path().join("workshop").join(dir)).unwrap().next().unwrap().unwrap().path();
        let bytes = std::fs::read(&path).unwrap();
        (path, bytes)
    });
    let catalog = app.session.libraries();
    let part_digest = pcbcraft_engine::library::sources::part_digest(catalog.resolve_part(&generic).unwrap());
    let manufacturer_digest = pcbcraft_engine::library::sources::manufacturer_digest(&catalog.manufacturer_part(&exact).unwrap());
    app.run(
        PLACE_PART,
        &json!({"library":generic.library,"definition":generic.id,"definition_revision":generic.revision,"definition_digest":part_digest,
        "manufacturer":exact,"manufacturer_digest":manufacturer_digest,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
    );
    assert!(app.message.is_none(), "{:?}", app.message);
    let archive = temp.path().join("fixture.pc");
    app.files.save_to(&app.session, crate::SaveFormat::Archive, archive.clone(), &ctx).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.files.busy() && Instant::now() < deadline {
        app.project_file_tick(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!app.files.busy() && !app.files.dirty(&app.session), "{:?}", app.message);
    let archive_bytes = std::fs::read(&archive).unwrap();
    let project = app.session.snapshot().unwrap();
    let symbol = project.symbols()[0].id();
    let revision = app.session.revision();

    app.session.set_supply_fixtures(Some(BTreeMap::new())).unwrap();
    let observation = Snapshot::new("2026-11-12", "Illustrative stockroom", Some("USD 0.25"), Some(0), Some("Active")).unwrap();
    let partial = Snapshot::new("2026-11-12", "Illustrative stockroom", None, Some(0), None).unwrap();
    let expected = ["USD 0.25", "0", "Active"].map(|row| format!("{row} · 2026-11-12 · Illustrative stockroom (synthetic fixture)"));
    // The form renders outside `app.frame`, so install the interface fonts the frame would.
    let mut h = Harness::builder()
        .with_size(egui::vec2(1200., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, orderable), app);
    h.run();
    assert!(h.query_all_by_label("No supply data").next().is_none());
    crate::tests::click(&mut h, "Supply snapshot");
    h.get_by_label("No supply data");
    h.state_mut().session.set_supply_fixtures(Some(BTreeMap::from([(exact.clone(), partial)]))).unwrap();
    h.run();
    h.get_by_label(&expected[1]);
    assert_eq!(h.query_all_by_label("Unknown").count(), 2);
    h.state_mut().session.set_supply_fixtures(Some(BTreeMap::from([(exact.clone(), observation.clone())]))).unwrap();
    h.run();
    for label in &expected {
        h.get_by_label(label);
    }
    assert_eq!(h.state().library_editors.parts[&orderable].session.revision(), doc_revision);
    assert!(!h.state().library_editors.parts[&orderable].dirty());
    h.state_mut().library_editors.parts.get_mut(&orderable).unwrap().pending.insert("spec:temp".into(), "pending".into());
    h.run();
    assert!(h.query_by_label("Supply snapshot").is_none());
    h.state_mut().library_editors.parts.get_mut(&orderable).unwrap().pending.clear();
    h.run();
    h.get_by_label("Supply snapshot");

    let app = std::mem::take(h.state_mut());
    let mut h = Harness::builder().with_size(egui::vec2(1200., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    let ctx = h.ctx.clone();
    h.state_mut().enter_workspace(&ctx, "schematic", pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.run();
    assert!(h.state().views.active.library.is_none());
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(symbol));
    h.state_mut().edit_selected(crate::SymbolAction::EditFields);
    assert!(matches!(h.state().dialog, crate::Dialog::EditFields(_)));
    h.run();
    crate::tests::click(&mut h, "Library");
    crate::tests::click(&mut h, "Supply snapshot");
    for label in &expected {
        h.get_by_label(label);
    }
    let result = &h.state().session.inspect()["project"]["components"][0]["supply_snapshot"];
    assert_eq!(result, &json!({"date":"2026-11-12","source":"Illustrative stockroom","price":"USD 0.25","stock":0,"lifecycle":"Active"}));
    assert_eq!(h.state().session.revision(), revision);
    assert!(!h.state().files.dirty(&h.state().session));
    assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
    assert_eq!(std::fs::read(&archive).unwrap(), archive_bytes);
    for (path, bytes) in &files {
        assert_eq!(std::fs::read(path).unwrap(), *bytes);
    }
    let selection = h.state().views.active.schematic.selection.clone();
    let verify = |app: &PcbApp| {
        assert_eq!(app.views.active.schematic.selection, selection);
        assert_eq!(app.session.revision(), revision);
        assert!(Arc::ptr_eq(&project, &app.session.snapshot().unwrap()));
        assert!(!app.files.dirty(&app.session));
        assert!(!app.library_editors.parts[&orderable].dirty());
        assert_eq!(std::fs::read(&archive).unwrap(), archive_bytes);
        for (path, bytes) in &files {
            assert_eq!(std::fs::read(path).unwrap(), *bytes);
        }
    };
    h.state_mut().session.set_supply_fixtures(Some(BTreeMap::from([(exact.clone(), review_supply())]))).unwrap();
    verify(h.state());
    h.run();
    h.get_by_label("Manufacturer lifecycle: Discontinued");
    verify(h.state());
    h.state_mut().session.refresh_supply_fixture(&exact, None, 6).unwrap();
    h.run();
    h.get_by_label("Refresh failed · stale · 6 h old · synthetic fixture");
    verify(h.state());
    h.state_mut().session.refresh_supply_fixture(&exact, None, 2).unwrap();
    h.run();
    h.get_by_label("Refresh failed · no retained observation");
    verify(h.state());
    h.state_mut().session.refresh_supply_fixture(&exact, Some(review_supply()), 1).unwrap();
    h.run();
    h.get_by_label("Refresh successful · 0 h old · synthetic fixture");
    verify(h.state());
    h.state_mut().session.set_supply_fixtures(None).unwrap();
    h.run();
    assert!(h.query_by_label("Supply snapshot").is_none());
    assert!(h.state().session.inspect()["project"]["components"][0].get("supply_snapshot").is_none());

    // An edited orderable draft hides the published observation without rewriting files.
    let mut app = std::mem::take(h.state_mut());
    app.session.set_supply_fixtures(Some(BTreeMap::from([(exact, observation)]))).unwrap();
    let mut edited = app.library_editors.parts[&orderable].session.record().clone();
    let Record::Orderable(m) = &mut edited else { panic!() };
    m.mpn = "FIXTURE-002".into();
    app.replace_part_document(orderable, doc_revision, edited).unwrap();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1200., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, orderable), app);
    h.run();
    assert!(h.query_by_label("Supply snapshot").is_none());
    assert_eq!(std::fs::read(archive).unwrap(), archive_bytes);
    for (path, bytes) in files {
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn review_supply() -> pcbcraft_engine::supply_fixtures::Snapshot {
    use pcbcraft_engine::supply_fixtures::{Offer, PriceBreak, Snapshot};
    let offer = |name: &str, packaging: &str, stock, currency: &str, prices: &[(u32, &str)]| Offer {
        supplier: name.into(),
        packaging: Some(packaging.into()),
        source: format!("{name} feed"),
        sku: Some(format!("{name}-42")),
        minimum_order: Some(1),
        stock,
        availability: None,
        currency: Some(currency.into()),
        breaks: prices.iter().map(|&(quantity, price)| PriceBreak { quantity, unit_price: price.into() }).collect(),
    };
    Snapshot::from_offers(
        "2026-11-12T09:30:00Z",
        "Maker",
        Some("Discontinued"),
        vec![
            offer("North", "Cut tape", Some(42), "USD", &[(1, "0.50"), (10, "0.42")]),
            offer("West", "Reel", Some(0), "EUR", &[(10, "0.40"), (100, "0.32")]),
            offer("South", "Tube", None, "CAD", &[(25, "0.71")]),
            Offer { sku: None, minimum_order: None, packaging: None, currency: None, ..offer("East", "", None, "", &[]) },
        ],
        Some(8),
    )
    .unwrap()
}

/// Review the production Properties section at both widths, including simultaneous disclosures.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn supply_snapshot_review_normal_and_narrow() {
    use egui_kittest::{Harness, kittest::Queryable};
    for width in [360., 200.] {
        let mut app = PcbApp::default();
        let exact = Reference { library: "workshop".into(), id: "fixture".into(), revision: 1 };
        app.session.set_supply_fixtures(Some(BTreeMap::from([(exact.clone(), review_supply())]))).unwrap();
        app.session.refresh_supply_fixture(&exact, None, 6).unwrap();
        let mut h = Harness::builder()
            .with_size(egui::vec2(width, 2400.))
            .with_context_setup(pcbcraft_chrome::install)
            .build_ui_state(move |ui, app: &mut PcbApp| crate::properties::supply_snapshot::show(ui, &app.session, Some(&exact)), app);
        h.run();
        assert!(h.query_by_label("North · Cut tape").is_none());
        crate::tests::click(&mut h, "Supply snapshot");
        for label in [
            "Refresh failed · stale · 6 h old · synthetic fixture",
            "Manufacturer lifecycle: Discontinued",
            "North · Cut tape",
            "Stock: 42 · Availability unknown",
            "USD 0.42 each at 10+",
            "West · Reel",
            "Stock: 0 · Availability unknown",
            "EUR 0.40 each at 10+",
            "South · Tube",
            "CAD 0.71 each at 25+",
            "East · Packaging unknown",
            "Unit price unknown",
        ] {
            let rect = h.get_by_label(label).rect();
            assert!(rect.left() >= 0. && rect.right() <= width, "{width}: {label} {rect:?}");
        }
        assert!(h.query_by_label("SKU: North-42").is_none());
        for i in 1..=4 {
            crate::tests::click(&mut h, &format!("Offer {i} details"));
        }
        for label in [
            "SKU: North-42",
            "USD 0.50 each at 1+",
            "EUR 0.32 each at 100+",
            "SKU: Unknown",
            "Minimum order: Unknown",
            "South feed · 2026-11-12T09:30:00Z",
        ] {
            let rect = h.get_by_label(label).rect();
            assert!(rect.left() >= 0. && rect.right() <= width, "{width}: {label} {rect:?}");
        }
        for shape in &h.output().shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                assert!(!text.galley.elided && text.pos.x + text.galley.size().x <= width + 1., "{width}: {}", text.galley.job.text);
            }
        }
    }
}

/// Long accepted fixture text truncates inside a narrow form while keeping the full observation
/// accessible and readable in a single hover tooltip.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn long_supply_snapshot_rows_truncate_with_full_text_tooltip() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::supply_fixtures::Snapshot;

    let (mut app, _temp, id) = fixture();
    let ctx = egui::Context::default();
    app.publish_library_item(&ctx, id, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let generic = app.library_editors.parts[&id].session.record().reference();
    let orderable = app.new_orderable_document(&ctx, generic).unwrap();
    let mut record = app.library_editors.parts[&orderable].session.record().clone();
    let Record::Orderable(m) = &mut record else { panic!() };
    m.manufacturer = "Synthetic maker".into();
    m.mpn = "FIXTURE-LONG".into();
    app.replace_part_document(orderable, 1, record).unwrap();
    app.publish_library_item(&ctx, orderable, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let exact = app.library_editors.parts[&orderable].session.record().reference();

    let price = format!("USD 0.25 {}", "p".repeat(111));
    let source = format!("Catalog {}", "s".repeat(112));
    let lifecycle = format!("Active {}", "l".repeat(113));
    assert_eq!(price.len(), 120);
    assert_eq!(source.len(), 120);
    assert_eq!(lifecycle.len(), 120);
    let snapshot = Snapshot::new("2026-11-12", &source, Some(&price), Some(42), Some(&lifecycle)).unwrap();
    app.session.set_supply_fixtures(Some(BTreeMap::from([(exact, snapshot)]))).unwrap();

    let expected = [price.as_str(), "42", lifecycle.as_str()].map(|value| format!("{value} · 2026-11-12 · {source} (synthetic fixture)"));
    let form_width = 480.0;
    let mut h = Harness::builder()
        .with_size(egui::vec2(form_width, 700.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, orderable), app);
    h.run();
    h.ctx.global_style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    crate::tests::click(&mut h, "Supply snapshot");

    for label in &expected {
        let row = h.get_by_label(label.as_str()).rect();
        assert!(row.left() >= 0.0 && row.right() <= form_width, "truncated row {row:?} must stay within {form_width}px");
        assert!(
            h.output()
                .shapes
                .iter()
                .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == *label && text.galley.elided)),
            "expected elided row galley for {label:?}"
        );

        h.hover_at(row.center());
        h.run_steps(3);
        assert_eq!(h.query_all_by_label(label.as_str()).count(), 2, "hovering an elided supply row should show one full-text tooltip");
        assert!(
            h.output()
                .shapes
                .iter()
                .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == *label && !text.galley.elided)),
            "expected un-elided tooltip text for {label:?}"
        );
        h.hover_at(egui::pos2(0.0, 0.0));
        h.run_steps(2);
    }
}

/// Invalid mappings and unapplied input protect prior native bytes, history and close decisions.
#[test]
fn invalid_mapping_and_pending_input_never_replace_published_records() {
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    app.publish_library_item(&ctx, id, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let folder = temp.path().join("workshop/parts");
    let file = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
    let bytes = std::fs::read(&file).unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(p) = &mut record else { panic!() };
    p.packages.get_mut("header").unwrap().mapping.remove("2");
    let revision = app.library_editors.parts[&id].session.revision();
    app.replace_part_document(id, revision, record).unwrap();
    let revision = app.library_editors.parts[&id].session.revision();
    assert!(app.publish_library_item(&ctx, id, revision, "workshop", false).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
    assert!(app.library_editors.close_part(id, false).is_err());
    app.begin_project_close(&ctx);
    assert!(matches!(app.dialog, Dialog::LibraryClose(None)));
    app.library_editors.parts.get_mut(&id).unwrap().pending.insert("test:field".into(), "bad".into());
    assert!(app.begin_library_publish(id).is_err());
    app.library_editors.close_part(id, true).unwrap();
    assert!(!app.library_editors.parts.contains_key(&id));
}
/// The fixture part bound to a synthetic symbol whose terminal 1 is a power input,
/// published in its own removable native source.
fn supply_fixture() -> (PcbApp, tempfile::TempDir, u64) {
    use pcbcraft_engine::{
        authoring::{Item, Kind as ItemKind, Primitive, publishing},
        library::sources::{Documents, NativeSource},
        schematic::ElectricalType,
    };

    let (mut app, temp, id) = fixture();
    let manifest = publishing::new_library("test-drawings", "Synthetic drawings", "MIT OR Apache-2.0").unwrap();
    let mut item = Item::new(ItemKind::Symbol).unwrap();
    item.library = "test-drawings".into();
    item.id = "synthetic-supply".into();
    let Some(Primitive::Pin { electrical_type, .. }) = item.objects.get_mut(&1) else { panic!("fixture needs a pin") };
    *electrical_type = ElectricalType::PowerIn;
    let prepared = publishing::prepare(Arc::new(item), &manifest, 0, None, false).unwrap();
    let mut documents = Documents::from([("library.json".into(), manifest)]);
    documents.extend(prepared.documents().clone());
    app.session.install_library_source("test-drawings", Arc::new(NativeSource::load(&documents).unwrap())).unwrap();

    let symbol = prepared.item();
    let reference = Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision };
    let revision = app.library_editors.parts[&id].session.revision();
    app.choose_part_reference(id, revision, &ReferenceField::Symbol, Some(reference)).unwrap();
    (app, temp, id)
}
/// Losing a source with a pending bound leaves a visible way to discard just that text,
/// without undoing or rewriting the authored range or discarding unrelated typed edits.
#[test]
fn missing_supply_symbol_keeps_pending_text_visible_and_discardable() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::library::sources;

    let (mut app, _temp, id) = supply_fixture();
    let doc = &app.library_editors.parts[&id];
    let revision = doc.session.revision();
    let mut record = doc.session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    part.set_supply_range("1", "4.5 V", "36 V").unwrap();
    app.replace_part_document(id, revision, record.clone()).unwrap();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    let revision = doc.session.revision();
    doc.pending.insert("supply/1/min".into(), "unfinished".into());
    doc.pending.insert("test:field".into(), "other edit".into());
    // The form renders outside `app.frame`, so install the interface fonts the frame would.
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    assert!(h.query_by_label("Discard unavailable supply edits").is_none());
    h.state_mut().session.execute(sources::REMOVE, &json!({"source":"test-drawings"})).unwrap();
    h.run();
    h.get_by_label("Terminal 1 minimum: \"unfinished\"");
    h.get_by_label("Discard unavailable supply edits").click();
    h.run();
    assert!(h.query_by_label("Discard unavailable supply edits").is_none());
    let doc = h.state_mut().library_editors.parts.get_mut(&id).unwrap();
    assert_eq!(doc.pending, BTreeMap::from([("test:field".into(), "other edit".into())]));
    assert_eq!(doc.session.record(), &record);
    assert_eq!(doc.session.revision(), revision);
    doc.pending.clear();
    let ctx = h.ctx.clone();
    h.state_mut().begin_part_reference(&ctx, id, ReferenceField::Symbol).unwrap();
}

/// A supply range applied while the draft sits at the native size limit is refused as a
/// whole: the typed bounds stay pending and visible, and the draft and history are unchanged.
/// Once the draft fits, the same Apply clears the text and is a single undo step.
#[test]
fn rejected_supply_range_at_the_size_limit_keeps_the_entered_text() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::library::sources::MAX_FILE_BYTES;

    let (mut app, _temp, id) = supply_fixture();
    let doc = &app.library_editors.parts[&id];
    let revision = doc.session.revision();
    let unrated = doc.session.record().clone();
    let mut rated = unrated.clone();
    let Record::Part(part) = &mut rated else { panic!() };
    part.set_supply_range("1", "4.5 V", "36 V").unwrap();
    let growth = serde_json::to_vec(&rated).unwrap().len() - serde_json::to_vec(&unrated).unwrap().len();
    assert!(growth > 8, "a range must add more bytes than the slack below");
    // Pad a field the form keeps collapsed until the unrated draft is just under the limit.
    let mut padded = unrated.clone();
    let Record::Part(part) = &mut padded else { panic!() };
    part.license.push_str(&"x".repeat(MAX_FILE_BYTES - 8 - serde_json::to_vec(&unrated).unwrap().len()));
    let mut padded_rated = padded.clone();
    let Record::Part(part) = &mut padded_rated else { panic!() };
    part.set_supply_range("1", "4.5 V", "36 V").unwrap();
    assert!(serde_json::to_vec(&padded_rated).unwrap().len() > MAX_FILE_BYTES);
    app.replace_part_document(id, revision, padded.clone()).unwrap();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    let revision = doc.session.revision();
    let entered = BTreeMap::from([("supply/1/max".to_string(), "36 V".to_string()), ("supply/1/min".to_string(), "4.5 V".to_string())]);
    doc.pending = entered.clone();

    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Device supply ranges").click();
    h.run();
    h.get_by_label("Apply range").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert_eq!(doc.pending, entered);
    assert_eq!(doc.session.record(), &padded);
    assert_eq!(doc.session.revision(), revision);
    assert!(doc.error.as_deref().is_some_and(|error| error.contains("1 MiB")), "{:?}", doc.error);
    h.get_by_label("Apply range");

    // Shrink the draft without touching the pending text; the retained entry now applies.
    let doc = h.state_mut().library_editors.parts.get_mut(&id).unwrap();
    doc.session.replace(revision, unrated.clone()).unwrap();
    let revision = doc.session.revision();
    h.run();
    h.get_by_label("Apply range").click();
    h.run();
    let doc = h.state_mut().library_editors.parts.get_mut(&id).unwrap();
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
    assert_eq!(doc.error, None);
    assert_eq!(doc.session.record(), &rated);
    assert_eq!(doc.session.revision(), revision + 1);
    doc.session.history(revision + 1, false).unwrap();
    assert_eq!(doc.session.record(), &unrated);
}

/// Publishing and reopening a part at [`MAX_TERMINAL_RATINGS`] succeeds; applying one more
/// rating in the form leaves the draft and its undo history unchanged and keeps the typed bounds.
#[test]
fn terminal_rating_limit_publishes_reopens_and_keeps_typed_bounds_on_overflow() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::{
        authoring::{Action, Item, Kind as ItemKind, Primitive, Session as AuthoringSession, publishing},
        library::{
            parts::MAX_TERMINAL_RATINGS,
            sources::{Documents, NativeSource},
        },
        schematic::{ElectricalType, Point},
    };

    let (mut app, _temp, id) = fixture();
    let manifest = publishing::new_library("test-drawings", "Synthetic drawings", "MIT OR Apache-2.0").unwrap();
    let mut symbol = Item::new(ItemKind::Symbol).unwrap();
    symbol.library = "test-drawings".into();
    symbol.id = "max-supply".into();
    let mut symbol_editor = AuthoringSession::new(symbol, false).unwrap();
    symbol_editor.execute(0, Action::Delete { objects: vec![1, 3] }).unwrap();
    for index in 1..=MAX_TERMINAL_RATINGS {
        let grid = index as i64 - 1;
        symbol_editor
            .execute(
                symbol_editor.revision(),
                Action::Insert {
                    primitive: Primitive::Pin {
                        number: index.to_string(),
                        name: Some(format!("VIN{index}")),
                        electrical_type: ElectricalType::PowerIn,
                        alternates: Vec::new(),
                        internal_pull: None,
                        pull_resistance_range: None,
                        at: Point { x_nm: (grid % 16 - 8) * 1_270_000, y_nm: (grid / 16 - 4) * 1_270_000 },
                        appearance: None,
                    },
                },
            )
            .unwrap();
    }
    let mut footprint = Item::new(ItemKind::Footprint).unwrap();
    footprint.library = "test-drawings".into();
    footprint.id = "max-supply-package".into();
    let Primitive::Pad { pad: template } = footprint.objects[&1].clone() else { panic!("fixture needs a pad") };
    let mut footprint_editor = AuthoringSession::new(footprint, false).unwrap();
    for index in 3..=MAX_TERMINAL_RATINGS {
        let mut pad = template.clone();
        pad.number = index.to_string();
        pad.center = Point { x_nm: (index as i64 % 16) * 1_270_000, y_nm: (index as i64 / 16 + 1) * 1_270_000 };
        footprint_editor.execute(footprint_editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
    }
    let prepared_symbol = publishing::prepare(symbol_editor.snapshot(), &manifest, 0, None, false).unwrap();
    let prepared_footprint = publishing::prepare(footprint_editor.snapshot(), &manifest, 0, None, false).unwrap();
    let mut documents = Documents::from([("library.json".into(), manifest)]);
    documents.extend(prepared_symbol.documents().clone());
    documents.extend(prepared_footprint.documents().clone());
    app.session.install_library_source("test-drawings", Arc::new(NativeSource::load(&documents).unwrap())).unwrap();

    let symbol_item = prepared_symbol.item();
    let symbol_ref = Reference { library: symbol_item.library.clone(), id: symbol_item.id.clone(), revision: symbol_item.revision };
    let footprint_item = prepared_footprint.item();
    let footprint_ref = Reference { library: footprint_item.library.clone(), id: footprint_item.id.clone(), revision: footprint_item.revision };
    let revision = app.library_editors.parts[&id].session.revision();
    app.choose_part_reference(id, revision, &ReferenceField::Symbol, Some(symbol_ref)).unwrap();
    let revision = app.library_editors.parts[&id].session.revision();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    part.packages.clear();
    part.packages.insert(
        "max".into(),
        Package {
            model: None,
            name: "Max package".into(),
            footprint: footprint_ref,
            mapping: (1..=MAX_TERMINAL_RATINGS).map(|index| (index.to_string(), vec![index.to_string()])).collect(),
            unconnected_pads: Vec::new(),
        },
    );
    for index in 1..=MAX_TERMINAL_RATINGS {
        part.set_supply_range(&index.to_string(), "4.5 V", "36 V").unwrap();
    }
    app.replace_part_document(id, revision, record).unwrap();
    let ctx = egui::Context::default();
    let revision = app.library_editors.parts[&id].session.revision();
    app.publish_library_item(&ctx, id, revision, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!app.library_editors.parts[&id].dirty(), "{:?}", app.library_editors.notice());
    let source = pcbcraft_storage::library::load(std::path::Path::new(&app.library_sources.registered[0].path)).unwrap();
    assert!(source.problems().is_empty());
    let reference = app.library_editors.parts[&id].session.record().reference();
    let reopened = app.session.libraries().resolve_part(&reference).unwrap();
    assert_eq!(reopened.definition.terminal_ratings.len(), MAX_TERMINAL_RATINGS);

    // Keep 128 ratings authored while leaving terminal 1 unrated so the form offers Apply range for it.
    let published = app.library_editors.parts[&id].session.record().clone();
    let mut at_limit = published.clone();
    let Record::Part(part) = &mut at_limit else { panic!() };
    part.set_supply_range("1", "", "").unwrap();
    part.set_supply_range(&(MAX_TERMINAL_RATINGS + 1).to_string(), "4.5 V", "36 V").unwrap();
    assert_eq!(part.terminal_ratings.len(), MAX_TERMINAL_RATINGS);
    let revision = app.library_editors.parts[&id].session.revision();
    app.replace_part_document(id, revision, at_limit.clone()).unwrap();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    let revision = doc.session.revision();
    let entered = BTreeMap::from([("supply/1/max".to_string(), "36 V".to_string()), ("supply/1/min".to_string(), "4.5 V".to_string())]);
    doc.pending = entered.clone();

    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Device supply ranges").click();
    h.run();
    h.get_by_label("Apply range").click();
    h.run();
    h.get_by_label("Apply range");
    let doc = h.state_mut().library_editors.parts.get_mut(&id).unwrap();
    assert_eq!(doc.pending, entered);
    assert_eq!(doc.session.record(), &at_limit);
    assert_eq!(doc.session.revision(), revision);
    assert!(doc.error.as_deref().is_some_and(|error| error.contains(&MAX_TERMINAL_RATINGS.to_string())), "{:?}", doc.error);
    doc.session.history(revision, false).unwrap();
    assert_eq!(doc.session.record(), &published);
}

/// Real workspace input creates a document and renders it in wide dark and compact light layouts.
#[test]
fn new_generic_part_uses_existing_workspace_and_discard_dialog() {
    use egui_kittest::{Harness, kittest::Queryable};
    for (width, light) in [(1800., false), (620., true)] {
        let mut app = PcbApp::default();
        if light {
            app.preferences.theme = crate::preferences::ThemeChoice::Light;
        }
        app.place_library_workspace(&egui::Context::default(), pcbcraft_chrome::workspace::Placement::Here).unwrap();
        let mut h =
            Harness::builder().with_size(egui::vec2(width, 1000.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        crate::tests::click_ribbon(&mut h, "New generic part", "New", "Generic part");
        assert_eq!(h.state().library_editors.parts.len(), 1, "width={width} message={:?}", h.state().message);
        assert_eq!(h.state().workspace_key(), "library");
        if width < 1050. {
            h.get_by_label("Items").click();
            h.run();
        }
        let id = *h.state().library_editors.parts.keys().next().unwrap();
        assert_eq!(h.state().views.active.library.as_ref().unwrap().part_document, Some(id));
        h.get_by_label("Close document").click();
        h.run();
        assert!(matches!(h.state().dialog,Dialog::LibraryClose(Some(owner)) if owner==id));
    }
}

/// A visible but unconfirmed generic part is recovered under the same immutable address;
/// edits made while I/O owns the capture stay unpublished after confirmation.
#[test]
fn uncertain_part_write_reuses_exact_capture_and_preserves_later_edits() {
    use crate::library_editors::publishing::{Capture, Request};
    use pcbcraft_engine::authoring::publishing::Publication;
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    let path = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&path).unwrap();
    let prepared = app.library_editors.parts[&id].session.prepare(app.session.libraries(), &manifest, 0, false, false).unwrap();
    pcbcraft_storage::library::publishing::publish(&path, &prepared).unwrap();
    let captured = prepared.reference();
    app.library_editors.publisher.recovery = Some(Request {
        document: id,
        source: "workshop".into(),
        path: path.to_str().unwrap().into(),
        generation: app.session.libraries().generation(),
        prepared: Capture::Part(std::sync::Arc::new(prepared)),
    });
    let mut later = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut later else { panic!() };
    part.name = "Edited during write".into();
    app.replace_part_document(id, 2, later).unwrap();
    app.publish_library_item(&ctx, id, 3, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(std::fs::read_dir(path.join("parts")).unwrap().count(), 1);
    assert_eq!(app.library_editors.parts[&id].session.published(), Some(captured));
    assert!(app.library_editors.parts[&id].dirty());
    assert!(app.library_editors.publisher.recovery.is_none());
}
/// A native pre-write failure releases retry ownership and retains the complete unpublished form.
#[test]
fn failed_part_write_retains_draft_and_releases_worker() {
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    let record = app.library_editors.parts[&id].session.record().clone();
    std::fs::write(temp.path().join("workshop/parts"), "unrelated file").unwrap();
    app.publish_library_item(&ctx, id, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.parts[&id].session.record(), &record);
    assert!(app.library_editors.parts[&id].dirty());
    assert!(app.library_editors.publisher.recovery.is_none());
    assert!(app.library_editors.notice().unwrap().contains("diagnostics"));
    assert_eq!(std::fs::read(temp.path().join("workshop/parts")).unwrap(), b"unrelated file");
}
/// Shared live commands retain one part session across split panes and reject stale updates.
#[test]
fn live_part_commands_share_document_and_keep_project_history() {
    let (mut app, _temp, id) = fixture();
    let ctx = egui::Context::default();
    let before = app.session.inspect();
    let root = app.views.active.id();
    let other = app.views.open_beside(root).unwrap();
    assert_eq!(app.views.view(other).unwrap().library.as_ref().unwrap().part_document, Some(id));
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(p) = &mut record else { panic!() };
    p.name = "Shared part".into();
    app.run_window_command(&ctx, "app.part_edit", &json!({"document":id,"expected_revision":2,"record":record})).unwrap();
    assert!(app.run_window_command(&ctx, "app.part_edit", &json!({"document":id,"expected_revision":2,"record":record})).is_err());
    let inspected = crate::window_commands::inspect_editor(&app);
    assert_eq!(inspected["library_editors"]["part_documents"][0]["document"], id);
    app.run_window_command(&ctx, "app.part_history", &json!({"document":id,"expected_revision":3})).unwrap();
    assert_eq!(app.library_editors.parts[&id].session.record().name(), "Original connector");
    assert_eq!(app.session.inspect(), before);
}

/// Publishing a drawing offers a source-part update, never a project update or an inferred remap.
#[test]
fn drawing_publication_opens_reviewed_part_reference_update() {
    use pcbcraft_engine::authoring::{Item, publishing as publisher};
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    let path = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&path).unwrap();
    let symbol = app.session.libraries().latest_symbol("basic-components", "connector").unwrap();
    let mut item = Item::from_symbol(&symbol).unwrap();
    item.id = symbol.id.clone();
    item.library = "workshop".into();
    let first = publisher::prepare(Arc::new(item), &manifest, 0, None, false).unwrap();
    pcbcraft_storage::library::publishing::publish(&path, &first).unwrap();
    app.session.install_library_source("workshop", Arc::new(pcbcraft_storage::library::load(&path).unwrap())).unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(p) = &mut record else { panic!() };
    p.symbol = Some(Reference { library: "workshop".into(), id: "connector".into(), revision: 1 });
    app.replace_part_document(id, 2, record).unwrap();
    app.publish_library_item(&ctx, id, 3, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    app.library_editors.close_part(id, false).unwrap();
    let mut item = (*first.item()).as_ref().clone();
    item.name = "Revised connector drawing".into();
    let second = publisher::prepare(Arc::new(item), &manifest, 1, Some(1), false).unwrap();
    pcbcraft_storage::library::publishing::publish(&path, &second).unwrap();
    app.session.install_library_source("workshop", Arc::new(pcbcraft_storage::library::load(&path).unwrap())).unwrap();
    let before = app.session.inspect();
    app.queue_part_dependency_updates(&second);
    assert_eq!(app.part_updates.len(), 1);
    app.open_part_dependency_update(&ctx, 0).unwrap();
    assert!(app.part_updates.is_empty());
    let id = app.views.active.library.as_ref().unwrap().part_document.unwrap();
    let doc = &app.library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.symbol.as_ref().unwrap().revision, second.item().revision);
    assert!(doc.dirty());
    assert_eq!(std::fs::read_dir(path.join("parts")).unwrap().count(), 1);
    assert_eq!(app.session.inspect(), before);
    app.publish_library_item(&ctx, id, doc.session.revision(), "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(std::fs::read_dir(path.join("parts")).unwrap().count(), 2);
}

/// A drawing opened from its published revision, edited and published again offers the parts
/// that use the opened revision, for symbols and footprints alike.
#[test]
fn edited_drawing_publication_offers_parts_using_the_opened_revision() {
    use pcbcraft_engine::authoring::{Item, publishing as publisher};
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    let path = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&path).unwrap();
    let symbol = app.session.libraries().latest_symbol("basic-components", "connector").unwrap();
    let footprint = app.session.libraries().footprint("basic-components", "header-1x02-254", 3).unwrap();
    for mut item in [Item::from_symbol(&symbol).unwrap(), Item::from_footprint(&footprint).unwrap()] {
        item.id = if item.kind == pcbcraft_engine::authoring::Kind::Symbol { symbol.id.clone() } else { footprint.id.clone() };
        item.library = "workshop".into();
        let prepared = publisher::prepare(Arc::new(item), &manifest, 0, None, false).unwrap();
        pcbcraft_storage::library::publishing::publish(&path, &prepared).unwrap();
    }
    app.session.install_library_source("workshop", Arc::new(pcbcraft_storage::library::load(&path).unwrap())).unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(p) = &mut record else { panic!() };
    p.symbol = Some(Reference { library: "workshop".into(), id: "connector".into(), revision: 1 });
    p.packages.get_mut("header").unwrap().footprint = Reference { library: "workshop".into(), id: "header-1x02-254".into(), revision: 1 };
    app.replace_part_document(id, 2, record).unwrap();
    app.publish_library_item(&ctx, id, 3, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    app.library_editors.close_part(id, false).unwrap();
    for (kind, browse, item) in [(Kind::Symbol, 1, "connector"), (Kind::Footprint, 2, "header-1x02-254")] {
        // Open the published r1 through Parts Library > Edit, then change its drawing.
        app.run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"library"})).unwrap();
        let view = app.views.active.id();
        app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop","type":browse,"item":item})).unwrap();
        app.edit_catalog_selection(&ctx, false).unwrap();
        let editors = &crate::window_commands::inspect_editor(&app)["library_editors"];
        let doc = editors["active"].as_u64().unwrap();
        let state = &editors["documents"].as_array().unwrap().iter().find(|entry| entry["document"] == doc).unwrap()["state"];
        let objects: Vec<u64> = state["item"]["objects"].as_object().unwrap().keys().map(|key| key.parse().unwrap()).collect();
        let transform = json!({"pivot":{"x_nm":0,"y_nm":0},"offset":{"x_nm":2_540_000,"y_nm":0},"quarter_turns":0,"mirror_x":false,"mirror_y":false});
        let revision = app.library_editors.document_revision(doc).unwrap();
        let action = json!({"operation":"transform","objects":objects,"transform":transform});
        app.run_window_command(&ctx, "app.library_edit", &json!({"document":doc,"expected_revision":revision,"action":action})).unwrap();
        let revision = app.library_editors.document_revision(doc).unwrap();
        app.publish_library_item(&ctx, doc, revision, "workshop", false).unwrap();
        finish(&mut app, &ctx);
        assert_eq!(app.library_editors.published_drawing(doc).unwrap().1.revision, 2, "{:?}", app.library_editors.notice());
        let offered: Vec<_> =
            app.part_updates.iter().map(|update| (update.kind, update.old.revision, update.new.revision, update.name.as_str())).collect();
        assert_eq!(offered, [(kind, 1, 2, "Original connector")], "publishing an edited r2 must offer the part that uses r1");
        app.part_updates.clear();
    }
}
/// Real mapping choices preserve explicit pad ownership and disable publication until every
/// terminal is mapped again, using the same menus and engine validator as live clients.
#[test]
fn mapping_menu_edits_are_explicit_and_undoable() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (app, _temp, id) = fixture();
    let before = app.session.inspect();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1100.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_label("Terminal for pad 1").click();
    h.run();
    h.get_by_label("Unconnected").click();
    h.run();
    assert!(!egui::Popup::is_any_open(&h.ctx), "popup remained open after choosing Unconnected");
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.packages["header"].unconnected_pads, vec!["1"]);
    assert!(!part.packages["header"].mapping.contains_key("1"));
    assert!(doc.session.record().validate(h.state().session.libraries()).is_err());
    h.get_by_label("Terminal for pad 1").click();
    h.run();
    assert!(egui::Popup::is_any_open(&h.ctx), "mapping popup did not reopen");
    h.get_by_role_and_label(egui::Role::RadioButton, "1").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert!(
        doc.session.record().validate(h.state().session.libraries()).is_ok(),
        "state={} popup={}",
        doc.session.inspect(),
        egui::Popup::is_any_open(&h.ctx)
    );
    let revision = doc.session.revision();
    h.get_by_label("Undo").click();
    h.run();
    assert!(h.state().library_editors.parts[&id].session.revision() > revision);
    assert!(h.state().library_editors.parts[&id].session.record().validate(h.state().session.libraries()).is_err());
    assert_eq!(h.state().session.inspect(), before);
}

/// A part whose 16-pad grid footprint maps each pad to the same-numbered named terminal, with
/// the eleventh terminal named VDDIO; enough options for the pad menus to offer a filter.
fn filterable_pin_map_fixture() -> (PcbApp, u64, Vec<String>) {
    use pcbcraft_engine::authoring::{Action, ArrayNumbering, Item, Kind as AuthoringKind, Session as AuthoringSession};
    use pcbcraft_engine::schematic::Point;
    let mut authoring = AuthoringSession::new(Item::new(AuthoringKind::Footprint).unwrap(), false).unwrap();
    authoring.execute(0, Action::Delete { objects: vec![2, 3] }).unwrap();
    authoring
        .execute(
            1,
            Action::Array {
                objects: vec![1],
                columns: 4,
                rows: 4,
                column_step: Point { x_nm: 800_000, y_nm: 0 },
                row_step: Point { x_nm: 0, y_nm: 800_000 },
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
        )
        .unwrap();
    let mut native_fp = authoring.snapshot().export_native().unwrap();
    native_fp["library"] = json!("filter-fixture");
    native_fp["id"] = json!("grid-16");
    native_fp["revision"] = json!(1);
    let footprint_text = serde_json::to_string_pretty(&native_fp).unwrap();
    let footprint: pcbcraft_engine::board::definition::FootprintDefinition = serde_json::from_value(native_fp).unwrap();
    let mut pads: Vec<String> = footprint.pads.iter().map(|pad| pad.number.clone()).collect();
    pcbcraft_engine::authoring::natural_sort(&mut pads);
    assert_eq!(pads.len(), 16);
    let pins: Vec<_> = pads
        .iter()
        .enumerate()
        .map(|(index, id)| json!({"terminal":id,"at_nm":[(index as i64 % 4 - 2) * 2_540_000,(index as i64 / 4 - 2) * 2_540_000]}))
        .collect();
    let terminals: Vec<_> = pads
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let name = if index == 10 { "VDDIO".to_owned() } else { format!("IO{index}") };
            json!({"id":id,"name":name,"electrical_type":"passive"})
        })
        .collect();
    let symbol_json = json!({"format":"pcbcraft-symbol/4","id":"grid-16","revision":1,"name":"Grid 16","reference_prefix":"U",
        "default_value":"GRID16","terminals":terminals,"units":[{"id":"u1","drawing":[{"type":"rect","min_nm":[-7_620_000,-7_620_000],"max_nm":[7_620_000,7_620_000]}],"pins":pins}]});
    let manifest = pcbcraft_engine::authoring::publishing::new_library("filter-fixture", "Filter fixture", "MIT OR Apache-2.0").unwrap();
    let documents = BTreeMap::from([
        ("library.json".into(), manifest),
        ("symbols/grid-16.json".into(), serde_json::to_string_pretty(&symbol_json).unwrap()),
        ("footprints/grid-16.json".into(), footprint_text),
    ]);
    let source = pcbcraft_engine::library::sources::NativeSource::load(&documents).unwrap();
    assert!(source.problems().is_empty(), "{:?}", source.problems());
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    app.session.install_library_source("filter-fixture", Arc::new(source)).unwrap();
    let symbol = Reference { library: "filter-fixture".into(), id: "grid-16".into(), revision: 1 };
    let id = app.new_part_document(&egui::Context::default(), Some(symbol)).unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    part.packages.insert(
        "grid".into(),
        Package {
            name: "Grid".into(),
            footprint: Reference { library: "filter-fixture".into(), id: "grid-16".into(), revision: 1 },
            mapping: pads.iter().map(|pad| (pad.clone(), vec![pad.clone()])).collect(),
            unconnected_pads: Vec::new(),
            model: None,
        },
    );
    app.replace_part_document(id, 1, record).unwrap();
    if let Some(doc) = app.library_editors.parts.get_mut(&id) {
        doc.package = Some("grid".into());
    }
    (app, id, pads)
}

/// The filter field stays in view while the arrows scroll the rows, the row Enter would pick is
/// reported as selected, and the menu regains its height when a filter is cleared.
#[test]
fn a_long_pad_menu_keeps_its_filter_in_view_and_regains_its_height() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (app, _, pads) = filterable_pin_map_fixture();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1300.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_label(&format!("Terminal for pad {}", pads[0])).click();
    h.run();
    let field = |h: &Harness<'_, PcbApp>| h.get_by_role_and_label(egui::Role::TextInput, "Filter terminals").rect();
    let height = |h: &Harness<'_, PcbApp>| {
        let popup = h.ctx.layer_id_at(field(h).center()).expect("the filter field is on the popup");
        egui::containers::AreaState::load(&h.ctx, popup.id).and_then(|area| area.size).expect("the popup has a size").y
    };
    let (top, full) = (field(&h).top(), height(&h));

    for _ in 0..pads.len() {
        h.key_press(egui::Key::ArrowDown);
        h.run();
    }
    assert!((field(&h).top() - top).abs() < 1., "the filter field must not scroll away: {top} -> {}", field(&h).top());
    let selected = |h: &Harness<'_, PcbApp>, index: usize| {
        let name = if index == 10 { "VDDIO".to_owned() } else { format!("IO{index}") };
        h.get_by_role_and_label(egui::Role::RadioButton, &format!("{} · {name}", pads[index])).accesskit_node().is_selected()
    };
    assert_eq!(selected(&h, pads.len() - 1), Some(true), "the highlighted row is reported as selected");
    assert_ne!(selected(&h, 0), Some(true), "the current terminal is checked, not selected");

    h.get_by_role_and_label(egui::Role::TextInput, "Filter terminals").type_text("zz");
    h.run();
    assert!(height(&h) < full - 100., "no matches shrink the popup: {full} -> {}", height(&h));
    h.key_press(egui::Key::Escape);
    h.run();
    assert!((height(&h) - full).abs() < 1., "clearing the filter restores the popup's height: {full} -> {}", height(&h));
}

/// With the filter field's right-click menu open, Escape closes that menu and keeps the text.
#[test]
fn escape_closes_the_filter_fields_own_menu_before_it_clears_the_text() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (app, _, pads) = filterable_pin_map_fixture();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1300.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_label(&format!("Terminal for pad {}", pads[0])).click();
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Filter terminals").type_text("vdd");
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Filter terminals").click_secondary();
    h.run();
    assert!(h.query_by_label_contains("Paste").is_some(), "the field's own menu is open");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label_contains("Paste").is_none(), "the first Escape closes the field's own menu");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Filter terminals").value().as_deref(), Some("vdd"));
}

/// A long pad menu filters as the user types: Escape clears typed text before it closes the
/// menu, and Enter assigns the pad to the first matching terminal.
#[test]
fn typing_in_a_long_pad_menu_filters_terminals_and_enter_assigns_the_match() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (app, id, pads) = filterable_pin_map_fixture();
    let (pad, target) = (pads[0].clone(), pads[10].clone());
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1300.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_label(&format!("Terminal for pad {pad}")).click();
    h.run();
    assert!(egui::Popup::is_any_open(&h.ctx), "pad menu did not open");
    let filter = h.get_by_role_and_label(egui::Role::TextInput, "Filter terminals");
    assert!(h.ctx.text_edit_focused(), "the filter field must take the keyboard when the menu opens");
    let current = format!("{pad} · IO0");
    let current = h.get_by_role_and_label(egui::Role::RadioButton, &current);
    assert!(current.is_focused(), "assistive technology must be led to the row Enter would pick");
    filter.type_text("zz");
    h.run();
    assert!(h.query_by_label("No matches").is_some(), "an unmatched filter must say so");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(egui::Popup::is_any_open(&h.ctx), "Escape with typed text must clear it, not close the menu");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Filter terminals").value().as_deref().unwrap_or(""), "");
    h.get_by_role_and_label(egui::Role::TextInput, "Filter terminals").type_text("vddio");
    h.run();
    assert!(h.query_by_role_and_label(egui::Role::RadioButton, &format!("{pad} · IO0")).is_none(), "non-matching rows must be hidden");
    assert!(h.query_by_role_and_label(egui::Role::RadioButton, &format!("{target} · VDDIO")).is_some(), "the match must be listed");
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(!egui::Popup::is_any_open(&h.ctx), "Enter must pick the match and close the menu");
    let Record::Part(part) = h.state().library_editors.parts[&id].session.record() else { panic!() };
    let mapping = &part.packages["grid"].mapping;
    assert!(mapping[&target].contains(&pad), "pad {pad} must map to {target}: {mapping:?}");
    assert!(!mapping.get(&pad).is_some_and(|pads| pads.contains(&pad)), "pad {pad} must leave its old terminal: {mapping:?}");
}

/// A physical-only definition uses the same durable publisher and can own an MPN without
/// inventing a schematic instance. Reopening native source bytes preserves the absent symbol.
#[test]
fn physical_part_and_orderable_publish_reopen_without_a_symbol() {
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    let before = app.session.inspect();
    app.choose_part_reference(id, 2, &ReferenceField::Symbol, None).unwrap();
    app.publish_library_item(&ctx, id, 3, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let reference = app.library_editors.parts[&id].session.record().reference();
    let resolved = app.session.libraries().resolve_part(&reference).unwrap();
    assert!(resolved.symbol.is_none());
    assert_eq!(resolved.footprints.len(), 1);
    let orderable = app.new_orderable_document(&ctx, reference.clone()).unwrap();
    let mut record = app.library_editors.parts[&orderable].session.record().clone();
    let Record::Orderable(mpn) = &mut record else { panic!() };
    mpn.manufacturer = "Original test hardware".into();
    mpn.mpn = "PHYSICAL-ONLY".into();
    app.replace_part_document(orderable, 1, record).unwrap();
    app.publish_library_item(&ctx, orderable, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!app.library_editors.parts[&orderable].dirty());
    let source = Arc::new(pcbcraft_storage::library::load(&temp.path().join("workshop")).unwrap());
    assert!(source.problems().is_empty());
    assert_eq!(source.items().len(), 2);
    let mut catalog = Catalog::bundled();
    catalog.install("reopened", source).unwrap();
    assert!(catalog.resolve_part(&reference).unwrap().symbol.is_none());
    let mpn = app.library_editors.parts[&orderable].session.record().reference();
    catalog.manufacturer_part(&mpn).unwrap();
    assert_eq!(app.session.inspect(), before);
}

/// Compact hosts may open Preview without ever visiting Items; a physical-only part still
/// frames its actual footprint instead of relying on the form to initialize package selection.
#[test]
fn physical_preview_does_not_require_visiting_items() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, _temp, id) = fixture();
    app.choose_part_reference(id, 2, &ReferenceField::Symbol, None).unwrap();
    assert!(app.library_editors.parts[&id].package.is_none());
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(620., 850.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    crate::tests::click(&mut h, "Preview");
    assert!(h.query_all_by_label("Footprint preview").next().is_some());
    assert!(h.query_all_by_label("Symbol preview").next().is_none());
}

/// The bottom action remains visible in a short host and reaches the real destination form;
/// choosing an existing writable library publishes through the ordinary host worker.
#[test]
fn bottom_publish_action_uses_the_visible_destination_flow() {
    use egui_kittest::{Harness, kittest::Queryable};
    for (width, height) in [(2735., 850.), (620., 650.)] {
        let (mut app, _temp, id) = fixture();
        app.choose_part_reference(id, 2, &ReferenceField::Symbol, None).unwrap();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(width, height)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        if width < 1050. {
            crate::tests::click(&mut h, "Items");
        }
        let publish = h.get_by_label("Publish…").rect();
        assert!(publish.top() > height * 0.7, "{publish:?}");
        assert!(publish.bottom() < height);
        assert!(h.query_all_by_label("Package").next().is_none());
        let before = h.state().library_editors.parts[&id].session.inspect();
        h.get_by_label("Publish…").click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::LibraryPublish(_)));
        h.get_by_label("Choose library…").click();
        h.run();
        h.get_by_role_and_label(egui::Role::RadioButton, "Workshop").click();
        h.run();
        h.get_by_label("Publish").click();
        h.run();
        let ctx = h.ctx.clone();
        finish(h.state_mut(), &ctx);
        h.run();
        assert!(!h.state().library_editors.parts[&id].dirty());
        assert_ne!(h.state().library_editors.parts[&id].session.inspect(), before);
    }
}

/// A fresh installation exposes creation directly, while cancellation returns to the same
/// captured publication and draft without any folder picker or publication side effect.
#[test]
fn publication_without_libraries_exposes_creation_and_preserves_cancel() {
    use egui_kittest::{Harness, kittest::Queryable};
    let mut app = PcbApp::default();
    app.library_preferences.basic_components = false;
    app.sync_library_preferences();
    let id = app.new_part_document(&egui::Context::default(), None).unwrap();
    let before = app.library_editors.parts[&id].session.inspect();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(620., 700.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    crate::tests::click(&mut h, "Items");
    h.get_by_label("Choose category").click();
    h.run();
    assert!(h.query_all_by_label("No category definitions loaded").next().is_some());
    h.get_by_label("Cancel").click();
    h.run();
    h.get_by_label("Publish…").click();
    h.run();
    h.get_by_label("New library…").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::NewLibrary(_)));
    h.get_by_label("Cancel").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::LibraryPublish(_)));
    h.get_by_label("Cancel").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().library_editors.parts[&id].session.inspect(), before);
}

/// Named tabs preserve drafts while browsing and return compact hosts to Items. Closing the
/// same dirty document uses the existing discard protection instead of removing it immediately.
#[test]
fn visible_document_tabs_return_to_retained_drafts() {
    use egui_kittest::{Harness, kittest::Queryable};
    for width in [2735., 620.] {
        let (app, _temp, id) = fixture();
        let before = app.library_editors.parts[&id].session.inspect();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(width, 850.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        h.get_by_label("Browse library").click();
        h.run();
        assert!(h.state().views.active.library.as_ref().unwrap().part_document.is_none());
        assert_eq!(h.state().library_editors.parts[&id].session.inspect(), before);
        h.get_by_label("Original connector").click();
        h.run();
        assert_eq!(h.state().views.active.library.as_ref().unwrap().part_document, Some(id));
        assert!(h.query_all_by_label("Choose footprint").next().is_some());
        assert_eq!(h.state().library_editors.parts[&id].session.inspect(), before);
        h.get_by_label("Close document").click();
        h.run();
        assert!(matches!(h.state().dialog,Dialog::LibraryClose(Some(owner)) if owner==id));
        assert!(h.state().library_editors.parts.contains_key(&id));
    }
}

/// Quit-time review must reveal a clean document whose copy publication still needs recovery,
/// rather than treating the absence of ordinary edits as permission to leave it hidden.
#[test]
fn review_edits_reveals_unconfirmed_clean_part_copy() {
    use crate::library_editors::publishing::{Capture, Request};
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    app.publish_library_item(&ctx, id, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!app.library_editors.parts[&id].dirty());
    let path = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&path).unwrap();
    let prepared = app.library_editors.parts[&id].session.prepare(app.session.libraries(), &manifest, 0, false, true).unwrap();
    app.library_editors.publisher.recovery = Some(Request {
        document: id,
        source: "workshop".into(),
        path: path.to_str().unwrap().into(),
        generation: app.session.libraries().generation(),
        prepared: Capture::Part(Arc::new(prepared)),
    });
    let view = app.views.active.id().0;
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"workshop"})).unwrap();
    assert!(app.views.active.library.as_ref().unwrap().part_document.is_none());
    assert_eq!(app.library_editors.publisher.unconfirmed(), Some(id));
    let before = app.session.snapshot().unwrap();
    app.review_library_edits(&ctx, None);
    assert_eq!(app.views.active.library.as_ref().unwrap().part_document, Some(id));
    assert_eq!(app.library_editors.publisher.unconfirmed(), Some(id));
    assert!(!app.library_editors.parts[&id].dirty());
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}

/// An explicit click returns to Browse even when it selects the current source or project;
/// the retained part session is unchanged and can be selected again from its document tab.
#[test]
fn selected_browser_rows_return_from_retained_part_document() {
    use egui_kittest::{Harness, kittest::Queryable};
    for (params, label) in [
        (json!({"source":"workshop"}), "Workshop"),
        (json!({"source":"bundled-basic-components"}), "Basic components"),
        (json!({"scope":"project"}), "Project libraries"),
    ] {
        let (mut app, _temp, id) = fixture();
        let ctx = egui::Context::default();
        let mut params = params;
        params["view"] = json!(app.views.active.id().0);
        app.run_window_command(&ctx, "app.library_browse", &params).unwrap();
        app.place_part_document(&ctx, id).unwrap();
        let record = app.library_editors.parts[&id].session.inspect();
        let before = app.session.snapshot().unwrap();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1100.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        h.get_by_role_and_label(egui::Role::Button, label).click();
        h.run();
        assert!(h.state().views.active.library.as_ref().unwrap().part_document.is_none(), "{label}");
        assert_eq!(h.state().library_editors.parts[&id].session.inspect(), record);
        h.get_by_role_and_label(egui::Role::Tab, "Original connector").click();
        h.run();
        assert_eq!(h.state().views.active.library.as_ref().unwrap().part_document, Some(id));
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }
}

/// Updating a footprint retains both mapped and unconnected removed pads for explicit review.
/// Real removal and reassignment repair the draft without rebuilding its package, with Undo.
#[test]
fn removed_pad_assignments_are_visible_repairable_and_undoable() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, _temp, id) = fixture();
    let mut old = (*app.session.libraries().footprint("basic-components", "header-1x02-254", 3).unwrap()).clone();
    old.library = "mapping-review".into();
    old.revision = 1;
    let mut extra = old.pads[1].clone();
    extra.number = "4".into();
    old.pads.push(extra);
    let mut new = old.clone();
    new.revision = 2;
    new.pads.retain(|pad| pad.number == "1");
    let mut replacement = old.pads[1].clone();
    replacement.number = "3".into();
    new.pads.push(replacement);
    let manifest = pcbcraft_engine::authoring::publishing::new_library("mapping-review", "Mapping review", "MIT OR Apache-2.0").unwrap();
    let documents = BTreeMap::from([
        ("library.json".into(), manifest),
        ("footprints/header-r1.json".into(), serde_json::to_string(&old).unwrap()),
        ("footprints/header-r2.json".into(), serde_json::to_string(&new).unwrap()),
    ]);
    let source = pcbcraft_engine::library::sources::NativeSource::load(&documents).unwrap();
    assert!(source.problems().is_empty(), "{:?}", source.problems());
    app.session.install_library_source("mapping-review", Arc::new(source)).unwrap();
    let old_reference = Reference { library: old.library.clone(), id: old.id.clone(), revision: 1 };
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    let package = part.packages.get_mut("header").unwrap();
    package.footprint = old_reference.clone();
    package.unconnected_pads.push("4".into());
    record.validate(app.session.libraries()).unwrap();
    let record = record.advance_dependency(Kind::Footprint, &old_reference, &Reference { revision: 2, ..old_reference.clone() }).unwrap();
    app.replace_part_document(id, 2, record.clone()).unwrap();
    let before = app.session.snapshot().unwrap();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1300.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_label("Remove assignment for pad 2").click();
    h.run();
    assert!(h.query_all_by_label("Remove assignment for pad 2").next().is_none());
    h.get_by_label("Undo").click();
    h.run();
    assert_eq!(h.state().library_editors.parts[&id].session.record(), &record);
    h.get_by_label("Redo").click();
    h.run();
    h.get_by_label("Remove assignment for pad 4").click();
    h.run();
    assert!(h.query_all_by_label("Remove assignment for pad 4").next().is_none());
    h.get_by_label("Terminal for pad 3").click();
    h.run();
    h.get_by_role_and_label(egui::Role::RadioButton, "2").click();
    h.run();
    let repaired = h.state().library_editors.parts[&id].session.record();
    repaired.validate(h.state().session.libraries()).unwrap();
    let Record::Part(part) = repaired else { panic!() };
    assert_eq!(part.packages["header"].mapping["2"], vec!["3"]);
    assert!(part.packages["header"].unconnected_pads.is_empty());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Render metadata controls in isolation: each valid edit reaches the session once, undo and
/// redo share its history, and blank text removes the authored value instead of storing it.
#[test]
fn metadata_fields_commit_undo_redo_and_clear() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (app, _temp, id) = fixture();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Search metadata").click();
    h.run();
    h.get_by_label("Description");
    h.get_by_label("Keywords");
    h.get_by_label("Add link");
    let revision = h.state().library_editors.parts[&id].session.revision();
    h.get_by_label("Description").click();
    h.run();
    h.get_by_label("Description").type_text("Low ESR ceramic");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.description.as_deref(), Some("Low ESR ceramic"));
    assert_eq!(part.format, pcbcraft_engine::library::parts::CURRENT_PART_FORMAT);
    assert_eq!(doc.session.revision(), revision + 1);
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);

    h.get_by_label("Keywords").click();
    h.run();
    h.get_by_label("Keywords").type_text("low-esr\nceramic");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.keywords, ["low-esr", "ceramic"]);
    assert_eq!(doc.session.revision(), revision + 2);

    h.get_by_label("Undo").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert!(part.keywords.is_empty());
    assert_eq!(part.description.as_deref(), Some("Low ESR ceramic"));
    h.get_by_label("Redo").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.keywords, ["low-esr", "ceramic"]);

    h.get_by_label("Description").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.description, None);
    h.get_by_label("Keywords").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert!(part.keywords.is_empty());
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
    assert_eq!(part.format, pcbcraft_engine::library::parts::CURRENT_PART_FORMAT);
}

/// Rejected bounds and non-HTTP links stay visible as pending text without moving the
/// published revision; correcting one field clears only that field's pending entry.
#[test]
fn metadata_rejects_oversized_text_and_bad_urls_without_publishing() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::library::parts::{MAX_DESCRIPTION_CHARS, MAX_KEYWORD_CHARS, MAX_KEYWORDS};
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    app.publish_library_item(&ctx, id, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let folder = temp.path().join("workshop/parts");
    let file = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
    let bytes = std::fs::read(&file).unwrap();
    let published = app.library_editors.parts[&id].session.record().clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Search metadata").click();
    h.run();
    let revision = h.state().library_editors.parts[&id].session.revision();

    let oversized = "x".repeat(MAX_DESCRIPTION_CHARS + 1);
    h.get_by_label("Description").click();
    h.run();
    h.get_by_label("Description").type_text(&oversized);
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert_eq!(doc.pending.get("metadata/description"), Some(&oversized));
    assert_eq!(doc.session.record(), &published);
    assert_eq!(doc.session.revision(), revision);
    assert!(doc.error.as_deref().is_some_and(|error| error.contains(&MAX_DESCRIPTION_CHARS.to_string())), "{:?}", doc.error);
    assert!(h.get_by_label("Publish…").accesskit_node().is_disabled());
    h.get_by_label("Publish…").click();
    h.run();
    assert_eq!(std::fs::read(&file).unwrap(), bytes);

    let duplicate = (1..MAX_KEYWORDS).map(|n| format!("keyword-{n}")).collect::<Vec<_>>().join("\n");
    let duplicate = format!("{duplicate}\nKEYWORD-1");
    h.get_by_label("Keywords").click();
    h.run();
    h.get_by_label("Keywords").type_text(&duplicate);
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert_eq!(doc.pending.get("metadata/keywords"), Some(&duplicate));
    assert_eq!(doc.session.record(), &published);
    assert!(doc.error.as_deref().is_some_and(|error| error.contains("Duplicate keyword")), "{:?}", doc.error);
    let long = "y".repeat(MAX_KEYWORD_CHARS + 1);
    h.get_by_label("Keywords").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Keywords").type_text(&long);
    h.run();
    assert_eq!(h.state().library_editors.parts[&id].pending.get("metadata/keywords"), Some(&long));

    h.get_by_label("Description").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Description").type_text("Ceramic resistor");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert!(!doc.pending.contains_key("metadata/description"));
    assert_eq!(doc.pending.get("metadata/keywords"), Some(&long));
    assert!(h.get_by_label("Publish…").accesskit_node().is_disabled());

    h.get_by_label("Add link").click();
    h.run();
    h.get_by_label("Link label 1").click();
    h.run();
    h.get_by_label("Link label 1").type_text("Datasheet");
    h.run();
    h.get_by_label("Link URL 1").click();
    h.run();
    for bad_url in ["ftp://example.com/ds", "https://example.com:abc/datasheet"] {
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_label("Link URL 1").type_text(bad_url);
        h.run();
        let doc = &h.state().library_editors.parts[&id];
        assert_eq!(doc.pending.get("metadata/link/0/url").map(String::as_str), Some(bad_url));
        assert_eq!(doc.pending.get("metadata/link/0/label").map(String::as_str), Some("Datasheet"));
        let Record::Part(part) = doc.session.record() else { panic!() };
        assert!(part.links.is_empty());
        assert!(doc.error.as_deref().is_some_and(|error| error.contains("HTTP(S)")), "{:?}", doc.error);
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
    }

    h.get_by_label("Link URL 1").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Link URL 1").type_text("https://example.com/ds");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert!(!doc.pending.contains_key("metadata/link/0/url"));
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.links.len(), 1);
    assert_eq!(part.links[0].label, "Datasheet");
    assert_eq!(part.links[0].url, "https://example.com/ds");
    assert!(doc.pending.contains_key("metadata/keywords"));
    assert!(h.get_by_label("Publish…").accesskit_node().is_disabled());
}

/// Adding, removing and clearing link rows keeps pending text aligned with authored links
/// after indices shift, and the whole edit remains one revision with working undo/redo.
#[test]
fn link_rows_add_remove_clear_and_compact() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (app, _temp, id) = fixture();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Search metadata").click();
    h.run();
    h.get_by_label("Add link").click();
    h.run();
    h.get_by_label("Link label 1").click();
    h.run();
    h.get_by_label("Link label 1").type_text("Datasheet");
    h.run();
    h.get_by_label("Link URL 1").click();
    h.run();
    h.get_by_label("Link URL 1").type_text("https://example.com/ds");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.links.len(), 1);
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
    let revision = doc.session.revision();

    h.get_by_label("Undo").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert!(part.links.is_empty());
    h.get_by_label("Redo").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.links.len(), 1);

    h.get_by_label("Add link").click();
    h.run();
    h.get_by_label("Link label 2").click();
    h.run();
    h.get_by_label("Link label 2").type_text("Application note");
    h.run();
    h.get_by_label("Link URL 2").click();
    h.run();
    h.get_by_label("Link URL 2").type_text("http://example.com/app");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.links.len(), 2);

    h.get_by_label("Remove link 1").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.links.len(), 1);
    assert_eq!(part.links[0].label, "Application note");
    assert_eq!(doc.session.revision(), revision + 4); // undo, redo, second link, removal

    h.get_by_label("Link label 1").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run();
    h.get_by_label("Link URL 1").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert!(part.links.is_empty());
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
}

/// A valid link typed in a later row while earlier rows are blank keeps its row identity:
/// completing the earlier row inserts its own link ahead of the staged one instead of
/// overwriting it, and both links commit in row order.
#[test]
fn link_rows_stage_later_rows_and_commit_in_row_order() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, _temp, id) = fixture();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    doc.pending.insert("metadata/link/0/label".into(), String::new());
    doc.pending.insert("metadata/link/0/url".into(), String::new());
    doc.pending.insert("metadata/link/1/label".into(), String::new());
    doc.pending.insert("metadata/link/1/url".into(), String::new());
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Search metadata").click();
    h.run();

    h.get_by_label("Link label 2").click();
    h.run();
    h.get_by_label("Link label 2").type_text("Datasheet");
    h.run();
    h.get_by_label("Link URL 2").click();
    h.run();
    h.get_by_label("Link URL 2").type_text("https://example.com/ds");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert_eq!(doc.pending.get("metadata/link/1/ready").map(String::as_str), Some("1"), "{:?}", doc.pending);
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert!(part.links.is_empty(), "a later row must not be appended ahead of a blank row");

    h.get_by_label("Link label 1").click();
    h.run();
    h.get_by_label("Link label 1").type_text("Application note");
    h.run();
    h.get_by_label("Link URL 1").click();
    h.run();
    h.get_by_label("Link URL 1").type_text("https://example.com/app");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.links.len(), 2, "{:?}", part.links);
    assert_eq!(part.links[0].label, "Application note");
    assert_eq!(part.links[1].label, "Datasheet");
}

/// Removing a blank pending row must not delete the accepted link that follows it, even when
/// the link sits at a lower index in the authored list while the blank row is still visible.
#[test]
fn removing_blank_link_row_keeps_the_accepted_link() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::library::parts::PartLink;
    let (mut app, _temp, id) = fixture();
    let revision = app.library_editors.parts[&id].session.revision();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    part.links.push(PartLink { label: "Datasheet".into(), url: "https://example.com/ds".into() });
    app.replace_part_document(id, revision, record).unwrap();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    doc.pending.insert("metadata/link/0/label".into(), String::new());
    doc.pending.insert("metadata/link/0/url".into(), String::new());
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Search metadata").click();
    h.run();
    h.get_by_label("Remove link 1").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.links.len(), 1, "{:?}", part.links);
    assert_eq!(part.links[0].label, "Datasheet");
}

/// Trailing spaces remain in the active description buffer across frames while the field is
/// focused. The trimmed value is already committed, so publishing stays available; leaving the
/// field clears the buffer without undoing the commit.
#[test]
fn description_keeps_raw_buffer_while_editing_and_clears_it_on_focus_loss() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (app, _temp, id) = fixture();
    let raw = "Low ESR ceramic   ";
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Search metadata").click();
    h.run();
    h.get_by_label("Description").click();
    h.run();
    h.get_by_label("Description").type_text(raw);
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert_eq!(doc.pending.get("metadata/description").map(String::as_str), Some(raw), "{:?}", doc.pending);
    assert!(!doc.has_unapplied());
    assert!(!h.get_by_label("Publish…").accesskit_node().is_disabled());
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.description.as_deref(), Some("Low ESR ceramic"));

    h.get_by_label("Keywords").click();
    h.run();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert!(!doc.pending.contains_key("metadata/description"), "{:?}", doc.pending);
    assert!(!doc.has_unapplied());
    assert!(!h.get_by_label("Publish…").accesskit_node().is_disabled());
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.description.as_deref(), Some("Low ESR ceramic"));
}

/// Enter in Keywords and a separately typed space in a link label survive the next paint.
#[test]
fn incremental_keyword_and_link_label_edits_keep_separators() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, _temp, id) = fixture();
    let doc = &app.library_editors.parts[&id];
    let mut record = doc.session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    part.links.push(pcbcraft_engine::library::parts::PartLink { label: "Data".into(), url: "https://example.com/datasheet".into() });
    app.replace_part_document(id, doc.session.revision(), record).unwrap();

    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Search metadata").click();
    h.run();
    h.get_by_label("Keywords").click();
    h.run();
    h.get_by_label("Keywords").type_text("precision");
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert_eq!(doc.pending.get("metadata/keywords").map(String::as_str), Some("precision\n"));
    assert!(!doc.has_unapplied());
    h.get_by_label("Keywords").type_text("rail");
    h.run();

    h.get_by_label("Link label 1").click();
    h.run();
    h.key_press(egui::Key::End);
    h.get_by_label("Link label 1").type_text(" ");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert_eq!(doc.pending.get("metadata/link/0/label").map(String::as_str), Some("Data "));
    assert!(!doc.has_unapplied());
    h.get_by_label("Link label 1").type_text("sheet");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.keywords, ["precision", "rail"]);
    assert_eq!(part.links[0].label, "Data sheet");
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
}

/// History and full record replacements discard applied buffers only on success.
#[test]
fn applied_metadata_buffers_do_not_hide_restored_records() {
    let (mut app, _temp, id) = fixture();
    let ctx = egui::Context::default();
    let doc = &app.library_editors.parts[&id];
    let before = doc.session.record().clone();
    let mut edited = before.clone();
    let Record::Part(part) = &mut edited else { panic!() };
    part.description = Some("Precision part".into());
    part.keywords = vec!["precision".into()];
    app.replace_part_document(id, doc.session.revision(), edited).unwrap();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    let buffers = BTreeMap::from([("metadata/description".into(), "Precision part ".into()), ("metadata/keywords".into(), "precision\n".into())]);
    doc.pending = buffers.clone();
    let edited = doc.session.record().clone();
    let revision = doc.session.revision();
    assert!(!doc.has_unapplied());

    let history = |app: &mut PcbApp, expected_revision, redo| {
        app.part_document_command(&ctx, "app.part_history", &json!({"document":id,"expected_revision":expected_revision,"redo":redo}))
    };
    assert!(history(&mut app, revision - 1, false).is_err());
    assert!(app.replace_part_document(id, revision - 1, before.clone()).is_err());
    assert_eq!(app.library_editors.parts[&id].pending, buffers);
    history(&mut app, revision, false).unwrap();
    let doc = &app.library_editors.parts[&id];
    assert_eq!(doc.session.record(), &before);
    assert!(doc.pending.is_empty());
    history(&mut app, revision + 1, true).unwrap();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    assert_eq!(doc.session.record(), &edited);
    doc.pending = buffers;
    app.replace_part_document(id, revision + 2, before.clone()).unwrap();
    let doc = &app.library_editors.parts[&id];
    assert_eq!(doc.session.record(), &before);
    assert!(doc.pending.is_empty());
}

/// A locally valid link stays pending when the bounded draft refuses the replacement, so a
/// size-limit rejection does not discard the typed label and URL. Retrying after the draft fits
/// applies the retained text in one revision.
#[test]
fn rejected_link_edit_keeps_label_and_url_until_the_draft_accepts_it() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::library::{parts::PartLink, sources::MAX_FILE_BYTES};

    let (mut app, _temp, id) = fixture();
    let revision = app.library_editors.parts[&id].session.revision();
    let base = app.library_editors.parts[&id].session.record().clone();
    let link = PartLink { label: "Datasheet".into(), url: "https://example.com/ds".into() };
    let mut with_link = base.clone();
    let Record::Part(part) = &mut with_link else { panic!() };
    part.links.push(link.clone());
    let growth = serde_json::to_vec(&with_link).unwrap().len() - serde_json::to_vec(&base).unwrap().len();
    assert!(growth > 8, "a link must add more bytes than the slack below");
    // Leave less slack than the link adds, so the draft fits now but refuses the typed link.
    let slack = growth / 2;
    let mut padded = base.clone();
    let Record::Part(part) = &mut padded else { panic!() };
    part.license.push_str(&"x".repeat(MAX_FILE_BYTES - slack - serde_json::to_vec(&base).unwrap().len()));
    assert!(serde_json::to_vec(&padded).unwrap().len() <= MAX_FILE_BYTES);
    app.replace_part_document(id, revision, padded.clone()).unwrap();
    let revision = app.library_editors.parts[&id].session.revision();

    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 900.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Search metadata").click();
    h.run();
    h.get_by_label("Add link").click();
    h.run();
    h.get_by_label("Link label 1").click();
    h.run();
    h.get_by_label("Link label 1").type_text("Datasheet");
    h.run();
    h.get_by_label("Link URL 1").click();
    h.run();
    h.get_by_label("Link URL 1").type_text("https://example.com/ds");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert_eq!(doc.pending.get("metadata/link/0/label").map(String::as_str), Some("Datasheet"), "{:?}", doc.pending);
    assert_eq!(doc.pending.get("metadata/link/0/url").map(String::as_str), Some("https://example.com/ds"));
    assert!(doc.has_unapplied());
    assert_eq!(doc.session.record(), &padded);
    assert_eq!(doc.session.revision(), revision);
    assert!(doc.error.as_deref().is_some_and(|error| error.contains("1 MiB")), "{:?}", doc.error);

    let doc = h.state_mut().library_editors.parts.get_mut(&id).unwrap();
    doc.session.replace(revision, base).unwrap();
    h.run();
    h.get_by_label("Link URL 1").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Link URL 1").type_text("https://example.com/ds/v2");
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
    assert_eq!(doc.error, None);
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.links.len(), 1);
    assert_eq!(part.links[0].label, "Datasheet");
    assert_eq!(part.links[0].url, "https://example.com/ds/v2");
}

/// A valid description or keyword edit that the bounded draft refuses must keep the raw text in
/// `pending`; the applied-key cleanup is only allowed after `Session::replace` succeeds.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn rejected_keyword_and_description_edits_keep_their_typed_text() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::library::sources::MAX_FILE_BYTES;

    for field in ["Description", "Keywords"] {
        let (mut app, _temp, id) = fixture();
        let revision = app.library_editors.parts[&id].session.revision();
        let base = app.library_editors.parts[&id].session.record().clone();
        let mut candidate = base.clone();
        let Record::Part(part) = &mut candidate else { panic!() };
        match field {
            "Description" => part.description = Some("A deliberately long low-ESR ceramic description".into()),
            _ => part.keywords = vec!["specific-keyword".into()],
        }
        let growth = serde_json::to_vec(&candidate).unwrap().len() - serde_json::to_vec(&base).unwrap().len();
        assert!(growth > 8, "{field} must add more bytes than the slack below");
        let slack = growth / 2;
        let mut padded = base.clone();
        let Record::Part(part) = &mut padded else { panic!() };
        part.license.push_str(&"x".repeat(MAX_FILE_BYTES - slack - serde_json::to_vec(&base).unwrap().len()));
        assert!(serde_json::to_vec(&padded).unwrap().len() <= MAX_FILE_BYTES);
        app.replace_part_document(id, revision, padded.clone()).unwrap();

        let mut h = Harness::builder()
            .with_size(egui::vec2(1000., 900.))
            .with_context_setup(pcbcraft_chrome::install)
            .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
        h.run();
        h.get_by_label("Expand Search metadata").click();
        h.run();
        h.get_by_label(field).click();
        h.run();
        h.get_by_label(field).type_text(match field {
            "Description" => "A deliberately long low-ESR ceramic description",
            _ => "specific-keyword",
        });
        h.run();
        let doc = &h.state().library_editors.parts[&id];
        let key = match field {
            "Description" => "metadata/description",
            _ => "metadata/keywords",
        };
        assert!(doc.pending.contains_key(key), "{field}: {:?}", doc.pending);
        assert_eq!(doc.session.record(), &padded, "{field} must not move the refused draft");
        assert!(doc.error.as_deref().is_some_and(|error| error.contains("1 MiB")), "{field}: {:?}", doc.error);
    }
}

/// Done test: a synthetic 32×32 (1,024-pad) BGA footprint paints every pad in the library
/// preview without silent truncation, and the part editor's package-map review surfaces all 4
/// naturally sorted findings (3 unmapped pads + 1 pad mapped to two terminals).
#[test]
fn bga_1024_preview_paints_all_pads_and_part_form_lists_bounded_review() {
    use pcbcraft_engine::authoring::{Action, ArrayNumbering, Item, Kind as AuthoringKind, Session as AuthoringSession};
    use pcbcraft_engine::library::parts::PackageMapFindingKind;
    use pcbcraft_engine::schematic::Point;

    let mut authoring = AuthoringSession::new(Item::new(AuthoringKind::Footprint).unwrap(), false).unwrap();
    authoring.execute(0, Action::Delete { objects: vec![2, 3] }).unwrap();
    authoring
        .execute(
            1,
            Action::Array {
                objects: vec![1],
                columns: 32,
                rows: 32,
                column_step: Point { x_nm: 800_000, y_nm: 0 },
                row_step: Point { x_nm: 0, y_nm: 800_000 },
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
        )
        .unwrap();
    let mut native_fp = authoring.snapshot().export_native().unwrap();
    native_fp["library"] = json!("bga-preview");
    native_fp["id"] = json!("bga-1024");
    native_fp["revision"] = json!(1);
    let footprint_text = serde_json::to_string_pretty(&native_fp).unwrap();
    let footprint: pcbcraft_engine::board::definition::FootprintDefinition = serde_json::from_value(native_fp).unwrap();
    assert_eq!(footprint.pads.len(), 1024);

    // Paint the 1,024-pad BGA footprint in the shared library preview and verify every copper pad is emitted.
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200., 900.));
    let mut camera = crate::library_preview::Camera::default();
    let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
        crate::library_preview::part_footprint(ui, &footprint, Some("A3"), &mut camera);
    });
    output.textures_delta.clear();
    let copper = pcbcraft_chrome::board::copper_color(Some(true));
    let painted_pads =
        output.shapes.iter().filter(|clipped| matches!(&clipped.shape, egui::Shape::Path(path) if path.closed && path.fill == copper)).count();
    assert_eq!(painted_pads, 1024);

    // Build a 1,021-terminal symbol (leaving A2, A10, AA1 unmapped) and map pad A3 to two terminals (A1 and A3).
    let omitted = ["A2", "A10", "AA1"];
    let sym_names: Vec<String> = footprint.pads.iter().map(|pad| pad.number.clone()).filter(|name| !omitted.contains(&name.as_str())).collect();
    let units: Vec<_> = sym_names
        .chunks(128)
        .enumerate()
        .map(|(unit, chunk)| {
            let pins: Vec<_> = chunk
                .iter()
                .enumerate()
                .map(|(index, name)| json!({"terminal":name,"at_nm":[(index as i64 % 16 - 8) * 1_270_000,(index as i64 / 16 - 4) * 1_270_000]}))
                .collect();
            json!({"id":format!("u{}", unit + 1),"drawing":[{"type":"rect","min_nm":[-11_430_000,-6_350_000],"max_nm":[10_160_000,5_080_000]}],"pins":pins})
        })
        .collect();
    let terminals: Vec<_> = sym_names.iter().map(|name| json!({"id":name,"electrical_type":"passive"})).collect();
    let symbol_json = json!({"format":"pcbcraft-symbol/4","id":"bga-1024","revision":1,"name":"BGA 32x32","reference_prefix":"U",
        "default_value":"BGA1024","terminals":terminals,"units":units});
    let symbol_text = serde_json::to_string_pretty(&symbol_json).unwrap();
    let manifest = pcbcraft_engine::authoring::publishing::new_library("bga-preview", "BGA Preview", "MIT OR Apache-2.0").unwrap();
    let documents = BTreeMap::from([
        ("library.json".into(), manifest),
        ("symbols/bga-1024.json".into(), symbol_text),
        ("footprints/bga-1024.json".into(), footprint_text),
    ]);
    let source = pcbcraft_engine::library::sources::NativeSource::load(&documents).unwrap();
    assert!(source.problems().is_empty(), "{:?}", source.problems());

    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    app.session.install_library_source("bga-preview", Arc::new(source)).unwrap();
    let sym_ref = Reference { library: "bga-preview".into(), id: "bga-1024".into(), revision: 1 };
    let doc_id = app.new_part_document(&ctx, Some(sym_ref.clone())).unwrap();
    let mut record = app.library_editors.parts[&doc_id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    let mut mapping: BTreeMap<String, Vec<String>> = sym_names.iter().map(|name| (name.clone(), vec![name.clone()])).collect();
    mapping.get_mut("A1").unwrap().push("A3".into());
    part.packages.insert(
        "bga".into(),
        Package {
            name: "BGA-1024".into(),
            footprint: Reference { library: "bga-preview".into(), id: "bga-1024".into(), revision: 1 },
            mapping,
            unconnected_pads: Vec::new(),
            model: None,
        },
    );
    app.replace_part_document(doc_id, 1, record).unwrap();
    if let Some(doc) = app.library_editors.parts.get_mut(&doc_id) {
        doc.package = Some("bga".into());
    }

    let symbol = app.session.libraries().symbol("bga-preview", "bga-1024", 1).unwrap();
    let Record::Part(part) = app.library_editors.parts[&doc_id].session.record() else { panic!() };
    let review = part.packages["bga"].review_definitions(&symbol, &footprint);
    assert_eq!(review.total_findings, 4);
    assert_eq!(review.truncated_count, 0);
    assert_eq!(
        review.findings.iter().map(|f| (f.kind, f.pad.as_deref())).collect::<Vec<_>>(),
        vec![
            (PackageMapFindingKind::UnmappedPad, Some("A2")),
            (PackageMapFindingKind::PadMappedTwice, Some("A3")),
            (PackageMapFindingKind::UnmappedPad, Some("A10")),
            (PackageMapFindingKind::UnmappedPad, Some("AA1")),
        ]
    );

    // Render the part editor form headlessly and confirm the bounded review summary and all 4 findings render.
    use egui_kittest::{Harness, kittest::Queryable};
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1300.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let _ = h.get_by_label("Map review (4 findings)");
    for finding in &review.findings {
        let _ = h.get_by_label(finding.message.as_str());
    }
}

/// Measure and verify scaling of package-map review, 1,024-pad footprint preview frame time,
/// and cached steady-state part-editor rendering across 256-pad (16×16) and 1,024-pad (32×32) BGAs.
#[test]
fn bga_1024_preview_and_review_frame_timing() {
    use pcbcraft_engine::authoring::{Action, ArrayNumbering, Item, Kind as AuthoringKind, Session as AuthoringSession};
    use pcbcraft_engine::schematic::Point;
    use std::time::Instant;

    struct BgaFixture {
        symbol: pcbcraft_engine::schematic::SymbolDefinition,
        footprint: pcbcraft_engine::board::definition::FootprintDefinition,
        package: Package,
        symbol_text: String,
        footprint_text: String,
    }

    fn build_bga(cols: u16, rows: u16, omitted: &[&str]) -> BgaFixture {
        let pad_count = usize::from(cols) * usize::from(rows);
        let mut authoring = AuthoringSession::new(Item::new(AuthoringKind::Footprint).unwrap(), false).unwrap();
        authoring.execute(0, Action::Delete { objects: vec![2, 3] }).unwrap();
        authoring
            .execute(
                1,
                Action::Array {
                    objects: vec![1],
                    columns: cols,
                    rows,
                    column_step: Point { x_nm: 800_000, y_nm: 0 },
                    row_step: Point { x_nm: 0, y_nm: 800_000 },
                    numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
                },
            )
            .unwrap();
        let mut native_fp = authoring.snapshot().export_native().unwrap();
        native_fp["library"] = json!("bga-bench");
        native_fp["id"] = json!(format!("bga-{pad_count}"));
        native_fp["revision"] = json!(1);
        let footprint_text = serde_json::to_string_pretty(&native_fp).unwrap();
        let footprint: pcbcraft_engine::board::definition::FootprintDefinition = serde_json::from_value(native_fp).unwrap();
        assert_eq!(footprint.pads.len(), pad_count);

        let sym_names: Vec<String> = footprint.pads.iter().map(|pad| pad.number.clone()).filter(|name| !omitted.contains(&name.as_str())).collect();
        let units: Vec<_> = sym_names
            .chunks(128)
            .enumerate()
            .map(|(unit, chunk)| {
                let pins: Vec<_> = chunk
                    .iter()
                    .enumerate()
                    .map(|(index, name)| json!({"terminal":name,"at_nm":[(index as i64 % 16 - 8) * 1_270_000,(index as i64 / 16 - 4) * 1_270_000]}))
                    .collect();
                json!({"id":format!("u{}", unit + 1),"drawing":[{"type":"rect","min_nm":[-11_430_000,-6_350_000],"max_nm":[10_160_000,5_080_000]}],"pins":pins})
            })
            .collect();
        let terminals: Vec<_> = sym_names.iter().map(|name| json!({"id":name,"electrical_type":"passive"})).collect();
        let symbol_json = json!({"format":"pcbcraft-symbol/4","id":format!("bga-{pad_count}"),"revision":1,"name":"BGA","reference_prefix":"U",
            "default_value":"BGA","terminals":terminals,"units":units});
        let symbol_text = serde_json::to_string_pretty(&symbol_json).unwrap();
        let mut symbol = pcbcraft_engine::library::parse_symbol(&symbol_text).unwrap();
        symbol.library = "bga-bench".into();
        let mut mapping: BTreeMap<String, Vec<String>> = sym_names.iter().map(|name| (name.clone(), vec![name.clone()])).collect();
        mapping.get_mut("A1").unwrap().push("A3".into());
        let package = Package {
            name: format!("BGA-{pad_count}"),
            footprint: Reference { library: "bga-bench".into(), id: format!("bga-{pad_count}"), revision: 1 },
            mapping,
            unconnected_pads: Vec::new(),
            model: None,
        };
        BgaFixture { symbol, footprint, package, symbol_text, footprint_text }
    }

    const ITERS: usize = if cfg!(debug_assertions) { 2 } else { 50 };

    let bga256 = build_bga(16, 16, &["A2", "A10", "B1"]);
    let bga1024 = build_bga(32, 32, &["A2", "A10", "AA1"]);

    // 1. Package::review_definitions scaling (256 vs 1,024 pads).
    let _ = bga256.package.review_definitions(&bga256.symbol, &bga256.footprint);
    let t0 = Instant::now();
    for _ in 0..ITERS {
        let r = bga256.package.review_definitions(&bga256.symbol, &bga256.footprint);
        assert_eq!(r.total_findings, 4);
    }
    let review_256_us = t0.elapsed().as_secs_f64() * 1e6 / ITERS as f64;

    let _ = bga1024.package.review_definitions(&bga1024.symbol, &bga1024.footprint);
    let t0 = Instant::now();
    for _ in 0..ITERS {
        let r = bga1024.package.review_definitions(&bga1024.symbol, &bga1024.footprint);
        assert_eq!(r.total_findings, 4);
    }
    let review_1024_us = t0.elapsed().as_secs_f64() * 1e6 / ITERS as f64;

    // 2. Footprint preview frame time (256 vs 1,024 pads).
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200., 900.));
    let copper = pcbcraft_chrome::board::copper_color(Some(true));
    let measure_preview = |fp: &pcbcraft_engine::board::definition::FootprintDefinition, expected_pads: usize| -> f64 {
        let mut camera = crate::library_preview::Camera::default();
        let mut warm = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            crate::library_preview::part_footprint(ui, fp, Some("A3"), &mut camera);
        });
        warm.textures_delta.clear();
        let start = Instant::now();
        for _ in 0..ITERS {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                crate::library_preview::part_footprint(ui, fp, Some("A3"), &mut camera);
            });
            out.textures_delta.clear();
            let painted =
                out.shapes.iter().filter(|clipped| matches!(&clipped.shape, egui::Shape::Path(path) if path.closed && path.fill == copper)).count();
            assert_eq!(painted, expected_pads);
        }
        start.elapsed().as_secs_f64() * 1e3 / ITERS as f64
    };
    let preview_256_ms = measure_preview(&bga256.footprint, 256);
    let preview_1024_ms = measure_preview(&bga1024.footprint, 1024);

    // 3. Cached steady-state part-editor frame time & invalidation on revision change.
    let manifest = pcbcraft_engine::authoring::publishing::new_library("bga-bench", "BGA Bench", "MIT OR Apache-2.0").unwrap();
    let documents = BTreeMap::from([
        ("library.json".into(), manifest),
        ("symbols/bga-1024.json".into(), bga1024.symbol_text),
        ("footprints/bga-1024.json".into(), bga1024.footprint_text),
    ]);
    let source = pcbcraft_engine::library::sources::NativeSource::load(&documents).unwrap();
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    app.session.install_library_source("bga-bench", Arc::new(source)).unwrap();
    let sym_ref = Reference { library: "bga-bench".into(), id: "bga-1024".into(), revision: 1 };
    let doc_id = app.new_part_document(&ctx, Some(sym_ref)).unwrap();
    let mut record = app.library_editors.parts[&doc_id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    part.packages.insert("bga".into(), bga1024.package);
    app.replace_part_document(doc_id, 1, record).unwrap();
    if let Some(doc) = app.library_editors.parts.get_mut(&doc_id) {
        doc.package = Some("bga".into());
    }
    let rev_after_setup = app.library_editors.parts[&doc_id].session.revision();
    let mut warm_app = ctx.run_ui(
        egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1800., 1300.))), ..Default::default() },
        |ui| {
            app.frame(ui);
        },
    );
    warm_app.textures_delta.clear();
    assert_eq!(app.library_editors.parts[&doc_id].package_map_cache.as_ref().map(|c| c.session_revision), Some(rev_after_setup));
    assert_eq!(app.library_editors.parts[&doc_id].package_map_cache.as_ref().map(|c| c.review.total_findings), Some(4));

    let t0 = Instant::now();
    for _ in 0..ITERS {
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1800., 1300.))), ..Default::default() },
            |ui| {
                app.frame(ui);
            },
        );
        out.textures_delta.clear();
    }
    let app_frame_1024_ms = t0.elapsed().as_secs_f64() * 1e3 / ITERS as f64;
    assert_eq!(app.library_editors.parts[&doc_id].package_map_cache.as_ref().map(|c| c.session_revision), Some(rev_after_setup));

    // Mutate package (mark A2 unconnected) and confirm cache refreshes to 3 findings on the next frame.
    let mut updated = app.library_editors.parts[&doc_id].session.record().clone();
    let Record::Part(part) = &mut updated else { panic!() };
    part.packages.get_mut("bga").unwrap().unconnected_pads.push("A2".into());
    app.replace_part_document(doc_id, rev_after_setup, updated).unwrap();
    let rev_after_edit = app.library_editors.parts[&doc_id].session.revision();
    assert!(rev_after_edit > rev_after_setup);
    let mut post_edit = ctx.run_ui(
        egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1800., 1300.))), ..Default::default() },
        |ui| {
            app.frame(ui);
        },
    );
    post_edit.textures_delta.clear();
    assert_eq!(app.library_editors.parts[&doc_id].package_map_cache.as_ref().map(|c| c.session_revision), Some(rev_after_edit));
    assert_eq!(app.library_editors.parts[&doc_id].package_map_cache.as_ref().map(|c| c.review.total_findings), Some(3));

    eprintln!(
        "BENCH_MEASURE iters={ITERS} review_256_us={review_256_us:.1} review_1024_us={review_1024_us:.1} review_ratio={:.2} preview_256_ms={preview_256_ms:.3} preview_1024_ms={preview_1024_ms:.3} preview_ratio={:.2} app_frame_1024_ms={app_frame_1024_ms:.3}",
        review_1024_us / review_256_us.max(1e-9),
        preview_1024_ms / preview_256_ms.max(1e-9),
    );
}

/// Edit on a published part that is already open shows that document with its edits instead of
/// refusing, and the notice says so.
#[test]
fn catalog_edit_of_an_open_part_switches_to_it() {
    use pcbcraft_engine::authoring::{Item, publishing as publisher};
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    let path = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&path).unwrap();
    let symbol = app.session.libraries().latest_symbol("basic-components", "connector").unwrap();
    let footprint = app.session.libraries().footprint("basic-components", "header-1x02-254", 3).unwrap();
    for mut item in [Item::from_symbol(&symbol).unwrap(), Item::from_footprint(&footprint).unwrap()] {
        item.id = if item.kind == pcbcraft_engine::authoring::Kind::Symbol { symbol.id.clone() } else { footprint.id.clone() };
        item.library = "workshop".into();
        let prepared = publisher::prepare(Arc::new(item), &manifest, 0, None, false).unwrap();
        pcbcraft_storage::library::publishing::publish(&path, &prepared).unwrap();
    }
    app.session.install_library_source("workshop", Arc::new(pcbcraft_storage::library::load(&path).unwrap())).unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(p) = &mut record else { panic!() };
    p.symbol = Some(Reference { library: "workshop".into(), id: "connector".into(), revision: 1 });
    p.packages.get_mut("header").unwrap().footprint = Reference { library: "workshop".into(), id: "header-1x02-254".into(), revision: 1 };
    app.replace_part_document(id, 2, record).unwrap();
    app.publish_library_item(&ctx, id, 3, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    // Change the open part again after publishing, so it carries unsaved edits.
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(p) = &mut record else { panic!() };
    p.name = "Edited connector".into();
    let revision = app.library_editors.parts[&id].session.revision();
    app.replace_part_document(id, revision, record).unwrap();
    let reference = app.library_editors.parts[&id].session.record().reference().clone();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop","type":0,"item":reference.id})).unwrap();
    let before = app.library_editors.parts[&id].session.inspect();
    let dirty = app.library_editors.parts[&id].dirty();
    assert!(dirty);
    for _ in 0..2 {
        app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
        assert_eq!(app.library_editors.parts.len(), 1);
        assert_eq!(app.views.active.library.as_ref().unwrap().part_document, Some(id));
        assert_eq!(app.library_editors.parts[&id].session.inspect(), before);
        assert!(app.library_editors.parts[&id].dirty());
        assert_eq!(app.library_editors.notice(), Some("Switched to the open part; its edits were kept."));
    }
}

/// An orderable button on the part form opens the orderable's editor; pressing it again while
/// that orderable is open (with unsaved edits) shows the open document instead of failing. The
/// egui button click only sets the record that `edit_orderable_document` receives, so the test
/// drives that function with the record the button would pass.
#[test]
fn orderable_button_of_an_open_orderable_switches_to_it() {
    let (mut app, _temp, id) = fixture();
    let ctx = egui::Context::default();
    app.publish_library_item(&ctx, id, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    let part = app.library_editors.parts[&id].session.record().reference();
    let orderable = app.new_orderable_document(&ctx, part.clone()).unwrap();
    let mut record = app.library_editors.parts[&orderable].session.record().clone();
    let Record::Orderable(m) = &mut record else { panic!() };
    m.manufacturer = "Synthetic test maker".into();
    m.mpn = "TEST-2PIN".into();
    app.replace_part_document(orderable, 1, record).unwrap();
    app.publish_library_item(&ctx, orderable, 2, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    // Unsaved edit on top of the published orderable.
    let mut record = app.library_editors.parts[&orderable].session.record().clone();
    let Record::Orderable(m) = &mut record else { panic!() };
    m.mpn = "TEST-2PIN-EDITED".into();
    let revision = app.library_editors.parts[&orderable].session.revision();
    app.replace_part_document(orderable, revision, record).unwrap();
    let before = app.library_editors.parts[&orderable].session.inspect();
    // The record the part form's button builds from the catalog entry.
    let listed = app.session.libraries().manufacturers_for(&part).first().cloned().expect("published orderable is listed");
    let button = Record::Orderable((*listed).clone());
    for _ in 0..2 {
        assert_eq!(app.edit_orderable_document(button.clone()), Ok(orderable));
        assert_eq!(app.library_editors.parts.len(), 2);
        assert_eq!(app.library_editors.parts[&orderable].session.inspect(), before);
        assert!(app.library_editors.parts[&orderable].dirty());
        assert_eq!(app.library_editors.notice(), Some("Switched to the open orderable; its edits were kept."));
        assert_eq!(app.message, None);
    }
}

/// A package binds a model through the shared reference chooser path, takes its alignment from
/// the form, publishes as format 7 and reopens from disk; No body and Clear stay explicit edits.
#[test]
fn package_model_binding_is_set_aligned_published_and_reopened() {
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::library::parts::{BOUND_PART_FORMAT, CURRENT_PART_FORMAT, ModelBinding, PartDefinition};
    let (mut app, temp, id) = fixture();
    let bodies = pcbcraft_engine::authoring::publishing::new_library("bodies", "Bodies", "CC0-1.0").unwrap();
    let model = json!({"format":"pcbcraft-model/1","library":"bodies","id":"header-body","revision":1,"name":"Header body","license":"CC0-1.0",
        "source":{"kind":"original","reference":"pcbcraft","locator":"tests"},"redistribution":"allowed",
        "geometry":{"kind":"step","sha256":"a".repeat(64),"size_bytes":2048}});
    let documents =
        pcbcraft_engine::library::sources::Documents::from([("library.json".into(), bodies), ("models/header-body.json".into(), model.to_string())]);
    let source = pcbcraft_engine::library::sources::NativeSource::load(&documents).unwrap();
    app.session.install_library_source("bodies", Arc::new(source)).unwrap();
    let ctx = egui::Context::default();
    let revision = app.library_editors.parts[&id].session.revision();
    let body = json!({"library":"bodies","id":"header-body","revision":1});
    let field = ReferenceField::Model { package: "header".into() };
    // MCP sets bindings through `app.part_edit`; the published `app.part_reference` field contract is unchanged.
    let params = json!({"document":id,"expected_revision":revision,"field":{"field":"model","package":"header"},"reference":body});
    assert!(crate::window_commands::check_command("app.part_reference", &params).is_err());
    app.choose_part_reference(id, revision, &field, Some(serde_json::from_value(body.clone()).unwrap())).unwrap();

    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 1400.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Package details").click();
    h.run();
    h.get_by_label("Header body · bodies · r1");
    // Replace the shown zero in each field, as a user selecting the text and typing would.
    for (field, text) in [("Rotation Z", "90"), ("Offset Z", "-0.05")] {
        h.get_by_label(field).click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.run();
        h.get_by_label(field).type_text(text);
        h.run();
    }
    h.get_by_label("Apply alignment").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    assert!(doc.pending.is_empty() && doc.error.is_none(), "{:?} {:?}", doc.pending, doc.error);
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert_eq!(part.format, BOUND_PART_FORMAT);
    let expected =
        json!({"kind":"library","definition":body,"alignment":{"offset":{"x_nm":0,"y_nm":0,"z_nm":-50000},"rotation_mdeg":{"x":0,"y":0,"z":90000}}});
    assert_eq!(serde_json::to_value(&part.packages["header"].model).unwrap(), expected);

    let mut app = h.into_state();
    let revision = app.library_editors.parts[&id].session.revision();
    app.publish_library_item(&ctx, id, revision, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!app.library_editors.parts[&id].dirty(), "{:?}", app.library_editors.notice());
    let reopened = pcbcraft_storage::library::load(&temp.path().join("workshop")).unwrap();
    assert!(reopened.problems().is_empty(), "{:?}", reopened.problems());
    let text = std::fs::read_dir(temp.path().join("workshop/parts"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .find(|text| text.contains("\"pcbcraft-part/7\""))
        .unwrap();
    let published = PartDefinition::read(&text).unwrap();
    assert_eq!(serde_json::to_value(&published.packages["header"].model).unwrap(), expected);

    // No body replaces the model and drops the alignment; Clear leaves the package unbound as format 6.
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 1400.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Package details").click();
    h.run();
    h.get_by_label("Mark the package as having no 3D body").click();
    h.run();
    let Record::Part(part) = h.state().library_editors.parts[&id].session.record() else { panic!() };
    assert_eq!(part.packages["header"].model, Some(ModelBinding::NoBody {}));
    assert!(h.query_by_label("Rotation Z").is_none());
    h.get_by_label("Clear 3d model").click();
    h.run();
    let Record::Part(part) = h.state().library_editors.parts[&id].session.record() else { panic!() };
    assert_eq!((part.packages["header"].model.as_ref(), part.format.as_str()), (None, CURRENT_PART_FORMAT));

    // The same binding, with its alignment, can be set from MCP by replacing the draft.
    let mut record = h.state().library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    part.packages.get_mut("header").unwrap().model = Some(serde_json::from_value(expected.clone()).unwrap());
    let revision = h.state().library_editors.parts[&id].session.revision();
    let params = json!({"document":id,"expected_revision":revision,"record":record});
    crate::window_commands::check_command("app.part_edit", &params).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().part_document_command(&ctx, "app.part_edit", &params).unwrap();
    let Record::Part(part) = h.state().library_editors.parts[&id].session.record() else { panic!() };
    assert_eq!((serde_json::to_value(&part.packages["header"].model).unwrap(), part.format.as_str()), (expected, BOUND_PART_FORMAT));
}

/// Unapplied alignment typed for one package survives switching to another package and back,
/// keeps publication blocked meanwhile, and is dropped only when its package is removed.
#[test]
fn pending_model_alignment_survives_switching_packages() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, _temp, id) = fixture();
    let bodies = pcbcraft_engine::authoring::publishing::new_library("bodies", "Bodies", "CC0-1.0").unwrap();
    let model = json!({"format":"pcbcraft-model/1","library":"bodies","id":"header-body","revision":1,"name":"Header body","license":"CC0-1.0",
        "source":{"kind":"original","reference":"pcbcraft","locator":"tests"},"redistribution":"allowed",
        "geometry":{"kind":"step","sha256":"a".repeat(64),"size_bytes":2048}});
    let documents =
        pcbcraft_engine::library::sources::Documents::from([("library.json".into(), bodies), ("models/header-body.json".into(), model.to_string())]);
    let source = pcbcraft_engine::library::sources::NativeSource::load(&documents).unwrap();
    app.session.install_library_source("bodies", Arc::new(source)).unwrap();
    let mut record = app.library_editors.parts[&id].session.record().clone();
    let Record::Part(part) = &mut record else { panic!() };
    let mut second = part.packages["header"].clone();
    second.name = "Second header".into();
    part.packages.insert("second".into(), second);
    for package in part.packages.values_mut() {
        package.model =
            Some(serde_json::from_value(json!({"kind":"library","definition":{"library":"bodies","id":"header-body","revision":1}})).unwrap());
    }
    let revision = app.library_editors.parts[&id].session.revision();
    app.replace_part_document(id, revision, record).unwrap();
    app.library_editors.parts.get_mut(&id).unwrap().package = Some("header".into());

    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 1400.))
        .with_context_setup(pcbcraft_chrome::install)
        .build_ui_state(move |ui, app: &mut PcbApp| app.part_document_form(ui, id), app);
    h.run();
    h.get_by_label("Expand Package details").click();
    h.run();
    h.get_by_label("Offset Z").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_label("Offset Z").type_text("1.5");
    h.run();
    let pending = BTreeMap::from([("model/header/offset_z".to_owned(), "1.5".to_owned())]);
    assert_eq!(h.state().library_editors.parts[&id].pending, pending);

    // Switch to the second package and back, as choosing it in the Package field does.
    for (package, shown) in [("second", "0 mm"), ("header", "1.5")] {
        h.state_mut().library_editors.parts.get_mut(&id).unwrap().package = Some(package.into());
        h.run();
        let doc = &h.state().library_editors.parts[&id];
        assert_eq!(doc.pending, pending, "after showing {package}");
        assert!(doc.has_unapplied());
        assert_eq!(h.get_by_label("Offset Z").value().as_deref(), Some(shown), "{package}");
    }

    h.get_by_label("Remove footprint").click();
    h.run();
    let doc = &h.state().library_editors.parts[&id];
    let Record::Part(part) = doc.session.record() else { panic!() };
    assert!(!part.packages.contains_key("header"));
    assert!(doc.pending.is_empty(), "{:?}", doc.pending);
}

/// The notice that a part still uses an earlier drawing brings the panel surface behind it, so
/// it no longer shows the window's black clear colour, and names one part in the singular (#1469).
#[test]
fn part_update_notice_sits_on_the_panel_surface() {
    use egui_kittest::kittest::Queryable as _;
    let mut app = PcbApp::default();
    let reference = |revision| Reference { library: "workshop".into(), id: "connector".into(), revision };
    app.part_updates.push(DependencyUpdate {
        kind: Kind::Symbol,
        old: reference(1),
        new: reference(2),
        part: reference(1),
        name: "Connector".into(),
    });
    // An area paints nothing itself, like the pane above a published drawing. It is narrower
    // than the window, so the panel behind the whole test window can't pass for the notice's.
    let mut h = egui_kittest::Harness::builder().with_context_setup(pcbcraft_chrome::install).with_size(egui::vec2(800.0, 300.0)).build_ui_state(
        |ui, app: &mut PcbApp| {
            egui::Area::new(egui::Id::unique("part_update_rows")).order(egui::Order::Foreground).fixed_pos(egui::pos2(100.0, 20.0)).show(
                ui.ctx(),
                |ui| {
                    ui.set_width(500.0);
                    app.part_update_actions(ui);
                },
            );
        },
        app,
    );
    h.run();
    let title = h.get_by_label("1 part definition references an earlier drawing").rect();
    let panel = pcbcraft_chrome::Tokens::get().panel;
    let behind = h.output().shapes.iter().any(|clipped| match &clipped.shape {
        egui::Shape::Rect(rect) => rect.fill == panel && rect.rect.width() < 600.0 && rect.rect.contains_rect(title),
        _ => false,
    });
    assert!(behind, "no panel surface behind the notice title at {title:?}");
    assert!(h.query_by_label("Review Connector · r1 → r2").is_some());
}

#[test]
fn placed_package_opens_a_copy_without_changing_the_project() {
    let mut app = PcbApp::default();
    let project = crate::example_projects::find("sensor-node").unwrap().decode().unwrap();
    let component = project.components().find(|p| p.part.as_ref().is_some_and(|p| p.package.is_some())).unwrap();
    let selection = component.part.as_ref().unwrap();
    app.session.open_snapshot(project.clone());
    let before = app.session.revision();
    app.edit_placed_package(&egui::Context::default(), &component.id()).unwrap();
    let id = app.views.active.library.as_ref().unwrap().part_document.unwrap();
    let draft = &app.library_editors.parts[&id];
    assert_eq!(draft.package, selection.package);
    assert!(draft.focus_package);
    let Record::Part(part) = draft.session.record() else { panic!() };
    assert_ne!(part.id, selection.resolved.definition.id);
    assert_eq!(app.session.revision(), before);
}

/// Restoring the directory alone cannot authorize a publication from an open editor.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_refresh_blocks_publication_until_reloaded() {
    let (mut app, _temp, id) = fixture();
    let ctx = egui::Context::default();
    let revision = app.library_editors.parts[&id].session.revision();
    app.refresh_test_folder(&ctx, true);
    assert!(app.publish_library_item(&ctx, id, revision, "workshop", false).is_err());
    assert!(!app.library_editors.publisher.busy());
    assert!(app.inspect_library_destinations().as_array().unwrap().is_empty());
    app.refresh_test_folder(&ctx, false);
    app.publish_library_item(&ctx, id, revision, "workshop", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!app.library_editors.parts[&id].dirty());
}

/// An uncertain part can confirm existing bytes, but cannot supply a missing record during a failed refresh.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_refresh_limits_part_recovery_to_confirmation() {
    use crate::library_editors::publishing::{Capture, Request};
    use pcbcraft_engine::authoring::publishing::Publication;
    let (mut app, temp, id) = fixture();
    let ctx = egui::Context::default();
    let root = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&root).unwrap();
    let prepared = app.library_editors.parts[&id].session.prepare(app.session.libraries(), &manifest, 0, false, false).unwrap();
    let record = root.join(prepared.documents().keys().next().unwrap());
    let captured = prepared.reference();
    app.library_editors.publisher.recovery = Some(Request {
        document: id,
        source: "workshop".into(),
        path: root.to_str().unwrap().into(),
        generation: app.session.libraries().generation(),
        prepared: Capture::Part(Arc::new(prepared)),
    });
    app.refresh_test_folder(&ctx, true);
    app.publish_library_item(&ctx, id, 2, "other", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!record.exists());
    assert_eq!(app.library_editors.publisher.unconfirmed(), Some(id));
    // Simulate the original write becoming visible before the next verification.
    pcbcraft_storage::library::publishing::publish(&root, &app.library_editors.publisher.recovery.as_ref().unwrap().prepared).unwrap();
    app.publish_library_item(&ctx, id, 2, "other", false).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.parts[&id].session.published(), Some(captured));
    assert!(app.library_editors.publisher.recovery.is_none());
}
