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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LandGeometry {
    pub width_nm: i64,
    pub height_nm: i64,
    pub rotation: u16,
    pub shape: PadShape,
    #[serde(default, skip_serializing_if = "zero")]
    pub corner_radius_nm: i64,
}

/// A present override must be a named-field object. Omit the key for a uniform pad.
pub(super) fn present_land<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<LandGeometry>, D::Error> {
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
    deserializer.deserialize_map(LandObject).map(Some)
}

fn zero(value: &i64) -> bool {
    *value == 0
}

impl LandGeometry {
    /// Check local placement, dimensions, rotation, and the selected shape's corner radius.
    pub(super) fn valid(self, center: Point) -> bool {
        rectangle(center, self.width_nm, self.height_nm, self.rotation)
            && match self.shape {
                PadShape::Rectangle | PadShape::Oval => self.corner_radius_nm == 0,
                PadShape::RoundedRectangle => (1..=self.width_nm.min(self.height_nm) / 2).contains(&self.corner_radius_nm),
                PadShape::Circle => self.width_nm == self.height_nm && self.corner_radius_nm == 0,
            }
    }

    /// Project a local land without changing the center or diameter of its physical hole.
    pub(super) fn local_corners(self, center: Point) -> [Point; 4] {
        let (left, top) = (-self.width_nm / 2, -self.height_nm / 2);
        let (right, bottom) = (left + self.width_nm, top + self.height_nm);
        [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x, y)| {
            let (x_nm, y_nm) = super::rotate(x, y, self.rotation);
            Point { x_nm: x_nm + center.x_nm, y_nm: y_nm + center.y_nm }
        })
    }

    /// Materialize the exact same integer corner convention as ordinary footprint pads.
    pub(super) fn place(self, center: Point, transform: &impl Fn(Point) -> Point) -> PadLand {
        PadLand {
            center: transform(center),
            corners: self.local_corners(center).map(transform),
            size_nm: (self.width_nm, self.height_nm),
            shape: self.shape,
            corner_radius_nm: self.corner_radius_nm,
        }
    }
}

/// One circular plated through-hole pad. The default land covers the mounting face and all
/// inner layers. An override applies only to the face opposite the mounting face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatedPadStack {
    center: Point,
    default_land: LandGeometry,
    opposite_land: Option<LandGeometry>,
    drill_nm: i64,
}

impl PlatedPadStack {
    /// Validate both lands against the same local center and finished circular hole.
    pub fn new(center: Point, default_land: LandGeometry, opposite_land: Option<LandGeometry>, drill_nm: i64) -> Result<Self, &'static str> {
        let valid = |land: LandGeometry| {
            // Integer rotation can round the projected land in either direction.
            land.valid(center)
                && drill_nm > 0
                && drill_nm < land.width_nm.min(land.height_nm)
                && land.place(center, &|point| point).contour().boundary_margin_nm(center) > drill_nm as f64 / 2.
        };
        if !valid(default_land) {
            return Err("the default copper land must enclose the plated drill with a positive annular ring");
        }
        if opposite_land.is_some_and(|land| !valid(land)) {
            return Err("the opposite copper land must enclose the plated drill with a positive annular ring");
        }
        Ok(Self { center, default_land, opposite_land, drill_nm })
    }

    /// Resolve one placement against a validated stackup. Both lands use the same placement
    /// transform, with bottom-side mirror before rotation. Flipping swaps the relative faces,
    /// while the physical drill span and layer order stay fixed.
    pub fn resolve(self, setup: &BoardSetup, origin: Point, rotation: u16, bottom: bool) -> Result<ResolvedPlatedPadStack, &'static str> {
        if !crate::wire::valid_point(&origin) || rotation >= 360 {
            return Err("the footprint placement is outside supported bounds");
        }
        let CopperLayers::Resolved { layers, .. } = CopperLayers::resolve(Some(setup), CopperBinding::AllCopper, bottom) else {
            return Err("the plated padstack needs a configured copper stackup");
        };
        let opposite_layer = if bottom { layers.first() } else { layers.last() }.copied().ok_or("the copper stackup has no layers")?;
        let transform = |point: Point| super::placed_point(origin, rotation, bottom, point);
        Ok(ResolvedPlatedPadStack {
            layers,
            drill_center: transform(self.center),
            drill_nm: self.drill_nm,
            default_land: self.default_land.place(self.center, &transform),
            opposite_land: self.opposite_land.map(|land| (opposite_layer, land.place(self.center, &transform))),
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
        Some(self.opposite_land.filter(|(candidate, _)| *candidate == layer).map_or(self.default_land, |(_, land)| land))
    }
}

#[cfg(test)]
mod tests;
