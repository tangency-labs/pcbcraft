//! Locate where an edit's copper joins two nets, so a refusal can name the edited object, the
//! obstacle it touches, their layer and a contact point instead of only the two nets (#908).

use super::{CopperItems, CopperShape, PadContour, find, join, shares_layer};
use crate::{
    CommandError,
    board::{
        arc::geometry::ArcGeometry,
        pad_groups::{DirectPadTies, allows_direct_pad_tie},
    },
    schematic::Point,
};
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Where each object of a requested `pcb.add_tracks` route sits on it: `("segment", i)` for the
/// track from point `i` to `i + 1`, `("vertex", i)` for a via at point `i`.
pub(crate) type RouteIndex = BTreeMap<Uuid, (&'static str, usize)>;

/// Most overlapping bounding-box pairs [`NetJoin::locate`] tests for contact in one shorted
/// island. Past it the join stays unlocated, so a refusal never costs more than this on a
/// large island.
/// shortcut: a fixed cap, not resumable work; make it resumable if large refused islands need details.
const PAIR_BUDGET: usize = 50_000;

/// Most sweep candidates (pairs overlapping in x) [`NetJoin::locate`] scans in one island. Only
/// a cheap y comparison runs for each, so a sparse route aligned with the y axis stays well
/// inside it while the scan still has a bound.
const SCAN_BUDGET: usize = 20 * PAIR_BUDGET;

/// Two nets an edit would join, with what is needed to say where: the island's copper grouped
/// as it stands without the edit, and every touch of an edited object.
pub(crate) struct NetJoin {
    /// The first two distinct nets of the island, used when the join cannot be located.
    pub(super) nets: (String, String),
    /// Display names of the island's net indices.
    names: BTreeMap<usize, String>,
    /// Each island object, its group and its contact shape. Copper outside the edit is grouped
    /// by its contacts; each edited object starts in its own group.
    objects: Vec<(Item, usize, CopperShape)>,
    /// Net indices carried by each group.
    group_nets: Vec<Vec<usize>>,
    /// Touches from an edited object (`from`) to any other island object (`to`).
    touches: Vec<Touch>,
}

/// One touch between an edited object and another object of the island, by index into
/// [`NetJoin::objects`]. `along` orders an edited track's touches from its start to its end.
struct Touch {
    from: usize,
    to: usize,
    layer: Option<Uuid>,
    along: f64,
}

/// An addressed copper object: its ID as inspection reports it, its kind, whether the edit
/// adds or moves it, the UUID that places a track or via in a route, and a track's ends and
/// half width.
struct Item {
    id: String,
    kind: &'static str,
    edited: bool,
    uuid: Option<Uuid>,
    ends: Option<([Point; 2], f64)>,
}

impl NetJoin {
    /// Record the shorted `island` (node indices in [`CopperItems`] order) for [`Self::refuse`].
    /// `intrinsic` is each node's own net index and `names` their display names. Pad pairs
    /// touch only when `pad_ties` is given, as in the validation pass that found the short,
    /// and then not when the tie policy allows the pair; lands of one pad share a barrel.
    pub(super) fn locate(
        nets: (String, String),
        names: BTreeMap<usize, String>,
        items: CopperItems<'_>,
        island: &[usize],
        is_edited: impl Fn(usize) -> bool,
        intrinsic: &[Option<usize>],
        pad_ties: Option<&DirectPadTies>,
    ) -> Self {
        let nodes: Vec<_> = island.iter().filter_map(|&node| Some((item(items, node, is_edited(node))?, shape(items, node)?, node))).collect();
        let land = |i: usize| items.lands.get(nodes[i].2);
        let touch = |i: usize, j: usize| {
            let ((_, (a, la, ba), _), (_, (b, lb, bb), _)) = (&nodes[i], &nodes[j]);
            let pads_touch = match (land(i), land(j), pad_ties) {
                (Some(a), Some(b), Some(ties)) => !allows_direct_pad_tie(ties.member(&a.key), ties.member(&b.key)),
                (Some(_), Some(_), None) => false,
                _ => true,
            };
            pads_touch
                && shares_layer(la.as_ref(), lb.as_ref())
                && ba[0] <= bb[2]
                && bb[0] <= ba[2]
                && ba[1] <= bb[3]
                && bb[1] <= ba[3]
                && a.touches(b)
        };
        let mut parent: Vec<usize> = (0..nodes.len()).collect();
        // Lands of one pad are adjacent in node order.
        for i in 1..nodes.len() {
            if land(i - 1).zip(land(i)).is_some_and(|(a, b)| a.key == b.key) {
                join(&mut parent, i - 1, i);
            }
        }
        // Sweep the island by bounds so a large island does not test every pair.
        let mut sweep: Vec<usize> = (0..nodes.len()).collect();
        sweep.sort_by(|&i, &j| nodes[i].1.2[0].total_cmp(&nodes[j].1.2[0]));
        let (mut touches, mut scanned, mut tested) = (Vec::new(), 0, 0);
        'sweep: for (p, &i) in sweep.iter().enumerate() {
            for &j in sweep[p + 1..].iter().take_while(|&&j| nodes[j].1.2[0] <= nodes[i].1.2[2]) {
                scanned += 1;
                let (a, b) = (nodes[i].1.2, nodes[j].1.2);
                if a[1] <= b[3] && b[1] <= a[3] {
                    tested += 1;
                }
                if scanned > SCAN_BUDGET || tested > PAIR_BUDGET {
                    touches.clear();
                    break 'sweep;
                }
                if !touch(i, j) {
                    continue;
                }
                if !nodes[i].0.edited && !nodes[j].0.edited {
                    join(&mut parent, i, j);
                    continue;
                }
                let layer = common_layer(nodes[i].1.1.as_ref(), nodes[j].1.1.as_ref());
                for (from, to) in [(i, j), (j, i)].into_iter().filter(|(from, _)| nodes[*from].0.edited) {
                    touches.push(Touch { from, to, layer, along: along(nodes[from].0.ends, &nodes[to].1.0) });
                }
            }
        }
        touches.sort_by(|a, b| a.from.cmp(&b.from).then(a.along.total_cmp(&b.along)).then(a.to.cmp(&b.to)));
        let mut group_nets = vec![Vec::new(); nodes.len()];
        let mut objects = Vec::with_capacity(nodes.len());
        for (i, (item, (shape, _, _), node)) in nodes.into_iter().enumerate() {
            let group = find(&mut parent, i);
            if let Some(net) = intrinsic.get(node).copied().flatten().filter(|net| !group_nets[group].contains(net)) {
                group_nets[group].push(net);
            }
            objects.push((item, group, shape));
        }
        Self { nets, names, objects, group_nets, touches }
    }

    /// Of several shorted islands' joins in board order, the one [`Self::refuse`] reports first
    /// along `route`: the located join whose edited object comes earliest on it, with objects
    /// off the route after every route object and ties kept in board order. An island the edit
    /// only touches after it was already shorted locates nothing; when no join is located, the
    /// first one is kept so the refusal still names two nets.
    pub(super) fn first_reported(joins: impl IntoIterator<Item = Self>, route: &RouteIndex) -> Option<Self> {
        let (mut best, mut first) = (None::<(usize, Self)>, None);
        for join in joins {
            let Some(rank) = join.joining_in(route).map(|(touch, _)| route_rank(&join.objects[touch.from].0, route)) else {
                first.get_or_insert(join);
                continue;
            };
            if best.as_ref().is_none_or(|(earliest, _)| rank < *earliest) {
                best = Some((rank, join));
                // Without a route every located join ranks alike, so the first one wins.
                if route.is_empty() {
                    break;
                }
            }
        }
        best.map(|(_, join)| join).or(first)
    }

    /// The refusal for this join, with `message` built from the two joined nets for people, and as
    /// `details` the first touch that joins two nets when the edited objects are added back one
    /// at a time. Objects placed by `route` go in route order, and the edited object reports its
    /// `segment` or `vertex` index; other objects follow in board order. A track meets other
    /// copper from its start to its end.
    pub(crate) fn refuse(&self, message: impl FnOnce(&str, &str) -> String, route: &RouteIndex) -> CommandError {
        let located = self.joining_in(route);
        let (a, b) = located.as_ref().map_or((&self.nets.0, &self.nets.1), |(_, (a, b))| (a, b));
        let message = message(a, b);
        let Some((touch, _)) = located else {
            return CommandError::InvalidParams(message);
        };
        let ((edited, _, edited_shape), (obstacle, _, obstacle_shape)) = (&self.objects[touch.from], &self.objects[touch.to]);
        let mut edited_details = json!({"id": edited.id, "kind": edited.kind});
        if let Some((key, index)) = edited.uuid.and_then(|id| route.get(&id)) {
            edited_details[*key] = json!(index);
        }
        let details = json!({
            "nets": [a, b],
            "edited": edited_details,
            "obstacle": {"id": obstacle.id, "kind": obstacle.kind},
            "layer": touch.layer,
            "at": contact_point(edited_shape, obstacle_shape),
        });
        CommandError::JoinsNets { message, details }
    }

    /// Add the edited objects back in route order, then board order, and return the first
    /// touch that joins two groups carrying different nets and no net in common, with one net
    /// from each side. Each object first attaches to edited objects already added, such as its
    /// predecessor on a route, so an obstacle is never blamed on the route itself. Copper that
    /// already joins two nets without the edit yields no touch on its own.
    fn joining_in(&self, route: &RouteIndex) -> Option<(&Touch, (String, String))> {
        let mut order: Vec<_> = (0..self.objects.len()).filter(|&i| self.objects[i].0.edited).collect();
        order.sort_by_key(|&i| (route_rank(&self.objects[i].0, route), i));
        let mut parent: Vec<usize> = (0..self.group_nets.len()).collect();
        let mut nets = self.group_nets.clone();
        let mut added = vec![false; self.objects.len()];
        for &from in &order {
            added[from] = true;
            let start = self.touches.partition_point(|touch| touch.from < from);
            let own = &self.touches[start..start + self.touches[start..].partition_point(|touch| touch.from == from)];
            let predecessors = own.iter().filter(|touch| self.objects[touch.to].0.edited && added[touch.to]);
            for touch in predecessors.chain(own.iter().filter(|touch| !self.objects[touch.to].0.edited)) {
                let (a, b) = (find(&mut parent, self.objects[from].1), find(&mut parent, self.objects[touch.to].1));
                if a == b {
                    continue;
                }
                if let (Some(&x), Some(&y)) = (nets[a].first(), nets[b].first())
                    && !nets[a].iter().any(|net| nets[b].contains(net))
                {
                    let name = |net: usize| self.names.get(&net).cloned().unwrap_or_else(|| format!("net {}", net + 1));
                    return Some((touch, (name(x), name(y))));
                }
                let mut merged = nets[a].clone();
                merged.extend(nets[b].iter().filter(|net| !nets[a].contains(net)));
                join(&mut parent, a, b);
                nets[a.min(b)] = merged;
            }
        }
        None
    }
}

