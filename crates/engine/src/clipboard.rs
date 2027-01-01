//! Portable, bounded design fragments. Clipboard adapters carry text; only shared commands edit projects.
use crate::{
    CommandError, Project, Session,
    board::assignment::{Assignment, SchematicPackages},
    schematic::{Point, Terminal, WireEndpoint},
    selection::Selection,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Copy selected schematic objects and their pinned definitions without editing the project.
pub const COPY: &str = "schematic.copy";
/// Copy and remove selected objects, preserving unselected incident wires as dangling routes.
pub const CUT: &str = "schematic.cut";
/// Insert a portable schematic fragment with new identities in one undoable transaction.
pub const PASTE: &str = "schematic.paste";
/// Maximum UTF-8 clipboard size, checked before JSON parsing.
pub const MAX_BYTES: usize = 8 << 20;
const FORMAT: &str = "pcbcraft-clipboard/1";
const HIERARCHY_FORMAT: &str = "pcbcraft-clipboard/2";
const DESIGNATOR_LOCK_FORMAT: &str = "pcbcraft-clipboard/3";
const NPTH_FORMAT: &str = "pcbcraft-clipboard/6";
const SLOT_FORMAT: &str = "pcbcraft-clipboard/7";
const RATED_PART_FORMAT: &str = "pcbcraft-clipboard/8";
const RATED_SLOT_FORMAT: &str = "pcbcraft-clipboard/10";
const BINARY_STEP_FORMAT: &str = "pcbcraft-clipboard/16";
const SWAP_GROUP_FORMAT: &str = "pcbcraft-clipboard/17";

/// Capability of the copied footprint definitions, ordered by the envelope they require.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum HoleContent {
    Legacy,
    Npth,
    Slot,
}
pub mod blocks;
mod hierarchy;
mod preview;
pub(crate) use hierarchy::hierarchy_objects;
pub use preview::SchematicPastePreview;

/// Whether a captured part pins a symbol with authored pin or gate exchange groups.
pub(crate) fn has_swap_groups(project: &crate::Project) -> bool {
    project.components.values().any(|part| !part.definition.swap_groups().is_empty())
}

/// Wire format uses the native codecs for definition qualification and whole-fragment validation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    kind: String,
    anchor: Point,
    documents: BTreeMap<String, String>,
    /// Only non-UTF-8 STEP payloads need a binary transport. Ordinary fragments
    /// keep the original text representation.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    binary_steps: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root_sheet: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cut_sheets: bool,
}

/// An immutable validated fragment, independent of the source session, view and library catalog.
#[derive(Clone, Debug)]
pub struct Fragment {
    pub(crate) project: Arc<Project>,
    anchor: Point,
    cut_sheets: bool,
}

/// Initial selection qualifies intent by captured units. Internal sheet remapping preserves
/// the part intent already qualified by the enclosing hierarchy capture.
#[derive(Clone, Copy)]
enum IntentScope {
    SelectedUnits,
    CapturedParts,
}

/// Paste policy distinguishes independent duplication from explicit Cut relocation. Invalid
/// references, names or ownership choices reject the whole batch.
#[derive(Clone, Debug, Default)]
pub struct PasteOptions {
    /// Keep copied references exactly, rejecting any collision; false allocates unused references.
    pub preserve_references: bool,
    /// Suffix for every copied net-label name and native power-symbol value.
    pub net_name_suffix: String,
    /// Counterclockwise quarter turns about the anchor; hierarchical objects retain orientation.
    pub quarter_turns: u8,
    /// Relocate eligible original child sheets after Cut, retaining their current logical content.
    pub reuse_sheets: bool,
}

/// Convert errors from portable codecs into a rejected command with no state change.
fn invalid(message: impl ToString) -> CommandError {
    CommandError::InvalidParams(message.to_string())
}

/// Allocate only inside a disposable candidate. The session reserves the high water on commit.
/// Every ID up to the maximum can be handed out; `cursor` then passes it and the next call fails.
pub(crate) fn allocate(cursor: &mut u64) -> Result<u64, CommandError> {
    let id = *cursor;
    if id > crate::MAX_OBJECT_ID {
        return Err(invalid("clipboard exhausts object IDs"));
    }
    *cursor = id + 1;
    Ok(id)
}

/// Translate/rotate using checked arithmetic; pasted geometry cannot escape native coordinate bounds.
pub(crate) fn transformed(point: Point, anchor: Point, at: Point, turns: u8) -> Result<Point, CommandError> {
    let (x, y) = crate::schematic::rotate(point.x_nm - anchor.x_nm, point.y_nm - anchor.y_nm, turns % 4);
    let point = Point {
        x_nm: at.x_nm.checked_add(x).ok_or_else(|| invalid("paste exceeds coordinate bounds"))?,
        y_nm: at.y_nm.checked_add(y).ok_or_else(|| invalid("paste exceeds coordinate bounds"))?,
    };
    if !crate::wire::valid_point(&point) {
        return Err(invalid("paste exceeds coordinate bounds"));
    }
    Ok(point)
}

/// Move and turn one pasted note with the whole-group transform and check it again. The
/// committed paste and its preview both use this, so they place notes by the same rule.
pub(crate) fn transform_text(text: &mut crate::sheet_text::Text, anchor: Point, at: Point, turns: u8) -> Result<(), CommandError> {
    text.at = transformed(text.at, anchor, at, turns)?;
    text.rotation = (text.rotation + u16::from(turns % 4) * 90) % 360;
    text.validate().map_err(invalid)
}

/// Move and turn one pasted bus with the whole-group transform and check it again. Quarter
/// turns keep its legs horizontal or vertical.
pub(crate) fn transform_bus(bus: &mut crate::buses::Bus, anchor: Point, at: Point, turns: u8) -> Result<(), CommandError> {
    bus.points = bus.points.iter().map(|&point| transformed(point, anchor, at, turns)).collect::<Result<_, _>>()?;
    bus.validate().map_err(invalid)
}

