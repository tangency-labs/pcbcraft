use super::super::tests::{LITE, Schematic, schematic};
use super::{COMPARE_BOM, Column, Grid, MAX_TEXT_BYTES, Part, Side, TOO_LARGE, compare, file_contents, guard, read, unguard};
use crate::{
    CommandError, EXPORT_BOM, PLACE_RESISTOR, Session,
    board::assembly::{
        tests::{apply, component_of, metadata, reopen_with_rewritten_references},
        variants::{CREATE_VARIANT, SET_VARIANT_OVERRIDES, SET_VARIANT_POPULATION},
    },
};
use serde_json::{Value, json};

fn changes(s: &mut Session, params: Value) -> Value {
    s.execute(COMPARE_BOM, &params).unwrap()
}

fn saved(s: &mut Session, format: &str, grouped: bool) -> String {
    let file = s.execute(EXPORT_BOM, &json!({"format":format,"grouped":grouped})).unwrap();
    file["file"]["contents"].as_str().unwrap().to_owned()
}

/// The kind, designators before and designators after of every change.
fn brief(reply: &Value) -> Vec<(String, String, String)> {
    let references = |side: &Value| {
        assert_eq!(side["quantity"], side["references"].as_array().unwrap().len());
        side["references"].as_array().unwrap().iter().map(|text| text.as_str().unwrap()).collect::<Vec<_>>().join(",")
    };
    let entry = |change: &Value| (change["kind"].as_str().unwrap().to_owned(), references(&change["before"]), references(&change["after"]));
    reply["changes"].as_array().unwrap().iter().map(entry).collect()
}

fn own(entries: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    entries.iter().map(|(kind, before, after)| ((*kind).into(), (*before).into(), (*after).into())).collect()
}

/// A file's side for a project without custom fields or substituted parts.
fn side_of(grid: Grid) -> Result<Side, String> {
    let contents = file_contents(&grid, &Default::default(), false)?;
    Side::new(grid, contents)
}

/// A legacy attachment and a literal custom header can share the new marker's spelling
/// after normalization. Keep both columns and their matching pools distinct.
#[test]
fn legacy_attachment_beside_custom_attachment_header() {
    for reference in ["Reference", "References"] {
        let old = format!(
            "{reference},Value,Datasheet,Description,BOM Only,BOM Only (attachment),Quantity\nJ1,Connector,,,,Stock,1\nJ1,M3 screw,,,Yes,,4\n"
        );
        let new = format!(
            "{reference},Value,BOM Only (attachment),Datasheet,Description,BOM Only (attachment) (custom field),Quantity\nJ1,Connector,,,,Stock,1\nJ1,M3 screw,Yes,,,,4\n"
        );
        let before = side_of(read(&old).unwrap()).unwrap();
        assert!(!before.parts[0].bom_only);
        assert!(before.parts[1].bom_only);
        assert_eq!(before.parts[1].quantity, 4);
        let after = side_of(read(&new).unwrap()).unwrap();
        assert!(compare(before, after).unwrap().changes.is_empty());

        for name in ["BOM Only (attachment)", "BOM Only (attachment) (custom field)"] {
            let custom = format!("{reference},Value,Datasheet,Description,{name},Quantity\nJ1,Connector,,,Yes,1\n");
            let plain = format!("{reference},Value,Datasheet,Description,Quantity\nJ1,Connector,,,1\n");
            let before = side_of(read(&custom).unwrap()).unwrap();
            assert!(!before.parts[0].bom_only);
            let diff = compare(before, side_of(read(&plain).unwrap()).unwrap()).unwrap();
            let changes = diff.reply().1;
            assert_eq!(changes.as_array().unwrap().len(), 1);
            assert_eq!(changes[0]["kind"], "changed");
            assert_eq!(changes[0]["fields"], json!([{"column":name,"before":"Yes","after":""}]));
        }
    }
}

