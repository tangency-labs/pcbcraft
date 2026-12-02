//! Default symmetric ERC pin-type and hierarchical-interface conflict table.
//!
//! Each axis of the table covers all 11 schematic pin [`ElectricalType`] values plus the 5
//! hierarchical interface [`Direction`] values (16 connection kinds, 136 unordered pairs).
//! Every cell holds [`ConflictSeverity::Ok`], [`ConflictSeverity::Warning`] or
//! [`ConflictSeverity::Error`], and every non-`ok` default cell carries a documented reason
//! matching `docs/schematic/erc-pin-conflict-table.md`.
//!
//! A pairwise table checks only what happens when two connection kinds share a net; net-level
//! rules (such as undriven nets, missing pull-up/pull-down resistors on open-collector or
//! open-emitter nets, unpowered `power_in` rails and external supply declarations) belong to
//! separate ERC rules rather than pairwise cells.

use crate::hierarchy::Direction;
use crate::schematic::ElectricalType;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

/// One axis of the symmetric ERC pin-type conflict table: either a component pin's electrical
/// type or a hierarchical sheet interface's direction.
///
/// Interface directions are judged from the net on the parent side of a sheet symbol
/// ([`crate::hierarchy::SheetPin`]): an `Input` interface receives a signal into the child sheet,
/// and an `Output` interface drives the parent net. Callers inspecting a child-side
/// [`crate::hierarchy::Label`] can convert its direction with
/// [`Self::from_hierarchical_label`], which swaps `Input` and `Output` to reflect the net-facing
/// role on the child sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionKind {
    /// A component symbol pin's declared electrical type.
    Pin(ElectricalType),
    /// A hierarchical sheet interface's electrical direction (parent-side orientation).
    Interface(Direction),
}

impl ConnectionKind {
    /// Total number of connection kinds along each axis of the square conflict table.
    pub const COUNT: usize = 16;

    /// All 11 pin electrical types in canonical table order.
    pub const PIN_TYPES: [ElectricalType; 11] = [
        ElectricalType::Passive,
        ElectricalType::Input,
        ElectricalType::Output,
        ElectricalType::Bidirectional,
        ElectricalType::PowerIn,
        ElectricalType::PowerOut,
        ElectricalType::Unspecified,
        ElectricalType::TriState,
        ElectricalType::OpenCollector,
        ElectricalType::OpenEmitter,
        ElectricalType::NoConnect,
    ];

    /// All 5 hierarchical interface directions in canonical table order.
    pub const INTERFACE_DIRECTIONS: [Direction; 5] = Direction::ALL;

