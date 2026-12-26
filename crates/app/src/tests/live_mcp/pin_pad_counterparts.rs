//! #398 `inspect_editor` reports the exact pin/pad counterparts each receiving view paints and
//! the resolver's unavailable states, from the projection the canvases use.

use super::*;
use crate::tests::{
    inspection_selection::document as authored,
    pin_pad_counterparts::{fixture, lit_pads, open_pane, pad, park, placement, reveal, terminal},
};
use pcbcraft_engine::board::correspondence::Source;

/// Inspect `targets` in `view` through the live command, which shares the canvas pick handler.
fn inspect_targets(h: &mut Harness<'_, PcbApp>, connection: (u16, &str), view: ViewId, targets: &[Source]) {
    let args = json!({
        "view": view.0,
        "targets": targets.iter().map(|target| target.inspect()).collect::<Vec<_>>(),
        "expected_revision": h.state().session.revision(),
        "history_root_revision": h.state().session.history_root_revision(),
    });
    window(h, connection, "view.select_inspection", args);
    h.run();
}

/// The whole live `inspect_editor` reply.
fn editor(h: &mut Harness<'_, PcbApp>, connection: (u16, &str)) -> Value {
    payload(tool(h, connection, "inspect_editor", json!({})))
}

/// What `view` receives from the latest inspection source, as `inspect_editor` reports it.
fn received(h: &mut Harness<'_, PcbApp>, connection: (u16, &str), view: ViewId) -> Value {
    let views = editor(h, connection)["views"].clone();
    views.as_array().unwrap().iter().find(|entry| entry["id"] == view.0).unwrap()["inspection_counterparts"].clone()
}

/// The reply without the inspection fields, to show that everything else stayed as it was.
fn besides_inspection(mut editor: Value) -> Value {
    for view in editor["views"].as_array_mut().unwrap() {
        view["inspection_selection"] = Value::Null;
        view["inspection_counterparts"] = Value::Null;
    }
    editor
}

/// One resolved target of a report: its source and the complete exact terminal and land group.
fn resolved(source: Source, terminals: &[Source], pads: &[Source]) -> Value {
    json!({"source": source.inspect(), "status": "resolved", "terminals": addresses(terminals), "pads": addresses(pads)})
}

/// One target of a report whose exact counterparts are unavailable in the resolver's `status`.
fn unavailable(source: Source, status: &str) -> Value {
    json!({"source": source.inspect(), "status": status, "terminals": [], "pads": []})
}

/// Qualified addresses in the published correspondence vocabulary.
fn addresses(sources: &[Source]) -> Vec<Value> {
    sources.iter().map(|source| source.inspect()).collect()
}

