use super::*;
use crate::{
    SessionScope,
    board::{
        clipboard::{BoardFragment, BoardPasteOptions, BoardSelection},
        diff::{Change, MAX_REPORTED_CHANGES, ObjectId, ObjectKind, compare},
        track::tests::{routed_fixture, view},
    },
    persistence::{
        BOARD_ONLY_FORMAT, BOARD_TEXT_FORMAT, CURRENT_BOARD_FORMAT, CURVED_DRAWING_BOARD_FORMAT, FILLED_DRAWING_BOARD_FORMAT,
        LOCAL_NETS_BOARD_FORMAT, MATCHING_MULTI_LAYER_BOARD_FORMAT, MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT, MULTI_LAYER_ZONE_BOARD_FORMAT,
        PAD_OVERRIDE_BOARD_FORMAT, POUR_KEEPOUT_BOARD_FORMAT, STITCH_GROUP_BOARD_FORMAT, VIA_PROTECTION_BOARD_FORMAT, WINDOWED_PASTE_BOARD_FORMAT,
        ZONE_HOLES_BOARD_FORMAT, ZONE_MIN_WIDTH_BOARD_FORMAT, decode_documents, encode_documents, has_current_write_formats,
    },
    schematic::Point,
};
use serde_json::json;
use std::sync::Arc;

/// Production commands keep fixture histories and targets identical to ordinary clients.
fn run(s: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(s.revision());
    params["board"] = json!(view(s).target.board);
    s.apply(command, &params)
}

/// Place `count` vias on a grid clear of the fixture's pads, returning their fresh identities.
fn place_vias(s: &mut Session, count: usize, row: i64) -> Vec<Uuid> {
    (0..count)
        .map(|k| {
            let before = ids(s);
            let at = json!({"x_nm": -40_000_000 + k as i64 * 2_000_000, "y_nm": -30_000_000 - row * 2_000_000});
            run(s, crate::ADD_VIA, json!({"at": at})).unwrap();
            view(s).vias().iter().find(|v| !before.contains(&v.id)).unwrap().id
        })
        .collect()
}

/// The board document of a saved project, with its path.
fn board_document(saved: &std::collections::BTreeMap<String, Vec<u8>>) -> (String, Value) {
    saved
        .iter()
        .find_map(|(path, bytes)| {
            let value: Value = serde_json::from_slice(bytes).ok()?;
            value["format"].as_str().is_some_and(|f| f.starts_with("pcbcraft-board/")).then(|| (path.clone(), value))
        })
        .unwrap()
}

/// The identities of every via on the board.
fn ids(s: &Session) -> BTreeSet<Uuid> {
    view(s).vias().iter().map(|v| v.id).collect()
}

/// The done test: a group of 20 vias is saved and reopened, and removing the group deletes only
/// those 20, as one undo step.
#[test]
fn group_of_twenty_vias_saves_and_removes_only_its_vias() {
    let mut s = routed_fixture();
    let group = Uuid::from_u128(0x5717_c400);
    let stitched = place_vias(&mut s, 20, 0);
    let hand = place_vias(&mut s, 2, 1);
    let tracks = view(&s).tracks().to_vec();
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": stitched, "group": group})).unwrap();

    // Inspection reports `stitch_group` on grouped vias and omits it on ungrouped vias.
    let inspected = s.inspect();
    let inspected_vias = inspected["project"]["boards"][0]["vias"].as_array().unwrap();
    let inspected_grouped: BTreeSet<Uuid> = inspected_vias
        .iter()
        .filter(|via| via.get("stitch_group") == Some(&json!(group)))
        .map(|via| serde_json::from_value(via["id"].clone()).unwrap())
        .collect();
    assert_eq!(inspected_grouped, stitched.iter().copied().collect());
    assert!(
        inspected_vias
            .iter()
            .filter(|via| hand.contains(&serde_json::from_value::<Uuid>(via["id"].clone()).unwrap()))
            .all(|via| via.get("stitch_group").is_none())
    );

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&saved).1["format"], STITCH_GROUP_BOARD_FORMAT);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let grouped: BTreeSet<_> = reopened.board.vias.iter().filter(|v| v.stitch_group == Some(group)).map(|v| v.id).collect();
    assert_eq!(grouped, stitched.iter().copied().collect());
    assert!(reopened.board.vias.iter().filter(|v| hand.contains(&v.id)).all(|v| v.stitch_group.is_none()));

    s.open_snapshot(reopened);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    assert_eq!(ids(&s), hand.iter().copied().collect());
    assert_eq!(view(&s).tracks(), tracks.as_slice());
    assert_eq!(s.revision(), revision + 1);
    let removed = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&removed).1["format"], CURRENT_BOARD_FORMAT);
    assert!(board_document(&removed).1["vias"].as_array().unwrap().iter().all(|via| via.get("stitch_group").is_none()));

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.snapshot().unwrap().board, before.board);
    assert_eq!(board_document(&encode_documents(s.snapshot().unwrap()).unwrap()).1["format"], STITCH_GROUP_BOARD_FORMAT);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(ids(&s), hand.iter().copied().collect());
}

/// Group-free boards keep `CURRENT_BOARD_FORMAT` (59); adding a group upgrades lazily to 86,
/// and clearing the last group restores the exact original bytes.
#[test]
fn boards_without_groups_keep_current_format_and_step_down_on_clear() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 3, 0);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(has_current_write_formats(&plain, &s.snapshot().unwrap()));
    let (path, mut board) = board_document(&plain);
    assert_eq!(board["format"], CURRENT_BOARD_FORMAT);
    assert!(plain.values().all(|bytes| !String::from_utf8_lossy(bytes).contains("stitch_group")));
    assert_eq!(encode_documents(decode_documents(&plain).unwrap()).unwrap(), plain);

    for format in ["pcbcraft-board/42", "pcbcraft-board/43", CURRENT_BOARD_FORMAT] {
        let mut previous = plain.clone();
        board["format"] = json!(format);
        previous.insert(path.clone(), serde_json::to_vec(&board).unwrap());
        assert_eq!(encode_documents(decode_documents(&previous).unwrap()).unwrap(), plain, "{format}");
    }

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": Uuid::from_u128(9)})).unwrap();
    let grouped = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&grouped).1["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(has_current_write_formats(&grouped, &s.snapshot().unwrap()));
    assert!(!has_current_write_formats(&plain, &s.snapshot().unwrap()));
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
}

