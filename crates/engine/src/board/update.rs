//! Immutable schematic-to-board inputs and deterministic reviewed update planning.
//!
//! Baselines retain historical part and terminal data independently of live
//! schematic placements. Session commands own revision authority and publication;
//! these helpers validate and construct candidates without mutating a session.

use super::{Board, Footprint};
use crate::library::parts::Value;
use crate::{MAX_SYMBOLS, Project, schematic::PinNumber};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, Visitor},
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

#[cfg(test)]
std::thread_local! {
    pub(super) static TERMINAL_NET_INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REMOVAL_PLACEMENT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Explicitly adopt current supported logical inputs before retaining physical removals.
pub const INITIALIZE_BASELINE: &str = "pcb.initialize_update_baseline";
/// Largest number of selected removals allowed without confirmation on an unconfigured board.
pub const DEFAULT_REMOVAL_LIMIT: u32 = 10;
/// Change the board's removal confirmation threshold in one undo step.
pub const SET_REMOVAL_LIMIT: &str = "pcb.set_removal_limit";
mod codec;
mod commands;
pub(crate) use codec::BaselineEncoding;
#[cfg(test)]
pub(crate) use commands::MAX_PREVIEW_BYTES;
pub use commands::{
    APPLY_UPDATE, BoardUpdateDifferences, BoardUpdatePreview, BoardUpdateResidual, CANCEL_UPDATE, PREVIEW_UPDATE, RemovalPart, RemovalSafety,
};
pub(crate) use commands::{CachedPlan, parse_exclude_changes, parse_removal_limit};
mod relink;
mod selection;
pub use selection::ChangeChoice;

/// Persisted accepted-input vocabulary; future shapes require an explicit migration.
pub const FORMAT: &str = "pcbcraft-board-baseline/1";
const MULTIPAD_FORMAT: &str = "pcbcraft-board-baseline/2";
/// Historical typed quantities require this vocabulary; older baselines remain text-only.
pub(crate) const QUANTITY_FORMAT: &str = "pcbcraft-board-baseline/3";
/// Accepted display names freeze generated metadata and occurrence qualification.
pub(crate) const DISPLAY_FORMAT: &str = "pcbcraft-board-baseline/4";
/// Unnamed singleton nets retain the distinction between schematic and pad-only origin.
pub(crate) const NET_ORIGIN_FORMAT: &str = "pcbcraft-board-baseline/5";
/// Bound decoded history independently of the live component count.
pub const MAX_BASELINE_BYTES: usize = 16 * 1024 * 1024;
/// Bound accepted net records in both the baseline codec and selective-update checks.
pub(super) const MAX_BASELINE_NETS: usize = MAX_SYMBOLS * 64;

/// Bound serialization as bytes are produced, including very large individual net records.
struct BaselineWriter {
    bytes: Vec<u8>,
}

impl std::io::Write for BaselineWriter {
    /// Refuse an oversized write before allocation; grow only within the encoded-byte budget.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let length = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .filter(|length| *length <= MAX_BASELINE_BYTES)
            .ok_or_else(|| std::io::Error::other("board baseline exceeds its byte limit"))?;
        if length > self.bytes.capacity() {
            let capacity = self.bytes.capacity().max(2048).saturating_mul(2).max(length).min(MAX_BASELINE_BYTES);
            self.bytes.try_reserve_exact(capacity - self.bytes.len()).map_err(std::io::Error::other)?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    /// Serialization is entirely in memory and has no external flush side effect.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A frozen input's incarnation and canonical content digest. Equal bytes from a
/// separately captured allocation history cannot alias this source identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceCapture {
    pub capture_id: Uuid,
    pub content_digest: String,
}

impl SourceCapture {
    /// Check a caller-created capture address. The caller freezes and hashes its
    /// source bundle before attaching this new capture. Prior accepted history
    /// remains part of that exact immutable input, without self-reference.
    pub fn validate(&self) -> Result<(), String> {
        if self.capture_id.is_nil()
            || self.content_digest.len() != 64
            || !self.content_digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid board source capture identity".into());
        }
        Ok(())
    }
}

/// A logical terminal remains addressable after its schematic symbol disappears.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalKey {
    pub component: u64,
    pub terminal: String,
}

/// One exact desired or accepted physical choice, including explicit mapping.
/// Legacy two-pad markers have no library and remain a distinct compatibility case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub library: Option<String>,
    pub definition: String,
    pub revision: u32,
    #[serde(deserialize_with = "mapping_records")]
    pub mapping: BTreeMap<String, crate::library::parts::PadIds>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconnected_pads: Vec<String>,
}

impl Package {
    /// Historical multi-pad and unconnected-pad choices retain an explicit version guard.
    pub(crate) fn extended(&self) -> bool {
        crate::library::parts::mapping::extended(&self.mapping, &self.unconnected_pads)
    }
    /// Capture a pinned assignment without copying its placement or coordinates.
    pub(crate) fn from_assignment(assignment: &super::assignment::Assignment) -> Self {
        Self {
            library: Some(assignment.library.clone()),
            definition: assignment.definition.clone(),
            revision: assignment.definition_revision,
            mapping: assignment.mapping.clone(),
            unconnected_pads: assignment.unconnected_pads.clone(),
        }
    }

    /// Preserve a physical or legacy placement's exact logical pad correspondence.
    pub(super) fn from_footprint(footprint: &Footprint) -> Self {
        let mapping = footprint.mapping.clone().unwrap_or_else(|| {
            BTreeMap::from([("1".into(), footprint.pin_1_pad.to_string().into()), ("2".into(), (3 - footprint.pin_1_pad).to_string().into())])
        });
        Self {
            library: footprint.library.clone(),
            definition: footprint.definition.clone(),
            revision: footprint.definition_revision,
            mapping,
            unconnected_pads: footprint.unconnected_pads.clone(),
        }
    }

    /// Validate bounded complete pad coverage with exclusive physical-pad ownership.
    fn validate(&self, terminals: &[String]) -> Result<(), String> {
        let keys: BTreeSet<_> = self.mapping.keys().cloned().collect();
        let values: BTreeSet<_> = self.mapping.values().flat_map(|pads| pads.pads()).chain(&self.unconnected_pads).collect();
        if self.revision == 0
            || !super::definition::valid_id(&self.definition)
            || self.library.as_ref().is_some_and(|library| !super::definition::valid_id(library))
            || keys != terminals.iter().cloned().collect()
            || values.len() > super::definition::MAX_PADS
            || self.mapping.values().map(|pads| pads.pads().len()).sum::<usize>() + self.unconnected_pads.len() != values.len()
            || self.mapping.values().any(|value| !value.valid())
            || self.unconnected_pads.iter().any(|pad| PinNumber::new(pad).is_none())
        {
            return Err("invalid accepted package identity or terminal mapping".into());
        }
        if self.library.is_none()
            && (self.definition != super::FOOTPRINT_DEFINITION
                || self.revision != super::FOOTPRINT_REVISION
                || keys != BTreeSet::from(["1".into(), "2".into()])
                || values != BTreeSet::from([&"1".to_owned(), &"2".to_owned()]))
        {
            return Err("invalid legacy marker package".into());
        }
        Ok(())
    }

