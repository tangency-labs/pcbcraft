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
    fill::CapturedZoneFill,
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
        let [left, top, right, bottom] = land.contour().bounds();
        (((right - left).round() as i64, (bottom - top).round() as i64), 0)
    };
    if land.shape == PadShape::Circle {
        return ((land.size_nm.0, 0), 0);
    }
    if land.analytic.is_some() || land.shape.is_polygon() {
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

/// Points inside a land, the likeliest place for a probe first: its centre, the middles of its
/// triangles from the largest down, and for a polygon the middle of its widest stretch at each
/// height between two corners.
fn inner_points(land: &PadLand) -> Vec<Point> {
    use crate::board::definition::PadShape;
    let mut points = vec![land.center];
    if let Some(mesh) = land.analytic_layout_mesh() {
        let mut triangles: Vec<_> = mesh
            .triangles
            .iter()
            .filter_map(|triangle| {
                let [a, b, c] = triangle.map(|index| mesh.vertices_nm.get(index as usize).copied());
                let (a, b, c) = (a?, b?, c?);
                let area = ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
                let middle = |axis: usize| ((a[axis] + b[axis] + c[axis]) / 3.).round() as i64;
                Some((area, Point { x_nm: middle(0), y_nm: middle(1) }))
            })
            .collect();
        triangles.sort_by(|a, b| b.0.total_cmp(&a.0));
        points.extend(triangles.into_iter().map(|(_, at)| at));
    }
    if let PadShape::Polygon { points: corners, .. } = &land.shape {
        let heights: Vec<i64> = corners.iter().map(|at| at.y_nm).collect::<BTreeSet<_>>().into_iter().collect();
        let mut stretches: Vec<(f64, Point)> = heights
            .windows(2)
            .filter_map(|pair| {
                let y = pair[0].midpoint(pair[1]) as f64;
                let mut crossings: Vec<f64> = corners
                    .iter()
                    .zip(corners.iter().cycle().skip(1))
                    .filter(|(a, b)| (a.y_nm as f64 > y) != (b.y_nm as f64 > y))
                    .map(|(a, b)| a.x_nm as f64 + (y - a.y_nm as f64) / (b.y_nm - a.y_nm) as f64 * (b.x_nm - a.x_nm) as f64)
                    .collect();
                crossings.sort_by(f64::total_cmp);
                let widest = crossings.as_chunks::<2>().0.iter().map(|[left, right]| (right - left, left.midpoint(*right)));
                widest.max_by(|a, b| a.0.total_cmp(&b.0)).map(|(width, x)| (width, Point { x_nm: x.round() as i64, y_nm: y as i64 }))
            })
            .collect();
        stretches.sort_by(|a, b| b.0.total_cmp(&a.0));
        points.extend(stretches.into_iter().map(|(_, at)| at));
    }
    points
}

/// The board position the file gives for `at` in `frame`, once its coordinates are rounded.
fn written(at: Point, frame: Frame) -> Point {
    let at = frame.to_output(at);
    let [x, y] = frame.to_board_nm([at.x_nm, at.y_nm].map(|value| (units(value) * UNIT_NM) as f64));
    Point { x_nm: x as i64, y_nm: y as i64 }
}

/// A point of the land a probe can touch, inside the mask opening when the two share one of the
/// points tried. Each point is judged and returned where the file puts it in `frame`. `None`
/// when no tried point lies on the copper.
fn touch_point(land: &PadLand, opening: Option<&PadLand>, frame: Frame) -> Option<Point> {
    let (copper, open) = (land.contour(), opening.map(PadLand::contour));
    let exposed = |at: Point| open.as_ref().is_none_or(|open| open.covers_point(at));
    let center = written(land.center, frame);
    if copper.covers_point(center) && exposed(center) {
        return Some(center);
    }
    let mut on_copper = inner_points(land);
    on_copper.extend(opening.map(inner_points).unwrap_or_default());
    let mut on_copper: Vec<_> = on_copper.into_iter().map(|at| written(at, frame)).collect();
    on_copper.retain(|&at| copper.covers_point(at));
    on_copper.iter().copied().find(|&at| exposed(at)).or_else(|| on_copper.first().copied())
}

/// The middle of a slot.
fn slot_center(slot: ResolvedPlatedSlot) -> Point {
    let [a, b] = slot.cap_centres();
    Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: a.y_nm.midpoint(b.y_nm) }
}

