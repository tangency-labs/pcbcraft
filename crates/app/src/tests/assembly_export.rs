//! The BOM table and its file exports from the Analyze > Reports group of both design
//! workspaces, with or without a board, and the BOM and placement ZIP when a board exists.
use super::{board_views::board_harness, *};
use pcbcraft_engine::{
    BOM, EXPORT_ASSEMBLY,
    board::fabrication::{Archive, Manifest, Output},
    persistence::encode_documents,
};

/// Run an engine or UI command through the live editor dispatcher, as the MCP endpoint does.
pub(super) fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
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
pub(super) fn live_click(h: &mut Harness<'_, PcbApp>, handle: &str) {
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

/// The captured ZIP and its suggested name.
fn captured(h: &Harness<'_, PcbApp>) -> (String, Archive) {
    h.state().fabrication_exports.captured.clone().expect("an archive was handed to the save worker")
}

/// The live MCP export's files, packed the way the engine packs every output ZIP.
fn mcp_archive(h: &mut Harness<'_, PcbApp>) -> Archive {
    variant_archive(h, Value::Null)
}

/// The live MCP export of one variant (null is Base), packed as the BOM tool packs it.
fn variant_archive(h: &mut Harness<'_, PcbApp>, variant: Value) -> Archive {
    export_archive(h, json!({"variant": variant}))
}

/// The live MCP export for `params`, packed as the BOM tool packs it.
fn export_archive(h: &mut Harness<'_, PcbApp>, params: Value) -> Archive {
    let result = command(h, EXPORT_ASSEMBLY, params).unwrap();
    let files: Vec<Output> = result["assembly"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| Output { name: file["name"].as_str().unwrap().into(), contents: file["contents"].as_str().unwrap().into() })
        .collect();
    assert_eq!(files.len(), 3);
    let manifest: Manifest = serde_json::from_value(result["assembly"]["manifest"].clone()).unwrap();
    Archive::with_manifest(&files, &manifest).unwrap()
}

/// The PCB fixture with live control running, as an MCP client sees it.
pub(super) fn live_harness<'a>() -> Harness<'a, PcbApp> {
    let mut h = board_harness();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    h
}

/// BOM in Analyze > Reports opens the BOM table in both the schematic and the PCB workspace; its
/// assembly ZIP holds the same Base files live MCP returns, edits nothing, and leaves the last
/// fabrication export alone.
#[test]
fn bom_exports_the_same_files_from_both_workspaces_and_mcp() {
    let mut h = live_harness();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let expected = mcp_archive(&mut h);

    click_tab(&mut h, "Analyze");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:Reports:"})).unwrap();
    assert!(handles["handles"].as_array().unwrap().iter().any(|item| item["name"] == "toolbar:Reports:BOM" && item["enabled"] == true), "{handles}");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(matches!(h.state().dialog, Dialog::Bom(_)), "{:?}", h.state().dialog);
    assert!(h.state().fabrication_exports.captured.is_none(), "opening the table saves nothing");
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(h.state().message, None);
    let (name, archive) = captured(&h);
    assert!(name.ends_with("-assembly.zip"), "{name}");
    assert_eq!(archive, expected);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.clone().into()))).unwrap();
    h.run();
    assert!(!h.state().fabrication_exports.busy());
    assert!(h.query_by_label("Saved BOM and placement ZIP").is_some());
    assert_eq!(h.state().fabrication_exports.latest(&h.state().session), None, "only fabrication saves feed Manufacturing");
    assert!(matches!(h.state().dialog, Dialog::Bom(_)), "the table stays open after a save starts");
    live_click(&mut h, "dialog:bom:close");

    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(captured(&h).1, expected);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();
    assert!(h.state().file_notice.is_none() && h.state().message.is_none(), "cancellation is quiet");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "exporting edits nothing");
}

/// Run an authored command at the current revision and require it to succeed.
fn edit(h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(command, &params);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
}

/// A board that does not match the schematic refuses the assembly ZIP with the engine's reason
/// and starts no save; the BOM table itself comes from the schematic and still opens.
#[test]
fn bom_refusal_is_shown_without_a_save() {
    let mut h = board_harness();
    edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let component = h.state().session.project().unwrap().symbols()[0].component_id();
    let package = h.state().session.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    edit(
        &mut h,
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
    );
    click_tab(&mut h, "Analyze");
    click(&mut h, crate::assembly_export::BOM_DESCRIPTION);
    assert!(matches!(h.state().dialog, Dialog::Bom(_)), "{:?}", h.state().dialog);
    click(&mut h, "Export assembly ZIP");
    assert!(h.state().fabrication_exports.captured.is_none());
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Update PCB")), "{:?}", h.state().message);
}

/// The project's variants, as the engine holds them.
fn variants(h: &Harness<'_, PcbApp>) -> Vec<pcbcraft_engine::board::assembly::variants::Variant> {
    h.state().session.project().unwrap().assembly_variants().to_vec()
}

/// Replace the text of the Variants table's name box.
fn variant_name(h: &mut Harness<'_, PcbApp>, text: &str) {
    h.get_by_label("Variant name").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Variant name").type_text(text);
    h.run();
}

/// The first component's ID and reference.
fn first_component(h: &Harness<'_, PcbApp>) -> (String, String) {
    let project = h.state().session.project().unwrap();
    let part = project.components().next().unwrap();
    (part.id(), part.reference().to_owned())
}

/// Analyze > Reports > Variants opens a table that creates, renames and deletes a variant and
/// sets a part fitted, not fitted or back to Base, each as one undo step, never editing Base.
#[test]
fn variants_table_creates_renames_populates_and_deletes() {
    let mut h = live_harness();
    let (component, reference) = first_component(&h);
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Variants");
    assert!(matches!(h.state().dialog, Dialog::Variants(_)), "{:?}", h.state().dialog);

    variant_name(&mut h, "Lite");
    click(&mut h, "Create variant");
    assert_eq!(h.state().message, None);
    let created = variants(&h);
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].name, "Lite");
    assert!(created[0].population.is_empty());

    click(&mut h, &reference);
    click(&mut h, "Mark not fitted");
    assert_eq!(variants(&h)[0].population.values().copied().collect::<Vec<_>>(), vec![false]);
    let base = h.state().session.project().unwrap().components().next().unwrap().metadata.attributes.do_not_populate;
    assert!(!base, "a variant never edits Base DNP");
    let inspected = h.state_mut().session.execute(pcbcraft_engine::INSPECT_VARIANTS, &json!({})).unwrap();
    assert_eq!(inspected["variants"][0]["population"][0]["component"], json!(component));

    click(&mut h, "Mark fitted");
    assert_eq!(variants(&h)[0].population.values().copied().collect::<Vec<_>>(), vec![true]);
    click(&mut h, "Follow Base");
    assert!(variants(&h)[0].population.is_empty());

    variant_name(&mut h, "Lite build");
    click(&mut h, "Rename variant");
    assert_eq!(variants(&h)[0].name, "Lite build");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(variants(&h)[0].name, "Lite", "a rename is one undo step");

    click(&mut h, "Delete variant");
    assert!(variants(&h).is_empty());
    live_click(&mut h, "dialog:variants:close");
    assert!(matches!(h.state().dialog, Dialog::None));
}

#[test]
fn variant_matrix_frames_filtered_parts_without_selecting_them() {
    let mut h = board_harness();
    let mut documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    for bytes in documents.values_mut() {
        let mut document: Value = serde_json::from_slice(bytes).unwrap();
        if let Some(footprints) = document["footprints"].as_array_mut() {
            for footprint in footprints {
                footprint["locked"] = json!(true);
            }
            *bytes = serde_json::to_vec(&document).unwrap();
        }
    }
    h.state_mut().session.open_snapshot(pcbcraft_engine::persistence::decode_documents(&documents).unwrap());
    h.run();
    let (component, _) = first_component(&h);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.split_editors(&ctx, true);
    let board = app.views.other_mut().id();
    app.views.switch_workspace(board, crate::Workspace::Board, &app.session);
    h.run();
    for (symbols, footprints, include_locked) in [(true, true, true), (false, true, false), (true, false, true)] {
        let app = h.state_mut();
        app.views.active.filters.symbols = symbols;
        let view = app.views.view_mut(board).unwrap();
        view.filters.footprints = footprints;
        view.filters.include_locked = include_locked;
        view.camera.set_zoom(1024.);
        app.views.reveal_component(&component, &app.session);
        h.run();
        assert_eq!(h.state().views.active.schematic.selection.symbols.contains("symbol-2"), symbols);
        let view = h.state().views.view(board).unwrap();
        assert_eq!(view.board.selection.contains("footprint-3"), footprints && include_locked);
        let layout = h.state().session.project().unwrap().board_view(view.board.target.unwrap()).unwrap();
        let mut target = pcbcraft_engine::board::clipboard::BoardSelection::default();
        target.footprints.insert("footprint-3".to_owned());
        assert!(view.camera.shows(view.camera.board_selection_bounds(layout, &target)));
    }
}

#[test]
fn variant_matrix_inherits_preview_only_when_opening_a_new_sheet() {
    let mut h = board_harness();
    let (first, _) = first_component(&h);
    let id = "00000000-0000-0000-0000-000000000084";
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":id,"name":"Lite"}));
    edit(&mut h, pcbcraft_engine::sheets::CREATE_SHEET, json!({"name":"Power"}));
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"sheet":power.id(),"x_nm":0,"y_nm":0}));
    let app = h.state_mut();
    let drawing = app.session.project().unwrap().for_sheet(power).unwrap();
    let second = drawing.symbols()[0].component_id();
    let main = app.views.active.id();
    app.views.active.schematic.variant_preview = id.into();
    let revision = app.session.revision();
    app.views.reveal_component(&second, &app.session);
    let opened = app.views.active.id();
    assert_ne!(opened, main);
    assert_eq!(app.views.active.schematic.variant_preview, id);

    // Choose Base on Power. Returning to either cached view must restore its own choice.
    app.views.active.schematic.variant_preview.clear();
    app.views.reveal_component(&first, &app.session);
    assert_eq!(app.views.active.id(), main);
    assert_eq!(app.views.active.schematic.variant_preview, id);
    app.views.reveal_component(&second, &app.session);
    assert_eq!(app.views.active.id(), opened);
    assert!(app.views.active.schematic.variant_preview.is_empty());
    assert_eq!(app.session.revision(), revision);
}

