//! Versioned simulation setups are ordinary local files, independent of analysis results.
use std::{
    io::{Read, Write},
    sync::mpsc,
};

use pcbcraft_engine::{Project, SheetTarget};
use serde::{Deserialize, Serialize};

use super::{Probe, Setup};

const SHEET_FORMAT: &str = "pcbcraft-simulation-setup/4";
const PIN_CURRENT_FORMAT: &str = "pcbcraft-simulation-setup/3";
const FORMAT: &str = "pcbcraft-simulation-setup/2";
const SINGLE_SOURCE_FORMAT: &str = "pcbcraft-simulation-setup/1";
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    format: String,
    pub project: String,
    #[serde(default)]
    pub sheet: Option<SheetTarget>,
    pub setup: Setup,
    pub probes: Vec<Probe>,
}

impl Saved {
    /// Capture analysis settings and sheet-local probe anchors without storing results.
    pub fn capture(project: &Project, setup: Setup, probes: &[Probe]) -> Self {
        Self { format: SHEET_FORMAT.into(), project: project.id().to_string(), sheet: Some(project.sheet_target()), setup, probes: probes.to_vec() }
    }
}

#[derive(Debug)]
pub(super) enum Outcome {
    Cancelled,
    Exported,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ExportedWithWarning(String),
    Imported(Box<Saved>),
}

/// Keep the native picker alive independently of the panel's result receiver. Both open
/// and save release focus on worker exit, even if the panel has stopped polling.
pub(super) struct Picker {
    _guard: crate::native_picker::NativePicker,
    save: Option<Saved>,
}

impl Picker {
    /// Acquire the picker guard before spawning the worker, including while it waits to start.
    pub(super) fn new(ctx: &egui::Context, save: Option<Saved>) -> Self {
        Self { _guard: crate::native_picker::NativePicker::start(ctx), save }
    }

    /// Export a supplied setup or import otherwise. Ignore a disconnected receiver and drop
    /// the guard when the worker returns, whether or not the result was delivered.
    fn run(self, sender: mpsc::Sender<Result<Outcome, String>>) {
        let result = if let Some(setup) = self.save { export(setup) } else { import() };
        let _ = sender.send(result);
    }
}

/// Run the dialog and versioned, 64 KiB file operation independently of the editor.
/// Cancellation returns its own outcome. Dropping the receiver does not interrupt native I/O.
pub(super) fn pick(ctx: &egui::Context, save: Option<Saved>) -> Result<mpsc::Receiver<Result<Outcome, String>>, String> {
    let (sender, receiver) = mpsc::channel();
    let picker = Picker::new(ctx, save);
    std::thread::Builder::new().name("simulation-setup-file".into()).spawn(move || picker.run(sender)).map_err(|error| error.to_string())?;
    Ok(receiver)
}

/// Return cancellation if the picker closes and an error if writing or replacing the file fails.
/// A warning means the destination was replaced and directory synchronization failed afterward.
fn export(setup: Saved) -> Result<Outcome, String> {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Save simulation setup")
        .set_file_name("simulation.pcsim")
        .add_filter("PCBcraft simulation setup", &["pcsim"])
        .save_file()
    else {
        return Ok(Outcome::Cancelled);
    };
    let data = serde_json::to_vec_pretty(&setup).map_err(|error| error.to_string())?;
    if data.len() as u64 > MAX_BYTES {
        return Err("The simulation setup exceeds 64 KiB.".into());
    }
    let directory = path.parent().ok_or("Choose a destination directory.")?;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    file.write_all(&data).and_then(|_| file.as_file().sync_all()).map_err(|error| error.to_string())?;
    file.persist(&path).map_err(|error| error.to_string())?;
    #[cfg(target_os = "linux")]
    if let Err(error) = std::fs::File::open(directory).and_then(|directory| directory.sync_all()) {
        return Ok(Outcome::ExportedWithWarning(format!(
            "Simulation setup was written. The destination directory could not be synchronized ({error})."
        )));
    }
    Ok(Outcome::Exported)
}

/// Read and validate a setup selected in the file picker. Cancellation leaves the current setup intact.
fn import() -> Result<Outcome, String> {
    let Some(path) = rfd::FileDialog::new().set_title("Open simulation setup").add_filter("PCBcraft simulation setup", &["pcsim"]).pick_file() else {
        return Ok(Outcome::Cancelled);
    };
    if !std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?.file_type().is_file() {
        return Err("Choose a regular simulation setup file.".into());
    }
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    if !file.metadata().map_err(|error| error.to_string())?.is_file() {
        return Err("Choose a regular simulation setup file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("The simulation setup exceeds 64 KiB.".into());
    }
    parse(&bytes).map(|setup| Outcome::Imported(Box::new(setup)))
}

/// Decode a supported standalone setup and require a sheet identity for the current version.
fn parse(bytes: &[u8]) -> Result<Saved, String> {
    let setup: Saved = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if !matches!(setup.format.as_str(), SHEET_FORMAT | PIN_CURRENT_FORMAT | FORMAT | SINGLE_SOURCE_FORMAT) {
        return Err(format!("Unsupported simulation setup format {}.", setup.format));
    }
    if setup.format == SHEET_FORMAT && setup.sheet.is_none() {
        return Err("The simulation setup is missing its schematic sheet.".into());
    }
    Ok(setup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Earlier standalone formats can omit fields introduced in later versions.
    #[test]
    fn legacy_simulation_setup_versions_keep_their_analysis_and_probes() {
        for (format, probe) in [
            (SINGLE_SOURCE_FORMAT, json!({"anchor":{"Wire":"wire-1"},"reading":{"Voltage":"out"}})),
            (FORMAT, json!({"anchor":{"WirePoint":{"id":"wire-1","at":{"x_nm":0,"y_nm":0}}},"reading":{"Voltage":"out"}})),
            (
                PIN_CURRENT_FORMAT,
                json!({"anchor":{"Pin":{"symbol":"symbol-1","number":"1"}},"reading":{"PinCurrent":{"symbol":"symbol-1","number":"1"}}}),
            ),
        ] {
            let setup = json!({"format":format,"project":"legacy","setup":{"stop_ms":10},"probes":[probe]});
            let decoded = parse(&serde_json::to_vec(&setup).unwrap()).unwrap();
            assert_eq!(decoded.setup.stop_ms, 10.0);
            assert_eq!(decoded.setup.start_ms, Setup::default().start_ms);
            assert!(decoded.sheet.is_none());
            assert_eq!(serde_json::to_value(&decoded.probes).unwrap(), setup["probes"]);
        }
    }
}
