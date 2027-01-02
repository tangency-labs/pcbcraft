//! Stable item sets and atomic group edits shared by the editor and MCP.

use crate::{
    CommandError, Project, Session,
    schematic::{
        MAX_SYMBOLS, MirrorAxis, Point, WireEndpoint,
        wiring::{MAX_WIRES, parse_id},
    },
};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};

/// No-connect mark appearances at one point: each mark's target and the symbol drawing it
/// (`None` for a wire-end mark).
type MarkAppearances = BTreeSet<(crate::no_connect::Attachment, Option<u64>)>;

/// The most sheet pins one sheet can hold: every label of every child it places.
pub const MAX_SHEET_PINS: usize = crate::hierarchy::MAX_LABELS * crate::sheets::MAX_SHEETS;

/// A disposable set of schematic identities; never stored in the native project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Selection {
    pub symbols: BTreeSet<String>,
    pub wires: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub net_labels: BTreeSet<String>,
    /// Independently selectable intent; deleting a marker never deletes its pin or wire.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub no_connects: BTreeSet<crate::no_connect::Attachment>,
    /// Free text notes, `text-N`; they carry no connections.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub texts: BTreeSet<String>,
    /// Standalone lines and rectangles, `graphic-N`; they carry no connections.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub graphics: BTreeSet<String>,
    /// Bus polylines, `bus-N`. They are no electrical contact, so they move rigidly and never
    /// stretch, detach or carry anything else along.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub buses: BTreeSet<String>,
    /// Bus entries, `bus-entry-N`; like buses they carry no contact.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub bus_entries: BTreeSet<String>,
    /// Hierarchical sheet symbols on this sheet, `sheet-symbol-N`. Their pins move with them,
    /// and wires attached to those pins follow as they follow symbol pins.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub sheets: BTreeSet<String>,
    /// Hierarchical labels on this sheet, `label-N`. They carry their wire ends along as
    /// named-net anchors do; deleting one also removes its pin on the parent sheet symbol.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub hierarchical_labels: BTreeSet<String>,
    /// Parent-side pins on this sheet's sheet symbols, by their child label IDs `label-N`.
    /// A pin moves along its sheet symbol's outline; one whose sheet symbol is also selected
    /// moves with that symbol instead.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub sheet_pins: BTreeSet<String>,
}

impl Selection {
    /// Shared additive selection schema for authored marker targets; legacy lists omit it.
    pub fn marker_schema() -> Value {
        serde_json::json!({"type":"array","maxItems":crate::no_connect::MAX_MARKERS,"uniqueItems":true,"items":crate::ParamKind::PartTerminal.schema()})
    }

    /// Select exactly one symbol.
    pub fn one_symbol(id: String) -> Self {
        Self { symbols: [id].into(), ..Self::default() }
    }

    /// Select exactly one wire.
    pub fn one_wire(id: String) -> Self {
        Self { wires: [id].into(), ..Self::default() }
    }

    /// Select one authored no-connect marker by its stable attachment identity.
    pub fn one_no_connect(target: crate::no_connect::Attachment) -> Self {
        Self { no_connects: [target].into(), ..Self::default() }
    }

    /// Select exactly one named-net anchor, including power and ground symbols.
    pub fn one_net_label(id: u64) -> Self {
        Self { net_labels: [format!("net-label-{id}")].into(), ..Self::default() }
    }

    /// Select exactly one free text note.
    pub fn one_text(id: u64) -> Self {
        Self { texts: [format!("text-{id}")].into(), ..Self::default() }
    }

    /// Select exactly one standalone drawing.
    pub fn one_graphic(id: u64) -> Self {
        Self { graphics: [format!("graphic-{id}")].into(), ..Self::default() }
    }

    /// Select exactly one bus polyline.
    pub fn one_bus(id: u64) -> Self {
        Self { buses: [format!("bus-{id}")].into(), ..Self::default() }
    }

    /// Select exactly one bus entry.
    pub fn one_bus_entry(id: u64) -> Self {
        Self { bus_entries: [format!("bus-entry-{id}")].into(), ..Self::default() }
    }

    /// Select exactly one sheet symbol.
    pub fn one_sheet(id: u64) -> Self {
        Self { sheets: [format!("sheet-symbol-{id}")].into(), ..Self::default() }
    }

    /// Select exactly one hierarchical label on this sheet.
    pub fn one_hierarchical_label(id: u64) -> Self {
        Self { hierarchical_labels: [format!("label-{id}")].into(), ..Self::default() }
    }

    /// Select exactly one sheet pin, by its child label's ID.
    pub fn one_sheet_pin(id: u64) -> Self {
        Self { sheet_pins: [format!("label-{id}")].into(), ..Self::default() }
    }

    /// The sole hierarchical label, only when no other object is selected.
    pub fn single_hierarchical_label(&self) -> Option<u64> {
        if self.len() == 1 { self.hierarchical_labels.first().and_then(|id| parse_id(id, "label-")) } else { None }
    }

    /// The sole sheet pin, by its child label's ID, only when no other object is selected.
    pub fn single_sheet_pin(&self) -> Option<u64> {
        if self.len() == 1 { self.sheet_pins.first().and_then(|id| parse_id(id, "label-")) } else { None }
    }

    /// The selected hierarchical labels by numeric ID.
    pub(crate) fn hierarchical_label_ids(&self) -> BTreeSet<u64> {
        self.hierarchical_labels.iter().filter_map(|id| parse_id(id, "label-")).collect()
    }

    /// Selected sheet pins whose sheet symbol is not selected, by child label ID: the pins that
    /// move along their outline on their own. Pins of selected sheet symbols move with them.
    pub fn loose_sheet_pins(&self, project: &Project) -> BTreeSet<u64> {
        if self.sheet_pins.is_empty() {
            return BTreeSet::new();
        }
        let carried = self.sheet_pin_labels(project);
        self.sheet_pins.iter().filter_map(|id| parse_id(id, "label-")).filter(|id| !carried.contains(id)).collect()
    }

    /// Every `WireEndpoint::SheetPin` contact that moves with the selection: the pins of selected
    /// sheet symbols and the selected pins themselves.
    pub(crate) fn moving_sheet_pins(&self, project: &Project) -> BTreeSet<u64> {
        let mut pins = self.sheet_pin_labels(project);
        pins.extend(self.sheet_pins.iter().filter_map(|id| parse_id(id, "label-")));
        pins
    }

