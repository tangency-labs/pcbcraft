//! One KiCad schematic file (`.kicad_sch`, KiCad 6 to 10), read into a KiCad-shaped model.
//!
//! The reader keeps the file's own terms and frames: sheet points have y growing downward,
//! symbol-library points y growing upward, angles are counterclockwise millidegrees, and
//! lengths are nanometres. It resolves what the format leaves to the reader:
//!
//! - A library symbol that `extends` another draws as its parent does; only its own fields
//!   differ. The drawing is shared with the symbol at the end of the chain.
//! - A placed symbol's reference and unit come from its instance record for this file's own
//!   place (KiCad 7 and later), else its first instance record, else the file's
//!   `symbol_instances` list (KiCad 6), else its `Reference` field.
//!
//! Sheet symbols are read but their files are not: a caller that only accepts self-contained
//! schematics can refuse them by looking at [`Schematic::sheets`].
//!
//! Adapted from CircuitCraft's `crates/import/src/kicad_sch.rs` (MIT OR Apache-2.0); see
//! ATTRIBUTION.md.

use crate::sexp::{Node, Reader};
use crate::{Error, Notes, Point, millidegrees, nm};
use std::collections::BTreeMap;
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// The largest schematic file accepted, in bytes.
pub const MAX_BYTES: usize = 64 << 20;

/// The most items (placed symbols, wires, labels, pins and drawings together) one file may give.
pub const MAX_ITEMS: usize = 1_000_000;

/// The newest file version this reader was written against (KiCad 10.0). Newer files are read
/// as far as they go, with a note.
const NEWEST_KNOWN: f64 = 20_260_306.0;

/// How many `extends` steps are followed before a chain counts as broken.
const MAX_EXTENDS: usize = 16;

/// A schematic file as KiCad wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schematic {
    /// The file format version, a date such as `20231120`.
    pub version: Option<u64>,
    /// The writing program's version, such as `8.0`, which KiCad 8 and later write.
    pub generator_version: Option<String>,
    /// The file's own identity, lowercase.
    pub uuid: Option<String>,
    /// The sheet's paper, when the file names a known size.
    pub paper: Option<Paper>,
    /// Legacy reference and unit records by full symbol instance path.
    pub legacy_instances: BTreeMap<String, (String, Option<u32>)>,
    /// The symbols placed symbols draw with, by the name placed symbols use.
    pub lib_symbols: BTreeMap<String, LibSymbol>,
    /// Placed symbols, in file order.
    pub symbols: Vec<PlacedSymbol>,
    /// Wires, each a run of points.
    pub wires: Vec<Line>,
    /// Buses, each a run of points; carried for callers that refuse or convert them.
    pub buses: Vec<Line>,
    /// Bus entries; carried for callers that refuse or convert them.
    pub bus_entries: Vec<BusEntry>,
    /// Junction dots.
    pub junctions: Vec<Marker>,
    /// No-connect marks.
    pub no_connects: Vec<Marker>,
    /// Local, global and hierarchical labels, in file order.
    pub labels: Vec<Label>,
    /// Sheet symbols, each naming a file this reader does not open.
    pub sheets: Vec<SheetSymbol>,
    /// Free text on the sheet.
    pub texts: Vec<Text>,
    /// Text boxes on the sheet.
    pub text_boxes: Vec<TextBox>,
    /// Drawings on the sheet.
    pub graphics: Vec<Graphic>,
    /// What was left out that doesn't change connections (drawings, text, appearance), and how
    /// often.
    pub notes: Notes,
    /// What was left out that can carry connections: wires, junctions, labels, pins, placed
    /// symbols, sheet symbols and items this reader doesn't know. A caller that must keep every
    /// connection refuses a file with any.
    pub lost: Notes,
}

/// A sheet's paper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paper {
    /// The size's name as the file gives it, such as `A4` or `User`.
    pub name: String,
    /// Width and height as drawn, after `portrait` is applied.
    pub width_nm: i64,
    pub height_nm: i64,
    pub portrait: bool,
}

/// A symbol of the file's `lib_symbols`, with any `extends` resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibSymbol {
    /// The name placed symbols use, such as `Device:R`.
    pub name: String,
    /// Whether the symbol is marked as a power symbol.
    pub power: bool,
    /// Whether a power symbol's net stays on its own sheet (KiCad 10's `(power local)`) instead
    /// of reaching the whole schematic. Always false for a symbol that isn't a power symbol.
    pub power_local: bool,
    /// The symbol's own fields: reference prefix, value, footprint and the rest.
    pub properties: Vec<Property>,
    /// Keywords (`ki_keywords`) and footprint filters (`ki_fp_filters`) the symbol doesn't write
    /// itself, each from the nearest symbol up its `extends` chain that does, shared with that
    /// symbol rather than copied. Empty for a symbol that extends none.
    pub inherited: Vec<Arc<Property>>,
    /// Whether the symbol hides its pins' names.
    pub pin_names_hidden: bool,
    /// Pin-name offset into the body; zero places names beside the leads.
    pub pin_name_offset_nm: i64,
    /// Whether the symbol hides its pins' numbers.
    pub pin_numbers_hidden: bool,
    /// The drawing, by unit and body style. Unit 0 is common to every unit. Symbol frame.
    /// Symbols that `extends` one parent share its drawing rather than copying it: within one
    /// [`Schematic`], [`Arc::ptr_eq`] tells whether two symbols draw with the same one.
    pub units: Arc<Vec<SymbolUnit>>,
    /// Groups of pin numbers the part joins inside itself (KiCad 10's `jumper_pin_groups`): the
    /// symbol's own list and the list of each symbol up its `extends` chain, nearest first,
    /// lists without a group left out. Each list is shared with the symbol that wrote it, so
    /// symbols deriving from one parent copy none of its groups, and within one [`Schematic`]
    /// [`Arc::ptr_eq`] tells whether two symbols carry the same list.
    pub jumper_pin_groups: Vec<Arc<Vec<Vec<String>>>>,
    /// Whether the part joins pins that share a number (KiCad 10's
    /// `duplicate_pin_numbers_are_jumpers`), said by the symbol or any symbol up its chain.
    pub duplicate_pin_numbers_are_jumpers: bool,
    /// Whether the symbol declares a De Morgan alternate body (KiCad 10's
    /// `(body_styles demorgan)`), itself or any symbol up its chain. Its alternate body is drawn
    /// by the units of style 2 in [`Self::units`]. A `body_styles` setting with any other value
    /// isn't read: it is counted in [`Schematic::lost`] by its value.
    pub de_morgan: bool,
}

impl LibSymbol {
    /// The value of the field named `key`: the symbol's own, else one it inherits.
    pub fn property(&self, key: &str) -> Option<&str> {
        property(&self.properties, key).or_else(|| self.inherited.iter().find(|p| p.key == key).map(|p| p.value.as_str()))
    }
}

/// One unit and body style of a library symbol, from a child symbol named `NAME_UNIT_STYLE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolUnit {
    /// 0 for what all units share, else the unit's number from 1.
    pub unit: u32,
    /// 1 for the normal body style, 2 for the alternate (De Morgan) one; 0 is read as drawn in
    /// every style.
    pub style: u32,
    pub name: Option<String>,
    pub graphics: Vec<Graphic>,
    pub texts: Vec<Text>,
    pub pins: Vec<Pin>,
}

