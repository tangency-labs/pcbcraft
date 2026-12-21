//! Lengths in a command's refusal, shown in the display units.
//!
//! Commands report whole nanometres, which agents and scripts read. The status bar shows the same
//! sentence to a person, so the numbers are rewritten there and nowhere else.
use crate::units::{Unit, edit_label};

/// `text` with every `150000 nm` and every position such as `near (19425000, 9187500)` in `unit`.
/// Every whole-word occurrence of a name in `names`, such as a net named `CLK 100 nm`, is kept as
/// written. Other names that contain digits, parameter names such as `gap_nm` and positions that
/// already name their unit stay as they are too.
pub(crate) fn in_units<S: AsRef<str>>(text: &str, unit: Unit, names: &[S]) -> String {
    let kept = kept_spans(text, names);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in kept.into_iter().chain([(text.len(), text.len())]) {
        convert(&mut out, &text[at..start], unit);
        out.push_str(&text[start..end]);
        at = end;
    }
    out
}

/// Words after which a refusal names a net: `net CLK`, `the track of CLK`, `CLK and DATA`,
/// `the pair's nets P and N`, `differential pair USB`, `apart: CLK lies between`, `the clearance
/// between CLK and DATA`. A name that opens the message, as in `CLK and DATA would cross`, counts
/// too.
const NAME_FIELDS: [&str; 7] = ["net ", "nets ", "of ", "and ", "pair ", ": ", "between "];

/// The byte ranges of `text` that hold a net name, in order and not overlapping. A name counts
/// where it follows one of [`NAME_FIELDS`], so that a net named `100 nm` keeps its name while a
/// `100 nm` clearance elsewhere converts, and a net named `0` leaves `near (2540000, 0)` free; a
/// name that overlaps one of these is kept with it.
fn kept_spans<S: AsRef<str>>(text: &str, names: &[S]) -> Vec<(usize, usize)> {
    let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
    let mut spans: Vec<(usize, usize, bool)> = Vec::new();
    for name in names.iter().map(AsRef::as_ref).filter(|name| !name.is_empty()) {
        for (start, _) in text.match_indices(name) {
            let end = start + name.len();
            if boundary(text[..start].chars().next_back()) && boundary(text[end..].chars().next()) {
                let field = start == 0 || NAME_FIELDS.iter().any(|word| text[..start].ends_with(word));
                spans.push((start, end, field));
            }
        }
    }
    spans.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut kept: Vec<(usize, usize)> = Vec::new();
    for (start, end, field) in spans {
        match kept.last_mut() {
            Some(last) if start < last.1 => last.1 = last.1.max(end),
            _ if field => kept.push((start, end)),
            _ => {}
        }
    }
    kept
}

/// Appends `text` to `out` with its lengths and positions in `unit`. `out` holds what precedes
/// `text`, so that a number right after a name is not read as a length.
fn convert(out: &mut String, text: &str, unit: Unit) {
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit() || c == '(') {
        let (before, tail) = rest.split_at(start);
        out.push_str(before);
        let (shown, used) = if tail.starts_with('(') {
            position(out, tail, unit).unwrap_or_else(|| ("(".into(), 1))
        } else {
            length(out, tail, unit).unwrap_or_else(|| {
                // Skip the whole number, so that its last digits are not read as one.
                let end = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
                (tail[..end].to_owned(), end)
            })
        };
        out.push_str(&shown);
        rest = &tail[used..];
    }
    out.push_str(rest);
}

