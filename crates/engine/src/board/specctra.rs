//! Specctra DSN export of one addressed board, for routing in an external autorouter.
//!
//! Written from the public Specctra design-language description: a `pcb` form with
//! `parser`, `resolution`, `unit`, `structure`, `placement`, `library`, `network` and
//! `wiring` sections, the last with locked tracks and vias as fixed wiring. Coordinates are micrometres at [`RESOLUTION_PER_UM`] steps per
//! micrometre, with the board's Y-down axis flipped to Specctra's Y-up axis. Each placed
//! footprint is written at rotation 0 on the front side with its pads already in board
//! orientation, so a router never applies its own rotation or mirroring to them. Content
//! the file cannot carry in this slice is reported as findings, never dropped silently.

use super::{
    class_rules::NetRules,
    definition::PadShape,
    fabrication::{Output, file_part},
    geometry::polygon::convex_hull,
    setup::{CopperRole, LayerPurpose, Stratum},
    user_artwork::CopperOwner,
    view::{BoardView, CopperLayers, PadLand},
};
use crate::{CommandError, Session, net_classes::Property, schematic::Point};
use pcbcraft_geometry::planar::Edge;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, TAU};
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Generate the addressed board's Specctra `.dsn` design; edits nothing.
pub const EXPORT_SPECCTRA_DSN: &str = "pcb.export_specctra_dsn";

/// Steps per micrometre in the written `(resolution um 10)`: coordinates round to 0.1 µm.
pub const RESOLUTION_PER_UM: i64 = 10;

/// Nanometres in one written coordinate step.
const NM_PER_STEP: i64 = 1_000 / RESOLUTION_PER_UM;

/// The name every unclassified net's Specctra class uses.
const DEFAULT_CLASS: &str = "default";

/// One generated design, the findings for content it leaves out or renames, and its counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Export {
    /// The `.dsn` file, named `<project>-<board>.dsn`.
    pub file: Output,
    /// One object per kind of content left out, renamed name or unresolved class rule.
    pub findings: Vec<Value>,
    /// Written layers, components, images, padstacks, nets and classes.
    pub counts: Value,
}

/// Locked copper on a written net, as one `(wiring ...)` entry each.
#[derive(Default)]
struct FixedWiring {
    text: String,
    tracks: usize,
    vias: usize,
}

/// Exported names in one Specctra namespace (layers, components, images, padstacks, pins of
/// one image, nets or classes). Allocation is first come, first served, so a fixed visiting
/// order gives fixed names.
#[derive(Default)]
struct Names(BTreeSet<String>);

impl Names {
    /// Hold `name` so no later allocation in this namespace can use it.
    fn reserve(&mut self, name: &str) {
        self.0.insert(name.to_owned());
    }

    /// Sanitize `wanted` (or use `fallback` when nothing is left) and append `_2`, `_3`, ...
    /// until the name is unused in this namespace. Returns the allocated name.
    fn allocate(&mut self, wanted: &str, fallback: &str) -> String {
        let cleaned = sanitize(wanted);
        let base = if cleaned.trim().is_empty() { fallback.to_owned() } else { cleaned };
        let mut name = base.clone();
        let mut suffix = 2;
        while !self.0.insert(name.clone()) {
            name = format!("{base}_{suffix}");
            suffix += 1;
        }
        name
    }
}

/// Replace the characters a Specctra token cannot hold: the `"` string quote, which has no
/// escape, becomes `'` and control characters become `_`. Everything else is kept and quoted.
fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c == '"' {
                '\''
            } else if c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// Write `name` as one token: bare when it starts with a letter or `_` and holds only ASCII
/// letters, digits and `_.+-/~$`, and quoted with the declared `"` string quote otherwise.
/// Names must already be sanitized, so they contain no `"`.
fn token(name: &str) -> String {
    let safe = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-/~$".contains(c));
    if safe { name.to_owned() } else { format!("\"{name}\"") }
}

/// Round nanometres half away from zero to the written 0.1 µm steps and write micrometres.
fn um(nm: i64) -> String {
    let nm = i128::from(nm);
    let step = i128::from(NM_PER_STEP);
    let steps = (nm.abs() + step / 2) / step;
    let sign = if nm < 0 && steps != 0 { "-" } else { "" };
    let per = i128::from(RESOLUTION_PER_UM);
    match steps % per {
        0 => format!("{sign}{}", steps / per),
        fraction => format!("{sign}{}.{fraction}", steps / per),
    }
}