/// A pin of a library symbol. Symbol frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub electrical: Electrical,
    /// How the pin is drawn, such as `line`, `inverted` or `clock`.
    pub style: String,
    /// The connection point: the pin's outer end, where wires attach.
    pub at: Point,
    /// The direction from the connection point toward the symbol body.
    pub rotation_mdeg: i32,
    /// The lead's length from the connection point toward the body; 0 draws no lead.
    pub length_nm: i64,
    /// The pin's name; empty when the file writes `~`.
    pub name: String,
    pub number: String,
    pub name_height_nm: i64,
    pub number_height_nm: i64,
    /// Whether the pin is hidden. A hidden pin still connects.
    pub hidden: bool,
    /// The functions a placed part can choose instead of the pin's own name and type, in file
    /// order. Names are distinct: KiCad 10, run as a black box, uses the last of two entries with
    /// one name, and so does this.
    pub alternates: Vec<Alternate>,
}

/// An alternate function of a pin: `(alternate "NAME" type style)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alternate {
    pub name: String,
    pub electrical: Electrical,
    /// How the pin is drawn in this function, as [`Pin::style`].
    pub style: String,
}

/// A pin's electrical type, as the format names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Electrical {
    Input,
    Output,
    Bidirectional,
    TriState,
    Passive,
    Free,
    Unspecified,
    PowerIn,
    PowerOut,
    OpenCollector,
    OpenEmitter,
    NoConnect,
}

/// A placed symbol: one unit of a component, or a power symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedSymbol {
    /// The file's identity for this placement, lowercase.
    pub uuid: Option<String>,
    /// The name of the library symbol it draws with: `lib_name` when the file gives one, else
    /// `lib_id`.
    pub lib_symbol: String,
    /// The library link as written, such as `Device:R`.
    pub lib_id: String,
    /// The symbol's origin on the sheet. Sheet frame.
    pub at: Point,
    /// Counterclockwise turn, in millidegrees from 0 to 359 999.
    pub rotation_mdeg: i32,
    pub mirror: Mirror,
    /// The unit placed, from 1.
    pub unit: u32,
    /// The placement’s own unit before applying any occurrence record.
    pub declared_unit: u32,
    /// The body style shown, from 1 (`body_style` or legacy `convert`); 1, the normal style,
    /// when the file doesn't say. The library symbol need not have that style: KiCad 10.0.8
    /// then gives the part none of the normal style's pins, so a caller that must keep every
    /// connection can't use those pins for a style other than 1 without checking
    /// [`LibSymbol::units`].
    pub body_style: u32,
    /// The resolved reference, such as `R1`; `R?` when unannotated, `?` when the file gives none.
    pub reference: String,
    /// Where [`Self::reference`] and [`Self::unit`] came from.
    pub reference_from: ReferenceSource,
    /// Every instance record for this placed symbol: its own `instances` list (KiCad 7 and
    /// later), then the file's `symbol_instances` entry for it (KiCad 6). Paths are lowercase.
    pub instances: Vec<Instance>,
    /// Every field the placed symbol carries, including `Reference` and `Value`. Sheet frame.
    pub properties: Vec<Property>,
    /// The alternate function chosen for a pin, by pin number, as written: the library symbol
    /// may not declare it, or this placement's unit may not draw the pin. KiCad 10, run as a
    /// black box, then keeps the pin's own function.
    pub alternates: BTreeMap<String, String>,
    /// Whether the part is listed in the bill of materials.
    pub in_bom: bool,
    /// Whether the part belongs on the board.
    pub on_board: bool,
    /// Whether the part is marked do-not-populate.
    pub dnp: bool,
    /// Whether the part is left out of simulation (`exclude_from_sim`; default no).
    pub exclude_from_sim: bool,
    /// Whether the part is listed in position (pick-and-place) files (`in_pos_files`; default
    /// yes).
    pub in_pos_files: bool,
}

impl PlacedSymbol {
    /// The value of the field named `key`.
    pub fn property(&self, key: &str) -> Option<&str> {
        property(&self.properties, key)
    }
}

/// One instance record: a placed symbol's reference and unit at one place in a hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    /// The place: the root file's identity and the sheet symbols' identities down to the
    /// symbol's sheet (KiCad 7 and later), or those identities and the symbol's own (KiCad 6).
    pub path: String,
    pub reference: String,
    pub unit: Option<u32>,
}

/// Which source gave a placed symbol's reference, in the order the reader tries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReferenceSource {
    /// Its instance record for this file's own place (KiCad 7 and later).
    OwnRecord,
    /// Its first instance record, which is for another place or project.
    OtherRecord,
    /// The file's `symbol_instances` list (KiCad 6).
    SymbolInstances,
    /// Its `Reference` field.
    Field,
    /// Nothing: the reference is `?`.
    #[default]
    None,
}

/// How a placed symbol is mirrored, applied after its rotation, about the symbol's own axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mirror {
    #[default]
    None,
    /// Mirrored about the x axis: top and bottom swap.
    X,
    /// Mirrored about the y axis: left and right swap.
    Y,
}

/// A field (property) and how it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub key: String,
    pub value: String,
    /// Where the text is anchored, in the frame of what carries it.
    pub at: Option<Point>,
    /// The text's counterclockwise turn, in millidegrees.
    pub rotation_mdeg: i32,
    /// Whether the text is hidden.
    pub hidden: bool,
    /// The character height.
    pub size_nm: i64,
    pub justify: Justify,
}

/// A text's vertical anchoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VJustify {
    Top,
    #[default]
    Center,
    Bottom,
}

/// A text's horizontal anchoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Justify {
    Left,
    #[default]
    Center,
    Right,
}

/// A wire or bus: a run of points. Sheet frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The file's identity for this item, lowercase.
    pub uuid: Option<String>,
    pub points: Vec<Point>,
}

/// A bus entry: a short diagonal from `at` to `at + size`. Sheet frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusEntry {
    /// The file's identity for this item, lowercase.
    pub uuid: Option<String>,
    pub at: Point,
    pub size: Point,
}

/// A junction or a no-connect marker at a point. Sheet frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// The file's identity for this item, lowercase.
    pub uuid: Option<String>,
    pub at: Point,
}

/// A net label. Sheet frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// The file's identity for this item, lowercase.
    pub uuid: Option<String>,
    pub kind: LabelKind,
    /// Whether object-local fields could shadow project text variables.
    pub has_fields: bool,
    pub name: String,
    /// The connection point.
    pub at: Point,
    /// The text's counterclockwise turn, in millidegrees.
    pub rotation_mdeg: i32,
    /// The shape of a global or hierarchical label, such as `input` or `passive`.
    pub shape: Option<String>,
    /// The character height.
    pub size_nm: i64,
    /// Text alignment, which also selects the side of a hierarchical label.
    pub justify: Justify,
    /// Whether the top of the text sits at the connection line.
    pub justify_top: bool,
}

/// What a label's name reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelKind {
    /// The same name on the same sheet.
    Local,
    /// The same name anywhere in the schematic.
    Global,
    /// A sheet's interface to the sheet above.
    Hierarchical,
}

/// A sheet symbol: a box standing for another file. Sheet frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetSymbol {
    /// The file's identity for this item, lowercase.
    pub uuid: Option<String>,
    pub name: String,
    /// The file it names, with `/` between folders.
    pub file: String,
    pub at: Point,
    pub size: Point,
    pub pins: Vec<SheetPin>,
}

