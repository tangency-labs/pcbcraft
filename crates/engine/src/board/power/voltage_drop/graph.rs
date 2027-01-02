//! Routed-graph construction for the voltage-drop analysis and the route-length
//! measurement.
//!
//! [`topology`] resolves one net's copper connectivity with geometric lengths and
//! is shared by both analyses; [`build`] applies the resistance model. The builder turns one addressed net's copper into the node-and-edge graph the
//! tree accumulation solves: pads, vias and zone islands become nodes, straight
//! and arc tracks become resistive edges split at their contact points, and via
//! barrels become edges between the layers they are contacted on. Everything the
//! builder cannot resolve — unspecified thickness, a mid-arc contact, a track
//! crossing a zone without an endpoint inside it — is returned as a named reason
//! instead of a guess, and one reason leaves the whole net's drops unknown.

use crate::{
    CommandError,
    board::{
        arc::geometry::ArcGeometry,
        arc::{ArcTrack, Direction},
        clearance::{BoardGeometry, ObjectKind},
        fill::{self, ZoneFill},
        track::{Track, Via},
        view::BoardView,
        zones::Zone,
    },
    schematic::Point,
};
use pcbcraft_geometry::planar::{Operation, Regions};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Copper objects one net may carry before the pairwise contact walk refuses;
/// the contact prefilter keeps a capped net well under a second.
pub(crate) const MAX_NET_COPPER: usize = 4096;

/// Which copper an edge's resistance comes from, for report rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EdgeKind {
    /// One straight sub-segment of a routed track.
    Track,
    /// One whole arc track at its swept length.
    Arc,
    /// One via barrel segment between consecutive contacted layers.
    ViaBarrel,
}

/// One resistive edge with both plating bounds. Track and arc edges carry the
/// same value twice; barrel edges differ by the published plating range.
pub(crate) struct GraphEdge {
    pub from: usize,
    pub to: usize,
    pub pessimistic_ohm: f64,
    pub optimistic_ohm: f64,
    pub object: Uuid,
    pub kind: EdgeKind,
    /// Copper layer of a track/arc, or first contacted copper layer of a via barrel segment.
    pub layer: Uuid,
    /// Second contacted copper layer of a via barrel segment (`None` for tracks and arcs).
    pub barrel_to: Option<Uuid>,
}

/// The net's solved-shape graph plus the named reasons that leave it unsolved.
pub(crate) struct RoutedGraph {
    pub node_count: usize,
    pub edges: Vec<GraphEdge>,
    /// Node index of each pad on the net, keyed by its geometry name `footprint:pad`.
    pub pads: BTreeMap<String, usize>,
    /// Finished hole diameter in nanometres for each feasible via on the net, keyed by via UUID.
    pub via_drills_nm: BTreeMap<Uuid, i64>,
    /// Model refusals — parallel-shaped boundaries the analysis will not guess
    /// around. One refusal leaves the net `unsupported`.
    pub refusals: Vec<String>,
    /// Missing facts — unspecified thickness or distances. Unknowns leave the
    /// net's drops `unknown`, never guessed.
    pub reasons: Vec<String>,
}

/// Node identity before contacts merge nodes together.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum NodeKey {
    Pad(String),
    ViaLayer {
        via: Uuid,
        layer: Uuid,
    },
    Point {
        layer: Uuid,
        x: i64,
        y: i64,
    },
    /// One retained island of a zone's fill on one layer; a zone on several layers has
    /// separate islands per layer.
    Zone {
        zone: Uuid,
        layer: Uuid,
        island: usize,
    },
}

/// One interior contact point recorded to split a track: `parameter` is the fraction of a
/// straight track's length, or the angular offset from an arc's start along its sweep.
struct Split {
    parameter: f64,
    node: usize,
}

/// The builder's working state: stable node keys, union-find over node indices,
/// split points per item and the growing reason list.
struct Builder {
    nodes: BTreeMap<NodeKey, usize>,
    parent: Vec<usize>,
    splits: BTreeMap<usize, Vec<Split>>,
    /// Track ends inside pad and via lands, joined by [`Builder::resolve_land_contacts`]
    /// once every track-to-track contact is known.
    land_contacts: Vec<LandContact>,
    /// Whether two straight tracks that overlap only through their width wait for
    /// [`join_width_contacts`]: set for the route measurements, where such a join would
    /// skip the drawn copper between the two contact points on one route.
    defer_width: bool,
    /// Straight track pairs touching only through their width, as item indices, waiting
    /// for [`join_width_contacts`].
    width_contacts: Vec<(usize, usize)>,
    refusals: Vec<String>,
    reasons: Vec<String>,
}

/// One track whose end lies inside a pad or via land, recorded while contacts are found.
struct LandContact {
    /// The land's node: the pad, or the via's node on the track's layer.
    land: usize,
    /// The track's item index, so a track touching several lands of one junction counts once.
    track: usize,
    /// The track's start node, whether or not it lies inside the land.
    start: usize,
    /// The track's end node, whether or not it lies inside the land.
    end: usize,
    /// The track's ends inside the land as (endpoint node, depth inside the land's boundary).
    /// Two entries mean the track lies wholly inside the land.
    ends: Vec<(usize, f64)>,
    /// The land's centre, the middle of its bounds, where a pass-through route joins it.
    centre: (f64, f64),
    /// The track's drawn copper, where a pass-through join is placed.
    copper: PieceCopper,
}

/// The drawn copper of one track touching a land, enough to place a join on it.
#[derive(Clone, Copy)]
struct PieceCopper {
    layer: Uuid,
    from: Point,
    to: Point,
    shape: CopperShape,
}

/// Where along a track's copper a pass-through join can be placed.
#[derive(Clone, Copy)]
enum CopperShape {
    /// A straight track: anywhere along its centreline, by fraction of its length.
    Straight,
    /// An arc: anywhere along its sweep, by angular offset from its start.
    Arc(ArcGeometry),
    /// An arc whose circle is unknown: only at its ends.
    EndsOnly,
}

/// One track of a land group: its endpoint nodes, its ends inside the group's lands at
/// their deepest margin, and its drawn copper.
struct LandPiece {
    start: usize,
    end: usize,
    ends: BTreeMap<usize, f64>,
    copper: PieceCopper,
}

/// One land junction's contacts: each touching track once, and the centres of its lands.
#[derive(Default)]
struct LandGroup {
    pieces: BTreeMap<usize, LandPiece>,
    centres: Vec<(f64, f64)>,
}

/// The point of a track's copper nearest any of `centres`, as (squared distance, parameter
/// along the track, point). The parameter is a fraction of a straight track's length or an
/// arc's angular offset from its start, as [`Split`] records it.
///
/// A straight track projects each centre onto its centreline, clamped to its ends. An arc
/// projects each centre onto its circle by angle, clamped to its sweep; an arc clamped to
/// an end, or one whose circle is unknown, offers that end's drawn point. A centre on the
/// arc's own centre is equally far from every point of the circle: the arc then offers
/// the point of its sweep nearest the circle's leftmost point, at the circle's squared
/// radius, so the caller's tie-break on coordinates picks the same point however the
/// circle is split. The point is
/// computed from the drawn line or circle, not from where the track is split, so tracks
/// drawn along one line or circle find the same point.
fn nearest_to_centre(copper: &PieceCopper, centres: &[(f64, f64)]) -> Option<(f64, f64, (f64, f64))> {
    let (fx, fy) = (copper.from.x_nm as f64, copper.from.y_nm as f64);
    let (tx, ty) = (copper.to.x_nm as f64, copper.to.y_nm as f64);
    let (dx, dy) = (tx - fx, ty - fy);
    let length_squared = dx * dx + dy * dy;
    let squared = |point: (f64, f64), (cx, cy): (f64, f64)| (point.0 - cx).powi(2) + (point.1 - cy).powi(2);
    let mut best: Option<(f64, f64, (f64, f64))> = None;
    for &centre in centres {
        let candidates: Vec<(f64, f64, (f64, f64))> = match copper.shape {
            CopperShape::Straight if length_squared > 0. => {
                let parameter = (((centre.0 - fx) * dx + (centre.1 - fy) * dy) / length_squared).clamp(0., 1.);
                let point = (fx + parameter * dx, fy + parameter * dy);
                vec![(squared(point, centre), parameter, point)]
            }
            CopperShape::Arc(arc) => vec![nearest_on_arc(&arc, (fx, fy), (tx, ty), centre)],
            CopperShape::Straight | CopperShape::EndsOnly => {
                vec![(squared((fx, fy), centre), 0., (fx, fy)), (squared((tx, ty), centre), 1., (tx, ty))]
            }
        };
        for candidate in candidates {
            if best.is_none_or(|known| nearer(candidate, known)) {
                best = Some(candidate);
            }
        }
    }
    best
}

/// Whether candidate `a` beats `b` for [`nearest_to_centre`]: the smaller squared distance,
/// and on equal distance the lower rounded coordinates, the order the pass-through join
/// uses across tracks. Equal candidates keep the earlier one.
fn nearer(a: (f64, f64, (f64, f64)), b: (f64, f64, (f64, f64))) -> bool {
    let key = |point: (f64, f64)| (point.0.round() as i64, point.1.round() as i64);
    a.0.total_cmp(&b.0).then(key(a.2).cmp(&key(b.2))).is_lt()
}

/// How close, in nanometres, a land's centre must be to an arc's centre to count as on it,
/// where every point of the circle is equally far from the land's centre.
const ARC_CENTRE_COINCIDENT_NM: f64 = 1e-6;

/// The point of one arc's sweep nearest `centre`, as (squared distance, angular offset from
/// the arc's start, point); `from` and `to` are the arc's drawn ends.
///
/// The centre projects onto the circle by angle. A projection inside the sweep gives the
/// circle's point there at the radial distance; one outside it gives the drawn end nearer
/// by angle, at offset zero or the full sweep. A centre on the arc's own centre projects
/// to the circle's leftmost point, angle pi, handled likewise, and every candidate then
/// reports the squared radius, so equal distances compare exactly and fall to the
/// caller's tie-break on coordinates.
fn nearest_on_arc(arc: &ArcGeometry, from: (f64, f64), to: (f64, f64), centre: (f64, f64)) -> (f64, f64, (f64, f64)) {
    let (ox, oy) = arc.center();
    let (vx, vy) = (centre.0 - ox, centre.1 - oy);
    let from_centre = vx.hypot(vy);
    let coincident = from_centre <= ARC_CENTRE_COINCIDENT_NM;
    let angle = if coincident { std::f64::consts::PI } else { vy.atan2(vx) };
    let offset = sweep_offset(arc, clamp_to_sweep(arc, angle));
    // A projection outside the sweep is clamped onto an end; an offset just past either end
    // is rounding there. Either takes the drawn end nearer by angle.
    let interior = arc.contains_angle(angle) && offset > 0. && offset < arc.sweep();
    let (offset, point) = if interior {
        (offset, arc.point_at_angle(angle))
    } else if offset.min(std::f64::consts::TAU - offset) <= (offset - arc.sweep()).abs() {
        (0., from)
    } else {
        (arc.sweep(), to)
    };
    let distance = if coincident {
        arc.radius() * arc.radius()
    } else if interior {
        (from_centre - arc.radius()).powi(2)
    } else {
        (point.0 - centre.0).powi(2) + (point.1 - centre.1).powi(2)
    };
    (distance, offset, point)
}

/// The angular offset of `angle` from the arc's start, in its direction of travel, in
/// `[0, TAU)`. An angle inside the sweep gives an offset in `[0, sweep]` up to rounding.
fn sweep_offset(arc: &ArcGeometry, angle: f64) -> f64 {
    match arc.direction() {
        Direction::Clockwise => (angle - arc.start_angle()).rem_euclid(std::f64::consts::TAU),
        Direction::Counterclockwise => (arc.start_angle() - angle).rem_euclid(std::f64::consts::TAU),
    }
}

impl Builder {
    /// The node of a key, allocating on first use.
    fn node(&mut self, key: NodeKey) -> usize {
        if let Some(&index) = self.nodes.get(&key) {
            return index;
        }
        let index = self.parent.len();
        self.parent.push(index);
        self.nodes.insert(key, index);
        index
    }

    /// The node of a via layer contact, allocating on first use; existence marks
    /// the layer as contacted for the barrel edges.
    fn via_layer(&mut self, via: Uuid, layer: Uuid) -> usize {
        self.node(NodeKey::ViaLayer { via, layer })
    }

    /// Union-find root with path compression.
    fn root(&mut self, mut index: usize) -> usize {
        while self.parent[index] != index {
            self.parent[index] = self.parent[self.parent[index]];
            index = self.parent[index];
        }
        index
    }

