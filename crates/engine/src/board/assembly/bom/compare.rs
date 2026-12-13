//! What changed between two BOMs of a project: two builds (Base or a variant), or the project now
//! and a per-part or grouped BOM file it saved earlier. Nothing is edited.
//!
//! Both sides are read the way the grouped BOM lists them: parts that are fitted, with parts of
//! equal cells sharing one line. A line on both sides can change its quantity or its designators;
//! a line on one side only was added or removed, unless its parts moved to a line the other side
//! lacks, which is one changed line that names the fields that differ. A part that only got
//! another designator is reported as renumbered, so it never reads as one part less and another
//! one more.
//!
//! Parts are matched by component ID, then by designator. Component IDs count up within a project,
//! so two copies edited apart can use one ID for different parts; an ID only matches when the
//! designators have the same letters.
use super::{
    super::{
        CUSTOM_FIELD_MARK, SUBSTITUTION_COLUMNS, guard, reference_order,
        variants::{MAPPING_COMPATIBLE, NOT_VERIFIED},
    },
    BomFile, Grid, Tables, VARIANT, stem,
};
use crate::{Command, CommandError, Param, ParamKind, Session, authoring::pin_table::parse_records};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// Compare the BOM of one build with another build's, or with a saved BOM file.
pub const COMPARE_BOM: &str = "project.compare_bom";
/// The longest saved BOM text a comparison reads.
pub const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
/// The most rows a comparison reads from a saved BOM, after its header.
const MAX_ROWS: usize = 100_000;
/// The most memory the cells of one side's parts may take. A short grouped file can name many
/// parts that each repeat its line's cells. The most cells a project's own BOM may have fit in half
/// of it, which leaves the rest for their text.
const MAX_CELL_BYTES: usize = 256 * 1024 * 1024;

pub(crate) const COMMAND: Command = Command {
    id: COMPARE_BOM,
    title: "Compare BOM",
    summary: "List what changed in the BOM between an earlier build and the build named by variant. The earlier build is before_variant (Base when absent) or, with before_bom, a per-part or grouped BOM file this project saved as CSV or TSV. Only fitted parts count, grouped as in the grouped BOM. Each entry of changes has a kind: added, removed, changed (other field values; fields lists column, before and after), quantity (same part, other count), designators (same part and count, other designators) or renumbered (same parts under new designators; renamed lists them). It also has the references and quantity before and after, and the line's cells. With format it also returns the list as a file. Edits nothing.",
    params: &[
        VARIANT,
        Param {
            name: "before_variant",
            required: false,
            summary: "Assembly variant UUID of the earlier build; absent or null is Base. Not together with before_bom",
            kind: ParamKind::VariantSelection,
        },
        Param {
            name: "before_bom",
            required: false,
            summary: "Text of a BOM saved earlier as CSV or TSV, compared instead of a build",
            kind: ParamKind::BomText,
        },
        Param {
            name: "format",
            required: false,
            summary: "csv, tsv, xlsx or html; also returns the changes as that file",
            kind: ParamKind::BomFormat,
        },
    ],
};

/// How one BOM line differs between the two sides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Added,
    Removed,
    /// The parts of one line now have other field values.
    Changed,
    /// The same part, another count.
    Quantity,
    /// The same part and count, but other parts of the design use it.
    Designators,
    /// The same parts of the design with the same cells under new designators.
    Renumbered,
}

impl Kind {
    const ALL: [Self; 6] = [Self::Added, Self::Removed, Self::Changed, Self::Quantity, Self::Designators, Self::Renumbered];

    /// The kind in command replies.
    const fn key(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Changed => "changed",
            Self::Quantity => "quantity",
            Self::Designators => "designators",
            Self::Renumbered => "renumbered",
        }
    }

    /// The kind in the table and the exported file.
    const fn label(self) -> &'static str {
        match self {
            Self::Added => "Added",
            Self::Removed => "Removed",
            Self::Changed => "Part changed",
            Self::Quantity => "Quantity changed",
            Self::Designators => "Designators changed",
            Self::Renumbered => "Renumbered",
        }
    }
}

