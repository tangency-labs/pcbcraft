//! Which supply pins a decoupling capacitor serves, and how far from them it may be.
//!
//! A tie belongs to the capacitor's component and names the part and the pins it decouples, by pin
//! number. It stays when the part is replaced, moved or deleted, so a pin that is gone is reported
//! instead of forgotten. The board measures each tie from pad edge to pad edge, between the pads of
//! the capacitor and the pin that share a net. Design checks compare that with the tie's own limit,
//! or with the project's default when it has none.

use crate::{
    CommandError, Project, Session,
    board::{
        drc::{Kind, Measure, Origin, Violation},
        geometry::Contour,
        view::{BoardView, FootprintView, PadView},
    },
    schematic::{ElectricalType, MAX_CENTER_NM, PinDefinition, Point, wiring::parse_id},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Add, replace and remove ties and set the default limit, in one undo step.
pub const EDIT: &str = "decoupling.edit";
/// List every tie with its measured distance on one board, without editing.
pub const INSPECT: &str = "decoupling.inspect";
/// The most ties one request edits and one project holds.
pub const MAX_TIES: usize = 4096;
/// The most pins one capacitor serves.
pub const MAX_PINS: usize = 64;

/// The pins one capacitor serves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tie {
    /// Component number of the capacitor.
    pub capacitor: u64,
    /// Component number of the part it serves. The part may have been deleted since.
    pub part: u64,
    /// Pin numbers of that part, sorted. The capacitor serves the nearest one.
    pub pins: Vec<String>,
    /// The longest allowed distance; the project's default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_distance_nm: Option<i64>,
}

/// Keep each capacitor on the net it serves when `pins` of `part` trade places on the schematic:
/// a tied pin becomes the pin its net moved to. Pins stay sorted; other ties stay shared.
pub(crate) fn follow_pins(ties: &mut std::sync::Arc<Decoupling>, part: u64, pins: &BTreeMap<String, String>) {
    let moves = |tie: &Tie| tie.part == part && tie.pins.iter().any(|pin| pins.contains_key(pin));
    if !ties.ties.iter().any(moves) {
        return;
    }
    for tie in std::sync::Arc::make_mut(ties).ties.iter_mut().filter(|tie| moves(tie)) {
        for pin in &mut tie.pins {
            if let Some(to) = pins.get(pin) {
                pin.clone_from(to);
            }
        }
        tie.pins.sort();
    }
}

/// All ties of a project and the limit of those without their own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decoupling {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_distance_nm: Option<i64>,
    /// In the order of the capacitors' component numbers, one per capacitor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ties: Vec<Tie>,
}

impl Decoupling {
    /// Whether there is nothing to store.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The tie of one capacitor.
    pub fn tie(&self, capacitor: u64) -> Option<&Tie> {
        self.ties.binary_search_by_key(&capacitor, |tie| tie.capacitor).ok().map(|index| &self.ties[index])
    }

    /// The limit that applies to a tie, if any.
    pub fn limit_nm(&self, tie: &Tie) -> Option<i64> {
        tie.max_distance_nm.or(self.max_distance_nm)
    }

