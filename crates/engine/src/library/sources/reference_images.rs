//! Verified reference images from native library adapters and their offline project copies.

use super::{Catalog, Item, NativeSource};
use crate::{
    Project,
    board::{
        definition::FootprintDefinition,
        footprint_assets::{Asset, MediaType, Storage},
    },
    persistence::assets::{MAX_ASSET_BYTES, check_payload, insert_validated},
};
use std::{collections::BTreeSet, sync::Arc};

const MAX_SOURCE_IMAGE_BYTES: usize = 24 * 1024 * 1024;

fn referenced_pngs(footprint: &FootprintDefinition) -> impl Iterator<Item = &Asset> {
    footprint.assets.iter().filter(|asset| {
        asset.storage == Storage::LibraryRelative
            && asset.media_type == MediaType::Png
            && footprint.reference_images.iter().any(|image| image.asset == asset.id)
    })
}

impl NativeSource {
    /// Resolve declared PNGs through the source adapter. Missing or modified images are reported
    /// while the source's validated footprint definitions remain available.
    pub fn load_reference_images(&mut self, mut read: impl FnMut(&str, usize) -> Result<Vec<u8>, String>) {
        let mut remaining = MAX_SOURCE_IMAGE_BYTES - self.reference_images.values().map(|data| data.len()).sum::<usize>();
        let mut attempted = BTreeSet::new();
        let mut problems = Vec::new();
        for footprint in self.items.iter().filter_map(Item::footprint) {
            for asset in referenced_pngs(&footprint) {
                if self.reference_images.contains_key(&asset.sha256) || !attempted.insert((asset.path.clone(), asset.sha256.clone())) {
                    continue;
                }
                if remaining == 0 || attempted.len() > super::MAX_FILES {
                    problems.push("Reference image files or bytes exceed the library source limit.".into());
                    self.add_adapter_problems(problems);
                    return;
                }
                let limit = remaining.min(MAX_ASSET_BYTES);
                let result = read(&asset.path, limit).and_then(|bytes| {
                    remaining = remaining.saturating_sub(bytes.len());
                    if bytes.len() > limit {
                        return Err("reference image exceeds the read size limit".into());
                    }
                    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                        return Err("expected PNG reference image bytes".into());
                    }
                    check_payload(&format!("assets/{}", asset.sha256), &bytes)?;
                    Ok(bytes)
                });
                match result {
                    Ok(bytes) => {
                        self.reference_images.insert(asset.sha256.clone(), Arc::from(bytes));
                    }
                    Err(error) => problems.push(format!("{}: {error}", asset.path)),
                }
            }
        }
        self.add_adapter_problems(problems);
    }
}

impl Catalog {
    fn image(&self, digest: &str) -> Option<&Arc<[u8]>> {
        self.sources.iter().filter(|(id, _)| self.source_available(id)).find_map(|(_, source)| source.reference_images.get(digest))
    }

    /// Read already verified image bytes from installed sources, identified by their content.
    pub fn reference_image_payload(&self, digest: &str) -> Option<&[u8]> {
        self.image(digest).map(AsRef::as_ref)
    }

    /// Retain available reference images with a project without rewriting the pinned definition.
    /// An earlier pinned payload remains authoritative when the source is no longer present.
    pub(crate) fn pin_reference_images(&self, project: &mut Project, footprint: &FootprintDefinition) -> Result<(), String> {
        for asset in referenced_pngs(footprint) {
            let path = format!("assets/{}", asset.sha256);
            if !project.asset_payloads.contains_key(&path)
                && let Some(bytes) = self.image(&asset.sha256)
            {
                insert_validated(Arc::make_mut(&mut project.asset_payloads), path, bytes.clone())?;
            }
        }
        Ok(())
    }
}

impl Project {
    /// Resolve a reference image by its content in the open project, including offline copies
    /// of library-linked images. A library path is never interpreted as a project path.
    pub fn reference_image_payload(&self, asset: &Asset) -> Option<&[u8]> {
        if asset.media_type != MediaType::Png {
            return None;
        }
        self.asset_payload(&format!("assets/{}", asset.sha256))
    }
}