/// One difference between the two BOMs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    kind: Kind,
    /// Designators on each side in natural order; their counts are the quantities.
    before: Vec<String>,
    after: Vec<String>,
    /// Each differing column with its cell before and after, for a changed line.
    fields: Vec<(String, String, String)>,
    /// Designators that joined and left the line, for a quantity or designator change.
    joined: Vec<String>,
    left: Vec<String>,
    /// Each new designator with the one it replaced, for a renumbered line.
    renamed: Vec<(String, String)>,
    /// The line's cells: those after the change, or before it for a removed line.
    cells: Vec<String>,
}

impl Change {
    /// What changed, in words, for the table and the exported file.
    fn details(&self) -> String {
        let blank = |text: &str| if text.is_empty() { "(none)".to_owned() } else { text.to_owned() };
        match self.kind {
            Kind::Changed => self
                .fields
                .iter()
                .map(|(column, before, after)| format!("{column}: {} -> {}", blank(before), blank(after)))
                .collect::<Vec<_>>()
                .join("; "),
            Kind::Quantity | Kind::Designators => [("Added", &self.joined), ("Removed", &self.left)]
                .into_iter()
                .filter(|(_, references)| !references.is_empty())
                .map(|(verb, references)| format!("{verb} {}", references.join(",")))
                .collect::<Vec<_>>()
                .join("; "),
            Kind::Renumbered => self.renamed.iter().map(|(before, after)| format!("{before} -> {after}")).collect::<Vec<_>>().join("; "),
            Kind::Added | Kind::Removed => String::new(),
        }
    }
}

/// The differences between two BOMs, in the order of their designators with renumbered lines last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    columns: Vec<String>,
    changes: Vec<Change>,
}

impl Comparison {
    /// Whether both BOMs list the same parts under the same designators.
    pub fn same(&self) -> bool {
        self.changes.is_empty()
    }

    /// The table's headers and rows: the kind, the designators on both sides and what changed,
    /// then the line's cells and, as the last three columns, the quantities and their difference.
    pub fn table(&self) -> (Vec<String>, Vec<Vec<String>>) {
        let header = ["Change", "References before", "References after", "What changed"].into_iter().chain(self.columns.iter().map(String::as_str));
        let header = header.chain(["Quantity before", "Quantity after", "Difference"]).map(str::to_owned).collect();
        let rows = self.changes.iter().map(|change| {
            let (before, after) = (change.before.len(), change.after.len());
            let difference = if after >= before { (after - before).to_string() } else { format!("-{}", before - after) };
            [change.kind.label().to_owned(), change.before.join(","), change.after.join(","), change.details()]
                .into_iter()
                .chain(change.cells.iter().cloned())
                .chain([before.to_string(), after.to_string(), difference])
                .collect()
        });
        (header, rows.collect())
    }

    /// The number of changes per kind, zeros included, and the changes themselves. Each has its
    /// `kind`, the references and quantity `before` and `after`, and the line's `cells` without
    /// the empty ones. A changed line also has the differing `fields`, and a renumbered one the
    /// `renamed` designators.
    fn reply(&self) -> (Value, Value) {
        let counts: serde_json::Map<_, _> =
            Kind::ALL.iter().map(|kind| (kind.key().to_owned(), json!(self.changes.iter().filter(|change| change.kind == *kind).count()))).collect();
        let side = |references: &[String]| json!({"references": references, "quantity": references.len()});
        let changes: Vec<_> = self
            .changes
            .iter()
            .map(|change| {
                let cells: serde_json::Map<_, _> = self
                    .columns
                    .iter()
                    .zip(&change.cells)
                    .filter(|(_, cell)| !cell.is_empty())
                    .map(|(column, cell)| (column.clone(), json!(cell)))
                    .collect();
                let mut entry = json!({"kind": change.kind.key(), "before": side(&change.before), "after": side(&change.after), "cells": cells});
                if change.kind == Kind::Changed {
                    let field = |(column, before, after): &(String, String, String)| json!({"column": column, "before": before, "after": after});
                    entry["fields"] = change.fields.iter().map(field).collect();
                }
                if change.kind == Kind::Renumbered {
                    entry["renamed"] = change.renamed.iter().map(|(before, after)| json!({"before": before, "after": after})).collect();
                }
                entry
            })
            .collect();
        (Value::Object(counts), json!(changes))
    }
}

