//! Gerber file metadata supplied by the owner of an immutable project capture.

use super::field;
use std::fmt::Write as _;
use uuid::{Uuid, Variant};

/// Encode the captured date and project identity once for the entire Gerber set
/// (Ucamco Gerber 2026.05 §§5.6.6, 5.6.8). Refuse invalid inputs rather than replacing
/// the date, project ID or revision with values that identify a different capture.
pub(super) fn snapshot_header(name: &str, project: Uuid, captured_at_utc: &str, revision: &str) -> Result<String, String> {
    if !is_utc_timestamp(captured_at_utc) {
        return Err("The fabrication capture time must be a valid YYYY-MM-DDTHH:MM:SSZ timestamp.".into());
    }
    if project.get_variant() != Variant::RFC4122 || !matches!(project.get_version_num(), 1 | 4) {
        return Err("The Gerber project ID must be an RFC 4122 version 1 or 4 UUID.".into());
    }
    if revision.trim().is_empty() {
        return Err("The fabrication capture must identify a project revision.".into());
    }
    let mut text = format!("%TF.CreationDate,{captured_at_utc}*%\n%TF.ProjectId,");
    field(&mut text, name);
    let _ = write!(text, ",{project},");
    field(&mut text, revision);
    text.push_str("*%\n");
    Ok(text)
}

/// Check the canonical ISO 8601 UTC form accepted at the export boundary, at whole-second
/// precision. Reject normalized or impossible calendar values instead of rewriting them.
fn is_utc_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !matches!(bytes, [_, _, _, _, b'-', _, _, b'-', _, _, b'T', _, _, b':', _, _, b':', _, _, b'Z']) {
        return false;
    }
    let number = |start: usize, end: usize| {
        let digits = bytes.get(start..end)?;
        digits.iter().all(u8::is_ascii_digit).then(|| digits.iter().fold(0_u16, |n, &digit| n * 10 + u16::from(digit - b'0')))
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) =
        (number(0, 4), number(5, 7), number(8, 10), number(11, 13), number(14, 16), number(17, 19))
    else {
        return false;
    };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + u16::from(leap),
        _ => return false,
    };
    (1..=days).contains(&day) && hour < 24 && minute < 60 && second < 60
}
