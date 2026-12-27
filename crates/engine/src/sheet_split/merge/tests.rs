use super::*;
use crate::{
    CONNECT_PINS, DRAW_WIRE, PLACE_RESISTOR, PLACE_SYMBOL, PLACE_UNIT, SET_SYMBOL_FIELDS, SheetTarget,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        update::{Baseline, SourceCapture, preview},
    },
    error_codes::ErrorCode,
    hierarchy::{ADD_LABEL, CREATE_CHILD},
    library::sources::{LOAD, symbol_digest},
    net_labels,
    persistence::{decode_documents, encode_documents},
    schematic::{GRID_NM, Point, wiring::Terminal},
    session_scope::SessionScope,
    sheet_split::SPLIT,
};

fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

fn resistor(s: &mut Session, sheet: SheetTarget, x: i64, y: i64) -> String {
    apply(s, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":x,"y_nm":y}));
    s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().id()
}

fn pin(symbol: &str, terminal: &str) -> Value {
    json!({"symbol":symbol,"terminal":terminal})
}

fn terminal(symbol: &str, number: &str) -> WireEndpoint {
    WireEndpoint::Terminal(Terminal::parse(&pin(symbol, number)).unwrap())
}

fn connect(s: &mut Session, sheet: SheetTarget, from: Value, to: Value) {
    apply(s, CONNECT_PINS, json!({"sheet":sheet.id(),"from":from,"to":to}));
}

/// Join fixture endpoints with a nonzero route and an orthogonal bend when needed.
fn draw_fixture_wire(s: &mut Session, sheet: SheetTarget, from: WireEndpoint, to: WireEndpoint) {
    let view = s.project().unwrap().for_sheet(sheet).unwrap();
    let start = view.endpoint_position(from).unwrap();
    let end = view.endpoint_position(to).unwrap();
    assert_ne!(start, end, "fixture endpoints must be distinct");
    let bends = if start.x_nm != end.x_nm && start.y_nm != end.y_nm { vec![Point { x_nm: end.x_nm, y_nm: start.y_nm }] } else { Vec::new() };
    apply(s, DRAW_WIRE, json!({"sheet":sheet.id(),"from":from.inspect(),"to":to.inspect(),"bends":bends}));
}

/// Place a text marker and return its stable wire endpoint.
fn text_label(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, at: Point) -> WireEndpoint {
    apply(s, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    WireEndpoint::NetLabel(s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().id)
}

/// Wire a local net name one grid step off the pin, clear of the horizontal fixture routes.
fn local_label(s: &mut Session, sheet: SheetTarget, at_end: WireEndpoint, name: &str) -> String {
    let at = s.project().unwrap().for_sheet(sheet).unwrap().endpoint_position(at_end).unwrap();
    let end = text_label(s, sheet, name, "local", Point { x_nm: at.x_nm, y_nm: at.y_nm + GRID_NM });
    draw_fixture_wire(s, sheet, at_end, end);
    end.inspect()["net_label"].as_str().unwrap().to_owned()
}

/// Create a distinct single-use child with room for fixture wiring.
fn add_child(s: &mut Session, parent: SheetTarget, name: &str) -> SheetTarget {
    apply(s, CREATE_CHILD, json!({"sheet":parent.id(),"name":name,"x_nm":20 * GRID_NM,"y_nm":20 * GRID_NM}));
    s.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target
}

/// Place the bundled ground definition with a power name supplied by the component value.
fn power_marker(s: &mut Session, sheet: SheetTarget, name: &str, at: Point) -> (WireEndpoint, String) {
    let definition = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = symbol_digest(&definition).unwrap();
    apply(
        s,
        PLACE_SYMBOL,
        json!({"sheet":sheet.id(),"library":"power","definition":"gnd","definition_revision":definition.revision(),
            "definition_digest":digest,"value":name,"x_nm":at.x_nm,"y_nm":at.y_nm}),
    );
    let view = s.project().unwrap().for_sheet(sheet).unwrap();
    let id = view.symbols().last().unwrap().id();
    (terminal(&id, "1"), id)
}

/// Verify an actionable conflict instead of the generic netlist refusal. Neither preview
/// nor failed apply may change the exact snapshot or revision.
fn assert_named_merge_refusal(s: &mut Session, child: SheetTarget, name: &str, parent: &str, moved: &str) {
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let params = json!({"sheet":child.id(),"expected_revision":revision});
    let body = &s.execute(PREVIEW_MERGE, &params).unwrap()["merge_preview"];
    assert_eq!(body["can_merge"], json!(false));
    assert_eq!(body["local_label_conflicts"], json!([{"name":name,"parent_labels":[parent],"child_labels":[moved]}]));
    assert!(body.get("refusal").is_none());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let error = s.apply(MERGE, &params).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.to_string().contains(&format!("sheet-local name(s): {name}")), "{error}");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

fn snapshot_part_summary(project: &Project) -> Vec<(String, String, String)> {
    let mut rows: Vec<_> =
        project.all_symbols().map(|symbol| (symbol.component_id(), project.reference(symbol), project.value(symbol).to_owned())).collect();
    rows.sort();
    rows
}

/// Maps each terminal-bearing net's sorted terminals to its persistent ID, if assigned.
/// Nets without terminals are skipped.
fn terminal_net_ids(project: &Project) -> BTreeMap<Vec<Terminal>, Option<Uuid>> {
    let graph = project.electrical_connectivity();
    let persistent = project.persistent_net_ids().unwrap();
    let mut out = BTreeMap::new();
    for (index, terminals) in graph.nets.iter().enumerate() {
        if terminals.is_empty() {
            continue;
        }
        let mut sorted = terminals.clone();
        sorted.sort();
        out.insert(sorted, persistent.get(index).copied().flatten());
    }
    out
}

/// Start -> split -> merge restores part instance IDs, designators, fields, persistent net
/// IDs, coordinates, and produces a no-op board update preview for both named and unnamed
/// boundary nets. One undo restores pre-merge content without rewinding the allocation watermark.
#[test]
fn split_then_merge_restores_identities_nets_and_board_noop() {
    for named in [true, false] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        let main = s.project().unwrap().sheet_target();
        let r1 = resistor(&mut s, main, 0, 0);
        let r2 = resistor(&mut s, main, 40 * GRID_NM, 0);
        connect(&mut s, main, pin(&r1, "2"), pin(&r2, "1"));
        apply(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":main.id(),"symbol":r1,"reference":"R1","value":"10k","x_nm":0,"y_nm":0}));
        if named {
            local_label(&mut s, main, terminal(&r2, "1"), "SIG");
        }
        let parts: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.component_id()).collect();
        let definition = basic_components("resistor-0402").unwrap();
        for (index, part) in parts.iter().enumerate() {
            apply(
                &mut s,
                ASSIGN_FOOTPRINT,
                json!({"component":part,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
            );
            apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":index as i64 * 8_000_000,"y_nm":2_000_000}));
        }

        let start = s.snapshot().unwrap();
        let start_parts = snapshot_part_summary(&start);
        let start_nets = terminal_net_ids(&start);
        let capture = |project: &Project, id: u128| {
            let source = SourceCapture { capture_id: Uuid::from_u128(id), content_digest: "a".repeat(64) };
            Baseline::proposed(project, &Baseline::current_choices(project), source).unwrap()
        };
        let accepted = capture(&start, 1);

        apply(&mut s, SPLIT, json!({"sheet":main.id(),"items":{"symbols":[r1.clone()],"wires":[]},"name":"Child"}));
        let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
        let pre_merge = s.snapshot().unwrap();
        let pre_merge_rev = s.revision();

        let report = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id(),"expected_revision":pre_merge_rev})).unwrap();
        assert_eq!(report["revision"], json!(pre_merge_rev));
        assert!(Arc::ptr_eq(&pre_merge, &s.snapshot().unwrap()), "preview must not mutate");
        let preview_body = &report["merge_preview"];
        assert_eq!(preview_body["can_merge"], json!(true));
        assert_eq!(preview_body["sheet"], json!(child.id()));
        assert_eq!(preview_body["parent_sheet"], json!(main.id()));
        assert_eq!(preview_body["symbols"].as_array().map(Vec::len), Some(1));
        assert_eq!(preview_body["symbols"][0]["symbol"], json!(r1));
        assert_eq!(preview_body["removed_ports"].as_array().map(Vec::len), Some(1));
        assert_eq!(preview_body["offset"], json!({"x_nm":0,"y_nm":0}));
        assert_eq!(preview_body["local_label_conflicts"], json!([]));
        assert_eq!(preview_body["designator_clashes"], json!([]));

        apply(&mut s, MERGE, json!({"sheet":child.id()}));
        let after = s.snapshot().unwrap();
        assert_eq!(after.sheets().len(), 1);
        assert!(after.for_sheet(main).unwrap().sheet_symbols().is_empty());
        assert_eq!(snapshot_part_summary(&after), start_parts);
        assert_eq!(terminal_net_ids(&after), start_nets);
        let main_view = after.for_sheet(main).unwrap();
        let moved_r1 = main_view.symbols().iter().find(|sym| sym.id() == r1).unwrap();
        assert_eq!(moved_r1.position, Point { x_nm: 0, y_nm: 0 });

        let update = preview(&accepted, &capture(&after, 2)).unwrap();
        assert!(update.is_noop(), "named={named}: {:?} {:?}", update.removed_nets, update.added_nets);

        let merged_docs = encode_documents(after.clone()).unwrap();
        let reopened = decode_documents(&merged_docs).unwrap();
        assert_eq!(encode_documents(reopened).unwrap(), merged_docs);

        s.apply("edit.undo", &Value::Null).unwrap();
        let undone = s.snapshot().unwrap();
        assert_eq!(undone.numeric_id_high_water, after.numeric_id_high_water);
        crate::assert_same_content(&pre_merge, &undone);
        s.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), merged_docs);
    }
}

