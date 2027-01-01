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
                    ui.label("No library check findings.");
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

/// Format nanometres in millimetres without rounding sub-micrometre values up onto a limit.
fn format_mm(nm: i64) -> String {
    let sign = if nm < 0 { "-" } else { "" };
    let abs = nm.unsigned_abs();
    let whole = abs / 1_000_000;
    let frac = abs % 1_000_000;
    if frac.is_multiple_of(1_000) {
        format!("{sign}{whole}.{:03} mm", frac / 1_000)
    } else {
        let decimals = format!("{frac:06}");
        format!("{sign}{whole}.{} mm", decimals.trim_end_matches('0'))
    }
}

/// Format parts per million as a percentage without rounding failing values onto a limit.
fn format_ppm_percent(value: &Value) -> String {
    let ppm = if value["status"] == "overflow" {
        value["decimal"].as_str().and_then(|digits| digits.parse::<u128>().ok())
    } else {
        value.as_u64().map(u128::from)
    };
    let Some(ppm) = ppm else { return format!("{value} ppm") };
    let whole = ppm / 10_000;
    let frac = ppm % 10_000;
    if frac.is_multiple_of(1_000) {
        format!("{whole}.{}%", frac / 1_000)
    } else {
        let decimals = format!("{frac:04}");
        format!("{whole}.{}%", decimals.trim_end_matches('0'))
    }
}