/// The contact shape, layers (`None` for a through via) and bounds of one node, or `None` for
/// an arc whose geometry does not validate.
fn shape(items: CopperItems<'_>, node: usize) -> Option<(CopperShape, Option<Vec<Uuid>>, [f64; 4])> {
    let (shape, layers) = if let Some(land) = items.lands.get(node) {
        (CopperShape::Linear(land.contour()), Some(land.layers.clone()))
    } else if let Some(track) = items.tracks.get(node - items.lands.len()) {
        (CopperShape::Linear(PadContour::capsule(track.start, track.end, track.width_nm as f64 / 2.)), Some(vec![track.layer]))
    } else if let Some(via) = items.vias.get(node - items.lands.len() - items.tracks.len()) {
        (CopperShape::Linear(PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.)), via.span_layers())
    } else {
        let arc = items.arcs.get(node - items.lands.len() - items.tracks.len() - items.vias.len())?;
        (CopperShape::Arc(ArcGeometry::from_track(arc).ok()?), Some(vec![arc.layer]))
    };
    let bounds = shape.bounds();
    Some((shape, layers, bounds))
}

/// The object a node stands for, addressed as inspection and DRC findings address it.
fn item(items: CopperItems<'_>, node: usize, edited: bool) -> Option<Item> {
    if let Some(land) = items.lands.get(node) {
        return Some(Item { id: format!("{}:{}", land.key.0, land.key.1), kind: "pad", edited, uuid: None, ends: None });
    }
    let index = node - items.lands.len();
    let (uuid, kind, ends) = if let Some(track) = items.tracks.get(index) {
        (track.id, "track", Some(([track.start, track.end], track.width_nm as f64 / 2.)))
    } else if let Some(via) = items.vias.get(index - items.tracks.len()) {
        (via.id, "via", None)
    } else {
        (items.arcs.get(index - items.tracks.len() - items.vias.len())?.id, "arc_track", None)
    };
    Some(Item { id: uuid.to_string(), kind, edited, uuid: Some(uuid), ends })
}

