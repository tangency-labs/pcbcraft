//! The project BOM from the schematic alone: the same per-part and grouped tables the board's
//! assembly export writes, for Base or one assembly variant, read as rows or exported as a CSV,
//! TSV, XLSX or HTML file. No board is needed, and nothing is edited.
//!
//! The rows are those of [`super::EXPORT_ASSEMBLY`]'s BOM files, so on a board that matches the
//! schematic the CSV export is byte for byte its `-BOM.csv` or `-BOM_Grouped.csv`. With no board
//! the Footprint column shows each part's package choice.
use super::{Grid, Tables, guard, stem};
use crate::{Command, CommandError, Param, ParamKind, Session};
use base64::Engine as _;
use rust_xlsxwriter::{DocProperties, ExcelDateTime, Format, Workbook};
use serde::Serialize;
use serde_json::{Value, json};
use std::{cmp::Ordering, collections::BTreeMap};

/// List the BOM rows of the project, per part or grouped, for Base or one variant.
pub const BOM: &str = "project.bom";
/// Export the BOM of the project as one CSV, TSV, XLSX or HTML file.
pub const EXPORT_BOM: &str = "project.export_bom";
/// The file formats [`EXPORT_BOM`] writes.
pub const FORMATS: [&str; 4] = ["csv", "tsv", "xlsx", "html"];

pub mod check;
pub mod compare;

const GROUPED: Param = Param {
    name: "grouped",
    required: false,
    summary: "True for one row per group of equal fitted parts with their quantity; absent or false lists every part",
    kind: ParamKind::Flag,
};
const VARIANT: Param = Param {
    name: "variant",
    required: false,
    summary: "Assembly variant UUID from project.inspect_variants; absent or null is Base",
    kind: ParamKind::VariantSelection,
};

pub(crate) const BOM_COMMAND: Command = Command {
    id: BOM,
    title: "List BOM",
    summary: "List the project BOM. It is read from the schematic; no board is needed. Per part (default): one row per physical part not excluded from the BOM or the board, in natural reference order, with Value, Footprint (the package choice), Manufacturer, MPN, Datasheet, Description, Tolerance (only when a part states pcbcraft:tolerance), a column per custom field, DNP, Component ID and Quantity. Each BOM-only part attached to a component (bom_parts of part.set_fields) has its own row with its quantity under the component's reference, even when the component is excluded from the BOM or the board; it follows the component's fitted state. A BOM Only (attachment) column before Datasheet marks these rows Yes; it is present only with attached parts or a custom field named BOM Only. Grouped: fitted parts with equal cells share a row with their references and summed quantity. A variant's fitted choices replace Base do-not-populate, and its field overrides and substituted parts replace the Base cells of those parts; a variant with substituted parts adds Substitution (mapping-compatible) and Electrical suitability (not verified) columns before DNP. Refused when the selected rows contain duplicate references. Returns the column headers, rows of cell text, designator-prefix categories with counts and numeric subtotals, and grand totals without editing.",
    params: &[GROUPED, VARIANT],
};

pub(crate) const EXPORT_COMMAND: Command = Command {
    id: EXPORT_BOM,
    title: "Export BOM",
    summary: "Return the BOM table as one file. It edits nothing. Formats: csv (RFC 4180, CRLF, the same bytes as the board assembly export's BOM file), tsv, xlsx or html. Formula-like cells get a leading single quote in csv and tsv. Refused when the selected output contains duplicate references. Returns the suggested file name, its encoding (utf-8 text, or base64 for xlsx) and its contents; the caller writes the file.",
    params: &[Param { name: "format", required: true, summary: "csv, tsv, xlsx or html", kind: ParamKind::BomFormat }, GROUPED, VARIANT],
};

/// Catch-all category label for references without a single alphabetic prefix.
pub const CATCH_ALL_CATEGORY: &str = "Other";

