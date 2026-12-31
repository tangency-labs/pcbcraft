//! Add a short wire and a label to many pins of one placed symbol.
//!
//! [`LABEL_PINS`] starts at each pin's wire end and draws straight away from the body, so labels
//! land on the pins' own grid. Names come from the pins or from the request. Pins that are
//! connected, marked no-connect, unnamed or without a clear path are left alone and listed, and
//! names that would join nets are listed before anything is applied.
use super::{ElectricalType, GRID_NM, PinOrientation, Point, SymbolPlacement, Terminal, WireEndpoint};
use crate::{
    CommandError, Project, Session,
    hierarchy::{self, Direction},
    net_labels::{self, Style},
    schematic::wiring::{MAX_WIRES, PinNumber, Wire},
    wire::path_contains_point,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Label several pins of one symbol in one undo step.
pub const LABEL_PINS: &str = "schematic.label_pins";
/// Most pins one request may list.
pub const MAX_PINS: usize = crate::library::MAX_TERMINALS;
/// Longest wire between a pin and its label.
pub const MAX_LENGTH_NM: i64 = 40 * GRID_NM;
/// Wire length when the request gives none.
pub const DEFAULT_LENGTH_NM: i64 = 2 * GRID_NM;

/// The label added to each pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Local,
    Global,
    Hierarchical,
}

/// One requested pin and, when it should not use the pin's own name, its label text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub pin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Why a pin gets no label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    /// A wire, label or power symbol already connects it.
    Connected,
    NoConnect,
    /// The pin has no name and the request gives none.
    Unnamed,
    /// Its drawing does not say which way is away from the body.
    NoDirection,
    /// Another pin, wire or label lies where the new wire or label would go.
    Blocked,
}

/// One label to add.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Addition {
    terminal: Terminal,
    /// The requested style, or local for a pin that joins a hierarchical label of the same name.
    kind: Kind,
    name: String,
    direction: Direction,
    from: Point,
    at: Point,
    rotation: u16,
}

/// Everything one request would do, worked out without editing.
struct Plan {
    kind: Kind,
    length_nm: i64,
    symbol: String,
    additions: Vec<Addition>,
    skipped: Vec<(String, Option<String>, Skip)>,
    /// New label names used by several pins, which the labels join.
    repeated: BTreeMap<String, Vec<String>>,
    /// New label names that a net the labels can reach already has.
    existing: BTreeSet<String>,
}

/// What a request would do, for a review before it is applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    /// Pins that get a label.
    pub labelled: Vec<String>,
    /// Requested pins left alone, with the reason.
    pub skipped: BTreeMap<String, Skip>,
    /// Names on several of the new labels, with their pins.
    pub repeated: BTreeMap<String, Vec<String>>,
    /// New names that already name a net the labels reach.
    pub existing: BTreeSet<String>,
}

/// Describe the optional pin list for command clients.
pub(crate) fn pins_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_PINS,"items":{"type":"object","properties":{
        "pin":{"type":"string","pattern":"^[A-Za-z0-9+_-]{1,8}$"},
        "name":{"type":"string","minLength":1,"maxLength":crate::MAX_NAME}
    },"required":["pin"],"additionalProperties":false}})
}

/// Accept 1 to [`MAX_PINS`] entries, each a pin number with an optional name.
pub(crate) fn validate_pins(value: &Value) -> Result<(), &'static str> {
    let valid = |pin: &Value| serde_json::from_value::<Pin>(pin.clone()).is_ok_and(|pin| PinNumber::new(&pin.pin).is_some());
    match value.as_array() {
        Some(pins) if (1..=MAX_PINS).contains(&pins.len()) && pins.iter().all(valid) => Ok(()),
        _ => Err("must list pins of the symbol, each a pin number with an optional label name"),
    }
}

/// Describe the wire length for command clients.
pub(crate) fn length_schema() -> Value {
    json!({"type":"integer","minimum":0,"maximum":MAX_LENGTH_NM,"default":DEFAULT_LENGTH_NM})
}

/// Accept a whole number of nanometres from 0 to [`MAX_LENGTH_NM`].
pub(crate) fn validate_length(value: &Value) -> Result<(), &'static str> {
    const _: () = assert!(MAX_LENGTH_NM == 50_800_000);
    if value.as_i64().is_some_and(|length| (0..=MAX_LENGTH_NM).contains(&length)) { Ok(()) } else { Err("must be a length from 0 to 50800000 nm") }
}

