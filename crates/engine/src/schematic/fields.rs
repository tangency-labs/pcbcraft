//! Part instance metadata and per-placement field appearance are independent of pin geometry.
use super::{GRID_NM, MAX_CENTER_NM, Point, Shape, SymbolPlacement, TextAlign, place};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Standard optional fields retain stable identities even when their display names change.
pub const STANDARD: [(&str, &str); 4] = [
    ("datasheet", "Datasheet"),
    ("description", "Description"),
    ("manufacturer", "Manufacturer"),
    ("manufacturer_part_number", "Manufacturer part number"),
];

/// A named component field. The enclosing map key is its stable identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub value: String,
}

/// Authored component intent, retained for manufacturing and simulation consumers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attributes {
    pub do_not_populate: bool,
    pub exclude_from_bom: bool,
    pub exclude_from_board: bool,
    pub exclude_from_simulation: bool,
    pub exclude_from_position_files: bool,
}

/// Part instance content is shared by its units; library definitions remain pinned and unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub fields: BTreeMap<String, Field>,
    pub attributes: Attributes,
}

impl Metadata {
    /// Empty metadata is omitted from legacy-compatible saves.
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Bound field allocation and text, rejecting reserved/duplicate names and invalid IDs.
    pub fn validate(&self) -> Result<(), String> {
        if self.fields.len() > 64 {
            return Err("a component supports at most 64 optional fields".into());
        }
        let mut names = std::collections::BTreeSet::from(["reference".to_owned(), "value".into(), "footprint".into()]);
        for (id, field) in &self.fields {
            if !valid_id(id) {
                return Err("field identity must be a standard field ID or non-nil UUID".into());
            }
            if field.name.is_empty()
                || field.name.trim() != field.name
                || field.name.chars().count() > 64
                || field.name.chars().any(char::is_control)
                || !names.insert(field.name.to_lowercase())
            {
                return Err("field names must be unique, nonempty single-line text of at most 64 characters".into());
            }
            if field.value.chars().count() > 2048 || field.value.chars().any(char::is_control) {
                return Err("field values must be single-line text of at most 2048 characters".into());
            }
        }
        Ok(())
    }
}

/// Field positions are local unrotated offsets from the symbol center. None uses automatic
/// placement. A body move carries the field and a body turn rotates its offset; text orientation
/// remains explicitly controlled by `rotation`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    #[serde(deserialize_with = "required_offset")]
    pub offset: Option<Point>,
    pub visible: bool,
    pub show_name: bool,
    pub rotation: u16,
    pub align: TextAlign,
    /// Net-label justification only. Symbol fields retain their original placement rules.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "explicit_vertical")]
    pub vertical_align: Option<VerticalAlign>,
    pub height_nm: i64,
}

impl Default for Layout {
    fn default() -> Self {
        Self { offset: None, visible: true, show_name: false, rotation: 0, align: TextAlign::Middle, vertical_align: None, height_nm: 1_270_000 }
    }
}

impl Layout {
    /// Check the physical limits shared by net labels and component fields.
    pub(crate) fn validate_geometry(&self) -> Result<(), String> {
        if !matches!(self.rotation, 0 | 90 | 180 | 270)
            || !(100_000..=10_000_000).contains(&self.height_nm)
            || self.offset.is_some_and(|p| p.x_nm.unsigned_abs() > MAX_CENTER_NM as u64 || p.y_nm.unsigned_abs() > MAX_CENTER_NM as u64)
        {
            return Err("field appearance has invalid rotation, height or offset".into());
        }
        Ok(())
    }
}

/// Drawing bounds for automatic field layout, in oriented nanometers relative to the symbol.
/// The layout uses the body, not pins or other field labels. A degenerate drawing uses a grid
/// square on either side of the center, just as a symbol with no drawing does.
pub fn field_body_bounds(symbol: &SymbolPlacement) -> [Point; 2] {
    let mut lo = Point { x_nm: i64::MAX, y_nm: i64::MAX };
    let mut hi = Point { x_nm: i64::MIN, y_nm: i64::MIN };
    let mut include = |point: Point| {
        let Point { x_nm, y_nm } = oriented_offset(symbol, point);
        lo.x_nm = lo.x_nm.min(x_nm);
        lo.y_nm = lo.y_nm.min(y_nm);
        hi.x_nm = hi.x_nm.max(x_nm);
        hi.y_nm = hi.y_nm.max(y_nm);
    };
    for shape in &symbol.unit_definition().drawing {
        match shape {
            Shape::Graphic(graphic) => graphic.paths().into_iter().flatten().for_each(&mut include),
            Shape::Line(from, to) | Shape::Rect(from, to) => {
                include(*from);
                include(*to);
            }
            Shape::Polyline(points) => points.iter().copied().for_each(&mut include),
            Shape::Circle(center, radius) => {
                include(Point { x_nm: center.x_nm - radius, y_nm: center.y_nm - radius });
                include(Point { x_nm: center.x_nm + radius, y_nm: center.y_nm + radius });
            }
            Shape::Text(at, _, _) => include(*at),
        }
    }
    if lo.x_nm < hi.x_nm && lo.y_nm < hi.y_nm { [lo, hi] } else { [Point { x_nm: -GRID_NM, y_nm: -GRID_NM }, Point { x_nm: GRID_NM, y_nm: GRID_NM }] }
}

