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
        view::BoardView,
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
pub const MAX_TARGETS: usize = 64;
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

/// The JSON schema of the `items` parameter: a board selection with parts and routed copper only.
pub(crate) fn items_schema() -> Value {
    let mut schema = crate::ParamKind::BoardSelection.schema();
    if let Some(lists) = schema["properties"].as_object_mut() {
        lists.remove("drawings");
        lists.remove("zones");
    }
    schema["properties"]["footprints"]["minItems"] = json!(1);
    schema["properties"]["footprints"]["maxItems"] = json!(MAX_SOURCE_PARTS);
    schema["required"] = json!(["footprints"]);
    schema
}

/// Check the `items` parameter against [`items_schema`]. The command itself checks what the IDs name.
pub(crate) fn validate_items(value: &Value) -> Result<(), &'static str> {
    if ["drawings", "zones"].iter().any(|key| value.get(key).is_some()) {
        return Err("holds parts, tracks, arcs and vias; leave out zones and drawings");
    }
    crate::ParamKind::BoardSelection.validate(value)?;
    let parts = value["footprints"].as_array().map_or(0, Vec::len);
    if (1..=MAX_SOURCE_PARTS).contains(&parts) { Ok(()) } else { Err("must contain 1 to 256 placed source footprints") }
}

fn invalid(message: impl ToString) -> CommandError {
    CommandError::InvalidParams(message.to_string())
}

/// The accepted nets of the board's pads and copper, all by the same membership index.
struct Nets {
    /// Each placement's physical pads in footprint order, one entry per pad.
    pads: BTreeMap<u64, Vec<Option<usize>>>,
    /// Tracks, arcs and vias that join exactly one net.
    copper: BTreeMap<Uuid, usize>,
    /// How many pads each net has on the board.
    pad_count: BTreeMap<usize, usize>,
}