/// Write a board point (Y down) as a Specctra point (Y up) relative to `origin`.
fn xy(point: Point, origin: Point) -> String {
    let x = point.x_nm.saturating_sub(origin.x_nm);
    let y = origin.y_nm.saturating_sub(point.y_nm);
    format!("{} {}", um(x), um(y))
}

/// Twice the signed area of a closed polygon, for choosing the outer board contour.
fn doubled_area(points: &[Point]) -> i128 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)
        })
        .sum()
}

/// Round an exact analytic vertex to the board's nanometre grid.
fn grid(point: [f64; 2]) -> Point {
    Point { x_nm: point[0].round() as i64, y_nm: point[1].round() as i64 }
}

/// Outline convex copper, given as its `core` corners grown by `radius`, with straight lines.
/// Some routers ignore a polygon's aperture width, so the outline itself must cover the copper.
/// It passes a round corner by at most 8.5 % of `radius`. The core is a [`convex_hull`] with an area.
fn tangent_outline(core: &[Point], radius: f64) -> Vec<Point> {
    let heading = |from: Point, to: Point| ((to.y_nm - from.y_nm) as f64).atan2((to.x_nm - from.x_nm) as f64);
    let mut outline = Vec::with_capacity(2 * core.len());
    for (i, &corner) in core.iter().enumerate() {
        let arriving = heading(core[(i + core.len() - 1) % core.len()], corner);
        let leaving = heading(corner, core[(i + 1) % core.len()]);
        // A hull turns by 0 to 180 degrees. The offset keeps rounding away from both ends.
        let turn = (leaving - arriving + FRAC_PI_2).rem_euclid(TAU) - FRAC_PI_2;
        // One vertex per 45 degrees. The slack absorbs the rounding of the corners to nanometres.
        let vertices = (turn.abs() / FRAC_PI_4 - 0.01).ceil().max(1.);
        let step = turn / vertices;
        let reach = radius / (step / 2.).cos();
        outline.extend((0..vertices as usize).map(|vertex| {
            let angle = arriving - FRAC_PI_2 + step * (vertex as f64 + 0.5);
            grid([corner.x_nm as f64 + reach * angle.cos(), corner.y_nm as f64 + reach * angle.sin()])
        }));
    }
    outline
}