/// The canvas cross and DNP tag follow the previewed build, not Base: a variant that fits a part
/// Base leaves off shows none, one that leaves off a part Base fits shows them, and returning to
/// Base restores Base's marks. The focused pane and the pane beside it each follow their own preview.
#[test]
fn do_not_populate_marks_follow_the_previewed_variant() {
    let mut h = live_harness();
    let (component, _) = first_component(&h);
    let ids = [84, 85, 86].map(|n| format!("00000000-0000-0000-0000-{n:012}"));
    let [without, with, follows] = ids.each_ref().map(String::as_str);
    for (id, name, choice) in [(without, "Without", json!(false)), (with, "With", json!(true)), (follows, "Follows", Value::Null)] {
        edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":id,"name":name}));
        if !choice.is_null() {
            edit(&mut h, pcbcraft_engine::SET_VARIANT_POPULATION, json!({"variant":id,"population":{component.as_str():choice}}));
        }
    }
    let ctx = h.ctx.clone();
    h.state_mut().split_editors(&ctx, true);
    h.run();
    let other = h.state_mut().views.other_mut().id();
    let app = h.state_mut();
    app.views.switch_workspace(other, crate::Workspace::Schematic, &app.session);
    h.run();
    // Tags and complete crosses across both panes.
    let marks = |h: &Harness<'_, PcbApp>| {
        let shapes = &h.output().shapes;
        let tags = shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "DNP")).count();
        let diagonals = shapes
            .iter()
            .filter(|s| {
                matches!(&s.shape, egui::Shape::LineSegment { points: [a, b], stroke }
                    if stroke.width == pcbcraft_chrome::theme::SCHEMATIC_DNP_CROSS_STROKE && a.x != b.x && a.y != b.y)
            })
            .count();
        (tags, diagonals)
    };
    let show = |h: &mut Harness<'_, PcbApp>, active: &str, beside: &str| {
        h.state_mut().views.active.schematic.variant_preview = active.into();
        h.state_mut().views.other_mut().schematic.variant_preview = beside.into();
        h.run();
        marks(h)
    };
    assert_eq!(show(&mut h, "", ""), (0, 0), "Base fits the part");
    assert_eq!(show(&mut h, without, ""), (1, 2));
    assert_eq!(show(&mut h, "", without), (1, 2), "the pane beside follows its own preview");
    assert_eq!(show(&mut h, follows, with), (0, 0));
    assert_eq!(show(&mut h, "", ""), (0, 0), "back to Base");

    let part = h.state().session.project().unwrap().components().next().unwrap().clone();
    let symbol = h.state().session.project().unwrap().symbols().iter().find(|s| s.component_id() == component).unwrap().id();
    let mut metadata = part.metadata.clone();
    metadata.attributes.do_not_populate = true;
    edit(&mut h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":part.reference(),"value":part.value(),"metadata":metadata}));
    assert_eq!(show(&mut h, "", ""), (2, 4), "Base leaves the part off in both panes");
    assert_eq!(show(&mut h, with, ""), (1, 2));
    assert_eq!(show(&mut h, "", with), (1, 2));
    assert_eq!(show(&mut h, with, with), (0, 0));
    assert_eq!(show(&mut h, without, follows), (2, 4));
    assert_eq!(show(&mut h, "", ""), (2, 4), "back to Base");
}

#[test]
fn variant_matrix_navigation_and_preview_are_read_only() {
    let mut h = live_harness();
    let (component, reference) = first_component(&h);
    let id = "00000000-0000-0000-0000-000000000084";
    let other = "00000000-0000-0000-0000-000000000085";
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":id,"name":"Lite"}));
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":other,"name":"Full, edition"}));
    edit(&mut h, pcbcraft_engine::SET_VARIANT_POPULATION, json!({"variant":id,"population":{component.as_str():false}}));
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.split_editors(&ctx, true);
    let board = app.views.other_mut().id();
    app.views.switch_workspace(board, crate::Workspace::Board, &app.session);
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let csv = h.state().session.project().unwrap().variant_matrix_csv().unwrap();
    let matrix = command(&mut h, pcbcraft_engine::EXPORT_VARIANT_MATRIX, json!({})).unwrap();
    assert_eq!(matrix["file"], json!({"name":"Variants.csv","encoding":"utf-8","contents":csv}));
    assert!(csv.contains("\"Full, edition\""));
    assert!(csv.contains("Not fitted") && csv.contains("Fitted (Base)"));
    let outputs = |h: &mut Harness<'_, PcbApp>| {
        [Value::Null, json!(id), json!(other)].map(|variant| {
            let bom = h.state().session.export_bom(&json!({"format":"csv","variant":variant})).unwrap();
            (bom.bytes, variant_archive(h, variant))
        })
    };
    let expected = outputs(&mut h);
    assert_ne!(expected[0], expected[1]);
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Variants");
    // At maximum zoom, panning to the footprint center can show only the gap between pads.
    h.state_mut().views.other_mut().camera.set_zoom(1024.);
    click(&mut h, &reference);
    h.run();
    assert!(h.state().views.active.schematic.selection.symbols.contains("symbol-2"));
    let view = h.state().views.view(board).unwrap();
    assert!(view.board.selection.contains("footprint-3"));
    let layout = h.state().session.project().unwrap().board_view(view.board.target.unwrap()).unwrap();
    let selection = crate::board_clipboard::selection_in(&view.board, layout);
    assert!(view.camera.shows(view.camera.board_selection_bounds(layout, &selection)));
    click(&mut h, "Export matrix CSV");
    let (name, bytes) = h.state().fabrication_exports.captured_file.as_ref().unwrap();
    assert_eq!(name, "Variants.csv");
    assert_eq!(bytes.as_slice(), csv.as_bytes());
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();
    live_click(&mut h, "dialog:variants:preview");
    live_click(&mut h, &format!("dialog:variants:preview:{id}"));
    live_click(&mut h, "dialog:variants:close");
    h.run();
    let painted =
        |h: &Harness<'_, PcbApp>, label: &str| h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label));
    assert!(painted(&h, "Variant preview: Lite") && painted(&h, "Not fitted"));
    let schematic = h.state().views.active.id();
    h.state_mut().activate_editor(&ctx, board);
    h.run();
    assert_eq!(h.state().views.active.id(), board);
    assert!(painted(&h, "Variant preview: Lite") && painted(&h, "Not fitted"));
    assert!(h.state().views.active.schematic.variant_preview.is_empty());
    h.state_mut().activate_editor(&ctx, schematic);
    h.state_mut().browser.open = true;
    h.run();
    let browser = h.state().browser.rect();
    assert!(browser.is_positive());
    let badge = h.output().shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(t) if t.galley.text() == "Variant preview: Lite" => Some(egui::Rect::from_min_size(t.pos, t.galley.size()).expand(3.)),
        _ => None,
    });
    assert!(!browser.intersects(badge.unwrap()));
    assert_eq!(outputs(&mut h), expected);
    assert_eq!(h.state().session.project().unwrap().variant_matrix_csv().unwrap(), csv);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(h.state().session.revision(), revision);
    h.state_mut().views.active.schematic.variant_preview.clear();
    h.run();
    assert!(!painted(&h, "Variant preview: Lite") && !painted(&h, "Not fitted"));
    h.state_mut().run("edit.undo", &Value::Null);
    assert!(variants(&h).iter().all(|build| build.population.is_empty()));
}

/// A project with eight builds and thirty more parts, so the Variants matrix has more columns
/// and rows than its dialog shows at once, with the table open from the schematic. Returns the
/// variant IDs in column order.
fn wide_variants_table<'a>() -> (Harness<'a, PcbApp>, Vec<String>) {
    let mut h = live_harness();
    for index in 0..30_i64 {
        edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm": (index % 10 + 2) * 10_000_000, "y_nm": (index / 10 + 2) * 10_000_000}));
    }
    let ids: Vec<String> = (1..=8).map(|index| format!("00000000-0000-0000-0000-0000000001{index:02}")).collect();
    for (index, id) in ids.iter().enumerate() {
        edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant": id, "name": format!("Build {}", index + 1)}));
    }
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Variants");
    (h, ids)
}

/// Where the Variants dialog was drawn in the latest pass.
fn variants_card(h: &Harness<'_, PcbApp>) -> egui::Rect {
    pcbcraft_chrome::shell::dialog_rect(&h.ctx, "variants").expect("the Variants dialog is drawn")
}

/// The sorting heading of a Variants table column.
fn heading(h: &Harness<'_, PcbApp>, label: &str) -> egui::Rect {
    h.get_by_role_and_label(egui::Role::Button, label).rect()
}

/// The state badge beside a Variants table heading: `editing`, `preview` or both.
fn state_badge(h: &Harness<'_, PcbApp>, text: &str) -> egui::Rect {
    h.get_by_role_and_label(egui::Role::Label, text).rect()
}

/// Whether a state badge sits directly after the heading `name`, in that heading's column.
fn beside(badge: egui::Rect, name: egui::Rect) -> bool {
    badge.left() >= name.right() && badge.left() - name.right() < 8. && badge.center().y > name.top() && badge.center().y < name.bottom()
}

/// Whether two rectangles are the same to within a point.
fn near(a: egui::Rect, b: egui::Rect) -> bool {
    (a.min - b.min).abs().max_elem() < 1. && (a.max - b.max).abs().max_elem() < 1.
}

/// Press at `from`, move by `by` with one frame per pointer move, as a real drag gives, and
/// release there.
fn drag_by(h: &mut Harness<'_, PcbApp>, from: egui::Pos2, by: egui::Vec2) {
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    for step in 1..=8 {
        h.hover_at(from + by * (step as f32 / 8.));
        h.step();
    }
    h.drop_at(from + by);
    h.run();
}

/// Dragging the right, bottom or left edge of the Variants dialog, or a bottom corner, resizes
/// it while the opposite edge stays where it was, and the table takes the whole size change:
/// the controls under it stay inside the dialog.
#[test]
fn variants_dialog_resizes_from_its_edges_and_gives_the_room_to_the_table() {
    let (mut h, _) = wide_variants_table();
    let rows = |h: &Harness<'_, PcbApp>| h.get_by_label("Export matrix CSV").rect().top() - heading(h, "Reference").bottom();
    let (open, open_rows) = (variants_card(&h), rows(&h));

    drag_by(&mut h, open.right_bottom() - egui::vec2(1., 1.), egui::vec2(-160., -120.));
    let small = variants_card(&h);
    assert!((small.size() - (open.size() - egui::vec2(160., 120.))).abs().max_elem() < 2., "{open:?} {small:?}");
    assert!((small.left_top() - open.left_top()).abs().max_elem() < 2., "the opposite corner stays: {open:?} {small:?}");
    assert!((open_rows - rows(&h) - 120.).abs() < 2., "the table gives up the height: {open_rows} {}", rows(&h));

    drag_by(&mut h, egui::pos2(small.left(), small.center().y), egui::vec2(-90., 0.));
    let wide = variants_card(&h);
    assert!((wide.width() - small.width() - 90.).abs() < 2. && (wide.right() - small.right()).abs() < 2., "{small:?} {wide:?}");

    drag_by(&mut h, egui::pos2(wide.center().x, wide.bottom()), egui::vec2(0., 70.));
    let tall = variants_card(&h);
    assert!((tall.height() - wide.height() - 70.).abs() < 2. && (tall.top() - wide.top()).abs() < 2., "{wide:?} {tall:?}");
    assert!((rows(&h) - (open_rows - 50.)).abs() < 2., "the table takes the added height: {open_rows} {}", rows(&h));
    for label in ["Mark fitted", "Export matrix CSV"] {
        assert!(tall.contains_rect(h.get_by_label(label).rect()), "{label} stays inside the dialog");
    }
    assert!(h.ctx.content_rect().contains_rect(tall));
    assert!(h.state().message.is_none());
}

