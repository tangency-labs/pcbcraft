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
    native::publish_with(destination, run, mode, |_, _| Ok(()), native::rename_package, super::sync_directory)
}

/// Refuse before filesystem access on targets without a qualified permission-safe transaction.
#[cfg(not(target_os = "linux"))]
pub fn publish_package_folder(_destination: &Path, _run: &GeneratedRun, _mode: PackageMode) -> Result<PackagePublication, String> {
    Err(UNSUPPORTED_PLATFORM_REASON.into())
}

#[cfg(target_os = "linux")]
mod staging;

#[cfg(target_os = "linux")]
mod native {
    use super::{staging::Stage, *};
    use pcbcraft_engine::{
        board::{fabrication::RunRecord, origin::Anchor, view::BoardTarget},
        schematic::Point,
    };
    use rustix::{
        fs::{CWD, RenameFlags, llistxattr, llistxattr_query, renameat_with},
        process::geteuid,
    };
    use serde::{Deserialize, de};
    use sha2::{Digest, Sha256};
    use std::{
        collections::BTreeSet,
        fmt,
        fs::{self, File, OpenOptions, Permissions},
        io::{self, Write},
        marker::PhantomData,
        os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    };

    pub(super) const MANIFEST: &str = "manifest.json";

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
        /// The assembly build a variant export selected; a Base run omits it. Read for shape only:
        /// the replacement identity is the project, board and recipe.
        #[serde(default, rename = "variant")]
        _variant: Option<uuid::Uuid>,
        #[serde(deserialize_with = "keyed_vec")]
        files: Vec<Member>,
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

