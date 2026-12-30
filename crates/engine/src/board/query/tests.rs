use super::*;
use crate::{
    board::track::tests::{copper_layers, route, routed_fixture, view},
    persistence::encode_documents,
    schematic::Point,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Use the shared engine catalog with a current revision and main's native label handles.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Look up a chooser target only while constructing a shared-command fixture.
fn via_target(session: &Session, name: &str) -> Value {
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let net = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap();
    json!({"kind":"derived","anchor":net["anchor"]})
}

/// Build two routed layers with an accepted-net via, different-net via and unassigned via.
/// The inherited fixture has two accepted nets; the separate explicit intent supplies a third.
fn fixture() -> Session {
    let mut session = routed_fixture();
    edit(&mut session, crate::net_labels::ADD, json!({"name":"OTHER","style":"global","x_nm":-50_000_000,"y_nm":0}));
    for (name, x_nm) in [("ACCEPTED", -30_000_000), ("OTHER", -22_000_000)] {
        let target = via_target(&session, name);
        edit(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":x_nm,"y_nm":-30_000_000},"target":target}));
    }
    edit(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":-19_000_000,"y_nm":-30_000_000}}));
    let [front, back] = copper_layers(&session).try_into().unwrap();
    let at = |x_nm| Point { x_nm, y_nm: -30_000_000 };
    route(&mut session, front, &[at(-30_000_000), at(-27_000_000)]).unwrap();
    route(&mut session, back, &[at(-30_000_000), at(-32_000_000)]).unwrap();
    route(&mut session, front, &[at(-22_000_000), at(-24_000_000)]).unwrap();
    session
}

/// Invalid circular copper geometry must fail closed across both net and non-net queries
/// without returning partial matches or altering session state.
#[test]
fn board_query_refuses_invalid_arcs_without_returning_partial_matches() {
    let mut session = fixture();
    let target = view(&session).target;
    let layer = copper_layers(&session)[0];
    assert!(!session.query_board_objects(target, "true").unwrap().objects.is_empty());
    let mut project = session.snapshot().unwrap().as_ref().clone();
    Arc::make_mut(&mut project.board).arcs.push(super::super::arc::ArcTrack {
        id: Uuid::from_u128(0xc099),
        layer,
        width_nm: 200_000,
        center: Point { x_nm: 0, y_nm: 0 },
        start: Point { x_nm: 0, y_nm: 0 },
        end: Point { x_nm: 0, y_nm: 0 },
        direction: super::super::arc::Direction::Clockwise,
    });
    session.open_snapshot(Arc::new(project));
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let layer_name = view(&session).layers().into_iter().find(|entry| entry.id == layer).unwrap().name;
    let layer_query = format!("layer = {}", json!(layer_name));
    for query in ["true", "kind = \"arc\"", layer_query.as_str(), "net = \"ACCEPTED\""] {
        let error = session.query_board_objects(target, query).unwrap_err();
        assert_eq!(error, Error::UnsupportedGeometry);
    }
    assert_eq!(session.query_board_objects(target, "net_class = \"X\"").unwrap_err(), Error::UnsupportedPredicate { offset: 0 });
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
}

/// Invalid compound pad geometry must fail closed across both net and non-net queries,
/// whether or not routed copper is present, without altering session state.
#[test]
fn board_query_refuses_invalid_compound_pads_without_returning_partial_matches() {
    let mut session = fixture();
    let target = view(&session).target;
    let layer = copper_layers(&session)[0];
    assert!(!session.query_board_objects(target, "true").unwrap().objects.is_empty());
    let mut project = session.snapshot().unwrap().as_ref().clone();
    {
        use super::super::{
            compound_pad::{Anchor, CompoundPad},
            definition::PadShape,
        };
        let board = Arc::make_mut(&mut project.board);
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.pads[0].shape = PadShape::Compound {
            geometry: Arc::new(CompoundPad { anchor: Anchor::Rectangle, primitives: Vec::new() }),
            offset_nm: 0,
            paste_anchor_height_nm: None,
        };
    }
    session.open_snapshot(Arc::new(project.clone()));
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let layer_name = view(&session).layers().into_iter().find(|entry| entry.id == layer).unwrap().name;
    let layer_query = format!("layer = {}", json!(layer_name));
    let queries =
        ["true", "false", "kind = \"track\"", "kind = \"arc\"", "kind = \"via\"", layer_query.as_str(), "net = \"ACCEPTED\"", "net != \"ACCEPTED\""];
    for query in queries {
        assert_eq!(session.query_board_objects(target, query).unwrap_err(), Error::UnsupportedGeometry, "{query}");
    }
    assert_eq!(session.query_board_objects(target, "net_class = \"X\"").unwrap_err(), Error::UnsupportedPredicate { offset: 0 });
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));

    // Clearing all routed copper must still fail closed on the invalid compound pad.
    let board = Arc::make_mut(&mut project.board);
    board.tracks.clear();
    board.arcs.clear();
    board.vias.clear();
    session.open_snapshot(Arc::new(project));
    for query in ["true", "kind = \"track\"", "net = \"ACCEPTED\""] {
        assert_eq!(session.query_board_objects(target, query).unwrap_err(), Error::UnsupportedGeometry, "{query}");
    }
}

/// Create an authored label and return the endpoint token used by shared wiring commands.
fn label(session: &mut Session, name: &str, x_nm: i64) -> String {
    edit(session, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":x_nm,"y_nm":0}));
    session.project().unwrap().net_labels().iter().find(|label| label.name == name).unwrap().object_id()
}

/// Place an assigned via away from other copper and route one segment through its center.
/// Return the two authored identities, independently of any name reported by board inspection.
fn assigned_copper(session: &mut Session, name: &str, x_nm: i64) -> BTreeSet<ObjectMatch> {
    let at = Point { x_nm, y_nm: -30_000_000 };
    let target = via_target(session, name);
    edit(session, crate::ADD_VIA, json!({"at":at,"target":target}));
    let layer = copper_layers(session)[0];
    route(session, layer, &[at, Point { x_nm: x_nm + 2_000_000, ..at }]).unwrap();
    let board = view(session);
    let track = board.tracks().iter().find(|track| track.start == at || track.end == at).unwrap();
    let via = board.vias().iter().find(|via| via.at == at).unwrap();
    BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: track.id }, ObjectMatch { kind: ObjectKind::Via, id: via.id }])
}

