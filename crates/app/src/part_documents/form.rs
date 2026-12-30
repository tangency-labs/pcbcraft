//! Native part relationships are edited here; geometry remains in the drawing editors.
use super::*;
use crate::units;
use pcbcraft_engine::library::parts::{
    Alignment, Category, FieldType, MAX_DESCRIPTION_CHARS, MAX_KEYWORD_CHARS, MAX_KEYWORDS, MAX_LINK_LABEL_CHARS, MAX_LINKS, ModelBinding, Package,
    PartDefinition, PartLink, PointNm, RotationMdeg, Value as TypedValue, format_rotation_degrees, parse_rotation_degrees,
};

impl Document {
    /// Whether pending text still needs applying. Focused metadata fields can retain raw text
    /// after the normalized value is committed, without blocking publication or history.
    pub(crate) fn has_unapplied(&self) -> bool {
        let Record::Part(part) = self.session.record() else {
            return !self.pending.is_empty();
        };
        self.pending.iter().any(|(key, text)| match key.as_str() {
            DESCRIPTION_KEY => !description_applied(text, part.description.as_deref()),
            KEYWORDS_KEY => !keyword_applied(text, &part.keywords),
            _ => !key
                .strip_prefix("metadata/link/")
                .and_then(|key| key.strip_suffix("/label"))
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| part.links.get(index))
                .is_some_and(|link| text.trim() == link.label),
        })
    }
}

