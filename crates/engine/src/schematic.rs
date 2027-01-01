//! In-memory schematic placement. Positions are nanometers in schematic space.

#[cfg(test)]
mod capacity_tests;
#[cfg(test)]
mod designator_tests;
pub(crate) mod wiring;

pub mod align;
mod connections;
pub mod fields;
pub mod label_pins;
pub mod net_changes;
pub mod overlaps;
pub mod pins;
pub mod place_fields;
pub mod quarter_turn;
pub mod replace_text;
pub mod sheet_inspect;
pub mod source;
mod swap_groups;
pub mod swap_units;
pub use pins::{PinAppearance, PinOrientation, PinStyle};
pub use swap_groups::{GateMember, SwapGroups};
#[cfg(test)]
mod swap_groups_tests;
#[cfg(test)]
mod swap_units_tests;

pub use wiring::{Connectivity, PinNumber, Terminal, Wire, WireEndpoint, orthogonal_path};

use std::sync::Arc;

use serde_json::{Value, json};

pub const GRID_NM: i64 = 1_270_000;
/// Original two-pin starter lead extent, retained by revision 1 definitions.
pub const PIN_OFFSET_NM: i64 = 5 * GRID_NM;
/// How far a library pin may sit from its symbol's center on either axis.
pub const MAX_PIN_OFFSET_NM: i64 = 2 * PIN_OFFSET_NM;

/// Whether a pin can be stored by the original grid-constrained symbol formats.
pub(crate) fn legacy_pin_offset(x_nm: i64, y_nm: i64) -> bool {
    [x_nm, y_nm].into_iter().all(|nm| nm.unsigned_abs() <= MAX_PIN_OFFSET_NM as u64 && nm % GRID_NM == 0)
}
/// The fixed sheet boundary that symbol terminal positions must stay within.
pub(crate) const SHEET_EDGE_NM: i64 = 1_000_000_000;
/// Symbol centers leave room for every legacy pin between the center and the sheet edge.
pub const MAX_CENTER_NM: i64 = SHEET_EDGE_NM - MAX_PIN_OFFSET_NM;
pub(crate) const MAX_SYMBOLS: usize = 4096;

/// Format the symbol ID used by inspection and command endpoints.
pub(crate) fn symbol_id(ordinal: u64) -> String {
    format!("symbol-{ordinal}")
}

/// Parse the stable symbol ID accepted by schematic commands.
pub(crate) fn parse_symbol_id(id: &str) -> Option<u64> {
    let digits = id.strip_prefix("symbol-")?;
    let number = digits.parse::<u64>().ok()?;
    (number != 0 && !digits.starts_with('0') && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(number)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x_nm: i64,
    pub y_nm: i64,
}

/// How a terminal behaves electrically, as its symbol library declares it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ElectricalType {
    Passive,
    Input,
    Output,
    Bidirectional,
    PowerIn,
    PowerOut,
    Unspecified,
    TriState,
    OpenCollector,
    OpenEmitter,
    NoConnect,
}

impl ElectricalType {
    /// The name used in symbol files and inspection, such as `power_in`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passive => "passive",
            Self::Input => "input",
            Self::Output => "output",
            Self::Bidirectional => "bidirectional",
            Self::PowerIn => "power_in",
            Self::PowerOut => "power_out",
            Self::Unspecified => "unspecified",
            Self::TriState => "tri_state",
            Self::OpenCollector => "open_collector",
            Self::OpenEmitter => "open_emitter",
            Self::NoConnect => "no_connect",
        }
    }
}

/// One stroke of a symbol's drawing, in nanometers from the symbol's center before rotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Parameterized authoring graphics retain physical stroke/fill and editable curves/text.
    Graphic(crate::library_graphics::Graphic),
    Line(Point, Point),
    /// Connected segments through each point in order; repeat the first point to close it.
    Polyline(Vec<Point>),
    /// An outline between two opposite corners.
    Rect(Point, Point),
    /// An outline around a center, with its radius in nanometers.
    Circle(Point, i64),
    /// A short upright label, such as a pin name, anchored at a point. It stays horizontal when
    /// the symbol turns.
    Text(Point, String, TextAlign),
}

/// Which part of a text label sits on its anchor point, before rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    /// The text starts at the anchor and runs right.
    Start,
    Middle,
    /// The text ends at the anchor.
    End,
}