/// Legacy grouped exports decode individual designators (including escaped single owners)
/// when detecting repeated owners, while unrelated custom `BOM Only = Yes` rows stay ordinary.
#[test]
fn legacy_grouped_overlapping_owners_preserve_attachment_role() {
    let old = "References,Value,Datasheet,Description,BOM Only,Quantity\n\"J1,J2\",Connector,,,,2\nJ1,M3 screw,,,Yes,1\n";
    let new = "References,Value,BOM Only (attachment),Datasheet,Description,Quantity\n\"J1,J2\",Connector,,,,2\nJ1,M3 screw,Yes,,,1\n";
    let before = side_of(read(old).unwrap()).unwrap();
    assert_eq!(before.parts.len(), 3);
    assert!(!before.parts[0].bom_only && !before.parts[1].bom_only);
    assert!(before.parts[2].bom_only && before.parts[2].reference == "J1" && before.parts[2].quantity == 1);
    let after = side_of(read(new).unwrap()).unwrap();
    assert!(compare(before, after).unwrap().changes.is_empty());

    // Reverse overlap (distinct schematic rows, shared attachment row) and escaped comma designator.
    let old_reverse = "References,Value,Datasheet,Description,BOM Only,Quantity\nJ1,Conn A,,,,1\nJ2,Conn B,,,,1\n\"J1,J2\",M3 screw,,,Yes,2\n";
    let new_reverse =
        "References,Value,BOM Only (attachment),Datasheet,Description,Quantity\nJ1,Conn A,,,,1\nJ2,Conn B,,,,1\n\"J1,J2\",M3 screw,Yes,,,2\n";
    assert!(compare(side_of(read(old_reverse).unwrap()).unwrap(), side_of(read(new_reverse).unwrap()).unwrap()).unwrap().changes.is_empty());

    // Unambiguous legacy escaped single-owner rows (quantity exceeds ordinary designator count)
    // still decode as attachments, while explicit `BOM Only (attachment)` handles quantity 1.
    let old_escaped = "References,Value,Datasheet,Description,BOM Only,Quantity\n\"J1,A\",Conn,,,,1\n\"\\J1,A\",M3 screw,,,Yes,4\n";
    let new_escaped = "References,Value,BOM Only (attachment),Datasheet,Description,Quantity\n\"J1,A\",Conn,,,,1\n\"\\J1,A\",M3 screw,Yes,,,4\n";
    let before_escaped = side_of(read(old_escaped).unwrap()).unwrap();
    assert!(!before_escaped.parts[0].bom_only && before_escaped.parts[1].bom_only);
    assert_eq!(before_escaped.parts[1].reference, "J1,A");
    assert_eq!(before_escaped.parts[1].quantity, 4);
    assert!(compare(before_escaped, side_of(read(new_escaped).unwrap()).unwrap()).unwrap().changes.is_empty());

    // A grouped escaped single owner with multiple commas can also have quantity > 1 below the
    // ordinary comma-split token count (e.g. 2 screws on `J1,A,B`, which splits into 3 tokens).
    let old_escaped_below = "References,Value,Datasheet,Description,BOM Only,Quantity\n\"J1,A,B\",Conn,,,,1\n\"\\J1,A,B\",Screw,,,Yes,2\n";
    let new_escaped_below =
        "References,Value,BOM Only (attachment),Datasheet,Description,Quantity\n\"J1,A,B\",Conn,,,,1\n\"\\J1,A,B\",Screw,Yes,,,2\n";
    let before_escaped_below = side_of(read(old_escaped_below).unwrap()).unwrap();
    assert_eq!(before_escaped_below.parts.len(), 2);
    assert!(!before_escaped_below.parts[0].bom_only && before_escaped_below.parts[1].bom_only);
    assert_eq!(before_escaped_below.parts[1].reference, "J1,A,B");
    assert_eq!(before_escaped_below.parts[1].quantity, 2);
    assert!(compare(before_escaped_below, side_of(read(new_escaped_below).unwrap()).unwrap()).unwrap().changes.is_empty());

    let explicit_escaped_one =
        "References,Value,BOM Only (attachment),Datasheet,Description,Quantity\n\"J1,A\",Conn,,,,1\n\"\\J1,A\",M3 screw,Yes,,,1\n";
    let explicit_side = side_of(read(explicit_escaped_one).unwrap()).unwrap();
    assert!(!explicit_side.parts[0].bom_only && explicit_side.parts[1].bom_only);
    assert_eq!(explicit_side.parts[1].reference, "J1,A");
    assert_eq!(explicit_side.parts[1].quantity, 1);

    let old_backslash = "References,Value,Datasheet,Description,BOM Only,Quantity\n\\J1,Conn,,,,1\n\\\\J1,M3 screw,,,Yes,2\n";
    let new_backslash = "References,Value,BOM Only (attachment),Datasheet,Description,Quantity\n\\J1,Conn,,,,1\n\\\\J1,M3 screw,Yes,,,2\n";
    let before_backslash = side_of(read(old_backslash).unwrap()).unwrap();
    assert!(!before_backslash.parts[0].bom_only && before_backslash.parts[1].bom_only);
    assert_eq!(before_backslash.parts[1].reference, "\\J1");
    assert_eq!(before_backslash.parts[1].quantity, 2);
    assert!(compare(before_backslash, side_of(read(new_backslash).unwrap()).unwrap()).unwrap().changes.is_empty());

    // Unrelated custom `BOM Only = Yes` rows stay ordinary metadata.
    let custom = concat!(
        "References,Value,Datasheet,Description,BOM Only,Quantity\n",
        "\"J1,J2\",Connector,,,,2\n",
        "J3,Bracket,,,Yes,1\n",
        "\"J4,J5\",Washer,,,Yes,2\n",
        "\"J6,A\",Spacer,,,Yes,1\n",
    );
    let plain = concat!(
        "References,Value,Datasheet,Description,Quantity\n",
        "\"J1,J2\",Connector,,,2\n",
        "J3,Bracket,,,1\n",
        "\"J4,J5\",Washer,,,2\n",
        "\"J6,A\",Spacer,,,1\n",
    );
    let before_custom = side_of(read(custom).unwrap()).unwrap();
    assert!(before_custom.parts.iter().all(|part| !part.bom_only));
    let diff = compare(before_custom, side_of(read(plain).unwrap()).unwrap()).unwrap();
    let changes = diff.reply().1;
    let list = changes.as_array().unwrap();
    assert_eq!(list.len(), 3);
    for change in list {
        assert_eq!(change["kind"], "changed");
        assert_eq!(change["fields"], json!([{"column":"BOM Only","before":"Yes","after":""}]));
    }
}

