//! Footprint-owned artwork on user and technical layers.

use super::{definition, drawing, setup::LayerPurpose};
use crate::{
    Project,
    library_graphics::{Fill, Geometry, Graphic},
    schematic::{Point, TextAlign},
};
use pcbcraft_geometry::substrate::{BoardPoint, polygon_triangles};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeSet};
use uuid::Uuid;

mod dimension;
pub use dimension::{Axis, Dimension, Note as DimensionNote, Units as DimensionUnits};

/// The most drawings one footprint definition holds on user, technical and copper layers.
pub(crate) const MAX_ARTWORK: usize = 512;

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
    Technical { purpose: TechnicalPurpose, side: LocalSide },
    Copper { side: LocalSide, owner: CopperOwner },
}

/// The physical pad or intentional tie group that owns this copper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CopperOwner {
    Pad { number: String },
    NetTie { id: String },
}

/// A footprint surface with artwork independent from a pad or drill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TechnicalPurpose {
    Mask,
    Paste,
    Adhesive,
    Fabrication,
}

impl TechnicalPurpose {
    /// Map the authored role to the board layer vocabulary.
    fn board_purpose(self) -> LayerPurpose {
        match self {
            Self::Mask => LayerPurpose::Mask,
            Self::Paste => LayerPurpose::Paste,
            Self::Adhesive => LayerPurpose::Adhesive,
            Self::Fabrication => LayerPurpose::Fabrication,
        }
    }
}

/// A board surface relative to the footprint's mounting face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalSide {
    Mounting,
    Opposite,
}

impl LayerRef {
    /// Annotation carries documentation and may not serve as a manufacturing opening.
    fn allows_annotations(&self) -> bool {
        matches!(self, Self::User { .. } | Self::Technical { purpose: TechnicalPurpose::Fabrication, .. })
    }

    /// Resolve sided artwork on the installed board stack.
    pub(super) fn sided_layer(&self, layers: &[super::setup::Layer], bottom: bool) -> Option<Uuid> {
        let (purpose, side) = match self {
            Self::Technical { purpose, side } => (purpose.board_purpose(), side),
            Self::Copper { side, .. } => (LayerPurpose::Copper, side),
            Self::User { .. } => return None,
        };
        let physical_back = bottom ^ (*side == LocalSide::Opposite);
        let face = if physical_back { super::setup::Side::Back } else { super::setup::Side::Front };
        layers.iter().find(|layer| layer.purpose == purpose && layer.side == Some(face)).map(|layer| layer.id)
    }
}

/// User-layer shapes and native text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Artwork {
    Shape { layer: LayerRef, shape: Graphic },
    Text { layer: LayerRef, text: Text },
    Dimension(Box<DimensionNote>),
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
    Field { id: String },
}

/// The source value and optional presentation of a named footprint field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub id: String,
    pub name: String,
    pub value: String,
    pub visible: bool,
    pub role: FieldRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<LayerRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TextStyle>,
}

/// Reference and value fields can follow the live component data after placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldRole {
    Reference,
    Value,
    Custom,
}

impl Field {
    /// Resolve an authored default for the editor and live component text for the board.
    fn content<'a>(&'a self, component: Option<(&'a str, &'a str)>) -> &'a str {
        match (self.role, component) {
            (FieldRole::Reference, Some((reference, _))) => reference,
            (FieldRole::Value, Some((_, value))) => value,
            _ => &self.value,
        }
    }

    /// A field may carry metadata alone. Only fields with all three presentation parts draw.
    fn text(&self) -> Option<(&LayerRef, Text)> {
        let layer = self.layer.as_ref()?;
        Some((layer, Text { at: self.at?, style: self.style?, content: Content::Field { id: self.id.clone() } }))
    }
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
    /// The exact circle or arc that `points` samples.
    pub curve: Option<crate::library_graphics::Curve>,
}

/// Placement pose and board readability policy for resolving live reference designator text.
#[derive(Clone, Copy, Debug)]
pub(super) struct PlacedReadability {
    pub(super) footprint_rotation: u16,
    pub(super) bottom: bool,
    pub(super) policy: super::silkscreen::TextReadability,
}

