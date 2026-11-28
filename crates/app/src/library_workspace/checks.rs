//! One cancelable desktop library check; the editor only schedules it and presents its report.

use pcbcraft_engine::library::check::Job;
use serde_json::{Map, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

type ResultRows = Result<Vec<String>, String>;

#[derive(Debug)]
struct Running {
    cancel: Arc<AtomicBool>,
    receive: Receiver<ResultRows>,
    catalog: Arc<()>,
}

#[derive(Debug, Default)]
pub(crate) struct Checks {
    running: Option<Running>,
    folder: PathBuf,
    report: Option<ResultRows>,
}

impl Drop for Checks {
    /// Request cancellation at shutdown without joining a filesystem reader on the editor thread.
    fn drop(&mut self) {
        if let Some(running) = &self.running {
            running.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Checks {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// Admit only one folder snapshot at a time, including until a canceled worker actually exits.
    pub(super) fn start(&mut self, ctx: &egui::Context, folder: PathBuf, job: Job, catalog: Arc<()>) -> Result<(), String> {
        if self.busy() {
            return Err("A library check is already running".into());
        }
        let (send, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let worker_folder = folder.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("pcbcraft-library-check".into())
            .spawn(move || {
                let result = check_folder(&worker_folder, job, worker_cancel);
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start library check: {error}"))?;
        self.running = Some(Running { cancel, receive, catalog });
        self.folder = folder;
        self.report = None;
        Ok(())
    }

    /// Discard canceled or catalog-stale results. The report never mutates the session or any source.
    pub(crate) fn poll(&mut self, catalog: &Arc<()>) {
        let Some(running) = &self.running else { return };
        let stale = !Arc::ptr_eq(&running.catalog, catalog);
        if stale {
            running.cancel.store(true, Ordering::Relaxed);
        }
        let result = match running.receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Library check worker stopped without a report".into()),
        };
        self.report = Some(if stale {
            Err("Library sources changed during the check. Run the check again.".into())
        } else if running.cancel.load(Ordering::Relaxed) {
            Err("Library check canceled".into())
        } else {
            result
        });
        self.running = None;
    }

    /// Show the checked folder and only the visible findings; clipped rows offer their full text.
    pub(super) fn panel(&mut self, ui: &mut egui::Ui) {
        if self.running.is_none() && self.report.is_none() {
            return;
        }
        let folder = format!("Library check: {}", self.folder.display());
        ui.label(egui::RichText::new(&folder).strong()).on_hover_text(&folder);
        if let Some(running) = &self.running {
            let active = !running.cancel.load(Ordering::Relaxed);
            ui.horizontal(|ui| {
                ui.label(if active { "Checking library…" } else { "Canceling library check…" });
                if pcbcraft_chrome::controls::enabled_button(ui, active, "Cancel check").clicked() {
                    running.cancel.store(true, Ordering::Relaxed);
                }
            });
        } else if let Some(report) = &self.report {
            match report {
                Ok(rows) if rows.is_empty() => {
                    ui.label("No duplicate-pad or package-map findings.");
                }
                Ok(rows) => {
                    ui.label(format!("Library findings: {}", rows.len()));
                    let height = ui.text_style_height(&egui::TextStyle::Body);
                    egui::ScrollArea::vertical().id_salt("library_check_rows").max_height(144.0).show_rows(ui, height, rows.len(), |ui, range| {
                        for row in &rows[range] {
                            ui.add(egui::Label::new(row.as_str()).truncate()).on_hover_text(row.as_str());
                        }
                    });
                }
                Err(error) => {
                    ui.label(error);
                }
            }
            if pcbcraft_chrome::controls::small_button(ui, "Close library report").clicked() {
                self.report = None;
            }
        }
    }
}

/// The folder adapter just supplies original text. Command validation, options and findings
/// are the same as a headless request with these documents and the same catalog.
fn check_folder(folder: &Path, job: Job, cancel: Arc<AtomicBool>) -> ResultRows {
    let documents = pcbcraft_storage::library::documents_for_check(folder, &cancel)?;
    let values = documents.into_iter().map(|(path, text)| (path, Value::String(text))).collect();
    let params = Value::Object(Map::from_iter([("documents".into(), Value::Object(values))]));
    let report = job.run(&params, Arc::clone(&cancel)).map_err(|error| error.to_string())?;
    report["findings"]
        .as_array()
        .ok_or("Library check did not return findings")?
        .iter()
        .map(|finding| if cancel.load(Ordering::Relaxed) { Err("Library check canceled".into()) } else { Ok(finding_text(finding)) })
        .collect()
}

/// Format the rule, revision-qualified subject and measured/allowed count outside the render loop.
fn finding_text(finding: &Value) -> String {
    let subject = &finding["subject"];
    let identity = |label: &str| {
        let item = &subject[label];
        format!("{}/{} r{}", item["library"].as_str().unwrap_or_default(), item["id"].as_str().unwrap_or_default(), item["revision"])
    };
    let text = |field| subject[field].as_str().unwrap_or_default();
    let target = if subject["footprint"].is_object() {
        format!("{} · pad {}", identity("footprint"), text("number"))
    } else {
        let pad_or_terminal = subject["terminal"].as_str().map_or_else(|| format!("pad {}", text("number")), |n| format!("terminal {n}"));
        format!("{} · {} · {}", identity("part"), text("package"), pad_or_terminal)
    };
    format!(
        "{} · {}: {} (count {}, {} {})",
        finding["severity"].as_str().unwrap_or_default(),
        finding["rule"].as_str().unwrap_or_default(),
        target,
        finding["measured"]["value"],
        finding["limit"]["comparator"].as_str().unwrap_or_default(),
        finding["limit"]["value"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Canceling or changing the catalog revokes a queued report but retains a worker slot
    /// until the channel settles, so the editor never starts a pile of blocked filesystem reads.
    #[test]
    fn canceled_or_stale_check_keeps_slot_and_discards_late_report() {
        for stale in [false, true] {
            let (send, receive) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(!stale));
            let running = Running { cancel: Arc::clone(&cancel), receive, catalog: Arc::new(()) };
            let catalog = if stale { Arc::new(()) } else { Arc::clone(&running.catalog) };
            let mut checks = Checks { running: Some(running), folder: PathBuf::new(), report: None };
            checks.poll(&catalog);
            assert!(cancel.load(Ordering::Relaxed));
            assert!(checks.busy());
            assert!(checks.report.is_none());
            send.send(Ok(vec!["old finding".into()])).unwrap();
            checks.poll(&catalog);
            assert!(!checks.busy());
            let expected = if stale { "Library sources changed during the check. Run the check again." } else { "Library check canceled" };
            assert_eq!(checks.report.as_ref().unwrap().as_ref().unwrap_err(), expected);
        }
    }

    /// A registered native folder with 96 pretty-printed 32x32 BGA footprints (~23 MiB,
    /// exceeding the old 33.5M work-unit limit) checks cleanly through the real desktop folder
    /// adapter and reports defects instead of refusing the whole folder.
    #[test]
    fn check_folder_handles_bga_folder_exceeding_old_work_budget() {
        use pcbcraft_engine::{Session, authoring::publishing, board::definition::CURRENT_FORMAT};
        use serde_json::json;
        use std::fs;

        const LETTERS: &[u8] = b"ABCDEFGHJKLMNPRTUVWY";
        let mut labels = Vec::with_capacity(1024);
        for row in 0..32usize {
            let prefix = if row < LETTERS.len() { String::from(LETTERS[row] as char) } else { format!("A{}", LETTERS[row - LETTERS.len()] as char) };
            for col in 1..=32usize {
                labels.push(format!("{prefix}{col}"));
            }
        }
        let make_bga = |id: &str, duplicate: bool| {
            let pads: Vec<Value> = labels
                .iter()
                .enumerate()
                .map(|(i, label)| {
                    let number = if duplicate && i + 1 == labels.len() { &labels[0] } else { label };
                    json!({
                        "number": number,
                        "center": {"x_nm": ((i % 32) as i64) * 800_000, "y_nm": ((i / 32) as i64) * 800_000},
                        "width_nm": 400_000,
                        "height_nm": 400_000,
                        "rotation": 0,
                        "shape": "circle",
                        "copper": "component_side"
                    })
                })
                .collect();
            serde_json::to_string_pretty(&json!({
                "format": CURRENT_FORMAT,
                "library": "bga-folder",
                "id": id,
                "revision": 1,
                "name": id,
                "license": "MIT OR Apache-2.0",
                "source": {"kind": "original", "reference": id, "locator": id},
                "pads": pads,
                "graphics": []
            }))
            .unwrap()
                + "\n"
        };

        let root = tempfile::tempdir().unwrap();
        let manifest = publishing::new_library("bga-folder", "BGA folder", "MIT OR Apache-2.0").unwrap();
        fs::write(root.path().join("library.json"), manifest).unwrap();
        fs::create_dir(root.path().join("footprints")).unwrap();
        let template = make_bga("bga-000", false);
        for i in 0..96usize {
            let id = format!("bga-{i:03}");
            let text = if i == 95 { make_bga(&id, true) } else { template.replace("bga-000", &id) };
            fs::write(root.path().join(format!("footprints/{id}.json")), text).unwrap();
        }

        let session = Session::default();
        let rows = check_folder(root.path(), session.library_check_job(), Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("pad.number.repeated") && rows[0].contains("bga-095") && rows[0].contains("pad A1"), "{rows:?}");

        fs::write(root.path().join("footprints/bga-095.json"), template.replace("bga-000", "bga-095")).unwrap();
        let clean = check_folder(root.path(), session.library_check_job(), Arc::new(AtomicBool::new(false))).unwrap();
        assert!(clean.is_empty(), "{clean:?}");
    }
}
