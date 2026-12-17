//! Disposable model-space triangles. Only consulted after the current STEP bytes are verified.
use super::{ModelRecord, Triangle, Vec3};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
};

// Bump when STEP import, source-frame handling, tessellation or the encoding changes.
const RECIPE: &[u8] = b"pcbcraft-step-10um-v1";
const STRIDE: usize = 9 * 8 + 5; // nine little-endian f64s, color tag, RGBA
const MAX_BYTES: usize = 16 * 1024 * 1024;
const BUDGET: u64 = 256 * 1024 * 1024;

pub(in crate::render_workspace) struct Cache(pub(in crate::render_workspace) PathBuf);

impl Cache {
    pub(in crate::render_workspace) fn open() -> Option<Self> {
        let cache = Self(crate::native_cache::directory()?.join("step-meshes"));
        // Recover even on a read-only run after a process exit interrupted publication.
        let _ = cache.prune();
        Some(cache)
    }

    /// Alignment and board placement are applied later. Source frame changes affect local vertices.
    fn key(record: &ModelRecord) -> Option<[u8; 32]> {
        let mut hash = Sha256::new();
        hash.update(RECIPE);
        hash.update(env!("CARGO_PKG_VERSION"));
        hash.update(record.geometry.sha256.as_bytes());
        hash.update(serde_json::to_vec(&record.source_frame).ok()?);
        Some(hash.finalize().into())
    }

    fn path(&self, key: &[u8; 32]) -> PathBuf {
        self.0.join(format!("{:x}.mesh", Sha256::digest(key)))
    }

    /// Bound the read even if the file changes after stat. A corrupt entry is a miss.
    pub(super) fn get(&self, record: &ModelRecord) -> Option<Vec<Triangle>> {
        let key = Self::key(record)?;
        let path = self.path(&key);
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
            return None;
        }
        let mut bytes = Vec::new();
        fs::File::open(path).ok()?.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes).ok()?;
        if bytes.len() > MAX_BYTES || bytes.len() <= 32 || !(bytes.len() - 32).is_multiple_of(STRIDE) {
            return None;
        }
        let (checksum, data) = bytes.split_at(32);
        if checksum != &Sha256::new().chain_update(key).chain_update(data).finalize()[..] {
            return None;
        }
        data.as_chunks::<STRIDE>().0.iter().map(decode).collect()
    }

    /// Publish complete entries atomically. Oversized meshes still render without disk caching.
    pub(super) fn put(&self, record: &ModelRecord, triangles: &[Triangle]) -> io::Result<()> {
        if triangles.is_empty() || triangles.len() > (MAX_BYTES - 32) / STRIDE {
            return Ok(());
        }
        let Some(key) = Self::key(record) else { return Ok(()) };
        let mut data = Vec::with_capacity(STRIDE * triangles.len());
        for (points, color) in triangles {
            for p in points {
                for v in [p.x, p.y, p.z] {
                    data.extend_from_slice(&v.to_le_bytes());
                }
            }
            data.push(u8::from(color.is_some()));
            data.extend_from_slice(&color.unwrap_or_default());
        }
        fs::create_dir_all(&self.0)?;
        let mut file = tempfile::Builder::new().prefix("pcbcraft-step-").suffix(".partial").tempfile_in(&self.0)?;
        file.as_file().try_lock()?;
        file.write_all(&Sha256::new().chain_update(key).chain_update(&data).finalize())?;
        file.write_all(&data)?;
        file.persist(self.path(&key))?;
        self.prune()
    }

    /// Limit total disk use, leaving unrelated files and other writers' staging files intact.
    fn prune(&self) -> io::Result<()> {
        let mut entries: Vec<_> = fs::read_dir(&self.0)?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name();
                let name = name.to_str()?;
                if name.starts_with("pcbcraft-step-") && name.ends_with(".partial") && entry.file_type().ok()?.is_file() {
                    // Leave new files alone during the brief interval between creation and locking.
                    if entry.metadata().ok()?.modified().ok()?.elapsed().ok()?.as_secs() >= 3600
                        && let Ok(file) = fs::File::options().write(true).open(entry.path())
                        && file.try_lock().is_ok()
                    {
                        let _ = fs::remove_file(entry.path());
                    }
                    return None;
                }
                let hex = name.strip_suffix(".mesh")?;
                if hex.len() != 64 || !hex.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')) || !entry.file_type().ok()?.is_file() {
                    return None;
                }
                let meta = entry.metadata().ok()?;
                Some((meta.modified().ok()?, entry.path(), meta.len()))
            })
            .collect();
        entries.sort_unstable_by(|a, b| b.cmp(a));
        let mut used = 0_u64;
        for (_, path, len) in entries {
            used = used.saturating_add(len);
            if used > BUDGET {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }
}

/// Reject nonfinite coordinates and unknown color encodings before passing vertices to the GPU.
fn decode(bytes: &[u8; STRIDE]) -> Option<Triangle> {
    let mut coords = bytes[..72].as_chunks::<8>().0.iter().copied().map(f64::from_le_bytes);
    let mut points = [Vec3::ZERO; 3];
    for p in &mut points {
        *p = Vec3::new(coords.next()?, coords.next()?, coords.next()?);
        if ![p.x, p.y, p.z].iter().all(|v| v.is_finite() && v.abs() <= 2_000_000.) {
            return None;
        }
    }
    let color = match bytes[72] {
        0 => None,
        1 => Some(bytes[73..].try_into().ok()?),
        _ => return None,
    };
    Some((points, color))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::library::parts::{SourceFrame, UpAxis};

    #[test]
    fn recovery_prunes_overflow_and_abandoned_staging_only() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache(dir.path().to_owned());
        let old = dir.path().join("pcbcraft-step-abandoned.partial");
        let active = dir.path().join("pcbcraft-step-active.partial");
        let other = dir.path().join("unrelated.partial");
        let over = dir.path().join(format!("{}.mesh", "a".repeat(64)));
        for path in [&old, &active, &other] {
            fs::File::create(path).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)).unwrap();
        }
        fs::File::create(&over).unwrap().set_len(BUDGET + 1).unwrap();
        let locked = fs::File::open(&active).unwrap();
        locked.try_lock().unwrap();
        cache.prune().unwrap();
        assert!(active.exists() && other.exists());
        assert!(!old.exists() && !over.exists());
    }

    /// Cache keys must follow geometry and source transforms, independent of placements.
    #[test]
    fn source_frame_and_checksum_guard_local_meshes() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache(dir.path().to_owned());
        let project = crate::example_projects::find("dual-led").unwrap().decode().unwrap();
        let mut record = (*project.placed_models()[0].record).clone();
        let triangles = vec![([Vec3::ZERO, Vec3::Y, Vec3::Z], None), ([Vec3::X, Vec3::ZERO, Vec3::Y], Some([2, 3, 4, 255]))];
        cache.put(&record, &triangles).unwrap();
        assert_eq!(cache.get(&record).unwrap(), triangles);
        let path = cache.path(&Cache::key(&record).unwrap());
        let mut bytes = fs::read(&path).unwrap();
        bytes[40] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(cache.get(&record).is_none());
        cache.put(&record, &triangles).unwrap();
        assert_eq!(cache.get(&record).unwrap(), triangles);
        record.source_frame = Some(SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: None });
        assert!(cache.get(&record).is_none());
    }
}