/// Refuse a paste whose introduced bus entries, named in `pasted`, put a wire end in `project`
/// on a no-connect mark the destination already had (`existing`, its attachment policy); the
/// rule of Place and Set Bus Entry. A mark pasted with the fragment moves rigidly with it, so
/// an entry and mark that overlapped where they were cut keep that overlap, as a group Move
/// keeps it. Other entries are not checked, so an existing conflict never blocks a paste.
pub(crate) fn check_pasted_entries(existing: &crate::no_connect::WireAttachments, project: &Project, pasted: &Selection) -> Result<(), CommandError> {
    if pasted.bus_entries.is_empty() {
        return Ok(());
    }
    project
        .bus_entries()
        .iter()
        .filter(|entry| pasted.bus_entries.contains(&entry.object_id()))
        .try_for_each(|entry| existing.check(entry.wire_end()))
}

/// Move and turn one pasted bus entry with the whole-group transform, turning its direction
/// by the same quarter turns so its wire end follows the group, and check it again.
pub(crate) fn transform_bus_entry(entry: &mut crate::buses::BusEntry, anchor: Point, at: Point, turns: u8) -> Result<(), CommandError> {
    entry.at = transformed(entry.at, anchor, at, turns)?;
    for _ in 0..turns % 4 {
        entry.direction = entry.direction.rotated();
    }
    entry.validate().map_err(invalid)
}

/// Move and turn one pasted drawing with the whole-group transform and check it again. The
/// committed paste and its preview both use this, so they place drawings by the same rule.
pub(crate) fn transform_graphic(graphic: &mut crate::sheet_graphics::SheetGraphic, anchor: Point, at: Point, turns: u8) -> Result<(), CommandError> {
    graphic.shape = graphic.shape.mapped(|point| transformed(point, anchor, at, turns))?;
    graphic.validate().map_err(invalid)
}

impl Fragment {
    /// Capture exactly the selected objects. Unselected endpoints become independent free endpoints;
    /// selected wire routes retain their full geometry and shared endpoint identities.
    /// The captured root retains its occurrence identity; pasting objects does not create a sheet.
    pub fn capture(project: &Project, items: &Selection) -> Result<Self, CommandError> {
        Self::capture_sheet(project, items, IntentScope::SelectedUnits)
    }

    /// Capture one sheet's geometry, either qualifying the user's initial selection or retaining
    /// the enclosing fragment's part intent while a hierarchy is remapped sheet by sheet.
    fn capture_sheet(project: &Project, items: &Selection, intent_scope: IntentScope) -> Result<Self, CommandError> {
        items.validate_marker_owners(project)?;
        let mut found = items.clone();
        found.retain(project);
        if items.is_empty() || &found != items {
            return Err(invalid("copy needs existing selected objects"));
        }
        let source_sheet = &project.sheets[project.sheet_index];
        let mut sheet = crate::sheets::SchematicSheet::empty(source_sheet.sheet_id, source_sheet.sheet_name.clone());
        if !source_sheet.parameters.is_empty() {
            sheet.page = source_sheet.page;
            sheet.parameters = source_sheet.parameters.clone();
        }
        sheet.occurrence_id = project.sheet_occurrence(project.sheet_target()).map(|record| record.id);
        sheet.symbols = Arc::new(project.symbols().iter().filter(|s| items.symbols.contains(&s.id())).cloned().collect());
        sheet.net_labels = Arc::new(project.net_labels().iter().filter(|l| items.net_labels.contains(&l.object_id())).cloned().collect());
        sheet.texts = Arc::new(project.texts().iter().filter(|t| items.texts.contains(&t.object_id())).cloned().collect());
        sheet.graphics = Arc::new(project.graphics().iter().filter(|g| items.graphics.contains(&g.object_id())).cloned().collect());
        sheet.buses = Arc::new(project.buses().iter().filter(|b| items.buses.contains(&b.object_id())).cloned().collect());
        sheet.bus_entries = Arc::new(project.bus_entries().iter().filter(|e| items.bus_entries.contains(&e.object_id())).cloned().collect());
        let symbols: BTreeSet<_> = sheet.symbols.iter().map(|s| s.ordinal).collect();
        let labels: BTreeSet<_> = sheet.net_labels.iter().map(|l| l.id).collect();
        let mut detached = BTreeMap::new();
        let mut cursor = project.allocation_high_water().checked_add(1).ok_or_else(|| invalid("clipboard exhausts object IDs"))?;
        for source in project.wires().iter().filter(|w| items.wires.contains(&w.id())) {
            let mut wire = source.clone();
            let route = project.wire_path(source);
            wire.bends = Some(route[1..route.len() - 1].to_vec());
            for endpoint in &mut wire.endpoints {
                match *endpoint {
                    WireEndpoint::Terminal(pin) if symbols.contains(&pin.symbol) => {}
                    WireEndpoint::NetLabel(id) if labels.contains(&id) => {}
                    original => {
                        let id = if let Some(id) = detached.get(&original) {
                            *id
                        } else {
                            let id = allocate(&mut cursor)?;
                            let point = project.endpoint_position(original).ok_or_else(|| invalid("missing copied endpoint"))?;
                            Arc::make_mut(&mut sheet.junctions).insert(id, point);
                            detached.insert(original, id);
                            id
                        };
                        *endpoint = WireEndpoint::Junction(id);
                    }
                }
            }
            Arc::make_mut(&mut sheet.wires).push(wire);
        }
        sheet.no_connect_ends =
            Arc::new(project.no_connect_ends.iter().filter_map(|id| detached.get(&WireEndpoint::Junction(*id)).copied()).collect());
        Self::captured(project, vec![sheet], cursor, false, intent_scope, None)
    }

