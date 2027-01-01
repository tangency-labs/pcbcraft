//! Layer-addressed non-copper board graphics, with physical strokes on technical layers.
use super::{
    setup::{Layer, LayerPurpose, Stratum},
    view::BoardView,
};
use crate::{CommandError, Project, Session, schematic::Point};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub mod code;
pub mod corners;
pub use corners::{CornerStyle, EDIT_OUTLINE_CORNERS, OutlineCornerPlan, eligible_corners};
pub mod dimensions;
pub use dimensions::SET_OUTLINE_DIMENSION;

/// Add an open or closed graphic on a non-copper layer. Copper uses the conductive track commands.
pub const ADD_DRAWING: &str = "pcb.add_drawing";
/// Replace one graphic's vertices while retaining its identity and layer.
/// The edit replaces the graphic's circular-arc edges too: omitting `arcs` clears
/// any existing arcs and leaves every edge straight.
pub const SET_DRAWING: &str = "pcb.set_drawing";
/// Remove one graphic without changing its layer or other board objects.
pub const DELETE_DRAWING: &str = "pcb.delete_drawing";
/// Replace the board outline with the loop and cut-outs formed by selected graphics.
pub const SET_OUTLINE_FROM_DRAWINGS: &str = "pcb.set_outline_from_drawings";
pub(crate) const MAX_ITEMS: usize = 512;

mod outline_selection;
mod stretch;
pub(crate) const MAX_POINTS: usize = 256;
pub(crate) const MAX_TOTAL_POINTS: usize = 4096;
pub(crate) const MAX_FILLED_POINTS: usize = 2048;
pub(crate) const MAX_TOTAL_FILLED_POINTS: usize = 16_384;
pub(crate) const MAX_TOTAL_TEXT_CHARS: usize = 4096;
const MAX_TOTAL_CODE_BYTES: usize = 8192;

/// One circular-arc edge on a drawing, replacing the straight segment from `points[edge]` to
/// `points[(edge + 1) % points.len()]` with a circular arc around `center` in `direction`
/// (board coordinates: X right, Y down). Uses the same integer-nm center and 1 nm endpoint
/// contract as circular copper tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct DrawingArc {
    pub edge: usize,
    pub center: Point,
    pub direction: super::arc::Direction,
}

/// Decode a `Point` strictly from a JSON object map, rejecting positional `[x, y]` arrays.
fn deserialize_point_map<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Point, D::Error> {
    struct PointObject;
    impl<'de> serde::de::Visitor<'de> for PointObject {
        type Value = Point;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a circular arc edge center object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            Point::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(PointObject)
}

impl<'de> Deserialize<'de> for DrawingArc {
    /// Require an object and reject unknown or repeated members, including in the center.
    /// Native storage and MCP's raw-wire check both use this codec before JSON normalization.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawDrawingArc {
            edge: usize,
            #[serde(deserialize_with = "deserialize_point_map")]
            center: Point,
            direction: super::arc::Direction,
        }
        struct ArcObject;
        impl<'de> serde::de::Visitor<'de> for ArcObject {
            type Value = DrawingArc;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a circular arc edge object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let raw = RawDrawingArc::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(DrawingArc { edge: raw.edge, center: raw.center, direction: raw.direction })
            }
        }
        deserializer.deserialize_map(ArcObject)
    }
}

/// An independently selectable non-copper layer graphic. Missing stroke width preserves
/// legacy Board Outline hairlines; new technical graphics carry an explicit physical width.
/// Optional circular-arc edges replace individual straight segments by index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drawing {
    pub id: Uuid,
    pub layer: Uuid,
    pub points: Vec<Point>,
    pub closed: bool,
    /// A solid silkscreen polygon, optionally outlined by the authored stroke.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub filled: bool,
    #[serde(default, deserialize_with = "explicit_stroke", skip_serializing_if = "Option::is_none")]
    pub stroke_nm: Option<i64>,
    #[serde(default, deserialize_with = "nonempty_arcs", skip_serializing_if = "Vec::is_empty")]
    pub arcs: Vec<DrawingArc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Text>,
    /// A machine-readable code centred on the drawing's sole point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<code::Code>,
}

/// Text metrics for one physical label. Its anchor is the drawing's sole point.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub content: String,
    pub height_nm: i64,
    pub width_nm: i64,
    pub rotation_mdeg: u32,
    pub horizontal: crate::schematic::TextAlign,
    pub vertical: VerticalAlign,
    pub mirrored: bool,
}

