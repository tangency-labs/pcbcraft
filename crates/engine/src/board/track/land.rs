//! Addresses of one pad land: `{footprint, pad}`, with a point where a footprint repeats a number.
use crate::{
    board::{
        Pad,
        geometry::Contour,
        view::{FootprintView, PadView},
    },
    schematic::{MAX_CENTER_NM, Point},
};
use serde_json::{Value, json};
use uuid::Uuid;

/// The most lands a refusal lists.
const MAX_LISTED: usize = 8;

/// The schema of a land address: that of [`super::pad_address`] with an optional `at`.
pub(crate) fn land_address_schema() -> Value {
    let mut schema = super::pad_address_schema();
    let coordinate = json!({"type":"integer","minimum":-MAX_CENTER_NM,"maximum":MAX_CENTER_NM});
    schema["properties"]["at"] = json!({
        "type":"object","additionalProperties":false,"required":["x_nm","y_nm"],"properties":{"x_nm":coordinate,"y_nm":coordinate}
    });
    schema
}

/// Parse a strict land address; the copper itself is resolved on the board by [`land_on`].
pub(crate) fn land_address(value: &Value) -> Option<(Pad, Option<Point>)> {
    let fields = value.as_object()?;
    let at = match fields.get("at") {
        Some(at) if fields.len() == 3 && at.as_object()?.len() == 2 => {
            let coordinate = |name| at[name].as_i64().filter(|value| (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(value));
            Some(Point { x_nm: coordinate("x_nm")?, y_nm: coordinate("y_nm")? })
        }
        None if fields.len() == 2 => None,
        _ => return None,
    };
    Some((Pad::parse(value["footprint"].as_str()?, value["pad"].as_str()?)?, at))
}

/// The land with `number` that a track on `layer` can end on: with `at`, the one whose copper
/// there covers that point, otherwise the only one with copper there. Without copper on the layer
/// and without `at` it is the first with the number, for the caller to refuse in its own words.
/// `Ok(None)` when the footprint has no pad with the number.
///
/// # Errors
/// Returns the end of a sentence about the pad when no land or more than one fits.
pub(crate) fn land_on<'a>(footprint: &'a FootprintView<'_>, number: &str, at: Option<Point>, layer: Uuid) -> Result<Option<&'a PadView>, String> {
    let named = || footprint.pads.iter().filter(move |pad| pad.number == number);
    let contacts: Vec<(Point, &PadView)> = named().filter_map(|pad| Some((pad.contact_on(layer)?, pad))).collect();
    let Some(at) = at else {
        return match contacts.as_slice() {
            [] => Ok(named().next()),
            [(_, pad)] => Ok(Some(pad)),
            several => {
                let shown: Vec<_> = several.iter().take(MAX_LISTED).map(|(at, _)| format!("{{\"x_nm\":{},\"y_nm\":{}}}", at.x_nm, at.y_nm)).collect();
                let more = if several.len() > MAX_LISTED { format!(" and {} more", several.len() - MAX_LISTED) } else { String::new() };
                Err(format!("has multiple lands on this layer. Choose one with \"at\": {}{more}", shown.join(", ")))
            }
        };
    };
    if named().next().is_none() {
        return Ok(None);
    }
    // Lands can overlap, so the one whose contact point is nearest is meant: the point itself, as a
    // refusal lists it, always names its own land.
    let distance = |from: &Point| (i128::from(from.x_nm) - i128::from(at.x_nm)).pow(2) + (i128::from(from.y_nm) - i128::from(at.y_nm)).pow(2);
    let covers = |pad: &PadView| pad.copper_land_on(layer).is_some_and(|land| land.contour().touches(&Contour::capsule(at, at, 0.)));
    contacts
        .iter()
        .filter(|(contact, pad)| *contact == at || covers(pad))
        .min_by_key(|(contact, _)| distance(contact))
        .map(|(_, pad)| Some(*pad))
        .ok_or_else(|| format!("has no copper on this layer at x_nm {}, y_nm {}", at.x_nm, at.y_nm))
}
