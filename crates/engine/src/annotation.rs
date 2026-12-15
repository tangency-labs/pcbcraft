//! Reference designator proposals for existing schematic part instances.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    CommandError, MAX_REFERENCE_NUMBER, PartInstance, Point, Project, Session, SheetTarget,
    schematic::{SymbolPlacement, check_reference},
};

/// Preview schematic reference designators without publishing any edit.
pub const PREVIEW: &str = "annotate.preview";

mod apply;
pub use apply::APPLY;
pub(crate) use apply::ReviewedPreview;
pub(crate) mod options;
use options::Options;

#[cfg(test)]
mod duplicates_tests;
#[cfg(test)]
mod order_tests;
#[cfg(test)]
pub(crate) mod tests;

/// The parts a preview may rename. Every other part keeps and reserves its displayed reference.
#[derive(Debug)]
pub(crate) enum Scope {
    /// Every part in the project.
    Project,
    /// Parts with a unit on this sheet.
    Sheet(SheetTarget),
    /// These part instances, wherever their units are placed.
    Parts(BTreeSet<u64>),
}

impl Scope {
    /// The one sheet a sheet scope covers; the other scopes walk every page.
    fn sheet(&self) -> Option<SheetTarget> {
        match self {
            Self::Sheet(sheet) => Some(*sheet),
            Self::Project | Self::Parts(_) => None,
        }
    }

    /// Whether `part` may be renamed: a part scope admits only its listed parts.
    fn includes(&self, part: u64) -> bool {
        match self {
            Self::Parts(parts) => parts.contains(&part),
            Self::Project | Self::Sheet(_) => true,
        }
    }
}

/// Resolve a validated part-instance list. A part that is not in the project is refused, not
/// ignored, so a stale selection cannot silently shrink the scope.
fn part_scope(project: &Project, value: &Value) -> Result<Scope, CommandError> {
    let ids = crate::board::assignment::component_ids(value).ok_or_else(|| CommandError::InvalidParams("invalid part instance IDs".into()))?;
    match ids.iter().find(|id| !project.components.contains_key(id)) {
        Some(id) => Err(CommandError::NotFound(format!("unknown part instance component-{id}"))),
        None => Ok(Scope::Parts(ids.into_iter().collect())),
    }
}

/// One representative unit for the shared designator of a part instance.
struct Target<'a> {
    part: &'a PartInstance,
    unit: &'a SymbolPlacement,
    page: usize,
    at: Point,
    sheet: Uuid,
    /// Every sheet holding a unit of the part, in project order; its shared designator changes on all.
    sheets: Vec<Uuid>,
    occurrence: Uuid,
}

#[derive(Serialize)]
struct Row<'a> {
    #[serde(skip)]
    ordinal: u64,
    part_instance: String,
    symbol: String,
    sheet: Uuid,
    sheets: Vec<Uuid>,
    occurrence: Uuid,
    at: Point,
    locked: bool,
    current: &'a str,
    proposed: String,
}

/// A displayed reference shared by more than one physical part instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DuplicateReference {
    pub reference: String,
    pub part_instances: Vec<String>,
}

#[derive(Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
enum Finding<'a> {
    DuplicateReference { reference: &'a str, part_instances: Vec<String> },
    DuplicateLockedReference { reference: &'a str, part_instances: Vec<String> },
    NoAvailableReference { part_instance: String },
    StartCollision { part_instance: String, reference: String, sheet: Uuid },
}

#[derive(Serialize)]
struct Preview<'a> {
    rows: Vec<Row<'a>>,
    errors: Vec<Finding<'a>>,
}

