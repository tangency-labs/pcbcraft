//! Machine-readable codes drawn as board artwork. Only the text and its settings are authored;
//! the painted squares are derived from them, so an edited text can never leave an old pattern.

use crate::schematic::Point;
use qrcodegen::{QrCode, QrCodeEcc};
use serde::{Deserialize, Serialize};

/// Smallest and largest side of one module, the square a code is built from.
pub const MIN_MODULE_NM: i64 = 100_000;
pub const MAX_MODULE_NM: i64 = 5_000_000;
/// Longest accepted text, in bytes, before and after project parameters are filled in.
pub const MAX_CONTENT_BYTES: usize = 512;
/// Empty modules a QR reader needs on every side of the symbol (ISO/IEC 18004).
pub const QUIET_MODULES: i64 = 4;

/// The kind of symbol to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Symbology {
    Qr,
}

/// How much of a QR symbol may be damaged and still be read: about 7, 15, 25 or 30 percent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCorrection {
    Low,
    #[default]
    Medium,
    Quartile,
    High,
}

impl From<ErrorCorrection> for QrCodeEcc {
    /// Map each level to the encoder's level of the same name.
    fn from(level: ErrorCorrection) -> Self {
        match level {
            ErrorCorrection::Low => Self::Low,
            ErrorCorrection::Medium => Self::Medium,
            ErrorCorrection::Quartile => Self::Quartile,
            ErrorCorrection::High => Self::High,
        }
    }
}

/// One code on a drawing, whose only point is the centre of the symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Code {
    pub symbology: Symbology,
    pub content: String,
    #[serde(default)]
    pub error_correction: ErrorCorrection,
    /// Side of one module. The symbol grows with its text, in whole modules.
    pub module_nm: i64,
    /// Counter-clockwise turn in degrees, as for board text: 0, 90, 180 or 270.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rotation_deg: u16,
    /// Reversed left to right before turning, as artwork on the back of the board has to be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirrored: bool,
    /// Paint the light modules and the quiet zone instead of the dark ones, for a layer that is
    /// lighter than the board, such as white silkscreen on a dark solder mask.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inverted: bool,
}

fn is_zero(value: &u16) -> bool {
    *value == 0
}

/// An axis-aligned painted rectangle, by its lowest and highest corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

impl Rect {
    /// The corners in drawing order, for a closed filled path.
    pub fn corners(self) -> [Point; 4] {
        let Self { min, max } = self;
        [min, Point { x_nm: max.x_nm, y_nm: min.y_nm }, max, Point { x_nm: min.x_nm, y_nm: max.y_nm }]
    }
}

/// The modules of one encoded symbol as they appear on the board, after turning and mirroring.
struct Symbol {
    dark: Vec<Vec<bool>>,
}

impl Code {
    /// Check the settings and that the text fits a symbol. Text with project parameters is
    /// checked again when it is filled in.
    ///
    /// # Errors
    /// Returns the first setting out of range, or that the text is too long for one symbol.
    pub fn validate(&self) -> Result<(), String> {
        if self.content.is_empty() || self.content.len() > MAX_CONTENT_BYTES {
            return Err(format!("a code needs text of 1 to {MAX_CONTENT_BYTES} bytes"));
        }
        if !(MIN_MODULE_NM..=MAX_MODULE_NM).contains(&self.module_nm) {
            return Err(format!("a code's module size must be {MIN_MODULE_NM} to {MAX_MODULE_NM} nm"));
        }
        if !matches!(self.rotation_deg, 0 | 90 | 180 | 270) {
            return Err("a code turns by 0, 90, 180 or 270 degrees".into());
        }
        self.symbol().map(|_| ())
    }