/// One fitted part of a BOM.
#[derive(Clone, Debug)]
struct Part {
    reference: String,
    /// Empty in a grouped file, which names no components.
    component: String,
    cells: Vec<String>,
}

/// The fitted parts of one BOM and the columns that describe them.
#[derive(Debug)]
struct Side {
    columns: Vec<String>,
    /// Whether the build wrote substitution notes, and so marked the fields named like them.
    notes: bool,
    parts: Vec<Part>,
}

impl Side {
    /// The fitted parts of a per-part or grouped table. Designator, DNP, component ID, quantity
    /// and generated substitution columns don't describe the part, so they aren't compared. Fails,
    /// naming the problem, when a column is missing or written twice, a row's quantity doesn't
    /// match its designators, or the parts' cells would need more than [`MAX_CELL_BYTES`].
    ///
    /// `substituted` says whether the two substitution columns are the notes the build added, where
    /// that is known. For a file with `None`, columns that hold nothing but such notes are.
    fn new(grid: Grid, substituted: Option<bool>) -> Result<Self, String> {
        let mut index = BTreeMap::new();
        for (position, header) in grid.header.iter().enumerate() {
            if index.insert(header.trim().to_lowercase(), position).is_some() {
                return Err(format!("It has two {header:?} columns."));
            }
        }
        let grouped = !index.contains_key("reference");
        let missing = |name: &str| format!("It has no {name} column. Choose a BOM saved from the BOM table.");
        let reference = *index.get(if grouped { "references" } else { "reference" }).ok_or_else(|| missing("Reference"))?;
        let quantity = *index.get("quantity").ok_or_else(|| missing("Quantity"))?;
        if !index.contains_key("value") {
            return Err(missing("Value"));
        }
        let (dnp, component) = (index.get("dnp").copied(), index.get("component id").copied());
        let substitution = substitution_notes(&grid, &index, substituted);
        let kept: Vec<_> = (0..grid.header.len())
            .filter(|column| ![Some(reference), Some(quantity), dnp, component].contains(&Some(*column)) && !substitution.contains(&Some(*column)))
            .collect();
        let columns = kept.iter().map(|column| grid.header[*column].trim().to_owned()).collect();
        let mut parts = Vec::new();
        let mut bytes = 0_usize;
        for mut row in grid.rows {
            if dnp.and_then(|column| row.get(column)).is_some_and(|mark| !mark.trim().is_empty()) {
                continue;
            }
            // Counted before a cell is copied, from the row as written.
            // One part may have a comma in its designator; the grouped BOM gives it a row of its own.
            let count = row.get(quantity).and_then(|count| count.trim().parse::<usize>().ok());
            let several = grouped && count != Some(1);
            let named = if several { row.get(reference).map_or(1, |cell| cell.split(',').count()) } else { 1 };
            let text = kept.iter().filter_map(|column| row.get(*column)).map(String::len).sum();
            bytes = bytes.saturating_add(cell_bytes(grid.header.len(), text).saturating_mul(named));
            if bytes > MAX_CELL_BYTES {
                return Err(TOO_LARGE.into());
            }
            row.resize(grid.header.len(), String::new());
            let references: Vec<_> = if several { row[reference].split(',').map(str::trim).collect() } else { vec![row[reference].trim()] };
            if count != Some(references.len()) {
                return Err(format!("{} has {} designators but a quantity of {:?}.", row[reference], references.len(), row[quantity].trim()));
            }
            let component = component.map(|column| row[column].trim().to_owned()).unwrap_or_default();
            let cells: Vec<_> = kept.iter().map(|column| row[*column].clone()).collect();
            parts.extend(references.into_iter().map(|reference| Part {
                reference: reference.to_owned(),
                component: component.clone(),
                cells: cells.clone(),
            }));
        }
        Ok(Self { columns, notes: substitution != [None, None], parts })
    }