    /// Every row/column kind of the conflict table, in stable canonical order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Pin(ElectricalType::Passive),
        Self::Pin(ElectricalType::Input),
        Self::Pin(ElectricalType::Output),
        Self::Pin(ElectricalType::Bidirectional),
        Self::Pin(ElectricalType::PowerIn),
        Self::Pin(ElectricalType::PowerOut),
        Self::Pin(ElectricalType::Unspecified),
        Self::Pin(ElectricalType::TriState),
        Self::Pin(ElectricalType::OpenCollector),
        Self::Pin(ElectricalType::OpenEmitter),
        Self::Pin(ElectricalType::NoConnect),
        Self::Interface(Direction::Input),
        Self::Interface(Direction::Output),
        Self::Interface(Direction::Bidirectional),
        Self::Interface(Direction::TriState),
        Self::Interface(Direction::Passive),
    ];

    /// Map a parent-side sheet pin's direction directly to its table kind.
    pub fn from_sheet_pin(direction: Direction) -> Self {
        Self::Interface(direction)
    }

    /// Map a child-side hierarchical label's direction to its net-facing table kind.
    ///
    /// An `Input` label feeds the child net (behaving like an `Output` interface on that net),
    /// while an `Output` label drains the child net (behaving like an `Input` interface on that
    /// net). Symmetric directions (`Bidirectional`, `TriState`, `Passive`) are unchanged.
    pub fn from_hierarchical_label(direction: Direction) -> Self {
        let net_facing = match direction {
            Direction::Input => Direction::Output,
            Direction::Output => Direction::Input,
            Direction::Bidirectional => Direction::Bidirectional,
            Direction::TriState => Direction::TriState,
            Direction::Passive => Direction::Passive,
        };
        Self::Interface(net_facing)
    }

    /// Whether this kind represents a component symbol pin rather than a hierarchical interface.
    pub fn is_pin(self) -> bool {
        matches!(self, Self::Pin(_))
    }

    /// Whether this kind represents a hierarchical sheet interface rather than a component pin.
    pub fn is_interface(self) -> bool {
        matches!(self, Self::Interface(_))
    }

    /// Stable zero-based row/column index (`0..Self::COUNT`), matching [`Self::ALL`].
    pub fn index(self) -> usize {
        match self {
            Self::Pin(ElectricalType::Passive) => 0,
            Self::Pin(ElectricalType::Input) => 1,
            Self::Pin(ElectricalType::Output) => 2,
            Self::Pin(ElectricalType::Bidirectional) => 3,
            Self::Pin(ElectricalType::PowerIn) => 4,
            Self::Pin(ElectricalType::PowerOut) => 5,
            Self::Pin(ElectricalType::Unspecified) => 6,
            Self::Pin(ElectricalType::TriState) => 7,
            Self::Pin(ElectricalType::OpenCollector) => 8,
            Self::Pin(ElectricalType::OpenEmitter) => 9,
            Self::Pin(ElectricalType::NoConnect) => 10,
            Self::Interface(Direction::Input) => 11,
            Self::Interface(Direction::Output) => 12,
            Self::Interface(Direction::Bidirectional) => 13,
            Self::Interface(Direction::TriState) => 14,
            Self::Interface(Direction::Passive) => 15,
        }
    }

    /// Stable machine spelling used in reports, commands and project storage.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pin(kind) => kind.as_str(),
            Self::Interface(Direction::Input) => "interface_input",
            Self::Interface(Direction::Output) => "interface_output",
            Self::Interface(Direction::Bidirectional) => "interface_bidirectional",
            Self::Interface(Direction::TriState) => "interface_tri_state",
            Self::Interface(Direction::Passive) => "interface_passive",
        }
    }

    /// Parse an exact canonical spelling returned by [`Self::as_str`]. Returns `None` for any
    /// unknown name, whitespace or non-canonical casing.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "passive" => Some(Self::Pin(ElectricalType::Passive)),
            "input" => Some(Self::Pin(ElectricalType::Input)),
            "output" => Some(Self::Pin(ElectricalType::Output)),
            "bidirectional" => Some(Self::Pin(ElectricalType::Bidirectional)),
            "power_in" => Some(Self::Pin(ElectricalType::PowerIn)),
            "power_out" => Some(Self::Pin(ElectricalType::PowerOut)),
            "unspecified" => Some(Self::Pin(ElectricalType::Unspecified)),
            "tri_state" => Some(Self::Pin(ElectricalType::TriState)),
            "open_collector" => Some(Self::Pin(ElectricalType::OpenCollector)),
            "open_emitter" => Some(Self::Pin(ElectricalType::OpenEmitter)),
            "no_connect" => Some(Self::Pin(ElectricalType::NoConnect)),
            "interface_input" => Some(Self::Interface(Direction::Input)),
            "interface_output" => Some(Self::Interface(Direction::Output)),
            "interface_bidirectional" => Some(Self::Interface(Direction::Bidirectional)),
            "interface_tri_state" => Some(Self::Interface(Direction::TriState)),
            "interface_passive" => Some(Self::Interface(Direction::Passive)),
            _ => None,
        }
    }

    /// Plain display label for reports and documentation.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pin(ElectricalType::Passive) => "Passive",
            Self::Pin(ElectricalType::Input) => "Input",
            Self::Pin(ElectricalType::Output) => "Output",
            Self::Pin(ElectricalType::Bidirectional) => "Bidirectional",
            Self::Pin(ElectricalType::PowerIn) => "Power input",
            Self::Pin(ElectricalType::PowerOut) => "Power output",
            Self::Pin(ElectricalType::Unspecified) => "Unspecified",
            Self::Pin(ElectricalType::TriState) => "Tri-state",
            Self::Pin(ElectricalType::OpenCollector) => "Open collector",
            Self::Pin(ElectricalType::OpenEmitter) => "Open emitter",
            Self::Pin(ElectricalType::NoConnect) => "No connect",
            Self::Interface(Direction::Input) => "Interface input",
            Self::Interface(Direction::Output) => "Interface output",
            Self::Interface(Direction::Bidirectional) => "Interface bidirectional",
            Self::Interface(Direction::TriState) => "Interface tri-state",
            Self::Interface(Direction::Passive) => "Interface passive",
        }
    }
}