impl PcbApp {
    /// Render a retained document in the Items region, preserving invalid typed input until Apply/Reset.
    pub(crate) fn part_document_form(&mut self, ui: &mut egui::Ui, id: u64) {
        let Some(mut doc) = self.library_editors.parts.remove(&id) else { return };
        let mut record = doc.session.record().clone();
        let revision = doc.session.revision();
        let local_target = doc.local.clone();
        let draft = self.draft_catalog(doc.project);
        let catalog = draft.as_deref().unwrap_or_else(|| self.session.libraries());
        let busy = self.library_editors.busy() || self.library_sources.busy() || self.library_mutation_busy();
        let destination = self.writable_libraries().into_iter().find(|(source, _)| Some(source) == doc.source.as_ref()).map(|(_, name)| name);
        let mut publish = false;
        let mut open_orderable = None;
        let mut edit_orderable = None;
        let mut browse = None;
        let mut import_step = false;
        let mut clear_field = None;
        let mut applied = Vec::new();
        let mut map_action = None;
        let scope = format!("part_document:{id}");
        pcbcraft_chrome::part_form::document(ui, |ui, footer| {
            if footer {
                let local = doc.local.is_some();
                let valid = record.validate(if local { catalog } else { self.session.libraries() });
                let changed = doc.session.dirty() || &record != doc.session.record();
                let status = if local {
                    if doc.has_unapplied() {
                        "Unapplied values".into()
                    } else if doc.has_pending_pin_map() {
                        "Apply or cancel remap".into()
                    } else {
                        valid.as_ref().err().cloned().unwrap_or_else(|| "Project library".into())
                    }
                } else if crate::IN_BROWSER {
                    "Desktop required".into()
                } else if busy {
                    "Library operation in progress".into()
                } else if doc.has_unapplied() {
                    "Unapplied values".into()
                } else if valid.is_err() {
                    if draft.is_some() && record.validate(catalog).is_ok() {
                        "Publishing requires the source libraries".into()
                    } else {
                        "Cannot publish".into()
                    }
                } else if changed {
                    format!("Draft · {}", destination.as_deref().unwrap_or("No library selected"))
                } else {
                    format!("Published r{} · {}", record.reference().revision, destination.as_deref().unwrap_or("Library unavailable"))
                };
                publish = pcbcraft_chrome::part_form::publication(
                    ui,
                    &status,
                    local,
                    (!crate::IN_BROWSER || local) && !busy && valid.is_ok() && !doc.has_unapplied() && !(local && doc.has_pending_pin_map()),
                );
                return;
            }
            ui.push_id(("part_form", id), |ui| {
                properties::section(
                    ui,
                    match record {
                        Record::Part(_) => "Generic part",
                        Record::Orderable(_) => "Orderable part",
                    },
                );
                ui.horizontal(|ui| {
                    for (label, redo) in [("Undo", false), ("Redo", true)] {
                        if controls::enabled_button(ui, !doc.has_unapplied(), label).clicked() {
                            doc.error = doc.change_history(revision, redo).err();
                            record = doc.session.record().clone();
                        }
                    }
                });
                match &mut record {
                    Record::Part(part) => {
                        properties::text(ui, "Name", &mut part.name);
                        metadata_form(ui, part, &mut doc.pending, &mut applied, &mut doc.error);
                        match pcbcraft_chrome::part_form::reference(
                            ui,
                            "Symbol",
                            &reference_name(catalog, part.symbol.as_ref(), Kind::Symbol),
                            part.symbol.is_some(),
                            &format!("{scope}:symbol"),
                        ) {
                            pcbcraft_chrome::part_form::ReferenceAction::Browse => browse = Some(ReferenceField::Symbol),
                            pcbcraft_chrome::part_form::ReferenceAction::Clear => clear_field = Some(ReferenceField::Symbol),
                            _ => {}
                        }
                        let symbol = part.symbol.as_ref().and_then(|r| catalog.symbol(&r.library, &r.id, r.revision));
                        if let Some(symbol) = &symbol {
                            properties::field(ui, "Units", |ui| {
                                ui.label(symbol.units().iter().map(|unit| unit.unit_id()).collect::<Vec<_>>().join(", "));
                            });
                        }
                        supply_ranges(ui, part, symbol.as_deref(), &mut doc.pending, &mut applied, &mut doc.error);
                        match pcbcraft_chrome::part_form::reference(
                            ui,
                            "Category",
                            &reference_name(catalog, part.category.as_ref().map(|c| &c.definition), Kind::Category),
                            part.category.is_some(),
                            &format!("{scope}:category"),
                        ) {
                            pcbcraft_chrome::part_form::ReferenceAction::Browse => browse = Some(ReferenceField::Category),
                            pcbcraft_chrome::part_form::ReferenceAction::Clear => clear_field = Some(ReferenceField::Category),
                            _ => {}
                        }
                        primary_value_form(ui, part, catalog);
                        if let Some(category) = part.category.as_ref().and_then(|binding| catalog.category(&binding.definition).ok()) {
                            typed_fields(ui, &category, &mut part.fixed_parameters, &mut doc.pending, &mut doc.error, "Fixed parameters");
                        }
                        map_action = package_form(ui, &scope, part, &mut doc, catalog, &mut browse, &mut applied, &mut import_step);
                        capacitor_polarity(ui, part, symbol.as_deref());
                        properties::section(ui, "Orderable parts");
                        for orderable in catalog.manufacturers_for(&part.reference()) {
                            if controls::button(ui, format!("{} · {} · r{}", orderable.manufacturer, orderable.mpn, orderable.revision)).clicked() {
                                edit_orderable = Some(Record::Orderable((*orderable).clone()));
                            }
                        }
                        if controls::enabled_button(ui, !doc.session.dirty() && !part.packages.is_empty(), "Add orderable part").clicked() {
                            open_orderable = Some(part.reference());
                        }
                    }
                    Record::Orderable(part) => {
                        // Never show a published observation beside an edited manufacturer, MPN or unapplied field.
                        if !doc.dirty() {
                            crate::properties::supply_snapshot::show(ui, &self.session, Some(&part.reference()));
                        }
                        properties::text(ui, "Name", &mut part.name);
                        properties::text(ui, "Manufacturer", &mut part.manufacturer);
                        properties::text(ui, "Part number", &mut part.mpn);
                        if pcbcraft_chrome::part_form::reference(
                            ui,
                            "Generic part",
                            &reference_name(catalog, Some(&part.part), Kind::Part),
                            false,
                            &format!("{scope}:generic_part"),
                        ) == pcbcraft_chrome::part_form::ReferenceAction::Browse
                        {
                            browse = Some(ReferenceField::Part);
                        }
                        let mut datasheet = part.datasheet.clone().unwrap_or_default();
                        properties::text(ui, "Datasheet", &mut datasheet);
                        part.datasheet = (!datasheet.is_empty()).then_some(datasheet);
                        if let Ok(resolved) = catalog.resolve_part(&part.part) {
                            let options: Vec<_> =
                                resolved.definition.packages.iter().map(|(id, package)| (id.as_str(), package.name.clone())).collect();
                            properties::choice(ui, "Package", ui.scope_id().with("mpn_package"), &mut part.package, &options);
                            if let Some(category) = &resolved.category {
                                typed_fields(ui, category, &mut part.specifications, &mut doc.pending, &mut doc.error, "Specifications");
                            }
                        }
                    }
                }
                if let Some(field) = clear_field.take() {
                    if !doc.has_unapplied() {
                        match record.select_reference(&field, None, catalog) {
                            Ok(candidate) => {
                                applied.extend(doc.pending.keys().cloned());
                                record = candidate;
                            }
                            Err(error) => doc.error = Some(error),
                        }
                    } else {
                        doc.error = Some("Apply or reset typed fields before clearing an association.".into());
                    }
                }
                controls::collapsing(ui, "part_details", "Details", false, None, |ui| {
                    let reference = record.reference();
                    let (license, source) = match &mut record {
                        Record::Part(p) => (&mut p.license, &p.source),
                        Record::Orderable(p) => (&mut p.license, &p.source),
                    };
                    properties::text(ui, "License", license);
                    properties::field(ui, "Identity", |ui| {
                        ui.label(format!("{}/{} · r{}", reference.library, reference.id, reference.revision));
                    });
                    properties::field(ui, "Source", |ui| {
                        ui.label(&source.reference);
                    });
                });
                let valid = record.validate(catalog);
                if let Err(error) = &valid {
                    ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
                }
                if let Some(error) = &doc.error {
                    ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
                }
            });
        });
        // Applied supply and metadata text is cleared only once the draft accepts the
        // edit, so a refused replacement (for example at the size limit) keeps what was typed.
        let accepted = record == *doc.session.record() || {
            let result = doc.session.replace(doc.session.revision(), record);
            doc.error = result.as_ref().err().cloned();
            result.is_ok()
        };
        if accepted {
            for key in applied {
                doc.pending.remove(&key);
            }
        }
        if let Some(action) = map_action {
            doc.error = doc.pin_map_action(revision, catalog, action).err();
        }
        self.library_editors.parts.insert(id, doc);
        #[cfg(not(target_arch = "wasm32"))]
        if import_step && accepted {
            self.message = self.import_package_step(ui.ctx(), id).err();
        }
        if let Some(field) = browse {
            self.message = self.begin_part_reference(ui.ctx(), id, field).err();
        }
        if publish && accepted {
            self.message = self.begin_library_publish(id).err();
        }
        let next = if let Some(part) = open_orderable {
            Record::new_orderable(draft.as_deref().filter(|_| local_target.is_some()).unwrap_or_else(|| self.session.libraries()), part)
                .and_then(|record| self.library_editors.open_part(record, false, None))
                .map(Some)
        } else if let Some(record) = edit_orderable {
            self.edit_orderable_document(record).map(Some)
        } else {
            Ok(None)
        };
        match next {
            Ok(Some(next)) => {
                if let Some(mut local) = local_target
                    && let Ok(inventory) = self.project_library_inventory()
                    && let Some(doc) = self.library_editors.parts.get_mut(&next)
                {
                    let r = doc.session.record().reference();
                    local.base =
                        (r.library != "user").then_some(Key { kind: Kind::ManufacturerPart, library: r.library, id: r.id, revision: r.revision });
                    local.base_digest = local.base.as_ref().and_then(|k| inventory.item_digest(k));
                    doc.project = Some(local.owner);
                    doc.local = Some(local);
                }
                self.pending_part_navigation = Some(next);
            }
            Err(error) => self.message = Some(error),
            _ => {}
        }
    }
    /// Preview the selected package, or the first package before Items has been visited, with
    /// optional schematic geometry and explicit pad/terminal correspondence.
    pub(crate) fn part_document_preview(&mut self, ui: &mut egui::Ui, id: u64) {
        let draft = self.draft_catalog(self.library_editors.parts.get(&id).and_then(|doc| doc.project));
        let Some(doc) = self.library_editors.parts.get_mut(&id) else { return };
        let catalog = draft.as_deref().unwrap_or_else(|| self.session.libraries());
        let part = match doc.session.record() {
            Record::Part(part) => Arc::new(part.clone()),
            Record::Orderable(record) => match catalog.resolve_part(&record.part) {
                Ok(part) => part.definition.clone(),
                Err(error) => {
                    ui.label(error);
                    return;
                }
            },
        };
        let package = match doc.session.record() {
            Record::Orderable(p) => part.packages.get(&p.package),
            _ => doc.package.as_ref().map_or_else(|| part.packages.values().next(), |id| part.packages.get(id)),
        };
        let terminal = package.and_then(|package| {
            doc.selected_pad.as_ref().and_then(|pad| package.mapping.iter().find(|(_, pads)| pads.contains(pad)).map(|(id, _)| id.as_str()))
        });
        if let Some(symbol) = part.symbol.as_ref().and_then(|r| catalog.symbol(&r.library, &r.id, r.revision)) {
            crate::library_preview::part_symbol(ui, &symbol, terminal, &mut doc.symbol_camera);
        }
        if let Some(package) = package
            && let Some(footprint) = catalog.footprint(&package.footprint.library, &package.footprint.id, package.footprint.revision)
        {
            crate::library_preview::part_footprint(ui, &footprint, doc.selected_pad.as_deref(), &mut doc.footprint_camera);
        }
    }
}
/// Description and keywords occupy one pending key each; link rows use positional keys
/// because an uncommitted row can sit beside authored links. The form never writes rejected
/// text to the record, so the engine's bounded replacement stays the only commit path.
const DESCRIPTION_KEY: &str = "metadata/description";
const KEYWORDS_KEY: &str = "metadata/keywords";
/// A link row whose text is valid but waits for earlier rows to be authored before it is
/// committed. The marker keeps the row identity stable instead of appending the link early.
const LINK_READY_FIELD: &str = "ready";

