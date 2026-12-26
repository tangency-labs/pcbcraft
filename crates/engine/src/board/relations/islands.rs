//! Select final relation-relevant islands by independent physical and electrical deltas.

use super::transaction::reason;
use crate::{
    CommandError, Project,
    board::{
        self,
        arc::ArcTrack,
        geometry::Contour,
        pair_index::{PairIndex, Search},
        track::{self, Track, Via},
    },
    schematic::Point,
};
use serde_json::json;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
};
use uuid::Uuid;

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Land(String, String),
    Track(Uuid),
    Via(Uuid),
    Arc(Uuid),
}

/// Precomputed final copper contacts (including direct pad-to-pad contacts) from a budgeted
/// copper-edit job, reused so relation finalization never rebuilds the full-board island index.
/// Both must describe the candidate board being finalized.
pub(crate) struct Contacts<'a> {
    /// The candidate's projected pad lands, in footprint order.
    pub(crate) lands: &'a [track::Land],
    /// Logical islands over node indices in the order lands, tracks, vias, arcs. They must
    /// partition every node, arcs included, or [`check_with`] rebuilds the islands instead.
    pub(crate) groups: &'a [Vec<usize>],
}

impl Contacts<'_> {
    /// Whether the groups partition exactly `nodes` copper nodes: every index is in range and
    /// the group sizes sum to `nodes`. Groups from a straight-only walk on a board with arcs
    /// miss the arc nodes and fail this check. Cost is linear in the node count.
    fn covers(&self, nodes: usize) -> bool {
        let mut seen = vec![false; nodes];
        let mut count = 0usize;
        for &node in self.groups.iter().flatten() {
            if node >= nodes || std::mem::replace(&mut seen[node], true) {
                return false;
            }
            count += 1;
        }
        count == nodes
    }
}

#[derive(PartialEq, Eq)]
enum Binding {
    Land { pin: Option<(u64, String)>, assigned: bool },
    Via { state: &'static str, target: Option<crate::nets::NetAddress> },
}

struct LandNode {
    key: (String, String, usize),
    contour: Contour,
    layers: Vec<Uuid>,
    binding: Binding,
    net: Option<usize>,
}

struct ViaNode<'a> {
    via: &'a Via,
    contour: Contour,
    layers: Vec<Uuid>,
    binding: Binding,
    net: Option<usize>,
}

enum VanishedLayers {
    Single(Uuid),
    Many(Vec<Uuid>),
}

impl VanishedLayers {
    /// Return whether any copper layer occupied by the vanished object appears in `other`.
    fn shares(&self, other: &[Uuid]) -> bool {
        match self {
            Self::Single(layer) => other.contains(layer),
            Self::Many(layers) => layers.iter().any(|layer| other.contains(layer)),
        }
    }
}

struct Vanished {
    is_land: bool,
    contour: Contour,
    layers: VanishedLayers,
}

impl Vanished {
    /// Test original direct contact with native layer occupancy and contour policy.
    fn touches(&self, other_is_land: bool, other_contour: &Contour, other_layers: &[Uuid]) -> bool {
        self.layers.shares(other_layers)
            && if self.is_land && other_is_land { self.contour.overlaps(other_contour) } else { self.contour.touches(other_contour) }
    }
}

/// A native pad has a convex integer core expanded by one radius. Corner winding,
/// start index (e.g. on symmetric quarter turns), and repeated inline vertices on
/// circles or ovals do not change its convex hull.
pub(super) fn same_land_contour(before: &Contour, after: &Contour) -> bool {
    let (Some((before_verts, before_r)), Some((after_verts, after_r))) = (before.rounded_core(), after.rounded_core()) else {
        return false;
    };
    if before_r != after_r {
        return false;
    }
    if before_verts == after_verts {
        return true;
    }
    let canonical = |verts: &[Point]| {
        let mut points: Vec<(i64, i64)> = verts.iter().map(|p| (p.x_nm, p.y_nm)).collect();
        points.sort_unstable();
        points.dedup();
        points
    };
    canonical(before_verts) == canonical(after_verts)
}

/// The planar contact model uses occupancy sets, not ordinal stack positions.
fn canonical_layers(mut layers: Vec<Uuid>) -> Vec<Uuid> {
    layers.sort_unstable();
    layers.dedup();
    layers
}