/// A literal reference can look exactly like another component's escaped attachment owner.
#[test]
fn custom_marker_with_literal_comma_and_backslash_references() {
    const CUSTOM: &str = "6f9a2a3c-0c6b-4a55-9d2e-2b1d7f0c1a11";
    for packaged in [true, false] {
        let Schematic { mut s, parts: [r1, r2, r3] } = schematic();
        let target = if packaged { r1 } else { r3 };
        apply(
            &mut s,
            crate::part_instances::SET_FIELDS,
            json!({"edits":[
                {"component":r2,"reference":"J1,A"},
                {"component":target,"reference":"\\J1,A","value":"Bracket","fields":{CUSTOM:{"name":"BOM Only","value":"Yes"}}}
            ]}),
        );
        let export = saved(&mut s, "csv", true);
        assert!(export.contains("BOM Only (attachment),Datasheet"), "{export}");
        assert_eq!(changes(&mut s, json!({"before_bom":export}))["same"], json!(true));
        apply(&mut s, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":target,"fields":{CUSTOM:null}}]}));
        let diff = changes(&mut s, json!({"before_bom":export}));
        assert_eq!(diff["changes"].as_array().unwrap().len(), 1, "{diff}");
        assert_eq!(diff["changes"][0]["before"]["references"], json!(["\\J1,A"]));
        assert_eq!(diff["changes"][0]["fields"], json!([{"column":"BOM Only","before":"Yes","after":""}]));
    }
    for footprint in ["0402", ""] {
        let legacy = format!(
            "References,Value,Footprint,Datasheet,Description,BOM Only,Quantity\n\"J1,A\",Conn,,,,,1\n\"\\J1,A\",Bracket,{footprint},,,Yes,1\n"
        );
        let side = side_of(read(&legacy).unwrap()).unwrap();
        assert!(side.parts.iter().all(|part| !part.bom_only));
        assert_eq!(side.parts[1].reference, "\\J1,A");
        assert!(compare(side, side_of(read(&legacy).unwrap()).unwrap()).unwrap().changes.is_empty());
    }
    let legacy_backslash =
        concat!("References,Value,Footprint,Datasheet,Description,BOM Only,Quantity\n", "\\J1,Conn,,,,,1\n", "\\\\J1,Bracket,,,,Yes,1\n",);
    let backslash_side = side_of(read(legacy_backslash).unwrap()).unwrap();
    assert!(backslash_side.parts.iter().all(|part| !part.bom_only));
    assert_eq!(backslash_side.parts[1].reference, "\\\\J1");
    assert!(compare(backslash_side, side_of(read(legacy_backslash).unwrap()).unwrap()).unwrap().changes.is_empty());

    // An unchanged unpackaged project compared against a legacy plain `BOM Only` CSV with
    // distinct literal references `J1,A` and `\J1,A` reports no changes.
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"LiteralRefs"})).unwrap();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":10_000_000,"y_nm":0}));
    let [c1, c2] = [component_of(&s, &s.project().unwrap().symbols()[0].id()), component_of(&s, &s.project().unwrap().symbols()[1].id())];
    apply(
        &mut s,
        crate::part_instances::SET_FIELDS,
        json!({"edits":[
            {"component":c1,"reference":"J1,A","value":"Conn"},
            {"component":c2,"reference":"\\J1,A","value":"Bracket","fields":{CUSTOM:{"name":"BOM Only","value":"Yes"}}}
        ]}),
    );
    let legacy_unpackaged = concat!(
        "References,Value,Footprint,Manufacturer,MPN,Datasheet,Description,BOM Only,Quantity\n",
        "\"J1,A\",Conn,,,,,,,1\n",
        "\"\\J1,A\",Bracket,,,,,,Yes,1\n",
    );
    assert_eq!(changes(&mut s, json!({"before_bom":legacy_unpackaged}))["same"], json!(true));
}

