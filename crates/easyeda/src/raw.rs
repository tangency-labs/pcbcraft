//! Row-log framing and eventual-consistency resolution for `.epru` files.

use serde_json::Value;
use std::collections::BTreeMap;

use crate::Error;

/// Most records accepted in one `.epru` database.
pub const MAX_ROWS: usize = 1_000_000;
/// Most documents accepted in one `.epru` database.
pub const MAX_DOCUMENTS: usize = 4096;
/// Most bytes accepted on one physical line.
pub const MAX_LINE_BYTES: usize = 16 << 20;

/// Project metadata from `project2.json`, or the document title when that file is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectInfo {
    pub title: String,
    pub editor_version: String,
    pub description: String,
}

impl ProjectInfo {
    /// Decode the optional metadata members; invalid types leave the field empty.
    pub(crate) fn from_metadata(value: &Value) -> Self {
        let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        Self { title: text("title"), editor_version: text("editorVersion"), description: text("description") }
    }
}

/// One resolved atom of a document.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub kind: String,
    pub id: String,
    pub ticket: u64,
    pub body: Value,
}

/// One EasyEDA document with its resolved, live rows in first-seen order.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub doc_type: String,
    pub uuid: String,
    pub client: String,
    pub rows: Vec<Row>,
}

/// A decoded EasyEDA project row database.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Project {
    pub info: ProjectInfo,
    pub documents: Vec<Document>,
}

#[derive(Debug)]
struct PendingDocument {
    doc_type: String,
    uuid: String,
    client: String,
    rows: Vec<Row>,
    by_id: BTreeMap<String, usize>,
    active: Vec<bool>,
}

impl PendingDocument {
    /// Start a document from its `DOCHEAD` body; a missing `docType` is an error.
    fn new(body: &Value) -> Result<Self, Error> {
        let doc_type = body.get("docType").and_then(Value::as_str).unwrap_or_default();
        if doc_type.is_empty() {
            return Err(Error::InvalidRecord("DOCHEAD is missing docType".into()));
        }
        let uuid = body.get("uuid").and_then(Value::as_str).unwrap_or_default().to_owned();
        let client = body.get("client").and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(Self { doc_type: doc_type.to_owned(), uuid, client, rows: Vec::new(), by_id: BTreeMap::new(), active: Vec::new() })
    }
}

/// Split one record line into its outer header object and optional inner JSON body.
fn split_line(line: &str, number: usize) -> Result<(Value, Option<Value>), Error> {
    if line.len() > MAX_LINE_BYTES {
        return Err(Error::TooLarge(format!("line {number} exceeds {} MiB", MAX_LINE_BYTES >> 20)));
    }
    // Parse the header object first so a `||` inside a string value (such as an id) is not
    // mistaken for the separator.
    let mut stream = serde_json::Deserializer::from_str(line).into_iter::<Value>();
    let header = match stream.next() {
        Some(Ok(header)) => header,
        Some(Err(error)) => return Err(Error::Syntax { line: number, message: format!("invalid record header: {error}") }),
        None => return Err(Error::Syntax { line: number, message: "record has no header".into() }),
    };
    let Some(payload) = line[stream.byte_offset()..].strip_prefix("||") else {
        return Err(Error::Syntax { line: number, message: "record has no `||` separator".into() });
    };
    if !header.is_object() {
        return Err(Error::Syntax { line: number, message: "record header must be a JSON object".into() });
    }
    let payload = payload.strip_suffix('|').unwrap_or(payload);
    if payload.trim().is_empty() {
        return Ok((header, None));
    }
    let body: Value =
        serde_json::from_str(payload).map_err(|error| Error::Syntax { line: number, message: format!("invalid record payload: {error}") })?;
    if body.is_null() {
        return Err(Error::Syntax { line: number, message: "record payload must not be literal null".into() });
    }
    Ok((header, Some(body)))
}

