//! Native part presentation captures immutable engine selections; validation stays in the engine.
use super::*;
use pcbcraft_engine::{
    library::{
        parts::ManufacturerPart,
        sources::{Catalog, Kind, ResolvedPart},
    },
    part_instances::Selection,
};

/// Rows keep their symbol preview, optional central part record and the orderable manufacturer
/// parts that meet the active placement filters, under separate immutable identities.
#[derive(Clone, Debug)]
pub(super) struct Entry(pub(super) Arc<SymbolDefinition>, pub(super) Option<Arc<ResolvedPart>>, String, pub(super) Vec<Arc<ManufacturerPart>>);
impl Entry {
    /// A symbol-only row retains existing placement defaults and key semantics.
    pub(super) fn symbol(symbol: Arc<SymbolDefinition>) -> Self {
        let value = symbol.default_value().to_owned();
        Self(symbol, None, value, Vec::new())
    }
    /// A native part row derives its visible Value only from explicit primary requirements.
    fn part(part: Arc<ResolvedPart>) -> Option<Self> {
        let symbol = part.symbol.clone()?;
        let selection = initial(part.clone());
        let value = selection.display_primary_value().unwrap_or_else(|| symbol.default_value().to_owned());
        Some(Self(symbol, Some(part), value, Vec::new()))
    }
    /// The native part identity stays distinct from its reusable symbol's identity.
    pub(super) fn key(&self) -> Key {
        match &self.1 {
            Some(part) => Key::Part(part.definition.library.clone(), part.definition.id.clone(), part.definition.revision),
            None => Key::Symbol(self.0.library.clone(), self.0.id.clone(), self.0.revision()),
        }
    }
    /// Show the part's name when present; a backing symbol does not become a second catalog identity.
    pub(super) fn name(&self) -> &str {
        self.1.as_ref().map_or(self.0.name.as_str(), |part| part.definition.name.as_str())
    }
    /// The part's category name; symbol-only and uncategorized parts have none.
    pub(super) fn category(&self) -> Option<&str> {
        self.1.as_ref().and_then(|part| part.category.as_ref()).map(|category| category.name.as_str())
    }
    /// The generic selection this row starts with.
    pub(super) fn selection(&self) -> Option<Selection> {
        self.1.clone().map(initial)
    }
    /// The selection bound to one orderable option and its package, exactly as the Manufacturer
    /// part dropdown sets them.
    pub(super) fn option(&self, manufacturer: &Arc<ManufacturerPart>) -> Option<Selection> {
        let mut selection = self.selection()?;
        selection.package = Some(manufacturer.package.clone());
        selection.manufacturer = Some(manufacturer.clone());
        selection.manufacturer_primary_default();
        Some(selection)
    }
    /// The listed (eligible) option whose MPN equals `query`, ignoring case and outer spaces.
    fn exact_option(&self, query: &str) -> Option<&Arc<ManufacturerPart>> {
        let query = query.trim().to_lowercase();
        self.3.iter().find(|m| !query.is_empty() && m.mpn.to_lowercase() == query)
    }
    /// Whether this row has a listed option matching `query` exactly.
    pub(super) fn has_exact_option(&self, query: &str) -> bool {
        self.exact_option(query).is_some()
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
/// Basic components also offers schematic-only placement before a package is chosen.
/// Keep other libraries' backing symbols out of their part lists.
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
            .filter(|symbol| {
                symbol.library == "basic-components" || !represented.contains(&(symbol.library.clone(), symbol.id.clone(), symbol.revision()))
            })
            .map(Entry::symbol),
    );
    entries
}
/// Keep a reusable part when at least one concrete choice satisfies the current criteria.
/// Schematic-only power symbols remain available; raw physical symbols cannot supply MPN facts.
pub(super) fn matches_filter(entry: &Entry, catalog: &Catalog, filter: &pcbcraft_engine::library::filter::Filter) -> bool {
    if !filter.active() || entry.0.power_terminal().is_some() {
        return true;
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
    /// A search that is exactly one of the row's listed MPNs starts with that orderable option
    /// and its package chosen, as the dropdowns choose them; ineligible options are never listed.
    pub(super) fn select_entry(&mut self, entry: &Entry) {
        self.symbol_camera = Default::default();
        self.footprint_camera = Default::default();
        self.preview_footprint = None;
        self.selected = Some(entry.key());
        let option = entry.exact_option(&self.query).and_then(|m| entry.option(m));
        self.value = option.as_ref().and_then(|part| part.display_primary_value()).unwrap_or_else(|| entry.default_value().to_owned());
        self.part = option.or_else(|| entry.selection());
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
    /// A browse-only library, such as a KiCad library, captures nothing: Place, Enter and
    /// dragging a row all start here.
    pub(super) fn capture_placement(&self, entry: &Entry, value: &str) -> Option<Placement> {
        if !valid_value(value) || self.browse_only.contains(&entry.0.library) {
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