/// List, in project order, every sheet holding a unit of `part`, including sheets outside a
/// narrower scope: Apply renames the shared designator of all its units. The part/unit index and
/// each sheet's sorted placements make this a binary search per placed unit and sheet.
fn part_sheets(project: &Project, part: u64) -> Vec<Uuid> {
    let symbols: Vec<u64> =
        project.units.range((part, String::new())..).take_while(|((owner, _), _)| *owner == part).map(|(_, symbol)| *symbol).collect();
    project
        .sheets
        .iter()
        .filter(|sheet| symbols.iter().any(|symbol| sheet.symbols.binary_search_by_key(symbol, |unit| unit.ordinal).is_ok()))
        .map(|sheet| sheet.sheet_id)
        .collect()
}

/// Choose the lowest-ID in-scope unit, then sort by Browser page, spatial key and stable part ID.
/// A part scope keeps every unit of a listed part, so its units stay together.
fn targets<'a>(project: &'a Project, scope: &Scope, options: &Options) -> Vec<Target<'a>> {
    let occurrences: BTreeMap<_, _> =
        project.occurrence_instances().sheet_occurrences.into_iter().map(|occurrence| (occurrence.definition, occurrence.id)).collect();
    #[cfg(test)]
    tests::count_work(|work| work.occurrences += occurrences.len());
    let sheets: BTreeMap<_, _> = project.sheets.iter().map(|sheet| (sheet.sheet_id, sheet)).collect();
    let mut representatives: BTreeMap<u64, Target<'_>> = BTreeMap::new();
    for (page, address) in project.page_order().into_iter().enumerate().filter(|(_, address)| scope.sheet().is_none_or(|scope| scope == *address)) {
        let (Some(sheet), Some(&occurrence)) = (sheets.get(&address.sheet), occurrences.get(&address.sheet)) else { continue };
        for unit in sheet.symbols.iter() {
            #[cfg(test)]
            tests::count_work(|work| work.units += 1);
            if scope.includes(unit.component)
                && representatives
                    .get(&unit.component)
                    .is_none_or(|target| (unit.unit_id(), unit.ordinal) < (target.unit.unit_id(), target.unit.ordinal))
                && let Some(part) = project.components.get(&unit.component)
            {
                representatives
                    .insert(unit.component, Target { part, unit, page, at: unit.position, sheet: sheet.sheet_id, sheets: Vec::new(), occurrence });
            }
        }
    }
    if project.sheets.len() <= 1 {
        for target in representatives.values_mut() {
            target.sheets.push(target.sheet);
        }
    } else if representatives.len() <= project.sheets.len() {
        for (&component, target) in &mut representatives {
            target.sheets = part_sheets(project, component);
        }
    } else {
        for sheet in project.sheets.iter() {
            for unit in sheet.symbols.iter() {
                if let Some(target) = representatives.get_mut(&unit.component)
                    && target.sheets.last() != Some(&sheet.sheet_id)
                {
                    target.sheets.push(sheet.sheet_id);
                }
            }
        }
    }
    let mut targets: Vec<_> = representatives.into_values().collect();
    for target in &mut targets {
        target.at = options.point(target.unit);
    }
    targets.sort_unstable_by_key(|target| {
        #[cfg(test)]
        tests::count_work(|work| work.sort_keys += 1);
        (target.page, options.key(target.at), target.part.ordinal)
    });
    targets
}