    /// The parent-side pins of the selected sheet symbols, by their child label IDs: the
    /// `WireEndpoint::SheetPin` contacts that move with the selection.
    pub(crate) fn sheet_pin_labels(&self, project: &Project) -> BTreeSet<u64> {
        if self.sheets.is_empty() {
            return BTreeSet::new();
        }
        project
            .sheet_symbols()
            .iter()
            .filter(|block| self.sheets.contains(&format!("sheet-symbol-{}", block.id)))
            .flat_map(|block| project.sheet_pins(block).map(|pin| pin.label.id).collect::<Vec<_>>())
            .collect()
    }

    /// The sole sheet symbol, only when no other object is selected.
    pub fn single_sheet(&self) -> Option<u64> {
        if self.len() == 1 { self.sheets.first().and_then(|id| parse_id(id, "sheet-symbol-")) } else { None }
    }

    /// The sole bus, only when no other object is selected.
    pub fn single_bus(&self) -> Option<u64> {
        if self.len() == 1 { self.buses.first().and_then(|id| parse_id(id, "bus-")) } else { None }
    }

    /// The sole bus entry, only when no other object is selected.
    pub fn single_bus_entry(&self) -> Option<u64> {
        if self.len() == 1 { self.bus_entries.first().and_then(|id| parse_id(id, "bus-entry-")) } else { None }
    }

    /// The sole standalone drawing, only when no other object is selected.
    pub fn single_graphic(&self) -> Option<u64> {
        if self.len() == 1 { self.graphics.first().and_then(|id| parse_id(id, "graphic-")) } else { None }
    }

    /// The sole free text note, only when no other object is selected.
    pub fn single_text(&self) -> Option<u64> {
        if self.len() == 1 { self.texts.first().and_then(|id| parse_id(id, "text-")) } else { None }
    }

    /// The sole named-net anchor, only when no other object is selected.
    pub fn single_net_label(&self) -> Option<u64> {
        if self.len() == 1 { self.net_labels.first().and_then(|id| parse_id(id, "net-label-")) } else { None }
    }

    /// Whether every selected identity belongs to another selection.
    pub fn is_subset(&self, other: &Self) -> bool {
        self.symbols.is_subset(&other.symbols)
            && self.wires.is_subset(&other.wires)
            && self.net_labels.is_subset(&other.net_labels)
            && self.no_connects.is_subset(&other.no_connects)
            && self.texts.is_subset(&other.texts)
            && self.graphics.is_subset(&other.graphics)
            && self.buses.is_subset(&other.buses)
            && self.bus_entries.is_subset(&other.bus_entries)
            && self.sheets.is_subset(&other.sheets)
            && self.hierarchical_labels.is_subset(&other.hierarchical_labels)
            && self.sheet_pins.is_subset(&other.sheet_pins)
    }

    /// Total number of selected symbols, wires, named-net anchors, no-connect markers, texts,
    /// drawings, buses, bus entries, sheet symbols, hierarchical labels and sheet pins.
    pub fn len(&self) -> usize {
        self.symbols.len()
            + self.wires.len()
            + self.net_labels.len()
            + self.no_connects.len()
            + self.texts.len()
            + self.graphics.len()
            + self.buses.len()
            + self.bus_entries.len()
            + self.sheets.len()
            + self.hierarchical_labels.len()
            + self.sheet_pins.len()
    }

    /// Whether no item is selected.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The sole symbol, only when no other object is selected.
    pub fn single_symbol(&self) -> Option<&str> {
        if self.len() == 1 { self.symbols.first().map(String::as_str) } else { None }
    }

    /// The sole wire, only when no other object is selected.
    pub fn single_wire(&self) -> Option<&str> {
        if self.len() == 1 { self.wires.first().map(String::as_str) } else { None }
    }

    /// Replace, add or toggle hits. Toggle takes precedence over addition.
    pub fn combine(&self, hits: &Self, add: bool, toggle: bool) -> Self {
        if !add && !toggle {
            return hits.clone();
        }
        let mut result = self.clone();
        for (out, incoming) in [
            (&mut result.symbols, &hits.symbols),
            (&mut result.wires, &hits.wires),
            (&mut result.net_labels, &hits.net_labels),
            (&mut result.texts, &hits.texts),
            (&mut result.graphics, &hits.graphics),
            (&mut result.buses, &hits.buses),
            (&mut result.bus_entries, &hits.bus_entries),
            (&mut result.sheets, &hits.sheets),
            (&mut result.hierarchical_labels, &hits.hierarchical_labels),
            (&mut result.sheet_pins, &hits.sheet_pins),
        ] {
            for id in incoming {
                if toggle && out.contains(id) {
                    out.remove(id);
                } else {
                    out.insert(id.clone());
                }
            }
        }
        for target in &hits.no_connects {
            if toggle && result.no_connects.contains(target) {
                result.no_connects.remove(target);
            } else {
                result.no_connects.insert(target.clone());
            }
        }
        result
    }

    /// Remove identities absent from the current snapshot, including after undo or deletion.
    pub fn retain(&mut self, project: &Project) {
        if !self.no_connects.is_empty() {
            let markers: BTreeSet<_> = project.no_connect_appearances().map(|(target, _)| target).collect();
            self.no_connects.retain(|target| markers.contains(target));
        }
        self.net_labels.retain(|id| project.net_labels().iter().any(|label| label.object_id() == *id));
        self.texts.retain(|id| parse_id(id, "text-").is_some_and(|id| project.texts().binary_search_by_key(&id, |text| text.id).is_ok()));
        self.graphics
            .retain(|id| parse_id(id, "graphic-").is_some_and(|id| project.graphics().binary_search_by_key(&id, |graphic| graphic.id).is_ok()));
        self.symbols.retain(|id| parse_id(id, "symbol-").and_then(|id| project.symbol_index(id)).is_some());
        self.wires.retain(|id| parse_id(id, "wire-").is_some_and(|id| project.wires.binary_search_by_key(&id, |wire| wire.ordinal).is_ok()));
        self.buses.retain(|id| parse_id(id, "bus-").is_some_and(|id| project.buses().iter().any(|bus| bus.id == id)));
        self.bus_entries.retain(|id| parse_id(id, "bus-entry-").is_some_and(|id| project.bus_entries().iter().any(|entry| entry.id == id)));
        self.sheets.retain(|id| parse_id(id, "sheet-symbol-").is_some_and(|id| project.sheet_symbols().iter().any(|block| block.id == id)));
        self.hierarchical_labels
            .retain(|id| parse_id(id, "label-").is_some_and(|id| project.hierarchical_labels().iter().any(|label| label.id == id)));
        if !self.sheet_pins.is_empty() {
            let pins: BTreeSet<u64> =
                project.sheet_symbols().iter().flat_map(|block| project.sheet_pins(block).map(|pin| pin.label.id).collect::<Vec<_>>()).collect();
            self.sheet_pins.retain(|id| parse_id(id, "label-").is_some_and(|id| pins.contains(&id)));
        }
    }

