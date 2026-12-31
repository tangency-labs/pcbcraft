//! Import the project-file settings whose meanings match native board rules.

use super::Imported;
use crate::{CommandError, Session, board::rules};
use serde_json::{Value, json};

/// Apply supported project defaults to a converted board and report unconverted settings.
/// An out-of-range setting leaves the imported geometry available with its native defaults.
/// Net classes are created here only for a project without a board.
pub fn apply(imported: &mut Imported, settings: &Value) -> Result<(), CommandError> {
    apply_variables(imported, settings)?;
    apply_board_defaults(imported, settings)
}

/// Apply board defaults after the schematic has already imported project variables. Without a
/// board, create the named net classes; a board's import adds them once its nets are known.
pub fn apply_board_defaults(imported: &mut Imported, settings: &Value) -> Result<(), CommandError> {
    let design_rules = &settings["board"]["design_settings"]["rules"];
    let net_settings = &settings["net_settings"];
    let default_class = net_settings["classes"].as_array().and_then(|classes| classes.iter().find(|entry| entry["name"] == "Default"));
    let Some(target) = imported.project.board_target() else {
        if !design_rules.is_null() || default_class.is_some() {
            imported.report.note("KiCad board defaults left out because the project has no imported board");
        }
        return import_net_classes(imported, settings);
    };
    if design_rules.is_null() && default_class.is_none() {
        return Ok(());
    }
    let mm = |object: &Value, field| -> Option<i64> {
        let value = object[field].as_f64()? * 1_000_000.;
        (0. ..=crate::schematic::MAX_CENTER_NM as f64).contains(&value).then(|| value.round() as i64)
    };
    let defaults = rules::Values::default();
    let floor = |field, fallback| mm(design_rules, field).unwrap_or(fallback);
    let preference = |field, fallback| default_class.and_then(|class| mm(class, field)).unwrap_or(fallback);
    let min_via_diameter_nm = floor("min_via_diameter", defaults.min_via_diameter_nm).max(defaults.min_via_diameter_nm);
    let min_via_drill_nm = floor("min_through_hole_diameter", defaults.min_via_drill_nm).max(defaults.min_via_drill_nm);
    let min_annular_ring_nm = floor("min_via_annular_width", defaults.min_annular_ring_nm);
    let min_track_width_nm = floor("min_track_width", defaults.min_track_width_nm);
    let preferred_via_drill_nm = preference("via_drill", defaults.preferred_via_drill_nm).max(min_via_drill_nm);
    let values = rules::Values {
        clearance_nm: mm(design_rules, "min_clearance").unwrap_or(0).max(preference("clearance", defaults.clearance_nm)),
        edge_clearance_nm: floor("min_copper_edge_clearance", defaults.edge_clearance_nm),
        min_track_width_nm,
        min_annular_ring_nm,
        min_via_diameter_nm,
        min_via_drill_nm,
        preferred_track_width_nm: preference("track_width", defaults.preferred_track_width_nm).max(min_track_width_nm),
        preferred_via_drill_nm,
        preferred_via_diameter_nm: preference("via_diameter", defaults.preferred_via_diameter_nm)
            .max(min_via_diameter_nm)
            .max(preferred_via_drill_nm + (2 * min_annular_ring_nm).max(1)),
        ..defaults
    };
    let mut scratch = Session::default();
    scratch.open_snapshot(imported.project.clone());
    let params = rules::set_rules_params(target.board, scratch.revision(), Some(values));
    match scratch.apply(rules::SET_RULES, &params) {
        Ok(_) => {}
        Err(CommandError::InvalidParams(reason)) => imported.report.note(&format!("KiCad board defaults left out: {reason}")),
        Err(error) => return Err(error),
    }
    apply_silkscreen_clearance(&mut scratch, target, &design_rules["min_silk_clearance"], &mut imported.report)?;
    imported.project = scratch.snapshot().ok_or_else(|| CommandError::NotFound("imported project is missing".into()))?;
    imported.report.note("other KiCad project rules and settings left out");
    Ok(())
}