/// Maximum fractional digits accepted when parsing a numeric BOM field for subtotals.
const MAX_DECIMAL_SCALE: u32 = 9;
/// Maximum total digits accepted when parsing a numeric BOM field so `i128` sums never overflow.
const MAX_DECIMAL_DIGITS: usize = 18;
/// Supported currency prefixes on numeric fields such as Cost.
const CURRENCIES: [char; 4] = ['$', '€', '£', '¥'];

/// One numeric custom field's subtotal or grand total across fitted BOM rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FieldTotal {
    /// Sum of each fitted row’s value times its quantity, with any shared currency prefix, formatted
    /// to the column's maximum decimal precision; empty when `counted == 0`.
    pub value: String,
    /// Fitted BOM rows in this scope that contributed a parsed numeric value.
    pub counted: usize,
    /// Fitted BOM rows in this scope whose cell was empty.
    pub missing: usize,
}

/// One designator-prefix category of BOM rows, or the catch-all [`CATCH_ALL_CATEGORY`] category.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BomCategory {
    /// Uppercased designator prefix (`"R"`, `"C"`, `"U"`, ...) or [`CATCH_ALL_CATEGORY`].
    pub category: String,
    /// True for the catch-all category holding rows without a single alphabetic prefix.
    pub catch_all: bool,
    /// Number of BOM rows in this category.
    pub row_count: usize,
    /// Sum of the `Quantity` column across all rows in this category.
    pub quantity: usize,
    /// 0-based indices into [`BomView::rows`], in the table's natural order.
    pub rows: Vec<usize>,
    /// Per-category sub-totals for every numeric custom field column, keyed by column header.
    pub subtotals: BTreeMap<String, FieldTotal>,
}

/// Grand totals across all BOM rows of one view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BomTotals {
    pub row_count: usize,
    pub quantity: usize,
    /// Grand totals for every numeric custom field column, keyed by column header.
    pub fields: BTreeMap<String, FieldTotal>,
}

/// The live BOM view of one project revision: the exact columns and rows that [`EXPORT_BOM`]
/// writes, together with designator-prefix categories, counts, per-category subtotals and totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BomView {
    pub revision: u64,
    pub grouped: bool,
    pub variant: Value,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub categories: Vec<BomCategory>,
    pub totals: BomTotals,
}

/// One exported BOM file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BomFile {
    /// Suggested file name: `<project>[-<variant>]-BOM[_Grouped].<format>`.
    pub name: String,
    pub bytes: Vec<u8>,
}

impl BomFile {
    /// The file as a command returns it: its name, encoding and contents (base64 for XLSX).
    fn reply(&self) -> Value {
        let (encoding, contents) = if self.name.ends_with(".xlsx") {
            ("base64", base64::engine::general_purpose::STANDARD.encode(&self.bytes))
        } else {
            ("utf-8", String::from_utf8_lossy(&self.bytes).into_owned())
        };
        json!({"name": self.name, "encoding": encoding, "contents": contents})
    }
}

impl Session {
    /// The live BOM view `params` asks for: optional `grouped` and `variant`, built from the
    /// exact same [`Grid`] that [`Self::export_bom`] serializes.
    pub fn bom_view(&self, params: &Value) -> Result<BomView, CommandError> {
        let (tables, grouped, _, variant) = self.bom_tables(params)?;
        Ok(BomView::from_grid(self.revision, grouped, variant, tables.grid(grouped)?, tables.contents()))
    }

    /// The BOM file `params` asks for: `format`, optional `grouped` and `variant`. An unknown
    /// variant, one with stale choices, or an unknown format is refused.
    pub fn export_bom(&self, params: &Value) -> Result<BomFile, CommandError> {
        let (tables, grouped, name, _) = self.bom_tables(params)?;
        let grid = tables.grid(grouped)?;
        grid.file(format!("{name}-{}", if grouped { "BOM_Grouped" } else { "BOM" }), params, 1)
    }

