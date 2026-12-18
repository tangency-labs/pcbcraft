//! Footprint reference assets. Validation retains identity and placement without opening a path.

use super::definition::{MAX_OFFSET_NM, valid_id};
use crate::{library::parts::PointNm, schematic::Point};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_SCALE_PPM: u32 = 100_000_000;
const FULL_OPACITY: u32 = 1_000_000;

/// Exact identity for a linked or packaged file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub id: String,
    pub sha256: String,
    pub media_type: MediaType,
    pub storage: Storage,
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum MediaType {
    #[serde(rename = "model/step")]
    Step,
    #[serde(rename = "model/vrml")]
    Vrml,
    #[serde(rename = "model/idf")]
    Idf,
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
}

impl MediaType {
    fn model(self) -> bool {
        matches!(self, Self::Step | Self::Vrml | Self::Idf)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Storage {
    Packaged,
    LibraryRelative,
}

/// A footprint-level default imported from a body model reference. Only an explicit asset
/// binding resolves to file bytes. A source locator is provenance and is never opened implicitly.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BodyModel {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub asset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub offset: Option<PointNm>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub rotation_mdeg: Option<Axes>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub scale_ppm: Option<Axes>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub opacity_ppm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub visible: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Axes {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl Axes {
    fn values(self) -> [u32; 3] {
        [self.x, self.y, self.z]
    }
}

/// An editor-only image with exact local bounds and presentation.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceImage {
    pub asset: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub source_layer: Option<String>,
    pub center: Point,
    pub width_nm: i64,
    pub height_nm: i64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub rotation_mdeg: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub opacity_ppm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub visible: Option<bool>,
}

pub(super) fn validate(assets: &[Asset], models: &[BodyModel], images: &[ReferenceImage]) -> Result<(), String> {
    if assets.len() > 128 || models.len() > 32 || images.len() > 32 {
        return Err("Footprint reference assets exceed the record count limit.".into());
    }
    let mut kinds = BTreeMap::new();
    for asset in assets {
        if !valid_id(&asset.id)
            || kinds.insert(asset.id.as_str(), asset.media_type).is_some()
            || asset.sha256.len() != 64
            || !asset.sha256.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || !is_portable_path(&asset.path)
        {
            return Err(format!("Invalid or duplicate footprint asset {:?}.", asset.id));
        }
    }
    let within = |axis: i64| (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&axis);
    for model in models {
        if model.asset.is_none() && model.source_path.is_none()
            || model.asset.as_deref().is_some_and(|id| !kinds.get(id).is_some_and(|kind| kind.model()))
            || model
                .source_path
                .as_deref()
                .is_some_and(|path| path.is_empty() || path.len() > 2048 || path.trim() != path || path.chars().any(char::is_control))
            || model.offset.is_some_and(|p| ![p.x_nm, p.y_nm, p.z_nm].into_iter().all(within))
            || model.rotation_mdeg.is_some_and(|angles| angles.values().iter().any(|&value| value >= 360_000))
            || model.scale_ppm.is_some_and(|scale| scale.values().iter().any(|value| !(1..=MAX_SCALE_PPM).contains(value)))
            || model.opacity_ppm.is_some_and(|opacity| opacity > FULL_OPACITY)
        {
            return Err("Invalid footprint body model reference or transform.".into());
        }
    }
    for image in images {
        if !kinds.get(image.asset.as_str()).is_some_and(|kind| !kind.model())
            || image.source_layer.as_deref().is_some_and(|layer| layer.is_empty() || layer.len() > 64 || layer.chars().any(char::is_control))
            || !within(image.center.x_nm)
            || !within(image.center.y_nm)
            || ![image.width_nm, image.height_nm].iter().all(|value| (1..=MAX_OFFSET_NM).contains(value))
            || image.rotation_mdeg.is_some_and(|angle| angle >= 360_000)
            || image.opacity_ppm.is_some_and(|opacity| opacity > FULL_OPACITY)
        {
            return Err("Invalid footprint reference image, asset or transform.".into());
        }
    }
    Ok(())
}

