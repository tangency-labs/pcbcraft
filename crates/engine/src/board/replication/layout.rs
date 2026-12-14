//! Copy the layout of a placed and routed block onto blocks that match it.
//!
//! The caller names the source parts and copper, and for each target the pairs of corresponding
//! parts, usually from [`super::MATCH_BLOCK_TARGETS`]. One pair is the anchor: the block is
//! arranged round the anchor's part where that stands, or at a given place and turn. Every pair
//! must hold the same accepted part, and its pads must lie on nets that correspond the same way
//! for the whole target. Copper is copied only where its net has a counterpart, so a copy never
//! joins a net that the pairs do not account for.
use super::{MAX_SOURCE_PARTS, accepted_graph};
use crate::{
    CommandError, Project, Session,
    board::{
        Footprint,
        clearance::{BoardGeometry, ObjectKind},
        clipboard::BoardSelection,
        track::{DraggedTracks, Track, Via},
        transform::PlannedMove,
        view::{BoardTarget, BoardView},
    },
    clipboard::transformed,
    schematic::{Point, wiring::parse_id},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Arrange and route matching blocks like a source block, in one undo step.
pub const COPY_BLOCK_LAYOUT: &str = "pcb.copy_block_layout";
/// Most targets of one request.
pub(crate) const MAX_TARGETS: usize = 64;
/// Most objects or findings one list of the report names; its `count` is always complete.
const MAX_LISTED: usize = 50;

/// Why a target is refused when part of its copy has no valid coordinates.
const OUT_OF_RANGE: &str = "the copied layout would reach outside the coordinate range";

/// One pair of corresponding parts, by footprint ID. The references are accepted so that the pairs
/// `pcb.match_block_targets` returns can be passed on unchanged; only the IDs decide.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    source: String,
    target: String,
    #[serde(default, rename = "source_reference")]
    _source_reference: Option<String>,
    #[serde(default, rename = "target_reference")]
    _target_reference: Option<String>,
}

/// One block to arrange like the source.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    parts: Vec<Pair>,
    /// Where the anchor's part goes; omitted leaves it where it is.
    #[serde(default)]
    at: Option<Point>,
    /// Counterclockwise turn of the whole block against the source; omitted follows the anchor's
    /// part.
    #[serde(default)]
    rotation: Option<u16>,
}

/// The JSON schema of the `targets` parameter.
pub(crate) fn targets_schema() -> Value {
    let id = json!({"type":"string","pattern":"^footprint-[1-9][0-9]*$"});
    let pair = json!({"type":"object","properties":{"source":id,"target":id,"source_reference":{"type":"string"},"target_reference":{"type":"string"}},"required":["source","target"],"additionalProperties":false});
    json!({"type":"array","minItems":1,"maxItems":MAX_TARGETS,"items":{"type":"object","properties":{
        "parts":{"type":"array","minItems":1,"maxItems":MAX_SOURCE_PARTS,"items":pair},
        "at":crate::point_schema(),
        "rotation":{"type":"integer","enum":[0,90,180,270]}
    },"required":["parts"],"additionalProperties":false}})
}

/// Check the shape of the `targets` parameter. The command itself checks what the IDs name.
pub(crate) fn validate_targets(value: &Value) -> Result<(), &'static str> {
    serde_json::from_value::<Vec<Request>>(value.clone())
        .ok()
        .filter(|targets| {
            (1..=MAX_TARGETS).contains(&targets.len())
                && targets.iter().all(|target| {
                    (1..=MAX_SOURCE_PARTS).contains(&target.parts.len())
                        && target.rotation.is_none_or(|rotation| rotation < 360 && rotation % 90 == 0)
                        && target.at.is_none_or(|at| crate::wire::valid_point(&at))
                        && target.parts.iter().all(|pair| [&pair.source, &pair.target].iter().all(|id| parse_id(id, "footprint-").is_some()))
                })
        })
        .map(|_| ())
        .ok_or("must contain 1–64 targets with part pairs, and optionally a position and a rotation of 0, 90, 180 or 270 degrees")
}

fn invalid(message: impl ToString) -> CommandError {
    CommandError::InvalidParams(message.to_string())
}