    /// Answer [`BOM`] with the table, or [`EXPORT_BOM`] with the file.
    pub(crate) fn bom_report(&self, id: &str, params: &Value) -> Result<Value, CommandError> {
        if id == EXPORT_BOM {
            return Ok(json!({"revision": self.revision, "file": self.export_bom(params)?.reply()}));
        }
        let view = self.bom_view(params)?;
        serde_json::to_value(view).map_err(|error| CommandError::Unavailable(error.to_string()))
    }

    /// The table, whether it is grouped, the file-name stem of the selected build and the
    /// variant's ID and name (null for Base).
    fn bom_tables(&self, params: &Value) -> Result<(Tables<'_>, bool, String, Value), CommandError> {
        let project = self.open_project()?;
        let variant = project.selected_variant(params)?;
        let grouped = params["grouped"].as_bool().unwrap_or(false);
        let name = stem(project, variant);
        let selected = variant.map_or(Value::Null, |variant| json!({"id": variant.id, "name": variant.name}));
        Ok((Tables::new(project, variant)?, grouped, name, selected))
    }
}

/// Sort key for BOM categories: alphabetic prefixes in ascending order, then the catch-all last.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CategoryKey {
    Prefix(String),
    Other,
}

impl Ord for CategoryKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Prefix(a), Self::Prefix(b)) => a.cmp(b),
            (Self::Prefix(_), Self::Other) => Ordering::Less,
            (Self::Other, Self::Prefix(_)) => Ordering::Greater,
            (Self::Other, Self::Other) => Ordering::Equal,
        }
    }
}

impl PartialOrd for CategoryKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Leading ASCII letters of a single designator, uppercased; none when it does not start with one.
fn reference_prefix(reference: &str) -> Option<String> {
    let trimmed = reference.trim();
    let len = trimmed.bytes().take_while(u8::is_ascii_alphabetic).count();
    (len > 0).then(|| trimmed[..len].to_ascii_uppercase())
}

/// A grouped BOM-only row escapes single owners that contain a comma or start with a backslash,
/// independent of quantity.
fn single_owner(references: &str, grouped: bool, bom_only: bool) -> Option<&str> {
    if !grouped || !bom_only {
        return None;
    }
    let owner = references.strip_prefix('\\')?;
    (owner.contains(',') || owner.starts_with('\\')).then_some(owner)
}

/// Category key of a BOM row's Reference/References cell. A grouped row belongs to a prefix
/// category only when every reference in it shares that prefix; otherwise it goes to `Other`.
fn row_category(references: &str, quantity: usize, grouped: bool, bom_only: bool) -> CategoryKey {
    if let Some(owner) = single_owner(references, grouped, bom_only) {
        return reference_prefix(owner).map_or(CategoryKey::Other, CategoryKey::Prefix);
    }
    // Per-part rows always carry one component's reference, even when a BOM-only part has quantity > 1.
    // Tables::grouped isolates references containing commas.
    if !grouped || quantity == 1 {
        return reference_prefix(references).map_or(CategoryKey::Other, CategoryKey::Prefix);
    }
    let mut shared: Option<String> = None;
    for reference in references.split(',') {
        let Some(prefix) = reference_prefix(reference) else { return CategoryKey::Other };
        match &shared {
            None => shared = Some(prefix),
            Some(existing) if *existing == prefix => {}
            Some(_) => return CategoryKey::Other,
        }
    }
    shared.map_or(CategoryKey::Other, CategoryKey::Prefix)
}

/// One exact parsed decimal cell value with optional currency symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParsedDecimal {
    currency: Option<char>,
    scaled: i128,
    scale: u32,
}

