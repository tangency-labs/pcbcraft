use super::{CoordinateFrame, Layer, LayerRole, Mark, PadMarks, add, charge, coordinate, decimal, point, xy};
use crate::schematic::Point;
use std::{collections::BTreeMap, sync::Arc};

/// Most coordinates of one region contour outside a pour, its closing point included, counted as
/// written, before arcs are flattened. The writer's longest is a filled board drawing; footprint
/// circles are 96-sided.
const MAX_REGION_COORDINATES: usize = crate::board::drawing::MAX_FILLED_POINTS + 1;
/// Most points of one region contour outside a pour once its arcs are flattened. Each arc counts
/// once against [`MAX_REGION_COORDINATES`] but flattens to up to 1024 points; the crossing check
/// of a longer contour than this would cost more than the whole review budget (`MAX_MARKS`), so
/// it is refused while it is read.
pub(super) const MAX_REGION_VERTICES: usize = 11_313;
/// Longest contour filled by ear clipping, whose work grows with the cube of its length. Longer
/// contours use the pour sweep after the same crossing check, and both charge their work to the
/// mark budget.
const MAX_CLIPPED_COORDINATES: usize = 64;
/// Edge tests or sweep visits charged as one mark of the review budget.
const TESTS_PER_MARK: usize = 64;

enum Aperture {
    Circle(i64),
    Rectangle([i64; 2]),
    Obround([i64; 2]),
    Diamond(i64),
    Macro(Arc<[Mark]>),
}

#[derive(Default)]
struct Plot {
    role: Option<LayerRole>,
    /// The X2 copper layer number from the file function, for copper plots.
    copper: Option<u8>,
    polarity: Option<bool>,
    format: bool,
    metric: bool,
    dark: bool,
    linear: bool,
    frame: Option<CoordinateFrame>,
    apertures: BTreeMap<u32, Aperture>,
    macros: BTreeMap<String, Arc<[Mark]>>,
    selected: Option<u32>,
    at: Option<Point>,
    /// An open region outside a pour: its one contour, with arcs flattened for display.
    region: Option<Vec<Point>>,
    /// Coordinates written in the open region, each arc counted once before it is flattened.
    region_coordinates: usize,
    /// An open copper pour region: its contours, with arcs flattened for display.
    pour: Option<Vec<Vec<Point>>>,
    /// Vertices in the open pour, counted as they are added.
    pour_vertices: usize,
    /// The attribute dictionary's aperture function is Conductor, which only pours give regions.
    conductor: bool,
    /// G75 has selected multi-quadrant arcs, the only arc mode the writer uses.
    multi_quadrant: bool,
    /// The circular interpolation direction, clockwise when true, while G02 or G03 is active.
    arc: Option<bool>,
    marks: Vec<Mark>,
    /// The component reference and pin number of the `.P` attribute in force, if any.
    pin: Option<(String, String)>,
    /// Marks drawn while a `.P` attribute was in force, grouped by pin in plot order.
    pads: Vec<PadMarks>,
}

/// Parse the PCBcraft writer's line-delimited X2 subset, including rounded and polygon pad macros.
/// Fail a layer on unsupported geometry rather than showing a partial manufacturing plot.
///
/// The layer's `pads` lists the mark ranges drawn while a `.P` object attribute was in force, on
/// any layer that carries one. Pin naming is best effort: a malformed `.P` value does not fail
/// the read but leaves the marks that follow it anonymous until the next `.P` or delete, so a
/// successful read is complete geometry, not complete pin evidence.
pub(super) fn read(text: &str, budget: &mut usize) -> Result<(Layer, CoordinateFrame), String> {
    const MAX_DEFINITIONS: usize = 65_536;
    let mut plot = Plot::default();
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    loop {
        let line = lines.next().ok_or("Missing Gerber end record")?;
        if line == "M02*" {
            break;
        }
        if line.len() > 16_384 {
            return Err("Gerber record is too long".into());
        }
        if plot.apertures.len() + plot.macros.len() > MAX_DEFINITIONS {
            return Err("Gerber plot has too many aperture definitions".into());
        }
        if let Some(name) = line.strip_prefix("%AM").and_then(|name| name.strip_suffix('*')) {
            let polygon_pad = name.starts_with("PolyPad");
            if !(polygon_pad || name.starts_with("RoundRect")) || plot.macros.contains_key(name) {
                return Err("Unsupported or duplicate aperture macro".into());
            }
            let mut marks = Vec::new();
            loop {
                let record = lines.next().ok_or("Unterminated aperture macro")?;
                if record == "%" {
                    break;
                }
                let (max_primitives, max_record) = if polygon_pad { (65, 2048) } else { (9, 512) };
                if marks.len() >= max_primitives || record.len() > max_record {
                    return Err("Aperture macro has too many primitives".into());
                }
                marks.push(macro_primitive(record, polygon_pad)?);
            }
            if marks.is_empty() {
                return Err("Gerber aperture macro has no primitives".into());
            }
            plot.macros.insert(name.into(), marks.into());
        } else {
            let before = plot.marks.len();
            plot.record(line, budget).map_err(|error| format!("{error} ({})", line.chars().take(75).collect::<String>()))?;
            plot.attribute_pin(before);
        }
    }
    let role = plot.role.ok_or("Gerber file function is missing")?;
    let frame = plot.frame.ok_or("Gerber coordinate frame is missing")?;
    let is_mask = matches!(role, LayerRole::TopMask | LayerRole::BottomMask);
    if lines.next().is_some() || plot.region.is_some() || plot.pour.is_some() || !plot.ready() || plot.polarity != Some(!is_mask) {
        return Err("Incomplete or unsupported PCBcraft Gerber plot".into());
    }
    let layer = Layer {
        name: String::new(),
        role,
        copper: plot.copper,
        drilled: None,
        panel_copies: super::super::panel_copies(text),
        marks: plot.marks,
        tools: Vec::new(),
        pads: plot.pads,
    };
    Ok((layer, frame))
}