    /// Parse as [`Self::parse`] does, with the `symbols` and `wires` lists optional as well: a
    /// missing list is empty. Moves and transforms accept this form, so a caller moving only a
    /// net label need not pass empty symbol and wire lists.
    pub fn parse_partial(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        if object.contains_key("symbols") && object.contains_key("wires") {
            return Self::parse(value);
        }
        let mut object = object.clone();
        for key in ["symbols", "wires"] {
            object.entry(key).or_insert_with(|| Value::Array(Vec::new()));
        }
        Self::parse(&Value::Object(object))
    }

    /// Parse bounded canonical ID lists, rejecting extra fields and duplicate identities.
    /// Optional `net_labels`, `no_connects`, `texts`, `graphics`, `buses`, `bus_entries`,
    /// `sheets`, `hierarchical_labels` and `sheet_pins` lists extend the original symbol/wire
    /// contract.
    /// Identities are checked for form only; [`Self::retain`] drops those absent from a project.
    pub fn parse(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        if object.keys().any(|key| {
            !matches!(
                key.as_str(),
                "symbols"
                    | "wires"
                    | "net_labels"
                    | "no_connects"
                    | "texts"
                    | "graphics"
                    | "buses"
                    | "bus_entries"
                    | "sheets"
                    | "hierarchical_labels"
                    | "sheet_pins"
            )
        }) {
            return None;
        }
        let read = |key: &str, prefix: &str, limit| -> Option<BTreeSet<String>> {
            let array = object.get(key)?.as_array()?;
            if array.len() > limit {
                return None;
            }
            let mut ids = BTreeSet::new();
            for value in array {
                let id = value.as_str()?;
                parse_id(id, prefix)?;
                if !ids.insert(id.to_owned()) {
                    return None;
                }
            }
            Some(ids)
        };
        let mut no_connects = BTreeSet::new();
        if let Some(records) = object.get("no_connects") {
            let records = records.as_array()?;
            if records.len() > crate::no_connect::MAX_MARKERS {
                return None;
            }
            for record in records {
                if !no_connects.insert(crate::no_connect::Attachment::parse(record)?) {
                    return None;
                }
            }
        }
        let optional = |key: &str, prefix: &str, limit| if object.contains_key(key) { read(key, prefix, limit) } else { Some(BTreeSet::new()) };
        Some(Self {
            buses: optional("buses", "bus-", crate::buses::MAX_BUSES)?,
            bus_entries: optional("bus_entries", "bus-entry-", crate::buses::MAX_ENTRIES)?,
            sheets: optional("sheets", "sheet-symbol-", crate::sheets::MAX_SHEETS)?,
            hierarchical_labels: optional("hierarchical_labels", "label-", crate::hierarchy::MAX_LABELS)?,
            sheet_pins: optional("sheet_pins", "label-", MAX_SHEET_PINS)?,
            no_connects,
            symbols: read("symbols", "symbol-", MAX_SYMBOLS)?,
            wires: read("wires", "wire-", MAX_WIRES)?,
            net_labels: if object.contains_key("net_labels") {
                read("net_labels", "net-label-", crate::net_labels::MAX_LABELS)?
            } else {
                BTreeSet::new()
            },
            texts: if object.contains_key("texts") { read("texts", "text-", crate::sheet_text::MAX_TEXTS)? } else { BTreeSet::new() },
            graphics: if object.contains_key("graphics") {
                read("graphics", "graphic-", crate::sheet_graphics::MAX_GRAPHICS)?
            } else {
                BTreeSet::new()
            },
        })
    }

    /// Reject an empty group or any missing identity before constructing an edit.
    pub(crate) fn validate(&self, project: &Project) -> Result<(), CommandError> {
        let mut found = self.clone();
        found.retain(project);
        if self.is_empty() || &found != self {
            Err(CommandError::InvalidParams(
                "selection must contain existing symbols, wires, named-net anchors, no-connect markers, texts, drawings, buses, bus entries, sheet symbols, hierarchical labels or sheet pins"
                    .to_owned(),
            ))
        } else {
            Ok(())
        }
    }

    /// Transform/copy a marker only with its selected pin or incident wire. This prevents
    /// creating detached marks or silently ignoring selected intent during a group action.
    pub(crate) fn validate_marker_owners(&self, project: &Project) -> Result<(), CommandError> {
        for target in &self.no_connects {
            let included = match target {
                crate::no_connect::Attachment::Pin(pin) => project.symbols().iter().any(|symbol| {
                    symbol.component_id() == pin.part
                        && self.symbols.contains(&symbol.id())
                        && symbol.terminals().iter().any(|terminal| terminal.number() == pin.terminal)
                }),
                crate::no_connect::Attachment::WireEnd(end) => end.ordinal().is_some_and(|id| {
                    project.wires().iter().any(|wire| self.wires.contains(&wire.id()) && wire.endpoints().contains(&WireEndpoint::Junction(id)))
                }),
            };
            if !included {
                return Err(CommandError::InvalidParams("Move or copy a no-connect marker with its pin or wire end.".into()));
            }
        }
        Ok(())
    }

