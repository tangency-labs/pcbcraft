//! Hole census verification for fabrication drill outputs.
//!
//! Compares the board snapshot's plated (vias, through-hole pads and finished plated slots) and
//! non-plated (circular holes and non-plated slots) openings against the hits and routed slots
//! parsed from the written Excellon/XNC drill files, bucketed by plating kind, tool number and finished
//! diameter/width at the 0.001 mm drill output resolution.

use super::{DRILL_DECIMALS, DRILL_UNIT_NM, DrillChart, DrillPlating, mm};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Hole count for one plating kind and finished drill diameter (rounded to the 0.001 mm
/// Excellon output unit), comparing the board snapshot against the written drill file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DrillCensusEntry {
    /// Whether these holes are plated (PTH) or non-plated (NPTH).
    pub plating: DrillPlating,
    /// For a blind or buried via file, the 1-based copper layers its holes run between, as in the
    /// drill chart; absent for the files that cross the whole board.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<[usize; 2]>,
    /// Tool number within this file, as in the drill chart.
    pub tool: usize,
    /// Finished diameter rounded to the 0.001 mm drill output unit, in nanometers.
    pub diameter_nm: i64,
    /// Finished diameter formatted in millimeters to three decimal places (matching `T<n>C`).
    pub diameter_mm: String,
    /// Number of holes on the board snapshot with this plating and finished diameter.
    pub board_count: usize,
    /// Number of drill hits and routed slots parsed from the written drill file for this plating,
    /// tool and diameter, or `None` when that drill file could not be read back (see
    /// `parse_errors`). An absent drill file counts as zero.
    pub file_count: Option<usize>,
}

/// Verification record comparing the board's drill holes and finished slots against the hits and
/// routed slots parsed from the written plated and non-plated Excellon drill files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DrillCensus {
    /// True when every `(plating, tool, diameter)` count in the written drill files equals the board
    /// snapshot and every written drill file parsed cleanly. This compares counts, not positions.
    /// An unreadable file makes this false without being reported as missing holes.
    pub matched: bool,
    /// Total plated openings expected from the board snapshot (vias, plated pad drills and plated slots).
    pub board_plated_total: usize,
    /// Total plated drill hits and routed slots parsed from the written plated drill files, blind
    /// and buried via files included, or `None` when one of them could not be read back.
    pub file_plated_total: Option<usize>,
    /// Total non-plated openings expected from the board snapshot (circular holes and non-plated slots).
    pub board_non_plated_total: usize,
    /// Total non-plated drill hits and routed slots parsed from the written non-plated drill file
    /// (zero when no such file was written), or `None` when that file could not be read back.
    pub file_non_plated_total: Option<usize>,
    /// Ordered per-`(plating, tool, diameter_nm)` counts covering every size seen on the board or in
    /// the written drill files.
    pub entries: Vec<DrillCensusEntry>,
    /// Subset of `entries` whose file count was read and differs from `board_count`, in the same
    /// deterministic order. Tools of an unreadable file are never listed here.
    pub mismatches: Vec<DrillCensusEntry>,
    /// Drill file read-back errors (omitted when every written drill file parsed cleanly).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parse_errors: Vec<String>,
}

impl DrillCensus {
    /// Read back the written plated, blind and buried via (`spans`, each with its 1-based copper
    /// layers) and optional non-plated drill files and compare their hole counts against the board
    /// census captured before any drill file was written.
    pub(super) fn verify(chart: &DrillChart, pth_text: &str, spans: &[([usize; 2], String)], npth_text: Option<&str>) -> Self {
        let mut parse_errors = Vec::new();
        // An unreadable file has no counts (`None`), so its tools are neither matched nor missing.
        let mut read_back = |text: &str, plating, layers: Option<[usize; 2]>, label: &str| match parse_drill_file_counts(text, plating, layers) {
            Ok(counts) => Some(counts),
            Err(error) => {
                parse_errors.push(format!("{label} drill file: {error}"));
                None
            }
        };
        // One row per written file: its plating, layers, board counts and read-back counts.
        let mut files = vec![(DrillPlating::Plated, None, read_back(pth_text, DrillPlating::Plated, None, "plated"))];
        for (layers @ [first, last], text) in spans {
            let label = format!("plated L{first}-L{last}");
            files.push((DrillPlating::Plated, Some(*layers), read_back(text, DrillPlating::Plated, Some(*layers), &label)));
        }
        let non_plated = match npth_text {
            Some(text) => read_back(text, DrillPlating::NonPlated, None, "non-plated"),
            None => Some(Counts::new()),
        };
        files.push((DrillPlating::NonPlated, None, non_plated));

        let mut entries = Vec::new();
        let mut totals = [(0, Some(0)); 2];
        for (plating, layers, file_map) in &files {
            let board_map = board_counts(chart, *plating, *layers);
            let total = &mut totals[usize::from(*plating == DrillPlating::NonPlated)];
            total.0 += board_map.values().sum::<usize>();
            total.1 = total.1.zip(file_map.as_ref()).map(|(sum, counts)| sum + counts.values().sum::<usize>());
            let tools: BTreeSet<_> = board_map.keys().chain(file_map.iter().flat_map(BTreeMap::keys)).copied().collect();
            for key @ (tool, diameter_nm) in tools {
                let board_count = board_map.get(&key).copied().unwrap_or(0);
                let file_count = file_map.as_ref().map(|counts| counts.get(&key).copied().unwrap_or(0));
                let (plating, layers) = (*plating, *layers);
                entries.push(DrillCensusEntry {
                    plating,
                    layers,
                    tool,
                    diameter_nm,
                    diameter_mm: mm(diameter_nm, DRILL_DECIMALS),
                    board_count,
                    file_count,
                });
            }
        }
        let mismatches: Vec<DrillCensusEntry> =
            entries.iter().filter(|entry| entry.file_count.is_some_and(|count| count != entry.board_count)).cloned().collect();
        let matched = mismatches.is_empty() && parse_errors.is_empty();
        let [(board_plated_total, file_plated_total), (board_non_plated_total, file_non_plated_total)] = totals;
        Self { matched, board_plated_total, file_plated_total, board_non_plated_total, file_non_plated_total, entries, mismatches, parse_errors }
    }
}

