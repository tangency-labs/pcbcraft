//! Side-by-side assembly review of the parts the BOM or placement file can list, in the BOM's
//! natural reference order.
use super::{Grid, board_parts, in_assembly_outputs, variants};
use crate::Project;
use serde_json::json;
use std::collections::BTreeMap;

/// One row per physical component, keyed independently of its editable reference.
pub struct Matrix {
    pub header: Vec<String>,
    pub rows: Vec<(String, Vec<String>)>,
}

/// Export the complete assembly comparison as a CSV file.
pub const EXPORT_VARIANT_MATRIX: &str = "project.export_variant_matrix";

impl crate::Session {
    /// Return one UTF-8 file, refusing a closed project or any stale build.
    pub(crate) fn export_variant_matrix(&self) -> Result<serde_json::Value, crate::CommandError> {
        let contents = self.open_project()?.variant_matrix_csv()?;
        Ok(json!({"revision":self.revision(),"file":{"name":"Variants.csv","encoding":"utf-8","contents":contents}}))
    }
}

/// Display the effective population, independent of output exclusions.
fn fitted(value: bool) -> &'static str {
    if value { "Fitted" } else { "Not fitted" }
}

impl variants::Variant {
    /// Schematic preview annotations, independent of output exclusions.
    pub fn preview_mark(&self, part: &crate::schematic::PartInstance) -> Option<&'static str> {
        match (self.fitted(part), self.substitutions.contains_key(&part.ordinal)) {
            (false, true) => Some("Not fitted · Substitute"),
            (false, false) => Some("Not fitted"),
            (true, true) => Some("Substitute"),
            (true, false) => None,
        }
    }
}

impl Project {
    /// One row per part an assembly output can list (`in_assembly_outputs`), in natural
    /// reference order as the BOM sorts, not the current dialog sort order. Power symbols and
    /// other parts excluded from the board, or from both the BOM and the placement file, have no
    /// row unless they carry attached BOM-only parts; a part a build does not fit keeps its row
    /// and reads `Not fitted`. A value override reads as the build's BOM lists it
    /// ([`variants::Variant::shown_value`]).
    pub fn variant_matrix(&self) -> Matrix {
        let builds = self.assembly_variants();
        let mut header = vec!["Reference".into(), "Value".into(), "Base".into()];
        header.extend(builds.iter().map(|build| build.name.clone()));
        let assignments =
            if builds.iter().any(|build| !build.substitutions.is_empty()) { self.effective_package_assignments() } else { BTreeMap::new() };
        let mut rows = Vec::new();
        for part in board_parts(self, in_assembly_outputs) {
            let mut cells =
                vec![part.reference().to_owned(), part.display_value().into_owned(), fitted(!part.metadata.attributes.do_not_populate).to_owned()];
            for build in builds {
                let mut cell = fitted(build.fitted(part)).to_owned();
                if build.choice(part).is_none() {
                    cell.push_str(" (Base)");
                }
                if let Some(fields) = build.overrides.get(&part.ordinal) {
                    for (id, value) in fields.iter() {
                        let name = match id.as_str() {
                            "value" => "Value",
                            key => crate::schematic::fields::STANDARD
                                .iter()
                                .find_map(|&(field, label)| (key == field).then_some(label))
                                .or_else(|| part.metadata.fields.get(key).map(|field| field.name.as_str()))
                                .unwrap_or(key),
                        };
                        match id.as_str() {
                            "value" => cell.push_str(&format!("; {name}={}", build.shown_value(part, value))),
                            _ => cell.push_str(&format!("; {name}={value}")),
                        }
                    }
                }
                if let Some(sub) = build.substitutions.get(&part.ordinal) {
                    cell.push_str(&format!("; Substitute: {}", json!(sub.resolved.definition.reference())));
                    if let Some(record) = &sub.manufacturer {
                        cell.push_str(&format!(" {} {}", record.manufacturer, record.mpn));
                    }
                    match variants::mismatch(self, &assignments, part, sub) {
                        None => cell.push_str(&format!("; {}", variants::MAPPING_COMPATIBLE)),
                        Some(reason) => cell.push_str(&format!("; not mapping-compatible: {reason}")),
                    }
                    cell.push_str(&format!("; electrical suitability {}", variants::NOT_VERIFIED));
                }
                cells.push(cell);
            }
            rows.push((part.id(), cells));
        }
        Matrix { header, rows }
    }

    /// Refuse stale builds rather than silently dropping deleted components from the report.
    pub fn variant_matrix_csv(&self) -> Result<String, crate::CommandError> {
        for build in self.assembly_variants() {
            self.selected_variant(&json!({"variant": build.id}))?;
        }
        let Matrix { header, rows } = self.variant_matrix();
        Ok(Grid { header, rows: rows.into_iter().map(|(_, cells)| cells).collect() }.csv())
    }
}