/// With more rows and builds than fit, the headings stay above the scrolling rows, Reference
/// stays at the left edge, and choosing the variant to edit brings its column into view.
#[test]
fn variants_table_keeps_headings_reference_and_the_edited_build_in_view() {
    let (mut h, ids) = wide_variants_table();
    let first = first_component(&h).1;
    let reference = heading(&h, "Reference");
    let row = h.get_by_label(&first).rect();
    h.hover_at(reference.center_bottom() + egui::vec2(0., 60.));
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0., -12.),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    h.run();
    assert!(h.query_by_label(&first).is_none_or(|node| node.rect().top() < row.top()), "the rows scroll");
    assert!(near(heading(&h, "Reference"), reference), "the headings stay while the rows scroll: {reference:?} {:?}", heading(&h, "Reference"));

    let choose = |h: &mut Harness<'_, PcbApp>, id: &str| {
        live_click(h, "dialog:variants:variant");
        live_click(h, &format!("dialog:variants:variant:{id}"));
    };
    choose(&mut h, &ids[7]);
    let card = variants_card(&h);
    let (pinned, chosen, badge) = (heading(&h, "Reference"), heading(&h, "Build 8"), state_badge(&h, "editing"));
    assert!(near(pinned, reference), "Reference stays at the left edge: {reference:?} {pinned:?}");
    assert!(beside(badge, chosen), "the badge is on the edited build: {chosen:?} {badge:?}");
    assert!(
        chosen.left() >= pinned.right() && badge.right() <= card.right(),
        "the edited build is in view: {pinned:?} {chosen:?} {badge:?} {card:?}"
    );
    choose(&mut h, &ids[0]);
    let (pinned, chosen, badge) = (heading(&h, "Reference"), heading(&h, "Build 1"), state_badge(&h, "editing"));
    assert!(near(pinned, reference), "{reference:?} {pinned:?}");
    assert!(beside(badge, chosen), "{chosen:?} {badge:?}");
    assert!(chosen.left() >= pinned.right() && badge.right() <= card.right(), "{pinned:?} {chosen:?} {badge:?} {card:?}");
}

/// Widening the dialog until every column fits shows them all again: the table does not stay
/// scrolled to the build that was brought into view while the dialog was narrower.
#[test]
fn variants_table_shows_every_column_once_the_dialog_is_wide_enough() {
    let mut h = live_harness();
    let (lite, full) = ("00000000-0000-0000-0000-000000000084", "00000000-0000-0000-0000-000000000085");
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":lite,"name":"Lite"}));
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":full,"name":"Full"}));
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Variants");
    live_click(&mut h, "dialog:variants:variant");
    live_click(&mut h, &format!("dialog:variants:variant:{full}"));
    assert!(heading(&h, "Value").left() < heading(&h, "Reference").right(), "five columns need more than the opening width");

    let card = variants_card(&h);
    drag_by(&mut h, egui::pos2(card.right(), card.center().y), egui::vec2(260., 0.));
    let card = variants_card(&h);
    let headings = ["Reference", "Value", "Base", "Lite", "Full"].map(|label| heading(&h, label));
    for pair in headings.windows(2) {
        assert!(pair[0].right() <= pair[1].left() + 1., "every column has its own place: {headings:?}");
    }
    let badge = state_badge(&h, "editing");
    assert!(beside(badge, headings[4]), "{headings:?} {badge:?}");
    assert!(headings[0].left() >= card.left() && badge.right() <= card.right(), "{headings:?} {badge:?} {card:?}");
}

/// A build's state is a badge beside its heading, never part of its name: a build whose name
/// ends like a state keeps a heading of its own beside the build that is being edited.
#[test]
fn variants_headings_keep_a_build_name_apart_from_its_editing_state() {
    let mut h = live_harness();
    let (lite, twin) = ("00000000-0000-0000-0000-000000000084", "00000000-0000-0000-0000-000000000085");
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":lite,"name":"Lite"}));
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":twin,"name":"Lite (editing)"}));
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Variants");
    // Lite is the first variant, so it is the one the dialog opens on for editing.
    let headings = |h: &Harness<'_, PcbApp>, label: &str| h.query_all_by_role_and_label(egui::Role::Button, label).count();
    assert_eq!((headings(&h, "Lite"), headings(&h, "Lite (editing)")), (1, 1), "each build keeps the heading of its own name");
    assert!(beside(state_badge(&h, "editing"), heading(&h, "Lite")), "the badge is in the column of the build being edited");
    assert!(state_badge(&h, "editing").right() <= heading(&h, "Lite (editing)").left() + 1., "and not in the other build's column");
}

/// Choosing the variant to edit brings its whole heading into view, state badge included, also
/// when the badge makes that column wider than it was before the choice.
#[test]
fn variants_table_brings_the_edited_heading_into_view_with_its_state_badge() {
    let mut h = live_harness();
    let ids: Vec<String> = (1..=8).map(|index| format!("00000000-0000-0000-0000-0000000002{index:02}")).collect();
    for (index, id) in ids.iter().enumerate() {
        let name = if index == 0 { "A".to_owned() } else { format!("Build with a long name {}", index + 1) };
        edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant": id, "name": name}));
    }
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Variants");
    live_click(&mut h, "dialog:variants:variant");
    live_click(&mut h, &format!("dialog:variants:variant:{}", ids[7]));
    let card = variants_card(&h);
    let (pinned, chosen, badge) = (heading(&h, "Reference"), heading(&h, "Build with a long name 8"), state_badge(&h, "editing"));
    assert!(beside(badge, chosen), "{chosen:?} {badge:?}");
    // The dialog body has a margin of 16 points and the table frame one of 12 inside it.
    assert!(
        chosen.left() >= pinned.right() && badge.right() <= card.right() - 28.,
        "the heading and its badge are in view: {pinned:?} {chosen:?} {badge:?} {card:?}"
    );
}

/// The variant to edit and the schematic preview are two named choices with their own live
/// targets, and the table puts a state badge on the column each one names. Changing either leaves the project,
/// every export and the BOM table's own build and placement choices as they were, and an edit
/// goes to the variant being edited, not the previewed one.
#[test]
fn variants_edit_and_preview_choices_are_separate_and_leave_export_choices_alone() {
    let mut h = live_harness();
    let (component, reference) = first_component(&h);
    let (lite, full) = ("00000000-0000-0000-0000-000000000084", "00000000-0000-0000-0000-000000000085");
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":lite,"name":"Lite"}));
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":full,"name":"Full"}));
    edit(&mut h, pcbcraft_engine::SET_VARIANT_POPULATION, json!({"variant":lite,"population":{component.as_str():false}}));
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:build");
    live_click(&mut h, &format!("dialog:bom:build:{lite}"));
    live_click(&mut h, "dialog:bom:close");
    // What neither choice may change: the BOM table's own choices and the project. With no
    // dialog open, live MCP also exports every build's BOM and placement ZIP.
    let choices = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        (format!("{:?}", app.bom_table), app.session.revision(), encode_documents(app.session.snapshot().unwrap()).unwrap())
    };
    let outputs = |h: &mut Harness<'_, PcbApp>| {
        [Value::Null, json!(lite), json!(full)].map(|variant| {
            let bom = h.state().session.export_bom(&json!({"format":"csv","variant":variant})).unwrap();
            (bom.bytes, variant_archive(h, variant))
        })
    };
    let before = (choices(&h), outputs(&mut h));

    live_click(&mut h, "toolbar:Reports:Variants");
    for label in ["Edit variant", "Preview on schematic"] {
        assert!(h.query_all_by_label(label).next().is_some(), "{label}");
    }
    live_click(&mut h, "dialog:variants:variant");
    live_click(&mut h, &format!("dialog:variants:variant:{full}"));
    assert!(h.state().views.active.schematic.variant_preview.is_empty(), "choosing the variant to edit leaves the preview on Base");
    live_click(&mut h, "dialog:variants:preview");
    live_click(&mut h, &format!("dialog:variants:preview:{lite}"));
    assert_eq!(h.state().views.active.schematic.variant_preview, lite);
    assert!(beside(state_badge(&h, "editing"), heading(&h, "Full")), "the edited build has the editing badge");
    assert!(beside(state_badge(&h, "preview"), heading(&h, "Lite")), "the previewed build has the preview badge");
    assert_eq!(choices(&h), before.0);

    click(&mut h, &reference);
    click(&mut h, "Mark not fitted");
    let edited = variants(&h);
    assert_eq!(edited[1].population.values().copied().collect::<Vec<_>>(), vec![false], "the edit goes to the variant being edited");
    assert_eq!(edited[0].population.len(), 1, "the previewed variant keeps its own choices");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    live_click(&mut h, "dialog:variants:close");
    // The edit and its undo moved the revision on; the choices, documents and files are as before.
    let ((bom_choices, _, documents), files) = before;
    let after = choices(&h);
    assert_eq!((after.0, after.2, outputs(&mut h)), (bom_choices, documents, files));
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:assembly");
    assert!(captured(&h).0.ends_with("-Lite-assembly.zip"), "the BOM table keeps its build");
}

