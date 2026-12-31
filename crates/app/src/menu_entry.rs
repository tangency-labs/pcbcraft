//! The optional per-user application menu entry of the Linux AppImage.
//!
//! PCBcraft writes one desktop entry into the user's `applications` folder. It starts the
//! AppImage by its absolute path and uses a private copy of the icon, so it keeps working after
//! the session that added it ends. PCBcraft recognises its own entry by a marker key and never
//! changes or removes an entry that a package or another tool installed.

use crate::dialog_target;
use egui::Context;
use pcbcraft_chrome::{controls::named_button, shell};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

/// The desktop entry's file name. It matches [`crate::APP_ID`], which the windows report as
/// their Wayland app ID and X11 class, so the launcher and the running window share one icon.
const ENTRY_FILE: &str = "io.tangencylabs.pcbcraft.desktop";
/// The key that marks an entry PCBcraft wrote. Entries without it are never changed.
const MARKER: &str = "X-PCBcraft-AppImage=true";
/// The packaged entry, so the menu shows the same name, comment and categories as the packages.
const TEMPLATE: &str = include_str!("../../../packaging/linux/io.tangencylabs.pcbcraft.desktop");
const ICON: &[u8] = include_bytes!("../assets/icon/io.tangencylabs.pcbcraft.svg");
const ICON_FILE: &str = "io.tangencylabs.pcbcraft.svg";

pub(crate) const TITLE: &str = "Application Menu";
pub(crate) const CLOSE: &str = dialog_target!("menu_entry", "close");

/// The XDG data folders that hold menu entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Folders {
    /// `$XDG_DATA_HOME`: its `applications` folder holds the user's entries and our icon copy.
    data_home: PathBuf,
    /// `$XDG_DATA_DIRS`: entries there come from packages and are only read.
    data_dirs: Vec<PathBuf>,
}

impl Folders {
    /// Folders at known places, for tests.
    #[cfg(test)]
    pub(crate) fn new(data_home: PathBuf, data_dirs: Vec<PathBuf>) -> Self {
        Self { data_home, data_dirs }
    }

    /// Read the XDG Base Directory variables with their standard defaults. Relative values are
    /// ignored, as the specification requires. `None` when no absolute data home is known.
    #[cfg(all(target_os = "linux", not(test)))]
    fn from_env() -> Option<Self> {
        let absolute = |value: std::ffi::OsString| Some(PathBuf::from(value)).filter(|path| path.is_absolute());
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .and_then(absolute)
            .or_else(|| std::env::var_os("HOME").and_then(absolute).map(|home| home.join(".local/share")))?;
        let dirs = std::env::var_os("XDG_DATA_DIRS").filter(|dirs| !dirs.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        Some(Self { data_home, data_dirs: std::env::split_paths(&dirs).filter(|dir| dir.is_absolute()).collect() })
    }

    fn applications(&self) -> PathBuf {
        self.data_home.join("applications")
    }

    fn entry(&self) -> PathBuf {
        self.applications().join(ENTRY_FILE)
    }

    fn icon(&self) -> PathBuf {
        self.data_home.join("pcbcraft").join("appimage").join(ICON_FILE)
    }
}

/// What the application menu holds for PCBcraft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Status {
    /// No entry starts PCBcraft.
    Missing,
    /// PCBcraft's entry starts this AppImage.
    Current,
    /// PCBcraft's entry starts another path, recorded in `image` when it reads, or is an older copy.
    Outdated { image: Option<PathBuf> },
    /// A package or another tool provides this entry. PCBcraft leaves it unchanged.
    Foreign(PathBuf),
}