/// Ordinary grouped custom `BOM Only = Yes` rows whose designators start with a literal
/// backslash (such as `\J1` beside `J1`, or grouped `"\J1,\J2"` with quantity 2) stay in the
/// ordinary matching pool on both unchanged and field-removal comparisons.
#[test]
fn legacy_literal_backslash_custom_rows_stay_ordinary() {
    let side = |text| side_of(read(text).unwrap()).unwrap();
    let lone_backslash = "References,Value,Datasheet,Description,BOM Only,Quantity\nJ1,Conn,,,,1\n\\J1,Bracket,,,Yes,1\n";
    let lone_plain = "References,Value,Datasheet,Description,Quantity\nJ1,Conn,,,1\n\\J1,Bracket,,,1\n";
    let lone_before = side(lone_backslash);
    assert_eq!(lone_before.parts.len(), 2);
    assert!(lone_before.parts.iter().all(|part| !part.bom_only));
    assert_eq!(lone_before.parts[1].reference, "\\J1");
    assert!(compare(lone_before, side(lone_backslash)).unwrap().changes.is_empty());
    let lone_removed = compare(side(lone_backslash), side(lone_plain)).unwrap().reply().1;
    let lone_list = lone_removed.as_array().unwrap();
    assert_eq!(lone_list.len(), 1);
    assert_eq!(lone_list[0]["kind"], "changed");
    assert_eq!(lone_list[0]["before"]["references"], json!(["\\J1"]));
    assert_eq!(lone_list[0]["fields"], json!([{"column":"BOM Only","before":"Yes","after":""}]));

    let grouped_backslash = "References,Value,Datasheet,Description,BOM Only,Quantity\nJ1,Conn,,,,1\n\"\\J1,\\J2\",Bracket,,,Yes,2\n";
    let grouped_plain = "References,Value,Datasheet,Description,Quantity\nJ1,Conn,,,1\n\"\\J1,\\J2\",Bracket,,,2\n";
    let grouped_before = side(grouped_backslash);
    assert_eq!(grouped_before.parts.len(), 3);
    assert!(grouped_before.parts.iter().all(|part| !part.bom_only));
    assert_eq!(grouped_before.parts[1].reference, "\\J1");
    assert_eq!(grouped_before.parts[2].reference, "\\J2");
    assert!(compare(grouped_before, side(grouped_backslash)).unwrap().changes.is_empty());
    let grouped_removed = compare(side(grouped_backslash), side(grouped_plain)).unwrap().reply().1;
    let grouped_list = grouped_removed.as_array().unwrap();
    assert_eq!(grouped_list.len(), 1);
    assert_eq!(grouped_list[0]["kind"], "changed");
    assert_eq!(grouped_list[0]["before"]["references"], json!(["\\J1", "\\J2"]));
    assert_eq!(grouped_list[0]["fields"], json!([{"column":"BOM Only","before":"Yes","after":""}]));

    // End-to-end project exports for both cases stay unchanged before field removal and report
    // only a custom-field change after removing the `BOM Only` custom field.
    const CUSTOM: &str = "6f9a2a3c-0c6b-4a55-9d2e-2b1d7f0c1a11";
    let field = json!({"name":"BOM Only","value":"Yes"});
    let Schematic { mut s, parts: [r1, r2, r3] } = schematic();
    apply(
        &mut s,
        crate::part_instances::SET_FIELDS,
        json!({"edits":[
            {"component":r1,"reference":"\\J1","value":"Bracket","fields":{CUSTOM:field}},
            {"component":r2,"reference":"\\J2","value":"Washer"},
            {"component":r3,"reference":"J1","value":"Conn"}
        ]}),
    );
    let lone_export = saved(&mut s, "csv", true);
    assert_eq!(changes(&mut s, json!({"before_bom":lone_export}))["same"], json!(true));
    apply(&mut s, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":r1,"fields":{CUSTOM:null}}]}));
    let lone_diff = changes(&mut s, json!({"before_bom":lone_export}));
    assert_eq!(lone_diff["counts"]["changed"], json!(1), "{lone_diff}");
    assert_eq!(lone_diff["changes"].as_array().unwrap().len(), 1, "{lone_diff}");
    assert_eq!(lone_diff["changes"][0]["before"]["references"], json!(["\\J1"]));
    assert_eq!(lone_diff["changes"][0]["fields"], json!([{"column":"BOM Only","before":"Yes","after":""}]));

    apply(
        &mut s,
        crate::part_instances::SET_FIELDS,
        json!({"edits":[
            {"component":r1,"value":"Bracket","fields":{CUSTOM:field}},
            {"component":r2,"value":"Bracket","fields":{CUSTOM:field}}
        ]}),
    );
    let grouped_export = saved(&mut s, "csv", true);
    assert!(grouped_export.contains("\"\\J1,\\J2\""), "{grouped_export}");
    assert_eq!(changes(&mut s, json!({"before_bom":grouped_export}))["same"], json!(true));
    apply(
        &mut s,
        crate::part_instances::SET_FIELDS,
        json!({"edits":[{"component":r1,"fields":{CUSTOM:null}},{"component":r2,"fields":{CUSTOM:null}}]}),
    );
    let grouped_diff = changes(&mut s, json!({"before_bom":grouped_export}));
    assert_eq!(grouped_diff["counts"]["changed"], json!(1), "{grouped_diff}");
    assert_eq!(grouped_diff["changes"].as_array().unwrap().len(), 1, "{grouped_diff}");
    assert_eq!(grouped_diff["changes"][0]["before"]["references"], json!(["\\J1", "\\J2"]));
    assert_eq!(grouped_diff["changes"][0]["fields"], json!([{"column":"BOM Only","before":"Yes","after":""}]));
}

/// Two per-part CSV texts compared without a project.
fn texts(before: &str, after: &str) -> Vec<(String, String, String)> {
    let side = |text| side_of(read(text).unwrap()).unwrap();
    brief(&json!({"changes": compare(side(before), side(after)).unwrap().reply().1}))
}

/// A variant with one part left out and one value changed gives exactly those two differences:
/// a smaller quantity and a changed part that names the field. A build compared with itself
/// gives none, and the comparison edits nothing.
#[test]
fn a_variant_differs_from_base_by_its_own_choices() {
    let Schematic { mut s, parts: [_, r2, r3] } = schematic();
    apply(&mut s, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":LITE,"population":{r2: false}}));
    apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{r3: {"value":"5k1"}}}));
    let revision = s.revision();
    let reply = changes(&mut s, json!({"variant":LITE}));
    assert_eq!(brief(&reply), own(&[("quantity", "R1,R2", "R1"), ("changed", "R3", "R3")]));
    assert_eq!(reply["same"], false);
    assert_eq!(reply["counts"], json!({"added":0,"removed":0,"changed":1,"quantity":1,"designators":0,"renumbered":0}));
    assert_eq!(reply["changes"][1]["fields"], json!([{"column":"Value","before":"4k7","after":"5k1"}]));
    assert_eq!(reply["changes"][0]["cells"]["MPN"], "RC0402FR-0710KL");
    assert!(reply.get("file").is_none());

    let back = changes(&mut s, json!({"before_variant":LITE}));
    assert_eq!(brief(&back), own(&[("quantity", "R1", "R1,R2"), ("changed", "R3", "R3")]));
    for params in [json!({}), json!({"variant":LITE,"before_variant":LITE})] {
        let same = changes(&mut s, params);
        assert_eq!((&same["same"], &same["changes"]), (&json!(true), &json!([])));
    }
    assert_eq!(s.revision(), revision);
}

