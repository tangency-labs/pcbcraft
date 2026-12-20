//! Lengths in a command's refusal, shown in the display units.
//!
//! Commands report whole nanometres, which agents and scripts read. The status bar shows the same
//! sentence to a person, so the numbers are rewritten there and nowhere else.
use crate::units::{Unit, edit_label};

/// `text` with every `150000 nm` and every position such as `near (19425000, 9187500)` in `unit`.
/// Names that contain digits, parameter names such as `gap_nm` and positions that already name
/// their unit stay as they are.
pub(crate) fn in_units(text: &str, unit: Unit) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit() || c == '(') {
        let (before, tail) = rest.split_at(start);
        out.push_str(before);
        let (shown, used) = if tail.starts_with('(') {
            position(&out, tail, unit).unwrap_or_else(|| ("(".into(), 1))
        } else {
            length(&out, tail, unit).unwrap_or_else(|| {
                // Skip the whole number, so that its last digits are not read as one.
                let end = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
                (tail[..end].to_owned(), end)
            })
        };
        out.push_str(&shown);
        rest = &tail[used..];
    }
    out.push_str(rest);
    out
}

/// A whole number of nanometres at the start of `tail`, and the bytes it takes. `None` inside a
/// name or a decimal number, and for any other unit.
fn length(before: &str, tail: &str, unit: Unit) -> Option<(String, usize)> {
    if before.chars().next_back().is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '+')) {
        return None;
    }
    let digits = tail.find(|c: char| !c.is_ascii_digit())?;
    let after = tail[digits..].strip_prefix(" nm")?;
    if after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some((edit_label(tail[..digits].parse().ok()?, unit), digits + " nm".len()))
}

/// A position in whole nanometres after `near` or `at`, rounded as the pointer readout is.
fn position(before: &str, tail: &str, unit: Unit) -> Option<(String, usize)> {
    if !before.ends_with(" near ") && !before.ends_with(" at ") {
        return None;
    }
    let end = tail.find(')')?;
    let (x, y) = tail[1..end].split_once(", ")?;
    let (x, y): (i64, i64) = (x.parse().ok()?, y.parse().ok()?);
    if tail[end + 1..].starts_with(&format!(" {}", Unit::Mm.symbol())) {
        return None;
    }
    let shown = |nm: i64| format!("{:.*}", if unit == Unit::Mm { 3 } else { 2 }, nm as f64 / unit.nm_per_unit() as f64);
    Some((format!("({}, {}) {}", shown(x), shown(y), unit.symbol()), end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track group's refusal reads in the display units, and the nets and pads keep their names.
    #[test]
    fn refusals_show_lengths_and_positions_in_the_display_units() {
        let text = "the tracks of A1 and 5V would touch near (2540000, -1270000), inside the 150000 nm clearance between them";
        assert_eq!(
            in_units(text, Unit::Mm),
            "the tracks of A1 and 5V would touch near (2.540, -1.270) mm, inside the 0.15 mm clearance between them"
        );
        assert_eq!(
            in_units(text, Unit::Mil),
            "the tracks of A1 and 5V would touch near (100.00, -50.00) mil, inside the 5.90551 mil clearance between them"
        );
        assert_eq!(in_units("would come 99999 nm from pad 12 of U1 (net RX, µ)", Unit::Mm), "would come 0.099999 mm from pad 12 of U1 (net RX, µ)");
    }

    /// Numbers that are not lengths, parameter names, and text that already has a unit don't change.
    #[test]
    fn other_numbers_stay() {
        for text in [
            "centerline segment 3 (points 3 and 4) is too tight for 6 tracks",
            "gap_nm 199999 is below the rule",
            "net X100 nm and 0.5 nm, 12 nmos, -5 nm",
            "Cannot export rounded pad at (5, 7) mm in board coordinates",
            "unfinished near (12, at (",
            "99999999999999999999999 nm",
            "",
            "258",
        ] {
            assert_eq!(in_units(text, Unit::Mil), text);
        }
    }
}