/// Format 86 carries stitch groups together with format 60 pad overrides and format 61 board-only
/// footprints, and steps back down to 60 or 61 when the last stitch group is cleared.
#[test]
fn stitch_groups_coexist_with_pad_overrides_and_board_only_footprints() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x0060_6177);

    // Format 60 (pad overrides) + stitch group -> 86, then clear -> 60.
    let fp_id = format!("footprint-{}", s.project().unwrap().board.footprints()[0].id);
    let mut revised = view(&s).pad_properties(&fp_id, "1").unwrap().default.clone();
    revised.height_nm += 100_000;
    run(&mut s, crate::board::padstack::SET_PAD_PROPERTIES, json!({"footprint": fp_id, "pad": "1", "properties": revised})).unwrap();
    let with_override = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_override).1["format"], PAD_OVERRIDE_BOARD_FORMAT);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let with_override_and_group = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_override_and_group).1["format"], STITCH_GROUP_BOARD_FORMAT);
    let reopened = decode_documents(&with_override_and_group).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), with_override_and_group);
    assert!(!reopened.board.footprints()[0].pad_overrides.is_empty());

    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    let stepped_down = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&stepped_down).1["format"], PAD_OVERRIDE_BOARD_FORMAT);
    assert_eq!(stepped_down, with_override);

    // Format 61 (board-only footprint) + pad overrides + stitch group -> 86, then clear -> 61.
    let mut board_only_project = s.snapshot().unwrap().as_ref().clone();
    let mut board_only_fp = board_only_project.board.footprints()[0].clone();
    board_only_fp.id = 999;
    board_only_fp.component = 0;
    board_only_fp.board_reference = Some("FID1".into());
    board_only_fp.mapping = Some(std::collections::BTreeMap::new());
    board_only_fp.unconnected_pads =
        board_only_project.board.definition_for(&board_only_fp).unwrap().pads.iter().map(|pad| pad.number.clone()).collect();
    board_only_fp.pad_overrides.clear();
    board_only_fp.x_nm = -20_000_000;
    board_only_fp.y_nm = -20_000_000;
    Arc::make_mut(&mut board_only_project.board).append(board_only_fp).unwrap();
    board_only_project.numeric_id_high_water = Some(board_only_project.numeric_id_high_water.unwrap_or(0).max(999));
    s.open_snapshot(Arc::new(board_only_project));
    let with_board_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_board_only).1["format"], BOARD_ONLY_FORMAT);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&combined).1["format"], STITCH_GROUP_BOARD_FORMAT);
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert!(reopened.board.footprints().iter().any(|fp| fp.board_reference.as_deref() == Some("FID1")));

    s.open_snapshot(reopened);
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&after_remove).1["format"], BOARD_ONLY_FORMAT);
}

/// Format 86 carries stitch groups together with format 62 filled silkscreen polygons, and steps
/// back down to 62 when the last stitch group is cleared or removed.
#[test]
fn stitch_groups_coexist_with_filled_silkscreen_drawings() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x6277);
    let silk = view(&s)
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Silkscreen && layer.side == Some(crate::board::setup::Side::Front))
        .unwrap()
        .id;
    let polygon = [[0, 0], [3_000_000, 0], [3_000_000, 1_000_000], [1_000_000, 1_000_000], [1_000_000, 3_000_000], [0, 3_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(crate::ADD_DRAWING, &json!({"layer": silk, "points": polygon, "closed": true, "filled": true, "expected_revision": s.revision()}))
        .unwrap();
    let with_filled = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_filled).1["format"], FILLED_DRAWING_BOARD_FORMAT);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&combined).1["format"], STITCH_GROUP_BOARD_FORMAT);
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert!(reopened.board.drawings.as_ref().is_some_and(|graphics| graphics.items.iter().any(|item| item.filled)));

    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    let stepped_down = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&stepped_down).1["format"], FILLED_DRAWING_BOARD_FORMAT);
    assert_eq!(stepped_down, with_filled);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&after_remove).1["format"], FILLED_DRAWING_BOARD_FORMAT);
}

/// Format 86 carries stitch groups together with format 63 copper-zone holes, and steps back down
/// to 63 when the last stitch group is cleared or removed.
#[test]
fn stitch_groups_coexist_with_zone_holes() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x6377);
    let copper = view(&s).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).unwrap().id;
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let outer = [[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let hole =
        [[2_000_000, 2_000_000], [6_000_000, 2_000_000], [6_000_000, 6_000_000], [2_000_000, 6_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    run(
        &mut s,
        crate::board::zones::ADD_ZONE,
        json!({"layer": copper, "points": outer, "holes": [hole], "options": crate::board::zones::Options::default(), "target": {"kind": "derived", "anchor": nets["nets"][0]["anchor"]}}),
    )
    .unwrap();
    let with_zone_hole = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_zone_hole).1["format"], ZONE_HOLES_BOARD_FORMAT);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&combined).1["format"], STITCH_GROUP_BOARD_FORMAT);
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert!(reopened.board.zones.iter().any(|zone| !zone.holes.is_empty()));

    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    let stepped_down = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&stepped_down).1["format"], ZONE_HOLES_BOARD_FORMAT);
    assert_eq!(stepped_down, with_zone_hole);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&after_remove).1["format"], ZONE_HOLES_BOARD_FORMAT);
}

/// Add a derived zone on every copper layer of the fixture (a zone on several copper layers).
fn add_multi_layer_zone(s: &mut Session) -> Uuid {
    let copper: Vec<Uuid> =
        view(s).layers().into_iter().filter(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).map(|layer| layer.id).collect();
    assert!(copper.len() >= 2);
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let outer = [[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let before: BTreeSet<Uuid> = s.project().unwrap().board.zones.iter().map(|zone| zone.id).collect();
    run(
        s,
        crate::board::zones::ADD_ZONE,
        json!({"layers": copper, "points": outer, "options": crate::board::zones::Options::default(), "target": {"kind": "derived", "anchor": nets["nets"][0]["anchor"]}}),
    )
    .unwrap();
    s.project().unwrap().board.zones.iter().find(|zone| !before.contains(&zone.id)).unwrap().id
}

/// Whether any zone record of a saved board document stores a `layers` list.
fn stores_zone_layers(board: &Value) -> bool {
    board["zones"].as_array().is_some_and(|zones| zones.iter().any(|zone| zone.get("layers").is_some()))
}

/// Whether any via record of a saved board document stores a `stitch_group`.
fn stores_stitch_group(board: &Value) -> bool {
    board["vias"].as_array().is_some_and(|vias| vias.iter().any(|via| via.get("stitch_group").is_some()))
}

/// Single feature: a board with a via stitch group and only one-layer zones saves as format 86,
/// round-trips byte for byte, and stores no zone `layers` list.
#[test]
fn stitch_group_alone_keeps_format_86_without_zone_layers() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": Uuid::from_u128(0x7701)})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&saved);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_stitch_group(&board) && !stores_zone_layers(&board));
    assert!(has_current_write_formats(&saved, &s.snapshot().unwrap()));
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.board.zones.iter().all(|zone| zone.layers.len() < 2));
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}

/// Single feature: a board with a zone on several copper layers and no stitch group keeps
/// format 70, round-trips byte for byte, and stores no via `stitch_group`.
#[test]
fn multi_layer_zone_alone_keeps_format_70_without_stitch_groups() {
    let mut s = routed_fixture();
    place_vias(&mut s, 2, 0);
    add_multi_layer_zone(&mut s);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&saved);
    assert_eq!(board["format"], MULTI_LAYER_ZONE_BOARD_FORMAT);
    assert!(stores_zone_layers(&board) && !stores_stitch_group(&board));
    assert!(has_current_write_formats(&saved, &s.snapshot().unwrap()));
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.board.vias.iter().all(|via| via.stitch_group.is_none()));
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}

/// Both features: a board with a via stitch group AND a zone on several copper layers saves as
/// format 86 with both records, round-trips byte for byte, and steps back down to 70 when the
/// last stitch group is cleared or removed (or stays at 86 when the zone returns to one layer).
#[test]
fn stitch_groups_and_multi_layer_zones_round_trip_together() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x7077);
    let zone = add_multi_layer_zone(&mut s);
    let with_multi_layer = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_multi_layer).1["format"], MULTI_LAYER_ZONE_BOARD_FORMAT);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&combined);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_zone_layers(&board) && stores_stitch_group(&board));
    assert!(has_current_write_formats(&combined, &s.snapshot().unwrap()));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert!(reopened.board.zones.iter().any(|zone| zone.layers.len() > 1));
    assert!(vias.iter().all(|id| reopened.board.vias.iter().find(|via| via.id == *id).unwrap().stitch_group == Some(group)));

    // The multi-layer zone alone back to one layer: the stitch group keeps format 86.
    s.open_snapshot(reopened.clone());
    let single = s.project().unwrap().board.zones.iter().find(|z| z.id == zone).unwrap().layers[0];
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone": zone, "layers": [single]})).unwrap();
    let grouped_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&grouped_only);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(!stores_zone_layers(&board) && stores_stitch_group(&board));

    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    let stepped_down = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&stepped_down).1["format"], MULTI_LAYER_ZONE_BOARD_FORMAT);
    assert_eq!(stepped_down, with_multi_layer);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&after_remove).1["format"], MULTI_LAYER_ZONE_BOARD_FORMAT);
}

