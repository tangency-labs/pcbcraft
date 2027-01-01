//! Footprint placements, pinned physical definitions and exact schematic-to-board links.
use crate::schematic::{MAX_CENTER_NM, PinNumber, Point, SymbolDefinition, Terminal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub mod arc;
pub mod artwork_import;
pub mod assembly;
pub mod assembly_profile;
pub mod assignment;
pub(crate) mod back_annotation;
pub mod bus_selection;
pub mod census;
pub mod circular_guide;
pub mod class_rules;
pub mod class_thermal;
pub mod clearance;
pub mod clipboard;
pub mod compound_pad;
pub mod connectivity_selection;
pub mod correspondence;
mod cutouts;
pub mod definition;
pub mod diff;
pub mod drawing;
pub mod drc;
pub mod dxf;
pub mod fabrication;
pub mod fabrication_profile;
pub mod fill;
pub mod finished_hole;
pub mod footprint_assets;
pub(crate) mod footprint_delta;
pub mod footprint_rule_area;
pub(crate) mod gap_text;
pub mod geometry;
pub mod height;
pub mod identity;
pub mod idf;
pub mod impedance;
pub mod land_pattern;
mod layer_copper;
mod library_migration;
pub(crate) mod local_nets;
#[cfg(test)]
mod lock_storage_tests;
pub(crate) mod net_successors;
pub mod radius_route;
pub mod user_artwork;

#[cfg(test)]
std::thread_local! {
    static PLACEMENT_LOOKUP_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PLACEMENT_GEOMETRY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
pub mod easyeda_export;
pub mod mass;
pub mod matching_groups;
pub mod matching_objects;
pub mod materials;
pub mod model_states;
pub mod movement;
pub mod near;
pub mod orientation;
pub mod origin;
pub mod outline;
pub mod output_recipe;
pub mod pad_groups;
pub mod pad_process;
pub mod padstack;
mod pair_index;
pub mod panel;
pub mod parallel;
pub mod placement_forces;
pub mod placement_report;
pub mod plane_zone;
pub(crate) mod plot;
pub mod post_machining;
pub mod power;
pub mod preroute;
pub mod projection;
pub mod query;
pub mod ratsnest;
pub mod reference;
pub mod reference_check;
pub mod reference_intent;
pub mod region;
pub(crate) mod relations;
pub mod replication;
pub mod round_corners;
pub mod route;
pub mod route_length;
pub mod route_quality;
pub mod routing_proposal;
pub mod rules;
pub mod setup;
#[cfg(test)]
mod side_tests;
pub mod silkscreen;
pub mod slot;
pub mod spacing_tables;
pub mod specctra;
pub mod stack_exchange;
pub mod statistics;
pub mod stitch;
pub mod swap_proposal;
pub mod teardrop;
pub mod test_point_report;
pub mod test_points;
pub mod track;
pub(crate) mod transform;
pub mod update;
pub mod view;
pub mod work;
pub mod zones;

pub(crate) const FOOTPRINT_DEFINITION: &str = "generic-through-hole-2";
pub(crate) const FOOTPRINT_REVISION: u32 = 1;
/// The published assign/place commands retain their per-terminal pad-array bound.
pub(crate) const MAX_COMMAND_PADS_PER_TERMINAL: usize = 128;
const HALF_PAD_PITCH_NM: i64 = 1_270_000;

/// A stable electrical pad identifier within a placed footprint. Resolution validates that the pad exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pad {
    pub(crate) board: Option<uuid::Uuid>,
    footprint: u64,
    number: PinNumber,
}
impl Pad {
    /// Parse canonical footprint and pad identities without guessing an owner or pin mapping.
    pub fn parse(footprint: &str, pad: &str) -> Option<Self> {
        let digits = footprint.strip_prefix("footprint-")?;
        let id = digits.parse::<u64>().ok()?;
        let number = PinNumber::new(pad)?;
        (id != 0 && digits == id.to_string()).then_some(Self { board: None, footprint: id, number })
    }
    /// Qualify a legacy pad address with the board it belongs to. Resolution validates ownership.
    pub fn on_board(self, board: uuid::Uuid) -> Self {
        Self { board: Some(board), ..self }
    }
    /// Report a stable address suitable for cross-probing. Resolved addresses include their board.
    pub fn inspect(self) -> Value {
        let mut address = json!({"footprint":format!("footprint-{}",self.footprint),"pad":self.number.as_str()});
        if let Some(board) = self.board {
            address["board"] = json!(board);
        }
        address
    }
}

/// A placement pins one immutable definition. Schematic-owned placements also map terminals to pads.
/// Legacy records retain their original two-pad vocabulary and byte encoding.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Footprint {
    pub(crate) id: u64,
    #[serde(default, skip_serializing_if = "zero_component")]
    pub(crate) component: u64,
    /// A physical designator for a placement that belongs only to the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) board_reference: Option<String>,
    pub(crate) definition: String,
    pub(crate) definition_revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) library: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) mapping: Option<BTreeMap<String, crate::library::parts::PadIds>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) unconnected_pads: Vec<String>,
    #[serde(default, skip_serializing_if = "zero_pad")]
    pub(crate) pin_1_pad: u8,
    pub(crate) x_nm: i64,
    pub(crate) y_nm: i64,
    #[serde(default, skip_serializing_if = "zero_rotation")]
    pub(crate) rotation: u16,
    /// Placed on the bottom side: local X is mirrored before rotation, and component-side pads
    /// and technical graphics use the back layers. Omitted for top-side placements.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) bottom: bool,
    /// Board-local lock for direct placement transforms and footprint removal; omitted while false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) locked: bool,
    /// Additional reference displacement from the library default in footprint-local coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reference_offset: Option<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "reference::present")]
    pub(crate) reference_text: Option<reference::Text>,
    /// Authored marks keyed by physical pad number, persisted only by the board document.
    #[serde(skip)]
    pub(crate) test_points: BTreeMap<String, test_points::Flags>,
    /// Board-local pad properties keyed by stable physical pad number.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) pad_overrides: BTreeMap<String, definition::RectPad>,
}