    /// Give the custom fields this side marked because of its notes the names they have in `other`,
    /// a build without notes. The notes push a field with their name to the marked name, which
    /// pushes a field that has that name to the next, and so on. A field is therefore only known
    /// to be pushed when `other` has the name before it; any other field keeps its own marks.
    fn unmark(&mut self, other: &Self) {
        if !self.notes || other.notes {
            return;
        }
        let has = |name: &str| other.columns.iter().any(|column| column.eq_ignore_ascii_case(name));
        for name in SUBSTITUTION_COLUMNS {
            let mut plain = name.to_owned();
            // Each turn takes another column of `other`, so this ends.
            while has(&plain) {
                let marked = format!("{plain}{CUSTOM_FIELD_MARK}");
                let Some(column) = self.columns.iter_mut().find(|column| column.eq_ignore_ascii_case(&marked)) else { break };
                plain = std::mem::replace(column, plain);
            }
        }
    }

    /// Put every part's cells under `columns`; a column this side lacks is blank. Fails when that
    /// would need more than [`MAX_CELL_BYTES`].
    fn arrange(&mut self, columns: &[String]) -> Result<(), String> {
        if cell_bytes(columns.len(), 0).saturating_mul(self.parts.len()) > MAX_CELL_BYTES {
            return Err(TOO_LARGE.into());
        }
        let own: BTreeMap<_, _> = self.columns.iter().enumerate().map(|(position, column)| (column.to_lowercase(), position)).collect();
        let order: Vec<_> = columns.iter().map(|column| own.get(&column.to_lowercase()).copied()).collect();
        for part in &mut self.parts {
            part.cells =
                order.iter().map(|position| position.map_or_else(String::new, |position| std::mem::take(&mut part.cells[position]))).collect();
        }
        Ok(())
    }

    /// The parts of each line: equal cells share one, in the order they first appear.
    fn lines(&self) -> Vec<Vec<usize>> {
        let mut index = BTreeMap::<&[String], usize>::new();
        let mut lines: Vec<Vec<usize>> = Vec::new();
        for (position, part) in self.parts.iter().enumerate() {
            match index.entry(&part.cells) {
                Entry::Occupied(entry) => lines[*entry.get()].push(position),
                Entry::Vacant(entry) => {
                    entry.insert(lines.len());
                    lines.push(vec![position]);
                }
            }
        }
        lines
    }

    /// The designators of `parts` in natural order.
    fn references(&self, parts: impl IntoIterator<Item = usize>) -> Vec<String> {
        let mut references: Vec<_> = parts.into_iter().map(|part| self.parts[part].reference.clone()).collect();
        references.sort_by(|a, b| reference_order(a, b));
        references
    }
}

/// Why a BOM whose cells need more than [`MAX_CELL_BYTES`] is refused.
const TOO_LARGE: &str = "It is too large: the cells of its parts would need more than 256 MiB.";

/// Memory for one part's cells: one string per column and their text.
fn cell_bytes(columns: usize, text: usize) -> usize {
    columns.saturating_mul(size_of::<String>()).saturating_add(text)
}

/// The two columns a build with substituted parts adds, when they hold only the notes written
/// there or `substituted` says so. A custom field may have one of these names in a build without
/// substituted parts, and its cells are compared like any other.
fn substitution_notes(grid: &Grid, index: &BTreeMap<String, usize>, substituted: Option<bool>) -> [Option<usize>; 2] {
    let columns = SUBSTITUTION_COLUMNS.map(|column| index.get(&column.to_lowercase()).copied());
    let [Some(mapping), Some(suitability)] = columns else { return [None, None] };
    let cell = |row: &Vec<String>, column: usize| row.get(column).map_or("", |cell| cell.trim()).to_owned();
    let generated = substituted.unwrap_or_else(|| {
        grid.rows.iter().all(|row| {
            let notes = (cell(row, mapping), cell(row, suitability));
            [("", ""), (MAPPING_COMPATIBLE, NOT_VERIFIED)].contains(&(notes.0.as_str(), notes.1.as_str()))
        })
    });
    if generated { columns } else { [None, None] }
}

/// The letters a designator starts with: `R` for `R12`.
fn prefix(reference: &str) -> &str {
    reference.split(|character: char| character.is_ascii_digit()).next().unwrap_or_default()
}

