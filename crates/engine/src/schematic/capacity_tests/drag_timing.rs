//! Time the per-frame drag preview on the oversized connectivity sheet: the same engine calls the
//! schematic canvas makes on every pointer move while a symbol, a selected wire or a wire segment
//! is dragged. Commit on release is timed separately by the connectivity bench.
//!
//! A frame may route only the wires near the dragged part: every build checks how many routes one
//! frame builds, so a pass over every wire of the sheet fails here in a debug build too. The one
//! exception is a part held on another part's pin, which may make a single such pass. Release
//! builds also require 60 frames per second at the median and the 95th percentile.
use super::connectivity_timing::fixture;
use crate::{
    DELETE_WIRE, Project, Session,
    schematic::WireEndpoint,
    selection::Selection,
    wire::{Healing, Landing, Reshape},
};
use serde_json::json;
use std::{error::Error, sync::Arc, time::Instant};

/// Steps per drag; a release build samples enough moves for a stable p95.
fn steps() -> usize {
    if cfg!(debug_assertions) { 3 } else { 120 }
}

/// Routes one preview frame may build on this sheet of 4097 wires. Drags here build 17 to 34;
/// rerouting every wire once would build over 4000.
const MAX_ROUTES_PER_FRAME: usize = 64;

/// The slowest frame time, at the median and the 95th percentile, that still draws 60 frames a second.
const FRAME_BUDGET_NS: u128 = 1_000_000_000 / 60;

/// Require every step to preview within `bound` routes, print the median and 95th percentile
/// in nanoseconds with the matching frame rate, and hold release builds to 60 frames a second.
fn report(name: &str, project: &Project, mut samples: Vec<u128>, failed: usize, routes: usize, bound: usize) {
    assert_eq!(failed, 0, "every {name} preview step must yield a valid candidate");
    assert!(routes <= bound, "a {name} frame built {routes} routes; it may build at most {bound}");
    samples.sort_unstable();
    let median = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95).div_ceil(100).saturating_sub(1)];
    println!(
        "drag_preview {name} symbols={} wires={} labels={} steps={} failed={failed} max_routes={routes} median_ns={median} p95_ns={p95} median_fps={:.1} p95_fps={:.1}",
        project.symbols().len(),
        project.wires().len(),
        project.net_labels().len(),
        samples.len(),
        1e9 / median as f64,
        1e9 / p95 as f64,
    );
    if !cfg!(debug_assertions) {
        assert!(median <= FRAME_BUDGET_NS && p95 <= FRAME_BUDGET_NS, "{name} drag frames must reach 60 fps: median {median} ns, p95 {p95} ns");
    }
}

/// Time one frame: the preview candidate plus the wire appearance read the canvas repeats for it.
/// Also return the routes the preview built.
fn frame(preview: impl FnOnce() -> Option<Project>) -> (u128, bool, usize) {
    let start = Instant::now();
    crate::wire::ROUTES_BUILT.set(0);
    let candidate = preview();
    let routes = crate::wire::ROUTES_BUILT.get();
    let ok = candidate.as_ref().is_some_and(|next| next.wire_appearances().is_ok());
    (start.elapsed().as_nanos(), ok, routes)
}

/// A junction-to-junction trunk leg near the middle of the sheet.
fn middle_leg(project: &Project) -> Result<(String, crate::schematic::Point), Box<dyn Error>> {
    let legs: Vec<_> = project.wires().iter().filter(|wire| wire.endpoints().iter().all(|end| matches!(end, WireEndpoint::Junction(_)))).collect();
    let wire = legs.get(legs.len() / 2).ok_or("missing trunk leg")?;
    let path = project.wire_path(wire);
    let (a, b) = (path[0], path[path.len() - 1]);
    Ok((wire.id(), crate::schematic::Point { x_nm: a.x_nm, y_nm: (a.y_nm + b.y_nm) / 2 }))
}

/// The oversized sheet without its last eight wires, through the shared delete command.
fn with_wire_room(project: &Arc<Project>) -> Result<Arc<Project>, Box<dyn Error>> {
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    for wire in project.wires().iter().rev().take(8) {
        session.apply(DELETE_WIRE, &json!({"wire":wire.id(),"expected_revision":session.revision()}))?;
    }
    Ok(session.snapshot().ok_or("missing trimmed snapshot")?)
}

