//! Synthetic metal-base construction exercised through the shared setup and board commands.
use super::*;
use crate::{SET_FOOTPRINT_TRANSFORM, board::drc::tests::outline, board::setup::profile::SetupProfile};
use std::sync::Arc;

/// Like `reject_because`, asserting `CommandError::Unavailable` with a matching diagnostic.
fn reject_unavailable(s: &mut Session, command: &str, params: Value, reason: &str) {
    let snapshot = s.snapshot().unwrap();
    let state = s.inspect();
    let saved = persistence::encode_documents(snapshot.clone()).unwrap();
    let error = s.apply(command, &params).expect_err(&format!("accepted {params}"));
    assert!(
        matches!(&error, CommandError::Unavailable(message) if message.contains(reason)),
        "{params}: expected Unavailable naming {reason:?}, got {error:?}"
    );
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(s.inspect(), state);
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Replace the candidate's back copper with a physical substrate. Report values are illustrative
/// synthetic inputs, not standards limits or manufacturing specifications.
fn aluminium(s: &Session) -> Value {
    let mut candidate = setup(s);
    let insulator = Uuid::from_u128(700);
    let base = Uuid::from_u128(701);
    candidate["materials"] = json!([
        {"id":insulator,"revision":1,"name":"Synthetic insulation",
         "thermal_conductivity":[{"conductivity_mw_per_m_k":1750,"axis":"z","basis":"measured","source":{"document":"Synthetic fixture"}}],
         "dielectric_strength":[{"breakdown_v":8500,"specimen_thickness_nm":100000,"axis":"z","basis":"measured","source":{"document":"Synthetic fixture"}}]},
        {"id":base,"revision":1,"name":"Synthetic substrate",
         "thermal_conductivity":[{"conductivity_mw_per_m_k":125000,"basis":"measured","source":{"document":"Synthetic fixture"}}]}
    ]);
    candidate["layers"].as_array_mut().unwrap().retain(|layer| layer["purpose"] != "copper" || layer["side"] == "front");
    let gap = candidate["stackup"]["strata"][1]["id"].clone();
    candidate["stackup"]["strata"][0]["thickness_nm"] = json!(35000);
    candidate["stackup"]["strata"][1] = json!({"kind":"thermal_dielectric","id":gap,"material":{"id":insulator,"revision":1},"thickness_nm":100000});
    candidate["stackup"]["strata"][2] =
        json!({"kind":"metal_base","id":Uuid::from_u128(702),"metal":"aluminium","material":{"id":base,"revision":1},"thickness_nm":1500000});
    candidate
}

/// Apply is one edit; native and portable encoders preserve strata and pinned reports.
#[test]
fn aluminium_single_copper_saves_reopens_and_undoes() {
    let mut s = session(2);
    let before = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let candidate = aluminium(&s);
    let revision = s.revision();
    for (params, reason) in [
        (json!({"expected_revision":revision}), "needs `setup`"),
        (json!({"setup":candidate,"metal_base_setup":candidate,"expected_revision":revision}), "has no parameter `metal_base_setup`"),
    ] {
        for command in [crate::PREVIEW_BOARD_SETUP, SET_BOARD_SETUP] {
            reject_because(&mut s, command, params.clone(), reason);
        }
    }
    apply(&mut s, crate::PREVIEW_BOARD_SETUP, json!({"setup":candidate}));
    let preview = s.board_setup_preview().unwrap();
    assert!(preview.can_apply);
    let token = preview.plan_token;
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate,"plan_token":token}));
    assert_eq!(s.revision(), revision + 1);
    let project = s.snapshot().unwrap();
    let installed = project.board_setup().unwrap();
    assert_eq!(installed.copper_layer_count(), 1);
    assert_eq!(installed.copper_stack().count(), 1);
    assert_eq!(installed.laminate_thickness_nm(), Some(1_635_000));
    assert_eq!(installed.materials()[0].dielectric_strength[0].breakdown_v, 8500);
    assert_eq!(installed.materials()[1].thermal_conductivity[0].conductivity_mw_per_m_k, 125_000);
    let saved = persistence::encode_documents(project.clone()).unwrap();
    let path = persistence::test_board_path(&saved);
    let text = std::str::from_utf8(&saved[&path]).unwrap();
    assert!(text.contains("\"format\": \"pcbcraft-board/103\""), "{text}");
    assert!(text.contains("\"kind\":\"metal_base\""), "{text}");
    let reopened = persistence::decode_documents(&saved).unwrap();
    assert_eq!(reopened.board_setup(), Some(installed));
    assert_eq!(persistence::encode_documents(reopened).unwrap(), saved);

    let mut downgraded = saved.clone();
    downgraded.insert(path, text.replace("pcbcraft-board/103", persistence::CURRENT_BOARD_FORMAT).into_bytes());
    refused_because(&downgraded, "metal-base construction requires board format 103");
    let mut upgraded = before.clone();
    let old_path = persistence::test_board_path(&upgraded);
    let old_text = std::str::from_utf8(&upgraded[&old_path]).unwrap();
    assert!(old_text.contains(persistence::CURRENT_BOARD_FORMAT));
    upgraded.insert(old_path, old_text.replace(persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/103").into_bytes());
    refused_because(&upgraded, "format 103 requires a metal base");

    let profile = SetupProfile::new("Synthetic aluminium".into(), installed.clone(), Default::default()).unwrap();
    let profile_bytes = profile.encode().unwrap();
    assert!(std::str::from_utf8(&profile_bytes).unwrap().contains("pcbcraft-setup-profile/7"));
    for old in ["pcbcraft-setup-profile/3", "pcbcraft-setup-profile/6"] {
        let old_profile = std::str::from_utf8(&profile_bytes).unwrap().replace("pcbcraft-setup-profile/7", old);
        assert!(SetupProfile::decode(old_profile.as_bytes()).unwrap_err().contains("requires setup profile version 7"));
    }
    assert_eq!(SetupProfile::decode(&profile_bytes).unwrap(), profile);
    assert_eq!(installed.with_profile(&profile).unwrap(), *installed);

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let mut empty = Session::default();
    empty.apply("project.new", &json!({"create_board":true})).unwrap();
    reject_because(&mut empty, INITIALIZE_BOARD_SETUP, json!({"copper_layers":1,"expected_revision":1}), "even copper-layer count");
    let mut new = Session::default();
    new.apply("project.new", &json!({})).unwrap();
    let new_revision = new.revision();
    reject_because(
        &mut new,
        "pcb.create_board",
        json!({"metal_base_setup":candidate,"expected_revision":new_revision}),
        "has no parameter `metal_base_setup`",
    );
    apply(&mut new, "pcb.create_board", json!({"setup":candidate}));
    assert_eq!(new.snapshot().unwrap().board_setup().unwrap(), installed);
}

/// Malformed constructions cannot mutate history or produce a partly adopted project.
#[test]
fn metal_base_shape_material_and_tolerance_are_checked() {
    let mut s = session(2);
    let good = aluminium(&s);
    let mut redundant = good.clone();
    redundant["stackup"]["construction"] = json!("metal_base");
    let revision = s.revision();
    reject_because(&mut s, SET_BOARD_SETUP, json!({"setup":redundant,"expected_revision":revision}), "unknown field `construction`");
    for (mut value, path, replacement, reason) in [
        (good.clone(), "/stackup/strata/2", setup(&s)["stackup"]["strata"][2].clone(), "one final metal base"),
        (good.clone(), "/stackup/strata/1", good["stackup"]["strata"][2].clone(), "one thermal dielectric"),
        (good.clone(), "/stackup/strata/1/material/revision", json!(2), "existing pinned material revision"),
        (good.clone(), "/stackup/strata/2/thickness_nm", json!(0), "positive whole number"),
        (good.clone(), "/stackup/strata/2/id", good["stackup"]["strata"][1]["id"].clone(), "non-nil and unique"),
    ] {
        *value.pointer_mut(path).unwrap() = replacement;
        let revision = s.revision();
        reject_because(&mut s, SET_BOARD_SETUP, json!({"setup":value,"expected_revision":revision}), reason);
    }
    let mut candidate = good.clone();
    candidate["stackup"]["strata"][1]["thickness_tolerance_nm"] = json!(100000);
    let revision = s.revision();
    reject_because(&mut s, SET_BOARD_SETUP, json!({"setup":candidate,"expected_revision":revision}), "tolerances must keep thickness positive");
    candidate["stackup"]["strata"][1]["thickness_tolerance_nm"] = json!(99999);
    candidate["stackup"]["strata"][2]["metal"] = json!("copper");
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    s.apply("edit.undo", &json!({})).unwrap();
    let mut one = setup(&s);
    one["stackup"]["strata"].as_array_mut().unwrap().truncate(1);
    let revision = s.revision();
    reject_because(&mut s, SET_BOARD_SETUP, json!({"setup":one,"expected_revision":revision}), "starting and ending with copper");
}

/// Explicit rigid setup commands preserve valid odd layouts; the preset count stays even-only.
#[test]
fn explicit_odd_rigid_stacks_do_not_change_the_preset_contract() {
    let mut s = session(2);
    let mut three = setup(&session(4));
    three["stackup"]["id"] = setup(&s)["stackup"]["id"].clone();
    let removed = three["stackup"]["strata"][4]["layer"].clone();
    three["stackup"]["strata"].as_array_mut().unwrap().drain(3..5);
    three["layers"].as_array_mut().unwrap().retain(|layer| layer["id"] != removed);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":three}));
    assert_eq!(s.snapshot().unwrap().board_setup().unwrap().copper_layer_count(), 3);
    let mut empty = Session::default();
    empty.apply("project.new", &json!({"create_board":true})).unwrap();
    let revision = empty.revision();
    reject_because(&mut empty, INITIALIZE_BOARD_SETUP, json!({"copper_layers":3,"expected_revision":revision}), "even copper-layer count");
    reject_because(
        &mut empty,
        INITIALIZE_BOARD_SETUP,
        json!({"copper_layers":2,"setup":three,"expected_revision":revision}),
        "match the requested copper-layer count",
    );
    let mut new = Session::default();
    new.apply("project.new", &json!({})).unwrap();
    apply(&mut new, "pcb.create_board", json!({"setup":three}));
    assert_eq!(new.snapshot().unwrap().board_setup().unwrap().copper_layer_count(), 3);
}

/// A legacy outline layer kept outside the setup still owns its UUID, on edit and reload.
#[test]
fn metal_base_strata_cannot_shadow_a_separate_outline_layer() {
    let mut s = session(2);
    let snapshot = s.snapshot().unwrap();
    let mut project = snapshot.as_ref().clone();
    let outline_id = Uuid::from_u128(703);
    Arc::make_mut(&mut project.board).drawings = Some(crate::board::drawing::Drawings {
        layers: vec![Layer { id: outline_id, name: "Legacy Outline".into(), purpose: LayerPurpose::Outline, side: None }],
        items: Vec::new(),
    });
    s.open_snapshot(Arc::new(project));
    let candidate = aluminium(&s);
    let revision = s.revision();
    for index in [1, 2] {
        let mut conflict = candidate.clone();
        conflict["stackup"]["strata"][index]["id"] = json!(outline_id);
        reject_because(&mut s, SET_BOARD_SETUP, json!({"setup":conflict,"expected_revision":revision}), "conflicting Board Outline layer");
    }
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let saved = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let path = persistence::test_board_path(&saved);
    assert!(persistence::decode_documents(&saved).is_ok());
    for index in [1, 2] {
        let mut broken = saved.clone();
        let mut board: Value = serde_json::from_slice(&saved[&path]).unwrap();
        board["setup"]["stackup"]["strata"][index]["id"] = json!(outline_id);
        broken.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        refused_because(&broken, "conflicting Board Outline layer");
    }
}

/// A front SMD is valid, but the same placement cannot flip onto the substrate. Front Gerber
/// output never presents the base as copper; PTH features refuse conventional drill export.
#[test]
fn metal_base_guarded_surfaces_and_outputs() {
    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    outline(&mut s);
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
    apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0603","pin_1_pad":1,"x_nm":0,"y_nm":0}));
    let project = s.snapshot().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let placed = view.footprints().next().unwrap();
    let revision = s.revision();
    reject_because(
        &mut s,
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":placed.id,"x_nm":0,"y_nm":0,"rotation":0,"side":"back","expected_revision":revision}),
        "require back copper",
    );
    let mass = view.mass(None, crate::board::mass::LAMINATE_DENSITY_KG_M3).unwrap();
    assert_eq!(mass.bare_board.copper.len(), 1);
    assert!(mass.bare_board.laminate_mass_mg.unavailable.unwrap().contains("metal-base"));
    assert!(!mass.complete && mass.total_mass_mg.is_none());
    let error = s.ipc2581_report(&json!({})).unwrap_err();
    assert!(error.to_string().contains("metal-base stackup"), "{error}");
    let outputs = view.fabrication_outputs().unwrap();
    let copper: Vec<_> = outputs.iter().filter(|file| file.contents.contains("%TF.FileFunction,Copper,")).collect();
    assert_eq!(copper.len(), 1);
    assert!(copper[0].contents.contains("Copper,L1,Top"));
    assert!(!outputs.iter().any(|file| file.name.contains("Bottom") || file.name.ends_with(".drl")));
    // Neither footprint locks nor circular copper select another metal-base envelope.
    let mut locked = project.as_ref().clone();
    let layer = project.board_setup().unwrap().copper_stack().next().unwrap().layer;
    let board = Arc::make_mut(&mut locked.board);
    board.footprints[0].locked = true;
    board.arcs.push(crate::board::arc::ArcTrack {
        id: Uuid::from_u128(704),
        layer,
        width_nm: 250_000,
        center: crate::schematic::Point { x_nm: 0, y_nm: 0 },
        start: crate::schematic::Point { x_nm: 5_000_000, y_nm: 0 },
        end: crate::schematic::Point { x_nm: 0, y_nm: 5_000_000 },
        direction: crate::board::arc::Direction::Clockwise,
    });
    let locked = persistence::encode_documents(Arc::new(locked)).unwrap();
    let path = persistence::test_board_path(&locked);
    let board: Value = serde_json::from_slice(&locked[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/103");
    assert_eq!(board["setup"]["stackup"]["strata"][2]["kind"], "metal_base");
    let mut mismatched = locked.clone();
    let mut alternate = board;
    for header in [persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/35"] {
        alternate["format"] = json!(header);
        mismatched.insert(path.clone(), serde_json::to_vec(&alternate).unwrap());
        refused_because(&mismatched, "metal-base construction requires board format 103");
    }
    alternate["format"] = json!("pcbcraft-board/34");
    alternate.as_object_mut().unwrap().remove("arcs");
    mismatched.insert(path, serde_json::to_vec(&alternate).unwrap());
    refused_because(&mismatched, "metal-base construction requires board format 103");
    let loaded = persistence::decode_documents(&locked).unwrap();
    assert!(loaded.board.footprints()[0].locked);
    assert_eq!(loaded.board.arcs.len(), 1);
    assert_eq!(loaded.board.arcs[0].layer, layer);
    assert_eq!(loaded.board_setup(), project.board_setup());
    assert_eq!(persistence::encode_documents(loaded).unwrap(), locked);
    let mut drilled = session(2);
    let candidate = aluminium(&drilled);
    apply(&mut drilled, SET_BOARD_SETUP, json!({"setup":candidate}));
    apply(&mut drilled, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = drilled.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
    apply(&mut drilled, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    outline(&mut drilled);
    let project = drilled.snapshot().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    assert!(view.fabrication_outputs().unwrap_err().contains("Metal-base drill tooling"));
}

/// The construction header takes precedence without dropping drill limits or waivers.
#[test]
fn metal_base_preserves_hole_limits_and_waivers() {
    use crate::board::rules::{SET_RULES, Values, set_rules_params};
    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let target = s.project().unwrap().board_target().unwrap().board;
    let limits = Values { min_non_plated_drill_nm: 300_000, ..Default::default() };
    s.apply(SET_RULES, &set_rules_params(target, s.revision(), Some(limits))).unwrap();
    let mut saved = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let path = persistence::test_board_path(&saved);
    let mut board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/103");
    assert_eq!(board["rules"]["format"], "pcbcraft-rules/2");
    board["waivers"] = json!([{"id":Uuid::from_u128(7),"kind":"courtyard_overlap","items":["footprint-1","footprint-2"],"at":{"x_nm":0,"y_nm":0},"reason":"Agreed"}]);
    saved.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    let reopened = persistence::decode_documents(&saved).unwrap();
    let encoded = persistence::encode_documents(reopened).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&encoded[&path]).unwrap(), board);
}

/// Single-copper metal-base boards cannot host vias or straight-via teardrops.
#[test]
fn metal_base_refuses_vias_and_via_teardrops() {
    use crate::board::{
        teardrop::{Length, Parameters, Record},
        track::{Track, Via},
    };
    use crate::schematic::Point;
    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    outline(&mut s);
    let project = s.snapshot().unwrap();
    let layer = project.board_setup().unwrap().copper_stack().next().unwrap().layer;
    let center = Point { x_nm: 0, y_nm: 20_000_000 };
    let mut drop = project.as_ref().clone();
    let board = Arc::make_mut(&mut drop.board);
    board.vias.push(Via {
        id: Uuid::from_u128(710),
        net_assignment: None,
        locked: false,
        at: center,
        diameter_nm: 500_000,
        drill_nm: 300_000,
        protection: None,
        span: None,
        stitch_group: None,
        test_points: Default::default(),
    });
    board.tracks.push(Track {
        id: Uuid::from_u128(711),
        locked: false,
        layer,
        width_nm: 100_000,
        start: center,
        end: Point { x_nm: 600_000, y_nm: 20_000_000 },
    });
    let record = Record {
        id: Uuid::from_u128(712),
        via: Uuid::from_u128(710),
        track: Uuid::from_u128(711),
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    board.teardrops.push(record);
    let saved = persistence::encode_documents(Arc::new(drop)).unwrap();
    let path = persistence::test_board_path(&saved);
    let mut board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/103");
    assert_eq!(board["teardrops"], json!([record]));
    refused_because(&saved, "via teardrops are not supported on a single-copper metal-base board");
    let mut mismatched = saved.clone();
    board["format"] = json!(persistence::CURRENT_BOARD_FORMAT);
    mismatched.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    refused_because(&mismatched, "metal-base construction requires board format 103");
    board["format"] = json!("pcbcraft-board/103");
    board.as_object_mut().unwrap().remove("teardrops");
    mismatched.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    refused_because(&mismatched, "vias need at least two copper layers in the board setup");
    board["vias"][0]["span"] = json!({"start":layer,"end":Uuid::from_u128(713)});
    mismatched.insert(path, serde_json::to_vec(&board).unwrap());
    refused_because(&mismatched, "blind and buried vias require board format pcbcraft-board/99");
}

/// Initializing an unconfigured board accepts a single-copper metal-base setup when supplied,
/// while the builder helpers switch cleanly between rigid, aluminium and copper metal bases.
#[test]
fn initialize_board_setup_accepts_single_copper_metal_base_and_builders_switch() {
    let mut empty = Session::default();
    empty.apply("project.new", &json!({"create_board":true})).unwrap();
    let base_draft = BoardSetup::new_board_draft(2).unwrap();
    let al = base_draft.with_metal_base(BaseMetal::Aluminium).unwrap();
    assert!(al.has_metal_base());
    assert_eq!(al.copper_layer_count(), 1);
    assert_eq!(al.with_metal_base(BaseMetal::Aluminium).unwrap(), al);
    let cu = al.with_metal_base(BaseMetal::Copper).unwrap();
    assert!(matches!(cu.stackup().strata.get(2), Some(Stratum::MetalBase { metal: BaseMetal::Copper, .. })));
    let rigid = cu.with_rigid().unwrap();
    assert!(!rigid.has_metal_base());
    assert_eq!(rigid.copper_layer_count(), 2);

    let revision = empty.revision();
    apply(&mut empty, INITIALIZE_BOARD_SETUP, json!({"copper_layers":1,"setup":al}));
    assert_eq!(empty.revision(), revision + 1);
    assert_eq!(empty.snapshot().unwrap().board_setup(), Some(&al));
    empty.apply("edit.undo", &json!({})).unwrap();
    assert!(empty.snapshot().unwrap().board_setup().is_none());
}

/// Metal-base format 103 preserves board-local pad overrides and front board-only footprints,
/// refuses back-side board-only placements, and keeps rigid format selection after switching back.
#[test]
fn metal_base_round_trips_pad_overrides_and_board_only_footprints_in_format_103() {
    use crate::board::padstack::SET_PAD_PROPERTIES;

    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
    apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0603","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let footprint_id = s.inspect()["project"]["board"]["footprints"][0]["id"].as_str().unwrap().to_owned();
    let project = s.snapshot().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let mut revised = view.pad_properties(&footprint_id, "1").unwrap().default.clone();
    revised.width_nm += 100_000;
    apply(&mut s, SET_PAD_PROPERTIES, json!({"footprint":footprint_id,"pad":"1","properties":revised}));

    let mut combined = s.snapshot().unwrap().as_ref().clone();
    let next = combined.highest_id() + 1;
    let mut board_only = combined.board.footprints()[0].clone();
    board_only.id = next;
    board_only.component = 0;
    board_only.board_reference = Some("FID1".into());
    board_only.mapping = Some(Default::default());
    board_only.unconnected_pads = vec!["1".into(), "2".into()];
    board_only.pad_overrides.clear();
    Arc::make_mut(&mut combined.board).footprints.push(board_only);
    combined.numeric_id_high_water = Some(next);
    let combined = Arc::new(combined);
    let saved = persistence::encode_documents(combined.clone()).unwrap();
    let path = persistence::test_board_path(&saved);
    let board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/103");
    assert_eq!(combined.board_write_format(), "pcbcraft-board/103");
    let mut encoder = persistence::DocumentsEncoder::new(combined.clone());
    let stepped = (0..4096).find_map(|_| encoder.step(1).unwrap()).expect("metered save should finish");
    assert_eq!(stepped, saved);
    let reopened = persistence::decode_documents(&saved).unwrap();
    assert!(reopened.board.footprints()[0].pad_overrides.contains_key("1"));
    assert_eq!(reopened.board.footprints()[1].board_reference.as_deref(), Some("FID1"));
    assert_eq!(persistence::encode_documents(reopened).unwrap(), saved);

    // After clearing the last override, format 103 must still carry the format-60 marker.
    let mut cleared = persistence::decode_documents(&saved).unwrap();
    let data = Arc::make_mut(&mut Arc::make_mut(&mut cleared).board);
    data.footprints.pop();
    data.footprints[0].pad_overrides.clear();
    let cleared = persistence::encode_documents(cleared).unwrap();
    let mut cleared = persistence::decode_documents(&cleared).unwrap().as_ref().clone();
    Arc::make_mut(&mut cleared.board).setup = Some(combined.board_setup().unwrap().with_rigid().unwrap());
    assert_eq!(cleared.board_write_format(), "pcbcraft-board/60");

    let mut back_board_only = combined.as_ref().clone();
    Arc::make_mut(&mut back_board_only.board).footprints[1].bottom = true;
    let invalid = persistence::encode_documents(Arc::new(back_board_only)).unwrap();
    refused_because(&invalid, "back-side footprints require back copper");

    let rigid = combined.board_setup().unwrap().with_rigid().unwrap();
    let mut rigid_project = combined.as_ref().clone();
    Arc::make_mut(&mut rigid_project.board).setup = Some(rigid);
    assert_eq!(rigid_project.board_write_format(), "pcbcraft-board/61");
    Arc::make_mut(&mut rigid_project.board).footprints.pop();
    assert_eq!(rigid_project.board_write_format(), "pcbcraft-board/60");
}

/// Configured fabrication recipes on a metal-base board emit only front artwork, omit drill
/// files even when requested, and refuse drilled features even when drill output is unchecked.
#[test]
fn metal_base_configured_fabrication_omits_bottom_and_drill_and_refuses_drilled_features() {
    use crate::board::setup::{LayerPurpose, Side};

    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
    apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0603","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    outline(&mut s);
    let project = s.snapshot().unwrap();
    let board = project.board_target().unwrap().board;
    let layers = project.board_view(project.board_target().unwrap()).unwrap().layers();
    let top = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let front_mask = layers.iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(Side::Front)).unwrap().id;
    let back_mask = layers.iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(Side::Back)).unwrap().id;
    let back_silk = layers.iter().find(|l| l.purpose == LayerPurpose::Silkscreen && l.side == Some(Side::Back)).unwrap().id;
    let params = json!({
        "board": board,
        "configuration": {
            "board": board,
            "name": "Metal Base",
            "file_stem": "mb",
            "units": "mm",
            "gerber_layers": [top, front_mask, back_mask, back_silk],
            "drill": true
        }
    });
    let report = s.execute(crate::EXPORT_FABRICATION, &params).unwrap();
    let names: Vec<&str> = report["fabrication"]["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["mb-Top.gbr", "mb-Mask_Top.gbr"]);
    assert_eq!(report["fabrication"]["drill_census"], Value::Null);

    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0}));
    let tht_symbol = s.inspect()["project"]["schematic"]["symbols"][1]["id"].clone();
    apply(
        &mut s,
        PLACE_FOOTPRINT,
        json!({"symbol":tht_symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":10_000_000,"y_nm":0}),
    );
    let mut gerber_only = params;
    gerber_only["configuration"]["drill"] = json!(false);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let err = s.execute(crate::EXPORT_FABRICATION, &gerber_only).unwrap_err();
    assert!(err.to_string().contains("Metal-base drill tooling"), "{err}");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
}

/// A drill-only recipe works on rigid boards, but cannot produce a metal-base file list or ZIP.
/// Back-only artwork is omitted too. An added test netlist still counts as an output.
#[test]
fn metal_base_rejects_empty_fabrication_selections() {
    let mut s = session(2);
    outline(&mut s);
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut content = json!({"board":board,"name":"Drill only","file_stem":"mb","units":"mm","gerber_layers":[],"drill":true});
    let inline = json!({"configuration":content});
    let files = s.export_fabrication(&inline).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "mb-PTH.drl");

    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let recipe = Uuid::from_u128(703);
    apply(&mut s, crate::board::output_recipe::SET_OUTPUT_RECIPE, json!({"recipe":recipe,"content":content}));
    let layers = s.project().unwrap().board_setup().unwrap().layers();
    let back_mask = layers.iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(Side::Back)).unwrap().id;
    let mut back_only = inline.clone();
    back_only["configuration"]["gerber_layers"] = json!([back_mask]);
    back_only["configuration"]["drill"] = json!(false);
    for params in [inline, json!({"recipe":recipe}), back_only] {
        let err = s.execute(crate::EXPORT_FABRICATION, &params).unwrap_err();
        assert!(matches!(&err, CommandError::Unavailable(message) if message.contains("produce no files")), "{err}");
        let err = s.export_fabrication_archive(&params).unwrap_err();
        assert!(matches!(&err, CommandError::Unavailable(message) if message.contains("produce no files")), "{err}");
    }

    content["test_netlist"] = json!(true);
    let files = s.export_fabrication(&json!({"configuration":content})).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "mb-Netlist.d356");
}

