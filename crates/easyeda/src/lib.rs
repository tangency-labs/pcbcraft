//! A bounded, read-only reader for EasyEDA Pro project data (`.epru` row logs and `.epro2`
//! ZIP projects).
//!
//! The reader never writes its input and never panics on damaged data. Each non-empty line of
//! an `.epru` file is one append-only record with an outer JSON header and an inner JSON body
//! separated by `||`; later records with the same identifier replace earlier ones by ticket.
//! [`raw`] resolves those records, [`pcb`] decodes the board, footprint and device records
//! used by the importer, and [`read_epro2`] extracts the bounded project entries from a ZIP.

pub mod pcb;
mod raw;
pub mod sch;

use std::io::{Cursor, Read};

pub use raw::{Document, Project, ProjectInfo, Row};
use serde_json::Value;

/// Most `.epru` bytes accepted.
pub const MAX_EPRU_BYTES: usize = 64 << 20;
/// Most `project2.json` bytes accepted from an `.epro2` archive.
pub const MAX_METADATA_BYTES: u64 = 1 << 20;
/// Most ZIP entries inspected in an `.epro2` archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 1024;

/// Why an EasyEDA input could not be read at all. A readable file reports unsupported records
/// to its consumer rather than failing here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// An `.epru` line does not have the expected framing or JSON shape.
    Syntax { line: usize, message: String },
    /// A recognized record has missing, contradictory or invalid fields.
    InvalidRecord(String),
    /// The input exceeds a reader bound.
    TooLarge(String),
    /// The `.epro2` ZIP container is malformed or lacks a required member.
    Archive(String),
}

