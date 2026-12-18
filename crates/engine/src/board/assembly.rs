//! Assembly outputs: a per-part BOM, a grouped BOM and a placement file, generated from one
//! project snapshot for one physical board, for Base or one named [`variants`] build.
//! A variant's fitted choice replaces Base DNP below. Its field overrides and substituted parts
//! replace the Base cells of the parts they name (see [`Variant::effective`]), so they also decide
//! which parts share a grouped row; a variant with substituted parts adds a Substitution and an
//! Electrical suitability column, which say each substitution is mapping-compatible only and that
//! its electrical suitability is not verified. A not-fitted part keeps its overrides but stays
//! DNP, out of the grouped quantities and out of the placement file.
//!
//! The BOM counts physical part instances, so a multi-unit part is one row. It lists every part
//! that belongs on the board (not `exclude_from_board`) and is not `exclude_from_bom`, placed or
//! not. Do-not-populate parts stay in the per-part BOM marked `DNP` and are left out of the grouped
//! quantities and the placement file. The placement file lists the placed parts with a schematic
//! owner that are populated and not `exclude_from_position_files`, in the generic
//! `viewed_from_top` frame of [`super::origin::Frame::place`]. When the request names an
//! assembly profile the board adopts, each row instead carries that revision's bottom-side
//! convention and centroid and rotation corrections, computed by the same function as
//! [`super::assembly_profile::PREVIEW_ASSEMBLY_PROFILE`]'s affected rows.
//!
//! Every file is UTF-8 CSV with CRLF line ends, RFC 4180 quoting (only cells holding a comma,
//! a double quote or a line break are quoted) and rows in natural reference order. A cell a
//! spreadsheet would read as a formula gets a leading single quote (see [`cell`]).
use super::{
    Footprint,
    assembly_profile::AssemblyProfile,
    assignment::Assignment,
    fabrication::{Archive, Manifest, Output, file_part, mm},
    origin::Resolved,
    view::BoardView,
};
use crate::{CommandError, Project, Session, schematic::PartInstance};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
};
use variants::{MAPPING_COMPATIBLE, NOT_VERIFIED, SUBSTITUTION_COLUMNS, Variant};

/// Generate the BOM and placement files of a board, for Base or one variant, without editing it.
pub const EXPORT_ASSEMBLY: &str = "pcb.export_assembly";

/// Standard fields with their own columns, after Manufacturer and MPN.
const NAMED: [(&str, &str); 2] = [("datasheet", "Datasheet"), ("description", "Description")];
/// The header of the column that shows each part's `pcbcraft:tolerance`.
const TOLERANCE_HEADER: &str = "Tolerance";
const REQUIRED_TOLERANCE_HEADER: &str = "Required Tolerance";
/// The header and cell text of the column marking BOM-only parts (present only when any exist).
const BOM_ONLY_HEADER: &str = "BOM Only";
const BOM_ONLY_VALUE: &str = "Yes";
/// Standard fields that are the Manufacturer and MPN columns.
const ORDERING: [&str; 2] = ["manufacturer", "manufacturer_part_number"];

/// The suggested archive name uses the same build stem as its members.
pub fn archive_name(project: &Project, variant: Option<&Variant>) -> String {
    format!("{}-assembly.zip", stem(project, variant))
}

pub(crate) fn stem(project: &Project, variant: Option<&Variant>) -> String {
    format!("{}{}", file_part(&project.name), variant_suffix(project, variant))
}

/// Only disambiguate names that collide on a case-insensitive filesystem.
/// A literal ~ in either name becomes an underscore in file_part, so an
/// authored name can never impersonate a generated suffix.
pub(crate) fn variant_suffix(project: &Project, variant: Option<&Variant>) -> String {
    let Some(variant) = variant else { return String::new() };
    let part = file_part(&variant.name);
    let mut collisions =
        project.assembly_variants().iter().filter(|other| other.id != variant.id && file_part(&other.name).eq_ignore_ascii_case(&part)).peekable();
    let mut suffix = format!("-{part}");
    if collisions.peek().is_some() {
        let id = variant.id.simple().to_string();
        let short = &id[24..];
        let shared = collisions.any(|other| other.id.simple().to_string().ends_with(short));
        suffix.push('~');
        suffix.push_str(if shared { &id } else { short });
    }
    suffix
}