/// A complete default metal-base package passes the Manufacturing preflight: its manifest records
/// the construction, so the omitted bottom copper and drill files are not reported missing. Its
/// top copper and outline stay required, a selected export does not record the construction, and a
/// rigid package still needs both omitted files.
#[test]
fn metal_base_default_package_passes_preflight_without_weakening_rigid_checks() {
    use crate::board::fabrication::{
        Archive, Manifest,
        review::{Finding, Package},
    };

    let mut s = session(2);
    let export = |s: &Session| {
        let archive = s.export_fabrication_archive(&json!({})).unwrap();
        (s.export_fabrication(&json!({})).unwrap(), Package::read(archive.bytes()).unwrap())
    };
    outline(&mut s);
    let (rigid_files, rigid) = export(&s);
    assert!(rigid.findings.is_empty(), "{:#?}", rigid.findings);
    let report = s.execute(crate::EXPORT_FABRICATION, &json!({})).unwrap();
    assert!(report["fabrication"]["manifest"].get("metal_base").is_none());
    let front_only: Vec<_> =
        rigid_files.into_iter().filter(|file| !file.contents.contains("Copper,L2,Bot") && !file.name.ends_with(".drl")).collect();
    let package = Package::read(Archive::new(&front_only).unwrap().bytes()).unwrap();
    assert_eq!(package.findings, [Finding::MissingBottomCopper, Finding::MissingPlatedDrill]);

    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let (files, package) = export(&s);
    assert!(!package.selected_outputs);
    assert!(package.findings.is_empty(), "{:#?}", package.findings);
    let report = s.execute(crate::EXPORT_FABRICATION, &json!({})).unwrap();
    assert_eq!(report["fabrication"]["manifest"]["metal_base"], true);

    for (member, finding) in [("Copper,L1,Top", Finding::MissingTopCopper), ("Profile,NP", Finding::MissingOutline)] {
        let partial: Vec<_> = files.iter().filter(|file| !file.contents.contains(member)).cloned().collect();
        assert_eq!(partial.len() + 1, files.len());
        let mut manifest = Manifest::from_outputs(&partial, false);
        manifest.metal_base = true;
        let package = Package::read(Archive::with_manifest(&partial, &manifest).unwrap().bytes()).unwrap();
        assert_eq!(package.findings, [finding]);
    }

    let board = s.project().unwrap().board_target().unwrap().board;
    let top = s.project().unwrap().board_setup().unwrap().copper_stack().next().unwrap().layer;
    let configuration = json!({"board":board,"name":"Front","file_stem":"front","units":"mm","gerber_layers":[top],"drill":false});
    let report = s.execute(crate::EXPORT_FABRICATION, &json!({"configuration":configuration})).unwrap();
    assert_eq!(report["fabrication"]["manifest"]["selected_outputs"], true);
    assert!(report["fabrication"]["manifest"].get("metal_base").is_none());
}