    /// Resolve physical pads from the exact retained package; never consult a newer library.
    fn validate_assets(&self, board: &Board) -> Result<(), String> {
        let Some(library) = &self.library else { return Ok(()) };
        let key = (library.clone(), self.definition.clone(), self.revision);
        let definition = board.definitions.get(&key).ok_or("missing pinned board-update package")?;
        let pads: BTreeSet<_> = definition.pads.iter().map(|pad| pad.number.as_str()).collect();
        if pads
            != self
                .mapping
                .values()
                .flat_map(|pads| pads.pads().iter().map(String::as_str))
                .chain(self.unconnected_pads.iter().map(String::as_str))
                .collect()
        {
            return Err("accepted package mapping does not cover its exact pinned pads".into());
        }
        Ok(())
    }

    /// Construct an accepted assignment only for real physical package definitions.
    fn assignment(&self, component: u64) -> Option<super::assignment::Assignment> {
        Some(super::assignment::Assignment {
            unconnected_pads: self.unconnected_pads.clone(),
            component,
            library: self.library.clone()?,
            definition: self.definition.clone(),
            definition_revision: self.revision,
            mapping: self.mapping.clone(),
        })
    }
}

/// Enough historical logical information to inspect a retained footprint without
/// a live part instance, a schematic placement or an installed symbol source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartInstanceState {
    pub library: String,
    pub definition: String,
    pub revision: u32,
    pub reference: String,
    pub value: String,
    /// Exact primary quantity captured from a typed part; absent for legacy or untyped history.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "primary_quantity_record")]
    pub primary_quantity: Option<Value>,
    pub terminals: Vec<String>,
    pub package: Option<Package>,
}

impl PartInstanceState {
    /// Format captured typed data without inferring units from historical free text.
    pub fn display_value(&self) -> std::borrow::Cow<'_, str> {
        self.primary_quantity.as_ref().map_or_else(|| self.value.as_str().into(), |value| value.display().into())
    }

    /// Copy only the exact primary quantity resolved by the part's pinned category.
    pub(crate) fn quantity_for(part: &crate::PartInstance) -> Option<Value> {
        let (value, unit) = part.part.as_ref()?.primary_quantity()?;
        Some(Value::Quantity { value: value.into(), unit: unit.into() })
    }
}

/// A present quantity must be a record, never null; absence retains legacy encoding.
fn primary_quantity_record<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

/// Board updates retain groups with multiple physical terminals or a singleton which
/// has an authored net name or multiple mapped lands.
pub(crate) fn includes_schematic_net(terminal_count: usize, named: bool, multiple_lands: impl FnOnce() -> bool) -> bool {
    terminal_count >= 2 || (terminal_count == 1 && (named || multiple_lands()))
}

/// The accepted origin of a board net, distinct from its name or current schematic match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetOrigin {
    Schematic,
    PadOnly,
}

/// Historical terminal membership, not a second editable connectivity graph or
/// a persistent net ID. Names are display metadata and cannot establish identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetState {
    /// Accepted presentation, independent of authored electrical names and current schematic data.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "display_name_record")]
    pub display_name: Option<String>,
    pub terminals: Vec<TerminalKey>,
    pub names: Vec<String>,
    /// Explicit for unnamed singletons in format 5; absent in older formats.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "origin_record")]
    pub origin: Option<NetOrigin>,
}

impl NetState {
    /// Named nets and multi-terminal nets necessarily came from the schematic.
    /// Older unnamed singleton records cannot establish their origin.
    pub(crate) fn accepted_origin(&self) -> Option<NetOrigin> {
        if self.needs_origin() { self.origin } else { Some(NetOrigin::Schematic) }
    }

    fn needs_origin(&self) -> bool {
        self.terminals.len() == 1 && self.names.is_empty()
    }
}

fn origin_record<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<NetOrigin>, D::Error> {
    NetOrigin::deserialize(deserializer).map(Some)
}

/// An omitted name preserves legacy input; an explicit null is never a presentation record.
fn display_name_record<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

/// The accepted net of every terminal of one baseline, with owned keys so a job that projects
/// footprints in batches can build it once and keep it between steps.
#[derive(Debug)]
pub(crate) struct TerminalNets {
    baseline: Arc<Baseline>,
    nets: BTreeMap<u64, BTreeMap<String, usize>>,
}

impl TerminalNets {
    /// Whether this lookup was built from exactly `baseline`, not an equal-looking copy.
    pub(crate) fn is_for(&self, baseline: &Arc<Baseline>) -> bool {
        Arc::ptr_eq(&self.baseline, baseline)
    }

    /// The accepted net index of one component terminal.
    pub(crate) fn get(&self, component: u64, terminal: &str) -> Option<usize> {
        self.nets.get(&component)?.get(terminal).copied()
    }
}

/// A proposed or accepted immutable logical input for one addressed physical board.
/// Only an accepted transaction may publish a proposed value as the board baseline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
    pub format: String,
    pub project: Uuid,
    pub board: Uuid,
    pub source: SourceCapture,
    #[serde(deserialize_with = "component_records")]
    pub components: BTreeMap<u64, PartInstanceState>,
    pub nets: Vec<NetState>,
}

/// Logical board input, independent of the saved baseline envelope or a capture ID.
pub(crate) struct LogicalInput {
    pub components: BTreeMap<u64, PartInstanceState>,
    pub nets: Vec<NetState>,
}

