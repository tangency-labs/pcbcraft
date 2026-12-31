//! Native folder publication for the files and record of one captured recipe run.

use pcbcraft_engine::board::fabrication::GeneratedRun;
use std::path::Path;

/// Whether the destination must be unused or hold a previous package for this recipe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackageMode {
    /// Publish only if the destination name is still unused at commit.
    Create,
    /// Exchange with a complete package from the same project, board and recipe.
    Replace,
}

/// The package is already visible at the destination in either case.
#[derive(Debug, Eq, PartialEq)]
pub enum PackagePublication {
    Published,
    /// The rename succeeded, but directory sync or staging cleanup failed.
    PublishedWithWarning(String),
}

/// Identity of an existing package folder observed under the parent lock when `Create` collided.
/// Carrying this through the unlocked Replace confirmation prevents retiring a different
/// generation published by another writer in the interim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PackageGeneration {
    #[cfg(target_os = "linux")]
    dev: u64,
    #[cfg(target_os = "linux")]
    ino: u64,
    #[cfg(target_os = "linux")]
    manifest_sha256: [u8; 32],
}

impl PackageGeneration {
    #[cfg(test)]
    /// Construct a placeholder observation for tests that do not exchange a real package.
    pub(crate) fn dummy_for_test() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            dev: 0,
            #[cfg(target_os = "linux")]
            ino: 0,
            #[cfg(target_os = "linux")]
            manifest_sha256: [0; 32],
        }
    }
}

/// Typed publication failure that preserves an exclusive-rename collision through staging cleanup.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum PublishError {
    /// `Create` collided at `RENAME_NOREPLACE` with a directory holding a regular `manifest.json`.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(dead_code, reason = "Only Linux publishes folders, but the native result handler matches both failures.")
    )]
    DestinationExists { message: String, generation: PackageGeneration },
    /// Any other pre-commit refusal or failure.
    Failed(String),
}

#[cfg(target_os = "linux")]
impl PublishError {
    /// Drop collision metadata when the caller only needs the diagnostic.
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::DestinationExists { message, .. } | Self::Failed(message) => message,
        }
    }
}

/// The platform refusal reason for targets without permission-safe atomic folder publication.
pub(crate) const UNSUPPORTED_PLATFORM_REASON: &str = "Fabrication package folders are unavailable: this platform has no supported permission-safe atomic directory publication. Use the fabrication ZIP instead.";

/// Whether this native target supports permission-safe atomic package folder publication.
pub(crate) const FOLDER_PUBLICATION_SUPPORTED: bool = cfg!(target_os = "linux");

/// Publish the generated files and their capture record (`manifest.json`) with one namespace
/// operation. Call on a file worker in a trusted, user-owned local directory outside the
/// project, with no group or other write access. A nonblocking parent lock coordinates
/// package publishers, not arbitrary external writers;
/// the caller must exclude those. A retry at the same name recovers marked staging only.
/// Readers doing several lookups do not get a read transaction. No power-loss guarantee.
///
/// Linux needs filesystem support for exclusive rename or directory exchange and ordinary
/// POSIX access modes. The destination must be suitable for the kernel labels assigned in
/// staging; publication does not copy labels from a prior package. Other platforms decline
/// without writing. `Err` means this call did not publish; maintenance errors after commit
/// are returned as `PublishedWithWarning`.
#[cfg(target_os = "linux")]
pub fn publish_package_folder(destination: &Path, run: &GeneratedRun, mode: PackageMode) -> Result<PackagePublication, String> {
    publish_package_folder_checked(destination, run, mode, None, None).map_err(PublishError::into_message)
}

/// Refuse before filesystem access on targets without a qualified permission-safe transaction.
#[cfg(not(target_os = "linux"))]
pub fn publish_package_folder(_destination: &Path, _run: &GeneratedRun, _mode: PackageMode) -> Result<PackagePublication, String> {
    Err(UNSUPPORTED_PLATFORM_REASON.into())
}

