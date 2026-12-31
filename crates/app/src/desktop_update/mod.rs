//! Desktop update discovery and installation. Network and installation work run outside the UI thread.

#[cfg(target_os = "linux")]
mod appimage;
mod release;

use crate::dialog_target;
use egui::{Context, Ui};
use pcbcraft_chrome::{controls::named_button, shell};
use release::{Check, Package, Release};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

pub(super) const TITLE: &str = "Check for Updates";
/// Only official desktop package jobs enable background checks.
pub(super) const PACKAGED: bool = option_env!("PCBCRAFT_PACKAGED_BUILD").is_some();
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);
pub(super) const CLOSE: &str = dialog_target!("updates", "close");

struct Choice {
    package: Package,
    name: String,
    install: bool,
}

struct Download {
    message: ResultMessage,
    installed: bool,
}

type ResultMessage = Result<String, String>;

#[derive(Debug, Default)]
pub(super) struct Updater {
    check: Option<Result<Check, String>>,
    checking: Option<Receiver<Result<Check, String>>>,
    automatic_check: bool,
    next_check: Option<Instant>,
    manual_requested: bool,
    downloading: Option<Receiver<Option<Download>>>,
    message: Option<ResultMessage>,
    installed: bool,
    #[cfg(test)]
    pub(crate) test_no_stable: bool,
}

impl Updater {
    /// Keep one release check shared by all hosts, and retry a failed background request later.
    pub(super) fn tick(&mut self, ctx: &Context, automatic: bool) -> bool {
        let completed_check = self.poll_check();
        let completed_download = self.poll_download();
        #[cfg(not(test))]
        if PACKAGED && automatic && !self.installed && self.checking.is_none() && self.downloading.is_none() && !self.manual_requested {
            let now = Instant::now();
            if self.next_check.is_none_or(|next| now >= next) {
                self.start_check(ctx, true);
            } else if let Some(next) = self.next_check {
                ctx.request_repaint_after(next.saturating_duration_since(now));
            }
        }
        #[cfg(test)]
        let _ = (ctx, automatic);
        completed_check || completed_download
    }

    /// The shared app bar offers the current release until the replacement is complete.
    pub(super) fn available_version(&self) -> Option<&str> {
        match &self.check {
            Some(Ok(Check::Available(release))) if !self.installed => Some(release.version()),
            _ => None,
        }
    }

    /// Help and Home request a fresh check. An active check or download already owns the dialog.
    pub(super) fn request_manual(&mut self) {
        self.manual_requested = self.checking.is_none() && self.downloading.is_none() && !self.installed;
        if self.checking.is_some() {
            self.automatic_check = false;
        }
    }

    /// Draw the current check or download and report whether the modal was dismissed.
    /// Closing the modal leaves a chosen download running and its result available on reopen.
    pub(super) fn show(&mut self, ctx: &Context) -> bool {
        if std::mem::take(&mut self.manual_requested) || (self.check.is_none() && self.checking.is_none()) {
            self.start_check(ctx, false);
        }
        let mut close = false;
        let mut recheck = false;
        let mut selected = None;
        let busy = self.checking.is_some() || self.downloading.is_some();
        let closing = shell::dialog(ctx, "desktop_updates", TITLE, |ui| {
            ui.label(format!("Running version {}", crate::display_version()));
            if let Some(check) = &self.check {
                match check {
                    Ok(Check::NoStable) => {
                        ui.label("No stable release has been published yet.");
                    }
                    Ok(Check::Current) => {
                        ui.label("You’re running the latest stable version or newer.");
                    }
                    Ok(Check::Available(release)) => selected = self.show_release(ui, release),
                    Err(error) => {
                        ui.label(format!("Could not check for updates. {error}"));
                    }
                }
            } else {
                ui.spinner();
                ui.label("Checking GitHub for a stable release…");
            }
            if self.downloading.is_some() {
                ui.spinner();
                ui.label("Preparing the selected package…");
            }
            if let Some(message) = &self.message {
                match message {
                    Ok(message) => {
                        ui.label(message);
                    }
                    Err(error) => {
                        ui.label(format!("Could not update PCBcraft. {error}"));
                    }
                }
            }
            ui.horizontal(|ui| {
                recheck = named_button(ui, !busy && !self.installed, "Check Again", dialog_target!("updates", "check")).clicked();
                close = named_button(ui, true, "Close", CLOSE).clicked();
            });
        });
        if recheck {
            self.start_check(ctx, false);
        }
        if let Some(choice) = selected {
            self.start_download(ctx, choice);
        }
        closing || close
    }

