//! BSDL (IEEE 1149.1 boundary-scan description) files as a pin-table source.
//!
//! A BSDL file names a device's logical ports and, for each package, a `PIN_MAP_STRING`
//! constant that assigns every port element to physical pads. [`parse`] reads the VHDL subset
//! that describes them: the entity, its `PHYSICAL_PIN_MAP` generic, its `port` list and its
//! pin-map constants. [`Bsdl::pin_table_text`] turns the ports into a tab-separated pin table
//! with one pin per port element and an electrical type taken from the port mode, so the shared
//! pin-table preview, staging and symbol generation read it unchanged. [`Bsdl::preview`] maps
//! each package whose footprint the caller names to a native [`Package`] in one step and lists
//! every other package as not mapped: a package is never chosen or guessed.
//!
//! Parsing and preview create no symbol, edit no document and write no file.

use super::{DEFAULT_UNIT, Delimiter, MAX_PIN_NAME_CHARS, MAX_PINS_PER_LONE_SIDE, PinSide, Preview};
use crate::{
    board::definition::{FootprintDefinition, valid_id},
    library::{
        MAX_TERMINALS,
        parts::{Package, Reference},
        sources::Catalog,
    },
    schematic::{ElectricalType, PinNumber},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Largest BSDL text read, in UTF-8 bytes (1 MiB).
pub const MAX_BYTES: usize = 1 << 20;
/// Most `PIN_MAP_STRING` packages one BSDL file may declare.
pub const MAX_PACKAGES: usize = 64;
/// Pins per generated unit: a full left and a full right side with no top or bottom pins.
pub const PINS_PER_UNIT: usize = 2 * MAX_PINS_PER_LONE_SIDE;
/// Most findings reported for one package; the rest are counted in `truncated_count`.
pub const MAX_PACKAGE_FINDINGS: usize = 200;
/// Longest package name accepted as a `footprints` key, in characters.
const MAX_PACKAGE_NAME_CHARS: usize = 64;

/// Direction of a BSDL port as its `port` clause declares it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortMode {
    In,
    Out,
    Inout,
    Buffer,
    Linkage,
}

impl PortMode {
    /// Read a VHDL port mode case-insensitively.
    fn parse(word: &str) -> Option<Self> {
        match word.to_ascii_lowercase().as_str() {
            "in" => Some(Self::In),
            "out" => Some(Self::Out),
            "inout" => Some(Self::Inout),
            "buffer" => Some(Self::Buffer),
            "linkage" => Some(Self::Linkage),
            _ => None,
        }
    }

    /// The electrical type of a pin of this mode. A `linkage` port (power, ground, analog or
    /// no-connect) is typed from its name: supply names are power inputs, no-connect names are
    /// no-connects and anything else is passive.
    pub fn electrical_type(self, port: &str) -> ElectricalType {
        match self {
            Self::In => ElectricalType::Input,
            Self::Out | Self::Buffer => ElectricalType::Output,
            Self::Inout => ElectricalType::Bidirectional,
            Self::Linkage => linkage_type(port),
        }
    }
}

/// Supply-name prefixes typed as power inputs on `linkage` ports.
const POWER_PREFIXES: [&str; 16] =
    ["VCC", "VDD", "VSS", "VEE", "VPP", "GND", "AVCC", "AVDD", "AVSS", "AGND", "DVCC", "DVDD", "DVSS", "DGND", "VBAT", "VREF"];
/// No-connect names typed as no-connects on `linkage` ports, alone, numbered or with a `_` suffix.
const NO_CONNECT_NAMES: [&str; 5] = ["NC", "N_C", "DNC", "NOCONNECT", "NO_CONNECT"];

/// The electrical type of a `linkage` port, from its name alone.
fn linkage_type(port: &str) -> ElectricalType {
    let upper = port.to_ascii_uppercase();
    let core = upper.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('_');
    if NO_CONNECT_NAMES.contains(&core) || NO_CONNECT_NAMES.iter().any(|name| upper.starts_with(&format!("{name}_"))) {
        ElectricalType::NoConnect
    } else if POWER_PREFIXES.iter().any(|prefix| upper.starts_with(prefix)) {
        ElectricalType::PowerIn
    } else {
        ElectricalType::Passive
    }
}

/// The pin-table spelling of an electrical type, as the pin-table parser reads it back.
const fn type_spelling(kind: ElectricalType) -> &'static str {
    match kind {
        ElectricalType::Passive => "passive",
        ElectricalType::Input => "input",
        ElectricalType::Output => "output",
        ElectricalType::Bidirectional => "bidirectional",
        ElectricalType::PowerIn => "power_in",
        ElectricalType::PowerOut => "power_out",
        ElectricalType::Unspecified => "unspecified",
        ElectricalType::TriState => "tri_state",
        ElectricalType::OpenCollector => "open_collector",
        ElectricalType::OpenEmitter => "open_emitter",
        ElectricalType::NoConnect => "no_connect",
    }
}