/// Compare the complete match list with exact authored identities, including duplicate refusal.
fn assert_net(session: &Session, name: &str, expected: &BTreeSet<ObjectMatch>) {
    let result = session.query_board_objects(view(session).target, &format!("net = {}", json!(name))).unwrap();
    assert_eq!(result.objects.len(), expected.len());
    assert_eq!(&result.objects.into_iter().collect::<BTreeSet<_>>(), expected);
}

/// Before acceptance, label-only intent shares its electrical row and remains selectable for classes.
#[test]
fn live_label_only_via_uses_its_electrical_row() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    assert!(session.project().unwrap().board.baseline.is_none());
    label(&mut session, "OTHER", -50_000_000);
    let expected = assigned_copper(&mut session, "OTHER", -30_000_000);
    assert_net(&session, "OTHER", &expected);
    let board = view(&session);
    let address = board.vias()[0].net_assignment.unwrap();
    let target = crate::nets::ClassTarget::Persistent { project: address.project, scope: address.scope, net: address.net };
    for object in expected {
        assert_eq!(board.net_class_target_for_copper(&object.id.to_string()).unwrap().as_ref(), Some(&target));
    }
}

/// A pending name neither shadows the accepted net nor becomes a selector until a via uses it.
#[test]
fn unassigned_registry_names_do_not_shadow_accepted_nets() {
    let mut session = routed_fixture();
    let expected = assigned_copper(&mut session, "ACCEPTED", -30_000_000);
    let original = session.project().unwrap().net_labels().iter().find(|label| label.name == "ACCEPTED").unwrap();
    let rename = json!({"id":original.object_id(),"name":"RENAMED","style":"global","x_nm":original.at.x_nm,"y_nm":original.at.y_nm});
    edit(&mut session, crate::net_labels::SET, rename);
    label(&mut session, "ACCEPTED", -50_000_000);
    label(&mut session, "UNASSIGNED", -55_000_000);
    for name in ["ACCEPTED", "UNASSIGNED"] {
        let target = via_target(&session, name);
        edit(&mut session, crate::nets::PROMOTE, json!({"anchor":target["anchor"]}));
    }
    assert_net(&session, "ACCEPTED", &expected);
    for name in ["RENAMED", "UNASSIGNED"] {
        assert_eq!(
            session.query_board_objects(view(&session).target, &format!("net = {}", json!(name))).unwrap_err(),
            Error::UnknownValue { field: TextField::Net, value: name.into(), offset: 0 }
        );
    }
    let distinct = assigned_copper(&mut session, "ACCEPTED", -22_000_000);
    assert!(distinct.is_disjoint(&expected));
    assert_eq!(
        session.query_board_objects(view(&session).target, "net = \"ACCEPTED\"").unwrap_err(),
        Error::AmbiguousValue { field: TextField::Net, value: "ACCEPTED".into(), offset: 0 }
    );
}

/// A live explicit-only identity contributes all its authored names, not just its display name.
#[test]
fn explicit_only_via_on_accepted_board_resolves_secondary_alias() {
    let mut session = routed_fixture();
    let primary = label(&mut session, "EXPLICIT", -50_000_000);
    let alias = label(&mut session, "SECONDARY", -55_000_000);
    edit(&mut session, crate::DRAW_WIRE, json!({"from":{"net_label":primary},"to":{"net_label":alias},"bends":[]}));
    let expected = assigned_copper(&mut session, "EXPLICIT", -30_000_000);
    for name in ["EXPLICIT", "SECONDARY"] {
        assert_net(&session, name, &expected);
    }
}

/// Compare stable IDs with a hand filter of inspected track layers and via nets. Also check
/// authored coordinates so that an accidentally empty or mislabeled inspection cannot pass.
#[test]
fn query_by_net_and_layer_matches_hand_filtered_board() {
    let session = fixture();
    let board = view(&session);
    let inspection = session.inspect();
    let data = &inspection["project"]["boards"][0];
    let track_nets = board.copper_nets().unwrap();
    for layer_id in copper_layers(&session) {
        let name = board.layers().into_iter().find(|layer| layer.id == layer_id).unwrap().name;
        let text = format!("net = \"ACCEPTED\" and layer = {}", json!(name));
        let read = session.query_board_objects(board.target, &text).unwrap();
        let mut expected = BTreeSet::new();
        for track in data["tracks"].as_array().unwrap() {
            let id: Uuid = serde_json::from_value(track["id"].clone()).unwrap();
            if track["layer"] == json!(layer_id) && track_nets.get(&id).is_some_and(|name| name == "ACCEPTED") {
                expected.insert(ObjectMatch { kind: ObjectKind::Track, id });
            }
        }
        for via in data["vias"].as_array().unwrap() {
            if via["net"] == "ACCEPTED" {
                expected.insert(ObjectMatch { kind: ObjectKind::Via, id: serde_json::from_value(via["id"].clone()).unwrap() });
            }
        }
        let track = board.tracks().iter().find(|track| track.layer == layer_id && track.start.x_nm == -30_000_000).unwrap();
        let via = board.vias().iter().find(|via| via.at.x_nm == -30_000_000).unwrap();
        assert_eq!(
            expected,
            BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: track.id }, ObjectMatch { kind: ObjectKind::Via, id: via.id }])
        );
        assert_eq!((read.board(), read.revision()), (board.target, session.revision()));
        assert_eq!(read.objects.len(), expected.len());
        assert_eq!(read.objects.into_iter().collect::<BTreeSet<_>>(), expected);
    }
    assert!(session.query_board_objects(board.target, "kind = \"arc\"").unwrap().objects.is_empty());
}

