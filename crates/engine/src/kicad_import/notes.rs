//! A KiCad sheet's free text and text boxes as native text notes, one note per line.
//!
//! Native notes hold one line each, centred across the line on their anchor, so each KiCad line
//! becomes a note placed where KiCad draws it: lines are 1.61 letter heights apart (KiCad's
//! stroke-font line pitch), and top, centre and bottom justification apply to the whole block.
//! A text box's text is anchored inside its margins and wrapped to its width, as KiCad wraps
//! it; the box's border isn't kept.
use super::Report;
use crate::schematic::{Point, TextAlign};
use crate::sheet_text::{HEIGHT_RANGE_NM, MAX_CHARS, Text as Note};
use pcbcraft_kicad::schematic::{Justify, Text, TextBox, VJustify};

/// KiCad's stroke-font line pitch as a multiple of the letter height.
const LINE_PITCH: f64 = 1.61;

/// The notes, still without IDs, for a sheet's texts and text boxes, in file order: texts first,
/// then boxes. What
/// can't be kept, or is kept changed, is counted in `report`.
pub(super) fn notes(texts: &[Text], boxes: &[TextBox], report: &mut Report) -> Vec<Note> {
    let mut out = Vec::new();
    let mut split = 0;
    for text in texts {
        let Some(frame) = Frame::of(text, report) else { continue };
        let lines = lines(&text.text, None, frame.height_nm);
        split += usize::from(lines.len() > 1);
        frame.place(at(text.at), &lines, &mut out);
    }
    for text_box in boxes {
        let Some(frame) = Frame::of(&text_box.text, report) else { continue };
        let [left, top, right, bottom] = text_box.margins_nm;
        let corner = at(text_box.text.at);
        let (w, h) = (text_box.size.x_nm, text_box.size.y_nm);
        // The box's corner where its text starts, and its length along and across the text.
        let (origin, along, across) = if frame.rotation == 0 { (corner, w, h) } else { (Point { x_nm: corner.x_nm, y_nm: corner.y_nm + h }, h, w) };
        let (start, end) = if frame.flipped { (right, left) } else { (left, right) };
        let (head, foot) = if frame.flipped { (bottom, top) } else { (top, bottom) };
        let u = match frame.align {
            TextAlign::Start => start,
            TextAlign::Middle => (start + along - end) / 2,
            TextAlign::End => along - end,
        };
        let v = match frame.vjustify {
            VJustify::Top => head,
            VJustify::Center => (head + across - foot) / 2,
            VJustify::Bottom => across - foot,
        };
        let lines = lines(&text_box.text.text, Some(along - start - end), frame.height_nm);
        frame.place(frame.offset(origin, u, v), &lines, &mut out);
    }
    report.add("text boxes imported as text notes without their border", boxes.len());
    report.add("multi-line sheet texts imported as one text note per line", split);
    out
}

/// How one KiCad text's lines are laid out: upright as KiCad draws it, so a half turn becomes
/// no turn with both justifications swapped, as KiCad keeps sheet text readable.
struct Frame {
    rotation: u16,
    flipped: bool,
    height_nm: i64,
    align: TextAlign,
    vjustify: VJustify,
}

impl Frame {
    fn of(text: &Text, report: &mut Report) -> Option<Self> {
        if text.hidden {
            report.note("hidden sheet texts left out");
            return None;
        }
        if text.rotation_mdeg.rem_euclid(90_000) != 0 {
            report.note("sheet texts turned by other than a quarter turn left out");
            return None;
        }
        let turn = text.rotation_mdeg.rem_euclid(360_000) / 1000;
        let flipped = turn >= 180;
        let height_nm = text.size_nm.clamp(*HEIGHT_RANGE_NM.start(), *HEIGHT_RANGE_NM.end());
        if height_nm != text.size_nm {
            report.note("sheet texts outside 0.1–10 mm letter height resized");
        }
        let align = match (text.justify, flipped) {
            (Justify::Left, false) | (Justify::Right, true) => TextAlign::Start,
            (Justify::Center, _) => TextAlign::Middle,
            _ => TextAlign::End,
        };
        let vjustify = match (text.vjustify, flipped) {
            (VJustify::Top, true) => VJustify::Bottom,
            (VJustify::Bottom, true) => VJustify::Top,
            (v, _) => v,
        };
        Some(Self { rotation: (turn % 180) as u16, flipped, height_nm, align, vjustify })
    }

    /// `origin` moved `u` along the text and `v` down across it, on the y-down sheet.
    fn offset(&self, origin: Point, u: i64, v: i64) -> Point {
        if self.rotation == 0 {
            Point { x_nm: origin.x_nm + u, y_nm: origin.y_nm + v }
        } else {
            Point { x_nm: origin.x_nm + v, y_nm: origin.y_nm - u }
        }
    }

    /// One note per non-blank line, with the block justified on `anchor`.
    fn place(&self, anchor: Point, lines: &[String], out: &mut Vec<Note>) {
        let h = self.height_nm;
        let pitch = (h as f64 * LINE_PITCH).round() as i64;
        let last = lines.len().saturating_sub(1) as i64;
        for (i, line) in (0i64..).zip(lines) {
            if line.trim().is_empty() {
                continue;
            }
            // The line's centre below the anchor, across the text.
            let v = match self.vjustify {
                VJustify::Top => h / 2 + i * pitch,
                VJustify::Center => (2 * i - last) * pitch / 2,
                VJustify::Bottom => -h / 2 - (last - i) * pitch,
            };
            out.push(Note { id: 0, text: line.clone(), at: self.offset(anchor, 0, v), rotation: self.rotation, height_nm: h, align: self.align });
        }
    }
}

fn at(p: pcbcraft_kicad::Point) -> Point {
    Point { x_nm: p.x_nm, y_nm: p.y_nm }
}

/// The text's lines, control characters such as tabs as spaces. Each line is wrapped at spaces
/// to `width_nm` when given, and to the native limit of [`MAX_CHARS`] characters in any case; a
/// word longer than either is cut.
fn lines(text: &str, width_nm: Option<i64>, height_nm: i64) -> Vec<String> {
    let fits = |line: &str| line.chars().count() <= MAX_CHARS && width_nm.is_none_or(|w| width(line, height_nm) <= w);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let raw: String = raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let mut line = String::new();
        for word in raw.split(' ').filter(|w| !w.is_empty()) {
            let joined = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            if fits(&joined) {
                line = joined;
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            // A word that doesn't fit a line of its own is cut where it stops fitting.
            for c in word.chars() {
                line.push(c);
                if !fits(&line) {
                    line.pop();
                    if line.is_empty() {
                        // Not even one character fits: keep it, overhanging.
                        line.push(c);
                    } else {
                        out.push(std::mem::replace(&mut line, c.to_string()));
                    }
                }
            }
        }
        out.push(line);
    }
    out
}

/// How wide the native lettering of `line` is at `height_nm`.
fn width(line: &str, height_nm: i64) -> i64 {
    let style = crate::board::silkscreen::Settings { text_height_nm: height_nm, stroke_width_nm: (height_nm / 8).max(1), pad_clearance_nm: 0 };
    let paths = crate::board::silkscreen::lettering(line, 0, style);
    let xs = paths.iter().flatten().map(|p| p.x_nm);
    xs.clone().max().unwrap_or(0) - xs.min().unwrap_or(0)
}

#[cfg(test)]
mod tests;