impl std::fmt::Display for Error {
    /// Write the human-readable reason without a prefix.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax { line, message } => write!(f, "line {line}: {message}"),
            Self::InvalidRecord(message) => f.write_str(message),
            Self::TooLarge(what) => f.write_str(what),
            Self::Archive(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

/// Read one `.epru` row database from UTF-8 text.
pub fn read_epru(text: &str) -> Result<Project, Error> {
    if text.len() > MAX_EPRU_BYTES {
        return Err(Error::TooLarge(format!("EasyEDA row database exceeds {} MiB", MAX_EPRU_BYTES >> 20)));
    }
    raw::parse(text)
}

/// Entry count declared by an eligible end-of-central-directory record (or its ZIP64
/// counterpart), read before the ZIP library indexes the central directory.
///
/// Candidates whose comment runs past the archive or that the pinned ZIP parser would reject
/// (multi-disk records, invalid offsets or malformed ZIP64 metadata) are skipped so a fake
/// record in a comment cannot supply a count. A ZIP32 record whose declared directory is too
/// small for its count is resolved by walking the actual directory from its declared offset: a
/// walk past the entry cap reports an over-cap count even when the record's own count is
/// smaller, while a shorter walk leaves the candidate ineligible and skipped. Returns `None`
/// when no eligible record is found or it is truncated; the ZIP library then reports the damage
/// itself. The result is advisory only and is used to refuse oversized directories early.
/// ZIP64 records are indexed once by their end offset and directory walks reuse cached header
/// counts, so the precheck stays linear in the archive length and candidate count.
fn declared_entry_count(bytes: &[u8]) -> Option<u64> {
    const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const LOCATOR: [u8; 4] = [0x50, 0x4b, 0x06, 0x07];
    const ZIP64_EOCD: [u8; 4] = [0x50, 0x4b, 0x06, 0x06];
    const CDFH: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    // Smallest ZIP64 end record size the pinned parser accepts.
    const ZIP64_MIN_RECORD: u64 = 40;
    // Signature plus record-size field, and the complete fixed ZIP64 end record.
    const ZIP64_OVERHEAD: u64 = 12;
    const ZIP64_FIXED_BYTES: usize = 56;
    // Smallest central-directory file header: 4 signature bytes plus 42 fixed bytes.
    const CDFH_FIXED_BYTES: usize = 46;
    let u16_at = |at: usize| bytes.get(at..at + 2).map(|b| u64::from(u16::from_le_bytes([b[0], b[1]])));
    let u32_at = |at: usize| bytes.get(at..at + 4).map(|b| u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])));
    let u64_at = |at: usize| bytes.get(at..at + 8).map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]));
    // Index ZIP64 end records once by the offset where each record ends so overlapping EOCD
    // candidates resolve their locator with one lookup instead of rescanning signatures.
    let mut zip64_records: Vec<(usize, usize)> = Vec::new();
    for (at, window) in bytes.windows(ZIP64_EOCD.len()).enumerate() {
        if window != ZIP64_EOCD || at + ZIP64_FIXED_BYTES > bytes.len() {
            continue;
        }
        let Some(record_size) = u64_at(at + 4) else { continue };
        let Some(end) =
            (at as u64).checked_add(ZIP64_OVERHEAD).and_then(|end| end.checked_add(record_size)).and_then(|end| usize::try_from(end).ok())
        else {
            continue;
        };
        if record_size >= ZIP64_MIN_RECORD && end <= bytes.len() {
            zip64_records.push((end, at));
        }
    }
    zip64_records.sort_unstable_by_key(|&(end, at)| (end, at));
    // Resolve the entry count from a ZIP64 end record named by a locator before `eocd`.
    // Returns `None` when the locator or record is ineligible and the parser skips the EOCD.
    let zip64_count = |eocd: usize| -> Option<u64> {
        let locator = eocd.checked_sub(20)?;
        let disk_with_central_directory = u32_at(locator + 4)?;
        let record_offset = u64_at(locator + 8)?;
        let disks = u32_at(locator + 16)?;
        if record_offset >= locator as u64 || disks > 1 {
            return None;
        }
        let start = usize::try_from(record_offset).ok()?;
        let first = zip64_records.partition_point(|&(end, _)| end < locator);
        for &(end, at) in &zip64_records[first..] {
            if end != locator {
                break;
            }
            if at < start || at >= locator {
                continue;
            }
            let record_size = u64_at(at + 4)?;
            let expected = (locator - at) as u64;
            if record_size >= ZIP64_MIN_RECORD && record_size.saturating_add(ZIP64_OVERHEAD) == expected {
                let disk_number = u32_at(at + 16)?;
                let record_disk = u32_at(at + 20)?;
                let on_disk = u64_at(at + 24)?;
                let files = u64_at(at + 32)?;
                let directory_offset = u64_at(at + 48)?;
                let has_room = (at as u64) >= files.saturating_mul(CDFH_FIXED_BYTES as u64).saturating_add(directory_offset);
                if disk_number == 0 && record_disk == disk_with_central_directory && on_disk == files && has_room {
                    return Some(files);
                }
            }
        }
        None
    };
    // Count consecutive headers in the central directory starting at `start`, capped one past the
    // entry limit. Completed walks cache every header offset they visited, so overlapping walks
    // and repeated comment candidates share their work.
    let mut header_counts = std::collections::BTreeMap::<usize, usize>::new();
    let mut headers_from = |start: usize| -> usize {
        if let Some(&known) = header_counts.get(&start) {
            return known;
        }
        let mut path = Vec::new();
        let mut at = start;
        let mut suffix = None;
        while path.len() <= MAX_ARCHIVE_ENTRIES {
            if let Some(&known) = header_counts.get(&at) {
                suffix = Some(known);
                break;
            }
            let Some(end) = at.checked_add(CDFH_FIXED_BYTES) else {
                suffix = Some(0);
                break;
            };
            let Some(fixed) = bytes.get(at..end) else {
                suffix = Some(0);
                break;
            };
            if !fixed.starts_with(&CDFH) {
                suffix = Some(0);
                break;
            }
            let name = u16_at(at + 28).unwrap_or(0) as usize;
            let extra = u16_at(at + 30).unwrap_or(0) as usize;
            let comment = u16_at(at + 32).unwrap_or(0) as usize;
            let Some(advance) = CDFH_FIXED_BYTES.checked_add(name).and_then(|n| n.checked_add(extra)).and_then(|n| n.checked_add(comment)) else {
                suffix = Some(0);
                break;
            };
            let Some(next) = at.checked_add(advance).filter(|&next| next <= bytes.len()) else {
                suffix = Some(0);
                break;
            };
            path.push(at);
            at = next;
        }
        if path.len() > MAX_ARCHIVE_ENTRIES {
            header_counts.insert(start, MAX_ARCHIVE_ENTRIES + 1);
            return MAX_ARCHIVE_ENTRIES + 1;
        }
        let mut total = suffix.unwrap_or(0);
        for offset in path.into_iter().rev() {
            total = total.saturating_add(1).min(MAX_ARCHIVE_ENTRIES + 1);
            header_counts.insert(offset, total);
        }
        total
    };
    // The record is at least 22 bytes and may be followed by a comment of up to 65535 bytes.
    let last = bytes.len().checked_sub(22)?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    for at in (first..=last).rev() {
        if !bytes[at..].starts_with(&EOCD) {
            continue;
        }
        let Some(comment) = u16_at(at + 20) else { continue };
        // A candidate counts only when its declared comment ends inside the archive, so a fake
        // record embedded in a genuine ZIP comment (whose own comment length overruns the
        // file) is skipped.
        if (at as u64).saturating_add(22).saturating_add(comment) > bytes.len() as u64 {
            continue;
        }
        let Some(disk) = u16_at(at + 4) else { continue };
        let Some(disk_with_cd) = u16_at(at + 6) else { continue };
        let Some(on_disk) = u16_at(at + 8) else { continue };
        let Some(total) = u16_at(at + 10) else { continue };
        let Some(cd_size) = u32_at(at + 12) else { continue };
        let Some(cd_offset) = u32_at(at + 16) else { continue };
        let may_be_zip64 = total == u64::from(u16::MAX) || cd_size == u64::from(u32::MAX) || cd_offset == u64::from(u32::MAX);
        if may_be_zip64 && at >= 20 && bytes[at - 20..].starts_with(&LOCATOR) {
            // The pinned parser follows a present locator; an invalid ZIP64 record skips this
            // EOCD record rather than falling back to ZIP32 fields.
            if let Some(count) = zip64_count(at) {
                return Some(count);
            }
            continue;
        }
        // ZIP32 candidates require a single-disk record with matching entry counts and a
        // central-directory offset before the end record.
        if disk != 0 || disk_with_cd != 0 || on_disk != total {
            continue;
        }
        if total == 0 && cd_offset > at as u64 {
            continue;
        }
        if total != 0 && cd_offset >= at as u64 {
            continue;
        }
        // A claimed directory too small for its declared headers is not trusted by itself; the
        // pinned parser still walks headers up to the declared count. An actual walk past the
        // cap is conservatively over-cap even when the record declares fewer entries, while a
        // fake comment record whose offset does not reach enough real headers is skipped.
        if cd_size < total.saturating_mul(CDFH_FIXED_BYTES as u64) || cd_offset.saturating_add(cd_size) > at as u64 {
            if let Ok(start) = usize::try_from(cd_offset)
                && start < at
                && headers_from(start) > MAX_ARCHIVE_ENTRIES
            {
                return Some(total.max(MAX_ARCHIVE_ENTRIES as u64 + 1));
            }
            continue;
        }
        return Some(total);
    }
    None
}

