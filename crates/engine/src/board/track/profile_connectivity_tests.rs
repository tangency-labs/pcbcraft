use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CHECK_DESIGN, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL, REFILL_ZONES,
    Session, UNFILL_ZONES,
    board::{view::BoardTarget, zones::ADD_ZONE},
    net_labels,
    nets::PROMOTE,
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const PAD_AT: Point = point(4_000_000, 8_000_000);
const VIA_AT: Point = point(23_000_000, 8_000_000);

const fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn rect(x0: i64, y0: i64, x1: i64, y1: i64) -> [Point; 4] {
    [point(x0, y0), point(x1, y0), point(x1, y1), point(x0, y1)]
}

/// Author through the same revision-checked command path as the public replay.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error:?}"));
}

/// Explicitly refill the current board and compare private profile connectivity with public
/// inspection. Return the ordinary DRC report; none of these calls may change the authored bytes.
fn observe(session: &mut Session, target: BoardTarget, via: Uuid, case: &str, expected: bool) -> Value {
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let board_params = json!({"board":target.board});
    let refill = session.execute(REFILL_ZONES, &board_params).unwrap();
    assert_eq!(refill["zone_fill"]["result"]["state"], "ready", "{case}: {refill}");

    let view = session.project().unwrap().board_view(target).unwrap();
    let completed = view.completed_zone_fill();
    let fill = completed.as_ref().map(|(_, fill)| fill.as_ref());
    let active_fill = fill.expect("the explicit refill must provide current zones");
    assert_eq!(active_fill.zones.len(), 2, "{case}");
    assert!(active_fill.zones.iter().all(|zone| !zone.islands.is_empty()), "{case}");
    let physical = super::profile_pad_connections(view, fill, || Ok(())).unwrap_or_else(|error| panic!("{case}: {error}"));
    assert_eq!(physical, BTreeMap::from([(via, Some(expected))]), "{case}: nominal profile connectivity");

    // This fixture is edited and inspected repeatedly. Start each assertion with a cold cache.
    *session.project().unwrap().via_contacts.lock().unwrap() = None;
    let inspection = session.inspect();
    assert_eq!(inspection["project"]["boards"][0]["vias"][0]["id"], json!(via), "{case}");
    assert!(session.project().unwrap().via_contacts.lock().unwrap().is_none(), "ordinary inspection never runs the profile query");

    let reply = session.execute(crate::board::via_nets::INSPECT_VIA_CONTACTS, &json!({"board":target.board,"vias":[via]})).unwrap();
    assert_eq!(reply["fill_state"], "ready", "{case}");
    assert_eq!(reply["vias"], json!([{"id":via,"connected_to_pad":expected}]), "{case}");

    let mut drc = session.execute(CHECK_DESIGN, &board_params).unwrap();
    assert_eq!(session.revision(), revision, "{case}: derived calls must not create edits");
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before, "{case}: derived calls must not change authored documents");
    drc["design_check"].take()
}

/// Prepare the same command-authored accepted through land and four-layer rectangular stock.
fn stock_fixture() -> (Session, BoardTarget, [Uuid; 4], Uuid) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Stock connectivity replay","create_board":true})).unwrap();
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let board = target.board;
    let sheet = project.sheet_target().sheet;
    edit(&mut session, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":4}));
    let layers = session.project().unwrap().board_setup().unwrap().layers();
    let layer = |name| layers.iter().find(|layer| layer.name == name).unwrap().id;
    let (outline, top, inner_2, bottom) = (layer("Board Outline"), layer("Top"), layer("Inner 2"), layer("Bottom"));
    edit(&mut session, ADD_DRAWING, json!({"board":board,"layer":outline,"points":rect(0, 0, 30_000_000, 20_000_000),"closed":true}));
    edit(&mut session, PLACE_SYMBOL, json!({"sheet":sheet,"definition":"resistor","x_nm":0,"y_nm":0}));
    let symbol = session.project().unwrap().symbols()[0].id();
    edit(
        &mut session,
        PLACE_FOOTPRINT,
        json!({"board":board,"sheet":sheet,"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"2","2":"1"},
               "x_nm":2_730_000,"y_nm":8_000_000}),
    );
    edit(&mut session, net_labels::ADD, json!({"sheet":sheet,"style":"local","name":"GND","x_nm":-5_080_000,"y_nm":0}));
    edit(&mut session, PROMOTE, json!({"board":board,"sheet":sheet,"anchor":{"symbol":symbol,"terminal":"1"}}));
    let nets = session.project().unwrap().inspect_net_registry().unwrap();
    let net = Uuid::parse_str(nets["nets"][0]["id"].as_str().unwrap()).unwrap();
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    (session, target, [outline, top, inner_2, bottom], net)
}

