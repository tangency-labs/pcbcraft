//! Fork and apply project-local footprint variants to one part instance without editing any external library.
use super::{Key, Kind, Reference, ResolvedPart, inventory::Inventory};
use crate::{CommandError, Session, board::footprint_delta, part_groups::part_instance_key, part_instances::Selection};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

/// Validate and optionally apply a project-local footprint variant to one part instance.
/// The draft's `forked_footprint` origin must be the footprint the instance uses now; a draft
/// without one is refused, as its geometry may come from any footprint.
/// Native part instances with an orderable MPN must clear that selection first; accepted
/// native parts derive a project-local part revision that preserves symbol, category,
/// fixed parameters, mappings and unrelated packages.
pub(super) fn run(session: &mut Session, params: &Value, apply: bool) -> Result<Value, CommandError> {
    let project = session.project.as_deref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
    if apply || params.get("expected_revision").is_some() {
        session.check_revision(params)?;
    }
    let instance_id = params
        .get("part_instance")
        .and_then(Value::as_str)
        .and_then(part_instance_key)
        .ok_or_else(|| CommandError::InvalidParams("Unknown part instance ID".into()))?;
    let instance = project.components.get(&instance_id).ok_or_else(|| CommandError::NotFound("Unknown part instance ID".into()))?;
    let item_value = params.get("item").ok_or_else(|| CommandError::InvalidParams("A footprint authoring item is required.".into()))?;
    let item_bytes = serde_json::to_vec(item_value).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    let item = crate::authoring::Item::decode(&item_bytes).map_err(CommandError::InvalidParams)?;
    if item.kind != crate::authoring::Kind::Footprint {
        return Err(CommandError::InvalidParams("Project-only variants apply only to footprint items.".into()));
    }
    let mut derived = item.export_project_footprint(&project.asset_payloads).map_err(CommandError::InvalidParams)?;

    let placement = project.board.footprint_for_part_instance(instance.ordinal);
    let effective_assignments = project.effective_package_assignments();
    let assignment = effective_assignments.get(&instance.ordinal);
    if let Some(placement) = placement {
        if placement.library.is_none() || placement.mapping.is_none() {
            return Err(CommandError::InvalidParams(
                "Legacy marker footprints without a pinned native package cannot receive a local footprint variant.".into(),
            ));
        }
        if placement.locked {
            return Err(CommandError::InvalidParams("Unlock the footprint before applying a local footprint variant.".into()));
        }
        if !assignment.is_some_and(|assignment| placement.key().as_ref() == Some(&assignment.key())) {
            return Err(CommandError::InvalidParams(
                "Placed footprint and current package choice differ; reconcile the pending board update before applying a local footprint variant."
                    .into(),
            ));
        }
    }
    let assignment = assignment.ok_or_else(|| CommandError::Unavailable("Part instance has no pinned native footprint to customize.".into()))?;
    if let Some(placement) = placement
        && (placement.mapping.as_ref() != Some(&assignment.mapping) || placement.unconnected_pads != assignment.unconnected_pads)
    {
        return Err(CommandError::InvalidParams(
            "Placed footprint and package assignment have different terminal maps; reconcile the pending board update before applying a local footprint variant."
                .into(),
        ));
    }
    let pinned = project
        .assignment_definition(&assignment.key())
        .cloned()
        .ok_or_else(|| CommandError::Unavailable("Pinned footprint definition is unavailable.".into()))?;
    if let Some(placement) = placement
        && project.board.definition_for(placement) != Some(pinned.as_ref())
    {
        return Err(CommandError::InvalidParams("Placed footprint definition disagrees with the pinned package choice.".into()));
    }

    match &item.forked_footprint {
        None => {
            return Err(CommandError::InvalidParams(
                "This footprint draft has no fork origin; start a new Edit copy from the placed footprint before applying a Project-only footprint variant."
                    .into(),
            ));
        }
        Some(origin) if origin.library != pinned.library || origin.id != pinned.id || origin.revision != pinned.revision => {
            return Err(CommandError::InvalidParams(
                "This footprint draft is stale because the part instance's footprint changed; fork the current footprint again.".into(),
            ));
        }
        Some(_) => {}
    }

    let old_pads: BTreeSet<&str> = pinned.pads.iter().map(|pad| pad.number.as_str()).collect();
    let new_pads: BTreeSet<&str> = derived.pads.iter().map(|pad| pad.number.as_str()).collect();
    if old_pads != new_pads {
        return Err(CommandError::InvalidParams(
            "Project-only footprint variants must preserve exact pad identities; add, remove or renumber pads through an explicit part/mapping edit."
                .into(),
        ));
    }

    let local_library = format!("project-{}", project.id().simple());
    derived.library = local_library.clone();
    derived.id = format!("footprint-{}", crate::fresh_id()?.simple());
    derived.revision = 1;
    derived.source.reference = fork_reference(&pinned.library, &pinned.id, pinned.revision, &derived.source.reference);
    derived.validate().map_err(CommandError::InvalidParams)?;
    let derived = Arc::new(derived);

    let origin_footprint = Key { library: pinned.library.clone(), kind: Kind::Footprint, id: pinned.id.clone(), revision: pinned.revision };
    let local_footprint = Key { library: derived.library.clone(), kind: Kind::Footprint, id: derived.id.clone(), revision: derived.revision };

    let (derived_selection, origin_part, local_part, package) = if let Some(selection) = &instance.part {
        if selection.manufacturer.is_some() {
            return Err(CommandError::InvalidParams(
                "Clear the orderable manufacturer part selection before applying a Project-only footprint variant.".into(),
            ));
        }
        let package_id =
            selection.package.as_deref().ok_or_else(|| CommandError::InvalidParams("Part instance has no selected native package.".into()))?;
        let old_part_footprint = selection
            .resolved
            .footprints
            .get(package_id)
            .ok_or_else(|| CommandError::InvalidParams("Selected package has no pinned native geometry.".into()))?;
        if old_part_footprint.key() != pinned.key() {
            return Err(CommandError::InvalidParams("Placed footprint does not match the pinned native package.".into()));
        }

        let old_part = &selection.resolved.definition;
        let mut derived_part = old_part.as_ref().clone();
        derived_part.library = local_library;
        derived_part.id = format!("part-{}", crate::fresh_id()?.simple());
        derived_part.revision = 1;
        derived_part.source.reference = fork_reference(&old_part.library, &old_part.id, old_part.revision, &old_part.source.reference);
        let target_package = derived_part
            .packages
            .get_mut(package_id)
            .ok_or_else(|| CommandError::InvalidParams("Selected package is missing from the part definition.".into()))?;
        target_package.footprint = Reference { library: derived.library.clone(), id: derived.id.clone(), revision: derived.revision };
        derived_part.validate().map_err(CommandError::InvalidParams)?;

        let mut footprints = selection.resolved.footprints.clone();
        footprints.insert(package_id.to_owned(), derived.clone());
        let derived_resolved = Arc::new(ResolvedPart {
            definition: Arc::new(derived_part),
            symbol: selection.resolved.symbol.clone(),
            category: selection.resolved.category.clone(),
            footprints,
            models: selection.resolved.models.clone(),
            reviewed_digest: None,
        });
        let next_selection = Selection {
            resolved: derived_resolved,
            package: selection.package.clone(),
            manufacturer: None,
            requirements: selection.requirements.clone(),
        };
        next_selection.validate().map_err(CommandError::InvalidParams)?;

        let origin_key = Key { library: old_part.library.clone(), kind: Kind::Part, id: old_part.id.clone(), revision: old_part.revision };
        let local_key = Key {
            library: next_selection.resolved.definition.library.clone(),
            kind: Kind::Part,
            id: next_selection.resolved.definition.id.clone(),
            revision: next_selection.resolved.definition.revision,
        };
        (Some(next_selection), Some(origin_key), Some(local_key), Some(package_id.to_owned()))
    } else {
        crate::library::parts::mapping::validate(&assignment.mapping, &assignment.unconnected_pads, &instance.definition, &derived)
            .map_err(CommandError::InvalidParams)?;
        (None, None, None, None)
    };

    let delta = if let Some(placement) = placement {
        let comparison = footprint_delta::compare(&project.board, placement, &pinned, &derived, None).map_err(|error| match error {
            CommandError::CapExceeded(_) => CommandError::CapExceeded(format!(
                "The {} loose-end row limit was exceeded. Restore pad contacts or reroute affected copper before retrying; no partial report was returned.",
                footprint_delta::MAX_LOOSE_ENDS
            )),
            other => other,
        })?;
        Some(serde_json::to_value(comparison).map_err(|error| CommandError::InvalidParams(error.to_string()))?)
    } else {
        None
    };
    let project_id = project.id();
    let instance_key = instance.id();
    let reference = instance.reference().to_owned();
    let placement_id = placement.map(|fp| format!("footprint-{}", fp.id));

    let mut next_assignment = assignment.clone();
    next_assignment.library = derived.library.clone();
    next_assignment.definition = derived.id.clone();
    next_assignment.definition_revision = derived.revision;

    let mut candidate = project.clone();
    if let Some(next_selection) = derived_selection {
        let component = Arc::make_mut(&mut candidate.components)
            .get_mut(&instance_id)
            .ok_or_else(|| CommandError::NotFound("Unknown part instance ID".into()))?;
        component.part = Some(next_selection);
    }
    if candidate.board_target().is_some() {
        let board = Arc::make_mut(&mut candidate.board);
        if placement.is_some() {
            board.replace_reviewed_footprint(next_assignment, derived.clone()).map_err(CommandError::InvalidParams)?;
        } else {
            board.definitions.insert(derived.key(), derived.clone());
            board.assignments.insert(instance_id, next_assignment);
        }
        let used = board.used_package_keys();
        board.definitions.retain(|key, _| used.contains(key));
    } else {
        let packages = Arc::make_mut(&mut candidate.schematic_packages);
        packages.definitions.insert(derived.key(), derived.clone());
        packages.assignments.insert(instance_id, next_assignment);
        let used: BTreeSet<_> = packages.assignments.values().map(crate::board::assignment::Assignment::key).collect();
        packages.definitions.retain(|key, _| used.contains(key));
    }

    if let Some(baseline) = &candidate.board.baseline {
        baseline.validate_assets(&candidate).map_err(CommandError::InvalidParams)?;
    }
    crate::part_instances::storage::validate_project(&candidate).map_err(CommandError::InvalidParams)?;
    Inventory::from_project(&candidate).map_err(CommandError::InvalidParams)?;
    // Count the actual saved set, including shared definitions, baseline pins and retained assets.
    // The encoder also validates the derived dependency closure and collects its STEP references.
    crate::persistence::encode_documents(Arc::new(candidate.clone())).map_err(CommandError::InvalidParams)?;

    if apply {
        session.change(candidate)?;
    } else {
        session.prepare_change_with_relocated_anchors(candidate, &std::collections::BTreeMap::new())?;
    }

    Ok(json!({
        "project": project_id,
        "revision": session.revision(),
        "applied": apply,
        "part_instance": instance_key,
        "reference": reference,
        "footprint": placement_id,
        "origin_footprint": origin_footprint,
        "local_footprint": local_footprint,
        "origin_part": origin_part,
        "local_part": local_part,
        "package": package,
        "delta": delta,
    }))
}

/// Record the origin address and revision inside the bounded 2048-byte single-line reference.
pub(super) fn fork_reference(origin_library: &str, origin_id: &str, origin_revision: u32, existing: &str) -> String {
    let prefix = format!("Fork of {origin_library}/{origin_id} r{origin_revision}");
    let trimmed = existing.trim();
    let already_prefixed = trimmed == prefix || trimmed.strip_prefix(&prefix).is_some_and(|rest| rest.starts_with(';'));
    let combined = if trimmed.is_empty() {
        prefix
    } else if already_prefixed {
        trimmed.to_owned()
    } else {
        format!("{prefix}; {trimmed}")
    };
    truncate_utf8(&combined, 2048)
}

/// Trim a UTF-8 string on a character boundary so single-line metadata limits are always met.
fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.trim().to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value.get(..end).unwrap_or_default().trim().to_owned()
}

#[cfg(test)]
mod tests;
