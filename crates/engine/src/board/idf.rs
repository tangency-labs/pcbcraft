//! IDF 3.0 export of one addressed board for mechanical tools.
//!
//! Written from the public IDF 3.0 specification (revision 1, 1996): a board file (`.emn`) with
//! the header, the board outline and its cutouts, drilled holes, keepouts and the component
//! placement, and a library file (`.emp`) with one electrical outline and height per part.
//!
//! All values are millimetres (`MM`), written exactly to the nanometre. Coordinates are measured
//! from the board's placement origin, the same origin as every other manufacturing output, with
//! X right and Y up seen from the top. Library outlines are in the part's own frame, also Y up.
//!
//! Placement follows the specification's steps: move the part's origin to X, Y; for a bottom
//! part flip it about its local Y axis; then turn it counterclockwise in its own frame. A
//! bottom-side turn is therefore clockwise seen from the top, so a bottom part at board rotation
//! `r` (counterclockwise seen from the top, after the mirror) is written at `(360 - r) % 360`.
//!
//! A part's outline is its courtyard and its height comes from the courtyard's recorded height
//! band: the band's lower bound is the mounting offset and its thickness the height. A part
//! with no recorded upper bound is listed in the findings and left out of both files, so no
//! height is invented. Content IDF cannot carry is reported, never dropped silently.

use super::{
    definition::{GraphicPurpose, HeightBand},
    fabrication::{Output, file_part},
    footprint_rule_area::Restriction,
    origin::Frame,
    view::BoardView,
};
use crate::{CommandError, Session, schematic::Point};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[cfg(test)]
mod tests;

/// Generate the addressed board's IDF 3.0 board and library files; edits nothing.
pub const EXPORT_IDF: &str = "pcb.export_idf";

/// The fixed header date, so the same board under the same project name always gives the same bytes.
pub const DATE: &str = "1970/01/01.00:00:00";

/// The source system field of both headers.
const SOURCE: &str = "\"PCBcraft\"";

/// One generated board and library file pair, the findings for content left out, and counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Export {
    /// The board file (`.emn`) followed by the library file (`.emp`).
    pub files: [Output; 2],
    /// One object per part without a height or courtyard, and per kind of content left out.
    pub findings: Vec<Value>,
    /// Written placements, library parts, holes, cutouts and keepouts, and parts left out.
    pub counts: Value,
}

/// Write nanometres as millimetres, exactly, with at least one decimal (`12.0`, `-0.0005`).
fn mm(nm: i64) -> String {
    let sign = if nm < 0 { "-" } else { "" };
    let (whole, fraction) = (nm.unsigned_abs() / 1_000_000, nm.unsigned_abs() % 1_000_000);
    let digits = format!("{fraction:06}");
    let digits = digits.trim_end_matches('0');
    format!("{sign}{whole}.{}", if digits.is_empty() { "0" } else { digits })
}

/// Write a string field: `"` has no escape in IDF, so it becomes `'`, and control characters
/// become `_`. The value is quoted when empty, when it holds a blank, and when it starts with
/// `#`, which would otherwise begin a comment line.
fn field(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if c == '"' {
                '\''
            } else if c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.starts_with('#') || cleaned.chars().any(char::is_whitespace) { format!("\"{cleaned}\"") } else { cleaned }
}

/// Twice the signed area of a closed polygon; positive is counterclockwise with Y up.
fn doubled_area(points: &[Point]) -> i128 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)
        })
        .sum()
}

/// Whether `point` lies strictly inside the closed polygon `ring` by the even-odd rule.
fn inside(point: Point, ring: &[Point]) -> bool {
    let (x, y) = (point.x_nm as f64, point.y_nm as f64);
    let n = ring.len();
    (0..n).fold(false, |inside, i| {
        let (a, b) = (ring[i], ring[(i + n - 1) % n]);
        let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
        if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax { !inside } else { inside }
    })
}

