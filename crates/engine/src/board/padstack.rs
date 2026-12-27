//! Copper lands and holes resolve independently against a physical stackup.

use super::{
    definition::{CopperBinding, PadShape, rectangle},
    setup::BoardSetup,
    view::{CopperLayers, PadLand},
};
use crate::schematic::Point;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A concentric copper land. Rotation is counterclockwise around the pad center.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LandGeometry {
    pub width_nm: i64,
    pub height_nm: i64,
    pub rotation: u16,
    pub shape: PadShape,
    #[serde(default, skip_serializing_if = "zero")]
    pub corner_radius_nm: i64,
}

/// Get the stable physical order, ignoring dielectric strata and presentation layer names.
pub(crate) fn copper_order(setup: &BoardSetup) -> Vec<Uuid> {
    setup
        .stackup()
        .strata
        .iter()
        .filter_map(|stratum| match stratum {
            super::setup::Stratum::Copper { layer, .. } => Some(*layer),
            _ => None,
        })
        .collect()
}

/// Reusable copper layer selectors, counted from the mounting face on each board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "side", rename_all = "snake_case", deny_unknown_fields)]
pub enum CopperSelector {
    Mounting,
    Opposite,
    Inner { index: u8 },
}

impl CopperSelector {
    /// Resolve against the front-to-back physical copper order. The first inner layer is 1.
    pub fn resolve(self, order: &[Uuid], bottom: bool) -> Option<Uuid> {
        let offset = match self {
            Self::Mounting => 0,
            Self::Opposite if order.len() >= 2 => order.len() - 1,
            Self::Opposite => return None,
            Self::Inner { index } if index > 0 && usize::from(index) + 1 < order.len() => usize::from(index),
            Self::Inner { .. } => return None,
        };
        if bottom { order.iter().rev().nth(offset) } else { order.get(offset) }.copied()
    }
}

/// A land or process aperture with an offset from the physical pad center.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OffsetLand {
    pub geometry: LandGeometry,
    pub offset: Point,
}

impl OffsetLand {
    /// Return the local shape center, checking the offset independently of the pad center.
    pub(crate) fn center(&self, pad: Point) -> Option<Point> {
        super::valid_reference_offset(self.offset)
            .then(|| Point { x_nm: pad.x_nm.saturating_add(self.offset.x_nm), y_nm: pad.y_nm.saturating_add(self.offset.y_nm) })
    }

    /// Validate shape and position, including the complete opening when this land surrounds a drill.
    pub(crate) fn valid(&self, pad: Point, drill_nm: Option<i64>) -> bool {
        let Some(center) = self.center(pad) else { return false };
        self.geometry.valid(center)
            && drill_nm.is_none_or(|diameter| self.geometry.place(center, &|point| point).contour().boundary_margin_nm(pad) > diameter as f64 / 2.)
    }

    /// Project the feature with the same footprint transform as the pad and the drill.
    pub fn place(&self, pad: Point, transform: &impl Fn(Point) -> Point) -> Option<PadLand> {
        Some(self.geometry.place(self.center(pad)?, transform))
    }

    pub(super) fn place_on(&self, pad: Point, footprint: &super::Footprint) -> Option<PadLand> {
        Some(self.geometry.place_on(self.center(pad)?, footprint))
    }
}

/// Explicit geometry or an explicitly absent feature. Omitted overrides inherit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayerFeature {
    Omitted,
    Shape { land: OffsetLand },
}

impl LayerFeature {
    /// Project a feature that has geometry and keep a deliberate omission empty.
    pub(super) fn place_on(&self, center: Point, footprint: &super::Footprint) -> Option<PadLand> {
        match self {
            Self::Shape { land } => land.place_on(center, footprint),
            Self::Omitted => None,
        }
    }

    /// Check geometry whenever the override defines a physical shape.
    fn valid(&self, center: Point, drill_nm: Option<i64>, paste: bool) -> bool {
        match self {
            Self::Shape { land } => (paste || !land.geometry.shape.has_paste_anchor_addback()) && land.valid(center, drill_nm),
            Self::Omitted => true,
        }
    }
}

