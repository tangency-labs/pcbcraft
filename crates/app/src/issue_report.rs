//! The local issue report every reporting entry point opens. The draft stays in the app until
//! the user closes it, also after copying it or continuing to a prefilled GitHub issue form;
//! nothing is submitted for them.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::Ui;
use pcbcraft_chrome::{controls, shell};

/// The repository's new-issue form.
pub(crate) const ISSUE_URL: &str = "https://github.com/tangency-labs/pcbcraft/issues/new";
/// GitHub sends a signed-out visitor through this sign-in page, encoding the issue URL again.
const SIGN_IN_PREFIX: &str = "https://github.com/login?return_to=";
/// Longest sign-in redirect, in bytes, the handoff link may produce. Longer reports fall back
/// to a title-only link and the copied report.
const MAX_SIGN_IN_URL: usize = 8000;
/// Character limit for each answer and for the technical details.
const MAX_FIELD: usize = 4000;
/// Character limit for the summary, which becomes the issue title.
const MAX_SUMMARY: usize = 200;

/// One report being written. Every field is the user's to edit, including the generated
/// technical details.
#[derive(Debug, Default)]
pub(crate) struct Draft {
    pub(super) host: crate::editor_layout::HostId,
    pub summary: String,
    pub description: String,
    pub steps: String,
    pub expected: String,
    pub details: String,
    /// The technical details as the app last generated them, so a refresh can find and replace
    /// them inside text the user added to.
    generated: String,
    /// The outcome of the latest handoff, shown under the actions.
    pub notice: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) diagnostics: crate::diagnostics::Panel,
    saving: Option<Receiver<Result<&'static str, String>>>,
    /// Captures the exact file text without opening an OS picker during a UI test.
    #[cfg(test)]
    pub(super) saved_text: Option<String>,
}

/// What the dialog wants after this frame.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Open,
    Closed,
}

impl Draft {
    /// Start a draft with generated technical details the user can review and edit.
    pub fn new(details: String) -> Self {
        let details = limited(&details, MAX_FIELD);
        Self { generated: details.clone(), details, ..Self::default() }
    }

    /// Replace the generated technical details with `details` after the app state they describe
    /// changed, such as a project open completing while the form is open. Text the user added
    /// around them is kept; details the user rewrote are left as they are. A refresh that would
    /// take the details past [`MAX_FIELD`] also leaves them as they are, so it never cuts the
    /// user's notes.
    pub fn refresh_details(&mut self, details: String) {
        let details = limited(&details, MAX_FIELD);
        if let Some(at) = self.details.find(&self.generated) {
            let mut refreshed = self.details.clone();
            refreshed.replace_range(at..at + self.generated.len(), &details);
            if refreshed.chars().count() > MAX_FIELD {
                return;
            }
            self.details = refreshed;
        }
        self.generated = details;
    }

    /// The issue title: the summary, else the description's first line, else a plain label.
    pub fn title(&self) -> String {
        let summary = self.summary.trim();
        if !summary.is_empty() {
            return limited(summary, MAX_SUMMARY);
        }
        match self.description.lines().map(str::trim).find(|line| !line.is_empty()) {
            Some(line) => limited(line, 80),
            None => "Bug report".to_owned(),
        }
    }

    /// The issue body in Markdown. Empty optional answers are left out; the description
    /// section always appears so an incomplete copied draft still shows what is missing.
    pub fn body(&self) -> String {
        let mut body = format!("## What happened\n\n{}\n", self.description.trim());
        for (heading, text) in [("Steps to reproduce", &self.steps), ("Expected result", &self.expected)] {
            if !text.trim().is_empty() {
                body.push_str(&format!("\n## {heading}\n\n{}\n", text.trim()));
            }
        }
        if !self.details.trim().is_empty() {
            body.push_str(&format!("\n## Technical details\n\n```text\n{}\n```\n", self.details.trim().replace("```", "'''")));
        }
        body
    }

    /// The full report for the clipboard: the title line, then the body.
    pub fn text(&self) -> String {
        format!("{}\n\n{}", self.title(), self.body())
    }

    /// Capture the current Markdown for an explicit save, independent of the clipboard.
    fn save(&mut self, ctx: &egui::Context) {
        self.save_text(ctx, self.text(), false);
    }

