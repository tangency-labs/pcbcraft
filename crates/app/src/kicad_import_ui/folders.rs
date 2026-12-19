//! Folder selection and settings lookup live only as long as this import dialog.
use pcbcraft_chrome::controls;
use std::{path::PathBuf, sync::mpsc};

#[derive(Debug, Default)]
pub(crate) struct Folders {
    picker: Option<mpsc::Receiver<Option<PathBuf>>>,
    discovery: Option<mpsc::Receiver<(String, String)>>,
    configured: Option<(String, String)>,
    error: Option<&'static str>,
}

fn start<T: Send + 'static>(ctx: &egui::Context, task: impl FnOnce() -> T + Send + 'static) -> Option<mpsc::Receiver<T>> {
    let (send, receive) = mpsc::sync_channel(1);
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("kicad-folder".into())
        .spawn(move || {
            if send.send(task()).is_ok() {
                ctx.request_repaint();
            }
        })
        .ok()?;
    Some(receive)
}

fn configured() -> (String, String) {
    let dirs = pcbcraft_storage::kicad::configured_model_directories();
    let mut paths: Vec<_> = dirs.values().collect();
    paths.sort();
    paths.dedup();
    let label = match paths.as_slice() {
        [] => "No KiCad model folders configured".into(),
        [path] => format!("Automatic · {}", path.display()),
        [path, rest @ ..] => format!("Automatic (+{}) · {}", rest.len(), path.display()),
    };
    let detail = dirs.iter().take(20).map(|(name, path)| format!("{name} · {}", path.display())).collect::<Vec<_>>().join("\n");
    (label, detail)
}

impl Folders {
    pub(super) fn picking(&self) -> bool {
        self.picker.is_some()
    }

    pub(super) fn poll(&mut self, directory: &mut String) {
        let Some(picker) = &self.picker else { return };
        match picker.try_recv() {
            Ok(Some(path)) => match path.to_str().filter(|s| s.trim() == *s) {
                Some(path) => *directory = path.to_owned(),
                None => self.error = Some("This folder path cannot be represented exactly."),
            },
            Ok(None) => (),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => self.error = Some("Could not open the folder picker."),
        }
        self.picker = None;
    }

    pub(super) fn field(&mut self, ui: &mut egui::Ui, directory: &mut String) -> bool {
        let t = pcbcraft_chrome::Tokens::get();
        let label = ui.label("KiCad 3D model folder path (optional)");
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), t.control_height), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if controls::named_button(ui, true, "Browse…", "file:import:kicad:browse").clicked() {
                self.error = None;
                let picker = crate::native_picker::NativePicker::start(ui.ctx());
                self.picker = start(ui.ctx(), move || {
                    let _picker = picker;
                    rfd::FileDialog::new().set_title("Choose KiCad 3D model folder").pick_folder()
                });
                if self.picker.is_none() {
                    self.error = Some("Could not open the folder picker.");
                }
            }
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), t.control_height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if controls::text_with_hint(ui, directory, "Leave blank to find models automatically").labelled_by(label.id).changed() {
                    self.error = None;
                }
            });
        });
        let valid = directory.trim().is_empty() || std::path::Path::new(directory.trim()).is_absolute();
        let error = self.error;
        let mut message = " ";
        let mut detail = "";
        if directory.trim().is_empty() {
            (message, detail) = self.automatic(ui.ctx());
        }
        let line = if !valid {
            crate::shell::error("Enter a full folder path or leave it blank.")
        } else if let Some(error) = error {
            crate::shell::error(error)
        } else {
            egui::RichText::new(message).color(t.text_dim)
        };
        let response = ui.add(egui::Label::new(line.small()).truncate());
        if !detail.is_empty() {
            response.on_hover_text(detail);
        }
        valid
    }

    fn automatic(&mut self, ctx: &egui::Context) -> (&str, &str) {
        if self.configured.is_none() && self.discovery.is_none() {
            self.discovery = start(ctx, configured);
        }
        if let Some(rx) = &self.discovery {
            match rx.try_recv() {
                Ok(value) => self.configured = Some(value),
                Err(mpsc::TryRecvError::Empty) => return ("Reading KiCad settings…", ""),
                Err(_) => (),
            }
            self.discovery = None;
        }
        let result = self.configured.get_or_insert_with(|| ("Could not read KiCad settings".into(), String::new()));
        (&result.0, &result.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_preserves_override_and_selection_replaces_it() {
        let mut folders = Folders::default();
        let mut directory = String::from("original");
        for choice in [None, Some(PathBuf::from("new folder"))] {
            let (tx, rx) = mpsc::channel();
            folders.picker = Some(rx);
            assert!(folders.picking());
            tx.send(choice.clone()).unwrap();
            folders.poll(&mut directory);
            assert!(!folders.picking());
            assert_eq!(directory, if choice.is_some() { "new folder" } else { "original" });
        }
    }
}