impl From<ElectricalType> for ConnectionKind {
    /// Wrap a symbol pin's electrical type as a conflict-table axis kind.
    fn from(kind: ElectricalType) -> Self {
        Self::Pin(kind)
    }
}

impl Ord for ConnectionKind {
    /// Order by canonical table index so sorted maps and keys are deterministic.
    fn cmp(&self, other: &Self) -> Ordering {
        self.index().cmp(&other.index())
    }
}

impl PartialOrd for ConnectionKind {
    /// Total order delegating to [`Ord::cmp`].
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Hash for ConnectionKind {
    /// Hash the canonical table index consistently with [`Eq`].
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.index().hash(state);
    }
}

impl Serialize for ConnectionKind {
    /// Serialize as the canonical `snake_case` spelling from [`Self::as_str`].
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ConnectionKind {
    /// Deserialize only an exact canonical spelling accepted by [`Self::parse`].
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom(format!("unknown ERC connection kind `{text}`")))
    }
}

/// Severity assigned to one cell of the pin-type conflict table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConflictSeverity {
    /// Connection is allowed and produces no ERC finding.
    Ok,
    /// Connection is suspicious and produces an ERC warning.
    Warning,
    /// Connection is invalid and produces an ERC error.
    Error,
}

impl ConflictSeverity {
    /// All three severities in ascending order (`ok`, `warning`, `error`).
    pub const ALL: [Self; 3] = [Self::Ok, Self::Warning, Self::Error];

    /// Stable machine spelling used in reports, commands and project storage.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }

    /// Parse an exact canonical severity spelling (`ok`, `warning`, `error`).
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "ok" => Some(Self::Ok),
            "warning" => Some(Self::Warning),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    /// Advance to the next severity in the editor cycle (`ok` -> `warning` -> `error` -> `ok`).
    pub fn next(self) -> Self {
        match self {
            Self::Ok => Self::Warning,
            Self::Warning => Self::Error,
            Self::Error => Self::Ok,
        }
    }
}

impl Serialize for ConflictSeverity {
    /// Serialize as the canonical `snake_case` spelling from [`Self::as_str`].
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ConflictSeverity {
    /// Deserialize only an exact canonical spelling accepted by [`Self::parse`].
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom(format!("unknown ERC conflict severity `{text}`")))
    }
}

/// Canonical unordered pair of connection kinds identifying one symmetric cell of the conflict
/// table. Always ordered with `first <= second`, so `(a, b)` and `(b, a)` map to the same pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConflictPair {
    first: ConnectionKind,
    second: ConnectionKind,
}

impl ConflictPair {
    /// Total number of unordered cells in the symmetric 16x16 table (`16 * 17 / 2 = 136`).
    pub const COUNT: usize = ConnectionKind::COUNT * (ConnectionKind::COUNT + 1) / 2;