/// Match each part of `after` to the part of `before` it was, if any: the same component ID with
/// the same designator letters first, then the same designator. No part is matched twice.
fn partners(before: &Side, after: &Side) -> Vec<Option<usize>> {
    let mut components = BTreeMap::new();
    for (position, part) in before.parts.iter().enumerate().filter(|(_, part)| !part.component.is_empty()) {
        components.entry((part.component.as_str(), prefix(&part.reference))).or_insert(position);
    }
    let mut partners: Vec<_> = after.parts.iter().map(|part| components.remove(&(part.component.as_str(), prefix(&part.reference)))).collect();
    let taken: BTreeSet<_> = partners.iter().flatten().copied().collect();
    let mut references = BTreeMap::new();
    for (position, part) in before.parts.iter().enumerate().filter(|(position, _)| !taken.contains(position)) {
        references.entry(part.reference.as_str()).or_insert(position);
    }
    for (partner, part) in partners.iter_mut().zip(&after.parts).filter(|(partner, _)| partner.is_none()) {
        *partner = references.remove(part.reference.as_str());
    }
    partners
}

/// Compare two BOMs as the module documentation describes. Fails when their columns together
/// need too much memory.
fn compare(mut before: Side, mut after: Side) -> Result<Comparison, String> {
    before.unmark(&after);
    after.unmark(&before);
    let mut columns = after.columns.clone();
    let known: BTreeSet<_> = columns.iter().map(|column| column.to_lowercase()).collect();
    columns.extend(before.columns.iter().filter(|column| !known.contains(&column.to_lowercase())).cloned());
    before.arrange(&columns)?;
    after.arrange(&columns)?;

    let (old_lines, new_lines) = (before.lines(), after.lines());
    let mut line_of = vec![0; before.parts.len()];
    for (line, parts) in old_lines.iter().enumerate() {
        for part in parts {
            line_of[*part] = line;
        }
    }
    let old_index: BTreeMap<&[String], usize> =
        old_lines.iter().enumerate().map(|(line, parts)| (before.parts[parts[0]].cells.as_slice(), line)).collect();
    let partners = partners(&before, &after);
    let mut changes = Vec::new();
    let mut renumbered = Vec::new();
    let mut kept = vec![false; old_lines.len()];
    // Parts that moved from a line only `before` has to one only `after` has, by line pair.
    let mut flows = BTreeMap::<(usize, usize), usize>::new();
    let mut new_only = Vec::new();
    for (line, parts) in new_lines.iter().enumerate() {
        let cells = &after.parts[parts[0]].cells;
        let Some(&old) = old_index.get(cells.as_slice()) else {
            new_only.push(line);
            for partner in parts.iter().filter_map(|part| partners[*part]) {
                *flows.entry((line_of[partner], line)).or_default() += 1;
            }
            continue;
        };
        kept[old] = true;
        let (stayed, joined): (Vec<_>, Vec<_>) =
            parts.iter().copied().partition(|part| partners[*part].is_some_and(|partner| line_of[partner] == old));
        let origins: BTreeSet<_> = stayed.iter().filter_map(|part| partners[*part]).collect();
        let left: Vec<_> = old_lines[old].iter().copied().filter(|part| !origins.contains(part)).collect();
        let change = |kind, old_parts: Vec<usize>, new_parts: Vec<usize>| Change {
            kind,
            before: before.references(old_parts),
            after: after.references(new_parts),
            fields: Vec::new(),
            joined: after.references(joined.iter().copied()),
            left: before.references(left.iter().copied()),
            renamed: Vec::new(),
            cells: cells.clone(),
        };
        if !joined.is_empty() || !left.is_empty() {
            let kind = if parts.len() == old_lines[old].len() { Kind::Designators } else { Kind::Quantity };
            changes.push(change(kind, old_lines[old].clone(), parts.clone()));
        }
        let mut moved: Vec<_> = stayed
            .iter()
            .filter_map(|part| Some((partners[*part]?, *part)))
            .filter(|(old, new)| before.parts[*old].reference != after.parts[*new].reference)
            .collect();
        if !moved.is_empty() {
            moved.sort_by(|(a, _), (b, _)| reference_order(&before.parts[*a].reference, &before.parts[*b].reference));
            let renamed = moved.iter().map(|(old, new)| (before.parts[*old].reference.clone(), after.parts[*new].reference.clone())).collect();
            let (old_parts, new_parts) = moved.into_iter().unzip();
            renumbered.push(Change { renamed, ..change(Kind::Renumbered, old_parts, new_parts) });
        }
    }

    // Pair the lines most parts moved between; each line is in one pair at most.
    let mut pairs: Vec<_> = flows.into_iter().filter(|((old, _), _)| !kept[*old]).collect();
    pairs.sort_by_key(|(pair, count)| (std::cmp::Reverse(*count), *pair));
    let (mut old_paired, mut new_paired) = (kept, vec![false; new_lines.len()]);
    let whole = |side: &Side, parts: &[usize]| (side.references(parts.iter().copied()), side.parts[parts[0]].cells.clone());
    let one_sided = |kind, before, after, cells| Change {
        kind,
        before,
        after,
        fields: Vec::new(),
        joined: Vec::new(),
        left: Vec::new(),
        renamed: Vec::new(),
        cells,
    };
    for ((old, new), _) in pairs {
        if old_paired[old] || new_paired[new] {
            continue;
        }
        (old_paired[old], new_paired[new]) = (true, true);
        let ((old_references, old_cells), (new_references, cells)) = (whole(&before, &old_lines[old]), whole(&after, &new_lines[new]));
        let fields = columns
            .iter()
            .zip(old_cells.iter().zip(&cells))
            .filter(|(_, (old, new))| old != new)
            .map(|(column, (old, new))| (column.clone(), old.clone(), new.clone()))
            .collect();
        changes.push(Change { fields, ..one_sided(Kind::Changed, old_references, new_references, cells) });
    }
    for line in new_only.into_iter().filter(|line| !new_paired[*line]) {
        let (references, cells) = whole(&after, &new_lines[line]);
        changes.push(one_sided(Kind::Added, Vec::new(), references, cells));
    }
    for line in (0..old_lines.len()).filter(|line| !old_paired[*line]) {
        let (references, cells) = whole(&before, &old_lines[line]);
        changes.push(one_sided(Kind::Removed, references, Vec::new(), cells));
    }
    fn first(change: &Change) -> &str {
        change.after.first().or(change.before.first()).map_or("", String::as_str)
    }
    changes.sort_by(|a, b| reference_order(first(a), first(b)).then(a.kind.cmp(&b.kind)));
    renumbered.sort_by(|a, b| reference_order(first(a), first(b)));
    changes.extend(renumbered);
    Ok(Comparison { columns, changes })
}