/// Maximum displacement of a footprint reference along either local axis, in nanometers.
pub const MAX_REFERENCE_OFFSET_NM: i64 = definition::MAX_OFFSET_NM;

/// Zero displacement inherits the library reference default and needs no saved override.
pub const DEFAULT_REFERENCE_OFFSET: Point = Point { x_nm: 0, y_nm: 0 };

/// Validate a local reference displacement for either a definition or a placement.
pub(crate) fn valid_reference_offset(offset: Point) -> bool {
    [offset.x_nm, offset.y_nm].into_iter().all(|n| (-MAX_REFERENCE_OFFSET_NM..=MAX_REFERENCE_OFFSET_NM).contains(&n))
}
/// Preserve omitted orientation on legacy records.
fn zero_rotation(rotation: &u16) -> bool {
    *rotation == 0
}
/// Explicit new mappings do not also serialize the legacy two-pad shortcut.
fn zero_pad(pad: &u8) -> bool {
    *pad == 0
}

/// Omit a schematic owner on a board-only placement.
fn zero_component(component: &u64) -> bool {
    *component == 0
}

impl Footprint {
    /// Construct the retained legacy marker definition and its two-pin mapping.
    pub(crate) fn new(id: u64, component: u64, pin_1_pad: u8, position: Point) -> Self {
        Self {
            id,
            component,
            board_reference: None,
            definition: FOOTPRINT_DEFINITION.into(),
            definition_revision: FOOTPRINT_REVISION,
            library: None,
            mapping: None,
            unconnected_pads: Vec::new(),
            pin_1_pad,
            x_nm: position.x_nm,
            y_nm: position.y_nm,
            rotation: 0,
            bottom: false,
            locked: false,
            reference_offset: None,
            reference_text: None,
            test_points: BTreeMap::new(),
            pad_overrides: BTreeMap::new(),
        }
    }
    /// Validate placement vocabulary, bounded origin and whole-degree orientation; the board
    /// separately resolves the pinned definition and validates the electrical mapping.
    pub(crate) fn valid(&self) -> bool {
        let identity = match &self.library {
            Some(library) => {
                definition::valid_id(library)
                    && definition::valid_id(&self.definition)
                    && self.definition_revision > 0
                    && self.pin_1_pad == 0
                    && self.mapping.as_ref().is_some_and(|m| m.len() <= crate::library::MAX_TERMINALS)
            }
            None => {
                self.definition == FOOTPRINT_DEFINITION
                    && self.definition_revision == FOOTPRINT_REVISION
                    && (1..=2).contains(&self.pin_1_pad)
                    && self.mapping.is_none()
                    && self.unconnected_pads.is_empty()
            }
        };
        let owner = match &self.board_reference {
            Some(reference) => {
                self.component == 0
                    && self.library.is_some()
                    && self.mapping.as_ref().is_some_and(BTreeMap::is_empty)
                    && crate::schematic::check_reference(reference).is_ok()
            }
            None => self.component != 0,
        };
        identity
            && owner
            && self.rotation < 360
            && (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&self.x_nm)
            && (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&self.y_nm)
            && self.reference_offset.is_none_or(|offset| offset != DEFAULT_REFERENCE_OFFSET && valid_reference_offset(offset))
            && self.reference_text.as_ref().is_none_or(|text| self.library.is_some() && text.validate().is_ok())
    }

    /// Return the logical owner only for placements originating in the schematic.
    pub(crate) fn schematic_owner(&self) -> Option<u64> {
        (self.component != 0).then_some(self.component)
    }

    /// Resolve a designator from the board itself, the live schematic, or accepted history.
    pub(crate) fn reference_on<'a>(&'a self, project: &'a crate::Project) -> Option<&'a str> {
        self.board_reference.as_deref().or_else(|| {
            project
                .components
                .get(&self.component)
                .map(|part| part.reference())
                .or_else(|| project.board.baseline.as_ref()?.components.get(&self.component).map(|part| part.reference.as_str()))
        })
    }

