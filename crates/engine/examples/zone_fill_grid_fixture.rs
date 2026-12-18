//! Generate a zone crossed by a grid of unconnected tracks through production commands (#873).
//!
//! `K` horizontal and `K` vertical tracks at 1 mm pitch cross inside one rectangular zone, so the
//! filled result has about `(K - 1)²` enclosed islands. Comparing `K = 32` with `K = 33` straddles
//! the analytic arrangement's loop limit. Run `zone_fill_perf` on the written `zone-fill.pc`.
use pcbcraft_engine::{
    ADD_DRAWING, ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL, Session,
    board::{
        setup::{LayerPurpose, Side},
        update::INITIALIZE_BASELINE,
        zones::ADD_ZONE,
    },
    persistence::encode_packed,
    schematic::Point,
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

/// Grid pitch and track width, in nanometres.
const PITCH_NM: i64 = 1_000_000;
const WIDTH_NM: i64 = 250_000;
/// Left edge of the grid, clear of the three footprints that carry the zone's net.
const GRID_X_NM: i64 = 30_000_000;

/// Apply an ordinary revision-checked command and propagate a concrete generation failure.
fn edit(session: &mut Session, command: &str, mut params: Value) -> Result<(), Box<dyn std::error::Error>> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)?;
    Ok(())
}

/// Write `zone-fill.pc` into a new directory. Refuses an existing destination and a grid size
/// outside 2–64 so a regenerated fixture answers the same question.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let destination = args.next().map(PathBuf::from).ok_or("usage: zone_fill_grid_fixture NEW_OUTPUT_DIRECTORY K")?;
    let count: i64 = args.next().ok_or("missing grid size K")?.parse()?;
    if !(2..=64).contains(&count) || args.next().is_some() {
        return Err("expected one grid size from 2 to 64".into());
    }
    fs::create_dir(&destination)?;
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Zone grid cliff", "create_board":true}))?;
    let mut symbols = Vec::new();
    for index in 0..3 {
        edit(&mut session, PLACE_SYMBOL, json!({"definition":"resistor", "x_nm":index*10_000_000,"y_nm":0}))?;
        let symbol = session.project().ok_or("missing project")?.symbols().last().ok_or("missing symbol")?.id();
        edit(
            &mut session,
            PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":index*8_000_000,"y_nm":2_000_000}),
        )?;
        symbols.push(symbol);
    }
    for pair in symbols.windows(2) {
        edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":pair[0],"terminal":"1"},"to":{"symbol":pair[1],"terminal":"1"}}))?;
    }
    edit(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}))?;
    edit(&mut session, INITIALIZE_BASELINE, json!({}))?;
    let project = session.snapshot().ok_or("missing snapshot")?;
    let board = project.board_target().ok_or("missing board")?;
    let view = project.board_view(board).ok_or("missing view")?;
    let layers = view.layers();
    let front = layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).ok_or("missing front layer")?.id;
    let outline = layers.iter().find(|l| l.purpose == LayerPurpose::Outline).ok_or("missing outline layer")?.id;
    let ratsnest = view.ratsnest()?;
    let endpoint = &ratsnest.lines.first().ok_or("missing connection in the zone's net")?.from;
    let address = endpoint.pad.inspect();
    let target = view
        .net_class_target_for_copper(&format!("{}:{}", endpoint.footprint, address["pad"].as_str().ok_or("missing pad")?))?
        .ok_or("missing net target")?;
    let span = (count - 1) * PITCH_NM;
    let east = GRID_X_NM + span + 6_000_000;
    let south = (span + 6_000_000).max(8_000_000);
    let rectangle = |inset| {
        let first = -5_000_000 + inset;
        let (last_x, last_y) = (east - inset, south - inset);
        [[first, first], [last_x, first], [last_x, last_y], [first, last_y]].map(|[x_nm, y_nm]| Point { x_nm, y_nm })
    };
    edit(&mut session, ADD_DRAWING, json!({"layer":outline,"points":rectangle(0),"closed":true}))?;
    edit(&mut session, ADD_ZONE, json!({"target":target,"layer":front,"points":rectangle(1_000_000)}))?;
    let reach = PITCH_NM / 2;
    for index in 0..count {
        let offset = index * PITCH_NM;
        let horizontal = [Point { x_nm: GRID_X_NM - reach, y_nm: offset }, Point { x_nm: GRID_X_NM + span + reach, y_nm: offset }];
        let vertical = [Point { x_nm: GRID_X_NM + offset, y_nm: -reach }, Point { x_nm: GRID_X_NM + offset, y_nm: span + reach }];
        for points in [horizontal, vertical] {
            edit(&mut session, ADD_TRACKS, json!({"layer":front,"width_nm":WIDTH_NM,"points":points}))?;
        }
    }
    fs::write(destination.join("zone-fill.pc"), encode_packed(session.snapshot().ok_or("missing final snapshot")?)?)?;
    Ok(())
}