/// Only fitted BOM parts can block a comparison, on either project side. A saved per-part
/// file still identifies a renamed fitted part even when two DNP parts now share a reference.
#[test]
fn comparison_checks_fitted_references_on_each_project_side() {
    let Schematic { mut s, parts: [r1, _, _] } = schematic();
    for index in 0..2 {
        let symbol = s.project().unwrap().symbols()[index].id();
        metadata(&mut s, &symbol, json!({}), &["do_not_populate"]);
    }
    apply(&mut s, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":LITE,"population":{r1:true}}));
    let before = saved(&mut s, "csv", false);
    let mut s = reopen_with_rewritten_references(&s, &[(0, "R5"), (1, "R5"), (2, "R9")]);

    let same = changes(&mut s, json!({"format":"csv"}));
    assert_eq!(same["same"], true);
    assert_eq!(same["changes"], json!([]));
    let csv = same["file"]["contents"].as_str().unwrap();
    assert_eq!(csv.lines().count(), 1);
    assert_eq!(s.export_bom_changes(&json!({"format":"csv"})).unwrap().bytes, csv.as_bytes());
    let renamed = changes(&mut s, json!({"before_bom":before}));
    assert_eq!(brief(&renamed), own(&[("renumbered", "R3", "R9")]));

    // Lite fits just one R5, enough to make its reference ambiguous.
    for mut params in [json!({"before_variant":LITE}), json!({"variant":LITE}), json!({"before_bom":before,"variant":LITE})] {
        params["format"] = json!("csv");
        for error in [s.execute(COMPARE_BOM, &params).unwrap_err(), s.export_bom_changes(&params).unwrap_err()] {
            assert!(matches!(&error, CommandError::Unavailable(message) if message.contains("R5")), "{params}: {error:?}");
        }
    }
}

/// The exported list names the later build and holds one row per difference, with the quantities
/// last; a workbook comes as base64.
#[test]
fn the_changes_export_as_a_file() {
    let Schematic { mut s, parts: [_, r2, r3] } = schematic();
    apply(&mut s, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":LITE,"population":{r2: false}}));
    apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{r3: {"value":"5k1"}}}));
    let file = changes(&mut s, json!({"variant":LITE,"format":"csv"}))["file"].clone();
    assert_eq!((&file["name"], &file["encoding"]), (&json!("Sensor-Lite-BOM_Changes.csv"), &json!("utf-8")));
    let contents = file["contents"].as_str().unwrap();
    let lines: Vec<_> = contents.split_terminator("\r\n").collect();
    assert_eq!(
        lines[0],
        "Change,References before,References after,What changed,Value,Footprint,Manufacturer,MPN,Datasheet,Description,LCSC,Quantity before,Quantity after,Difference"
    );
    assert!(lines[1].starts_with("Quantity changed,\"R1,R2\",R1,Removed R2,10k,") && lines[1].ends_with(",2,1,-1"), "{contents}");
    assert!(lines[2].starts_with("Part changed,R3,R3,Value: 4k7 -> 5k1,5k1,") && lines[2].ends_with(",1,1,0"), "{contents}");
    assert_eq!(lines.len(), 3);
    assert_eq!(changes(&mut s, json!({"variant":LITE,"format":"xlsx"}))["file"]["encoding"], "base64");
}

/// Every text format this project saves compares as the same BOM until the project changes; a
/// part added since then is one added line, or one more of a part already listed.
#[test]
fn a_saved_bom_is_the_earlier_side() {
    let Schematic { mut s, .. } = schematic();
    let files: Vec<_> = [("csv", false), ("csv", true), ("tsv", false), ("tsv", true)].map(|(format, grouped)| saved(&mut s, format, grouped)).into();
    for text in &files {
        assert_eq!(changes(&mut s, json!({"before_bom":text}))["same"], true, "{text}");
    }
    for value in ["4k7", "1M"] {
        let x = if value == "1M" { 40_000_000 } else { 30_000_000 };
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        apply(&mut s, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"value":value}));
        assert!(!component_of(&s, &symbol).is_empty());
    }
    for text in &files {
        let reply = changes(&mut s, json!({"before_bom":text}));
        assert_eq!(brief(&reply), own(&[("quantity", "R3", "R3,R4"), ("added", "", "R5")]), "{text}");
    }
}

/// New designators on the same parts are one renumbered row, not parts added and removed, and
/// stay apart from a real change of the same line.
#[test]
fn renumbered_designators_are_told_apart() {
    let head = "Reference,Value,Component ID,Quantity\n";
    let before = format!("{head}R1,10k,component-1,1\nR2,10k,component-2,1\nC1,1u,component-3,1\n");
    let after = format!("{head}R11,10k,component-1,1\nR12,10k,component-2,1\nC1,1u,component-3,1\n");
    assert_eq!(texts(&before, &after), own(&[("renumbered", "R1,R2", "R11,R12")]));
    // Two swapped designators on equal parts changed nothing else.
    let swapped = format!("{head}R2,10k,component-1,1\nR1,10k,component-2,1\nC1,1u,component-3,1\n");
    assert_eq!(texts(&before, &swapped), own(&[("renumbered", "R1,R2", "R1,R2")]));
    let side = |text: &str| side_of(read(text).unwrap()).unwrap();
    let comparison = compare(side(&before), side(&swapped)).unwrap();
    assert_eq!(comparison.reply().1[0]["renamed"], json!([{"before":"R1","after":"R2"},{"before":"R2","after":"R1"}]));
    assert_eq!(comparison.table().1[0][3], "R1 -> R2; R2 -> R1");
    let more = format!("{after}R13,10k,component-4,1\n");
    assert_eq!(texts(&before, &more), own(&[("quantity", "R1,R2", "R11,R12,R13"), ("renumbered", "R1,R2", "R11,R12")]));
    // Copies edited apart gave one ID to a resistor and a capacitor: two separate parts.
    let resistor = format!("{before}R3,1M,component-4,1\n");
    let capacitor = format!("{before}C2,10n,component-4,1\n");
    assert_eq!(texts(&resistor, &capacitor), own(&[("added", "", "C2"), ("removed", "R3", "")]));
}

/// Parts that trade values keep every quantity but change designators; a line whose parts went to
/// two new lines pairs with the one that took most of them.
#[test]
fn moved_parts_pair_with_the_line_most_of_them_joined() {
    let head = "Reference,Value,DNP,Quantity\n";
    let before = format!("{head}R1,10k,,1\nR2,1k,,1\n");
    let after = format!("{head}R1,1k,,1\nR2,10k,,1\n");
    assert_eq!(texts(&before, &after), own(&[("designators", "R2", "R1"), ("designators", "R1", "R2")]));
    let before = format!("{head}R1,10k,,1\nR2,10k,,1\nR3,10k,,1\nR4,5k,DNP,1\n");
    let after = format!("{head}R1,22k,,1\nR2,12k,,1\nR3,12k,,1\nR4,5k,DNP,1\n");
    assert_eq!(texts(&before, &after), own(&[("added", "", "R1"), ("changed", "R1,R2,R3", "R2,R3")]));
}

