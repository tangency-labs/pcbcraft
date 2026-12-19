//! Review comment commands, storage and how comments follow the objects they are pinned to.

use super::*;
use crate::{
    error_codes::ErrorCode,
    persistence::{Documents, ENTRY_POINT, decode_documents, document_format, encode_documents, project_owns_comments},
};

/// A board project with two placed and connected parts, routed on the board.
fn fixture() -> Session {
    use crate::board::track::tests::{copper_layers, route, routed_fixture};
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    route(&mut session, layer, &[Point { x_nm: 40_000_000, y_nm: 40_000_000 }, Point { x_nm: 50_000_000, y_nm: 40_000_000 }]).unwrap();
    session
}

/// Run a comment command at the current revision.
fn run(session: &mut Session, id: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.execute(id, &params)
}

/// Add a comment and return its ID.
fn add(session: &mut Session, mut params: Value) -> String {
    params["text"] = json!("Move this closer to U1.\nIt is far from its supply pin.");
    params["author"] = json!("Ada");
    run(session, ADD, params).unwrap()["comment"].as_str().unwrap().to_owned()
}

/// The listed comment with this ID.
fn listed(session: &mut Session, id: &str) -> Value {
    let reply = session.execute(LIST, &json!({})).unwrap();
    reply["comments"].as_array().unwrap().iter().find(|comment| comment["id"] == id).cloned().unwrap()
}

fn undo(session: &mut Session) {
    session.apply("edit.undo", &json!({})).unwrap();
}

fn documents(session: &Session) -> Documents {
    encode_documents(session.snapshot().unwrap()).unwrap()
}

/// Every kind of object a comment can follow resolves to a position on its own drawing.
#[test]
fn comments_can_follow_each_kind_of_object() {
    let mut session = fixture();
    let project = session.snapshot().unwrap();
    let board = project.board_target().unwrap().board;
    let view = project.boards().next().unwrap();
    let symbol = project.symbols()[0].id();
    let footprint = view.footprint_ids().next().unwrap();
    let pad = view.footprint(&footprint).unwrap().pads[0].clone();
    let net = project.net_registry.records.iter().find(|record| matches!(record.state, crate::nets::State::Active {})).unwrap().id;
    let spot = json!({"x_nm":1_000_000,"y_nm":2_000_000});
    for (place, object, at) in [
        ("sheet", json!({"symbol":symbol}), None),
        ("sheet", json!({"pin":{"symbol":symbol,"terminal":"1"}}), None),
        ("sheet", json!({"net":net}), Some(&spot)),
        ("board", json!({"net":net}), Some(&spot)),
        ("board", json!({"footprint":footprint}), None),
        ("board", json!({"pad":{"footprint":footprint,"pad":"1"}}), None),
        ("board", json!({"track":view.tracks()[0].id}), None),
    ] {
        let mut params = json!({"object":object});
        params[place] = if place == "board" { json!(board) } else { json!(project.sheet_target().sheet) };
        if let Some(at) = at {
            params["at"] = at.clone();
        }
        let id = add(&mut session, params);
        let comment = listed(&mut session, &id);
        assert_eq!(comment["object"], object);
        assert_eq!(comment["exists"], true, "{object}");
        if let Some(at) = at {
            assert_eq!(&comment["at"], at);
        }
        if object.get("pad").is_some() {
            assert_eq!(comment["at"], json!(pad.center));
        }
    }
    let before = documents(&session);
    assert_eq!(documents(&reopened(&before)), before, "every anchor kind reopens and saves byte for byte");
}

fn reopened(documents: &Documents) -> Session {
    let mut session = Session::default();
    session.open_snapshot(decode_documents(documents).unwrap());
    session
}