    /// Keep only captured sheets, their live components and exact package intent. This shared
    /// boundary excludes board placements and unrelated project assets for flat/tree captures.
    /// Persistent net IDs and project-owned part groups stay with the source; pasted named
    /// networks receive destination IDs and duplicated parts start without group membership.
    /// Internal sheet remapping retains intent already qualified by the enclosing capture.
    /// A flat capture anchors on its first object, buses and entries last; only whole-sheet
    /// blocks may supply an origin for otherwise anchorless bus drawings.
    fn captured(
        project: &Project,
        sheets: Vec<crate::sheets::SchematicSheet>,
        cursor: u64,
        cut_sheets: bool,
        intent_scope: IntentScope,
        fallback_anchor: Option<Point>,
    ) -> Result<Self, CommandError> {
        let components: BTreeSet<_> = sheets.iter().flat_map(|s| s.symbols.iter().map(|s| s.component)).collect();
        let symbols: BTreeSet<_> = sheets.iter().flat_map(|s| s.symbols.iter().map(|s| s.ordinal)).collect();
        let mut fragment = project.clone();
        // A clipboard fragment owns selected pins, never the project's revision history.
        fragment.local_library = Arc::default();
        fragment.linked_steps = Arc::default();
        fragment.net_registry = Arc::default();
        fragment.design_rules = Arc::default();
        fragment.schematic_directives = Arc::default();
        fragment.part_groups = Arc::default();
        fragment.part_group_memberships = Arc::default();
        fragment.pin_functions = Arc::default();
        fragment.decoupling = Arc::new(project.decoupling.within(&components));
        fragment.rating_rules = Arc::default();
        fragment.erc_waivers = Arc::default();
        fragment.simulation_setups = Arc::default();
        fragment.review_comments = Arc::default();
        fragment.owns_comments = false;
        fragment.page_reference_settings = None;
        // Print sets name the source board's layers; they stay with the source project.
        fragment.print_sets = Arc::default();
        fragment.sheets = Arc::new(sheets);
        fragment.sheet_index = 0;
        Arc::make_mut(&mut fragment.components).retain(|id, _| components.contains(id));
        Arc::make_mut(&mut fragment.units).retain(|_, id| symbols.contains(id));
        // Whole-part captures retain unresolved intent too. Partial-unit copies carry only
        // intent whose terminal appears in the captured units, excluding unrelated unit flags.
        let terminals: BTreeSet<_> = fragment
            .all_symbols()
            .flat_map(|symbol| symbol.terminals().into_iter().map(move |pin| (symbol.component, pin.number().to_owned())))
            .collect();
        for (&id, part) in Arc::make_mut(&mut fragment.components) {
            let complete = matches!(intent_scope, IntentScope::CapturedParts)
                || project.units.range((id, String::new())..).take_while(|((owner, _), _)| *owner == id).all(|(_, symbol)| symbols.contains(symbol));
            if !complete {
                if part.no_connects.keys().any(|token| !part.definition.pins().iter().any(|pin| pin.number == *token)) {
                    return Err(invalid("Resolve missing no-connect terminals or copy all placed units of this part."));
                }
                part.no_connects.retain(|token, _| terminals.contains(&(id, token.clone())));
            }
            if let Some(choices) = project.pin_functions.owner(id) {
                let mut choices = choices.clone();
                if !complete {
                    choices.retain(|token, _| terminals.contains(&(id, token.clone())));
                }
                Arc::make_mut(&mut fragment.pin_functions).replace(id, choices).map_err(invalid)?;
            }
        }
        fragment.board = Arc::new(crate::board::Board::for_new_project(false)?);
        let assignments: BTreeMap<_, _> = components
            .iter()
            .filter_map(|&component| {
                let assignment = project
                    .schematic_packages
                    .assignments
                    .get(&component)
                    .or_else(|| project.board.assignments.get(&component))
                    .cloned()
                    .or_else(|| project.board.footprint_for_part_instance(component).and_then(Assignment::from_placement));
                assignment.map(|assignment| (component, assignment))
            })
            .collect();
        let definitions = assignments.values().filter_map(|a| project.assignment_definition(&a.key()).map(|d| (a.key(), d.clone()))).collect();
        fragment.schematic_packages = Arc::new(SchematicPackages { assignments, definitions });
        fragment.named_graph = Arc::default();
        fragment.numeric_id_high_water = Some(cursor.saturating_sub(1));
        let anchor = fragment
            .symbols()
            .first()
            .map(|s| s.position)
            .or_else(|| fragment.wires().first().and_then(|w| fragment.endpoint_position(w.endpoints()[0])))
            .or_else(|| fragment.net_labels().first().map(|l| l.at))
            .or_else(|| fragment.hierarchical_labels().first().map(|l| l.at))
            .or_else(|| fragment.sheet_symbols().first().map(|s| s.at))
            .or_else(|| fragment.texts().first().map(|t| t.at))
            .or_else(|| fragment.graphics().first().and_then(|g| g.shape.points().first().copied()))
            .or_else(|| fragment.buses().first().and_then(|b| b.points.first().copied()))
            .or_else(|| fragment.bus_entries().first().map(|e| e.at))
            .or(fallback_anchor)
            .ok_or_else(|| invalid("nothing to copy"))?;
        Ok(Self { project: Arc::new(fragment), anchor, cut_sheets })
    }