/// Render capacitor polarity controls for a generic part draft. Shows fixed roles for the bundled
/// `basic-components/capacitor-polarized` r1 symbol, hides the section for non-two-terminal
/// symbols unless a declaration is already present, and updates `part.capacitor_polarity` in place
/// for two-terminal custom symbols so the enclosing draft session records one undoable edit.
fn capacitor_polarity(ui: &mut egui::Ui, part: &mut PartDefinition, symbol: Option<&pcbcraft_engine::schematic::SymbolDefinition>) {
    use pcbcraft_engine::library::parts::CapacitorPolarity::{Terminals, Unknown};
    if symbol.is_some_and(|s| s.bundled_polarized_capacitor()) {
        ui.label("Capacitor polarity: + 1, − 2 (from symbol)");
        return;
    }
    let pins = symbol.map_or(&[][..], |s| s.pins());
    if pins.len() != 2 && part.capacitor_polarity.is_none() {
        return;
    }
    controls::collapsing(ui, "capacitor_polarity", "Capacitor polarity", false, None, |ui| {
        let preview = match &part.capacitor_polarity {
            None => "Not declared".into(),
            Some(Unknown {}) => "Polarized, roles unknown".into(),
            Some(Terminals { positive, negative }) => format!("+ {positive}, − {negative}"),
        };
        ui.label(format!("Draft: {preview}"));
        if let [a, b] = pins {
            for (positive, negative) in [(a, b), (b, a)] {
                if controls::button(ui, format!("Set + {}, − {}", positive.number, negative.number)).clicked() {
                    part.capacitor_polarity = Some(Terminals { positive: positive.number.clone(), negative: negative.number.clone() });
                }
            }
            if controls::button(ui, "Polarized, roles unknown").clicked() {
                part.capacitor_polarity = Some(Unknown {});
            }
        }
        if controls::button(ui, "Clear polarity").clicked() {
            part.capacitor_polarity = None;
        }
    });
}

fn link_key(index: usize, field: &str) -> String {
    format!("metadata/link/{index}/{field}")
}

/// Pending key marking a valid link row that waits for earlier rows before being committed.
fn link_ready_key(index: usize) -> String {
    link_key(index, LINK_READY_FIELD)
}

/// Whether a raw description buffer still normalizes to the stored value. Such text is an
/// active edit: the trimmed text is already the draft's value, so it must not block publishing.
fn description_applied(raw: &str, stored: Option<&str>) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return stored.is_none();
    }
    trimmed.chars().count() <= MAX_DESCRIPTION_CHARS && !trimmed.chars().any(char::is_control) && stored == Some(trimmed)
}

/// Whether a raw keywords buffer normalizes to the stored list, so it is an active edit rather
/// than unapplied input (the normalized value has already reached the draft).
fn keyword_applied(raw: &str, stored: &[String]) -> bool {
    keyword_lines(raw).eq(stored.iter().map(String::as_str))
}

/// Omit blank lines from the stored keywords while leaving them in the focused editor.
fn keyword_lines(raw: &str) -> impl Iterator<Item = &str> {
    raw.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// Number of displayed link rows, including pending rows that have no authored link yet.
fn pending_link_rows(pending: &BTreeMap<String, String>) -> usize {
    pending
        .keys()
        .filter_map(|key| key.strip_prefix("metadata/link/"))
        .filter_map(|rest| rest.split('/').next())
        .filter_map(|index| index.parse::<usize>().ok())
        .map(|index| index + 1)
        .max()
        .unwrap_or(0)
}

/// Drop one link row and compact the pending keys of later rows so their text stays attached
/// to the same visible row after the list shifts. A blank pending row never removes an
/// authored link: the accepted link in a later row can sit at a lower index in `part.links`.
fn remove_link(part: &mut PartDefinition, pending: &mut BTreeMap<String, String>, index: usize) {
    let displayed = |field: &str| {
        pending.get(&link_key(index, field)).cloned().unwrap_or_else(|| {
            part.links.get(index).map_or_else(String::new, |link| if field == "label" { link.label.clone() } else { link.url.clone() })
        })
    };
    let blank = displayed("label").trim().is_empty() && displayed("url").trim().is_empty();
    if !blank && index < part.links.len() {
        part.links.remove(index);
    }
    for field in ["label", "url", LINK_READY_FIELD] {
        pending.remove(&link_key(index, field));
    }
    let later: Vec<_> = pending
        .keys()
        .filter_map(|key| {
            let rest = key.strip_prefix("metadata/link/")?;
            let (number, field) = rest.split_once('/')?;
            Some((number.parse::<usize>().ok()?, field.to_owned(), key.clone()))
        })
        .filter(|(number, _, _)| *number > index)
        .collect();
    for (number, field, key) in later {
        if let Some(text) = pending.remove(&key) {
            pending.insert(link_key(number - 1, &field), text);
        }
    }
}

/// Mirror the engine's one-line text bounds so rejected text stays editable instead of
/// reaching the bounded session replacement. The engine remains authoritative on commit.
fn metadata_text(field: &str, text: &str, limit: usize) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > limit || trimmed.chars().any(char::is_control) {
        Err(format!("{field} must be 1 to {limit} characters on one line"))
    } else {
        Ok(trimmed.to_owned())
    }
}

