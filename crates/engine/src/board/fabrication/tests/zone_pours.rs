//! Copper zone pours in the Gerber copper layers (#233), read back with the test reader and
//! independent line/arc geometry: contours equal to the analytic fill, deterministic bytes,
//! the same clearance findings as DRC, conductor attributes and the refusals.
use super::*;
use crate::board::{
    fill::{INSPECT_FILL, REFILL_ZONES, UNFILL_ZONES},
    zones::{ADD_ZONE, Connection, DELETE_ZONES, Options},
};
use pcbcraft_geometry::planar::Edge;
use std::f64::consts::TAU;

const MM: i64 = 1_000_000;
const NET_CLEARANCE: &str = "Filled copper violates another net's clearance.";
const ZONE_CLEARANCE: &str = "Filled copper violates another zone's clearance.";

fn at(x: i64, y: i64) -> Point {
    Point { x_nm: x, y_nm: y }
}

/// The class target of a pad on `ACCEPTED`, or of a pad on another named net.
fn pad_target(s: &Session, accepted: bool) -> crate::nets::ClassTarget {
    let v = view(s);
    let (footprint, number) = v
        .footprints()
        .flat_map(|footprint| footprint.pads.into_iter().map(move |pad| (footprint.id.clone(), pad)))
        .find(|(_, pad)| pad.net.as_deref().is_some_and(|net| !net.is_empty() && (net == "ACCEPTED") == accepted))
        .map(|(footprint, pad)| (footprint, pad.number.as_str().to_owned()))
        .unwrap();
    v.net_class_target_for_copper(&format!("{footprint}:{number}")).unwrap().unwrap()
}

/// A notched two-layer board with foreign tracks: one runs across top copper from edge to edge,
/// another changes layer through a via. No zones yet.
fn notched_board() -> Session {
    let mut s = routed_fixture();
    let notched = [(-5, -5), (25, -5), (25, 35), (12, 35), (12, 26), (9, 26), (9, 35), (-5, 35)].map(|(x, y)| at(x * MM, y * MM));
    add_fabrication_drawing(&mut s, LayerPurpose::Outline, &notched, true);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    route(&mut s, front, &[at(4 * MM, -4_950_000), at(4 * MM, 34_950_000)]).unwrap();
    route_with_vias(&mut s, front, &[at(14 * MM, 20 * MM), at(18 * MM, 20 * MM), at(22 * MM, 20 * MM)], &[(1, back)]).unwrap();
    s
}

/// Add an ACCEPTED pour larger than the board on each copper layer, so the outline and its notch
/// clip it, and a priority-1 pour of the other net on top copper; then pour copper if asked.
fn add_pours(s: &mut Session, connection: Connection, pour: bool) {
    let [front, back] = copper_layers(s)[..] else { panic!("two copper layers") };
    let (accepted, other) = (pad_target(s, true), pad_target(s, false));
    let around = [(-10, -10), (30, -10), (30, 40), (-10, 40)].map(|(x, y)| at(x * MM, y * MM));
    let small = [(10, 8), (22, 8), (22, 16), (10, 16)].map(|(x, y)| at(x * MM, y * MM));
    for (target, layer, points, priority) in [(&accepted, front, &around, 0), (&accepted, back, &around, 0), (&other, front, &small, 1)] {
        let options = Options { connection, priority, ..Options::default() };
        s.apply(ADD_ZONE, &json!({"target":target,"layer":layer,"points":points,"options":options,"expected_revision":s.revision()})).unwrap();
    }
    if pour {
        assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    }
}

fn pour_board(connection: Connection) -> Session {
    let mut s = notched_board();
    add_pours(&mut s, connection, true);
    s
}

/// One boundary piece in output nanometres: a line from `a` to `b`, or an arc about `c` with
/// radius `r` from angle `start` sweeping `sweep` (positive: counter-clockwise), ending at `b`.
#[derive(Clone, Copy, Debug)]
struct Seg {
    a: [f64; 2],
    b: [f64; 2],
    arc: Option<([f64; 2], f64, f64, f64)>,
}

fn dist(p: [f64; 2], q: [f64; 2]) -> f64 {
    (p[0] - q[0]).hypot(p[1] - q[1])
}

/// Whether angle `theta` lies on the sweep from `start`.
fn on_sweep(theta: f64, start: f64, sweep: f64) -> bool {
    if sweep >= 0. { (theta - start).rem_euclid(TAU) <= sweep + 1e-12 } else { (start - theta).rem_euclid(TAU) <= -sweep + 1e-12 }
}

fn angle(p: [f64; 2], c: [f64; 2]) -> f64 {
    (p[1] - c[1]).atan2(p[0] - c[0])
}

/// A written segment of a read contour; an arc's radius is the mean of its two end radii.
fn written(segment: &ReadSegment) -> Seg {
    let (a, b) = ([segment.from.x_nm as f64, segment.from.y_nm as f64], [segment.to.x_nm as f64, segment.to.y_nm as f64]);
    let arc = segment.arc.map(|(center, clockwise)| {
        let c = [center.x_nm as f64, center.y_nm as f64];
        let (start, end) = (angle(a, c), angle(b, c));
        let sweep = if clockwise { -(start - end).rem_euclid(TAU) } else { (end - start).rem_euclid(TAU) };
        (c, (dist(a, c) + dist(b, c)) / 2., start, sweep)
    });
    Seg { a, b, arc }
}

/// The analytic loop in output nanometres, straight from the fill's boundary.
fn analytic(edges: &[Edge], frame: crate::board::origin::Frame) -> Vec<Seg> {
    let start = |edge: &Edge| match *edge {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => frame.to_output_nm(start_nm),
    };
    (0..edges.len())
        .map(|i| {
            let (a, b) = (start(&edges[i]), start(&edges[(i + 1) % edges.len()]));
            let arc = match edges[i] {
                Edge::Line { .. } => None,
                Edge::Arc { center_nm, radius_nm, sweep_rad, .. } => {
                    let c = frame.to_output_nm(center_nm);
                    Some((c, radius_nm, angle(a, c), -sweep_rad))
                }
            };
            Seg { a, b, arc }
        })
        .collect()
}

fn point_line(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx * dx + dy * dy;
    let t = if length == 0. { 0. } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length).clamp(0., 1.) };
    dist(p, [a[0] + t * dx, a[1] + t * dy])
}

/// Distance from a point to a line or arc piece.
fn point_seg(p: [f64; 2], s: &Seg) -> f64 {
    match s.arc {
        None => point_line(p, s.a, s.b),
        Some((c, r, start, sweep)) => {
            if dist(p, c) > 0. && on_sweep(angle(p, c), start, sweep) {
                (dist(p, c) - r).abs()
            } else {
                let end = [c[0] + r * (start + sweep).cos(), c[1] + r * (start + sweep).sin()];
                dist(p, [c[0] + r * start.cos(), c[1] + r * start.sin()]).min(dist(p, end))
            }
        }
    }
}