/// A copper override independent of the shared default land and hole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopperOverride {
    pub layer: CopperSelector,
    pub feature: LayerFeature,
}

/// Independently specified process openings, expressed relative to mounting.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PadStack {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copper: Vec<CopperOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub mounting_mask: Option<LayerFeature>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub opposite_mask: Option<LayerFeature>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub mounting_paste: Option<LayerFeature>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub opposite_paste: Option<LayerFeature>,
    /// Two or more separate paste openings on the mounting face, for a windowed stencil. They
    /// replace that face's single paste aperture, carry no copper, and need footprint format 15, 21 or 22,
    /// or board format 67 when only a board-local pad override carries them.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "present_openings")]
    pub mounting_paste_openings: Vec<OffsetLand>,
    /// Two or more separate paste openings on the opposite face, with the same rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "present_openings")]
    pub opposite_paste_openings: Vec<OffsetLand>,
}

/// Most separate paste openings one pad face can carry.
pub const MAX_PASTE_OPENINGS: usize = 64;

/// A present opening list must hold at least two openings, so a single opening keeps its
/// `mounting_paste` or `opposite_paste` encoding and an empty list cannot vanish on save.
fn present_openings<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<OffsetLand>, D::Error> {
    let openings = Vec::<OffsetLand>::deserialize(deserializer)?;
    if !(2..=MAX_PASTE_OPENINGS).contains(&openings.len()) {
        return Err(serde::de::Error::custom(format!("a paste opening list holds 2 to {MAX_PASTE_OPENINGS} openings")));
    }
    Ok(openings)
}

impl PadStack {
    pub(super) fn has_analytic_lands(&self) -> bool {
        self.copper
            .iter()
            .map(|entry| &entry.feature)
            .chain([&self.mounting_mask, &self.opposite_mask, &self.mounting_paste, &self.opposite_paste].into_iter().flatten())
            .any(|feature| matches!(feature, LayerFeature::Shape { land } if land.geometry.shape.uses_analytic_material()))
    }

    /// Whether any explicit copper or process feature needs polygon support.
    pub(super) fn has_polygon(&self) -> bool {
        self.copper
            .iter()
            .map(|entry| &entry.feature)
            .chain([&self.mounting_mask, &self.opposite_mask, &self.mounting_paste, &self.opposite_paste].into_iter().flatten())
            .any(|feature| matches!(feature, LayerFeature::Shape { land } if land.geometry.shape.is_polygon()))
    }

    /// Whether any override needs the format-14 outline semantics.
    pub(super) fn has_concave_polygon(&self) -> bool {
        self.copper
            .iter()
            .map(|entry| &entry.feature)
            .chain([&self.mounting_mask, &self.opposite_mask, &self.mounting_paste, &self.opposite_paste].into_iter().flatten())
            .any(|feature| matches!(feature, LayerFeature::Shape { land } if land.geometry.shape.needs_concave_format()))
    }

    /// Every authored land of the stack: copper, mask and paste, with separate paste openings.
    pub(crate) fn lands_mut(&mut self) -> impl Iterator<Item = &mut OffsetLand> {
        self.copper
            .iter_mut()
            .map(|entry| &mut entry.feature)
            .chain(
                [&mut self.mounting_mask, &mut self.opposite_mask, &mut self.mounting_paste, &mut self.opposite_paste]
                    .into_iter()
                    .filter_map(Option::as_mut),
            )
            .filter_map(|feature| match feature {
                LayerFeature::Shape { land } => Some(land),
                LayerFeature::Omitted => None,
            })
            .chain(self.mounting_paste_openings.iter_mut())
            .chain(self.opposite_paste_openings.iter_mut())
    }

    /// Transform the authored orientations and offset vectors around the pad's own center,
    /// including every separate paste opening. Fails when an offset leaves native bounds.
    pub(crate) fn transformed(mut self, transform: crate::library_graphics::Transform) -> Result<Self, String> {
        let zero = Point { x_nm: 0, y_nm: 0 };
        let vector = crate::library_graphics::Transform { pivot: zero, offset: zero, ..transform };
        for land in self.lands_mut() {
            land.offset = vector.point(land.offset)?;
            land.geometry.rotation = land.geometry.shape.transformed_rotation(land.geometry.rotation, transform);
            land.geometry.shape = land.geometry.shape.reflected_local(transform);
        }
        Ok(self)
    }

