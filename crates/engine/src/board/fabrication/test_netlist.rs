//! The bare-board test netlist: one IPC-D-356A record for every place a tester can touch copper.
//!
//! A fabricator compares each bare board with this file. Nets come from board intent, not from
//! the artwork, so a mistake in the plotted copper shows up as a difference. Positions, hole
//! sizes and mask state come from the projections the Gerber and drill files are written from.
//!
//! Records have 80 fixed columns. Lengths are in units of 0.0001 inch (`P  UNITS CUST 0`), the
//! unit every reader of the format knows: coordinates are rounded by at most 1.27 µm.

use super::{BoardView, object_attributes::RoutedNets};
use crate::board::{
    Footprint,
    origin::Frame,
    setup::Side,
    slot::ResolvedPlatedSlot,
    track::CopperPresentation,
    view::{FootprintView, PadLand, PadView},
};
use crate::schematic::Point;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};
use uuid::Uuid;

/// The file name after the package's file stem.
pub(super) const SUFFIX: &str = "-Netlist.d356";
/// Columns of every record.
pub(super) const COLUMNS: usize = 80;
/// 0.0001 inch, the length unit of the file.
pub(super) const UNIT_NM: i64 = 2_540;
/// The net field's name for a point that belongs to no net.
pub(super) const NO_NET: &str = "N/C";
/// Prefix of the stand-in for a net name the 14-column field cannot hold.
pub(super) const ALIAS: &str = "NNAME";
/// Comment that carries the frame identity the Gerber and drill files name.
pub(super) const FRAME_COMMENT: &str = "C  SameCoordinates ";
/// Columns of a net name, a reference designator and a pin.
const NET_COLUMNS: usize = 14;
const REFERENCE_COLUMNS: usize = 6;
const PIN_COLUMNS: usize = 4;
/// The longest net name an alias record can carry.
const ALIASED_NAME_COLUMNS: usize = 58;
/// The largest coordinate and size the fields hold, in file units.
const MAX_COORDINATE: i64 = 999_999;
const MAX_SIZE: i64 = 9_999;

/// Which side a tester reaches a point from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Access {
    Both,
    Front,
    Back,
}

/// A finished hole at the point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Hole {
    diameter_nm: i64,
    plated: bool,
}

/// One test record before its texts are fitted to their columns. Field order is the sort order
/// inside a net, so the file does not depend on storage order.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Probe {
    via: bool,
    /// Empty for a via or a placement without a reference.
    reference: String,
    pin: String,
    /// Board position, X then Y.
    at: (i64, i64),
    access: Access,
    hole: Option<Hole>,
    /// Feature width and height; height zero means a round feature.
    size_nm: (i64, i64),
    /// Counter-clockwise whole degrees in output axes, 1 through 179, or zero.
    rotation: u16,
    /// Whether mask covers the front and the back; `None` for an unplated hole.
    covered: Option<[bool; 2]>,
}

/// A land's width, height and rotation as the file states them. A circle has no height. A
/// custom shape, or a turn that is not a whole degree, is stated by the box around its copper.
fn feature(land: &PadLand, frame: Frame) -> ((i64, i64), u16) {
    use crate::board::definition::PadShape;
    let boxed = || {
        let corners = land.bounds_points();
        let (xs, ys) = (corners.map(|at| at.x_nm), corners.map(|at| at.y_nm));
        let span = |values: [i64; 4]| values.into_iter().max().unwrap_or(0) - values.into_iter().min().unwrap_or(0);
        ((span(xs), span(ys)), 0)
    };
    if land.shape == PadShape::Circle {
        return ((land.size_nm.0, 0), 0);
    }
    if land.analytic.is_some() {
        return boxed();
    }
    let [a, b, c, _] = land.corners.map(|corner| frame.to_output(corner));
    let side = |from: Point, to: Point| ((to.x_nm - from.x_nm) as f64, (to.y_nm - from.y_nm) as f64);
    let ((wx, wy), (hx, hy)) = (side(a, b), side(b, c));
    let (width, height) = (wx.hypot(wy).round() as i64, hx.hypot(hy).round() as i64);
    let degrees = wy.atan2(wx).to_degrees().rem_euclid(180.);
    let whole = degrees.round();
    if (degrees - whole).abs() > 0.01 {
        return boxed();
    }
    match whole as u16 {
        0 | 180 => ((width, height), 0),
        90 => ((height, width), 0),
        turn => ((width, height), turn),
    }
}

