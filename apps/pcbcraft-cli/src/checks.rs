//! `pcbcraft-cli check`, `pcbcraft-cli export` and `pcbcraft-cli print-set`: the electrical and
//! design rules checks, a saved output recipe and a saved print set, for scripts and continuous
//! integration. Each opens the project as a preview, without a lock, and runs the read-only
//! commands MCP runs, so the results are the same.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fmt::Write as _,
    io::{self, Write},
    path::Path,
};

use pcbcraft_engine::board::easyeda_export::EXPORT_EASYEDA_PRO;
use pcbcraft_engine::{CHECK_DESIGN, EXPORT_FABRICATION, Project, Session, SessionScope, SheetTarget, erc, schematic::Point};
use pcbcraft_storage::PreviewFolder;
use serde_json::{Value, json};

use crate::new_output::NewOutput;

/// Exit status of a check whose findings reach the `--fail-on` severity. A check that could not
/// run exits with 1 and a usage error with 2, as for every other command.
pub const FINDINGS_EXIT: u8 = 3;

/// Identity and version of the `--json` document.
const REPORT_FORMAT: &str = "pcbcraft-check/1";

/// Findings printed for each check; the JSON report lists the rest.
const PRINTED: usize = 50;

/// The least severe finding that fails a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailOn {
    Error,
    Warning,
    /// Findings are reported but never change the exit status.
    Never,
}

impl FailOn {
    /// The option's value on the command line and in the JSON report.
    fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Never => "none",
        }
    }

    /// Whether this many errors and warnings fail the check.
    fn reached(self, errors: usize, warnings: usize) -> bool {
        match self {
            Self::Error => errors > 0,
            Self::Warning => errors + warnings > 0,
            Self::Never => false,
        }
    }
}

/// What `check` runs and where its full report goes.
#[derive(Debug, PartialEq, Eq)]
pub struct Options<'a> {
    erc: bool,
    drc: bool,
    /// Whether `--erc` or `--drc` chose the checks, rather than the default of both.
    chosen: bool,
    fail_on: FailOn,
    /// A new file, or `-` for stdout.
    json: Option<&'a Path>,
}

impl<'a> Options<'a> {
    /// Read the options after the project in any order. Unknown options, repeated ones and a
    /// missing or unknown value give `None`. Without `--erc` or `--drc` both checks run.
    pub fn parse(mut options: &'a [OsString]) -> Option<Self> {
        let (mut erc, mut drc, mut fail_on, mut json) = (false, false, None, None);
        while let Some((flag, rest)) = options.split_first() {
            options = match (flag.to_str()?, rest) {
                ("--erc", _) if !erc => {
                    erc = true;
                    rest
                }
                ("--drc", _) if !drc => {
                    drc = true;
                    rest
                }
                ("--fail-on", [level, tail @ ..]) if fail_on.is_none() => {
                    fail_on = Some([FailOn::Error, FailOn::Warning, FailOn::Never].into_iter().find(|known| level == known.as_str())?);
                    tail
                }
                ("--json", [file, tail @ ..]) if json.is_none() => {
                    json = Some(Path::new(file));
                    tail
                }
                _ => return None,
            };
        }
        let both = !erc && !drc;
        Some(Self { erc: erc || both, drc: drc || both, chosen: !both, fail_on: fail_on.unwrap_or(FailOn::Error), json })
    }
}

/// The outcome of a check that ran to the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// No finding reaches the severity that fails the check.
    Passed,
    Findings,
}

/// One check's counts, its printed lines and its full report.
struct Checked {
    errors: usize,
    warnings: usize,
    lines: Vec<String>,
    /// Findings that are counted but that the report leaves out, past a rule's listing limit.
    unlisted: usize,
    /// Remarks that are not findings, printed after the list however long it is.
    notes: Vec<String>,
    report: Value,
}

