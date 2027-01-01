//! Original synthetic symbol and package data, installed and placed through shared commands.

use super::*;
use crate::{
    ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL, PLACE_UNIT, Session,
    authoring::Item,
    board, clipboard, library,
    persistence::{decode_documents, encode_documents},
};

const MANIFEST: &str = r#"{"format":"pcbcraft-library/1","id":"swap-tests","name":"Swap tests","license":"MIT OR Apache-2.0"}"#;

/// Create four equivalent amplifier units, with symmetric inputs (not an inverting/non-inverting pair),
/// one shared supply terminal and an ungrouped auxiliary power unit.
pub(super) fn quad_symbol() -> Value {
    let mut terminals = Vec::new();
    let mut units = Vec::new();
    let mut gates = Vec::new();
    for (i, unit) in ["a", "b", "c", "d"].into_iter().enumerate() {
        let ids: Vec<_> = (1..=3).map(|pin| (i * 3 + pin).to_string()).collect();
        for (id, ty) in ids.iter().zip(["output", "input", "input"]) {
            terminals.push(json!({"id":id,"electrical_type":ty}));
        }
        units.push(json!({"id":unit,"drawing":[],"pins":[
            {"terminal":ids[0],"at_nm":[GRID_NM,0]}, {"terminal":ids[1],"at_nm":[-GRID_NM,0]},
            {"terminal":ids[2],"at_nm":[-GRID_NM,GRID_NM]}, {"terminal":"13","at_nm":[0,-GRID_NM]}
        ]}));
        gates.push(json!({"unit":unit,"terminals":[ids[0],ids[1],ids[2],"13"]}));
    }
    terminals.extend([json!({"id":"13","electrical_type":"power_in"}), json!({"id":"14","electrical_type":"power_in"})]);
    units.push(json!({"id":"power","drawing":[],"pins":[{"terminal":"14","at_nm":[0,0]}]}));
    json!({"format":library::SWAP_GROUP_FORMAT,"id":"quad-amp","revision":1,"name":"Synthetic quad amplifier",
        "reference_prefix":"U","default_value":"Quad","terminals":terminals,"units":units,
        "swap_groups":{"pins":[["2","3"]],"gates":[gates]}})
}

/// Generate a not-for-manufacture package with one pad per logical terminal.
fn package() -> Value {
    let pads: Vec<_> = (1..=14)
        .map(|n| {
            json!({"number":n.to_string(),"center":{"x_nm":n*1_000_000,"y_nm":0},"width_nm":500_000,"height_nm":500_000,
            "rotation":0,"shape":"rectangle","copper":"component_side"})
        })
        .collect();
    json!({"format":"pcbcraft-footprint/1","library":"swap-tests","id":"quad-package","revision":1,"name":"Synthetic package",
        "license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Synthetic swap test","locator":"quad-package"},
        "pads":pads,"graphics":[]})
}

/// The same definition in the older format, with no exchange permissions.
fn ungrouped_quad_symbol() -> Value {
    let mut symbol = quad_symbol();
    symbol["format"] = json!(library::SYMBOL_FORMAT_V4);
    symbol.as_object_mut().unwrap().remove("swap_groups");
    symbol
}