#[cfg(test)]
std::thread_local! {
    /// Counts full baseline encodes on the calling test thread.
    static BASELINE_ENCODE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Baseline {
    /// In older captures a missing quantity is unknown, not evidence of a plain value.
    pub(crate) fn supports_primary_quantity(&self) -> bool {
        matches!(self.format.as_str(), QUANTITY_FORMAT | DISPLAY_FORMAT | NET_ORIGIN_FORMAT)
    }

    /// Create an empty accepted input for a newly created board with no prior forward update.
    pub fn empty(project: Uuid, board: Uuid, source: SourceCapture) -> Result<Self, String> {
        let baseline = Self { format: FORMAT.into(), project, board, source, components: BTreeMap::new(), nets: Vec::new() };
        baseline.validate()?;
        Ok(baseline)
    }

    /// Capture physically eligible component and cross-sheet connectivity inputs.
    /// `desired` is authoritative package intent; excluded live choices are retained
    /// elsewhere without becoming physical input. This does not accept changes,
    /// allocate physical objects or alter the project.
    pub fn proposed(project: &Project, desired: &BTreeMap<u64, Package>, source: SourceCapture) -> Result<Self, String> {
        Self::capture(project, desired, source, false)
    }

    /// Capture ordinary physical input, or adopt an existing physical predecessor.
    /// Adoption also includes excluded parts that are already placed, preserving
    /// their real packages until the first reviewed update proposes their removal.
    fn capture(project: &Project, desired: &BTreeMap<u64, Package>, source: SourceCapture, adopt_placed: bool) -> Result<Self, String> {
        source.validate()?;
        let target = project.boards().next().map(|board| board.target).ok_or("no physical board is available")?;
        if desired.keys().any(|id| !project.components.contains_key(id)) {
            return Err("desired package points to an unknown live component".into());
        }
        let LogicalInput { components, nets } = Self::logical_input(project, desired, adopt_placed);
        let format = baseline_format(&components, &nets);
        let baseline = Self { format: format.into(), project: target.project, board: target.board, source, components, nets };
        baseline.validate()?;
        baseline.validate_assets(project)?;
        baseline.encode()?;
        for (&id, component) in &baseline.components {
            if let Some(package) = &component.package
                && package.library.is_none()
                && !project.board.footprints().iter().any(|footprint| footprint.component == id && Package::from_footprint(footprint) == *package)
            {
                return Err("a legacy marker choice requires its existing accepted placement".into());
            }
        }
        Ok(baseline)
    }

    /// Project the same eligible components, package intent and terminal groups used by
    /// the board update. Comparison can use this without hashing or encoding a save.
    pub(crate) fn logical_input(project: &Project, desired: &BTreeMap<u64, Package>, adopt_placed: bool) -> LogicalInput {
        let mut components = BTreeMap::new();
        let mut terminal_keys = BTreeMap::new();
        for (&id, component) in project.components.iter() {
            if !project.component_is_board_eligible(id) && !(adopt_placed && project.board.by_component.contains_key(&id)) {
                continue;
            }
            let mut terminals: Vec<_> = component.definition.pins().iter().map(|pin| pin.number.as_str().to_owned()).collect();
            terminals.sort();
            for pin in &terminals {
                for terminal in project.component_terminals(id, pin) {
                    terminal_keys.insert(terminal, TerminalKey { component: id, terminal: pin.clone() });
                }
            }
            components.insert(
                id,
                PartInstanceState {
                    library: component.definition.library.clone(),
                    definition: component.definition.id.clone(),
                    revision: component.definition.revision(),
                    reference: component.reference.clone(),
                    value: component.value.clone(),
                    primary_quantity: PartInstanceState::quantity_for(component),
                    terminals,
                    package: desired.get(&id).cloned(),
                },
            );
        }
        let graph = project.electrical_connectivity();
        let mut nets = Vec::new();
        for (index, terminals) in graph.nets.iter().enumerate() {
            let mut terminals: Vec<_> = terminals.iter().filter_map(|pin| terminal_keys.get(pin).cloned()).collect();
            terminals.sort();
            terminals.dedup();
            if includes_schematic_net(terminals.len(), !graph.net_names(index).is_empty(), || {
                terminals.first().is_some_and(|terminal| {
                    desired
                        .get(&terminal.component)
                        .and_then(|package| package.mapping.get(&terminal.terminal))
                        .is_some_and(|pads| pads.pads().len() > 1)
                })
            }) {
                let names = graph.net_names(index).to_vec();
                let origin = (terminals.len() == 1 && names.is_empty()).then_some(NetOrigin::Schematic);
                nets.push(NetState { terminals, names, display_name: Some(graph.net_name(index)), origin });
            }
        }
        // Unwired terminals are absent from the electrical graph, but their multiple
        // lands still require copper joining them on this physical board.
        let connected: BTreeSet<_> = nets.iter().flat_map(|net| net.terminals.iter().cloned()).collect();
        for (&component, state) in &components {
            if let Some(package) = &state.package {
                for (terminal, pads) in &package.mapping {
                    let key = TerminalKey { component, terminal: terminal.clone() };
                    if pads.pads().len() > 1 && !connected.contains(&key) {
                        nets.push(NetState {
                            display_name: Some("Unconnected".into()),
                            terminals: vec![key],
                            names: Vec::new(),
                            origin: Some(NetOrigin::PadOnly),
                        });
                    }
                }
            }
        }
        nets.sort_by(|left, right| left.terminals.cmp(&right.terminals));
        LogicalInput { components, nets }
    }

    /// Collect existing assignment intent, falling back to an unchanged placed
    /// package. This is compatibility initialization, not an implicit acceptance.
    pub fn current_choices(project: &Project) -> BTreeMap<u64, Package> {
        let mut choices: BTreeMap<_, _> = project
            .board
            .footprints()
            .iter()
            .filter(|footprint| project.components.contains_key(&footprint.component))
            .map(|footprint| (footprint.component, Package::from_footprint(footprint)))
            .collect();
        choices.extend(
            project
                .board
                .assignments
                .iter()
                .filter(|(component, _)| project.components.contains_key(component))
                .map(|(&component, assignment)| (component, Package::from_assignment(assignment))),
        );
        choices
    }

    /// Decode a bounded standalone baseline and reject malformed/cross-linked history.
    /// Asset resolution remains explicit because removed sources need not be live components.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BASELINE_BYTES {
            return Err("board baseline exceeds its byte limit".into());
        }
        let baseline: Self = serde_json::from_slice(bytes).map_err(|error| format!("invalid board baseline: {error}"))?;
        baseline.validate()?;
        Ok(baseline)
    }

    /// Serialize only a validated bounded baseline; a failed encode returns no partial bytes.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut bytes = BaselineWriter { bytes: Vec::new() };
        let mut encoding = BaselineEncoding::default();
        while !encoding.step(self, &mut bytes, false)? {}
        Ok(bytes.bytes)
    }

    /// Require bounded, canonical records and exact membership without resolving
    /// historical component IDs against the current schematic.
    pub fn validate(&self) -> Result<(), String> {
        let mut validation = codec::BaselineValidation::default();
        while !validation.step(self)? {}
        Ok(())
    }

    /// Resolve retained package bytes independently of live schematic membership.
    /// When a live component names the exact same immutable symbol revision, its
    /// pins must agree with historical terminals; distinct revisions and removed
    /// sources retain their independently validated historical terminal contracts.
    pub fn validate_assets(&self, project: &Project) -> Result<(), String> {
        for (&id, component) in &self.components {
            if let Some(live) = project.components.get(&id)
                && component.library == live.definition.library
                && component.definition == live.definition.id
                && component.revision == live.definition.revision()
            {
                let live_terminals: BTreeSet<_> = live.definition.pins().iter().map(|pin| pin.number.as_str()).collect();
                if component.terminals.iter().map(String::as_str).collect::<BTreeSet<_>>() != live_terminals {
                    return Err("accepted terminal set contradicts the same pinned symbol revision".into());
                }
            }
            if let Some(package) = &component.package {
                package.validate_assets(&project.board)?;
            }
        }
        Ok(())
    }

    /// Keep physical definitions referenced by accepted history even after their
    /// last live assignment or schematic component is removed.
    pub(crate) fn package_keys(&self) -> impl Iterator<Item = super::definition::Key> + '_ {
        self.components.values().filter_map(|component| {
            let package = component.package.as_ref()?;
            Some((package.library.clone()?, package.definition.clone(), package.revision))
        })
    }

    /// Validate a physical placement through its accepted source without requiring
    /// that component to remain present in the live schematic.
    pub(crate) fn validate_footprint(&self, footprint: &Footprint) -> Result<(), String> {
        if self.components.get(&footprint.component).and_then(|component| component.package.as_ref()) != Some(&Package::from_footprint(footprint)) {
            return Err("footprint differs from its accepted component package".into());
        }
        Ok(())
    }

    /// Keep the accepted logical source and net membership, except where a lone terminal
    /// gains or loses a physical connection between its own pads. Never use pending schematic
    /// edits to infer what the accepted board meant.
    pub(crate) fn replace_reviewed_package(&mut self, previous: &Footprint, assignment: &super::assignment::Assignment) -> Result<(), String> {
        self.validate_footprint(previous)?;
        let component = self.components.get_mut(&previous.component).ok_or("Missing accepted part instance.")?;
        let package = Package::from_assignment(assignment);
        package.validate(&component.terminals)?;
        let mut extra_lands: BTreeSet<_> = package.mapping.iter().filter(|(_, pads)| pads.pads().len() > 1).map(|(pin, _)| pin.clone()).collect();
        // Only pad-only unnamed singletons may be retired when a package edit reduces pads.
        for net in self
            .nets
            .iter()
            .filter(|net| net.needs_origin() && net.terminals[0].component == previous.component && !extra_lands.contains(&net.terminals[0].terminal))
        {
            match net.origin {
                None => return Err("Cannot remove an accepted connection without explicit net origin.".into()),
                Some(NetOrigin::Schematic) => return Err("Cannot remove an accepted schematic connection through a footprint revision.".into()),
                Some(NetOrigin::PadOnly) => {}
            }
        }
        if self.format == FORMAT && package.extended() {
            self.format = MULTIPAD_FORMAT.into();
        }
        component.package = Some(package);
        self.nets.retain(|net| {
            if net.needs_origin() && net.terminals[0].component == previous.component {
                return extra_lands.remove(&net.terminals[0].terminal);
            }
            for key in net.terminals.iter().filter(|key| key.component == previous.component) {
                extra_lands.remove(&key.terminal);
            }
            true
        });
        if self.format == NET_ORIGIN_FORMAT && extra_lands.is_empty() && !self.nets.iter().any(NetState::needs_origin) {
            self.format = DISPLAY_FORMAT.into();
        }
        if !extra_lands.is_empty() {
            if self.nets.iter().any(|net| net.display_name.is_none() || (net.needs_origin() && net.origin.is_none())) {
                return Err("Cannot add an accepted connection without explicit net display names and singleton origins.".into());
            }
            self.format = NET_ORIGIN_FORMAT.into();
            self.nets.extend(extra_lands.into_iter().map(|terminal| NetState {
                display_name: Some("Unconnected".into()),
                terminals: vec![TerminalKey { component: previous.component, terminal }],
                names: Vec::new(),
                origin: Some(NetOrigin::PadOnly),
            }));
            self.nets.sort_by(|left, right| left.terminals.cmp(&right.terminals));
        }
        self.validate()
    }

    /// Validate an accepted unplaced package without resolving live component state.
    pub(crate) fn validate_assignment(&self, assignment: &super::assignment::Assignment) -> bool {
        self.components.get(&assignment.component).and_then(|component| component.package.as_ref()) == Some(&Package::from_assignment(assignment))
    }

    /// Build a snapshot-bound terminal lookup once for a presentation traversal.
    /// Borrowed terminal keys stay local to the immutable baseline; public edits
    /// to net records cannot leave a persistent derived cache stale.
    pub(crate) fn terminal_net_index(&self) -> BTreeMap<(u64, &str), usize> {
        #[cfg(test)]
        TERMINAL_NET_INDEX_BUILDS.with(|builds| builds.set(builds.get() + 1));
        self.nets
            .iter()
            .enumerate()
            .flat_map(|(index, net)| net.terminals.iter().map(move |terminal| ((terminal.component, terminal.terminal.as_str()), index)))
            .collect()
    }

    /// Build the same terminal lookup as [`Self::terminal_net_index`] with owned keys, bound to
    /// this baseline, so a resumable job can keep it across bounded steps instead of
    /// rebuilding it for every batch.
    pub(crate) fn terminal_nets(self: &Arc<Self>) -> TerminalNets {
        let mut nets: BTreeMap<u64, BTreeMap<String, usize>> = BTreeMap::new();
        for ((component, terminal), index) in self.terminal_net_index() {
            nets.entry(component).or_default().insert(terminal.to_owned(), index);
        }
        TerminalNets { baseline: Arc::clone(self), nets }
    }

    /// Resolve frozen selector name by accepted-net index without synthetic fallback text.
    /// Unnamed pad-only, legacy or fallback nets have no selector name.
    pub(crate) fn resolved_net_name(&self, index: usize) -> Option<String> {
        let net = self.nets.get(index)?;
        if let Some(display) = &net.display_name {
            return (!matches!(display.as_str(), "Unconnected" | "Unresolved net") || !net.names.is_empty()).then(|| display.clone());
        }
        net.names.iter().min().cloned()
    }

    /// Resolve frozen presentation by accepted-net index. Older baselines use their smallest
    /// authored name or historical reference/designator, without consulting pending schematic data.
    pub(crate) fn net_name(&self, index: usize) -> Option<String> {
        self.nets.get(index).map(|net| {
            net.display_name.clone().or_else(|| net.names.iter().min().cloned()).unwrap_or_else(|| {
                net.terminals
                    .iter()
                    .min_by_key(|key| (key.component, key.terminal.len(), &key.terminal))
                    .and_then(|key| {
                        self.components
                            .get(&key.component)
                            .map(|part| format!("{}.{}", crate::nets::display::token(&part.reference), crate::nets::display::token(&key.terminal)))
                    })
                    .unwrap_or_else(|| "Unresolved net".into())
            })
        })
    }
}