impl Checked {
    /// The heading with both counts, the first [`PRINTED`] findings, then the notes. The rest are
    /// sent to `--json` as the full report only when it holds every finding; findings it leaves out
    /// are counted on a line of their own.
    fn summary(&self, title: &str) -> String {
        let mut text = format!("{title}: {}, {}\n", counted(self.errors, "error"), counted(self.warnings, "warning"));
        for line in self.lines.iter().take(PRINTED) {
            let _ = writeln!(text, "  {line}");
        }
        let hidden = (self.errors + self.warnings).saturating_sub(self.lines.len().min(PRINTED));
        let in_report = hidden.saturating_sub(self.unlisted);
        if in_report > 0 && self.unlisted == 0 {
            let _ = writeln!(text, "  {in_report} more; use --json for the full report");
        } else if in_report > 0 {
            let _ = writeln!(text, "  {in_report} more; use --json to list them");
        }
        if self.unlisted > 0 {
            let _ = writeln!(text, "  {} more not listed in detail, even with --json", self.unlisted);
        }
        for note in &self.notes {
            let _ = writeln!(text, "  note: {note}");
        }
        text
    }
}

/// `1 error`, `2 errors`.
fn counted(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// Run the chosen checks on `project`, print a summary and write the report if asked. `Err` means
/// that a check could not run or the report could not be written, and is never a finding. A
/// project without a board fails `--drc`, alone or with `--erc`; when both checks were left to
/// the default, its ERC alone decides and the summary says that there was no board to check.
pub fn check(project: &Path, options: &Options) -> Result<Verdict, String> {
    let (mut session, folder) = open(project)?;
    let to_stdout = options.json == Some(Path::new("-"));
    let output = options.json.filter(|_| !to_stdout).map(|path| NewOutput::bind(path, folder.as_ref(), "report output")).transpose()?;
    let has_board = session.project().is_some_and(|project| project.board_target().is_some());

    let erc = options.erc.then(|| electrical(&mut session)).transpose()?;
    let drc = (options.drc && (has_board || options.chosen)).then(|| design(&mut session, options.json.is_some())).transpose()?;

    let mut summary = String::new();
    for (title, checked) in [("ERC", &erc), ("DRC", &drc)] {
        if let Some(checked) = checked {
            summary.push_str(&checked.summary(title));
        }
    }
    if options.drc && drc.is_none() {
        summary.push_str("DRC: not run; the project has no board\n");
    }
    let total = |count: fn(&Checked) -> usize| erc.iter().chain(&drc).map(count).sum::<usize>();
    let (errors, warnings) = (total(|checked| checked.errors), total(|checked| checked.warnings));
    let failed = options.fail_on.reached(errors, warnings);

    if options.json.is_some() {
        let report = json!({
            "format": REPORT_FORMAT,
            "pcbcraft": env!("CARGO_PKG_VERSION"),
            "project": session.project().map(|project| json!({"id": project.id(), "name": project.name})),
            "fail_on": options.fail_on.as_str(),
            "failed": failed,
            "errors": errors,
            "warnings": warnings,
            "erc": erc.map(|checked| checked.report),
            "drc": drc.map(|checked| checked.report),
        });
        let mut text = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
        text.push('\n');
        match output {
            Some(output) => output.write(text.as_bytes())?,
            None => emit(io::stdout().lock(), &text)?,
        }
    }
    // Stdout carries only the report when the report goes there.
    if to_stdout {
        emit(io::stderr().lock(), &summary)?;
    } else {
        emit(io::stdout().lock(), &summary)?;
    }
    Ok(if failed { Verdict::Findings } else { Verdict::Passed })
}

/// Write `text` to stdout or stderr. A full disk or a closed pipe is an error like a file that
/// cannot be written, where `print!` would panic.
fn emit(mut stream: impl Write, text: &str) -> Result<(), String> {
    stream.write_all(text.as_bytes()).and_then(|()| stream.flush()).map_err(|error| format!("could not write the output: {error}"))
}

/// Write the files of one saved output recipe to a new ZIP, the archive the editor saves. The
/// shared export command runs first: in this read-only session it pours the zones in memory, and
/// its refusal says why a zone could not be poured or a recipe could not run.
pub fn export(project: &Path, recipe: &OsStr, output: &Path) -> Result<(), String> {
    let (mut session, folder) = open(project)?;
    let destination = NewOutput::bind(output, folder.as_ref(), "export output")?;
    let (id, name) = find_recipe(session.project().ok_or("no project is open")?, recipe)?;
    let params = json!({"recipe": id});
    session.execute(EXPORT_FABRICATION, &params).map_err(|error| error.to_string())?;
    let archive = session.export_fabrication_archive(&params).map_err(|error| error.to_string())?;
    destination.write(archive.bytes())?;
    emit(io::stdout().lock(), &format!("Files of recipe {name} written to {}\n", output.display()))
}

/// Write one saved print set to a new PDF, the document `pcb.export_print_set` returns and the
/// editor saves. In this read-only session a copper zone fill is poured in memory first; a page
/// that names a layer the board does not have is refused with the layer's ID.
pub fn print_set(project: &Path, wanted: &OsStr, output: &Path) -> Result<(), String> {
    let (session, folder) = open(&crate::resolve_folder_input(project)?)?;
    let destination = NewOutput::bind(output, folder.as_ref(), "print set output")?;
    let sets = session.project().ok_or("no project is open")?.print_sets();
    let (id, name) = find_saved(sets.iter().map(|set| (set.id.to_string(), set.content.name.clone())).collect(), wanted, "print set")?;
    let printed = session.print_set_document(&json!({"print_set": id})).map_err(|error| error.to_string())?;
    destination.write(&printed.bytes)?;
    let pages = counted(printed.pages.len(), "page");
    emit(io::stdout().lock(), &format!("Print set {name} ({pages}) written to {}\n", output.display()))
}

/// Write the project's board as an EasyEDA Pro `.epru` row database to a new `.epru` file and
/// list what the file leaves out. Another extension is refused before anything is read.
/// The shared `pcb.export_easyeda_pro` command runs in a read-only session;
/// its refusal says which footprint or pad cannot be written exactly, and nothing is written then.
pub fn export_easyeda(project: &Path, output: &Path) -> Result<(), String> {
    // The file is `.epru` text, so another name would mislead the reader of it.
    if !output.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("epru")) {
        return Err(format!("the EasyEDA Pro board export writes .epru files; {} is not one", output.display()));
    }
    let (mut session, folder) = open(&crate::resolve_folder_input(project)?)?;
    let destination = NewOutput::bind(output, folder.as_ref(), "export output")?;
    let reply = session.execute(EXPORT_EASYEDA_PRO, &json!({})).map_err(|error| error.to_string())?;
    let export = &reply["easyeda_pro"];
    let contents = export["files"][0]["contents"].as_str().ok_or("the export returned no file")?;
    destination.write_complete(contents.as_bytes())?;
    let mut text = format!("EasyEDA Pro board written to {}\n", output.display());
    for finding in export["findings"].as_array().into_iter().flatten() {
        if let Some(message) = finding["message"].as_str() {
            text.push_str(&format!("  {message}\n"));
        }
    }
    emit(io::stdout().lock(), &text)
}

