//! `pcbcraft-cli rules`: write the rules of a board to a file, and reuse them in another project.
//! The same commands as over MCP do the work, so files and refusals are the same.

use std::{
    ffi::OsString,
    fmt::Write as _,
    fs::File,
    io::{self, Read, Write as _},
    path::{Path, PathBuf},
};

use pcbcraft_engine::{
    Session, SessionScope,
    persistence::prepare_opened,
    rule_set::{
        APPLY_TEMPLATE, DIFF, EXPORT, EXPORT_CSV, EXPORT_TEMPLATE, IMPORT, IMPORT_CSV, MAX_BYTES, PREVIEW, PREVIEW_CSV, PREVIEW_TEMPLATE,
        RuleCsvDocument, RuleSet, RuleTemplate, TemplateBindings,
    },
};
use serde_json::{Value, json};

use crate::{merge, new_output::NewOutput};

/// Export formats supported by `pcbcraft-cli rules export`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportFormat {
    Json,
    Template,
    Csv,
}

/// Input format for `pcbcraft-cli rules preview` and `rules import`.
enum ImportFormat {
    Json,
    Csv,
    Template { bindings: Option<PathBuf> },
}

/// Read the options after the paths: `--csv` or `--template` (with optional `--bindings FILE`),
/// `--remove-missing`, and `--looser`, each at most once. Anything else gives `None`.
fn options(options: &[OsString]) -> Option<(ImportFormat, Value)> {
    let (mut csv, mut template, mut remove_missing, mut looser) = (false, false, false, false);
    let mut bindings: Option<PathBuf> = None;
    let mut iter = options.iter();
    while let Some(option) = iter.next() {
        match option.to_str()? {
            "--csv" => {
                if std::mem::replace(&mut csv, true) {
                    return None;
                }
            }
            "--template" => {
                if std::mem::replace(&mut template, true) {
                    return None;
                }
            }
            "--bindings" => {
                if bindings.is_some() {
                    return None;
                }
                bindings = Some(PathBuf::from(iter.next()?));
            }
            "--remove-missing" => {
                if std::mem::replace(&mut remove_missing, true) {
                    return None;
                }
            }
            "--looser" => {
                if std::mem::replace(&mut looser, true) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if (csv && template) || (bindings.is_some() && !template) {
        return None;
    }
    let format = if csv {
        ImportFormat::Csv
    } else if template {
        ImportFormat::Template { bindings }
    } else {
        ImportFormat::Json
    };
    Some((format, json!({"remove_missing": remove_missing, "apply_looser_limits": looser})))
}

/// Run `rules` with the arguments after it. `None` when they are not understood; the inner result
/// tells whether a preview or import was refused, after listing why.
pub fn run(args: &[OsString]) -> Option<Result<bool, String>> {
    match args {
        [action, project, output, rest @ ..] if action == "export" => {
            let format = match rest {
                [] => ExportFormat::Json,
                [flag] if flag == "--template" => ExportFormat::Template,
                [flag] if flag == "--csv" => ExportFormat::Csv,
                _ => return None,
            };
            Some(export(Path::new(project), Path::new(output), format).map(|()| true))
        }
        [action, project, rules, rest @ ..] if action == "preview" => {
            let (format, params) = options(rest)?;
            Some(compare(Path::new(project), Path::new(rules), None, format, params))
        }
        [action, project, rules, output, rest @ ..] if action == "import" => {
            let (format, params) = options(rest)?;
            Some(compare(Path::new(project), Path::new(rules), Some(Path::new(output)), format, params))
        }
        [action, before, after, rest @ ..] if action == "diff" => {
            let as_json = match rest {
                [] => false,
                [flag] if flag == "--json" => true,
                _ => return None,
            };
            Some(diff(Path::new(before), Path::new(after), as_json).map(|()| true))
        }
        _ => None,
    }
}

/// Write the rules of `project` to the new file `output`. The project is never changed.
fn export(project: &Path, output: &Path, format: ExportFormat) -> Result<(), String> {
    let (snapshot, folder) =
        pcbcraft_storage::preview_with_folder_root(project).map_err(|error| format!("could not open {}: {error}", project.display()))?;
    let destination = NewOutput::bind(output, folder.as_ref(), "rules output")?;
    let mut session = Session::with_scope(SessionScope::ReadOnly);
    session.open_snapshot(snapshot);
    let document = match format {
        ExportFormat::Json => {
            let reply = session.execute(EXPORT, &json!({})).map_err(|error| error.to_string())?;
            let bytes = serde_json::to_vec(&reply["rule_set"]).map_err(|error| error.to_string())?;
            RuleSet::decode(&bytes)?.encode()?
        }
        ExportFormat::Template => {
            let reply = session.execute(EXPORT_TEMPLATE, &json!({})).map_err(|error| error.to_string())?;
            let bytes = serde_json::to_vec(&reply["template"]).map_err(|error| error.to_string())?;
            RuleTemplate::decode(&bytes)?.encode()?
        }
        ExportFormat::Csv => {
            let reply = session.execute(EXPORT_CSV, &json!({})).map_err(|error| error.to_string())?;
            let text = reply["csv"].as_str().ok_or("rules.export_csv did not return CSV text")?;
            RuleCsvDocument::decode(text.as_bytes())?.encode()?.into_bytes()
        }
    };
    destination.write(&document)?;
    print(&format!("Rules written to {}\n", output.display()))
}

/// Compare the file `rules` with `project` and print every difference. With an `output`, a new
/// project with the rules is written there, unless the import is refused. Returns whether the rules
/// can be imported. The input project is never changed.
fn compare(project: &Path, rules: &Path, output: Option<&Path>, format: ImportFormat, mut params: Value) -> Result<bool, String> {
    let (snapshot, folder): (_, Option<PathBuf>) = merge::open(project)?;
    let destination = output.map(|output| merge::outside_folders(output, [(project, folder)])).transpose()?;
    let (preview_cmd, import_cmd) = match format {
        ImportFormat::Csv => {
            let document = read_csv(rules).map_err(|error| format!("could not read {}: {error}", rules.display()))?;
            params["csv"] = json!(document);
            (PREVIEW_CSV, IMPORT_CSV)
        }
        ImportFormat::Template { bindings } => {
            let template = read_template(rules).map_err(|error| format!("could not read {}: {error}", rules.display()))?;
            params["template"] = serde_json::to_value(template).map_err(|error| error.to_string())?;
            if let Some(bindings_path) = bindings {
                let decoded = read_bindings(&bindings_path).map_err(|error| format!("could not read {}: {error}", bindings_path.display()))?;
                params["bindings"] = serde_json::to_value(decoded).map_err(|error| error.to_string())?;
            }
            (PREVIEW_TEMPLATE, APPLY_TEMPLATE)
        }
        ImportFormat::Json => {
            let document = read(rules).map_err(|error| format!("could not read {}: {error}", rules.display()))?;
            params["document"] = serde_json::to_value(document).map_err(|error| error.to_string())?;
            (PREVIEW, IMPORT)
        }
    };
    let mut session = Session::default();
    session.open_snapshot(prepare_opened(snapshot).map_err(|error| format!("could not read {}: {error}", project.display()))?);
    let review = session.execute(preview_cmd, &params).map_err(|error| error.to_string())?;
    print(&describe(&review))?;
    if review["acceptance"].is_null() {
        return Ok(false);
    }
    if let (Some(output), Some(destination)) = (output, destination) {
        params["acceptance"] = review["acceptance"].clone();
        params["expected_revision"] = review["revision"].clone();
        session.apply(import_cmd, &params).map_err(|error| error.to_string())?;
        merge::create(session.snapshot().ok_or("no project is open")?, &destination)?;
        print(&format!("Project with the rules written to {}\n", output.display()))?;
    }
    Ok(true)
}

/// Escape terminal control characters in error messages that may quote untrusted file text.
fn escape_controls(error: String) -> String {
    error.chars().fold(String::with_capacity(error.len()), |mut text, letter| {
        if letter.is_control() {
            text.extend(letter.escape_default());
        } else {
            text.push(letter);
        }
        text
    })
}

/// Read at most `MAX_BYTES + 1` bytes from `path` so oversized files are rejected before parsing.
fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_BYTES).unwrap_or(u64::MAX).saturating_add(1);
    File::open(path).and_then(|file| file.take(limit).read_to_end(&mut bytes)).map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Read a rule set file, without reading more than it may hold. The message about a bad file can
/// quote it, so control characters are escaped before they reach a terminal.
fn read(path: &Path) -> Result<RuleSet, String> {
    let bytes = read_bounded(path)?;
    RuleSet::decode(&bytes).map_err(escape_controls)
}

/// Read a rules CSV file without exceeding [`MAX_BYTES`], returning its canonical text.
fn read_csv(path: &Path) -> Result<String, String> {
    let bytes = read_bounded(path)?;
    RuleCsvDocument::decode(&bytes).and_then(|doc| doc.encode()).map_err(escape_controls)
}

/// Read a rule template file without exceeding [`MAX_BYTES`].
fn read_template(path: &Path) -> Result<RuleTemplate, String> {
    let bytes = read_bounded(path)?;
    RuleTemplate::decode(&bytes).map_err(escape_controls)
}

/// Read a template bindings JSON file without exceeding [`MAX_BYTES`].
fn read_bindings(path: &Path) -> Result<TemplateBindings, String> {
    let bytes = read_bounded(path)?;
    TemplateBindings::decode(&bytes).map_err(escape_controls)
}

/// Add the values of a whole record below its row, one line for each field. Nested fields are
/// joined with dots; lists stay on one line.
fn list_values(text: &mut String, path: &str, value: &Value) {
    match value {
        Value::Object(fields) => {
            for (field, value) in fields {
                match path {
                    // The row names the record already, and shows IDs only where they differ.
                    "" if matches!(field.as_str(), "id" | "name") => {}
                    "" => list_values(text, field, value),
                    _ => list_values(text, &format!("{path}.{field}"), value),
                }
            }
        }
        _ => {
            let _ = writeln!(text, "  {path}: {value}");
        }
    }
}

/// The preview as text: each difference, with all values of an added or removed record, the records
/// matched under another ID, then what stops the import. A `kept` row whose value still changes,
/// because the file adds a check, shows both values like a change does.
fn describe(review: &Value) -> String {
    let mut text = String::new();
    let is_template = review["mapping"]["boards"].is_array();
    let rows = review["rows"].as_array().map(Vec::as_slice).unwrap_or_default();
    if rows.is_empty() {
        text.push_str("No differences.\n");
    }
    for row in rows {
        let change = row["change"].as_str().unwrap_or_default();
        if row["section"].as_str() == Some("class_memberships") {
            let net = row["id"].as_str().unwrap_or_default();
            let class = row["field"].as_str().unwrap_or_default();
            let _ = write!(text, "{change}: net {net}, class {class}");
        } else {
            let mut holder = match (row["section"].as_str(), row["name"].as_str()) {
                (Some("net_classes"), Some(name)) => format!("net class \"{name}\""),
                (Some("scoped_rules"), Some(name)) => format!("design rule \"{name}\""),
                _ => "board".to_owned(),
            };
            if is_template && matches!(row["section"].as_str(), Some("net_classes" | "scoped_rules")) {
                match (row["slot"].as_u64(), row["id"].as_str()) {
                    (Some(slot), Some(id)) => {
                        let _ = write!(holder, " [slot {slot}, {id}]");
                    }
                    (Some(slot), None) => {
                        let _ = write!(holder, " [slot {slot}]");
                    }
                    (None, Some(id)) => {
                        let _ = write!(holder, " [{id}]");
                    }
                    (None, None) => {}
                }
            }
            let _ = write!(text, "{change}: {holder}");
            if let Some(field) = row["field"].as_str() {
                let _ = match change {
                    "kept" if row["before"] == row["after"] => write!(text, ", {field} stays {}", row["before"]),
                    _ => write!(text, ", {field}: {} -> {}", row["before"], row["after"]),
                };
            }
        }
        if let Some(reason) = row["reason"].as_str() {
            let _ = write!(text, " ({reason})");
        }
        text.push('\n');
        if row["field"].is_null() {
            list_values(&mut text, "", if row["after"].is_null() { &row["before"] } else { &row["after"] });
        }
    }
    let mapping = &review["mapping"];
    if mapping["boards"].is_array() {
        for (label, key) in [("board", "boards"), ("net class", "net_classes"), ("net", "nets"), ("design rule", "scoped_rules")] {
            for entry in mapping[key].as_array().into_iter().flatten() {
                let slot = entry["slot"].as_u64().unwrap_or_default();
                let by = entry["by"].as_str().unwrap_or_default();
                if by == "created" {
                    let name = entry["name"].as_str().unwrap_or_default();
                    let _ = writeln!(text, "bound: {label} slot {slot} -> create \"{name}\"");
                } else if let Some(id) = entry["project"].as_str() {
                    if let Some(name) = entry["name"].as_str() {
                        let _ = writeln!(text, "bound: {label} slot {slot} -> \"{name}\" ({id})");
                    } else {
                        let _ = writeln!(text, "bound: {label} slot {slot} -> {id}");
                    }
                }
            }
        }
    } else {
        let classes = mapping["net_classes"].as_array().into_iter().flatten();
        for entry in std::iter::once(&mapping["board"]).chain(classes).filter(|entry| entry["file"] != entry["project"]) {
            let holder = entry["name"].as_str().map_or_else(|| "board".to_owned(), |name| format!("net class \"{name}\" by name"));
            let id = |side: &str| entry[side].as_str().unwrap_or_default().to_owned();
            let _ = writeln!(text, "matched: {holder}, {} -> {}", id("file"), id("project"));
        }
    }
    if review["acceptance"].is_string()
        && let Some(summary) = review["diff"]["summary"].as_object()
    {
        let added = summary.get("added").and_then(Value::as_u64).unwrap_or_default();
        let changed = summary.get("changed").and_then(Value::as_u64).unwrap_or_default();
        let removed = summary.get("removed").and_then(Value::as_u64).unwrap_or_default();
        let _ = writeln!(text, "summary: {added} added, {changed} changed, {removed} removed");
    }
    let unresolved = review["unresolved"].as_array().into_iter().flatten().filter_map(|entry| entry["message"].as_str());
    let errors = review["errors"].as_array().into_iter().flatten().filter_map(Value::as_str);
    for reason in unresolved.chain(errors) {
        let _ = writeln!(text, "refused: {reason}");
    }
    text
}

/// Compare two rule set files and print each changed rule once, as readable text or JSON.
/// Neither input file is modified.
fn diff(before: &Path, after: &Path, as_json: bool) -> Result<(), String> {
    let before_doc = read(before).map_err(|error| format!("could not read {}: {error}", before.display()))?;
    let after_doc = read(after).map_err(|error| format!("could not read {}: {error}", after.display()))?;
    let params = json!({
        "before": serde_json::to_value(before_doc).map_err(|error| error.to_string())?,
        "after": serde_json::to_value(after_doc).map_err(|error| error.to_string())?,
    });
    let mut session = Session::with_scope(SessionScope::ReadOnly);
    let reply = session.execute(DIFF, &params).map_err(|error| error.to_string())?;
    if as_json {
        let report = json!({
            "mapping": reply["mapping"],
            "entries": reply["entries"],
            "summary": reply["summary"],
        });
        let mut text = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
        text.push('\n');
        print(&text)
    } else {
        print(&describe_diff(&reply))
    }
}

/// Format a [`DIFF`] reply as text: each changed rule once, with its changed fields indented
/// below it, followed by any records paired across different IDs.
fn describe_diff(reply: &Value) -> String {
    let mut text = String::new();
    let entries = reply["entries"].as_array().map(Vec::as_slice).unwrap_or_default();
    if entries.is_empty() {
        text.push_str("No differences.\n");
    }
    for entry in entries {
        let holder = match (entry["section"].as_str(), entry["name"].as_str()) {
            (Some("net_classes"), Some(name)) => format!("net class \"{name}\""),
            (Some("scoped_rules"), Some(name)) => format!("design rule \"{name}\""),
            _ => "board".to_owned(),
        };
        let change = entry["change"].as_str().unwrap_or_default();
        let _ = writeln!(text, "{change}: {holder}");
        if change == "changed" {
            for field in entry["fields"].as_array().into_iter().flatten() {
                let name = field["field"].as_str().unwrap_or_default();
                match field["change"].as_str() {
                    Some("added") => {
                        let _ = writeln!(text, "  added {name}: {}", field["after"]);
                    }
                    Some("removed") => {
                        let _ = writeln!(text, "  removed {name}: {}", field["before"]);
                    }
                    _ => {
                        let _ = writeln!(text, "  {name}: {} -> {}", field["before"], field["after"]);
                    }
                }
            }
        } else {
            list_values(&mut text, "", if entry["after"].is_null() { &entry["before"] } else { &entry["after"] });
        }
    }
    let mapping = &reply["mapping"];
    let classes = mapping["net_classes"].as_array().into_iter().flatten();
    for entry in std::iter::once(&mapping["board"]).chain(classes) {
        if let (Some(before), Some(after)) = (entry["before"].as_str(), entry["after"].as_str())
            && before != after
        {
            let holder = entry["name"].as_str().map_or_else(|| "board".to_owned(), |name| format!("net class \"{name}\" by name"));
            let _ = writeln!(text, "matched: {holder}, {before} -> {after}");
        }
    }
    text
}

/// Write `text` to stdout, reporting a closed stream instead of panicking.
fn print(text: &str) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(text.as_bytes()).and_then(|()| stdout.flush()).map_err(|error| format!("could not write the output: {error}"))
}