/// Panel tooling holes are non-plated drill features and must be refused on a metal-base board
/// whether or not the fabrication recipe enables drill output.
#[test]
fn metal_base_refuses_panel_tooling_holes_with_or_without_drill() {
    use crate::board::setup::{LayerPurpose, Side};

    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    outline(&mut s);
    let before = s.snapshot().unwrap();
    let board = before.board_target().unwrap().board;
    let layers = before.board_view(before.board_target().unwrap()).unwrap().layers();
    let top = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let front_mask = layers.iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(Side::Front)).unwrap().id;
    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();
    for drill in [false, true] {
        let params = json!({
            "board": board,
            "configuration": {
                "board": board,
                "name": "Metal Base Panel",
                "file_stem": "mb-panel",
                "units": "mm",
                "gerber_layers": [top, front_mask],
                "drill": drill,
                "panel": {
                    "rows": 1,
                    "columns": 1,
                    "spacing_nm": 0,
                    "rails_nm": [4_000_000, 0, 0, 0],
                    "tooling_holes": [[2_000_000, 2_000_000, 1_000_000]]
                }
            }
        });
        let err = s.execute(crate::EXPORT_FABRICATION, &params).unwrap_err();
        assert!(err.to_string().contains("Metal-base drill tooling"), "drill={drill}: {err}");
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
        assert_eq!(s.inspect()["can_undo"], can_undo);
    }
}