/// The separator after a leading reference column, where every saved BOM has it, so nothing in a
/// custom field's name matters. When the columns were reordered, it is the separator whose header
/// has the columns every BOM has, or else the one that gives the header the most cells, so that
/// the missing column can be named.
fn separator(text: &str) -> u8 {
    let headers = b",\t;".map(|separator| {
        let header = parse_records(text, separator, 0).records.into_iter().next().map_or_else(Vec::new, |record| record.fields);
        (separator, header.iter().map(|cell| cell.trim().to_lowercase()).collect::<Vec<_>>())
    });
    let is_reference = |cell: &String| cell == "reference" || cell == "references";
    let leading = headers.iter().find(|(_, header)| header.first().is_some_and(is_reference));
    let whole = headers.iter().find(|(_, header)| {
        let has = |name: &str| header.iter().any(|cell| cell == name);
        has("value") && has("quantity") && header.iter().any(is_reference)
    });
    leading.or(whole).or_else(|| headers.iter().rev().max_by_key(|(_, header)| header.len())).map_or(b',', |(separator, _)| *separator)
}

/// Read a saved BOM: CSV or TSV as [`Grid::csv`] and [`Grid::tsv`] write it, also after a
/// spreadsheet saved it again with semicolons or a byte order mark. Fails on text that isn't a
/// well-formed table, or one with more than [`MAX_ROWS`] rows.
fn read(text: &str) -> Result<Grid, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let separator = separator(text);
    let table = parse_records(text, separator, MAX_ROWS);
    if let Some(line) = table.unclosed_quote_line.or(table.data_after_quote_line) {
        return Err(format!("Line {line} has a misplaced double quote."));
    }
    if table.truncated {
        return Err(format!("It has more than {MAX_ROWS} rows."));
    }
    let mut records = table.records.into_iter();
    let header = records.next().ok_or("It is empty.")?.fields;
    let mut rows = Vec::new();
    for record in records {
        if record.fields.len() > header.len() {
            return Err(format!("Line {} has more cells than the header.", record.line_number));
        }
        rows.push(record.fields.into_iter().map(unguard).collect());
    }
    Ok(Grid { header: header.into_iter().map(unguard).collect(), rows })
}

