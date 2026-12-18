use super::{INSPECT_SHEET, KINDS, RECORD_KINDS};
use crate::{
    CONNECT_PINS, CommandError, DRAW_WIRE, PLACE_RESISTOR, Session, SessionScope, buses, hierarchy, net_labels,
    schematic::{GRID_NM as G, Point},
    sheet_graphics, sheet_text, sheets,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x * G, y_nm: y * G }
}

/// An orthogonal zigzag wire from (0, y) with 64 bends, two grid steps tall.
fn zigzag(s: &mut Session, sheet: Option<Uuid>, y: i64) {
    let bends: Vec<_> = (0..64).map(|k| p((k + 1) / 2, if (k / 2) % 2 == 0 { y + 2 } else { y })).collect();
    let mut params = json!({"from":p(0, y),"to":p(33, y),"bends":bends,"auto_heal":false});
    if let Some(sheet) = sheet {
        params["sheet"] = json!(sheet);
    }
    apply(s, DRAW_WIRE, params);
}

fn bounds(min: Point, max: Point) -> Value {
    json!({"min": min, "max": max})
}

/// Apply an edit at the current revision.
fn apply(s: &mut Session, id: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(id, &params).unwrap();
}

fn query(s: &mut Session, params: Value) -> Result<Value, CommandError> {
    s.execute(INSPECT_SHEET, &params)
}

/// Sheet UUIDs in project order.
fn sheet_ids(s: &Session) -> Vec<Uuid> {
    s.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect()
}

/// A root sheet with two connected resistors, an L-shaped free wire, a local label, a text, a
/// rectangle, a bus with one entry and a child sheet symbol; the child holds one hierarchical label and a
/// third sheet stays empty.
fn fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Sheet inspection"})).unwrap();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":20 * G,"y_nm":0}));
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.terminals()).collect();
    apply(&mut s, CONNECT_PINS, json!({"from":symbols[0][1].inspect(),"to":symbols[1][0].inspect()}));
    apply(&mut s, DRAW_WIRE, json!({"from":p(0, 10),"to":p(10, 20),"bends":[p(10, 10)],"auto_heal":false}));
    apply(&mut s, net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":30 * G,"y_nm":30 * G}));
    apply(&mut s, sheet_text::ADD, json!({"text":"Note","x_nm":-20 * G,"y_nm":-20 * G}));
    apply(&mut s, sheet_graphics::ADD, json!({"shape":{"kind":"rectangle","start":p(-40, -40),"end":p(-30, -30)}}));
    apply(&mut s, buses::DRAW, json!({"points":[p(0, -20), p(20, -20)]}));
    apply(&mut s, buses::PLACE_ENTRY, json!({"x_nm":4 * G,"y_nm":-20 * G,"direction":"down_right"}));
    let root = sheet_ids(&s)[0];
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":root,"name":"Child","x_nm":40 * G,"y_nm":0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target.id();
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child,"name":"LINK","direction":"input","x_nm":0,"y_nm":0}));
    apply(&mut s, sheets::CREATE_SHEET, json!({"name":"Other"}));
    s
}

/// IDs of the returned records of one kind.
fn ids(reply: &Value, kind: &str) -> BTreeSet<String> {
    objects(reply).iter().filter(|o| o["kind"] == kind).map(|o| o["record"]["id"].as_str().unwrap().to_owned()).collect()
}

fn objects(reply: &Value) -> &Vec<Value> {
    reply["sheet"]["objects"].as_array().unwrap()
}

/// Every record of a query, following `next` from offset 0.
fn all_pages(s: &mut Session, mut params: Value) -> (Vec<Value>, usize) {
    let mut records = Vec::new();
    let mut pages = 0;
    loop {
        let page = query(s, params.clone()).unwrap();
        pages += 1;
        records.extend(objects(&page).iter().cloned());
        let Some(next) = page["sheet"]["next"].as_object() else { break };
        assert_eq!(next["expected_revision"], page["revision"]);
        params["offset"] = next["offset"].clone();
        params["expected_revision"] = next["expected_revision"].clone();
    }
    (records, pages)
}

