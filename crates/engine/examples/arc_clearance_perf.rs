//! Bounded native timings over the same saved circular-copper board on either revision.
use pcbcraft_engine::{
    CommandError, INITIALIZE_BOARD_SETUP, Session,
    board::{
        arc::{ArcTrack, Direction, SET_ARCS, UNSUPPORTED, geometry::ArcGeometry},
        drc::dirty::DirtyRegion,
        setup::LayerPurpose,
    },
    persistence::{decode_packed, encode_packed},
    schematic::Point,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, hint::black_box, io::Write, time::Instant};
use uuid::Uuid;

const COUNT: usize = 272;
const CLEARANCE: i64 = 200_000;
const PROBE: usize = 54;

fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Generate the input through ordinary board commands and the production archive writer.
fn fixture() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true}))?;
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()}))?;
    let project = session.project().ok_or("missing project")?;
    let target = project.board_target().ok_or("missing board")?;
    let view = project.board_view(target).ok_or("missing board view")?;
    let layers: Vec<_> = view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
    let arcs: Vec<_> = (0..COUNT)
        .map(|i| {
            let radius = 25_000_000 + i as i64 * 380_000;
            ArcTrack {
                id: Uuid::from_u128(i as u128 + 1),
                layer: layers[(i / 4) % 2],
                width_nm: 200_000,
                center: point(100_000_000, 100_000_000),
                start: point(100_000_000, 100_000_000 - radius),
                end: point(100_000_000, 100_000_000 + radius),
                direction: Direction::Clockwise,
            }
        })
        .collect();
    session.apply(SET_ARCS, &json!({"board":target.board,"arcs":arcs,"expected_revision":session.revision()}))?;
    Ok(encode_packed(session.snapshot().ok_or("missing fixture snapshot")?)?)
}

/// Capture only the service interval. Assertions and result destruction happen afterward.
fn timed<T>(samples: &mut BTreeMap<&str, Vec<f64>>, key: &'static str, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = black_box(run());
    samples.entry(key).or_default().push(start.elapsed().as_secs_f64() * 1_000.);
    value
}

/// The base can measure the existing arc bounds but explicitly refuses both checking APIs.
fn is_arc_refusal(error: &CommandError) -> bool {
    matches!(error, CommandError::Unavailable(message) if message == UNSUPPORTED)
}

/// Measure bounds, cold preparation, pair search, local lookup and invalidation, and complete DRC.
fn measure(bytes: &[u8], iterations: usize, revision: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let project = decode_packed(bytes)?.project;
    let target = project.board_target().ok_or("missing board")?;
    let view = project.board_view(target).ok_or("missing board view")?;
    let mut arcs = view.arc_tracks().to_vec();
    if arcs.len() != COUNT {
        return Err("fixture has the wrong arc count".into());
    }
    let geometries = arcs.iter().map(ArcGeometry::from_track).collect::<Result<Vec<_>, _>>()?;
    let request = json!({"board":target.board,"clearance_nm":CLEARANCE});
    let probe_name = arcs[PROBE].id.to_string();
    let neighbor = arcs[PROBE - 1].id.to_string();
    arcs[PROBE].direction = Direction::Counterclockwise;
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    let unsupported = match session.clearance_query(target, CLEARANCE) {
        Ok(_) => false,
        Err(error) if is_arc_refusal(&error) && session.check_design(&request).is_err_and(|error| is_arc_refusal(&error)) => true,
        Err(error) => return Err(error.into()),
    };
    let mut samples = BTreeMap::new();
    for iteration in 0..iterations {
        timed(&mut samples, "arc.bounds", || {
            for arc in &geometries {
                black_box(arc.bounds());
            }
        });
        if unsupported {
            continue;
        }
        let mut session = Session::default();
        session.open_snapshot(project.clone());
        let query = timed(&mut samples, "arc.clearance.prepare", || session.clearance_query(target, CLEARANCE))?;
        let pairs = timed(&mut samples, "arc.clearance.pairs", || query.pairs());
        let findings = |results: &pcbcraft_engine::board::clearance::Results| {
            results.decisions.iter().filter(|decision| decision.clearance_violation).map(|d| (d.first, d.second)).collect::<Vec<_>>()
        };
        // Each block of four concentric sweeps contributes exactly three 180 µm gaps.
        let expected: Vec<_> = (0..COUNT - 1).filter(|i| i % 4 != 3).map(|i| (Some(i), i + 1)).collect();
        if findings(&pairs) != expected || (iteration == 0 && findings(&query.exhaustive_pairs()) != expected) {
            return Err("pair decisions disagree with the concentric arc oracle".into());
        }
        let item = query.objects().iter().find(|item| item.name == probe_name).ok_or("missing probe arc")?;
        let index = query.objects().iter().position(|candidate| candidate.name == probe_name).ok_or("missing probe index")?;
        let candidates = timed(&mut samples, "arc.clearance.candidates", || query.candidates(&item.contour, &item.layers))?;
        if iteration == 0
            && query.objects().iter().enumerate().any(|(i, obstacle)| {
                obstacle.layers == item.layers && item.contour.gap(&obstacle.contour) <= CLEARANCE as f64 && !candidates.contains(&i)
            })
        {
            return Err("local index omitted an exact neighbor".into());
        }
        let probe = timed(&mut samples, "arc.clearance.probe", || query.probe(&item.contour, &item.layers, Some(index)))?;
        if findings(&probe) != [(None, PROBE - 1), (None, PROBE + 1)] {
            return Err("probe should find two nearby arcs".into());
        }
        let report = timed(&mut samples, "arc.drc.synchronous", || session.check_design(&request))?;
        if report["counts"]["clearance"].as_u64() != Some((COUNT / 4 * 3) as u64) {
            return Err("DRC count disagrees with the arc oracle".into());
        }
        session.apply(SET_ARCS, &json!({"board":target.board,"arcs":arcs,"expected_revision":session.revision()}))?;
        let after = session.clearance_query(target, CLEARANCE)?;
        let region = timed(&mut samples, "arc.clearance.local_invalidation", || DirtyRegion::between_geometry_edits(&query, &after))?;
        if region.changed_indices() != [index] || !region.dirty_names().contains(&neighbor) {
            return Err("local invalidation omitted the changed arc or its old neighbor".into());
        }
    }
    Ok(json!({
        "schema":"pcbcraft-arc-clearance-performance/1", "revision":revision,
        "fixture_sha256":format!("{:x}", Sha256::digest(bytes)), "arc_count":COUNT,
        "iterations":iterations, "samples_ms":samples,
        "clearance_and_drc":if unsupported {"refused by base revision"} else {"checked against analytic and exhaustive oracles"}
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
        _ => return Err("usage: arc_clearance_perf generate FIXTURE | run FIXTURE ITERATIONS REVISION REPORT".into()),
    };
    std::fs::OpenOptions::new().write(true).create_new(true).open(output)?.write_all(&bytes)?;
    Ok(())
}
