//! Post-replay CPU diagnostics on the saved reference board, not an autorouter benchmark.
use super::*;
use pcbcraft_engine::{
    ADD_DRAWING,
    board::{
        clearance::ObstacleId,
        drc::Kind,
        routing_proposal::RoutingProposal,
        setup::{LayerPurpose, Side},
        track::{DEFAULT_VIA_DIAMETER_NM, DEFAULT_VIA_DRILL_NM, DEFAULT_WIDTH_NM, Track, Via},
    },
    nets::{ClassTarget, NetAddress},
    persistence::encode_documents,
};
use std::sync::Arc;

// Only this saved project has the geometry below. A freshly generated recipe is not the same input.
pub(super) const PROJECT: &str = "b565598238d1ded3f37afcdfb03e104f057c1ee74b412196684886650b189b1f";

fn via(id: u128, at: Point, net_assignment: Option<NetAddress>) -> Via {
    Via {
        id: Uuid::from_u128(id),
        net_assignment,
        locked: false,
        stitch_group: None,
        protection: None,
        at,
        diameter_nm: DEFAULT_VIA_DIAMETER_NM,
        drill_nm: DEFAULT_VIA_DRILL_NM,
        test_points: Default::default(),
    }
}

/// Build the outline and class once, outside the samples. Replay each case from its own snapshot.
pub(super) fn measure(artifact: &Artifact, iterations: usize, samples: &mut BTreeMap<String, Vec<f64>>) -> Result<()> {
    let mut author = Session::default();
    author.open_snapshot(decode_packed(&artifact.project)?.project);
    let board = artifact.board;
    let view = author.project().and_then(|p| p.board_view(board)).ok_or("missing proposal board")?;
    let layers = view.layers();
    let copper = |side| layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(side)).map(|l| l.id).ok_or("missing copper");
    let front = copper(Side::Front)?;
    let back = copper(Side::Back)?;
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).ok_or("missing outline layer")?.id;
    let pad = |reference: &str, number: &str| {
        view.footprints()
            .find(|fp| fp.reference == reference)
            .and_then(|fp| fp.pads.into_iter().find(|p| p.number == number))
            .map(|p| p.center)
            .ok_or("missing reference pad")
    };
    let start = pad("R2", "1")?;
    let end = pad("R3", "1")?;
    let obstacle = pad("R8", "2")?;
    fixture::apply(
        &mut author,
        ADD_DRAWING,
        json!({"board":board.board,"layer":outline,"closed":true,"points":[
            {"x_nm":-10000000,"y_nm":-10000000},{"x_nm":150000000,"y_nm":-10000000},
            {"x_nm":150000000,"y_nm":60000000},{"x_nm":-10000000,"y_nm":60000000}]}),
    )?;
    let source = author.snapshot().ok_or("missing outlined reference")?;
    let original = encode_documents(source.clone())?;
    let query = author.clearance_query_with_rules(board, &json!({})).map_err(|e| e.to_string())?;
    let index = RoutingProposal::source_index_at(&query, front, start).ok_or("missing route source")?;
    let name = &query.objects()[index].name;
    let target = || source.board_view(board).ok_or("missing source board");
    let net = target()?.net_class_target_for_copper(name).map_err(|e| e.to_string())?.ok_or("missing route net")?;
    fixture::apply(&mut author, "net_classes.create", json!({"name":"Wide","rules":{"clearance_nm":500000}}))?;
    let class = author.project().and_then(|p| p.net_classes().definitions.first()).ok_or("missing class")?.id;
    fixture::apply(&mut author, "nets.set_classes", json!({"target":net,"classes":[class]}))?;
    let assigned = author.snapshot().ok_or("missing classified reference")?;
    let view = assigned.board_view(board).ok_or("missing classified board")?;
    let Some(ClassTarget::Persistent { project, scope, net }) = view.net_class_target_for_copper(name).map_err(|e| e.to_string())? else {
        return Err("route net was not promoted".into());
    };
    let address = NetAddress { project, scope, net };
    let a = Point { x_nm: start.x_nm, y_nm: -3_000_000 };
    let b = Point { x_nm: start.x_nm + 500_000, y_nm: -3_500_000 };
    let c = Point { x_nm: end.x_nm - 500_000, y_nm: -3_500_000 };
    let d = Point { x_nm: end.x_nm, y_nm: -3_000_000 };
    let segments = [(front, start, a), (back, a, b), (back, b, c), (back, c, d), (front, d, end)];
    for _ in 0..iterations {
        let mut session = Session::default();
        session.open_snapshot(source.clone());
        let revision = session.revision();
        let query = session.clearance_query_with_rules(board, &json!({})).map_err(|e| e.to_string())?;
        let from = RoutingProposal::source_index_at(&query, front, start).ok_or("missing start pad")?;
        let mut proposal = RoutingProposal::new(&query);
        for (i, (layer, start, end)) in segments.into_iter().enumerate() {
            let track = Track { id: Uuid::from_u128(i as u128 + 1), locked: false, layer, start, end, width_nm: DEFAULT_WIDTH_NM };
            proposal.add_track(track, Some(from), None).map_err(|e| e.to_string())?;
        }
        for item in [via(6, a, None), via(7, d, None)] {
            proposal.add_via(item, Some(from), None).map_err(|e| e.to_string())?;
        }
        let preview = timed(samples, "proposal.overlay", || proposal.check_overlay(&query)).map_err(|e| e.to_string())?;
        let drc = timed(samples, "proposal.drc", || proposal.check_drc()).map_err(|e| e.to_string())?;
        if preview.checked_items != 7 || !preview.is_clean() || !drc.introduces_no_new_findings() {
            return Err(format!("proposal preview failed: {:?}, {:?}", preview.findings, drc.new_violations));
        }
        if session.revision() != revision || !Arc::ptr_eq(&source, &session.snapshot().ok_or("missing preview source")?) {
            return Err("preview mutated reference".into());
        }
        let applied = timed(samples, "proposal.apply", || session.apply_routing_proposal(&proposal)).map_err(|e| e.to_string())?;
        let result = session.project().and_then(|p| p.board_view(board)).ok_or("missing proposal result")?;
        if applied != revision + 1
            || result.tracks().len() != target()?.tracks().len() + 5
            || result.vias().len() != 2
            || !proposal.tracks().all(|t| result.tracks().contains(t))
            || !proposal.vias().all(|v| result.vias().contains(v))
        {
            return Err("proposal did not publish exactly the reviewed copper".into());
        }
        session.apply("edit.undo", &json!({})).map_err(|e| e.to_string())?;
        if encode_documents(session.snapshot().ok_or("missing restored source")?)? != original {
            return Err("one Undo did not restore the reference".into());
        }
        session.open_snapshot(assigned.clone());
        let query = session.clearance_query_with_rules(board, &json!({})).map_err(|e| e.to_string())?;
        let pad = RoutingProposal::source_index_at(&query, front, obstacle).ok_or("missing class obstacle")?;
        let edge = query.objects()[pad].contour.bounds()[2] as i64;
        let at = Point { x_nm: edge + DEFAULT_VIA_DIAMETER_NM / 2 + 300_000, y_nm: obstacle.y_nm };
        let mut probe = RoutingProposal::new(&query);
        probe.add_via(via(8, at, Some(address)), None, None).map_err(|e| e.to_string())?;
        let preview = timed(samples, "proposal.assigned_overlay", || probe.check_overlay(&query)).map_err(|e| e.to_string())?;
        let drc = timed(samples, "proposal.assigned_drc", || probe.check_drc()).map_err(|e| e.to_string())?;
        if preview.is_clean()
            || !preview.results.iter().any(|(_, r)| r.decisions.iter().any(|d| d.obstacle == ObstacleId::Source(pad) && d.clearance_nm == 500_000))
            || !drc.new_violations.iter().any(|v| v.kind == Kind::Clearance && v.message.contains("0.500 mm"))
        {
            return Err("assigned via did not enforce class spacing".into());
        }
    }
    Ok(())
}