/// Vertical anchor relative to the label's nominal height.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerticalAlign {
    Top,
    Middle,
    Bottom,
}

/// An omitted width retains a legacy hairline; an explicitly present width cannot be null.
fn explicit_stroke<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<i64>, D::Error> {
    i64::deserialize(value).map(Some)
}

/// Omitted arcs stay empty; an explicitly serialized empty array or null is refused.
fn nonempty_arcs<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Vec<DrawingArc>, D::Error> {
    let arcs = Vec::<DrawingArc>::deserialize(value)?;
    if arcs.is_empty() {
        return Err(serde::de::Error::custom("an explicit arcs array must be nonempty"));
    }
    Ok(arcs)
}

/// Additional technical layers do not invent a copper stackup or rebind legacy footprints.
/// Configured-board drawings can instead reference their existing setup layer UUIDs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Drawings {
    pub layers: Vec<Layer>,
    pub items: Vec<Drawing>,
}

/// Derive only compatibility/presentation identities, never identities for newly authored items.
pub(super) fn compatibility_id(board: Uuid, domain: &[u8]) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(board.as_bytes());
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

impl BoardView<'_> {
    /// One resolved layer catalog, including technical layers on legacy boards without a stackup.
    /// The virtual Board Outline entry becomes authored metadata only when its first drawing is made.
    pub fn layers(self) -> Vec<Layer> {
        let mut layers = self.setup().map_or_else(Vec::new, |setup| setup.layers().to_vec());
        if let Some(data) = &self.project().board.drawings {
            layers.extend(data.layers.iter().cloned());
        }
        let edges = layers.iter().filter(|layer| layer.purpose == LayerPurpose::Outline).count();
        if edges == 0 || (self.outline().is_some() && self.project().board.drawings.is_none() && edges > 1) {
            let mut name = "Board Outline".to_owned();
            let mut suffix = 2;
            while layers.iter().any(|layer| layer.name.eq_ignore_ascii_case(&name)) {
                name = format!("Board Outline {suffix}");
                suffix += 1;
            }
            let mut id = compatibility_id(self.target.board, b"pcbcraft:board-edge-layer:1\0");
            let mut id_suffix = 2u32;
            while layers.iter().any(|layer| layer.id == id) {
                id = compatibility_id(self.target.board, format!("pcbcraft:board-edge-layer:1:{id_suffix}\0").as_bytes());
                id_suffix += 1;
            }
            layers.push(Layer { id, name, purpose: LayerPurpose::Outline, side: None });
        }
        layers
    }

    /// The Board Outline's bounding box as (min, max) corners, from every outline drawing
    /// including circular-arc extrema, or None when the board has no outline geometry.
    pub fn outline_bounds(self) -> Option<(Point, Point)> {
        let layers = self.layers();
        let outline: Vec<Drawing> = self
            .drawings()
            .into_iter()
            .filter(|drawing| layers.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Outline))
            .chain(self.footprint_outline().filter(|drawing| !drawing.closed))
            .collect();
        Self::drawing_bounds(&outline)
    }

    /// Bounds of the supplied paths, including extrema between arc endpoints.
    pub(super) fn drawing_bounds(outline: &[Drawing]) -> Option<(Point, Point)> {
        let first = outline.iter().find_map(|drawing| drawing.points.first().copied())?;
        let mut min = first;
        let mut max = first;
        for drawing in outline {
            for p in &drawing.points {
                min = Point { x_nm: min.x_nm.min(p.x_nm), y_nm: min.y_nm.min(p.y_nm) };
                max = Point { x_nm: max.x_nm.max(p.x_nm), y_nm: max.y_nm.max(p.y_nm) };
            }
            for arc in &drawing.arcs {
                if let Some(&start) = drawing.points.get(arc.edge)
                    && let Some(&end) = drawing.points.get((arc.edge + 1) % drawing.points.len())
                {
                    let bounds = super::geometry::arc_bounds(super::geometry::ArcEdge { center: arc.center, start, end, direction: arc.direction });
                    min = Point { x_nm: min.x_nm.min(bounds[0]), y_nm: min.y_nm.min(bounds[1]) };
                    max = Point { x_nm: max.x_nm.max(bounds[2]), y_nm: max.y_nm.max(bounds[3]) };
                }
            }
        }
        Some((min, max))
    }

    /// Resolve authored drawings and the earlier local rectangle preview without mutating a file.
    /// Editing that preview materializes ordinary layer geometry; untouched saves keep its bytes.
    pub fn drawings(self) -> Vec<Drawing> {
        if let Some(data) = &self.project().board.drawings {
            return data.items.clone();
        }
        self.legacy_outline_drawing().into_iter().collect()
    }

    /// Project one drawing's text against this board's project context for rendering or
    /// measurement. The returned copy must not replace authored command/persistence data.
    pub fn resolved_drawing<'b>(self, drawing: &'b Drawing) -> std::borrow::Cow<'b, Drawing> {
        drawing.resolved(self.project())
    }

    /// Physical text paths shared by Layout, picking, DRC, 3D and manufacturing output.
    pub fn drawing_text_paths(self, drawing: &Drawing) -> Vec<Vec<Point>> {
        self.resolved_drawing(drawing).text_paths()
    }

    /// A code with the project parameters in its text filled in, checking the bounds if placed.
    pub fn resolved_code(self, code: &code::Code, centre: Option<Point>) -> std::borrow::Cow<'_, code::Code> {
        code.resolved(self.project(), centre)
    }

    /// The rectangles a code drawing paints, with project parameters in its text filled in.
    /// Layout, DRC, 3D and manufacturing output all use these. Empty for any other drawing.
    pub fn drawing_code_ink(self, drawing: &Drawing) -> Vec<code::Rect> {
        self.resolved_drawing(drawing).code_ink()
    }

    /// Copy only the drawings whose IDs are in `ids`, in board order, including the retained
    /// rectangle's compatibility ID. Unknown IDs are omitted; other drawings are not cloned.
    pub fn drawings_for_ids(self, ids: &BTreeSet<Uuid>) -> Vec<Drawing> {
        if ids.is_empty() {
            return Vec::new();
        }
        match &self.project().board.drawings {
            Some(data) => data.items.iter().filter(|drawing| ids.contains(&drawing.id)).cloned().collect(),
            None => self.legacy_outline_drawing().into_iter().filter(|drawing| ids.contains(&drawing.id)).collect(),
        }
    }

    /// Project the retained rectangle, if not yet materialized, as the exact drawing an edit
    /// would capture. Does not copy the authored drawings or change the board.
    pub(super) fn legacy_outline_drawing(self) -> Option<Drawing> {
        if self.project().board.drawings.is_some() {
            return None;
        }
        let outline = self.outline()?;
        let layers = self.layers();
        let mut edge = layers.iter().filter(|layer| layer.purpose == LayerPurpose::Outline);
        let layer = edge.next()?;
        // Older rectangles were not layer-addressed. A compatibility layer avoids choosing
        // an arbitrary layer when the old setup has several outline layers.
        let id = if edge.next().is_some() { layers.last().map_or(layer.id, |last| last.id) } else { layer.id };
        Some(Drawing {
            id: compatibility_id(self.target.board, b"pcbcraft:legacy-outline:1\0"),
            layer: id,
            points: outline.corners().to_vec(),
            closed: true,
            filled: false,
            stroke_nm: None,
            arcs: Vec::new(),
            text: None,
            code: None,
        })
    }
}