struct Copper<'a> {
    lands: Cow<'a, [track::Land]>,
    tracks: &'a [Track],
    vias: &'a [Via],
    arcs: &'a [ArcTrack],
    local: &'a board::local_nets::LocalNets,
    land_nodes: Vec<LandNode>,
    via_nodes: Vec<ViaNode<'a>>,
    land_index: HashMap<(String, String, usize), usize>,
    via_index: HashMap<Uuid, usize>,
    memberships: board::via_nets::Memberships,
}

impl<'a> Copper<'a> {
    /// Project stable native land/via node keys and snapshot-local intrinsic membership once.
    /// Tracks stay borrowed directly from the board slice so 65k-track boards allocate neither
    /// per-track contours nor per-track layer vectors unless a track vanishes, changes geometry
    /// or layer, or sits in a relevant unmarked island alongside vanished copper.
    fn read(project: &'a Project, precomputed_lands: Option<&'a [track::Land]>) -> Option<Self> {
        let view = project.board_view(project.board_target()?)?;
        let lands = match precomputed_lands {
            Some(lands) => Cow::Borrowed(lands),
            None => Cow::Owned(track::lands(view)),
        };
        let (tracks, vias, arcs) = (view.tracks(), view.vias(), view.arc_tracks());
        let memberships = project.board_intent_memberships();
        // Only lands and vias are allocated here; a track's board-local net is read by ID on demand.
        let net = board::via_nets::node_membership(project, &lands, &[], vias, &memberships);
        let layers = (!vias.is_empty()).then(|| {
            canonical_layers(
                project
                    .board
                    .setup
                    .iter()
                    .flat_map(|s| s.layers())
                    .filter(|layer| layer.purpose == board::setup::LayerPurpose::Copper)
                    .map(|layer| layer.id)
                    .collect(),
            )
        });
        let mut land_nodes = Vec::with_capacity(lands.len());
        let mut land_index = HashMap::with_capacity(lands.len());
        for (i, land) in lands.iter().enumerate() {
            let pin =
                board::Pad::parse(&land.key.0, &land.key.1).and_then(|pad| project.board.component_pin_for(pad)).map(|(id, p)| (id, p.to_owned()));
            let membership = net[i];
            let key = (land.key.0.clone(), land.key.1.clone(), land.group);
            land_index.insert(key.clone(), i);
            land_nodes.push(LandNode {
                key,
                contour: land.contour(),
                layers: canonical_layers(land.layers.clone()),
                net: membership,
                binding: Binding::Land { pin, assigned: membership.is_some() },
            });
        }
        let mut via_nodes = Vec::with_capacity(vias.len());
        let mut via_index = HashMap::with_capacity(vias.len());
        for (i, via) in vias.iter().enumerate() {
            let state = via.net_assignment.map_or("automatic", |a| project.via_net_state(a));
            let membership = net[lands.len() + i];
            via_index.insert(via.id, i);
            via_nodes.push(ViaNode {
                via,
                contour: Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.),
                layers: via.span_layers().map_or_else(|| layers.clone().unwrap_or_default(), canonical_layers),
                net: membership,
                binding: Binding::Via { state, target: (state == "active").then_some(via.net_assignment).flatten() },
            });
        }
        Some(Self { lands, tracks, vias, arcs, local: &project.board.local_nets, land_nodes, via_nodes, land_index, via_index, memberships })
    }

    /// Return the intrinsic net membership for a graph index, matching native copper checks:
    /// pad or via intent, and for tracks or circular arcs only a board-local net assigned to the ID.
    fn node_net(&self, index: usize) -> Option<usize> {
        let n_lands = self.lands.len();
        let n_tracks = self.tracks.len();
        let n_vias = self.vias.len();
        if index < n_lands {
            self.land_nodes[index].net
        } else if index < n_lands + n_tracks {
            self.local.copper(self.tracks[index - n_lands].id)
        } else if index < n_lands + n_tracks + n_vias {
            self.via_nodes[index - n_lands - n_tracks].net
        } else {
            self.local.copper(self.arcs[index - n_lands - n_tracks - n_vias].id)
        }
    }

    /// Compare the partition on the same local land/via nodes, not net names, ordinal changes or
    /// remote peers. Tracks and arcs have a fixed binding, and board-local copper nets stay with
    /// their ID; new tracks and arcs are already marked physically changed before this check runs.
    fn electrical_changed(&self, before: &Self, group: &[usize]) -> bool {
        let n_lands = self.lands.len();
        let n_tracks = self.tracks.len();
        let n_vias = self.vias.len();
        let mut old_to_new = BTreeMap::new();
        let mut new_to_old = BTreeMap::new();
        group.iter().any(|&i| {
            let (old_binding, old_net, after_binding, after_net) = if i < n_lands {
                let after = &self.land_nodes[i];
                let Some(old) = before.land_index.get(&after.key).map(|&j| &before.land_nodes[j]) else { return true };
                (&old.binding, old.net, &after.binding, after.net)
            } else if i < n_lands + n_tracks {
                return false;
            } else if i < n_lands + n_tracks + n_vias {
                let after = &self.via_nodes[i - n_lands - n_tracks];
                let Some(old) = before.via_index.get(&after.via.id).map(|&j| &before.via_nodes[j]) else { return true };
                (&old.binding, old.net, &after.binding, after.net)
            } else {
                return false;
            };
            old_binding != after_binding
                || match (old_net, after_net) {
                    (None, None) => false,
                    (Some(a), Some(b)) => old_to_new.insert(a, b).is_some_and(|v| v != b) || new_to_old.insert(b, a).is_some_and(|v| v != a),
                    _ => true,
                }
        })
    }
}

