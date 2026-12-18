//! A KiCad sheet's free text and text boxes as native text notes, one note per KiCad text.
//!
//! A native note's first line is centred across the line on its anchor and later lines follow
//! 1.61 letter heights apart (KiCad's stroke-font line pitch, [`line_pitch_nm`]), so each KiCad
//! text becomes one note anchored where KiCad draws its first line with text; top, centre and
//! bottom justification apply to the whole block. A text too long for one note, or reaching past
//! the schematic area, is split into one note per line instead. A text box's text is anchored
//! inside its margins and wrapped to its width, as KiCad wraps it; the box's border isn't kept.
use super::Report;
use crate::schematic::{Point, TextAlign};
use crate::sheet_text::{HEIGHT_RANGE_NM, MAX_LINE_CHARS, Text as Note, line_pitch_nm};
use pcbcraft_kicad::schematic::{Justify, Text, TextBox, VJustify};

/// Whether [`notes`] keeps a text, or a text box's text, rather than leaving it out: it must be
/// visible and turned by a quarter turn. Notes past a sheet's room are still counted as kept.
pub(super) fn imported(text: &Text) -> bool {
    !text.hidden && text.rotation_mdeg.rem_euclid(90_000) == 0
}

/// The notes, still without IDs, for a sheet's texts and text boxes, in file order: texts first,
/// then boxes. Each text becomes one note, or one note per line when it is split (see
/// [`Frame::place`]). At most `room` notes are returned; a line past them, or one reaching past
/// the schematic area, is left out and counted. Once the room is used up, a text's lines are counted
/// as written, without laying them out or wrapping them. What can't be kept, or is kept changed,
/// is counted in `report`.
pub(super) fn notes(texts: &[Text], boxes: &[TextBox], room: usize, report: &mut Report) -> Vec<Note> {
    let mut sheet = Sheet { notes: Vec::new(), room, past: 0 };
    let mut split = 0;
    for text in texts {
        let Some(frame) = Frame::of(text, report) else { continue };
        if sheet.full() {
            sheet.past += written_lines(&text.text);
            continue;
        }
        let lines = lines(&text.text, None, frame.height_nm);
        split += usize::from(frame.place(at(text.at), &lines, &mut sheet, report));
    }
    let mut converted = 0;
    for text_box in boxes {
        let Some(frame) = Frame::of(&text_box.text, report) else { continue };
        converted += 1;
        if sheet.full() {
            sheet.past += written_lines(&text_box.text.text);
            continue;
        }
        let [left, top, right, bottom] = text_box.margins_nm;
        // A negative size reaches left or up from the written corner: KiCad 10.0.6 draws the box
        // from its top-left corner either way.
        let (size, written) = (text_box.size, at(text_box.text.at));
        let corner = Point { x_nm: written.x_nm + size.x_nm.min(0), y_nm: written.y_nm + size.y_nm.min(0) };
        let (w, h) = (size.x_nm.abs(), size.y_nm.abs());
        // The box's corner where its text starts, and its length along and across the text.
        let (origin, along, across) = if frame.rotation == 0 { (corner, w, h) } else { (Point { x_nm: corner.x_nm, y_nm: corner.y_nm + h }, h, w) };
        // The margins stay on the box's own sides: a quarter-turned text starts at the bottom
        // margin and its top faces the left one (KiCad 10.0.6, measured as a black box).
        let (start, end, head, foot) = if frame.rotation == 0 { (left, right, top, bottom) } else { (bottom, top, left, right) };
        let (start, end) = if frame.flipped { (end, start) } else { (start, end) };
        let (head, foot) = if frame.flipped { (foot, head) } else { (head, foot) };
        // Centred text sits on the box's centre, whatever the margins.
        let u = match frame.align {
            TextAlign::Start => start,
            TextAlign::Middle => along / 2,
            TextAlign::End => along - end,
        };
        let v = match frame.vjustify {
            VJustify::Top => head,
            VJustify::Center => across / 2,
            VJustify::Bottom => across - foot,
        };
        let lines = lines(&text_box.text.text, Some(along - start - end), frame.height_nm);
        split += usize::from(frame.place(frame.offset(origin, u, v), &lines, &mut sheet, report));
    }
    report.add("text boxes imported as text notes without their border", converted);
    report.add("multi-line sheet texts split into one text note per line", split);
    report.add("sheet text lines past a sheet's 256 text notes left out", sheet.past);
    sheet.notes
}