/// A pin reports every exact land (one-to-many) in the board pane and a land reports its exact
/// pin in the schematic pane, as painted. The latest source replaces the report and clearing it,
/// an authored revision or a new project empties it. Focus, cameras, selections, panels and the
/// document stay as they were.
#[test]
fn inspect_editor_reports_exact_counterparts_in_both_directions() {
    let (mut h, sch, pcb) = fixture();
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let before = authored(&h);
    let (pin_1, _) = terminal(&h, "R1", "1");
    let (pin_2, _) = terminal(&h, "R1", "2");
    let (land_1, land_2, land_3) = (pad(&h, "1"), pad(&h, "2"), pad(&h, "3"));
    let idle = editor(&mut h, connection);
    assert_eq!(received(&mut h, connection, sch), Value::Null);
    assert_eq!(received(&mut h, connection, pcb), Value::Null);

    inspect_targets(&mut h, connection, sch, &[pin_1]);
    assert_eq!(
        received(&mut h, connection, pcb),
        json!({"source_view": sch.0, "targets": [resolved(pin_1, &[pin_1], &[land_1, land_3])], "highlighted": addresses(&[land_1, land_3])})
    );
    assert_eq!(lit_pads(&h, pcb), ["1", "3"], "the report names the lands the pane paints");
    assert_eq!(received(&mut h, connection, sch), Value::Null, "the source view receives nothing");
    assert_eq!(besides_inspection(editor(&mut h, connection)), besides_inspection(idle.clone()));

    // The board pane becomes the latest source; the sheet's own older inspection is not reported.
    inspect_targets(&mut h, connection, pcb, &[land_3]);
    assert_eq!(
        received(&mut h, connection, sch),
        json!({"source_view": pcb.0, "targets": [resolved(land_3, &[pin_1], &[land_1, land_3])], "highlighted": addresses(&[pin_1])})
    );
    assert_eq!(received(&mut h, connection, pcb), Value::Null);
    inspect_targets(&mut h, connection, pcb, &[land_2]);
    assert_eq!(
        received(&mut h, connection, sch),
        json!({"source_view": pcb.0, "targets": [resolved(land_2, &[pin_2], &[land_2])], "highlighted": addresses(&[pin_2])})
    );
    inspect_targets(&mut h, connection, pcb, &[]);
    assert_eq!(received(&mut h, connection, sch), Value::Null, "cleared with the source inspection");
    assert_eq!(besides_inspection(editor(&mut h, connection)), besides_inspection(idle));
    assert_eq!(authored(&h), before);

    inspect_targets(&mut h, connection, sch, &[pin_1]);
    assert_ne!(received(&mut h, connection, pcb), Value::Null);
    h.state_mut().run("project.rename", &json!({"name":"Peer edit"}));
    h.run();
    assert_eq!(received(&mut h, connection, pcb), Value::Null, "cleared by an authored revision");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(received(&mut h, connection, pcb), Value::Null, "Undo does not bring it back");

    inspect_targets(&mut h, connection, sch, &[pin_1]);
    assert_ne!(received(&mut h, connection, pcb), Value::Null);
    h.state_mut().run("project.new", &json!({"create_board":true}));
    h.run();
    let replaced = editor(&mut h, connection);
    assert!(replaced["views"].as_array().unwrap().iter().all(|view| view["inspection_counterparts"].is_null()), "cleared with the project");
}

/// An unavailable mapping is reported with the resolver's state and no address: no owner, no
/// other land and no source-side endpoint stands in. A resolved target beside it keeps its own.
#[test]
fn inspect_editor_reports_unavailable_counterpart_states() {
    let (mut h, sch, pcb) = fixture();
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let (pin_1, _) = terminal(&h, "R1", "1");
    let (unassigned, _) = terminal(&h, "R2", "1");
    let (land_1, land_3, land_4) = (pad(&h, "1"), pad(&h, "3"), pad(&h, "4"));

    inspect_targets(&mut h, connection, sch, &[unassigned]);
    assert_eq!(
        received(&mut h, connection, pcb),
        json!({"source_view": sch.0, "targets": [unavailable(unassigned, "unassigned")], "highlighted": []})
    );
    assert!(lit_pads(&h, pcb).is_empty());
    inspect_targets(&mut h, connection, sch, &[pin_1, unassigned]);
    assert_eq!(
        received(&mut h, connection, pcb),
        json!({
            "source_view": sch.0,
            "targets": [resolved(pin_1, &[pin_1], &[land_1, land_3]), unavailable(unassigned, "unassigned")],
            "highlighted": addresses(&[land_1, land_3]),
        })
    );
    inspect_targets(&mut h, connection, pcb, &[land_4]);
    assert_eq!(
        received(&mut h, connection, sch),
        json!({"source_view": pcb.0, "targets": [unavailable(land_4, "unconnected_pad")], "highlighted": []})
    );
}

