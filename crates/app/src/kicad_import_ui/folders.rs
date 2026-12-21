//! Folder selection and settings lookup live only as long as this import dialog.
use pcbcraft_chrome::controls;
use pcbcraft_storage::kicad::MAX_DIRECTORIES;
use std::{path::PathBuf, sync::mpsc};

#[derive(Debug, Default)]
pub(crate) struct Folders {
    /// The identity of each row, in the order shown. The last one given out is never used again, so
    /// a row keeps its automation targets when another row is removed.
    rows: Vec<usize>,
    last_row: usize,
    /// The identity of the row being filled, and the chooser that fills it.
    picker: Option<(usize, mpsc::Receiver<Option<PathBuf>>)>,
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

/// The automation target of one control in a row. The original first row keeps the targets it had
/// when there was only one.
fn handle(name: &str, id: usize) -> String {
    if id == 1 { format!("file:import:kicad:{name}") } else { format!("file:import:kicad:{name}:{id}") }
}

impl Folders {
    /// Give every row up to `count` an identity.
    fn identify_rows(&mut self, count: usize) {
        self.rows.truncate(count);
        while self.rows.len() < count {
            self.last_row += 1;
            self.rows.push(self.last_row);
        }
    }

    pub(super) fn picking(&self) -> bool {
        self.picker.is_some()
    }

    /// Put a picked folder into the row that asked for it. Canceling keeps the row's text.
    pub(super) fn poll(&mut self, directories: &mut [String]) {
        let Some((row, picker)) = &self.picker else { return };
        match picker.try_recv() {
            Ok(Some(path)) => match path.to_str().filter(|s| s.trim() == *s) {
                Some(path) => {
                    if let Some(directory) = self.rows.iter().position(|id| id == row).and_then(|row| directories.get_mut(row)) {
                        *directory = path.to_owned();
                    }
                }
                None => self.error = Some("This folder path cannot be represented exactly."),
            },
            Ok(None) => (),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => self.error = Some("Could not open the folder picker."),
        }
        self.picker = None;
    }

    /// Edit the model folders in search order, one per row. A blank row is ignored, and a
    /// single blank row means automatic discovery. Returns whether every path can be used.
    pub(super) fn fields(&mut self, ui: &mut egui::Ui, directories: &mut Vec<String>) -> bool {
        let t = pcbcraft_chrome::Tokens::get();
        if directories.is_empty() {
            directories.push(String::new());
        }
        let label = ui
            .horizontal(|ui| {
                let label = ui.label("KiCad 3D model folders (optional)");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let room = directories.len() < MAX_DIRECTORIES && directories.iter().all(|path| !path.trim().is_empty());
                    if controls::named_button(ui, room, "Add folder", "file:import:kicad:folder:add").clicked() {
                        directories.push(String::new());
                    }
                });
                label
            })
            .inner;
        let mut remove = None;
        let rows = directories.len();
        self.identify_rows(rows);
        for (row, directory) in directories.iter_mut().enumerate() {
            let id = self.rows[row];
            let handle = |name: &str| handle(name, id);
            ui.push_id(("kicad-folder", id), |ui| {
                let size = egui::vec2(ui.available_width(), t.control_height);
                ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if rows > 1 && controls::named_button(ui, true, "Remove", handle("remove")).clicked() {
                        remove = Some(row);
                    }
                    if controls::named_button(ui, true, "Browse…", handle("browse")).clicked() {
                        self.browse(ui.ctx(), id);
                    }
                    let size = egui::vec2(ui.available_width(), t.control_height);
                    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let hint = if rows == 1 { "Leave blank to find models automatically" } else { "Full folder path" };
                        let field = controls::text_with_hint(ui, directory, hint).labelled_by(label.id);
                        pcbcraft_chrome::automation::publish(ui, &field, handle("folder"));
                        if field.changed() {
                            self.error = None;
                        }
                    });
                });
            });
        }
        if let Some(row) = remove {
            directories.remove(row);
            self.rows.remove(row);
            self.error = None;
        }
        let valid = directories.iter().map(|path| path.trim()).all(|path| path.is_empty() || std::path::Path::new(path).is_absolute());
        let error = self.error;
        // Stock models missing from the chosen folders still use KiCad's own settings. Finding
        // none there only matters when nothing was chosen.
        let chosen = directories.iter().any(|path| !path.trim().is_empty());
        let (mut message, detail) = self.automatic(ui.ctx());
        if chosen && detail.is_empty() {
            message = " ";
        }
        let line = if !valid {
            crate::shell::error("Enter full folder paths or leave them blank.")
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

    /// Open the system folder chooser for the row with identity `row`.
    fn browse(&mut self, ctx: &egui::Context, row: usize) {
        self.error = None;
        let picker = crate::native_picker::NativePicker::start(ctx);
        let receiver = start(ctx, move || {
            let _picker = picker;
            rfd::FileDialog::new().set_title("Choose KiCad 3D model folder").pick_folder()
        });
        if receiver.is_none() {
            self.error = Some("Could not open the folder picker.");
        }
        self.picker = receiver.map(|receiver| (row, receiver));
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
        let mut directories = ["first".to_owned(), "original".to_owned()];
        // The picker names the row itself, wherever it stands in the list.
        folders.rows = vec![1, 3];
        for choice in [None, Some(PathBuf::from("new folder"))] {
            let (tx, rx) = mpsc::channel();
            folders.picker = Some((3, rx));
            assert!(folders.picking());
            tx.send(choice.clone()).unwrap();
            folders.poll(&mut directories);
            assert!(!folders.picking());
            assert_eq!(directories, ["first", if choice.is_some() { "new folder" } else { "original" }]);
        }
    }

    /// Removing a row leaves the targets of the others alone, and a new row gets unused ones.
    #[test]
    fn rows_keep_their_automation_targets() {
        let mut folders = Folders::default();
        let targets = |folders: &Folders| folders.rows.iter().map(|&id| handle("folder", id)).collect::<Vec<_>>();
        folders.identify_rows(3);
        assert_eq!(targets(&folders), ["file:import:kicad:folder", "file:import:kicad:folder:2", "file:import:kicad:folder:3"]);
        folders.rows.remove(0);
        folders.identify_rows(2);
        assert_eq!(targets(&folders), ["file:import:kicad:folder:2", "file:import:kicad:folder:3"]);
        folders.rows.remove(1);
        folders.identify_rows(2);
        assert_eq!(targets(&folders), ["file:import:kicad:folder:2", "file:import:kicad:folder:4"]);
    }
}