/// Querying a synthetic board with tracks, native circular arcs and vias matches a
/// hand-written filter over authored copper and net connectivity, including layer isolation,
/// isolated arcs and shorted copper islands.
#[test]
fn query_by_net_and_layer_includes_native_arcs_and_matches_hand_filter() {
    let mut session = fixture();
    let target = view(&session).target;
    let [front, back] = copper_layers(&session).try_into().unwrap();
    let front_accepted_arc = Uuid::from_u128(0xa101);
    let back_accepted_arc = Uuid::from_u128(0xa102);
    let front_other_arc = Uuid::from_u128(0xa103);
    let front_isolated_arc = Uuid::from_u128(0xa104);
    let arc_json = |id: Uuid, layer: Uuid, cx: i64, cy: i64, sx: i64, sy: i64, ex: i64, ey: i64, direction: &str| {
        json!({
            "id": id,
            "layer": layer,
            "width_nm": 200_000,
            "center": {"x_nm": cx, "y_nm": cy},
            "start": {"x_nm": sx, "y_nm": sy},
            "end": {"x_nm": ex, "y_nm": ey},
            "direction": direction
        })
    };
    let clean_arcs = vec![
        arc_json(front_accepted_arc, front, -27_000_000, -29_000_000, -27_000_000, -30_000_000, -26_000_000, -29_000_000, "counterclockwise"),
        arc_json(back_accepted_arc, back, -32_000_000, -29_000_000, -32_000_000, -30_000_000, -33_000_000, -29_000_000, "clockwise"),
        arc_json(front_other_arc, front, -22_000_000, -29_000_000, -22_000_000, -30_000_000, -21_000_000, -29_000_000, "counterclockwise"),
        arc_json(front_isolated_arc, front, -40_000_000, -30_000_000, -39_000_000, -30_000_000, -40_000_000, -29_000_000, "clockwise"),
    ];
    edit(&mut session, super::super::arc::SET_ARCS, json!({"board": target.board, "arcs": clean_arcs}));

    let board = view(&session);
    let copper_nets = board.copper_nets().unwrap();
    assert_eq!(copper_nets.get(&front_accepted_arc).map(String::as_str), Some("ACCEPTED"));
    assert_eq!(copper_nets.get(&back_accepted_arc).map(String::as_str), Some("ACCEPTED"));
    assert_eq!(copper_nets.get(&front_other_arc).map(String::as_str), Some("OTHER"));
    assert!(!copper_nets.contains_key(&front_isolated_arc));

    use crate::board::connectivity_selection::Target;
    let selection = board.resolve_connectivity(Target::Copper { id: front_accepted_arc }).unwrap();
    assert_eq!(selection.items.arcs, BTreeSet::from([front_accepted_arc, back_accepted_arc]));
    assert_eq!(selection.items.tracks.len(), 2);
    assert_eq!(selection.items.vias.len(), 1);
    assert!(selection.pads.is_empty(), "disconnected pads on the same net stay out of a copper pick");
    let isolated = board.resolve_connectivity(Target::Copper { id: front_isolated_arc }).unwrap();
    assert_eq!(isolated.membership, None);
    assert!(isolated.pads.is_empty());
    assert_eq!(isolated.items.arcs, BTreeSet::from([front_isolated_arc]));
    assert!(isolated.items.tracks.is_empty() && isolated.items.vias.is_empty() && isolated.items.zones.is_empty());
    let whole_net = board.resolve_connectivity(Target::Net { index: selection.membership.unwrap() }).unwrap();
    assert_eq!(whole_net.items, selection.items);
    assert_eq!(whole_net.pads.len(), 3, "an explicit net target includes disconnected pads on the net");

    for (layer_id, expected_arc) in [(front, front_accepted_arc), (back, back_accepted_arc)] {
        let name = board.layers().into_iter().find(|layer| layer.id == layer_id).unwrap().name;
        let expected: BTreeSet<_> = board
            .tracks()
            .iter()
            .filter(|track| track.layer == layer_id && copper_nets.get(&track.id).is_some_and(|n| n == "ACCEPTED"))
            .map(|track| ObjectMatch { kind: ObjectKind::Track, id: track.id })
            .chain(
                board
                    .arc_tracks()
                    .iter()
                    .filter(|arc| arc.layer == layer_id && copper_nets.get(&arc.id).is_some_and(|n| n == "ACCEPTED"))
                    .map(|arc| ObjectMatch { kind: ObjectKind::Arc, id: arc.id }),
            )
            .chain(
                board
                    .vias()
                    .iter()
                    .filter(|via| copper_nets.get(&via.id).is_some_and(|n| n == "ACCEPTED"))
                    .map(|via| ObjectMatch { kind: ObjectKind::Via, id: via.id }),
            )
            .collect();
        assert!(expected.contains(&ObjectMatch { kind: ObjectKind::Arc, id: expected_arc }));
        assert_eq!(expected.len(), 3, "one track, one circular arc and one through via on {name}");
        for text in [
            format!("net = \"ACCEPTED\" and layer = {}", json!(name)),
            format!("(kind = \"track\" or kind = \"arc\" or kind = \"via\") and layer = {} and not net != \"ACCEPTED\"", json!(name)),
        ] {
            let read = session.query_board_objects(target, &text).unwrap();
            assert_eq!(read.objects.len(), expected.len());
            assert_eq!(read.objects.into_iter().collect::<BTreeSet<_>>(), expected);
        }
    }

    let all_arcs: BTreeSet<_> = session.query_board_objects(target, "kind = \"arc\"").unwrap().objects.into_iter().collect();
    assert_eq!(
        all_arcs,
        [front_accepted_arc, back_accepted_arc, front_other_arc, front_isolated_arc]
            .into_iter()
            .map(|id| ObjectMatch { kind: ObjectKind::Arc, id })
            .collect()
    );
    let isolated: BTreeSet<_> =
        session.query_board_objects(target, "kind = \"arc\" and net != \"ACCEPTED\" and net != \"OTHER\"").unwrap().objects.into_iter().collect();
    assert_eq!(isolated, BTreeSet::from([ObjectMatch { kind: ObjectKind::Arc, id: front_isolated_arc }]));

    // Bridge ACCEPTED and OTHER with a circular arc; the shorted island must lose positive net membership.
    let short_arc = Uuid::from_u128(0xa105);
    let mut shorted_arcs = clean_arcs;
    shorted_arcs.push(arc_json(short_arc, front, -25_500_000, -30_000_000, -27_000_000, -30_000_000, -24_000_000, -30_000_000, "clockwise"));
    edit(&mut session, super::super::arc::SET_ARCS, json!({"board": target.board, "arcs": shorted_arcs}));
    let board = view(&session);
    let shorted_nets = board.copper_nets().unwrap();
    assert!(!shorted_nets.contains_key(&short_arc));
    assert!(!shorted_nets.contains_key(&front_accepted_arc));
    assert!(!shorted_nets.contains_key(&front_other_arc));
    for net_name in ["ACCEPTED", "OTHER"] {
        let read = session.query_board_objects(target, &format!("net = {}", json!(net_name))).unwrap();
        let actual: BTreeSet<_> = read.objects.into_iter().collect();
        let expected: BTreeSet<_> = board
            .tracks()
            .iter()
            .filter(|t| shorted_nets.get(&t.id).is_some_and(|n| n == net_name))
            .map(|t| ObjectMatch { kind: ObjectKind::Track, id: t.id })
            .chain(
                board
                    .arc_tracks()
                    .iter()
                    .filter(|a| shorted_nets.get(&a.id).is_some_and(|n| n == net_name))
                    .map(|a| ObjectMatch { kind: ObjectKind::Arc, id: a.id }),
            )
            .chain(
                board
                    .vias()
                    .iter()
                    .filter(|v| shorted_nets.get(&v.id).is_some_and(|n| n == net_name))
                    .map(|v| ObjectMatch { kind: ObjectKind::Via, id: v.id }),
            )
            .collect();
        assert_eq!(actual, expected);
        assert!(!actual.contains(&ObjectMatch { kind: ObjectKind::Arc, id: short_arc }));
    }
}