/// A point of the land a probe can touch: its centre, or the middle of its largest triangle
/// when the copper leaves the centre open.
fn touch_point(land: &PadLand) -> Point {
    if land.contains_point(land.center) {
        return land.center;
    }
    let triangles = land.analytic_layout_mesh().into_iter().flat_map(|mesh| {
        mesh.triangles.iter().filter_map(|triangle| {
            let [a, b, c] = triangle.map(|index| mesh.vertices_nm.get(index as usize).copied());
            let (a, b, c) = (a?, b?, c?);
            let area = ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
            Some((area, [(a[0] + b[0] + c[0]) / 3., (a[1] + b[1] + c[1]) / 3.]))
        })
    });
    triangles.max_by(|a, b| a.0.total_cmp(&b.0)).map_or(land.center, |(_, [x, y])| Point { x_nm: x.round() as i64, y_nm: y.round() as i64 })
}

/// The middle of a slot.
fn slot_center(slot: ResolvedPlatedSlot) -> Point {
    let [a, b] = slot.cap_centres();
    Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: a.y_nm.midpoint(b.y_nm) }
}

/// The records of one pad: one for a hole, or one per outer side that carries its land. A pad
/// without copper on an outer side and without a hole cannot be reached and has none.
fn pad_probes(pad: &PadView, reference: &str, faces: [Option<Uuid>; 2], frame: Frame) -> Vec<Probe> {
    let sides = [Side::Front, Side::Back];
    let covered: [bool; 2] = std::array::from_fn(|index| pad.solder_mask_opening(sides[index], faces[index]).is_none());
    let lands: [Option<PadLand>; 2] = std::array::from_fn(|index| pad.copper_land_on(faces[index]?));
    let probe = |at: Point, access, hole, (size_nm, rotation)| Probe {
        via: false,
        reference: reference.to_owned(),
        pin: pad.number.clone(),
        at: (at.x_nm, at.y_nm),
        access,
        hole,
        size_nm,
        rotation,
        covered: Some(covered),
    };
    let opening = match (pad.drill_nm, pad.plated_slot) {
        (Some(diameter), _) => Some((pad.center, diameter)),
        (None, Some(slot)) => Some((slot_center(slot), slot.width_nm())),
        (None, None) => None,
    };
    if let Some((at, diameter_nm)) = opening {
        let access = match &lands {
            [Some(_), None] => Access::Front,
            [None, Some(_)] => Access::Back,
            _ => Access::Both,
        };
        let shape = lands.iter().flatten().next().map_or(((diameter_nm, 0), 0), |land| feature(land, frame));
        return vec![probe(at, access, Some(Hole { diameter_nm, plated: true }), shape)];
    }
    lands
        .iter()
        .zip([Access::Front, Access::Back])
        .filter_map(|(land, access)| land.as_ref().map(|land| probe(touch_point(land), access, None, feature(land, frame))))
        .collect()
}