    /// Separate paste openings on the mounting or opposite face. Empty when that face uses
    /// its single paste aperture or the pad-derived opening.
    pub fn paste_openings(&self, mounting: bool) -> &[OffsetLand] {
        if mounting { &self.mounting_paste_openings } else { &self.opposite_paste_openings }
    }

    /// Whether either face has a windowed paste pattern, which needs footprint format 15, 21 or 22.
    pub fn has_paste_openings(&self) -> bool {
        !self.mounting_paste_openings.is_empty() || !self.opposite_paste_openings.is_empty()
    }

    /// Check both faces' separate paste openings against the pad they belong to. Each face lists
    /// either nothing or 2 to [`MAX_PASTE_OPENINGS`] openings and then has no single paste
    /// aperture. Every opening is a rectangle, rounded rectangle, circle or oval with positive
    /// size and a valid offset; its bounding rectangle lies on the convex copper land of the same
    /// face (the face's copper override, else the shared land); and no two openings overlap or
    /// touch. A component-side pad has no opposite-face copper, so it rejects opposite-face
    /// openings. The reference land's own size and offset are checked before it is placed, so an
    /// out-of-range land is reported instead of overflowing. Process paste margins do not resize
    /// the openings. Returns the first rule broken.
    pub(crate) fn validate_paste_openings(&self, pad: &super::definition::RectPad) -> Result<(), &'static str> {
        for mounting in [true, false] {
            let openings = self.paste_openings(mounting);
            if openings.is_empty() {
                continue;
            }
            if !(2..=MAX_PASTE_OPENINGS).contains(&openings.len()) {
                return Err("a face lists 2 to 64 separate paste openings");
            }
            let single = if mounting { &self.mounting_paste } else { &self.opposite_paste };
            if single.is_some() {
                return Err("a face uses either one paste opening or a list of openings, not both");
            }
            if !mounting && pad.copper == CopperBinding::ComponentSide {
                return Err("separate paste openings need a copper land on the same face; a component-side pad has no opposite-face copper");
            }
            let reference = self.paste_reference_land(pad, mounting).ok_or("separate paste openings need a copper land on the same face")?;
            if reference.geometry.shape.uses_analytic_material() || reference.geometry.shape.needs_concave_format() {
                return Err("separate paste openings need a convex rectangle, rounded rectangle, circle, oval or polygon land");
            }
            if !reference.valid(pad.center, None) {
                return Err("separate paste openings need a copper land with a positive size and an offset within bounds");
            }
            let land = reference.place(pad.center, &|point| point).ok_or("the copper land offset is outside native bounds")?;
            let contour = land.contour();
            let mut placed = Vec::with_capacity(openings.len());
            for opening in openings {
                if !matches!(opening.geometry.shape, PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Circle | PadShape::Oval) {
                    return Err("a separate paste opening is a rectangle, rounded rectangle, circle or oval");
                }
                if !opening.valid(pad.center, None) {
                    return Err("a separate paste opening needs a positive size, a valid corner radius and an offset within bounds");
                }
                let opening = opening.place(pad.center, &|point| point).ok_or("a separate paste opening offset is outside native bounds")?;
                if opening.corners.iter().any(|&corner| contour.boundary_margin_nm(corner) < 0.) {
                    return Err("a separate paste opening extends beyond the pad's copper land");
                }
                placed.push(opening.contour());
            }
            for (index, a) in placed.iter().enumerate() {
                if placed[index + 1..].iter().any(|b| a.touches(b)) {
                    return Err("separate paste openings must not overlap or touch");
                }
            }
        }
        Ok(())
    }

    /// Resolve the land that holds one face's paste openings in footprint coordinates: an explicit
    /// copper override for that face, else the shared land. A pad stack never coexists with a
    /// legacy opposite-face land. None when the face's copper is deliberately omitted.
    fn paste_reference_land(&self, pad: &super::definition::RectPad, mounting: bool) -> Option<OffsetLand> {
        let side = if mounting { CopperSelector::Mounting } else { CopperSelector::Opposite };
        let zero = Point { x_nm: 0, y_nm: 0 };
        match self.copper.iter().find(|entry| entry.layer == side).map(|entry| &entry.feature) {
            Some(LayerFeature::Shape { land }) => Some(land.clone()),
            Some(LayerFeature::Omitted) => None,
            None => Some(OffsetLand { geometry: pad.land(), offset: zero }),
        }
    }

    /// Check that each selector is unique and supported for this pad construction.
    pub(super) fn valid(&self, center: Point, binding: CopperBinding, drill: Option<i64>, slotted: bool) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        self != &Self::default()
            && !(slotted && !self.copper.is_empty())
            && self.copper.iter().all(|entry| {
                seen.insert(entry.layer)
                    && match entry.layer {
                        CopperSelector::Mounting => true,
                        CopperSelector::Opposite => binding == CopperBinding::AllCopper,
                        CopperSelector::Inner { index } => binding == CopperBinding::AllCopper && (1..=62).contains(&index),
                    }
                    && !(binding == CopperBinding::ComponentSide
                        && entry.feature == LayerFeature::Omitted
                        && !self.has_paste_openings()
                        && ![&self.mounting_mask, &self.opposite_mask, &self.mounting_paste, &self.opposite_paste]
                            .into_iter()
                            .any(|feature| matches!(feature, Some(LayerFeature::Shape { .. }))))
                    && entry.feature.valid(center, drill, false)
                    && match &entry.feature {
                        LayerFeature::Shape { land } => land.geometry.continuous_copper(),
                        LayerFeature::Omitted => true,
                    }
            })
            && [&self.mounting_mask, &self.opposite_mask].into_iter().flatten().all(|feature| feature.valid(center, None, false))
            && [&self.mounting_paste, &self.opposite_paste].into_iter().flatten().all(|feature| feature.valid(center, None, true))
    }
}

