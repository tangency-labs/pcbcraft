//! Bounded native file loading for user-supplied insulation spacing tables.
//!
//! No standard table values are bundled by this crate; callers must point at a user-supplied
//! `pcbcraft-spacing-table/1` JSON file or handle [`TableFileError::NotSupplied`] explicitly.

use crate::plain_path_if_equivalent;
use pcbcraft_engine::board::spacing_tables::{LoadedSpacingTableSet, MAX_TABLE_BYTES, TableLoadError};
use std::{
    fmt,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

/// Failure returned when loading a user-supplied spacing table file from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableFileError {
    /// No spacing table file path was configured or supplied.
    NotSupplied(TableLoadError),
    /// The file could not be opened, checked as a regular file, or read from disk.
    Io {
        /// Plain display path of the configured table file.
        path: PathBuf,
        /// Human-readable I/O error detail.
        message: String,
    },
    /// The file bytes failed bounded decoding or table validation.
    Load {
        /// Plain display path of the configured table file.
        path: PathBuf,
        /// Structured schema or row-level validation failure.
        error: TableLoadError,
    },
}

impl TableFileError {
    /// Return the underlying structured [`TableLoadError`] when this failure came from
    /// missing table configuration, size-limit enforcement, or schema/row validation.
    pub fn load_error(&self) -> Option<&TableLoadError> {
        match self {
            Self::NotSupplied(error) | Self::Load { error, .. } => Some(error),
            Self::Io { .. } => None,
        }
    }
}

impl fmt::Display for TableFileError {
    /// Format the file path together with the I/O or row-level validation error.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSupplied(error) => write!(f, "{error}"),
            Self::Io { path, message } => write!(f, "spacing table {}: {message}", path.display()),
            Self::Load { path, error } => write!(f, "spacing table {}: {error}", path.display()),
        }
    }
}

impl std::error::Error for TableFileError {
    /// Expose the inner [`TableLoadError`] when one caused this file-load failure.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.load_error().map(|error| error as &(dyn std::error::Error + 'static))
    }
}

/// Load a user-supplied spacing table from an optional configured path, reporting
/// [`TableFileError::NotSupplied`] when no path is given or the path is empty.
pub fn load_optional_file(path: Option<&Path>) -> Result<LoadedSpacingTableSet, TableFileError> {
    let Some(path) = path.filter(|candidate| !candidate.as_os_str().is_empty()) else {
        return Err(TableFileError::NotSupplied(TableLoadError::not_supplied()));
    };
    load_file(path)
}

/// Open, bound-read, validate and checksum one user-supplied spacing table file.
///
/// Rejects empty paths with [`TableFileError::NotSupplied`], rejects directories and non-regular
/// files, and reads at most `MAX_TABLE_BYTES + 1` bytes so oversized files fail deterministically
/// without unbounded allocation.
pub fn load_file(path: &Path) -> Result<LoadedSpacingTableSet, TableFileError> {
    if path.as_os_str().is_empty() {
        return Err(TableFileError::NotSupplied(TableLoadError::not_supplied()));
    }
    let display_path = plain_path_if_equivalent(path.to_path_buf());
    let file = open_regular_file(path).map_err(|message| TableFileError::Io { path: display_path.clone(), message })?;
    let metadata = file.metadata().map_err(|error| TableFileError::Io { path: display_path.clone(), message: error.to_string() })?;
    if !metadata.is_file() {
        return Err(TableFileError::Io { path: display_path, message: "path is not a regular file".to_owned() });
    }
    if metadata.len() > MAX_TABLE_BYTES as u64 {
        return Err(TableFileError::Load { path: display_path, error: TableLoadError::size_limit_exceeded(metadata.len()) });
    }

    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0).min(MAX_TABLE_BYTES));
    file.take(MAX_TABLE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| TableFileError::Io { path: display_path.clone(), message: error.to_string() })?;
    LoadedSpacingTableSet::load_bytes(&bytes).map_err(|error| TableFileError::Load { path: display_path, error })
}