/// One declared port: a single bit or a vector with its declared bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Port {
    name: String,
    mode: PortMode,
    /// Declared `(left, right)` bounds of a `bit_vector`, or `None` for a `bit`.
    range: Option<(u32, u32)>,
    /// Zero-based index of this port's first pin in [`Bsdl::pins`].
    first: usize,
}

impl Port {
    /// Number of pins this port declares.
    fn width(&self) -> usize {
        self.range.map_or(1, |(left, right)| (left.abs_diff(right) as usize).saturating_add(1))
    }

    /// Vector index of the `element`-th pin, counted from the left bound of the declared range.
    fn index(&self, element: usize) -> Option<u32> {
        let offset = u32::try_from(element).ok()?;
        self.range.map(|(left, right)| if left <= right { left + offset } else { left - offset })
    }
}

/// One pin of the generated pin table: a single port bit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BsdlPin {
    /// Terminal number: the 1-based position of this bit in port declaration order.
    pub number: String,
    /// `PORT` for a single bit, `PORT[i]` for a vector element.
    pub name: String,
    pub port: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    pub mode: PortMode,
    pub electrical_type: ElectricalType,
    pub unit: String,
    pub side: PinSide,
}

/// One `PIN_MAP_STRING` constant: a package name and its joined pin-map text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinMapPackage {
    pub name: String,
    /// 1-based line of the `constant` declaration.
    pub line: usize,
    pub text: String,
}

/// A parsed BSDL entity: its pins in port declaration order and its package pin maps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bsdl {
    pub entity: String,
    /// The default value of the `PHYSICAL_PIN_MAP` generic, when the file states one.
    pub default_package: Option<String>,
    pub pins: Vec<BsdlPin>,
    pub packages: Vec<PinMapPackage>,
    ports: Vec<Port>,
}

/// Category of a finding about one package's pin map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageFindingKind {
    /// The pin-map string does not follow `port:pad` or `port:(pad, ...)` entries separated by commas.
    InvalidPinMap,
    /// The pin map names a port the entity does not declare.
    UnknownPort,
    /// The pin map names a port more than once.
    DuplicatePort,
    /// A vector port lists a different number of pads than it has bits.
    PadCountMismatch,
    /// A declared port has no pads in the pin map.
    MissingPort,
    /// A pad is not a valid native pad number (1 to 8 letters, digits, `+`, `-` or `_`).
    InvalidPad,
    /// A pad is assigned to more than one port bit.
    PadMappedTwice,
    /// A pad in the pin map does not exist on the chosen footprint.
    UnknownPad,
    /// A footprint pad is not assigned by the pin map.
    UnmappedPad,
    /// The mapped package fails native package validation.
    InvalidPackage,
}

/// One finding about a package's pin map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackageFinding {
    pub kind: PackageFindingKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pad: Option<String>,
    pub message: String,
}

/// Whether a package was mapped to a footprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageStatus {
    /// A footprint was named and every pin and pad maps: `package` holds the native package.
    Mapped,
    /// No footprint was named for this package; its pin map is clean.
    NotMapped,
    /// The pin map, or its fit to the named footprint, has findings.
    Findings,
}

/// The preview of one package's pin map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackagePreview {
    pub name: String,
    pub line: usize,
    /// Distinct valid pads the pin map assigns.
    pub pad_count: usize,
    /// Terminals that received at least one pad.
    pub mapped_terminal_count: usize,
    /// Terminal number to pads, as read from the pin map.
    pub mapping: BTreeMap<String, Vec<String>>,
    pub status: PackageStatus,
    /// The footprint named for this package, if any.
    pub footprint: Option<Reference>,
    /// The native package, present only when `status` is `mapped`.
    pub package: Option<Package>,
    pub findings: Vec<PackageFinding>,
    /// Findings omitted beyond [`MAX_PACKAGE_FINDINGS`].
    pub truncated_count: usize,
}

/// Category of a finding about the whole file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileFindingKind {
    /// The file declares no `PIN_MAP_STRING` constant, so no package can be mapped.
    NoPinMap,
    /// The `PHYSICAL_PIN_MAP` default names no declared pin map.
    UnknownDefaultPackage,
}

/// One finding about the whole file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FileFinding {
    pub kind: FileFindingKind,
    pub message: String,
}

/// The read-only preview of a BSDL file: pins, the pin-table preview and each package's mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BsdlPreview {
    pub entity: String,
    pub default_package: Option<String>,
    pub pins: Vec<BsdlPin>,
    /// The generated pin table, as [`Bsdl::pin_table_text`] writes it.
    pub pin_table: String,
    /// The shared pin-table preview of [`Self::pin_table`].
    pub table: Preview,
    pub packages: Vec<PackagePreview>,
    pub findings: Vec<FileFinding>,
}

impl BsdlPreview {
    /// Names of the packages that were not mapped to a footprint, in file order.
    pub fn not_mapped(&self) -> Vec<&str> {
        self.packages.iter().filter(|package| package.package.is_none()).map(|package| package.name.as_str()).collect()
    }