/// A present override must be a named-field object. Omit the key for a uniform pad.
pub(super) fn present_land<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Box<LandGeometry>>, D::Error> {
    struct LandObject;
    impl<'de> serde::de::Visitor<'de> for LandObject {
        type Value = LandGeometry;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a copper land object")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<LandGeometry, M::Error> {
            LandGeometry::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(LandObject).map(|land| Some(Box::new(land)))
}

fn zero(value: &i64) -> bool {
    *value == 0
}

impl LandGeometry {
    /// Check local placement, dimensions, rotation, and the selected shape's corner radius.
    pub(super) fn valid(&self, center: Point) -> bool {
        rectangle(center, self.width_nm, self.height_nm, self.rotation)
            && match &self.shape {
                PadShape::Rectangle | PadShape::Oval => self.corner_radius_nm == 0,
                PadShape::RoundedRectangle => (1..=self.width_nm.min(self.height_nm) / 2).contains(&self.corner_radius_nm),
                PadShape::Circle => self.width_nm == self.height_nm && self.corner_radius_nm == 0,
                PadShape::Polygon { points, stroke_nm } => self.corner_radius_nm == 0 && PadShape::valid_polygon(points, *stroke_nm),
                PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => {
                    self.corner_radius_nm == 0 && self.shaped_material(center, 0, false).is_ok_and(|material| !material.is_empty())
                }
            }
    }

    /// Check the topology after erosion for copper only. Process apertures may split.
    pub(super) fn continuous_copper(&self) -> bool {
        !matches!(self.shape, PadShape::Compound { offset_nm, .. } if offset_nm != 0)
            || self.shape.analytic_material([self.width_nm, self.height_nm]).is_ok_and(|material| material.region_count() == 1)
    }

    /// Project a local land without changing the center or diameter of its physical hole.
    pub(super) fn local_corners(&self, center: Point) -> [Point; 4] {
        let (left, top) = (-self.width_nm / 2, -self.height_nm / 2);
        let (right, bottom) = (left + self.width_nm, top + self.height_nm);
        [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x, y)| {
            let (x_nm, y_nm) = super::rotate(x, y, self.rotation);
            Point { x_nm: x_nm + center.x_nm, y_nm: y_nm + center.y_nm }
        })
    }

    /// Graphics are authored in footprint space, unlike the land-local ring queries below.
    pub(crate) fn footprint_contour(&self, center: Point) -> Option<super::geometry::Contour> {
        self.valid(center).then(|| self.place(center, &|point| point).contour())
    }

    /// Validate the actual placement but keep the contour relative to its land center.
    /// Translating analytic edges in floating point can change an exact minimum ring.
    pub(super) fn native_contour(&self, center: Point) -> Option<(Point, super::geometry::Contour)> {
        self.valid(center).then(|| (center, self.place(Point { x_nm: 0, y_nm: 0 }, &|point| point).contour()))
    }

    /// Materialize the exact same integer corner convention as ordinary footprint pads.
    pub(super) fn place(&self, center: Point, transform: &impl Fn(Point) -> Point) -> PadLand {
        self.place_with_pose(center, transform, 0, false)
    }

    pub(super) fn place_on(&self, center: Point, footprint: &super::Footprint) -> PadLand {
        self.place_with_pose(center, &|point| footprint.point(point), footprint.rotation, footprint.bottom)
    }

    fn place_with_pose(&self, center: Point, transform: &impl Fn(Point) -> Point, rotation: u16, bottom: bool) -> PadLand {
        let center_on_board = transform(center);
        PadLand {
            center: center_on_board,
            corners: self.local_corners(center).map(transform),
            size_nm: (self.width_nm, self.height_nm),
            shape: self.shape.map_polygon(|p| {
                let (x_nm, y_nm) = super::rotate(p.x_nm, p.y_nm, self.rotation);
                transform(Point { x_nm: center.x_nm + x_nm, y_nm: center.y_nm + y_nm })
            }),
            analytic: self.analytic_at(center_on_board, rotation, bottom),
            corner_radius_nm: self.corner_radius_nm,
            cardinal: self.rotation.is_multiple_of(90),
        }
    }

    pub(super) fn analytic_at(&self, center: Point, rotation: u16, bottom: bool) -> Option<super::view::AnalyticLand> {
        if !self.shape.uses_analytic_material() {
            return None;
        }
        self.shaped_material(center, rotation, bottom).ok().map(super::view::AnalyticLand::new)
    }

    fn shaped_material(&self, center: Point, rotation: u16, bottom: bool) -> Result<pcbcraft_geometry::planar::Regions, String> {
        let material = self.shape.analytic_material([self.width_nm, self.height_nm])?;
        super::compound_pad::place_material(material, center, self.rotation, rotation, bottom)
    }
}

