use super::{
    CREATE_VARIANT, DELETE_VARIANT, INSPECT_VARIANTS, MAX_VARIANTS, RENAME_VARIANT, SET_VARIANT_OVERRIDES, SET_VARIANT_POPULATION,
    SET_VARIANT_SUBSTITUTION,
};
use crate::{
    CommandError, DELETE_SYMBOL, SET_SYMBOL_FIELDS, Session,
    board::assembly::{
        EXPORT_ASSEMBLY,
        tests::{BOM_HEADER, GROUPED_HEADER, PLACEMENT_HEADER, R0402, SIX, apply, component_of, file, lines, metadata, valued},
    },
    persistence::{Documents, decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::{Value, json};
use uuid::Uuid;

const LITE: Uuid = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0001);
const FULL: Uuid = Uuid::from_u128(0x2222_0000_0000_4000_8000_0000_0000_0002);

fn try_apply(s: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params)
}

fn create(s: &mut Session, id: Uuid, name: &str) {
    apply(s, CREATE_VARIANT, json!({"variant":id,"name":name}));
}

fn populate(s: &mut Session, id: Uuid, population: Value) {
    apply(s, SET_VARIANT_POPULATION, json!({"variant":id,"population":population}));
}

fn inspect(s: &mut Session) -> Value {
    s.execute(INSPECT_VARIANTS, &json!({})).unwrap()["variants"].clone()
}

fn export(s: &mut Session, variant: Value) -> Result<Value, CommandError> {
    s.execute(EXPORT_ASSEMBLY, &json!({"variant":variant})).map(|report| report["assembly"].clone())
}

fn names(report: &Value) -> Vec<String> {
    report["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap().to_owned()).collect()
}

fn board_bytes(documents: &Documents) -> Vec<u8> {
    documents.iter().find(|(path, _)| path.ends_with("/board.json")).map(|(_, bytes)| bytes.clone()).unwrap()
}

/// Create, rename, population and delete are one undo step each; Undo restores the previous
/// variant set and Redo replays it.
#[test]
fn each_variant_edit_is_one_undo_step() {
    let mut f = valued();
    let r1 = component_of(&f.s, &f.symbols[2]);
    let steps = f.s.undo.len();
    create(&mut f.s, LITE, "Lite");
    apply(&mut f.s, RENAME_VARIANT, json!({"variant":LITE,"name":"Lite build"}));
    populate(&mut f.s, LITE, json!({r1.clone(): false}));
    assert_eq!(f.s.undo.len(), steps + 3);
    let listed = inspect(&mut f.s);
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed[0]["id"], json!(LITE));
    assert_eq!(listed[0]["name"], "Lite build");
    assert!(listed[0].get("board").is_none(), "variants belong to the project: {listed}");
    assert_eq!(listed[0]["population"], json!([{"component":r1,"reference":"R1","fitted":false}]));
    assert_eq!(listed[0]["stale"], json!([]));
    apply(&mut f.s, DELETE_VARIANT, json!({"variant":LITE}));
    assert_eq!(f.s.undo.len(), steps + 4);
    assert_eq!(inspect(&mut f.s), json!([]));
    f.s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(inspect(&mut f.s)[0]["population"][0]["fitted"], false);
    f.s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(inspect(&mut f.s)[0]["population"], json!([]));
    f.s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(inspect(&mut f.s)[0]["population"][0]["component"], json!(r1));
}

/// Names are trimmed text of 1-80 characters, unique in the project without case, and never Base.
/// An edit prepared against an older revision is refused.
#[test]
fn variant_names_and_revisions_are_checked() {
    let mut f = valued();
    create(&mut f.s, LITE, "Lite");
    for name in ["", " Lite2", "lite", "Base", "base", "a\u{7}b", &"x".repeat(81)] {
        let error = try_apply(&mut f.s, CREATE_VARIANT, json!({"variant":FULL,"name":name})).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{name:?}: {error:?}");
    }
    let error = try_apply(&mut f.s, CREATE_VARIANT, json!({"variant":LITE,"name":"Again"})).unwrap_err();
    assert!(error.to_string().contains("already exists"), "{error}");
    let error = try_apply(&mut f.s, RENAME_VARIANT, json!({"variant":FULL,"name":"Full"})).unwrap_err();
    assert!(error.to_string().contains("no assembly variant"), "{error}");
    let revision = f.s.revision();
    let stale = f.s.apply(CREATE_VARIANT, &json!({"variant":FULL,"name":"Full","expected_revision":revision - 1})).unwrap_err();
    assert_eq!(stale, CommandError::StaleRevision { current: revision });
    // Renaming to the same name in another case is a rename, not a duplicate.
    apply(&mut f.s, RENAME_VARIANT, json!({"variant":LITE,"name":"LITE"}));
    assert_eq!(inspect(&mut f.s)[0]["name"], "LITE");
}

/// A project holds at most MAX_VARIANTS variants.
#[test]
fn variant_count_is_capped() {
    let mut f = valued();
    for index in 0..MAX_VARIANTS {
        create(&mut f.s, Uuid::from_u128(index as u128 + 1), &format!("V{index}"));
    }
    let error = try_apply(&mut f.s, CREATE_VARIANT, json!({"variant":FULL,"name":"One more"})).unwrap_err();
    assert!(error.to_string().contains(&MAX_VARIANTS.to_string()), "{error}");
}

/// Two variants of one project give different BOM and placement files from the same geometry.
/// A variant's choice overrides Base DNP in both directions, Base DNP itself is never edited,
/// and the files are named after the variant.
#[test]
fn two_variants_export_their_own_population_from_identical_geometry() {
    let mut f = valued();
    let [unit_a, _, r1_symbol, _, _] = f.symbols.clone();
    let [u1, _, r1, r2, r3] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    metadata(&mut f.s, &r1_symbol, json!({}), &["do_not_populate"]);
    let base = export(&mut f.s, Value::Null).unwrap();
    let before = encode_documents(f.s.snapshot().unwrap()).unwrap();
    create(&mut f.s, LITE, "Lite");
    create(&mut f.s, FULL, "Full build");
    populate(&mut f.s, LITE, json!({r2.clone(): false, u1.clone(): false}));
    populate(&mut f.s, FULL, json!({r1.clone(): true}));

    let lite = export(&mut f.s, json!(LITE)).unwrap();
    let stem = crate::board::fabrication::file_part(&f.s.project().unwrap().name);
    assert_eq!(names(&lite), [format!("{stem}-Lite-BOM.csv"), format!("{stem}-Lite-BOM_Grouped.csv"), format!("{stem}-Lite-Placement.csv")]);
    assert_eq!(
        lines(&file(&lite, "-BOM.csv")),
        [
            BOM_HEADER.to_owned(),
            format!("R1,10k,{R0402},,,,,DNP,{r1},1"),
            format!("R2,10k,{R0402},,,,,DNP,{r2},1"),
            format!("R3,10k,{R0402},,,,,,{r3},1"),
            format!("U1,Dual amplifier,{SIX},,,,,DNP,{u1},1"),
        ]
    );
    assert_eq!(lines(&file(&lite, "-BOM_Grouped.csv")), [GROUPED_HEADER.to_owned(), format!("R3,10k,{R0402},,,,,1")]);
    assert_eq!(lines(&file(&lite, "-Placement.csv")), [PLACEMENT_HEADER]);

    let full = export(&mut f.s, json!(FULL)).unwrap();
    assert!(names(&full)[0].ends_with("-Full_build-BOM.csv"), "{:?}", names(&full));
    assert_eq!(lines(&file(&full, "-BOM_Grouped.csv"))[1], format!("\"R1,R2,R3\",10k,{R0402},,,,,3"));
    assert_eq!(lines(&file(&full, "-Placement.csv")).len(), 4, "R1, R2 and U1 are placed and fitted");

    // Base is unchanged by either variant, and so are the board's saved bytes.
    assert_eq!(export(&mut f.s, Value::Null).unwrap()["files"], base["files"]);
    assert_eq!(f.s.execute(EXPORT_ASSEMBLY, &json!({})).unwrap()["assembly"]["files"], base["files"]);
    let after = encode_documents(f.s.snapshot().unwrap()).unwrap();
    assert_eq!(board_bytes(&after), board_bytes(&before));
    let dnp = |s: &Session, symbol: &str| {
        let project = s.project().unwrap();
        let component = component_of(s, symbol);
        project.components().find(|part| part.id() == component).unwrap().metadata.attributes.do_not_populate
    };
    assert!(dnp(&f.s, &r1_symbol) && !dnp(&f.s, &unit_a));
}

/// Choices follow the component, not its reference or one of its units.
#[test]
fn renamed_multi_unit_part_keeps_its_choice() {
    let mut f = valued();
    let [unit_a, unit_b, ..] = f.symbols.clone();
    let u1 = component_of(&f.s, &unit_a);
    create(&mut f.s, LITE, "Lite");
    populate(&mut f.s, LITE, json!({u1.clone(): false}));
    apply(&mut f.s, SET_SYMBOL_FIELDS, json!({"symbol":unit_b,"reference":"U7"}));
    let lite = export(&mut f.s, json!(LITE)).unwrap();
    assert!(lines(&file(&lite, "-BOM.csv")).contains(&format!("U7,Dual amplifier,{SIX},,,,,DNP,{u1},1").as_str()));
    assert_eq!(inspect(&mut f.s)[0]["population"][0]["reference"], "U7");
}

/// A deleted part's choice is kept and reported as stale. The export of that variant is
/// refused until the choice is cleared; Undo of the deletion makes it current again.
#[test]
fn deleted_part_leaves_a_stale_choice_that_refuses_the_export() {
    let mut f = valued();
    let r3_symbol = f.symbols[4].clone();
    let r3 = component_of(&f.s, &r3_symbol);
    create(&mut f.s, LITE, "Lite");
    populate(&mut f.s, LITE, json!({r3.clone(): false}));
    apply(&mut f.s, DELETE_SYMBOL, json!({"symbol":r3_symbol}));
    let listed = inspect(&mut f.s);
    assert_eq!(listed[0]["stale"], json!([r3]), "{listed}");
    assert_eq!(listed[0]["population"], json!([{"component":r3,"reference":null,"fitted":false}]));
    let error = export(&mut f.s, json!(LITE)).unwrap_err().to_string();
    assert!(error.contains("Lite") && error.contains(&r3) && error.contains("no longer exist"), "{error}");
    // Base is refused only for the removal Update PCB still has to apply, not for the stale choice.
    let base = export(&mut f.s, Value::Null).unwrap_err().to_string();
    assert!(base.contains("R3 removed") && !base.contains("no longer exist"), "{base}");

    let error = try_apply(&mut f.s, SET_VARIANT_POPULATION, json!({"variant":LITE,"population":{r3.clone(): true}})).unwrap_err();
    assert!(error.to_string().contains(&r3), "{error}");
    f.s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(inspect(&mut f.s)[0]["stale"], json!([]));
    assert!(export(&mut f.s, json!(LITE)).is_ok());
    f.s.apply("edit.redo", &json!({})).unwrap();
    populate(&mut f.s, LITE, json!({r3.clone(): null}));
    assert_eq!(inspect(&mut f.s)[0]["population"], json!([]));
    let preview = f.s.execute(crate::PREVIEW_UPDATE, &json!({"expected_revision":f.s.revision()})).unwrap()["board_update_preview"].clone();
    f.s.apply(crate::APPLY_UPDATE, &json!({"plan_token":preview["plan_token"],"expected_revision":f.s.revision()})).unwrap();
    assert!(export(&mut f.s, json!(LITE)).is_ok());
}

/// An unknown variant, or a population of something that is not a component, is refused.
#[test]
fn unknown_variants_and_components_are_refused() {
    let mut f = valued();
    let error = export(&mut f.s, json!(LITE)).unwrap_err().to_string();
    assert!(error.contains("no assembly variant"), "{error}");
    create(&mut f.s, LITE, "Lite");
    for population in [json!({"component-999": false}), json!({"wire-1": false}), json!({}), json!({"component-2": "no"})] {
        let error = try_apply(&mut f.s, SET_VARIANT_POPULATION, json!({"variant":LITE,"population":population})).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{population}: {error:?}");
    }
    let error = try_apply(&mut f.s, DELETE_VARIANT, json!({"variant":FULL})).unwrap_err();
    assert!(error.to_string().contains("no assembly variant"), "{error}");
}

/// Projects without variants keep the project/68 bytes they had. A variant writes project/69,
/// registers its UUID and stores its own document in the project's variants folder; folder documents and
/// the packed archive reopen to the same variants, and deleting the last one restores the
/// earlier bytes.
#[test]
fn variants_save_and_reopen_and_leave_other_projects_unchanged() {
    let mut f = valued();
    let r1 = component_of(&f.s, &f.symbols[2]);
    let before = encode_documents(f.s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&before["project.json"]).contains("\"pcbcraft-project/68\""));
    create(&mut f.s, LITE, "Lite");
    populate(&mut f.s, LITE, json!({r1.clone(): false}));
    let saved = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let entry = String::from_utf8_lossy(&saved["project.json"]).into_owned();
    assert!(entry.contains("\"pcbcraft-project/69\"") && entry.contains(&format!("\"assembly_variants\": [\"{LITE}\"]")), "{entry}");
    let path = format!("variants/{LITE}.json");
    assert!(saved.contains_key(&path), "{:?}", saved.keys().collect::<Vec<_>>());
    let document = String::from_utf8_lossy(&saved[&path]).into_owned();
    assert!(document.contains("\"pcbcraft-variant/1\"") && document.contains("\"Lite\""), "{document}");
    assert_eq!(saved.iter().filter(|(path, _)| !path.starts_with("variants/") && *path != "project.json").count(), before.len() - 1);
    for (path, bytes) in &before {
        if path != "project.json" {
            assert_eq!(saved.get(path), Some(bytes), "{path} changed");
        }
    }

    let expected = export(&mut f.s, json!(LITE)).unwrap();
    let packed = encode_packed(f.s.snapshot().unwrap()).unwrap();
    for project in [decode_documents(&saved).unwrap(), decode_packed(&packed).unwrap().project] {
        let mut reopened = Session::default();
        reopened.open_snapshot(project);
        assert_eq!(inspect(&mut reopened), inspect(&mut f.s));
        assert_eq!(export(&mut reopened, json!(LITE)).unwrap()["files"], expected["files"]);
        assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved, "an unchanged save keeps every byte");
    }

    apply(&mut f.s, DELETE_VARIANT, json!({"variant":LITE}));
    assert_eq!(encode_documents(f.s.snapshot().unwrap()).unwrap(), before);
}