/// The records of one pad: one for a hole, or one per outer side that carries its land. A pad
/// without copper on an outer side and without a hole cannot be reached and has none. The mask
/// state is the one at the position the file gives.
///
/// # Errors
///
/// Refuses a land on which no point to probe was found.
fn pad_probes(pad: &PadView, reference: &str, faces: [Option<Uuid>; 2], frame: Frame) -> Result<Vec<Probe>, String> {
    let sides = [Side::Front, Side::Back];
    let openings: [Option<PadLand>; 2] = std::array::from_fn(|index| pad.solder_mask_opening(sides[index], faces[index]));
    // Mask covers a side where no opening comes within `reach_nm` of the position.
    let covered = |at: Point, reach_nm: i64| {
        openings.each_ref().map(|opening| opening.as_ref().is_none_or(|opening| opening.contour().boundary_margin_nm(at) < -(reach_nm as f64)))
    };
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
        covered: Some(covered(written(at, frame), hole.map_or(0, |hole: Hole| hole.diameter_nm / 2))),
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
        return Ok(vec![probe(at, access, Some(Hole { diameter_nm, plated: true }), shape)]);
    }
    let mut probes = Vec::new();
    for ((land, opening), access) in lands.iter().zip(&openings).zip([Access::Front, Access::Back]) {
        let Some(land) = land else { continue };
        let at = touch_point(land, opening.as_ref(), frame)
            .ok_or_else(|| format!("The test netlist found no point to probe on the copper of pad {} of {reference}.", pad.number))?;
        probes.push(probe(at, access, None, feature(land, frame)));
    }
    Ok(probes)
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

