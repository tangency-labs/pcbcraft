//! Source geometry for custom pad primitives, before native pad or process resolution.

use super::{Node, Point, nm, optional_word, point, required_word, unique};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Circle,
    Rectangle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clearance {
    Outline,
    ConvexHull,
}

/// The original anchor, clearance policy, and ordered shapes in pad-local coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Geometry {
    pub anchor: Anchor,
    pub clearance: Clearance,
    pub primitives: Vec<Primitive>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Primitive {
    pub shape: Shape,
    pub stroke_nm: i64,
    pub filled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    Line { start: Point, end: Point },
    Arc { start: Point, mid: Point, end: Point },
    Circle { center: Point, end: Point },
    Polygon(Vec<Point>),
}

/// Filled straight-edged source geometry that can be lowered to one native outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolygonLand {
    pub anchor: Anchor,
    pub points: Vec<Point>,
    pub stroke_nm: i64,
    pub additional: Vec<Vec<Point>>,
}

/// One filled circle with an exactly representable whole-nanometre diameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircleLand {
    pub anchor: Anchor,
    pub center: Point,
    pub diameter_nm: i64,
}

impl Geometry {
    /// Collect straight filled primitives for lowering. The resulting contour and anchor still need validation.
    pub fn polygon_land(&self) -> Option<PolygonLand> {
        let (first, rest) = self.primitives.split_first()?;
        let points = |piece: &Primitive| match &piece.shape {
            Shape::Polygon(points) if piece.filled => straight_vertices(points),
            _ => None,
        };
        if !rest.is_empty() && (first.stroke_nm != 0 || self.clearance != Clearance::Outline) {
            return None;
        }
        let additional = rest.iter().map(|piece| (piece.stroke_nm == 0).then(|| points(piece)).flatten()).collect::<Option<Vec<_>>>()?;
        let points = points(first)?;
        if self.clearance == Clearance::ConvexHull && !convex_pad_outline(&points) {
            return None;
        }
        Some(PolygonLand { anchor: self.anchor, points, stroke_nm: first.stroke_nm, additional })
    }

    /// Recognize a single round primitive when its diameter is exact. The caller checks anchor coverage.
    pub fn circle_land(&self) -> Option<CircleLand> {
        let [Primitive { shape: Shape::Circle { center, end }, stroke_nm, filled: true }] = self.primitives.as_slice() else { return None };
        let dx = i128::from(end.x_nm) - i128::from(center.x_nm);
        let dy = i128::from(end.y_nm) - i128::from(center.y_nm);
        if [dx, dy].into_iter().any(|axis| axis.abs() > 2 * i128::from(crate::MAX_NM)) || *stroke_nm < 0 {
            return None;
        }
        let diameter_squared = 4 * (dx * dx + dy * dy);
        let diameter = diameter_squared.isqrt();
        if diameter == 0 || diameter_squared != diameter * diameter {
            return None;
        }
        Some(CircleLand { anchor: self.anchor, center: *center, diameter_nm: i64::try_from(diameter + i128::from(*stroke_nm)).ok()? })
    }
}

/// Most vertices read from one filled custom-pad polygon.
const MAX_FILLED_VERTICES: usize = 256;

/// Decode the complete record. An unsupported option or primitive prevents partial conversion.
pub(super) fn read(node: &Node<'_>) -> Option<Geometry> {
    if ["chamfer", "chamfer_ratio", "rect_delta"].iter().any(|key| node.child(key).is_some()) {
        return None;
    }
    let options = unique(node, "options").ok()??;
    let anchor = match required_word(options, "anchor").ok()? {
        "circle" => Anchor::Circle,
        "rect" => Anchor::Rectangle,
        _ => return None,
    };
    let clearance = match optional_word(options, "clearance").ok()? {
        None | Some("outline") => Clearance::Outline,
        Some("convexhull") => Clearance::ConvexHull,
        _ => return None,
    };
    let pieces = unique(node, "primitives").ok()??.args();
    if !(1..=32).contains(&pieces.len()) {
        return None;
    }
    let primitives = pieces.iter().map(primitive).collect::<Option<Vec<_>>>()?;
    Some(Geometry { anchor, clearance, primitives })
}

/// Convex-hull clearance can use the copper outline only when the two coincide.
fn convex_pad_outline(points: &[Point]) -> bool {
    let count = points.len();
    let turns = (0..count).map(|i| {
        let (a, b, c) = (points[i], points[(i + 1) % count], points[(i + 2) % count]);
        let (x, y) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
        let (u, v) = (i128::from(c.x_nm) - i128::from(b.x_nm), i128::from(c.y_nm) - i128::from(b.y_nm));
        (x * v - y * u).signum()
    });
    let mut nonzero = turns.filter(|turn| *turn != 0);
    nonzero.next().is_some_and(|side| nonzero.all(|turn| turn == side))
}

