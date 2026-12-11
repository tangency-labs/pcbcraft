//! Versioned simulation setups are ordinary local files, independent of analysis results.
use std::{
    io::{Read, Write},
    sync::mpsc,
};

use serde::{Deserialize, Serialize};

use super::{Probe, Reading, Setup};

const PIN_CURRENT_FORMAT: &str = "pcbcraft-simulation-setup/3";
const FORMAT: &str = "pcbcraft-simulation-setup/2";
const SINGLE_SOURCE_FORMAT: &str = "pcbcraft-simulation-setup/1";
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    format: String,
    pub project: String,
    pub setup: Setup,
    pub probes: Vec<Probe>,
}

impl Saved {
    pub fn capture(project: String, setup: Setup, probes: &[Probe]) -> Self {
        let format = if probes.iter().any(|probe| matches!(probe.reading, Reading::PinCurrent(_))) { PIN_CURRENT_FORMAT } else { FORMAT };
        Self { format: format.into(), project, setup, probes: probes.to_vec() }
    }
}

#[derive(Debug)]
pub(super) enum Outcome {
    Cancelled,
    Exported,
    Imported(Saved),
}

pub(super) fn pick(ctx: &egui::Context, save: Option<Saved>) -> Result<mpsc::Receiver<Result<Outcome, String>>, String> {
    let (sender, receiver) = mpsc::channel();
    let repaint = ctx.clone();
    let viewport = ctx.viewport_id();
    std::thread::Builder::new()
        .name("simulation-setup-file".into())
        .spawn(move || {
            let result = if let Some(setup) = save { export(setup) } else { import() };
            let _ = sender.send(result);
            repaint.request_repaint_of(viewport);
        })
        .map_err(|error| error.to_string())?;
    Ok(receiver)
}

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
    file.persist(path).map_err(|error| error.to_string())?;
    Ok(Outcome::Exported)
}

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
    let setup: Saved = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if !matches!(setup.format.as_str(), PIN_CURRENT_FORMAT | FORMAT | SINGLE_SOURCE_FORMAT) {
        return Err(format!("Unsupported simulation setup format {}.", setup.format));
    }
    Ok(Outcome::Imported(setup))
}