/// Open a file read-only without stalling on special files (such as Unix FIFOs) prior to the
/// regular-file metadata check, which the caller makes on the opened file.
pub(crate) fn open_regular_file(path: &Path) -> Result<File, String> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        rustix::fs::open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
            .map(File::from)
            .map_err(|error| std::io::Error::from(error).to_string())
    }
    #[cfg(not(unix))]
    {
        File::open(path).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::board::spacing_tables::{FORMAT, TableKind, TableLoadErrorKind};
    use serde_json::json;
    use std::fs;

    /// Build a small synthetic JSON payload using invented values (never standard table rows).
    fn synthetic_payload() -> serde_json::Value {
        json!({
            "format": FORMAT,
            "metadata": {
                "id": "synthetic-storage-test-v1",
                "standard": "SYNTHETIC-TEST",
                "edition": "ed1-synthetic",
                "table_version": 1,
                "synthetic": true,
                "source": {
                    "document": "Invented synthetic spacing dataset (not any published standard)"
                }
            },
            "altitude_factors": [
                {
                    "altitude_m": 1500,
                    "factor_ppm": 1000000,
                    "provenance": { "clause": "S.A2", "row_ref": "SYN-AF-1" }
                },
                {
                    "altitude_m": 2750,
                    "factor_ppm": 1123000,
                    "provenance": { "clause": "S.A2", "row_ref": "SYN-AF-2" }
                }
            ]
        })
    }

    /// Missing or empty paths report `NotSupplied` without attempting disk I/O.
    #[test]
    fn missing_or_empty_path_reports_not_supplied() {
        let err = load_optional_file(None).unwrap_err();
        assert!(matches!(err, TableFileError::NotSupplied(_)));
        assert_eq!(err.load_error().map(|e| e.kind), Some(TableLoadErrorKind::NotSupplied));

        let err_empty = load_optional_file(Some(Path::new(""))).unwrap_err();
        assert!(matches!(err_empty, TableFileError::NotSupplied(_)));

        let err_direct = load_file(Path::new("")).unwrap_err();
        assert!(matches!(err_direct, TableFileError::NotSupplied(_)));
    }

    /// Valid synthetic table files load and match the in-memory byte loader checksum.
    #[test]
    fn loads_valid_synthetic_file_and_records_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("synthetic-spacing.json");
        let raw = serde_json::to_vec_pretty(&synthetic_payload()).unwrap();
        fs::write(&file_path, &raw).unwrap();

        let from_file = load_optional_file(Some(&file_path)).unwrap();
        let from_bytes = LoadedSpacingTableSet::load_bytes(&raw).unwrap();
        assert_eq!(from_file, from_bytes);
        assert_eq!(from_file.checksum_sha256().len(), 64);
    }

    /// Corrupted rows in a file preserve path, table kind, row index and `row_ref`.
    #[test]
    fn corrupted_file_reports_path_and_row_identity() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("corrupted.json");
        let mut bad = synthetic_payload();
        bad["altitude_factors"][1]["factor_ppm"] = json!(900_000);
        fs::write(&file_path, serde_json::to_vec(&bad).unwrap()).unwrap();

        let err = load_file(&file_path).unwrap_err();
        let load_err = err.load_error().unwrap();
        assert_eq!(load_err.kind, TableLoadErrorKind::CorruptedRow);
        assert_eq!(load_err.table, Some(TableKind::AltitudeFactors));
        assert_eq!(load_err.row_index, Some(1));
        assert_eq!(load_err.row_ref.as_deref(), Some("SYN-AF-2"));
        assert!(err.to_string().contains("corrupted.json"));
    }

    /// Missing files, directories, and oversized files fail cleanly with bounded reads.
    #[test]
    fn missing_directory_and_oversized_files_fail_cleanly() {
        let dir = tempfile::tempdir().unwrap();

        let missing = load_file(&dir.path().join("does-not-exist.json")).unwrap_err();
        assert!(matches!(missing, TableFileError::Io { .. }));

        let directory = load_file(dir.path()).unwrap_err();
        assert!(matches!(&directory, TableFileError::Io { path, .. } if *path == plain_path_if_equivalent(dir.path().to_path_buf())));
        // Windows can reject the directory at open, before the metadata check.
        #[cfg(unix)]
        assert!(directory.to_string().contains("not a regular file"));

        let oversized_path = dir.path().join("oversized.json");
        fs::write(&oversized_path, vec![b' '; MAX_TABLE_BYTES + 1]).unwrap();
        let oversized = load_file(&oversized_path).unwrap_err();
        assert_eq!(oversized.load_error().map(|e| e.kind), Some(TableLoadErrorKind::SizeLimitExceeded));
    }
}