    /// Join two nodes into one junction.
    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        if a != b {
            self.parent[b] = a;
        }
    }

    fn reason(&mut self, text: &str) {
        if !self.reasons.iter().any(|existing| existing == text) {
            self.reasons.push(text.to_owned());
        }
    }

    /// Record a model refusal; see [`RoutedGraph::refusals`].
    fn refusal(&mut self, text: &str) {
        if !self.refusals.iter().any(|existing| existing == text) {
            self.refusals.push(text.to_owned());
        }
    }

    /// Join every recorded track end inside a pad or via land to that land.
    ///
    /// Without `drawn_inside`, each track joins the land at its deepest end inside it, so
    /// track copper lying wholly inside a land is shorted by the land, as an ideal
    /// conductor would short it.
    ///
    /// With `drawn_inside`, the track copper drawn inside a land stays part of the route.
    /// Contacts are grouped by land junction, so a pad and a via joined to it form one
    /// group, and each track counts once per group with every end it has inside any of the
    /// group's lands: a piece inside both a pad and a via in that pad is one piece, while
    /// two distinct pieces between the same points stay two. A track with only one end
    /// inside is an entry, where copper arrives from outside the land. A piece with both
    /// ends inside links its ends in order through every junction where other copper
    /// splits it, so a track ending on the piece's interior meets the piece there.
    ///
    /// Within each set of linked junctions, a free end is a junction where the copper
    /// inside the land ends: one inner link, or one track arriving from outside and no
    /// inner link. Copper reaches the set from outside where a track arrives, or where
    /// outside copper meets the middle of a piece without ending inside the land. A single
    /// free end joins alone, so a route split into short pieces inside a land measures the
    /// same as one track ending at the free end. When copper reaches the set from outside
    /// and more than one free end remains, the inner copper reaches the land at several
    /// points: every free end joins, so the branches close loops through the land and the
    /// route reads as parallel copper rather than one length. Inner copper with no
    /// outside contact joins at its deepest free end.
    ///
    /// When copper reaches the set from outside and no free end remains, as for a route
    /// passing straight through the land, the land joins at the point of that copper
    /// nearest the land's centre, splitting the track there when no junction lies on it:
    /// along a straight track's centreline, or by angle along an arc's sweep so both
    /// halves stay exact arcs (equal distances go to the lower coordinates). The
    /// point depends on the drawn copper only, so splitting any track inside the land
    /// leaves the measurement unchanged. Inner copper with neither an outside contact nor
    /// a free end, a loop wholly inside the land, joins the deepest track end inside it, or
    /// the deepest junction when there is none. Joins and placed splits are applied after
    /// every group is classified.
    fn resolve_land_contacts(&mut self, drawn_inside: bool) {
        let contacts = std::mem::take(&mut self.land_contacts);
        if !drawn_inside {
            for contact in &contacts {
                if let Some(&(node, _)) = contact.ends.iter().max_by(|left, right| left.1.total_cmp(&right.1)) {
                    self.join(contact.land, node);
                }
            }
            return;
        }
        // Junctions where other copper splits a track, before any land joins: a piece inside a
        // land with such a junction in its middle is tapped from outside there.
        let split_nodes: Vec<usize> = self.splits.values().flatten().map(|split| split.node).collect();
        let tapped: BTreeSet<usize> = split_nodes.into_iter().map(|node| self.root(node)).collect();
        // Per land group, each track once: its endpoints and every end inside any land of
        // the group at its deepest margin.
        let mut by_land: BTreeMap<usize, LandGroup> = BTreeMap::new();
        for contact in &contacts {
            let land = self.root(contact.land);
            let group = by_land.entry(land).or_default();
            if !group.centres.contains(&contact.centre) {
                group.centres.push(contact.centre);
            }
            let piece = group.pieces.entry(contact.track).or_insert_with(|| LandPiece {
                start: contact.start,
                end: contact.end,
                ends: BTreeMap::new(),
                copper: contact.copper,
            });
            for &(node, margin) in &contact.ends {
                let deepest = piece.ends.entry(node).or_insert(margin);
                *deepest = deepest.max(margin);
            }
        }
        // Joins and splits wait until every group is classified, so one group's joins cannot
        // change another group's junctions.
        let mut joins: Vec<(usize, usize)> = Vec::new();
        let mut placed: Vec<(usize, Split)> = Vec::new();
        for (land, group) in by_land {
            // Each junction's depth, the inner links between junctions, how many tracks
            // arrive at each junction from outside the land, and the junctions each track
            // touches inside the land.
            let mut depth: BTreeMap<usize, f64> = BTreeMap::new();
            let mut inner: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            let mut arriving: BTreeMap<usize, usize> = BTreeMap::new();
            let mut touches: Vec<(usize, Vec<usize>)> = Vec::new();
            for (&track, piece) in &group.pieces {
                let mut roots: Vec<usize> = Vec::with_capacity(piece.ends.len());
                for (&node, &margin) in &piece.ends {
                    let root = self.root(node);
                    let deepest = depth.entry(root).or_insert(margin);
                    *deepest = deepest.max(margin);
                    roots.push(root);
                }
                if piece.start == piece.end || !(piece.ends.contains_key(&piece.start) && piece.ends.contains_key(&piece.end)) {
                    for &root in &roots {
                        *arriving.entry(root).or_default() += 1;
                    }
                    touches.push((track, roots));
                    continue;
                }
                // The piece's junctions in order along it: its start, every split where
                // other copper meets it, and its end.
                let mut splits: Vec<(f64, usize)> =
                    self.splits.get(&track).into_iter().flatten().map(|split| (split.parameter, split.node)).collect();
                splits.sort_by(|left, right| left.0.total_cmp(&right.0));
                let chain: Vec<usize> =
                    std::iter::once(piece.start).chain(splits.into_iter().map(|(_, node)| node)).chain(std::iter::once(piece.end)).collect();
                let mut previous: Option<usize> = None;
                let mut roots: Vec<usize> = Vec::with_capacity(chain.len());
                for node in chain {
                    let root = self.root(node);
                    if let Some(before) = previous
                        && before != root
                    {
                        inner.entry(before).or_default().push(root);
                        inner.entry(root).or_default().push(before);
                    }
                    previous = Some(root);
                    roots.push(root);
                }
                touches.push((track, roots));
            }
            let deepest = |candidates: Vec<usize>| {
                candidates
                    .into_iter()
                    .max_by(|left, right| depth.get(left).copied().unwrap_or(0.).total_cmp(&depth.get(right).copied().unwrap_or(0.)))
            };
            // A junction's copper inside the land: inner links plus tracks arriving there.
            let degree = |node: &usize| inner.get(node).map_or(0, Vec::len) + arriving.get(node).copied().unwrap_or(0);
            let mut seen: BTreeSet<usize> = BTreeSet::new();
            for &first in depth.keys() {
                if !seen.insert(first) {
                    continue;
                }
                let mut component = vec![first];
                let mut pending = vec![first];
                while let Some(node) = pending.pop() {
                    for &next in inner.get(&node).into_iter().flatten() {
                        if seen.insert(next) {
                            component.push(next);
                            pending.push(next);
                        }
                    }
                }
                // Free ends are where the copper inside the land ends. Copper reaches the
                // component from outside where a track arrives, or where outside copper
                // crosses the middle of a piece without ending inside the land.
                let free: Vec<usize> = component.iter().copied().filter(|node| degree(node) == 1).collect();
                let reached = component.iter().any(|node| arriving.contains_key(node) || (degree(node) == 2 && tapped.contains(node)));
                if free.len() > 1 && reached {
                    joins.extend(free.into_iter().map(|node| (land, node)));
                } else if free.is_empty() && reached {
                    // Copper passes through the land: join at the point of its copper
                    // nearest the land's centre, which no split of the drawn copper moves.
                    let members: BTreeSet<usize> = component.iter().copied().collect();
                    let mut best: Option<(f64, (i64, i64), usize, f64)> = None;
                    for (track, roots) in &touches {
                        if !roots.iter().any(|root| members.contains(root)) {
                            continue;
                        }
                        let Some(piece) = group.pieces.get(track) else { continue };
                        let Some((distance, parameter, (x, y))) = nearest_to_centre(&piece.copper, &group.centres) else { continue };
                        let key = (x.round() as i64, y.round() as i64);
                        if best.is_none_or(|(known, known_key, _, _)| distance.total_cmp(&known).then(key.cmp(&known_key)).is_lt()) {
                            best = Some((distance, key, *track, parameter));
                        }
                    }
                    let Some((_, (x, y), track, parameter)) = best else { continue };
                    let Some(piece) = group.pieces.get(&track) else { continue };
                    let near = |point: Point| ((point.x_nm - x) as f64).hypot((point.y_nm - y) as f64) <= CENTERLINE_MEET_NM;
                    let node = if near(piece.copper.from) {
                        piece.start
                    } else if near(piece.copper.to) {
                        piece.end
                    } else {
                        let node = self.node(NodeKey::Point { layer: piece.copper.layer, x, y });
                        placed.push((track, Split { parameter, node }));
                        node
                    };
                    joins.push((land, node));
                } else if let Some(node) = deepest(free)
                    .or_else(|| deepest(component.iter().copied().filter(|node| depth.contains_key(node)).collect()))
                    .or_else(|| deepest(component.clone()))
                {
                    joins.push((land, node));
                }
            }
        }
        for (track, split) in placed {
            self.splits.entry(track).or_default().push(split);
        }
        for (land, node) in joins {
            self.join(land, node);
        }
    }
}

/// One copper edge of a net's topology with its geometric length, before any
/// electrical model is applied. Endpoints are raw builder nodes; [`Topology::compact`]
/// turns them into plain indices.
pub(crate) struct CopperEdge {
    pub from: usize,
    pub to: usize,
    pub object: Uuid,
    pub kind: EdgeKind,
    /// Centerline length of a track sub-segment or swept length of a sub-arc; zero
    /// for a barrel, whose height is [`CopperEdge::height_nm`].
    pub length_nm: f64,
    /// Track or arc width; zero for a barrel.
    pub width_nm: i64,
    /// The track's layer, or the barrel's upper contacted layer by copper position.
    pub layer: Uuid,
    /// The barrel's lower contacted layer; `None` for track and arc edges.
    pub barrel_to: Option<Uuid>,
    /// The barrel's stackup distance, `None` when a stratum between the layers has
    /// no thickness. Always `None` for track and arc edges.
    pub height_nm: Option<i64>,
    /// The stretch of `object` the edge covers, at `from` and then at `to`: for a track
    /// sub-segment the fractions of the way from the track's start to its end, for a sub-arc
    /// the swept angles in radians from the arc's start in its own direction, and `[0, 0]`
    /// for a barrel. A path walked through a junction partway along a track uses it to
    /// recover the walked part.
    pub span: [f64; 2],
}

/// One track or arc on the net with its full centerline or swept length.
pub(crate) struct MemberTrack {
    id: Uuid,
    start: Point,
    pub layer: Uuid,
    pub kind: EdgeKind,
    pub length_nm: f64,
}

/// One via on the net with its drill and the copper layers it is contacted on,
/// ordered by stackup position.
pub(crate) struct MemberVia {
    pub id: Uuid,
    pub drill_nm: i64,
    pub contacted: Vec<Uuid>,
}

/// Stackup facts the edge models need: finished copper thickness per layer and
/// the strata walk for barrel distances.
#[derive(Default)]
pub(crate) struct StackupFacts {
    thickness: BTreeMap<Uuid, i64>,
    copper_position: BTreeMap<Uuid, usize>,
    strata: Vec<Option<i64>>,
    stratum_layers: Vec<Option<Uuid>>,
}

impl StackupFacts {
    /// Collect the facts from the project's board setup; a project without a setup
    /// has no thickness and no distances.
    pub(crate) fn collect(project: &crate::Project) -> Self {
        let mut facts = Self::default();
        if let Some(setup) = project.board_setup() {
            for (position, stratum) in setup.stackup().strata.iter().enumerate() {
                match stratum {
                    crate::board::setup::Stratum::Copper { layer, thickness_nm, .. } => {
                        facts.copper_position.insert(*layer, position);
                        if let Some(thickness_nm) = thickness_nm {
                            facts.thickness.insert(*layer, *thickness_nm);
                        }
                        facts.stratum_layers.push(Some(*layer));
                        facts.strata.push(*thickness_nm);
                    }
                    crate::board::setup::Stratum::Dielectric { thickness_nm, .. } => {
                        facts.stratum_layers.push(None);
                        facts.strata.push(*thickness_nm);
                    }
                }
            }
        }
        facts
    }

    /// The finished copper thickness of one layer, when the stackup specifies it.
    pub(crate) fn thickness(&self, layer: Uuid) -> Option<i64> {
        self.thickness.get(&layer).copied()
    }