    /// Value text drawn for this placement: the live component's presentation value (a typed
    /// primary quantity with an SI prefix, such as `1 µF`), else the accepted history's, else
    /// the definition's Value field or name for a board-only placement. Display only; stored
    /// values are unchanged.
    pub(crate) fn display_value<'a>(&self, project: &'a crate::Project) -> std::borrow::Cow<'a, str> {
        if let Some(component) = project.components.get(&self.component) {
            return component.display_value();
        }
        if let Some(historical) = project.board.baseline.as_ref().and_then(|baseline| baseline.components.get(&self.component)) {
            return historical.display_value();
        }
        project
            .board
            .definition_for(self)
            .map_or("", |definition| {
                definition
                    .fields
                    .iter()
                    .find(|field| field.role == user_artwork::FieldRole::Value)
                    .map_or(definition.name.as_str(), |field| field.value.as_str())
            })
            .into()
    }

    /// Board-only placements are independent of updates from the schematic.
    pub(crate) fn pending_removal(&self, project: &crate::Project) -> bool {
        self.schematic_owner().is_some_and(|owner| !project.component_is_board_eligible(owner))
    }
    /// The authored placement reference point in board coordinates, before output offsets.
    fn reference_point(&self) -> Point {
        Point { x_nm: self.x_nm, y_nm: self.y_nm }
    }

    /// Resolve the pinned library identity; legacy marker geometry is explicit compatibility behavior.
    pub(crate) fn key(&self) -> Option<definition::Key> {
        Some((self.library.clone()?, self.definition.clone(), self.definition_revision))
    }
    /// Enumerate every physical land belonging to a logical terminal; NC pads have no terminal.
    pub(crate) fn pads_for(&self, pin: &str) -> Vec<PinNumber> {
        if let Some(mapping) = &self.mapping {
            return mapping.get(pin).into_iter().flat_map(|pads| pads.pads()).filter_map(|pad| PinNumber::new(pad)).collect();
        }
        self.pad_for(pin).into_iter().collect()
    }
    /// Locate a representative pad for cross-probing, preserving explicit permutation.
    fn pad_for(&self, pin: &str) -> Option<PinNumber> {
        if let Some(mapping) = &self.mapping {
            return PinNumber::new(mapping.get(pin)?.first()?);
        }
        let number = match pin {
            "1" => self.pin_1_pad,
            "2" => 3 - self.pin_1_pad,
            _ => return None,
        };
        PinNumber::new(&number.to_string())
    }
    /// Find the logical terminal associated with a physical pad, without numeric conversion.
    fn component_pin(&self, pad: PinNumber) -> Option<(u64, &str)> {
        if let Some(mapping) = &self.mapping {
            return mapping.iter().find(|(_, number)| number.contains(pad.as_str())).map(|(pin, _)| (self.component, pin.as_str()));
        }
        match pad.as_str() {
            "1" | "2" => Some((self.component, if pad.as_str() == self.pin_1_pad.to_string() { "1" } else { "2" })),
            _ => None,
        }
    }
    /// Index exact pad tokens once for a full-footprint traversal. Unconnected pads have no
    /// terminal; legacy two-pad markers retain their stored permutation.
    fn terminals_by_pad(&self) -> BTreeMap<&str, &str> {
        let Some(mapping) = &self.mapping else {
            return if self.pin_1_pad == 1 { BTreeMap::from([("1", "1"), ("2", "2")]) } else { BTreeMap::from([("1", "2"), ("2", "1")]) };
        };
        let mut terminals = BTreeMap::new();
        for (pin, numbers) in mapping {
            for number in numbers.pads() {
                terminals.entry(number.as_str()).or_insert(pin.as_str());
            }
        }
        terminals
    }

    /// Project each pinned pad directly in definition order. A missing physical definition
    /// yields no pads; only legacy placements synthesize the two marker centers.
    fn projected_pads<'a>(
        &'a self,
        definition: Option<&'a definition::FootprintDefinition>,
    ) -> impl Iterator<Item = (PinNumber, Point, Option<&'a definition::RectPad>)> + 'a {
        let physical = definition.into_iter().flat_map(|definition| &definition.pads).filter_map(|pad| {
            let effective = self.pad_overrides.get(&pad.number).unwrap_or(pad);
            Some((PinNumber::new(&pad.number)?, self.point(pad.center), Some(effective)))
        });
        let legacy = [("1", -HALF_PAD_PITCH_NM), ("2", HALF_PAD_PITCH_NM)]
            .into_iter()
            .filter(move |_| self.library.is_none())
            .filter_map(|(number, x_nm)| Some((PinNumber::new(number)?, self.point(Point { x_nm, y_nm: 0 }), None)));
        physical.chain(legacy)
    }

    /// Transform a local point around the footprint origin: mirror X for a bottom-side placement,
    /// then rotate. Quarter turns are exact; other whole-degree rotations round local offsets to
    /// the nearest nanometer without accumulation.
    pub(crate) fn point(&self, local: Point) -> Point {
        placed_point(Point { x_nm: self.x_nm, y_nm: self.y_nm }, self.rotation, self.bottom, local)
    }
    /// Locate a real pad center from the pinned definition, or the legacy marker's known pitch.
    fn pad_position(&self, pad: PinNumber, board: &Board) -> Option<Point> {
        let local = if self.library.is_some() {
            board.definition_pad(self, pad.as_str())?.center
        } else {
            let x_nm = match pad.as_str() {
                "1" => -HALF_PAD_PITCH_NM,
                "2" => HALF_PAD_PITCH_NM,
                _ => return None,
            };
            Point { x_nm, y_nm: 0 }
        };
        Some(self.point(local))
    }
    /// The footprint definition's own version of a pad that may be overridden on this board.
    /// Process settings and finished-hole requirements come from it, as an override has neither.
    fn library_pad<'a>(&self, definition: Option<&'a definition::FootprintDefinition>, pad: &'a definition::RectPad) -> &'a definition::RectPad {
        if !self.pad_overrides.contains_key(&pad.number) {
            return pad;
        }
        definition.and_then(|definition| definition.pads.iter().find(|candidate| candidate.number == pad.number)).unwrap_or(pad)
    }

    /// Resolve mechanical openings using the same mirror-then-rotate placement transform as pads.
    fn non_plated_holes<'a>(&'a self, definition: &'a definition::FootprintDefinition) -> impl Iterator<Item = definition::CircularNpth> + 'a {
        definition.non_plated_holes.iter().map(move |hole| definition::CircularNpth { center: self.point(hole.center), ..hole.clone() })
    }

    /// Publish immutable identity, mapping and resolved centers for GUI and MCP clients.
    /// Always include the `locked` boolean, including when false.
    /// Finished non-plated openings in board coordinates.
    fn mechanical_slots<'a>(
        &'a self,
        definition: &'a definition::FootprintDefinition,
    ) -> impl Iterator<Item = (Point, slot::ResolvedPlatedSlot)> + 'a {
        definition.mechanical_slots.iter().filter_map(move |slot| {
            let at = self.point(slot.center);
            Some((at, slot.resolve(at, self.rotation, self.bottom)?))
        })
    }

    /// Report the placement, its pads and terminals, and `display_value`: the value text drawn
    /// on the board (see [`Self::display_value`]), so clients can check it without rendering.
    pub(crate) fn inspect(&self, project: &crate::Project) -> Value {
        let definition = project.board.definition_for(self);
        let pins = self.terminals_by_pad();
        let terminals = project.first_component_terminals(self.component);
        let unconnected: BTreeSet<_> = self.unconnected_pads.iter().map(String::as_str).collect();
        let mut value = json!({"id":format!("footprint-{}",self.id),"board":project.board_target().map(|target|target.board),
            "component":self.schematic_owner().map(|id| format!("component-{id}")),"definition":self.definition,"definition_revision":self.definition_revision,
            "x_nm":self.x_nm,"y_nm":self.y_nm,"rotation":self.rotation,"side":if self.bottom {"back"} else {"front"},"locked":self.locked,
            "pins":self.projected_pads(definition).map(|(pad, point, physical)| {
                let terminal = pins.get(pad.as_str()).and_then(|pin| terminals.get(*pin)).copied();
                let mut record=json!({"pad":Pad{board:project.board_target().map(|target|target.board),footprint:self.id,number:pad}.inspect(),
                    "terminal":terminal.map(Terminal::inspect),"x_nm":point.x_nm,"y_nm":point.y_nm});
                if let Some(flags) = self.test_points.get(pad.as_str()) {
                    record["test_point"] = json!(flags);
                }
                if unconnected.contains(pad.as_str()) {
                    record["unconnected"] = json!(true);
                }
                if let Some(physical) = physical {
                    let layers = view::CopperLayers::resolve(project.board.setup.as_ref(), physical.copper, self.bottom);
                    if let Some((layer, land)) = view::opposite_land(self, physical, &layers) {
                        record["opposite_copper"] = json!({"layer":layer,"land":land});
                    }
                    if physical.pad_stack.is_some()
                        && let Some(stack) = view::resolve_pad_stack(self, physical, &layers)
                    {
                        record["copper_overrides"] = json!(stack.copper);
                    }
                    if physical.pad_stack.is_some() || self.pad_overrides.contains_key(pad.as_str()) {
                        record["properties"] = json!(physical);
                        record["board_override"] = json!(self.pad_overrides.contains_key(pad.as_str()));
                    }
                    record["copper_layers"] = json!(layers);
                    if let Some(slot) = physical.plated_slot
                        && let Some(resolved) = slot.resolve(point, self.rotation, self.bottom)
                    {
                        let (_, length_nm, _) = slot.dimensions();
                        record["plated_slot"] = json!({"width_nm":resolved.width_nm(),"length_nm":length_nm,
                            "rotation_mdeg":slot.placement_angle(self.rotation,self.bottom),"cap_centres":resolved.cap_centres()});
                    }
                    if let Some(hole) = self.library_pad(definition, physical).finished_hole {
                        record["finished_hole"] = json!(hole);
                    }
                }
                record
            }).collect::<Vec<_>>()});
        value["display_value"] = json!(self.display_value(project));
        if let Some(reference) = &self.board_reference {
            value["board_reference"] = json!(reference);
        }
        if let Some(library) = &self.library {
            value["library"] = json!(library);
            value["mapping"] = json!(self.mapping);
            if !self.unconnected_pads.is_empty() {
                value["unconnected_pads"] = json!(self.unconnected_pads);
            }
        }
        if let Some(offset) = self.reference_offset {
            value["reference_offset"] = json!(offset);
        }
        if let Some(text) = &self.reference_text {
            value["reference_text"] = json!(text);
        }
        if let Some(definition) = definition {
            if !definition.mechanical_slots.is_empty() {
                value["mechanical_slots"] = json!(
                    self.mechanical_slots(definition)
                        .map(|(center, slot)| json!({
                            "center": center, "ends": slot.cap_centres(), "width_nm": slot.width_nm()
                        }))
                        .collect::<Vec<_>>()
                );
            }
            if !definition.non_plated_holes.is_empty() {
                value["non_plated_holes"] =
                    json!(self.non_plated_holes(definition).map(|hole| json!({
                    "center":hole.center,"diameter_nm":hole.diameter_nm,"shape":"circle","span":"through","plating":"non_plated","net":null
                })).collect::<Vec<_>>());
            }
            let name = self.reference_on(project).unwrap_or_default();
            value["reference_appearance"] =
                json!(reference::Resolved::new(Some(definition), name, project.board.silkscreen.unwrap_or_default(), self.reference_text.as_ref()));
        }
        if let Some(baseline) = &project.board.baseline {
            let pending_removal = self.pending_removal(project);
            if pending_removal {
                value["accepted_component"] = json!(baseline.components.get(&self.component));
            }
            value["pending_removal"] = json!(pending_removal);
        }
        value
    }
}

