//! Bounded native model identity lookup for a selected KiCad board.

use pcbcraft_engine::{
    board::footprint_assets::{Asset, MediaType, Storage, is_portable_path},
    library::parts::MAX_MODEL_BYTES,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const TOTAL_HASH_BUDGET: u64 = 256 * 1024 * 1024;

/// A lookup only reads regular model files within the source board's directory. Repeated
/// footprint instances reuse the digest and the importer stores no model bytes.
pub(super) struct ModelFiles {
    folder: Option<PathBuf>,
    known: BTreeMap<String, Option<Asset>>,
    remaining: u64,
}

impl ModelFiles {
    pub(super) fn new(board: &Path) -> Self {
        let folder = board.canonicalize().ok().and_then(|path| path.parent().map(Path::to_path_buf));
        Self { folder, known: BTreeMap::new(), remaining: TOTAL_HASH_BUDGET }
    }

    /// Reuse the lookup result for the same portable project-relative locator.
    pub(super) fn resolve(&mut self, source: &str) -> Option<Asset> {
        let relative = source.strip_prefix("${KIPRJMOD}/").unwrap_or(source);
        if !is_portable_path(relative) {
            return None;
        }
        let folder = self.folder.as_ref()?;
        self.known.entry(relative.to_owned()).or_insert_with(|| model(folder, relative, &mut self.remaining)).clone()
    }
}

/// Hash one supported regular file inside the board directory within the remaining byte budget.
fn model(folder: &Path, relative: &str, budget: &mut u64) -> Option<Asset> {
    let ext = Path::new(relative).extension()?.to_str()?.to_ascii_lowercase();
    let media_type = match ext.as_str() {
        "step" | "stp" => MediaType::Step,
        "wrl" | "vrml" => MediaType::Vrml,
        "idf" | "emn" => MediaType::Idf,
        _ => return None,
    };
    let path = folder.join(relative).canonicalize().ok()?;
    if !path.starts_with(folder) || !path.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let limit = (*budget).min(MAX_MODEL_BYTES);
    if !metadata.is_file() || !(1..=limit).contains(&metadata.len()) {
        return None;
    }

    let mut digest = Sha256::new();
    let mut bytes = [0_u8; 16 * 1024];
    let mut total = 0;
    let mut reader = file.take(limit);
    loop {
        let count = reader.read(&mut bytes).ok()?;
        if count == 0 {
            break;
        }
        total += count as u64;
        *budget -= count as u64;
        digest.update(&bytes[..count]);
    }
    if total != metadata.len() || reader.into_inner().read(&mut bytes[..1]).ok()? != 0 {
        return None;
    }
    let sha256 = format!("{:x}", digest.finalize());
    let id = format!("model-{:x}", Sha256::digest(relative.as_bytes()));
    Some(Asset { id: id[..38].into(), sha256, media_type, storage: Storage::LibraryRelative, path: relative.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
