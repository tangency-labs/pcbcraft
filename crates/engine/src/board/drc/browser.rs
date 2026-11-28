//! Browser editor DRC: the isolated worker receives native documents and returns only card data.
//! Neither zone geometry nor diagnostic/MCP-only rule provenance crosses back to the editor.
use super::{CheckJob, Kind, Report, Rules};
use crate::{Session, board::view::BoardTarget, persistence::Documents, schematic::Point};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Existing transport resource bound, applied before moving bytes between runtimes.
pub const MAX_BYTES: usize = 128 * 1024 * 1024;
/// Transfer and decode at most one such chunk per transport step.
pub const CHUNK_BYTES: usize = 64 * 1024;

/// Marker and cross-probe data used by the editor, not the public command report.
#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: Kind,
    pub at: Point,
    pub message: String,
    pub items: Vec<String>,
}

/// The editor's report subset. A caller must still check snapshot/view/fill authority.
#[derive(Debug, PartialEq, Eq)]
pub struct Card {
    pub rules: Rules,
    pub counts: BTreeMap<Kind, usize>,
    pub total: usize,
    pub violations: Vec<Row>,
}

impl From<Report> for Card {
    /// Project the native check to the same editor data model used by browser checks.
    fn from(report: Report) -> Self {
        Self {
            rules: report.rules,
            counts: report.counts,
            total: report.total,
            violations: report.violations.into_iter().map(|v| Row { kind: v.kind, at: v.at, message: v.message, items: v.items }).collect(),
        }
    }
}

/// One ordered message on a private worker. Individual frames have a byte bound even when
/// a Short contains many copper items (or the names of many intended nets).
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Frame {
    Header { rules: Rules, counts: BTreeMap<Kind, usize>, total: usize },
    Row { kind: Kind, at: Point, text_bytes: usize, owners: usize },
    Text(String),
    Owners(Vec<String>),
}

/// Decode and check captured documents inside the disposable worker. It has its own fill slot;
/// the caller never installs the worker's geometry in the editor's live slot.
pub fn execute(documents: &Documents, address: &str, emit: &mut dyn FnMut(&str) -> Result<(), String>) -> Result<(), String> {
    let target: BoardTarget = serde_json::from_str(address).map_err(|e| e.to_string())?;
    let snapshot = crate::persistence::decode_documents(documents)?;
    let view = snapshot.board_view(target).ok_or("Unknown isolated checker board.")?;
    let mut worker_session = Session::default();
    worker_session.open_snapshot(snapshot.clone());
    let mut job: CheckJob = worker_session.design_check_job(&serde_json::json!({"board":target.board})).map_err(|e| e.to_string())?;
    while !job.step(256) {}
    let report = job.take_report().ok_or("Isolated checker did not finish.")?;
    let mut bytes = 0_usize;
    let mut send = |frame| {
        let text = serde_json::to_string(&frame).map_err(|e| e.to_string())?;
        bytes = bytes.saturating_add(text.len());
        if text.len() > CHUNK_BYTES || bytes > MAX_BYTES {
            return Err("Isolated checker report exceeds its transport bound.".into());
        }
        emit(&text)
    };
    send(Frame::Header { rules: report.rules, counts: report.counts, total: report.total })?;
    for row in report.violations {
        let owners: Vec<_> = row
            .items
            .iter()
            .filter_map(|item| {
                let owner = item.split_once(':').map_or(item.as_str(), |(owner, _)| owner);
                view.footprint_part(owner).map(|_| owner)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        send(Frame::Row { kind: row.kind, at: row.at, text_bytes: row.message.len(), owners: owners.len() })?;
        // Leave room for the worst JSON string escaping expansion, including control bytes.
        let mut rest = row.message.as_str();
        while !rest.is_empty() {
            let end = rest.floor_char_boundary(rest.len().min(CHUNK_BYTES / 8));
            send(Frame::Text(rest[..end].to_owned()))?;
            rest = &rest[end..];
        }
        for chunk in owners.chunks(64) {
            send(Frame::Owners(chunk.iter().map(|owner| (*owner).to_owned()).collect()))?;
        }
    }
    Ok(())
}

/// Partial worker messages are retained locally until terminal success, never shown as a report.
#[derive(Default)]
pub struct Reader {
    card: Option<Card>,
    bytes: usize,
    declared_bytes: usize,
    remaining: (usize, usize),
}

impl Reader {
    /// Validate one bounded frame and reject out-of-order headers or excess finding records.
    pub fn push(&mut self, text: &str) -> Result<(), String> {
        self.bytes = self.bytes.saturating_add(text.len());
        if text.len() > CHUNK_BYTES || self.bytes > MAX_BYTES {
            return Err("Isolated checker report exceeds its transport bound.".into());
        }
        let frame = serde_json::from_str(text).map_err(|e| e.to_string())?;
        match frame {
            Frame::Header { rules, counts, total } if self.card.is_none() => {
                if counts.values().try_fold(0_usize, |sum, n| sum.checked_add(*n)) != Some(total) {
                    return Err("Invalid isolated checker finding counts.".into());
                }
                self.card = Some(Card { rules, counts, total, violations: Vec::new() });
            }
            Frame::Row { kind, at, text_bytes, owners } => {
                let card = self.card.as_mut().ok_or("Missing isolated checker report header.")?;
                self.declared_bytes = self.declared_bytes.saturating_add(text_bytes).saturating_add(owners.saturating_mul(size_of::<String>()));
                if self.remaining != (0, 0)
                    || self.declared_bytes > MAX_BYTES
                    || card.violations.len() >= card.total.min(super::MAX_LISTED)
                    || !card.counts.contains_key(&kind)
                {
                    return Err("Invalid isolated checker finding row.".into());
                }
                self.remaining = (text_bytes, owners);
                card.violations.push(Row { kind, at, message: String::with_capacity(text_bytes), items: Vec::with_capacity(owners) });
            }
            Frame::Text(text) => {
                self.remaining.0 = self.remaining.0.checked_sub(text.len()).ok_or("Excess isolated checker text.")?;
                self.row()?.message.push_str(&text);
            }
            Frame::Owners(owners) => {
                self.remaining.1 = self.remaining.1.checked_sub(owners.len()).ok_or("Excess isolated checker footprints.")?;
                self.row()?.items.extend(owners);
            }
            Frame::Header { .. } => return Err("Duplicate isolated checker header.".into()),
        }
        Ok(())
    }

    /// A field must follow its finding row.
    fn row(&mut self) -> Result<&mut Row, String> {
        self.card.as_mut().and_then(|card| card.violations.last_mut()).ok_or_else(|| "Missing isolated checker finding row.".into())
    }

    /// Consume only a complete report after the worker explicitly signals success.
    pub fn finish(&mut self) -> Result<Card, String> {
        let card = self.card.take().ok_or("Missing isolated checker report header.")?;
        if self.remaining != (0, 0) || card.violations.len() != card.total.min(super::MAX_LISTED) {
            return Err("Incomplete isolated checker report.".into());
        }
        Ok(card)
    }
}