    /// Serialize the preview as the canonical JSON reply of `library.preview_bsdl`.
    pub fn to_json(&self) -> Value {
        let units: BTreeSet<&str> = self.pins.iter().map(|pin| pin.unit.as_str()).collect();
        json!({
            "entity": self.entity,
            "default_package": self.default_package,
            "pin_count": self.pins.len(),
            "unit_count": units.len(),
            "pins": self.pins,
            "pin_table": self.pin_table,
            "preview": self.table.to_json(),
            "packages": self.packages,
            "not_mapped": self.not_mapped(),
            "findings": self.findings,
            "created": false,
            "saved": false,
        })
    }
}

impl Bsdl {
    /// The pins as a tab-separated pin table with a `Number`, `Name`, `Type`, `Unit` and `Side`
    /// header, accepted unchanged by the pin-table preview and symbol generation.
    pub fn pin_table_text(&self) -> String {
        let mut text = String::from("Number\tName\tType\tUnit\tSide\n");
        for pin in &self.pins {
            text.push_str(&format!("{}\t{}\t{}\t{}\t{}\n", pin.number, pin.name, type_spelling(pin.electrical_type), pin.unit, pin.side.as_str()));
        }
        text
    }

    /// Index of the package named `name`, matched case-insensitively.
    fn package_index(&self, name: &str) -> Option<usize> {
        self.packages.iter().position(|package| package.name.eq_ignore_ascii_case(name))
    }

    /// The declared package names for messages.
    fn package_list(&self) -> String {
        if self.packages.is_empty() {
            "no pin maps".into()
        } else {
            self.packages.iter().map(|package| package.name.as_str()).collect::<Vec<_>>().join(", ")
        }
    }

    /// Preview the pins and every package. `footprints` names the footprint for each package to
    /// map, keyed by package name (case-insensitive); every other package is listed as not mapped.
    /// Fails when a key names no declared package or two keys name the same package.
    pub fn preview(&self, footprints: &BTreeMap<String, Arc<FootprintDefinition>>) -> Result<BsdlPreview, String> {
        let mut chosen: BTreeMap<usize, &FootprintDefinition> = BTreeMap::new();
        for (name, footprint) in footprints {
            let index = self.package_index(name).ok_or_else(|| format!("No pin map is named {name}; this file declares {}.", self.package_list()))?;
            if chosen.insert(index, footprint.as_ref()).is_some() {
                return Err(format!("Pin map {} is named more than once in `footprints`.", self.packages[index].name));
            }
        }
        let ports: BTreeMap<String, usize> = self.ports.iter().enumerate().map(|(index, port)| (port.name.to_ascii_uppercase(), index)).collect();
        let packages = self.packages.iter().enumerate().map(|(index, map)| self.review_package(map, &ports, chosen.get(&index).copied())).collect();
        let mut findings = Vec::new();
        if self.packages.is_empty() {
            findings.push(FileFinding {
                kind: FileFindingKind::NoPinMap,
                message: format!("Entity {} declares no PIN_MAP_STRING constant, so no package can be mapped.", self.entity),
            });
        } else if let Some(default) = &self.default_package
            && self.package_index(default).is_none()
        {
            findings.push(FileFinding {
                kind: FileFindingKind::UnknownDefaultPackage,
                message: format!("PHYSICAL_PIN_MAP defaults to {default}, which is not one of {}.", self.package_list()),
            });
        }
        let pin_table = self.pin_table_text();
        let table = super::preview(&pin_table, Delimiter::Tab, true, None);
        Ok(BsdlPreview {
            entity: self.entity.clone(),
            default_package: self.default_package.clone(),
            pins: self.pins.clone(),
            pin_table,
            table,
            packages,
            findings,
        })
    }