/// Use the same native encoding rules for complete and selective captures.
fn baseline_format(components: &BTreeMap<u64, PartInstanceState>, nets: &[NetState]) -> &'static str {
    if nets.iter().any(|net| net.origin.is_some()) {
        NET_ORIGIN_FORMAT
    } else if nets.iter().any(|net| net.display_name.is_some()) {
        DISPLAY_FORMAT
    } else if components.values().any(|part| part.primary_quantity.is_some()) {
        QUANTITY_FORMAT
    } else if components.values().any(|component| component.package.as_ref().is_some_and(Package::extended)) {
        MULTIPAD_FORMAT
    } else {
        FORMAT
    }
}

impl crate::Session {
    /// Adopt one complete supported source snapshot as an engine-only opt-in
    /// baseline. Subsequent deletions retain physical state; repeated calls are
    /// no-ops and never silently accept later schematic connectivity changes.
    pub(crate) fn initialize_update_baseline(&mut self, params: &serde_json::Value) -> Result<(), crate::CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        if project.board.baseline.is_some() {
            return Ok(());
        }
        let source = capture_source(project)?;
        let mut choices = Baseline::current_choices(project);
        for footprint in project.board.footprints().iter().filter(|footprint| footprint.pending_removal(project)) {
            // Adoption describes actual physical state, not an excluded component's
            // independently retained desired package choice.
            choices.insert(footprint.component, Package::from_footprint(footprint));
        }
        let baseline = Baseline::capture(project, &choices, source, true).map_err(crate::CommandError::InvalidParams)?;
        if baseline.components.values().any(|component| component.package.is_none()) {
            return Err(crate::CommandError::InvalidParams(
                "Assign a supported footprint to every board-eligible component before initializing reviewed board updates.".into(),
            ));
        }
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).baseline = Some(Arc::new(baseline));
        crate::persistence::encode_documents(Arc::new(next.clone())).map_err(crate::CommandError::InvalidParams)?;
        self.change(next)?;
        Ok(())
    }
}