/// Different tolerances and press-fit requirements can share a diameter but not a tool.
type Counts = BTreeMap<(usize, i64), usize>;

/// The chart's counts for the one drill file with this plating and these layers.
fn board_counts(chart: &DrillChart, plating: DrillPlating, layers: Option<[usize; 2]>) -> Counts {
    chart.rows.iter().filter(|row| row.plating == plating && row.layers == layers).map(|row| ((row.tool, row.diameter_nm), row.count)).collect()
}

/// Parse a strictly positive decimal millimeter diameter (e.g. `0.300`, `3.2`, `1`) into
/// nanometers rounded half-up once to the 0.001 mm drill unit. Returns `None` on invalid or
/// non-positive input.
fn parse_drill_diameter_nm(text: &str) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    let (whole_str, frac_str) = text.split_once('.').unwrap_or((text, ""));
    if (whole_str.is_empty() && frac_str.is_empty())
        || !whole_str.bytes().all(|b| b.is_ascii_digit())
        || !frac_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole: i64 = if whole_str.is_empty() { 0 } else { whole_str.parse().ok()? };
    let mut frac_um: i64 = 0;
    let mut scale: i64 = 100;
    let mut round_up = false;
    for (index, byte) in frac_str.bytes().enumerate() {
        let digit = i64::from(byte - b'0');
        if index < 3 {
            frac_um = frac_um.checked_add(digit.checked_mul(scale)?)?;
            scale /= 10;
        } else if index == 3 {
            round_up = digit >= 5;
            break;
        }
    }
    let units = whole.checked_mul(1_000)?.checked_add(frac_um)?.checked_add(i64::from(round_up))?;
    let rounded_nm = units.checked_mul(DRILL_UNIT_NM)?;
    (rounded_nm > 0).then_some(rounded_nm)
}

