//! The Matching groups window through its real ribbon entry and named live MCP targets: it
//! authors groups with the shared commands and shows `pcb.matching_group_report`'s values.

use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{
    ADD_TRACKS, ASSIGN_FOOTPRINT, CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR,
    board::{
        correspondence::{PadTarget, Source},
        matching_groups::Refusal,
        setup::{LayerPurpose, Side},
    },
    nets,
    persistence::{Documents, encode_documents},
    schematic::Point,
};
use std::collections::BTreeSet;

const MM: i64 = 1_000_000;

/// A routed board with five two-pad nets and two saved pairs, in the PCB workspace with an
/// enabled live endpoint.
struct Fixture {
    h: Harness<'static, PcbApp>,
    target: BoardTarget,
    /// The five persistent nets, left to right; the first four are the pairs' sides.
    nets: Vec<Uuid>,
    /// `CLK` (nets 0 and 1) and `D0` (nets 2 and 3).
    pairs: [Uuid; 2],
}

/// Run one command in the app with the current revision and require it to succeed.
fn edit(h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(id, &params);
    assert!(h.state().message.is_none(), "{id}: {:?}", h.state().message);
}

/// The persistent IDs of the open project's current nets.
fn net_ids(h: &Harness<'_, PcbApp>) -> BTreeSet<Uuid> {
    let registry = h.state().session.project().unwrap().inspect_net_registry().unwrap();
    registry["nets"].as_array().unwrap().iter().filter_map(|net| serde_json::from_value(net["id"].clone()).ok()).collect()
}

/// Ten placed 0402 resistors; each neighbouring pair is joined by one promoted two-pad net,
/// routed on front copper up, across and down. Each net rises a different height, so their
/// routed lengths differ; the tests read the lengths from the report rather than assuming them.
fn fixture() -> Fixture {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600., 1000.));
    h.state_mut().browser.open = false;
    h.state_mut().run("project.new", &json!({"create_board": true}));
    let (sheet, package) = {
        let project = h.state().session.project().unwrap();
        (project.sheet_target().id(), project.footprint_catalog().into_iter().find(|package| package.id == "resistor-0402").unwrap())
    };
    let mut symbols = Vec::new();
    for index in 0..10_i64 {
        edit(&mut h, PLACE_RESISTOR, json!({"x_nm": index * 10 * MM, "y_nm": 0}));
        let (symbol, component) = {
            let project = h.state().session.project().unwrap();
            let symbol = project.symbols().last().unwrap();
            (symbol.id(), symbol.component_id())
        };
        edit(
            &mut h,
            ASSIGN_FOOTPRINT,
            json!({"component": component, "library": package.library, "definition": package.id,
                "definition_revision": package.revision, "mapping": {"1": "1", "2": "2"}}),
        );
        edit(&mut h, PLACE_ASSIGNED_FOOTPRINT, json!({"component": component, "x_nm": index * 8 * MM, "y_nm": 2 * MM}));
        symbols.push(symbol);
    }
    let mut nets = Vec::new();
    for pair in symbols.chunks(2) {
        let before = net_ids(&h);
        edit(&mut h, CONNECT_PINS, json!({"from": {"symbol": pair[0], "terminal": "2"}, "to": {"symbol": pair[1], "terminal": "1"}}));
        edit(&mut h, nets::PROMOTE, json!({"sheet": sheet, "anchor": {"symbol": pair[0], "terminal": "2"}}));
        let added: Vec<_> = net_ids(&h).difference(&before).copied().collect();
        assert_eq!(added.len(), 1, "one new persistent net per connection");
        nets.push(added[0]);
    }
    edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2, "resolve_existing_footprints": true}));
    edit(&mut h, INITIALIZE_UPDATE_BASELINE, json!({}));
    let (target, layer, lines) = {
        let project = h.state().session.project().unwrap();
        let target = project.board_target().unwrap();
        let board = project.board_view(target).unwrap();
        let layer = board.layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
        let lines: Vec<_> = board.ratsnest().unwrap().lines.iter().map(|line| (line.from.position, line.to.position)).collect();
        (target, layer, lines)
    };
    assert_eq!(lines.len(), 5, "one ratsnest line per net");
    for (from, to) in lines {
        let (a, b) = if from.x_nm <= to.x_nm { (from, to) } else { (to, from) };
        let top = a.y_nm.min(b.y_nm) - 3 * MM - (a.x_nm / (16 * MM)) * 150_000;
        let points = [a, Point { x_nm: a.x_nm, y_nm: top }, Point { x_nm: b.x_nm, y_nm: top }, b];
        edit(&mut h, ADD_TRACKS, json!({"board": target.board, "layer": layer, "points": points, "width_nm": 200_000}));
    }
    let mut pairs = [Uuid::nil(); 2];
    for (index, name) in ["CLK", "D0"].into_iter().enumerate() {
        pairs[index] = nets::new_pair_id().unwrap();
        edit(&mut h, nets::CREATE_PAIR, json!({"pair": pairs[index], "name": name, "positive": nets[2 * index], "negative": nets[2 * index + 1]}));
    }
    h.run();
    crate::tests::click(&mut h, "Choose workspace");
    crate::tests::click(&mut h, "PCB Layout");
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    Fixture { h, target, nets, pairs }
}