/// Plated-slot pads have no circular drill diameter, yet they are machined through-holes and
/// must be refused on a metal-base board even when a configured recipe omits drill files.
#[test]
fn metal_base_refuses_plated_slot_fabrication_even_with_drill_disabled() {
    use crate::{
        ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT,
        authoring::{Action, Item, Kind, Primitive},
        board::{
            definition::{CopperBinding, PadShape},
            setup::{LayerPurpose, Side},
            slot::PlatedSlot,
        },
        schematic::Point,
    };

    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    editor.execute(editor.revision(), Action::Delete { objects: vec![1, 3] }).unwrap();
    let Primitive::Pad { mut pad } = editor.snapshot().objects[&2].clone() else { panic!("expected a pad") };
    pad.center = Point { x_nm: -4_000_000, y_nm: 0 };
    pad.number = "SH1".into();
    pad.shape = PadShape::Oval;
    pad.width_nm = 1_700_000;
    pad.height_nm = 800_000;
    pad.rotation = 0;
    pad.corner_radius_nm = 0;
    pad.copper = CopperBinding::AllCopper;
    pad.plated_slot = Some(PlatedSlot::new(560_000, 1_560_000, 0).unwrap());
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
    let item = editor.snapshot();
    let footprint = item.export_native().unwrap();
    let manifest = json!({"format":crate::library::LIBRARY_FORMAT,"id":item.library,"name":"Synthetic slotted","license":item.license});

    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    outline(&mut s);
    s.execute(
        "library.load_source",
        &json!({"source":"metal-base-slot","documents":{"library.json":manifest.to_string(),"footprints/slotted.json":footprint.to_string()}}),
    )
    .unwrap();
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let component = s.project().unwrap().components().next().unwrap().id();
    apply(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":item.library,"definition":item.id,"definition_revision":item.revision,"mapping":{"1":"SH1","2":"2"}}),
    );
    apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":10_000_000,"y_nm":10_000_000}));

    let before = s.snapshot().unwrap();
    let view = before.board_view(before.board_target().unwrap()).unwrap();
    let placed = view.footprints().next().unwrap();
    let slot_pad = placed.pads.iter().find(|pad| pad.number == "SH1").unwrap();
    assert!(slot_pad.drill_nm.is_none());
    assert!(slot_pad.plated_slot.is_some());

    let board = before.board_target().unwrap().board;
    let layers = view.layers();
    let top = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let front_mask = layers.iter().find(|l| l.purpose == LayerPurpose::Mask && l.side == Some(Side::Front)).unwrap().id;
    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();
    for drill in [false, true] {
        let params = json!({
            "board": board,
            "configuration": {
                "board": board,
                "name": "Metal Base Slot",
                "file_stem": "mb-slot",
                "units": "mm",
                "gerber_layers": [top, front_mask],
                "drill": drill
            }
        });
        let err = s.execute(crate::EXPORT_FABRICATION, &params).unwrap_err();
        assert!(err.to_string().contains("Metal-base drill tooling"), "drill={drill}: {err}");
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
        assert_eq!(s.inspect()["can_undo"], can_undo);
    }
    let err = s.execute(crate::EXPORT_FABRICATION, &json!({"board": board})).unwrap_err();
    assert!(err.to_string().contains("Metal-base drill tooling"), "{err}");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    assert_eq!(s.inspect()["can_undo"], can_undo);
}

