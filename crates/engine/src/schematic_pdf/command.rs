//! The schematic PDF as a command: one addressed sheet, or every sheet with bookmarks and links.

use super::{PdfError, Print, PrintStyle, export_project_with_style, export_with_style};
use crate::{Command, CommandError, Param, ParamKind, Project, Session, SheetTarget, board::fabrication::file_part};
use base64::Engine as _;
use serde_json::{Value, json};

/// Generate the schematic as one PDF, without editing it.
pub const EXPORT_PDF: &str = "schematic.export_pdf";

pub(crate) const COMMAND: Command = Command {
    id: EXPORT_PDF,
    title: "Export Schematic PDF",
    summary: "Draw the schematic as one vector PDF without editing the project: every sheet in page order with bookmarks and links between sheets, or only the given sheet. Each page has its sheet's paper size and frame, and its text can be searched. Parts that are not fitted are crossed out. A variant prints its own values and name. Returns the suggested file name, its base64 contents and the page count; the caller writes the file.",
    params: &[
        Param { required: false, summary: "Only this sheet UUID; default every sheet", ..crate::sheets::SHEET },
        Param { name: "style", required: false, summary: "monochrome (default) or color", kind: ParamKind::PrintStyle },
        crate::VARIANT,
    ],
};

impl PrintStyle {
    /// The command's name of each style, in the order they are offered.
    pub const ALL: [(Self, &str); 2] = [(Self::Monochrome, "monochrome"), (Self::Color, "color")];

    /// The style with this command name, or `None` for any other text.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|(_, known)| *known == name).map(|(style, _)| style)
    }
}

/// One generated schematic PDF.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchematicPdf {
    /// Suggested file name: `<project>-Schematic.pdf`, or `<project>-<sheet>.pdf` for one sheet,
    /// with the variant's name at the end.
    pub name: String,
    pub pages: usize,
    /// The PDF document.
    pub bytes: Vec<u8>,
}

impl Project {
    /// Draw `sheet`, or every sheet when it is `None`, as `print` says.
    ///
    /// # Errors
    /// Those of [`export_project_with_style`]: no document is returned when any page cannot be drawn.
    pub fn schematic_pdf(&self, sheet: Option<SheetTarget>, print: Print) -> Result<SchematicPdf, PdfError> {
        let (part, pages, bytes) = match sheet {
            Some(target) => {
                let name = self.sheets().find(|sheet| sheet.target == target).ok_or(PdfError::UnknownSheet)?.name;
                (name, 1, export_with_style(self, target, print)?)
            }
            None => ("Schematic", self.occurrence_instances().sheet_occurrences.len(), export_project_with_style(self, print)?),
        };
        let build = print.variant.map_or_else(String::new, |variant| format!("-{}", file_part(&variant.name)));
        Ok(SchematicPdf { name: format!("{}-{}{build}.pdf", file_part(&self.name), file_part(part)), pages, bytes })
    }
}

impl Session {
    /// Answer [`EXPORT_PDF`] with the PDF as base64 and its page count. Edits nothing.
    pub(crate) fn schematic_pdf_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let sheet = params.get("sheet").and_then(Value::as_str).map(|id| project.resolve_sheet(Some(id))).transpose()?;
        let style = params.get("style").and_then(Value::as_str).and_then(PrintStyle::parse).unwrap_or_default();
        let variant = project.selected_variant(params)?;
        let pdf = project.schematic_pdf(sheet, Print { style, variant }).map_err(|error| CommandError::Unavailable(error.to_string()))?;
        let contents = base64::engine::general_purpose::STANDARD.encode(&pdf.bytes);
        Ok(json!({"revision": self.revision, "file": {"name": pdf.name, "encoding": "base64", "contents": contents}, "pages": pdf.pages}))
    }
}

#[cfg(test)]
mod tests;