/// Exercise the production editor dispatcher and issue the same authority as the real endpoint.
fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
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

/// Drive the native raw-input hook until the reported input ticket has retired.
fn interact(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) {
    command(h, id, params.clone()).unwrap_or_else(|error| panic!("{id} {params}: {error}"));
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        let status = command(h, "ui.inspect", Value::Null).unwrap();
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "{params}: {status}");
            h.run();
            return;
        }
    }
    panic!("Input did not retire: {params}");
}

/// Click a named live target.
fn click(h: &mut Harness<'_, PcbApp>, handle: &str) {
    reveal(h, handle);
    interact(h, "ui.click", json!({"window": 0, "target": {"handle": handle}}));
}

/// The control part of a window target, `matching_groups:<view>:<control>`, or `None` for a
/// handle outside the window's columns (footer, ribbon).
fn control(handle: &str) -> Option<&str> {
    handle.strip_prefix("matching_groups:")?.split_once(':').map(|(_, control)| control)
}

/// Whether a window control is in the left column of the wide window: the group list and the
/// report. The setup is in the right column.
fn in_list_column(control: &str) -> bool {
    control.starts_with("group:") || control.starts_with("report:") || control == "new" || control == "remove"
}

/// Scroll the window until `handle` is painted, as a person scrolls before clicking. Each
/// column scrolls on its own, so it scrolls from a painted control in the handle's column, by
/// name when one is enabled and over a disabled one's centre otherwise; a control above or below the visible part has no handle until it
/// is in view. Handles outside the columns (footer, ribbon) are returned unchanged. Scrolls
/// down first, then up; panics if the handle never appears.
fn reveal(h: &mut Harness<'_, PcbApp>, handle: &str) {
    let Some(wanted) = control(handle) else { return };
    let column = in_list_column(wanted);
    for step in 0..24 {
        let handles = command(h, "ui.handles", json!({"window": 0, "prefix": "matching_groups:"})).unwrap();
        let list = handles["handles"].as_array().cloned().unwrap_or_default();
        if list.iter().any(|item| item["name"] == handle) {
            return;
        }
        let same: Vec<&Value> =
            list.iter().filter(|item| item["name"].as_str().and_then(control).is_some_and(|name| in_list_column(name) == column)).collect();
        // A disabled control cannot be targeted by name, so scroll over its centre instead,
        // as the wheel does over any painted control.
        let target = same
            .iter()
            .find(|item| item["enabled"] == true)
            .map(|item| json!({"handle": item["name"]}))
            .or_else(|| same.first().map(|item| json!({"x": item["x"], "y": item["y"]})))
            .unwrap_or_else(|| panic!("no painted control in the column of {handle} to scroll from: {handles}"));
        let delta = if step < 8 { -200 } else { 200 };
        interact(h, "ui.scroll", json!({"window": 0, "target": target, "delta_x": 0, "delta_y": delta}));
    }
    panic!("{handle} never scrolled into view");
}

/// Replace the text of a named field through ordinary focused input.
fn type_into(h: &mut Harness<'_, PcbApp>, handle: &str, text: &str) {
    click(h, handle);
    interact(h, "ui.key", json!({"window": 0, "key": "A", "modifiers": {"command": true}}));
    interact(h, "ui.text", json!({"window": 0, "text": text}));
}

/// Open the window from the PCB Analyze ribbon's Checks group and wait for its choices.
/// Returns the window's live target scope.
fn open(h: &mut Harness<'_, PcbApp>) -> String {
    crate::tests::click_tab(h, "Analyze");
    click(h, "toolbar:Checks:Matching Groups");
    assert!(matches!(h.state().dialog, Dialog::MatchingGroups(_)), "{:?}", h.state().dialog);
    wait_for_choices(h);
    format!("matching_groups:{}", h.state().views.active.id().0)
}

/// Small fixtures finish their bounded chooser capture and filter before interaction.
fn wait_for_choices(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..64 {
        if matches!(&h.state().dialog, Dialog::MatchingGroups(edit)
            if edit.pages.is_some() && !edit.choices.busy() && edit.pages_current())
        {
            return;
        }
        h.step();
    }
    panic!("matching group choices did not prepare: {:?}", h.state().dialog);
}

