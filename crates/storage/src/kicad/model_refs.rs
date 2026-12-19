//! Bounded native model identity lookup for a selected KiCad board.

use pcbcraft_engine::{
    board::footprint_assets::{Asset, MediaType, Storage, is_portable_path},
    kicad_import::board::{MAX_STEP_BYTES, ModelFile},
    library::parts::MAX_MODEL_BYTES,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

const TOTAL_HASH_BUDGET: u64 = pcbcraft_engine::kicad_import::board::MAX_MODEL_SOURCE_BYTES as u64;

/// Most chosen model folders searched for one import or reopened project.
pub const MAX_DIRECTORIES: usize = 8;

/// Most trailing parts of an absolute reference that are looked up inside a chosen folder.
const MAX_TRAILING_PARTS: usize = 8;

/// One bounded source context per board. Only explicit embedding can consult custom directory aliases.
pub(super) struct ModelFiles {
    folder: Option<PathBuf>,
    known: BTreeMap<String, Option<Asset>>,
    directories: Option<BTreeMap<String, PathBuf>>,
    remaining: u64,
    sizes: BTreeMap<String, u64>,
    steps: BTreeMap<String, Arc<[u8]>>,
}

impl ModelFiles {
    pub(super) fn new(board: &Path) -> Self {
        let folder = board.canonicalize().ok().and_then(|path| path.parent().map(Path::to_path_buf));
        Self { folder, sizes: BTreeMap::new(), steps: BTreeMap::new(), directories: None, known: BTreeMap::new(), remaining: TOTAL_HASH_BUDGET }
    }

    /// Never expand arbitrary environment variables or follow paths outside the selected roots.
    pub(super) fn lookup(&mut self, source: &str, embed: Option<&super::ModelOptions>) -> Option<ModelFile> {
        let source = source.replace('\\', "/");
        let directories = embed.map_or(&[][..], |o| &o.directories);
        let spellings = spellings(&source);
        let copy = embed.is_some_and(|o| o.embed) && spellings.iter().any(|source| is_step(source));
        let key = source.strip_prefix("${KIPRJMOD}/").unwrap_or(&source);
        if !copy && let Some(found) = self.known.get(key) {
            return found.clone().map(ModelFile::Reference);
        }
        let mut places = Vec::new();
        for spelling in spellings.iter().filter(|source| !copy || is_step(source)) {
            places.extend(self.locations(spelling, directories, copy, None));
        }
        if copy {
            return places.iter().find_map(|(root, relative)| {
                let (file, size) = open_model(root, relative, self.remaining.min(MAX_STEP_BYTES as u64), None)?;
                let data = read_model(file, size, &mut self.remaining, None)?;
                data.trim_ascii_start().starts_with(b"ISO-10303-21;").then_some(ModelFile::Step(data))
            });
        }
        let asset = places.iter().find_map(|(root, relative)| self.identify(root, relative, key));
        self.known.insert(key.into(), asset.clone());
        asset.map(ModelFile::Reference)
    }

    /// Where a model may be, as roots and the paths to open inside them, in the order to try.
    ///
    /// The chosen directories come first for stock variables, followed by KiCad's settings and
    /// the process environment, so a personal folder can sit beside the stock library. Project
    /// files never leave the board's folder. An absolute path is never followed as written: only
    /// its trailing parts are looked up inside the chosen directories, longest first, which also
    /// finds a library that moved or that another computer mounts elsewhere.
    fn locations(&mut self, source: &str, directories: &[PathBuf], custom: bool, deadline: Option<Instant>) -> Vec<(PathBuf, String)> {
        let chosen = |relatives: &[String], deadline: Option<Instant>| {
            let roots: Vec<_> = directories
                .iter()
                .take(MAX_DIRECTORIES)
                .filter(|root| root.is_absolute() && !expired(deadline))
                .filter_map(|root| root.canonicalize().ok())
                .collect();
            relatives.iter().flat_map(|relative| roots.iter().map(move |root| (root.clone(), relative.clone()))).collect::<Vec<_>>()
        };
        if let Some(relative) = source.strip_prefix("${KIPRJMOD}/") {
            return self.folder.clone().filter(|_| is_contained(relative)).map(|root| (root, relative.to_owned())).into_iter().collect();
        }
        if let Some((name, relative)) = source.strip_prefix("${").and_then(|s| s.split_once("}/")) {
            let stock = pcbcraft_engine::kicad_import::board::stock_model_path(source).is_some();
            if !(stock || custom) || !is_contained(relative) {
                return Vec::new();
            }
            let mut places = if stock { chosen(&[relative.to_owned()], deadline) } else { Vec::new() };
            let configured = self
                .directories
                .get_or_insert_with(|| super::model_dirs::discover(deadline))
                .get(name)
                .cloned()
                .or_else(|| if stock { std::env::var_os(name).map(PathBuf::from) } else { None })
                .filter(|root| root.is_absolute() && !expired(deadline))
                .and_then(|root| root.canonicalize().ok());
            places.extend(configured.map(|root| (root, relative.to_owned())));
            return places;
        }
        if is_absolute(source) {
            let parts: Vec<_> = source.split('/').filter(|part| !part.is_empty()).collect();
            let first = parts.len().saturating_sub(MAX_TRAILING_PARTS);
            let tails: Vec<_> = (first..parts.len()).map(|start| parts[start..].join("/")).filter(|tail| is_contained(tail)).collect();
            return chosen(&tails, deadline);
        }
        if !is_contained(source) {
            return Vec::new();
        }
        let mut places: Vec<_> = self.folder.clone().map(|root| (root, source.to_owned())).into_iter().collect();
        places.extend(chosen(&[source.to_owned()], deadline));
        places
    }

    /// Content addresses keep stock assets distinct from same-named local files.
    fn identify(&mut self, root: &Path, relative: &str, key: &str) -> Option<Asset> {
        let ext = Path::new(relative).extension()?.to_str()?.to_ascii_lowercase();
        let media_type = match ext.as_str() {
            "step" | "stp" => MediaType::Step,
            "wrl" | "vrml" => MediaType::Vrml,
            "idf" | "emn" => MediaType::Idf,
            _ => return None,
        };
        let (file, size) = open_model(root, relative, self.remaining, None)?;
        let bytes = read_model(file, size, &mut self.remaining, None)?;
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let path = if key == relative && is_portable_path(relative) { relative.into() } else { format!("models/assets/{sha256}.{ext}") };
        let id = format!("model-{:x}", Sha256::digest(key.as_bytes()));
        self.sizes.insert(sha256.clone(), size);
        if media_type == MediaType::Step && size <= MAX_STEP_BYTES as u64 {
            self.steps.entry(sha256.clone()).or_insert_with(|| bytes.into());
        }
        Some(Asset { id: id[..38].into(), sha256, media_type, storage: Storage::LibraryRelative, path })
    }

    pub(super) fn attach(self, project: &mut Arc<pcbcraft_engine::Project>) {
        if self.sizes.is_empty() {
            return;
        }
        let project = Arc::make_mut(project);
        project.pin_imported_models(self.sizes);
        for (digest, bytes) in self.steps {
            project.cache_linked_step(&digest, bytes);
        }
    }

    #[cfg(test)]
    fn resolve(&mut self, source: &str) -> Option<Asset> {
        match self.lookup(source, None)? {
            ModelFile::Reference(a) => Some(a),
            _ => None,
        }
    }
}

/// The files that can supply a reference, best first. Boards from KiCad 9 and older name stock
/// parts by their VRML file, while the library shipped with KiCad 10.0.9 holds STEP files of the
/// same names only. STEP is also the geometry the 3D view can draw.
fn spellings(source: &str) -> Vec<String> {
    let vrml = source.len().checked_sub(4).filter(|&end| source.get(end..).is_some_and(|ext| ext.eq_ignore_ascii_case(".wrl")));
    vrml.into_iter().flat_map(|end| [".step", ".stp"].map(|ext| format!("{}{ext}", &source[..end]))).chain([source.to_owned()]).collect()
}

/// Whether a reference with `/` separators names a place from the root of a disk or share.
fn is_absolute(source: &str) -> bool {
    source.starts_with('/') || source.as_bytes().get(1..3) == Some(b":/")
}

/// Whether a path can only name something below the folder it is opened in.
fn is_contained(relative: &str) -> bool {
    relative.len() <= 2048
        && !relative.split('/').any(|part| matches!(part, "" | "." | "..") || part.contains([':', '$']) || part.chars().any(char::is_control))
}

fn is_step(source: &str) -> bool {
    Path::new(source).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("step") || ext.eq_ignore_ascii_case("stp"))
}