/// Validate the one-keyword-per-line draft before it replaces the authored list.
fn metadata_keywords(lines: &[&str]) -> Result<Vec<String>, String> {
    if lines.len() > MAX_KEYWORDS {
        return Err(format!("A part supports at most {MAX_KEYWORDS} keywords, not {}.", lines.len()));
    }
    let mut seen = BTreeSet::new();
    let mut keywords = Vec::with_capacity(lines.len());
    for line in lines {
        let keyword = metadata_text("Keyword", line, MAX_KEYWORD_CHARS)?;
        if !seen.insert(keyword.to_lowercase()) {
            return Err(format!("Duplicate keyword {keyword:?} after trimming and case folding."));
        }
        keywords.push(keyword);
    }
    Ok(keywords)
}

/// Build one link from its row, checking it against the labels visible in every other row
/// so a duplicate cannot be committed by editing either side of the pair.
fn metadata_link(
    index: usize,
    label: &str,
    url: &str,
    part: &PartDefinition,
    pending: &BTreeMap<String, String>,
    rows: usize,
) -> Result<PartLink, String> {
    let label = metadata_text("Link label", label, MAX_LINK_LABEL_CHARS)?;
    let url = url.trim();
    PartLink::validate_url(url)?;
    let duplicate = (0..rows).filter(|other| *other != index).any(|other| {
        let other = pending
            .get(&link_key(other, "label"))
            .cloned()
            .unwrap_or_else(|| part.links.get(other).map_or_else(String::new, |link| link.label.clone()));
        other.trim().to_lowercase() == label.to_lowercase()
    });
    if duplicate {
        return Err(format!("Duplicate link label {label:?} after trimming and case folding."));
    }
    Ok(PartLink { label, url: url.to_owned() })
}

/// Commit rows that were typed ahead of an unauthored row, in row order. A ready row keeps its
/// text and identity in `pending` until every earlier row has an authored link, so an earlier
/// completion inserts at its own index instead of overwriting the later link.
fn flush_staged_links(
    part: &mut PartDefinition,
    pending: &mut BTreeMap<String, String>,
    applied: &mut Vec<String>,
    rows: usize,
    error: &mut Option<String>,
) {
    for index in 0..rows {
        let ready_key = link_ready_key(index);
        if !pending.contains_key(&ready_key) || index != part.links.len() {
            continue;
        }
        let label = pending.get(&link_key(index, "label")).cloned().unwrap_or_default();
        let url = pending.get(&link_key(index, "url")).cloned().unwrap_or_default();
        match metadata_link(index, &label, &url, part, pending, rows) {
            Ok(link) => {
                part.links.insert(index, link);
                applied.extend([link_key(index, "label"), link_key(index, "url"), ready_key]);
                *error = None;
            }
            Err(reason) => {
                pending.remove(&ready_key);
                *error = Some(reason);
            }
        }
    }
}

/// Keep metadata near the part name behind one disclosure so compact hosts retain the
/// existing Category row on screen while the same implicit replacement commits valid input.
fn metadata_form(
    ui: &mut egui::Ui,
    part: &mut PartDefinition,
    pending: &mut BTreeMap<String, String>,
    applied: &mut Vec<String>,
    error: &mut Option<String>,
) {
    controls::collapsing(ui, "part_metadata", "Search metadata", false, None, |ui| metadata_fields(ui, part, pending, applied, error));
}

