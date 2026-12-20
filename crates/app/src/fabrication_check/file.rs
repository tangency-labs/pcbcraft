//! Choose and read a fabrication profile file away from the editor loop.
use pcbcraft_engine::board::fabrication_profile::{FabricationProfile, MAX_PROFILE_BYTES};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};

/// A decoded profile, nothing when the picker was cancelled, or why the file was refused.
pub(super) type Picked = Result<Option<Box<FabricationProfile>>, String>;

/// Open the file picker, in `directory` when there is one, and read the chosen file on a worker.
/// Dropping the receiver leaves the picker open; its result is then ignored.
pub(super) fn pick(ctx: &egui::Context, directory: Option<PathBuf>) -> Result<Receiver<Picked>, String> {
    let (send, receive) = mpsc::sync_channel(1);
    let ctx = ctx.clone();
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::Builder::new()
        .name("fabrication-profile-file".into())
        .spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title("Open fabrication profile").add_filter("Fabrication profile", &["json"]);
            if let Some(directory) = directory {
                dialog = dialog.set_directory(directory);
            }
            let _ = send.send(dialog.pick_file().map(|path| read(&path)).transpose());
            ctx.request_repaint();
        })
        .map_err(|error| format!("The file picker could not start: {error}"))?;
    #[cfg(target_arch = "wasm32")]
    {
        drop(directory);
        let file = pick_profile(MAX_PROFILE_BYTES as u32);
        wasm_bindgen_futures::spawn_local(async move {
            let _ = send.send(browser(file).await);
            ctx.request_repaint();
        });
    }
    Ok(receive)
}

/// Read a regular file up to the profile's size limit and decode it.
#[cfg(not(target_arch = "wasm32"))]
fn read(path: &std::path::Path) -> Result<Box<FabricationProfile>, String> {
    use std::io::Read;
    // Without blocking, because opening a pipe would wait for a writer. The opened file is checked,
    // not its path, which may have been replaced since.
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, rustix::fs::OFlags::NONBLOCK.bits() as i32);
    const NOT_REGULAR: &str = "Choose a regular fabrication profile file.";
    let file = match options.open(path) {
        Ok(file) => file,
        // Windows can reject a directory before we have a handle. Use the path
        // only to explain a failed open, never to authorize reading a file.
        Err(_) if path.is_dir() => return Err(NOT_REGULAR.into()),
        Err(error) => return Err(error.to_string()),
    };
    if !file.metadata().map_err(|error| error.to_string())?.is_file() {
        return Err(NOT_REGULAR.into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_PROFILE_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    FabricationProfile::decode(&bytes).map(Box::new).map_err(|error| format!("This profile cannot be used: {error}"))
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(inline_js = "
export function pickFabricationProfile(limit) {
    return new Promise((resolve, reject) => {
        const input = document.createElement('input');
        input.type = 'file';
        input.accept = '.json';
        input.oncancel = () => resolve(null);
        input.onchange = async () => {
            const file = input.files[0];
            if (!file) return resolve(null);
            try {
                if (file.size > limit) throw new Error('The profile is larger than 1 MiB.');
                resolve(await file.arrayBuffer());
            } catch (error) { reject(error); }
        };
        input.click();
    });
}
")]
extern "C" {
    #[wasm_bindgen(js_name = pickFabricationProfile)]
    fn pick_profile(limit: u32) -> js_sys::Promise;
}

/// Decode the file chosen in the browser, whose size the picker has checked.
#[cfg(target_arch = "wasm32")]
async fn browser(file: js_sys::Promise) -> Picked {
    let data = wasm_bindgen_futures::JsFuture::from(file).await.map_err(|error| format!("Could not open the profile: {error:?}"))?;
    if data.is_null() {
        return Ok(None);
    }
    let bytes = js_sys::Uint8Array::new(&data).to_vec();
    FabricationProfile::decode(&bytes).map(|profile| Some(Box::new(profile))).map_err(|error| format!("This profile cannot be used: {error}"))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// Anything but a regular file holding a valid profile is refused with a reason.
    #[test]
    fn files_that_hold_no_profile_are_refused() {
        let directory = tempfile::tempdir().unwrap();
        assert!(read(directory.path()).unwrap_err().contains("regular"));
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{CWD, Mode, mkfifoat};
            let pipe = directory.path().join("pipe.json");
            mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
            assert!(read(&pipe).unwrap_err().contains("regular"), "a pipe without a writer is refused at once");
        }
        let path = directory.path().join("profile.json");
        let missing = std::fs::File::open(&path).unwrap_err();
        assert_eq!(read(&path).unwrap_err(), missing.to_string());
        std::fs::write(&path, "{}").unwrap();
        assert!(read(&path).unwrap_err().starts_with("This profile cannot be used: "));
        std::fs::write(&path, vec![b' '; MAX_PROFILE_BYTES + 1]).unwrap();
        assert!(read(&path).is_err());
    }
}