struct Readers {
    general: AtomicUsize,
    project_only: AtomicUsize,
}

impl Readers {
    const fn new() -> Self {
        Self { general: AtomicUsize::new(0), project_only: AtomicUsize::new(0) }
    }

    fn reserve(&'static self, sources: &mut std::collections::BTreeSet<(String, String, u64)>) -> Option<ReaderPermit> {
        ReaderPermit::acquire(&self.general, 2).or_else(|| {
            // Keep a separate slot for project-relative files when configured shares stall.
            sources.retain(|(source, _, _)| {
                let source = source.replace('\\', "/");
                !(source.starts_with("${") || is_absolute(&source)) || source.starts_with("${KIPRJMOD}/")
            });
            if sources.is_empty() {
                return None;
            }
            ReaderPermit::acquire(&self.project_only, 1)
        })
    }
}

struct ReaderPermit(&'static AtomicUsize);

impl ReaderPermit {
    fn acquire(counter: &'static AtomicUsize, limit: usize) -> Option<Self> {
        counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < limit).then_some(n + 1)).ok().map(|_| Self(counter))
    }
}

impl Drop for ReaderPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Recheck linked STEP geometry on an explicit open, never during thumbnail generation.
pub fn restore_links(project: &mut Arc<pcbcraft_engine::Project>, path: &Path, directories: &[PathBuf]) {
    let mut sources = project.linked_step_sources();
    if sources.is_empty() {
        return;
    }
    let path = path.to_owned();
    let directories = directories.to_vec();
    // A disconnected network mount can block even canonicalization. Bound both the
    // wait and the number of outstanding readers. No reader retains a project.
    static READERS: Readers = Readers::new();
    let Some(permit) = READERS.reserve(&mut sources) else {
        return;
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let _worker = std::thread::Builder::new().name("linked-step".into()).spawn(move || {
        let _permit = permit;
        if Instant::now() >= deadline {
            return;
        }
        let mut files = ModelFiles::new(&path);
        if Instant::now() >= deadline {
            return;
        }
        if path.is_dir() && Instant::now() < deadline {
            files.folder = path.canonicalize().ok();
        }
        let mut found = std::collections::BTreeSet::new();
        for (source, digest, size) in sources {
            if std::time::Instant::now() >= deadline {
                break;
            }
            let source = source.replace('\\', "/");
            if found.contains(&digest) || size > MAX_STEP_BYTES as u64 {
                continue;
            }
            let mut places = Vec::new();
            for spelling in spellings(&source).iter().filter(|source| is_step(source)) {
                places.extend(files.locations(spelling, &directories, false, Some(deadline)));
            }
            let bytes = places.iter().find_map(|(root, relative)| {
                let (file, actual) = open_model(root, relative, files.remaining, Some(deadline))?;
                let bytes = (size == actual).then(|| read_model(file, size, &mut files.remaining, Some(deadline))).flatten()?;
                (format!("{:x}", Sha256::digest(&bytes)) == digest).then_some(bytes)
            });
            if let Some(bytes) = bytes {
                if tx.send((digest.clone(), bytes)).is_err() {
                    break;
                }
                found.insert(digest);
            }
        }
    });
    while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now())
        && let Ok((digest, bytes)) = rx.recv_timeout(remaining)
    {
        Arc::make_mut(project).cache_linked_step(&digest, bytes.into());
    }
}