/// The one copper layer a contact is on: the only layer both sides share, or the layered
/// side's only layer against a through via. `None` when the contact spans several layers.
fn common_layer(a: Option<&Vec<Uuid>>, b: Option<&Vec<Uuid>>) -> Option<Uuid> {
    let mut shared: Vec<Uuid> = match (a, b) {
        (Some(a), Some(b)) => a.iter().filter(|layer| b.contains(layer)).copied().collect(),
        (Some(only), None) | (None, Some(only)) => only.clone(),
        (None, None) => Vec::new(),
    };
    shared.pop().filter(|_| shared.is_empty())
}

/// A point on both shapes' copper: the middle of their nearest points, or else one of their
/// defining points (track ends, arc ends and middle, pad core corners) that lies on both.
fn contact_point(a: &CopperShape, b: &CopperShape) -> Option<Point> {
    let on = |shape: &CopperShape, point: Point| CopperShape::Linear(PadContour::capsule(point, point, 0.)).touches(shape);
    let defining = |shape: &CopperShape| match shape {
        CopperShape::Linear(contour) => contour.vertices().to_vec(),
        CopperShape::Arc(arc) => vec![arc.start_point(), arc.end_point(), arc.midpoint()],
    };
    std::iter::once(contour(a).gap_midpoint(&contour(b))).chain(defining(a)).chain(defining(b)).find(|&point| on(a, point) && on(b, point))
}