fn straight_vertices(points: &[Point]) -> Option<Vec<Point>> {
    let count = points.len();
    // Remove only redundant vertices on a straight edge, preserving reversals for validation.
    let points: Vec<_> = (0..count)
        .filter_map(|i| {
            let (a, b, c) = (points[(i + count - 1) % count], points[i], points[(i + 1) % count]);
            let (x, y) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
            let (u, v) = (i128::from(c.x_nm) - i128::from(b.x_nm), i128::from(c.y_nm) - i128::from(b.y_nm));
            (!(x * v == y * u && x * u + y * v > 0)).then_some(b)
        })
        .collect();
    (points.len() >= 3).then_some(points)
}

/// Accept supported filled and stroked shapes with each required coordinate present.
fn primitive(node: &Node<'_>) -> Option<Primitive> {
    let at = |key| unique(node, key).ok().flatten().filter(|row| row.args().len() == 2).and_then(point);
    let stroke_nm = nm(required_word(node, "width").ok()?.parse().ok()?)?;
    let fill = optional_word(node, "fill").ok()?;
    let filled = match fill {
        None | Some("no" | "none") => false,
        Some("yes" | "solid") => true,
        _ => return None,
    };
    if stroke_nm < 0 || (!filled && stroke_nm == 0) {
        return None;
    }
    let fields = node.args().len() - usize::from(fill.is_some());
    let shape = match node.head()? {
        "gr_line" if !filled && fields == 3 => {
            let start = at("start")?;
            let end = at("end")?;
            if start == end {
                return None;
            }
            Shape::Line { start, end }
        }
        "gr_arc" if !filled && fields == 4 => {
            let start = at("start")?;
            let mid = at("mid")?;
            let end = at("end")?;
            if start == mid || mid == end || end == start {
                return None;
            }
            Shape::Arc { start, mid, end }
        }
        "gr_circle" if fields == 3 => {
            let center = at("center")?;
            let end = at("end")?;
            if center == end {
                return None;
            }
            Shape::Circle { center, end }
        }
        "gr_rect" if fields == 3 => {
            let start = at("start")?;
            let end = at("end")?;
            if start.x_nm == end.x_nm || start.y_nm == end.y_nm {
                return None;
            }
            Shape::Polygon(vec![start, Point { x_nm: end.x_nm, y_nm: start.y_nm }, end, Point { x_nm: start.x_nm, y_nm: end.y_nm }])
        }
        "gr_poly" if fields == 2 => {
            let vertices = unique(node, "pts").ok()??.args();
            // Filled outlines carry plotted corner arcs as many short edges. The engine cuts the
            // longer ones into native pieces; an unfilled outline has to fit one piece.
            let most = if filled { MAX_FILLED_VERTICES } else { 32 };
            // One more record may repeat the first corner to close the ring.
            if !(3..=most + 1).contains(&vertices.len()) {
                return None;
            }
            let mut points = vertices
                .iter()
                .map(|point_node| (point_node.head() == Some("xy") && point_node.args().len() == 2).then(|| point(point_node)).flatten())
                .collect::<Option<Vec<_>>>()?;
            // Some tools write the first corner again to close the ring. A repeated neighbour adds
            // no edge, so dropping it leaves the copper unchanged.
            points.dedup();
            while points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            if !(3..=most).contains(&points.len()) {
                return None;
            }
            Shape::Polygon(points)
        }
        _ => return None,
    };
    Some(Primitive { shape, stroke_nm, filled })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circle_land_checks_coordinate_range_before_squaring() {
        let mut geometry = Geometry {
            anchor: Anchor::Circle,
            clearance: Clearance::Outline,
            primitives: vec![Primitive {
                shape: Shape::Circle { center: Point { x_nm: i64::MIN, y_nm: 0 }, end: Point { x_nm: i64::MAX, y_nm: 0 } },
                stroke_nm: 0,
                filled: true,
            }],
        };
        assert!(geometry.circle_land().is_none());
        geometry.primitives[0].shape = Shape::Circle { center: Point { x_nm: -300_000, y_nm: -400_000 }, end: Point { x_nm: 0, y_nm: 0 } };
        assert_eq!(geometry.circle_land().unwrap().diameter_nm, 1_000_000);
    }

    /// The corner limit counts the ring itself, so a repeated closing corner is free.
    #[test]
    fn a_repeated_closing_corner_does_not_count_towards_the_limit() {
        let read = |corners: usize, closed: bool, fill: &str| {
            let ring = (0..corners).map(|i| format!("(xy {i} {})", i * i)).chain(closed.then(|| "(xy 0 0)".to_owned()));
            let source = format!("(gr_poly (pts {}) (width 0.1) (fill {fill}))", ring.collect::<Vec<_>>().join(" "));
            let source = format!("(kicad_pcb {source})");
            let (mut reader, _) = crate::sexp::Reader::open(&source).unwrap();
            primitive(&reader.next_item().unwrap().unwrap()).is_some()
        };
        for (most, fill) in [(MAX_FILLED_VERTICES, "yes"), (32, "no")] {
            assert!(read(most, false, fill) && read(most, true, fill));
            assert!(!read(most + 1, false, fill) && !read(most + 1, true, fill));
        }
    }
}