/// The name an alias record carries. A name too long for it is cut and ends with `\` and its
/// stand-in, so two names that start alike stay apart; [`ascii`] never writes such an ending.
fn aliased_name(alias: &str, name: &str) -> String {
    let full = ascii(name);
    if full.len() <= ALIASED_NAME_COLUMNS && !full.ends_with(' ') {
        return full;
    }
    let kept: String = full.chars().take(ALIASED_NAME_COLUMNS - alias.len() - 1).collect();
    format!("{kept}\\{alias}")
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

/// Write the alias record of a net name, and the full name where the record cannot carry it.
fn list_alias(out: &mut String, alias: &str, name: &str) {
    let shown = aliased_name(alias, name);
    record(out, &format!("P  {alias:<10} {shown}"));
    if shown != name {
        explain(out, alias, name);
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
///
/// # Errors
///
/// Refuses a position or a hole size the fixed fields cannot hold.
fn write_probe(out: &mut String, probe: &Probe, [net, reference, pin]: [&str; 3], layers: usize, frame: Frame) -> Result<(), String> {
    let at = frame.to_output(Point { x_nm: probe.at.0, y_nm: probe.at.1 });
    let (x, y) = (units(at.x_nm), units(at.y_nm));
    if x.abs() > MAX_COORDINATE || y.abs() > MAX_COORDINATE {
        return Err("The test netlist format holds positions up to 2.54 m from the origin. Choose an origin nearer the board.".into());
    }
    if probe.hole.is_some_and(|hole| units(hole.diameter_nm) > MAX_SIZE) {
        return Err(format!(
            "The test netlist format holds holes up to 25.39 mm, and the hole at {:.3}, {:.3} mm is larger. \
             Draw it as a cut-out in the board outline, or turn the test netlist off.",
            at.x_nm as f64 / 1e6,
            at.y_nm as f64 / 1e6
        ));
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

    /// Write the test netlist in `frame`, which `frame_id` names, with the nets that `zone_fill`
    /// joins: the same pours the Gerber files are written from. Records are grouped by net
    /// name, points without a net follow, and unplated holes come last.
    ///
    /// # Errors
    ///
    /// Refuses a board that Update PCB would change, pours that are not ready (see
    /// [`super::pours::ready_fill`]), a via whose copper names no single net, and names,
    /// positions or hole sizes the format cannot hold.
    pub(super) fn test_netlist(self, frame: Frame, frame_id: &str, zone_fill: CapturedZoneFill) -> Result<String, String> {
        self.require_current_netlist()?;
        let fill = super::pours::ready_fill(self, zone_fill)?;
        let setup = self.setup().ok_or("Initialize the board setup before generating fabrication outputs.")?;
        let faces = super::aperture_copper_faces(setup);
        let layers = setup.copper_stack().count();
        let copper = self.copper_presentation_from(fill.as_deref())?;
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
                probes.extend(pad_probes(pad, reference, faces, frame)?.into_iter().map(|probe| (net.clone(), probe)));
            }
            probes.extend(opening_probes(footprint, reference).map(|probe| (None, probe)));
        }
        for via in self.vias() {
            let faces = [self.via_on_face(via, false), self.via_on_face(via, true)];
            // A blind via is a land on the one face it reaches, with no hole through the board; a
            // buried via has nothing on either face to probe.
            let access = match faces {
                [true, true] => Access::Both,
                [true, false] => Access::Front,
                [false, true] => Access::Back,
                [false, false] => continue,
            };
            let opens = |bottom: bool| faces[usize::from(bottom)] && self.via_protection(via).is_some_and(|protection| protection.opens_mask(bottom));
            probes.push((
                nets.via(via.id)?,
                Probe {
                    via: true,
                    reference: String::new(),
                    pin: String::new(),
                    at: (via.at.x_nm, via.at.y_nm),
                    hole: (access == Access::Both).then_some(Hole { diameter_nm: via.drill_nm, plated: true }),
                    access,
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
            list_alias(&mut out, alias, name);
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

    /// Names that start alike, names outside ASCII and names ending in a space are told apart by
    /// their alias records, and the package reviewer's reader gets every one back. Records of one
    /// net share its name, so a long name is not copied for each point.
    #[test]
    fn every_stand_in_leads_back_to_its_full_name() {
        use super::super::review::test_netlist::read;
        let long = "x".repeat(90);
        let names =
            [format!("{long}A"), format!("{long}B"), "Å \\ signal".to_owned(), "has space".to_owned(), "has space ".to_owned(), "µ".repeat(40)];
        let aliases: Vec<_> = (1..=names.len()).map(|number| format!("{ALIAS}{number}")).collect();
        let mut out = String::new();
        record(&mut out, &format!("{FRAME_COMMENT}Original"));
        record(&mut out, "P  UNITS CUST 0");
        let probe = Probe {
            via: false,
            reference: String::new(),
            pin: String::new(),
            at: (0, 0),
            access: Access::Front,
            hole: None,
            size_nm: (1_000_000, 0),
            rotation: 0,
            covered: None,
        };
        let mut shown = BTreeSet::new();
        for (alias, name) in aliases.iter().zip(&names) {
            list_alias(&mut out, alias, name);
            assert!(aliased_name(alias, name).len() <= ALIASED_NAME_COLUMNS);
            assert!(shown.insert(aliased_name(alias, name)), "{name} has a record of its own");
        }
        for alias in aliases.iter().chain(&aliases[..1]) {
            write_probe(&mut out, &probe, [alias, "", ""], 2, Frame::BOARD_ZERO).unwrap();
        }
        record(&mut out, "999");
        let (records, _) = read(&out, &mut 1_000).unwrap();
        let (named, repeated) = records.split_at(names.len());
        assert_eq!(named.iter().map(|record| record.net.to_string()).collect::<Vec<_>>(), names);
        assert!(std::sync::Arc::ptr_eq(&named[0].net, &repeated[0].net));
    }

    /// A land at the origin whose copper is `points`, with a nominal size that says nothing
    /// about them.
    fn polygon(points: &[(i64, i64)], stroke_nm: i64) -> PadLand {
        let at = |&(x, y): &(i64, i64)| Point { x_nm: x * 1_000, y_nm: y * 1_000 };
        PadLand {
            center: at(&(0, 0)),
            corners: [(-500, -500), (500, -500), (500, 500), (-500, 500)].map(|corner| at(&corner)),
            size_nm: (1_000_000, 1_000_000),
            shape: crate::board::definition::PadShape::Polygon { points: points.iter().map(at).collect(), stroke_nm },
            analytic: None,
            corner_radius_nm: 0,
            cardinal: true,
        }
    }

    /// A polygon pad is stated by the box around its own outline, and probed on its copper even
    /// when that leaves the anchor open. The probe goes into the mask opening where it can.
    #[test]
    fn polygon_pads_are_measured_and_probed_on_their_copper() {
        let square = |left: i64, right: i64| polygon(&[(left, -1_000), (right, -1_000), (right, 1_000), (left, 1_000)], 0);
        assert_eq!(feature(&square(-1_000, 1_000), Frame::BOARD_ZERO), ((2_000_000, 2_000_000), 0));
        assert_eq!(feature(&polygon(&[(-1_000, -1_000), (1_000, -1_000), (1_000, 1_000)], 200_000), Frame::BOARD_ZERO).0, (2_200_000, 2_200_000));

        let zero = Frame::BOARD_ZERO;
        assert_eq!(touch_point(&square(-1_000, 1_000), None, zero), Some(Point { x_nm: 0, y_nm: 0 }));
        assert_eq!(touch_point(&square(1_000, 2_000), None, zero), Some(Point { x_nm: 1_501_140, y_nm: 0 }));
        // A U, open at the anchor: the point lies on the bar, the widest part.
        let u = polygon(
            &[(-2_000, -1_000), (-1_000, -1_000), (-1_000, 1_000), (1_000, 1_000), (1_000, -1_000), (2_000, -1_000), (2_000, 2_000), (-2_000, 2_000)],
            0,
        );
        assert_eq!(touch_point(&u, None, zero), Some(Point { x_nm: 0, y_nm: 1_501_140 }));

        let opening = square(400, 600);
        assert_eq!(touch_point(&square(-1_000, 1_000), Some(&opening), zero), Some(Point { x_nm: 500_380, y_nm: 0 }), "inside the opening");
        assert_eq!(touch_point(&square(-1_000, 1_000), Some(&square(3_000, 4_000)), zero), Some(Point { x_nm: 0, y_nm: 0 }), "none shared");
    }

    /// The file rounds positions to 0.0001 inch. The anchor is inside this opening, but with an
    /// origin 1 µm to its left the file puts it 1 µm left, under the mask, so another point is
    /// taken and it stays in the opening as written.
    #[test]
    fn touch_points_are_judged_where_the_file_puts_them() {
        use crate::board::origin;
        let box_um = |left: i64, right: i64| polygon(&[(left, -1_000), (right, -1_000), (right, 1_000), (left, 1_000)], 0);
        let mut opening = box_um(0, 500);
        let crate::board::definition::PadShape::Polygon { points, .. } = &mut opening.shape else { panic!("polygon") };
        *points = points.iter().map(|point| Point { x_nm: if point.x_nm == 0 { -500 } else { point.x_nm }, ..*point }).collect();
        let frame = origin::Resolved {
            anchor: origin::Anchor::BoardZero,
            source: origin::Source::Builtin,
            at: Point { x_nm: -1_000, y_nm: 0 },
            axes: "x_right_y_up",
        }
        .frame();
        assert_eq!(written(Point { x_nm: 0, y_nm: 0 }, frame), Point { x_nm: -1_000, y_nm: 0 });
        let at = touch_point(&box_um(-1_000, 1_000), Some(&opening), frame).unwrap();
        assert!(opening.contour().covers_point(at), "{at:?}");
        assert_eq!(written(at, frame), at);
        assert_eq!(touch_point(&box_um(-1_000, 1_000), Some(&opening), Frame::BOARD_ZERO), Some(Point { x_nm: 0, y_nm: 0 }));
    }
}
