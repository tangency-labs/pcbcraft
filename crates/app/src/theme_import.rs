//! The theme file picker for Preferences › Appearance. One app-owned slot: the picker and the
//! bounded read run off the editor loop and hand back only the file's text, which the app reads
//! through the toolkit's theme checks ([`crate::Preferences::import_theme`]). Each request
//! carries the Preferences session that made it, so a result outliving that session is only kept.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use pcbcraft_chrome::theme::theme_files::MAX_BYTES;

/// What the picker produced: the chosen file's text, nothing (cancelled), or why it failed.
pub(crate) type Picked = Result<Option<String>, String>;

/// The pending picker, if any, with the Preferences session that asked for it. It survives the
/// Preferences window closing; the import still lands in the preferences.
#[derive(Debug, Default)]
pub(crate) struct ThemeImport {
    pending: Option<(u64, Receiver<Picked>)>,
}

impl ThemeImport {
    /// Whether a picker is open. Tests use it to see the slot freed.
    #[cfg(test)]
    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Open the file picker for the Preferences session `origin`, unless one is already open.
    /// Returns whether one was started. A request while a picker is open starts no second one;
    /// the open picker's result then belongs to `origin`, the session that asked last.
    pub(crate) fn start(&mut self, ctx: &egui::Context, origin: u64) -> Result<bool, String> {
        if let Some((session, _)) = &mut self.pending {
            *session = origin;
            return Ok(false);
        }
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::Builder::new()
            .name("theme-import".into())
            .spawn(move || {
                let _ = send.send(native());
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        #[cfg(target_arch = "wasm32")]
        {
            // The browser opens a picker only within the click's activation, so start it now.
            let picker = pick_theme();
            wasm_bindgen_futures::spawn_local(async move {
                let _ = send.send(web(picker).await);
                ctx.request_repaint();
            });
        }
        self.pending = Some((origin, receive));
        Ok(true)
    }

    /// The finished picker's result and the Preferences session it belongs to, without waiting;
    /// a worker that stopped reports an error.
    pub(crate) fn poll(&mut self) -> Option<(u64, Picked)> {
        let (origin, receive) = self.pending.as_ref()?;
        let origin = *origin;
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("The theme file picker stopped before reporting its result.".into()),
        };
        self.pending = None;
        Some((origin, result))
    }

    /// Replace the slot with a controlled completion channel for tests, asked for by the
    /// Preferences session `origin`.
    #[cfg(test)]
    pub(crate) fn stand_in(&mut self, origin: u64) -> mpsc::SyncSender<Picked> {
        let (send, receive) = mpsc::sync_channel(1);
        self.pending = Some((origin, receive));
        send
    }
}

/// Text of at most [`MAX_BYTES`] from a regular file; anything larger or not UTF-8 is refused
/// before it is parsed.
#[cfg(not(target_arch = "wasm32"))]
fn read(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Choose a theme file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    text(bytes)
}

/// Bytes read from a picked file as theme text, refusing an oversized or non-UTF-8 file.
fn text(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!("A theme file is at most {} KiB.", MAX_BYTES / 1024));
    }
    String::from_utf8(bytes).map_err(|_| "Not a theme file.".into())
}

#[cfg(not(target_arch = "wasm32"))]
fn native() -> Picked {
    let Some(path) = rfd::FileDialog::new().set_title("Import theme file").add_filter("Theme file", &["json"]).pick_file() else {
        return Ok(None);
    };
    read(&path).map(Some)
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(inline_js = "
export function pickThemeFile(limit){return new Promise((resolve,reject)=>{const input=document.createElement('input');input.type='file';input.accept='.json,application/json';input.oncancel=()=>resolve(null);input.onchange=async()=>{try{const file=input.files[0];if(!file)return resolve(null);if(file.size>limit)throw new Error('A theme file is at most '+(limit/1024)+' KiB.');resolve(await file.arrayBuffer());}catch(error){reject(error);}};input.click();});}
")]
extern "C" {
    #[wasm_bindgen(js_name = pickThemeFile)]
    fn pick_theme_file(limit: u32) -> js_sys::Promise;
}

#[cfg(target_arch = "wasm32")]
fn pick_theme() -> js_sys::Promise {
    pick_theme_file(MAX_BYTES as u32)
}

#[cfg(target_arch = "wasm32")]
async fn web(picker: js_sys::Promise) -> Picked {
    let data = wasm_bindgen_futures::JsFuture::from(picker).await.map_err(|e| format!("Theme import failed: {e:?}"))?;
    if data.is_null() {
        return Ok(None);
    }
    text(js_sys::Uint8Array::new(&data).to_vec()).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_or_binary_files_are_refused_before_parsing() {
        assert_eq!(text(b"{}".to_vec()), Ok("{}".into()));
        assert!(text(vec![b' '; MAX_BYTES + 1]).is_err());
        assert!(text(vec![0xff, 0xfe]).is_err());
    }

    #[test]
    fn a_stopped_worker_frees_the_slot_with_an_error() {
        let mut slot = ThemeImport::default();
        drop(slot.stand_in(7));
        assert!(slot.busy());
        assert!(slot.poll().is_some_and(|(origin, r)| origin == 7 && r.is_err()));
        assert!(!slot.busy());
    }

    /// A second request while the picker is open starts no other picker; the open one's result
    /// belongs to the session that asked last.
    #[test]
    fn a_request_while_open_takes_over_the_open_picker() {
        let mut slot = ThemeImport::default();
        let send = slot.stand_in(1);
        assert_eq!(slot.start(&egui::Context::default(), 2), Ok(false));
        send.send(Ok(None)).unwrap();
        assert_eq!(slot.poll(), Some((2, Ok(None))));
    }
}