/// The accepted nets of the board's pads and copper, all by the same membership index.
struct Nets {
    /// Each placement's pads in footprint order.
    pads: BTreeMap<u64, Vec<Option<usize>>>,
    /// Tracks, arcs and vias that join exactly one net.
    copper: BTreeMap<Uuid, usize>,
    /// How many pads each net has on the board.
    pad_count: BTreeMap<usize, usize>,
}

impl Nets {
    /// Pads count by the net assigned to them, so copper that crosses an open pad does not give
    /// it one. Copper counts by the net of everything it joins.
    fn new(view: BoardView<'_>, geometry: &BoardGeometry) -> Self {
        let mut nets = Self { pads: BTreeMap::new(), copper: BTreeMap::new(), pad_count: BTreeMap::new() };
        let lands = super::super::track::lands(view);
        let assigned = super::super::via_nets::node_membership(view.project(), &lands, &[], &[], &view.project().board_intent_memberships());
        for (land, net) in lands.iter().zip(assigned) {
            let Some(footprint) = parse_id(&land.key.0, "footprint-") else { continue };
            nets.pads.entry(footprint).or_default().push(net);
            if let Some(net) = net {
                *nets.pad_count.entry(net).or_default() += 1;
            }
        }
        for object in geometry.items.iter().filter(|object| !object.mechanical && object.kind != ObjectKind::Pad) {
            if let ([net], Ok(id)) = (&object.intended_nets[..], Uuid::parse_str(&object.name)) {
                nets.copper.insert(id, *net);
            }
        }
        nets
    }

    fn of(&self, footprint: u64) -> &[Option<usize>] {
        self.pads.get(&footprint).map_or(&[], Vec::as_slice)
    }
}

/// One resolved target: its pairs, the nets they make correspond and where the block goes.
struct Target {
    /// Source and target placement IDs.
    pairs: Vec<(u64, u64)>,
    nets: BTreeMap<usize, usize>,
    /// The source anchor's position and where it goes.
    from: Point,
    to: Point,
    quarter_turns: u8,
}

impl Target {
    /// Where a point of the source block goes.
    fn place(&self, point: Point) -> Result<Point, CommandError> {
        transformed(point, self.from, self.to, self.quarter_turns).map_err(|_| invalid(OUT_OF_RANGE))
    }
}

/// A part as messages name it: its reference, or its ID without one.
fn part_name(project: &Project, id: u64) -> String {
    let reference = project.board.placement(id).and_then(Footprint::schematic_owner).and_then(|owner| project.components.get(&owner));
    reference.map(|component| component.reference.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| format!("footprint-{id}"))
}

/// Pair the nets of one target through the pads of its parts. Every net must have one
/// counterpart, the same for all pads, and a target net that also belongs to the source block
/// must be that same net there.
fn pair_nets(project: &Project, nets: &Nets, source_nets: &BTreeSet<usize>, pairs: &[(u64, u64)]) -> Result<BTreeMap<usize, usize>, CommandError> {
    let (mut forward, mut backward) = (BTreeMap::new(), BTreeMap::new());
    for &(source, target) in pairs {
        let (a, b) = (nets.of(source), nets.of(target));
        let matches = a.len() == b.len()
            && a.iter().zip(b).all(|pads| match pads {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    (a == b || !source_nets.contains(b)) && *forward.entry(*a).or_insert(*b) == *b && *backward.entry(*b).or_insert(*a) == *a
                }
                _ => false,
            });
        if !matches {
            let (source, target) = (part_name(project, source), part_name(project, target));
            return Err(invalid(format!("{target} cannot take the place of {source}: their pads are not on corresponding nets")));
        }
    }
    Ok(forward)
}

/// The source part that the blocks are arranged round: the requested one, or the one with the
/// most pads among those that every target has.
fn anchor(params: &Value, nets: &Nets, source: &BTreeSet<u64>, targets: &[Vec<(u64, u64)>]) -> Result<u64, CommandError> {
    let shared = |id: &u64| targets.iter().all(|pairs| pairs.iter().any(|(from, _)| from == id));
    if let Some(requested) = params.get("anchor").and_then(Value::as_str) {
        return parse_id(requested, "footprint-")
            .filter(|id| source.contains(id) && shared(id))
            .ok_or_else(|| invalid("the anchor must be a source part that every target has a pair for"));
    }
    source
        .iter()
        .copied()
        .filter(shared)
        .max_by_key(|&id| (nets.of(id).len(), std::cmp::Reverse(id)))
        .ok_or_else(|| invalid("the targets have no source part in common; name one target at a time"))
}

