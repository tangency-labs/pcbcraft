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
use serde_json::{Value, json};

/// List the BOM rows of the project, per part or grouped, for Base or one variant.
pub const BOM: &str = "project.bom";
/// Export the BOM of the project as one CSV, TSV, XLSX or HTML file.
pub const EXPORT_BOM: &str = "project.export_bom";
/// The file formats [`EXPORT_BOM`] writes.
pub const FORMATS: [&str; 4] = ["csv", "tsv", "xlsx", "html"];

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
    summary: "List the project BOM. It is read from the schematic; no board is needed. Per part (default): one row per physical part not excluded from the BOM or the board, in natural reference order, with Value, Footprint (the package choice), Manufacturer, MPN, Datasheet, Description, Tolerance (only when a part states pcbcraft:tolerance), a column per custom field, DNP, Component ID and Quantity. Grouped: fitted parts with equal cells share a row with their references and quantity. A variant's fitted choices replace Base do-not-populate, and its field overrides and substituted parts replace the Base cells of those parts; a variant with substituted parts adds Substitution (mapping-compatible) and Electrical suitability (not verified) columns before DNP. Returns the column headers and rows of cell text without editing.",
    params: &[GROUPED, VARIANT],
};

pub(crate) const EXPORT_COMMAND: Command = Command {
    id: EXPORT_BOM,
    title: "Export BOM",
    summary: "Return the BOM table as one file. It edits nothing. Formats: csv (RFC 4180, CRLF, the same bytes as the board assembly export's BOM file), tsv, xlsx or html. Formula-like cells get a leading single quote in csv and tsv. Returns the suggested file name, its encoding (utf-8 text, or base64 for xlsx) and its contents; the caller writes the file.",
    params: &[Param { name: "format", required: true, summary: "csv, tsv, xlsx or html", kind: ParamKind::BomFormat }, GROUPED, VARIANT],
};

/// One exported BOM file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BomFile {
    /// Suggested file name: `<project>[-<variant>]-BOM[_Grouped].<format>`.
    pub name: String,
    pub bytes: Vec<u8>,
}

impl Session {
    /// The BOM file `params` asks for: `format`, optional `grouped` and `variant`. An unknown
    /// variant, one with stale choices, or an unknown format is refused.
    pub fn export_bom(&self, params: &Value) -> Result<BomFile, CommandError> {
        let format = params["format"].as_str().filter(|format| FORMATS.contains(format));
        let format = format.ok_or_else(|| CommandError::InvalidParams("`format` must be csv, tsv, xlsx or html.".into()))?;
        let (grid, grouped, name, _) = self.bom_grid(params)?;
        let title = format!("{name}-{}", if grouped { "BOM_Grouped" } else { "BOM" });
        let bytes = match format {
            "csv" => grid.csv().into_bytes(),
            "tsv" => grid.tsv().into_bytes(),
            "html" => grid.html(&title).into_bytes(),
            _ => grid.xlsx().map_err(|error| CommandError::Unavailable(format!("Could not write the workbook: {error}")))?,
        };
        Ok(BomFile { name: format!("{title}.{format}"), bytes })
    }

    /// Answer [`BOM`] with the table, or [`EXPORT_BOM`] with the file.
    pub(crate) fn bom_report(&self, id: &str, params: &Value) -> Result<Value, CommandError> {
        if id == EXPORT_BOM {
            let file = self.export_bom(params)?;
            let (encoding, contents) = if file.name.ends_with(".xlsx") {
                ("base64", base64::engine::general_purpose::STANDARD.encode(&file.bytes))
            } else {
                ("utf-8", String::from_utf8_lossy(&file.bytes).into_owned())
            };
            return Ok(json!({"revision": self.revision, "file": {"name": file.name, "encoding": encoding, "contents": contents}}));
        }
        let (grid, grouped, _, variant) = self.bom_grid(params)?;
        Ok(json!({"revision": self.revision, "grouped": grouped, "variant": variant, "columns": grid.header, "rows": grid.rows}))
    }

    /// The table, whether it is grouped, the file-name stem of the selected build and the
    /// variant's ID and name (null for Base).
    fn bom_grid(&self, params: &Value) -> Result<(Grid, bool, String, Value), CommandError> {
        let project = self.open_project()?;
        let variant = project.selected_variant(params)?;
        let grouped = params["grouped"].as_bool().unwrap_or(false);
        let name = stem(&project.name, variant.map(|variant| variant.name.as_str()));
        let selected = variant.map_or(Value::Null, |variant| json!({"id": variant.id, "name": variant.name}));
        Ok((Tables::new(project, variant)?.grid(grouped), grouped, name, selected))
    }
}

impl Grid {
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

    /// One worksheet named BOM: a bold, frozen header row, text cells, the last column
    /// (Quantity) as numbers, and fitted column widths. The creation time is fixed so the same
    /// table always gives the same bytes.
    fn xlsx(&self) -> Result<Vec<u8>, rust_xlsxwriter::XlsxError> {
        let mut workbook = Workbook::new();
        workbook.set_properties(&DocProperties::new().set_creation_datetime(&ExcelDateTime::from_ymd(1980, 1, 1)?));
        let sheet = workbook.add_worksheet().set_name("BOM")?;
        let bold = Format::new().set_bold();
        let last = self.header.len().saturating_sub(1);
        for (column, text) in (0u16..).zip(&self.header) {
            sheet.write_string_with_format(0, column, text, &bold)?;
        }
        for (row, cells) in (1u32..).zip(&self.rows) {
            for (column, text) in (0u16..).zip(cells) {
                match text.parse::<f64>() {
                    Ok(quantity) if usize::from(column) == last => sheet.write_number(row, column, quantity)?,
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