/// Reserve all visible names that won't be edited. With `reset_duplicates`, each duplicate group
/// treats locked claimants and out-of-scope claimants as fixed, even when the whole group is
/// outside the scope (Apply checks the entire project). Groups with
/// two or more locked claimants report `duplicate_locked_reference` and stay unchanged; groups
/// with two or more fixed claimants (for example one locked plus one out-of-scope, or two
/// out-of-scope claimants) report `duplicate_reference` and stay unchanged; when exactly one
/// claimant is fixed (locked or out-of-scope), that claimant keeps the reference rather than the
/// first claimant in annotation order; otherwise the first claimant in annotation order keeps it,
/// and only the remaining claimants in the group are renamed. Without `reset_duplicates`,
/// duplicates stay unchanged. Report any that involve the scope, plus all others if a proposed
/// rename would trigger Apply's project-wide uniqueness check. Proposals only change display names.
fn plan<'a>(targets: &[Target<'a>], parts: impl Iterator<Item = &'a PartInstance>, options: &Options) -> Preview<'a> {
    let mut occupied: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for part in parts {
        #[cfg(test)]
        tests::count_work(|work| work.references += 1);
        occupied.entry(part.reference()).or_default().push(part);
    }
    let target_rank: BTreeMap<_, _> = targets.iter().enumerate().map(|(rank, target)| (target.part.ordinal, rank)).collect();
    let mut errors = Vec::new();
    let mut to_rename = BTreeSet::new();
    if options.reset_duplicates {
        for (&reference, parts) in &occupied {
            if parts.len() <= 1 {
                continue;
            }
            let locked_count = parts.iter().filter(|part| !part.can_annotate_designator()).count();
            let fixed_count = parts.iter().filter(|part| !part.can_annotate_designator() || !target_rank.contains_key(&part.ordinal)).count();
            if locked_count >= 2 {
                errors.push(Finding::DuplicateLockedReference { reference, part_instances: parts.iter().map(|part| part.id()).collect() });
            } else if fixed_count >= 2 {
                errors.push(Finding::DuplicateReference { reference, part_instances: parts.iter().map(|part| part.id()).collect() });
            } else {
                let keeper = parts
                    .iter()
                    .find(|part| !part.can_annotate_designator() || !target_rank.contains_key(&part.ordinal))
                    .or_else(|| parts.iter().min_by_key(|part| target_rank.get(&part.ordinal).copied().unwrap_or(usize::MAX)))
                    .map(|part| part.ordinal);
                for part in parts {
                    if Some(part.ordinal) != keeper {
                        to_rename.insert(part.ordinal);
                    }
                }
            }
        }
    }
    let eligible = |part: &PartInstance| {
        if options.reset_duplicates {
            to_rename.contains(&part.ordinal)
        } else {
            part.can_annotate_designator()
                && occupied.get(part.reference()).is_some_and(|parts| parts.len() == 1)
                && (options.renumber_unlocked || part.reference().strip_prefix(part.definition.reference_prefix()) == Some("?"))
        }
    };
    let mut reserved: BTreeSet<_> = if options.reset_duplicates {
        occupied.keys().map(|&reference| reference.to_owned()).collect()
    } else {
        occupied
            .iter()
            .filter(|(_, parts)| !matches!(parts.as_slice(), [only] if target_rank.contains_key(&only.ordinal) && eligible(only)))
            .map(|(&reference, _)| reference.to_owned())
            .collect()
    };
    let mut cursors = BTreeMap::new();
    let mut explicit = BTreeMap::new();
    // Claim each explicit first reference before any automatic allocation. Kept references
    // and another eligible sheet/prefix with the same explicit literal still cause a conflict.
    if !options.sheets.is_empty() {
        for target in targets {
            let part = target.part;
            if !eligible(part) {
                continue;
            }
            let Some(settings) = options.sheets.get(&target.sheet) else { continue };
            let Some(start) = settings.start else { continue };
            let prefix = part.definition.reference_prefix();
            if let std::collections::btree_map::Entry::Vacant(entry) = cursors.entry((Some(target.sheet), prefix)) {
                let cursor = entry.insert(start);
                explicit.insert(part.ordinal, reserve_reference(prefix, &settings.suffix, cursor, true, &mut reserved));
            }
        }
    }
    let mut rows = Vec::with_capacity(targets.len());
    let mut numbering_errors = Vec::new();
    for target in targets {
        #[cfg(test)]
        tests::count_work(|work| work.rows += 1);
        let part = target.part;
        let mut proposed = part.reference().to_owned();
        if eligible(part) {
            let prefix = part.definition.reference_prefix();
            let settings = options.sheets.get(&target.sheet);
            let suffix = settings.map_or("", |settings| settings.suffix.as_str());
            let key = (settings.map(|_| target.sheet), prefix);
            let result = explicit
                .remove(&part.ordinal)
                .unwrap_or_else(|| reserve_reference(prefix, suffix, cursors.entry(key).or_insert(1), false, &mut reserved));
            match result {
                Ok(Some(reference)) => proposed = reference,
                Ok(None) => numbering_errors.push(Finding::NoAvailableReference { part_instance: part.id() }),
                Err(reference) => numbering_errors.push(Finding::StartCollision { part_instance: part.id(), reference, sheet: target.sheet }),
            }
        }
        rows.push(Row {
            ordinal: part.ordinal,
            part_instance: part.id(),
            symbol: target.unit.id(),
            sheet: target.sheet,
            sheets: target.sheets.clone(),
            occurrence: target.occurrence,
            at: target.at,
            locked: part.designator_locked(),
            current: part.reference(),
            proposed,
        });
    }
    if !options.reset_duplicates {
        // Even an eligible part can get its current number back. Apply skips validation for a no-op.
        let has_renames = rows.iter().any(|row| row.current != row.proposed);
        for (&reference, parts) in &occupied {
            if parts.len() > 1 && (has_renames || parts.iter().any(|part| target_rank.contains_key(&part.ordinal))) {
                errors.push(Finding::DuplicateReference { reference, part_instances: parts.iter().map(|part| part.id()).collect() });
            }
        }
    }
    errors.extend(numbering_errors);
    Preview { rows, errors }
}