    /// Check stored or edited ties: sorted with one per capacitor, nonzero component numbers, pins
    /// sorted without repeats, limits positive, and no capacitor that serves itself. Whether the
    /// capacitor exists is checked by the caller that knows the components.
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.ties.len() > MAX_TIES {
            return Err(format!("a project has at most {MAX_TIES} decoupling ties"));
        }
        if !self.ties.is_sorted_by(|a, b| a.capacitor < b.capacitor) {
            return Err("decoupling ties must be in capacitor order, one per capacitor".into());
        }
        let limits = self.ties.iter().map(|tie| tie.max_distance_nm).chain([self.max_distance_nm]);
        if !limits.flatten().all(|limit| (1..=MAX_CENTER_NM).contains(&limit)) {
            return Err(format!("a decoupling distance is from 1 to {MAX_CENTER_NM} nm"));
        }
        for tie in &self.ties {
            let name = format!("the decoupling tie of component-{}", tie.capacitor);
            if tie.capacitor == 0 {
                return Err("a decoupling tie must name its capacitor".into());
            }
            if tie.part == tie.capacitor || tie.part == 0 {
                return Err(format!("{name} must name another part"));
            }
            if tie.pins.is_empty() || tie.pins.len() > MAX_PINS || !tie.pins.is_sorted_by(|a, b| a < b) || !tie.pins.iter().all(|pin| valid_pin(pin))
            {
                return Err(format!("{name} must name 1 to {MAX_PINS} different pin numbers in order"));
            }
        }
        Ok(())
    }

    /// Put a tie in place of the capacitor's earlier one.
    fn set(&mut self, tie: Tie) {
        match self.ties.binary_search_by_key(&tie.capacitor, |tie| tie.capacitor) {
            Ok(index) => self.ties[index] = tie,
            Err(index) => self.ties.insert(index, tie),
        }
    }

    /// Forget the tie of a capacitor that leaves the project.
    pub(crate) fn remove(&mut self, capacitor: u64) -> Option<Tie> {
        self.ties.binary_search_by_key(&capacitor, |tie| tie.capacitor).ok().map(|index| self.ties.remove(index))
    }

    /// The ties among `components` only, with the default limit left out, for a copied fragment.
    pub(crate) fn within(&self, components: &BTreeSet<u64>) -> Self {
        let ties = self.ties.iter().filter(|tie| components.contains(&tie.capacitor) && components.contains(&tie.part)).cloned();
        Self { max_distance_nm: None, ties: ties.collect() }
    }

    /// Add the ties of a pasted fragment under the new component numbers. A capacitor in
    /// `retained` is already in the destination, as when a Cut is relocated, and keeps its current
    /// tie: a captured one never adds, replaces or restores it. When that current tie still names
    /// the captured tie's part and the paste copies that part under a new number, it follows the
    /// copy and keeps its own pins and limit.
    pub(crate) fn paste(&mut self, copied: &Self, components: &BTreeMap<u64, u64>, retained: &BTreeSet<u64>) {
        for tie in &copied.ties {
            let (Some(&capacitor), Some(&part)) = (components.get(&tie.capacitor), components.get(&tie.part)) else { continue };
            if !retained.contains(&tie.capacitor) {
                self.set(Tie { capacitor, part, ..tie.clone() });
                continue;
            }
            if let Ok(index) = self.ties.binary_search_by_key(&capacitor, |tie| tie.capacitor) {
                let current = &mut self.ties[index];
                if current.part == tie.part && part != tie.part {
                    current.part = part;
                }
            }
        }
    }
}

/// A pin number as symbols accept them.
fn valid_pin(pin: &str) -> bool {
    (1..=8).contains(&pin.len()) && pin.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'_' | b'-'))
}

/// A part whose supply pins a capacitor could serve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// `component-N`.
    pub part: String,
    pub reference: String,
    /// The part's pins on the capacitor's nets, in the symbol's order.
    pub pins: Vec<PinChoice>,
}

/// One pin of a [`Choice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinChoice {
    pub number: String,
    pub name: Option<String>,
    /// Whether the pin takes supply power, by its selected function.
    pub supply: bool,
    /// Whether it is on the capacitor's ground net.
    pub ground: bool,
}

impl Choice {
    /// The pins to offer first: the supply pins off the ground net, or every pin off it when
    /// none is marked as a supply.
    pub fn suggested(&self) -> Vec<String> {
        let pins = || self.pins.iter().filter(|pin| !pin.ground);
        let any = pins().any(|pin| pin.supply);
        pins().filter(|pin| pin.supply || !any).map(|pin| pin.number.clone()).collect()
    }
}

/// Whether ties are meant for this part: its symbol numbers parts with `C`, or it has a tie.
pub fn is_capacitor(project: &Project, component: &str) -> bool {
    let part = parse_id(component, "component-").and_then(|id| project.components.get(&id));
    part.is_some_and(|part| part.definition.reference_prefix() == "C" || project.decoupling.tie(part.ordinal).is_some())
}