/// Hash the complete canonical pre-Apply native bundle, including prior accepted
/// state. A fresh incarnation is attached only after hashing, so repeated previews
/// of equal input have equal digests without recursively including their new ID.
pub(crate) fn capture_source(project: &Project) -> Result<SourceCapture, crate::CommandError> {
    use sha2::{Digest, Sha256};
    #[cfg(test)]
    super::relations::probes::hit(super::relations::probes::Op::SourceEncode);
    let documents = crate::persistence::encode_documents(Arc::new(project.clone())).map_err(crate::CommandError::InvalidParams)?;
    #[cfg(test)]
    super::relations::probes::hit(super::relations::probes::Op::SourceDigest);
    let mut digest = Sha256::new();
    digest.update(b"pcbcraft-board-source-bundle/1\0");
    for (path, bytes) in &documents {
        digest.update((path.len() as u64).to_be_bytes());
        digest.update(path.as_bytes());
        digest.update((bytes.len() as u64).to_be_bytes());
        digest.update(bytes);
    }
    Ok(SourceCapture { capture_id: crate::fresh_id()?, content_digest: format!("{:x}", digest.finalize()) })
}

/// A component-level change carries stable identity rather than reference text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComponentChange {
    Added {
        component: u64,
    },
    Removed {
        component: u64,
    },
    /// Recover correspondence without replacing the physical footprint.
    Relinked {
        previous_part_instance: u64,
        component: u64,
    },
    Definition {
        component: u64,
    },
    Package {
        component: u64,
    },
    Mapping {
        component: u64,
    },
}

impl ComponentChange {
    /// Return the stable part ID, independent of its reference or choice ID.
    pub fn component(&self) -> u64 {
        match *self {
            Self::Added { component }
            | Self::Removed { component }
            | Self::Relinked { component, .. }
            | Self::Definition { component }
            | Self::Package { component }
            | Self::Mapping { component } => component,
        }
    }
}

/// A reviewed update cannot accept incomplete package intent or incompatible placed-pad overrides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Blocker {
    MissingPackage { component: u64 },
    PadOverrideConflict { component: u64, footprint: u64, pads: Vec<String> },
}

impl Blocker {
    /// The stable part whose change is unavailable.
    pub fn component(&self) -> u64 {
        match *self {
            Self::MissingPackage { component } | Self::PadOverrideConflict { component, .. } => component,
        }
    }

    /// Explain why Apply refused. Missing-package callers retain their existing recovery wording.
    fn refusal(&self, missing_package: &str) -> String {
        match self {
            Self::MissingPackage { .. } => missing_package.into(),
            Self::PadOverrideConflict { footprint, pads, .. } => {
                let pads = pads.iter().map(|pad| format!("pad {pad}")).collect::<Vec<_>>().join(", ");
                format!("In Pad Properties, reset the board-local overrides on footprint-{footprint} ({pads}) before applying the update.")
            }
        }
    }
}

/// A net from a baseline saved before display names or net origins were stored. Its terminals
/// and authored names are unchanged, so applying the update only completes its record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetPromotion {
    pub terminals: Vec<TerminalKey>,
    /// The name the board shows now.
    pub from: String,
    /// The name it shows after Apply. Equal to `from` when only the origin was missing.
    pub to: String,
    /// Set for an unnamed net with one terminal whose accepted origin is unknown: the origin
    /// in the current schematic, which Apply records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records_origin: Option<NetOrigin>,
}

/// Deterministic differences between accepted and proposed logical inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Preview {
    pub components: Vec<ComponentChange>,
    pub removed_nets: Vec<NetState>,
    pub added_nets: Vec<NetState>,
    /// Older records that Apply completes without changing a connection. Left out of the report
    /// when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub promoted_nets: Vec<NetPromotion>,
    pub blockers: Vec<Blocker>,
}