/// Format 86 also carries zone fill minimum widths: a stitch group added to a format 69 board
/// (minimum width alone) or a format 75 board (minimum width with a multi-layer zone) saves as 86
/// with both records, round-trips byte for byte, and steps back to the exact earlier bytes.
#[test]
fn stitch_groups_coexist_with_zone_min_widths() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x0069_7577);
    let zone = add_multi_layer_zone(&mut s);
    let layers = s.project().unwrap().board.zones.iter().find(|z| z.id == zone).unwrap().layers.clone();
    let narrowed = crate::board::zones::Options { connection: crate::board::zones::Connection::Solid, min_width_nm: 150_000, ..Default::default() };
    let stores_min_width = |board: &Value| board["zones"][0]["options"]["min_width_nm"] == json!(150_000);

    // Minimum width on a one-layer zone alone: format 69, then 86 with a group, then back to 69.
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone": zone, "layers": [layers[0]], "options": narrowed})).unwrap();
    let min_width_only = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&min_width_only).1["format"], ZONE_MIN_WIDTH_BOARD_FORMAT);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&combined);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_min_width(&board) && stores_stitch_group(&board) && !stores_zone_layers(&board));
    assert!(has_current_write_formats(&combined, &s.snapshot().unwrap()));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), min_width_only);

    // Minimum width with a multi-layer zone: format 75, then 86 with a group, then back to 75.
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone": zone, "layers": layers, "options": narrowed})).unwrap();
    let min_width_layers = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&min_width_layers).1["format"], MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let all_three = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&all_three);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_min_width(&board) && stores_stitch_group(&board) && stores_zone_layers(&board));
    let reopened = decode_documents(&all_three).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), all_three);
    // The grouped board under the headers that accept a minimum width without a group is
    // refused: only format 86 carries groups.
    for format in [ZONE_MIN_WIDTH_BOARD_FORMAT, MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT, "pcbcraft-board/80", "pcbcraft-board/82"] {
        assert!(refuses_stitch_groups(relabel(&all_three, format)), "{format}");
    }
    s.open_snapshot(reopened);
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&after_remove).1["format"], MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT);
}

/// Relabel a saved board document with another header and decode it.
fn relabel(saved: &crate::persistence::Documents, format: &str) -> Result<Arc<crate::Project>, String> {
    let (path, mut board) = board_document(saved);
    board["format"] = json!(format);
    let mut relabeled = saved.clone();
    relabeled.insert(path, serde_json::to_vec(&board).unwrap());
    decode_documents(&relabeled)
}

/// Whether decoding failed because the header does not carry via stitch groups.
fn refuses_stitch_groups(decoded: Result<Arc<crate::Project>, String>) -> bool {
    matches!(decoded, Err(error) if error.contains("via stitch groups require board format"))
}

/// Driving placement dimensions alone keep format 80. With a via stitch group as well the board
/// saves as format 86, which carries the driving row, the multi-layer zone and the group and
/// reopens byte for byte. Clearing the group restores the exact driving-only format 80 bytes,
/// switching the dimension back to reference keeps the grouped board at 86, and removing the
/// group then returns it to format 70. Formats 80 and 82 refuse the group.
#[test]
fn stitch_groups_coexist_with_driving_relations() {
    use crate::board::relations::{commands::EDIT, tests as relations};
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x7780);
    add_multi_layer_zone(&mut s);
    let first = relations::pick(&mut s, 0, "fp.origin", None);
    let dimension = relations::add(&mut s, "horizontal", relations::origin(), first);
    let driving = |s: &mut Session, on: bool| relations::run(s, EDIT, json!({"id": dimension, "edit": {"driving": on}})).unwrap();
    let stores_driving = |saved: &crate::persistence::Documents| {
        decode_documents(saved).unwrap().board.relations.as_deref().is_some_and(crate::board::relations::Relations::has_driving)
    };

    // Driving dimension alone (with the multi-layer zone): format 80 without stitch groups.
    driving(&mut s, true);
    let driving_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&driving_only);
    assert_eq!(board["format"], "pcbcraft-board/80");
    assert!(stores_driving(&driving_only) && stores_zone_layers(&board) && !stores_stitch_group(&board));

    // Every feature together: format 86 stores the group, the zone layers and the driving row.
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&combined);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_driving(&combined) && stores_zone_layers(&board) && stores_stitch_group(&board));
    assert!(has_current_write_formats(&combined, &s.snapshot().unwrap()));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert!(vias.iter().all(|id| reopened.board.vias.iter().find(|via| via.id == *id).unwrap().stitch_group == Some(group)));
    for format in ["pcbcraft-board/80", "pcbcraft-board/82"] {
        assert!(refuses_stitch_groups(relabel(&combined, format)), "{format}");
    }

    // Clearing the group restores the exact driving-only bytes.
    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), driving_only);

    // Back to reference with the group kept: still format 86, now without a driving row.
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    driving(&mut s, false);
    let grouped = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&grouped);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(!stores_driving(&grouped) && stores_zone_layers(&board) && stores_stitch_group(&board));
    assert_eq!(encode_documents(decode_documents(&grouped).unwrap()).unwrap(), grouped);
    assert!(refuses_stitch_groups(relabel(&grouped, "pcbcraft-board/80")));

    // Removing the group leaves a reference dimension and a multi-layer zone: format 96.
    // Removing the reference dimension too returns the board to format 70.
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&after_remove);
    assert_eq!(board["format"], crate::persistence::RELATIONS_BOARD_FORMAT);
    assert!(!stores_driving(&after_remove) && !stores_stitch_group(&board));
    assert_eq!(encode_documents(decode_documents(&after_remove).unwrap()).unwrap(), after_remove);
    relations::run(&mut s, crate::board::relations::commands::DELETE, json!({"ids": [dimension]})).unwrap();
    let without_relation = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&without_relation).1["format"], MULTI_LAYER_ZONE_BOARD_FORMAT);
}

