//! BOM-only parts attached to components: mechanical/auxiliary items such as screws and standoffs
//! listed in the live BOM and BOM exports with their quantities, removed with their parent
//! component, never in the netlist/board/placement, and persisted under `pcbcraft-project/88`.
use super::fields::{fixture, run};
use crate::{
    APPLY_UPDATE, CHECK_BOM, COMPARE_BOM, CREATE_VARIANT, CommandError, DELETE_SYMBOL, EXPORT_ASSEMBLY, EXPORT_BOM, PLACE_SYMBOL, PREVIEW_UPDATE,
    SET_SYMBOL_FIELDS, SET_VARIANT_POPULATION, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
    },
    persistence::{
        BOM_PARTS_PROJECT_FORMAT, CURRENT_PROJECT_FORMAT, Documents, ENTRY_POINT, PAGE_REFERENCE_PROJECT_FORMAT, decode_documents, encode_documents,
    },
};
use serde_json::{Value, json};

fn m3_screw(quantity: u32) -> Value {
    json!({
        "value": "M3 screw",
        "quantity": quantity,
        "manufacturer": "McMaster-Carr",
        "mpn": "91292A113",
        "description": "M3x8 socket head screw",
        "fields": {"Cost": "$0.05"}
    })
}

fn m3_standoff(quantity: u32) -> Value {
    json!({
        "value": "M3 standoff",
        "quantity": quantity,
        "manufacturer": "Keystone",
        "mpn": "24438",
        "description": "M3x10 hex standoff",
        "fields": {"Cost": "$0.25"}
    })
}

fn components(s: &Session) -> Vec<String> {
    s.inspect()["project"]["components"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect()
}

fn listed(s: &mut Session, component: &str) -> Value {
    let rows = s.execute("part.inspect_fields", &json!({})).unwrap()["components"].clone();
    rows.as_array().unwrap().iter().find(|row| row["component"] == component).unwrap()["bom_parts"].clone()
}

fn entry(docs: &Documents) -> Value {
    serde_json::from_slice(&docs[ENTRY_POINT]).unwrap()
}

fn refused(docs: &Documents, change: impl FnOnce(&mut Value), reason: &str) {
    let mut value = entry(docs);
    change(&mut value);
    let mut altered = docs.clone();
    altered.insert(ENTRY_POINT.into(), serde_json::to_vec_pretty(&value).unwrap());
    let error = decode_documents(&altered).unwrap_err();
    assert!(error.contains(reason), "expected {reason:?}, got {error:?}");
}

fn apply(s: &mut Session, id: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(id, &params).unwrap();
}

/// A fresh two-component project with no pre-existing extra symbols or metadata.
fn two_parts() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"TwoParts"})).unwrap();
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":20_000_000,"y_nm":0}));
    s
}