    /// Use the same no-clobber picker for separate report and diagnostic exports.
    fn save_text(&mut self, ctx: &egui::Context, report: String, log: bool) {
        #[cfg(any(test, not(target_arch = "wasm32")))]
        let success = if log { "Log exported." } else { "Report saved as Markdown." };
        let (send, receive) = mpsc::sync_channel(1);
        #[cfg(test)]
        {
            self.saved_text = Some(report);
            let _ = send.send(Ok(success));
        }
        #[cfg(all(not(test), not(target_arch = "wasm32")))]
        {
            let viewport = ctx.viewport_id();
            let ctx = ctx.clone();
            if let Err(error) = std::thread::Builder::new().name("issue-report-save".into()).spawn(move || {
                let picker = if log {
                    rfd::FileDialog::new().set_title("Export diagnostic log").set_file_name("PCBcraft.log").add_filter("Log", &["log"])
                } else {
                    rfd::FileDialog::new().set_title("Save issue report").set_file_name("PCBcraft-report.md").add_filter("Markdown", &["md"])
                };
                let result = match picker.save_file() {
                    Some(path) => save_report_to(&path, &report).map(|()| success),
                    None => Ok("Save canceled."),
                };
                let _ = send.send(result);
                ctx.request_repaint_of(viewport);
            }) {
                self.notice = Some(format!("Could not start saving the report. {error}"));
                return;
            }
        }
        #[cfg(all(not(test), target_arch = "wasm32"))]
        {
            let result = crate::board_outputs::request_download(report.as_bytes(), "PCBcraft-report.md", "text/markdown;charset=utf-8")
                .map(|()| "Asked your browser to download the Markdown report.")
                .map_err(|error| format!("{error:?}"));
            let _ = send.send(result);
        }
        self.saving = Some(receive);
        self.notice = Some(if log { "Exporting log." } else { "Preparing to save the report." }.into());
        ctx.request_repaint();
    }

    /// Collect the save result without waiting for the native picker or filesystem.
    fn poll_save(&mut self) {
        let Some(receive) = &self.saving else { return };
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The save stopped before reporting a result.".into()),
        };
        self.saving = None;
        self.notice = Some(result.map_or_else(|error| format!("Could not save the report. {error}"), str::to_owned));
    }

    /// GitHub needs a description; copying works for any draft.
    pub fn can_continue(&self) -> bool {
        !self.description.trim().is_empty()
    }
}

/// Publish a complete local report. Cancellation is handled by the picker, and an existing
/// destination is left intact even if it appeared after the picker closed.
#[cfg(not(target_arch = "wasm32"))]
fn save_report_to(path: &std::path::Path, report: &str) -> Result<(), String> {
    use std::io::Write;
    let directory = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    file.write_all(report.as_bytes()).and_then(|()| file.as_file().sync_all()).map_err(|error| error.to_string())?;
    file.persist_noclobber(path).map_err(|error| format!("Choose a new filename. {}", error.error))?;
    Ok(())
}