/// Unnamed baseline-free schematic groups must not synthesize `"Unconnected"` into the net
/// catalog or collide with a real authored net literally named `"Unconnected"`.
#[test]
fn unnamed_baseline_free_groups_do_not_pollute_unconnected_selector() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    edit(&mut session, crate::DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":10_000_000,"y_nm":0},"bends":[]}));
    edit(&mut session, crate::DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":10_000_000},"to":{"x_nm":10_000_000,"y_nm":10_000_000},"bends":[]}));
    let graph = session.project().unwrap().borrowed_electrical_connectivity();
    assert!(graph.nets.len() >= 2);
    assert_eq!(graph.net_name(0), "Unconnected");
    assert_eq!(graph.borrowed_net_name(0), None);

    let target = view(&session).target;
    assert_eq!(
        session.query_board_objects(target, "net = \"Unconnected\"").unwrap_err(),
        Error::UnknownValue { field: TextField::Net, value: "Unconnected".into(), offset: 0 }
    );

    label(&mut session, "Unconnected", -50_000_000);
    let expected = assigned_copper(&mut session, "Unconnected", -30_000_000);
    assert_net(&session, "Unconnected", &expected);
}

/// Unnamed legacy baseline nets (without stored display names) must not synthesize
/// reference-and-terminal selectors such as `"R1.1"` or collide with authored nets of that name.
#[test]
fn unnamed_legacy_baseline_nets_do_not_synthesize_terminal_selectors() {
    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let (named, unnamed, named_pad, unnamed_pad) = {
        let board = view(&session);
        let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
        let named = baseline.nets.iter().position(|net| net.names.iter().any(|name| name == "ACCEPTED")).unwrap();
        let unnamed = baseline.nets.iter().position(|net| net.names.is_empty()).unwrap();
        let pad_center = |net: usize| board.footprints().flat_map(|f| f.pads).find(|p| p.net_membership == Some(net)).unwrap().center;
        (named, unnamed, pad_center(named), pad_center(unnamed))
    };
    let stub = |center: Point| [center, Point { x_nm: center.x_nm, y_nm: center.y_nm + 1_000_000 }];
    route(&mut session, layer, &stub(named_pad)).unwrap();
    route(&mut session, layer, &stub(unnamed_pad)).unwrap();
    let named_track = view(&session).tracks().iter().find(|track| track.start == named_pad).unwrap().id;
    let unnamed_track = view(&session).tracks().iter().find(|track| track.start == unnamed_pad).unwrap().id;

    let mut legacy = session.snapshot().unwrap().as_ref().clone();
    {
        let board = Arc::make_mut(&mut legacy.board);
        let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
        baseline.format = super::super::update::QUANTITY_FORMAT.into();
        for net in &mut baseline.nets {
            net.display_name = None;
            net.origin = None;
        }
        baseline.validate().unwrap();
    }
    session.open_snapshot(Arc::new(legacy));

    let fallback = {
        let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
        let fallback = baseline.net_name(unnamed).unwrap();
        assert!(fallback.contains('.') && fallback != "Unresolved net", "expected terminal fallback, got {fallback}");
        assert_eq!(baseline.resolved_net_name(unnamed), None);
        assert_eq!(baseline.resolved_net_name(named).as_deref(), Some("ACCEPTED"));
        fallback
    };

    let target = view(&session).target;
    let census = session.snapshot_census(target).unwrap().census;
    assert!(!census.by_net.contains_key(&fallback));
    assert_eq!(census.unresolved.tracks, 1);
    assert_eq!(census.by_net["ACCEPTED"].tracks, 1);
    assert_eq!(
        session.query_board_objects(target, &format!("net = {}", json!(fallback))).unwrap_err(),
        Error::UnknownValue { field: TextField::Net, value: fallback.clone(), offset: 0 }
    );
    assert_net(&session, "ACCEPTED", &BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: named_track }]));
    let complement: BTreeSet<_> = session.query_board_objects(target, "net != \"ACCEPTED\"").unwrap().objects.into_iter().collect();
    assert_eq!(complement, BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: unnamed_track }]));

    // An authored net literally carrying the terminal-fallback text still resolves unambiguously.
    let mut authored = session.snapshot().unwrap().as_ref().clone();
    {
        let board = Arc::make_mut(&mut authored.board);
        let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
        baseline.nets[named].names = vec![fallback.clone()];
        baseline.validate().unwrap();
    }
    session.open_snapshot(Arc::new(authored));
    assert_net(&session, &fallback, &BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: named_track }]));
}