impl Session {
    /// Generate the addressed board's BOM, grouped BOM and placement file without editing: for
    /// Base when `variant` is absent or null, else for that variant of the board. An unknown
    /// variant or one with stale choices is refused. An `assembly_profile` UUID applies that
    /// profile's revision adopted by the board to the placement rows; a profile the board has
    /// not adopted is refused. Without it the placement rows are the generic ones.
    pub fn export_assembly(&self, params: &Value) -> Result<Vec<Output>, CommandError> {
        self.assembly(params).map(|(_, files)| files)
    }

    /// Capture the same files and their manifest in one deterministic ZIP without editing.
    pub fn export_assembly_archive(&self, params: &Value) -> Result<Archive, CommandError> {
        Archive::new(&self.export_assembly(params)?).map_err(CommandError::Unavailable)
    }

    /// Return the file text, the resolved placement origin and the ZIP manifest's member records.
    pub(crate) fn assembly_report(&self, params: &Value) -> Result<Value, CommandError> {
        let (origin, files) = self.assembly(params)?;
        let manifest = Manifest::from_outputs(&files, false);
        Ok(json!({"files": files, "origin": origin, "manifest": manifest}))
    }

    /// Resolve the board, its placement origin, the build and the optional adopted profile, then
    /// generate the three files from that one snapshot. Edits nothing.
    fn assembly(&self, params: &Value) -> Result<(Resolved, Vec<Output>), CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let profile = match params.get("assembly_profile") {
            Some(value) => {
                let id = serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
                Some(view.adopted_profile(id).map_err(CommandError::InvalidParams)?)
            }
            None => None,
        };
        let origin = view.placement_origin().map_err(CommandError::Unavailable)?;
        let project = view.project();
        let variant = project.selected_variant(params)?;
        unsynchronized(project)?;
        let stem = stem(project, variant);
        let files = Tables::new(project, variant)?.files(&stem, origin, profile)?;
        Ok((origin, files))
    }
}

/// Refuse a board whose placed parts no longer match the schematic: the BOM would then list
/// parts the board does not carry, or packages it does not have. Update PCB resolves each.
pub(super) fn unsynchronized(project: &Project) -> Result<(), CommandError> {
    let reasons = pending_parts(project);
    if reasons.is_empty() {
        return Ok(());
    }
    Err(CommandError::Unavailable(format!(
        "The board does not match the schematic: {}. Apply Update PCB, then export the BOM and placement files again.",
        reasons.join("; ")
    )))
}

/// Why the board's parts differ from the schematic, one phrase per kind of difference, such as
/// `R2 removed from the schematic or kept off the board`. Empty when Update PCB would neither
/// remove a part nor change a package or pad map. Nets are not compared.
pub(super) fn pending_parts(project: &Project) -> Vec<String> {
    let assignments = project.package_assignments();
    let [mut removed, mut package, mut mapping] = [Vec::new(), Vec::new(), Vec::new()];
    for footprint in project.board.footprints() {
        let Some(owner) = footprint.schematic_owner() else { continue };
        let reference = footprint.reference_on(project).unwrap_or("?");
        if !project.component_is_board_eligible(owner) {
            removed.push(reference);
            continue;
        }
        let Some(wanted) = assignments.get(&owner) else { continue };
        match Assignment::from_placement(footprint) {
            Some(placed) if placed == *wanted => {}
            Some(placed) if placed.key() == wanted.key() => mapping.push(reference),
            _ => package.push(reference),
        }
    }
    // An accepted but unplaced part has no footprint to compare; its baseline says what is pending.
    for (id, accepted) in project.board.baseline.iter().flat_map(|baseline| &baseline.components) {
        if project.board.by_component.contains_key(id) {
            continue;
        }
        if !project.component_is_board_eligible(*id) {
            removed.push(accepted.reference.as_str());
        } else if accepted.package.is_some() && !assignments.contains_key(id) {
            // A cleared choice has no assignment for the loop below to compare.
            package.push(accepted.reference.as_str());
        }
    }
    for assignment in assignments.values() {
        if !project.board.by_component.contains_key(&assignment.component) && assignment.pending_update(project) {
            package.push(project.components.get(&assignment.component).map_or("?", PartInstance::reference));
        }
    }
    let mut reasons = Vec::new();
    for (references, reason) in [
        (removed, "removed from the schematic or kept off the board"),
        (package, "assigned a different package"),
        (mapping, "given a different pad map"),
    ] {
        if !references.is_empty() {
            reasons.push(format!("{} {reason}", natural_list(references)));
        }
    }
    reasons
}

/// The most custom-field cells one BOM may hold: 2048 parts with 2048 distinct custom fields.
const MAX_CUSTOM_CELLS: usize = 1 << 22;