/// A sheet symbol's pin. Sheet frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetPin {
    pub name: String,
    pub shape: Option<String>,
    pub at: Point,
}

/// Text on a sheet or in a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub text: String,
    pub at: Point,
    /// Counterclockwise turn, in millidegrees.
    pub rotation_mdeg: i32,
    /// The character height.
    pub size_nm: i64,
    pub justify: Justify,
    pub vjustify: VJustify,
    /// Whether the text is hidden.
    pub hidden: bool,
}

/// A text box on a sheet: its text, anchored at the box's first corner and turned with it, and
/// the box's size and inner margins, as left, top, right and bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBox {
    pub text: Text,
    pub size: Point,
    pub margins_nm: [i64; 4],
}

/// A drawing on a sheet or in a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graphic {
    pub shape: Shape,
    /// Stroke width; 0 means the default width.
    pub stroke_nm: i64,
    /// How the shape is filled; only closed shapes are filled.
    pub fill: Fill,
    /// The stroke's line style, from `(stroke (type ...))`.
    pub stroke_type: StrokeType,
}

/// A drawing's line style. The format names `default`, `solid`, `dash`, `dot`, `dash_dot` and
/// `dash_dot_dot`; a missing or unknown type reads as [`StrokeType::Default`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StrokeType {
    #[default]
    Default,
    Solid,
    Dash,
    Dot,
    DashDot,
    DashDotDot,
}

/// The geometry of a drawing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    Polyline(Vec<Point>),
    Rectangle {
        start: Point,
        end: Point,
    },
    Circle {
        center: Point,
        radius_nm: i64,
    },
    /// A circular arc through three points.
    Arc {
        start: Point,
        mid: Point,
        end: Point,
    },
    /// A cubic Bézier curve by its four control points.
    Bezier([Point; 4]),
}

/// How a drawing is filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fill {
    #[default]
    None,
    /// Filled with the stroke's colour.
    Outline,
    /// Filled with the body background colour.
    Background,
    /// Filled with a colour of its own.
    Color,
}

/// Read one schematic file. Fails only when the text is not a KiCad schematic, is malformed or
/// is larger than [`MAX_BYTES`] or [`MAX_ITEMS`]; anything else that can't be read is left out
/// and counted, so a successful read can still have lost content:
///
/// - [`Schematic::notes`] counts what doesn't change connections: drawings, text, appearance.
///   It also counts a library symbol left out for a broken `extends` chain and a file newer
///   than the reader knows.
/// - [`Schematic::lost`] counts what can carry a connection, such as a blank label, a wire
///   whose points can't all be read, a pin without a number, or a top-level item,
///   library-symbol setting or symbol-unit item the reader doesn't know.
///
/// `notes` alone doesn't say whether connections were kept. A caller that needs the file's
/// exact connectivity must:
///
/// - refuse a result whose `lost` isn't empty;
/// - refuse a placed symbol whose library symbol isn't in [`Schematic::lib_symbols`];
/// - check each placed symbol's [`PlacedSymbol::body_style`], which the reader only reports,
///   and decide what to do with a declared De Morgan body ([`LibSymbol::de_morgan`]);
/// - decide what to do with [`Schematic::sheets`], buses and a library symbol's jumper
///   settings, which the reader carries without acting on them.
///
/// Settings of a placed symbol that the reader doesn't know are skipped without a count.
pub fn read_schematic(text: &str) -> Result<Schematic, Error> {
    if text.len() > MAX_BYTES {
        return Err(Error::TooLarge(format!("the schematic is larger than {} MiB", MAX_BYTES >> 20)));
    }
    let (mut reader, head) = Reader::open(text)?;
    if head != "kicad_sch" {
        return Err(Error::WrongFormat("a KiCad schematic"));
    }
    let mut state = State::default();
    while let Some(item) = reader.next_item()? {
        state.item(&item)?;
    }
    state.finish()
}

/// A placed symbol's instance records, kept until the file's own identity and KiCad 6's
/// `symbol_instances` are known.
#[derive(Default)]
struct Instances {
    /// `(path, reference, unit)` from the symbol's own `instances` list, in file order.
    records: Vec<(String, String, Option<u32>)>,
}

/// The reader's state across one file.
#[derive(Default)]
struct State {
    schematic: Schematic,
    /// Library symbols as written, by name, until every `extends` can be resolved.
    raw_lib: BTreeMap<String, RawLibSymbol>,
    /// Each placed symbol's instance records, by its index in `schematic.symbols`.
    instances: Vec<Instances>,
    /// KiCad 6's `symbol_instances`: reference and unit by path, lowercase.
    legacy: BTreeMap<String, (String, Option<u32>)>,
    items: usize,
}

/// A library symbol as written, before its `extends` is resolved, with what reading it left out.
pub(crate) struct RawLibSymbol {
    pub(crate) extends: Option<String>,
    power: bool,
    power_local: bool,
    properties: Vec<Property>,
    pin_names_hidden: bool,
    pin_name_offset_nm: i64,
    pin_numbers_hidden: bool,
    units: Arc<Vec<SymbolUnit>>,
    /// The symbol's own jumper pin groups, shared with every symbol that extends it.
    jumper_pin_groups: Arc<Vec<Vec<String>>>,
    duplicate_pin_numbers_are_jumpers: bool,
    /// Whether the symbol itself says `(body_styles demorgan)`.
    de_morgan: bool,
    /// Each of [`INHERITED_FIELDS`] the symbol writes, held once and shared with every symbol
    /// that inherits it, which finds it without searching every field.
    inherited: [Option<Arc<Property>>; INHERITED_FIELDS.len()],
    /// What was left out that doesn't change connections, as [`Schematic::notes`] counts it;
    /// shared with every symbol that extends this one.
    pub(crate) notes: Arc<Notes>,
    /// What was left out that can carry connections, as [`Schematic::lost`] counts it; shared
    /// with every symbol that extends this one.
    pub(crate) lost: Arc<Notes>,
    /// How many items (units, drawings, texts, pins and fields) the symbol holds, for a reader's
    /// item limit.
    pub(crate) items: usize,
}

impl State {
    /// Count `n` more items, failing past [`MAX_ITEMS`].
    fn count(&mut self, n: usize) -> Result<(), Error> {
        self.items = self.items.saturating_add(n);
        if self.items > MAX_ITEMS {
            return Err(Error::TooLarge(format!("the schematic has more than {MAX_ITEMS} items")));
        }
        Ok(())
    }

