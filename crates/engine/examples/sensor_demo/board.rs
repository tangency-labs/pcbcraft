//! Explicit package choices and a compact two-layer physical arrangement.
use super::demo_support::{Demo, copper::mm};
use pcbcraft_engine::{
    ADD_DRAWING, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_ASSIGNED_FOOTPRINT, SET_FOOTPRINT_REFERENCE_TEXT, SET_FOOTPRINT_TRANSFORM,
    board::setup::LayerPurpose,
};
use serde_json::json;
use std::error::Error;

/// Pin every package through assignments before placing it and accepting board connectivity.
/// MCU and sensor pad numbers follow their manufacturer pinouts; LED numbering is reversed.
pub(super) fn build(d: &mut Demo) -> Result<(), Box<dyn Error>> {
    d.session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":d.session.revision()}))?;
    for (r, x, y, rotation) in [
        ("U1", -2., 0., 0),
        ("U2", -12., -6., 0),
        ("U3", 10., 7., 180),
        ("U4", 8.3, -1.6, 0),
        ("J1", 13.645, -1.6, 0),
        ("J2", -17.95, -6.5, 270),
        ("J3", -13., 11., 90),
        ("J4", 5., -9.5, 0),
        ("R1", 11., 2.5, 0),
        ("R2", 11., -6., 0),
        ("R3", -6.7, -8., 270),
        ("R4", -3.5, -8., 270),
        ("R5", -4., 7., 270),
        ("R6", 0., 7., 270),
        ("D1", -4., 11., 90),
        ("D2", 0., 11., 90),
        ("C1", 15., 7., 90),
        ("C2", 6., 7., 90),
        ("C3", -9.6, 0., 270),
        ("C4", -8.8, 4., 270),
        ("C5", -12., -9.5, 0),
        ("C6", -13., -2.8, 180),
        ("C7", -12.9, 1., 270),
    ] {
        let project = d.session.project().ok_or("missing project")?;
        let component = project.symbols().iter().find(|s| s.id() == d.symbols[r]).ok_or("missing symbol")?.component_id();
        let at = mm(x, y);
        let target = d.session.project().and_then(|p| p.board_target()).ok_or("missing board")?;
        d.session.apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"board":target.board,"component":component,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":d.session.revision()}),
        )?;
        let footprint = d
            .session
            .project()
            .and_then(|p| p.board_view(target))
            .ok_or("missing board view")?
            .footprints()
            .find(|f| f.reference == r)
            .ok_or("missing footprint")?
            .id;
        d.session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"footprint":footprint,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":rotation,"expected_revision":d.session.revision()}),
            )
            .map_err(|e| format!("placement {r}: {e}"))?;
        // The automatic anchors sit against the outline. Print J3 above the GPIO row and J4 beside SWD.
        let (offset, angle) = match r {
            "J3" => (mm(2., 8.), 270),
            "J4" => (mm(5., 4.), 0),
            _ => continue,
        };
        d.session.apply(
            SET_FOOTPRINT_REFERENCE_TEXT,
            &json!({"footprint":footprint,"appearance":{"rotation":angle},"offset":offset,"expected_revision":d.session.revision()}),
        )?;
    }
    let project = d.session.project().ok_or("missing project")?;
    let target = project.board_target().ok_or("missing board")?;
    let edge = project
        .boards()
        .find(|b| b.target == target)
        .ok_or("missing board")?
        .layers()
        .into_iter()
        .find(|l| l.purpose == LayerPurpose::Outline)
        .ok_or("missing outline layer")?
        .id;
    // Zone fill currently needs polygon edges. Eight chords per quarter circle
    // keep the deviation from the nominal 2 mm corner radius below 10 µm.
    let mut points = Vec::new();
    for (i, (x, y)) in [(19., -12.), (19., 12.), (-19., 12.), (-19., -12.)].into_iter().enumerate() {
        for j in 0..=8 {
            let a = ((i as f64 - 1.) + j as f64 / 8.) * std::f64::consts::FRAC_PI_2;
            points.push(mm(x + 2. * a.cos(), y + 2. * a.sin()));
        }
    }
    d.session
        .apply(ADD_DRAWING, &json!({"board":target.board,"layer":edge,"points":points,"closed":true,"expected_revision":d.session.revision()}))?;
    d.session.apply(INITIALIZE_UPDATE_BASELINE, &json!({"board":target.board,"expected_revision":d.session.revision()}))?;
    Ok(())
}
