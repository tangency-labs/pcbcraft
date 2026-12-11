//! Bounded numeric-radius validation replay. Writes the command-generated native fixture and
//! raw cold/warm samples; this measures engine preparation, not displayed-frame latency.
#![allow(clippy::unwrap_used)]
use pcbcraft_engine as engine;
#[path = "demo_support/circular_guide.rs"]
mod guide_fixture;
use pcbcraft_engine::{
    ADD_VIA, INITIALIZE_BOARD_SETUP, Session,
    board::{radius_route::ROUTE_RADIUS, setup::LayerPurpose},
    persistence::encode_packed,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Instant};

/// Drain an immutable copper job with the editor's batch size and require a checked dry run,
/// without publishing or changing its source.
fn sample(
    session: &Session,
    command: &'static str,
    context: Option<&pcbcraft_engine::board::track::preparation::CopperPreparation>,
    params: &Value,
) -> Result<f64, Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut job = match context {
        Some(context) => session.prepare_copper_edit_with(context, command, params)?,
        None => session.prepare_copper_edit(command, params)?,
    };
    while !job.step(256) {}
    job.take_result()?.ok_or("radius preparation returned no result")?;
    Ok(start.elapsed().as_secs_f64() * 1000.)
}

/// Generate one original board with a remote via field, then validate a fixed reversal trace
/// against fresh and reused query contexts. Output paths must be new.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    let (output, guided) = match args.as_slice() {
        [_, output] => (output, false),
        [_, mode, output] if mode == "guide" || mode == "board" || mode == "offset" => (output, true),
        _ => return Err("usage: radius_route_perf [guide|board|offset] NEW_OUTPUT_DIRECTORY".into()),
    };
    let offset_mode = args.get(1).is_some_and(|m| m == "offset");
    let board_mode = offset_mode || args.get(1).is_some_and(|m| m == "board");
    let command = if guided { engine::board::circular_guide::ROUTE_GUIDE } else { ROUTE_RADIUS };
    let output = Path::new(output);
    std::fs::create_dir(output)?;
    let mut s = if board_mode {
        guide_fixture::demo()?
    } else if guided {
        guide_fixture::session()?
    } else {
        Session::default()
    };
    if !guided {
        s.apply("project.new", &json!({"create_board":true}))?;
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()}))?;
    }
    for i in 0..64 {
        s.apply(ADD_VIA, &json!({"at":{"x_nm":30_000_000+(i%8)*1_000_000,"y_nm":30_000_000+(i/8)*1_000_000},"expected_revision":s.revision()}))?;
    }
    let snapshot = s.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let layer = snapshot
        .board_view(target)
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(engine::board::setup::Side::Front))
        .unwrap()
        .id;
    let points = [(15_000_000, 15_000_000), (10_000_000, 20_000_000), (15_000_000, 15_000_000), (6_000_000, 16_000_000), (15_000_000, 15_000_000)];
    let requests: Vec<_> = points
        .iter()
        .map(|(x, y)| {
            json!({"board":target.board,"layer":layer,"expected_revision":s.revision(),
        "start":{"x_nm":10_000_000,"y_nm":10_000_000},"tangent":{"x_nm":11_000_000,"y_nm":10_000_000},
        "toward":{"x_nm":x,"y_nm":y},"radius_nm":5_000_000,"width_nm":250_000,"dry_run":true})
        })
        .collect();
    let requests = if offset_mode {
        use engine::{
            board::circular_guide::{Spec, circles, pointer_endpoint},
            schematic::Point,
        };
        let circle =
            circles(snapshot.board_view(target).ok_or("board")?).into_iter().find(|c| c.material_inside == Some(true)).ok_or("outer guide")?;
        let from = Point { x_nm: 4_000_000, y_nm: 8_000_000 };
        let radius = (18_000_000_f64).hypot(6_000_000.);
        let clearance = (circle.radius_nm - radius - 125_000.).round() as i64;
        [12_000_000, 13_000_000, 12_000_000, 11_000_000, 12_000_000]
            .into_iter()
            .map(|x| {
                let spec = Spec { from, to: from, clearance_nm: clearance, inside: true, clockwise: true, layer, width_nm: 250_000 };
                let to = pointer_endpoint(&circle, &spec, Point { x_nm: x, y_nm: -6_000_000 })?;
                Ok(json!({"board":target.board,"layer":layer,"expected_revision":s.revision(),
                "guide":circle.address,"inside":true,"from":from,"to":to,
                "clearance_nm":clearance,"width_nm":250_000,"dry_run":true,
                "prefix":{"layer":layer,"points":[{"x_nm":0,"y_nm":8_000_000},from],"width_nm":250_000}}))
            })
            .collect::<Result<Vec<_>, engine::CommandError>>()?
    } else if board_mode {
        let circle = engine::board::circular_guide::circles(snapshot.board_view(target).ok_or("board")?)
            .into_iter()
            .find(|c| c.material_inside == Some(true))
            .ok_or("outer guide")?;
        [22_000_000, 23_000_000, 22_000_000, 23_000_000, 22_000_000]
            .into_iter()
            .map(|x| {
                json!({
            "board":target.board,"layer":layer,"expected_revision":s.revision(),"guide":circle.address,"inside":true,
            "from":{"x_nm":-7_500_000,"y_nm":14_000_000},"to":{"x_nm":x,"y_nm":-15_500_000},
            "clearance_nm":500_000,"width_nm":250_000,"dry_run":true})
            })
            .collect::<Vec<_>>()
    } else if guided {
        let circle = engine::board::circular_guide::circles(snapshot.board_view(target).ok_or("board")?)
            .into_iter()
            .find(|c| c.physical_hole)
            .ok_or("guide")?;
        [20_000_000, 25_000_000, 20_000_000, 15_000_000, 20_000_000]
            .into_iter()
            .map(|y| {
                json!({
            "board":target.board,"layer":layer,"expected_revision":s.revision(),"guide":circle.address,
            "from":{"x_nm":10_000_000,"y_nm":20_000_000},"to":{"x_nm":28_000_000,"y_nm":y},
            "clearance_nm":500_000,"width_nm":250_000,"dry_run":true})
            })
            .collect::<Vec<_>>()
    } else {
        requests
    };
    let bytes = encode_packed(snapshot.clone())?;
    std::fs::write(output.join("fixture.pc"), &bytes)?;
    std::fs::write(output.join("requests.json"), serde_json::to_vec_pretty(&requests)?)?;
    let context = s.copper_preparation(target)?;
    sample(&s, command, Some(&context), &requests[0])?;
    let mut cold = Vec::new();
    let mut warm = Vec::new();
    for _ in 0..5 {
        for request in &requests {
            cold.push(sample(&s, command, None, request)?);
            warm.push(sample(&s, command, Some(&context), request)?);
        }
    }
    assert_eq!(encode_packed(s.snapshot().unwrap())?, bytes);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    let report = json!({"boundary":"circular-copper-preparation-ms","command":command,"fixture_sha256":format!("{:x}",Sha256::digest(&bytes)),
        "iterations":5,"requests_per_iteration":requests.len(),"cold_ms":cold,"warm_ms":warm,
        "notes":"Native immutable dry-run preparation including shared contact checks; no transport, UI, renderer or presentation timing."});
    std::fs::write(output.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(())
}