impl Drawing {
    /// Resolve a disposable text projection without replacing the authored expression used by
    /// Properties, commands or persistence. Unknowns remain visible; invalid or excessive
    /// single-line output retains the original text instead of creating unbounded geometry.
    /// A code keeps its original text if the result cannot be encoded at its position.
    pub fn resolved<'a>(&'a self, project: &crate::Project) -> std::borrow::Cow<'a, Self> {
        if let Some(code) = &self.code {
            return match code.resolved(project, self.points.first().copied()) {
                std::borrow::Cow::Borrowed(_) => std::borrow::Cow::Borrowed(self),
                std::borrow::Cow::Owned(shown) => std::borrow::Cow::Owned(Self { code: Some(shown), ..self.clone() }),
            };
        }
        let Some(style) = self.text.as_ref().filter(|text| crate::parameters::needs_resolution(&text.content)) else {
            return std::borrow::Cow::Borrowed(self);
        };
        let shown = project.resolve_text(None, &style.content).text;
        if shown == style.content || shown.chars().count() > 128 || shown.chars().any(char::is_control) {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut projected = self.clone();
        if let Some(text) = &mut projected.text {
            text.content = shown;
        }
        std::borrow::Cow::Owned(projected)
    }

    /// The rectangles this drawing's own code paints, without filling in project parameters;
    /// see [`BoardView::drawing_code_ink`]. Empty for any other drawing.
    pub fn code_ink(&self) -> Vec<code::Rect> {
        self.code.as_ref().zip(self.points.first()).map_or_else(Vec::new, |(code, &centre)| code.ink(centre))
    }

    /// The square this drawing's code occupies, quiet zone included. `None` for any other drawing.
    pub fn code_bounds(&self) -> Option<code::Rect> {
        self.code.as_ref().zip(self.points.first()).and_then(|(code, &centre)| code.bounds(centre))
    }

    /// Whether the sole point anchors derived ink, so there is no path to reshape.
    pub fn is_anchored(&self) -> bool {
        self.text.is_some() || self.code.is_some()
    }

    /// Resolve the same board-space text strokes for hit testing, Layout, and Gerbers.
    pub fn text_paths(&self) -> Vec<Vec<Point>> {
        use crate::schematic::TextAlign;
        let (Some(style), Some(&anchor), Some(stroke_nm)) = (&self.text, self.points.first(), self.stroke_nm) else { return Vec::new() };
        let mut paths = super::silkscreen::lettering(
            &style.content,
            0,
            super::silkscreen::Settings { text_height_nm: style.height_nm, stroke_width_nm: stroke_nm, ..Default::default() },
        );
        let scale_x = style.width_nm as f64 / style.height_nm as f64;
        for point in paths.iter_mut().flatten() {
            point.x_nm = (point.x_nm as f64 * scale_x).round() as i64;
        }
        let Some((left, right)) = paths
            .iter()
            .flatten()
            .map(|p| p.x_nm)
            .fold(None::<(i64, i64)>, |b, x| Some(b.map_or((x, x), |(left, right)| (left.min(x), right.max(x)))))
        else {
            return paths;
        };
        let x_anchor = match style.horizontal {
            TextAlign::Start => left - stroke_nm / 2,
            TextAlign::End => right + stroke_nm / 2,
            TextAlign::Middle => (left + right) / 2,
        };
        let y_anchor = match style.vertical {
            VerticalAlign::Top => 0,
            VerticalAlign::Middle => style.height_nm / 2,
            VerticalAlign::Bottom => style.height_nm,
        };
        let angle = style.rotation_mdeg as f64 / 1000.;
        let (sin, cos) = angle.to_radians().sin_cos();
        for point in paths.iter_mut().flatten() {
            let x = point.x_nm - x_anchor;
            let x = if style.mirrored { -x } else { x };
            let y = point.y_nm - y_anchor;
            let (x, y) = if style.rotation_mdeg.is_multiple_of(1000) {
                super::rotate(x, y, (style.rotation_mdeg / 1000) as u16)
            } else {
                ((x as f64 * cos + y as f64 * sin).round() as i64, (y as f64 * cos - x as f64 * sin).round() as i64)
            };
            *point = Point { x_nm: anchor.x_nm + x, y_nm: anchor.y_nm + y };
        }
        paths
    }

    /// Bound path size and coordinates, rejecting collapsed segments, duplicated closing
    /// vertices, out-of-range physical widths and invalid circular-arc edges. Open paths are
    /// valid editing state; closure never depends on a screen tolerance.
    pub(crate) fn validate(&self) -> Result<(), String> {
        if let Some(code) = &self.code {
            if self.id.is_nil()
                || self.layer.is_nil()
                || self.closed
                || self.filled
                || self.stroke_nm.is_some()
                || self.text.is_some()
                || !self.arcs.is_empty()
                || self.points.len() != 1
            {
                return Err("a code needs one centre point, and has no stroke, fill, arcs, closed path or text style".into());
            }
            code.validate()?;
            if !code.fits_at(self.points[0]) {
                return Err("a code must stay inside the board coordinate range".into());
            }
            return Ok(());
        }
        if let Some(style) = &self.text {
            if self.id.is_nil()
                || self.layer.is_nil()
                || self.closed
                || self.filled
                || !self.arcs.is_empty()
                || self.points.len() != 1
                || !crate::wire::valid_point(&self.points[0])
                || style.content.trim().is_empty()
                || style.content.chars().count() > 128
                || style.content.chars().any(char::is_control)
                || !(100_000..=10_000_000).contains(&style.height_nm)
                || !(100_000..=10_000_000).contains(&style.width_nm)
                || style.rotation_mdeg >= 360_000
                || !self.stroke_nm.is_some_and(|stroke| (super::track::MIN_WIDTH_NM..=style.height_nm / 2).contains(&stroke))
                || self.text_paths().iter().flatten().any(|point| !crate::wire::valid_point(point))
            {
                return Err("Board text requires one bounded anchor, 1–128 printable characters, supported dimensions and a physical stroke.".into());
            }
            return Ok(());
        }
        let min_points = if self.closed && self.arcs.is_empty() { 3 } else { 2 };
        let max_points = if self.filled { MAX_FILLED_POINTS } else { MAX_POINTS };
        if self.id.is_nil()
            || self.layer.is_nil()
            || (self.filled && !self.closed)
            || !(min_points..=max_points).contains(&self.points.len())
            || self.points.iter().any(|point| !crate::wire::valid_point(point))
            || self.points.windows(2).any(|pair| pair[0] == pair[1])
            || (self.closed && self.points.first() == self.points.last())
            || self.stroke_nm.is_some_and(|width| !(super::track::MIN_WIDTH_NM..=super::track::MAX_WIDTH_NM).contains(&width))
        {
            return Err(format!(
                "a drawing needs a non-nil identity/layer, {min_points}–{max_points} bounded distinct consecutive points and a closed path for fill"
            ));
        }
        if self.filled && !self.arcs.is_empty() {
            return Err("filled silkscreen polygons cannot carry circular-arc edges".into());
        }
        if self.filled {
            let path = pcbcraft_geometry::substrate::OutlinePath {
                points: self.points.iter().map(|p| pcbcraft_geometry::substrate::BoardPoint([p.x_nm, p.y_nm])).collect(),
                closed: true,
            };
            pcbcraft_geometry::substrate::outline_contours(&[path]).map_err(|error| format!("invalid filled polygon: {error}"))?;
        }
        let edge_count = if self.closed { self.points.len() } else { self.points.len().saturating_sub(1) };
        let mut seen = BTreeSet::new();
        for arc in &self.arcs {
            if arc.edge >= edge_count || !seen.insert(arc.edge) {
                return Err("arc edge index is out of range or duplicated".into());
            }
            let start = self.points[arc.edge];
            let end = self.points[(arc.edge + 1) % self.points.len()];
            super::arc::validate_arc_geometry(arc.center, start, end)?;
        }
        Ok(())
    }

    /// Filled artwork, text and codes are supported on silk only. Ordinary technical drawings require a stroke.
    pub(crate) fn accepts_layer(&self, purpose: LayerPurpose) -> bool {
        if self.filled || self.is_anchored() {
            purpose == LayerPurpose::Silkscreen
        } else {
            purpose != LayerPurpose::Copper && (purpose == LayerPurpose::Outline || self.stroke_nm.is_some())
        }
    }
}

