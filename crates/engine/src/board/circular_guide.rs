//! Addressed circular geometry and tangent routes, independent of drawing authoring.
use super::{
    arc::ArcTrack,
    view::{BoardTarget, BoardView},
};
use crate::{CommandError, schematic::Point};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// Inspect supported exact circular guides on one board.
pub const INSPECT_GUIDES: &str = "pcb.circular_guides";
/// Route a single trace concentrically to an addressed guide with tangent connections.
pub const ROUTE_GUIDE: &str = "pcb.route_circular_guide";

/// Board drawings use their stable UUID; footprint subpaths use revision-local indices,
/// never persistent identities. Every consumer must verify the captured source revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Address {
    Drawing { drawing: Uuid },
    Hole { footprint: String, index: usize },
    Artwork { footprint: String, index: usize },
}

impl Address {
    /// Match the published bounds and canonical placed-footprint identity grammar.
    pub(crate) fn valid(&self) -> bool {
        if let Self::Drawing { drawing } = self {
            return !drawing.is_nil();
        }
        let (footprint, index) = match self {
            Self::Hole { footprint, index } | Self::Artwork { footprint, index } => (footprint, *index),
            Self::Drawing { .. } => return false,
        };
        let number = footprint.strip_prefix("footprint-").and_then(|n| n.parse::<u64>().ok());
        index < 256 && footprint.len() <= 32 && number.is_some_and(|n| n > 0 && footprint == &format!("footprint-{n}"))
    }
}

/// Exact world-space circle. Hole radii may be half an integer nanometre. Graphic radii
/// refer to their authored centerline, independent of ink width and electrical membership.
#[derive(Clone, Debug, Serialize)]
pub struct Circle {
    pub board: BoardTarget,
    pub address: Address,
    pub center: Point,
    pub radius_nm: f64,
    pub physical_hole: bool,
    pub material_inside: Option<bool>,
    pub label: String,
    pub layer: Option<Uuid>,
}

/// Enumerate native footprint circles and addressed complete circular board drawings
/// without fitting tessellated paths or duplicating drawing authoring.
pub fn circles(view: BoardView<'_>) -> Vec<Circle> {
    let mut outline = None;
    view.drawings()
        .iter()
        .filter_map(|d| drawing_circle(view, d, &mut outline))
        .chain(view.footprint_ids().flat_map(|id| circles_for(view, &id)))
        .collect()
}

/// Resolve exact circles only for the addressed placement, without projecting other footprints.
fn circles_for(view: BoardView<'_>, id: &str) -> Vec<Circle> {
    let mut result = Vec::new();
    {
        let Some(definition) = view.footprint_definition(id) else { return result };
        let Some(pose) = view.placement(id) else { return result };
        for (index, hole) in definition.non_plated_holes.iter().enumerate() {
            if !hole.machining.is_empty() {
                continue;
            }
            result.push(Circle {
                board: view.target,
                address: Address::Hole { footprint: id.to_owned(), index },
                center: pose.point(hole.center),
                radius_nm: hole.diameter_nm as f64 / 2.,
                physical_hole: true,
                material_inside: Some(false),
                layer: None,
                label: format!("Hole {} · footprint {id}", index + 1),
            });
        }
        for (index, artwork) in definition.artwork.iter().enumerate() {
            if let crate::library_graphics::Geometry::Circle { center, radius_nm } = artwork.graphic.geometry {
                result.push(Circle {
                    board: view.target,
                    address: Address::Artwork { footprint: id.to_owned(), index },
                    center: pose.point(center),
                    radius_nm: radius_nm as f64,
                    physical_hole: false,
                    material_inside: None,
                    layer: view
                        .layers()
                        .iter()
                        .find(|l| {
                            l.purpose
                                == match artwork.purpose {
                                    super::definition::GraphicPurpose::Silkscreen => super::setup::LayerPurpose::Silkscreen,
                                    super::definition::GraphicPurpose::Fabrication => super::setup::LayerPurpose::Fabrication,
                                    super::definition::GraphicPurpose::Courtyard => super::setup::LayerPurpose::Courtyard,
                                }
                                && l.side == Some(if pose.bottom { super::setup::Side::Back } else { super::setup::Side::Front })
                        })
                        .map(|l| l.id),
                    label: format!("Circle {} · footprint {id}", index + 1),
                });
            }
        }
    }
    result
}