/// Load the supplied native file through the shared source command and pin its exact revision when placing.
pub(super) fn place(session: &mut Session, symbol: &Value) {
    session
        .execute(
            "library.load_source",
            &json!({"source":"swap-tests","documents":{
                "library.json":MANIFEST,"symbols/quad.json":symbol.to_string(),"footprints/quad.json":package().to_string(),
            }}),
        )
        .unwrap();
    assert!(session.libraries().footprint("swap-tests", "quad-package", 1).is_some(), "synthetic package did not load");
    let definition = session.libraries().latest_symbol("swap-tests", "quad-amp").unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":"swap-tests","definition":"quad-amp","definition_revision":1,
        "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Text-only adoption preserves declared exchange permissions; it cannot silently replace them.
#[test]
fn adoption_requires_unchanged_swap_groups() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        CommandError,
        library::sources::{APPLY_ADOPTION, LOAD, PREVIEW_ADOPTION},
    };

    for change_permissions in [true, false] {
        let mut session = Session::default();
        session.apply("project.new", &json!({}))?;
        let original = quad_symbol();
        place(&mut session, &original);
        let before = session.snapshot().ok_or("missing project snapshot")?;
        let instance = before.components().next().ok_or("missing placed component")?;
        let revision = session.revision();

        let mut next = original.clone();
        next["revision"] = json!(2);
        next["name"] = json!("Renamed amplifier");
        next["default_value"] = json!("New library default");
        if change_permissions {
            // Both revisions are /12 with identical pins, drawings and gate groups. Only
            // the pin swap permission moves to the equivalent inputs on a different unit.
            next["swap_groups"]["pins"] = json!([["5", "6"]]);
        }
        session.execute(
            LOAD,
            &json!({"source":"swap-tests","documents":{
                "library.json":MANIFEST,"symbols/quad-r1.json":original.to_string(),
                "symbols/quad-r2.json":next.to_string(),"footprints/quad.json":package().to_string(),
            }}),
        )?;
        let mut params = json!({"instances":[instance.id()],"expected_revision":revision});
        let preview = session.execute(PREVIEW_ADOPTION, &params);
        if change_permissions {
            assert!(matches!(preview, Err(CommandError::InvalidParams(reason)) if reason.contains("changes the swap groups")));
            // A refused preview grants no review. Apply rejects the fabricated token before
            // re-evaluating the candidate's swap permissions.
            params["preview"] = json!("0".repeat(64));
            let apply = session.execute(APPLY_ADOPTION, &params);
            assert!(matches!(apply, Err(CommandError::InvalidParams(reason)) if reason.contains("no review is pending")));
            assert_eq!(session.revision(), revision);
            assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().ok_or("missing project after refusal")?));
        } else {
            let preview = preview?;
            assert_eq!(
                preview["changes"][0]["fields"],
                json!([
                    {"field":"name","before":"Synthetic quad amplifier","after":"Renamed amplifier"},
                    {"field":"default_value","before":"Quad","after":"New library default"}
                ])
            );
            params["preview"] = preview["preview"].clone();
            let applied = session.execute(APPLY_ADOPTION, &params)?;
            assert_eq!(applied["applied"], true);
            let after = session.snapshot().ok_or("missing project after adoption")?;
            let adopted = after.components().next().ok_or("missing adopted component")?;
            assert_eq!(adopted.definition.revision(), 2);
            assert_eq!(adopted.definition.swap_groups(), instance.definition.swap_groups());
            assert_eq!(adopted.value(), instance.value());
        }
    }
    Ok(())
}