// A filesystem operation can outlive the open request. Recheck the deadline
// before starting another operation, including each chunk of a large file.
fn expired(deadline: Option<Instant>) -> bool {
    crate::bound::check_deadline(deadline).is_err()
}

/// Charge actual bytes, including failed or changing inputs.
fn read_model(mut file: File, size: u64, budget: &mut u64, deadline: Option<Instant>) -> Option<Vec<u8>> {
    if expired(deadline) {
        return None;
    }
    let mut data = vec![0; size as usize + 1];
    let mut offset = 0;
    while offset < data.len() {
        if expired(deadline) {
            return None;
        }
        let end = (offset + 65536).min(data.len());
        match file.read(&mut data[offset..end]) {
            Ok(0) => break,
            Ok(n) => {
                *budget = budget.saturating_sub(n as u64);
                offset += n;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    data.truncate(offset);
    (offset as u64 == size).then_some(data)
}

/// Check containment and size before reading any source bytes.
fn open_model(folder: &Path, relative: &str, budget: u64, deadline: Option<Instant>) -> Option<(File, u64)> {
    if expired(deadline) {
        return None;
    }
    let mut directory = crate::bound::Directory::open_until(folder, deadline).ok()?;
    let mut parts = relative.split('/');
    let name = parts.next_back()?;
    for part in parts {
        if expired(deadline) {
            return None;
        }
        directory = directory.child_until(part, deadline).ok()??;
    }
    if expired(deadline) {
        return None;
    }
    let file = directory.open_file_until(name, deadline).ok()??;
    if expired(deadline) {
        return None;
    }
    let metadata = file.metadata().ok()?;
    let limit = budget.min(MAX_MODEL_BYTES);
    if !metadata.is_file() || !(1..=limit).contains(&metadata.len()) {
        return None;
    }

    Some((file, metadata.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_lookup_stops_before_leaf_open_or_read() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("body.step");
        std::fs::write(&path, b"abc").unwrap();
        let (file, size) = open_model(root.path(), "body.step", 10, None).unwrap();
        let deadline = Some(Instant::now());
        let directory = crate::bound::Directory::open(root.path()).unwrap();
        let timed_out = std::io::ErrorKind::TimedOut;
        assert_eq!(crate::bound::Directory::open_until(root.path(), deadline).err().unwrap().kind(), timed_out);
        assert_eq!(directory.child_until("missing", deadline).err().unwrap().kind(), timed_out);
        assert_eq!(directory.open_file_until("body.step", deadline).unwrap_err().kind(), timed_out);
        assert!(open_model(root.path(), "body.step", 10, deadline).is_none());
        let mut budget = 10;
        assert!(read_model(file, size, &mut budget, deadline).is_none());
        assert_eq!(budget, 10);
    }

    #[test]
    fn blocked_stock_readers_leave_a_bounded_project_only_slot() {
        static POOL: Readers = Readers::new();
        let mut sources =
            ["${KICAD10_3DMODEL_DIR}/a.step", "${KIPRJMOD}/b.step", "c.step"].map(|path| (path.to_owned(), String::new(), 1)).into_iter().collect();
        let first = POOL.reserve(&mut sources).unwrap();
        let _second = POOL.reserve(&mut sources).unwrap();
        let _fallback = POOL.reserve(&mut sources).unwrap();
        assert_eq!(sources.len(), 2);
        assert!(sources.iter().all(|(path, _, _)| !path.contains("3DMODEL_DIR")));
        assert!(POOL.reserve(&mut sources).is_none());
        drop(first);
        assert!(POOL.reserve(&mut sources).is_some());
    }

    /// A board can mix stock and private directories without granting arbitrary variable access.
    #[test]
    fn configured_model_dirs_are_scoped_and_overridable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let board = root.join("demo.kicad_pcb");
        std::fs::write(&board, b"fixture").unwrap();
        for version in ["9.0", "10.0", "10.99"] {
            std::fs::create_dir(root.join(version)).unwrap();
        }
        let old = root.join("9.0");
        let new = root.join("10.0");
        let save = |folder: &Path, vars: serde_json::Value| {
            std::fs::write(folder.join("kicad_common.json"), serde_json::json!({"environment":{"vars":vars}}).to_string()).unwrap()
        };
        save(&old, serde_json::json!({"KICAD9_3DMODEL_DIR":old,"TEAM_3DMODEL_DIR":old,"OTHER":old}));
        save(&new, serde_json::json!({"KICAD9_3DMODEL_DIR":new,"BAD_3DMODEL_DIR":"relative"}));
        std::fs::write(root.join("10.99/kicad_common.json"), b"broken").unwrap();
        for (path, tag) in [(&old, "custom"), (&new, "stock")] {
            std::fs::write(path.join("part.step"), format!("ISO-10303-21; {tag}")).unwrap();
        }
        let mut files = ModelFiles::new(&board);
        let stock = "${KICAD9_3DMODEL_DIR}/part.step";

        assert!(super::super::model_dirs::read(root, Some(Instant::now())).is_empty());
        let dirs = super::super::model_dirs::read(root, None);
        assert_eq!(dirs.len(), 2);
        files.directories = Some(dirs);
        assert!(
            matches!(files.lookup(stock,None),Some(ModelFile::Reference(asset)) if asset.sha256==format!("{:x}",Sha256::digest(b"ISO-10303-21; stock")))
        );
        assert!(files.lookup("${TEAM_3DMODEL_DIR}/part.step", None).is_none());
        let mut lookup = |name: &str, directory: Option<PathBuf>| match files
            .lookup(name, Some(&super::super::ModelOptions { embed: true, directories: directory.into_iter().collect() }))
        {
            Some(ModelFile::Step(data)) => String::from_utf8(data).unwrap(),
            _ => String::new(),
        };
        assert_eq!(lookup(stock, None), "ISO-10303-21; stock");
        assert_eq!(lookup(stock, Some(old.clone())), "ISO-10303-21; custom");
        assert_eq!(lookup("${TEAM_3DMODEL_DIR}/part.step", Some(new)), "ISO-10303-21; custom");
        assert!(lookup("${OTHER}/part.step", Some(old)).is_empty());
    }

    /// A supplied root authorizes only stock variables and regular, bounded STEP files below it.
    #[test]
    fn stock_step_lookup_stays_within_the_chosen_directory() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("models");
        std::fs::create_dir(&root).unwrap();
        let board = directory.path().join("fixture.kicad_pcb");
        std::fs::write(&board, b"board").unwrap();
        let options = super::super::ModelOptions { embed: true, directories: vec![root.clone()] };
        let mut files = ModelFiles::new(&board);
        let bytes = b"ISO-10303-21; fixture";
        std::fs::write(directory.path().join("outside.step"), bytes).unwrap();
        std::fs::write(root.join("body 1.STEP"), bytes).unwrap();
        std::fs::write(root.join("other.step"), b"unrelated").unwrap();
        File::create(root.join("large.step")).unwrap().set_len(MAX_STEP_BYTES as u64 + 1).unwrap();
        let link = super::super::ModelOptions { embed: false, directories: vec![root.clone()] };
        assert!(files.lookup("${KICAD9_3DMODEL_DIR}/../outside.step", Some(&link)).is_none());
        File::create(root.join("huge.step")).unwrap().set_len(MAX_MODEL_BYTES + 1).unwrap();
        assert!(files.lookup("${KICAD9_3DMODEL_DIR}/huge.step", Some(&link)).is_none());
        let mut lookup = |name: &str| files.lookup(name, Some(&options));
        assert!(matches!(lookup(r"${KICAD_3DMODEL_DIR}\body 1.STEP"),Some(ModelFile::Step(data)) if data==bytes));
        for name in
            ["${OTHER}/body 1.STEP", "${KICAD9_3DMODEL_DIR}/../outside.step", "${KICAD9_3DMODEL_DIR}/other.step", "${KICAD9_3DMODEL_DIR}/large.step"]
        {
            assert!(lookup(name).is_none());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(directory.path().join("outside.step"), root.join("escape.step")).unwrap();
            assert!(lookup("${KICAD9_3DMODEL_DIR}/escape.step").is_none());
            std::fs::create_dir(root.join("nested")).unwrap();
            std::fs::write(root.join("nested/body.step"), bytes).unwrap();
            std::os::unix::fs::symlink(root.join("nested"), root.join("alias")).unwrap();
            assert!(lookup("${KICAD9_3DMODEL_DIR}/alias/body.step").is_none());
            assert!(lookup("${KICAD9_3DMODEL_DIR}/nested/body.step").is_some());
            for file in ["escape.step", "alias/body.step"] {
                assert!(files.lookup(&format!("${{KICAD9_3DMODEL_DIR}}/{file}"), Some(&link)).is_none());
            }
        }
    }

    #[test]
    fn model_locator_hashes_regular_project_files_and_refuses_parent_paths() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let project = dir.join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(dir.join("outside.step"), b"outside").unwrap();
        std::fs::write(project.join("inside.step"), b"model fixture").unwrap();
        let board = project.join("fixture.kicad_pcb");
        std::fs::write(&board, b"fixture").unwrap();
        let mut files = ModelFiles::new(&board);
        let asset = files.resolve("${KIPRJMOD}/inside.step").unwrap();
        assert_eq!(asset.sha256, format!("{:x}", Sha256::digest(b"model fixture")));
        assert_eq!(files.resolve("inside.step"), Some(asset));
        assert_eq!(files.remaining, TOTAL_HASH_BUDGET - 13);
        assert!(files.resolve("../outside.step").is_none());
        assert!(files.resolve("${KICAD10_3DMODEL_DIR}/outside.step").is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("outside.step"), project.join("link.step")).unwrap();
            assert!(files.resolve("link.step").is_none());
        }
    }

    /// Stock parts and a personal library live in separate folders, and boards often name the
    /// personal one by the absolute path it had on the computer that placed the part.
    #[test]
    fn several_chosen_folders_serve_stock_and_absolute_references() {
        let dir = tempfile::tempdir().unwrap();
        let (stock, mine, outside) = (dir.path().join("3dmodels"), dir.path().join("My Parts"), dir.path().join("elsewhere"));
        for (path, tag) in [
            (stock.join("Resistor_SMD.3dshapes/R.step"), "resistor"),
            (stock.join("shared.step"), "stock"),
            (mine.join("shared.step"), "mine"),
            (mine.join("usb/plug.step"), "plug"),
            (mine.join("plug.step"), "other plug"),
            (outside.join("secret.step"), "secret"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("ISO-10303-21; {tag}")).unwrap();
        }
        let board = dir.path().join("fixture.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let found = |source: &str, folders: &[&PathBuf]| {
            let directories: Vec<PathBuf> = folders.iter().map(|folder| (*folder).clone()).collect();
            // Linking and embedding must agree on the file.
            let mut files = ModelFiles::new(&board);
            files.directories = Some(BTreeMap::new());
            let linked = files.lookup(source, Some(&super::super::ModelOptions { embed: false, directories: directories.clone() }));
            let copied = files.lookup(source, Some(&super::super::ModelOptions { embed: true, directories }));
            match (linked, copied) {
                (None, None) => None,
                (Some(ModelFile::Reference(asset)), Some(ModelFile::Step(bytes))) => {
                    assert_eq!(asset.sha256, format!("{:x}", Sha256::digest(&bytes)), "{source}");
                    Some(String::from_utf8(bytes).unwrap().trim_start_matches("ISO-10303-21; ").to_owned())
                }
                _ => panic!("linking and embedding differ for {source}"),
            }
        };
        let both = [&mine, &stock];
        assert_eq!(found("${KICAD10_3DMODEL_DIR}/Resistor_SMD.3dshapes/R.step", &both).as_deref(), Some("resistor"));
        assert_eq!(found("${KICAD10_3DMODEL_DIR}/shared.step", &both).as_deref(), Some("mine"));
        // Boards from KiCad 9 and older name the VRML file that KiCad 10 no longer ships.
        assert_eq!(found("${KICAD9_3DMODEL_DIR}/Resistor_SMD.3dshapes/R.wrl", &both).as_deref(), Some("resistor"));
        assert_eq!(found("/home/someone/KiCad/My Parts/usb/plug.wrl", &both).as_deref(), Some("plug"));
        assert_eq!(found("${KICAD10_3DMODEL_DIR}/shared.step", &[&stock, &mine]).as_deref(), Some("stock"));
        // The longest matching tail wins, whatever the path was on the other computer.
        for source in ["/home/someone/KiCad/My Parts/usb/plug.step", "D:\\KiCad\\My Parts\\usb\\plug.step", "//server/parts/usb/plug.step"] {
            assert_eq!(found(source, &both).as_deref(), Some("plug"), "{source}");
        }
        assert_eq!(found("/old/place/plug.step", &both).as_deref(), Some("other plug"));
        // An absolute path is never opened where it points, and can't climb out of a folder.
        let secret = outside.join("secret.step").to_str().unwrap().to_owned();
        assert_eq!(found(&secret, &both), None);
        assert_eq!(found(&secret, &[]), None);
        assert_eq!(found("/parts/../elsewhere/secret.step", &both), None);
        assert_eq!(found("${KIPRJMOD}/shared.step", &both), None);
    }
}