/// A zone's unconnected-island area limit needs format 73 (81 with a multi-layer zone, 82 with a
/// zone minimum width); with a via stitch group as well the board saves as format 86, which
/// carries every record and reopens byte for byte. Clearing the group restores the exact format
/// 73, 81 or 82 bytes, clearing the limit keeps the grouped board at 86, and removing the group
/// returns it to 81. Formats 73, 81 and 82 refuse the group.
#[test]
fn stitch_groups_with_island_area_limits_save_as_format_86() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x7382);
    let zone = add_multi_layer_zone(&mut s);
    let layers = s.project().unwrap().board.zones.iter().find(|z| z.id == zone).unwrap().layers.clone();
    let plain_options = s.project().unwrap().board.zones.iter().find(|z| z.id == zone).unwrap().options.clone();
    let limited = crate::board::zones::Options {
        remove_unconnected_islands: false,
        min_unconnected_island_area_nm2: 2_000_000_000_000,
        ..plain_options.clone()
    };
    let narrowed_limited =
        crate::board::zones::Options { connection: crate::board::zones::Connection::Solid, min_width_nm: 150_000, ..limited.clone() };
    let stores_limit = |board: &Value| {
        board["zones"].as_array().is_some_and(|zones| zones.iter().any(|zone| zone["options"].get("min_unconnected_island_area_nm2").is_some()))
    };

    // The limit on a one-layer zone alone: format 73, then 86 with a group, then back to 73.
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone": zone, "layers": [layers[0]], "options": limited})).unwrap();
    let limit_only = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&limit_only);
    assert_eq!(board["format"], "pcbcraft-board/73");
    assert!(stores_limit(&board) && !stores_stitch_group(&board));
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&combined);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_limit(&board) && stores_stitch_group(&board) && !stores_zone_layers(&board));
    assert!(has_current_write_formats(&combined, &s.snapshot().unwrap()));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert!(vias.iter().all(|id| reopened.board.vias.iter().find(|via| via.id == *id).unwrap().stitch_group == Some(group)));
    for format in ["pcbcraft-board/73", "pcbcraft-board/82"] {
        assert!(refuses_stitch_groups(relabel(&combined, format)), "{format}");
    }
    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), limit_only);

    // The limit with a zone minimum width: format 82, then 86 with a group, then back to 82.
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone": zone, "options": narrowed_limited})).unwrap();
    let width_limit = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&width_limit).1["format"], "pcbcraft-board/82");
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let grouped_width_limit = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&grouped_width_limit);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_limit(&board) && stores_stitch_group(&board) && board["zones"][0]["options"]["min_width_nm"] == json!(150_000));
    let reopened = decode_documents(&grouped_width_limit).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), grouped_width_limit);
    assert!(refuses_stitch_groups(relabel(&grouped_width_limit, "pcbcraft-board/82")));
    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), width_limit);

    // The limit on a multi-layer zone: format 81, then 86 with a group, then back to 81.
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone": zone, "layers": layers, "options": limited})).unwrap();
    let layered_limit = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&layered_limit).1["format"], "pcbcraft-board/81");
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let all_three = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&all_three);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_limit(&board) && stores_stitch_group(&board) && stores_zone_layers(&board));
    let reopened = decode_documents(&all_three).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), all_three);
    assert!(refuses_stitch_groups(relabel(&all_three, "pcbcraft-board/81")));
    s.open_snapshot(reopened.clone());
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), layered_limit);

    // Clearing the limit with the group kept: format 86 with the zone layers and no limit.
    s.open_snapshot(reopened.clone());
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone": zone, "options": plain_options})).unwrap();
    let grouped = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&grouped);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(!stores_limit(&board) && stores_stitch_group(&board) && stores_zone_layers(&board));
    assert_eq!(encode_documents(decode_documents(&grouped).unwrap()).unwrap(), grouped);

    // Removing the group deletes its vias and returns the limited multi-layer board to 81.
    s.open_snapshot(reopened);
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&after_remove);
    assert_eq!(board["format"], "pcbcraft-board/81");
    assert!(stores_limit(&board) && !stores_stitch_group(&board));
}

/// Reference intent alone saves as format 83. With a via stitch group as well the board saves as
/// format 86, which carries the intent and reopens byte for byte; formats 83 and 84 refuse the
/// group, format 86 refuses the intent board without a group, and clearing the group restores
/// the exact format 83 bytes.
#[test]
fn stitch_groups_coexist_with_reference_intent() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x8385);
    let with_intent = |project: &Arc<crate::Project>| {
        let layer = project.board_setup().unwrap().copper_stack().next().unwrap().layer;
        let net = project.net_registry.records.first().unwrap().id;
        let intent: crate::board::reference_intent::StoredReferenceIntent =
            serde_json::from_value(json!({"plane_defaults":[{"layer":layer,"net":net}],"profiles":[],"reviewed_lineage":[]})).unwrap();
        let mut project = (**project).clone();
        Arc::make_mut(&mut project.board).reference_intent = Arc::new(intent);
        Arc::new(project)
    };

    // Reference intent alone: format 83 without stitch groups.
    let intent_only = encode_documents(with_intent(&s.snapshot().unwrap())).unwrap();
    let (_, intent_board) = board_document(&intent_only);
    assert_eq!(intent_board["format"], "pcbcraft-board/83");
    assert!(!stores_stitch_group(&intent_board));

    // Both together: format 86 stores the group and the intent and reopens byte for byte.
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(with_intent(&s.snapshot().unwrap())).unwrap();
    let (_, board) = board_document(&combined);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_stitch_group(&board));
    assert_eq!(board["reference_intent"], intent_board["reference_intent"]);
    let reopened = decode_documents(&combined).unwrap();
    assert!(has_current_write_formats(&combined, &reopened));
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    for format in ["pcbcraft-board/83", "pcbcraft-board/84"] {
        assert!(refuses_stitch_groups(relabel(&combined, format)), "{format}");
    }
    assert!(matches!(relabel(&intent_only, STITCH_GROUP_BOARD_FORMAT), Err(error) if error.contains("which requires a via stitch group")));

    // Clearing the group restores the exact intent-only bytes.
    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), intent_only);
}

/// A drawing with a circular-arc edge alone saves as format 85. With a via stitch group as well
/// the board saves as format 86, which carries both the group and the drawing arcs and reopens
/// byte for byte; format 85 refuses the group, and format 86 refuses the curved board without a
/// group. Clearing or removing the last group restores the exact format 85 bytes with the arcs
/// still present.
#[test]
fn stitch_groups_coexist_with_curved_drawings() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x8586);
    let silk = view(&s)
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Silkscreen && layer.side == Some(crate::board::setup::Side::Front))
        .unwrap()
        .id;
    let arc = json!({"edge": 0, "center": {"x_nm": 0, "y_nm": 0}, "direction": "clockwise"});
    let points = json!([{"x_nm": 5_000_000, "y_nm": 0}, {"x_nm": 0, "y_nm": 5_000_000}]);
    s.apply(
        crate::ADD_DRAWING,
        &json!({"layer": silk, "points": points, "arcs": [arc], "closed": false, "stroke_nm": 150_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    let has_arcs = |project: &crate::Project| project.board.drawings.as_ref().is_some_and(|data| data.items.iter().any(|item| !item.arcs.is_empty()));
    let stored_arcs = |board: &Value| board["graphics"]["items"].as_array().unwrap().iter().find_map(|item| item.get("arcs").cloned()).unwrap();

    // The curved drawing alone: format 85 without stitch groups.
    let curved = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, curved_board) = board_document(&curved);
    assert_eq!(curved_board["format"], CURVED_DRAWING_BOARD_FORMAT);
    assert!(!stores_stitch_group(&curved_board));

    // Both together: format 86 stores the group and the drawing arcs and reopens byte for byte.
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&combined);
    assert_eq!(board["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(stores_stitch_group(&board));
    assert_eq!(stored_arcs(&board), stored_arcs(&curved_board));
    let reopened = decode_documents(&combined).unwrap();
    assert!(has_current_write_formats(&combined, &reopened));
    assert!(has_arcs(&reopened));
    assert!(reopened.board.vias.iter().filter(|via| vias.contains(&via.id)).all(|via| via.stitch_group == Some(group)));
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert!(refuses_stitch_groups(relabel(&combined, CURVED_DRAWING_BOARD_FORMAT)));
    assert!(matches!(relabel(&curved, STITCH_GROUP_BOARD_FORMAT), Err(error) if error.contains("which requires a via stitch group")));

    // Clearing the group restores the exact curved-only bytes, arcs included.
    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), curved);

    // Removing the last group deletes its vias and returns the board to format 85 with the arcs.
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    let (_, board) = board_document(&after_remove);
    assert_eq!(board["format"], CURVED_DRAWING_BOARD_FORMAT);
    assert!(!stores_stitch_group(&board));
    assert_eq!(stored_arcs(&board), stored_arcs(&curved_board));
    let reopened = decode_documents(&after_remove).unwrap();
    assert!(has_arcs(&reopened));
    assert!(reopened.board.vias.iter().all(|via| !vias.contains(&via.id)));
    assert_eq!(encode_documents(reopened).unwrap(), after_remove);
}

