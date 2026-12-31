//! Bounded native timings for walkaround and shove around native circular copper (#780).
//! The same saved archive runs on either revision; a revision whose router refuses arc
//! boards records that refusal instead of timings.
use pcbcraft_engine::{
    ADD_DRAWING, ADD_TRACKS, CommandError, INITIALIZE_BOARD_SETUP, Session,
    board::{
        arc::{ArcTrack, Direction, SET_ARCS, UNSUPPORTED},
        geometry::Contour,
        route::{MAX_BUDGET, Mode, Outcome, Plan, Posture, Request},
        setup::LayerPurpose,
    },
    persistence::{decode_packed, encode_packed},
    schematic::Point,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    hint::black_box,
    io::Write,
    time::Instant,
};
use uuid::Uuid;

const MM: i64 = 1_000_000;
/// Sixteen right semicircles in a 4 x 4 field on the front copper layer.
const FIELD: i64 = 4;
const ARC_WIDTH: i64 = 200_000;
const ROUTE_WIDTH: i64 = 250_000;
const RAIL_WIDTH: i64 = 500_000;
const CLEARANCE: f64 = 200_000.;
/// Shared arc contact tolerance for equality at the clearance rule.
const TOLERANCE: f64 = 1e-6;
/// The shove case sits below the field, clear of every field arc.
const SHOVE_Y: i64 = 60 * MM;
const ROUTES: i64 = 8;

fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Field arcs on the front layer, then the cap beside the shove rail.
fn arcs(front: Uuid) -> Vec<ArcTrack> {
    let mut arcs = Vec::new();
    for i in 0..FIELD {
        for j in 0..FIELD {
            let center = point(10 * MM + 8 * MM * i, 10 * MM + 8 * MM * j);
            arcs.push(ArcTrack {
                id: Uuid::from_u128((i * FIELD + j + 1) as u128),
                layer: front,
                width_nm: ARC_WIDTH,
                center,
                start: point(center.x_nm, center.y_nm - 2 * MM),
                end: point(center.x_nm, center.y_nm + 2 * MM),
                direction: Direction::Clockwise,
            });
        }
    }
    // Bulges toward the rail on y = SHOVE_Y, inside the band it must leave for the route.
    arcs.push(ArcTrack {
        id: Uuid::from_u128(0xa1),
        layer: front,
        width_nm: ARC_WIDTH,
        center: point(6_500_000, SHOVE_Y - 1_300_000),
        start: point(6_100_000, SHOVE_Y - 1_300_000),
        end: point(6_900_000, SHOVE_Y - 1_300_000),
        direction: Direction::Counterclockwise,
    });
    arcs
}

/// Generate the input through ordinary board commands and the production archive writer.
fn fixture() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true}))?;
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()}))?;
    let (target, outline, front) = {
        let project = session.project().ok_or("missing project")?;
        let target = project.board_target().ok_or("missing board")?;
        let view = project.board_view(target).ok_or("missing board view")?;
        let layers = view.layers();
        let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).ok_or("missing outline layer")?.id;
        let front = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper).ok_or("missing copper layer")?.id;
        (target, outline, front)
    };
    let corners = [point(-2 * MM, -2 * MM), point(50 * MM, -2 * MM), point(50 * MM, 70 * MM), point(-2 * MM, 70 * MM)];
    session.apply(ADD_DRAWING, &json!({"layer":outline,"points":corners,"closed":true,"expected_revision":session.revision()}))?;
    let rail = [point(0, SHOVE_Y), point(10 * MM, SHOVE_Y)];
    session.apply(ADD_TRACKS, &json!({"layer":front,"width_nm":RAIL_WIDTH,"points":rail,"expected_revision":session.revision()}))?;
    session.apply(SET_ARCS, &json!({"board":target.board,"arcs":arcs(front),"expected_revision":session.revision()}))?;
    Ok(encode_packed(session.snapshot().ok_or("missing fixture snapshot")?)?)
}

/// Capture only the service interval. Assertions and result destruction happen afterward.
fn timed<T>(samples: &mut BTreeMap<&str, Vec<f64>>, key: &'static str, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = black_box(run());
    samples.entry(key).or_default().push(start.elapsed().as_secs_f64() * 1_000.);
    value
}

/// A revision that predates arc-aware routing refuses with the shared arc message.
fn is_arc_refusal(error: &CommandError) -> bool {
    matches!(error, CommandError::Unavailable(message) if message == UNSUPPORTED)
}

fn request(mode: Mode, layer: Uuid, head: Point, target: Point, width_nm: i64) -> Request {
    Request {
        mode,
        merge_same_net: false,
        fixed: Vec::new(),
        replacements: Vec::new(),
        via_moves: Vec::new(),
        head,
        target,
        layer,
        origin: None,
        width_nm,
        posture: Posture::Diagonal,
        flipped: false,
        previous: Vec::new(),
    }
}

