//! Native part presentation captures immutable engine selections; validation stays in the engine.
use super::*;
use pcbcraft_engine::{
    library::{
        parts::ManufacturerPart,
        sources::{Catalog, Kind, ResolvedPart},
    },
    part_instances::Selection,
};

/// Rows keep their symbol preview, optional central part record and optional orderable
/// manufacturer part under separate immutable identities.
#[derive(Clone, Debug)]
pub(super) struct Entry(pub(super) Arc<SymbolDefinition>, pub(super) Option<Arc<ResolvedPart>>, String, pub(super) Option<Arc<ManufacturerPart>>);
impl Entry {
    /// A symbol-only row retains existing placement defaults and key semantics.
    pub(super) fn symbol(symbol: Arc<SymbolDefinition>) -> Self {
        let value = symbol.default_value().to_owned();
        Self(symbol, None, value, None)
    }
    /// A native part row derives its visible Value only from explicit primary requirements.
    fn part(part: Arc<ResolvedPart>) -> Option<Self> {
        let symbol = part.symbol.clone()?;
        let selection = initial(part.clone());
        let value = selection.display_primary_value().unwrap_or_else(|| symbol.default_value().to_owned());
        Some(Self(symbol, Some(part), value, None))
    }
    /// An orderable row binds one manufacturer part. Its Value is the MPN's primary specification,
    /// else the generic part's value, as when the Manufacturer part dropdown picks it.
    fn orderable(generic: &Self, manufacturer: Arc<ManufacturerPart>) -> Self {
        let mut entry = Self(generic.0.clone(), generic.1.clone(), generic.2.clone(), Some(manufacturer));
        if let Some(value) = entry.selection().and_then(|selection| selection.display_primary_value()) {
            entry.2 = value;
        }
        entry
    }
    /// The native part identity stays distinct from its reusable symbol's identity; an orderable
    /// row is keyed by its manufacturer record.
    pub(super) fn key(&self) -> Key {
        match (&self.3, &self.1) {
            (Some(m), _) => Key::Manufacturer(m.library.clone(), m.id.clone(), m.revision),
            (None, Some(part)) => Key::Part(part.definition.library.clone(), part.definition.id.clone(), part.definition.revision),
            (None, None) => Key::Symbol(self.0.library.clone(), self.0.id.clone(), self.0.revision()),
        }
    }
    /// Show the part's name when present; a backing symbol does not become a second catalog identity.
    pub(super) fn name(&self) -> &str {
        self.1.as_ref().map_or(self.0.name.as_str(), |part| part.definition.name.as_str())
    }
    /// The row's visible title: the MPN of an orderable row, else the part name.
    pub(super) fn label(&self) -> &str {
        self.3.as_ref().map_or(self.name(), |m| m.mpn.as_str())
    }
    /// The bound manufacturer part number, empty for a generic or symbol-only row.
    pub(super) fn mpn(&self) -> &str {
        self.3.as_ref().map_or("", |m| m.mpn.as_str())
    }
    /// The bound manufacturer name, empty for a generic or symbol-only row.
    pub(super) fn manufacturer(&self) -> &str {
        self.3.as_ref().map_or("", |m| m.manufacturer.as_str())
    }
    /// The manufacturer part's package name, else the only package of a generic part, else empty.
    pub(super) fn package(&self) -> &str {
        let Some(part) = &self.1 else {
            return "";
        };
        let packages = &part.definition.packages;
        let id = self.3.as_ref().map(|m| &m.package).or_else(|| (packages.len() == 1).then(|| packages.keys().next()).flatten());
        id.and_then(|id| packages.get(id)).map_or("", |package| package.name.as_str())
    }
    /// The manufacturer record's name when it says more than the MPN, else the generic part's
    /// description, else the part name.
    pub(super) fn description(&self) -> &str {
        if let Some(m) = self.3.as_ref().filter(|m| m.name != m.mpn) {
            return &m.name;
        }
        self.1.as_ref().and_then(|part| part.definition.description.as_deref()).unwrap_or(self.name())
    }
    /// The part's category name; symbol-only and uncategorized parts have none.
    pub(super) fn category(&self) -> Option<&str> {
        self.1.as_ref().and_then(|part| part.category.as_ref()).map(|category| category.name.as_str())
    }
    /// The selection this row starts with: generic, or bound to its MPN and that MPN's package
    /// exactly as the Manufacturer part dropdown sets them.
    pub(super) fn selection(&self) -> Option<Selection> {
        let mut selection = initial(self.1.clone()?);
        if let Some(m) = &self.3 {
            selection.package = Some(m.package.clone());
            selection.manufacturer = Some(m.clone());
            selection.manufacturer_primary_default();
        }
        Some(selection)
    }
    /// Preserve the canonical primary default captured with the immutable catalog row.
    pub(super) fn default_value(&self) -> &str {
        &self.2
    }
    /// Scope by the selected record's library, including cross-library symbol dependencies.
    pub(super) fn in_collection(&self, collection: &Collection) -> bool {
        match collection {
            Collection::All => true,
            Collection::Library(id) => id == self.library(),
        }
    }
    /// The library that owns the row's part record, else its symbol.
    pub(super) fn library(&self) -> &str {
        self.1.as_ref().map_or(&self.0.library, |part| &part.definition.library)
    }
}
/// A native selection starts generic and may remain without a physical package during schematic work.
fn initial(part: Arc<ResolvedPart>) -> Selection {
    let package = (part.definition.packages.len() == 1).then(|| part.definition.packages.keys().next().cloned()).flatten();
    Selection { resolved: part, package, manufacturer: None, requirements: Default::default() }
}
/// List actual reusable parts while preserving symbol-only sources and avoiding duplicate backing-symbol rows.
pub(super) fn entries(query: &str, catalog: &Catalog) -> Vec<Entry> {
    let mut entries: Vec<_> = catalog
        .search(query, Some(Kind::Part))
        .into_iter()
        .filter_map(|(_, item)| {
            let part = item.part()?;
            catalog.resolve_part(&part.reference()).ok().and_then(|part| Entry::part(Arc::new(part.clone())))
        })
        .collect();
    let represented: std::collections::BTreeSet<_> =
        entries.iter().map(|entry| (entry.0.library.clone(), entry.0.id.clone(), entry.0.revision())).collect();
    entries.extend(
        super::matches_sources(query, catalog)
            .into_iter()
            .filter(|symbol| !represented.contains(&(symbol.library.clone(), symbol.id.clone(), symbol.revision())))
            .map(Entry::symbol),
    );
    entries
}
/// One row per manufacturer part; parts without one and symbol-only rows stay listed so every
/// placeable item remains reachable.
pub(super) fn orderable_entries(generic: &[Entry], catalog: &Catalog) -> Vec<Entry> {
    let mut rows = Vec::with_capacity(generic.len());
    for entry in generic {
        let manufacturers = entry.1.as_ref().map(|part| catalog.manufacturers_for(&part.definition.reference())).unwrap_or_default();
        if manufacturers.is_empty() {
            rows.push(entry.clone());
        }
        rows.extend(manufacturers.into_iter().map(|m| Entry::orderable(entry, m)));
    }
    rows
}
/// Keep a reusable part when at least one concrete choice satisfies the current criteria.
/// An orderable row is kept only when its own MPN choice satisfies them.
/// Schematic-only power symbols remain available; raw physical symbols cannot supply MPN facts.
pub(super) fn matches_filter(entry: &Entry, catalog: &Catalog, filter: &pcbcraft_engine::library::filter::Filter) -> bool {
    if !filter.active() || entry.0.power_terminal().is_some() {
        return true;
    }
    if entry.3.is_some() {
        return entry.selection().is_some_and(|choice| filter.matches(&choice));
    }
    let Some(part) = &entry.1 else {
        return false;
    };
    let mut choice = initial(part.clone());
    if filter.matches(&choice) {
        return true;
    }
    for id in part.definition.packages.keys() {
        choice.package = Some(id.clone());
        if filter.matches(&choice) {
            return true;
        }
    }
    for m in catalog.manufacturers_for(&part.definition.reference()) {
        choice.package = Some(m.package.clone());
        choice.manufacturer = Some(m);
        choice.manufacturer_primary_default();
        if filter.matches(&choice) {
            return true;
        }
    }
    false
}
impl PartsBrowser {
    /// Selecting a row discards only the previous uncommitted catalog selection, never project state.
    /// An MPN row starts with its manufacturer part and package chosen, as the dropdowns choose them.
    pub(super) fn select_entry(&mut self, entry: &Entry) {
        self.symbol_camera = Default::default();
        self.footprint_camera = Default::default();
        self.preview_footprint = None;
        self.selected = Some(entry.key());
        self.value = entry.default_value().to_owned();
        self.part = entry.selection();
    }
    /// Package and manufacturer choices capture the same typed selection used by placement commands.
    /// Their automation aliases use package keys and complete manufacturer record addresses.
    pub(super) fn part_controls(&mut self, ui: &mut Ui, catalog: &Catalog) {
        if self.mode == Mode::Compact {
            self.package_control(ui);
        }
        let Some(part) = &mut self.part else {
            return;
        };
        properties::field(ui, "Manufacturer part", |ui| {
            let label = part.manufacturer.as_ref().map(|record| format!("{} · {}", record.manufacturer, record.mpn)).unwrap_or_else(|| {
                if self.filter.manufacturer && self.filter.active() { "Choose manufacturer part".into() } else { "Generic".into() }
            });
            let response =
                egui::ComboBox::from_id_salt("part_manufacturer").width(ui.available_width()).truncate().selected_text(label).show_ui(ui, |ui| {
                    let mut generic = part.clone();
                    generic.manufacturer = None;
                    if self.filter.matches(&generic) {
                        let response = ui.selectable_label(part.manufacturer.is_none(), "Generic");
                        pcbcraft_chrome::automation::publish(ui, &response, "catalog:manufacturer:generic");
                        if response.clicked() {
                            part.manufacturer = None;
                        }
                    }
                    for record in catalog.manufacturers_for(&part.resolved.definition.reference()) {
                        let mut candidate = part.clone();
                        candidate.package = Some(record.package.clone());
                        candidate.manufacturer = Some(record.clone());
                        candidate.manufacturer_primary_default();
                        if !self.filter.matches(&candidate) {
                            continue;
                        }
                        let selected = part.manufacturer.as_ref().is_some_and(|current| current.reference() == record.reference());
                        let response = ui.selectable_label(selected, format!("{} · {}", record.manufacturer, record.mpn));
                        let address = record.reference();
                        pcbcraft_chrome::automation::publish(
                            ui,
                            &response,
                            format!("catalog:manufacturer:{}", serde_json::json!([address.library, address.id, address.revision])),
                        );
                        if response.clicked() {
                            part.package = Some(record.package.clone());
                            part.manufacturer = Some(record);
                            part.manufacturer_primary_default();
                            if let Some(value) = part.display_primary_value() {
                                self.value = value;
                            }
                        }
                    }
                });
            pcbcraft_chrome::shell::keep_dropdown_above(ui, &response.response);
            response.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Manufacturer part"));
            pcbcraft_chrome::automation::publish(ui, &response.response, "catalog:manufacturer");
        });
        match self.capture_part() {
            Err(error) => {
                ui.label(pcbcraft_chrome::shell::error(error));
            }
            Ok(Some(selection)) => {
                let compatibility = selection.compatibility();
                if compatibility["status"] == "does_not_meet_requirements" {
                    ui.label(pcbcraft_chrome::shell::error("Manufacturer specifications do not meet the selected requirements."));
                }
                if let Some(manufacturer) = &selection.manufacturer {
                    for (id, value) in &manufacturer.specifications {
                        let name = selection
                            .resolved
                            .category
                            .as_ref()
                            .and_then(|category| category.fields.get(id))
                            .map_or(id.as_str(), |field| field.name.as_str());
                        // A long value wraps inside the panel; the label column stays aligned.
                        properties::field(ui, name, |ui| {
                            ui.add(egui::Label::new(value.display()).wrap());
                        });
                    }
                }
            }
            _ => {}
        }
    }
    /// Package selection sits beside its physical preview in the expanded catalog.
    /// Publish the same package identities in the expanded preview and compact controls.
    pub(super) fn package_control(&mut self, ui: &mut Ui) {
        let Some(part) = &mut self.part else {
            return;
        };
        properties::field(ui, "Package", |ui| {
            let label =
                part.package.as_ref().and_then(|id| part.resolved.definition.packages.get(id)).map_or("Unassigned", |package| package.name.as_str());
            let response =
                egui::ComboBox::from_id_salt("part_package").width(ui.available_width()).truncate().selected_text(label).show_ui(ui, |ui| {
                    let unassigned = ui.selectable_value(&mut part.package, None, "Unassigned");
                    pcbcraft_chrome::automation::publish(ui, &unassigned, "catalog:package:unassigned");
                    for (id, package) in &part.resolved.definition.packages {
                        let response = ui.selectable_value(&mut part.package, Some(id.clone()), &package.name);
                        pcbcraft_chrome::automation::publish(ui, &response, format!("catalog:package:{}", serde_json::json!(id)));
                    }
                });
            pcbcraft_chrome::shell::keep_dropdown_above(ui, &response.response);
            response.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Package"));
            pcbcraft_chrome::automation::publish(ui, &response.response, "catalog:package");
        });
    }
    /// Normalization and fixed-value checks use the engine's explicit category binding.
    pub(super) fn capture_part(&self) -> Result<Option<Selection>, String> {
        let part = self.part.as_ref().map(|part| part.with_primary_value(&self.value)).transpose()?;
        if part.as_ref().is_some_and(|part| !self.filter.matches(part)) {
            return Err("Choose a part matching the active placement filters.".into());
        }
        Ok(part)
    }
    /// Click, Enter and drag all retain the same package, MPN and canonical primary requirement.
    pub(super) fn capture_placement(&self, entry: &Entry, value: &str) -> Option<Placement> {
        if !valid_value(value) {
            return None;
        }
        let part = if self.selected == Some(entry.key()) {
            self.capture_part().ok()?
        } else {
            entry.selection().map(|part| part.with_primary_value(value)).transpose().ok()?
        };
        if part.as_ref().is_some_and(|part| part.manufacturer.is_some() && part.compatibility()["status"] != "meets_requirements") {
            return None;
        }
        if part.as_ref().is_some_and(|part| !self.filter.matches(part)) {
            return None;
        }
        Some(Placement { definition: entry.0.clone(), value: value.to_owned(), part })
    }
}