    /// Decode bounded native text: version 1 is flat; version 2 contains a closed hierarchy tree
    /// or root interfaces. Version 3 requires locked parts; version 6 requires pinned non-plated
    /// holes, version 7 plated slots, version 8 device supply ranges, and version 10 both supply
    /// ranges and slots. Version 17 requires pinned swap groups without binary STEP payloads.
    /// These feature envelopes permit locks and use flat scope when `root_sheet` is omitted or
    /// null. All versions reject board owners, orphan scope and invalid records before edits.
    pub fn from_text(text: &str) -> Result<Self, CommandError> {
        if text.len() > MAX_BYTES {
            return Err(invalid("clipboard exceeds the 8 MiB limit"));
        }
        let envelope: Envelope =
            serde_json::from_str(text).map_err(|_| invalid("Clipboard does not contain a supported PCBcraft design fragment."))?;
        let lock_capable = matches!(
            envelope.format.as_str(),
            DESIGNATOR_LOCK_FORMAT | NPTH_FORMAT | SLOT_FORMAT | RATED_PART_FORMAT | RATED_SLOT_FORMAT | BINARY_STEP_FORMAT | SWAP_GROUP_FORMAT
        );
        if !(lock_capable || matches!(envelope.format.as_str(), FORMAT | HIERARCHY_FORMAT))
            || envelope.kind != "schematic"
            || !crate::wire::valid_point(&envelope.anchor)
        {
            return Err(invalid("Unsupported clipboard format or editor kind."));
        }
        let binary = envelope.format == BINARY_STEP_FORMAT;
        if binary == envelope.binary_steps.is_empty() {
            return Err(invalid("Binary STEP payloads require clipboard format 16."));
        }
        let mut documents: BTreeMap<_, _> = envelope.documents.into_iter().map(|(path, text)| (path, text.into_bytes())).collect();
        for (path, encoded) in envelope.binary_steps {
            if !crate::persistence::assets::is_model_asset_path(&path) || documents.contains_key(&path) {
                return Err(invalid("Invalid or duplicate clipboard STEP path"));
            }
            let bytes = STANDARD.decode(encoded).map_err(invalid)?;
            if std::str::from_utf8(&bytes).is_ok() {
                return Err(invalid("Text STEP payloads belong in clipboard documents."));
            }
            documents.insert(path, bytes);
        }
        let project = crate::persistence::decode_documents(&documents).map_err(invalid)?;
        let grouped = envelope.format == SWAP_GROUP_FORMAT;
        if !binary && grouped != has_swap_groups(&project) {
            return Err(invalid("clipboard swap-group format must match its pinned symbols"));
        }
        let has_locks = project.components.values().any(|part| part.designator_locked);
        if (envelope.format == DESIGNATOR_LOCK_FORMAT && !has_locks) || (has_locks && !lock_capable) {
            return Err(invalid(
                "Designator locks require clipboard format 3, 6, 7, 8, 10, 16 or 17, and format 3 requires at least one locked part instance.",
            ));
        }
        let hierarchical = envelope.format == HIERARCHY_FORMAT || (lock_capable && envelope.root_sheet.is_some());
        let project = if hierarchical {
            let root =
                envelope.root_sheet.filter(|id| !id.is_nil()).ok_or_else(|| invalid("hierarchy clipboard needs an explicit root sheet UUID"))?;
            Arc::new(
                project
                    .for_sheet(crate::SheetTarget { project: project.id(), sheet: root })
                    .ok_or_else(|| invalid("clipboard root sheet is unavailable"))?,
            )
        } else {
            if envelope.root_sheet.is_some() {
                return Err(invalid("legacy flat clipboard cannot carry a hierarchy root"));
            }
            project
        };
        let fragment = Self { project, anchor: envelope.anchor, cut_sheets: envelope.cut_sheets };
        if !binary && envelope.format != fragment.native_format(hierarchical) {
            return Err(invalid("clipboard format does not match its pinned footprint holes or device supply ranges"));
        }
        fragment.validate_scope(hierarchical)?;
        Ok(fragment)
    }

    fn retained_footprints(&self) -> impl Iterator<Item = &Arc<crate::board::definition::FootprintDefinition>> {
        let assigned = self.project.schematic_packages.definitions.values();
        let variants = self.project.components.values().filter_map(|part| part.part.as_ref()).flat_map(|part| part.resolved.footprints.values());
        assigned.chain(variants)
    }

    /// Include assigned footprints and the exact closure of selected native parts, even
    /// when a hole belongs to an unselected package variant retained for offline paste.
    pub(crate) fn hole_content(&self) -> HoleContent {
        let mut content = HoleContent::Legacy;
        for footprint in self.retained_footprints() {
            if footprint.has_plated_slots() {
                return HoleContent::Slot;
            }
            if !footprint.non_plated_holes.is_empty() {
                content = HoleContent::Npth;
            }
        }
        content
    }

    /// Determine whether a copied circuit contains explicit swap groups on pinned symbols.
    pub(crate) fn has_swap_groups(&self) -> bool {
        has_swap_groups(&self.project)
    }