/// The interface direction of a hierarchical label on a pin: what the pin does to the net.
fn direction(electrical_type: ElectricalType) -> Direction {
    match electrical_type {
        ElectricalType::Input => Direction::Input,
        ElectricalType::Output => Direction::Output,
        ElectricalType::Bidirectional => Direction::Bidirectional,
        ElectricalType::TriState => Direction::TriState,
        _ => Direction::Passive,
    }
}

/// The glyph direction of a hierarchical label turned `rotation` degrees counterclockwise.
fn orientation(rotation: u16) -> PinOrientation {
    match rotation {
        0 => PinOrientation::Right,
        90 => PinOrientation::Up,
        180 => PinOrientation::Left,
        _ => PinOrientation::Down,
    }
}

/// Whether two straight legs lie on one line and share at least one point.
fn overlaps([a, b]: [Point; 2], [c, d]: [Point; 2]) -> bool {
    let meets = |a: i64, b: i64, c: i64, d: i64| a.min(b) <= c.max(d) && c.min(d) <= a.max(b);
    (a.x_nm == b.x_nm && c.x_nm == d.x_nm && a.x_nm == c.x_nm && meets(a.y_nm, b.y_nm, c.y_nm, d.y_nm))
        || (a.y_nm == b.y_nm && c.y_nm == d.y_nm && a.y_nm == c.y_nm && meets(a.x_nm, b.x_nm, c.x_nm, d.x_nm))
}

/// What a new wire and label must keep clear of, so that they connect nothing but their pin.
struct Obstacles {
    contacts: Vec<(WireEndpoint, Point)>,
    paths: Vec<Vec<Point>>,
}

impl Obstacles {
    /// The sheet's pins, anchors, junctions and wires.
    fn new(project: &Project) -> Self {
        let pins = project.symbols().iter().flat_map(|symbol| symbol.terminals().into_iter().map(WireEndpoint::Terminal).zip(symbol.pins()));
        let junctions = project.junctions().map(|(id, at)| (WireEndpoint::Junction(id), at));
        Self {
            contacts: pins.chain(project.hierarchy_endpoints()).chain(junctions).collect(),
            paths: project.wires().iter().map(|wire| project.wire_path(wire)).collect(),
        }
    }

    /// Whether a wire from `pin` at `from` to a label at `at` would touch anything else. A wire
    /// crossed at a right angle is clear, as crossings do not connect.
    fn blocks(&self, pin: WireEndpoint, from: Point, at: Point) -> bool {
        let stub = [from, at];
        self.contacts.iter().any(|(other, point)| *other != pin && path_contains_point(&stub, *point))
            || self.paths.iter().any(|path| {
                path_contains_point(path, from) || path_contains_point(path, at) || path.windows(2).any(|leg| overlaps(stub, [leg[0], leg[1]]))
            })
    }
}

impl Project {
    /// What [`LABEL_PINS`] would do with `params` on this sheet, without building the edit.
    /// Refuses what the command refuses while planning; project-wide checks run on apply.
    pub fn preview_pin_labels(&self, params: &Value) -> Result<Preview, CommandError> {
        let plan = self.pin_label_plan(params)?;
        self.check_label_room(plan.length_nm, &plan.additions)?;
        Ok(Preview {
            labelled: plan.additions.iter().map(|addition| addition.terminal.number().to_owned()).collect(),
            skipped: plan.skipped.into_iter().map(|(pin, _, reason)| (pin, reason)).collect(),
            repeated: plan.repeated,
            existing: plan.existing,
        })
    }

    /// The pins of `symbol` that cannot take a label whatever its name, and why, also on a sheet
    /// without room for a label on every pin. Refuses an unknown symbol.
    pub fn pins_without_label_place(&self, symbol: &str) -> Result<BTreeMap<String, Skip>, CommandError> {
        let placed = self.symbols().iter().find(|placed| placed.id() == symbol);
        let placed = placed.ok_or_else(|| CommandError::NotFound("unknown symbol on this sheet".into()))?;
        let pins: Vec<_> = placed.unit_definition().pins().iter().map(|pin| json!({"pin":pin.number,"name":"-"})).collect();
        let plan = self.pin_label_plan(&json!({"symbol":symbol,"style":Kind::Local,"length_nm":0,"pins":pins}))?;
        Ok(plan.skipped.into_iter().map(|(pin, _, reason)| (pin, reason)).collect())
    }