/// A comment stays with a moved part without being edited, and outlives a deleted one: it keeps
/// the place it was written at and says its object is gone.
#[test]
fn a_comment_follows_its_part_and_outlives_it() {
    let mut session = fixture();
    let board = session.project().unwrap().board_target().unwrap().board;
    let footprint = session.snapshot().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
    let id = add(&mut session, json!({"board":board,"object":{"footprint":footprint}}));
    let written = listed(&mut session, &id)["at"].clone();
    let path = format!("comments/{id}.json");
    let file = documents(&session)[&path].clone();

    let moved = json!({"x_nm":written["x_nm"].as_i64().unwrap() + 5_000_000,"y_nm":written["y_nm"].as_i64().unwrap() + 5_000_000});
    let items = json!({"footprints":[footprint]});
    run(&mut session, crate::board::movement::MOVE_ITEMS, json!({"items":items,"dx_nm":5_000_000,"dy_nm":5_000_000})).unwrap();
    assert_eq!(listed(&mut session, &id)["at"], moved);
    assert_eq!(documents(&session)[&path], file, "moving a part does not touch its comments");

    run(&mut session, crate::board::clipboard::DELETE, json!({"items":items})).unwrap();
    let mut session = reopened(&documents(&session));
    let comment = listed(&mut session, &id);
    assert_eq!((&comment["exists"], &comment["at"]), (&json!(false), &written));
}

/// Comments and alternate parts are saved together and reopen unchanged.
#[test]
fn comments_are_saved_with_alternate_parts() {
    let mut session = fixture();
    let board = session.project().unwrap().board_target().unwrap().board;
    let component = session.inspect()["project"]["components"][0]["id"].clone();
    let alternates = json!([{"manufacturer":"Vishay","mpn":"CRCW040210K0FKED"}]);
    let edits = json!({"edits":[{"component":component,"alternates":alternates}]});
    run(&mut session, crate::part_instances::SET_FIELDS, edits).unwrap();
    let footprint = session.snapshot().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
    let id = add(&mut session, json!({"board":board,"object":{"footprint":footprint}}));

    let saved = documents(&session);
    let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    assert_eq!((&entry["format"], &entry["components"][0]["alternates"]), (&json!("pcbcraft-project/79"), &alternates));
    let mut session = reopened(&saved);
    assert_eq!(listed(&mut session, &id)["exists"], true);
    assert_eq!(documents(&session), saved, "a save after reopening changes nothing");
}

/// Comments and shown page references are saved together. Hiding the references keeps the format,
/// because the project still owns its comments.
#[test]
fn comments_are_saved_with_page_references() {
    let mut session = fixture();
    let board = session.project().unwrap().board_target().unwrap().board;
    let footprint = session.snapshot().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
    add(&mut session, json!({"board":board,"object":{"footprint":footprint}}));
    let hidden = documents(&session);
    run(&mut session, crate::page_references::SET, json!({"show":true,"limit":4})).unwrap();

    let shown = documents(&session);
    let entry: Value = serde_json::from_slice(&shown[ENTRY_POINT]).unwrap();
    assert_eq!((&entry["format"], &entry["page_references"]), (&json!("pcbcraft-project/79"), &json!({"limit":4})));
    let mut session = reopened(&shown);
    assert_eq!(documents(&session), shown, "a save after reopening changes nothing");
    run(&mut session, crate::page_references::SET, json!({"show":false})).unwrap();
    assert_eq!(documents(&session), hidden);
}