/// Merging refuses root sheets, unknown IDs, nested child sheets (until their children are
/// merged first), multi-use child sheets, and stale revisions without mutating the project.
#[test]
fn merge_refuses_root_multi_use_and_nested_children() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let r1 = resistor(&mut s, main, 0, 0);
    let r2 = resistor(&mut s, main, 40 * GRID_NM, 0);
    connect(&mut s, main, pin(&r1, "2"), pin(&r2, "1"));

    // Root sheet is refused.
    let before = s.snapshot().unwrap();
    let err = s.execute(PREVIEW_MERGE, &json!({"sheet":main.id()})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // Unknown UUID is refused.
    let err = s.execute(PREVIEW_MERGE, &json!({"sheet":Uuid::from_u128(999)})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::NotFound);

    // Split main -> Child -> Grandchild.
    apply(&mut s, SPLIT, json!({"sheet":main.id(),"items":{"symbols":[r1.clone()],"wires":[]},"name":"Child"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    apply(&mut s, CREATE_CHILD, json!({"sheet":child.id(),"name":"Grandchild","x_nm":20 * GRID_NM,"y_nm":20 * GRID_NM}));
    let grandchild = s.project().unwrap().sheets().find(|sheet| sheet.name == "Grandchild").unwrap().target;

    // Stale revision on MERGE is refused.
    let stale = s.apply(MERGE, &json!({"sheet":grandchild.id(),"expected_revision":s.revision().saturating_sub(1)})).unwrap_err();
    assert_eq!(stale.code(), ErrorCode::StaleRevision);

    // Child with its own child sheet is refused (one level at a time).
    let err = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert!(err.to_string().contains("child sheets"), "{err}");

    // Merging grandchild first unblocks merging child.
    apply(&mut s, MERGE, json!({"sheet":grandchild.id()}));
    // A merge into a non-root parent still publishes the canonical root projection.
    assert_eq!(s.project().unwrap().sheet_target(), main);
    assert_eq!(s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"]["can_merge"], json!(true));

    // A child placed more than once is refused.
    let mut multi = crate::Project::clone(&s.snapshot().unwrap());
    let duplicate = multi.sheets[0].subsheets[0].clone();
    Arc::make_mut(&mut Arc::make_mut(&mut multi.sheets)[0].subsheets).push(crate::hierarchy::SheetSymbol { id: duplicate.id + 1000, ..duplicate });
    let err = merge_plan(&multi, child.id()).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert!(err.to_string().contains("more than once"), "{err}");
}

/// Two separate nets sharing a local label name across parent and child are listed in the
/// dry run and refused on apply. Two local labels on the same net (connected via a port)
/// are not a conflict.
#[test]
fn merge_reports_and_refuses_local_label_name_conflicts() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let r1 = resistor(&mut s, main, 0, 0);
    let r2 = resistor(&mut s, main, 40 * GRID_NM, 0);
    connect(&mut s, main, pin(&r1, "2"), pin(&r2, "1"));

    apply(&mut s, SPLIT, json!({"sheet":main.id(),"items":{"symbols":[r1.clone()],"wires":[]},"name":"Child"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;

    // Place local label "CLK" on two DIFFERENT nets: r2 pin 2 (parent) and r1 pin 1 (child).
    let parent_label = local_label(&mut s, main, terminal(&r2, "2"), "CLK");
    let child_label = local_label(&mut s, child, terminal(&r1, "1"), "CLK");

    let before = s.snapshot().unwrap();
    let report = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    let body = &report["merge_preview"];
    assert_eq!(body["can_merge"], json!(false));
    let conflicts = body["local_label_conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0]["name"], json!("CLK"));
    assert_eq!(conflicts[0]["parent_labels"], json!([parent_label]));
    assert_eq!(conflicts[0]["child_labels"], json!([child_label]));

    let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":s.revision()})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert!(err.to_string().contains("CLK"), "{err}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // Rename the child label to remove the conflict, and add matching "SIG" labels on the
    // SAME shared net across parent and child -> no conflict, merge succeeds.
    apply(&mut s, net_labels::DELETE, json!({"sheet":child.id(),"id":child_label}));
    local_label(&mut s, main, terminal(&r2, "1"), "SIG");
    local_label(&mut s, child, terminal(&r1, "2"), "SIG");
    let clean = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    assert_eq!(clean["merge_preview"]["can_merge"], json!(true));
    assert_eq!(clean["merge_preview"]["local_label_conflicts"], json!([]));
    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    assert_eq!(s.project().unwrap().sheets().len(), 1);
}

/// Local text conflicts with global text on either side, even when one or both name groups
/// have no terminals. Floating groups still have independent connectivity identities.
#[test]
fn merge_refuses_local_global_label_collisions_in_both_directions() {
    for styles in [["local", "global"], ["global", "local"]] {
        for wired in [[true, true], [true, false], [false, true], [false, false]] {
            let mut s = Session::default();
            s.apply("project.new", &json!({})).unwrap();
            let parent = s.project().unwrap().sheet_target();
            let child = add_child(&mut s, parent, "Child");
            let mut ends = Vec::new();
            for (i, sheet) in [parent, child].into_iter().enumerate() {
                let x = i as i64 * 40 * GRID_NM;
                let marker = text_label(&mut s, sheet, "VCC", styles[i], Point { x_nm: x, y_nm: 4 * GRID_NM });
                if wired[i] {
                    let r = resistor(&mut s, sheet, x, 0);
                    draw_fixture_wire(&mut s, sheet, terminal(&r, "1"), marker);
                }
                ends.push(marker);
            }
            let graph = s.project().unwrap().borrowed_electrical_connectivity();
            let a = graph.net_index_for_endpoint(ends[0]).unwrap();
            let b = graph.net_index_for_endpoint(ends[1]).unwrap();
            assert_ne!(a, b);
            assert_eq!([!graph.nets[a].is_empty(), !graph.nets[b].is_empty()], wired);
            assert_named_merge_refusal(
                &mut s,
                child,
                "VCC",
                ends[0].inspect()["net_label"].as_str().unwrap(),
                ends[1].inspect()["net_label"].as_str().unwrap(),
            );
        }
    }
}

/// A native supply symbol participates in the same local name check regardless of which
/// sheet it is on, even when the local label has no terminals and the supply is unwired.
#[test]
fn merge_refuses_local_power_name_collisions_in_both_directions() {
    for power_on_child in [false, true] {
        for local_wired in [false, true] {
            for power_wired in [false, true] {
                let mut s = Session::default();
                s.apply("project.new", &json!({})).unwrap();
                let parent = s.project().unwrap().sheet_target();
                let child = add_child(&mut s, parent, "Child");
                let (local_sheet, supply_sheet) = if power_on_child { (parent, child) } else { (child, parent) };
                let local = text_label(&mut s, local_sheet, "GND", "local", Point { x_nm: 0, y_nm: 4 * GRID_NM });
                let (power, symbol) = power_marker(&mut s, supply_sheet, "GND", Point { x_nm: 40 * GRID_NM, y_nm: 4 * GRID_NM });
                if local_wired {
                    let r = resistor(&mut s, local_sheet, 0, 0);
                    draw_fixture_wire(&mut s, local_sheet, terminal(&r, "1"), local);
                }
                if power_wired {
                    let r = resistor(&mut s, supply_sheet, 40 * GRID_NM, 0);
                    draw_fixture_wire(&mut s, supply_sheet, terminal(&r, "1"), power);
                }
                let graph = s.project().unwrap().borrowed_electrical_connectivity();
                let a = graph.net_index_for_endpoint(local).unwrap();
                let b = graph.net_index_for_endpoint(power).unwrap();
                assert_ne!(a, b);
                assert_eq!(graph.nets[a].len(), usize::from(local_wired));
                assert_eq!(graph.nets[b].len(), 1 + usize::from(power_wired));
                let id = local.inspect()["net_label"].as_str().unwrap().to_owned();
                let (parent_id, child_id) = if power_on_child { (&id, &symbol) } else { (&symbol, &id) };
                assert_named_merge_refusal(&mut s, child, "GND", parent_id, child_id);
            }
        }
    }
}

/// A hierarchical label on the retained parent still owns its name in a three-level tree.
/// A local or global label folded in from the leaf must not join its independent net to it.
#[test]
fn merge_refuses_leaf_labels_colliding_with_a_retained_parent_port() {
    for style in ["local", "global"] {
        for child_wired in [false, true] {
            let mut s = Session::default();
            s.apply("project.new", &json!({})).unwrap();
            let root = s.project().unwrap().sheet_target();
            let parent = add_child(&mut s, root, "Parent");
            let child = add_child(&mut s, parent, "Child");
            apply(&mut s, ADD_LABEL, json!({"sheet":parent.id(),"name":"SIG","direction":"input","x_nm":0,"y_nm":4 * GRID_NM}));
            let view = s.project().unwrap().for_sheet(parent).unwrap();
            let port = view.hierarchical_labels()[0].id;
            let r = resistor(&mut s, parent, 0, 0);
            draw_fixture_wire(&mut s, parent, terminal(&r, "1"), WireEndpoint::Label(port));
            let moved = text_label(&mut s, child, "SIG", style, Point { x_nm: 40 * GRID_NM, y_nm: 4 * GRID_NM });
            if child_wired {
                let r = resistor(&mut s, child, 40 * GRID_NM, 0);
                draw_fixture_wire(&mut s, child, terminal(&r, "1"), moved);
            }
            let graph = s.project().unwrap().borrowed_electrical_connectivity();
            let a = graph.net_index_for_endpoint(WireEndpoint::Label(port)).unwrap();
            assert_eq!(graph.net_index_for_endpoint(WireEndpoint::SheetPin(port)), Some(a));
            let b = graph.net_index_for_endpoint(moved).unwrap();
            assert_ne!(a, b);
            assert_eq!(graph.nets[a].len(), 1);
            assert_eq!(graph.nets[b].len(), usize::from(child_wired));
            assert_named_merge_refusal(&mut s, child, "SIG", &format!("label-{port}"), moved.inspect()["net_label"].as_str().unwrap());
        }
    }
}

/// A same-name child hierarchical port that disappears is not a name participant. Its
/// empty group can vanish without shorting or removing the retained parent's own port.
#[test]
fn merge_ignores_the_removal_of_a_same_name_child_port() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let root = s.project().unwrap().sheet_target();
    let parent = add_child(&mut s, root, "Parent");
    let child = add_child(&mut s, parent, "Child");
    let [kept, removed] = [parent, child].map(|sheet| {
        apply(&mut s, ADD_LABEL, json!({"sheet":sheet.id(),"name":"SIG","direction":"input","x_nm":0,"y_nm":0}));
        s.project().unwrap().for_sheet(sheet).unwrap().hierarchical_labels()[0].id
    });
    let before = s.project().unwrap().borrowed_electrical_connectivity();
    let a = before.net_index_for_endpoint(WireEndpoint::Label(kept)).unwrap();
    let b = before.net_index_for_endpoint(WireEndpoint::Label(removed)).unwrap();
    assert_ne!(a, b);
    assert!(before.nets[a].is_empty() && before.nets[b].is_empty());
    let report = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    let preview = &report["merge_preview"];
    assert_eq!(preview["can_merge"], json!(true), "{preview}");
    assert_eq!(preview["local_label_conflicts"], json!([]));
    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let after = s.project().unwrap().borrowed_electrical_connectivity();
    let net = after.net_index_for_endpoint(WireEndpoint::Label(kept)).unwrap();
    assert_eq!(after.net_index_for_endpoint(WireEndpoint::SheetPin(kept)), Some(net));
    assert_eq!(after.net_index_for_endpoint(WireEndpoint::Label(removed)), None);
    assert_eq!(after.net_index_for_endpoint(WireEndpoint::SheetPin(removed)), None);
}

/// Repeated global names are safe when they already share a single group: two floating
/// global labels (zero terminals) or a global label and an actual power symbol.
#[test]
fn merge_allows_same_net_global_markers_with_or_without_terminals() {
    for power in [false, true] {
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        let parent = s.project().unwrap().sheet_target();
        let child = add_child(&mut s, parent, "Child");
        let a = text_label(&mut s, parent, "GND", "global", Point { x_nm: 0, y_nm: 0 });
        let at = Point { x_nm: 40 * GRID_NM, y_nm: 0 };
        let b = if power { power_marker(&mut s, child, "GND", at).0 } else { text_label(&mut s, child, "GND", "global", at) };
        let before = s.project().unwrap().borrowed_electrical_connectivity();
        let net = before.net_index_for_endpoint(a).unwrap();
        assert_eq!(before.net_index_for_endpoint(b), Some(net));
        assert_eq!(before.nets[net].len(), usize::from(power));
        let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
        assert_eq!(preview["merge_preview"]["local_label_conflicts"], json!([]));
        assert_eq!(preview["merge_preview"]["can_merge"], json!(true), "{preview}");
        apply(&mut s, MERGE, json!({"sheet":child.id()}));
        let project = s.project().unwrap();
        assert_eq!(project.sheets().len(), 1);
        let after = project.borrowed_electrical_connectivity();
        let net = after.net_index_for_endpoint(a).unwrap();
        assert_eq!(after.net_index_for_endpoint(b), Some(net));
        assert_eq!(after.nets[net].len(), usize::from(power));
    }
}

/// Even without a repeated name, folding a floating label onto a parent wire endpoint would
/// short two previously independent groups. The final netlist guard must refuse it.
#[test]
fn merge_guard_refuses_a_floating_label_contact_short() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, parent, "Child");
    let r = resistor(&mut s, parent, 0, 0);
    let pin = terminal(&r, "1");
    local_label(&mut s, parent, pin, "PARENT");
    let at = s.project().unwrap().for_sheet(parent).unwrap().endpoint_position(pin).unwrap();
    let moved = text_label(&mut s, child, "FLOATING", "local", at);
    let before = s.snapshot().unwrap();
    let graph = before.borrowed_electrical_connectivity();
    let a = graph.net_index_for_endpoint(pin).unwrap();
    let b = graph.net_index_for_endpoint(moved).unwrap();
    assert_ne!(a, b);
    assert!(graph.nets[b].is_empty());
    let revision = s.revision();
    let params = json!({"sheet":child.id(),"expected_revision":revision});
    let report = s.execute(PREVIEW_MERGE, &params).unwrap();
    let body = &report["merge_preview"];
    assert_eq!(body["offset"], json!({"x_nm":0,"y_nm":0}));
    assert_eq!(body["local_label_conflicts"], json!([]));
    assert_eq!(body["can_merge"], json!(false));
    assert!(body["refusal"].as_str().unwrap().contains("would change the netlist"));
    let error = s.apply(MERGE, &params).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.to_string().contains("would change the netlist"), "{error}");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Distinct part instances sharing a designator across parent and child are refused with the
/// clash listed (never re-annotated silently), whereas separate units of one part instance
/// merge cleanly.
#[test]
fn merge_refuses_designator_clash_and_allows_split_units() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let r1 = resistor(&mut s, main, 0, 0);
    let r2 = resistor(&mut s, main, 40 * GRID_NM, 0);
    apply(&mut s, SPLIT, json!({"sheet":main.id(),"items":{"symbols":[r1.clone()],"wires":[]},"name":"Child"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;

    // Force a duplicate designator "R1" onto the distinct part instance on parent.
    let mut dup = (*s.snapshot().unwrap()).clone();
    let r2_comp = dup.for_sheet(main).unwrap().symbols().iter().find(|sym| sym.id() == r2).unwrap().component;
    Arc::make_mut(&mut dup.components).get_mut(&r2_comp).unwrap().reference = "R1".into();
    s.open_snapshot(Arc::new(dup));

    let before = s.snapshot().unwrap();
    let preview_body = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview_body["can_merge"], json!(false));
    assert_eq!(preview_body["designator_clashes"].as_array().map(Vec::len), Some(1));
    assert_eq!(preview_body["designator_clashes"][0]["reference"], json!("R1"));

    let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":s.revision()})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert!(err.to_string().contains("R1"), "{err}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // Now test a multi-unit part whose units sit on parent and child (same component ID).
    let mut u = Session::default();
    u.apply("project.new", &json!({})).unwrap();
    let u_main = u.project().unwrap().sheet_target();
    u.execute(
        LOAD,
        &json!({"source":"merge-units","documents":{
            "library.json":r#"{"format":"pcbcraft-library/1","id":"merge-units","name":"Merge unit tests","license":"MIT OR Apache-2.0"}"#,
            "symbols/dual-amplifier.json":include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let d = u.libraries().latest_symbol("merge-units", "dual-amplifier").unwrap();
    let digest = symbol_digest(&d).unwrap();
    apply(
        &mut u,
        PLACE_SYMBOL,
        json!({"sheet":u_main.id(),"library":"merge-units","definition":"dual-amplifier",
            "definition_revision":d.revision(),"definition_digest":digest,"unit":"a","x_nm":0,"y_nm":0}),
    );
    let unit_a = u.project().unwrap().symbols()[0].clone();
    apply(&mut u, PLACE_UNIT, json!({"sheet":u_main.id(),"component":unit_a.component_id(),"unit":"b","x_nm":40 * GRID_NM,"y_nm":0}));
    apply(&mut u, SPLIT, json!({"sheet":u_main.id(),"items":{"symbols":[unit_a.id()],"wires":[]},"name":"Half"}));
    let half = u.project().unwrap().sheets().find(|sheet| sheet.name == "Half").unwrap().target;
    let half_preview = &u.execute(PREVIEW_MERGE, &json!({"sheet":half.id()})).unwrap()["merge_preview"];
    assert_eq!(half_preview["can_merge"], json!(true));
    assert_eq!(half_preview["designator_clashes"], json!([]));
    apply(&mut u, MERGE, json!({"sheet":half.id()}));
    assert_eq!(u.project().unwrap().sheets().len(), 1);
    assert_eq!(u.project().unwrap().symbols().len(), 2);
}

/// Manually created child sheets whose objects collide with parent coordinates are shifted
/// onto a grid-aligned offset right of the parent's objects, and a child port joined only
/// through a local net label on the child stays connected after merge.
#[test]
fn merge_offsets_overlapping_manual_child_and_preserves_unwired_port_label() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let parent_r = resistor(&mut s, main, 0, 0);
    apply(&mut s, CREATE_CHILD, json!({"sheet":main.id(),"name":"Manual","x_nm":20 * GRID_NM,"y_nm":0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Manual").unwrap().target;

    // Place a resistor at the exact same (0, 0) coordinate on the child sheet.
    let child_r = resistor(&mut s, child, 0, 0);
    // Add hierarchical label "ENABLE" on child (unwired inside child) and a local label
    // "ENABLE" wired to child_r pin 1.
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"ENABLE","direction":"input","x_nm":-10 * GRID_NM,"y_nm":0}));
    local_label(&mut s, child, terminal(&child_r, "1"), "ENABLE");
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    draw_fixture_wire(&mut s, main, terminal(&parent_r, "2"), WireEndpoint::SheetPin(port_id));

    let report = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    let offset_x = report["merge_preview"]["offset"]["x_nm"].as_i64().unwrap();
    assert!(offset_x > 0 && offset_x % GRID_NM == 0, "expected positive grid offset, got {offset_x}");
    assert_eq!(report["merge_preview"]["offset"]["y_nm"], json!(0));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let project = s.project().unwrap();
    assert_eq!(project.sheets().len(), 1);
    let moved_child_r = project.symbols().iter().find(|sym| sym.id() == child_r).unwrap();
    assert_eq!(moved_child_r.position, Point { x_nm: offset_x, y_nm: 0 });
    let graph = project.electrical_connectivity();
    let net_a = graph.net_index_for_endpoint(terminal(&parent_r, "2")).expect("parent terminal must belong to a net");
    let net_b = graph.net_index_for_endpoint(terminal(&child_r, "1")).expect("child terminal must belong to a net");
    assert_eq!(net_a, net_b, "ENABLE net must stay connected after removing the port");
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
}

/// Child wires move into the parent as they are, so a wire locked against Clean Up Wires on
/// the child stays locked after the merge and after a save and reopen; unlocked ones stay unlocked.
#[test]
fn merge_keeps_the_lock_of_moved_child_wires() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Locked");
    let r1 = resistor(&mut s, child, 0, 0);
    let r2 = resistor(&mut s, child, 40 * GRID_NM, 0);
    let r3 = resistor(&mut s, child, 80 * GRID_NM, 0);
    connect(&mut s, child, pin(&r1, "2"), pin(&r2, "1"));
    connect(&mut s, child, pin(&r2, "2"), pin(&r3, "1"));
    let ids: Vec<String> = s.project().unwrap().for_sheet(child).unwrap().wires().iter().map(Wire::id).collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    apply(&mut s, crate::wire::lock::SET_WIRES_LOCKED, json!({"sheet":child.id(),"items":{"symbols":[],"wires":[&ids[0]]},"locked":true}));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let locks = |project: &Project| -> Vec<(String, bool)> {
        ids.iter().map(|id| (id.clone(), project.wires().iter().find(|wire| &wire.id() == id).unwrap().locked())).collect()
    };
    let project = s.project().unwrap();
    assert_eq!(project.sheets().len(), 1);
    let expected = vec![(ids[0].clone(), true), (ids[1].clone(), false)];
    assert_eq!(locks(project), expected);
    let reopened = decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(locks(&reopened), expected);
}

/// A read-only session runs `schematic.preview_merge_sheet` identically to a full session
/// and refuses `schematic.merge_sheet` as out of scope.
#[test]
fn read_only_session_allows_preview_merge_and_refuses_merge() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let r1 = resistor(&mut s, main, 0, 0);
    let r2 = resistor(&mut s, main, 40 * GRID_NM, 0);
    connect(&mut s, main, pin(&r1, "2"), pin(&r2, "1"));
    apply(&mut s, SPLIT, json!({"sheet":main.id(),"items":{"symbols":[r1],"wires":[]},"name":"Child"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;

    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(s.snapshot().unwrap());
    let params = json!({"sheet":child.id()});
    assert_eq!(reader.execute(PREVIEW_MERGE, &params).unwrap()["merge_preview"], s.execute(PREVIEW_MERGE, &params).unwrap()["merge_preview"]);
    let err = reader.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":reader.revision()})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::OutOfScope);
}

/// A net whose only name came from a removed child port is listed in `renamed_nets` during
/// preview and reverts to a generated number after merge while keeping its terminals joined.
#[test]
fn merge_reports_port_only_net_name_reversion() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let parent_r = resistor(&mut s, main, 0, 0);
    apply(&mut s, CREATE_CHILD, json!({"sheet":main.id(),"name":"Manual","x_nm":20 * GRID_NM,"y_nm":0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Manual").unwrap().target;
    let child_r = resistor(&mut s, child, 40 * GRID_NM, 0);
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"ENABLE","direction":"input","x_nm":20 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    draw_fixture_wire(&mut s, main, terminal(&parent_r, "2"), WireEndpoint::SheetPin(port_id));
    draw_fixture_wire(&mut s, child, WireEndpoint::Label(port_id), terminal(&child_r, "1"));

    let report = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    let body = &report["merge_preview"];
    assert_eq!(body["can_merge"], json!(true));
    assert_eq!(body["renamed_nets"], json!([{"port":"ENABLE","net":"ENABLE"}]));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let graph = s.project().unwrap().electrical_connectivity();
    let net_a = graph.net_index_for_endpoint(terminal(&parent_r, "2")).unwrap();
    let net_b = graph.net_index_for_endpoint(terminal(&child_r, "1")).unwrap();
    assert_eq!(net_a, net_b);
    assert!(graph.net_names(net_a).is_empty(), "port-only net should revert to generated name");
}

/// Standalone drawings move back onto the parent sheet unchanged, never cause a shift, move by
/// the same offset as the objects that do, and a merge past the per-sheet limit is refused in
/// preview and apply without changing the project.
#[test]
fn merge_moves_standalone_drawings_with_the_child() {
    use crate::sheet_graphics::{ADD as ADD_GRAPHIC, MAX_GRAPHICS, Shape, SheetGraphic};

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let r1 = resistor(&mut s, main, 0, 0);
    resistor(&mut s, main, 40 * GRID_NM, 0);
    let frame =
        |x: i64| json!({"kind":"rectangle","start":{"x_nm":x * GRID_NM,"y_nm":-10 * GRID_NM},"end":{"x_nm":(x + 20) * GRID_NM,"y_nm":10 * GRID_NM}});
    // The two frames share a side, as boxes around neighbouring blocks do.
    for x in [-10, 10] {
        apply(&mut s, ADD_GRAPHIC, json!({"sheet":main.id(),"shape":frame(x),"style":"dashed"}));
    }
    let drawn = s.project().unwrap().graphics().to_vec();
    apply(&mut s, SPLIT, json!({"sheet":main.id(),"items":{"symbols":[r1],"wires":[],"graphics":[drawn[0].object_id()]},"name":"Child"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    assert_eq!(s.project().unwrap().for_sheet(child).unwrap().graphics(), &drawn[..1]);
    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    assert_eq!(preview["merge_preview"]["can_merge"], json!(true), "{preview}");
    assert_eq!(preview["merge_preview"]["graphics"], json!([drawn[0].object_id()]));
    assert_eq!(preview["merge_preview"]["offset"], json!({"x_nm":0,"y_nm":0}), "a shared corner causes no shift");
    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    assert_eq!(s.project().unwrap().graphics(), &drawn[..]);

    // A child symbol on a parent symbol's position shifts right, and its drawing goes with it.
    let manual = add_child(&mut s, main, "Manual");
    resistor(&mut s, manual, 0, 0);
    apply(&mut s, ADD_GRAPHIC, json!({"sheet":manual.id(),"shape":frame(-10)}));
    let before: SheetGraphic = s.project().unwrap().for_sheet(manual).unwrap().graphics()[0].clone();
    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":manual.id()})).unwrap();
    let dx = preview["merge_preview"]["offset"]["x_nm"].as_i64().unwrap();
    assert!(dx > 0, "{preview}");
    apply(&mut s, MERGE, json!({"sheet":manual.id()}));
    let moved = s.project().unwrap().graphics().iter().find(|graphic| graphic.id == before.id).unwrap().clone();
    let (Shape::Rectangle { start: old, .. }, Shape::Rectangle { start: new, .. }) = (&before.shape, &moved.shape) else {
        panic!("expected rectangles: {moved:?}")
    };
    assert_eq!((new.x_nm - old.x_nm, new.y_nm - old.y_nm), (dx, 0));

    // One drawing more than a sheet holds is refused, and nothing changes.
    let full = add_child(&mut s, main, "Full");
    let mut project = s.project().unwrap().clone();
    let template = moved;
    for sheet in Arc::make_mut(&mut project.sheets) {
        let count = match sheet.sheet_id {
            id if id == main.id() => MAX_GRAPHICS,
            id if id == full.id() => 1,
            _ => continue,
        };
        sheet.graphics = Arc::new(
            (0..count as u64)
                .map(|index| SheetGraphic { id: 1_000_000 + index + if count == 1 { 500_000 } else { 0 }, ..template.clone() })
                .collect(),
        );
    }
    s.open_snapshot(Arc::new(project));
    let (snapshot, revision) = (s.snapshot().unwrap(), s.revision());
    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":full.id()})).unwrap();
    assert!(preview["merge_preview"]["refusal"].as_str().is_some_and(|refusal| refusal.contains("drawings")), "{preview}");
    let error = s.apply(MERGE, &json!({"sheet":full.id(),"expected_revision":revision})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::CapExceeded);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// Free text notes move back onto the parent sheet with their identities and attributes
/// intact, shift when a manual child overlaps parent objects, and refuse merges that would
/// exceed the per-sheet text limit without changing the project.
#[test]
fn merge_preserves_text_notes_across_split_and_offsets_manual_notes() {
    use crate::sheet_text::{ADD as ADD_TEXT, MAX_TEXTS};

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let r1 = resistor(&mut s, main, 0, 0);
    let r2 = resistor(&mut s, main, 40 * GRID_NM, 0);
    connect(&mut s, main, pin(&r1, "2"), pin(&r2, "1"));
    apply(&mut s, ADD_TEXT, json!({"sheet":main.id(),"text":"TP1","x_nm":10 * GRID_NM,"y_nm":10 * GRID_NM,"rotation":90}));
    let original_note = s.project().unwrap().texts()[0].clone();

    apply(&mut s, SPLIT, json!({"sheet":main.id(),"items":{"symbols":[r1],"wires":[],"texts":[original_note.object_id()]},"name":"Child"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    assert!(s.project().unwrap().texts().is_empty());
    assert_eq!(s.project().unwrap().for_sheet(child).unwrap().texts(), std::slice::from_ref(&original_note));

    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    assert_eq!(preview["merge_preview"]["can_merge"], json!(true));
    assert_eq!(preview["merge_preview"]["texts"], json!([original_note.object_id()]));
    assert_eq!(preview["merge_preview"]["offset"], json!({"x_nm":0,"y_nm":0}));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    assert_eq!(s.project().unwrap().texts(), std::slice::from_ref(&original_note));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(s.project().unwrap().texts().is_empty());
    assert_eq!(s.project().unwrap().for_sheet(child).unwrap().texts(), std::slice::from_ref(&original_note));
    apply(&mut s, MERGE, json!({"sheet":child.id()}));

    // A manual child with a text note at the same anchor as a parent note shifts right cleanly.
    let manual = add_child(&mut s, main, "ManualNotes");
    apply(&mut s, ADD_TEXT, json!({"sheet":manual.id(),"text":"Child note","x_nm":10 * GRID_NM,"y_nm":10 * GRID_NM}));
    let child_note_id = s.project().unwrap().for_sheet(manual).unwrap().texts()[0].id;
    let manual_preview = s.execute(PREVIEW_MERGE, &json!({"sheet":manual.id()})).unwrap();
    let dx = manual_preview["merge_preview"]["offset"]["x_nm"].as_i64().unwrap();
    assert!(dx > 0, "overlapping child text note must shift right: {manual_preview}");
    assert_eq!(manual_preview["merge_preview"]["texts"], json!([format!("text-{child_note_id}")]));
    apply(&mut s, MERGE, json!({"sheet":manual.id()}));
    let moved = s.project().unwrap().texts().iter().find(|note| note.id == child_note_id).unwrap();
    assert_eq!(moved.at, Point { x_nm: 10 * GRID_NM + dx, y_nm: 10 * GRID_NM });
    assert_eq!(moved.text, "Child note");

    // Merging when parent + child text notes exceed MAX_TEXTS is refused in both preview and apply.
    let overflow_child = add_child(&mut s, main, "OverflowNotes");
    let parent_existing = s.project().unwrap().texts().len();
    for i in parent_existing..MAX_TEXTS {
        let x = ((i as i64 % 16) - 8) * 10 * GRID_NM;
        let y = ((i as i64 / 16) - 8) * 10 * GRID_NM;
        apply(&mut s, ADD_TEXT, json!({"sheet":main.id(),"text":format!("P{i}"),"x_nm":x,"y_nm":y}));
    }
    apply(&mut s, ADD_TEXT, json!({"sheet":overflow_child.id(),"text":"Extra","x_nm":100 * GRID_NM,"y_nm":100 * GRID_NM}));
    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let refused_preview = s.execute(PREVIEW_MERGE, &json!({"sheet":overflow_child.id()})).unwrap();
    assert_eq!(refused_preview["merge_preview"]["can_merge"], json!(false));
    assert!(refused_preview["merge_preview"]["refusal"].as_str().is_some_and(|msg| msg.contains("text notes")));
    let err = s.apply(MERGE, &json!({"sheet":overflow_child.id(),"expected_revision":rev})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::CapExceeded);
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Merging a child sheet with many symbols, boundary ports, and local labels stays fast and
/// preserves every symbol, label, and terminal connection in one undo step.
#[test]
fn merge_scales_with_large_boundary_net_and_many_labels() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();

    let mut parent_syms = Vec::new();
    let mut child_syms = Vec::new();
    for i in 0..60_i64 {
        let y = (i - 30) * 6 * GRID_NM;
        parent_syms.push(resistor(&mut s, main, -20 * GRID_NM, y));
        child_syms.push(resistor(&mut s, main, 20 * GRID_NM, y));
    }
    // Share one wide bus across 40 resistors on each side plus 10 distinct point-to-point ports.
    for pair in parent_syms[..40].windows(2) {
        connect(&mut s, main, pin(&pair[0], "2"), pin(&pair[1], "2"));
    }
    for pair in child_syms[..40].windows(2) {
        connect(&mut s, main, pin(&pair[0], "1"), pin(&pair[1], "1"));
    }
    connect(&mut s, main, pin(&parent_syms[0], "2"), pin(&child_syms[0], "1"));
    for i in 40..50 {
        connect(&mut s, main, pin(&parent_syms[i], "2"), pin(&child_syms[i], "1"));
    }
    let mut child_labels = Vec::new();
    for i in 0..50 {
        let _ = local_label(&mut s, main, terminal(&parent_syms[i], "1"), &format!("P_SIG_{i}"));
        child_labels.push(local_label(&mut s, main, terminal(&child_syms[i], "2"), &format!("C_SIG_{i}")));
    }

    let before_split_nets = terminal_net_ids(s.project().unwrap());
    apply(&mut s, SPLIT, json!({"sheet":main.id(),"items":{"symbols":child_syms,"wires":[],"net_labels":child_labels},"name":"LargeChild"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "LargeChild").unwrap().target;

    let report = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    assert_eq!(report["merge_preview"]["can_merge"], json!(true));
    assert_eq!(report["merge_preview"]["symbols"].as_array().map(Vec::len), Some(60));
    assert_eq!(report["merge_preview"]["net_labels"].as_array().map(Vec::len), Some(50));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), 1);
    assert_eq!(merged.symbols().len(), 120);
    assert_eq!(merged.net_labels().len(), 100);
    assert_eq!(terminal_net_ids(merged), before_split_nets);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().sheets().len(), 2);
}

/// A wire-end no-connect on a stub wired only to a removed child port is pruned by merge and
/// omitted from `preview.no_connects` and `preview.junctions`, while pin no-connects on child
/// symbols stay in both preview and merged state.
#[test]
fn merge_preview_prunes_port_stub_wire_end_no_connect_and_keeps_pin_marker() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Child");
    let r1 = resistor(&mut s, child, 0, 0);
    let r1_part = s.project().unwrap().for_sheet(child).unwrap().symbols()[0].component_id();

    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"STUB","direction":"input","x_nm":20 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    apply(
        &mut s,
        DRAW_WIRE,
        json!({"sheet":child.id(),"from":WireEndpoint::Label(port_id).inspect(),"to":{"x_nm":30 * GRID_NM,"y_nm":0},"bends":[]}),
    );
    let stub_junction = *s.project().unwrap().for_sheet(child).unwrap().junctions.keys().next().unwrap();
    let wire_target = json!({"junction": format!("junction-{stub_junction}")});
    let pin_target = json!({"part": r1_part, "terminal": "1"});
    apply(&mut s, crate::no_connect::SET, json!({"target": wire_target, "marked": true}));
    apply(&mut s, crate::no_connect::SET, json!({"target": pin_target, "marked": true}));

    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    let body = &preview["merge_preview"];
    assert_eq!(body["can_merge"], json!(true));
    assert_eq!(body["junctions"], json!([]));
    assert_eq!(body["no_connects"], json!([pin_target]));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let project = s.project().unwrap();
    assert_eq!(project.sheets().len(), 1);
    assert!(project.junctions.is_empty());
    assert!(project.no_connect_ends.is_empty());
    assert!(project.symbols().iter().any(|sym| sym.id() == r1));
    let report = project.check_no_connects(s.revision());
    assert_eq!(report.markers.len(), 1);
    assert_eq!(report.markers[0].target.part, r1_part);
    assert_eq!(report.markers[0].target.terminal, "1");
    assert!(report.wire_markers.is_empty());
}

/// Bus labels are not electrical contacts, so matching unwired bus labels on parent and
/// child sheets never trigger a false sheet-local name conflict or block merging.
#[test]
fn merge_excludes_bus_labels_from_local_name_conflicts() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, parent, "Child");

    text_label(&mut s, parent, "D[0..7]", "bus", Point { x_nm: 0, y_nm: 4 * GRID_NM });
    text_label(&mut s, child, "D[0..7]", "bus", Point { x_nm: 40 * GRID_NM, y_nm: 4 * GRID_NM });

    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    let body = &preview["merge_preview"];
    assert_eq!(body["can_merge"], json!(true));
    assert_eq!(body["local_label_conflicts"], json!([]));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), 1);
    let buses: Vec<_> = merged.net_labels().iter().filter(|label| label.name == "D[0..7]" && label.style == net_labels::Style::Bus).collect();
    assert_eq!(buses.len(), 2);
}

/// The merge does not move buses or bus entries, so a child sheet holding either is refused by
/// preview and apply with each one named, leaving the project and revision unchanged. Once they
/// are deleted the same child merges, and a bus on the parent sheet keeps its identity.
#[test]
fn merge_refuses_child_sheets_with_buses_or_bus_entries() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Bus");
    resistor(&mut s, child, 40 * GRID_NM, 0);
    let point = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    apply(&mut s, crate::buses::DRAW, json!({"sheet":main.id(),"points":[point(0, -40 * GRID_NM), point(20 * GRID_NM, -40 * GRID_NM)]}));
    let parent_bus = s.project().unwrap().for_sheet(main).unwrap().buses()[0].clone();

    let refused = |s: &mut Session, expected: &[&str]| {
        let before = s.snapshot().unwrap();
        let revision = s.revision();
        let params = json!({"sheet":child.id(),"expected_revision":revision});
        let body = s.execute(PREVIEW_MERGE, &params).unwrap()["merge_preview"].clone();
        assert_eq!(body["can_merge"], json!(false));
        let listed: Vec<Value> =
            [&body["child_buses"], &body["child_bus_entries"]].into_iter().flat_map(|list| list.as_array().cloned().unwrap_or_default()).collect();
        assert_eq!(listed, expected.iter().map(|id| json!(id)).collect::<Vec<_>>());
        assert!(body.get("refusal").is_none());
        let error = s.apply(MERGE, &params).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams);
        assert!(error.to_string().contains(&format!("the child sheet has {};", expected.join(", "))), "{error}");
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    };

    apply(&mut s, crate::buses::DRAW, json!({"sheet":child.id(),"points":[point(0, -20 * GRID_NM), point(20 * GRID_NM, -20 * GRID_NM)]}));
    let bus = s.project().unwrap().for_sheet(child).unwrap().buses()[0].object_id();
    refused(&mut s, &[bus.as_str()]);
    apply(&mut s, crate::buses::PLACE_ENTRY, json!({"sheet":child.id(),"x_nm":4 * GRID_NM,"y_nm":-20 * GRID_NM,"direction":"up_right"}));
    let entry = s.project().unwrap().for_sheet(child).unwrap().bus_entries()[0].object_id();
    refused(&mut s, &[bus.as_str(), entry.as_str()]);
    apply(&mut s, crate::buses::DELETE, json!({"sheet":child.id(),"id":bus}));
    refused(&mut s, &[entry.as_str()]);

    apply(&mut s, crate::buses::DELETE_ENTRY, json!({"sheet":child.id(),"id":entry}));
    let body = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"].clone();
    assert_eq!(body["can_merge"], json!(true));
    assert!(body.get("child_buses").is_none() && body.get("child_bus_entries").is_none(), "{body}");
    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), 1);
    let parent = merged.for_sheet(main).unwrap();
    assert_eq!(parent.buses(), [parent_bus]);
    assert!(parent.bus_entries().is_empty());
}

/// When a marked free stub and a terminal both wire to the same parent sheet pin (with the
/// stub wire first) and the child port wires to another terminal, merge chooses an unmarked
/// endpoint as the hub so the marked junction stays a degree-1 leaf with no
/// `no_connect_not_dangling` error.
#[test]
fn merge_keeps_marked_dangling_stub_as_leaf_instead_of_multi_branch_hub() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, parent, "Child");
    let parent_r = resistor(&mut s, parent, 0, 0);
    let child_r = resistor(&mut s, child, 40 * GRID_NM, 0);

    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":10 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let pin_at = s.project().unwrap().for_sheet(parent).unwrap().endpoint_position(WireEndpoint::SheetPin(port_id)).unwrap();
    let stub_at = Point { x_nm: pin_at.x_nm - 4 * GRID_NM, y_nm: pin_at.y_nm };
    // Wire the stub to the parent sheet pin first so it precedes the terminal in rejoin order.
    apply(&mut s, DRAW_WIRE, json!({"sheet":parent.id(),"from":WireEndpoint::SheetPin(port_id).inspect(),"to":stub_at,"bends":[]}));
    let stub_junction = *s.project().unwrap().for_sheet(parent).unwrap().junctions.keys().next().unwrap();
    apply(&mut s, crate::no_connect::SET, json!({"target":{"junction":format!("junction-{stub_junction}")},"marked":true}));
    draw_fixture_wire(&mut s, parent, terminal(&parent_r, "2"), WireEndpoint::SheetPin(port_id));
    draw_fixture_wire(&mut s, child, WireEndpoint::Label(port_id), terminal(&child_r, "1"));

    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    assert_eq!(preview["merge_preview"]["can_merge"], json!(true));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    let graph = merged.electrical_connectivity();
    let net_a = graph.net_index_for_endpoint(terminal(&parent_r, "2")).expect("parent terminal must belong to a net");
    let net_b = graph.net_index_for_endpoint(terminal(&child_r, "1")).expect("child terminal must belong to a net");
    assert_eq!(net_a, net_b);
    assert!(merged.no_connect_ends.contains(&stub_junction));
    assert_eq!(merged.wire_end_degree(stub_junction), 1);

    let report = merged.check_no_connects(s.revision());
    assert_eq!(report.wire_markers.len(), 1);
    assert!(report.wire_markers[0].issues.is_empty(), "{:?}", report.wire_markers);
    assert!(report.wire_findings.is_empty(), "{:?}", report.wire_findings);
}

/// When three or more marked free stubs meet at a removed port with no unmarked endpoint to
/// serve as a hub, merge inserts a fresh unmarked junction so every marked end stays a leaf.
#[test]
fn merge_bridges_three_marked_stubs_through_unmarked_junction() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, parent, "Child");

    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"STUBS","direction":"input","x_nm":10 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let pin_at = s.project().unwrap().for_sheet(parent).unwrap().endpoint_position(WireEndpoint::SheetPin(port_id)).unwrap();

    let mut stub_ids = Vec::new();
    for (sheet, from, to, bends) in [
        (parent, WireEndpoint::SheetPin(port_id), Point { x_nm: pin_at.x_nm - 4 * GRID_NM, y_nm: pin_at.y_nm }, Vec::new()),
        (
            parent,
            WireEndpoint::SheetPin(port_id),
            Point { x_nm: pin_at.x_nm - 4 * GRID_NM, y_nm: pin_at.y_nm - 4 * GRID_NM },
            vec![Point { x_nm: pin_at.x_nm, y_nm: pin_at.y_nm - 4 * GRID_NM }],
        ),
        (child, WireEndpoint::Label(port_id), Point { x_nm: 14 * GRID_NM, y_nm: 0 }, Vec::new()),
    ] {
        let before: BTreeSet<u64> = s.project().unwrap().for_sheet(sheet).unwrap().junctions.keys().copied().collect();
        apply(&mut s, DRAW_WIRE, json!({"sheet":sheet.id(),"from":from.inspect(),"to":to,"bends":bends}));
        let jid = *s.project().unwrap().for_sheet(sheet).unwrap().junctions.keys().find(|id| !before.contains(id)).unwrap();
        apply(&mut s, crate::no_connect::SET, json!({"target":{"junction":format!("junction-{jid}")},"marked":true}));
        stub_ids.push(jid);
    }

    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    assert_eq!(preview["merge_preview"]["can_merge"], json!(true));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    assert_eq!(merged.no_connect_ends.len(), 3);
    for &jid in &stub_ids {
        assert!(merged.no_connect_ends.contains(&jid));
        assert_eq!(merged.wire_end_degree(jid), 1);
    }
    let unmarked_hubs: Vec<u64> = merged.junctions.keys().copied().filter(|id| !merged.no_connect_ends.contains(id)).collect();
    assert_eq!(unmarked_hubs.len(), 1);
    assert_eq!(merged.wire_end_degree(unmarked_hubs[0]), 3);

    let report = merged.check_no_connects(s.revision());
    assert_eq!(report.wire_markers.len(), 3);
    assert!(report.wire_markers.iter().all(|marker| marker.issues.is_empty()), "{:?}", report.wire_markers);
    assert!(report.wire_findings.is_empty(), "{:?}", report.wire_findings);
}

/// Merging when combined net labels or combined wires would exceed per-sheet caps returns
/// `CapExceeded` on apply and `can_merge: false` with a refusal on preview, leaving snapshot
/// and revision unchanged.
#[test]
fn merge_refuses_sheet_cap_overflows_with_cap_exceeded() {
    use crate::net_labels::{Label as NetLabel, MAX_LABELS, Style};

    // 1. Net labels cap overflow: 150 parent + 150 child > MAX_LABELS (256).
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "LabelOverflow");
    let mut proj = (*s.snapshot().unwrap()).clone();
    let mut next_id = proj.allocation_high_water() + 1;
    for (sheet_idx, prefix) in [(0usize, "P_LBL_"), (1usize, "C_LBL_")] {
        let labels = Arc::make_mut(&mut Arc::make_mut(&mut proj.sheets)[sheet_idx].net_labels);
        for i in 0..150_usize {
            let x = ((i as i64 % 25) + 1) * 4 * GRID_NM;
            let y = ((i as i64 / 25) + 1 + sheet_idx as i64 * 10) * 4 * GRID_NM;
            labels.push(NetLabel {
                id: next_id,
                name: format!("{prefix}{i}"),
                style: Style::Local,
                shape: None,
                at: Point { x_nm: x, y_nm: y },
                rotation: 0,
                text: None,
            });
            next_id += 1;
        }
    }
    proj.numeric_id_high_water = Some(next_id);
    let docs = encode_documents(Arc::new(proj)).unwrap();
    s.open_snapshot(decode_documents(&docs).unwrap());

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    assert_eq!(preview["merge_preview"]["can_merge"], json!(false));
    assert!(
        preview["merge_preview"]["refusal"].as_str().is_some_and(|msg| msg.contains(&format!("{MAX_LABELS} net labels"))),
        "unexpected preview refusal: {preview}"
    );
    let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":rev})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::CapExceeded);
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // 2. Wire cap overflow: 2050 parent + 2050 child > MAX_WIRES (4096). The wire limit is
    // project-wide and the loader refuses such a project, so the snapshot is opened in memory
    // without a save/load round trip: this exercises the merge's own guard, which must refuse
    // with CapExceeded before the candidate reaches validation.
    let mut sw = Session::default();
    sw.apply("project.new", &json!({})).unwrap();
    let main_w = sw.project().unwrap().sheet_target();
    let child_w = add_child(&mut sw, main_w, "WireOverflow");
    let mut wproj = (*sw.snapshot().unwrap()).clone();
    let mut wid = wproj.allocation_high_water() + 1;
    for sheet_idx in [0usize, 1usize] {
        let sheet = &mut Arc::make_mut(&mut wproj.sheets)[sheet_idx];
        let mut jids = Vec::with_capacity(70);
        let junctions = Arc::make_mut(&mut sheet.junctions);
        for k in 0..70_i64 {
            let x = (k % 10 + 1) * 4 * GRID_NM + (sheet_idx as i64) * 100 * GRID_NM;
            let y = (k / 10 + 1) * 4 * GRID_NM;
            junctions.insert(wid, Point { x_nm: x, y_nm: y });
            jids.push(wid);
            wid += 1;
        }
        let wires = Arc::make_mut(&mut sheet.wires);
        'pairs: for a in 0..jids.len() {
            for b in (a + 1)..jids.len() {
                wires.push(Wire {
                    ordinal: wid,
                    endpoints: [WireEndpoint::Junction(jids[a]), WireEndpoint::Junction(jids[b])],
                    bends: None,
                    locked: false,
                });
                wid += 1;
                if wires.len() == 2050 {
                    break 'pairs;
                }
            }
        }
    }
    wproj.numeric_id_high_water = Some(wid);
    forget_connectivity(&mut wproj);
    assert!(decode_documents(&encode_documents(Arc::new(wproj.clone())).unwrap()).is_err(), "the loader refuses more than MAX_WIRES wires");
    sw.open_snapshot(Arc::new(wproj));

    let wbefore = sw.snapshot().unwrap();
    let wrev = sw.revision();
    let wpreview = sw.execute(PREVIEW_MERGE, &json!({"sheet":child_w.id()})).unwrap();
    assert_eq!(wpreview["merge_preview"]["can_merge"], json!(false));
    let refusal = wpreview["merge_preview"]["refusal"].as_str().expect("preview must report the wire capacity refusal");
    assert_eq!(refusal, "limit wires (4096) exceeded: count 4100");
    assert_eq!(sw.revision(), wrev);
    assert!(Arc::ptr_eq(&wbefore, &sw.snapshot().unwrap()));

    let werr = sw.apply(MERGE, &json!({"sheet":child_w.id(),"expected_revision":wrev})).unwrap_err();
    assert_eq!(werr.code(), ErrorCode::CapExceeded);
    assert_eq!(werr.to_string(), refusal);
    assert_eq!(sw.revision(), wrev);
    assert!(Arc::ptr_eq(&wbefore, &sw.snapshot().unwrap()));
}

/// Build a validated multi-sheet project populated with `labels_per_sheet` paired net labels
/// (`labels_per_sheet / 2` derived nets) on every sibling sheet plus a port-connected child sheet.
fn build_multi_sheet_label_fixture(sheet_count: usize, labels_per_sheet: usize) -> (Session, SheetTarget, String, String) {
    use crate::net_labels::{Label as NetLabel, Style};
    use crate::sheets::CREATE_SHEET;

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let parent_r = resistor(&mut s, main, 0, 0);
    let child = add_child(&mut s, main, "MergedChild");
    let child_r = resistor(&mut s, child, 40 * GRID_NM, 0);
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"SIG_PORT","direction":"input","x_nm":20 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    draw_fixture_wire(&mut s, main, terminal(&parent_r, "2"), WireEndpoint::SheetPin(port_id));
    draw_fixture_wire(&mut s, child, WireEndpoint::Label(port_id), terminal(&child_r, "1"));

    for idx in 2..sheet_count {
        apply(&mut s, CREATE_SHEET, json!({"name": format!("Sibling-{idx}")}));
    }

    let mut proj = (*s.snapshot().unwrap()).clone();
    let mut next_id = proj.allocation_high_water() + 1;
    for sheet_idx in 2..sheet_count {
        let labels = Arc::make_mut(&mut Arc::make_mut(&mut proj.sheets)[sheet_idx].net_labels);
        for i in 0..labels_per_sheet {
            let x = ((i as i64 % 16) + 1) * 4 * GRID_NM;
            let y = ((i as i64 / 16) + 1) * 4 * GRID_NM;
            labels.push(NetLabel {
                id: next_id,
                name: format!("S{sheet_idx}_N{}", i / 2),
                style: Style::Local,
                shape: None,
                at: Point { x_nm: x, y_nm: y },
                rotation: 0,
                text: None,
            });
            next_id += 1;
        }
    }
    proj.numeric_id_high_water = Some(next_id);
    let docs = encode_documents(Arc::new(proj)).unwrap();
    s.open_snapshot(decode_documents(&docs).unwrap());
    (s, child, parent_r, child_r)
}

/// Build a validated multi-sheet project populated with `labels_per_sheet` net labels on
/// every sibling sheet and time `PREVIEW_MERGE` and `MERGE` of a port-connected child sheet.
fn measure_multi_sheet_label_merge(sheet_count: usize, labels_per_sheet: usize) -> (std::time::Duration, std::time::Duration) {
    let (mut s, child, parent_r, child_r) = build_multi_sheet_label_fixture(sheet_count, labels_per_sheet);

    let t0 = std::time::Instant::now();
    let preview = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap();
    let preview_elapsed = t0.elapsed();
    assert_eq!(preview["merge_preview"]["can_merge"], json!(true));
    assert_eq!(preview["merge_preview"]["renamed_nets"], json!([{"port":"SIG_PORT","net":"SIG_PORT"}]));

    let t1 = std::time::Instant::now();
    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merge_elapsed = t1.elapsed();
    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), sheet_count - 1);
    let graph = merged.electrical_connectivity();
    let net_a = graph.net_index_for_endpoint(terminal(&parent_r, "2")).expect("parent terminal must belong to a net");
    let net_b = graph.net_index_for_endpoint(terminal(&child_r, "1")).expect("child terminal must belong to a net");
    assert_eq!(net_a, net_b, "SIG_PORT terminals must stay connected across multi-sheet merge");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().sheets().len(), sheet_count);
    (preview_elapsed, merge_elapsed)
}