impl TextAlign {
    /// Swap the leading and trailing edges; a centered anchor stays.
    pub(crate) fn reversed(self) -> Self {
        match self {
            Self::Start => Self::End,
            Self::End => Self::Start,
            Self::Middle => Self::Middle,
        }
    }

    /// How a symbol's [`Shape::Text`] sits on its anchor once the symbol is mirrored and turned.
    /// The text stays upright: a mirror or a half turn swaps start and end, so a label inside a
    /// body edge stays inside, and the two together cancel out. A quarter turn centers it,
    /// mirrored or not.
    #[must_use]
    pub fn in_pose(self, turns: u8, mirrored: bool) -> Self {
        match (turns % 4, mirrored) {
            (1 | 3, _) => Self::Middle,
            (0, true) | (2, false) => self.reversed(),
            _ => self,
        }
    }
}

/// An alternate logical function uses the existing pin electrical-type vocabulary.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AlternatePinFunction {
    pub name: String,
    pub electrical_type: ElectricalType,
}

/// Optional internal pull resistor declared on a symbol pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InternalPull {
    None,
    Up,
    Down,
}

impl InternalPull {
    /// Whether this pin declares an active internal pull-up or pull-down.
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Up | Self::Down)
    }

    /// Stable serialized name of this internal pull setting.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

/// Optional inclusive expected pull-resistance range declared on a symbol pin, in ohms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct PullResistanceRange {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub min_ohms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub max_ohms: Option<u64>,
}

impl PullResistanceRange {
    /// Require at least one positive bound and a non-reversed inclusive interval.
    pub fn validate(&self, terminal: &str) -> Result<(), String> {
        if self.min_ohms.is_none() && self.max_ohms.is_none() {
            return Err(format!("Terminal {terminal}: pull_resistance_range requires min_ohms or max_ohms."));
        }
        if self.min_ohms == Some(0) || self.max_ohms == Some(0) {
            return Err(format!("Terminal {terminal}: pull_resistance_range bounds must be positive."));
        }
        if let (Some(min), Some(max)) = (self.min_ohms, self.max_ohms)
            && min > max
        {
            return Err(format!("Terminal {terminal}: pull_resistance_range min_ohms ({min}) exceeds max_ohms ({max})."));
        }
        Ok(())
    }
}

/// One pin of a symbol: its number, geometry, primary function and declared alternatives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinDefinition {
    /// The terminal ID from the library, such as `"1"` or `"A3"`. Wires and footprints use it.
    pub number: String,
    pub offset: Point,
    pub name: Option<String>,
    pub electrical_type: ElectricalType,
    /// Declared alternatives, shared across every appearance of this terminal.
    pub alternates: Vec<AlternatePinFunction>,
    /// Optional internal pull resistor declared on this terminal.
    pub internal_pull: Option<InternalPull>,
    /// Optional expected external pull-resistance range in ohms.
    pub pull_resistance_range: Option<PullResistanceRange>,
    /// None preserves legacy definitions whose pin leads are separate drawing strokes.
    pub appearance: Option<PinAppearance>,
}

impl PinDefinition {
    /// Look up an alternate by its exact name, never by its presentation order.
    pub fn alternate(&self, name: &str) -> Option<&AlternatePinFunction> {
        self.alternates.iter().find(|function| function.name == name)
    }
}

/// A schematic symbol definition loaded from a symbol library (see [`crate::library`]). It
/// describes only the schematic symbol; layout footprints are separate definitions.
#[derive(Debug, PartialEq, Eq)]
pub struct SymbolDefinition {
    /// Portable native-source attribution retained with a pinned external definition.
    pub provenance: Option<crate::library::sources::Provenance>,
    /// The ID of the library this definition came from, such as `starter`. Projects save it with
    /// their copy of the definition.
    pub library: String,
    /// Stable ID accepted by the shared placement command and saved in project files.
    pub id: String,
    /// Label shown in the parts browser.
    pub name: String,
    /// The library's revision of this definition, pinned by each component.
    pub(crate) revision: u32,
    pub(crate) format_version: u8,
    /// Versioned electrical semantics and instance defaults; independent of library identity.
    pub behavior: Option<crate::library::Behavior>,
    pub defaults: Option<crate::library::Defaults>,
    /// Explicit default category for symbol-only workflows; never inferred from names or drawings.
    pub category: Option<crate::library::parts::CategoryBinding>,
    /// Where the drawing came from, such as a datasheet or another library. Only
    /// `pcbcraft-symbol/9` and later carry it; it is descriptive and never fetched.
    pub source: Option<crate::board::definition::Source>,
    /// Electrical behavior used by a simulator, explicitly mapped to logical terminal identities.
    pub simulation: Option<crate::library::SimulationBinding>,
    pub(crate) reference_prefix: String,
    pub(crate) value: String,
    /// Logical terminals in native terminal order; geometry is the first appearance only.
    pub(crate) pins: Vec<PinDefinition>,
    /// Independently placeable drawings belonging to the same part definition.
    pub(crate) units: Vec<SymbolUnit>,
    pub(crate) swap_groups: SwapGroups,
}