/// Refuse a BOM whose custom columns would need more cells than any real one, before allocating.
fn custom_cell_budget(parts: usize, columns: usize) -> Result<(), CommandError> {
    if parts.saturating_mul(columns) <= MAX_CUSTOM_CELLS {
        return Ok(());
    }
    Err(CommandError::Unavailable(format!(
        "The BOM would have {columns} custom field columns for {parts} parts, more than {MAX_CUSTOM_CELLS} cells. Use fewer distinct custom field names."
    )))
}

fn natural_list(mut references: Vec<&str>) -> String {
    references.sort_by(|a, b| reference_order(a, b));
    references.join(", ")
}

/// Displayed references shared by more than one physical part instance in `project`.
pub(super) fn duplicated_references(project: &Project) -> BTreeSet<&str> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for part in project.components.values() {
        *counts.entry(part.reference()).or_insert(0) += 1;
    }
    counts.into_iter().filter(|(_, count)| *count > 1).map(|(reference, _)| reference).collect()
}

/// Refuse any ambiguous reference in `selected`: one that `duplicated` lists, because more than
/// one physical part of the project carries it. The refusal names every such reference in
/// natural order.
/// A text repeated in `selected` without a duplicated part reference behind it (such as two
/// board-only footprints both labelled `REF**`) is not a part reference to repair and passes.
pub(super) fn refuse_duplicate_references_with<'a>(
    duplicated: &BTreeSet<&str>,
    selected: impl IntoIterator<Item = &'a str>,
) -> Result<(), CommandError> {
    let ambiguous: BTreeSet<_> = selected.into_iter().filter(|reference| duplicated.contains(*reference)).collect();
    if ambiguous.is_empty() {
        return Ok(());
    }
    let references = natural_list(ambiguous.into_iter().collect());
    Err(CommandError::Unavailable(format!(
        "Duplicate references in the selected output: {references}. Repair duplicate references in Annotate (Reset duplicates only) before exporting."
    )))
}

/// One BOM row: its owning schematic component, its cells after the reference, its quantity, and
/// whether it is an attached BOM-only part rather than the schematic component itself.
struct Part<'s> {
    part: &'s PartInstance,
    cells: Vec<String>,
    quantity: usize,
    bom_only: bool,
}

/// One part of the BOM, unformatted.
pub(super) struct BomRow {
    /// The component's identity, as [`Footprint::schematic_owner`] names it.
    pub(super) ordinal: u64,
    pub(super) reference: String,
    /// Whether the exported build fits it.
    pub(super) fitted: bool,
    pub(super) quantity: usize,
    pub(super) bom_only: bool,
    /// Column header and raw text, in BOM column order.
    pub(super) cells: Vec<(String, String)>,
}

/// A BOM as raw cell text: the header, then one row per part or group.
pub(crate) struct Grid {
    pub(crate) header: Vec<String>,
    pub(crate) rows: Vec<Vec<String>>,
}

impl Grid {
    /// The CSV file of the module docs: RFC 4180 cells, formula-like cells guarded, CRLF.
    pub(crate) fn csv(&self) -> String {
        csv(std::iter::once(&self.header).chain(&self.rows).map(|row| row.iter().map(|text| cell(text)).collect::<Vec<_>>().join(",")))
    }
}

/// The three tables of one snapshot, sharing one column set. The BOM needs only the schematic;
/// the placement file also needs the board's placements and origin.
pub(crate) struct Tables<'a> {
    /// Parts that belong on the board, in natural reference order, as the exported build lists
    /// them (with the variant's overrides and substitutes).
    parts: Vec<Cow<'a, PartInstance>>,
    /// Whether a BOM part states a tolerance, which adds the Tolerance column after Description.
    tolerance: bool,
    /// Whether a BOM part with a selected manufacturer part has a tolerance requirement, which
    /// adds the Required Tolerance column after Tolerance.
    required: bool,
    /// Whether any listed component carries attached BOM-only parts, which adds the BOM Only column.
    bom_only: bool,
    /// Custom field columns: lower-case name to its header, the spelling first seen.
    custom: BTreeMap<String, String>,
    /// Manufacturer, MPN and Note headers for each alternate rank any BOM part lists, after MPN.
    alternates: Vec<String>,
    /// Each part's placement; board-only placements have no part.
    placed: BTreeMap<u64, &'a Footprint>,
    /// Each part's package name: its package choice's definition, else a legacy placement's.
    footprints: BTreeMap<u64, String>,
    /// The exported variant; none exports Base.
    variant: Option<&'a Variant>,
    /// Displayed references shared by more than one physical part instance in the project.
    duplicated: BTreeSet<&'a str>,
    /// Whether a listed part is substituted, which adds the substitution columns.
    substituted: bool,
}

