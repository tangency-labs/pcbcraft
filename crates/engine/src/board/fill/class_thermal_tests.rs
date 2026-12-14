//! Net-class thermal intent as fill applies it: precedence over the zone, pad overrides above
//! it, conflicts, invalidation, Undo/Redo, reopening and schematic-side class edits.
use super::tests::fixture;
use super::*;
use crate::{
    Session,
    board::{class_thermal::Source, track::tests::view},
    net_classes,
    nets::{ClassTarget, SET_CLASSES},
};
use serde_json::{Value, json};

/// The zone's saved net identity, addressed as the schematic Rules page addresses a net.
fn zone_net(s: &Session) -> Value {
    let project = s.project().unwrap();
    json!(ClassTarget::Persistent { project: project.id(), scope: project.net_scope(), net: view(s).zones()[0].net })
}

/// Create a class through the shared command and return its stable ID.
fn class(s: &mut Session, name: &str, thermal: Value) -> Uuid {
    s.apply(net_classes::CREATE, &json!({"name":name,"rules":{},"thermal":thermal,"expected_revision":s.revision()})).unwrap();
    s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

/// Bind the zone's net to exactly `classes`.
fn assign(s: &mut Session, classes: &[Uuid]) {
    s.apply(SET_CLASSES, &json!({"target":zone_net(s),"classes":classes,"expected_revision":s.revision()})).unwrap();
}

/// Airwires left after a fresh fill of the current snapshot.
fn filled_lines(s: &Session) -> usize {
    let v = view(s);
    v.ratsnest_with_copper(&compute(v).unwrap().copper).unwrap().lines.len()
}

/// Zone-net pads on the zone's layer, with the inherited pad process the fill resolves.
fn zone_pads(v: BoardView<'_>) -> Vec<Obstacle> {
    let zone = &v.zones()[0];
    obstacles(v, &BoardGeometry::new(v))
        .unwrap()
        .into_iter()
        .filter(|pad| pad.pad && pad.net == Some(zone.net) && pad.object.layers.contains(&zone.layers[0]))
        .collect()
}

/// A class connection and gap replace the zone's own for its pads; the zone record, outline and
/// clearance stay as authored, and settings the class leaves out stay the zone's.
#[test]
fn class_thermal_intent_replaces_the_zone_setting_without_editing_the_zone() {
    let mut s = fixture(Connection::Solid, 0);
    let unfilled = view(&s).ratsnest().unwrap().lines.len();
    assert!(filled_lines(&s) < unfilled, "the solid zone joins its pads");
    let zones: Vec<Zone> = view(&s).zones().to_vec();
    let isolated = class(&mut s, "Isolated", json!({"connection":"none","thermal_gap_nm":650_000}));
    assign(&mut s, &[isolated]);
    assert_eq!(view(&s).zones(), zones.as_slice(), "class edits never change zone records");

    let thermal = s.project().unwrap().zone_thermal(&zones[0]).unwrap();
    assert_eq!((thermal.connection, thermal.thermal_gap_nm, thermal.spoke_width_nm), (Connection::None, 650_000, 300_000));
    assert_eq!(thermal.sources.connection, Source::Class { classes: vec![isolated] });
    assert_eq!(thermal.sources.spoke_width_nm, Source::Zone);
    assert_eq!(filled_lines(&s), unfilled, "the class isolates the pads");

    let v = view(&s);
    let fill = compute(v).unwrap();
    let pads = zone_pads(v);
    assert!(!pads.is_empty());
    for pad in &pads {
        assert!(fill.zones[0].islands.iter().all(|island| !intersects_copper(&island.region, &pad.object.contour, 650_000).unwrap()));
    }
    // Foreign copper keeps the board clearance; the class thermal settings do not relax it.
    assert_eq!(zones[0].options.clearance_nm, None);
    assert_eq!(fill.zones[0].clearance_nm, v.effective_rules().values.clearance_nm + CLEARANCE_RESERVE_NM);
}

/// Pad overrides outrank the class, which outranks the zone.
#[test]
fn pad_overrides_outrank_class_thermal_intent() {
    use super::super::{definition::USER_ARTWORK_FORMAT, pad_process};
    let mut s = fixture(Connection::Thermal, 0);
    let isolated = class(&mut s, "Isolated", json!({"connection":"none","thermal_gap_nm":650_000}));
    assign(&mut s, &[isolated]);
    let first = zone_pads(view(&s)).into_iter().next().unwrap();
    let (footprint, number) = first.object.name.split_once(':').unwrap();
    let footprint_id = footprint.strip_prefix("footprint-").unwrap().parse::<u64>().unwrap();
    let mut snapshot = s.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut snapshot.board);
    let key = board.footprints().iter().find(|placed| placed.id == footprint_id).unwrap().key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.pads.iter_mut().find(|pad| pad.number == number).unwrap().process =
        Some(pad_process::Process { zone_connection: Some(pad_process::Connection::Solid), ..pad_process::Process::default() });
    let v = snapshot.board_view(view(&s).target).unwrap();
    let fill = compute(v).unwrap();
    let effective = v.project().effective_zone_options(&v.zones()[0]).unwrap();
    let (mut solid, mut isolated_pads) = (0, 0);
    for pad in zone_pads(v) {
        let (mode, gap, _) = pad.process.resolve(&effective, pad.through_hole);
        let islands = &fill.zones[0].islands;
        if mode == Connection::Solid {
            assert!(islands.iter().any(|island| intersects_copper(&island.region, &pad.object.contour, 0).unwrap()));
            solid += 1;
        } else {
            assert_eq!((mode, gap), (Connection::None, 650_000), "pads without an override follow the class");
            assert!(islands.iter().all(|island| !intersects_copper(&island.region, &pad.object.contour, gap).unwrap()));
            isolated_pads += 1;
        }
    }
    assert!(solid > 0, "the pad override wins over the class");
    assert!(solid + isolated_pads > 0);
}