    /// Read one package's pin map against the ports and, when named, its footprint.
    fn review_package(&self, map: &PinMapPackage, ports: &BTreeMap<String, usize>, footprint: Option<&FootprintDefinition>) -> PackagePreview {
        let mut findings = Vec::new();
        let mut mapping: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut pads: BTreeSet<String> = BTreeSet::new();
        match parse_pin_map(&map.text) {
            Err(message) => findings.push(package_finding(
                PackageFindingKind::InvalidPinMap,
                None,
                None,
                format!("Pin map {} (line {}): {message}.", map.name, map.line),
            )),
            Ok(entries) => {
                let mut seen: BTreeSet<usize> = BTreeSet::new();
                for entry in entries {
                    let Some(&port_index) = ports.get(&entry.port.to_ascii_uppercase()) else {
                        findings.push(package_finding(
                            PackageFindingKind::UnknownPort,
                            Some(entry.port.as_str()),
                            None,
                            format!("Pin map {} names port {}, which entity {} does not declare.", map.name, entry.port, self.entity),
                        ));
                        continue;
                    };
                    let port = &self.ports[port_index];
                    if !seen.insert(port_index) {
                        findings.push(package_finding(
                            PackageFindingKind::DuplicatePort,
                            Some(port.name.as_str()),
                            None,
                            format!("Pin map {} names port {} more than once.", map.name, port.name),
                        ));
                        continue;
                    }
                    let width = port.width();
                    if port.range.is_some() && entry.pads.len() != width {
                        findings.push(package_finding(
                            PackageFindingKind::PadCountMismatch,
                            Some(port.name.as_str()),
                            None,
                            format!("Port {} has {width} pins, but pin map {} lists {} pads for it.", port.name, map.name, entry.pads.len()),
                        ));
                        continue;
                    }
                    for (element, pad) in entry.pads.iter().enumerate() {
                        if PinNumber::new(pad).is_none() {
                            findings.push(package_finding(
                                PackageFindingKind::InvalidPad,
                                Some(port.name.as_str()),
                                Some(pad.as_str()),
                                format!("Pad {pad} of port {} must be 1 to 8 letters, digits, +, - or _.", port.name),
                            ));
                            continue;
                        }
                        if !pads.insert(pad.clone()) {
                            findings.push(package_finding(
                                PackageFindingKind::PadMappedTwice,
                                Some(port.name.as_str()),
                                Some(pad.as_str()),
                                format!("Pad {pad} is assigned more than once in pin map {}.", map.name),
                            ));
                            continue;
                        }
                        // A single bit may own several pads; a vector bit owns exactly one.
                        let offset = if port.range.is_some() { element } else { 0 };
                        let terminal = self.pins[port.first + offset].number.clone();
                        mapping.entry(terminal).or_default().push(pad.clone());
                    }
                }
                for (index, port) in self.ports.iter().enumerate() {
                    if !seen.contains(&index) {
                        findings.push(package_finding(
                            PackageFindingKind::MissingPort,
                            Some(port.name.as_str()),
                            None,
                            format!("Port {} has no pads in pin map {}.", port.name, map.name),
                        ));
                    }
                }
            }
        }
        let reference =
            footprint.map(|footprint| Reference { library: footprint.library.clone(), id: footprint.id.clone(), revision: footprint.revision });
        if let Some(footprint) = footprint {
            let footprint_pads: BTreeSet<&str> = footprint.pads.iter().map(|pad| pad.number.as_str()).collect();
            for pad in &pads {
                if !footprint_pads.contains(pad.as_str()) {
                    findings.push(package_finding(
                        PackageFindingKind::UnknownPad,
                        None,
                        Some(pad.as_str()),
                        format!("Pad {pad} of pin map {} does not exist on footprint {}/{}.", map.name, footprint.library, footprint.id),
                    ));
                }
            }
            for pad in &footprint_pads {
                if !pads.contains(*pad) {
                    findings.push(package_finding(
                        PackageFindingKind::UnmappedPad,
                        None,
                        Some(*pad),
                        format!("Footprint pad {pad} is not assigned by pin map {}.", map.name),
                    ));
                }
            }
        }
        let mut package = None;
        if findings.is_empty()
            && let Some(reference) = &reference
        {
            let candidate =
                Package { name: map.name.clone(), footprint: reference.clone(), mapping: mapping.clone(), unconnected_pads: Vec::new(), model: None };
            match candidate.validate() {
                Ok(()) => package = Some(candidate),
                Err(message) => {
                    findings.push(package_finding(PackageFindingKind::InvalidPackage, None, None, format!("Package {}: {message}", map.name)))
                }
            }
        }
        let status = if !findings.is_empty() {
            PackageStatus::Findings
        } else if package.is_some() {
            PackageStatus::Mapped
        } else {
            PackageStatus::NotMapped
        };
        let truncated_count = findings.len().saturating_sub(MAX_PACKAGE_FINDINGS);
        findings.truncate(MAX_PACKAGE_FINDINGS);
        PackagePreview {
            name: map.name.clone(),
            line: map.line,
            pad_count: pads.len(),
            mapped_terminal_count: mapping.len(),
            mapping,
            status,
            footprint: reference,
            package,
            findings,
            truncated_count,
        }
    }
}

/// Build one package finding.
fn package_finding(kind: PackageFindingKind, port: Option<&str>, pad: Option<&str>, message: String) -> PackageFinding {
    PackageFinding { kind, port: port.map(str::to_owned), pad: pad.map(str::to_owned), message }
}

