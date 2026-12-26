//! Reads the bare-board test netlist back from its fixed columns, apart from the writer.
use super::{
    super::test_netlist::{ALIAS, COLUMNS, FRAME_COMMENT, UNIT_NM, units},
    CoordinateFrame, Finding, Layer, LayerRole, Mark, charge,
};
use crate::schematic::Point;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// One test record. Lengths are in file units of 0.0001 inch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::board::fabrication) struct Record {
    /// The full net name where the file shortens it, or `N/C`. Records share a full name, so a
    /// long one is held once however many points its net has.
    pub net: Arc<str>,
    pub reference: String,
    pub pin: String,
    /// Hole diameter and whether it is plated.
    pub hole: Option<(i64, bool)>,
    /// 0 for both sides, 1 for the front, else the layer number of the back.
    pub access: u8,
    pub at: [i64; 2],
    pub size: [i64; 2],
    pub rotation: i64,
    /// 0 for none, 1 front, 2 back and 3 both; absent when the file does not say.
    pub covered: Option<u8>,
}

/// A whole number in a fixed field, with an optional leading sign.
fn number(field: &str) -> Result<i64, String> {
    let digits = field.strip_prefix(['+', '-']).unwrap_or(field);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("Expected a number in {field:?}"));
    }
    let value: i64 = digits.parse().map_err(|_| format!("Number out of range: {field:?}"))?;
    Ok(if field.starts_with('-') { -value } else { value })
}

/// Read one 317, 327 or 367 record. Column numbers in the comments are the format's, from 1.
fn record(line: &str, aliases: &BTreeMap<String, Arc<str>>) -> Result<Record, String> {
    let column = |from: usize, to: usize| line.get(from - 1..to).unwrap_or("");
    let mark = |at: usize, expected: &str| if column(at, at) == expected { Ok(()) } else { Err(format!("Expected {expected} in column {at}")) };
    let net = column(4, 17).trim_end();
    let net = match aliases.get(net) {
        Some(full) => Arc::clone(full),
        None if net.starts_with(ALIAS) => return Err(format!("{net} has no full net name")),
        None => net.into(),
    };
    let code = column(1, 3);
    let hole = match (code, column(33, 33), column(38, 38)) {
        ("317", "D", "P") | ("367", "D", "U") => Some((number(column(34, 37))?, code == "317")),
        ("327", " ", " ") => None,
        _ => return Err("The hole field does not fit the record type".into()),
    };
    for (at, expected) in [(39, "A"), (42, "X"), (50, "Y"), (58, "X"), (63, "Y"), (68, "R")] {
        mark(at, expected)?;
    }
    let covered = match column(73, 74) {
        "  " => None,
        "S0" => Some(0),
        "S1" => Some(1),
        "S2" => Some(2),
        "S3" => Some(3),
        other => return Err(format!("Unknown solder mask field {other:?}")),
    };
    Ok(Record {
        net,
        reference: column(21, 26).trim_end().to_owned(),
        pin: column(28, 31).trim_end().to_owned(),
        hole,
        access: column(40, 41).parse().map_err(|_| "Invalid access side")?,
        at: [number(column(43, 49))?, number(column(51, 57))?],
        size: [number(column(59, 62))?, number(column(64, 67))?],
        rotation: number(column(69, 71))?,
        covered,
    })
}

/// The stand-in, the sign (`=` for the first part, `+` for a continuation) and the text of a
/// comment that spells a full net name.
fn full_name(line: &str) -> Option<(&str, &str, &str)> {
    let (alias, rest) = line.strip_prefix("C  ").filter(|rest| rest.starts_with(ALIAS))?.split_once(' ')?;
    let (sign, quoted) = rest.split_once(' ')?;
    Some((alias, sign, quoted.trim_end().strip_prefix('"')?.strip_suffix('"')?))
}

/// Undo the `\u{...}` spelling of characters outside printable ASCII.
fn unescape(text: &str) -> Option<String> {
    let mut parts = text.split("\\u{");
    let mut out = parts.next()?.to_owned();
    for part in parts {
        let (code, rest) = part.split_once('}')?;
        out.push(char::from_u32(u32::from_str_radix(code, 16).ok()?)?);
        out.push_str(rest);
    }
    Some(out)
}