/// The BOM table's Build choice is Base by default, else the chosen variant, whose assembly ZIP
/// holds the same files live MCP returns for it.
#[test]
fn bom_export_picks_base_or_a_variant() {
    let mut h = live_harness();
    let (component, _) = first_component(&h);
    let base = mcp_archive(&mut h);
    let id = "00000000-0000-0000-0000-000000000084";
    for (id_, params) in [
        (pcbcraft_engine::CREATE_VARIANT, json!({"variant":id,"name":"Lite"})),
        (pcbcraft_engine::SET_VARIANT_POPULATION, json!({"variant":id,"population":{component.as_str():false}})),
    ] {
        let mut params = params;
        params["expected_revision"] = json!(h.state().session.revision());
        command(&mut h, id_, params).unwrap();
    }
    let lite = variant_archive(&mut h, json!(id));
    assert_ne!(lite, base);

    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:assembly");
    let (name, archive) = captured(&h);
    assert!(name.ends_with("-assembly.zip") && !name.contains("Lite"), "{name}");
    assert_eq!(archive, base);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    live_click(&mut h, "dialog:bom:build");
    live_click(&mut h, &format!("dialog:bom:build:{id}"));
    live_click(&mut h, "dialog:bom:assembly");
    let (name, archive) = captured(&h);
    assert!(name.ends_with("-Lite-assembly.zip"), "{name}");
    assert_eq!(archive, lite);
}

#[test]
fn bom_export_requires_explicit_base_after_variant_deletion() {
    let mut h = live_harness();
    let base = mcp_archive(&mut h);
    let id = "00000000-0000-0000-0000-000000000084";
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":id,"name":"Lite"}));
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:build");
    live_click(&mut h, &format!("dialog:bom:build:{id}"));
    edit(&mut h, pcbcraft_engine::DELETE_VARIANT, json!({"variant":id}));
    h.run();

    assert!(matches!(&h.state().dialog, Dialog::Bom(table) if table.placement_preview_csv.is_empty()));
    live_click(&mut h, "dialog:bom:assembly");
    assert!(h.state().fabrication_exports.captured.is_none());
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains(id)), "{:?}", h.state().message);
    h.state_mut().message = None;
    live_click(&mut h, "dialog:bom:build");
    live_click(&mut h, "dialog:bom:build:");
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(captured(&h).1, base);
}

/// A choice for a deleted part blocks that variant's BOM with the engine's refusal; the table
/// names it and clears it in one step, after which the variant exports again.
#[test]
fn a_removed_part_is_reported_and_cleared_in_the_variants_table() {
    let mut h = live_harness();
    let (component, _) = first_component(&h);
    let id = "00000000-0000-0000-0000-000000000084";
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":id,"name":"Lite"}));
    edit(&mut h, pcbcraft_engine::SET_VARIANT_POPULATION, json!({"variant":id,"population":{component.as_str():false}}));
    let symbols: Vec<String> = h.state().session.project().unwrap().symbols().iter().map(|symbol| symbol.id().to_string()).collect();
    for symbol in symbols {
        edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":symbol}));
    }

    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:build");
    live_click(&mut h, &format!("dialog:bom:build:{id}"));
    assert!(h.query_by_label_contains(&component).is_some(), "the table shows the engine's refusal");
    live_click(&mut h, "dialog:bom:assembly");
    assert!(h.state().fabrication_exports.captured.is_none());
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains(&component)), "{:?}", h.state().message);
    h.state_mut().message = None;
    live_click(&mut h, "dialog:bom:close");

    live_click(&mut h, "toolbar:Reports:Variants");
    assert!(h.query_by_label_contains(&format!("Choices for removed parts: {component}")).is_some());
    click(&mut h, "Clear removed parts");
    assert!(variants(&h)[0].population.is_empty());
    assert!(h.state_mut().session.execute(EXPORT_ASSEMBLY, &json!({"variant":id})).is_ok());
}

/// A field override for a deleted part, with no fitted choice, is named apart from stale choices:
/// the table offers no Clear removed parts for it and points to the engine command that clears
/// it, after which the variant exports again.
#[test]
fn a_removed_part_override_points_to_its_clear_command() {
    let mut h = live_harness();
    let (component, _) = first_component(&h);
    let id = "00000000-0000-0000-0000-000000000085";
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":id,"name":"Lite"}));
    edit(&mut h, pcbcraft_engine::SET_VARIANT_OVERRIDES, json!({"variant":id,"overrides":{component.as_str():{"description":"Lite build"}}}));
    let symbols: Vec<String> = h.state().session.project().unwrap().symbols().iter().map(|symbol| symbol.id().to_string()).collect();
    for symbol in symbols {
        edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":symbol}));
    }

    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Variants");
    let label = format!("Field overrides or substituted parts for removed parts: {component}");
    assert!(h.query_by_label_contains(&label).is_some());
    assert!(h.query_by_label_contains(pcbcraft_engine::SET_VARIANT_OVERRIDES).is_some());
    assert!(h.query_by_label_contains("Choices for removed parts").is_none());
    assert!(h.query_by_label("Clear removed parts").is_none(), "the button clears fitted choices only");
    assert!(h.state_mut().session.execute(EXPORT_ASSEMBLY, &json!({"variant":id})).is_err());
    edit(&mut h, pcbcraft_engine::SET_VARIANT_OVERRIDES, json!({"variant":id,"overrides":{component.as_str():null}}));
    assert!(variants(&h)[0].overrides.is_empty());
    assert!(h.state_mut().session.execute(EXPORT_ASSEMBLY, &json!({"variant":id})).is_ok());
}

/// A project with only a schematic: R1 and R2 valued 10k, R3 valued 4k7, no board.
fn schematic_harness<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    h.state_mut().start_new_project_in(Workspace::Schematic);
    h.state_mut().browser.open = false;
    for (x, value) in [(0, "10k"), (20, "10k"), (40, "4k7")] {
        edit(&mut h, pcbcraft_engine::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x * 1_000_000,"y_nm":0}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        edit(&mut h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"value":value}));
    }
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    h
}

/// With no board, BOM opens the table from the schematic: per part, then grouped; a variant
/// made in the Variants table marks its part DNP once picked as the build; the chosen format is
/// saved with the engine's bytes, and the assembly ZIP stays disabled.
#[test]
fn bom_table_works_from_the_schematic_alone() {
    let mut h = schematic_harness();
    assert!(h.state().session.project().unwrap().board_target().is_none());
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(matches!(h.state().dialog, Dialog::Bom(_)), "{:?}", h.state().dialog);
    assert!(h.query_by_label("R1").is_some() && h.query_by_label("R3").is_some());
    assert!(h.query_by_label("3 rows · 3 parts").is_some());
    assert!(h.get_by_label("Export assembly ZIP").accesskit_node().is_disabled(), "the ZIP needs a board");

    live_click(&mut h, "dialog:bom:rows");
    live_click(&mut h, "dialog:bom:rows:grouped");
    assert!(h.query_by_label("R1,R2").is_some(), "equal parts share a grouped row");
    live_click(&mut h, "dialog:bom:close");

    live_click(&mut h, "toolbar:Reports:Variants");
    variant_name(&mut h, "Lite");
    click(&mut h, "Create variant");
    click(&mut h, "R2");
    click(&mut h, "Mark not fitted");
    assert_eq!(h.state().message, None);
    live_click(&mut h, "dialog:variants:close");
    let lite = variants(&h)[0].id.to_string();

    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:rows");
    live_click(&mut h, "dialog:bom:rows:parts");
    live_click(&mut h, "dialog:bom:build");
    live_click(&mut h, &format!("dialog:bom:build:{lite}"));
    assert_eq!(h.query_all_by_label("DNP").count(), 2, "the DNP header and R2's cell");
    let shown = h.state_mut().session.execute(BOM, &json!({"variant":lite})).unwrap();
    assert_eq!(shown["rows"][1][7], "DNP");

    live_click(&mut h, "dialog:bom:format");
    live_click(&mut h, "dialog:bom:format:xlsx");
    live_click(&mut h, "dialog:bom:export");
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().expect("a file was handed to the save worker");
    let expected = h.state().session.export_bom(&json!({"format":"xlsx","variant":lite})).unwrap();
    assert_eq!((name.as_str(), &bytes), (expected.name.as_str(), &expected.bytes));
    assert!(name.ends_with("-Lite-BOM.xlsx"), "{name}");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.clone().into()))).unwrap();
    h.run();
    assert!(h.query_by_label("Saved BOM file").is_some());
}

/// Every BOM column, DNP last, fits inside the dialog with the acceptance part's fields
/// (manufacturer, MPN, datasheet, description and three custom fields): no heading runs past
/// the dialog's content edge, where the table frame clips it.
#[test]
fn bom_table_columns_fit_the_dialog() {
    let mut h = schematic_harness();
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    let field = |name: &str, value: &str| json!({"name": name, "value": value});
    let fields = json!({
        "manufacturer": field("Manufacturer", "Acme Resistors"),
        "manufacturer_part_number": field("Manufacturer part number", "ACME-RC0603-10K"),
        "datasheet": field("Datasheet", "https://example.com/acme-rc0603.pdf"),
        "description": field("Description", "Resistor 10k 1% 0603 thick film"),
        "0b6f6a0e-1c1d-4d55-9a51-5f7c2a000001": field("LCSC", "C99999"),
        "0b6f6a0e-1c1d-4d55-9a51-5f7c2a000002": field("PPN", "PPN-000123"),
        "0b6f6a0e-1c1d-4d55-9a51-5f7c2a000003": field("Technology", "thick-film"),
    });
    let attributes = json!({"do_not_populate":false,"exclude_from_bom":false,"exclude_from_board":false,"exclude_from_simulation":false,"exclude_from_position_files":false});
    edit(&mut h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"metadata":{"fields":fields,"attributes":attributes}}));
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    let content = h.get_by_label("Rows").rect();
    for heading in ["Manufacturer", "MPN", "LCSC", "PPN", "Technology", "DNP"] {
        let rect = h.get_by_role_and_label(egui::accesskit::Role::Button, heading).rect();
        assert!(rect.right() <= content.right(), "the {heading} heading ends at {} past the content edge {}", rect.right(), content.right());
    }
}

/// Reopening the table remembers a missing build, but a new project starts on Base.
#[test]
fn bom_table_remembers_its_choices_when_reopened() {
    let mut h = schematic_harness();
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Variants");
    variant_name(&mut h, "Lite");
    click(&mut h, "Create variant");
    live_click(&mut h, "dialog:variants:close");
    let lite = variants(&h)[0].id.to_string();

    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:build");
    live_click(&mut h, &format!("dialog:bom:build:{lite}"));
    live_click(&mut h, "dialog:bom:rows");
    live_click(&mut h, "dialog:bom:rows:grouped");
    live_click(&mut h, "dialog:bom:format");
    live_click(&mut h, "dialog:bom:format:xlsx");
    live_click(&mut h, "dialog:bom:close");
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);

    let choice = |h: &Harness<'_, PcbApp>, label: &str| h.get_by_role_and_label(egui::accesskit::Role::ComboBox, label).value();
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(choice(&h, "Rows").as_deref(), Some("Grouped"));
    assert!(h.query_by_label("R1,R2").is_some(), "the rows stay grouped");
    assert_eq!(choice(&h, "Format").as_deref(), Some("Excel (XLSX)"));
    assert_eq!(choice(&h, "Build").as_deref(), Some("Lite"));
    live_click(&mut h, "dialog:bom:close");

    edit(&mut h, pcbcraft_engine::DELETE_VARIANT, json!({"variant":lite}));
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(choice(&h, "Build").as_deref(), Some("Missing variant"));
    assert_eq!((choice(&h, "Rows").as_deref(), choice(&h, "Format").as_deref()), (Some("Grouped"), Some("Excel (XLSX)")));
    live_click(&mut h, "dialog:bom:close");

    h.state_mut().run("project.new", &json!({}));
    assert_eq!(h.state().message, None);
    h.run();
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(choice(&h, "Build").as_deref(), Some("Base"));
}