/// A spreadsheet's byte order mark, semicolons and short rows are read, the quote that guards a
/// formula-like cell is dropped, and a column only one side has counts as blank on the other.
#[test]
fn a_file_saved_again_by_a_spreadsheet_still_reads() {
    let before = "\u{feff}References;Value;MPN;Quantity\r\n\"R1,R2\";'=1+1;\"a\"\"b;c\";2\r\n";
    let after = "Reference,value,MPN,Rating,Quantity\nR1,'=1+1,\"a\"\"b;c\",,1\nR2,'=1+1,\"a\"\"b;c\",1%,1\n";
    let side = |text| side_of(read(text).unwrap()).unwrap();
    let comparison = compare(side(before), side(after)).unwrap();
    assert_eq!(brief(&json!({"changes": comparison.reply().1})), own(&[("quantity", "R1,R2", "R1"), ("added", "", "R2")]));
    assert_eq!(comparison.columns, ["value", "MPN", "Rating"]);
    assert_eq!(comparison.changes[0].cells, ["=1+1", "a\"b;c", ""]);
}

/// A custom field's name may hold many separators of another kind, quoted or not, and every
/// format this project saves is still read.
#[test]
fn separators_in_field_names_do_not_change_the_format() {
    for (header, separator) in
        [("Reference,Value,;;;;;;;;,Quantity", ","), ("Reference\tValue\ta,b,c,d,e\tQuantity", "\t"), ("Reference;Value;\"x,,,,,,,;\";Quantity", ";")]
    {
        let grid = read(&format!("{header}\n{}\n", ["R1", "1k", "x", "1"].join(separator))).unwrap();
        assert_eq!((grid.header.len(), grid.rows[0].len()), (4, 4), "{header}");
    }
    let named = "Reference\tValue\tx,Reference,Value,Quantity,y\tQuantity\nR1\t1k\tx\t1\n";
    assert_eq!(read(named).unwrap().header, ["Reference", "Value", "x,Reference,Value,Quantity,y", "Quantity"]);
    assert_eq!(read("Value;Quantity;a,b,c,d;Reference\n1k;1;x;R1\n").unwrap().header.len(), 4);
}

/// Custom fields named like the substitution columns are compared; the notes a build with
/// substituted parts writes there are not.
#[test]
fn only_generated_substitution_notes_are_left_out() {
    let before = "Reference,Value,Substitution,Quantity\nR1,1k,A,1\n";
    assert_eq!(texts(before, &before.replace(",A,", ",B,")), own(&[("changed", "R1", "R1")]));
    let both = |mapping: &str, suitability: &str| {
        format!("Reference,Value,Substitution,Electrical suitability,Quantity\nR1,1k,{mapping},{suitability},1\nR2,2k,,,1\n")
    };
    assert_eq!(texts(&both("", ""), &both("mapping-compatible", "not verified")), own(&[]));
    assert_eq!(texts(&both("", ""), &both("by hand", "not verified")), own(&[("changed", "R1", "R1")]));
}

/// Two custom fields with the names and even the notes of the substitution columns are still
/// compared, with another build and with a file this project saved.
#[test]
fn fields_that_read_like_substitution_notes_are_compared() {
    let Schematic { mut s, .. } = schematic();
    let before = saved(&mut s, "csv", false);
    let symbol = s.project().unwrap().symbols()[2].id();
    let fields = json!({"8d1e3a2c-0000-4000-8000-000000000011":{"name":"Substitution","value":"mapping-compatible"},
        "8d1e3a2c-0000-4000-8000-000000000012":{"name":"Electrical suitability","value":"not verified"}});
    crate::board::assembly::tests::metadata(&mut s, &symbol, fields, &[]);
    assert_eq!(brief(&changes(&mut s, json!({"before_bom":before}))), own(&[("changed", "R3", "R3")]));
    let after = saved(&mut s, "csv", false);
    let fields = json!({"8d1e3a2c-0000-4000-8000-000000000011":{"name":"Substitution","value":"mapping-compatible"},
        "8d1e3a2c-0000-4000-8000-000000000012":{"name":"Electrical suitability","value":"x"}});
    crate::board::assembly::tests::metadata(&mut s, &symbol, fields, &[]);
    assert_eq!(brief(&changes(&mut s, json!({"before_bom":after}))), own(&[("changed", "R3", "R3")]));
}

/// A file saved from a build with substituted parts marks such fields, which tells its notes from them.
#[test]
fn notes_beside_marked_fields_are_left_out() {
    let Schematic { mut s, .. } = schematic();
    let symbol = s.project().unwrap().symbols()[2].id();
    let fields = json!({"8d1e3a2c-0000-4000-8000-000000000011":{"name":"Substitution","value":"A"},
        "8d1e3a2c-0000-4000-8000-000000000012":{"name":"Electrical suitability","value":"B"}});
    crate::board::assembly::tests::metadata(&mut s, &symbol, fields, &[]);
    let plain = saved(&mut s, "csv", false);
    let substituted: String = plain
        .split_terminator("\r\n")
        .map(|line| {
            let line = line.replace("Electrical suitability", "Electrical suitability (custom field)");
            let line = line.replace("Substitution", "Substitution (custom field)");
            let mut cells: Vec<_> = line.rsplitn(4, ',').collect();
            let notes = if line.starts_with("Reference") {
                "Substitution,Electrical suitability"
            } else if line.starts_with("R3") {
                "mapping-compatible,not verified"
            } else {
                ","
            };
            cells.insert(3, notes);
            cells.reverse();
            cells.join(",") + "\r\n"
        })
        .collect();
    assert!(substituted.contains("mapping-compatible"), "{substituted}");
    assert_eq!(brief(&changes(&mut s, json!({"before_bom":substituted}))), own(&[]));
}

