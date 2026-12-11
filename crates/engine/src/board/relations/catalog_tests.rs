use super::{
    commands::*,
    probes::{Op, trace},
    tests::*,
    *,
};
use crate::{
    Session,
    board::{
        self, clipboard,
        definition::{Artwork, CopperBinding, FootprintDefinition, GraphicPurpose, GraphicRect, PadShape},
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
        track::{
            ADD_VIA,
            tests::{copper_layers, route, view},
        },
        update,
    },
    library_graphics::{Fill, Geometry, Graphic},
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value, json};
use std::sync::Arc;

fn pin(s: &Session) -> FootprintDefinition {
    let p = s.project().unwrap();
    p.board.definitions[&p.board.footprints()[0].key().unwrap()].as_ref().clone()
}

fn stage(s: &mut Session, d: FootprintDefinition, mapping: Value) {
    let (library, definition, revision) = d.key();
    let mut p = s.project().unwrap().clone();
    let component = p.board.footprints()[0].component;
    Arc::make_mut(&mut p.board).definitions.insert(d.key(), Arc::new(d));
    // Only the independent test asset is injected; native assignment, accepted ECO,
    // correspondence, disclosure and publication remain production operations.
    s.project = Some(Arc::new(p));
    run(s, crate::ASSIGN_FOOTPRINT, json!({"component":format!("component-{component}"),"library":library,"definition":definition,"definition_revision":revision,"mapping":mapping})).unwrap();
}

fn eco(s: &mut Session, choices: Value) -> Value {
    run(s, update::PREVIEW_UPDATE, choices).unwrap()["board_update_preview"].clone()
}

fn apply(s: &mut Session, p: &Value) {
    let ids = |key| p["relation_detail"][key].as_array().unwrap().iter().map(|row| row["id"].clone()).collect::<Vec<_>>();
    let checked = s.checked_eco_candidate().unwrap().clone();
    run(s, update::APPLY_UPDATE, json!({"plan_token":p["plan_token"],"accept_loss":ids("losses"),"confirm_remaps":ids("remaps")})).unwrap();
    assert!(Arc::ptr_eq(&checked, &s.snapshot().unwrap()));
}

/// Verify ECO pad correspondence, loss disclosure, and explicit remap/keep-lost/repick choice binding across pad mutations.
#[test]
fn a_cat_ref_native_correspondence_pad_changes_and_choice_binding() {
    for case in ["same_pin", "move", "remove", "round", "swap", "copper_binding", "keep_lost", "repick"] {
        let mut s = fixture(true);
        let f = pick(&mut s, 0, "pad.center", Some("1"));
        let id = add(&mut s, "horizontal", origin(), f.clone());
        let authored = s.project().unwrap().board.relations.as_ref().unwrap().relations[0].value.unwrap();
        let mut d = pin(&s);
        let mut mapping = json!({"1":"1","2":"2"});
        if case != "same_pin" && case != "swap" {
            d.revision += 1;
        }
        match case {
            "move" | "keep_lost" | "repick" => d.pads[0].center.x_nm += 200_000,
            "remove" => {
                d.pads[0].number = "3".into();
                mapping["1"] = json!("3");
            }
            "round" => {
                d.pads[0].shape = PadShape::Circle;
                d.pads[0].height_nm = d.pads[0].width_nm;
                d.pads[0].corner_radius_nm = 0;
            }
            "swap" => {
                mapping = json!({"1":"2","2":"1"});
            }
            "copper_binding" => {
                d.pads[0].copper = CopperBinding::AllCopper;
                d.pads[0].drill_nm = Some(100_000);
            }
            _ => {}
        }
        if case == "same_pin" {
            let fp = s.project().unwrap().board.footprints()[0].id;
            let report = reviewed(
                &mut s,
                crate::SET_FOOTPRINT_TRANSFORM,
                json!({"footprint":format!("footprint-{fp}"),"x_nm":5_000_000,"y_nm":1_000_000,"rotation":90}),
            );
            assert_eq!(report["disclosure"]["losses"], json!([]));
            assert_eq!(report["disclosure"]["remaps"], json!([]));
            run(&mut s, APPLY, decision(&report)).unwrap();
            assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["refs"][1], f);
            continue;
        }
        stage(&mut s, d, mapping);
        let first = eco(&mut s, json!({}));
        let detail = &first["relation_detail"];
        let corresponds = ["move", "keep_lost", "repick"].contains(&case);
        assert_eq!(detail["losses"].as_array().unwrap().len(), usize::from(!corresponds), "{case}");
        assert_eq!(detail["remaps"].as_array().unwrap().len(), usize::from(corresponds), "{case}");
        if matches!(case, "keep_lost" | "repick") {
            let candidate = s.checked_eco_candidate().unwrap().clone();
            let mut lookup = Session::default();
            lookup.open_snapshot(candidate);
            let replacement = pick(&mut lookup, 0, "pad.center", Some("2"));
            let choice = if case == "keep_lost" { json!({"kind":"keep_lost"}) } else { json!({"kind":"repick","reference":replacement}) };
            let preview = |choice: Value| json!({"remap_choices":[{"relation":id,"pick":1,"choice":choice}]});
            let explicit = eco(&mut s, preview(json!({"kind":"correspond"})));
            assert_ne!(explicit["intent_digest"], first["intent_digest"]);
            assert_eq!(explicit["relation_detail"]["remaps"][0]["new"], detail["remaps"][0]["new"]);
            assert!(explicit["relation_detail"]["remaps"][0].get("binding_change").is_none());
            let latest = eco(&mut s, preview(choice));
            assert_ne!(latest["intent_digest"], explicit["intent_digest"]);
            unchanged(&mut s, |s| {
                run(s, update::APPLY_UPDATE, json!({"plan_token":first["plan_token"],"accept_loss":[],"confirm_remaps":[detail["remaps"][0]["id"]]}))
            });
            unchanged(&mut s, |s| run(s, update::PREVIEW_UPDATE, preview(json!({"kind":"repick","reference":f}))));
            assert_eq!(s.board_update_report().unwrap(), latest);
            if case == "repick" {
                assert_eq!(latest["relation_detail"]["remaps"][0]["new"], replacement);
            }
            apply(&mut s, &latest);
        } else {
            if !corresponds {
                unchanged(&mut s, |s| {
                    run(s, update::PREVIEW_UPDATE, json!({"remap_choices":[{"relation":id,"pick":1,"choice":{"kind":"correspond"}}]}))
                });
                assert_eq!(s.board_update_report().unwrap(), first);
            }
            apply(&mut s, &first);
        }
        let status = if !corresponds || case == "keep_lost" { "lost" } else { "reference" };
        let result = run(&mut s, LIST, json!({})).unwrap();
        assert_eq!(result["relations"][0]["status"], status);
        if matches!(case, "move" | "repick") {
            let signed = result["relations"][0]["measure"]["signed_nm"].as_i64().unwrap();
            assert_ne!(signed, authored);
            let saved = bytes(&s);
            let path = crate::persistence::test_board_path(&saved);
            let document: Value = serde_json::from_slice(&saved[&path]).unwrap();
            let row = &document["relations"]["relations"][0];
            // Automatic correspondence updates the exact address, not the authored literal.
            // Deliberate re-pick, in contrast, writes the newly measured magnitude and side.
            let (value, side) = if case == "move" { (authored, 1) } else { (signed.abs(), signed.signum()) };
            assert_eq!(row["value"], value);
            assert_eq!(row["side"], side);
        }
    }
}