/// Previewing and merging a child sheet inside a project with many sheets and thousands of
/// net labels scales near-linearly without quadratic `net_index_for_endpoint` scans.
#[test]
fn merge_scales_across_many_sheets_and_labels() {
    let (p_small, m_small) = measure_multi_sheet_label_merge(8, 64);
    let (p_large, m_large) = measure_multi_sheet_label_merge(64, 128);
    println!(
        "multi-sheet label scale: 8x64 (384 sibling labels, 192 nets) preview={p_small:?} merge={m_small:?}; 64x128 (7936 sibling labels, 3968 nets) preview={p_large:?} merge={m_large:?}"
    );
}

/// Designator clash detection is case-sensitive to match `SET_SYMBOL_FIELDS`, so `R1` on
/// parent and `r1` on child merge cleanly instead of being treated as a duplicate.
#[test]
fn merge_matches_designators_case_sensitively() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let parent_r = resistor(&mut s, main, 0, 0);
    let child = add_child(&mut s, main, "Child");
    let child_r = resistor(&mut s, child, 40 * GRID_NM, 0);

    apply(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":main.id(),"symbol":parent_r,"reference":"R1"}));
    apply(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":child.id(),"symbol":child_r,"reference":"r1"}));

    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(true));
    assert_eq!(preview["designator_clashes"], json!([]));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), 1);
    let refs: BTreeSet<String> = merged.symbols().iter().map(|sym| merged.reference(sym)).collect();
    assert_eq!(refs, BTreeSet::from(["R1".to_owned(), "r1".to_owned()]));
}