/// Apply the placement's mirror and quarter turns to a local field offset.
fn oriented_offset(symbol: &SymbolPlacement, point: Point) -> Point {
    let (x_nm, y_nm) = place(point.x_nm, point.y_nm, symbol.turns(), symbol.is_mirrored());
    Point { x_nm, y_nm }
}

/// How field text sits on its anchor across the reading direction, before the text's own
/// rotation. Together with [`TextAlign`] it is the text's justification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerticalAlign {
    /// The text hangs below the anchor.
    Top,
    Center,
    /// The text sits on the anchor.
    Bottom,
}

/// An explicit value must name a row. Only omission selects legacy automatic alignment.
fn explicit_vertical<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<VerticalAlign>, D::Error> {
    VerticalAlign::deserialize(d).map(Some)
}

/// A field as it is drawn on one placed unit: the rule the schematic canvas paints with and
/// project inspection reports, so the two cannot disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drawn {
    /// Stable field ID: `reference`, `value` or the optional field's ID.
    pub id: String,
    /// Drawing order before hidden fields are skipped: 0 reference, 1 value, then optional fields.
    pub index: usize,
    /// The shown text, with the field name in front when `show_name` is set.
    pub text: String,
    /// Text anchor relative to the symbol center, in sheet axes after mirror and quarter turns.
    pub offset: Point,
    /// The authored appearance, or the default one when the field has none.
    pub layout: Layout,
    pub align: TextAlign,
    pub vertical_align: VerticalAlign,
}

impl Drawn {
    /// The drawn field in sheet coordinates for project inspection; `center` is the symbol position.
    pub(crate) fn inspect(&self, center: Point) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "text": self.text,
            "x_nm": center.x_nm + self.offset.x_nm,
            "y_nm": center.y_nm + self.offset.y_nm,
            "rotation": self.layout.rotation,
            "align": self.align,
            "vertical_align": self.vertical_align,
            "height_nm": self.layout.height_nm,
            "automatic": self.layout.offset.is_none(),
        })
    }
}

/// Every field drawn on a placed unit, in drawing order: reference, value, then the component's
/// optional fields. A hidden field or one with empty text is not drawn. `reference` and `value`
/// are the texts shown on the sheet. An authored offset mirrors and turns with the body and keeps
/// its own justification; a field without one is placed automatically (see [`automatic`]).
pub fn drawn(symbol: &SymbolPlacement, reference: &str, value: &str, metadata: &Metadata) -> Vec<Drawn> {
    drawn_with_context(None, symbol, reference, value, metadata)
}

/// Lay out fields with their sheet and component variables resolved for display.
pub fn drawn_resolved(project: &crate::Project, symbol: &SymbolPlacement, reference: &str, value: &str, metadata: &Metadata) -> Vec<Drawn> {
    drawn_with_context(Some(project), symbol, reference, value, metadata)
}

/// Apply the same visibility and positioning rules with or without a document context.
fn drawn_with_context(project: Option<&crate::Project>, symbol: &SymbolPlacement, reference: &str, value: &str, metadata: &Metadata) -> Vec<Drawn> {
    let body = std::cell::LazyCell::new(|| field_body_bounds(symbol));
    let mut content = vec![("reference", "Reference", reference), ("value", "Value", value)];
    content.extend(metadata.fields.iter().map(|(id, f)| (id.as_str(), f.name.as_str(), f.value.as_str())));
    content
        .into_iter()
        .enumerate()
        .filter_map(|(index, (id, name, value))| {
            let layout = symbol.field_layout.get(id).cloned().unwrap_or(Layout { visible: index < 2, ..Layout::default() });
            let text = shown_text(project, symbol, &layout, name, value)?;
            let (offset, align, vertical_align) = anchor(symbol, index, &layout, || *body);
            Some(Drawn { id: id.to_owned(), index, text, offset, layout, align, vertical_align })
        })
        .collect()
}

