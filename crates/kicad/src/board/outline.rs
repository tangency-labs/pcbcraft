//! Board-level Edge.Cuts centerlines, as recorded in the KiCad board file.

use super::{Error, Node, Point, point, required_word, unique};

/// An outline centerline in the owner’s coordinates: board space for board records and
/// footprint-local space for footprint records. Stroke width is presentation only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edge {
    Line(Point, Point),
    Arc(Point, Point, Point),
    Rectangle(Point, Point),
    Circle(Point, Point),
    Polygon(Vec<Point>),
}

/// Read an Edge.Cuts primitive and refuse ambiguous or unsupported geometry.
pub(super) fn read(node: &Node<'_>, index: usize) -> Result<Edge, Error> {
    let kind = node.head().unwrap_or_default();
    let bad = |reason| Error::InvalidRecord(format!("KiCad Edge.Cuts record {index} ({kind}): {reason}"));
    required_word(node, "layer").map_err(bad)?;
    let at = |key| unique(node, key)?.filter(|item| item.args().len() == 2).and_then(point).ok_or(key);
    let edge = match kind.strip_prefix("gr_").or_else(|| kind.strip_prefix("fp_")).unwrap_or_default() {
        "line" => Edge::Line(at("start").map_err(bad)?, at("end").map_err(bad)?),
        "arc" => Edge::Arc(at("start").map_err(bad)?, at("mid").map_err(bad)?, at("end").map_err(bad)?),
        "rect" => Edge::Rectangle(at("start").map_err(bad)?, at("end").map_err(bad)?),
        "circle" => Edge::Circle(at("center").map_err(bad)?, at("end").map_err(bad)?),
        "poly" => {
            let vertices = unique(node, "pts").map_err(bad)?.ok_or_else(|| bad("missing polygon points"))?;
            if !(3..=256).contains(&vertices.args().len()) {
                return Err(bad("polygon needs 3–256 points"));
            }
            let points = vertices
                .args()
                .iter()
                .map(|item| {
                    (item.head() == Some("xy") && item.args().len() == 2).then(|| point(item)).flatten().ok_or_else(|| bad("invalid polygon point"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Edge::Polygon(points)
        }
        _ => return Err(bad("unsupported outline geometry")),
    };
    Ok(edge)
}

/// Find the mechanical layer even when a malformed record repeats the field.
pub(super) fn is_edge(node: &Node<'_>) -> bool {
    node.all("layer").any(|layer| layer.text(0) == Some("Edge.Cuts"))
}