/// A real terminal-map ECO changes the meaning of an offered land, not its address
/// or geometry. Only a deliberate, separately confirmed re-pick adopts it.
#[test]
fn a_cat_ref_checked_eco_same_address_repick_requires_binding_consent() {
    let mut s = fixture(false);
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    run(&mut s, update::INITIALIZE_BASELINE, json!({})).unwrap();
    let f = pick(&mut s, 0, "pad.center", Some("1"));
    let stable = pick(&mut s, 1, "pad.center", Some("1"));
    let row = add(&mut s, "horizontal", origin(), f.clone());
    let stable_row = add(&mut s, "horizontal", origin(), stable.clone());
    let at = view(&s).footprints().next().unwrap().pads.iter().find(|p| p.number == "1").unwrap().center;
    let layer = copper_layers(&s)[0];
    // A single-ended stub on the changed land is safe under either terminal mapping.
    route(&mut s, layer, &[at, Point { x_nm: at.x_nm, y_nm: at.y_nm + 2_000_000 }]).unwrap();
    run(&mut s, ADD_VIA, json!({"at":{"x_nm":-30_000_000,"y_nm":-30_000_000}})).unwrap();
    let initial_rows = run(&mut s, LIST, json!({})).unwrap();
    let find_row = |result: &Value| result["relations"].as_array().unwrap().iter().position(|r| r["id"] == row).unwrap();
    let measurement = initial_rows["relations"][find_row(&initial_rows)]["measure"].clone();
    let placed = &s.project().unwrap().board.footprints()[0];
    let (library, definition, revision) = placed.key().unwrap();
    let component = format!("component-{}", placed.component);
    run(
        &mut s,
        crate::ASSIGN_FOOTPRINT,
        json!({"component":component,"library":library,"definition":definition,"definition_revision":revision,"mapping":{"1":"2","2":"1"}}),
    )
    .unwrap();
    let base = s.snapshot().unwrap();
    let before = bytes(&s);
    let cursors = (s.revision(), s.undo.len());
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let prior = eco(&mut s, json!({}));
    let lost_candidate = s.checked_eco_candidate().unwrap().clone();
    assert_eq!(prior["relation_detail"]["losses"], json!([{"id":row,"refs":[origin(),f],"last_resolved":measurement["witnesses"]}]));
    assert_eq!(prior["relation_detail"]["remaps"], json!([]));
    let mut lookup = Session::default();
    lookup.open_snapshot(lost_candidate.clone());
    let offered = pick(&mut lookup, 0, "pad.center", Some("1"));
    assert_eq!(offered, f);
    let preview = |relation: &Value, choice: Value| json!({"remap_choices":[{"relation":relation,"pick":1,"choice":choice}]});
    let repick = |reference: Value| json!({"kind":"repick","reference":reference});
    let mut absent = offered.clone();
    absent["pad"] = json!("99");
    for (args, error_text) in [
        (preview(&row, json!({"kind":"correspond"})), "that correspondence is no longer offered"),
        (preview(&stable_row, repick(stable)), "re-picking the same reference requires a changed pad binding"),
        (preview(&row, repick(absent)), "The replacement pick is not available."),
    ] {
        let error = unchanged(&mut s, |s| run(s, update::PREVIEW_UPDATE, args));
        assert!(error.to_string().contains(error_text), "{error}");
        assert_eq!(s.board_update_report().unwrap(), prior);
        assert!(Arc::ptr_eq(s.checked_eco_candidate().unwrap(), &lost_candidate));
    }
    let review = eco(&mut s, preview(&row, repick(offered)));
    assert_ne!(review["intent_digest"], prior["intent_digest"]);
    assert_ne!(review["plan_token"], prior["plan_token"]);
    assert_eq!(review["relation_detail"]["losses"], json!([]));
    let remaps = review["relation_detail"]["remaps"].as_array().unwrap();
    assert_eq!(remaps.len(), 1);
    let remap_id = &remaps[0]["id"];
    assert_eq!(
        remaps[0],
        json!({"id":remap_id,"relation":row,"pick":1,"old":f,"new":f,
            "before":measurement["witnesses"][1],"after":measurement["witnesses"][1],
            "binding_change":{"old":{"terminal":"1","explicitly_unconnected":false},"new":{"terminal":"2","explicitly_unconnected":false}}
        })
    );
    let candidate = s.checked_eco_candidate().unwrap().clone();
    let token = &review["plan_token"];
    for args in [
        json!({"plan_token":prior["plan_token"],"accept_loss":[row],"confirm_remaps":[]}),
        json!({"plan_token":token,"accept_loss":[]}),
        json!({"plan_token":token,"confirm_remaps":[remap_id]}),
        json!({"plan_token":token,"accept_loss":[],"confirm_remaps":[]}),
        json!({"plan_token":token,"accept_loss":[],"confirm_remaps":[row]}),
        json!({"plan_token":token,"accept_loss":[row],"confirm_remaps":[remap_id]}),
    ] {
        unchanged(&mut s, |s| run(s, update::APPLY_UPDATE, args));
        assert_eq!(s.board_update_report().unwrap(), review);
        assert!(Arc::ptr_eq(s.checked_eco_candidate().unwrap(), &candidate));
    }
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &base));
    assert_eq!((s.revision(), s.undo.len()), cursors);
    assert_eq!(bytes(&s), before);
    assert!(observer.0.lock().unwrap().is_empty());
    let decisions = json!({"plan_token":token,"accept_loss":[],"confirm_remaps":[remap_id]});
    let expected = encode_documents(candidate.clone()).unwrap();
    let (_, ops) = trace(|| run(&mut s, update::APPLY_UPDATE, decisions.clone()).unwrap());
    assert_eq!(ops, [Op::Publish(transaction::RelationStage::Outer)]);
    assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &candidate));
    assert_eq!((s.revision(), s.undo.len()), (cursors.0 + 1, cursors.1 + 1));
    assert_eq!(bytes(&s), expected);
    assert_eq!(transaction::certify(candidate.clone()).unwrap(), review["candidate_digest"].as_str().unwrap());
    unchanged(&mut s, |s| run(s, update::APPLY_UPDATE, decisions));
    let events = observer.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(Arc::ptr_eq(&candidate, &events[0].project));

    let reopened = decode_documents(&expected).unwrap();
    let poses = |p: &crate::Project| p.board.footprints().iter().map(|f| (f.id, f.x_nm, f.y_nm, f.rotation, f.bottom)).collect::<Vec<_>>();
    assert_eq!(poses(&reopened), poses(&base));
    assert_eq!(reopened.board.tracks, base.board.tracks);
    assert_eq!(reopened.board.vias, base.board.vias);
    let pin = crate::schematic::PinNumber::new("1").unwrap();
    assert_eq!(base.board.footprints()[0].component_pin(pin).unwrap().1, "1");
    assert_eq!(reopened.board.footprints()[0].component_pin(pin).unwrap().1, "2");
    assert_eq!(reopened.board.footprints()[0].key(), base.board.footprints()[0].key());
    lookup.open_snapshot(reopened);
    let rows = run(&mut lookup, LIST, json!({})).unwrap();
    let reopened_row = &rows["relations"][find_row(&rows)];
    assert_eq!(reopened_row["status"], "reference");
    assert_eq!(reopened_row["refs"], json!([origin(), f]));
    assert_eq!(reopened_row["measure"], measurement);
    assert_eq!(bytes(&lookup), expected);
}