/// Whether a net's name says that it is a ground, such as `GND`, `AGND`, `GND_USB` or `VSS`.
fn is_ground_name(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.contains("GND") || name.starts_with("VSS") || matches!(name.as_str(), "0" | "0V" | "GROUND" | "EARTH")
}

/// For each of `capacitors`, the parts whose pins it could serve, by reference. These are the
/// parts, other than capacitors and power symbols, with a pin on one of its nets. A part that is
/// only on the capacitor's ground nets is left out. Ground is every net named as one, or the net
/// with the most terminals when no net is. A capacitor between two named grounds, such as `AGND`
/// and `DGND`, is offered no part. An unknown ID gets an empty list.
pub fn choices(project: &Project, capacitors: &[String]) -> Vec<Vec<Choice>> {
    let connectivity = project.electrical_connectivity();
    let wanted: BTreeMap<u64, usize> = capacitors.iter().enumerate().filter_map(|(index, id)| Some((parse_id(id, "component-")?, index))).collect();
    let owners: BTreeMap<u64, u64> = project.all_symbols().map(|symbol| (symbol.ordinal, symbol.component)).collect();
    let mut own = vec![BTreeSet::new(); capacitors.len()];
    for (net, terminals) in connectivity.nets.iter().enumerate() {
        for &index in terminals.iter().filter_map(|terminal| wanted.get(owners.get(&terminal.symbol)?)) {
            own[index].insert(net);
        }
    }
    let part_choices = |nets: &BTreeSet<usize>| {
        let named = |net: &usize| connectivity.names.get(*net).is_some_and(|names| names.iter().any(|name| is_ground_name(name)));
        let mut grounds: BTreeSet<usize> = nets.iter().copied().filter(named).collect();
        if grounds.is_empty() {
            grounds = nets.iter().copied().max_by_key(|net| connectivity.nets[*net].len()).filter(|_| nets.len() > 1).into_iter().collect();
        }
        // Each part's pins on these nets, with whether the net is a ground.
        let mut parts: BTreeMap<u64, BTreeMap<&str, bool>> = BTreeMap::new();
        for &net in nets {
            for terminal in &connectivity.nets[net] {
                if let Some(owner) = owners.get(&terminal.symbol) {
                    parts.entry(*owner).or_default().insert(terminal.number(), grounds.contains(&net));
                }
            }
        }
        parts.retain(|_, pins| pins.values().any(|ground| !ground));
        let mut listed: Vec<Choice> = parts
            .into_iter()
            .filter_map(|(id, numbers)| {
                let part = project.components.get(&id)?;
                if part.definition.reference_prefix() == "C" || part.definition.power_terminal().is_some() {
                    return None;
                }
                let pin = |pin: &PinDefinition| {
                    let (name, kind) = project.effective_pin(part, pin);
                    let ground = *numbers.get(pin.number.as_str())?;
                    Some(PinChoice { number: pin.number.clone(), name: name.map(str::to_owned), supply: kind == ElectricalType::PowerIn, ground })
                };
                let pins = part.definition.pins().iter().filter_map(pin).collect();
                Some(Choice { part: format!("component-{id}"), reference: part.reference().to_owned(), pins })
            })
            .collect();
        listed.sort_by(|a, b| crate::authoring::natural_cmp(&a.reference, &b.reference));
        listed
    };
    let mut found: Vec<_> = own.iter().map(part_choices).collect();
    for (offered, capacitor) in found.iter_mut().zip(capacitors) {
        offered.retain(|choice| choice.part != *capacitor);
    }
    found
}

/// One requested tie, with component IDs as the commands write them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    capacitor: String,
    part: String,
    pins: Vec<String>,
    max_distance_nm: Option<i64>,
}