    /// Own staging until either commit or failure; a cleanup error must not disguise whether
    /// the old or new generation is at the destination. Hooks exercise actual file I/O.
    pub(super) fn publish_with(
        destination: &Path,
        run: &GeneratedRun,
        mode: PackageMode,
        after_write: impl FnMut(usize, &Path) -> io::Result<()>,
        rename: impl FnOnce(&Path, &Path, PackageMode) -> io::Result<()>,
        sync: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<PackagePublication, String> {
        let name = destination.file_name().ok_or("A fabrication package needs a destination folder name.")?;
        let parent = super::super::output_directory(destination);
        let destination = parent.join(name);
        let stage = Stage::begin(parent, &destination).map_err(|err| format!("Could not prepare fabrication staging: {err}"))?;
        let staged_package = stage.package();
        let published = (|| {
            let mode_ceiling = match mode {
                PackageMode::Create => 0o600,
                PackageMode::Replace => {
                    validate_folder(&destination, run.record(), None).map_err(|err| invalid(format!("Cannot replace the existing package: {err}")))?
                }
            };
            populate(&staged_package, run, mode_ceiling, after_write)?;
            rename(&staged_package, &destination, mode)
        })();
        let cleanup = stage.clean();
        if let Err(err) = published {
            let error = format!("Fabrication package not published: {err}");
            return Err(match cleanup {
                Ok(()) => error,
                Err(cleanup) => format!("{error}; staging cleanup failed: {cleanup}"),
            });
        }
        let warnings: Vec<_> = [
            cleanup.err().map(|err| format!("staging cleanup failed: {err}")),
            sync(parent).err().map(|err| format!("syncing the destination directory failed: {err}")),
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

    /// Write and sync each file in isolation, including the full provider record. Validate
    /// the staged manifest bytes, member names, exact set and file digests before commit.
    pub(super) fn populate(
        stage: &Path,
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
        fs::DirBuilder::new().mode(0o700).create(stage)?;
        fs::set_permissions(stage, Permissions::from_mode(0o700))?;
        after_write(0, stage)?;
        for (index, member) in run.files().iter().enumerate() {
            write_member(&stage.join(&member.name), member.contents.as_bytes(), file_mode)?;
            after_write(index + 1, stage)?;
        }
        write_member(&stage.join(MANIFEST), &record, file_mode)?;
        after_write(run.files().len() + 1, stage)?;
        validate_folder(stage, run.record(), Some(&record))?;
        super::super::sync_directory(stage)
    }

    /// Keep staged members private even during writing, and install the final mode before sync.
    fn write_member(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)?;
        file.write_all(bytes)?;
        file.set_permissions(Permissions::from_mode(mode))?;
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

    /// Check a package's full record and member bytes without adopting symlinks or extras.
    /// The returned mode is the common owner read/write ceiling of every file, including
    /// the manifest. Apply it even to members renamed or added by the new recipe revision.
    fn validate_folder(folder: &Path, expected: &RunRecord, exact_manifest: Option<&[u8]>) -> io::Result<u32> {
        let manifest = folder.join(MANIFEST);
        let folder_meta = fs::symlink_metadata(folder)?;
        if !folder_meta.is_dir() {
            return Err(invalid("Expected a package directory, not a file or link."));
        }
        let manifest_meta = fs::symlink_metadata(&manifest)?;
        if !manifest_meta.is_file() || manifest_meta.dev() != folder_meta.dev() {
            return Err(invalid("Expected a regular manifest file on the package filesystem."));
        }
        check_mode(folder, &folder_meta, 0o700)?;
        let mut mode = check_mode(&manifest, &manifest_meta, 0o400)? & 0o600;
        let bytes = fs::read(&manifest)?;
        if exact_manifest.is_some_and(|wanted| wanted != bytes.as_slice()) {
            return Err(invalid("Staged manifest differs from the captured run record."));
        }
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
            let path = folder.join(&member.name);
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.is_file() || metadata.len() != member.size_bytes || metadata.dev() != folder_meta.dev() {
                return Err(invalid(format!("Package member {} is not a local regular file with the recorded size.", member.name)));
            }
            mode &= check_mode(&path, &metadata, 0o400)?;
            let mut hash = Sha256::new();
            let size = io::copy(&mut File::open(path)?, &mut hash)?;
            if size != member.size_bytes || format!("{:x}", hash.finalize()) != member.sha256 {
                return Err(invalid(format!("Package member {} does not match the recorded bytes.", member.name)));
            }
        }
        // Verify exact spellings too: a case-insensitive filesystem may have resolved an
        // incorrectly cased filename above. Extra files are never taken into app ownership.
        let mut unmatched: BTreeSet<_> = record.files.iter().map(|member| member.name.as_str()).chain([MANIFEST]).collect();
        for entry in fs::read_dir(folder)? {
            let name = entry?.file_name();
            if !name.to_str().is_some_and(|name| unmatched.remove(name)) {
                return Err(invalid("Package directory contains an unexpected file or folder."));
            }
        }
        if !unmatched.is_empty() {
            return Err(invalid("Package directory is missing a recorded file."));
        }
        Ok(mode)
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
        let mut digest = [0; 32];
        if !record.selected_outputs
            || record.files.is_empty()
            || record.generator_version.trim().is_empty()
            || !sha256_hex(&record.recipe_sha256)
            || hex::decode_to_slice(&record.snapshot_sha256, &mut digest).is_err()
            || record.snapshot_id != RunRecord::snapshot_fingerprint(record.revision, &digest)
            || !capture_timestamp(&record.captured_at_utc)
            || record.snapshot_sha256.get(..24) != Some(record.source_revision.as_str())
            || axes != "x_right_y_up"
            || !at_matches
            || !source_matches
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

    /// Refuse other owners and extended access controls we cannot preserve.
    /// Owner rwx on the folder also permits retirement after exchange.
    fn check_mode(path: &Path, metadata: &fs::Metadata, required: u32) -> io::Result<u32> {
        let mode = metadata.mode() & 0o777;
        if metadata.uid() != geteuid().as_raw() || mode & required != required {
            return Err(invalid("Package owner or mode is unsuitable for publication."));
        }
        let length = llistxattr_query(path).map_err(|error| io::Error::other(format!("Could not verify package POSIX permissions: {error}")))?;
        if length != 0 {
            let mut names = vec![0_u8; length];
            let used = llistxattr(path, names.as_mut_slice())?;
            let names = names.get(..used).ok_or_else(|| invalid("Package extended attributes changed during verification."))?;
            if names.split(|byte| *byte == 0).any(xattr_requires_preservation) {
                return Err(invalid("Package has extended access controls or system/security attributes that publication cannot preserve."));
            }
        }
        Ok(mode)
    }

    fn sha256_hex(value: &str) -> bool {
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    fn invalid(message: impl Into<String>) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message.into())
    }

    /// Use an exclusive rename for first publication and an atomic exchange for replacement.
    /// If the kernel or filesystem refuses the operation, never fall back to multiple renames.
    pub(super) fn rename_package(stage: &Path, destination: &Path, mode: PackageMode) -> io::Result<()> {
        let flags = match mode {
            PackageMode::Create => RenameFlags::NOREPLACE,
            PackageMode::Replace => RenameFlags::EXCHANGE,
        };
        renameat_with(CWD, stage, CWD, destination, flags)
            .map_err(|err| io::Error::other(format!("Atomic directory rename ({mode:?}) failed on this destination: {err}")))
    }
}

#[cfg(test)]
mod tests;