/// The first [`MAX_LISTED`] entries of a list with its full length.
fn listed<T: serde::Serialize>(name: &str, items: impl IntoIterator<Item = T>) -> Value {
    let items: Vec<T> = items.into_iter().collect();
    let mut value = json!({"count": items.len()});
    value[name] = json!(items.iter().take(MAX_LISTED).collect::<Vec<_>>());
    value
}

/// Copper identity without its ID, so that a second copy to the same place adds nothing.
type TrackShape = (Uuid, i64, (i64, i64), (i64, i64));

fn track_shape(track: &Track) -> TrackShape {
    let [a, b] = [track.start, track.end].map(|end| (end.x_nm, end.y_nm));
    (track.layer, track.width_nm, a.min(b), a.max(b))
}

/// Clearance findings that involve a moved part or new copper, as the design check words them.
fn clearance_findings(next: &Project, target: BoardTarget, moved: &BTreeSet<String>, added: &BTreeSet<Uuid>) -> Result<Value, CommandError> {
    let view = next.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
    let added: BTreeSet<String> = added.iter().map(Uuid::to_string).collect();
    let edited = |name: &str| added.contains(name) || name.split_once(':').is_some_and(|(footprint, _)| moved.contains(footprint));
    let findings = view.clearance_findings(edited).map_err(CommandError::Unavailable)?;
    Ok(listed("findings", findings.iter().map(|finding| json!({"message": finding.message, "at": finding.at, "items": finding.items}))))
}

impl Session {
    /// Plan a [`COPY_BLOCK_LAYOUT`] request without publishing it. Returns the candidate with the
    /// parts it moves, or none when every target already has the layout, and the report that the
    /// reply carries as `block_layout`.
    ///
    /// Zones and drawings of the selection are refused. Copper whose net has no counterpart in a
    /// target, or that is already there, is not copied; the former is listed in `skipped_copper`.
    /// With `replace_routing`, unlocked copper on nets that only the target's own parts use is
    /// removed first. Other copper stays, also where it ended on a pad that moved away; that is
    /// listed in `detached_copper`. Refuses parts that differ, nets that do not correspond,
    /// locked parts, and copper that would join two nets.
    pub(crate) fn copied_block_layout(&self, params: &Value) -> Result<(PlannedMove, Value), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        let items = BoardSelection::parse(&params["items"]).ok_or_else(|| invalid("items must name placed objects of the board"))?;
        if !items.zones.is_empty() || !items.drawings.is_empty() {
            return Err(invalid("a block layout holds parts, tracks, arcs and vias; leave out zones and drawings"));
        }
        let source: BTreeSet<u64> = items.footprints.iter().filter_map(|id| parse_id(id, "footprint-")).collect();
        if source.is_empty() || source.len() > MAX_SOURCE_PARTS {
            return Err(invalid(format!("select 1 to {MAX_SOURCE_PARTS} placed parts as the source block")));
        }
        if source.iter().any(|&id| project.board.placement(id).is_none())
            || view.tracks().iter().filter(|track| items.tracks.contains(&track.id)).count() != items.tracks.len()
            || view.vias().iter().filter(|via| items.vias.contains(&via.id)).count() != items.vias.len()
            || view.arc_tracks().iter().filter(|arc| items.arcs.contains(&arc.id)).count() != items.arcs.len()
        {
            return Err(CommandError::NotFound("the source block names an object that is not on this board".into()));
        }
        let requests: Vec<Request> = serde_json::from_value(params["targets"].clone()).map_err(|error| invalid(format!("targets: {error}")))?;