/// The reader refuses a registered variant without its document, a variant document nobody
/// registered, the registry under an older header, and project/69 without variants.
#[test]
fn inconsistent_variant_storage_is_refused() {
    let mut f = valued();
    let before = encode_documents(f.s.snapshot().unwrap()).unwrap();
    create(&mut f.s, LITE, "Lite");
    let saved = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let path = saved.keys().find(|path| path.starts_with("variants/")).cloned().unwrap();

    let mut missing = saved.clone();
    missing.remove(&path);
    let error = decode_documents(&missing).unwrap_err();
    assert!(error.contains(&path), "{error}");

    let mut unregistered = before.clone();
    unregistered.insert(path.clone(), saved[&path].clone());
    let error = decode_documents(&unregistered).unwrap_err();
    assert!(error.contains(&path), "{error}");

    let entry = String::from_utf8(saved["project.json"].clone()).unwrap();
    let mut old_header = saved.clone();
    old_header.insert("project.json".into(), entry.replace("pcbcraft-project/69", "pcbcraft-project/68").into_bytes());
    assert!(decode_documents(&old_header).unwrap_err().contains("assembly_variants"));

    let mut empty = before.clone();
    let entry = String::from_utf8(before["project.json"].clone()).unwrap();
    empty.insert("project.json".into(), entry.replace("pcbcraft-project/68", "pcbcraft-project/69").into_bytes());
    assert!(decode_documents(&empty).unwrap_err().contains("assembly_variants"));

    // A registry that repeats an ID is refused before any variant document is decoded for it.
    let mut repeated = saved.clone();
    let id = format!("\"{LITE}\"");
    let registry = String::from_utf8(saved["project.json"].clone()).unwrap();
    repeated.insert("project.json".into(), registry.replace(&id, &format!("{id}, {id}")).into_bytes());
    assert_ne!(repeated["project.json"], saved["project.json"]);
    assert!(decode_documents(&repeated).unwrap_err().contains("ascending order"));

    // A choice above the numeric ID watermark would attach to the next part allocated.
    let mut ahead = saved.clone();
    let document = String::from_utf8(saved[&path].clone()).unwrap();
    let watermark = serde_json::from_slice::<Value>(&saved["project.json"]).unwrap()["numeric_id_high_water"].as_u64().unwrap();
    let stale = format!("component-{}", watermark + 1);
    ahead.insert(
        path.clone(),
        document.replace("\"population\": []", &format!("\"population\": [{{\"component\": \"{stale}\", \"fitted\": false}}]")).into_bytes(),
    );
    assert_ne!(ahead[&path], saved[&path]);
    assert!(decode_documents(&ahead).unwrap_err().contains("watermark"));

    let mut renamed = saved.clone();
    renamed.insert(path.clone(), document.replace(&LITE.to_string(), &FULL.to_string()).into_bytes());
    assert!(decode_documents(&renamed).unwrap_err().contains(&path));

    // A variant document from a newer release is named as newer, even with fields this one lacks.
    let mut newer = saved.clone();
    let mut value: Value = serde_json::from_slice(&saved[&path]).unwrap();
    value["format"] = json!("pcbcraft-variant/3");
    value["field_from_the_future"] = json!(true);
    newer.insert(path.clone(), serde_json::to_vec(&value).unwrap());
    assert_eq!(
        decode_documents(&newer).unwrap_err(),
        format!("{path}: saved by a newer PCBCraft in format pcbcraft-variant/3; this version reads formats up to pcbcraft-variant/2.")
    );

    // Overrides need pcbcraft-variant/2, and /2 needs at least one override or substitution.
    let mut value: Value = serde_json::from_slice(&saved[&path]).unwrap();
    value["overrides"] = json!([{"component": "component-1", "fields": {"description": "x"}}]);
    value["substitutions"] = json!([]);
    let mut early = saved.clone();
    early.insert(path.clone(), serde_json::to_vec(&value).unwrap());
    assert!(decode_documents(&early).unwrap_err().contains("require pcbcraft-variant/2"));
    value["format"] = json!("pcbcraft-variant/2");
    value["overrides"] = json!([]);
    let mut empty = saved.clone();
    empty.insert(path.clone(), serde_json::to_vec(&value).unwrap());
    assert!(decode_documents(&empty).unwrap_err().contains("at least one of them nonempty"));
    // A stored override of a Base-only field is refused, as the command refuses it.
    value["overrides"] = json!([{"component": "component-1", "fields": {"reference": "R9"}}]);
    let mut reference = saved.clone();
    reference.insert(path.clone(), serde_json::to_vec(&value).unwrap());
    assert!(decode_documents(&reference).unwrap_err().contains("`reference` cannot be overridden"));
}

/// Variant commands are listed for discovery with their parameters.
#[test]
fn variant_commands_are_in_the_catalog() {
    for id in
        [CREATE_VARIANT, RENAME_VARIANT, SET_VARIANT_POPULATION, SET_VARIANT_OVERRIDES, SET_VARIANT_SUBSTITUTION, DELETE_VARIANT, INSPECT_VARIANTS]
    {
        assert!(crate::command(id).is_some(), "{id}");
    }
    let export = crate::command(EXPORT_ASSEMBLY).unwrap();
    assert!(export.params.iter().any(|param| param.name == "variant" && !param.required));
}

fn set_overrides(s: &mut Session, id: Uuid, overrides: Value) {
    apply(s, SET_VARIANT_OVERRIDES, json!({"variant":id,"overrides":overrides}));
}

/// Overridden values and fields replace the Base cells of this variant's BOM, a value override
/// also in its placement file, and decide which parts group together; Base and the board are unchanged. project.bom
/// lists the same cells.
#[test]
fn overrides_drive_the_variant_bom_cells_and_grouping() {
    let mut f = valued();
    let [u1, _, r1, r2, r3] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    let base = export(&mut f.s, Value::Null).unwrap();
    create(&mut f.s, LITE, "Lite");
    let before = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let steps = f.s.undo.len();
    set_overrides(&mut f.s, LITE, json!({r1.clone(): {"value": "4k7"}, r2.clone(): {"value": " 4k7 ", "description": "Lite build"}}));
    set_overrides(&mut f.s, LITE, json!({r3.clone(): {"value": "4k7", "manufacturer": "Yageo"}}));
    assert_eq!(f.s.undo.len(), steps + 2, "one undo step each");
    let lite = export(&mut f.s, json!(LITE)).unwrap();
    assert_eq!(
        lines(&file(&lite, "-BOM.csv")),
        [
            BOM_HEADER.to_owned(),
            format!("R1,4k7,{R0402},,,,,,{r1},1"),
            format!("R2,4k7,{R0402},,,,Lite build,,{r2},1"),
            format!("R3,4k7,{R0402},Yageo,,,,,{r3},1"),
            format!("U1,Dual amplifier,{SIX},,,,,,{u1},1"),
        ]
    );
    let grouped = lines(&file(&lite, "-BOM_Grouped.csv")).into_iter().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(grouped.len(), 5, "{grouped:?}");
    assert!(grouped.contains(&format!("R1,4k7,{R0402},,,,,1")), "{grouped:?}");
    assert!(grouped.contains(&format!("R2,4k7,{R0402},,,,Lite build,1")), "{grouped:?}");
    assert!(grouped.contains(&format!("R3,4k7,{R0402},Yageo,,,,1")), "{grouped:?}");
    assert!(lines(&file(&lite, "-Placement.csv")).iter().filter(|line| line.contains(",4k7,")).count() == 2, "R1 and R2 are placed");

    // Equal overrides group again.
    set_overrides(&mut f.s, LITE, json!({r2.clone(): {"description": null}, r3.clone(): null}));
    let lite = export(&mut f.s, json!(LITE)).unwrap();
    assert!(lines(&file(&lite, "-BOM_Grouped.csv")).contains(&format!("\"R1,R2\",4k7,{R0402},,,,,2").as_str()));
    let rows = f.s.execute(crate::BOM, &json!({"variant":LITE})).unwrap()["rows"].clone();
    assert_eq!(rows[0][1], "4k7");
    let csv = f.s.execute(crate::EXPORT_BOM, &json!({"variant":LITE,"format":"csv"})).unwrap();
    assert_eq!(csv["file"]["contents"].as_str().unwrap(), file(&lite, "-BOM.csv"));

    // Base, the parts' own values and the board bytes are untouched.
    assert_eq!(export(&mut f.s, Value::Null).unwrap()["files"], base["files"]);
    assert!(f.s.project().unwrap().components().all(|part| part.value() != "4k7"));
    let mut cleared = f.s.snapshot().unwrap().as_ref().clone();
    std::sync::Arc::make_mut(&mut cleared.assembly_variants)[0].overrides.clear();
    assert_eq!(encode_documents(std::sync::Arc::new(cleared)).unwrap(), before);
    let listed = inspect(&mut f.s);
    assert_eq!(
        listed[0]["overrides"],
        json!([{"component":r1,"reference":"R1","fields":{"value":"4k7"},"missing_fields":[]},
        {"component":r2,"reference":"R2","fields":{"value":"4k7"},"missing_fields":[]}])
    );
}

/// The matrix lists the parts the BOM or the placement file can list, in the BOM's natural
/// reference order rather than component order. A power symbol has no row, nor does a part
/// excluded from both the BOM and the placement file; a part left out of the BOM alone is still
/// placed, so it keeps its row, and a part the build does not fit is listed as not fitted.
#[test]
fn the_matrix_lists_assembly_parts_in_reference_order() {
    let mut f = valued();
    let [_, _, r1, r2, r3] = f.symbols.clone();
    let root = f.s.project().unwrap().sheet_target();
    let definition = f.s.libraries().latest_symbol("power", "3v3").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut f.s,
        crate::PLACE_SYMBOL,
        json!({"sheet":root.id(),"library":"power","definition":"3v3","definition_revision":definition.revision(),
            "definition_digest":digest,"value":"+3V3","x_nm":0,"y_nm":-30_000_000}),
    );
    apply(&mut f.s, SET_SYMBOL_FIELDS, json!({"symbol":r1,"reference":"R10"}));
    metadata(&mut f.s, &r2, json!({}), &["exclude_from_bom"]);
    metadata(&mut f.s, &r3, json!({}), &["exclude_from_bom", "exclude_from_position_files"]);
    let r10 = component_of(&f.s, &r1);
    create(&mut f.s, LITE, "Lite");
    populate(&mut f.s, LITE, json!({r10.clone(): false}));
    let project = f.s.project().unwrap();
    let power = project.components().find(|part| part.value() == "+3V3").unwrap();
    assert!(power.metadata.attributes.exclude_from_board, "the bundled power symbol starts off the board");
    let matrix = project.variant_matrix();
    let references: Vec<_> = matrix.rows.iter().map(|(_, cells)| cells[0].as_str()).collect();
    assert_eq!(references, ["R2", "R10", "U1"]);
    assert!(matrix.rows.iter().any(|(key, _)| key == &r10));
    let csv = project.variant_matrix_csv().unwrap();
    assert!(csv.contains("R10,10k,Fitted,Not fitted\r\n"), "{csv}");
    assert!(csv.contains("R2,10k,Fitted,Fitted (Base)\r\n"), "{csv}");
    assert!(!csv.contains("+3V3") && !csv.contains("R3,"), "{csv}");
}

/// A not-fitted part keeps its overrides and lists them, but stays DNP, out of the grouped
/// quantities and out of the placement file.
#[test]
fn a_not_fitted_part_keeps_its_overrides() {
    let mut f = valued();
    let [_, _, r1, r2, r3] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    create(&mut f.s, LITE, "Lite");
    set_overrides(&mut f.s, LITE, json!({r2.clone(): {"value": "4k7"}}));
    populate(&mut f.s, LITE, json!({r2.clone(): false}));
    let lite = export(&mut f.s, json!(LITE)).unwrap();
    assert!(lines(&file(&lite, "-BOM.csv")).contains(&format!("R2,4k7,{R0402},,,,,DNP,{r2},1").as_str()));
    assert_eq!(lines(&file(&lite, "-BOM_Grouped.csv"))[1..], [format!("\"R1,R3\",10k,{R0402},,,,,2"), format!("U1,Dual amplifier,{SIX},,,,,1")]);
    let placement = file(&lite, "-Placement.csv");
    assert!(!placement.contains(&r2) && placement.contains(&r1), "{placement}");
    assert_eq!(inspect(&mut f.s)[0]["overrides"][0]["fields"], json!({"value":"4k7"}));
    let csv = f.s.project().unwrap().variant_matrix_csv().unwrap();
    assert_eq!(csv.matches("U1,Dual amplifier,").count(), 1);
    assert!(csv.contains("R2,10k,Fitted,Not fitted; Value=4k7\r\n"), "{csv}");
    populate(&mut f.s, LITE, json!({r2.clone(): null}));
    let lite = export(&mut f.s, json!(LITE)).unwrap();
    assert!(lines(&file(&lite, "-BOM.csv")).contains(&format!("R2,4k7,{R0402},,,,,,{r2},1").as_str()));
    let _ = r3;
}

/// References and footprint assignments are never overridden; neither are fields the part does
/// not have, non-text values, or a part that does not exist. Nothing changes on refusal.
#[test]
fn reference_footprint_and_unknown_overrides_are_refused() {
    let mut f = valued();
    let r1 = component_of(&f.s, &f.symbols[2]);
    create(&mut f.s, LITE, "Lite");
    let revision = f.s.revision();
    for (fields, expected) in [
        (json!({"reference": "R9"}), "`reference` cannot be overridden"),
        (json!({"footprint": "other"}), "`footprint` cannot be overridden"),
        (json!({"value": "4k7", "reference": "R9"}), "`reference` cannot be overridden"),
        (json!({"no_such_field": "x"}), "no field `no_such_field`"),
        (json!({"value": 47}), ""),
    ] {
        let error = try_apply(&mut f.s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{r1.clone(): fields}})).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)) && error.to_string().contains(expected), "{fields}: {error}");
    }
    for overrides in [json!({"component-999": {"value": "1k"}}), json!({}), json!({"wire-1": {"value": "1k"}})] {
        let error = try_apply(&mut f.s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":overrides})).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{overrides}: {error:?}");
    }
    assert_eq!(f.s.revision(), revision);
    assert_eq!(inspect(&mut f.s)[0]["overrides"], json!([]));
}

/// A deleted part's override is kept and reported stale, and refuses the variant's export until
/// cleared with null. Undo of the deletion makes it current again.
#[test]
fn a_deleted_part_leaves_a_stale_override() {
    let mut f = valued();
    let r3_symbol = f.symbols[4].clone();
    let r3 = component_of(&f.s, &r3_symbol);
    create(&mut f.s, LITE, "Lite");
    set_overrides(&mut f.s, LITE, json!({r3.clone(): {"value": "4k7"}}));
    apply(&mut f.s, DELETE_SYMBOL, json!({"symbol":r3_symbol}));
    let listed = inspect(&mut f.s);
    assert_eq!(listed[0]["stale"], json!([r3]), "{listed}");
    assert_eq!(listed[0]["overrides"], json!([{"component":r3,"reference":null,"fields":{"value":"4k7"},"missing_fields":[]}]));
    let error = export(&mut f.s, json!(LITE)).unwrap_err().to_string();
    assert!(error.contains(&r3) && error.contains("no longer exist"), "{error}");
    let error = try_apply(&mut f.s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{r3.clone(): {"value": "1k"}}})).unwrap_err();
    assert!(error.to_string().contains("stale"), "{error}");
    f.s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(inspect(&mut f.s)[0]["stale"], json!([]));
    f.s.apply("edit.redo", &json!({})).unwrap();
    set_overrides(&mut f.s, LITE, json!({r3.clone(): {"value": null}}));
    assert_eq!(inspect(&mut f.s)[0]["overrides"], json!([]));
    assert_eq!(inspect(&mut f.s)[0]["stale"], json!([]));
}

/// A variant's field overrides, also a stale one, are saved in its native document
/// (pcbcraft-variant/2), one line per part, and reopen from the folder documents and the packed
/// archive to the same variant, BOM and assembly export; an unchanged save keeps every byte.
/// Clearing them returns the variant to pcbcraft-variant/1 and the earlier bytes.
#[test]
fn variant_overrides_save_and_reopen() {
    let mut f = valued();
    let [_, _, r1, r2, _] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    let r3_symbol = f.symbols[4].clone();
    let r3 = component_of(&f.s, &r3_symbol);
    create(&mut f.s, LITE, "Lite");
    let plain = encode_documents(f.s.snapshot().unwrap()).unwrap();
    set_overrides(&mut f.s, LITE, json!({r1.clone(): {"value": "4k7"}, r2.clone(): {"value": "4k7", "description": "Lite build"}}));
    set_overrides(&mut f.s, LITE, json!({r3.clone(): {"manufacturer": "Yageo"}}));
    populate(&mut f.s, LITE, json!({r2.clone(): false}));
    apply(&mut f.s, DELETE_SYMBOL, json!({"symbol":r3_symbol}));
    apply(&mut f.s, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    let saved = encode_documents(f.s.snapshot().unwrap()).unwrap();
    let path = format!("variants/{LITE}.json");
    let document = String::from_utf8(saved[&path].clone()).unwrap();
    assert!(document.contains("\"pcbcraft-variant/2\""), "{document}");
    assert!(document.contains(&format!("{{\"component\": \"{r1}\", \"fields\": {{\"value\":\"4k7\"}}}}")), "{document}");
    assert!(document.contains(&format!("{{\"component\": \"{r3}\", \"fields\": {{\"manufacturer\":\"Yageo\"}}}}")), "{document}");
    assert!(document.contains("\"substitutions\": []"), "{document}");

    let listed = inspect(&mut f.s);
    assert_eq!(listed[0]["stale"], json!([r3]), "the stale override is kept: {listed}");
    let packed = encode_packed(f.s.snapshot().unwrap()).unwrap();
    for project in [decode_documents(&saved).unwrap(), decode_packed(&packed).unwrap().project] {
        let mut reopened = Session::default();
        reopened.open_snapshot(project);
        assert_eq!(inspect(&mut reopened), listed);
        assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved, "an unchanged save keeps every byte");
        // The stale override still refuses the export until it is cleared and Update PCB
        // removes R3; the reopened overrides then drive the exported cells.
        let error = export(&mut reopened, json!(LITE)).unwrap_err().to_string();
        assert!(error.contains(&r3) && error.contains("no longer exist"), "{error}");
        set_overrides(&mut reopened, LITE, json!({r3.clone(): null}));
        let revision = reopened.revision();
        let preview = reopened.execute(crate::PREVIEW_UPDATE, &json!({"expected_revision":revision})).unwrap()["board_update_preview"].clone();
        reopened.apply(crate::APPLY_UPDATE, &json!({"plan_token":preview["plan_token"],"expected_revision":revision})).unwrap();
        let lite = export(&mut reopened, json!(LITE)).unwrap();
        let text = file(&lite, "-BOM.csv");
        let bom = lines(&text);
        let row = |component: &str| bom.iter().find(|line| line.contains(component)).cloned().unwrap_or_default();
        assert!(row(&r1).starts_with("R1,4k7,"), "{bom:?}");
        assert!(row(&r2).starts_with("R2,4k7,") && row(&r2).contains("Lite build") && row(&r2).contains("DNP"), "{bom:?}");
    }

    set_overrides(&mut f.s, LITE, json!({r1.clone(): null, r2.clone(): null, r3.clone(): null}));
    populate(&mut f.s, LITE, json!({r2.clone(): null}));
    let cleared = encode_documents(f.s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&cleared[&path]).contains("\"pcbcraft-variant/1\""));
    assert_eq!(cleared[&path], plain[&path]);
}