impl Plot {
    /// Credit the marks one record added, from index `before` on, to the `.P` pin in force.
    /// Consecutive objects of the same pin extend one entry; marks drawn with no pin in force,
    /// or none at all, change nothing.
    fn attribute_pin(&mut self, before: usize) {
        let end = self.marks.len();
        let Some((reference, pin)) = self.pin.as_ref().filter(|_| end > before) else { return };
        match self.pads.last_mut() {
            Some(last) if last.marks.end == before && last.reference == *reference && last.pin == *pin => last.marks.end = end,
            _ => self.pads.push(PadMarks { reference: reference.clone(), pin: pin.clone(), marks: before..end }),
        }
    }

    /// Geometry requires the writer's common frame, metric units and dark primitives, in
    /// linear or circular interpolation mode.
    fn calibrated(&self) -> bool {
        self.format && self.metric && self.dark && self.frame.is_some()
    }

    /// A complete plot ends in linear mode, which the writer restores after every arc.
    fn ready(&self) -> bool {
        self.calibrated() && self.linear
    }

    /// Handle format and drawing records; attribute dictionaries carry no additional geometry.
    fn record(&mut self, record: &str, budget: &mut usize) -> Result<(), String> {
        match record {
            "%FSLAX46Y46*%" => self.format = true,
            "%MOMM*%" => self.metric = true,
            "%LPD*%" => self.dark = true,
            "G01*" => {
                self.linear = true;
                self.arc = None;
            }
            // Circular outlines, and the arcs of pour and pad regions (§4.10.2 allows G02 and
            // G03 inside a region).
            "G02*" | "G03*" if self.multi_quadrant && self.calibrated() => {
                self.linear = false;
                self.arc = Some(record == "G02*");
            }
            "G75*" if self.region.is_none() && self.pour.is_none() => self.multi_quadrant = true,
            r if r.starts_with("%TF.SameCoordinates,") && self.frame.is_none() => {
                let value = r.strip_prefix("%TF.SameCoordinates,").and_then(|s| s.strip_suffix("*%")).ok_or("Invalid Gerber coordinate frame")?;
                self.frame = Some(CoordinateFrame::parse(value)?);
            }
            "%TF.FilePolarity,Positive*%" | "%TF.FilePolarity,Negative*%" => {
                if self.polarity.replace(record == "%TF.FilePolarity,Positive*%").is_some() {
                    return Err("Duplicate Gerber file polarity".into());
                }
            }
            "G36*" if self.region.is_none() && self.pour.is_none() && self.ready() => {
                if self.conductor {
                    self.pour = Some(Vec::new());
                    self.pour_vertices = 0;
                } else {
                    self.region = Some(Vec::new());
                    self.region_coordinates = 0;
                }
            }
            "G37*" if self.pour.is_some() => {
                let contours = self.pour.take().unwrap_or_default();
                if !self.linear || contours.is_empty() || contours.iter().any(|contour| contour.len() < 3 || contour.first() != contour.last()) {
                    return Err("Gerber region is open".into());
                }
                // Each contour is filled on its own and the region is their union (§4.10.1).
                for contour in &contours {
                    trapezoids(std::slice::from_ref(contour), &mut self.marks, budget)?;
                }
            }
            "G37*" => {
                let mut vertices = self.region.take().ok_or("No open region")?;
                // As for a pour, the region must end in linear mode: the writer restores G01 first.
                if !self.linear || vertices.len() < 3 || vertices.first() != vertices.last() {
                    return Err("Gerber region is open".into());
                }
                vertices.dedup();
                while vertices.len() > 1 && vertices.first() == vertices.last() {
                    vertices.pop();
                }
                if vertices.len() >= MAX_CLIPPED_COORDINATES {
                    charge(budget, crossing_charge(vertices.len()))?;
                    if crosses_itself(&vertices) {
                        return Err("Gerber region has crossing edges".into());
                    }
                    vertices.push(vertices[0]);
                    return trapezoids(&[vertices], &mut self.marks, budget);
                }
                for triangle in triangulate(vertices)? {
                    add(&mut self.marks, Mark::Polygon(Box::new(triangle)), budget)?;
                }
            }
            r if r.starts_with("G04") && r.strip_suffix('*').is_some_and(|comment| !comment.contains('*')) => {}
            r if r.starts_with("%TF.FileFunction,") => {
                if self.role.replace(role(r)?).is_some() {
                    return Err("Duplicate Gerber file function".into());
                }
                self.copper = copper_number(r);
            }
            r if ["%TF.GenerationSoftware,", "%TF.CreationDate,", "%TF.ProjectId,", "%TA.", "%TO.", "%TD"]
                .iter()
                .any(|prefix| r.starts_with(prefix))
                && r[1..].strip_suffix("*%").is_some_and(|attribute| !attribute.contains(['*', '%'])) =>
            {
                if r.starts_with("%TA.AperFunction,") || r == "%TD.AperFunction*%" || r == "%TD*%" {
                    self.conductor = r == "%TA.AperFunction,Conductor*%";
                }
                if let Some(value) = r.strip_prefix("%TO.P,").and_then(|value| value.strip_suffix("*%")) {
                    self.pin = pin_attribute(value);
                } else if r == "%TD.P*%" || r == "%TD*%" {
                    self.pin = None;
                }
            }
            r if r.starts_with("%ADD") => {
                let (id, aperture) = aperture(r, &self.macros)?;
                if self.apertures.insert(id, aperture).is_some() {
                    return Err("Duplicate Gerber aperture".into());
                }
            }
            r if r.starts_with('D') && r.ends_with('*') => {
                let id = r[1..r.len() - 1].parse::<u32>().map_err(|_| "Invalid aperture selection")?;
                if !self.apertures.contains_key(&id) {
                    return Err("Undefined aperture".into());
                }
                self.selected = Some(id);
            }
            r if r.starts_with('X') && r.ends_with('*') && self.pour.is_some() => self.pour_vertex(r)?,
            r if r.starts_with('X') && r.ends_with('*') && self.calibrated() => self.draw(r, budget)?,
            _ => return Err("Unsupported Gerber record".into()),
        }
        Ok(())
    }