/// Every declared board-local net name enters the accepted-board net catalog, even when no pad or
/// copper references it, and any collision with an accepted name or alias refuses the query.
#[test]
fn board_local_nets_enter_accepted_catalog_and_refuse_name_collisions() {
    use super::super::local_nets::{LocalNets, Row as LocalRow};

    let mut session = routed_fixture();
    let layer = copper_layers(&session)[0];
    let accepted_pad = {
        let board = view(&session);
        let baseline = session.project().unwrap().board.baseline.as_ref().unwrap();
        let named = baseline.nets.iter().position(|net| net.names.iter().any(|name| name == "ACCEPTED")).unwrap();
        board.footprints().flat_map(|f| f.pads).find(|p| p.net_membership == Some(named)).unwrap().center
    };
    route(&mut session, layer, &[accepted_pad, Point { x_nm: accepted_pad.x_nm, y_nm: accepted_pad.y_nm + 1_000_000 }]).unwrap();
    let local_start = Point { x_nm: -40_000_000, y_nm: -40_000_000 };
    route(&mut session, layer, &[local_start, Point { x_nm: -38_000_000, y_nm: -40_000_000 }]).unwrap();
    let accepted_track = view(&session).tracks().iter().find(|track| track.start == accepted_pad || track.end == accepted_pad).unwrap().id;
    let local_track = view(&session).tracks().iter().find(|track| track.start == local_start || track.end == local_start).unwrap().id;

    let mut project = session.snapshot().unwrap().as_ref().clone();
    {
        let board = Arc::make_mut(&mut project.board);
        let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
        let named = baseline.nets.iter().position(|net| net.names.iter().any(|name| name == "ACCEPTED")).unwrap();
        baseline.nets[named].names.push("ACCEPTED_ALIAS".into());
        baseline.nets[named].names.sort();
        baseline.validate().unwrap();
        let rows = vec![
            LocalRow::Net { id: 1, name: "LOCAL_ASSIGNED".into() },
            LocalRow::Net { id: 2, name: "LOCAL_UNREFERENCED".into() },
            LocalRow::Copper { object: local_track, net: 1 },
        ];
        board.local_nets = Arc::new(LocalNets::from_rows(rows, board).unwrap());
    }
    session.open_snapshot(Arc::new(project.clone()));

    let target = view(&session).target;
    let expected_accepted = BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: accepted_track }]);
    let expected_local = BTreeSet::from([ObjectMatch { kind: ObjectKind::Track, id: local_track }]);
    assert_net(&session, "ACCEPTED", &expected_accepted);
    assert_net(&session, "ACCEPTED_ALIAS", &expected_accepted);
    assert_net(&session, "LOCAL_ASSIGNED", &expected_local);
    assert!(session.query_board_objects(target, "net = \"LOCAL_UNREFERENCED\"").unwrap().objects.is_empty());

    // Even unreferenced board-local nets colliding with accepted names or aliases make them ambiguous.
    {
        let board = Arc::make_mut(&mut project.board);
        let rows = vec![
            LocalRow::Net { id: 1, name: "LOCAL_ASSIGNED".into() },
            LocalRow::Net { id: 2, name: "LOCAL_UNREFERENCED".into() },
            LocalRow::Net { id: 3, name: "ACCEPTED".into() },
            LocalRow::Net { id: 4, name: "ACCEPTED_ALIAS".into() },
            LocalRow::Copper { object: local_track, net: 1 },
        ];
        board.local_nets = Arc::new(LocalNets::from_rows(rows, board).unwrap());
    }
    session.open_snapshot(Arc::new(project));

    for (query, value) in [
        ("net = \"ACCEPTED\"", "ACCEPTED"),
        ("net != \"ACCEPTED\"", "ACCEPTED"),
        ("net = \"ACCEPTED_ALIAS\"", "ACCEPTED_ALIAS"),
        ("net != \"ACCEPTED_ALIAS\"", "ACCEPTED_ALIAS"),
    ] {
        assert_eq!(
            session.query_board_objects(target, query).unwrap_err(),
            Error::AmbiguousValue { field: TextField::Net, value: value.into(), offset: 0 }
        );
    }
    assert_net(&session, "LOCAL_ASSIGNED", &expected_local);
}