/// Resolve only against the captured addressed board; absent/changed sources cannot become
/// a freehand circle silently. The worker checks revision before calling this function.
pub fn resolve(view: BoardView<'_>, address: &Address) -> Result<Circle, CommandError> {
    if !address.valid() {
        return Err(invalid("Invalid circular guide address."));
    }
    if let Address::Drawing { drawing } = address {
        return view
            .drawings_for_ids(&std::collections::BTreeSet::from([*drawing]))
            .iter()
            .find_map(|d| drawing_circle(view, d, &mut None))
            .ok_or_else(|| invalid("The selected circular drawing is unavailable."));
    }
    let id = match address {
        Address::Hole { footprint, .. } | Address::Artwork { footprint, .. } => footprint,
        Address::Drawing { .. } => return Err(invalid("Unavailable guide.")),
    };
    circles_for(view, id).into_iter().find(|c| &c.address == address).ok_or_else(|| invalid("The selected circular guide is unavailable."))
}

/// Inputs shared by the canvas and engine command. `clearance_nm` is the shortest distance
/// from the guide circumference to the concentric arc's copper edge. Tangent leads have
/// separate worker clearance checks; an inside artwork lead may approach the guide more closely.
#[derive(Clone, Debug)]
pub struct Spec {
    pub from: Point,
    pub to: Point,
    pub clearance_nm: i64,
    pub inside: bool,
    pub clockwise: bool,
    pub layer: Uuid,
    pub width_nm: i64,
}

/// One native arc with optional tangent entry and exit, committed as one transaction.
#[derive(Clone, Debug)]
pub struct Plan {
    pub arc: ArcTrack,
    pub leads: Vec<super::track::Track>,
    pub radius_nm: f64,
    pub clearance_nm: f64,
}

/// Construct a concentric route and select the two tangencies consistent with traversal.
/// Endpoints inside the offset circle are infeasible; an on-circle endpoint needs no lead.
/// Coordinates are rounded only at the native boundary and checked within 1 nm radially.
pub fn plan(circle: &Circle, spec: &Spec) -> Result<Plan, CommandError> {
    if !crate::wire::valid_point(&circle.center) || !circle.radius_nm.is_finite() || circle.radius_nm <= 0. {
        return Err(invalid("The circular guide has invalid geometry."));
    }
    if ![spec.from, spec.to].iter().all(crate::wire::valid_point) || spec.from == spec.to || spec.clearance_nm < 0 {
        return Err(invalid("Choose distinct bounded route endpoints and a nonnegative guide clearance."));
    }
    if !(super::track::MIN_WIDTH_NM..=super::track::MAX_WIDTH_NM).contains(&spec.width_nm) {
        return Err(invalid("Track width is outside the supported range."));
    }
    if circle.material_inside == Some(true) && !spec.inside {
        return Err(invalid("Route inside the selected outer board edge."));
    }
    if circle.physical_hole && spec.inside {
        return Err(invalid("Copper cannot route inside a physical hole."));
    }
    let offset = spec.clearance_nm as f64 + spec.width_nm as f64 / 2.;
    let radius = circle.radius_nm + if spec.inside { -offset } else { offset };
    if radius.is_finite() && radius > 0. {
        super::radius_route::check_centerline_radius(spec.width_nm, radius)?;
    }
    if !(1. ..=crate::schematic::MAX_CENTER_NM as f64).contains(&radius) {
        return Err(invalid("Track width and clearance leave no supported guide radius."));
    }
    let start = tangent(circle.center, radius, spec.from, spec.clockwise, true)?;
    let represented = ((start.x_nm - circle.center.x_nm) as f64).hypot((start.y_nm - circle.center.y_nm) as f64);
    let end = tangent(circle.center, represented, spec.to, spec.clockwise, false)?;
    let arc = ArcTrack {
        id: Uuid::from_u128(1),
        layer: spec.layer,
        width_nm: spec.width_nm,
        center: circle.center,
        start,
        end,
        direction: if spec.clockwise { super::arc::Direction::Clockwise } else { super::arc::Direction::Counterclockwise },
    };
    arc.validate().map_err(CommandError::InvalidParams)?;
    let mut leads = Vec::new();
    for (a, b) in [(spec.from, start), (end, spec.to)] {
        if a != b {
            let track = super::track::Track {
                id: Uuid::from_u128(2 + leads.len() as u128),
                locked: false,
                layer: spec.layer,
                start: a,
                end: b,
                width_nm: spec.width_nm,
            };
            track.validate().map_err(CommandError::InvalidParams)?;
            leads.push(track);
        }
    }
    if leads.len() == 2
        && super::geometry::Contour::capsule(leads[0].start, leads[0].end, spec.width_nm as f64 / 2.).touches(&super::geometry::Contour::capsule(
            leads[1].start,
            leads[1].end,
            spec.width_nm as f64 / 2.,
        ))
    {
        return Err(invalid("The tangent connections overlap; change sweep direction or endpoints."));
    }
    // Native radial rounding is bounded by 1 nm; reported clearance uses represented copper.
    let clearance = (represented - circle.radius_nm).abs() - spec.width_nm as f64 / 2.;
    if clearance + 1. < spec.clearance_nm as f64 {
        return Err(invalid("Guide clearance cannot be represented at native precision."));
    }
    Ok(Plan { arc, leads, radius_nm: represented, clearance_nm: clearance })
}