/// Run frames until the queued edit has completed or been refused.
fn wait_for_edit(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..100 {
        h.run();
        if matches!(&h.state().dialog, Dialog::MatchingGroups(edit) if !edit.preparation.busy() && edit.submitted.is_none()) {
            h.run();
            return;
        }
    }
    panic!("matching group edit did not complete: {:?}", h.state().dialog);
}

/// The window's open state.
fn window<'a>(h: &'a Harness<'_, PcbApp>) -> &'a Edit {
    match &h.state().dialog {
        Dialog::MatchingGroups(edit) => edit,
        other => panic!("expected Matching groups: {other:?}"),
    }
}

/// The board's stored groups, as `matching_groups.inspect` reports them.
fn stored(h: &Harness<'_, PcbApp>, target: BoardTarget) -> Vec<Value> {
    h.state().session.project().unwrap().board_view(target).unwrap().inspect_matching_groups()
}

/// The report of every group, from the same read-only command the window runs.
fn report(h: &mut Harness<'_, PcbApp>) -> Vec<Value> {
    let reply = h.state_mut().session.execute(REPORT, &json!({})).unwrap();
    reply["matching_group_report"]["groups"].as_array().unwrap().clone()
}

/// Native working documents, compared across clients.
fn bytes(app: &PcbApp) -> Documents {
    encode_documents(app.session.snapshot().unwrap()).unwrap()
}

/// The texts the window draws for its fields, table headings and table cells. Reference and
/// Max skew are drawn only when the draft shows them, as is the Pair skew column.
fn window_texts(h: &Harness<'_, PcbApp>) -> (Vec<String>, Vec<String>) {
    let edit = window(h);
    let symbol = edit.unit.symbol();
    let mut labels: Vec<String> = TOP_LABELS.map(str::to_owned).into_iter().chain([format!("Tolerance ({symbol})"), "Compare to".into()]).collect();
    if edit.draft.shows_reference() {
        labels.push("Reference".into());
    }
    if edit.draft.has_pair() {
        labels.push(format!("Max skew ({symbol})"));
    }
    let mut cells: Vec<String> = ["Group", "Status", "Kind", "Member", "Length", "Deviation"].map(str::to_owned).into_iter().collect();
    if edit.draft.has_pair() {
        cells.push("Pair skew".into());
    }
    for group in &edit.groups {
        cells.extend([group.name.clone(), status_label(edit.group_report(group.id))]);
    }
    for member in &edit.draft.members {
        cells.extend(
            member_cells(edit.member_name(member), member, edit.member_report(member), edit.unit).into_iter().filter(|cell| !cell.is_empty()),
        );
    }
    (labels, cells)
}

/// Field labels at the top of the group's setup, checked with the name in view; the others
/// are checked with the pair skew limit in view.
const TOP_LABELS: [&str; 3] = ["Group name", "Add net", "Add pair"];

/// No drawn field label or table text of the window is elided, and every field label of the
/// part in view is drawn: the top labels when `top`, the tolerance fields otherwise, or none
/// when `labels_in_view` is false. Table rows outside the visible part of the form may be unpainted.
fn assert_unelided(h: &Harness<'_, PcbApp>, top: bool, labels_in_view: bool) {
    let (labels, cells) = window_texts(h);
    let mut drawn = BTreeSet::new();
    for shape in &h.output().shapes {
        if let egui::Shape::Text(text) = &shape.shape
            && (labels.contains(&text.galley.job.text) || cells.contains(&text.galley.job.text))
        {
            assert!(!text.galley.elided, "{} is elided at {:?}", text.galley.job.text, h.ctx.content_rect().size());
            drawn.insert(text.galley.job.text.clone());
        }
    }
    if !labels_in_view {
        return;
    }
    for label in labels.iter().filter(|label| TOP_LABELS.contains(&label.as_str()) == top) {
        assert!(drawn.contains(label), "{label} is drawn at {:?}", h.ctx.content_rect().size());
    }
}

/// Whether `handle` is painted now, without scrolling the form.
fn painted(h: &mut Harness<'_, PcbApp>, handle: &str) -> bool {
    let handles = command(h, "ui.handles", json!({"window": 0, "prefix": handle})).unwrap();
    handles["handles"].as_array().is_some_and(|list| list.iter().any(|item| item["name"] == handle))
}

/// The painted rectangle of `handle`, `[x, y, width, height]`, without scrolling the window.
fn rect(h: &mut Harness<'_, PcbApp>, handle: &str) -> [f64; 4] {
    let handles = command(h, "ui.handles", json!({"window": 0, "prefix": handle})).unwrap();
    let item = handles["handles"].as_array().and_then(|list| list.iter().find(|item| item["name"] == handle)).cloned();
    serde_json::from_value(item.unwrap_or_else(|| panic!("{handle} is not painted: {handles}"))["rect"].clone()).unwrap()
}

