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
    rule_set::{DIFF, EXPORT, EXPORT_TEMPLATE, IMPORT, MAX_BYTES, PREVIEW, RuleSet, RuleTemplate},
};
use serde_json::{Value, json};

use crate::{merge, new_output::NewOutput};

/// Read the options after the paths: `--remove-missing` and `--looser`, each at most once, as the
/// parameters of the import commands. Anything else gives `None`.
fn options(options: &[OsString]) -> Option<Value> {
    let (mut remove_missing, mut looser) = (false, false);
    for option in options {
        let switch = match option.to_str()? {
            "--remove-missing" => &mut remove_missing,
            "--looser" => &mut looser,
            _ => return None,
        };
        if std::mem::replace(switch, true) {
            return None;
        }
    }
    Some(json!({"remove_missing": remove_missing, "apply_looser_limits": looser}))
}

/// Run `rules` with the arguments after it. `None` when they are not understood; the inner result
/// tells whether a preview or import was refused, after listing why.
pub fn run(args: &[OsString]) -> Option<Result<bool, String>> {
    match args {
        [action, project, output, rest @ ..] if action == "export" => {
            let template = match rest {
                [] => false,
                [flag] if flag == "--template" => true,
                _ => return None,
            };
            Some(export(Path::new(project), Path::new(output), template).map(|()| true))
        }
        [action, project, rules, rest @ ..] if action == "preview" => {
            let params = options(rest)?;
            Some(compare(Path::new(project), Path::new(rules), None, params))
        }
        [action, project, rules, output, rest @ ..] if action == "import" => {
            let params = options(rest)?;
            Some(compare(Path::new(project), Path::new(rules), Some(Path::new(output)), params))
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
fn export(project: &Path, output: &Path, template: bool) -> Result<(), String> {
    let (snapshot, folder) =
        pcbcraft_storage::preview_with_folder_root(project).map_err(|error| format!("could not open {}: {error}", project.display()))?;
    let destination = NewOutput::bind(output, folder.as_ref(), "rules output")?;
    let mut session = Session::with_scope(SessionScope::ReadOnly);
    session.open_snapshot(snapshot);
    let (command, field) = if template { (EXPORT_TEMPLATE, "template") } else { (EXPORT, "rule_set") };
    let reply = session.execute(command, &json!({})).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec(&reply[field]).map_err(|error| error.to_string())?;
    let document = if template { RuleTemplate::decode(&bytes)?.encode()? } else { RuleSet::decode(&bytes)?.encode()? };
    destination.write(&document)?;
    print(&format!("Rules written to {}\n", output.display()))
}

/// Compare the file `rules` with `project` and print every difference. With an `output`, a new
/// project with the rules is written there, unless the import is refused. Returns whether the rules
/// can be imported. The input project is never changed.
fn compare(project: &Path, rules: &Path, output: Option<&Path>, mut params: Value) -> Result<bool, String> {
    let (snapshot, folder): (_, Option<PathBuf>) = merge::open(project)?;
    let destination = output.map(|output| merge::outside_folders(output, [(project, folder)])).transpose()?;
    let document = read(rules).map_err(|error| format!("could not read {}: {error}", rules.display()))?;
    params["document"] = serde_json::to_value(document).map_err(|error| error.to_string())?;
    let mut session = Session::default();
    session.open_snapshot(prepare_opened(snapshot).map_err(|error| format!("could not read {}: {error}", project.display()))?);
    let review = session.execute(PREVIEW, &params).map_err(|error| error.to_string())?;
    print(&describe(&review))?;
    if review["acceptance"].is_null() {
        return Ok(false);
    }
    if let (Some(output), Some(destination)) = (output, destination) {
        params["acceptance"] = review["acceptance"].clone();
        params["expected_revision"] = review["revision"].clone();
        session.apply(IMPORT, &params).map_err(|error| error.to_string())?;
        merge::create(session.snapshot().ok_or("no project is open")?, &destination)?;
        print(&format!("Project with the rules written to {}\n", output.display()))?;
    }
    Ok(true)
}

/// Read a rule set file, without reading more than it may hold. The message about a bad file can
/// quote it, so control characters are escaped before they reach a terminal.
fn read(path: &Path) -> Result<RuleSet, String> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_BYTES).unwrap_or(u64::MAX).saturating_add(1);
    File::open(path).and_then(|file| file.take(limit).read_to_end(&mut bytes)).map_err(|error| error.to_string())?;
    RuleSet::decode(&bytes).map_err(|error| {
        error.chars().fold(String::with_capacity(error.len()), |mut text, letter| {
            if letter.is_control() {
                text.extend(letter.escape_default());
            } else {
                text.push(letter);
            }
            text
        })
    })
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
    let rows = review["rows"].as_array().map(Vec::as_slice).unwrap_or_default();
    if rows.is_empty() {
        text.push_str("No differences.\n");
    }
    for row in rows {
        let holder = match (row["section"].as_str(), row["name"].as_str()) {
            (Some("net_classes"), Some(name)) => format!("net class \"{name}\""),
            (Some("scoped_rules"), Some(name)) => format!("design rule \"{name}\""),
            _ => "board".to_owned(),
        };
        let change = row["change"].as_str().unwrap_or_default();
        let _ = write!(text, "{change}: {holder}");
        if let Some(field) = row["field"].as_str() {
            let _ = match change {
                "kept" if row["before"] == row["after"] => write!(text, ", {field} stays {}", row["before"]),
                _ => write!(text, ", {field}: {} -> {}", row["before"], row["after"]),
            };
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
    let classes = mapping["net_classes"].as_array().into_iter().flatten();
    for entry in std::iter::once(&mapping["board"]).chain(classes).filter(|entry| entry["file"] != entry["project"]) {
        let holder = entry["name"].as_str().map_or_else(|| "board".to_owned(), |name| format!("net class \"{name}\" by name"));
        let id = |side: &str| entry[side].as_str().unwrap_or_default().to_owned();
        let _ = writeln!(text, "matched: {holder}, {} -> {}", id("file"), id("project"));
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