/// Disagreeing classes leave the contested setting to the zone and say so.
#[test]
fn conflicting_classes_fall_back_to_the_zone_setting() {
    let mut s = fixture(Connection::Solid, 0);
    let unfilled = view(&s).ratsnest().unwrap().lines.len();
    let none = class(&mut s, "None", json!({"connection":"none"}));
    let thermal = class(&mut s, "Thermal", json!({"connection":"thermal","spoke_width_nm":400_000}));
    assign(&mut s, &[none, thermal]);
    let zone = view(&s).zones()[0].clone();
    let effective = s.project().unwrap().zone_thermal(&zone).unwrap();
    assert_eq!(effective.connection, Connection::Solid);
    assert_eq!(effective.sources.connection, Source::ClassConflict { classes: vec![none.min(thermal), none.max(thermal)] });
    assert_eq!(effective.spoke_width_nm, 400_000, "an uncontested setting still applies");
    assert!(filled_lines(&s) < unfilled, "the zone's solid connection applies");
    let inspected = s.project().unwrap().inspect_zones();
    assert_eq!(inspected[0]["effective_thermal"]["sources"]["connection"]["kind"], "class_conflict");
}

/// A class thermal edit invalidates the fill without touching zone geometry; Undo, Redo and
/// reopening each select the material of their own snapshot, and an unchanged save is a zero diff.
#[test]
fn class_thermal_edits_invalidate_fill_through_undo_redo_and_reopen() {
    let mut s = fixture(Connection::Solid, 0);
    let id = class(&mut s, "Power", json!({}));
    assign(&mut s, &[id]);
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let connected = view(&s).ratsnest().unwrap().lines.len();
    let zones: Vec<Zone> = view(&s).zones().to_vec();
    let board_path = s.project().unwrap().board_document_path().unwrap();
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();

    s.apply(net_classes::UPDATE, &json!({"class":id,"name":"Power","rules":{},"thermal":{"connection":"none"},"expected_revision":s.revision()}))
        .unwrap();
    assert!(view(&s).filled_zones().is_none(), "the class edit invalidates the fill");
    assert_eq!(view(&s).zones(), zones.as_slice());
    let after = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(after[&board_path], before[&board_path], "the board document is not rewritten");
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let disconnected = view(&s).ratsnest().unwrap().lines.len();
    assert!(disconnected > connected);

    s.apply("edit.undo", &json!(null)).unwrap();
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), connected);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &json!(null)).unwrap();
    assert!(view(&s).filled_zones().is_none());

    let docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(docs, after);
    s.open_snapshot(crate::persistence::decode_documents(&docs).unwrap());
    assert!(view(&s).filled_zones().is_none());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    assert_eq!(view(&s).ratsnest().unwrap().lines.len(), disconnected);
    assert_eq!(view(&s).zones(), zones.as_slice());
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), docs);
}