/// Verify curved pads omit edge/corner features and courtyard changes (artwork, duplicate rects, reorder) disclose loss.
#[test]
fn a_cat_ref_curved_pad_and_courtyard_public_offering_and_correspondence() {
    for case in ["artwork", "duplicate_rect", "reorder"] {
        let mut s = fixture(false);
        let mut d = pin(&s);
        let court = GraphicRect {
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: 0, y_nm: 0 },
            width_nm: 3_000_000,
            height_nm: 4_000_000,
            rotation: 0,
            height_min_nm: None,
            height_max_nm: None,
        };
        let mut silk = court.clone();
        silk.purpose = GraphicPurpose::Silkscreen;
        d.graphics = vec![court.clone(), silk];
        d.pads[0].shape = PadShape::Circle;
        d.pads[0].height_nm = d.pads[0].width_nm;
        d.pads[0].corner_radius_nm = 0;
        d.pads[1].shape = PadShape::Oval;
        d.pads[1].height_nm = d.pads[1].width_nm + 200_000;
        d.pads[1].corner_radius_nm = 0;
        d.revision += 1;
        let old = s.project().unwrap().board.footprints()[0].clone();
        let component = format!("component-{}", old.component);
        run(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[format!("footprint-{}",old.id)]})).unwrap();
        stage_for_unplaced(&mut s, &component, d.clone());
        run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":old.x_nm,"y_nm":old.y_nm})).unwrap();
        let index = 2;
        run(&mut s, update::INITIALIZE_BASELINE, json!({})).unwrap();
        let fp = s.project().unwrap().board.footprints()[index].id;
        let offered = |s: &mut Session| run(s, FEATURES, json!({"fp":format!("footprint-{fp}")})).unwrap()["features"].as_array().unwrap().clone();
        let rows = offered(&mut s);
        let count = |rows: &[Value], tag| rows.iter().filter(|r| r["reference"]["tag"] == tag).count();
        assert_eq!(count(&rows, "pad.center"), 2);
        assert_eq!(count(&rows, "pad.edge"), 0);
        assert_eq!(count(&rows, "pad.corner"), 0);
        assert_eq!(count(&rows, "courtyard.edge"), 4);
        let edge = pick(&mut s, index, "courtyard.edge", None);
        add(&mut s, "point_edge", origin(), edge);
        d.revision += 1;
        match case {
            "artwork" => {
                d.artwork.push(Artwork {
                    purpose: GraphicPurpose::Courtyard,
                    graphic: Graphic {
                        geometry: Geometry::Line { from: Point { x_nm: 0, y_nm: 0 }, to: Point { x_nm: 1000, y_nm: 0 } },
                        stroke_nm: 1000,
                        fill: Fill::None,
                    },
                    height_min_nm: None,
                    height_max_nm: None,
                });
            }
            "duplicate_rect" => d.graphics.push(court),
            _ => d.graphics.swap(0, 1),
        }
        stage_for_unplaced(&mut s, &component, d);
        let r = eco(&mut s, json!({}));
        assert_eq!(r["relation_detail"]["losses"].as_array().unwrap().len(), 1);
        assert_eq!(r["relation_detail"]["remaps"], json!([]));
        apply(&mut s, &r);
        assert_eq!(count(&offered(&mut s), "courtyard.edge"), if case == "reorder" { 4 } else { 0 });
    }
}

fn stage_for_unplaced(s: &mut Session, component: &str, d: FootprintDefinition) {
    stage_for(s, component, d, json!({"1":"1","2":"2"}));
}

fn stage_for(s: &mut Session, component: &str, d: FootprintDefinition, mapping: Value) {
    let (library, definition, revision) = d.key();
    let mut p = s.project().unwrap().clone();
    Arc::make_mut(&mut p.board).definitions.insert(d.key(), Arc::new(d));
    s.project = Some(Arc::new(p));
    run(
        s,
        crate::ASSIGN_FOOTPRINT,
        json!({"component":component,"library":library,"definition":definition,"definition_revision":revision,"mapping":mapping}),
    )
    .unwrap();
}