impl Artwork {
    pub(crate) fn translate(&mut self, transform: crate::library_graphics::Transform) -> Result<(), String> {
        let move_at = |at: &mut Point| -> Result<(), String> {
            *at = transform.point(*at)?;
            Ok(())
        };
        match self {
            Self::Shape { shape, .. } => *shape = shape.transformed(transform)?,
            Self::Text { text, .. } => move_at(&mut text.at)?,
            Self::Dimension(note) => {
                if let Some(at) = &mut note.label_at {
                    move_at(at)?;
                }
                match &mut note.dimension {
                    Dimension::Aligned { from, to, .. } | Dimension::Orthogonal { from, to, .. } | Dimension::Leader { from, to, .. } => {
                        move_at(from)?;
                        move_at(to)?;
                    }
                    Dimension::Radial { center, end, leader_end } => {
                        move_at(center)?;
                        move_at(end)?;
                        move_at(leader_end)?;
                    }
                    Dimension::Center { at, .. } => move_at(at)?,
                }
            }
        }
        Ok(())
    }
}

impl Text {
    /// Borrow authored literal text. Bound substituted text to what the board lettering accepts.
    fn resolved_content<'a>(&'a self, component: Option<(&'a str, &'a str)>, fields: &'a [Field]) -> Cow<'a, str> {
        let value = match &self.content {
            Content::Literal { value } => return Cow::Borrowed(value),
            Content::Reference => component.map_or("REF", |(reference, _)| reference),
            Content::Value => component.map_or("Value", |(_, value)| value),
            Content::Field { id } => fields.iter().find(|field| field.id == *id).map_or("", |field| field.content(component)),
        };
        Cow::Owned(value.chars().filter(|ch| !ch.is_control()).take(128).collect())
    }

    /// Adapt the footprint's local text to the same solid lettering used by board drawings.
    fn drawing(&self, component: Option<(&str, &str)>, fields: &[Field]) -> drawing::Drawing {
        drawing::Drawing {
            code: None,
            id: Uuid::from_u128(1),
            layer: Uuid::from_u128(1),
            points: vec![self.at],
            closed: false,
            filled: false,
            stroke_nm: Some(self.style.stroke_nm),
            arcs: Vec::new(),
            text: Some(drawing::Text {
                content: self.resolved_content(component, fields).into_owned(),
                height_nm: self.style.height_nm,
                width_nm: self.style.width_nm,
                rotation_mdeg: self.style.rotation_mdeg,
                horizontal: self.style.horizontal.unwrap_or(TextAlign::Middle),
                vertical: self.style.vertical.unwrap_or(drawing::VerticalAlign::Middle),
                mirrored: self.style.mirrored,
            }),
        }
    }

    /// Whether this text run resolves to the placed part's live reference designator.
    fn is_live_reference(&self, fields: &[Field]) -> bool {
        match &self.content {
            Content::Reference => true,
            Content::Field { id } => fields.iter().any(|field| field.id == *id && field.role == FieldRole::Reference),
            Content::Literal { .. } | Content::Value => false,
        }
    }

    /// Resolve field and label text into the same local stroke paths as board text.
    fn paths(&self, component: Option<(&str, &str)>, fields: &[Field]) -> impl Iterator<Item = Path> + use<> {
        self.paths_with_readability(component, fields, None)
    }

    /// Resolve field and label text into local stroke paths, applying one in-place 180-degree
    /// turn per live reference designator text run when the board readability policy requires it.
    fn paths_with_readability(
        &self,
        component: Option<(&str, &str)>,
        fields: &[Field],
        readability: Option<PlacedReadability>,
    ) -> impl Iterator<Item = Path> + use<> {
        let stroke_nm = self.style.stroke_nm;
        let mut paths = self.drawing(component, fields).text_paths();
        if let Some(placed) = readability
            && component.is_some()
            && self.is_live_reference(fields)
            && placed.policy.flips_footprint_text_mdeg(placed.footprint_rotation, placed.bottom, self.style.rotation_mdeg, self.style.mirrored)
        {
            definition::flip_paths_in_place(&mut paths);
        }
        paths.into_iter().map(move |points| Path { points, stroke_nm, closed: false, triangles: Vec::new(), curve: None })
    }

