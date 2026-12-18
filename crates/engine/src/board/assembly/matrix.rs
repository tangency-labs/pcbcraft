//! Side-by-side assembly review, including parts excluded from manufacturing outputs.
use super::{Grid, variants};
use crate::Project;
use serde_json::json;
use std::collections::BTreeMap;

/// One row per physical component, keyed independently of its editable reference.
pub struct Matrix {
    pub header: Vec<String>,
    pub rows: Vec<(String, Vec<String>)>,
}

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
    /// Build in component-table order, not the current dialog sort order.
    pub fn variant_matrix(&self) -> Matrix {
        let builds = self.assembly_variants();
        let mut header = vec!["Reference".into(), "Value".into(), "Base".into()];
        header.extend(builds.iter().map(|build| build.name.clone()));
        let assignments =
            if builds.iter().any(|build| !build.substitutions.is_empty()) { self.effective_package_assignments() } else { BTreeMap::new() };
        let parts: BTreeMap<_, _> = self.components().map(|part| (part.id(), part)).collect();
        let mut rows = Vec::new();
        for row in self.component_rows() {
            let part = parts[&row.component];
            let mut cells = vec![row.reference, row.value, fitted(!part.metadata.attributes.do_not_populate).to_owned()];
            for build in builds {
                let mut cell = fitted(build.fitted(part)).to_owned();
                if build.choice(part).is_none() {
                    cell.push_str(" (Base)");
                }
                if let Some(fields) = build.overrides.get(&part.ordinal) {
                    for (name, value) in fields.iter() {
                        cell.push_str(&format!("; {name}={value}"));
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
            rows.push((row.component, cells));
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