    /// One top-level item of the file.
    fn item(&mut self, node: &Node) -> Result<(), Error> {
        match node.head().unwrap_or_default() {
            "version" => {
                let version = node.number(0);
                if version.is_some_and(|v| v > NEWEST_KNOWN) {
                    self.schematic.notes.add("file newer than KiCad 10: read as far as it goes");
                }
                self.schematic.version = version.filter(|v| *v >= 0.0 && v.fract() == 0.0 && *v <= u64::MAX as f64).map(|v| v as u64);
            }
            "uuid" => self.schematic.uuid = uuid(node),
            "generator_version" => self.schematic.generator_version = node.text(0).map(str::to_owned),
            "paper" => self.schematic.paper = self.paper(node),
            "lib_symbols" => self.lib_symbols(node)?,
            kind @ ("junction" | "no_connect") => match point(node.child("at"), 0) {
                Some(at) => {
                    self.count(1)?;
                    let marker = Marker { uuid: node.child("uuid").and_then(uuid), at };
                    if kind == "junction" { self.schematic.junctions.push(marker) } else { self.schematic.no_connects.push(marker) }
                }
                None => self.schematic.lost.add(&format!("{} out of range left out", kind.replace('_', "-"))),
            },
            "bus_entry" => match (point(node.child("at"), 0), point(node.child("size"), 0)) {
                (Some(at), Some(size)) => {
                    self.count(1)?;
                    self.schematic.bus_entries.push(BusEntry { uuid: node.child("uuid").and_then(uuid), at, size });
                }
                _ => self.schematic.lost.add("bus entry out of range left out"),
            },
            kind @ ("wire" | "bus") => match points(node) {
                Some(points) if points.len() >= 2 => {
                    self.count(1)?;
                    let line = Line { uuid: node.child("uuid").and_then(uuid), points };
                    if kind == "wire" { self.schematic.wires.push(line) } else { self.schematic.buses.push(line) }
                }
                _ => self.schematic.lost.add(&format!("{kind} without two points, or with a point that can't be read, left out")),
            },
            kind @ ("polyline" | "rectangle" | "circle" | "arc" | "bezier") => match graphic(node, kind) {
                Some(graphic) => {
                    self.count(1)?;
                    self.schematic.graphics.push(graphic);
                }
                None => self.schematic.notes.add("sheet drawing out of range left out"),
            },
            "text" => match text(node, false) {
                Some(text) => {
                    self.count(1)?;
                    self.schematic.texts.push(text);
                }
                None => self.schematic.notes.add("sheet text that is blank or out of range left out"),
            },
            kind @ ("label" | "global_label" | "hierarchical_label") => self.label(node, kind)?,
            "symbol" => self.placed_symbol(node)?,
            "sheet" => self.sheet(node)?,
            "symbol_instances" => self.legacy_instances(node),
            "text_box" => match text_box(node) {
                Some(text_box) => {
                    self.count(1)?;
                    self.schematic.text_boxes.push(text_box);
                }
                None => self.schematic.notes.add("text box that is blank or out of range left out"),
            },
            "image" => self.schematic.notes.add("image left out"),
            "bus_alias" => self.schematic.notes.add("bus alias left out"),
            "netclass_flag" | "directive_label" => self.schematic.notes.add("net class directive left out"),
            "rule_area" => self.schematic.notes.add("rule area left out"),
            "table" => self.schematic.notes.add("table left out"),
            "generator" | "title_block" | "sheet_instances" | "embedded_fonts" | "embedded_files" => {}
            other => self.schematic.lost.add(&format!("{} left out", short(other))),
        }
        Ok(())
    }

    /// The paper of a `paper` entry: a named size, or `User` with its width and height.
    fn paper(&mut self, node: &Node) -> Option<Paper> {
        // Sizes in millimetres, landscape.
        let name = node.text(0)?;
        let size = match name {
            "A5" => Some((210.0, 148.0)),
            "A4" => Some((297.0, 210.0)),
            "A3" => Some((420.0, 297.0)),
            "A2" => Some((594.0, 420.0)),
            "A1" => Some((841.0, 594.0)),
            "A0" => Some((1189.0, 841.0)),
            "A" | "USLetter" => Some((279.4, 215.9)),
            "B" | "USLedger" => Some((431.8, 279.4)),
            "USLegal" => Some((355.6, 215.9)),
            "C" => Some((558.8, 431.8)),
            "D" => Some((863.6, 558.8)),
            "E" => Some((1117.6, 863.6)),
            "User" => node.number(1).zip(node.number(2)),
            _ => None,
        };
        let portrait = node.flag("portrait");
        let size = size.and_then(|(w, h)| Some((positive(w)?, positive(h)?)));
        let Some((w, h)) = size else {
            self.schematic.notes.add("paper size not known left out");
            return None;
        };
        let (width_nm, height_nm) = if portrait { (h, w) } else { (w, h) };
        Some(Paper { name: name.to_owned(), width_nm, height_nm, portrait })
    }

    /// File the symbols of a `lib_symbols` list under their names; the first of a name counts.
    fn lib_symbols(&mut self, node: &Node) -> Result<(), Error> {
        for symbol in node.all("symbol") {
            let Some(name) = symbol.text(0) else {
                self.schematic.lost.add("library symbol without a name left out");
                continue;
            };
            if self.raw_lib.contains_key(name) {
                self.schematic.lost.add("library symbol named twice: the first kept");
                continue;
            }
            let raw = raw_lib_symbol(symbol);
            self.count(raw.items)?;
            self.schematic.notes.merge(&raw.notes);
            self.schematic.lost.merge(&raw.lost);
            self.raw_lib.insert(name.to_owned(), raw);
        }
        Ok(())
    }

    /// A net label, global label or hierarchical label; blank or out-of-range ones are noted.
    fn label(&mut self, node: &Node, kind: &str) -> Result<(), Error> {
        let name = node.text(0).unwrap_or_default();
        let at = node.child("at");
        let (Some(position), false) = (point(at, 0), name.trim().is_empty()) else {
            self.schematic.lost.add("label that is blank or out of range left out");
            return Ok(());
        };
        self.count(1)?;
        self.schematic.labels.push(Label {
            uuid: node.child("uuid").and_then(uuid),
            kind: match kind {
                "global_label" => LabelKind::Global,
                "hierarchical_label" => LabelKind::Hierarchical,
                _ => LabelKind::Local,
            },
            has_fields: node.child("property").is_some(),
            name: name.to_owned(),
            at: position,
            rotation_mdeg: millidegrees(at.and_then(|a| a.number(2)).unwrap_or(0.0)),
            shape: node.child("shape").and_then(|s| s.text(0)).map(str::to_owned),
            size_nm: text_size(node),
            justify: justify(node),
            justify_top: node.child("effects").and_then(|e| e.child("justify")).is_some_and(|j| j.flag("top")),
        });
        Ok(())
    }