/// Keep at most `limit` characters, cutting on a character boundary.
fn limited(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Percent-encode a query value: unreserved ASCII stays, every other UTF-8 byte becomes `%XX`.
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The prefilled new-issue link and whether it carries the whole body. When the sign-in
/// redirect for the full link would pass [`MAX_SIGN_IN_URL`], the link carries the title only.
pub(crate) fn issue_url(title: &str, body: &str) -> (String, bool) {
    let full = format!("{ISSUE_URL}?title={}&body={}", encode(title), encode(body));
    if SIGN_IN_PREFIX.len() + encode(&full).len() <= MAX_SIGN_IN_URL { (full, true) } else { (format!("{ISSUE_URL}?title={}", encode(title)), false) }
}

// The app only queues clipboard and browser requests; the host may refuse either without
// telling it. The notices say what was asked, and the full report stays in the form.
pub(crate) const COPIED: &str = "Asked to copy the report. If it does not paste, use Save report to keep a Markdown file.";
pub(crate) const OPENED: &str = "Asked your browser to open the GitHub form with this report filled in. If no tab opened, save the report and open a new issue manually. No issue is created until you submit the form.";
pub(crate) const TOO_LONG: &str = "The report is too long for a link. Asked your browser to open the GitHub form with the title only, and asked to copy the report. If either did not happen, use Save report to keep a Markdown file.";

/// Show the report form in a modal. Copy works for any draft; Continue on GitHub needs a
/// description and asks the browser to open the prefilled form, asking to copy the report too
/// when it does not fit the link. Save report works independently of the clipboard.
/// After any handoff, the complete report is shown for manual
/// copying and the draft stays open. A backdrop click keeps it; Close or Escape discards it.
/// Neither action touches the open project.
pub(crate) fn show(ctx: &egui::Context, draft: &mut Draft) -> Outcome {
    draft.poll_save();
    let mut close = false;
    let closing = shell::form_dialog_width(
        ctx,
        "issue_report",
        "Report an Issue",
        520.0,
        draft,
        |ui, draft| {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(text) = draft.diagnostics.show(ui, draft.saving.is_none()) {
                draft.save_text(ui.ctx(), text, true);
            }
            form(ui, draft);
            if draft.notice.is_some() {
                // Read-only: the copy is rebuilt from the answers every frame, so edits here are dropped.
                let mut report = draft.text();
                let label = "Full report";
                ui.label(label);
                controls::text_area(ui, label, egui::Id::unique("issue_report_full"), &mut report, 6, usize::MAX);
            }
        },
        |ui, draft| {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if controls::button(ui, "Copy report").clicked() {
                    ui.ctx().copy_text(draft.text());
                    draft.notice = Some(COPIED.into());
                }
                if controls::enabled_button(ui, draft.saving.is_none(), "Save report").clicked() {
                    draft.save(ui.ctx());
                }
                if controls::enabled_button(ui, draft.can_continue(), "Continue on GitHub").clicked() {
                    let (url, complete) = issue_url(&draft.title(), &draft.body());
                    if !complete {
                        ui.ctx().copy_text(draft.text());
                    }
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    draft.notice = Some(if complete { OPENED } else { TOO_LONG }.into());
                }
                close = controls::named_button(ui, true, "Close", crate::dialog_target!("report_issue", "close")).clicked();
            });
            if let Some(notice) = &draft.notice {
                ui.label(shell::dim(notice.as_str()));
            } else if !draft.can_continue() {
                ui.label(shell::dim("Describe what happened to continue on GitHub."));
            }
        },
    );
    if closing || close { Outcome::Closed } else { Outcome::Open }
}