/// Write one copper land as a Specctra shape on `layer`, relative to its pin at `pin`.
/// Circles, axis-aligned rectangles and ovals use `circle`, `rect` and `path`; rotated
/// rectangles, polygons, rounded rectangles (their round corners traced by
/// [`tangent_outline`]) and straight-edged analytic lands use `polygon`. A land with curved
/// edges other than these, holes or several regions returns the reason it is unsupported.
fn land_shape(land: &PadLand, pin: Point, layer: &str) -> Result<String, &'static str> {
    let layer = token(layer);
    let polygon = |points: &[Point], aperture: i64| {
        let mut text = format!("(polygon {layer} {}", um(aperture));
        for point in points {
            text.push(' ');
            text.push_str(&xy(*point, pin));
        }
        text.push(')');
        text
    };
    let circle = |center: Point, diameter: i64| {
        if center == pin { format!("(circle {layer} {})", um(diameter)) } else { format!("(circle {layer} {} {})", um(diameter), xy(center, pin)) }
    };
    let path = |a: Point, b: Point, width: i64| format!("(path {layer} {} {} {})", um(width), xy(a, pin), xy(b, pin));
    if let Some(material) = land.analytic_material() {
        let boundaries = material.boundaries().map_err(|_| "its outline has a free-form curve")?;
        let [boundary] = boundaries.as_slice() else { return Err("its copper has several separate regions") };
        if !boundary.holes.is_empty() {
            return Err("its copper has an opening");
        }
        let mut points = Vec::with_capacity(boundary.outer.len());
        for edge in &boundary.outer {
            match edge {
                Edge::Line { start_nm } => points.push(grid(*start_nm)),
                Edge::Arc { .. } => return Err("its outline has curved edges"),
            }
        }
        return Ok(polygon(points.as_slice(), 0));
    }
    let corners = land.corners;
    let side = |a: Point, b: Point| ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64).round() as i64;
    let (w, h) = (side(corners[0], corners[1]), side(corners[1], corners[2]));
    let rectangle = || {
        let (min_x, max_x) = (corners.iter().map(|p| p.x_nm).min(), corners.iter().map(|p| p.x_nm).max());
        let (min_y, max_y) = (corners.iter().map(|p| p.y_nm).min(), corners.iter().map(|p| p.y_nm).max());
        let (Some(min_x), Some(max_x), Some(min_y), Some(max_y)) = (min_x, max_x, min_y, max_y) else { return polygon(corners.as_slice(), 0) };
        let aligned =
            min_x < max_x && min_y < max_y && corners.iter().all(|p| (p.x_nm == min_x || p.x_nm == max_x) && (p.y_nm == min_y || p.y_nm == max_y));
        if !aligned {
            return polygon(corners.as_slice(), 0);
        }
        // Board Y grows downward, so the board's maximum Y is Specctra's lower edge.
        let low = Point { x_nm: min_x, y_nm: max_y };
        let high = Point { x_nm: max_x, y_nm: min_y };
        format!("(rect {layer} {} {})", xy(low, pin), xy(high, pin))
    };
    match &land.shape {
        PadShape::Circle => Ok(circle(land.center, land.size_nm.0.min(land.size_nm.1))),
        PadShape::Rectangle => Ok(rectangle()),
        PadShape::Oval => {
            let (long, short, along) = if w >= h { (w, h, (corners[0], corners[1])) } else { (h, w, (corners[1], corners[2])) };
            let half = (long - short) as f64 / 2.;
            if half <= 0. {
                return Ok(circle(land.center, short));
            }
            let length = side(along.0, along.1).max(1) as f64;
            let (ux, uy) = ((along.1.x_nm - along.0.x_nm) as f64 / length, (along.1.y_nm - along.0.y_nm) as f64 / length);
            let end = |sign: f64| Point {
                x_nm: land.center.x_nm + (sign * half * ux).round() as i64,
                y_nm: land.center.y_nm + (sign * half * uy).round() as i64,
            };
            Ok(path(end(-1.), end(1.), short))
        }
        PadShape::RoundedRectangle if land.corner_radius_nm.min(w.min(h) / 2) <= 0 => Ok(rectangle()),
        PadShape::Polygon { points, stroke_nm: 0 } => Ok(polygon(&points[..], 0)),
        PadShape::RoundedRectangle | PadShape::Polygon { .. } => {
            let (core, radius) = land.rounded_core();
            // Both cores are convex until a turn rounds their corners to whole nanometres.
            let core = convex_hull(&core);
            let diameter = (2. * radius).round() as i64;
            Ok(match core.as_slice() {
                [] => return Err("its rounded outline could not be resolved"),
                [center] => circle(*center, diameter),
                [a, b] => path(*a, *b, diameter),
                points => polygon(&tangent_outline(points, radius), 0),
            })
        }
        PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => Err("its shape could not be resolved"),
    }
}

/// Record that an exported name differs from the board's name for the same object.
fn renamed(findings: &mut Vec<Value>, object: &str, original: &str, exported: &str) {
    if original != exported {
        findings.push(json!({"kind":"renamed","object":object,"name":original,"exported":exported,
            "message":format!("The {object} {original:?} is written as {exported:?} so the name is a valid, unique Specctra token.")}));
    }
}

/// Report `count` objects of one kind this export leaves out, when there are any.
fn left_out(findings: &mut Vec<Value>, kind: &str, count: usize, what: &str) {
    if count > 0 {
        findings.push(json!({"kind":kind,"count":count,"message":format!("Not exported: {count} {what}.")}));
    }
}

/// Report one spacing rule the file cannot state. `nets` limits it to those nets; without any it
/// is the board's own rule.
fn rule_left_out(findings: &mut Vec<Value>, rule: &str, value_nm: i64, what: &str, nets: &[String]) {
    if value_nm <= 0 {
        return;
    }
    let mut finding = json!({"kind":"rule_left_out","rule":rule,"value_nm":value_nm});
    let scope = if nets.is_empty() { String::new() } else { format!(" for {}", nets.join(", ")) };
    finding["message"] = json!(format!("The router does not receive the {what} of {} µm{scope}.", um(value_nm)));
    if !nets.is_empty() {
        finding["nets"] = json!(nets);
    }
    findings.push(finding);
}