    /// A placed symbol. Its reference and unit are settled in [`State::finish`]. One without a
    /// library symbol, out of range, or with anything but one positive integer body-style
    /// selector when specified is left out and counted in [`Schematic::lost`].
    fn placed_symbol(&mut self, node: &Node) -> Result<(), Error> {
        let lib_id = node.child("lib_id").and_then(|n| n.text(0)).unwrap_or_default();
        let lib_symbol = node.child("lib_name").and_then(|n| n.text(0)).unwrap_or(lib_id);
        let at = node.child("at");
        let (Some(position), false) = (point(at, 0), lib_symbol.is_empty()) else {
            self.schematic.lost.add("placed symbol without a library symbol or out of range left out");
            return Ok(());
        };
        // Which body style is shown decides which pins the symbol has.
        let mut styles = node.all("body_style").chain(node.all("convert"));
        let body_style = match styles.next() {
            None => 1,
            Some(style) => match style
                .number(0)
                .filter(|s| style.args().len() == 1 && *s >= 1.0 && s.fract() == 0.0 && *s <= f64::from(u32::MAX) && styles.next().is_none())
            {
                Some(style) => style as u32,
                None => {
                    self.schematic.lost.add("placed symbol whose body style can't be read left out");
                    return Ok(());
                }
            },
        };
        let records = node
            .child("instances")
            .into_iter()
            .flat_map(|i| i.all("project"))
            .flat_map(|p| p.all("path"))
            .filter_map(|r| Some((r.text(0)?.to_ascii_lowercase(), r.child("reference")?.text(0)?.to_owned(), unit_of(r))))
            .collect::<Vec<_>>();
        let properties = properties(node);
        let alternates: BTreeMap<String, String> =
            node.all("pin").filter_map(|pin| Some((pin.text(0)?.to_owned(), pin.child("alternate")?.text(0)?.to_owned()))).collect();
        self.count(properties.len().saturating_add(records.len()).saturating_add(alternates.len()).saturating_add(1))?;
        let says = |key: &str, default: bool| match node.child(key).and_then(|n| n.text(0)) {
            Some("yes") => true,
            Some("no") => false,
            _ => default,
        };
        self.schematic.symbols.push(PlacedSymbol {
            uuid: node.child("uuid").and_then(uuid),
            lib_symbol: lib_symbol.to_owned(),
            lib_id: lib_id.to_owned(),
            at: position,
            rotation_mdeg: millidegrees(at.and_then(|a| a.number(2)).unwrap_or(0.0)),
            mirror: match node.child("mirror").and_then(|m| m.text(0)) {
                Some("x") => Mirror::X,
                Some("y") => Mirror::Y,
                _ => Mirror::None,
            },
            // Settled in `finish`; the symbol's own `(unit N)` until then.
            unit: unit_of(node).unwrap_or(1),
            declared_unit: unit_of(node).unwrap_or(1),
            body_style,
            reference: String::new(),
            reference_from: ReferenceSource::None,
            instances: Vec::new(),
            properties,
            alternates,
            in_bom: says("in_bom", true),
            on_board: says("on_board", true),
            dnp: says("dnp", false),
            exclude_from_sim: says("exclude_from_sim", false),
            in_pos_files: says("in_pos_files", true),
        });
        self.instances.push(Instances { records });
        Ok(())
    }

    /// A sheet symbol, read but not followed.
    fn sheet(&mut self, node: &Node) -> Result<(), Error> {
        let fields = properties(node);
        let field = |keys: [&str; 2]| keys.iter().find_map(|k| property(&fields, k)).unwrap_or_default().to_owned();
        let (Some(at), Some(size)) = (point(node.child("at"), 0), point(node.child("size"), 0)) else {
            self.schematic.lost.add("sheet symbol out of range left out");
            return Ok(());
        };
        let mut pins = Vec::new();
        for pin in node.all("pin") {
            match (pin.text(0), point(pin.child("at"), 0)) {
                (Some(name), Some(at)) if !name.trim().is_empty() => {
                    pins.push(SheetPin { name: name.to_owned(), shape: pin.text(1).map(str::to_owned), at })
                }
                _ => self.schematic.lost.add("sheet pin that is blank or out of range left out"),
            }
        }
        self.count(pins.len().saturating_add(1))?;
        self.schematic.sheets.push(SheetSymbol {
            uuid: node.child("uuid").and_then(uuid),
            name: field(["Sheetname", "Sheet name"]),
            file: file_name(&field(["Sheetfile", "Sheet file"])),
            at,
            size,
            pins,
        });
        Ok(())
    }

    /// KiCad 6's `symbol_instances`: each placed symbol's reference and unit by its path.
    fn legacy_instances(&mut self, node: &Node) {
        for record in node.all("path") {
            let (Some(path), Some(reference)) = (record.text(0), record.child("reference").and_then(|r| r.text(0))) else {
                continue;
            };
            if self.legacy.len() >= MAX_ITEMS {
                break;
            }
            self.legacy.entry(path.to_ascii_lowercase()).or_insert_with(|| (reference.to_owned(), unit_of(record)));
        }
    }

    /// Resolve every library symbol's `extends` and every placed symbol's reference and unit.
    fn finish(mut self) -> Result<Schematic, Error> {
        for name in self.raw_lib.keys() {
            match chain(name, &self.raw_lib) {
                Ok(chain) => {
                    self.schematic.lib_symbols.insert(name.clone(), resolve(name, &chain));
                }
                Err(_) => self.schematic.notes.add("library symbol whose `extends` chain is broken left out"),
            }
        }
        // A file's own place in the hierarchy is its identity; KiCad 6 keys a top-level symbol
        // by its own identity alone.
        let path = self.schematic.uuid.as_ref().map(|id| format!("/{id}"));
        for (symbol, instances) in self.schematic.symbols.iter_mut().zip(&self.instances) {
            symbol.instances = instances
                .records
                .iter()
                .map(|(path, reference, unit)| Instance { path: path.clone(), reference: reference.clone(), unit: *unit })
                .collect();
            let legacy_path = symbol.uuid.as_ref().map(|id| format!("/{id}"));
            if let Some((path, (reference, unit))) = legacy_path.as_ref().and_then(|p| self.legacy.get(p).map(|record| (p, record))) {
                symbol.instances.push(Instance { path: path.clone(), reference: reference.clone(), unit: *unit });
            }
            let own = path.as_ref().and_then(|path| instances.records.iter().find(|(p, _, _)| p == path));
            let record = |(_, reference, unit): &(String, String, Option<u32>)| (reference.clone(), *unit);
            let (reference, unit, from) = if let Some(found) = own {
                let (reference, unit) = record(found);
                (reference, unit, ReferenceSource::OwnRecord)
            } else if let Some(found) = instances.records.first() {
                let (reference, unit) = record(found);
                (reference, unit, ReferenceSource::OtherRecord)
            } else if let Some((reference, unit)) = legacy_path.as_ref().and_then(|p| self.legacy.get(p)) {
                (reference.clone(), *unit, ReferenceSource::SymbolInstances)
            } else if let Some(reference) = symbol.property("Reference") {
                (reference.to_owned(), None, ReferenceSource::Field)
            } else {
                (String::new(), None, ReferenceSource::None)
            };
            let blank = reference.trim().is_empty();
            symbol.reference = if blank { "?".to_owned() } else { reference };
            symbol.reference_from = if blank { ReferenceSource::None } else { from };
            if let Some(unit) = unit {
                symbol.unit = unit;
            }
        }
        self.schematic.legacy_instances = self.legacy;
        Ok(self.schematic)
    }
}