/// Parse an `.epru` text, resolving duplicate identifiers by ticket and dropping deleted atoms.
///
/// Atom updates and tombstones are replayed for every document, including currently deleted
/// ones; deletion is applied only when the documents are emitted. An empty payload is a
/// tombstone for an atom and clears a `DELETE_DOC` deletion; a payload that is literal `null`
/// is a syntax error rather than a tombstone or restore. A `DELETE_DOC` record whose payload is
/// not an object, or whose `isDelete` is present but not a boolean (including `null`), is a
/// syntax error rather than a restore. A present `ticket` that is not an unsigned integer is a
/// syntax error; a missing one reads as 0.
pub(crate) fn parse(text: &str) -> Result<Project, Error> {
    let mut documents: Vec<PendingDocument> = Vec::new();
    // Per document: whether it is deleted, and the ticket of the newest deletion-status record.
    let mut deleted: Vec<(bool, u64)> = Vec::new();
    let mut record_count = 0usize;
    for (index, raw_line) in text.split('\n').enumerate() {
        let number = index + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        // The physical-line limit applies to blank lines too, so an oversized padding line is
        // refused rather than skipped.
        if line.len() > MAX_LINE_BYTES {
            return Err(Error::TooLarge(format!("line {number} exceeds {} MiB", MAX_LINE_BYTES >> 20)));
        }
        if line.trim().is_empty() {
            continue;
        }
        record_count = record_count.saturating_add(1);
        if record_count > MAX_ROWS {
            return Err(Error::TooLarge(format!("EasyEDA row database has more than {MAX_ROWS} records")));
        }
        let (header, body) = split_line(line, number)?;
        let kind = header
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Syntax { line: number, message: "record header has no string type".into() })?;
        // A missing ticket is the oldest possible; a present one must be an unsigned integer so
        // a malformed value can never silently make a tombstone look older than it is.
        let ticket = match header.get("ticket") {
            None => 0,
            Some(value) => {
                value.as_u64().ok_or_else(|| Error::Syntax { line: number, message: "record ticket must be an unsigned integer".into() })?
            }
        };
        if kind == "DOCHEAD" {
            let body = body.ok_or_else(|| Error::Syntax { line: number, message: "DOCHEAD has no document metadata".into() })?;
            if documents.len() >= MAX_DOCUMENTS {
                return Err(Error::TooLarge(format!("EasyEDA row database has more than {MAX_DOCUMENTS} documents")));
            }
            documents.push(PendingDocument::new(&body)?);
            deleted.push((false, 0));
            continue;
        }
        let Some(document) = documents.last_mut() else {
            return Err(Error::Syntax { line: number, message: "record appears before any DOCHEAD".into() });
        };
        let status_ticket = deleted.last().map_or(0, |status| status.1);
        if kind == "DELETE_DOC" {
            // An empty payload or object clears a deletion; literal `null` was rejected while
            // splitting the line. A newer record always wins, so a clearing record restores a
            // deleted document and a later deletion removes it again. A malformed payload is
            // refused even when the record is outdated, so it can never be read as a restore.
            let is_delete = match body.as_ref() {
                None => false,
                Some(Value::Object(map)) => match map.get("isDelete") {
                    None => false,
                    Some(Value::Bool(flag)) => *flag,
                    Some(_) => {
                        return Err(Error::Syntax { line: number, message: "DELETE_DOC isDelete must be a boolean".into() });
                    }
                },
                Some(_) => return Err(Error::Syntax { line: number, message: "DELETE_DOC payload must be an object".into() }),
            };
            if ticket >= status_ticket
                && let Some(flag) = deleted.last_mut()
            {
                *flag = (is_delete, ticket);
            }
            continue;
        }
        // Atom history is replayed whether or not the document is currently deleted, so a
        // later clearing record restores exactly the rows that were live when it arrived.
        let Some(id_value) = header.get("id") else {
            return Err(Error::Syntax { line: number, message: format!("{kind} record has no id") });
        };
        let id = match id_value {
            Value::String(id) if !id.is_empty() => id.clone(),
            _ => return Err(Error::Syntax { line: number, message: format!("{kind} record id must be a non-empty string") }),
        };
        let row = body.map(|body| Row { kind: kind.to_owned(), id: id.clone(), ticket, body });
        if let Some(&existing) = document.by_id.get(&id) {
            if document.rows[existing].ticket > ticket {
                continue;
            }
            match row {
                Some(row) => {
                    document.rows[existing] = row;
                    document.active[existing] = true;
                }
                None => {
                    // Keep the deletion's ticket so a delayed older update stays rejected.
                    document.rows[existing].ticket = ticket;
                    document.active[existing] = false;
                }
            }
        } else {
            let index = document.rows.len();
            // A placeholder keeps the first-seen position when a later record resurrects a
            // deleted atom; inactive rows are filtered after reading.
            let placeholder = match row {
                Some(row) => row,
                None => Row { kind: kind.to_owned(), id: id.clone(), ticket, body: Value::Null },
            };
            let live = placeholder.body != Value::Null;
            document.by_id.insert(id, index);
            document.rows.push(placeholder);
            document.active.push(live);
        }
    }
    let mut out = Vec::with_capacity(documents.len());
    for (document, removed) in documents.into_iter().zip(deleted) {
        if removed.0 {
            continue;
        }
        let PendingDocument { doc_type, uuid, client, rows, active, .. } = document;
        let rows = rows.into_iter().zip(active).filter_map(|(row, live)| live.then_some(row)).collect();
        out.push(Document { doc_type, uuid, client, rows });
    }
    Ok(Project { info: ProjectInfo::default(), documents: out })
}