/// The command schema of the requested ties.
pub(crate) fn ties_schema() -> Value {
    let component = json!({"type":"string","pattern":"^component-[1-9][0-9]*$"});
    json!({"type":"array","minItems":1,"maxItems":MAX_TIES,"items":{"type":"object","additionalProperties":false,"required":["capacitor","part","pins"],
        "properties":{"capacitor":component,"part":component,
            "pins":{"type":"array","minItems":1,"maxItems":MAX_PINS,"uniqueItems":true,"items":{"type":"string","pattern":"^[A-Za-z0-9+_-]{1,8}$"}},
            "max_distance_nm":{"type":["integer","null"],"minimum":1,"maximum":MAX_CENTER_NM}}}})
}

/// Accept a list of 1 to [`MAX_TIES`] rows of any shape. [`Session::edit_decoupling`] reads each
/// row against [`ties_schema`] and checks its components and pins, so a refusal, including one for
/// a row that is not an object, names the row.
pub(crate) fn valid_ties(value: &Value) -> bool {
    value.as_array().is_some_and(|rows| (1..=MAX_TIES).contains(&rows.len()))
}

/// One end of a measured tie.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct End {
    /// `footprint-N`.
    pub footprint: String,
    pub reference: String,
    pub pad: String,
    /// The pin this pad belongs to.
    pub pin: String,
    pub at: Point,
}

/// What the board says about one tie.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    /// The capacitor or the part is not placed on this board, so there is nothing to measure yet.
    NotPlaced,
    /// The part is no longer in the project.
    PartMissing,
    /// None of the capacitor's pads is on the net of one of the pins.
    NoSharedNet,
    /// The pads share a net, but the geometry refused to compare some of their copper, so the
    /// distance is unknown.
    Unmeasured,
    /// The shortest distance between a pad of the capacitor and a pad of one of the pins on the
    /// same net, from edge to edge. Zero where they touch or overlap.
    /// [`Row`] writes these fields next to its own, so the two pads need keys of their own.
    Measured {
        distance_nm: i64,
        #[serde(rename = "capacitor_pad")]
        capacitor: Box<End>,
        #[serde(rename = "pin_pad")]
        pin: Box<End>,
    },
}

/// One tie with its limit and its measurement on a board.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    /// `component-N` of the capacitor.
    pub capacitor: String,
    pub capacitor_reference: String,
    /// `component-N` of the part it serves.
    pub part: String,
    /// Absent when the part was deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_reference: Option<String>,
    pub pins: Vec<String>,
    /// Pins the part does not have, for example after it was replaced.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_pins: Vec<String>,
    /// The limit that applies, from the tie or the project; absent when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_distance_nm: Option<i64>,
    /// Whether the limit is the project's default.
    pub default_limit: bool,
    #[serde(flatten)]
    pub state: State,
}

impl Row {
    /// Whether the measured distance is over the limit.
    pub fn too_far(&self) -> bool {
        matches!((&self.state, self.max_distance_nm), (State::Measured { distance_nm, .. }, Some(limit)) if *distance_nm > limit)
    }

    /// `pin 5` or `pins 5, 8` with the part's designator.
    fn target(&self) -> String {
        let noun = if self.pins.len() == 1 { "pin" } else { "pins" };
        format!("{} {noun} {}", self.part_reference.as_deref().unwrap_or("the deleted part"), self.pins.join(", "))
    }
}

/// A placement that takes part in a tie, with its resolved pads.
struct Placed<'a, 'v, 'f> {
    record: &'a crate::board::Footprint,
    view: Cow<'v, FootprintView<'f>>,
}

/// The pads of one placement that belong to `pins`, each with its pin.
fn pads<'p>(placed: &'p Placed<'_, '_, '_>, pins: &[String]) -> Vec<(String, &'p PadView)> {
    let mut found = Vec::new();
    for pin in pins {
        for number in placed.record.pads_for(pin) {
            found.extend(placed.view.pads.iter().filter(|pad| pad.number == number.as_str()).map(|pad| (pin.clone(), pad)));
        }
    }
    found
}

