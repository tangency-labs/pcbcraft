use super::*;
use crate::{
    ADD_TRACKS, ADD_VIA, SET_VIA_SIZE,
    board::track::tests::{copper_layers, routed_fixture, view},
    nets::{self, Anchor, AnchorKind, ClassTarget},
};

fn edit(session: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(session.revision());
    session.execute(command, &params).unwrap()
}

/// Add one free via and return its ID.
fn via(session: &mut Session, x_mm: i64, diameter_nm: i64, drill_nm: i64, target: Option<&Value>) -> Uuid {
    let before: BTreeSet<_> = view(session).vias().iter().map(|via| via.id).collect();
    let mut params = json!({"at":{"x_nm":x_mm * 1_000_000,"y_nm":-30_000_000},"via_diameter_nm":diameter_nm,"via_drill_nm":drill_nm});
    if let Some(target) = target {
        params["target"] = target.clone();
    }
    edit(session, ADD_VIA, params);
    view(session).vias().iter().map(|via| via.id).find(|id| !before.contains(id)).unwrap()
}

/// Add one free straight track and return its ID.
fn track(session: &mut Session, layer: Uuid, x_mm: i64, width_nm: i64) -> Uuid {
    let before: BTreeSet<_> = view(session).tracks().iter().map(|track| track.id).collect();
    let points = [-30_000_000, -28_000_000].map(|y_nm| json!({"x_nm":x_mm * 1_000_000,"y_nm":y_nm}));
    edit(session, ADD_TRACKS, json!({"layer":layer,"width_nm":width_nm,"points":points}));
    view(session).tracks().iter().map(|track| track.id).find(|id| !before.contains(id)).unwrap()
}

/// The chooser's address of a net, and the typed anchor class assignment takes.
fn net(session: &Session, name: &str) -> Value {
    let registry = session.project().unwrap().inspect_net_registry().unwrap();
    let net = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap();
    json!({"kind":"derived","anchor":net["anchor"]})
}

fn captured(session: &Session, object: impl ToString) -> Candidates {
    Candidates::capture(view(session), &object.to_string()).unwrap()
}

fn offered(candidates: &Candidates) -> Vec<Property> {
    candidates.offers.iter().map(|offer| offer.property).collect()
}

/// #1402: from one 0.6/0.3 mm via, the same diameter and drill finds exactly those vias, and
/// resizing them all is one undo step.
#[test]
fn via_size_finds_exactly_the_vias_of_that_size() {
    let mut session = routed_fixture();
    let sizes = [(600_000, 300_000), (600_000, 300_000), (600_000, 250_000), (500_000, 300_000), (600_000, 300_000)];
    let vias = sizes.iter().zip(-40..).map(|(&(diameter, drill), x_mm)| via(&mut session, 2 * x_mm, diameter, drill, None)).collect::<Vec<_>>();
    let same = captured(&session, vias[0]);
    assert_eq!(same.kind, Kind::Via);
    let found = same.matching(&[Property::Diameter, Property::Drill], None).unwrap();
    assert_eq!(found.items.vias, [vias[0], vias[1], vias[4]].into());
    assert_eq!((found.items.len(), found.locked), (3, 0));
    assert_eq!(same.matching(&[Property::Diameter], None).unwrap().items.vias.len(), 4);

    let revision = session.revision();
    edit(&mut session, SET_VIA_SIZE, json!({"vias":found.items.vias,"via_diameter_nm":700_000,"via_drill_nm":350_000}));
    assert_eq!(view(&session).vias().iter().filter(|via| via.diameter_nm == 700_000).count(), 3);
    session.apply("edit.undo", &json!({})).unwrap();
    assert!(session.revision() > revision && view(&session).vias().iter().all(|via| via.diameter_nm < 700_000));
}

/// Nets compare by membership and classes by the net's assignments. Copper without a net offers
/// neither and says why, and never counts as sharing one.
#[test]
fn nets_and_classes_compare_by_identity() {
    let mut session = routed_fixture();
    let name = "ACCEPTED";
    let target = net(&session, name);
    let on_net = [-60, -58].map(|x_mm| via(&mut session, x_mm, 600_000, 300_000, Some(&target)));
    let free = [-50, -48].map(|x_mm| via(&mut session, x_mm, 600_000, 300_000, None));

    let same = captured(&session, on_net[0]);
    assert_eq!(offered(&same), [Property::Net, Property::NetClass, Property::Diameter, Property::Drill]);
    assert_eq!(same.offers[0].value, Shown::Text(name.into()));
    assert_eq!(same.offers[1].value, Shown::Text("No class".into()));
    assert_eq!(same.matching(&[Property::Net], None).unwrap().items.vias, on_net.into());
    assert_eq!(same.matching(&[Property::NetClass], None).unwrap().items.vias, on_net.into(), "free vias have no net to take a class from");

    let alone = captured(&session, free[0]);
    assert_eq!(offered(&alone), [Property::Diameter, Property::Drill]);
    assert_eq!(alone.without_net.as_deref(), Some("This copper is not on one net."));
    let refused = alone.matching(&[Property::Net], None).unwrap_err().to_string();
    assert!(refused.contains("has no net to compare. It has: diameter, drill."), "{refused}");
    assert_eq!(alone.matching(&[Property::Diameter], None).unwrap().items.vias.len(), 4);

    edit(&mut session, crate::net_classes::CREATE, json!({"name":"Power","rules":{}}));
    let project = session.project().unwrap();
    let class = project.net_classes().definitions[0].id;
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: *project.components.keys().next().unwrap(),
        terminal: "1".into(),
    };
    edit(&mut session, nets::SET_CLASSES, json!({"target":ClassTarget::Derived { anchor },"classes":[class]}));
    let classified = captured(&session, on_net[0]);
    assert_eq!(classified.offers[1].value, Shown::Text("Power".into()));
    assert_eq!(classified.matching(&[Property::NetClass], None).unwrap().items.vias, on_net.into());
}