/// Port the public #937 replay: an inner profile cut severs the only Bottom bridge, and a
/// separate Bottom bypass restores contact without repairing the original edge violation.
#[test]
fn stock_connectivity_intact_severed_and_bypass() {
    let (mut session, target, [outline, top, inner_2, bottom], net) = stock_fixture();
    let board = target.board;
    edit(&mut session, ADD_TRACKS, json!({"board":board,"layer":bottom,"points":[PAD_AT,VIA_AT],"width_nm":250_000}));
    let original_track = session.project().unwrap().board_view(target).unwrap().tracks()[0].id;
    let net_target = json!({"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net});
    edit(&mut session, ADD_VIA, json!({"board":board,"at":VIA_AT,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let via = session.project().unwrap().board_view(target).unwrap().vias()[0].id;
    // The same-net pours overlap in projection, but never share a layer or a plated contact.
    for (layer, points) in [(top, rect(2_000_000, 7_000_000, 15_000_000, 12_000_000)), (inner_2, rect(10_000_000, 7_000_000, 24_000_000, 12_000_000))]
    {
        edit(
            &mut session,
            ADD_ZONE,
            json!({"board":board,"layer":layer,"net":net,"points":points,"options":{
                "connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,
                "min_island_area_nm2":0,"remove_unconnected_islands":false
            }}),
        );
    }

    let revision = session.revision();
    let before_intact = encode_documents(session.snapshot().unwrap()).unwrap();
    let unfilled = session.project().unwrap().board_view(target).unwrap();
    assert!(unfilled.completed_zone_fill().is_none());
    let zones_free = super::profile_pad_connections(unfilled, None, || Ok(())).unwrap();
    assert_eq!(zones_free[&via], Some(true), "a connection proven without zone copper stays proven without fill");
    assert!(unfilled.completed_zone_fill().is_none(), "the private report must not implicitly refill");

    let intact = observe(&mut session, target, via, "intact", true);
    assert_eq!(intact["counts"], json!({}));
    assert_eq!(intact["violations"], json!([]));

    let ready = session.project().unwrap().board_view(target).unwrap();
    let (_, fill) = ready.completed_zone_fill().unwrap();
    let mut checks = 0;
    let cancelled = super::profile_pad_connections(ready, Some(&fill), || {
        checks += 1;
        if checks >= 3 { Err("fixture cancelled".into()) } else { Ok(()) }
    });
    assert_eq!(cancelled.unwrap_err(), "fixture cancelled");
    assert_eq!(checks, 3, "cancellation must stop work at the requesting check");
    // Revoking and replacing the Ready slot at a checkpoint cannot publish the older answer
    // even when neither the source snapshot nor its authored revision changes.
    let replacement = super::profile_pad_connections(ready, Some(&fill), || {
        if ready.completed_zone_fill().is_some_and(|(_, active)| std::sync::Arc::ptr_eq(&active, &fill)) {
            session.unfill_zones(&json!({"board":board})).unwrap();
            session.refill_zones(&json!({"board":board})).unwrap();
        }
        Ok(())
    });
    assert!(replacement.unwrap_err().contains("changed during calculation"));
    assert!(ready.completed_zone_fill().is_some_and(|(_, active)| !std::sync::Arc::ptr_eq(&active, &fill)));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_intact);

    edit(&mut session, ADD_DRAWING, json!({"board":board,"layer":outline,"points":rect(16_900_000, 7_400_000, 17_100_000, 8_600_000),"closed":true}));
    let after_cut = session.project().unwrap().board_view(target).unwrap();
    // The edit leaves zone IDs, layers and nets unchanged while invalidating the retained slot.
    assert!(super::profile_pad_connections(after_cut, Some(&fill), || Ok(())).unwrap_err().contains("exact current Ready"));
    let severed = observe(&mut session, target, via, "severed", false);
    // Transitional duality: ratsnest and DRC stay on the authored island model, so the severed
    // bridge still draws no airwire while the row reports the physical severance.
    let severed_view = session.project().unwrap().board_view(target).unwrap();
    assert_eq!(severed_view.ratsnest().unwrap().lines.len(), 0, "ratsnest keeps the authored model");
    let re_poured = session.project().unwrap().board_view(target).unwrap();
    assert!(super::profile_pad_connections(re_poured, Some(&fill), || Ok(())).unwrap_err().contains("exact current Ready"));
    assert_eq!(severed["counts"], json!({"edge_clearance":1}));
    assert_eq!(
        severed["violations"],
        json!([{"kind":"edge_clearance","rule_id":"edge_clearance_nm","rule_source":"sources",
            "at":point(17_100_000, 8_000_000),"items":[original_track],"measure":{"value":-125_000,"limit":300_000,"crosses":true},"message":"Copper crosses the Board Outline"}]),
    );

    edit(
        &mut session,
        ADD_TRACKS,
        json!({"board":board,"layer":bottom,"points":[PAD_AT,point(12_000_000, 9_300_000),point(22_000_000, 9_300_000),VIA_AT],"width_nm":250_000}),
    );
    let bypass = observe(&mut session, target, via, "bypass", true);
    assert_eq!(bypass["counts"], severed["counts"]);
    assert_eq!(bypass["violations"], severed["violations"]);
}

/// The same XY endpoint on Top and Bottom is not an edge; a supported intact plated opening
/// supplies the missing vertical edge. Cutting that land cannot certify an intact barrel.
#[test]
fn stock_connectivity_requires_real_plating_between_layers() {
    let (mut session, target, [outline, top, _, bottom], net) = stock_fixture();
    let board = target.board;
    let transition = point(13_000_000, 8_000_000);
    let via_args = |at| json!({"board":board,"at":at,"target":{"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net},"via_diameter_nm":600_000,"via_drill_nm":300_000});
    edit(&mut session, ADD_TRACKS, json!({"board":board,"layer":top,"points":[PAD_AT,transition],"width_nm":250_000}));
    edit(&mut session, ADD_TRACKS, json!({"board":board,"layer":bottom,"points":[transition,VIA_AT],"width_nm":250_000}));
    edit(&mut session, ADD_VIA, via_args(VIA_AT));
    let view = |s: &Session| s.project().unwrap().board_view(target).unwrap().vias()[0].id;
    let end = view(&session);
    let report = |s: &Session| super::profile_pad_connections(s.project().unwrap().board_view(target).unwrap(), None, || Ok(()));
    assert_eq!(report(&session).unwrap()[&end], Some(false));
    edit(&mut session, ADD_VIA, via_args(transition));
    assert_eq!(report(&session).unwrap()[&end], Some(true));
    edit(&mut session, ADD_DRAWING, json!({"board":board,"layer":outline,"points":rect(12_950_000, 7_000_000, 13_050_000, 9_000_000),"closed":true}));
    assert!(report(&session).unwrap_err().contains("intact plated land and bore"));
}

/// Without a current fill, zone copper is omitted: a disconnect it might heal is unknown,
/// never a proven false, and becomes decidable again once the fill is Ready.
#[test]
fn omitted_zone_copper_suppresses_unproven_disconnects() {
    let (mut session, target, [outline, top, inner_2, _], net) = stock_fixture();
    let board = target.board;
    let net_target = json!({"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net});
    edit(&mut session, ADD_VIA, json!({"board":board,"at":VIA_AT,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    for (layer, points, holes) in [
        (top, rect(2_000_000, 7_000_000, 25_000_000, 12_000_000), vec![rect(22_000_000, 7_200_000, 24_000_000, 9_000_000)]),
        (inner_2, rect(10_000_000, 7_000_000, 24_000_000, 12_000_000), Vec::new()),
    ] {
        edit(
            &mut session,
            ADD_ZONE,
            json!({"board":board,"layer":layer,"net":net,"points":points,"holes":holes,"options":{
                "connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,
                "min_island_area_nm2":0,"remove_unconnected_islands":false
            }}),
        );
    }
    let outside = {
        let before: std::collections::BTreeSet<_> = session.project().unwrap().board_view(target).unwrap().vias().iter().map(|v| v.id).collect();
        edit(
            &mut session,
            ADD_VIA,
            json!({"board":board,"at":point(40_000_000, 8_000_000),"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}),
        );
        session.project().unwrap().board_view(target).unwrap().vias().iter().find(|v| !before.contains(&v.id)).unwrap().id
    };
    edit(&mut session, ADD_DRAWING, json!({"board":board,"layer":outline,"closed":true,"points":rect(45_000_000,0,55_000_000,20_000_000)}));
    let separate_at = point(50_000_000, 8_000_000);
    edit(&mut session, ADD_VIA, json!({"board":board,"at":separate_at,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let remote_at = point(28_000_000, 16_000_000);
    edit(&mut session, ADD_VIA, json!({"board":board,"at":remote_at,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let unfilled = session.project().unwrap().board_view(target).unwrap();
    let via_at = |at| unfilled.vias().iter().find(|v| v.at == at).unwrap().id;
    let (via, separate) = (via_at(VIA_AT), via_at(separate_at));
    let report = super::profile_pad_connections(unfilled, None, || Ok(())).unwrap();
    assert_eq!(report[&via], None, "unseen zone copper could bridge the pad and via");
    assert_eq!(report[&outside], Some(false), "zone copper is clipped to stock and cannot heal an outside land");
    assert_eq!(report[&via_at(remote_at)], Some(false), "an isolated via on the same stock lies outside the omitted zones");
    assert_eq!(report[&separate], Some(false), "a separate stock region without pads remains disconnected");
    let row = session.inspect_via_contacts(&json!({"board":board,"vias":[via]})).unwrap()["vias"][0].clone();
    assert_eq!(row.get("connected_to_pad"), Some(&Value::Null), "the public row carries the same unknown");
    assert!(row.get("geometry_error").is_none(), "an omission is not an error");
    session.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    let ready = session.project().unwrap().board_view(target).unwrap();
    let (_, fill) = ready.completed_zone_fill().expect("refill produces a Ready fill");
    let report = super::profile_pad_connections(ready, Some(&fill), || Ok(())).unwrap();
    assert_eq!(report[&via], Some(false), "the Ready fill observes both the hole around the via and the separate layers");
    let row = session.inspect_via_contacts(&json!({"board":board,"vias":[via]})).unwrap()["vias"][0].clone();
    assert_eq!(row["connected_to_pad"], false, "the public row answers once the fill is Ready");
}

/// A blind or buried via joins a pad only through copper on its own layers, and it does not keep the
/// board's other vias from being inspected.
#[test]
fn vias_with_a_span_connect_on_their_own_layers() {
    for (from_top, connected) in [(true, false), (false, true)] {
        let (mut session, target, [_, top, inner_2, bottom], net) = stock_fixture();
        let board = target.board;
        let net_target = json!({"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net});
        edit(&mut session, ADD_TRACKS, json!({"board":board,"layer":bottom,"points":[PAD_AT,VIA_AT],"width_nm":250_000}));
        let span = if from_top { json!({"start":top,"end":inner_2}) } else { json!({"start":inner_2,"end":bottom}) };
        let sizes = json!({"board":board,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000});
        for (at, span) in [(VIA_AT, Some(span)), (point(28_000_000, 16_000_000), None)] {
            let mut params = sizes.clone();
            params["at"] = json!(at);
            if let Some(span) = span {
                params["span"] = span;
            }
            edit(&mut session, ADD_VIA, params);
        }
        let vias = session.project().unwrap().board_view(target).unwrap().vias().to_vec();
        for via in vias {
            let expected = via.at == VIA_AT && connected;
            let row = &session.inspect_via_contacts(&json!({"board":board,"vias":[via.id]})).unwrap()["vias"][0];
            assert!(row.get("geometry_error").is_none(), "{row}");
            assert_eq!(row["connected_to_pad"], expected, "{row}");
        }
    }
}

/// Remove Pours and a later repour each re-key the shared via-contact report on the public
/// inspection path: a reply never carries the previous fill state's answers, and the state
/// captured once for the key is the same one the calculation used.
#[test]
fn remove_pours_and_repour_rekey_the_shared_contact_report() {
    let (mut session, target, [_, top, inner_2, _], net) = stock_fixture();
    let board = target.board;
    let net_target = json!({"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net});
    edit(&mut session, ADD_VIA, json!({"board":board,"at":VIA_AT,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    for (layer, points, holes) in [
        (top, rect(2_000_000, 7_000_000, 25_000_000, 12_000_000), vec![rect(22_000_000, 7_200_000, 24_000_000, 9_000_000)]),
        (inner_2, rect(10_000_000, 7_000_000, 24_000_000, 12_000_000), Vec::new()),
    ] {
        edit(
            &mut session,
            ADD_ZONE,
            json!({"board":board,"layer":layer,"net":net,"points":points,"holes":holes,"options":{
                "connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,
                "min_island_area_nm2":0,"remove_unconnected_islands":false
            }}),
        );
    }
    session.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    let answer = |session: &Session| {
        let view = session.project().unwrap().board_view(target).unwrap();
        let via = view.vias().iter().find(|v| v.at == VIA_AT).unwrap().id;
        let row = session.inspect_via_contacts(&json!({"board":board,"vias":[via]})).unwrap()["vias"][0].clone();
        row.get("connected_to_pad").cloned().expect("the public row carries connected_to_pad")
    };
    assert_eq!(answer(&session), false, "the Ready fill answers from the separate pours");

    // Remove Pours retires the slot; the reply must not serve the cached Ready answers.
    session.execute(UNFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(answer(&session), Value::Null, "unseen zone copper could heal the disconnect, and the stale Ready answer is gone");

    // A repour makes a new fill; the reply recomputes against it.
    session.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
    assert_eq!(answer(&session), false, "the repoured fill answers the same geometry the same way");
}

/// An ordinary arc ending at the center of its own plated via connects through the land: the
/// drill bore removes only the copper inside it, and the remaining arc material crosses the
/// plated annulus on every layer the via plates.
#[test]
fn an_arc_ending_at_its_own_via_connects_through_the_land() {
    let (mut session, target, [_, _, _, bottom], net) = stock_fixture();
    let board = target.board;
    let net_target = json!({"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net});
    edit(&mut session, ADD_VIA, json!({"board":board,"at":VIA_AT,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    // A 200 µm arc from the pad toward the via, ending exactly at the via center. The sweep
    // stays inside the stock rectangle, so only the via's own drill reaches its copper.
    let arc_start = PAD_AT;
    let center = point((PAD_AT.x_nm + VIA_AT.x_nm) / 2, PAD_AT.y_nm);
    edit(
        &mut session,
        crate::board::arc::SET_ARCS,
        json!({"board":board,"arcs":[{
            "id":Uuid::from_u128(0x949),"layer":bottom,"width_nm":200_000,
            "center":center,"start":arc_start,"end":VIA_AT,"direction":"counterclockwise"
        }]}),
    );
    let view = session.project().unwrap().board_view(target).unwrap();
    let via = view.vias().iter().find(|via| via.at == VIA_AT).unwrap().id;
    let report = super::profile_pad_connections(view, None, || Ok(())).unwrap();
    assert_eq!(report[&via], Some(true), "the arc crosses the plated land after its own drill is subtracted");

    edit(
        &mut session,
        crate::board::arc::SET_ARCS,
        json!({"board":board,"arcs":[{
            "id":Uuid::from_u128(0x949),"layer":bottom,"width_nm":200_000,
            "center":center,"start":VIA_AT,"end":point(PAD_AT.x_nm,PAD_AT.y_nm+1),"direction":"clockwise"
        }]}),
    );
    // The end now sits one nanometer off the sweep circle. The authored cap is included in
    // the material before the bore subtraction, so the arc still reaches the pad instead of
    // refusing the whole report.
    let reply = session.execute(crate::board::via_nets::INSPECT_VIA_CONTACTS, &json!({"board":board,"vias":[via]})).unwrap();
    let row = &reply["vias"][0];
    assert_eq!(row["connected_to_pad"], json!(true), "the off-circle end cap reaches the pad");
    assert!(row.get("geometry_error").is_none());
}

/// A bottom track that overshoots the board edge still connects the pad and via inside its
/// surviving in-stock fragment: pruning every crossing primitive would answer wrong, and the
/// ordinary edge violation stays a separate finding.
#[test]
fn a_track_overshooting_the_stock_still_connects_within_its_fragment() {
    let (mut session, target, [_, _, _, bottom], net) = stock_fixture();
    let board = target.board;
    edit(&mut session, ADD_TRACKS, json!({"board":board,"layer":bottom,"points":[PAD_AT,point(35_000_000,8_000_000)],"width_nm":250_000}));
    let net_target = json!({"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net});
    edit(&mut session, ADD_VIA, json!({"board":board,"at":VIA_AT,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let view = session.project().unwrap().board_view(target).unwrap();
    let via = view.vias()[0].id;
    let report = super::profile_pad_connections(view, None, || Ok(())).unwrap();
    assert_eq!(report[&via], Some(true), "the surviving fragment still carries pad to via");
    let drc = session.execute(CHECK_DESIGN, &json!({"board":board})).unwrap();
    assert_eq!(drc["design_check"]["counts"]["outside_board"], json!(1), "the overshoot stays an ordinary outline finding");
}

/// A via land wholly outside the stock proves no contact, while a land whose annular rim
/// cannot be proved continuous, or that a neighboring opening may disturb, refuses outright.
#[test]
fn plated_lands_outside_stock_or_unprovably_annular_fail_closed() {
    let place = |session: &mut Session, board: Uuid, at: Point, drill: i64| {
        edit(session, ADD_VIA, json!({"board":board,"at":at,"via_diameter_nm":600_000,"via_drill_nm":drill}));
    };
    // A land wholly outside the 30 mm stock has no copper on any layer.
    let (mut session, target, _, _) = stock_fixture();
    place(&mut session, target.board, point(40_000_000, 8_000_000), 300_000);
    let view = session.project().unwrap().board_view(target).unwrap();
    let outside = view.vias().last().unwrap().id;
    let report = super::profile_pad_connections(view, None, || Ok(())).unwrap();
    assert_eq!(report[&outside], Some(false));

    // A 0.599999 mm drill in a 0.6 mm land leaves a half-nanometre rim nobody can prove.
    let (mut session, target, _, _) = stock_fixture();
    place(&mut session, target.board, point(12_000_000, 15_000_000), 599_999);
    let error = super::profile_pad_connections(session.project().unwrap().board_view(target).unwrap(), None, || Ok(())).unwrap_err();
    assert!(error.contains("Cannot prove continuous copper around the bore"), "{error}");

    // A second via whose bore ends one nanometre from the first land may disturb its plating.
    let (mut session, target, _, _) = stock_fixture();
    place(&mut session, target.board, point(12_000_000, 15_000_000), 300_000);
    place(&mut session, target.board, point(12_450_001, 15_000_000), 300_000);
    let error = super::profile_pad_connections(session.project().unwrap().board_view(target).unwrap(), None, || Ok(())).unwrap_err();
    assert!(error.contains("may disturb the plated land"), "{error}");
}

/// A diamond meeting both track rims at points does not prove the positive-width neck seen
/// when the diamond is slightly shorter. Extending it severs the track unambiguously.
#[test]
fn stock_connectivity_around_cutter_tips_needs_a_neck() {
    for tip in [80_000, 100_000, 120_000] {
        let (mut session, target, [outline, _, _, bottom], net) = stock_fixture();
        let board = target.board;
        edit(&mut session, ADD_TRACKS, json!({"board":board,"layer":bottom,"points":[PAD_AT,VIA_AT],"width_nm":200_000}));
        edit(
            &mut session,
            ADD_VIA,
            json!({"board":board,"at":VIA_AT,"target":{"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net},"via_diameter_nm":600_000,"via_drill_nm":300_000}),
        );
        let [x, y] = [13_000_000, 8_000_000];
        let diamond = [point(x, y - tip), point(x + 250_000, y), point(x, y + tip), point(x - 250_000, y)];
        edit(&mut session, ADD_DRAWING, json!({"board":board,"layer":outline,"points":diamond,"closed":true}));
        let view = session.project().unwrap().board_view(target).unwrap();
        let via = view.vias()[0].id;
        let observed = super::profile_pad_connections(view, None, || Ok(())).map(|map| map[&via]);
        match tip {
            80_000 => assert_eq!(observed.unwrap(), Some(true)),
            120_000 => assert_eq!(observed.unwrap(), Some(false)),
            _ => {
                assert_eq!(observed.unwrap(), None, "a point pinch is boundary ambiguity, not a verdict");
                let row = session.inspect_via_contacts(&json!({"board":board,"vias":[via]})).unwrap()["vias"][0].clone();
                assert_eq!(row.get("connected_to_pad"), Some(&Value::Null), "the public row carries the ambiguity");
                assert!(row.get("geometry_error").is_none(), "an unknown is not an error");
            }
        }
    }
}

/// A failed pour slot reports its message on the public reply.
#[test]
fn failed_pour_slots_report_their_message() {
    let (mut session, target, [_, top, inner_2, _], net) = stock_fixture();
    let board = target.board;
    let net_target = json!({"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net});
    edit(&mut session, ADD_VIA, json!({"board":board,"at":VIA_AT,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    for (layer, points) in [(top, rect(2_000_000, 7_000_000, 15_000_000, 12_000_000)), (inner_2, rect(10_000_000, 7_000_000, 24_000_000, 12_000_000))]
    {
        edit(
            &mut session,
            ADD_ZONE,
            json!({"board":board,"layer":layer,"net":net,"points":points,"options":{
                "connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,
                "min_island_area_nm2":0,"remove_unconnected_islands":false
            }}),
        );
    }
    let job = session.prepare_zone_fill(target, false).unwrap();
    assert!(session.fail_zone_fill(job.source(), "Worker could not load".into()));
    let via = session.project().unwrap().board_view(target).unwrap().vias()[0].id;
    let row = session.inspect_via_contacts(&json!({"board":board,"vias":[via]})).unwrap()["vias"][0].clone();
    assert_eq!(row.get("connected_to_pad"), Some(&Value::Null));
    assert!(row["geometry_error"].as_str().unwrap().contains("Worker could not load"), "{}", row["geometry_error"]);
}

/// A plated land wholly inside a diagonal outline whose bounding box the diagonal crosses
/// is decided exactly instead of being refused; a land that actually crosses is refused.
#[test]
fn a_land_inside_a_diagonal_outline_is_decided_exactly() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Diagonal stock","create_board":true})).unwrap();
    let target = session.project().unwrap().board_target().unwrap();
    let board = target.board;
    edit(&mut session, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":2}));
    let layers = session.project().unwrap().board_setup().unwrap().layers();
    let outline = layers.iter().find(|layer| layer.name == "Board Outline").unwrap().id;
    let triangle = [point(0, 0), point(30_000_000, 0), point(0, 20_000_000)];
    edit(&mut session, ADD_DRAWING, json!({"board":board,"layer":outline,"points":triangle,"closed":true}));
    let inside = point(15_000_000, 9_600_000);
    edit(&mut session, ADD_VIA, json!({"board":board,"at":inside,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let view = session.project().unwrap().board_view(target).unwrap();
    let via = view.vias().iter().find(|v| v.at == inside).unwrap().id;
    let report = super::profile_pad_connections(view, None, || Ok(())).unwrap();
    assert_eq!(report[&via], Some(false), "a land 0.33 mm inside the diagonal is intact");

    let outside = point(15_000_000, 10_400_000);
    edit(&mut session, ADD_VIA, json!({"board":board,"at":outside,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let view = session.project().unwrap().board_view(target).unwrap();
    let outside = view.vias().iter().find(|v| v.at == outside).unwrap().id;
    let report = super::profile_pad_connections(view, None, || Ok(())).unwrap();
    assert_eq!(report[&outside], Some(false), "the outside land's box crosses the diagonal but its copper does not");
    assert_eq!(report[&via], Some(false), "an outside via must not invalidate other rows");

    edit(&mut session, ADD_VIA, json!({"board":board,"at":point(15_700_000, 9_600_000),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let view = session.project().unwrap().board_view(target).unwrap();
    let error = super::profile_pad_connections(view, None, || Ok(())).unwrap_err();
    assert!(error.contains("Cannot prove an intact plated land"), "{error}");
}