/// How far along a track (`ends`: centerline and half width) it first meets `obstacle`, as a
/// fraction of its length in `[0, 1]`; zero for objects that are not tracks. Where the exact
/// interval is unavailable (arcs, resolved pads), bisect for the shortest prefix of the track
/// that touches the obstacle under the same contact test as the island pass, to within 2^-24
/// of the length. A track that does not reach the obstacle at all sorts last.
fn along(ends: Option<([Point; 2], f64)>, obstacle: &CopperShape) -> f64 {
    let Some(([start, end], half_width)) = ends else { return 0. };
    if let CopperShape::Linear(contour) = obstacle
        && let Some((first, _)) = contour.track_proximity([start, end], half_width)
    {
        return first;
    }
    let at = |t: f64| Point {
        x_nm: start.x_nm + ((end.x_nm - start.x_nm) as f64 * t).round() as i64,
        y_nm: start.y_nm + ((end.y_nm - start.y_nm) as f64 * t).round() as i64,
    };
    let reaches = |t: f64| CopperShape::Linear(PadContour::capsule(start, at(t), half_width)).touches(obstacle);
    if reaches(0.) {
        return 0.;
    }
    if !reaches(1.) {
        return 1.;
    }
    let (mut short, mut long) = (0., 1.);
    for _ in 0..24 {
        let mid = (short + long) / 2.;
        if reaches(mid) { long = mid } else { short = mid }
    }
    long
}

/// An edited object's place on `route`: a via at vertex `i` before the segment leaving it, and
/// objects off the route after all of them.
fn route_rank(item: &Item, route: &RouteIndex) -> usize {
    item.uuid.and_then(|id| route.get(&id)).map_or(usize::MAX, |(kind, i)| 2 * i + usize::from(*kind == "segment"))
}

