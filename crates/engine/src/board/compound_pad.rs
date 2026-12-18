//! Native compound-pad material in the local coordinate frame of its electrical anchor.

use super::definition::MAX_OFFSET_NM;
use crate::schematic::Point;
use pcbcraft_geometry::planar::Regions;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    Circle,
    Rectangle,
}

/// Editable compound copper. The parent land's width and height specify the anchor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompoundPad {
    pub anchor: Anchor,
    pub primitives: Vec<Primitive>,
}

/// Analytic local geometry. A positive stroke is centered on its defining curve or polygon edge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Primitive {
    Line { start: Point, end: Point, stroke_nm: i64 },
    Arc { start: Point, mid: Point, end: Point, stroke_nm: i64 },
    Circle { center: Point, end: Point, stroke_nm: i64, filled: bool },
    Polygon { points: Vec<Point>, stroke_nm: i64, filled: bool },
}

impl CompoundPad {
    /// Change the handedness of an authored local pad about its X axis.
    /// An arc keeps its defining points, so reflecting them also flips the sweep.
    pub fn reflected_local_y(&self) -> Self {
        let reflect = |p: Point| Point { y_nm: p.y_nm.saturating_neg(), ..p };
        let primitives = self
            .primitives
            .iter()
            .map(|primitive| match primitive {
                Primitive::Line { start, end, stroke_nm } => Primitive::Line { start: reflect(*start), end: reflect(*end), stroke_nm: *stroke_nm },
                Primitive::Arc { start, mid, end, stroke_nm } => {
                    Primitive::Arc { start: reflect(*start), mid: reflect(*mid), end: reflect(*end), stroke_nm: *stroke_nm }
                }
                Primitive::Circle { center, end, stroke_nm, filled } => {
                    Primitive::Circle { center: reflect(*center), end: reflect(*end), stroke_nm: *stroke_nm, filled: *filled }
                }
                Primitive::Polygon { points, stroke_nm, filled } => {
                    Primitive::Polygon { points: points.iter().copied().map(reflect).collect(), stroke_nm: *stroke_nm, filled: *filled }
                }
            })
            .collect();
        Self { anchor: self.anchor, primitives }
    }

    /// Place an analytic pad at its projected anchor with the standard board convention.
    /// Rotate by the local pad angle, mirror X on the back, then rotate by the footprint angle.
    pub fn placed_material(
        &self,
        size_nm: [i64; 2],
        center: Point,
        local_rotation: u16,
        footprint_rotation: u16,
        bottom: bool,
    ) -> Result<Regions, String> {
        place_material(self.material(size_nm)?, center, local_rotation, footprint_rotation, bottom)
    }

    /// Form one continuous copper region containing the source anchor.
    /// Its boundary may keep circular cuts and enclosed openings.
    pub fn material(&self, [width, height]: [i64; 2]) -> Result<Regions, String> {
        if !(1..=64).contains(&self.primitives.len()) || ![width, height].into_iter().all(|axis| (1..=MAX_OFFSET_NM).contains(&axis)) {
            return Err("compound pad needs 1–64 primitives and bounded anchor dimensions".into());
        }
        let anchor = match self.anchor {
            Anchor::Circle if width == height => geometry(Regions::circle([0, 0], width))?,
            Anchor::Rectangle => geometry(Regions::centered_rectangle([width, height]))?,
            _ => return Err("custom pad anchor exceeds the supported shape or precision".into()),
        };
        let mut pieces = Vec::with_capacity(self.primitives.len() + 1);
        pieces.push(anchor);
        for primitive in &self.primitives {
            pieces.push(primitive.material()?);
        }
        let union = Regions::union_all(&pieces).map_err(|error| format!("union of custom pad pieces: {error}"))?;
        if union.region_count() != 1 {
            return Err("compound pad pieces must form one continuous outline".into());
        }
        Ok(union)
    }
}

/// Apply the footprint pose at the caller's projected copper anchor in board nanometres.
pub(super) fn place_material(
    material: Regions,
    center: Point,
    local_rotation: u16,
    footprint_rotation: u16,
    bottom: bool,
) -> Result<Regions, String> {
    let local = i32::from(local_rotation);
    let footprint = i32::from(footprint_rotation);
    let rotation = if bottom { 180 + local - footprint } else { -local - footprint };
    geometry(material.transform_profile([center.x_nm, center.y_nm], 1_000 * rotation, bottom))
}