/// Edit description, keywords and labeled links. Valid input reaches the draft immediately
/// through the existing implicit replacement; invalid input stays in `pending` and visible
/// in the field while publishing remains unavailable. Applied keys go to `applied` so the
/// caller clears them only after the draft accepts the replacement.
fn metadata_fields(
    ui: &mut egui::Ui,
    part: &mut PartDefinition,
    pending: &mut BTreeMap<String, String>,
    applied: &mut Vec<String>,
    error: &mut Option<String>,
) {
    let mut description = pending.get(DESCRIPTION_KEY).cloned().unwrap_or_else(|| part.description.clone().unwrap_or_default());
    let response = properties::text(ui, "Description", &mut description);
    if response.changed() {
        if description.trim().is_empty() {
            part.description = None;
            if description.is_empty() {
                applied.push(DESCRIPTION_KEY.into());
            } else {
                pending.insert(DESCRIPTION_KEY.into(), description);
                if !response.has_focus() {
                    applied.push(DESCRIPTION_KEY.into());
                }
            }
            *error = None;
        } else {
            match metadata_text("Description", &description, MAX_DESCRIPTION_CHARS) {
                Ok(value) => {
                    part.description = Some(value.clone());
                    // Keep the raw text in `pending` until the bounded session accepts the draft:
                    // a refused replacement must not discard what was typed. A buffer that already
                    // normalizes to the stored value is an active edit (not unapplied input), and
                    // is only queued for clearing once the field loses focus or needs no normalization.
                    pending.insert(DESCRIPTION_KEY.into(), description.clone());
                    if !response.has_focus() || description == value {
                        applied.push(DESCRIPTION_KEY.into());
                    }
                    *error = None;
                }
                Err(reason) => {
                    pending.insert(DESCRIPTION_KEY.into(), description);
                    *error = Some(reason);
                }
            }
        }
    } else if !response.has_focus() && pending.get(DESCRIPTION_KEY).is_some_and(|raw| description_applied(raw, part.description.as_deref())) {
        applied.push(DESCRIPTION_KEY.into());
    }

    let mut keywords = pending.get(KEYWORDS_KEY).cloned().unwrap_or_else(|| part.keywords.join("\n"));
    let t = pcbcraft_chrome::Tokens::get();
    let response = ui
        .horizontal(|ui| {
            let label = ui.add_sized(egui::vec2(72.0, t.control_height), egui::Label::new("Keywords").halign(egui::Align::Min));
            ui.add(
                egui::TextEdit::multiline(&mut keywords)
                    .margin(egui::Margin::symmetric(t.space_8 as i8, t.space_4 as i8))
                    .min_size(egui::vec2(ui.available_width(), t.control_height * 3.0))
                    .hint_text("One keyword per line"),
            )
            .labelled_by(label.id)
        })
        .inner;
    pcbcraft_chrome::automation::publish(ui, &response, "field:Keywords");
    if response.changed() {
        let lines: Vec<_> = keyword_lines(&keywords).collect();
        match metadata_keywords(&lines) {
            Ok(value) => {
                if !response.has_focus() || keywords == value.join("\n") {
                    applied.push(KEYWORDS_KEY.into());
                }
                part.keywords = value;
                *error = None;
            }
            Err(reason) => *error = Some(reason),
        }
        // Keep raw input across frames, including if Session::replace rejects it.
        pending.insert(KEYWORDS_KEY.into(), keywords);
    } else if !response.has_focus() && pending.get(KEYWORDS_KEY).is_some_and(|raw| keyword_applied(raw, &part.keywords)) {
        applied.push(KEYWORDS_KEY.into());
    }

    properties::section(ui, "Links");
    let rows = part.links.len().max(pending_link_rows(pending));
    for index in 0..rows {
        ui.push_id(("part_link", index), |ui| {
            let label_key = link_key(index, "label");
            let url_key = link_key(index, "url");
            let ready_key = link_ready_key(index);
            let mut label =
                pending.get(&label_key).cloned().unwrap_or_else(|| part.links.get(index).map_or_else(String::new, |link| link.label.clone()));
            let mut url = pending.get(&url_key).cloned().unwrap_or_else(|| part.links.get(index).map_or_else(String::new, |link| link.url.clone()));
            let label_response = properties::text(ui, &format!("Link label {}", index + 1), &mut label);
            let label_changed = label_response.changed();
            let url_changed = properties::text(ui, &format!("Link URL {}", index + 1), &mut url).changed();
            let remove = controls::button(ui, format!("Remove link {}", index + 1)).clicked();
            if remove || (label_changed || url_changed) && label.trim().is_empty() && url.trim().is_empty() {
                remove_link(part, pending, index);
                *error = None;
                return;
            }
            if label_changed || url_changed {
                match metadata_link(index, &label, &url, part, pending, rows) {
                    Ok(link) => {
                        if index <= part.links.len() {
                            let retain_label = label_response.has_focus() && label != link.label;
                            // Every earlier row is authored: edit in place or insert at this
                            // row's index, never append a link typed in a later row at index 0.
                            if index < part.links.len() {
                                part.links[index] = link;
                            } else {
                                part.links.insert(index, link);
                            }
                            // Keep the typed text in `pending` until the bounded session accepts
                            // the draft; the caller removes these keys only when replace is Ok.
                            pending.insert(label_key.clone(), label);
                            pending.insert(url_key.clone(), url);
                            applied.extend([url_key, ready_key]);
                            if !retain_label {
                                applied.push(label_key);
                            }
                            *error = None;
                        } else {
                            // Earlier rows are still blank or invalid. Stage the valid text so
                            // it stays with this row until those rows are completed.
                            pending.insert(label_key, label);
                            pending.insert(url_key, url);
                            pending.insert(ready_key, "1".into());
                            *error = None;
                        }
                    }
                    Err(reason) => {
                        pending.insert(label_key, label);
                        pending.insert(url_key, url);
                        pending.remove(&ready_key);
                        *error = Some(reason);
                    }
                }
            } else if !label_response.has_focus()
                && !pending.contains_key(&url_key)
                && pending.get(&label_key).is_some_and(|raw| part.links.get(index).is_some_and(|link| raw.trim() == link.label))
            {
                applied.push(label_key);
            }
        });
    }
    flush_staged_links(part, pending, applied, rows, error);
    // One unauthored row at a time keeps row indices aligned with the authored links.
    if controls::enabled_button(ui, rows < MAX_LINKS && pending_link_rows(pending) <= part.links.len(), "Add link").clicked() {
        pending.entry(link_key(rows, "label")).or_default();
        pending.entry(link_key(rows, "url")).or_default();
    }
}

/// Edit both bounds of one power input in one Apply/undo. Pending text is session UI,
/// never a native value; errors leave the previous authored range untouched. Applied keys
/// go to `applied` so the caller clears them only after the draft accepts the edit.
/// Unavailable inputs expose a text-only discard even when the exact symbol no longer resolves.
fn supply_ranges(
    ui: &mut egui::Ui,
    part: &mut PartDefinition,
    symbol: Option<&pcbcraft_engine::schematic::SymbolDefinition>,
    pending: &mut BTreeMap<String, String>,
    applied: &mut Vec<String>,
    error: &mut Option<String>,
) {
    use pcbcraft_engine::schematic::ElectricalType::PowerIn;
    let power_input =
        |id: &str| symbol.is_some_and(|symbol| symbol.pin_index(id).is_some_and(|index| symbol.pins()[index].electrical_type == PowerIn));
    let mut unavailable = Vec::new();
    for (key, text) in pending.iter() {
        if let Some((terminal, bound)) = key.strip_prefix("supply/").and_then(|rest| rest.rsplit_once('/'))
            && !power_input(terminal)
        {
            if unavailable.is_empty() {
                properties::section(ui, "Unapplied supply ranges");
            }
            let label = if bound == "min" { "minimum" } else { "maximum" };
            ui.label(format!("Terminal {terminal} {label}: {text:?}"));
            unavailable.push(key.clone());
        }
    }
    if !unavailable.is_empty() {
        ui.label("The exact power input is unavailable. Restore it to apply these edits, or discard the unapplied text.");
        if controls::button(ui, "Discard unavailable supply edits").clicked() {
            for key in unavailable {
                pending.remove(&key);
            }
        }
    }
    let pins = symbol.map_or(&[][..], |symbol| symbol.pins());
    if part.terminal_ratings.is_empty() && !pins.iter().any(|pin| pin.electrical_type == PowerIn) {
        return;
    }
    controls::collapsing(ui, "supply_ranges", "Device supply ranges", false, None, |ui| {
        ui.label("Enter volts or SI-prefixed voltages. Leave either bound blank when unknown.");
        for pin in pins.iter().filter(|pin| pin.electrical_type == PowerIn) {
            let id = &pin.number;
            ui.push_id(id, |ui| {
                let name = pin.name.as_ref().map_or_else(|| id.clone(), |name| format!("{name} ({id})"));
                ui.strong(name);
                let range = part.supply_range(id);
                let min = supply_input(ui, pending, id, "min", "Minimum (V)", range.and_then(|range| range.supply_min.as_ref()));
                let max = supply_input(ui, pending, id, "max", "Maximum (V)", range.and_then(|range| range.supply_max.as_ref()));
                if pending.contains_key(&min.0) || pending.contains_key(&max.0) {
                    ui.horizontal(|ui| {
                        if controls::button(ui, "Apply range").clicked() {
                            match part.set_supply_range(id, &min.1, &max.1) {
                                Ok(()) => {
                                    applied.extend([min.0.clone(), max.0.clone()]);
                                    *error = None;
                                }
                                Err(reason) => *error = Some(reason),
                            }
                        }
                        if controls::button(ui, "Reset range").clicked() {
                            pending.remove(&min.0);
                            pending.remove(&max.0);
                            *error = None;
                        }
                    });
                }
            });
        }
        // Authored ranges are independent of pending text and never removed on source loss.
        let unavailable: Vec<_> = part.terminal_ratings.keys().filter(|id| !power_input(id)).cloned().collect();
        for id in unavailable {
            ui.push_id(&id, |ui| {
                ui.label(format!("Exact power input {id} unavailable."));
                if controls::button(ui, "Remove authored range").clicked() {
                    *error = part.set_supply_range(&id, "", "").err();
                }
            });
        }
    });
}

