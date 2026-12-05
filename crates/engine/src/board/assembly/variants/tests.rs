use super::{CREATE_VARIANT, DELETE_VARIANT, INSPECT_VARIANTS, MAX_VARIANTS, RENAME_VARIANT, SET_VARIANT_POPULATION};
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
    assert_eq!(listed[0]["board"], json!(f.s.project().unwrap().board_target().unwrap().board));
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

/// Names are trimmed text of 1-80 characters, unique per board without case, and never Base.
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

/// A board holds at most MAX_VARIANTS variants.
#[test]
fn variant_count_is_capped() {
    let mut f = valued();
    for index in 0..MAX_VARIANTS {
        create(&mut f.s, Uuid::from_u128(index as u128 + 1), &format!("V{index}"));
    }
    let error = try_apply(&mut f.s, CREATE_VARIANT, json!({"variant":FULL,"name":"One more"})).unwrap_err();
    assert!(error.to_string().contains(&MAX_VARIANTS.to_string()), "{error}");
}

/// Two variants of one board give different BOM and placement files from the same geometry.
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
/// registers its UUID and stores its own document in the board folder; folder documents and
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
    let path = saved.keys().find(|path| path.ends_with(&format!("/variants/{LITE}.json"))).cloned().unwrap();
    assert!(path.starts_with("boards/"), "{path}");
    let document = String::from_utf8_lossy(&saved[&path]).into_owned();
    assert!(document.contains("\"pcbcraft-variant/1\"") && document.contains("\"Lite\""), "{document}");
    assert_eq!(saved.iter().filter(|(path, _)| !path.contains("/variants/") && *path != "project.json").count(), before.len() - 1);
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
    let path = saved.keys().find(|path| path.contains("/variants/")).cloned().unwrap();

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
    value["format"] = json!("pcbcraft-variant/2");
    value["field_from_the_future"] = json!(true);
    newer.insert(path.clone(), serde_json::to_vec(&value).unwrap());
    assert_eq!(
        decode_documents(&newer).unwrap_err(),
        format!("{path}: saved by a newer PCBCraft in format pcbcraft-variant/2; this version reads formats up to pcbcraft-variant/1.")
    );
}

/// Variant commands are listed for discovery with their parameters.
#[test]
fn variant_commands_are_in_the_catalog() {
    for id in [CREATE_VARIANT, RENAME_VARIANT, SET_VARIANT_POPULATION, DELETE_VARIANT, INSPECT_VARIANTS] {
        assert!(crate::command(id).is_some(), "{id}");
    }
    let export = crate::command(EXPORT_ASSEMBLY).unwrap();
    assert!(export.params.iter().any(|param| param.name == "variant" && !param.required));
}
