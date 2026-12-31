//! Convert routed copper without snapping or treating contact-derived net names as authored data.

use super::{SourceNet, local, source_net, terminal_anchor};
use crate::{
    CommandError, Project,
    board::{
        arc::{self, ArcTrack, Direction},
        local_nets::{LocalNets, Row},
        track::{self, Track, Via},
    },
    kicad_import::Report,
    netlist::TerminalRef,
    nets::NetAddress,
    schematic::Point,
};
use pcbcraft_kicad::board::{Route, RouteGeometry};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Resolve source layer order once, then populate and check a single candidate snapshot.
///
/// Every routing record is converted, and each one that can't be is added to `refusals` by its
/// record, so one attempt names them all. While `refusals` holds anything, from these records
/// or an earlier stage, the copper is neither checked as a whole nor compared with the pads'
/// nets, which would only repeat those reasons, and the project is left for the caller to drop.
/// `refused_routes` counts routing records the reader already refused; when there are any, these
/// checks are named as waiting even if no record was left to convert. `added` lists the pad
/// copper KiCad leaves out, so a refusal it causes can name the pad.
#[allow(clippy::too_many_arguments)]
pub(super) fn import<'a>(
    project: &mut Project,
    copper: &[String],
    routes: &[Route],
    names: &BTreeMap<u32, String>,
    pad_nets: &BTreeMap<(String, String), SourceNet<'a>>,
    source_nets: Option<&BTreeMap<SourceNet<'a>, BTreeSet<TerminalRef>>>,
    report: &mut Report,
    refusals: &mut crate::kicad_import::Refusals,
    refused_routes: usize,
    added: &super::unused_lands::AddedLands<'_>,
    record_ids: &mut super::record_ids::RecordIds,
    progress: &mut dyn FnMut(super::super::Progress),
) -> Result<(), CommandError> {
    if routes.is_empty() && refused_routes == 0 && (source_nets.is_some() || pad_nets.is_empty()) {
        return Ok(());
    }
    let setup = project.board.setup.as_ref().ok_or_else(|| CommandError::InvalidParams("imported board has no setup".into()))?;
    let layers: BTreeMap<_, _> = copper.iter().zip(setup.copper_stack()).map(|(name, layer)| (name.as_str(), layer.layer)).collect();
    let mut ids = BTreeSet::new();
    let mut written_ids = BTreeSet::new();
    let mut route_nets = Vec::with_capacity(routes.len());
    let mut tracks = Vec::new();
    let mut arcs = Vec::new();
    let mut vias = Vec::new();
    for (done, route) in routes.iter().enumerate() {
        progress(super::super::Progress::Routes(done, routes.len()));
        let converted = (|| -> Result<(), CommandError> {
            let bad = |why: &str| routing_error(route, why);
            let id = match route.uuid.as_deref() {
                Some(raw) if !written_ids.insert(raw) => return Err(bad("duplicate routing identifier")),
                Some(raw) => match Uuid::parse_str(raw) {
                    Ok(id) => id,
                    Err(_) if raw.len() == 8 && raw.bytes().all(|digit| digit.is_ascii_hexdigit()) => record_ids.timestamp("route", raw)?,
                    Err(_) => return Err(bad("invalid routing identifier")),
                },
                None => match &route.geometry {
                    RouteGeometry::Track { layer, width_nm, start, end } => {
                        record_ids.id("track", &(layer, width_nm, local(*start, false), local(*end, false)))?
                    }
                    RouteGeometry::Arc { layer, width_nm, start, mid, end } => {
                        record_ids.id("arc", &(layer, width_nm, [*start, *mid, *end].map(|point| local(point, false))))?
                    }
                    RouteGeometry::Via { layers, at, diameter_nm, drill_nm } => {
                        record_ids.id("via", &(layers, local(*at, false), diameter_nm, drill_nm))?
                    }
                },
            };
            if id.is_nil() || !ids.insert(id) {
                return Err(bad("nil or duplicate routing identifier"));
            }
            let layer = |name: &str| layers.get(name).copied().ok_or_else(|| bad(&format!("unknown copper layer {name:?}")));
            let to_point = |point| local(point, false);
            match &route.geometry {
                RouteGeometry::Track { layer: name, width_nm, start, end } => {
                    let track =
                        Track { id, locked: route.locked, layer: layer(name)?, width_nm: *width_nm, start: to_point(*start), end: to_point(*end) };
                    track.validate().map_err(|why| bad(&why))?;
                    tracks.push(track);
                }
                RouteGeometry::Arc { layer: name, width_nm, start, mid, end } => {
                    let arc = native_arc(id, layer(name)?, *width_nm, [*start, *mid, *end].map(to_point)).map_err(bad)?;
                    if route.locked {
                        report.note("circular track lock left out");
                    }
                    arcs.push(arc);
                }
                RouteGeometry::Via { layers: span, at, diameter_nm, drill_nm } => {
                    if !((span[0] == "F.Cu" && span[1] == "B.Cu") || (span[0] == "B.Cu" && span[1] == "F.Cu")) {
                        return Err(bad("via must span F.Cu to B.Cu"));
                    }
                    let via = Via {
                        id,
                        locked: route.locked,
                        at: to_point(*at),
                        diameter_nm: *diameter_nm,
                        drill_nm: *drill_nm,
                        net_assignment: None,
                        protection: None,
                        span: None,
                        test_points: Default::default(),
                        stitch_group: None,
                    };
                    via.validate().map_err(|why| bad(&why))?;
                    vias.push(via);
                }
            }
            route_nets.push((route, id, source_net(route.net.as_ref(), names).map_err(bad)?));
            Ok(())
        })();
        match converted {
            Ok(()) => {}
            Err(error @ CommandError::CapExceeded(_)) => return Err(error),
            Err(error) => refusals.add(error.to_string()),
        }
    }
    progress(super::super::Progress::CheckCopper);
    if !refusals.is_empty() {
        refusals.skip_check("routed copper as a whole and its contacts with pads");
        return Ok(());
    }
    track::validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    arcs.sort_by_key(|arc| arc.id);
    let board = Arc::make_mut(&mut project.board);
    board.tracks = tracks;
    board.vias = vias;
    board.arcs = arcs;
    arc::validate(project, &project.board.arcs).map_err(CommandError::InvalidParams)?;
    verify_contacts(project, &route_nets, pad_nets, source_nets, (added, copper), report)?;
    if source_nets.is_none() {
        install_local_nets(project, pad_nets, &route_nets)?;
    }
    Ok(())
}

