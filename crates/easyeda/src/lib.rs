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

/// Entry count declared by the end-of-central-directory record (or its ZIP64 counterpart), read
/// before the ZIP library indexes the central directory.
///
/// Returns `None` when no record is found or it is truncated; the ZIP library then reports the
/// damage itself. The result is advisory only and is used to refuse oversized directories early.
fn declared_entry_count(bytes: &[u8]) -> Option<u64> {
    const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const LOCATOR: [u8; 4] = [0x50, 0x4b, 0x06, 0x07];
    const ZIP64_EOCD: [u8; 4] = [0x50, 0x4b, 0x06, 0x06];
    let u16_at = |at: usize| bytes.get(at..at + 2).map(|b| u64::from(u16::from_le_bytes([b[0], b[1]])));
    let u64_at = |at: usize| bytes.get(at..at + 8).map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]));
    // The record is at least 22 bytes and may be followed by a comment of up to 65535 bytes.
    let last = bytes.len().checked_sub(22)?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    // A candidate counts only when its declared comment ends inside the archive, so a fake record
    // embedded in a genuine ZIP comment (whose own comment length overruns the file) is skipped.
    let eocd = (first..=last)
        .rev()
        .find(|&at| bytes[at..].starts_with(&EOCD) && u16_at(at + 20).is_some_and(|comment| (at as u64) + 22 + comment <= bytes.len() as u64))?;
    let total = u16_at(eocd + 10)?;
    if total != u64::from(u16::MAX) {
        return Some(total);
    }
    // A saturated count means the real one is in the ZIP64 record named by the locator.
    let locator = eocd.checked_sub(20)?;
    if !bytes[locator..].starts_with(&LOCATOR) {
        return Some(total);
    }
    let zip64 = usize::try_from(u64_at(locator + 8)?).ok()?;
    if !bytes.get(zip64..)?.starts_with(&ZIP64_EOCD) {
        return Some(total);
    }
    u64_at(zip64 + 32)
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
        let again = r#"{"type":"DELETE_DOC","ticket":5,"id":"d"}||{"isDelete":true}|"#;
        assert!(read_epru(&format!("{head}\n{delete}\n")).unwrap().documents.is_empty());
        assert_eq!(read_epru(&format!("{head}\n{delete}\n{clear}\n")).unwrap().documents.len(), 1);
        assert!(read_epru(&format!("{head}\n{delete}\n{clear}\n{again}\n")).unwrap().documents.is_empty());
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

    /// A present boolean field with a non-boolean value is refused, not read as false.
    #[test]
    fn mistyped_boolean_fields_are_errors() {
        let map: serde_json::Map<String, Value> = serde_json::from_str(r#"{"plated":"true","locked":null}"#).unwrap();
        assert!(pcb::optional_bool(&map, "plated").is_err());
        assert_eq!(pcb::optional_bool(&map, "locked").unwrap(), false);
        assert_eq!(pcb::optional_bool(&map, "absent").unwrap(), false);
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

    /// A central directory that declares too many entries is refused before it is indexed.
    #[test]
    fn epro2_refuses_a_declared_entry_count_over_the_cap() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let mut bytes = archive(&[("A.epru", head)]);
        assert_eq!(declared_entry_count(&bytes), Some(1));
        let eocd = bytes.len() - 22;
        // Claim 2000 entries in the end record; the library would report a damaged archive.
        bytes[eocd + 10..eocd + 12].copy_from_slice(&2000u16.to_le_bytes());
        assert!(matches!(read_epro2(&bytes), Err(Error::TooLarge(_))));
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

    #[test]
    fn epro2_ignores_auxiliary_members_and_names_untitled_projects_after_the_row_database() {
        let head = concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n").as_bytes();
        let bytes = archive(&[("thumb.png", &[0, 1, 2]), ("Board.epru", head)]);
        let project = read_epro2(&bytes).unwrap();
        assert_eq!(project.info.title, "Board");
        assert_eq!(project.documents.len(), 1);
    }

    #[test]
    fn board_records_reject_fractional_and_missing_fields() {
        let doc = |body: &str| {
            let text = format!(
                "{}{}\n",
                concat!(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#, "\n"),
                format_args!(r#"{{"type":"LINE","ticket":2,"id":"l"}}||{body}|"#)
            );
            let project = read_epru(&text).unwrap();
            pcb::board_document(&project.documents[0])
        };
        assert!(doc(r#"{"layerId":1,"netName":"S","startX":0,"startY":0,"endX":1,"endY":0,"width":1}"#).is_ok());
        assert!(doc(r#"{"layerId":1.5,"netName":"S","startX":0,"startY":0,"endX":1,"endY":0,"width":1}"#).is_err());
        assert!(doc(r#"{"layerId":1,"netName":"S","startX":0,"startY":0,"endX":1,"width":1}"#).is_err());
        assert!(doc(r#"[1,2]"#).is_err());
    }
}