fn cross(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Points where the circle of `arc` meets the infinite line through `p` and `q`.
fn line_circle(p: [f64; 2], q: [f64; 2], c: [f64; 2], r: f64) -> Vec<(f64, [f64; 2])> {
    let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
    let (fx, fy) = (p[0] - c[0], p[1] - c[1]);
    let a = dx * dx + dy * dy;
    if a == 0. {
        return Vec::new();
    }
    let (b, k) = (2. * (fx * dx + fy * dy), fx * fx + fy * fy - r * r);
    let disc = b * b - 4. * a * k;
    if disc < 0. {
        return Vec::new();
    }
    [-1., 1.].map(|sign| (-b + sign * disc.sqrt()) / (2. * a)).into_iter().map(|t| (t, [p[0] + t * dx, p[1] + t * dy])).collect()
}

/// Exact distance between two line or arc pieces: zero when they meet, otherwise the least of
/// the end point distances and the interior critical points along normals through arc centres.
fn seg_seg(s: &Seg, t: &Seg) -> f64 {
    let ends = |s: &Seg| match s.arc {
        None => [s.a, s.b],
        Some((c, r, start, sweep)) => [start, start + sweep].map(|a| [c[0] + r * a.cos(), c[1] + r * a.sin()]),
    };
    let [sa, sb] = ends(s);
    let [ta, tb] = ends(t);
    let mut best = point_seg(sa, t).min(point_seg(sb, t)).min(point_seg(ta, s)).min(point_seg(tb, s));
    match (s.arc, t.arc) {
        (None, None) => {
            let (d1, d2, d3, d4) = (cross(ta, tb, sa), cross(ta, tb, sb), cross(sa, sb, ta), cross(sa, sb, tb));
            if d1 * d2 < 0. && d3 * d4 < 0. {
                best = 0.;
            }
        }
        (Some(arc), None) | (None, Some(arc)) => {
            let line = if s.arc.is_none() { s } else { t };
            let (c, r, start, sweep) = arc;
            let foot = {
                let (dx, dy) = (line.b[0] - line.a[0], line.b[1] - line.a[1]);
                let length = dx * dx + dy * dy;
                let u = if length == 0. { 0. } else { (((c[0] - line.a[0]) * dx + (c[1] - line.a[1]) * dy) / length).clamp(0., 1.) };
                [line.a[0] + u * dx, line.a[1] + u * dy]
            };
            if dist(foot, c) > 0. && on_sweep(angle(foot, c), start, sweep) {
                best = best.min((dist(foot, c) - r).abs());
            }
            if line_circle(line.a, line.b, c, r).iter().any(|&(u, p)| (0. ..=1.).contains(&u) && on_sweep(angle(p, c), start, sweep)) {
                best = 0.;
            }
        }
        (Some((c1, r1, s1, w1)), Some((c2, r2, s2, w2))) => {
            let d = dist(c1, c2);
            if d > 0. {
                let u = [(c2[0] - c1[0]) / d, (c2[1] - c1[1]) / d];
                for k1 in [-1., 1.] {
                    for k2 in [-1., 1.] {
                        let p = [c1[0] + k1 * r1 * u[0], c1[1] + k1 * r1 * u[1]];
                        let q = [c2[0] + k2 * r2 * u[0], c2[1] + k2 * r2 * u[1]];
                        if on_sweep(angle(p, c1), s1, w1) && on_sweep(angle(q, c2), s2, w2) {
                            best = best.min(dist(p, q));
                        }
                    }
                }
                // Circle intersections inside both sweeps.
                let a = (r1 * r1 - r2 * r2 + d * d) / (2. * d);
                let h2 = r1 * r1 - a * a;
                if h2 >= 0. {
                    let m = [c1[0] + a * u[0], c1[1] + a * u[1]];
                    for k in [-1., 1.] {
                        let p = [m[0] - k * h2.sqrt() * u[1], m[1] + k * h2.sqrt() * u[0]];
                        if on_sweep(angle(p, c1), s1, w1) && on_sweep(angle(p, c2), s2, w2) {
                            best = 0.;
                        }
                    }
                }
            }
        }
    }
    best
}

/// Crossing-number containment for the union of contours (cut-in pairs cancel).
fn inside(contours: &[Vec<Seg>], p: [f64; 2]) -> bool {
    contours.iter().any(|contour| {
        let mut crossings = 0;
        for s in contour {
            match s.arc {
                None => {
                    if (s.a[1] > p[1]) != (s.b[1] > p[1]) {
                        let x = s.a[0] + (p[1] - s.a[1]) * (s.b[0] - s.a[0]) / (s.b[1] - s.a[1]);
                        if x > p[0] {
                            crossings += 1;
                        }
                    }
                }
                // Written arcs stay within one quadrant, so like a line they cross a horizontal
                // line at most once, exactly when their end points straddle it.
                Some((c, r, start, sweep)) => {
                    if (s.a[1] > p[1]) != (s.b[1] > p[1]) {
                        let reach = (r * r - (p[1] - c[1]).powi(2)).max(0.).sqrt();
                        let x = [c[0] - reach, c[0] + reach].into_iter().find(|&x| on_sweep(angle([x, p[1]], c), start, sweep)).unwrap_or(f64::NAN);
                        if x > p[0] {
                            crossings += 1;
                        }
                    }
                }
            }
        }
        crossings % 2 == 1
    })
}

/// Signed area of one contour of lines and arcs (positive counter-clockwise).
fn contour_area(contour: &[Seg]) -> f64 {
    contour
        .iter()
        .map(|s| {
            let chord = (s.a[0] * s.b[1] - s.a[1] * s.b[0]) / 2.;
            match s.arc {
                None => chord,
                Some((_, r, _, sweep)) => chord + r * r / 2. * (sweep - sweep.sin()),
            }
        })
        .sum()
}

/// Horizontal or vertical segments that a later segment retraces in reverse: the cut-ins.
fn cut_ins(contour: &[ReadSegment]) -> usize {
    contour
        .iter()
        .enumerate()
        .filter(|(i, s)| {
            s.arc.is_none()
                && (s.from.y_nm == s.to.y_nm || s.from.x_nm == s.to.x_nm)
                && contour[i + 1..].iter().any(|t| t.arc.is_none() && t.from == s.to && t.to == s.from)
        })
        .count()
}

/// The largest distance from a written contour to the analytic loops of one region, measured at
/// every vertex and at every arc's midpoint, after checking each analytic start is a vertex.
fn check_contour(contour: &[ReadSegment], boundary: &pcbcraft_geometry::planar::Boundary, frame: crate::board::origin::Frame) -> f64 {
    let loops: Vec<Vec<Seg>> = std::iter::once(&boundary.outer).chain(&boundary.holes).map(|edges| analytic(edges, frame)).collect();
    assert_eq!(cut_ins(contour), boundary.holes.len(), "one cut-in per hole");
    let vertices: BTreeSet<_> = contour.iter().map(|s| (s.from.x_nm, s.from.y_nm)).collect();
    for s in loops.iter().flatten() {
        let rounded = ((s.a[0] + 0.5).floor() as i64, (s.a[1] + 0.5).floor() as i64);
        assert!(vertices.contains(&rounded), "analytic vertex {rounded:?} is written");
    }
    let near = |p: [f64; 2]| loops.iter().flatten().map(|s| point_seg(p, s)).fold(f64::INFINITY, f64::min);
    let mut worst: f64 = 0.;
    for segment in contour {
        let s = written(segment);
        worst = worst.max(near(s.a));
        if let Some((c, r, start, sweep)) = s.arc {
            assert!(sweep.abs() <= std::f64::consts::FRAC_PI_2 + 1e-9, "arcs are at most a quarter turn");
            assert!(dist(s.a, s.b) >= 1_000., "no arc is shorter than 1 µm");
            let middle = start + sweep / 2.;
            worst = worst.max(near([c[0] + r * middle.cos(), c[1] + r * middle.sin()]));
        }
    }
    let written_area = contour_area(&contour.iter().map(written).collect::<Vec<_>>());
    // The outer loop runs counterclockwise in the file, so its area is positive; holes subtract.
    assert!(written_area > 0., "the written outer loop is counterclockwise: {written_area}");
    let exact = contour_area(&loops[0]).abs() - loops[1..].iter().map(|lp| contour_area(lp).abs()).sum::<f64>();
    let perimeter: f64 = contour.iter().map(|s| dist(written(s).a, written(s).b)).sum();
    assert!((written_area - exact).abs() <= perimeter * 2.2, "area {written_area} against {exact}");
    worst
}

/// The read copper file of one layer: top is L1 and bottom L2 on this board.
fn copper(outputs: &[Output], top: bool) -> ReadGerber {
    read_gerber(outputs, if top { TOP_COPPER } else { BOTTOM[0] })
}

/// Pour contours equal the current analytic fill island by island, at the 1 nm file resolution:
/// every analytic vertex is written, every written point lies on the analytic boundary within
/// the documented bound, and each hole gets one cut-in. Covers clearance holes around foreign
/// pads, tracks and a via, islands split by a track, thermal and solid connections, a pour on
/// each layer, two zones with priority and a pour clipped by a notched outline.
#[test]
fn pour_contours_equal_the_current_fill_at_the_file_resolution() {
    for connection in [Connection::Thermal, Connection::Solid] {
        let s = pour_board(connection);
        let v = view(&s);
        let fabrication = v.fabrication().unwrap();
        let frame = fabrication.origin.frame();
        let fill = v.filled_zones().unwrap().unwrap();
        let mut worst: f64 = 0.;
        let mut holes = 0;
        for (top, layer) in [(true, copper_layers(&s)[0]), (false, copper_layers(&s)[1])] {
            let read = copper(&fabrication.files, top);
            let islands: Vec<_> = fill.zones.iter().filter(|zone| zone.layer == layer).flat_map(|zone| &zone.islands).collect();
            assert_eq!(read.pours.len(), islands.len(), "one region per island ({connection:?}, top {top})");
            for (pour, island) in read.pours.iter().zip(islands) {
                let boundaries = island.region.boundaries().unwrap();
                assert_eq!(pour.len(), boundaries.len());
                for (contour, boundary) in pour.iter().zip(&boundaries) {
                    worst = worst.max(check_contour(contour, boundary, frame));
                    holes += boundary.holes.len();
                }
            }
        }
        let top_zone = v.zones().iter().find(|zone| zone.on_layer(copper_layers(&s)[0]) && zone.options.priority == 0).unwrap().id;
        let top_accepted = fill.zones.iter().find(|zone| zone.id == top_zone).unwrap();
        assert!(top_accepted.islands.len() >= 2, "the edge-to-edge track splits the top pour into islands");
        assert!(holes >= 5, "clearance holes around pads, the via and the priority zone: {holes}");
        assert!(worst <= 2.2, "written pours stay within the documented bound: {worst} nm");
        println!("{connection:?}: largest distance from the analytic fill {worst:.3} nm, {holes} holes");
    }
}

/// A foreign copper object read back from a copper file: its DRC item name, the core it is
/// drawn around (a point, a stroke or a closed polygon of macro circle centres) and the radius.
struct Read {
    name: String,
    net: Option<String>,
    core: Vec<[f64; 2]>,
    radius: f64,
}

impl Read {
    /// The core as pieces: a point or stroke is one piece, a polygon is closed.
    fn pieces(&self) -> Vec<Seg> {
        match self.core.len() {
            1 | 2 => vec![Seg { a: self.core[0], b: self.core[self.core.len() - 1], arc: None }],
            n => (0..n).map(|i| Seg { a: self.core[i], b: self.core[(i + 1) % n], arc: None }).collect(),
        }
    }
}

/// Each pour's loops with its net name, and every other copper object read back.
type Copper = (Vec<(Vec<Vec<Seg>>, Option<String>)>, Vec<Read>);

/// Read one copper file's pours (with their .N) and every other copper object, naming each the
/// way DRC does: `footprint:pad` from the .C/.P attributes, and track or via IDs from their
/// exported coordinates.
fn read_copper(s: &Session, read: &ReadGerber, frame: crate::board::origin::Frame) -> Copper {
    let v = view(s);
    let out = |p: Point| {
        let p = frame.to_output(p);
        [p.x_nm as f64, p.y_nm as f64]
    };
    let f = |p: &Point| [p.x_nm as f64, p.y_nm as f64];
    let (mut pours, mut objects) = (Vec::new(), Vec::new());
    for ((function, object), drawn) in read.objects.iter().zip(&read.drawn) {
        match *drawn {
            Drawn::Pour(index) => {
                pours.push((read.pours[index].iter().map(|contour| contour.iter().map(written).collect()).collect(), object.net.clone()))
            }
            Drawn::Flash(point, code) => {
                let p = f(&point);
                let (core, radius) = if let Some(aperture) = read.apertures.get(&code) {
                    assert_eq!(aperture.kind, 'C', "round flashes on this board");
                    (vec![p], aperture.width as f64 / 2.)
                } else {
                    let rounded = &read.rounded[&code];
                    (rounded.circles.iter().map(|(_, c)| [p[0] + c.x_nm as f64, p[1] + c.y_nm as f64]).collect(), rounded.circles[0].0 as f64 / 2.)
                };
                let name = if *function == Some("ViaPad") {
                    v.vias().iter().find(|via| out(via.at) == p).unwrap().id.to_string()
                } else {
                    let (reference, pin) = object.pin.clone().unwrap();
                    format!("{}:{pin}", v.footprints().find(|footprint| footprint.reference == reference).unwrap().id)
                };
                objects.push(Read { name, net: object.net.clone(), core, radius });
            }
            Drawn::Stroke(a, b, code) => {
                let (a, b) = (f(&a), f(&b));
                let track = v.tracks().iter().find(|t| (out(t.start), out(t.end)) == (a, b) || (out(t.start), out(t.end)) == (b, a)).unwrap();
                objects.push(Read {
                    name: track.id.to_string(),
                    net: object.net.clone(),
                    core: vec![a, b],
                    radius: read.apertures[&code].width as f64 / 2.,
                });
            }
            Drawn::Region | Drawn::Arc => panic!("no pad regions or circular tracks on this board"),
        }
    }
    (pours, objects)
}

/// Distance between pour material and a core with radius: zero when a core point is in it.
fn pour_distance(pour: &[Vec<Seg>], pieces: &[Seg], points: &[[f64; 2]], radius: f64) -> f64 {
    if points.iter().any(|&p| inside(pour, p)) {
        return 0.;
    }
    pour.iter().flatten().flat_map(|s| pieces.iter().map(move |t| seg_seg(s, t))).fold(f64::INFINITY, f64::min) - radius
}

/// Zone-object and zone-zone finding pairs.
type Findings = (BTreeSet<(String, String)>, BTreeSet<(String, String)>);

/// Clearance findings computed only from the exported files: (zone, object) pairs closer than
/// `clearance` between a pour and copper of another net, and unordered zone pairs for pours.
fn file_findings(s: &Session, outputs: &[Output], clearance: f64) -> Findings {
    let v = view(s);
    let frame = v.fabrication().unwrap().origin.frame();
    let fill = v.filled_zones().unwrap().unwrap();
    let (mut objects, mut zones) = (BTreeSet::new(), BTreeSet::new());
    for (top, layer) in [(true, copper_layers(s)[0]), (false, copper_layers(s)[1])] {
        let (pours, others) = read_copper(s, &copper(outputs, top), frame);
        let ids: Vec<_> =
            fill.zones.iter().filter(|zone| zone.layer == layer).flat_map(|zone| zone.islands.iter().map(move |_| zone.id.to_string())).collect();
        assert_eq!(ids.len(), pours.len());
        for ((pour, net), zone) in pours.iter().zip(&ids) {
            for object in others.iter().filter(|object| object.net != *net) {
                if pour_distance(pour, &object.pieces(), &object.core, object.radius) < clearance {
                    objects.insert((zone.clone(), object.name.clone()));
                }
            }
            for ((other, other_net), other_zone) in pours.iter().zip(&ids) {
                let vertices: Vec<_> = other.iter().flatten().map(|s| s.a).collect();
                if other_net != net && zone < other_zone && pour_distance(pour, &other.concat(), &vertices, 0.) < clearance {
                    zones.insert((zone.clone(), other_zone.clone()));
                }
            }
        }
    }
    (objects, zones)
}

/// Reading the exported pours, pads, tracks and vias back and measuring clearance gives the same
/// findings as DRC on the board: none at the authored rules, and the same object and zone
/// pairs under a deliberately tight 0.5 mm rule.
#[test]
fn clearance_read_back_from_the_files_matches_drc() {
    let s = pour_board(Connection::Thermal);
    let v = view(&s);
    let outputs = v.fabrication_outputs().unwrap();
    let authored = v.effective_rules().values;
    for (clearance, tight) in [(authored.clearance_nm, false), (500_000, true)] {
        let report = v.check_design(crate::board::rules::Values { clearance_nm: clearance, ..authored });
        assert_eq!(report.violations.len(), report.total, "the report is complete");
        let pair = |items: &[String]| (items[0].clone(), items[1].clone());
        let drc_objects: BTreeSet<_> = report.violations.iter().filter(|f| f.message == NET_CLEARANCE).map(|f| pair(&f.items)).collect();
        let drc_zones: BTreeSet<_> = report
            .violations
            .iter()
            .filter(|f| f.message == ZONE_CLEARANCE)
            .map(|f| if f.items[0] < f.items[1] { pair(&f.items) } else { (f.items[1].clone(), f.items[0].clone()) })
            .collect();
        let (objects, zones) = file_findings(&s, &outputs, clearance as f64);
        assert_eq!(objects, drc_objects, "pour to copper findings at {clearance} nm");
        assert_eq!(zones, drc_zones, "pour to pour findings at {clearance} nm");
        assert_eq!(!objects.is_empty(), tight, "pour to copper findings: {objects:?}");
        assert_eq!(!zones.is_empty(), tight, "pour to pour findings: {zones:?}");
        println!("clearance {clearance} nm: {} pour-object and {} pour-pour findings in both", objects.len(), zones.len());
    }
}

/// Outline drawings nest by even-odd parity, as in DRC and the profile: a closed drawing inside a
/// cut-out is board again. Pours on both the inner and outer board can export around the ring.
#[test]
fn a_pour_on_the_board_inside_a_cut_out_exports() {
    let mut s = notched_board();
    for (x0, y0, x1, y1) in [(16, 26, 23, 33), (18, 28, 21, 31)] {
        let square = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| at(x * MM, y * MM));
        add_fabrication_drawing(&mut s, LayerPurpose::Outline, &square, true);
    }
    let front = copper_layers(&s)[0];
    let inner = [(18_600, 28_600), (20_400, 28_600), (20_400, 30_400), (18_600, 30_400)].map(|(x, y)| at(x * 1_000, y * 1_000));
    let target = pad_target(&s, true);
    s.apply(ADD_ZONE, &json!({"target":target,"layer":front,"points":inner,"options":Options::default(),"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    let outputs = s.export_fabrication(&json!({})).unwrap();
    assert!(file(&outputs, "-Top.gbr").contains("G36*"), "the inner board's pour is written");

    add_pours(&mut s, Connection::Solid, true);
    let output = view(&s).fabrication().unwrap();
    let frame = output.origin.frame();
    let read = copper(&output.files, true);
    let (pours, _) = read_copper(&s, &read, frame);
    let probe = frame.to_output(at(17 * MM, 29 * MM));
    assert!(!pours.iter().any(|(contours, _)| inside(contours, [probe.x_nm as f64, probe.y_nm as f64])));
}

/// Two narrow foreign tracks 2 µm apart in Y under a 20 µm clearance rule: the horizontal
/// cut-in from the first track's clearance lands 2 µm from a quarter point of the second one,
/// where a split leaves an arc piece too short to keep. Written as its chord, that piece would
/// put copper about 5 nm inside the clearance, beyond the fill's 2 nm reserve. The exported
/// copper read back still meets the clearance rule: the same findings as DRC, which has none.
#[test]
fn a_cut_in_beside_a_quarter_point_keeps_the_clearance_in_the_file() {
    let mut s = notched_board();
    let authored = view(&s).effective_rules().values;
    let rules = crate::board::rules::Values { clearance_nm: 20_000, ..authored };
    s.apply(crate::SET_RULES, &json!({"board":view(&s).target.board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    let front = copper_layers(&s)[0];
    for (x, y) in [(15 * MM, 30 * MM), (17 * MM, 30 * MM + 2_000)] {
        let points = [at(x, y), at(x + MM, y)];
        s.apply(crate::board::track::ADD_TRACKS, &json!({"layer":front,"width_nm":100_000,"points":points,"expected_revision":s.revision()}))
            .unwrap();
    }
    add_pours(&mut s, Connection::Solid, true);
    let v = view(&s);
    let report = v.check_design(rules);
    let drc: BTreeSet<_> =
        report.violations.iter().filter(|f| f.message == NET_CLEARANCE).map(|f| (f.items[0].clone(), f.items[1].clone())).collect();
    assert!(drc.is_empty(), "{drc:?}");
    let outputs = v.fabrication_outputs().unwrap();
    let (objects, zones) = file_findings(&s, &outputs, rules.clearance_nm as f64);
    assert_eq!((objects, zones), (drc, BTreeSet::new()), "the file keeps the {} nm rule", rules.clearance_nm);
}

/// Two exports of one board give identical bytes, also after the fill is recalculated.
#[test]
fn pour_exports_are_byte_identical() {
    let mut s = pour_board(Connection::Thermal);
    let first = s.export_fabrication_archive(&json!({})).unwrap();
    assert_eq!(first.bytes(), s.export_fabrication_archive(&json!({})).unwrap().bytes());
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert_eq!(first.bytes(), s.export_fabrication_archive(&json!({})).unwrap().bytes(), "a fresh fill writes the same bytes");
}

/// Pours are Conductor regions carrying their zone's net name, the same .N as that net's pads,
/// and no component attributes.
#[test]
fn pours_are_conductor_regions_named_like_their_pads() {
    let s = pour_board(Connection::Thermal);
    let outputs = view(&s).fabrication_outputs().unwrap();
    let top = copper(&outputs, true);
    let pad_nets: BTreeSet<_> =
        top.objects.iter().filter(|(_, object)| object.component.is_some()).filter_map(|(_, object)| object.net.clone()).collect();
    let mut pour_nets = BTreeSet::new();
    for read in [top, copper(&outputs, false)] {
        let pours: Vec<_> =
            read.objects.iter().zip(&read.drawn).filter(|(_, drawn)| matches!(drawn, Drawn::Pour(_))).map(|(object, _)| object).collect();
        assert!(!pours.is_empty());
        for (function, object) in pours {
            assert_eq!(*function, Some("Conductor"));
            assert!(object.component.is_none() && object.pin.is_none(), "{object:?}");
            let net = object.net.clone().unwrap();
            assert!(pad_nets.contains(&net), "{net} is a pad net in {pad_nets:?}");
            pour_nets.insert(net);
        }
    }
    assert!(pour_nets.contains("ACCEPTED") && pour_nets.len() == 2, "{pour_nets:?}");
}

/// A poured board with a second foreign track on top copper from y = 0 to 10 mm, placed so its
/// clearance leaves a copper strip `strip_nm` wide beside the clearance of the foreign track
/// along x = 4 mm. Returns the board, the top copper layer and the strip's left edge (board X).
fn strip_board(strip_nm: i64) -> (Session, uuid::Uuid, i64) {
    let mut s = notched_board();
    let front = copper_layers(&s)[0];
    let v = view(&s);
    let margin = v.effective_rules().values.clearance_nm + crate::board::fill::CLEARANCE_RESERVE_NM;
    let width = v.tracks()[0].width_nm;
    let x = 4 * MM + width + 2 * margin + strip_nm;
    route(&mut s, front, &[at(x, 0), at(x, 10 * MM)]).unwrap();
    add_pours(&mut s, Connection::Solid, true);
    (s, front, 4 * MM + width / 2 + margin)
}

/// The zone fill findings of a design check at the authored rules.
fn fabrication_findings(s: &Session) -> Vec<crate::board::drc::Violation> {
    let v = view(s);
    v.check_design(v.effective_rules().values).violations.into_iter().filter(|f| f.kind == crate::board::drc::Kind::ZoneFabrication).collect()
}

/// #855: a 500 nm strip of pour between two foreign clearances passed DRC with no finding, yet
/// export refused it. The design check now applies export's conversion and reports the strip
/// on the zone, at the strip; a strip well over the §4.14.2 tolerance passes both.
#[test]
fn the_design_check_reports_a_pour_export_would_refuse() {
    let (s, front, edge) = strip_board(500);
    let findings = fabrication_findings(&s);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    let zone = view(&s).zones().iter().find(|zone| zone.on_layer(front) && zone.options.priority == 0).unwrap().id;
    assert_eq!(findings[0].items, [zone.to_string()]);
    let at = findings[0].at;
    assert!((at.x_nm - edge).abs() < 10_000 && (-100_000..=10_100_000).contains(&at.y_nm), "{at:?} is not at the strip by x = {edge}");
    assert!(findings[0].message.contains("1 µm") && findings[0].message.contains(" mm: "), "{}", findings[0].message);
    assert!(s.export_fabrication(&json!({})).is_err());

    // Both the native checker and the browser worker must use the same captured fill.
    for browser_worker in [false, true] {
        let mut job = s.design_check_job(&json!({})).unwrap();
        if browser_worker {
            let request = job.browser_zone_request().unwrap().unwrap();
            let response = crate::board::fill::worker::execute(&request);
            job.accept_browser_zones(&response).unwrap();
        }
        while !job.step(256) {}
        let actual: Vec<_> =
            job.take_report().unwrap().violations.into_iter().filter(|finding| finding.kind == crate::board::drc::Kind::ZoneFabrication).collect();
        assert_eq!(json!(actual), json!(findings), "browser_worker={browser_worker}");
    }

    let (wide, ..) = strip_board(50_000);
    assert!(fabrication_findings(&wide).is_empty());
    assert!(wide.export_fabrication(&json!({})).is_ok());
}

/// A foreign track whose clearance leaves a 500 nm copper strip beside another one: the facing
/// edges could touch under the ±0.5 µm perturbation of Gerber §4.14.2, so export is refused
/// with a message naming the zone, its net and layer, the rule and the board location the
/// design check also reports, and nothing about the fill changes.
#[test]
fn pours_that_cannot_be_written_safely_are_refused_naming_the_zone() {
    let (s, front, _) = strip_board(500);
    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    let error = s.export_fabrication(&json!({})).unwrap_err().to_string();
    let v = view(&s);
    let layer = v.layers().into_iter().find(|layer| layer.id == front).unwrap().name;
    let zone = v.zones().iter().find(|zone| zone.on_layer(front) && zone.options.priority == 0).unwrap().id.to_string();
    let findings = fabrication_findings(&s);
    let finding = &findings[0];
    let location = finding.message.split(" at ").nth(1).and_then(|rest| rest.split(": ").next()).unwrap();
    let place = format!("at {location} in board coordinates");
    for part in ["ACCEPTED", layer.as_str(), zone.as_str(), "1 µm", place.as_str()] {
        assert!(error.contains(part), "{error} names {part:?}");
    }
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// Zone outlines can span a board cut-out while the exported copper leaves it clear.
#[test]
fn pours_export_around_the_board_cut_out_without_editing_the_board() {
    let mut s = notched_board();
    let cut_out = [(17, 27), (22, 27), (22, 32), (17, 32)].map(|(x, y)| at(x * MM, y * MM));
    add_fabrication_drawing(&mut s, LayerPurpose::Outline, &cut_out, true);
    add_pours(&mut s, Connection::Solid, true);
    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    let output = view(&s).fabrication().unwrap();
    let frame = output.origin.frame();
    let probe = frame.to_output(at(20 * MM, 30 * MM));
    for top in [true, false] {
        let read = copper(&output.files, top);
        let (pours, _) = read_copper(&s, &read, frame);
        assert!(!pours.is_empty());
        assert!(!pours.iter().any(|(contours, _)| inside(contours, [probe.x_nm as f64, probe.y_nm as f64])));
    }
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
}

/// A cut-out inside two overlapping outlines remains void under the shared outline classifier.
#[test]
fn a_cut_out_inside_overlapping_outlines_does_not_export_with_copper() {
    let mut s = notched_board();
    for polygon in [[(16, 24), (27, 24), (27, 34), (16, 34)], [(17, 27), (22, 27), (22, 32), (17, 32)]] {
        let points = polygon.map(|(x, y)| at(x * MM, y * MM));
        add_fabrication_drawing(&mut s, LayerPurpose::Outline, &points, true);
    }
    add_pours(&mut s, Connection::Solid, true);
    let v = view(&s);
    let probe = at(20 * MM, 30 * MM);
    assert!(!v.outline_edges().contains(&crate::board::geometry::Contour::capsule(probe, probe, 0.)));
    match v.fabrication() {
        Err(message) => assert!(message.contains("cut-out"), "{message}"),
        Ok(fabrication) => {
            let profile = file(&fabrication.files, "-Outline.gbr");
            assert_eq!(profile.lines().filter(|line| line.ends_with("D02*")).count(), 3);
            let frame = fabrication.origin.frame();
            let p = frame.to_output(probe);
            let read = copper(&fabrication.files, true);
            let (pours, _) = read_copper(&s, &read, frame);
            assert!(
                !pours.iter().any(|(contours, _)| inside(contours, [p.x_nm as f64, p.y_nm as f64])),
                "exported top copper covers the cut-out rejected by the shared outline classifier",
            );
        }
    }
}

/// The test reader refuses a pour contour that retraces one line and encloses nothing, and an
/// arc whose centre is its start point, and still reads a two-segment contour that encloses
/// area: an arc closed by its chord.
#[test]
fn reader_rejects_a_retraced_two_line_pour_contour() {
    let s = pour_board(Connection::Thermal);
    let outputs = view(&s).fabrication_outputs().unwrap();
    let (suffix, function, polarity) = TOP_COPPER;
    let text = file(&outputs, suffix);
    // A pour with arcs, so circular mode is enabled before it.
    let open = "G75*\n%TA.AperFunction,Conductor*%\nG36*\n";
    let start = text.find(open).unwrap() + open.len();
    let end = start + text[start..].find("G37*\n").unwrap();
    let with = |contour: &str| format!("{}{contour}{}", &text[..start], &text[end..]);
    let retraced = with("X0Y0D02*\nX1000000Y0D01*\nX0Y0D01*\n");
    assert_eq!(try_read_gerber(&retraced, function, polarity).unwrap_err(), "region contour not closed");
    let half_disc = with("X0Y0D02*\nG03*\nX2000000Y0I1000000J0D01*\nG01*\nX0Y0D01*\n");
    assert!(try_read_gerber(&half_disc, function, polarity).is_ok());
    let no_radius = with("X0Y0D02*\nG03*\nX2000000Y0I0J0D01*\nG01*\nX0Y0D01*\n");
    assert_eq!(try_read_gerber(&no_radius, function, polarity).unwrap_err(), "arc without radius");
}

/// Remove pour regions (each with its .N scope) from a copper file's text.
fn without_pours(text: &str) -> String {
    let lines: Vec<_> = text.lines().collect();
    let mut kept = String::new();
    let mut i = 0;
    while i < lines.len() {
        let start = if lines[i].starts_with("%TO.N,") { i + 1 } else { i };
        let skip = usize::from(lines.get(start) == Some(&"G75*"));
        if lines.get(start + skip) == Some(&"%TA.AperFunction,Conductor*%") && lines.get(start + skip + 1) == Some(&"G36*") {
            let end = if start > i { "%TD.N*%" } else { "%TD.AperFunction*%" };
            i = start + lines[start..].iter().position(|line| *line == end).unwrap() + 1;
            continue;
        }
        kept.push_str(lines[i]);
        kept.push('\n');
        i += 1;
    }
    kept
}

/// Pours only add regions to the copper files. Removing the zones gives the same drill files,
/// mask, paste, silkscreen and outline, and copper files equal to the zoned ones without their
/// pour regions.
#[test]
fn pours_leave_drills_and_other_layers_unchanged() {
    let mut s = pour_board(Connection::Thermal);
    let zoned = view(&s).fabrication_outputs().unwrap();
    let zones: Vec<_> = view(&s).zones().iter().map(|zone| zone.id).collect();
    s.apply(DELETE_ZONES, &json!({"zones":zones,"expected_revision":s.revision()})).unwrap();
    let plain = view(&s).fabrication_outputs().unwrap();
    assert_eq!(zoned.iter().map(|o| &o.name).collect::<Vec<_>>(), plain.iter().map(|o| &o.name).collect::<Vec<_>>());
    for (with, without) in zoned.iter().zip(&plain) {
        if with.name.ends_with("-Top.gbr") || with.name.ends_with("-Bottom.gbr") {
            assert_ne!(with.contents, without.contents);
            assert_eq!(without_pours(&with.contents), without.contents, "{}", with.name);
        } else {
            assert_eq!(with.contents, without.contents, "{}", with.name);
        }
    }
    assert!(zoned.iter().any(|o| o.name.ends_with("-PTH.drl") && o.contents.contains("T1C")), "the via is drilled");
}

/// SHA-256 of every output of `plain_board()` exported by upstream main af0c6376, before pours,
/// updated for #613: silkscreen strokes are written as continuous polylines. That drops repeated
/// moves from `Silkscreen_Top.gbr` but draws the same 261 strokes with the same apertures.
/// The baseline files declare generator version 0.1.0.
const MAIN_PLAIN_BOARD_SHA256: &str = "40104b0884b2824f419b97a57d4a20b23db7478e8d4d68657f2012a04eb7e63b";

/// The standard routed fixture with its rectangular outline and no zones or tracks.
fn plain_board() -> Session {
    let mut s = routed_fixture();
    outline(&mut s);
    s
}

/// A board without zones exports the same names and bytes after normalizing the generator version.
#[test]
fn boards_without_zones_export_exactly_as_before() {
    let version = env!("CARGO_PKG_VERSION");
    let gerber_version = format!("%TF.GenerationSoftware,PCBcraft,PCBcraft,{version}*%\n");
    let drill_version = format!("; #@! TF.GenerationSoftware,PCBcraft,PCBcraft,{version}\n");
    let mut hasher = Sha256::new();
    for output in view(&plain_board()).fabrication_outputs().unwrap() {
        let contents = output.contents.replacen(&gerber_version, "%TF.GenerationSoftware,PCBcraft,PCBcraft,0.1.0*%\n", 1);
        let contents = contents.replacen(&drill_version, "; #@! TF.GenerationSoftware,PCBcraft,PCBcraft,0.1.0\n", 1);
        hasher.update(output.name.as_bytes());
        hasher.update([0]);
        hasher.update(contents.as_bytes());
        hasher.update([0]);
    }
    assert_eq!(format!("{:x}", hasher.finalize()), MAIN_PLAIN_BOARD_SHA256);
}

/// Export writes only the fill DRC uses for the current board: a pending fill (also after an
/// edit makes the previous one stale), removed pours and a failed fill are refused, naming Pour
/// copper as the way to retry, without editing the board; a fill completed by DRC is exported.
#[test]
fn fabrication_writes_only_the_current_pour() {
    use std::sync::Arc;

    let mut s = notched_board();
    add_pours(&mut s, Connection::Solid, false);
    let params = json!({});
    let refused = |s: &mut Session, text: &str| {
        for error in [s.export_fabrication_archive(&params).unwrap_err(), s.execute(EXPORT_FABRICATION, &params).unwrap_err()] {
            assert!(matches!(&error, CommandError::Unavailable(message) if message.contains(text)), "{error:?} names {text:?}");
        }
    };
    let pending = "Copper zones are not poured for the current board yet. Use Pour copper";
    let revision = s.revision();
    let snapshot = s.snapshot().unwrap();
    assert_eq!(s.execute(INSPECT_FILL, &params).unwrap()["zone_fill"]["result"]["state"], "pending");
    refused(&mut s, pending);
    assert_eq!(s.execute(REFILL_ZONES, &params).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert!(file(&s.export_fabrication(&params).unwrap(), "-Top.gbr").contains("G36*"));
    assert_eq!(s.execute(UNFILL_ZONES, &params).unwrap()["zone_fill"]["result"]["state"], "unfilled");
    refused(&mut s, "Copper pours are removed. Use Pour copper");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()), "export and refusals edit nothing");

    s.execute(REFILL_ZONES, &params).unwrap();
    let back = copper_layers(&s)[1];
    route(&mut s, back, &[at(0, 30 * MM), at(2 * MM, 30 * MM)]).unwrap();
    refused(&mut s, pending);
    let v = view(&s);
    let _ = v.check_design(v.effective_rules().values);
    let drc_fill = v.filled_zones().unwrap().unwrap();
    assert!(s.export_fabrication(&params).is_ok(), "DRC poured the current board");
    assert!(Arc::ptr_eq(&drc_fill, &view(&s).filled_zones().unwrap().unwrap()));

    route(&mut s, back, &[at(0, 32 * MM), at(2 * MM, 32 * MM)]).unwrap();
    let job = s.prepare_zone_fill(view(&s).target, false).unwrap();
    assert!(s.fail_zone_fill(job.source(), "Kernel refused the pour.".into()));
    refused(&mut s, "Copper zones could not be poured: Kernel refused the pour. Use Pour copper to try again.");
}

/// A read-only session exports a board whose zones were never poured in one call (#1111). Pour
/// copper is out of scope there, so the command pours in memory, as `pcb.check_design` does, and
/// leaves the revision, history, shared snapshot and encoded project documents unchanged.
#[test]
fn read_only_export_pours_a_missing_fill_in_memory() {
    use crate::{SessionScope, persistence::encode_documents};
    use std::sync::Arc;

    let mut author = notched_board();
    add_pours(&mut author, Connection::Solid, false);
    let project = author.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let (revision, root) = (reader.revision(), reader.history_root_revision());
    let params = json!({});
    let state = |reader: &mut Session| reader.execute(INSPECT_FILL, &params).unwrap()["zone_fill"]["result"]["state"].clone();
    assert_eq!(state(&mut reader), "pending");
    assert!(matches!(reader.execute(REFILL_ZONES, &params), Err(CommandError::OutOfScope { .. })));

    let report = reader.execute(EXPORT_FABRICATION, &params).unwrap_or_else(|error| panic!("{error}"));
    let top = report["fabrication"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|output| output["name"].as_str().is_some_and(|name| name.ends_with("-Top.gbr")))
        .expect("top copper");
    assert!(top["contents"].as_str().unwrap().contains("G36*"), "the pour is written");
    assert_eq!(state(&mut reader), "ready");
    assert_eq!(reader.apply(EXPORT_FABRICATION, &params).unwrap(), revision);

    assert_eq!((reader.revision(), reader.history_root_revision()), (revision, root));
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// A saved output recipe takes the same read-only command path: the command pours a missing fill
/// in memory before it captures the run, so the captured run writes the pour. The archive entry
/// interactive hosts call still refuses the pending fill and starts no pour.
#[test]
fn read_only_recipe_export_pours_a_missing_fill_in_memory() {
    use crate::{SessionScope, board::output_recipe::SET_OUTPUT_RECIPE, persistence::encode_documents};
    use std::sync::Arc;
    const RECIPE: Uuid = Uuid::from_u128(0x525a);

    let mut author = notched_board();
    add_pours(&mut author, Connection::Solid, false);
    let content = full_recipe(&author, "kit");
    author.apply(SET_OUTPUT_RECIPE, &json!({"recipe": RECIPE, "expected_revision": author.revision(), "content": content})).unwrap();
    let project = author.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let (revision, root) = (reader.revision(), reader.history_root_revision());
    let params = json!({"recipe": RECIPE});
    let state = |reader: &mut Session| reader.execute(INSPECT_FILL, &json!({})).unwrap()["zone_fill"]["result"]["state"].clone();
    assert_eq!(state(&mut reader), "pending");

    let refused = reader.export_fabrication_archive(&params).map(|_| ()).unwrap_err().to_string();
    assert!(refused.contains("Copper zones are not poured for the current board yet."), "{refused}");
    assert_eq!(state(&mut reader), "pending");

    let report = reader.execute(EXPORT_FABRICATION, &params).unwrap_or_else(|error| panic!("{error}"));
    let top = report["fabrication"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|output| output["name"].as_str().is_some_and(|name| name.ends_with("-Top.gbr")))
        .expect("top copper");
    assert!(top["contents"].as_str().unwrap().contains("G36*"), "the pour is written");
    assert_eq!(report["fabrication"]["run"]["revision"], json!(revision));
    assert_eq!(state(&mut reader), "ready");

    assert_eq!((reader.revision(), reader.history_root_revision()), (revision, root));
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// The Manufacturing review opens a package with pours and draws their copper: the marks a pour
/// adds to each copper layer cover the analytic fill area of that layer, within the display
/// flattening of arcs.
#[test]
fn manufacturing_review_draws_pour_copper() {
    let marks = |s: &Session| -> Vec<Vec<review::Mark>> {
        let archive = s.export_fabrication_archive(&json!({})).unwrap();
        let review = review::Package::read(archive.bytes()).expect("Manufacturing opens the package");
        [review::LayerRole::TopCopper, review::LayerRole::BottomCopper]
            .map(|role| review.layers.iter().find(|layer| layer.role == role).unwrap().marks.clone())
            .into()
    };
    let polygon_area = |vertices: &[Point]| {
        let doubled: i128 = vertices
            .iter()
            .zip(vertices.iter().cycle().skip(1))
            .map(|(a, b)| i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(a.y_nm) * i128::from(b.x_nm))
            .sum();
        doubled as f64 / 2.
    };
    let before = marks(&notched_board());
    let s = pour_board(Connection::Thermal);
    let after = marks(&s);
    let v = view(&s);
    let frame = v.fabrication().unwrap().origin.frame();
    let fill = v.filled_zones().unwrap().unwrap();
    for (index, layer) in copper_layers(&s).into_iter().enumerate() {
        assert!(after[index].len() > before[index].len(), "pours add marks");
        let drawn: f64 = after[index][before[index].len()..]
            .iter()
            .map(|mark| match mark {
                review::Mark::Polygon(vertices) => polygon_area(vertices),
                other => panic!("a pour is drawn as polygons: {other:?}"),
            })
            .sum();
        let exact: f64 = fill
            .zones
            .iter()
            .filter(|zone| zone.layer == layer)
            .flat_map(|zone| &zone.islands)
            .flat_map(|island| island.region.boundaries().unwrap())
            .map(|boundary| {
                contour_area(&analytic(&boundary.outer, frame)).abs()
                    - boundary.holes.iter().map(|hole| contour_area(&analytic(hole, frame)).abs()).sum::<f64>()
            })
            .sum();
        assert!(drawn > 0. && (drawn - exact).abs() <= exact * 1e-4, "layer {index}: drawn {drawn} against {exact}");
    }
}

/// Set every zone's minimum width through the shared command, then pour copper again.
fn set_min_width(s: &mut Session, width_nm: i64) {
    for zone in view(s).zones().to_vec() {
        let options = Options { min_width_nm: width_nm, ..zone.options };
        s.apply(crate::board::zones::SET_ZONE, &json!({"zone":zone.id,"options":options,"expected_revision":s.revision()})).unwrap();
    }
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
}

/// #855: a short foreign track parallel to a zone edge, with its clearance edge exactly on that
/// edge, so its round ends touch the outline tangentially. DRC's export check reports the cusps
/// and export refuses them; with a 0.1 mm minimum width export trims them, so DRC reports
/// nothing and the same board exports, while the stored fill keeps them.
#[test]
fn a_minimum_width_lets_a_fill_touching_a_clearance_tangentially_export() {
    let mut s = notched_board();
    let front = copper_layers(&s)[0];
    let v = view(&s);
    let margin = v.effective_rules().values.clearance_nm + crate::board::fill::CLEARANCE_RESERVE_NM;
    let width = v.tracks()[0].width_nm;
    let bottom = 24 * MM;
    route(&mut s, front, &[at(15 * MM, bottom + width / 2 + margin), at(20 * MM, bottom + width / 2 + margin)]).unwrap();
    let points = [(13, 24), (24, 24), (24, 34), (13, 34)].map(|(x, y)| at(x * MM, y * MM));
    let options = Options { connection: Connection::Solid, ..Options::default() };
    s.apply(ADD_ZONE, &json!({"target":pad_target(&s, true),"layer":front,"points":points,"options":options,"expected_revision":s.revision()}))
        .unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert!(!fabrication_findings(&s).is_empty(), "DRC reports what export refuses");
    assert!(s.export_fabrication(&json!({})).is_err());
    let untrimmed: Vec<_> = view(&s).filled_zones().unwrap().unwrap().zones[0].islands.iter().map(|island| island.region.clone()).collect();

    set_min_width(&mut s, 100_000);
    let fill = view(&s).filled_zones().unwrap().unwrap();
    let stored: Vec<_> = fill.zones[0].islands.iter().map(|island| island.region.clone()).collect();
    assert_eq!(stored, untrimmed, "refill keeps the fill as computed");
    assert!(fabrication_findings(&s).is_empty(), "{:#?}", fabrication_findings(&s));
    let report = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    assert!(report["fabrication"].get("trimmed_islands").is_none(), "{}", report["fabrication"]["trimmed_islands"]);
}

/// The 500 nm strip of the refusal test above is a neck narrower than the minimum width. The
/// stored fill and the editor keep it; export leaves it out of the copper file, keeps the wide
/// copper on either side, and DRC's export check passes the board.
#[test]
fn a_minimum_width_trims_a_strip_export_would_refuse() {
    let (mut s, front, edge) = strip_board(500);
    assert_eq!(fabrication_findings(&s).len(), 1);
    assert!(s.export_fabrication(&json!({})).is_err());
    let strip = at(edge + 250, 5 * MM);
    let wide = at(20 * MM, 30 * MM);
    set_min_width(&mut s, 100_000);
    let fill = view(&s).filled_zones().unwrap().unwrap();
    let front_islands: Vec<_> = fill.zones.iter().filter(|zone| zone.layer == front).flat_map(|zone| &zone.islands).collect();
    let stored = |p: Point| front_islands.iter().any(|island| island.region.contains([p.x_nm, p.y_nm]).unwrap() == Some(true));
    assert!(stored(strip), "the editor still shows the strip");
    assert!(stored(wide));
    assert!(fabrication_findings(&s).is_empty(), "{:#?}", fabrication_findings(&s));

    let output = view(&s).fabrication().unwrap();
    let frame = output.origin.frame();
    let (pours, _) = read_copper(&s, &copper(&output.files, true), frame);
    let written = |p: Point| {
        let p = frame.to_output(p);
        pours.iter().any(|(contours, _)| inside(contours, [p.x_nm as f64, p.y_nm as f64]))
    };
    assert!(!written(strip), "the exported zone has no strip");
    assert!(written(wide));
    assert!(output.trimmed_islands.is_empty(), "a trimmed neck leaves no island out: {:?}", output.trimmed_islands);
}

/// Review of #855: a standalone island exactly as wide as the zone's minimum width, at an even
/// and an odd width, is written to the copper file. DRC reports no fabrication finding, export
/// leaves no island out, and the island's middle lies inside the written pour.
#[test]
fn a_standalone_island_exactly_the_minimum_width_is_written() {
    for width in [100_000, 100_001] {
        let mut s = notched_board();
        let back = copper_layers(&s)[1];
        let points = [(19 * MM, 30 * MM), (21 * MM, 30 * MM), (21 * MM, 30 * MM + width), (19 * MM, 30 * MM + width)].map(|(x, y)| at(x, y));
        let options = Options { connection: Connection::Solid, min_width_nm: width, ..Options::default() };
        let target = pad_target(&s, true);
        s.apply(ADD_ZONE, &json!({"target":target,"layer":back,"points":points,"options":options,"expected_revision":s.revision()})).unwrap();
        assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
        assert!(fabrication_findings(&s).is_empty(), "width {width}: {:#?}", fabrication_findings(&s));

        let output = view(&s).fabrication().unwrap();
        assert!(output.trimmed_islands.is_empty(), "width {width}: {:?}", output.trimmed_islands);
        let frame = output.origin.frame();
        let (pours, _) = read_copper(&s, &copper(&output.files, false), frame);
        let middle = frame.to_output(at(20 * MM, 30 * MM + width / 2));
        assert!(
            pours.iter().any(|(contours, _)| inside(contours, [middle.x_nm as f64, middle.y_nm as f64])),
            "width {width}: the island is written to the bottom copper file"
        );
    }
}

/// A zone with no part as wide as its minimum width keeps its island in the stored fill, but
/// export leaves it out and reports it with the zone, net, layer, location and area.
#[test]
fn export_reports_an_island_the_minimum_width_leaves_out() {
    let mut s = notched_board();
    let back = copper_layers(&s)[1];
    let points = [(19_000, 30_000), (21_000, 30_000), (21_000, 30_050), (19_000, 30_050)].map(|(x, y)| at(x * 1_000, y * 1_000));
    let options = Options { connection: Connection::Solid, min_width_nm: 100_000, ..Options::default() };
    let target = pad_target(&s, true);
    s.apply(ADD_ZONE, &json!({"target":target,"layer":back,"points":points,"options":options,"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    let v = view(&s);
    let zone = v.zones()[0].clone();
    let fill = v.filled_zones().unwrap().unwrap();
    assert_eq!(fill.zones[0].islands.len(), 1, "the stored fill keeps the narrow island");
    let layer = v.layers().into_iter().find(|layer| layer.id == back).unwrap().name;
    assert!(fabrication_findings(&s).is_empty(), "{:#?}", fabrication_findings(&s));

    let report = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    let trimmed = report["fabrication"]["trimmed_islands"].as_array().unwrap();
    let [island] = trimmed.as_slice() else { panic!("{trimmed:?}") };
    assert_eq!(island["zone"], json!(zone.id));
    assert_eq!(island["net"], json!(zone.net));
    assert_eq!(island["layer"], json!(back));
    assert!((island["at"]["x_nm"].as_i64().unwrap() - 20 * MM).abs() < 1_000, "{island}");
    assert!((island["at"]["y_nm"].as_i64().unwrap() - 30_025_000).abs() < 1_000, "{island}");
    assert!(island["area_nm2"].as_u64().unwrap() > 0);
    let message = island["message"].as_str().unwrap();
    for part in [layer.as_str(), &zone.id.to_string(), "0.1000 mm", "The editor still shows it."] {
        assert!(message.contains(part), "{message} names {part:?}");
    }
    let files = report["fabrication"]["files"].as_array().unwrap();
    let bottom = files.iter().find(|file| file["name"].as_str().unwrap().ends_with("-Bottom.gbr")).unwrap();
    assert!(!bottom["contents"].as_str().unwrap().contains("G36*"), "the island is not written");

    // An export that writes no bottom copper file reports nothing left out of one.
    let board = s.project().unwrap().board_target().unwrap().board;
    let front = copper_layers(&s)[0];
    let configuration = json!({"board": board, "name": "Top only", "file_stem": "top", "units": "mm", "gerber_layers": [front], "drill": false});
    let report = s.execute(EXPORT_FABRICATION, &json!({"board": board, "configuration": configuration})).unwrap();
    assert!(report["fabrication"].get("trimmed_islands").is_none(), "{:?}", report["fabrication"]["trimmed_islands"]);
}

/// A board with no zones but an outline, whose two leftmost `ACCEPTED` pads (about 8 mm apart,
/// with no track between them) are joined by one top-copper zone: a 3 mm box around each pad
/// and a straight bar `neck_nm` wide between the boxes, clear of the other nets' pads. Returns
/// the poured board, the zone and the two pads' copper addresses and centres.
fn dumbbell_board(neck_nm: i64) -> (Session, uuid::Uuid, [(String, Point); 2]) {
    let mut s = routed_fixture();
    let rectangle = [(-5, -5), (25, -5), (25, 10), (-5, 10)].map(|(x, y)| at(x * MM, y * MM));
    add_fabrication_drawing(&mut s, LayerPurpose::Outline, &rectangle, true);
    let front = copper_layers(&s)[0];
    let mut pads: Vec<_> = view(&s)
        .footprints()
        .flat_map(|footprint| {
            let id = footprint.id.clone();
            footprint
                .pads
                .into_iter()
                .filter(|pad| pad.net.as_deref() == Some("ACCEPTED"))
                .map(move |pad| (format!("{id}:{}", pad.number), pad.center))
        })
        .collect();
    pads.sort_by_key(|(_, center)| center.x_nm);
    let [(_, a), (_, b), ..] = pads[..] else { panic!("{pads:?}") };
    assert_eq!(a.y_nm, b.y_nm, "the fixture places the resistors in a row");
    let (half, y) = (1_500_000, a.y_nm);
    let (top, bottom) = (y + 1_000_000, y + 1_000_000 + neck_nm);
    let points = [
        (a.x_nm - half, y - half),
        (a.x_nm + half, y - half),
        (a.x_nm + half, top),
        (b.x_nm - half, top),
        (b.x_nm - half, y - half),
        (b.x_nm + half, y - half),
        (b.x_nm + half, y + half),
        (b.x_nm - half, y + half),
        (b.x_nm - half, bottom),
        (a.x_nm + half, bottom),
        (a.x_nm + half, y + half),
        (a.x_nm - half, y + half),
    ]
    .map(|(x, y)| at(x, y));
    let options = Options { connection: Connection::Solid, ..Options::default() };
    s.apply(ADD_ZONE, &json!({"target":pad_target(&s, true),"layer":front,"points":points,"options":options,"expected_revision":s.revision()}))
        .unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    let zone = view(&s).zones()[0].id;
    let mut pads = pads.into_iter();
    (s, zone, [pads.next().unwrap(), pads.next().unwrap()])
}

/// The design check's findings of one kind at the authored rules.
fn findings_of(s: &Session, kind: crate::board::drc::Kind) -> Vec<crate::board::drc::Violation> {
    let v = view(s);
    v.check_design(v.effective_rules().values).violations.into_iter().filter(|f| f.kind == kind).collect()
}

/// #855: two pads joined only through a 0.3 mm neck of one pour island. A 0.4 mm minimum width
/// cuts the neck in the fabricated copper, so DRC reports the pad the trim cuts off, with the
/// zone, layer, pad and location, the resumable check agrees, and export refuses the zone. With
/// a 0.2 mm width the neck survives the trim, DRC is clean and the board exports.
#[test]
fn a_minimum_width_that_cuts_a_pad_off_is_reported_and_refused() {
    use crate::board::drc::Kind::FabricationTrimDisconnects;
    let (mut s, zone, pads) = dumbbell_board(300_000);
    let fill = view(&s).filled_zones().unwrap().unwrap();
    assert_eq!(fill.zones[0].islands.len(), 1, "one island joins both pads in the editor");
    assert!(findings_of(&s, FabricationTrimDisconnects).is_empty(), "no width, no trim");

    set_min_width(&mut s, 400_000);
    let findings = findings_of(&s, FabricationTrimDisconnects);
    let [finding] = findings.as_slice() else { panic!("{findings:#?}") };
    let (pad, center) = pads.iter().find(|(name, _)| finding.items == [zone.to_string(), name.clone()]).unwrap_or_else(|| panic!("{finding:#?}"));
    assert!((finding.at.x_nm - center.x_nm).abs() < 10_000 && (finding.at.y_nm - center.y_nm).abs() < 10_000, "{finding:#?}");
    let front = copper_layers(&s)[0];
    let layer = view(&s).layers().into_iter().find(|layer| layer.id == front).unwrap().name;
    for part in [layer.as_str(), pad.as_str(), "0.4000 mm", " mm to the rest"] {
        assert!(finding.message.contains(part), "{} names {part:?}", finding.message);
    }
    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(256) {}
    let resumed: Vec<_> = job.take_report().unwrap().violations.into_iter().filter(|f| f.kind == FabricationTrimDisconnects).collect();
    assert_eq!(json!(resumed), json!(findings));

    let error = s.export_fabrication(&json!({})).unwrap_err().to_string();
    for part in ["ACCEPTED", layer.as_str(), &zone.to_string(), pad.as_str(), "minimum width of 0.4000 mm", "No fabrication files were generated."] {
        assert!(error.contains(part), "{error} names {part:?}");
    }

    set_min_width(&mut s, 200_000);
    assert!(findings_of(&s, FabricationTrimDisconnects).is_empty(), "{:#?}", findings_of(&s, FabricationTrimDisconnects));
    assert!(fabrication_findings(&s).is_empty(), "{:#?}", fabrication_findings(&s));
    s.export_fabrication(&json!({})).unwrap();
}
/// Each object a read-back Gerber file draws, as its aperture function and attributes with
/// its geometry in command order, sorted so that object order does not matter but vertex
/// order and the attribute-to-geometry association do. Aperture codes are replaced by the
/// apertures they select, so two files that number their apertures differently still match.
fn gerber_objects(read: &ReadGerber) -> Vec<String> {
    let mut regions = read.regions.iter();
    let mut objects: Vec<String> = read
        .objects
        .iter()
        .zip(&read.drawn)
        .map(|(attributes, drawn)| {
            let geometry = match *drawn {
                Drawn::Flash(at, code) => match read.apertures.get(&code) {
                    Some(aperture) => format!("flash {at:?} {aperture:?}"),
                    None => format!("flash {at:?} {:?}", read.rounded[&code]),
                },
                Drawn::Stroke(from, to, code) => format!("stroke {from:?} {to:?} {:?}", read.apertures[&code]),
                Drawn::Region => format!("region {:?}", regions.next().unwrap()),
                // The read-back keeps no arc geometry; this comparison has no circular tracks.
                Drawn::Arc => "arc".to_owned(),
                Drawn::Pour(index) => format!("pour {:?}", read.pours[index]),
            };
            format!("{attributes:?} {geometry}")
        })
        .collect();
    objects.sort();
    objects
}

/// One ACCEPTED zone on both copper layers writes the same copper files as the two identical
/// one-layer zones it replaces: each layer's pour comes from that layer's own fill (#1062).
#[test]
fn a_zone_on_both_layers_writes_the_copper_of_one_zone_per_layer() {
    let separate = pour_board(Connection::Thermal);
    let mut shared = notched_board();
    let layers = copper_layers(&shared);
    let (accepted, other) = (pad_target(&shared, true), pad_target(&shared, false));
    let around = [(-10, -10), (30, -10), (30, 40), (-10, 40)].map(|(x, y)| at(x * MM, y * MM));
    let small = [(10, 8), (22, 8), (22, 16), (10, 16)].map(|(x, y)| at(x * MM, y * MM));
    let options = |priority| Options { connection: Connection::Thermal, priority, ..Options::default() };
    shared
        .apply(ADD_ZONE, &json!({"target":accepted,"layers":layers,"points":around,"options":options(0),"expected_revision":shared.revision()}))
        .unwrap();
    shared
        .apply(ADD_ZONE, &json!({"target":other,"layer":layers[0],"points":small,"options":options(1),"expected_revision":shared.revision()}))
        .unwrap();
    assert_eq!(shared.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert_eq!(view(&shared).zones().len(), 2);
    let (expected, written) = (view(&separate).fabrication().unwrap(), view(&shared).fabrication().unwrap());
    // The two boards allocate their objects differently, so the writer can emit the same
    // objects in another order; compare each file's complete objects as a multiset.
    for copper in [TOP_COPPER, BOTTOM[0]] {
        assert_eq!(gerber_objects(&read_gerber(&written.files, copper)), gerber_objects(&read_gerber(&expected.files, copper)), "{}", copper.0);
    }
    let fill = view(&shared).filled_zones().unwrap().unwrap();
    let both = view(&shared).zones().iter().find(|zone| zone.layers.len() == 2).unwrap().id;
    let mut poured: Vec<_> = fill.zones.iter().filter(|zone| zone.id == both && !zone.islands.is_empty()).map(|zone| zone.layer).collect();
    poured.sort();
    let mut sorted = layers;
    sorted.sort();
    assert_eq!(poured, sorted);
}

/// The dumbbell's neck is cut on top copper, but each pad drops through a via into one wide
/// bottom pour of the same net, so the trimmed copper still joins the pads: no finding, and
/// the board exports. Through-hole pads join their layers the same way, by physical root.
#[test]
fn a_trim_cut_bridged_through_another_layer_is_not_reported() {
    use crate::board::drc::Kind::FabricationTrimDisconnects;
    let (mut s, _, pads) = dumbbell_board(300_000);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    for (_, pad) in &pads {
        let via = at(pad.x_nm, pad.y_nm - MM);
        route_with_vias(&mut s, front, &[*pad, via, at(pad.x_nm, pad.y_nm - 1_200_000)], &[(1, back)]).unwrap();
    }
    let (a, b) = (pads[0].1, pads[1].1);
    let points = [
        (a.x_nm - 1_500_000, a.y_nm - 1_500_000),
        (b.x_nm + 1_500_000, a.y_nm - 1_500_000),
        (b.x_nm + 1_500_000, a.y_nm + 1_500_000),
        (a.x_nm - 1_500_000, a.y_nm + 1_500_000),
    ]
    .map(|(x, y)| at(x, y));
    let options = Options { connection: Connection::Solid, ..Options::default() };
    s.apply(ADD_ZONE, &json!({"target":pad_target(&s, true),"layer":back,"points":points,"options":options,"expected_revision":s.revision()}))
        .unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    set_min_width(&mut s, 400_000);
    assert!(findings_of(&s, FabricationTrimDisconnects).is_empty(), "{:#?}", findings_of(&s, FabricationTrimDisconnects));
    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(256) {}
    assert!(!job.take_report().unwrap().counts.contains_key(&FabricationTrimDisconnects));
    s.export_fabrication(&json!({})).unwrap();
}

/// A track with no net crosses the dumbbell's neck, so the stored fill already has two
/// islands, one per pad. The trim cannot be blamed for that split: nothing is reported.
#[test]
fn a_split_already_in_the_stored_fill_is_not_reported() {
    use crate::board::drc::Kind::FabricationTrimDisconnects;
    let (mut s, _, pads) = dumbbell_board(300_000);
    let front = copper_layers(&s)[0];
    let (a, b) = (pads[0].1, pads[1].1);
    let x = (a.x_nm + b.x_nm) / 2;
    route(&mut s, front, &[at(x, a.y_nm + 600_000), at(x, a.y_nm + 1_700_000)]).unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    assert_eq!(view(&s).filled_zones().unwrap().unwrap().zones[0].islands.len(), 2, "the stored fill is split");
    set_min_width(&mut s, 400_000);
    assert!(findings_of(&s, FabricationTrimDisconnects).is_empty(), "{:#?}", findings_of(&s, FabricationTrimDisconnects));
    s.export_fabrication(&json!({})).unwrap();
}

/// The zone export check of a board with several pour islands and a minimum width runs one
/// trimmed island per step. Dropping the job between islands publishes no report and leaves
/// the document, revision and stored fill as they were; a new job then completes normally,
/// yielding once more between the last island and the connection check.
#[test]
fn the_design_check_yields_between_trimmed_islands_and_can_be_dropped() {
    let mut s = pour_board(Connection::Solid);
    set_min_width(&mut s, 100_000);
    let islands: usize = view(&s).filled_zones().unwrap().unwrap().zones.iter().map(|zone| zone.islands.len()).sum();
    assert!(islands > 1, "{islands}");
    let (revision, snapshot) = (s.revision(), s.snapshot().unwrap());
    let (generation, fill) = view(&s).completed_zone_fill().unwrap();

    let mut job = s.design_check_job(&json!({})).unwrap();
    let mut seen = Vec::new();
    loop {
        assert!(!job.step(256), "the job finished before yielding inside the zone check");
        assert!(job.take_report().is_none());
        let progress = job.progress();
        if progress.stage == "Dimensions and shorts" && progress.completed > 0 {
            seen.push((progress.completed, progress.total));
            if seen.len() == 2 {
                break;
            }
        }
    }
    assert_eq!(seen, [(1, islands + 1), (2, islands + 1)], "one trimmed island per step, then the connection check");
    drop(job);
    assert_eq!(s.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    let (current_generation, current_fill) = view(&s).completed_zone_fill().unwrap();
    assert_eq!(current_generation, generation);
    assert!(std::sync::Arc::ptr_eq(&current_fill, &fill));

    // The connection check starts a step of its own after the last trimmed island.
    let mut next = s.design_check_job(&json!({})).unwrap();
    let mut after_last_island = false;
    while !next.step(256) {
        let progress = next.progress();
        after_last_island |= progress.stage == "Dimensions and shorts" && (progress.completed, progress.total) == (islands, islands + 1);
    }
    assert!(after_last_island, "the job yielded between the last trimmed island and the connection check");
    assert_eq!(json!(next.take_report().unwrap()), s.check_design(&json!({})).unwrap());
}

/// Review of #855: thermal spokes exactly as wide as the zone's minimum width survive export.
/// The middles of the thermal gaps beside the `ACCEPTED` pads that hold spoke copper in the
/// top copper file at width 0 still do with the width equal to the spoke width; DRC reports
/// no trim disconnect, export succeeds and leaves no island out.
#[test]
fn a_minimum_width_equal_to_the_spoke_width_keeps_the_spokes_in_export() {
    use crate::board::drc::Kind::FabricationTrimDisconnects;
    let mut s = pour_board(Connection::Thermal);
    let front = copper_layers(&s)[0];
    let options = view(&s).zones().iter().find(|zone| zone.on_layer(front)).unwrap().options.clone();
    let (spoke, gap) = (options.spoke_width_nm, options.thermal_gap_nm);
    let probes: Vec<Point> = view(&s)
        .footprints()
        .flat_map(|footprint| footprint.pads)
        .filter(|pad| pad.net.as_deref() == Some("ACCEPTED"))
        .filter_map(|pad| pad.copper)
        .flat_map(|corners| {
            let (x0, x1) = (corners.iter().map(|c| c.x_nm).min().unwrap(), corners.iter().map(|c| c.x_nm).max().unwrap());
            let (y0, y1) = (corners.iter().map(|c| c.y_nm).min().unwrap(), corners.iter().map(|c| c.y_nm).max().unwrap());
            let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
            [at(x1 + gap / 2, cy), at(x0 - gap / 2, cy), at(cx, y1 + gap / 2), at(cx, y0 - gap / 2)]
        })
        .collect();
    let written = |s: &Session| -> Vec<Point> {
        let output = view(s).fabrication().unwrap();
        assert!(output.trimmed_islands.is_empty(), "{:?}", output.trimmed_islands);
        let frame = output.origin.frame();
        let (pours, _) = read_copper(s, &copper(&output.files, true), frame);
        probes
            .iter()
            .copied()
            .filter(|&p| {
                let p = frame.to_output(p);
                pours.iter().any(|(contours, _)| inside(contours, [p.x_nm as f64, p.y_nm as f64]))
            })
            .collect()
    };
    let spokes = written(&s);
    assert!(!spokes.is_empty(), "the thermal pads have spokes on top copper");

    set_min_width(&mut s, spoke);
    assert!(view(&s).zones().iter().all(|zone| zone.options.warnings().is_empty()), "a width equal to the spoke width does not warn");
    assert!(findings_of(&s, FabricationTrimDisconnects).is_empty(), "{:#?}", findings_of(&s, FabricationTrimDisconnects));
    assert_eq!(written(&s), spokes, "every spoke is still written");
}

/// Adding circular tracks invalidates the cached zone fill until Pour copper runs again; drill-only
/// recipes stay available while copper export refuses stale pours. After Refill zones, copper
/// fabrication emits both native circular track strokes and the current arc-aware zone regions,
/// keeps pad and pour net attributes while omitting routed .N, and opens in Manufacturing review.
#[test]
fn circular_tracks_require_current_zone_pour_and_export_after_refill() {
    use crate::board::arc::{ArcTrack, Direction, SET_ARCS};
    use std::sync::Arc;

    let mut s = pour_board(Connection::Solid);
    let board = view(&s).target.board;
    let [top, _] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa1c0),
        layer: top,
        width_nm: 200_000,
        center: at(16 * MM, 27 * MM),
        start: at(19 * MM, 27 * MM),
        end: at(16 * MM, 30 * MM),
        direction: Direction::Clockwise,
    };
    s.apply(SET_ARCS, &json!({"board": board, "expected_revision": s.revision(), "arcs": [arc]})).unwrap();

    let params = json!({"board": board});
    let revision = s.revision();
    let snapshot = s.snapshot().unwrap();
    assert_eq!(s.execute(INSPECT_FILL, &params).unwrap()["zone_fill"]["result"]["state"], "pending");
    let pending = "Copper zones are not poured for the current board yet. Use Pour copper";
    for error in [s.export_fabrication_archive(&params).unwrap_err(), s.execute(EXPORT_FABRICATION, &params).unwrap_err()] {
        assert!(matches!(&error, CommandError::Unavailable(message) if message.contains(pending)), "{error:?}");
    }
    let drill_only = json!({
        "board": board,
        "configuration": {
            "name": "Drill",
            "board": board,
            "units": "mm",
            "file_stem": "drill",
            "gerber_layers": [],
            "drill": true,
        },
    });
    let drill_files = s.export_fabrication(&drill_only).unwrap();
    assert_eq!(drill_files.len(), 1);
    assert!(drill_files[0].name.ends_with(".drl"));
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()), "refusal and drill-only export edit nothing");

    assert_eq!(s.execute(REFILL_ZONES, &params).unwrap()["zone_fill"]["result"]["state"], "ready");
    let outputs = view(&s).fabrication_outputs().unwrap();
    let read = read_gerber(&outputs, TOP_COPPER);
    assert_eq!(
        read.arcs,
        [ReadArc { start: at(19 * MM, -27 * MM), end: at(16 * MM, -30 * MM), center: at(16 * MM, -27 * MM), clockwise: true, width: 200_000 }]
    );
    assert!(!read.pours.is_empty(), "arc-aware zone pours are emitted on top copper");
    let routed_nets: Vec<_> = read
        .objects
        .iter()
        .zip(&read.drawn)
        .filter(|(_, drawn)| matches!(drawn, Drawn::Stroke(..) | Drawn::Arc))
        .map(|((_, object), _)| object.net.as_deref())
        .collect();
    assert!(!routed_nets.is_empty());
    assert!(routed_nets.iter().all(Option::is_none), "routed .N stays omitted on arc boards: {routed_nets:?}");
    let pour_nets: Vec<_> = read
        .objects
        .iter()
        .zip(&read.drawn)
        .filter(|(_, drawn)| matches!(drawn, Drawn::Pour(_)))
        .map(|((_, object), _)| object.net.as_deref())
        .collect();
    assert!(!pour_nets.is_empty());
    assert!(pour_nets.iter().all(|net| net.is_some_and(|name| !name.is_empty())), "pour regions keep authored net names: {pour_nets:?}");
    assert!(read.objects.iter().filter(|(function, _)| *function == Some("SMDPad,CuDef")).all(|(_, object)| object.net.is_some()));

    let archive = s.export_fabrication_archive(&params).unwrap();
    let package = review::Package::read(archive.bytes()).expect("Manufacturing opens arc+pour package");
    let top_layer = package.layers.iter().find(|layer| layer.role == review::LayerRole::TopCopper).unwrap();
    assert!(top_layer.marks.iter().any(|mark| matches!(mark, review::Mark::Stroke { diameter_nm: 200_000, .. })));
    assert!(top_layer.marks.iter().any(|mark| matches!(mark, review::Mark::Polygon(_))));
}
