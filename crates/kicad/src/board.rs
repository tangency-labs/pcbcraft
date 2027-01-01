//! Read placement, pad and routed copper records embedded in a KiCad board.

use crate::{
    Error, Notes, Point, millidegrees, nm,
    sexp::{Node, Reader},
};
use std::collections::BTreeMap;

pub mod assets;
pub mod custom;
pub mod dimension;
pub mod machining;
mod outline;
mod process;
mod routing;
mod silkscreen;
pub use silkscreen::{SilkPolygon, SilkShape, SilkText};
mod stackup;
mod zones;
pub use outline::Edge;
pub use process::{PadProcess, ProcessClearances};
pub use routing::{Route, RouteGeometry};
pub use stackup::{StackLayer, Stackup};
pub use zones::{CachedFill, PourKeepout, Zone, ZoneConnection, ZoneHatch};

/// Maximum UTF-8 board source size, also used to bound file reads before parsing.
pub const MAX_BYTES: usize = 96 << 20;
const MAX_FOOTPRINTS: usize = 4096;
const MAX_PADS_PER_FOOTPRINT: usize = 4096;
const MAX_PADS: usize = 65_536;

/// Source format version, placed footprints and routed copper in file order.
#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    pub version: u32,
    /// Canonical copper layer names in physical order when a layer table is present.
    pub copper_layers: Vec<String>,
    /// Optional display names for canonical user layers.
    pub user_layer_names: BTreeMap<String, String>,
    /// Legacy board net codes and their written names.
    pub net_names: BTreeMap<u32, String>,
    pub footprints: Vec<Footprint>,
    pub routes: Vec<Route>,
    pub edges: Vec<Edge>,
    pub stackup: Stackup,
    /// Default mask and paste settings from board setup.
    pub process_clearances: ProcessClearances,
    pub silk_polygons: Vec<SilkPolygon>,
    /// Lines, arcs, rectangles and circles drawn on the board's silkscreen, in file order.
    pub silk_shapes: Vec<SilkShape>,
    pub silk_text: Vec<SilkText>,
    pub zones: Vec<Zone>,
    pub pour_keepouts: Vec<PourKeepout>,
    /// Includes zone records the reader could not represent.
    pub zone_record_count: usize,
    pub notes: Notes,
    /// Footprint, routing and Edge.Cuts records with missing or invalid fields, each addressed
    /// by its record, in file order. Reading goes on past them, so one attempt names them all;
    /// an importer refuses a board that has any. A footprint record holding only drawings and
    /// text ([`is_copper_or_opening_layer`] names none of its layers) goes to
    /// [`Board::left_out_footprints`] instead.
    pub refused: Vec<String>,
    /// Footprints with a refused pad record. The surviving pads are available for diagnostics
    /// only. These footprints must never be placed.
    pub incomplete_footprints: Vec<Footprint>,
    /// How many of [`Board::refused`] are routing records. When it equals the records read,
    /// [`Board::routes`] is empty though the board has routing.
    pub refused_routes: usize,
    /// Unreadable footprint records holding only drawings and text, in file order. The reader
    /// can't tell whether a schematic part owns one, so the importer decides: it refuses one a
    /// schematic part claims and leaves the rest out with a note.
    pub left_out_footprints: Vec<LeftOutFootprint>,
}

/// An unreadable footprint record that holds only drawings and text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOutFootprint {
    /// The record's place among the board's footprint records, counted from 1.
    pub record: usize,
    /// Its reference designator, when the record names exactly one non-empty one.
    pub reference: Option<String>,
    /// The source author excluded this placement from the schematic.
    pub board_only: bool,
    /// Why the record couldn't be read.
    pub reason: String,
}

/// One placed footprint, including its optional link back to the schematic.
#[derive(Debug, Clone, PartialEq)]
pub struct Footprint {
    /// Absent for an unlinked footprint.
    pub library_id: Option<String>,
    pub reference: String,
    pub layer: String,
    pub at: Pose,
    pub uuid: Option<String>,
    pub schematic_path: Option<String>,
    /// The source author explicitly excluded this placement from the schematic.
    pub board_only: bool,
    pub pads: Vec<Pad>,
    /// Source pad-number groups allowed to share copper inside this footprint.
    pub net_tie_pad_groups: Vec<Vec<String>>,
    /// Source pad-number groups connected inside the mounted component.
    pub jumper_pad_groups: Vec<Vec<String>>,
    /// Whether the source explicitly treats repeated physical pad numbers as a jumper.
    pub duplicate_pad_numbers_are_jumpers: bool,
    pub artwork: Vec<Artwork>,
    pub fields: Vec<Field>,
    pub models: Vec<assets::BodyModel>,
    /// Successfully decoded inline reference-image records.
    pub images: Vec<assets::ReferenceImage>,
    /// Aperture overrides shared by the footprint's pads.
    pub process_clearances: ProcessClearances,
    pub pad_process: PadProcess,
    pub private_layers: Vec<String>,
    pub pour_keepouts: Vec<PourKeepout>,
    pub edges: Vec<Edge>,
    /// The record holds only drawings and text, judged from the source record before any
    /// unsupported drawing is left out: no pad, zone or Board Outline item, and nothing on a
    /// layer [`is_copper_or_opening_layer`] names. Only such a footprint may be left out of an
    /// import when it can't be converted.
    pub drawings_only: bool,
}

/// A named source property and its optional supported user-layer presentation.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub value: String,
    pub visible: bool,
    pub artwork: Option<Artwork>,
}

/// A local footprint graphic on a named KiCad layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artwork {
    pub layer: String,
    pub stroke_nm: i64,
    pub filled: bool,
    pub shape: ArtworkShape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtworkShape {
    Line(Point, Point),
    Rectangle(Point, Point),
    Circle(Point, Point),
    Arc(Point, Point, Point),
    Polygon(Vec<Point>),
    Text(silkscreen::SilkText),
    Dimension(Box<dimension::Dimension>),
}