/// A grouped board's header is above format 85, the newest board format of releases without
/// stitch groups, so those releases report it as saved by a newer PCBCraft instead of refusing
/// the via member. Every earlier header refuses the member (including the reference-intent
/// headers 83 and 84; the curved-drawing header 85 is checked with a drawing arc in
/// `stitch_groups_coexist_with_curved_drawings`), format 86 refuses a board without a group,
/// format 87 refuses a grouped board without a slanted dimension witness, and a header above 101
/// is reported as newer.
#[test]
fn grouped_boards_use_a_header_above_format_85() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": Uuid::from_u128(0x8300)})).unwrap();
    let grouped = encode_documents(s.snapshot().unwrap()).unwrap();
    let format = board_document(&grouped).1["format"].as_str().unwrap().to_owned();
    assert_eq!(format, STITCH_GROUP_BOARD_FORMAT);
    assert!(format.strip_prefix("pcbcraft-board/").unwrap().parse::<u32>().unwrap() > 85, "{format}");

    for older in [
        "pcbcraft-board/71",
        "pcbcraft-board/72",
        "pcbcraft-board/75",
        "pcbcraft-board/79",
        "pcbcraft-board/80",
        "pcbcraft-board/82",
        "pcbcraft-board/83",
        "pcbcraft-board/84",
    ] {
        assert!(refuses_stitch_groups(relabel(&grouped, older)), "{older}");
    }
    assert!(relabel(&grouped, "pcbcraft-board/77").is_err());
    assert!(matches!(relabel(&plain, STITCH_GROUP_BOARD_FORMAT), Err(error) if error.contains("which requires a via stitch group")));
    // Format 87 accepts stitch groups only beside a slanted dimension witness, which this board lacks.
    assert!(matches!(
        relabel(&grouped, "pcbcraft-board/87"),
        Err(error) if error.contains("relation witnesses on slanted edges require pcbcraft-board/87")
    ));
    assert!(matches!(
        relabel(&grouped, "pcbcraft-board/102"),
        Err(error) if error.contains("saved by a newer PCBCraft in format pcbcraft-board/102; this version reads formats up to pcbcraft-board/101")
    ));
}

/// Format 86 carries stitch groups together with format 64 copper-pour keepouts, and steps back
/// down to 64 when the last stitch group is cleared or removed.
#[test]
fn stitch_groups_coexist_with_pour_keepouts() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x6477);
    let copper = view(&s).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).unwrap().id;
    let keepout = crate::board::zones::PourKeepout {
        name: "Clear beside route".into(),
        layers: vec![copper],
        points: [[0, 0], [8_000_000, 0], [8_000_000, 8_000_000], [0, 8_000_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm }).to_vec(),
        holes: Vec::new(),
    };
    let mut project_with_keepout = s.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut project_with_keepout.board).pour_keepouts.push(keepout);
    s.open_snapshot(Arc::new(project_with_keepout));
    let with_keepout = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_keepout).1["format"], POUR_KEEPOUT_BOARD_FORMAT);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&combined).1["format"], STITCH_GROUP_BOARD_FORMAT);
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert_eq!(reopened.board.pour_keepouts.len(), 1);
    assert_eq!(reopened.board.pour_keepouts[0].name, "Clear beside route");

    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    let stepped_down = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&stepped_down).1["format"], POUR_KEEPOUT_BOARD_FORMAT);
    assert_eq!(stepped_down, with_keepout);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&after_remove).1["format"], POUR_KEEPOUT_BOARD_FORMAT);
}

/// Format 86 carries stitch groups together with format 67 windowed paste overrides, and steps
/// back down to 67 when the last stitch group is cleared or removed.
#[test]
fn stitch_groups_coexist_with_windowed_paste_overrides() {
    use crate::board::definition::PadShape;
    use crate::board::padstack::{LandGeometry, OffsetLand, PadStack, SET_PAD_PROPERTIES};

    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x6777);
    let fp_id = format!("footprint-{}", s.project().unwrap().board.footprints()[0].id);
    let mut windowed = view(&s).pad_properties(&fp_id, "1").unwrap().default.clone();
    let openings: Vec<OffsetLand> = [(-130_000, -130_000), (130_000, -130_000), (-130_000, 130_000), (130_000, 130_000)]
        .map(|(x_nm, y_nm)| OffsetLand {
            geometry: LandGeometry { width_nm: 200_000, height_nm: 200_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
            offset: Point { x_nm, y_nm },
        })
        .into();
    windowed.pad_stack = Some(Box::new(PadStack { mounting_paste_openings: openings, ..PadStack::default() }));
    run(&mut s, SET_PAD_PROPERTIES, json!({"footprint": fp_id, "pad": "1", "properties": windowed})).unwrap();
    let with_windowed = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_windowed).1["format"], WINDOWED_PASTE_BOARD_FORMAT);
    assert!(has_current_write_formats(&with_windowed, &s.snapshot().unwrap()));

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&combined).1["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(has_current_write_formats(&combined, &s.snapshot().unwrap()));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert!(reopened.board.footprints()[0].pad_overrides["1"].has_paste_openings());

    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    let stepped_down = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&stepped_down).1["format"], WINDOWED_PASTE_BOARD_FORMAT);
    assert_eq!(stepped_down, with_windowed);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&after_remove).1["format"], WINDOWED_PASTE_BOARD_FORMAT);
}

/// Format 86 carries stitch groups together with format 68 via protection (both per-via
/// protection and board default), and steps back down to 68 when the last stitch group is cleared
/// or removed.
#[test]
fn stitch_groups_coexist_with_via_protection() {
    use crate::board::via_protection::{SET_VIA_PROTECTION, ViaProtection};

    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(0x6877);

    run(&mut s, SET_VIA_PROTECTION, json!({"board_default": true, "protection": "filled"})).unwrap();
    run(&mut s, SET_VIA_PROTECTION, json!({"vias": [vias[0]], "protection": "plugged"})).unwrap();
    let with_protection = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&with_protection).1["format"], VIA_PROTECTION_BOARD_FORMAT);
    assert!(has_current_write_formats(&with_protection, &s.snapshot().unwrap()));

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&combined).1["format"], STITCH_GROUP_BOARD_FORMAT);
    assert!(has_current_write_formats(&combined, &s.snapshot().unwrap()));
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), combined);
    assert_eq!(reopened.board.via_protection, Some(ViaProtection::Filled));
    assert_eq!(reopened.board.vias.iter().find(|via| via.id == vias[0]).unwrap().protection, Some(ViaProtection::Plugged));

    s.open_snapshot(reopened);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    let stepped_down = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&stepped_down).1["format"], VIA_PROTECTION_BOARD_FORMAT);
    assert_eq!(stepped_down, with_protection);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    let after_remove = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&after_remove).1["format"], VIA_PROTECTION_BOARD_FORMAT);
}