    /// Construct the canonical symmetric pair for `a` and `b`.
    pub fn new(a: ConnectionKind, b: ConnectionKind) -> Self {
        if a.index() <= b.index() { Self { first: a, second: b } } else { Self { first: b, second: a } }
    }

    /// The lower-indexed connection kind in canonical order.
    pub fn first(self) -> ConnectionKind {
        self.first
    }

    /// The higher-indexed connection kind in canonical order.
    pub fn second(self) -> ConnectionKind {
        self.second
    }

    /// Stable text key `<first>:<second>` for diffable project storage and finding metadata.
    pub fn key(self) -> String {
        format!("{}:{}", self.first.as_str(), self.second.as_str())
    }

    /// Parse a `<left>:<right>` key into its canonical symmetric pair. Returns `None` if the
    /// separator is missing, extra separators appear or either kind is unknown.
    pub fn parse_key(text: &str) -> Option<Self> {
        let (left, right) = text.split_once(':')?;
        let a = ConnectionKind::parse(left)?;
        let b = ConnectionKind::parse(right)?;
        Some(Self::new(a, b))
    }

    /// Enumerate all 136 unordered cells in canonical `(first, second)` order.
    pub fn all() -> impl Iterator<Item = Self> {
        ConnectionKind::ALL
            .into_iter()
            .enumerate()
            .flat_map(|(i, first)| ConnectionKind::ALL.into_iter().skip(i).map(move |second| Self { first, second }))
    }
}

/// One default cell of the conflict table, pairing its default severity with the documented
/// rationale whenever that severity is not [`ConflictSeverity::Ok`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultCell {
    /// Canonical unordered pair of connection kinds for this cell.
    pub pair: ConflictPair,
    /// Documented default severity for [`Self::pair`].
    pub severity: ConflictSeverity,
    /// Documented rationale when `severity != ConflictSeverity::Ok`; `None` for allowed cells.
    pub reason: Option<&'static str>,
}

/// Symmetric 16x16 ERC pin-type and hierarchical-interface conflict table.
///
/// Every lookup is symmetric (`get(a, b) == get(b, a)`), and edits update both mirror cells
/// together so asymmetry cannot arise. [`Self::defaults`] and [`Self::reset_to_defaults`]
/// restore the exact documented default matrix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictTable {
    cells: [[ConflictSeverity; ConnectionKind::COUNT]; ConnectionKind::COUNT],
}

impl Default for ConflictTable {
    /// Return the documented default conflict table.
    fn default() -> Self {
        Self::defaults()
    }
}

impl ConflictTable {
    /// Build the documented default conflict table from the canonical default-cell definitions.
    pub fn defaults() -> Self {
        let mut table = Self { cells: [[ConflictSeverity::Ok; ConnectionKind::COUNT]; ConnectionKind::COUNT] };
        for cell in Self::default_cells() {
            table.set(cell.pair.first(), cell.pair.second(), cell.severity);
        }
        table
    }

    /// Look up the configured severity for `a` meeting `b` on one electrical net.
    /// Always symmetric: `get(a, b) == get(b, a)`.
    pub fn get(&self, a: ConnectionKind, b: ConnectionKind) -> ConflictSeverity {
        self.cells.get(a.index()).and_then(|row| row.get(b.index())).copied().unwrap_or(ConflictSeverity::Ok)
    }

    /// Set the severity for `a` meeting `b` (and symmetrically `b` meeting `a`).
    pub fn set(&mut self, a: ConnectionKind, b: ConnectionKind, severity: ConflictSeverity) {
        if let Some(cell) = self.cells.get_mut(a.index()).and_then(|row| row.get_mut(b.index())) {
            *cell = severity;
        }
        if let Some(cell) = self.cells.get_mut(b.index()).and_then(|row| row.get_mut(a.index())) {
            *cell = severity;
        }
    }

    /// Restore every cell to the exact documented default table.
    pub fn reset_to_defaults(&mut self) {
        *self = Self::defaults();
    }