impl Nets {
    /// Pads count by the net assigned to them, so copper that crosses an open pad does not give
    /// it one. Copper counts by the net of everything it joins. A pad counts once, also when a
    /// board-local copper shape on some layers splits it into several lands; a pad without any
    /// copper land is left out.
    fn new(view: BoardView<'_>, geometry: &BoardGeometry) -> Self {
        let mut nets = Self { pads: BTreeMap::new(), copper: BTreeMap::new(), pad_count: BTreeMap::new() };
        let (mut lands, mut pads) = (Vec::new(), Vec::new());
        for footprint in view.footprints() {
            let id = footprint.id.clone();
            for pad in footprint.pads {
                let start = lands.len();
                lands.extend(super::super::track::split_lands(&id, pad));
                if lands.len() > start {
                    pads.push((parse_id(&id, "footprint-"), start..lands.len()));
                }
            }
        }
        let assigned = super::super::via_nets::node_membership(view.project(), &lands, &[], &[], &view.project().board_intent_memberships());
        for (footprint, range) in pads {
            let Some(footprint) = footprint else { continue };
            let net = assigned.get(range).and_then(|nets| nets.iter().flatten().next().copied());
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

/// Track identity without its ID, so that a copy finds the same track already in its place.
type TrackShape = (Uuid, i64, (i64, i64), (i64, i64));

fn track_shape(track: &Track) -> TrackShape {
    let [a, b] = [track.start, track.end].map(|end| (end.x_nm, end.y_nm));
    (track.layer, track.width_nm, a.min(b), a.max(b))
}

/// Clearance findings that involve a moved part or new copper, as the design check words them.
/// New copper goes by [`Copied::name`], so a dry run reports the same.
fn clearance_findings(next: BoardView<'_>, moved: &BTreeSet<String>, copied: &Copied) -> Result<Value, CommandError> {
    let names: BTreeMap<String, String> = copied.added.keys().filter_map(|id| Some((id.to_string(), copied.name(id)?))).collect();
    let added: BTreeSet<&str> = names.values().map(String::as_str).collect();
    let edited = |name: &str| added.contains(name) || name.split_once(':').is_some_and(|(footprint, _)| moved.contains(footprint));
    let (count, findings) = next.clearance_findings(&names, edited, MAX_LISTED).map_err(CommandError::Unavailable)?;
    let findings: Vec<_> = findings.iter().map(|finding| json!({"message": finding.message, "at": finding.at, "items": finding.items})).collect();
    Ok(json!({"count": count, "findings": findings}))
}

/// Tracks of `before` that ended on a pad of a moved part and are off that pad in `next`, also
/// when the end now lies on another pad.
fn detached(before: BoardView<'_>, next: BoardView<'_>, moved: &BTreeSet<String>, removed: &BTreeSet<Uuid>) -> BTreeSet<Uuid> {
    let now = super::super::track::touched_pads(next, moved);
    let old = super::super::track::touched_pads(before, moved);
    old.into_iter()
        .filter(|(id, pads)| {
            let stayed = now.get(id).is_some_and(|now| pads.iter().zip(now).all(|(old, now)| old.is_subset(now)));
            !removed.contains(id) && !stayed
        })
        .map(|(id, _)| id)
        .collect()
}

impl Session {
    /// Plan a [`COPY_BLOCK_LAYOUT`] request without publishing it. Returns the candidate with the
    /// parts it moves, or none when every target already has the layout, and the report that the
    /// reply carries as `block_layout`.
    ///
    /// Zones and drawings of the selection are refused. Copper whose net has no counterpart in a
    /// target, or that is already there, is not copied; the former is listed in `skipped_copper`.
    /// With `replace_routing`, copper on nets that only the target's own parts use is removed,
    /// except the selected copper itself and what already is as the copy would be. Other copper stays, also where it ended
    /// on a pad that moved away; that is listed in `detached_copper`. A different via that stays
    /// in the place of a copied one is listed in `conflicting_vias`. Parts that live driving
    /// dimensions move along with the paired ones are in `moved` and also listed in `followed`
    /// with their references, so a client can show them before the copy. Refuses parts that differ,
    /// nets that do not correspond, locked parts and routing, and copper that would join two nets
    /// or lie on the wrong one, and a board with blind or buried vias.
    pub(crate) fn copied_block_layout(&self, params: &Value) -> Result<(PlannedMove, Value), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        view.require_through_vias("Copying a block layout").map_err(CommandError::Unavailable)?;
        let items = BoardSelection::parse(&params["items"]).ok_or_else(|| invalid("items must name placed objects of the board"))?;
        let source: BTreeSet<u64> = items.footprints.iter().filter_map(|id| parse_id(id, "footprint-")).collect();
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
        let mut removable = if params["replace_routing"].as_bool() == Some(true) { own_routing(project, &nets, &targets) } else { BTreeSet::new() };
        // Copper that the request copies is no old routing of a target, whatever net it is on.
        removable.retain(|id| !(items.tracks.contains(id) || items.vias.contains(id) || items.arcs.contains(id)));
        let moved = place_parts(&mut next, &targets)?;
        super::super::transform::require_unlocked_placements(project, moved.iter().map(|&id| project.board.placement(id)))?;
        let targeted: BTreeSet<u64> = targets.iter().flat_map(|target| &target.pairs).map(|&(_, to)| to).chain(source).collect();
        let followers = super::super::relations::follow(project, &mut next, &targeted)?;
        let followed: Vec<Value> =
            followers.iter().map(|&id| json!({"footprint": format!("footprint-{id}"), "reference": part_name(project, id)})).collect();
        let moved: BTreeSet<String> = moved.into_iter().chain(followers).map(|id| format!("footprint-{id}")).collect();
        let copied = copy_copper(project, &mut next, &items, &nets, &targets, &removable)?;
        let removed: BTreeSet<Uuid> = removable.into_iter().filter(|id| !copied.kept.contains_key(id)).collect();
        remove_copper(&mut next, &removed)?;

        let changed = !moved.is_empty() || !copied.added.is_empty() || !removed.is_empty();
        if changed {
            let (mut tracks, mut vias) = (next.board.tracks.clone(), next.board.vias.clone());
            super::super::track::validate(&next, &mut tracks, &mut vias).map_err(invalid)?;
            super::super::arc::validate(&next, &next.board.arcs).map_err(invalid)?;
            let data = Arc::make_mut(&mut next.board);
            (data.tracks, data.vias) = (tracks, vias);
            let added = copied.added.keys().copied().collect();
            if let Some(join) = super::super::track::short_for_copper_edit(&next, &added, &moved).map_err(invalid)? {
                return Err(join.refuse(|a, b| format!("the copied layout would connect nets {a} and {b}"), &Default::default()));
            }
        }
        let after = next.board_view(board).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        check_copied_nets(after, &copied)?;
        let detached = detached(view, after, &moved, &removed);
        let clearance = if changed { clearance_findings(after, &moved, &copied)? } else { listed::<Value>("findings", []) };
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
            "followed": listed("footprints", followed),
            "added": {"tracks": copied.tracks, "arcs": copied.arcs, "vias": copied.vias},
            "removed": listed("copper", &removed),
            "skipped_copper": listed("copper", &copied.skipped),
            "detached_copper": listed("copper", &detached),
            "conflicting_vias": listed("vias", copied.conflicts.iter().map(|id| copied.name(id).unwrap_or_else(|| id.to_string())).collect::<BTreeSet<_>>()),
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

/// Give every paired part the pose of its source, seen from the target's anchor. The place and
/// looks of the reference text follow, as they belong to the layout; words that replace the
/// reference stay with their part. Returns the placements that changed.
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
            placed.reference_offset = source.reference_offset;
            let words = placed.reference_text.take().and_then(|text| text.text);
            let text = crate::board::reference::Text { text: words, ..source.reference_text.unwrap_or_default() };
            placed.reference_text = (text != Default::default()).then_some(text);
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

/// The copper on nets that only the targets' own parts use. A net with an accepted pin on any
/// other part, placed or not, is shared.
fn own_routing(project: &Project, nets: &Nets, targets: &[Target]) -> BTreeSet<Uuid> {
    let mut own = BTreeSet::new();
    let accepted = project.board.baseline.as_deref().map_or(&[][..], |baseline| &baseline.nets);
    for target in targets {
        let parts: BTreeSet<u64> =
            target.pairs.iter().filter_map(|&(_, to)| project.board.placement(to).and_then(Footprint::schematic_owner)).collect();
        let mut count: BTreeMap<usize, usize> = BTreeMap::new();
        for net in target.pairs.iter().flat_map(|&(_, to)| nets.of(to)).flatten() {
            *count.entry(*net).or_default() += 1;
        }
        own.extend(count.into_iter().filter_map(|(net, count)| {
            // A net made on the board alone has no accepted row; its pads decide.
            let inside = accepted.get(net).is_none_or(|row| row.terminals.iter().all(|pin| parts.contains(&pin.component)));
            (inside && nets.pad_count.get(&net) == Some(&count)).then_some(net)
        }));
    }
    nets.copper.iter().filter(|(_, net)| own.contains(net)).map(|(id, _)| *id).collect()
}

/// Delete `removed` from the board.
///
/// # Errors
/// When a track or via in it is locked.
fn remove_copper(next: &mut Project, removed: &BTreeSet<Uuid>) -> Result<(), CommandError> {
    let board = &next.board;
    if board.tracks.iter().any(|track| track.locked && removed.contains(&track.id))
        || board.vias.iter().any(|via| via.locked && removed.contains(&via.id))
    {
        return Err(invalid("unlock the targets' routing before replacing it"));
    }
    if !removed.is_empty() {
        let board = Arc::make_mut(&mut next.board);
        board.tracks.retain(|track| !removed.contains(&track.id));
        board.vias.retain(|via| !removed.contains(&via.id));
        board.arcs.retain(|arc| !removed.contains(&arc.id));
        if let Some(nets) = board.local_nets.without_deleted_objects(board) {
            board.local_nets = Arc::new(nets);
        }
    }
    Ok(())
}

/// One copied object, or one kept in place of a copy: what it was copied from, for which target,
/// and the net it must be on.
struct Copy {
    source: Uuid,
    target: usize,
    net: usize,
    /// A via whose assignment could not follow, so that only its contacts give it the net.
    needs_contact: bool,
}

/// A via with the one net it joins, if any.
type PlacedVia = (Via, Option<usize>);

impl Copied {
    /// Record a via that stays in place of `copy`. When several copies share it, the first one is
    /// recorded, unless only a later one needs the via's contacts to give it the net.
    fn keep_via(&mut self, id: Uuid, copy: Copy) {
        if self.kept.get(&id).is_none_or(|first| copy.needs_contact && !first.needs_contact) {
            self.kept.insert(id, copy);
        }
    }

    /// `SOURCE@TARGET` for new copper: the object it copies and the number of its target, counted
    /// from 1. New copper gets its ID only when the copy is made, so a dry run could not name it.
    fn name(&self, id: &Uuid) -> Option<String> {
        self.added.get(id).map(|copy| format!("{}@{}", copy.source, copy.target + 1))
    }
}

/// What [`copy_copper`] added and left out.
#[derive(Default)]
struct Copied {
    added: BTreeMap<Uuid, Copy>,
    tracks: usize,
    arcs: usize,
    vias: usize,
    /// Source copper without a counterpart net in at least one target.
    skipped: BTreeSet<Uuid>,
    /// Copper that already was what a copy would be, with that copy.
    kept: BTreeMap<Uuid, Copy>,
    /// Vias that stay in the place of a copy although they differ from it.
    conflicts: BTreeSet<Uuid>,
}

/// Add the source's copper to each target. Copies are unlocked and outside any stitch group, and a
/// via that was assigned to a net is assigned to that net's counterpart. Copper that is already
/// there on the same net, or on none, is kept instead and from then on counts as being on that net.
/// A via without a chosen net is not the same as a copy with one. A different via at the same center
/// stays as well, unless it is `removable` and kept for no other target, because two drills cannot
/// share a center.
fn copy_copper(
    project: &Project,
    next: &mut Project,
    items: &BoardSelection,
    nets: &Nets,
    targets: &[Target],
    removable: &BTreeSet<Uuid>,
) -> Result<Copied, CommandError> {
    let mut copied = Copied::default();
    // The net is `None` for copper that joins no net or several.
    let mut tracks: BTreeMap<TrackShape, Vec<(Uuid, Option<usize>)>> = BTreeMap::new();
    for track in &next.board.tracks {
        tracks.entry(track_shape(track)).or_default().push((track.id, nets.copper.get(&track.id).copied()));
    }
    let mut vias: BTreeMap<(i64, i64), Vec<PlacedVia>> = BTreeMap::new();
    for via in &next.board.vias {
        vias.entry((via.at.x_nm, via.at.y_nm)).or_default().push((via.clone(), nets.copper.get(&via.id).copied()));
    }
    let intent = project.board_intent_memberships();
    for (index, target) in targets.iter().enumerate() {
        let counterpart = |id: Uuid| nets.copper.get(&id).and_then(|net| target.nets.get(net)).copied();
        let board = Arc::make_mut(&mut next.board);
        for source in project.board.tracks.iter().filter(|track| items.tracks.contains(&track.id)) {
            let Some(net) = counterpart(source.id) else {
                copied.skipped.insert(source.id);
                continue;
            };
            let copy =
                Track { id: crate::fresh_id()?, locked: false, start: target.place(source.start)?, end: target.place(source.end)?, ..source.clone() };
            let there = tracks.entry(track_shape(&copy)).or_default();
            if let Some((id, on)) = there.iter_mut().find(|(_, on)| on.is_none_or(|on| on == net)) {
                *on = Some(net);
                copied.kept.insert(*id, Copy { source: source.id, target: index, net, needs_contact: false });
                continue;
            }
            there.push((copy.id, Some(net)));
            copied.added.insert(copy.id, Copy { source: source.id, target: index, net, needs_contact: false });
            copied.tracks += 1;
            board.tracks.push(copy);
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
            let there = vias.entry((at.x_nm, at.y_nm)).or_default();
            let same = |(via, on): &&mut PlacedVia| {
                (via.diameter_nm, via.drill_nm, via.protection) == (copy.diameter_nm, copy.drill_nm, copy.protection)
                    && (via.net_assignment == copy.net_assignment && on.is_none()
                        || *on == Some(net) && (copy.net_assignment.is_none() || via.net_assignment.is_some()))
            };
            let needs_contact = source.net_assignment.is_some() && copy.net_assignment.is_none();
            if let Some((via, on)) = there.iter_mut().find(same) {
                *on = Some(net);
                copied.keep_via(via.id, Copy { source: source.id, target: index, net, needs_contact });
                continue;
            }
            if let Some((via, _)) = there.iter().find(|(via, _)| !removable.contains(&via.id) || copied.kept.contains_key(&via.id)) {
                copied.conflicts.insert(via.id);
                continue;
            }
            // What is left here is old routing that goes, so no later target may keep it.
            there.clear();
            there.push((copy.clone(), Some(net)));
            copied.added.insert(copy.id, Copy { source: source.id, target: index, net, needs_contact });
            copied.vias += 1;
            board.vias.push(copy);
        }
        for source in project.board.arcs.iter().filter(|arc| items.arcs.contains(&arc.id)) {
            let Some(net) = counterpart(source.id) else {
                copied.skipped.insert(source.id);
                continue;
            };
            let mut copy = source.transformed(target.from, target.to, target.quarter_turns)?;
            let on = |id: &Uuid| {
                let placed = copied.added.get(id).or_else(|| copied.kept.get(id));
                placed.map(|copy| copy.net).or_else(|| nets.copper.get(id).copied())
            };
            let same = |other: &&crate::board::arc::ArcTrack| {
                on(&other.id).is_none_or(|on| on == net) && crate::board::arc::ArcTrack { id: copy.id, ..(*other).clone() } == copy
            };
            if let Some(there) = board.arcs.iter().find(same) {
                copied.kept.insert(there.id, Copy { source: source.id, target: index, net, needs_contact: false });
                continue;
            }
            copy.id = crate::fresh_id()?;
            copied.added.insert(copy.id, Copy { source: source.id, target: index, net, needs_contact: false });
            copied.arcs += 1;
            board.arcs.push(copy);
        }
    }
    // Copper is kept by ID, and deleting the old routing looks it up that way.
    let board = Arc::make_mut(&mut next.board);
    board.tracks.sort_by_key(|track| track.id);
    board.vias.sort_by_key(|via| via.id);
    board.arcs.sort_by_key(|arc| arc.id);
    Ok(copied)
}

/// Refuse copies, and copper kept in place of one, that lie on another net than the counterpart of
/// their source's. A track that touches only foreign copper joins no two nets, so the check for
/// shorts does not see it, also when a moved pad is what reached a kept track. That check also looks
/// only at what the copy adds, so a kept track that was part of a short before is refused here.
///
/// A via that one target added and a later target kept is checked against both records, so it
/// needs contact as soon as either copy does.
///
/// # Errors
/// The first such copy, and a via that lost its assignment and touches nothing that gives it the
/// net.
fn check_copied_nets(view: BoardView<'_>, copied: &Copied) -> Result<(), CommandError> {
    if copied.added.is_empty() && copied.kept.is_empty() {
        return Ok(());
    }
    let geometry = BoardGeometry::try_with_arcs(view).map_err(CommandError::Unavailable)?;
    for object in geometry.items.iter().filter(|object| !object.mechanical && object.kind != ObjectKind::Pad) {
        let Some(id) = Uuid::parse_str(&object.name).ok() else { continue };
        let (added, kept) = (copied.added.get(&id), copied.kept.get(&id));
        let Some(copy) = added.or(kept) else { continue };
        // A via one target added and a later one kept carries the obligations of both.
        let copy = [added, kept].into_iter().flatten().find(|copy| copy.needs_contact).unwrap_or(copy);
        match object.intended_nets[..] {
            ref nets if nets.iter().any(|net| *net != copy.net) => {
                return Err(invalid(format!(
                    "a copy for target {} would lie on copper of another net than the one it belongs to; place the target elsewhere",
                    copy.target + 1
                )));
            }
            [] if copy.needs_contact => {
                return Err(invalid(format!(
                    "via {} is assigned to a net, and the corresponding net of target {} cannot be assigned; assign a via to that net or leave this one out",
                    copy.source,
                    copy.target + 1
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