        let geometry = BoardGeometry::try_with_arcs(view).map_err(CommandError::Unavailable)?;
        let nets = Nets::new(view, &geometry);
        let (graph, _, by_footprint) = accepted_graph(project)?;
        let class = |id: u64| by_footprint.get(&id).map(|&part| graph.parts[part].class);
        let mut taken = source.clone();
        let mut paired = Vec::with_capacity(requests.len());
        for request in &requests {
            let mut pairs = Vec::with_capacity(request.parts.len());
            for pair in &request.parts {
                let known = |id: &str| parse_id(id, "footprint-").filter(|&id| project.board.placement(id).is_some());
                let (Some(from), Some(to)) = (known(&pair.source), known(&pair.target)) else {
                    return Err(CommandError::NotFound("a target names a part that is not on this board".into()));
                };
                if !source.contains(&from) || pairs.iter().any(|&(other, _)| other == from) {
                    return Err(invalid(format!("{} must be one source part, named once per target", part_name(project, from))));
                }
                if !taken.insert(to) {
                    return Err(invalid(format!("{} is used twice; a part belongs to the source or to one target", part_name(project, to))));
                }
                if class(from).is_none() || class(from) != class(to) {
                    let (from, to) = (part_name(project, from), part_name(project, to));
                    return Err(invalid(format!("{to} is not the same part as {from}; update the board or choose another part")));
                }
                pairs.push((from, to));
            }
            paired.push(pairs);
        }
        let anchor = anchor(params, &nets, &source, &paired)?;
        let source_nets: BTreeSet<usize> = source.iter().flat_map(|&id| nets.of(id)).copied().flatten().collect();
        let placement = |id: u64| project.board.placement(id).ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()));
        let origin = placement(anchor)?;
        let mut targets = Vec::with_capacity(requests.len());
        for (request, pairs) in requests.iter().zip(paired) {
            let stands = pairs.iter().find(|(from, _)| *from == anchor).map(|&(_, to)| to);
            let stands = placement(stands.unwrap_or_default())?;
            let turn = request.rotation.unwrap_or((stands.rotation + 360 - origin.rotation) % 360);
            if turn % 90 != 0 {
                let name = part_name(project, stands.id);
                return Err(invalid(format!("{name} is turned {turn}° against the source; turn it by a multiple of 90° or give a rotation")));
            }
            targets.push(Target {
                nets: pair_nets(project, &nets, &source_nets, &pairs)?,
                pairs,
                from: Point { x_nm: origin.x_nm, y_nm: origin.y_nm },
                to: request.at.unwrap_or(Point { x_nm: stands.x_nm, y_nm: stands.y_nm }),
                quarter_turns: (turn / 90) as u8,
            });
        }

        let mut next = project.clone();
        let removed =
            if params["replace_routing"].as_bool() == Some(true) { remove_own_routing(&mut next, &nets, &targets)? } else { BTreeSet::new() };
        let moved = place_parts(&mut next, &targets)?;
        super::super::transform::require_unlocked_placements(project, moved.iter().map(|&id| project.board.placement(id)))?;
        let targeted: BTreeSet<u64> = targets.iter().flat_map(|target| &target.pairs).map(|&(_, to)| to).chain(source).collect();
        let followers = super::super::relations::follow(project, &mut next, &targeted)?;
        let moved: BTreeSet<String> = moved.into_iter().chain(followers).map(|id| format!("footprint-{id}")).collect();
        let copied = copy_copper(project, &mut next, &items, &nets, &targets)?;
        let detached: BTreeSet<Uuid> = super::super::track::carried_ends(view, &moved).into_keys().filter(|track| !removed.contains(track)).collect();

        let changed = !moved.is_empty() || !copied.added.is_empty() || !removed.is_empty();
        if changed {
            let (mut tracks, mut vias) = (next.board.tracks.clone(), next.board.vias.clone());
            super::super::track::validate(&next, &mut tracks, &mut vias).map_err(invalid)?;
            super::super::arc::validate(&next, &next.board.arcs).map_err(invalid)?;
            let data = Arc::make_mut(&mut next.board);
            (data.tracks, data.vias) = (tracks, vias);
            if let Some(join) = super::super::track::short_for_copper_edit(&next, &copied.added, &moved).map_err(invalid)? {
                return Err(join.refuse(|a, b| format!("the copied layout would connect nets {a} and {b}"), &Default::default()));
            }
        }
        let clearance = if changed { clearance_findings(&next, board, &moved, &copied.added)? } else { listed::<Value>("findings", []) };
        let rows: Vec<Value> = targets
            .iter()
            .map(|target| {
                let left: Vec<String> = items
                    .footprints
                    .iter()
                    .filter(|id| !target.pairs.iter().any(|(from, _)| parse_id(id, "footprint-") == Some(*from)))
                    .cloned()
                    .collect();
                json!({"at": target.to, "rotation": u16::from(target.quarter_turns) * 90, "unpaired": left})
            })
            .collect();
        let report = json!({
            "board": board.board,
            "changed": changed,
            "anchor": format!("footprint-{anchor}"),
            "targets": rows,
            "moved": listed("footprints", &moved),
            "added": {"tracks": copied.tracks, "arcs": copied.arcs, "vias": copied.vias},
            "removed": listed("copper", &removed),
            "skipped_copper": listed("copper", &copied.skipped),
            "detached_copper": listed("copper", &detached),
            "clearance": clearance,
        });
        let dragged = DraggedTracks { board: Some(board.board), tracks: Vec::new() };
        let poses = targets.iter().flat_map(|target| &target.pairs).map(|&(_, to)| to).collect();
        let next = changed.then_some(next);
        Ok((PlannedMove { poses: if next.is_some() { poses } else { Vec::new() }, next, moved, dragged }, report))
    }

    /// Copy a block's layout as planned by [`Self::copied_block_layout`], in one undo step.
    /// `dry_run: true` refuses the same way but publishes nothing.
    pub(crate) fn copy_block_layout(&mut self, params: &Value) -> Result<(), CommandError> {
        let (planned, _) = self.copied_block_layout(params)?;
        self.commit_planned_move(planned.next, planned.poses, params)
    }
}