/// Check independent path and polygon budgets before validating any individual geometry.
pub(crate) fn validate_limits(items: &[Drawing]) -> Result<(), String> {
    let (filled, stroked) =
        items.iter().fold(
            (0, 0),
            |(filled, stroked), item| {
                if item.filled { (filled + item.points.len(), stroked) } else { (filled, stroked + item.points.len()) }
            },
        );
    let text_chars = items.iter().filter_map(|item| item.text.as_ref()).map(|text| text.content.chars().count()).sum::<usize>();
    let code_bytes = items.iter().filter_map(|item| item.code.as_ref()).map(|code| code.content.len()).sum::<usize>();
    if code_bytes > MAX_TOTAL_CODE_BYTES
        || items.len() > MAX_ITEMS
        || stroked > MAX_TOTAL_POINTS
        || filled > MAX_TOTAL_FILLED_POINTS
        || text_chars > MAX_TOTAL_TEXT_CHARS
    {
        return Err("board drawing resource limit exceeded".into());
    }
    Ok(())
}

impl Drawings {
    /// Materialize the view's legacy outline only when an authored drawing edit needs it.
    pub(super) fn capture(view: BoardView<'_>) -> Self {
        view.project().board.drawings.clone().unwrap_or_else(|| {
            let items = view.drawings();
            let layers = view
                .layers()
                .into_iter()
                .filter(|layer| {
                    items.iter().any(|item| item.layer == layer.id)
                        && !view.setup().is_some_and(|setup| setup.layers().iter().any(|existing| existing.id == layer.id))
                })
                .collect();
            Self { layers, items }
        })
    }
    /// Validate the complete layer/graphic candidate before adoption, including every reference.
    /// Technical additions cannot shadow a configured layer, introduce copper, or exceed bounds.
    pub(crate) fn validate(&mut self, project: &Project) -> Result<(), String> {
        let mut layers: BTreeMap<_, _> =
            project.board.setup.as_ref().into_iter().flat_map(|setup| setup.layers()).map(|layer| (layer.id, layer)).collect();
        let mut reserved: BTreeSet<_> = layers.keys().copied().collect();
        if let Some(setup) = &project.board.setup {
            reserved.insert(setup.stackup().id);
            for stratum in &setup.stackup().strata {
                match stratum {
                    Stratum::Dielectric { id, construction, .. } => {
                        reserved.insert(*id);
                        if let Some(construction) = construction {
                            reserved.extend(construction.ply_ids());
                        }
                    }
                    Stratum::ThermalDielectric { id, .. } | Stratum::MetalBase { id, .. } => {
                        reserved.insert(*id);
                    }
                    Stratum::Copper { .. } => {}
                }
            }
        }
        let mut names: BTreeSet<_> = layers.values().map(|layer| layer.name.to_lowercase()).collect();
        for layer in &self.layers {
            if layer.id.is_nil()
                || !reserved.insert(layer.id)
                || layer.purpose != LayerPurpose::Outline
                || layer.side.is_some()
                || layer.name.trim() != layer.name
                || layer.name.is_empty()
                || layer.name.chars().count() > 80
                || layer.name.chars().any(char::is_control)
                || !names.insert(layer.name.to_lowercase())
                || layers.insert(layer.id, layer).is_some()
            {
                return Err("invalid or conflicting Board Outline layer".into());
            }
        }
        if layers.len() > 128 {
            return Err("board drawing layer limit exceeded".into());
        }
        validate_limits(&self.items)?;
        let mut ids = BTreeSet::new();
        for item in &mut self.items {
            item.validate()?;
            item.arcs.sort_by_key(|arc| arc.edge);
            if !ids.insert(item.id) || !layers.get(&item.layer).is_some_and(|layer| item.accepts_layer(layer.purpose)) {
                return Err("duplicate graphic, unknown/copper layer, or missing technical stroke width".into());
            }
        }
        self.layers.sort_by_key(|layer| layer.id);
        self.items.sort_by_key(|item| item.id);
        Ok(())
    }
}

