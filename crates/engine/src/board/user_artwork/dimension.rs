//! Footprint-local reference dimensions. Their paths and labels are derived from saved anchors.

use super::{Content, LayerRef, Path, Text, TextStyle};
use crate::{board::definition::MAX_OFFSET_NM, schematic::Point};
use serde::{Deserialize, Serialize};

/// A reference dimension with optional notation and stored label placement.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub layer: LayerRef,
    pub dimension: Dimension,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TextStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<Units>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_at: Option<Point>,
}

impl Note {
    /// Resolve local geometry and styled label paths. Invalid local coordinates, annotation text
    /// or a manufacturing layer prevent an authored dimension from reaching a board.
    pub(super) fn paths(&self) -> Result<Vec<Path>, String> {
        if !self.layer.allows_annotations() {
            return Err("footprint dimensions require a user or fabrication layer".into());
        }
        let valid_text = |value: &str| !value.is_empty() && value.chars().count() <= 128 && !value.chars().any(char::is_control);
        if self.precision.is_some_and(|precision| precision > 6)
            || [&self.prefix, &self.suffix, &self.override_text].into_iter().flatten().any(|value| !valid_text(value))
            || self.label_at.is_some_and(|at| !bounded(at))
        {
            return Err("invalid footprint dimension notation".into());
        }
        let style = self.style.unwrap_or(TextStyle {
            height_nm: 1_000_000,
            width_nm: 800_000,
            stroke_nm: 150_000,
            rotation_mdeg: 0,
            horizontal: None,
            vertical: None,
            mirrored: false,
        });
        Text { at: Point { x_nm: 0, y_nm: 0 }, style, content: Content::Literal { value: "M".into() } }.validate(&[])?;
        let geometry = self.dimension.geometry(style.height_nm)?;
        let mut paths: Vec<_> = geometry
            .lines
            .into_iter()
            .map(|points| Path { points, closed: false, stroke_nm: style.stroke_nm, triangles: Vec::new(), curve: None })
            .collect();
        if let Some(label) = geometry.label {
            let units = self.units.unwrap_or_default();
            let precision = self.precision.unwrap_or(3);
            let value = self.override_text.clone().unwrap_or_else(|| match label.value {
                Value::Length(value) => units.format(value, precision),
                Value::Radius(value) => format!("R{}", units.format(value, precision)),
                Value::Text(value) => value.into(),
            });
            let text = Text {
                at: self.label_at.unwrap_or(label.at),
                style,
                content: Content::Literal {
                    value: format!("{}{value}{}", self.prefix.as_deref().unwrap_or_default(), self.suffix.as_deref().unwrap_or_default()),
                },
            };
            text.validate(&[])?;
            paths.extend(text.paths(None, &[]));
        }
        Ok(paths)
    }
}

/// The native anchors of a footprint reference dimension.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Dimension {
    Aligned { from: Point, to: Point, offset_nm: i64 },
    Orthogonal { from: Point, to: Point, axis: Axis, offset_nm: i64 },
    Radial { center: Point, end: Point, leader_end: Point },
    Leader { from: Point, to: Point, label: String },
    Center { at: Point, size_nm: i64 },
}

/// Axis measured by an orthogonal dimension, in footprint coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// Formatting units for a measured dimension. Automatic uses the footprint editor's millimetre units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Units {
    #[default]
    Automatic,
    Mm,
    Mil,
    Inch,
}

/// Where the generated label goes and what authored quantity it displays.
pub(super) struct Label<'a> {
    pub at: Point,
    pub value: Value<'a>,
}

pub(super) enum Value<'a> {
    Length(f64),
    Radius(f64),
    Text(&'a str),
}

/// Measured paths before placement, with no contribution to electrical or physical geometry.
pub(super) struct Geometry<'a> {
    pub lines: Vec<Vec<Point>>,
    pub label: Option<Label<'a>>,
}

impl Units {
    /// Format the selected physical unit after measuring in the native nanometre frame.
    pub(super) fn format(self, nm: f64, precision: u8) -> String {
        let (scale, name) = match self {
            Self::Automatic | Self::Mm => (1_000_000., "mm"),
            Self::Mil => (25_400., "mil"),
            Self::Inch => (25_400_000., "in"),
        };
        format!("{:.*} {name}", usize::from(precision.min(6)), nm / scale)
    }
}