    /// Add one vertex to an open pour. D02 starts a contour after the previous one closed; D01
    /// draws a line, or in G02/G03 mode an arc about its start plus I/J, flattened for display.
    fn pour_vertex(&mut self, record: &str) -> Result<(), String> {
        const MAX_POUR_VERTICES: usize = 4_000_000;
        let (position, operation) = record.split_once('D').ok_or("Expected explicit Gerber operation")?;
        let (position, offset) = match position.split_once('I') {
            Some((position, offset)) => (position, Some(offset)),
            None => (position, None),
        };
        let p = xy(position, coordinate)?;
        let previous = self.at.replace(p);
        let contours = self.pour.as_mut().ok_or("No open region")?;
        let before = contours.last().map_or(0, Vec::len);
        match (operation, self.arc, offset, contours.last_mut()) {
            ("02*", None, None, last) => {
                if last.is_some_and(|contour| contour.first() != contour.last()) {
                    return Err("Gerber region is open".into());
                }
                contours.push(vec![p]);
            }
            ("01*", None, None, Some(contour)) => contour.push(p),
            ("01*", Some(clockwise), Some(offset), Some(contour)) => {
                let start = previous.ok_or("No starting point for arc")?;
                let center = arc_center(start, p, offset)?;
                flatten(contour, start, p, center, clockwise);
            }
            _ => return Err("Unsupported Gerber region contour".into()),
        }
        // A move starts a contour of one vertex; a draw adds what it appended to the last one.
        self.pour_vertices += if operation == "02*" { 1 } else { contours.last().map_or(0, Vec::len) - before };
        if self.pour_vertices > MAX_POUR_VERTICES {
            return Err("Fabrication geometry exceeds the review limit".into());
        }
        Ok(())
    }