/// The texts drawn this frame, including open popups.
fn drawn_texts(h: &Harness<'_, PcbApp>) -> Vec<String> {
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
            _ => None,
        })
        .collect()
}

/// The create parameters for a group of both pairs and the fifth net.
fn mipi(fixture: &Fixture) -> Value {
    json!({"name": "MIPI CSI", "members": [{"kind": "net", "net": fixture.nets[4]}, {"kind": "pair", "pair": fixture.pairs[0]},
        {"kind": "pair", "pair": fixture.pairs[1]}], "tolerance": {"kind": "absolute", "length_nm": MM}})
}

/// The ribbon opens the window; named controls create a group of two pairs and a net through
/// `matching_groups.create`, and the report table shows the report's length, deviation, skew
/// and status for each routed member. The net choosers, the selected members and the tolerance
/// are in view when the window opens; Reference stays hidden on the longest-member basis, and
/// the pair skew limit until a pair is added. Remove then deletes the group in one command.
#[test]
fn ribbon_window_creates_a_group_of_pairs_and_a_net_and_shows_its_report() {
    let mut fixture = fixture();
    let expected = mipi(&fixture);
    let h = &mut fixture.h;
    let scope = open(h);
    // Picking members and entering a tolerance needs no scrolling.
    for control in ["name", "filter", "add_net", "add_pair", "remove_member", "tolerance", "basis"] {
        assert!(painted(h, &format!("{scope}:{control}")), "{control} is in view when the window opens");
    }
    for control in ["reference", "skew:enabled", "skew"] {
        assert!(!painted(h, &format!("{scope}:{control}")), "{control} is hidden for a new group of no pairs");
    }
    reveal(h, &format!("{scope}:discard"));
    // Apply stays disabled until the draft changes, so the footer is checked through the handle list.
    let footer = command(h, "ui.handles", json!({"window": 0, "prefix": "dialog:matching_groups:"})).unwrap();
    let footer: BTreeSet<&str> = footer["handles"].as_array().unwrap().iter().filter_map(|handle| handle["name"].as_str()).collect();
    for name in ["dialog:matching_groups:primary", "dialog:matching_groups:cancel"] {
        assert!(footer.contains(name), "{name}: {footer:?}");
    }

    type_into(h, &format!("{scope}:name"), "MIPI CSI");
    for (chooser, id) in [("add_pair", fixture.pairs[0]), ("add_pair", fixture.pairs[1]), ("add_net", fixture.nets[4])] {
        click(h, &format!("{scope}:{chooser}"));
        click(h, &format!("{scope}:{chooser}:{id}"));
    }
    for control in ["skew:enabled", "skew"] {
        reveal(h, &format!("{scope}:{control}"));
    }
    assert!(!painted(h, &format!("{scope}:reference")), "Reference stays hidden on the longest-member basis");
    let unit = window(h).unit;
    type_into(h, &format!("{scope}:tolerance"), &units::edit_label(MM, unit));
    let revision = h.state().session.revision();
    click(h, "dialog:matching_groups:primary");
    wait_for_edit(h);
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", window(h).error);

    let groups = stored(h, fixture.target);
    assert_eq!(groups.len(), 1);
    let id: Uuid = serde_json::from_value(groups[0]["id"].clone()).unwrap();
    assert_eq!(groups[0]["name"], "MIPI CSI");
    let mut members: Vec<Member> = serde_json::from_value(expected["members"].clone()).unwrap();
    members.sort();
    assert_eq!(groups[0]["members"], json!(members), "members are stored sorted: nets, then pairs by ID");
    assert_eq!(groups[0]["tolerance"], json!({"kind": "absolute", "length_nm": MM}));
    assert_eq!(window(h).selected, Some(id), "the created group stays selected");

    let evaluated = report(h).into_iter().find(|group| group["group"] == json!(id)).unwrap();
    assert!(h.query_all_by_label(&status_label(Some(&evaluated))).next().is_some(), "the group list shows {}", evaluated["status"]);
    for row in evaluated["members"].as_array().unwrap() {
        assert_eq!(row["status"], "measured", "every member is routed: {row}");
        let member: Member = serde_json::from_value(row["member"].clone()).unwrap();
        reveal(h, &format!("{scope}:report:{}", member_key(&member)));
        let length = units::label(row["length_nm"].as_i64().unwrap(), unit);
        assert!(h.query_all_by_label(&length).next().is_some(), "length {length} is shown for {row}");
        let cells = member_cells(window(h).member_name(&member), &member, window(h).member_report(&member), unit);
        assert_eq!(cells[2], length);
        assert_eq!(cells[3], units::label(row["deviation_nm"].as_i64().unwrap(), unit));
        assert_eq!(cells[5], member_status(Some(row)).0);
        if matches!(member, Member::Pair { .. }) {
            assert_eq!(cells[4], units::label(row["pair"]["skew_nm"].as_i64().unwrap(), unit));
        }
    }
    // Each part of the form is checked with it scrolled into view, at a large and a small size.
    for size in [egui::vec2(1600., 1000.), egui::vec2(1000., 700.)] {
        h.set_size(size);
        h.run();
        reveal(h, &format!("{scope}:name"));
        assert_unelided(h, true, true);
        reveal(h, &format!("{scope}:skew"));
        assert_unelided(h, false, true);
        let last = window(h).draft.members.last().copied().unwrap();
        reveal(h, &format!("{scope}:report:{}", member_key(&last)));
        assert_unelided(h, false, false);
    }
    h.set_size(egui::vec2(1600., 1000.));
    h.run();

    let revision = h.state().session.revision();
    click(h, &format!("{scope}:remove"));
    wait_for_edit(h);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(stored(h, fixture.target).is_empty());
    assert_eq!(window(h).selected, None, "an empty board leaves a new draft");
}