/// Publish with typed collision classification, optional expected-generation binding for
/// `Replace`, and optional handle-bound project-root exclusion.
#[cfg(target_os = "linux")]
pub(crate) fn publish_package_folder_checked(
    destination: &Path,
    run: &GeneratedRun,
    mode: PackageMode,
    expected_generation: Option<&PackageGeneration>,
    excluded_root: Option<&Path>,
) -> Result<PackagePublication, PublishError> {
    native::publish_with(
        destination,
        run,
        mode,
        expected_generation,
        excluded_root,
        |_, _| Ok(()),
        native::rename_package_at,
        std::fs::File::sync_all,
    )
}

/// Refuse both publication modes on unsupported platforms without accessing the destination.
#[cfg(not(target_os = "linux"))]
pub(crate) fn publish_package_folder_checked(
    _destination: &Path,
    _run: &GeneratedRun,
    _mode: PackageMode,
    _expected_generation: Option<&PackageGeneration>,
    _excluded_root: Option<&Path>,
) -> Result<PackagePublication, PublishError> {
    Err(PublishError::Failed(UNSUPPORTED_PLATFORM_REASON.into()))
}

/// Verify via opened directory handles that `destination` (both its parent directory and any
/// existing leaf at `destination`) lies outside `project_root`.
#[cfg(target_os = "linux")]
pub(crate) fn check_destination_outside_project(destination: &Path, project_root: &Path) -> Result<(), String> {
    use rustix::fs::{Mode, OFlags, open};
    let name = destination.file_name().ok_or_else(|| "Missing package folder name.".to_owned())?;
    let parent = super::output_directory(destination);
    let parent_fd = std::fs::File::from(
        open(parent, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
            .map_err(|error| format!("Cannot verify {}: {error}", parent.display()))?,
    );
    staging::ensure_outside_project(&parent_fd, name, project_root).map_err(|error| error.to_string())
}

/// Read the current generation fingerprint of an existing destination package for tests.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn inspect_package_generation(destination: &Path) -> std::io::Result<PackageGeneration> {
    use rustix::fs::{Mode, OFlags, open};
    let name = destination.file_name().ok_or_else(|| std::io::Error::other("Missing package folder name."))?;
    let parent = super::output_directory(destination);
    let parent_fd = std::fs::File::from(open(parent, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
    native::observe_existing_package_at(&parent_fd, name).ok_or_else(|| std::io::Error::other("Destination does not hold a readable package."))
}

#[cfg(target_os = "linux")]
mod staging;

#[cfg(target_os = "linux")]
mod native {
    use super::{
        staging::{DirMount, Stage, open_and_chmod_dir_at, read_dir_names, validate_leaf_name},
        *,
    };
    use pcbcraft_engine::{
        board::{
            fabrication::RunRecord,
            origin::{Anchor, Axes, BottomSide, OriginKind, OriginRecord, Units},
            view::BoardTarget,
        },
        schematic::Point,
    };
    use rustix::{
        fs::{
            AtFlags, FileType, Mode, OFlags, RenameFlags, Stat, fchmod, flistxattr, flistxattr_query, fstat, mkdirat, openat, renameat_with, statat,
        },
        process::geteuid,
    };
    use serde::{Deserialize, de};
    use sha2::{Digest, Sha256};
    use std::{
        collections::BTreeSet,
        ffi::OsStr,
        fmt,
        fs::File,
        io::{self, Read, Write},
        marker::PhantomData,
    };

    pub(super) const MANIFEST: &str = "manifest.json";
    const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

    /// A record that must be a keyed object, never the positional sequence a derived struct
    /// also reads. The key stream still reaches Serde's missing, duplicate and unknown field
    /// checks.
    struct Keyed<T>(T);

    impl<'de, T: Deserialize<'de>> Deserialize<'de> for Keyed<T> {
        /// Refuse arrays and other non-map shapes before decoding the typed record.
        fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Object<T>(PhantomData<T>);
            impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Object<T> {
                type Value = Keyed<T>;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("an object")
                }

                fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                    T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Keyed)
                }
            }
            deserializer.deserialize_map(Object(PhantomData))
        }
    }

    fn keyed<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
        Keyed::deserialize(deserializer).map(|Keyed(value)| value)
    }

    fn keyed_vec<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Vec<T>, D::Error> {
        Vec::<Keyed<T>>::deserialize(deserializer).map(|items| items.into_iter().map(|Keyed(item)| item).collect())
    }

    // Validate the read-back record's wire shape, not whether the board passed the check.
    // Nullable counts are still required keys when a drill file could not be parsed.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DrillCensus {
        #[serde(rename = "matched")]
        _matched: bool,
        #[serde(rename = "board_plated_total")]
        _board_plated_total: usize,
        #[serde(rename = "file_plated_total", deserialize_with = "Option::deserialize")]
        _file_plated_total: Option<usize>,
        #[serde(rename = "board_non_plated_total")]
        _board_non_plated_total: usize,
        #[serde(rename = "file_non_plated_total", deserialize_with = "Option::deserialize")]
        _file_non_plated_total: Option<usize>,
        #[serde(rename = "entries")]
        _entries: Vec<Keyed<DrillEntry>>,
        #[serde(rename = "mismatches")]
        _mismatches: Vec<Keyed<DrillEntry>>,
        #[serde(default, rename = "parse_errors")]
        _parse_errors: Vec<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DrillEntry {
        #[serde(rename = "plating")]
        _plating: Plating,
        /// The copper layers of a blind or buried via file; absent for the through files.
        #[serde(default, rename = "layers")]
        _layers: Option<[usize; 2]>,
        #[serde(rename = "tool")]
        _tool: usize,
        #[serde(rename = "diameter_nm")]
        _diameter_nm: i64,
        #[serde(rename = "diameter_mm")]
        _diameter_mm: String,
        #[serde(rename = "board_count")]
        _board_count: usize,
        #[serde(rename = "file_count", deserialize_with = "Option::deserialize")]
        _file_count: Option<usize>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Plating {
        Plated,
        NonPlated,
    }

    /// The complete folder-record wire shape emitted by `RunRecord`. Keep its reader at
    /// the destination boundary; this is not a new engine or project-storage type.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Manifest {
        #[serde(deserialize_with = "keyed")]
        target: BoardTarget,
        snapshot_id: String,
        snapshot_sha256: String,
        captured_at_utc: String,
        source_revision: String,
        revision: u64,
        recipe: uuid::Uuid,
        recipe_sha256: String,
        #[serde(deserialize_with = "keyed")]
        origin: Origin,
        #[serde(deserialize_with = "keyed")]
        drc: Drc,
        generator_version: String,
        selected_outputs: bool,
        /// The assembly build a variant export selected; a Base run omits it. Non-nil UUIDs
        /// remain accepted across replacement (identity is project, board and recipe); nil is
        /// rejected as malformed provenance.
        #[serde(default)]
        variant: Option<uuid::Uuid>,
        /// Whether the paste layers left out unfitted parts; other runs omit it.
        #[serde(default, rename = "skip_unfitted_paste")]
        _skip_unfitted_paste: bool,
        // Older records omit this field; runs without drill output serialize null.
        #[serde(default, rename = "drill_census")]
        _drill_census: Option<Keyed<DrillCensus>>,
        /// Canonical coordinate origin for package members other than an optional test netlist.
        /// Older records omit this field.
        #[serde(default)]
        origin_record: Option<Keyed<RecordedOrigin>>,
        /// IPC-D-356A test netlist origin in ten-thousandths of an inch. Older records and runs
        /// without a test netlist omit this field.
        #[serde(default)]
        test_netlist_origin: Option<Keyed<RecordedOrigin>>,
        #[serde(deserialize_with = "keyed_vec")]
        files: Vec<Member>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RecordedOrigin {
        kind: OriginKind,
        #[serde(deserialize_with = "keyed")]
        at: Point,
        units: Units,
        axes: Axes,
        bottom_side: BottomSide,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Origin {
        anchor: Anchor,
        #[serde(deserialize_with = "keyed")]
        source: Source,
        #[serde(deserialize_with = "keyed")]
        at: Point,
        axes: String,
    }

    #[derive(Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
    enum Source {
        Builtin {},
        Board { origin: uuid::Uuid },
        Recipe { recipe: uuid::Uuid },
    }

    #[derive(Deserialize)]
    #[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
    enum Drc {
        NotRecorded {},
        Clean {
            checked_revision: u64,
            #[serde(rename = "uses_rule_overrides")]
            _uses_rule_overrides: bool,
        },
        Failed {
            checked_revision: u64,
            violation_count: usize,
            #[serde(rename = "uses_rule_overrides")]
            _uses_rule_overrides: bool,
        },
        Stale {
            #[serde(rename = "checked_revision")]
            _checked_revision: u64,
            #[serde(rename = "violation_count")]
            _violation_count: usize,
            #[serde(rename = "uses_rule_overrides")]
            _uses_rule_overrides: bool,
        },
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Member {
        name: String,
        size_bytes: u64,
        sha256: String,
    }

    struct ValidatedPackage {
        mode_ceiling: u32,
        generation: PackageGeneration,
    }

    /// Own staging until either commit or failure; a cleanup error must not disguise whether
    /// the old or new generation is at the destination. All post-open operations are bound
    /// strictly to `stage.parent_fd()` and `stage.slot_fd()`. Hooks exercise actual file I/O.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn publish_with(
        destination: &Path,
        run: &GeneratedRun,
        mode: PackageMode,
        expected_generation: Option<&PackageGeneration>,
        excluded_root: Option<&Path>,
        after_write: impl FnMut(usize, &Path) -> io::Result<()>,
        rename: impl FnOnce(&File, &File, &OsStr, PackageMode) -> io::Result<()>,
        sync: impl FnOnce(&File) -> io::Result<()>,
    ) -> Result<PackagePublication, PublishError> {
        let name = destination.file_name().ok_or_else(|| PublishError::Failed("A fabrication package needs a destination folder name.".into()))?;
        validate_leaf_name(name).map_err(|err| PublishError::Failed(format!("Could not prepare fabrication staging: {err}")))?;
        let parent = super::super::output_directory(destination);
        let destination = parent.join(name);
        let stage = Stage::begin_with_excluded_root(parent, &destination, excluded_root)
            .map_err(|err| PublishError::Failed(format!("Could not prepare fabrication staging: {err}")))?;
        let display_stage = stage.package_display_path();
        let mut collision = None;
        let published = (|| {
            let mode_ceiling = match mode {
                PackageMode::Create => 0o600,
                PackageMode::Replace => {
                    let validated = validate_folder_at(stage.parent_fd(), name, run.record(), None)
                        .map_err(|err| invalid(format!("Cannot replace the existing package: {err}")))?;
                    if expected_generation.is_some_and(|wanted| wanted != &validated.generation) {
                        return Err(invalid(
                            "Cannot replace the existing package: the package at this destination changed after confirmation was requested. Publish again to review the current package.",
                        ));
                    }
                    validated.mode_ceiling
                }
            };
            populate(stage.slot_fd(), &display_stage, run, mode_ceiling, after_write)?;
            stage.verify_outside_project(name, excluded_root)?;
            rename(stage.slot_fd(), stage.parent_fd(), name, mode).inspect_err(|err| {
                if mode == PackageMode::Create && err.kind() == io::ErrorKind::AlreadyExists {
                    collision = observe_existing_package_at(stage.parent_fd(), name);
                }
            })
        })();
        if let Err(err) = published {
            let (cleanup, _parent_fd) = stage.clean();
            let error = format!("Fabrication package not published: {err}");
            let message = match cleanup {
                Ok(()) => error,
                Err(cleanup) => format!("{error}; staging cleanup failed: {cleanup}"),
            };
            return Err(match collision {
                Some(generation) => PublishError::DestinationExists { message, generation },
                None => PublishError::Failed(message),
            });
        }
        let (cleanup, parent_lock) = stage.clean();
        let warnings: Vec<_> = [
            cleanup.err().map(|err| format!("staging cleanup failed: {err}")),
            sync(parent_lock.file()).err().map(|err| format!("syncing the destination directory failed: {err}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if warnings.is_empty() {
            Ok(PackagePublication::Published)
        } else {
            Ok(PackagePublication::PublishedWithWarning(format!("Fabrication package published, but {}", warnings.join("; "))))
        }
    }

    /// Write and sync each file strictly through `slot_fd`, including the full provider record.
    /// Validate the staged manifest bytes, member names, exact set and file digests before commit.
    pub(super) fn populate(
        slot_fd: &File,
        display_stage: &Path,
        run: &GeneratedRun,
        file_mode: u32,
        mut after_write: impl FnMut(usize, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut names = BTreeSet::new();
        if run.files().is_empty() || run.files().iter().any(|file| !safe_member(&file.name) || !names.insert(file.name.to_ascii_lowercase())) {
            return Err(invalid("Package has no members, or a member name is unsafe, reserved or duplicated."));
        }
        let mut record = serde_json::to_vec_pretty(run.record()).map_err(io::Error::other)?;
        record.push(b'\n');
        mkdirat(slot_fd, "package", Mode::from_raw_mode(0o700))?;
        let pkg_fd = open_and_chmod_dir_at(slot_fd, "package", 0o700)?;
        after_write(0, display_stage)?;
        for (index, member) in run.files().iter().enumerate() {
            write_member_at(&pkg_fd, &member.name, member.contents.as_bytes(), file_mode)?;
            after_write(index + 1, display_stage)?;
        }
        write_member_at(&pkg_fd, MANIFEST, &record, file_mode)?;
        after_write(run.files().len() + 1, display_stage)?;
        validate_folder_at(slot_fd, OsStr::new("package"), run.record(), Some(&record))?;
        pkg_fd.sync_all()
    }

    /// Keep staged members private even during writing, and install the final mode before sync.
    fn write_member_at(pkg_fd: &File, name: &str, bytes: &[u8], mode: u32) -> io::Result<()> {
        let mut file = File::from(openat(
            pkg_fd,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        file.write_all(bytes)?;
        fchmod(&file, Mode::from_raw_mode(mode))?;
        file.sync_all()
    }

    /// The provider emits flat ASCII names. Refuse separators, hidden names, trailing dots
    /// and the package manifest's reserved name before joining any member path.
    fn safe_member(name: &str) -> bool {
        !name.is_empty()
            && !name.starts_with('.')
            && !name.ends_with('.')
            && !name.eq_ignore_ascii_case(MANIFEST)
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    }

    /// Observe an existing destination directory and regular `manifest.json` strictly through
    /// `parent_fd`, returning its generation fingerprint if present and readable.
    pub(super) fn observe_existing_package_at(parent_fd: &File, dest_name: &OsStr) -> Option<PackageGeneration> {
        let parent_stat = fstat(parent_fd).ok()?;
        let parent_mount = DirMount::from_fd(parent_fd, &parent_stat).ok()?;
        let folder_stat = statat(parent_fd, dest_name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        if FileType::from_raw_mode(folder_stat.st_mode) != FileType::Directory {
            return None;
        }
        let folder_fd =
            File::from(openat(parent_fd, dest_name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).ok()?);
        let opened_stat = fstat(&folder_fd).ok()?;
        if opened_stat.st_dev != folder_stat.st_dev
            || opened_stat.st_ino != folder_stat.st_ino
            || opened_stat.st_dev != parent_stat.st_dev
            || !parent_mount.matches_fd(&folder_fd, opened_stat.st_dev).ok()?
        {
            return None;
        }
        let manifest_stat = statat(&folder_fd, MANIFEST, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        if FileType::from_raw_mode(manifest_stat.st_mode) != FileType::RegularFile
            || !parent_mount.matches_entry(&folder_fd, OsStr::new(MANIFEST), manifest_stat.st_dev).ok()?
        {
            return None;
        }
        let manifest_fd =
            File::from(openat(&folder_fd, MANIFEST, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()).ok()?);
        let manifest_fstat = fstat(&manifest_fd).ok()?;
        if FileType::from_raw_mode(manifest_fstat.st_mode) != FileType::RegularFile
            || manifest_fstat.st_dev != manifest_stat.st_dev
            || manifest_fstat.st_ino != manifest_stat.st_ino
            || !parent_mount.matches_fd(&manifest_fd, manifest_fstat.st_dev).ok()?
        {
            return None;
        }
        let mut hash = Sha256::new();
        let copied = io::copy(&mut manifest_fd.take(MAX_MANIFEST_BYTES + 1), &mut hash).ok()?;
        if copied > MAX_MANIFEST_BYTES {
            return None;
        }
        Some(PackageGeneration { dev: opened_stat.st_dev, ino: opened_stat.st_ino, manifest_sha256: hash.finalize().into() })
    }

    /// Check a package's full record and member bytes strictly through `parent_fd` without
    /// adopting symlinks or extras. The returned mode ceiling is the common owner read/write
    /// ceiling of every file, including the manifest. Apply it even to members renamed or
    /// added by the new recipe revision.
    fn validate_folder_at(
        parent_fd: &File,
        folder_name: &OsStr,
        expected: &RunRecord,
        exact_manifest: Option<&[u8]>,
    ) -> io::Result<ValidatedPackage> {
        let parent_stat = fstat(parent_fd)?;
        let parent_mount = DirMount::from_fd(parent_fd, &parent_stat)?;
        let folder_stat = statat(parent_fd, folder_name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(folder_stat.st_mode) != FileType::Directory {
            return Err(invalid("Expected a package directory, not a file or link."));
        }
        check_owner_and_mode(&folder_stat, 0o700)?;
        let folder_fd =
            File::from(openat(parent_fd, folder_name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?);
        let folder_fstat = fstat(&folder_fd)?;
        if folder_fstat.st_dev != folder_stat.st_dev || folder_fstat.st_ino != folder_stat.st_ino {
            return Err(invalid("Expected a stable package directory."));
        }
        if folder_fstat.st_dev != parent_stat.st_dev || !parent_mount.matches_fd(&folder_fd, folder_fstat.st_dev)? {
            return Err(invalid("Expected a package directory on the destination filesystem."));
        }
        check_mode_fd(&folder_fd, &folder_fstat, 0o700)?;

        let manifest_stat = statat(&folder_fd, MANIFEST, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(manifest_stat.st_mode) != FileType::RegularFile
            || !parent_mount.matches_entry(&folder_fd, OsStr::new(MANIFEST), manifest_stat.st_dev)?
        {
            return Err(invalid("Expected a regular manifest file on the package filesystem."));
        }
        check_owner_and_mode(&manifest_stat, 0o400)?;
        let manifest_fd =
            File::from(openat(&folder_fd, MANIFEST, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?);
        let manifest_fstat = fstat(&manifest_fd)?;
        if FileType::from_raw_mode(manifest_fstat.st_mode) != FileType::RegularFile
            || manifest_fstat.st_dev != manifest_stat.st_dev
            || manifest_fstat.st_ino != manifest_stat.st_ino
            || !parent_mount.matches_fd(&manifest_fd, manifest_fstat.st_dev)?
        {
            return Err(invalid("Expected a regular manifest file on the package filesystem."));
        }
        let mut mode = check_mode_fd(&manifest_fd, &manifest_fstat, 0o400)? & 0o600;
        let mut bytes = Vec::new();
        manifest_fd.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(invalid("Package manifest exceeds maximum supported size."));
        }
        if exact_manifest.is_some_and(|wanted| wanted != bytes.as_slice()) {
            return Err(invalid("Staged manifest differs from the captured run record."));
        }
        let manifest_sha256: [u8; 32] = Sha256::digest(&bytes).into();
        let Keyed(record): Keyed<Manifest> =
            serde_json::from_slice(&bytes).map_err(|error| invalid(format!("Incomplete or invalid fabrication provenance: {error}")))?;
        validate_provenance(&record)?;
        if record.target != expected.target || record.recipe != expected.recipe {
            return Err(invalid("Expected a package for the same project, board and recipe."));
        }
        let mut names = BTreeSet::new();
        for member in &record.files {
            if !safe_member(&member.name) || !names.insert(member.name.to_ascii_lowercase()) {
                return Err(invalid("Manifest contains an unsafe, reserved or duplicate member name."));
            }
            let stat = statat(&folder_fd, member.name.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
                || stat.st_size < 0
                || stat.st_size as u64 != member.size_bytes
                || !parent_mount.matches_entry(&folder_fd, OsStr::new(member.name.as_str()), stat.st_dev)?
            {
                return Err(invalid(format!("Package member {} is not a local regular file with the recorded size.", member.name)));
            }
            check_owner_and_mode(&stat, 0o400)?;
            let mut file = File::from(openat(
                &folder_fd,
                member.name.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?);
            let file_stat = fstat(&file)?;
            if FileType::from_raw_mode(file_stat.st_mode) != FileType::RegularFile
                || file_stat.st_size < 0
                || file_stat.st_size as u64 != member.size_bytes
                || file_stat.st_dev != stat.st_dev
                || file_stat.st_ino != stat.st_ino
                || !parent_mount.matches_fd(&file, file_stat.st_dev)?
            {
                return Err(invalid(format!("Package member {} is not a local regular file with the recorded size.", member.name)));
            }
            mode &= check_mode_fd(&file, &file_stat, 0o400)?;
            let mut hash = Sha256::new();
            let size = io::copy(&mut file, &mut hash)?;
            if size != member.size_bytes || format!("{:x}", hash.finalize()) != member.sha256 {
                return Err(invalid(format!("Package member {} does not match the recorded bytes.", member.name)));
            }
        }
        // Verify exact spellings too: a case-insensitive filesystem may have resolved an
        // incorrectly cased filename above. Extra files are never taken into app ownership.
        let mut unmatched: BTreeSet<_> = record.files.iter().map(|member| member.name.as_str()).chain([MANIFEST]).collect();
        for name in read_dir_names(&folder_fd)? {
            if !name.to_str().is_some_and(|name| unmatched.remove(name)) {
                return Err(invalid("Package directory contains an unexpected file or folder."));
            }
        }
        if !unmatched.is_empty() {
            return Err(invalid("Package directory is missing a recorded file."));
        }
        Ok(ValidatedPackage {
            mode_ceiling: mode,
            generation: PackageGeneration { dev: folder_fstat.st_dev, ino: folder_fstat.st_ino, manifest_sha256 },
        })
    }

    /// Validate provenance independently of the identity match with the new run.
    fn validate_provenance(record: &Manifest) -> io::Result<()> {
        let Origin { anchor, source, at, axes } = &record.origin;
        let zero = Point { x_nm: 0, y_nm: 0 };
        let at_matches = match anchor {
            Anchor::BoardZero => *at == zero,
            Anchor::Point { x_nm, y_nm } => at.x_nm == *x_nm && at.y_nm == *y_nm,
            Anchor::OutlineLowerLeft => true,
        };
        let source_matches = match source {
            Source::Builtin {} => matches!(anchor, Anchor::BoardZero),
            Source::Board { origin } => !origin.is_nil(),
            Source::Recipe { recipe } => *recipe == record.recipe,
        };
        let expected_kind = match anchor {
            Anchor::BoardZero => OriginKind::BoardOrigin,
            Anchor::OutlineLowerLeft | Anchor::Point { .. } => OriginKind::PlacementOrigin,
        };
        let origin_record_matches = |entry: &RecordedOrigin, expected_units: Units| {
            let candidate = OriginRecord {
                kind: entry.kind,
                at: entry.at,
                units: Some(entry.units),
                axes: Some(entry.axes),
                bottom_side: Some(entry.bottom_side),
            };
            candidate.validate().is_ok()
                && entry.kind == expected_kind
                && entry.at == *at
                && entry.units == expected_units
                && entry.axes == Axes::RightUp
                && entry.bottom_side == BottomSide::ViewedFromTop
        };
        let mut digest = [0; 32];
        if !record.selected_outputs
            || record.files.is_empty()
            || record.generator_version.trim().is_empty()
            || !sha256_hex(&record.recipe_sha256)
            || hex::decode_to_slice(&record.snapshot_sha256, &mut digest).is_err()
            || record.snapshot_id != RunRecord::snapshot_fingerprint(record.revision, &digest)
            || !capture_timestamp(&record.captured_at_utc)
            || record.snapshot_sha256.get(..24) != Some(record.source_revision.as_str())
            || record.variant.is_some_and(|id| id.is_nil())
            || axes != "x_right_y_up"
            || !at_matches
            || !source_matches
            || record.origin_record.as_ref().is_some_and(|Keyed(entry)| !origin_record_matches(entry, Units::Mm))
            || record
                .test_netlist_origin
                .as_ref()
                .is_some_and(|Keyed(entry)| record.origin_record.is_none() || !origin_record_matches(entry, Units::TenThousandthInch))
            || match &record.drc {
                Drc::Clean { checked_revision, .. } => *checked_revision != record.revision,
                Drc::Failed { checked_revision, violation_count, .. } => *checked_revision != record.revision || *violation_count == 0,
                Drc::NotRecorded {} | Drc::Stale { .. } => false,
            }
        {
            return Err(invalid("Incomplete or invalid fabrication provenance."));
        }
        Ok(())
    }

    /// Accept only the UTC date and whole-second time emitted by the capture provider.
    fn capture_timestamp(timestamp: &str) -> bool {
        let [year @ .., b'-', m1, m2, b'-', d1, d2, b'T', h1, h2, b':', n1, n2, b':', s1, s2, b'Z'] = timestamp.as_bytes() else {
            return false;
        };
        if year.len() != 4 || !year.iter().chain([m1, m2, d1, d2, h1, h2, n1, n2, s1, s2]).all(u8::is_ascii_digit) {
            return false;
        }
        let year = year.iter().fold(0_u16, |value, digit| value * 10 + u16::from(digit - b'0'));
        let pair = |first: &u8, second: &u8| (first - b'0') * 10 + (second - b'0');
        let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match pair(m1, m2) {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => 28 + u8::from(leap),
            _ => return false,
        };
        year >= 1970 && (1..=days).contains(&pair(d1, d2)) && pair(h1, h2) < 24 && pair(n1, n2) < 60 && pair(s1, s2) < 60
    }

    /// SELinux and integrity metadata are managed by the kernel on the new inodes. Do
    /// not copy them from the previous generation. Continue refusing ACLs, capabilities
    /// and unknown system/security attributes rather than assuming they are safe to drop.
    pub(super) fn xattr_requires_preservation(name: &[u8]) -> bool {
        (name.starts_with(b"system.") || name.starts_with(b"security.")) && !matches!(name, b"security.selinux" | b"security.ima" | b"security.evm")
    }

    /// Return permission bits or reject a different owner or missing required permissions.
    fn check_owner_and_mode(stat: &Stat, required: u32) -> io::Result<u32> {
        let mode = stat.st_mode & 0o777;
        if stat.st_uid != geteuid().as_raw() || mode & required != required {
            return Err(invalid("Package owner or mode is unsuitable for publication."));
        }
        Ok(mode)
    }

    /// Refuse other owners and extended access controls we cannot preserve, using the open fd.
    /// Owner rwx on the folder also permits retirement after exchange.
    fn check_mode_fd(file: &File, stat: &Stat, required: u32) -> io::Result<u32> {
        let mode = check_owner_and_mode(stat, required)?;
        let length = flistxattr_query(file).map_err(|error| io::Error::other(format!("Could not verify package POSIX permissions: {error}")))?;
        if length != 0 {
            let mut names = vec![0_u8; length];
            let used = flistxattr(file, names.as_mut_slice())?;
            let names = names.get(..used).ok_or_else(|| invalid("Package extended attributes changed during verification."))?;
            if names.split(|byte| *byte == 0).any(xattr_requires_preservation) {
                return Err(invalid("Package has extended access controls or system/security attributes that publication cannot preserve."));
            }
        }
        Ok(mode)
    }

    /// Check the digest spelling (64 hex digits), not the member content.
    fn sha256_hex(value: &str) -> bool {
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    fn invalid(message: impl Into<String>) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message.into())
    }

    /// Use an exclusive rename for first publication and an atomic exchange for replacement,
    /// bound strictly to `slot_fd` and `parent_fd`. Preserve the OS `ErrorKind` so callers can
    /// distinguish an exclusive-rename collision from unrelated filesystem errors.
    /// If the kernel or filesystem refuses the operation, never fall back to multiple renames.
    pub(super) fn rename_package_at(slot_fd: &File, parent_fd: &File, dest_name: &OsStr, mode: PackageMode) -> io::Result<()> {
        let flags = match mode {
            PackageMode::Create => RenameFlags::NOREPLACE,
            PackageMode::Replace => RenameFlags::EXCHANGE,
        };
        renameat_with(slot_fd, "package", parent_fd, dest_name, flags).map_err(|err| {
            io::Error::new(io::Error::from(err).kind(), format!("Atomic directory rename ({mode:?}) failed on this destination: {err}"))
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) use tests::isolate_test_parent;
#[cfg(test)]
mod tests;