/// Parse a BSDL file. Fails on text over [`MAX_BYTES`], a lexical error, a missing entity, `end`
/// or port list, an unsupported port mode or type, an empty vector range, more than
/// [`MAX_TERMINALS`] pins, a pin name longer than [`MAX_PIN_NAME_CHARS`] characters including
/// any vector index, a repeated port or pin map, or more than [`MAX_PACKAGES`] pin maps.
pub fn parse(text: &str) -> Result<Bsdl, String> {
    if text.len() > MAX_BYTES {
        return Err(format!("BSDL text is {} bytes; at most {MAX_BYTES} bytes (1 MiB) are read.", text.len()));
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut parser = Parser::new(lex(text)?);
    while !parser.at_word("entity") {
        if parser.bump().is_none() {
            return Err("No `entity` declaration was found; this is not a BSDL file.".into());
        }
    }
    parser.pos += 1;
    let entity = parser.expect_ident("the entity name after `entity`")?;
    parser.expect_word("is", "after the entity name")?;
    let mut default_package = None;
    let mut ports: Vec<Port> = Vec::new();
    let mut port_clause = false;
    let mut packages: Vec<PinMapPackage> = Vec::new();
    loop {
        let line = parser.line();
        let word = match parser.peek() {
            None => return Err(format!("Line {line}: entity {entity} has no `end`.")),
            Some(Token::Ident(word)) => word.to_ascii_lowercase(),
            Some(_) => String::new(),
        };
        match word.as_str() {
            "end" => break,
            "generic" => {
                parser.pos += 1;
                if let Some(name) = parse_generic(&mut parser)? {
                    default_package = Some(name);
                }
            }
            "port" => {
                parser.pos += 1;
                if port_clause {
                    return Err(format!("Line {line}: entity {entity} has more than one port list."));
                }
                port_clause = true;
                parse_ports(&mut parser, &mut ports)?;
            }
            "constant" => {
                parser.pos += 1;
                if let Some(package) = parse_constant(&mut parser, line)? {
                    if packages.iter().any(|known| known.name.eq_ignore_ascii_case(&package.name)) {
                        return Err(format!("Line {line}: pin map {} is declared twice.", package.name));
                    }
                    if packages.len() == MAX_PACKAGES {
                        return Err(format!("Line {line}: a BSDL file may declare at most {MAX_PACKAGES} pin maps."));
                    }
                    packages.push(package);
                }
            }
            _ => parser.skip_statement()?,
        }
    }
    if ports.is_empty() {
        return Err(format!("Entity {entity} declares no ports."));
    }
    let mut pins = Vec::new();
    for port in &ports {
        let electrical_type = port.mode.electrical_type(&port.name);
        for element in 0..port.width() {
            let index = port.index(element);
            let name = match index {
                Some(index) => format!("{}[{index}]", port.name),
                None => port.name.clone(),
            };
            if name.chars().count() > MAX_PIN_NAME_CHARS {
                return Err(format!("BSDL pin name `{name}` exceeds the pin table limit of {MAX_PIN_NAME_CHARS} characters."));
            }
            pins.push(BsdlPin {
                number: (pins.len() + 1).to_string(),
                name,
                port: port.name.clone(),
                index,
                mode: port.mode,
                electrical_type,
                unit: String::new(),
                side: PinSide::Left,
            });
        }
    }
    assign_units(&mut pins);
    Ok(Bsdl { entity, default_package, pins, packages, ports })
}

/// Parse a BSDL file and write its pins as a pin table; see [`Bsdl::pin_table_text`].
pub fn pin_table_text(text: &str) -> Result<String, String> {
    Ok(parse(text)?.pin_table_text())
}

/// Parse a BSDL file and preview it; see [`Bsdl::preview`].
pub fn preview(text: &str, footprints: &BTreeMap<String, Arc<FootprintDefinition>>) -> Result<BsdlPreview, String> {
    parse(text)?.preview(footprints)
}

/// Group pins into units and sides. Up to [`PINS_PER_UNIT`] pins form the one default unit;
/// more are split in declaration order into units `part-1`, `part-2`, ... of that size. Inputs,
/// power inputs, passive and no-connect pins go on the left and the rest on the right; a side
/// over [`MAX_PINS_PER_LONE_SIDE`] passes its last pins to the other side, so each unit fits.
fn assign_units(pins: &mut [BsdlPin]) {
    let split = pins.len() > PINS_PER_UNIT;
    for (chunk_index, chunk) in pins.chunks_mut(PINS_PER_UNIT).enumerate() {
        let unit = if split { format!("part-{}", chunk_index + 1) } else { DEFAULT_UNIT.to_owned() };
        let (mut left, mut right): (Vec<usize>, Vec<usize>) = (0..chunk.len()).partition(|&index| {
            matches!(
                chunk[index].electrical_type,
                ElectricalType::Input | ElectricalType::PowerIn | ElectricalType::Passive | ElectricalType::NoConnect | ElectricalType::Unspecified
            )
        });
        if left.len() > MAX_PINS_PER_LONE_SIDE {
            right.extend(left.split_off(MAX_PINS_PER_LONE_SIDE));
        }
        if right.len() > MAX_PINS_PER_LONE_SIDE {
            left.extend(right.split_off(MAX_PINS_PER_LONE_SIDE));
        }
        for index in left {
            chunk[index].side = PinSide::Left;
        }
        for index in right {
            chunk[index].side = PinSide::Right;
        }
        for pin in chunk.iter_mut() {
            pin.unit.clone_from(&unit);
        }
    }
}

/// A VHDL token of the subset BSDL uses.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Ident(String),
    Number(String),
    Str(String),
    /// `:=`
    Assign,
    Punct(char),
}