    /// Interpret a move, linear stroke, circular outline, flash or single-contour region vertex,
    /// refusing a region longer than [`MAX_REGION_COORDINATES`].
    /// An arc carries I/J offsets to its centre and becomes the display chords of its outline; in
    /// a region it becomes chords of the contour, checked and flattened as a pour arc is. A region
    /// starts with D02 and continues with D01, and only an arc may carry I/J.
    fn draw(&mut self, record: &str, budget: &mut usize) -> Result<(), String> {
        let (position, operation) = record.split_once('D').ok_or("Expected explicit Gerber operation")?;
        let (position, offset) = match position.split_once('I') {
            Some((position, offset)) => (position, Some(offset)),
            None => (position, None),
        };
        let p = xy(position, coordinate)?;
        let previous = self.at.replace(p);
        if let Some(region) = self.region.as_mut() {
            if self.region_coordinates >= MAX_REGION_COORDINATES {
                return Err("Unsupported Gerber region contour".into());
            }
            match (operation, self.arc, offset, region.is_empty()) {
                ("02*", None, None, true) | ("01*", None, None, false) => region.push(p),
                ("01*", Some(clockwise), Some(offset), false) => {
                    let start = previous.ok_or("No starting point for arc")?;
                    let center = arc_center(start, p, offset)?;
                    flatten(region, start, p, center, clockwise);
                }
                _ => return Err("Unsupported Gerber region contour".into()),
            }
            if region.len() > MAX_REGION_VERTICES {
                return Err("Unsupported Gerber region contour".into());
            }
            self.region_coordinates += 1;
            return Ok(());
        }
        // The writer moves and flashes without I/J offsets; one here belongs to an arc, which a
        // move or flash cannot be, so refuse it rather than plot geometry that was not authored.
        if operation == "02*" && offset.is_some() {
            return Err("Unsupported Gerber draw operation".into());
        }
        if operation == "02*" {
            return Ok(());
        }
        let aperture = self.selected.and_then(|id| self.apertures.get(&id)).ok_or("No active Gerber aperture")?;
        match (operation, self.arc, offset, aperture) {
            ("01*", None, None, Aperture::Circle(diameter_nm)) => {
                add(&mut self.marks, Mark::Stroke { ends: [previous.ok_or("No starting point for stroke")?, p], diameter_nm: *diameter_nm }, budget)
            }
            ("01*", Some(clockwise), Some(offset), Aperture::Circle(diameter_nm)) => {
                // One circle outline, such as a component courtyard, drawn as consecutive chords.
                let start = previous.ok_or("No starting point for arc")?;
                let center = arc_center(start, p, offset)?;
                let mut contour = vec![start];
                flatten(&mut contour, start, p, center, clockwise);
                for ends in contour.windows(2) {
                    add(&mut self.marks, Mark::Stroke { ends: [ends[0], ends[1]], diameter_nm: *diameter_nm }, budget)?;
                }
                Ok(())
            }
            ("03*", None, None, aperture) => aperture.flash(p, &mut self.marks, budget),
            _ => Err("Unsupported Gerber draw operation".into()),
        }
    }
}

/// The centre of a multi-quadrant arc from its start and I/J offsets. An arc needs a circle:
/// its centre may be neither of its end points, and equal ends draw a full circle. §4.7.2.2
/// leaves an arc whose end radii differ fuzzy within that difference; the writer's differ by
/// rounding only, and more than the 1 µm display flattening has no one curve to draw.
fn arc_center(start: Point, end: Point, offset: &str) -> Result<Point, String> {
    let (i, j) = offset.split_once('J').ok_or("Expected I and J offsets")?;
    let center = point(start.x_nm + coordinate(i)?, start.y_nm + coordinate(j)?);
    if center == start || center == end {
        return Err("Gerber arc without radius".into());
    }
    let radius = |at: Point| ((at.x_nm - center.x_nm) as f64).hypot((at.y_nm - center.y_nm) as f64);
    if (radius(start) - radius(end)).abs() > 1_000. {
        return Err("Gerber arc radius differs at its ends".into());
    }
    Ok(center)
}