/// Smallest copper gap from a path to any arc on its layer, measured against the exact sweep.
fn arc_gap(points: &[Point], width_nm: i64, layer: Uuid, arcs: &[ArcTrack]) -> Result<f64, Box<dyn std::error::Error>> {
    let mut gap = f64::INFINITY;
    for arc in arcs.iter().filter(|arc| arc.layer == layer) {
        let sweep = Contour::circular(arc)?;
        for leg in points.windows(2) {
            gap = gap.min(Contour::segment(leg[0], leg[1], width_nm)?.gap(&sweep));
        }
    }
    Ok(gap)
}

/// Commit through the shared transaction on a fresh session and require the exhaustive
/// reference to find no clearance or net conflict involving the new or moved copper.
fn commit(session: &mut Session, params: Value) -> Result<(), Box<dyn std::error::Error>> {
    let before: BTreeSet<_> = {
        let project = session.project().ok_or("missing project")?;
        let view = project.board_view(project.board_target().ok_or("missing board")?).ok_or("missing board view")?;
        view.tracks().iter().map(|t| (t.id, t.start.x_nm, t.start.y_nm, t.end.x_nm, t.end.y_nm)).collect()
    };
    session.apply(ADD_TRACKS, &params)?;
    let project = session.project().ok_or("missing project")?;
    let target = project.board_target().ok_or("missing board")?;
    let view = project.board_view(target).ok_or("missing board view")?;
    let changed: BTreeSet<String> = view
        .tracks()
        .iter()
        .filter(|t| !before.contains(&(t.id, t.start.x_nm, t.start.y_nm, t.end.x_nm, t.end.y_nm)))
        .map(|t| t.id.to_string())
        .collect();
    let query = session.clearance_query_with_rules(target, &json!({}))?;
    for decision in query.exhaustive_pairs().decisions {
        let first = decision.first.map(|i| query.objects()[i].name.as_str()).unwrap_or_default();
        let second = query.objects()[decision.second].name.as_str();
        if (decision.clearance_violation || decision.conflicting_nets) && (changed.contains(first) || changed.contains(second)) {
            return Err(format!("committed copper violates clearance: {first} / {second}").into());
        }
    }
    Ok(())
}