/// A token and the 1-based line it starts on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lexed {
    token: Token,
    line: usize,
}

/// Split BSDL text into tokens, dropping `--` comments. A string may not span lines; `""`
/// inside a string is one quote.
fn lex(text: &str) -> Result<Vec<Lexed>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut line = 1;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        let token = if c == '"' {
            let mut value = String::new();
            i += 1;
            loop {
                match chars.get(i) {
                    None | Some('\n' | '\r') => return Err(format!("Line {line}: unterminated string.")),
                    Some('"') if chars.get(i + 1) == Some(&'"') => {
                        value.push('"');
                        i += 2;
                    }
                    Some('"') => {
                        i += 1;
                        break;
                    }
                    Some(&other) => {
                        value.push(other);
                        i += 1;
                    }
                }
            }
            Token::Str(value)
        } else if c.is_ascii_alphabetic() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            Token::Ident(chars[start..i].iter().collect())
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() {
                let next = chars[i];
                let exponent_sign = matches!(next, '+' | '-') && matches!(chars[i - 1], 'e' | 'E');
                if next.is_ascii_alphanumeric() || matches!(next, '_' | '.' | '#') || exponent_sign {
                    i += 1;
                } else {
                    break;
                }
            }
            Token::Number(chars[start..i].iter().collect())
        } else if c == ':' && chars.get(i + 1) == Some(&'=') {
            i += 2;
            Token::Assign
        } else {
            i += 1;
            Token::Punct(c)
        };
        tokens.push(Lexed { token, line });
    }
    Ok(tokens)
}

/// A cursor over lexed tokens.
struct Parser {
    tokens: Vec<Lexed>,
    pos: usize,
    /// Line of the last token, reported for errors at the end of the text.
    last_line: usize,
}

impl Parser {
    fn new(tokens: Vec<Lexed>) -> Self {
        let last_line = tokens.last().map_or(1, |lexed| lexed.line);
        Self { tokens, pos: 0, last_line }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos).map(|lexed| &lexed.token)
    }

    /// Line of the next token, or of the last one at the end of the text.
    fn line(&self) -> usize {
        self.tokens.get(self.pos).map_or(self.last_line, |lexed| lexed.line)
    }

    fn bump(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos)?.token.clone();
        self.pos += 1;
        Some(token)
    }

    fn at_word(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Token::Ident(found)) if found.eq_ignore_ascii_case(word))
    }

    fn eat_punct(&mut self, c: char) -> bool {
        let found = self.peek() == Some(&Token::Punct(c));
        if found {
            self.pos += 1;
        }
        found
    }

    fn expect_punct(&mut self, c: char, context: &str) -> Result<(), String> {
        if self.eat_punct(c) { Ok(()) } else { Err(format!("Line {}: expected `{c}` {context}.", self.line())) }
    }

    fn expect_word(&mut self, word: &str, context: &str) -> Result<(), String> {
        if self.at_word(word) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("Line {}: expected `{word}` {context}.", self.line()))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, String> {
        let line = self.line();
        match self.bump() {
            // Identifiers can be repeated in every vector element and package diagnostic.
            Some(Token::Ident(word)) if word.len() > MAX_PACKAGE_NAME_CHARS => Err(format!("Line {line}: {what} exceeds 64 characters.")),
            Some(Token::Ident(word)) => Ok(word),
            _ => Err(format!("Line {line}: expected {what}.")),
        }
    }

    fn expect_number(&mut self, what: &str) -> Result<u32, String> {
        let line = self.line();
        match self.bump() {
            Some(Token::Number(text)) => text.parse().map_err(|_| format!("Line {line}: {what} must be a whole number, not {text}.")),
            _ => Err(format!("Line {line}: expected {what}.")),
        }
    }

    /// Skip a statement this reader does not need, up to its `;` outside parentheses.
    fn skip_statement(&mut self) -> Result<(), String> {
        let line = self.line();
        let mut depth = 0usize;
        while let Some(token) = self.bump() {
            match token {
                Token::Punct('(') => depth += 1,
                Token::Punct(')') => depth = depth.saturating_sub(1),
                Token::Punct(';') if depth == 0 => return Ok(()),
                _ => {}
            }
        }
        Err(format!("Line {line}: statement has no closing `;`."))
    }
}

/// Read a `generic (...);` clause after `generic` and return the `PHYSICAL_PIN_MAP` default.
fn parse_generic(parser: &mut Parser) -> Result<Option<String>, String> {
    let line = parser.line();
    parser.expect_punct('(', "after `generic`")?;
    let start = parser.pos;
    let mut depth = 1usize;
    while depth > 0 {
        match parser.bump() {
            None => return Err(format!("Line {line}: the generic list is not closed.")),
            Some(Token::Punct('(')) => depth += 1,
            Some(Token::Punct(')')) => depth -= 1,
            Some(_) => {}
        }
    }
    let mut default = None;
    let inner = &parser.tokens[start..parser.pos - 1];
    for declaration in inner.split(|token| token.token == Token::Punct(';')) {
        if !declaration.iter().any(|item| matches!(&item.token, Token::Ident(word) if word.eq_ignore_ascii_case("PHYSICAL_PIN_MAP"))) {
            continue;
        }
        if let Some(assign) = declaration.iter().position(|next| next.token == Token::Assign)
            && let Some(Lexed { token: Token::Str(value), .. }) = declaration.get(assign + 1)
        {
            default = Some(value.trim().to_owned());
        }
    }
    parser.expect_punct(';', "after the generic list")?;
    Ok(default)
}