impl Aperture {
    /// Expand a flash to artwork in the common output frame.
    fn flash(&self, center: Point, marks: &mut Vec<Mark>, budget: &mut usize) -> Result<(), String> {
        let shift = |p: Point| point(p.x_nm + center.x_nm, p.y_nm + center.y_nm);
        let mark = match self {
            Self::Circle(diameter_nm) => Mark::Stroke { ends: [center; 2], diameter_nm: *diameter_nm },
            Self::Rectangle(size_nm) => Mark::Rectangle { center, size_nm: *size_nm },
            Self::Obround([w, h]) => {
                let dx = (w - h).max(0) / 2;
                let dy = (h - w).max(0) / 2;
                Mark::Stroke { ends: [shift(point(-dx, -dy)), shift(point(dx, dy))], diameter_nm: *w.min(h) }
            }
            Self::Diamond(diameter) => {
                let r = diameter / 2;
                Mark::Polygon(Box::new([point(-r, 0), point(0, r), point(r, 0), point(0, -r)].map(shift)))
            }
            Self::Macro(shapes) => {
                for shape in shapes.iter() {
                    let shape = match shape {
                        Mark::Stroke { ends, diameter_nm } => Mark::Stroke { ends: ends.map(shift), diameter_nm: *diameter_nm },
                        Mark::Strip { ends, width_nm } => Mark::Strip { ends: ends.map(shift), width_nm: *width_nm },
                        Mark::Polygon(vertices) => Mark::Polygon(vertices.iter().copied().map(shift).collect()),
                        Mark::Rectangle { .. } => return Err("Unsupported Gerber macro flash".into()),
                    };
                    add(marks, shape, budget)?;
                }
                return Ok(());
            }
        };
        add(marks, mark, budget)
    }
}

/// Read the reference and pin fields of a `.P` attribute value, `<reference>,<pin>[,<function>]`,
/// undoing the writer's `\uXXXX` escapes (§§3.4.3–4). A value without both fields or with a
/// malformed escape names no pin, so its marks stay anonymous rather than refusing the plot.
fn pin_attribute(value: &str) -> Option<(String, String)> {
    let mut fields = value.split(',');
    let reference = unescape(fields.next()?)?;
    let pin = unescape(fields.next()?)?;
    (fields.count() <= 1 && !reference.is_empty()).then_some((reference, pin))
}

/// Replace each `\uXXXX` escape with its character; any other backslash is malformed.
fn unescape(field: &str) -> Option<String> {
    let mut text = String::with_capacity(field.len());
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        if chars.next()? != 'u' {
            return None;
        }
        let digits: String = chars.by_ref().take(4).collect();
        if digits.len() != 4 {
            return None;
        }
        text.push(char::from_u32(u32::from_str_radix(&digits, 16).ok()?)?);
    }
    Some(text)
}

/// The `Ln` number of an X2 copper file function, or `None` for any other function.
fn copper_number(record: &str) -> Option<u8> {
    let value = record.strip_prefix("%TF.FileFunction,")?.strip_suffix("*%")?;
    let mut fields = value.split(',');
    (fields.next()? == "Copper").then_some(())?;
    fields.next()?.strip_prefix('L')?.parse().ok()
}

/// Map X2 and X3 file-function tokens to fabrication roles without inferring them from filenames.
fn role(record: &str) -> Result<LayerRole, String> {
    let value = record.strip_prefix("%TF.FileFunction,").and_then(|r| r.strip_suffix("*%")).ok_or("Invalid X2 file function")?;
    let fields: Vec<_> = value.split(',').collect();
    Ok(match fields.as_slice() {
        ["Copper", layer, side] if layer.strip_prefix('L').is_some_and(|n| n.parse::<u8>().is_ok_and(|n| (1..=64).contains(&n))) => match *side {
            "Top" => LayerRole::TopCopper,
            "Inr" => LayerRole::InnerCopper,
            "Bot" => LayerRole::BottomCopper,
            _ => return Err("Unsupported X2 copper layer".into()),
        },
        // Ucamco Gerber 2026.05 §5.6.3 numbers component layers like the outer copper they face:
        // L1 from the top, the last copper layer from the bottom.
        ["Component", "L1", "Top"] => LayerRole::TopAssembly,
        ["Component", layer, "Bot"] if layer.strip_prefix('L').is_some_and(|n| n.parse::<u8>().is_ok_and(|n| (2..=64).contains(&n))) => {
            LayerRole::BottomAssembly
        }
        ["Soldermask", "Top"] => LayerRole::TopMask,
        ["Soldermask", "Bot"] => LayerRole::BottomMask,
        ["Paste", "Top"] => LayerRole::TopPaste,
        ["Paste", "Bot"] => LayerRole::BottomPaste,
        ["Glue", "Top"] => LayerRole::TopAdhesive,
        ["Glue", "Bot"] => LayerRole::BottomAdhesive,
        ["Legend", "Top"] => LayerRole::TopSilkscreen,
        ["Legend", "Bot"] => LayerRole::BottomSilkscreen,
        ["Profile", "NP"] => LayerRole::Profile,
        _ => return Err("Unsupported X2 file function".into()),
    })
}

