//! Synthetic board-census tests built strictly through shared engine commands.

use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, MOVE_TRACKS, PLACE_RESISTOR, SET_COPPER_LOCKED,
    board::{
        arc,
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition,
        setup::Side,
        teardrop,
        track::DEFAULT_WIDTH_NM,
        update::INITIALIZE_BASELINE,
    },
};
use serde_json::json;
use std::sync::Arc;

struct Fixture {
    session: Session,
    board: Uuid,
    front: Uuid,
    back: Uuid,
    outline: Uuid,
    net_name: String,
    unlocked_track: Uuid,
    locked_track: Uuid,
}

/// Place two resistors without connecting them or accepting a baseline.
fn placed_resistors() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Census fixture","create_board":true})).unwrap();
    for index in 0..2 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let components: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| symbol.component).collect();
    let definition = definition::basic_components("resistor-0402").unwrap();
    for (index, component) in components.iter().enumerate() {
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({
                    "component": format!("component-{component}"),
                    "library": definition.library,
                    "definition": definition.id,
                    "definition_revision": definition.revision,
                    "mapping": {"1": "1", "2": "2"},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        session
            .apply(
                PLACE_ASSIGNED_FOOTPRINT,
                &json!({
                    "component": format!("component-{component}"),
                    "x_nm": index as i64 * 8_000_000,
                    "y_nm": 2_000_000,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }
    session
}

/// Build a two-footprint board with one netted route across two layers, one unconnected track,
/// one locked track, one locked through via and one board-outline drawing via shared commands.
fn census_fixture() -> Fixture {
    let mut session = placed_resistors();
    let symbols = &session.project().unwrap().symbols;
    session
        .apply(
            CONNECT_PINS,
            &json!({
                "from": {"symbol": symbols[0].id(), "terminal": "1"},
                "to": {"symbol": symbols[1].id(), "terminal": "1"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // A real net named `no net` must stay in `by_net`, apart from `unresolved`.
    let project = session.project().unwrap();
    let at = project.terminal_position(project.symbols[0].terminals()[0]).unwrap();
    session
        .apply(
            crate::net_labels::ADD,
            &json!({"name":"no net","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    session.apply(INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let layers = view.layers();
    let front = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
    let back = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Back)).unwrap().id;
    let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;

    let pads: Vec<_> = view.footprints().map(|fp| fp.pads.into_iter().find(|pad| pad.number == "1").unwrap()).collect();
    let net_name = pads[0].net.clone().unwrap();
    let via_at = Point { x_nm: pads[0].center.x_nm, y_nm: pads[0].center.y_nm + 4_000_000 };

    session
        .apply(
            ADD_DRAWING,
            &json!({
                "board": target.board,
                "layer": outline,
                "points": [
                    {"x_nm": -10_000_000, "y_nm": -10_000_000},
                    {"x_nm": 20_000_000, "y_nm": -10_000_000},
                    {"x_nm": 20_000_000, "y_nm": 20_000_000},
                    {"x_nm": -10_000_000, "y_nm": 20_000_000}
                ],
                "closed": true,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // One front-layer track starting on pad 1 of footprint 1 and reaching the via.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "board": target.board,
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [pads[0].center, via_at],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // One through via connecting front and back on the same net.
    session
        .apply(
            ADD_VIA,
            &json!({
                "board": target.board,
                "at": via_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // One back-layer track leaving the via, inheriting the net through the via.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "board": target.board,
                "layer": back,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [via_at, {"x_nm": via_at.x_nm + 4_000_000, "y_nm": via_at.y_nm}],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    // One isolated front-layer track with no net contact.
    session
        .apply(
            ADD_TRACKS,
            &json!({
                "board": target.board,
                "layer": front,
                "width_nm": DEFAULT_WIDTH_NM,
                "points": [
                    {"x_nm": 0, "y_nm": 14_000_000},
                    {"x_nm": 5_000_000, "y_nm": 14_000_000}
                ],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    let tracks = session.project().unwrap().board.tracks.clone();
    let locked_track = tracks.iter().find(|track| track.layer == back).unwrap().id;
    let unlocked_track = tracks.iter().find(|track| track.layer == front && track.start.y_nm == 14_000_000).unwrap().id;
    let via_id = session.project().unwrap().board.vias[0].id;
    session
        .apply(
            SET_COPPER_LOCKED,
            &json!({
                "board": target.board,
                "tracks": [locked_track],
                "vias": [via_id],
                "locked": true,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    Fixture { session, board: target.board, front, back, outline, net_name, unlocked_track, locked_track }
}

/// A single-terminal wire stub has neither an authored name nor a generated number. Its
/// presentation label must not name the pad or the routed island touching that pad.
#[test]
fn census_distinguishes_unnamed_live_copper_from_literal_status_names() {
    use crate::board::track::tests::{copper_layers, route, view};

    for name in ["Unconnected", "Unresolved net"] {
        let mut session = placed_resistors();
        let project = session.project().unwrap();
        let pin = project.symbols[0].terminals()[0];
        let at = project.terminal_position(pin).unwrap();
        let end = Point { x_nm: at.x_nm, y_nm: at.y_nm - 4 * crate::schematic::GRID_NM };
        session.apply(crate::DRAW_WIRE, &json!({"from":pin.inspect(),"to":end,"bends":[],"expected_revision":session.revision()})).unwrap();
        session
            .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
            .unwrap();
        let pad = view(&session).footprints().flat_map(|fp| fp.pads).find(|pad| pad.net_membership.is_some()).unwrap();
        assert_eq!(pad.net.as_deref(), Some("Unconnected"));
        let via = Point { x_nm: pad.center.x_nm, y_nm: pad.center.y_nm + 4_000_000 };
        let front = copper_layers(&session)[0];
        route(&mut session, front, &[pad.center, via]).unwrap();
        session.apply(ADD_VIA, &json!({"at":via,"expected_revision":session.revision()})).unwrap();
        assert!(session.project().unwrap().board.baseline.is_none());
        let census = view(&session).census(session.revision()).unwrap();
        assert!(census.by_net.is_empty());
        assert_eq!(census.unresolved, NetCounts { pads: 4, tracks: 1, vias: 1, zones: 0 });

        session
            .apply(
                crate::net_labels::ADD,
                &json!({"name":name,"style":"global","x_nm":end.x_nm,"y_nm":end.y_nm,"expected_revision":session.revision()}),
            )
            .unwrap();
        let named = view(&session).census(session.revision()).unwrap();
        assert_eq!(named.by_net[name], NetCounts { pads: 1, tracks: 1, vias: 1, zones: 0 });
        assert_eq!(named.unresolved.pads, 3);
    }
}

/// Census counts by kind, layer, net and lock state match hand counts and edit nothing.
#[test]
fn census_matches_hand_counts_across_kinds_layers_nets_and_locks() {
    let mut fixture = census_fixture();
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();

    let reply = fixture.session.execute(CENSUS, &json!({"board": fixture.board})).unwrap();
    assert_eq!(fixture.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));

    let census = &reply["census"];
    assert_eq!(reply["revision"], json!(revision));
    assert_eq!(census["board"]["board"], json!(fixture.board));
    assert_eq!(census["revision"], json!(revision));
    assert_eq!(census["by_kind"], json!({"footprints": 2, "pads": 4, "tracks": 3, "vias": 1, "drawings": 1, "zones": 0}));
    assert_eq!(census["locked"], json!({"footprints": 0, "tracks": 1, "vias": 1, "total": 2}));

    let front_key = fixture.front.to_string();
    let back_key = fixture.back.to_string();
    let outline_key = fixture.outline.to_string();
    assert_eq!(census["by_layer"][&front_key], json!({"pads": 4, "tracks": 2, "vias": 1, "drawings": 0, "zones": 0}));
    assert_eq!(census["by_layer"][&back_key], json!({"pads": 0, "tracks": 1, "vias": 1, "drawings": 0, "zones": 0}));
    assert_eq!(census["by_layer"][&outline_key], json!({"pads": 0, "tracks": 0, "vias": 0, "drawings": 1, "zones": 0}));

    assert_eq!(fixture.net_name, "no net");
    assert_eq!(census["by_net"], json!({"no net": {"pads": 2, "tracks": 2, "vias": 1, "zones": 0}}));
    assert_eq!(census["unresolved"], json!({"pads": 2, "tracks": 1, "vias": 0, "zones": 0}));
}

/// SHA-256 content digests detect moved or re-locked objects even when every count stays identical.
#[test]
fn census_digests_detect_geometry_and_lock_changes_with_equal_counts() {
    let mut fixture = census_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let before = fixture.session.snapshot_census(target).unwrap();
    assert!(before.is_current(&fixture.session));

    for digest in [
        &before.census.digests.footprints,
        &before.census.digests.tracks,
        &before.census.digests.vias,
        &before.census.digests.drawings,
        &before.census.digests.zones,
    ] {
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    }

    // Move an isolated unlocked track: counts stay identical, but track digest changes.
    fixture
        .session
        .apply(
            MOVE_TRACKS,
            &json!({
                "board": fixture.board,
                "tracks": [fixture.unlocked_track],
                "dx_nm": 1_000_000,
                "dy_nm": 0,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    assert!(!before.is_current(&fixture.session));

    let after_move = fixture.session.snapshot_census(target).unwrap();
    assert!(after_move.is_current(&fixture.session));
    assert_eq!(after_move.census.by_kind, before.census.by_kind);
    assert_eq!(after_move.census.by_layer, before.census.by_layer);
    assert_eq!(after_move.census.by_net, before.census.by_net);
    assert_eq!(after_move.census.unresolved, before.census.unresolved);
    assert_eq!(after_move.census.locked, before.census.locked);
    assert_ne!(after_move.census.digests.tracks, before.census.digests.tracks);
    assert_eq!(after_move.census.digests.footprints, before.census.digests.footprints);
    assert_eq!(after_move.census.digests.vias, before.census.digests.vias);
    assert_eq!(after_move.census.digests.drawings, before.census.digests.drawings);
    assert_eq!(after_move.census.digests.zones, before.census.digests.zones);

    // Unlock the locked track: locked counts and track digest both update cleanly.
    fixture
        .session
        .apply(
            SET_COPPER_LOCKED,
            &json!({
                "board": fixture.board,
                "tracks": [fixture.locked_track],
                "locked": false,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let after_unlock = fixture.session.snapshot_census(target).unwrap();
    assert_eq!(after_unlock.census.locked.tracks, 0);
    assert_eq!(after_unlock.census.locked.total, 1);
    assert_ne!(after_unlock.census.digests.tracks, after_move.census.digests.tracks);
}

/// Boards containing circular arc tracks are refused by direct `BoardView::census`,
/// `Session::snapshot_census`, and `pcb.census` rather than silently omitting curved copper.
#[test]
fn census_refuses_boards_with_circular_arc_tracks() {
    let mut fixture = census_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let arc = arc::ArcTrack {
        id: Uuid::from_u128(0xa11c),
        layer: fixture.front,
        width_nm: DEFAULT_WIDTH_NM,
        center: Point { x_nm: 12_000_000, y_nm: 12_000_000 },
        start: Point { x_nm: 15_000_000, y_nm: 12_000_000 },
        end: Point { x_nm: 12_000_000, y_nm: 15_000_000 },
        direction: arc::Direction::Clockwise,
    };
    let set_arcs = json!({"board": fixture.board, "arcs": [arc], "expected_revision": fixture.session.revision()});
    fixture.session.apply(arc::SET_ARCS, &set_arcs).unwrap();

    let params = json!({"board": fixture.board});
    let expected = CommandError::Unavailable(arc::UNSUPPORTED.into());
    let revision = fixture.session.revision();
    let view = fixture.session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.arc_tracks().len(), 1);
    assert_eq!(view.census(revision), Err(expected.clone()));
    assert_eq!(fixture.session.snapshot_census(target).unwrap_err(), expected);
    assert_eq!(fixture.session.execute(CENSUS, &params).unwrap_err(), expected);
    assert_eq!(fixture.session.apply(CENSUS, &params).unwrap_err(), expected);

    // Clearing the circular arc restores census queries across all entry points.
    let clear_arcs = json!({"board": fixture.board, "arcs": [], "expected_revision": fixture.session.revision()});
    fixture.session.apply(arc::SET_ARCS, &clear_arcs).unwrap();
    let cleared_revision = fixture.session.revision();
    let cleared = fixture.session.project().unwrap().board_view(target).unwrap().census(cleared_revision).unwrap();
    assert_eq!(fixture.session.snapshot_census(target).unwrap().census, cleared);
    assert_eq!(fixture.session.execute(CENSUS, &params).unwrap()["census"], serde_json::to_value(&cleared).unwrap());
}

/// Boards containing via teardrop intents are refused by direct `BoardView::census`,
/// `Session::snapshot_census`, and `pcb.census` with the teardrop refusal.
#[test]
fn census_refuses_boards_with_via_teardrops() {
    let mut fixture = census_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let at = Point { x_nm: 12_000_000, y_nm: 10_000_000 };
    let end = Point { x_nm: 15_000_000, y_nm: 10_000_000 };
    let add_via = json!({
        "board": fixture.board,
        "at": at,
        "via_diameter_nm": 800_000,
        "via_drill_nm": 400_000,
        "expected_revision": fixture.session.revision(),
    });
    fixture.session.apply(ADD_VIA, &add_via).unwrap();
    let add_track = json!({
        "board": fixture.board,
        "layer": fixture.front,
        "width_nm": DEFAULT_WIDTH_NM,
        "points": [at, end],
        "expected_revision": fixture.session.revision(),
    });
    fixture.session.apply(ADD_TRACKS, &add_track).unwrap();

    let view = fixture.session.project().unwrap().board_view(target).unwrap();
    let via_id = view.vias().iter().find(|via| via.at == at).unwrap().id;
    let track_id = view.tracks().iter().find(|track| track.start == at && track.end == end).unwrap().id;
    let record = teardrop::Record {
        id: Uuid::from_u128(0x7ea1),
        via: via_id,
        track: track_id,
        parameters: teardrop::Parameters { length: teardrop::Length::Percent(20), max_length_nm: None, width_pct: 100, max_width_nm: None },
    };
    let add_teardrop = json!({
        "board": fixture.board,
        "edits": {"add": [record], "remove": []},
        "expected_revision": fixture.session.revision(),
    });
    fixture.session.apply(teardrop::EDIT_TEARDROPS, &add_teardrop).unwrap();

    let params = json!({"board": fixture.board});
    let expected = CommandError::Unavailable(teardrop::UNSUPPORTED.into());
    let revision = fixture.session.revision();
    let view = fixture.session.project().unwrap().board_view(target).unwrap();
    assert_eq!(view.teardrops().len(), 1);
    assert_eq!(view.census(revision), Err(expected.clone()));
    assert_eq!(fixture.session.snapshot_census(target).unwrap_err(), expected);
    assert_eq!(fixture.session.execute(CENSUS, &params).unwrap_err(), expected);
    assert_eq!(fixture.session.apply(CENSUS, &params).unwrap_err(), expected);

    // Removing the teardrop restores census queries across all entry points.
    let remove_teardrop = json!({
        "board": fixture.board,
        "edits": {"add": [], "remove": [record.id]},
        "expected_revision": fixture.session.revision(),
    });
    fixture.session.apply(teardrop::EDIT_TEARDROPS, &remove_teardrop).unwrap();
    let cleared_revision = fixture.session.revision();
    let cleared = fixture.session.project().unwrap().board_view(target).unwrap().census(cleared_revision).unwrap();
    assert_eq!(fixture.session.snapshot_census(target).unwrap().census, cleared);
    assert_eq!(fixture.session.execute(CENSUS, &params).unwrap()["census"], serde_json::to_value(&cleared).unwrap());
}

/// Zone digests detect solid-to-hatched transitions and individual hatch parameter changes
/// even when all object, layer, net and lock counts stay identical.
#[test]
fn census_zone_digest_detects_hatch_changes() {
    use crate::board::zones::{ADD_ZONE, SET_ZONE};

    let mut fixture = census_fixture();
    let target = fixture.session.project().unwrap().board_target().unwrap();
    let net = fixture
        .session
        .project()
        .unwrap()
        .board_view(target)
        .unwrap()
        .net_class_target_for_copper(&fixture.locked_track.to_string())
        .unwrap()
        .unwrap();
    let points = [
        Point { x_nm: -9_000_000, y_nm: -9_000_000 },
        Point { x_nm: -5_000_000, y_nm: -9_000_000 },
        Point { x_nm: -5_000_000, y_nm: -5_000_000 },
        Point { x_nm: -9_000_000, y_nm: -5_000_000 },
    ];
    fixture
        .session
        .apply(
            ADD_ZONE,
            &json!({
                "board": fixture.board,
                "layer": fixture.back,
                "target": net,
                "points": points,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let zone = fixture.session.project().unwrap().board.zones[0].clone();
    let solid = fixture.session.snapshot_census(target).unwrap().census;

    let mut seen = BTreeSet::from([solid.digests.zones.clone()]);
    let hatches = [
        Hatch { line_width_nm: 300_000, gap_nm: 500_000, angle_mdeg: 0 },
        Hatch { line_width_nm: 400_000, gap_nm: 500_000, angle_mdeg: 0 },
        Hatch { line_width_nm: 400_000, gap_nm: 600_000, angle_mdeg: 0 },
        Hatch { line_width_nm: 400_000, gap_nm: 600_000, angle_mdeg: 45_000 },
    ];
    for hatch in hatches {
        let mut options = zone.options.clone();
        options.hatch = Some(hatch);
        fixture
            .session
            .apply(
                SET_ZONE,
                &json!({
                    "board": fixture.board,
                    "zone": zone.id,
                    "options": options,
                    "expected_revision": fixture.session.revision(),
                }),
            )
            .unwrap();
        let after = fixture.session.snapshot_census(target).unwrap().census;
        assert_eq!(after.by_kind, solid.by_kind);
        assert_eq!(after.by_layer, solid.by_layer);
        assert_eq!(after.by_net, solid.by_net);
        assert_eq!(after.unresolved, solid.unresolved);
        assert_eq!(after.locked, solid.locked);
        assert_eq!(after.digests.footprints, solid.digests.footprints);
        assert_eq!(after.digests.tracks, solid.digests.tracks);
        assert_eq!(after.digests.vias, solid.digests.vias);
        assert_eq!(after.digests.drawings, solid.digests.drawings);
        assert!(seen.insert(after.digests.zones), "expected distinct zone digest for {hatch:?}");
    }

    // Returning to solid restores the exact original zone digest.
    fixture
        .session
        .apply(
            SET_ZONE,
            &json!({
                "board": fixture.board,
                "zone": zone.id,
                "options": zone.options,
                "expected_revision": fixture.session.revision(),
            }),
        )
        .unwrap();
    let restored = fixture.session.snapshot_census(target).unwrap().census;
    assert_eq!(restored.digests.zones, solid.digests.zones);
}