    /// The stratum index of one copper layer in the stackup, top first.
    pub(crate) fn copper_position(&self, layer: Uuid) -> Option<usize> {
        self.copper_position.get(&layer).copied()
    }

    /// The stackup distance between two copper layers; see [`stackup_distance`].
    pub(crate) fn distance(&self, a: Uuid, b: Uuid) -> Option<i64> {
        stackup_distance(&self.strata, &self.stratum_layers, a, b)
    }
}

/// A compacted graph: node count, edges between plain node indices with their
/// payloads, and each pad's node by geometry name.
pub(crate) type Compacted<T> = (usize, Vec<(usize, usize, T)>, BTreeMap<String, usize>);

/// One net's copper connectivity with geometric lengths: the shared base of the
/// voltage-drop graph and the route-length measurement.
///
/// Tracks are split at their contact points, zero-length intervals are joined,
/// track ends inside pads and vias join those lands (see
/// [`Builder::resolve_land_contacts`]; only [`ZoneCopper::JoinFilled`] shorts track pieces
/// drawn wholly inside a land),
/// and every via contributes one barrel edge per consecutive pair of contacted
/// layers whatever its drill or stackup distance; electrical models decide which
/// edges they can use. Contacts that the model cannot place are refusals.
pub(crate) struct Topology {
    builder: Builder,
    /// Copper edges in member order: tracks and arcs first, then via barrels.
    pub edges: Vec<CopperEdge>,
    /// Every track and arc on the net, in member order, including a capped net's.
    pub tracks: Vec<MemberTrack>,
    /// Every via on the net, in member order. A capped net's vias have no contacts.
    pub vias: Vec<MemberVia>,
    /// The net exceeded [`MAX_NET_COPPER`]: no contacts or edges were built and the
    /// one refusal names the cap.
    pub capped: bool,
    /// Geometry names (`footprint:pad` or object UUID) of the net's items that same-net zone
    /// copper touches, whether or not zones were joined: fill islands, or authored outlines
    /// under [`ZoneCopper::TouchedFillOrOutline`] while no fill is current. Empty under
    /// [`ZoneCopper::Ignore`].
    pub zone_touched: BTreeSet<String>,
    pub stackup: StackupFacts,
}

/// A physical component. A single zone UUID may contribute distinct fill islands.
#[derive(Default, serde::Serialize)]
pub(crate) struct Island {
    source: bool,
    pins: Vec<String>,
    objects: BTreeSet<Uuid>,
    fills: Vec<(Uuid, Uuid, usize)>,
}

impl Topology {
    /// Consume the original junctions only on an unreachable-load refusal. Join
    /// resistive spans as well as contacts, and list the source component first.
    /// Compacted edges alone miss shorted tracks, single-contact vias and fill.
    pub(crate) fn disconnected(mut self, source: &str) -> Vec<Island> {
        for edge in self.edges {
            self.builder.join(edge.from, edge.to);
        }
        let source = self.builder.nodes[&NodeKey::Pad(source.to_owned())];
        let source = self.builder.root(source);
        let mut groups = BTreeMap::<usize, Island>::new();
        for track in self.tracks {
            let node = self.builder.nodes[&NodeKey::Point { layer: track.layer, x: track.start.x_nm, y: track.start.y_nm }];
            groups.entry(self.builder.root(node)).or_default().objects.insert(track.id);
        }
        for via in self.vias {
            if via.contacted.is_empty() {
                let node = self.builder.parent.len();
                self.builder.parent.push(node);
                groups.entry(node).or_default().objects.insert(via.id);
            }
        }
        for (key, node) in std::mem::take(&mut self.builder.nodes) {
            let root = self.builder.root(node);
            match key {
                NodeKey::Pad(name) => groups.entry(root).or_default().pins.push(name),
                NodeKey::ViaLayer { via, .. } => {
                    groups.entry(root).or_default().objects.insert(via);
                }
                NodeKey::Zone { zone, layer, island } => {
                    let group = groups.entry(root).or_default();
                    group.objects.insert(zone);
                    group.fills.push((zone, layer, island));
                }
                NodeKey::Point { .. } => {}
            }
        }
        let source_island = groups.remove(&source).map(|island| Island { source: true, ..island });
        source_island.into_iter().chain(groups.into_values()).collect()
    }

    /// Model refusals found while placing contacts; see [`RoutedGraph::refusals`].
    pub(crate) fn refusals(&self) -> &[String] {
        &self.builder.refusals
    }

    /// Missing facts found while building, such as unfilled zones.
    pub(crate) fn reasons(&self) -> &[String] {
        &self.builder.reasons
    }

    /// Geometry names (`footprint:pad`) of the net's pads, in name order. A pad name
    /// shared by several lands of one footprint is listed once.
    pub(crate) fn pad_names(&self) -> Vec<String> {
        self.raw_pads().into_keys().collect()
    }

    /// Pad nodes by geometry name before compaction.
    fn raw_pads(&self) -> BTreeMap<String, usize> {
        self.builder.nodes.iter().filter_map(|(key, node)| if let NodeKey::Pad(name) = key { Some((name.clone(), *node)) } else { None }).collect()
    }

    /// The layer and position of every track, arc or contact point, by its junction: all points
    /// joined into one junction share its root, which [`Self::junction`] gives for a raw node.
    pub(crate) fn junction_points(&mut self) -> BTreeMap<usize, Vec<(Uuid, Point)>> {
        let points: Vec<(usize, Uuid, Point)> = self
            .builder
            .nodes
            .iter()
            .filter_map(|(key, node)| match key {
                NodeKey::Point { layer, x, y } => Some((*node, *layer, Point { x_nm: *x, y_nm: *y })),
                _ => None,
            })
            .collect();
        let mut junctions: BTreeMap<usize, Vec<(Uuid, Point)>> = BTreeMap::new();
        for (node, layer, point) in points {
            junctions.entry(self.builder.root(node)).or_default().push((layer, point));
        }
        junctions
    }

    /// The junction a raw node belongs to.
    pub(crate) fn junction(&mut self, node: usize) -> usize {
        self.builder.root(node)
    }

    /// Compact the chosen edges and every pad to plain node indices, numbered in
    /// first-use order: edges first, then pads in name order. Edges whose ends share
    /// one junction are dropped. Returns the node count, the edges and the pads.
    pub(crate) fn compact<T>(&mut self, edges: Vec<(usize, usize, T)>) -> Compacted<T> {
        let mut remap: BTreeMap<usize, usize> = BTreeMap::new();
        let mut index = |builder: &mut Builder, node: usize| -> usize {
            let root = builder.root(node);
            let next = remap.len();
            *remap.entry(root).or_insert(next)
        };
        let mut compacted = Vec::with_capacity(edges.len());
        for (from, to, value) in edges {
            let (from, to) = (index(&mut self.builder, from), index(&mut self.builder, to));
            if from != to {
                compacted.push((from, to, value));
            }
        }
        let mut pads = BTreeMap::new();
        for (name, node) in self.raw_pads() {
            pads.insert(name, index(&mut self.builder, node));
        }
        (remap.len(), compacted, pads)
    }
}

/// Build the routed graph of one board net membership.
///
/// `persistent_net` names the net's registry identity for zone matching; a derived
/// target passes `None` and zone-only copper stays unattributed. `rise_k` scales
/// copper resistivity for every edge. Edges on a layer without a finished copper
/// thickness and barrels without a stackup distance are left out with a reason;
/// an infeasible via drill is a refusal.
pub(crate) fn build(
    view: BoardView<'_>,
    membership: usize,
    persistent_net: Option<Uuid>,
    rise_k: f64,
) -> Result<(RoutedGraph, Topology), CommandError> {
    let mut topology = topology(view, membership, persistent_net, ZoneCopper::JoinFilled)?;
    if topology.capped {
        // Pad membership survives the cap — the request's pads are still on the
        // net — so the cap refusal is reported instead of a pad lookup failure.
        return Ok((
            RoutedGraph {
                node_count: topology.builder.parent.len(),
                edges: Vec::new(),
                pads: topology.raw_pads(),
                via_drills_nm: BTreeMap::new(),
                refusals: std::mem::take(&mut topology.builder.refusals),
                reasons: Vec::new(),
            },
            topology,
        ));
    }
    if topology.tracks.iter().any(|track| topology.stackup.thickness(track.layer).is_none()) {
        topology.builder.reason("a layer's finished copper thickness is unspecified");
    }
    let mut drills: BTreeMap<Uuid, i64> = BTreeMap::new();
    for via in &topology.vias {
        if !super::via_drill_is_feasible(via.drill_nm) {
            topology.builder.refusal("a via finished hole diameter must be positive");
            continue;
        }
        drills.insert(via.id, via.drill_nm);
    }
    let mut kept: Vec<(usize, usize, GraphEdge)> = Vec::new();
    for edge in &topology.edges {
        let graph_edge = |pessimistic_ohm: f64, optimistic_ohm: f64| GraphEdge {
            from: 0,
            to: 0,
            pessimistic_ohm,
            optimistic_ohm,
            object: edge.object,
            kind: edge.kind,
            layer: edge.layer,
            barrel_to: edge.barrel_to,
        };
        match edge.kind {
            EdgeKind::Track | EdgeKind::Arc => {
                let Some(thickness_nm) = topology.stackup.thickness(edge.layer) else { continue };
                let resistance = super::track_resistance_ohm(edge.length_nm as i64, edge.width_nm, thickness_nm, rise_k);
                kept.push((edge.from, edge.to, graph_edge(resistance, resistance)));
            }
            EdgeKind::ViaBarrel => {
                // An infeasible drill was refused above, so it never hides behind an
                // unspecified distance.
                let Some(&drill_nm) = drills.get(&edge.object) else { continue };
                let Some(height_nm) = edge.height_nm else {
                    topology.builder.reason("a via barrel's layer distance is unspecified in the stackup");
                    continue;
                };
                let super::Barrel::Range { pessimistic_ohm, optimistic_ohm } = super::via_barrel_bounds_ohm(drill_nm, height_nm, rise_k) else {
                    topology.builder.refusal("a via barrel geometry is unsupported");
                    continue;
                };
                kept.push((edge.from, edge.to, graph_edge(pessimistic_ohm, optimistic_ohm)));
            }
        }
    }
    let (node_count, edges, pads) = topology.compact(kept);
    let edges = edges.into_iter().map(|(from, to, edge)| GraphEdge { from, to, ..edge }).collect();
    let refusals = std::mem::take(&mut topology.builder.refusals);
    let reasons = std::mem::take(&mut topology.builder.reasons);
    Ok((RoutedGraph { node_count, edges, pads, via_drills_nm: drills, refusals, reasons }, topology))
}

/// How [`topology`] treats same-net zone copper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZoneCopper {
    /// Completed fill islands join their contacted copper as ideal nodes, and that copper joins
    /// the net. Without a current fill nothing joins and a reason names the refill: the drop
    /// analysis needs real copper, and an outline would understate resistance.
    JoinFilled,
    /// Zones join nothing; [`Topology::zone_touched`] records the net's copper they touch, so the
    /// route measurement can refuse a length a pour may shorten. The completed fill's island
    /// contacts decide when there is one. While the fill is pending, failed or removed, each
    /// same-net zone's authored outline stands in on its own layers, so copper a pour may reach
    /// is detected before any fill exists, instead of being measured as if the zone were absent.
    /// Retained fill lies inside its outline, so the fallback only errs towards `ambiguous`:
    /// copper touching the outline where the fill left a gap (clearance, thermal relief, a
    /// removed island) counts as touched until a fill shows otherwise, and such a path can
    /// change from `ambiguous` to `measured` after a refill.
    TouchedFillOrOutline,
    /// Zones are ignored: no contacts are looked up and `zone_touched` stays empty. For callers
    /// that only read the routed edges.
    Ignore,
}

/// Build the copper topology of one board net membership.
///
/// `persistent_net` names the net's registry identity for zone matching; `zones` chooses how
/// same-net zones take part (see [`ZoneCopper`]). A net above [`MAX_NET_COPPER`] returns its
/// pads, tracks and vias with no contacts. Outline geometry the kernel refuses is an
/// `Unavailable` error, never a silent "no contact".
pub(crate) fn topology(view: BoardView<'_>, membership: usize, persistent_net: Option<Uuid>, zones: ZoneCopper) -> Result<Topology, CommandError> {
    topology_in(&BoardCopper::prepare(view)?, membership, persistent_net, zones)
}

/// One authored zone with its outline material, or the kernel's refusal of that outline.
type ZoneOutline<'a> = (&'a Zone, Result<Regions, String>);

