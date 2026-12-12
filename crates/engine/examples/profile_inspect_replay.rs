//! Measure the via-inspection reply cost on an outline+zones+vias+tracks board (#937).
//!
//! Builds the board through production commands, refills its zones, then times
//! `project.inspect` replies and one copper-edit `engine.execute` reply (which carries the
//! same inspection). Prints raw samples in milliseconds; see docs/testing/performance-testing.md.
use pcbcraft_engine::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CONNECT_PINS, CommandError, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL, REFILL_ZONES, Session,
    board::zones::{ADD_ZONE, Connection, Options},
    schematic::Point,
};
use serde_json::{Value, json};
use std::{error::Error, time::Instant};
use uuid::Uuid;

/// Apply an ordinary revision-checked command and return any engine error.
fn edit(session: &mut Session, command: &str, mut params: Value) -> Result<(), CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)?;
    Ok(())
}

/// Time ordinary inspection separately from the opt-in physical query. `PROFILE_VARIANT`
/// selects Ready, no-zones, or unfilled copper. `PROFILE_INSPECT_ITERS` and `PROFILE_EDIT_ITERS`
/// control the read and edit sample counts. Fixture and command errors stop the replay.
fn main() -> Result<(), Box<dyn Error>> {
    let count = 120usize;
    let variant = std::env::var("PROFILE_VARIANT").ok();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Profile inspect replay","create_board":true}))?;
    let target = session.project().and_then(|project| project.board_target()).ok_or("fixture board was not created")?;
    let board = target.board;
    let mut symbols = Vec::new();
    for index in 0..count {
        edit(
            &mut session,
            PLACE_SYMBOL,
            json!({"definition":"resistor","x_nm":(index % 12) as i64 * 10_000_000,"y_nm":(index / 12) as i64 * 12_000_000}),
        )?;
        let symbol = session.project().and_then(|project| project.symbols().last()).ok_or("fixture resistor was not placed")?.id();
        edit(
            &mut session,
            PLACE_FOOTPRINT,
            json!({"board":board,"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":(index % 12) as i64 * 3_000_000,"y_nm":(index / 12) as i64 * 3_000_000 + 2_000_000}),
        )?;
        symbols.push(symbol);
    }
    let ground: Vec<_> = symbols.iter().step_by(4).collect();
    for pair in ground.windows(2) {
        edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":pair[0],"terminal":"1"},"to":{"symbol":pair[1],"terminal":"1"}}))?;
    }
    edit(&mut session, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":4,"resolve_existing_footprints":true}))?;
    let project = session.project().ok_or("fixture project is missing")?;
    let nets = project.inspect_net_registry()?;
    let ground_net = Uuid::parse_str(nets["nets"][0]["id"].as_str().ok_or("fixture ground net ID is missing")?)?;
    let net = nets["nets"][0]["anchor"].clone();
    let layers = project.board_setup().ok_or("fixture board setup is missing")?.layers();
    let purpose =
        |name: &str| layers.iter().find(|layer| layer.name == name).map(|layer| layer.id).ok_or_else(|| format!("fixture layer {name} is missing"));
    let (outline, top, bottom) = (purpose("Board Outline")?, purpose("Top")?, purpose("Bottom")?);
    edit(
        &mut session,
        ADD_DRAWING,
        json!({"board":board,"layer":outline,"points":[Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 40_000_000, y_nm: 0 }, Point { x_nm: 40_000_000, y_nm: 40_000_000 }, Point { x_nm: 0, y_nm: 40_000_000 }],"closed":true}),
    )?;
    for layer in [top, bottom].into_iter().filter(|_| variant.as_deref() != Some("no-zones")) {
        edit(
            &mut session,
            ADD_ZONE,
            json!({"board":board,"layer":layer,"net":ground_net,"points":[Point { x_nm: 1_000_000, y_nm: 1_000_000 }, Point { x_nm: 39_000_000, y_nm: 1_000_000 }, Point { x_nm: 39_000_000, y_nm: 39_000_000 }, Point { x_nm: 1_000_000, y_nm: 39_000_000 }],"options":Options { connection: Connection::Solid, ..Options::default() }}),
        )?;
    }
    for index in 0..30u64 {
        let at = Point { x_nm: 1_500_000 + (index % 10) as i64 * 3_000_000, y_nm: 1_500_000 + (index / 10) as i64 * 12_000_000 };
        edit(
            &mut session,
            ADD_TRACKS,
            json!({"board":board,"layer":bottom,"points":[at, Point { x_nm: at.x_nm + 1_500_000, y_nm: at.y_nm }],"width_nm":250_000}),
        )?;
        edit(
            &mut session,
            ADD_VIA,
            json!({"board":board,"at":Point { x_nm: at.x_nm + 1_500_000, y_nm: at.y_nm },"target":{"kind":"derived","anchor":&net},"via_diameter_nm":600_000,"via_drill_nm":300_000}),
        )?;
    }
    let zones = session.project().and_then(|project| project.board_view(target)).ok_or("fixture board is missing")?.zones().len();
    if !matches!(variant.as_deref(), Some("no-zones" | "unfilled")) {
        session.execute(REFILL_ZONES, &json!({"board":board}))?;
    }

    println!("board: {count} footprints, {zones} zones, 30 vias, 30 tracks, variant={variant:?}");
    // Ordinary inspection does not build the physical contact report, even with a Ready fill.
    let mut samples = Vec::new();
    let iters: usize = std::env::var("PROFILE_INSPECT_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
    for _ in 0..iters {
        let started = Instant::now();
        let inspection = session.inspect();
        let inspected_vias = inspection["project"]["boards"][0]["vias"].as_array().ok_or("inspection reply is missing fixture vias")?;
        assert!(inspected_vias.len() >= 30);
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    println!("first_then_repeated_inspect_ms: {:?}", samples);

    let vias: Vec<_> = {
        let view = session.project().and_then(|project| project.board_view(target)).ok_or("fixture board is missing")?;
        view.vias().iter().map(|via| via.id).collect()
    };
    let params = json!({"board":board,"vias":vias});
    let mut samples = Vec::new();
    for _ in 0..iters {
        let started = Instant::now();
        let report = session.execute(pcbcraft_engine::board::via_nets::INSPECT_VIA_CONTACTS, &params)?;
        let reported_vias = report["vias"].as_array().ok_or("physical contact reply is missing fixture vias")?;
        assert_eq!(reported_vias.len(), vias.len());
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    println!("first_then_repeated_physical_query_ms: {:?}", samples);

    let mut samples = Vec::new();
    let edits: usize = std::env::var("PROFILE_EDIT_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
    // The live path answers copper edits through `execute`, whose reply carries the same
    // inspection; after each edit the fill is stale, so this exercises the zones-free walk.
    for index in 0..edits {
        let index = index as i64;
        let mut params = json!({"board":board,"layer":top,"points":[Point { x_nm: 2_000_000 + index * 1_000, y_nm: 20_000_000 }, Point { x_nm: 3_000_000 + index * 1_000, y_nm: 20_000_000 }],"width_nm":250_000});
        params["expected_revision"] = json!(session.revision());
        let started = Instant::now();
        session.execute(ADD_TRACKS, &params)?;
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    println!("edit_execute_reply_ms: {:?}", samples);
    Ok(())
}