/// Measure obstacle preparation, eight front-layer walkaround plans through the arc field, the
/// same eight requests on the arc-free back layer, one shove beside a fixed arc, and both commits.
fn measure(bytes: &[u8], iterations: usize, revision: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let project = decode_packed(bytes)?.project;
    let target = project.board_target().ok_or("missing board")?;
    let view = project.board_view(target).ok_or("missing board view")?;
    let arcs = view.arc_tracks().to_vec();
    let rail = view.tracks().first().ok_or("missing rail")?.clone();
    let copper: Vec<_> = view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
    let [front, back, ..] = copper[..] else { return Err("fixture needs two copper layers".into()) };
    if arcs.len() != (FIELD * FIELD + 1) as usize || rail.layer != front {
        return Err("fixture has the wrong arcs or rail".into());
    }
    let routes: Vec<_> = (0..ROUTES).map(|k| (point(2 * MM, 10 * MM + 4 * MM * k + MM), point(46 * MM, 10 * MM + 4 * MM * k + MM))).collect();
    let shove = request(Mode::Shove, front, point(2 * MM, SHOVE_Y + 2 * MM), point(8 * MM, SHOVE_Y + 100_000), ROUTE_WIDTH);
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let probe = session.clearance_query_with_rules(target, &json!({})).and_then(|probe| {
        session.plan_route(&probe, &request(Mode::Walkaround, front, routes[0].0, routes[0].1, ROUTE_WIDTH), MAX_BUDGET, &|| false)
    });
    let refused = match probe {
        Ok(_) => false,
        Err(error) if is_arc_refusal(&error) => true,
        Err(error) => return Err(error.into()),
    };
    let mut samples = BTreeMap::new();
    let mut first: Option<(Vec<Plan>, Vec<Plan>, Plan)> = None;
    for iteration in 0..iterations {
        if refused {
            break;
        }
        let mut session = Session::default();
        session.open_snapshot(project.clone());
        let query = timed(&mut samples, "arc.route.prepare", || session.clearance_query_with_rules(target, &json!({})))?;
        let plan = |layer: Uuid, (head, goal): (Point, Point)| {
            session.plan_route(&query, &request(Mode::Walkaround, layer, head, goal, ROUTE_WIDTH), MAX_BUDGET, &|| false)
        };
        let front_plans =
            timed(&mut samples, "arc.walkaround.front_8", || routes.iter().map(|route| plan(front, *route)).collect::<Result<Vec<_>, _>>())?;
        let back_plans =
            timed(&mut samples, "arc.walkaround.back_8", || routes.iter().map(|route| plan(back, *route)).collect::<Result<Vec<_>, _>>())?;
        let shoved = timed(&mut samples, "arc.shove.plan", || session.plan_route(&query, &shove, MAX_BUDGET, &|| false))?;
        for (route, plan) in routes.iter().zip(&front_plans) {
            if plan.outcome != Outcome::Reached || plan.points.first() != Some(&route.0) || plan.points.last() != Some(&route.1) {
                return Err(format!("front route {route:?} did not reach: {:?}", plan.outcome).into());
            }
            if arc_gap(&plan.points, ROUTE_WIDTH, front, &arcs)? < CLEARANCE - TOLERANCE {
                return Err(format!("front route {route:?} breaks arc clearance").into());
            }
        }
        if front_plans.iter().all(|plan| plan.points.len() == 2) {
            return Err("no front route detoured round an arc".into());
        }
        if back_plans.iter().zip(&routes).any(|(plan, route)| plan.points != [route.0, route.1]) {
            return Err("a back-layer route reacted to front-layer arcs".into());
        }
        if shoved.outcome != Outcome::Reached || !shoved.replacements.iter().any(|r| r.track == rail.id) {
            return Err(format!("the shove beside the arc did not displace the rail: {:?}", shoved.outcome).into());
        }
        for replacement in &shoved.replacements {
            if arc_gap(&replacement.points, RAIL_WIDTH, front, &arcs)? < CLEARANCE - TOLERANCE {
                return Err("a displaced rail breaks arc clearance".into());
            }
        }
        if let Some((front_first, back_first, shove_first)) = &first {
            if *front_first != front_plans || *back_first != back_plans || *shove_first != shoved {
                return Err("plans differ between iterations".into());
            }
        } else {
            first = Some((front_plans.clone(), back_plans, shoved.clone()));
        }

        let mut walked = Session::default();
        walked.open_snapshot(project.clone());
        let params = json!({"layer":front,"width_nm":ROUTE_WIDTH,"points":front_plans[0].points,"expected_revision":walked.revision()});
        timed(&mut samples, "arc.walkaround.commit", || walked.apply(ADD_TRACKS, &params))?;
        let mut pushed = Session::default();
        pushed.open_snapshot(project.clone());
        let params = json!({"layer":front,"width_nm":ROUTE_WIDTH,"points":shoved.points,
            "replacements":shoved.replacements,"via_moves":shoved.via_moves,"expected_revision":pushed.revision()});
        timed(&mut samples, "arc.shove.commit", || pushed.apply(ADD_TRACKS, &params))?;
        if iteration == 0 {
            // Re-run both commits outside the timers with the exhaustive oracle.
            let mut check = Session::default();
            check.open_snapshot(project.clone());
            let revision = check.revision();
            commit(&mut check, json!({"layer":front,"width_nm":ROUTE_WIDTH,"points":front_plans[0].points,"expected_revision":revision}))?;
            let mut check = Session::default();
            check.open_snapshot(project.clone());
            let revision = check.revision();
            commit(
                &mut check,
                json!({"layer":front,"width_nm":ROUTE_WIDTH,"points":shoved.points,
                "replacements":shoved.replacements,"via_moves":shoved.via_moves,"expected_revision":revision}),
            )?;
        }
    }
    let probes = first.as_ref().map(|(front, back, shoved)| {
        json!({"front":front.iter().map(|p| p.probes).collect::<Vec<_>>(),"back":back.iter().map(|p| p.probes).collect::<Vec<_>>(),"shove":shoved.probes})
    });
    Ok(json!({
        "schema":"pcbcraft-arc-route-performance/1", "revision":revision,
        "fixture_sha256":format!("{:x}", Sha256::digest(bytes)), "arc_count":arcs.len(),
        "iterations":iterations, "samples_ms":samples, "probes":probes,
        "routing":if refused {"refused by this revision"} else {"checked against the exact sweep and the exhaustive pair reference"}
    }))
}

/// Generate a fixture once, then measure either revision against its exact bytes.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (output, bytes) = match args.as_slice() {
        [command, output] if command == "generate" => (output, fixture()?),
        [command, input, iterations, revision, output] if command == "run" => {
            let iterations = iterations.parse()?;
            if !(1..=1000).contains(&iterations) {
                return Err("iterations must be 1..=1000".into());
            }
            (output, serde_json::to_vec_pretty(&measure(&std::fs::read(input)?, iterations, revision)?)?)
        }
        _ => return Err("usage: arc_route_perf generate FIXTURE | run FIXTURE ITERATIONS REVISION REPORT".into()),
    };
    std::fs::OpenOptions::new().write(true).create_new(true).open(output)?.write_all(&bytes)?;
    Ok(())
}