/// Match source net membership against imported copper islands. Disconnected routes can exist in
/// the source, or connect via zones that have yet to be imported. Retain explicit via intent
/// when a source terminal identifies the net, and report islands with no recovered intent.
/// A disagreement names the routing record that touches copper from `added`, and its pad, if any.
fn verify_contacts<'a>(
    project: &mut Project,
    routes: &[(&Route, Uuid, Option<SourceNet<'a>>)],
    pad_nets: &BTreeMap<(String, String), SourceNet<'a>>,
    source_nets: Option<&BTreeMap<SourceNet<'a>, BTreeSet<TerminalRef>>>,
    (added, layers): (&super::unused_lands::AddedLands<'_>, &[String]),
    report: &mut Report,
) -> Result<(), CommandError> {
    let view = project
        .board_target()
        .and_then(|target| project.board_view(target))
        .ok_or_else(|| CommandError::InvalidParams("imported board has no board view".into()))?;
    let copper = view.copper().map_err(CommandError::InvalidParams)?;
    let mut pads = BTreeMap::<_, BTreeSet<_>>::new();
    for (pad, &island) in &copper.pads {
        pads.entry(island).or_default().insert(pad_nets.get(pad).copied());
    }
    let mut seen = BTreeMap::new();
    let mut detached = BTreeMap::<_, (SourceNet<'_>, usize)>::new();
    for &(route, id, net) in routes {
        let island = copper.island_for(&id).ok_or_else(|| routing_error(route, "missing native copper island"))?;
        if seen.insert(island, net).is_some_and(|previous| previous != net)
            || pads.get(&island).is_some_and(|contacts| contacts.len() != 1 || !contacts.contains(&net))
        {
            let why = "connected copper disagrees with KiCad net membership";
            let mut steps = super::unused_lands::MAX_STEPS;
            let touched = routes
                .iter()
                .filter(|(_, other, _)| copper.island_for(other) == Some(island))
                .find_map(|&(other, _, net)| Some((other, added.touched_by(other, net, layers, &mut steps)?)));
            return Err(match touched {
                Some((other, pad)) => {
                    routing_error(other, &format!("{why}: the import adds copper to {pad}, where KiCad leaves out the unused land"))
                }
                None => routing_error(route, why),
            });
        }
        if let Some(net) = net.filter(|_| !pads.contains_key(&island)) {
            detached.entry(island).or_insert((net, 0)).1 += 1;
        }
    }
    let Some(source_nets) = source_nets else { return Ok(()) };
    let mut unanchored = detached.values().map(|(_, count)| count).sum::<usize>();
    let scope = project.net_scope();
    let owner = project.id();
    let anchors: BTreeMap<_, _> = copper
        .vias
        .iter()
        .filter_map(|(&id, island)| {
            let (source, _) = detached.get(island)?;
            let terminal = source_nets.get(source)?.first()?;
            let anchor = terminal_anchor(project, terminal)?;
            Some((id, anchor))
        })
        .collect();
    if !anchors.is_empty() {
        let promoted = project.promote_imported_net_anchors(anchors.values().cloned().collect::<BTreeSet<_>>())?;
        for via in &mut Arc::make_mut(&mut project.board).vias {
            if let Some(&net) = anchors.get(&via.id).and_then(|anchor| promoted.get(anchor)) {
                via.net_assignment = Some(NetAddress { project: owner, scope, net });
                if let Some((_, count)) = detached.remove(&copper.vias[&via.id]) {
                    unanchored -= count;
                }
            }
        }
    }
    if unanchored != 0 {
        report.add("routing records kept without recoverable net intent; omitted zones may supply that connection", unanchored);
    }
    Ok(())
}

/// Preserve source net assignments even when a routed island has no pad or via contact.
fn install_local_nets<'a>(
    project: &mut Project,
    pad_nets: &BTreeMap<(String, String), SourceNet<'a>>,
    routes: &[(&Route, Uuid, Option<SourceNet<'a>>)],
) -> Result<(), CommandError> {
    let unique: BTreeSet<_> = pad_nets.values().copied().chain(routes.iter().filter_map(|(_, _, net)| *net)).collect();
    let ids: BTreeMap<_, _> = unique.into_iter().zip(1..).collect();
    let mut rows: Vec<_> = ids
        .iter()
        .map(|(net, &id)| Row::Net {
            id,
            name: match net {
                SourceNet::Name(name) => (*name).to_owned(),
                SourceNet::Code(code) => format!("Net {code}"),
            },
        })
        .collect();
    for ((footprint, pad), net) in pad_nets {
        let footprint = crate::schematic::wiring::parse_id(footprint, "footprint-")
            .ok_or_else(|| CommandError::InvalidParams("Invalid imported placement identity".into()))?;
        rows.push(Row::Pad { footprint, pad: pad.clone(), net: ids[net] });
    }
    rows.extend(routes.iter().filter_map(|(_, object, net)| Some(Row::Copper { object: *object, net: ids[&(*net)?] })));
    let nets = LocalNets::from_rows(rows, &project.board).map_err(CommandError::InvalidParams)?;
    Arc::make_mut(&mut project.board).local_nets = Arc::new(nets);
    Ok(())
}

/// The native arc through a start, a point on the way and an end. The centre is rounded to
/// whichever nanometre keeps all three on a native circle; `Err` says why there is none.
pub(super) fn native_arc(id: Uuid, layer: Uuid, width_nm: i64, [start, mid, end]: [Point; 3]) -> Result<ArcTrack, &'static str> {
    let (offset, direction) = circumcenter(start, mid, end)?;
    let [xs, ys] = offset.map(|delta| {
        let nearest = delta.round();
        let other = if nearest == delta.floor() { delta.ceil() } else { delta.floor() };
        [nearest, other]
    });
    xs.into_iter()
        .flat_map(|x| ys.map(|y| offset_center(start, [x, y])))
        .map(|center| ArcTrack { id, layer, width_nm, center, start, end, direction })
        .find(|arc| arc.validate().is_ok() && (ArcTrack { end: mid, ..arc.clone() }).validate().is_ok())
        .ok_or("no native circle fits the endpoints and midpoint within 1 nm at a supported width")
}

/// Recover the circular center relative to the start while preserving the midpoint's sweep.
pub(super) fn circle(start: Point, mid: Point, end: Point) -> Result<(Point, Direction), &'static str> {
    let (offset, direction) = circumcenter(start, mid, end)?;
    Ok((offset_center(start, offset.map(f64::round)), direction))
}

fn offset_center(start: Point, [x, y]: [f64; 2]) -> Point {
    Point { x_nm: start.x_nm.saturating_add(x as i64), y_nm: start.y_nm.saturating_add(y as i64) }
}

fn circumcenter(start: Point, mid: Point, end: Point) -> Result<([f64; 2], Direction), &'static str> {
    if [start, mid, end].iter().any(|point| !crate::wire::valid_point(point)) {
        return Err("arc coordinates are outside native bounds");
    }
    let (mx, my) = (i128::from(mid.x_nm - start.x_nm), i128::from(mid.y_nm - start.y_nm));
    let (ex, ey) = (i128::from(end.x_nm - start.x_nm), i128::from(end.y_nm - start.y_nm));
    let det = 2 * (mx * ey - my * ex);
    if det == 0 {
        return Err("arc requires three distinct, non-collinear points");
    }
    let (m2, e2) = (mx * mx + my * my, ex * ex + ey * ey);
    let offset = [(m2 * ey - e2 * my) as f64 / det as f64, (e2 * mx - m2 * ex) as f64 / det as f64];
    let direction = if det > 0 { Direction::Clockwise } else { Direction::Counterclockwise };
    Ok((offset, direction))
}

/// Format a source address that still works on KiCad files without UUIDs.
fn routing_error(route: &Route, why: &str) -> CommandError {
    let id = route.uuid.as_deref().map(|id| format!(" ({id})")).unwrap_or_default();
    CommandError::InvalidParams(format!("KiCad routing record {}{id}: {why}", route.index))
}