/// A floating child label landing on the middle of an unrelated parent wire between two free
/// junctions is refused by both preview and apply even though neither group has terminals.
#[test]
fn merge_refuses_child_label_landing_on_unanchored_parent_wire() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, DRAW_WIRE, json!({"sheet":main.id(),"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":20 * GRID_NM,"y_nm":0},"bends":[]}));
    let child = add_child(&mut s, main, "Child");
    let label_end = text_label(&mut s, child, "FLOATING", "local", Point { x_nm: 10 * GRID_NM, y_nm: 0 });
    let WireEndpoint::NetLabel(label_id) = label_end else { panic!("expected net label") };

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["offset"], json!({"x_nm":0,"y_nm":0}));
    assert_eq!(preview["can_merge"], json!(false));
    assert!(preview["refusal"].as_str().is_some_and(|msg| msg.contains("netlist")), "{preview}");

    let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":rev})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // Moving the floating label clear of the parent wire allows the merge and keeps both groups separate.
    apply(
        &mut s,
        net_labels::SET,
        json!({"sheet":child.id(),"id":format!("net-label-{label_id}"),"name":"FLOATING","style":"local","x_nm":10 * GRID_NM,"y_nm":4 * GRID_NM}),
    );
    let clean = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(clean["can_merge"], json!(true));
    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    let graph = merged.electrical_connectivity();
    let wire_junction = merged.wires()[0].endpoints()[0];
    let wire_net = graph.net_index_for_endpoint(wire_junction).expect("parent wire must belong to a net");
    let label_net = graph.net_index_for_endpoint(label_end).expect("label must belong to a net");
    assert_ne!(wire_net, label_net);
}

