//! Board-level silkscreen polygons, retaining face, path and authored stroke independently.

use super::{Node, Point, nm, optional_word, point, unique};

/// One polygon drawn directly on a copper-facing silkscreen layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilkPolygon {
    pub bottom: bool,
    pub filled: bool,
    pub stroke_nm: Option<i64>,
    pub points: Vec<Point>,
}

/// Board silk records are distinct from local footprint artwork.
pub(super) fn face(node: &Node<'_>) -> Option<bool> {
    match node.child("layer")?.text(0)? {
        "F.SilkS" => Some(false),
        "B.SilkS" => Some(true),
        _ => None,
    }
}

/// Read a polygon with a solid or default stroke, including KiCad's zero-width filled logos.
pub(super) fn polygon(node: &Node<'_>, bottom: bool) -> Option<SilkPolygon> {
    let layer = unique(node, "layer").ok()??;
    if layer.args().len() != 1 {
        return None;
    }
    let filled = match optional_word(node, "fill").ok()? {
        Some("yes" | "solid") => true,
        None | Some("no" | "none") => false,
        _ => return None,
    };
    let stroke = unique(node, "stroke").ok()?;
    let legacy_width = unique(node, "width").ok()?;
    if stroke.is_some() && legacy_width.is_some() {
        return None;
    }
    let width = match stroke {
        Some(stroke) => {
            if !matches!(optional_word(stroke, "type").ok()?, None | Some("default" | "solid")) {
                return None;
            }
            unique(stroke, "width").ok()?
        }
        None => legacy_width,
    };
    let stroke_nm = match width {
        Some(width) if width.args().len() == 1 => {
            let value = nm(width.number(0)?)?;
            match value {
                0 if filled => None,
                1.. => Some(value),
                _ => return None,
            }
        }
        None if filled => None,
        _ => return None,
    };
    let vertices = unique(node, "pts").ok()??;
    if !(3..=2049).contains(&vertices.args().len()) {
        return None;
    }
    let mut points = vertices
        .args()
        .iter()
        .map(|item| if item.head() == Some("xy") && item.args().len() == 2 { point(item) } else { None })
        .collect::<Option<Vec<_>>>()?;
    if points.first() == points.last() {
        points.pop();
    }
    (3..=2048).contains(&points.len()).then_some(SilkPolygon { bottom, filled, stroke_nm, points })
}