/// The names a refusal can give a net: the schematic's net names and each board's own net names,
/// which an imported board keeps even on copper without a pad.
pub(crate) fn net_names(project: &pcbcraft_engine::Project) -> Vec<String> {
    let mut names: Vec<String> = project.net_identity_names().into_values().collect();
    for board in project.boards() {
        names.extend(board.net_membership_names());
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// A refusal converted for the status bar, kept while the message, unit and project revision stay
/// the same, so that the project's names are not read again on every frame.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    key: Option<(String, Unit, u64)>,
    shown: String,
}

impl Cache {
    /// `message` in `unit`, keeping the names that `names` lists. `names` runs only when the
    /// message, unit or revision changed since the last call.
    pub(crate) fn get(&mut self, message: &str, unit: Unit, revision: u64, names: impl FnOnce() -> Vec<String>) -> &str {
        let current = self.key.as_ref().is_some_and(|(text, shown_unit, at)| text == message && *shown_unit == unit && *at == revision);
        if !current {
            self.shown = in_units(message, unit, &names());
            self.key = Some((message.to_owned(), unit, revision));
        }
        &self.shown
    }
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

    const NONE: &[&str] = &[];

    /// A track group's refusal reads in the display units, and the nets and pads keep their names.
    #[test]
    fn refusals_show_lengths_and_positions_in_the_display_units() {
        let text = "the tracks of A1 and 5V would touch near (2540000, -1270000), inside the 150000 nm clearance between them";
        assert_eq!(
            in_units(text, Unit::Mm, NONE),
            "the tracks of A1 and 5V would touch near (2.540, -1.270) mm, inside the 0.15 mm clearance between them"
        );
        assert_eq!(
            in_units(text, Unit::Mil, NONE),
            "the tracks of A1 and 5V would touch near (100.00, -50.00) mil, inside the 5.90551 mil clearance between them"
        );
        assert_eq!(
            in_units("would come 99999 nm from pad 12 of U1 (net RX, µ)", Unit::Mm, NONE),
            "would come 0.099999 mm from pad 12 of U1 (net RX, µ)"
        );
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
            assert_eq!(in_units(text, Unit::Mil, NONE), text);
        }
    }

    /// A net whose name reads like a length keeps it, while the clearance beside it is converted.
    #[test]
    fn names_that_read_like_lengths_stay() {
        let text = "the track of CLK 100 nm would come 99999 nm from pad 1 of R5 (net A (12, 3)), inside the 150000 nm clearance";
        assert_eq!(
            in_units(text, Unit::Mm, &["CLK 100 nm", "A (12, 3)", "CLK"]),
            "the track of CLK 100 nm would come 0.099999 mm from pad 1 of R5 (net A (12, 3)), inside the 0.15 mm clearance"
        );
        let near = "the track of SIG near (100, 200) would come 99999 nm from pad 1 of R5 (net CLK 100 nm), inside the 150000 nm clearance";
        let names = ["SIG near (100, 200)", "CLK 100 nm"];
        assert_eq!(
            in_units(near, Unit::Mm, &names),
            "the track of SIG near (100, 200) would come 0.099999 mm from pad 1 of R5 (net CLK 100 nm), inside the 0.15 mm clearance"
        );
        assert_eq!(
            in_units(near, Unit::Mil, &names),
            "the track of SIG near (100, 200) would come 3.93697 mil from pad 1 of R5 (net CLK 100 nm), inside the 5.90551 mil clearance"
        );
        assert_eq!(in_units("XCLK 100 nm", Unit::Mm, &["CLK 100 nm"]), "XCLK 0.0001 mm", "a name inside a longer word is not that name");
        assert_eq!(in_units("of 100 nm", Unit::Mm, &["100 nm"]), "of 100 nm");
        assert_eq!(
            in_units("touch near (2540000, 0), inside the 150000 nm clearance", Unit::Mm, &["0"]),
            "touch near (2.540, 0.000) mm, inside the 0.15 mm clearance",
            "a net named 0 leaves the position alone"
        );
        assert_eq!(
            in_units("the track of 100 nm would come 100 nm from pad 1 of R5 (net X), inside the 100 nm clearance", Unit::Mm, &["100 nm"]),
            "the track of 100 nm would come 0.0001 mm from pad 1 of R5 (net X), inside the 0.0001 mm clearance",
            "a net named like a length keeps its name where the message names a net"
        );
        for (text, shown) in [
            (
                "CLK 100 nm and DATA would cross: their ends lie in the opposite order",
                "CLK 100 nm and DATA would cross: their ends lie in the opposite order",
            ),
            (
                "the tracks of pair P cannot lie pair_gap_nm apart: CLK 100 nm lies between A and B",
                "the tracks of pair P cannot lie pair_gap_nm apart: CLK 100 nm lies between A and B",
            ),
            (
                "gap_nm 100000 is below the 100 nm clearance between CLK 100 nm and DATA; widen the gap",
                "gap_nm 100000 is below the 0.0001 mm clearance between CLK 100 nm and DATA; widen the gap",
            ),
        ] {
            assert_eq!(in_units(text, Unit::Mm, &["CLK 100 nm", "100 nm"]), shown, "every place a bundle refusal names a net");
        }
        assert_eq!(in_units("net X 7 500 nm", Unit::Mm, &["X 7", "7 500 nm"]), "net X 7 500 nm", "overlapping names stay together");
        let mut cache = Cache::default();
        let mut reads = 0;
        for revision in [1, 1, 2] {
            let shown = cache.get(text, Unit::Mm, revision, || {
                reads += 1;
                vec!["CLK 100 nm".to_owned()]
            });
            assert!(shown.starts_with("the track of CLK 100 nm would come 0.099999 mm"));
        }
        assert_eq!(reads, 2, "the names are read again only after an edit");
    }
}