/// One circular plated through-hole pad. The default land covers the mounting face and all
/// inner layers. An override applies only to the face opposite the mounting face.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatedPadStack {
    center: Point,
    default_land: LandGeometry,
    opposite_land: Option<LandGeometry>,
    drill_nm: i64,
}

impl PlatedPadStack {
    /// Validate both lands against the same local center and finished circular hole.
    pub fn new(center: Point, default_land: LandGeometry, opposite_land: Option<LandGeometry>, drill_nm: i64) -> Result<Self, &'static str> {
        let valid = |land: &LandGeometry| {
            // Integer rotation can round the projected land in either direction.
            land.valid(center)
                && land.continuous_copper()
                && drill_nm > 0
                && drill_nm < land.width_nm.min(land.height_nm)
                && land.place(center, &|point| point).contour().boundary_margin_nm(center) > drill_nm as f64 / 2.
        };
        if !valid(&default_land) {
            return Err("the default copper land must enclose the plated drill with a positive annular ring");
        }
        if opposite_land.as_ref().is_some_and(|land| !valid(land)) {
            return Err("the opposite copper land must enclose the plated drill with a positive annular ring");
        }
        Ok(Self { center, default_land, opposite_land, drill_nm })
    }

    /// Resolve one placement against a validated stackup. Both lands use the same placement
    /// transform, with bottom-side mirror before rotation. Flipping swaps the relative faces,
    /// while the physical drill span and layer order stay fixed.
    pub fn resolve(&self, setup: &BoardSetup, origin: Point, rotation: u16, bottom: bool) -> Result<ResolvedPlatedPadStack, &'static str> {
        if !crate::wire::valid_point(&origin) || rotation >= 360 {
            return Err("the footprint placement is outside supported bounds");
        }
        let CopperLayers::Resolved { layers, .. } = CopperLayers::resolve(Some(setup), CopperBinding::AllCopper, bottom) else {
            return Err("the plated padstack needs a configured copper stackup");
        };
        if layers.is_empty() {
            return Err("the copper stackup has no layers");
        }
        let transform = |point: Point| super::placed_point(origin, rotation, bottom, point);
        let opposite_land = match self.opposite_land.as_ref() {
            Some(land) => {
                let opposite_layer =
                    CopperSelector::Opposite.resolve(&layers, bottom).ok_or("an opposite copper land requires at least two copper layers")?;
                Some((opposite_layer, land.place_with_pose(self.center, &transform, rotation, bottom)))
            }
            None => None,
        };
        Ok(ResolvedPlatedPadStack {
            layers,
            drill_center: transform(self.center),
            drill_nm: self.drill_nm,
            default_land: self.default_land.place_with_pose(self.center, &transform, rotation, bottom),
            opposite_land,
        })
    }
}