/// The owned part of a [`BoardCopper`]: the board geometry, the zone fill, the positions of the
/// authored tracks, arcs and vias by identity, each net membership's items and the zone outlines
/// built so far, in [`crate::board::view::BoardView::zones`] order. It borrows nothing, so a
/// resumable check can keep it between steps.
pub(crate) struct PreparedCopper {
    geometry: BoardGeometry,
    fill: Option<std::sync::Arc<crate::board::fill::Fill>>,
    tracks: BTreeMap<Uuid, usize>,
    arcs: BTreeMap<Uuid, usize>,
    vias: BTreeMap<Uuid, usize>,
    by_membership: BTreeMap<usize, Vec<usize>>,
    outlines: Option<Vec<Result<Regions, String>>>,
}

/// Authored copper of one kind by identity: an owned index of positions in the board's slice
/// of that kind, so [`BoardCopper::detach`] keeps it and [`BoardCopper::attach`] reuses it
/// without another pass over the board.
struct ById<'a, T> {
    items: &'a [T],
    index: BTreeMap<Uuid, usize>,
    id: fn(&T) -> Uuid,
}

impl<'a, T> ById<'a, T> {
    /// The position of each item of `items` by its `id`; of two items with one identity, the
    /// later one is kept.
    fn positions(items: &[T], id: fn(&T) -> Uuid) -> BTreeMap<Uuid, usize> {
        items.iter().enumerate().map(|(position, item)| (id(item), position)).collect()
    }

    /// The item with identity `key`, or `None` when there is none. An index applied to a
    /// slice it was not built from finds nothing rather than another item.
    fn get(&self, key: &Uuid) -> Option<&'a T> {
        self.index.get(key).and_then(|&position| self.items.get(position)).filter(|item| (self.id)(*item) == *key)
    }

    /// Whether an item has identity `key`.
    fn contains_key(&self, key: &Uuid) -> bool {
        self.get(key).is_some()
    }
}

/// Board-wide inputs of [`topology`], prepared once and shared by every net a request
/// examines: the board geometry with its routed items, the zone fill, the authored copper by
/// identity and each net membership's items. Building a net's topology from them costs that
/// net's copper, not another pass over the board. Zone outlines are built on first use, once
/// per preparation; the cache makes this type single-threaded.
pub(crate) struct BoardCopper<'a> {
    view: BoardView<'a>,
    geometry: BoardGeometry,
    fill: Option<std::sync::Arc<crate::board::fill::Fill>>,
    tracks: ById<'a, Track>,
    arcs: ById<'a, ArcTrack>,
    vias: ById<'a, Via>,
    /// Indices of the non-mechanical geometry items of each intended net membership, ascending.
    by_membership: BTreeMap<usize, Vec<usize>>,
    /// Every authored zone's outline, built by [`BoardCopper::outlines`] when a net without a
    /// current fill first needs [`ZoneCopper::TouchedFillOrOutline`] contacts.
    outlines: OnceCell<Vec<ZoneOutline<'a>>>,
}

impl<'a> BoardCopper<'a> {
    /// Build the board geometry and indexes once, with the board's current zone fill; refuses
    /// a board whose geometry is invalid.
    pub(crate) fn prepare(view: BoardView<'a>) -> Result<Self, CommandError> {
        Self::prepare_with_workers(view, crate::board::parallel::default_worker_count())
    }

    /// [`Self::prepare`] using at most `workers` native threads.
    pub(crate) fn prepare_with_workers(view: BoardView<'a>, workers: usize) -> Result<Self, CommandError> {
        Self::prepare_with_fill_and_workers(view, view.filled_zones().and_then(Result::ok), workers)
    }

    /// Build the board geometry and indexes once with the given zone `fill` in place of the
    /// board's current one, so a caller holding a captured fill (the design check) measures
    /// against the same copper as its other checks, using at most `workers` native threads.
    /// `None` means no completed fill: zones then take part by their authored outlines. Refuses
    /// a board whose geometry is invalid.
    pub(crate) fn prepare_with_fill_and_workers(
        view: BoardView<'a>,
        fill: Option<std::sync::Arc<crate::board::fill::Fill>>,
        workers: usize,
    ) -> Result<Self, CommandError> {
        #[cfg(test)]
        PREPARED.with(|count| count.set(count.get() + 1));
        let geometry = BoardGeometry::try_with_arcs_with_workers(view, workers).map_err(CommandError::InvalidParams)?;
        let mut by_membership: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, item) in geometry.items.iter().enumerate().filter(|(_, item)| !item.mechanical) {
            for &net in &item.intended_nets {
                by_membership.entry(net).or_default().push(index);
            }
        }
        let tracks = ById::positions(view.tracks(), |track: &Track| track.id);
        let arcs = ById::positions(view.arc_tracks(), |arc: &ArcTrack| arc.id);
        let vias = ById::positions(view.vias(), |via: &Via| via.id);
        Ok(Self::attach(view, PreparedCopper { geometry, fill, tracks, arcs, vias, by_membership, outlines: None }))
    }

    /// Keep the owned part of this preparation, without its borrows of the board, so a
    /// resumable caller can hold it between steps and [`Self::attach`] it again. Zone outlines
    /// already built are kept with it.
    pub(crate) fn detach(self) -> PreparedCopper {
        PreparedCopper {
            geometry: self.geometry,
            fill: self.fill,
            tracks: self.tracks.index,
            arcs: self.arcs.index,
            vias: self.vias.index,
            by_membership: self.by_membership,
            outlines: self.outlines.into_inner().map(|outlines| outlines.into_iter().map(|(_, outline)| outline).collect()),
        }
    }

    /// Rebuild the preparation from its owned part on `view`, which must show the same board
    /// snapshot it was prepared from. Nothing is built again: the board geometry, the indexes
    /// of authored copper by identity and the kept zone outlines are reused, so attaching costs
    /// the board's zone count, not its tracks, arcs and vias.
    pub(crate) fn attach(view: BoardView<'a>, prepared: PreparedCopper) -> Self {
        let PreparedCopper { geometry, fill, tracks, arcs, vias, by_membership, outlines: material } = prepared;
        let outlines = material.map_or_else(OnceCell::new, |material| OnceCell::from(view.zones().iter().zip(material).collect::<Vec<_>>()));
        Self {
            view,
            fill,
            tracks: ById { items: view.tracks(), index: tracks, id: |track: &Track| track.id },
            arcs: ById { items: view.arc_tracks(), index: arcs, id: |arc: &ArcTrack| arc.id },
            vias: ById { items: view.vias(), index: vias, id: |via: &Via| via.id },
            geometry,
            by_membership,
            outlines,
        }
    }

    /// Every authored zone with its outline material, built on the first call. A refused
    /// outline is kept as its error so only a net that owns that zone reports it.
    fn outlines(&self) -> &[ZoneOutline<'a>] {
        self.outlines.get_or_init(|| self.view.zones().iter().map(|zone| (zone, fill::zone_material(zone))).collect())
    }

    /// Indices of the `membership` items that an authored outline of a `net` zone touches on
    /// one of that zone's layers, with the fill's own island-contact predicate. Used in place
    /// of fill contacts while no completed fill is current. Candidates come from the
    /// membership's prepared items, so this costs the net's copper times its zones. A refused
    /// outline or contact test of a `net` zone is an `Unavailable` error.
    fn outline_contacts(&self, membership: usize, net: Uuid) -> Result<BTreeSet<usize>, CommandError> {
        let mut touched = BTreeSet::new();
        let items = self.by_membership.get(&membership).map(Vec::as_slice).unwrap_or_default();
        for (zone, outline) in self.outlines().iter().filter(|(zone, _)| zone.net == net) {
            let outline = outline.as_ref().map_err(|error| CommandError::Unavailable(error.clone()))?;
            for &index in items {
                let item = &self.geometry.items[index];
                if touched.contains(&index) || !item.layers.iter().any(|layer| zone.layers.contains(layer)) {
                    continue;
                }
                if fill::island_contacts_copper(outline, item).map_err(CommandError::Unavailable)? {
                    touched.insert(index);
                }
            }
        }
        Ok(touched)
    }
}

#[cfg(test)]
thread_local! {
    /// Board-wide preparations on this thread, so tests can show a request prepares once.
    pub(crate) static PREPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`topology`] of one net membership from inputs prepared by [`BoardCopper::prepare`].