    /// Build the same bounded move for a preview or command without changing the source snapshot.
    /// Named anchors retain their identities and attached endpoints. Selected wire routes and
    /// their junctions move once; unselected component pins stay fixed,
    /// with orthogonal end legs connecting them to the moved route. Selected buses and bus
    /// entries translate rigidly: they are no contact, so unselected buses, entries and bus
    /// labels stay where they are. An entry whose wire end would land on a no-connect mark is
    /// refused, as Set Bus Entry refuses it. Selected sheet symbols translate with their pins,
    /// as Move Sheet moves one, so wires attached to those pins follow; a sheet that would leave
    /// the schematic bounds refuses the move. Selected hierarchical labels translate as named-net
    /// anchors do. Selected sheet pins slide along their outline as described in
    /// [`Self::place_sheet_pins`]. Any invalid item rejects all.
    pub fn moved(&self, project: &Project, delta: Point) -> Result<Project, CommandError> {
        self.validate(project)?;
        self.validate_marker_owners(project)?;
        if delta == (Point { x_nm: 0, y_nm: 0 }) {
            return Ok(project.clone());
        }
        let mut next = project.clone();
        for symbol in Arc::make_mut(&mut next.sheet_mut().symbols) {
            if self.symbols.contains(&symbol.id()) {
                symbol.position = translated(symbol.position, delta)?;
            }
        }
        if !self.sheets.is_empty() {
            for block in Arc::make_mut(&mut next.sheet_mut().subsheets) {
                if self.sheets.contains(&format!("sheet-symbol-{}", block.id)) {
                    block.at = translated(block.at, delta)?;
                }
            }
            next.validate_hierarchy().map_err(CommandError::InvalidParams)?;
        }
        if !self.hierarchical_labels.is_empty() {
            let ids = self.hierarchical_label_ids();
            for label in Arc::make_mut(&mut next.sheet_mut().labels) {
                if ids.contains(&label.id) {
                    label.at = translated(label.at, delta)?;
                }
            }
            next.validate_hierarchy().map_err(CommandError::InvalidParams)?;
        }
        let target = |block: &crate::hierarchy::SheetSymbol, from| Ok(project.shifted_sheet_pin_target(block, from, translated(from, delta)?));
        self.place_sheet_pins(project, &mut next, target, "Moving")?;
        for label in Arc::make_mut(&mut next.sheet_mut().net_labels) {
            if self.net_labels.contains(&label.object_id()) {
                label.at = translated(label.at, delta)?;
            }
        }
        for text in Arc::make_mut(&mut next.sheet_mut().texts) {
            if self.texts.contains(&text.object_id()) {
                text.at = translated(text.at, delta)?;
                text.validate().map_err(CommandError::InvalidParams)?;
            }
        }
        for graphic in Arc::make_mut(&mut next.sheet_mut().graphics) {
            if self.graphics.contains(&graphic.object_id()) {
                graphic.shape = graphic.shape.mapped(|point| translated(point, delta))?;
                graphic.validate().map_err(CommandError::InvalidParams)?;
            }
        }
        self.map_buses(&mut next, |point| translated(point, delta), |direction| direction)?;
        next.sheet_mut().connectivity = Arc::default();
        let junctions = self.route_junctions(project);
        for (id, point) in Arc::make_mut(&mut next.sheet_mut().junctions) {
            if junctions.contains(id) {
                *point = translated(*point, delta)?;
            }
        }
        self.check_entry_attachments(project, &next)?;
        for (index, wire) in project.wires().iter().enumerate() {
            if !self.wires.contains(&wire.id()) {
                continue;
            }
            let path = project.wire_path(wire).into_iter().map(|point| translated(point, delta)).collect::<Result<Vec<_>, _>>()?;
            let [Some(from), Some(to)] = wire.endpoints().map(|end| next.endpoint_position(end)) else {
                return Err(CommandError::NotFound("wire endpoint does not exist".to_owned()));
            };
            let path = crate::schematic::orthogonal_path(std::iter::once(from).chain(path).chain(std::iter::once(to)), true);
            if path.len() < 2 || path.len() > crate::wire::MAX_BENDS + 2 {
                return Err(CommandError::InvalidParams("moved wire route exceeds its bounds".to_owned()));
            }
            Arc::make_mut(&mut next.sheet_mut().wires)[index].bends = Some(path[1..path.len() - 1].to_vec());
        }
        Ok(next)
    }

    /// Preview or commit one bounded translation with the chosen attachment behavior.
    /// Disconnected moves cut contacts at the selection boundary before translating, keeping
    /// unselected routes fixed and contacts within the selection intact. Connected grabs retain
    /// the existing stretching behavior. Zero displacement never detaches or allocates IDs.
    /// Validation, attachment checks and optional healing finish before a candidate is returned;
    /// a candidate whose unselected wires would follow their pins over another net's label is refused.
    /// A selected wire connects to the unconnected pins it comes to lie on, when `healing` connects
    /// landing pins.
    /// A followed wire keeps the fixed labels and power pins it passed through, and a connected
    /// grab that would pull a selected label off a wire left behind is refused.
    /// Moved sheet pins, of selected sheet symbols or selected on their own, that would land on
    /// other established nets are refused unless the landing accepts joined nets, as Move Sheet
    /// and Move Sheet Pin refuse them. Healing joins moved hierarchical labels and sheet pins to
    /// the wire ends and wires they land on, as it joins moved symbol pins, so a group moved
    /// back onto the free ends a disconnecting move left reconnects them.
    /// This disposable geometric candidate retains source identity records; publication through
    /// the shared session command reconciles net identities and numbers as one transaction.
    pub fn transformed(
        &self,
        project: &Project,
        delta: Point,
        disconnect: bool,
        revision: u64,
        healing: impl Into<crate::wire::Healing>,
    ) -> Result<Project, CommandError> {
        self.validate(project)?;
        self.validate_marker_owners(project)?;
        if delta == (Point { x_nm: 0, y_nm: 0 }) {
            return Ok(project.clone());
        }
        let base = if disconnect { project.detached_selection(self, &self.resting_sheet_pins(project, delta), revision)? } else { project.clone() };
        let moved = self.moved(&base, delta)?;
        // Labels that only touch the moved pins come along, before wires settle around fixed ones.
        let moved = if disconnect { moved } else { moved.carried_labels(&base)? }.kept_anchor_routes(&base)?;
        if !disconnect {
            self.check_selected_label_contacts(&base, &moved, "Grabbing")?;
        }
        let healing = healing.into();
        let moved =
            if disconnect { moved } else { moved.kept_label_contacts(&base, revision, healing.auto_heal)?.led_around_own_pins(&base, &self.wires) };
        let next = moved.healed_selection(&base, revision, healing, &self.wires)?;
        if !disconnect {
            self.check_labels_on_pins(&base, &next, "Grabbing")?;
        }
        next.check_followed_wires(project, &self.wires, healing.landing)?;
        if !self.sheets.is_empty() || !self.sheet_pins.is_empty() {
            next.review_sheet_pins(project, healing.landing)?;
        }
        if !disconnect {
            let selected = self.net_labels.union(&self.hierarchical_labels).cloned().collect();
            next.review_carried_labels(&base, &selected, healing.landing)?;
        }
        Ok(next)
    }

    /// Loose selected sheet pins that a move by `delta` leaves where they are, by child label ID, because the
    /// outline point nearest their translated position is the one they already hold
    /// ([`Project::shifted_sheet_pin_target`]). A pin whose image or target is invalid is left out; placing
    /// it reports the error.
    fn resting_sheet_pins(&self, project: &Project, delta: Point) -> BTreeSet<u64> {
        let loose = self.loose_sheet_pins(project);
        let mut resting = BTreeSet::new();
        if !loose.is_empty() {
            for block in project.sheet_symbols() {
                let pins = project.sheet_pins(block).filter(|pin| loose.contains(&pin.label.id));
                let target = |from| translated(from, delta).ok().and_then(|to| project.shifted_sheet_pin_target(block, from, to));
                let rests = pins.filter(|pin| target(pin.at) == Some(pin.at));
                resting.extend(rests.map(|pin| pin.label.id));
            }
        }
        resting
    }