    /// Keep the offer current even when the dialog was closed during installation.
    fn poll_download(&mut self) -> bool {
        let Some(result) = completed(&mut self.downloading) else { return false };
        match result {
            Some(Some(download)) => {
                self.installed = download.installed;
                self.message = Some(download.message);
            }
            Some(None) => self.message = None,
            None => self.message = Some(Err("The download ended unexpectedly.".to_owned())),
        }
        true
    }

    /// Retain an available release while refreshing it in the background.
    fn start_check(&mut self, ctx: &Context, automatic: bool) {
        if !automatic {
            self.message = None;
            self.check = None;
        }
        #[cfg(test)]
        if self.test_no_stable {
            self.check = Some(Ok(Check::NoStable));
            return;
        }
        self.automatic_check = automatic;
        match run(ctx, "update-check", release::check) {
            Ok(job) => self.checking = Some(job),
            Err(error) => self.finish_check(Err(error)),
        }
    }

    /// Consume a single completion so all app bars see the same release.
    fn poll_check(&mut self) -> bool {
        let Some(result) = completed(&mut self.checking) else { return false };
        self.finish_check(result.unwrap_or_else(|| Err("The update check ended unexpectedly.".to_owned())));
        true
    }

    /// Background errors are quiet and retain the previous release, if there is one.
    fn finish_check(&mut self, result: Result<Check, String>) {
        self.next_check = Some(Instant::now() + if result.is_ok() { CHECK_INTERVAL } else { RETRY_INTERVAL });
        if result.is_ok() || !self.automatic_check {
            self.check = Some(result);
        }
    }

    #[cfg(test)]
    pub(crate) fn test_offer(&mut self) {
        self.check = Some(Ok(Check::Available(release::test_release())));
    }

    /// Offer only the packages published for this host, using the pinned release version.
    fn show_release(&self, ui: &mut Ui, release: &Release) -> Option<Choice> {
        if self.installed {
            return None;
        }
        ui.label(format!("PCBcraft {} is available.", release.version()));
        ui.hyperlink_to("Release notes", release.notes_url());
        let can_install = cfg!(target_os = "linux") && std::env::var_os("PCBCRAFT_APPIMAGE_INODE").is_some();
        let enabled = self.downloading.is_none() && self.checking.is_none();
        let mut any = false;
        let mut selected = None;
        for &package in Package::for_host() {
            let Some(name) = release.package_name(package) else { continue };
            any = true;
            if can_install
                && package == Package::AppImage
                && named_button(ui, enabled, "Install AppImage Update", dialog_target!("updates", "install")).clicked()
            {
                selected = Some(Choice { package, name: name.clone(), install: true });
            }
            let label =
                if package == Package::Dmg { "Download and Open Disk Image…".to_owned() } else { format!("Download {}…", package.label()) };
            let handle = format!("dialog:updates:download:{}", package.handle());
            if named_button(ui, enabled, label, handle).clicked() {
                selected = Some(Choice { package, name, install: false });
            }
        }
        if !any {
            ui.label("See the release notes for downloads for your system.");
        }
        selected
    }

    /// Keep the release and action that the user picked together across the asynchronous download.
    fn start_download(&mut self, ctx: &Context, choice: Choice) {
        let Some(Ok(Check::Available(release))) = &self.check else { return };
        let release = release.clone();
        self.message = None;
        let picker = (!choice.install).then(|| crate::native_picker::NativePicker::start(ctx));
        let job = run(ctx, "update-download", move || {
            if choice.install {
                #[cfg(target_os = "linux")]
                let message = appimage::Target::running()
                    .ok_or_else(|| "The running AppImage could not be located. Download a fresh copy instead.".to_owned())
                    .and_then(|target| install_image(release, &choice.name, target));
                #[cfg(not(target_os = "linux"))]
                let message = Err("In-place AppImage updates require Linux.".to_owned());
                return Some(Download { installed: message.is_ok(), message });
            }
            let folder = rfd::FileDialog::new().set_title("Choose where to save the verified update").pick_folder()?;
            drop(picker);
            let message = save_to(release, choice.package, &choice.name, folder);
            Some(Download { message, installed: false })
        });
        match job {
            Ok(job) => self.downloading = Some(job),
            Err(error) => self.message = Some(Err(error)),
        }
    }
}