impl Preview {
    /// Report whether no physical/electrical change awaits acceptance. Live
    /// reference/value changes and a new capture UUID alone do not create updates.
    pub fn is_noop(&self) -> bool {
        self.components.is_empty()
            && self.removed_nets.is_empty()
            && self.added_nets.is_empty()
            && self.promoted_nets.is_empty()
            && self.blockers.is_empty()
    }
}

/// Compare normalized accepted inputs without mutating either snapshot. Caller
/// commands must additionally enforce opening/revision authority before Apply.
pub fn preview(accepted: &Baseline, proposed: &Baseline) -> Result<Preview, String> {
    accepted.validate()?;
    proposed.validate()?;
    if accepted.project != proposed.project || accepted.board != proposed.board {
        return Err("board update inputs have different owners".into());
    }
    let mut changes = Vec::new();
    let mut blockers = Vec::new();
    for (&id, component) in &proposed.components {
        if component.package.is_none() {
            blockers.push(Blocker::MissingPackage { component: id });
        }
        match accepted.components.get(&id) {
            None => changes.push(ComponentChange::Added { component: id }),
            Some(previous) => {
                if (previous.library.as_str(), previous.definition.as_str(), previous.revision, &previous.terminals)
                    != (component.library.as_str(), component.definition.as_str(), component.revision, &component.terminals)
                {
                    changes.push(ComponentChange::Definition { component: id });
                }
                let identity = |package: &Option<Package>| package.as_ref().map(|p| (p.library.clone(), p.definition.clone(), p.revision));
                if identity(&previous.package) != identity(&component.package) {
                    changes.push(ComponentChange::Package { component: id });
                } else if previous.package != component.package {
                    changes.push(ComponentChange::Mapping { component: id });
                }
            }
        }
    }
    for id in accepted.components.keys().filter(|id| !proposed.components.contains_key(id)) {
        changes.push(ComponentChange::Removed { component: *id });
    }
    let (before, after) = (shown_nets(accepted), shown_nets(proposed));
    let (old, new): (BTreeSet<_>, BTreeSet<_>) = (before.iter().collect(), after.iter().collect());
    let mut removed_nets: Vec<_> = accepted.nets.iter().zip(&before).filter(|(_, shown)| !new.contains(shown)).map(|(net, _)| net.clone()).collect();
    let mut added_nets: Vec<_> = proposed.nets.iter().zip(&after).filter(|(_, shown)| !old.contains(shown)).map(|(net, _)| net.clone()).collect();
    let current: BTreeMap<&[TerminalKey], usize> = proposed.nets.iter().enumerate().map(|(index, net)| (net.terminals.as_slice(), index)).collect();
    let promoted_nets: Vec<_> = accepted
        .nets
        .iter()
        .zip(&before)
        .filter(|(_, shown)| !new.contains(shown))
        .filter_map(|(net, shown)| {
            let index = *current.get(net.terminals.as_slice())?;
            promotion(net, shown.3.as_deref()?, &proposed.nets[index], after[index].3.as_deref()?)
        })
        .collect();
    let promoted: BTreeSet<_> = promoted_nets.iter().map(|net| net.terminals.as_slice()).collect();
    removed_nets.retain(|net| !promoted.contains(net.terminals.as_slice()));
    added_nets.retain(|net| !promoted.contains(net.terminals.as_slice()));
    Ok(Preview { components: changes, removed_nets, added_nets, promoted_nets, blockers })
}

/// The promotion of an accepted net to its proposed record with the same terminals, or `None`
/// when they differ in more than what an older baseline could not store. `from` and `to` are the
/// names the board shows for them. A stored name or origin that changes is an ordinary change.
fn promotion(accepted: &NetState, from: &str, proposed: &NetState, to: &str) -> Option<NetPromotion> {
    let renamed = accepted.display_name.is_none() || from == to;
    let origin_known = accepted.accepted_origin().is_some();
    let same_origin = !origin_known || accepted.origin == proposed.origin;
    (accepted.terminals == proposed.terminals && accepted.names == proposed.names && renamed && same_origin).then(|| NetPromotion {
        terminals: accepted.terminals.clone(),
        from: from.into(),
        to: to.into(),
        records_origin: if origin_known { None } else { proposed.accepted_origin() },
    })
}

/// Outstanding changes use the default review, without opt-in designator recovery.
pub(super) fn reconcile(snapshot: &Project) -> Result<(Arc<Baseline>, Baseline, Preview), crate::CommandError> {
    let Reconciliation { accepted, proposed, changes, .. } = reconcile_with_relinks(snapshot, false)?;
    Ok((accepted, proposed, changes))
}

#[derive(Debug)]
struct Reconciliation {
    accepted: Arc<Baseline>,
    proposed: Baseline,
    changes: Preview,
    recovered: BTreeMap<u64, u64>,
}

/// Shared read-only reconciliation. Only Update PCB goes on to create a selectable plan.
fn reconcile_with_relinks(snapshot: &Project, relink_by_designator: bool) -> Result<Reconciliation, crate::CommandError> {
    let source = capture_source(snapshot)?;
    reconcile_with_source(snapshot, source, relink_by_designator)
}

/// Compare current inputs with a captured source without mutating the project or creating a plan.
fn reconcile_with_source(snapshot: &Project, source: SourceCapture, relink_by_designator: bool) -> Result<Reconciliation, crate::CommandError> {
    use crate::CommandError;
    let mut accepted = if let Some(baseline) = &snapshot.board.baseline {
        Arc::clone(baseline)
    } else if snapshot.board.footprints().is_empty() {
        let target = snapshot.board_target().ok_or_else(|| CommandError::Unavailable("no physical board is available".into()))?;
        Arc::new(Baseline::empty(target.project, target.board, source.clone()).map_err(CommandError::InvalidParams)?)
    } else {
        return Err(CommandError::Unavailable(
            "Initialize the existing board's accepted baseline before previewing changes; its earlier accepted history is unavailable.".into(),
        ));
    };
    let mut desired = Baseline::current_choices(snapshot);
    let recovered =
        if relink_by_designator && !accepted.components.is_empty() { relink::pairs(snapshot, &accepted, &mut desired) } else { BTreeMap::new() };
    let proposed = Baseline::proposed(snapshot, &desired, source).map_err(CommandError::InvalidParams)?;
    if !recovered.is_empty() {
        relink::remap(Arc::make_mut(&mut accepted), &recovered);
    }
    let mut changes = preview_for_board(&snapshot.board, &accepted, &proposed).map_err(CommandError::InvalidParams)?;
    changes
        .components
        .extend(recovered.iter().map(|(&previous_part_instance, &component)| ComponentChange::Relinked { previous_part_instance, component }));
    Ok(Reconciliation { accepted, proposed, changes, recovered })
}