/// Whether two closed contours share a point: an edge of one crosses, touches or overlaps an
/// edge of the other.
fn contours_meet(a: &[Point], b: &[Point]) -> bool {
    let edges = |ring: &[Point]| (0..ring.len()).map(|i| (ring[i], ring[(i + 1) % ring.len()])).collect::<Vec<_>>();
    let (a, b) = (edges(a), edges(b));
    a.iter().any(|&(p, q)| b.iter().any(|&(r, s)| super::drc::courtyard::segments_meet(p, q, r, s)))
}

/// Whether a closed contour is a simple polygon: it encloses an area, no edge has zero length or
/// folds back onto the edge before it, and edges that are not neighbours never cross, touch or
/// overlap. `ring` must not repeat its first point.
fn is_simple(ring: &[Point]) -> bool {
    let n = ring.len();
    if n < 3 || doubled_area(ring) == 0 {
        return false;
    }
    let wide = |point: Point| (i128::from(point.x_nm), i128::from(point.y_nm));
    (0..n).all(|i| {
        let (a, b, c) = (ring[i], ring[(i + 1) % n], ring[(i + 2) % n]);
        let ((ax, ay), (bx, by), (cx, cy)) = (wide(a), wide(b), wide(c));
        let (ux, uy, vx, vy) = (ax - bx, ay - by, cx - bx, cy - by);
        // Neighbours share the corner `b`; they overlap when `c` lies back along the edge to `a`.
        let folds_back = ux * vy == uy * vx && ux * vx + uy * vy > 0;
        // The last edge is a neighbour of the first.
        let apart = (i + 2..n).filter(|j| i != 0 || *j != n - 1);
        a != b && !folds_back && apart.into_iter().all(|j| !super::drc::courtyard::segments_meet(a, b, ring[j], ring[(j + 1) % n]))
    })
}

/// Append one loop's point records under `label`, wound counterclockwise (Y up) when `ccw`
/// and clockwise otherwise, with straight edges and its first point repeated at the end.
/// `points` are already in the written frame and must not repeat their first point.
fn write_loop(text: &mut String, label: u32, points: &[Point], ccw: bool) {
    let mut ring = points.to_vec();
    if (doubled_area(&ring) > 0) != ccw {
        ring.reverse();
    }
    ring.extend(ring.first().copied());
    for point in ring {
        let _ = writeln!(text, "{label} {} {} 0", mm(point.x_nm), mm(point.y_nm));
    }
}

/// Drop a closed path's repeated last point.
fn open_ring(mut points: Vec<Point>) -> Vec<Point> {
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    points
}

/// Report `count` objects of one kind this export leaves out, when there are any.
fn left_out(findings: &mut Vec<Value>, kind: &str, count: usize, what: &str) {
    if count > 0 {
        findings.push(json!({"kind":kind,"count":count,"message":format!("Not exported: {count} {what}.")}));
    }
}

/// One library part: its geometry name, outline (local, Y up) and height above its offset.
struct Part {
    name: String,
    outline: Vec<Point>,
    height_nm: i64,
}