    /// Use the schematic envelope for the copied swap groups, ratings, holes, locks and hierarchy.
    fn native_format(&self, hierarchical: bool) -> &'static str {
        if self.has_swap_groups() {
            return SWAP_GROUP_FORMAT;
        }
        match (self.has_rated_parts(), self.hole_content()) {
            (true, HoleContent::Slot) => RATED_SLOT_FORMAT,
            (true, _) => RATED_PART_FORMAT,
            (false, HoleContent::Slot) => SLOT_FORMAT,
            (false, HoleContent::Npth) => NPTH_FORMAT,
            (false, HoleContent::Legacy) if self.project.components.values().any(|part| part.designator_locked) => DESIGNATOR_LOCK_FORMAT,
            (false, HoleContent::Legacy) if hierarchical => HIERARCHY_FORMAT,
            (false, HoleContent::Legacy) => FORMAT,
        }
    }

    /// Serialize just the fragment; no paths, credentials, unused definitions or source files travel.
    /// Feature envelopes preserve swap groups, ratings and hole definitions, including combinations.
    pub fn to_text(&self) -> Result<String, CommandError> {
        let mut documents = BTreeMap::new();
        let mut binary_steps = BTreeMap::new();
        for (path, bytes) in crate::persistence::encode_documents(self.project.clone()).map_err(invalid)? {
            match String::from_utf8(bytes) {
                Ok(text) => {
                    documents.insert(path, text);
                }
                Err(error) if crate::persistence::assets::is_model_asset_path(&path) => {
                    binary_steps.insert(path, STANDARD.encode(error.as_bytes()));
                }
                Err(error) => return Err(invalid(error)),
            }
        }
        let text = serde_json::to_string(&Envelope {
            format: if binary_steps.is_empty() { self.native_format(self.has_hierarchy()) } else { BINARY_STEP_FORMAT }.into(),
            kind: "schematic".into(),
            anchor: self.anchor,
            documents,
            binary_steps,
            cut_sheets: self.cut_sheets,
            root_sheet: self.has_hierarchy().then(|| self.project.sheet_target().id()),
        })
        .map_err(invalid)?;
        if text.len() > MAX_BYTES {
            return Err(invalid("clipboard exceeds the 8 MiB limit"));
        }
        Ok(text)
    }

    /// Only a rating in the copied dependency closure requires the newer envelopes.
    pub(crate) fn has_rated_parts(&self) -> bool {
        self.project
            .components
            .values()
            .any(|component| component.part.as_ref().is_some_and(|part| !part.resolved.definition.terminal_ratings.is_empty()))
    }

    /// Original anchor for Paste at Original Position, independent of the target camera.
    pub fn anchor(&self) -> Point {
        self.anchor
    }

    /// Counts shown in Paste Options without resolving source files or a library catalog.
    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.project.components.len(),
            self.project.sheets.iter().map(|s| s.wires.len()).sum(),
            self.project.sheets.iter().map(|s| s.net_labels.len()).sum(),
        )
    }

    /// Build a cancellable placement candidate and its new selection. Copied connectivity remains
    /// separate from existing geometry except for explicitly retained named-net semantics;
    /// the paste command connects touching pins afterwards.
    /// A newly copied locked part adopts its required storage metadata in the candidate.
    /// A pasted bus entry whose wire end lands on a no-connect mark already in `destination` is
    /// refused, as Place and Set Bus Entry refuse it.
    pub fn placed(&self, destination: &Project, at: Point, first_id: u64, options: &PasteOptions) -> Result<(Project, Selection), CommandError> {
        let (next, selected) = self.placed_unchecked(destination, at, first_id, options)?;
        check_pasted_entries(&destination.wire_attachment_policy(), &next, &selected)?;
        Ok((next, selected))
    }

    /// Build the placement candidate of [`Self::placed`] without the bus entry attachment
    /// check, so a preview prepared at the copy anchor can apply it at each pointer position.
    fn placed_unchecked(
        &self,
        destination: &Project,
        at: Point,
        first_id: u64,
        options: &PasteOptions,
    ) -> Result<(Project, Selection), CommandError> {
        if !options.net_name_suffix.is_empty() {
            // A suffix cannot rename a bus: `D[0..7]_A` breaks the grammar, and no spelling
            // could rename its members `D0_A`..`D7_A`.
            let mut buses = self.project.sheets.iter().flat_map(|sheet| sheet.net_labels.iter());
            if let Some(bus) = buses.find(|label| label.style == crate::net_labels::Style::Bus) {
                return Err(invalid(format!("A net-name suffix cannot rename bus label {}; paste without a suffix, then rename the bus", bus.name)));
            }
        }
        if self.has_hierarchy() {
            return self.placed_hierarchy(destination, at, first_id, options, false);
        }
        let (mut next, selected, introduced_lock) = self.placed_with_parts(destination, at, first_id, options, &mut BTreeMap::new())?;
        if introduced_lock {
            next.prepare_designator_metadata().map_err(invalid)?;
        }
        Ok((next, selected))
    }

    /// A hierarchy paste shares the remap across sheets so a multi-unit part is copied once.
    /// Enforces project-wide symbol and wire caps alongside per-sheet net-label and text limits
    /// on the addressed destination sheet, returning `CapExceeded` before mutating state. The
    /// error names the first limit exceeded, its scope, the present count and the pasted count.
    /// Report whether this placement inserted any locked owners, excluding reused owners.
    /// Decoupling ties of capacitors already in `shared_parts` keep their current state here.
    fn placed_with_parts(
        &self,
        destination: &Project,
        at: Point,
        first_id: u64,
        options: &PasteOptions,
        shared_parts: &mut BTreeMap<u64, u64>,
    ) -> Result<(Project, Selection, bool), CommandError> {
        if options.reuse_sheets {
            return Err(invalid("flat fragments have no child sheets to relocate"));
        }

        let limits = [
            ("symbols", "project", destination.all_symbols().count(), self.project.all_symbols().count(), crate::schematic::MAX_SYMBOLS),
            (
                "wires",
                "project",
                destination.sheets.iter().map(|s| s.wires.len()).sum::<usize>(),
                self.project.wires().len(),
                crate::schematic::wiring::MAX_WIRES,
            ),
            ("named labels", "sheet", destination.net_labels().len(), self.project.net_labels().len(), crate::net_labels::MAX_LABELS),
            ("text notes", "sheet", destination.texts().len(), self.project.texts().len(), crate::sheet_text::MAX_TEXTS),
            ("drawings", "sheet", destination.graphics().len(), self.project.graphics().len(), crate::sheet_graphics::MAX_GRAPHICS),
            ("buses", "sheet", destination.buses().len(), self.project.buses().len(), crate::buses::MAX_BUSES),
            ("bus entries", "sheet", destination.bus_entries().len(), self.project.bus_entries().len(), crate::buses::MAX_ENTRIES),
        ];
        if let Some((items, scope, present, added, max)) = limits.into_iter().find(|&(_, _, present, added, max)| present + added > max) {
            let name = if items == "named labels" { "net_labels" } else { items };
            let count = present + added;
            return Err(CommandError::CapExceeded(format!(
                "limit {name} ({max}) exceeded: count {count}; paste exceeds the limit of {max} {items} per {scope}: the {scope} has {present} and the paste adds {added}"
            )));
        }
        if options.net_name_suffix.len() > 200 || options.net_name_suffix.chars().any(char::is_control) {
            return Err(invalid("invalid net-name suffix"));
        }
        let mut next = destination.clone();
        let mut selected = Selection::default();
        let mut cursor = first_id.max(destination.allocation_high_water().saturating_add(1));
        let mut components = BTreeMap::new();
        let mut symbols = BTreeMap::new();
        let mut junctions = BTreeMap::new();
        let mut labels = BTreeMap::new();
        let mut used_references: BTreeSet<_> = destination.components.values().map(|c| c.reference.clone()).collect();
        let mut next_references = BTreeMap::<String, usize>::new();
        let mut used_numbers = BTreeMap::<String, BTreeSet<usize>>::new();
        let mut pinned = BTreeMap::new();
        for component in destination.components.values() {
            let prefix = component.definition.reference_prefix.clone();
            if options.preserve_references {
                used_numbers.entry(prefix).or_default().insert(component.reference_number);
            } else {
                let maximum = next_references.entry(prefix).or_default();
                *maximum = (*maximum).max(component.reference_number);
            }
            let d = &component.definition;
            pinned.insert((d.library.clone(), d.id.clone(), d.revision()), d);
        }
        let retained_parts: BTreeSet<_> = shared_parts.keys().copied().collect();
        let mut introduced_lock = false;
        for component in self.project.components.values() {
            if let Some(id) = shared_parts.get(&component.ordinal) {
                if !next.components.contains_key(id) {
                    return Err(invalid("missing shared pasted part"));
                }
                components.insert(component.ordinal, *id);
                continue;
            }
            let definition = &component.definition;
            if pinned.get(&(definition.library.clone(), definition.id.clone(), definition.revision())).is_some_and(|existing| *existing != definition)
            {
                return Err(invalid("copied symbol conflicts with a pinned definition of the same identity/revision"));
            }
            let id = allocate(&mut cursor)?;
            components.insert(component.ordinal, id);
            shared_parts.insert(component.ordinal, id);
            let mut copy = component.clone();
            copy.ordinal = id;
            let prefix = &copy.definition.reference_prefix;
            if options.preserve_references {
                if !used_references.insert(copy.reference.clone()) {
                    return Err(invalid(format!("reference {} already exists", copy.reference)));
                }
                // Display-only annotation decouples shown references from internal numbers;
                // allocate a free destination-local number without changing the copied reference.
                let used = used_numbers.entry(prefix.clone()).or_default();
                let number = next_references.entry(prefix.clone()).or_default();
                *number += 1;
                while used.contains(number) {
                    *number += 1;
                }
                if *number > crate::MAX_REFERENCE_NUMBER {
                    return Err(invalid("no unused references remain"));
                }
                used.insert(*number);
                copy.reference_number = *number;
            } else {
                let number = next_references.entry(prefix.clone()).or_default();
                *number += 1;
                while used_references.contains(&format!("{prefix}{number}")) {
                    *number += 1;
                }
                if *number > crate::MAX_REFERENCE_NUMBER {
                    return Err(invalid("no unused references remain"));
                }
                copy.reference_number = *number;
                copy.reference = format!("{prefix}{number}");
                used_references.insert(copy.reference.clone());
            }
            if copy.definition.power_terminal().is_some() && !options.net_name_suffix.is_empty() {
                copy.value.push_str(&options.net_name_suffix);
                crate::schematic::check_value(&copy.value).map_err(invalid)?;
            }
            introduced_lock |= copy.designator_locked;
            Arc::make_mut(&mut next.components).insert(id, copy);
            if let Some(choices) = self.project.pin_functions.owner(component.ordinal) {
                Arc::make_mut(&mut next.pin_functions).replace(id, choices.clone()).map_err(invalid)?;
            }
        }
        if !self.project.decoupling.ties.is_empty() {
            let pasted = Arc::make_mut(&mut next.decoupling);
            pasted.paste(&self.project.decoupling, &components, &retained_parts);
            pasted.validate().map_err(invalid)?;
        }
        for definition in self.retained_footprints() {
            for asset in crate::persistence::assets::footprint_models(definition) {
                if let Some(bytes) = self.project.asset_payloads.get(&asset.path) {
                    crate::persistence::assets::insert_model(Arc::make_mut(&mut next.asset_payloads), &asset.sha256, bytes.clone())
                        .map_err(invalid)?;
                }
            }
        }
        for assignment in self.project.schematic_packages.assignments.values() {
            if retained_parts.contains(&assignment.component) {
                continue;
            }
            let mut copy = assignment.clone();
            copy.component = components[&assignment.component];
            let definition = self.project.assignment_definition(&copy.key()).ok_or_else(|| invalid("missing copied package"))?;
            if next.assignment_definition(&copy.key()).is_some_and(|existing| existing != definition) {
                return Err(invalid("copied footprint conflicts with a pinned definition of the same identity/revision"));
            }
            if next.board_target().is_some() {
                let board = Arc::make_mut(&mut next.board);
                board.definitions.insert(copy.key(), definition.clone());
                board.assignments.insert(copy.component, copy);
            } else {
                let packages = Arc::make_mut(&mut next.schematic_packages);
                packages.definitions.insert(copy.key(), definition.clone());
                packages.assignments.insert(copy.component, copy);
            }
        }
        let mut new_symbols = Vec::new();
        let mut new_junctions = BTreeMap::new();
        let mut new_labels = Vec::new();
        let mut new_wires = Vec::new();
        let mut new_texts = Vec::new();
        let mut new_graphics = Vec::new();
        let mut new_buses = Vec::new();
        let mut new_entries = Vec::new();
        for source in self.project.symbols() {
            let mut copy = source.clone();
            copy.ordinal = allocate(&mut cursor)?;
            copy.component = components[&source.component];
            copy.position = transformed(source.position, self.anchor, at, options.quarter_turns)?;
            if copy.position.x_nm.abs() > crate::schematic::MAX_CENTER_NM || copy.position.y_nm.abs() > crate::schematic::MAX_CENTER_NM {
                return Err(invalid("pasted symbol exceeds sheet bounds"));
            }
            copy.rotation = (copy.rotation + options.quarter_turns % 4) % 4;
            symbols.insert(source.ordinal, copy.ordinal);
            selected.symbols.insert(copy.id());
            Arc::make_mut(&mut next.units).insert((copy.component, copy.unit.clone()), copy.ordinal);
            new_symbols.push(copy);
        }
        for (id, point) in self.project.junctions() {
            let fresh = allocate(&mut cursor)?;
            junctions.insert(id, fresh);
            new_junctions.insert(fresh, transformed(point, self.anchor, at, options.quarter_turns)?);
        }
        for source in self.project.net_labels() {
            let mut copy = source.clone();
            copy.id = allocate(&mut cursor)?;
            labels.insert(source.id, copy.id);
            copy.at = transformed(source.at, self.anchor, at, options.quarter_turns)?;
            copy.rotation = (copy.rotation + u16::from(options.quarter_turns % 4) * 90) % 360;
            copy.name.push_str(&options.net_name_suffix);
            selected.net_labels.insert(copy.object_id());
            new_labels.push(copy);
        }
        for source in self.project.texts() {
            let mut copy = source.clone();
            copy.id = allocate(&mut cursor)?;
            transform_text(&mut copy, self.anchor, at, options.quarter_turns)?;
            selected.texts.insert(copy.object_id());
            new_texts.push(copy);
        }
        for source in self.project.graphics() {
            let mut copy = source.clone();
            copy.id = allocate(&mut cursor)?;
            transform_graphic(&mut copy, self.anchor, at, options.quarter_turns)?;
            selected.graphics.insert(copy.object_id());
            new_graphics.push(copy);
        }
        for source in self.project.buses() {
            let mut copy = source.clone();
            copy.id = allocate(&mut cursor)?;
            transform_bus(&mut copy, self.anchor, at, options.quarter_turns)?;
            selected.buses.insert(copy.object_id());
            new_buses.push(copy);
        }
        for source in self.project.bus_entries() {
            let mut copy = source.clone();
            copy.id = allocate(&mut cursor)?;
            transform_bus_entry(&mut copy, self.anchor, at, options.quarter_turns)?;
            selected.bus_entries.insert(copy.object_id());
            new_entries.push(copy);
        }
        for source in self.project.wires() {
            let mut copy = source.clone();
            copy.ordinal = allocate(&mut cursor)?;
            for endpoint in &mut copy.endpoints {
                *endpoint = match *endpoint {
                    WireEndpoint::Terminal(pin) => {
                        let old = self.project.terminal_symbol(pin).ok_or_else(|| invalid("missing copied pin"))?;
                        WireEndpoint::Terminal(
                            Terminal::from_number(symbols[&pin.symbol], old.unit_definition(), pin.number())
                                .ok_or_else(|| invalid("missing copied terminal"))?,
                        )
                    }
                    WireEndpoint::Junction(id) => WireEndpoint::Junction(junctions[&id]),
                    WireEndpoint::NetLabel(id) => WireEndpoint::NetLabel(labels[&id]),
                    _ => return Err(invalid("unsupported hierarchical clipboard endpoint")),
                };
            }
            copy.bends = source
                .bends
                .as_ref()
                .map(|points| points.iter().map(|p| transformed(*p, self.anchor, at, options.quarter_turns)).collect())
                .transpose()?;
            selected.wires.insert(copy.id());
            new_wires.push(copy);
        }
        let sheet = next.sheet_mut();
        Arc::make_mut(&mut sheet.symbols).extend(new_symbols);
        Arc::make_mut(&mut sheet.junctions).extend(new_junctions);
        Arc::make_mut(&mut sheet.net_labels).extend(new_labels);
        Arc::make_mut(&mut sheet.wires).extend(new_wires);
        Arc::make_mut(&mut sheet.texts).extend(new_texts);
        Arc::make_mut(&mut sheet.graphics).extend(new_graphics);
        Arc::make_mut(&mut sheet.buses).extend(new_buses);
        Arc::make_mut(&mut sheet.bus_entries).extend(new_entries);
        Arc::make_mut(&mut sheet.no_connect_ends).extend(self.project.no_connect_ends.iter().filter_map(|id| junctions.get(id).copied()));
        sheet.connectivity = Arc::default();
        next.numeric_id_high_water = Some(next.allocation_high_water().max(cursor.saturating_sub(1)));
        next.named_graph = Arc::default();
        Ok((next, selected, introduced_lock))
    }
}

