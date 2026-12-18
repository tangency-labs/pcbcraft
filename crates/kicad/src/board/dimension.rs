//! Decode reference dimensions using the published KiCad S-expression format.

use super::{Point, nm, optional_word, point, positive, required_word, silkscreen, unique};
use crate::sexp::Node;

/// A footprint dimension as serialized on a placed KiCad board.
/// The file uses board-relative handles, unlike ordinary footprint graphics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dimension {
    pub kind: Kind,
    pub anchors: [Point; 2],
    pub stroke_nm: i64,
    pub text: Option<silkscreen::SilkText>,
    pub units: Option<u8>,
    pub precision: Option<u8>,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub override_text: Option<String>,
    pub simplified_style: bool,
}

/// A dimension's source handles and kind-specific parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Aligned { offset_nm: i64 },
    Orthogonal { vertical: bool, offset_nm: i64 },
    Radial { leader_length_nm: i64 },
    Leader,
    Center,
}

/// Read bounded anchor and label data while flagging notation finer than the native model.
pub(super) fn read(node: &Node<'_>) -> Option<Dimension> {
    let pts = unique(node, "pts").ok()??;
    let mut coordinates = pts.all("xy");
    let anchors = [point(coordinates.next()?)?, point(coordinates.next()?)?];
    if coordinates.next().is_some() || pts.args().len() != 2 {
        return None;
    }
    let offset = || nm(unique(node, "height").ok()??.number(0)?);
    let kind = match required_word(node, "type").ok()? {
        "aligned" => Kind::Aligned { offset_nm: offset()? },
        "orthogonal" => Kind::Orthogonal {
            vertical: match required_word(node, "orientation").ok()? {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            offset_nm: offset()?,
        },
        "radial" => Kind::Radial { leader_length_nm: positive(unique(node, "leader_length").ok()??, 0)? },
        "leader" => Kind::Leader,
        "center" => Kind::Center,
        _ => return None,
    };
    let style = unique(node, "style").ok()??;
    let stroke_nm = positive(unique(style, "thickness").ok()??, 0)?;
    let text = unique(node, "gr_text").ok()?.map(|text| silkscreen::text(text, false)).transpose().ok()?;
    if matches!(kind, Kind::Leader) && text.is_none() {
        return None;
    }
    let format = unique(node, "format").ok()?;
    let read_word = |name| format.map(|format| optional_word(format, name)).transpose().ok().flatten().flatten();
    let number = |name| read_word(name).and_then(|value| value.parse::<u8>().ok());
    let units = number("units");
    let precision = number("precision");
    let source_text = read_word("override_value").map(str::to_owned);
    let suffix_format = number("units_format").unwrap_or(1);
    let simplify_label = suffix_format != 1 || read_word("suppress_zeroes") == Some("yes") || precision.is_some_and(|value| value >= 6);
    // Source display text already includes the prefix, suffix and units.
    let authored_label = text.as_ref().filter(|text| !text.content.is_empty()).filter(|_| simplify_label || source_text.is_some());
    let uses_authored_label = authored_label.is_some();
    let override_text = authored_label.map(|text| text.content.clone()).or(source_text);
    let simplified_style = simplify_label
        || text.as_ref().is_some_and(|text| text.thickness_nm != stroke_nm)
        || style.args().iter().any(|entry| match entry.head() {
            Some("thickness") => false,
            Some("text_position_mode") => entry.number(0) == Some(1.),
            Some("extension_height" | "extension_offset" | "text_frame") => entry.number(0) != Some(0.),
            _ => true,
        });
    Some(Dimension {
        kind,
        anchors,
        stroke_nm,
        text,
        units,
        precision: precision.filter(|value| *value < 6),
        prefix: (!uses_authored_label).then(|| read_word("prefix").map(str::to_owned)).flatten(),
        suffix: (!uses_authored_label).then(|| read_word("suffix").map(str::to_owned)).flatten(),
        override_text,
        simplified_style,
    })
}