/// Under [`ZoneCopper::Ignore`] the prepared fill is not read.
pub(crate) fn topology_in(
    copper: &BoardCopper<'_>,
    membership: usize,
    persistent_net: Option<Uuid>,
    zones: ZoneCopper,
) -> Result<Topology, CommandError> {
    let BoardCopper { view, geometry, fill, tracks, arcs, vias, by_membership, outlines: _ } = copper;
    let fill = match zones {
        ZoneCopper::Ignore => None,
        _ => fill.as_ref(),
    };
    let project = view.project();
    let mut builder = Builder {
        nodes: BTreeMap::new(),
        parent: Vec::new(),
        splits: BTreeMap::new(),
        land_contacts: Vec::new(),
        defer_width: zones != ZoneCopper::JoinFilled,
        width_contacts: Vec::new(),
        refusals: Vec::new(),
        reasons: Vec::new(),
    };
    let identity = |name: &str| name.parse::<Uuid>().map_err(|_| CommandError::InvalidParams("copper identity".into()));

    // The net's copper: items carrying the membership directly, plus every item a
    // same-net zone island touches, which the fill's contact lists name by index.
    let mut zone_joins: Vec<(&ZoneFill, usize, Vec<usize>)> = Vec::new();
    let mut zone_contacted: BTreeSet<usize> = BTreeSet::new();
    if let Some(fill) = fill {
        for zone in &fill.zones {
            if persistent_net != Some(zone.net) {
                continue;
            }
            for (island, record) in zone.islands.iter().enumerate() {
                zone_contacted.extend(record.contacts.iter().copied());
                zone_joins.push((zone, island, record.contacts.clone()));
            }
        }
    } else if let Some(net) = persistent_net {
        match zones {
            // Authored zones whose copper is not filled cannot join anything: name the
            // refill instead of reporting the net's pads as unreachable.
            ZoneCopper::JoinFilled => {
                if view.zones().iter().any(|zone| zone.net == net) {
                    builder.reason("the net's zones are not filled; refill zones to include their copper");
                }
            }
            ZoneCopper::TouchedFillOrOutline => zone_contacted.extend(copper.outline_contacts(membership, net)?),
            ZoneCopper::Ignore => {}
        }
    }
    let zone_touched: BTreeSet<String> = zone_contacted.iter().filter_map(|&index| geometry.items.get(index)).map(|item| item.name.clone()).collect();
    if zones != ZoneCopper::JoinFilled {
        zone_joins.clear();
        zone_contacted.clear();
    }
    let mut member_items: Vec<usize> = by_membership.get(&membership).cloned().unwrap_or_default();
    member_items.extend(zone_contacted.iter().copied().filter(|&index| geometry.items.get(index).is_some_and(|item| !item.mechanical)));
    member_items.sort_unstable();
    member_items.dedup();

    // Member tracks and vias with their own lengths and drills; these need no
    // contacts, so a capped net still reports them.
    let mut member_tracks: Vec<MemberTrack> = Vec::new();
    let mut member_vias: Vec<MemberVia> = Vec::new();
    for &index in &member_items {
        let item = &geometry.items[index];
        match item.kind {
            ObjectKind::Track => {
                let id = identity(&item.name)?;
                if let Some(track) = tracks.get(&id) {
                    let length_nm = track_length_nm(track);
                    member_tracks.push(MemberTrack { id, start: track.start, layer: track.layer, kind: EdgeKind::Track, length_nm });
                } else if let Some(arc) = arcs.get(&id) {
                    let length_nm = item.contour.arc_geometry().map_or(0., |geometry| geometry.radius() * geometry.sweep());
                    member_tracks.push(MemberTrack { id, start: arc.start, layer: arc.layer, kind: EdgeKind::Arc, length_nm });
                }
            }
            ObjectKind::Via => {
                let id = identity(&item.name)?;
                if let Some(via) = vias.get(&id) {
                    member_vias.push(MemberVia { id, drill_nm: via.drill_nm, contacted: Vec::new() });
                }
            }
            _ => {}
        }
    }
    let stackup = StackupFacts::collect(project);

    if member_items.len() > MAX_NET_COPPER {
        let mut builder = Builder {
            nodes: BTreeMap::new(),
            parent: Vec::new(),
            splits: BTreeMap::new(),
            land_contacts: Vec::new(),
            defer_width: false,
            width_contacts: Vec::new(),
            refusals: Vec::new(),
            reasons: Vec::new(),
        };
        for &index in &member_items {
            let item = &geometry.items[index];
            if item.kind == ObjectKind::Pad {
                builder.node(NodeKey::Pad(item.name.clone()));
            }
        }
        builder.refusal(&format!("the net has more than {MAX_NET_COPPER} copper objects for this analysis"));
        return Ok(Topology { builder, edges: Vec::new(), tracks: member_tracks, vias: member_vias, capped: true, zone_touched, stackup });
    }

    // Allocate pad and splittable-endpoint nodes up front; via layer nodes are
    // allocated lazily by contacts so their existence marks a contacted layer.
    for &index in &member_items {
        let item = &geometry.items[index];
        match item.kind {
            ObjectKind::Pad => {
                builder.node(NodeKey::Pad(item.name.clone()));
            }
            ObjectKind::Track => {
                let id = identity(&item.name)?;
                let (start, end, layer) = match (tracks.get(&id), arcs.get(&id)) {
                    (Some(track), _) => (track.start, track.end, track.layer),
                    (_, Some(arc)) => (arc.start, arc.end, arc.layer),
                    _ => return Err(CommandError::InvalidParams("unknown copper identity".into())),
                };
                for point in [start, end] {
                    builder.node(NodeKey::Point { layer, x: point.x_nm, y: point.y_nm });
                }
            }
            _ => {}
        }
    }

    // Contacts: every same-net item pair whose contours overlap on a shared layer.
    // The axis-aligned bounds prefilter keeps the quadratic walk cheap for the
    // far-apart pairs; the capsule test decides the rest.
    let bounds: Vec<[f64; 4]> = member_items.iter().map(|&index| geometry.items[index].contour.bounds()).collect();
    for outer in 0..member_items.len() {
        for inner in outer + 1..member_items.len() {
            let (a, b) = (member_items[outer], member_items[inner]);
            let (left, right) = (&geometry.items[a], &geometry.items[b]);
            let shared = left.layers.iter().filter(|layer| right.layers.contains(layer)).count();
            if shared == 0 {
                continue;
            }
            let (outer_bounds, inner_bounds) = (bounds[outer], bounds[inner]);
            if outer_bounds[2] < inner_bounds[0]
                || inner_bounds[2] < outer_bounds[0]
                || outer_bounds[3] < inner_bounds[1]
                || inner_bounds[3] < outer_bounds[1]
            {
                continue;
            }
            if !left.contour.overlaps(&right.contour) {
                continue;
            }
            join_pair(&mut builder, geometry, a, b, tracks, arcs)?;
        }
    }
    join_width_contacts(&mut builder, geometry, tracks, arcs)?;
    // The drop model treats a land as an ideal conductor that shorts copper drawn inside
    // it; the route measurements count that copper as drawn track length.
    builder.resolve_land_contacts(zones != ZoneCopper::JoinFilled);

    // Zone islands join their contacted copper at zero resistance. A contacted
    // track with no endpoint inside the island crosses it, which the ideal-node
    // model cannot place, so it becomes a named reason.
    let mut retained: Vec<(Uuid, Uuid, &Regions, usize)> = Vec::new();
    for (zone, island, contacts) in zone_joins {
        let zone_node = builder.node(NodeKey::Zone { zone: zone.id, layer: zone.layer, island });
        let Some(record) = zone.islands.get(island) else { continue };
        // Match fill::join_contacts for direct overlaps on this net. Its final physical
        // roots also include resistive routes, so using those roots here would short them.
        for &(id, layer, region, node) in &retained {
            if layer == zone.layer && id != zone.id {
                let overlap = region
                    .boolean(&record.region, Operation::Intersection)
                    .map_err(|err| CommandError::Unavailable(format!("Join zones {id} and {}: {err}", zone.id)))?;
                if !overlap.is_empty() {
                    builder.join(node, zone_node);
                }
            }
        }
        retained.push((zone.id, zone.layer, &record.region, zone_node));
        for contact in contacts {
            let item = &geometry.items[contact];
            match item.kind {
                ObjectKind::Pad => {
                    let pad = builder.node(NodeKey::Pad(item.name.clone()));
                    builder.join(pad, zone_node);
                }
                ObjectKind::Via => {
                    let via = identity(&item.name)?;
                    let layer = builder.via_layer(via, zone.layer);
                    builder.join(layer, zone_node);
                }
                ObjectKind::Track => {
                    let id = identity(&item.name)?;
                    let (start, end, layer) = match (tracks.get(&id), arcs.get(&id)) {
                        (Some(track), _) => (track.start, track.end, track.layer),
                        (_, Some(arc)) => (arc.start, arc.end, arc.layer),
                        _ => continue,
                    };
                    let inside = |point: Point| record.region.contains([point.x_nm, point.y_nm]).ok().flatten() == Some(true);
                    let start_inside = inside(start);
                    let end_inside = inside(end);
                    if !start_inside && !end_inside {
                        builder.refusal("a track crosses a filled zone without an endpoint inside it");
                        continue;
                    }
                    for (point, is_inside) in [(start, start_inside), (end, end_inside)] {
                        if is_inside {
                            let endpoint = builder.node(NodeKey::Point { layer, x: point.x_nm, y: point.y_nm });
                            builder.join(endpoint, zone_node);
                        }
                    }
                }
                ObjectKind::Other => {}
            }
        }
    }

    // Straight and arc edges at their own lengths, split at contact points.
    let mut edges: Vec<CopperEdge> = Vec::new();
    for &index in &member_items {
        let item = &geometry.items[index];
        if item.kind != ObjectKind::Track {
            continue;
        }
        let id = identity(&item.name)?;
        let layer = item.layers[0];
        let edge = |from: usize, to: usize, kind: EdgeKind, length_nm: f64, width_nm: i64, span: [f64; 2]| CopperEdge {
            from,
            to,
            object: id,
            kind,
            length_nm,
            width_nm,
            layer,
            barrel_to: None,
            height_nm: None,
            span,
        };
        if let Some(track) = tracks.get(&id) {
            let mut points: Vec<(f64, i64, i64, usize)> = Vec::new();
            let start_node = builder.nodes[&NodeKey::Point { layer, x: track.start.x_nm, y: track.start.y_nm }];
            let end_node = builder.nodes[&NodeKey::Point { layer, x: track.end.x_nm, y: track.end.y_nm }];
            points.push((0., track.start.x_nm, track.start.y_nm, start_node));
            if let Some(splits) = builder.splits.get(&index) {
                for split in splits {
                    let x = track.start.x_nm + (split.parameter * (track.end.x_nm - track.start.x_nm) as f64).round() as i64;
                    let y = track.start.y_nm + (split.parameter * (track.end.y_nm - track.start.y_nm) as f64).round() as i64;
                    points.push((split.parameter, x, y, split.node));
                }
            }
            points.push((1., track.end.x_nm, track.end.y_nm, end_node));
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            for pair in points.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                let dx = b.1 - a.1;
                let dy = b.2 - a.2;
                let length_nm = ((i128::from(dx).pow(2) + i128::from(dy).pow(2)) as f64).sqrt();
                if length_nm == 0. {
                    // Two contacts can meet a wide trunk from opposite sides at the same
                    // position: the interval between them has no length, but the trunk's
                    // own copper joins them. Join the nodes so the trunk stays one path.
                    builder.join(a.3, b.3);
                    continue;
                }
                edges.push(edge(a.3, b.3, EdgeKind::Track, length_nm, track.width_nm, [a.0, b.0]));
            }
        } else if let Some(arc) = arcs.get(&id) {
            let Some(arc_geometry) = item.contour.arc_geometry() else { continue };
            // Sub-arcs between the endpoints and any junction splits, each at its
            // true swept length; coincident splits join like the trunk rule.
            let radius = arc_geometry.radius();
            let sweep = arc_geometry.sweep();
            let start_node = builder.nodes[&NodeKey::Point { layer, x: arc.start.x_nm, y: arc.start.y_nm }];
            let end_node = builder.nodes[&NodeKey::Point { layer, x: arc.end.x_nm, y: arc.end.y_nm }];
            let mut points: Vec<(f64, usize)> = vec![(0., start_node)];
            if let Some(splits) = builder.splits.get(&index) {
                for split in splits {
                    points.push((split.parameter, split.node));
                }
            }
            points.push((sweep, end_node));
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            for pair in points.windows(2) {
                let span = pair[1].0 - pair[0].0;
                if span <= 0. {
                    builder.join(pair[0].1, pair[1].1);
                    continue;
                }
                edges.push(edge(pair[0].1, pair[1].1, EdgeKind::Arc, radius * span, arc.width_nm, [pair[0].0, pair[1].0]));
            }
        }
    }

    // Via barrel edges between consecutive contacted layers, ordered by copper
    // position. The contacted layer nodes are collected in one pass over the key map.
    let mut via_layers: BTreeMap<Uuid, Vec<(usize, Uuid)>> = BTreeMap::new();
    for (key, node) in &builder.nodes {
        if let NodeKey::ViaLayer { via, layer } = key {
            via_layers.entry(*via).or_default().push((*node, *layer));
        }
    }
    for via in &mut member_vias {
        let Some(contacted) = via_layers.get_mut(&via.id) else { continue };
        contacted.sort_by_key(|(_, layer)| stackup.copper_position.get(layer).copied().unwrap_or(usize::MAX));
        via.contacted = contacted.iter().map(|(_, layer)| *layer).collect();
        for pair in contacted.windows(2) {
            let ((node_a, layer_a), (node_b, layer_b)) = (pair[0], pair[1]);
            edges.push(CopperEdge {
                from: node_a,
                to: node_b,
                object: via.id,
                kind: EdgeKind::ViaBarrel,
                length_nm: 0.,
                width_nm: 0,
                layer: layer_a,
                barrel_to: Some(layer_b),
                height_nm: stackup.distance(layer_a, layer_b),
                span: [0., 0.],
            });
        }
    }
    Ok(Topology { builder, edges, tracks: member_tracks, vias: member_vias, capped: false, zone_touched, stackup })
}

/// Join the pairs of tracks and arcs that touch only through their width, for the route
/// measurements, but only those not yet connected some other way. Two pieces of one route
/// whose copper overlaps across a short leg, corner cut or jog are already connected along
/// the route's centreline: joining them as well would turn the copper between the two
/// contact points into a loop the measurement drops, so the route would measure short. A
/// track whose end only overlaps another track's side, with nothing else linking them,
/// still joins there as before.
///
/// "Connected" counts the joins made so far, each track's own copper from end to end, each
/// via's layers and each land with the track ends recorded inside it. Pairs are taken in
/// the order they were found, and each join made counts for the pairs after it.
///
/// # Errors
///
/// Fails like [`join_pair`] when a track's identity is unknown.
fn join_width_contacts(
    builder: &mut Builder,
    geometry: &BoardGeometry,
    tracks: &ById<'_, Track>,
    arcs: &ById<'_, ArcTrack>,
) -> Result<(), CommandError> {
    let pending = std::mem::take(&mut builder.width_contacts);
    if pending.is_empty() {
        return Ok(());
    }
    let mut reach: Vec<usize> = (0..builder.parent.len()).map(|node| builder.root(node)).collect();
    fn find(reach: &mut [usize], mut node: usize) -> usize {
        while reach[node] != node {
            reach[node] = reach[reach[node]];
            node = reach[node];
        }
        node
    }
    fn union(reach: &mut [usize], a: usize, b: usize) {
        let (a, b) = (find(reach, a), find(reach, b));
        if a != b {
            reach[b] = a;
        }
    }
    // The start node of a straight track or arc: every member's ends were allocated up front.
    let start_node = |builder: &Builder, index: usize| -> Option<usize> {
        let id = geometry.items[index].name.parse::<Uuid>().ok()?;
        let (layer, start) = match (tracks.get(&id), arcs.get(&id)) {
            (Some(track), _) => (track.layer, track.start),
            (_, Some(arc)) => (arc.layer, arc.start),
            _ => return None,
        };
        builder.nodes.get(&NodeKey::Point { layer, x: start.x_nm, y: start.y_nm }).copied()
    };
    // Each track or arc's own copper joins its ends and every split on it.
    let mut own: Vec<(usize, usize)> = Vec::new();
    for (index, item) in geometry.items.iter().enumerate().filter(|(_, item)| item.kind == ObjectKind::Track) {
        let Ok(id) = item.name.parse::<Uuid>() else { continue };
        let (layer, start, end) = match (tracks.get(&id), arcs.get(&id)) {
            (Some(track), _) => (track.layer, track.start, track.end),
            (_, Some(arc)) => (arc.layer, arc.start, arc.end),
            _ => continue,
        };
        let (Some(&first), Some(&last)) = (
            builder.nodes.get(&NodeKey::Point { layer, x: start.x_nm, y: start.y_nm }),
            builder.nodes.get(&NodeKey::Point { layer, x: end.x_nm, y: end.y_nm }),
        ) else {
            continue;
        };
        own.push((first, last));
        own.extend(builder.splits.get(&index).into_iter().flatten().map(|split| (first, split.node)));
    }
    let mut via_layers: BTreeMap<Uuid, usize> = BTreeMap::new();
    for (key, &node) in &builder.nodes {
        if let NodeKey::ViaLayer { via, .. } = key {
            match via_layers.get(via) {
                Some(&first) => own.push((first, node)),
                None => {
                    via_layers.insert(*via, node);
                }
            }
        }
    }
    own.extend(builder.land_contacts.iter().flat_map(|contact| contact.ends.iter().map(|&(node, _)| (contact.land, node))));
    for (a, b) in own {
        union(&mut reach, a, b);
    }
    builder.defer_width = false;
    for (a, b) in pending {
        let (Some(first), Some(second)) = (start_node(builder, a), start_node(builder, b)) else { continue };
        if find(&mut reach, first) == find(&mut reach, second) {
            continue;
        }
        // `reach` holds only centreline, own-copper, via and land connections: two width-only
        // contacts between the same pieces both join, so competing routes stay visible.
        join_pair(builder, geometry, a, b, tracks, arcs)?;
    }
    builder.defer_width = true;
    Ok(())
}