/// Rotate a bounded local footprint offset counterclockwise in board coordinates (positive Y
/// points down). Whole-degree angles use nearest-nanometer output; quarter turns are exact.
/// Shared by resolved footprint geometry and disposable editor previews.
pub fn rotate(x: i64, y: i64, degrees: u16) -> (i64, i64) {
    if degrees.is_multiple_of(90) {
        return crate::schematic::rotate(x, y, (degrees / 90) as u8);
    }
    let angle = f64::from(degrees).to_radians();
    ((x as f64 * angle.cos() + y as f64 * angle.sin()).round() as i64, (y as f64 * angle.cos() - x as f64 * angle.sin()).round() as i64)
}

/// Project a local footprint point, rounding once after the rotation.
fn placed_point(origin: Point, rotation: u16, bottom: bool, local: Point) -> Point {
    let local_x = if bottom { -local.x_nm } else { local.x_nm };
    let (x, y) = rotate(local_x, local.y_nm, rotation);
    Point { x_nm: origin.x_nm + x, y_nm: origin.y_nm + y }
}

/// Board-local placements and immutable definitions, indexed independently from view state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Board {
    pub(crate) relations: Option<Arc<relations::Relations>>,
    /// Absent for the default so older boards retain their original encoding.
    pub(crate) removal_limit: Option<u32>,
    /// How a turn keeps the placement dimensions; saved only when not the default.
    pub(crate) dimension_follow: relations::Follow,
    /// Board-local defaults, profiles and their reviewed sources are outside the physical stackup.
    pub(crate) reference_intent: Arc<reference_intent::StoredReferenceIntent>,
    pub(crate) local_nets: Arc<local_nets::LocalNets>,
    pub(crate) zones: Vec<zones::Zone>,
    pub(crate) pour_keepouts: Vec<zones::PourKeepout>,
    pub(crate) ownership: identity::Ownership,
    pub(crate) pad_override_format: bool,
    pub(crate) baseline: Option<Arc<update::Baseline>>,
    pub(crate) assignments: BTreeMap<u64, assignment::Assignment>,
    pub(crate) outline: Option<outline::Outline>,
    pub(crate) drawings: Option<drawing::Drawings>,
    pub(crate) setup: Option<setup::BoardSetup>,
    pub(crate) silkscreen: Option<silkscreen::Settings>,
    pub(crate) rules: Option<rules::Settings>,
    /// The named origin outputs are measured from; absent boards use board zero.
    pub(crate) placement_origin: Option<origin::Origin>,
    /// Explicit pinned assembly output profile revisions, sorted by profile identity.
    pub(crate) assembly_profiles: Vec<assembly_profile::Adoption>,
    /// Copper segments in stable ID order; an empty array is omitted on save.
    pub(crate) tracks: Vec<track::Track>,
    /// Through vias in stable ID order, saved beside tracks.
    pub(crate) vias: Vec<track::Via>,
    /// Protection of vias without their own value; `None` leaves them unspecified.
    pub(crate) via_protection: Option<via_protection::ViaProtection>,
    /// Exact circular tracks; unsupported conductive consumers must refuse this board.
    pub(crate) arcs: Vec<arc::ArcTrack>,
    /// Board-owned straight via intent, never generated polygon coordinates.
    pub(crate) teardrops: Vec<teardrop::Record>,
    /// Authored length-matching groups in UUID order, shared across history snapshots.
    pub(crate) matching_groups: Arc<Vec<matching_groups::MatchingGroup>>,
    /// Accepted design check findings in UUID order, shared across history snapshots.
    pub(crate) waivers: Arc<Vec<drc::waivers::Waiver>>,
    pub(crate) definitions: BTreeMap<definition::Key, Arc<definition::FootprintDefinition>>,
    footprints: Vec<Footprint>,
    by_component: BTreeMap<u64, usize>,
}
impl Board {
    /// Return whether two boards have identical physical state. Ignore nonphysical records:
    /// `relations`, `dimension_follow`, `removal_limit`, `reference_intent` (plane defaults
    /// and profiles) and `waivers`.
    /// Exhaustively destructures `Board` so new physical fields are never missed.
    pub(crate) fn same_physical(&self, other: &Self) -> bool {
        let Self {
            relations: _,
            dimension_follow: _,
            removal_limit: _,
            reference_intent: _,
            local_nets,
            zones,
            pour_keepouts,
            ownership,
            pad_override_format,
            baseline,
            assignments,
            outline,
            drawings,
            setup,
            silkscreen,
            rules,
            placement_origin,
            assembly_profiles,
            tracks,
            vias,
            via_protection,
            arcs,
            teardrops,
            matching_groups,
            waivers: _,
            definitions,
            footprints,
            by_component,
        } = self;
        local_nets == &other.local_nets
            && zones == &other.zones
            && pour_keepouts == &other.pour_keepouts
            && ownership == &other.ownership
            && pad_override_format == &other.pad_override_format
            && baseline == &other.baseline
            && assignments == &other.assignments
            && outline == &other.outline
            && drawings == &other.drawings
            && setup == &other.setup
            && silkscreen == &other.silkscreen
            && rules == &other.rules
            && placement_origin == &other.placement_origin
            && assembly_profiles == &other.assembly_profiles
            && tracks == &other.tracks
            && vias == &other.vias
            && via_protection == &other.via_protection
            && arcs == &other.arcs
            && teardrops == &other.teardrops
            && matching_groups == &other.matching_groups
            && definitions == &other.definitions
            && footprints == &other.footprints
            && by_component == &other.by_component
    }
    /// Return placement records in stable ID order for independently diffable saves.
    pub(crate) fn footprints(&self) -> &[Footprint] {
        &self.footprints
    }
    #[cfg(test)]
    pub(crate) fn footprints_mut(&mut self) -> &mut [Footprint] {
        &mut self.footprints
    }
    /// Move every definition to `library` and repin every placement to it. For an import that
    /// names its library once its definitions are final; item IDs must be unique on the board.
    pub(crate) fn rename_library(&mut self, library: &str) {
        for mut definition in std::mem::take(&mut self.definitions).into_values() {
            library.clone_into(&mut Arc::make_mut(&mut definition).library);
            self.definitions.insert(definition.key(), definition);
        }
        for footprint in self.footprints.iter_mut().filter(|footprint| footprint.library.is_some()) {
            footprint.library = Some(library.to_owned());
        }
    }
    /// Find an authored placement by its stable ID without resolving pads or connectivity.
    fn placement(&self, id: u64) -> Option<&Footprint> {
        let index = self
            .footprints
            .binary_search_by_key(&id, |footprint| {
                #[cfg(test)]
                PLACEMENT_LOOKUP_PROBES.set(PLACEMENT_LOOKUP_PROBES.get() + 1);
                footprint.id
            })
            .ok()?;
        self.footprints.get(index)
    }