/// One independently placeable view of a subset of a part's logical terminals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolUnit {
    pub(crate) unit: String,
    pub(crate) pins: Vec<PinDefinition>,
    pub drawing: Vec<Shape>,
}

impl SymbolUnit {
    /// Stable library identity, unrelated to its array position or displayed designator.
    pub fn unit_id(&self) -> &str {
        &self.unit
    }
    /// Terminal appearances in the global terminal table's order.
    pub fn pins(&self) -> &[PinDefinition] {
        &self.pins
    }
    /// Resolve a terminal's index within this drawing, rather than the complete part.
    pub fn pin_index(&self, number: &str) -> Option<usize> {
        self.pins.iter().position(|pin| pin.number == number)
    }
    /// Resolve strokes and integrated pin ink for this unit only.
    pub fn graphics(&self) -> Vec<Shape> {
        self.graphics_with(|pin| pin.name.as_deref())
    }

    /// Draw labels using the owning instance when it overrides one or more names.
    fn graphics_with<'a>(&'a self, name: impl Fn(&'a PinDefinition) -> Option<&'a str>) -> Vec<Shape> {
        self.drawing
            .iter()
            .cloned()
            .chain(self.pins.iter().flat_map(|pin| {
                pin.appearance.as_ref().map(|a| a.graphics(pin.offset, &pin.number, name(pin))).unwrap_or_default().into_iter().map(Shape::Graphic)
            }))
            .collect()
    }
    /// Transform this unit's pin anchors into absolute schematic coordinates. A mirrored unit is
    /// reflected left-to-right about its center before it is turned.
    pub fn pin_positions(&self, Point { x_nm, y_nm }: Point, turns: u8, mirrored: bool) -> Vec<Point> {
        self.pins
            .iter()
            .map(|pin| {
                let (x, y) = place(pin.offset.x_nm, pin.offset.y_nm, turns, mirrored);
                Point { x_nm: x_nm + x, y_nm: y_nm + y }
            })
            .collect()
    }
}

impl SymbolDefinition {
    /// The globally named terminal, if explicitly declared by this definition.
    pub fn power_terminal(&self) -> Option<&str> {
        self.behavior.as_ref().map(|behavior| match behavior {
            crate::library::Behavior::Power { terminal } => terminal.as_str(),
        })
    }