/// Give every paired part the pose of its source, seen from the target's anchor. Reference text
/// follows, as it belongs to the layout. Returns the placements that changed.
fn place_parts(next: &mut Project, targets: &[Target]) -> Result<Vec<u64>, CommandError> {
    let mut moved = Vec::new();
    for target in targets {
        for &(from, to) in &target.pairs {
            let source = next.board.placement(from).ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()))?.clone();
            let at = target.place(Point { x_nm: source.x_nm, y_nm: source.y_nm })?;
            let index =
                next.board.footprints.binary_search_by_key(&to, |f| f.id).map_err(|_| CommandError::NotFound("unknown footprint ID".into()))?;
            let current = &next.board.footprints[index];
            let mut placed = current.clone();
            (placed.x_nm, placed.y_nm) = (at.x_nm, at.y_nm);
            placed.rotation = (source.rotation + u16::from(target.quarter_turns) * 90) % 360;
            placed.bottom = source.bottom;
            (placed.reference_offset, placed.reference_text) = (source.reference_offset, source.reference_text);
            if placed != *current {
                if !placed.valid() {
                    return Err(invalid(OUT_OF_RANGE));
                }
                Arc::make_mut(&mut next.board).footprints[index] = placed;
                moved.push(to);
            }
        }
    }
    Ok(moved)
}

/// Delete the copper on nets that only the targets' own parts use. Returns the deleted IDs.
fn remove_own_routing(next: &mut Project, nets: &Nets, targets: &[Target]) -> Result<BTreeSet<Uuid>, CommandError> {
    let mut own = BTreeSet::new();
    for target in targets {
        let mut count: BTreeMap<usize, usize> = BTreeMap::new();
        for net in target.pairs.iter().flat_map(|&(_, to)| nets.of(to)).flatten() {
            *count.entry(*net).or_default() += 1;
        }
        own.extend(count.into_iter().filter(|(net, count)| nets.pad_count.get(net) == Some(count)).map(|(net, _)| net));
    }
    let on_own = |id: &Uuid| nets.copper.get(id).is_some_and(|net| own.contains(net));
    let board = &next.board;
    if board.tracks.iter().any(|track| track.locked && on_own(&track.id)) || board.vias.iter().any(|via| via.locked && on_own(&via.id)) {
        return Err(invalid("unlock the targets' routing before replacing it"));
    }
    let ids = board.tracks.iter().map(|track| track.id).chain(board.vias.iter().map(|via| via.id)).chain(board.arcs.iter().map(|arc| arc.id));
    let removed: BTreeSet<Uuid> = ids.filter(on_own).collect();
    if !removed.is_empty() {
        let board = Arc::make_mut(&mut next.board);
        board.tracks.retain(|track| !removed.contains(&track.id));
        board.vias.retain(|via| !removed.contains(&via.id));
        board.arcs.retain(|arc| !removed.contains(&arc.id));
        if let Some(nets) = board.local_nets.without_deleted_objects(board) {
            board.local_nets = Arc::new(nets);
        }
    }
    Ok(removed)
}