/// Open `path` as a preview in a read-only session, with the split project folder it was read from.
fn open(path: &Path) -> Result<(Session, Option<PreviewFolder>), String> {
    let (project, folder) =
        pcbcraft_storage::preview_with_folder_root(path).map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let mut session = Session::with_scope(SessionScope::ReadOnly);
    session.open_snapshot(project);
    Ok((session, folder))
}

/// The ID and name of the saved recipe called `wanted`, by ID or exact name. An unknown name, or
/// one that several recipes share, is refused with the names and IDs to choose from.
fn find_recipe(project: &Project, wanted: &OsStr) -> Result<(String, String), String> {
    let saved = project.output_recipes().iter().map(|recipe| (recipe.id.to_string(), recipe.content.name.clone())).collect();
    find_saved(saved, wanted, "output recipe")
}

/// The ID and name among `saved` IDs and names, each a `noun`, called `wanted` by ID or exact
/// name. An unknown name, or one that several share, is refused with the names and IDs to
/// choose from.
fn find_saved(saved: Vec<(String, String)>, wanted: &OsStr, noun: &str) -> Result<(String, String), String> {
    if saved.is_empty() {
        return Err(format!("the project has no saved {noun}s"));
    }
    if let Some(found) = saved.iter().find(|(id, _)| wanted.eq_ignore_ascii_case(id)) {
        return Ok(found.clone());
    }
    let named = saved.iter().filter(|(_, name)| wanted == name.as_str()).collect::<Vec<_>>();
    if let [found] = named[..] {
        return Ok(found.clone());
    }
    let (problem, choices) = match named.is_empty() {
        true => (format!("no saved {noun} is named"), saved.iter().collect()),
        false => (format!("several saved {noun}s are named"), named),
    };
    let choices = choices.iter().map(|(id, name)| format!("{name} ({id})")).collect::<Vec<_>>().join(", ");
    Err(format!("{problem} {}; choose one of: {choices}", wanted.to_string_lossy()))
}