    /// Native schema retained when pinning or exporting an unchanged definition.
    pub fn format(&self) -> &'static str {
        match self.format_version {
            13 => crate::library::SYMBOL_FORMAT_V13,
            crate::library::SWAP_GROUP_FORMAT_VERSION => crate::library::SWAP_GROUP_FORMAT,
            11 => crate::library::SYMBOL_FORMAT_V11,
            10 => crate::library::SYMBOL_FORMAT_V10,
            9 => crate::library::SYMBOL_FORMAT_V9,
            8 => crate::library::SYMBOL_FORMAT_V8,
            7 => crate::library::SYMBOL_FORMAT_V7,
            6 => crate::library::SYMBOL_FORMAT_V6,
            5 => crate::library::SYMBOL_FORMAT_V5,
            4 => crate::library::SYMBOL_FORMAT_V4,
            3 => crate::library::SYMBOL_FORMAT_V3,
            2 => crate::library::SYMBOL_FORMAT_V2,
            _ => crate::library::SYMBOL_FORMAT,
        }
    }

    /// Initial drawing for a new part or catalog preview; existing placements select their unit explicitly.
    pub fn default_unit(&self) -> &SymbolUnit {
        &self.units[0]
    }
    /// Stable identity of the initial drawing, retained by legacy single-unit placement callers.
    pub fn unit_id(&self) -> &str {
        self.default_unit().unit_id()
    }

    /// All drawings belonging to the same immutable logical terminal table.
    pub fn units(&self) -> &[SymbolUnit] {
        &self.units
    }

    /// Look up a stable unit identity without assuming a numeric or alphabetic name.
    pub fn unit(&self, id: &str) -> Option<&SymbolUnit> {
        self.units.iter().find(|unit| unit.unit_id() == id)
    }

    /// Explicit pin and gate equivalence on this pinned definition; older symbols have none.
    pub fn swap_groups(&self) -> &SwapGroups {
        &self.swap_groups
    }

    /// Require distinct logical terminals in the same declared pin group, without editing the design.
    pub fn check_pin_swap(&self, from: &str, to: &str) -> Result<(), String> {
        self.swap_groups.check_pins(from, to)
    }

    /// Require distinct units in the same gate group and return their terminal role rows.
    /// This qualifies only the symbol definition, not any particular placement or package mapping.
    pub fn gate_swap_pair(&self, from: &str, to: &str) -> Result<(&GateMember, &GateMember), String> {
        self.swap_groups.gate_pair(from, to)
    }

    /// Only this exact bundled symbol revision has a built-in capacitor terminal contract.
    pub fn bundled_polarized_capacitor(&self) -> bool {
        self.library == "basic-components" && self.id == "capacitor-polarized" && self.revision == 1
    }

    /// Return the definition revision pinned by a component.
    pub fn revision(&self) -> u32 {
        self.revision
    }

    /// Return the initial value copied into a new component.
    pub fn default_value(&self) -> &str {
        &self.value
    }

    /// The letters automatic references start with, such as R for a resistor.
    pub fn reference_prefix(&self) -> &str {
        &self.reference_prefix
    }

    /// Complete logical terminal table in native order. Geometry is its first appearance;
    /// use a selected unit's pins for drawing or coordinate lookup.
    pub fn pins(&self) -> &[PinDefinition] {
        &self.pins
    }

    /// The position of this pin number in [`Self::pins`], or `None` when the symbol has no such pin.
    pub fn pin_index(&self, number: &str) -> Option<usize> {
        self.pins.iter().position(|pin| pin.number == number)
    }

    /// Whether the starter two-pad footprint can map this symbol: it has exactly pins 1 and 2.
    pub(crate) fn fits_two_pad_footprint(&self) -> bool {
        self.pins.len() == 2 && self.pins.iter().zip(["1", "2"]).all(|(pin, number)| pin.number == number)
    }
}

/// Turn an offset from a symbol's center by quarter turns counterclockwise as seen on the
/// schematic, where y grows downward: one turn takes a pin on the right to the top.
pub fn rotate(x: i64, y: i64, turns: u8) -> (i64, i64) {
    match turns % 4 {
        0 => (x, y),
        1 => (y, -x),
        2 => (-x, -y),
        _ => (-y, x),
    }
}

pub use quarter_turn::QuarterTurn;

/// Which screen-space axis a mirror action reflects a placed symbol across, about its center.
/// Horizontal flips left and right; vertical flips top and bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorAxis {
    Horizontal,
    Vertical,
}

impl MirrorAxis {
    /// The axis spelling accepted by the shared command and shown in inspection.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "horizontal" => Some(Self::Horizontal),
            "vertical" => Some(Self::Vertical),
            _ => None,
        }
    }

    /// The native spelling used by command discovery and inspection.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }
}

/// Map a symbol-local offset to the screen: reflect horizontally first, then turn. This is the
/// stored transform, so rotation always remains a counterclockwise screen turn of a possibly
/// mirrored drawing and pressing Rotate never changes the mirror itself.
pub fn place(x: i64, y: i64, turns: u8, mirrored: bool) -> (i64, i64) {
    rotate(if mirrored { -x } else { x }, y, turns)
}

/// Invert [`place`], for dragging screen-space text back into symbol-local field offsets.
pub fn unplace(x: i64, y: i64, turns: u8, mirrored: bool) -> (i64, i64) {
    let (x, y) = rotate(x, y, (4 - turns % 4) % 4);
    (if mirrored { -x } else { x }, y)
}