/// Classify the menu for `image`. PCBcraft's own entry wins, so it can always be updated or
/// removed. Otherwise a package entry with the same name, or a user entry that names PCBcraft's
/// window class (as AppImage integration tools write), counts as foreign. An unreadable entry or a
/// dangling link at PCBcraft's file name is foreign too: it is never overwritten.
pub(crate) fn status(folders: &Folders, image: &Path) -> Status {
    let own = folders.entry();
    match fs::read_to_string(&own) {
        Ok(text) if is_own(&text) => {
            return match entry_text(folders, image) {
                Ok(expected) if expected == text => Status::Current,
                _ => Status::Outdated { image: try_exec(&text) },
            };
        }
        Ok(_) => return Status::Foreign(own),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Status::Foreign(own),
        Err(_) if fs::symlink_metadata(&own).is_ok() => return Status::Foreign(own),
        Err(_) => {}
    }
    if let Some(package) = folders.data_dirs.iter().map(|dir| dir.join("applications").join(ENTRY_FILE)).find(|path| path.exists()) {
        return Status::Foreign(package);
    }
    // shortcut: only the top level of the user's applications folder is scanned; entries in
    // subfolders are rare for AppImage tools. Scan them too if a tool is found to use them.
    let class = format!("StartupWMClass={}", crate::APP_ID);
    let other = fs::read_dir(folders.applications()).into_iter().flatten().flatten().map(|entry| entry.path()).find(|path| {
        path.extension().is_some_and(|extension| extension == "desktop")
            && fs::read_to_string(path).is_ok_and(|text| text.lines().any(|line| line.trim() == class))
    });
    other.map_or(Status::Missing, Status::Foreign)
}

/// Write the icon and the entry for `image`, replacing only an entry PCBcraft wrote.
pub(crate) fn install(folders: &Folders, image: &Path) -> Result<(), String> {
    if let Status::Foreign(path) = status(folders, image) {
        return Err(format!("{} belongs to a package or another tool, so PCBcraft left it unchanged.", path.display()));
    }
    let text = entry_text(folders, image)?;
    write_replacing(&folders.icon(), ICON)?;
    write_replacing(&folders.entry(), text.as_bytes())
}

/// Remove PCBcraft's entry and its icon copy. Any other entry is left in place. Once the entry is
/// gone the removal succeeds; an icon copy that cannot be deleted is named in the returned message,
/// so the user can delete it by hand.
pub(crate) fn remove(folders: &Folders) -> Result<String, String> {
    let entry = folders.entry();
    let text = fs::read_to_string(&entry).map_err(|error| format!("Could not read {}: {error}", entry.display()))?;
    if !is_own(&text) {
        return Err(format!("{} belongs to a package or another tool, so PCBcraft left it unchanged.", entry.display()));
    }
    fs::remove_file(&entry).map_err(|error| format!("Could not remove {}: {error}", entry.display()))?;
    let removed = "PCBcraft was removed from your application menu.";
    let icon = folders.icon();
    Ok(match fs::remove_file(&icon) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => format!("{removed} Could not remove the menu icon {}: {error}", icon.display()),
        _ => removed.to_owned(),
    })
}

/// Whether an entry carries PCBcraft's marker line.
fn is_own(text: &str) -> bool {
    text.lines().any(|line| line.trim() == MARKER)
}

/// The packaged entry with `Exec`, `TryExec` and `Icon` pointing at this image and the icon copy,
/// plus the marker. `TryExec` hides the entry if the image is moved or deleted. Paths that are not
/// UTF-8 or that hold control characters cannot be written into an entry and are refused. An image
/// path with `=` or `%` is refused too: the specification forbids `=` in the program path, and
/// GLib looks the program up before it turns `%%` back into `%`, so the entry would not load.
fn entry_text(folders: &Folders, image: &Path) -> Result<String, String> {
    let image = entry_path(image).and_then(|text| if text.contains(['=', '%']) { Err(unwritable(image)) } else { Ok(text) })?;
    let icon_path = folders.icon();
    let icon = entry_path(&icon_path)?;
    let mut text = String::with_capacity(TEMPLATE.len() + 2 * image.len() + icon.len() + MARKER.len());
    for line in TEMPLATE.lines() {
        if line.starts_with("Exec=") {
            text.push_str(&format!("Exec={} %f\nTryExec={}\n", escape_value(&quote_argument(image)), escape_value(image)));
        } else if line.starts_with("Icon=") {
            text.push_str(&format!("Icon={}\n", escape_value(icon)));
        } else {
            text.push_str(line);
            text.push('\n');
        }
    }
    text.push_str(MARKER);
    text.push('\n');
    Ok(text)
}