/// Coordinates as written in the file. Footprint positions are board-relative and pad positions
/// are footprint-relative. Pad angles are retained as written, for the converter to interpret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pose {
    pub position: Point,
    pub angle_mdeg: i32,
}

/// KiCad’s pad construction, independently of its land shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadKind {
    Surface,
    Connector,
    Plated,
    NonPlated,
}

/// One source land or mechanical hole, with source geometry and optional net attachment.
#[derive(Debug, Clone, PartialEq)]
pub struct Pad {
    /// The one-based position of this pad record in its source footprint.
    pub record: usize,
    /// Source numbering retains empty and repeated numbers. UUID or source order identifies lands.
    pub number: String,
    pub uuid: Option<String>,
    pub kind: PadKind,
    /// KiCad's source shape token. Custom primitives and chamfering need separate decoding.
    pub shape: String,
    /// Whether this land carries additional primitives or corner alterations.
    pub altered_shape: bool,
    /// The complete written custom-pad geometry when the source primitives are recognized.
    pub custom: Option<custom::Geometry>,
    pub straight_corners: Option<StraightCorners>,
    pub at: Pose,
    pub size_nm: [i64; 2],
    pub layers: Vec<String>,
    pub roundrect_ratio: Option<f64>,
    pub drill: Option<Drill>,
    pub machining: machining::PostMachining,
    /// Set when the source leaves out this pad's copper on layers where nothing connects.
    pub unused_lands: Option<UnusedLands>,
    pub net: Option<PadNet>,
    /// Additional per-layer geometry, distinct from the authored default land and drill.
    pub padstack: Option<PadStack>,
    /// Aperture overrides belonging to this pad.
    pub process_clearances: ProcessClearances,
    pub pad_process: PadProcess,
}

/// How a pad's copper is left out of the layers where nothing connects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedLands {
    /// Whether the first and last copper layers keep theirs regardless.
    pub keep_ends: bool,
    /// Layers that keep theirs because a zone connects there, as written; the first 64.
    pub zone_layers: Vec<String>,
}

/// A land with explicitly modified sides or corner treatments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StraightCorners {
    Trapezoid { delta_nm: [i64; 2] },
    Chamfered { ratio: f64, corners: [bool; 4] },
    ChamferedRounded { chamfer_ratio: f64, rounding_ratio: f64, corners: [bool; 4] },
}

/// Source-relative layer overrides on a KiCad pad. Layer names are retained as written.
#[derive(Debug, Clone, PartialEq)]
pub struct PadStack {
    pub mode: String,
    pub layers: Vec<PadStackLand>,
}

/// One explicit copper layer land with its source shape and dimensions.
#[derive(Debug, Clone, PartialEq)]
pub struct PadStackLand {
    pub layer: String,
    pub shape: String,
    pub size_nm: [i64; 2],
    pub roundrect_ratio: Option<f64>,
}

/// A hole in the pad’s local frame. The offset is independent of the land center.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drill {
    /// X and Y dimensions, in source order. For a round drill both dimensions are equal.
    pub size_nm: [i64; 2],
    pub oval: bool,
    pub offset: Point,
}

/// Source net attachment before the board’s net table or schematic is reconciled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PadNet {
    Name(String),
    Code(u32),
    CodeAndName { code: u32, name: String },
}