/// Compose a screen-space X or Y reflection with an existing orientation. Reflections do not
/// commute with quarter turns, so the stored rotation changes as well as the mirror flag.
/// Applying the same axis twice returns exactly the original pose.
pub fn mirror_pose(turns: u8, mirrored: bool, axis: MirrorAxis) -> (u8, bool) {
    let turns = match axis {
        MirrorAxis::Horizontal => (4 - turns % 4) % 4,
        MirrorAxis::Vertical => (2 + 4 - turns % 4) % 4,
    };
    (turns, !mirrored)
}

/// One placed part instance, independent of the position of its schematic unit.
/// It owns the definition, designator and value; footprints link to its stable legacy component ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartInstance {
    pub definition: Arc<SymbolDefinition>,
    pub(crate) ordinal: u64,
    pub(crate) reference_number: usize,
    pub(crate) reference: String,
    pub(crate) value: String,
    pub(crate) designator_locked: bool,
    pub metadata: fields::Metadata,
    /// An explicit simulation source configuration for this placed component.
    pub simulation_source: Option<source::SourceSettings>,
    /// Optional reusable part and manufacturer selection, shared by every schematic unit.
    pub part: Option<crate::part_instances::Selection>,
    /// Sparse authored terminal intent; captured pin types expose later incompatible edits.
    pub no_connects: std::collections::BTreeMap<String, ElectricalType>,
    /// Ranked alternate manufacturer parts after the first choice in the Manufacturer and MPN
    /// fields. They add BOM columns only; the symbol, footprint and other outputs never read them.
    pub alternates: Vec<crate::part_instances::alternates::Alternate>,
    /// BOM-only parts (screws, standoffs, mechanical hardware) attached to this component. They
    /// appear in BOM views and exports with their quantities, disappear when this component is
    /// deleted, and never enter the schematic netlist, board or placement file.
    pub bom_parts: Vec<crate::part_instances::bom_parts::BomPart>,
}

impl PartInstance {
    /// Return the component identity, which is independent of any symbol placement ID.
    pub fn id(&self) -> String {
        format!("component-{}", self.ordinal)
    }

    /// Return the designator shared by this component's schematic units and board footprint.
    pub fn reference(&self) -> &str {
        &self.reference
    }

    /// Stored intent for automatic annotation to retain this part instance's reference.
    /// Explicit reference edits and clipboard duplication remain available.
    pub fn designator_locked(&self) -> bool {
        self.designator_locked
    }

    /// Whether automatic annotation may propose another reference for this part instance.
    pub fn can_annotate_designator(&self) -> bool {
        !self.designator_locked
    }

    /// Return the value shared by this component's schematic units.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Readable value for presentation: a typed primary quantity uses SI prefixes, other text is unchanged.
    /// Editing the shown text parses back to the same canonical value, so it is safe to submit unchanged.
    pub fn display_value(&self) -> std::borrow::Cow<'_, str> {
        self.part
            .as_ref()
            .and_then(crate::part_instances::Selection::display_primary_value)
            .map_or(std::borrow::Cow::Borrowed(&self.value), Into::into)
    }

    /// Publish component-owned fields independently of schematic placement geometry.
    /// `value` is the stored text; `display_value` is the presentation text from [`Self::display_value`].
    pub(crate) fn inspect(&self) -> Value {
        let mut value = json!({"id": self.id(), "definition": self.definition.id, "definition_revision": self.definition.revision(),
            "reference": self.reference, "value": self.value, "display_value": self.display_value(),"designator_locked": self.designator_locked, "metadata": self.metadata});
        if let Some(settings) = self.simulation_source {
            value["simulation_source"] = json!(settings);
        }
        if let Some(part) = &self.part {
            value["part"] = part.inspect();
        }
        if !self.no_connects.is_empty() {
            value["no_connects"] = json!(crate::no_connect::write_intents(&self.no_connects));
        }
        if !self.alternates.is_empty() {
            value["alternates"] = json!(self.alternates);
        }
        if !self.bom_parts.is_empty() {
            value["bom_parts"] = json!(self.bom_parts);
        }
        value
    }
}

/// Longest edited reference and value, in characters.
pub(crate) const MAX_REFERENCE: usize = 32;
pub(crate) const MAX_VALUE: usize = 64;

