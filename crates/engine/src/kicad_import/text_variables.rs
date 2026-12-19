//! Validate source electrical expressions separately from native parameter resolution.
//!
//! This slice accepts declared project variables on field-free flat labels. Published
//! KiCad 9 user documentation describes additional object and sheet contexts; those are
//! refused here until their source metadata can be carried without changing connectivity.

use super::Imported;
use crate::CommandError;
use pcbcraft_kicad::schematic::Schematic;
use serde_json::Value;

/// Refuse unmodeled electrical contexts before conversion. Plain formatting needs no context.
pub(super) fn validate_source(source: &Schematic, settings: Option<&Value>, flat: bool) -> Result<(), CommandError> {
    let mut expanded_labels = std::collections::BTreeMap::new();
    for label in &source.labels {
        if !label.name.contains("${") {
            continue;
        }
        if !flat || label.has_fields {
            return Err(refusal(&label.name, "sheet or label-field context is not supported"));
        }
        let expanded = expand(&label.name, settings, 0, &mut 0).map_err(|reason| refusal(&label.name, reason))?;
        if super::buses::bus_name(&label.name) || super::buses::bus_name(&expanded) {
            return Err(refusal(&label.name, "variable-based bus names are not supported"));
        }
        expanded_labels.insert(label.name.as_str(), expanded);
    }
    if !expanded_labels.is_empty() {
        validate_marker_kinds(source, &expanded_labels)?;
    }
    for symbol in &source.symbols {
        if let Some(definition) = source.lib_symbols.get(&symbol.lib_symbol)
            && definition.power
            && let Some(value) = symbol.property("Value").or_else(|| definition.property("Value"))
            && value.contains("${")
        {
            return Err(refusal(value, "power-symbol variable context is not supported"));
        }
    }
    for pin in source.sheets.iter().flat_map(|sheet| &sheet.pins) {
        if pin.name.contains("${") {
            return Err(refusal(&pin.name, "sheet-pin variable context is not supported"));
        }
    }
    Ok(())
}

/// Keep the flat importer’s mixed-marker refusal when a variable expands to the same name.
fn validate_marker_kinds(source: &Schematic, expanded: &std::collections::BTreeMap<&str, String>) -> Result<(), CommandError> {
    let mut kinds = std::collections::BTreeMap::<&str, u8>::new();
    for label in &source.labels {
        let name = expanded.get(label.name.as_str()).map_or(label.name.as_str(), String::as_str);
        let kind = if label.kind == pcbcraft_kicad::schematic::LabelKind::Global { 1 } else { 2 };
        *kinds.entry(name).or_default() |= kind;
    }
    for value in source.symbols.iter().filter_map(|symbol| {
        let definition = source.lib_symbols.get(&symbol.lib_symbol)?;
        (definition.power && !super::is_power_flag(definition)).then(|| symbol.property("Value").or_else(|| definition.property("Value"))).flatten()
    }) {
        *kinds.entry(value).or_default() |= 4;
    }
    for (authored, name) in expanded {
        if kinds.get(name.as_str()).is_some_and(|kind| kind.count_ones() > 1) {
            return Err(refusal(authored, "the expanded name is used by different kinds of electrical marker"));
        }
    }
    Ok(())
}

/// Apply variables transactionally, then ensure native resolution matches source-only expansion.
/// A native `@` reference or escape inside a source value must never alter electrical identity.
pub(super) fn finish(imported: &mut Imported, settings: Option<&Value>) -> Result<(), CommandError> {
    if let Some(settings) = settings {
        super::project_settings::apply_variables(imported, settings)?;
    }
    for sheet in imported.project.sheets.iter() {
        for name in sheet.net_labels.iter().map(|label| &label.name).chain(sheet.labels.iter().map(|label| &label.name)) {
            if name.contains("${") {
                let expected = expand(name, settings, 0, &mut 0).map_err(|reason| refusal(name, reason))?;
                if imported.project.resolved_net_name(name) != expected {
                    return Err(refusal(name, "source and native variable resolution differ"));
                }
            }
        }
    }
    Ok(())
}

/// Produce a contextual import error rather than silently adopting a native metadata default.
fn refusal(name: &str, reason: &str) -> CommandError {
    CommandError::InvalidParams(format!("KiCad electrical text expression {name:?} cannot be imported exactly: {reason}"))
}

/// Expand only explicitly supplied custom project variables, with no native `@` interpretation.
/// Bound recursion, lookup attempts and output before allocating an oversized scalar name.
fn expand(text: &str, settings: Option<&Value>, depth: usize, lookups: &mut usize) -> Result<String, &'static str> {
    if depth > 8 {
        return Err("variable nesting exceeds eight levels");
    }
    let mut remaining = text;
    let mut output = String::new();
    while let Some(start) = remaining.find("${") {
        append(&mut output, &remaining[..start])?;
        let token = &remaining[start..];
        let (name, raw) = pcbcraft_text::variable_at(token).ok_or("malformed variable token")?;
        *lookups += 1;
        if *lookups > 256 {
            return Err("variable lookup limit exceeded");
        }
        if system_name(name) {
            return Err("system or object variable context is not supported for imported electrical names");
        }
        let value = settings
            .and_then(|settings| settings["text_variables"].get(name))
            .and_then(Value::as_str)
            .ok_or("a declared project text variable is required; select the .kicad_pro file")?;
        if value.len() > crate::parameters::MAX_VALUE_LEN {
            return Err("project variable exceeds the native parameter value limit");
        }
        append(&mut output, &expand(value, settings, depth + 1, lookups)?)?;
        remaining = &token[raw.len()..];
    }
    append(&mut output, remaining)?;
    if depth == 0 && (output.is_empty() || output.trim() != output || output.chars().any(char::is_control)) {
        return Err("variable result is not a valid scalar net name");
    }
    Ok(output)
}

/// Append within the native scalar-name character budget.
fn append(output: &mut String, value: &str) -> Result<(), &'static str> {
    if output.chars().count() + value.chars().take(crate::MAX_NAME + 1).count() > crate::MAX_NAME {
        return Err("variable result exceeds the scalar net-name limit");
    }
    output.push_str(value);
    Ok(())
}

/// Exclude the context-sensitive names documented in the KiCad 9 Schematic Editor manual.
/// Non-identifier expressions include cross-references, functions and page-number variables.
fn system_name(name: &str) -> bool {
    !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        || name.starts_with("COMMENT")
        || matches!(
            name,
            "COMPANY"
                | "CURRENT_DATE"
                | "FILENAME"
                | "FILEPATH"
                | "ISSUE_DATE"
                | "KICAD_VERSION"
                | "PAPER"
                | "PROJECTNAME"
                | "REVISION"
                | "SHEETFILE"
                | "SHEETNAME"
                | "SHEETPATH"
                | "TITLE"
                | "DATASHEET"
                | "DESCRIPTION"
                | "FOOTPRINT"
                | "FOOTPRINT_LIBRARY"
                | "FOOTPRINT_NAME"
                | "OP"
                | "REFERENCE"
                | "SHORT_REFERENCE"
                | "SYMBOL_DESCRIPTION"
                | "SYMBOL_KEYWORDS"
                | "SYMBOL_LIBRARY"
                | "SYMBOL_NAME"
                | "UNIT"
                | "VALUE"
                | "DNP"
                | "EXCLUDE_FROM_BOARD"
                | "EXCLUDE_FROM_BOM"
                | "EXCLUDE_FROM_SIM"
                | "CONNECTION_TYPE"
                | "NET_CLASS"
                | "NET_NAME"
                | "SHORT_NET_NAME"
                | "INTERSHEETREFS"
        )
}
