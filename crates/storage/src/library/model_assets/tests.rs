#![allow(clippy::unwrap_used)]
use super::*;
use crate::library::{load, publishing};
use pcbcraft_engine::{authoring::publishing::new_library, library::model_import};
use serde_json::json;

const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

/// Publish through the import contract so tests exercise the saved asset, not a fabricated path.
fn fixture() -> (tempfile::TempDir, ModelRecord, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("preview", "Preview", "MIT").unwrap();
    publishing::create(&root, &manifest).unwrap();
    let metadata = model_import::Metadata::parse(&json!({"name":"Box", "license":"CC0-1.0", "redistribution":"allowed",
        "source":{"kind":"original", "reference":"pcbcraft", "locator":"not-a-readable-path.step"}}))
    .unwrap();
    let prepared = model_import::prepare(BOX, &metadata, &load(&root).unwrap(), &manifest, 0, None, false).unwrap();
    publishing::publish(&root, &prepared).unwrap();
    (temp, prepared.record().clone(), root)
}

#[test]
fn reads_saved_geometry_without_opening_provenance() {
    let (_temp, record, root) = fixture();
    assert_eq!(read(&root, &record).unwrap(), BOX);
}

#[test]
fn missing_truncated_and_changed_assets_are_distinct_errors() {
    let (_temp, record, root) = fixture();
    let asset = root.join(format!("models/assets/{}.step", record.geometry.sha256));
    std::fs::write(&asset, b"short").unwrap();
    assert!(read(&root, &record).unwrap_err().contains("size"));
    let mut changed = BOX.to_vec();
    changed[0] ^= 1;
    std::fs::write(&asset, changed).unwrap();
    assert!(read(&root, &record).unwrap_err().contains("hash"));
    std::fs::remove_file(&asset).unwrap();
    assert!(read(&root, &record).unwrap_err().contains("missing"));
}

#[test]
fn invalid_record_is_refused_before_any_path_is_opened() {
    let (_temp, mut record, root) = fixture();
    record.geometry.sha256 = "../../outside".into();
    assert!(read(&root, &record).is_err());
    record.geometry.sha256 = "0".repeat(64);
    record.geometry.size_bytes = 64 * 1024 * 1024 + 1;
    assert!(read(&root, &record).is_err());
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_asset_and_asset_directory() {
    use std::os::unix::fs::symlink;
    let (temp, record, root) = fixture();
    let assets = root.join("models/assets");
    let asset = assets.join(format!("{}.step", record.geometry.sha256));
    let outside = temp.path().join("outside.step");
    std::fs::rename(&asset, &outside).unwrap();
    symlink(&outside, &asset).unwrap();
    assert!(read(&root, &record).is_err());
    std::fs::remove_file(&asset).unwrap();
    std::fs::rename(&outside, &asset).unwrap();
    let moved = temp.path().join("moved-assets");
    std::fs::rename(&assets, &moved).unwrap();
    symlink(&moved, &assets).unwrap();
    assert!(read(&root, &record).is_err());
}