/// `highlighted` follows the receiving view: lands on hidden copper layers are left out there
/// while another board pane still lists them, a pane of the source's own kind lists the pin's
/// appearance on its sheet, and the Pins/Pads selection filters do not matter. Reading the report
/// moves no camera, and Reveal frames the lands without changing the report, focus or selection.
#[test]
fn inspect_editor_reports_what_each_receiving_view_shows() {
    let (mut h, sch, pcb) = fixture();
    let board_peer = open_pane(&mut h, pcb, Workspace::Board);
    let sheet_peer = open_pane(&mut h, sch, Workspace::Schematic);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let ctx = h.ctx.clone();
    let before = authored(&h);
    let (pin_1, _) = terminal(&h, "R1", "1");
    let (land_1, land_3) = (pad(&h, "1"), pad(&h, "3"));
    let exact = [resolved(pin_1, &[pin_1], &[land_1, land_3])];
    let copper: Vec<String> = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let copper = pcbcraft_engine::board::setup::LayerPurpose::Copper;
        board.layers().into_iter().filter(|layer| layer.purpose == copper).map(|layer| layer.id.to_string()).collect()
    };
    h.state_mut().views.view_mut(pcb).unwrap().board.hidden_layers.extend(copper.iter().cloned());
    h.state_mut().set_selection_filters(board_peer, &json!({"pads":false})).unwrap();
    park(&mut h, board_peer);
    let parked = placement(&h, board_peer);

    h.state_mut().activate_editor(&ctx, sch);
    inspect_targets(&mut h, connection, sch, &[pin_1]);
    assert_eq!(received(&mut h, connection, pcb), json!({"source_view": sch.0, "targets": exact, "highlighted": []}));
    assert!(lit_pads(&h, pcb).is_empty(), "the pane with hidden copper paints no land");
    let shown = json!({"source_view": sch.0, "targets": exact, "highlighted": addresses(&[land_1, land_3])});
    assert_eq!(received(&mut h, connection, board_peer), shown);
    assert_eq!(received(&mut h, connection, sheet_peer), json!({"source_view": sch.0, "targets": exact, "highlighted": addresses(&[pin_1])}));
    assert_eq!(placement(&h, board_peer), parked, "reading the report moves no camera");

    h.state_mut().activate_editor(&ctx, board_peer);
    h.run();
    reveal(&mut h);
    assert_ne!(placement(&h, board_peer), parked, "Reveal frames the exact lands");
    assert_eq!(placement(&h, board_peer).1, parked.1, "at the receiving zoom");
    assert_eq!(received(&mut h, connection, board_peer), shown);
    assert_eq!(lit_pads(&h, board_peer), ["1", "3"]);
    assert_eq!(h.state().views.active.id(), board_peer);
    assert_eq!(h.state().views.view(sch).unwrap().inspection, [pin_1]);
    assert!(h.state().views.view(board_peer).unwrap().board.selection.is_empty());
    assert!(h.state().views.view(board_peer).unwrap().inspection.is_empty());
    assert_eq!(authored(&h), before);
}

/// Hiding the inspected land's copper through `view.set_layer_visibility` ends the inspection
/// before the command replies, so the reply already matches the canvases of the next frame.
#[test]
fn layer_visibility_reply_drops_an_inspection_it_hid() {
    let (mut h, sch, pcb) = fixture();
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let land_2 = pad(&h, "2");
    // Showing only a layer that is not copper hides every land, whichever side it is on.
    let other = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let copper = pcbcraft_engine::board::setup::LayerPurpose::Copper;
        board.layers().into_iter().find(|layer| layer.purpose != copper).map(|layer| layer.id.to_string()).unwrap()
    };
    window(&mut h, connection, "view.set_layer", json!({"view": pcb.0, "layer": other, "active": true}));
    inspect_targets(&mut h, connection, pcb, &[land_2]);
    assert_ne!(received(&mut h, connection, sch), Value::Null);

    let reply = window(&mut h, connection, "view.set_layer_visibility", json!({"view": pcb.0, "mode": "active"}));
    let views = reply["views"].as_array().unwrap();
    assert!(views.iter().all(|view| view["inspection_counterparts"].is_null()), "{views:?}");
    assert!(h.state().views.view(pcb).unwrap().inspection.is_empty());
    assert_eq!(received(&mut h, connection, sch), Value::Null);
}

/// Two inspected lands of one pin share their counterparts: each target lists the whole group,
/// and `highlighted` names every painted address once.
#[test]
fn inspect_editor_lists_a_shared_counterpart_once() {
    let (mut h, sch, pcb) = fixture();
    let board_peer = open_pane(&mut h, pcb, Workspace::Board);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let (pin_1, _) = terminal(&h, "R1", "1");
    let (land_1, land_3) = (pad(&h, "1"), pad(&h, "3"));
    let targets = [resolved(land_1, &[pin_1], &[land_1, land_3]), resolved(land_3, &[pin_1], &[land_1, land_3])];

    inspect_targets(&mut h, connection, pcb, &[land_1, land_3]);
    assert_eq!(received(&mut h, connection, sch), json!({"source_view": pcb.0, "targets": targets, "highlighted": addresses(&[pin_1])}));
    assert_eq!(
        received(&mut h, connection, board_peer),
        json!({"source_view": pcb.0, "targets": targets, "highlighted": addresses(&[land_1, land_3])})
    );
}