    /// Validate the label with its authored text and require any linked field to exist.
    fn validate(&self, fields: &[Field]) -> Result<(), String> {
        if let Content::Field { id } = &self.content
            && !fields.iter().any(|field| field.id == *id)
        {
            return Err(format!("unknown footprint field {id}"));
        }
        self.drawing(None, fields).validate()?;
        if self
            .paths(None, fields)
            .flat_map(|path| path.points)
            .any(|p| p.x_nm.unsigned_abs() > definition::MAX_OFFSET_NM as u64 || p.y_nm.unsigned_abs() > definition::MAX_OFFSET_NM as u64)
        {
            return Err("user artwork text extends outside the footprint bounds".into());
        }
        Ok(())
    }
}

impl Artwork {
    /// The footprint-local layer address used by this item.
    pub fn layer(&self) -> &LayerRef {
        match self {
            Self::Shape { layer, .. } | Self::Text { layer, .. } => layer,
            Self::Dimension(note) => &note.layer,
        }
    }

    /// Resolve paths for an unplaced library footprint.
    pub fn paths(&self) -> impl Iterator<Item = Path> {
        self.paths_with(None, &[], None)
    }

    /// Resolve placement text before transforming paths into board coordinates.
    fn paths_with(
        &self,
        component: Option<(&str, &str)>,
        fields: &[Field],
        readability: Option<PlacedReadability>,
    ) -> impl Iterator<Item = Path> + use<> {
        let paths = match self {
            Self::Shape { shape, .. } => {
                let filled = shape.fill == Fill::Solid;
                shape
                    .paths()
                    .into_iter()
                    .map(|mut points| {
                        if filled && points.first() == points.last() {
                            points.pop();
                        }
                        let triangles = if filled { fill_triangles(&points).unwrap_or_default() } else { Vec::new() };
                        Path { points, closed: shape.closed(), stroke_nm: shape.stroke_nm, triangles, curve: shape.curve() }
                    })
                    .collect()
            }
            Self::Text { text, .. } => text.paths_with_readability(component, fields, readability).collect(),
            Self::Dimension(note) => note.paths().unwrap_or_default(),
        };
        paths.into_iter()
    }

    /// Refuse unsupported fill or decoration before the footprint can be pinned.
    pub(crate) fn validate(&self) -> Result<(), String> {
        self.validate_with(&[])
    }

    /// Validate shape or text against the definition's field table.
    fn validate_with(&self, fields: &[Field]) -> Result<(), String> {
        if matches!(self.layer(), LayerRef::Copper { .. }) && !matches!(self, Self::Shape { shape, .. } if copper_outline(shape).is_some()) {
            return Err("footprint copper artwork requires a filled straight-edged outline without a stroke".into());
        }
        match self {
            Self::Shape { shape, .. } if shape.fill != Fill::Background && !matches!(shape.geometry, Geometry::Text { .. }) => {
                let minimum = if shape.fill == Fill::Solid { 0 } else { 1 };
                shape.validate_geometry(definition::MAX_OFFSET_NM, minimum)?;
                if shape.fill == Fill::Solid && self.paths().any(|path| path.triangles.is_empty()) {
                    return Err("invalid filled footprint user artwork".into());
                }
                Ok(())
            }
            Self::Text { text, .. } => text.validate(fields),
            Self::Dimension(note) => note.paths().map(|_| ()),
            _ => Err("unsupported footprint user artwork; use a shape or literal text".into()),
        }
    }
}

/// The exact corner coordinates for the supported copper-artwork shapes.
pub(crate) fn copper_outline(shape: &Graphic) -> Option<Vec<Point>> {
    if shape.fill != Fill::Solid || shape.stroke_nm != 0 {
        return None;
    }
    match &shape.geometry {
        Geometry::Rectangle { min, max } => {
            Some(vec![*min, Point { x_nm: max.x_nm, y_nm: min.y_nm }, *max, Point { x_nm: min.x_nm, y_nm: max.y_nm }])
        }
        Geometry::Polyline { points, closed: true } => Some(points.clone()),
        _ => None,
    }
}

/// Triangulate one closed outline of distinct points; a self-crossing or zero-area outline is an error.
pub(crate) fn fill_triangles(points: &[Point]) -> Result<Vec<[u32; 3]>, pcbcraft_geometry::GeometryError> {
    polygon_triangles(&points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect::<Vec<_>>())
}