/// Parse the aperture definitions the standalone board writer emits.
fn aperture(record: &str, macros: &BTreeMap<String, Arc<[Mark]>>) -> Result<(u32, Aperture), String> {
    let definition = record.strip_prefix("%ADD").and_then(|s| s.strip_suffix("*%")).ok_or("Invalid aperture definition")?;
    let shape = definition.trim_start_matches(|c: char| c.is_ascii_digit());
    let id = definition[..definition.len() - shape.len()].parse::<u32>().ok().filter(|id| *id >= 10).ok_or("Invalid aperture ID")?;
    let aperture = if let Some((kind, sizes)) = shape.split_once(',') {
        let dimensions: Vec<_> = sizes.split('X').collect();
        match (kind, dimensions.as_slice()) {
            ("C", [d]) => Aperture::Circle(size(d)?),
            ("R", [w, h]) => Aperture::Rectangle([size(w)?, size(h)?]),
            ("O", [w, h]) if (size(w)? - size(h)?) % 2 == 0 => Aperture::Obround([size(w)?, size(h)?]),
            ("P", [d, "4", "0.0"]) => Aperture::Diamond(size(d)?),
            _ => return Err("Unsupported aperture definition".into()),
        }
    } else {
        Aperture::Macro(macros.get(shape).ok_or("Undefined Gerber macro")?.clone())
    };
    Ok((id, aperture))
}

/// Require positive dimensions for dark artwork.
fn size(s: &str) -> Result<i64, String> {
    let value = decimal(s)?;
    if value > 0 { Ok(value) } else { Err("Invalid aperture dimensions".into()) }
}

/// Read exposed circles, strips and the bounded convex outlines emitted by the pad writer.
fn macro_primitive(record: &str, polygon_pad: bool) -> Result<Mark, String> {
    let fields: Vec<_> = record.strip_suffix('*').ok_or("Invalid aperture macro primitive")?.split(',').collect();
    let at = |x, y| -> Result<Point, String> { Ok(point(decimal(x)?, decimal(y)?)) };
    match fields.as_slice() {
        ["1", "1", d, x, y, "0"] => Ok(Mark::Stroke { ends: [at(x, y)?; 2], diameter_nm: size(d)? }),
        ["20", "1", d, ax, ay, bx, by, "0"] => {
            let ends = [at(ax, ay)?, at(bx, by)?];
            if ends[0] == ends[1] {
                return Err("Aperture macro strip has identical endpoints".into());
            }
            Ok(Mark::Strip { ends, width_nm: size(d)? })
        }
        ["4", "1", count, coordinates @ .., "0"] if polygon_pad => {
            let count = count.parse::<usize>().map_err(|_| "Invalid polygon aperture vertex count")?;
            if !(3..=32).contains(&count) || coordinates.len() != 2 * (count + 1) {
                return Err("Invalid polygon aperture vertex count".into());
            }
            let (pairs, _) = coordinates.as_chunks::<2>();
            let mut vertices = pairs.iter().map(|[x, y]| at(x, y)).collect::<Result<Vec<_>, _>>()?;
            if vertices.pop() != vertices.first().copied() || !crate::board::definition::PadShape::valid_polygon(&vertices, 0) {
                return Err("Invalid aperture macro polygon".into());
            }
            Ok(Mark::Polygon(vertices.into_boxed_slice()))
        }
        ["4", "1", "4", ax, ay, bx, by, cx, cy, dx, dy, ex, ey, "0"] if at(ax, ay)? == at(ex, ey)? => {
            let vertices = [at(ax, ay)?, at(bx, by)?, at(cx, cy)?, at(dx, dy)?];
            if triangulate(vertices.to_vec())?.len() != 2
                || !(0..4).all(|i| {
                    turn(vertices[i], vertices[(i + 1) % 4], vertices[(i + 2) % 4]).signum() == turn(vertices[0], vertices[1], vertices[2]).signum()
                })
            {
                return Err("Invalid aperture macro quadrilateral".into());
            }
            Ok(Mark::Polygon(Box::new(vertices)))
        }
        _ => Err("Unsupported aperture macro primitive".into()),
    }
}