/// The centerline length of one straight track, in nanometres.
pub(crate) fn track_length_nm(track: &Track) -> f64 {
    let (dx, dy) = (track.end.x_nm - track.start.x_nm, track.end.y_nm - track.start.y_nm);
    ((i128::from(dx).pow(2) + i128::from(dy).pow(2)) as f64).sqrt()
}

/// How far a core endpoint may sit from an arc's core while still counting as a
/// centerline meet. Authored integer coordinates land within a few nanometres of
/// the exact circle; genuine width-only overlaps sit further out.
const CENTERLINE_MEET_NM: f64 = 25.;

/// The closest pair of points on two core segments, as float coordinates: the
/// intersection when the centerlines meet, otherwise each segment's nearest
/// point, with the distance between them.
fn core_pair(a: (Point, Point), b: (Point, Point)) -> ((f64, f64), (f64, f64), f64) {
    let project = |point: Point, (start, end): (Point, Point)| -> (f64, f64) {
        let (dx, dy) = (end.x_nm - start.x_nm, end.y_nm - start.y_nm);
        let length_squared = (i128::from(dx).pow(2) + i128::from(dy).pow(2)) as f64;
        let along = if length_squared == 0. {
            0.
        } else {
            (((point.x_nm - start.x_nm) as f64 * dx as f64 + (point.y_nm - start.y_nm) as f64 * dy as f64) / length_squared).clamp(0., 1.)
        };
        (start.x_nm as f64 + along * dx as f64, start.y_nm as f64 + along * dy as f64)
    };
    // Centerline intersection: crossing, touching and collinear overlaps meet.
    let (ax, ay) = (a.0.x_nm as f64, a.0.y_nm as f64);
    let (bx, by) = (a.1.x_nm as f64, a.1.y_nm as f64);
    let (cx, cy) = (b.0.x_nm as f64, b.0.y_nm as f64);
    let (dx, dy) = (b.1.x_nm as f64, b.1.y_nm as f64);
    let (rx, ry) = (bx - ax, by - ay);
    let (sx, sy) = (dx - cx, dy - cy);
    let denominator = rx * sy - ry * sx;
    if denominator.abs() > 0. {
        let t = ((cx - ax) * sy - (cy - ay) * sx) / denominator;
        let u = ((cx - ax) * ry - (cy - ay) * rx) / denominator;
        if (0. ..=1.).contains(&t) && (0. ..=1.).contains(&u) {
            let meet = (ax + t * rx, ay + t * ry);
            return (meet, meet, 0.);
        }
    }
    // Otherwise the closest of the endpoint projections decides.
    let float = |point: Point| (point.x_nm as f64, point.y_nm as f64);
    [(float(a.0), project(a.0, b)), (float(a.1), project(a.1, b)), (project(b.0, a), float(b.0)), (project(b.1, a), float(b.1))]
        .into_iter()
        .map(|(on_a, on_b)| (on_a, on_b, (on_a.0 - on_b.0).hypot(on_a.1 - on_b.1)))
        .min_by(|left, right| left.2.total_cmp(&right.2))
        .unwrap_or(((ax, ay), (cx, cy), f64::INFINITY))
}

/// The junction of one overlapping pair on each item's own core, with the gap
/// between the two cores.
///
/// Straight pairs use the closest core-segment pair: the exact intersection when
/// the centerlines meet, and each segment's own nearest point for a width-only
/// overlap — the DRC display helper's boundary shift is never consulted. A pair
/// involving an arc projects the other item's core witnesses onto the arc by
/// angle, clamped to the sweep: the arc's junction is that projection and the
/// other item's is its own witness, with the witness gap between them.
fn junction(
    left: &crate::board::clearance::Object,
    right: &crate::board::clearance::Object,
    tracks: &ById<'_, Track>,
    arcs: &ById<'_, ArcTrack>,
) -> ((Point, Point), f64, bool) {
    let (left_arc, right_arc) = (left.contour.arc_geometry(), right.contour.arc_geometry());
    if left_arc.is_none() && right_arc.is_none() {
        let straight = |item: &crate::board::clearance::Object| -> Option<(Point, Point)> {
            let id = item.name.parse::<Uuid>().ok()?;
            tracks.get(&id).map(|track| (track.start, track.end))
        };
        if let (Some(a), Some(b)) = (straight(left), straight(right)) {
            let ((ax, ay), (bx, by), gap) = core_pair(a, b);
            let to_point = |(x, y): (f64, f64)| Point { x_nm: x.round() as i64, y_nm: y.round() as i64 };
            return ((to_point((ax, ay)), to_point((bx, by))), gap, false);
        }
        // Lands and other contours fall back to the shared display point; pads
        // and vias join at their own nodes regardless of the contact position.
        let shared = left.contour.gap_midpoint(&right.contour);
        return ((shared, shared), 0., false);
    }
    let Some(arc) = left_arc.or(right_arc) else {
        // Unreachable: the straight pair returned before this arm.
        let shared = left.contour.gap_midpoint(&right.contour);
        return ((shared, shared), 0., false);
    };
    let other = if left_arc.is_some() { right } else { left };
    let (cx, cy) = arc.center();
    // Two same-net arcs can share an endpoint and cross again inside both sweeps:
    // that second junction makes the span between them parallel copper the tree
    // must refuse. Arcs overlapping along one circle are refused in `join_pair`.
    if other.contour.arc_geometry().is_some_and(|other_arc| arcs_form_loop(arc, other_arc)) {
        let shared = left.contour.gap_midpoint(&right.contour);
        return ((shared, shared), 0., true);
    }
    let identity = other.name.parse::<Uuid>().ok();
    let witnesses: Vec<(f64, f64)> = match other.kind {
        ObjectKind::Track => match identity.map(|id| (tracks.get(&id), arcs.get(&id))) {
            Some((Some(track), _)) => {
                let mut points = vec![(track.start.x_nm as f64, track.start.y_nm as f64), (track.end.x_nm as f64, track.end.y_nm as f64)];
                // A straight centerline crossing the arc meets it exactly at the
                // line-circle intersections. Two distinct hits inside the sweep form
                // a loop with the arc between them — parallel copper the tree must
                // refuse rather than estimate through one junction.
                let (sx, sy) = (track.start.x_nm as f64 - cx, track.start.y_nm as f64 - cy);
                let (dx, dy) = (track.end.x_nm as f64 - track.start.x_nm as f64, track.end.y_nm as f64 - track.start.y_nm as f64);
                let (a, b, c) = (dx * dx + dy * dy, 2. * (sx * dx + sy * dy), sx * sx + sy * sy - arc.radius() * arc.radius());
                let discriminant = b * b - 4. * a * c;
                let mut crossings: Vec<(f64, f64)> = Vec::new();
                if a > 0. && discriminant >= 0. {
                    for root in [(-b - discriminant.sqrt()) / (2. * a), (-b + discriminant.sqrt()) / (2. * a)] {
                        if (0. ..=1.).contains(&root) {
                            let (px, py) = (cx + sx + root * dx, cy + sy + root * dy);
                            let angle = (py - cy).atan2(px - cx);
                            if arc.contains_angle(angle) {
                                crossings.push((px, py));
                            }
                        }
                    }
                }
                if crossings.len() == 2 && (crossings[0].0 - crossings[1].0).hypot(crossings[0].1 - crossings[1].1) > CENTERLINE_MEET_NM {
                    let shared = left.contour.gap_midpoint(&right.contour);
                    return ((shared, shared), 0., true);
                }
                points.extend(crossings);
                points
            }
            Some((_, Some(arc_track))) => {
                vec![(arc_track.start.x_nm as f64, arc_track.start.y_nm as f64), (arc_track.end.x_nm as f64, arc_track.end.y_nm as f64)]
            }
            _ => vec![(other.at.x_nm as f64, other.at.y_nm as f64)],
        },
        _ => vec![(other.at.x_nm as f64, other.at.y_nm as f64)],
    };
    /// One candidate junction: the gap from the witness to its projection.
    struct Witness {
        gap: f64,
        projected: (f64, f64),
        point: (f64, f64),
    }
    let mut best: Option<Witness> = None;
    for (wx, wy) in witnesses {
        let angle = (wy - cy).atan2(wx - cx);
        let clamped = clamp_to_sweep(arc, angle);
        let projected = arc.point_at_angle(clamped);
        let gap = (projected.0 - wx).hypot(projected.1 - wy);
        if best.as_ref().is_none_or(|best| gap < best.gap) {
            best = Some(Witness { gap, projected, point: (wx, wy) });
        }
    }
    // Ends that meet decide first: near a smooth joint the circles cross at a poorly
    // defined point. Otherwise two arcs may still meet away from the other arc's ends.
    if best.as_ref().is_some_and(|best| best.gap > CENTERLINE_MEET_NM)
        && let Some((px, py)) = other.contour.arc_geometry().and_then(|other_arc| arcs_meet(arc, other_arc))
    {
        let meet = Point { x_nm: px.round() as i64, y_nm: py.round() as i64 };
        return ((meet, meet), 0., false);
    }
    let Witness { gap, projected, point } = best.unwrap_or(Witness { gap: 0., projected: (cx, cy), point: (cx, cy) });
    let ((px, py), (wx, wy)) = (projected, point);
    let arc_point = Point { x_nm: px.round() as i64, y_nm: py.round() as i64 };
    let witness = Point { x_nm: wx.round() as i64, y_nm: wy.round() as i64 };
    if left_arc.is_some() { ((arc_point, witness), gap, false) } else { ((witness, arc_point), gap, false) }
}

/// Whether `point` lies on the arc within [`CENTERLINE_MEET_NM`].
fn on_arc(arc: &ArcGeometry, (px, py): (f64, f64)) -> bool {
    let (cx, cy) = arc.center();
    ((px - cx).hypot(py - cy) - arc.radius()).abs() <= CENTERLINE_MEET_NM && arc.contains_angle((py - cy).atan2(px - cx))
}

/// The points inside both sweeps where the circles of two arcs cross.
fn arc_crossings(first: &ArcGeometry, second: &ArcGeometry) -> Vec<(f64, f64)> {
    let ((cx, cy), (ox, oy)) = (first.center(), second.center());
    let (dx, dy) = (ox - cx, oy - cy);
    let distance = dx.hypot(dy);
    let (r1, r2) = (first.radius(), second.radius());
    if distance <= 0. || (r1 - r2).abs() >= distance || distance >= r1 + r2 {
        return Vec::new();
    }
    let along = (distance * distance - r2 * r2 + r1 * r1) / (2. * distance);
    let height = (r1 * r1 - along * along).max(0.).sqrt();
    let (ux, uy) = (dx / distance, dy / distance);
    [1., -1.]
        .map(|sign| (cx + along * ux - sign * height * uy, cy + along * uy + sign * height * ux))
        .into_iter()
        .filter(|&(px, py)| first.contains_angle((py - cy).atan2(px - cx)) && second.contains_angle((py - oy).atan2(px - ox)))
        .collect()
}