    /// This code with the project parameters in its text filled in. The original is kept when
    /// the result cannot be encoded or does not fit at the supplied board position.
    pub(super) fn resolved(&self, project: &crate::Project, centre: Option<Point>) -> std::borrow::Cow<'_, Self> {
        if crate::parameters::needs_resolution(&self.content) {
            let shown = Self { content: project.resolve_text(None, &self.content).text, ..self.clone() };
            if shown != *self && shown.validate().is_ok() && centre.is_none_or(|at| shown.fits_at(at)) {
                return std::borrow::Cow::Owned(shown);
            }
        }
        std::borrow::Cow::Borrowed(self)
    }

    /// Whether the code around `centre`, clear margin included, lies inside the board coordinate
    /// range. The settings must have passed [`Self::validate`]; text that cannot be encoded fits
    /// nowhere. The centre is checked first, since a saved file may hold any coordinate.
    pub(super) fn fits_at(&self, centre: Point) -> bool {
        crate::wire::valid_point(&centre)
            && self.bounds(centre).is_some_and(|area| crate::wire::valid_point(&area.min) && crate::wire::valid_point(&area.max))
    }

    /// Encode the text at the smallest symbol that holds it and orient the modules.
    fn symbol(&self) -> Result<Symbol, String> {
        let Symbology::Qr = self.symbology;
        let code =
            QrCode::encode_text(&self.content, self.error_correction.into()).map_err(|_| "the text is too long for one QR code".to_string())?;
        let size = code.size();
        let dark = (0..size)
            .map(|row| {
                (0..size)
                    .map(|column| {
                        // Walk back from the board position to the encoded module: undo each
                        // counter-clockwise quarter turn, then the mirroring that came first.
                        let (mut x, mut y) = (column, row);
                        for _ in 0..self.rotation_deg / 90 {
                            (x, y) = (size - 1 - y, x);
                        }
                        code.get_module(if self.mirrored { size - 1 - x } else { x }, y)
                    })
                    .collect()
            })
            .collect();
        Ok(Symbol { dark })
    }

    /// The area the code needs around `centre`: the symbol and its quiet zone. `None` when the
    /// text cannot be encoded.
    pub fn bounds(&self, centre: Point) -> Option<Rect> {
        let size = self.symbol().ok()?.dark.len() as i64;
        let min = self.origin(centre, size);
        let quiet = QUIET_MODULES * self.module_nm;
        let side = size * self.module_nm;
        Some(Rect {
            min: Point { x_nm: min.x_nm - quiet, y_nm: min.y_nm - quiet },
            max: Point { x_nm: min.x_nm + side + quiet, y_nm: min.y_nm + side + quiet },
        })
    }

    /// The board position of the symbol's first module, which is the same for every orientation.
    fn origin(&self, centre: Point, size: i64) -> Point {
        let half = size * self.module_nm / 2;
        Point { x_nm: centre.x_nm - half, y_nm: centre.y_nm - half }
    }

    /// The rectangles to paint for a symbol centred on `centre`, in board order. Neighbouring
    /// rectangles share exact edges and none overlap. Empty when the text cannot be encoded,
    /// which [`Self::validate`] refuses beforehand.
    pub fn ink(&self, centre: Point) -> Vec<Rect> {
        let Ok(symbol) = self.symbol() else { return Vec::new() };
        let size = symbol.dark.len() as i64;
        let margin = if self.inverted { QUIET_MODULES } else { 0 };
        let painted = |row: i64, column: i64| {
            let dark = usize::try_from(row)
                .ok()
                .zip(usize::try_from(column).ok())
                .and_then(|(row, column)| symbol.dark.get(row)?.get(column).copied())
                .unwrap_or(false);
            dark != self.inverted
        };
        // Runs of painted modules along each row; a run with the same span as one in the row
        // above extends it, which keeps the finder patterns and bars in one piece.
        let mut done: Vec<[i64; 4]> = Vec::new();
        let mut open: Vec<[i64; 4]> = Vec::new();
        for row in -margin..size + margin {
            let mut next = Vec::new();
            let mut column = -margin;
            while column < size + margin {
                let start = column;
                while column < size + margin && painted(row, column) {
                    column += 1;
                }
                if column > start {
                    let above = open.iter().position(|run| run[0] == start && run[2] == column);
                    let top = above.map_or(row, |index| open.swap_remove(index)[1]);
                    next.push([start, top, column, row + 1]);
                }
                column += 1;
            }
            done.append(&mut open);
            open = next;
        }
        done.append(&mut open);
        let origin = self.origin(centre, size);
        let at = |x: i64, y: i64| Point { x_nm: origin.x_nm + x * self.module_nm, y_nm: origin.y_nm + y * self.module_nm };
        let mut ink: Vec<Rect> = done.into_iter().map(|[left, top, right, bottom]| Rect { min: at(left, top), max: at(right, bottom) }).collect();
        ink.sort_unstable_by_key(|rect| (rect.min.y_nm, rect.min.x_nm));
        ink
    }
}

/// The accepted `code` parameter of the drawing commands.
pub(crate) fn schema() -> serde_json::Value {
    serde_json::json!({"type":"object","additionalProperties":false,"required":["symbology","content","module_nm"],"properties":{
        "symbology":{"enum":["qr"]},
        "content":{"type":"string","minLength":1,"maxLength":MAX_CONTENT_BYTES,
            "description":"Text to encode, at most 512 bytes of UTF-8; project parameters such as ${REVISION} are filled in"},
        "error_correction":{"enum":["low","medium","quartile","high"],"default":"medium"},
        "module_nm":{"type":"integer","minimum":MIN_MODULE_NM,"maximum":MAX_MODULE_NM,
            "description":"Side of one square; the code grows with its text in whole squares"},
        "rotation_deg":{"enum":[0,90,180,270],"default":0},
        "mirrored":{"type":"boolean","default":false},
        "inverted":{"type":"boolean","default":false,
            "description":"Print the light squares and the quiet zone, for silkscreen lighter than the board"}
    }})
}

#[cfg(test)]
mod tests;
