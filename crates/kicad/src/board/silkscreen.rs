//! Board-level silkscreen polygons, retaining face, path and authored stroke independently.

use super::{Edge, Node, Point, nm, optional_word, outline, point, unique};

/// One polygon drawn directly on a copper-facing silkscreen layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilkPolygon {
    pub bottom: bool,
    pub filled: bool,
    pub stroke_nm: Option<i64>,
    pub points: Vec<Point>,
}

/// One line, arc, rectangle or circle drawn directly on a silkscreen layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilkShape {
    pub bottom: bool,
    pub filled: bool,
    /// The authored outline width; `None` only for a filled shape without an outline.
    pub stroke_nm: Option<i64>,
    pub edge: Edge,
}

/// Editable standalone text written with KiCad's regular stroke style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilkText {
    pub content: String,
    pub bottom: bool,
    pub at: Point,
    pub rotation_mdeg: u32,
    pub height_nm: i64,
    pub width_nm: i64,
    pub thickness_nm: i64,
    pub horizontal: i8,
    pub vertical: i8,
    pub mirrored: bool,
}

enum TextKind {
    Board,
    SingleLine,
    Property,
}

/// Only standalone board labels can expand into multiple native drawing records.
pub(super) fn board_text(node: &Node<'_>, bottom: bool) -> Result<SilkText, &'static str> {
    text_with_content(node, bottom, 0, TextKind::Board)
}

/// Preserve supported effects and give names to styling that would change the text.
pub(super) fn text(node: &Node<'_>, bottom: bool) -> Result<SilkText, &'static str> {
    text_with_content(node, bottom, usize::from(node.head() == Some("fp_text")), TextKind::SingleLine)
}

/// A footprint property carries its value in the second position and may be hidden.
pub(super) fn property_text(node: &Node<'_>) -> Result<SilkText, &'static str> {
    text_with_content(node, false, 1, TextKind::Property)
}

/// Decode text layout, including the stored layout of a hidden footprint property.
fn text_with_content(node: &Node<'_>, bottom: bool, content_index: usize, kind: TextKind) -> Result<SilkText, &'static str> {
    let content = node.text(content_index).ok_or("missing text")?;
    let allow_hidden = matches!(kind, TextKind::Property);
    let multiline = matches!(kind, TextKind::Board);
    if content.trim().is_empty() || content.chars().take(129).count() > 128 || content.chars().any(|c| c.is_control() && !(multiline && c == '\n')) {
        return Err("empty, over-limit text or unsupported control character");
    }
    let layer = unique(node, "layer")?.ok_or("missing text layer")?;
    if layer.args().len() != 1 {
        return Err("knockout text is unsupported");
    }
    let position = unique(node, "at")?.ok_or("missing text anchor")?;
    let at = point(position).ok_or("invalid text anchor")?;
    let rotation_mdeg = match position.args().len() {
        2 => 0,
        3 => {
            let angle = position.number(2).ok_or("invalid text angle")?;
            ((angle.rem_euclid(360.) * 1000.).round() as u32) % 360_000
        }
        _ => return Err("invalid text anchor"),
    };
    let effects = unique(node, "effects")?.ok_or("missing text effects")?;
    let hidden = node.child("hide").is_some_and(|hide| hide.text(0) != Some("no"))
        || node.args().iter().skip(content_index + 1).any(|part| part.word() == Some("hide"));
    if (!allow_hidden && hidden)
        || effects.args().iter().any(|entry| !matches!(entry.head(), Some("font" | "justify")) && !(allow_hidden && entry.word() == Some("hide")))
    {
        return Err("hidden text or unsupported text effects");
    }
    let font = unique(effects, "font")?.ok_or("missing font")?;
    if font.args().iter().any(|entry| !matches!(entry.head(), Some("face" | "size" | "thickness")))
        || optional_word(font, "face")?.is_some_and(|name| name != "KiCad Font")
    {
        return Err("custom fonts, bold, italic, and line spacing are unsupported");
    }
    let size = unique(font, "size")?.ok_or("missing text size")?;
    if size.args().len() != 2 {
        return Err("invalid text size");
    }
    let height_nm = size.number(0).and_then(nm).ok_or("invalid text height")?;
    let width_nm = size.number(1).and_then(nm).ok_or("invalid text width")?;
    let thickness_nm =
        optional_word(font, "thickness")?.map(|v| v.parse().ok().and_then(nm)).unwrap_or(Some(height_nm / 6)).ok_or("invalid text thickness")?;
    let (mut horizontal, mut vertical, mut mirrored) = (0, 0, false);
    if let Some(justify) = unique(effects, "justify")? {
        for word in justify.args() {
            match word.word() {
                Some("left") if horizontal == 0 => horizontal = -1,
                Some("right") if horizontal == 0 => horizontal = 1,
                Some("top") if vertical == 0 => vertical = -1,
                Some("bottom") if vertical == 0 => vertical = 1,
                Some("mirror") if !mirrored => mirrored = true,
                _ => return Err("unknown or conflicting text justification"),
            }
        }
    }
    Ok(SilkText { content: content.to_owned(), bottom, at, rotation_mdeg, height_nm, width_nm, thickness_nm, horizontal, vertical, mirrored })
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
    let width = stroke_width(node, filled)?;
    let stroke_nm = (width != 0).then_some(width);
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

/// Read a line, arc, rectangle or circle with a solid or default stroke. Returns `None` for a
/// dashed or hatched style, rounded rectangle corners, a filled line or arc, and geometry that
/// can't be read, such as the centre-and-angle arcs of older files.
pub(super) fn shape(node: &Node<'_>, bottom: bool) -> Option<SilkShape> {
    if unique(node, "layer").ok()??.args().len() != 1 || node.child("radius").is_some_and(|radius| radius.number(0) != Some(0.)) {
        return None;
    }
    let filled = match optional_word(node, "fill").ok()? {
        Some("yes" | "solid") => true,
        None | Some("no" | "none") => false,
        _ => return None,
    };
    let edge = outline::read(node, 0).ok()?;
    if filled && matches!(edge, Edge::Line(..) | Edge::Arc(..)) {
        return None;
    }
    let width = stroke_width(node, filled)?;
    Some(SilkShape { bottom, filled, stroke_nm: (width != 0).then_some(width), edge })
}

/// Read a supported solid outline, including a fill with no outline stroke.
pub(super) fn stroke_width(node: &Node<'_>, filled: bool) -> Option<i64> {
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
    match width {
        Some(width) if width.args().len() == 1 => {
            let value = nm(width.number(0)?)?;
            match value {
                0 if filled => Some(0),
                1.. => Some(value),
                _ => None,
            }
        }
        None if filled => Some(0),
        _ => None,
    }
}