    /// Whether every cell currently matches [`Self::defaults`].
    pub fn is_default(&self) -> bool {
        *self == Self::defaults()
    }

    /// Iterate over all 136 canonical cells in deterministic order.
    pub fn cells(&self) -> impl Iterator<Item = (ConflictPair, ConflictSeverity)> + '_ {
        ConflictPair::all().map(|pair| (pair, self.get(pair.first(), pair.second())))
    }

    /// Return only the cells that differ from [`Self::defaults`], sorted by canonical pair.
    /// Intended for compact, diffable project-file storage.
    pub fn overrides(&self) -> BTreeMap<ConflictPair, ConflictSeverity> {
        let defaults = Self::defaults();
        self.cells().filter(|&(pair, severity)| defaults.get(pair.first(), pair.second()) != severity).collect()
    }

    /// Build a table by starting from [`Self::defaults`] and applying a sorted set of overrides.
    pub fn from_overrides(overrides: &BTreeMap<ConflictPair, ConflictSeverity>) -> Self {
        let mut table = Self::defaults();
        for (&pair, &severity) in overrides {
            table.set(pair.first(), pair.second(), severity);
        }
        table
    }

    /// Look up the documented default cell (severity and rationale) for `a` meeting `b`.
    pub fn default_cell(a: ConnectionKind, b: ConnectionKind) -> DefaultCell {
        let pair = ConflictPair::new(a, b);
        let (severity, reason) = default_rule(pair.first(), pair.second());
        DefaultCell { pair, severity, reason }
    }

    /// Enumerate all 136 default cells in canonical order, each with its documented rationale.
    pub fn default_cells() -> impl Iterator<Item = DefaultCell> {
        ConflictPair::all().map(|pair| Self::default_cell(pair.first(), pair.second()))
    }

    /// Return the documented rationale for a non-`ok` default cell, or `None` when allowed.
    pub fn default_reason(a: ConnectionKind, b: ConnectionKind) -> Option<&'static str> {
        Self::default_cell(a, b).reason
    }
}