/// Choose the shorter feasible tangent construction, preferring clockwise on equal lengths.
/// This chooses geometric posture only; obstacle clearance remains the worker's authority.
pub fn plan_best(circle: &Circle, spec: &Spec) -> Result<Plan, CommandError> {
    let mut reversed = spec.clone();
    reversed.clockwise = !spec.clockwise;
    let first = plan(circle, spec);
    let second = plan(circle, &reversed);
    match (first, second) {
        (Ok(a), Ok(b)) => Ok(if prefer_plan(&a, &b) { a } else { b }),
        (Ok(p), Err(_)) | (Err(_), Ok(p)) => Ok(p),
        (Err(error), Err(_)) => Err(error),
    }
}

/// Compare complete tangent paths, retaining the clockwise sweep on an exact length tie.
fn prefer_plan(a: &Plan, b: &Plan) -> bool {
    let length = |p: &Plan| {
        p.arc.length_nm().map_or(f64::INFINITY, |n| n as f64)
            + p.leads.iter().map(|t| ((t.end.x_nm - t.start.x_nm) as f64).hypot((t.end.y_nm - t.start.y_nm) as f64)).sum::<f64>()
    };
    let order = length(a).total_cmp(&length(b));
    order.is_lt() || order.is_eq() && a.arc.direction == super::arc::Direction::Clockwise
}

/// Project and plan each automatic free-end sweep on its own rounded pickup radius.
/// Return its endpoint and direction together for authoritative submission; exact copper
/// destinations continue to use `plan` or `plan_best` without pointer projection.
pub fn plan_pointer(circle: &Circle, spec: &Spec, pointer: Point, automatic: bool) -> Result<(Spec, Plan), CommandError> {
    let candidate = |clockwise| {
        let mut chosen = spec.clone();
        chosen.clockwise = clockwise;
        chosen.to = pointer_endpoint(circle, &chosen, pointer)?;
        let plan = plan(circle, &chosen)?;
        Ok::<_, CommandError>((chosen, plan))
    };
    if !automatic {
        return candidate(spec.clockwise);
    }
    match (candidate(true), candidate(false)) {
        (Ok(a), Ok(b)) => Ok(if prefer_plan(&a.1, &b.1) { a } else { b }),
        (Ok(a), Err(_)) | (Err(_), Ok(a)) => Ok(a),
        (Err(error), Err(_)) => Err(error),
    }
}

/// Project a free routing endpoint onto the represented pickup circle, using the same
/// native-rounded tangent start as `plan`. Copper destinations can retain their exact positions.
pub fn pointer_endpoint(circle: &Circle, spec: &Spec, pointer: Point) -> Result<Point, CommandError> {
    let nominal = offset_radius(circle, spec)?;
    let start = tangent(circle.center, nominal, spec.from, spec.clockwise, true)?;
    let radius = ((start.x_nm - circle.center.x_nm) as f64).hypot((start.y_nm - circle.center.y_nm) as f64);
    project_pointer(circle.center, radius, pointer)
}