/// Turn every end of an unselected wire that `removed` matches into a free endpoint at the same
/// place, so the route outlives the object it touched. Wire ends that shared one removed pin or
/// anchor share one new free endpoint and stay connected to each other. `cursor` advances past
/// every allocated ID; the caller records the high water. Wires in `selected` are skipped because
/// the caller removes them. Fails without a usable result when IDs run out or an endpoint has no
/// position in `project` that can be stored as a junction; callers then discard `next`.
pub(crate) fn detach_wire_ends(
    project: &Project,
    next: &mut Project,
    selected: &BTreeSet<String>,
    cursor: &mut u64,
    removed: impl Fn(&WireEndpoint) -> bool,
) -> Result<(), CommandError> {
    let mut detached = BTreeMap::new();
    for wire in Arc::make_mut(&mut next.sheet_mut().wires) {
        if selected.contains(&wire.id()) {
            continue;
        }
        for endpoint in &mut wire.endpoints {
            if removed(endpoint) {
                let original = *endpoint;
                let id = if let Some(id) = detached.get(&original) {
                    *id
                } else {
                    let id = allocate(cursor)?;
                    detached.insert(original, id);
                    id
                };
                *endpoint = WireEndpoint::Junction(id);
            }
        }
    }
    for (endpoint, id) in detached {
        let point = project.endpoint_position(endpoint).ok_or_else(|| invalid("missing endpoint"))?;
        if !crate::wire::valid_point(&point) {
            return Err(invalid(
                "Keeping this wire would leave an endpoint outside the schematic bounds. Move the symbol inward or include the wire in the selection.",
            ));
        }
        Arc::make_mut(&mut next.sheet_mut().junctions).insert(id, point);
    }
    Ok(())
}