/// A path as entry text: UTF-8 with no control characters.
fn entry_path(path: &Path) -> Result<&str, String> {
    path.to_str().filter(|text| !text.chars().any(char::is_control)).ok_or_else(|| unwritable(path))
}

/// The refusal for a path that cannot be written into a working entry.
fn unwritable(path: &Path) -> String {
    format!("{} cannot be written into a menu entry. Rename the folder or file and try again.", path.display())
}

/// Quote one `Exec` argument as the Desktop Entry specification requires: double quotes, a
/// backslash before `"`, `` ` ``, `$` and `\`, and `%` doubled so it is not a field code.
fn quote_argument(argument: &str) -> String {
    let mut quoted = String::with_capacity(argument.len() + 2);
    quoted.push('"');
    for c in argument.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// Escape a string value: readers turn `\\` back into one backslash before anything else.
fn escape_value(value: &str) -> String {
    value.replace('\\', "\\\\")
}

/// The image an entry's `TryExec` names, undoing [`escape_value`].
fn try_exec(text: &str) -> Option<PathBuf> {
    let value = text.lines().find_map(|line| line.strip_prefix("TryExec="))?;
    let mut path = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        path.push(if c == '\\' { chars.next().unwrap_or('\\') } else { c });
    }
    Some(PathBuf::from(path))
}

/// Write `bytes` through a temporary file in the same folder, then rename it over `path`, so a
/// menu never reads a half-written entry. The file is readable by everyone and owned by the user.
fn write_replacing(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let error = |error: io::Error| format!("Could not write {}: {error}", path.display());
    let folder = path.parent().ok_or_else(|| format!("{} has no parent folder.", path.display()))?;
    fs::create_dir_all(folder).map_err(error)?;
    let mut staged = tempfile::NamedTempFile::new_in(folder).map_err(error)?;
    staged.write_all(bytes).map_err(error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged.as_file().set_permissions(fs::Permissions::from_mode(0o644)).map_err(error)?;
    }
    staged.persist(path).map_err(|persist| error(persist.error))?;
    Ok(())
}

/// The running AppImage and its menu folders, the startup offer and the dialog's last result.
#[derive(Debug, Default)]
pub(crate) struct MenuEntry {
    /// Set only when PCBcraft runs from a verified AppImage with a known data home.
    target: Option<(PathBuf, Folders)>,
    /// The startup offer was considered in this run.
    offered: bool,
    /// The dialog was opened by the startup offer, which can be declined for good.
    first_launch: bool,
    status: Option<Status>,
    message: Option<Result<String, String>>,
}

/// What the dialog asks the app to do with the decline preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// Leave the preference as it is.
    Keep,
    /// Do not offer the entry at startup again.
    Stop,
}

impl MenuEntry {
    /// Find the running AppImage. Other builds, and tests, get no target and never offer.
    pub(crate) fn detect() -> Self {
        #[cfg(all(target_os = "linux", not(test)))]
        if let (Some(image), Some(folders)) = (crate::desktop_update::running_appimage(), Folders::from_env()) {
            return Self::with_target(image, folders);
        }
        Self::default()
    }