/// Acceptance test from #1272: 4 M3 screws attached to J1 give one row of quantity 4 in per-part
/// and grouped BOM views and exports, never enter the schematic netlist, board, placement file or
/// ERC, disappear when J1 is deleted, and come back on Undo.
#[test]
fn four_m3_screws_on_j1_give_one_row_of_quantity_four_and_disappear_when_j1_is_deleted() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Hardware","create_board":true})).unwrap();
    apply(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().symbols()[0].id();
    let j1 = components(&s)[0].clone();
    run(&mut s, json!([{"component":j1,"reference":"J1","value":"Conn_01x04"}]), false).unwrap();
    let resistor = basic_components("resistor-0402").unwrap();
    apply(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"component":j1,"library":resistor.library,"definition":resistor.id,"definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let preview = s.execute(PREVIEW_UPDATE, &json!({"expected_revision":s.revision()})).unwrap()["board_update_preview"].clone();
    apply(&mut s, APPLY_UPDATE, json!({"plan_token":preview["plan_token"]}));
    apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":j1,"x_nm":0,"y_nm":0}));

    let netlist_before = s.execute("project.export_netlist", &json!({})).unwrap();
    let board_netlist_before = s.execute("pcb.export_netlist", &json!({})).unwrap();
    let erc_before = serde_json::to_value(crate::erc::run(s.project().unwrap(), 0)).unwrap();

    // Attach 4 M3 screws to J1 via part.set_fields.
    let attached = run(&mut s, json!([{"component":j1,"bom_parts":[m3_screw(4)]}]), false).unwrap();
    assert_eq!(attached["changes"].as_array().unwrap().len(), 1);
    assert_eq!(attached["changes"][0]["field"], "bom_parts");
    assert_eq!(listed(&mut s, &j1), json!([m3_screw(4)]));
    assert_eq!(s.inspect()["project"]["components"][0]["bom_parts"], json!([m3_screw(4)]));

    // Per-part and grouped BOM views both show J1 (qty 1) and ONE row for M3 screw (qty 4).
    for grouped in [false, true] {
        let view = s.bom_view(&json!({"grouped":grouped})).unwrap();
        assert_eq!(view.rows.len(), 2, "grouped={grouped}: {:?}", view.rows);
        let bom_only_col = view.columns.iter().position(|c| c == "BOM Only (attachment)").unwrap();
        let qty_col = view.columns.len() - 1;
        let screw_rows: Vec<_> = view.rows.iter().filter(|r| r[1] == "M3 screw").collect();
        assert_eq!(screw_rows.len(), 1, "4 M3 screws on J1 must produce one row");
        assert_eq!(screw_rows[0][0], "J1");
        assert_eq!(screw_rows[0][2], "", "BOM-only part has no footprint");
        assert_eq!(screw_rows[0][3], "McMaster-Carr");
        assert_eq!(screw_rows[0][4], "91292A113");
        assert_eq!(screw_rows[0][bom_only_col], "Yes");
        assert_eq!(screw_rows[0][qty_col], "4");
        assert_eq!(view.categories.len(), 1);
        assert_eq!(view.categories[0].category, "J");
        assert_eq!(view.categories[0].row_count, 2);
        assert_eq!(view.categories[0].quantity, 5);
        assert_eq!(view.totals.row_count, 2);
        assert_eq!(view.totals.quantity, 5);
        assert_eq!(view.totals.fields["Cost"].value, "$0.20");
        assert_eq!(view.totals.fields["Cost"].counted, 1);

        // Export CSV agrees with BOM view at the same revision.
        let csv = s.execute(EXPORT_BOM, &json!({"format":"csv","grouped":grouped})).unwrap();
        let text = csv["file"]["contents"].as_str().unwrap();
        assert!(text.contains("J1,M3 screw,,McMaster-Carr,91292A113,Yes,,M3x8 socket head screw,$0.05,"), "{text}");
        assert!(text.ends_with(",4\r\n"), "{text}");
    }

    // NEVER in the schematic netlist, board netlist, placement file, or board sync diff.
    let netlist_after = s.execute("project.export_netlist", &json!({})).unwrap();
    assert_eq!(netlist_after["netlist"], netlist_before["netlist"]);
    let export = s.project().unwrap().netlist().unwrap();
    assert_eq!(export.netlist.components.len(), 1);
    assert_eq!(export.netlist.components[0].reference, "J1");
    let board_netlist_after = s.execute("pcb.export_netlist", &json!({})).unwrap();
    assert_eq!(board_netlist_after["netlist"], board_netlist_before["netlist"]);
    let erc_after = serde_json::to_value(crate::erc::run(s.project().unwrap(), 0)).unwrap();
    assert_eq!(erc_after, erc_before);

    // Assembly export succeeds without Update PCB: BOM files include the 4 screws, Placement file NEVER does.
    let assembly = s.execute(EXPORT_ASSEMBLY, &json!({})).unwrap();
    let files = assembly["assembly"]["files"].as_array().unwrap();
    let bom_csv = files.iter().find(|f| f["name"].as_str().unwrap().ends_with("-BOM.csv")).unwrap()["contents"].as_str().unwrap();
    let grouped_csv = files.iter().find(|f| f["name"].as_str().unwrap().ends_with("-BOM_Grouped.csv")).unwrap()["contents"].as_str().unwrap();
    let placement_csv = files.iter().find(|f| f["name"].as_str().unwrap().ends_with("-Placement.csv")).unwrap()["contents"].as_str().unwrap();
    assert!(bom_csv.contains("M3 screw") && bom_csv.contains(",4\r\n"));
    assert!(grouped_csv.contains("M3 screw") && grouped_csv.contains(",4\r\n"));
    assert!(!placement_csv.contains("M3 screw"), "BOM-only part leaked into placement file: {placement_csv}");
    assert_eq!(placement_csv.lines().count(), 2, "only header + J1 in placement: {placement_csv}");

    // Delete J1: its 4 M3 screws disappear from both per-part and grouped BOM views and exports.
    apply(&mut s, DELETE_SYMBOL, json!({"symbol":symbol}));
    for grouped in [false, true] {
        let view = s.bom_view(&json!({"grouped":grouped})).unwrap();
        assert!(view.rows.is_empty(), "deleting J1 must remove attached BOM-only parts: {:?}", view.rows);
        assert_eq!(view.totals.quantity, 0);
        let csv = s.execute(EXPORT_BOM, &json!({"format":"csv","grouped":grouped})).unwrap();
        assert!(!csv["file"]["contents"].as_str().unwrap().contains("M3 screw"));
    }

    // Undo restores J1 and its 4 M3 screws.
    s.apply("edit.undo", &Value::Null).unwrap();
    let restored = s.bom_view(&json!({"grouped":true})).unwrap();
    assert_eq!(restored.rows.len(), 2);
    assert_eq!(restored.totals.quantity, 5);
    assert_eq!(listed(&mut s, &j1), json!([m3_screw(4)]));
}

/// Identical BOM-only parts across multiple components aggregate their quantities in grouped BOM
/// and compute identical numeric Cost totals in per-part and grouped views.
#[test]
fn grouped_bom_aggregates_identical_bom_only_parts_across_components() {
    let mut s = two_parts();
    let ids = components(&s);
    run(
        &mut s,
        json!([
            {"component":ids[0],"reference":"J1","value":"Conn_4P","bom_parts":[m3_screw(4),m3_standoff(2)]},
            {"component":ids[1],"reference":"J2","value":"Conn_4P","bom_parts":[m3_screw(2),m3_standoff(2)]}
        ]),
        false,
    )
    .unwrap();

    let per_part = s.bom_view(&json!({"grouped":false})).unwrap();
    let grouped = s.bom_view(&json!({"grouped":true})).unwrap();
    // 2 connectors + 4 per-part BOM-only rows = 6 rows; total qty = 2 + 4 + 2 + 2 + 2 = 12.
    assert_eq!(per_part.rows.len(), 6);
    assert_eq!(per_part.totals.quantity, 12);
    // Grouped: 1 connector row (qty 2), 1 M3 screw row (J1,J2 qty 6), 1 M3 standoff row (J1,J2 qty 4).
    assert_eq!(grouped.rows.len(), 3);
    assert_eq!(grouped.totals.quantity, 12);
    let screw = grouped.rows.iter().find(|r| r[1] == "M3 screw").unwrap();
    assert_eq!(screw[0], "J1,J2");
    assert_eq!(screw.last().unwrap(), "6");
    let standoff = grouped.rows.iter().find(|r| r[1] == "M3 standoff").unwrap();
    assert_eq!(standoff[0], "J1,J2");
    assert_eq!(standoff.last().unwrap(), "4");
    // 6 * $0.05 ($0.30) + 4 * $0.25 ($1.00) = $1.30 in both layouts.
    assert_eq!(per_part.totals.fields["Cost"].value, "$1.30");
    assert_eq!(grouped.totals.fields["Cost"].value, "$1.30");
}

/// DNP and assembly variants apply to attached BOM-only parts, while a mounting hole marked
/// `exclude_from_bom` still emits its attached screws without listing the hole itself.
#[test]
fn variants_dnp_and_exclude_from_bom_behave_consistently_with_bom_parts() {
    let mut s = two_parts();
    let ids = components(&s);
    let sym0 = s.project().unwrap().symbols()[0].id();
    run(
        &mut s,
        json!([
            {"component":ids[0],"reference":"H1","value":"MountingHole","bom_parts":[m3_screw(1)]},
            {"component":ids[1],"reference":"J1","value":"Conn_4P","bom_parts":[m3_screw(4)]}
        ]),
        false,
    )
    .unwrap();
    // Exclude H1 itself from BOM: H1 is omitted, but its 1 attached M3 screw still appears.
    apply(
        &mut s,
        SET_SYMBOL_FIELDS,
        json!({
            "symbol": sym0,
            "metadata": {
                "fields": {},
                "attributes": {
                    "do_not_populate": false,
                    "exclude_from_bom": true,
                    "exclude_from_board": false,
                    "exclude_from_simulation": false,
                    "exclude_from_position_files": false
                }
            }
        }),
    );
    let base_grouped = s.bom_view(&json!({"grouped":true})).unwrap();
    assert!(base_grouped.rows.iter().all(|r| r[1] != "MountingHole"));
    let screw = base_grouped.rows.iter().find(|r| r[1] == "M3 screw").unwrap();
    assert_eq!(screw[0], "H1,J1");
    assert_eq!(screw.last().unwrap(), "5");

    // Mark J1 not fitted in a Lite variant: J1 and its 4 screws become DNP in per-part and leave grouped.
    let variant = "00000000-0000-0000-0000-000000000079";
    apply(&mut s, CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":variant,"population":{ids[1].as_str():false}}));

    let lite_per_part = s.bom_view(&json!({"grouped":false,"variant":variant})).unwrap();
    let dnp_col = lite_per_part.columns.iter().position(|c| c == "DNP").unwrap();
    let j1_screw = lite_per_part.rows.iter().find(|r| r[0] == "J1" && r[1] == "M3 screw").unwrap();
    assert_eq!(j1_screw[dnp_col], "DNP");
    assert_eq!(lite_per_part.totals.fields["Cost"].value, "$0.05", "DNP J1 screws excluded from Cost total");

    let lite_grouped = s.bom_view(&json!({"grouped":true,"variant":variant})).unwrap();
    assert_eq!(lite_grouped.rows.len(), 1);
    assert_eq!(lite_grouped.rows[0][0], "H1");
    assert_eq!(lite_grouped.rows[0][1], "M3 screw");
    assert_eq!(lite_grouped.rows[0].last().unwrap(), "1");
    assert_eq!(lite_grouped.totals.fields["Cost"].value, "$0.05");
}

/// An `exclude_from_board` owner stays out of the BOM itself, while its attached BOM-only parts
/// appear in the per-part BOM, grouped BOM and CSV export and follow the owner's fitted state.
#[test]
fn exclude_from_board_owner_keeps_attached_bom_parts_in_bom() {
    let mut s = two_parts();
    let ids = components(&s);
    let sym0 = s.project().unwrap().symbols()[0].id();
    run(
        &mut s,
        json!([
            {"component":ids[0],"reference":"J1","value":"PanelConn","bom_parts":[m3_screw(4)]},
            {"component":ids[1],"reference":"R1","value":"10k"}
        ]),
        false,
    )
    .unwrap();
    apply(
        &mut s,
        SET_SYMBOL_FIELDS,
        json!({
            "symbol": sym0,
            "metadata": {
                "fields": {},
                "attributes": {
                    "do_not_populate": false,
                    "exclude_from_bom": false,
                    "exclude_from_board": true,
                    "exclude_from_simulation": false,
                    "exclude_from_position_files": false
                }
            }
        }),
    );

    let per_part = s.bom_view(&json!({"grouped":false})).unwrap();
    assert!(per_part.rows.iter().all(|r| r[1] != "PanelConn"));
    assert_eq!(per_part.rows.len(), 2);
    let screw = per_part.rows.iter().find(|r| r[1] == "M3 screw").unwrap();
    assert_eq!(screw[0], "J1");
    assert_eq!(screw.last().unwrap(), "4");
    assert_eq!(per_part.totals.fields["Cost"].value, "$0.20");

    let grouped = s.bom_view(&json!({"grouped":true})).unwrap();
    assert_eq!(grouped.rows.len(), 2);
    let grouped_screw = grouped.rows.iter().find(|r| r[1] == "M3 screw").unwrap();
    assert_eq!(grouped_screw[0], "J1");
    assert_eq!(grouped_screw.last().unwrap(), "4");

    let csv = s.export_bom(&json!({"format":"csv","grouped":false})).unwrap();
    let text = String::from_utf8(csv.bytes).unwrap();
    assert!(!text.contains("PanelConn"), "{text}");
    assert!(text.contains("J1,M3 screw"), "{text}");

    let variant = "00000000-0000-0000-0000-000000000080";
    apply(&mut s, CREATE_VARIANT, json!({"variant":variant,"name":"NoPanel"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":variant,"population":{ids[0].as_str():false}}));

    let lite_per_part = s.bom_view(&json!({"grouped":false,"variant":variant})).unwrap();
    let dnp_col = lite_per_part.columns.iter().position(|c| c == "DNP").unwrap();
    let dnp_screw = lite_per_part.rows.iter().find(|r| r[1] == "M3 screw").unwrap();
    assert_eq!(dnp_screw[dnp_col], "DNP");
    assert!(!lite_per_part.totals.fields.contains_key("Cost"));

    let lite_grouped = s.bom_view(&json!({"grouped":true,"variant":variant})).unwrap();
    assert_eq!(lite_grouped.rows.len(), 1);
    assert_eq!(lite_grouped.rows[0][0], "R1");

    let matrix = s.project().unwrap().variant_matrix();
    let refs: Vec<_> = matrix.rows.iter().map(|(_, cells)| cells[0].as_str()).collect();
    assert_eq!(refs, vec!["J1", "R1"]);
    assert_eq!(matrix.rows[0].1[3], "Not fitted");
}

/// Validation, trimming, dry-run, undo/redo, and persistence under `pcbcraft-project/88` (including
/// format enforcement and coexistence with alternates, page references, and simulation setup).
#[test]
fn bom_parts_validation_and_persistence_format_88() {
    let mut s = fixture();
    let [r1, _] = [components(&s)[0].clone(), components(&s)[1].clone()];
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(entry(&plain)["format"], CURRENT_PROJECT_FORMAT);

    // Dry run previews changes without mutating revision or state.
    let rev = s.revision();
    let preview = run(&mut s, json!([{"component":r1,"bom_parts":[m3_screw(4)]}]), true).unwrap();
    assert_eq!(s.revision(), rev);
    assert_eq!(preview["changes"][0]["field"], "bom_parts");
    assert_eq!(listed(&mut s, &r1), Value::Null);

    // Trimming drops surrounding spaces and blank optional text.
    run(
        &mut s,
        json!([{"component":r1,"bom_parts":[{"value":" M3 screw ","quantity":4,"manufacturer":" ","mpn":" 91292A113 ","fields":{" Cost ":" $0.05 "}}]}]),
        false,
    )
    .unwrap();
    assert_eq!(listed(&mut s, &r1), json!([{"value":"M3 screw","quantity":4,"mpn":"91292A113","fields":{"Cost":"$0.05"}}]));

    // Validation refusals leave state untouched.
    let before = listed(&mut s, &r1);
    let revision = s.revision();
    let duplicate = json!([{"value":"M3 screw","quantity":1},{"value":"M3 screw","quantity":1,"fields":{"Cost":""}}]);
    let too_many: Vec<_> = (0..=crate::part_instances::bom_parts::MAX_BOM_PARTS).map(|i| json!({"value":format!("S{i}"),"quantity":1})).collect();
    for (bad, reason) in [
        (duplicate.clone(), "increase its quantity instead"),
        (json!([{"value":"M3 screw","quantity":0}]), "between 1 and 10000"),
        (json!([{"value":"M3 screw","quantity":10001}]), "between 1 and 10000"),
        (json!([{"value":"   ","quantity":1}]), "value"),
        (json!([{"value":"M3\nscrew","quantity":1}]), "single-line"),
        (json!([{"value":"M3 screw","quantity":2},{"value":"m3 screw","quantity":3}]), "increase its quantity instead"),
        (json!([{"value":"M3 screw","quantity":1,"fields":{"Reference":"X"}}]), "field names"),
        (json!([{"value":"M3 screw","quantity":1,"fields":{"Cost":"1","cost":"2"}}]), "field names"),
        (json!(too_many), "at most 32"),
        (Value::Null, "no null"),
        (json!([{"value":"M3 screw","quantity":1,"extra":1}]), "bom_parts"),
    ] {
        let error = run(&mut s, json!([{"component":r1,"bom_parts":bad}]), false).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(ref msg) if msg.contains(reason)), "expected {reason:?}, got {error:?}");
    }
    assert_eq!(s.revision(), revision);
    assert_eq!(listed(&mut s, &r1), before);

    // Save uses pcbcraft-project/88 and round-trips cleanly.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(entry(&saved)["format"], BOM_PARTS_PROJECT_FORMAT);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(reopened.project().unwrap().components().next().unwrap().bom_parts.len(), 1);

    refused(&saved, |v| v["components"][0]["bom_parts"] = duplicate, "increase its quantity instead");

    // Format boundary refusals.
    for earlier in [1, 76, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87] {
        refused(&saved, |v| v["format"] = json!(format!("pcbcraft-project/{earlier}")), "BOM-only parts require pcbcraft-project/88");
    }
    refused(
        &saved,
        |v| {
            v["components"][0].as_object_mut().unwrap().remove("bom_parts");
        },
        "that format requires them",
    );
    refused(&saved, |v| v["components"][0]["bom_parts"] = json!([]), "BOM-only parts are a nonempty list");
    refused(&saved, |v| v["components"][0]["bom_parts"][0]["quantity"] = json!(0), "between 1 and 10000");
    refused(&saved, |v| v["components"][0]["bom_parts"][0]["value"] = json!(" padded "), "value");
    refused(&saved, |v| v["components"][0]["bom_parts"][0]["unknown"] = json!(1), "unknown field");
    refused(
        &saved,
        |v| {
            v["format"] = json!("pcbcraft-project/89");
            v["components"][0]["bom_parts"][0]["future"] = json!(true);
        },
        "saved by a newer PCBCraft in format pcbcraft-project/89; this version reads formats up to pcbcraft-project/88",
    );

    // Comments and decoupling remain optional and round-trip under the BOM-only header.
    assert!(!crate::persistence::project_owns_comments(&saved[ENTRY_POINT]));
    let mut mixed = saved.clone();
    let mut header = entry(&mixed);
    header["comments"] = json!(true);
    header["decoupling"] = json!({"max_distance_nm":3_000_000});
    mixed.insert(ENTRY_POINT.into(), serde_json::to_vec_pretty(&header).unwrap());
    let mut restored = Session::default();
    restored.open_snapshot(decode_documents(&mixed).unwrap());
    let written = encode_documents(restored.snapshot().unwrap()).unwrap();
    assert!(crate::persistence::project_owns_comments(&written[ENTRY_POINT]));
    assert_eq!(entry(&written)["decoupling"], header["decoupling"]);
    assert_eq!(entry(&written)["format"], BOM_PARTS_PROJECT_FORMAT);
    assert_eq!(entry(&written)["components"], header["components"]);

    // Coexistence with alternates, page references, and simulation setup in format 88.
    let sheet = s.project().unwrap().sheet_target().id();
    s.execute(crate::simulation_setup::SET_SETUP, &json!({"sheet":sheet,"configuration":{"playback_speed":2.0},"expected_revision":s.revision()}))
        .unwrap();
    apply(&mut s, crate::page_references::SET, json!({"show":true,"limit":5}));
    run(&mut s, json!([{"component":r1,"alternates":[{"manufacturer":"Vishay","mpn":"CRCW040210K0FKED"}]}]), false).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(entry(&combined)["format"], BOM_PARTS_PROJECT_FORMAT);
    assert_eq!(entry(&combined)["simulation_setup"], json!(true));
    assert!(crate::persistence::project_owns_simulation_setup(&combined[ENTRY_POINT]));
    let reopened = decode_documents(&combined).unwrap();
    assert!(reopened.page_reference_settings().is_some());
    assert!(!reopened.simulation_setups.is_empty());
    assert_eq!(reopened.components().next().unwrap().alternates.len(), 1);
    assert_eq!(reopened.components().next().unwrap().bom_parts.len(), 1);

    // Clearing bom_parts returns to earlier format (78 while page_references is set).
    run(&mut s, json!([{"component":r1,"bom_parts":[]}]), false).unwrap();
    let cleared = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(entry(&cleared)["format"], PAGE_REFERENCE_PROJECT_FORMAT);
}

#[test]
fn number_conflict_lists_the_owner_of_two_bom_only_lines_once() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Hardware"})).unwrap();
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let ids = components(&s);
    let mut other = m3_screw(1);
    other["value"] = json!("M4 screw");
    run(
        &mut s,
        json!([{
            "component": ids[0],
            "reference": "J1",
            "fields": {"manufacturer_part_number": {"name": "MPN", "value": "CONN-4P"}},
            "bom_parts": [m3_screw(4), other]
        }]),
        false,
    )
    .unwrap();
    let checked = s.execute(CHECK_BOM, &json!({})).unwrap();
    let findings = checked["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0]["rule"], "part_number.conflict");
    assert_eq!(findings[0]["references"], json!(["J1"]));
    assert_eq!(findings[0]["components"], json!([ids[0]]));
}

/// `project.check_bom` checks BOM-only parts for missing MPN and required fields (pointing at the
/// parent component) without flagging package mismatch, and `project.compare_bom` tracks BOM-only
/// additions, removals, quantity changes, field edits and parent renumbering against both builds
/// and saved per-part/grouped CSVs.
#[test]
fn check_bom_and_compare_bom_handle_bom_only_parts_and_quantities() {
    let mut s = two_parts();
    let ids = components(&s);
    run(
        &mut s,
        json!([
            {
                "component": ids[0],
                "reference": "J1",
                "value": "Conn_4P",
                "fields": {"manufacturer_part_number": {"name": "MPN", "value": "CONN-4P"}},
                "bom_parts": [{"value": "M3 screw", "quantity": 4}]
            },
            {
                "component": ids[1],
                "reference": "J2",
                "value": "Conn_4P",
                "fields": {"manufacturer_part_number": {"name": "MPN", "value": "CONN-4P"}},
                "bom_parts": [m3_standoff(2)]
            }
        ]),
        false,
    )
    .unwrap();

    // Check BOM: missing MPN on M3 screw points to J1's component ID; unknown_packages only counts
    // the 2 schematic connectors (NOT the 2 BOM-only rows).
    let checked = s.execute(CHECK_BOM, &json!({})).unwrap();
    let findings = checked["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0]["rule"], "part_number.missing");
    assert_eq!(findings[0]["references"], json!(["J1"]));
    assert_eq!(findings[0]["components"], json!([ids[0]]));
    assert_eq!(checked["unknown"]["package.mismatch"], json!(2));

    // Give J1's M3 screw full metadata, and save both per-part and grouped CSV snapshots.
    run(&mut s, json!([{"component":ids[0],"bom_parts":[m3_screw(4)]}]), false).unwrap();
    assert!(s.execute(CHECK_BOM, &json!({})).unwrap()["findings"].as_array().unwrap().is_empty());

    let per_part_csv = s.execute(EXPORT_BOM, &json!({"format":"csv","grouped":false})).unwrap()["file"]["contents"].as_str().unwrap().to_owned();
    let grouped_csv = s.execute(EXPORT_BOM, &json!({"format":"csv","grouped":true})).unwrap()["file"]["contents"].as_str().unwrap().to_owned();
    assert_eq!(s.execute(COMPARE_BOM, &json!({"before_bom":per_part_csv})).unwrap()["same"], json!(true));
    assert_eq!(s.execute(COMPARE_BOM, &json!({"before_bom":grouped_csv})).unwrap()["same"], json!(true));

    // Increase J1's M3 screws from 4 to 6 -> Quantity change (4 -> 6, diff +2).
    run(&mut s, json!([{"component":ids[0],"bom_parts":[m3_screw(6)]}]), false).unwrap();
    for before in [&per_part_csv, &grouped_csv] {
        let diff = s.execute(COMPARE_BOM, &json!({"before_bom":before})).unwrap();
        assert_eq!(diff["same"], json!(false));
        assert_eq!(diff["counts"]["quantity"], json!(1));
        let change = &diff["changes"][0];
        assert_eq!(change["kind"], "quantity");
        assert_eq!(change["before"], json!({"references":["J1"],"quantity":4}));
        assert_eq!(change["after"], json!({"references":["J1"],"quantity":6}));
    }

    // Renumber J1 -> J9 (restoring qty 4 first) -> Renumbered for both connector and M3 screw!
    run(&mut s, json!([{"component":ids[0],"reference":"J9","bom_parts":[m3_screw(4)]}]), false).unwrap();
    let renumbered = s.execute(COMPARE_BOM, &json!({"before_bom":per_part_csv})).unwrap();
    assert_eq!(renumbered["counts"]["renumbered"], json!(2), "{renumbered:?}");

    // Delete J9 -> Conn_4P drops from qty 2 to qty 1 (J2 remains) and M3 screw is removed (qty 4 -> 0).
    let sym0 = s.project().unwrap().symbols()[0].id();
    apply(&mut s, DELETE_SYMBOL, json!({"symbol":sym0}));
    let removed = s.execute(COMPARE_BOM, &json!({"before_bom":per_part_csv})).unwrap();
    assert_eq!(removed["counts"]["quantity"], json!(1), "{removed:?}");
    assert_eq!(removed["counts"]["removed"], json!(1), "{removed:?}");
    let screw_removed = removed["changes"].as_array().unwrap().iter().find(|c| c["cells"]["Value"] == "M3 screw").unwrap();
    assert_eq!(screw_removed["kind"], "removed");
    assert_eq!(screw_removed["before"], json!({"references":["J1"],"quantity":4}));
    assert_eq!(screw_removed["after"], json!({"references":[],"quantity":0}));
}

/// Adding or removing custom fields must not move saved rows between matching pools.
#[test]
fn saved_bom_only_roles_survive_field_changes() {
    const CUSTOM: &str = "6f9a2a3c-0c6b-4a55-9d2e-2b1d7f0c1a11";
    for grouped in [false, true] {
        let mut s = two_parts();
        let id = &components(&s)[0];
        let export = json!({"format":"csv","grouped":grouped});
        run(&mut s, json!([{"component":id,"reference":"J1","value":"Conn_4P","bom_parts":[m3_screw(4)]}]), false).unwrap();
        let saved = s.execute(EXPORT_BOM, &export).unwrap()["file"]["contents"].as_str().unwrap().to_owned();
        let field = json!({"name":"BOM Only","value":"Yes"});
        run(&mut s, json!([{"component":id,"fields":{CUSTOM:field}}]), false).unwrap();
        for before in [&saved, &saved.replace("BOM Only (attachment)", "BOM Only")] {
            let diff = s.execute(COMPARE_BOM, &json!({"before_bom":before})).unwrap();
            assert_eq!(diff["counts"]["changed"], 1, "{diff}");
            assert_eq!(diff["changes"].as_array().unwrap().len(), 1, "{diff}");
        }
        for name in ["BOM Only (attachment)", "BOM Only (attachment) (custom field)"] {
            run(&mut s, json!([{"component":id,"fields":{CUSTOM:{"name":name,"value":"Stock"}}}]), false).unwrap();
            let saved = s.execute(EXPORT_BOM, &export).unwrap();
            let before = json!({"before_bom":saved["file"]["contents"]});
            assert_eq!(s.execute(COMPARE_BOM, &before).unwrap()["same"], json!(true));
        }
        run(&mut s, json!([{"component":id,"fields":{CUSTOM:field},"bom_parts":[]}]), false).unwrap();
        for name in ["BOM Only", "BOM Only (attachment)", "BOM Only (attachment) (custom field)"] {
            if name != "BOM Only" {
                run(&mut s, json!([{"component":id,"fields":{CUSTOM:{"name":name,"value":"Yes"}}}]), false).unwrap();
            }
            let saved = s.execute(EXPORT_BOM, &export).unwrap();
            let before = json!({"before_bom":saved["file"]["contents"]});
            assert_eq!(s.execute(COMPARE_BOM, &before).unwrap()["same"], json!(true));
            run(&mut s, json!([{"component":id,"fields":{CUSTOM:null}}]), false).unwrap();
            let diff = s.execute(COMPARE_BOM, &before).unwrap();
            assert_eq!(diff["counts"]["changed"], 1, "{diff}");
            assert_eq!(diff["changes"][0]["fields"][0]["column"], name, "{diff}");
        }
    }
}

/// Ordinary projects without hardware or a `BOM Only` custom field omit the marker.
#[test]
fn bom_only_column_is_omitted_without_attachments_or_legacy_header_collision() {
    let s = fixture();
    let view = s.bom_view(&json!({"grouped":false})).unwrap();
    assert!(!view.columns.iter().any(|c| c == "BOM Only (attachment)"), "{:?}", view.columns);
}