/// Project a visible field. Resolve the value first for the empty check, then resolve the
/// authored caption and value together when a caption is shown so they share one output limit.
pub(crate) fn shown_text(project: Option<&crate::Project>, symbol: &SymbolPlacement, layout: &Layout, name: &str, value: &str) -> Option<String> {
    use std::borrow::Cow;
    let resolve =
        |text: &str| project.filter(|_| crate::parameters::needs_resolution(text)).map(|project| project.resolve_symbol_text(symbol, text).text);
    if !layout.visible || value.is_empty() {
        return None;
    }
    let resolved = resolve(value).map_or(Cow::Borrowed(value), Cow::Owned);
    if resolved.is_empty() {
        return None;
    }
    if layout.show_name {
        let combined = format!("{name}: {value}");
        if symbol.definition.power_terminal().is_some() {
            let caption = resolve(name).map_or(Cow::Borrowed(name), Cow::Owned);
            let shown = format!("{caption}: {resolved}");
            return Some(if crate::parameters::fits_symbol_text(&combined, &shown) { shown } else { combined });
        }
        Some(resolve(&combined).unwrap_or(combined))
    } else {
        Some(resolved.into_owned())
    }
}

/// Physical reference text anchor relative to the symbol center, independent of zoom and of
/// whether the reference is shown; `bounds` is evaluated only for automatic layout.
pub fn reference_offset(symbol: &SymbolPlacement, bounds: impl FnOnce() -> [Point; 2]) -> Point {
    let default = Layout::default();
    anchor(symbol, 0, symbol.field_layout.get("reference").unwrap_or(&default), bounds).0
}

/// Anchor and justification of the field at drawing `index` with `layout`. An authored offset
/// mirrors and turns with the body and is centered across its text; otherwise the automatic
/// placement beside the oriented drawing `bounds` applies.
fn anchor(symbol: &SymbolPlacement, index: usize, layout: &Layout, bounds: impl FnOnce() -> [Point; 2]) -> (Point, TextAlign, VerticalAlign) {
    match layout.offset {
        Some(offset) => (oriented_offset(symbol, offset), layout.align, VerticalAlign::Center),
        None => automatic(side_fields(symbol), index, bounds()),
    }
}

/// Independent sources can have a vertical pin axis in their unrotated definition.
/// Resolve that axis from the bound terminals, including the placement's orientation.
pub fn side_fields(symbol: &SymbolPlacement) -> bool {
    let fallback = symbol.turns() % 2 == 1;
    let Some(binding) = &symbol.definition.simulation else { return fallback };
    if !binding.model.is_source() {
        return fallback;
    }
    let pins = symbol.unit_definition().pins();
    let [positive, negative] = binding.terminals.as_slice() else { return fallback };
    let [Some(first), Some(second)] = [positive, negative].map(|terminal| pins.iter().find(|pin| &pin.number == terminal)) else {
        return fallback;
    };
    let delta = Point { x_nm: second.offset.x_nm - first.offset.x_nm, y_nm: second.offset.y_nm - first.offset.y_nm };
    let delta = oriented_offset(symbol, delta);
    delta.y_nm.abs() > delta.x_nm.abs()
}

/// Automatic anchor and justification of the field at drawing `index`, beside the oriented
/// drawing bounds `[lo, hi]`. Over a horizontal body the reference sits above and the value and
/// optional fields stack below, one and a half grid steps apart. A quarter-turned (`vertical`)
/// body keeps reference and value to its right, either side of its middle, so they do not sit on
/// the pin axis where wires continue.
fn automatic(vertical: bool, index: usize, [lo, hi]: [Point; 2]) -> (Point, TextAlign, VerticalAlign) {
    let gap = GRID_NM * 2 / 5;
    let middle = (lo.y_nm + hi.y_nm) / 2;
    match (index, vertical) {
        (0, true) => (Point { x_nm: (hi.x_nm + gap).max(gap), y_nm: middle - GRID_NM / 4 }, TextAlign::Start, VerticalAlign::Bottom),
        (0, false) => (Point { x_nm: 0, y_nm: (lo.y_nm - gap).min(-gap) }, TextAlign::Middle, VerticalAlign::Bottom),
        (1, true) => (Point { x_nm: hi.x_nm + gap, y_nm: middle }, TextAlign::Start, VerticalAlign::Top),
        _ => {
            let below = hi.y_nm + gap + (index as i64 - 1) * (GRID_NM * 3 / 2);
            (Point { x_nm: 0, y_nm: below }, TextAlign::Middle, VerticalAlign::Top)
        }
    }
}