/// Read a `port (...);` clause after `port`, appending its ports in declaration order.
fn parse_ports(parser: &mut Parser, ports: &mut Vec<Port>) -> Result<(), String> {
    parser.expect_punct('(', "after `port`")?;
    let mut total = 0usize;
    loop {
        let line = parser.line();
        let mut names = vec![parser.expect_ident("a port name")?];
        while parser.eat_punct(',') {
            names.push(parser.expect_ident("a port name after `,`")?);
        }
        parser.expect_punct(':', "after the port names")?;
        let mode_line = parser.line();
        let mode_word = parser.expect_ident("a port mode")?;
        let mode = PortMode::parse(&mode_word)
            .ok_or_else(|| format!("Line {mode_line}: port mode must be in, out, inout, buffer or linkage, not {mode_word}."))?;
        let type_line = parser.line();
        let type_word = parser.expect_ident("a port type")?;
        let range = if type_word.eq_ignore_ascii_case("bit") {
            None
        } else if type_word.eq_ignore_ascii_case("bit_vector") {
            parser.expect_punct('(', "after `bit_vector`")?;
            let left = parser.expect_number("a bit_vector bound")?;
            let direction_line = parser.line();
            let direction = parser.expect_ident("`to` or `downto`")?;
            let right = parser.expect_number("a bit_vector bound")?;
            parser.expect_punct(')', "after the bit_vector range")?;
            let ascending = if direction.eq_ignore_ascii_case("to") {
                true
            } else if direction.eq_ignore_ascii_case("downto") {
                false
            } else {
                return Err(format!("Line {direction_line}: expected `to` or `downto`, not {direction}."));
            };
            if (ascending && left > right) || (!ascending && left < right) {
                return Err(format!("Line {type_line}: bit_vector({left} {direction} {right}) is an empty range."));
            }
            Some((left, right))
        } else {
            return Err(format!("Line {type_line}: port type must be bit or bit_vector, not {type_word}."));
        };
        for name in names {
            if ports.iter().any(|port| port.name.eq_ignore_ascii_case(&name)) {
                return Err(format!("Line {line}: port {name} is declared twice."));
            }
            let port = Port { name, mode, range, first: total };
            total = total.saturating_add(port.width());
            if total > MAX_TERMINALS {
                return Err(format!("Line {line}: the ports declare more than {MAX_TERMINALS} pins."));
            }
            ports.push(port);
        }
        if parser.eat_punct(';') {
            continue;
        }
        parser.expect_punct(')', "or `;` after a port declaration")?;
        break;
    }
    parser.expect_punct(';', "after the port list")
}

/// Read a `constant` declaration after `constant`. A `PIN_MAP_STRING` constant is returned with
/// its `&`-joined strings; any other constant is skipped.
fn parse_constant(parser: &mut Parser, line: usize) -> Result<Option<PinMapPackage>, String> {
    let start = parser.pos;
    let name = parser.expect_ident("a constant name")?;
    if !parser.eat_punct(':') || !parser.at_word("PIN_MAP_STRING") {
        parser.pos = start;
        parser.skip_statement()?;
        return Ok(None);
    }
    parser.pos += 1;
    if parser.peek() != Some(&Token::Assign) {
        return Err(format!("Line {}: expected `:=` after pin map {name}.", parser.line()));
    }
    parser.pos += 1;
    let mut text = String::new();
    loop {
        let string_line = parser.line();
        match parser.bump() {
            Some(Token::Str(part)) => text.push_str(&part),
            _ => return Err(format!("Line {string_line}: pin map {name} must be a string or strings joined by `&`.")),
        }
        if !parser.eat_punct('&') {
            break;
        }
    }
    parser.expect_punct(';', &format!("after pin map {name}"))?;
    Ok(Some(PinMapPackage { name, line, text }))
}

/// One `port:pads` entry of a pin-map string.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MapEntry {
    port: String,
    pads: Vec<String>,
}

/// A lexical piece of a pin-map string.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Word(String),
    Colon,
    Comma,
    Open,
    Close,
}