/// Enumerate the visible fields that have a positioned text presentation.
fn positioned_text(fields: &[Field]) -> impl Iterator<Item = (&LayerRef, Text)> {
    fields.iter().filter(|field| field.visible).filter_map(Field::text)
}

/// Measure the resolved UTF-8 text on included layers before creating stroke paths.
pub(super) fn text_bytes(artwork: &[Artwork], fields: &[Field], component: (&str, &str), includes_layer: impl Fn(&LayerRef) -> bool) -> usize {
    let authored = artwork.iter().filter_map(|item| match item {
        Artwork::Text { layer, text } if includes_layer(layer) => Some(text.resolved_content(Some(component), fields).len()),
        _ => None,
    });
    let positioned =
        positioned_text(fields).filter(|(layer, _)| includes_layer(layer)).map(|(_, text)| text.resolved_content(Some(component), fields).len());
    authored.chain(positioned).fold(0, usize::saturating_add)
}

/// Project artwork and visible field presentations on the requested local layers.
pub fn paths<'a>(
    artwork: &'a [Artwork],
    fields: &'a [Field],
    component: Option<(&'a str, &'a str)>,
    includes_layer: impl Fn(&LayerRef) -> bool + Copy + 'a,
) -> impl Iterator<Item = (&'a LayerRef, Path)> {
    paths_with_readability(artwork, fields, component, None, includes_layer)
}

/// Project placed footprint artwork and visible fields, applying the board's text readability
/// policy to live reference designator text runs.
pub(super) fn placed_paths<'a>(
    artwork: &'a [Artwork],
    fields: &'a [Field],
    component: (&'a str, &'a str),
    readability: PlacedReadability,
    includes_layer: impl Fn(&LayerRef) -> bool + Copy + 'a,
) -> impl Iterator<Item = (&'a LayerRef, Path)> {
    paths_with_readability(artwork, fields, Some(component), Some(readability), includes_layer)
}

fn paths_with_readability<'a>(
    artwork: &'a [Artwork],
    fields: &'a [Field],
    component: Option<(&'a str, &'a str)>,
    readability: Option<PlacedReadability>,
    includes_layer: impl Fn(&LayerRef) -> bool + Copy + 'a,
) -> impl Iterator<Item = (&'a LayerRef, Path)> {
    let authored = artwork.iter().filter(move |item| includes_layer(item.layer())).flat_map(move |item| {
        let layer = item.layer();
        let annotation = readability.filter(|_| layer.allows_annotations());
        item.paths_with(component, fields, annotation).map(move |path| (layer, path))
    });
    let positioned = positioned_text(fields)
        .filter(move |(layer, _)| includes_layer(layer))
        .flat_map(move |(layer, text)| text.paths_with_readability(component, fields, readability).map(move |path| (layer, path)));
    authored.chain(positioned)
}