/// Require an ordinary relative locator before passing any asset record to a future resolver.
pub fn is_portable_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && path.split('/').all(|part| {
            !part.is_empty() && !part.ends_with('.') && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        })
}

/// A linked native default is a content-addressed library asset. Its locator identifies
/// the immutable catalog revision and is never opened as a file or URL.
pub mod default_step {
    use super::*;
    use crate::library::{
        parts::{Alignment, ModelRecord, Reference, RotationMdeg},
        sources::{Catalog, Key, Kind},
    };
    use std::sync::Arc;

    const ID: &str = "pcbcraft-default-step";

    pub struct Link<'a> {
        pub model: Reference,
        pub alignment: Option<Alignment>,
        pub digest: &'a str,
    }

    impl Link<'_> {
        pub fn resolve(&self, catalog: &Catalog) -> Result<Arc<ModelRecord>, String> {
            let key = Key { kind: Kind::Model, library: self.model.library.clone(), id: self.model.id.clone(), revision: self.model.revision };
            catalog
                .item(&key)?
                .model()
                .filter(|m| m.geometry.sha256 == self.digest)
                .ok_or_else(|| "Footprint model digest differs from the linked revision.".into())
        }
    }

    pub fn read<'a>(assets: &'a [Asset], models: &[BodyModel]) -> Option<Link<'a>> {
        let asset = assets.iter().find(|a| a.id == ID && a.media_type == MediaType::Step && a.storage == Storage::LibraryRelative)?;
        if asset.path != format!("models/assets/{}.step", asset.sha256) {
            return None;
        }
        let mut matches = models.iter().filter(|m| m.asset.as_deref() == Some(ID));
        let body = matches.next()?;
        if matches.next().is_some() || body.scale_ppm.is_some() || body.opacity_ppm.is_some() || body.visible.is_some() {
            return None;
        }
        let mut fields = body.source_path.as_ref()?.strip_prefix("pcbcraft:model/")?.split('/');
        let model = Reference { library: fields.next()?.into(), id: fields.next()?.into(), revision: fields.next()?.parse().ok()? };
        if fields.next().is_some() {
            return None;
        }
        model.validate().ok()?;
        let alignment = Alignment { offset: body.offset, rotation_mdeg: body.rotation_mdeg.map(|r| RotationMdeg { x: r.x, y: r.y, z: r.z }) };
        let alignment = (alignment.offset.is_some() || alignment.rotation_mdeg.is_some()).then_some(alignment);
        Some(Link { model, alignment, digest: &asset.sha256 })
    }

    pub fn replace(assets: &mut Vec<Asset>, models: &mut Vec<BodyModel>, binding: Option<(&ModelRecord, Option<Alignment>)>) -> Result<(), String> {
        if assets.iter().any(|a| a.id == ID) && read(assets, models).is_none() {
            return Err("An imported asset already uses the default STEP identifier.".into());
        }
        assets.retain(|a| a.id != ID);
        models.retain(|m| m.asset.as_deref() != Some(ID));
        if let Some((record, alignment)) = binding {
            let hash = &record.geometry.sha256;
            assets.push(Asset {
                id: ID.into(),
                sha256: hash.clone(),
                media_type: MediaType::Step,
                storage: Storage::LibraryRelative,
                path: format!("models/assets/{hash}.step"),
            });
            models.push(BodyModel {
                asset: Some(ID.into()),
                source_path: Some(format!("pcbcraft:model/{}/{}/{}", record.library, record.id, record.revision)),
                offset: alignment.and_then(|a| a.offset),
                rotation_mdeg: alignment.and_then(|a| a.rotation_mdeg).map(|r| Axes { x: r.x, y: r.y, z: r.z }),
                scale_ppm: None,
                opacity_ppm: None,
                visible: None,
            });
        }
        Ok(())
    }
}
