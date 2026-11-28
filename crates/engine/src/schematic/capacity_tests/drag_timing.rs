//! Time the per-frame drag preview on the oversized connectivity sheet: the same engine calls the
//! schematic canvas makes on every pointer move while a symbol, a selected wire or a wire segment
//! is dragged. Commit on release is timed separately by the connectivity bench.
use super::connectivity_timing::fixture;
use crate::{Project, schematic::WireEndpoint, selection::Selection, wire::Reshape};
use std::{error::Error, time::Instant};

/// Steps per drag; a release build samples enough moves for a stable p95.
fn steps() -> usize {
    if cfg!(debug_assertions) { 3 } else { 120 }
}

/// Require every step to preview, then print the median and 95th percentile in nanoseconds
/// with the matching frame rate.
fn report(name: &str, project: &Project, mut samples: Vec<u128>, failed: usize) {
    assert_eq!(failed, 0, "every {name} preview step must yield a valid candidate");
    samples.sort_unstable();
    let median = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95).div_ceil(100).saturating_sub(1)];
    println!(
        "drag_preview {name} symbols={} wires={} labels={} steps={} failed={failed} median_ns={median} p95_ns={p95} median_fps={:.1} p95_fps={:.1}",
        project.symbols().len(),
        project.wires().len(),
        project.net_labels().len(),
        samples.len(),
        1e9 / median as f64,
        1e9 / p95 as f64,
    );
}

/// Time one frame: the preview candidate plus the wire appearance read the canvas repeats for it.
fn frame(preview: impl FnOnce() -> Option<Project>) -> (u128, bool) {
    let start = Instant::now();
    let candidate = preview();
    let ok = candidate.as_ref().is_some_and(|next| next.wire_appearances().is_ok());
    (start.elapsed().as_nanos(), ok)
}

/// A junction-to-junction trunk leg near the middle of the sheet.
fn middle_leg(project: &Project) -> Result<(String, crate::schematic::Point), Box<dyn Error>> {
    let legs: Vec<_> = project.wires().iter().filter(|wire| wire.endpoints().iter().all(|end| matches!(end, WireEndpoint::Junction(_)))).collect();
    let wire = legs.get(legs.len() / 2).ok_or("missing trunk leg")?;
    let path = project.wire_path(wire);
    let (a, b) = (path[0], path[path.len() - 1]);
    Ok((wire.id(), crate::schematic::Point { x_nm: a.x_nm, y_nm: (a.y_nm + b.y_nm) / 2 }))
}

#[test]
fn drag_preview_frames_on_an_oversized_sheet() -> Result<(), Box<dyn Error>> {
    let (project, _) = fixture()?;
    let grid = super::GRID_NM;
    let revision = 1;
    let offsets = |step: usize| (step % 4 + 1) as i64 * grid;

    // Symbol drag: Tool::Move previews `transformed_symbol` at each snapped pointer position.
    let symbol = &project.symbols()[project.symbols().len() / 2];
    let (id, home) = (symbol.id(), symbol.position);
    let (mut samples, mut failed) = (Vec::new(), 0);
    for step in 0..=steps() {
        let to = crate::schematic::Point { x_nm: home.x_nm + offsets(step), y_nm: home.y_nm };
        let (elapsed, ok) = frame(|| project.transformed_symbol(&id, to, None, None, false, revision, true).ok());
        failed += usize::from(!ok);
        if step > 0 {
            samples.push(elapsed);
        }
    }
    report("symbol_move", &project, samples, failed);

    // Selected-wire drag: Tool::MoveItems previews `Selection::transformed` with the pointer delta.
    let (leg, at) = middle_leg(&project)?;
    let items = Selection { wires: [leg.clone()].into(), ..Selection::default() };
    let (mut samples, mut failed) = (Vec::new(), 0);
    for step in 0..=steps() {
        let delta = crate::schematic::Point { x_nm: offsets(step), y_nm: 0 };
        let (elapsed, ok) = frame(|| items.transformed(&*project, delta, false, revision, true).ok());
        failed += usize::from(!ok);
        if step > 0 {
            samples.push(elapsed);
        }
    }
    report("wire_move", &project, samples, failed);

    // Segment drag: Tool::Reshape previews `reshaped` followed by `healed_with_connections`.
    let edit = Reshape::Segment { wire: leg, at };
    let (mut samples, mut failed) = (Vec::new(), 0);
    for step in 0..=steps() {
        let to = crate::schematic::Point { x_nm: at.x_nm + offsets(step), y_nm: at.y_nm };
        let (elapsed, ok) = frame(|| project.reshaped(&edit, to).and_then(|next| next.healed_with_connections(&*project, revision, true, &[])).ok());
        failed += usize::from(!ok);
        if step > 0 {
            samples.push(elapsed);
        }
    }
    report("wire_reshape", &project, samples, failed);
    Ok(())
}