impl<'a> Tables<'a> {
    /// Collect the parts, columns and packages of `project` for Base or `variant`. With a
    /// variant, each part is listed as that build lists it ([`Variant::effective`]: Base, then its
    /// substitute, then its field overrides), and a substituted part adds the substitution
    /// columns. A project with no board has no placements, so its footprints come from the
    /// package choices alone.
    ///
    /// :raises: [`CommandError::Unavailable`] when [`Variant::effective`] cannot list a part (a
    /// substitute's library field the part cannot hold), or when the custom field cells exceed
    /// the table budget.
    pub(crate) fn new(project: &'a Project, variant: Option<&'a Variant>) -> Result<Self, CommandError> {
        let duplicated = duplicated_references(project);
        let mut parts: Vec<_> = project.components.values().filter(|part| !part.metadata.attributes.exclude_from_board).collect();
        parts.sort_by(|a, b| reference_order(a.reference(), b.reference()).then(a.ordinal.cmp(&b.ordinal)));
        let parts = parts
            .into_iter()
            .map(|part| variant.map_or(Ok(Cow::Borrowed(part)), |variant| variant.effective(part)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(CommandError::Unavailable)?;
        let substituted = variant.is_some_and(|variant| {
            parts.iter().any(|part| !part.metadata.attributes.exclude_from_bom && variant.substitutions.contains_key(&part.ordinal))
        });
        let bom_only = parts.iter().any(|part| !part.bom_parts.is_empty());
        let mut custom = BTreeMap::new();
        let mut bom_rows = 0usize;
        for part in &parts {
            if !part.metadata.attributes.exclude_from_bom {
                bom_rows += 1;
                for (id, field) in &part.metadata.fields {
                    if is_custom(id) {
                        custom.entry(field.name.to_lowercase()).or_insert_with(|| field.name.clone());
                    }
                }
            }
            for attached in &part.bom_parts {
                bom_rows += 1;
                for name in attached.fields.keys() {
                    custom.entry(name.to_lowercase()).or_insert_with(|| name.clone());
                }
            }
        }
        custom_cell_budget(bom_rows, custom.len())?;
        let listed = || parts.iter().filter(|part| !part.metadata.attributes.exclude_from_bom);
        let tolerance = listed().any(|part| tolerance(part).is_some() || required_tolerance(part).is_some());
        let required =
            listed().any(|part| part.part.as_ref().is_some_and(|selection| selection.manufacturer.is_some()) && required_tolerance(part).is_some());
        let ranks = listed().map(|part| part.alternates.len()).max().unwrap_or_default();
        let alternates: Vec<_> =
            (1..=ranks).flat_map(|rank| ["Manufacturer", "MPN", "Note"].map(|cell| format!("Alternate {rank} {cell}"))).collect();
        // Mark a custom header as in the component table until no fixed or earlier header is
        // written the same, comparing the cells as written (after the formula guard).
        let added = SUBSTITUTION_COLUMNS.iter().filter(|_| substituted);
        let mut headers: BTreeSet<_> = FIXED.iter().chain(added).map(|fixed| fixed.to_lowercase()).collect();
        if tolerance {
            headers.insert(TOLERANCE_HEADER.to_lowercase());
        }
        if required {
            headers.insert(REQUIRED_TOLERANCE_HEADER.to_lowercase());
        }
        if bom_only {
            headers.insert(BOM_ONLY_HEADER.to_lowercase());
        }
        headers.extend(alternates.iter().map(|header| header.to_lowercase()));
        for header in custom.values_mut() {
            while !headers.insert(cell(header).to_lowercase()) {
                header.push_str(CUSTOM_FIELD_MARK);
            }
        }
        let placed: BTreeMap<_, _> =
            project.board.footprints().iter().filter_map(|footprint| Some((footprint.schematic_owner()?, footprint))).collect();
        let mut footprints: BTreeMap<_, _> = project
            .effective_package_assignments()
            .into_values()
            .map(|assignment| {
                let name = project
                    .assignment_definition(&assignment.key())
                    .map_or_else(|| assignment.definition.clone(), |definition| definition.name.clone());
                (assignment.component, name)
            })
            .collect();
        for (owner, footprint) in &placed {
            footprints.entry(*owner).or_insert_with(|| {
                project.board.definition_for(footprint).map_or_else(|| footprint.definition.clone(), |definition| definition.name.clone())
            });
        }
        Ok(Self { parts, tolerance, required, bom_only, custom, alternates, placed, footprints, variant, duplicated, substituted })
    }

    /// Whether the exported build fits `part`: the variant's choice, else Base DNP.
    fn fitted(&self, part: &PartInstance) -> bool {
        self.variant.map_or(!part.metadata.attributes.do_not_populate, |variant| variant.fitted(part))
    }

    /// Refuse any ambiguous reference among `selected` parts in the output being generated.
    fn refuse_duplicate_references<'s>(&self, selected: impl IntoIterator<Item = &'s PartInstance>) -> Result<(), CommandError> {
        refuse_duplicate_references_with(&self.duplicated, selected.into_iter().map(PartInstance::reference))
    }

    /// The per-part BOM, grouped BOM and placement file; `profile` affects only the placement.
    /// Refuses ambiguous references among the parts included in any of the three files.
    fn files(&self, stem: &str, origin: Resolved, profile: Option<&AssemblyProfile>) -> Result<Vec<Output>, CommandError> {
        self.refuse_duplicate_references(self.parts.iter().map(Cow::as_ref).filter(|part| {
            !part.metadata.attributes.exclude_from_bom
                || !part.bom_parts.is_empty()
                || (self.fitted(part) && !part.metadata.attributes.exclude_from_position_files && self.placed.contains_key(&part.ordinal))
        }))?;
        Ok(vec![
            Output { name: format!("{stem}-BOM.csv"), contents: self.grid_unchecked(false).csv() },
            Output { name: format!("{stem}-BOM_Grouped.csv"), contents: self.grid_unchecked(true).csv() },
            Output { name: format!("{stem}-Placement.csv"), contents: self.placement(origin, profile) },
        ])
    }

    /// The per-part BOM, or the grouped BOM when `grouped`, refusing ambiguous references in the
    /// selected rows.
    pub(crate) fn grid(&self, grouped: bool) -> Result<Grid, CommandError> {
        self.check_bom_references(grouped)?;
        Ok(self.grid_unchecked(grouped))
    }

    /// Compare only fitted parts, but keep per-part rows so renumbered parts match by component
    /// ID. The comparison discards DNP rows before matching.
    fn comparison_grid(&self) -> Result<Grid, CommandError> {
        self.check_bom_references(true)?;
        Ok(self.grid_unchecked(false))
    }

    /// Refuse ambiguous references in BOM rows, ignoring unfitted parts for grouped output and
    /// comparisons but not for a per-part export.
    fn check_bom_references(&self, fitted_only: bool) -> Result<(), CommandError> {
        let selected = self
            .parts
            .iter()
            .map(Cow::as_ref)
            .filter(|part| (!part.metadata.attributes.exclude_from_bom || !part.bom_parts.is_empty()) && (!fitted_only || self.fitted(part)));
        self.refuse_duplicate_references(selected)
    }

    /// Every BOM row in natural reference order: each listed schematic component followed by any
    /// BOM-only parts attached to it. When `fitted_only` is true, not-fitted components and their
    /// attached BOM-only parts are omitted.
    fn listed_rows(&self, fitted_only: bool) -> Vec<Part<'_>> {
        let mut rows = Vec::new();
        for part in self.parts.iter().filter(|part| !fitted_only || self.fitted(part)) {
            if !part.metadata.attributes.exclude_from_bom {
                rows.push(self.bom_part(part));
            }
            for attached in &part.bom_parts {
                rows.push(self.attached_bom_part(part, attached));
            }
        }
        rows
    }