/// The unplated round holes and slots of one placement. They carry no copper, and a tester
/// checks that they stay open and separate.
fn opening_probes<'a>(footprint: &'a FootprintView<'_>, reference: &'a str) -> impl Iterator<Item = Probe> + 'a {
    let holes = footprint.non_plated_holes.iter().map(|hole| (hole.center, hole.diameter_nm, (hole.diameter_nm, 0)));
    let slots = footprint.mechanical_slots.iter().map(|slot| {
        let [a, b] = slot.cap_centres();
        let width = slot.width_nm();
        (slot_center(*slot), width, ((a.x_nm - b.x_nm).abs() + width, (a.y_nm - b.y_nm).abs() + width))
    });
    holes.chain(slots).map(move |(at, diameter_nm, size_nm)| Probe {
        via: false,
        reference: reference.to_owned(),
        pin: String::new(),
        at: (at.x_nm, at.y_nm),
        access: Access::Both,
        hole: Some(Hole { diameter_nm, plated: false }),
        size_nm,
        rotation: 0,
        covered: None,
    })
}

/// Net identity of each physical point, so copper that touches is one net in the file.
struct Nets<'a> {
    routed: RoutedNets,
    copper: &'a CopperPresentation,
    /// Islands without a net that hold more than one point, with their made-up names.
    floating: BTreeMap<usize, String>,
}

impl Nets<'_> {
    /// A pad's net from the schematic, whatever copper touches it, else its floating island.
    fn pad(&self, footprint: &str, pad: &str) -> Option<String> {
        let name = self.routed.pad_name(footprint, pad);
        if !name.is_empty() {
            return Some(name.to_owned());
        }
        let island = self.copper.copper.pads.get(&(footprint.to_owned(), pad.to_owned()))?;
        self.floating.get(island).cloned()
    }

    /// A via's net from the copper it belongs to, spelled as the pads of that net are.
    fn via(&self, id: Uuid) -> Result<Option<String>, String> {
        if let Some(gap) = self.copper.net_gaps.get(&id) {
            let reason = match gap {
                crate::board::track::NetGap::Conflict => "joins two or more nets",
                crate::board::track::NetGap::Unresolved => "is assigned to a net that is no longer active",
            };
            return Err(format!("The test netlist cannot name the net of via {id}: its copper {reason}. Run Check design, then generate again."));
        }
        if let Some(name) = self.copper.routed_members.get(&id).and_then(|&member| self.routed.member_name(member)) {
            return Ok(Some(name.to_owned()));
        }
        if let Some(name) = self.copper.names.get(&id) {
            return Ok(Some(name.clone()));
        }
        if let Some(name) = self.routed.object(id).net.filter(|name| !name.is_empty()) {
            return Ok(Some(name.to_owned()));
        }
        Ok(self.copper.copper.vias.get(&id).and_then(|island| self.floating.get(island)).cloned())
    }
}

/// Short stand-ins for texts a field cannot hold, numbered in order of first use.
struct Aliases {
    prefix: &'static str,
    /// Columns of the field, and the longest stand-in allowed in it.
    columns: usize,
    longest: usize,
    given: BTreeMap<String, String>,
}

impl Aliases {
    /// The text itself when it fits its field and cannot be mistaken for a stand-in.
    fn fit(&mut self, text: &str) -> Result<String, String> {
        let plain = text.len() <= self.columns && text.bytes().all(|byte| byte.is_ascii_graphic());
        if plain && !text.starts_with(self.prefix) && text != NO_NET {
            return Ok(text.to_owned());
        }
        if let Some(alias) = self.given.get(text) {
            return Ok(alias.clone());
        }
        let alias = format!("{}{}", self.prefix, self.given.len() + 1);
        if alias.len() > self.longest {
            return Err(format!("The test netlist format cannot list this many names longer than {} characters.", self.columns));
        }
        self.given.insert(text.to_owned(), alias.clone());
        Ok(alias)
    }

    /// The stand-ins in the order they were given.
    fn in_order(&self) -> Vec<(&str, &str)> {
        let mut given: Vec<_> = self.given.iter().map(|(text, alias)| (alias.as_str(), text.as_str())).collect();
        given.sort_by_key(|(alias, _)| (alias.len(), *alias));
        given
    }
}

/// Spell a text in printable ASCII, with `\u{...}` for everything else and for the backslash,
/// so it can be read back exactly.
fn ascii(text: &str) -> String {
    text.chars().fold(String::new(), |mut out, c| {
        if c == ' ' || (c.is_ascii_graphic() && c != '\\') {
            out.push(c);
        } else {
            out.extend(c.escape_unicode());
        }
        out
    })
}