/// The finished hole and effective lands for one board placement. The drill center and diameter
/// are shared by the entire physical stack and cannot vary by copper layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPlatedPadStack {
    layers: Vec<Uuid>,
    drill_center: Point,
    drill_nm: i64,
    default_land: PadLand,
    opposite_land: Option<(Uuid, PadLand)>,
}

impl ResolvedPlatedPadStack {
    /// Physical copper layer order from front to back, independent of the mounting face.
    pub fn copper_layers(&self) -> &[Uuid] {
        &self.layers
    }

    /// One finished circular drill and its plated barrel span, in front-to-back order.
    pub fn drill(&self) -> (Point, i64, &[Uuid]) {
        (self.drill_center, self.drill_nm, self.copper_layers())
    }

    /// Resolve the selected copper layer; other boards and technical layers have no land.
    pub fn copper_land_on(&self, layer: Uuid) -> Option<PadLand> {
        if !self.layers.contains(&layer) {
            return None;
        }
        Some(self.opposite_land.as_ref().filter(|(candidate, _)| *candidate == layer).map_or(&self.default_land, |(_, land)| land).clone())
    }
}

/// Shared command for the PCB Layout Pad Properties panel and connected editors.
pub const SET_PAD_PROPERTIES: &str = "pcb.set_pad_properties";

/// Validate the command's closed payload before the board can be edited.
pub(crate) fn valid_properties(value: &serde_json::Value) -> bool {
    serde_json::from_value::<Option<super::definition::RectPad>>(value.clone()).is_ok_and(|pad| pad.is_none_or(|pad| pad.valid()))
}

/// Expose the exact pinned default and this placement's effective pad properties together.
#[derive(Clone, Debug)]
pub struct PlacedPadProperties<'a> {
    pub default: &'a super::definition::RectPad,
    pub effective: &'a super::definition::RectPad,
    pub overridden: bool,
    pub locked: bool,
}

impl<'a> super::view::BoardView<'a> {
    /// Inspect the addressed physical pad. Compatibility markers have no editable geometry.
    pub fn pad_properties(self, footprint: &str, pad: &str) -> Option<PlacedPadProperties<'a>> {
        let placed = self.placement(footprint)?;
        let definition = self.project().board.definition_for(placed)?;
        let default = definition.pads.iter().find(|candidate| candidate.number == pad)?;
        let local = placed.pad_overrides.get(pad);
        Some(PlacedPadProperties { default, effective: local.unwrap_or(default), overridden: local.is_some(), locked: placed.locked })
    }
}