/// Keep uncommitted bound text distinct from category field IDs and from a stored zero.
fn supply_input(
    ui: &mut egui::Ui,
    pending: &mut BTreeMap<String, String>,
    id: &str,
    bound: &str,
    label: &str,
    current: Option<&TypedValue>,
) -> (String, String) {
    let key = format!("supply/{id}/{bound}");
    let current = current.map(TypedValue::display).unwrap_or_default();
    let mut text = pending.get(&key).cloned().unwrap_or_else(|| current.clone());
    if properties::text(ui, label, &mut text).changed() {
        if text == current {
            pending.remove(&key);
        } else {
            pending.insert(key.clone(), text.clone());
        }
    }
    (key, text)
}

/// The primary quantity is chosen only among the exact selected category's bounded fields.
fn primary_value_form(ui: &mut egui::Ui, part: &mut PartDefinition, catalog: &Catalog) {
    if let Some(binding) = &mut part.category
        && let Ok(category) = catalog.category(&binding.definition)
    {
        let mut primary = binding.primary_value.clone().unwrap_or_default();
        let mut options = vec![("", "None".into())];
        options.extend(
            category
                .fields
                .iter()
                .filter(|(_, field)| matches!(field.value_type, FieldType::Quantity { .. }))
                .map(|(id, field)| (id.as_str(), field.name.clone())),
        );
        properties::choice(ui, "Value field", ui.scope_id().with("primary_value"), &mut primary, &options);
        binding.primary_value = (!primary.is_empty()).then_some(primary);
    }
}
/// Typed values are applied through the existing category parser; missing values remain absent.
fn typed_fields(
    ui: &mut egui::Ui,
    category: &Category,
    values: &mut BTreeMap<String, TypedValue>,
    pending: &mut BTreeMap<String, String>,
    error: &mut Option<String>,
    title: &str,
) {
    controls::collapsing(ui, title, title, false, None, |ui| {
        for (id, field) in &category.fields {
            ui.push_id(id, |ui| {
                let current = values.get(id).map(TypedValue::display).unwrap_or_default();
                let mut text = pending.get(id).cloned().unwrap_or_else(|| current.clone());
                if properties::text(ui, &field.name, &mut text).changed() {
                    if text == current {
                        pending.remove(id);
                    } else {
                        pending.insert(id.clone(), text.clone());
                    }
                }
                if pending.contains_key(id) {
                    ui.horizontal(|ui| {
                        if controls::button(ui, "Apply value").clicked() {
                            let value = if text.trim().is_empty() { Ok(None) } else { field.parse_input(&text).map(Some) };
                            match value {
                                Ok(value) => {
                                    if let Some(value) = value {
                                        values.insert(id.clone(), value);
                                    } else {
                                        values.remove(id);
                                    }
                                    pending.remove(id);
                                    *error = None;
                                }
                                Err(reason) => *error = Some(format!("{}: {reason}", field.name)),
                            }
                        }
                        if controls::button(ui, "Reset value").clicked() {
                            pending.remove(id);
                            *error = None;
                        }
                    });
                }
            });
        }
    });
}
/// Choose physical packages independently of schematic symbols. When a symbol is present,
/// each pad is explicitly assigned or marked unconnected; geometry never infers a mapping.
/// Pending alignment stays with the package while its model remains bound.
/// Retained assignments to removed pads remain visible until explicitly removed during review.
#[allow(clippy::too_many_arguments)]
fn package_form(
    ui: &mut egui::Ui,
    scope: &str,
    part: &mut PartDefinition,
    doc: &mut Document,
    catalog: &Catalog,
    browse: &mut Option<ReferenceField>,
    applied: &mut Vec<String>,
    import_step: &mut bool,
) -> Option<pin_map::Action> {
    ui.horizontal_wrapped(|ui| {
        ui.strong("Footprints");
        if controls::enabled_button(ui, part.packages.len() < 64, "Add footprint…").clicked()
            && let Some(package) = (1..=64).map(|n| format!("package-{n}")).find(|id| !part.packages.contains_key(id))
        {
            *browse = Some(ReferenceField::NewPackage { package });
        }
        if controls::enabled_button(ui, doc.package.is_some(), "Remove footprint").clicked() {
            if let Some(id) = doc.package.take() {
                part.packages.remove(&id);
            }
            doc.selected_pad = None;
            doc.package_map_cache = None;
        }
    });
    if doc.package.as_ref().is_none_or(|id| !part.packages.contains_key(id)) {
        doc.package = part.packages.keys().next().cloned();
    }
    let mut chosen = doc.package.clone().unwrap_or_default();
    let options: Vec<_> = part.packages.iter().map(|(id, p)| (id.as_str(), p.name.clone())).collect();
    if options.len() > 1 {
        properties::choice(ui, "Package", ui.scope_id().with("package_choice"), &mut chosen, &options);
    }
    if doc.package.as_ref() != Some(&chosen) {
        doc.selected_pad = None;
        doc.footprint_camera = Default::default();
    }
    doc.package = (!chosen.is_empty()).then_some(chosen.clone());
    // Unapplied alignment text survives switching packages. It is dropped only when its package
    // is removed or no longer binds a library model, so nothing is left that cannot be applied.
    doc.pending.retain(|key, _| {
        let Some((package, _)) = key.strip_prefix("model/").and_then(|rest| rest.rsplit_once('/')) else { return true };
        part.packages.get(package).is_some_and(|package| matches!(package.model, Some(ModelBinding::Library { .. })))
    });
    let Some(package) = part.packages.get_mut(&chosen) else {
        return pin_map::cancel_button(ui, doc, &format!("{scope}:pin_map"));
    };
    let scope = format!("{scope}:package:{chosen}");
    let footprint = reference_name(catalog, Some(&package.footprint), Kind::Footprint);
    if pcbcraft_chrome::part_form::reference(ui, "Footprint", &footprint, false, &format!("{scope}:footprint"))
        == pcbcraft_chrome::part_form::ReferenceAction::Browse
    {
        *browse = Some(ReferenceField::Footprint { package: chosen.clone() });
    }
    let mut name_edited = false;
    let focus = std::mem::take(&mut doc.focus_package);
    controls::named_collapsing(ui, "package_details", "Package details", false, None, format!("{scope}:details"), |ui| {
        if properties::text(ui, "Name", &mut package.name).changed() {
            name_edited = true;
        }
    });
    if focus {
        ui.scroll_to_cursor(Some(egui::Align::Min));
    }
    model_form(ui, &scope, &chosen, package, catalog, browse, &mut doc.pending, applied, &mut doc.error, import_step);
    let footprint = catalog.footprint(&package.footprint.library, &package.footprint.id, package.footprint.revision);
    let symbol = part.symbol.as_ref().and_then(|r| catalog.symbol(&r.library, &r.id, r.revision));
    let (Some(footprint), Some(symbol)) = (footprint, symbol) else {
        return pin_map::cancel_button(ui, doc, &format!("{scope}:pin_map"));
    };
    properties::section(ui, "Pin mapping");
    if name_edited {
        doc.package_map_cache = None;
    }
    let session_revision = doc.session.revision();
    let cache = match doc.package_map_cache.take() {
        Some(cache) if cache.matches(session_revision, &chosen, &symbol, &footprint) => cache,
        _ => PackageMapCache::build(session_revision, &chosen, &symbol, &footprint, package),
    };
    // Keep the first assignment controls visible while the map is still being built.
    let map_scope = format!("{scope}:pin_map");
    let action = if cache.review.is_clean() {
        pin_map::form(ui, &map_scope, doc, &chosen, || package.pin_map(&symbol, &footprint), catalog.generation())
    } else {
        pin_map::cancel_button(ui, doc, &map_scope)
    };
    if !cache.review.is_clean() {
        let summary =
            format!("Map review ({} {})", cache.review.total_findings, if cache.review.total_findings == 1 { "finding" } else { "findings" });
        controls::collapsing(ui, "package_map_review", &summary, true, None, |ui| {
            let error_color = pcbcraft_chrome::Tokens::get().error;
            for finding in &cache.review.findings {
                ui.colored_label(error_color, &finding.message);
            }
            if let Some(notice) = cache.review.truncated_notice.as_deref() {
                ui.colored_label(error_color, notice);
            }
        });
    }
    if doc.selected_pad.as_ref().is_some_and(|pad| !cache.footprint_pad_set.contains(pad) && !cache.removed.contains(pad)) {
        doc.selected_pad = None;
    }
    let mut edited = name_edited;
    pcbcraft_chrome::part_form::mapping(ui, &cache.pads, &mut doc.selected_pad, |ui, pad| {
        if cache.removed.contains(pad) {
            ui.horizontal(|ui| {
                ui.label("Removed pad");
                let response = controls::button(ui, "Remove assignment");
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("Remove assignment for pad {pad}")));
                if response.clicked() {
                    for pads in package.mapping.values_mut() {
                        pads.retain(|p| p != pad);
                    }
                    package.mapping.retain(|_, pads| !pads.is_empty());
                    package.unconnected_pads.retain(|p| p != pad);
                    edited = true;
                }
            });
            return;
        }
        let mut terminal = cache.pad_terminal.get(pad).cloned().unwrap_or_default();
        let before = terminal.clone();
        let selected = cache.option_labels.get(terminal.as_str()).map(String::as_str).unwrap_or("Unassigned");
        let current = cache.option_terminals.iter().position(|id| *id == terminal).and_then(|index| cache.options.get(index));
        let handle = format!("{scope}:pad:{pad}");
        let mut choice = pcbcraft_chrome::filter_choice::FilterChoice::new(ui.scope_id().with(pad), &cache.options)
            .selected_text(selected)
            .width(ui.available_width())
            .hint("Filter terminals")
            .named(&handle);
        if let Some(current) = current {
            choice = choice.current(current.key());
        }
        let shown = choice.show(ui);
        if let Some(id) = shown.picked.and_then(|index| cache.option_terminals.get(index)) {
            terminal = id.clone();
        }
        let response = shown.response;
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), format!("Terminal for pad {pad}")));
        if terminal != before {
            for pads in package.mapping.values_mut() {
                pads.retain(|p| p != pad);
            }
            package.mapping.retain(|_, pads| !pads.is_empty());
            package.unconnected_pads.retain(|p| p != pad);
            if terminal == "__nc" {
                package.unconnected_pads.push(pad.into());
                package.unconnected_pads.sort();
            } else if !terminal.is_empty() {
                let pads = package.mapping.entry(terminal).or_default();
                pads.push(pad.into());
                pads.sort();
            }
            edited = true;
        }
    });
    if !edited {
        doc.package_map_cache = Some(cache);
    }
    action
}