    /// Work out the labels for one request on this sheet. Refuses an unknown symbol or pin, a
    /// pin listed twice, and a given name a label cannot have, also for a pin that is then
    /// skipped. Whether they fit is for [`Self::check_label_room`] to say. A sheet has one hierarchical label per name, so with
    /// that style further pins of the same name get a local label, which joins it.
    fn pin_label_plan(&self, params: &Value) -> Result<Plan, CommandError> {
        let invalid = |message: String| CommandError::InvalidParams(message);
        let kind: Kind =
            serde_json::from_value(params["style"].clone()).map_err(|_| invalid("style must be local, global or hierarchical".into()))?;
        let length_nm = params.get("length_nm").and_then(Value::as_i64).unwrap_or(DEFAULT_LENGTH_NM);
        if kind == Kind::Hierarchical && length_nm == 0 {
            return Err(invalid("a hierarchical label connects through a wire; give a length above 0".into()));
        }
        let address = params["symbol"].as_str().unwrap_or_default();
        let symbol = self
            .symbols()
            .iter()
            .find(|symbol| symbol.id() == address)
            .ok_or_else(|| CommandError::NotFound("unknown symbol on this sheet".into()))?;
        let part = self.component(symbol).ok_or_else(|| CommandError::NotFound("unknown symbol on this sheet".into()))?;
        let unit = symbol.unit_definition();
        let requested: Vec<Pin> = match params.get("pins") {
            Some(pins) => serde_json::from_value(pins.clone()).map_err(|error| invalid(format!("invalid pins: {error}")))?,
            None => unit.pins().iter().map(|pin| Pin { pin: pin.number.clone(), name: None }).collect(),
        };
        let affix = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or_default();
        let (prefix, suffix) = (affix("prefix"), affix("suffix"));

        let attached = self.attached_pins(symbol);
        let mut obstacles = Obstacles::new(self);
        let mut interfaces = BTreeSet::new();
        let mut buses = BTreeSet::new();
        for label in self.hierarchical_labels() {
            if label.bus {
                buses.insert(label.name.as_str());
            } else {
                interfaces.insert(label.name.clone());
            }
        }
        let (terminals, positions) = (symbol.terminals(), symbol.pins());
        let (mut additions, mut skipped, mut seen) = (Vec::new(), Vec::new(), BTreeSet::new());
        for Pin { pin: number, name } in requested {
            let index = unit.pin_index(&number).ok_or_else(|| CommandError::NotFound(format!("{address} has no pin {number}")))?;
            if !seen.insert(index) {
                return Err(invalid(format!("pin {number} is listed twice")));
            }
            let (pin, terminal, from) = (&unit.pins()[index], terminals[index], positions[index]);
            let (own, electrical_type) = self.effective_pin(part, pin);
            let check = |name: &str| {
                hierarchy::check_label_name(name).map_err(|_| {
                    invalid(format!("pin {number}: a label name needs 1–200 characters without spaces at its ends or control characters"))
                })
            };
            if let Some(name) = &name {
                check(name)?;
                check(&format!("{prefix}{name}{suffix}"))?;
            }
            let name = name.or_else(|| own.map(str::to_owned)).filter(|name| !name.trim().is_empty()).map(|name| format!("{prefix}{name}{suffix}"));
            let mut skip = |reason| skipped.push((number.clone(), name.clone(), reason));
            if self.has_no_connect(terminal) || electrical_type == ElectricalType::NoConnect {
                skip(Skip::NoConnect);
                continue;
            }
            if attached.contains(&terminal) {
                skip(Skip::Connected);
                continue;
            }
            let Some(name) = name.clone() else {
                skip(Skip::Unnamed);
                continue;
            };
            let Some(rotation) = symbol.pin_outward_rotation(&number) else {
                skip(Skip::NoDirection);
                continue;
            };
            let (x, y) = match rotation {
                0 => (length_nm, 0),
                90 => (0, -length_nm),
                180 => (-length_nm, 0),
                _ => (0, length_nm),
            };
            let at = Point { x_nm: from.x_nm.saturating_add(x), y_nm: from.y_nm.saturating_add(y) };
            if !crate::wire::valid_point(&at) || obstacles.blocks(WireEndpoint::Terminal(terminal), from, at) {
                skip(Skip::Blocked);
                continue;
            }
            check(&name)?;
            if kind == Kind::Hierarchical && buses.contains(name.as_str()) {
                return Err(invalid(format!("pin {number}: {name} is already a bus port")));
            }
            obstacles.paths.push(vec![from, at]);
            // The label connects whatever passes through it, so later wires keep clear of it.
            obstacles.contacts.push((WireEndpoint::Terminal(terminal), at));
            let kind = if kind == Kind::Hierarchical && !interfaces.insert(name.clone()) { Kind::Local } else { kind };
            additions.push(Addition { terminal, kind, name, direction: direction(electrical_type), from, at, rotation });
        }
        let (repeated, existing) = self.joined_names(kind, &additions);
        Ok(Plan { kind, length_nm, symbol: symbol.id(), additions, skipped, repeated, existing })
    }

