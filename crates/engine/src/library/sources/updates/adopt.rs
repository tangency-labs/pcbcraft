//! Prepare one all-or-nothing edit for a selection of library updates that keep every connection.
use super::{Catalog, Inventory, Key, Kind, inspect_revision};
use crate::library::parts::ModelBinding;
use crate::library::sources::{ResolvedPart, symbol_digest};
use crate::{CommandError, Project, Session, board::assignment::component_ids, part_instances::Selection, schematic::SymbolDefinition};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
};

/// A generic part keeps its exact dependency closure, and also replaces the drawing pin when its
/// new revision names a redrawn symbol; a plain symbol replaces its drawing pin.
enum Replacement {
    Part(Selection, Option<Arc<SymbolDefinition>>),
    Symbol(Arc<SymbolDefinition>),
}

/// Validate the same selected roots for preview and apply. Only apply publishes the prepared
/// snapshot through the normal project transaction and undo path.
pub(in crate::library::sources) fn run(session: &mut Session, params: &Value, apply: bool) -> Result<Value, CommandError> {
    let project = session.project.as_deref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
    session.check_revision(params)?;
    let ids = component_ids(&params["instances"]).ok_or_else(|| CommandError::InvalidParams("Select unique component IDs.".into()))?;
    let (mut candidate, changes) = prepare(project, session.libraries(), ids).map_err(CommandError::InvalidParams)?;
    session.libraries().pin_git(Some(project), &mut candidate, true).map_err(CommandError::InvalidParams)?;
    let project_id = project.id();
    let catalog_generation = session.libraries().generation();
    let mut digest = Sha256::new();
    digest.update(json!([project_id, session.revision(), changes]).to_string());
    digest.update(candidate.local_library.encode().map_err(CommandError::InvalidParams)?);
    let preview = format!("{:x}", digest.finalize());
    if apply {
        if params["preview"] != preview {
            return Err(CommandError::InvalidParams("Library adoption no longer matches the reviewed changes; preview again.".into()));
        }
        session.change(candidate)?;
    }
    Ok(
        json!({"project":project_id,"revision":session.revision(),"catalog_generation":catalog_generation,"preview":preview,"applied":apply,"changes":changes}),
    )
}

