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

/// The formatted rows of one report and the findings it counted but did not list.
#[derive(Debug, Default, PartialEq, Eq)]
struct Rows {
    rows: Vec<String>,
    omitted: u64,
}

type ResultRows = Result<Rows, String>;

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
                Ok(Rows { rows, omitted: 0 }) if rows.is_empty() => {
                    ui.label("No duplicate-pad or package-map findings.");
                }
                Ok(Rows { rows, omitted }) => {
                    ui.label(format!("Library findings: {}", (rows.len() as u64).saturating_add(*omitted)));
                    if let Some(notice) = omitted_notice(rows.len(), *omitted) {
                        ui.label(notice);
                    }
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
    let rows = report["findings"]
        .as_array()
        .ok_or("Library check did not return findings")?
        .iter()
        .map(|finding| if cancel.load(Ordering::Relaxed) { Err("Library check canceled".into()) } else { Ok(finding_text(finding)) })
        .collect::<Result<_, String>>()?;
    Ok(Rows { rows, omitted: report["omitted"].as_u64().unwrap_or(0) })
}

/// Say that a report lists only its first findings, and why, when it counted more.
fn omitted_notice(listed: usize, omitted: u64) -> Option<String> {
    (omitted > 0).then(|| {
        format!(
            "Showing the first {listed} in rule order; {omitted} more are counted but not listed (4 MiB report limit). Fix these and check again."
        )
    })
}