/// Read embedded footprints, routed copper and default process clearances. Malformed or repeated
/// setup fields stop the read with the field name. Invalid footprint and pad records include their address.
pub fn read_board(text: &str) -> Result<Board, Error> {
    if text.len() > MAX_BYTES {
        return Err(Error::TooLarge(format!("the board is larger than {} MiB", MAX_BYTES >> 20)));
    }
    let (mut reader, head) = Reader::open(text)?;
    if head != "kicad_pcb" {
        return Err(Error::WrongFormat("a KiCad board"));
    }
    let mut version = None;
    let mut copper_layers = None;
    let mut user_layer_names = BTreeMap::new();
    let mut net_names = BTreeMap::new();
    let mut footprints = Vec::new();
    let mut notes = Notes::default();
    let mut routes = routing::Routes::default();
    let mut edges = Vec::new();
    let mut silk_polygons = Vec::new();
    let mut silk_shapes = Vec::new();
    let mut silk_text = Vec::new();
    let mut zones = Vec::new();
    let mut pour_keepouts = Vec::new();
    let mut zone_index = 0;
    let mut fill_budget = zones::FillBudget::default();
    let mut stack = Stackup::default();
    let mut process_clearances = ProcessClearances::default();
    let mut saw_general = false;
    let mut saw_setup = false;
    let mut pad_count = 0;
    let mut refused = Vec::new();
    let mut incomplete_footprints = Vec::new();
    let mut left_out_footprints = Vec::new();
    let mut refused_routes = 0;
    let (mut footprint_records, mut edge_records) = (0, 0);
    while let Some(item) = reader.next_item()? {
        match item.head() {
            Some("version") => {
                if version.is_some() {
                    return Err(Error::InvalidRecord("board has repeated versions".into()));
                }
                version = Some(
                    single_word(&item)
                        .and_then(|version| version.parse::<u32>().ok())
                        .filter(|version| *version > 0)
                        .ok_or_else(|| Error::InvalidRecord("board version is invalid".into()))?,
                );
            }
            Some("layers") => {
                if copper_layers.is_some() {
                    return Err(Error::InvalidRecord("board has repeated layer tables".into()));
                }
                copper_layers =
                    Some(item.args().iter().filter_map(|layer| layer.text(0)).filter(|name| name.ends_with(".Cu")).map(str::to_owned).collect());
                for layer in item.args() {
                    let Some(name) = layer.text(0).filter(|name| is_user_artwork_layer(name)) else { continue };
                    if let Some(alias) = layer.text(2).filter(|alias| !alias.is_empty()) {
                        user_layer_names.entry(name.to_owned()).or_insert_with(|| alias.to_owned());
                    }
                }
            }
            Some("footprint") => {
                // Every footprint record counts, refused and left-out ones too.
                if footprint_records == MAX_FOOTPRINTS {
                    return Err(Error::TooLarge(format!("the board has more than {MAX_FOOTPRINTS} footprints")));
                }
                footprint_records += 1;
                match read_footprint(&item, footprint_records, &mut notes, &mut refused) {
                    Ok((footprint, true)) => {
                        count_pads(&mut pad_count, item.all("pad").count())?;
                        incomplete_footprints.push(footprint);
                    }
                    Ok((footprint, false)) => {
                        count_pads(&mut pad_count, footprint.pads.len())?;
                        footprints.push(footprint);
                    }
                    Err(Error::InvalidRecord(reason)) if drawings_only(&item) => left_out_footprints.push(LeftOutFootprint {
                        record: footprint_records,
                        reference: footprint_reference(&item).map(str::to_owned),
                        board_only: footprint_board_only(&item),
                        reason,
                    }),
                    Err(Error::InvalidRecord(why)) => refused.push(why),
                    Err(error) => return Err(error),
                }
            }
            Some("general") => {
                if std::mem::replace(&mut saw_general, true) {
                    return Err(Error::InvalidRecord("board has repeated general settings".into()));
                }
                stack.finished_thickness_nm = stackup::finished(&item)?;
            }
            Some("setup") => {
                if std::mem::replace(&mut saw_setup, true) {
                    return Err(Error::InvalidRecord("board has repeated setup records".into()));
                }
                stack.layers = stackup::read(&item, &mut notes)?.unwrap_or_default();
                process_clearances = ProcessClearances::board_setup(&item)
                    .map_err(|field| Error::InvalidRecord(format!("board setup has an invalid or repeated {field}")))?;
            }
            Some("segment" | "arc" | "via") => match routes.push(&item, &mut notes) {
                Err(Error::InvalidRecord(why)) => {
                    refused.push(why);
                    refused_routes += 1;
                }
                other => other?,
            },
            Some("net") => {
                let (code, name) = read_net_entry(&item).map_err(|field| Error::InvalidRecord(format!("board net table has invalid {field}")))?;
                if net_names.insert(code, name).is_some() {
                    return Err(Error::InvalidRecord(format!("board net table repeats code {code}")));
                }
            }
            Some("zone") => {
                zone_index += 1;
                if zone_index > 4096 {
                    return Err(Error::TooLarge("the board has more than 4096 zone records".into()));
                }
                let label = zones::label(&item, zone_index);
                if item.child("keepout").is_some() {
                    match zones::read_keepout(&item, label.clone()) {
                        Ok(keepout) => pour_keepouts.push(keepout),
                        Err(why) => notes.add(&format!("{label}: {why}; zone left out")),
                    }
                } else {
                    match zones::read(&item, label.clone(), &mut fill_budget) {
                        Ok(zone) => zones.push(zone),
                        Err(why) => notes.add(&format!("{label}: {why}; zone left out")),
                    }
                }
            }
            _ if outline::is_edge(&item) => {
                // Every Edge.Cuts record counts, refused ones too.
                if edge_records == 512 {
                    return Err(Error::TooLarge("the board has more than 512 Edge.Cuts records".into()));
                }
                edge_records += 1;
                match outline::read(&item, edge_records) {
                    Ok(edge) => edges.push(edge),
                    Err(Error::InvalidRecord(why)) => refused.push(why),
                    Err(error) => return Err(error),
                }
            }
            Some("gr_text") => {
                if let Some(bottom) = silkscreen::face(&item) {
                    match silkscreen::board_text(&item, bottom) {
                        Ok(text) if silk_text.len() < 512 => silk_text.push(text),
                        Ok(_) => return Err(Error::TooLarge("the board has more than 512 silkscreen labels".into())),
                        Err(reason) => notes.add(&format!("board silkscreen text left out: {reason}")),
                    }
                } else {
                    notes.add("board text outside silkscreen left out");
                }
            }
            Some("gr_text_box") => notes.add("board text box left out"),
            _ if let Some(bottom) = silkscreen::face(&item) => match item.head() {
                Some("gr_poly") => {
                    if let Some(polygon) = silkscreen::polygon(&item, bottom) {
                        if silk_polygons.len() == 512 {
                            return Err(Error::TooLarge("the board has more than 512 supported silkscreen polygons".into()));
                        }
                        silk_polygons.push(polygon);
                    } else {
                        notes.add("board silkscreen polygon uses unsupported source geometry or style");
                    }
                }
                Some(kind @ ("gr_line" | "gr_arc" | "gr_rect" | "gr_circle")) => match silkscreen::shape(&item, bottom) {
                    Some(shape) => silk_shapes.push(shape),
                    None => {
                        let name = match kind {
                            "gr_line" => "line",
                            "gr_arc" => "arc",
                            "gr_rect" => "rectangle",
                            _ => "circle",
                        };
                        notes.add(&format!("board silkscreen {name} left out: unsupported source geometry or style"));
                    }
                },
                _ => notes.add("other board silkscreen graphics left out"),
            },
            _ => {}
        }
    }
    let version = version.ok_or_else(|| Error::InvalidRecord("board version is missing".into()))?;
    Ok(Board {
        version,
        copper_layers: copper_layers.unwrap_or_default(),
        user_layer_names,
        net_names,
        footprints,
        routes: routes.items,
        edges,
        stackup: stack,
        process_clearances,
        silk_polygons,
        silk_shapes,
        silk_text,
        zones,
        pour_keepouts,
        zone_record_count: zone_index,
        notes,
        refused,
        incomplete_footprints,
        refused_routes,
        left_out_footprints,
    })
}