/// The absolute path of the AppImage this process runs from, verified as for an in-place update.
/// `None` outside an AppImage.
#[cfg(all(target_os = "linux", not(test)))]
pub(super) fn running_appimage() -> Option<PathBuf> {
    appimage::Target::running().map(|target| target.path().to_owned())
}

#[cfg(target_os = "linux")]
/// Verify and replace the image at its existing path so launchers continue to find it.
fn install_image(release: Release, name: &str, target: appimage::Target) -> ResultMessage {
    let mut staged = target.stage()?;
    release.download(name, &mut staged)?;
    target.replace(staged)?;
    Ok(format!("PCBcraft {} will run the next time you open this AppImage.", release.version()))
}

/// Publish a verified download without overwriting a preexisting file at the destination.
fn save_to(release: Release, package: Package, name: &str, folder: PathBuf) -> ResultMessage {
    let path = folder.join(name);
    if path.try_exists().map_err(|error| error.to_string())? {
        return Err(format!("{} already exists. Choose a different folder.", path.display()));
    }
    let mut staged = tempfile::NamedTempFile::new_in(folder).map_err(|error| format!("Could not create a download file: {error}"))?;
    release.download(name, &mut staged)?;
    staged.persist_noclobber(&path).map_err(|error| format!("Could not save {}: {}", path.display(), error.error))?;

    #[cfg(target_os = "macos")]
    if package == Package::Dmg {
        let opened = std::process::Command::new("/usr/bin/open").arg(&path).status().is_ok_and(|status| status.success());
        if opened {
            return Ok("Disk image opened. Quit PCBcraft before replacing the app in Applications.".to_owned());
        }
        return Ok(format!("Verified disk image saved to {}. Open it to install the update.", path.display()));
    }

    let next = match package {
        Package::Deb | Package::Rpm => " Install it with your package manager.",
        Package::Zip | Package::Tar => " Extract it into a new folder to run the update.",
        Package::AppImage => " Make it executable before launching it.",
        Package::Dmg => "",
    };
    Ok(format!("Verified download saved to {}.{next}", path.display()))
}

/// Start a single bounded reply channel and wake the dialog on completion or unwind.
fn run<T: Send + 'static>(ctx: &Context, name: &str, work: impl FnOnce() -> T + Send + 'static) -> Result<Receiver<T>, String> {
    let (send, receive) = mpsc::sync_channel(1);
    let ctx = ctx.clone();
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            // Schedule another frame even if the worker unwinds before sending a reply.
            struct Wake(Context);
            impl Drop for Wake {
                fn drop(&mut self) {
                    self.0.request_repaint();
                }
            }
            let _wake = Wake(ctx);
            let sender = send;
            let _ = sender.send(work());
        })
        .map_err(|error| format!("Could not start the update worker: {error}"))?;
    Ok(receive)
}

/// Consume a finished or disconnected worker, leaving a pending worker in place.
fn completed<T>(job: &mut Option<Receiver<T>>) -> Option<Option<T>> {
    let result = match job.as_ref()?.try_recv() {
        Ok(value) => Some(value),
        Err(TryRecvError::Disconnected) => None,
        Err(TryRecvError::Empty) => return None,
    };
    *job = None;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A guest can finish a manual check without opting into automatic checks.
    #[cfg(feature = "experimental-host-pane")]
    #[test]
    fn embedded_tick_collects_manual_completion() {
        let mut app = crate::PcbApp::default();
        app.embedded_example = true;
        let (sender, receiver) = std::sync::mpsc::channel();
        app.updater.checking = Some(receiver);
        sender.send(Ok(Check::NoStable)).unwrap();
        app.update_tick(&Context::default());
        assert!(app.updater.checking.is_none());
        assert!(matches!(app.updater.check, Some(Ok(Check::NoStable))));
    }

    /// A transient automatic check failure keeps a known offer and retries sooner.
    #[test]
    fn background_failure_preserves_the_offer_until_a_successful_check() {
        let mut updater = Updater { automatic_check: true, ..Updater::default() };
        updater.test_offer();
        updater.finish_check(Err("offline".to_owned()));
        assert_eq!(updater.available_version(), Some("9.0.0"));
        assert!(updater.next_check.is_some_and(|next| next.saturating_duration_since(Instant::now()) <= RETRY_INTERVAL));
        updater.finish_check(Ok(Check::NoStable));
        assert!(updater.available_version().is_none());
        assert!(updater.next_check.is_some_and(|next| next.saturating_duration_since(Instant::now()) > RETRY_INTERVAL));
    }
}