/// Derive an immutable replacement plan before touching even a candidate snapshot. Reject the
/// entire batch if a selection cannot be adopted or if its final project pins disagree.
fn prepare(project: &Project, catalog: &Catalog, mut ids: Vec<u64>) -> Result<(Project, Vec<Value>), String> {
    let catalog = &*project.library_updates(catalog)?;
    let inventory = Inventory::from_project(project)?;
    let pinned_models = project.pinned_models();
    let mut replacements = BTreeMap::new();
    let mut changes = Vec::new();
    // Many instances usually share a few pinned roots; discover each root once, as `inspect` does.
    let mut discoveries: BTreeMap<Key, Value> = BTreeMap::new();
    ids.sort_unstable();
    for id in ids {
        let instance = project.components.get(&id).ok_or_else(|| format!("No part instance component-{id}."))?;
        let key = if let Some(selection) = &instance.part {
            let part = &selection.resolved.definition;
            Key { library: part.library.clone(), kind: Kind::Part, id: part.id.clone(), revision: part.revision }
        } else {
            let symbol = &instance.definition;
            Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() }
        };
        let discovery: &Value = match discoveries.entry(key.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let pinned = inventory.item(entry.key()).ok_or("Missing pinned update root.")?;
                entry.insert(inspect_revision(&inventory, pinned, catalog))
            }
        };
        let invalid = |reason: &str| format!("{} ({}): {reason}", instance.reference(), instance.id());
        if discovery["status"] != "Update available" {
            return Err(invalid(discovery["diagnostic"].as_str().or_else(|| discovery["status"].as_str()).unwrap_or("No update available.")));
        }
        let target = inventory.latest_key(&key, catalog).ok_or("No loaded revision to adopt.")?;
        let loaded = catalog.item(target)?;
        if let Some(existing) = inventory.item(target)
            && existing.canonical != loaded.canonical
        {
            return Err(invalid("Candidate content conflicts with another project pin at that address."));
        }
        let (replacement, fields) = if let Some(selection) = &instance.part {
            let part = loaded.part().ok_or("The candidate is not a generic part.")?;
            let old = &selection.resolved;
            let resolved = &keep_pinned_models(old, catalog.resolve_part(&part.reference())?);
            let symbol = redrawn_symbol(old, resolved).map_err(|reason| invalid(&reason))?;
            if !same_connections(old, resolved) {
                return Err(invalid(
                    "The update changes part semantics or exact dependencies; only the name, a redrawn symbol and the packages' 3D models may change.",
                ));
            }
            let models = changed_models(old, resolved).map_err(|reason| invalid(&reason))?;
            if selection.manufacturer.is_some() {
                return Err(invalid("The orderable selection names the old exact generic part revision; it cannot be carried forward."));
            }
            let mut next = selection.clone();
            next.resolved = Arc::new(resolved.clone());
            next.validate().map_err(|reason| invalid(&reason))?;
            let mut fields = changed_text([("name", &old.definition.name, &part.name)]);
            fields.extend(models);
            if let Some(symbol) = &symbol {
                let before = &instance.definition;
                fields.extend(changed_text([("symbol_name", &before.name, &symbol.name), ("default_value", &before.value, &symbol.value)]));
            }
            (Replacement::Part(next, symbol), fields)
        } else {
            let next = loaded.symbol().ok_or("The candidate is not a symbol.")?;
            let old = &instance.definition;
            if let Some(reason) = old.connection_change(&next) {
                return Err(invalid(&format!("The update changes connections: {reason}.")));
            }
            if let Some(part) = metadata_change(old, &next) {
                return Err(invalid(&format!("The update changes {part}; only the drawing, name and default value may change.")));
            }
            let fields = changed_text([("name", &old.name, &next.name), ("default_value", &old.value, &next.value)]);
            (Replacement::Symbol(next), fields)
        };
        let drawing_changed = matches!(&replacement, Replacement::Symbol(next) | Replacement::Part(_, Some(next))
            if drawing_changed(&instance.definition, next));
        let mut change = json!({"part_instance":instance.id(),"reference":instance.reference(),"from":key,"to":target,
            "digest":discovery["latest_digest"],"fields":fields,"drawing_changed":drawing_changed});
        if let Replacement::Part(_, Some(symbol)) = &replacement {
            // The part digest covers only the part document. Binding the redrawn symbol's content
            // into the preview makes Apply refuse a different drawing loaded at the same address.
            change["symbol_digest"] = json!(symbol_digest(symbol)?);
        }
        if let Replacement::Part(next, _) = &replacement {
            // The same holds for the content of a model record that this update newly pins.
            let pinned = instance.part.as_ref().map(|part| &part.resolved.models);
            let records: Vec<_> =
                next.resolved.models.iter().filter(|(reference, _)| pinned.is_none_or(|pinned| !pinned.contains_key(*reference))).collect();
            // Another part may pin that address with other content. The model storage compares addresses
            // only, so it would keep the old record's choices and bytes even if this edit releases it.
            if let Some((model, _)) =
                records.iter().find(|(reference, record)| pinned_models.get(*reference).is_some_and(|pinned| pinned.as_ref() != record.as_ref()))
            {
                return Err(invalid(&format!(
                    "The project already uses a different 3D model at {}/{} r{}.",
                    model.library, model.id, model.revision
                )));
            }
            if !records.is_empty() {
                let records: Vec<_> = records.into_iter().map(|(_, record)| record.as_ref()).collect();
                change["models_digest"] = json!(format!("{:x}", Sha256::digest(json!(records).to_string())));
            }
        }
        changes.push(change);
        replacements.insert(id, replacement);
    }

    let mut candidate = project.clone();
    let components = Arc::make_mut(&mut candidate.components);
    let mut drawings = BTreeMap::new();
    for (id, replacement) in replacements {
        let component = components.get_mut(&id).ok_or("Part instance disappeared during preparation.")?;
        match replacement {
            Replacement::Part(selection, symbol) => {
                component.part = Some(selection);
                if let Some(symbol) = symbol {
                    component.definition = symbol.clone();
                    drawings.insert(id, symbol);
                }
            }
            Replacement::Symbol(symbol) => {
                component.definition = symbol.clone();
                drawings.insert(id, symbol);
            }
        }
    }
    if !drawings.is_empty() {
        for sheet in Arc::make_mut(&mut candidate.sheets) {
            if sheet.symbols.iter().any(|placement| drawings.contains_key(&placement.component)) {
                for placement in Arc::make_mut(&mut sheet.symbols) {
                    if let Some(symbol) = drawings.get(&placement.component) {
                        placement.definition = symbol.clone();
                    }
                }
            }
        }
    }
    Inventory::from_project(&candidate)?;
    Ok((candidate, changes))
}