/// Return whether two revisions of the same track occupy identical copper geometry and layer.
/// A straight segment's copper does not depend on its direction, so reversed endpoints match.
fn same_track_geometry(a: &Track, b: &Track) -> bool {
    a.layer == b.layer && a.width_nm == b.width_nm && ((a.start == b.start && a.end == b.end) || (a.start == b.end && a.end == b.start))
}

/// Return whether two revisions of the same via occupy identical copper geometry and layers.
fn same_via_geometry(a: &ViaNode<'_>, b: &ViaNode<'_>) -> bool {
    a.layers == b.layers && a.via.at == b.via.at && a.via.diameter_nm == b.via.diameter_nm
}

/// Diff two track tables by `Track::id` in linear time without allocating contours or maps when
/// both tables are in canonical ascending ID order, with an exact HashMap fallback otherwise.
/// Only additions, deletions, and copper geometry/layer changes mark a track physically changed
/// (metadata-only edits such as `locked` are ignored); deleted or geometry/layer-changed tracks
/// also emit their `before` index as vanished copper so an island they detached from is still
/// marked physically changed.
fn diff_tracks(before: &[Track], after: &[Track]) -> (Vec<bool>, Vec<usize>, bool) {
    let mut changed = vec![false; after.len()];
    let mut vanished = Vec::new();
    let mut any_changed = false;
    let sorted = |tracks: &[Track]| tracks.windows(2).all(|pair| pair[0].id < pair[1].id);
    if sorted(before) && sorted(after) {
        let (mut bi, mut ai) = (0, 0);
        while bi < before.len() && ai < after.len() {
            match before[bi].id.cmp(&after[ai].id) {
                std::cmp::Ordering::Equal => {
                    if !same_track_geometry(&before[bi], &after[ai]) {
                        changed[ai] = true;
                        any_changed = true;
                        vanished.push(bi);
                    }
                    bi += 1;
                    ai += 1;
                }
                std::cmp::Ordering::Less => {
                    vanished.push(bi);
                    bi += 1;
                }
                std::cmp::Ordering::Greater => {
                    changed[ai] = true;
                    any_changed = true;
                    ai += 1;
                }
            }
        }
        vanished.extend(bi..before.len());
        for flag in &mut changed[ai..] {
            *flag = true;
            any_changed = true;
        }
    } else {
        let before_index: HashMap<Uuid, usize> = before.iter().enumerate().map(|(i, track)| (track.id, i)).collect();
        let mut seen = vec![false; before.len()];
        for (ai, track) in after.iter().enumerate() {
            match before_index.get(&track.id) {
                Some(&bi) => {
                    seen[bi] = true;
                    if !same_track_geometry(&before[bi], track) {
                        changed[ai] = true;
                        any_changed = true;
                        vanished.push(bi);
                    }
                }
                None => {
                    changed[ai] = true;
                    any_changed = true;
                }
            }
        }
        for (bi, present) in seen.into_iter().enumerate() {
            if !present {
                vanished.push(bi);
            }
        }
    }
    (changed, vanished, any_changed)
}