    /// Build the per-part or grouped BOM once references in the selected output have been checked.
    fn grid_unchecked(&self, grouped: bool) -> Grid {
        let bom = self.listed_rows(false);
        if grouped { self.grouped(&bom) } else { self.bom(&bom) }
    }

    /// The ordinals of the parts this build fits, also of those left out of the BOM.
    pub(super) fn fitted_parts(&self) -> std::collections::BTreeSet<u64> {
        self.parts.iter().filter(|part| self.fitted(part)).map(|part| part.ordinal).collect()
    }

    /// The parts of the per-part BOM with the cells that tell ordered parts apart, for formats
    /// that write the BOM themselves.
    pub(super) fn bom_rows(&self) -> Vec<BomRow> {
        let headers: Vec<_> = self.columns().map(str::to_owned).collect();
        self.listed_rows(false)
            .into_iter()
            .map(|Part { part, cells, quantity, bom_only }| BomRow {
                ordinal: part.ordinal,
                reference: part.reference().to_owned(),
                fitted: self.fitted(part),
                quantity,
                bom_only,
                cells: headers.iter().cloned().zip(cells).collect(),
            })
            .collect()
    }

    /// Value, Footprint, Manufacturer, MPN, the alternates' manufacturer, MPN and note by rank,
    /// then the named, tolerance and required tolerance (when the BOM has those columns) and
    /// custom field cells, then the substitution cells when the table has them.
    fn bom_part<'s>(&self, part: &'s PartInstance) -> Part<'s> {
        let field = |id: &str| part.metadata.fields.get(id).map_or("", |field| field.value.as_str()).to_owned();
        // Each custom name's first field, looked up once per column below.
        let mut named = BTreeMap::new();
        for (_, field) in part.metadata.fields.iter().filter(|(id, _)| is_custom(id)) {
            named.entry(field.name.to_lowercase()).or_insert(field.value.as_str());
        }
        let mut cells = vec![part.display_value().into_owned(), self.footprint(part)];
        cells.extend(ORDERING.iter().map(|id| field(id)));
        let ranked = part
            .alternates
            .iter()
            .map(|alternate| [alternate.manufacturer.clone(), alternate.mpn.clone(), alternate.note.clone().unwrap_or_default()]);
        cells.extend(ranked.chain(std::iter::repeat_with(<[String; 3]>::default)).take(self.alternates.len() / 3).flatten());
        cells.extend(NAMED.iter().map(|(id, _)| field(id)));
        if self.tolerance {
            cells.push(tolerance(part).unwrap_or_default());
        }
        if self.required {
            cells.push(required_tolerance(part).unwrap_or_default());
        }
        if self.bom_only {
            cells.push(String::new());
        }
        cells.extend(self.custom.keys().map(|name| named.get(name).copied().unwrap_or_default().to_owned()));
        if self.substituted {
            let substitute = self.variant.is_some_and(|variant| variant.substitutions.contains_key(&part.ordinal));
            cells.extend(if substitute { [MAPPING_COMPATIBLE, NOT_VERIFIED] } else { ["", ""] }.map(str::to_owned));
        }
        Part { part, cells, quantity: 1, bom_only: false }
    }

    /// Cells for one BOM-only part attached to `part`: Value, empty Footprint, Manufacturer, MPN,
    /// empty alternates, Datasheet, Description, empty tolerance columns, `BOM Only = Yes`, custom
    /// fields from the BOM-only part, and empty substitution cells.
    fn attached_bom_part<'s>(&self, part: &'s PartInstance, attached: &crate::part_instances::bom_parts::BomPart) -> Part<'s> {
        let mut named = BTreeMap::new();
        for (name, value) in &attached.fields {
            named.entry(name.to_lowercase()).or_insert(value.as_str());
        }
        let mut cells =
            vec![attached.value.clone(), String::new(), attached.manufacturer.clone().unwrap_or_default(), attached.mpn.clone().unwrap_or_default()];
        cells.extend(std::iter::repeat_with(String::new).take(self.alternates.len()));
        cells.push(attached.datasheet.clone().unwrap_or_default());
        cells.push(attached.description.clone().unwrap_or_default());
        if self.tolerance {
            cells.push(String::new());
        }
        if self.required {
            cells.push(String::new());
        }
        if self.bom_only {
            cells.push(BOM_ONLY_VALUE.to_owned());
        }
        cells.extend(self.custom.keys().map(|name| named.get(name).copied().unwrap_or_default().to_owned()));
        if self.substituted {
            cells.extend([String::new(), String::new()]);
        }
        Part { part, cells, quantity: attached.quantity as usize, bom_only: true }
    }

    fn footprint(&self, part: &PartInstance) -> String {
        self.footprints.get(&part.ordinal).cloned().unwrap_or_default()
    }

    /// The headers from Value through the custom fields; alternate columns only up to the most
    /// alternates a part lists, Tolerance only when a part states one, Required Tolerance only
    /// when a part with a selected manufacturer part has a requirement, then the substitution
    /// columns when the table has them.
    fn columns(&self) -> impl Iterator<Item = &str> {
        ["Value", "Footprint", "Manufacturer", "MPN"]
            .into_iter()
            .chain(self.alternates.iter().map(String::as_str))
            .chain(NAMED.iter().map(|(_, header)| *header))
            .chain(self.tolerance.then_some(TOLERANCE_HEADER))
            .chain(self.required.then_some(REQUIRED_TOLERANCE_HEADER))
            .chain(self.bom_only.then_some(BOM_ONLY_HEADER))
            .chain(self.custom.values().map(String::as_str))
            .chain(SUBSTITUTION_COLUMNS.into_iter().filter(|_| self.substituted))
    }

    /// The custom field columns' lower-case names, whatever marks their headers carry.
    pub(crate) fn custom_names(&self) -> impl Iterator<Item = &str> {
        self.custom.keys().map(String::as_str)
    }

    /// What each column of the per-part BOM holds, in order: for a custom field its name without
    /// the marks its header may carry.
    fn contents(&self) -> Vec<Contents> {
        let generated =
            4 + self.alternates.len() + NAMED.len() + usize::from(self.tolerance) + usize::from(self.required) + usize::from(self.bom_only);
        let custom = self.custom.iter().map(|(key, header)| {
            let mut name = header.as_str();
            while name.to_lowercase() != *key {
                let Some(unmarked) = name.strip_suffix(CUSTOM_FIELD_MARK) else { break };
                name = unmarked;
            }
            Contents::Custom(name.to_owned())
        });
        let notes = SUBSTITUTION_COLUMNS.iter().filter(|_| self.substituted).map(|_| Contents::Note);
        // Reference first, and DNP, Component ID and Quantity last.
        (0..=generated).map(|_| Contents::Generated).chain(custom).chain(notes).chain([const { Contents::Generated }; 3]).collect()
    }

    fn bom(&self, parts: &[Part]) -> Grid {
        let header = std::iter::once("Reference").chain(self.columns()).chain(["DNP", "Component ID", "Quantity"]).map(str::to_owned).collect();
        let rows = parts
            .iter()
            .map(|Part { part, cells, quantity, .. }| {
                let dnp = if self.fitted(part) { "" } else { "DNP" };
                std::iter::once(part.reference().to_owned())
                    .chain(cells.iter().cloned())
                    .chain([dnp.to_owned(), part.id(), quantity.to_string()])
                    .collect()
            })
            .collect();
        Grid { header, rows }
    }

    /// Populated parts with equal cells share a row; references keep their natural order. A
    /// reference with a comma has a row of its own, so that the references of a row can be told apart.
    fn grouped(&self, parts: &[Part]) -> Grid {
        type Group<'a> = (&'a [String], Vec<Cow<'a, str>>, usize);
        let mut groups: Vec<Group<'_>> = Vec::new();
        let mut index = BTreeMap::<&[String], usize>::new();
        // A leading backslash marks a single BOM-only owner: quantity cannot tell us how many
        // owners there are. Escape a literal leading backslash the same way.
        for Part { part, cells, quantity, bom_only } in parts.iter().filter(|part| self.fitted(part.part)) {
            if part.reference().contains(',') || (*bom_only && part.reference().starts_with('\\')) {
                let owner = if *bom_only { Cow::Owned(format!("\\{}", part.reference())) } else { Cow::Borrowed(part.reference()) };
                groups.push((cells, vec![owner], *quantity));
                continue;
            }
            match index.entry(cells.as_slice()) {
                Entry::Occupied(entry) => {
                    let group = &mut groups[*entry.get()];
                    if group.1.last().map(Cow::as_ref) != Some(part.reference()) {
                        group.1.push(Cow::Borrowed(part.reference()));
                    }
                    group.2 = group.2.saturating_add(*quantity);
                }
                Entry::Vacant(entry) => {
                    entry.insert(groups.len());
                    groups.push((cells, vec![Cow::Borrowed(part.reference())], *quantity));
                }
            }
        }
        let header = std::iter::once("References").chain(self.columns()).chain(["Quantity"]).map(str::to_owned).collect();
        let rows = groups
            .iter()
            .map(|(cells, references, quantity)| {
                std::iter::once(references.join(",")).chain(cells.iter().cloned()).chain([quantity.to_string()]).collect()
            })
            .collect();
        Grid { header, rows }
    }

    /// Placed, populated parts measured from the origin in millimeters, X right and Y up: the
    /// generic `viewed_from_top` rows, or with `profile` its convention and corrections, exactly
    /// as its adoption preview reports them.
    fn placement(&self, origin: Resolved, profile: Option<&AssemblyProfile>) -> String {
        let frame = origin.frame();
        let header = "Reference,Value,Footprint,X (mm),Y (mm),Rotation (deg),Side,Component ID".to_owned();
        let rows = self.parts.iter().filter(|part| self.fitted(part) && !part.metadata.attributes.exclude_from_position_files).filter_map(|part| {
            let footprint = self.placed.get(&part.ordinal)?;
            let placed = BoardView::profile_row(footprint, profile, frame);
            let side = if footprint.bottom { "bottom" } else { "top" };
            let row = [
                part.reference().to_owned(),
                part.display_value().into_owned(),
                self.footprint(part),
                mm(placed.at.x_nm, 4),
                mm(placed.at.y_nm, 4),
                placed.rotation.to_string(),
                side.to_owned(),
                part.id(),
            ];
            Some(row.iter().map(|text| cell(text)).collect::<Vec<_>>().join(","))
        });
        csv(std::iter::once(header).chain(rows))
    }
}