/// A project may itself use both the plain and the marked names. Its file compared at once has no
/// changes, and an edit to either field is reported.
#[test]
fn fields_with_plain_and_marked_names_are_all_compared() {
    let Schematic { mut s, .. } = schematic();
    let symbol = s.project().unwrap().symbols()[2].id();
    let fields = |plain: &str, marked: &str| {
        json!({"8d1e3a2c-0000-4000-8000-000000000011":{"name":"Substitution","value":plain},
            "8d1e3a2c-0000-4000-8000-000000000012":{"name":"Electrical suitability","value":plain},
            "8d1e3a2c-0000-4000-8000-000000000013":{"name":"Substitution (custom field)","value":marked},
            "8d1e3a2c-0000-4000-8000-000000000014":{"name":"Electrical suitability (custom field)","value":marked}})
    };
    crate::board::assembly::tests::metadata(&mut s, &symbol, fields("original", "a"), &[]);
    let before = saved(&mut s, "csv", false);
    assert_eq!(brief(&changes(&mut s, json!({"before_bom":before}))), own(&[]));
    for (plain, marked) in [("edited", "a"), ("original", "b")] {
        crate::board::assembly::tests::metadata(&mut s, &symbol, fields(plain, marked), &[]);
        assert_eq!(brief(&changes(&mut s, json!({"before_bom":before}))), own(&[("changed", "R3", "R3")]));
    }
}