/// The routing rules written for one Specctra class. Nets with equal rules share a class,
/// whichever PCBcraft classes the rules came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ClassRules {
    width_nm: i64,
    clearance_nm: i64,
    via: (i64, i64),
}

/// A padstack collection keyed by its kind and written body, so identical lands share one name.
/// The text of a key up to its first colon is not written to the file.
#[derive(Default)]
struct Padstacks {
    names: Names,
    by_body: BTreeMap<String, String>,
    written: Vec<(String, String)>,
}

impl Padstacks {
    /// Return the padstack name for `body`, allocating one from `wanted` the first time.
    fn name(&mut self, body: String, wanted: &str) -> String {
        if let Some(name) = self.by_body.get(&body) {
            return name.clone();
        }
        let name = self.names.allocate(wanted, "Padstack");
        self.by_body.insert(body.clone(), name.clone());
        self.written.push((name.clone(), body));
        name
    }
}

/// Body of a via padstack: one circle of `diameter` on every exported copper layer.
fn via_body(layers: &[(Uuid, String)], diameter: i64) -> String {
    let mut body = String::new();
    for (_, layer) in layers {
        body.push_str(&format!("      (shape (circle {} {}))\n", token(layer), um(diameter)));
    }
    body.push_str("      (attach off)\n");
    body
}