/// A dry run checks and previews an override or substitution edit without publishing it.
#[test]
fn a_dry_run_changes_nothing() {
    let mut f = valued();
    let r1 = component_of(&f.s, &f.symbols[2]);
    create(&mut f.s, LITE, "Lite");
    let revision = f.s.revision();
    let steps = f.s.undo.len();
    let params = json!({"variant":LITE,"overrides":{r1.clone(): {"value": "4k7"}},"dry_run":true,"expected_revision":revision});
    let reply = f.s.execute(SET_VARIANT_OVERRIDES, &params).unwrap();
    assert_eq!(reply["dry_run"], true);
    assert_eq!(reply["variant"]["overrides"], json!([{"component":r1,"reference":"R1","fields":{"value":"4k7"},"missing_fields":[]}]));
    assert_eq!((f.s.revision(), f.s.undo.len()), (revision, steps));
    assert_eq!(inspect(&mut f.s)[0]["overrides"], json!([]));
    let mut refused = params.clone();
    refused["overrides"] = json!({r1.clone(): {"reference": "R9"}});
    assert!(f.s.execute(SET_VARIANT_OVERRIDES, &refused).is_err());
    let stale = json!({"variant":LITE,"overrides":{r1: {"value": "1k"}},"dry_run":true,"expected_revision":revision - 1});
    assert_eq!(f.s.execute(SET_VARIANT_OVERRIDES, &stale).unwrap_err(), CommandError::StaleRevision { current: revision });
}

/// Edits and fills keep working while a variant holds overrides: a footprint assignment under
/// an accepted baseline, its reviewed update (preview and apply), a group placement and the
/// browser pour fill worker. The override is kept throughout and saved with the project.
#[test]
fn edits_and_fills_keep_working_while_a_variant_holds_overrides() {
    use crate::board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINTS},
        definition, fill,
        track::tests::view,
        update::{APPLY_UPDATE, PREVIEW_UPDATE},
        zones::Connection,
    };
    let mut s = fill::tests::fixture(Connection::Solid, 0);
    assert!(s.project().unwrap().board.baseline.is_some());
    let first = s.project().unwrap().components().next().unwrap().id();
    create(&mut s, LITE, "Lite");
    set_overrides(&mut s, LITE, json!({first.clone(): {"description": "Lite build"}}));
    assert!(encode_documents(s.snapshot().unwrap()).is_ok());
    apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":40_000_000}));
    let component = format!("component-{}", s.project().unwrap().symbols.last().unwrap().component);
    let footprint = definition::basic_components("resistor-0402").unwrap();
    apply(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":footprint.library,"definition":footprint.id,
            "definition_revision":footprint.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let review = s.execute(PREVIEW_UPDATE, &json!({"expected_revision":s.revision()})).unwrap();
    apply(&mut s, APPLY_UPDATE, json!({"plan_token":review["board_update_preview"]["plan_token"]}));
    let board = s.project().unwrap().board_target().unwrap().board;
    apply(&mut s, PLACE_ASSIGNED_FOOTPRINTS, json!({"board":board,"components":[component],"x_nm":10_000_000,"y_nm":20_000_000}));
    let mut job = s.prepare_zone_fill(view(&s).target, false).unwrap();
    let request = job.worker_request().unwrap();
    let response = fill::worker::execute(&request);
    assert!(job.accept_worker_response(&response).unwrap().is_some());
    assert_eq!(inspect(&mut s)[0]["overrides"][0]["fields"]["description"], "Lite build");
    let saved = decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(saved.assembly_variants()[0].overrides, s.project().unwrap().assembly_variants()[0].overrides, "the save keeps the override");
}

/// Native parts for substitution: the demo resistor (Base), a manufacturer alternative of it,
/// another library part on the same package, symbol and pad map, and parts that match the
/// footprint but not the terminals, the pad map or the package.
mod substitution {
    use super::*;
    use crate::library::{parts::Reference, sources};

    const PARTS: &str = include_str!("../../../../../../examples/native-parts/parts/resistor.json");
    const SYMBOL: &str = include_str!("../../../../../../examples/native-parts/symbols/resistor.json");
    const FOOTPRINT: &str = include_str!("../../../../../../examples/native-parts/footprints/resistor-0603.json");
    const MPN: &str = include_str!("../../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json");

