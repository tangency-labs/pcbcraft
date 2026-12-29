//! Canvas colour scheme files for Preferences › Appearance. One app-owned slot: the file picker
//! and the bounded read or the write run off the editor loop. An import hands back only the
//! file's text, which the app reads through [`pcbcraft_chrome::canvas_scheme::parse`]; an export
//! carries the text it writes, captured when it was asked for. Each request carries the
//! Preferences session that made it, so an import outliving that session is only kept.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use pcbcraft_chrome::canvas_scheme::MAX_BYTES;

/// What a finished request produced.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The text of the picked file, not yet checked.
    Imported(String),
    Exported,
    Cancelled,
}

/// The finished request's result, or why it failed.
pub(crate) type Done = Result<Outcome, String>;

/// The pending picker, if any, with the Preferences session that asked for it. It survives the
/// Preferences window closing.
#[derive(Debug, Default)]
pub(crate) struct SchemeFiles {
    pending: Option<(u64, Receiver<Done>)>,
}

impl SchemeFiles {
    /// Whether a picker is open.
    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Open the import picker (`export` is `None`) or the export picker for the file name and text
    /// in `export`, for the Preferences session `origin`. One request at a time: while one is open
    /// another is refused with a message and nothing starts.
    pub(crate) fn start(&mut self, ctx: &egui::Context, origin: u64, export: Option<(String, String)>) -> Result<(), String> {
        if self.busy() {
            return Err("Finish the open color scheme file dialog first.".into());
        }
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::Builder::new()
            .name("canvas-scheme-file".into())
            .spawn(move || {
                let _ = send.send(native(export));
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        #[cfg(target_arch = "wasm32")]
        {
            // The browser opens a picker only within the click's activation, so start it now.
            let picker = export.is_none().then(|| pick_scheme_file(MAX_BYTES as u32));
            wasm_bindgen_futures::spawn_local(async move {
                let _ = send.send(web(export, picker).await);
                ctx.request_repaint();
            });
        }
        self.pending = Some((origin, receive));
        Ok(())
    }

    /// The finished request's result and the Preferences session it belongs to, without waiting;
    /// a worker that stopped reports an error.
    pub(crate) fn poll(&mut self) -> Option<(u64, Done)> {
        let (origin, receive) = self.pending.as_ref()?;
        let origin = *origin;
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The color scheme file dialog stopped before reporting its result.".into()),
        };
        self.pending = None;
        Some((origin, result))
    }

    /// Replace the slot with a controlled completion channel for tests, asked for by the
    /// Preferences session `origin`.
    #[cfg(test)]
    pub(crate) fn stand_in(&mut self, origin: u64) -> mpsc::SyncSender<Done> {
        let (send, receive) = mpsc::sync_channel(1);
        self.pending = Some((origin, receive));
        send
    }
}

/// A file name for exporting the scheme named `name`: its letters, digits and dashes.
pub(crate) fn file_name(name: &str) -> String {
    let stem: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '-' }).collect();
    let stem = stem.trim_matches('-');
    format!("{}.pcbcraft-colors.json", if stem.is_empty() { "colors" } else { stem })
}

/// Bytes read from a picked file as scheme text, refusing an oversized or non-UTF-8 file.
fn text(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_BYTES {
        return Err(too_large());
    }
    String::from_utf8(bytes).map_err(|_| "Not a color scheme file.".into())
}

/// Why a colour scheme file over [`MAX_BYTES`] is refused, in the same words on the desktop and
/// in the browser.
fn too_large() -> String {
    format!("A color scheme file is at most {} KiB.", MAX_BYTES / 1024)
}

/// Text of at most [`MAX_BYTES`] from a regular file.
#[cfg(not(target_arch = "wasm32"))]
fn read(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Choose a color scheme file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    text(bytes)
}