    /// Pins of `symbol` whose logical terminal is wired or named, here or on another unit.
    fn attached_pins(&self, symbol: &SymbolPlacement) -> BTreeSet<Terminal> {
        let graph = self.borrowed_electrical_connectivity();
        let wired = self.wired_nets(graph);
        symbol
            .terminals()
            .into_iter()
            .filter(|terminal| {
                self.component_terminals(symbol.component, terminal.number())
                    .filter_map(|terminal| graph.net_index_for(terminal))
                    .any(|net| wired.contains(&net) || !graph.net_names(net).is_empty())
            })
            .collect()
    }

    /// Refuse more labels or wires than the sheet and project can still take.
    fn check_label_room(&self, length_nm: i64, additions: &[Addition]) -> Result<(), CommandError> {
        let interfaces = additions.iter().filter(|addition| addition.kind == Kind::Hierarchical).count();
        for (count, used, limit, what) in [
            (interfaces, self.hierarchical_labels().len(), hierarchy::MAX_LABELS, "hierarchical labels"),
            (additions.len() - interfaces, self.net_labels().len(), net_labels::MAX_LABELS, "net labels"),
        ] {
            let room = limit.saturating_sub(used);
            if count > room {
                return Err(CommandError::CapExceeded(format!("{count} labels are needed, and this sheet has room for {room} more {what}")));
            }
        }
        let wires: usize = self.sheets.iter().map(|sheet| sheet.wires.len()).sum();
        if length_nm > 0 {
            crate::limits::check("wires", MAX_WIRES, wires.saturating_add(additions.len())).map_err(CommandError::CapExceeded)?;
        }
        Ok(())
    }

    /// The new names that join something: those on several of the new labels, with their pins,
    /// and those already reachable by name through scalar anchors or bus ports.
    fn joined_names(&self, kind: Kind, additions: &[Addition]) -> (BTreeMap<String, Vec<String>>, BTreeSet<String>) {
        let mut pins = BTreeMap::<String, Vec<String>>::new();
        for addition in additions {
            pins.entry(self.resolved_net_name(&addition.name).into_owned()).or_default().push(addition.terminal.number().to_owned());
        }
        let mut taken = self.connected_bus_members();
        for info in self.sheets() {
            let own = info.target == self.sheet_target();
            if !own && kind != Kind::Global {
                continue;
            }
            let Some(sheet) = self.for_sheet(info.target) else { continue };
            let labels = sheet.net_labels().iter().filter(|label| label.style.contact() && (own || label.style.global()));
            let ports = sheet.hierarchical_labels().iter().filter(|label| own && !label.bus);
            let names = labels.map(|label| label.name.as_str()).chain(ports.map(|label| label.name.as_str()));
            taken.extend(names.chain(sheet.power_terminals().map(|(_, name, _)| name)).map(|name| sheet.resolved_net_name(name).into_owned()));
        }
        let existing = pins.keys().filter(|name| taken.contains(*name)).cloned().collect();
        pins.retain(|_, pins| pins.len() > 1);
        (pins, existing)
    }
}

impl Plan {
    /// The reply's `pin_labels`. `first_id` is given once applied and adds the new object IDs.
    fn report(&self, first_id: Option<u64>) -> Value {
        let labels: Vec<_> = self
            .additions
            .iter()
            .enumerate()
            .map(|(index, addition)| {
                let mut entry = json!({"pin":addition.terminal.number(),"name":addition.name,"style":addition.kind,"at":addition.at,"rotation":addition.rotation});
                if addition.kind == Kind::Hierarchical {
                    entry["direction"] = json!(addition.direction);
                }
                if let Some(first) = first_id {
                    let (label, wire) = ids(first, index);
                    let prefix = if addition.kind == Kind::Hierarchical { "label" } else { "net-label" };
                    entry["label"] = json!(format!("{prefix}-{label}"));
                    if self.length_nm > 0 {
                        entry["wire"] = json!(format!("wire-{wire}"));
                    }
                }
                entry
            })
            .collect();
        let skipped: Vec<_> = self
            .skipped
            .iter()
            .map(|(pin, name, reason)| {
                let mut entry = json!({"pin":pin,"reason":reason});
                if let Some(name) = name {
                    entry["name"] = json!(name);
                }
                entry
            })
            .collect();
        let repeated: Vec<_> = self.repeated.iter().map(|(name, pins)| json!({"name":name,"pins":pins})).collect();
        json!({"symbol":self.symbol,"style":self.kind,"length_nm":self.length_nm,"labels":labels,"skipped":skipped,
            "repeated":repeated,"existing":self.existing})
    }
}