/// The copper a distance is measured to: every effective land of the pad, so a pad-stack override
/// that replaces the shared land counts instead of it, or its centre for a legacy marker. A
/// physical pad whose copper is omitted on every layer has none, so it is not measured.
fn lands(pad: &PadView) -> Vec<Contour> {
    if pad.copper.is_none() {
        return vec![Contour::capsule(pad.center, pad.center, 0.)];
    }
    pad.copper_lands().map(|land| land.contour()).collect()
}

/// The least edge-to-edge gap between any land of `a` and any land of `b`, never below zero.
/// `None` when the geometry refuses to compare one pair, so the least gap is unknown.
fn least_gap(a: &[Contour], b: &[Contour]) -> Option<f64> {
    let mut least = f64::INFINITY;
    for one in a {
        for other in b {
            let gap = one.gap(other);
            // `Contour::gap` answers a refused comparison with this value instead of a distance.
            if gap == f64::MIN_POSITIVE {
                return None;
            }
            least = least.min(gap.max(0.));
        }
    }
    Some(least)
}

impl<'a> BoardView<'a> {
    /// Measure every tie of the project on this board, in capacitor order.
    pub fn decoupling(self) -> Vec<Row> {
        let placed = self.tied_placements();
        self.project().decoupling.ties.iter().filter_map(|tie| self.measure(tie, &placed)).collect()
    }

    /// Measure the ties of the footprints named in `focus` between already resolved `footprints`, for
    /// drawing. `moved` may put one of those placements somewhere else first: it returns the
    /// footprint as it is shown, or `None` to use it as it is.
    pub fn decoupling_shown<'f>(
        self,
        footprints: &[FootprintView<'f>],
        focus: &BTreeSet<String>,
        moved: impl Fn(&FootprintView<'f>) -> Option<FootprintView<'f>>,
    ) -> Vec<Row> {
        let ties = &self.project().decoupling.ties;
        if ties.is_empty() || focus.is_empty() {
            return Vec::new();
        }
        let focus: BTreeSet<u64> = focus.iter().filter_map(|id| self.placement(id)?.schematic_owner()).collect();
        let ties: Vec<_> = ties.iter().filter(|tie| focus.contains(&tie.capacitor) || focus.contains(&tie.part)).collect();
        let wanted: BTreeMap<String, u64> = ties.iter().flat_map(|tie| [tie.capacitor, tie.part]).map(|id| (format!("component-{id}"), id)).collect();
        let placed = footprints.iter().filter_map(|footprint| {
            let component = *wanted.get(&footprint.component)?;
            let view = moved(footprint).map_or(Cow::Borrowed(footprint), Cow::Owned);
            Some((component, Placed { record: self.placement(&footprint.id)?, view }))
        });
        let placed = placed.collect();
        ties.into_iter().filter_map(|tie| self.measure(tie, &placed)).collect()
    }

    /// The placements that take part in a tie, by component number. Other placements are not resolved.
    fn tied_placements(self) -> BTreeMap<u64, Placed<'a, 'a, 'a>> {
        let project = self.project();
        let wanted: BTreeSet<u64> = project.decoupling.ties.iter().flat_map(|tie| [tie.capacitor, tie.part]).collect();
        if wanted.is_empty() {
            return BTreeMap::new();
        }
        let records = project.board.footprints().iter().filter(|record| record.schematic_owner().is_some_and(|owner| wanted.contains(&owner)));
        let placed = self.copper_of(records).filter_map(|view| {
            let record = self.placement(&view.id)?;
            Some((record.schematic_owner()?, Placed { record, view: Cow::Owned(view) }))
        });
        placed.collect()
    }