/// Straight tracks and arcs are one kind. Layers compare by identity, and `within` limits the
/// result to given objects.
#[test]
fn tracks_and_arcs_match_by_layer_and_width() {
    let mut session = routed_fixture();
    let [front, back] = copper_layers(&session).try_into().unwrap();
    let thin = track(&mut session, front, -60, 200_000);
    let twin = track(&mut session, front, -58, 200_000);
    let wide = track(&mut session, front, -56, 400_000);
    let below = track(&mut session, back, -54, 200_000);
    let arc = Uuid::from_u128(0x1402);
    let board = view(&session).target.board;
    edit(
        &mut session,
        crate::board::arc::SET_ARCS,
        json!({"board":board,"arcs":[{"id":arc,"layer":front,"width_nm":200_000,"direction":"counterclockwise",
            "center":{"x_nm":-50_000_000,"y_nm":-30_000_000},"start":{"x_nm":-49_000_000,"y_nm":-30_000_000},"end":{"x_nm":-50_000_000,"y_nm":-29_000_000}}]}),
    );
    let same = captured(&session, thin);
    let found = same.matching(&[Property::Layer, Property::Width], None).unwrap();
    assert_eq!((found.items.tracks, found.items.arcs), ([thin, twin].into(), [arc].into()));
    let width = same.matching(&[Property::Width], None).unwrap().items;
    assert!(width.tracks.contains(&below) && !width.tracks.contains(&wide));
    let within = BoardSelection { tracks: [twin, wide].into(), ..Default::default() };
    assert_eq!(same.matching(&[Property::Width], Some(&within)).unwrap().items.tracks, [twin].into());
    assert_eq!(captured(&session, arc).matching(&[Property::Layer], None).unwrap().items.tracks, [thin, twin, wide].into());
}

/// Footprints compare their definition, value and side; locked matches are found and counted.
#[test]
fn footprints_match_by_definition_value_and_side() {
    let mut session = routed_fixture();
    let ids = view(&session).footprints().map(|footprint| footprint.id).collect::<Vec<_>>();
    let mut project = session.snapshot().unwrap().as_ref().clone();
    std::sync::Arc::make_mut(&mut project.board).footprints[1].locked = true;
    session.open_snapshot(std::sync::Arc::new(project));
    let same = captured(&session, &ids[0]);
    assert_eq!((same.kind, &same.without_net), (Kind::Footprint, &None));
    assert!(offered(&same).contains(&Property::Footprint) && offered(&same).contains(&Property::Side));
    let found = same.matching(&[Property::Footprint, Property::Side], None).unwrap();
    assert_eq!((found.items.footprints, found.locked), (ids.iter().cloned().collect(), 1));

    // An equally named footprint of another library is another footprint; another revision is not.
    let mut project = session.snapshot().unwrap().as_ref().clone();
    let placed = &mut std::sync::Arc::make_mut(&mut project.board).footprints;
    placed[1].library = Some("other-library".into());
    placed[2].definition_revision += 1;
    let target = project.board_target().unwrap();
    let found = Candidates::capture(project.board_view(target).unwrap(), &ids[0]).unwrap().matching(&[Property::Footprint], None).unwrap();
    assert!(found.items.footprints.contains(&ids[0]) && !found.items.footprints.contains(&ids[1]) && found.items.footprints.contains(&ids[2]));
}

/// The command lists an object's properties, finds the matches in the shape edits take, and
/// refuses unknown input. It changes nothing.
#[test]
fn the_command_reports_properties_and_matches() {
    let mut session = routed_fixture();
    let vias = [-60, -58].map(|x_mm| via(&mut session, x_mm, 600_000, 300_000, None));
    let (revision, before) = (session.revision(), session.snapshot().unwrap());
    let described = session.execute(FIND_MATCHING, &json!({"object":vias[0]})).unwrap();
    let report = &described["matching_objects"];
    assert_eq!(report["available"], json!([{"property":"diameter","value":600_000},{"property":"drill","value":300_000}]));
    assert!(report.get("items").is_none() && report["without_net"].is_string(), "{report}");

    let found = session.execute(FIND_MATCHING, &json!({"object":vias[0],"properties":["drill"]})).unwrap();
    let report = &found["matching_objects"];
    assert_eq!((&report["total"], &report["locked"], &found["revision"]), (&json!(2), &json!(0), &json!(revision)));
    assert_eq!(BoardSelection::parse(&report["items"]).unwrap().vias, vias.into());

    for bad in [
        json!({"object":Uuid::from_u128(9)}),
        json!({"object":"symbol-1"}),
        json!({"object":vias[0],"properties":["colour"]}),
        json!({"object":vias[0],"properties":["width"]}),
        json!({"object":vias[0],"properties":["drill"],"within":{"vias":"all"}}),
    ] {
        assert!(session.execute(FIND_MATCHING, &bad).is_err(), "{bad}");
    }
    assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert!(crate::is_read_command(FIND_MATCHING));
}
