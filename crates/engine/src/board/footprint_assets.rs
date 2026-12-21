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

/// Check the asset, body model and reference image records of a footprint. A refusal names the
/// first offending record by its list and index (for example `imported_body_models[0].asset`)
/// and the field's rule, so a caller can correct the payload. It never repeats a rejected path,
/// or an ID that isn't a valid identifier: this validation also runs on a shared library someone
/// else opens, and its message reaches `library.list_sources` diagnostics there.
pub(super) fn validate(assets: &[Asset], models: &[BodyModel], images: &[ReferenceImage]) -> Result<(), String> {
    if assets.len() > 128 || models.len() > 32 || images.len() > 32 {
        return Err(format!(
            "Footprint reference assets exceed the record count limit: {} assets (at most 128), {} imported_body_models (at most 32), {} reference_images (at most 32).",
            assets.len(),
            models.len(),
            images.len()
        ));
    }
    let mut kinds = BTreeMap::new();
    for (index, asset) in assets.iter().enumerate() {
        let field = |name: &str| format!("assets[{index}].{name}");
        if !valid_id(&asset.id) {
            return Err(format!(
                "{} is not a valid identifier: 1 to 64 lowercase letters, digits and '-', not starting or ending with '-'.",
                field("id")
            ));
        }
        if kinds.insert(asset.id.as_str(), asset.media_type).is_some() {
            return Err(format!("{} {:?} repeats an earlier asset's id.", field("id"), asset.id));
        }
        if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
            return Err(format!("{} must be 64 lowercase hexadecimal digits.", field("sha256")));
        }
        if !is_portable_path(&asset.path) {
            return Err(format!(
                "{} must be a relative path of at most 512 bytes: letters, digits, '_', '-' and '.' in parts separated by '/'.",
                field("path")
            ));
        }
    }
    let within = |axis: i64| (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&axis);
    for (index, model) in models.iter().enumerate() {
        let field = |name: &str| format!("imported_body_models[{index}].{name}");
        if model.asset.is_none() && model.source_path.is_none() {
            return Err(format!("imported_body_models[{index}] needs an `asset` (an id from `assets`) or a `source_path`."));
        }
        if let Some(id) = model.asset.as_deref() {
            match kinds.get(id) {
                None => return Err(format!("{}{} names no entry in `assets`.", field("asset"), shown_id(id))),
                Some(kind) if !kind.model() => {
                    return Err(format!("{} {id:?} is an image; a body needs a model/step, model/vrml or model/idf asset.", field("asset")));
                }
                Some(_) => {}
            }
        }
        if model
            .source_path
            .as_deref()
            .is_some_and(|path| path.is_empty() || path.len() > 2048 || path.trim() != path || path.chars().any(char::is_control))
        {
            return Err(format!("{} must be 1 to 2048 bytes with no surrounding spaces or control characters.", field("source_path")));
        }
        if model.offset.is_some_and(|p| ![p.x_nm, p.y_nm, p.z_nm].into_iter().all(within)) {
            return Err(format!("{}: x_nm, y_nm and z_nm must each be within ±{MAX_OFFSET_NM}.", field("offset")));
        }
        if model.rotation_mdeg.is_some_and(|angles| angles.values().iter().any(|&value| value >= 360_000)) {
            return Err(format!("{}: x, y and z must each be 0 to 359999 millidegrees.", field("rotation_mdeg")));
        }
        if model.scale_ppm.is_some_and(|scale| scale.values().iter().any(|value| !(1..=MAX_SCALE_PPM).contains(value))) {
            return Err(format!("{}: x, y and z must each be 1 to {MAX_SCALE_PPM}.", field("scale_ppm")));
        }
        if model.opacity_ppm.is_some_and(|opacity| opacity > FULL_OPACITY) {
            return Err(format!("{} must be at most {FULL_OPACITY}.", field("opacity_ppm")));
        }
    }
    for (index, image) in images.iter().enumerate() {
        let field = |name: &str| format!("reference_images[{index}].{name}");
        match kinds.get(image.asset.as_str()) {
            None => return Err(format!("{}{} names no entry in `assets`.", field("asset"), shown_id(&image.asset))),
            Some(kind) if kind.model() => {
                return Err(format!("{} {:?} is a 3D model; a reference image needs an image/png or image/jpeg asset.", field("asset"), image.asset));
            }
            Some(_) => {}
        }
        if image.source_layer.as_deref().is_some_and(|layer| layer.is_empty() || layer.len() > 64 || layer.chars().any(char::is_control)) {
            return Err(format!("{} must be 1 to 64 bytes with no control characters.", field("source_layer")));
        }
        if !within(image.center.x_nm) || !within(image.center.y_nm) {
            return Err(format!("{}: x_nm and y_nm must each be within ±{MAX_OFFSET_NM}.", field("center")));
        }
        if ![image.width_nm, image.height_nm].iter().all(|value| (1..=MAX_OFFSET_NM).contains(value)) {
            return Err(format!("reference_images[{index}]: width_nm and height_nm must each be 1 to {MAX_OFFSET_NM}."));
        }
        if image.rotation_mdeg.is_some_and(|angle| angle >= 360_000) {
            return Err(format!("{} must be 0 to 359999 millidegrees.", field("rotation_mdeg")));
        }
        if image.opacity_ppm.is_some_and(|opacity| opacity > FULL_OPACITY) {
            return Err(format!("{} must be at most {FULL_OPACITY}.", field("opacity_ppm")));
        }
    }
    Ok(())
}