    /// Measure one tie between the placements in `placed`. `None` when the capacitor itself is gone.
    /// Pads without copper are left out; when any pair on a shared net cannot be compared the tie
    /// is [`State::Unmeasured`] instead of reporting a distance.
    fn measure(self, tie: &Tie, placed: &BTreeMap<u64, Placed<'_, '_, '_>>) -> Option<Row> {
        let capacitor = self.project().components.get(&tie.capacitor)?;
        let state = match (placed.get(&tie.capacitor), placed.get(&tie.part)) {
            (Some(from), Some(to)) => {
                let all: Vec<String> = capacitor.definition.pins().iter().map(|pin| pin.number.clone()).collect();
                let [ours, theirs] = [pads(from, &all), pads(to, &tie.pins)];
                let end = |footprint: &FootprintView<'_>, pin: &str, pad: &PadView| End {
                    footprint: footprint.id.clone(),
                    reference: footprint.reference.to_string(),
                    pad: pad.number.clone(),
                    pin: pin.to_owned(),
                    at: pad.center,
                };
                let theirs: Vec<_> =
                    theirs.into_iter().map(|(pin, pad)| (pin, pad, lands(pad))).filter(|(_, _, copper)| !copper.is_empty()).collect();
                let mut best: Option<(f64, State)> = None;
                let mut refused = false;
                for (pin, pad) in &ours {
                    let copper = lands(pad);
                    if copper.is_empty() {
                        continue;
                    }
                    for (other_pin, other, other_copper) in
                        theirs.iter().filter(|(_, other, _)| pad.net_membership.is_some() && other.net_membership == pad.net_membership)
                    {
                        let Some(gap) = least_gap(&copper, other_copper) else {
                            refused = true;
                            continue;
                        };
                        if best.as_ref().is_none_or(|(least, _)| gap < *least) {
                            let (capacitor, pin) = (Box::new(end(&from.view, pin, pad)), Box::new(end(&to.view, other_pin, other)));
                            best = Some((gap, State::Measured { distance_nm: gap.round() as i64, capacitor, pin }));
                        }
                    }
                }
                // A refused pair may be the nearest one, so no distance is reported at all.
                if refused { State::Unmeasured } else { best.map_or(State::NoSharedNet, |(_, state)| state) }
            }
            _ => State::NotPlaced,
        };
        self.project().tie_row(tie, state)
    }

    /// The design check findings of all ties: a capacitor too far from its pins, and one whose
    /// part or pins are gone or on another net, or whose distance cannot be measured. A tie without
    /// a limit is only checked for those.
    /// Parts that are not placed yet give no finding.
    pub(crate) fn decoupling_violations(self) -> Vec<Violation> {
        let placed = self.tied_placements();
        let mut found = Vec::new();
        let mm = |nm: i64| format!("{:.3} mm", nm as f64 / 1e6);
        for tie in &self.project().decoupling.ties {
            let (Some(row), Some(Placed { view: footprint, .. })) = (self.measure(tie, &placed), placed.get(&tie.capacitor)) else { continue };
            let name = &row.capacitor_reference;
            let origin = if row.default_limit { Origin::Project } else { Origin::Tie };
            let mut push = |kind, message, at, items, measure| {
                found.push(Violation { origin, kind, message, at, items, clearance: None, nets: Vec::new(), measure });
            };
            let own = || vec![footprint.id.clone()];
            // A part that is not placed yet gives no finding, also for its missing pins.
            if !row.missing_pins.is_empty() && !matches!(row.state, State::NotPlaced) {
                let (noun, part) = (if row.missing_pins.len() == 1 { "pin" } else { "pins" }, row.part_reference.as_deref().unwrap_or_default());
                let message = format!("{name} is tied to {noun} {} of {part}, which the part does not have", row.missing_pins.join(", "));
                push(Kind::DecouplingUnavailable, message, footprint.position, own(), None);
            }
            match &row.state {
                State::PartMissing => {
                    push(Kind::DecouplingUnavailable, format!("{name} is tied to a part that was deleted"), footprint.position, own(), None);
                }
                State::NoSharedNet if row.missing_pins.len() < row.pins.len() => {
                    push(Kind::DecouplingUnavailable, format!("{name} has no pad on the net of {}", row.target()), footprint.position, own(), None);
                }
                State::Unmeasured => {
                    let message = format!("{name} cannot be measured against {}", row.target());
                    push(Kind::DecouplingUnavailable, message, footprint.position, own(), None);
                }
                State::Measured { distance_nm, capacitor, pin } if row.too_far() => {
                    let message = format!(
                        "{name} is {} from {} pin {}, over the {} limit",
                        mm(*distance_nm),
                        pin.reference,
                        pin.pin,
                        mm(row.max_distance_nm.unwrap_or_default())
                    );
                    let at = Point { x_nm: capacitor.at.x_nm.midpoint(pin.at.x_nm), y_nm: capacitor.at.y_nm.midpoint(pin.at.y_nm) };
                    let measure = row.max_distance_nm.map(|limit| Measure::new(*distance_nm as f64, limit));
                    push(Kind::DecouplingDistance, message, at, [capacitor, pin].map(|end| format!("{}:{}", end.footprint, end.pad)).into(), measure);
                }
                _ => {}
            }
        }
        found
    }
}