/// A library symbol as written: its fields and flags, and its units by `NAME_UNIT_STYLE`.
/// A setting or unit item this reader doesn't know, a list without a name, or a pin outside
/// a unit is counted in its `lost`, since it could change which pins connect; drawings outside
/// a unit are counted in its `notes`. A caller adds both to its own counts and checks `items`
/// against its item limit.
pub(crate) fn raw_lib_symbol(node: &Node) -> RawLibSymbol {
    let mut notes = Notes::default();
    let mut lost = Notes::default();
    let mut items: usize = 0;
    for part in node.args() {
        match part.head() {
            // Read below, or settings that only show, list or export the part.
            Some(
                "symbol"
                | "property"
                | "extends"
                | "power"
                | "pin_names"
                | "pin_numbers"
                | "in_bom"
                | "on_board"
                | "exclude_from_sim"
                | "in_pos_files"
                | "dnp"
                | "jumper_pin_groups"
                | "duplicate_pin_numbers_are_jumpers"
                | "embedded_fonts"
                | "embedded_files",
            ) => {}
            Some("polyline" | "rectangle" | "circle" | "arc" | "bezier" | "text" | "text_box") => notes.add("symbol drawing outside a unit left out"),
            Some("pin") => lost.add("pin outside a unit left out"),
            // A De Morgan alternate body is read; any other list of body styles could give a
            // placed part other pins, so it is named by its value.
            Some("body_styles") if is_de_morgan(part) => {}
            Some("body_styles") => {
                let value: Vec<&str> = part.args().iter().map(|arg| arg.word().unwrap_or("(…)")).collect();
                let value = if value.is_empty() { "body_styles".to_owned() } else { format!("body_styles {}", value.join(" ")) };
                lost.add(&format!("library symbol setting `{}` left out", short(&value)));
            }
            Some(other) => lost.add(&format!("library symbol setting `{}` left out", short(other))),
            // The name and bare words such as `power`.
            None if part.word().is_some() => {}
            None => lost.add("library symbol item without a name left out"),
        }
    }
    let mut units = Vec::new();
    for unit in node.all("symbol") {
        let Some((number, style)) = unit.text(0).and_then(unit_and_style) else {
            lost.add("symbol unit whose name gives no unit left out");
            continue;
        };
        let mut out = SymbolUnit {
            unit: number,
            style,
            name: unit.child("unit_name").and_then(|n| n.text(0)).map(str::to_owned),
            graphics: Vec::new(),
            texts: Vec::new(),
            pins: Vec::new(),
        };
        for part in unit.args() {
            if part.word().is_some() {
                // The unit's name.
                continue;
            }
            match part.head().unwrap_or_default() {
                kind @ ("polyline" | "rectangle" | "circle" | "arc" | "bezier") => match graphic(part, kind) {
                    Some(g) => out.graphics.push(g),
                    None => notes.add("symbol drawing out of range left out"),
                },
                "text" => match text(part, true) {
                    Some(t) => out.texts.push(t),
                    None => notes.add("symbol text that is blank or out of range left out"),
                },
                "pin" => match pin(part, &mut notes) {
                    Some(p) => out.pins.push(p),
                    None => lost.add("pin without a number or out of range left out"),
                },
                "text_box" => notes.add("text box left out"),
                "unit_name" => {}
                "" => lost.add("symbol unit item without a name left out"),
                // An item this reader doesn't know could carry a connection.
                other => lost.add(&format!("symbol unit item `{}` left out", short(other))),
            }
        }
        let alternates: usize = out.pins.iter().map(|pin| pin.alternates.len()).sum();
        items = items.saturating_add(out.graphics.len()).saturating_add(out.texts.len()).saturating_add(out.pins.len()).saturating_add(1);
        items = items.saturating_add(alternates);
        units.push(out);
    }
    let properties = properties(node);
    items = items.saturating_add(properties.len());
    let inherited = INHERITED_FIELDS.map(|key| properties.iter().find(|p| p.key == key).cloned().map(Arc::new));
    let power = node.child("power");
    // Every list counts, should a symbol carry more than one.
    let jumper_pin_groups: Vec<Vec<String>> = node
        .all("jumper_pin_groups")
        .flat_map(|groups| groups.args())
        .map(|group| group.head().into_iter().chain(group.args().iter().filter_map(Node::word)).map(str::to_owned).collect::<Vec<_>>())
        .filter(|group| !group.is_empty())
        .collect();
    RawLibSymbol {
        extends: node.child("extends").and_then(|e| e.text(0)).map(str::to_owned),
        power: power.is_some() || node.flag("power"),
        power_local: power.is_some_and(|p| p.flag("local")),
        properties,
        pin_names_hidden: node.child("pin_names").is_some_and(hidden),
        pin_name_offset_nm: node
            .child("pin_names")
            .and_then(|names| names.child("offset"))
            .and_then(|offset| offset.number(0))
            .and_then(nm)
            .unwrap_or(508_000),
        pin_numbers_hidden: node.child("pin_numbers").is_some_and(hidden),
        units: Arc::new(units),
        jumper_pin_groups: Arc::new(jumper_pin_groups),
        duplicate_pin_numbers_are_jumpers: node.all("duplicate_pin_numbers_are_jumpers").any(|n| n.text(0) == Some("yes")),
        de_morgan: node.all("body_styles").any(is_de_morgan),
        inherited,
        notes: Arc::new(notes),
        lost: Arc::new(lost),
        items,
    }
}

/// A pin's or an alternate function's electrical type by its name in the file; an unknown one is
/// read as unspecified, with a note.
fn electrical(name: &str, notes: &mut Notes) -> Electrical {
    match name {
        "input" => Electrical::Input,
        "output" => Electrical::Output,
        "bidirectional" => Electrical::Bidirectional,
        "tri_state" => Electrical::TriState,
        "passive" => Electrical::Passive,
        "free" => Electrical::Free,
        "unspecified" => Electrical::Unspecified,
        "power_in" => Electrical::PowerIn,
        "power_out" => Electrical::PowerOut,
        "open_collector" => Electrical::OpenCollector,
        "open_emitter" => Electrical::OpenEmitter,
        "no_connect" => Electrical::NoConnect,
        _ => {
            notes.add("pin of an unknown electrical type read as unspecified");
            Electrical::Unspecified
        }
    }
}

/// The alternate functions a pin declares, one per name; a later entry replaces an earlier one of
/// the same name. An entry without a name or type is left out with a note.
fn alternates(node: &Node, notes: &mut Notes) -> Vec<Alternate> {
    let mut found: Vec<Alternate> = Vec::new();
    let mut by_name: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in node.all("alternate") {
        let (Some(name), Some(kind)) = (entry.text(0).filter(|name| !name.is_empty()), entry.text(1)) else {
            notes.add("alternate pin function without a name or type left out");
            continue;
        };
        let alternate = Alternate { name: name.to_owned(), electrical: electrical(kind, notes), style: entry.text(2).unwrap_or("line").to_owned() };
        match by_name.get(name).and_then(|&index| found.get_mut(index)) {
            Some(earlier) => *earlier = alternate,
            None => {
                by_name.insert(name, found.len());
                found.push(alternate);
            }
        }
    }
    found
}

/// A pin of a symbol unit; `None` without a number or a position in range.
fn pin(node: &Node, notes: &mut Notes) -> Option<Pin> {
    let electrical = electrical(node.text(0)?, notes);
    let at = node.child("at")?;
    let number = node.child("number").and_then(|n| n.text(0))?;
    if number.trim().is_empty() {
        return None;
    }
    Some(Pin {
        electrical,
        style: node.text(1).unwrap_or("line").to_owned(),
        at: xy(at, 0)?,
        rotation_mdeg: millidegrees(at.number(2).unwrap_or(0.0)),
        length_nm: nm(node.child("length").and_then(|l| l.number(0)).unwrap_or(0.0)).filter(|l| *l >= 0)?,
        name: node.child("name").and_then(|n| n.text(0)).map(|n| if n == "~" { String::new() } else { n.to_owned() }).unwrap_or_default(),
        number: number.to_owned(),
        name_height_nm: node.child("name").map_or(1_270_000, text_size),
        number_height_nm: node.child("number").map_or(1_270_000, text_size),
        hidden: hidden(node),
        alternates: alternates(node, notes),
    })
}

