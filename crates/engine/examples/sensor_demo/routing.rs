//! Original two-layer routes, submitted through the editor's ordinary copper commands.
use super::demo_support::{
    Demo,
    copper::{fanout, mm, route},
};
use pcbcraft_engine::board::setup::{LayerPurpose, Side};
use std::{collections::BTreeMap, error::Error};

/// Resolve pad positions from placed packages, then connect supply, ground and the signal nets.
/// Narrow sensor fanouts use 0.20 mm tracks; vias are 0.60/0.30 mm and remain outside SMD lands.
pub(super) fn build(d: &mut Demo) -> Result<(), Box<dyn Error>> {
    let project = d.session.project().ok_or("missing project")?;
    let target = project.board_target().ok_or("missing board target")?;
    let layers = project.boards().find(|b| b.target == target).ok_or("missing board")?.layers();
    let layer = |side| layers.iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(side)).map(|l| l.id).ok_or("missing copper");
    let f = layer(Side::Front)?;
    let b = layer(Side::Back)?;
    let nets = project.inspect_net_registry()?;
    let g = nets["nets"].as_array().ok_or("missing net registry")?.iter().find(|n| n["name"] == "GND").ok_or("missing ground")?;
    let pads: BTreeMap<_, _> = project
        .board_view(target)
        .ok_or("missing board")?
        .footprints()
        .flat_map(|f| f.pads.into_iter().map(move |p| (format!("{}.{}", f.reference, p.number), p.center)))
        .collect();
    let p = |key: &str| pads.get(key).copied().ok_or_else(|| format!("missing {key}"));
    let s = &mut d.session;
    // Symmetric USB fanouts on both sides of the flow-through ESD array.
    route(s, f, 200_000, p("U1.23")?, &[(3.45, -2.0), (3.65, -1.8), (5.3, -1.8), (6.05, -2.55)], p("U4.1")?)?;
    route(s, f, 200_000, p("U1.22")?, &[(3.45, -1.2), (3.65, -1.4), (5.3, -1.4), (6.05, -0.65)], p("U4.3")?)?;
    route(s, f, 200_000, p("U4.6")?, &[(10.45, -2.55), (10.65, -2.35)], p("J1.B6")?)?;
    route(s, f, 200_000, p("U4.4")?, &[(10.45, -0.65), (10.65, -0.85)], p("J1.B7")?)?;
    route(s, f, 200_000, p("J1.B6")?, &[(12.9, -2.35), (12.65, -2.1), (12.65, -1.6), (12.9, -1.35)], p("J1.A6")?)?;
    route(s, f, 200_000, p("J1.B7")?, &[(14.4, -0.85), (14.65, -1.1), (14.65, -1.6), (14.4, -1.85)], p("J1.A7")?)?;
    route(s, f, 200_000, p("J1.A5")?, &[(11.3, -0.35), (10.25, 0.7)], p("R1.1")?)?;
    route(s, f, 200_000, p("J1.B5")?, &[(11.55, -3.35), (10.25, -4.65)], p("R2.1")?)?;
    // VBUS runs on the back from both connector lands to the LDO.
    fanout(s, f, 300_000, p("J1.A9")?, &[], mm(12.4, -4.0))?;
    fanout(s, f, 300_000, p("J1.A4")?, &[], mm(12.4, 0.8))?;
    fanout(s, f, 200_000, p("U4.5")?, &[], mm(10.85, -1.6))?;
    route(s, b, 350_000, mm(12.4, -4.0), &[], mm(12.4, 0.8))?;
    route(s, b, 250_000, mm(10.85, -1.6), &[], mm(12.4, -1.6))?;
    fanout(s, f, 350_000, p("U3.3")?, &[], mm(12.4, 6.05))?;
    route(s, b, 350_000, mm(12.4, 0.8), &[], mm(12.4, 6.05))?;
    route(s, f, 300_000, p("U3.1")?, &[(12.55, 7.95), (12.95, 7.55), (12.95, 6.6)], mm(12.4, 6.05))?;
    route(s, f, 350_000, p("U3.1")?, &[(13.3, 7.95), (13.45, 7.8)], p("C1.1")?)?;
    route(s, f, 350_000, p("U3.5")?, &[(7.2, 7.95), (7.05, 7.8)], p("C2.1")?)?;
    // Status LEDs and debug port.
    route(s, f, 200_000, p("U1.13")?, &[(-1.6, 5.25), (-2.6, 6.25)], p("R5.1")?)?;
    route(s, f, 200_000, p("U1.14")?, &[(-0.8, 5.45)], p("R6.1")?)?;
    route(s, f, 200_000, p("R5.2")?, &[], p("D1.2")?)?;
    route(s, f, 200_000, p("R6.2")?, &[], p("D2.2")?)?;
    route(s, f, 200_000, p("U1.7")?, &[(-7.35, 2.), (-7.65, 2.3), (-7.65, 5.1), (-13., 10.45)], p("J3.3")?)?;
    route(s, f, 200_000, p("U1.8")?, &[(-7.1, 2.8), (-7.1, 5.9), (-10.46, 9.26)], p("J3.4")?)?;
    route(s, f, 200_000, p("U1.9")?, &[(-4.8, 5.2), (-7.92, 8.32)], p("J3.5")?)?;
    route(s, f, 150_000, p("U1.24")?, &[(3.4, -2.8), (4.365, -3.765), (4.365, -8.6), (3.915, -9.05), (3.01, -9.05), (2.46, -9.6)], p("J4.2")?)?;
    fanout(s, f, 200_000, p("U1.25")?, &[], mm(0.8, -6.0))?;
    fanout(s, f, 200_000, p("J4.4")?, &[], mm(3.73, -9.85))?;
    route(s, b, 200_000, mm(0.8, -6.0), &[(0.8, -6.92)], mm(3.73, -9.85))?;
    route(s, f, 200_000, p("U1.6")?, &[(-7.4, 1.2), (-8.8, 2.6)], p("C4.1")?)?;
    fanout(s, f, 200_000, p("U1.6")?, &[], mm(-4.9, 1.2))?;
    fanout(s, f, 200_000, p("J4.10")?, &[], mm(7.54, -9.5))?;
    route(s, b, 200_000, mm(-4.9, 1.2), &[(-0.9, -2.8), (5., -2.8), (7.54, -5.34)], mm(7.54, -9.5))?;
    // MCU bypass and supply trunk.
    fanout(s, f, 350_000, p("C2.1")?, &[], mm(4.8, 7.8))?;
    fanout(s, f, 300_000, p("C3.1")?, &[], mm(-8.4, -0.8))?;
    route(s, b, 350_000, mm(4.8, 7.8), &[(-2.8, 7.8), (-8.4, 2.2)], mm(-8.4, -0.8))?;
    route(s, f, 300_000, p("U1.4")?, &[(-7.5, -0.4), (-7.9, -0.8)], mm(-8.4, -0.8))?;
    route(s, f, 300_000, p("C3.1")?, &[(-11.1, -0.8), (-12.1, 0.2)], p("C7.1")?)?;
    route(s, f, 250_000, p("C6.1")?, &[(-12.2, -1.6), (-11.4, -0.8)], mm(-11.1, -0.8))?;
    // I2C and pull-ups.
    route(s, f, 200_000, p("U1.31")?, &[(-4.0, -5.65), (-5.6, -7.25)], p("R3.2")?)?;
    route(s, f, 200_000, p("U1.30")?, &[(-3.2, -5.65), (-3.5, -5.95)], p("R4.2")?)?;
    route(s, f, 200_000, p("U2.3")?, &[(-9.275, -5.675), (-7.7, -7.25)], p("R3.2")?)?;
    fanout(s, f, 200_000, p("R4.2")?, &[], mm(-4.55, -7.25))?;
    fanout(s, f, 200_000, p("U2.4")?, &[], mm(-9.25, -5.025))?;
    route(s, b, 200_000, mm(-9.25, -5.025), &[(-6.775, -5.025)], mm(-4.55, -7.25))?;
    fanout(s, f, 200_000, p("U2.3")?, &[], mm(-10.0, -5.675))?;
    // Fan the two signal lands back under the side-entry socket to reach the bus.
    fanout(s, f, 200_000, p("J2.3")?, &[], mm(-17.5, -6.0))?;
    fanout(s, f, 200_000, p("J2.4")?, &[], mm(-17.5, -5.0))?;
    route(s, b, 200_000, mm(-10.0, -5.675), &[(-14.675, -5.675), (-15.0, -6.)], mm(-17.5, -6.))?;
    route(s, b, 200_000, mm(-9.25, -5.025), &[(-15.975, -5.025), (-16.0, -5.0)], mm(-17.5, -5.))?;
    route(s, f, 250_000, p("J2.2")?, &[(-14.6, -7.), (-14.6, -8.5), (-13.6, -9.5)], p("C5.1")?)?;
    route(s, f, 250_000, p("C5.1")?, &[(-12.8, -10.4), (-12.2, -11.0), (-8.95, -11.0)], p("R3.1")?)?;
    route(s, f, 250_000, p("R3.1")?, &[], p("R4.1")?)?;
    route(s, f, 250_000, p("R4.1")?, &[(0.91, -8.75)], p("J4.1")?)?;
    route(s, f, 200_000, p("C5.1")?, &[(-12.8, -7.2)], p("U2.8")?)?;
    route(s, f, 200_000, p("U2.8")?, &[(-12.0, -6.975), (-11.35, -6.325)], p("U2.2")?)?;
    route(s, f, 200_000, p("U2.2")?, &[(-11.6, -6.325), (-12.25, -5.675)], p("U2.6")?)?;
    route(s, f, 250_000, mm(-14.6, -7.), &[(-14.6, -1.5)], p("C7.1")?)?;
    route(s, f, 250_000, p("C7.1")?, &[(-14.6, 0.2), (-18.08, 3.68)], p("J3.1")?)?;
    // Extend 0.5 mm beyond the board so the edge clearance clips the fill around the rounded corners.
    // Direct ground connections avoid starved thermals at the USB shell.
    s.apply(
        "pcb.add_zone",
        &serde_json::json!({
            "layers": [f, b],
            "options": {
                "priority": 0, "thermal_gap_nm": 300_000, "spoke_width_nm": 300_000,
                "connection": "solid", "min_island_area_nm2": 0, "min_width_nm": 200_000,
                "remove_unconnected_islands": true
            },
            "target": {"kind":"derived", "anchor":g["anchor"]},
            "points": [mm(-21.5,-14.5),mm(21.5,-14.5),mm(21.5,14.5),mm(-21.5,14.5)],
            "expected_revision": s.revision()
        }),
    )?;
    s.apply("pcb.refill_zones", &serde_json::json!({}))?;
    Ok(())
}