/// Verify an explicit ECO choice on one pick fails with `lost_reference` when the other pick of the relation is lost.
#[test]
fn a_cat_ref_explicit_eco_pick_cannot_disappear_into_other_pick_loss() {
    let mut s = fixture(true);
    let a = pick(&mut s, 0, "pad.center", Some("1"));
    let b = pick(&mut s, 1, "pad.center", Some("1"));
    let row = add(&mut s, "horizontal", a.clone(), b.clone());
    let before = run(&mut s, LIST, json!({})).unwrap();
    let mut da = pin(&s);
    let mut db: FootprintDefinition = board::definition::basic_components("resistor-0603").unwrap().as_ref().clone();
    da.revision += 1;
    db.revision += 1;
    db.pads.iter_mut().find(|p| p.number == "1").unwrap().number = "3".into();
    let component = format!("component-{}", s.project().unwrap().board.footprints()[1].component);
    stage(&mut s, da, json!({"1":"1","2":"2"}));
    stage_for(&mut s, &component, db, json!({"1":"3","2":"2"}));
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let prior = eco(&mut s, json!({}));
    let candidate = s.checked_eco_candidate().unwrap().clone();
    assert_eq!(prior["relation_detail"]["losses"], json!([{"id":row,"refs":[a,b],"last_resolved":before["relations"][0]["measure"]["witnesses"]}]));
    assert_eq!(prior["relation_detail"]["remaps"], json!([]));
    let mut lookup = Session::default();
    lookup.open_snapshot(candidate.clone());
    let replacement = pick(&mut lookup, 0, "pad.center", Some("2"));
    for choice in [json!({"kind":"correspond"}), json!({"kind":"repick","reference":replacement})] {
        let error = unchanged(&mut s, |s| run(s, update::PREVIEW_UPDATE, json!({"remap_choices":[{"relation":row,"pick":0,"choice":choice}]})));
        assert_eq!(error.details()["reason"], "lost_reference");
        assert_eq!(s.board_update_report().unwrap(), prior);
        assert!(Arc::ptr_eq(s.checked_eco_candidate().unwrap(), &candidate));
    }
    unchanged(&mut s, |s| run(s, update::APPLY_UPDATE, json!({"plan_token":prior["plan_token"],"accept_loss":[],"confirm_remaps":[]})));
    assert!(observer.0.lock().unwrap().is_empty());
    apply(&mut s, &prior);
    assert_eq!(observer.0.lock().unwrap().len(), 1);
    assert_eq!(transaction::certify(s.snapshot().unwrap()).unwrap(), prior["candidate_digest"].as_str().unwrap());
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "lost");
}

/// Verify an explicit ECO correspondence choice on one relation preserves another relation's default loss and consent IDs.
#[test]
fn a_cat_ref_explicit_eco_choice_does_not_capture_another_rows_default_loss() {
    let mut s = fixture(true);
    let a = pick(&mut s, 0, "pad.edge", Some("1"));
    let b = pick(&mut s, 1, "pad.edge", Some("1"));
    let center = pick(&mut s, 0, "pad.center", Some("1"));
    let lost = add(&mut s, "gap", a.clone(), b);
    let selected = add(&mut s, "horizontal", origin(), center);
    let reference: Reference = serde_json::from_value(a).unwrap();
    let mut d = pin(&s);
    d.revision += 1;
    d.pads.iter_mut().find(|p| p.number == "1").unwrap().rotation = 90;
    stage(&mut s, d, json!({"1":"1","2":"2"}));
    let prior = eco(&mut s, json!({}));
    let candidate = s.checked_eco_candidate().unwrap();
    assert_ne!(catalog::correspondence(s.project().unwrap(), &catalog::Resolver::new(candidate), &reference).unwrap(), reference);
    assert_eq!(prior["relation_detail"]["losses"][0]["id"], lost);
    let reviewed = eco(&mut s, json!({"remap_choices":[{"relation":selected,"pick":1,"choice":{"kind":"correspond"}}]}));
    let detail = &reviewed["relation_detail"];
    assert_eq!(detail["losses"], prior["relation_detail"]["losses"]);
    assert_eq!(detail["remaps"].as_array().unwrap().len(), 1);
    assert_eq!(detail["remaps"][0]["relation"], selected);
    let remap = &detail["remaps"][0]["id"];
    unchanged(&mut s, |s| run(s, update::APPLY_UPDATE, json!({"plan_token":reviewed["plan_token"],"accept_loss":[remap],"confirm_remaps":[lost]})));
    apply(&mut s, &reviewed);
    let result = run(&mut s, LIST, json!({})).unwrap();
    let rows = result["relations"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["id"] == lost && r["status"] == "lost"));
    assert!(rows.iter().any(|r| r["id"] == selected && r["status"] == "reference" && r["refs"][1] == detail["remaps"][0]["new"]));
}

/// Verify ECO preview discloses changed poses of unreferenced footprints and publishes the exact certified snapshot.
#[test]
fn a_preview_edge_eco_discloses_changed_unreferenced_package_pose() {
    let mut s = fixture(true);
    let retained = pick(&mut s, 1, "fp.origin", None);
    add(&mut s, "horizontal", origin(), retained);
    let previous = s.project().unwrap().board.footprints().to_vec();
    let mut d = pin(&s);
    d.revision += 1;
    stage(&mut s, d, json!({"1":"1","2":"2"}));
    let observer: Arc<Observe> = Arc::default();
    s.observe_edits(Some(observer.clone()));
    let report = eco(&mut s, json!({}));
    let f = &previous[0];
    assert_eq!(
        report["relation_detail"],
        json!({"losses":[],"remaps":[],"poses":[{"fp":f.id,"x_nm":f.x_nm,"y_nm":f.y_nm,"rotation":f.rotation,"bottom":f.bottom}]})
    );
    let candidate = s.checked_eco_candidate().unwrap().clone();
    let next = candidate.board.footprints();
    assert_ne!(&next[0], f);
    assert_eq!(next[1..], previous[1..]);
    assert!(observer.0.lock().unwrap().is_empty());
    let expected = crate::persistence::encode_documents(candidate.clone()).unwrap();
    apply(&mut s, &report);
    assert_eq!(bytes(&s), expected);
    assert_eq!(transaction::certify(s.snapshot().unwrap()).unwrap(), report["candidate_digest"].as_str().unwrap());
    let events = observer.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(Arc::ptr_eq(&candidate, &events[0].project));
}

/// Verify a flat pad edge lost during an ECO stays lost even after a later ECO restores the original footprint shape.
#[test]
fn a_cat_ref_vanished_flat_at_same_pose_stays_lost_when_restored() {
    let mut s = fixture(true);
    let original = pin(&s);
    let edge = pick(&mut s, 0, "pad.edge", Some("1"));
    let point = pick(&mut s, 1, "fp.origin", None);
    add(&mut s, "point_edge", edge.clone(), point);
    let witnesses = run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["witnesses"].clone();
    let pose = s.project().unwrap().board.footprints()[0].clone();
    let mut round = original.clone();
    let pad = round.pads.iter_mut().find(|p| p.number == "1").unwrap();
    pad.shape = PadShape::RoundedRectangle;
    pad.height_nm = pad.width_nm;
    pad.corner_radius_nm = pad.width_nm / 2;
    round.revision += 1;
    let mapping = json!({"1":"1","2":"2"});
    stage(&mut s, round, mapping.clone());
    let p = eco(&mut s, json!({}));
    assert_eq!(p["relation_detail"]["losses"][0]["last_resolved"], witnesses);
    apply(&mut s, &p);
    stage(&mut s, original, mapping);
    let p = eco(&mut s, json!({}));
    assert_eq!(p["relation_detail"]["losses"], json!([]));
    assert_eq!(p["relation_detail"]["remaps"], json!([]));
    assert_eq!(
        p["relation_detail"]["poses"],
        json!([{"fp":pose.id,"x_nm":pose.x_nm,"y_nm":pose.y_nm,"rotation":pose.rotation,"bottom":pose.bottom}])
    );
    run(&mut s, update::APPLY_UPDATE, json!({"plan_token":p["plan_token"]})).unwrap();
    assert_eq!(s.project().unwrap().board.footprints()[0], pose);
    assert_eq!(pick(&mut s, 0, "pad.edge", Some("1")), edge);
    let rows = run(&mut s, LIST, json!({})).unwrap();
    assert_eq!(rows["relations"][0]["status"], "lost");
    assert_eq!(rows["relations"][0]["last_resolved"], witnesses);
    assert!(rows["relations"][0].get("measure").is_none());
}