/// What [`copy_copper`] added and left out.
#[derive(Default)]
struct Copied {
    added: BTreeSet<Uuid>,
    tracks: usize,
    arcs: usize,
    vias: usize,
    /// Source copper without a counterpart net in at least one target.
    skipped: BTreeSet<Uuid>,
}

/// Add the source's copper to each target. Copies are unlocked and outside any stitch group, and a
/// via that was assigned to a net is assigned to that net's counterpart.
fn copy_copper(project: &Project, next: &mut Project, items: &BoardSelection, nets: &Nets, targets: &[Target]) -> Result<Copied, CommandError> {
    let mut copied = Copied::default();
    let mut tracks: BTreeSet<TrackShape> = next.board.tracks.iter().map(track_shape).collect();
    let mut vias: BTreeSet<(i64, i64)> = next.board.vias.iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
    let intent = project.board_intent_memberships();
    for target in targets {
        let counterpart = |id: Uuid| nets.copper.get(&id).and_then(|net| target.nets.get(net)).copied();
        let board = Arc::make_mut(&mut next.board);
        for source in project.board.tracks.iter().filter(|track| items.tracks.contains(&track.id)) {
            if counterpart(source.id).is_none() {
                copied.skipped.insert(source.id);
                continue;
            }
            let copy =
                Track { id: crate::fresh_id()?, locked: false, start: target.place(source.start)?, end: target.place(source.end)?, ..source.clone() };
            if tracks.insert(track_shape(&copy)) {
                copied.added.insert(copy.id);
                copied.tracks += 1;
                board.tracks.push(copy);
            }
        }
        for source in project.board.vias.iter().filter(|via| items.vias.contains(&via.id)) {
            let Some(net) = counterpart(source.id) else {
                copied.skipped.insert(source.id);
                continue;
            };
            let net_assignment = source.net_assignment.and_then(|address| {
                if intent.ids.get(&address.net) == Some(&net) {
                    return Some(address);
                }
                let mut named = intent.ids.iter().filter(|&(_, member)| *member == net).map(|(id, _)| *id);
                named.next().filter(|_| named.next().is_none()).map(|net| crate::nets::NetAddress { net, ..address })
            });
            let at = target.place(source.at)?;
            let copy = Via {
                id: crate::fresh_id()?,
                locked: false,
                stitch_group: None,
                test_points: Default::default(),
                at,
                net_assignment,
                ..source.clone()
            };
            if vias.insert((at.x_nm, at.y_nm)) {
                copied.added.insert(copy.id);
                copied.vias += 1;
                board.vias.push(copy);
            }
        }
        for source in project.board.arcs.iter().filter(|arc| items.arcs.contains(&arc.id)) {
            if counterpart(source.id).is_none() {
                copied.skipped.insert(source.id);
                continue;
            }
            let mut copy = source.transformed(target.from, target.to, target.quarter_turns)?;
            let same = |other: &crate::board::arc::ArcTrack| crate::board::arc::ArcTrack { id: copy.id, ..other.clone() } == copy;
            if !board.arcs.iter().any(same) {
                copy.id = crate::fresh_id()?;
                copied.added.insert(copy.id);
                copied.arcs += 1;
                board.arcs.push(copy);
            }
        }
        board.arcs.sort_by_key(|arc| arc.id);
    }
    Ok(copied)
}

#[cfg(test)]
mod tests;