fn turn(a: Point, b: Point, c: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - a.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(c.x_nm - a.x_nm)
}

/// Clip short regions into convex triangles after checking their edges.
/// Accept collinear collapsed pads, and reject crossings or non-collinear zero-area contours.
fn triangulate(mut points: Vec<Point>) -> Result<Vec<[Point; 3]>, String> {
    let area: i128 = points.iter().zip(points.iter().cycle().skip(1)).map(|(&a, &b)| turn(point(0, 0), a, b)).sum();
    if area == 0 {
        if let Some(edge) = points.windows(2).find(|edge| edge[0] != edge[1])
            && points.iter().any(|&p| turn(edge[0], edge[1], p) != 0)
        {
            return Err("Gerber region has zero signed area but is not collinear".into());
        }
        return Ok(Vec::new());
    }
    if area < 0 {
        points.reverse();
    }
    points.dedup();
    if crosses_itself(&points) {
        return Err("Gerber region has crossing edges".into());
    }
    let mut triangles = Vec::new();
    while points.len() >= 3 {
        let len = points.len();
        let (index, triangle) = (0..len)
            .find_map(|i| {
                let [prev, next] = [(i + len - 1) % len, (i + 1) % len];
                let [a, b, c] = [points[prev], points[i], points[next]];
                match turn(a, b, c) {
                    0 => Some((i, None)),
                    t if t > 0
                        && !points
                            .iter()
                            .enumerate()
                            .any(|(j, &p)| j != prev && j != i && j != next && turn(a, b, p) >= 0 && turn(b, c, p) >= 0 && turn(c, a, p) >= 0) =>
                    {
                        Some((i, Some([a, b, c])))
                    }
                    _ => None,
                }
            })
            .ok_or("Unsupported Gerber region geometry")?;
        triangles.extend(triangle);
        points.remove(index);
    }
    Ok(triangles)
}

/// Flatten a multi-quadrant arc into chords within 1 µm of its circle, for display only. Equal
/// start and end points draw a full circle (§4.7.2). Each chord is charged as one mark against
/// the package's shared review budget (`MAX_MARKS`), so a large circle or very many components
/// can exhaust it: the ZIP is still written, but the package no longer opens in Manufacturing.
fn flatten(contour: &mut Vec<Point>, start: Point, end: Point, center: Point, clockwise: bool) {
    let (dx, dy) = ((start.x_nm - center.x_nm) as f64, (start.y_nm - center.y_nm) as f64);
    let radius = dx.hypot(dy);
    let from = dy.atan2(dx);
    let mut sweep = ((end.y_nm - center.y_nm) as f64).atan2((end.x_nm - center.x_nm) as f64) - from;
    if clockwise && sweep >= 0. {
        sweep -= std::f64::consts::TAU;
    } else if !clockwise && sweep <= 0. {
        sweep += std::f64::consts::TAU;
    }
    let step = 2. * (1. - (1_000. / radius).min(1.)).acos();
    let chords = ((sweep.abs() / step.max(1e-3)).ceil() as usize).clamp(1, 1024);
    for k in 1..chords {
        let angle = from + sweep * k as f64 / chords as f64;
        contour.push(point(center.x_nm + (radius * angle.cos()).round() as i64, center.y_nm + (radius * angle.sin()).round() as i64));
    }
    contour.push(end);
}