/// Tolerance and skew edits apply as one `matching_groups.update`, giving the same project as
/// that command from live MCP, and one Undo restores the group.
#[test]
fn tolerance_and_skew_edits_apply_through_the_command_and_undo_in_one_step() {
    let mut fixture = fixture();
    let created = mipi(&fixture);
    edit(&mut fixture.h, matching_groups::CREATE, created.clone());
    let h = &mut fixture.h;
    let before = bytes(h.state());
    let group = stored(h, fixture.target)[0]["id"].clone();
    let mut live = PcbApp::default();
    live.session.open_snapshot(h.state().session.snapshot().unwrap());

    let scope = open(h);
    let unit = window(h).unit;
    type_into(h, &format!("{scope}:tolerance"), &units::edit_label(2 * MM, unit));
    click(h, &format!("{scope}:skew:enabled"));
    type_into(h, &format!("{scope}:skew"), &units::edit_label(100_000, unit));
    let revision = h.state().session.revision();
    click(h, "dialog:matching_groups:primary");
    wait_for_edit(h);
    assert_eq!(h.state().session.revision(), revision + 1, "{:?}", window(h).error);
    let edited = &stored(h, fixture.target)[0];
    assert_eq!(edited["tolerance"], json!({"kind": "absolute", "length_nm": 2 * MM}));
    assert_eq!(edited["max_pair_skew_nm"], 100_000);

    let mut update = created;
    update["group"] = group;
    update["tolerance"]["length_nm"] = json!(2 * MM);
    update["max_pair_skew_nm"] = json!(100_000);
    update["expected_revision"] = json!(live.session.revision());
    live.run(matching_groups::UPDATE, &update);
    assert!(live.message.is_none(), "{:?}", live.message);
    assert_eq!(bytes(h.state()), bytes(&live), "the window and MCP author the same project");

    click(h, "dialog:matching_groups:cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert_eq!(bytes(h.state()), before, "one Undo restores the group");
}

/// An edit the engine refuses shows the engine's message in the window and changes nothing:
/// comparing to the reference member without choosing one. Choosing that basis shows the
/// Reference chooser, which is hidden until then.
#[test]
fn an_engine_refusal_shows_in_the_window_and_changes_nothing() {
    let mut fixture = fixture();
    let created = mipi(&fixture);
    edit(&mut fixture.h, matching_groups::CREATE, created);
    let h = &mut fixture.h;
    let before = bytes(h.state());
    let scope = open(h);
    assert!(!painted(h, &format!("{scope}:reference")), "Reference is hidden on the longest-member basis");
    click(h, &format!("{scope}:basis"));
    click(h, &format!("{scope}:basis:reference"));
    reveal(h, &format!("{scope}:reference"));
    let revision = h.state().session.revision();
    click(h, "dialog:matching_groups:primary");
    wait_for_edit(h);
    let message = Refusal::ReferenceRequired.message();
    assert_eq!(window(h).error.as_deref(), Some(message));
    assert!(h.query_all_by_label(message).next().is_some(), "the refusal is shown");
    assert!(window(h).draft.relative, "the draft is kept");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(bytes(h.state()), before);
}

/// The reference marker follows the report of the saved group, not the draft: a row the report
/// measured as the reference is marked, any other row and a member without a row are not.
#[test]
fn the_reference_marker_follows_the_saved_report() {
    let member = Member::Net { net: Uuid::from_u128(1) };
    let unit = units::Unit::Mm;
    let row = |reference: bool| json!({"member": member, "reference": reference, "status": "measured", "length_nm": MM});
    assert_eq!(member_cells("A".into(), &member, Some(&row(true)), unit)[1], "A (reference)");
    assert_eq!(member_cells("A".into(), &member, Some(&row(false)), unit)[1], "A");
    assert_eq!(member_cells("A".into(), &member, None, unit)[1], "A");
}

/// Reference and pair skew controls follow the draft: Reference shows on the reference basis or
/// while a reference is named, and going back to Longest member clears it; the skew limit shows
/// only with a pair member.
#[test]
fn reference_and_skew_controls_follow_the_draft() {
    let unit = units::Unit::Mm;
    let net = Member::Net { net: Uuid::from_u128(1) };
    let pair = Member::Pair { pair: Uuid::from_u128(2) };
    let mut draft = Draft::new(None, unit);
    draft.members = vec![net];
    assert!(!draft.shows_reference() && !draft.has_pair(), "a new group of nets shows neither");
    draft.set_relative(true);
    assert!(draft.shows_reference());
    draft.reference = Some(net);
    draft.set_relative(false);
    assert_eq!(draft.reference, None, "Longest member clears the reference");
    assert!(!draft.shows_reference());
    draft.reference = Some(net);
    assert!(draft.shows_reference(), "a named reference stays editable on the longest-member basis");
    draft.members.push(pair);
    assert!(draft.has_pair());
}

/// When the board changes under a changed draft, the window is stale and only Discard stays
/// enabled; Discard drops the draft and the window reloads the new board.
#[test]
fn discard_drops_a_changed_draft_over_a_changed_board() {
    let mut fixture = fixture();
    let created = mipi(&fixture);
    edit(&mut fixture.h, matching_groups::CREATE, created.clone());
    let group = stored(&fixture.h, fixture.target)[0]["id"].clone();
    let h = &mut fixture.h;
    // Tall enough that Discard stays in view when the stale-board line appears above the form.
    h.set_size(egui::vec2(1600., 1600.));
    let scope = open(h);
    let unit = window(h).unit;
    type_into(h, &format!("{scope}:tolerance"), &units::edit_label(2 * MM, unit));
    assert!(window(h).changed());
    reveal(h, &format!("{scope}:discard"));

    let mut renamed = created;
    renamed["group"] = group;
    renamed["name"] = json!("Renamed");
    edit(h, matching_groups::UPDATE, renamed);
    h.run();
    assert!(!std::ptr::eq(h.state().session.project().unwrap(), window(h).project.as_ref()), "the window is stale");
    // The stale-board line shortens both columns, which can move Discard out of view again.
    reveal(h, &format!("{scope}:discard"));
    let handles = command(h, "ui.handles", json!({"window": 0, "prefix": format!("{scope}:discard")})).unwrap();
    let discard = handles["handles"].as_array().unwrap().iter().find(|item| item["name"] == format!("{scope}:discard")).cloned();
    assert_eq!(discard.map(|item| item["enabled"].clone()), Some(json!(true)), "{handles}");

    click(h, &format!("{scope}:discard"));
    h.run();
    assert!(!window(h).changed(), "the draft is dropped");
    assert!(std::ptr::eq(h.state().session.project().unwrap(), window(h).project.as_ref()), "the window reloads the changed board");
    assert_eq!(window(h).draft.name, "Renamed");
}

/// A net added to a new draft is named from the net registry before Apply, when the report has
/// no row for it yet: the member list and the Reference chooser show its name, never its ID.
#[test]
fn a_draft_net_is_named_from_the_registry_before_apply() {
    let mut fixture = fixture();
    let net = fixture.nets[4];
    let h = &mut fixture.h;
    let scope = open(h);
    click(h, &format!("{scope}:add_net"));
    click(h, &format!("{scope}:add_net:{net}"));
    let member = Member::Net { net };
    assert!(window(h).member_report(&member).is_none(), "the net is only in the draft");
    let label = window(h).index.as_ref().and_then(|index| index.label(net)).unwrap().to_owned();
    let name = label.strip_suffix(&format!(" · {net}")).unwrap_or_else(|| panic!("chooser label {label}")).to_owned();
    assert_eq!(window(h).member_name(&member), name);

    click(h, &format!("{scope}:basis"));
    click(h, &format!("{scope}:basis:reference"));
    click(h, &format!("{scope}:reference"));
    assert!(painted(h, &format!("{scope}:reference:{}", member_key(&member))), "the Reference chooser offers the net");
    let texts = drawn_texts(h);
    let id = net.to_string();
    assert!(texts.iter().all(|text| !text.contains(&id)), "no drawn text shows the net's ID: {texts:?}");
    assert!(texts.iter().filter(|text| **text == name).count() >= 2, "the member list and the Reference option name {name}: {texts:?}");
}

/// At 1280 by 800 the window opens with the group list, the setup and the selected group's
/// report all in view: the report sits under the group list, left of the setup. Remove member
/// and Discard changes keep a button's own width instead of filling the column.
#[test]
fn setup_and_report_are_in_view_together_at_1280_by_800() {
    let mut fixture = fixture();
    let created = mipi(&fixture);
    edit(&mut fixture.h, matching_groups::CREATE, created);
    let h = &mut fixture.h;
    h.set_size(egui::vec2(1280., 800.));
    h.run();
    let scope = open(h);
    let group = window(h).selected.unwrap();
    let members = window(h).draft.members.clone();
    let visible = [format!("group:{group}"), "name".into(), "filter".into(), "add_net".into(), "tolerance".into()]
        .into_iter()
        .chain(members.iter().map(|member| format!("report:{}", member_key(member))));
    for control in visible {
        assert!(painted(h, &format!("{scope}:{control}")), "{control} is in view when the window opens");
    }
    let filter = rect(h, &format!("{scope}:filter"));
    let list = rect(h, &format!("{scope}:group:{group}"));
    for member in &members {
        let report = rect(h, &format!("{scope}:report:{}", member_key(member)));
        assert!(
            report[0] < filter[0] && report[1] > list[1],
            "the report is under the group list, left of the setup: {report:?} {list:?} {filter:?}"
        );
    }
    for button in ["remove_member", "discard"] {
        reveal(h, &format!("{scope}:{button}"));
        let button_rect = rect(h, &format!("{scope}:{button}"));
        assert!(button_rect[2] < filter[2] / 2., "{button} keeps its own width: {button_rect:?}, column {filter:?}");
    }
}

/// Closing the window scrolled down and opening it again starts both columns at the top, so the
/// group list and the group's name are in view.
#[test]
fn a_reopened_window_starts_scrolled_to_the_top() {
    let mut fixture = fixture();
    let created = mipi(&fixture);
    edit(&mut fixture.h, matching_groups::CREATE, created);
    let h = &mut fixture.h;
    h.set_size(egui::vec2(1000., 520.));
    h.run();
    let scope = open(h);
    let group = window(h).selected.unwrap();
    for anchor in [format!("{scope}:filter"), format!("{scope}:group:{group}")] {
        interact(h, "ui.scroll", json!({"window": 0, "target": {"handle": anchor}, "delta_x": 0, "delta_y": -2000}));
    }
    assert!(!painted(h, &format!("{scope}:name")), "the setup column is scrolled down");
    click(h, "dialog:matching_groups:cancel");
    assert!(matches!(h.state().dialog, Dialog::None));

    let scope = open(h);
    for control in [format!("group:{group}"), "name".into(), "filter".into()] {
        assert!(painted(h, &format!("{scope}:{control}")), "{control} is in view after reopening");
    }
}

/// Typing one character at a time keeps the focus in the name and tolerance fields and leaves them
/// where they are, although the line that says what is still missing changes with each of them:
/// it goes when the tolerance gets a digit and returns when the digit is deleted.
#[test]
fn typing_keeps_the_field_focused_while_the_message_changes() {
    let mut fixture = fixture();
    let h = &mut fixture.h;
    let scope = open(h);
    click(h, &format!("{scope}:add_net"));
    let net = window(h).pages.as_ref().unwrap().positive[0].0;
    click(h, &format!("{scope}:add_net:{net}"));
    for (field, text) in [("name", "RX"), ("tolerance", "0.5 mm")] {
        let handle = format!("{scope}:{field}");
        click(h, &handle);
        let (focused, place) = (h.ctx.memory(|memory| memory.focused()), rect(h, &handle));
        assert!(focused.is_some());
        let same = |h: &mut Harness<'_, PcbApp>, after: &str| {
            assert_eq!(h.ctx.memory(|memory| memory.focused()), focused, "{field} lost the focus after {after}");
            assert_eq!(rect(h, &handle), place, "{field} moved after {after}");
        };
        for character in text.chars() {
            interact(h, "ui.text", json!({"window": 0, "text": character.to_string()}));
            same(h, &format!("{character:?}"));
        }
        for _ in text.chars() {
            interact(h, "ui.key", json!({"window": 0, "key": "Backspace"}));
            same(h, "Backspace");
        }
        interact(h, "ui.text", json!({"window": 0, "text": text}));
    }
    let draft = &window(h).draft;
    assert_eq!((draft.name.as_str(), draft.tolerance.text.as_str()), ("RX", "0.5 mm"));
}