/// A comment on a symbol follows it to the sheet that splitting moves it to, while the stored
/// comment stays as written. A new comment has to name the sheet its object is on.
#[test]
fn a_comment_follows_its_symbol_to_another_sheet() {
    let mut session = fixture();
    let project = session.snapshot().unwrap();
    let (first, symbol) = (project.sheet_target().sheet, project.symbols()[0].id());
    let id = add(&mut session, json!({"object":{"symbol":symbol}}));
    run(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Power"})).unwrap();
    let mut moved = session.snapshot().unwrap().as_ref().clone();
    let sheets = Arc::make_mut(&mut moved.sheets);
    let placed = Arc::make_mut(&mut sheets[0].symbols).remove(0);
    let second = sheets[1].sheet_id;
    Arc::make_mut(&mut sheets[1].symbols).push(placed);
    let comment = moved.review_comments()[&Uuid::parse_str(&id).unwrap()].clone();
    let location = moved.locate_comment(&comment.anchor);
    assert_eq!((location.place, location.exists), (Place::Sheet(second), true));
    assert_eq!(comment.anchor.place, Place::Sheet(first));

    let error = run(&mut session, ADD, json!({"sheet":second,"object":{"symbol":symbol},"text":"Check","author":"Ada"})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound);
}

/// Replies, the resolved state and deletion each take one undo step, and a state that already
/// holds takes none.
#[test]
fn a_comment_is_answered_resolved_and_deleted() {
    let mut session = fixture();
    let id = add(&mut session, json!({"at":{"x_nm":0,"y_nm":0}}));
    run(&mut session, REPLY, json!({"comment":id,"text":"Done","author":"Lin"})).unwrap();
    run(&mut session, SET_RESOLVED, json!({"comment":id,"resolved":true})).unwrap();
    let revision = session.revision();
    run(&mut session, SET_RESOLVED, json!({"comment":id,"resolved":true})).unwrap();
    assert_eq!(session.revision(), revision);
    assert_eq!(session.inspect()["project"]["review_comments"], json!({"open":0,"resolved":1}));
    let comment = listed(&mut session, &id);
    assert_eq!(
        (&comment["resolved"], &comment["replies"][0]["text"], &comment["replies"][0]["author"]),
        (&json!(true), &json!("Done"), &json!("Lin"))
    );
    let count =
        |session: &mut Session, resolved: bool| session.execute(LIST, &json!({"resolved":resolved})).unwrap()["comments"].as_array().unwrap().len();
    assert_eq!((count(&mut session, true), count(&mut session, false)), (1, 0));

    run(&mut session, DELETE, json!({"comment":id})).unwrap();
    assert!(!documents(&session).contains_key(&format!("comments/{id}.json")));
    for _ in 0..4 {
        session.apply("edit.undo", &json!({})).unwrap();
    }
    assert!(session.project().unwrap().review_comments().is_empty());
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(listed(&mut session, &id)["resolved"], false);
}

/// A comment adds its own file and changes only the header of the entry point, so comments from
/// two branches merge as two files. The header stays when the last comment goes, also by Undo after
/// a save, so a comment that another branch adds is still read.
#[test]
fn comments_from_two_branches_merge_as_files() {
    let session = fixture();
    let base = documents(&session);
    let (mut ours, mut theirs) = (reopened(&base), reopened(&base));
    let at = json!({"at":{"x_nm":0,"y_nm":0}});
    let (first, second) = (add(&mut ours, at.clone()), add(&mut theirs, at));
    let (ours, theirs) = (documents(&ours), documents(&theirs));
    for (files, id) in [(&ours, &first), (&theirs, &second)] {
        let changed: Vec<_> = files.iter().filter(|(path, bytes)| base.get(*path) != Some(*bytes)).map(|(path, _)| path.clone()).collect();
        assert_eq!(changed, [format!("comments/{id}.json"), ENTRY_POINT.to_owned()]);
        assert!(project_owns_comments(&files[ENTRY_POINT]) && !project_owns_comments(&base[ENTRY_POINT]));
    }
    assert_eq!(ours[ENTRY_POINT], theirs[ENTRY_POINT], "both branches change the entry point the same way");

    let mut merged = ours.clone();
    merged.extend(theirs.clone());
    let opened = reopened(&merged);
    assert_eq!(opened.project().unwrap().review_comments().len(), 2);
    assert_eq!(documents(&opened), merged);

    let mut emptied = reopened(&ours);
    run(&mut emptied, DELETE, json!({"comment":first})).unwrap();
    let mut deleted = documents(&emptied);
    assert!(!deleted.contains_key(&format!("comments/{first}.json")));
    assert_eq!(deleted[ENTRY_POINT], ours[ENTRY_POINT]);
    assert_eq!(documents(&reopened(&deleted)), deleted);
    let path = format!("comments/{second}.json");
    deleted.insert(path.clone(), theirs[&path].clone());
    assert_eq!(reopened(&deleted).project().unwrap().review_comments().len(), 1);

    let mut undone = reopened(&base);
    add(&mut undone, json!({"at":{"x_nm":0,"y_nm":0}}));
    let saved = undone.snapshot().unwrap();
    undo(&mut undone);
    assert_eq!(documents(&undone), base, "undo before a save leaves no trace");
    undone.apply("edit.redo", &json!({})).unwrap();
    undone.adopt_saved_metadata(&saved, &saved);
    undo(&mut undone);
    assert!(undone.project().unwrap().review_comments().is_empty());
    assert_eq!(documents(&undone)[ENTRY_POINT], ours[ENTRY_POINT]);
}

/// A board stored below `comments` is not mistaken for a comment, with or without comments.
#[test]
fn a_comments_layout_root_holds_the_board_and_the_comments() {
    let session = fixture();
    let rooted = session.snapshot().unwrap().with_board_folders("comments").unwrap();
    let before = encode_documents(Arc::new(rooted)).unwrap();
    assert!(before.keys().any(|path| path.starts_with("comments/boards/")), "{:?}", before.keys());
    let mut session = reopened(&before);
    let id = add(&mut session, json!({"at":{"x_nm":0,"y_nm":0}}));
    let after = documents(&session);
    assert!(after.contains_key(&format!("comments/{id}.json")));
    assert_eq!(documents(&reopened(&after)), after);
}

/// A part in the corner of the drawing area has a pin outside it. A comment there would not open
/// again, so it is refused.
#[test]
fn a_comment_on_a_pin_outside_the_drawing_area_is_refused() {
    use crate::schematic::{GRID_NM, MAX_CENTER_NM};
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let corner = MAX_CENTER_NM / GRID_NM * GRID_NM;
    run(&mut session, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":corner,"y_nm":corner})).unwrap();
    let symbol = session.project().unwrap().symbols()[0].id();
    let results = ["1", "2"].map(|pin| {
        let object = json!({"pin":{"symbol":symbol,"terminal":pin}});
        run(&mut session, ADD, json!({"object":object,"text":"Check","author":"Ada"}))
    });
    let errors: Vec<_> = results.iter().filter_map(|result| result.as_ref().err()).map(ToString::to_string).collect();
    assert!(matches!(errors.as_slice(), [error] if error.contains("drawing area")), "{errors:?}");
    reopened(&documents(&session));
}

/// Nothing exported from the board changes when it has comments.
#[test]
fn fabrication_output_ignores_comments() {
    let mut session = fixture();
    let outline = session.project().unwrap().board_view(session.project().unwrap().board_target().unwrap()).unwrap();
    let outline = outline.layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let corners = [(-60, -60), (60, -60), (60, 60), (-60, 60)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
    run(&mut session, crate::ADD_DRAWING, json!({"layer":outline,"points":corners,"closed":true,"stroke_nm":100_000})).unwrap();
    let export = |session: &mut Session| {
        let mut reply = session.execute(crate::netlist::EXPORT_NETLIST, &json!({})).unwrap();
        reply.as_object_mut().unwrap().remove("revision");
        reply
    };
    let files = |session: &Session| session.snapshot().unwrap().boards().next().unwrap().fabrication_outputs();
    let before = (export(&mut session), files(&session));
    assert!(before.1.is_ok(), "{:?}", before.1);
    let board = session.project().unwrap().board_target().unwrap().board;
    add(&mut session, json!({"board":board,"at":{"x_nm":0,"y_nm":0}}));
    assert_eq!((export(&mut session), files(&session)), before);
}

/// A comment on a net needs a sheet that the net is on.
#[test]
fn a_net_comment_needs_a_sheet_with_that_net() {
    let mut session = fixture();
    let project = session.snapshot().unwrap();
    let net = project.net_registry.records.iter().find(|record| matches!(record.state, crate::nets::State::Active {})).unwrap().id;
    let sheet = project.sheet_target().sheet;
    run(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Empty"})).unwrap();
    let project = session.snapshot().unwrap();
    let empty = project.sheets().map(|view| view.target.sheet).find(|id| *id != sheet).unwrap();
    assert!(project.net_is_on_sheet(net, sheet) && !project.net_is_on_sheet(net, empty));
    let before = documents(&session);
    let request = |sheet| json!({"sheet":sheet,"object":{"net":net},"at":{"x_nm":0,"y_nm":0},"text":"Check","author":"Ada"});
    let error = run(&mut session, ADD, request(empty)).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound, "{error}");
    assert_eq!(documents(&session), before);
    run(&mut session, ADD, request(sheet)).unwrap();
}

/// A net stays where its members are. Once its parts are on another sheet, a comment on the old
/// sheet keeps its place and point but no longer counts as on an object.
#[test]
fn a_net_comment_stays_behind_when_its_net_leaves_the_sheet() {
    let mut session = fixture();
    let project = session.snapshot().unwrap();
    let sheet = project.sheet_target().sheet;
    let net = project.net_registry.records.iter().find(|record| matches!(record.state, crate::nets::State::Active {})).unwrap().id;
    let spot = Point { x_nm: 3_000_000, y_nm: 4_000_000 };
    let id = add(&mut session, json!({"sheet":sheet,"object":{"net":net},"at":spot}));
    let stored = session.snapshot().unwrap().review_comments()[&id.parse::<Uuid>().unwrap()].clone();
    assert!(session.snapshot().unwrap().locate_comment(&stored.anchor).exists);
    let mut without = session.snapshot().unwrap().as_ref().clone();
    let drawing = &mut Arc::make_mut(&mut without.sheets)[0];
    Arc::make_mut(&mut drawing.symbols).clear();
    let location = without.locate_comment(&stored.anchor);
    assert_eq!((location.place, location.at, location.exists), (Place::Sheet(sheet), spot, false));
}

/// The accepted pads of a part stay on the board until an update removes them, so a comment on their
/// net does too, also after the part is excluded from the board.
#[test]
fn a_net_stays_on_the_board_while_its_accepted_pads_do() {
    let mut session = fixture();
    let project = session.snapshot().unwrap();
    let net = project.net_registry.records.iter().find(|record| matches!(record.state, crate::nets::State::Active {})).unwrap().id;
    assert!(project.net_is_on_board(net));
    let attributes = json!({"do_not_populate":false,"exclude_from_bom":false,"exclude_from_board":true,
        "exclude_from_simulation":false,"exclude_from_position_files":false});
    for symbol in project.symbols.iter().map(|symbol| symbol.id()) {
        let params = json!({"symbol":symbol,"metadata":{"fields":{},"attributes":attributes}});
        run(&mut session, crate::SET_SYMBOL_FIELDS, params).unwrap();
    }
    let project = session.snapshot().unwrap();
    assert!(project.symbols.iter().all(|symbol| !project.component_is_board_eligible(symbol.component)));
    assert!(project.net_is_on_board(net));
}

/// A via assigned to one net does not bring the nets that only have a label onto the board.
#[test]
fn a_net_with_only_a_label_is_not_on_the_board() {
    let mut session = fixture();
    run(&mut session, crate::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0})).unwrap();
    let project = session.snapshot().unwrap();
    let rows = project.inspect_net_registry().unwrap();
    let ground = rows["nets"].as_array().unwrap().iter().find(|row| row["name"] == "GND").unwrap();
    // The label's own net is registered too; take another one, whatever the IDs' order.
    let active = |record: &&crate::nets::Record| matches!(record.state, crate::nets::State::Active {});
    let net = project.net_registry.records.iter().filter(active).find(|record| json!(record.id) != ground["id"]).unwrap().id;
    let ground = json!({"kind":"derived","anchor":ground["anchor"]});
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net});
    run(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":-30_000_000,"y_nm":-30_000_000},"target":target})).unwrap();
    let project = session.snapshot().unwrap();
    let (promoted, label_net) = project.with_promoted_net(&crate::nets::ClassTarget::parse(&ground).unwrap()).unwrap();
    assert!(promoted.net_is_on_board(net) && !promoted.net_is_on_board(label_net));
    run(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":-40_000_000,"y_nm":-30_000_000},"target":ground})).unwrap();
    let project = session.snapshot().unwrap();
    let label_net = project.board.vias.iter().filter_map(|via| via.net_assignment).find(|address| address.net != net).unwrap().net;
    assert!(project.net_is_on_board(label_net));
}

/// A comment on a pin that is gone names the sheet and point where it was written.
#[test]
fn a_comment_on_a_deleted_pin_keeps_its_place() {
    let mut session = fixture();
    let project = session.snapshot().unwrap();
    let (sheet, symbol) = (project.sheet_target().sheet, project.symbols()[0].id());
    let id = add(&mut session, json!({"object":{"pin":{"symbol":symbol,"terminal":"1"}}}));
    let mut anchor = session.snapshot().unwrap().review_comments()[&id.parse::<Uuid>().unwrap()].anchor.clone();
    let Some(Object::Pin(pin)) = &mut anchor.object else { panic!("{anchor:?}") };
    pin.terminal = "99".into();
    let location = session.snapshot().unwrap().locate_comment(&anchor);
    assert_eq!((location.place, location.at, location.exists), (Place::Sheet(sheet), anchor.at, false));
}

/// Dates are those of the calendar, leap years included.
#[test]
fn comment_times_are_real_dates() {
    for time in ["2026-12-14T23:59:59Z", "2024-02-29T00:00:00Z", "2000-02-29T00:00:00Z"] {
        assert!(is_utc_time(time), "{time}");
    }
    for time in [
        "2026-02-30T12:00:00Z",
        "2026-02-29T12:00:00Z",
        "1900-02-29T12:00:00Z",
        "2026-13-01T12:00:00Z",
        "2026-00-10T12:00:00Z",
        "2026-04-31T12:00:00Z",
        "2026-04-00T12:00:00Z",
        "2026-04-01T24:00:00Z",
        "2026-04-01T12:60:00Z",
        "2026-04-01T12:00:60Z",
        "2026-04-01T12:00:00",
        "2026-04-é1T12:00:0Z",
    ] {
        assert!(!is_utc_time(time), "{time}");
    }
}

/// A resolved comment counts as large as it is when open, so one at the size limit can be reopened.
#[test]
fn resolving_a_comment_does_not_make_room() {
    let mut session = fixture();
    let sheet = session.project().unwrap().sheet_target().sheet;
    let id = add(&mut session, json!({"sheet":sheet,"at":{"x_nm":0,"y_nm":0}}));
    let template = session.project().unwrap().review_comments()[&id.parse::<Uuid>().unwrap()].as_ref().clone();
    // Eleven comments with full replies are over the limit; shorten replies until they are exactly at it.
    let reply = |id: u128| Reply { id: Uuid::from_u128(id), author: "Ada".into(), created: template.created.clone(), text: "x".repeat(MAX_TEXT) };
    let mut comments: Comments = (1..=11)
        .map(|n| {
            let replies = (0..MAX_REPLIES as u128).map(|m| reply(1_000 * n + m)).collect();
            (Uuid::from_u128(n), Arc::new(Comment { id: Uuid::from_u128(n), replies, ..template.clone() }))
        })
        .collect();
    let size = |comments: &Comments| comments.values().map(|comment| comment.encode().unwrap().len()).sum::<usize>();
    let mut excess = size(&comments) - MAX_BYTES;
    for comment in comments.values_mut() {
        for reply in &mut Arc::make_mut(comment).replies {
            let cut = excess.min(MAX_TEXT - 1);
            reply.text.truncate(MAX_TEXT - cut);
            excess -= cut;
        }
    }
    assert_eq!(size(&comments), MAX_BYTES);
    check_totals(&comments).unwrap();
    let first = comments.values_mut().next().unwrap();
    Arc::make_mut(first).resolved = true;
    check_totals(&comments).unwrap();
    let last = comments.values_mut().next_back().unwrap();
    Arc::make_mut(last).text.push('x');
    assert!(check_totals(&comments).is_err(), "the resolved comment needs its byte back to reopen");
}

/// Requests that name nothing, the wrong drawing or too much text are refused and change nothing.
#[test]
fn bad_requests_change_nothing() {
    let mut session = fixture();
    let before = documents(&session);
    let board = session.project().unwrap().board_target().unwrap().board;
    let sheet = session.project().unwrap().sheet_target().sheet;
    let at = json!({"x_nm":0,"y_nm":0});
    let missing = Uuid::from_u128(5);
    for (params, code) in [
        (json!({}), ErrorCode::InvalidParams),
        (json!({"sheet":sheet,"board":board,"at":at}), ErrorCode::InvalidParams),
        (json!({"board":board,"object":{"symbol":"symbol-1"}}), ErrorCode::InvalidParams),
        (json!({"object":{"footprint":"footprint-1"}}), ErrorCode::InvalidParams),
        (json!({"object":{"symbol":"symbol-999"}}), ErrorCode::NotFound),
        (json!({"object":{"symbol":"symbol-01"}}), ErrorCode::InvalidParams),
        (json!({"board":board,"object":{"track":missing}}), ErrorCode::NotFound),
        (json!({"board":board,"object":{"net":missing},"at":at}), ErrorCode::NotFound),
        (json!({"board":missing,"at":at}), ErrorCode::NotFound),
        (json!({"at":at,"text":"  "}), ErrorCode::InvalidParams),
        (json!({"at":at,"text":"x".repeat(MAX_TEXT + 1)}), ErrorCode::InvalidParams),
        (json!({"at":at,"author":"two\nlines"}), ErrorCode::InvalidParams),
        (json!({"at":at,"author":"Ada\u{2028}Lovelace"}), ErrorCode::InvalidParams),
        (json!({"at":at,"author":"Ada\u{2029}Lovelace"}), ErrorCode::InvalidParams),
    ] {
        let mut request = json!({"text":"Check","author":"Ada"});
        request.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
        let error = run(&mut session, ADD, request).unwrap_err();
        assert_eq!(error.code(), code, "{params}: {error}");
    }
    for id in [REPLY, DELETE, SET_RESOLVED] {
        let mut request = json!({"comment":missing});
        if id == REPLY {
            request = json!({"comment":missing,"text":"Done","author":"Ada"});
        } else if id == SET_RESOLVED {
            request["resolved"] = json!(true);
        }
        assert_eq!(run(&mut session, id, request).unwrap_err().code(), ErrorCode::NotFound, "{id}");
    }
    assert_eq!(documents(&session), before);
}

/// Damaged, misplaced and unowned comment files are refused by name instead of being dropped.
#[test]
fn invalid_comment_files_are_refused() {
    let mut session = fixture();
    let base = documents(&session);
    let id = add(&mut session, json!({"at":{"x_nm":0,"y_nm":0}}));
    let files = documents(&session);
    let path = format!("comments/{id}.json");
    assert_eq!(document_format(&files[&path]).as_deref(), Some(FORMAT));
    let stored: Value = serde_json::from_slice(&files[&path]).unwrap();
    let refused = |change: &dyn Fn(&mut Value)| {
        let mut value = stored.clone();
        change(&mut value);
        let mut files = files.clone();
        files.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        let error = decode_documents(&files).err().unwrap_or_else(|| panic!("accepted {value}"));
        assert!(error.contains(&path), "{error}");
    };
    refused(&|value| value["text"] = json!(""));
    refused(&|value| value["created"] = json!("yesterday"));
    refused(&|value| value["extra"] = json!(1));
    refused(&|value| value["anchor"]["object"] = Value::Null);
    refused(&|value| value["anchor"]["object"] = json!({"track":Uuid::from_u128(5)}));
    refused(&|value| value["id"] = json!(Uuid::from_u128(5)));
    refused(&|value| value["replies"] = json!([{"id":id,"author":"Lin","created":"2026-01-31T12:00:00Z","text":"Same ID"}]));

    let mut unowned = base;
    unowned.insert(path.clone(), files[&path].clone());
    assert!(decode_documents(&unowned).err().unwrap().contains(&path));
}