/// Run the shared ERC command and describe its listed findings, errors first.
fn electrical(session: &mut Session) -> Result<Checked, String> {
    let mut reply = session.execute(erc::RUN, &json!({})).map_err(|error| error.to_string())?;
    let Some((report, erc::Status::Current)) = session.erc_report() else {
        return Err("the electrical rules check returned no current report".into());
    };
    let project = session.project().ok_or("no project is open")?;
    let sheets = project.sheets().map(|sheet| (sheet.target, sheet.name)).collect::<HashMap<_, _>>();
    let parts = project.components().map(|part| (part.id(), part.reference())).collect::<HashMap<_, _>>();
    let mut found = Vec::new();
    let mut add = |severity: &'static str, rule: &str, what: &str, at: Option<(SheetTarget, Point)>| {
        let place = at.map(|(sheet, at)| format!(", sheet {} at {}", sheets.get(&sheet).copied().unwrap_or("?"), position(at.x_nm, at.y_nm)));
        found.push((severity, format!("{severity}: {} · {what}{}", rule.replace('_', " "), place.unwrap_or_default())));
    };
    for finding in report.no_connect().into_iter().flat_map(|report| &report.findings) {
        let part = finding.target.part.as_str();
        let what = format!("{} pin {}", parts.get(part).copied().unwrap_or(part), finding.target.terminal);
        add(finding.severity, finding.rule, &what, finding.appearances.first().map(|shown| (shown.sheet, shown.at)));
    }
    for finding in report.no_connect().into_iter().flat_map(|report| &report.wire_findings) {
        add(finding.severity, finding.rule, "wire end", Some((finding.appearance.sheet, finding.appearance.at)));
    }
    for finding in report.bus().into_iter().flat_map(|report| &report.findings) {
        let what = if finding.names.is_empty() { finding.object.clone() } else { format!("{} ({})", finding.object, finding.names.join(", ")) };
        add(finding.severity, finding.rule, &what, Some((finding.sheet, finding.at)));
    }
    for finding in report.hierarchy_pairing().into_iter().flat_map(|report| &report.findings) {
        add(finding.severity, finding.rule, &finding.name, Some((finding.appearance.sheet, finding.appearance.at)));
    }
    // One finding covers a net, so the line names the net and its first listed pin gives the place.
    for finding in report.undriven_input().into_iter().flat_map(|report| &report.findings) {
        let what = format!("net {}, {} without a driver", finding.net_name, counted(finding.total_receivers, "input pin"));
        let at = finding.receivers.iter().flat_map(|pin| &pin.appearances).next();
        add(finding.severity, finding.rule, &what, at.map(|shown| (shown.sheet, shown.at)));
    }
    for finding in report.multiply_driven().into_iter().flat_map(|report| &report.findings) {
        let what = format!("net {}, {}", finding.net_name, counted(finding.total_drivers, "conflicting driver"));
        let at = finding.drivers.iter().flat_map(|pin| &pin.appearances).next();
        add(finding.severity.as_str(), finding.rule, &what, at.map(|shown| (shown.sheet, shown.at)));
    }
    let polarity = report.capacitor_polarity();
    for finding in polarity.into_iter().flat_map(|report| &report.findings) {
        add(finding.severity, finding.rule, &finding.message, finding.appearances.first().map(|shown| (shown.sheet, shown.at)));
    }
    // One finding covers a net, so the line names its names and the first anchor gives the place.
    for finding in report.multiple_net_names().into_iter().flat_map(|report| &report.findings) {
        let what = format!("net {} ({}) carries {}", finding.net_name, finding.resolution, finding.names.join(", "));
        add(finding.severity, finding.rule, &what, finding.anchors.first().map(|anchor| (anchor.sheet, anchor.at)));
    }
    let ratings = report.voltage_rating();
    for finding in ratings.into_iter().flat_map(|report| &report.findings) {
        add(finding.severity, finding.rule, &finding.message, finding.appearances.first().map(|shown| (shown.sheet, shown.at)));
    }
    for finding in report.missing_pull().into_iter().flat_map(|report| &report.findings) {
        let pins = counted(finding.total_open_pins, "open-collector/emitter pin");
        let what = format!("net {}, {pins} without a pull resistor", finding.net_name);
        let at = finding.open_pins.iter().flat_map(|pin| &pin.appearances).next();
        add(finding.severity, finding.rule, &what, at.map(|shown| (shown.sheet, shown.at)));
    }
    for finding in report.single_pin_net().into_iter().flat_map(|report| &report.findings) {
        let what = format!("net {}, only one pin", finding.net_name);
        let at = finding.pins.iter().flat_map(|pin| &pin.appearances).next();
        add(finding.severity, finding.rule, &what, at.map(|shown| (shown.sheet, shown.at)));
    }
    for finding in report.passive_only_net().into_iter().flat_map(|report| &report.findings) {
        let pins = counted(finding.total_pins, "passive pin");
        let what = format!("net {}, {pins} only", finding.net_name);
        let at = finding.pins.iter().flat_map(|pin| &pin.appearances).next();
        add(finding.severity, finding.rule, &what, at.map(|shown| (shown.sheet, shown.at)));
    }
    for finding in report.label_names().into_iter().flat_map(|report| &report.findings) {
        let what = finding.names.iter().map(|name| name.name.as_str()).collect::<Vec<_>>().join(", ");
        let at = finding.names.iter().flat_map(|name| &name.placements).next().map(|at| (at.sheet, at.at));
        add(finding.severity, finding.rule, &what, at);
    }
    let unlisted = report.total_findings.saturating_sub(found.len());
    found.sort_by_key(|(severity, _)| *severity != "error");
    let unchecked = ratings.map_or(0, |report| report.total_not_checked);
    let notes = [(report.waived.len(), "finding", " waived"), (unchecked, "part", " not checked for voltage rating")];
    let mut notes: Vec<_> =
        notes.into_iter().filter(|(count, ..)| *count > 0).map(|(count, noun, rest)| format!("{}{rest}", counted(count, noun))).collect();
    if let Some(report) = polarity.filter(|r| r.total_not_checked > 0) {
        notes.push(format!("{} not checked for polarity", counted(report.total_not_checked, "capacitor")));
        notes.extend(report.not_checked.iter().take(PRINTED).map(|part| part.message.clone()));
    }
    let errors = report.total_errors();
    Ok(Checked {
        errors,
        warnings: report.total_findings.saturating_sub(errors),
        lines: found.into_iter().map(|(_, line)| line).collect(),
        unlisted,
        notes,
        report: reply["erc_report"].take(),
    })
}