/// Write one record, padded to the fixed length. Text beyond it would shift nothing but is cut.
fn record(out: &mut String, text: &str) {
    let text: String = text.chars().take(COLUMNS).collect();
    let _ = writeln!(out, "{text:<COLUMNS$}");
}

/// List full names for their stand-ins as comments. A long name continues on further lines,
/// which start with `+` in place of `=`.
fn explain(out: &mut String, alias: &str, text: &str) {
    let lead = format!("C  {alias} ");
    let text: Vec<char> = ascii(text).chars().collect();
    for (index, part) in text.chunks(COLUMNS - lead.len() - 4).enumerate() {
        // Quotes keep leading and trailing spaces visible.
        record(out, &format!("{lead}{} \"{}\"", if index == 0 { '=' } else { '+' }, part.iter().collect::<String>()));
    }
}

/// Round a length to file units, half away from zero.
pub(super) fn units(nm: i64) -> i64 {
    (nm.abs() + UNIT_NM / 2) / UNIT_NM * nm.signum()
}

/// A size field: at least one unit, and at most what four digits hold (25.4 mm). A larger
/// feature is stated at that limit, which still lies inside it.
fn size(nm: i64) -> i64 {
    units(nm).clamp(1, MAX_SIZE)
}

/// Format one test record. `layers` is the copper layer count, which names the back side.
fn write_probe(out: &mut String, probe: &Probe, [net, reference, pin]: [&str; 3], layers: usize, frame: Frame) -> Result<(), String> {
    let at = frame.to_output(Point { x_nm: probe.at.0, y_nm: probe.at.1 });
    let (x, y) = (units(at.x_nm), units(at.y_nm));
    if x.abs() > MAX_COORDINATE || y.abs() > MAX_COORDINATE {
        return Err("The test netlist format holds positions up to 2.54 m from the origin. Choose an origin nearer the board.".into());
    }
    let code = match probe.hole {
        Some(Hole { plated: true, .. }) => "317",
        Some(Hole { plated: false, .. }) => "367",
        None => "327",
    };
    let dash = if pin.is_empty() { ' ' } else { '-' };
    let middle = if probe.via { 'M' } else { ' ' };
    let hole = probe.hole.map_or_else(|| " ".repeat(6), |hole| format!("D{:04}{}", size(hole.diameter_nm), if hole.plated { 'P' } else { 'U' }));
    let access = match probe.access {
        Access::Both => 0,
        Access::Front => 1,
        Access::Back => layers,
    };
    let (width, height) = probe.size_nm;
    let height = if height == 0 { 0 } else { size(height) };
    let mask = probe.covered.map_or_else(String::new, |[front, back]| format!(" S{}", u8::from(front) + 2 * u8::from(back)));
    let turn = probe.rotation;
    record(
        out,
        &format!(
            "{code}{net:<NET_COLUMNS$}   {reference:<REFERENCE_COLUMNS$}{dash}{pin:<PIN_COLUMNS$}{middle}{hole}A{access:02}X{x:+07}Y{y:+07}X{:04}Y{height:04}R{turn:03}{mask}",
            size(width)
        ),
    );
    Ok(())
}