/// Parse a numeric BOM field value such as `"0.10"`, `"$1.25"`, `"-0.50"`, or `"12"`.
/// Rejects unit suffixes (`"10k"`, `"1%"`), alphanumeric codes (`"C25744"`), leading-zero
/// multi-digit integers (`"0402"` package codes), and oversized numbers.
fn parse_decimal(text: &str) -> Option<ParsedDecimal> {
    let mut rest = text.trim();
    if rest.is_empty() {
        return None;
    }
    let mut negative = false;
    let mut signed = false;
    let mut currency = None;
    if let Some(tail) = rest.strip_prefix('-') {
        negative = true;
        signed = true;
        rest = tail.trim_start();
    } else if let Some(tail) = rest.strip_prefix('+') {
        signed = true;
        rest = tail.trim_start();
    }
    if let Some(first) = rest.chars().next().filter(|ch| CURRENCIES.contains(ch)) {
        currency = Some(first);
        rest = rest[first.len_utf8()..].trim_start();
        if !signed {
            if let Some(tail) = rest.strip_prefix('-') {
                negative = true;
                rest = tail.trim_start();
            } else if let Some(tail) = rest.strip_prefix('+') {
                rest = tail.trim_start();
            }
        }
    }
    let (whole, frac) = match rest.split_once('.') {
        Some((whole, frac)) => {
            if frac.is_empty() {
                return None;
            }
            (whole, frac)
        }
        None => (rest, ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    if whole.len() > 1 && whole.starts_with('0') {
        return None;
    }
    if !whole.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let scale = u32::try_from(frac.len()).ok()?;
    if scale > MAX_DECIMAL_SCALE {
        return None;
    }
    let significant = whole.trim_start_matches('0').len() + frac.len();
    if significant > MAX_DECIMAL_DIGITS {
        return None;
    }
    let mut value: i128 = 0;
    for byte in whole.bytes().chain(frac.bytes()) {
        value = value.checked_mul(10)?.checked_add(i128::from(byte - b'0'))?;
    }
    if negative && value != 0 {
        value = value.checked_neg()?;
    }
    Some(ParsedDecimal { currency, scaled: value, scale })
}

/// Format an exact scaled decimal sum with optional currency symbol and `scale` fractional digits.
fn format_decimal(scaled: i128, scale: u32, currency: Option<char>) -> String {
    let negative = scaled < 0;
    let abs = scaled.unsigned_abs();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if let Some(symbol) = currency {
        out.push(symbol);
    }
    if scale == 0 {
        out.push_str(&abs.to_string());
    } else {
        let factor = 10_u128.pow(scale);
        let width = scale as usize;
        out.push_str(&format!("{}.{:0width$}", abs / factor, abs % factor));
    }
    out
}

impl BomView {
    /// Group `grid`'s rows by designator prefix and compute exact subtotals and grand totals
    /// for every numeric custom field column, without altering `grid.header` or `grid.rows`.
    fn from_grid(revision: u64, grouped: bool, variant: Value, grid: Grid, contents: Vec<super::Contents>) -> Self {
        let quantity_col = grid.header.len().saturating_sub(1);
        let bom_only =
            grid.header.iter().zip(&contents).position(|(name, kind)| name == super::BOM_ONLY_HEADER && matches!(kind, super::Contents::Generated));
        let mut by_key: BTreeMap<CategoryKey, Vec<usize>> = BTreeMap::new();
        let mut total_quantity = 0usize;
        for (index, row) in grid.rows.iter().enumerate() {
            let quantity = row.get(quantity_col).and_then(|q| q.parse::<usize>().ok()).unwrap_or(0);
            let attached = bom_only.and_then(|column| row.get(column)).is_some_and(|mark| mark == super::BOM_ONLY_VALUE);
            let key = row_category(row.first().map_or("", String::as_str), quantity, grouped, attached);
            by_key.entry(key).or_default().push(index);
            total_quantity += quantity;
        }

        let mut row_to_cat = vec![0usize; grid.rows.len()];
        let mut categories: Vec<BomCategory> = Vec::with_capacity(by_key.len());
        for (cat_index, (key, indices)) in by_key.into_iter().enumerate() {
            let mut quantity = 0usize;
            for &row_index in &indices {
                row_to_cat[row_index] = cat_index;
                quantity += grid.rows[row_index].get(quantity_col).and_then(|q| q.parse::<usize>().ok()).unwrap_or(0);
            }
            let (category, catch_all) = match key {
                CategoryKey::Prefix(prefix) => (prefix, false),
                CategoryKey::Other => (CATCH_ALL_CATEGORY.to_owned(), true),
            };
            categories.push(BomCategory { category, catch_all, row_count: indices.len(), quantity, rows: indices, subtotals: BTreeMap::new() });
        }

        let mut total_fields = BTreeMap::new();
        // Both layouts share the columns through the substitution notes. Only per-part rows
        // have DNP and Component ID immediately before Quantity.
        let dnp_column = (!grouped).then(|| quantity_col - 2);
        for (col, kind) in contents.into_iter().enumerate() {
            if !matches!(kind, super::Contents::Custom(_)) {
                continue;
            }
            let Some(header) = grid.header.get(col) else { continue };
            if let Some((per_cat, grand)) = summarize_column(&grid, col, quantity_col, dnp_column, &row_to_cat, categories.len()) {
                for (category, subtotal) in categories.iter_mut().zip(per_cat) {
                    category.subtotals.insert(header.clone(), subtotal);
                }
                total_fields.insert(header.clone(), grand);
            }
        }

        let totals = BomTotals { row_count: grid.rows.len(), quantity: total_quantity, fields: total_fields };
        Self { revision, grouped, variant, columns: grid.header, rows: grid.rows, categories, totals }
    }
}

/// Summarize one custom field column if every non-empty fitted cell parses as a decimal with a
/// single consistent currency. Each fitted row contributes `parsed_value * quantity`.
fn summarize_column(
    grid: &Grid,
    col: usize,
    quantity_col: usize,
    dnp_column: Option<usize>,
    row_to_cat: &[usize],
    category_count: usize,
) -> Option<(Vec<FieldTotal>, FieldTotal)> {
    let mut currency: Option<Option<char>> = None;
    let mut max_scale = 0u32;
    let mut parsed_rows: Vec<(usize, ParsedDecimal, i128)> = Vec::new();
    let mut missing_by_cat = vec![0usize; category_count];
    let mut total_missing = 0usize;

    for (row_index, row) in grid.rows.iter().enumerate() {
        let fitted = dnp_column.is_none_or(|dnp| row.get(dnp).is_none_or(String::is_empty));
        if !fitted {
            continue;
        }
        let cat = row_to_cat[row_index];
        let text = row.get(col).map_or("", String::as_str).trim();
        if text.is_empty() {
            missing_by_cat[cat] += 1;
            total_missing += 1;
            continue;
        }
        let parsed = parse_decimal(text)?;
        match currency {
            None => currency = Some(parsed.currency),
            Some(expected) if expected == parsed.currency => {}
            Some(_) => return None,
        }
        max_scale = max_scale.max(parsed.scale);
        let qty = row.get(quantity_col).and_then(|q| q.parse::<i128>().ok())?;
        parsed_rows.push((cat, parsed, qty));
    }

    if parsed_rows.is_empty() {
        return None;
    }

    let currency = currency.flatten();
    let mut sum_by_cat = vec![0_i128; category_count];
    let mut count_by_cat = vec![0usize; category_count];
    let mut grand_sum = 0_i128;
    for (cat, parsed, qty) in parsed_rows {
        let factor = 10_i128.checked_pow(max_scale - parsed.scale)?;
        let line = parsed.scaled.checked_mul(factor)?.checked_mul(qty)?;
        sum_by_cat[cat] = sum_by_cat[cat].checked_add(line)?;
        grand_sum = grand_sum.checked_add(line)?;
        count_by_cat[cat] += 1;
    }
    let total_counted: usize = count_by_cat.iter().sum();

    let per_cat = (0..category_count)
        .map(|cat| {
            let counted = count_by_cat[cat];
            let value = if counted > 0 { format_decimal(sum_by_cat[cat], max_scale, currency) } else { String::new() };
            FieldTotal { value, counted, missing: missing_by_cat[cat] }
        })
        .collect();
    let grand = FieldTotal { value: format_decimal(grand_sum, max_scale, currency), counted: total_counted, missing: total_missing };
    Some((per_cat, grand))
}

impl Grid {
    /// The table as a file named `title` in the format `params["format"]` names. XLSX writes the
    /// last `numbers` columns as numbers. An unknown format is refused.
    fn file(&self, title: String, params: &Value, numbers: usize) -> Result<BomFile, CommandError> {
        let format = params["format"].as_str().filter(|format| FORMATS.contains(format));
        let format = format.ok_or_else(|| CommandError::InvalidParams("`format` must be csv, tsv, xlsx or html.".into()))?;
        let bytes = match format {
            "csv" => self.csv().into_bytes(),
            "tsv" => self.tsv().into_bytes(),
            "html" => self.html(&title).into_bytes(),
            _ => self.xlsx(numbers).map_err(|error| CommandError::Unavailable(format!("Could not write the workbook: {error}")))?,
        };
        Ok(BomFile { name: format!("{title}.{format}"), bytes })
    }

    /// Tab-separated lines with CRLF ends. Fields refuse control characters, so no cell holds a
    /// tab or a line break; formula-like cells are guarded as in CSV, and a cell with a double
    /// quote is quoted with its quotes doubled, as Excel writes TSV, so importers keep the quotes.
    fn tsv(&self) -> String {
        let cell = |text: &str| {
            let text = guard(text);
            if text.contains('"') { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.into_owned() }
        };
        std::iter::once(&self.header).chain(&self.rows).map(|row| row.iter().map(|text| cell(text)).collect::<Vec<_>>().join("\t") + "\r\n").collect()
    }

    /// A standalone HTML page holding the table, every cell escaped.
    fn html(&self, title: &str) -> String {
        let row = |cells: &[String], tag: &str| -> String { cells.iter().map(|text| format!("<{tag}>{}</{tag}>", escape(text))).collect() };
        let body: String = self.rows.iter().map(|cells| format!("<tr>{}</tr>\n", row(cells, "td"))).collect();
        format!(
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n<style>table{{border-collapse:collapse}}th,td{{border:1px solid #999;padding:2px 6px;text-align:left}}</style>\n</head>\n<body>\n<h1>{title}</h1>\n<table>\n<thead><tr>{}</tr></thead>\n<tbody>\n{body}</tbody>\n</table>\n</body>\n</html>\n",
            row(&self.header, "th"),
            title = escape(title),
        )
    }

    /// One worksheet named BOM: a bold, frozen header row, text cells, the last `numbers`
    /// columns (the quantities) as numbers, and fitted column widths. The creation time is fixed so the same
    /// table always gives the same bytes.
    fn xlsx(&self, numbers: usize) -> Result<Vec<u8>, rust_xlsxwriter::XlsxError> {
        let mut workbook = Workbook::new();
        workbook.set_properties(&DocProperties::new().set_creation_datetime(&ExcelDateTime::from_ymd(1980, 1, 1)?));
        let sheet = workbook.add_worksheet().set_name("BOM")?;
        let bold = Format::new().set_bold();
        let first_number = self.header.len().saturating_sub(numbers);
        for (column, text) in (0u16..).zip(&self.header) {
            sheet.write_string_with_format(0, column, text, &bold)?;
        }
        for (row, cells) in (1u32..).zip(&self.rows) {
            for (column, text) in (0u16..).zip(cells) {
                match text.parse::<f64>() {
                    Ok(quantity) if usize::from(column) >= first_number => sheet.write_number(row, column, quantity)?,
                    _ => sheet.write_string(row, column, text)?,
                };
            }
        }
        sheet.set_freeze_panes(1, 0)?;
        sheet.autofit();
        workbook.save_to_buffer()
    }
}

/// Escape text for HTML element content and attribute values.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests;