/// Compare lists what changed since another build in place of the BOM: a part left out and a
/// changed value are two rows, the export holds the same list, and choosing Nothing brings
/// the BOM back.
#[test]
fn bom_table_compares_two_builds() {
    let mut h = schematic_harness();
    let parts: Vec<_> = h.state().session.project().unwrap().components().map(|part| part.id()).collect();
    let lite = "00000000-0000-4000-8000-000000001415";
    edit(&mut h, pcbcraft_engine::CREATE_VARIANT, json!({"variant":lite,"name":"Lite"}));
    edit(&mut h, pcbcraft_engine::SET_VARIANT_POPULATION, json!({"variant":lite,"population":{parts[1].as_str():false}}));
    edit(&mut h, pcbcraft_engine::SET_VARIANT_OVERRIDES, json!({"variant":lite,"overrides":{parts[2].as_str():{"value":"5k1"}}}));
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:build");
    live_click(&mut h, &format!("dialog:bom:build:{lite}"));
    live_click(&mut h, "dialog:bom:compare");
    let options = command(&mut h, "ui.handles", json!({"window":0,"prefix":"dialog:bom:compare:"})).unwrap();
    let names: Vec<_> = options["handles"].as_array().unwrap().iter().map(|item| item["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["dialog:bom:compare:none", "dialog:bom:compare:base", "dialog:bom:compare:file"], "the build isn't compared with itself");
    live_click(&mut h, "dialog:bom:compare:base");
    assert!(h.query_by_label("2 differences").is_some());
    assert!(h.query_by_label("Quantity changed").is_some() && h.query_by_label("Removed R2").is_some());
    assert!(h.query_by_label("Part changed").is_some());
    assert!(h.query_by_label("Rows").is_none(), "a comparison has one row form");

    live_click(&mut h, "dialog:bom:export");
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().expect("a file was handed to the save worker");
    let expected = h.state().session.export_bom_changes(&json!({"format":"csv","variant":lite})).unwrap();
    assert_eq!((name.as_str(), &bytes), (expected.name.as_str(), &expected.bytes));
    assert!(name.ends_with("-Lite-BOM_Changes.csv"), "{name}");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    edit(&mut h, pcbcraft_engine::SET_VARIANT_OVERRIDES, json!({"variant":lite,"overrides":{parts[2].as_str():null}}));
    assert!(h.query_by_label("1 difference").is_some(), "an edit refreshes the open comparison");
    live_click(&mut h, "dialog:bom:compare");
    live_click(&mut h, "dialog:bom:compare:none");
    assert!(h.query_by_label("3 rows · 3 parts").is_some());
}

/// A BOM saved earlier is the other side once its file is read; nothing is compared before that,
/// a file that isn't a BOM says why, and opening another project forgets the file.
#[test]
fn bom_table_compares_with_a_saved_file() {
    let mut h = schematic_harness();
    let saved = h.state().session.export_bom(&json!({"format":"csv"})).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(&saved.name);
    std::fs::write(&path, &saved.bytes).unwrap();
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:compare");
    live_click(&mut h, "dialog:bom:compare:file");
    assert!(h.query_by_label("No file chosen").is_some());
    assert!(h.get_by_label("Export file").accesskit_node().is_disabled());

    h.state_mut().bom_file = Some(crate::assembly_export::FileJob::ready(&h.state().session, crate::assembly_export::read_bom_file(&path)));
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label(&saved.name).is_some());
    assert!(h.query_all_by_label("No differences").next().is_some());
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    edit(&mut h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"value":"22k"}));
    assert!(h.query_by_label("No differences").is_none(), "the changed value is listed");
    assert!(h.query_by_label("What changed").is_some());
    assert!(h.query_by_label("Manufacturer").is_none(), "a column without any text is left out");

    std::fs::write(&path, "Part,Count\nR1,1\n").unwrap();
    h.state_mut().bom_file = Some(crate::assembly_export::FileJob::ready(&h.state().session, crate::assembly_export::read_bom_file(&path)));
    h.run();
    assert!(h.query_by_label_contains("It has no Reference column").is_some());

    let refused = crate::assembly_export::read_bom_file(directory.path());
    let error = refused.clone().unwrap_err();
    h.state_mut().bom_file = Some(crate::assembly_export::FileJob::ready(&h.state().session, refused.clone()));
    h.run();
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label_contains(&error).is_some(), "the reason is shown beside the file");
    assert!(h.query_by_label(&saved.name).is_some(), "the file chosen before stays");
    std::fs::write(&path, &saved.bytes).unwrap();
    h.state_mut().bom_file = Some(crate::assembly_export::FileJob::ready(&h.state().session, crate::assembly_export::read_bom_file(&path)));
    h.run();
    assert!(h.query_by_label_contains(&error).is_none(), "the next file clears it");

    let late = crate::assembly_export::FileJob::ready(&h.state().session, refused);
    live_click(&mut h, "dialog:bom:close");
    h.state_mut().run("project.new", &json!({}));
    assert_eq!(h.state().message, None);
    h.state_mut().bom_file = Some(late);
    h.run();
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(h.query_by_label("No file chosen").is_some(), "the file belonged to the other project");
    assert!(h.query_by_label_contains(&error).is_none(), "so did the chooser's error");
}

fn bottom_profile_fixture<'a>() -> (Harness<'a, PcbApp>, &'static str) {
    let mut h = live_harness();
    let footprint = h.state().session.project().and_then(|project| project.boards().next()).and_then(|board| board.footprints().next()).unwrap().id;
    edit(&mut h, pcbcraft_engine::SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":5_000_000,"y_nm":0,"rotation":0,"side":"back"}));
    let id = "00000000-0000-0000-0000-000000001109";
    let content = json!({"revision":1,"name":"Bottom view","provenance":{"kind":"authored"},"bottom_side":"viewed_from_bottom"});
    edit(&mut h, pcbcraft_engine::SET_ASSEMBLY_PROFILE, json!({"profile":id,"content":content}));
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let mut params = json!({"board":board,"expected_revision":h.state().session.revision(),"profile":id,"revision":1});
    let preview = command(&mut h, pcbcraft_engine::PREVIEW_ASSEMBLY_PROFILE, params.clone()).unwrap();
    params["acceptance"] = preview["acceptance"].clone();
    command(&mut h, pcbcraft_engine::ADOPT_ASSEMBLY_PROFILE, params).unwrap();
    (h, id)
}

/// The BOM table's Profile choice offers the board's adopted assembly profiles; picking one
/// exports the ZIP whose placement file live MCP returns for that `assembly_profile`, and the
/// default None keeps the generic rows.
#[test]
fn bom_export_applies_the_chosen_assembly_profile() {
    let (mut h, id) = bottom_profile_fixture();
    let generic = mcp_archive(&mut h);
    let corrected = export_archive(&mut h, json!({"assembly_profile":id}));
    assert_ne!(corrected, generic, "the bottom part is read from below");

    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(captured(&h).1, generic, "None is the default");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    live_click(&mut h, "dialog:bom:profile");
    live_click(&mut h, &format!("dialog:bom:profile:{id}"));
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Profile").value().as_deref(), Some("Bottom view (revision 1)"));
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(h.state().message, None);
    assert_eq!(captured(&h).1, corrected);
}

#[test]
fn bom_recipe_switches_reset_overrides_and_label_the_profile_used_by_preview_and_zip() {
    let (mut h, profile) = bottom_profile_fixture();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let saved = "00000000-0000-0000-0000-000000001273";
    let plain = "00000000-0000-0000-0000-000000001274";
    let stale = "00000000-0000-0000-0000-000000001275";
    for (id, name, revision) in [(saved, "bottom", 1), (plain, "plain", 0), (stale, "stale", 2)] {
        let mut content = json!({"name":name,"board":board,"units":"mm","file_stem":name,"gerber_layers":[],"drill":true});
        if revision != 0 {
            content["assembly_profile"] = json!({"profile":profile,"revision":revision});
        }
        edit(&mut h, pcbcraft_engine::SET_OUTPUT_RECIPE, json!({"recipe":id,"content":content}));
    }
    let generic = command(&mut h, EXPORT_ASSEMBLY, json!({})).unwrap();
    let corrected = command(&mut h, EXPORT_ASSEMBLY, json!({"assembly_profile":profile})).unwrap();
    let generic = &generic["assembly"]["placement_preview"]["contents"];
    let corrected = &corrected["assembly"]["placement_preview"]["contents"];
    assert_ne!(generic, corrected);
    let expected = export_archive(&mut h, json!({"recipe":saved}));
    let plain_archive = export_archive(&mut h, json!({"recipe":plain}));
    let generic_archive = export_archive(&mut h, json!({}));
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    let select = |h: &mut Harness<'_, PcbApp>, field: &str, id: &str| {
        live_click(h, &format!("dialog:bom:{field}"));
        live_click(h, &format!("dialog:bom:{field}:{id}"));
    };
    let check = |h: &Harness<'_, PcbApp>, label: &str, contents: &Value| {
        assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Profile").value().as_deref(), Some(label));
        let Dialog::Bom(table) = &h.state().dialog else { panic!("expected BOM dialog") };
        assert_eq!(table.placement_preview_csv, contents.as_str().unwrap());
    };
    select(&mut h, "recipe", saved);
    select(&mut h, "profile", profile);
    select(&mut h, "profile", "");
    check(&h, "Recipe default (Bottom view, revision 1)", corrected);
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(captured(&h).1, expected);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();
    for (next, archive) in [(plain, plain_archive), ("", generic_archive)] {
        select(&mut h, "profile", profile);
        select(&mut h, "recipe", next);
        check(&h, "None (generic rows)", generic);
        live_click(&mut h, "dialog:bom:assembly");
        assert_eq!(captured(&h).1, archive);
        h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
        h.run();
        select(&mut h, "recipe", saved);
    }
    select(&mut h, "profile", profile);
    select(&mut h, "recipe", stale);
    assert!(h.query_by_label_contains("not adopted by this board").is_some());
    select(&mut h, "profile", profile);
    edit(&mut h, pcbcraft_engine::SET_OUTPUT_RECIPE, json!({"recipe":stale,"content":null}));
    // The deleted recipe stays chosen with its override and refuses the preview until None.
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Recipe").value().as_deref(), Some("Missing recipe"));
    check(&h, "Bottom view (revision 1)", &json!(""));
    assert!(h.query_by_label_contains(&format!("Output recipe {stale} was not found for this board.")).is_some());
    select(&mut h, "recipe", "");
    check(&h, "None (generic rows)", generic);
}