/// The notes placed so far on a sheet with room for `room`, and how many lines found none.
struct Sheet {
    notes: Vec<Note>,
    room: usize,
    past: usize,
}

impl Sheet {
    fn full(&self) -> bool {
        self.notes.len() >= self.room
    }

    /// Keep `note` if the sheet has room and takes it; otherwise count it as left out.
    fn add(&mut self, note: Note, report: &mut Report) {
        if self.full() {
            self.past += 1;
        } else if note.validate().is_err() {
            report.note("sheet text lines outside the schematic area left out");
        } else {
            self.notes.push(note);
        }
    }
}

/// The non-blank lines of `text` as written.
fn written_lines(text: &str) -> usize {
    text.split('\n').filter(|line| !line.trim().is_empty()).count()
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

    /// Add `lines`, with the block justified on `anchor`, to `sheet` as one note from the first
    /// to the last line with text, blank lines between them kept. Blank lines before and after
    /// keep their space but place nothing. When that note breaks a native limit (more than 64
    /// lines or 2048 characters) or reaches past the schematic area, each line with text becomes
    /// its own note at the same place instead, so only the lines that don't fit are left out.
    /// Returns whether a multi-line text was split that way.
    fn place(&self, anchor: Point, lines: &[String], sheet: &mut Sheet, report: &mut Report) -> bool {
        let h = self.height_nm;
        let pitch = line_pitch_nm(h);
        let last = lines.len().saturating_sub(1) as i64;
        // The first line's centre below the anchor, across the text; each next line is one
        // pitch further, as a native note lays its lines out.
        let first = match self.vjustify {
            VJustify::Top => h / 2,
            VJustify::Center => -(last * pitch / 2),
            VJustify::Bottom => -h / 2 - last * pitch,
        };
        let note = |i: usize, text: String| Note {
            id: 0,
            text,
            at: self.offset(anchor, 0, first + i as i64 * pitch),
            rotation: self.rotation,
            height_nm: h,
            align: self.align,
        };
        let filled = |line: &&String| !line.trim().is_empty();
        let (Some(start), Some(end)) = (lines.iter().position(|line| filled(&line)), lines.iter().rposition(|line| filled(&line))) else {
            return false;
        };
        let whole = note(start, lines[start..=end].join("\n"));
        if start == end || whole.validate().is_ok() {
            sheet.add(whole, report);
            return false;
        }
        for (i, line) in lines.iter().enumerate().filter(|(_, line)| filled(line)) {
            sheet.add(note(i, line.clone()), report);
        }
        true
    }
}

fn at(p: pcbcraft_kicad::Point) -> Point {
    Point { x_nm: p.x_nm, y_nm: p.y_nm }
}

/// The text's lines, control characters such as tabs as spaces. A line that fits is kept as
/// written, spaces and all. A longer one is wrapped at spaces to `width_nm` when given, and to
/// the native line limit of [`MAX_LINE_CHARS`] characters in any case; a word longer than either
/// is cut.
fn lines(text: &str, width_nm: Option<i64>, height_nm: i64) -> Vec<String> {
    let fits = |line: &str| line.chars().count() <= MAX_LINE_CHARS && width_nm.is_none_or(|w| width(line, height_nm) <= w);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let raw: String = raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        if fits(&raw) {
            out.push(raw);
            continue;
        }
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
    let style = crate::board::silkscreen::Settings {
        text_height_nm: height_nm,
        stroke_width_nm: (height_nm / 8).max(1),
        pad_clearance_nm: 0,
        ..Default::default()
    };
    let paths = crate::board::silkscreen::lettering(line, 0, style);
    let xs = paths.iter().flatten().map(|p| p.x_nm);
    xs.clone().max().unwrap_or(0) - xs.min().unwrap_or(0)
}

#[cfg(test)]
mod tests;