    /// The selected hierarchical labels on the active sheet: endpoint, name and anchor.
    fn selected_ports<'a>(&self, project: &'a Project) -> impl Iterator<Item = (WireEndpoint, &'a str, Point)> {
        let ids = self.hierarchical_label_ids();
        project
            .hierarchical_labels()
            .iter()
            .filter(move |label| ids.contains(&label.id))
            .map(|label| (WireEndpoint::Label(label.id), label.name.as_str(), label.at))
    }

    /// Move each loose selected sheet pin (one whose sheet symbol is not selected) to the point
    /// `target` gives for its sheet symbol and position: the point on the outline nearest its
    /// image under the translation ([`Project::shifted_sheet_pin_target`]), rotation or
    /// reflection ([`Project::sheet_pin_target`]) of the group. It slides along its edge, or jumps
    /// to another edge when that edge is nearer, and never lands on a corner. A pin moved straight away from its sheet
    /// therefore stays where it is. Attached wires keep the pin's endpoint and follow it. As in
    /// Move Sheet Pin, the pin becomes an explicit parent pin, and a sheet symbol whose size the
    /// moved pins would change keeps its old size so no other pin moves. Two pins of one symbol
    /// landing on one point refuse the edit; `verb` (such as "Moving") starts that refusal. A
    /// failing or empty `target` refuses it too. `project` is the source of the pins; only `next` changes.
    fn place_sheet_pins(
        &self,
        project: &Project,
        next: &mut Project,
        target: impl Fn(&crate::hierarchy::SheetSymbol, Point) -> Result<Option<Point>, CommandError>,
        verb: &str,
    ) -> Result<(), CommandError> {
        let loose = self.loose_sheet_pins(project);
        if loose.is_empty() {
            return Ok(());
        }
        for (index, block) in project.sheet_symbols().iter().enumerate() {
            let size = project.sheet_symbol_size(block);
            let mut layouts = Vec::new();
            let mut occupied = BTreeSet::new();
            for pin in project.sheet_pins(block) {
                let mut at = pin.at;
                if loose.contains(&pin.label.id) {
                    let target = target(block, pin.at)?.ok_or_else(|| {
                        CommandError::InvalidParams("a sheet pin must sit on the sheet symbol outline, away from its corners".into())
                    })?;
                    if target != pin.at {
                        let layout = crate::hierarchy::ParentPin::from_border(block.at, size, target)
                            .ok_or_else(|| CommandError::InvalidParams("a sheet pin must sit on the sheet symbol outline".into()))?;
                        layouts.push((pin.label.id, layout));
                        at = target;
                    }
                }
                if !occupied.insert((at.x_nm, at.y_nm)) {
                    return Err(CommandError::InvalidParams(format!(
                        "{verb} would put sheet pin {} on another pin of the same sheet symbol.",
                        pin.label.name
                    )));
                }
            }
            if layouts.is_empty() {
                continue;
            }
            let child = next
                .sheets
                .iter()
                .position(|sheet| sheet.sheet_id == block.child)
                .ok_or_else(|| CommandError::NotFound("missing child sheet".into()))?;
            let labels = Arc::make_mut(&mut Arc::make_mut(&mut next.sheets)[child].labels);
            for (id, layout) in layouts {
                if let Some(record) = labels.iter_mut().find(|label| label.id == id) {
                    record.parent_pin = Some(layout);
                }
            }
            // If a moved pin was what grew a box without a large enough authored size, keep that
            // size so no other pin moves, as Move Sheet Pin does.
            let shrunk = next.subsheets.get(index).is_some_and(|moved| next.sheet_symbol_size(moved) != size);
            // The pins' contacts on this sheet changed: `sheet_mut` drops the cached connectivity.
            let sheet = next.sheet_mut();
            if shrunk && let Some(moved) = Arc::make_mut(&mut sheet.subsheets).get_mut(index) {
                moved.size = Some(size);
            }
            next.named_graph = Arc::default();
        }
        next.validate_hierarchy().map_err(CommandError::InvalidParams)
    }

    /// Refuse an edit from `before` to its finished, healed result `after` that takes a selected
    /// net label or hierarchical label off a pin it sat on and leaves the two on different nets.
    /// A net label contacts component pins and sheet pins, a hierarchical label only component
    /// pins, and a bus label none. The nets of `after` decide, so a pin that wires still join to
    /// the label is fine, and a pin that also moved, but not with the label, is not exempt.
    /// `verb` (such as "Grabbing") starts the refusal.
    fn check_labels_on_pins(&self, before: &Project, after: &Project, verb: &str) -> Result<(), CommandError> {
        let labels = before.net_labels().iter().filter(|label| label.style.contact() && self.net_labels.contains(&label.object_id()));
        let labels = labels.map(|label| (WireEndpoint::NetLabel(label.id), label.name.as_str(), label.at));
        let labels: Vec<_> = labels.chain(self.selected_ports(before)).collect();
        if labels.is_empty() {
            return Ok(());
        }
        let anchors: BTreeSet<_> = labels.iter().map(|(_, _, at)| (at.x_nm, at.y_nm)).collect();
        let terminals = before.symbols().iter().flat_map(|symbol| symbol.terminals().into_iter().map(WireEndpoint::Terminal).zip(symbol.pins()));
        let sheet_pins = before.sheet_symbols().iter().flat_map(|block| before.sheet_pins(block));
        let pins: Vec<_> = terminals
            .chain(sheet_pins.map(|pin| (WireEndpoint::SheetPin(pin.label.id), pin.at)))
            .filter(|(_, at)| anchors.contains(&(at.x_nm, at.y_nm)))
            .collect();
        for (end, name, at) in labels {
            let to = after.endpoint_position(end);
            for &(pin, _) in pins.iter().filter(|(_, from)| *from == at) {
                let sheet_pin = matches!(pin, WireEndpoint::SheetPin(_));
                // Still at one point, the two keep their contact without a look at the nets.
                if sheet_pin && matches!(end, WireEndpoint::Label(_)) || after.endpoint_position(pin) == to {
                    continue;
                }
                let nets = after.connectivity();
                let net = nets.net_index_for_endpoint(end);
                if net.is_none() || nets.net_index_for_endpoint(pin) != net {
                    let (kind, owner) = if sheet_pin { ("a sheet pin", "its sheet symbol") } else { ("an unselected pin", "the symbol") };
                    return Err(CommandError::InvalidParams(format!("{verb} would disconnect label {name} from {kind}. Select {owner} too.")));
                }
            }
        }
        Ok(())
    }

    /// Refuse an edit that would pull a selected net label or hierarchical label off a wire it sat
    /// on partway along in `before`, when that wire is not selected. Only the
    /// wire's end legs follow the edit, so the label would silently leave the net; selecting the
    /// wire too, or a disconnecting move, is the deliberate way to do that. A wire that ends on
    /// the label, or that other wires join to it, stays on its net. A wire that `after` split at a contact is followed into the
    /// parts `before` did not have. `verb` (such as "Grabbing") starts the refusal.
    fn check_selected_label_contacts(&self, before: &Project, after: &Project, verb: &str) -> Result<(), CommandError> {
        let known: BTreeSet<_> = before.wires().iter().map(|wire| wire.ordinal()).collect();
        let labels = before.net_labels().iter().filter(|label| label.style.contact() && self.net_labels.contains(&label.object_id()));
        let labels = labels.map(|label| (WireEndpoint::NetLabel(label.id), label.name.as_str(), label.at));
        for (end, name, from) in labels.chain(self.selected_ports(before)) {
            let Some(at) = after.endpoint_position(end) else { continue };
            let mut joined = None;
            for old in before.wires().iter().filter(|wire| !self.wires.contains(&wire.id())) {
                if !crate::wire::path_contains_point(&before.wire_path(old), from) {
                    continue;
                }
                let joined = joined.get_or_insert_with(|| joined_by_wires(before, end));
                if old.endpoints().iter().any(|end| joined.contains(end)) {
                    continue;
                }
                let kept = after.wires().iter().any(|new| {
                    (new.ordinal() == old.ordinal() || !known.contains(&new.ordinal())) && crate::wire::path_contains_point(&after.wire_path(new), at)
                });
                if !kept {
                    return Err(CommandError::InvalidParams(format!(
                        "{verb} would pull label {name} off an unselected wire and disconnect it. Select the wire too."
                    )));
                }
            }
        }
        Ok(())
    }

    /// Map every selected bus point and entry in a candidate, keeping identities. Entries take
    /// `turn` for their direction, so a reflection keeps each wire end the image of the old one.
    /// The results are checked as individual bus edits check them; the no-connect check waits for
    /// [`Self::check_entry_attachments`] once every selected object is in place. Unselected buses
    /// and entries stay.
    fn map_buses(
        &self,
        next: &mut Project,
        map: impl Fn(Point) -> Result<Point, CommandError>,
        turn: impl Fn(crate::buses::Direction) -> crate::buses::Direction,
    ) -> Result<(), CommandError> {
        if !self.buses.is_empty() {
            for bus in Arc::make_mut(&mut next.sheet_mut().buses).iter_mut().filter(|bus| self.buses.contains(&bus.object_id())) {
                bus.points = bus.points.iter().map(|&point| map(point)).collect::<Result<_, _>>()?;
                bus.validate().map_err(CommandError::InvalidParams)?;
            }
        }
        if !self.bus_entries.is_empty() {
            for entry in Arc::make_mut(&mut next.sheet_mut().bus_entries).iter_mut().filter(|entry| self.bus_entries.contains(&entry.object_id())) {
                entry.at = map(entry.at)?;
                entry.direction = turn(entry.direction);
                entry.validate().map_err(CommandError::InvalidParams)?;
            }
        }
        Ok(())
    }

    /// Refuse a candidate in which a selected entry's wire end lands on a no-connect mark, as Set
    /// Bus Entry does. Call it after selected symbols and wire ends reach their final positions,
    /// so a mark that moves with the group is checked where it ends up, not where it started.
    /// Only a conflict the edit introduces is refused: a mark that already sat on the same entry's
    /// wire end in `before` (a saved sheet may hold one) may stay there through the edit. A moved
    /// entry is still refused when it lands on a mark appearance that sat at that point before the
    /// edit, as another drawing of the same marked pin may: that mark did not travel with it.
    /// Appearances are told apart by the symbol that draws them, not by the shared target alone.
    fn check_entry_attachments(&self, before: &Project, next: &Project) -> Result<(), CommandError> {
        if self.bus_entries.is_empty() {
            return Ok(());
        }
        // Each mark appearance at `at`, keyed by its target and the symbol drawing it, taken from
        // that symbol's own marked pins: placed units of one terminal share the target, and two
        // units may draw marked pins at one point.
        let marks_at = |project: &Project, at: Point| -> MarkAppearances {
            let pins = project.symbols().iter().flat_map(|symbol| {
                symbol.terminals().into_iter().zip(symbol.pins()).filter(move |&(pin, point)| point == at && project.has_no_connect(pin)).map(
                    move |(pin, _)| {
                        let target = crate::no_connect::Target { part: symbol.component_id(), terminal: pin.number().into() };
                        (crate::no_connect::Attachment::Pin(target), Some(symbol.ordinal))
                    },
                )
            });
            let ends = project
                .no_connect_appearances()
                .filter(|(target, mark)| *mark == at && matches!(target, crate::no_connect::Attachment::WireEnd(_)))
                .map(|(target, _)| (target, None));
            pins.chain(ends).collect()
        };
        let earlier: std::collections::BTreeMap<String, (Point, MarkAppearances)> = before
            .bus_entries()
            .iter()
            .filter(|entry| self.bus_entries.contains(&entry.object_id()))
            .map(|entry| (entry.object_id(), (entry.wire_end(), marks_at(before, entry.wire_end()))))
            .collect();
        let policy = next.wire_attachment_policy();
        next.bus_entries().iter().filter(|entry| self.bus_entries.contains(&entry.object_id())).try_for_each(|entry| {
            let end = entry.wire_end();
            if policy.check(end).is_ok() {
                return Ok(());
            }
            let carried = earlier.get(&entry.object_id()).is_some_and(|(was, marks)| {
                // A mark that stood at the landing point before the edit did not move with the entry.
                let (stood, now) = (marks_at(before, end), marks_at(next, end));
                let stationary = *was != end && now.iter().any(|mark| stood.contains(mark));
                !stationary && now.iter().all(|mark| marks.contains(mark))
            });
            if carried { Ok(()) } else { Err(CommandError::InvalidParams(crate::no_connect::WIRE_BLOCKED.into())) }
        })
    }

    /// Free points and shared junctions owned by the selected wire routes.
    fn route_junctions(&self, project: &Project) -> BTreeSet<u64> {
        project
            .wires()
            .iter()
            .filter(|wire| self.wires.contains(&wire.id()))
            .flat_map(|wire| wire.endpoints())
            .filter_map(|end| match end {
                WireEndpoint::Junction(id) => Some(id),
                _ => None,
            })
            .collect()
    }

    /// Twice the group's center along the mirrored coordinate, rounded to a whole grid step with
    /// ties to an even step. The center spans the group's [`Self::pivot_points`]: symbol
    /// origins, named-net anchors, selected wire vertices, hierarchical labels and loose sheet
    /// pins among them, so one symbol keeps its origin as Mirror Symbol does. Doubling keeps an
    /// odd span exact. A reflected group's doubled center lies as far past the pivot as the
    /// original lay before it, so a tie on one side is a tie on the other and both round to the
    /// same even step: a repeated mirror reuses the pivot even for half-grid positions. A lone
    /// note mirrors about its exact anchor, so the lettering flips sides and the anchor stays
    /// put, and a lone drawing mirrors about its exact center, so it flips in place even off the
    /// grid.
    fn doubled_pivot(&self, project: &Project, axis: MirrorAxis) -> Result<i64, CommandError> {
        let coordinate = |point: Point| match axis {
            MirrorAxis::Horizontal => point.x_nm,
            MirrorAxis::Vertical => point.y_nm,
        };
        if let Some(id) = self.single_text() {
            let text =
                project.texts().iter().find(|text| text.id == id).ok_or_else(|| CommandError::InvalidParams("missing selected text".to_owned()))?;
            return coordinate(text.at)
                .checked_mul(2)
                .ok_or_else(|| CommandError::InvalidParams("mirror exceeds schematic coordinate bounds".to_owned()));
        }
        let sum = Self::doubled_span(&self.pivot_points(project), coordinate)?;
        if self.single_graphic().is_some() {
            return Ok(sum);
        }
        repose::round_doubled(sum)
    }

    /// Reflect the group across one screen axis about its grid-snapped center
    /// ([`Self::doubled_pivot`]), so grid points stay on the grid and the same mirror twice
    /// restores it. That does not hold for a group with a loose sheet pin that landed elsewhere
    /// than its reflected position, off its outline or snapped to the grid: the pin does not
    /// return, and the pivot of the second mirror can differ. A selected wire with an end that
    /// stays put can move the second pivot too, since its route is part of the group's box and
    /// changes as the other end moves. Symbols compose the reflection with their pose as Mirror Symbol does,
    /// named-net anchors flip their text direction, hierarchical labels flip their facing
    /// across the axis, loose sheet pins land on the outline grid point nearest their reflected
    /// position, and buses and entries reflect rigidly; wires and refusals follow
    /// [`Self::reposed`]. Sheet symbols have no mirrored form, so a selection holding one is
    /// refused.
    pub fn mirrored(&self, project: &Project, axis: MirrorAxis, revision: u64, landing: crate::wire::Landing) -> Result<Project, CommandError> {
        self.validate(project)?;
        if !self.sheets.is_empty() {
            return Err(CommandError::InvalidParams("Sheet symbols cannot be mirrored. Deselect them and mirror the rest.".into()));
        }
        self.validate_marker_owners(project)?;
        let doubled = self.doubled_pivot(project, axis)?;
        self.reposed(project, repose::Repose::Mirror { axis, doubled }, revision, landing)
    }

    /// Refuse a rotate or mirror that removes an unselected naming pin's direct contact with a
    /// selected wire; `verb` (such as "Mirroring") starts the refusal.
    fn check_stationary_power_contacts(&self, before: &Project, after: &Project, verb: &str) -> Result<(), CommandError> {
        if self.wires.is_empty() {
            return Ok(());
        }
        let pins: Vec<_> = before
            .power_terminals()
            .filter(|(end, _, _)| matches!(end, WireEndpoint::Terminal(pin) if !self.symbols.contains(&crate::schematic::symbol_id(pin.symbol))))
            .collect();
        if pins.is_empty() {
            return Ok(());
        }
        for wire in before.wires().iter().filter(|wire| self.wires.contains(&wire.id())) {
            let old_path = before.wire_path(wire);
            let new_path =
                after.wires().binary_search_by_key(&wire.ordinal(), |wire| wire.ordinal()).ok().map(|index| after.wire_path(&after.wires()[index]));
            for (_, name, at) in &pins {
                if crate::wire::path_contains_point(&old_path, *at)
                    && new_path.as_ref().is_none_or(|path| !crate::wire::path_contains_point(path, *at))
                {
                    return Err(CommandError::InvalidParams(format!(
                        "{verb} would disconnect a selected wire from an unselected {name} power pin. Select the power symbol too."
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Every endpoint that wires join to `end` by their explicit ends, directly or through other
/// endpoints, with `end` itself. Contact at a shared point without a wire does not count, so
/// these are the endpoints that stay connected when `end` moves and its wires stretch.
fn joined_by_wires(project: &Project, end: WireEndpoint) -> BTreeSet<WireEndpoint> {
    let mut beside = std::collections::BTreeMap::<WireEndpoint, Vec<WireEndpoint>>::new();
    for [a, b] in project.wires().iter().map(|wire| wire.endpoints()) {
        beside.entry(a).or_default().push(b);
        beside.entry(b).or_default().push(a);
    }
    let (mut joined, mut next) = (BTreeSet::from([end]), vec![end]);
    while let Some(end) = next.pop() {
        next.extend(beside.get(&end).into_iter().flatten().copied().filter(|other| joined.insert(*other)));
    }
    joined
}

/// Translate with checked arithmetic and the same coordinate bounds as individual edits.
fn translated(point: Point, delta: Point) -> Result<Point, CommandError> {
    let next = point.x_nm.checked_add(delta.x_nm).zip(point.y_nm.checked_add(delta.y_nm)).map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    next.filter(crate::wire::valid_point).ok_or_else(|| CommandError::InvalidParams("move exceeds schematic coordinate bounds".to_owned()))
}

/// Reflect through a doubled pivot with checked arithmetic and the individual-edit bounds.
fn reflected(point: Point, axis: MirrorAxis, doubled: i64) -> Result<Point, CommandError> {
    let next = match axis {
        MirrorAxis::Horizontal => doubled.checked_sub(point.x_nm).map(|x_nm| Point { x_nm, ..point }),
        MirrorAxis::Vertical => doubled.checked_sub(point.y_nm).map(|y_nm| Point { y_nm, ..point }),
    };
    next.filter(crate::wire::valid_point).ok_or_else(|| CommandError::InvalidParams("mirror exceeds schematic coordinate bounds".to_owned()))
}

/// Whether a group candidate changed any authored schematic geometry, including hierarchical
/// labels and the parent pins recorded on child sheet labels.
fn group_changed(project: &Project, next: &Project) -> bool {
    next.symbols != project.symbols
        || next.wires != project.wires
        || next.junctions != project.junctions
        || next.net_labels != project.net_labels
        || next.texts != project.texts
        || next.graphics != project.graphics
        || next.buses != project.buses
        || next.bus_entries != project.bus_entries
        || next.subsheets != project.subsheets
        || next.labels != project.labels
        // A moved sheet pin changes its child sheet's label record.
        || (!Arc::ptr_eq(&next.sheets, &project.sheets) && next.sheets.iter().zip(project.sheets.iter()).any(|(a, b)| a.labels != b.labels))
}

impl Session {
    /// Validate and publish one group translation. `disconnect` cuts only contacts outside
    /// the selection; its default false preserves connected grabs for existing command clients.
    pub(crate) fn move_items(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let items = Selection::parse_partial(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid selection".to_owned()))?;
        let project = self.open_project()?;
        let delta = Point { x_nm: params["dx_nm"].as_i64().unwrap_or_default(), y_nm: params["dy_nm"].as_i64().unwrap_or_default() };
        let next = items.transformed(
            project,
            delta,
            params["disconnect"].as_bool().unwrap_or(false),
            self.revision(),
            crate::wire::Healing::from_params(params),
        )?;
        if group_changed(project, &next) {
            self.change(next)?;
        }
        Ok(())
    }

    /// Validate and publish one group reflection. A group that maps onto itself, such as a
    /// lone straight wire across its own axis, publishes nothing.
    pub(crate) fn mirror_items(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let items = Selection::parse_partial(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid selection".to_owned()))?;
        let axis = params["axis"]
            .as_str()
            .and_then(MirrorAxis::parse)
            .ok_or_else(|| CommandError::InvalidParams("mirror axis must be horizontal or vertical".into()))?;
        let project = self.open_project()?;
        let next = items.mirrored(project, axis, self.revision(), crate::wire::Landing::from_params(params))?;
        if group_changed(project, &next) {
            self.change(next)?;
        }
        Ok(())
    }

    /// End every wire still in `next` at the former pins of the symbols `deleted` matches. `next`
    /// is a candidate of the open project from which the wires to remove are already gone. Object
    /// IDs are reserved only when such a wire exists, so other deletes work, and store what they
    /// did before, in a project that has used up its IDs; otherwise running out fails without a
    /// usable `next`.
    pub(crate) fn free_wire_ends(&self, next: &mut Project, deleted: impl Fn(u64) -> bool) -> Result<(), CommandError> {
        let project = self.open_project()?;
        let freed = |end: &WireEndpoint| matches!(end, WireEndpoint::Terminal(pin) if deleted(pin.symbol));
        if !next.wires().iter().any(|wire| wire.endpoints().iter().any(freed)) {
            return Ok(());
        }
        let mut cursor = self.next_object_id()?;
        crate::clipboard::detach_wire_ends(project, next, &BTreeSet::new(), &mut cursor, freed)?;
        next.numeric_id_high_water = Some(next.allocation_high_water().max(cursor - 1));
        Ok(())
    }

    /// Remove a validated group of components, wires, named anchors, buses and bus entries,
    /// incident wires, orphan junctions and unused live components together. With `keep_wires`, unselected
    /// wires attached to a deleted symbol stay and end at the former pin as a free endpoint;
    /// wires attached to a deleted named anchor are still removed. Selected sheet symbols are
    /// removed as Remove Sheet Symbol removes one: wires attached to their pins go with them,
    /// whatever `keep_wires` says, and each child sheet stays in the project as a root sheet.
    /// Selected hierarchical labels are removed as Delete Hierarchical Label removes one, with
    /// their pins on the parent sheet symbol and the wires on either. Sheet pins whose sheet
    /// symbol stays are kept: a pin goes with its child label, so a group of only such pins is
    /// refused. Accepted footprints
    /// remain pending removal when a board baseline is enabled. A failure leaves
    /// every item and history entry unchanged.
    pub(crate) fn delete_items(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let items = Selection::parse(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid selection".to_owned()))?;
        let project = self.open_project()?;
        items.validate(project)?;
        // A sheet pin is its child sheet's label: it goes with that label or with its sheet
        // symbol, never on its own, so a loose pin stays. A group of nothing else is refused.
        let loose_pins = items.loose_sheet_pins(project);
        if loose_pins.len() == items.len() {
            return Err(CommandError::InvalidParams(
                "Sheet pins are removed with their hierarchical label. Delete the label on the child sheet.".into(),
            ));
        }
        let labels = items.hierarchical_label_ids();
        let mut next = project.clone();
        for target in &items.no_connects {
            next.remove_no_connect_attachment(target);
        }
        let deleted: BTreeSet<_> = project.symbols().iter().filter(|s| items.symbols.contains(&s.id())).map(|s| s.ordinal).collect();
        let sheet_pins = items.sheet_pin_labels(project);
        Arc::make_mut(&mut next.sheet_mut().wires).retain(|wire| {
            !items.wires.contains(&wire.id())
                && wire.endpoints().iter().all(|end| match end {
                    WireEndpoint::NetLabel(id) => !items.net_labels.contains(&format!("net-label-{id}")),
                    WireEndpoint::SheetPin(id) => !sheet_pins.contains(id),
                    WireEndpoint::Label(id) => !labels.contains(id),
                    _ => true,
                })
        });
        if params["keep_wires"].as_bool().unwrap_or(false) {
            self.free_wire_ends(&mut next, |symbol| deleted.contains(&symbol))?;
        }
        Arc::make_mut(&mut next.sheet_mut().symbols).retain(|s| !deleted.contains(&s.ordinal));
        Arc::make_mut(&mut next.sheet_mut().net_labels).retain(|label| !items.net_labels.contains(&label.object_id()));
        Arc::make_mut(&mut next.sheet_mut().texts).retain(|text| !items.texts.contains(&text.object_id()));
        Arc::make_mut(&mut next.sheet_mut().graphics).retain(|graphic| !items.graphics.contains(&graphic.object_id()));
        if !items.buses.is_empty() {
            Arc::make_mut(&mut next.sheet_mut().buses).retain(|bus| !items.buses.contains(&bus.object_id()));
        }
        if !items.bus_entries.is_empty() {
            Arc::make_mut(&mut next.sheet_mut().bus_entries).retain(|entry| !items.bus_entries.contains(&entry.object_id()));
        }
        if !items.sheets.is_empty() {
            Arc::make_mut(&mut next.sheet_mut().subsheets).retain(|block| !items.sheets.contains(&format!("sheet-symbol-{}", block.id)));
        }
        if !labels.is_empty() {
            next.remove_hierarchical_labels(&labels);
        }
        Arc::make_mut(&mut next.sheet_mut().wires).retain(|wire| wire.terminals().iter().all(|pin| !deleted.contains(&pin.symbol)));
        Arc::make_mut(&mut next.units).retain(|_, symbol| !deleted.contains(symbol));
        let used: BTreeSet<_> = next.all_symbols().map(|s| s.component).collect();
        let removed: BTreeSet<_> =
            project.symbols().iter().filter(|s| deleted.contains(&s.ordinal) && !used.contains(&s.component)).map(|s| s.component).collect();
        next.retire_components(removed)?;
        next.prune_junctions();
        next.sheet_mut().connectivity = Arc::default();
        self.change(next)?;
        Ok(())
    }
}

mod repose;

#[cfg(test)]
mod tests;