/// Check authored names, references and paths before accepting a footprint definition.
pub(super) fn validate(layers: &[Layer], artwork: &[Artwork], fields: &[Field]) -> Result<(), String> {
    if layers.len() > 64 || artwork.len() > MAX_ARTWORK || fields.len() > 64 {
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
    let mut field_ids = BTreeSet::new();
    let mut field_roles = BTreeSet::new();
    for field in fields {
        if !definition::valid_id(&field.id)
            || !field_ids.insert(field.id.as_str())
            || (field.role != FieldRole::Custom && !field_roles.insert(field.role))
            || field.name.trim().is_empty()
            || field.name.chars().count() > 128
            || field.name.chars().any(char::is_control)
            || field.value.trim().is_empty()
            || field.value.chars().count() > 2048
            || field.value.chars().any(char::is_control)
        {
            return Err("invalid or duplicate footprint field".into());
        }
        if let Some((layer, text)) = field.text() {
            if !layer.allows_annotations() {
                return Err("positioned fields require a user or fabrication layer".into());
            }
            if let LayerRef::User { id } = layer
                && !ids.contains(id.as_str())
            {
                return Err(format!("unknown footprint field layer {id}"));
            }
            text.validate(fields)?;
        } else if field.layer.is_some() || field.at.is_some() || field.style.is_some() {
            return Err("a positioned footprint field needs its layer, anchor and style".into());
        }
    }
    for item in artwork {
        if let LayerRef::User { id } = item.layer()
            && !ids.contains(id.as_str())
        {
            return Err(format!("unknown footprint user layer {id}"));
        }
        item.validate_with(fields)?;
    }
    Ok(())
}

/// Distinguish imports that use the same slot for different board layers.
pub(crate) fn board_layer_id(board: Uuid, layer: &Layer) -> Uuid {
    drawing::compatibility_id(board, format!("pcbcraft:footprint-user-layer:2\0{}\0{}", layer.id, layer.name.to_ascii_lowercase()).as_bytes())
}

/// Resolve a board-visible layer against its imported identity or a compatible authored name.
pub(super) fn bound_layer(project: &Project, layer: &Layer) -> Option<Uuid> {
    let id = board_layer_id(project.board_target()?.board, layer);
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
    fn readability_preserves_live_reference_process_strokes() {
        use crate::board::silkscreen::TextReadability;

        let text = Text {
            at: Point { x_nm: 0, y_nm: 0 },
            style: TextStyle {
                height_nm: 1_000_000,
                width_nm: 1_000_000,
                stroke_nm: 150_000,
                rotation_mdeg: 0,
                horizontal: None,
                vertical: None,
                mirrored: false,
            },
            content: Content::Reference,
        };
        for purpose in [TechnicalPurpose::Mask, TechnicalPurpose::Paste, TechnicalPurpose::Adhesive, TechnicalPurpose::Fabrication] {
            let layer = LayerRef::Technical { purpose, side: LocalSide::Mounting };
            let artwork = [Artwork::Text { layer, text: text.clone() }];
            let strokes = |policy| {
                let pose = PlacedReadability { footprint_rotation: 180, bottom: false, policy };
                placed_paths(&artwork, &[], ("R1", ""), pose, |_| true).map(|(_, path)| path.points).collect::<Vec<_>>()
            };
            let authored = strokes(TextReadability::Off);
            assert!(!authored.is_empty());
            for mode in [TextReadability::BottomOrRight, TextReadability::BottomOrLeft] {
                if purpose == TechnicalPurpose::Fabrication {
                    assert_ne!(strokes(mode), authored);
                } else {
                    assert_eq!(strokes(mode), authored, "{purpose:?} {mode:?}");
                }
            }
        }
    }

    /// The budget follows lettering substitutions, visibility and the same UTF-8 limit as drawing.
    #[test]
    fn artwork_text_bytes_follow_resolved_lettering() {
        let layer = LayerRef::User { id: "guide".into() };
        let at = Point { x_nm: 0, y_nm: 0 };
        let style = TextStyle {
            height_nm: 1_000_000,
            width_nm: 1_000_000,
            stroke_nm: 150_000,
            rotation_mdeg: 0,
            horizontal: None,
            vertical: None,
            mirrored: false,
        };
        let field = |id: &str, role, visible| Field {
            id: id.into(),
            name: id.into(),
            value: format!("authored {id}"),
            visible,
            role,
            layer: Some(layer.clone()),
            at: Some(at),
            style: Some(style),
        };
        let mut metadata = field("metadata", FieldRole::Custom, true);
        metadata.layer = None;
        metadata.at = None;
        metadata.style = None;
        let fields = [field("reference", FieldRole::Reference, true), field("value", FieldRole::Value, false), metadata];
        let artwork = [
            (Content::Literal { value: "literal é".into() }, "literal é".len()),
            (Content::Reference, 2),
            (Content::Value, 256),
            (Content::Field { id: "reference".into() }, 2),
            (Content::Field { id: "value".into() }, 256),
            (Content::Field { id: "metadata".into() }, "authored metadata".len()),
        ];
        let value = format!("\n{}", "µ".repeat(130));
        for (content, bytes) in artwork {
            let artwork = Artwork::Text { layer: layer.clone(), text: Text { at, style, content } };
            let component = ("R\t7", value.as_str());
            assert_eq!(text_bytes(std::slice::from_ref(&artwork), &fields, component, |_| true), bytes + 2);
            assert_eq!(text_bytes(std::slice::from_ref(&artwork), &fields, component, |_| false), 0);
        }
    }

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