/// Baseline-free label-only nets resolve via the indexed overview lookup at 1,000-label scale.
#[test]
fn baseline_free_label_only_nets_resolve_at_scale() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let root = session.project().unwrap().sheet_target();
    for idx in 0..3 {
        edit(
            &mut session,
            crate::hierarchy::CREATE_CHILD,
            json!({"sheet": root.id(), "name": format!("Child{idx}"), "x_nm": 50_800_000 * (idx + 1), "y_nm": 25_400_000}),
        );
    }
    edit(&mut session, crate::net_labels::ADD, json!({"sheet":root.id(),"name":"SIG_0999","style":"global","x_nm":-50_000_000,"y_nm":0}));
    let expected = assigned_copper(&mut session, "SIG_0999", -30_000_000);
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let sheets = Arc::make_mut(&mut project.sheets);
    let mut next_id = 10_000u64;
    for (sheet_idx, sheet) in sheets.iter_mut().enumerate() {
        sheet.connectivity = Arc::default();
        let labels = Arc::make_mut(&mut sheet.net_labels);
        let count = if sheet_idx == 3 { 249 } else { 250 };
        for local_idx in 0..count {
            let n = sheet_idx * 250 + local_idx;
            labels.push(crate::net_labels::Label {
                id: next_id,
                name: format!("SIG_{n:04}"),
                style: crate::net_labels::Style::Global,
                at: Point { x_nm: (local_idx as i64) * 2_540_000, y_nm: -25_400_000 },
                rotation: 0,
                text: None,
                shape: None,
            });
            next_id += 1;
        }
    }
    project.numeric_id_high_water = Some(project.numeric_id_high_water.unwrap_or(0).max(next_id));
    project.named_graph = Arc::default();
    session.open_snapshot(Arc::new(project));
    assert_eq!(session.project().unwrap().sheets.iter().map(|s| s.net_labels.len()).sum::<usize>(), 1_000);
    assert_net(&session, "SIG_0999", &expected);
    assert!(session.query_board_objects(view(&session).target, "net = \"SIG_0000\"").unwrap().objects.is_empty());
    let board = view(&session);
    let address = board.vias()[0].net_assignment.unwrap();
    let class_target = crate::nets::ClassTarget::Persistent { project: address.project, scope: address.scope, net: address.net };
    for object in expected {
        assert_eq!(board.net_class_target_for_copper(&object.id.to_string()).unwrap().as_ref(), Some(&class_target));
    }
}

/// An exact, unambiguous name may be repeated for the same identity, but collisions refuse.
#[test]
fn repeated_aliases_never_glue_distinct_memberships() {
    let mut catalog = Catalog::default();
    catalog.insert("Local".into(), 1);
    catalog.insert("Local".into(), 1);
    assert_eq!(catalog.resolve(TextField::Net, "Local", 0), Ok(1));
    catalog.insert("Local".into(), 2);
    catalog.insert("Local".into(), 1);
    assert_eq!(catalog.resolve(TextField::Net, "Local", 7), Err(Error::AmbiguousValue { field: TextField::Net, value: "Local".into(), offset: 7 }));
}

/// Invalid requests return no partial result even in an unvisited boolean branch.
#[test]
fn unknown_targets_names_and_unsupported_predicates_are_refused() {
    let session = fixture();
    let target = view(&session).target;
    for bad in [BoardTarget { board: Uuid::nil(), ..target }, BoardTarget { project: Uuid::nil(), ..target }] {
        assert!(matches!(session.query_board_objects(bad, "true"), Err(Error::UnknownBoard)));
    }
    assert!(matches!(Session::default().query_board_objects(target, "true"), Err(Error::UnknownBoard)));
    for (prefix, field, bad) in
        [("true or ", TextField::Net, "accepted"), ("false and ", TextField::Layer, "Nonesuch"), ("", TextField::Kind, "triangle")]
    {
        let selector = match field {
            TextField::Net => "net",
            TextField::Layer => "layer",
            _ => "kind",
        };
        let query = format!("{prefix}{selector} = \"{bad}\"");
        assert_eq!(session.query_board_objects(target, &query).unwrap_err(), Error::UnknownValue { field, value: bad.into(), offset: prefix.len() });
    }
    for unsupported in
        ["net_class = \"Signal\"", "part_reference = \"R1\"", "part_group = \"Analog\"", "footprint = \"0402\"", "property(\"width_nm\") > 5"]
    {
        assert_eq!(session.query_board_objects(target, &format!("true or {unsupported}")).unwrap_err(), Error::UnsupportedPredicate { offset: 8 });
    }
    let expression = "net = \"電源\" and )";
    let Error::Syntax(error) = session.query_board_objects(target, expression).unwrap_err() else { panic!("expected syntax diagnostic") };
    assert_eq!(error.offset, expression.find(')').unwrap());
}