/// Parse a finite plain ASCII XNC decimal coordinate: optional sign, at most one decimal point,
/// and at least one digit. Rust's float parser alone also accepts exponents.
fn parse_xnc_coordinate(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if (whole.is_empty() && fraction.is_empty()) || !whole.bytes().chain(fraction.bytes()).all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

/// Parse an `X<x>Y<y>` coordinate pair using strict plain XNC decimals.
fn parse_xnc_xy(text: &str) -> Option<(f64, f64)> {
    let (x, y) = text.strip_prefix('X')?.split_once('Y')?;
    Some((parse_xnc_coordinate(x)?, parse_xnc_coordinate(y)?))
}

/// Parse one written Excellon/XNC drill file and count drill hits and routed linear slots per
/// finished diameter/width (rounded to the 0.001 mm drill unit). Requires exactly one header
/// `TF.FileFunction` X2 standard comment matching `expected_plating` (`Plated`/`PTH` or
/// `NonPlated`/`NPTH`). With `layers`, the comment must instead name a blind or buried plated file
/// between exactly those copper layers.
fn parse_drill_file_counts(text: &str, expected_plating: DrillPlating, layers: Option<[usize; 2]>) -> Result<Counts, String> {
    let mut lines = text.lines();
    if lines.next() != Some("M48") {
        return Err("the first line must be M48".into());
    }
    let (expected_function, expected_token) = match expected_plating {
        DrillPlating::Plated => ("Plated", "PTH"),
        DrillPlating::NonPlated => ("NonPlated", "NPTH"),
    };
    // Tool numbers are read as the writer numbers them (`T1`, `T2`, ... one per tool, with no
    // upper limit), so an export with more than 99 tools is still counted.
    let mut tools: BTreeMap<usize, i64> = BTreeMap::new();
    let mut counts = Counts::new();
    let (mut unit, mut header, mut drilling, mut current_tool, mut ended) = (false, true, false, None, false);
    let mut file_function_count: usize = 0;
    while let Some(line) = lines.next() {
        if ended {
            return Err(format!("data after M30: {line}"));
        }
        if let Some(comment) = line.strip_prefix(';') {
            if comment.len() > 255 || comment.contains(';') {
                return Err(format!("invalid comment: {line}"));
            }
            if let Some(attribute) = comment.strip_prefix(" #@! TF.FileFunction,") {
                if !header {
                    return Err(format!("TF.FileFunction outside header: {line}"));
                }
                file_function_count += 1;
                if file_function_count > 1 {
                    return Err(format!("duplicate TF.FileFunction: {line}"));
                }
                let mut fields = attribute.split(',');
                let kind = fields.next().unwrap_or_default();
                let plating_token = fields.next_back().unwrap_or_default();
                let fits = match layers {
                    None => kind == expected_function && plating_token == expected_token,
                    Some([first, last]) => {
                        let span: Vec<_> = fields.collect();
                        let (first, last) = (first.to_string(), last.to_string());
                        kind == expected_function && matches!(plating_token, "Blind" | "Buried") && span == [first.as_str(), last.as_str()]
                    }
                };
                if !fits {
                    let expected = match layers {
                        Some([first, last]) => format!("{expected_function},{first},{last},Blind or Buried"),
                        None => format!("{expected_function},...,{expected_token}"),
                    };
                    return Err(format!("expected FileFunction {expected}, got {attribute}"));
                }
            }
            continue;
        }
        if line.contains(' ') || line != line.to_ascii_uppercase() {
            return Err(format!("commands are upper case without spaces: {line}"));
        }
        if header {
            match line {
                "FMAT,2" if !unit => {}
                "METRIC" if !unit => unit = true,
                "%" if unit => header = false,
                _ => {
                    let (number, diameter) =
                        line.strip_prefix('T').and_then(|rest| rest.split_once('C')).ok_or_else(|| format!("not a header command: {line}"))?;
                    let number: usize = number.parse().map_err(|_| format!("tool number: {line}"))?;
                    let diameter_nm = parse_drill_diameter_nm(diameter).ok_or_else(|| format!("tool diameter: {line}"))?;
                    if !unit || number == 0 || tools.insert(number, diameter_nm).is_some() {
                        return Err(format!("invalid tool declaration: {line}"));
                    }
                }
            }
            continue;
        }
        if let Some(start_rest) = line.strip_prefix("G00") {
            let selected = current_tool.filter(|_| drilling).ok_or_else(|| format!("slot without drill mode and tool: {line}"))?;
            let start = parse_xnc_xy(start_rest).ok_or_else(|| format!("coordinate: {line}"))?;
            if lines.next() != Some("M15") {
                return Err(format!("expected M15 for linear slot after {line}"));
            }
            let end_line = lines.next().ok_or_else(|| format!("missing G01 endpoint for linear slot after {line}"))?;
            if end_line.contains(' ') || end_line != end_line.to_ascii_uppercase() {
                return Err(format!("commands are upper case without spaces: {end_line}"));
            }
            let end_rest = end_line.strip_prefix("G01").ok_or_else(|| format!("expected G01 endpoint for linear slot: {end_line}"))?;
            let end = parse_xnc_xy(end_rest).ok_or_else(|| format!("coordinate: {end_line}"))?;
            if start == end {
                return Err(format!("zero-length linear slot: {line} -> {end_line}"));
            }
            if lines.next() != Some("M16") || lines.next() != Some("G05") {
                return Err(format!("expected M16 and G05 to finish linear slot after {end_line}"));
            }
            *counts.entry(selected).or_default() += 1;
            continue;
        }
        match line {
            "G90" if !drilling => {}
            "G05" => drilling = true,
            "M30" => ended = true,
            _ if line.starts_with('T') => {
                let number: usize = line.get(1..).unwrap_or_default().parse().map_err(|_| format!("tool selection: {line}"))?;
                let Some(&diameter_nm) = tools.get(&number) else {
                    return Err(format!("selected an undefined tool: {line}"));
                };
                current_tool = Some((number, diameter_nm));
            }
            _ => {
                let (x, y) = line.strip_prefix('X').and_then(|rest| rest.split_once('Y')).ok_or_else(|| format!("not a body command: {line}"))?;
                if parse_xnc_coordinate(x).is_none() || parse_xnc_coordinate(y).is_none() {
                    return Err(format!("coordinate: {line}"));
                }
                let selected = current_tool.filter(|_| drilling).ok_or_else(|| format!("hit without drill mode and tool: {line}"))?;
                *counts.entry(selected).or_default() += 1;
            }
        }
    }
    if !ended {
        return Err("the last command must be M30".into());
    }
    if file_function_count == 0 {
        return Err(format!("missing header TF.FileFunction for {expected_function}"));
    }
    Ok(counts)
}
