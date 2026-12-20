//! Position orders proposals, never identifies owners. Build and validate the entire final
//! namespace before changing the session so cycles (including R1 ↔ R2) need no temporary IDs.
use super::*;
use crate::{Project, board::update};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl Session {
    pub(crate) fn reference_batch(&self, params: &Value) -> Result<(Value, Option<Project>), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params["board"].as_str())?;
        let choices = update::Baseline::current_choices(project);
        let mut footprints: Vec<_> = project.board.footprints().iter().collect();
        footprints.sort_by_key(|fp| (fp.bottom, fp.y_nm, fp.x_nm, fp.id));
        let mut seen = BTreeSet::new();
        let mut numbers = BTreeMap::new();
        let mut symbols = BTreeMap::<_, Vec<Value>>::new();
        for sheet in project.sheets.iter() {
            for symbol in sheet.symbols.iter() {
                symbols.entry(symbol.component).or_default().push(json!({"sheet":sheet.sheet_id,"symbol":symbol.id()}));
            }
        }
        let mut next = project.clone();
        let mut changes = Vec::new();
        for fp in footprints {
            let owner = fp.schematic_owner().ok_or_else(|| CommandError::Unavailable(format!("footprint-{} has no schematic counterpart", fp.id)))?;
            let part = project
                .components
                .get(&owner)
                .filter(|_| project.component_is_board_eligible(owner))
                .ok_or_else(|| CommandError::Unavailable(format!("footprint-{} is pending removal", fp.id)))?;
            if !seen.insert(owner)
                || !symbols.contains_key(&owner)
                || !project.board.mapping_valid(fp, &part.definition)
                || choices.get(&owner) != Some(&update::Package::from_footprint(fp))
            {
                return Err(CommandError::InvalidParams(format!("Incompatible component or terminal mapping for footprint-{}", fp.id)));
            }
            let prefix = part.definition.reference_prefix();
            let number = numbers.entry(prefix).or_insert(0_usize);
            *number += 1;
            let reference = format!("{prefix}{number}");
            schematic::check_reference(&reference).map_err(CommandError::InvalidParams)?;
            if part.reference() != reference {
                if part.designator_locked() {
                    return Err(CommandError::Unavailable(format!("{} has a locked designator", part.reference())));
                }
                changes.push(json!({"kind":"reference","part_instance":part.id(),"footprint":format!("footprint-{}",fp.id),
                    "symbols":symbols[&owner],"before":part.reference(),"after":reference}));
                Arc::make_mut(&mut next.components).get_mut(&owner).ok_or_else(|| CommandError::NotFound(part.id()))?.reference = reference;
            }
        }
        let mut before = BTreeSet::new();
        let mut after = BTreeSet::new();
        for (&id, part) in project.components.iter() {
            if !before.insert(part.reference()) || !after.insert(next.components[&id].reference()) {
                return Err(CommandError::InvalidParams(format!(
                    "Duplicate reference at {} ({} → {})",
                    part.id(),
                    part.reference(),
                    next.components[&id].reference()
                )));
            }
            if project.component_is_board_eligible(id) && !seen.contains(&id) {
                return Err(CommandError::NotFound(format!("{} has no placed counterpart", part.id())));
            }
        }
        let source = update::capture_source(project)?;
        let mut report =
            json!({"revision":self.revision(),"back_annotation_preview":{"project":target.project,"board":target.board,"changes":changes}});
        let mut digest = Sha256::new();
        digest.update(source.content_digest.as_bytes());
        digest.update(report.to_string());
        report["back_annotation_preview"]["token"] = json!(format!("{:x}", digest.finalize()));
        Self::invalidate_derived(Some(project), &mut next);
        if !changes.is_empty() {
            // Cross-references in labels can change even without a board baseline or net registry.
            // Compare authored names and all endpoints, not reference-derived display names.
            let before = project.electrical_connectivity();
            let after = next.electrical_connectivity();
            if before.unconnected != after.unconnected
                || before.nets.len() != after.nets.len()
                || (0..before.nets.len()).any(|i| before.net_names(i) != after.net_names(i) || !before.endpoints(i).eq(after.endpoints(i)))
            {
                return Err(CommandError::Unavailable("Renumbering would change schematic connectivity".into()));
            }
        }
        if let Some(accepted) = &project.board.baseline {
            // Do not accidentally accept an outstanding package, mapping or connectivity edit.
            let current = update::Baseline::proposed(project, &choices, source.clone()).map_err(CommandError::InvalidParams)?;
            if !update::preview(accepted, &current).map_err(CommandError::InvalidParams)?.is_noop() {
                return Err(CommandError::Unavailable("Resolve pending forward changes or incompatible mappings before renumbering".into()));
            }
            if !changes.is_empty() {
                // Only names follow the new references. Keep the accepted values, choices and
                // terminal sets, including any unrelated historical metadata.
                let renamed = update::Baseline::proposed(&next, &choices, source).map_err(CommandError::InvalidParams)?;
                let mut baseline = (**accepted).clone();
                for (id, state) in &mut baseline.components {
                    state.reference.clone_from(&renamed.components[id].reference);
                }
                if baseline.nets.len() != renamed.nets.len() {
                    return Err(CommandError::Unavailable("Renumbering would change accepted connectivity".into()));
                }
                for (old, new) in baseline.nets.iter_mut().zip(&renamed.nets) {
                    if old.terminals != new.terminals || old.names != new.names || old.origin != new.origin {
                        return Err(CommandError::Unavailable("Renumbering would change accepted connectivity".into()));
                    }
                    old.display_name.clone_from(&new.display_name);
                }
                // Only adopt the live format for copied net presentation (v4/v5).
                // Without it, live quantities can require less than the retained history.
                if renamed.nets.iter().any(|net| net.display_name.is_some()) {
                    baseline.format = renamed.format;
                }
                Arc::make_mut(&mut next.board).baseline = Some(Arc::new(baseline));
            }
        }
        if changes.is_empty() {
            return Ok((report, None));
        }
        crate::persistence::encode_documents(Arc::new(next.clone())).map_err(CommandError::InvalidParams)?;
        Ok((report, Some(next)))
    }

    pub(crate) fn apply_reference_batch(&mut self, params: &Value) -> Result<(), CommandError> {
        let (report, candidate) = self.reference_batch(params)?;
        if params["token"] != report["back_annotation_preview"]["token"] {
            return Err(CommandError::InvalidParams("Reference proposal changed; preview again".into()));
        }
        if let Some(next) = candidate {
            self.publish_change(Arc::new(next), self.revision());
        }
        Ok(())
    }
}