/// Run the shared design check on the project's board. Its findings have no severity of their own
/// and all count as errors, including the ones that say part of the check could not run. With
/// `complete`, the report lists every finding instead of the first page, and its paging fields
/// are dropped. Each further page checks the board again.
fn design(session: &mut Session, complete: bool) -> Result<Checked, String> {
    let mut page = |params: &Value| -> Result<Value, String> {
        let mut reply = session.execute(CHECK_DESIGN, params).map_err(|error| error.to_string())?;
        Ok(reply["design_check"].take())
    };
    let mut report = page(&json!({}))?;
    let total = report["total"].as_u64().and_then(|total| usize::try_from(total).ok()).ok_or("the design check returned no finding count")?;
    let Value::Array(mut violations) = report["violations"].take() else {
        return Err("the design check returned no finding list".into());
    };
    if complete {
        let mut next = report["next"].take();
        while !next.is_null() {
            let mut more = page(&json!({"after": next, "fingerprint": report["fingerprint"]}))?;
            let Value::Array(listed) = more["violations"].take() else {
                return Err("the design check returned no finding list".into());
            };
            if listed.is_empty() || more["stale"] == true {
                return Err("the design check's findings changed between pages".into());
            }
            violations.extend(listed);
            next = more["next"].take();
        }
        if let Some(fields) = report.as_object_mut() {
            for paging in ["offset", "limit", "next", "next_offset"] {
                fields.remove(paging);
            }
        }
    }
    let lines = violations.iter().take(PRINTED).map(violation_line).collect();
    report["violations"] = Value::Array(violations);
    Ok(Checked { errors: total, warnings: 0, lines, unlisted: 0, notes: Vec::new(), report })
}