/// Format the rule, revision-qualified subject and measured/allowed quantity outside the render
/// loop. The subject is a footprint, pad, paste window, package pad or terminal, or symbol
/// contact with the number, name (when it has one) and electrical type of every terminal it joins.
fn finding_text(finding: &Value) -> String {
    let subject = &finding["subject"];
    let identity = |label: &str| {
        let item = &subject[label];
        format!("{}/{} r{}", item["library"].as_str().unwrap_or_default(), item["id"].as_str().unwrap_or_default(), item["revision"])
    };
    let text = |field| subject[field].as_str().unwrap_or_default();
    let target = if subject["footprint"].is_object() {
        match (subject["number"].as_str(), subject["window"].as_u64()) {
            (Some(number), Some(window)) => format!("{} · pad {number} · window {window}", identity("footprint")),
            (Some(number), None) => format!("{} · pad {number}", identity("footprint")),
            (None, _) => identity("footprint"),
        }
    } else if subject["symbol"].is_object() {
        let terminals: Vec<_> = subject["terminals"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|terminal| {
                let number = terminal["terminal"].as_str().unwrap_or_default();
                let electrical_type = terminal["electrical_type"].as_str().unwrap_or_default();
                match terminal["name"].as_str() {
                    Some(name) => format!("{number} {name} ({electrical_type})"),
                    None => format!("{number} ({electrical_type})"),
                }
            })
            .collect();
        format!("{} · unit {} · terminals {}", identity("symbol"), text("unit"), terminals.join(", "))
    } else {
        let pad_or_terminal = subject["terminal"].as_str().map_or_else(|| format!("pad {}", text("number")), |n| format!("terminal {n}"));
        format!("{} · {} · {}", identity("part"), text("package"), pad_or_terminal)
    };
    let comparator = finding["limit"]["comparator"].as_str().unwrap_or_default();
    let measurement = match finding["measured"]["unit"].as_str() {
        Some("ppm") => {
            let measured = finding["measured"]["value"].as_i64().unwrap_or(0) as f64 / 10_000.0;
            let limit = finding["limit"]["value"].as_i64().unwrap_or(0) as f64 / 10_000.0;
            format!("{measured:.1}%, {comparator} {limit:.1}%")
        }
        Some("milli") => {
            let measured = finding["measured"]["value"].as_i64().unwrap_or(0) as f64 / 1_000.0;
            let limit = finding["limit"]["value"].as_i64().unwrap_or(0) as f64 / 1_000.0;
            // The folder job uses the library checker's default stencil thickness.
            let thickness = f64::from(pcbcraft_engine::library::check::DEFAULT_STENCIL_THICKNESS_NM) / 1_000_000.0;
            format!("ratio {measured:.2}, {comparator} {limit:.2}, assumed {thickness:.2} mm stencil")
        }
        _ => format!("count {}, {comparator} {}", finding["measured"]["value"], finding["limit"]["value"]),
    };
    format!("{} · {}: {} ({measurement})", finding["severity"].as_str().unwrap_or_default(), finding["rule"].as_str().unwrap_or_default(), target,)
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
            send.send(Ok(Rows { rows: vec!["old finding".into()], omitted: 0 })).unwrap();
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
        use pcbcraft_engine::{Session, authoring::publishing};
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
                "format": "pcbcraft-footprint/7",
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
        let Rows { rows, omitted } = check_folder(root.path(), session.library_check_job(), Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!((rows.len(), omitted), (1, 0));
        assert!(rows[0].contains("pad.number.repeated") && rows[0].contains("bga-095") && rows[0].contains("pad A1"), "{rows:?}");

        fs::write(root.path().join("footprints/bga-095.json"), template.replace("bga-000", "bga-095")).unwrap();
        let clean = check_folder(root.path(), session.library_check_job(), Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!(clean, Rows::default());
    }

    /// A mixed symbol contact names its symbol, unit and every joined terminal, like other rows.
    #[test]
    fn contact_finding_row_names_symbol_unit_and_terminals() {
        let finding = serde_json::json!({
            "rule": "symbol.contact.mixed",
            "severity": "warning",
            "subject": {
                "kind": "contact",
                "symbol": {"library": "power", "id": "regulator", "revision": 2},
                "unit": "a",
                "at_nm": [0, 2_540_000],
                "terminals": [
                    {"terminal": "3", "name": "VDD12A", "electrical_type": "power_in"},
                    {"terminal": "4", "name": null, "electrical_type": "power_out"}
                ],
                "source": {"kind": "document", "path": "symbols/regulator-r2.json"}
            },
            "measured": {"value": 2, "unit": "count"},
            "limit": {"value": 1, "unit": "count", "comparator": "max"}
        });
        assert_eq!(
            finding_text(&finding),
            "warning · symbol.contact.mixed: power/regulator r2 · unit a · terminals 3 VDD12A (power_in), 4 (power_out) (count 2, max 1)"
        );
    }

    /// A registered folder of 5,000 QFN-16 parts, each leaving its exposed pad 17 unaccounted,
    /// has more findings than one 4 MiB report lists. Check library shows the first rows in rule
    /// order and says how many more it counted, instead of only a report size error.
    #[test]
    fn check_folder_lists_first_findings_and_counts_the_rest() {
        use pcbcraft_engine::{Session, authoring::publishing};
        use serde_json::json;
        use std::fs;

        const PARTS: u64 = 5_000;
        let root = tempfile::tempdir().unwrap();
        let dir = |name: &str| {
            fs::create_dir(root.path().join(name)).unwrap();
            root.path().join(name)
        };
        fs::write(root.path().join("library.json"), publishing::new_library("acme", "Acme", "MIT OR Apache-2.0").unwrap()).unwrap();
        let terminals: Vec<Value> = (1..=16).map(|n| json!({"id": n.to_string(), "electrical_type": "passive"})).collect();
        let pins: Vec<Value> = (1..=16).map(|n: i64| json!({"terminal": n.to_string(), "at_nm": [0, (n - 8) * 1_270_000]})).collect();
        let symbol = json!({
            "format": "pcbcraft-symbol/4", "id": "tps62130", "revision": 1, "name": "TPS62130", "reference_prefix": "U",
            "default_value": "TPS62130", "terminals": terminals,
            "units": [{"id": "u1", "drawing": [{"type": "rect", "min_nm": [-2_540_000, -10_160_000], "max_nm": [2_540_000, 11_430_000]}], "pins": pins}]
        });
        fs::write(dir("symbols").join("tps62130.json"), symbol.to_string()).unwrap();
        let pads: Vec<Value> = (1..=17i64)
            .map(|n| {
                json!({"number": n.to_string(), "center": {"x_nm": n * 500_000, "y_nm": 0}, "width_nm": 250_000, "height_nm": 250_000,
                       "rotation": 0, "shape": "rectangle", "copper": "component_side"})
            })
            .collect();
        let footprint = json!({
            "format": "pcbcraft-footprint/7", "library": "acme", "id": "qfn16-ep", "revision": 1, "name": "QFN-16",
            "license": "MIT OR Apache-2.0", "source": {"kind": "original", "reference": "qfn16-ep", "locator": "qfn16-ep"},
            "pads": pads, "graphics": []
        });
        fs::write(dir("footprints").join("qfn16-ep.json"), footprint.to_string()).unwrap();
        let mapping: serde_json::Map<String, Value> = (1..=16).map(|n| (n.to_string(), json!([n.to_string()]))).collect();
        let parts = dir("parts");
        for i in 0..PARTS {
            let id = format!("tps62130-rgt-{i:04}");
            let part = json!({
                "format": "pcbcraft-part/2", "library": "acme", "id": id, "revision": 1, "name": id,
                "license": "MIT OR Apache-2.0", "source": {"kind": "original", "reference": id, "locator": id},
                "symbol": {"library": "acme", "id": "tps62130", "revision": 1},
                "packages": {"qfn": {"name": "QFN-16", "footprint": {"library": "acme", "id": "qfn16-ep", "revision": 1}, "mapping": mapping}}
            });
            fs::write(parts.join(format!("{id}.json")), part.to_string()).unwrap();
        }

        let session = Session::default();
        let Rows { rows, omitted } = check_folder(root.path(), session.library_check_job(), Arc::new(AtomicBool::new(false))).unwrap();
        assert!(rows.len() > 4_000 && omitted > 0, "{} rows, {omitted} omitted", rows.len());
        assert_eq!(rows.len() as u64 + omitted, PARTS);
        assert!(
            rows[0].contains("package.pad.unaccounted") && rows[0].contains("acme/tps62130-rgt-0000 r1") && rows[0].contains("pad 17"),
            "{}",
            rows[0]
        );
        let last = format!("acme/tps62130-rgt-{:04} r1", rows.len() - 1);
        assert!(rows[rows.len() - 1].contains(&last), "the rows are the first findings in rule order: {}", rows[rows.len() - 1]);
        let notice = omitted_notice(rows.len(), omitted).unwrap();
        assert!(notice.contains(&format!("first {}", rows.len())) && notice.contains(&format!("{omitted} more")), "{notice}");
        assert_eq!(omitted_notice(3, 0), None);
    }

    /// Footprint-level findings (such as `footprint.courtyard.missing`) format cleanly without a
    /// blank pad suffix.
    #[test]
    fn finding_text_formats_footprint_level_courtyard_finding() {
        use serde_json::json;

        let finding = json!({
            "rule": "footprint.courtyard.missing",
            "severity": "warning",
            "subject": {
                "kind": "footprint",
                "footprint": {"library": "acme", "id": "r0603", "revision": 1},
                "source": {"kind": "document", "path": "footprints/r0603.json"}
            },
            "occurrences": [],
            "measured": {"value": 0, "unit": "count"},
            "limit": {"value": 1, "unit": "count", "comparator": "min"}
        });
        assert_eq!(finding_text(&finding), "warning · footprint.courtyard.missing: acme/r0603 r1 (count 0, min 1)");
    }

    /// Paste coverage (`ppm`) and window area-ratio (`milli`) findings format with percent and
    /// decimal ratio units and name the pad and 1-based window index.
    #[test]
    fn finding_text_formats_paste_coverage_and_window_area_ratio() {
        use serde_json::json;

        let coverage = json!({
            "rule": "paste.pad.coverage",
            "severity": "warning",
            "subject": {
                "kind": "pad",
                "footprint": {"library": "acme", "id": "qfn16-ep", "revision": 1},
                "number": "EP",
                "source": {"kind": "document", "path": "footprints/qfn16-ep.json"}
            },
            "occurrences": [{"index": 16, "ordinal": 1}],
            "measured": {"value": 1_000_000, "unit": "ppm"},
            "limit": {"value": 800_000, "unit": "ppm", "comparator": "max"}
        });
        assert_eq!(finding_text(&coverage), "warning · paste.pad.coverage: acme/qfn16-ep r1 · pad EP (100.0%, max 80.0%)");

        let area_ratio = json!({
            "rule": "paste.window.area_ratio",
            "severity": "warning",
            "subject": {
                "kind": "paste_window",
                "footprint": {"library": "acme", "id": "qfn16-ep", "revision": 1},
                "number": "EP",
                "window": 3,
                "source": {"kind": "document", "path": "footprints/qfn16-ep.json"}
            },
            "occurrences": [{"index": 16, "ordinal": 1}],
            "measured": {"value": 416, "unit": "milli"},
            "limit": {"value": 660, "unit": "milli", "comparator": "min"}
        });
        assert_eq!(
            finding_text(&area_ratio),
            "warning · paste.window.area_ratio: acme/qfn16-ep r1 · pad EP · window 3 (ratio 0.42, min 0.66, assumed 0.12 mm stencil)"
        );
    }
}