    /// A state for `image` with explicit folders.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn with_target(image: PathBuf, folders: Folders) -> Self {
        Self { target: Some((image, folders)), ..Self::default() }
    }

    /// Whether Help offers the dialog: only a running AppImage can add itself.
    pub(crate) fn available(&self) -> bool {
        self.target.is_some()
    }

    /// Once per run, whether to open the startup offer: when `enabled` and the menu has no entry.
    pub(crate) fn take_startup_offer(&mut self, enabled: bool) -> bool {
        if self.offered || !enabled {
            return false;
        }
        let Some((image, folders)) = &self.target else { return false };
        self.offered = true;
        let missing = status(folders, image) == Status::Missing;
        if missing {
            self.open(true);
        }
        missing
    }

    /// Read the menu again and clear the last result before the dialog opens.
    pub(crate) fn open(&mut self, first_launch: bool) {
        self.first_launch = first_launch;
        self.message = None;
        self.refresh();
    }

    fn refresh(&mut self) {
        self.status = self.target.as_ref().map(|(image, folders)| status(folders, image));
    }

    /// Draw the dialog. Returns whether it closed, and whether the startup offer should stop.
    /// File writes are two small files in the user's data folder, done on the UI thread.
    pub(crate) fn show(&mut self, ctx: &Context) -> (bool, Offer) {
        let Some((image, folders)) = self.target.clone() else { return (true, Offer::Keep) };
        let mut action = None;
        let mut close = false;
        let mut offer = Offer::Keep;
        let closing = shell::dialog(ctx, "menu_entry", TITLE, |ui| {
            match &self.status {
                Some(Status::Missing) | None => {
                    ui.label("Add PCBcraft to your application menu to start this AppImage from the launcher.");
                }
                Some(Status::Current) => {
                    ui.label("PCBcraft is in your application menu and starts this AppImage.");
                }
                Some(Status::Outdated { image: Some(old) }) if *old != image => {
                    ui.label(format!("The application menu entry starts {}. Update it to start this AppImage.", old.display()));
                }
                Some(Status::Outdated { .. }) => {
                    ui.label("The application menu entry is from an older PCBcraft. Update it to start this AppImage.");
                }
                Some(Status::Foreign(path)) => {
                    ui.label(format!(
                        "{} already adds PCBcraft to the menu. It belongs to a package or another tool, so PCBcraft leaves it unchanged.",
                        path.display()
                    ));
                }
            }
            ui.add(egui::Label::new(shell::dim(format!("This AppImage: {}", image.display()))).wrap());
            let write = match self.status {
                Some(Status::Missing) | None => Some(("Add to Menu", dialog_target!("menu_entry", "add"))),
                Some(Status::Outdated { .. }) => Some(("Update Menu Entry", dialog_target!("menu_entry", "update"))),
                _ => None,
            };
            if write.is_some() {
                ui.add(egui::Label::new("The launcher runs whatever file is at this path. Keep the AppImage in a folder only you or a trusted administrator can change.").wrap());
            }
            match &self.message {
                Some(Ok(message)) => {
                    ui.label(message);
                }
                Some(Err(error)) => {
                    ui.label(format!("Could not change the application menu. {error}"));
                }
                None => {}
            }
            ui.horizontal(|ui| {
                if let Some((label, target)) = write
                    && named_button(ui, true, label, target).clicked()
                {
                    action = Some(true);
                }
                if matches!(self.status, Some(Status::Current | Status::Outdated { .. }))
                    && named_button(ui, true, "Remove from Menu", dialog_target!("menu_entry", "remove")).clicked()
                {
                    action = Some(false);
                }
                if self.first_launch
                    && matches!(self.status, Some(Status::Missing))
                    && named_button(ui, true, "Don’t Ask Again", dialog_target!("menu_entry", "decline")).clicked()
                {
                    offer = Offer::Stop;
                    close = true;
                }
                let label = if self.first_launch && matches!(self.status, Some(Status::Missing)) { "Not Now" } else { "Close" };
                close |= named_button(ui, true, label, CLOSE).clicked();
            });
        });
        match action {
            Some(true) => {
                self.message = Some(install(&folders, &image).map(|()| "PCBcraft is now in your application menu.".to_owned()));
            }
            Some(false) => {
                let removed = remove(&folders);
                // A user who removed the entry has chosen not to have one: do not offer it again.
                if removed.is_ok() {
                    offer = Offer::Stop;
                }
                self.message = Some(removed);
            }
            None => {}
        }
        if action.is_some() {
            self.first_launch = false;
            self.refresh();
        }
        (closing || close, offer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A user data folder and one package data folder in a temporary home.
    fn folders(root: &Path) -> Folders {
        Folders::new(root.join("home/.local/share"), vec![root.join("usr/share")])
    }

    /// A file with `text`, creating its folder.
    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// The entry starts the image by its absolute path, is hidden when the image is gone, uses
    /// the icon copy and the window class, and names nothing in the temporary AppImage folder.
    #[test]
    fn adding_writes_an_entry_that_starts_the_image_by_its_path() {
        let root = tempfile::tempdir().unwrap();
        let folders = folders(root.path());
        let image = root.path().join("Apps/PCBcraft.AppImage");
        assert_eq!(status(&folders, &image), Status::Missing);
        install(&folders, &image).unwrap();
        let text = fs::read_to_string(folders.entry()).unwrap();
        // Windows temporary folders hold backslashes, which the entry escapes.
        let image_text = image.to_str().unwrap();
        assert!(text.contains(&format!("\nExec={} %f\n", escape_value(&quote_argument(image_text)))), "{text}");
        assert_eq!(try_exec(&text), Some(image.clone()), "{text}");
        assert!(text.contains(&format!("\nIcon={}\n", escape_value(folders.icon().to_str().unwrap()))), "{text}");
        assert!(text.contains("\nStartupWMClass=io.tangencylabs.pcbcraft\n"), "{text}");
        assert!(text.contains("\nName=PCBcraft\n") && text.ends_with("X-PCBcraft-AppImage=true\n"), "{text}");
        assert_eq!(text.matches("Exec=").count(), 2, "one Exec and one TryExec: {text}");
        assert!(!text.contains("APPDIR") && !text.contains("pcbcraft-appimage-"), "{text}");
        assert_eq!(fs::read(folders.icon()).unwrap(), ICON);
        assert_eq!(status(&folders, &image), Status::Current);
    }

    /// Spaces, quotes, `$`, `` ` ``, `%` and backslashes reach the launcher unchanged.
    #[test]
    fn exec_quotes_reserved_characters_as_the_specification_requires() {
        let image = r#"/opt/My Apps/a"b$c`d%e\f.AppImage"#;
        assert_eq!(escape_value(&quote_argument(image)), r#""/opt/My Apps/a\\"b\\$c\\`d%%e\\\\f.AppImage""#);
        assert_eq!(try_exec(&format!("TryExec={}\n", escape_value(image))), Some(PathBuf::from(image)));
        let root = tempfile::tempdir().unwrap();
        let error = install(&folders(root.path()), Path::new("/opt/line\nbreak.AppImage")).unwrap_err();
        assert!(error.contains("cannot be written into a menu entry"), "{error}");
        assert!(!folders(root.path()).entry().exists());
    }

    /// The specification forbids `=` in the program path, and GLib looks the program up before it
    /// turns `%%` back into `%`, so such an image path is refused and nothing is written.
    #[test]
    fn an_image_path_with_equals_or_percent_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let folders = folders(root.path());
        for image in ["/opt/a=b/PCBcraft.AppImage", "/opt/100%/PCBcraft.AppImage"] {
            let error = install(&folders, Path::new(image)).unwrap_err();
            assert!(error.contains("cannot be written into a menu entry"), "{image}: {error}");
            assert!(!folders.entry().exists() && !folders.icon().exists(), "{image}");
        }
    }

    /// A dangling link at PCBcraft's file name belongs to someone else: it is neither replaced nor
    /// removed.
    #[cfg(unix)]
    #[test]
    fn a_dangling_link_at_the_entry_name_is_left_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let folders = folders(root.path());
        let target = root.path().join("elsewhere/io.tangencylabs.pcbcraft.desktop");
        fs::create_dir_all(folders.applications()).unwrap();
        std::os::unix::fs::symlink(&target, folders.entry()).unwrap();
        let image = root.path().join("PCBcraft.AppImage");
        assert_eq!(status(&folders, &image), Status::Foreign(folders.entry()));
        assert!(install(&folders, &image).unwrap_err().contains("left it unchanged"));
        assert!(remove(&folders).is_err());
        assert_eq!(fs::read_link(folders.entry()).unwrap(), target);
    }

    /// When only the icon copy cannot be deleted, the entry is still gone: removal reports success
    /// and names the icon left behind, so the startup offer stops and the user knows what to delete.
    /// A folder at the icon's path makes the deletion fail for every user, root included.
    #[test]
    fn removal_succeeds_when_only_the_icon_copy_stays() {
        let root = tempfile::tempdir().unwrap();
        let folders = folders(root.path());
        let image = root.path().join("PCBcraft.AppImage");
        install(&folders, &image).unwrap();
        fs::remove_file(folders.icon()).unwrap();
        fs::create_dir(folders.icon()).unwrap();
        let removed = remove(&folders);
        let icon = folders.icon().display().to_string();
        assert!(removed.as_ref().is_ok_and(|message| message.contains("menu icon") && message.contains(&icon)), "{removed:?}");
        assert!(!folders.entry().exists());
        assert_eq!(status(&folders, &image), Status::Missing);
    }

    /// Moving the image makes the entry outdated; updating it points the entry at the new path.
    #[test]
    fn a_moved_image_can_update_and_remove_its_entry() {
        let root = tempfile::tempdir().unwrap();
        let folders = folders(root.path());
        let old = root.path().join("Downloads/PCBcraft.AppImage");
        let moved = root.path().join("Apps/PCBcraft.AppImage");
        install(&folders, &old).unwrap();
        assert_eq!(status(&folders, &moved), Status::Outdated { image: Some(old) });
        install(&folders, &moved).unwrap();
        assert_eq!(status(&folders, &moved), Status::Current);
        remove(&folders).unwrap();
        assert!(!folders.entry().exists() && !folders.icon().exists());
        assert_eq!(status(&folders, &moved), Status::Missing);
    }

    /// Package entries, unmarked user entries and other tools' PCBcraft entries are never
    /// written over or removed, byte for byte.
    #[test]
    fn package_and_third_party_entries_are_left_unchanged() {
        let image = Path::new("/opt/PCBcraft.AppImage");
        let cases: [(&str, &str); 3] = [
            ("usr/share/applications/io.tangencylabs.pcbcraft.desktop", "[Desktop Entry]\nExec=pcbcraft\n"),
            ("home/.local/share/applications/io.tangencylabs.pcbcraft.desktop", "[Desktop Entry]\nExec=/usr/local/bin/pcbcraft\n"),
            (
                "home/.local/share/applications/appimagekit_0123-PCBcraft.desktop",
                "[Desktop Entry]\nExec=/opt/other.AppImage\nStartupWMClass=io.tangencylabs.pcbcraft\n",
            ),
        ];
        for (relative, original) in cases {
            let root = tempfile::tempdir().unwrap();
            let folders = folders(root.path());
            let path = root.path().join(relative);
            put(&path, original);
            assert_eq!(status(&folders, image), Status::Foreign(path.clone()), "{relative}");
            assert!(install(&folders, image).unwrap_err().contains("left it unchanged"), "{relative}");
            assert_eq!(fs::read_to_string(&path).unwrap(), original, "{relative}");
            if path == folders.entry() {
                assert!(remove(&folders).is_err(), "{relative}");
                assert_eq!(fs::read_to_string(&path).unwrap(), original, "{relative}");
            } else {
                assert!(!folders.entry().exists(), "{relative}");
            }
        }
    }

    /// Other applications' entries in the same folder survive adding and removing PCBcraft's.
    #[test]
    fn other_applications_entries_survive_add_and_remove() {
        let root = tempfile::tempdir().unwrap();
        let folders = folders(root.path());
        let other = folders.applications().join("org.example.Editor.desktop");
        put(&other, "[Desktop Entry]\nName=Editor\nStartupWMClass=org.example.Editor\n");
        let image = root.path().join("PCBcraft.AppImage");
        install(&folders, &image).unwrap();
        remove(&folders).unwrap();
        assert!(other.exists());
    }

    /// The startup offer opens once per run, only when enabled and when the menu has no entry.
    #[test]
    fn the_startup_offer_opens_once_and_only_for_a_missing_entry() {
        let root = tempfile::tempdir().unwrap();
        let folders = folders(root.path());
        let image = root.path().join("PCBcraft.AppImage");
        assert!(!MenuEntry::default().take_startup_offer(true));
        assert!(!MenuEntry::with_target(image.clone(), folders.clone()).take_startup_offer(false));
        let mut entry = MenuEntry::with_target(image.clone(), folders.clone());
        assert!(entry.take_startup_offer(true));
        assert!(!entry.take_startup_offer(true));
        install(&folders, &image).unwrap();
        assert!(!MenuEntry::with_target(image, folders).take_startup_offer(true));
    }
}