/// One design-check finding: its kind, message and board position.
fn violation_line(violation: &Value) -> String {
    let coordinate = |axis: &str| violation["at"][axis].as_i64().unwrap_or_default();
    format!(
        "error: {} · {} at {}",
        violation["kind"].as_str().unwrap_or_default().replace('_', " "),
        violation["message"].as_str().unwrap_or_default().trim_end_matches('.'),
        position(coordinate("x_nm"), coordinate("y_nm"))
    )
}

/// `(12.5, 3) mm`, exact to the nanometre.
fn position(x_nm: i64, y_nm: i64) -> String {
    let millimetres = |nm: i64| {
        let (whole, part) = (nm.unsigned_abs() / 1_000_000, nm.unsigned_abs() % 1_000_000);
        let text = format!("{}{whole}.{part:06}", if nm < 0 { "-" } else { "" });
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    format!("({}, {}) mm", millimetres(x_nm), millimetres(y_nm))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both checks run by default, each option is read once in any order, and anything else is a
    /// usage error.
    #[test]
    fn options_read_in_any_order_and_refuse_the_rest() {
        let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        let parsed = |erc, drc, chosen, fail_on, json| Some(Options { erc, drc, chosen, fail_on, json });
        assert_eq!(Options::parse(&[]), parsed(true, true, false, FailOn::Error, None));
        assert_eq!(Options::parse(&words(&["--erc"])), parsed(true, false, true, FailOn::Error, None));
        assert_eq!(Options::parse(&words(&["--drc", "--erc"])), parsed(true, true, true, FailOn::Error, None));
        assert_eq!(
            Options::parse(&words(&["--json", "-", "--drc", "--fail-on", "none"])),
            parsed(false, true, true, FailOn::Never, Some(Path::new("-")))
        );
        for bad in [&["--erc", "--erc"][..], &["--fail-on"], &["--fail-on", "info"], &["--json"], &["report.json"]] {
            assert_eq!(Options::parse(&words(bad)), None, "{bad:?}");
        }
    }

    /// A finding fails the check when its severity is the chosen level or above; no findings never do.
    #[test]
    fn severities_fail_at_and_above_the_chosen_level() {
        for (level, errors_fail, warnings_fail) in [(FailOn::Error, true, false), (FailOn::Warning, true, true), (FailOn::Never, false, false)] {
            assert_eq!((level.reached(1, 0), level.reached(0, 1), level.reached(0, 0)), (errors_fail, warnings_fail, false), "{level:?}");
        }
    }

    /// The summary sends the rest to `--json` as the full report only when the report lists every
    /// finding, and counts the ones it leaves out separately.
    #[test]
    fn the_summary_does_not_promise_findings_the_report_leaves_out() {
        let checked = |listed: usize, unlisted: usize| Checked {
            errors: 0,
            warnings: listed + unlisted,
            lines: vec!["warning".into(); listed],
            unlisted,
            notes: Vec::new(),
            report: Value::Null,
        };
        assert!(checked(60, 0).summary("ERC").ends_with("  10 more; use --json for the full report\n"));
        let truncated = checked(256, 1).summary("ERC");
        assert!(truncated.ends_with("  206 more; use --json to list them\n  1 more not listed in detail, even with --json\n"), "{truncated}");
        let few = checked(3, 1).summary("ERC");
        assert!(few.ends_with("  warning\n  1 more not listed in detail, even with --json\n"), "{few}");
    }

    #[test]
    fn positions_keep_every_nanometre() {
        assert_eq!(position(12_500_000, -1), "(12.5, -0.000001) mm");
        assert_eq!(position(0, 10_000_000), "(0, 10) mm");
    }
}