/// Whether two arcs meet at two separate places, which makes the copper between them parallel: they
/// cross twice, or an end of one lies on the other and they meet again elsewhere. Where they join
/// smoothly the circles can also cross some way from the shared end, but the arcs stay within
/// [`CENTERLINE_MEET_NM`] of each other in between, so that is one place.
fn arcs_form_loop(first: &ArcGeometry, second: &ArcGeometry) -> bool {
    let apart = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) > CENTERLINE_MEET_NM;
    let mut contacts = arc_crossings(first, second);
    if let [a, b] = contacts[..]
        && apart(a, b)
    {
        return true;
    }
    for (arc, other) in [(first, second), (second, first)] {
        let ends = [arc.start_point(), arc.end_point()].map(|end| (end.x_nm as f64, end.y_nm as f64));
        contacts.extend(ends.into_iter().filter(|&end| on_arc(other, end)));
    }
    let (cx, cy) = first.center();
    let sign = if first.direction() == Direction::Clockwise { 1. } else { -1. };
    // How far along the first arc a contact lies, as an angle from its start. One a rounding before
    // the start would otherwise come out as nearly a whole turn.
    let turned = |(px, py): (f64, f64)| {
        let turned = (sign * ((py - cy).atan2(px - cx) - first.start_angle())).rem_euclid(std::f64::consts::TAU);
        if turned > (first.sweep() + std::f64::consts::TAU) / 2. { 0. } else { turned.min(first.sweep()) }
    };
    let (ox, oy) = second.center();
    contacts.iter().enumerate().any(|(index, &a)| {
        contacts[index + 1..].iter().any(|&b| {
            let (px, py) = first.point_at_angle(first.start_angle() + sign * (turned(a) + turned(b)) / 2.);
            apart(a, b) && ((px - ox).hypot(py - oy) - second.radius()).abs() > CENTERLINE_MEET_NM
        })
    })
}

/// Where the centrelines of two arcs meet: an end of `first` on `second`'s side, a crossing, or
/// a point where they touch without crossing. `None` when they only come near each other. Two
/// separate crossings are refused by [`junction`] before this is asked.
fn arcs_meet(first: &ArcGeometry, second: &ArcGeometry) -> Option<(f64, f64)> {
    let ends = [first.start_point(), first.end_point()].map(|end| (end.x_nm as f64, end.y_nm as f64));
    if let Some(end) = ends.into_iter().find(|&end| on_arc(second, end)) {
        return Some(end);
    }
    let ((ax, ay), (bx, by)) = (first.center(), second.center());
    let (dx, dy) = (bx - ax, by - ay);
    let distance = dx.hypot(dy);
    if distance == 0. {
        return None;
    }
    let (r1, r2) = (first.radius(), second.radius());
    let (ux, uy) = (dx / distance, dy / distance);
    // How far apart the circles are, side by side or one inside the other; negative where they cross.
    let (beside, inside) = (distance - (r1 + r2), (r1 - r2).abs() - distance);
    let apart = beside.max(inside);
    if apart > CENTERLINE_MEET_NM {
        return None;
    }
    if apart > 0. {
        // They just fail to touch: halfway between the two nearest points, on the line of centers.
        let along = if beside > 0. {
            r1 + beside / 2.
        } else if r1 > r2 {
            (r1 + distance + r2) / 2.
        } else {
            (distance - r2 - r1) / 2.
        };
        return Some((ax + along * ux, ay + along * uy)).filter(|&point| on_arc(first, point) && on_arc(second, point));
    }
    let along = (distance * distance - r2 * r2 + r1 * r1) / (2. * distance);
    let height = (r1 * r1 - along * along).max(0.).sqrt();
    [height, -height]
        .into_iter()
        .map(|height| (ax + along * ux - height * uy, ay + along * uy + height * ux))
        .find(|&point| on_arc(first, point) && on_arc(second, point))
}