/// Whether two revisions of a part differ only in what adoption reviews on its own: the name, the
/// symbol revision and the packages' 3D models. The record format follows its content (a bound
/// model needs a newer one), so it is not a difference either.
fn same_connections(old: &ResolvedPart, next: &ResolvedPart) -> bool {
    let mut comparable = (*next.definition).clone();
    comparable.format.clone_from(&old.definition.format);
    comparable.name.clone_from(&old.definition.name);
    comparable.revision = old.definition.revision;
    comparable.symbol.clone_from(&old.definition.symbol);
    for (id, package) in &mut comparable.packages {
        if let Some(before) = old.definition.packages.get(id) {
            package.model.clone_from(&before.model);
        }
    }
    comparable == *old.definition && next.category == old.category && next.footprints == old.footprints
}

/// The candidate with every model record the old part already pins. A model address names one
/// immutable record, so an update neither swaps it for another one loaded at that address nor
/// drops it when no library holds it any more. Records the candidate does not bind stay out.
fn keep_pinned_models(old: &ResolvedPart, next: &ResolvedPart) -> ResolvedPart {
    let mut kept = next.clone();
    for reference in next.definition.packages.values().filter_map(|package| package.model.as_ref().and_then(ModelBinding::definition)) {
        if let Some(record) = old.models.get(reference) {
            kept.models.insert(reference.clone(), record.clone());
        }
    }
    kept
}

/// The before/after text of every package whose 3D model or its alignment differs, or whose unchanged
/// model was not loaded when the part was placed and now is, so that the part gains its body. Refuses a
/// changed binding whose model record is neither pinned nor loaded: the project could not pin
/// that record, so the part would lose its body.
fn changed_models(old: &ResolvedPart, next: &ResolvedPart) -> Result<Vec<Value>, String> {
    let mut changes = Vec::new();
    for (id, package) in &next.definition.packages {
        let before = old.definition.packages.get(id).and_then(|package| package.model.as_ref());
        let model = package.model.as_ref().and_then(ModelBinding::definition);
        if before == package.model.as_ref() {
            if model.is_some_and(|model| next.models.contains_key(model) && !old.models.contains_key(model)) {
                let text = model_text(before);
                changes.push(json!({"field":"model","package":id,"before":format!("{text} (not loaded)"),"after":text}));
            }
            continue;
        }
        if let Some(model) = model
            && !next.models.contains_key(model)
        {
            return Err(format!("The update's 3D model for package {id} is not loaded: {}/{} r{}.", model.library, model.id, model.revision));
        }
        changes.push(json!({"field":"model","package":id,"before":model_text(before),"after":model_text(package.model.as_ref())}));
    }
    Ok(changes)
}