/// Single-copper metal-base boards have no opposite copper layer: `CopperSelector::Opposite`
/// must not resolve to front copper and is refused on pad edits, native reload, and setup switch.
#[test]
fn metal_base_refuses_opposite_copper_selector_on_edit_load_and_setup_switch() {
    use crate::board::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES};
    use crate::schematic::Point;

    let front = Uuid::from_u128(730);
    let back = Uuid::from_u128(731);
    assert_eq!(CopperSelector::Mounting.resolve(&[front], false), Some(front));
    assert_eq!(CopperSelector::Opposite.resolve(&[front], false), None);
    assert_eq!(CopperSelector::Opposite.resolve(&[front], true), None);
    assert_eq!(CopperSelector::Opposite.resolve(&[front, back], false), Some(back));
    assert_eq!(CopperSelector::Opposite.resolve(&[front, back], true), Some(front));

    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
    apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let footprint_id = s.inspect()["project"]["board"]["footprints"][0]["id"].as_str().unwrap().to_owned();
    let before = s.snapshot().unwrap();
    let view = before.board_view(before.board_target().unwrap()).unwrap();
    let default_pad = view.pad_properties(&footprint_id, "1").unwrap().default.clone();
    let mut enlarged = default_pad.land();
    enlarged.width_nm += 200_000;
    enlarged.height_nm += 200_000;

    for feature in [LayerFeature::Shape { land: OffsetLand { geometry: enlarged, offset: Point { x_nm: 0, y_nm: 0 } } }, LayerFeature::Omitted] {
        let mut with_opposite = default_pad.clone();
        with_opposite.pad_stack =
            Some(Box::new(PadStack { copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature }], ..PadStack::default() }));
        let revision = s.revision();
        let can_undo = s.inspect()["can_undo"].clone();
        reject_because(
            &mut s,
            SET_PAD_PROPERTIES,
            json!({"footprint":footprint_id,"pad":"1","properties":with_opposite,"expected_revision":revision}),
            "compatible copper stackup",
        );
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
        assert_eq!(s.inspect()["can_undo"], can_undo);
    }

    let mut saved = persistence::encode_documents(before.clone()).unwrap();
    let path = persistence::test_board_path(&saved);
    let mut board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    let mut opposite_override = default_pad;
    opposite_override.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    board["footprints"][0]["pad_overrides"] = json!({"1": opposite_override});
    saved.insert(path, serde_json::to_vec(&board).unwrap());
    refused_because(&saved, "compatible copper stackup");

    let mut rigid = session(2);
    apply(&mut rigid, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = rigid.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
    apply(&mut rigid, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let fp_id = rigid.inspect()["project"]["board"]["footprints"][0]["id"].as_str().unwrap().to_owned();
    let rigid_snap = rigid.snapshot().unwrap();
    let mut pad = rigid_snap.board_view(rigid_snap.board_target().unwrap()).unwrap().pad_properties(&fp_id, "1").unwrap().default.clone();
    pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    apply(&mut rigid, SET_PAD_PROPERTIES, json!({"footprint":fp_id,"pad":"1","properties":pad}));
    let before_switch = rigid.snapshot().unwrap();
    let switch_rev = rigid.revision();
    let switch_undo = rigid.inspect()["can_undo"].clone();
    let al_candidate = aluminium(&rigid);
    let al_setup: BoardSetup = serde_json::from_value(al_candidate.clone()).unwrap();
    reject_unavailable(
        &mut rigid,
        SET_BOARD_SETUP,
        json!({"setup":al_candidate,"resolve_existing_footprints":true,"expected_revision":switch_rev}),
        "compatible retained surface identities",
    );
    assert_eq!(rigid.revision(), switch_rev);
    assert!(Arc::ptr_eq(&rigid.snapshot().unwrap(), &before_switch));
    assert_eq!(rigid.inspect()["can_undo"], switch_undo);
    let err = crate::board::padstack::validate_topology_change(&before_switch.board, before_switch.board_setup().unwrap(), &al_setup).unwrap_err();
    assert!(err.contains("move a copper land"), "{err}");
}

/// Legacy `opposite_copper` and `PlatedPadStack::resolve` must never alias the single front
/// copper layer on a 1-copper metal-base board.
#[test]
fn metal_base_refuses_legacy_opposite_copper_and_plated_padstack_never_aliases_front() {
    use crate::board::definition::PadShape;
    use crate::board::padstack::{LandGeometry, PlatedPadStack, SET_PAD_PROPERTIES};
    use crate::board::view::{CopperLayers, opposite_land};
    use crate::schematic::Point;

    let mut s = session(2);
    let candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let metal_setup = s.snapshot().unwrap().board_setup().unwrap().clone();
    let front_id = metal_setup.copper_stack().next().unwrap().layer;

    let center = Point { x_nm: 0, y_nm: 0 };
    let front_land = LandGeometry { width_nm: 1_500_000, height_nm: 1_500_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
    let opp_land = LandGeometry { width_nm: 2_400_000, height_nm: 2_400_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
    let with_opposite = PlatedPadStack::new(center, front_land.clone(), Some(opp_land), 800_000).unwrap();
    assert!(with_opposite.resolve(&metal_setup, Point { x_nm: 1_000_000, y_nm: 0 }, 0, false).unwrap_err().contains("two copper layers"));
    let default_only = PlatedPadStack::new(center, front_land, None, 800_000).unwrap();
    let resolved = default_only.resolve(&metal_setup, Point { x_nm: 1_000_000, y_nm: 0 }, 0, false).unwrap();
    assert_eq!(resolved.copper_layers(), &[front_id]);
    assert_eq!(resolved.copper_land_on(front_id).unwrap().size_nm, (1_500_000, 1_500_000));

    apply(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = s.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
    apply(&mut s, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let footprint_id = s.inspect()["project"]["board"]["footprints"][0]["id"].as_str().unwrap().to_owned();
    let before = s.snapshot().unwrap();
    let default_pad = before.board_view(before.board_target().unwrap()).unwrap().pad_properties(&footprint_id, "1").unwrap().default.clone();
    let mut legacy = default_pad;
    let mut opp = legacy.land();
    opp.width_nm += 200_000;
    opp.height_nm += 200_000;
    legacy.opposite_copper = Some(Box::new(opp));

    let layers = CopperLayers::resolve(Some(&metal_setup), legacy.copper, false);
    assert!(opposite_land(&before.board.footprints()[0], &legacy, &layers).is_none());

    let revision = s.revision();
    let can_undo = s.inspect()["can_undo"].clone();
    reject_because(
        &mut s,
        SET_PAD_PROPERTIES,
        json!({"footprint":footprint_id,"pad":"1","properties":legacy,"expected_revision":revision}),
        "compatible copper stackup",
    );
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
    assert_eq!(s.inspect()["can_undo"], can_undo);

    let mut saved = persistence::encode_documents(before.clone()).unwrap();
    let path = persistence::test_board_path(&saved);
    let mut board: Value = serde_json::from_slice(&saved[&path]).unwrap();
    board["footprints"][0]["pad_overrides"] = json!({"1": legacy});
    saved.insert(path, serde_json::to_vec(&board).unwrap());
    refused_because(&saved, "compatible copper stackup");

    let mut rigid = session(2);
    apply(&mut rigid, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = rigid.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
    apply(&mut rigid, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0}));
    let fp_id = rigid.inspect()["project"]["board"]["footprints"][0]["id"].as_str().unwrap().to_owned();
    apply(&mut rigid, SET_PAD_PROPERTIES, json!({"footprint":fp_id,"pad":"1","properties":legacy}));
    let before_switch = rigid.snapshot().unwrap();
    let switch_rev = rigid.revision();
    let switch_undo = rigid.inspect()["can_undo"].clone();
    let al_candidate = aluminium(&rigid);
    let al_setup: BoardSetup = serde_json::from_value(al_candidate.clone()).unwrap();
    reject_unavailable(
        &mut rigid,
        SET_BOARD_SETUP,
        json!({"setup":al_candidate,"resolve_existing_footprints":true,"expected_revision":switch_rev}),
        "compatible retained surface identities",
    );
    assert_eq!(rigid.revision(), switch_rev);
    assert!(Arc::ptr_eq(&rigid.snapshot().unwrap(), &before_switch));
    assert_eq!(rigid.inspect()["can_undo"], switch_undo);
    let err = crate::board::padstack::validate_topology_change(&before_switch.board, before_switch.board_setup().unwrap(), &al_setup).unwrap_err();
    assert!(err.contains("move a copper land"), "{err}");
}

/// Switching an unoccupied rigid board to single-copper metal base must reject copper pour
/// keepouts that reference the removed back copper layer, while preserving front-only keepouts.
#[test]
fn metal_base_refuses_setup_switch_when_pour_keepout_uses_removed_bottom_copper() {
    use crate::board::zones::PourKeepout;
    use crate::schematic::Point;

    let square = vec![
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: 5_000_000, y_nm: 0 },
        Point { x_nm: 5_000_000, y_nm: 5_000_000 },
        Point { x_nm: 0, y_nm: 5_000_000 },
    ];
    let mut s = session(2);
    let setup_before = s.snapshot().unwrap().board_setup().unwrap().clone();
    let front = setup_before.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
    let back = setup_before.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Back)).unwrap().id;

    let mut with_back_keepout = s.snapshot().unwrap().as_ref().clone();
    let back_keepout = PourKeepout { name: "Back keepout".into(), layers: vec![back], points: square.clone(), holes: Vec::new() };
    Arc::make_mut(&mut with_back_keepout.board).pour_keepouts.push(back_keepout);
    let with_back_keepout = Arc::new(with_back_keepout);
    assert!(!Session::needs_board_size_check(None, &with_back_keepout));
    let saved_rigid = persistence::encode_documents(with_back_keepout.clone()).unwrap();
    assert!(persistence::decode_documents(&saved_rigid).is_ok());
    s.open_snapshot(with_back_keepout);

    let candidate = aluminium(&s);
    apply(&mut s, crate::PREVIEW_BOARD_SETUP, json!({"setup":candidate}));
    let preview = s.board_setup_preview().unwrap();
    assert!(!preview.can_apply);
    assert!(preview.refusal.as_ref().is_some_and(|refusal| refusal.message.contains("copper pour keepout")));
    let revision = s.revision();
    reject_because(&mut s, SET_BOARD_SETUP, json!({"setup":candidate,"expected_revision":revision}), "copper pour keepout");

    let mut with_front_keepout = s.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut with_front_keepout.board).pour_keepouts =
        vec![PourKeepout { name: "Front keepout".into(), layers: vec![front], points: square, holes: Vec::new() }];
    s.open_snapshot(Arc::new(with_front_keepout));
    let front_candidate = aluminium(&s);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":front_candidate}));
    let saved_metal = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = persistence::decode_documents(&saved_metal).unwrap();
    assert_eq!(persistence::encode_documents(reopened).unwrap(), saved_metal);
}