/// Fields a symbol that `extends` another takes from the nearest symbol up its chain that writes
/// them, when it doesn't write them itself. KiCad 10, run as a black box, writes a derived
/// symbol's keywords and footprint filters as its parent's when it saves the library, and leaves
/// its other fields as the derived symbol writes them, a field it doesn't write being empty.
const INHERITED_FIELDS: [&str; 2] = ["ki_keywords", "ki_fp_filters"];

/// Why an `extends` chain can't be followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BrokenChain {
    /// A symbol on the chain extends one that isn't there; names the missing parent.
    Missing(String),
    /// The chain loops, or is longer than [`MAX_EXTENDS`].
    TooLong,
}

/// A library symbol as written and the symbols up its `extends` chain.
pub(crate) struct Chain<'r> {
    /// The symbol itself.
    pub(crate) own: &'r RawLibSymbol,
    /// Each symbol up its chain by the name it is filed under, nearest first, ending with the
    /// one that draws them all; empty for a symbol that extends none.
    pub(crate) up: Vec<(&'r str, &'r RawLibSymbol)>,
}

/// The symbol named `name` with its `extends` chain. A parent is named by its full name, or by its
/// entry name within the same library (`Lib:Parent` for a symbol named `Lib:Child`). Fails when
/// `name` or a parent is missing, or when the chain loops or takes more than [`MAX_EXTENDS`] steps.
pub(crate) fn chain<'r>(name: &str, raw: &'r BTreeMap<String, RawLibSymbol>) -> Result<Chain<'r>, BrokenChain> {
    let own = raw.get(name).ok_or_else(|| BrokenChain::Missing(name.to_owned()))?;
    let (up, end) = walk(name, |key| raw.get_key_value(key).map(|(key, raw)| (key.as_str(), raw.extends.as_deref())));
    end?;
    Ok(Chain { own, up: up.into_iter().filter_map(|key| raw.get_key_value(key)).map(|(key, raw)| (key.as_str(), raw)).collect() })
}

/// The names up the `extends` chain of the symbol named `name`, nearest first, as they are
/// filed, and how the chain ends: at a symbol that extends none, or broken as [`chain`] says.
/// A broken chain gives the names up to where it breaks, so a caller holding only those
/// symbols reaches the same verdict. `lookup` gives a symbol's filed name and the name it
/// extends, as written; `name` itself must be filed.
///
/// [`chain`] and a library index walk the same way, so both read a parent the same way: by its
/// full name, or by its entry name within the same library (`Lib:Parent` for `Lib:Child`).
pub(crate) fn walk<'r>(name: &str, lookup: impl Fn(&str) -> Option<(&'r str, Option<&'r str>)>) -> (Vec<&'r str>, Result<(), BrokenChain>) {
    let library = name.rsplit_once(':').map(|(library, _)| library);
    let mut up = Vec::new();
    let Some((_, mut extends)) = lookup(name) else {
        return (up, Err(BrokenChain::Missing(name.to_owned())));
    };
    while let Some(parent) = extends {
        if up.len() >= MAX_EXTENDS {
            return (up, Err(BrokenChain::TooLong));
        }
        let full = library.map(|library| format!("{library}:{parent}"));
        let Some((key, next)) = lookup(parent).or_else(|| full.and_then(|full| lookup(&full))) else {
            return (up, Err(BrokenChain::Missing(parent.to_owned())));
        };
        up.push(key);
        extends = next;
    }
    (up, Ok(()))
}

/// A library symbol from its [`chain`]: the drawing from the end of the chain, its own fields,
/// and [`INHERITED_FIELDS`] it doesn't write from the nearest symbol up the chain that does.
/// Jumper settings are gathered from every symbol on the chain: its jumper pin groups are all of
/// theirs, and it joins duplicate pin numbers when any of them says so. Likewise it has a De
/// Morgan alternate body when any of them declares one. Symbols extending one parent share its
/// drawing and its jumper pin groups, so however many there are, each is held once: a derived
/// symbol costs one pointer per symbol on its chain. A power symbol's scope is its own when it
/// says `power` itself, else that of the symbol it draws with.
pub(crate) fn resolve(name: &str, chain: &Chain<'_>) -> LibSymbol {
    let own = chain.own;
    let drawn = chain.up.last().map_or(own, |(_, up)| *up);
    let every = || std::iter::once(own).chain(chain.up.iter().map(|(_, up)| *up));
    // Inherited fields are shared, so a large one costs a pointer per symbol extending it.
    let inherited = own
        .inherited
        .iter()
        .enumerate()
        .filter(|(_, written)| written.is_none())
        .filter_map(|(field, _)| chain.up.iter().find_map(|(_, up)| up.inherited.get(field)?.clone()))
        .collect();
    let power = own.power || drawn.power;
    LibSymbol {
        name: name.to_owned(),
        power,
        // The symbol's own word counts; one that doesn't say takes its drawing's.
        power_local: power && if own.power { own.power_local } else { drawn.power_local },
        properties: own.properties.clone(),
        inherited,
        pin_names_hidden: drawn.pin_names_hidden,
        pin_name_offset_nm: drawn.pin_name_offset_nm,
        pin_numbers_hidden: drawn.pin_numbers_hidden,
        units: Arc::clone(&drawn.units),
        // Pins joined inside the part anywhere up the chain stay joined.
        jumper_pin_groups: every().filter(|up| !up.jumper_pin_groups.is_empty()).map(|up| Arc::clone(&up.jumper_pin_groups)).collect(),
        duplicate_pin_numbers_are_jumpers: every().any(|up| up.duplicate_pin_numbers_are_jumpers),
        de_morgan: every().any(|up| up.de_morgan),
    }
}

/// The value of the field named `key` among `properties`.
fn property<'p>(properties: &'p [Property], key: &str) -> Option<&'p str> {
    properties.iter().find(|p| p.key == key).map(|p| p.value.as_str())
}

/// The fields of a node, in file order, with positions in the node's own frame.
fn properties(node: &Node) -> Vec<Property> {
    node.all("property")
        .filter_map(|p| {
            let at = p.child("at");
            Some(Property {
                key: p.text(0)?.to_owned(),
                value: p.text(1)?.to_owned(),
                at: at.and_then(|a| xy(a, 0)),
                rotation_mdeg: millidegrees(at.and_then(|a| a.number(2)).unwrap_or(0.0)),
                hidden: hidden(p),
                size_nm: text_size(p),
                justify: justify(p),
            })
        })
        .collect()
}

/// A unit's identity from its child symbol's name, `NAME_UNIT_STYLE`.
fn unit_and_style(name: &str) -> Option<(u32, u32)> {
    let mut parts = name.rsplitn(3, '_');
    let style = parts.next()?.parse().ok()?;
    let unit = parts.next()?.parse().ok()?;
    parts.next()?;
    Some((unit, style))
}

/// The unit a node's `(unit N)` names, if it is a whole number from 1.
fn unit_of(node: &Node) -> Option<u32> {
    node.child("unit").and_then(|u| u.number(0)).filter(|u| *u >= 1.0 && u.fract() == 0.0 && *u <= f64::from(u32::MAX)).map(|u| u as u32)
}

/// A node's `uuid`, lowercase, when it is written as one; `None` otherwise.
fn uuid(node: &Node) -> Option<String> {
    let text = node.text(0)?;
    let well_formed =
        text.len() == 36 && text.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() });
    well_formed.then(|| text.to_ascii_lowercase())
}