/// Add placement checks to the logical review. Both the cached preview and
/// candidate construction use this check before accepting a package change.
fn preview_for_board(board: &Board, accepted: &Baseline, proposed: &Baseline) -> Result<Preview, String> {
    let mut plan = preview(accepted, proposed)?;
    for change in &plan.components {
        let ComponentChange::Package { component } = *change else { continue };
        let Some(footprint) = board.by_component.get(&component).and_then(|&index| board.footprints().get(index)) else { continue };
        let Some(package) = proposed.components.get(&component).and_then(|part| part.package.as_ref()) else { continue };
        let pads = incompatible_pad_overrides(board, footprint, package);
        if !pads.is_empty() {
            plan.blockers.push(Blocker::PadOverrideConflict { component, footprint: footprint.id, pads });
        }
    }
    Ok(plan)
}

/// Net membership, authored names, origin and the name the board shows.
type ShownNet<'a> = (&'a [TerminalKey], &'a [String], Option<NetOrigin>, Option<String>);

/// One comparison key per net, in record order. A baseline saved before display names
/// were stored shows its fallback name, so reopening it proposes no change that Apply
/// would not make.
fn shown_nets(baseline: &Baseline) -> Vec<ShownNet<'_>> {
    baseline
        .nets
        .iter()
        .enumerate()
        .map(|(index, net)| (net.terminals.as_slice(), net.names.as_slice(), net.origin, baseline.net_name(index)))
        .collect()
}

/// Build a complete physical candidate with its matching accepted baseline installed,
/// without changing the input project. Revision checks and single-step publication
/// belong to the caller. Missing or unsupported assets and removal of locked
/// placements are refused without a partial candidate. A compatible revision
/// keeps its board-local pad overrides, and an incompatible one is refused.
pub fn apply_candidate(project: &Project, accepted: &Baseline, proposed: &Baseline) -> Result<(Project, Baseline), String> {
    build_full_candidate(project, accepted, proposed, true)
}

/// Build a complete physical candidate for previewing relation effects without refusing
/// locked removals, so the caller can still review choices and exclude locked removals.
pub(super) fn apply_candidate_for_preview(project: &Project, accepted: &Baseline, proposed: &Baseline) -> Result<Project, String> {
    build_full_candidate(project, accepted, proposed, false).map(|(next, _)| next)
}

fn build_full_candidate(project: &Project, accepted: &Baseline, proposed: &Baseline, check_locks: bool) -> Result<(Project, Baseline), String> {
    #[cfg(test)]
    super::relations::probes::hit(super::relations::probes::Op::BuildEco);
    let target = project.boards().next().map(|board| board.target).ok_or("no physical board is available")?;
    if target.project != proposed.project || target.board != proposed.board {
        return Err("board update target is not the current board".into());
    }
    let plan = preview_for_board(&project.board, accepted, proposed)?;
    if let Some(blocker) = plan.blockers.first() {
        return Err(blocker.refusal("board update has unresolved package assignments"));
    }
    proposed.validate_assets(project)?;
    let choices = proposed.components.iter().filter_map(|(&id, component)| component.package.clone().map(|package| (id, package))).collect();
    if Baseline::proposed(project, &choices, proposed.source.clone())? != *proposed {
        return Err("board update no longer matches the current schematic".into());
    }
    validate_predecessor(project, accepted)?;
    if plan.is_noop() {
        return Ok((project.clone(), accepted.clone()));
    }
    if check_locks {
        require_unlocked_removals(project, accepted, proposed)?;
    }
    Ok((install_candidate(project, proposed, false)?, proposed.clone()))
}

/// Build a detached subset of a current, session-owned plan and check its pinned assets.
/// The Apply command checks the bounded native encoding before publishing the candidate.
fn apply_selected_candidate(project: &Project, accepted: &Baseline, selected: &Baseline) -> Result<Project, String> {
    build_selected_candidate(project, accepted, selected, true)
}

/// Build a detached subset candidate for previewing relation effects without refusing
/// locked removals; Apply still enforces locks before publishing.
pub(super) fn apply_selected_candidate_for_preview(project: &Project, accepted: &Baseline, selected: &Baseline) -> Result<Project, String> {
    build_selected_candidate(project, accepted, selected, false)
}

fn build_selected_candidate(project: &Project, accepted: &Baseline, selected: &Baseline, check_locks: bool) -> Result<Project, String> {
    #[cfg(test)]
    super::relations::probes::hit(super::relations::probes::Op::BuildEco);
    let plan = preview_for_board(&project.board, accepted, selected)?;
    if let Some(blocker) = plan.blockers.first() {
        return Err(blocker.refusal("board update has unresolved package assignments"));
    }
    validate_predecessor(project, accepted)?;
    selected.validate_assets(project)?;
    if check_locks {
        require_unlocked_removals(project, accepted, selected)?;
    }
    install_candidate(project, selected, true)
}

/// Refuse removal of any locked schematic-owned placement present in `accepted` and
/// absent from `target`. Looks up only proposed removals via `by_component`.
pub(super) fn require_unlocked_removals(project: &Project, accepted: &Baseline, target: &Baseline) -> Result<(), String> {
    let removed_placements = accepted.components.keys().filter(|id| !target.components.contains_key(id)).filter_map(|component| {
        #[cfg(test)]
        REMOVAL_PLACEMENT_LOOKUPS.set(REMOVAL_PLACEMENT_LOOKUPS.get() + 1);
        project.board.footprints().get(*project.board.by_component.get(component)?)
    });
    super::transform::require_unlocked_placements(project, removed_placements.map(Some)).map_err(|error| error.to_string())
}

/// An update must not overwrite geometry whose package contradicts its predecessor.
fn validate_predecessor(project: &Project, accepted: &Baseline) -> Result<(), String> {
    if project.board.footprints().iter().any(|footprint| footprint.schematic_owner().is_some() && accepted.validate_footprint(footprint).is_err()) {
        return Err("existing footprint differs from its accepted source package".into());
    }
    Ok(())
}

