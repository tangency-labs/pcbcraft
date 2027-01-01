//! Read-only windows over selected project collections. Cursors are local to a session opening.

use std::{
    io::{self, Write},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{CommandError, Project, Session};

/// Largest object count that may be requested for a page, before applying the byte budget.
pub const MAX_PAGE_SIZE: usize = 5_000;
const DEFAULT_PAGE_SIZE: usize = 1_000;
// Hex encoding doubles this byte count on the wire.
const SUMMARY_CHUNK_BYTES: usize = 256 << 10;
// The result is embedded as a JSON string by MCP. Keep room for the fixed result
// envelope and, on paged responses, the project, history and continuation fields.
const TEXT_BUDGET: usize = (1 << 20) - 4096;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Summary,
    Terminal,
    Track,
    Via,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    project: Uuid,
    opening: Uuid,
    revision: u64,
    kind: Kind,
    offset: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary_sha256: Option<[u8; 32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    routed_sha256: Option<[u8; 32]>,
}

/// Compare library catalog snapshots by pointer identity rather than inner `()` value.
#[derive(Clone, Debug)]
struct CatalogIdentity(Arc<()>);

impl PartialEq for CatalogIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CatalogIdentity {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SummaryKey {
    opening: Uuid,
    revision: u64,
    update_plan_token: Option<Uuid>,
    ready_fill: Option<crate::board::fill::SlotStamp>,
    catalog_identity: CatalogIdentity,
    can_undo: bool,
    can_redo: bool,
}

/// One disposable serialized project summary for paged `kind: "summary"` reads.
/// Never retained by authored history snapshots; rebuilt when the opening, revision,
/// ready zone fill, board-update preview, library catalog or undo/redo availability changes.
#[derive(Debug)]
pub(crate) struct CachedSummary {
    key: SummaryKey,
    bytes: Arc<[u8]>,
    sha256: [u8; 32],
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    kind: Kind,
    page_size: Option<usize>,
    cursor: Option<Cursor>,
}

impl Session {
    /// Read terminal, track or via pages, or retrieve the project summary as bounded byte chunks.
    /// The request and any non-null cursor must be JSON objects. Continuations reject a different
    /// runtime opening, revision or collection; summary continuations also reject changed summary
    /// bytes. Reads do not modify the project or history; the first paged read allocates its opening identity.
    pub fn inspect_page(&self, params: &Value) -> Result<Value, CommandError> {
        let Some(fields) = params.as_object() else {
            return Err(CommandError::InvalidParams("expected an inspection request object".into()));
        };
        if fields.get("cursor").is_some_and(|cursor| !cursor.is_null() && !cursor.is_object()) {
            return Err(CommandError::InvalidParams("inspection cursor must be an object or null".into()));
        }
        let request: Request = Request::deserialize(params).map_err(|_| {
            CommandError::InvalidParams("expected a kind of summary, terminal, track or via, an optional page_size, and an optional cursor".into())
        })?;
        if request.kind == Kind::Summary && request.page_size.is_some() {
            return Err(CommandError::InvalidParams("summary chunks have a fixed byte size; omit page_size".into()));
        }
        let count = request.page_size.unwrap_or(DEFAULT_PAGE_SIZE);
        if !(1..=MAX_PAGE_SIZE).contains(&count) {
            return Err(CommandError::InvalidParams(format!("page_size must be between 1 and {MAX_PAGE_SIZE}")));
        }
        let project = self.project().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let opening = self.inspection_opening.get_or_init(crate::fresh_id).clone()?;
        let mut position = Cursor {
            project: project.id(),
            opening,
            revision: self.revision(),
            kind: request.kind,
            offset: 0,
            summary_sha256: None,
            routed_sha256: None,
        };
        if let Some(cursor) = request.cursor {
            if cursor.project != position.project || cursor.opening != position.opening {
                return Err(CommandError::InvalidParams("inspection cursor is from a different project opening".into()));
            }
            if cursor.kind != position.kind
                || cursor.offset == 0
                || cursor.summary_sha256.is_some() != (cursor.kind == Kind::Summary)
                || cursor.routed_sha256.is_some() != matches!(cursor.kind, Kind::Track | Kind::Via)
            {
                return Err(CommandError::InvalidParams("inspection cursor does not match this collection".into()));
            }
            if cursor.revision != position.revision {
                return Err(CommandError::StaleRevision { current: position.revision });
            }
            position = cursor;
        }
        let mut result = json!({
            "project": project.id(),
            "board": if matches!(request.kind, Kind::Track | Kind::Via) { project.board_target().map(|board| board.board) } else { None },
            "revision": self.revision(), "can_undo": !self.undo.is_empty(), "can_redo": !self.redo.is_empty(), "kind": request.kind,
        });
        let (items, next) = match position.kind {
            Kind::Summary => {
                let (bytes, sha256) = self.cached_summary(opening)?;
                if position.summary_sha256.is_some_and(|digest| digest != sha256) {
                    return Err(CommandError::InvalidParams("project summary changed; restart without a cursor".into()));
                }
                let chunk = summary_chunk_from_bytes(&bytes, sha256, position.offset, SUMMARY_CHUNK_BYTES)?;
                result["chunk_hex"] = json!(chunk.hex);
                result["next_cursor"] = json!(chunk.next.map(|offset| Cursor { offset, summary_sha256: Some(chunk.sha256), ..position }));
                return Ok(result);
            }
            Kind::Terminal => collect(
                terminals(project),
                position.offset,
                count,
                |(sheet, symbol, pin)| json!({"sheet": sheet, "endpoint": {"symbol": symbol.id(), "terminal": pin}}),
            ),
            Kind::Track | Kind::Via => {
                let routed = project.boards().next().map(|board| board.inspect_routed()).unwrap_or_default();
                let rows = if position.kind == Kind::Track { routed.tracks } else { routed.vias };
                // Fill can complete or disappear at fixed revision. Hash the same projection we page,
                // not a slot generation sampled separately from the island pass.
                let mut hash = Sha256::new();
                serde_json::to_writer(&mut hash, &rows).map_err(|_| CommandError::Unavailable("could not encode routed inspection".into()))?;
                let digest: [u8; 32] = hash.finalize().into();
                if position.routed_sha256.is_some_and(|prior| prior != digest) {
                    return Err(CommandError::InvalidParams("routed inspection changed; restart without a cursor".into()));
                }
                position.routed_sha256 = Some(digest);
                collect(rows.into_iter(), position.offset, count, std::convert::identity)
            }
        }?;
        result["items"] = json!(items);
        result["next_cursor"] = json!(next.map(|offset| Cursor { offset, ..position }));
        Ok(result)
    }

    /// Return the cached compact JSON bytes and SHA-256 of [`Self::inspect`] for the current
    /// opening, revision, ready fill, board-update preview, library catalog and undo/redo availability.
    fn cached_summary(&self, opening: Uuid) -> Result<(Arc<[u8]>, [u8; 32]), CommandError> {
        use crate::board::fill::FillObservation;

        // A pending slot can become ready during inspection. Capture the stamp and material
        // together; suppressed, pending and failed slots all project bare routed copper.
        let board = self.project().and_then(|project| project.boards().next());
        let (ready_fill, fill) = match board.map(|view| view.observe_zone_fill().1) {
            Some(FillObservation::Ready { stamp, fill }) => (Some(stamp), Some(fill)),
            _ => (None, None),
        };
        let key = SummaryKey {
            ready_fill,
            opening,
            revision: self.revision(),
            update_plan_token: self.board_update_plan_token(),
            catalog_identity: CatalogIdentity(self.libraries.cache_identity()),
            can_undo: !self.undo.is_empty(),
            can_redo: !self.redo.is_empty(),
        };
        if let Ok(cache) = self.inspection_summary_cache.try_lock()
            && let Some(entry) = cache.as_ref().filter(|entry| entry.key == key)
        {
            return Ok((Arc::clone(&entry.bytes), entry.sha256));
        }
        let prepared = board.map(|view| (view.target, view.inspect_routed_from(fill.as_deref())));
        let summary = self.inspect_with_prepared_vias(Default::default(), prepared);
        let bytes = serde_json::to_vec(&summary).map_err(|_| CommandError::Unavailable("could not encode the project summary".into()))?;
        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
        let bytes: Arc<[u8]> = Arc::from(bytes);
        if let Ok(mut cache) = self.inspection_summary_cache.try_lock() {
            *cache = Some(CachedSummary { key, bytes: Arc::clone(&bytes), sha256 });
        }
        Ok((bytes, sha256))
    }
}

/// Traverse the authored sheet, placement and pin order. These addresses do not require
/// resolving electrical nets; pins on different units or sheets are never collapsed together.
fn terminals(project: &Project) -> impl Iterator<Item = (Uuid, &crate::schematic::SymbolPlacement, &str)> {
    project.sheets.iter().flat_map(|sheet| {
        sheet
            .symbols
            .iter()
            .flat_map(move |symbol| symbol.unit_definition().pins().iter().map(move |pin| (sheet.sheet_id, symbol, pin.number.as_str())))
    })
}

/// Return a non-skipping window and the next offset, stopping at the count or the escaped
/// JSON budget. An out-of-range continuation or a row too large on its own is an error.
fn collect<T>(
    rows: impl Iterator<Item = T>,
    offset: usize,
    count: usize,
    inspect: impl Fn(T) -> Value,
) -> Result<(Vec<Value>, Option<usize>), CommandError> {
    let mut size = 0;
    let mut items = Vec::new();
    for (index, row) in rows.enumerate().skip(offset) {
        if items.len() == count {
            return Ok((items, Some(index)));
        }
        let row = inspect(row);
        if let Some(bytes) = (TEXT_BUDGET - size).checked_sub(1).and_then(|remaining| escaped_size(&row, remaining)) {
            size += bytes + 1; // Include the separator, even for the first row.
            items.push(row);
        } else if items.is_empty() {
            return Err(CommandError::CapExceeded("an inspection object exceeds the reply size limit".into()));
        } else {
            return Ok((items, Some(index)));
        }
    }
    if items.is_empty() && offset != 0 {
        return Err(CommandError::InvalidParams("inspection cursor is past the end of the collection".into()));
    }
    Ok((items, None))
}

struct SummaryChunk {
    hex: String,
    next: Option<usize>,
    sha256: [u8; 32],
}

/// Encode one byte window from an already-serialized compact JSON summary.
/// Hex keeps split UTF-8 and split escapes lossless.
fn summary_chunk_from_bytes(bytes: &[u8], sha256: [u8; 32], offset: usize, count: usize) -> Result<SummaryChunk, CommandError> {
    let Some(rest) = bytes.get(offset..) else {
        return Err(CommandError::InvalidParams("inspection cursor is past the end of the summary".into()));
    };
    if rest.is_empty() {
        return Err(CommandError::InvalidParams("inspection cursor is past the end of the summary".into()));
    }
    let take = count.min(rest.len());
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(take * 2);
    for &byte in rest.get(..take).unwrap_or_default() {
        hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
        hex.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    Ok(SummaryChunk { hex, next: (take < rest.len()).then_some(offset + take), sha256 })
}

/// Measure bytes after JSON string escaping, aborting serialization at the budget. Compact
/// JSON has no literal control bytes, so only quotes and backslashes need another byte.
fn escaped_size(value: &Value, limit: usize) -> Option<usize> {
    struct Counter(usize);
    impl Write for Counter {
        /// Count emitted data plus the bytes that a JSON string adds to this data.
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let escaped = data.len() + data.iter().filter(|&&byte| matches!(byte, b'"' | b'\\')).count();
            self.0 = self.0.checked_sub(escaped).ok_or_else(|| io::Error::other("inspection text exceeds its budget"))?;
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(limit);
    serde_json::to_writer(&mut counter, value).ok()?;
    Some(limit - counter.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A byte-limited page must resume at the first omitted row or refuse an oversized row.
    #[test]
    fn byte_budget_keeps_the_next_row_and_rejects_an_oversize_row() {
        let row = json!("\\".repeat(TEXT_BUDGET / 8 + 16));
        let rows = [&row, &row];
        let (page, next) = collect(rows.into_iter(), 0, 2, Value::clone).unwrap();
        assert_eq!(page.as_slice(), std::slice::from_ref(&row));
        assert_eq!(next, Some(1));
        let (page, next) = collect(rows.into_iter(), 1, 2, Value::clone).unwrap();
        assert_eq!(page, [row]);
        assert_eq!(next, None);
        let oversized = json!("\\".repeat(TEXT_BUDGET / 4 + 1));
        assert!(escaped_size(&oversized, TEXT_BUDGET).is_none());
        assert!(matches!(collect([oversized].into_iter(), 0, 1, std::convert::identity), Err(CommandError::CapExceeded(_))));
    }

    /// Serialize and slice a summary value in tests using the same encoder path.
    fn summary_chunk(value: &Value, offset: usize, count: usize) -> Result<SummaryChunk, CommandError> {
        let bytes = serde_json::to_vec(value).map_err(|_| CommandError::Unavailable("could not encode the project summary".into()))?;
        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
        summary_chunk_from_bytes(&bytes, sha256, offset, count)
    }

    /// Recover an exact-multiple summary split inside multibyte UTF-8 and reject an EOF cursor.
    #[test]
    fn summary_chunks_preserve_split_bytes_and_terminate_on_exact_boundary() {
        let value = json!("é");
        let first = summary_chunk(&value, 0, 2).unwrap();
        let second = summary_chunk(&value, 2, 2).unwrap();
        assert_eq!((first.hex.as_str(), first.next), ("22c3", Some(2)));
        assert_eq!((second.hex.as_str(), second.next), ("a922", None));
        assert_eq!(first.sha256, second.sha256);
        assert_ne!(first.sha256, summary_chunk(&json!("ê"), 0, 2).unwrap().sha256);
        assert!(matches!(summary_chunk(&value, 4, 2), Err(CommandError::InvalidParams(_))));
    }

    /// Repeated summary reads reuse the cached serialized bytes until the session state changes.
    #[test]
    fn summary_cache_reuses_bytes_and_invalidates_on_edit() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name": "Cached summary"})).unwrap();
        let first = session.inspect_page(&json!({"kind": "summary"})).unwrap();
        assert!(first["next_cursor"].is_null());
        let opening = session.inspection_opening.get().unwrap().clone().unwrap();
        let (bytes_a, sha_a) = session.cached_summary(opening).unwrap();
        let (bytes_b, sha_b) = session.cached_summary(opening).unwrap();
        assert!(Arc::ptr_eq(&bytes_a, &bytes_b));
        assert_eq!(sha_a, sha_b);
        session
            .apply(crate::PLACE_SYMBOL, &json!({"definition": "header-8", "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}))
            .unwrap();
        assert!(session.inspection_summary_cache.lock().unwrap().is_none());
        let (bytes_c, sha_c) = session.cached_summary(opening).unwrap();
        assert!(!Arc::ptr_eq(&bytes_a, &bytes_c));
        assert_ne!(sha_a, sha_c);
    }

    /// Object requests start with an omitted or null cursor and resume with the issued object.
    #[test]
    fn inspection_accepts_object_requests_and_issued_object_cursors() -> Result<(), CommandError> {
        let mut session = Session::default();
        session.apply("project.new", &json!({}))?;
        session.apply(crate::PLACE_SYMBOL, &json!({"definition":"header-8", "x_nm":0, "y_nm":0, "expected_revision":session.revision()}))?;

        let all = session.inspect_page(&json!({"kind":"terminal"}))?;
        let first = session.inspect_page(&json!({"kind":"terminal", "page_size":1, "cursor":null}))?;
        assert!(first["next_cursor"].is_object());
        let rest = session.inspect_page(&json!({"kind":"terminal", "cursor":first["next_cursor"]}))?;
        let items = all["items"].as_array().ok_or_else(|| CommandError::Unavailable("missing test terminals".into()))?;
        assert_eq!(items.len(), 8);
        assert_eq!(first["items"], json!(items[..1]));
        assert_eq!(rest["items"], json!(items[1..]));
        assert!(rest["next_cursor"].is_null());
        Ok(())
    }

    /// Inspection params must be an object, even when every value has the right type.
    #[test]
    fn inspection_rejects_positional_request_params() -> Result<(), CommandError> {
        let mut session = Session::default();
        session.apply("project.new", &json!({}))?;
        session.inspect_page(&json!({"kind":"terminal", "page_size":1, "cursor":null}))?;

        assert!(matches!(session.inspect_page(&json!(["terminal", 1, null])), Err(CommandError::InvalidParams(_))));
        Ok(())
    }

    /// The fields of a valid continuation still cannot be supplied as a positional array.
    #[test]
    fn inspection_rejects_positional_cursor() -> Result<(), CommandError> {
        let mut session = Session::default();
        session.apply("project.new", &json!({}))?;
        session.apply(crate::PLACE_SYMBOL, &json!({"definition":"header-8", "x_nm":0, "y_nm":0, "expected_revision":session.revision()}))?;
        let first = session.inspect_page(&json!({"kind":"terminal", "page_size":1}))?;
        let cursor = &first["next_cursor"];
        assert!(cursor.is_object());
        session.inspect_page(&json!({"kind":"terminal", "cursor":cursor}))?;

        let positional = json!([cursor["project"], cursor["opening"], cursor["revision"], cursor["kind"], cursor["offset"], null]);
        assert!(matches!(session.inspect_page(&json!({"kind":"terminal", "cursor":positional})), Err(CommandError::InvalidParams(_))));
        Ok(())
    }

    /// Local history refreshes summary bytes and retires the prior continuation without changing revision.
    #[test]
    fn summary_cache_and_cursor_follow_local_history() -> Result<(), CommandError> {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Paged local history"}))?;
        for index in 0..256 {
            session.apply(
                crate::PLACE_SYMBOL,
                &json!({"definition":"header-8", "x_nm":index % 16 * 12_700_000, "y_nm":index / 16 * 12_700_000, "expected_revision":session.revision()}),
            )?;
        }
        let snapshot = session.snapshot().ok_or_else(|| CommandError::Unavailable("missing test snapshot".into()))?;
        session.open_snapshot(snapshot);
        let revision = session.revision();
        let request = json!({"kind":"summary"});
        let mut page = session.inspect_page(&request)?;
        let opening = session.inspection_opening.get_or_init(crate::fresh_id).clone()?;
        let (mut bytes, mut sha) = session.cached_summary(opening)?;
        assert!(page["next_cursor"].is_object());
        assert_eq!(page["can_undo"], false);
        assert_eq!(page["can_redo"], false);
        assert_eq!(page["next_cursor"]["summary_sha256"], json!(sha));
        for (index, (command, can_undo, can_redo)) in [
            (None, true, false),
            (Some("edit.undo"), true, true),
            (Some("edit.redo"), true, false),
            (Some("edit.undo"), true, true),
            (Some("edit.undo"), false, true),
            (None, true, false),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(command) = command {
                assert_eq!(session.apply(command, &Value::Null)?, revision);
            } else {
                session.record_local_edit(42_u64);
            }
            assert_eq!(session.revision(), revision);
            assert!(matches!(
                session.inspect_page(&json!({"kind":"summary", "cursor":page["next_cursor"]})),
                Err(CommandError::InvalidParams(message)) if message == "project summary changed; restart without a cursor"
            ));
            page = session.inspect_page(&request)?;
            let (next_bytes, next_sha) = session.cached_summary(opening)?;
            assert!(!Arc::ptr_eq(&bytes, &next_bytes));
            assert_ne!(next_sha, sha);
            assert_eq!(next_bytes.as_ref(), session.inspect().to_string().as_bytes());
            assert_eq!(page["can_undo"], can_undo);
            assert_eq!(page["can_redo"], can_redo);
            assert_eq!(page["next_cursor"]["summary_sha256"], json!(next_sha));
            (bytes, sha) = (next_bytes, next_sha);
            if index == 0 {
                // Keep undo available through the next undo/redo so only the redo flag changes.
                session.record_local_edit(43_u64);
            }
        }
        Ok(())
    }

    /// Escaped byte accounting accepts the exact limit and refuses one byte less.
    #[test]
    fn escaped_size_matches_the_mcp_text_representation_at_its_boundary() {
        let value = json!({"key": "⌀\t\r\n\u{0000}\\\""});
        let size = json!(value.to_string()).to_string().len() - 2;
        assert_eq!(escaped_size(&value, size), Some(size));
        assert_eq!(escaped_size(&value, size - 1), None);
    }

    /// Changing library sources updates linked footprint model metadata at fixed revision,
    /// so the summary cache must rebuild when the library catalog identity changes.
    #[test]
    fn summary_cache_invalidates_when_library_catalog_changes() -> Result<(), CommandError> {
        use crate::{
            board::footprint_assets::default_step,
            library::{
                parts::Reference,
                sources::{Documents, Key, Kind as SourceKind, NativeSource},
            },
        };

        let mut session = Session::default();
        session.apply("project.new", &json!({"name": "Catalog summary", "create_board": true}))?;
        let mut docs: Documents = [
            ("library.json", include_str!("../../../examples/native-parts/library.json")),
            ("symbols/resistor.json", include_str!("../../../examples/native-parts/symbols/resistor.json")),
            ("footprints/resistor-0603.json", include_str!("../../../examples/native-parts/footprints/resistor-0603.json")),
            ("categories/resistor.json", include_str!("../../../examples/native-parts/categories/resistor.json")),
            ("parts/resistor.json", include_str!("../../../examples/native-parts/parts/resistor.json")),
            ("manufacturer-parts/test-resistor.json", include_str!("../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
        ]
        .into_iter()
        .map(|(p, t)| (p.into(), t.into()))
        .collect();
        let step = include_bytes!("../../geometry/tests/fixtures/step/box.step");
        let sha = format!("{:x}", Sha256::digest(step));
        docs.insert(
            "models/resistor-box.json".into(),
            json!({
                "format": "pcbcraft-model/1",
                "library": "parts-demo",
                "id": "resistor-box",
                "revision": 1,
                "name": "Resistor Box",
                "license": "CC0-1.0",
                "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
                "redistribution": "allowed",
                "geometry": {"kind": "step", "sha256": sha, "size_bytes": step.len()}
            })
            .to_string(),
        );
        let source = Arc::new(NativeSource::load(&docs).unwrap());
        session.install_library_source("native-parts", Arc::clone(&source))?;

        let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
        let digest = crate::library::sources::part_digest(session.libraries.resolve_part(&reference).unwrap());
        let rev = session.revision();
        session.apply(
            crate::part_instances::PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "package": "0603",
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )?;
        let comp = session.project().unwrap().components.values().next().unwrap().id();
        let rev = session.revision();
        session.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": comp, "x_nm": 0, "y_nm": 0, "expected_revision": rev}))?;

        // Attach a linked footprint default STEP record from the external source.
        let model_key = Key { library: "parts-demo".into(), kind: SourceKind::Model, id: "resistor-box".into(), revision: 1 };
        let record = session.libraries.item(&model_key).unwrap().model().unwrap();
        let mut candidate = session.project().unwrap().clone();
        let fp_key = candidate.board.footprints()[0].key().unwrap();
        let mut fp_def = (**candidate.board.definitions.get(&fp_key).unwrap()).clone();
        default_step::replace(&mut fp_def.assets, &mut fp_def.imported_body_models, Some((&record, None))).unwrap();
        Arc::make_mut(&mut candidate.board).definitions.insert(fp_key, Arc::new(fp_def));
        session.change(candidate)?;

        let rev_before = session.revision();
        let opening = session.inspection_opening.get_or_init(crate::fresh_id).clone()?;
        let (bytes_resolved, sha_resolved) = session.cached_summary(opening)?;
        let parsed_resolved: Value = serde_json::from_slice(&bytes_resolved).unwrap();
        assert_eq!(parsed_resolved["project"]["board"]["footprints"][0]["model"]["binding"], "resolved");
        assert_eq!(bytes_resolved.as_ref(), session.inspect().to_string().as_bytes());

        // Removing the external source keeps revision unchanged but changes linked model metadata.
        session.execute(crate::library::sources::REMOVE, &json!({"source": "native-parts"}))?;
        assert_eq!(session.revision(), rev_before);
        let (bytes_missing, sha_missing) = session.cached_summary(opening)?;
        assert!(!Arc::ptr_eq(&bytes_resolved, &bytes_missing));
        assert_ne!(sha_resolved, sha_missing);
        let parsed_missing: Value = serde_json::from_slice(&bytes_missing).unwrap();
        assert_eq!(parsed_missing["project"]["board"]["footprints"][0]["model"]["binding"], "record_missing");
        assert_eq!(bytes_missing.as_ref(), session.inspect().to_string().as_bytes());

        // Re-installing the source restores `resolved` without advancing revision.
        session.install_library_source("native-parts", source)?;
        assert_eq!(session.revision(), rev_before);
        let (bytes_restored, sha_restored) = session.cached_summary(opening)?;
        assert!(!Arc::ptr_eq(&bytes_missing, &bytes_restored));
        assert_eq!(sha_restored, sha_resolved);
        assert_eq!(bytes_restored.as_ref(), session.inspect().to_string().as_bytes());
        Ok(())
    }
}