/// Check the declared and refused exchanges on the exact pinned definition of a placed quad amplifier.
#[test]
fn quad_op_amp_refuses_swaps_outside_the_declared_groups() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    place(&mut session, &quad_symbol());
    let instance = session.project().unwrap().components().next().unwrap().id();
    for (i, unit) in ["b", "c", "d", "power"].into_iter().enumerate() {
        session
            .apply(
                PLACE_UNIT,
                &json!({"component":instance,"unit":unit,"x_nm":(i+1) as i64 * 10 * GRID_NM,"y_nm":0,
            "expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let project = session.snapshot().unwrap();
    assert_eq!(project.symbols().len(), 5);
    let saved = encode_documents(project.clone()).unwrap();
    let definition = &project.components().next().unwrap().definition;
    for (a, b, expected) in [
        ("2", "3", ""),
        ("3", "2", ""),
        ("2", "1", "pin swap group"),
        ("2", "5", "pin swap group"),
        ("2", "99", "pin swap group"),
        ("2", "2", "distinct terminals"),
    ] {
        match definition.check_pin_swap(a, b) {
            Ok(()) => assert!(expected.is_empty(), "accepted {a}/{b}"),
            Err(reason) => assert!(!expected.is_empty() && reason.contains(expected), "{a}/{b}: {reason}"),
        }
    }
    for (a, b, expected) in [
        ("a", "b", ""),
        ("a", "c", ""),
        ("a", "d", ""),
        ("d", "a", ""),
        ("a", "power", "gate swap group"),
        ("a", "missing", "gate swap group"),
        ("a", "a", "distinct units"),
    ] {
        match definition.gate_swap_pair(a, b) {
            Ok((from, to)) => {
                assert!(expected.is_empty(), "accepted {a}/{b}");
                assert_eq!((from.unit.as_str(), to.unit.as_str()), (a, b));
            }
            Err(reason) => assert!(!expected.is_empty() && reason.contains(expected), "{a}/{b}: {reason}"),
        }
    }
    let (a, d) = definition.gate_swap_pair("a", "d").unwrap();
    assert_eq!(a.terminals, ["1", "2", "3", "13"]);
    assert_eq!(d.terminals, ["10", "11", "12", "13"]);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.components().next().unwrap().definition.swap_groups(), definition.swap_groups());
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}

/// Reject ambiguous, incomplete or electrically inconsistent group metadata before symbol adoption.
#[test]
fn rejects_invalid_swap_group_declarations() {
    let original = quad_symbol();
    let changes = [
        ("/format", json!(library::SYMBOL_FORMAT_V4), "require pcbcraft-symbol/12"),
        ("/swap_groups", json!({}), "at least one declared group"),
        ("/swap_groups", json!([[["2", "3"]], []]), "`swap_groups` must be an object"),
        ("/swap_groups/pins", json!([]), "`swap_groups.pins` must contain at least one group"),
        ("/swap_groups/gates", json!([]), "`swap_groups.gates` must contain at least one group"),
        ("/swap_groups/gates/0/0", json!(["a", ["1", "2", "3", "13"]]), "each gate swap group member must be an object"),
        ("/swap_groups", json!({"pins": [["2", "3"]], "extra": 1}), "unknown field `extra`"),
        ("/swap_groups/gates/0/0", json!({"unit": "a", "terminals": ["1", "2", "3", "13"], "extra": 1}), "unknown field `extra`"),
        ("/swap_groups/pins/0", json!(["2"]), "at least two terminals"),
        ("/swap_groups/pins/0", json!(["2", "99"]), "unknown terminal"),
        ("/swap_groups/pins", json!([["2", "3"], ["2", "3"]]), "more than once"),
        ("/swap_groups/pins/0", json!(["2", "1"]), "same electrical type"),
        ("/swap_groups/pins/0", json!(["2", "5"]), "unit appearances"),
        ("/swap_groups/gates/0", json!([original["swap_groups"]["gates"][0][0]]), "at least two units"),
        ("/swap_groups/gates/0/1/unit", json!("missing"), "unknown unit"),
        ("/swap_groups/gates/0/1/unit", json!("a"), "more than once"),
        ("/swap_groups/gates/0/1/terminals", json!(["4", "5", "5", "13"]), "exactly once"),
        ("/swap_groups/gates/0/1/terminals", json!(["4", "5", "6"]), "exactly once"),
        ("/swap_groups/gates/0/1/terminals", json!(["5", "4", "6", "13"]), "electrical types must match"),
        ("/swap_groups/gates/0/1/terminals", json!(["13", "5", "6", "4"]), "shared terminals must stay fixed"),
    ];
    for (path, value, message) in changes {
        let mut symbol = original.clone();
        *symbol.pointer_mut(path).unwrap() = value;
        let error = library::parse_symbol(&symbol.to_string()).unwrap_err();
        assert!(error.contains(message), "{path}: {error}");
    }
}

/// Insert a second spelling of a declaration field without going through a JSON value map.
fn duplicate_swap_key(text: &str, key: &str) -> Result<String, String> {
    let (head, declaration) = text.split_once(r#""swap_groups":"#).ok_or("missing swap_groups fixture")?;
    let field = format!("\"{key}\":");
    if key == "swap_groups" {
        return Ok(format!(r#"{head}"swap_groups":{{}},"swap_groups":{declaration}"#));
    }
    if !declaration.contains(&field) {
        return Err(format!("missing {key} in the declaration fixture"));
    }
    // A last-wins parser would discard the injected value and accept the original declaration.
    let first = match key {
        "pins" => r#""p\u0069ns":[["5","6"]]"#,
        "gates" => r#""gates":[]"#,
        "unit" => r#""unit":"b""#,
        "terminals" => r#""terminals":["4","5","6","13"]"#,
        _ => return Err(format!("not a swap declaration key: {key}")),
    };
    let declaration = declaration.replacen(&field, &format!("{first},{field}"), 1);
    Ok(format!(r#"{head}"swap_groups":{declaration}"#))
}

/// Standalone library ingestion diagnoses duplicates instead of loading the last declaration.
#[test]
fn native_source_rejects_duplicate_swap_group_keys() -> Result<(), String> {
    use library::sources::NativeSource;

    let valid = quad_symbol().to_string();
    let load = |text| NativeSource::load(&[("library.json".into(), MANIFEST.to_owned()), ("symbols/quad.json".into(), text)].into());
    let source = load(valid.clone())?;
    assert!(source.problems().is_empty());
    let definition = source.items().first().and_then(|item| item.symbol()).ok_or("valid grouped symbol did not load")?;
    assert!(definition.check_pin_swap("2", "3").is_ok());
    for key in ["swap_groups", "pins", "gates", "unit", "terminals"] {
        let source = load(duplicate_swap_key(&valid, key)?)?;
        assert!(source.items().is_empty(), "accepted duplicate {key}");
        let [problem] = source.problems() else { return Err(format!("expected one problem for {key}")) };
        assert!(problem.contains("symbols/quad.json:") && problem.contains(&format!("duplicate field `{key}`")), "{problem}");
    }
    Ok(())
}

#[test]
fn local_library_rejects_duplicate_swap_group_keys() -> Result<(), String> {
    use library::sources::inventory::LocalLibrary;

    let mut symbol = quad_symbol();
    symbol["library"] = json!("kicad-import");
    let key = json!({"library":"kicad-import","kind":"symbol","id":"quad-amp","revision":1});
    let local = json!({"format":"pcbcraft-project-library/1","items":[{"key":key,"body":symbol}]}).to_string();
    LocalLibrary::decode(local.as_bytes())?;
    for field in ["swap_groups", "pins", "gates", "unit", "terminals"] {
        let invalid = duplicate_swap_key(&local, field)?;
        let error = LocalLibrary::decode(invalid.as_bytes()).unwrap_err();
        assert!(error.contains(&format!("duplicate field `{field}`")), "{error}");
    }
    Ok(())
}

/// The split and historical inline project readers use the same raw checks on pinned symbols.
#[test]
fn pinned_symbol_rejects_duplicate_swap_group_keys() -> Result<(), Box<dyn std::error::Error>> {
    use crate::persistence;

    let mut session = Session::default();
    session.apply("project.new", &json!({}))?;
    place(&mut session, &quad_symbol());
    let snapshot = session.snapshot().ok_or("missing project")?;
    let inline = persistence::encode(persistence::diagnostic_snapshot(snapshot.clone()))?;
    let documents = encode_documents(snapshot)?;
    let path = "library/symbols/swap-tests/quad-amp.r1.json";
    let valid = serde_json::from_slice::<Value>(documents.get(path).ok_or("missing pinned symbol fixture")?)?.to_string();
    let inline_value: Value = serde_json::from_slice(&inline)?;
    let inline_symbol = inline_value["symbol_definitions"][0].to_string();
    let inline_payload = inline_value.to_string();
    assert!(inline_payload.contains(&inline_symbol));
    let reopened = decode_documents(&documents)?;
    assert_eq!(encode_documents(reopened.clone())?, documents);
    let older = persistence::decode(&inline)?;
    let pinned = reopened.components().next().ok_or("missing split component")?;
    let pinned_inline = older.components().next().ok_or("missing inline component")?;
    assert_eq!(pinned.definition, pinned_inline.definition);
    for key in ["swap_groups", "pins", "gates", "unit", "terminals"] {
        let mut invalid = documents.clone();
        invalid.insert(path.into(), duplicate_swap_key(&valid, key)?.into_bytes());
        let expected = format!("duplicate field `{key}`");
        let error = decode_documents(&invalid).err().ok_or("accepted duplicate in a split project")?;
        assert!(error.contains(path) && error.contains(&expected), "{error}");
        let bytes = inline_payload.replacen(&inline_symbol, &duplicate_swap_key(&inline_symbol, key)?, 1);
        let error = persistence::decode(bytes.as_bytes()).err().ok_or("accepted duplicate in an inline project")?;
        assert!(error.contains(&expected), "{error}");
    }
    // Duplicate checks must not obscure a newer pinned format diagnostic.
    let mut future = documents;
    let invalid = duplicate_swap_key(&valid, "pins")?.replace(library::SWAP_GROUP_FORMAT, "pcbcraft-symbol/999");
    future.insert(path.into(), invalid.into_bytes());
    assert!(decode_documents(&future).err().ok_or("accepted a newer symbol")?.contains("saved by a newer PCBCraft in format pcbcraft-symbol/999"));
    Ok(())
}

/// Editable draft copies retain the declared groups, including after reopen and native export.
#[test]
fn draft_and_fork_preserve_groups_and_refuse_stale_terminal_ids() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    place(&mut session, &quad_symbol());
    let definition = session.libraries().latest_symbol("swap-tests", "quad-amp").unwrap();
    for mut item in [Item::edit_symbol(&definition).unwrap(), Item::from_symbol(&definition).unwrap()] {
        // Supply a declaration for the test draft, which is original data.
        item.license = "MIT OR Apache-2.0".into();
        let bytes = item.encode().unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["format"], "pcbcraft-library-item/20");
        let mut reopened = Item::decode(&bytes).unwrap();
        assert_eq!(reopened.encode().unwrap(), bytes);
        assert_eq!(reopened.export_native().unwrap()["swap_groups"], quad_symbol()["swap_groups"]);
        let pin = reopened.objects.values_mut().find(|p| matches!(p, crate::authoring::Primitive::Pin {number, ..} if number == "2")).unwrap();
        if let crate::authoring::Primitive::Pin { number, .. } = pin {
            *number = "99".into();
        }
        assert!(reopened.encode().unwrap_err().contains("unknown terminal 2"));
    }
}

/// Renumbering preserves both pin eligibility and gate role order using the old IDs once.
#[test]
fn pin_remap_keeps_swap_groups_bound_to_original_pins() -> Result<(), String> {
    use crate::authoring::{Action, Primitive, Session, remap::PinRemap};

    let mut symbol = quad_symbol();
    // Every gate has one extra input of the same type, but that input is not pin-swappable.
    for (i, unit) in ["a", "b", "c", "d"].into_iter().enumerate() {
        let extra = (15 + i).to_string();
        symbol["terminals"].as_array_mut().ok_or("missing terminals")?.push(json!({"id":extra,"electrical_type":"input"}));
        symbol["units"][i]["pins"].as_array_mut().ok_or("missing unit pins")?.push(json!({"terminal":extra,"at_nm":[-GRID_NM,2*GRID_NM]}));
        let row = &mut symbol["swap_groups"]["gates"][0][i];
        assert_eq!(row["unit"], unit);
        row["terminals"].as_array_mut().ok_or("missing gate terminals")?.push(json!(extra));
    }
    let definition = library::parse_symbol(&symbol.to_string())?;
    let mut item = Item::from_symbol(&definition)?;
    item.license = "MIT OR Apache-2.0".into();
    let remap = |from: &str, to: &str| {
        let (&object, _) = item
            .objects
            .iter()
            .find(|(_, pin)| matches!(pin, Primitive::Pin { number, .. } if number == from))
            .ok_or_else(|| format!("missing pin {from}"))?;
        Ok::<_, String>(PinRemap { unit: item.unit.clone(), object, number: to.into() })
    };

    // Permute a grouped and an ungrouped input in one action; an unchanged row would still validate.
    let mut editor = Session::new(item.clone(), false)?;
    editor.execute(0, Action::RemapPins { pins: vec![remap("2", "15")?, remap("15", "2")?] })?;
    let mut permuted = symbol["swap_groups"].clone();
    permuted["pins"][0] = json!(["15", "3"]);
    permuted["gates"][0][0]["terminals"] = json!(["1", "15", "3", "13", "2"]);
    assert_eq!(editor.snapshot().export_native()?["swap_groups"], permuted);

    // Fresh numbers must follow both the local pin and the shared supply in every gate row.
    let mut editor = Session::new(item.clone(), false)?;
    editor.execute(0, Action::RemapPins { pins: vec![remap("2", "20")?, remap("13", "30")?] })?;
    let mut renumbered = symbol["swap_groups"].clone();
    renumbered["pins"][0] = json!(["20", "3"]);
    renumbered["gates"][0][0]["terminals"][1] = json!("20");
    for i in 0..4 {
        renumbered["gates"][0][i]["terminals"][3] = json!("30");
    }
    let reopened = Item::decode(&editor.snapshot().encode()?)?;
    assert_eq!(reopened.export_native()?["swap_groups"], renumbered);
    Ok(())
}

/// Draft readers require groups in the new envelope and forbid them in an older one.
#[test]
fn draft_swap_group_format_matches_its_content() {
    for (source, format, other) in [
        (quad_symbol(), "pcbcraft-library-item/20", "pcbcraft-library-item/2"),
        (quad_symbol(), "pcbcraft-library-item/20", "pcbcraft-library-item/19"),
        (ungrouped_quad_symbol(), "pcbcraft-library-item/2", "pcbcraft-library-item/20"),
    ] {
        let definition = library::parse_symbol(&source.to_string()).unwrap();
        let mut item = Item::from_symbol(&definition).unwrap();
        item.license = "MIT OR Apache-2.0".into();
        let bytes = item.encode().unwrap();
        assert_eq!(Item::decode(&bytes).unwrap().encode().unwrap(), bytes);
        let native_format = if format == "pcbcraft-library-item/20" { library::SWAP_GROUP_FORMAT } else { library::SYMBOL_FORMAT_V5 };
        assert_eq!(item.export_native().unwrap()["format"], native_format);
        let mut envelope: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(envelope["format"], format);
        envelope["format"] = json!(other);
        let error = Item::decode(&serde_json::to_vec(&envelope).unwrap()).unwrap_err();
        assert!(error.contains("Invalid or oversized native library item"), "{format} → {other}: {error}");
    }
}

/// A grouped symbol can also carry an alternate function through draft and project storage.
#[test]
fn grouped_symbol_preserves_alternate_pin_functions() {
    let mut symbol = quad_symbol();
    symbol["terminals"][1]["name"] = json!("INPUT");
    symbol["terminals"][1]["alternates"] = json!([{"name":"ADC_IN","electrical_type":"input"}]);
    symbol["units"][0]["pins"][1]["appearance"] = json!({
        "orientation":"right","length_nm":GRID_NM,"style":"line","show_name":true,"show_number":true,
        "name_height_nm":1_000_000,"number_height_nm":1_000_000
    });
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    place(&mut session, &symbol);
    let project = session.snapshot().unwrap();
    let saved = encode_documents(project).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let definition = &reopened.components().next().unwrap().definition;
    assert!(definition.check_pin_swap("2", "3").is_ok());
    let pin = definition.pins.iter().find(|pin| pin.number == "2").unwrap();
    assert!(pin.alternate("ADC_IN").is_some());
    let mut draft = Item::from_symbol(definition).unwrap();
    draft.license = "MIT OR Apache-2.0".into();
    let native = Item::decode(&draft.encode().unwrap()).unwrap().export_native().unwrap();
    assert_eq!(native["format"], library::SWAP_GROUP_FORMAT);
    assert_eq!(native["swap_groups"], symbol["swap_groups"]);
    let exported = native["terminals"].as_array().unwrap().iter().find(|terminal| terminal["id"] == "2").unwrap();
    assert_eq!(exported["alternates"], symbol["terminals"][1]["alternates"]);
}

/// Editable draft decoding must refuse empty objects, positional arrays, and explicit empty arrays
/// on `swap_groups` before typed deserialization, and refuse unknown fields during typed
/// deserialization.
#[test]
fn draft_decode_rejects_malformed_swap_groups_json() {
    let definition = library::parse_symbol(&quad_symbol().to_string()).unwrap();
    let mut item = Item::from_symbol(&definition).unwrap();
    item.license = "MIT OR Apache-2.0".into();
    let original: Value = serde_json::from_slice(&item.encode().unwrap()).unwrap();
    let cases = [
        ("/swap_groups", json!({}), "the swap-group format requires at least one declared group"),
        ("/swap_groups", json!([[["2", "3"]], []]), "`swap_groups` must be an object"),
        ("/swap_groups/gates/0/0", json!(["a", ["1", "2", "3", "13"]]), "each gate swap group member must be an object"),
        ("/swap_groups/pins", json!([]), "`swap_groups.pins` must contain at least one group when present"),
        ("/swap_groups/gates", json!([]), "`swap_groups.gates` must contain at least one group when present"),
        ("/swap_groups", json!({"pins": [["2", "3"]], "extra": 1}), "unknown field `extra`"),
    ];
    for (path, value, expected) in cases {
        let mut envelope = original.clone();
        *envelope.pointer_mut(path).unwrap() = value;
        let error = Item::decode(&serde_json::to_vec(&envelope).unwrap()).unwrap_err();
        assert!(error.contains(expected), "{path}: {error}");
    }
    let ungrouped_def = library::parse_symbol(&ungrouped_quad_symbol().to_string()).unwrap();
    let mut ungrouped = Item::from_symbol(&ungrouped_def).unwrap();
    ungrouped.license = "MIT OR Apache-2.0".into();
    let mut older_envelope: Value = serde_json::from_slice(&ungrouped.encode().unwrap()).unwrap();
    assert_eq!(older_envelope["format"], "pcbcraft-library-item/2");
    older_envelope["swap_groups"] = json!({});
    let error = Item::decode(&serde_json::to_vec(&older_envelope).unwrap()).unwrap_err();
    assert!(error.contains("the swap-group format requires at least one declared group"), "pcbcraft-library-item/2 empty swap_groups: {error}");
}

/// Copy the same synthetic placed part through both shared command paths.
fn copy_quad(symbol: &Value, with_text: bool) -> (String, String) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    if with_text {
        session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    }
    place(&mut session, symbol);
    let project = session.snapshot().unwrap();
    let part = project.components().next().unwrap();
    let mapping: serde_json::Map<String, Value> = (1..=14).map(|n| (n.to_string(), json!(n.to_string()))).collect();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":part.id(),"library":"swap-tests","definition":"quad-package","definition_revision":1,
        "mapping":mapping,"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":part.id(),"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let project = session.snapshot().unwrap();
    let symbol = project.symbols()[0].id();
    let footprint = format!("footprint-{}", project.board.footprints()[0].id);
    let schematic_params = json!({"items":{"symbols":[symbol],"wires":[]},"expected_revision":session.revision()});
    let schematic = session.execute(clipboard::COPY, &schematic_params).unwrap();
    let mut items = json!({"footprints":[footprint]});
    if with_text {
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let layer = view.layers().into_iter().find(|layer| layer.purpose == board::setup::LayerPurpose::Silkscreen).unwrap().id;
        session
            .apply(
                crate::ADD_DRAWING,
                &json!({"layer":layer,"points":[{"x_nm":0,"y_nm":0}],"closed":false,"stroke_nm":150_000,
                    "text":{"content":"U1","height_nm":1_000_000,"width_nm":1_000_000,"rotation_mdeg":0,
                        "horizontal":"start","vertical":"top","mirrored":false},"expected_revision":session.revision()}),
            )
            .unwrap();
        let project = session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        items["drawings"] = json!([view.drawings().into_iter().find(|drawing| drawing.text.is_some()).unwrap().id]);
    }
    let board_params = json!({"items":items,"expected_revision":session.revision()});
    let board = session.execute(board::clipboard::COPY, &board_params).unwrap();
    (schematic["clipboard"].as_str().unwrap().to_owned(), board["clipboard"].as_str().unwrap().to_owned())
}

/// Both clipboards require their new envelope exactly when a copied symbol has groups.
#[test]
fn swap_groups_survive_schematic_and_board_clipboards() {
    const OLD: &str = "pcbcraft-clipboard/1";
    const FILLED: &str = "pcbcraft-clipboard/12";
    const SCHEMATIC: &str = "pcbcraft-clipboard/17";
    const BOARD: &str = "pcbcraft-clipboard/17";
    for (source, expected, tampered) in [(quad_symbol(), [SCHEMATIC, BOARD], [OLD, OLD]), (ungrouped_quad_symbol(), [OLD, OLD], [SCHEMATIC, BOARD])] {
        let (schematic, board) = copy_quad(&source, false);
        assert_eq!(clipboard::Fragment::from_text(&schematic).unwrap().to_text().unwrap(), schematic);
        assert_eq!(board::clipboard::BoardFragment::from_text(&board).unwrap().to_text().unwrap(), board);
        let mut schematic: Value = serde_json::from_str(&schematic).unwrap();
        let mut board: Value = serde_json::from_str(&board).unwrap();
        assert_eq!(schematic["format"], expected[0]);
        assert_eq!(board["format"], expected[1]);
        schematic["format"] = json!(tampered[0]);
        board["format"] = json!(tampered[1]);
        assert!(clipboard::Fragment::from_text(&schematic.to_string()).err().unwrap().to_string().contains("must match its pinned symbols"));
        assert!(board::clipboard::BoardFragment::from_text(&board.to_string()).err().unwrap().to_string().contains("must match its copied circuits"));
        if expected[1] == BOARD {
            board["format"] = json!(FILLED);
            let error = board::clipboard::BoardFragment::from_text(&board.to_string()).err().unwrap().to_string();
            assert!(error.contains("unsupported board clipboard format"), "{error}");
        }
    }
}

/// Board text keeps its released envelope unless a copied circuit requires group declarations.
#[test]
fn board_text_with_pinned_symbols_selects_the_format_by_content() {
    let text = "pcbcraft-clipboard/13";
    let groups = "pcbcraft-clipboard/17";
    for (source, expected, invalid) in [(quad_symbol(), groups, text), (ungrouped_quad_symbol(), text, groups)] {
        let (_, board) = copy_quad(&source, true);
        let mut envelope: Value = serde_json::from_str(&board).unwrap();
        assert_eq!(envelope["format"], expected);
        assert_eq!(envelope["drawings"][0]["text"]["content"], "U1");
        assert_eq!(board::clipboard::BoardFragment::from_text(&board).unwrap().to_text().unwrap(), board);
        envelope["format"] = json!(invalid);
        let error = board::clipboard::BoardFragment::from_text(&envelope.to_string()).err().unwrap().to_string();
        assert!(error.contains("swap-group format must match its copied circuits"), "{error}");
    }
}

/// Grouped placement into a historical flat project adopts current metadata in one undoable edit
/// without rewriting the existing v4 symbol copy.
#[test]
fn older_project_can_pin_a_grouped_symbol_without_migrating_old_symbols() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{CommandError, Project, persistence};

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true}))?;
    place(&mut session, &ungrouped_quad_symbol());
    let mut flat = Project::clone(&persistence::diagnostic_snapshot(session.snapshot().ok_or("missing project")?));
    flat.layout = None;
    flat.numeric_id_high_water = None;
    Arc::make_mut(&mut flat.board).ownership = crate::board::identity::Ownership::Legacy;
    let old_paths = persistence::historical_documents(Arc::new(flat), "pcbcraft-project/6");
    let old_entry: Value = serde_json::from_slice(&old_paths[persistence::ENTRY_POINT])?;
    assert_eq!(old_entry["format"], "pcbcraft-project/6");
    assert!(old_paths.contains_key("board.json"));
    for field in ["layout_root", "schematic_instances", "numeric_id_high_water"] {
        assert!(old_entry.get(field).is_none(), "historical fixture contains {field}");
    }

    let mut grouped = Session::default();
    grouped.open_snapshot(decode_documents(&old_paths)?);
    let before = grouped.snapshot().ok_or("missing historical project")?;
    assert!(before.layout.is_none() && !before.has_sheet_occurrences() && before.numeric_id_high_water.is_none());
    let original = before.components().next().ok_or("missing original pin")?.definition.clone();
    assert_eq!(original.format_version, 4);
    let reason = original.check_pin_swap("2", "3").err().ok_or("an ungrouped v4 symbol allowed a swap")?;
    assert!(reason.contains("do not share a pin swap group"), "{reason}");

    // A revised library definition is a different address, not a retrofit of the pinned copy.
    let mut next = quad_symbol();
    next["revision"] = json!(2);
    grouped.execute(
        "library.load_source",
        &json!({"source":"swap-tests","documents":{
            "library.json":MANIFEST,"symbols/quad.json":next.to_string(),
        }}),
    )?;
    let definition = grouped.libraries().latest_symbol("swap-tests", "quad-amp").ok_or("missing v12 source symbol")?;
    let revision = grouped.revision();
    let request = json!({"library":"swap-tests","definition":"quad-amp","definition_revision":2,
        "definition_digest":library::sources::symbol_digest(&definition)?,"x_nm":10*GRID_NM,"y_nm":0,"expected_revision":revision});
    let mut invalid = request.clone();
    invalid["unit"] = json!("unknown");
    assert!(matches!(grouped.apply(PLACE_SYMBOL, &invalid), Err(CommandError::NotFound(reason)) if reason == "unknown symbol unit"));
    assert!(Arc::ptr_eq(&before, &grouped.snapshot().ok_or("missing project after refusal")?));
    assert_eq!(grouped.revision(), revision);

    grouped.apply(PLACE_SYMBOL, &request)?;
    let adopted = grouped.snapshot().ok_or("missing project after placement")?;
    assert!(adopted.supports_pin_function_storage());
    assert_eq!(grouped.revision(), revision + 1);
    let edited = encode_documents(adopted)?;
    let old_path = "library/symbols/swap-tests/quad-amp.r1.json";
    let new_path = "library/symbols/swap-tests/quad-amp.r2.json";
    assert_eq!(edited.get(old_path).ok_or("missing old pin after save")?, old_paths.get(old_path).ok_or("missing historical pin")?);
    let new_copy: Value = serde_json::from_slice(edited.get(new_path).ok_or("missing v12 pin after save")?)?;
    assert_eq!(new_copy["format"], library::SWAP_GROUP_FORMAT);
    let reopened = decode_documents(&edited)?;
    assert!(reopened.supports_pin_function_storage());
    let pins: Vec<_> = reopened.components().map(|part| part.definition.clone()).collect();
    assert_eq!(pins, [original, definition]);
    assert_eq!(encode_documents(reopened)?, edited);

    grouped.apply("edit.undo", &json!({}))?;
    let undone = grouped.snapshot().ok_or("missing project after undo")?;
    assert!(undone.layout.is_none() && !undone.has_sheet_occurrences());
    // Undo retains the monotonic allocation watermark, even when the old project had none.
    crate::assert_same_content(&before, &undone);
    Ok(())
}