/// Accept the parser's inclusive limits and refuse the next input before evaluating the board.
#[test]
fn engine_entry_keeps_the_parser_bounds() {
    let session = fixture();
    let target = view(&session).target;
    let bytes = format!("true{}", " ".repeat(query::MAX_QUERY_BYTES - 4));
    let depth = format!("{}true", "!".repeat(query::MAX_QUERY_DEPTH));
    let tokens = format!("!true{}", " or true".repeat((query::MAX_QUERY_TOKENS - 2) / 2));
    for (good, bad) in [(&bytes, format!("{bytes} ")), (&depth, format!("!{depth}")), (&tokens, format!("!{tokens}"))] {
        assert!(session.query_board_objects(target, good).is_ok());
        assert!(matches!(
            session.query_board_objects(target, &bad),
            Err(Error::Syntax(ParseError { kind: query::ParseErrorKind::LimitExceeded, .. }))
        ));
    }
}

/// A read or refusal cannot alter identity, revision, encoded documents or existing redo.
#[test]
fn query_keeps_history_and_snapshot_read_only() {
    let mut session = fixture();
    let after_edit = encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let target = view(&session).target;
    let before = session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let revision = session.revision();
    let result = session.query_board_objects(target, "net != \"ACCEPTED\" and kind = \"via\"").unwrap();
    assert_eq!(result.objects.len(), 2, "different-net and unassigned vias match the complement");
    assert_eq!(
        session.query_board_objects(target, "net = \"missing\"").unwrap_err(),
        Error::UnknownValue { field: TextField::Net, value: "missing".into(), offset: 0 }
    );
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(session.revision(), revision);
    assert!(result.is_current(&session));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), after_edit);
    assert!(!result.is_current(&session));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    assert!(!result.is_current(&session));
    let mut left = Session::default();
    let mut right = Session::default();
    left.open_snapshot(before.clone());
    right.open_snapshot(before.clone());
    let result = left.query_board_objects(target, "true").unwrap();
    assert_eq!(left.revision(), right.revision());
    assert!(result.is_current(&left));
    assert!(!result.is_current(&right));
    left.open_snapshot(before);
    assert!(!result.is_current(&left));
}