/// Text fields of a package's model alignment, in display order: label and pending-key suffix.
pub(crate) const ALIGNMENT_FIELDS: [(&str, &str); 6] = [
    ("Offset X", "offset_x"),
    ("Offset Y", "offset_y"),
    ("Offset Z", "offset_z"),
    ("Rotation X", "rotation_x"),
    ("Rotation Y", "rotation_y"),
    ("Rotation Z", "rotation_z"),
];

/// Bind a package to an exact model record, mark it as having no body, or leave it unbound.
/// Alignment text stays pending until it parses within the record limits, like supply ranges;
/// pending text for a package without a library binding is dropped, since there is nothing to align.
#[allow(clippy::too_many_arguments)]
fn model_form(
    ui: &mut egui::Ui,
    scope: &str,
    id: &str,
    package: &mut Package,
    catalog: &Catalog,
    browse: &mut Option<ReferenceField>,
    pending: &mut BTreeMap<String, String>,
    applied: &mut Vec<String>,
    error: &mut Option<String>,
    import_step: &mut bool,
) {
    let prefix = format!("model/{id}/");
    let scope = format!("{scope}:model");
    let unbound = package.model.is_none();
    if let Some(binding) = &package.model {
        let value = match binding {
            ModelBinding::Library { definition, .. } => reference_name(catalog, Some(definition), Kind::Model),
            ModelBinding::NoBody {} => "No body".into(),
        };
        match pcbcraft_chrome::part_form::reference(ui, "3D model", &value, true, &scope) {
            pcbcraft_chrome::part_form::ReferenceAction::Browse => *browse = Some(ReferenceField::Model { package: id.into() }),
            pcbcraft_chrome::part_form::ReferenceAction::Clear => package.model = None,
            _ => {}
        }
    }
    ui.horizontal_wrapped(|ui| {
        if unbound {
            ui.label("3D model");
            let fp = &package.footprint;
            if let Some(fp) = catalog.footprint(&fp.library, &fp.id, fp.revision)
                && let Some(link) = pcbcraft_engine::board::footprint_assets::default_step::read(&fp.assets, &fp.imported_body_models)
            {
                ui.label(format!("{} (footprint default)", link.model.id));
            }
            let response = controls::named_button(ui, true, "Browse…", format!("{scope}:browse"));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Choose 3d model"));
            if response.clicked() {
                *browse = Some(ReferenceField::Model { package: id.into() });
            }
        }
        if !cfg!(target_arch = "wasm32") && controls::named_button(ui, true, "Import STEP…", format!("{scope}:import")).clicked() {
            *import_step = true;
        }
        if package.model != Some(ModelBinding::NoBody {}) {
            let response = controls::named_button(ui, true, "No body", format!("{scope}:no_body"));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Mark the package as having no 3D body"));
            if response.clicked() {
                package.model = Some(ModelBinding::NoBody {});
            }
        }
    });
    let Some(ModelBinding::Library { alignment, .. }) = &mut package.model else {
        pending.retain(|key, _| !key.starts_with(&prefix));
        return;
    };
    let stored = alignment_values(*alignment);
    ui.label("Alignment: offsets in mm, rotations in degrees, turned about X, then Y, then Z.");
    let mut texts = Vec::with_capacity(ALIGNMENT_FIELDS.len());
    for ((label, field), current) in ALIGNMENT_FIELDS.iter().zip(stored) {
        let key = format!("{prefix}{field}");
        let mut text = pending.get(&key).cloned().unwrap_or_else(|| current.clone());
        if properties::named_text(ui, label, &mut text, format!("{scope}:{field}")).changed() {
            if text == current {
                pending.remove(&key);
            } else {
                pending.insert(key.clone(), text.clone());
            }
        }
        texts.push((key, text));
    }
    if !texts.iter().any(|(key, _)| pending.contains_key(key)) {
        return;
    }
    ui.horizontal(|ui| {
        if controls::named_button(ui, true, "Apply alignment", format!("{scope}:apply")).clicked() {
            match parse_alignment(&texts) {
                Ok(parsed) => {
                    *alignment = parsed;
                    applied.extend(texts.iter().map(|(key, _)| key.clone()));
                    *error = None;
                }
                Err(reason) => *error = Some(format!("3D model alignment: {reason}")),
            }
        }
        if controls::named_button(ui, true, "Reset alignment", format!("{scope}:reset")).clicked() {
            pending.retain(|key, _| !key.starts_with(&prefix));
            *error = None;
        }
    });
}