/// Validate one placed footprint's pad stacks and board-local replacements against its pinned
/// definition and current copper stackup. Callers precompute `has_padstacks` once per pinned
/// definition so shared ordinary footprints stay out of per-placement pad scans.
pub(crate) fn validate_footprint(
    board: &super::Board,
    footprint: &super::Footprint,
    order: Option<&[Uuid]>,
    has_padstacks: bool,
) -> Result<(), String> {
    if !has_padstacks && footprint.pad_overrides.is_empty() {
        return Ok(());
    }
    let definition = board.definition_for(footprint);
    if order.is_none() && (has_padstacks || footprint.pad_overrides.values().any(|pad| pad.pad_stack.is_some() || pad.opposite_copper.is_some())) {
        return Err("layer-specific pads require a configured copper stackup".into());
    }
    for (number, pad) in &footprint.pad_overrides {
        let default = definition.and_then(|d| d.pads.iter().find(|candidate| candidate.number == *number));
        if pad.castellated || default.is_some_and(|pad| pad.castellated) {
            return Err(format!("Footprint {} pad {number}: board-local pad overrides do not support castellated pads", footprint.id));
        }
        if !default.is_some_and(|default| {
            let mut default = default.clone();
            default.process = None;
            default.finished_hole = None;
            pad.process.is_none()
                && pad.finished_hole.is_none()
                && pad.number == *number
                && pad.center == default.center
                && pad.copper == default.copper
                && pad.valid()
                && pad != &default
        }) {
            return Err(format!("Footprint {} has an invalid board override for pad {number}", footprint.id));
        }
        // The library's tolerance still applies, so it must also fit the overridden hole.
        let hole = super::definition::RectPad { finished_hole: default.and_then(|default| default.finished_hole), ..pad.clone() };
        hole.validate_finished_hole().map_err(|why| format!("Footprint {} pad {number}: {why}", footprint.id))?;
        let process = default
            .and_then(|default| default.process)
            .unwrap_or_default()
            .inherit(definition.and_then(|definition| definition.process).unwrap_or_default());
        process.validate_apertures(pad).map_err(|why| format!("Footprint {} pad {number} process opening: {why}", footprint.id))?;
    }
    if has_padstacks
        || footprint
            .pad_overrides
            .values()
            .any(|pad| pad.opposite_copper.is_some() || pad.pad_stack.as_ref().is_some_and(|stack| !stack.copper.is_empty()))
    {
        for default in definition.into_iter().flat_map(|definition| &definition.pads) {
            let pad = footprint.pad_overrides.get(&default.number).unwrap_or(default);
            let stack_invalid = pad.pad_stack.as_ref().is_some_and(|stack| {
                !stack.copper.is_empty()
                    && !order.is_some_and(|order| stack.copper.iter().all(|entry| entry.layer.resolve(order, footprint.bottom).is_some()))
            });
            let opposite_invalid =
                pad.opposite_copper.is_some() && !order.is_some_and(|order| CopperSelector::Opposite.resolve(order, footprint.bottom).is_some());
            if stack_invalid || opposite_invalid {
                return Err(format!("Footprint {} pad {} needs a compatible copper stackup", footprint.id, pad.number));
            }
        }
    }
    Ok(())
}

/// Check compatible reusable bindings and validate board-local replacements against the pinned
/// pad and current copper stackup. The same check serves published edits and native reopen.
pub(crate) fn validate_board(board: &super::Board) -> Result<(), String> {
    let padstack_definitions: std::collections::BTreeSet<_> =
        board.definitions.iter().filter_map(|(key, definition)| definition.has_padstacks().then_some(key)).collect();
    if padstack_definitions.is_empty() && board.footprints().iter().all(|footprint| footprint.pad_overrides.is_empty()) {
        return Ok(());
    }
    let order = board.setup.as_ref().map(copper_order);
    for footprint in board.footprints() {
        let has_padstacks = !padstack_definitions.is_empty() && footprint.key().is_some_and(|key| padstack_definitions.contains(&key));
        validate_footprint(board, footprint, order.as_deref(), has_padstacks)?;
    }
    Ok(())
}