/// Reserve the next valid free name. An explicit start must itself be available; later numbers
/// skip conflicts. The prefix and suffix stay fixed, so length cannot improve as numbers grow.
fn reserve_reference(
    prefix: &str,
    suffix: &str,
    cursor: &mut usize,
    strict_start: bool,
    reserved: &mut BTreeSet<String>,
) -> Result<Option<String>, String> {
    while *cursor <= MAX_REFERENCE_NUMBER {
        #[cfg(test)]
        tests::count_work(|work| work.probes += 1);
        let number = *cursor;
        *cursor += 1;
        let reference = format!("{prefix}{number}{suffix}");
        if check_reference(&reference).is_err() {
            return Ok(None);
        }
        if reserved.insert(reference.clone()) {
            return Ok(Some(reference));
        }
        if strict_start {
            return Err(reference);
        }
    }
    Ok(None)
}

/// Produce the same proposal from a resolved scope and settings for review and publication.
fn draft<'a>(project: &'a Project, scope: &Scope, options: &Options) -> Preview<'a> {
    plan(&targets(project, scope, options), project.components.values(), options)
}

impl Session {
    /// Resolve the catalog-validated sheet or part-instance scope and options at the current
    /// revision. The two scopes exclude each other. Omitted scope means the whole project,
    /// regardless of the active sheet. The returned revision is preview-only and grants no
    /// Apply authority. Only the separate session-local token authorizes Apply; replacing it
    /// does not touch the authored snapshot or history.
    pub(super) fn preview_annotation(&mut self, params: &Value) -> Result<Value, CommandError> {
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let scope = match (params.get("sheet").and_then(Value::as_str), params.get("part_instances")) {
            (Some(_), Some(_)) => return Err(CommandError::InvalidParams("annotation scope takes `sheet` or `part_instances`, not both".into())),
            (Some(sheet), None) => Scope::Sheet(project.resolve_sheet(Some(sheet))?),
            (None, Some(parts)) => part_scope(&project, parts)?,
            (None, None) => Scope::Project,
        };
        let options = params.get("options").map(options::parse).transpose().map_err(CommandError::InvalidParams)?.unwrap_or_default();
        options.check_scope(&project, scope.sheet())?;
        let revision = self.revision();
        let token = crate::fresh_id()?;
        let reply = json!({"revision":revision, "token":token, "annotation_preview":draft(&project, &scope, &options)});
        self.annotation_preview = Some(ReviewedPreview { token, revision, scope, options, project });
        Ok(reply)
    }
}