/// Read the whole file: its coordinate frame and its test records. Every line must have 80
/// ASCII columns, lengths must be in 0.0001 inch, and nothing may follow the `999` record.
pub(in crate::board::fabrication) fn read(text: &str, budget: &mut usize) -> Result<(Vec<Record>, CoordinateFrame), String> {
    let (mut records, mut frame, mut unit, mut ended) = (Vec::new(), None, false, false);
    let mut aliases: BTreeMap<String, Arc<str>> = BTreeMap::new();
    // Full names from the comments, still escaped; a long one continues on the next line.
    let mut spelled: BTreeMap<String, String> = BTreeMap::new();
    for line in text.lines() {
        if ended {
            return Err("Records follow the end of the test netlist".into());
        }
        if line.len() != COLUMNS || !line.is_ascii() {
            return Err(format!("A test netlist record must have {COLUMNS} ASCII columns"));
        }
        charge(budget, 1)?;
        match &line[..3] {
            "C  " => {
                if let Some(value) = line.strip_prefix(FRAME_COMMENT)
                    && frame.replace(CoordinateFrame::parse(value.trim_end())?).is_some()
                {
                    return Err("Duplicate test netlist coordinate frame".into());
                }
                if let Some((alias, sign, part)) = full_name(line) {
                    match (sign, spelled.get_mut(alias)) {
                        ("=", None) => {
                            spelled.insert(alias.to_owned(), part.to_owned());
                        }
                        ("+", Some(name)) => name.push_str(part),
                        _ => return Err(format!("The full name of {alias} is out of order")),
                    }
                }
            }
            "P  " if line[3..].starts_with(ALIAS) => {
                let (alias, name) = (line[3..13].trim_end().to_owned(), line[14..].trim_end().into());
                if aliases.insert(alias, name).is_some() {
                    return Err("Duplicate net name alias".into());
                }
            }
            "P  " if line[3..].starts_with("UNITS") => unit = line[3..].trim_end() == "UNITS CUST 0",
            "P  " => {}
            "317" | "327" | "367" => {
                for (alias, name) in std::mem::take(&mut spelled) {
                    let name = unescape(&name).ok_or_else(|| format!("The full name of {alias} cannot be read"))?;
                    aliases.insert(alias, name.into());
                }
                records.push(record(line, &aliases)?);
            }
            "999" => ended = true,
            other => return Err(format!("Unsupported test netlist record {other:?}")),
        }
    }
    if !ended || !unit {
        return Err("The test netlist is incomplete or not in 0.0001 inch".into());
    }
    Ok((records, frame.ok_or("The test netlist names no coordinate frame")?))
}

/// Require a hit in the package's through drill files at every hole the netlist lists. Holes whose
/// plating has no through drill file in the package cannot be compared, and are returned as
/// findings. Blind and buried via files are not searched.
pub(super) fn require_drill_hits(records: &[Record], layers: &[Layer]) -> Result<Vec<Finding>, String> {
    let mut unverified = Vec::new();
    for (plated, role) in [(true, LayerRole::PlatedDrill), (false, LayerRole::NonPlatedDrill)] {
        // Only files drilled through every layer can drill a netlist hole: blind and buried vias
        // have no hole record.
        let mut drills = layers.iter().filter(|layer| layer.role == role && layer.drilled.is_none()).peekable();
        if drills.peek().is_none() {
            let holes = records.iter().filter(|record| record.hole.is_some_and(|(_, is_plated)| is_plated == plated)).count();
            if holes > 0 {
                unverified.push(Finding::UnverifiedNetlistHoles { plated, holes });
            }
            continue;
        }
        let hits: BTreeSet<[i64; 2]> = drills
            .flat_map(|layer| &layer.marks)
            .filter_map(|mark| match mark {
                Mark::Stroke { ends: [a, b], .. } => Some(Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: a.y_nm.midpoint(b.y_nm) }),
                _ => None,
            })
            .map(|at| [units(at.x_nm), units(at.y_nm)])
            .collect();
        // The middle of a slot can round the other way in the output frame.
        let found = |[x, y]: [i64; 2]| (-1..=1).any(|dx| (-1..=1).any(|dy| hits.contains(&[x + dx, y + dy])));
        if let Some(missing) = records.iter().find(|record| record.hole.is_some_and(|(_, is_plated)| is_plated == plated) && !found(record.at)) {
            let [x, y] = missing.at.map(|value| (value * UNIT_NM) as f64 / 1e6);
            return Err(format!("The test netlist lists a hole at {x:.3}, {y:.3} mm that the drill files do not drill"));
        }
    }
    Ok(unverified)
}