impl Project {
    /// The decoupling ties and their default limit.
    pub fn decoupling(&self) -> &Decoupling {
        &self.decoupling
    }

    /// Every tie in capacitor order: measured on the project's only board, or listed as not placed
    /// while there is none. For clients without a board of their own, such as the schematic; use
    /// [`BoardView::decoupling`] for a given board.
    pub fn decoupling_rows(&self) -> Vec<Row> {
        match self.board_target().and_then(|target| self.board_view(target)) {
            Some(view) => view.decoupling(),
            None => self.decoupling.ties.iter().filter_map(|tie| self.tie_row(tie, State::NotPlaced)).collect(),
        }
    }

    /// Describe a tie with its limit and what the board says about it. `None` when the capacitor is gone.
    fn tie_row(&self, tie: &Tie, state: State) -> Option<Row> {
        let capacitor = self.components.get(&tie.capacitor)?;
        let part = self.components.get(&tie.part);
        let missing = |pin: &&String| part.is_some_and(|part| part.definition.pin_index(pin).is_none());
        Some(Row {
            capacitor: format!("component-{}", tie.capacitor),
            capacitor_reference: capacitor.reference().to_owned(),
            part: format!("component-{}", tie.part),
            part_reference: part.map(|part| part.reference().to_owned()),
            pins: tie.pins.clone(),
            missing_pins: tie.pins.iter().filter(missing).cloned().collect(),
            max_distance_nm: self.decoupling.limit_nm(tie),
            default_limit: tie.max_distance_nm.is_none() && self.decoupling.max_distance_nm.is_some(),
            state: if part.is_some() { state } else { State::PartMissing },
        })
    }
}