/// Stable field IDs map to appearance on a single placed unit.
pub type Layouts = BTreeMap<String, Layout>;

/// Allocate an instance-field identity without making its name or row position its identity.
pub fn new_id() -> Result<String, String> {
    crate::fresh_id().map(|id| id.to_string()).map_err(|error| error.to_string())
}

impl crate::Project {
    /// Preview one unit's validated text appearance without changing revision, history or wiring.
    pub fn with_field_layout(&self, id: &str, layouts: Layouts) -> Result<Self, String> {
        let symbol = self.symbols().iter().find(|s| s.id() == id).ok_or("symbol is missing")?;
        validate_layouts(&layouts, &self.component(symbol).ok_or("component is missing")?.metadata)?;
        let mut next = self.clone();
        let symbol = std::sync::Arc::make_mut(&mut next.sheet_mut().symbols).iter_mut().find(|s| s.id() == id).ok_or("symbol is missing")?;
        symbol.field_layout = layouts;
        Ok(next)
    }
}

/// Reference/value always exist; optional fields belong to the component metadata.
pub fn known(id: &str, metadata: &Metadata) -> bool {
    matches!(id, "reference" | "value") || metadata.fields.contains_key(id)
}

/// Reject dangling field appearances and invalid geometry before a transaction or load.
pub fn validate_layouts(layouts: &Layouts, metadata: &Metadata) -> Result<(), String> {
    if layouts.len() > 66 {
        return Err("a symbol supports at most 66 field appearances".into());
    }
    for (id, layout) in layouts {
        if !known(id, metadata) {
            return Err(format!("appearance points to unknown field {id}"));
        }
        if layout.vertical_align.is_some() {
            return Err("vertical_align is only supported for net labels".into());
        }
        layout.validate_geometry()?;
    }
    Ok(())
}

/// The keys a component's `fields` map takes, for command discovery.
pub(crate) const KEYS_DESCRIPTION: &str = "Fields by their stable ID, not by name: datasheet, description, manufacturer or manufacturer_part_number, \
or for a custom field its non-nil UUID in lowercase with hyphens. Generate a new UUID to add a custom field and reuse its ID to change it";

/// Standard identities and UUIDs cannot collide with the mandatory reference/value fields.
fn valid_id(id: &str) -> bool {
    STANDARD.iter().any(|(key, _)| id == *key) || uuid::Uuid::parse_str(id).is_ok_and(|parsed| !parsed.is_nil() && parsed.to_string() == id)
}

/// An explicit null requests automatic placement; omission is an incomplete layout record.
fn required_offset<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Point>, D::Error> {
    Option::<Point>::deserialize(deserializer)
}

/// The public command schema mirrors the strict native metadata representation.
pub fn metadata_schema() -> serde_json::Value {
    use serde_json::json;
    let attributes = ["do_not_populate", "exclude_from_bom", "exclude_from_board", "exclude_from_simulation", "exclude_from_position_files"];
    json!({"type":"object","additionalProperties":false,"required":["fields","attributes"],"properties":{
        "fields":{"type":"object","description":KEYS_DESCRIPTION,"maxProperties":64,"additionalProperties":{"type":"object","additionalProperties":false,
            "required":["name","value"],"properties":{"name":{"type":"string","minLength":1,"maxLength":64},"value":{"type":"string","maxLength":2048}}}},
        "attributes":{"type":"object","additionalProperties":false,"required":attributes,
            "properties":attributes.into_iter().map(|key| (key,json!({"type":"boolean"}))).collect::<BTreeMap<_,_>>()}
    }})
}

/// Layout replacement is bounded and validated against the resulting component fields.
pub fn layouts_schema() -> serde_json::Value {
    use serde_json::json;
    json!({"type":"object","maxProperties":66,"additionalProperties":{"type":"object","additionalProperties":false,
        "required":["offset","visible","show_name","rotation","align","height_nm"],"properties":{
        "offset":{"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"required":["x_nm","y_nm"],"properties":{
            "x_nm":{"type":"integer","minimum":-MAX_CENTER_NM,"maximum":MAX_CENTER_NM},
            "y_nm":{"type":"integer","minimum":-MAX_CENTER_NM,"maximum":MAX_CENTER_NM}}}]},
        "visible":{"type":"boolean"},"show_name":{"type":"boolean"},"rotation":{"type":"integer","enum":[0,90,180,270]},
        "align":{"type":"string","enum":["start","middle","end"]},"height_nm":{"type":"integer","minimum":100000,"maximum":10000000}
    }}})
}

#[cfg(test)]
mod tests;