/// Grouped vias need format 86, a board setup and a non-nil group UUID.
/// An explicit null group is not omission, even under format 86.
#[test]
fn decode_refuses_groups_outside_their_format() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let (key, value) = board_document(&plain);
    for format in [
        "pcbcraft-board/13",
        "pcbcraft-board/42",
        "pcbcraft-board/43",
        CURRENT_BOARD_FORMAT,
        PAD_OVERRIDE_BOARD_FORMAT,
        BOARD_ONLY_FORMAT,
        FILLED_DRAWING_BOARD_FORMAT,
        ZONE_HOLES_BOARD_FORMAT,
        POUR_KEEPOUT_BOARD_FORMAT,
        BOARD_TEXT_FORMAT,
        LOCAL_NETS_BOARD_FORMAT,
        WINDOWED_PASTE_BOARD_FORMAT,
        VIA_PROTECTION_BOARD_FORMAT,
        ZONE_MIN_WIDTH_BOARD_FORMAT,
        MULTI_LAYER_ZONE_BOARD_FORMAT,
        "pcbcraft-board/71",
        "pcbcraft-board/72",
        "pcbcraft-board/73",
        MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT,
        MATCHING_MULTI_LAYER_BOARD_FORMAT,
        "pcbcraft-board/80",
        "pcbcraft-board/81",
        "pcbcraft-board/82",
        "pcbcraft-board/83",
        "pcbcraft-board/84",
    ] {
        let mut smuggled = value.clone();
        smuggled["format"] = json!(format);
        smuggled["vias"][0]["stitch_group"] = json!(Uuid::from_u128(4));
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&smuggled).unwrap());
        assert!(matches!(decode_documents(&bad), Err(error) if error.contains("via stitch groups require board format")), "{format}");
    }
    // Older feature formats without their required record keep their own refusals (not reported as
    // newer than 86), and formats 58 and 69 without their records are not reported as newer.
    {
        let mut bare_filled = value.clone();
        bare_filled["format"] = json!(FILLED_DRAWING_BOARD_FORMAT);
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&bare_filled).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("filled drawings require format 62") && !err.contains("newer"), "unexpected format 62 refusal: {err}");
    }
    {
        let mut bare_zone_holes = value.clone();
        bare_zone_holes["format"] = json!(ZONE_HOLES_BOARD_FORMAT);
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&bare_zone_holes).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("board format 63 requires an authored zone hole") && !err.contains("newer"), "unexpected format 63 refusal: {err}");
    }
    {
        let mut bare_keepouts = value.clone();
        bare_keepouts["format"] = json!(POUR_KEEPOUT_BOARD_FORMAT);
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&bare_keepouts).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("format 64 requires a pour keepout") && !err.contains("newer"), "unexpected format 64 refusal: {err}");
    }
    {
        let mut bare_text = value.clone();
        bare_text["format"] = json!(BOARD_TEXT_FORMAT);
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&bare_text).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("format 65 requires a text drawing") && !err.contains("newer"), "unexpected format 65 refusal: {err}");
    }
    {
        let mut bare_local_nets = value.clone();
        bare_local_nets["format"] = json!(LOCAL_NETS_BOARD_FORMAT);
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&bare_local_nets).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("format 66 requires a nonempty local net table") && !err.contains("newer"), "unexpected format 66 refusal: {err}");
    }
    {
        let mut bare_windowed = value.clone();
        bare_windowed["format"] = json!(WINDOWED_PASTE_BOARD_FORMAT);
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&bare_windowed).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("format 67 requires one") && !err.contains("newer"), "unexpected format 67 refusal: {err}");
    }
    {
        let mut bare_protection = value.clone();
        bare_protection["format"] = json!(VIA_PROTECTION_BOARD_FORMAT);
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&bare_protection).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("format 68 requires a via protection") && !err.contains("newer"), "unexpected format 68 refusal: {err}");
    }
    {
        let mut empty_keepouts = value.clone();
        empty_keepouts["format"] = json!(STITCH_GROUP_BOARD_FORMAT);
        empty_keepouts["pour_keepouts"] = json!([]);
        empty_keepouts["vias"][0]["stitch_group"] = json!(Uuid::from_u128(4));
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&empty_keepouts).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("nonempty pour_keepouts") && !err.contains("newer"), "unexpected empty pour_keepouts refusal on 86: {err}");
    }
    {
        let mut empty_local_nets = value.clone();
        empty_local_nets["format"] = json!(STITCH_GROUP_BOARD_FORMAT);
        empty_local_nets["local_nets"] = json!([]);
        empty_local_nets["vias"][0]["stitch_group"] = json!(Uuid::from_u128(4));
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&empty_local_nets).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(err.contains("local net table") && !err.contains("newer"), "unexpected empty local_nets refusal on 86: {err}");
    }
    for skipped_format in ["pcbcraft-board/58", "pcbcraft-board/69"] {
        let mut skipped = value.clone();
        skipped["format"] = json!(skipped_format);
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&skipped).unwrap());
        let err = decode_documents(&bad).unwrap_err();
        assert!(!err.contains("newer"), "skipped format {skipped_format} should not be reported as newer: {err}");
    }
    for format in [
        "pcbcraft-board/42",
        "pcbcraft-board/43",
        CURRENT_BOARD_FORMAT,
        PAD_OVERRIDE_BOARD_FORMAT,
        BOARD_ONLY_FORMAT,
        FILLED_DRAWING_BOARD_FORMAT,
        ZONE_HOLES_BOARD_FORMAT,
        POUR_KEEPOUT_BOARD_FORMAT,
        BOARD_TEXT_FORMAT,
        LOCAL_NETS_BOARD_FORMAT,
        WINDOWED_PASTE_BOARD_FORMAT,
        VIA_PROTECTION_BOARD_FORMAT,
        STITCH_GROUP_BOARD_FORMAT,
    ] {
        let mut smuggled = value.clone();
        smuggled["format"] = json!(format);
        smuggled["vias"][0]["stitch_group"] = Value::Null;
        let mut bad = plain.clone();
        bad.insert(key.clone(), serde_json::to_vec(&smuggled).unwrap());
        assert!(matches!(decode_documents(&bad), Err(error) if error.contains("invalid type: null")), "{format} must refuse null");
    }

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": [vias[0]], "group": Uuid::from_u128(4)})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let (key, mut value) = board_document(&saved);
    let mut without_setup = value.clone();
    without_setup.as_object_mut().unwrap().remove("setup");
    let mut bad_setup = saved.clone();
    bad_setup.insert(key.clone(), serde_json::to_vec(&without_setup).unwrap());
    assert!(matches!(decode_documents(&bad_setup), Err(error) if error.contains("via stitch groups require a board setup")));

    for via in value["vias"].as_array_mut().unwrap() {
        via["stitch_group"] = json!(Uuid::nil());
    }
    let mut bad = saved.clone();
    bad.insert(key, serde_json::to_vec(&value).unwrap());
    assert!(matches!(decode_documents(&bad), Err(error) if error.contains("non-nil stitch group")));

    // Vias need copper layers from a setup; stage a missing setup only in a private copy.
    let mut missing_setup = s.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut missing_setup.board).setup = None;
    assert!(matches!(encode_documents(Arc::new(missing_setup)), Err(error) if error.contains("via stitch groups require a board setup")));
}