/// Canonical default severity and documented rationale for an ordered pair (`first <= second`).
///
/// Every non-`ok` cell returns `Some(reason)` matching `docs/schematic/erc-pin-conflict-table.md`; every
/// allowed cell returns `(ConflictSeverity::Ok, None)`.
fn default_rule(first: ConnectionKind, second: ConnectionKind) -> (ConflictSeverity, Option<&'static str>) {
    use ConflictSeverity::{Error, Ok, Warning};
    use ConnectionKind::{Interface, Pin};
    use Direction as Dir;
    use ElectricalType as PinType;

    match (first, second) {
        // Input pin against non-passive hazardous types.
        (Pin(PinType::Input), Pin(PinType::Unspecified)) => {
            (Warning, Some("Unspecified pin type connected to an input pin; set the library pin electrical type so compatibility can be checked."))
        }
        (Pin(PinType::Input), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to an input pin.")),

        // Push-pull output pin against other drivers, supplies, unspecified and no-connect.
        (Pin(PinType::Output), Pin(PinType::Output)) => (Error, Some("Two push-pull output pins driving the same net cause driver contention.")),
        (Pin(PinType::Output), Pin(PinType::Bidirectional)) => {
            (Warning, Some("Push-pull output connected to a bidirectional pin risks contention if the bidirectional pin drives the net."))
        }
        (Pin(PinType::Output), Pin(PinType::PowerIn)) => (
            Warning,
            Some("Signal output driving a power input pin; verify this is an intentional low-power switched supply and not a shorted rail."),
        ),
        (Pin(PinType::Output), Pin(PinType::PowerOut)) => {
            (Error, Some("Push-pull output connected to a power output shorts the driver to the supply rail."))
        }
        (Pin(PinType::Output), Pin(PinType::Unspecified)) => {
            (Warning, Some("Unspecified pin type connected to an output pin; set the library pin electrical type so contention can be checked."))
        }
        (Pin(PinType::Output), Pin(PinType::TriState)) => {
            (Warning, Some("Push-pull output connected to a tri-state output risks contention whenever the tri-state driver is enabled."))
        }
        (Pin(PinType::Output), Pin(PinType::OpenCollector)) => (
            Error,
            Some(
                "Push-pull output connected to an open-collector pin causes contention when the output drives high while the open-collector pulls low.",
            ),
        ),
        (Pin(PinType::Output), Pin(PinType::OpenEmitter)) => (
            Error,
            Some("Push-pull output connected to an open-emitter pin causes contention when the output drives low while the open-emitter pulls high."),
        ),
        (Pin(PinType::Output), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to an output pin.")),
        (Pin(PinType::Output), Interface(Dir::Output)) => {
            (Error, Some("Output pin connected to an output-direction sheet interface causes driver contention on the net."))
        }
        (Pin(PinType::Output), Interface(Dir::Bidirectional)) => {
            (Warning, Some("Push-pull output connected to a bidirectional sheet interface risks contention if the child sheet drives the net."))
        }
        (Pin(PinType::Output), Interface(Dir::TriState)) => {
            (Warning, Some("Push-pull output connected to a tri-state sheet interface risks contention whenever the child driver is enabled."))
        }

        // Bidirectional pin against supplies, unspecified, no-connect and output interfaces.
        (Pin(PinType::Bidirectional), Pin(PinType::PowerIn)) => {
            (Warning, Some("Bidirectional pin connected to a power input rail; verify the pin is never configured to drive the rail."))
        }
        (Pin(PinType::Bidirectional), Pin(PinType::PowerOut)) => {
            (Error, Some("Bidirectional pin connected to a power output risks shorting the pin to the supply rail."))
        }
        (Pin(PinType::Bidirectional), Pin(PinType::Unspecified)) => (
            Warning,
            Some("Unspecified pin type connected to a bidirectional pin; set the library pin electrical type so compatibility can be checked."),
        ),
        (Pin(PinType::Bidirectional), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to a bidirectional pin.")),
        (Pin(PinType::Bidirectional), Interface(Dir::Output)) => (
            Warning,
            Some("Bidirectional pin connected to an output-direction sheet interface risks contention if the bidirectional pin drives the net."),
        ),

        // Power input pin against non-supply drivers, unspecified, no-connect and driving interfaces.
        (Pin(PinType::PowerIn), Pin(PinType::Unspecified)) => (
            Warning,
            Some("Unspecified pin type connected to a power input rail; set the library pin electrical type so power compatibility can be checked."),
        ),
        (Pin(PinType::PowerIn), Pin(PinType::TriState)) => {
            (Warning, Some("Tri-state output connected to a power input rail; verify this is not an unintended connection to a supply net."))
        }
        (Pin(PinType::PowerIn), Pin(PinType::OpenCollector)) => {
            (Warning, Some("Open-collector pin connected to a power input rail; verify this is an intentional load-switch connection."))
        }
        (Pin(PinType::PowerIn), Pin(PinType::OpenEmitter)) => {
            (Warning, Some("Open-emitter pin connected to a power input rail; verify this is an intentional high-side switch connection."))
        }
        (Pin(PinType::PowerIn), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to a power input pin.")),
        (Pin(PinType::PowerIn), Interface(Dir::Output)) => (
            Warning,
            Some(
                "Output-direction sheet interface driving a power input rail; verify this is an intentional switched supply and not a shorted rail.",
            ),
        ),
        (Pin(PinType::PowerIn), Interface(Dir::Bidirectional)) => (
            Warning,
            Some(
                "Bidirectional sheet interface connected to a power input rail; verify the child sheet does not drive a logic signal onto the rail.",
            ),
        ),
        (Pin(PinType::PowerIn), Interface(Dir::TriState)) => {
            (Warning, Some("Tri-state sheet interface connected to a power input rail; verify this is not an unintended connection to a supply net."))
        }

        // Power output pin against other power outputs, drivers, unspecified, no-connect and driving interfaces.
        (Pin(PinType::PowerOut), Pin(PinType::PowerOut)) => {
            (Error, Some("Two power outputs connected together short two supply drivers on the same net."))
        }
        (Pin(PinType::PowerOut), Pin(PinType::Unspecified)) => {
            (Warning, Some("Unspecified pin type connected to a power output; set the library pin electrical type so supply safety can be checked."))
        }
        (Pin(PinType::PowerOut), Pin(PinType::TriState)) => {
            (Error, Some("Tri-state output connected to a power output shorts the driver to the supply rail when enabled."))
        }
        (Pin(PinType::PowerOut), Pin(PinType::OpenCollector)) => {
            (Error, Some("Open-collector pin connected to a power output shorts the supply rail when the transistor turns on."))
        }
        (Pin(PinType::PowerOut), Pin(PinType::OpenEmitter)) => {
            (Error, Some("Open-emitter pin connected to a power output risks shorting the driver against the supply rail."))
        }
        (Pin(PinType::PowerOut), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to a power output pin.")),
        (Pin(PinType::PowerOut), Interface(Dir::Output)) => {
            (Error, Some("Output-direction sheet interface connected to a power output shorts the child driver to the supply rail."))
        }
        (Pin(PinType::PowerOut), Interface(Dir::Bidirectional)) => {
            (Error, Some("Bidirectional sheet interface connected to a power output risks shorting the child driver to the supply rail."))
        }
        (Pin(PinType::PowerOut), Interface(Dir::TriState)) => {
            (Error, Some("Tri-state sheet interface connected to a power output shorts the child driver to the supply rail when enabled."))
        }

        // Unspecified pin against active pin types, no-connect and non-passive interfaces.
        (Pin(PinType::Unspecified), Pin(PinType::Unspecified)) => {
            (Warning, Some("Two unspecified pins connected together; set their library pin electrical types so compatibility can be checked."))
        }
        (Pin(PinType::Unspecified), Pin(PinType::TriState)) => {
            (Warning, Some("Unspecified pin type connected to a tri-state pin; set the library pin electrical type so compatibility can be checked."))
        }
        (Pin(PinType::Unspecified), Pin(PinType::OpenCollector)) => (
            Warning,
            Some("Unspecified pin type connected to an open-collector pin; set the library pin electrical type so compatibility can be checked."),
        ),
        (Pin(PinType::Unspecified), Pin(PinType::OpenEmitter)) => (
            Warning,
            Some("Unspecified pin type connected to an open-emitter pin; set the library pin electrical type so compatibility can be checked."),
        ),
        (Pin(PinType::Unspecified), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to an unspecified pin.")),
        (Pin(PinType::Unspecified), Interface(Dir::Input)) => (
            Warning,
            Some(
                "Unspecified pin type connected to an input-direction sheet interface; set the library pin electrical type so compatibility can be checked.",
            ),
        ),
        (Pin(PinType::Unspecified), Interface(Dir::Output)) => (
            Warning,
            Some(
                "Unspecified pin type connected to an output-direction sheet interface; set the library pin electrical type so contention can be checked.",
            ),
        ),
        (Pin(PinType::Unspecified), Interface(Dir::Bidirectional)) => (
            Warning,
            Some(
                "Unspecified pin type connected to a bidirectional sheet interface; set the library pin electrical type so compatibility can be checked.",
            ),
        ),
        (Pin(PinType::Unspecified), Interface(Dir::TriState)) => (
            Warning,
            Some(
                "Unspecified pin type connected to a tri-state sheet interface; set the library pin electrical type so compatibility can be checked.",
            ),
        ),

        // Tri-state pin against open-collector, open-emitter, no-connect and output interfaces.
        (Pin(PinType::TriState), Pin(PinType::OpenCollector)) => (
            Warning,
            Some(
                "Tri-state output connected to an open-collector pin risks contention if the tri-state output drives high while the open-collector pulls low.",
            ),
        ),
        (Pin(PinType::TriState), Pin(PinType::OpenEmitter)) => (
            Warning,
            Some(
                "Tri-state output connected to an open-emitter pin risks contention if the tri-state output drives low while the open-emitter pulls high.",
            ),
        ),
        (Pin(PinType::TriState), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to a tri-state pin.")),
        (Pin(PinType::TriState), Interface(Dir::Output)) => (
            Warning,
            Some("Tri-state output connected to an output-direction sheet interface risks contention whenever the tri-state driver is enabled."),
        ),

        // Open-collector pin against open-emitter, no-connect and driving interfaces.
        (Pin(PinType::OpenCollector), Pin(PinType::OpenEmitter)) => {
            (Warning, Some("Open-collector pin connected to an open-emitter pin shorts the rail if both turn on together."))
        }
        (Pin(PinType::OpenCollector), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to an open-collector pin.")),
        (Pin(PinType::OpenCollector), Interface(Dir::Output)) => (
            Error,
            Some(
                "Open-collector pin connected to an output-direction sheet interface causes contention when the interface drives high while the open-collector pulls low.",
            ),
        ),
        (Pin(PinType::OpenCollector), Interface(Dir::TriState)) => (
            Warning,
            Some(
                "Open-collector pin connected to a tri-state sheet interface risks contention if the interface drives high while the open-collector pulls low.",
            ),
        ),

        // Open-emitter pin against no-connect and driving interfaces.
        (Pin(PinType::OpenEmitter), Pin(PinType::NoConnect)) => (Error, Some("No-connect pin must not be wired to an open-emitter pin.")),
        (Pin(PinType::OpenEmitter), Interface(Dir::Output)) => (
            Error,
            Some(
                "Open-emitter pin connected to an output-direction sheet interface causes contention when the interface drives low while the open-emitter pulls high.",
            ),
        ),
        (Pin(PinType::OpenEmitter), Interface(Dir::TriState)) => (
            Warning,
            Some(
                "Open-emitter pin connected to a tri-state sheet interface risks contention if the interface drives low while the open-emitter pulls high.",
            ),
        ),

        // No-connect pin against itself and non-passive sheet interfaces.
        (Pin(PinType::NoConnect), Pin(PinType::NoConnect)) => {
            (Error, Some("Two no-connect pins must not be wired together; internal device nodes can interact."))
        }
        (Pin(PinType::NoConnect), Interface(Dir::Input)) => (Error, Some("No-connect pin must not be wired to an input-direction sheet interface.")),
        (Pin(PinType::NoConnect), Interface(Dir::Output)) => {
            (Error, Some("No-connect pin must not be wired to an output-direction sheet interface."))
        }
        (Pin(PinType::NoConnect), Interface(Dir::Bidirectional)) => {
            (Error, Some("No-connect pin must not be wired to a bidirectional sheet interface."))
        }
        (Pin(PinType::NoConnect), Interface(Dir::TriState)) => (Error, Some("No-connect pin must not be wired to a tri-state sheet interface.")),

        // Interface against interface.
        (Interface(Dir::Output), Interface(Dir::Output)) => {
            (Error, Some("Two output-direction sheet interfaces driving the same net cause driver contention."))
        }
        (Interface(Dir::Output), Interface(Dir::Bidirectional)) => (
            Warning,
            Some(
                "Output-direction sheet interface connected to a bidirectional sheet interface risks contention if both child sheets drive the net.",
            ),
        ),
        (Interface(Dir::Output), Interface(Dir::TriState)) => (
            Warning,
            Some(
                "Output-direction sheet interface connected to a tri-state sheet interface risks contention whenever the tri-state driver is enabled.",
            ),
        ),

        // All remaining combinations (including passive against anything and input receivers) are allowed.
        _ => (Ok, None),
    }
}

#[cfg(test)]
mod tests;