/// Check edited reference text: 1 to 32 characters, no spaces or control characters.
/// The command and the file loader share this, so a saved project always reopens.
pub(crate) fn check_reference(text: &str) -> Result<(), String> {
    check_text("reference", text, MAX_REFERENCE)?;
    if text.chars().any(char::is_whitespace) {
        return Err("a reference can't contain spaces".to_owned());
    }
    Ok(())
}

/// Check edited value text: 1 to 64 characters on one line, without surrounding spaces.
pub(crate) fn check_value(text: &str) -> Result<(), String> {
    check_text("value", text, MAX_VALUE)
}

/// Non-empty, trimmed, at most `limit` characters and free of control characters.
fn check_text(name: &str, text: &str, limit: usize) -> Result<(), String> {
    if text.is_empty() || text.trim() != text || text.chars().count() > limit || text.chars().any(char::is_control) {
        return Err(format!("`{name}` must be 1 to {limit} characters on one line"));
    }
    Ok(())
}

/// A placed schematic unit referencing a component. The resolved drawing is a cache;
/// only the component ID, unit ID, placement ID and geometry are saved here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolPlacement {
    /// Drawing resolved from the owning component and shared with it, never separately serialized.
    pub definition: Arc<SymbolDefinition>,
    pub(crate) ordinal: u64,
    pub(crate) component: u64,
    pub(crate) unit: String,
    pub(crate) unit_index: usize,
    pub position: Point,
    /// Per-instance field appearance, independent of the drawing and pin geometry.
    pub field_layout: fields::Layouts,
    /// Quarter turns counterclockwise applied after the optional horizontal mirror, 0 to 3.
    pub(crate) rotation: u8,
    /// Reflect the unit left-to-right about its center before rotation.
    pub(crate) mirrored: bool,
}

impl SymbolPlacement {
    /// A drawing-only template has no persistent identity and must never be inserted into a
    /// project. The shared placement command allocates real component and unit identities.
    pub fn preview(definition: Arc<SymbolDefinition>, turns: u8, field_layout: fields::Layouts) -> Self {
        Self {
            unit: definition.unit_id().to_owned(),
            unit_index: 0,
            definition,
            ordinal: 0,
            component: 0,
            position: Point { x_nm: 0, y_nm: 0 },
            field_layout,
            rotation: turns % 4,
            mirrored: false,
        }
    }

    /// Preview an explicitly selected unit, refusing an identity absent from the definition.
    pub fn preview_unit(definition: Arc<SymbolDefinition>, unit: &str, turns: u8, field_layout: fields::Layouts) -> Option<Self> {
        let unit_index = definition.units.iter().position(|drawing| drawing.unit_id() == unit)?;
        let mut preview = Self::preview(definition, turns, field_layout);
        preview.unit = unit.to_owned();
        preview.unit_index = unit_index;
        Some(preview)
    }
    /// Stable identity of this placed drawing within its part definition.
    pub fn unit_id(&self) -> &str {
        &self.unit
    }

    /// Resolve the drawing selected by this placement. Commands and codecs validate its identity.
    pub fn unit_definition(&self) -> &SymbolUnit {
        &self.definition.units[self.unit_index]
    }

    /// Draw this unit with the owning part's effective names; previews have no selections.
    pub(crate) fn graphics(&self, choices: Option<&std::collections::BTreeMap<String, String>>) -> Vec<Shape> {
        let unit = self.unit_definition();
        if choices.is_some() { unit.graphics_with(|pin| crate::pin_functions::effective(choices, pin).0) } else { unit.graphics() }
    }

    /// Quarter turns counterclockwise, 0 to 3, applied after the optional horizontal mirror.
    pub fn turns(&self) -> u8 {
        self.rotation
    }

    /// Whether this unit is reflected left-to-right about its center before it is turned.
    pub fn is_mirrored(&self) -> bool {
        self.mirrored
    }

    /// Return the owning component's stable identity, independent of this placement's ID.
    pub fn component_id(&self) -> String {
        format!("component-{}", self.component)
    }

    /// Return the identifier shared by command clients and the saved schematic.
    pub fn id(&self) -> String {
        symbol_id(self.ordinal)
    }

    /// Keep the part's designator shared while distinguishing its unit on the drawing.
    /// Whitespace cannot occur in either identity, so the separator prevents collisions with another part's base reference.
    pub fn display_reference(&self, reference: &str) -> String {
        if reference.is_empty() || self.definition.units.len() == 1 {
            reference.to_owned()
        } else {
            format!("{reference} {}", self.unit.to_uppercase())
        }
    }