/// Drag four ways across the oversized sheet, one snapped grid step to four steps from home in
/// turn: a mid-sheet symbol (`transformed_symbol`), the same one held on another symbol's pin, a selected trunk leg (`Selection::transformed`)
/// and a segment reshape of that leg (`reshaped` then `healed_with_connections`), all with
/// auto-heal on. The first step of each drag warms up and is not sampled. Every build requires
/// each step to yield a valid candidate within `MAX_ROUTES_PER_FRAME` routes, plus one pass over
/// the sheet's wires while the symbol is held on a pin; only release
/// builds, which also take more steps, require 60 frames a second at the median and p95.
#[test]
fn drag_preview_frames_on_an_oversized_sheet() -> Result<(), Box<dyn Error>> {
    let (project, _) = fixture()?;
    let grid = super::GRID_NM;
    let revision = 1;
    let offsets = |step: usize| (step % 4 + 1) as i64 * grid;

    // Symbol drag: Tool::Move previews `transformed_symbol` at each snapped pointer position.
    let symbol = &project.symbols()[project.symbols().len() / 2];
    let (id, home) = (symbol.id(), symbol.position);
    let (mut samples, mut failed, mut routes) = (Vec::new(), 0, 0);
    for step in 0..=steps() {
        let to = crate::schematic::Point { x_nm: home.x_nm + offsets(step), y_nm: home.y_nm };
        let (elapsed, ok, built) = frame(|| project.transformed_symbol(&id, to, None, None, false, revision, true).ok());
        failed += usize::from(!ok);
        routes = routes.max(built);
        if step > 0 {
            samples.push(elapsed);
        }
    }
    report("symbol_move", &project, samples, failed, routes, MAX_ROUTES_PER_FRAME);

    // The same symbol held with its first pin on another symbol's last one. To compare the nets that would
    // join, such a frame builds the sheet's nets once, which reads each wire's route once; no other drag may. Landing adds a wire, so this drag runs on the sheet with a few far wires removed to
    // leave room under the wire limit.
    let full = project.clone();
    let project = with_wire_room(&project)?;
    let own = symbol.pins().first().copied().ok_or("missing pin")?;
    let other = project.symbols().first().and_then(|symbol| symbol.pins().last().copied()).ok_or("missing pin")?;
    let to = crate::schematic::Point { x_nm: home.x_nm + other.x_nm - own.x_nm, y_nm: home.y_nm + other.y_nm - own.y_nm };
    let healing = Healing { auto_heal: true, landing: Landing { connect_pins: true, join_nets: true } };
    let (mut samples, mut failed, mut routes) = (Vec::new(), 0, 0);
    project.transformed_symbol(&id, to, None, None, true, revision, healing)?;
    for step in 0..=steps() {
        let (elapsed, ok, built) = frame(|| project.transformed_symbol(&id, to, None, None, true, revision, healing).ok());
        failed += usize::from(!ok);
        routes = routes.max(built);
        if step > 0 {
            samples.push(elapsed);
        }
    }
    report("symbol_on_pin", &project, samples, failed, routes, project.wires().len() + MAX_ROUTES_PER_FRAME);
    let project = full;

    // Selected-wire drag: Tool::MoveItems previews `Selection::transformed` with the pointer delta.
    let (leg, at) = middle_leg(&project)?;
    let items = Selection { wires: [leg.clone()].into(), ..Selection::default() };
    let (mut samples, mut failed, mut routes) = (Vec::new(), 0, 0);
    for step in 0..=steps() {
        let delta = crate::schematic::Point { x_nm: offsets(step), y_nm: 0 };
        let (elapsed, ok, built) = frame(|| items.transformed(&project, delta, false, revision, true).ok());
        failed += usize::from(!ok);
        routes = routes.max(built);
        if step > 0 {
            samples.push(elapsed);
        }
    }
    report("wire_move", &project, samples, failed, routes, MAX_ROUTES_PER_FRAME);

    // Segment drag: Tool::Reshape previews `reshaped` followed by `healed_with_connections`.
    let edit = Reshape::Segment { wire: leg, at };
    let (mut samples, mut failed, mut routes) = (Vec::new(), 0, 0);
    for step in 0..=steps() {
        let to = crate::schematic::Point { x_nm: at.x_nm + offsets(step), y_nm: at.y_nm };
        let (elapsed, ok, built) =
            frame(|| project.reshaped(&edit, to).and_then(|next| next.healed_with_connections(&project, revision, true, &[])).ok());
        failed += usize::from(!ok);
        routes = routes.max(built);
        if step > 0 {
            samples.push(elapsed);
        }
    }
    report("wire_reshape", &project, samples, failed, routes, MAX_ROUTES_PER_FRAME);
    Ok(())
}

/// Grab one mid-sheet symbol with its wires attached (`Selection::transformed`, no disconnect,
/// auto-heal on) on the oversized sheet, whose trunks carry fixed net labels partway along.
/// Keeping a stretched wire on the labels it passed through must look only at the wires whose
/// ends moved, so the routes one grab frame builds stay within `MAX_ROUTES_PER_FRAME`, not one
/// per wire of the sheet.
#[test]
fn single_symbol_grab_routes_only_the_wires_it_moves() -> Result<(), Box<dyn Error>> {
    let (project, _) = fixture()?;
    assert!(project.net_labels().iter().any(|label| label.style.contact()), "the sheet must hold fixed labels on its wires");
    let symbol = &project.symbols()[project.symbols().len() / 2];
    let items = Selection { symbols: [symbol.id()].into(), ..Selection::default() };
    let delta = crate::schematic::Point { x_nm: super::GRID_NM, y_nm: 0 };
    let (_, ok, routes) = frame(|| items.transformed(&project, delta, false, 1, true).ok());
    assert!(ok, "the grab must yield a valid candidate");
    assert!(routes > 0, "the grab must route the wires it stretches");
    assert!(
        routes <= MAX_ROUTES_PER_FRAME,
        "a one-symbol grab built {routes} routes on {} wires; it must route only the wires it moves",
        project.wires().len()
    );
    Ok(())
}
