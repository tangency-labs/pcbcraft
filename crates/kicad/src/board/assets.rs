//! Read footprint reference metadata without resolving the referenced files.

use super::{Node, nm, optional_word, unique};

/// Model placement as written by modern KiCad in a footprint record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyModel {
    pub path: String,
    pub offset_nm: Option<[i64; 3]>,
    pub rotation_mdeg: Option<[u32; 3]>,
    pub scale_ppm: Option<[u32; 3]>,
    pub opacity_ppm: Option<u32>,
    pub visible: Option<bool>,
}

/// Read model provenance and its authored transform without resolving the path.
pub(super) fn body_model(node: &Node<'_>) -> Result<BodyModel, &'static str> {
    let path = node
        .text(0)
        .filter(|path| !path.is_empty() && path.len() <= 2048 && path.trim() == *path && !path.chars().any(char::is_control))
        .ok_or("invalid model path")?;
    for item in &node.args()[1..] {
        if !matches!(item.head(), Some("offset" | "scale" | "rotate" | "opacity" | "hide")) && item.word() != Some("hide") {
            return Err("unsupported model reference setting");
        }
    }
    let offset_nm = axes(node, "offset", |value| nm(value).filter(|n| n.unsigned_abs() <= 100_000_000))?;
    let rotation_mdeg = axes(node, "rotate", |value| value.is_finite().then(|| crate::millidegrees(value) as u32))?;
    let scale_ppm = axes(node, "scale", |value| {
        let scaled = (value * 1_000_000.).round();
        (1. ..=100_000_000.).contains(&scaled).then_some(scaled as u32)
    })?;
    let opacity_ppm = optional_word(node, "opacity")?
        .map(|raw| {
            let value: f64 = raw.parse().map_err(|_| "invalid model opacity")?;
            (0. ..=1.).contains(&value).then_some((value * 1_000_000.).round() as u32).ok_or("invalid model opacity")
        })
        .transpose()?;
    let bare = node.args()[1..].iter().filter(|item| item.word() == Some("hide")).count();
    let visible = match (bare, unique(node, "hide")?) {
        (0, None) => None,
        (1, None) => Some(false),
        (0, Some(hide)) => match (hide.args().len(), hide.text(0)) {
            (0, _) | (1, Some("yes")) => Some(false),
            (1, Some("no")) => Some(true),
            _ => return Err("invalid model visibility"),
        },
        _ => return Err("duplicate model visibility"),
    };
    Ok(BodyModel { path: path.into(), offset_nm, rotation_mdeg, scale_ppm, opacity_ppm, visible })
}

/// Return None for a missing transform and an error for a duplicate field,
/// malformed coordinates or failed unit conversion.
fn axes<T>(node: &Node<'_>, key: &'static str, convert: impl Fn(f64) -> Option<T>) -> Result<Option<[T; 3]>, &'static str> {
    unique(node, key)?
        .map(|field| {
            let [xyz] = field.args() else { return Err(key) };
            if xyz.head() != Some("xyz") || xyz.args().len() != 3 {
                return Err(key);
            }
            let axis = |index| xyz.number(index).and_then(&convert).ok_or(key);
            Ok([axis(0)?, axis(1)?, axis(2)?])
        })
        .transpose()
}