/// Switching from metal-base back to rigid picks a guaranteed-unique back copper layer name
/// even when technical layers already occupy `"Bottom"`, `"Bottom copper"`, and numbered variants.
#[test]
fn with_rigid_picks_unique_bottom_copper_name_when_bottom_names_are_taken() {
    let al = BoardSetup::new_board_draft(2).unwrap().with_metal_base(BaseMetal::Aluminium).unwrap();
    let mut layers = al.layers().to_vec();
    for (offset, name) in ["Bottom", "bottom copper", "Bottom copper 2"].into_iter().enumerate() {
        layers.push(Layer { id: Uuid::from_u128(740 + offset as u128), name: name.into(), purpose: LayerPurpose::User, side: None });
    }
    let occupied = BoardSetup::try_from(SetupRecords { materials: al.materials().to_vec(), layers, stackup: al.stackup().clone() }).unwrap();
    let rigid = occupied.with_rigid().unwrap();
    assert!(!rigid.has_metal_base());
    assert_eq!(rigid.copper_layer_count(), 2);
    let back = rigid.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Back)).unwrap();
    assert_eq!(back.name, "Bottom copper 3");
}

/// Rigid jumper waivers keep format 100 while metal-base boards use format 103 and preserve
/// jumper waivers and outline-tied planes without weakening format 100, 101, 102 or 103 gates.
#[test]
fn rigid_jumper_waiver_uses_format_100_and_metal_base_jumper_waiver_uses_format_103() {
    let jumper_waiver = json!([{
        "id": Uuid::from_u128(9),
        "kind": "jumper_nets",
        "items": ["footprint-1"],
        "at": {"x_nm": 0, "y_nm": 0},
        "reason": "Reviewed",
        "jumper_conflict": vec![7u8; 32],
    }]);

    // Rigid board with a jumper waiver saves and reopens as pcbcraft-board/100.
    let rigid = session(2);
    let mut rigid_saved = persistence::encode_documents(rigid.snapshot().unwrap()).unwrap();
    let rigid_path = persistence::test_board_path(&rigid_saved);
    let mut rigid_board: Value = serde_json::from_slice(&rigid_saved[&rigid_path]).unwrap();
    rigid_board["format"] = json!("pcbcraft-board/100");
    rigid_board["waivers"] = jumper_waiver.clone();
    rigid_saved.insert(rigid_path.clone(), serde_json::to_vec(&rigid_board).unwrap());
    let reopened_rigid = persistence::decode_documents(&rigid_saved).unwrap();
    let encoded_rigid = persistence::encode_documents(reopened_rigid).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&encoded_rigid[&rigid_path]).unwrap(), rigid_board);
    let mut rigid_too_old = rigid_saved.clone();
    let mut older = rigid_board.clone();
    older["format"] = json!("pcbcraft-board/99");
    rigid_too_old.insert(rigid_path.clone(), serde_json::to_vec(&older).unwrap());
    refused_because(&rigid_too_old, "jumper waivers require board format pcbcraft-board/100");
    let mut rigid_too_new = rigid_saved.clone();
    older["format"] = json!("pcbcraft-board/103");
    rigid_too_new.insert(rigid_path, serde_json::to_vec(&older).unwrap());
    refused_because(&rigid_too_new, "format 103 requires a metal base");

    // Aluminium metal-base board with a jumper waiver saves and reopens as pcbcraft-board/103.
    let mut metal = session(2);
    let candidate = aluminium(&metal);
    apply(&mut metal, SET_BOARD_SETUP, json!({"setup":candidate}));
    let mut metal_saved = persistence::encode_documents(metal.snapshot().unwrap()).unwrap();
    let metal_path = persistence::test_board_path(&metal_saved);
    let mut metal_board: Value = serde_json::from_slice(&metal_saved[&metal_path]).unwrap();
    assert_eq!(metal_board["format"], "pcbcraft-board/103");
    metal_board["waivers"] = jumper_waiver;
    metal_saved.insert(metal_path.clone(), serde_json::to_vec(&metal_board).unwrap());
    let reopened_metal = persistence::decode_documents(&metal_saved).unwrap();
    let encoded_metal = persistence::encode_documents(reopened_metal).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&encoded_metal[&metal_path]).unwrap(), metal_board);
    let mut metal_downgraded = metal_saved.clone();
    metal_board["format"] = json!("pcbcraft-board/100");
    metal_downgraded.insert(metal_path.clone(), serde_json::to_vec(&metal_board).unwrap());
    refused_because(&metal_downgraded, "metal-base construction requires board format 103");

    // Aluminium metal-base board with an outline-tied plane zone saves and reopens as pcbcraft-board/103.
    outline(&mut metal);
    for x_nm in [0, 25_400_000] {
        apply(&mut metal, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x_nm,"y_nm":0}));
    }
    let sym_ids: Vec<_> = metal.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    apply(&mut metal, crate::CONNECT_PINS, json!({"from":{"symbol":sym_ids[0],"terminal":"1"},"to":{"symbol":sym_ids[1],"terminal":"1"}}));
    apply(&mut metal, crate::nets::PROMOTE, json!({"anchor":{"symbol":sym_ids[0],"terminal":"1"}}));
    let net = metal.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["id"].clone();
    let target = metal.project().unwrap().board_target().unwrap().board;
    let layer = metal.project().unwrap().board_setup().unwrap().copper_stack().next().unwrap().layer;
    let preview_args = json!({
        "board": target,
        "layer": layer,
        "net": net,
        "options": crate::board::zones::Options::default(),
        "pullback_nm": 500_000,
        "tie_to_outline": true,
        "expected_revision": metal.revision(),
    });
    let review: crate::board::plane_zone::PlaneZoneReview =
        serde_json::from_value(metal.execute(crate::board::plane_zone::PREVIEW_PLANE_ZONE, &preview_args).unwrap()).unwrap();
    let mut apply_args = preview_args;
    apply_args["acceptance"] = json!(review.acceptance);
    metal.execute(crate::board::plane_zone::APPLY_PLANE_ZONE, &apply_args).unwrap();
    let tied_saved = persistence::encode_documents(metal.snapshot().unwrap()).unwrap();
    let mut tied_board: Value = serde_json::from_slice(&tied_saved[&metal_path]).unwrap();
    assert_eq!(tied_board["format"], "pcbcraft-board/103");
    assert_eq!(tied_board["zones"][0]["outline_tie"]["pullback_nm"], 500_000);
    let reopened_tied = persistence::decode_documents(&tied_saved).unwrap();
    assert_eq!(persistence::encode_documents(reopened_tied).unwrap(), tied_saved);
    let mut tied_downgraded = tied_saved.clone();
    tied_board["format"] = json!("pcbcraft-board/101");
    tied_downgraded.insert(metal_path.clone(), serde_json::to_vec(&tied_board).unwrap());
    refused_because(&tied_downgraded, "metal-base construction requires board format 103");
    let mut tied_drifted = tied_saved.clone();
    let mut drifted_board: Value = serde_json::from_slice(&tied_saved[&metal_path]).unwrap();
    drifted_board["zones"][0]["points"][0]["x_nm"] = json!(0);
    tied_drifted.insert(metal_path, serde_json::to_vec(&drifted_board).unwrap());
    refused_because(&tied_drifted, "points do not match its outline_tie pullback");
}