/// A part's `pcbcraft:tolerance` as percent text, from its library part selection.
/// The Tolerance cell: the rating of the part to order. With a selected manufacturer part
/// that is its specification (empty when it states none), never the requirement, so the cell
/// beside its MPN can't claim a tolerance the part doesn't have; otherwise the requirement.
fn tolerance(part: &PartInstance) -> Option<String> {
    let selection = part.part.as_ref()?;
    if selection.manufacturer.is_some() { selection.specified_tolerance() } else { selection.required_tolerance() }
}

/// The Required Tolerance cell: the effective requirement, shown beside a selected part's rating.
fn required_tolerance(part: &PartInstance) -> Option<String> {
    part.part.as_ref()?.required_tolerance()
}

/// What one column of a BOM holds.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Contents {
    /// A column PCBCraft names.
    Generated,
    /// A note about substituted parts, which does not describe the part itself.
    Note,
    /// The custom field of this name.
    Custom(String),
}

/// Added to a custom field's header that a fixed column already uses.
const CUSTOM_FIELD_MARK: &str = " (custom field)";

/// Whether a field ID is a custom field rather than one with a fixed column.
fn is_custom(id: &str) -> bool {
    !ORDERING.contains(&id) && !NAMED.iter().any(|(named, _)| *named == id)
}