impl Dimension {
    /// Measure the original anchors and produce reference-only paths.
    /// Width is the label height used for the arrow and text spacing.
    pub(super) fn geometry(&self, width: i64) -> Result<Geometry<'_>, String> {
        let geometry = match self {
            Self::Aligned { from, to, offset_nm } => {
                validate_anchors(&[*from, *to], *offset_nm)?;
                let [dx, dy] = difference(*from, *to);
                let length = dx.hypot(dy);
                if length == 0. {
                    return Err("an aligned footprint dimension needs distinct anchors".into());
                }
                let shift = [-dy / length * *offset_nm as f64, dx / length * *offset_nm as f64];
                measured(*from, *to, moved(*from, shift), moved(*to, shift), length, width)?
            }
            Self::Orthogonal { from, to, axis, offset_nm } => {
                validate_anchors(&[*from, *to], *offset_nm)?;
                let (a, b, length) = match axis {
                    Axis::Horizontal => {
                        let y_nm = from.y_nm + offset_nm;
                        (Point { x_nm: from.x_nm, y_nm }, Point { x_nm: to.x_nm, y_nm }, from.x_nm.abs_diff(to.x_nm))
                    }
                    Axis::Vertical => {
                        let x_nm = from.x_nm + offset_nm;
                        (Point { x_nm, y_nm: from.y_nm }, Point { x_nm, y_nm: to.y_nm }, from.y_nm.abs_diff(to.y_nm))
                    }
                };
                measured(*from, *to, a, b, length as f64, width)?
            }
            Self::Radial { center, end, leader_end } => {
                validate_anchors(&[*center, *end, *leader_end], 0)?;
                let [dx, dy] = difference(*center, *end);
                let radius = dx.hypot(dy);
                if radius == 0. || end == leader_end {
                    return Err("a radial footprint dimension needs a radius and a leader".into());
                }
                Geometry {
                    lines: vec![vec![*center, *end, *leader_end], arrow(*end, *center, width)?],
                    label: Some(Label { at: moved(*leader_end, [0., -(width as f64)]), value: Value::Radius(radius) }),
                }
            }
            Self::Leader { from, to, label } => {
                validate_anchors(&[*from, *to], 0)?;
                if label.trim().is_empty() || label.chars().count() > 128 || label.chars().any(char::is_control) {
                    return Err("invalid footprint dimension leader label".into());
                }
                Geometry {
                    lines: vec![vec![*from, *to], arrow(*from, *to, width)?],
                    label: Some(Label { at: moved(*to, [0., -(width as f64)]), value: Value::Text(label) }),
                }
            }
            Self::Center { at, size_nm } => {
                validate_anchors(&[*at], *size_nm)?;
                if *size_nm <= 0 {
                    return Err("a footprint center mark needs a positive size".into());
                }
                let low = (-size_nm / 2) as f64;
                let high = low + *size_nm as f64;
                Geometry {
                    lines: vec![vec![moved(*at, [low, 0.]), moved(*at, [high, 0.])], vec![moved(*at, [0., low]), moved(*at, [0., high])]],
                    label: None,
                }
            }
        };
        if geometry.lines.iter().flatten().any(|point| !bounded(*point)) || geometry.label.as_ref().is_some_and(|label| !bounded(label.at)) {
            return Err("footprint dimension extends outside its local bounds".into());
        }
        Ok(geometry)
    }
}

/// Validate anchors and sizes before any arithmetic, including extreme integer inputs.
fn validate_anchors(points: &[Point], offset: i64) -> Result<(), String> {
    if points.iter().any(|point| !bounded(*point)) || offset.unsigned_abs() > MAX_OFFSET_NM as u64 {
        return Err("footprint dimension anchors and offsets must be within the local bounds".into());
    }
    Ok(())
}

fn bounded(point: Point) -> bool {
    point.x_nm.unsigned_abs().max(point.y_nm.unsigned_abs()) <= MAX_OFFSET_NM as u64
}

fn difference(a: Point, b: Point) -> [f64; 2] {
    [(b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64]
}

fn moved(at: Point, [dx, dy]: [f64; 2]) -> Point {
    Point { x_nm: at.x_nm + dx.round() as i64, y_nm: at.y_nm + dy.round() as i64 }
}

/// Build two extension lines, the measurement span and its arrowheads.
fn measured(from: Point, to: Point, a: Point, b: Point, length: f64, width: i64) -> Result<Geometry<'static>, String> {
    let [dx, dy] = difference(a, b);
    let projected = dx.hypot(dy);
    if projected == 0. {
        return Err("a footprint dimension needs a nonzero span on the measured axis".into());
    }
    let spacing = width as f64 * 0.85;
    let at = moved(a, [dx * 0.5 + dy / projected * spacing, dy * 0.5 - dx / projected * spacing]);
    let mut lines = vec![vec![a, b], arrow(a, b, width)?, arrow(b, a, width)?];
    if from != a {
        lines.push(vec![from, a]);
    }
    if to != b {
        lines.push(vec![to, b]);
    }
    Ok(Geometry { lines, label: Some(Label { at, value: Value::Length(length) }) })
}

/// Keep the arrow scale proportional to the label and bounded by its segment.
fn arrow(tip: Point, back: Point, width: i64) -> Result<Vec<Point>, String> {
    let [dx, dy] = difference(tip, back);
    let length = dx.hypot(dy);
    if length == 0. {
        return Err("a footprint dimension arrow needs distinct points".into());
    }
    let scale = (width as f64 * 0.6).min(length * 0.4) / length;
    Ok(vec![moved(tip, [(dx + dy * 0.35) * scale, (dy - dx * 0.35) * scale]), tip, moved(tip, [(dx - dy * 0.35) * scale, (dy + dx * 0.35) * scale])])
}