impl Session {
    /// Export a revision-bound selection through the same command used by GUI and MCP.
    pub(crate) fn copy_schematic(&self, params: &Value, cut: bool) -> Result<String, CommandError> {
        crate::check_params(crate::command(COPY).ok_or_else(|| invalid("missing copy command"))?, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let project =
            project.for_sheet(project.resolve_sheet(params.get("sheet").and_then(Value::as_str))?).ok_or_else(|| invalid("missing sheet"))?;
        let items = Selection::parse(&params["items"]).ok_or_else(|| invalid("invalid selection"))?;
        let objects = hierarchy_objects(params.get("objects")).ok_or_else(|| invalid("invalid hierarchy object selection"))?;
        Fragment::capture_with_hierarchy(&project, &items, &objects, cut)?.to_text()
    }

    /// Cut only selected objects. Unselected incident routes remain at their old coordinates with
    /// shared free endpoints, so moving a component through the clipboard cannot delete other wiring.
    /// Removed part instances lose their memberships before the candidate's native-codec validation.
    /// Selected sheet symbols and hierarchical labels in `items` are cut as `objects` would cut
    /// them. Selected sheet pins go with their selected sheet symbol; any other sheet pin
    /// refuses the cut.
    pub(crate) fn cut_schematic(&mut self, params: &Value) -> Result<(), CommandError> {
        let objects = hierarchy_objects(params.get("objects")).ok_or_else(|| invalid("invalid hierarchy object selection"))?;
        let parsed = Selection::parse(&params["items"]).unwrap_or_default();
        let pins = !parsed.sheet_pins.is_empty();
        let objects: BTreeSet<String> = objects.into_iter().chain(parsed.sheets).chain(parsed.hierarchical_labels).collect();
        // Sheet pins take the hierarchy path, which refuses those without their sheet symbol.
        if !objects.is_empty() || pins {
            return self.cut_schematic_hierarchy(params, &objects);
        }

        self.check_revision(params)?;
        let items = Selection::parse(&params["items"]).ok_or_else(|| invalid("invalid selection"))?;
        let project = self.open_project()?;
        Fragment::capture(project, &items)?;
        let removed_symbols: BTreeSet<_> = project.symbols().iter().filter(|s| items.symbols.contains(&s.id())).map(|s| s.ordinal).collect();
        let mut next = project.clone();
        let mut cursor = self.next_object_id()?;
        detach_wire_ends(project, &mut next, &items.wires, &mut cursor, |endpoint| match *endpoint {
            WireEndpoint::Terminal(pin) => removed_symbols.contains(&pin.symbol),
            WireEndpoint::NetLabel(id) => items.net_labels.contains(&format!("net-label-{id}")),
            _ => false,
        })?;
        Arc::make_mut(&mut next.sheet_mut().wires).retain(|w| !items.wires.contains(&w.id()));
        Arc::make_mut(&mut next.sheet_mut().symbols).retain(|s| !items.symbols.contains(&s.id()));
        Arc::make_mut(&mut next.sheet_mut().net_labels).retain(|l| !items.net_labels.contains(&l.object_id()));
        Arc::make_mut(&mut next.sheet_mut().texts).retain(|t| !items.texts.contains(&t.object_id()));
        Arc::make_mut(&mut next.sheet_mut().graphics).retain(|g| !items.graphics.contains(&g.object_id()));
        Arc::make_mut(&mut next.sheet_mut().buses).retain(|b| !items.buses.contains(&b.object_id()));
        Arc::make_mut(&mut next.sheet_mut().bus_entries).retain(|e| !items.bus_entries.contains(&e.object_id()));
        Arc::make_mut(&mut next.units).retain(|_, s| !removed_symbols.contains(s));
        let removed: BTreeSet<_> = project
            .symbols()
            .iter()
            .filter(|s| removed_symbols.contains(&s.ordinal) && !next.all_symbols().any(|symbol| symbol.component == s.component))
            .map(|s| s.component)
            .collect();
        next.retire_components(removed)?;
        next.prune_junctions();
        next.sheet_mut().connectivity = Arc::default();
        next.named_graph = Arc::default();
        next.prune_part_group_memberships();
        next.numeric_id_high_water = Some(next.allocation_high_water().max(cursor.saturating_sub(1)));
        let next = validate_candidate(next)?;
        self.change(next)?;
        Ok(())
    }

    /// Validate and publish one complete paste against the captured revision; failed validation
    /// consumes neither IDs nor undo history. Native codecs check the whole resulting project.
    /// Pasted pins that touch pins already on the sheet connect to them as `connect_pins` and
    /// `join_nets` say.
    pub(crate) fn paste_schematic(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let fragment = Fragment::from_text(params["text"].as_str().unwrap_or_default())?;
        let options = PasteOptions {
            preserve_references: params["references"].as_str() == Some("preserve"),
            net_name_suffix: params["net_name_suffix"].as_str().unwrap_or_default().into(),
            quarter_turns: (params["rotation"].as_u64().unwrap_or(0) / 90) as u8,
            reuse_sheets: params["reuse_sheets"].as_bool().unwrap_or(false),
        };
        let at = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
        let project = self.open_project()?;
        let (next, _) = fragment.placed(project, at, self.next_object_id()?, &options)?;
        let next = validate_candidate(next.landed(project, crate::wire::Landing::from_params(params))?)?;
        self.change(next)?;
        Ok(())
    }
}

/// Adopt required marker metadata and validate disposable geometry/assets before publication.
/// Placement prepares metadata for copied locks. Return the adopted candidate so the codec
/// and transaction inspect the same occurrence IDs.
/// The previous net registry can still name removed anchors; publication reconciles its successor.
/// Validate zone geometry/references before omitting them with the temporary registry; the real
/// candidate retains both, and publication rechecks zones against the reconciled identities.
/// Matching groups, reference intent, schematic directives, and design rules can also name
/// registry nets, so omit them from the temporary empty-registry geometry check. The exact saved
/// bytes of `design_rules`, `schematic_directives`, and schematic `matching_groups` (in
/// `project.json`), of the retained `net_registry` (in the instances document for board projects
/// or in `project.json` for schematic-only projects), and of `zones`, `pour_keepouts`,
/// `matching_groups`, `reference_intent`, and `relations` plus any dependent format-header or
/// `pad_override_format` compatibility-marker delta (in `board.json`) still count against their
/// destination document limits and the folder total without validating them against the temporary
/// empty registry.
/// Like the writer, an expanded membership encoding that exceeds a limit with those bytes restarts
/// with compact memberships, at most once in total.
pub(crate) fn validate_candidate(mut project: Project) -> Result<Project, CommandError> {
    project.prepare_no_connect_metadata().map_err(invalid)?;
    crate::board::zones::validate(&project).map_err(invalid)?;
    let mut geometry = project.clone();
    geometry.net_registry = Arc::default();
    geometry.schematic_directives = Arc::default();
    geometry.design_rules = Arc::default();
    let board = Arc::make_mut(&mut geometry.board);
    board.zones.clear();
    board.pour_keepouts.clear();
    board.matching_groups = Arc::default();
    board.reference_intent = Arc::default();
    // The outer transaction validates the retained relations after reconciliation.
    board.relations = None;
    let entry_bytes = crate::persistence::omitted_entry_bytes(&project, &geometry).map_err(invalid)?;
    let instances_bytes = crate::persistence::omitted_instances_bytes(&project, &geometry).map_err(invalid)?;
    let board_bytes = if project.board_target().is_some() {
        crate::persistence::omitted_board_bytes(&project.board, &geometry.board).map_err(invalid)?
    } else {
        0
    };
    let documents =
        crate::persistence::encode_documents_with_omitted_bytes(Arc::new(geometry), entry_bytes, instances_bytes, board_bytes).map_err(invalid)?;
    crate::persistence::decode_documents(&documents).map_err(invalid)?;
    Ok(project)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod hierarchy_tests;