/// The contour form of a contact shape, for locating the point where two shapes meet.
fn contour(shape: &CopperShape) -> PadContour {
    match shape {
        CopperShape::Linear(contour) => contour.clone(),
        CopperShape::Arc(arc) => PadContour::from_arc(*arc),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::arc::{ArcTrack, Direction};

    /// An arc whose box reaches behind the track's start but which touches the track only near
    /// its middle sorts by that contact, not by its box.
    #[test]
    fn an_obstacle_reaching_behind_the_start_sorts_by_its_contact() {
        let mm = |x: i64, y: i64| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 };
        // A 7 mm radius arc over the top of (5, 7) mm meets the y = 0 track only near x = 5 mm.
        let arc = ArcTrack {
            id: Uuid::from_u128(1),
            layer: Uuid::from_u128(2),
            width_nm: 200_000,
            center: mm(5, 7),
            start: mm(-2, 7),
            end: mm(12, 7),
            direction: Direction::Clockwise,
        };
        let obstacle = CopperShape::Arc(ArcGeometry::from_track(&arc).unwrap());
        assert!(obstacle.bounds()[0] < 0., "the arc's box reaches behind the track's start");
        let t = along(Some(([mm(0, 0), mm(8, 0)], 100_000.)), &obstacle);
        // The arc's 0.1 mm half width meets the track's within 1.66 mm of x = 5 mm, so the first
        // contact is near x = 3.34 mm, 0.418 of the track.
        assert!((0.41..0.43).contains(&t), "sorted by the first contact, got {t}");
    }

    /// A sparse route along the y axis overlaps every other segment in x. Its 79,800 x-overlapping
    /// pairs pass the scan bound and only neighbours reach the contact test, so it stays located.
    #[test]
    fn a_long_vertical_chain_stays_located() {
        let layer = Uuid::from_u128(1);
        let tracks: Vec<_> = (0..400_i64)
            .map(|k| super::super::Track {
                id: Uuid::from_u128(100 + k as u128),
                locked: false,
                layer,
                width_nm: 200_000,
                start: Point { x_nm: 0, y_nm: k * 2_000_000 },
                end: Point { x_nm: 0, y_nm: (k + 1) * 2_000_000 },
            })
            .collect();
        let items = CopperItems { lands: &[], tracks: &tracks, vias: &[], arcs: &[] };
        let island: Vec<usize> = (0..tracks.len()).collect();
        let mut intrinsic = vec![None; tracks.len()];
        (intrinsic[0], intrinsic[399]) = (Some(0), Some(1));
        let names = BTreeMap::from([(0, "A".to_owned()), (1, "B".to_owned())]);
        let join = NetJoin::locate(("A".into(), "B".into()), names, items, &island, |node| node == 399, &intrinsic, None);
        let details = join.refuse(|a, b| format!("{a} and {b}"), &RouteIndex::new()).details();
        assert_eq!(details["edited"]["id"], tracks[399].id.to_string(), "{details}");
        assert_eq!(details["obstacle"]["id"], tracks[398].id.to_string(), "{details}");
    }

    /// Two shorted islands, the first in board order joined by copper off the route and the
    /// second by the route's first segment: the route's contact is reported, and without a
    /// route the first island is.
    #[test]
    fn the_island_reported_first_follows_the_route() {
        let layer = Uuid::from_u128(1);
        // Two chains of three touching tracks along x, 10 mm apart in y.
        let tracks: Vec<_> = (0..6_i64)
            .map(|k| super::super::Track {
                id: Uuid::from_u128(100 + k as u128),
                locked: false,
                layer,
                width_nm: 200_000,
                start: Point { x_nm: (k % 3) * 2_000_000, y_nm: (k / 3) * 10_000_000 },
                end: Point { x_nm: (k % 3 + 1) * 2_000_000, y_nm: (k / 3) * 10_000_000 },
            })
            .collect();
        let items = CopperItems { lands: &[], tracks: &tracks, vias: &[], arcs: &[] };
        // Each chain's ends carry nets A and B; its middle track is the edited one.
        let intrinsic = [Some(0), None, Some(1), Some(0), None, Some(1)];
        let names = BTreeMap::from([(0, "A".to_owned()), (1, "B".to_owned())]);
        let joins = || {
            [[0, 1, 2], [3, 4, 5]]
                .map(|island| NetJoin::locate(("A".into(), "B".into()), names.clone(), items, &island, |node| node % 3 == 1, &intrinsic, None))
        };
        let edited = |route: &RouteIndex| {
            let join = NetJoin::first_reported(joins(), route).unwrap();
            join.refuse(|a, b| format!("{a} and {b}"), route).details()["edited"]["id"].clone()
        };
        let route = RouteIndex::from([(tracks[4].id, ("segment", 0))]);
        assert_eq!(edited(&route), json!(tracks[4].id.to_string()), "the route's own contact");
        assert_eq!(edited(&RouteIndex::new()), json!(tracks[1].id.to_string()), "board order without a route");
    }
}