/// Clamp an angle into the arc's swept range, keeping the nearer end.
fn clamp_to_sweep(arc: &ArcGeometry, angle: f64) -> f64 {
    if arc.contains_angle(angle) {
        return angle;
    }
    let start = arc.start_angle();
    let end = match arc.direction() {
        Direction::Clockwise => start + arc.sweep(),
        Direction::Counterclockwise => start - arc.sweep(),
    };
    let shortest = |a: f64, b: f64| (((a - b) + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI).abs();
    if shortest(angle, start) <= shortest(angle, end) { start } else { end }
}

/// Whether two arcs lie on one circle and share a positive span of it. Arcs that
/// only meet end to end, such as an arc split in two, do not overlap.
fn arcs_overlap_on_one_circle(first: &ArcGeometry, second: &ArcGeometry) -> bool {
    let ((ax, ay), (bx, by)) = (first.center(), second.center());
    if (ax - bx).hypot(ay - by) > CENTERLINE_MEET_NM || (first.radius() - second.radius()).abs() > CENTERLINE_MEET_NM {
        return false;
    }
    // A point of one arc strictly inside the other's sweep, away from its ends.
    let strictly_inside = |arc: &ArcGeometry, point: Point| {
        let (cx, cy) = arc.center();
        let (px, py) = (point.x_nm as f64, point.y_nm as f64);
        let away = |end: Point| (end.x_nm as f64 - px).hypot(end.y_nm as f64 - py) > CENTERLINE_MEET_NM;
        arc.contains_angle((py - cy).atan2(px - cx)) && away(arc.start_point()) && away(arc.end_point())
    };
    [second.start_point(), second.end_point(), second.midpoint()].into_iter().any(|point| strictly_inside(first, point))
        || [first.start_point(), first.end_point(), first.midpoint()].into_iter().any(|point| strictly_inside(second, point))
}

/// The two boundaries of a positive-length overlap between two collinear straight
/// tracks, on the first track's core; `None` for any other pair, including collinear
/// tracks that only touch end to end.
fn collinear_overlap(
    left: &crate::board::clearance::Object,
    right: &crate::board::clearance::Object,
    tracks: &ById<'_, Track>,
) -> Option<[Point; 2]> {
    let straight = |item: &crate::board::clearance::Object| item.name.parse::<Uuid>().ok().and_then(|id| tracks.get(&id));
    let (first, second) = (straight(left)?, straight(right)?);
    let (dx, dy) = ((first.end.x_nm - first.start.x_nm) as f64, (first.end.y_nm - first.start.y_nm) as f64);
    let length = dx.hypot(dy);
    if length == 0. {
        return None;
    }
    let mut along = [0.; 2];
    for (slot, point) in along.iter_mut().zip([second.start, second.end]) {
        let (px, py) = ((point.x_nm - first.start.x_nm) as f64, (point.y_nm - first.start.y_nm) as f64);
        if (dx * py - dy * px).abs() / length > CENTERLINE_MEET_NM {
            return None;
        }
        *slot = (dx * px + dy * py) / (length * length);
    }
    let (low, high) = (along[0].min(along[1]).max(0.), along[0].max(along[1]).min(1.));
    if (high - low) * length <= CENTERLINE_MEET_NM {
        return None;
    }
    let at = |t: f64| Point { x_nm: first.start.x_nm + (t * dx).round() as i64, y_nm: first.start.y_nm + (t * dy).round() as i64 };
    Some([at(low), at(high)])
}

/// The node of a point on one straight track's core: its endpoint within coordinate
/// tolerance, otherwise a split recorded at the point's projection.
fn straight_node(
    builder: &mut Builder,
    item_index: usize,
    item: &crate::board::clearance::Object,
    tracks: &ById<'_, Track>,
    point: Point,
) -> Result<usize, CommandError> {
    let id = item.name.parse::<Uuid>().map_err(|_| CommandError::InvalidParams("copper identity".into()))?;
    let track = tracks.get(&id).ok_or_else(|| CommandError::InvalidParams("unknown copper identity".into()))?;
    let layer = item.layers[0];
    for end in [track.start, track.end] {
        let (dx, dy) = ((point.x_nm - end.x_nm) as f64, (point.y_nm - end.y_nm) as f64);
        if dx.hypot(dy) <= CENTERLINE_MEET_NM {
            return Ok(builder.node(NodeKey::Point { layer, x: end.x_nm, y: end.y_nm }));
        }
    }
    let (dx, dy) = ((track.end.x_nm - track.start.x_nm) as f64, (track.end.y_nm - track.start.y_nm) as f64);
    let parameter = ((point.x_nm - track.start.x_nm) as f64 * dx + (point.y_nm - track.start.y_nm) as f64 * dy) / (dx * dx + dy * dy);
    let node = builder.node(NodeKey::Point { layer, x: point.x_nm, y: point.y_nm });
    builder.splits.entry(item_index).or_default().push(Split { parameter, node });
    Ok(node)
}

/// Join one overlapping same-net item pair at a shared contact point.
///
/// The contact sits at the contours' shared point. A track or arc with an end
/// inside the other item's pad or via copper is recorded as a land contact, joined
/// by [`Builder::resolve_land_contacts`] after every pair is seen. Otherwise a
/// splittable item whose own endpoint is within coordinate tolerance of the
/// contact joins there, and otherwise splits at the contact; a mid-arc contact cannot place its split and becomes a reason. Pads
/// and vias never split: the pad joins its node and the via joins one layer node
/// per shared layer, which also marks those layers as contacted.
fn join_pair(
    builder: &mut Builder,
    geometry: &BoardGeometry,
    a: usize,
    b: usize,
    tracks: &ById<'_, Track>,
    arcs: &ById<'_, ArcTrack>,
) -> Result<(), CommandError> {
    let (left, right) = (&geometry.items[a], &geometry.items[b]);
    // Two arcs overlapping along one circle share a positive span: one contact would
    // leave the overlapped copper as a dead end, so refuse the pair as parallel copper.
    if let (Some(first), Some(second)) = (left.contour.arc_geometry(), right.contour.arc_geometry())
        && arcs_overlap_on_one_circle(first, second)
    {
        builder.refusal("two arcs overlap along the same circle, forming parallel copper paths");
        return Ok(());
    }
    let ((left_point, right_point), witness_gap, parallel_pair) = junction(left, right, tracks, arcs);
    if parallel_pair {
        builder.refusal("a pair of copper objects crosses at two junctions, forming parallel copper paths");
        return Ok(());
    }
    // Collinear straight tracks that overlap over a length share that whole span:
    // join both of its boundaries, so the overlapped copper surfaces as parallel paths
    // instead of one contact that leaves part of a track dangling as a stub.
    if let Some(boundaries) = collinear_overlap(left, right, tracks) {
        for point in boundaries {
            let first = straight_node(builder, a, &geometry.items[a], tracks, point)?;
            let second = straight_node(builder, b, &geometry.items[b], tracks, point)?;
            builder.join(first, second);
        }
        return Ok(());
    }
    // A track end inside a pad or via joins there, wherever in the land it ends: the
    // land's copper carries the connection, so the track's own length starts at its end,
    // never at a split near the land's center. The join waits for every track-to-track
    // contact, so pieces drawn wholly inside the land can stay on the route.
    for (track, land) in [(a, b), (b, a)] {
        if let Some(contact) = land_contact(builder, geometry, track, land, tracks, arcs)? {
            builder.land_contacts.push(contact);
            return Ok(());
        }
    }
    // Two tracks or arcs touching only through their width wait until every centreline
    // contact is known; see [`join_width_contacts`].
    if builder.defer_width && witness_gap > CENTERLINE_MEET_NM && [left, right].iter().all(|item| item.kind == ObjectKind::Track) {
        builder.width_contacts.push((a, b));
        return Ok(());
    }
    let contact_node = |builder: &mut Builder, item_index: usize| -> Result<Option<usize>, CommandError> {
        let item = &geometry.items[item_index];
        match item.kind {
            ObjectKind::Pad => Ok(Some(builder.node(NodeKey::Pad(item.name.clone())))),
            ObjectKind::Via => Ok(None),
            ObjectKind::Track => {
                let id = item.name.parse::<Uuid>().map_err(|_| CommandError::InvalidParams("copper identity".into()))?;
                let layer = item.layers[0];
                let (start, end) = match (tracks.get(&id), arcs.get(&id)) {
                    (Some(track), _) => (track.start, track.end),
                    (_, Some(arc)) => (arc.start, arc.end),
                    _ => return Err(CommandError::InvalidParams("unknown copper identity".into())),
                };
                // This item's junction is on its own core: the exact meet point or
                // its own nearest core point for a width-only overlap. Endpoints
                // join within coordinate tolerance; every other on-core junction
                // splits exactly there, so a contact near an endpoint never
                // inflates the sub-segment beyond it.
                let contact = if item_index == a { left_point } else { right_point };
                let near = |point: Point| {
                    let dx = contact.x_nm - point.x_nm;
                    let dy = contact.y_nm - point.y_nm;
                    (i128::from(dx).pow(2) + i128::from(dy).pow(2)) as f64 <= CENTERLINE_MEET_NM * CENTERLINE_MEET_NM
                };
                if near(start) {
                    return Ok(Some(builder.node(NodeKey::Point { layer, x: start.x_nm, y: start.y_nm })));
                }
                if near(end) {
                    return Ok(Some(builder.node(NodeKey::Point { layer, x: end.x_nm, y: end.y_nm })));
                }
                if let Some(arc_geometry) = arcs.get(&id).and_then(|_| item.contour.arc_geometry()) {
                    // The junction sits beyond both endpoints: split at the junction's
                    // angle when the centerlines meet, and refuse a width-only
                    // overlap as ambiguous.
                    if witness_gap > CENTERLINE_MEET_NM {
                        builder.refusal("a track overlaps an arc only through its width");
                        return Ok(None);
                    }
                    let (cx, cy) = arc_geometry.center();
                    let angle = (contact.y_nm as f64 - cy).atan2(contact.x_nm as f64 - cx);
                    let offset = sweep_offset(arc_geometry, angle);
                    let node = builder.node(NodeKey::Point { layer, x: contact.x_nm, y: contact.y_nm });
                    builder.splits.entry(item_index).or_default().push(Split { parameter: offset, node });
                    return Ok(Some(node));
                }
                // Split the straight track at its own core point.
                let (dx, dy) = (end.x_nm - start.x_nm, end.y_nm - start.y_nm);
                let length_squared = (i128::from(dx).pow(2) + i128::from(dy).pow(2)) as f64;
                let parameter = if length_squared == 0. {
                    0.
                } else {
                    ((contact.x_nm - start.x_nm) as f64 * dx as f64 + (contact.y_nm - start.y_nm) as f64 * dy as f64) / length_squared
                };
                let node = builder.node(NodeKey::Point { layer, x: contact.x_nm, y: contact.y_nm });
                builder.splits.entry(item_index).or_default().push(Split { parameter, node });
                Ok(Some(node))
            }

            ObjectKind::Other => Ok(None),
        }
    };
    let a_node = contact_node(builder, a)?;
    let b_node = contact_node(builder, b)?;
    // Vias join the other side's node on every shared layer; two overlapping vias
    // join their own layer nodes pairwise, layer by layer.
    if let (ObjectKind::Via, ObjectKind::Via) = (left.kind, right.kind) {
        let via_a = left.name.parse::<Uuid>().map_err(|_| CommandError::InvalidParams("copper identity".into()))?;
        let via_b = right.name.parse::<Uuid>().map_err(|_| CommandError::InvalidParams("copper identity".into()))?;
        for layer in &left.layers {
            if right.layers.contains(layer) {
                let (node_a, node_b) = (builder.via_layer(via_a, *layer), builder.via_layer(via_b, *layer));
                builder.join(node_a, node_b);
            }
        }
        return Ok(());
    }
    for (item, other_node) in [(&geometry.items[a], b_node), (&geometry.items[b], a_node)] {
        if let (ObjectKind::Via, Some(other_node)) = (item.kind, other_node) {
            let via = item.name.parse::<Uuid>().map_err(|_| CommandError::InvalidParams("copper identity".into()))?;
            for layer in &item.layers {
                if geometry.items[a].layers.contains(layer) && geometry.items[b].layers.contains(layer) {
                    let layer_node = builder.via_layer(via, *layer);
                    builder.join(layer_node, other_node);
                }
            }
        }
    }
    if let (Some(a_node), Some(b_node)) = (a_node, b_node) {
        builder.join(a_node, b_node);
    }
    Ok(())
}

/// The land contact of a track with an end inside a pad or via land: the land's node and
/// every end of the track inside it with its depth. An end counts as inside when the
/// track's copper around it reaches the land, that is within half the track width outside
/// the land's boundary, where its depth is negative. `None` when `track` is not a track,
/// `land` is not a pad or via, or no end of the track reaches the land. A via's node is its
/// node on the track's layer, which marks that layer as contacted.
fn land_contact(
    builder: &mut Builder,
    geometry: &BoardGeometry,
    track: usize,
    land: usize,
    tracks: &ById<'_, Track>,
    arcs: &ById<'_, ArcTrack>,
) -> Result<Option<LandContact>, CommandError> {
    let (item, other) = (&geometry.items[track], &geometry.items[land]);
    if item.kind != ObjectKind::Track || !matches!(other.kind, ObjectKind::Pad | ObjectKind::Via) {
        return Ok(None);
    }
    let Some(&layer) = item.layers.first() else { return Ok(None) };
    let id = item.name.parse::<Uuid>().map_err(|_| CommandError::InvalidParams("copper identity".into()))?;
    let (start, end, width_nm) = match (tracks.get(&id), arcs.get(&id)) {
        (Some(track), _) => (track.start, track.end, track.width_nm),
        (_, Some(arc)) => (arc.start, arc.end, arc.width_nm),
        _ => return Err(CommandError::InvalidParams("unknown copper identity".into())),
    };
    // An end whose round cap reaches the land counts as inside it, so a joint drawn on or
    // just past the land's edge behaves like one just inside it rather than splitting the
    // next track at the overlap.
    let reach = -(width_nm as f64 / 2.);
    let inside: Vec<(Point, f64)> = (if start == end { vec![start] } else { vec![start, end] })
        .into_iter()
        .map(|point| (point, other.contour.boundary_margin_nm(point)))
        .filter(|(_, margin)| *margin >= reach)
        .collect();
    if inside.is_empty() {
        return Ok(None);
    }
    let land = match other.kind {
        ObjectKind::Via => {
            let via = other.name.parse::<Uuid>().map_err(|_| CommandError::InvalidParams("copper identity".into()))?;
            builder.via_layer(via, layer)
        }
        _ => builder.node(NodeKey::Pad(other.name.clone())),
    };
    let ends = inside.into_iter().map(|(point, margin)| (builder.node(NodeKey::Point { layer, x: point.x_nm, y: point.y_nm }), margin)).collect();
    let shape = if tracks.contains_key(&id) {
        CopperShape::Straight
    } else {
        item.contour.arc_geometry().map_or(CopperShape::EndsOnly, |arc| CopperShape::Arc(*arc))
    };
    let copper = PieceCopper { layer, from: start, to: end, shape };
    let bounds = other.contour.bounds();
    let centre = ((bounds[0] + bounds[2]) / 2., (bounds[1] + bounds[3]) / 2.);
    let start = builder.node(NodeKey::Point { layer, x: start.x_nm, y: start.y_nm });
    let end = builder.node(NodeKey::Point { layer, x: end.x_nm, y: end.y_nm });
    Ok(Some(LandContact { land, track, start, end, ends, centre, copper }))
}

/// The stackup distance between two copper layers, in nanometres, when every
/// stratum between them has a specified thickness.
fn stackup_distance(strata: &[Option<i64>], stratum_layers: &[Option<Uuid>], a: Uuid, b: Uuid) -> Option<i64> {
    let position_a = stratum_layers.iter().position(|candidate| *candidate == Some(a))?;
    let position_b = stratum_layers.iter().position(|candidate| *candidate == Some(b))?;
    let (a, b) = (position_a, position_b);
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    let mut distance = 0_i64;
    for thickness in strata.iter().take(high).skip(low + 1) {
        distance += (*thickness)?;
    }
    Some(distance)
}

#[cfg(test)]
mod tests {
    use super::{CopperShape, MAX_NET_COPPER, PieceCopper, arcs_form_loop, arcs_meet, nearest_to_centre, stackup_distance};
    use crate::{
        board::arc::{Direction, geometry::ArcGeometry},
        schematic::Point,
    };
    use uuid::Uuid;

    /// The right half of a circle around `center_x_nm`, or the left half when `left`, from its top to
    /// its bottom.
    fn half(center_x_nm: i64, radius: i64, left: bool) -> ArcGeometry {
        let at = |y_nm| Point { x_nm: center_x_nm, y_nm };
        let direction = if left { Direction::Counterclockwise } else { Direction::Clockwise };
        ArcGeometry::from_stroke(at(0), at(-radius), at(radius), direction, 200_000).unwrap()
    }

    /// Two half circles that come close without crossing meet up to the tolerance of 25 nm and not
    /// beyond it, side by side or one inside the other.
    #[test]
    fn arcs_that_just_miss_meet_only_within_the_tolerance() {
        for (gap, meets) in [(0, true), (1, true), (24, true), (26, false), (40, false), (400, false)] {
            let beside = [half(0, 300_000, false), half(600_000 + gap, 300_000, true)];
            let inside = [half(0, 300_000, false), half(200_000 - gap, 100_000, false)];
            let barely_inside = [half(0, 300_000, false), half(100, 299_900 - gap, false)];
            for (case, [first, second], x) in
                [("beside", &beside, 300_000.), ("inside", &inside, 300_000.), ("barely inside", &barely_inside, 300_000.)]
            {
                for (first, second) in [(first, second), (second, first)] {
                    let met = arcs_meet(first, second);
                    assert_eq!(met.is_some(), meets, "{case}, {gap} nm apart: {met:?}");
                    assert!(met.is_none_or(|(px, py)| (px - x).hypot(py) <= 25.), "{case}, {gap} nm apart: {met:?}");
                }
            }
        }
    }

    /// An arc that ends on another and also crosses it elsewhere meets it twice, also when the end is a
    /// few nanometres off the other's circle. A smooth joint is one place, though its circles can cross
    /// again some micrometres along, and so is a joint where the arcs turn away from each other.
    #[test]
    fn arcs_that_meet_at_an_end_and_again_form_a_loop() {
        let point = |(x_nm, y_nm): (i64, i64)| Point { x_nm, y_nm };
        let arc = |center, start, end, direction| ArcGeometry::from_stroke(point(center), point(start), point(end), direction, 200_000).unwrap();
        let clockwise = Direction::Clockwise;
        let round = arc((1_200_000, 0), (2_200_000, 0), (1_200_000, -1_000_000), clockwise);
        for (start, end, twice) in [
            ((600_008, -799_994), (-1_000_000, 0), true),
            ((600_000, -800_000), (-1_000_000, 0), true),
            // It stops before the second crossing.
            ((600_008, -799_994), (1_000_000, 0), false),
        ] {
            let first = arc((0, 0), start, end, clockwise);
            assert_eq!((arcs_form_loop(&first, &round), arcs_form_loop(&round, &first)), (twice, twice), "{start:?} to {end:?}");
        }
        // Two corners of different radius that go on into each other at (0, -300000), one a few
        // nanometres off, turning the same way and then opposite ways.
        let before = arc((0, 0), (-300_000, 0), (0, -300_000), clockwise);
        for off in [-5, 0, 5] {
            let same = arc((0, 200_000 + off), (0, -300_000 + off), (500_000, 200_000 + off), clockwise);
            let opposite = arc((0, -800_000 + off), (0, -300_000 + off), (500_000, -800_000 + off), Direction::Counterclockwise);
            for after in [same, opposite] {
                assert!(!arcs_form_loop(&before, &after) && !arcs_form_loop(&after, &before), "{off} nm off");
            }
        }
    }

    /// Two ends equally far from the centre resolve to the lower coordinates, whichever end the
    /// track starts from, so the join cannot depend on how the copper was drawn or split.
    #[test]
    fn an_equal_distance_tie_goes_to_the_lower_coordinates() {
        let low = Point { x_nm: -1_000, y_nm: 0 };
        let high = Point { x_nm: 1_000, y_nm: 0 };
        for (from, to) in [(low, high), (high, low)] {
            let copper = PieceCopper { layer: Uuid::from_u128(1), from, to, shape: CopperShape::EndsOnly };
            let (distance, _, point) = nearest_to_centre(&copper, &[(0., 0.)]).unwrap();
            assert_eq!((distance, point), (1_000_000., (-1_000., 0.)));
        }
    }

    /// Partial barrel heights come from the strata strictly between the copper
    /// layers, and one unknown dielectric leaves the distance unknown.
    #[test]
    fn stackup_distance_sums_intervening_strata() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        let strata = [Some(35_000), Some(1_550_000), Some(35_000), Some(2_000_000), Some(35_000)];
        let layers = [Some(a), None, Some(b), None, Some(c)];
        assert_eq!(stackup_distance(&strata, &layers, a, b), Some(1_550_000));
        assert_eq!(stackup_distance(&strata, &layers, b, c), Some(2_000_000));
        assert_eq!(stackup_distance(&strata, &layers, a, c), Some(3_585_000));
        assert_eq!(stackup_distance(&strata, &layers, a, a), Some(0));
        let unknown = [Some(35_000), None, Some(35_000)];
        let unknown_layers = [Some(a), None, Some(b)];
        assert_eq!(stackup_distance(&unknown, &unknown_layers, a, b), None);
        // The comb fixture exercises 2002 edges, so the cap must stay above it.
        assert_eq!(MAX_NET_COPPER, 4096);
    }
}