impl Primitive {
    /// Resolve bounded local line and arc geometry. Invalid dimensions and degenerate shapes fail.
    fn material(&self) -> Result<Regions, String> {
        let point = |p: Point| [p.x_nm, p.y_nm];
        let list_is_bounded =
            |points: &[Point]| points.iter().all(|p| [p.x_nm, p.y_nm].into_iter().all(|axis| (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&axis)));
        let stroke_is_bounded = |stroke: i64, filled: bool| (i64::from(!filled)..=MAX_OFFSET_NM).contains(&stroke);
        match self {
            Self::Line { start, end, stroke_nm } if start != end && list_is_bounded(&[*start, *end]) && stroke_is_bounded(*stroke_nm, false) => {
                geometry(Regions::rounded_core(&[point(*start), point(*end)], *stroke_nm as f64 / 2.0))
            }
            Self::Circle { center, end, stroke_nm, filled }
                if center != end && list_is_bounded(&[*center, *end]) && stroke_is_bounded(*stroke_nm, *filled) =>
            {
                let radius = ((end.x_nm - center.x_nm) as f64).hypot((end.y_nm - center.y_nm) as f64);
                let half = *stroke_nm as f64 / 2.;
                if *filled {
                    geometry(Regions::rounded_core(&[point(*center)], radius + half))
                } else {
                    geometry(Regions::circular_ring(point(*center), radius, half))
                }
            }
            Self::Arc { start, mid, end, stroke_nm } if list_is_bounded(&[*start, *mid, *end]) && stroke_is_bounded(*stroke_nm, false) => {
                geometry(Regions::circular_stroke_through(point(*start), point(*mid), point(*end), *stroke_nm as f64 / 2.0))
            }
            Self::Polygon { points, stroke_nm, filled }
                if (3..=64).contains(&points.len()) && list_is_bounded(points) && stroke_is_bounded(*stroke_nm, *filled) =>
            {
                let points: Vec<_> = points.iter().copied().map(point).collect();
                let mut pieces = Vec::with_capacity(points.len() + usize::from(*filled));
                if *filled {
                    pieces.push(geometry(Regions::polygon(&points))?);
                }
                if *stroke_nm > 0 {
                    let radius = *stroke_nm as f64 / 2.0;
                    for (&start, &end) in points.iter().zip(points.iter().cycle().skip(1)) {
                        pieces.push(geometry(Regions::rounded_core(&[start, end], radius))?);
                    }
                }
                geometry(Regions::union_all(&pieces))
            }
            _ => Err("invalid compound pad primitive".into()),
        }
    }
}

fn geometry(result: pcbcraft_geometry::Result<Regions>) -> Result<Regions, String> {
    result.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compound_pad_preserves_a_ring_hole_and_rejects_detached_copper() {
        let ring = CompoundPad {
            anchor: Anchor::Circle,
            primitives: vec![Primitive::Circle {
                center: Point { x_nm: 600_000, y_nm: 0 },
                end: Point { x_nm: 1_200_000, y_nm: 0 },
                stroke_nm: 160_000,
                filled: false,
            }],
        };
        let bytes = serde_json::to_vec(&ring).unwrap();
        let decoded: CompoundPad = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, ring);
        let material = decoded.material([200_000; 2]).unwrap();
        assert_eq!(material.contains([0, 0]).unwrap(), Some(true));
        assert_eq!(material.contains([600_000, 0]).unwrap(), Some(false));
        assert_eq!(material.boundaries().unwrap()[0].holes.len(), 1);

        let mut detached = ring;
        detached.primitives.push(Primitive::Circle {
            center: Point { x_nm: 4_000_000, y_nm: 0 },
            end: Point { x_nm: 4_200_000, y_nm: 0 },
            stroke_nm: 0,
            filled: true,
        });
        assert!(detached.material([200_000; 2]).unwrap_err().contains("one continuous outline"));
    }

    #[test]
    fn compound_pad_pose_uses_front_and_back_footprint_handedness() {
        let center = Point { x_nm: 5_000_000, y_nm: 6_000_000 };
        let hole_center = Point { x_nm: 600_000, y_nm: 200_000 };
        let pad = CompoundPad {
            anchor: Anchor::Circle,
            primitives: vec![Primitive::Circle {
                center: hole_center,
                end: Point { x_nm: 1_200_000, y_nm: 400_000 },
                stroke_nm: 120_000,
                filled: false,
            }],
        };
        for bottom in [false, true] {
            let region = pad.placed_material([200_000; 2], center, 90, 180, bottom).unwrap();
            let (x, y) = super::super::rotate(hole_center.x_nm, hole_center.y_nm, 90);
            let (x, y) = super::super::rotate(if bottom { -x } else { x }, y, 180);
            assert_eq!(region.contains([center.x_nm + x, center.y_nm + y]).unwrap(), Some(false));
            assert_eq!(region.contains([center.x_nm, center.y_nm]).unwrap(), Some(true));
            let boundary = region.boundaries().unwrap();
            assert_eq!(boundary[0].holes.len(), 1);
            assert!(boundary[0].holes[0].iter().any(|edge| matches!(
                edge,
                pcbcraft_geometry::planar::Edge::Arc { center_nm: [a, b], .. }
                    if (a - (center.x_nm + x) as f64).abs() < 1e-6 && (b - (center.y_nm + y) as f64).abs() < 1e-6
            )));
        }
        assert_eq!(pad.reflected_local_y().reflected_local_y(), pad);
    }

    #[test]
    fn authored_pad_rotation_and_mirror_move_the_material_with_its_anchor() {
        use crate::{board::definition::PadShape, library_graphics::Transform};
        let center = Point { x_nm: 30_000, y_nm: 400_000 };
        let lobe = Point { x_nm: 600_000, y_nm: 200_000 };
        let shape = PadShape::Compound {
            geometry: std::sync::Arc::new(CompoundPad {
                anchor: Anchor::Circle,
                primitives: vec![Primitive::Line { start: Point { x_nm: 0, y_nm: 0 }, end: lobe, stroke_nm: 100_000 }],
            }),
            offset_nm: 0,
            paste_anchor_height_nm: None,
        };
        for mirror_x in [false, true] {
            let transform = Transform { pivot: center, offset: lobe, quarter_turns: 1, mirror_x, mirror_y: false };
            let authored = shape.reflected_local(transform).analytic_material([200_000; 2]).unwrap();
            let posed = place_material(authored, transform.point(center).unwrap(), shape.transformed_rotation(0, transform), 0, false).unwrap();
            let endpoint = transform.point(Point { x_nm: center.x_nm + lobe.x_nm, y_nm: center.y_nm + lobe.y_nm }).unwrap();
            assert_eq!(posed.contains([endpoint.x_nm, endpoint.y_nm]).unwrap(), Some(true));
        }
    }
}