/// A package's 3D model as review text: its exact revision, with the alignment when it has one.
fn model_text(model: Option<&ModelBinding>) -> String {
    match model {
        None => "none".into(),
        Some(ModelBinding::NoBody {}) => "no body".into(),
        Some(ModelBinding::Library { definition, alignment }) => {
            let mut text = format!("{}/{} r{}", definition.library, definition.id, definition.revision);
            let Some(alignment) = alignment else { return text };
            if let Some(offset) = alignment.offset {
                let [x, y, z] = [offset.x_nm, offset.y_nm, offset.z_nm].map(|nm| nm as f64 / 1e6);
                text.push_str(&format!(", offset {x}, {y}, {z} mm"));
            }
            if let Some(rotation) = alignment.rotation_mdeg {
                let [x, y, z] = [rotation.x, rotation.y, rotation.z].map(|mdeg| f64::from(mdeg) / 1e3);
                text.push_str(&format!(", rotation {x}, {y}, {z}°"));
            }
            text
        }
    }
}

/// The symbol a newer part revision brings when it names a newer revision of the same symbol
/// that only redraws it, `None` when both revisions name the same exact symbol, or why the
/// symbol change can't be adopted. A redrawn
/// symbol must keep every connection and all metadata, exactly as a symbol-only update must; the
/// caller still checks the rest of the part with [`same_connections`].
fn redrawn_symbol(old: &ResolvedPart, next: &ResolvedPart) -> Result<Option<Arc<SymbolDefinition>>, String> {
    let (Some(before), Some(after)) = (&old.symbol, &next.symbol) else {
        return if old.symbol == next.symbol { Ok(None) } else { Err("The update adds or removes the part's symbol.".into()) };
    };
    if before == after {
        return Ok(None);
    }
    if before.library != after.library || before.id != after.id {
        return Err("The update replaces the part's symbol with a different one.".into());
    }
    if after.revision() <= before.revision() {
        return Err("The update returns the part's symbol to an older revision.".into());
    }
    if let Some(reason) = before.connection_change(after) {
        return Err(format!("The update changes connections: {reason}."));
    }
    if let Some(part) = metadata_change(before, after) {
        return Err(format!("The update changes {part}; only the drawing, name and default value may change."));
    }
    Ok(Some(after.clone()))
}

/// Which part of the definition outside its connections and drawing differs, or `None` when only
/// the revision, format, name or default value does. Attribution includes the symbol's own
/// `source`. Expects definitions that passed [`SymbolDefinition::connection_change`], so their
/// pins pair up. Even a default change leaves the instance's already-authored value alone.
fn metadata_change(old: &SymbolDefinition, next: &SymbolDefinition) -> Option<&'static str> {
    let same_pin_names = old.pins.iter().map(|pin| &pin.name).eq(next.pins.iter().map(|pin| &pin.name));
    let parts = [
        (same_pin_names, "pin names"),
        (old.reference_prefix == next.reference_prefix, "the reference prefix"),
        (old.defaults == next.defaults, "the default fields"),
        (old.category == next.category, "the category"),
        (old.swap_groups == next.swap_groups, "the swap groups"),
        (old.simulation == next.simulation, "the simulation model"),
        (old.provenance == next.provenance && old.source == next.source, "the attribution"),
    ];
    parts.into_iter().find_map(|(same, part)| (!same).then_some(part))
}

/// Whether the symbol looks different on the sheet: its strokes, or a pin's lead and labels.
fn drawing_changed(old: &SymbolDefinition, next: &SymbolDefinition) -> bool {
    old.units
        .iter()
        .zip(&next.units)
        .any(|(old, next)| old.drawing != next.drawing || !old.pins.iter().map(|pin| &pin.appearance).eq(next.pins.iter().map(|pin| &pin.appearance)))
}

/// Include only text that actually changes; exact from/to pins describe a revision-only update.
fn changed_text<const N: usize>(fields: [(&str, &String, &String); N]) -> Vec<Value> {
    fields
        .into_iter()
        .filter(|(_, before, after)| before != after)
        .map(|(field, before, after)| json!({"field":field,"before":before,"after":after}))
        .collect()
}