#[test]
fn selects_inside_and_crossing_items_with_bounds_and_kind_filters() {
    let mut s = fixture();
    let root = sheet_ids(&s)[0];
    let project = s.project().unwrap().for_sheet(s.project().unwrap().sheets().next().unwrap().target).unwrap();
    let (first, second) = (project.symbols()[0].id(), project.symbols()[1].id());
    let joining = project.wires()[0].id();
    let free = project.wires()[1].id();

    // Around the first resistor: its whole body and pins lie inside; the joining wire leaves.
    let around = query(&mut s, json!({"sheet":root,"bounds":bounds(p(-8, -4), p(8, 4))})).unwrap();
    assert_eq!(ids(&around, "symbol"), BTreeSet::from([first.clone()]));
    let symbol = objects(&around).iter().find(|o| o["kind"] == "symbol").unwrap();
    assert_eq!(symbol["relation"], "inside");
    assert_eq!(symbol["record"]["kind"], "resistor", "the record keeps its own kind, the definition");
    assert_eq!(ids(&around, "wire"), BTreeSet::from([joining.clone()]));
    assert_eq!(objects(&around).iter().find(|o| o["kind"] == "wire").unwrap()["relation"], "crossing");
    assert_eq!(around["sheet"]["total"], json!(objects(&around).len()));

    // A point on the second resistor's pin end: edges are included.
    let pin = query(&mut s, json!({"sheet":root,"bounds":bounds(p(16, 0), p(16, 0))})).unwrap();
    assert_eq!(ids(&pin, "symbol"), BTreeSet::from([second]));
    assert_eq!(ids(&pin, "wire"), BTreeSet::from([joining]));

    // The L-shaped wire's box holds (2, 18), but its path does not pass there.
    let corner = query(&mut s, json!({"sheet":root,"bounds":bounds(p(1, 17), p(3, 19)),"kinds":["wires"]})).unwrap();
    assert!(ids(&corner, "wire").is_empty(), "{corner}");
    let leg = query(&mut s, json!({"sheet":root,"bounds":bounds(p(9, 14), p(11, 16)),"kinds":["wires"]})).unwrap();
    assert_eq!(ids(&leg, "wire"), BTreeSet::from([free]));

    // Bus and its entry: the bus crosses, the entry's anchor lies inside.
    let bus = query(&mut s, json!({"sheet":root,"bounds":bounds(p(2, -21), p(6, -19)),"kinds":["buses","bus_entries"]})).unwrap();
    let kinds: Vec<_> = objects(&bus).iter().map(|o| (o["kind"].as_str().unwrap(), o["relation"].as_str().unwrap())).collect();
    assert_eq!(kinds, [("bus", "crossing"), ("bus_entry", "inside")]);
    assert_eq!(bus["sheet"]["kinds"], json!(["buses", "bus_entries"]));
    assert_eq!(bus["sheet"]["returned_by_kind"], json!({"bus":1,"bus_entry":1}));

    // Point items: label, text and the sheet symbol's corner.
    let label = query(&mut s, json!({"sheet":root,"bounds":bounds(p(30, 30), p(30, 30))})).unwrap();
    assert_eq!(objects(&label).iter().map(|o| o["kind"].clone()).collect::<Vec<_>>(), [json!("net_label")]);
    let text = query(&mut s, json!({"sheet":root,"bounds":bounds(p(-20, -20), p(-20, -20))})).unwrap();
    assert_eq!(objects(&text).iter().map(|o| o["kind"].clone()).collect::<Vec<_>>(), [json!("text")]);
    let block = query(&mut s, json!({"sheet":root,"bounds":bounds(p(40, 0), p(40, 0)),"kinds":["sheet_symbols"]})).unwrap();
    assert_eq!(objects(&block).len(), 1);

    // A rectangle is met by its outline, not by the empty area inside it.
    let drawing = query(&mut s, json!({"sheet":root,"bounds":bounds(p(-41, -36), p(-39, -34)),"kinds":["graphics"]})).unwrap();
    assert_eq!(
        objects(&drawing).iter().map(|o| (o["kind"].clone(), o["relation"].clone())).collect::<Vec<_>>(),
        [(json!("graphic"), json!("crossing"))]
    );
    let hollow = query(&mut s, json!({"sheet":root,"bounds":bounds(p(-36, -36), p(-34, -34))})).unwrap();
    assert!(objects(&hollow).is_empty(), "{hollow}");

    // Without bounds: every item of the requested kinds, without a relation, in kind order.
    let whole = query(&mut s, json!({"sheet":root,"kinds":["texts","symbols"]})).unwrap();
    let kinds: Vec<_> = objects(&whole).iter().map(|o| o["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["symbol", "symbol", "text"], "kind order follows KINDS, not the request");
    assert!(objects(&whole).iter().all(|o| o.get("relation").is_none()));
    assert_eq!(whole["sheet"]["bounds"], Value::Null);
    assert_eq!(whole["sheet"]["kinds"], json!(["symbols", "texts"]));

    // The child sheet: its hierarchical label.
    let child = sheet_ids(&s)[1];
    let labels = query(&mut s, json!({"sheet":child})).unwrap();
    assert_eq!(objects(&labels).iter().map(|o| o["kind"].clone()).collect::<Vec<_>>(), [json!("hierarchical_label")]);
    assert_eq!(labels["sheet"]["name"], "Child");
    assert_eq!(labels["sheet"]["id"], json!(child));
}

#[test]
fn pages_partition_the_result_and_refuse_a_stale_continuation() {
    let mut s = fixture();
    let root = sheet_ids(&s)[0];
    let one = query(&mut s, json!({"sheet":root,"limit":1000})).unwrap();
    assert_eq!(one["sheet"]["next"], Value::Null);
    let (paged, pages) = all_pages(&mut s, json!({"sheet":root,"limit":2}));
    assert_eq!(&paged, objects(&one), "pages of one revision partition the single-page result");
    assert_eq!(pages, objects(&one).len().div_ceil(2));
    let keys: BTreeSet<_> = paged.iter().map(|o| format!("{}:{}", o["kind"], o["record"]["id"])).collect();
    assert_eq!(keys.len(), paged.len(), "no record repeats");

    let first = query(&mut s, json!({"sheet":root,"limit":2})).unwrap();
    assert_eq!(first["sheet"]["returned"], 2);
    let next = first["sheet"]["next"].clone();
    assert_eq!(next["offset"], 2);
    let unanchored = query(&mut s, json!({"sheet":root,"limit":2,"offset":2}));
    assert!(matches!(unanchored, Err(CommandError::InvalidParams(_))), "{unanchored:?}");
    apply(&mut s, sheet_text::ADD, json!({"sheet":root,"text":"Later","x_nm":-30 * G,"y_nm":-30 * G}));
    let stale = query(&mut s, json!({"sheet":root,"limit":2,"offset":next["offset"],"expected_revision":next["expected_revision"]}));
    assert!(matches!(stale, Err(CommandError::StaleRevision { current }) if current == s.revision()), "{stale:?}");
    let revision = s.revision();
    let past = query(&mut s, json!({"sheet":root,"offset":10_000,"expected_revision":revision})).unwrap();
    assert_eq!((past["sheet"]["returned"].clone(), past["sheet"]["next"].clone()), (json!(0), Value::Null));
}

#[test]
fn dense_sheet_stays_within_the_byte_budget() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Dense"})).unwrap();
    // 20 free wires of 64 bends each: about 4 KB per record, beyond one default page.
    for row in 0..20 {
        zigzag(&mut s, None, 10 * row);
    }
    for (max_bytes, budget) in [(None, 32_000usize), (Some(16_000usize), 16_000)] {
        let mut params = json!({"kinds":["wires"]});
        if let Some(max) = max_bytes {
            params["max_bytes"] = json!(max);
        }
        let (records, pages) = all_pages(&mut s, params.clone());
        assert_eq!(records.len(), 20);
        assert!(pages > 1, "the budget splits the sheet");
        let mut page_params = params;
        loop {
            let page = query(&mut s, page_params.clone()).unwrap();
            let bytes = page["sheet"]["bytes"].as_u64().unwrap() as usize;
            let counted: usize = objects(&page).iter().map(|o| serde_json::to_vec(o).unwrap().len() + 1).sum();
            assert_eq!(bytes, counted);
            assert!(bytes <= budget || objects(&page).len() == 1, "{bytes} > {budget}");
            assert!(serde_json::to_vec(&page).unwrap().len() < budget + 2_000, "the envelope stays small");
            let Some(next) = page["sheet"]["next"].as_object() else { break };
            page_params["offset"] = next["offset"].clone();
            page_params["expected_revision"] = next["expected_revision"].clone();
        }
    }
    // A budget smaller than one record still returns that record.
    let tiny = query(&mut s, json!({"kinds":["wires"],"max_bytes":16_000,"limit":1})).unwrap();
    assert_eq!(tiny["sheet"]["returned"], 1);
}

#[test]
fn refuses_unknown_sheet_invalid_bounds_and_kind() {
    let mut s = fixture();
    let root = sheet_ids(&s)[0];
    let unknown = query(&mut s, json!({"sheet":Uuid::from_u128(7)}));
    assert!(matches!(unknown, Err(CommandError::NotFound(_))), "{unknown:?}");
    let inverted = query(&mut s, json!({"sheet":root,"bounds":bounds(p(10, 0), p(0, 10))}));
    assert!(matches!(inverted, Err(CommandError::InvalidParams(_))), "{inverted:?}");
    let missing = query(&mut s, json!({"sheet":root,"bounds":{"min":p(0, 0)}}));
    assert!(matches!(missing, Err(CommandError::InvalidParams(_))), "{missing:?}");
    for kinds in [json!(["pads"]), json!([]), json!(["symbols", "symbols"])] {
        let refused = query(&mut s, json!({"sheet":root,"kinds":kinds}));
        assert!(matches!(refused, Err(CommandError::InvalidParams(_))), "{kinds}: {refused:?}");
    }
    for (name, value) in [("limit", 0), ("limit", 1001), ("max_bytes", 15_999)] {
        let mut params = json!({"sheet":root});
        params[name] = json!(value);
        let refused = query(&mut s, params);
        assert!(matches!(refused, Err(CommandError::InvalidParams(_))), "{name}={value}: {refused:?}");
    }
}

#[test]
fn omitted_sheet_requires_a_single_sheet_project() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"One sheet"})).unwrap();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let only = query(&mut s, json!({})).unwrap();
    assert_eq!(only["sheet"]["id"], json!(sheet_ids(&s)[0]));
    assert_eq!(only["sheet"]["returned_by_kind"], json!({"symbol":1}));
    apply(&mut s, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let omitted = query(&mut s, json!({}));
    assert!(matches!(omitted, Err(CommandError::InvalidParams(_))), "{omitted:?}");
    let second = sheet_ids(&s)[1];
    assert_eq!(query(&mut s, json!({"sheet":second})).unwrap()["sheet"]["total"], 0);
}