/// A recipe deleted while chosen, with the table closed or open, stays chosen as Missing recipe:
/// the preview and ZIP show the engine's refusal and Save to recipe is hidden until None or
/// another recipe is chosen explicitly. A new project does not inherit the missing choice.
#[test]
fn bom_export_requires_an_explicit_recipe_after_recipe_deletion() {
    let mut h = live_harness();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let id = "00000000-0000-0000-0000-000000001277";
    let content = json!({
        "name":"layout","board":board,"units":"mm","file_stem":"layout","gerber_layers":[],"drill":true,
        "placement_columns":[{"field":"reference","title":"Part"},{"field":"side","title":"Layer"}]
    });
    edit(&mut h, pcbcraft_engine::SET_OUTPUT_RECIPE, json!({"recipe":id,"content":content}));
    let preview = |h: &Harness<'_, PcbApp>| {
        let Dialog::Bom(table) = &h.state().dialog else { panic!("expected BOM dialog") };
        table.placement_preview_csv.clone()
    };
    let recipe = |h: &Harness<'_, PcbApp>| h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Recipe").value();
    // Live MCP exports are refused while the dialog is open, so take the no-recipe ones first.
    let generic = command(&mut h, EXPORT_ASSEMBLY, json!({"dry_run":true})).unwrap();
    let base = mcp_archive(&mut h);
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:recipe");
    live_click(&mut h, &format!("dialog:bom:recipe:{id}"));
    assert!(preview(&h).starts_with("Part,Layer\r\n"));
    assert!(h.query_by_label("Save to recipe").is_some());
    live_click(&mut h, "dialog:bom:close");

    edit(&mut h, pcbcraft_engine::SET_OUTPUT_RECIPE, json!({"recipe":id,"content":null}));
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(recipe(&h).as_deref(), Some("Missing recipe"));
    assert_eq!(preview(&h), "");
    let refusal = format!("Output recipe {id} was not found for this board.");
    assert!(h.query_by_label_contains(&refusal).is_some(), "the preview shows the engine's refusal");
    assert!(h.query_by_label("Save to recipe").is_none());
    live_click(&mut h, "dialog:bom:assembly");
    assert!(h.state().fabrication_exports.captured.is_none());
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains(&refusal)), "{:?}", h.state().message);
    h.state_mut().message = None;
    live_click(&mut h, "dialog:bom:close");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(recipe(&h).as_deref(), Some("Missing recipe"), "reopening keeps the missing choice");
    live_click(&mut h, "dialog:bom:recipe");
    live_click(&mut h, "dialog:bom:recipe:");
    assert_eq!(recipe(&h).as_deref(), Some("None (default / custom)"));
    assert_eq!(preview(&h), generic["assembly"]["placement_preview"]["contents"].as_str().unwrap());
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(captured(&h).1, base);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    // Save the recipe again and choose it, delete it with the table open, then start a new project.
    edit(&mut h, pcbcraft_engine::SET_OUTPUT_RECIPE, json!({"recipe":id,"content":content}));
    live_click(&mut h, "dialog:bom:recipe");
    live_click(&mut h, &format!("dialog:bom:recipe:{id}"));
    assert!(preview(&h).starts_with("Part,Layer\r\n"));
    edit(&mut h, pcbcraft_engine::SET_OUTPUT_RECIPE, json!({"recipe":id,"content":null}));
    assert_eq!(recipe(&h).as_deref(), Some("Missing recipe"), "a deletion with the table open is kept too");
    assert_eq!(preview(&h), "");
    live_click(&mut h, "dialog:bom:close");
    h.state_mut().run("project.new", &json!({"create_board":true}));
    assert_eq!(h.state().message, None);
    h.run();
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(recipe(&h).as_deref(), Some("None (default / custom)"));
}

#[test]
fn bom_discards_unsaved_columns_when_reopening_the_same_project() {
    let preview = |h: &Harness<'_, PcbApp>| {
        let Dialog::Bom(table) = &h.state().dialog else { panic!("expected BOM dialog") };
        table.placement_preview_csv.clone()
    };
    for with_recipe in [false, true] {
        let mut h = live_harness();
        let id = "00000000-0000-0000-0000-000000001276";
        if with_recipe {
            let board = h.state().session.project().unwrap().board_target().unwrap().board;
            let content = json!({
                "name":"layout","board":board,"units":"mm","file_stem":"layout","gerber_layers":[],"drill":true,
                "placement_columns":[{"field":"reference","title":"Part"},{"field":"side","title":"Layer"}]
            });
            edit(&mut h, pcbcraft_engine::SET_OUTPUT_RECIPE, json!({"recipe":id,"content":content}));
        }
        let snapshot = h.state().session.snapshot().unwrap();
        click_tab(&mut h, "Analyze");
        live_click(&mut h, "toolbar:Reports:BOM");
        if with_recipe {
            live_click(&mut h, "dialog:bom:recipe");
            live_click(&mut h, &format!("dialog:bom:recipe:{id}"));
            assert!(preview(&h).starts_with("Part,Layer\r\n"));
        }
        let original = preview(&h);
        live_click(&mut h, "dialog:bom:column:side:up");
        assert_ne!(preview(&h), original);
        live_click(&mut h, "dialog:bom:close");

        // Only the opening changes: project, board, recipe IDs and saved columns are identical.
        h.state_mut().session.open_snapshot(snapshot);
        h.run();
        let expected = export_archive(&mut h, if with_recipe { json!({"recipe":id}) } else { json!({}) });
        click_tab(&mut h, "Analyze");
        live_click(&mut h, "toolbar:Reports:BOM");
        assert_eq!(preview(&h), original);
        live_click(&mut h, "dialog:bom:assembly");
        assert_eq!(captured(&h).1, expected);
    }
}

#[test]
fn bom_reopens_with_reset_recipe_columns_but_keeps_unsaved_edits() {
    let (mut h, _) = bottom_profile_fixture();
    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let id = "00000000-0000-0000-0000-000000001276";
    let reset = json!({"name":"layout","board":board,"units":"mm","file_stem":"layout","gerber_layers":[],"drill":true});
    let mut custom = reset.clone();
    custom["placement_columns"] = json!([{"field":"reference","title":"Part"},{"field":"side","title":"Layer"}]);
    let save = |h: &mut Harness<'_, PcbApp>, content: &Value| {
        edit(h, pcbcraft_engine::SET_OUTPUT_RECIPE, json!({"recipe":id,"content":content}));
    };
    let preview = |h: &Harness<'_, PcbApp>| {
        let Dialog::Bom(table) = &h.state().dialog else { panic!("expected BOM dialog") };
        table.placement_preview_csv.clone()
    };
    save(&mut h, &custom);
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:recipe");
    live_click(&mut h, &format!("dialog:bom:recipe:{id}"));
    assert!(preview(&h).starts_with("Part,Layer\r\n"));
    live_click(&mut h, "dialog:bom:close");

    // Output Setup saves the same recipe without placement_columns when reset.
    save(&mut h, &reset);
    let expected = command(&mut h, EXPORT_ASSEMBLY, json!({"recipe":id,"dry_run":true})).unwrap();
    let expected_csv = expected["assembly"]["placement_preview"]["contents"].as_str().unwrap();
    let archive = export_archive(&mut h, json!({"recipe":id}));
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(preview(&h), expected_csv);
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(captured(&h).1, archive);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    save(&mut h, &custom);
    live_click(&mut h, "dialog:bom:column:side:up");
    assert!(preview(&h).starts_with("Layer,Part\r\n"));
    live_click(&mut h, "dialog:bom:close");
    save(&mut h, &reset);
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(preview(&h).starts_with("Layer,Part\r\n"));
    live_click(&mut h, "dialog:bom:columns:save");
    assert!(h.state().message.is_none());
    live_click(&mut h, "dialog:bom:close");
    save(&mut h, &reset);
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(preview(&h), expected_csv);
}