/// Parse the six alignment texts in [`ALIGNMENT_FIELDS`] order into the canonical alignment.
/// Bare lengths are millimetres; angles are reduced into one turn. Nothing is clamped.
pub(crate) fn parse_alignment(texts: &[(String, String)]) -> Result<Option<Alignment>, String> {
    let length = |index: usize| -> Result<i64, String> {
        let text = texts[index].1.trim();
        if text.is_empty() { Ok(0) } else { units::parse_length(text, units::Unit::Mm).map_err(|error| error.to_string()) }
    };
    let angle = |index: usize| parse_rotation_degrees(&texts[index].1);
    Alignment::new(PointNm { x_nm: length(0)?, y_nm: length(1)?, z_nm: length(2)? }, RotationMdeg { x: angle(3)?, y: angle(4)?, z: angle(5)? })
}

pub(crate) fn alignment_values(alignment: Option<Alignment>) -> [String; 6] {
    let offset = alignment.and_then(|a| a.offset).unwrap_or(PointNm { x_nm: 0, y_nm: 0, z_nm: 0 });
    let rotation = alignment.and_then(|a| a.rotation_mdeg).unwrap_or_default();
    [
        units::edit_label(offset.x_nm, units::Unit::Mm),
        units::edit_label(offset.y_nm, units::Unit::Mm),
        units::edit_label(offset.z_nm, units::Unit::Mm),
        format_rotation_degrees(rotation.x),
        format_rotation_degrees(rotation.y),
        format_rotation_degrees(rotation.z),
    ]
}

#[cfg(not(target_arch = "wasm32"))]
impl Document {
    /// Preview valid edits before Apply without committing the draft or bypassing validation.
    pub(crate) fn preview_binding(&self) -> Option<(Reference, Reference, Option<Alignment>)> {
        let Record::Part(part) = self.session.record() else { return None };
        let id = self.package.as_ref()?;
        let package = part.packages.get(id)?;
        let ModelBinding::Library { definition, alignment } = package.model.as_ref()? else { return None };
        let texts = ALIGNMENT_FIELDS
            .iter()
            .zip(alignment_values(*alignment))
            .map(|((_, field), fallback)| {
                let key = format!("model/{id}/{field}");
                let value = self.pending.get(&key).cloned().unwrap_or(fallback);
                (key, value)
            })
            .collect::<Vec<_>>();
        Some((definition.clone(), package.footprint.clone(), parse_alignment(&texts).unwrap_or(*alignment)))
    }
}