/// Bad requests, read-only sessions and stale revisions change nothing; unchanged requests are
/// no-ops; reassigning a via from one group to another updates its group in one undo step.
#[test]
fn refused_readonly_and_unchanged_requests_leave_history_alone() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group_a = Uuid::from_u128(77);
    let group_b = Uuid::from_u128(79);

    // Clearing already-ungrouped vias is a no-op.
    let initial = s.snapshot().unwrap();
    let initial_rev = s.revision();
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})).unwrap();
    assert_eq!(s.revision(), initial_rev);
    assert!(Arc::ptr_eq(&initial, &s.snapshot().unwrap()));

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group_a})).unwrap();
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    enum Expected {
        Invalid,
        NotFound,
    }
    for (command, params, expected) in [
        (SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": Uuid::nil()}), Expected::Invalid),
        (SET_VIA_STITCH_GROUP, json!({"vias": vias}), Expected::Invalid),
        (SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": false}), Expected::Invalid),
        (SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group_a, "clear": false}), Expected::Invalid),
        (SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group_a, "clear": true}), Expected::Invalid),
        (SET_VIA_STITCH_GROUP, json!({"vias": [], "group": group_a}), Expected::Invalid),
        (SET_VIA_STITCH_GROUP, json!({"vias": [Uuid::from_u128(1)], "group": group_a}), Expected::Invalid),
        (SET_VIA_STITCH_GROUP, json!({"vias": [vias[0], vias[0]], "group": group_a}), Expected::Invalid),
        (REMOVE_STITCH_GROUP, json!({"group": Uuid::from_u128(78)}), Expected::NotFound),
        (REMOVE_STITCH_GROUP, json!({"group": Uuid::nil()}), Expected::Invalid),
    ] {
        let error = run(&mut s, command, params.clone()).unwrap_err();
        match expected {
            Expected::Invalid => assert!(matches!(error, CommandError::InvalidParams(_)), "{command} {params} -> {error:?}"),
            Expected::NotFound => assert!(matches!(error, CommandError::NotFound(_)), "{command} {params} -> {error:?}"),
        }
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    }
    assert!(matches!(run(&mut s, REMOVE_STITCH_GROUP, json!({"group": Uuid::from_u128(78)})), Err(CommandError::NotFound(_))));
    let stale = json!({"board": view(&s).target.board, "group": group_a, "expected_revision": revision - 1});
    assert!(matches!(s.apply(REMOVE_STITCH_GROUP, &stale), Err(CommandError::StaleRevision { .. })));
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group_a})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));

    // Read-only sessions refuse both commands with OutOfScope.
    let mut ro = Session::with_scope(SessionScope::ReadOnly);
    ro.open_snapshot(snapshot.clone());
    assert!(matches!(run(&mut ro, SET_VIA_STITCH_GROUP, json!({"vias": vias, "clear": true})), Err(CommandError::OutOfScope { .. })));
    assert!(matches!(run(&mut ro, REMOVE_STITCH_GROUP, json!({"group": group_a})), Err(CommandError::OutOfScope { .. })));

    // Reassigning all vias from group A to group B leaves group A absent.
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group_b})).unwrap();
    assert!(matches!(run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group_a})), Err(CommandError::NotFound(_))));
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group_b})).unwrap();
    assert!(ids(&s).is_empty());
}

/// Locked vias refuse joining, changing, clearing and removal of their group.
#[test]
fn locked_vias_refuse_group_changes() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 2, 0);
    let group = Uuid::from_u128(5);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group})).unwrap();
    run(&mut s, crate::SET_COPPER_LOCKED, json!({"vias": [vias[1]], "locked": true})).unwrap();
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    assert!(matches!(
        run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": [vias[1]], "clear": true})),
        Err(CommandError::InvalidParams(message)) if message.contains("locked")
    ));
    assert!(matches!(
        run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": [vias[1]], "group": Uuid::from_u128(6)})),
        Err(CommandError::InvalidParams(message)) if message.contains("locked")
    ));
    assert!(matches!(
        run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})),
        Err(CommandError::InvalidParams(message)) if message.contains("locked")
    ));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    assert_eq!(ids(&s).len(), 2);
    // Unchanged group on a locked via is still a no-op.
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": [vias[1]], "group": group})).unwrap();
    assert_eq!(s.revision(), revision);
    run(&mut s, crate::SET_COPPER_LOCKED, json!({"vias": [vias[1]], "locked": false})).unwrap();
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    assert!(ids(&s).is_empty());
}

/// Copies and pastes leave the group behind, and untrusted clipboard text cannot supply it.
#[test]
fn clipboard_copies_leave_the_group_behind() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 1, 0);
    let selection = BoardSelection { vias: BTreeSet::from([vias[0]]), ..Default::default() };
    let plain = BoardFragment::capture(s.project().unwrap(), &selection, false).unwrap().to_text().unwrap();
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": Uuid::from_u128(3)})).unwrap();
    let text = BoardFragment::capture(s.project().unwrap(), &selection, false).unwrap().to_text().unwrap();
    assert_eq!(text, plain);

    let fragment = BoardFragment::from_text(&text).unwrap();
    assert_eq!(fragment.to_text().unwrap(), plain);
    let mut injected: Value = serde_json::from_str(&text).unwrap();
    assert!(injected["vias"][0].get("stitch_group").is_none());
    injected["vias"][0]["stitch_group"] = json!(Uuid::from_u128(3));
    assert!(
        matches!(BoardFragment::from_text(&injected.to_string()), Err(CommandError::InvalidParams(message)) if message.contains("via stitch groups"))
    );
    injected["vias"][0]["stitch_group"] = Value::Null;
    assert!(matches!(BoardFragment::from_text(&injected.to_string()), Err(CommandError::InvalidParams(_))));

    let options = BoardPasteOptions::default();
    let (candidate, selected) = fragment.placed(s.project().unwrap(), Point { x_nm: -20_000_000, y_nm: -36_000_000 }, 10_000, &options).unwrap();
    let copy = candidate.board.vias.iter().find(|v| selected.vias.contains(&v.id)).unwrap();
    assert_eq!(copy.stitch_group, None);
}

/// Cut of a selection holding a grouped via is refused, on both entry points and alone or mixed
/// with ungrouped copper, leaving the project, history and clipboard untouched; Move keeps the group.
#[test]
fn cut_refuses_grouped_vias_and_move_keeps_the_group() {
    use crate::board::{clipboard::CUT, movement::MOVE_ITEMS};
    let mut s = routed_fixture();
    let group = Uuid::from_u128(0x5717_0c07);
    let grouped = place_vias(&mut s, 2, 0);
    let loose = place_vias(&mut s, 1, 1);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": grouped, "group": group})).unwrap();
    let board = view(&s).target.board;
    let before = s.snapshot().unwrap();
    let saved = encode_documents(before.clone()).unwrap();
    let (revision, undo, redo) = (s.revision(), s.undo.len(), s.redo.len());
    for vias in [vec![grouped[0]], vec![grouped[0], grouped[1], loose[0]]] {
        let request = json!({"board": board, "items": {"vias": vias}, "expected_revision": revision});
        for error in [s.execute(CUT, &request).unwrap_err(), s.apply(CUT, &request).unwrap_err()] {
            assert!(
                matches!(&error, CommandError::InvalidParams(message) if message.contains("stitch-group membership") && message.contains("Use Move")),
                "{error}"
            );
        }
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!((s.revision(), s.undo.len(), s.redo.len()), (revision, undo, redo));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    }
    let selection = BoardSelection { vias: BTreeSet::from([grouped[0]]), ..Default::default() };
    assert!(BoardFragment::capture(s.project().unwrap(), &selection, true).is_err());
    assert!(BoardFragment::capture(s.project().unwrap(), &selection, false).is_ok());

    // An ungrouped via still cuts.
    let cut = s.execute(CUT, &json!({"board": board, "items": {"vias": [loose[0]]}, "expected_revision": revision})).unwrap();
    assert!(cut["clipboard"].as_str().is_some());
    assert!(!ids(&s).contains(&loose[0]));

    // Move relocates the grouped vias with their identities and group intact.
    let at = view(&s).vias().iter().find(|v| v.id == grouped[0]).unwrap().at;
    run(&mut s, MOVE_ITEMS, json!({"items": {"vias": grouped}, "dx_nm": 500_000, "dy_nm": 0})).unwrap();
    assert_eq!(view(&s).vias().iter().find(|v| v.id == grouped[0]).unwrap().at.x_nm, at.x_nm + 500_000);
    assert!(view(&s).vias().iter().filter(|v| grouped.contains(&v.id)).all(|v| v.stitch_group == Some(group)));
    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group})).unwrap();
    assert!(ids(&s).is_empty());
}