impl BoardView<'_> {
    /// The courtyard of a placed definition in its own frame with Y up, and its combined height
    /// band. One closed courtyard path is written as it is; several are replaced by their
    /// bounding rectangle, which the bool reports. `None` when the definition has no closed
    /// courtyard path.
    fn idf_courtyard(self, footprint: &str) -> Option<(Vec<Point>, HeightBand, bool)> {
        let definition = self.footprint_definition(footprint)?;
        let mut paths: Vec<(Vec<Point>, HeightBand)> = Vec::new();
        for rect in definition.graphics.iter().filter(|rect| rect.purpose == GraphicPurpose::Courtyard) {
            let (left, top) = (-rect.width_nm / 2, -rect.height_nm / 2);
            let (right, bottom) = (left + rect.width_nm, top + rect.height_nm);
            let corners = [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x, y)| {
                let (x, y) = super::rotate(x, y, rect.rotation);
                Point { x_nm: rect.center.x_nm + x, y_nm: rect.center.y_nm + y }
            });
            paths.push((corners.to_vec(), rect.height_band()));
        }
        for artwork in definition.artwork.iter().filter(|artwork| artwork.purpose == GraphicPurpose::Courtyard && artwork.graphic.closed()) {
            paths.extend(artwork.graphic.paths().into_iter().map(|path| (open_ring(path), artwork.height_band())));
        }
        paths.retain(|(points, _)| points.len() >= 3);
        let band = paths.iter().map(|(_, band)| *band).reduce(HeightBand::union)?;
        let flip = |point: &Point| Point { x_nm: point.x_nm, y_nm: -point.y_nm };
        if let [(points, _)] = paths.as_slice() {
            return Some((points.iter().map(flip).collect(), band, false));
        }
        let all: Vec<Point> = paths.iter().flat_map(|(points, _)| points.iter().map(flip)).collect();
        let (min_x, max_x) = (all.iter().map(|p| p.x_nm).min()?, all.iter().map(|p| p.x_nm).max()?);
        let (min_y, max_y) = (all.iter().map(|p| p.y_nm).min()?, all.iter().map(|p| p.y_nm).max()?);
        let bounds = [(min_x, min_y), (max_x, min_y), (max_x, max_y), (min_x, max_y)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        Some((bounds.to_vec(), band, true))
    }

    /// Write this board as IDF 3.0: the board file with the largest closed Board Outline contour
    /// as the outline and every contour directly inside it as a cutout, the board thickness,
    /// vias, pad drills and non-plated footprint holes, footprint rule areas that forbid tracks,
    /// vias or footprints as keepouts, and each placed part with a courtyard height; and the
    /// library file with one outline and height per footprint definition.
    ///
    /// The output depends only on the board and the project name, which the header and the file
    /// names carry, so the same board under the same name gives the same bytes. Fails
    /// without a board setup, a known thickness or a closed Board Outline, for curved outline
    /// drawings, when a closed outline drawing crosses or touches itself, and when closed outline
    /// drawings meet. Everything else the files leave out is reported in the findings.
    pub fn idf(self) -> Result<Export, String> {
        let project = self.project();
        let setup = self.setup().ok_or("Initialize the board setup before exporting IDF.")?;
        let thickness = setup
            .stackup()
            .finished_thickness_nm
            .or_else(|| setup.laminate_thickness_nm())
            .ok_or("Set the board's finished thickness or every stackup layer thickness before exporting IDF.")?;
        let frame: Frame = self.placement_origin()?.frame();
        let mut findings = Vec::new();

        let profile = self.profile_drawings()?;
        if profile.iter().any(|drawing| !drawing.arcs.is_empty()) {
            return Err("IDF export does not yet support curved Board Outline drawings.".into());
        }
        let closed: Vec<Vec<Point>> =
            profile.iter().filter(|drawing| drawing.closed && drawing.points.len() >= 3).map(|drawing| open_ring(drawing.points.clone())).collect();
        left_out(&mut findings, "open_outline", profile.len() - closed.len(), "open Board Outline paths");
        // A contour that meets itself has no inside, so neither its winding nor its nesting holds.
        if !closed.iter().all(|ring| is_simple(ring)) {
            return Err("A closed Board Outline drawing crosses or touches itself; redraw it as a simple closed shape before exporting IDF.".into());
        }
        let outer = closed
            .iter()
            .enumerate()
            .max_by_key(|(index, ring)| (doubled_area(ring).abs(), std::cmp::Reverse(*index)))
            .map(|(index, _)| index)
            .ok_or("Draw a closed Board Outline before exporting IDF.")?;
        // Nesting by one point is only sound when no two contours meet.
        if closed.iter().enumerate().any(|(index, ring)| closed[index + 1..].iter().any(|other| contours_meet(ring, other))) {
            return Err("Closed Board Outline drawings meet, so their nesting is ambiguous; separate them before exporting IDF.".into());
        }
        // A cutout lies inside the outline and no other contour; deeper nesting is an island.
        let cutouts: Vec<&Vec<Point>> = closed
            .iter()
            .enumerate()
            .filter(|(index, ring)| {
                *index != outer
                    && closed.iter().enumerate().filter(|(other, around)| other != index && inside(ring[0], around)).count() == 1
                    && inside(ring[0], &closed[outer])
            })
            .map(|(_, ring)| ring)
            .collect();
        left_out(
            &mut findings,
            "outline_piece",
            closed.len() - 1 - cutouts.len(),
            "closed Board Outline contours outside the outline or inside a cutout",
        );
        let to_output = |ring: &[Point]| ring.iter().map(|point| frame.to_output(*point)).collect::<Vec<_>>();
        let mut emn = format!(".HEADER\nBOARD_FILE 3.0 {SOURCE} {DATE} 1\n{} MM\n.END_HEADER\n", field(&format!("{}-{}", project.name, self.name())));
        let _ = writeln!(emn, ".BOARD_OUTLINE ECAD\n{}", mm(thickness));
        write_loop(&mut emn, 0, &to_output(&closed[outer]), true);
        for (index, ring) in cutouts.iter().enumerate() {
            write_loop(&mut emn, index as u32 + 1, &to_output(ring), false);
        }
        emn.push_str(".END_BOARD_OUTLINE\n");

        let footprints: Vec<_> = self.footprints().collect();
        let refdes = |reference: &str| if reference.is_empty() { "NOREFDES".to_owned() } else { field(reference) };
        let mut holes = String::new();
        let mut hole = |diameter: i64, at: Point, plating: &str, owner: &str, kind: &str| {
            let at = frame.to_output(at);
            let _ = writeln!(holes, "{} {} {} {plating} {owner} {kind} ECAD", mm(diameter), mm(at.x_nm), mm(at.y_nm));
        };
        // An IDF drilled hole goes through the whole board: a via with a span is not one.
        let (mut hole_count, mut partial_vias) = (0, 0);
        for via in self.vias() {
            if via.span.is_some() {
                partial_vias += 1;
            } else {
                hole(via.drill_nm, via.at, "PTH", "BOARD", "VIA");
                hole_count += 1;
            }
        }
        left_out(&mut findings, "partial_via", partial_vias, "blind or buried vias, which IDF drilled holes cannot describe");
        let (mut slots, mut machining, mut requirements) = (0, 0, 0);
        for footprint in &footprints {
            let owner = refdes(&footprint.reference);
            for pad in &footprint.pads {
                if let Some(drill) = pad.drill_nm {
                    hole(drill, pad.center, "PTH", &owner, "PIN");
                    hole_count += 1;
                    requirements += usize::from(pad.finished_hole.is_some());
                }
                slots += usize::from(pad.plated_slot.is_some());
            }
            for npth in &footprint.non_plated_holes {
                hole(npth.diameter_nm, npth.center, "NPTH", &owner, "MTG");
                hole_count += 1;
                machining += npth.machining.len();
                requirements += usize::from(npth.finished_hole.is_some());
            }
            // Placed pads do not carry their machining; the definition does.
            machining += self.footprint_definition(&footprint.id).map_or(0, |definition| definition.pads.iter().map(|pad| pad.machining.len()).sum());
            slots += footprint.mechanical_slots.len();
        }
        left_out(&mut findings, "slot", slots, "plated or mechanical slots, which IDF drilled holes cannot describe");
        left_out(&mut findings, "hole_machining", machining, "counterbores or countersinks; their pilot holes are written");
        left_out(&mut findings, "hole_requirement", requirements, "hole tolerances or press-fit requirements; the nominal holes are written");
        let _ = write!(emn, ".DRILLED_HOLES\n{holes}.END_DRILLED_HOLES\n");

        let order = super::padstack::copper_order(setup);
        let (top, bottom) = (order.first().copied(), order.last().copied());
        let wanted = [Restriction::Tracks, Restriction::Vias, Restriction::Footprints];
        let areas = super::footprint_rule_area::placed(self, |area| area.disallow.iter().any(|rule| wanted.contains(rule)))?;
        let (mut keepouts, mut with_openings, mut unsided, mut net_exceptions, mut via_records) = (0, 0, 0, 0, 0);
        let mut scoped_vias = Vec::new();
        for placed in &areas {
            let area = &placed.area;
            if !area.holes.is_empty() {
                with_openings += 1;
                continue;
            }
            let on_top = area.layers.iter().any(|layer| Some(*layer) == top);
            let on_bottom = area.layers.iter().any(|layer| Some(*layer) == bottom);
            let ring = to_output(&area.points);
            for rule in placed.disallow.iter().filter(|rule| wanted.contains(rule)) {
                let (section, record) = match rule {
                    Restriction::Tracks => {
                        let inner = order.len().saturating_sub(2);
                        let layers = if area.layers.len() == order.len() && on_top && on_bottom {
                            "ALL"
                        } else if on_top && on_bottom && area.layers.len() == 2 {
                            "BOTH"
                        } else if on_top && area.layers.len() == 1 {
                            "TOP"
                        } else if on_bottom && area.layers.len() == 1 {
                            "BOTTOM"
                        } else if !on_top && !on_bottom && area.layers.len() == inner {
                            "INNER"
                        } else {
                            unsided += 1;
                            continue;
                        };
                        ("ROUTE_KEEPOUT", Some(layers.to_owned()))
                    }
                    Restriction::Vias => ("VIA_KEEPOUT", None),
                    _ => {
                        let side = match (on_top, on_bottom) {
                            (true, true) => "BOTH",
                            (true, false) => "TOP",
                            (false, true) => "BOTTOM",
                            (false, false) => {
                                unsided += 1;
                                continue;
                            }
                        };
                        ("PLACE_KEEPOUT", Some(format!("{side} 0.0")))
                    }
                };
                let _ = writeln!(emn, ".{section} ECAD");
                if let Some(record) = record {
                    let _ = writeln!(emn, "{record}");
                }
                write_loop(&mut emn, 0, &ring, true);
                let _ = writeln!(emn, ".END_{section}");
                keepouts += 1;
                // A footprint restriction has no net, and named pads without a net let nothing through.
                net_exceptions += usize::from(*rule != Restriction::Footprints && !placed.exception.nets().is_empty());
                if *rule == Restriction::Vias {
                    via_records += 1;
                    // A via keepout record names no layers, so one on some copper layers widens to all.
                    if !order.iter().all(|layer| area.layers.contains(layer)) {
                        scoped_vias.push(json!({"record":via_records,"area":area.name}));
                    }
                }
            }
        }
        left_out(&mut findings, "keepout_opening", with_openings, "footprint rule areas with openings");
        left_out(&mut findings, "keepout_layers", unsided, "keepouts on copper layers IDF cannot name");
        left_out(
            &mut findings,
            "keepout_net_exception",
            net_exceptions,
            "route or via keepouts whose pad-net exception IDF cannot carry; they are written for every net",
        );
        if !scoped_vias.is_empty() {
            let count = scoped_vias.len();
            findings.push(json!({"kind":"via_keepout_layers","count":count,"keepouts":scoped_vias,
                "message":format!("Not exported: {count} copper layer limits of via keepouts, which IDF cannot name; they are written for a via on any layer.")}));
        }
        let unsupported = footprints
            .iter()
            .filter_map(|footprint| self.footprint_definition(&footprint.id))
            .flat_map(|definition| &definition.rule_areas)
            .map(|area| area.disallow.iter().filter(|rule| !wanted.contains(rule)).count())
            .sum();
        left_out(
            &mut findings,
            "keepout_restriction",
            unsupported,
            "pour or pad restrictions of footprint rule areas, which IDF keepouts cannot describe",
        );
        left_out(&mut findings, "pour_keepout", self.pour_keepouts().len(), "copper pour keepouts");

        let mut library: BTreeMap<String, Part> = BTreeMap::new();
        let mut placement = String::new();
        let (mut placed, mut without_height) = (0, 0);
        for footprint in &footprints {
            let Some(definition) = self.footprint_definition(&footprint.id) else {
                findings.push(json!({"kind":"no_definition","reference":footprint.reference,"footprint":footprint.id,
                    "message":format!("{} has no library definition, so its outline and height are unknown; it is not exported.", footprint.reference)}));
                continue;
            };
            let Some((outline, band, bounds)) = self.idf_courtyard(&footprint.id) else {
                findings.push(json!({"kind":"no_courtyard","reference":footprint.reference,"footprint":footprint.id,
                    "message":format!("{} has no closed courtyard, so its outline is unknown; it is not exported.", footprint.reference)}));
                continue;
            };
            if !is_simple(&outline) {
                findings.push(json!({"kind":"courtyard_crossing","reference":footprint.reference,"footprint":footprint.id,
                    "message":format!("{} has a courtyard that crosses or touches itself, so its outline is unknown; it is not exported.", footprint.reference)}));
                continue;
            }
            let Some(max) = band.max_nm else {
                without_height += 1;
                findings.push(json!({"kind":"no_height","reference":footprint.reference,"footprint":footprint.id,
                    "message":format!("{} has no recorded courtyard height; it is not exported.", footprint.reference)}));
                continue;
            };
            let part_number = format!("{}/{}@{}", definition.library, definition.id, definition.revision);
            if bounds && !library.contains_key(&part_number) {
                findings.push(json!({"kind":"courtyard_bounds","part":part_number,
                    "message":format!("{part_number} has several courtyard outlines; their bounding rectangle is written.")}));
            }
            library.entry(part_number.clone()).or_insert_with(|| Part { name: definition.name.clone(), outline, height_nm: max - band.min_nm });
            let at = frame.to_output(footprint.position);
            let rotation = footprint.rotation % 360;
            let (rotation, side) = if footprint.bottom { ((360 - rotation) % 360, "BOTTOM") } else { (rotation, "TOP") };
            let _ = writeln!(
                placement,
                "{} {} {}\n{} {} {} {rotation}.0 {side} PLACED",
                field(&definition.name),
                field(&part_number),
                refdes(&footprint.reference),
                mm(at.x_nm),
                mm(at.y_nm),
                mm(band.min_nm)
            );
            placed += 1;
        }
        let _ = write!(emn, ".PLACEMENT\n{placement}.END_PLACEMENT\n");

        let mut emp = format!(".HEADER\nLIBRARY_FILE 3.0 {SOURCE} {DATE} 1\n.END_HEADER\n");
        for (part_number, part) in &library {
            let _ = writeln!(emp, ".ELECTRICAL\n{} {} MM {}", field(&part.name), field(part_number), mm(part.height_nm));
            write_loop(&mut emp, 0, &part.outline, true);
            emp.push_str(".END_ELECTRICAL\n");
        }

        let stem = format!("{}-{}", file_part(&project.name), file_part(self.name()));
        let counts = json!({"placements":placed,"library_parts":library.len(),"holes":hole_count,"cutouts":cutouts.len(),
            "keepouts":keepouts,"without_height":without_height});
        Ok(Export {
            files: [Output { name: format!("{stem}.emn"), contents: emn }, Output { name: format!("{stem}.emp"), contents: emp }],
            findings,
            counts,
        })
    }
}

impl Session {
    /// Answer [`EXPORT_IDF`] for the addressed board with the board and library files, the
    /// units, the origin, counts and findings. Fails when no project is open, the board is
    /// unknown, or [`BoardView::idf`] fails; edits nothing.
    pub(crate) fn idf_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let origin = view.placement_origin().map_err(CommandError::Unavailable)?;
        let Export { files, findings, counts } = view.idf().map_err(CommandError::Unavailable)?;
        Ok(json!({"revision":self.revision(),"idf":{"board":target.board,"files":files,"units":"mm","origin":origin,
            "counts":counts,"findings":findings}}))
    }
}