#[test]
fn inspection_is_read_only() {
    let mut s = fixture();
    let root = sheet_ids(&s)[0];
    s.execute("edit.undo", &Value::Null).unwrap();
    let (revision, undo, redo) = (s.revision(), s.undo.len(), s.redo.len());
    let snapshot = s.snapshot().unwrap();
    let reply = query(&mut s, json!({"sheet":root,"bounds":bounds(p(-100, -100), p(100, 100))})).unwrap();
    assert_eq!(reply["revision"], revision);
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo, redo));
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()), "the snapshot is not replaced");
    assert!(crate::is_read_command(INSPECT_SHEET));

    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(snapshot);
    let read = query(&mut reader, json!({"sheet":root})).unwrap();
    assert_eq!(read["sheet"]["objects"], query(&mut s, json!({"sheet":root})).unwrap()["sheet"]["objects"]);
}

/// Every page record is its sheet's `inspect_project` record with `kind` (and `relation`)
/// added, and the pages of each sheet list every record of every kind once, in stored order.
#[test]
fn records_equal_the_full_inspection_records() {
    let mut s = fixture();
    let inspection = s.inspect();
    for (index, sheet) in sheet_ids(&s).into_iter().enumerate() {
        let (records, _) = all_pages(&mut s, json!({"sheet":sheet,"limit":3}));
        let full = &inspection["project"]["sheets"][index]["schematic"];
        let mut expected = 0;
        for (kind, record_kind) in KINDS.iter().zip(RECORD_KINDS) {
            let listed: Vec<_> = records
                .iter()
                .filter(|o| o["kind"] == record_kind)
                .map(|o| {
                    assert_eq!(o.as_object().unwrap().len(), 2, "only kind and record without bounds: {o}");
                    o["record"].clone()
                })
                .collect();
            assert_eq!(&json!(listed), &full[*kind], "sheet {index} {kind}");
            expected += listed.len();
        }
        assert_eq!(records.len(), expected, "no record of another kind");
    }
    // With bounds, the records are the same once `relation` is removed.
    let root = sheet_ids(&s)[0];
    let (bounded, _) = all_pages(&mut s, json!({"sheet":root,"bounds":bounds(p(-100, -100), p(100, 100)),"limit":3}));
    let (whole, _) = all_pages(&mut s, json!({"sheet":root,"limit":3}));
    let stripped: Vec<_> = bounded
        .into_iter()
        .map(|mut o| {
            assert_eq!(o["relation"], "inside");
            o.as_object_mut().unwrap().remove("relation");
            o
        })
        .collect();
    assert_eq!(stripped, whole);
}