/// Issue #1272 GUI + live MCP parity: picking a saved JLC recipe in the BOM dialog shows a live
/// placement CSV preview whose first 5 rows equal the exported assembly ZIP's placement file
/// byte for byte and match live MCP; editing column order, inclusion and titles updates the
/// preview live and saves back to the recipe.
#[test]
fn bom_dialog_placement_columns_and_live_preview_match_written_zip() {
    let mut h = live_harness();
    let resistor = h.state().session.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    for i in 0..6 {
        edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":((i as i64) + 2) * 10_000_000,"y_nm":20_000_000}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        let component = h.state().session.project().unwrap().symbols().iter().find(|s| s.id() == symbol).unwrap().component_id();
        edit(
            &mut h,
            pcbcraft_engine::ASSIGN_FOOTPRINT,
            json!({"component":component,"library":resistor.library,"definition":resistor.id,"definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
        );
        edit(
            &mut h,
            pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,
            json!({"component":component,"x_nm":((i as i64) + 1) * 4_000_000,"y_nm":-(((i as i64) + 1) * 2_000_000)}),
        );
    }

    let board = h.state().session.project().unwrap().board_target().unwrap().board;
    let recipe_id = "00000000-0000-0000-0000-000000001272";
    let recipe_content = json!({
        "name": "JLC Assembly",
        "board": board,
        "units": "mm",
        "file_stem": "jlc-board",
        "gerber_layers": [],
        "drill": true,
        "placement_columns": [
            {"field": "reference", "title": "Designator"},
            {"field": "x_mm", "title": "Mid X"},
            {"field": "y_mm", "title": "Mid Y"},
            {"field": "side", "title": "Layer"},
            {"field": "rotation_deg", "title": "Rotation"},
        ],
    });
    edit(&mut h, pcbcraft_engine::board::output_recipe::SET_OUTPUT_RECIPE, json!({"recipe":recipe_id,"content":recipe_content}));
    let expected_mcp = export_archive(&mut h, json!({"recipe":recipe_id}));

    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    live_click(&mut h, "dialog:bom:recipe");
    live_click(&mut h, &format!("dialog:bom:recipe:{recipe_id}"));
    let preview_csv = match &h.state().dialog {
        Dialog::Bom(table) => table.placement_preview_csv.clone(),
        other => panic!("expected BOM dialog, got {other:?}"),
    };
    assert!(preview_csv.starts_with("Designator,Mid X,Mid Y,Layer,Rotation\r\n"), "{preview_csv:?}");
    assert!(h.query_by_label_contains("Designator,Mid X,Mid Y,Layer,Rotation").is_some());

    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(h.state().message, None);
    let (name, archive) = captured(&h);
    assert_eq!(name, "jlc-board-assembly.zip");
    assert_eq!(archive, expected_mcp);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive.bytes().to_vec())).unwrap();
    let mut written = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("jlc-board-Placement.csv").unwrap(), &mut written).unwrap();
    assert!(written.as_bytes().starts_with(preview_csv.as_bytes()));
    let preview_lines: Vec<&str> = preview_csv.split_inclusive("\r\n").collect();
    let written_lines: Vec<&str> = written.split_inclusive("\r\n").collect();
    assert_eq!(preview_lines.len(), 6, "header + first 5 placed parts");
    assert_eq!(preview_lines[..5], written_lines[..5], "first 5 rows equal written file byte for byte");
    assert_eq!(preview_lines[..6], written_lines[..6], "header + 5 part rows equal written file byte for byte");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    // Move Rotation up before Layer and save back to the recipe; preview updates live and matches ZIP.
    live_click(&mut h, "dialog:bom:column:rotation_deg:up");
    let reordered_preview = match &h.state().dialog {
        Dialog::Bom(table) => table.placement_preview_csv.clone(),
        other => panic!("expected BOM dialog, got {other:?}"),
    };
    assert!(reordered_preview.starts_with("Designator,Mid X,Mid Y,Rotation,Layer\r\n"), "{reordered_preview:?}");
    // Changing the BOM grouping must not reset an unsaved placement layout to the recipe.
    live_click(&mut h, "dialog:bom:categories");
    live_click(&mut h, "dialog:bom:categories:flat");
    match &h.state().dialog {
        Dialog::Bom(table) => assert_eq!(table.placement_preview_csv, reordered_preview),
        other => panic!("expected BOM dialog, got {other:?}"),
    }
    live_click(&mut h, "dialog:bom:columns:save");
    assert_eq!(h.state().message, None);
    let saved_columns = h.state().session.project().unwrap().output_recipes()[0].content.placement_columns.as_ref().unwrap();
    assert_eq!(saved_columns[3].field, pcbcraft_engine::board::assembly::PlacementField::RotationDeg);
    assert_eq!(saved_columns[4].field, pcbcraft_engine::board::assembly::PlacementField::Side);

    live_click(&mut h, "dialog:bom:assembly");
    let (_, reordered_archive) = captured(&h);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(reordered_archive.bytes().to_vec())).unwrap();
    let mut reordered_written = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("jlc-board-Placement.csv").unwrap(), &mut reordered_written).unwrap();
    assert!(reordered_written.as_bytes().starts_with(reordered_preview.as_bytes()));
}