/// ` "id"` for an `id` that is a valid identifier, to quote in a refusal, and nothing for any
/// other text, which could be a local path or file name.
fn shown_id(id: &str) -> String {
    if valid_id(id) { format!(" {id:?}") } else { String::new() }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn step() -> Asset {
        Asset { id: "body".into(), sha256: "a".repeat(64), media_type: MediaType::Step, storage: Storage::Packaged, path: "assets/body.step".into() }
    }

    fn body() -> BodyModel {
        BodyModel {
            asset: Some("body".into()),
            source_path: None,
            offset: None,
            rotation_mdeg: None,
            scale_ppm: None,
            opacity_ppm: None,
            visible: None,
        }
    }

    /// Each refusal names the offending record and field, not only that something is invalid.
    #[test]
    fn refusals_name_the_record_and_field() {
        assert_eq!(validate(&[step()], &[body()], &[]), Ok(()));
        let refused = |assets: &[Asset], models: &[BodyModel]| validate(assets, models, &[]).unwrap_err();
        let missing = BodyModel { asset: Some("other".into()), ..body() };
        assert!(refused(&[step()], &[body(), missing]).starts_with("imported_body_models[1].asset \"other\" names no entry in `assets`"));
        let turned = BodyModel { rotation_mdeg: Some(Axes { x: 0, y: 360_000, z: 0 }), ..body() };
        assert!(refused(&[step()], &[turned]).starts_with("imported_body_models[0].rotation_mdeg:"));
        let far = BodyModel { offset: Some(PointNm { x_nm: 0, y_nm: 0, z_nm: MAX_OFFSET_NM + 1 }), ..body() };
        assert!(refused(&[step()], &[far]).starts_with("imported_body_models[0].offset:"));
        let neither = BodyModel { asset: None, ..body() };
        assert!(refused(&[], &[neither]).contains("needs an `asset`"));
        let short = Asset { sha256: "abc".into(), ..step() };
        assert!(refused(&[short], &[]).starts_with("assets[0].sha256"));
        assert!(refused(&[step(), step()], &[]).starts_with("assets[1].id \"body\" repeats"));
        let image = Asset { media_type: MediaType::Png, ..step() };
        assert!(refused(&[image], &[body()]).contains("is an image"));
    }

    /// A rejected path, or an ID that could be one, is never repeated in the refusal: the same
    /// validation reports on shared libraries other people open (review of #1820).
    #[test]
    fn refusals_name_the_field_without_echoing_a_local_path() {
        for path in
            ["C:/Users/contributor-name/private-models/body.step", "/home/contributor-name/private-models/body.step", "../private-models/body.step"]
        {
            let error = validate(&[Asset { path: path.into(), ..step() }], &[], &[]).unwrap_err();
            assert!(error.starts_with("assets[0].path must be a relative path"), "{error}");
            assert!(!error.contains("contributor-name") && !error.contains("private-models"), "{error}");
            let error = validate(&[Asset { id: path.into(), ..step() }], &[], &[]).unwrap_err();
            assert!(error.starts_with("assets[0].id is not a valid identifier"), "{error}");
            assert!(!error.contains("private-models"), "{error}");
            let error = validate(&[step()], &[BodyModel { asset: Some(path.into()), ..body() }], &[]).unwrap_err();
            assert!(error.starts_with("imported_body_models[0].asset names no entry"), "{error}");
            assert!(!error.contains("private-models"), "{error}");
        }
        // A valid identifier is still quoted, so the caller can see which reference is wrong.
        let error = validate(&[step()], &[BodyModel { asset: Some("other".into()), ..body() }], &[]).unwrap_err();
        assert!(error.contains("\"other\""), "{error}");
    }
}