/// Select the initial free pickup on the nominal width-aware circle, before a route start
/// exists. Its pointer can lie inside the circle and is not an incoming tangent constraint.
pub fn pointer_pickup(circle: &Circle, spec: &Spec, pointer: Point) -> Result<Point, CommandError> {
    project_pointer(circle.center, offset_radius(circle, spec)?, pointer)
}

/// Validate a width-aware offset before tangent construction or pointer projection.
fn offset_radius(circle: &Circle, spec: &Spec) -> Result<f64, CommandError> {
    if !(super::track::MIN_WIDTH_NM..=super::track::MAX_WIDTH_NM).contains(&spec.width_nm) {
        return Err(invalid("Track width is outside the supported range."));
    }
    let radius = circle.radius_nm + if spec.inside { -1. } else { 1. } * (spec.clearance_nm as f64 + spec.width_nm as f64 / 2.);
    if radius.is_finite() && radius > 0. {
        super::radius_route::check_centerline_radius(spec.width_nm, radius)?;
    }
    if !(1. ..=crate::schematic::MAX_CENTER_NM as f64).contains(&radius) {
        return Err(invalid("Choose a valid guide clearance."));
    }
    Ok(radius)
}

/// Quantize a radial pointer projection while refusing the undefined center direction.
fn project_pointer(center: Point, radius: f64, pointer: Point) -> Result<Point, CommandError> {
    let x = (pointer.x_nm - center.x_nm) as f64;
    let y = (pointer.y_nm - center.y_nm) as f64;
    let distance = x.hypot(y);
    if !distance.is_finite() || distance < 1. {
        return Err(invalid("Move the pointer away from the guide center."));
    }
    quantize(center, radius, (center.x_nm as f64 + x * radius / distance, center.y_nm as f64 + y * radius / distance))
}

/// Select an analytic tangent with orientation, then quantize to a bounded native point.
fn tangent(center: Point, radius: f64, point: Point, clockwise: bool, incoming: bool) -> Result<Point, CommandError> {
    let x = (point.x_nm - center.x_nm) as f64;
    let y = (point.y_nm - center.y_nm) as f64;
    let d = x.hypot(y);
    if d + 1. < radius {
        return Err(invalid("A route endpoint lies inside the offset circle; reduce clearance or move the endpoint."));
    }
    if (d - radius).abs() <= 1. {
        return Ok(point);
    }
    let along = radius * radius / (d * d);
    let across = radius * (d * d - radius * radius).max(0.).sqrt() / (d * d);
    let sign = if clockwise == incoming { 1. } else { -1. };
    let exact = (center.x_nm as f64 + along * x - sign * across * y, center.y_nm as f64 + along * y + sign * across * x);
    quantize(center, radius, exact)
}

/// Share the native radial tolerance between tangent joins and pointer-following endpoints.
fn quantize(center: Point, radius: f64, exact: (f64, f64)) -> Result<Point, CommandError> {
    let rounded = Point { x_nm: exact.0.round() as i64, y_nm: exact.1.round() as i64 };
    let mut best: Option<(f64, Point)> = None;
    for dx in -1..=1 {
        for dy in -1..=1 {
            let p = Point { x_nm: rounded.x_nm + dx, y_nm: rounded.y_nm + dy };
            let r = ((p.x_nm - center.x_nm) as f64).hypot((p.y_nm - center.y_nm) as f64);
            if crate::wire::valid_point(&p) && (r - radius).abs() <= 0.5 {
                let error = (p.x_nm as f64 - exact.0).hypot(p.y_nm as f64 - exact.1);
                if best.is_none_or(|(old, _)| error < old) {
                    best = Some((error, p));
                }
            }
        }
    }
    best.map(|(_, p)| p).ok_or_else(|| invalid("The tangent cannot be represented at native precision."))
}

/// Parse a route request; schema and worker authority checks run before geometry is authored.
pub(super) fn request(view: BoardView<'_>, params: &Value) -> Result<(Circle, Spec), CommandError> {
    let address: Address = serde_json::from_value(params["guide"].clone()).map_err(|e| invalid(&e.to_string()))?;
    let spec = Spec {
        from: serde_json::from_value(params["from"].clone()).map_err(|e| invalid(&e.to_string()))?,
        to: serde_json::from_value(params["to"].clone()).map_err(|e| invalid(&e.to_string()))?,
        clearance_nm: params["clearance_nm"].as_i64().ok_or_else(|| invalid("Missing guide clearance."))?,
        inside: params["inside"].as_bool().unwrap_or(false),
        clockwise: params["clockwise"].as_bool().unwrap_or(true),
        layer: serde_json::from_value(params["layer"].clone()).map_err(|e| invalid(&e.to_string()))?,
        width_nm: params["width_nm"].as_i64().ok_or_else(|| invalid("Missing width."))?,
    };
    Ok((resolve(view, &address)?, spec))
}

