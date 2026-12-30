//! A straight interval of a physical board outline, translated as one rigid track.
use super::field;
use crate::{CommandError, board::work::Source, schematic::Point};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) const MAX_EDGE_INDEX: u8 = u8::MAX;

/// Read the integer represented by the JSON value. Never round an integer token through f64:
/// adjacent revision IDs above 2^53 must still compare unequal. The wider intermediate keeps
/// float-to-integer saturation outside every destination type's range.
fn integer<T: TryFrom<i128>>(value: &Value) -> Option<T> {
    let n = if let Some(n) = value.as_u64() {
        i128::from(n)
    } else if let Some(n) = value.as_i64() {
        i128::from(n)
    } else {
        let n = value.as_f64()?;
        if n.fract() != 0.0 {
            return None;
        }
        n as i128
    };
    T::try_from(n).ok()
}

/// Parse a zero-based outline edge index (`0..=255`) from an integer-valued JSON number.
pub(crate) fn outline_edge_index(value: &Value) -> Option<u8> {
    integer(value)
}

/// Parse an unsigned 64-bit revision from an integer-valued JSON number.
/// Rejects floating-point representations at or above `2^53`, where `f64` cannot distinguish
/// adjacent integer revision IDs.
pub(crate) fn edge_revision(value: &Value) -> Option<u64> {
    let revision = integer(value)?;
    // At 2^53 and above, a parsed float can stand for a different integer token's value.
    // Only trust exact integer representations there, even if the float happens to be current.
    (!value.is_f64() || revision < (1_u64 << 53)).then_some(revision)
}

/// Parse a board coordinate point from a JSON object with exactly the two keys `x_nm` and `y_nm`,
/// requiring bounded, integer-valued nanometre coordinates (`wire::valid_point`).
pub(crate) fn edge_point(value: &Value) -> Option<Point> {
    let obj = value.as_object()?;
    if obj.len() != 2 {
        return None;
    }
    let point = Point { x_nm: integer(obj.get("x_nm")?)?, y_nm: integer(obj.get("y_nm")?)? };
    crate::wire::valid_point(&point).then_some(point)
}

/// Parse a signed whole-nanometre track width or edge gap from an integer-valued JSON number.
pub(crate) fn edge_length(value: &Value) -> Option<i64> {
    integer(value)
}

pub(crate) const SIDES: &[&str] = &["left", "right"];

/// Construct a parameter-validation error for straight-edge route planning.
fn invalid(message: &str) -> CommandError {
    CommandError::InvalidParams(message.into())
}

/// Exact integer differences for collinearity, interval membership and the gap proof.
fn delta(a: Point, b: Point) -> (i128, i128) {
    (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm))
}