/// Write `text` to `path` whole: through a temporary file in the same folder, so a failed write
/// leaves any existing file as it was.
#[cfg(not(target_arch = "wasm32"))]
fn write(path: &std::path::Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let parent = path.parent().ok_or("Choose a folder to save the color scheme in.")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    file.write_all(text.as_bytes()).and_then(|_| file.as_file().sync_all()).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

/// The native pickers and file work, off the editor loop.
#[cfg(not(target_arch = "wasm32"))]
fn native(export: Option<(String, String)>) -> Done {
    const FILTER: &str = "PCBCraft color scheme";
    if let Some((name, text)) = export {
        let Some(path) = rfd::FileDialog::new().set_title("Export color scheme").set_file_name(name).add_filter(FILTER, &["json"]).save_file() else {
            return Ok(Outcome::Cancelled);
        };
        return write(&path, &text).map(|()| Outcome::Exported);
    }
    let Some(path) = rfd::FileDialog::new().set_title("Import color scheme").add_filter(FILTER, &["json"]).pick_file() else {
        return Ok(Outcome::Cancelled);
    };
    read(&path).map(Outcome::Imported)
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(inline_js = "
export function pickSchemeFile(limit){return new Promise((resolve,reject)=>{const input=document.createElement('input');input.type='file';input.accept='.json,application/json';input.oncancel=()=>resolve(null);input.onchange=async()=>{try{const file=input.files[0];if(!file)return resolve(null);if(file.size>limit)return resolve(file.size);resolve(await file.arrayBuffer());}catch(error){reject(error);}};input.click();});}
export function downloadSchemeFile(text,name){const url=URL.createObjectURL(new Blob([text],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download=name;document.body.appendChild(a);a.click();a.remove();setTimeout(()=>URL.revokeObjectURL(url),30000);}
")]
extern "C" {
    #[wasm_bindgen(js_name = pickSchemeFile)]
    fn pick_scheme_file(limit: u32) -> js_sys::Promise;
    #[wasm_bindgen(catch, js_name = downloadSchemeFile)]
    fn download(text: &str, name: &str) -> Result<(), JsValue>;
}

/// The browser's picker or download. A picked file over [`MAX_BYTES`] comes back as its size,
/// unread, and is refused in the desktop's words; a read the browser could not finish reports the
/// browser's own message.
#[cfg(target_arch = "wasm32")]
async fn web(export: Option<(String, String)>, picker: Option<js_sys::Promise>) -> Done {
    if let Some((name, text)) = export {
        download(&text, &name).map_err(|e| format!("Color scheme download failed: {e:?}"))?;
        return Ok(Outcome::Exported);
    }
    let picker = picker.ok_or("The color scheme picker was not started.")?;
    let data = wasm_bindgen_futures::JsFuture::from(picker).await.map_err(|e| crate::project_files::browser_error_message(&e))?;
    if data.is_null() {
        return Ok(Outcome::Cancelled);
    }
    if data.as_f64().is_some() {
        return Err(too_large());
    }
    text(js_sys::Uint8Array::new(&data).to_vec()).map(Outcome::Imported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_or_binary_files_are_refused_before_parsing() {
        assert_eq!(text(b"{}".to_vec()), Ok("{}".into()));
        assert_eq!(text(vec![b' '; MAX_BYTES + 1]), Err("A color scheme file is at most 64 KiB.".into()));
        assert_eq!(text(vec![b' '; MAX_BYTES + 1]), Err(too_large()));
        assert!(text(vec![0xff, 0xfe]).is_err());
    }

    /// One dialog at a time; a stopped worker frees the slot with an error.
    #[test]
    fn one_request_at_a_time_and_a_stopped_worker_reports() {
        let mut slot = SchemeFiles::default();
        let send = slot.stand_in(3);
        assert!(slot.start(&egui::Context::default(), 4, None).is_err());
        drop(send);
        assert!(slot.poll().is_some_and(|(origin, r)| origin == 3 && r.is_err()));
        assert!(!slot.busy());
    }

    #[test]
    fn export_names_are_file_safe() {
        assert_eq!(file_name("Bench green"), "Bench-green.pcbcraft-colors.json");
        assert_eq!(file_name("../x"), "x.pcbcraft-colors.json");
        assert_eq!(file_name("//"), "colors.pcbcraft-colors.json");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn export_then_import_reads_the_same_scheme() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("mine.json");
        let scheme = pcbcraft_chrome::canvas_scheme::find("realistic", &[]).unwrap();
        write(&path, &pcbcraft_chrome::canvas_scheme::export(scheme)).unwrap();
        let read = pcbcraft_chrome::canvas_scheme::parse(&read(&path).unwrap()).unwrap();
        assert_eq!(read.background, scheme.background);
        assert!(super::read(folder.path()).is_err(), "a folder is not a scheme file");
    }
}