    /// Return the terminal references in the same order as the pin positions.
    pub fn terminals(&self) -> Vec<Terminal> {
        Terminal::for_symbol(self.ordinal, self.unit_definition())
    }

    /// Legacy pins always fit at a valid center. Exact pins may need more room at the edges, up
    /// to the reach their definition's format allows.
    pub(crate) fn pins_fit_sheet(&self) -> bool {
        let inner_edge = (SHEET_EDGE_NM - crate::library::symbol_reach_nm(self.definition.format_version)).unsigned_abs();
        self.definition.format_version < 6
            || self.position.x_nm.unsigned_abs().max(self.position.y_nm.unsigned_abs()) <= inner_edge
            || self.pins().iter().all(|pin| pin.x_nm.unsigned_abs().max(pin.y_nm.unsigned_abs()) <= SHEET_EDGE_NM as u64)
    }

    /// Return every pin in absolute schematic coordinates, turned with the symbol, in the
    /// definition's pin order.
    pub fn pins(&self) -> Vec<Point> {
        self.unit_definition().pin_positions(self.position, self.rotation, self.mirrored)
    }

    /// Return the counterclockwise angle in degrees that points away from the body along this pin's lead.
    /// Legacy drawings supply a direction only when straight lead strokes at the pin agree.
    pub fn pin_outward_rotation(&self, number: &str) -> Option<u16> {
        let unit = self.unit_definition();
        let pin = &unit.pins()[unit.pin_index(number)?];
        let (x, y) = if let Some(appearance) = &pin.appearance {
            let end = appearance.end(pin.offset);
            (pin.offset.x_nm - end.x_nm, pin.offset.y_nm - end.y_nm)
        } else {
            use crate::library_graphics::{Geometry, Graphic};
            let mut leads = unit.drawing.iter().filter_map(|shape| {
                let (from, to) = match *shape {
                    Shape::Line(from, to) | Shape::Graphic(Graphic { geometry: Geometry::Line { from, to }, .. }) => (from, to),
                    _ => return None,
                };
                let inner = if from == pin.offset {
                    to
                } else if to == pin.offset {
                    from
                } else {
                    return None;
                };
                let x = (pin.offset.x_nm - inner.x_nm).signum();
                let y = (pin.offset.y_nm - inner.y_nm).signum();
                ((x == 0) != (y == 0)).then_some((x, y))
            });
            let lead = leads.next()?;
            if leads.any(|other| other != lead) {
                return None;
            }
            lead
        };
        let (x, y) = place(x, y, self.turns(), self.is_mirrored());
        match (x.signum(), y.signum()) {
            (1, 0) => Some(0),
            (0, -1) => Some(90),
            (-1, 0) => Some(180),
            (0, 1) => Some(270),
            _ => None,
        }
    }

    /// Report the component and symbol IDs, the reference and value shown, the rotation, and the
    /// numbered pin coordinates with their electrical types and any names, such as an LED's polarity.
    pub(crate) fn inspect(&self, reference: &str, value: &str, choices: Option<&std::collections::BTreeMap<String, String>>) -> Value {
        let pins = self
            .pins()
            .into_iter()
            .zip(self.unit_definition().pins())
            .map(|(position, definition)| {
                let (name, electrical_type) = crate::pin_functions::effective(choices, definition);
                let mut pin = json!({
                    "number": definition.number,
                    "electrical_type": electrical_type.as_str(),
                    "x_nm": position.x_nm,
                    "y_nm": position.y_nm,
                });
                if let Some(name) = name {
                    pin["name"] = json!(name);
                }
                if !definition.alternates.is_empty() {
                    pin["alternates"] = json!(definition.alternates);
                    pin["function"] = json!(choices.and_then(|choices| choices.get(&definition.number)));
                }
                pin
            })
            .collect::<Vec<_>>();
        json!({
            "id": symbol_id(self.ordinal),
            "component_id": self.component_id(),
            "unit": self.unit,
            "kind": self.definition.id,
            "reference": reference,
            "display_reference": self.display_reference(reference),
            "value": value,
            "rotation": u16::from(self.rotation) * 90,
            "mirrored": self.mirrored,
            "x_nm": self.position.x_nm,
            "y_nm": self.position.y_nm,
            "pins": pins,
            "field_layout": self.field_layout,
        })
    }
}