/// Authored net properties (wire appearance and net class bindings) on a child-local net with
/// a retained label and no component terminals survive merge when the label moves onto the
/// parent sheet occurrence.
#[test]
fn merge_carries_authored_net_properties_across_relocated_label_without_terminals() {
    use crate::{
        net_classes,
        nets::{Anchor, AnchorKind, Appearance, ClassTarget, SET_APPEARANCE, SET_CLASSES, State},
    };

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Child");

    let label_end = text_label(&mut s, child, "LOCAL_ONLY", "local", Point { x_nm: 0, y_nm: 0 });
    let WireEndpoint::NetLabel(label_id) = label_end else { panic!("expected net label") };
    apply(&mut s, DRAW_WIRE, json!({"sheet":child.id(),"from":label_end.inspect(),"to":{"x_nm":10 * GRID_NM,"y_nm":0},"bends":[]}));
    let wire_id = s.project().unwrap().for_sheet(child).unwrap().wires()[0].id();

    apply(&mut s, net_classes::CREATE, json!({"name":"Signal","rules":{}}));
    let class_id = s.project().unwrap().net_classes.definitions[0].id;

    let before_proj = s.project().unwrap();
    let child_occ = before_proj.sheet_occurrence(child).unwrap().id;
    let parent_occ = before_proj.sheet_occurrence(main).unwrap().id;
    let derived_target = serde_json::to_value(ClassTarget::Derived {
        anchor: Anchor {
            kind: AnchorKind::Label,
            project: before_proj.id(),
            scope: before_proj.net_scope(),
            occurrence: child_occ,
            object: label_id,
            terminal: String::new(),
        },
    })
    .unwrap();
    let expected = Appearance { color: Some([12, 34, 56]), width_cp: Some(180) };
    apply(&mut s, SET_APPEARANCE, json!({"target":derived_target,"appearance":serde_json::to_value(expected).unwrap()}));
    let net_id = s.project().unwrap().net_registry.records[0].id;
    let persistent_target =
        serde_json::to_value(ClassTarget::Persistent { project: s.project().unwrap().id(), scope: s.project().unwrap().net_scope(), net: net_id })
            .unwrap();
    apply(&mut s, SET_CLASSES, json!({"target":persistent_target,"classes":[class_id]}));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));

    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), 1);
    let record = merged.net_registry.record(net_id).expect("relocated label net must remain in registry");
    assert_eq!(record.state, State::Active {});
    assert_eq!(record.primary.occurrence, parent_occ);
    assert_eq!(record.primary.object, label_id);
    assert_eq!(record.appearance, Some(expected));
    assert_eq!(record.class_bindings.len(), 1);
    assert_eq!(record.class_bindings[0].class, class_id);
    assert_eq!(merged.wire_appearances().unwrap().get(&wire_id), Some(&expected));

    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);

    s.apply("edit.undo", &Value::Null).unwrap();
    let undone = s.project().unwrap();
    assert_eq!(undone.sheets().len(), 2);
    let restored = undone.net_registry.record(net_id).expect("net record must be restored on undo");
    assert_eq!(restored.state, State::Active {});
    assert_eq!(restored.primary.occurrence, child_occ);
    assert_eq!(restored.appearance, Some(expected));
    assert_eq!(restored.class_bindings.len(), 1);
    assert_eq!(restored.class_bindings[0].class, class_id);
    assert_eq!(undone.for_sheet(child).unwrap().wire_appearances().unwrap().get(&wire_id), Some(&expected));
}

