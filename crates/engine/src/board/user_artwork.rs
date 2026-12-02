//! Footprint-owned artwork on nonmanufacturing user layers.

use super::{definition, drawing, setup::LayerPurpose};
use crate::{
    Project,
    library_graphics::{Fill, Geometry, Graphic},
    schematic::{Point, TextAlign},
};
use pcbcraft_geometry::substrate::{BoardPoint, polygon_triangles};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

/// A stable footprint-local layer and its visibility after placement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub id: String,
    pub name: String,
    pub visibility: Visibility,
}

/// Private artwork remains in the definition editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Board,
    FootprintOnly,
}

/// A local user-layer address. Board UUIDs live outside library definitions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayerRef {
    User { id: String },
}

/// User-layer shapes and native text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Artwork {
    Shape { layer: LayerRef, shape: Graphic },
    Text { layer: LayerRef, text: Text },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub at: Point,
    pub style: TextStyle,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Content {
    Literal { value: String },
    Reference,
    Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextStyle {
    pub height_nm: i64,
    pub width_nm: i64,
    pub stroke_nm: i64,
    #[serde(default)]
    pub rotation_mdeg: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizontal: Option<TextAlign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical: Option<drawing::VerticalAlign>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirrored: bool,
}

/// One local painted path. Closures are explicit, independent of the endpoint list.
#[derive(Debug)]
pub struct Path {
    pub points: Vec<Point>,
    pub closed: bool,
    pub stroke_nm: i64,
    pub triangles: Vec<[u32; 3]>,
}

impl Text {
    /// Adapt the footprint's local text to the same solid lettering used by board drawings.
    fn drawing(&self, reference: &str, value: &str) -> drawing::Drawing {
        // Live component values can be longer than supported board lettering.
        let preview = |value: &str| value.chars().filter(|ch| !ch.is_control()).take(128).collect();
        let content = match &self.content {
            Content::Literal { value } => value.clone(),
            Content::Reference => preview(reference),
            Content::Value => preview(value),
        };
        drawing::Drawing {
            id: Uuid::from_u128(1),
            layer: Uuid::from_u128(1),
            points: vec![self.at],
            closed: false,
            filled: false,
            stroke_nm: Some(self.style.stroke_nm),
            text: Some(drawing::Text {
                content,
                height_nm: self.style.height_nm,
                width_nm: self.style.width_nm,
                rotation_mdeg: self.style.rotation_mdeg,
                horizontal: self.style.horizontal.unwrap_or(TextAlign::Middle),
                vertical: self.style.vertical.unwrap_or(drawing::VerticalAlign::Middle),
                mirrored: self.style.mirrored,
            }),
        }
    }
}

impl Artwork {
    /// The local layer identifier used by this item.
    pub fn layer_id(&self) -> &str {
        let layer = match self {
            Self::Shape { layer, .. } | Self::Text { layer, .. } => layer,
        };
        let LayerRef::User { id } = layer;
        id
    }

    /// Resolve paths for an unplaced library footprint.
    pub fn paths(&self) -> impl Iterator<Item = Path> {
        self.paths_with("REF", "Value")
    }

    /// Resolve placement text before transforming paths into board coordinates.
    pub(super) fn paths_with(&self, reference: &str, value: &str) -> impl Iterator<Item = Path> + use<> {
        let (paths, closed, stroke_nm, filled) = match self {
            Self::Shape { shape, .. } => (shape.paths(), shape.closed(), shape.stroke_nm, shape.fill == Fill::Solid),
            Self::Text { text, .. } => {
                let drawing = text.drawing(reference, value);
                (drawing.text_paths(), false, text.style.stroke_nm, false)
            }
        };
        paths.into_iter().map(move |mut points| {
            if filled && points.first() == points.last() {
                points.pop();
            }
            let triangles = if filled { fill_triangles(&points).unwrap_or_default() } else { Vec::new() };
            Path { points, closed, stroke_nm, triangles }
        })
    }

    /// Refuse unsupported fill or decoration before the footprint can be pinned.
    pub(crate) fn validate(&self) -> Result<(), String> {
        match self {
            Self::Shape { shape, .. } if shape.fill != Fill::Background && !matches!(shape.geometry, Geometry::Text { .. }) => {
                let minimum = if shape.fill == Fill::Solid { 0 } else { 1 };
                shape.validate_geometry(definition::MAX_OFFSET_NM, minimum)?;
                if shape.fill == Fill::Solid && self.paths().any(|path| path.triangles.is_empty()) {
                    return Err("invalid filled footprint user artwork".into());
                }
                Ok(())
            }
            Self::Text { text, .. } => {
                text.drawing("REF", "Value").validate()?;
                if self
                    .paths()
                    .flat_map(|path| path.points)
                    .any(|p| p.x_nm.unsigned_abs() > definition::MAX_OFFSET_NM as u64 || p.y_nm.unsigned_abs() > definition::MAX_OFFSET_NM as u64)
                {
                    return Err("user artwork text extends outside the footprint bounds".into());
                }
                Ok(())
            }
            _ => Err("unsupported footprint user artwork; use a shape or literal text".into()),
        }
    }
}

fn fill_triangles(points: &[Point]) -> Result<Vec<[u32; 3]>, pcbcraft_geometry::GeometryError> {
    polygon_triangles(&points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect::<Vec<_>>())
}

/// Check authored names, references and paths before accepting a footprint definition.
pub(super) fn validate(layers: &[Layer], artwork: &[Artwork]) -> Result<(), String> {
    if layers.len() > 64 || artwork.len() > 512 {
        return Err("footprint user artwork exceeds its layer or object limit".into());
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for layer in layers {
        if !definition::valid_id(&layer.id)
            || layer.name.trim() != layer.name
            || layer.name.is_empty()
            || layer.name.chars().count() > 64
            || layer.name.chars().any(char::is_control)
            || !ids.insert(layer.id.as_str())
            || !names.insert(layer.name.to_lowercase())
        {
            return Err("invalid or duplicate footprint user layer".into());
        }
    }
    for item in artwork {
        if !ids.contains(item.layer_id()) {
            return Err(format!("unknown footprint user layer {}", item.layer_id()));
        }
        item.validate()?;
    }
    Ok(())
}

/// An imported layer uses a stable identity independent of its editable board name.
pub(crate) fn board_layer_id(board: Uuid, id: &str) -> Uuid {
    drawing::compatibility_id(board, format!("pcbcraft:footprint-user-layer:1\0{id}").as_bytes())
}

/// Resolve a board-visible layer against its imported identity or a compatible authored name.
pub(super) fn bound_layer(project: &Project, layer: &Layer) -> Option<Uuid> {
    let id = board_layer_id(project.board_target()?.board, &layer.id);
    let layers = project.board.setup.as_ref()?.layers();
    layers
        .iter()
        .find(|candidate| candidate.purpose == LayerPurpose::User && candidate.id == id)
        .or_else(|| layers.iter().find(|candidate| candidate.purpose == LayerPurpose::User && candidate.name.eq_ignore_ascii_case(&layer.name)))
        .map(|candidate| candidate.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_user_artwork_rejects_non_simple_fill() {
        let points = [(0, 0), (1, 1), (0, 1), (1, 0)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
        let artwork = Artwork::Shape {
            layer: LayerRef::User { id: "guide".into() },
            shape: Graphic { geometry: Geometry::Polyline { points: points.to_vec(), closed: true }, stroke_nm: 0, fill: Fill::Solid },
        };
        assert!(artwork.validate().is_err());
    }
}