/// A file name as a sheet symbol gives it, with `/` between folders and no leading `./`.
fn file_name(name: &str) -> String {
    let name = name.replace('\\', "/");
    let mut rest = name.as_str();
    while let Some(r) = rest.strip_prefix("./") {
        rest = r;
    }
    rest.to_owned()
}

/// Whether a `body_styles` setting declares exactly a De Morgan alternate body:
/// `(body_styles demorgan)`, the bare keyword with nothing else in the list. A quoted
/// `"demorgan"` is a string, not the keyword, and does not count.
fn is_de_morgan(node: &Node) -> bool {
    matches!(node.args(), [Node::Atom(only)] if only == "demorgan")
}

/// At most the first 40 characters of a token, to name it in a note.
fn short(token: &str) -> String {
    token.chars().take(40).collect()
}

/// Whether a node, or the effects inside it, says hide: the bare word, or `(hide yes)`.
fn hidden(node: &Node) -> bool {
    let says = |n: &Node| n.flag("hide") || n.child("hide").is_some_and(|h| h.text(0) != Some("no"));
    says(node) || node.child("effects").is_some_and(says)
}

/// The two numbers from the `i`-th argument of `node` on, as a point in the node's own frame.
fn xy(node: &Node, i: usize) -> Option<Point> {
    Some(Point { x_nm: nm(node.number(i)?)?, y_nm: nm(node.number(i + 1)?)? })
}

/// [`xy`] of an optional node.
fn point(node: Option<&Node>, i: usize) -> Option<Point> {
    xy(node?, i)
}

/// A length in millimetres that must be positive.
fn positive(mm: f64) -> Option<i64> {
    nm(mm).filter(|n| *n > 0)
}

/// The points of a `pts` list; `None` when any is out of range or the list holds anything but
/// `xy` points, so that an entry this reader doesn't know can't shorten a wire.
fn points(node: &Node) -> Option<Vec<Point>> {
    node.child("pts")?.args().iter().map(|p| if p.head() == Some("xy") { xy(p, 0) } else { None }).collect()
}

/// The character height a text's effects give, or the usual 1.27 mm.
fn text_size(node: &Node) -> i64 {
    node.child("effects")
        .and_then(|e| e.child("font"))
        .and_then(|f| f.child("size"))
        .and_then(|s| s.number(0))
        .and_then(positive)
        .unwrap_or(1_270_000)
}

/// How a text's effects anchor it from side to side.
fn justify(node: &Node) -> Justify {
    match node.child("effects").and_then(|e| e.child("justify")) {
        Some(j) if j.flag("left") => Justify::Left,
        Some(j) if j.flag("right") => Justify::Right,
        _ => Justify::Center,
    }
}

fn vjustify(node: &Node) -> VJustify {
    match node.child("effects").and_then(|e| e.child("justify")) {
        Some(j) if j.flag("top") => VJustify::Top,
        Some(j) if j.flag("bottom") => VJustify::Bottom,
        _ => VJustify::Center,
    }
}

/// A drawing; `None` when a point or size is missing or out of range, or its point list holds
/// anything but points.
fn graphic(node: &Node, kind: &str) -> Option<Graphic> {
    let at = |name: &str| node.child(name).and_then(|n| xy(n, 0));
    let shape = match kind {
        "polyline" => Shape::Polyline(points(node).filter(|p| p.len() >= 2)?),
        "bezier" => Shape::Bezier(<[Point; 4]>::try_from(points(node)?).ok()?),
        "rectangle" => Shape::Rectangle { start: at("start")?, end: at("end")? },
        "circle" => Shape::Circle { center: at("center")?, radius_nm: positive(node.child("radius")?.number(0)?)? },
        "arc" => Shape::Arc { start: at("start")?, mid: at("mid")?, end: at("end")? },
        _ => return None,
    };
    let stroke_nm = nm(node.child("stroke").and_then(|s| s.child("width")).and_then(|w| w.number(0)).unwrap_or(0.0)).filter(|w| *w >= 0)?;
    let fill = match node.child("fill").and_then(|f| f.child("type")).and_then(|t| t.text(0)) {
        Some("outline") => Fill::Outline,
        Some("background") => Fill::Background,
        Some("color") => Fill::Color,
        _ => Fill::None,
    };
    let stroke_type = match node.child("stroke").and_then(|s| s.child("type")).and_then(|t| t.text(0)) {
        Some("solid") => StrokeType::Solid,
        Some("dash") => StrokeType::Dash,
        Some("dot") => StrokeType::Dot,
        Some("dash_dot") => StrokeType::DashDot,
        Some("dash_dot_dot") => StrokeType::DashDotDot,
        _ => StrokeType::Default,
    };
    Some(Graphic { shape, stroke_nm, fill, stroke_type })
}

/// Text on a sheet or in a symbol; `None` when blank or out of range.
///
/// A symbol text's angle is in tenths of a degree and a sheet text's in degrees, as the
/// published format says ("Symbol `text` ANGLEs are stored in tenth's of a degree. All other
/// ANGLEs are stored in degrees.").
fn text(node: &Node, in_symbol: bool) -> Option<Text> {
    text_at(node, node.child("at")?, in_symbol)
}

/// [`text`] anchored at `at`, a node holding the anchor and an optional angle.
fn text_at(node: &Node, at: &Node, in_symbol: bool) -> Option<Text> {
    let words = node.text(0)?;
    if words.trim().is_empty() {
        return None;
    }
    let raw = at.number(2).unwrap_or(0.0);
    let degrees = if in_symbol { raw / 10.0 } else { raw };
    Some(Text {
        text: words.to_owned(),
        at: xy(at, 0)?,
        rotation_mdeg: millidegrees(degrees),
        size_nm: text_size(node),
        justify: justify(node),
        vjustify: vjustify(node),
        hidden: hidden(node),
    })
}

/// A text box; `None` when it is blank or its corner, size or margins can't be read.
fn text_box(node: &Node) -> Option<TextBox> {
    let (text, size) = match node.child("at") {
        Some(at) => (text_at(node, at, false)?, xy(node.child("size")?, 0)?),
        // The legacy corner form, as in version 20231120: KiCad 10.0.6 upgrades
        // `(start x1 y1) (end x2 y2)` to `(at x1 y1 0) (size x2-x1 y2-y1)`, signed.
        None => {
            let (text, end) = (text_at(node, node.child("start")?, false)?, xy(node.child("end")?, 0)?);
            let size = Point { x_nm: end.x_nm - text.at.x_nm, y_nm: end.y_nm - text.at.y_nm };
            (text, size)
        }
    };
    let margins_nm = match node.child("margins") {
        Some(margins) => [nm(margins.number(0)?)?, nm(margins.number(1)?)?, nm(margins.number(2)?)?, nm(margins.number(3)?)?],
        // KiCad's default margin: half the border's stroke width as written (negative for no
        // border) plus three quarters of the letter height (KiCad 10.0.6, measured as a black box).
        None => {
            let stroke = nm(node.child("stroke").and_then(|s| s.child("width")).and_then(|w| w.number(0)).unwrap_or(0.0))?;
            [stroke / 2 + text.size_nm * 3 / 4; 4]
        }
    };
    Some(TextBox { text, size, margins_nm })
}