    /// The native library the substitution tests resolve: the demo resistor with its
    /// manufacturer record, and copies of it that each differ in one respect, such as the maker,
    /// the rating, a category with a Mass field, the description, fixed parameters, the pad map,
    /// the terminals, the footprint or alternate pin functions.
    fn documents() -> sources::Documents {
        let mut documents: sources::Documents = [
            ("library.json", include_str!("../../../../../../examples/native-parts/library.json")),
            ("symbols/resistor.json", SYMBOL),
            ("footprints/resistor-0603.json", FOOTPRINT),
            ("categories/resistor.json", include_str!("../../../../../../examples/native-parts/categories/resistor.json")),
            ("parts/resistor.json", PARTS),
            ("manufacturer-parts/test-resistor.json", MPN),
        ]
        .into_iter()
        .map(|(path, text)| (path.into(), text.into()))
        .collect();
        let json = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        let mut put = |path: &str, value: Value| {
            documents.insert(path.into(), value.to_string());
        };
        let mut alternative = json(MPN);
        alternative["id"] = json!("test-resistor-alt");
        alternative["manufacturer"] = json!("Other Maker");
        alternative["mpn"] = json!("OTHER-R100M-0603");
        alternative["datasheet"] = json!("https://example.invalid/other.pdf");
        put("manufacturer-parts/test-resistor-alt.json", alternative);
        // A manufacturer alternative rated tighter (0.5%) than the Base record (1%).
        let mut tight = json(MPN);
        tight["id"] = json!("test-resistor-tight");
        tight["manufacturer"] = json!("Tight Maker");
        tight["mpn"] = json!("TIGHT-R100M-0603");
        tight["specifications"]["pcbcraft:tolerance"]["value"] = json!("0.005");
        put("manufacturer-parts/test-resistor-tight.json", tight);
        let part = |id: &str| {
            let mut part = json(PARTS);
            part["id"] = json!(id);
            part["name"] = json!(format!("Resistor {id}"));
            part
        };
        put("parts/resistor-alt.json", part("resistor-alt"));
        // A resistor in a category with a Mass field, and an orderable of it that supplies 5 mg.
        let mut weighed = json(include_str!("../../../../../../examples/native-parts/categories/resistor.json"));
        weighed["id"] = json!("resistor-weighed");
        weighed["fields"]["parts-demo:mass"] = json!({"name":"Mass","value_type":{"type":"text"}});
        put("categories/resistor-weighed.json", weighed);
        let mut heavy = part("resistor-weighed");
        heavy["category"]["definition"]["id"] = json!("resistor-weighed");
        put("parts/resistor-weighed.json", heavy);
        let mut record = json(MPN);
        record["id"] = json!("test-resistor-weighed");
        record["part"]["id"] = json!("resistor-weighed");
        record["specifications"]["parts-demo:mass"] = json!({"type":"text","value":"5 mg"});
        put("manufacturer-parts/test-resistor-weighed.json", record);
        // The same resistor with a library description.
        let mut described = part("resistor-described");
        described["format"] = json!("pcbcraft-part/6");
        described["description"] = json!("Described resistor");
        put("parts/resistor-described.json", described);
        // The same resistor with its resistance fixed by the library part.
        let mut fixed = part("resistor-fixed");
        fixed["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
        put("parts/resistor-fixed.json", fixed);
        let mut swapped = part("resistor-swapped");
        swapped["packages"]["0603"]["mapping"] = json!({"1":["2"],"2":["1"]});
        put("parts/resistor-swapped.json", swapped);
        let mut symbol = json(SYMBOL);
        symbol["id"] = json!("resistor-input");
        symbol["terminals"][0]["electrical_type"] = json!("input");
        put("symbols/resistor-input.json", symbol);
        let mut input = part("resistor-input");
        input["symbol"]["id"] = json!("resistor-input");
        put("parts/resistor-input.json", input);
        let mut footprint = json(FOOTPRINT);
        footprint["id"] = json!("resistor-0603-wide");
        put("footprints/resistor-0603-wide.json", footprint);
        let mut wide = part("resistor-wide");
        wide["packages"]["0603"]["footprint"]["id"] = json!("resistor-0603-wide");
        put("parts/resistor-wide.json", wide);
        // Named terminals A and B, and the same names swapped with equal electrical types.
        for (id, names) in [("resistor-named", ["A", "B"]), ("resistor-named-swapped", ["B", "A"])] {
            let mut symbol = json(SYMBOL);
            symbol["id"] = json!(id);
            symbol["terminals"][0]["name"] = json!(names[0]);
            symbol["terminals"][1]["name"] = json!(names[1]);
            put(&format!("symbols/{id}.json"), symbol);
            let mut named = part(id);
            named["symbol"]["id"] = json!(id);
            put(&format!("parts/{id}.json"), named);
        }
        let mut named = part("resistor-named-alt");
        named["symbol"]["id"] = json!("resistor-named");
        put("parts/resistor-named-alt.json", named);
        // Terminal 1 declares an alternate SENSE (input) function, for two parts.
        let mut sense = json(SYMBOL);
        sense["format"] = json!("pcbcraft-symbol/5");
        sense["id"] = json!("resistor-sense");
        sense["terminals"][0]["alternates"] = json!([{"name":"SENSE","electrical_type":"input"}]);
        let lead = |orientation: &str| {
            json!({"orientation":orientation,"length_nm":1_905_000,"style":"line","show_name":false,"show_number":false,
                "name_height_nm":800_000,"number_height_nm":650_000})
        };
        sense["units"][0]["pins"][0]["appearance"] = lead("right");
        sense["units"][0]["pins"][1]["appearance"] = lead("left");
        put("symbols/resistor-sense.json", sense);
        for id in ["resistor-sense", "resistor-sense-alt"] {
            let mut part = part(id);
            part["symbol"]["id"] = json!("resistor-sense");
            put(&format!("parts/{id}.json"), part);
        }
        documents
    }

    /// One placed and board-placed demo resistor, with a variant Lite.
    fn fixture() -> (Session, String) {
        placed("resistor")
    }

    /// One placed and board-placed part `base` of the demo library, with a variant Lite.
    fn placed(base: &str) -> (Session, String) {
        placed_with(base, None)
    }

    /// One placed and board-placed part `base`, with an optional MPN record, and a variant Lite.
    fn placed_with(base: &str, manufacturer: Option<&str>) -> (Session, String) {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        let loaded = s.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents()})).unwrap();
        let loaded = loaded.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap().clone();
        assert_eq!(loaded["problems"], json!([]), "{loaded}");
        let mut params = request(&s, base, manufacturer);
        params["x_nm"] = json!(0);
        params["y_nm"] = json!(0);
        apply(&mut s, crate::part_instances::PLACE_PART, params);
        let component = s.project().unwrap().components().next().unwrap().id();
        apply(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
        create(&mut s, LITE, "Lite");
        (s, component)
    }

    /// Channel part overrides enforce symbol compatibility and typed value checks using pinned
    /// parts, leaving the saved board and assembly variants byte-for-byte unchanged.
    #[test]
    fn channel_overrides_use_pinned_parts_without_changing_the_board_or_variant() {
        let (mut s, _) = fixture();
        for (id, x) in [("resistor-alt", 10_000_000), ("resistor-sense", 20_000_000)] {
            let mut params = request(&s, id, None);
            params["x_nm"] = json!(x);
            params["y_nm"] = json!(0);
            apply(&mut s, crate::part_instances::PLACE_PART, params);
        }
        let p = s.project().unwrap();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let records = p.repeat_sheet(p.sheet_target(), 2).unwrap();
        let row = &records.component_instances[3];
        let mut choices = row.overrides.clone();
        let parts: Vec<_> = p.components().collect();
        choices.set_part(parts[2].part.as_ref());
        assert!(p.with_instance_overrides(&records, row.circuit_use, row.definition, choices.clone()).unwrap_err().contains("symbol"));
        choices.set_part(parts[1].part.as_ref());
        choices.value = Some("not a resistance".into());
        assert!(p.with_instance_overrides(&records, row.circuit_use, row.definition, choices.clone()).is_err());
        choices.value = Some("220 Ohm".into());
        let edited = p.with_instance_overrides(&records, row.circuit_use, row.definition, choices.clone()).unwrap();
        let restored = serde_json::from_value(serde_json::to_value(&edited).unwrap()).unwrap();
        let inspected = p.instance_properties(&restored, row.circuit_use, row.definition).unwrap();
        assert!(inspected.overrides.has_part());
        assert_eq!(inspected.default.part.as_ref().unwrap().resolved.definition.id, "resistor");
        assert_eq!(inspected.resolved.part.as_ref().unwrap().resolved.definition.id, "resistor-alt");
        assert_eq!(inspected.resolved.value(), p.instance_netlist(&edited).unwrap().components[3].value);
        choices.set_part(None);
        let reset = p.with_instance_overrides(&edited, row.circuit_use, row.definition, choices).unwrap();
        let inherited = p.instance_properties(&reset, row.circuit_use, row.definition).unwrap();
        assert!(!inherited.overrides.has_part());
        assert_eq!(inherited.resolved.part.as_ref().unwrap().resolved.definition.id, "resistor");
        assert_eq!(inherited.resolved.value(), inspected.resolved.value());
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }

    /// When a project edit makes multiple channel bindings stale at once, unaffected bindings
    /// remain inspectable and each stale binding can be reset or updated independently.
    #[test]
    fn channel_overrides_recover_when_multiple_bindings_become_stale() {
        use crate::instances::InstanceOverrides;
        let (mut s, component) = placed_with("resistor", Some("test-resistor-100m"));
        let p = s.project().unwrap();
        let records = p.repeat_sheet(p.sheet_target(), 3).unwrap();
        let [first, second, third] = &records.component_instances[..] else { panic!() };
        let definition = first.definition;
        let pinned = p.components().next().unwrap().part.as_ref();
        let mut kept = InstanceOverrides::default();
        kept.value = Some("220 Ohm".into());
        let edited = p.with_instance_overrides(&records, first.circuit_use, definition, kept).unwrap();
        let mut stale_choice = InstanceOverrides::default();
        stale_choice.set_part(pinned);
        let edited = p.with_instance_overrides(&edited, second.circuit_use, definition, stale_choice.clone()).unwrap();
        let edited = p.with_instance_overrides(&edited, third.circuit_use, definition, stale_choice).unwrap();
        apply(&mut s, crate::part_instances::SET_PART, json!({"component":component,"manufacturer":null}));
        let p = s.project().unwrap();
        assert!(p.instance_netlist(&edited).unwrap_err().contains("Missing pinned instance manufacturer."));
        assert_eq!(p.instance_properties(&edited, first.circuit_use, definition).unwrap().resolved.value(), "220 Ohm");
        assert!(p.instance_properties(&edited, second.circuit_use, definition).unwrap_err().contains("Missing pinned instance manufacturer."));
        assert!(p.instance_properties(&edited, third.circuit_use, definition).unwrap_err().contains("Missing pinned instance manufacturer."));
        let after_second = p.with_instance_overrides(&edited, second.circuit_use, definition, InstanceOverrides::default()).unwrap();
        assert!(p.instance_netlist(&after_second).unwrap_err().contains(&format!("component-{}", third.id)));
        let mut updated = InstanceOverrides::default();
        updated.value = Some("330 Ohm".into());
        let after_second = p.with_instance_overrides(&after_second, second.circuit_use, definition, updated).unwrap();
        assert_eq!(p.instance_properties(&after_second, second.circuit_use, definition).unwrap().resolved.value(), "330 Ohm");
        let mut bad = InstanceOverrides::default();
        bad.value = Some("not a resistance".into());
        assert!(p.with_instance_overrides(&after_second, second.circuit_use, definition, bad).is_err());
        let recovered = p.with_instance_overrides(&after_second, third.circuit_use, definition, InstanceOverrides::default()).unwrap();
        let netlist = p.instance_netlist(&recovered).unwrap();
        assert_eq!(netlist.components[0].value, "220 Ohm");
        assert_eq!(netlist.components[1].value, "330 Ohm");
        assert_eq!(netlist.components[2].value, p.components().next().unwrap().value());
    }

    /// Power symbols refuse part overrides as well as value overrides.
    #[test]
    fn channel_overrides_reject_part_override_on_power_symbols() {
        use crate::instances::InstanceOverrides;
        let (mut s, _) = fixture();
        let symbol = s.libraries.symbol("power", "gnd", 1).unwrap();
        let digest = sources::symbol_digest(&symbol).unwrap();
        let place =
            json!({"library":"power","definition":"gnd","definition_revision":1,"definition_digest":digest,"value":"VCC","x_nm":20_000_000,"y_nm":0});
        apply(&mut s, crate::PLACE_SYMBOL, place);
        let p = s.project().unwrap();
        let records = p.repeat_sheet(p.sheet_target(), 2).unwrap();
        let power =
            records.component_instances.iter().filter(|row| p.components[&row.definition].definition.power_terminal().is_some()).nth(1).unwrap();
        let mut choice = InstanceOverrides::default();
        choice.set_part(p.components().find_map(|c| c.part.as_ref()));
        let error = p.with_instance_overrides(&records, power.circuit_use, power.definition, choice).unwrap_err();
        assert!(error.contains("Power symbols"), "{error}");
    }

    /// A part or manufacturer pinned only by an assembly variant substitution resolves in
    /// channel overrides (including after save/reopen) without mutating the board or variant,
    /// while selections absent from both components and variants remain rejected.
    #[test]
    fn channel_overrides_resolve_variant_pinned_parts_and_reject_unpinned() {
        use crate::{instances::InstanceOverrides, part_instances::Selection};
        use std::{collections::BTreeMap, sync::Arc};
        let (mut s, component) = fixture();
        let weighed = request(&s, "resistor-weighed", Some("test-resistor-weighed"));
        substitute(&mut s, &component, weighed).unwrap();
        let p = s.project().unwrap();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let records = p.repeat_sheet(p.sheet_target(), 2).unwrap();
        let row = &records.component_instances[1];
        let variant_selection = p.assembly_variants()[0].substitutions.values().next().unwrap();
        let mut choices = InstanceOverrides::default();
        choices.set_part(Some(variant_selection));
        let edited = p.with_instance_overrides(&records, row.circuit_use, row.definition, choices.clone()).unwrap();
        let inspected = p.instance_properties(&edited, row.circuit_use, row.definition).unwrap();
        assert_eq!(inspected.default.part.as_ref().unwrap().resolved.definition.id, "resistor");
        assert!(inspected.default.part.as_ref().unwrap().manufacturer.is_none());
        assert_eq!(inspected.resolved.part.as_ref().unwrap().resolved.definition.id, "resistor-weighed");
        assert_eq!(inspected.resolved.part.as_ref().unwrap().manufacturer.as_ref().unwrap().id, "test-resistor-weighed");
        assert_eq!(inspected.resolved.value(), p.instance_netlist(&edited).unwrap().components[1].value);
        let reopened = decode_documents(&before).unwrap();
        let reopened_inspected = reopened.instance_properties(&edited, row.circuit_use, row.definition).unwrap();
        assert_eq!(reopened_inspected.resolved.part.as_ref().unwrap().resolved.definition.id, "resistor-weighed");
        assert_eq!(reopened_inspected.resolved.part.as_ref().unwrap().manufacturer.as_ref().unwrap().id, "test-resistor-weighed");
        assert_eq!(reopened.instance_netlist(&edited).unwrap(), p.instance_netlist(&edited).unwrap());
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

        let unpinned_ref = Reference { library: "parts-demo".into(), id: "resistor-described".into(), revision: 1 };
        let unpinned_part = Selection {
            resolved: Arc::new(s.libraries.resolve_part(&unpinned_ref).unwrap().clone()),
            package: Some("0603".into()),
            manufacturer: None,
            requirements: BTreeMap::new(),
        };
        choices.set_part(Some(&unpinned_part));
        let error = p.with_instance_overrides(&records, row.circuit_use, row.definition, choices.clone()).unwrap_err();
        assert!(error.contains("Missing pinned instance part."), "{error}");

        let base_ref = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
        let unpinned_mpn = s.libraries.manufacturers_for(&base_ref).into_iter().find(|m| m.id == "test-resistor-alt").unwrap();
        let mut unpinned_mfg = p.components().next().unwrap().part.clone().unwrap();
        unpinned_mfg.manufacturer = Some(unpinned_mpn);
        choices.set_part(Some(&unpinned_mfg));
        let error = p.with_instance_overrides(&records, row.circuit_use, row.definition, choices.clone()).unwrap_err();
        assert!(error.contains("Missing pinned instance manufacturer."), "{error}");

        substitute(&mut s, &component, Value::Null).unwrap();
        let cleared = s.project().unwrap();
        let error = cleared.instance_properties(&edited, row.circuit_use, row.definition).unwrap_err();
        assert!(error.contains("Missing pinned instance part."), "{error}");
        let error = cleared.instance_netlist(&edited).unwrap_err();
        assert!(error.contains("Missing pinned instance part."), "{error}");

        let mfg = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, mfg).unwrap();
        let p = s.project().unwrap();
        let mfg_only = p.with_instance_overrides(&records, row.circuit_use, row.definition, choices).unwrap();
        let inspected = p.instance_properties(&mfg_only, row.circuit_use, row.definition).unwrap();
        assert_eq!(inspected.resolved.part.as_ref().unwrap().resolved.definition.id, "resistor");
        assert_eq!(inspected.resolved.part.as_ref().unwrap().manufacturer.as_ref().unwrap().id, "test-resistor-alt");
        substitute(&mut s, &component, Value::Null).unwrap();
        let cleared = s.project().unwrap();
        let error = cleared.instance_properties(&mfg_only, row.circuit_use, row.definition).unwrap_err();
        assert!(error.contains("Missing pinned instance manufacturer."), "{error}");
    }

    /// Removing the last matching pin makes a saved override stale for netlist export, but
    /// `rename_channels` keeps working independently of part resolution and preserves the override
    /// until the caller resets it.
    #[test]
    fn channel_rename_succeeds_with_stale_override_until_reset() {
        use crate::instances::{ChannelLabel, ChannelNaming, DesignatorScheme, InstanceOverrides};
        let (mut s, component) = placed_with("resistor", Some("test-resistor-100m"));
        let pin = s.project().unwrap().symbols()[0].terminals()[0];
        let at = s.project().unwrap().terminal_position(pin).unwrap();
        apply(&mut s, crate::net_labels::ADD, json!({"name":"SIGNAL","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        let p = s.project().unwrap();
        let records = p.repeat_sheet(p.sheet_target(), 2).unwrap();
        let [first, second] = &records.component_instances[..] else { panic!() };
        let definition = first.definition;
        let pinned = p.components().next().unwrap().part.as_ref();
        let mut stale_choice = InstanceOverrides::default();
        stale_choice.set_part(pinned);
        let edited = p.with_instance_overrides(&records, second.circuit_use, definition, stale_choice.clone()).unwrap();

        apply(&mut s, crate::part_instances::SET_PART, json!({"component":component,"manufacturer":null}));
        let p = s.project().unwrap();
        let error = p.instance_netlist(&edited).unwrap_err();
        assert!(error.contains("Missing pinned instance manufacturer."), "{error}");

        let naming = ChannelNaming { designators: DesignatorScheme::Suffix, label: ChannelLabel::Alpha, separator: "_".into() };
        let renamed = p.rename_channels(&edited, Some(naming)).unwrap();
        assert_eq!(renamed.designators.len(), 1);
        assert_eq!(renamed.designators[0].id, second.id);
        assert_eq!(renamed.designators[0].from, "R2");
        assert_eq!(renamed.designators[0].to, "R1_B");
        assert_eq!(renamed.nets.len(), 1);
        assert_eq!(renamed.nets[0].from, "SIGNAL");
        assert_eq!(renamed.nets[0].to, "SIGNAL_B");
        let renamed_row =
            renamed.records.component_instances.iter().find(|row| row.circuit_use == second.circuit_use && row.definition == definition).unwrap();
        assert_eq!(renamed_row.overrides, stale_choice);

        let error = p.instance_netlist(&renamed.records).unwrap_err();
        assert!(error.contains("Missing pinned instance manufacturer."), "{error}");

        let recovered = p.with_instance_overrides(&renamed.records, second.circuit_use, definition, InstanceOverrides::default()).unwrap();
        let netlist = p.instance_netlist(&recovered).unwrap();
        assert_eq!(netlist.components.iter().map(|c| c.reference.as_str()).collect::<Vec<_>>(), ["R1", "R1_B"]);
        assert_eq!(netlist.nets.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["SIGNAL", "SIGNAL_B"]);
        assert_eq!(netlist.components[1].value, p.components().next().unwrap().value());
    }

    /// The exact pinned request for a part of the demo library, with an optional MPN record.
    fn request(s: &Session, id: &str, manufacturer: Option<&str>) -> Value {
        let reference = Reference { library: "parts-demo".into(), id: id.into(), revision: 1 };
        let resolved = s.libraries.resolve_part(&reference).unwrap();
        let mut params = json!({"library":"parts-demo","definition":id,"definition_revision":1,"definition_digest":sources::part_digest(resolved)});
        if let Some(manufacturer) = manufacturer {
            let record = s.libraries.manufacturers_for(&reference).into_iter().find(|record| record.id == manufacturer).unwrap();
            params["manufacturer"] = json!(record.reference());
            params["manufacturer_digest"] = json!(sources::manufacturer_digest(&record));
        }
        params
    }

    /// Route the board: a track on front copper and a via, so a refusal can be shown to leave
    /// routing byte for byte the same.
    fn route(s: &mut Session) {
        use crate::board::track::{
            ADD_TRACKS, ADD_VIA,
            tests::{copper_layers, view},
        };
        apply(s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
        let front = copper_layers(s)[0];
        let points = json!([{"x_nm":0,"y_nm":3_000_000},{"x_nm":5_000_000,"y_nm":3_000_000}]);
        apply(s, ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":points}));
        apply(s, ADD_VIA, json!({"at":{"x_nm":5_000_000,"y_nm":3_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
        assert!(!view(s).tracks().is_empty() && !view(s).vias().is_empty());
    }

    /// Refuse each case's substitute of `component`, naming its expected mismatch, also as a dry run,
    /// and check the saved project, with its board geometry and routing, stays byte for byte
    /// the same.
    fn refused(s: &mut Session, component: &str, cases: &[(Value, &str)]) {
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();
        for (params, expected) in cases {
            let error = substitute(s, component, params.clone()).unwrap_err();
            assert!(matches!(error, CommandError::InvalidParams(_)), "{expected}: {error:?}");
            let message = error.to_string();
            assert!(message.contains(expected) && message.contains("not mapping-compatible"), "{expected}: {message}");
            let dry = json!({"variant":LITE,"component":component,"substitute":params,"dry_run":true,"expected_revision":revision});
            assert_eq!(s.execute(SET_VARIANT_SUBSTITUTION, &dry).unwrap_err().to_string(), message);
        }
        assert_eq!(s.revision(), revision);
        let after = encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(board_bytes(&after), board_bytes(&before));
        assert_eq!(after, before);
        assert_eq!(inspect(s)[0]["substitutions"], json!([]));
    }

    fn substitute(s: &mut Session, component: &str, substitute: Value) -> Result<u64, CommandError> {
        try_apply(s, SET_VARIANT_SUBSTITUTION, json!({"variant":LITE,"component":component,"substitute":substitute}))
    }

    /// project.bom rows of the variant as maps of column name to cell.
    fn rows(s: &mut Session) -> Vec<std::collections::BTreeMap<String, String>> {
        let reply = s.execute(crate::BOM, &json!({"variant":LITE})).unwrap();
        let columns: Vec<String> = serde_json::from_value(reply["columns"].clone()).unwrap();
        let rows: Vec<Vec<String>> = serde_json::from_value(reply["rows"].clone()).unwrap();
        rows.into_iter().map(|row| columns.iter().cloned().zip(row).collect()).collect()
    }

    /// A manufacturer alternative of the Base part is accepted in one undo step; the BOM lists
    /// its manufacturer and MPN with the substitution as mapping-compatible only and its
    /// electrical suitability as not verified, in separate columns. Base lists neither column.
    #[test]
    fn a_manufacturer_alternative_is_accepted_and_reported_as_mapping_only() {
        let (mut s, component) = fixture();
        let steps = s.undo.len();
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, alternative).unwrap();
        assert_eq!(s.undo.len(), steps + 1);
        let project = s.project().unwrap();
        let matrix = project.variant_matrix();
        let cell = &matrix.rows.iter().find(|(key, _)| key == &component).unwrap().1[3];
        assert!(cell.contains("Other Maker OTHER-R100M-0603") && cell.contains("; mapping-compatible; electrical suitability not verified"));
        let part = project.components().find(|part| part.id() == component).unwrap();
        assert_eq!(project.assembly_variants()[0].preview_mark(part), Some("Substitute"));
        let row = &rows(&mut s)[0];
        assert_eq!(row["Manufacturer"], "Other Maker", "{row:?}");
        assert_eq!(row["MPN"], "OTHER-R100M-0603", "{row:?}");
        assert_eq!(row["Substitution"], "mapping-compatible", "{row:?}");
        assert_eq!(row["Electrical suitability"], "not verified", "{row:?}");
        let listed = inspect(&mut s)[0]["substitutions"][0].clone();
        assert_eq!(listed["component"], json!(component));
        assert_eq!(listed["mapping"], "mapping-compatible");
        assert_eq!(listed["electrical_suitability"], "not verified");
        assert_eq!(listed["mismatch"], Value::Null);
        assert_eq!(listed["manufacturer"]["manufacturer_part_number"], "OTHER-R100M-0603");
        let text = listed.to_string().to_lowercase();
        for approval in ["approved", "verified electrically", "suitable\"", "\"compatible\""] {
            assert!(!text.contains(approval), "{approval} in {text}");
        }
        let base = s.execute(crate::BOM, &json!({})).unwrap();
        assert!(!base["columns"].to_string().contains("Substitution"), "{base}");
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(inspect(&mut s)[0]["substitutions"], json!([]));
    }

    /// A substituted part in a variant BOM that also has tolerance data keeps both: Tolerance
    /// lists the substitute's own rating, Required Tolerance the Base requirement that a
    /// manufacturer alternative keeps, and the Substitution and Electrical suitability columns
    /// follow the field columns, in project.bom, its grouped form and the CSV export. Base lists
    /// its own rating and requirement without the substitution columns.
    #[test]
    fn a_substituted_part_keeps_the_tolerance_columns_beside_the_substitution_columns() {
        let (mut s, component) = placed_with("resistor", Some("test-resistor-100m"));
        apply(&mut s, "part.set_fields", json!({"edits":[{"component":component,"tolerance":"2%"}]}));
        let tight = request(&s, "resistor", Some("test-resistor-tight"));
        substitute(&mut s, &component, tight).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["Manufacturer"].as_str(), row["MPN"].as_str()), ("Tight Maker", "TIGHT-R100M-0603"), "{row:?}");
        assert_eq!((row["Tolerance"].as_str(), row["Required Tolerance"].as_str()), ("0.5%", "2%"), "{row:?}");
        assert_eq!((row["Substitution"].as_str(), row["Electrical suitability"].as_str()), ("mapping-compatible", "not verified"), "{row:?}");

        let order = ["Description", "Tolerance", "Required Tolerance", "Substitution", "Electrical suitability"];
        for (grouped, last) in [(false, "DNP"), (true, "Quantity")] {
            let reply = s.execute(crate::BOM, &json!({"variant":LITE,"grouped":grouped})).unwrap();
            let columns: Vec<String> = serde_json::from_value(reply["columns"].clone()).unwrap();
            let at = |header: &str| columns.iter().position(|column| column == header).unwrap();
            let positions: Vec<usize> = order.iter().chain([&last]).map(|header| at(header)).collect();
            assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{grouped}: {columns:?}");
            let cells: Vec<String> = serde_json::from_value(reply["rows"][0].clone()).unwrap();
            let listed: Vec<String> = order[1..].iter().map(|header| cells[at(header)].clone()).collect();
            assert_eq!(listed, ["0.5%", "2%", "mapping-compatible", "not verified"], "{grouped}");
        }
        let csv = s.execute(crate::EXPORT_BOM, &json!({"variant":LITE,"format":"csv"})).unwrap();
        let contents = csv["file"]["contents"].as_str().unwrap();
        let header = contents.lines().next().unwrap();
        assert!(header.contains(",Description,Tolerance,Required Tolerance,"), "{contents}");
        assert!(header.contains(",Substitution,Electrical suitability,DNP,"), "{contents}");
        assert!(contents.contains(",0.5%,2%,") && contents.contains(",mapping-compatible,not verified,"), "{contents}");

        let base = s.execute(crate::BOM, &json!({})).unwrap();
        let columns: Vec<String> = serde_json::from_value(base["columns"].clone()).unwrap();
        assert!(!columns.iter().any(|column| column == "Substitution" || column == "Electrical suitability"), "{columns:?}");
        let cells: Vec<String> = serde_json::from_value(base["rows"][0].clone()).unwrap();
        let at = |header: &str| columns.iter().position(|column| column == header).unwrap();
        let listed = ["MPN", "Tolerance", "Required Tolerance"].map(|header| cells[at(header)].clone());
        assert_eq!(listed, ["TEST-R100M-0603", "1%", "2%"]);
    }

    /// Another pinned library part with the same package, terminals and pad map is accepted;
    /// explicit overrides take precedence over the substitute's own fields, also when set first.
    #[test]
    fn another_library_part_is_accepted_and_overrides_win() {
        let (mut s, component) = fixture();
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"manufacturer_part_number": "MY-MPN"}}}));
        let other = request(&s, "resistor-alt", None);
        substitute(&mut s, &component, other).unwrap();
        let listed = inspect(&mut s)[0]["substitutions"][0].clone();
        assert_eq!(listed["part"]["id"], "resistor-alt", "{listed}");
        assert_eq!(listed["mapping"], "mapping-compatible");
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, alternative).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["Manufacturer"].as_str(), row["MPN"].as_str()), ("Other Maker", "MY-MPN"), "{row:?}");
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"manufacturer": "Mine"}}}));
        let row = &rows(&mut s)[0];
        assert_eq!((row["Manufacturer"].as_str(), row["MPN"].as_str()), ("Mine", "MY-MPN"), "{row:?}");
        // Clearing the substitution keeps the overrides; the Base part is unchanged throughout.
        substitute(&mut s, &component, Value::Null).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["Manufacturer"].as_str(), row["MPN"].as_str()), ("Mine", "MY-MPN"), "{row:?}");
        assert!(!row.contains_key("Substitution"));
        let base = s.project().unwrap().components().next().unwrap().part.clone().unwrap();
        assert_eq!(base.resolved.definition.id, "resistor");
        assert!(base.manufacturer.is_none());
    }

    /// An override of a custom field the Base part's MPN record supplied (Technology) stays in
    /// the variant's BOM when the substitute does not supply that field, whether the override or
    /// the substitution is set first, and wins over a substitute that does supply it. Without
    /// the override the substitute's library data drops the Base value.
    #[test]
    fn a_library_custom_field_override_survives_a_substitution() {
        let (mut s, component) = placed_with("resistor", Some("test-resistor-100m"));
        let fields = &s.project().unwrap().components().next().unwrap().metadata.fields;
        let technology = fields.iter().find(|(_, field)| field.name == "Technology").map(|(id, _)| id.clone()).unwrap();
        let technology_cell = |s: &mut Session| rows(s)[0].get("Technology").cloned().unwrap_or_default();
        assert_eq!(technology_cell(&mut s), "thick-film");
        let other = request(&s, "resistor-alt", None);
        substitute(&mut s, &component, other.clone()).unwrap();
        assert_eq!(technology_cell(&mut s), "", "the substitute's library data drops Base's value");
        substitute(&mut s, &component, Value::Null).unwrap();
        let overrides = |value: Value| json!({"variant":LITE,"overrides":{component.clone(): {technology.clone(): value}}});
        // Override first, then a substitute without the field.
        apply(&mut s, SET_VARIANT_OVERRIDES, overrides(json!("thin-film")));
        substitute(&mut s, &component, other.clone()).unwrap();
        assert_eq!(technology_cell(&mut s), "thin-film");
        let grouped = s.execute(crate::BOM, &json!({"variant":LITE,"grouped":true})).unwrap();
        assert!(grouped["rows"].to_string().contains("thin-film"), "{grouped}");
        // A substitute that supplies the field (thick-film) does not win over the override.
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, alternative).unwrap();
        assert_eq!(technology_cell(&mut s), "thin-film");
        // Substitution first, then the override.
        substitute(&mut s, &component, Value::Null).unwrap();
        apply(&mut s, SET_VARIANT_OVERRIDES, overrides(Value::Null));
        substitute(&mut s, &component, other).unwrap();
        apply(&mut s, SET_VARIANT_OVERRIDES, overrides(json!("thin-film")));
        assert_eq!(technology_cell(&mut s), "thin-film");
        assert_eq!(inspect(&mut s)[0]["overrides"][0]["fields"][technology.as_str()], "thin-film");
        let base = s.execute(crate::BOM, &json!({})).unwrap();
        assert!(base["rows"].to_string().contains("thick-film"), "Base keeps its value: {base}");
    }

    /// Parts that match the footprint but not the terminal functions, or not the pad map, or
    /// that use another footprint, are refused naming the first mismatch, and the saved project,
    /// with its board geometry and routing, stays byte for byte the same.
    #[test]
    fn incompatible_substitutes_are_refused_without_any_change() {
        let (mut s, component) = fixture();
        route(&mut s);
        let cases = [
            ("resistor-input", "terminal function: terminal 1 is unnamed (passive) in Base but unnamed (input) on the substitute"),
            ("resistor-swapped", "pad: terminal 1 lands on 1 in Base but on 2 on the substitute"),
            ("resistor-wide", "package: the substitute's package 0603 uses footprint parts-demo/resistor-0603-wide"),
        ]
        .map(|(id, expected)| (request(&s, id, None), expected));
        refused(&mut s, &component, &cases);
    }

    /// Terminal functions are names as well as electrical types: a substitute whose terminals
    /// swap their names, with equal types, footprint and pad map, is refused on a routed board
    /// without any change. One with the same names is accepted.
    #[test]
    fn a_substitute_with_swapped_terminal_names_is_refused() {
        let (mut s, component) = placed("resistor-named");
        route(&mut s);
        let swapped = request(&s, "resistor-named-swapped", None);
        refused(&mut s, &component, &[(swapped, "terminal function: terminal 1 is A (passive) in Base but B (passive) on the substitute")]);
        let unnamed = request(&s, "resistor", None);
        refused(&mut s, &component, &[(unnamed, "terminal function: terminal 1 is A (passive) in Base but unnamed (passive) on the substitute")]);
        let named = request(&s, "resistor-named-alt", None);
        substitute(&mut s, &component, named).unwrap();
        assert_eq!(inspect(&mut s)[0]["substitutions"][0]["mapping"], "mapping-compatible");
    }

    /// An alternate function selected on the Base part must exist on the substitute's terminal:
    /// a substitute without it is refused once the function is selected, one that declares it
    /// is accepted.
    #[test]
    fn a_selected_pin_function_must_exist_on_the_substitute() {
        let (mut s, component) = placed("resistor-sense");
        let plain = request(&s, "resistor", None);
        let reply = s
            .execute(
                SET_VARIANT_SUBSTITUTION,
                &json!({"variant":LITE,"component":component,"substitute":plain,"dry_run":true,"expected_revision":s.revision()}),
            )
            .unwrap();
        assert_eq!(reply["dry_run"], true, "without a selected function the primary functions match");
        apply(&mut s, crate::pin_functions::SET, json!({"target":{"part":component,"terminal":"1"},"function":"SENSE"}));
        refused(
            &mut s,
            &component,
            &[(plain, "terminal function: terminal 1 uses the selected function SENSE (input) in Base, which the substitute does not declare")],
        );
        let declaring = request(&s, "resistor-sense-alt", None);
        substitute(&mut s, &component, declaring).unwrap();
        assert_eq!(inspect(&mut s)[0]["substitutions"][0]["mapping"], "mapping-compatible");
    }

    /// A value override is checked with the same typed check as a Base edit of the part and is
    /// refused with the same error; a valid one is stored in its canonical form.
    #[test]
    fn typed_value_overrides_are_checked_like_a_base_edit() {
        let (mut s, component) = fixture();
        let mut refused = 0;
        for value in ["10 F", "abc", "1 kOhm"] {
            let revision = s.revision();
            let base =
                s.execute("part.set_fields", &json!({"edits":[{"component":component,"value":value}],"dry_run":true,"expected_revision":revision}));
            let variant = try_apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"value": value}}}));
            match (base, variant) {
                (Err(base), Err(variant)) => {
                    refused += 1;
                    assert_eq!(variant, base, "{value}");
                }
                (Ok(_), Ok(_)) => {}
                (base, variant) => panic!("{value}: Base edit {base:?}, variant override {variant:?}"),
            }
        }
        assert_eq!(refused, 2);
        let stored = inspect(&mut s)[0]["overrides"][0]["fields"]["value"].as_str().unwrap().to_owned();
        // Stored canonical, listed in the BOM in its displayed form, as a Base value would be.
        assert_eq!(stored, "1000 Ohm");
        assert_eq!(rows(&mut s)[0]["Value"], "1 kΩ");
        assert!(s.project().unwrap().components().all(|part| part.value() != stored), "Base keeps its value");
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): null}}));
    }

    /// The matrix lists a typed value override in the display form of its Value column and the
    /// build's BOM, not in its stored form (#1965), also when only the substitute takes it.
    #[test]
    fn the_matrix_shows_a_typed_value_override_in_display_form() {
        let note = |s: &mut Session, component: &str| {
            apply(s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component: {"value": "4.7 kOhm"}}}));
            assert_eq!(inspect(s)[0]["overrides"][0]["fields"]["value"], "4700 Ohm");
            assert_eq!(rows(s)[0]["Value"], "4.7 kΩ");
            s.project().unwrap().variant_matrix().rows[0].1[3].clone()
        };
        let (mut s, component) = fixture();
        assert_eq!(note(&mut s, &component), "Fitted (Base); Value=4.7 kΩ");
        let csv = s.execute(crate::EXPORT_VARIANT_MATRIX, &json!({})).unwrap()["file"]["contents"].clone();
        assert!(csv.as_str().unwrap().contains("Fitted (Base); Value=4.7 kΩ\r\n"), "{csv}");

        let (mut s, component) = placed("resistor-fixed");
        let generic = request(&s, "resistor", None);
        substitute(&mut s, &component, generic).unwrap();
        let cell = note(&mut s, &component);
        assert!(cell.starts_with("Fitted (Base); Value=4.7 kΩ; Substitute: "), "{cell}");
    }

    /// A project whose variant holds field overrides (a typed value and a component field) and
    /// a substitution by another pinned library part saves natively: the variant document lists
    /// both, and the substitute's part record is stored with the project. The folder documents
    /// and the packed archive reopen in a session without the source library to the same
    /// variant, mapping verdict, BOM rows and assembly export; an unchanged save keeps every
    /// byte. A project missing the substitute's part record is refused, naming it.
    #[test]
    fn overrides_and_a_pinned_substitution_save_and_reopen_without_the_source_library() {
        let (mut s, component) = fixture();
        route(&mut s);
        apply(
            &mut s,
            SET_VARIANT_OVERRIDES,
            json!({"variant":LITE,"overrides":{component.clone(): {"value": "1 kOhm", "description": "Lite build"}}}),
        );
        let other = request(&s, "resistor-alt", None);
        substitute(&mut s, &component, other).unwrap();
        let listed = inspect(&mut s);
        assert_eq!(listed[0]["substitutions"][0]["part"]["id"], "resistor-alt", "{listed}");
        assert_eq!(listed[0]["substitutions"][0]["mapping"], "mapping-compatible");
        let bom = rows(&mut s);
        assert_eq!((bom[0]["Value"].as_str(), bom[0]["Description"].as_str()), ("1 kΩ", "Lite build"), "{bom:?}");
        let assembly = export(&mut s, json!(LITE)).unwrap();

        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let path = format!("variants/{LITE}.json");
        let document = String::from_utf8(saved[&path].clone()).unwrap();
        assert!(document.contains("\"pcbcraft-variant/2\"") && document.contains("\"resistor-alt\""), "{document}");
        assert!(document.contains("\"description\":\"Lite build\""), "{document}");
        let record = "library/parts/parts-demo/resistor-alt.r1.json";
        assert!(saved.contains_key(record), "{:?}", saved.keys().collect::<Vec<_>>());

        let packed = encode_packed(s.snapshot().unwrap()).unwrap();
        for project in [decode_documents(&saved).unwrap(), decode_packed(&packed).unwrap().project] {
            let mut reopened = Session::default();
            let reference = Reference { library: "parts-demo".into(), id: "resistor-alt".into(), revision: 1 };
            assert!(reopened.libraries.resolve_part(&reference).is_err(), "the source library is not loaded");
            reopened.open_snapshot(project);
            assert_eq!(inspect(&mut reopened), listed);
            assert_eq!(rows(&mut reopened), bom);
            assert_eq!(export(&mut reopened, json!(LITE)).unwrap()["files"], assembly["files"]);
            assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved, "an unchanged save keeps every byte");
        }

        let mut missing = saved.clone();
        missing.remove(record);
        let error = decode_documents(&missing).unwrap_err();
        assert!(error.contains(&path) && error.contains(record), "{error}");

        // Clearing the substitution and the overrides drops the substitute's record from the save.
        substitute(&mut s, &component, Value::Null).unwrap();
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): null}}));
        let cleared = encode_documents(s.snapshot().unwrap()).unwrap();
        assert!(!cleared.contains_key(record) && String::from_utf8_lossy(&cleared[&path]).contains("\"pcbcraft-variant/1\""));
    }

    /// A value override checked against a substitute is checked again against the Base part
    /// when the substitution is cleared: a value the Base part refuses (its resistance is fixed
    /// by the library part) refuses the clear, also as a dry run, naming the override, and
    /// nothing changes. Once the override fits Base or is cleared, the substitution clears.
    #[test]
    fn clearing_a_substitution_checks_the_value_override_against_base() {
        let (mut s, component) = placed("resistor-fixed");
        let revision = s.revision();
        let edit = json!({"edits":[{"component":component,"value":"4.7 kOhm"}],"dry_run":true,"expected_revision":revision});
        let base = s.execute("part.set_fields", &edit).unwrap_err().to_string();
        assert!(base.contains("fixed by the reusable part"), "{base}");
        let generic = request(&s, "resistor", None);
        substitute(&mut s, &component, generic).unwrap();
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"value": "4.7 kOhm"}}}));
        let stored = inspect(&mut s)[0]["overrides"][0]["fields"]["value"].as_str().unwrap().to_owned();
        assert_eq!(rows(&mut s).len(), 1, "the variant exports with the substitute");
        let revision = s.revision();
        let steps = s.undo.len();
        let listed = inspect(&mut s);
        let error = substitute(&mut s, &component, Value::Null).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
        let message = error.to_string();
        assert!(
            message.contains(&format!("value override {stored:?}"))
                && message.contains("fixed by the reusable part")
                && message.contains(SET_VARIANT_OVERRIDES)
                && message.contains("unchanged"),
            "{message}"
        );
        let dry = json!({"variant":LITE,"component":component,"substitute":null,"dry_run":true,"expected_revision":revision});
        assert_eq!(s.execute(SET_VARIANT_SUBSTITUTION, &dry).unwrap_err().to_string(), message);
        assert_eq!((s.revision(), s.undo.len()), (revision, steps));
        assert_eq!(inspect(&mut s), listed);
        // An override Base takes lets the substitution clear.
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"value": "0.1 Ohm"}}}));
        substitute(&mut s, &component, Value::Null).unwrap();
        assert_eq!(inspect(&mut s)[0]["substitutions"], json!([]));
        assert_eq!(rows(&mut s).len(), 1);
    }

    /// A stored value override the effective part no longer takes (here: the substitution it
    /// was checked against is gone without the clear's check, as when Base's library data
    /// changes) refuses the variant's BOM, BOM export and assembly export, naming the override,
    /// instead of listing a value a Base edit refuses. Base still exports.
    #[test]
    fn an_override_the_part_no_longer_takes_refuses_the_export() {
        let (mut s, component) = placed("resistor-fixed");
        let generic = request(&s, "resistor", None);
        substitute(&mut s, &component, generic).unwrap();
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"value": "4.7 kOhm"}}}));
        let mut project = s.project().unwrap().clone();
        std::sync::Arc::make_mut(&mut project.assembly_variants)[0].substitutions.clear();
        s.change(project).unwrap();
        let refusals = [
            s.execute(crate::BOM, &json!({"variant":LITE})).unwrap_err(),
            s.execute(crate::EXPORT_BOM, &json!({"variant":LITE,"format":"csv"})).unwrap_err(),
            export(&mut s, json!(LITE)).unwrap_err(),
        ];
        for error in refusals {
            assert!(matches!(error, CommandError::Unavailable(_)), "{error:?}");
            let message = error.to_string();
            assert!(
                message.contains("overrides the value of R")
                    && message.contains("fixed by the reusable part")
                    && message.contains(SET_VARIANT_OVERRIDES),
                "{message}"
            );
        }
        assert!(s.execute(crate::BOM, &json!({})).is_ok());
        // The matrix, which the Variants table still draws, shows such an override as stored.
        assert_eq!(s.project().unwrap().variant_matrix().rows[0].1[3], "Fitted (Base); Value=4700 Ohm");
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"value": null}}}));
        assert_eq!(rows(&mut s).len(), 1);
    }

    /// Set Base component fields of `component` with part.set_fields (null removes one).
    fn set_base_fields(s: &mut Session, component: &str, fields: Value) {
        apply(s, "part.set_fields", json!({"edits":[{"component":component,"fields":fields}]}));
    }

    /// The first custom field identity a substitute gets: a Base field already holding it keeps
    /// its value, and the substitute's new field (Technology) takes the next free identity.
    #[test]
    fn a_substitute_never_takes_the_identity_of_a_base_field() {
        let (mut s, component) = fixture();
        let first = "5b5b0000-0000-4000-8000-000000000001";
        set_base_fields(&mut s, &component, json!({first: {"name":"Supplier SKU","value":"SKU-1"}}));
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, alternative).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!(row["Supplier SKU"], "SKU-1", "{row:?}");
        assert_eq!(row["Technology"], "thick-film", "{row:?}");
        let variant = &s.project().unwrap().assembly_variants[0];
        let part = s.project().unwrap().components().next().unwrap();
        let effective = variant.effective(part).unwrap();
        assert_eq!(effective.metadata.fields[first].name, "Supplier SKU");
        assert!(effective.metadata.fields.values().any(|field| field.name == "Technology"));
        // An override keyed to the Base field writes into the Base field only.
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {first: "SKU-LITE"}}}));
        let row = &rows(&mut s)[0];
        assert_eq!((row["Supplier SKU"].as_str(), row["Technology"].as_str()), ("SKU-LITE", "thick-film"), "{row:?}");
    }

    /// Base alternates are approved for the Base part only: a variant row without a choice for
    /// the part keeps them, a substituted row lists none, and Base still lists them.
    #[test]
    fn a_substituted_row_lists_no_base_alternates() {
        let (mut s, component) = placed_with("resistor", Some("test-resistor-100m"));
        let alternate = json!({"manufacturer":"Vishay","mpn":"CRCW060310R0FKEA"});
        apply(&mut s, "part.set_fields", json!({"edits":[{"component":component,"alternates":[alternate]}]}));
        assert_eq!(rows(&mut s)[0]["Alternate 1 MPN"], "CRCW060310R0FKEA");
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, alternative).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!(row["MPN"], "OTHER-R100M-0603", "{row:?}");
        assert!(!row.contains_key("Alternate 1 MPN"), "{row:?}");
        let base = s.execute(crate::BOM, &json!({})).unwrap();
        assert!(base["rows"].to_string().contains("CRCW060310R0FKEA"), "{base}");
    }

    /// The mass typed on the Base part is not the substitute's. The variant gives its own.
    #[test]
    fn a_substitute_needs_its_own_mass() {
        const MASS: &str = "00000000-0000-4000-8000-00000000a551";
        let (mut s, component) = fixture();
        let symbol = s.project().unwrap().symbols()[0].id();
        metadata(&mut s, &symbol, json!({MASS:{"name":"Mass","value":"2 mg"}}), &[]);
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, alternative).unwrap();
        let mut part = |variant: Value| s.execute(crate::board::mass::BOARD_MASS, &json!({"variant":variant})).unwrap()["mass"]["parts"][0].clone();
        assert_eq!(part(Value::Null)["mass_mg"]["value"], 2.);
        assert_eq!(part(json!(LITE))["mass_mg"]["unavailable"], "The variant substitutes this part. Override its Mass field.");
        set_overrides(&mut s, LITE, json!({component:{MASS:"3 mg"}}));
        let reply = s.execute(crate::board::mass::BOARD_MASS, &json!({"variant":LITE})).unwrap();
        assert_eq!(reply["mass"]["parts"][0]["mass_mg"]["value"], 3.);
    }

    /// A Mass the substitute's library alone supplies cannot be overridden, because a variant
    /// overrides only fields Base has: the reason says to add one to Base, and once Base has it
    /// the override counts.
    #[test]
    fn a_library_mass_on_a_substitute_asks_for_a_base_field() {
        const MASS: &str = "00000000-0000-4000-8000-00000000a552";
        let (mut s, component) = fixture();
        let weighed = request(&s, "resistor-weighed", Some("test-resistor-weighed"));
        substitute(&mut s, &component, weighed).unwrap();
        let part = |s: &mut Session| s.execute(crate::board::mass::BOARD_MASS, &json!({"variant":LITE})).unwrap()["mass"]["parts"][0].clone();
        assert_eq!(
            part(&mut s)["mass_mg"]["unavailable"],
            "The variant substitutes this part. Add a Mass field to the Base part, then override it in the variant."
        );
        set_base_fields(&mut s, &component, json!({MASS: {"name":"Mass","value":"2 mg"}}));
        assert_eq!(part(&mut s)["mass_mg"]["unavailable"], "The variant substitutes this part. Override its Mass field.");
        set_overrides(&mut s, LITE, json!({component:{MASS:"5 mg"}}));
        assert_eq!(part(&mut s)["mass_mg"]["value"], 5.);
    }

    /// A substituted row orders the substitute: its manufacturer and MPN replace Base's, even
    /// when Base's MPN text was edited, and a substitute without a manufacturer record lists
    /// none. Base keeps its edited MPN; explicit overrides still win.
    #[test]
    fn a_substituted_row_lists_the_substitutes_manufacturer_and_mpn() {
        let (mut s, component) = placed_with("resistor", Some("test-resistor-100m"));
        let fields = s.project().unwrap().components().next().unwrap().metadata.fields.clone();
        let name = fields["manufacturer_part_number"].name.clone();
        set_base_fields(&mut s, &component, json!({"manufacturer_part_number": {"name":name,"value":"A-ALIAS"}}));
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, alternative).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["Manufacturer"].as_str(), row["MPN"].as_str()), ("Other Maker", "OTHER-R100M-0603"), "{row:?}");
        let other = request(&s, "resistor-alt", None);
        substitute(&mut s, &component, other).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["Manufacturer"].as_str(), row["MPN"].as_str()), ("", ""), "{row:?}");
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"manufacturer_part_number": "MY-MPN"}}}));
        assert_eq!(rows(&mut s)[0]["MPN"], "MY-MPN");
        let base = s.execute(crate::BOM, &json!({})).unwrap();
        assert!(base["rows"].to_string().contains("A-ALIAS"), "Base keeps its edited MPN: {base}");
    }

    /// An override whose custom field was removed from Base is listed in `missing_fields` and
    /// refuses the variant's exports, naming the field, until it is cleared with null.
    #[test]
    fn an_override_of_a_removed_field_refuses_the_export_until_cleared() {
        let (mut s, component) = fixture();
        let sku = "aaaaaaaa-0000-4000-8000-000000000001";
        set_base_fields(&mut s, &component, json!({sku: {"name":"Supplier SKU","value":"SKU-1"}}));
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {sku: "SKU-LITE"}}}));
        assert_eq!(inspect(&mut s)[0]["overrides"][0]["missing_fields"], json!([]));
        assert_eq!(rows(&mut s)[0]["Supplier SKU"], "SKU-LITE");
        let csv = s.execute(crate::EXPORT_VARIANT_MATRIX, &json!({})).unwrap();
        let text = csv["file"]["contents"].as_str().unwrap();
        assert!(text.contains("Supplier SKU=SKU-LITE") && !text.contains(sku), "{text}");
        set_base_fields(&mut s, &component, json!({sku: null}));
        let listed = inspect(&mut s)[0]["overrides"][0].clone();
        assert_eq!(listed["missing_fields"], json!([sku]), "{listed}");
        assert!(s.execute(crate::EXPORT_VARIANT_MATRIX, &json!({})).is_err());
        assert_eq!(listed["fields"][sku], "SKU-LITE", "{listed}");
        let refusals = [
            s.execute(crate::BOM, &json!({"variant":LITE})).unwrap_err(),
            s.execute(crate::EXPORT_BOM, &json!({"variant":LITE,"format":"csv"})).unwrap_err(),
            export(&mut s, json!(LITE)).unwrap_err(),
        ];
        for error in refusals {
            assert!(matches!(error, CommandError::Unavailable(_)), "{error:?}");
            let message = error.to_string();
            assert!(message.contains("no longer has") && message.contains(sku) && message.contains(SET_VARIANT_OVERRIDES), "{message}");
        }
        assert!(s.execute(crate::BOM, &json!({})).is_ok(), "Base still exports");
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {sku: null}}}));
        assert_eq!(inspect(&mut s)[0]["overrides"], json!([]));
        assert!(!rows(&mut s)[0].contains_key("Supplier SKU"));
    }

    /// The part a variant lists keeps the 64 component field limit of a Base edit: a
    /// substitution that would take it past 64 with a stored override is refused without any
    /// change, as is an override that would do so with a stored substitution.
    #[test]
    fn substitutions_and_overrides_keep_the_component_field_limit() {
        let (mut s, component) = fixture();
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        let count = |s: &Session| {
            let part = s.project().unwrap().components().next().unwrap();
            (part.metadata.fields.len(), s.project().unwrap().assembly_variants[0].effective(part).unwrap().metadata.fields.len())
        };
        substitute(&mut s, &component, alternative.clone()).unwrap();
        let (base, merged) = count(&s);
        substitute(&mut s, &component, Value::Null).unwrap();
        let added = merged - base;
        assert!(added >= 2, "the substitute adds its manufacturer and MPN: {base} -> {merged}");
        assert!(!s.project().unwrap().components().next().unwrap().metadata.fields.contains_key("description"));
        // Fill Base so that Base with the substitute holds exactly 64 fields.
        let extra: serde_json::Map<String, Value> = (0..64 - added - base)
            .map(|n| (format!("aaaaaaaa-0000-4000-8000-{:012x}", n + 1), json!({"name":format!("Field {n}"),"value":"x"})))
            .collect();
        set_base_fields(&mut s, &component, Value::Object(extra));
        assert_eq!(count(&s).0 + added, 64);
        let description = json!({"variant":LITE,"overrides":{component.clone(): {"description": "Lite build"}}});
        apply(&mut s, SET_VARIANT_OVERRIDES, description.clone());
        let revision = s.revision();
        let listed = inspect(&mut s);
        let error = substitute(&mut s, &component, alternative.clone()).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
        assert!(error.to_string().contains("at most 64"), "{error}");
        assert_eq!((s.revision(), inspect(&mut s)), (revision, listed));
        // Without the override the substitution fits; the override is then refused.
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): null}}));
        substitute(&mut s, &component, alternative).unwrap();
        assert_eq!(count(&s).1, 64);
        let revision = s.revision();
        let error = try_apply(&mut s, SET_VARIANT_OVERRIDES, description).unwrap_err();
        assert!(error.to_string().contains("at most 64"), "{error}");
        assert_eq!(s.revision(), revision);
        assert_eq!(inspect(&mut s)[0]["overrides"], json!([]));
    }

    /// Clearing a substitution is refused without any change when Base with the variant's
    /// stored overrides would hold more than 64 component fields.
    #[test]
    fn clearing_a_substitution_keeps_the_component_field_limit() {
        let (mut s, component) = placed_with("resistor", Some("test-resistor-100m"));
        let without = request(&s, "resistor", None);
        substitute(&mut s, &component, without).unwrap();
        let count = |s: &Session| {
            let part = s.project().unwrap().components().next().unwrap();
            (part.metadata.fields.len(), s.project().unwrap().assembly_variants[0].effective(part).unwrap().metadata.fields.len())
        };
        let (base, listed) = count(&s);
        assert!(listed < base, "the substitute without a record drops Base's manufacturer and MPN: {base} -> {listed}");
        assert!(!s.project().unwrap().components().next().unwrap().metadata.fields.contains_key("description"));
        // Fill Base to exactly 64 fields; the substituted part then holds fewer.
        let extra: serde_json::Map<String, Value> =
            (0..64 - base).map(|n| (format!("aaaaaaaa-0000-4000-8000-{:012x}", n + 1), json!({"name":format!("Field {n}"),"value":"x"}))).collect();
        set_base_fields(&mut s, &component, Value::Object(extra));
        assert_eq!(count(&s).0, 64);
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"description": "Lite build"}}}));
        assert!(count(&s).1 <= 64);
        let revision = s.revision();
        let listed = inspect(&mut s);
        let error = substitute(&mut s, &component, Value::Null).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
        assert!(error.to_string().contains("at most 64") && error.to_string().contains(SET_VARIANT_OVERRIDES), "{error}");
        assert_eq!((s.revision(), inspect(&mut s)), (revision, listed));
        // Without the override the substitution clears.
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): null}}));
        substitute(&mut s, &component, Value::Null).unwrap();
        assert_eq!(inspect(&mut s)[0]["substitutions"], json!([]));
    }

    /// A substitute whose own library field (Technology) the part cannot also hold under the
    /// 64-field limit is refused, also as a dry run, without any change, rather than listed
    /// without that field; a Base edit that later leaves no room for it refuses the variant's
    /// exports, naming the field.
    #[test]
    fn a_substitute_field_past_the_field_limit_is_never_dropped() {
        let (mut s, component) = fixture();
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        let count = |s: &Session| s.project().unwrap().components().next().unwrap().metadata.fields.len();
        let base = count(&s);
        substitute(&mut s, &component, alternative.clone()).unwrap();
        let part = s.project().unwrap().components().next().unwrap();
        let effective = s.project().unwrap().assembly_variants[0].effective(part).unwrap();
        assert!(effective.metadata.fields.values().any(|field| field.name == "Technology"), "{:?}", effective.metadata.fields);
        let added = effective.metadata.fields.len() - base;
        substitute(&mut s, &component, Value::Null).unwrap();
        // Fill Base so the substitute's standard fields reach 64 and Technology would be the 65th.
        let extra: serde_json::Map<String, Value> = (0..65 - added - base)
            .map(|n| (format!("aaaaaaaa-0000-4000-8000-{:012x}", n + 1), json!({"name":format!("Field {n}"),"value":"x"})))
            .collect();
        set_base_fields(&mut s, &component, Value::Object(extra));
        assert_eq!(count(&s) + added, 65);
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();
        let error = substitute(&mut s, &component, alternative.clone()).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
        let message = error.to_string();
        assert!(message.contains("Technology") && message.contains("at most 64") && message.contains("unchanged"), "{message}");
        let dry = json!({"variant":LITE,"component":component,"substitute":alternative,"dry_run":true,"expected_revision":revision});
        assert_eq!(s.execute(SET_VARIANT_SUBSTITUTION, &dry).unwrap_err().to_string(), message);
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        assert_eq!(inspect(&mut s)[0]["substitutions"], json!([]));
        // With room for every field the substitution is accepted; a Base field added later
        // refuses the exports instead of listing the substitute without Technology.
        set_base_fields(&mut s, &component, json!({"aaaaaaaa-0000-4000-8000-000000000001": null}));
        substitute(&mut s, &component, alternative).unwrap();
        assert_eq!(rows(&mut s)[0]["Technology"], "thick-film");
        set_base_fields(&mut s, &component, json!({"aaaaaaaa-0000-4000-8000-0000000000ff": {"name":"Late","value":"x"}}));
        let refusals = [
            s.execute(crate::BOM, &json!({"variant":LITE})).unwrap_err(),
            s.execute(crate::EXPORT_BOM, &json!({"variant":LITE,"format":"csv"})).unwrap_err(),
            export(&mut s, json!(LITE)).unwrap_err(),
        ];
        for error in refusals {
            assert!(matches!(error, CommandError::Unavailable(_)), "{error:?}");
            let message = error.to_string();
            assert!(message.contains("Technology") && message.contains(SET_VARIANT_SUBSTITUTION), "{message}");
        }
        assert!(s.execute(crate::BOM, &json!({})).is_ok(), "Base still exports");
    }

    /// A Base part at the 64-field limit with a typed Manufacturer and no Description takes a
    /// substitute that names no manufacturer record but has a library Description: the
    /// Manufacturer the substitute drops makes room for it.
    #[test]
    fn a_dropped_manufacturer_makes_room_for_a_substitute_field() {
        let (mut s, component) = fixture();
        set_base_fields(&mut s, &component, json!({"manufacturer":{"name":"Manufacturer","value":"Hand typed"}}));
        let count = |s: &Session| s.project().unwrap().components().next().unwrap().metadata.fields.len();
        let extra: serde_json::Map<String, Value> = (0..64 - count(&s))
            .map(|n| (format!("aaaaaaaa-0000-4000-8000-{:012x}", n + 1), json!({"name":format!("Field {n}"),"value":"x"})))
            .collect();
        set_base_fields(&mut s, &component, Value::Object(extra));
        assert_eq!(count(&s), 64);
        assert!(!s.project().unwrap().components().next().unwrap().metadata.fields.contains_key("description"));
        let described = request(&s, "resistor-described", None);
        substitute(&mut s, &component, described).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!(row["Description"], "Described resistor", "{row:?}");
        assert_eq!(row.get("Manufacturer").map_or("", String::as_str), "", "{row:?}");
    }

    /// A substitute whose footprint has the pinned library, ID and revision but other content
    /// (a moved pad) is not mapping-compatible; the pinned content itself is.
    #[test]
    fn a_footprint_with_the_pinned_key_but_other_content_is_refused() {
        use crate::board::assembly::variants::mismatch;
        let (s, _) = fixture();
        let project = s.project().unwrap();
        let part = project.components().next().unwrap();
        let assignments = project.effective_package_assignments();
        let mut changed = part.part.clone().unwrap();
        assert_eq!(mismatch(project, &assignments, part, &changed), None);
        let package = changed.package.clone().unwrap();
        let resolved = std::sync::Arc::make_mut(&mut changed.resolved);
        let footprint = std::sync::Arc::make_mut(resolved.footprints.get_mut(&package).unwrap());
        footprint.pads[0].center.x_nm += 100_000;
        let reason = mismatch(project, &assignments, part, &changed).unwrap();
        assert!(reason.starts_with("package:") && reason.contains("differs in content"), "{reason}");
    }

    /// On a board with an accepted update baseline, a part placed after it (which Update PCB has
    /// not added to the board yet) is checked against its current package and takes a
    /// substitute; a part the baseline holds is checked against its accepted package and is
    /// refused while another package choice waits for Update PCB.
    #[test]
    fn a_part_added_after_the_baseline_is_checked_against_its_current_package() {
        use crate::board::assembly::variants::mismatch;
        let (mut s, first) = fixture();
        apply(&mut s, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
        let mut params = request(&s, "resistor", None);
        params["x_nm"] = json!(10_000_000);
        params["y_nm"] = json!(0);
        apply(&mut s, crate::part_instances::PLACE_PART, params);
        let project = s.project().unwrap();
        let added = project.symbols.last().unwrap().component;
        let baseline = project.board.baseline.clone().unwrap();
        assert!(!baseline.components.contains_key(&added) && project.component_is_board_eligible(added));
        assert!(project.effective_package_assignments().contains_key(&added));
        let added = format!("component-{added}");
        let other = request(&s, "resistor-alt", None);
        substitute(&mut s, &added, other.clone()).unwrap();
        substitute(&mut s, &first, other.clone()).unwrap();
        let listed = inspect(&mut s)[0]["substitutions"].clone();
        assert_eq!(listed.as_array().unwrap().len(), 2, "{listed}");
        assert!(listed.as_array().unwrap().iter().all(|entry| entry["mapping"] == "mapping-compatible"), "{listed}");
        // A pending package choice of the part the baseline holds is still refused.
        let project = s.project().unwrap();
        let part = project.components().find(|part| part.id() == first).unwrap();
        let mut assignments = project.effective_package_assignments();
        let pending = assignments.get_mut(&part.ordinal).unwrap();
        pending.mapping = pending.mapping.keys().map(|terminal| (terminal.clone(), "9".into())).collect();
        let reason = mismatch(project, &assignments, part, &part.part.clone().unwrap()).unwrap();
        assert!(reason.contains("has a package change that Update PCB has not accepted yet"), "{reason}");
    }

    /// A request that only clears overrides is applied while the part's substitute no longer
    /// fits it: the named override goes and the others stay, while setting a value is still
    /// refused and the exports stay refused until the substitute fits again.
    #[test]
    fn an_override_clears_while_the_substitute_does_not_fit() {
        let (mut s, component) = fixture();
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        let count = |s: &Session| s.project().unwrap().components().next().unwrap().metadata.fields.len();
        let base = count(&s);
        substitute(&mut s, &component, alternative).unwrap();
        let part = s.project().unwrap().components().next().unwrap();
        let added = s.project().unwrap().assembly_variants[0].effective(part).unwrap().metadata.fields.len() - base;
        let id = |n: usize| format!("aaaaaaaa-0000-4000-8000-{n:012x}");
        let extra: serde_json::Map<String, Value> =
            (0..64 - added - base).map(|n| (id(n + 1), json!({"name":format!("Field {n}"),"value":"x"}))).collect();
        set_base_fields(&mut s, &component, Value::Object(extra));
        assert_eq!(count(&s) + added, 64);
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {id(2): "y", id(3): "z"}}}));
        // Base drops the overridden field 2 and gains two, so the substitute no longer fits.
        set_base_fields(&mut s, &component, json!({id(2): null, id(0xfe): {"name":"Late 1","value":"x"}, id(0xff): {"name":"Late 2","value":"x"}}));
        assert_eq!(inspect(&mut s)[0]["overrides"][0]["missing_fields"], json!([id(2)]));
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {id(2): null}}}));
        assert_eq!(inspect(&mut s)[0]["overrides"][0]["fields"], json!({id(3): "z"}));
        let error = s.execute(crate::BOM, &json!({"variant":LITE})).unwrap_err();
        assert!(matches!(error, CommandError::Unavailable(_)) && error.to_string().contains("Technology"), "{error:?}");
        let revision = s.revision();
        let set = json!({"variant":LITE,"overrides":{component.clone(): {id(3): "w"}}});
        assert!(try_apply(&mut s, SET_VARIANT_OVERRIDES, set).is_err());
        assert_eq!(s.revision(), revision);
        assert_eq!(inspect(&mut s)[0]["overrides"][0]["fields"], json!({id(3): "z"}));
    }

    /// Selecting the Base part itself (the same library part and manufacturer record) is
    /// refused without any change; another record of the same part, or none where Base has
    /// one, is accepted.
    #[test]
    fn the_base_part_itself_is_not_a_substitute() {
        let (mut s, component) = fixture();
        let revision = s.revision();
        let itself = request(&s, "resistor", None);
        let error = substitute(&mut s, &component, itself).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)) && error.to_string().contains("the Base part itself"), "{error:?}");
        assert_eq!(s.revision(), revision);
        assert_eq!(inspect(&mut s)[0]["substitutions"], json!([]));
        assert!(encode_documents(s.snapshot().unwrap()).is_ok(), "nothing blocks Save");
        let (mut s, component) = placed_with("resistor", Some("test-resistor-100m"));
        let itself = request(&s, "resistor", Some("test-resistor-100m"));
        assert!(substitute(&mut s, &component, itself).unwrap_err().to_string().contains("the Base part itself"));
        let alternative = request(&s, "resistor", Some("test-resistor-alt"));
        substitute(&mut s, &component, alternative).unwrap();
        let without = request(&s, "resistor", None);
        substitute(&mut s, &component, without).unwrap();
        assert_eq!(inspect(&mut s)[0]["substitutions"][0]["mapping"], "mapping-compatible");
    }

    /// A named manufacturer record needs its digest: a request without it is refused as a
    /// missing digest, not as a changed record. The discovery schema says so.
    #[test]
    fn a_manufacturer_record_needs_its_digest() {
        let (mut s, component) = fixture();
        let mut alternative = request(&s, "resistor", Some("test-resistor-alt"));
        alternative.as_object_mut().unwrap().remove("manufacturer_digest");
        let revision = s.revision();
        let error = substitute(&mut s, &component, alternative).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
        assert!(error.to_string().contains("manufacturer_digest") && !error.to_string().contains("changed"), "{error}");
        assert_eq!(s.revision(), revision);
        let schema = crate::command(SET_VARIANT_SUBSTITUTION).unwrap().to_json().to_string();
        assert!(schema.contains(r#""then":{"required":["manufacturer_digest"]}"#), "{schema}");
    }

    /// An explicit value override takes the listed part's typed check even when it equals the
    /// text the part already holds: Base's unchanged-text shortcut still accepts it as a Base
    /// edit, but neither the override nor a substitution under it lists unparsed text.
    #[test]
    fn a_value_override_equal_to_the_inherited_text_is_still_typed() {
        let (mut s, component) = fixture();
        let mut project = s.project().unwrap().clone();
        let ordinal = project.components.keys().next().copied().unwrap();
        std::sync::Arc::make_mut(&mut project.components).get_mut(&ordinal).unwrap().value = "abc".into();
        s.change(project).unwrap();
        let base = json!({"edits":[{"component":component,"value":"abc"}],"dry_run":true,"expected_revision":s.revision()});
        assert!(s.execute("part.set_fields", &base).is_ok(), "the Base shortcut keeps unchanged text");
        let fresh = json!({"edits":[{"component":component,"value":"xyz"}],"dry_run":true,"expected_revision":s.revision()});
        let typed = s.execute("part.set_fields", &fresh).unwrap_err().to_string().replace("xyz", "abc");
        let revision = s.revision();
        let error = try_apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"value": "abc"}}})).unwrap_err();
        assert_eq!(error.to_string(), typed);
        assert_eq!(s.revision(), revision);
        // Substitution first: the override is checked against the substitute's quantity.
        let other = request(&s, "resistor-alt", None);
        substitute(&mut s, &component, other).unwrap();
        let error = try_apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"value": "abc"}}})).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
        assert_eq!(inspect(&mut s)[0]["overrides"], json!([]));
    }

    /// A project saved before negative resistances were refused, with a negative value override in
    /// one variant, still opens and saves unchanged. Base and the other
    /// variant export; the affected variant, and the matrix of all variants, are refused naming the
    /// variant and the part. Correcting or clearing the override brings them back.
    #[test]
    fn a_saved_negative_override_opens_blocks_only_its_variant_and_can_be_corrected() {
        let (mut s, component) = fixture();
        create(&mut s, FULL, "Full");
        apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): {"value": "1 kOhm"}}}));
        let reference = s.project().unwrap().components().next().unwrap().reference();
        let mut saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let path = format!("variants/{LITE}.json");
        let document = String::from_utf8(saved[&path].clone()).unwrap();
        assert_eq!(document.matches("\"1000 Ohm\"").count(), 1, "{document}");
        saved.insert(path, document.replace("\"1000 Ohm\"", "\"-1000 Ohm\"").into_bytes());

        let opened = decode_documents(&saved).unwrap();
        assert_eq!(encode_documents(opened.clone()).unwrap(), saved, "an unchanged save keeps every byte");
        for corrected in [json!({"value": "1 kOhm"}), Value::Null] {
            let mut s = Session::default();
            s.open_snapshot(opened.clone());
            assert_eq!(inspect(&mut s)[0]["overrides"][0]["fields"]["value"], "-1000 Ohm");
            for build in [Value::Null, json!(FULL)] {
                s.execute(crate::EXPORT_BOM, &json!({"variant":build,"format":"csv"})).unwrap();
                export(&mut s, build).unwrap();
            }
            let refusals = [
                s.execute(crate::BOM, &json!({"variant":LITE})).unwrap_err(),
                s.execute(crate::EXPORT_BOM, &json!({"variant":LITE,"format":"csv"})).unwrap_err(),
                export(&mut s, json!(LITE)).unwrap_err(),
                s.execute(crate::EXPORT_VARIANT_MATRIX, &json!({})).unwrap_err(),
            ];
            for refusal in refusals {
                let refusal = refusal.to_string();
                for part in ["Variant Lite", reference, &component, "-1000 Ohm", "cannot be negative", SET_VARIANT_OVERRIDES] {
                    assert!(refusal.contains(part), "{part}: {refusal}");
                }
            }
            apply(&mut s, SET_VARIANT_OVERRIDES, json!({"variant":LITE,"overrides":{component.clone(): corrected}}));
            assert_eq!(rows(&mut s).len(), 1);
            export(&mut s, json!(LITE)).unwrap();
            s.execute(crate::EXPORT_VARIANT_MATRIX, &json!({})).unwrap();
        }
    }

    /// A negative Base value saved by an earlier version opens, exports and saves unchanged, and
    /// can be corrected.
    #[test]
    fn a_saved_negative_base_value_opens_and_can_be_corrected() {
        let (mut s, component) = fixture();
        let edit = |s: &mut Session, value: &str| {
            let revision = s.revision();
            s.execute("part.set_fields", &json!({"edits":[{"component":component,"value":value}],"expected_revision":revision})).map(|_| ())
        };
        edit(&mut s, "4321 Ohm").unwrap();
        let saved: Documents = encode_documents(s.snapshot().unwrap())
            .unwrap()
            .into_iter()
            .map(|(path, bytes)| match String::from_utf8(bytes) {
                Ok(text) => (path, text.replace("\"4321", "\"-4321").into_bytes()),
                Err(error) => (path, error.into_bytes()),
            })
            .collect();
        let opened = decode_documents(&saved).unwrap();
        assert_eq!(encode_documents(opened.clone()).unwrap(), saved, "an unchanged save keeps every byte");
        let mut s = Session::default();
        s.open_snapshot(opened);
        assert!(s.project().unwrap().components().next().unwrap().value().starts_with("-4321"));
        export(&mut s, Value::Null).unwrap();
        assert!(edit(&mut s, "-5 Ohm").unwrap_err().to_string().contains("cannot be negative"));
        edit(&mut s, "4321 Ohm").unwrap();
        export(&mut s, Value::Null).unwrap();
    }

    /// A substitute whose pinned library records collide with records already pinned in the
    /// project (same library, ID and revision with a different body) is refused before
    /// publishing and on dry run, leaving revision, undo history and native save intact.
    #[test]
    fn a_substitute_with_a_conflicting_pinned_library_record_is_refused() {
        let (mut s, component) = fixture();
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let revision = s.revision();
        let steps = s.undo.len();

        let reload = |s: &mut Session, path: &str, name: &str| {
            let mut docs = documents();
            let mut record: Value = serde_json::from_str(&docs[path]).unwrap();
            record["name"] = json!(name);
            docs.insert(path.into(), record.to_string());
            s.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
            let loaded = s.execute(sources::LOAD, &json!({"source":"native-parts","documents":docs})).unwrap();
            let loaded = loaded.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap();
            assert_eq!(loaded["problems"], json!([]), "{loaded}");
        };

        // Colliding pinned category at the same revision.
        reload(&mut s, "categories/resistor.json", "Changed resistor category");
        let other = request(&s, "resistor-alt", None);
        let error = substitute(&mut s, &component, other.clone()).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
        let message = error.to_string();
        assert!(message.contains("Conflicting pinned definition") && message.contains("library/categories/parts-demo/resistor.r1.json"), "{message}");
        let dry = json!({"variant":LITE,"component":component,"substitute":other,"dry_run":true,"expected_revision":revision});
        assert_eq!(s.execute(SET_VARIANT_SUBSTITUTION, &dry).unwrap_err().to_string(), message);
        assert_eq!((s.revision(), s.undo.len()), (revision, steps));
        assert_eq!(inspect(&mut s)[0]["substitutions"], json!([]));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

        // Colliding pinned symbol at the same revision (same terminals and footprint).
        reload(&mut s, "symbols/resistor.json", "Changed resistor symbol");
        let other = request(&s, "resistor-alt", None);
        let error = substitute(&mut s, &component, other.clone()).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error:?}");
        let message = error.to_string();
        assert!(message.contains("Conflicting pinned symbol") && message.contains("parts-demo/resistor.r1"), "{message}");
        let dry = json!({"variant":LITE,"component":component,"substitute":other,"dry_run":true,"expected_revision":revision});
        assert_eq!(s.execute(SET_VARIANT_SUBSTITUTION, &dry).unwrap_err().to_string(), message);
        assert_eq!((s.revision(), s.undo.len()), (revision, steps));
        assert_eq!(inspect(&mut s)[0]["substitutions"], json!([]));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }

    /// Exercise both stored formats with each key omitted, null, empty or populated.
    #[test]
    fn stored_variant_arrays_require_exact_presence() {
        let (mut s, component) = fixture();
        let other = request(&s, "resistor-alt", None);
        substitute(&mut s, &component, other).unwrap();
        set_overrides(&mut s, LITE, json!({component: {"value":"1k"}}));
        let docs = encode_documents(s.snapshot().unwrap()).unwrap();
        let (_, bytes) = docs.iter().find(|(path, _)| path.starts_with("variants/")).unwrap();
        let original: Value = serde_json::from_slice(bytes).unwrap();
        for version in [1, 2] {
            for overrides in 0..4 {
                for substitutions in 0..4 {
                    let mut doc = original.clone();
                    doc["format"] = json!(format!("pcbcraft-variant/{version}"));
                    for (key, state) in [("overrides", overrides), ("substitutions", substitutions)] {
                        match state {
                            0 => {
                                doc.as_object_mut().unwrap().remove(key);
                            }
                            1 => doc[key] = Value::Null,
                            2 => doc[key] = json!([]),
                            _ => assert_eq!(doc[key].as_array().unwrap().len(), 1),
                        }
                    }
                    let expected = match version {
                        1 => overrides == 0 && substitutions == 0,
                        _ => overrides >= 2 && substitutions >= 2 && (overrides == 3 || substitutions == 3),
                    };
                    let result = super::super::Variant::decode(&serde_json::to_vec(&doc).unwrap());
                    assert_eq!(result.is_ok(), expected, "{doc}: {:?}", result.err());
                }
            }
        }
    }

    /// Offer two compatible packages. Only the unselected package needs packaged artwork.
    fn artwork_candidate(path: &str, digest: &str, payloads: crate::persistence::assets::Payloads) -> (Session, String, Value) {
        let assets = json!([
            {"id":"drawing","sha256":digest,"media_type":"image/png","storage":"packaged","path":path},
            {"id":"body","sha256":"0".repeat(64),"media_type":"model/step","storage":"library_relative","path":"models/not-installed.step"}
        ]);
        two_package_candidate(Some(assets), payloads)
    }

    /// Preview and insertion must reuse an equivalent substitute-only pin without exporting
    /// its local model path or accepting a different portable definition at that revision.
    #[test]
    fn block_reuses_an_unselected_substitute_footprint() {
        use crate::{
            board::assignment::Assignment,
            clipboard::blocks::{CAPTURE, INSERT},
        };
        use std::{collections::BTreeMap, sync::Arc};

        const UNSELECTED: &str = "library/footprints/parts-demo/resistor-0603-altpkg.r1.json";
        let (mut s, component, sub) = two_package_candidate(None, Default::default());
        substitute(&mut s, &component, sub).unwrap();
        let mut saved = encode_documents(s.snapshot().unwrap()).unwrap();
        let mut local = crate::board::definition::read_saved(&saved[UNSELECTED]).unwrap();
        let definition = Arc::make_mut(&mut local);
        definition.format = crate::board::definition::USER_ARTWORK_FORMAT.into();
        definition.imported_body_models.push(serde_json::from_value(json!({"source_path":"/private/local.step"})).unwrap());
        saved.insert(UNSELECTED.into(), crate::board::definition::write_saved(&local).unwrap());
        let mut target = Session::default();
        target.open_snapshot(decode_documents(&saved).unwrap());
        let before = target.snapshot().unwrap();
        assert!(!before.schematic_packages.definitions.contains_key(&local.key()));
        assert!(!before.board.definitions.contains_key(&local.key()));

        let capture = |footprint: Arc<crate::board::definition::FootprintDefinition>| {
            let mut source = Session::default();
            source.apply("project.new", &json!({"create_board":false})).unwrap();
            apply(&mut source, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
            let symbol = &source.project().unwrap().symbols()[0];
            let id = symbol.id();
            let assignment = Assignment {
                component: symbol.component,
                library: footprint.library.clone(),
                definition: footprint.id.clone(),
                definition_revision: footprint.revision,
                mapping: BTreeMap::from([("1".into(), vec!["1".into()].into()), ("2".into(), vec!["2".into()].into())]),
                unconnected_pads: Vec::new(),
            };
            source.assign_native_footprint(assignment, footprint).unwrap();
            let params = json!({"name":"Portable","items":{"symbols":[id],"wires":[]},"expected_revision":source.revision()});
            let block = source.execute(CAPTURE, &params).unwrap();
            let text = block["block"].as_str().unwrap();
            assert!(!text.contains("source_path") && !text.contains("/private/"));
            text.to_owned()
        };
        let mut different = local.clone();
        Arc::make_mut(&mut different).name = "Different footprint".into();
        let conflict = capture(different);
        let text = capture(local.clone());
        for dry_run in [true, false] {
            let mut args = json!({"text":conflict,"x_nm":25400000,"y_nm":0,"expected_revision":target.revision(),"dry_run":dry_run});
            let error = target.execute(INSERT, &args).unwrap_err();
            assert!(matches!(&error, CommandError::InvalidParams(reason) if reason.contains("footprint conflicts")), "{error:?}");
            assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
            args["text"] = json!(text);
            let result = target.execute(INSERT, &args).unwrap();
            if dry_run {
                assert!(result["block_preview"].is_object());
                assert!(Arc::ptr_eq(&before, &target.snapshot().unwrap()));
            }
        }
        let after = encode_documents(target.snapshot().unwrap()).unwrap();
        assert_eq!(after[UNSELECTED], saved[UNSELECTED]);
        let reopened = decode_documents(&after).unwrap();
        assert!(reopened.package_assignments().values().any(|assignment| assignment.key() == local.key()));
        assert_eq!(reopened.assignment_definition(&local.key()), Some(&local));
        assert_eq!(reopened.assembly_variants(), before.assembly_variants());
    }

    /// Build a substitute whose unselected package owns the supplied artwork references.
    fn two_package_candidate(assets: Option<Value>, payloads: crate::persistence::assets::Payloads) -> (Session, String, Value) {
        let mut docs = documents();
        let mut extra_fp: Value = serde_json::from_str(FOOTPRINT).unwrap();
        extra_fp["id"] = json!("resistor-0603-altpkg");
        if let Some(assets) = assets {
            extra_fp["format"] = json!(crate::board::definition::USER_ARTWORK_FORMAT);
            extra_fp["assets"] = assets;
        }
        docs.insert("footprints/resistor-0603-altpkg.json".into(), extra_fp.to_string());
        let mut two_pkg: Value = serde_json::from_str(PARTS).unwrap();
        two_pkg["id"] = json!("resistor-alt-two-pkg");
        two_pkg["name"] = json!("Resistor Two Packages");
        let mut alt_pkg = two_pkg["packages"]["0603"].clone();
        alt_pkg["footprint"]["id"] = json!("resistor-0603-altpkg");
        two_pkg["packages"]["alt"] = alt_pkg;
        docs.insert("parts/resistor-alt-two-pkg.json".into(), two_pkg.to_string());

        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        let mut seed = encode_documents(s.snapshot().unwrap()).unwrap();
        seed.extend(payloads.into_iter().map(|(path, bytes)| (path, bytes.to_vec())));
        s.open_snapshot(decode_documents(&seed).unwrap());
        let loaded = s.execute(sources::LOAD, &json!({"source":"native-parts","documents":docs})).unwrap();
        let loaded = loaded.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap();
        assert_eq!(loaded["problems"], json!([]), "{loaded}");
        let mut params = request(&s, "resistor", None);
        params["x_nm"] = json!(0);
        params["y_nm"] = json!(0);
        apply(&mut s, crate::part_instances::PLACE_PART, params);
        let component = s.project().unwrap().components().next().unwrap().id();
        apply(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
        create(&mut s, LITE, "Lite");
        let mut sub = request(&s, "resistor-alt-two-pkg", None);
        sub["package"] = json!("0603");
        (s, component, sub)
    }

    /// Preview and apply must reject the same missing or mismatched packaged artwork as open,
    /// without publishing any edit. Both payloads exist in the mismatch case.
    #[test]
    fn substitute_artwork_is_checked_before_publication_and_on_open() {
        use crate::persistence::assets::{Payloads, store};
        let mut payloads = Payloads::new();
        let (asset_path, digest) = store(&mut payloads, b"substitute-footprint-png".to_vec()).unwrap();
        let (wrong_path, _) = store(&mut payloads, b"different-footprint-png".to_vec()).unwrap();
        assert_ne!(asset_path, wrong_path);
        for (path, available) in [(&asset_path, Payloads::new()), (&wrong_path, payloads.clone())] {
            let (mut s, component, sub) = artwork_candidate(path, &digest, available);
            let before = encode_documents(s.snapshot().unwrap()).unwrap();
            let history = (s.revision(), s.undo.len(), s.redo.len());
            let dry = json!({"variant":LITE,"component":component,"substitute":sub,"dry_run":true,"expected_revision":s.revision()});
            let message = s.execute(SET_VARIANT_SUBSTITUTION, &dry).unwrap_err().to_string();
            assert!(message.contains(path) && message.contains("missing or mismatched packaged footprint asset"), "{message}");
            assert_eq!((s.revision(), s.undo.len(), s.redo.len()), history);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
            assert_eq!(substitute(&mut s, &component, sub).unwrap_err().to_string(), message);
            assert_eq!((s.revision(), s.undo.len(), s.redo.len()), history);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        }
        let (mut s, component, sub) = artwork_candidate(&asset_path, &digest, payloads);
        let dry = json!({"variant":LITE,"component":component,"substitute":sub,"dry_run":true,"expected_revision":s.revision()});
        assert_eq!(s.execute(SET_VARIANT_SUBSTITUTION, &dry).unwrap()["dry_run"], true);
        substitute(&mut s, &component, sub).unwrap();
        let valid = encode_documents(s.snapshot().unwrap()).unwrap();
        let packed = encode_packed(s.snapshot().unwrap()).unwrap();
        for project in [decode_documents(&valid).unwrap(), decode_packed(&packed).unwrap().project] {
            let mut offline = Session::default();
            offline.open_snapshot(project);
            assert_eq!(inspect(&mut offline), inspect(&mut s));
            assert_eq!(encode_documents(offline.snapshot().unwrap()).unwrap(), valid);
        }

        let mut missing = valid.clone();
        missing.remove(&asset_path);
        let error = decode_documents(&missing).unwrap_err();
        assert!(error.contains(&asset_path) && error.contains("missing or mismatched packaged footprint asset"), "{error}");

        let mut mismatched = valid;
        let unselected = "library/footprints/parts-demo/resistor-0603-altpkg.r1.json";
        let mut footprint: Value = serde_json::from_slice(&mismatched[unselected]).unwrap();
        assert_eq!(footprint["assets"][0]["sha256"], digest);
        assert!(mismatched.contains_key(&asset_path) && mismatched.contains_key(&wrong_path));
        footprint["assets"][0]["path"] = json!(wrong_path);
        mismatched.insert(unselected.into(), serde_json::to_vec(&footprint).unwrap());
        let error = decode_documents(&mismatched).unwrap_err();
        assert!(error.contains(&wrong_path) && error.contains("missing or mismatched packaged footprint asset"), "{error}");
    }
}

#[test]
fn colliding_variant_exports_use_distinct_consistent_names() {
    let mut s = valued().s;
    create(&mut s, LITE, "Rev A");
    create(&mut s, FULL, "Rev.A");
    let mut seen = std::collections::BTreeSet::new();
    for id in [LITE, FULL] {
        let files = names(&export(&mut s, json!(id)).unwrap());
        let stem = files[0].strip_suffix("-BOM.csv").unwrap();
        assert!(seen.insert(stem.to_ascii_lowercase()), "duplicate export stem {stem}");
        let project = s.project().unwrap();
        let variant = project.assembly_variants().iter().find(|v| v.id == id).unwrap();
        assert_eq!(super::super::archive_name(project, Some(variant)), format!("{stem}-assembly.zip"));
        let archive = s.export_assembly_archive(&json!({"variant":id})).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive.bytes())).unwrap();
        for name in &files {
            assert!(zip.by_name(name).is_ok(), "{name}");
        }
        assert_eq!(files[1], format!("{stem}-BOM_Grouped.csv"));
        assert_eq!(files[2], format!("{stem}-Placement.csv"));
        let params = json!({"variant":id,"format":"csv"});
        assert_eq!(s.execute(crate::EXPORT_BOM, &params).unwrap()["file"]["name"], files[0]);
        assert_eq!(s.execute(crate::COMPARE_BOM, &params).unwrap()["file"]["name"], format!("{stem}-BOM_Changes.csv"));
    }
}