/// Return whether two revisions of the same circular arc occupy identical copper geometry and layer.
/// Reversed endpoints with a flipped sweep direction match only when both endpoints lie on the exact
/// same circle (equal nonzero squared radii from `center`), because `ArcGeometry::from_track` derives
/// the circle radius strictly from `(center, start)`.
fn same_arc_geometry(a: &ArcTrack, b: &ArcTrack) -> bool {
    a.layer == b.layer
        && a.width_nm == b.width_nm
        && a.center == b.center
        && ((a.start == b.start && a.end == b.end && a.direction == b.direction)
            || (a.start == b.end
                && a.end == b.start
                && a.direction == b.direction.flipped()
                && matches!((a.radius_squared_nm2(), b.radius_squared_nm2()), (Ok(ra), Ok(rb)) if ra > 0 && ra == rb)))
}

/// Diff two circular-arc tables by `ArcTrack::id` in linear time when sorted, with a HashMap fallback.
fn diff_arcs(before: &[ArcTrack], after: &[ArcTrack]) -> (Vec<bool>, Vec<usize>, bool) {
    let mut changed = vec![false; after.len()];
    let mut vanished = Vec::new();
    let mut any_changed = false;
    let sorted = |arcs: &[ArcTrack]| arcs.windows(2).all(|pair| pair[0].id < pair[1].id);
    if sorted(before) && sorted(after) {
        let (mut bi, mut ai) = (0, 0);
        while bi < before.len() && ai < after.len() {
            match before[bi].id.cmp(&after[ai].id) {
                std::cmp::Ordering::Equal => {
                    if !same_arc_geometry(&before[bi], &after[ai]) {
                        changed[ai] = true;
                        any_changed = true;
                        vanished.push(bi);
                    }
                    bi += 1;
                    ai += 1;
                }
                std::cmp::Ordering::Less => {
                    vanished.push(bi);
                    bi += 1;
                }
                std::cmp::Ordering::Greater => {
                    changed[ai] = true;
                    any_changed = true;
                    ai += 1;
                }
            }
        }
        vanished.extend(bi..before.len());
        for flag in &mut changed[ai..] {
            *flag = true;
            any_changed = true;
        }
    } else {
        let before_index: HashMap<Uuid, usize> = before.iter().enumerate().map(|(i, arc)| (arc.id, i)).collect();
        let mut seen = vec![false; before.len()];
        for (ai, arc) in after.iter().enumerate() {
            match before_index.get(&arc.id) {
                Some(&bi) => {
                    seen[bi] = true;
                    if !same_arc_geometry(&before[bi], arc) {
                        changed[ai] = true;
                        any_changed = true;
                        vanished.push(bi);
                    }
                }
                None => {
                    changed[ai] = true;
                    any_changed = true;
                }
            }
        }
        for (bi, present) in seen.into_iter().enumerate() {
            if !present {
                vanished.push(bi);
            }
        }
    }
    (changed, vanished, any_changed)
}