/// The live BOM table groups rows by designator prefix with counts, computes per-category and
/// grand totals for a numeric Cost field, updates at once when R99 is added in the schematic,
/// collapses and switches between category and flat views, and exports the exact rows shown.
#[test]
fn live_bom_view_updates_categories_and_cost_totals_and_matches_export() {
    let mut h = schematic_harness();
    let cost_id = "0b6f6a0e-1c1d-4d55-9a51-5f7c2a0000c0";
    let attrs = json!({"do_not_populate":false,"exclude_from_bom":false,"exclude_from_board":false,"exclude_from_simulation":false,"exclude_from_position_files":false});
    let symbols: Vec<String> = h.state().session.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
    for (sym, cost) in [(&symbols[0], "0.10"), (&symbols[1], "0.10"), (&symbols[2], "0.25")] {
        edit(
            &mut h,
            pcbcraft_engine::SET_SYMBOL_FIELDS,
            json!({"symbol":sym,"metadata":{"fields":{cost_id:{"name":"Cost","value":cost}},"attributes":attrs}}),
        );
    }
    edit(&mut h, pcbcraft_engine::PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":60_000_000,"y_nm":0}));
    let cap = h.state().session.project().unwrap().symbols().last().unwrap().id();
    edit(
        &mut h,
        pcbcraft_engine::SET_SYMBOL_FIELDS,
        json!({"symbol":cap,"value":"100n","metadata":{"fields":{cost_id:{"name":"Cost","value":"0.55"}},"attributes":attrs}}),
    );

    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(matches!(h.state().dialog, Dialog::Bom(_)));
    assert!(h.query_by_label("C (1 row)").is_some());
    assert!(h.query_by_label("R (3 rows)").is_some());
    assert!(h.query_by_label("0.45").is_some(), "R category subtotal");
    assert!(h.query_by_label("Totals · Cost: 1.00").is_some());

    // Adding R99 in the schematic updates the open BOM view's R category count and totals at once.
    edit(&mut h, pcbcraft_engine::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":80_000_000,"y_nm":0}));
    let r99 = h.state().session.project().unwrap().symbols().last().unwrap().id();
    edit(
        &mut h,
        pcbcraft_engine::SET_SYMBOL_FIELDS,
        json!({"symbol":r99,"reference":"R99","value":"1k","metadata":{"fields":{cost_id:{"name":"Cost","value":"0.05"}},"attributes":attrs}}),
    );
    assert!(matches!(h.state().dialog, Dialog::Bom(_)));
    assert!(h.query_by_label("R (4 rows)").is_some(), "R category count updates at once");
    assert!(h.query_by_label("R99").is_some(), "R99 appears immediately");
    assert!(h.query_by_label("0.50").is_some(), "R category subtotal updates to 0.50");
    assert!(h.query_by_label("Totals · Cost: 1.05").is_some(), "grand total updates to 1.05");

    edit(
        &mut h,
        pcbcraft_engine::SET_SYMBOL_FIELDS,
        json!({"symbol":r99,"metadata":{"fields":{cost_id:{"name":"Cost","value":"0.07"}},"attributes":attrs}}),
    );
    assert!(h.query_by_label("0.52").is_some());
    assert!(h.query_by_label("Totals · Cost: 1.07").is_some());

    // Collapsing a category hides its rows while keeping its header, count and subtotal.
    click(&mut h, "R (4 rows)");
    assert!(h.query_by_label("R99").is_none(), "collapsed category hides its child rows");
    assert!(h.query_by_label("R (4 rows)").is_some());
    click(&mut h, "R (4 rows)");
    assert!(h.query_by_label("R99").is_some(), "expanding brings rows back");

    // Export of this revision equals the view's rows byte for byte.
    let view = h.state().session.bom_view(&json!({})).unwrap();
    live_click(&mut h, "dialog:bom:export");
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().expect("CSV exported");
    assert!(name.ends_with("-BOM.csv"), "{name}");
    assert_eq!(view.revision, h.state().session.revision());
    let csv = String::from_utf8(bytes).unwrap();
    let lines: Vec<&str> = csv.strip_suffix("\r\n").unwrap().split("\r\n").collect();
    assert_eq!(lines[0], view.columns.join(","));
    assert_eq!(lines.len() - 1, view.rows.len());
    for (line, row) in lines[1..].iter().zip(&view.rows) {
        assert_eq!(*line, row.join(","));
    }
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();

    // Switching Categories to Flat removes category headers and is remembered across reopen.
    live_click(&mut h, "dialog:bom:categories");
    live_click(&mut h, "dialog:bom:categories:flat");
    assert!(h.query_by_label("R (4 rows)").is_none());
    assert!(h.query_by_label("R99").is_some());
    live_click(&mut h, "dialog:bom:close");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Categories").value().as_deref(), Some("Flat"));
}

/// Opening a project with two placed R5s keeps native save and duplicate repair available, while
/// both the editor BOM/assembly export flow and live MCP refuse naming R5 before repair and
/// succeed with distinct references afterward.
#[test]
fn assembly_export_refuses_duplicate_references_before_repair_and_succeeds_after() {
    let mut base = pcbcraft_engine::Session::default();
    base.apply("project.new", &json!({"create_board":true})).unwrap();
    let package = base.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    for (index, (reference, board_x)) in [("R5", 2_000_000_i64), ("R6", 8_000_000_i64)].into_iter().enumerate() {
        let rev = base.revision();
        base.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":index as i64 * 10_000_000,"y_nm":0,"expected_revision":rev})).unwrap();
        let symbol = base.project().unwrap().symbols().last().unwrap().id();
        let rev = base.revision();
        base.apply(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":symbol,"reference":reference,"value":"10k","expected_revision":rev}))
            .unwrap();
        let component = base.project().unwrap().symbols().last().unwrap().component_id();
        let rev = base.revision();
        base.apply(
            pcbcraft_engine::ASSIGN_FOOTPRINT,
            &json!({"component":component,"library":package.library,"definition":package.id,
                "definition_revision":package.revision,"mapping":{"1":"1","2":"2"},"expected_revision":rev}),
        )
        .unwrap();
        let preview =
            base.execute(pcbcraft_engine::PREVIEW_UPDATE, &json!({"expected_revision":base.revision()})).unwrap()["board_update_preview"].clone();
        base.apply(pcbcraft_engine::APPLY_UPDATE, &json!({"plan_token":preview["plan_token"],"expected_revision":base.revision()})).unwrap();
        let rev = base.revision();
        base.apply(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":board_x,"y_nm":0,"expected_revision":rev}))
            .unwrap();
    }
    let mut docs = encode_documents(base.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[pcbcraft_engine::persistence::ENTRY_POINT]).unwrap();
    entry["components"][1]["reference"] = json!("R5");
    docs.insert(pcbcraft_engine::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    let loaded = pcbcraft_engine::persistence::decode_documents(&docs).unwrap();

    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    {
        let app = h.state_mut();
        app.home = false;
        app.browser.open = false;
        app.session.open_snapshot(loaded);
        app.views.sync(&app.session);
    }
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();

    // Native save still succeeds before repair.
    let saved_before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let reopened_before = pcbcraft_engine::persistence::decode_documents(&saved_before).unwrap();
    assert_eq!(reopened_before.duplicate_references().len(), 1);

    // Live MCP refuses assembly and grouped BOM export before repair, naming R5.
    let mcp_err = command(&mut h, EXPORT_ASSEMBLY, json!({})).unwrap_err();
    assert!(mcp_err.contains("R5"), "{mcp_err}");
    let bom_err = command(&mut h, pcbcraft_engine::EXPORT_BOM, json!({"format":"csv","grouped":true})).unwrap_err();
    assert!(bom_err.contains("R5"), "{bom_err}");

    // Editor BOM dialog shows the refusal, disables BOM file export, and refuses the assembly ZIP.
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(matches!(h.state().dialog, Dialog::Bom(_)), "{:?}", h.state().dialog);
    assert!(
        h.query_by_label_contains("Duplicate references in the selected output: R5").is_some(),
        "the BOM dialog shows the duplicate-reference refusal"
    );
    assert!(h.get_by_label("Export file").accesskit_node().is_disabled());
    live_click(&mut h, "dialog:bom:assembly");
    assert!(h.state().fabrication_exports.captured.is_none());
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("R5")), "{:?}", h.state().message);
    h.state_mut().message = None;
    live_click(&mut h, "dialog:bom:close");

    // Repair duplicates through the editor's duplicate notice (Reset duplicates only).
    click(&mut h, "Repair duplicates…");
    click(&mut h, "Annotate");
    click(&mut h, "Close");
    assert!(h.state().session.project().unwrap().duplicate_references().is_empty());

    // After repair, both live MCP and the editor BOM/assembly exports succeed with distinct references.
    let mcp_after = command(&mut h, EXPORT_ASSEMBLY, json!({})).unwrap();
    let files = mcp_after["assembly"]["files"].as_array().unwrap();
    let grouped = files.iter().find(|file| file["name"].as_str().unwrap().ends_with("-BOM_Grouped.csv")).unwrap()["contents"].as_str().unwrap();
    let placement = files.iter().find(|file| file["name"].as_str().unwrap().ends_with("-Placement.csv")).unwrap()["contents"].as_str().unwrap();
    assert!(!grouped.contains("R5,R5") && grouped.contains("\"R1,R5\""), "{grouped}");
    assert!(placement.contains("R1,10k,") && placement.contains("R5,10k,"), "{placement}");
    let expected = mcp_archive(&mut h);

    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(!h.get_by_label("Export file").accesskit_node().is_disabled());
    live_click(&mut h, "dialog:bom:assembly");
    assert_eq!(h.state().message, None);
    assert_eq!(captured(&h).1, expected);
}

/// **Problems** in the BOM table lists what `project.check_bom` finds, each rule can be switched
/// off, required fields are checked by name, and choosing a problem selects its part.
#[test]
fn bom_table_lists_problems_and_goes_to_their_parts() {
    let mut h = schematic_harness();
    let symbol = h.state().session.project().unwrap().symbols()[1].id();
    let flags = json!({"do_not_populate":false,"exclude_from_bom":false,"exclude_from_board":false,
        "exclude_from_simulation":false,"exclude_from_position_files":false});
    for other in [0, 2] {
        let id = h.state().session.project().unwrap().symbols()[other].id();
        let fields = json!({"manufacturer_part_number":{"name":"MPN","value":format!("PART-{other}")}});
        edit(&mut h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":id,"metadata":{"fields":fields,"attributes":flags}}));
    }
    let ends = [0, 2].map(|index| json!({"symbol":h.state().session.project().unwrap().symbols()[index].id(),"terminal":"1"}));
    edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":ends[0],"to":ends[1]}));
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(h.query_by_label("3 rows · 3 parts").is_some() && h.query_by_label("1 problem").is_some());
    live_click(&mut h, "dialog:bom:rows");
    live_click(&mut h, "dialog:bom:rows:problems");
    assert!(h.query_by_label("No manufacturer part number.").is_some());
    assert!(h.query_by_label_contains("3 parts have no footprint on the board to compare").is_some());
    assert!(h.get_by_label("Export file").accesskit_node().is_disabled(), "the list of problems is not a BOM");

    live_click(&mut h, "dialog:bom:missing_number");
    live_click(&mut h, "dialog:bom:missing_number:off");
    assert!(h.query_by_label("No manufacturer part number.").is_none());
    live_click(&mut h, "dialog:bom:required");
    let quoted = ", \"Value, \"\"hot\"\"\"";
    h.event(egui::Event::Text(format!("mpn{quoted}")));
    h.run();
    assert!(h.query_all_by_label("Value, \"hot\" is empty.").next().is_some(), "a quoted name keeps its comma");
    for _ in 0..quoted.len() {
        h.key_press(egui::Key::Backspace);
    }
    h.run();
    assert!(h.query_by_label_contains("1 problem").is_some());

    let project = h.state().session.project().unwrap();
    let wire = project.wires()[0].id();
    let route = project.wire_path(&project.wires()[0]);
    let at = pcbcraft_engine::schematic::Point { x_nm: (route[0].x_nm + route[1].x_nm) / 2, y_nm: (route[0].y_nm + route[1].y_nm) / 2 };
    let leg = crate::schematic_canvas::LegTarget::at_model(project, &wire, at, h.state().session.revision()).unwrap();
    h.state_mut().select_leg(leg);
    assert!(h.state().views.active.schematic.selected_leg.is_some());
    h.get_by_label("mpn is empty.").click();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    let selection = &h.state().views.active.schematic.selection;
    assert_eq!(selection.symbols.iter().cloned().collect::<Vec<_>>(), [symbol]);
    assert!(h.state().views.active.schematic.selected_leg.is_none(), "Delete acts on the part, not on the wire selected before");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(h.query_by_label("mpn is empty.").is_some(), "the table keeps its choices");

    live_click(&mut h, "dialog:bom:required");
    h.event(egui::Event::Text((0..70).map(|index| format!(",field {index}")).collect()));
    h.run();
    assert!(h.query_by_label_contains("at most 64").is_some());
    live_click(&mut h, "dialog:bom:rows");
    live_click(&mut h, "dialog:bom:rows:parts");
    assert!(h.query_by_label_contains("at most 64").is_some(), "the BOM says that it was not checked");
}

/// Reverting General in the dialog supersedes the inspector draft when OK saves only hardware.
#[test]
fn bom_only_ok_retires_reverted_inspector_edit() {
    let mut h = schematic_harness();
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(symbol.clone()));
    h.state_mut().properties_open = true;
    h.run();
    let scope = format!("properties:{}:symbol:{symbol}", h.state().views.active.id().0);
    let original = h.get_by_label("Value").value().unwrap();
    live_click(&mut h, &format!("{scope}:value"));
    h.event(egui::Event::Text("Edited".into()));
    h.run();
    live_click(&mut h, &format!("{scope}:more"));
    assert!(h.get_by_label("Value").value().unwrap().contains("Edited"));
    h.get_by_label("Value").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Value").type_text(&original);
    h.run();
    live_click(&mut h, &format!("{scope}:tab:bom_parts"));
    live_click(&mut h, &format!("{scope}:bom_part:add"));
    live_click(&mut h, "edit_fields:primary");
    assert!(matches!(h.state().dialog, Dialog::EditFields(_)));
    live_click(&mut h, &format!("{scope}:bom_part:0:value"));
    h.event(egui::Event::Text("M3 screw".into()));
    h.run();
    live_click(&mut h, "edit_fields:primary");
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message, None);
    let owner = h.state().session.project().unwrap().components().next().unwrap();
    assert_eq!(owner.display_value(), original);
    assert_eq!(owner.bom_parts[0].value, "M3 screw");
}

/// Symbol Properties -> BOM-only parts attaches 4 M3 screws to a component; the live BOM dialog
/// shows one row of quantity 4, and deleting the component removes the screws from the live BOM.
#[test]
fn symbol_properties_attaches_bom_only_parts_shown_in_live_bom_and_removed_with_component() {
    let mut h = schematic_harness();
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    edit(&mut h, pcbcraft_engine::part_instances::SET_FIELDS, json!({"edits":[{"component":component,"reference":"J1","value":"Conn_4P"}]}));
    h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(symbol.clone()));
    h.state_mut().properties_open = true;
    h.run();

    let scope = format!("properties:{}:symbol:{symbol}", h.state().views.active.id().0);
    // Start in the compact inspector so opening the dialog copies a dirty General draft.
    live_click(&mut h, &format!("{scope}:value"));
    h.event(egui::Event::Text("Edited".into()));
    h.run();
    live_click(&mut h, &format!("{scope}:more"));
    assert!(matches!(h.state().dialog, Dialog::EditFields(_)));
    live_click(&mut h, &format!("{scope}:tab:bom_parts"));
    live_click(&mut h, &format!("{scope}:bom_part:add"));
    // The blank part fails validation; both it and the General draft remain editable.
    live_click(&mut h, &format!("{scope}:bom_part:save"));
    assert!(matches!(h.state().dialog, Dialog::EditFields(_)));

    live_click(&mut h, &format!("{scope}:bom_part:0:value"));
    h.event(egui::Event::Text("M3 screw".into()));
    h.run();
    live_click(&mut h, &format!("{scope}:bom_part:0:quantity"));
    h.key_press(egui::Key::Backspace);
    h.key_press(egui::Key::Delete);
    h.event(egui::Event::Text("4".into()));
    h.run();
    live_click(&mut h, &format!("{scope}:bom_part:0:mpn"));
    h.event(egui::Event::Text("91292A113".into()));
    h.run();
    // Changing footprint leaves this editor, so it must wait for the draft to be saved or reset.
    live_click(&mut h, &format!("{scope}:tab:general"));
    let targets = pcbcraft_chrome::automation::targets(&h.ctx);
    assert!(!targets.iter().find(|target| target.name == format!("{scope}:footprint")).unwrap().enabled);
    live_click(&mut h, &format!("{scope}:tab:bom_parts"));
    live_click(&mut h, &format!("{scope}:bom_part:save"));
    // The inspector sees the new revision without warning that General edits were discarded.
    h.run();
    assert!(matches!(h.state().dialog, Dialog::EditFields(_)));
    assert_eq!(h.state().message, None);
    let saved = &h.state().session.project().unwrap().components().next().unwrap().bom_parts;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].value, "M3 screw");
    assert_eq!(saved[0].quantity, 4);
    assert_eq!(saved[0].mpn.as_deref(), Some("91292A113"));
    live_click(&mut h, "edit_fields:primary");
    let owner = h.state().session.project().unwrap().components().next().unwrap();
    assert!(owner.display_value().contains("Edited"));
    assert_eq!(owner.bom_parts.len(), 1);

    // Live BOM view shows M3 screw with quantity 4 (3 schematic parts + 4 screws = 7 parts, 4 rows).
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(h.query_by_label("4 rows · 7 parts").is_some());
    assert!(h.query_by_label("M3 screw").is_some());
    live_click(&mut h, "dialog:bom:close");

    // Delete J1: its 4 M3 screws disappear from the live BOM (2 schematic parts remain).
    edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":symbol}));
    live_click(&mut h, "toolbar:Reports:BOM");
    assert!(h.query_by_label("2 rows · 2 parts").is_some());
    assert!(h.query_by_label("M3 screw").is_none());
}