/// When preexisting coincident anchors (such as two notes at the same coordinate) are split
/// across parent and child, preview reports the rightward overlap offset and apply shifts
/// moved child objects by that exact offset while keeping identities and connectivity intact.
#[test]
fn merge_offsets_split_sheet_when_coincident_anchors_were_split() {
    use crate::sheet_text::ADD as ADD_TEXT;

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let r1 = resistor(&mut s, main, 0, 0);
    let r2 = resistor(&mut s, main, 40 * GRID_NM, 0);
    connect(&mut s, main, pin(&r1, "2"), pin(&r2, "1"));
    let shared_anchor = Point { x_nm: 10 * GRID_NM, y_nm: 10 * GRID_NM };
    apply(&mut s, ADD_TEXT, json!({"sheet":main.id(),"text":"Stay","x_nm":shared_anchor.x_nm,"y_nm":shared_anchor.y_nm}));
    apply(&mut s, ADD_TEXT, json!({"sheet":main.id(),"text":"Move","x_nm":shared_anchor.x_nm,"y_nm":shared_anchor.y_nm}));
    let staying_note_id = s.project().unwrap().texts()[0].id;
    let moved_note_id = s.project().unwrap().texts()[1].id;

    apply(
        &mut s,
        SPLIT,
        json!({"sheet":main.id(),"items":{"symbols":[r1.clone()],"wires":[],"texts":[format!("text-{moved_note_id}")]},"name":"Child"}),
    );
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;

    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(true));
    let dx = preview["offset"]["x_nm"].as_i64().unwrap();
    assert!(dx > 0 && dx % GRID_NM == 0, "expected positive grid offset for coincident anchors, got {preview}");
    assert_eq!(preview["offset"]["y_nm"], json!(0));

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), 1);
    let staying = merged.texts().iter().find(|note| note.id == staying_note_id).unwrap();
    let moved = merged.texts().iter().find(|note| note.id == moved_note_id).unwrap();
    let moved_r1 = merged.symbols().iter().find(|sym| sym.id() == r1).unwrap();
    assert_eq!(staying.at, shared_anchor);
    assert_eq!(moved.at, Point { x_nm: shared_anchor.x_nm + dx, y_nm: shared_anchor.y_nm });
    assert_eq!(moved_r1.position, Point { x_nm: dx, y_nm: 0 });
    let graph = merged.electrical_connectivity();
    let net_a = graph.net_index_for_endpoint(terminal(&r1, "2")).expect("r1:2 must stay connected");
    let net_b = graph.net_index_for_endpoint(terminal(&r2, "1")).expect("r2:1 must stay connected");
    assert_eq!(net_a, net_b);
}

/// A child port net connected to only one surviving terminal (with an unwired parent sheet
/// pin and no other label) cannot retain a net after removing the port. Preview omits it from
/// `renamed_nets` and reports the same refusal that Apply returns.
#[test]
fn merge_preview_and_apply_refuse_single_terminal_port_only_net() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Child");
    let child_r = resistor(&mut s, child, 40 * GRID_NM, 0);
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":20 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    draw_fixture_wire(&mut s, child, WireEndpoint::Label(port_id), terminal(&child_r, "1"));

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(false));
    assert_eq!(preview["renamed_nets"], json!([]), "refused single-terminal port must not be listed in renamed_nets: {preview}");
    let refusal = preview["refusal"].as_str().expect("preview must state the refusal reason");
    assert!(refusal.contains("SIG") && refusal.contains("single-terminal"), "{refusal}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":rev})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert_eq!(err.to_string(), refusal);
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A child port net connected to one resistor terminal (parent sheet pin unwired) plus a
/// separate wire from that terminal to a free junction would become an unnamed single-terminal
/// stub that the net registry treats as non-meaningful and silently retires. Preview and Apply
/// both refuse instead of retiring the persistent net record, while wiring a second terminal
/// makes the ordinary two-terminal merge valid and preserves the persistent record.
#[test]
fn merge_refuses_single_terminal_port_net_with_free_junction_instead_of_retiring_record() {
    use crate::nets::{Anchor, AnchorKind, Appearance, ClassTarget, SET_APPEARANCE, State};

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let parent_r = resistor(&mut s, main, 0, 0);
    let child = add_child(&mut s, main, "Child");
    let child_r = resistor(&mut s, child, 40 * GRID_NM, 0);
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":20 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let pin_end = terminal(&child_r, "1");
    draw_fixture_wire(&mut s, child, WireEndpoint::Label(port_id), pin_end);
    let pin_at = s.project().unwrap().for_sheet(child).unwrap().endpoint_position(pin_end).unwrap();
    apply(
        &mut s,
        DRAW_WIRE,
        json!({"sheet":child.id(),"from":pin_end.inspect(),"to":{"x_nm":pin_at.x_nm,"y_nm":pin_at.y_nm + 4 * GRID_NM},"bends":[]}),
    );

    // Persist an explicit net record on SIG so silent retirement would be directly observable.
    let before_proj = s.project().unwrap();
    let child_occ = before_proj.sheet_occurrence(child).unwrap().id;
    let target = serde_json::to_value(ClassTarget::Derived {
        anchor: Anchor {
            kind: AnchorKind::Port,
            project: before_proj.id(),
            scope: before_proj.net_scope(),
            occurrence: child_occ,
            object: port_id,
            terminal: String::new(),
        },
    })
    .unwrap();
    let expected = Appearance { color: Some([90, 20, 140]), width_cp: Some(220) };
    apply(&mut s, SET_APPEARANCE, json!({"target":target,"appearance":serde_json::to_value(expected).unwrap()}));
    let net_id = s.project().unwrap().net_registry.records[0].id;

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(false));
    assert_eq!(preview["renamed_nets"], json!([]), "unrepresentable single-terminal net must not claim a rename: {preview}");
    let refusal = preview["refusal"].as_str().expect("preview must refuse");
    assert!(refusal.contains("SIG") && refusal.contains("single-terminal"), "{refusal}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":rev})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert_eq!(err.to_string(), refusal);
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.project().unwrap().net_registry.record(net_id).unwrap().state, State::Active {});

    // Connect a second terminal on the parent sheet pin -> ordinary two-terminal merge succeeds
    // and keeps the active persistent net record and its generated name.
    draw_fixture_wire(&mut s, main, terminal(&parent_r, "2"), WireEndpoint::SheetPin(port_id));
    let valid_preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(valid_preview["can_merge"], json!(true), "{valid_preview}");
    assert_eq!(valid_preview["renamed_nets"], json!([{"port":"SIG","net":"SIG"}]));
    assert!(valid_preview.get("refusal").is_none());

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    let record = merged.net_registry.record(net_id).expect("persistent net record must survive two-terminal merge");
    assert_eq!(record.state, State::Active {});
    assert_eq!(record.appearance, Some(expected));
    let graph = merged.electrical_connectivity();
    let net_a = graph.net_index_for_endpoint(terminal(&parent_r, "2")).expect("parent terminal must belong to a net");
    let net_b = graph.net_index_for_endpoint(pin_end).expect("child terminal must belong to a net");
    assert_eq!(net_a, net_b);
    assert!(graph.borrowed_net_name(net_a).is_some_and(|name| name.starts_with("Net-")), "{:?}", graph.borrowed_net_name(net_a));
}