/// Format the rule, revision-qualified subject and measured/allowed value outside the render loop.
fn finding_text(finding: &Value) -> String {
    let subject = &finding["subject"];
    let identity = |label: &str| {
        let item = &subject[label];
        format!("{}/{} r{}", item["library"].as_str().unwrap_or_default(), item["id"].as_str().unwrap_or_default(), item["revision"])
    };
    let text = |field| subject[field].as_str().unwrap_or_default();
    let mut target = if subject["kind"] == "hole" {
        format!("{} · hole {} · pad {}", identity("footprint"), subject["hole"], text("number"))
    } else if subject["footprint"].is_object() {
        subject["number"].as_str().map_or_else(|| identity("footprint"), |number| format!("{} · pad {number}", identity("footprint")))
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
    if finding["rule"] == "footprint.courtyard.enclosure" {
        use std::fmt::Write as _;
        for pad in finding["occurrences"].as_array().into_iter().flatten() {
            let _ = write!(target, " · pad index {}", pad["index"]);
        }
        for item in finding["fabrication"].as_array().into_iter().flatten() {
            let _ = write!(target, " · fabrication {} index {}", item["kind"].as_str().unwrap_or_default(), item["index"]);
        }
    }
    let comparator = match finding["limit"]["comparator"].as_str().unwrap_or_default() {
        "exclusive_min" => ">",
        other => other,
    };
    let format_quantity = |value: &Value, unit: &str| match (value.as_i64(), unit) {
        (Some(nm), "nm") => format_mm(nm),
        (Some(per_mille), "per_mille") => format!("{:.3}", per_mille as f64 / 1_000.0),
        (_, "ppm") => format_ppm_percent(value),
        (_, "count") => format!("count {value}"),
        (_, "") => value.to_string(),
        (_, unit) => format!("{value} {unit}"),
    };
    let measured = format_quantity(&finding["measured"]["value"], finding["measured"]["unit"].as_str().unwrap_or_default());
    let limit = format_quantity(&finding["limit"]["value"], finding["limit"]["unit"].as_str().unwrap_or_default());
    let limit = limit.strip_prefix("count ").unwrap_or(&limit);
    let basis = if finding["basis"]["kind"] == "standard" {
        let doc = finding["basis"]["doc"].as_str().unwrap_or_default();
        let clause = finding["basis"]["clause"].as_str().unwrap_or_default();
        match finding["basis"]["table"].as_str() {
            Some(table) => format!(" · {doc} {clause} Table {table}"),
            None => format!(" · {doc} {clause}"),
        }
    } else {
        String::new()
    };
    format!(
        "{} · {}: {} ({measured}, {comparator} {limit}{basis})",
        finding["severity"].as_str().unwrap_or_default(),
        finding["rule"].as_str().unwrap_or_default(),
        target,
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
                "graphics": [
                    {"purpose":"courtyard", "center":{"x_nm":12_400_000,"y_nm":12_400_000}, "width_nm":27_000_000, "height_nm":27_000_000, "rotation":0},
                    {"purpose":"silkscreen", "center":{"x_nm":-400_000,"y_nm":0}, "width_nm":50_000, "height_nm":50_000, "rotation":0}
                ]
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
                json!({"number": n.to_string(), "center": {"x_nm": n * 500_000, "y_nm": 0}, "width_nm": 400_000, "height_nm": 400_000,
                       "rotation": 0, "shape": "rectangle", "copper": "component_side"})
            })
            .collect();
        let footprint = json!({
            "format": "pcbcraft-footprint/7", "library": "acme", "id": "qfn16-ep", "revision": 1, "name": "QFN-16",
            "license": "MIT OR Apache-2.0", "source": {"kind": "original", "reference": "qfn16-ep", "locator": "qfn16-ep"},
            "pads": pads,
            "graphics": [
                {"purpose":"courtyard", "center":{"x_nm":4_500_000,"y_nm":0}, "width_nm":9_000_000, "height_nm":2_000_000, "rotation":0},
                {"purpose":"silkscreen", "center":{"x_nm":100_000,"y_nm":0}, "width_nm":50_000, "height_nm":50_000, "rotation":0}
            ]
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

    /// Geometry findings show their exact units, comparators and standard clauses without rounding
    /// sub-micrometre values up onto the limit.
    #[test]
    fn finding_text_formats_measured_geometry_rules_without_rounding_up() {
        use serde_json::json;
        let fp = json!({"library":"acme","id":"fp","revision":1});
        let src = json!({"kind":"document","path":"footprints/fp.json"});
        let plated = json!({
            "rule": "pad.annular_ring.plated",
            "severity": "warning",
            "subject": {"kind":"pad","footprint":fp,"number":"4","source":src},
            "measured": {"value":49_999,"unit":"nm"},
            "limit": {"value":50_000,"unit":"nm","comparator":"min"},
            "basis": {"kind":"standard","doc":"IPC-2221A","edition":"2003","clause":"9.1.2","table":"9-2","condition":"external layer, supported (plated) hole"}
        });
        assert_eq!(
            finding_text(&plated),
            "warning · pad.annular_ring.plated: acme/fp r1 · pad 4 (0.049999 mm, min 0.050 mm · IPC-2221A 9.1.2 Table 9-2)"
        );
        let hole = json!({
            "rule": "hole.annular_ring.non_plated",
            "severity": "warning",
            "subject": {"kind":"hole","footprint":fp,"hole":2,"number":"4","source":src},
            "measured": {"value":100_000,"unit":"nm"},
            "limit": {"value":150_000,"unit":"nm","comparator":"min"},
            "basis": {"kind":"standard","doc":"IPC-2221A","edition":"2003","clause":"9.1.2","table":"9-2","condition":"external layer, unsupported (non-plated) hole"}
        });
        assert_eq!(
            finding_text(&hole),
            "warning · hole.annular_ring.non_plated: acme/fp r1 · hole 2 · pad 4 (0.100 mm, min 0.150 mm · IPC-2221A 9.1.2 Table 9-2)"
        );
        let courtyard = json!({
            "rule": "footprint.courtyard.enclosure",
            "occurrences": [{"index":2,"ordinal":1}],
            "fabrication": [{"kind":"graphic","index":0},{"kind":"artwork","index":4}],
            "severity": "warning",
            "subject": {"kind":"footprint","footprint":fp,"source":src},
            "measured": {"value":-1,"unit":"nm"},
            "limit": {"value":0,"unit":"nm","comparator":"min"},
            "basis": {"kind":"standard","doc":"IPC-7351","edition":"2005","clause":"3.1.5.4"}
        });
        assert_eq!(
            finding_text(&courtyard),
            "warning · footprint.courtyard.enclosure: acme/fp r1 · pad index 2 · fabrication graphic index 0 · fabrication artwork index 4 (-0.000001 mm, min 0.000 mm · IPC-7351 3.1.5.4)"
        );
        let paste = json!({
            "rule": "pad.paste.area_ratio",
            "severity": "warning",
            "subject": {"kind":"pad","footprint":fp,"number":"5","source":src},
            "measured": {"value":500,"unit":"per_mille"},
            "limit": {"value":660,"unit":"per_mille","comparator":"exclusive_min"},
            "basis": {"kind":"standard","doc":"IPC-7525","edition":"May 2000","clause":"3.2.1.1","condition":"resolved paste aperture on a 0.125 mm foil (Table 1 thickness range)"}
        });
        assert_eq!(finding_text(&paste), "warning · pad.paste.area_ratio: acme/fp r1 · pad 5 (0.500, > 0.660 · IPC-7525 3.2.1.1)");
        let coverage_high = json!({
            "rule": "paste.pad.coverage",
            "severity": "warning",
            "subject": {"kind":"pad","footprint":fp,"number":"EP","source":src},
            "measured": {"value":800_040,"unit":"ppm"},
            "limit": {"value":800_000,"unit":"ppm","comparator":"max"},
            "basis": {"kind":"project_rule","doc":"docs/libraries/footprint-schema.md","section":"Paste coverage"}
        });
        assert_eq!(finding_text(&coverage_high), "warning · paste.pad.coverage: acme/fp r1 · pad EP (80.004%, max 80.0%)");
        let mut huge = coverage_high.clone();
        huge["measured"]["value"] = json!({"status":"overflow","decimal":"25000000000000000000"});
        assert_eq!(finding_text(&huge), "warning · paste.pad.coverage: acme/fp r1 · pad EP (2500000000000000.0%, max 80.0%)");
        assert_eq!(format_ppm_percent(&json!(u64::MAX)), "1844674407370955.1615%");
        let coverage_low = json!({
            "rule": "paste.pad.coverage",
            "severity": "warning",
            "subject": {"kind":"pad","footprint":fp,"number":"EP","source":src},
            "measured": {"value":499_960,"unit":"ppm"},
            "limit": {"value":500_000,"unit":"ppm","comparator":"min"},
            "basis": {"kind":"project_rule","doc":"docs/libraries/footprint-schema.md","section":"Paste coverage"}
        });
        assert_eq!(finding_text(&coverage_low), "warning · paste.pad.coverage: acme/fp r1 · pad EP (49.996%, min 50.0%)");
        let repeated = json!({
            "rule": "pad.number.repeated",
            "severity": "error",
            "subject": {"kind":"pad","footprint":fp,"number":"3","source":src},
            "measured": {"value":2,"unit":"count"},
            "limit": {"value":1,"unit":"count","comparator":"max"},
            "basis": {"kind":"project_rule","doc":"docs/libraries/footprint-schema.md","section":"Semantic validation"}
        });
        assert_eq!(finding_text(&repeated), "error · pad.number.repeated: acme/fp r1 · pad 3 (count 2, max 1)");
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

    /// Checking a library folder containing a noted `.pcrelease.json` release record unwraps the
    /// enclosed native document, reports its findings, and passes cleanly once the defect is fixed.
    #[test]
    fn check_folder_unwraps_noted_release_record() {
        use pcbcraft_engine::{
            Session,
            authoring::publishing,
            library::revision_change::{Change, Reason},
        };
        use serde_json::json;
        use std::fs;

        let make_footprint = |repeat: bool| {
            let second = if repeat { "1" } else { "2" };
            serde_json::to_string_pretty(&json!({
                "format": "pcbcraft-footprint/7",
                "library": "noted-folder",
                "id": "r0603",
                "revision": 1,
                "name": "R0603",
                "license": "MIT OR Apache-2.0",
                "source": {"kind": "original", "reference": "r0603", "locator": "r0603"},
                "pads": [
                    {"number": "1", "center": {"x_nm": -800_000, "y_nm": 0}, "width_nm": 800_000, "height_nm": 800_000, "rotation": 0, "shape": "rectangle", "copper": "component_side"},
                    {"number": second, "center": {"x_nm": 800_000, "y_nm": 0}, "width_nm": 800_000, "height_nm": 800_000, "rotation": 0, "shape": "rectangle", "copper": "component_side"}
                ],
                "graphics": [
                    {"purpose": "courtyard", "center": {"x_nm": 0, "y_nm": 0}, "width_nm": 3_000_000, "height_nm": 1_200_000, "rotation": 0}
                ]
            }))
            .unwrap()
                + "\n"
        };

        let root = tempfile::tempdir().unwrap();
        let manifest = publishing::new_library("noted-folder", "Noted folder", "MIT OR Apache-2.0").unwrap();
        fs::write(root.path().join("library.json"), manifest).unwrap();
        fs::create_dir(root.path().join("footprints")).unwrap();

        let change = Change { reason: Reason::ErrorFix, note: "Fix pad numbering".into() };
        let wrapped_bad = change.encode_record(&make_footprint(true)).unwrap();
        fs::write(root.path().join("footprints/r0603.pcrelease.json"), wrapped_bad).unwrap();

        let session = Session::default();
        let Rows { rows, omitted } = check_folder(root.path(), session.library_check_job(), Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!((rows.len(), omitted), (1, 0));
        assert!(rows[0].contains("pad.number.repeated") && rows[0].contains("r0603") && rows[0].contains("pad 1"), "{rows:?}");

        let wrapped_clean = change.encode_record(&make_footprint(false)).unwrap();
        fs::write(root.path().join("footprints/r0603.pcrelease.json"), wrapped_clean).unwrap();
        let clean = check_folder(root.path(), session.library_check_job(), Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!(clean, Rows::default());
    }
}