/// Refuse topology changes that would retarget an existing authored layer selector.
pub(super) fn validate_topology_change(board: &super::Board, before: &BoardSetup, after: &BoardSetup) -> Result<(), String> {
    let old = copper_order(before);
    let new = copper_order(after);
    if old == new {
        return Ok(());
    }
    for footprint in board.footprints() {
        for pad in board.definition_for(footprint).into_iter().flat_map(|definition| &definition.pads) {
            let effective = footprint.pad_overrides.get(&pad.number).unwrap_or(pad);
            let stack_moved = effective.pad_stack.as_ref().is_some_and(|stack| {
                stack.copper.iter().any(|entry| entry.layer.resolve(&old, footprint.bottom) != entry.layer.resolve(&new, footprint.bottom))
            });
            let opposite_moved = effective.opposite_copper.is_some()
                && CopperSelector::Opposite.resolve(&old, footprint.bottom) != CopperSelector::Opposite.resolve(&new, footprint.bottom);
            if stack_moved || opposite_moved {
                return Err(format!(
                    "The stackup change would move a copper land on footprint {} pad {} to a different layer",
                    footprint.id, pad.number
                ));
            }
        }
    }
    Ok(())
}

impl crate::Session {
    /// Set or reset a single board-local pad override in one verified, undoable edit.
    pub(crate) fn set_pad_properties(&mut self, params: &serde_json::Value) -> Result<(), crate::CommandError> {
        use crate::CommandError;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.board_target().ok_or_else(|| CommandError::Unavailable("open a board first".into()))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("open a board first".into()))?;
        let id = params["footprint"].as_str().unwrap_or_default();
        let number = params["pad"].as_str().unwrap_or_default();
        let properties = view.pad_properties(id, number).ok_or_else(|| CommandError::NotFound("unknown physical pad".into()))?;
        let mut replacement = serde_json::from_value::<Option<super::definition::RectPad>>(params["properties"].clone())
            .map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let mut default = properties.default.clone();
        let inherited_process = default.process.take();
        let inherited_hole = default.finished_hole.take();
        if let Some(pad) = &mut replacement {
            if pad.process.is_some() && pad.process != inherited_process {
                return Err(CommandError::InvalidParams("Edit pad zone process settings in the footprint definition.".into()));
            }
            pad.process = None;
            if pad.finished_hole.is_some() && pad.finished_hole != inherited_hole {
                return Err(CommandError::InvalidParams("Edit the hole tolerance and press-fit in the footprint definition.".into()));
            }
            pad.finished_hole = None;
        }
        if replacement.as_ref() == Some(&default) {
            replacement = None;
        }
        if replacement.as_ref() == properties.overridden.then_some(properties.effective) {
            return Ok(());
        }
        let placed = view.placement(id).ok_or_else(|| CommandError::NotFound("unknown footprint".into()))?;
        super::transform::require_unlocked_placements(project, [Some(placed)])?;
        let mut next = project.clone();
        let board = std::sync::Arc::make_mut(&mut next.board);
        let index = board
            .footprints
            .binary_search_by_key(&placed.id, |footprint| footprint.id)
            .map_err(|_| CommandError::NotFound("unknown footprint".into()))?;
        board.pad_override_format = true;
        let overrides = &mut board.footprints[index].pad_overrides;
        if let Some(replacement) = replacement {
            overrides.insert(number.into(), replacement);
        } else {
            overrides.remove(number);
        }
        validate_board(board).map_err(CommandError::InvalidParams)?;
        let after = next.board_view(target).ok_or_else(|| CommandError::Unavailable("open a board first".into()))?;
        if super::track::pad_edit_loses_contact(view, after, id, number) {
            return Err(CommandError::InvalidParams("the pad edit would disconnect existing copper".into()));
        }
        if let Some(join) = super::track::short_for_pad_edit(&next, id, number).map_err(CommandError::InvalidParams)? {
            return Err(join.refuse(|a, b| format!("the pad edit would connect nets {a} and {b}"), &Default::default()));
        }
        self.change(next)
    }
}

#[cfg(test)]
pub(crate) mod tests;