/// Show on board closes the window and marks both ends of a broken route, selecting nothing for
/// a plain gap. Escape dismisses the mark, and so does repairing the route. A measured member
/// offers no such button, and a changed draft disables it.
#[test]
fn show_on_board_marks_the_gap_of_an_unmeasured_member() {
    let mut fixture = fixture();
    let (net, target) = (fixture.nets[4], fixture.target);
    let broken = json!({"kind": "net", "net": net});
    let whole = json!({"kind": "pair", "pair": fixture.pairs[0]});
    let h = &mut fixture.h;
    edit(
        h,
        matching_groups::CREATE,
        json!({"board": target.board, "name": "BUS", "members": [broken, whole], "tolerance": {"kind": "absolute", "length_nm": MM}}),
    );
    // The level track of the last net: both uprights stay, so their tops are the open ends.
    let (level, ends) = {
        let board = h.state().session.project().unwrap().board_view(target).unwrap();
        let track = board.tracks().iter().filter(|track| track.start.x_nm != track.end.x_nm).max_by_key(|track| track.start.x_nm).unwrap();
        (track.id, BTreeSet::from([(track.start.x_nm, track.start.y_nm), (track.end.x_nm, track.end.y_nm)]))
    };
    edit(h, pcbcraft_engine::DELETE_TRACKS, json!({"tracks": [level]}));
    h.run();

    let scope = open(h);
    let group = window(h).groups[0].id;
    click(h, &format!("{scope}:group:{group}"));
    click(h, &format!("{scope}:report:{}", member_key(&serde_json::from_value(whole).unwrap())));
    assert!(!painted(h, &format!("{scope}:show_fault")), "a measured member has no fault");
    click(h, &format!("{scope}:report:{}", member_key(&serde_json::from_value(broken).unwrap())));
    click(h, &format!("{scope}:show_fault"));
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);

    let marked = |h: &Harness<'_, PcbApp>| -> Vec<(BTreeSet<(i64, i64)>, bool)> {
        let app = h.state();
        let board = &app.views.active.board;
        let selection = crate::board_clipboard::selection(board, app.session.project().unwrap());
        board.route_fault.as_ref().map_or_else(Vec::new, |mark| {
            mark.places(target, app.session.revision(), &selection, &app.views.active.inspection)
                .iter()
                .map(|(points, joined)| (points.iter().map(|at| (at.x_nm, at.y_nm)).collect(), *joined))
                .collect()
        })
    };
    assert_eq!(marked(h), [(ends.clone(), true)], "both open ends, joined by a line");
    let canvas = h.ctx.content_rect();
    for (x_nm, y_nm) in &ends {
        let at = h.state().views.active.camera.screen(Point { x_nm: *x_nm, y_nm: *y_nm }, canvas);
        assert!(canvas.contains(at), "{at:?} is in view");
    }
    h.run();
    assert_eq!(marked(h).len(), 1, "the mark stays over later frames");

    // Inspecting a pad changes no editing selection, and still dismisses the mark.
    let view = h.state().views.active.id();
    let pad = {
        let board = h.state().session.project().unwrap().board_view(target).unwrap();
        let footprint = board.footprints().next().unwrap();
        pcbcraft_engine::board::Pad::parse(&footprint.id.to_string(), "1").unwrap()
    };
    let pad = Source::Pad(PadTarget { board: target, pad });
    h.state_mut().views.active.filters.pads = true;
    h.state_mut().select_inspection(view, vec![pad], "add").unwrap();
    h.run();
    assert!(h.state().views.active.board.route_fault.is_none(), "another selection dismisses the mark");

    let scope = open(h);
    click(h, &format!("{scope}:report:{}", member_key(&Member::Net { net })));
    click(h, &format!("{scope}:show_fault"));
    assert_eq!(marked(h).len(), 1);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().views.active.board.route_fault.is_none(), "Escape dismisses the mark");

    let scope = open(h);
    click(h, &format!("{scope}:report:{}", member_key(&Member::Net { net })));
    click(h, &format!("{scope}:show_fault"));
    assert_eq!(marked(h).len(), 1);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(h.state().views.active.board.route_fault.is_none(), "a repaired route drops the mark");
}

/// A schematic view keeps the target of the board it last showed. Show on board neither marks
/// that board nor moves the schematic's camera.
#[test]
fn show_on_board_leaves_a_schematic_view_alone() {
    let mut fixture = fixture();
    let h = &mut fixture.h;
    h.state_mut().views.active.workspace = crate::editor_view::Workspace::Schematic;
    h.run();
    let app = h.state_mut();
    assert!(app.views.active.board.target.is_some());
    let row = json!({"faults": [{"kind": "gap", "points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": MM, "y_nm": 0}], "pads": [], "objects": []}]});
    let origin = |app: &PcbApp| app.views.active.camera.screen(Point { x_nm: 0, y_nm: 0 }, egui::Rect::ZERO);
    let (view, before) = (app.views.active.id(), origin(app));
    app.show_route_fault(view, &row);
    assert!(app.views.active.board.route_fault.is_none());
    h.run();
    assert_eq!(origin(h.state()), before);
}