/// Verify replacing a deleted footprint at the same coordinates creates a new body ID requiring an explicit repick.
#[test]
fn a_cat_ref_same_position_replacement_is_new_body_and_needs_repick() {
    let mut s = fixture(false);
    let f = s.project().unwrap().board.footprints()[0].clone();
    let old = pick(&mut s, 0, "fp.origin", None);
    let id = add(&mut s, "horizontal", origin(), old.clone());
    let args = json!({"items":{"footprints":[format!("footprint-{}", f.id)]}});
    let prior = reviewed(&mut s, clipboard::DELETE, args.clone());
    let live = reviewed(&mut s, clipboard::DELETE, args);
    unchanged(&mut s, |s| run(s, APPLY, decision(&prior)));
    run(&mut s, APPLY, decision(&live)).unwrap();
    run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{}",f.component),"x_nm":f.x_nm,"y_nm":f.y_nm})).unwrap();
    let new = pick(&mut s, 2, "fp.origin", None);
    assert_ne!(old["fp"], new["fp"]);
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "lost");
    unchanged(&mut s, |s| run(s, EDIT, json!({"id":id,"edit":{"repick":{"kind":"horizontal","refs":[origin(),old]}}})));
    run(&mut s, EDIT, json!({"id":id,"edit":{"repick":{"kind":"horizontal","refs":[origin(),new]}}})).unwrap();
    let result = run(&mut s, LIST, json!({})).unwrap();
    assert_eq!(result["relations"][0]["status"], "reference");
    assert_eq!(result["relations"][0]["refs"][1], new);
    assert_eq!(s.project().unwrap().board.footprints()[2].x_nm, f.x_nm);
}

/// Catalog enumeration must carry the selected pad through all nine rectangular features.
#[test]
fn feature_catalog_projects_each_pad_once_without_named_searches() {
    for count in [32_usize, board::definition::MAX_PADS] {
        let mut s = fixture(false);
        let old = s.project().unwrap().board.footprints()[0].clone();
        let mut assignment = board::assignment::Assignment::from_placement(&old).unwrap();
        let mut d = pin(&s);
        d.revision += 1;
        assignment.definition_revision = d.revision;
        let template = d.pads[0].clone();
        d.pads = (0..count)
            .map(|i| {
                let mut p = template.clone();
                p.number = (i + 1).to_string();
                p.shape = PadShape::Rectangle;
                p.corner_radius_nm = 0;
                p.center = Point { x_nm: i64::try_from(i % 32).unwrap() * 1_000_000, y_nm: i64::try_from(i / 32).unwrap() * 1_000_000 };
                p
            })
            .collect();
        d.validate().unwrap();
        assignment.unconnected_pads = d.pads.iter().skip(2).map(|p| p.number.clone()).collect();
        run(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[format!("footprint-{}",old.id)]})).unwrap();
        s.assign_native_footprint(assignment, Arc::new(d)).unwrap();
        run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":format!("component-{}", old.component),"x_nm":50_000_000,"y_nm":50_000_000}))
            .unwrap();
        let id = s.project().unwrap().board.footprints().last().unwrap().id;
        let (response, ops) = probes::trace_catalog(|| run(&mut s, FEATURES, json!({"fp":format!("footprint-{id}")})).unwrap());
        assert_eq!(ops.iter().filter(|op| **op == Op::CatalogPad).count(), count);
        assert!(!ops.contains(&Op::NamedPadLookup));
        let rows = response["features"].as_array().unwrap();
        assert_eq!(rows.len(), 1 + 9 * count + 4); // Origin, pads, courtyard.
        let resolver = catalog::Resolver::new(s.project().unwrap());
        for i in [0, count / 2, count - 1] {
            for row in &rows[1 + 9 * i..1 + 9 * (i + 1)] {
                assert_eq!(row["reference"]["pad"], (i + 1).to_string());
                let reference = serde_json::from_value(row["reference"].clone()).unwrap();
                assert_eq!(row["witness"], json!(catalog::resolve(&resolver, &reference).unwrap()));
            }
        }
    }
}

fn rect_pad_fixture() -> (Session, usize, String) {
    let mut s = fixture(false);
    let mut d = pin(&s);
    d.pads[0].shape = PadShape::Rectangle;
    d.pads[0].corner_radius_nm = 0;
    d.revision += 1;
    assert!(d.validate().is_ok());
    let old = s.project().unwrap().board.footprints()[0].clone();
    let component = format!("component-{}", old.component);
    run(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[format!("footprint-{}", old.id)]})).unwrap();
    stage_for_unplaced(&mut s, &component, d);
    run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":old.x_nm,"y_nm":old.y_nm})).unwrap();
    let index = 2;
    let fp = format!("footprint-{}", s.project().unwrap().board.footprints()[index].id);
    (s, index, fp)
}