impl Session {
    /// Create, replace or delete one layer graphic atomically. No view state, footprint placement
    /// or connectivity changes; stale/unknown addresses and invalid paths preserve undo and bytes.
    /// `pcb.add_drawing` refuses a `layer` that isn't one of this board's layers (another board's or
    /// a stale ID) with a message naming that ID, and a copper layer with a pointer to
    /// `pcb.add_tracks`. Both refusals are `InvalidParams` and change nothing.
    /// Returns the new drawing's ID when `pcb.add_drawing` published one, otherwise `None`.
    /// `pcb.set_drawing` replaces the arc list as a whole: omitting `arcs` clears existing
    /// arcs, so callers that change only vertices must resend the arcs they want to keep.
    pub(crate) fn edit_board_drawing(&mut self, command: &str, params: &Value) -> Result<Option<Uuid>, CommandError> {
        let mut created = None;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(None)?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let mut data = Drawings::capture(view);
        let before = data.clone();
        if command == ADD_DRAWING {
            let layer: Uuid = serde_json::from_value(params["layer"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
            // A layer ID from another board (or a stale one) is named as such, not reported as copper.
            let record = view.layers().into_iter().find(|record| record.id == layer).ok_or_else(|| {
                CommandError::InvalidParams(format!(
                    "layer {layer} is not a layer of this board; use a layer ID from this board's layers in inspect_project"
                ))
            })?;
            if record.purpose == LayerPurpose::Copper {
                return Err(CommandError::InvalidParams("select a non-copper layer; use pcb.add_tracks for conductive copper".into()));
            }
            if !view.setup().is_some_and(|setup| setup.layers().iter().any(|existing| existing.id == layer))
                && !data.layers.iter().any(|existing| existing.id == layer)
            {
                data.layers.push(record);
            }
            let arcs = parse_drawing_arcs(params)?;
            let id = crate::fresh_id()?;
            created = Some(id);
            data.items.push(Drawing {
                id,
                layer,
                points: serde_json::from_value(params["points"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?,
                text: params
                    .get("text")
                    .map(|value| serde_json::from_value(value.clone()))
                    .transpose()
                    .map_err(|error| CommandError::InvalidParams(error.to_string()))?,
                code: params
                    .get("code")
                    .map(|value| serde_json::from_value(value.clone()))
                    .transpose()
                    .map_err(|error| CommandError::InvalidParams(error.to_string()))?,
                closed: params["closed"].as_bool().unwrap_or(false),
                filled: params["filled"].as_bool().unwrap_or(false),
                stroke_nm: params
                    .get("stroke_nm")
                    .map(|value| serde_json::from_value(value.clone()))
                    .transpose()
                    .map_err(|error| CommandError::InvalidParams(error.to_string()))?,
                arcs,
            });
        } else {
            let id: Uuid = serde_json::from_value(params["drawing"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
            let index = data.items.iter().position(|item| item.id == id).ok_or_else(|| CommandError::NotFound("unknown board drawing".into()))?;
            if command == DELETE_DRAWING {
                data.items.remove(index);
            } else {
                data.items[index].points =
                    serde_json::from_value(params["points"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
                data.items[index].closed = params["closed"].as_bool().unwrap_or(false);
                if let Some(text) = params.get("text") {
                    data.items[index].text =
                        Some(serde_json::from_value(text.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
                }
                if let Some(code) = params.get("code") {
                    data.items[index].code =
                        Some(serde_json::from_value(code.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
                }
                if let Some(filled) = params.get("filled").and_then(Value::as_bool) {
                    data.items[index].filled = filled;
                }
                if let Some(value) = params.get("stroke_nm") {
                    data.items[index].stroke_nm =
                        Some(serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
                }
                data.items[index].arcs = parse_drawing_arcs(params)?;
            }
        }
        data.validate(project).map_err(CommandError::InvalidParams)?;
        if data != before {
            let mut next = project.clone();
            let board = std::sync::Arc::make_mut(&mut next.board);
            board.outline = None;
            board.drawings = Some(data);
            self.change(next)?;
            return Ok(created);
        }
        Ok(None)
    }
}

/// Parse optional circular-arc edges with a consistent invalid-parameter prefix.
fn parse_drawing_arcs(params: &Value) -> Result<Vec<DrawingArc>, CommandError> {
    params
        .get("arcs")
        .map(|value| serde_json::from_value::<Vec<DrawingArc>>(value.clone()))
        .transpose()
        .map_err(|error| CommandError::InvalidParams(format!("invalid circular arc edge: {error}")))
        .map(Option::unwrap_or_default)
}

/// Describe editable geometry without assuming closure or claiming manufacturing validity.
pub(crate) fn geometry_schema(maximum: usize) -> Value {
    json!({"type":"array","minItems":2,"maxItems":maximum,"items":{"type":"object","properties":{
        "x_nm":{"type":"integer","minimum":-crate::schematic::MAX_CENTER_NM,"maximum":crate::schematic::MAX_CENTER_NM},
        "y_nm":{"type":"integer","minimum":-crate::schematic::MAX_CENTER_NM,"maximum":crate::schematic::MAX_CENTER_NM}
    },"required":["x_nm","y_nm"],"additionalProperties":false}})
}

/// Catalog vocabulary for optional circular-arc edges on a drawing polyline.
pub(crate) fn arcs_schema() -> Value {
    json!({"type":"array","maxItems":MAX_POINTS,"items":{"type":"object","additionalProperties":false,
    "required":["edge","center","direction"],
    "properties":{
        "edge":{"type":"integer","minimum":0,"maximum":MAX_POINTS - 1},
        "center":crate::point_schema(),
        "direction":{"type":"string","enum":["clockwise","counterclockwise"]}
    }}})
}

#[cfg(test)]
mod tests;