/// Preview runs the same non-publishing net reconciliation and publication checks as Apply,
/// so a 64-sheet project with 134 paired labels per sibling (4,154 derived sibling nets,
/// exceeding the 4,096-record net registry limit) reports `can_merge: false` with the
/// registry refusal in preview instead of enabling merge and failing on apply.
#[test]
fn merge_preview_runs_publication_checks_and_refuses_registry_capacity_overflow() {
    let (mut s, child, _, _) = build_multi_sheet_label_fixture(64, 134);
    let before = s.snapshot().unwrap();
    let rev = s.revision();

    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(false), "preview must refuse when net registry capacity would be exceeded");
    let refusal = preview["refusal"].as_str().expect("preview must report the registry capacity refusal");
    assert_eq!(refusal, "limit net_records (4096) exceeded: count 4097");
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":rev})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::Unavailable);
    assert_eq!(err.to_string(), refusal);
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A wire-only child port net (zero component terminals) without authored persistent properties
/// merges cleanly, but once wire appearance or class bindings are authored on its persistent net
/// record, both Preview and Apply refuse instead of silently retiring that record and dropping
/// the authored properties. Adding a surviving contact net label (even with the same name as the
/// removed port) preserves the active persistent record, its properties, and wire styling.
#[test]
fn merge_refuses_wire_only_port_net_with_authored_persistent_properties() {
    use crate::{
        net_classes,
        nets::{Anchor, AnchorKind, Appearance, ClassTarget, SET_APPEARANCE, SET_CLASSES, State},
    };

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Child");
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":20 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let j1_at = Point { x_nm: 30 * GRID_NM, y_nm: 0 };
    apply(&mut s, DRAW_WIRE, json!({"sheet":child.id(),"from":WireEndpoint::Label(port_id).inspect(),"to":j1_at,"bends":[]}));
    let j1_id = *s.project().unwrap().for_sheet(child).unwrap().junctions.keys().next().unwrap();
    let j2_at = Point { x_nm: 40 * GRID_NM, y_nm: 0 };
    let j3_at = Point { x_nm: 30 * GRID_NM, y_nm: 4 * GRID_NM };
    apply(&mut s, DRAW_WIRE, json!({"sheet":child.id(),"from":WireEndpoint::Junction(j1_id).inspect(),"to":j2_at,"bends":[],"auto_heal":false}));
    apply(&mut s, DRAW_WIRE, json!({"sheet":child.id(),"from":WireEndpoint::Junction(j1_id).inspect(),"to":j3_at,"bends":[],"auto_heal":false}));
    let retained_wire_id = s
        .project()
        .unwrap()
        .for_sheet(child)
        .unwrap()
        .wires()
        .iter()
        .find(|wire| !wire.endpoints().contains(&WireEndpoint::Label(port_id)))
        .expect("retained wire between free junctions")
        .id();

    // Without authored persistent properties, a wire-only port net is allowed to merge.
    let unstyled = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(unstyled["can_merge"], json!(true), "{unstyled}");
    assert!(unstyled.get("refusal").is_none(), "{unstyled}");

    // Author wire appearance and a net class binding on SIG's persistent net record.
    apply(&mut s, net_classes::CREATE, json!({"name":"WireOnlyClass","rules":{}}));
    let class_id = s.project().unwrap().net_classes.definitions[0].id;
    let before_proj = s.project().unwrap();
    let child_occ = before_proj.sheet_occurrence(child).unwrap().id;
    let parent_occ = before_proj.sheet_occurrence(main).unwrap().id;
    let target = serde_json::to_value(ClassTarget::Derived {
        anchor: Anchor {
            kind: AnchorKind::Port,
            project: before_proj.id(),
            scope: before_proj.net_scope(),
            occurrence: child_occ,
            object: port_id,
            terminal: String::new(),
        },
    })
    .unwrap();
    let expected = Appearance { color: Some([15, 110, 200]), width_cp: Some(240) };
    apply(&mut s, SET_APPEARANCE, json!({"target":target,"appearance":serde_json::to_value(expected).unwrap()}));
    let net_id = s.project().unwrap().net_registry.records[0].id;
    let persistent_target =
        serde_json::to_value(ClassTarget::Persistent { project: s.project().unwrap().id(), scope: s.project().unwrap().net_scope(), net: net_id })
            .unwrap();
    apply(&mut s, SET_CLASSES, json!({"target":persistent_target,"classes":[class_id]}));

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(false), "{preview}");
    assert_eq!(preview["renamed_nets"], json!([]), "{preview}");
    let refusal = preview["refusal"].as_str().expect("preview must refuse retiring authored persistent net");
    assert!(refusal.contains("SIG") && refusal.contains("persistent net identity"), "{refusal}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":rev})).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidParams);
    assert_eq!(err.to_string(), refusal);
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let active_before = s.project().unwrap().net_registry.record(net_id).unwrap();
    assert_eq!(active_before.state, State::Active {});
    assert_eq!(active_before.appearance, Some(expected));

    // Adding a surviving local net label (even with the same name as the removed port) gives
    // the net a surviving identity anchor, so preview and apply succeed and preserve properties.
    let label_end = text_label(&mut s, child, "SIG", "local", j1_at);
    let WireEndpoint::NetLabel(label_id) = label_end else { panic!("expected net label") };
    let valid_preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(valid_preview["can_merge"], json!(true), "{valid_preview}");
    assert!(valid_preview.get("refusal").is_none(), "{valid_preview}");

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), 1);
    let record = merged.net_registry.record(net_id).expect("persistent net record must survive via relocated label");
    assert_eq!(record.state, State::Active {});
    assert_eq!(record.primary.occurrence, parent_occ);
    assert_eq!(record.primary.object, label_id);
    assert_eq!(record.appearance, Some(expected));
    assert_eq!(record.class_bindings.len(), 1);
    assert_eq!(record.class_bindings[0].class, class_id);
    assert_eq!(merged.wire_appearances().unwrap().get(&retained_wire_id), Some(&expected));
}

/// When a merge plan has a designator clash alongside a single-terminal port-only net, preview
/// skips preparation and omits `refusal` until the clash is resolved; once resolved, preview
/// proceeds to preparation and reports the single-terminal refusal.
#[test]
fn merge_preview_reports_single_terminal_refusal_after_designator_clash_clears() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let parent_r = resistor(&mut s, main, 0, 0);
    let child = add_child(&mut s, main, "Child");
    let child_r = resistor(&mut s, child, 40 * GRID_NM, 0);
    apply(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":main.id(),"symbol":parent_r,"reference":"R1"}));
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"SIG","direction":"input","x_nm":20 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    draw_fixture_wire(&mut s, child, WireEndpoint::Label(port_id), terminal(&child_r, "1"));

    // Force a duplicate designator "R1" onto the distinct child part instance.
    let mut dup = (*s.snapshot().unwrap()).clone();
    let child_comp = dup.for_sheet(child).unwrap().symbols().iter().find(|sym| sym.id() == child_r).unwrap().component;
    Arc::make_mut(&mut dup.components).get_mut(&child_comp).unwrap().reference = "R1".into();
    s.open_snapshot(Arc::new(dup));

    let blocked = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(blocked["can_merge"], json!(false), "{blocked}");
    assert_eq!(blocked["designator_clashes"].as_array().map(Vec::len), Some(1), "{blocked}");
    assert_eq!(blocked["renamed_nets"], json!([]), "{blocked}");
    assert!(blocked.get("refusal").is_none(), "clash must skip preparation and omit refusal: {blocked}");

    apply(&mut s, SET_SYMBOL_FIELDS, json!({"sheet":child.id(),"symbol":child_r,"reference":"R2"}));
    let prepared = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(prepared["can_merge"], json!(false), "{prepared}");
    assert_eq!(prepared["designator_clashes"], json!([]), "{prepared}");
    assert_eq!(prepared["renamed_nets"], json!([]), "{prepared}");
    let refusal = prepared["refusal"].as_str().expect("once clash clears, preview must report single-terminal refusal");
    assert!(refusal.contains("SIG") && refusal.contains("single-terminal"), "{refusal}");
}

/// Bends on disposable child port wires (and their generated legs) are discarded by merge and
/// must not fail the shifted coordinate bounds check when all retained geometry fits.
#[test]
fn merge_ignores_discarded_port_wire_bends_in_offset_bounds_check() {
    use crate::sheet_text::ADD as ADD_TEXT;
    use crate::wire::GeneratedLeg;

    let far_x = 775 * GRID_NM;
    assert!(far_x <= MAX_CENTER_NM);
    assert!(far_x + 4 * GRID_NM > MAX_CENTER_NM);

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Child");

    apply(&mut s, ADD_TEXT, json!({"sheet":main.id(),"text":"Parent note","x_nm":0,"y_nm":0}));
    apply(&mut s, ADD_TEXT, json!({"sheet":child.id(),"text":"Child note","x_nm":0,"y_nm":0}));
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"DISPOSABLE","direction":"input","x_nm":20 * GRID_NM,"y_nm":0}));
    let port_id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let bends = vec![Point { x_nm: far_x, y_nm: 0 }, Point { x_nm: far_x, y_nm: 4 * GRID_NM }];
    apply(
        &mut s,
        DRAW_WIRE,
        json!({
            "sheet": child.id(),
            "from": WireEndpoint::Label(port_id).inspect(),
            "to": {"x_nm": 40 * GRID_NM, "y_nm": 4 * GRID_NM},
            "bends": bends,
        }),
    );

    // Also attach a matching generated leg to the discarded port wire so both bend chains are exercised.
    let mut with_leg = (*s.snapshot().unwrap()).clone();
    let child_idx = with_leg.sheets.iter().position(|sheet| sheet.sheet_id == child.id()).unwrap();
    let port_wire = with_leg.sheets[child_idx].wires[0].clone();
    Arc::make_mut(&mut Arc::make_mut(&mut with_leg.sheets)[child_idx].generated_legs).push(GeneratedLeg {
        wire: port_wire.ordinal(),
        other: port_wire.endpoints()[0],
        end: port_wire.endpoints()[1],
        bends: port_wire.bends().map(ToOwned::to_owned),
    });
    s.open_snapshot(Arc::new(with_leg));

    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(true), "{preview}");
    assert_eq!(preview["offset"], json!({"x_nm": 4 * GRID_NM, "y_nm": 0}));
    assert_eq!(preview["wires"], json!([]));
    assert_eq!(preview["junctions"], json!([]));
    assert!(preview.get("refusal").is_none(), "{preview}");

    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    assert_eq!(merged.sheets().len(), 1);
    assert!(merged.wires().is_empty());
    assert!(merged.junctions.is_empty());
    assert!(merged.generated_legs.is_empty());
    let note_positions: BTreeSet<(i64, i64)> = merged.texts().iter().map(|note| (note.at.x_nm, note.at.y_nm)).collect();
    assert_eq!(note_positions, BTreeSet::from([(0, 0), (4 * GRID_NM, 0)]));
    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
}