/// Read a `.epro2` ZIP archive from its bytes without extracting files.
///
/// The declared entry count is checked against [`MAX_ARCHIVE_ENTRIES`] before the central
/// directory is indexed.
///
/// The archive must contain `project2.json` metadata and one `.epru` row database; image and
/// other auxiliary members are ignored.
pub fn read_epro2(bytes: &[u8]) -> Result<Project, Error> {
    if bytes.len() > MAX_EPRU_BYTES {
        return Err(Error::TooLarge(format!("EasyEDA project archive exceeds {} MiB", MAX_EPRU_BYTES >> 20)));
    }
    if declared_entry_count(bytes).is_some_and(|count| count > MAX_ARCHIVE_ENTRIES as u64) {
        return Err(Error::TooLarge(format!("EasyEDA project archive has more than {MAX_ARCHIVE_ENTRIES} entries")));
    }
    let cursor = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|error| Error::Archive(format!("invalid EasyEDA `.epro2` archive: {error}")))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(Error::TooLarge(format!("EasyEDA project archive has more than {MAX_ARCHIVE_ENTRIES} entries")));
    }
    let mut metadata = None;
    let mut rows = None;
    for index in 0..archive.len() {
        // Read the entry's name from the central directory only: neither a decompressor nor the
        // local header is touched, so an unrelated member (such as a preview image) with an
        // unsupported compression method or an unreadable local header cannot fail the import.
        let (name, wanted) = {
            let entry = archive.by_index_data(index).map_err(|error| Error::Archive(format!("cannot read archive entry {index}: {error}")))?;
            let name: String = entry.name().map_err(|error| Error::Archive(format!("invalid archive entry name: {error}")))?.into_owned();
            let wanted = !entry.is_dir() && (name == "project2.json" || name.to_ascii_lowercase().ends_with(".epru"));
            (name, wanted)
        };
        if !wanted {
            continue;
        }
        let mut file = archive.by_index(index).map_err(|error| Error::Archive(format!("cannot read archive entry {index}: {error}")))?;
        if name == "project2.json" {
            let mut data = Vec::new();
            file.by_ref()
                .take(MAX_METADATA_BYTES + 1)
                .read_to_end(&mut data)
                .map_err(|error| Error::Archive(format!("cannot read project2.json: {error}")))?;
            if data.len() as u64 > MAX_METADATA_BYTES {
                return Err(Error::TooLarge("EasyEDA project2.json exceeds 1 MiB".into()));
            }
            let value: Value = serde_json::from_slice(&data).map_err(|error| Error::Archive(format!("invalid project2.json: {error}")))?;
            metadata = Some(ProjectInfo::from_metadata(&value));
        } else if name.to_ascii_lowercase().ends_with(".epru") {
            if rows.is_some() {
                return Err(Error::Archive("EasyEDA project archive contains more than one .epru row database".into()));
            }
            let mut data = Vec::new();
            file.by_ref()
                .take(MAX_EPRU_BYTES as u64 + 1)
                .read_to_end(&mut data)
                .map_err(|error| Error::Archive(format!("cannot read {name}: {error}")))?;
            if data.len() > MAX_EPRU_BYTES {
                return Err(Error::TooLarge(format!("EasyEDA row database exceeds {} MiB", MAX_EPRU_BYTES >> 20)));
            }
            let text = String::from_utf8(data).map_err(|_| Error::InvalidRecord(format!("{name} is not UTF-8 text")))?;
            rows = Some((name, text));
        }
    }
    let Some((name, text)) = rows else {
        return Err(Error::Archive("EasyEDA project archive contains no .epru row database".into()));
    };
    let mut project = raw::parse(&text)?;
    if let Some(info) = metadata {
        project.info = info;
    } else if project.info.title.is_empty() {
        let stem = name.len().checked_sub(".epru".len()).filter(|&at| name.is_char_boundary(at)).map_or(name.as_str(), |at| &name[..at]);
        project.info.title = stem.to_owned();
    }
    Ok(project)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    /// A newer empty `DELETE_DOC` restores a deleted document; a later deletion removes it again.
    #[test]
    fn a_clearing_delete_doc_record_restores_the_document() {
        let head = r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"p"}|"#;
        let delete = r#"{"type":"DELETE_DOC","ticket":3,"id":"d"}||{"isDelete":true}|"#;
        let clear = r#"{"type":"DELETE_DOC","ticket":4,"id":"d"}||{}|"#;
        let empty = r#"{"type":"DELETE_DOC","ticket":4,"id":"d"}|||"#;
        let false_flag = r#"{"type":"DELETE_DOC","ticket":4,"id":"d"}||{"isDelete":false}|"#;
        let again = r#"{"type":"DELETE_DOC","ticket":5,"id":"d"}||{"isDelete":true}|"#;
        assert!(read_epru(&format!("{head}\n{delete}\n")).unwrap().documents.is_empty());
        for restoring in [clear, empty, false_flag] {
            assert_eq!(read_epru(&format!("{head}\n{delete}\n{restoring}\n")).unwrap().documents.len(), 1, "{restoring}");
            assert!(read_epru(&format!("{head}\n{delete}\n{restoring}\n{again}\n")).unwrap().documents.is_empty());
        }
        // A literal `null` payload is malformed, not a clearing payload.
        for line in [
            r#"{"type":"DELETE_DOC","ticket":4,"id":"d"}||null|"#,
            r#"{"type":"DELETE_DOC","ticket":4,"id":"d"}|| null |"#,
            r#"{"type":"LINE","ticket":4,"id":"a"}||null|"#,
        ] {
            assert!(matches!(read_epru(&format!("{head}\n{line}\n")), Err(Error::Syntax { line: 2, .. })), "{line}");
        }
    }

    /// A malformed `isDelete` is an error, not a restore.
    #[test]
    fn a_malformed_delete_doc_flag_is_an_error() {
        let head = r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"p"}|"#;
        let delete = r#"{"type":"DELETE_DOC","ticket":3,"id":"d"}||{"isDelete":true}|"#;
        for bad in [r#"{"isDelete":"true"}"#, r#"{"isDelete":1}"#, r#"{"isDelete":null}"#, "[1]"] {
            let clear = format!(r#"{{"type":"DELETE_DOC","ticket":4,"id":"d"}}||{bad}|"#);
            assert!(matches!(read_epru(&format!("{head}\n{delete}\n{clear}\n")), Err(Error::Syntax { line: 3, .. })), "{bad}");
        }
    }

    /// A present ticket must be an unsigned integer; a missing one is 0.
    #[test]
    fn a_non_integer_ticket_is_a_syntax_error() {
        let head = r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"p"}|"#;
        for bad in [r#""5""#, "-1", "1.5", "null"] {
            let row = format!(r#"{{"type":"TRACK","ticket":{bad},"id":"t"}}||{{}}|"#);
            assert!(matches!(read_epru(&format!("{head}\n{row}\n")), Err(Error::Syntax { line: 2, .. })), "{bad}");
        }
        let missing = r#"{"type":"TRACK","id":"t"}||{}|"#;
        assert!(read_epru(&format!("{head}\n{missing}\n")).is_ok());
    }

    /// A tombstone written while the document is deleted still applies after a restore.
    #[test]
    fn a_deleted_document_keeps_its_atom_history() {
        let text = concat!(
            r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"p"}|"#,
            "\n",
            r#"{"type":"LINE","ticket":2,"id":"a"}||{"width":1}|"#,
            "\n",
            r#"{"type":"LINE","ticket":2,"id":"b"}||{"width":2}|"#,
            "\n",
            r#"{"type":"DELETE_DOC","ticket":3,"id":"d"}||{"isDelete":true}|"#,
            "\n",
            r#"{"type":"LINE","ticket":4,"id":"a"}|||"#,
            "\n",
            r#"{"type":"DELETE_DOC","ticket":5,"id":"d"}||{}|"#,
            "\n",
        );
        let project = read_epru(text).unwrap();
        let rows = &project.documents[0].rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "b");
    }

    /// A present boolean field is `true`, `false`, 0 or 1; anything else is refused, not read as false.
    #[test]
    fn mistyped_boolean_fields_are_errors() {
        let map: serde_json::Map<String, Value> = serde_json::from_str(r#"{"plated":"true","locked":null,"on":1,"off":0,"two":2}"#).unwrap();
        assert!(pcb::optional_bool(&map, "plated").is_err());
        assert!(!pcb::optional_bool(&map, "locked").unwrap());
        assert!(!pcb::optional_bool(&map, "absent").unwrap());
        assert!(pcb::optional_bool(&map, "on").unwrap() && !pcb::optional_bool(&map, "off").unwrap());
        assert!(pcb::optional_bool(&map, "two").is_err());
    }

    /// A line with an empty inner payload removes an earlier atom; a larger ticket wins.
    #[test]
    fn append_only_records_resolve_by_ticket_and_deletion() {
        let text = concat!(
            r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#,
            "\n",
            r#"{"type":"LINE","ticket":2,"id":"a"}||{"layerId":1,"width":10}|"#,
            "\n",
            r#"{"type":"LINE","ticket":3,"id":"a"}||{"layerId":1,"width":20}|"#,
            "\n",
            r#"{"type":"LINE","ticket":4,"id":"b"}||{"layerId":2,"width":10}|"#,
            "\n",
            r#"{"type":"LINE","ticket":5,"id":"b"}|||"#,
            "\n",
        );
        let project = read_epru(text).unwrap();
        assert_eq!(project.documents.len(), 1);
        let rows = &project.documents[0].rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "a");
        assert_eq!(rows[0].body["width"], 20);
    }

    #[test]
    fn malformed_rows_report_their_line() {
        let error = read_epru("{\"type\":\"DOCHEAD\"}||{\"docType\":\"PCB\",\"uuid\":\"0123456789abcdef\"}|\nnot-a-row\n").unwrap_err();
        assert!(matches!(error, Error::Syntax { line: 2, .. }), "{error}");
    }

    #[test]
    fn paths_decode_standalone_and_vertex_forms() {
        use serde_json::json;
        let rect = pcb::parse_single_path(&json!(["R", 10, 20, 30, 40, 0, 0])).unwrap();
        assert!(matches!(rect, pcb::SinglePath::Rect { width: 30.0, height: 40.0, .. }));
        let line = pcb::parse_single_path(&json!([0, 0, "L", 5, 0, "ARC", 90, 5, 5])).unwrap();
        let pcb::SinglePath::Vertices { start, segments } = line else { panic!("expected vertices") };
        assert_eq!(start, pcb::Point { x: 0.0, y: 0.0 });
        assert_eq!(segments.len(), 2);
        assert!(pcb::parse_single_path(&json!([0, 0, "Z", 1, 1])).is_err());
        // Complex paths arrive either as nested sub-paths or as one flat contour.
        let flat = pcb::parse_complex_path(&json!([0, 0, "L", 10, 0, 10, 10, 0, 0])).unwrap();
        assert_eq!(flat.0.len(), 1);
        let nested = pcb::parse_complex_path(&json!([["CIRCLE", 1, 2, 3], [0, 0, "L", 1, 0, 0, 1, 0, 0]])).unwrap();
        assert_eq!(nested.0.len(), 2);
    }

    #[test]
    fn epro2_reads_metadata_and_one_row_database() {
        use std::io::Write;
        use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("project2.json", options).unwrap();
        writer.write_all(br#"{"title":"Demo","editorVersion":"4.1.128"}"#).unwrap();
        writer.start_file("Demo.epru", options).unwrap();
        writer.write_all(concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes()).unwrap();
        let archive = writer.finish().unwrap().into_inner();
        let project = read_epro2(&archive).unwrap();
        assert_eq!(project.info.title, "Demo");
        assert_eq!(project.documents.len(), 1);
        assert_eq!(project.documents[0].doc_type, "PCB");
    }

    /// A `DELETE_DOC` row with `isDelete: true` removes its whole document; other documents stay.
    #[test]
    fn deleted_documents_are_dropped() {
        let text = concat!(
            r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"aaaaaaaaaaaaaaaa"}|"#,
            "\n",
            r#"{"type":"LINE","ticket":2,"id":"a"}||{"layerId":1,"width":10}|"#,
            "\n",
            r#"{"type":"DELETE_DOC","ticket":3}||{"isDelete":true}|"#,
            "\n",
            r#"{"type":"DOCHEAD","ticket":4}||{"docType":"PCB","uuid":"bbbbbbbbbbbbbbbb"}|"#,
            "\n",
        );
        let project = read_epru(text).unwrap();
        assert_eq!(project.documents.len(), 1);
        assert_eq!(project.documents[0].uuid, "bbbbbbbbbbbbbbbb");
    }

    #[test]
    fn framing_errors_name_their_line() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n");
        let before_head = read_epru(r#"{"type":"LINE","ticket":1,"id":"a"}||{"layerId":1}|"#).unwrap_err();
        assert!(matches!(before_head, Error::Syntax { line: 1, .. }), "{before_head}");
        let no_id = read_epru(&format!("{head}{}", r#"{"type":"LINE","ticket":2}||{"layerId":1}|"#)).unwrap_err();
        assert!(matches!(no_id, Error::Syntax { line: 2, .. }), "{no_id}");
        let bad_json = read_epru(&format!("{head}{}", r#"{"type":"LINE","ticket":2,"id":"a"}||{not json|"#)).unwrap_err();
        assert!(matches!(bad_json, Error::Syntax { line: 2, .. }), "{bad_json}");
        let no_doc_type = read_epru(r#"{"type":"DOCHEAD","ticket":1}||{"uuid":"x"}|"#).unwrap_err();
        assert!(matches!(no_doc_type, Error::InvalidRecord(_)), "{no_doc_type}");
    }

    #[test]
    fn oversized_input_is_refused_before_parsing() {
        let text = " ".repeat(MAX_EPRU_BYTES + 1);
        assert!(matches!(read_epru(&text), Err(Error::TooLarge(_))));
        assert!(matches!(read_epro2(text.as_bytes()), Err(Error::TooLarge(_))));
    }

    /// Build a stored ZIP from `(name, bytes)` members.
    fn archive(members: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, bytes) in members {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn epro2_rejects_damaged_or_incomplete_archives() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        assert!(matches!(read_epro2(b"not a zip"), Err(Error::Archive(_))));
        let no_rows = archive(&[("project2.json", br#"{"title":"Demo"}"#)]);
        assert!(matches!(read_epro2(&no_rows), Err(Error::Archive(_))));
        let two_rows = archive(&[("A.epru", head), ("B.epru", head)]);
        assert!(matches!(read_epro2(&two_rows), Err(Error::Archive(_))));
        let bad_metadata = archive(&[("project2.json", b"{"), ("A.epru", head)]);
        assert!(matches!(read_epro2(&bad_metadata), Err(Error::Archive(_))));
        let not_utf8 = archive(&[("A.epru", &[0xff, 0xfe])]);
        assert!(matches!(read_epro2(&not_utf8), Err(Error::InvalidRecord(_))));
    }

    /// A central directory that actually holds more entries than the cap is refused before it
    /// is indexed, even when its end record understates the directory size.
    #[test]
    fn epro2_refuses_a_declared_entry_count_over_the_cap() {
        use std::io::Write;
        use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("A.epru", options).unwrap();
        writer.write_all(head).unwrap();
        for index in 0..MAX_ARCHIVE_ENTRIES {
            writer.start_file(format!("extra-{index}.txt"), options).unwrap();
        }
        let mut bytes = writer.finish().unwrap().into_inner();
        assert_eq!(declared_entry_count(&bytes), Some((MAX_ARCHIVE_ENTRIES + 1) as u64));
        assert!(matches!(read_epro2(&bytes), Err(Error::TooLarge(_))));
        let eocd = bytes.len() - 22;
        bytes[eocd + 12..eocd + 16].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(declared_entry_count(&bytes), Some((MAX_ARCHIVE_ENTRIES + 1) as u64));
        assert!(matches!(read_epro2(&bytes), Err(Error::TooLarge(_))));
        // An under-cap count with the same undersized declaration is also refused once the
        // actual directory walk passes the cap.
        bytes[eocd + 8..eocd + 10].copy_from_slice(&1u16.to_le_bytes());
        bytes[eocd + 10..eocd + 12].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(declared_entry_count(&bytes), Some((MAX_ARCHIVE_ENTRIES + 1) as u64));
        assert!(matches!(read_epro2(&bytes), Err(Error::TooLarge(_))));
    }

    /// A comment candidate with an undersized declaration that points at a small real directory
    /// is still ineligible; the genuine end record remains readable.
    #[test]
    fn epro2_skips_an_undersized_comment_record_pointing_at_a_small_directory() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let mut bytes = archive(&[("A.epru", head)]);
        let eocd = bytes.len() - 22;
        let cd_offset = bytes[eocd + 16..eocd + 20].to_vec();
        let mut fake = [0u8; 22];
        fake[..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        fake[8..10].copy_from_slice(&2000u16.to_le_bytes());
        fake[10..12].copy_from_slice(&2000u16.to_le_bytes());
        fake[16..20].copy_from_slice(&cd_offset);
        bytes[eocd + 20..eocd + 22].copy_from_slice(&22u16.to_le_bytes());
        bytes.extend_from_slice(&fake);
        assert_eq!(declared_entry_count(&bytes), Some(1));
        assert!(read_epro2(&bytes).is_ok());
    }

    /// A ZIP64 end record and locator still resolve to their declared entry count.
    #[test]
    fn epro2_reads_a_zip64_end_record() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let mut bytes = archive(&[("A.epru", head)]);
        let eocd = bytes.len() - 22;
        let cd_size = u32::from_le_bytes(bytes[eocd + 12..eocd + 16].try_into().unwrap());
        let cd_offset = u32::from_le_bytes(bytes[eocd + 16..eocd + 20].try_into().unwrap());
        bytes.truncate(eocd);
        let zip64_start = bytes.len() as u64;
        let mut zip64 = [0u8; 56];
        zip64[..4].copy_from_slice(&[0x50, 0x4b, 0x06, 0x06]);
        zip64[4..12].copy_from_slice(&44u64.to_le_bytes());
        zip64[12..14].copy_from_slice(&45u16.to_le_bytes());
        zip64[14..16].copy_from_slice(&45u16.to_le_bytes());
        zip64[24..32].copy_from_slice(&1u64.to_le_bytes());
        zip64[32..40].copy_from_slice(&1u64.to_le_bytes());
        zip64[40..48].copy_from_slice(&u64::from(cd_size).to_le_bytes());
        zip64[48..56].copy_from_slice(&u64::from(cd_offset).to_le_bytes());
        bytes.extend_from_slice(&zip64);
        let mut locator = [0u8; 20];
        locator[..4].copy_from_slice(&[0x50, 0x4b, 0x06, 0x07]);
        locator[8..16].copy_from_slice(&zip64_start.to_le_bytes());
        locator[16..20].copy_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&locator);
        let mut final_eocd = [0u8; 22];
        final_eocd[..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        final_eocd[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        final_eocd[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        final_eocd[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        final_eocd[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        bytes.extend_from_slice(&final_eocd);
        assert_eq!(declared_entry_count(&bytes), Some(1));
        let project = read_epro2(&bytes).unwrap();
        assert_eq!(project.documents.len(), 1);
    }

    /// A fake end record inside the ZIP comment does not make a valid archive look oversized.
    #[test]
    fn epro2_ignores_a_fake_end_record_inside_the_archive_comment() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let mut bytes = archive(&[("A.epru", head)]);
        let eocd = bytes.len() - 22;
        let mut fake = [0u8; 22];
        fake[..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        fake[10..12].copy_from_slice(&2000u16.to_le_bytes());
        // The fake record claims a comment that runs past the end of the file.
        fake[20..22].copy_from_slice(&5u16.to_le_bytes());
        bytes[eocd + 20..eocd + 22].copy_from_slice(&22u16.to_le_bytes());
        bytes.extend_from_slice(&fake);
        assert_eq!(declared_entry_count(&bytes), Some(1));
        assert!(read_epro2(&bytes).is_ok());
    }

    /// A complete EOCD-like record in the comment with a nonzero disk number and too many
    /// entries is skipped by the ZIP parser, so the precheck must skip it as well.
    #[test]
    fn epro2_skips_an_ineligible_end_record_inside_the_archive_comment() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let mut bytes = archive(&[("A.epru", head)]);
        let eocd = bytes.len() - 22;
        let mut fake = [0u8; 22];
        fake[..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        // Nonzero disk fields make this candidate ineligible for the single-disk parser.
        fake[4..6].copy_from_slice(&1u16.to_le_bytes());
        fake[6..8].copy_from_slice(&1u16.to_le_bytes());
        fake[8..10].copy_from_slice(&2000u16.to_le_bytes());
        fake[10..12].copy_from_slice(&2000u16.to_le_bytes());
        // The genuine EOCD comment holds the complete fake record, ending at the file end.
        bytes[eocd + 20..eocd + 22].copy_from_slice(&22u16.to_le_bytes());
        bytes.extend_from_slice(&fake);
        assert_eq!(declared_entry_count(&bytes), Some(1));
        assert!(read_epro2(&bytes).is_ok());
    }

    /// A single-disk comment candidate with too many entries is still ineligible when its
    /// declared directory cannot hold that many fixed headers; the parser falls back to the
    /// genuine end record.
    #[test]
    fn epro2_skips_an_over_cap_comment_record_with_an_impossible_directory() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let mut bytes = archive(&[("A.epru", head)]);
        let eocd = bytes.len() - 22;
        let mut fake = [0u8; 22];
        fake[..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        // Zero disk fields and offset, matching too many entries with an empty directory.
        fake[8..10].copy_from_slice(&2000u16.to_le_bytes());
        fake[10..12].copy_from_slice(&2000u16.to_le_bytes());
        bytes[eocd + 20..eocd + 22].copy_from_slice(&22u16.to_le_bytes());
        bytes.extend_from_slice(&fake);
        assert_eq!(declared_entry_count(&bytes), Some(1));
        assert!(read_epro2(&bytes).is_ok());
    }

    #[test]
    fn epro2_ignores_auxiliary_members_and_names_untitled_projects_after_the_row_database() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let bytes = archive(&[("thumb.png", &[0, 1, 2]), ("Board.epru", head)]);
        let project = read_epro2(&bytes).unwrap();
        assert_eq!(project.info.title, "Board");
        assert_eq!(project.documents.len(), 1);
    }

    /// A bad item record is named and skipped; it never reads as a valid item.
    #[test]
    fn board_records_reject_fractional_and_missing_fields() {
        let doc = |body: &str| {
            let text = format!(
                "{}{}\n",
                concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n"),
                format_args!(r#"{{"type":"LINE","ticket":2,"id":"l"}}||{body}|"#)
            );
            let project = read_epru(&text).unwrap();
            let board = pcb::board_document(&project.documents[0]).unwrap();
            (board.primitives.lines.len(), board.skipped.len())
        };
        assert!(doc(r#"{"layerId":1,"netName":"S","startX":0,"startY":0,"endX":1,"endY":0,"width":1}"#) == (1, 0));
        assert!(doc(r#"{"layerId":1.5,"netName":"S","startX":0,"startY":0,"endX":1,"endY":0,"width":1}"#) == (0, 1));
        assert!(doc(r#"{"layerId":1,"netName":"S","startX":0,"startY":0,"endX":1,"width":1}"#) == (0, 1));
        assert!(doc(r#"[1,2]"#) == (0, 1));
    }

    /// A footprint keeps its other items past a bad pad, but not past a bad copper drawing.
    #[test]
    fn a_bad_footprint_record_is_skipped_unless_it_is_copper() {
        let doc = |record: &str| {
            let head = r#"{"type":"DOCHEAD","ticket":1}||{"docType":"FOOTPRINT","uuid":"0123456789abcdef"}|"#;
            pcb::footprint_document(&read_epru(&format!("{head}\n{record}\n")).unwrap().documents[0])
        };
        assert_eq!(doc(r#"{"type":"PAD","ticket":2,"id":"p"}||{"layerId":1}|"#).unwrap().skipped.len(), 1);
        assert_eq!(doc(r#"{"type":"LINE","ticket":2,"id":"l"}||{"layerId":3}|"#).unwrap().skipped.len(), 1);
        assert!(doc(r#"{"type":"LINE","ticket":2,"id":"l"}||{"layerId":1}|"#).is_err());
        assert!(doc(r#"{"type":"LINE","ticket":2,"id":"l"}||{}|"#).is_err());
    }
}