/// Add a footprint's `pads` to the board's running `count`; [`Error::TooLarge`] once the board
/// has more than [`MAX_PADS`].
fn count_pads(count: &mut usize, pads: usize) -> Result<(), Error> {
    *count += pads;
    if *count > MAX_PADS {
        return Err(Error::TooLarge(format!("the board has more than {MAX_PADS} pads")));
    }
    Ok(())
}

/// Whether a footprint record holds only drawings and text: no pad, zone or Board Outline item,
/// and nothing drawn on a layer [`is_copper_or_opening_layer`] names. Leaving such a footprint
/// out changes no connection, copper, fabricated opening or board shape. Its own placement
/// layer, the footprint's `(layer …)` item, doesn't count.
fn drawings_only(node: &Node<'_>) -> bool {
    node.args().iter().all(|item| {
        !matches!(item.head(), Some("pad" | "zone"))
            && !outline::is_edge(item)
            && item
                .all("layer")
                .chain(item.all("layers"))
                .flat_map(|layers| layers.args())
                .filter_map(|layer| layer.word())
                .all(|layer| !is_copper_or_opening_layer(layer))
    })
}

/// The footprint's reference designator: its one `Reference` property, or for older files its
/// one `reference` text. `None` when it is missing, empty or given more than once.
fn footprint_reference<'n>(node: &'n Node<'_>) -> Option<&'n str> {
    let reference_properties = node.all("property").filter(|p| p.text(0) == Some("Reference"));
    let mut references = reference_properties.peekable();
    if references.peek().is_some() {
        let mut values = references.map(|p| p.text(1));
        match (values.next(), values.next()) {
            (Some(Some(reference)), None) if !reference.is_empty() => Some(reference),
            _ => None,
        }
    } else {
        let mut legacy = node.all("fp_text").filter(|text| text.text(0) == Some("reference"));
        match (legacy.next().and_then(|text| text.text(1)), legacy.next()) {
            (Some(reference), None) if !reference.is_empty() => Some(reference),
            _ => None,
        }
    }
}

/// Whether the footprint's attributes exclude it from the schematic.
fn footprint_board_only(node: &Node<'_>) -> bool {
    node.all("attr").any(|attributes| attributes.flag("board_only"))
}