/// Every fixed column header of the three files.
const FIXED: [&str; 11] =
    ["Reference", "References", "Value", "Footprint", "Manufacturer", "MPN", "Datasheet", "Description", "DNP", "Component ID", "Quantity"];

fn csv(lines: impl Iterator<Item = String>) -> String {
    lines.map(|line| line + "\r\n").collect()
}

/// RFC 4180: quote a cell that holds a comma, a double quote or a line break, doubling quotes.
/// A cell a spreadsheet would read as a formula (it starts with `=`, `+`, `-`, `@`, a tab or a
/// carriage return, CWE-1236) gets a leading single quote first. A plain decimal number, such
/// as a negative coordinate, is not a formula and keeps its sign. Authored text that already looks
/// guarded gets one more quote, so that taking one off always gives the authored text.
fn cell(text: &str) -> Cow<'_, str> {
    let text = guard(text);
    if text.contains([',', '"', '\r', '\n']) { format!("\"{}\"", text.replace('"', "\"\"")).into() } else { text }
}

/// Give a cell a spreadsheet would read as a formula, or that already looks guarded, a leading
/// single quote (see [`cell`]).
pub(crate) fn guard(text: &str) -> Cow<'_, str> {
    let formula = text.trim_start_matches('\'');
    if formula.starts_with(['=', '+', '-', '@', '\t', '\r']) && !is_number(formula) { format!("'{text}").into() } else { text.into() }
}