/// Address schema keeps subpath indices bounded and prevents ambiguous source kinds.
pub(crate) fn address_schema() -> Value {
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind","footprint","index"],"properties":{
        "kind":{"enum":["hole","artwork"]},"footprint":{"type":"string","minLength":1,"maxLength":32,"pattern":"^footprint-[1-9][0-9]*$"},
        "index":{"type":"integer","minimum":0,"maximum":255}}},
        {"type":"object","additionalProperties":false,"required":["kind","drawing"],"properties":{
            "kind":{"const":"drawing"},"drawing":crate::non_nil_uuid_schema()}}
    ]})
}

/// Recognize the exact full-circle contract of two antipodal authored semicircles. This
/// consumes #1097 geometry; no polygon fitting or duplicated drawing representation is used.
pub fn drawing_geometry(d: &super::drawing::Drawing) -> Option<(Point, f64)> {
    if !d.closed || d.points.len() != 2 || d.arcs.len() != 2 {
        return None;
    }
    let (a, b) = (&d.arcs[0], &d.arcs[1]);
    if a.edge != 0 || b.edge != 1 || a.center != b.center || a.direction != b.direction {
        return None;
    }
    let center = a.center;
    if i128::from(d.points[0].x_nm) + i128::from(d.points[1].x_nm) != 2 * i128::from(center.x_nm)
        || i128::from(d.points[0].y_nm) + i128::from(d.points[1].y_nm) != 2 * i128::from(center.y_nm)
    {
        return None;
    }
    let radius = ((d.points[0].x_nm - center.x_nm) as f64).hypot((d.points[0].y_nm - center.y_nm) as f64);
    (radius > 0.).then_some((center, radius))
}

/// Resolve physical material at the circumference, which also handles concentric cutouts
/// whose centers lie in a void. Ambiguous/intersecting outlines are not routing guides.
fn drawing_circle(view: BoardView<'_>, d: &super::drawing::Drawing, outline: &mut Option<super::drc::Outline>) -> Option<Circle> {
    let (center, radius) = drawing_geometry(d)?;
    let layer = view.layers().into_iter().find(|l| l.id == d.layer)?;
    let material_inside = if layer.purpose == super::setup::LayerPurpose::Outline {
        let edges = outline.get_or_insert_with(|| view.outline_edges());
        if edges.ambiguous_drawing(d.id) {
            return None;
        }
        let r = (radius - (radius * 0.001).clamp(2., 1000.)).max(0.);
        let sides = [(r, 0.), (0., r), (-r, 0.), (0., -r)].map(|(x, y)| {
            let p = Point { x_nm: (center.x_nm as f64 + x).round() as i64, y_nm: (center.y_nm as f64 + y).round() as i64 };
            edges.allows_copper(&super::geometry::Contour::capsule(p, p, 0.), 0)
        });
        if !sides.iter().all(|s| *s == sides[0]) {
            return None;
        }
        Some(sides[0])
    } else {
        None
    };
    Some(Circle {
        board: view.target,
        address: Address::Drawing { drawing: d.id },
        center,
        radius_nm: radius,
        physical_hole: material_inside == Some(false),
        material_inside,
        layer: Some(d.layer),
        label: format!("Circular {}", layer.name),
    })
}

/// Convert a recoverable invalid request into the shared command error.
fn invalid(message: &str) -> CommandError {
    CommandError::InvalidParams(message.into())
}

impl crate::Session {
    /// Discover exact source addresses without changing document state or history.
    pub(crate) fn circular_guides(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.project().ok_or_else(|| CommandError::Unavailable("Open a project first.".into()))?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| invalid("Board unavailable."))?;
        Ok(json!({"revision":self.revision(),"circular_guides":circles(view)}))
    }
}

#[cfg(test)]
mod tests;