/// A generated column that comes or goes changes the header of a custom field of the same name, not
/// the field. Edits to the generated column and to the field are both still reported, under names
/// that tell them apart.
#[test]
fn a_custom_field_keeps_its_identity_beside_generated_columns() {
    let Schematic { mut s, parts: [_, _, r3] } = schematic();
    let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let note = |value: &str| json!({"8d1e3a2c-0000-4000-8000-000000000021":{"name":"Alternate 1 Note","value":value}});
    crate::board::assembly::tests::metadata(&mut s, &symbols[0], note("mine"), &[]);
    let set = |s: &mut Session, alternates: Value| apply(s, "part.set_fields", json!({"edits":[{"component":r3,"alternates":alternates}]}));
    let plain = saved(&mut s, "csv", false);
    set(&mut s, json!([{"manufacturer":"Vishay","mpn":"CRCW04024K70FKED","note":"theirs"}]));
    for grouped in [false, true] {
        let ranked = saved(&mut s, "csv", grouped);
        assert!(ranked.contains("Alternate 1 Note (custom field)"), "{ranked}");
        assert_eq!(brief(&changes(&mut s, json!({"before_bom":ranked}))), own(&[]));
        let reply = changes(&mut s, json!({"before_bom":plain}));
        assert_eq!(brief(&reply), own(&[("changed", "R3", "R3")]));
        assert_eq!(reply["changes"][0]["fields"][2], json!({"column":"Alternate 1 Note","before":"","after":"theirs"}));

        set(&mut s, json!([]));
        let reply = changes(&mut s, json!({"before_bom":ranked}));
        assert_eq!(brief(&reply), own(&[("changed", "R3", "R3")]));
        assert_eq!(reply["changes"][0]["fields"][2], json!({"column":"Alternate 1 Note","before":"theirs","after":""}));
        crate::board::assembly::tests::metadata(&mut s, &symbols[0], note("edited"), &[]);
        let reply = changes(&mut s, json!({"before_bom":ranked}));
        assert!(
            reply["changes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|change| change["fields"] == json!([{"column":"Alternate 1 Note (custom field)","before":"mine","after":"edited"}])),
            "{reply:#}"
        );
        crate::board::assembly::tests::metadata(&mut s, &symbols[0], note("mine"), &[]);
        set(&mut s, json!([{"manufacturer":"Vishay","mpn":"CRCW04024K70FKED","note":"theirs"}]));
    }
}

/// The same for the tolerance column, which stands directly before the custom fields, also when
/// the project has a field with the marked name.
#[test]
fn a_tolerance_field_is_told_from_the_tolerance_column() {
    let file = |header: &str| read(&format!("Reference,Value,Datasheet,Description,{header},DNP,Component ID,Quantity\n")).unwrap();
    let columns = |header: &str, fields: &[&str]| -> Vec<(String, bool)> {
        let grid = file(header);
        let contents = file_contents(&grid, &fields.iter().copied().collect(), false).unwrap();
        Side::new(grid, contents).unwrap().columns[3..].iter().map(|column| (column.name.clone(), column.custom)).collect()
    };
    let (generated, field, marked) = (("Tolerance".to_owned(), false), ("Tolerance".to_owned(), true), ("Tolerance (custom field)".to_owned(), true));
    assert_eq!(columns("Tolerance", &[]), std::slice::from_ref(&generated));
    assert_eq!(columns("Tolerance", &["tolerance"]), std::slice::from_ref(&field));
    assert_eq!(columns("Tolerance,Tolerance (custom field)", &["tolerance"]), [generated.clone(), field.clone()]);
    let both = ["tolerance", "tolerance (custom field)"];
    assert_eq!(columns("Tolerance,Tolerance (custom field)", &both), [field.clone(), marked.clone()]);
    assert_eq!(columns("Tolerance,Tolerance (custom field)", &both[1..]), [generated.clone(), marked.clone()]);
    assert_eq!(columns("Tolerance,Tolerance (custom field),Tolerance (custom field) (custom field)", &both), [generated, field, marked]);
}

/// A grouped file keeps a designator with a comma apart, so the file can be compared again.
#[test]
fn a_grouped_file_with_a_comma_in_a_designator_reads_back() {
    let Schematic { mut s, parts } = schematic();
    let symbol = s.project().unwrap().symbols()[0].id();
    apply(&mut s, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1,A"}));
    let edits = parts.map(|component| json!({"component":component,"bom_parts":[{"value":"M3 screw","quantity":4}]}));
    s.execute(crate::part_instances::SET_FIELDS, &json!({"expected_revision":s.revision(),"edits":edits})).unwrap();
    let view = s.bom_view(&json!({"grouped":true})).unwrap();
    assert_eq!(view.categories.len(), 1);
    assert_eq!(view.categories[0].category, "R");
    assert_eq!(view.categories[0].quantity, 15);
    assert!(view.rows.iter().any(|row| row[0] == "R2,R3" && row[1] == "M3 screw" && row.last().unwrap() == "8"));
    let grouped = saved(&mut s, "csv", true);
    assert!(grouped.contains("\r\n\"R1,A\","), "{grouped}");
    assert_eq!(brief(&changes(&mut s, json!({"before_bom":grouped}))), own(&[]));
}

/// A designator may hold a comma. With a quantity of 1 the cell names one part.
#[test]
fn a_designator_with_a_comma_is_one_part() {
    let before = "References,Value,Quantity\n\"R1,A\",1k,1\n\"R2,R3\",2k,02\n\"R4,A\",1k,01\n";
    let side = side_of(read(before).unwrap()).unwrap();
    assert_eq!(side.parts.iter().map(|part| part.reference.as_str()).collect::<Vec<_>>(), ["R1,A", "R2", "R3", "R4,A"]);
}

/// Text that looks like a guarded formula keeps its own quote through a saved file.
#[test]
fn an_authored_leading_quote_survives_a_saved_file() {
    for text in ["=note", "'=note", "''=note", "'-5", "'quoted'", "-5"] {
        assert_eq!(unguard(guard(text).into_owned()), text);
    }
}

/// A small grouped file that names many parts with long cells, or a wide header, is refused
/// before its cells are copied. Parts that are not fitted don't count.
#[test]
fn a_file_that_expands_too_far_is_refused() {
    let references = vec!["R1"; 50_000].join(",");
    let row = format!("References,Value,Description,Quantity\n\"{references}\",1k,{},50000\n", "x".repeat(100_000));
    // One grouped row exceeds the cell budget before copying any cells, even on wasm32.
    let wide_references = (1..=128).map(|index| format!("R{index}")).collect::<Vec<_>>().join(",");
    let wide_columns = (0..200_000).map(|index| format!(",c{index}")).collect::<String>();
    let wide = format!("References,Value,Quantity{wide_columns}\n\"{wide_references}\",1k,128\n");
    for text in [row, wide] {
        assert!(text.len() < MAX_TEXT_BYTES);
        assert_eq!(side_of(read(&text).unwrap()).unwrap_err(), TOO_LARGE);
    }
    // Parts that are not fitted need no cells, however many there are.
    let columns = (0..12_000).map(|index| format!(",c{index}")).collect::<String>();
    let left_out = format!("Reference,Value,DNP,Quantity{columns}\n{}", "R1,1k,DNP,1\n".repeat(1_000));
    assert!(side_of(read(&left_out).unwrap()).unwrap().parts.is_empty());
    let many = (1..=20_000).map(|index| format!("R{index}")).collect::<Vec<_>>().join(",");
    assert_eq!(side_of(read(&format!("References,Value,Quantity\n\"{many}\",1k,20000\n")).unwrap()).unwrap().parts.len(), 20_000);
    let side = |header: &str, rows: usize| Side {
        columns: vec![Column { name: header.into(), custom: false }],
        parts: vec![Part { reference: "R1".into(), component: String::new(), quantity: 1, bom_only: false, cells: vec![String::new()] }; rows],
    };
    let wide = Side { columns: (0..200_000).map(|index| Column { name: format!("c{index}"), custom: true }).collect(), parts: Vec::new() };
    assert_eq!(compare(wide, side("Value", 1_000)).unwrap_err(), TOO_LARGE);
}

/// Text that isn't a BOM is refused with its reason, as are two earlier sides at once.
#[test]
fn unreadable_files_are_refused_with_the_reason() {
    let Schematic { mut s, .. } = schematic();
    for (text, reason) in [
        ("", "It is empty."),
        ("Part,Count\nR1,1\n", "It has no Reference column. Choose a BOM saved from the BOM table."),
        ("Reference,Value\nR1,1k\n", "It has no Quantity column. Choose a BOM saved from the BOM table."),
        ("Reference,Quantity\nR1,1\n", "It has no Value column. Choose a BOM saved from the BOM table."),
        ("Reference,Value,value,Quantity\nR1,1k,1k,1\n", "It has two \"value\" columns."),
        ("References,Value,Quantity\n\"R1,R2\",1k,3\n", "R1,R2 has 2 designators but a quantity of \"3\"."),
        ("Reference,Value,Quantity\nR1,1k,1,9\n", "Line 2 has more cells than the header."),
        ("Reference,Value,Quantity\n\"R1,1k,1\n", "Line 2 has a misplaced double quote."),
    ] {
        let error = s.execute(COMPARE_BOM, &json!({"before_bom":text})).unwrap_err();
        assert_eq!(error, CommandError::InvalidParams(format!("Could not read the BOM file. {reason}")), "{text}");
    }
    apply(&mut s, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    let both = s.execute(COMPARE_BOM, &json!({"before_bom":"x","before_variant":LITE})).unwrap_err();
    assert_eq!(both, CommandError::InvalidParams("give `before_variant` or `before_bom`, not both".into()));
}