/// Parse a pin-map string: comma-separated `port:pad` or `port:(pad, pad, ...)` entries. A
/// trailing comma is allowed; an empty map is not.
fn parse_pin_map(text: &str) -> Result<Vec<MapEntry>, String> {
    let mut pieces = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ':' => pieces.push(Piece::Colon),
            ',' => pieces.push(Piece::Comma),
            '(' => pieces.push(Piece::Open),
            ')' => pieces.push(Piece::Close),
            c if c.is_whitespace() => {}
            c if c.is_ascii_alphanumeric() || c == '_' => {
                let mut word = String::from(c);
                while let Some(&next) = chars.peek() {
                    if !(next.is_ascii_alphanumeric() || next == '_') {
                        break;
                    }
                    word.push(next);
                    chars.next();
                }
                pieces.push(Piece::Word(word));
            }
            other => return Err(format!("unexpected character {other:?}")),
        }
    }
    let mut entries = Vec::new();
    let mut pieces = pieces.into_iter();
    loop {
        let port = match pieces.next() {
            None => break,
            Some(Piece::Word(port)) => port,
            Some(_) => return Err("expected a port name".into()),
        };
        if pieces.next() != Some(Piece::Colon) {
            return Err(format!("expected `:` after port {port}"));
        }
        let pads = match pieces.next() {
            Some(Piece::Word(pad)) => vec![pad],
            Some(Piece::Open) => {
                let mut pads = Vec::new();
                loop {
                    match pieces.next() {
                        Some(Piece::Word(pad)) => pads.push(pad),
                        _ => return Err(format!("expected a pad in the list of port {port}")),
                    }
                    match pieces.next() {
                        Some(Piece::Comma) => {}
                        Some(Piece::Close) => break,
                        _ => return Err(format!("expected `,` or `)` in the list of port {port}")),
                    }
                }
                pads
            }
            _ => return Err(format!("expected a pad or a pad list after port {port}")),
        };
        entries.push(MapEntry { port: port.clone(), pads });
        match pieces.next() {
            None => break,
            Some(Piece::Comma) => {}
            Some(_) => return Err(format!("expected `,` after the pads of port {port}")),
        }
    }
    if entries.is_empty() {
        return Err("the pin map is empty".into());
    }
    Ok(entries)
}

/// JSON Schema of the `footprints` parameter of `library.preview_bsdl`.
pub fn footprints_schema() -> Value {
    let id = json!({"type":"string","minLength":1,"maxLength":64});
    json!({
        "type": "object",
        "maxProperties": MAX_PACKAGES,
        "additionalProperties": {
            "type": "object",
            "additionalProperties": false,
            "required": ["library", "id", "revision"],
            "properties": {
                "library": id,
                "id": id,
                "revision": {"type":"integer","minimum":1,"maximum":u32::MAX},
            },
        },
    })
}

/// Check a `footprints` value: at most [`MAX_PACKAGES`] package names of 1 to 64 characters,
/// each naming exactly a `library`, `id` and positive 32-bit `revision`.
pub fn validate_footprints_value(value: &Value) -> Result<BTreeMap<String, Reference>, &'static str> {
    const SHAPE: &str = "must map package names to exact footprint references {library, id, revision}";
    let object = value.as_object().ok_or(SHAPE)?;
    if object.len() > MAX_PACKAGES {
        return Err("must name at most 64 packages");
    }
    let mut footprints = BTreeMap::new();
    for (name, reference) in object {
        if name.is_empty() || name.chars().count() > MAX_PACKAGE_NAME_CHARS {
            return Err("package names must be 1 to 64 characters");
        }
        let fields = reference.as_object().filter(|fields| fields.len() == 3).ok_or(SHAPE)?;
        let library = fields.get("library").and_then(Value::as_str).filter(|library| valid_id(library)).ok_or(SHAPE)?;
        let id = fields.get("id").and_then(Value::as_str).filter(|id| valid_id(id)).ok_or(SHAPE)?;
        let revision =
            fields.get("revision").and_then(Value::as_u64).and_then(|revision| u32::try_from(revision).ok()).filter(|&revision| revision > 0);
        let revision = revision.ok_or(SHAPE)?;
        footprints.insert(name.clone(), Reference { library: library.to_owned(), id: id.to_owned(), revision });
    }
    Ok(footprints)
}

/// Execute `library.preview_bsdl` from validated parameters, resolving each named footprint
/// from the loaded libraries by its exact revision. Changes nothing.
pub(crate) fn preview_from_params(params: &Value, libraries: &Catalog) -> Result<Value, String> {
    let text = params.get("text").and_then(Value::as_str).ok_or("BSDL `text` is required.")?;
    let references = match params.get("footprints") {
        Some(value) if !value.is_null() => validate_footprints_value(value).map_err(|error| format!("`footprints` {error}."))?,
        _ => BTreeMap::new(),
    };
    let bsdl = parse(text)?;
    let mut footprints = BTreeMap::new();
    for (package, reference) in references {
        let footprint = libraries.footprint(&reference.library, &reference.id, reference.revision).ok_or_else(|| {
            format!("Unavailable Footprint {}/{} revision {} for pin map {package}.", reference.library, reference.id, reference.revision)
        })?;
        footprints.insert(package, footprint);
    }
    Ok(bsdl.preview(&footprints)?.to_json())
}

#[cfg(test)]
mod tests;