/// The labelled answers and the editable technical details.
fn form(ui: &mut Ui, draft: &mut Draft) {
    let label = ui.label("Summary (optional)");
    let summary = controls::text(ui, &mut draft.summary).labelled_by(label.id);
    if summary.changed() {
        draft.summary = limited(&draft.summary, MAX_SUMMARY);
    }
    for (label, id, value, rows) in [
        ("What happened", "issue_report_description", &mut draft.description, 3),
        ("Steps to reproduce (optional)", "issue_report_steps", &mut draft.steps, 3),
        ("Expected result (optional)", "issue_report_expected", &mut draft.expected, 2),
    ] {
        ui.label(label);
        controls::text_area(ui, label, egui::Id::unique(id), value, rows, MAX_FIELD);
    }
    ui.label("Technical details");
    ui.label(shell::dim("Review these before sharing and remove anything private."));
    controls::text_area(ui, "Technical details", egui::Id::unique("issue_report_details"), &mut draft.details, 5, MAX_FIELD);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Save the exact Markdown bytes and leave a pre-existing destination untouched.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_saved_report_contains_the_complete_markdown() {
        let draft = Draft { description: "Wire ends jump \u{03a9}".into(), ..Draft::default() };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("report.md");
        let report = draft.text();
        save_report_to(&path, &report).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), report);
        assert!(save_report_to(&path, "unexpected replacement").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), report);
    }

    /// Reserved, space, newline and non-ASCII characters are encoded byte by byte.
    #[test]
    fn query_values_encode_reserved_and_unicode_text() {
        assert_eq!(encode("a b&c=d?#+/\n"), "a%20b%26c%3Dd%3F%23%2B%2F%0A");
        assert_eq!(encode("Ω µ"), "%CE%A9%20%C2%B5");
        assert_eq!(encode("Az09-._~"), "Az09-._~");
    }

    /// The title falls back from the summary to the first description line to a label, and
    /// empty optional answers are left out of the body.
    #[test]
    fn title_and_body_follow_the_answers() {
        let mut draft = Draft::new("PCBCraft 0.1.0".into());
        assert_eq!(draft.title(), "Bug report");
        assert!(!draft.can_continue());
        draft.description = "\n  Wire ends jump  \nafter undo".into();
        assert_eq!(draft.title(), "Wire ends jump");
        assert!(draft.can_continue());
        draft.summary = "Undo moves wire ends".into();
        assert_eq!(draft.title(), "Undo moves wire ends");
        let body = draft.body();
        assert!(body.starts_with("## What happened\n\nWire ends jump  \nafter undo\n"), "{body}");
        assert!(!body.contains("Steps to reproduce") && !body.contains("Expected result"));
        assert!(body.ends_with("## Technical details\n\n```text\nPCBCraft 0.1.0\n```\n"), "{body}");
        draft.steps = "1. Draw a wire".into();
        assert!(draft.body().contains("## Steps to reproduce\n\n1. Draw a wire\n"));
        assert_eq!(draft.text(), format!("Undo moves wire ends\n\n{}", draft.body()));
    }

    /// A short report goes whole into the link; a long one falls back to the title only, and
    /// the cut-over counts the sign-in redirect's second encoding.
    #[test]
    fn long_reports_fall_back_to_a_title_only_link() {
        let (url, complete) = issue_url("Crash & burn", "Line one\nline two");
        assert!(complete);
        assert_eq!(url, format!("{ISSUE_URL}?title=Crash%20%26%20burn&body=Line%20one%0Aline%20two"));
        let long = "é".repeat(2000);
        let (url, complete) = issue_url("Crash", &long);
        assert!(!complete);
        assert_eq!(url, format!("{ISSUE_URL}?title=Crash"));
        let fits = |n: usize| issue_url("t", &"x".repeat(n)).1;
        let edge = (0..MAX_SIGN_IN_URL).take_while(|&n| fits(n)).count();
        let (url, _) = issue_url("t", &"x".repeat(edge - 1));
        assert!(SIGN_IN_PREFIX.len() + encode(&url).len() <= MAX_SIGN_IN_URL);
        assert!(!fits(edge));
    }

    /// A refresh replaces only the generated details: added notes stay, rewritten details stay.
    #[test]
    fn a_refresh_replaces_only_the_generated_details() {
        let mut draft = Draft::new("Screen: Home\nProject: none".into());
        draft.details.push_str("\nSeen on a demo board");
        draft.refresh_details("Screen: Schematic\nProject: open".into());
        assert_eq!(draft.details, "Screen: Schematic\nProject: open\nSeen on a demo board");
        draft.details = "Written by hand".into();
        draft.refresh_details("Screen: PCB Layout\nProject: open".into());
        assert_eq!(draft.details, "Written by hand");
    }

    /// A longer generated block that would push details at the limit past it leaves the
    /// details as they were, so the user's notes are never cut; a later, shorter refresh
    /// still finds the block and fits.
    #[test]
    fn a_refresh_that_would_not_fit_keeps_the_notes_whole() {
        let mut draft = Draft::new("Screen: Home".into());
        let notes = format!("\n{}", "n".repeat(MAX_FIELD - draft.details.chars().count() - 1));
        draft.details.push_str(&notes);
        assert_eq!(draft.details.chars().count(), MAX_FIELD);
        draft.refresh_details("Screen: Footprint Editor".into());
        assert_eq!(draft.details, format!("Screen: Home{notes}"));
        draft.refresh_details("Screen: PCB".into());
        assert_eq!(draft.details, format!("Screen: PCB{notes}"));
    }

    /// The details keep their characters but cannot close the fenced block early.
    #[test]
    fn details_stay_inside_their_code_block() {
        let draft = Draft { description: "x".into(), details: "a ``` b".into(), ..Draft::default() };
        assert!(draft.body().contains("```text\na ''' b\n```"));
    }
}