/// An optionally signed decimal number: digits with at most one interior decimal point.
fn is_number(text: &str) -> bool {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    whole.len() + fraction.len() > 0 && whole.bytes().chain(fraction.bytes()).all(|byte| byte.is_ascii_digit())
}

/// Order references naturally: digit runs compare as numbers and text runs as text, in order, so
/// R2 precedes R10, R1A falls between R1 and R2, and R1A2 precedes R1A10.
fn reference_order(a: &str, b: &str) -> Ordering {
    fn runs(mut rest: &str) -> impl Iterator<Item = &str> {
        std::iter::from_fn(move || {
            let digit = rest.chars().next()?.is_ascii_digit();
            let (run, tail) = rest.split_at(rest.find(|c: char| c.is_ascii_digit() != digit).unwrap_or(rest.len()));
            rest = tail;
            Some(run)
        })
    }
    let (mut runs_a, mut runs_b) = (runs(a), runs(b));
    loop {
        let order = match (runs_a.next(), runs_b.next()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(x), Some(y)) if x.starts_with(|c: char| c.is_ascii_digit()) && y.starts_with(|c: char| c.is_ascii_digit()) => {
                let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                x.len().cmp(&y.len()).then(x.cmp(y))
            }
            (Some(x), Some(y)) => x.cmp(y),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

pub mod bom;
pub mod drawing;
pub mod variants;

#[cfg(test)]
mod tests;