impl BoardView<'_> {
    /// Refuse a board that no longer matches the schematic: the file would then approve boards
    /// the current design rejects, or the other way around.
    fn require_current_netlist(self) -> Result<(), String> {
        let mut reasons = crate::board::assembly::pending_parts(self.project());
        if self.net_names_pending() {
            reasons.push("nets changed in the schematic".into());
        }
        if reasons.is_empty() {
            return Ok(());
        }
        Err(format!("The board does not match the schematic: {}. Apply Update PCB, then generate the test netlist again.", reasons.join("; ")))
    }

    /// Write the test netlist in `frame`, which `frame_id` names. Records are grouped by net
    /// name, points without a net follow, and unplated holes come last.
    ///
    /// # Errors
    ///
    /// Refuses a board that Update PCB would change, pours that have not been calculated, a via
    /// whose copper names no single net, and names or positions the format cannot hold.
    pub(super) fn test_netlist(self, frame: Frame, frame_id: &str) -> Result<String, String> {
        self.require_current_netlist()?;
        if !self.zones().is_empty() {
            match self.filled_zones() {
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(format!("The test netlist needs the copper pours: {error}")),
                None => return Err("The test netlist needs the copper pours. Pour copper, then generate again.".into()),
            }
        }
        let setup = self.setup().ok_or("Initialize the board setup before generating fabrication outputs.")?;
        let faces = super::aperture_copper_faces(setup);
        let layers = setup.copper_stack().count();
        let copper = self.copper_presentation(false)?;
        let footprints: Vec<_> = self.footprints().collect();
        let mut nets = Nets { routed: RoutedNets::new(self), copper: &copper, floating: BTreeMap::new() };

        // Copper without a net may still join several points. They need one shared name, or a
        // correct board would be reported as shorted.
        let mut members = BTreeMap::<usize, usize>::new();
        for footprint in &footprints {
            for pad in footprint.pads.iter().filter(|pad| pad.copper.is_some() && nets.pad(&footprint.id, &pad.number).is_none()) {
                if let Some(island) = copper.copper.pads.get(&(footprint.id.clone(), pad.number.clone())) {
                    *members.entry(*island).or_default() += 1;
                }
            }
        }
        for via in self.vias() {
            if nets.via(via.id)?.is_none()
                && let Some(island) = copper.copper.vias.get(&via.id)
            {
                *members.entry(*island).or_default() += 1;
            }
        }
        let taken: BTreeSet<&str> = nets.routed.names().chain(copper.names.values().map(String::as_str)).collect();
        let mut free = (1..).map(|number| format!("NO_NET_{number}")).filter(|name| !taken.contains(name.as_str()));
        let floating = members.into_iter().filter(|(_, points)| *points > 1).filter_map(|(island, _)| Some((island, free.next()?))).collect();
        nets.floating = floating;

        let mut probes = Vec::new();
        for footprint in &footprints {
            let reference = self.placement(&footprint.id).and_then(Footprint::schematic_owner).map_or("", |_| footprint.reference.as_ref());
            for pad in footprint.pads.iter().filter(|pad| pad.copper.is_some()) {
                let net = nets.pad(&footprint.id, &pad.number);
                probes.extend(pad_probes(pad, reference, faces, frame).into_iter().map(|probe| (net.clone(), probe)));
            }
            probes.extend(opening_probes(footprint, reference).map(|probe| (None, probe)));
        }
        for via in self.vias() {
            let opens = |bottom| self.via_protection(via).is_some_and(|protection| protection.opens_mask(bottom));
            probes.push((
                nets.via(via.id)?,
                Probe {
                    via: true,
                    reference: String::new(),
                    pin: String::new(),
                    at: (via.at.x_nm, via.at.y_nm),
                    access: Access::Both,
                    hole: Some(Hole { diameter_nm: via.drill_nm, plated: true }),
                    size_nm: (via.diameter_nm, 0),
                    rotation: 0,
                    covered: Some([!opens(false), !opens(true)]),
                },
            ));
        }
        let last = |(net, probe): &(Option<String>, Probe)| (probe.covered.is_none(), net.is_none());
        probes.sort_by(|a, b| last(a).cmp(&last(b)).then_with(|| a.cmp(b)));

        let mut names = Aliases { prefix: ALIAS, columns: NET_COLUMNS, longest: ALIAS.len() + 5, given: BTreeMap::new() };
        let mut references = Aliases { prefix: "~", columns: REFERENCE_COLUMNS, longest: REFERENCE_COLUMNS, given: BTreeMap::new() };
        let mut pins = Aliases { prefix: "~", columns: PIN_COLUMNS, longest: PIN_COLUMNS, given: BTreeMap::new() };
        let mut body = String::new();
        for (net, probe) in &probes {
            let net = net.as_deref().map_or_else(|| Ok(NO_NET.to_owned()), |net| names.fit(net))?;
            let reference = if probe.via { "VIA".to_owned() } else { references.fit(&probe.reference)? };
            let pin = pins.fit(&probe.pin)?;
            write_probe(&mut body, probe, [&net, &reference, &pin], layers, frame)?;
        }

        let mut out = String::new();
        record(&mut out, &format!("C  PCBcraft {} bare-board test netlist", env!("CARGO_PKG_VERSION")));
        record(&mut out, &format!("{FRAME_COMMENT}{frame_id}"));
        record(&mut out, &format!("P  JOB   {}", ascii(&self.project().name)));
        for parameter in ["P  UNITS CUST 0", "P  VER   IPC-D-356A", "P  IMAGE PRIMARY"] {
            record(&mut out, parameter);
        }
        for (alias, name) in names.in_order() {
            let shown: String = ascii(name).chars().take(ALIASED_NAME_COLUMNS).collect();
            record(&mut out, &format!("P  {alias:<10} {shown}"));
            if shown != name {
                explain(&mut out, alias, name);
            }
        }
        for (kind, given) in [("REF", &references), ("PIN", &pins)] {
            for (alias, text) in given.in_order() {
                explain(&mut out, &format!("{kind} {alias}"), text);
            }
        }
        out.push_str(&body);
        record(&mut out, "999");
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Texts that fit stay as they are; the rest get numbered stand-ins, one per text, and the
    /// comments spell every character of the original.
    #[test]
    fn long_or_unusual_texts_get_stable_stand_ins() {
        let mut names = Aliases { prefix: ALIAS, columns: NET_COLUMNS, longest: 10, given: BTreeMap::new() };
        for text in ["GND", "EXACTLY_14_COL", "/USB+(D)"] {
            assert_eq!(names.fit(text).unwrap(), text);
        }
        for (text, alias) in
            [("FIFTEEN_COLUMNS", "NNAME1"), ("has space", "NNAME2"), ("N/C", "NNAME3"), ("NNAME7", "NNAME4"), ("FIFTEEN_COLUMNS", "NNAME1")]
        {
            assert_eq!(names.fit(text).unwrap(), alias);
        }
        assert_eq!(names.in_order()[1], ("NNAME2", "has space"));
        let mut pins = Aliases { prefix: "~", columns: PIN_COLUMNS, longest: PIN_COLUMNS, given: BTreeMap::new() };
        assert!((1..=999).all(|pin| pins.fit(&format!("SHIELD{pin}")).is_ok()));
        assert!(pins.fit("ONE_TOO_MANY").unwrap_err().contains("4 characters"));
        assert_eq!(ascii("Å \\ b"), "\\u{c5} \\u{5c} b");
        let mut out = String::new();
        explain(&mut out, "NNAME1", &"x".repeat(100));
        let lines: Vec<_> = out.lines().collect();
        assert!(lines.iter().all(|line| line.len() == COLUMNS) && lines.len() == 2);
        assert!(lines[0].starts_with("C  NNAME1 = \"x") && lines[1].starts_with("C  NNAME1 + \"x"));
        assert_eq!(out.matches('x').count(), 100);
    }

    /// Lengths round to the nearest 0.0001 inch on both sides of zero, and sizes stay in their field.
    #[test]
    fn lengths_round_to_file_units() {
        for (nm, expected) in [(0, 0), (1_269, 0), (1_270, 1), (-1_269, 0), (-1_270, -1), (25_400_000, 10_000)] {
            assert_eq!(units(nm), expected, "{nm}");
        }
        assert_eq!((size(1), size(1_000_000), size(40_000_000)), (1, 394, 9_999));
    }
}