/// Net rows come from authored copper only. The fixture's zone joins a pad island holding a
/// retired-net via with a separate island whose via is assigned to the zone's net. Reading the
/// completed fill would make that island unresolved, dropping its via from `net =` after the
/// fill; authored islands keep the same rows on the same snapshot and revision.
#[test]
fn net_rows_are_identical_before_and_after_a_fill_completes() {
    use crate::board::zones::{ADD_ZONE, Connection, Options};
    let mut session = routed_fixture();
    super::super::drc::tests::outline(&mut session);
    let (from, to, net, pad) = {
        let board = view(&session);
        let line = board.ratsnest().unwrap().lines[0].clone();
        let find = |end: &crate::board::ratsnest::Endpoint| {
            let footprint = board.footprints().find(|footprint| footprint.id == end.footprint).unwrap();
            footprint.pads.into_iter().find(|pad| pad.number == end.pad.number.as_str()).unwrap()
        };
        let (near, far) = (find(&line.from), find(&line.to));
        (near.center, far.center, near.net.unwrap(), format!("{}:{}", line.from.footprint, line.from.pad.number.as_str()))
    };
    let target = view(&session).net_class_target_for_copper(&pad).unwrap().unwrap();
    let layer = copper_layers(&session)[0];
    let points = [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 35_000_000], [-5_000_000, 35_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let params = json!({"layer":layer,"target":target,"points":points,"options":options,"expected_revision":session.revision()});
    session.apply(ADD_ZONE, &params).unwrap();
    // A via on the zone's net at the far pad: its own island, reached from `from` only through fill.
    let assigned = via_target(&session, &net);
    edit(&mut session, crate::ADD_VIA, json!({"at":to,"target":assigned}));
    let joined = view(&session).vias().iter().find(|via| via.at == to).unwrap().id;
    // A via whose net is retired, then moved onto the near pad, makes that island unresolved.
    let free = Point { x_nm: -30_000_000, y_nm: -30_000_000 };
    let gnd = label(&mut session, "GND", -50_000_000);
    let retired_target = via_target(&session, "GND");
    edit(&mut session, crate::ADD_VIA, json!({"at":free,"target":retired_target}));
    let retired = view(&session).vias().iter().find(|via| via.at == free).unwrap().id;
    edit(&mut session, crate::net_labels::DELETE, json!({"id":gnd}));
    assert_eq!(view(&session).inspect_vias().iter().find(|row| row["id"] == json!(retired)).unwrap()["net_state"], "retired");
    let move_params = json!({"vias":[retired],"dx_nm":from.x_nm - free.x_nm,"dy_nm":from.y_nm - free.y_nm});
    edit(&mut session, crate::board::track::MOVE_TRACKS, move_params);

    let board = view(&session).target;
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let mut texts = vec!["true".to_owned()];
    for name in registry["nets"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()) {
        texts.push(format!("net = {}", json!(name)));
        texts.push(format!("net != {}", json!(name)));
    }
    let rows = |session: &Session| -> Vec<Result<BTreeSet<ObjectMatch>, Error>> {
        texts.iter().map(|text| session.query_board_objects(board, text).map(|read| read.objects.into_iter().collect())).collect()
    };
    let on_net = |session: &Session| -> BTreeSet<ObjectMatch> {
        session.query_board_objects(board, &format!("net = {}", json!(net))).unwrap().objects.into_iter().collect()
    };
    let via = |id| ObjectMatch { kind: ObjectKind::Via, id };
    let revision = session.revision();
    let unfilled = view(&session).ratsnest().unwrap().lines.len();
    assert!(view(&session).filled_zones().is_none());
    let before = rows(&session);
    let census = session.snapshot_census(board).unwrap();
    assert_eq!(census.census.by_net[&net].zones, 1);
    assert!(on_net(&session).contains(&via(joined)));
    assert!(!on_net(&session).contains(&via(retired)));

    let mut job = session.prepare_zone_fill(board, false).unwrap();
    assert!(job.step(1));
    let fill = job.take_result().unwrap().unwrap();
    assert!(view(&session).filled_zones().unwrap().is_ok());
    assert!(view(&session).ratsnest().unwrap().lines.len() < unfilled, "the fill joins copper");
    assert_eq!(fill.copper.vias[&joined], fill.copper.vias[&retired], "the fill joins both via islands");
    assert_eq!(session.revision(), revision);
    assert!(on_net(&session).contains(&via(joined)));
    assert_eq!(rows(&session), before);
    assert!(census.is_current(&session));
    assert_eq!(session.snapshot_census(board).unwrap().census, census.census);
}

/// Teardrops block the whole board: command dispatch and the direct session handler must
/// both refuse copper, assigned pads and unassigned pads, including the isolated-pad shortcut.
#[test]
fn connectivity_selection_refuses_a_board_with_teardrops() {
    use crate::CommandError;
    use crate::board::teardrop::{Length, Parameters, Record};

    let mut session = fixture();
    let board = view(&session);
    let board_id = board.target.board;
    let via = board.vias()[0].id;
    let track = board.tracks()[0].id;
    let assigned_pad = board
        .footprints()
        .find_map(|fp| fp.pads.iter().find(|pad| pad.net_membership.is_some()).map(|pad| (fp.id.clone(), pad.number.clone())))
        .unwrap();
    let unassigned_pad = board
        .footprints()
        .find_map(|fp| fp.pads.iter().find(|pad| pad.net_membership.is_none()).map(|pad| (fp.id.clone(), pad.number.clone())))
        .unwrap();
    let mut project = (*session.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut project.board).teardrops.push(Record {
        id: Uuid::from_u128(0x7ea2),
        via,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    });
    session.open_snapshot(std::sync::Arc::new(project));
    let targets = [
        json!({"kind":"copper","id":track}),
        json!({"kind":"pad","footprint":assigned_pad.0,"pad":assigned_pad.1}),
        json!({"kind":"pad","footprint":unassigned_pad.0,"pad":unassigned_pad.1}),
    ];
    for target in targets {
        let params = json!({"board":board_id,"target":target});
        let via_execute = session.execute(crate::board::connectivity_selection::RESOLVE, &params);
        assert!(
            matches!(&via_execute, Err(CommandError::Unavailable(reason)) if reason == crate::board::teardrop::UNSUPPORTED),
            "execute({target}): {via_execute:?}"
        );
        let direct = session.connectivity_selection(&params);
        assert!(
            matches!(&direct, Err(CommandError::Unavailable(reason)) if reason == crate::board::teardrop::UNSUPPORTED),
            "direct({target}): {direct:?}"
        );
    }
}

/// An isolated unassigned pad returns `membership: None`, whereas routing it to a uniquely
/// assigned pad gives the shared island's membership even when targeting the unassigned pad.
#[test]
fn connectivity_selection_reports_island_membership_for_unassigned_pad_touching_assigned_island() {
    use crate::board::connectivity_selection::Target;

    let mut session = fixture();
    let front = copper_layers(&session)[0];
    let (unassigned_fp, unassigned_pad, unassigned_at, assigned_at, assigned_membership) = {
        let board = view(&session);
        let (ufp, up, uat) = board
            .footprints()
            .find_map(|fp| {
                fp.pads.iter().find(|pad| pad.net_membership.is_none()).map(|pad| (fp.id.clone(), pad.number.clone(), pad.center))
            })
            .unwrap();
        let (aat, amem) = board
            .footprints()
            .find_map(|fp| fp.pads.iter().find_map(|pad| pad.net_membership.map(|m| (pad.center, m))))
            .unwrap();
        (ufp, up, uat, aat, amem)
    };
    let target = Target::Pad { footprint: unassigned_fp, pad: unassigned_pad };

    let isolated = view(&session).resolve_connectivity(target.clone()).unwrap();
    assert_eq!(isolated.membership, None);
    assert_eq!(isolated.pads.len(), 1);
    assert!(isolated.items.is_empty());

    route(&mut session, front, &[unassigned_at, assigned_at]).unwrap();
    let joined = view(&session).resolve_connectivity(target).unwrap();
    assert_eq!(joined.membership, Some(assigned_membership));
    assert!(joined.pads.len() >= 2);
    assert!(!joined.items.tracks.is_empty());
}