/// Split pour contours into trapezoids under the nonzero rule, so the coincident cut-ins of a
/// contour cancel (§4.10); the region reader passes one contour at a time. One sweep over the distinct
/// vertex heights keeps only the edges crossing each band; a trapezoid grows while the same two
/// edges bound it, so the marks stay near the edge count rather than bands times spans.
/// Staggered holes can still keep many edges active in every band, so the sweep charges the
/// mark budget for its active-edge visits as it goes and stops as soon as the budget runs out.
pub(super) fn trapezoids(contours: &[Vec<Point>], marks: &mut Vec<Mark>, budget: &mut usize) -> Result<(), String> {
    struct Edge {
        low: Point,
        high: Point,
        winding: i32,
    }
    let mut edges: Vec<Edge> = contours
        .iter()
        .flat_map(|contour| contour.windows(2))
        .filter(|pair| pair[0].y_nm != pair[1].y_nm)
        .map(|pair| match pair[0].y_nm < pair[1].y_nm {
            true => Edge { low: pair[0], high: pair[1], winding: 1 },
            false => Edge { low: pair[1], high: pair[0], winding: -1 },
        })
        .collect();
    edges.sort_by_key(|edge| edge.low.y_nm);
    let mut heights: Vec<i64> = edges.iter().flat_map(|edge| [edge.low.y_nm, edge.high.y_nm]).collect();
    heights.sort_unstable();
    heights.dedup();
    let x_at = |edge: &Edge, y: f64| {
        edge.low.x_nm as f64 + (edge.high.x_nm - edge.low.x_nm) as f64 * (y - edge.low.y_nm as f64) / (edge.high.y_nm - edge.low.y_nm) as f64
    };
    let close = |marks: &mut Vec<Mark>, budget: &mut usize, (left, right, bottom): (usize, usize, i64), top: i64| {
        let at = |edge: usize, y: i64| point(x_at(&edges[edge], y as f64).round() as i64, y);
        let mut corners = vec![at(left, bottom), at(right, bottom), at(right, top), at(left, top)];
        corners.dedup();
        if corners.len() > 1 && corners.first() == corners.last() {
            corners.pop();
        }
        match corners.len() >= 3 {
            true => add(marks, Mark::Polygon(corners.into()), budget),
            false => Ok(()),
        }
    };
    let (mut active, mut next, mut open, mut visits) = (Vec::<usize>::new(), 0, Vec::<(usize, usize, i64)>::new(), 0);
    for band in heights.windows(2) {
        let (bottom, top) = (band[0], band[1]);
        active.retain(|&edge| edges[edge].high.y_nm > bottom);
        while next < edges.len() && edges[next].low.y_nm <= bottom {
            active.push(next);
            next += 1;
        }
        visits += active.len();
        charge(budget, visits / TESTS_PER_MARK)?;
        visits %= TESTS_PER_MARK;
        let middle = (bottom as f64 + top as f64) / 2.;
        active.sort_by(|&a, &b| x_at(&edges[a], middle).total_cmp(&x_at(&edges[b], middle)));
        let (mut spans, mut winding, mut left) = (Vec::new(), 0, 0);
        for &edge in &active {
            let before = winding;
            winding += edges[edge].winding;
            if before == 0 && winding != 0 {
                left = edge;
            } else if before != 0 && winding == 0 {
                spans.push((left, edge));
            }
        }
        // Spans are matched by their edge pair in sorted lists, not by scanning, so a band costs
        // about its span count rather than its open spans times its spans.
        let mut current = spans.clone();
        current.sort_unstable();
        let mut kept = Vec::with_capacity(spans.len());
        for span in open.drain(..) {
            if current.binary_search(&(span.0, span.1)).is_ok() {
                kept.push(span);
            } else {
                close(marks, budget, span, bottom)?;
            }
        }
        let mut continued: Vec<_> = kept.iter().map(|span| (span.0, span.1)).collect();
        continued.sort_unstable();
        for (left, right) in spans {
            if continued.binary_search(&(left, right)).is_err() {
                kept.push((left, right, bottom));
            }
        }
        open = kept;
    }
    let top = heights.last().copied().unwrap_or_default();
    for span in open {
        close(marks, budget, span, top)?;
    }
    Ok(())
}

/// Review budget the crossing check of a closed contour of `vertices` points takes: one mark per
/// [`TESTS_PER_MARK`] pairs of edges. A pair count that does not fit in `usize` (65 536 points on
/// a 32-bit target such as the browser build) takes more than any budget instead of wrapping.
pub(super) fn crossing_charge(vertices: usize) -> usize {
    vertices.checked_mul(vertices).map_or(usize::MAX, |pairs| pairs / 2 / TESTS_PER_MARK)
}

/// Compare each pair of nonconsecutive edges in a closed contour without repeated points.
/// Strictly opposite turns on both edges detect crossings between their interiors.
fn crosses_itself(points: &[Point]) -> bool {
    let edges = points.iter().copied().zip(points.iter().copied().cycle().skip(1));
    for (index, (a, b)) in edges.clone().enumerate() {
        if edges
            .clone()
            .skip(index + 2)
            .any(|(c, d)| turn(a, b, c).signum() * turn(a, b, d).signum() < 0 && turn(c, d, a).signum() * turn(c, d, b).signum() < 0)
        {
            return true;
        }
    }
    false
}