/// The editor inspects a pad again after an edit of that pad's own test point, so the receiving
/// view reports it at the new revision. Any other authored revision clears the report.
#[test]
fn inspect_editor_reports_a_pad_the_editor_inspects_again_after_its_own_edit() {
    let (mut h, sch, pcb) = fixture();
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let ctx = h.ctx.clone();
    let (pin_2, _) = terminal(&h, "R1", "2");
    let land_2 = pad(&h, "2");
    let report = json!({"source_view": pcb.0, "targets": [resolved(land_2, &[pin_2], &[land_2])], "highlighted": addresses(&[pin_2])});
    h.state_mut().activate_editor(&ctx, pcb);
    inspect_targets(&mut h, connection, pcb, &[land_2]);
    assert_eq!(received(&mut h, connection, sch), report);

    let revision = h.state().session.revision();
    let address = land_2.inspect();
    let target = json!({"kind": "pad", "footprint": address["footprint"], "pad": address["pad"]});
    let params = json!({"board": address["board"], "target": target, "purpose": "assembly", "sides": "top", "expected_revision": revision});
    h.state_mut().run(pcbcraft_engine::SET_TEST_POINT, &params);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    assert_ne!(h.state().session.revision(), revision);
    assert_eq!(received(&mut h, connection, sch), report, "the pad is inspected again at the new revision");

    h.state_mut().run("project.rename", &json!({"name":"Peer edit"}));
    h.run();
    assert_eq!(received(&mut h, connection, sch), Value::Null, "another authored revision clears it");
}

/// Counterpart detail has one share of the editor reply for all views. Within it every report
/// is whole; one byte past it every report keeps its `source_view` and says `truncated`, though
/// each alone would fit.
#[test]
fn counterpart_reports_of_all_views_share_one_part_of_the_reply() {
    let (mut h, sch, pcb) = fixture();
    let board_peer = open_pane(&mut h, pcb, Workspace::Board);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let (pin_1, _) = terminal(&h, "R1", "1");
    inspect_targets(&mut h, connection, sch, &[pin_1]);
    let views = [sch, pcb, board_peer];
    let whole: Vec<Value> = views.iter().map(|view| received(&mut h, connection, *view)).collect();
    let sizes: Vec<usize> = whole.iter().skip(1).map(|report| serde_json::to_vec(report).unwrap().len()).collect();
    let share: usize = sizes.iter().sum();
    assert!(whole[0].is_null() && sizes.iter().all(|size| *size > 4 && *size < share - 1), "{sizes:?}");

    let app = h.state();
    assert_eq!(app.views.inspect_counterparts(&views, &app.session, share), whole, "reports within their share are complete");
    let marker = json!({"source_view": sch.0, "truncated": true});
    assert_eq!(app.views.inspect_counterparts(&views, &app.session, share - 1), [Value::Null, marker.clone(), marker]);
}

/// A reply that does not fit its frame with the counterpart reports leaves them out and keeps
/// everything else; a reply that fits, or carries no report, is returned as it was.
#[test]
fn an_editor_reply_too_large_for_its_frame_leaves_the_reports_out() {
    let (mut h, sch, pcb) = fixture();
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let (pin_1, _) = terminal(&h, "R1", "1");
    inspect_targets(&mut h, connection, sch, &[pin_1]);
    let whole = editor(&mut h, connection);
    assert_ne!(received(&mut h, connection, pcb), Value::Null);
    let size = serde_json::to_vec(&whole).unwrap().len();
    let within = |limit: usize| move |reply: &Value| serde_json::to_vec(reply).unwrap().len() <= limit;

    let mut reply = whole.clone();
    crate::window_commands::fit_counterpart_reports(&mut reply, within(size));
    assert_eq!(reply, whole, "a reply that fits keeps its reports");
    crate::window_commands::fit_counterpart_reports(&mut reply, within(size - 1));
    assert!(reply["views"].as_array().unwrap().iter().all(|view| view["inspection_counterparts"].is_null()));
    assert_eq!(besides_inspection(reply.clone()), besides_inspection(whole.clone()));
    assert_eq!(reply["views"][0]["inspection_selection"], whole["views"][0]["inspection_selection"]);
    let without = reply.clone();
    crate::window_commands::fit_counterpart_reports(&mut reply, |_| false);
    assert_eq!(reply, without, "a reply without a report is not measured");
}