/// Refuse a short only on a final changed island containing the land of a relation-named body.
/// Reuses precomputed final contacts (including direct pad contacts) from a budgeted
/// `CopperEditJob` when supplied so neither the worker nor commit rebuilds full-board islands.
/// Groups that do not partition every land, track, via and arc node are ignored, and the
/// islands are rebuilt with the arc-aware walk when the board has arcs.
pub(super) fn check_with(
    previous: &Project,
    candidate: &Project,
    bodies: &BTreeSet<String>,
    precomputed: Option<Contacts<'_>>,
) -> Result<(), CommandError> {
    // A named footprint that is no longer placed has no final land: when none remains, skip
    // projecting the candidate's pads at all.
    let placed = |body: &String| {
        crate::schematic::wiring::parse_id(body, "footprint-").is_some_and(|fp| super::catalog::footprint(&candidate.board, fp).is_some())
    };
    if !bodies.iter().any(placed) {
        return Ok(());
    }
    let Some(after) = Copper::read(candidate, precomputed.as_ref().map(|c| c.lands)) else { return Ok(()) };
    if !after.lands.iter().any(|land| bodies.contains(&land.key.0)) {
        return Ok(());
    }
    let Some(before) = Copper::read(previous, None) else { return Ok(()) };

    let land_origins: Vec<Option<usize>> = after.land_nodes.iter().map(|node| before.land_index.get(&node.key).copied()).collect();
    let land_changed: Vec<bool> = after
        .land_nodes
        .iter()
        .zip(&land_origins)
        .map(|(node, old)| {
            old.is_none_or(|i| {
                let old = &before.land_nodes[i];
                old.layers != node.layers || !same_land_contour(&old.contour, &node.contour)
            })
        })
        .collect();
    let (track_changed, vanished_tracks, any_track_changed) = diff_tracks(before.tracks, after.tracks);
    let (arc_changed, vanished_arcs, any_arc_changed) = diff_arcs(before.arcs, after.arcs);
    let via_origins: Vec<Option<usize>> = after.via_nodes.iter().map(|node| before.via_index.get(&node.via.id).copied()).collect();
    let via_changed: Vec<bool> =
        after.via_nodes.iter().zip(&via_origins).map(|(node, old)| old.is_none_or(|i| !same_via_geometry(&before.via_nodes[i], node))).collect();

    let mut vanished = Vec::new();
    for node in &before.land_nodes {
        if after.land_index.get(&node.key).is_none_or(|&ai| land_changed[ai]) {
            vanished.push(Vanished { is_land: true, contour: node.contour.clone(), layers: VanishedLayers::Many(node.layers.clone()) });
        }
    }
    for bi in vanished_tracks {
        let track = &before.tracks[bi];
        vanished.push(Vanished {
            is_land: false,
            contour: Contour::capsule(track.start, track.end, track.width_nm as f64 / 2.),
            layers: VanishedLayers::Single(track.layer),
        });
    }
    for node in &before.via_nodes {
        if after.via_index.get(&node.via.id).is_none_or(|&ai| via_changed[ai]) {
            vanished.push(Vanished { is_land: false, contour: node.contour.clone(), layers: VanishedLayers::Many(node.layers.clone()) });
        }
    }
    for bi in vanished_arcs {
        let arc = &before.arcs[bi];
        vanished.push(Vanished { is_land: false, contour: Contour::circular(arc)?, layers: VanishedLayers::Single(arc.layer) });
    }

    // Identical bindings AND identical per-node net ordinals are sufficient to prove
    // unchanged local partitions. Unequal ordinals still take the island-local bijection.
    if vanished.is_empty()
        && !any_track_changed
        && !any_arc_changed
        && !land_changed.iter().any(|&c| c)
        && !via_changed.iter().any(|&c| c)
        && after
            .land_nodes
            .iter()
            .zip(&land_origins)
            .all(|(node, old)| old.is_some_and(|i| node.binding == before.land_nodes[i].binding && node.net == before.land_nodes[i].net))
        && after
            .via_nodes
            .iter()
            .zip(&via_origins)
            .all(|(node, old)| old.is_some_and(|i| node.binding == before.via_nodes[i].binding && node.net == before.via_nodes[i].net))
    {
        return Ok(());
    }

    let missing = (!vanished.is_empty()).then(|| PairIndex::new(vanished.iter().map(|node| &node.contour)));
    let mut search = Search::default();
    #[cfg(test)]
    let (mut queries, mut candidates) = (0, 0);

    let owned_groups;
    // Reuse the job's groups when they partition this board's nodes in the lands, tracks,
    // vias, arcs order, arc boards included; otherwise rebuild them here.
    let nodes = after.lands.len() + after.tracks.len() + after.vias.len() + after.arcs.len();
    let groups: &[Vec<usize>] = if let Some(contacts) = precomputed.filter(|contacts| contacts.covers(nodes)) {
        contacts.groups
    } else {
        let ties = candidate
            .board_target()
            .and_then(|target| candidate.board_view(target))
            .map_or_else(Default::default, board::pad_groups::DirectPadTies::capture);
        let contacts = if after.arcs.is_empty() {
            track::IslandBuilder::complete(&after.lands, after.tracks, after.vias, Some(&ties))
        } else {
            track::IslandBuilder::complete_with_arcs(
                track::CopperItems { lands: &after.lands, tracks: after.tracks, vias: after.vias, arcs: after.arcs },
                Some(&ties),
            )
            .map_err(CommandError::InvalidParams)?
        };
        #[cfg(test)]
        super::probes::hit(super::probes::Op::FinalPadWork {
            pads: after.lands.len(),
            units: contacts.walk_work.units,
            candidates: contacts.walk_work.candidates,
            contacts: contacts.walk_work.contacts,
        });
        owned_groups = contacts.finish_members();
        &owned_groups
    };

    let n_lands = after.lands.len();
    let n_tracks = after.tracks.len();
    let n_vias = after.vias.len();
    for group in groups {
        if !group.iter().any(|&i| i < n_lands && bodies.contains(&after.lands[i].key.0)) {
            continue;
        }
        // Only unchanged surviving nodes of relevant, otherwise unmarked groups need an
        // original contact query. The vanished-only index prunes remote copper before exact contact.
        let any_changed = group.iter().any(|&i| {
            if i < n_lands {
                land_changed[i]
            } else if i < n_lands + n_tracks {
                track_changed[i - n_lands]
            } else if i < n_lands + n_tracks + n_vias {
                via_changed[i - n_lands - n_tracks]
            } else {
                arc_changed[i - n_lands - n_tracks - n_vias]
            }
        });
        let physical = any_changed
            || missing.as_ref().is_some_and(|index| {
                group.iter().any(|&i| {
                    if i < n_lands {
                        land_origins[i].is_some_and(|bi| {
                            let old = &before.land_nodes[bi];
                            #[cfg(test)]
                            {
                                queries += 1;
                            }
                            index.any_overlapping(&old.contour, &mut search, |j| {
                                #[cfg(test)]
                                {
                                    candidates += 1;
                                }
                                vanished[j].touches(true, &old.contour, &old.layers)
                            })
                        })
                    } else if i < n_lands + n_tracks {
                        // Since `any_changed` is false, surviving track `t` has the same geometry and layer as in `before`.
                        let track = &after.tracks[i - n_lands];
                        let contour = Contour::capsule(track.start, track.end, track.width_nm as f64 / 2.);
                        let layer = [track.layer];
                        #[cfg(test)]
                        {
                            queries += 1;
                        }
                        index.any_overlapping(&contour, &mut search, |j| {
                            #[cfg(test)]
                            {
                                candidates += 1;
                            }
                            vanished[j].touches(false, &contour, &layer)
                        })
                    } else if i < n_lands + n_tracks + n_vias {
                        via_origins[i - n_lands - n_tracks].is_some_and(|bi| {
                            let old = &before.via_nodes[bi];
                            #[cfg(test)]
                            {
                                queries += 1;
                            }
                            index.any_overlapping(&old.contour, &mut search, |j| {
                                #[cfg(test)]
                                {
                                    candidates += 1;
                                }
                                vanished[j].touches(false, &old.contour, &old.layers)
                            })
                        })
                    } else {
                        // Since `any_changed` is false, surviving arc `a` has the same geometry and layer as in `before`.
                        let arc = &after.arcs[i - n_lands - n_tracks - n_vias];
                        let Ok(contour) = Contour::circular(arc) else { return true };
                        let layer = [arc.layer];
                        #[cfg(test)]
                        {
                            queries += 1;
                        }
                        index.any_overlapping(&contour, &mut search, |j| {
                            #[cfg(test)]
                            {
                                candidates += 1;
                            }
                            vanished[j].touches(false, &contour, &layer)
                        })
                    }
                })
            });
        let electrical = !physical && after.electrical_changed(&before, group);
        if !physical && !electrical {
            continue;
        }
        #[cfg(test)]
        {
            let mut nodes = Vec::with_capacity(group.len());
            for &i in group {
                let key = if i < n_lands {
                    let land = &after.lands[i];
                    Key::Land(land.key.0.clone(), land.key.1.clone())
                } else if i < n_lands + n_tracks {
                    Key::Track(after.tracks[i - n_lands].id)
                } else if i < n_lands + n_tracks + n_vias {
                    Key::Via(after.vias[i - n_lands - n_tracks].id)
                } else {
                    Key::Arc(after.arcs[i - n_lands - n_tracks - n_vias].id)
                };
                if !matches!(key, Key::Land(..)) || !nodes.contains(&key) {
                    nodes.push(key);
                }
            }
            super::probes::hit(super::probes::Op::Marked { nodes, physical, electrical });
        }
        if let Some((a, b)) = track::intrinsic_short(group, &after.lands, &after.memberships, |i| after.node_net(i)) {
            #[cfg(test)]
            if missing.is_some() {
                super::probes::hit(super::probes::Op::VanishedCandidates { removed: vanished.len(), queries, candidates });
            }
            return Err(reason(
                "affected_short",
                &format!("This edit would short {a} and {b} in an affected relation island."),
                json!({"nets":[a,b]}),
            ));
        }
    }
    #[cfg(test)]
    if missing.is_some() {
        super::probes::hit(super::probes::Op::VanishedCandidates { removed: vanished.len(), queries, candidates });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reversing a track's endpoints keeps its copper; moving either endpoint, or changing its
    /// layer or width, does not.
    #[test]
    fn reversed_track_endpoints_are_the_same_copper() {
        let at = |x_nm, y_nm| Point { x_nm, y_nm };
        let track =
            Track { id: Uuid::from_u128(1), locked: false, layer: Uuid::from_u128(2), width_nm: 200_000, start: at(0, 0), end: at(1_000_000, 0) };
        let reversed = Track { start: track.end, end: track.start, ..track.clone() };
        assert!(same_track_geometry(&track, &track));
        assert!(same_track_geometry(&track, &reversed));
        assert!(same_track_geometry(&reversed, &track));
        for changed in [
            Track { end: at(2_000_000, 0), ..track.clone() },
            Track { start: at(1_000_000, 0), end: at(0, 1), ..track.clone() },
            Track { start: track.end, end: track.end, ..track.clone() },
            Track { width_nm: 250_000, ..reversed.clone() },
            Track { layer: Uuid::from_u128(3), ..reversed.clone() },
        ] {
            assert!(!same_track_geometry(&track, &changed), "{changed:?}");
        }
    }

    /// Reversing an arc's endpoints with a flipped sweep keeps its copper only when both endpoints
    /// have the same squared radius from `center`; a 1 nm off-circle arc changes derived radius and
    /// `circular_end` when reversed, so it must be reported as changed copper.
    #[test]
    fn reversed_arc_endpoints_require_equal_squared_radii() {
        use crate::board::arc::Direction;

        let at = |x_nm, y_nm| Point { x_nm, y_nm };
        let exact = ArcTrack {
            id: Uuid::from_u128(10),
            layer: Uuid::from_u128(2),
            width_nm: 200_000,
            center: at(0, 0),
            start: at(1_000_000, 0),
            end: at(0, 1_000_000),
            direction: Direction::Clockwise,
        };
        let exact_reversed = ArcTrack { start: exact.end, end: exact.start, direction: exact.direction.flipped(), ..exact.clone() };
        assert!(same_arc_geometry(&exact, &exact));
        assert!(same_arc_geometry(&exact, &exact_reversed));
        assert!(same_arc_geometry(&exact_reversed, &exact));
        for changed in [
            ArcTrack { direction: exact.direction, ..exact_reversed.clone() },
            ArcTrack { width_nm: 250_000, ..exact_reversed.clone() },
            ArcTrack { layer: Uuid::from_u128(3), ..exact_reversed.clone() },
            ArcTrack { center: at(1, 0), ..exact_reversed.clone() },
        ] {
            assert!(!same_arc_geometry(&exact, &changed), "{changed:?}");
        }

        // Valid 1 nm off-circle arc: reversing start/end changes the radius derived from `start`.
        let off_circle = ArcTrack { end: at(0, 1_000_001), ..exact.clone() };
        let off_circle_reversed =
            ArcTrack { start: off_circle.end, end: off_circle.start, direction: off_circle.direction.flipped(), ..off_circle.clone() };
        assert!(off_circle.validate().is_ok());
        assert!(off_circle_reversed.validate().is_ok());
        assert!(same_arc_geometry(&off_circle, &off_circle));
        assert!(!same_arc_geometry(&off_circle, &off_circle_reversed));
        assert!(!same_arc_geometry(&off_circle_reversed, &off_circle));
        let (changed, vanished, any_changed) = diff_arcs(&[off_circle], &[off_circle_reversed]);
        assert_eq!(changed, vec![true]);
        assert_eq!(vanished, vec![0]);
        assert!(any_changed);

        // Out-of-range coordinates fail closed when reversed.
        let oob = ArcTrack { start: at(2_000_000_000, 0), end: at(0, 2_000_000_000), ..exact };
        let oob_reversed = ArcTrack { start: oob.end, end: oob.start, direction: oob.direction.flipped(), ..oob.clone() };
        assert!(!same_arc_geometry(&oob, &oob_reversed));
    }
}