/// For #579: bytes of one default page against the full project inspection, on the
/// multi-sheet fixture with a dense root sheet. The printed numbers are one sample.
#[test]
fn measure_sheet_page_against_full_inspection() {
    let mut s = fixture();
    let root = sheet_ids(&s)[0];
    for row in 0..20 {
        zigzag(&mut s, Some(root), 50 + 10 * row);
    }
    let full = serde_json::to_vec(&s.inspect()).unwrap().len();
    let page = query(&mut s, json!({"sheet":root})).unwrap();
    let page_bytes = serde_json::to_vec(&page).unwrap().len();
    let corner = query(&mut s, json!({"sheet":root,"bounds":bounds(p(-10, -10), p(10, 10))})).unwrap();
    let corner_bytes = serde_json::to_vec(&corner).unwrap().len();
    let (_, pages) = all_pages(&mut s, json!({"sheet":root}));
    eprintln!(
        "sheets={} full_inspection_bytes={full} sheet_total={} default_page_bytes={page_bytes} default_pages={pages} bounded_total={} bounded_page_bytes={corner_bytes}",
        sheet_ids(&s).len(),
        page["sheet"]["total"],
        corner["sheet"]["total"],
    );
    assert!(page_bytes < 50_000 && page_bytes * 2 < full, "a page is a fraction of the project: {page_bytes} of {full}");
}