/// Read the placement and its local clearance overrides of footprint record `index` (counted
/// from 1). Invalid footprint settings name the footprint, and invalid pad settings also include
/// the pad number and its record among the footprint's pads. A pad with missing or invalid
/// fields doesn't stop reading: each such pad's reason goes to `refused`, and the returned
/// footprint is marked incomplete so the converter can diagnose the remaining pads. Any other
/// invalid field is an [`Error::InvalidRecord`]; a size limit is [`Error::TooLarge`].
///
/// Footprint graphics that can't be represented add one "artwork left out" entry per footprint
/// to `notes`. A property whose value is empty or blank prints nothing, so it is skipped without
/// a note.
fn read_footprint(node: &Node<'_>, index: usize, notes: &mut Notes, refused: &mut Vec<String>) -> Result<(Footprint, bool), Error> {
    let reference = footprint_reference(node).ok_or_else(|| Error::InvalidRecord(format!("footprint {index} has a missing or invalid reference")))?;
    let edges = node
        .args()
        .iter()
        .filter(|item| outline::is_edge(item))
        .take(257)
        .enumerate()
        .map(|(index, item)| outline::read(item, index + 1))
        .collect::<Result<Vec<_>, _>>()?;
    if edges.len() > 256 {
        return Err(Error::TooLarge(format!("footprint {reference} has more than 256 Board Outline primitives")));
    }
    let bad = |field: &str| Error::InvalidRecord(format!("footprint {reference} has an invalid or missing {field}"));
    let library_id = match node.args().first() {
        Some(Node::Atom(name)) if matches!(name.as_ref(), "locked" | "placed") => None,
        _ => node.text(0).filter(|name| !name.is_empty()).map(str::to_owned),
    };
    let layer = required_word(node, "layer").map_err(bad)?.to_owned();
    let at = unique(node, "at").map_err(bad)?.and_then(pose).ok_or_else(|| bad("position"))?;
    let uuid = source_id(node).map_err(bad)?;
    let schematic_path = optional_word(node, "path").map_err(bad)?.map(str::to_owned);
    let board_only = footprint_board_only(node);
    let process_clearances = ProcessClearances::local(node, true).map_err(bad)?;
    let pad_process = PadProcess::local(node).map_err(bad)?;
    let mut pads = Vec::new();
    let mut pads_refused = false;
    // Refusal text names the footprint and pad by at most 64 characters each, so many bad pads
    // under a very long reference can't multiply it in memory; the footprint's record number
    // keeps two footprints whose references share those characters apart.
    let named: String = reference.chars().take(64).collect();
    for (record, pad) in node.all("pad").enumerate() {
        if record == MAX_PADS_PER_FOOTPRINT {
            return Err(Error::TooLarge(format!("footprint {reference} has more than {MAX_PADS_PER_FOOTPRINT} pads")));
        }
        let parsed = match read_pad(pad, record + 1) {
            Ok(parsed) => parsed,
            Err(field) => {
                // The record number keeps two bad pads with the same number apart.
                let number: String = pad.text(0).unwrap_or_default().chars().take(64).collect();
                refused.push(format!(
                    "footprint {named}, pad {number:?} (record {}) has an invalid or missing {field} (footprint record {index})",
                    record + 1
                ));
                pads_refused = true;
                continue;
            }
        };
        if parsed.altered_shape && parsed.custom.is_none() && parsed.straight_corners.is_none() {
            notes.add("custom or altered pad shape geometry left out");
        }
        if pad.all("property").any(|property| single_word(property) == Some("pad_prop_castellated")) {
            notes.add("castellated pad designation left out");
        }
        pads.push(parsed);
    }
    if has_manufacturing_settings(node) {
        notes.add("footprint manufacturing settings left out");
    }
    let net_tie_pad_groups = read_pad_groups(node, reference, false, notes);
    let jumper_pad_groups = read_pad_groups(node, reference, true, notes);
    let duplicate_pad_numbers_are_jumpers = node.all("duplicate_pad_numbers_are_jumpers").any(|record| single_word(record) == Some("yes"));
    let mut pour_keepouts = Vec::new();
    for (index, item) in node.all("zone").enumerate() {
        if index >= 128 {
            notes.add("footprint rule area exceeds the 128-area import limit");
            continue;
        }
        let label = format!("footprint {reference:?} rule area {}", index + 1);
        match zones::read_footprint_keepout(item, label.clone()) {
            Ok(area) => pour_keepouts.push(area),
            Err(why) => notes.add(&format!("{label}: {why}; area left out")),
        }
    }
    let mut models = Vec::new();
    for (index, entry) in node.all("model").enumerate() {
        if index >= 32 {
            notes.add("footprint model exceeds the 32-model import limit");
            continue;
        }
        match assets::body_model(entry) {
            Ok(model) => models.push(model),
            Err(why) => notes.add(&format!("footprint {reference:?}, model {}: {why}; reference left out", index + 1)),
        }
    }
    let mut images = Vec::new();
    for (index, image) in node.all("image").enumerate() {
        if index >= 32 {
            notes.add("footprint reference image exceeds the 32-image import limit");
            continue;
        }
        match assets::reference_image(image) {
            Ok(image) => images.push(image),
            Err(why) => notes.add(&format!("footprint {reference:?}, image {}: {why}; image left out", index + 1)),
        }
    }
    let mut artwork = Vec::new();
    let mut fields = Vec::new();
    let mut artwork_omission = None;
    for item in node.args() {
        let graphical_property = item.head() == Some("property") && ["at", "layer", "effects"].iter().any(|key| item.child(key).is_some());
        let legacy_reference = item.head() == Some("fp_text")
            && item.text(0) == Some("reference")
            && !node.all("property").any(|property| property.text(0) == Some("Reference"));
        if (item.head() == Some("property") || legacy_reference)
            && let Some(field) = read_field(item, legacy_reference)
        {
            if fields.len() == 64 {
                notes.add("footprint field exceeds the 64-field import limit");
                continue;
            }
            let retained_presentation = field.artwork.is_some();
            fields.push(field);
            if retained_presentation || (!graphical_property && !legacy_reference) {
                continue;
            }
        }
        if graphical_property || item.head().is_some_and(|name| name.starts_with("fp_") || name == "dimension") {
            if outline::is_edge(item) {
                continue;
            }
            // A property with an empty value, such as the hidden "Datasheet" "" that KiCad
            // gives every footprint, prints nothing, so nothing is left out.
            if item.head() == Some("property") && item.text(1).is_some_and(|value| value.trim().is_empty()) {
                continue;
            }
            if let Some(graphic) = read_artwork(item).filter(|_| artwork.len() < 256) {
                artwork.push(graphic);
            } else {
                let note = artwork_omission.get_or_insert_with(|| {
                    let reference: String = reference.chars().take(64).collect();
                    format!("footprint {reference:?}: artwork left out")
                });
                notes.add(note);
            }
        }
    }
    let private_layers = node
        .all("private_layers")
        .flat_map(Node::args)
        .filter_map(Node::word)
        .filter(|layer| is_user_artwork_layer(layer))
        .take(64)
        .map(str::to_owned)
        .collect();
    let footprint = Footprint {
        library_id,
        reference: reference.to_owned(),
        layer,
        at,
        uuid,
        schematic_path,
        board_only,
        pads,
        net_tie_pad_groups,
        jumper_pad_groups,
        duplicate_pad_numbers_are_jumpers,
        artwork,
        fields,
        models,
        images,
        private_layers,
        pour_keepouts,
        edges,
        process_clearances,
        pad_process,
        drawings_only: drawings_only(node),
    };
    Ok((footprint, pads_refused))
}

/// Net-tie groups are separated strings, while jumper groups contain lists of pad numbers.
fn read_pad_groups(node: &Node<'_>, reference: &str, jumper: bool, notes: &mut Notes) -> Vec<Vec<String>> {
    let (key, name) = if jumper { ("jumper_pad_groups", "jumper") } else { ("net_tie_pad_groups", "net-tie") };
    let mut groups = Vec::new();
    let mut records = node.all(key).flat_map(Node::args);
    let reference: String = reference.chars().take(64).collect();
    for (index, group) in records.by_ref().take(128).enumerate() {
        let members = if jumper {
            group.head().into_iter().chain(group.args().iter().filter_map(Node::word)).take(129).map(str::to_owned).collect::<Vec<_>>()
        } else {
            split_net_tie_members(group.word().unwrap_or_default())
        };
        if !(2..=128).contains(&members.len())
            || (jumper && group.args().len() + 1 != members.len())
            || members.iter().any(|member| member.is_empty() || member.len() > 32)
        {
            notes.add(&format!("footprint {reference:?} {name} group {} is invalid or over the import limit; group left out", index + 1));
            continue;
        }
        groups.push(members);
    }
    if records.next().is_some() {
        notes.add(&format!("footprint {reference:?} exceeds the 128-group {name} import limit"));
    }
    groups
}