/// Set the board's silkscreen clearance from KiCad's `min_silk_clearance` in millimetres, keeping
/// its other silkscreen settings. A file without the setting keeps the native clearance. A value
/// that is not a number, is negative or is over the native limit is left out and reported.
fn apply_silkscreen_clearance(
    scratch: &mut Session,
    target: crate::board::view::BoardTarget,
    setting: &Value,
    report: &mut super::Report,
) -> Result<(), CommandError> {
    if setting.is_null() {
        return Ok(());
    }
    let Some(view) = scratch.project().and_then(|project| project.board_view(target)) else {
        return Err(CommandError::NotFound("the imported board is missing".into()));
    };
    let current = view.silkscreen();
    // Checked before rounding, so a tiny negative value or one just past the limit isn't taken as 0 or 10 mm.
    let clearance = setting.as_f64().filter(|mm| (0. ..=10.).contains(mm)).map(|mm| (mm * 1_000_000.).round());
    let Some(clearance) = clearance.map(|nm| nm as i64) else {
        report.note(&format!("KiCad silkscreen clearance {setting} left out: expected a distance from 0 to 10 mm"));
        return Ok(());
    };
    if clearance == current.pad_clearance_nm {
        return Ok(());
    }
    let settings = crate::board::silkscreen::Settings { pad_clearance_nm: clearance, ..current };
    let params = json!({"board":target.board,"settings":settings,"expected_revision":scratch.revision()});
    match scratch.apply(crate::SET_SILKSCREEN, &params) {
        Ok(_) => Ok(()),
        Err(CommandError::InvalidParams(reason)) => {
            report.note(&format!("KiCad silkscreen clearance {setting} mm left out: {reason}"));
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Create the named net classes of a project that has no board to assign them on.
fn import_net_classes(imported: &mut Imported, settings: &Value) -> Result<(), CommandError> {
    let mut project = (*imported.project).clone();
    super::net_classes::import(&mut project, settings, None, &mut imported.report)?;
    imported.project = std::sync::Arc::new(project);
    Ok(())
}

/// Apply project text variables before electrical names are validated or matched.
pub(super) fn apply_variables(imported: &mut Imported, settings: &Value) -> Result<(), CommandError> {
    if let Some(variables) = settings["text_variables"].as_object() {
        let mut names = std::collections::BTreeSet::new();
        for name in variables.keys() {
            if !names.insert(name.to_ascii_lowercase()) {
                return Err(CommandError::InvalidParams("KiCad text variables differing only in case cannot share the native parameter list".into()));
            }
        }
        let mut scratch = Session::default();
        scratch.open_snapshot(imported.project.clone());
        for (name, value) in variables {
            // Only accept a case variant when the native text resolver maps that exact token
            // to the same project field. The source collision check above still applies.
            if let Some(&standard) = crate::parameters::PROJECT_STANDARD.iter().find(|standard| standard.eq_ignore_ascii_case(name))
                && standard != name
                && crate::parameters::variable_sheet_key(name) != Some(standard)
            {
                return Err(CommandError::InvalidParams(format!(
                    "KiCad text variable {name} conflicts with a differently cased native standard parameter"
                )));
            }
            let Some(value) = value.as_str() else {
                imported.report.note(&format!("KiCad text variable {name} left out: expected a string"));
                continue;
            };
            match scratch.apply(crate::parameters::SET, &json!({"scope":"project","name":name,"value":value,"expected_revision":scratch.revision()}))
            {
                Ok(_) => {}
                Err(CommandError::InvalidParams(reason) | CommandError::CapExceeded(reason)) => {
                    imported.report.note(&format!("KiCad text variable {name} left out: {reason}"));
                }
                Err(error) => return Err(error),
            }
        }
        imported.project = scratch.snapshot().ok_or_else(|| CommandError::NotFound("imported project is missing".into()))?;
    }
    Ok(())
}