/// Remove the leading quote [`guard`] gave a formula-like cell.
fn unguard(cell: String) -> String {
    match cell.strip_prefix('\'') {
        Some(rest) if guard(rest) == cell => rest.to_owned(),
        _ => cell,
    }
}

impl Session {
    /// Compare the build `params["variant"]` with the one `before_variant` names, or with the
    /// saved BOM text in `before_bom`. Fails when no project is open, a variant is unknown or has
    /// stale choices, both earlier sides are given, or the text is not a BOM.
    pub fn compare_bom(&self, params: &Value) -> Result<Comparison, CommandError> {
        let project = self.open_project()?;
        let tables = |variant: &Value| Tables::new(project, project.selected_variant(&json!({"variant": variant}))?);
        let side = |tables: &Tables<'_>| {
            let side = Side::new(tables.grid(false), Some(tables.substituted));
            side.map_err(|reason| CommandError::Unavailable(format!("Could not compare this BOM. {reason}")))
        };
        let later = tables(&params["variant"])?;
        let before = match params["before_bom"].as_str() {
            Some(_) if !params["before_variant"].is_null() => {
                return Err(CommandError::InvalidParams("give `before_variant` or `before_bom`, not both".into()));
            }
            Some(text) if text.len() > MAX_TEXT_BYTES => return Err(CommandError::InvalidParams("a BOM file is at most 8 MiB".into())),
            Some(text) => {
                // Where the project has fields with the names of the substitution columns, so has its
                // file. A build with substituted parts marks those fields, as they clash with its notes.
                // The mark says nothing when the project has fields with the marked names as well:
                // then both columns are compared, so that no field is left out.
                let fields = |mark: &str| {
                    SUBSTITUTION_COLUMNS.iter().all(|name| {
                        let field = format!("{name}{mark}");
                        later.columns().any(|column| column.eq_ignore_ascii_case(&field))
                    })
                };
                let authored = !later.substituted && fields("");
                let ambiguous = fields(CUSTOM_FIELD_MARK);
                let side = read(text).and_then(|grid| {
                    let marked = SUBSTITUTION_COLUMNS.iter().all(|name| {
                        let field = format!("{name}{CUSTOM_FIELD_MARK}");
                        grid.header.iter().any(|header| header.trim().eq_ignore_ascii_case(&field))
                    });
                    Side::new(grid, authored.then_some(marked && !ambiguous))
                });
                side.map_err(|reason| CommandError::InvalidParams(format!("Could not read the BOM file. {reason}")))?
            }
            None => side(&tables(&params["before_variant"])?)?,
        };
        compare(before, side(&later)?).map_err(|reason| CommandError::Unavailable(format!("Could not compare the BOMs. {reason}")))
    }

    /// The comparison `params` asks for as a file in `format`, named after the later build:
    /// `<project>[-<variant>]-BOM_Changes.<format>`.
    pub fn export_bom_changes(&self, params: &Value) -> Result<BomFile, CommandError> {
        self.changes_file(&self.compare_bom(params)?, params)
    }

    fn changes_file(&self, comparison: &Comparison, params: &Value) -> Result<BomFile, CommandError> {
        let project = self.open_project()?;
        let variant = project.selected_variant(params)?;
        let (header, rows) = comparison.table();
        Grid { header, rows }.file(format!("{}-BOM_Changes", stem(&project.name, variant.map(|variant| variant.name.as_str()))), params, 3)
    }

    /// Answer [`COMPARE_BOM`].
    pub(crate) fn bom_changes(&self, params: &Value) -> Result<Value, CommandError> {
        let comparison = self.compare_bom(params)?;
        let (counts, changes) = comparison.reply();
        let mut reply = json!({"revision": self.revision, "same": comparison.same(), "counts": counts, "changes": changes});
        if !params["format"].is_null() {
            reply["file"] = self.changes_file(&comparison, params)?.reply();
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests;