/// Board diff reports stitch group additions, changes, clears and group removals cleanly.
#[test]
fn board_diff_reports_stitch_group_changes() {
    let mut s = routed_fixture();
    let vias = place_vias(&mut s, 1, 0);
    let target = view(&s).target;
    let before = s.snapshot().unwrap();
    let group_a = Uuid::from_u128(0xaaaa);
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": vias, "group": group_a})).unwrap();
    let grouped = s.snapshot().unwrap();

    let diff = compare(&before, &grouped, target, MAX_REPORTED_CHANGES).unwrap();
    assert_eq!(diff.counts.changed, 1);
    assert_eq!(diff.changes[0].kind, ObjectKind::Via);
    assert_eq!(diff.changes[0].id, ObjectId::Uuid(vias[0]));
    match &diff.changes[0].change {
        Change::Changed { properties } => {
            assert_eq!(properties["stitch_group"].before, None);
            assert_eq!(properties["stitch_group"].after, Some(json!(group_a)));
        }
        other => panic!("expected Changed, got {other:?}"),
    }

    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group_a})).unwrap();
    let removed = s.snapshot().unwrap();
    let remove_diff = compare(&grouped, &removed, target, MAX_REPORTED_CHANGES).unwrap();
    assert_eq!(remove_diff.counts.removed, 1);
    assert_eq!(remove_diff.changes[0].id, ObjectId::Uuid(vias[0]));
}

/// Multiple large stitch groups round-trip and remove independently without touching siblings.
#[test]
fn multiple_large_stitch_groups_remove_independently() {
    let mut s = routed_fixture();
    let group_a = Uuid::from_u128(0xa001);
    let group_b = Uuid::from_u128(0xb002);
    let mut a_vias = Vec::with_capacity(100);
    let mut b_vias = Vec::with_capacity(100);
    for row in 0..5 {
        a_vias.extend(place_vias(&mut s, 20, row));
        b_vias.extend(place_vias(&mut s, 20, row + 5));
    }
    let ungrouped = place_vias(&mut s, 10, 10);

    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": a_vias, "group": group_a})).unwrap();
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": b_vias, "group": group_b})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(board_document(&saved).1["format"], STITCH_GROUP_BOARD_FORMAT);
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group_a})).unwrap();
    let expected_after_a: BTreeSet<Uuid> = b_vias.iter().chain(&ungrouped).copied().collect();
    assert_eq!(ids(&s), expected_after_a);
    assert_eq!(board_document(&encode_documents(s.snapshot().unwrap()).unwrap()).1["format"], STITCH_GROUP_BOARD_FORMAT);

    run(&mut s, REMOVE_STITCH_GROUP, json!({"group": group_b})).unwrap();
    assert_eq!(ids(&s), ungrouped.iter().copied().collect());
    assert_eq!(board_document(&encode_documents(s.snapshot().unwrap()).unwrap()).1["format"], CURRENT_BOARD_FORMAT);
}

/// Metered board checks inspect vias one per step, short-circuit once a stitch group decides the
/// format on boards without arcs or teardrops, and agree with `check_board_document_size`.
#[test]
fn metered_board_checks_detect_stitch_groups_incrementally() {
    let mut s = routed_fixture();
    let _vias = place_vias(&mut s, 6, 0);

    // Plain vias are scanned one per step and stay on CURRENT_BOARD_FORMAT.
    let plain = s.snapshot().unwrap();
    let via_count = plain.board.vias.len();
    let target_via = plain.board.vias[1].id;
    let mut plain_encoder = crate::persistence::DocumentsEncoder::new(plain.clone());
    let mut plain_progress = Vec::new();
    let plain_docs = (0..4096)
        .find_map(|_| {
            let encoded = plain_encoder.step(1).unwrap();
            if let Some(index) = plain_encoder.board_via_checks_progress() {
                plain_progress.push(index);
            }
            encoded
        })
        .unwrap();
    assert_eq!(plain_progress, (0..=via_count).collect::<Vec<_>>());
    assert_eq!(plain_docs, encode_documents(plain.clone()).unwrap());
    assert!(crate::persistence::check_board_document_size(&plain).is_ok());

    // Grouping only the second via short-circuits the via check pass right after index 1.
    run(&mut s, SET_VIA_STITCH_GROUP, json!({"vias": [target_via], "group": Uuid::from_u128(0x5717_0001)})).unwrap();
    let grouped = s.snapshot().unwrap();
    let mut grouped_encoder = crate::persistence::DocumentsEncoder::new(grouped.clone());
    let mut grouped_progress = Vec::new();
    let grouped_docs = (0..4096)
        .find_map(|_| {
            let encoded = grouped_encoder.step(1).unwrap();
            if let Some(index) = grouped_encoder.board_via_checks_progress() {
                grouped_progress.push(index);
            }
            encoded
        })
        .unwrap();
    assert_eq!(grouped_progress, vec![0, 1]);
    assert_eq!(board_document(&grouped_docs).1["format"], STITCH_GROUP_BOARD_FORMAT);
    assert_eq!(grouped_docs, encode_documents(grouped.clone()).unwrap());
    assert!(crate::persistence::check_board_document_size(&grouped).is_ok());

    // Size preflight enforces the same setup requirement as full encoding.
    let mut missing_setup = (*grouped).clone();
    Arc::make_mut(&mut missing_setup.board).setup = None;
    let missing_setup = Arc::new(missing_setup);
    let expected_err = encode_documents(missing_setup.clone()).unwrap_err();
    assert!(expected_err.contains("via stitch groups require a board setup"));
    assert_eq!(crate::persistence::check_board_document_size(&missing_setup).unwrap_err(), expected_err);
}

/// Both stitch-group commands publish the non-nil UUID schema for `group`, matching runtime checks.
#[test]
fn stitch_group_command_schemas_reject_nil_uuid() {
    let expected = crate::non_nil_uuid_schema();
    for id in [SET_VIA_STITCH_GROUP, REMOVE_STITCH_GROUP] {
        let described = crate::command(id).unwrap().to_json();
        let mut group_schema = described["params"]["properties"]["group"].clone();
        group_schema.as_object_mut().unwrap().remove("description");
        assert_eq!(group_schema, expected, "{id} `group` schema should exclude the nil UUID");
    }
}

/// `pcb.set_via_stitch_group` publishes the mutually exclusive choice between `group` and
/// `clear: true`, matching the runtime `InvalidParams` checks.
#[test]
fn set_via_stitch_group_schema_requires_group_or_clear_true() {
    let params = crate::command(SET_VIA_STITCH_GROUP).unwrap().to_json()["params"].clone();
    let expected = json!([
        {"required": ["group"], "not": {"required": ["clear"]}},
        {"required": ["clear"], "properties": {"clear": {"const": true}}, "not": {"required": ["group"]}},
    ]);
    assert_eq!(params["oneOf"], expected);
    assert!(crate::command(REMOVE_STITCH_GROUP).unwrap().to_json()["params"].get("oneOf").is_none());

    let matches_branch = |branch: &Value, candidate: &Value| {
        let obj = candidate.as_object().unwrap();
        let req_ok = branch["required"].as_array().is_none_or(|keys| keys.iter().all(|k| obj.contains_key(k.as_str().unwrap())));
        let not_ok = branch["not"]["required"].as_array().is_none_or(|keys| !keys.iter().all(|k| obj.contains_key(k.as_str().unwrap())));
        let props_ok = branch["properties"].as_object().is_none_or(|p| p.iter().all(|(k, r)| obj.get(k).is_none_or(|v| v == &r["const"])));
        req_ok && not_ok && props_ok
    };
    let branches = params["oneOf"].as_array().unwrap();
    let group = Uuid::from_u128(77);
    for (candidate, expected_valid) in [
        (json!({"group": group}), true),
        (json!({"clear": true}), true),
        (json!({}), false),
        (json!({"clear": false}), false),
        (json!({"group": group, "clear": true}), false),
        (json!({"group": group, "clear": false}), false),
    ] {
        let matched = branches.iter().filter(|branch| matches_branch(branch, &candidate)).count();
        assert_eq!(matched == 1, expected_valid, "{candidate} matched {matched} branch(es)");
    }
}