#[test]
fn fallback_names_and_shared_short_ids_remain_distinct() {
    let mut s = valued().s;
    let other = Uuid::from_u128(LITE.as_u128() + (1 << 96));
    create(&mut s, LITE, "日本語");
    create(&mut s, other, "BOARD");
    create(&mut s, FULL, "Lite build");
    let first = names(&export(&mut s, json!(LITE)).unwrap());
    let second = names(&export(&mut s, json!(other)).unwrap());
    assert_ne!(first[0].to_ascii_lowercase(), second[0].to_ascii_lowercase());
    assert!(names(&export(&mut s, json!(FULL)).unwrap())[0].ends_with("-Lite_build-BOM.csv"));
    apply(&mut s, DELETE_VARIANT, json!({"variant":other}));
    assert!(names(&export(&mut s, json!(LITE)).unwrap())[0].ends_with("-board-BOM.csv"));
}

#[test]
fn export_variant_preserves_typed_command_errors() {
    let mut f = valued();
    create(&mut f.s, LITE, "Lite");
    let project = f.s.project().unwrap();
    assert_eq!(project.export_variant("Lite").unwrap().id, LITE);
    assert_eq!(project.export_variant(&LITE.to_string()).unwrap().id, LITE);
    assert!(matches!(project.export_variant("Missing"), Err(CommandError::InvalidParams(message)) if message.contains("Missing")));

    let r3_symbol = f.symbols[4].clone();
    let r3 = component_of(&f.s, &r3_symbol);
    populate(&mut f.s, LITE, json!({r3: false}));
    apply(&mut f.s, DELETE_SYMBOL, json!({"symbol": r3_symbol}));
    assert!(matches!(f.s.project().unwrap().export_variant("Lite"), Err(CommandError::Unavailable(message)) if message.contains("Lite")));
}