/// Shifted bends on retained child wires and retained generated legs that exceed
/// `MAX_CENTER_NM` must still be rejected by both preview and apply without mutating state.
#[test]
fn merge_refuses_retained_wire_and_generated_leg_bends_exceeding_bounds() {
    use crate::sheet_text::ADD as ADD_TEXT;
    use crate::wire::GeneratedLeg;

    let far_x = 775 * GRID_NM;
    assert!(far_x <= MAX_CENTER_NM);
    assert!(far_x + 4 * GRID_NM > MAX_CENTER_NM);

    // 1. Retained wire whose bend exceeds MAX_CENTER_NM after the overlap shift.
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Child");
    apply(&mut s, ADD_TEXT, json!({"sheet":main.id(),"text":"Parent note","x_nm":0,"y_nm":0}));
    apply(&mut s, ADD_TEXT, json!({"sheet":child.id(),"text":"Child note","x_nm":0,"y_nm":0}));
    apply(
        &mut s,
        DRAW_WIRE,
        json!({
            "sheet": child.id(),
            "from": {"x_nm": 20 * GRID_NM, "y_nm": 0},
            "to": {"x_nm": 40 * GRID_NM, "y_nm": 4 * GRID_NM},
            "bends": [{"x_nm": far_x, "y_nm": 0}, {"x_nm": far_x, "y_nm": 4 * GRID_NM}],
        }),
    );

    let before = s.snapshot().unwrap();
    let rev = s.revision();
    let preview_err = s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap_err();
    assert_eq!(preview_err.code(), ErrorCode::InvalidParams);
    assert!(preview_err.to_string().contains("sheet coordinate bounds"), "{preview_err}");
    let merge_err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":rev})).unwrap_err();
    assert_eq!(merge_err.code(), ErrorCode::InvalidParams);
    assert!(merge_err.to_string().contains("sheet coordinate bounds"), "{merge_err}");
    assert_eq!(s.revision(), rev);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // 2. Retained generated leg whose bend exceeds MAX_CENTER_NM after the overlap shift
    //    even when the retained wire's own bends fit.
    let mut sg = Session::default();
    sg.apply("project.new", &json!({})).unwrap();
    let g_main = sg.project().unwrap().sheet_target();
    let g_child = add_child(&mut sg, g_main, "ChildLeg");
    apply(&mut sg, ADD_TEXT, json!({"sheet":g_main.id(),"text":"Parent note","x_nm":0,"y_nm":0}));
    apply(&mut sg, ADD_TEXT, json!({"sheet":g_child.id(),"text":"Child note","x_nm":0,"y_nm":0}));
    apply(
        &mut sg,
        DRAW_WIRE,
        json!({
            "sheet": g_child.id(),
            "from": {"x_nm": 20 * GRID_NM, "y_nm": 0},
            "to": {"x_nm": 40 * GRID_NM, "y_nm": 4 * GRID_NM},
            "bends": [{"x_nm": 40 * GRID_NM, "y_nm": 0}],
        }),
    );
    let mut with_leg = (*sg.snapshot().unwrap()).clone();
    let child_idx = with_leg.sheets.iter().position(|sheet| sheet.sheet_id == g_child.id()).unwrap();
    let retained_wire = with_leg.sheets[child_idx].wires[0].clone();
    Arc::make_mut(&mut Arc::make_mut(&mut with_leg.sheets)[child_idx].generated_legs).push(GeneratedLeg {
        wire: retained_wire.ordinal(),
        other: retained_wire.endpoints()[0],
        end: retained_wire.endpoints()[1],
        bends: Some(vec![Point { x_nm: far_x, y_nm: 0 }, Point { x_nm: far_x, y_nm: 4 * GRID_NM }]),
    });
    sg.open_snapshot(Arc::new(with_leg));

    let g_before = sg.snapshot().unwrap();
    let g_rev = sg.revision();
    let g_preview_err = sg.execute(PREVIEW_MERGE, &json!({"sheet":g_child.id()})).unwrap_err();
    assert_eq!(g_preview_err.code(), ErrorCode::InvalidParams);
    assert!(g_preview_err.to_string().contains("sheet coordinate bounds"), "{g_preview_err}");
    let g_merge_err = sg.apply(MERGE, &json!({"sheet":g_child.id(),"expected_revision":g_rev})).unwrap_err();
    assert_eq!(g_merge_err.code(), ErrorCode::InvalidParams);
    assert!(g_merge_err.to_string().contains("sheet coordinate bounds"), "{g_merge_err}");
    assert_eq!(sg.revision(), g_rev);
    assert!(Arc::ptr_eq(&g_before, &sg.snapshot().unwrap()));
}

/// A moved note that refers to a child sheet parameter with `@sheet.Name` must keep what it
/// shows. The child's parameter list goes with the child sheet, so preview and apply refuse a
/// merge whose note would read differently on the parent, naming the parameter, whether the
/// parent lacks it or defines it differently. Equal parent values, `@project` and `@instance`
/// references, and plain notes merge as before, and the note keeps showing the same text.
#[test]
fn merge_refuses_moved_notes_whose_sheet_parameters_would_change() {
    use crate::parameters::SET as SET_PARAMETER;
    use crate::sheet_text::ADD as ADD_TEXT;

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let child = add_child(&mut s, main, "Child");
    apply(&mut s, ADD_TEXT, json!({"sheet":child.id(),"text":"Assembly @sheet.Build","x_nm":10 * GRID_NM,"y_nm":10 * GRID_NM}));
    let note = s.project().unwrap().for_sheet(child).unwrap().texts()[0].clone();
    apply(&mut s, SET_PARAMETER, json!({"scope":"sheet","sheet":child.id(),"name":"Build","value":"child build"}));
    assert_eq!(s.project().unwrap().resolve_text(Some(child), &note.text).text, "Assembly child build");

    let refused = |s: &mut Session, parent_value: &str| {
        let before = s.snapshot().unwrap();
        let rev = s.revision();
        let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
        assert_eq!(preview["can_merge"], json!(false), "{preview}");
        assert_eq!(
            preview["sheet_parameter_conflicts"],
            json!([{"name":"Build","texts":[note.object_id()],"child_value":"child build","parent_value":parent_value}]),
            "{preview}"
        );
        assert!(preview.get("refusal").is_none(), "{preview}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        let err = s.apply(MERGE, &json!({"sheet":child.id(),"expected_revision":rev})).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidParams);
        assert!(err.to_string().contains("parameter(s) Build"), "{err}");
        assert_eq!(s.revision(), rev);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    };

    // The parent has no Build: the note would show the reference as typed.
    refused(&mut s, "@sheet.Build");
    // The parent defines Build differently: the note would silently show the parent's value.
    apply(&mut s, SET_PARAMETER, json!({"scope":"sheet","sheet":main.id(),"name":"Build","value":"parent build"}));
    refused(&mut s, "parent build");

    // References that read the same everywhere never block a merge.
    let other = add_child(&mut s, main, "Other");
    apply(&mut s, SET_PARAMETER, json!({"scope":"project","name":"Revision","value":"B"}));
    apply(&mut s, ADD_TEXT, json!({"sheet":other.id(),"text":"Rev @project.Revision page @instance.Page","x_nm":30 * GRID_NM,"y_nm":30 * GRID_NM}));
    apply(&mut s, ADD_TEXT, json!({"sheet":other.id(),"text":"Plain note","x_nm":30 * GRID_NM,"y_nm":34 * GRID_NM}));
    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":other.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(true), "{preview}");
    assert!(preview.get("sheet_parameter_conflicts").is_none(), "{preview}");
    apply(&mut s, MERGE, json!({"sheet":other.id()}));

    // With the same value on the parent, the merge applies and the note shows the same text.
    apply(&mut s, SET_PARAMETER, json!({"scope":"sheet","sheet":main.id(),"name":"Build","value":"child build"}));
    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":child.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(true), "{preview}");
    apply(&mut s, MERGE, json!({"sheet":child.id()}));
    let merged = s.project().unwrap();
    let moved = merged.texts().iter().find(|text| text.id == note.id).unwrap();
    assert_eq!(moved.text, note.text);
    assert_eq!(merged.resolve_text(Some(main), &moved.text).text, "Assembly child build");
}

#[test]
fn merge_refuses_moved_notes_reaching_sheet_parameters_through_project_values() {
    use crate::parameters::SET as SET_PARAMETER;
    use crate::sheet_text::ADD as ADD_TEXT;

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let main_name = s.project().unwrap().sheets().find(|sheet| sheet.target == main).unwrap().name.to_owned();
    let refused = |s: &mut Session, sheet: SheetTarget, conflicts: Value, names: &str| {
        let before = s.snapshot().unwrap();
        let rev = s.revision();
        let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":sheet.id()})).unwrap()["merge_preview"];
        assert_eq!(preview["can_merge"], json!(false), "{preview}");
        assert_eq!(preview["sheet_parameter_conflicts"], conflicts, "{preview}");
        let err = s.apply(MERGE, &json!({"sheet":sheet.id(),"expected_revision":rev})).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidParams);
        assert!(err.to_string().contains(&format!("parameter(s) {names} ")), "{err}");
        assert_eq!(s.revision(), rev);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    };

    // A project value nesting a custom sheet parameter: the note types only `@project.Asm`.
    let nested = add_child(&mut s, main, "Nested");
    apply(&mut s, SET_PARAMETER, json!({"scope":"project","name":"Asm","value":"Assembly @sheet.Build"}));
    apply(&mut s, SET_PARAMETER, json!({"scope":"sheet","sheet":nested.id(),"name":"Build","value":"child build"}));
    apply(&mut s, ADD_TEXT, json!({"sheet":nested.id(),"text":"@project.Asm","x_nm":10 * GRID_NM,"y_nm":10 * GRID_NM}));
    let note = s.project().unwrap().for_sheet(nested).unwrap().texts()[0].clone();
    assert_eq!(s.project().unwrap().resolve_text(Some(nested), &note.text).text, "Assembly child build");
    refused(&mut s, nested, json!([{"name":"Build","texts":[note.object_id()],"child_value":"child build","parent_value":"@sheet.Build"}]), "Build");

    // A project value nesting the default title, which itself shows the built-in sheet name.
    let titled = add_child(&mut s, main, "Titled");
    apply(&mut s, SET_PARAMETER, json!({"scope":"project","name":"Label","value":"@sheet.Title"}));
    apply(&mut s, ADD_TEXT, json!({"sheet":titled.id(),"text":"Label @project.Label","x_nm":30 * GRID_NM,"y_nm":30 * GRID_NM}));
    let label = s.project().unwrap().for_sheet(titled).unwrap().texts()[0].clone();
    assert_eq!(s.project().unwrap().resolve_text(Some(titled), &label.text).text, "Label Titled");
    refused(
        &mut s,
        titled,
        json!([
            {"name":"Name","texts":[label.object_id()],"child_value":"Titled","parent_value":main_name},
            {"name":"Title","texts":[label.object_id()],"child_value":"Titled","parent_value":main_name},
        ]),
        "Name, Title",
    );

    // Once the whole note shows the same text on the parent, the merge applies unchanged.
    apply(&mut s, SET_PARAMETER, json!({"scope":"sheet","sheet":main.id(),"name":"Title","value":"Titled"}));
    let preview = &s.execute(PREVIEW_MERGE, &json!({"sheet":titled.id()})).unwrap()["merge_preview"];
    assert_eq!(preview["can_merge"], json!(true), "{preview}");
    assert!(preview.get("sheet_parameter_conflicts").is_none(), "{preview}");
    apply(&mut s, MERGE, json!({"sheet":titled.id()}));
    let merged = s.project().unwrap();
    let moved = merged.texts().iter().find(|text| text.id == label.id).unwrap();
    assert_eq!(moved.text, label.text);
    assert_eq!(merged.resolve_text(Some(main), &moved.text).text, "Label Titled");
}