/// The label and wire IDs of the addition at `index`, counted from the first free ID.
fn ids(first: u64, index: usize) -> (u64, u64) {
    let label = first + 2 * index as u64;
    (label, label + 1)
}

impl Session {
    /// Label the pins of one symbol in one undo step, or report what would be added with
    /// `dry_run`. The edit is built in a disposable transaction and the whole candidate passes
    /// the native encoder, also for a dry run, so a refusal leaves project, revision and history
    /// unchanged. A request with nothing to add changes nothing. The reply lists the labels, the
    /// pins left alone and the names that join nets under `pin_labels`.
    pub(crate) fn label_pins(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.authorize_command(LABEL_PINS)?;
        self.refuse_stale(LABEL_PINS, params)?;
        self.validate_project_command(LABEL_PINS, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_sheet(params.get("sheet").and_then(Value::as_str))?;
        let sheet = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
        let plan = sheet.pin_label_plan(params)?;
        let dry_run = params["dry_run"].as_bool() == Some(true);
        let mut first_id = None;
        if !plan.additions.is_empty() {
            let first = self.next_object_id()?;
            let mut transaction = Self {
                project: self.project.clone(),
                libraries: self.libraries.clone(),
                revision: self.revision,
                history_root_revision: self.history_root_revision,
                ..Self::default()
            };
            transaction.apply_to_sheet(LABEL_PINS, params)?;
            let candidate = self.retain_allocation_watermark(Arc::new(transaction.open_project()?.clone()));
            crate::persistence::encode_documents(candidate.clone()).map_err(CommandError::InvalidParams)?;
            if !dry_run {
                self.publish_change(candidate, transaction.revision);
                self.report_committed(LABEL_PINS, params);
                first_id = Some(first);
            }
        }
        let mut reply = json!({"revision": self.revision, "pin_labels": plan.report(first_id)});
        if dry_run {
            reply["dry_run"] = json!(true);
        }
        Ok(reply)
    }

    /// The edit itself, run on a sheet projection inside [`Self::label_pins`]'s transaction: plan
    /// again on the same snapshot, which gives the same labels, and add them with their wires.
    pub(crate) fn label_pins_edit(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let plan = project.pin_label_plan(params)?;
        project.check_label_room(plan.length_nm, &plan.additions)?;
        if plan.additions.is_empty() {
            return Ok(());
        }
        let first = self.next_object_id()?;
        if ids(first, plan.additions.len()).0 > crate::MAX_OBJECT_ID {
            return Err(CommandError::CapExceeded("project has exhausted its object IDs".into()));
        }
        let mut project = project.clone();
        for (index, addition) in plan.additions.into_iter().enumerate() {
            let (id, wire) = ids(first, index);
            let Addition { terminal, kind, name, direction, from: _, at, rotation } = addition;
            let end = match kind {
                Kind::Local | Kind::Global => {
                    let style = if kind == Kind::Global { Style::Global } else { Style::Local };
                    let label = net_labels::Label { id, name, style, shape: None, at, rotation, text: None };
                    Arc::make_mut(&mut project.sheet_mut().net_labels).push(label);
                    WireEndpoint::NetLabel(id)
                }
                Kind::Hierarchical => {
                    let slot = hierarchy::available_pin_slot(project.labels.iter(), direction, false)
                        .ok_or_else(|| CommandError::CapExceeded("no free sheet pin slot".into()))?;
                    let mut label = hierarchy::Label {
                        id,
                        name,
                        direction,
                        at,
                        orientation: None,
                        bus: false,
                        bus_caption: None,
                        imported_aliases: Vec::new(),
                        slot,
                        parent_pin: None,
                    };
                    let wanted = orientation(rotation);
                    if label.orientation() != wanted {
                        label.orientation = Some(wanted);
                    }
                    Arc::make_mut(&mut project.sheet_mut().labels).push(label);
                    WireEndpoint::Label(id)
                }
            };
            if plan.length_nm > 0 {
                let endpoints = [WireEndpoint::Terminal(terminal), end];
                Arc::make_mut(&mut project.sheet_mut().wires).push(Wire { ordinal: wire, endpoints, bends: Some(Vec::new()), locked: false });
            }
        }
        project.validate_net_labels().map_err(CommandError::InvalidParams)?;
        project.validate_hierarchy().map_err(CommandError::InvalidParams)?;
        for sheet in Arc::make_mut(&mut project.sheets) {
            sheet.connectivity = Arc::default();
        }
        self.change(project)
    }
}

#[cfg(test)]
mod tests;