    /// A metal-base substrate has no back copper for component-side pads. Reject back placements
    /// at the document boundary so placement, flip, clipboard, and reload apply the same rule.
    pub(crate) fn validate_placement_surfaces(&self) -> Result<(), String> {
        if self.setup.as_ref().is_some_and(setup::BoardSetup::has_metal_base) && self.footprints().iter().any(|footprint| footprint.bottom) {
            return Err("back-side footprints require back copper, which a single-copper metal-base board does not have".into());
        }
        Ok(())
    }
    /// Resolve only the exact pinned definition; missing revisions never use the current catalog.
    pub(crate) fn definition_for(&self, footprint: &Footprint) -> Option<&definition::FootprintDefinition> {
        self.definitions.get(&footprint.key()?).map(Arc::as_ref)
    }
    /// Resolve a single pad by name; bulk readers should iterate the pinned definition instead.
    fn definition_pad(&self, footprint: &Footprint, number: &str) -> Option<&definition::RectPad> {
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::NamedPadLookup);
        self.definition_for(footprint)?.pads.iter().find(|p| p.number == number)
    }
    /// List real pad identities, retaining the legacy two-marker definition only for old records.
    pub(crate) fn pad_numbers(&self, footprint: &Footprint) -> Vec<PinNumber> {
        if footprint.library.is_none() {
            return ["1", "2"].into_iter().filter_map(PinNumber::new).collect();
        }
        self.definition_for(footprint).into_iter().flat_map(|d| d.pads.iter()).filter_map(|p| PinNumber::new(&p.number)).collect()
    }
    /// Require a bijection between this symbol's terminal set and the pinned footprint's pads.
    pub(crate) fn mapping_valid(&self, footprint: &Footprint, symbol: &SymbolDefinition) -> bool {
        if footprint.library.is_none() {
            return symbol.fits_two_pad_footprint();
        }
        let Some(definition) = self.definition_for(footprint) else {
            return false;
        };
        let Some(mapping) = &footprint.mapping else {
            return false;
        };
        crate::library::parts::mapping::validate(mapping, &footprint.unconnected_pads, symbol, definition).is_ok()
    }
    /// Replace only the pinned package and pad correspondence of one existing placement.
    pub(crate) fn replace_reviewed_footprint(
        &mut self,
        assignment: assignment::Assignment,
        definition: Arc<definition::FootprintDefinition>,
    ) -> Result<(), String> {
        let id = assignment.component;
        let index = *self.by_component.get(&id).ok_or("Missing placed footprint.")?;
        let old = &self.footprints[index];
        if definition.key() != assignment.key() {
            return Err("Footprint definition differs from its reviewed assignment.".into());
        }
        // A pad number is not proof of equivalent probe access in a different package.
        if !old.test_points.is_empty() && old.key() != Some(definition.key()) {
            return Err("Clear this footprint's pad test-point marks before applying a different revision.".into());
        }
        if !old.pad_overrides.is_empty() && old.key() != Some(definition.key()) {
            return Err("Reset this footprint's board-local pad overrides before applying a different package revision.".into());
        }
        if self.definitions.get(&definition.key()).is_some_and(|pinned| pinned != &definition) {
            return Err("Footprint content conflicts with the project's pinned revision.".into());
        }
        let next = Footprint {
            library: Some(assignment.library.clone()),
            definition: assignment.definition.clone(),
            definition_revision: assignment.definition_revision,
            mapping: Some(assignment.mapping.clone()),
            unconnected_pads: assignment.unconnected_pads.clone(),
            pin_1_pad: 0,
            ..old.clone()
        };
        if !next.valid() {
            return Err("Replacement footprint is outside supported bounds.".into());
        }
        if !definition.rule_areas.is_empty()
            && !self
                .setup
                .as_ref()
                .is_some_and(|setup| footprint_rule_area::compatible(&definition.rule_areas, &padstack::copper_order(setup), next.bottom))
        {
            return Err("footprint rule areas require a compatible copper stackup".into());
        }
        if let Some(baseline) = &mut self.baseline {
            Arc::make_mut(baseline).replace_reviewed_package(old, &assignment)?;
        }
        self.footprints[index] = next;
        self.definitions.insert(definition.key(), definition);
        self.assignments.insert(id, assignment);
        Ok(())
    }
    /// Append a placement after setup, identity, mapping shape and definition checks.
    pub(crate) fn append(&mut self, footprint: Footprint) -> Result<(), &'static str> {
        if self.setup.is_none() && self.definition_for(&footprint).is_some_and(definition::FootprintDefinition::has_padstacks) {
            return Err("initialize the board stackup before placing layer-specific pads");
        }
        if let Some(definition) = self.definition_for(&footprint)
            && !definition.rule_areas.is_empty()
            && !self
                .setup
                .as_ref()
                .is_some_and(|setup| footprint_rule_area::compatible(&definition.rule_areas, &padstack::copper_order(setup), footprint.bottom))
        {
            return Err("footprint rule areas require a compatible copper stackup");
        }
        self.append_saved(footprint)
    }

    /// Assemble a saved placement before the decoder installs the board stackup.
    pub(crate) fn append_saved(&mut self, footprint: Footprint) -> Result<(), &'static str> {
        if self.footprints.len() >= crate::schematic::MAX_SYMBOLS {
            return Err("board footprint count exceeds the supported limit");
        }
        let owner = footprint.schematic_owner();
        if owner.is_some_and(|owner| self.by_component.contains_key(&owner)) {
            return Err("component already has a footprint");
        }
        if !footprint.valid()
            || (footprint.library.is_some() && self.definition_for(&footprint).is_none())
            || self.footprints.last().is_some_and(|last| last.id >= footprint.id)
        {
            return Err("invalid footprint definition, pad mapping, position, or ID");
        }
        if owner.is_none() {
            let definition = self.definition_for(&footprint).ok_or("missing board-only footprint definition")?;
            let expected: BTreeSet<_> = definition.pads.iter().map(|pad| pad.number.as_str()).collect();
            let unconnected: BTreeSet<_> = footprint.unconnected_pads.iter().map(String::as_str).collect();
            if expected != unconnected || unconnected.len() != footprint.unconnected_pads.len() {
                return Err("board-only footprint pads must all be explicitly unconnected");
            }
        }
        if owner.is_some() && self.baseline.as_ref().is_some_and(|baseline| baseline.validate_footprint(&footprint).is_err()) {
            return Err("new or changed packages require a reviewed board update");
        }
        if let Some(owner) = owner {
            self.by_component.insert(owner, self.footprints.len());
        }
        self.footprints.push(footprint);
        Ok(())
    }

    /// Rebuild the schematic ownership index after a placement deletion.
    pub(crate) fn reindex_footprints(&mut self) {
        self.by_component = self.footprints.iter().enumerate().filter_map(|(index, footprint)| Some((footprint.schematic_owner()?, index))).collect();
    }
    /// Whether retiring this component keeps its accepted physical placement for review.
    pub(super) fn retains_retired_component(&self, component: u64) -> bool {
        self.baseline.as_ref().is_some_and(|baseline| baseline.components.contains_key(&component))
    }

    /// Drop obsolete unaccepted state. An enabled baseline retains accepted placements
    /// and their historical assets until a reviewed update; Undo restores either case.
    pub(crate) fn remove_component(&mut self, component: u64, display: Option<&crate::PartInstance>) {
        let assigned = self.assignments.remove(&component).is_some();
        self.retain_component_display(component, display);
        if self.retains_retired_component(component) {
            let used = self.used_package_keys();
            self.definitions.retain(|key, _| used.contains(key));
            return;
        }
        if self.by_component.remove(&component).is_some() || assigned {
            self.footprints.retain(|f| f.component != component);
            self.reindex_footprints();
            let used = self.used_package_keys();
            self.definitions.retain(|key, _| used.contains(key));
        }
    }

    /// Preserve the last visible fields for pending removal without accepting other changes.
    /// Format 3 and later retain the typed quantity; older history stays text-only.
    pub(crate) fn retain_component_display(&mut self, component: u64, display: Option<&crate::PartInstance>) {
        let changed_display = display.and_then(|part| {
            let baseline = self.baseline.as_ref()?;
            let historical = baseline.components.get(&component)?;
            let quantity = if matches!(baseline.format.as_str(), update::QUANTITY_FORMAT | update::DISPLAY_FORMAT | update::NET_ORIGIN_FORMAT) {
                update::PartInstanceState::quantity_for(part)
            } else {
                None
            };
            (historical.reference != part.reference() || historical.value != part.value() || historical.primary_quantity != quantity)
                .then_some((part, quantity))
        });
        if let Some((part, quantity)) = changed_display
            && let Some(baseline) = self.baseline.as_mut()
            && let Some(historical) = Arc::make_mut(baseline).components.get_mut(&component)
        {
            historical.reference = part.reference().into();
            historical.value = part.value().into();
            historical.primary_quantity = quantity;
        }
    }

    /// Keep live and accepted historical package assets through every save and
    /// cleanup path; the baseline remains authoritative until reviewed Apply.
    pub(crate) fn used_package_keys(&self) -> BTreeSet<definition::Key> {
        self.footprints
            .iter()
            .filter_map(Footprint::key)
            .chain(self.assignments.values().map(assignment::Assignment::key))
            .chain(self.baseline.iter().flat_map(|baseline| baseline.package_keys()))
            .collect()
    }

    /// Distinguish physically eligible desired intent from accepted packages;
    /// excluded live choices remain authored without requiring a physical update.
    #[cfg(test)]
    pub(crate) fn has_pending_package_intent(&self, project: &crate::Project) -> bool {
        self.baseline.as_ref().is_some_and(|baseline| {
            self.assignments
                .values()
                .any(|assignment| project.component_is_board_eligible(assignment.component) && !baseline.validate_assignment(assignment))
        })
    }
    /// Find the instance's physical placement without scanning other footprints.
    pub(crate) fn footprint_for_part_instance(&self, instance: u64) -> Option<&Footprint> {
        self.footprints.get(*self.by_component.get(&instance)?)
    }
    /// Find a terminal's corresponding physical pad by the explicit component mapping.
    pub(crate) fn pad_for(&self, component: u64, pin: &str) -> Option<Pad> {
        let f = self.footprint_for_part_instance(component)?;
        Some(Pad { board: None, footprint: f.id, number: f.pad_for(pin)? })
    }
    /// Resolve a physical pad's board-local position without scanning the board.
    pub(crate) fn pad_position(&self, pad: Pad) -> Option<Point> {
        self.footprint_for_pad(pad)?.pad_position(pad.number, self)
    }
    /// Resolve a physical pad back to its logical terminal without inferring matching numbers.
    pub(crate) fn component_pin_for(&self, pad: Pad) -> Option<(u64, &str)> {
        self.footprint_for_pad(pad)?.component_pin(pad.number)
    }
    /// Find a placement in stable ID order; unknown IDs and pads do not authorize fallback geometry.
    fn footprint_for_pad(&self, pad: Pad) -> Option<&Footprint> {
        let index = self.footprints.binary_search_by_key(&pad.footprint, |f| f.id).ok()?;
        self.footprints.get(index)
    }
}

/// Parse command mappings with at most 1,024 terminals and 128 pads per terminal.
/// Resolution separately checks actual identities and complete pad ownership.
pub(crate) fn parse_mapping(value: &Value) -> Option<BTreeMap<String, crate::library::parts::PadIds>> {
    let object = value.as_object()?;
    if object.len() > crate::library::MAX_TERMINALS {
        return None;
    }
    object
        .iter()
        .map(|(terminal, pad)| {
            PinNumber::new(terminal)?;
            if pad.as_array().is_some_and(|pads| pads.len() > MAX_COMMAND_PADS_PER_TERMINAL) {
                return None;
            }
            let pads: crate::library::parts::PadIds = serde_json::from_value(pad.clone()).ok()?;
            pads.valid().then(|| (terminal.clone(), crate::library::parts::PadIds::from(pads.pads().to_vec())))
        })
        .collect()
}

/// Explicit via assignments and accepted physical membership projection.
pub mod via_nets;
/// Authored via protection (open, tented, plugged or filled) and its board default.
pub mod via_protection;
pub mod via_span;