/// Translate two distinct points on `edge` along its left or right normal so the full copper
/// width clears the supporting line by at least `offset` nanometres in integer coordinates.
fn parallel_points(edge: [Point; 2], span: [Point; 2], left: bool, width: i64, offset: i64) -> Result<([Point; 2], f64), CommandError> {
    let [a, b] = edge;
    let (dx, dy) = delta(a, b);
    let len2 = dx * dx + dy * dy;
    let (sx, sy) = delta(span[0], span[1]);
    if len2 == 0
        || sx * dx + sy * dy == 0
        || !span.iter().all(|&p| {
            let (x, y) = delta(a, p);
            let travel = x * dx + y * dy;
            // A whole-nm extent represents a grid cell. Its supporting line must
            // intersect that cell, and its center must project inside the finite edge.
            2 * (x * dy - y * dx).abs() <= dx.abs() + dy.abs() && (0..=len2).contains(&travel)
        })
    {
        return Err(invalid("Route extents must lie at distinct positions along the selected straight edge."));
    }
    let (nx, ny) = if left { (-dy, dx) } else { (dy, -dx) };
    let len = (len2 as f64).sqrt();
    let diameter = i128::from(offset) * 2 + i128::from(width);
    let away = |component: i128| {
        let size = (component.abs() as f64 * diameter as f64 / (2. * len)).ceil() as i64;
        size * component.signum() as i64
    };
    let (mut x, mut y) = (away(nx), away(ny));
    // Verify the rounded projection without taking a square root. All products fit i128
    // under the board coordinate, width and offset bounds. Grid-cell residual can cost up
    // to max(|nx|, |ny|) and float under-rounding less than that, so up to two outward
    // steps on the dominant axis reach the requested gap.
    let projection = |x, y| nx * i128::from(x) + ny * i128::from(y);
    let residual = span.map(|p| {
        let (u, v) = delta(a, p);
        nx * u + ny * v
    });
    let least = residual[0].min(residual[1]);
    let enough = |d: i128| d >= 0 && 4 * d * d >= diameter * diameter * len2;
    for _ in 0..2 {
        if enough(projection(x, y) + least) {
            break;
        }
        if nx.abs() >= ny.abs() {
            x += nx.signum() as i64;
        } else {
            y += ny.signum() as i64;
        }
    }
    let projected = projection(x, y) + least;
    if !enough(projected) {
        return Err(invalid("Could not represent the requested offset in whole nanometres."));
    }
    let points = span.map(|p| Point { x_nm: p.x_nm + x, y_nm: p.y_nm + y });
    if points.iter().any(|p| !crate::wire::valid_point(p)) {
        return Err(invalid("The offset route lies outside the coordinate range."));
    }
    // The supporting line's separation is a lower bound on separation from the finite edge.
    // Measuring to the line also keeps the reported gap independent of endpoint order.
    Ok((points, (projected as f64 / len - width as f64 / 2.).max(offset as f64)))
}

/// Compute the proposed placement on the worker snapshot; the caller must still run compound validation.
pub(in crate::board) fn edge_proposal(source: &Source, params: &Value) -> Result<Value, CommandError> {
    let project = &source.snapshot;
    let target = source.target();
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let drawing_id: Uuid = field(params, "drawing")?;
    let drawing = view
        .drawings_for_ids(&[drawing_id].into_iter().collect())
        .into_iter()
        .next()
        .filter(|drawing| {
            drawing.closed
                && view.layers().iter().any(|layer| layer.id == drawing.layer && layer.purpose == crate::board::setup::LayerPurpose::Outline)
        })
        .ok_or_else(|| invalid("Select a closed drawing on the Board Outline layer."))?;
    let index = usize::from(outline_edge_index(&params["edge_index"]).ok_or_else(|| invalid("Expected an outline edge index from 0 to 255."))?);
    let start = *drawing.points.get(index).ok_or_else(|| invalid("The selected outline edge does not exist."))?;
    if drawing.arcs.iter().any(|arc| arc.edge == index) {
        return Err(invalid("Select a straight outline edge; a circular arc cannot be followed by its chord."));
    }
    let end = drawing.points[(index + 1) % drawing.points.len()];
    let layer: Uuid = field(params, "layer")?;
    let width = edge_length(&params["width_nm"]).ok_or_else(|| invalid("Expected a whole-nanometer width."))?;
    let offset = edge_length(&params["offset_nm"]).ok_or_else(|| invalid("Expected a whole-nanometer gap."))?;
    let point = |key: &str| edge_point(&params[key]).ok_or_else(|| invalid("Expected a bounded point."));
    let span = [point("from")?, point("to")?];
    let (points, achieved) = parallel_points([start, end], span, params["side"] == "left", width, offset)?;

    // An explicit empty replacement list requests the real compound copper validator,
    // even though this route never displaces anything. `endpoint_contacts` carries narrow
    // two-endpoint contact intent so legal terminal joints do not depend on traversal order.
    let placement = json!({
        "board": target.board,
        "expected_revision": source.revision(),
        "layer": layer,
        "points": points,
        "width_nm": width,
        "replacements": [],
        "endpoint_contacts": true
    });
    Ok(json!({"revision":source.revision(),"edge_route_plan":{
        "drawing":drawing_id,"edge_index":index,"offset_nm":offset,"achieved_offset_nm":achieved,"placement":placement
    }}))
}

#[cfg(all(test, not(all(target_arch = "wasm32", target_os = "unknown"))))]
mod tests;