/// Split the decoded KiCad group on unescaped commas and preserve internal pad-name spaces.
fn split_net_tie_members(group: &str) -> Vec<String> {
    let mut members = Vec::new();
    let mut member = String::new();
    let mut escaped = false;
    for ch in group.chars() {
        if std::mem::take(&mut escaped) {
            member.push(ch);
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ',' {
            members.push(member.trim().to_owned());
            member.clear();
            if members.len() == 129 {
                return members;
            }
        } else {
            member.push(ch);
        }
    }
    if escaped {
        member.push('\\');
    }
    members.push(member.trim().to_owned());
    members
}

/// Keep custom properties, documentation text and printed reference layout.
fn read_field(item: &Node<'_>, legacy_reference: bool) -> Option<Field> {
    let name = if legacy_reference { "Reference" } else { item.text(0)? };
    let value = item.text(1)?;
    let annotation_layer = item
        .child("layer")
        .and_then(|layer| layer.text(0))
        .filter(|layer| is_annotation_layer(layer) || (name == "Reference" && matches!(*layer, "F.SilkS" | "B.SilkS")));
    if legacy_reference && !annotation_layer.is_some_and(|layer| matches!(layer, "F.SilkS" | "B.SilkS")) {
        return None;
    }
    if name == "Reference" && annotation_layer.is_none() {
        return None;
    }
    if name.trim().is_empty()
        || name.chars().count() > 128
        || name.chars().any(char::is_control)
        || value.trim().is_empty()
        || value.chars().count() > 2048
        || value.chars().any(char::is_control)
    {
        return None;
    }
    let visible = !(item.child("hide").is_some_and(|hide| hide.text(0) != Some("no"))
        || item.args().iter().skip(2).any(|part| part.word() == Some("hide"))
        || item.child("effects").is_some_and(|effects| effects.flag("hide")));
    let artwork = annotation_layer.and_then(|layer| {
        let text = silkscreen::property_text(item).ok()?;
        Some(Artwork { layer: layer.into(), stroke_nm: text.thickness_nm, filled: false, shape: ArtworkShape::Text(text) })
    });
    Some(Field { name: name.into(), value: value.into(), visible, artwork })
}

/// Whether the source layer holds nondirectional user documentation.
pub fn is_user_artwork_layer(layer: &str) -> bool {
    matches!(layer, "Dwgs.User" | "Cmts.User" | "Eco1.User" | "Eco2.User" | "User.Drawings" | "User.Comments" | "User.Eco1" | "User.Eco2")
        || layer.strip_prefix("User.").and_then(|index| index.parse::<u8>().ok()).is_some_and(|index| (1..=45).contains(&index))
}

/// Whether a drawing on `layer` can change copper, a fabricated opening or the board's shape:
/// copper (`*.Cu` and the like), solder mask, paste, adhesive and Edge.Cuts. Drawings on
/// silkscreen, fabrication, courtyard and user layers can't.
pub fn is_copper_or_opening_layer(layer: &str) -> bool {
    layer.ends_with(".Cu") || layer == "Edge.Cuts" || matches!(layer, "*.Mask" | "*.Paste") || is_process_artwork_layer(layer)
}

/// Whether independent footprint graphics can plot mask, paste or adhesive.
pub fn is_process_artwork_layer(layer: &str) -> bool {
    layer.split_once('.').is_some_and(|(face, kind)| matches!(face, "F" | "B") && matches!(kind, "Mask" | "Paste" | "Adhes" | "Adhesive"))
}

/// Whether the source layer is a sided fabrication drawing.
pub fn is_fabrication_artwork_layer(layer: &str) -> bool {
    matches!(layer, "F.Fab" | "B.Fab")
}

fn is_annotation_layer(layer: &str) -> bool {
    is_user_artwork_layer(layer) || is_fabrication_artwork_layer(layer)
}

/// The most corners a filled footprint silkscreen polygon may have, matching board silkscreen
/// polygons. Other footprint polygons have at most 64, apart from filled process openings.
const MAX_FILLED_SILK_POINTS: usize = 2048;

/// The most corners of a filled solder-mask, paste or adhesive polygon. Libraries draw pad
/// openings with their rounded corners plotted as short edges.
const MAX_FILLED_PROCESS_POINTS: usize = 256;

/// Decode supported footprint geometry and literal user-layer text.
///
/// Fill is read on annotation, process, outer copper and silkscreen layers; a fill elsewhere,
/// an unsupported shape or a polygon outside its corner limit returns `None` so the caller can
/// report the omission.
fn read_artwork(node: &Node<'_>) -> Option<Artwork> {
    let layer = required_word(node, "layer").ok()?.to_owned();
    if node.head() == Some("dimension") && is_annotation_layer(&layer) {
        let dimension = dimension::read(node)?;
        return Some(Artwork { layer, stroke_nm: dimension.stroke_nm, filled: false, shape: ArtworkShape::Dimension(Box::new(dimension)) });
    }
    if node.head() == Some("fp_text") && node.text(0) == Some("user") && is_annotation_layer(&layer) {
        let text = silkscreen::text(node, false).ok()?;
        return Some(Artwork { layer, stroke_nm: text.thickness_nm, filled: false, shape: ArtworkShape::Text(text) });
    }
    let filled = match optional_word(node, "fill").ok()? {
        None | Some("none" | "no") => false,
        Some("solid" | "yes")
            if is_annotation_layer(&layer)
                || is_process_artwork_layer(&layer)
                || matches!(layer.as_str(), "F.Cu" | "B.Cu" | "F.SilkS" | "B.SilkS") =>
        {
            true
        }
        _ => return None,
    };
    let at = |key| node.child(key).and_then(point);
    let shape = match node.head()? {
        "fp_line" => ArtworkShape::Line(at("start")?, at("end")?),
        "fp_rect" => ArtworkShape::Rectangle(at("start")?, at("end")?),
        "fp_circle" => ArtworkShape::Circle(at("center")?, at("end")?),
        "fp_arc" => ArtworkShape::Arc(at("start")?, at("mid")?, at("end")?),
        "fp_poly" => {
            // Filled silkscreen, as logos are drawn, may reach the board silkscreen polygon limit.
            let limit = match layer.as_str() {
                "F.SilkS" | "B.SilkS" if filled => MAX_FILLED_SILK_POINTS,
                _ if filled && is_process_artwork_layer(&layer) => MAX_FILLED_PROCESS_POINTS,
                _ => 64,
            };
            // A repeated closing corner doesn't count against the limit.
            let mut points = node.child("pts")?.all("xy").take(limit + 2).map(point).collect::<Option<Vec<_>>>()?;
            if points.len() > 3 && points.first() == points.last() {
                points.pop();
            }
            if !(3..=limit).contains(&points.len()) {
                return None;
            }
            ArtworkShape::Polygon(points)
        }
        _ => return None,
    };
    let stroke_nm = silkscreen::stroke_width(node, filled)?;
    Some(Artwork { layer, stroke_nm, filled, shape })
}

/// Identify unsupported settings written on a footprint: unused copper removal and machining.
/// A pad's own are read with the pad, and mask and paste settings produce no omission note here.
fn has_manufacturing_settings(node: &Node<'_>) -> bool {
    node.args().iter().any(|item| {
        matches!(
            item.head(),
            Some("remove_unused_layers" | "remove_unused_layer" | "keep_end_layers" | "front_post_machining" | "back_post_machining")
        )
    })
}

/// Read a pad's unused copper removal, or `None` when it keeps its copper on every layer. Either
/// setting is on when written without a value, as older files do, or with `yes`. KiCad 10.0.8
/// plots a pad that only keeps its end layers as one that leaves out the others.
fn read_unused_lands(node: &Node<'_>) -> Option<UnusedLands> {
    let on = |name| node.child(name).is_some_and(|setting| setting.args().is_empty() || single_word(setting) == Some("yes"));
    let keep_ends = on("keep_end_layers");
    (keep_ends || on("remove_unused_layers") || on("remove_unused_layer")).then(|| UnusedLands {
        keep_ends,
        zone_layers: node
            .all("zone_layer_connections")
            .flat_map(|layers| layers.args().iter().filter_map(Node::word))
            .take(64)
            .map(str::to_owned)
            .collect(),
    })
}

/// Read physical geometry, attachment and local mask and paste overrides. A malformed or
/// repeated field, or a footprint-only paste ratio token, is returned to the caller for an addressed error.
fn read_pad(node: &Node<'_>, record: usize) -> Result<Pad, &'static str> {
    let number = node.text(0).ok_or("number")?.to_owned();
    let kind = match node.text(1) {
        Some("smd") => PadKind::Surface,
        Some("connect") => PadKind::Connector,
        Some("thru_hole") => PadKind::Plated,
        Some("np_thru_hole") => PadKind::NonPlated,
        _ => return Err("kind"),
    };
    let shape = node.text(2).filter(|shape| !shape.is_empty()).ok_or("shape")?.to_owned();
    let at = unique(node, "at")?.and_then(pose).ok_or("position")?;
    let size_nm = unique(node, "size")?.filter(|size| size.args().len() == 2).and_then(|size| dimensions(size, 0)).ok_or("size")?;
    let layers = unique(node, "layers")?
        .and_then(|layers| {
            layers.args().iter().map(|name| name.word().filter(|name| !name.is_empty()).map(str::to_owned)).collect::<Option<Vec<_>>>()
        })
        .filter(|layers| !layers.is_empty())
        .ok_or("layers")?;
    let roundrect_ratio = read_roundrect_ratio(node)?;
    let drill = unique(node, "drill")?.map(read_drill).transpose()?;
    if drill.is_some() != matches!(kind, PadKind::Plated | PadKind::NonPlated) {
        return Err("drill for its pad kind");
    }
    let net = read_net(node)?;
    let uuid = source_id(node)?;
    let padstack = unique(node, "padstack")?.map(read_padstack).transpose()?;
    let process_clearances = ProcessClearances::local(node, false)?;
    let pad_process = PadProcess::local(node)?;
    let machining = machining::PostMachining::read(node)?;
    let altered_shape = ["options", "primitives", "chamfer", "chamfer_ratio", "rect_delta"].iter().any(|key| node.child(key).is_some());
    let custom = (shape == "custom").then(|| custom::read(node)).flatten();
    let straight_corners = read_straight_corners(node, &shape, roundrect_ratio);
    Ok(Pad {
        record,
        number,
        uuid,
        kind,
        shape,
        altered_shape,
        custom,
        straight_corners,
        at,
        size_nm,
        layers,
        roundrect_ratio,
        drill,
        machining,
        unused_lands: read_unused_lands(node),
        net,
        padstack,
        process_clearances,
        pad_process,
    })
}

/// Accept only the standalone modifiers whose whole outline can be retained.
fn read_straight_corners(node: &Node<'_>, shape: &str, roundrect_ratio: Option<f64>) -> Option<StraightCorners> {
    if ["options", "primitives"].iter().any(|key| node.child(key).is_some()) {
        return None;
    }
    match shape {
        "trapezoid" if node.child("chamfer").is_none() && node.child("chamfer_ratio").is_none() && roundrect_ratio.is_none() => {
            let delta_nm = match unique(node, "rect_delta").ok()? {
                Some(delta) if delta.args().len() == 2 => [nm(delta.number(0)?)?, nm(delta.number(1)?)?],
                None => [0, 0],
                _ => return None,
            };
            Some(StraightCorners::Trapezoid { delta_nm })
        }
        "roundrect" if node.child("rect_delta").is_none() => {
            let ratio = required_word(node, "chamfer_ratio").ok()?.parse().ok()?;
            if !(0.0..=0.5).contains(&ratio) {
                return None;
            }
            let chamfer = unique(node, "chamfer").ok()??;
            let mut corners = [false; 4];
            for corner in chamfer.args() {
                let index = match corner.word()? {
                    "top_left" => 0,
                    "top_right" => 1,
                    "bottom_right" => 2,
                    "bottom_left" => 3,
                    _ => return None,
                };
                if std::mem::replace(&mut corners[index], true) {
                    return None;
                }
            }
            let rounding_ratio = roundrect_ratio.unwrap_or_default();
            corners.contains(&true).then_some(if rounding_ratio == 0.0 {
                StraightCorners::Chamfered { ratio, corners }
            } else {
                StraightCorners::ChamferedRounded { chamfer_ratio: ratio, rounding_ratio, corners }
            })
        }
        _ => None,
    }
}

/// Decode legacy net codes and current inline names without conflating quoted digits with codes.
fn read_net(node: &Node<'_>) -> Result<Option<PadNet>, &'static str> {
    unique(node, "net")?
        .map(|net| match net.args() {
            [Node::Quoted(name)] => Ok(PadNet::Name(name.to_string())),
            [Node::Atom(code)] => code.parse().map(PadNet::Code).map_err(|_| "net code"),
            [_, _] => {
                let (code, name) = read_net_entry(net)?;
                Ok(PadNet::CodeAndName { code, name })
            }
            _ => Err("net"),
        })
        .transpose()
}

fn read_net_entry(node: &Node<'_>) -> Result<(u32, String), &'static str> {
    let [Node::Atom(code), name] = node.args() else { return Err("net code and name") };
    Ok((code.parse().map_err(|_| "net code")?, name.word().ok_or("net name")?.to_owned()))
}

/// Accept a per-layer override only when its complete geometry can be retained.
fn read_padstack(node: &Node<'_>) -> Result<PadStack, &'static str> {
    use std::collections::BTreeSet;
    let mode = required_word(node, "mode")?.to_owned();
    if node.args().iter().any(|item| !matches!(item.head(), Some("mode" | "layer"))) {
        return Err("padstack settings");
    }
    let mut seen = BTreeSet::new();
    let mut layers = Vec::new();
    for item in node.all("layer") {
        let layer = item.text(0).filter(|layer| !layer.is_empty()).ok_or("padstack layer")?;
        if !seen.insert(layer) || layers.len() == 64 {
            return Err("padstack layer count or identity");
        }
        if item.args()[1..].iter().any(|child| !matches!(child.head(), Some("shape" | "size" | "roundrect_rratio"))) {
            return Err("padstack layer geometry");
        }
        let shape = required_word(item, "shape")?.to_owned();
        let size_nm = unique(item, "size")?.filter(|size| size.args().len() == 2).and_then(|size| dimensions(size, 0)).ok_or("padstack land size")?;
        let roundrect_ratio = read_roundrect_ratio(item)?;
        layers.push(PadStackLand { layer: layer.to_owned(), shape, size_nm, roundrect_ratio });
    }
    if layers.is_empty() {
        return Err("padstack layers");
    }
    Ok(PadStack { mode, layers })
}

/// Decode the same source rounding ratio for a default land and an override.
fn read_roundrect_ratio(node: &Node<'_>) -> Result<Option<f64>, &'static str> {
    unique(node, "roundrect_rratio")?
        .map(|ratio| (ratio.args().len() == 1).then(|| ratio.number(0)).flatten().filter(|r| (0.0..=1.0).contains(r)).ok_or("roundrect ratio"))
        .transpose()
}

/// An oval has two dimensions. An optional offset is decoded independently of the opening.
fn read_drill(node: &Node<'_>) -> Result<Drill, &'static str> {
    let oval = node.text(0) == Some("oval");
    let first_extra = if oval { 3 } else { 1 };
    if node.args().get(first_extra..).is_none_or(|tail| tail.len() > 1 || tail.first().is_some_and(|node| node.head() != Some("offset"))) {
        return Err("drill");
    }
    let size_nm = if oval { dimensions(node, 1).ok_or("oval drill size")? } else { [positive(node, 0).ok_or("drill diameter")?; 2] };
    let offset = match unique(node, "offset")? {
        Some(offset) => point(offset).filter(|_| offset.args().len() == 2).ok_or("drill offset")?,
        None => Point { x_nm: 0, y_nm: 0 },
    };
    Ok(Drill { size_nm, oval, offset })
}

/// Read an optional unique field without silently selecting between duplicate geometry.
fn unique<'a, 'text>(node: &'a Node<'text>, name: &'static str) -> Result<Option<&'a Node<'text>>, &'static str> {
    let mut values = node.all(name);
    let first = values.next();
    if values.next().is_some() { Err(name) } else { Ok(first) }
}

fn single_word<'a>(node: &'a Node<'_>) -> Option<&'a str> {
    if node.args().len() == 1 { node.text(0) } else { None }
}

/// Return a unique word, distinguishing a missing field from a malformed one.
fn optional_word<'a>(node: &'a Node<'_>, name: &'static str) -> Result<Option<&'a str>, &'static str> {
    unique(node, name)?.map(|item| single_word(item).filter(|word| !word.is_empty()).ok_or(name)).transpose()
}

fn required_word<'a>(node: &'a Node<'_>, name: &'static str) -> Result<&'a str, &'static str> {
    optional_word(node, name)?.ok_or(name)
}

/// New files use UUID and older files may use tstamp. Preserve the written identifier.
fn source_id(node: &Node<'_>) -> Result<Option<String>, &'static str> {
    match (optional_word(node, "uuid")?, optional_word(node, "tstamp")?) {
        (Some(_), Some(_)) => Err("source identifier"),
        (uuid, stamp) => Ok(uuid.or(stamp).map(str::to_owned)),
    }
}

fn point(node: &Node<'_>) -> Option<Point> {
    Some(Point { x_nm: nm(node.number(0)?)?, y_nm: nm(node.number(1)?)? })
}

/// Accept a position with no angle, or with one finite angle and no other elements.
fn pose(node: &Node<'_>) -> Option<Pose> {
    let angle_mdeg = match node.args().len() {
        2 => 0,
        3 => millidegrees(node.number(2)?),
        _ => return None,
    };
    Some(Pose { position: point(node)?, angle_mdeg })
}

fn positive(node: &Node<'_>, index: usize) -> Option<i64> {
    nm(node.number(index)?).filter(|n| *n > 0)
}

fn dimensions(node: &Node<'_>, index: usize) -> Option<[i64; 2]> {
    Some([positive(node, index)?, positive(node, index + 1)?])
}

#[cfg(test)]
mod tests;