impl BoardView<'_> {
    /// Write this board as a Specctra design: copper layers in stack order as signal layers,
    /// the largest closed Board Outline contour as the boundary, each placed footprint as an
    /// image and placement, pad lands as padstacks, the board's nets, the board's default
    /// width, clearance and via, one class per distinct set of net-class rules, and locked
    /// tracks and vias as fixed wiring.
    ///
    /// The output depends only on the board, so the same board gives the same bytes. Fails
    /// without a board setup, copper layers or a closed Board Outline, on a board with blind or
    /// buried vias, and for outline drawings with arc edges, which would otherwise become straight
    /// chords. Everything else the
    /// file leaves out (unlocked copper, zones, holes, rule areas, further outline contours,
    /// unsupported pad shapes) or renames is reported in the findings.
    pub fn specctra_dsn(self) -> Result<Export, String> {
        self.require_through_vias("Specctra export")?;
        let project = self.project();
        let setup = self.setup().ok_or("Initialize the board setup before exporting a Specctra design.")?;
        let mut findings = Vec::new();

        let mut layer_names = Names::default();
        let mut layers: Vec<(Uuid, String)> = Vec::new();
        for stratum in &setup.stackup().strata {
            let Stratum::Copper { layer, role, .. } = stratum else { continue };
            let Some(record) = setup.layers().iter().find(|record| record.id == *layer && record.purpose == LayerPurpose::Copper) else { continue };
            let name = layer_names.allocate(&record.name, "Cu");
            renamed(&mut findings, "layer", &record.name, &name);
            if *role == Some(CopperRole::Plane) {
                findings.push(json!({"kind":"plane_layer","layer":name,
                    "message":format!("Plane layer {name} is written as a signal layer; plane nets are not assigned.")}));
            }
            layers.push((*layer, name));
        }
        if layers.is_empty() {
            return Err("The board setup has no copper layers to export.".into());
        }

        let profile = self.profile_drawings()?;
        if profile.iter().any(|drawing| !drawing.arcs.is_empty()) {
            return Err("Specctra export does not yet support curved Board Outline drawings.".into());
        }
        let closed: Vec<_> = profile.iter().filter(|drawing| drawing.closed && drawing.points.len() >= 3).collect();
        let open = profile.len() - closed.len();
        let outer = closed
            .iter()
            .enumerate()
            .max_by_key(|(index, drawing)| (doubled_area(&drawing.points).abs(), std::cmp::Reverse(*index)))
            .map(|(index, _)| index)
            .ok_or("Draw a closed Board Outline before exporting a Specctra design.")?;
        left_out(&mut findings, "outline_contour", closed.len() - 1, "further closed Board Outline contours (cut-outs or separate pieces)");
        left_out(&mut findings, "open_outline", open, "open Board Outline paths");

        let rules = self.effective_rules().values;
        let mut padstacks = Padstacks::default();
        let default_via = (rules.preferred_via_diameter_nm, rules.preferred_via_drill_nm);
        // A DSN padstack has no drill, so vias that differ only by drill stay apart by name.
        let via_name = |padstacks: &mut Padstacks, (diameter, drill): (i64, i64)| {
            padstacks.name(format!("via {drill}:{}", via_body(&layers, diameter)), &format!("Via_{}_{}", um(diameter), um(drill)))
        };
        let default_via_name = via_name(&mut padstacks, default_via);

        let mut component_names = Names::default();
        let mut image_names = Names::default();
        let mut images: Vec<(String, String)> = Vec::new();
        let mut image_by_body: BTreeMap<String, usize> = BTreeMap::new();
        let mut places: Vec<Vec<String>> = Vec::new();
        let mut nets: BTreeMap<usize, (Option<String>, Vec<String>)> = BTreeMap::new();
        let (mut placed, mut holes, mut slots, mut rule_areas, mut net_ties) = (0, 0, 0, 0, 0);
        for footprint in self.footprints() {
            placed += 1;
            holes += footprint.non_plated_holes.len();
            slots += footprint.mechanical_slots.len();
            rule_areas += self.footprint_definition(&footprint.id).map_or(0, |definition| definition.rule_areas.len());
            let ties = footprint.user_graphics.iter().filter_map(|graphic| match &graphic.copper_owner {
                Some(CopperOwner::NetTie { id }) => Some(id),
                _ => None,
            });
            net_ties += ties.collect::<BTreeSet<_>>().len();
            // A `-` in a component name would make the `component-pin` references ambiguous.
            let component = component_names.allocate(&footprint.reference.replace('-', "_"), &footprint.id.replace('-', "_"));
            renamed(&mut findings, "component", &footprint.reference, &component);
            if let Some(error) = &footprint.pad_copper_error {
                findings.push(json!({"kind":"pad_copper","component":component,"message":format!("{component}: {error}")}));
            }
            let mut pin_names = Names::default();
            let mut pins = String::new();
            for pad in &footprint.pads {
                let Some(CopperLayers::Resolved { layers: pad_layers, .. }) = &pad.copper_layers else {
                    findings.push(json!({"kind":"pad_without_copper","component":component,"pad":pad.number,
                        "message":format!("Pad {} of {component} has no copper land and is not exported.", pad.number)}));
                    continue;
                };
                let mut shapes = String::new();
                let mut unsupported = None;
                for (id, layer) in layers.iter().filter(|(id, _)| pad_layers.contains(id)) {
                    let Some(land) = pad.copper_land_on(*id) else { continue };
                    match land_shape(&land, pad.center, layer) {
                        Ok(shape) => shapes.push_str(&format!("      (shape {shape})\n")),
                        Err(reason) => unsupported = Some(reason),
                    }
                }
                if let Some(reason) = unsupported {
                    findings.push(json!({"kind":"unsupported_pad_shape","component":component,"pad":pad.number,
                        "message":format!("Pad {} of {component} is not exported: {reason}.", pad.number)}));
                    continue;
                }
                if shapes.is_empty() {
                    findings.push(json!({"kind":"pad_without_copper","component":component,"pad":pad.number,
                        "message":format!("Pad {} of {component} has no copper land and is not exported.", pad.number)}));
                    continue;
                }
                shapes.push_str("      (attach off)\n");
                let wanted = match &pad.shape {
                    PadShape::Circle => format!("Round_{}", um(pad.size_nm.0.min(pad.size_nm.1))),
                    PadShape::Rectangle => format!("Rect_{}x{}", um(pad.size_nm.0), um(pad.size_nm.1)),
                    PadShape::RoundedRectangle => format!("RoundRect_{}x{}", um(pad.size_nm.0), um(pad.size_nm.1)),
                    PadShape::Oval => format!("Oval_{}x{}", um(pad.size_nm.0), um(pad.size_nm.1)),
                    _ => "Polygon".to_owned(),
                };
                let padstack = padstacks.name(format!("pad:{shapes}"), &wanted);
                let pin = pin_names.allocate(&pad.number, "pad");
                renamed(&mut findings, "pin", &format!("{component}-{}", pad.number), &format!("{component}-{pin}"));
                pins.push_str(&format!("      (pin {} {} {})\n", token(&padstack), token(&pin), xy(pad.center, footprint.position)));
                if let Some(membership) = pad.net_membership {
                    nets.entry(membership).or_insert_with(|| (pad.net.clone(), Vec::new())).1.push(format!("{component}-{pin}"));
                }
            }
            let image = match image_by_body.get(&pins).copied() {
                Some(index) => index,
                None => {
                    let name = image_names.allocate(&footprint.definition, "Image");
                    images.push((name, pins.clone()));
                    places.push(Vec::new());
                    image_by_body.insert(pins, images.len() - 1);
                    images.len() - 1
                }
            };
            places[image].push(format!("      (place {} {} front 0)\n", token(&component), xy(footprint.position, Point { x_nm: 0, y_nm: 0 })));
        }
        left_out(&mut findings, "non_plated_hole", holes, "non-plated footprint holes");
        left_out(&mut findings, "mechanical_slot", slots, "mechanical footprint slots");
        left_out(&mut findings, "footprint_rule_area", rule_areas, "footprint rule areas");
        left_out(&mut findings, "net_tie", net_ties, "net-tie copper bridges inside footprints");
        left_out(&mut findings, "track", self.tracks().iter().filter(|track| !track.locked).count(), "unlocked tracks");
        left_out(&mut findings, "arc", self.arc_tracks().len(), "existing circular tracks");
        left_out(&mut findings, "via", self.vias().iter().filter(|via| !via.locked).count(), "unlocked vias");
        left_out(&mut findings, "zone", self.zones().len(), "copper zones");
        left_out(&mut findings, "pour_keepout", self.pour_keepouts().len(), "copper pour keepouts");
        left_out(&mut findings, "teardrop", self.teardrops().len(), "teardrops");
        // A net with one pad has nothing to connect; its pad is written without a net.
        let single = nets.values().filter(|(_, pins)| pins.len() < 2).count();
        nets.retain(|_, (_, pins)| pins.len() >= 2);
        left_out(&mut findings, "single_pad_net", single, "nets with a single pad, whose pads are written without a net");

        // Nets and the class each one's rules resolve to.
        let net_rules = NetRules::new(self, self.effective_rules()).map_err(|error| error.to_string())?;
        let mut net_names = Names::default();
        let mut written_nets = BTreeMap::new();
        let mut network = String::new();
        // The source class names and the nets of each distinct rule set.
        let mut classes: BTreeMap<ClassRules, (BTreeSet<String>, Vec<String>)> = BTreeMap::new();
        // Nets whose class sets its own copper-to-edge spacing.
        let mut edges: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        let mut unclassified = Vec::new();
        for (membership, (name, pins)) in &nets {
            let wanted = name.as_deref().unwrap_or_default();
            let net = net_names.allocate(wanted, "Net");
            if name.is_some() {
                renamed(&mut findings, "net", wanted, &net);
            }
            written_nets.insert(*membership, net.clone());
            network.push_str(&format!("    (net {} (pins {}))\n", token(&net), pins.iter().map(|pin| token(pin)).collect::<Vec<_>>().join(" ")));
            let policy = match &net_rules {
                Some(net_rules) => net_rules.resolve(project, &[*membership]),
                None => Ok(None),
            };
            let resolved = policy.and_then(|policy| {
                policy
                    .map(|applied| {
                        let rules = ClassRules {
                            width_nm: applied.value(Property::PreferredTrackWidthNm)?,
                            clearance_nm: applied.value(Property::ClearanceNm)?,
                            via: (applied.value(Property::PreferredViaDiameterNm)?, applied.value(Property::PreferredViaDrillNm)?),
                        };
                        let name = |id: &Uuid| project.net_classes().get(*id).map_or_else(|| id.to_string(), |definition| definition.name.clone());
                        let names: Vec<_> = applied.resolution.classes.iter().map(name).collect();
                        Ok::<_, CommandError>((rules, names, applied.value(Property::EdgeClearanceNm)?))
                    })
                    .transpose()
            });
            match resolved {
                Ok(Some((class, names, edge))) => {
                    if edge != rules.edge_clearance_nm {
                        edges.entry(edge).or_default().push(net.clone());
                    }
                    let (sources, members) = classes.entry(class).or_default();
                    sources.extend(names);
                    members.push(net);
                }
                Ok(None) => unclassified.push(net),
                Err(error) => {
                    findings.push(json!({"kind":"class_rules","net":net,
                        "message":format!("Net {net} uses the board defaults because its class rules do not resolve: {error}")}));
                    unclassified.push(net);
                }
            }
        }
        let edge = ("edge_clearance_nm", "copper-to-edge clearance");
        rule_left_out(&mut findings, edge.0, rules.edge_clearance_nm, edge.1, &[]);
        for (value, nets) in &edges {
            rule_left_out(&mut findings, edge.0, *value, edge.1, nets);
        }
        let hole_spacing = self.effective_rules().hole_spacing;
        rule_left_out(&mut findings, "hole_to_hole_nm", hole_spacing.hole_to_hole_nm.unwrap_or(0), "hole-to-hole spacing", &[]);
        rule_left_out(&mut findings, "hole_to_copper_nm", hole_spacing.hole_to_copper_nm.unwrap_or(0), "hole-to-copper spacing", &[]);
        let mut class_names = Names::default();
        class_names.reserve(DEFAULT_CLASS);
        let mut vias = vec![default_via_name.clone()];
        let class_block = |name: &str, nets: &[String], via: &str, width: i64, clearance: i64| {
            let members: String = nets.iter().map(|net| format!(" {}", token(net))).collect();
            format!(
                "    (class {}{members}\n      (circuit (use_via {}))\n      (rule (width {}) (clearance {}))\n    )\n",
                token(name),
                token(via),
                um(width),
                um(clearance)
            )
        };
        if !unclassified.is_empty() {
            network.push_str(&class_block(DEFAULT_CLASS, &unclassified, &default_via_name, rules.preferred_track_width_nm, rules.clearance_nm));
        }
        for (class, (sources, members)) in &classes {
            let wanted = sources.iter().map(String::as_str).collect::<Vec<_>>().join("+");
            let name = class_names.allocate(&wanted, "Class");
            renamed(&mut findings, "net class", &wanted, &name);
            let via = if class.via == default_via { default_via_name.clone() } else { via_name(&mut padstacks, class.via) };
            if !vias.contains(&via) {
                vias.push(via.clone());
            }
            network.push_str(&class_block(&name, members, &via, class.width_nm, class.clearance_nm));
        }

        let wiring = self.fixed_wiring(&layers, &written_nets, |size| via_name(&mut padstacks, size), &mut findings);
        let stem = format!("{}-{}", file_part(&project.name), file_part(self.name()));
        let mut text = format!(
            "(pcb {}\n  (parser\n    (string_quote \")\n    (space_in_quoted_tokens on)\n    (host_cad PCBcraft)\n  )\n  (resolution um {RESOLUTION_PER_UM})\n  (unit um)\n  (structure\n",
            token(&stem)
        );
        for (index, (_, layer)) in layers.iter().enumerate() {
            text.push_str(&format!("    (layer {} (type signal) (property (index {index})))\n", token(layer)));
        }
        let boundary = &closed[outer].points;
        let mut path: Vec<_> = boundary.iter().map(|point| xy(*point, Point { x_nm: 0, y_nm: 0 })).collect();
        path.push(path[0].clone());
        text.push_str(&format!("    (boundary (path pcb 0 {}))\n", path.join(" ")));
        text.push_str(&format!("    (via {})\n", vias.iter().map(|via| token(via)).collect::<Vec<_>>().join(" ")));
        text.push_str(&format!("    (rule (width {}) (clearance {}))\n  )\n", um(rules.preferred_track_width_nm), um(rules.clearance_nm)));
        text.push_str("  (placement\n");
        for ((image, _), places) in images.iter().zip(&places) {
            text.push_str(&format!("    (component {}\n", token(image)));
            places.iter().for_each(|place| text.push_str(place));
            text.push_str("    )\n");
        }
        text.push_str("  )\n  (library\n");
        for (image, pins) in &images {
            text.push_str(&format!("    (image {}\n{pins}    )\n", token(image)));
        }
        for (name, body) in &padstacks.written {
            let shapes = body.split_once(':').map_or(body.as_str(), |(_, shapes)| shapes);
            text.push_str(&format!("    (padstack {}\n{shapes}    )\n", token(name)));
        }
        text.push_str(&format!("  )\n  (network\n{network}  )\n"));
        if wiring.text.is_empty() {
            text.push_str("  (wiring)\n)\n");
        } else {
            text.push_str(&format!("  (wiring\n{}  )\n)\n", wiring.text));
        }

        let counts = json!({"layers":layers.len(),"components":placed,"images":images.len(),"padstacks":padstacks.written.len(),
            "nets":nets.len(),"classes":classes.len() + usize::from(!unclassified.is_empty()),
            "fixed_tracks":wiring.tracks,"fixed_vias":wiring.vias});
        Ok(Export { file: Output { name: format!("{stem}.dsn"), contents: text }, findings, counts })
    }

    /// Write each locked track and via whose copper belongs to one of the written `nets` (by board
    /// membership) as `(type fix)` wiring, tracks first, in board order. `via_padstack` names the
    /// padstack of a via's diameter and drill. Locked copper without such a net, and all of it when
    /// the board's copper cannot be resolved, is reported as `locked_copper` findings.
    fn fixed_wiring(
        self,
        layers: &[(Uuid, String)],
        nets: &BTreeMap<usize, String>,
        mut via_padstack: impl FnMut((i64, i64)) -> String,
        findings: &mut Vec<Value>,
    ) -> FixedWiring {
        let mut wiring = FixedWiring::default();
        let locked = self.tracks().iter().filter(|track| track.locked).count() + self.vias().iter().filter(|via| via.locked).count();
        if locked == 0 {
            return wiring;
        }
        // Zone fill is left out, so the file does not depend on whether the board is filled.
        let members = match self.routed_copper_presentation() {
            Ok(copper) => copper.routed_members,
            Err(error) => {
                findings.push(json!({"kind":"locked_copper","count":locked,
                    "message":format!("Not exported: {locked} locked tracks and vias, because their nets cannot be resolved: {error}")}));
                return wiring;
            }
        };
        let net_of = |id: &Uuid| members.get(id).and_then(|member| nets.get(member));
        let origin = Point { x_nm: 0, y_nm: 0 };
        for track in self.tracks().iter().filter(|track| track.locked) {
            let layer = layers.iter().find(|(id, _)| *id == track.layer);
            let (Some(net), Some((_, layer))) = (net_of(&track.id), layer) else { continue };
            wiring.text.push_str(&format!(
                "    (wire (path {} {} {} {}) (net {}) (type fix))\n",
                token(layer),
                um(track.width_nm),
                xy(track.start, origin),
                xy(track.end, origin),
                token(net)
            ));
            wiring.tracks += 1;
        }
        for via in self.vias().iter().filter(|via| via.locked) {
            let Some(net) = net_of(&via.id) else { continue };
            let padstack = via_padstack((via.diameter_nm, via.drill_nm));
            wiring.text.push_str(&format!("    (via {} {} (net {}) (type fix))\n", token(&padstack), xy(via.at, origin), token(net)));
            wiring.vias += 1;
        }
        left_out(findings, "locked_copper", locked - wiring.tracks - wiring.vias, "locked tracks and vias that are on no exported net");
        wiring
    }
}

impl Session {
    /// Answer [`EXPORT_SPECCTRA_DSN`] for the addressed board with the `.dsn` file, the
    /// written resolution, counts and findings. Fails when no project is open, the board is
    /// unknown, or [`BoardView::specctra_dsn`] fails; edits nothing.
    pub(crate) fn specctra_dsn_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let Export { file, findings, counts } = view.specctra_dsn().map_err(CommandError::Unavailable)?;
        Ok(json!({"revision":self.revision(),"specctra_dsn":{"board":target.board,"files":[file],
            "resolution":{"unit":"um","steps_per_unit":RESOLUTION_PER_UM},"counts":counts,"findings":findings}}))
    }
}