/// Verify board-local pad overrides update live corner/edge witnesses, reset cleanly to defaults, and track Undo/rounding.
#[test]
fn a_cat_ref_pad_override_updates_witnesses_measures_and_resets_cleanly() {
    let (mut s, _index, fp) = rect_pad_fixture();
    let find_feature = |s: &mut Session, reference: &Value| {
        run(s, FEATURES, json!({"fp":fp})).unwrap()["features"].as_array().unwrap().iter().find(|item| &item["reference"] == reference).cloned()
    };
    let corner_ref = run(&mut s, FEATURES, json!({"fp":fp})).unwrap()["features"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| {
            let r = &item["reference"];
            (r["tag"] == "pad.corner" && r["pad"] == "1" && r["corner"] == "ur").then(|| r.clone())
        })
        .unwrap();
    let edge_ref = run(&mut s, FEATURES, json!({"fp":fp})).unwrap()["features"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| {
            let r = &item["reference"];
            (r["tag"] == "pad.edge" && r["pad"] == "1" && r["side"] == "right").then(|| r.clone())
        })
        .unwrap();
    let corner_id = add(&mut s, "horizontal", origin(), corner_ref.clone());
    let edge_id = add(&mut s, "point_edge", origin(), edge_ref.clone());
    let row_by_id = |s: &mut Session, id: &Value| {
        run(s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().iter().find(|row| &row["id"] == id).cloned().unwrap()
    };
    let initial_corner = row_by_id(&mut s, &corner_id);
    let initial_edge = row_by_id(&mut s, &edge_id);
    let initial_corner_at = initial_corner["measure"]["witnesses"][1]["at"].clone();
    let initial_edge_w = initial_edge["measure"]["witnesses"][1].clone();
    assert_eq!(find_feature(&mut s, &corner_ref).unwrap()["witness"]["at"], initial_corner_at);
    assert_eq!(find_feature(&mut s, &edge_ref).unwrap()["witness"], initial_edge_w);

    let mut widened = view(&s).pad_properties(&fp, "1").unwrap().default.clone();
    widened.width_nm += 400_000;
    widened.height_nm += 200_000;
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":widened})).unwrap();

    let after_corner = row_by_id(&mut s, &corner_id);
    let after_edge = row_by_id(&mut s, &edge_id);
    let expected_x = initial_corner_at["x_nm"].as_i64().unwrap() + 200_000;
    let expected_y = initial_corner_at["y_nm"].as_i64().unwrap() - 100_000;
    assert_eq!(after_corner["measure"]["signed_nm"], initial_corner["measure"]["signed_nm"].as_i64().unwrap() + 200_000);
    assert_eq!(after_corner["measure"]["witnesses"][1]["at"], json!({"x_nm":expected_x,"y_nm":expected_y}));
    assert_eq!(find_feature(&mut s, &corner_ref).unwrap()["witness"]["at"], json!({"x_nm":expected_x,"y_nm":expected_y}));
    assert_eq!(after_edge["measure"]["signed_nm"], initial_edge["measure"]["signed_nm"].as_i64().unwrap() + 200_000);
    assert_eq!(after_edge["measure"]["witnesses"][1], find_feature(&mut s, &edge_ref).unwrap()["witness"]);
    assert_eq!(after_edge["measure"]["witnesses"][1]["a"]["x_nm"], expected_x);
    assert_eq!(after_edge["measure"]["witnesses"][1]["b"]["x_nm"], expected_x);

    // Resetting the board-local override returns both live relations and feature catalog to default geometry.
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":null})).unwrap();
    assert_eq!(row_by_id(&mut s, &corner_id)["measure"]["witnesses"][1]["at"], initial_corner_at);
    assert_eq!(row_by_id(&mut s, &edge_id)["measure"]["witnesses"][1], initial_edge_w);
    assert_eq!(find_feature(&mut s, &corner_ref).unwrap()["witness"]["at"], initial_corner_at);

    // Undo restores the widened override and its live witnesses.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(row_by_id(&mut s, &corner_id)["measure"]["witnesses"][1]["at"], json!({"x_nm":expected_x,"y_nm":expected_y}));

    // Removing the corner relation lets a RoundedRectangle override succeed directly and trim the edge flat.
    run(&mut s, DELETE, json!({"ids":[corner_id]})).unwrap();
    let mut rounded = widened.clone();
    rounded.shape = PadShape::RoundedRectangle;
    rounded.corner_radius_nm = 100_000;
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":rounded})).unwrap();
    let trimmed = row_by_id(&mut s, &edge_id)["measure"]["witnesses"][1].clone();
    assert_eq!(trimmed, find_feature(&mut s, &edge_ref).unwrap()["witness"]);
    assert_eq!(trimmed["a"]["y_nm"], after_edge["measure"]["witnesses"][1]["a"]["y_nm"].as_i64().unwrap() + 100_000);
    assert_eq!(trimmed["b"]["y_nm"], after_edge["measure"]["witnesses"][1]["b"]["y_nm"].as_i64().unwrap() - 100_000);
}

/// Verify feature-removing pad overrides refuse direct edits with `would_lose` and apply atomically via preview/consent.
#[test]
fn a_cat_ref_pad_override_loss_refuses_direct_and_previews_atomically() {
    let (mut s, index, fp) = rect_pad_fixture();
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    let corner = pick(&mut s, index, "pad.corner", Some("1"));
    let edge = pick(&mut s, index, "pad.edge", Some("1"));
    let center = pick(&mut s, index, "pad.center", Some("1"));
    let corner_id = add(&mut s, "horizontal", origin(), corner);
    let edge_id = add(&mut s, "point_edge", origin(), edge);
    let initial_rows = run(&mut s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    let corner_witnesses = initial_rows.iter().find(|r| r["id"] == corner_id).unwrap()["measure"]["witnesses"].clone();
    let edge_witnesses = initial_rows.iter().find(|r| r["id"] == edge_id).unwrap()["measure"]["witnesses"].clone();

    let default = view(&s).pad_properties(&fp, "1").unwrap().default.clone();
    let mut circle = default.clone();
    circle.shape = PadShape::Circle;
    circle.height_nm = circle.width_nm;
    circle.corner_radius_nm = 0;

    let mut oval = default.clone();
    oval.shape = PadShape::Oval;
    oval.height_nm = oval.width_nm + 200_000;
    oval.corner_radius_nm = 0;

    let mut rotated = default.clone();
    rotated.rotation = 45;

    let mut rounded = default.clone();
    rounded.shape = PadShape::RoundedRectangle;
    rounded.corner_radius_nm = 50_000;

    let mut omitted = default.clone();
    omitted.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
        mounting_mask: Some(LayerFeature::Shape { land: OffsetLand { geometry: default.land(), offset: Point { x_nm: 0, y_nm: 0 } } }),
        ..PadStack::default()
    }));

    // A polygon's rectangular envelope is not a set of pickable rectangle corners or edges.
    let mut polygon = default.clone();
    polygon.shape = PadShape::Polygon {
        points: [Point { x_nm: -200_000, y_nm: -200_000 }, Point { x_nm: 200_000, y_nm: -200_000 }, Point { x_nm: 0, y_nm: 200_000 }].into(),
        stroke_nm: 0,
    };
    polygon.update_polygon_envelope();
    assert!(polygon.valid());
    for candidate in [&circle, &oval, &rotated, &rounded, &omitted, &polygon] {
        let err = unchanged(&mut s, |s| run(s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":candidate})));
        assert!(matches!(err, crate::CommandError::RelationRefused { reason, .. } if reason == "would_lose"), "{err:?}");
    }

    // Preview + repick one relation to pad.center while accepting loss on the other.
    let circle_args = json!({"footprint":fp,"pad":"1","properties":circle});
    let repick_preview = run(
        &mut s,
        PREVIEW,
        json!({
            "intent": {"command": SET_PAD_PROPERTIES, "params": circle_args},
            "remap_choices": [{"relation": corner_id, "pick": 1, "choice": {"kind": "repick", "reference": center}}]
        }),
    )
    .unwrap()["relation_preview"]
        .clone();
    assert_eq!(repick_preview["disclosure"]["losses"].as_array().unwrap().len(), 1);
    assert_eq!(repick_preview["disclosure"]["losses"][0]["id"], edge_id);
    assert_eq!(repick_preview["disclosure"]["losses"][0]["last_resolved"], edge_witnesses);
    assert_eq!(repick_preview["disclosure"]["remaps"].as_array().unwrap().len(), 1);
    assert!(repick_preview["disclosure"]["remaps"][0]["id"].is_string());
    assert_eq!(repick_preview["disclosure"]["remaps"][0]["relation"], corner_id);

    // Missing consent refuses atomically with snapshot, revision, and Undo/Redo unchanged.
    unchanged(&mut s, |s| run(s, APPLY, json!({"token": repick_preview["token"], "accept_loss": [], "confirm_remaps": []})));
    run(&mut s, APPLY, decision(&repick_preview)).unwrap();

    let rows = run(&mut s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    let after_corner = rows.iter().find(|r| r["id"] == corner_id).unwrap();
    let after_edge = rows.iter().find(|r| r["id"] == edge_id).unwrap();
    assert_eq!(after_corner["status"], "reference");
    assert_eq!(after_corner["refs"][1], center);
    assert_eq!(after_edge["status"], "lost");
    assert_eq!(after_edge["last_resolved"], edge_witnesses);
    assert!(after_edge.get("measure").is_none());

    let offered = run(&mut s, FEATURES, json!({"fp":fp})).unwrap()["features"].as_array().unwrap().clone();
    let count_pad1 = |tag: &str| offered.iter().filter(|r| r["reference"]["tag"] == tag && r["reference"]["pad"] == "1").count();
    assert_eq!(count_pad1("pad.center"), 1);
    assert_eq!(count_pad1("pad.corner"), 0);
    assert_eq!(count_pad1("pad.edge"), 0);

    // Undo and verify plain accept_loss marks both relations Lost preserving last_resolved.
    s.apply("edit.undo", &Value::Null).unwrap();
    let loss_preview = reviewed(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":circle}));
    assert_eq!(loss_preview["disclosure"]["losses"].as_array().unwrap().len(), 2);
    run(&mut s, APPLY, decision(&loss_preview)).unwrap();
    let rows = run(&mut s, LIST, json!({})).unwrap()["relations"].as_array().unwrap().clone();
    let lost_corner = rows.iter().find(|r| r["id"] == corner_id).unwrap();
    assert_eq!(lost_corner["status"], "lost");
    assert_eq!(lost_corner["last_resolved"], corner_witnesses);
}

/// Verify a rectangular board-local override on a circular pad exposes corner/edge features and refuses unreviewed reset.
#[test]
fn a_cat_ref_pad_override_exposes_rectangle_features_from_circle_pad() {
    let mut s = fixture(false);
    let mut d = pin(&s);
    d.pads[0].shape = PadShape::Circle;
    d.pads[0].height_nm = d.pads[0].width_nm;
    d.pads[0].corner_radius_nm = 0;
    d.revision += 1;
    let old = s.project().unwrap().board.footprints()[0].clone();
    let component = format!("component-{}", old.component);
    run(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[format!("footprint-{}", old.id)]})).unwrap();
    stage_for_unplaced(&mut s, &component, d);
    run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":old.x_nm,"y_nm":old.y_nm})).unwrap();
    let index = 2;
    let fp = format!("footprint-{}", s.project().unwrap().board.footprints()[index].id);
    let count_pad1 = |s: &mut Session, tag: &str| {
        run(s, FEATURES, json!({"fp":fp})).unwrap()["features"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["reference"]["tag"] == tag && r["reference"]["pad"] == "1")
            .count()
    };
    assert_eq!(count_pad1(&mut s, "pad.center"), 1);
    assert_eq!(count_pad1(&mut s, "pad.corner"), 0);
    assert_eq!(count_pad1(&mut s, "pad.edge"), 0);

    let mut rect = view(&s).pad_properties(&fp, "1").unwrap().default.clone();
    rect.shape = PadShape::Rectangle;
    rect.width_nm = 800_000;
    rect.height_nm = 600_000;
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":rect})).unwrap();
    assert_eq!(count_pad1(&mut s, "pad.corner"), 4);
    assert_eq!(count_pad1(&mut s, "pad.edge"), 4);

    let corner = pick(&mut s, index, "pad.corner", Some("1"));
    let edge = pick(&mut s, index, "pad.edge", Some("1"));
    add(&mut s, "horizontal", origin(), corner);
    add(&mut s, "point_edge", origin(), edge);

    // Resetting back to the circular default while referenced refuses atomically.
    let err = unchanged(&mut s, |s| run(s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":null})));
    assert!(matches!(err, crate::CommandError::RelationRefused { reason, .. } if reason == "would_lose"), "{err:?}");
}

/// Verify SMD and PTH pad-stack overrides (offset lands, back flip, inner omission, asymmetric faces) resolve and check correspondence accurately.
#[test]
fn a_cat_ref_pad_stack_resolution_and_same_land_correspondence() {
    // Part A: SMD pad_stack overrides (mask-only keeps geometry; mounting copper offset shifts witnesses).
    let (mut s, index, fp) = rect_pad_fixture();
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    let corner_ref = run(&mut s, FEATURES, json!({"fp":fp})).unwrap()["features"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| {
            let r = &item["reference"];
            (r["tag"] == "pad.corner" && r["pad"] == "1" && r["corner"] == "ur").then(|| r.clone())
        })
        .unwrap();
    let corner_id = add(&mut s, "horizontal", origin(), corner_ref.clone());
    let base_at = run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["witnesses"][1]["at"].clone();

    let default = view(&s).pad_properties(&fp, "1").unwrap().default.clone();
    let mut mask_only = default.clone();
    mask_only.pad_stack = Some(Box::new(PadStack { mounting_mask: Some(LayerFeature::Omitted), ..PadStack::default() }));
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":mask_only})).unwrap();
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["witnesses"][1]["at"], base_at);

    let mut offset_mounting = default.clone();
    offset_mounting.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Mounting,
            feature: LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: default.width_nm + 200_000, height_nm: default.height_nm, ..default.land() },
                    offset: Point { x_nm: 150_000, y_nm: -50_000 },
                },
            },
        }],
        ..PadStack::default()
    }));
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":offset_mounting})).unwrap();
    let shifted_at = run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["witnesses"][1]["at"].clone();
    assert_eq!(shifted_at["x_nm"], base_at["x_nm"].as_i64().unwrap() + 250_000);
    assert_eq!(shifted_at["y_nm"], base_at["y_nm"].as_i64().unwrap() - 50_000);

    // Flipping the footprint to the bottom side mirrors the offset mounting land identically to BoardView.
    let placed = s.project().unwrap().board.footprints()[index].clone();
    run(
        &mut s,
        crate::SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":fp,"x_nm":placed.x_nm,"y_nm":placed.y_nm,"rotation":placed.rotation,"side":"back"}),
    )
    .unwrap();
    let view_stack = view(&s).footprint(&fp).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().stack.unwrap();
    let back_land = view_stack.copper[0].1.as_ref().unwrap();
    let relation_at = run(&mut s, LIST, json!({})).unwrap()["relations"][0]["measure"]["witnesses"][1]["at"].clone();
    assert_eq!(relation_at, json!({"x_nm": back_land.corners[1].x_nm, "y_nm": back_land.corners[1].y_nm}));
    run(&mut s, DELETE, json!({"ids":[corner_id]})).unwrap();

    // Part B: PTH (AllCopper) 4-layer stackup, uniform inner omission vs asymmetric opposite land, and ECO same_land.
    let mut s = fixture(false);
    run(&mut s, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4,"resolve_existing_footprints":true})).unwrap();
    let mut pth = pin(&s);
    pth.pads[0].shape = PadShape::Rectangle;
    pth.pads[0].corner_radius_nm = 0;
    pth.pads[0].center.x_nm = -1_270_000;
    pth.pads[1].center.x_nm = 1_270_000;
    pth.pads[0].copper = CopperBinding::AllCopper;
    pth.pads[0].width_nm = 1_400_000;
    pth.pads[0].height_nm = 1_000_000;
    pth.pads[0].drill_nm = Some(300_000);
    pth.revision += 1;
    assert!(pth.validate().is_ok());
    let old = s.project().unwrap().board.footprints()[0].clone();
    let component = format!("component-{}", old.component);
    run(&mut s, crate::DELETE_FOOTPRINTS, json!({"footprints":[format!("footprint-{}", old.id)]})).unwrap();
    stage_for_unplaced(&mut s, &component, pth.clone());
    run(&mut s, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":old.x_nm,"y_nm":old.y_nm})).unwrap();
    run(&mut s, update::INITIALIZE_BASELINE, json!({})).unwrap();
    let index = 2;
    let fp = format!("footprint-{}", s.project().unwrap().board.footprints()[index].id);
    let edge = pick(&mut s, index, "pad.edge", Some("1"));
    let edge_id = add(&mut s, "point_edge", origin(), edge);

    // Non-functional inner pad removal keeps a single uniform outer copper land.
    let mut inner_omitted = view(&s).pad_properties(&fp, "1").unwrap().default.clone();
    inner_omitted.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Inner { index: 1 }, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":inner_omitted})).unwrap();
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "reference");

    // Distinct opposite copper land makes layer-unqualified pad.edge ambiguous -> direct refusal, preview discloses loss.
    let mut dual_face = view(&s).pad_properties(&fp, "1").unwrap().default.clone();
    dual_face.opposite_copper = Some(LandGeometry { width_nm: 1_800_000, ..dual_face.land() });
    let err = unchanged(&mut s, |s| run(s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":dual_face})));
    assert!(matches!(err, crate::CommandError::RelationRefused { reason, .. } if reason == "would_lose"), "{err:?}");
    let preview = reviewed(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":dual_face}));
    assert_eq!(preview["disclosure"]["losses"].as_array().unwrap().len(), 1);
    run(&mut s, APPLY, decision(&preview)).unwrap();
    let offered = run(&mut s, FEATURES, json!({"fp":fp})).unwrap()["features"].as_array().unwrap().clone();
    assert_eq!(offered.iter().filter(|r| r["reference"]["tag"] == "pad.center" && r["reference"]["pad"] == "1").count(), 1);
    assert_eq!(offered.iter().filter(|r| r["reference"]["tag"] == "pad.corner" && r["reference"]["pad"] == "1").count(), 0);
    assert_eq!(offered.iter().filter(|r| r["reference"]["tag"] == "pad.edge" && r["reference"]["pad"] == "1").count(), 0);

    // Reset override, author pad.center, and verify ECO same_land detects padstack changes vs legacy equivalence.
    run(&mut s, DELETE, json!({"ids":[edge_id]})).unwrap();
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint":fp,"pad":"1","properties":null})).unwrap();
    let center = pick(&mut s, index, "pad.center", Some("1"));
    add(&mut s, "horizontal", origin(), center);

    let mut with_opposite = pth.clone();
    with_opposite.format = crate::board::definition::PADSTACK_FORMAT.into();
    with_opposite.revision += 1;
    with_opposite.pads[0].opposite_copper = Some(LandGeometry { width_nm: 1_800_000, ..with_opposite.pads[0].land() });
    assert!(with_opposite.validate().is_ok());
    stage_for_unplaced(&mut s, &component, with_opposite.clone());
    let r1 = eco(&mut s, json!({}));
    assert_eq!(r1["relation_detail"]["losses"].as_array().unwrap().len(), 1);
    assert_eq!(r1["relation_detail"]["remaps"], json!([]));
    apply(&mut s, &r1);

    // Re-author on the legacy opposite_copper revision and migrate to equivalent pad_stack -> same_land proposes remap.
    let center_legacy = pick(&mut s, index, "pad.center", Some("1"));
    let center_id = add(&mut s, "horizontal", origin(), center_legacy);
    let mut adopted = with_opposite.clone();
    adopted.format = crate::board::definition::LAYER_PADSTACK_FORMAT.into();
    adopted.revision += 1;
    adopted.pads[0].adopt_legacy_stack();
    assert!(adopted.validate().is_ok());
    stage_for_unplaced(&mut s, &component, adopted);
    let r2 = eco(&mut s, json!({}));
    assert_eq!(r2["relation_detail"]["losses"], json!([]));
    assert_eq!(r2["relation_detail"]["remaps"].as_array().unwrap().len(), 1);
    assert!(r2["relation_detail"]["remaps"][0]["id"].is_string());
    assert_eq!(r2["relation_detail"]["remaps"][0]["relation"], center_id);
    apply(&mut s, &r2);
}