impl Session {
    /// Apply [`EDIT`]: removals first, then the new ties, then the default limit. The whole request
    /// is refused, naming the row, when a row is malformed, a component is unknown, a pin is
    /// listed twice or does not exist on the part, a distance is out of range, a capacitor is
    /// listed twice or a removed one has no tie. An unchanged result and a dry run add
    /// no history. A change to a project opened from older storage adopts current storage in the
    /// same undo step, as placing a current symbol does.
    pub(crate) fn edit_decoupling(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let invalid = |message: String| CommandError::InvalidParams(message);
        let before = self.open_project()?;
        let component = |key: &str, id: &str| {
            let ordinal = parse_id(id, "component-").ok_or_else(|| invalid(format!("{key}: {id} is not a component ID")))?;
            before.components.get(&ordinal).ok_or_else(|| CommandError::NotFound(format!("{key}: unknown component {id}")))
        };
        if ["ties", "remove", "default_max_distance_nm"].iter().all(|key| params.get(key).is_none()) {
            return Err(invalid("give ties, remove or default_max_distance_nm".into()));
        }
        let mut next = before.decoupling.as_ref().clone();
        let mut seen = BTreeSet::new();
        for (index, id) in params.get("remove").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).enumerate() {
            let key = format!("remove[{index}]");
            let part = component(&key, id)?;
            if !seen.insert(part.ordinal) {
                return Err(invalid(format!("{key}: {} is listed twice", part.reference())));
            }
            next.remove(part.ordinal).ok_or_else(|| invalid(format!("{key}: {} has no decoupling tie", part.reference())))?;
        }
        let rows = params.get("ties").map(|rows| rows.as_array().ok_or_else(|| invalid("ties: give a list of ties".into()))).transpose()?;
        for (index, row) in rows.into_iter().flatten().enumerate() {
            let key = format!("ties[{index}]");
            // Each row is read and checked on its own so a refusal names it. Serde would also read a
            // four-item array as the fields in order, which the schema does not allow.
            if !row.is_object() {
                return Err(invalid(format!("{key}: give a tie object")));
            }
            let request = Request::deserialize(row).map_err(|error| invalid(format!("{key}: {error}")))?;
            let (capacitor, part) = (component(&key, &request.capacitor)?, component(&key, &request.part)?);
            if !seen.insert(capacitor.ordinal) {
                return Err(invalid(format!("{key}: {} is listed twice", capacitor.reference())));
            }
            if request.pins.is_empty() || request.pins.len() > MAX_PINS || !request.pins.iter().all(|pin| valid_pin(pin)) {
                return Err(invalid(format!("{key}: name 1 to {MAX_PINS} pin numbers")));
            }
            let mut listed = BTreeSet::new();
            if let Some(pin) = request.pins.iter().find(|pin| !listed.insert(pin.as_str())) {
                return Err(invalid(format!("{key}: pin {pin} is listed twice")));
            }
            if let Some(pin) = request.pins.iter().find(|pin| part.definition.pin_index(pin).is_none()) {
                return Err(invalid(format!("{key}: {} has no pin {pin}", part.reference())));
            }
            if request.max_distance_nm.is_some_and(|limit| !(1..=MAX_CENTER_NM).contains(&limit)) {
                return Err(invalid(format!("{key}: a decoupling distance is from 1 to {MAX_CENTER_NM} nm")));
            }
            let mut pins = request.pins;
            pins.sort();
            next.set(Tie { capacitor: capacitor.ordinal, part: part.ordinal, pins, max_distance_nm: request.max_distance_nm });
        }
        if let Some(limit) = params.get("default_max_distance_nm") {
            next.max_distance_nm = limit.as_i64();
        }
        next.validate().map_err(invalid)?;
        let changed = next != *before.decoupling;
        let dry_run = params.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
        let mut project = before.clone();
        project.decoupling = Arc::new(next);
        if changed && !project.supports_pin_function_storage() {
            if project.layout.is_none() || project.numeric_id_high_water.is_none() {
                project = project.with_board_folders(project.layout_root().unwrap_or(".")).map_err(invalid)?;
            }
            if !project.has_sheet_occurrences() {
                project = project.with_sheet_occurrences().map_err(invalid)?;
            }
        }
        let project = Arc::new(project);
        let rows = project.decoupling_rows();
        let limit = project.decoupling.max_distance_nm;
        if changed {
            // As for other project records, a dry run refuses what could not be saved.
            crate::persistence::encode_documents(project.clone()).map_err(CommandError::InvalidParams)?;
            if !dry_run {
                self.publish_change(project, self.revision);
            }
        }
        Ok(json!({"revision":self.revision(),"decoupling":{"dry_run":dry_run,"changed":changed,"default_max_distance_nm":limit,"ties":rows}}))
    }

    /// Answer [`INSPECT`] for the given board, or the project's only one. Without a board the ties are
    /// listed as not placed.
    pub(crate) fn decoupling_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = params.get("board").and_then(Value::as_str);
        let rows = if board.is_none() && project.board_target().is_none() {
            project.decoupling_rows()
        } else {
            let target = project.resolve_board(board)?;
            project.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?.decoupling()
        };
        Ok(json!({"revision":self.revision(),"decoupling":{"default_max_distance_nm":project.decoupling.max_distance_nm,"ties":rows}}))
    }
}

#[cfg(test)]
mod tests;