/// Publish physical changes into a detached project. A selective acceptance
/// leaves any unaccepted live package intent in place for the next review.
fn install_candidate(project: &Project, proposed: &Baseline, preserve_intent: bool) -> Result<Project, String> {
    let mut next = project.clone();
    let board = Arc::make_mut(&mut next.board);
    board.footprints.retain(|footprint| footprint.schematic_owner().is_none_or(|owner| proposed.components.contains_key(&owner)));
    board.reindex_footprints();
    for footprint in &mut board.footprints {
        let Some(owner) = footprint.schematic_owner() else { continue };
        let package = proposed.components.get(&owner).and_then(|component| component.package.as_ref()).ok_or("missing accepted package")?;
        // A different physical definition must be marked again; matching pad labels are not proof of equal probe access.
        if footprint.library != package.library || footprint.definition != package.definition || footprint.definition_revision != package.revision {
            footprint.test_points.clear();
        }
        footprint.library = package.library.clone();
        footprint.definition = package.definition.clone();
        footprint.definition_revision = package.revision;
        footprint.mapping = package.library.as_ref().map(|_| package.mapping.clone());
        footprint.unconnected_pads = package.unconnected_pads.clone();
        footprint.pin_1_pad = if package.library.is_some() {
            0
        } else {
            match package.mapping.get("1").and_then(|pads| pads.first()) {
                Some("1") => 1,
                Some("2") => 2,
                _ => return Err("invalid legacy marker mapping".into()),
            }
        };
        if !footprint.valid() {
            return Err("replacement footprint is outside supported bounds".into());
        }
    }
    // Excluded components keep their authored choices for a later unexclude.
    // They do not become accepted physical members or force a pending update.
    board.assignments.retain(|id, _| {
        if preserve_intent {
            project.components.contains_key(id) || proposed.components.contains_key(id)
        } else {
            project.components.contains_key(id) && !project.component_is_board_eligible(*id)
        }
    });
    // A subset changes the accepted baseline, not the authored choices. Included
    // packages already come from live assignments or existing placements; a skipped
    // package in the subset may be historical and must not become live intent again.
    if !preserve_intent {
        for (&id, part) in &proposed.components {
            if let Some(assignment) = part.package.as_ref().and_then(|package| package.assignment(id)) {
                board.assignments.entry(id).or_insert(assignment);
            }
        }
    }
    let used: BTreeSet<_> = board
        .assignments
        .values()
        .map(super::assignment::Assignment::key)
        .chain(board.footprints.iter().filter_map(Footprint::key))
        .chain(proposed.package_keys())
        .collect();
    board.definitions.retain(|key, _| used.contains(key));
    board.baseline = Some(Arc::new(proposed.clone()));
    Ok(next)
}

/// A local override replaces its entire pad record. Return every pad that cannot
/// carry forward because the definition, default, terminal, or process settings differ.
fn incompatible_pad_overrides(board: &Board, footprint: &Footprint, package: &Package) -> Vec<String> {
    if footprint.pad_overrides.is_empty() {
        return Vec::new();
    }
    let all_overrides = || footprint.pad_overrides.keys().cloned().collect();
    let (Some(before), Some(library)) = (board.definition_for(footprint), &package.library) else { return all_overrides() };
    if before.library != *library || before.id != package.definition || before.revision >= package.revision {
        return all_overrides();
    }
    let Some(after) = board.definitions.get(&(library.clone(), package.definition.clone(), package.revision)) else { return all_overrides() };
    if before.process != after.process {
        return all_overrides();
    }
    let old_pads: BTreeMap<_, _> = before.pads.iter().map(|pad| (pad.number.as_str(), pad)).collect();
    let new_pads: BTreeMap<_, _> = after.pads.iter().map(|pad| (pad.number.as_str(), pad)).collect();
    let old_terminals = footprint.terminals_by_pad();
    let new_terminals: BTreeMap<_, _> =
        package.mapping.iter().flat_map(|(terminal, pads)| pads.pads().iter().map(move |pad| (pad.as_str(), terminal.as_str()))).collect();
    footprint
        .pad_overrides
        .keys()
        .filter(|number| {
            let number = number.as_str();
            old_pads.get(number).is_none_or(|before| new_pads.get(number) != Some(before)) || old_terminals.get(number) != new_terminals.get(number)
        })
        .cloned()
        .collect()
}

/// Check canonical identity order while rejecting duplicates without allocating a set.
fn strictly_sorted<T: Ord>(values: &[T]) -> bool {
    values.windows(2).all(|pair| pair[0] < pair[1])
}

/// Bound accepted terminal mappings while decoding and reject duplicate JSON keys
/// before a later entry can silently replace the historical pin correspondence.
fn mapping_records<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, crate::library::parts::PadIds>, D::Error> {
    struct Mapping;
    impl<'de> Visitor<'de> for Mapping {
        type Value = BTreeMap<String, crate::library::parts::PadIds>;

        /// Describe the exact mapping vocabulary and its supported terminal count.
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(formatter, "at most {} unique terminal-to-pad mappings", crate::library::MAX_TERMINALS)
        }

        /// Check bounds and uniqueness while consuming entries, including duplicate
        /// keys whose final overwritten value would otherwise form a valid bijection.
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut mapping = BTreeMap::new();
            while let Some((terminal, pad)) = map.next_entry::<String, crate::library::parts::PadIds>()? {
                if mapping.len() >= crate::library::MAX_TERMINALS
                    || PinNumber::new(&terminal).is_none()
                    || !pad.valid()
                    || mapping.insert(terminal, pad).is_some()
                {
                    return Err(serde::de::Error::custom("duplicate, excessive or invalid accepted terminal mapping"));
                }
            }
            Ok(mapping)
        }
    }
    deserializer.deserialize_map(Mapping)
}

/// Reject duplicate and noncanonical numeric map keys rather than letting JSON
/// silently overwrite one historical component with another spelling of its ID.
fn component_records<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<u64, PartInstanceState>, D::Error> {
    struct Records;
    impl<'de> Visitor<'de> for Records {
        type Value = BTreeMap<u64, PartInstanceState>;

        /// Describe the bounded canonical object expected from the native codec.
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a bounded map of canonical positive component IDs")
        }

        /// Enforce uniqueness while parsing, before a duplicate entry can overwrite history.
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut records = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, PartInstanceState>()? {
                let id = key.parse::<u64>().map_err(serde::de::Error::custom)?;
                if key != id.to_string() || records.len() >= MAX_SYMBOLS || records.insert(id, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate, excessive or noncanonical baseline component ID"));
                }
            }
            Ok(records)
        }
    }
    deserializer.deserialize_map(Records)
}

#[cfg(test)]
mod retention_tests;
#[cfg(test)]
mod tests;
