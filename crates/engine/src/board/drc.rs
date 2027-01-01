//! A bounded design rules check over one board snapshot.
//!
//! The check reads the board without editing it. It reports copper clearance between different
//! nets, conflicting intended nets within a copper island, minimum track width, via annular ring,
//! unrouted connections, the board outline (missing, copper outside it or inside a cut-out,
//! copper too close to its edge) and overlapping footprint courtyards, decided from their
//! actual supported shapes. Optional drill-spacing rules check hole to hole and hole to
//! copper when the effective rules set them. Rule values resolve saved board defaults and bounded request-local
//! overrides through the shared resolver. Results are deterministic, so the same board and rules
//! give the same report. Analytic zone fill shares connectivity and spacing checks.
//! Silkscreen clearance and solder-mask bridge checks use the plotted same-side solder-mask
//! openings, and the optional minimum solder mask sliver measures the strips of mask left between
//! those openings. Matching groups are checked as `pcb.matching_group_report` evaluates them,
//! against the same zone fill as the other checks.
use super::{
    clearance::{BoardGeometry, Object as Item},
    drawing::Drawing,
    footprint_rule_area::{CopperKeepouts, Restriction},
    geometry::{
        ArcEdge, Contour, arc_bounds, arc_horizontal_crossings, arcs_meet, arcs_meet_except, point_on_arc, point_on_segment, segment_meets_arc,
        segment_meets_arc_except,
    },
    pair_index::{Hit, Search},
    track::Land,
    update::TerminalKey,
    view::BoardView,
};
use crate::{CommandError, Session, schematic::Point};
use pcbcraft_geometry::planar::Regions;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Check the addressed board against explicit rules; returns a report and edits nothing.
pub const CHECK_DESIGN: &str = "pcb.check_design";
/// Copper-to-copper clearance between different nets used when none is given, 0.2 mm.
pub const DEFAULT_CLEARANCE_NM: i64 = 200_000;
/// Narrowest track allowed when no minimum is given, 0.15 mm.
pub const DEFAULT_MIN_TRACK_WIDTH_NM: i64 = 150_000;
/// Copper-to-board-edge clearance used when none is given, 0.3 mm.
pub const DEFAULT_EDGE_CLEARANCE_NM: i64 = 300_000;
/// Smallest via annular ring allowed when none is given, 0.1 mm.
pub const DEFAULT_MIN_ANNULAR_RING_NM: i64 = 100_000;
/// Most violations one report page lists, and the default page size; the counts and `total`
/// still cover every finding.
pub const MAX_LISTED: usize = 1000;
/// Most findings one check retains for listing, whatever the board's finding count or the
/// requested page: an offset page keeps `offset + limit`, a cursor page keeps `limit`.
pub const MAX_RETAINED: usize = 10 * MAX_LISTED;
/// Largest accepted page `offset`, so an offset page retains at most [`MAX_RETAINED`]
/// findings. Later findings are read with the `after` cursor. An offset at or past `total`
/// lists an empty page.
pub const MAX_PAGE_OFFSET: u64 = (MAX_RETAINED - MAX_LISTED) as u64;
/// Longest accepted `after` cursor text, bounding what one request can make the check compare.
pub const MAX_CURSOR_LEN: usize = 16 * 1024;

/// Which window of the canonical finding order (kind, position, items, discovery order) one
/// report lists: `limit` findings from canonical position `offset`, or the `limit` findings
/// after an earlier report's `next` cursor. The same board, rules, copper pour state and page
/// always list the same findings, so consecutive pages neither overlap nor skip. Removing or
/// refilling pours keeps the revision but can change the findings, so every report carries a
/// [`Fingerprint`] of its complete finding set; a page request that names the first page's
/// fingerprint learns through [`Report::stale`] whether its findings still partition the same set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// Findings skipped from the start of the canonical order; 0 when `after` is given.
    pub offset: usize,
    /// List only findings after this canonical key, retaining at most `limit` while checking.
    pub after: Option<Cursor>,
    /// Most findings listed, from 1 to [`MAX_LISTED`].
    pub limit: usize,
    /// The fingerprint of the report this page continues, when the caller names one.
    pub fingerprint: Option<Fingerprint>,
}

impl Default for Page {
    /// The first [`MAX_LISTED`] findings, the report's historical listing.
    fn default() -> Self {
        Self { offset: 0, after: None, limit: MAX_LISTED, fingerprint: None }
    }
}

/// An opaque position in the canonical finding order: the key of the last finding a page
/// listed. Pass the versioned, unpadded URL-safe base64 string back unchanged. Engines
/// using the earlier bare key cannot interpret per-kind ordinals or abbreviated item keys;
/// incompatible cursors are rejected in both directions. Restart without `after` in that case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor(Key);

impl Cursor {
    /// Bind a compact cursor to the full finding (including sorted items) without putting an
    /// unbounded item list on the wire.
    fn compact_tag(violation: &Violation) -> Vec<String> {
        let mut digest = Fingerprint::default();
        digest.add(violation);
        vec![digest.to_string()]
    }

    /// Whether `kind` stores a fixed-size digest tag in the cursor's `items` slot so large
    /// component item lists, or a matching group member's measured route objects, never exceed
    /// [`MAX_CURSOR_LEN`]. Each such kind's checker restores the full items before it streams
    /// findings of that kind; until then the page is marked stale.
    fn is_compact_kind(kind: Kind) -> bool {
        matches!(
            kind,
            Kind::SolderMaskBridge | Kind::JumperNets | Kind::MatchingGroupLength | Kind::MatchingGroupPairSkew | Kind::MatchingGroupUnchecked
        )
    }

    /// Whether an oversized ordinary key needs a first pass to recover its full item list.
    fn compact(&self) -> bool {
        matches!(self.0.3.as_slice(), [tag] if tag.starts_with("@finding:"))
    }

    /// Measure the same versioned payload that goes on the wire, including its envelope.
    fn payload(key: &Key) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&(Self::VERSION, key))
    }

    /// Version 2 uses per-kind ordinals and supports replay of oversized ordinary keys.
    const VERSION: u8 = 2;

    /// Keep component tags for bridge/jumper findings and abbreviate other keys only when
    /// the complete base64 cursor would exceed the wire limit.
    fn boundary(key: &Key, violation: &Violation) -> Self {
        let items = if Self::is_compact_kind(key.0) {
            Self::compact_tag(violation)
        } else if Self::payload(key).is_ok_and(|bytes| bytes.len() > MAX_CURSOR_LEN / 4 * 3) {
            vec![format!("@finding:{}", Self::compact_tag(violation)[0])]
        } else {
            key.3.clone()
        };
        Self((key.0, key.1, key.2, items, key.4))
    }

    /// Read a cursor as [`Self`] serializes it; text longer than [`MAX_CURSOR_LEN`], invalid
    /// base64, a bare legacy key, unknown versions and malformed keys return `None`.
    pub fn parse(text: &str) -> Option<Self> {
        use base64::Engine as _;
        if text.is_empty() || text.len() > MAX_CURSOR_LEN {
            return None;
        }
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text).ok()?;
        let (version, key): (u8, Key) = serde_json::from_slice(&bytes).ok()?;
        (version == Self::VERSION).then_some(Self(key))
    }
}

impl Serialize for Cursor {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use base64::Engine as _;
        let json = Self::payload(&self.0).map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(&base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json))
    }
}

/// An order-independent digest of every finding of one check, listed or not: the wrapping sum
/// of each finding's SHA-256 prefix. Two checks with the same findings have the same
/// fingerprint whatever page they list, and a changed, added or removed finding changes it
/// except with negligible probability. Serialized as 32 lowercase hex digits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fingerprint([u64; 2]);

impl Fingerprint {
    /// Add one finding's digest; the result does not depend on the order findings arrive in.
    fn add(&mut self, violation: &Violation) {
        use sha2::{Digest, Sha256};
        let mut bytes = Vec::new();
        if violation.serialize_fields(&mut serde_json::Serializer::new(&mut bytes), false).is_err() {
            bytes.clear();
        }
        let digest = Sha256::digest(bytes);
        for (lane, chunk) in self.0.iter_mut().zip(digest.as_chunks::<8>().0) {
            *lane = lane.wrapping_add(u64::from_be_bytes(*chunk));
        }
    }

    /// Combine two order-independent finding digests.
    fn merge(&mut self, other: Self) {
        for (lane, rhs) in self.0.iter_mut().zip(other.0) {
            *lane = lane.wrapping_add(rhs);
        }
    }

    /// Read 32 lowercase hex digits, as [`Self`] serializes; anything else is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return None;
        }
        Some(Self([u64::from_str_radix(&text[..16], 16).ok()?, u64::from_str_radix(&text[16..], 16).ok()?]))
    }
}

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:016x}{:016x}", self.0[0], self.0[1])
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl Page {
    /// Read the optional `offset` (0 to [`MAX_PAGE_OFFSET`], default 0), `after` (an earlier
    /// report's `next` cursor), `limit` (1 to [`MAX_LISTED`], default [`MAX_LISTED`]) and
    /// `fingerprint` (an earlier report's 32 hex digits) request fields. Null, negative,
    /// fractional, string or out-of-range numbers, a malformed cursor or fingerprint, and
    /// `offset` together with `after` are `invalid_params`; other fields are ignored here.
    pub fn from_params(params: &Value) -> Result<Self, CommandError> {
        let read = |name: &str, min: u64, max: u64| -> Result<Option<usize>, CommandError> {
            let Some(value) = params.get(name) else {
                return Ok(None);
            };
            value
                .as_u64()
                .filter(|n| (min..=max).contains(n))
                .and_then(|n| usize::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| CommandError::InvalidParams(format!("{name} must be an integer from {min} to {max}")))
        };
        let defaults = Self::default();
        let fingerprint = params
            .get("fingerprint")
            .map(|value| {
                value.as_str().and_then(Fingerprint::parse).ok_or_else(|| {
                    CommandError::InvalidParams("fingerprint must be the 32 lowercase hex digits of an earlier report's fingerprint".into())
                })
            })
            .transpose()?;
        let after = params
            .get("after")
            .map(|value| {
                value
                    .as_str()
                    .and_then(Cursor::parse)
                    .ok_or_else(|| CommandError::InvalidParams("invalid or incompatible after cursor; restart without after".into()))
            })
            .transpose()?;
        if after.is_some() && params.get("offset").is_some() {
            return Err(CommandError::InvalidParams("give either offset or after, not both".into()));
        }
        // An offset page retains its whole prefix, so later findings are read by cursor.
        let offset = read("offset", 0, MAX_PAGE_OFFSET).map_err(|_| {
            CommandError::InvalidParams(format!(
                "offset must be an integer from 0 to {MAX_PAGE_OFFSET}; read later findings with after set to the report's next cursor"
            ))
        })?;
        Ok(Self {
            offset: offset.unwrap_or(defaults.offset),
            after,
            limit: read("limit", 1, MAX_LISTED as u64)?.unwrap_or(defaults.limit),
            fingerprint,
        })
    }

    /// Findings retained while streaming: `limit` after a cursor, otherwise every canonical
    /// position before this page's end. Either way at most [`MAX_RETAINED`].
    fn retained(&self) -> usize {
        if self.after.is_some() { self.limit } else { self.offset.saturating_add(self.limit) }
    }
}

pub use super::relations::advisory::RelationAdvisory;
mod reporting;
pub(crate) use reporting::Origin;
#[cfg(test)]
mod finding_tests;
pub mod waivers;
pub use waivers::Measure;

#[cfg(test)]
std::thread_local! {
    static JUMPER_PAD_INDEX_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static OUTLINE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Return and reset this thread's count of [`BoardView::outline_edges`] builds.
#[cfg(test)]
pub(super) fn take_outline_builds() -> usize {
    OUTLINE_BUILDS.with(|count| count.replace(0))
}

/// The shared effective board defaults; hard limits and preferences have distinct fields.
pub use super::rules::Values as Rules;

/// What a violation is about. The serialized names are stable for MCP clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// An authored zone refers to a retired or unresolved persistent net.
    ZoneNetUnavailable,
    /// Minimum-area removal detached pads from a filled island.
    ZoneDisconnected,
    /// A thermal-relief pad reaches its zone's fill with fewer spokes than the required
    /// minimum. Its copper still joins the zone; the message gives both counts.
    ThermalSpokes,
    /// Current zone geometry could not be calculated or validated completely.
    ZoneFillUnavailable,
    /// Retained zone fill that fabrication export cannot write as Gerber regions.
    ZoneFabrication,
    /// Applicable hard requirements contradict, so the affected checking result is incomplete.
    NetClassConflict,
    /// Saved via intent no longer resolves to one active net on this board.
    ViaNetUnresolved,
    /// Assigned policy could not be captured, so checking cannot establish a complete result.
    UnsupportedNetClasses,
    /// Unsupported or invalid copper prevents complete checking.
    UnsupportedGeometry,
    /// One physical copper island joins copper with distinct intended nets, independently of
    /// the clearance rule, including when the required clearance is zero.
    Short,
    Clearance,
    TrackWidth,
    ViaDiameter,
    ViaDrill,
    /// Plated circular component pad drill outside the configured minimum/maximum range.
    PlatedDrill,
    /// Plated slot finished width outside the configured minimum/maximum range.
    PlatedSlotWidth,
    /// Non-plated circular mounting/tooling hole diameter outside the configured minimum/maximum range.
    NonPlatedDrill,
    /// Non-plated mechanical slot finished width outside the configured minimum/maximum range.
    NonPlatedSlotWidth,
    AnnularRing,
    /// Two drilled holes are closer than the optional hole-to-hole rule, or overlap.
    HoleToHole,
    /// A drilled hole is closer than the optional hole-to-copper rule to copper of another net.
    HoleToCopper,
    Unconnected,
    /// Unrouted connections could not be listed, most often because the board has no
    /// accepted connectivity yet; the message gives the reason.
    UnconnectedUnavailable,
    NoOutline,
    /// Two or more closed Board Outline drawings cross, touch or share an edge, so their
    /// nesting cannot be resolved; they are treated as a union while disjoint contours still
    /// nest by parity.
    AmbiguousOutline,
    OutsideBoard,
    EdgeClearance,
    CourtyardOverlap,
    /// Authored legend infringes a solder-mask opening on the same face.
    SilkscreenClearance,
    /// A mask opening could not be resolved or measured.
    SilkscreenUnavailable,
    /// One solder-mask opening, or merged openings on the same face, exposes copper of two or more
    /// different nets.
    SolderMaskBridge,
    /// Two plotted openings on one mask face leave a strip of mask narrower than the optional
    /// minimum solder mask sliver, without overlapping or touching.
    MaskSliver,
    /// The optional solder mask sliver rule could not resolve or measure an opening, so the
    /// check is incomplete.
    MaskSliverUnavailable,
    /// Two nets run side by side, closer than a saved limit's gap, for longer than it allows.
    ParallelRun,
    /// A saved parallel run limit names a net class that no longer exists, so it was not checked.
    ParallelRunUnavailable,
    /// A decoupling capacitor is farther from its supply pin than its tie or the project allows.
    DecouplingDistance,
    /// A decoupling tie names a part or pin that is gone, or no pads that share a net, or pads
    /// whose distance cannot be measured.
    DecouplingUnavailable,
    /// A matching group member's routed length is further from the group's target than its
    /// tolerance allows, as `pcb.matching_group_report` evaluates it.
    MatchingGroupLength,
    /// A differential pair member of a matching group has more skew between its sides than the
    /// group's `max_pair_skew_nm`.
    MatchingGroupPairSkew,
    /// A matching group member could not be measured, or the group has no settled target, so
    /// its lengths were not checked; the message gives the reason.
    MatchingGroupUnchecked,
    RuleArea,
    /// One internal wire-jumper group (or connected set of overlapping jumper groups) of a placed
    /// footprint has pads on distinct intended nets, so the part itself joins those nets.
    JumperNets,
    /// A hard minimum of the rules is looser than the fabrication profile given to the check, so
    /// the check used the profile's value. Reported once for the rule, never once per object; the
    /// message gives both values, and the report's `below_profile` lists them with their sources.
    RuleBelowProfile,
}

impl Kind {
    /// Every kind in report order.
    pub const ALL: [Self; 43] = [
        Self::ZoneNetUnavailable,
        Self::ZoneDisconnected,
        Self::ThermalSpokes,
        Self::ZoneFillUnavailable,
        Self::ZoneFabrication,
        Self::NetClassConflict,
        Self::ViaNetUnresolved,
        Self::UnsupportedNetClasses,
        Self::UnsupportedGeometry,
        Self::Short,
        Self::Clearance,
        Self::TrackWidth,
        Self::ViaDiameter,
        Self::ViaDrill,
        Self::PlatedDrill,
        Self::PlatedSlotWidth,
        Self::NonPlatedDrill,
        Self::NonPlatedSlotWidth,
        Self::AnnularRing,
        Self::HoleToHole,
        Self::HoleToCopper,
        Self::Unconnected,
        Self::UnconnectedUnavailable,
        Self::NoOutline,
        Self::AmbiguousOutline,
        Self::OutsideBoard,
        Self::EdgeClearance,
        Self::CourtyardOverlap,
        Self::SilkscreenClearance,
        Self::SilkscreenUnavailable,
        Self::SolderMaskBridge,
        Self::MaskSliver,
        Self::MaskSliverUnavailable,
        Self::ParallelRun,
        Self::ParallelRunUnavailable,
        Self::DecouplingDistance,
        Self::DecouplingUnavailable,
        Self::MatchingGroupLength,
        Self::MatchingGroupPairSkew,
        Self::MatchingGroupUnchecked,
        Self::RuleArea,
        Self::JumperNets,
        Self::RuleBelowProfile,
    ];
}

/// All selectable kinds in canonical order, including kinds absent from the current page.
pub const FINDING_KINDS: &[Kind] = &Kind::ALL;

/// Review severity does not change the board verdict: an incomplete check is not a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

impl Kind {
    /// Incomplete checks are warnings; other findings are errors. Both prevent a pass.
    pub fn severity(self) -> Severity {
        if self.is_incomplete() { Severity::Warning } else { Severity::Error }
    }
}

/// Exact alternatives within each dimension; all active dimensions must match.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Filter {
    pub severities: BTreeSet<Severity>,
    pub kinds: BTreeSet<Kind>,
    pub nets: BTreeSet<String>,
}

impl Filter {
    /// Empty lists leave that dimension unrestricted.
    pub fn active(&self) -> bool {
        !self.severities.is_empty() || !self.kinds.is_empty() || !self.nets.is_empty()
    }

    /// Omitted criteria select the legacy report. Supplying even one empty array opts into
    /// the review fields without restricting that dimension. Reject malformed lists up front.
    fn from_params(params: &Value) -> Result<Option<Self>, CommandError> {
        if ["kinds", "nets", "severities"].iter().all(|name| params.get(*name).is_none()) {
            return Ok(None);
        }
        let kinds = params.get("kinds").map(parse_kinds).transpose().map_err(|e| CommandError::InvalidParams(e.into()))?.unwrap_or_default();
        let nets = params.get("nets").map(parse_nets).transpose().map_err(|e| CommandError::InvalidParams(e.into()))?.unwrap_or_default();
        let severities =
            params.get("severities").map(parse_severities).transpose().map_err(|e| CommandError::InvalidParams(e.into()))?.unwrap_or_default();
        Ok(Some(Self { severities, kinds, nets }))
    }
}

/// Deduplicate severity names; reject anything but an array of `error` or `warning`.
pub(crate) fn parse_severities(value: &Value) -> Result<BTreeSet<Severity>, &'static str> {
    let error = "severities must be an array of error or warning";
    value
        .as_array()
        .ok_or(error)?
        .iter()
        .map(|v| match v.as_str() {
            Some("error") => Ok(Severity::Error),
            Some("warning") => Ok(Severity::Warning),
            _ => Err(error),
        })
        .collect()
}

/// Accept only arrays of known finding kind strings, returning distinct kinds.
pub(crate) fn parse_kinds(value: &Value) -> Result<BTreeSet<Kind>, &'static str> {
    let error = "kinds must be an array of finding kinds";
    value
        .as_array()
        .ok_or(error)?
        .iter()
        .map(|v| {
            if !v.is_string() {
                return Err(error);
            }
            serde_json::from_value(v.clone()).map_err(|_| error)
        })
        .collect()
}

/// Deduplicate exact names without trimming. Reject non-arrays, non-strings, blanks and controls.
pub(crate) fn parse_nets(value: &Value) -> Result<BTreeSet<String>, &'static str> {
    let error = "nets must be an array of nonblank names without controls";
    value
        .as_array()
        .ok_or(error)?
        .iter()
        .map(|v| v.as_str().filter(|name| !name.trim().is_empty() && !name.chars().any(char::is_control)).map(str::to_owned).ok_or(error))
        .collect()
}

/// Match Rust's Unicode White_Space and control sets explicitly: ECMA `\\s` differs from
/// `str::trim` for some scalars. Do not impose the authored label length on a
/// display name: qualification adds a hierarchy path and potentially a collision suffix.
pub(crate) fn net_schema() -> Value {
    json!({
        "type":"string", "minLength":1,
        "pattern":r"[^\u0009-\u000D\u0020\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]",
        "not":{"pattern":r"[\u0000-\u001F\u007F-\u009F]"}
    })
}

/// Intended membership named by a short, jumper-net or unconnected finding. `net` is snapshot-local
/// accepted or logical membership, extended by explicit via-only intent, never a persisted ID.
/// Names are display text only; component-terminal keys identify the involved logical objects
/// (an unrouted connection lists its two endpoint terminals, an assigned via island none).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortNet {
    /// Index in this checked snapshot's membership projection, never a saved net ID.
    pub net: usize,
    /// Display label for this membership; equal labels do not imply equal nets.
    pub name: String,
    /// Involved logical terminals, sorted and deduplicated by component identity and pin text.
    pub terminals: Vec<TerminalKey>,
    /// Jumper pad numbers on this net, including board-only pads without schematic terminals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pads: Vec<String>,
    /// Jumper waiver binding for the full network, not just the pins on this footprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<[u8; 32]>,
}

/// Unrounded clearance inputs for comparing findings across snapshots. Preserve the
/// exact floating-point gap while retaining `Eq` and the existing wire format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClearanceMeasurement {
    pub gap_nm_bits: u64,
    pub required_nm: i64,
}

/// One finding: what, where (a representative point in board nanometers) and which items.
/// Items are footprint IDs (`footprint-N`), pads (`footprint-N:pad`), mechanical
/// openings (`footprint-N:npth:index` and `footprint-N:np_slot:index`, 1-based in the pinned
/// definition), or track/via UUIDs.
/// A copper item or non-plated hole inside a board cut-out also lists the cut-out's Board
/// Outline drawing UUID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub(crate) origin: Origin,
    pub kind: Kind,
    pub message: String,
    pub at: Point,
    pub items: Vec<String>,
    pub(crate) clearance: Option<ClearanceMeasurement>,
    /// Conflicting memberships for short, jumper-net and solder-mask bridge findings, the one membership of an
    /// unconnected finding when it resolves, or the two nets of a parallel run; absent from other
    /// kinds. Copper item references above and logical terminals here belong to the checked board
    /// snapshot.
    pub nets: Vec<ShortNet>,
    /// The measured value and the limit it missed, for findings that have one.
    pub measure: Option<Measure>,
}

/// Whole-board outcome after waivers, before any review filters or paging.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Overall {
    pub counts: BTreeMap<Kind, usize>,
    pub total: usize,
    pub errors: usize,
    pub warnings: usize,
    pub passed: bool,
}

/// Review information is always available to the card. On the wire the two fields travel
/// together, and only when the caller used the filter API (including explicit empty lists).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Review {
    /// Criteria applied before counting, fingerprinting and paging.
    pub filter: Filter,
    /// The unfiltered, post-waiver outcome, even on an empty page.
    pub overall: Overall,
    #[serde(skip)]
    legacy: bool,
}

impl Review {
    /// Preserve the strict v1 shape for requests that predate the filter API.
    fn legacy(&self) -> bool {
        self.legacy
    }
}

/// The result of one check. `violations` lists one page of the canonical finding order;
/// `counts` and `total` cover every matching finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Filter and board-wide summary, flattened into the v2 report.
    #[serde(flatten, skip_serializing_if = "Review::legacy")]
    pub review: Review,
    #[serde(serialize_with = "super::rules::serialize_resolved")]
    pub rules: Rules,
    /// Drill-spacing minimums used by this check; omitted when neither is set.
    #[serde(skip_serializing_if = "super::rules::HoleSpacing::is_empty")]
    pub hole_spacing: super::rules::HoleSpacing,
    /// Solder-mask minimums used by this check; omitted when none is set.
    #[serde(skip_serializing_if = "super::rules::SolderMask::is_empty")]
    pub solder_mask: super::rules::SolderMask,
    /// Saved limits on how long nets may run side by side; omitted when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parallel_runs: Vec<super::rules::ParallelRun>,
    /// Per-property built-in, saved board-rule or request-local provenance.
    pub sources: BTreeMap<String, super::rules::Source>,
    /// Hard minimums the request's fabrication profile raised, each with the looser rule value,
    /// that value's source and the profile entry used instead; omitted when the profile raised
    /// none or no profile was given. Each one also has a `rule_below_profile` finding.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub below_profile: Vec<super::rules::BelowProfile>,
    /// Snapshot-local copper addresses refer to deduplicated class/origin/conflict reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_rules: Option<super::class_rules::Context>,
    /// At most `limit` findings starting at canonical position `offset`.
    pub violations: Vec<Violation>,
    /// Rows immediately before this page tied with its first canonical key, excluding ordinal.
    #[serde(skip)]
    leading_ties: usize,
    pub counts: BTreeMap<Kind, usize>,
    /// Every match, listed or not. Waived findings are not counted.
    pub total: usize,
    /// Findings the board's waivers cover, on every page.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waived: Vec<waivers::Waived>,
    /// Waivers that cover no finding of this check, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stale_waivers: Vec<waivers::StaleWaiver>,
    /// Canonical position of the first listed violation: the requested `offset`, or the number
    /// of findings at or before the requested `after` cursor.
    pub offset: usize,
    /// Most violations this page could list, as requested.
    pub limit: usize,
    /// Offset of the next page, or null when this page reaches the last finding. Offsets past
    /// [`MAX_PAGE_OFFSET`] are refused; `next` reads any page with bounded memory.
    pub next_offset: Option<usize>,
    /// Cursor naming this page's last listed finding, for the next request's `after`, or null
    /// when this page reaches the last finding.
    pub next: Option<Cursor>,
    /// Digest of every finding of this check; equal on every page of the same finding set.
    pub fingerprint: Fingerprint,
    /// Present when the request named a `fingerprint`: true when this check's findings differ
    /// from that report's (after removing or refilling pours, say), so this page does not
    /// continue it and the caller should read again from the first page. Also true, even
    /// without a requested fingerprint, when a compact bridge or jumper cursor cannot be
    /// recovered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale: Option<bool>,
    /// Read-only results from the same checked snapshot. Never included in native counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relations: Option<RelationAdvisory>,
}

impl Report {
    /// Position among findings with the same kind, marker and items, even across pages.
    /// Use only to break otherwise indistinguishable ties, never as an object identifier.
    pub fn tie_index(&self, local: usize) -> Option<usize> {
        let row = self.violations.get(local)?;
        let start = self.violations[..local].partition_point(|v| v.kind != row.kind || v.at != row.at || v.items != row.items);
        Some(if start == 0 { self.leading_ties + local } else { local - start })
    }

    /// Resolve a finding from this report to its parallel limit, independent of the saved
    /// rule order and the order of the two interchangeable class selectors.
    pub fn parallel_rule(&self, finding: &Violation) -> Option<super::rules::ParallelRun> {
        let Origin::Parallel(index) = finding.origin else { return None };
        let mut rule = *self.parallel_runs.get(index)?;
        rule.classes.sort_unstable();
        Some(rule)
    }
}

/// Canonical finding order: kind, position, items, then discovery order within that kind.
/// Interleaving different checks must not change the cursor for an otherwise identical page.
type Key = (Kind, i64, i64, Vec<String>, usize);

/// Tied rows are contiguous in canonical order; only their discovery ordinals differ.
fn tied(a: &Key, b: &Key) -> bool {
    a.0 == b.0 && a.1 == b.1 && a.2 == b.2 && a.3 == b.3
}

/// Count every finding while retaining at most [`Page::retained`] of them: the smallest keys,
/// or in cursor mode the smallest keys after the cursor. Each accumulator retains at most
/// [`MAX_RETAINED`] entries after insertion and trimming. Parallel phases run in sequence,
/// with at most one chunk per active worker plus the caller's accumulator: at most
/// `(16 + 1) * MAX_RETAINED` retained entries, plus one transient insertion per accumulator.
#[derive(Default)]
struct Findings {
    overall_counts: BTreeMap<Kind, usize>,
    filter: Option<Filter>,
    /// Shared read-only with worker buffers once [`Self::prepare`] has built it.
    net_items: Arc<BTreeSet<String>>,
    row: usize,
    membership: usize,
    listed: BTreeMap<Key, Violation>,
    counts: BTreeMap<Kind, usize>,
    ambiguous_outlines: std::collections::BTreeSet<Vec<String>>,
    total: usize,
    /// Findings at or before the page's `after` cursor; zero in offset mode.
    before: usize,
    /// Of those skipped rows, how many tie with the cursor before comparing ordinals.
    before_tied: usize,
    /// Fail closed until replay verifies a compact cursor's identity.
    stale_compact: bool,
    // An oversized boundary needs one lookup pass before ordinary ordered retention.
    // Never compare abbreviated IDs against the canonical item vectors.
    resolved: Option<Cursor>,
    fingerprint: Fingerprint,
    page: Page,
    waivers: waivers::Applied,
}

impl Findings {
    /// Index items from the captured copper membership and active zone UUIDs. Each budget unit
    /// processes one row or one additional membership of a multi-net copper item; ordered inserts
    /// avoid an all-items rehash in any batch. Dropping the owning job discards the partial index.
    fn prepare(&mut self, view: BoardView<'_>, geometry: &BoardGeometry, budget: usize) -> bool {
        let Some(filter) = &self.filter else { return true };
        let names = &filter.nets;
        if names.is_empty() {
            return true;
        }
        let zones = view.zones();
        let total = geometry.items.len() + zones.len();
        for _ in 0..budget {
            if self.row == total {
                break;
            }
            if let Some(item) = geometry.items.get(self.row) {
                let exact = self.membership == 0 && item.net.as_ref().is_some_and(|name| names.contains(name));
                let member = item.intended_nets.get(self.membership).and_then(|id| geometry.intent.names.get(id));
                if exact || member.is_some_and(|label| names.contains(label)) {
                    Arc::make_mut(&mut self.net_items).insert(item.name.clone());
                } else if self.membership + 1 < item.intended_nets.len() && !geometry.intent.names.is_empty() {
                    self.membership += 1;
                    continue;
                }
            } else {
                let zone = &zones[self.row - geometry.items.len()];
                if view.project().borrowed_electrical_connectivity().active_net_name(zone.net).is_some_and(|name| names.contains(name)) {
                    Arc::make_mut(&mut self.net_items).insert(zone.id.to_string());
                }
            }
            self.row += 1;
            self.membership = 0;
        }
        self.row == total
    }

    /// Collect findings for one page of the canonical order.
    fn new(page: Page) -> Self {
        let stale_compact = page.after.as_ref().is_some_and(|after| Cursor::is_compact_kind(after.0.0));
        Self { page, stale_compact, ..Self::default() }
    }

    /// During compact boundary lookup count matches but do not publish a partial page.
    fn resolving(&self) -> bool {
        self.page.after.as_ref().is_some_and(Cursor::compact)
    }

    /// Take the recovered full key for a second pass. A missing boundary stays stale.
    fn replay(&mut self) -> Option<Page> {
        let after = self.resolved.take()?;
        Some(Page { after: Some(after), ..self.page.clone() })
    }

    /// Collect findings for one page, setting aside those the board's waivers cover.
    fn with_waivers(page: Page, view: BoardView<'_>) -> Self {
        Self { waivers: waivers::Applied::new(view), ..Self::new(page) }
    }

    /// Retain bounded detail without losing totals; board-level outline findings are reported
    /// once. A finding at or before the page's cursor is counted but never retained.
    fn push(&mut self, violation: Violation) {
        if violation.kind == Kind::NoOutline && self.overall_counts.contains_key(&Kind::NoOutline) {
            return;
        }
        if violation.kind == Kind::AmbiguousOutline && !self.ambiguous_outlines.insert(violation.items.clone()) {
            return;
        }
        self.collect(violation, None, None);
    }

    /// Compact-cursor kinds (`SolderMaskBridge`, `JumperNets`) use a snapshot-local component
    /// ordinal so a compact cursor can recover the item tie-breaker before streaming findings
    /// of that kind. Findings covered by board waivers are set aside here for all kinds.
    fn push_ordered(&mut self, violation: Violation, ordinal: usize) {
        self.collect(violation, Some(ordinal), None);
    }

    /// Matching groups can supply net names independently of the finding's physical addresses.
    fn collect(&mut self, violation: Violation, ordinal: Option<usize>, groups: Option<&super::matching_groups::findings::Evaluation<'_>>) {
        let Some(violation) = self.waivers.take(violation) else { return };
        *self.overall_counts.entry(violation.kind).or_default() += 1;
        if let Some(filter) = &self.filter {
            if !filter.severities.is_empty() && !filter.severities.contains(&violation.kind.severity()) {
                return;
            }
            if !filter.kinds.is_empty() && !filter.kinds.contains(&violation.kind) {
                return;
            }
            if !filter.nets.is_empty()
                && !violation.items.iter().any(|id| self.net_items.contains(id))
                && !violation.nets.iter().any(|net| filter.nets.contains(&net.name))
                && !groups.is_some_and(|groups| groups.member_matches_net(&violation, &filter.nets))
            {
                return;
            }
        }
        // The synchronous and resumable checkers can emit different kinds in different
        // phases. Only earlier matches of this kind can break a tie in the canonical key.
        let ordinal = ordinal.unwrap_or_else(|| self.counts.get(&violation.kind).copied().unwrap_or_default());
        let key = (violation.kind, violation.at.x_nm, violation.at.y_nm, violation.items.clone(), ordinal);
        self.fingerprint.add(&violation);
        *self.counts.entry(violation.kind).or_default() += 1;
        self.total += 1;
        if self.resolving() {
            if self.page.after.as_ref().is_some_and(|after| after.0.4 == ordinal && *after == Cursor::boundary(&key, &violation)) {
                self.resolved = Some(Cursor(key));
            }
            return;
        }
        if let Some(after) = &self.page.after
            && key <= after.0
        {
            self.before += 1;
            self.before_tied += usize::from(tied(&key, &after.0));
            return;
        }
        let retained = self.page.retained();
        if self.listed.len() < retained || self.listed.last_key_value().is_some_and(|(last, _)| key < *last) {
            self.listed.insert(key, violation);
            if self.listed.len() > retained {
                self.listed.pop_last();
            }
        }
    }

    /// An empty buffer for one chunk of a parallel phase, applying this check's page and review
    /// filter. Waivers stay with the caller, so phases that a waiver could match run serially.
    fn worker(&self) -> Self {
        Self { filter: self.filter.clone(), net_items: Arc::clone(&self.net_items), ..Self::new(self.page.clone()) }
    }

    /// Merge a buffer from [`Self::worker`] into this one, preserving the board-wide outcome,
    /// exact matching totals, per-kind counts, fingerprint and the canonical retained page.
    ///
    /// Board-level outline findings (`NoOutline`, `AmbiguousOutline`) are emitted serially before
    /// parallel chunking, and cursor-mode pages stay serial, so worker buffers never carry them.
    fn merge(&mut self, other: Self) {
        debug_assert!(!other.overall_counts.contains_key(&Kind::NoOutline));
        debug_assert!(!other.overall_counts.contains_key(&Kind::AmbiguousOutline) && other.ambiguous_outlines.is_empty());
        debug_assert!(other.page.after.is_none() && other.before == 0 && !other.stale_compact);
        self.fingerprint.merge(other.fingerprint);
        let retained = self.page.retained();
        // Chunks arrive in discovery order, but their retained keys are already sorted
        // and may have gaps. Ordinals count earlier matches of the same kind, so rebase each
        // by this buffer's count of that kind before adding the worker's counts.
        for (mut key, violation) in other.listed {
            key.4 += self.counts.get(&key.0).copied().unwrap_or_default();
            if self.listed.len() < retained || self.listed.last_key_value().is_some_and(|(last, _)| key < *last) {
                self.listed.insert(key, violation);
                if self.listed.len() > retained {
                    self.listed.pop_last();
                }
            }
        }
        for (kind, count) in other.counts {
            *self.counts.entry(kind).or_default() += count;
        }
        for (kind, count) in other.overall_counts {
            *self.overall_counts.entry(kind).or_default() += count;
        }
        self.total += other.total;
    }

    /// Finish either checker with the advisory from its exact board snapshot. Both sections
    /// are bounded independently; the advisory cannot change native findings or authored state.
    /// The effective drill-spacing and solder-mask rules are reported beside the board defaults.
    /// The page lists at most `limit` retained findings, after skipping `offset` of them in
    /// offset mode, and names the next page's offset and cursor while findings remain. A page
    /// at or past the end lists nothing and has no next page. A page that names a fingerprint
    /// is marked stale when this check's fingerprint differs. Each minimum a fabrication profile
    /// raised adds one rule-level finding here, so either checker reports it exactly once.
    fn finish(mut self, view: BoardView<'_>, effective: super::rules::Effective, class_rules: Option<super::class_rules::Context>) -> Report {
        for below in &effective.below_profile {
            self.push(below_profile_finding(below));
        }
        let missing_boundary = self.resolving();
        let Page { offset, after, limit, fingerprint: requested } = self.page;
        let (offset, skip) = if after.is_some() { (self.before, 0) } else { (offset, offset) };
        let leading_ties = match (self.listed.keys().nth(skip), &after) {
            (Some(first), Some(cursor)) if tied(first, &cursor.0) => self.before_tied,
            (Some(first), None) => self.listed.keys().take(skip).filter(|key| tied(key, first)).count(),
            _ => 0,
        };
        let listed: Vec<_> = self.listed.into_iter().skip(skip).take(limit).collect();
        let end = offset.saturating_add(listed.len());
        let more = !missing_boundary && end < self.total;
        let next = listed.last().filter(|_| more).map(|(key, violation)| Cursor::boundary(key, violation));
        let total: usize = self.overall_counts.values().sum();
        let incomplete: Vec<Kind> = self.overall_counts.keys().copied().filter(|kind| kind.is_incomplete()).collect();
        let warnings: usize = self.overall_counts.iter().filter(|(kind, _)| kind.is_incomplete()).map(|(_, n)| n).sum();
        let (mut waived, stale_waivers) = self.waivers.finish(view, &incomplete);
        let mut violations: Vec<_> = listed.into_iter().map(|(_, violation)| violation).collect();
        for finding in violations.iter_mut().chain(waived.iter_mut().map(|entry| &mut entry.finding)) {
            finding.identify(effective.values);
        }
        Report {
            review: Review {
                legacy: self.filter.is_none(),
                filter: self.filter.unwrap_or_default(),
                overall: Overall { counts: self.overall_counts, total, errors: total - warnings, warnings, passed: total == 0 },
            },
            rules: effective.values,
            hole_spacing: effective.hole_spacing,
            solder_mask: effective.solder_mask,
            parallel_runs: effective.parallel_runs,
            sources: effective.sources,
            below_profile: effective.below_profile,
            class_rules,
            violations,
            leading_ties,
            counts: self.counts,
            total: self.total,
            waived,
            stale_waivers,
            offset,
            limit,
            next_offset: more.then_some(end),
            next,
            fingerprint: self.fingerprint,
            stale: if self.stale_compact || missing_boundary { Some(true) } else { requested.map(|requested| requested != self.fingerprint) },
            relations: RelationAdvisory::capture(view.project()),
        }
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub(super) struct ConnectivityCounts {
    pub airwires: usize,
    pub missing: usize,
}

/// Report every unrouted ratsnest edge, each with the accepted net it belongs to. A net's
/// display name is resolved once per check and reused for all its edges: an older baseline
/// without stored names falls back to a scan of the net's terminals, which must not repeat
/// for each of a large net's N-1 edges.
///
/// When the ratsnest could not be resolved on a board with footprints (no accepted
/// connectivity, say), report one `UnconnectedUnavailable` finding with the reason instead,
/// so a board whose connections were not checked never looks fully routed. A board without
/// footprints has nothing to connect.
fn push_unrouted(view: BoardView<'_>, ratsnest: Result<super::ratsnest::Ratsnest, String>, found: &mut Findings) {
    let lines = match ratsnest {
        Ok(ratsnest) => ratsnest.lines,
        Err(reason) => {
            if view.footprints().next().is_some() {
                found.push(Violation {
                    origin: Origin::Standard,
                    kind: Kind::UnconnectedUnavailable,
                    message: format!("Unrouted connections were not checked: {reason}"),
                    at: Point { x_nm: 0, y_nm: 0 },
                    items: Vec::new(),
                    clearance: None,
                    nets: Vec::new(),
                    measure: None,
                });
            }
            return;
        }
    };
    let baseline = view.project().board.baseline.as_deref();
    let mut names: BTreeMap<usize, Option<String>> = BTreeMap::new();
    for line in &lines {
        let name = names.entry(line.net).or_insert_with(|| baseline.and_then(|baseline| baseline.net_name(line.net))).clone();
        found.push(unrouted(name, line));
    }
}

/// Report one unrouted ratsnest edge with the accepted net it belongs to: the edge's net
/// index and the `name` already resolved for it. Both endpoint terminals are listed, sorted
/// and deduplicated. Without a name the message stays "Unrouted connection" and the name is
/// empty.
fn unrouted(name: Option<String>, line: &super::ratsnest::Airwire) -> Violation {
    let mut terminals: Vec<_> = [&line.from, &line.to]
        .into_iter()
        .map(|end| TerminalKey { component: end.terminal.component, terminal: end.terminal.terminal.clone() })
        .collect();
    terminals.sort();
    terminals.dedup();
    Violation {
        origin: Origin::Standard,
        kind: Kind::Unconnected,
        message: name.as_ref().map_or_else(|| "Unrouted connection".into(), |name| format!("Unrouted connection on net {name}")),
        at: midpoint(line.from.position, line.to.position),
        items: vec![
            format!("{}:{}", line.from.footprint, line.from.pad.number.as_str()),
            format!("{}:{}", line.to.footprint, line.to.pad.number.as_str()),
        ],
        clearance: None,
        nets: vec![ShortNet { net: line.net, name: name.unwrap_or_default(), terminals, pads: Vec::new(), network: None }],
        measure: None,
    }
}

/// Half-open ray casting for a closed outline. Straight-only contours keep the legacy fill
/// convention. For a contour with arcs, exact boundary points are outside the fill.
fn in_contour(point: Point, contour: &OutlineContour) -> bool {
    if point.x_nm < contour.bounds[0] || point.x_nm > contour.bounds[2] || point.y_nm < contour.bounds[1] || point.y_nm > contour.bounds[3] {
        return false;
    }
    let mut crossings = 0usize;
    for &edge in &contour.edges {
        let Some(hits) = contour_edge_crossings(point, edge, contour.curved) else {
            return false;
        };
        crossings += hits;
    }
    crossings % 2 == 1
}

/// The half-open horizontal ray test shared by eager and stepped straight-outline containment.
fn ray_crosses(point: Point, a: Point, b: Point) -> bool {
    let (x, y) = (point.x_nm as f64, point.y_nm as f64);
    let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
    (ay > y) != (by > y) && x < ax + (y - ay) * (bx - ax) / (by - ay)
}

/// Horizontal ray crossings of one contour edge to the right of `point`, or `None` when
/// `point` lies directly on a curved contour's boundary (excluded from the fill).
pub(super) fn contour_edge_crossings(point: Point, edge: ContourEdge, curved: bool) -> Option<usize> {
    match edge {
        ContourEdge::Line(a, b) => {
            if curved {
                if point_on_segment(point, a, b) {
                    return None;
                }
                // Use the exact sign of X_intersection - X_query, not a rounded
                // intersection coordinate. Keep the historical straight-only path below.
                let dx = i128::from(b.x_nm - a.x_nm);
                let dy = i128::from(b.y_nm - a.y_nm);
                let px = i128::from(point.x_nm - a.x_nm);
                let py = i128::from(point.y_nm - a.y_nm);
                Some(usize::from((a.y_nm > point.y_nm) != (b.y_nm > point.y_nm) && (dx * py - dy * px).signum() == dy.signum()))
            } else {
                Some(usize::from(ray_crosses(point, a, b)))
            }
        }
        ContourEdge::Arc(arc) => {
            if point_on_arc(point, arc) {
                return None;
            }
            Some(arc_horizontal_crossings(point, arc))
        }
    }
}

/// The midpoint of two points, as a violation marker.
fn midpoint(a: Point, b: Point) -> Point {
    Point { x_nm: a.x_nm / 2 + b.x_nm / 2, y_nm: a.y_nm / 2 + b.y_nm / 2 }
}

/// Mark a clearance finding in the gap itself, halfway between the nearest copper of the two
/// objects, or at the sweep midpoint for circular copper. Canonical name order breaks ties.
pub(super) fn clearance_marker(a: &Item, b: &Item) -> Point {
    let (first, second) = if a.name <= b.name { (a, b) } else { (b, a) };
    first.contour.gap_midpoint(&second.contour)
}

/// Keep the existing copper diagnostics and identify mechanical openings in both DRC paths.
fn clearance_message(a: &Item, b: &Item, distance: f64, clearance_nm: i64) -> String {
    if a.mechanical || b.mechanical {
        return if distance <= 0. {
            "Non-plated hole touches copper".into()
        } else {
            let (gap, rule) = crate::board::gap_text::gap_and_rule_mm(distance, clearance_nm as f64);
            format!("Non-plated hole to copper clearance {gap} is below the {rule} rule")
        };
    }
    let nets = match (&a.net, &b.net) {
        (Some(x), Some(y)) => format!(" between nets {x} and {y}"),
        _ => String::new(),
    };
    if distance <= 0. {
        format!("Copper touches{nets}")
    } else {
        let (gap, rule) = crate::board::gap_text::gap_and_rule_mm(distance, clearance_nm as f64);
        format!("Clearance {gap} is below the {rule} rule{nets}")
    }
}

/// Use the full check's item order for text and a canonical item key for the report.
fn clearance_finding(geometry: &BoardGeometry, decision: super::clearance::Decision) -> Option<Violation> {
    if !decision.reportable() {
        return None;
    }
    let first = decision.first?;
    let (a, b) = (&geometry.items[first], &geometry.items[decision.second]);
    let message = clearance_message(a, b, decision.gap_nm, decision.clearance_nm);
    let mut names = vec![a.name.clone(), b.name.clone()];
    names.sort();
    let clearance = Some(ClearanceMeasurement { gap_nm_bits: decision.gap_nm.to_bits(), required_nm: decision.clearance_nm });
    let pad_limit = !a.mechanical && !b.mechanical && decision.clearance_nm == a.local_clearance_nm.max(b.local_clearance_nm);
    Some(Violation {
        origin: Origin::pair(geometry.lands.get(first), geometry.lands.get(decision.second), pad_limit),
        kind: Kind::Clearance,
        message,
        at: clearance_marker(a, b),
        items: names,
        clearance,
        nets: Vec::new(),
        measure: Some(Measure::new(decision.gap_nm, decision.clearance_nm)),
    })
}

/// Format a length for messages in millimeters, independent of the viewer's display units.
fn mm(nm: f64) -> String {
    format!("{:.3} mm", nm / 1_000_000.)
}

/// The one board-level finding for a rule minimum looser than the profile, for example "Board
/// rule 0.080 mm for copper clearance is below the profile minimum 0.090 mm
/// (copper.min_copper_spacing_nm)". It names no object and has no place on the board.
fn below_profile_finding(below: &super::rules::BelowProfile) -> Violation {
    use super::rules::Source;
    let rule = match below.rule_source {
        Source::Builtin => "Built-in rule",
        Source::Board { .. } => "Board rule",
        Source::Request => "Requested rule",
        Source::FabricationProfile { .. } => "Profile rule",
    };
    let entry = serde_json::to_value(below.entry).ok().and_then(|entry| entry.as_str().map(str::to_owned)).unwrap_or_default();
    Violation {
        origin: Origin::Standard,
        kind: Kind::RuleBelowProfile,
        message: format!(
            "{rule} {} for {} is below the profile minimum {} ({entry})",
            mm(below.rule_nm as f64),
            below.entry.label().to_lowercase(),
            mm(below.profile_nm as f64)
        ),
        at: Point { x_nm: 0, y_nm: 0 },
        items: Vec::new(),
        clearance: None,
        nets: Vec::new(),
        measure: None,
    }
}

/// Capture exact per-object authority once for either checker. Unavailable policy becomes an
/// explicit incomplete finding; only contradictions in dimensions the checker uses block it.
fn capture_class_rules(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    effective: &super::rules::Effective,
    found: &mut Findings,
) -> Option<super::class_rules::Context> {
    let captured =
        super::class_rules::NetRules::new(view, effective.clone()).and_then(|rules| rules.map(|rules| rules.capture(view, geometry)).transpose());
    let context = match captured {
        Ok(Some(context)) if !context.policies.is_empty() => context,
        Ok(_) => return None,
        Err(error) => {
            found.push(Violation {
                origin: Origin::Standard,
                kind: Kind::UnsupportedNetClasses,
                message: error.to_string(),
                at: Point { x_nm: 0, y_nm: 0 },
                items: Vec::new(),
                clearance: None,
                nets: Vec::new(),
                measure: None,
            });
            return None;
        }
    };
    if context
        .policies
        .iter()
        .all(|policy| policy.resolution.conflicts.iter().all(|conflict| conflict.properties.iter().any(|property| property.is_preference())))
    {
        return Some(context);
    }
    use crate::net_classes::Property::*;
    let tracks: std::collections::BTreeSet<_> =
        view.tracks().iter().map(|track| track.id).chain(view.arc_tracks().iter().map(|arc| arc.id)).map(|id| id.to_string()).collect();
    let vias: std::collections::BTreeSet<_> = view.vias().iter().map(|via| via.id.to_string()).collect();
    let mut plated_drill_pads = std::collections::BTreeSet::new();
    let mut plated_slot_pads = std::collections::BTreeSet::new();
    for footprint in &view.project().board.footprints {
        let Some(definition) = view.project().board.definition_for(footprint) else { continue };
        for (pad, _, physical) in footprint.projected_pads(Some(definition)) {
            let Some(physical) = physical else { continue };
            if physical.drill_nm.is_some() {
                plated_drill_pads.insert(format!("footprint-{}:{}", footprint.id, pad.as_str()));
            } else if physical.plated_slot.is_some() {
                plated_slot_pads.insert(format!("footprint-{}:{}", footprint.id, pad.as_str()));
            }
        }
    }
    let mut conflicts = BTreeMap::<(usize, String), Vec<String>>::new();
    for (name, &index) in &context.objects {
        let mut needed = vec![ClearanceNm, EdgeClearanceNm];
        if tracks.contains(name) {
            needed.push(MinTrackWidthNm);
        }
        if vias.contains(name) {
            needed.extend([MinViaDiameterNm, MaxViaDiameterNm, MinViaDrillNm, MaxViaDrillNm, MinAnnularRingNm]);
        }
        if plated_drill_pads.contains(name) {
            needed.extend([MinPlatedDrillNm, MaxPlatedDrillNm]);
        }
        if plated_slot_pads.contains(name) {
            needed.extend([MinPlatedSlotWidthNm, MaxPlatedSlotWidthNm]);
        }
        if let Err(error) = context.policies[index].require(&needed) {
            conflicts.entry((index, error.to_string())).or_default().push(name.clone());
        }
    }
    for ((_, message), items) in conflicts {
        let at = geometry.items.iter().find(|item| items.contains(&item.name)).map_or(Point { x_nm: 0, y_nm: 0 }, |item| item.at);
        found.push(Violation {
            origin: Origin::Standard,
            kind: Kind::NetClassConflict,
            message,
            at,
            items,
            clearance: None,
            nets: Vec::new(),
            measure: None,
        });
    }
    Some(context)
}

impl BoardView<'_> {
    /// Validate strictly closed stock for synchronous opt-in operations (whole-board and
    /// outline-tied plane generation). Bounds the resolver's pairwise work before admitting input,
    /// including footprint paths.
    fn validated_closed_outline(self) -> Result<Outline, String> {
        const MAX_PATHS: usize = 128;
        const MAX_VERTICES: usize = 4096;
        const MAX_CONTOURS: usize = 64;
        let limit = || "The Board Outline exceeds the full-board zone review limit. Draw an ordinary zone instead.".to_owned();
        let outline = self.authored_outline();
        let mut vertices = outline.iter().map(|drawing| drawing.points.len()).sum::<usize>();
        if outline.len() > MAX_PATHS || vertices > MAX_VERTICES {
            return Err(limit());
        }
        let mut owned = Vec::new();
        for drawing in self.footprint_outline() {
            vertices += drawing.points.len();
            if outline.len() + owned.len() >= MAX_PATHS || vertices > MAX_VERTICES {
                return Err(limit());
            }
            owned.push(drawing);
        }
        let outline = self.outline_edges();
        if let Some((_, _, error)) = &outline.cutout_error {
            return Err(format!("Invalid Board Outline: {error}"));
        }
        // Footprint-owned exteriors import as pairs of open paths that resolution joins, so
        // count resolved contours rather than input drawings: a board of many disjoint
        // exteriors stays admissible while the resolved contour budget still bounds the
        // contour-pair and material work below.
        if outline.polygons.len() > MAX_CONTOURS {
            return Err(limit());
        }
        if outline.edges.iter().any(|edge| !edge.closed) {
            return Err("The Board Outline has open paths. Close or remove them before generating a full-board zone.".into());
        }
        if !outline.ambiguous.is_empty() {
            return Err("The Board Outline has touching or crossing contours. Separate them before generating a full-board zone.".into());
        }
        // A single self-crossing contour keeps a nonzero signed area, so the pairwise ambiguity
        // check cannot catch it and the single-region union path accepts it. The substrate
        // contour validator still rejects bowties and doubled-back edges while accepting
        // simple, nested and disjoint stock contours; curved contours take the planar
        // material path above, which reports its own refusals.
        if outline.polygons.iter().all(|contour| !contour.curved) {
            let paths: Vec<_> = outline
                .polygons
                .iter()
                .map(|polygon| pcbcraft_geometry::substrate::OutlinePath {
                    points: polygon
                        .edges
                        .iter()
                        .map(|edge| pcbcraft_geometry::substrate::BoardPoint([edge.start().x_nm, edge.start().y_nm]))
                        .collect(),
                    closed: true,
                })
                .collect();
            pcbcraft_geometry::substrate::outline_contours(&paths).map_err(|error| format!("Invalid Board Outline: {error}"))?;
        }
        let (stock, _) = outline.closed_material().map_err(|error| format!("Invalid Board Outline: {error}"))?;
        if stock.is_empty() {
            return Err("Draw a closed Board Outline before generating a full-board zone.".into());
        }
        Ok(outline)
    }

    /// Resolve strictly closed stock for a synchronous opt-in operation. Unlike ordinary fill
    /// and design checks, this operation cannot infer intent from open or meeting boundaries.
    /// Bound the resolver's pairwise work before admitting input, including footprint paths.
    pub(super) fn closed_stock_bounds(self) -> Result<[i64; 4], String> {
        let outline = self.validated_closed_outline()?;
        // Voids are enclosed and cannot widen their aggregate envelope. Each contour carries
        // its exact integer extrema; keep those rather than rounding the kernel's millimetres
        // back to nanometres, which could expand a coordinate past the native limit.
        outline
            .polygons
            .iter()
            .map(|polygon| polygon.bounds)
            .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
            .ok_or_else(|| "The Board Outline has no closed contours.".into())
    }

    /// Resolve the sole straight closed exterior contour of the board stock, ignoring enclosed
    /// cutouts (which normal fill clips). Refuses open, curved, self-crossing or multi-exterior
    /// outlines. Any circular-arc edge, on the exterior or on a cut-out, is refused up front:
    /// the contour resolver below works on vertices only and would flatten an arc to its chord.
    pub(super) fn closed_stock_exterior(self) -> Result<Vec<Point>, String> {
        const CURVED: &str = "An outline-tied or pulled-back plane needs a Board Outline of straight edges; curved Board Outline edges, including circular cut-outs, are not supported. Replace the arcs with straight segments, break the outline tie, or draw an ordinary zone.";
        // Footprint-owned outline paths carry no arcs, so the authored drawings decide this.
        if self.authored_outline().iter().any(|drawing| !drawing.arcs.is_empty()) {
            return Err(CURVED.into());
        }
        let outline = self.validated_closed_outline()?;
        if outline.polygons.iter().any(|polygon| polygon.curved) {
            return Err(CURVED.into());
        }
        let paths: Vec<_> = outline
            .polygons
            .iter()
            .map(|polygon| pcbcraft_geometry::substrate::OutlinePath {
                points: polygon.edges.iter().map(|edge| pcbcraft_geometry::substrate::BoardPoint([edge.start().x_nm, edge.start().y_nm])).collect(),
                closed: true,
            })
            .collect();
        let exteriors = pcbcraft_geometry::substrate::outline_exteriors(&paths).map_err(|error| format!("Invalid Board Outline: {error}"))?;
        match exteriors.as_slice() {
            [] => Err("Draw a closed Board Outline before generating a full-board zone.".into()),
            [sole] => Ok(sole.iter().map(|&pcbcraft_geometry::substrate::BoardPoint([x_nm, y_nm])| Point { x_nm, y_nm }).collect()),
            _ => Err(
                "The Board Outline has multiple separate exteriors. An outline-tied or pulled-back plane requires a single closed exterior contour."
                    .into(),
            ),
        }
    }

    /// Native and isolated browser zone diagnostics share the same stable finding mapping.
    fn add_zone_problems(problems: Vec<super::fill::Problem>, found: &mut Findings) {
        use super::fill::ProblemKind;
        for problem in problems {
            let kind = match problem.kind {
                ProblemKind::NetUnavailable => Kind::ZoneNetUnavailable,
                ProblemKind::RemovedIslandPads => Kind::ZoneDisconnected,
                ProblemKind::ThermalSpokes => Kind::ThermalSpokes,
                ProblemKind::Unavailable => Kind::ZoneFillUnavailable,
                ProblemKind::Clearance => Kind::Clearance,
                ProblemKind::BoardEdge => Kind::EdgeClearance,
                ProblemKind::Fabrication => Kind::ZoneFabrication,
            };
            let mut items = vec![problem.zone.to_string()];
            items.extend(problem.items);
            found.push(Violation {
                origin: Origin::Standard,
                kind,
                message: problem.message,
                at: problem.at,
                items,
                clearance: None,
                nets: Vec::new(),
                measure: problem.measure,
            });
        }
    }

    /// Check this board against `rules`, counting every finding and listing the first
    /// [`MAX_LISTED`] in canonical order (kind, position, items).
    /// The board's saved hole-spacing, solder-mask and parallel-run rules, if any, still apply.
    pub fn check_design(self, rules: Rules) -> Report {
        self.check_design_with_workers(rules, super::parallel::default_worker_count())
    }

    /// Check this board against `rules` using at most `workers` native threads (`0` requests available
    /// cores, capped at 16; WebAssembly runs single-threaded). Results are deterministic
    /// and identical across worker counts.
    pub fn check_design_with_workers(self, rules: Rules, workers: usize) -> Report {
        let mut effective = self.effective_rules();
        let supplied = json!(rules);
        let base = json!(effective.values);
        for name in super::rules::LIMIT_FIELDS.iter().chain(super::rules::PREFERENCE_FIELDS) {
            if supplied[*name] != base[*name] {
                effective.sources.insert((*name).into(), super::rules::Source::Request);
            }
        }
        effective.values = rules;
        self.check_filtered(effective, Page::default(), None, workers).0
    }

    /// Clearance findings of routed copper, pads and openings that involve an object for which
    /// `edited` holds, under the board's own rules and net classes. Returns how many there are and
    /// the first `limit` of them, ordered by items, place and message; no more are kept in memory.
    /// Zone fills and the other design rules are not checked. Objects listed in `names` go by the name given
    /// there, in `edited` and in the findings. Names also decide the order of the two nets in the
    /// text and which of two equally near places is marked, so findings do not depend on IDs that
    /// are renamed.
    pub(crate) fn clearance_findings(
        self,
        names: &BTreeMap<String, String>,
        edited: impl Fn(&str) -> bool,
        limit: usize,
    ) -> Result<(usize, Vec<Violation>), String> {
        self.require_post_machining_support()?;
        self.require_pad_group_drc_support()?;
        self.require_no_teardrops()?;
        let mut geometry = BoardGeometry::try_with_arcs(self)?;
        for item in &mut geometry.items {
            if let Some(name) = names.get(&item.name) {
                item.name.clone_from(name);
            }
        }
        let effective = self.effective_rules();
        let class_rules = capture_class_rules(self, &geometry, &effective, &mut Findings::default());
        let findings = geometry
            .clearance_pairs(effective.values.clearance_nm, class_rules.as_ref())
            .filter(|decision| [decision.first, Some(decision.second)].into_iter().flatten().any(|index| edited(&geometry.items[index].name)))
            .filter_map(|mut decision| {
                if let Some(first) = decision.first.filter(|&first| geometry.items[first].name > geometry.items[decision.second].name) {
                    (decision.first, decision.second) = (Some(decision.second), first);
                }
                clearance_finding(&geometry, decision)
            });
        let (mut total, mut first) = (0, BTreeMap::new());
        for finding in findings {
            let key = (finding.items.clone(), finding.at.x_nm, finding.at.y_nm, finding.message.clone(), total);
            total += 1;
            if first.len() < limit || first.last_key_value().is_some_and(|(last, _)| key < *last) {
                first.insert(key, finding);
                if first.len() > limit {
                    first.pop_last();
                }
            }
        }
        Ok((total, first.into_values().collect()))
    }

    /// Report an unavailable check without publishing partial findings; its single geometry
    /// finding is listed only when `page` covers canonical position 0. Rules looser than a given
    /// fabrication profile are still reported, after it in canonical order.
    fn unsupported_geometry(self, effective: &super::rules::Effective, page: Page, filter: Option<Filter>, message: String) -> Report {
        let mut found = Findings { filter, ..Findings::with_waivers(page, self) };
        found.push(Violation {
            origin: Origin::Standard,
            kind: Kind::UnsupportedGeometry,
            message,
            at: Point { x_nm: 0, y_nm: 0 },
            items: self
                .arc_tracks()
                .iter()
                .map(|arc| arc.id.to_string())
                .chain(self.teardrops().iter().map(|record| record.id.to_string()))
                .collect(),
            clearance: None,
            nets: Vec::new(),
            measure: None,
        });
        found.finish(self, effective.clone(), None)
    }

    /// Stream the board's matching group findings into `found`, measured against the checker's
    /// zone `fill` (`None`: no completed fill, so zones take part by their authored outlines).
    /// See [`Self::push_matching_group_findings`].
    fn check_matching_groups(self, fill: Option<std::sync::Arc<super::fill::Fill>>, workers: usize, found: &mut Findings) {
        if let Some(evaluation) = self.matching_group_evaluation_with_workers(fill, workers) {
            Self::push_matching_group_findings(&evaluation, found);
        }
    }

    /// Stream the findings of an `evaluation` of this board's matching groups into `found`.
    /// A page continuing after a matching group finding names it by a compact cursor; before
    /// any finding is pushed, the full item tie-breaker is restored from the finding whose
    /// kind, position and digest match, which also clears the page's stale mark. When no
    /// finding matches, the findings changed and the page stays stale.
    fn push_matching_group_findings(evaluation: &super::matching_groups::findings::Evaluation<'_>, found: &mut Findings) {
        let matching = |kind: Kind| matches!(kind, Kind::MatchingGroupLength | Kind::MatchingGroupPairSkew | Kind::MatchingGroupUnchecked);
        if found.stale_compact && found.page.after.as_ref().is_some_and(|after| matching(after.0.0)) {
            evaluation.for_each_finding(&mut |violation: Violation| {
                if found.stale_compact
                    && let Some(after) = &mut found.page.after
                    && (after.0.0, after.0.1, after.0.2) == (violation.kind, violation.at.x_nm, violation.at.y_nm)
                    && after.0.3 == Cursor::compact_tag(&violation)
                {
                    after.0.3 = violation.items;
                    found.stale_compact = false;
                }
            });
        }
        evaluation.for_each_finding(&mut |violation| found.collect(violation, None, Some(evaluation)));
    }

    /// Sync and incremental checks retain identical request provenance and object policy.
    /// Every finding is computed and counted; only `page` of the canonical order is listed.
    #[cfg(test)]
    pub(super) fn check_design_resolved(self, effective: super::rules::Effective, page: Page) -> Report {
        self.check_design_with_connectivity(effective, page).0
    }

    /// Return the actual edge and missing-terminal counts from the same ratsnest used by DRC.
    pub(super) fn check_design_with_connectivity(self, effective: super::rules::Effective, page: Page) -> (Report, Option<ConnectivityCounts>) {
        self.check_filtered(effective, page, None, super::parallel::default_worker_count())
    }

    /// Run all synchronous design checks and return the paginated report alongside connectivity
    /// counts from the same ratsnest. Optional review criteria apply before paging without
    /// changing the board outcome or ratsnest counts. A recovered oversized cursor boundary is
    /// replayed once.
    ///
    /// Parallel geometry preparation, zone fill, clearance, ratsnest, outline, courtyard, and
    /// matching-group phases use at most `workers` native threads (`0` requests available cores,
    /// capped at 16); `workers == 1`, small workloads, cursor-paginated or waiver-matched DRC
    /// phases, and WebAssembly run sequentially on the calling thread.
    ///
    /// If post-machining, pad-group geometry, teardrop, or arc/copper preparation fails, returns
    /// early via `unsupported_geometry` with a single `UnsupportedGeometry` finding (no partial
    /// findings) and `None` for connectivity counts. Connectivity counts are also `None` when the
    /// ratsnest cannot be built (for example, missing accepted connectivity or unresolved pad
    /// material), in which case `UnconnectedUnavailable` is recorded for boards with footprints
    /// without aborting the remaining checks.
    fn check_filtered(
        self,
        effective: super::rules::Effective,
        page: Page,
        filter: Option<Filter>,
        workers: usize,
    ) -> (Report, Option<ConnectivityCounts>) {
        let rules = effective.values;
        let mut found = Findings { filter, ..Findings::with_waivers(page.clone(), self) };
        let (geometry, copper) = match self
            .require_post_machining_support()
            .and_then(|()| self.require_pad_group_geometry_support())
            .and_then(|()| self.require_no_teardrops())
            .and_then(|()| BoardGeometry::try_with_arcs_and_copper_with_workers(self, workers))
        {
            Ok(geometry) => geometry,
            Err(message) => return (self.unsupported_geometry(&effective, page, found.filter, message), None),
        };
        found.prepare(self, &geometry, usize::MAX);
        let class_rules = capture_class_rules(self, &geometry, &effective, &mut found);
        let holes = holes::board_holes(self);
        let items = &geometry.items;
        let (fill, problems) = super::fill::diagnostics_with_fill_with_workers(self, &geometry, rules, workers);
        Self::add_zone_problems(problems, &mut found);
        self.check_dimensions(rules, class_rules.as_ref(), &mut found);
        self.check_plated_rings(&geometry.lands, rules, class_rules.as_ref(), &mut found);

        let members = fill.as_ref().map_or(&geometry.members, |fill| &fill.members);
        self.check_shorts(&geometry.lands, members, items, &mut found);

        // Physical island short diagnostics remain independent of the strict clearance rule.
        check_clearance_with_workers(&geometry, rules.clearance_nm, class_rules.as_ref(), workers, &mut found);

        // Reuse the connectivity this check already resolved instead of rebuilding it. As in
        // `ratsnest()`, a captured fill supplies its copper, and otherwise unresolved pad
        // material leaves the ratsnest unavailable without failing the rest of the check.
        let ratsnest = if self.tracks().is_empty() && self.vias().is_empty() && self.arc_tracks().is_empty() && self.zones().is_empty() {
            self.ratsnest_with_workers(workers)
        } else if let Some(fill) = &fill {
            self.ratsnest_with_copper_and_workers(&fill.copper, workers)
        } else {
            geometry.lands.iter().try_for_each(Land::validate_material).and_then(|()| self.ratsnest_with_copper_and_workers(&copper, workers))
        };
        let connectivity = ratsnest.as_ref().ok().map(|result| ConnectivityCounts { airwires: result.lines.len(), missing: result.missing.len() });
        push_unrouted(self, ratsnest, &mut found);

        let keepouts = CopperKeepouts::new(self);
        match &keepouts {
            Ok(keepouts) => Self::check_copper_keepouts(keepouts, &geometry, 0..items.len(), &mut found),
            Err(message) => Self::rule_area_error(message.clone(), &mut found),
        }
        Self::check_outline_with_workers(&self.outline_edges(), &geometry, rules, class_rules.as_ref(), workers, &mut found);
        self.check_courtyards_with_workers(keepouts.as_ref().ok(), workers, &mut found);
        let mut silk = silkscreen::Capture::new(self);
        for footprint in self.footprints() {
            silk.footprint(self, &footprint);
        }
        let mut silk = silk.finish(self, self.silkscreen().pad_clearance_nm, &mut found);
        while !silk.step(4096, &mut found) {}
        let mut mask_bridge = mask_bridge::Check::new(self, silk.into_openings(), &geometry, fill.as_deref(), &mut found);
        while !mask_bridge.step(self, &geometry, fill.as_deref(), 4096, &mut found) {}
        let mut slivers = mask::SliverCheck::new(mask_bridge.into_openings(), &effective.solder_mask);
        while !slivers.step(4096, &mut found) {}
        let mut drills = holes::HoleCheck::new(self, &geometry, holes, &effective.hole_spacing);
        while !drills.step(&geometry, 4096, &mut found) {}
        let mut parallel = parallel::ParallelCheck::new(self, &geometry, class_rules.as_ref(), &effective.parallel_runs);
        while !parallel.step(self, &geometry, 4096, &mut found) {}
        self.decoupling_violations().into_iter().for_each(|finding| found.push(finding));
        self.check_matching_groups(fill, workers, &mut found);

        if let Some(page) = found.replay() {
            return self.check_filtered(effective, page, found.filter, workers);
        }
        (found.finish(self, effective, class_rules), connectivity)
    }

    /// Report each copper item in a footprint rule area that forbids its kind, unless the item is
    /// on exactly one net and the area lets that net through.
    fn check_copper_keepouts(keepouts: &CopperKeepouts, geometry: &BoardGeometry, range: std::ops::Range<usize>, found: &mut Findings) {
        for index in range {
            let item = &geometry.items[index];
            let Some(restriction) = Restriction::for_copper(item.kind) else { continue };
            for hit in keepouts.matches(&item.contour, &item.layers, restriction, &item.intended_nets, None) {
                match hit {
                    Ok(hit) => found.push(Violation {
                        origin: Origin::land(geometry.lands.get(index)),
                        kind: Kind::RuleArea,
                        message: format!("Restricted copper overlaps {}.", hit.text()),
                        at: item.at,
                        items: vec![hit.owner.into(), item.name.clone()],
                        clearance: None,
                        nets: Vec::new(),
                        measure: None,
                    }),
                    Err(message) => Self::rule_area_error(message, found),
                }
            }
        }
    }

    fn rule_area_error(message: String, found: &mut Findings) {
        found.push(Violation {
            origin: Origin::Standard,
            kind: Kind::UnsupportedGeometry,
            message,
            at: Point { x_nm: 0, y_nm: 0 },
            items: Vec::new(),
            clearance: None,
            nets: Vec::new(),
            measure: None,
        });
    }

    /// Check authored track/via dimensions without preparing connectivity or changing state.
    /// A hatched zone whose lines are narrower than the board's minimum track width, which
    /// import or a later rule change can leave, is reported as a track width finding on the zone.
    fn check_dimensions(self, rules: Rules, context: Option<&super::class_rules::Context>, found: &mut Findings) {
        let tracks = self.tracks().iter().map(|track| (track.id, track.width_nm, midpoint(track.start, track.end)));
        let arcs = self.arc_tracks().iter().map(|arc| (arc.id, arc.width_nm, arc.start));
        for (id, width, at) in tracks.chain(arcs) {
            let rules = context.map_or(rules, |context| context.limits_for(&id.to_string(), rules));
            if width < rules.min_track_width_nm {
                found.push(Violation {
                    origin: Origin::Standard,
                    kind: Kind::TrackWidth,
                    message: format!("Track is {} wide, below the {} minimum", mm(width as f64), mm(rules.min_track_width_nm as f64)),
                    at,
                    items: vec![id.to_string()],
                    clearance: None,
                    nets: Vec::new(),
                    measure: Some(Measure::new(width as f64, rules.min_track_width_nm)),
                });
            }
        }
        for zone in self.zones() {
            let Some(hatch) = zone.options.hatch.filter(|hatch| hatch.line_width_nm < rules.min_track_width_nm) else { continue };
            found.push(Violation {
                origin: Origin::Standard,
                kind: Kind::TrackWidth,
                message: format!(
                    "Hatch lines are {} wide, below the {} minimum",
                    mm(hatch.line_width_nm as f64),
                    mm(rules.min_track_width_nm as f64)
                ),
                at: zone.points.first().copied().unwrap_or(Point { x_nm: 0, y_nm: 0 }),
                items: vec![zone.id.to_string()],
                clearance: None,
                nets: Vec::new(),
                measure: Some(Measure::new(hatch.line_width_nm as f64, rules.min_track_width_nm)),
            });
        }
        for via in self.vias() {
            let rules = context.map_or(rules, |context| context.limits_for(&via.id.to_string(), rules));
            for (kind, value, min, max, name) in [
                (Kind::ViaDiameter, via.diameter_nm, rules.min_via_diameter_nm, rules.max_via_diameter_nm, "Via diameter"),
                (Kind::ViaDrill, via.drill_nm, rules.min_via_drill_nm, rules.max_via_drill_nm, "Via drill"),
            ] {
                if !(min..=max).contains(&value) {
                    found.push(Violation {
                        origin: Origin::Standard,
                        kind,
                        message: format!("{name} is {}, outside {} to {}", mm(value as f64), mm(min as f64), mm(max as f64)),
                        at: via.at,
                        items: vec![via.id.to_string()],
                        clearance: None,
                        nets: Vec::new(),
                        measure: Some(Measure::new(value as f64, if value < min { min } else { max })),
                    });
                }
            }
            let ring = (via.diameter_nm - via.drill_nm) / 2;
            if ring < rules.min_annular_ring_nm {
                found.push(Violation {
                    origin: Origin::Standard,
                    kind: Kind::AnnularRing,
                    message: format!("Via annular ring is {}, below the {} minimum", mm(ring as f64), mm(rules.min_annular_ring_nm as f64)),
                    at: via.at,
                    items: vec![via.id.to_string()],
                    clearance: None,
                    nets: Vec::new(),
                    measure: Some(Measure::new(ring as f64, rules.min_annular_ring_nm)),
                });
            }
        }
        let mut check_hole = |kind: Kind, name: &str, value_nm: i64, bounds: (i64, i64), at: Point, item: String| {
            let message = if value_nm < bounds.0 {
                format!("{name} is {}, below the {} minimum", mm(value_nm as f64), mm(bounds.0 as f64))
            } else if value_nm > bounds.1 {
                format!("{name} is {}, above the {} maximum", mm(value_nm as f64), mm(bounds.1 as f64))
            } else {
                return;
            };
            let measure = Some(Measure::new(value_nm as f64, if value_nm < bounds.0 { bounds.0 } else { bounds.1 }));
            found.push(Violation { origin: Origin::Standard, kind, message, at, items: vec![item], clearance: None, nets: Vec::new(), measure });
        };
        for footprint in &self.project().board.footprints {
            let Some(definition) = self.project().board.definition_for(footprint) else { continue };
            for (pad, center, physical) in footprint.projected_pads(Some(definition)) {
                let Some(physical) = physical else { continue };
                if let Some(drill_nm) = physical.drill_nm {
                    let key = format!("footprint-{}:{}", footprint.id, pad.as_str());
                    let limits = context.map_or(rules, |context| context.limits_for(&key, rules));
                    check_hole(
                        Kind::PlatedDrill,
                        "Plated pad drill",
                        drill_nm,
                        (limits.min_plated_drill_nm, limits.max_plated_drill_nm),
                        center,
                        key,
                    );
                } else if let Some(slot) = physical.plated_slot {
                    let (width_nm, _, _) = slot.dimensions();
                    let key = format!("footprint-{}:{}", footprint.id, pad.as_str());
                    let limits = context.map_or(rules, |context| context.limits_for(&key, rules));
                    check_hole(
                        Kind::PlatedSlotWidth,
                        "Plated slot width",
                        width_nm,
                        (limits.min_plated_slot_width_nm, limits.max_plated_slot_width_nm),
                        center,
                        key,
                    );
                }
            }
            for (index, hole) in footprint.non_plated_holes(definition).enumerate() {
                check_hole(
                    Kind::NonPlatedDrill,
                    "Non-plated hole drill",
                    hole.diameter_nm,
                    (rules.min_non_plated_drill_nm, rules.max_non_plated_drill_nm),
                    hole.center,
                    format!("footprint-{}:npth:{}", footprint.id, index + 1),
                );
            }
            for (index, (center, slot)) in footprint.mechanical_slots(definition).enumerate() {
                check_hole(
                    Kind::NonPlatedSlotWidth,
                    "Non-plated slot width",
                    slot.width_nm(),
                    (rules.min_non_plated_slot_width_nm, rules.max_non_plated_slot_width_nm),
                    center,
                    format!("footprint-{}:np_slot:{}", footprint.id, index + 1),
                );
            }
        }
    }

    /// Report the ring minima of plated slots and pads on the resolved copper geometry. A pad with
    /// its own land on some layers is measured on each of them.
    fn check_plated_rings(self, lands: &[Land], rules: Rules, context: Option<&super::class_rules::Context>, found: &mut Findings) {
        if let Ok(mouths) = self.plated_recess_mouths() {
            for mouth in mouths {
                let key = format!("{}:{}", mouth.id, mouth.pad);
                let minimum = context.map_or(rules, |context| context.limits_for(&key, rules)).min_annular_ring_nm;
                if mouth.ring_nm < minimum as f64 {
                    found.push(Violation {
                        origin: Origin::Standard,
                        kind: Kind::AnnularRing,
                        message: format!("Plated recess annular ring is {}, below the {} minimum", mm(mouth.ring_nm), mm(minimum as f64)),
                        at: mouth.center,
                        items: vec![key],
                        clearance: None,
                        nets: Vec::new(),
                        measure: Some(Measure::new(mouth.ring_nm, minimum)),
                    });
                }
            }
        }
        for land in lands {
            let (kind, ring) = if let Some(slot) = land.plated_slot {
                ("Plated slot", slot.annular_ring_nm(&land.contour()))
            } else if let Some(ring) = land.circular_ring_nm() {
                ("Plated pad", ring)
            } else {
                continue;
            };
            let key = format!("{}:{}", land.key.0, land.key.1);
            let minimum = context.map_or(rules, |context| context.limits_for(&key, rules)).min_annular_ring_nm;
            if ring < minimum as f64 {
                found.push(Violation {
                    origin: Origin::land(Some(land)),
                    kind: Kind::AnnularRing,
                    message: format!("{kind} annular ring is {}, below the {} minimum", mm(ring), mm(minimum as f64)),
                    at: land.center,
                    items: vec![key],
                    clearance: None,
                    nets: Vec::new(),
                    measure: Some(Measure::new(ring, minimum)),
                });
            }
        }
    }

    /// Detect physical copper shorts across pads, straight tracks, vias and circular arcs.
    /// Reports one [`Kind::Short`] violation per copper island that joins distinct intended nets,
    /// including direct pad contacts and arcs touching foreign copper. Listed violations are
    /// capped at [`MAX_LISTED`] (1,000); `report.next_offset` is set when findings were not
    /// listed. The report carries the board's effective defaults and their sources, but
    /// physical shorts do not consult class-specific rules, so `class_rules` is absent. Does not
    /// run clearance, dimension, outline or courtyard DRC checks; refuses teardrop boards.
    /// Requires a complete unbroken conductor projection.
    pub fn copper_shorts(self) -> Result<Report, String> {
        self.require_pad_group_support()?;
        self.require_no_teardrops()?;
        if self.project().board.definitions.values().any(|definition| definition.non_plated_holes.iter().any(|hole| !hole.machining.is_empty()))
            && self.machined_recesses_for(Some(false)).next().is_some()
        {
            return Err("Copper shorts cannot resolve non-plated post-machined holes.".into());
        }
        self.require_post_machining_support()?;
        let lands = super::track::lands(self);
        lands.iter().try_for_each(Land::validate_material)?;
        let (tracks, vias, arcs) = (self.tracks(), self.vias(), self.arc_tracks());
        let arc_geoms = arcs.iter().map(super::arc::geometry::ArcGeometry::from_track).collect::<Result<Vec<_>, _>>()?;
        let items = super::track::CopperItems { lands: &lands, tracks, vias, arcs };
        let (copper, members) = super::track::islands_with_arc_geoms(items, &arc_geoms);
        let members = super::track::with_logical_pad_contacts(&lands, &copper, members, &super::pad_groups::DirectPadTies::capture(self));
        let mut found = Findings::default();
        self.collect_shorts(
            items,
            &members,
            &self.project().board_intent_memberships(),
            |node| {
                if let Some(land) = lands.get(node) {
                    (format!("{}:{}", land.key.0, land.key.1), land.center)
                } else if let Some(track) = tracks.get(node - lands.len()) {
                    (track.id.to_string(), midpoint(track.start, track.end))
                } else if let Some(via) = vias.get(node - lands.len() - tracks.len()) {
                    (via.id.to_string(), via.at)
                } else if let Some((arc, geom)) =
                    node.checked_sub(lands.len() + tracks.len() + vias.len()).and_then(|i| Some((arcs.get(i)?, arc_geoms.get(i)?)))
                {
                    (arc.id.to_string(), geom.midpoint())
                } else {
                    (String::new(), Point { x_nm: 0, y_nm: 0 })
                }
            },
            false,
            &mut found,
        );
        Ok(found.finish(self, self.effective_rules(), None))
    }

    /// Report one short per physical island containing pads from distinct intended nets.
    /// Resolve terminal-to-pad mappings against accepted history when present, including retained
    /// removals; otherwise use the project-wide graph. All indices and lookups stay snapshot-local.
    /// Every involved copper item and mapped terminal is retained, in canonical identity order.
    /// An assigned via island without a pad reports the via's intended membership in `nets`
    /// and names it in the message; the memberships are captured once and shared with
    /// [`Self::collect_shorts`].
    fn check_shorts(self, lands: &[Land], members: &[Vec<usize>], items: &[Item], found: &mut Findings) {
        let project = self.project();
        let intent = project.board_intent_memberships();
        let baseline = project.board.baseline.as_ref();
        let names = crate::nets::NetNames::new(project);
        for via in self.vias() {
            if let Some(address) = via.net_assignment.filter(|a| project.via_net_state(*a) != "active") {
                found.push(Violation {
                    origin: Origin::Standard,
                    kind: Kind::ViaNetUnresolved,
                    message: format!(
                        "Via net assignment is {}; review or clear its target.",
                        match project.via_net_state(address) {
                            "foreign" => "foreign".into(),
                            _ => names.inactive_detail(address.net),
                        }
                    ),
                    at: via.at,
                    items: vec![via.id.to_string()],
                    clearance: None,
                    nets: Vec::new(),
                    measure: None,
                });
            }
        }
        for island in members {
            let assigned = island
                .iter()
                .filter_map(|n| n.checked_sub(lands.len() + self.tracks().len()))
                .filter_map(|i| self.vias().get(i))
                .find(|v| v.net_assignment.is_some_and(|a| project.via_net_state(a) == "active"));
            if let Some(via) = assigned
                && !island.iter().any(|n| *n < lands.len())
            {
                let net = via.net_assignment.and_then(|address| intent.ids.get(&address.net).copied());
                let name = net.and_then(|net| intent.names.get(&net).cloned().or_else(|| baseline.and_then(|baseline| baseline.net_name(net))));
                let message = match &name {
                    Some(name) => format!("Assigned via island on net {name} has no physical pad connection."),
                    None => "Assigned via island has no physical pad connection.".into(),
                };
                found.push(Violation {
                    origin: Origin::Standard,
                    kind: Kind::Unconnected,
                    message,
                    at: via.at,
                    items: island.iter().map(|n| items[*n].name.clone()).collect(),
                    clearance: None,
                    nets: net
                        .map(|net| ShortNet { net, name: name.unwrap_or_default(), terminals: Vec::new(), pads: Vec::new(), network: None })
                        .into_iter()
                        .collect(),
                    measure: None,
                });
            }
        }
        let copper = super::track::CopperItems { lands, tracks: self.tracks(), vias: self.vias(), arcs: self.arc_tracks() };
        self.collect_shorts(copper, members, &intent, |node| (items[node].name.clone(), items[node].at), true, found);
    }

    /// Shared island short detection used by both [`Self::copper_shorts`] and DRC. `intent` is
    /// the snapshot's `board_intent_memberships`, captured once by the caller. An island is a
    /// short when it joins two of: distinct intended nets, and pads of distinct pins that have
    /// no net (each such pin counts on its own; pads without a pin do not count). When
    /// `include_jumpers` is true (full DRC), also reports internal footprint jumper groups whose
    /// pads span distinct intended nets.
    fn collect_shorts<'a>(
        self,
        items: super::track::CopperItems<'_>,
        members: impl IntoIterator<Item = &'a Vec<usize>>,
        intent: &super::via_nets::Memberships,
        item_info: impl Fn(usize) -> (String, Point),
        include_jumpers: bool,
        found: &mut Findings,
    ) {
        let project = self.project();
        let baseline = project.board.baseline.as_deref();
        let graph = baseline.is_none().then(|| project.electrical_connectivity());
        let short_nets = |nets: BTreeMap<usize, Vec<TerminalKey>>| -> Vec<ShortNet> {
            nets.into_iter()
                .map(|(net, mut terminals)| {
                    terminals.sort();
                    terminals.dedup();
                    let name = intent
                        .names
                        .get(&net)
                        .cloned()
                        .or_else(|| baseline.and_then(|baseline| baseline.net_name(net)))
                        .or_else(|| graph.as_ref().map(|graph| graph.net_name(net)));
                    ShortNet { net, name: name.unwrap_or_default(), terminals, pads: Vec::new(), network: None }
                })
                .collect()
        };
        let intrinsic = super::via_nets::node_membership_with_arcs(project, items, intent);
        let memberships: Vec<_> = items
            .lands
            .iter()
            .map(|land| {
                let pad = super::Pad::parse(&land.key.0, &land.key.1)?;
                let (component, terminal) = project.board.component_pin_for(pad)?;
                Some(TerminalKey { component, terminal: terminal.to_owned() })
            })
            .collect();
        for island in members {
            let mut nets = BTreeMap::<usize, Vec<TerminalKey>>::new();
            // Pads of pins without a net, by pin: each is apart from every other net and pin,
            // so copper joining one to anything else connects what the schematic keeps apart.
            let mut netless = BTreeMap::<TerminalKey, String>::new();
            for &node in island {
                match (intrinsic[node], memberships.get(node)) {
                    (Some(net), terminal) => {
                        let terminals = nets.entry(net).or_default();
                        if let Some(Some(terminal)) = terminal {
                            terminals.push(terminal.clone());
                        }
                    }
                    (None, Some(Some(terminal))) => {
                        netless.entry(terminal.clone()).or_insert_with(|| item_info(node).0);
                    }
                    (None, _) => {}
                }
            }
            if nets.len() + netless.len() < 2 {
                continue;
            }
            let nets = short_nets(nets);
            let mut names: Vec<_> = nets.iter().map(|net| format!("{} (net {})", net.name, net.net + 1)).collect();
            names.extend(netless.values().map(|pad| format!("pad {pad} (no net)")));
            let at = island.first().map(|&node| item_info(node).1);
            let mut names_of_items: Vec<_> = island.iter().map(|&node| item_info(node).0).collect();
            names_of_items.sort();
            if let Some(at) = at {
                found.push(Violation {
                    origin: Origin::Standard,
                    kind: Kind::Short,
                    message: if netless.is_empty() {
                        format!("Copper island connects intended nets {}", names.join(", "))
                    } else {
                        format!("Copper island connects {}, which the schematic keeps apart", names.join(", "))
                    },
                    at,
                    items: names_of_items,
                    clearance: None,
                    nets,
                    measure: None,
                });
            }
        }
        if include_jumpers {
            self.check_jumper_nets(baseline, graph.as_ref(), short_nets, found);
        }
    }

    /// Report internal jumper groups (including connected overlapping groups) whose pads carry
    /// distinct intended nets. Uses board-local net assignments on standalone footprints, the
    /// accepted PCB baseline when present, or live project connectivity when no baseline exists.
    fn check_jumper_nets(
        self,
        baseline: Option<&super::update::Baseline>,
        graph: Option<&crate::Connectivity>,
        short_nets: impl Fn(BTreeMap<usize, Vec<TerminalKey>>) -> Vec<ShortNet>,
        found: &mut Findings,
    ) {
        let project = self.project();
        let board = &project.board;
        if !board.definitions.values().any(|definition| !definition.jumper_groups.is_empty()) {
            return;
        }
        let placements: Vec<_> = board
            .footprints()
            .iter()
            .filter_map(|footprint| {
                let definition = board.definition_for(footprint)?;
                (!definition.jumper_groups.is_empty()).then_some((footprint, definition))
            })
            .collect();
        if placements.is_empty() {
            return;
        }
        struct DefinitionJumpers<'a> {
            centers: BTreeMap<&'a str, Point>,
            components: Vec<super::pad_groups::JumperComponent<'a>>,
        }
        fn index_definition(definition: &super::definition::FootprintDefinition) -> DefinitionJumpers<'_> {
            #[cfg(test)]
            JUMPER_PAD_INDEX_VISITS.with(|visits| visits.set(visits.get() + definition.pads.len()));
            DefinitionJumpers {
                centers: definition.pads.iter().map(|pad| (pad.number.as_str(), pad.center)).collect(),
                components: super::pad_groups::jumper_components(&definition.jumper_groups),
            }
        }
        struct PlacementJumpers<'a> {
            owner: Option<u64>,
            terminals: Option<BTreeMap<&'a str, &'a str>>,
            live: Option<BTreeMap<String, crate::Terminal>>,
            footprint_id: String,
        }
        /// Only schematic placements have an owner and a pad-to-terminal map. Resolve live
        /// terminals for those owners only when `need_live` (no accepted baseline) is set.
        fn placement_jumpers<'a>(project: &crate::Project, footprint: &'a super::Footprint, need_live: bool) -> PlacementJumpers<'a> {
            let owner = footprint.schematic_owner();
            PlacementJumpers {
                owner,
                terminals: owner.map(|_| footprint.terminals_by_pad()),
                live: owner.filter(|_| need_live).map(|owner| project.first_component_terminals(owner)),
                footprint_id: format!("footprint-{}", footprint.id),
            }
        }
        // A net's slot and label can both be reused after a rewire. Bind the entire accepted
        // membership (never pending edits), or the full live symbol-pin set before acceptance.
        // Index board-only pad and copper assignments once, only for a local conflict.
        let mut local_assignments = None;
        let mut network = |index: usize| -> Option<[u8; 32]> {
            use sha2::{Digest, Sha256};
            let bytes = if board.local_nets.name(index).is_some() {
                let assignments = local_assignments.get_or_insert_with(|| board.local_nets.assignments_by_net());
                serde_json::to_vec(&("local", index, assignments.get(&index)?))
            } else if let Some(baseline) = baseline {
                serde_json::to_vec(&("accepted", baseline.nets.get(index)?))
            } else {
                let graph = graph?;
                let mut pins: Vec<_> = graph.nets.get(index)?.iter().map(|pin| (pin.symbol, pin.number())).collect();
                pins.sort_unstable();
                serde_json::to_vec(&("live", pins, graph.net_names(index)))
            };
            Some(Sha256::digest(bytes.ok()?).into())
        };
        let mut networks = BTreeMap::new();
        let accepted = baseline.map(super::update::Baseline::terminal_net_index);
        let mut evaluate = |footprint: &super::Footprint,
                            indexed: &DefinitionJumpers<'_>,
                            component: &super::pad_groups::JumperComponent<'_>,
                            placement: &PlacementJumpers<'_>| {
            let mut nets = BTreeMap::<usize, Vec<TerminalKey>>::new();
            let mut pads = BTreeMap::<usize, Vec<String>>::new();
            let mut anchor = None;
            for &pad in &component.pads {
                let resolved = if let Some(net) = board.local_nets.pad_net(footprint.id, pad) {
                    Some((net, None))
                } else if let (Some(owner), Some(terminals)) = (placement.owner, &placement.terminals)
                    && let Some(&pin) = terminals.get(pad)
                {
                    let net = if let Some(accepted) = &accepted {
                        accepted.get(&(owner, pin)).copied()
                    } else {
                        placement.live.as_ref().and_then(|live| live.get(pin)).copied().and_then(|terminal| graph?.net_index_for(terminal))
                    };
                    net.map(|net| (net, Some(TerminalKey { component: owner, terminal: pin.to_owned() })))
                } else {
                    None
                };
                if let Some((net, terminal)) = resolved {
                    pads.entry(net).or_default().push(pad.to_owned());
                    let entry = nets.entry(net).or_default();
                    if let Some(terminal) = terminal {
                        entry.push(terminal);
                    }
                    if anchor.is_none()
                        && let Some(&local) = indexed.centers.get(pad)
                    {
                        anchor = Some(footprint.point(local));
                    }
                }
            }
            let at = anchor.filter(|_| nets.len() > 1)?;
            let mut nets = short_nets(nets);
            for net in &mut nets {
                net.pads = pads.remove(&net.net).unwrap_or_default();
                net.network = *networks.entry(net.net).or_insert_with(|| network(net.net));
            }
            let names: Vec<_> = nets.iter().map(|net| format!("{} (net {})", net.name, net.net + 1)).collect();
            let items: Vec<_> = component.pads.iter().map(|pad| format!("{}:{pad}", placement.footprint_id)).collect();
            let message = match component.groups.as_slice() {
                [group] => format!("Internal jumper group {group} joins intended nets {}", names.join(", ")),
                groups => format!("Internal jumper groups {} join intended nets {}", groups.join(", "), names.join(", ")),
            };
            let message = format!("{message} on {}", items.join(", "));
            Some(Violation { origin: Origin::Standard, kind: Kind::JumperNets, message, at, items, clearance: None, nets, measure: None })
        };
        let mut by_definition = BTreeMap::<(&str, &str, u32), DefinitionJumpers<'_>>::new();
        // Recover a compact jumper cursor's full item tie-breaker before streaming any jumper
        // findings so equal-anchor components compare against the real pad list.
        if let Some(target_ordinal) = found.page.after.as_ref().filter(|after| after.0.0 == Kind::JumperNets).map(|after| after.0.4) {
            let mut slot = 0usize;
            for &(footprint, definition) in &placements {
                let key = (definition.library.as_str(), definition.id.as_str(), definition.revision);
                let indexed = by_definition.entry(key).or_insert_with(|| index_definition(definition));
                let count = indexed.components.len();
                if let Some(component) = target_ordinal.checked_sub(slot).and_then(|offset| indexed.components.get(offset)) {
                    let placement = placement_jumpers(project, footprint, accepted.is_none());
                    if let Some(violation) = evaluate(footprint, indexed, component, &placement)
                        && let Some(after) = &mut found.page.after
                        && after.0.1 == violation.at.x_nm
                        && after.0.2 == violation.at.y_nm
                        && after.0.3 == Cursor::compact_tag(&violation)
                    {
                        after.0.3 = violation.items;
                        found.stale_compact = false;
                    }
                    break;
                }
                slot = slot.saturating_add(count);
            }
        }
        let mut slot = 0usize;
        for (footprint, definition) in placements {
            let key = (definition.library.as_str(), definition.id.as_str(), definition.revision);
            let indexed = by_definition.entry(key).or_insert_with(|| index_definition(definition));
            let placement = placement_jumpers(project, footprint, accepted.is_none());
            for component in &indexed.components {
                let ordinal = slot;
                slot = slot.saturating_add(1);
                if let Some(violation) = evaluate(footprint, indexed, component, &placement) {
                    found.push_ordered(violation, ordinal);
                }
            }
        }
    }

    /// Require a closed Board Outline, every copper item on the board, and copper at least the
    /// edge clearance from every outline segment. A gap short of the edge clearance by no more
    /// than the whole-nanometre rounding slack
    /// ([`ROUNDING_SLACK_NM`](super::clearance::ROUNDING_SLACK_NM)) passes. Closed contours whose boundaries meet are
    /// grouped into one union component and reported as `ambiguous_outline`, while disjoint
    /// contours continue to nest by even-odd parity so a cut-out away from an overlap stays a
    /// cut-out and names its drawing. Penetration remains a finding at zero required clearance.
    /// Open outline paths still count as edges.
    fn check_outline(
        outline: &Outline,
        geometry: &BoardGeometry,
        range: std::ops::Range<usize>,
        rules: Rules,
        context: Option<&super::class_rules::Context>,
        found: &mut Findings,
    ) {
        if Self::check_outline_shape(outline, !range.is_empty(), found) {
            Self::check_outline_items(outline, geometry, range, rules, context, found);
        }
    }

    /// [`Self::check_outline`] over every item, using at most `workers` native threads for the
    /// per-item part. Small boards, cursor pages and boards with a matching waiver stay serial.
    fn check_outline_with_workers(
        outline: &Outline,
        geometry: &BoardGeometry,
        rules: Rules,
        context: Option<&super::class_rules::Context>,
        workers: usize,
        found: &mut Findings,
    ) {
        let total = geometry.items.len();
        if !Self::check_outline_shape(outline, total > 0, found) {
            return;
        }
        let active_workers = super::parallel::effective_workers(workers, total, 512);
        if active_workers <= 1 || found.page.after.is_some() || found.waivers.has_any(&[Kind::OutsideBoard, Kind::EdgeClearance]) {
            Self::check_outline_items(outline, geometry, 0..total, rules, context, found);
            return;
        }
        let seed = &*found;
        let partials = super::parallel::map_chunks(active_workers, total, total.div_ceil(active_workers), |start, end| {
            let mut local = seed.worker();
            Self::check_outline_items(outline, geometry, start..end, rules, context, &mut local);
            local
        });
        for local in partials {
            found.merge(local);
        }
    }

    /// Report the outline's own problems. Returns false when no closed contour exists to check
    /// items against; that is a finding only when the board has items or a drawn outline.
    fn check_outline_shape(outline: &Outline, has_items: bool, found: &mut Findings) -> bool {
        let Outline { drawn, polygons, ambiguous, .. } = outline;
        if let Some((at, ids, message)) = &outline.cutout_error {
            found.push(Violation {
                origin: Origin::Standard,
                kind: Kind::AmbiguousOutline,
                message: message.clone(),
                at: *at,
                items: ids.iter().map(Uuid::to_string).collect(),
                clearance: None,
                nets: Vec::new(),
                measure: None,
            });
        }
        if polygons.is_empty() {
            if has_items || *drawn {
                found.push(Violation {
                    origin: Origin::Standard,
                    kind: Kind::NoOutline,
                    message: "The board has no closed Board Outline".into(),
                    at: Point { x_nm: 0, y_nm: 0 },
                    items: Vec::new(),
                    clearance: None,
                    nets: Vec::new(),
                    measure: None,
                });
            }
            return false;
        }
        for (at, drawings) in ambiguous {
            found.push(Violation {
                origin: Origin::Standard,
                kind: Kind::AmbiguousOutline,
                message: "Closed Board Outline drawings meet; their nesting is ambiguous and they are treated as one union".into(),
                at: *at,
                items: drawings.iter().map(Uuid::to_string).collect(),
                clearance: None,
                nets: Vec::new(),
                measure: None,
            });
        }
        true
    }

    /// Check the copper and mechanical items in `range` against a closed Board Outline.
    fn check_outline_items(
        outline: &Outline,
        geometry: &BoardGeometry,
        range: std::ops::Range<usize>,
        rules: Rules,
        context: Option<&super::class_rules::Context>,
        found: &mut Findings,
    ) {
        let edges = &outline.edges;
        for index in range {
            let item = &geometry.items[index];
            let subject = if item.mechanical { "Non-plated hole" } else { "Copper" };
            let rules = context.map_or(rules, |context| context.limits_for(&item.name, rules));
            if let Some((at, around)) = outline.off_board(&item.contour) {
                let mut names = vec![item.name.clone()];
                let message = if around.is_empty() {
                    format!("{subject} lies outside the Board Outline")
                } else {
                    names.extend(outline.blocking_edge(&item.contour, true).map(|(drawing, _, _)| drawing.to_string()));
                    format!("{subject} lies inside a board cut-out")
                };
                found.push(Violation {
                    origin: Origin::land(geometry.lands.get(index)),
                    kind: Kind::OutsideBoard,
                    message,
                    at,
                    items: names,
                    clearance: None,
                    nets: Vec::new(),
                    measure: None,
                });
                continue;
            }
            let (distance, crosses) = edge_gap(edges, &item.contour);
            let required = rules.edge_clearance_nm as f64;
            let below = super::clearance::short_of_rule(distance, required);
            if crosses || below {
                found.push(Violation {
                    origin: Origin::land(geometry.lands.get(index)),
                    kind: Kind::EdgeClearance,
                    message: if crosses {
                        format!("{subject} crosses the Board Outline")
                    } else {
                        let (gap, rule) = crate::board::gap_text::gap_and_rule_mm(distance.max(0.), rules.edge_clearance_nm as f64);
                        format!("{subject} is {gap} from the board edge, below the {rule} rule")
                    },
                    at: edge_marker(edges, &item.contour).unwrap_or(item.at),
                    items: vec![item.name.clone()],
                    clearance: None,
                    nets: Vec::new(),
                    measure: Some(Measure { crosses, ..Measure::new(distance, rules.edge_clearance_nm) }),
                });
            }
        }
    }

    /// Report same-side footprints whose courtyard interiors overlap, through the checker shared
    /// with the resumable job. Touching courtyards pass; unsupported geometry is compared by its
    /// bounds and reported as conservative. Pairs follow placement order.
    fn check_courtyards_with_workers(self, keepouts: Option<&CopperKeepouts>, workers: usize, found: &mut Findings) {
        let courtyards: Vec<_> = self.footprints().filter_map(|footprint| courtyard::Courtyard::capture(&footprint)).collect();
        let active_workers = super::parallel::effective_workers(workers, courtyards.len(), 64);
        // Footprint rule areas are checked in the serial loop only.
        let has_rule_areas = keepouts.is_some_and(|areas| areas.has(Restriction::Footprints));
        if active_workers > 1 && found.page.after.is_none() && !has_rule_areas && !found.waivers.has_any(&[Kind::CourtyardOverlap]) {
            let chunk = courtyards.len().div_ceil(active_workers);
            let seed = &*found;
            let partials = super::parallel::map_chunks(active_workers, courtyards.len(), chunk, |start, end| {
                let mut local = seed.worker();
                for i in start..end {
                    let a = &courtyards[i];
                    for b in &courtyards[i + 1..] {
                        if let Some(violation) = a.overlap(b) {
                            local.push(violation);
                        }
                    }
                }
                local
            });
            for local in partials {
                found.merge(local);
            }
        } else {
            for (i, a) in courtyards.iter().enumerate() {
                if let Some(keepouts) = keepouts {
                    a.check_rule_areas(self, keepouts, found);
                }
                for b in &courtyards[i + 1..] {
                    if let Some(violation) = a.overlap(b) {
                        found.push(violation);
                    }
                }
            }
        }
    }

    /// The `courtyard_overlap` findings of [`Self::check_courtyards_with_workers`] for pairs that include at
    /// least one `moved` placement, without footprint rule areas. Each pair keeps the earlier
    /// placement first, so items, message and point equal the design check's finding for that
    /// pair. Only moved courtyards are resolved up front;
    /// a neighbour is resolved when the square from [`courtyard::reach_nm`] around its center
    /// overlaps a moved courtyard on its side, so pair work scales with the moved set rather than
    /// the board, and pairs of two stationary neighbours are never enumerated. Every pair with a
    /// moved placement is checked so the total stays exact, but only the
    /// [`MAX_REPORTED_COURTYARD_OVERLAPS`] findings first in the design check's report order
    /// (see [`CourtyardOverlaps::push`]) are retained. Unknown IDs and footprints
    /// without courtyards are ignored; nothing is filled or edited.
    pub(crate) fn courtyard_overlaps_involving(self, moved: &std::collections::BTreeSet<String>) -> CourtyardOverlaps {
        let mut found = CourtyardOverlaps { board: Some(self.target.board), ..CourtyardOverlaps::default() };
        let ordinal = |id: &str| crate::schematic::wiring::parse_id(id, "footprint-").unwrap_or_default();
        let moved: Vec<(u64, courtyard::Courtyard)> = self
            .footprints_for_ids(moved)
            .filter_map(|footprint| Some((ordinal(&footprint.id), courtyard::Courtyard::capture(&footprint)?)))
            .collect();
        if moved.is_empty() {
            return found;
        }
        let board = &self.project().board;
        let mut reaches = std::collections::HashMap::new();
        let near = |placement: &super::Footprint| {
            if moved.iter().any(|(id, _)| *id == placement.id) {
                return false;
            }
            let Some(definition) = board.definition_for(placement) else { return false };
            let Some(reach) = *reaches.entry(std::ptr::from_ref(definition)).or_insert_with(|| courtyard::reach_nm(definition)) else {
                return false;
            };
            let square = [
                placement.x_nm.saturating_sub(reach),
                placement.y_nm.saturating_sub(reach),
                placement.x_nm.saturating_add(reach),
                placement.y_nm.saturating_add(reach),
            ];
            moved.iter().any(|(_, courtyard)| courtyard.bottom() == placement.bottom && courtyard::bounds_overlap(courtyard.bounds(), square))
        };
        let neighbours: Vec<(u64, courtyard::Courtyard)> =
            self.footprints_where(near).filter_map(|footprint| Some((ordinal(&footprint.id), courtyard::Courtyard::capture(&footprint)?))).collect();
        let mut all: Vec<(u64, bool, courtyard::Courtyard)> = moved
            .into_iter()
            .map(|(id, courtyard)| (id, true, courtyard))
            .chain(neighbours.into_iter().map(|(id, courtyard)| (id, false, courtyard)))
            .collect();
        all.sort_by_key(|(id, _, _)| *id);
        // Positions of moved entries in `all`, ascending, so a stationary entry is paired only
        // with later moved entries and stationary pairs are never enumerated.
        let moved_at: Vec<usize> = all.iter().enumerate().filter(|(_, (_, moved, _))| *moved).map(|(index, _)| index).collect();
        for (i, (_, a_moved, a)) in all.iter().enumerate() {
            let later: Box<dyn Iterator<Item = usize>> = if *a_moved {
                Box::new(i + 1..all.len())
            } else {
                Box::new(moved_at[moved_at.partition_point(|&index| index <= i)..].iter().copied())
            };
            for j in later {
                if let Some(violation) = a.overlap(&all[j].2) {
                    found.push(violation);
                }
            }
        }
        found
    }
}

/// Evaluate all copper/mechanical clearance pairs across `workers` native threads, sharing one
/// immutable four-axis bounds index and merging bounded per-worker findings deterministically.
fn check_clearance_with_workers(
    geometry: &BoardGeometry,
    clearance_nm: i64,
    class_rules: Option<&super::class_rules::Context>,
    workers: usize,
    found: &mut Findings,
) {
    let items = &geometry.items;
    let active_workers = super::parallel::effective_workers(workers, items.len(), 256);
    if active_workers <= 1 || found.page.after.is_some() || found.waivers.has_any(&[Kind::Clearance]) {
        for decision in geometry.clearance_pairs(clearance_nm, class_rules) {
            if let Some(finding) = clearance_finding(geometry, decision) {
                found.push(finding);
            }
        }
        return;
    }
    let (index, broad_clearance) = geometry.clearance_index(clearance_nm, class_rules);
    let chunk = items.len().div_ceil(active_workers);
    let seed = &*found;
    let partials = super::parallel::map_chunks(active_workers, items.len(), chunk, |start, end| {
        let mut local = seed.worker();
        let mut search = Search::default();
        for source in start..end {
            index.begin(&mut search, broad_clearance);
            loop {
                match index.next(source, &mut search) {
                    Hit::Pending => continue,
                    Hit::Done => break,
                    Hit::Candidate(lower) => {
                        if let Some(decision) = geometry.clearance_decision(lower, source, clearance_nm, class_rules)
                            && let Some(finding) = clearance_finding(geometry, decision)
                        {
                            local.push(finding);
                        }
                    }
                }
            }
        }
        local
    });
    for local in partials {
        found.merge(local);
    }
}

/// Courtyard overlaps listed in one footprint-move result; `count` still covers every overlap.
pub const MAX_REPORTED_COURTYARD_OVERLAPS: usize = 256;

/// The `courtyard_overlap` findings that involve a moved footprint, as a footprint move reports
/// them beside its dragged tracks. They are warnings: the move is not refused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CourtyardOverlaps {
    /// The board that was checked, or `None` when the project has no board.
    pub board: Option<Uuid>,
    /// At most [`MAX_REPORTED_COURTYARD_OVERLAPS`] overlaps, the first in the design check's
    /// report order: kind, then marker position, then items, with ties in pair discovery order.
    pub overlaps: Vec<Violation>,
    /// Every overlap found, including those not retained.
    pub count: usize,
}

impl CourtyardOverlaps {
    /// Count one more overlap and retain it in the design check's report order (kind, marker
    /// `x_nm`, `y_nm`, items; an equal key goes after those already held, as discovery order
    /// breaks ties there). Once [`MAX_REPORTED_COURTYARD_OVERLAPS`] are held, an overlap that
    /// sorts after all of them is only counted, and an earlier one displaces the last held.
    pub fn push(&mut self, overlap: Violation) {
        fn key(v: &Violation) -> (Kind, i64, i64, &[String]) {
            (v.kind, v.at.x_nm, v.at.y_nm, &v.items)
        }
        self.count += 1;
        let at = self.overlaps.partition_point(|held| key(held) <= key(&overlap));
        if at < MAX_REPORTED_COURTYARD_OVERLAPS {
            self.overlaps.insert(at, overlap);
            self.overlaps.truncate(MAX_REPORTED_COURTYARD_OVERLAPS);
        }
    }

    /// The command-result form: `board`, the total `count`, whether the list was `truncated`,
    /// and at most [`MAX_REPORTED_COURTYARD_OVERLAPS`] `overlaps` in the design check's
    /// violation shape (`kind`, `message`, `at`, `items`).
    pub fn report(&self) -> Value {
        json!({
            "board": self.board,
            "count": self.count,
            "truncated": self.count > self.overlaps.len(),
            "overlaps": self.overlaps.iter().take(MAX_REPORTED_COURTYARD_OVERLAPS).collect::<Vec<_>>(),
        })
    }
}

/// One edge of a closed Board Outline contour: either a straight segment or a true circular arc.
#[derive(Clone, Copy)]
pub(super) enum ContourEdge {
    Line(Point, Point),
    Arc(ArcEdge),
}

impl ContourEdge {
    /// First endpoint of this edge.
    fn start(self) -> Point {
        match self {
            Self::Line(a, _) => a,
            Self::Arc(arc) => arc.start,
        }
    }

    /// Closed integer bounds `[min x, min y, max x, max y]` of this edge.
    fn bounds(self) -> [i64; 4] {
        match self {
            Self::Line(a, b) => [a.x_nm.min(b.x_nm), a.y_nm.min(b.y_nm), a.x_nm.max(b.x_nm), a.y_nm.max(b.y_nm)],
            Self::Arc(arc) => arc_bounds(arc),
        }
    }
}

/// One closed Board Outline contour of straight and circular-arc edges with cached bounds.
pub(super) struct OutlineContour {
    edges: Vec<ContourEdge>,
    bounds: [i64; 4],
    curved: bool,
}

impl OutlineContour {
    /// Whether this closed contour is simple: no two edges meet anywhere other than at a corner
    /// shared by neighbours, and every arc resolves.
    pub(super) fn is_simple(&self) -> bool {
        let count = self.edges.len();
        if count == 0 {
            return false;
        }
        for (i, &edge) in self.edges.iter().enumerate() {
            let next = self.edges[(i + 1) % count];
            // Two edges close a contour between them and share both corners.
            let corners = if count == 2 { [edge.start(), next.start()] } else { [next.start(); 2] };
            if neighbours_cross(edge, next, &corners) {
                return false;
            }
            for (j, &other) in self.edges.iter().enumerate().skip(i + 2) {
                let neighbours = i == 0 && j + 1 == count;
                if !neighbours && bounds_meet(edge.bounds(), other.bounds()) && contour_edges_meet(edge, other) {
                    return false;
                }
            }
        }
        true
    }

    /// The enclosed area along true arcs, or `None` when two edges meet anywhere but at the
    /// corner neighbours share or an arc does not resolve. Coordinates are taken from the first corner, which
    /// keeps the products small on boards drawn far from the origin.
    fn area_nm2(&self) -> Option<f64> {
        if !self.is_simple() {
            return None;
        }
        let count = self.edges.len();
        let origin = self.edges.first()?.start();
        let mut doubled = 0.;
        for (i, &edge) in self.edges.iter().enumerate() {
            let (a, b) = (edge.start(), self.edges[(i + 1) % count].start());
            let cross = i128::from(a.x_nm - origin.x_nm) * i128::from(b.y_nm - origin.y_nm)
                - i128::from(b.x_nm - origin.x_nm) * i128::from(a.y_nm - origin.y_nm);
            doubled += cross as f64;
            if let ContourEdge::Arc(arc) = edge {
                // The arc adds the circular segment between itself and its chord.
                let circle = super::arc::geometry::ArcGeometry::from_edge(arc).ok()?;
                let segment = circle.radius().powi(2) * (circle.sweep() - circle.sweep().sin());
                doubled += match circle.direction() {
                    super::arc::Direction::Clockwise => segment,
                    super::arc::Direction::Counterclockwise => -segment,
                };
            }
        }
        Some(doubled.abs() / 2.)
    }
}

#[cfg(test)]
impl OutlineContour {
    /// Build a straight-edged closed outline contour and its bounding box for DRC tests.
    fn straight(points: &[Point]) -> Self {
        let mut edges = Vec::with_capacity(points.len());
        let mut bounds = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
        for (&start, &end) in points.iter().zip(points.iter().cycle().skip(1)) {
            let edge = ContourEdge::Line(start, end);
            let eb = edge.bounds();
            bounds = [bounds[0].min(eb[0]), bounds[1].min(eb[1]), bounds[2].max(eb[2]), bounds[3].max(eb[3])];
            edges.push(edge);
        }
        Self { edges, bounds, curved: false }
    }
}

impl OutlineContour {
    /// Build a contour from the same directed drawing edges DRC measures, keeping its bounds.
    fn from_edges(edges: impl Iterator<Item = (Point, Point, Option<ArcEdge>)>, curved: bool) -> Self {
        let mut bounds = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
        let edges = edges
            .map(|(start, end, arc)| {
                let edge = arc.map_or(ContourEdge::Line(start, end), ContourEdge::Arc);
                let eb = edge.bounds();
                bounds = [bounds[0].min(eb[0]), bounds[1].min(eb[1]), bounds[2].max(eb[2]), bounds[3].max(eb[3])];
                edge
            })
            .collect();
        Self { edges, bounds, curved }
    }
}

/// Resolve each authored edge, including the closing edge when present.
fn drawing_edges(drawing: &Drawing) -> impl Iterator<Item = (Point, Point, Option<ArcEdge>)> + '_ {
    let points = &drawing.points;
    let count = if drawing.closed { points.len() } else { points.len().saturating_sub(1) };
    (0..count).map(|i| {
        let start = points[i];
        let end = points[(i + 1) % points.len()];
        let arc = drawing.arcs.iter().find(|arc| arc.edge == i).map(|arc| ArcEdge { center: arc.center, start, end, direction: arc.direction });
        (start, end, arc)
    })
}

/// The board's Board Outline drawings: closed contours that bound the board, and every
/// edge, closed or open, that copper must keep its edge clearance from. Closed contours whose
/// boundaries cross, touch or share an edge are grouped into one union component, while each
/// disjoint closed contour forms its own component. A point is on the board when it lies
/// inside an odd number of components: an outer contour (or union of meeting outer contours)
/// is board, a disjoint contour nested inside it is a cut-out, and one nested inside a
/// cut-out is board again, as for the 3D board substrate. Each multi-contour component is
/// recorded in `ambiguous` so DRC reports that nesting among those meeting drawings could not
/// be resolved.
#[derive(Default)]
pub(super) struct Outline {
    /// Whether any outline drawing exists, even one that is not closed.
    pub(super) drawn: bool,
    pub(super) polygons: Vec<OutlineContour>,
    /// The drawing of each closed contour, in the order of `polygons`.
    drawings: Vec<Uuid>,
    /// Connected component index of each closed contour under boundary meeting.
    component: Vec<usize>,
    /// Number of connected components in `component`.
    component_count: usize,
    /// Multi-contour components whose boundaries meet: marker point and sorted drawing UUIDs.
    ambiguous: Vec<(Point, Vec<Uuid>)>,
    pub(super) edges: Vec<OutlineEdge>,
    cutout_error: Option<(Point, Vec<Uuid>, String)>,
    /// Cached exact union per multi-contour component (`None` for single-contour components),
    /// lazily built when curved-outline validation needs resolved component boundaries.
    resolved_unions: std::sync::OnceLock<Result<Vec<Option<Regions>>, String>>,
}

pub(super) struct OutlineEdge {
    drawing: Uuid,
    closed: bool,
    pub(super) start: Point,
    pub(super) end: Point,
    arc: Option<ArcEdge>,
}

impl OutlineEdge {
    /// Whether a circular-arc edge enters the open interior of the axis-aligned box
    /// `[min x, min y, max x, max y]`, by the exact sharp-core test DRC applies to rectangular
    /// copper: tangency and boundary contact do not count. `None` for a straight edge.
    pub(super) fn arc_enters_box(&self, area: [i64; 4]) -> Option<bool> {
        let arc = self.arc?;
        let corner = |x_nm, y_nm| Point { x_nm, y_nm };
        let core = [corner(area[0], area[1]), corner(area[2], area[1]), corner(area[2], area[3]), corner(area[0], area[3])];
        Some(Contour::quadrilateral(core).penetrates_arc(arc))
    }

    /// Measure the shared gap to this straight or circular-arc edge and distinguish interior
    /// penetration from boundary contact.
    fn measure(&self, contour: &Contour) -> (f64, bool) {
        if let Some(arc) = self.arc {
            let gap = contour.gap_to_arc(arc);
            let crosses = gap < 0. || (gap == 0. && contour.penetrates_arc(arc));
            (gap, crosses)
        } else {
            let gap = contour.gap(&Contour::capsule(self.start, self.end, 0.));
            let crosses = gap < 0. || (gap == 0. && contour.penetrates_segment(self.start, self.end));
            (gap, crosses)
        }
    }
}

/// Whether two closed bounds share at least one point.
fn bounds_meet(a: [i64; 4], b: [i64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// Whether two contour edges cross, touch or share any boundary point.
pub(super) fn contour_edges_meet(u: ContourEdge, v: ContourEdge) -> bool {
    bounds_meet(u.bounds(), v.bounds())
        && match (u, v) {
            (ContourEdge::Line(p, q), ContourEdge::Line(r, s)) => courtyard::segments_meet(p, q, r, s),
            (ContourEdge::Line(p, q), ContourEdge::Arc(arc)) | (ContourEdge::Arc(arc), ContourEdge::Line(p, q)) => segment_meets_arc(p, q, arc),
            (ContourEdge::Arc(x), ContourEdge::Arc(y)) => arcs_meet(x, y),
        }
}

/// Whether an edge and the one that follows it meet anywhere but at their shared `corners`. An
/// arc that does not resolve counts as meeting.
fn neighbours_cross(edge: ContourEdge, next: ContourEdge, corners: &[Point]) -> bool {
    /// Meeting points closer than this to a corner are that corner after rounding.
    const CORNER_TOLERANCE_NM: f64 = 1000.;
    /// Circles whose centres and radii differ by less than this are one circle: an arc's ends may
    /// lie a nanometre apart in radius.
    const SAME_CIRCLE_NM: f64 = 2.;
    /// An edge that passes a circle by less than this touches it. Rounding in the calculation is
    /// far smaller, and coordinates are whole nanometres.
    const TOUCH_NM: f64 = 1e-3;
    let corner = next.start();
    let resolve = super::arc::geometry::ArcGeometry::from_edge;
    let apart = |(x, y): (f64, f64)| corners.iter().all(|at| (x - at.x_nm as f64).hypot(y - at.y_nm as f64) > CORNER_TOLERANCE_NM);
    let on_arc = |arc: &super::arc::geometry::ArcGeometry, (x, y): (f64, f64)| arc.contains_angle((y - arc.center().1).atan2(x - arc.center().0));
    // The corner lies only within a nanometre of the circle, so both meeting points are solved.
    let line_meets_arc = |far: Point, arc: ArcEdge| {
        let Ok(arc) = resolve(arc) else { return true };
        let (cx, cy) = arc.center();
        let (x, y) = (corner.x_nm as f64, corner.y_nm as f64);
        let (dx, dy) = ((far.x_nm - corner.x_nm) as f64, (far.y_nm - corner.y_nm) as f64);
        let (squared, half) = (dx * dx + dy * dy, (x - cx) * dx + (y - cy) * dy);
        let from_center = (x - cx).hypot(y - cy);
        let discriminant = half * half - squared * (from_center - arc.radius()) * (from_center + arc.radius());
        if discriminant < -2. * squared * arc.radius() * TOUCH_NM {
            return false; // The line passes the circle.
        }
        let root = discriminant.max(0.).sqrt();
        [-root, root].into_iter().any(|root| {
            let along = (root - half) / squared;
            let at = (x + along * dx, y + along * dy);
            (0. ..=1.).contains(&along) && apart(at) && on_arc(&arc, at)
        })
    };
    match (edge, next) {
        // Straight neighbours only overlap when the second runs back along the first.
        (ContourEdge::Line(a, _), ContourEdge::Line(_, b)) => {
            let [ax, ay, bx, by] = [a.x_nm - corner.x_nm, a.y_nm - corner.y_nm, b.x_nm - corner.x_nm, b.y_nm - corner.y_nm].map(i128::from);
            ax * by == ay * bx && ax * bx + ay * by > 0
        }
        (ContourEdge::Line(far, _), ContourEdge::Arc(arc)) | (ContourEdge::Arc(arc), ContourEdge::Line(_, far)) => line_meets_arc(far, arc),
        (ContourEdge::Arc(first), ContourEdge::Arc(second)) => {
            let (Ok(first), Ok(second)) = (resolve(first), resolve(second)) else { return true };
            let ((ax, ay), (bx, by)) = (first.center(), second.center());
            let (dx, dy) = (bx - ax, by - ay);
            let distance = dx.hypot(dy);
            let (r, s) = (first.radius(), second.radius());
            if distance <= SAME_CIRCLE_NM && (r - s).abs() <= SAME_CIRCLE_NM {
                if first.direction() == second.direction() {
                    // Both run on from the corner until a full turn. Arcs that share both corners
                    // make up one turn, which centres a nanometre apart can measure as slightly more.
                    let full_turn = corners.iter().any(|at| *at != corner);
                    return !full_turn && first.sweep() + second.sweep() > std::f64::consts::TAU + 1e-6;
                }
                if distance == 0. {
                    return true; // The second arc runs straight back along the first.
                }
                // Centres are whole nanometres, so distinct circles lie at least one apart and
                // meet at no more than two points, found below.
            }
            if distance > r + s + TOUCH_NM || distance < (r - s).abs() - TOUCH_NM {
                return false; // The circles lie apart, or one inside the other.
            }
            // They meet at two points mirrored over the line of centres, or touch on it.
            let along = ((distance + (r - s) * (r + s) / distance) / 2.).clamp(-r, r);
            let aside = ((r - along) * (r + along)).sqrt();
            [-aside, aside].into_iter().any(|aside| {
                let at = (ax + (along * dx - aside * dy) / distance, ay + (along * dy + aside * dx) / distance);
                apart(at) && on_arc(&first, at) && on_arc(&second, at)
            })
        }
    }
}

/// The area a closed loop of straight edges encloses, whichever way it runs. Each edge counts
/// from its start to the next edge's start, so an arc counts as its chord; callers pass the
/// straight loops of [`Outline::long_boundaries`]. Coordinates are taken from the first corner,
/// which keeps the products small on boards drawn far from the origin.
fn straight_loop_area_nm2(edges: &[pcbcraft_geometry::planar::Edge]) -> f64 {
    use pcbcraft_geometry::planar::Edge;
    let starts: Vec<[f64; 2]> = edges
        .iter()
        .map(|edge| match edge {
            Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => *start_nm,
        })
        .collect();
    let Some(&[ox, oy]) = starts.first() else { return 0. };
    let doubled: f64 = starts.iter().zip(starts.iter().cycle().skip(1)).map(|(a, b)| (a[0] - ox) * (b[1] - oy) - (b[0] - ox) * (a[1] - oy)).sum();
    doubled.abs() / 2.
}

/// Whether two closed contours cross, touch or share any boundary point. Only edges that reach
/// the other contour's bounds are compared, so contours far apart, or a small cut-out well
/// inside the outer contour, cost little.
fn contours_meet(a: &OutlineContour, b: &OutlineContour) -> bool {
    if !bounds_meet(a.bounds, b.bounds) {
        return false;
    }
    let b_edges: Vec<_> = b.edges.iter().copied().filter(|edge| bounds_meet(edge.bounds(), a.bounds)).collect();
    a.edges.iter().copied().filter(|edge| bounds_meet(edge.bounds(), b.bounds)).any(|u| b_edges.iter().any(|&v| contour_edges_meet(u, v)))
}

/// Check for extra contact between edges, allowing only their intended shared vertices.
fn extra_contact(u: ContourEdge, v: ContourEdge, shared: &[Point]) -> bool {
    if !bounds_meet(u.bounds(), v.bounds()) {
        return false;
    }
    match (u, v) {
        (ContourEdge::Line(a, b), ContourEdge::Line(c, d)) => {
            if shared.is_empty() {
                courtyard::segments_meet(a, b, c, d)
            } else {
                // Two straight segments meeting at their endpoints can only have extra
                // contact if they overlap, in which case a non-shared endpoint lies on both.
                [(a, c, d), (b, c, d), (c, a, b), (d, a, b)].into_iter().any(|(p, x, y)| !shared.contains(&p) && point_on_segment(p, x, y))
            }
        }
        (ContourEdge::Line(a, b), ContourEdge::Arc(arc)) | (ContourEdge::Arc(arc), ContourEdge::Line(a, b)) => {
            segment_meets_arc_except(a, b, arc, shared)
        }
        (ContourEdge::Arc(a), ContourEdge::Arc(b)) if shared.is_empty() => arcs_meet(a, b),
        (ContourEdge::Arc(a), ContourEdge::Arc(b)) => arcs_meet_except(a, b, shared),
    }
}

/// Locate both edges on the board even if joining the selection reversed their order.
pub(super) fn outline_contact(reason: String, a: Point, b: Point) -> String {
    format!("{reason}; edge starts (nm): ({}, {}) and ({}, {})", a.x_nm, a.y_nm, b.x_nm, b.y_nm)
}

/// Validate an explicit replacement without changing DRC's treatment of existing drawings.
/// Input rings are already structurally validated. Require one simple outer contour;
/// every other simple contour must be strictly inside it, and outside every other cut-out.
/// With disjoint boundaries, testing any vertex suffices to decide containment.
pub(super) fn validate_selected_outline(drawings: &[Drawing]) -> Result<(), String> {
    // Use the same exact line/arc ray predicate even for all-line input. This does not
    // change the legacy DRC convention on existing drawings.
    let contours: Vec<_> = drawings.iter().map(|d| OutlineContour::from_edges(drawing_edges(d), true)).collect();
    let mut depth = vec![0; contours.len()];
    for (i, contour) in contours.iter().enumerate() {
        let count = contour.edges.len();
        for (j, &a) in contour.edges.iter().enumerate() {
            for (k, &b) in contour.edges.iter().enumerate().skip(j + 1) {
                let mut shared = [a.start(); 2];
                let mut n = 0;
                if j == 0 && k + 1 == count {
                    n = 1;
                }
                if k == j + 1 {
                    shared[n] = b.start();
                    n += 1;
                }
                if extra_contact(a, b, &shared[..n]) {
                    let reason = format!("outline loop {} crosses or overlaps itself at edges {} and {}", i + 1, j + 1, k + 1);
                    return Err(outline_contact(reason, a.start(), b.start()));
                }
            }
        }
        for (j, other) in contours.iter().enumerate().take(i) {
            if bounds_meet(contour.bounds, other.bounds) {
                for (k, &edge) in other.edges.iter().enumerate() {
                    if let Some(l) = contour.edges.iter().position(|&candidate| contour_edges_meet(edge, candidate)) {
                        let reason = format!("outline loops {} and {} cross, touch or overlap at edges {} and {}", j + 1, i + 1, k + 1, l + 1);
                        return Err(outline_contact(reason, edge.start(), contour.edges[l].start()));
                    }
                }
            }
            depth[i] += usize::from(in_contour(drawings[i].points[0], other));
            depth[j] += usize::from(in_contour(drawings[j].points[0], contour));
        }
    }
    if depth.iter().filter(|&&level| level == 0).count() != 1 {
        return Err("the selected graphics must form exactly one outer outline".into());
    }
    if depth.iter().any(|&level| level > 1) {
        return Err("an outline cut-out cannot enclose another cut-out".into());
    }
    Ok(())
}

/// The copper's smallest distance to any outline edge, and whether an edge enters its interior.
/// A contained edge can have gap zero even though it enters a pad's copper.
pub(super) fn edge_gap(edges: &[OutlineEdge], contour: &Contour) -> (f64, bool) {
    edges.iter().fold((f64::INFINITY, false), |(best, crosses), edge| {
        let (gap, penetrates) = edge.measure(contour);
        (best.min(gap), crosses || penetrates)
    })
}

/// Mark an edge finding between the copper and the edge that decides it: a crossing edge
/// before a merely near one, then the smallest gap, then drawing order. `None` without edges.
fn edge_marker(edges: &[OutlineEdge], contour: &Contour) -> Option<Point> {
    let (edge, _) = edges
        .iter()
        .map(|edge| (edge, edge.measure(contour)))
        .min_by(|(_, (a_gap, a_crosses)), (_, (b_gap, b_crosses))| b_crosses.cmp(a_crosses).then_with(|| a_gap.total_cmp(b_gap)))?;
    Some(match edge.arc {
        Some(arc) => contour.gap_midpoint_to_arc(arc),
        None => contour.gap_midpoint(&Contour::capsule(edge.start, edge.end, 0.)),
    })
}

/// Use the authored endpoints to locate off-board arc copper. Edge distances separately
/// catch any part of the sweep crossing the outline between those anchors.
fn outline_anchors(contour: &Contour) -> impl Iterator<Item = Point> + '_ {
    let arc = contour.arc_geometry();
    let vertices = if arc.is_none() { contour.vertices() } else { &[] };
    vertices.iter().copied().chain(arc.into_iter().flat_map(|arc| [arc.start_point(), arc.end_point()]))
}

impl Outline {
    /// Boundary intersections make an individual drawing unsuitable as a circular routing guide.
    pub(super) fn ambiguous_drawing(&self, drawing: Uuid) -> bool {
        self.ambiguous.iter().any(|(_, drawings)| drawings.contains(&drawing))
    }

    /// The outline edges [`Self::allows_copper`] measures one contour against: none when it
    /// answers without a scan, for a failed cut-out profile or no closed outline.
    pub(super) fn copper_scan_edges(&self) -> usize {
        if self.cutout_error.is_some() || self.polygons.is_empty() { 0 } else { self.edges.len() }
    }

    /// Closed outlines constrain copper placement and enforce the effective edge clearance.
    pub(super) fn allows_copper(&self, contour: &Contour, clearance_nm: i64) -> bool {
        if self.cutout_error.is_some() {
            return false;
        }
        if self.polygons.is_empty() {
            return true;
        }
        let (gap, crosses) = edge_gap(&self.edges, contour);
        !crosses && gap >= clearance_nm as f64 && self.contains(contour)
    }

    /// Group straight closed outline polygons whose boundaries meet, as used by the board
    /// containment test. Returns `None` when any closed outline contour has a curved arc edge.
    pub(super) fn closed_components(&self) -> Option<Vec<Vec<Vec<Point>>>> {
        if self.polygons.iter().any(|contour| contour.curved) {
            return None;
        }
        let mut components = vec![Vec::new(); self.component_count];
        for (polygon, &component) in self.polygons.iter().zip(&self.component) {
            components[component].push(polygon.edges.iter().map(|edge| edge.start()).collect());
        }
        Some(components)
    }

    /// The pieces of a board with a contour too long for [`Self::closed_material`], which takes up
    /// to 256 vertices. Joined footprint outline paths can be longer. `None` when every contour is
    /// short enough or one is curved; `closed_material` then gives the result or the reason.
    ///
    /// # Errors
    /// Refuses an outline whose cut-outs do not fit it, and contours that cross or touch.
    pub(super) fn long_boundaries(&self) -> Result<Option<Vec<pcbcraft_geometry::planar::Boundary>>, String> {
        use pcbcraft_geometry::{
            planar::{Boundary, Edge},
            substrate::{self, BoardPoint, OutlinePath},
        };
        let contours: Vec<_> = self.closed_components().into_iter().flatten().flatten().collect();
        if contours.iter().all(|points| points.len() <= 256) {
            return Ok(None);
        }
        if let Some((_, _, error)) = &self.cutout_error {
            return Err(error.clone());
        }
        let paths: Vec<_> = contours
            .iter()
            .map(|points| OutlinePath { points: points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect(), closed: true })
            .collect();
        let edges = |points: &[BoardPoint]| points.iter().map(|BoardPoint(at)| Edge::Line { start_nm: at.map(|nm| nm as f64) }).collect::<Vec<_>>();
        let pieces = substrate::outline_pieces(&paths).map_err(|error| error.to_string())?;
        Ok(Some(
            pieces.iter().map(|piece| Boundary { outer: edges(&piece.outer), holes: piece.holes.iter().map(|hole| edges(hole)).collect() }).collect(),
        ))
    }

    /// Resolve closed material and enclosed voids using the same even-odd rule as copper checks.
    pub(super) fn closed_material(&self) -> Result<(Regions, Regions), String> {
        use pcbcraft_geometry::planar::Operation;
        if let Some((_, _, error)) = &self.cutout_error {
            return Err(error.clone());
        }
        let Some(components) = self.closed_components() else {
            return Err("Planar board material does not support curved Board Outline drawings, including cut-outs.".into());
        };
        if components.len() < 2 {
            let parts = components
                .into_iter()
                .flatten()
                .map(|polygon| Regions::polygon(&polygon.iter().map(|p| [p.x_nm, p.y_nm]).collect::<Vec<_>>()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?;
            return Ok((Regions::union_all(&parts).map_err(|error| error.to_string())?, Regions::default()));
        }
        let component_regions = components
            .into_iter()
            .map(|component| {
                let regions = component
                    .into_iter()
                    .map(|polygon| Regions::polygon(&polygon.iter().map(|p| [p.x_nm, p.y_nm]).collect::<Vec<_>>()))
                    .collect::<Result<Vec<_>, _>>()?;
                Regions::union_all(&regions)
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let mut nested = Vec::with_capacity(component_regions.len());
        for (index, polygon) in component_regions.iter().enumerate() {
            let mut depth = 0;
            for (other, around) in component_regions.iter().enumerate() {
                if other != index && polygon.boolean(around, Operation::Difference).map_err(|error| error.to_string())?.is_empty() {
                    depth += 1;
                }
            }
            nested.push((depth, polygon));
        }
        if nested.iter().all(|(depth, _)| depth % 2 == 0) {
            return Ok((Regions::union_all(&component_regions).map_err(|error| error.to_string())?, Regions::default()));
        }
        // Shallowest first, so each drawing adds board or removes it inside the ones around it.
        nested.sort_by_key(|(depth, _)| *depth);
        let mut board = Regions::union_all(&[]).map_err(|error| error.to_string())?;
        for (depth, polygon) in &nested {
            let operation = if depth % 2 == 0 { Operation::Union } else { Operation::Difference };
            board = board.boolean(polygon, operation).map_err(|error| error.to_string())?;
        }
        let holes = Regions::union_all(&component_regions)
            .map_err(|error| error.to_string())?
            .boolean(&board, Operation::Difference)
            .map_err(|error| error.to_string())?;
        Ok((board, holes))
    }

    /// The area of the board material in square nanometres, cut-outs removed. Straight outlines
    /// use [`Self::closed_material`], or [`Self::long_boundaries`] when a contour is too long for
    /// it. A curved outline is measured contour by contour along its true arcs, so it needs
    /// contours that neither meet each other nor cross themselves.
    ///
    /// # Errors
    ///
    /// A sentence saying why the area is not available: no closed outline, an outline that does
    /// not resolve, or curved contours that meet or cross.
    pub(super) fn material_area_nm2(&self) -> Result<f64, String> {
        if self.polygons.is_empty() && self.cutout_error.is_none() {
            return Err("The board has no closed Board Outline.".into());
        }
        if !self.polygons.iter().any(|contour| contour.curved) {
            if let Some(pieces) = self.long_boundaries()? {
                let piece = |boundary: &pcbcraft_geometry::planar::Boundary| {
                    straight_loop_area_nm2(&boundary.outer) - boundary.holes.iter().map(|hole| straight_loop_area_nm2(hole)).sum::<f64>()
                };
                return Ok(pieces.iter().map(piece).sum());
            }
            let (material, _) = self.closed_material()?;
            return material.area().map(|area| area.value_nm2).map_err(|error| error.to_string());
        }
        if let Some((_, _, error)) = &self.cutout_error {
            return Err(error.clone());
        }
        if self.component_count != self.polygons.len() {
            return Err("Curved Board Outline drawings meet, so their area is ambiguous.".into());
        }
        let mut total = 0.;
        for (index, contour) in self.polygons.iter().enumerate() {
            let area = contour.area_nm2().ok_or("A curved Board Outline drawing crosses itself.")?;
            let Some(start) = contour.edges.first().map(|edge| edge.start()) else { continue };
            let depth = self.polygons.iter().enumerate().filter(|(other, around)| *other != index && in_contour(start, around)).count();
            total += if depth % 2 == 0 { area } else { -area };
        }
        Ok(total)
    }

    /// Whether every core anchor of the copper lies on the board. A point is on the board when
    /// it lies inside an odd number of boundary-meeting components, so a disjoint contour
    /// nested inside the board stays a cut-out even when other contours overlap each other.
    pub(super) fn contains(&self, contour: &Contour) -> bool {
        self.cutout_error.is_none() && outline_anchors(contour).all(|point| self.on_board(point))
    }

    /// Even-odd parity of the boundary-meeting components containing `point`: whether it is on
    /// the board as DRC and fabrication see it. Only closed drawings count, so open outline paths
    /// never change the answer; with no closed drawing nothing is on the board.
    pub(super) fn on_board(&self, point: Point) -> bool {
        let mut seen = vec![false; self.component_count];
        let mut around = 0usize;
        for (polygon, &comp) in self.polygons.iter().zip(&self.component) {
            if !seen[comp] && in_contour(point, polygon) {
                seen[comp] = true;
                around += 1;
            }
        }
        around % 2 == 1
    }

    /// A marker point of copper that is off the board, and the closed drawings around the
    /// copper's first off-board core anchor, or `None` when every anchor is on the board. The
    /// list is empty when that anchor lies outside every closed contour; otherwise it lies inside
    /// a cut-out of the listed drawings. The marker is the first off-board anchor that is not on
    /// an outline edge, so copper starting on the outline is marked where it is outside; when
    /// every off-board anchor touches an edge, it is the first one.
    pub(super) fn off_board(&self, contour: &Contour) -> Option<(Point, Vec<Uuid>)> {
        let mut off = outline_anchors(contour).filter(|point| !self.on_board(*point));
        let point = off.next()?;
        let on_edge = |p: Point| {
            self.edges.iter().any(|edge| match edge.arc {
                Some(arc) => point_on_arc(p, arc),
                None => courtyard::segments_meet(p, p, edge.start, edge.end),
            })
        };
        let marker = std::iter::once(point).chain(off).find(|p| !on_edge(*p)).unwrap_or(point);
        let around =
            self.polygons.iter().zip(&self.drawings).filter(|(contour, _)| in_contour(point, contour)).map(|(_, drawing)| *drawing).collect();
        Some((marker, around))
    }

    /// The innermost closed drawing enclosing the copper's first off-board anchor when that
    /// anchor lies inside a cut-out, or `None` when every anchor is on the board or the first
    /// off-board anchor lies outside every closed contour. Nesting depth counts distinct
    /// enclosing components so meeting outer contours do not outrank a nested cut-out.
    fn innermost_cut_out(&self, contour: &Contour) -> Option<Uuid> {
        let point = outline_anchors(contour).find(|point| !self.on_board(*point))?;
        let enclosing: Vec<(usize, &OutlineContour, Uuid)> = self
            .polygons
            .iter()
            .zip(&self.drawings)
            .zip(&self.component)
            .filter(|((polygon, _), _)| in_contour(point, polygon))
            .map(|((polygon, drawing), &comp)| (comp, polygon, *drawing))
            .collect();
        enclosing
            .iter()
            .map(|&(comp, poly, drawing)| {
                let mut seen = vec![false; self.component_count];
                let mut depth = 0usize;
                for &(other_comp, outer, _) in &enclosing {
                    if other_comp != comp && !seen[other_comp] && poly.edges.first().is_some_and(|edge| in_contour(edge.start(), outer)) {
                        seen[other_comp] = true;
                        depth += 1;
                    }
                }
                (depth, drawing)
            })
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)))
            .map(|(_, drawing)| drawing)
    }

    /// Address the blocking drawing and the gap measured to its edge. For off-board copper use
    /// the nearest closed path (open paths cannot enclose copper); inside a cut-out restrict
    /// candidate edges to the innermost closed contour enclosing the off-board anchor, so copper
    /// that crosses both the cut-out and an outer contour still names the cut-out. Otherwise
    /// prefer crossing edges over merely near or touching ones. Break distance ties by drawing
    /// UUID.
    pub(super) fn blocking_edge(&self, contour: &Contour, outside: bool) -> Option<(Uuid, f64, bool)> {
        let target = if outside { self.innermost_cut_out(contour) } else { None };
        self.edges
            .iter()
            .filter(|edge| !outside || edge.closed)
            .filter(|edge| target.is_none_or(|drawing| edge.drawing == drawing))
            .map(|edge| {
                let (gap, crosses) = edge.measure(contour);
                (edge.drawing, gap, crosses)
            })
            .min_by(|a, b| edge_order(outside, a, b))
    }
}

impl BoardView<'_> {
    /// Collect Board Outline drawings shared by DRC and route planning. Open paths contribute
    /// edges only; closed drawings contribute a contour and their closing edge, preserving
    /// true circular-arc edges without chord approximation.
    pub(super) fn outline_edges(self) -> Outline {
        #[cfg(test)]
        OUTLINE_BUILDS.with(|count| count.set(count.get() + 1));
        let mut outline = self.authored_outline();
        let owned: Vec<_> = self.footprint_outline().collect();
        let cutout_error = self
            .resolve_profile(&mut outline, &owned)
            .err()
            .map(|error| (owned[0].points[0], owned.iter().map(|drawing| drawing.id).collect(), error));
        let mut polygons = Vec::new();
        let mut drawings = Vec::new();
        let mut edges = Vec::new();
        for drawing in &outline {
            let as_edge = |(start, end, arc)| OutlineEdge { drawing: drawing.id, closed: drawing.closed, start, end, arc };
            if drawing.closed {
                let path = drawing_edges(drawing).inspect(|&edge| edges.push(as_edge(edge)));
                polygons.push(OutlineContour::from_edges(path, !drawing.arcs.is_empty()));
                drawings.push(drawing.id);
            } else {
                edges.extend(drawing_edges(drawing).map(as_edge));
            }
        }
        let mut component = vec![usize::MAX; polygons.len()];
        let mut component_count = 0usize;
        let mut ambiguous = Vec::new();
        for start in 0..polygons.len() {
            if component[start] != usize::MAX {
                continue;
            }
            component[start] = component_count;
            let mut stack = vec![start];
            let mut members = Vec::new();
            while let Some(i) = stack.pop() {
                members.push(i);
                for (j, other) in polygons.iter().enumerate() {
                    if component[j] == usize::MAX && contours_meet(&polygons[i], other) {
                        component[j] = component_count;
                        stack.push(j);
                    }
                }
            }
            if members.len() > 1 {
                let mut pairs: Vec<(Uuid, Point)> = members
                    .into_iter()
                    .map(|idx| (drawings[idx], polygons[idx].edges.first().map(|edge| edge.start()).unwrap_or(Point { x_nm: 0, y_nm: 0 })))
                    .collect();
                pairs.sort_by_key(|(id, _)| *id);
                if let Some(&(_, at)) = pairs.first() {
                    let ids: Vec<Uuid> = pairs.into_iter().map(|(id, _)| id).collect();
                    ambiguous.push((at, ids));
                }
            }
            component_count += 1;
        }
        ambiguous.sort_by(|a, b| a.1.cmp(&b.1));
        Outline {
            drawn: !outline.is_empty(),
            polygons,
            drawings,
            component,
            component_count,
            ambiguous,
            edges,
            cutout_error,
            resolved_unions: std::sync::OnceLock::new(),
        }
    }
}

impl Session {
    /// Validate board, rules, page and optional `severities`, `kinds` and exact `nets` arrays
    /// without editing the design. Alternatives within each nonempty list are ORed; active
    /// lists must all match. `counts` and `total` cover matches before `offset`/`after` and
    /// `limit`. Supplying any list returns `filter` and the board-wide outcome in `overall`:
    /// `overall.total` may be nonzero even with zero matches. Omitting all lists preserves
    /// the v1 report, where `counts` and `total` already cover the entire board.
    pub fn check_design(&self, params: &Value) -> Result<Value, CommandError> {
        self.check_design_with_workers(params, super::parallel::default_worker_count())
    }

    /// [`Self::check_design`] using at most `workers` native threads (`0` requests available
    /// cores, capped at 16; WebAssembly always runs single-threaded). Read-only: changes nothing
    /// and leaves undo untouched.
    pub fn check_design_with_workers(&self, params: &Value, workers: usize) -> Result<Value, CommandError> {
        let (view, effective, page, filter) = self.design_check_inputs(params)?;
        Ok(json!(view.check_filtered(effective, page, filter, workers).0))
    }

    /// Refuse a design check's bad board address or rules without running the check, so the
    /// shared command path validates once and only the response builds the report.
    pub(crate) fn validate_design_check(&self, params: &Value) -> Result<(), CommandError> {
        self.design_check_inputs(params).map(drop)
    }

    /// The board view, rule overrides and listed page a design check reads, with the check's
    /// errors. The page fields are not rule overrides and are removed before rules resolve.
    fn design_check_inputs(&self, params: &Value) -> Result<(BoardView<'_>, super::rules::Effective, Page, Option<Filter>), CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        view.require_post_machining_support().map_err(CommandError::Unavailable)?;
        view.require_pad_group_geometry_support().map_err(CommandError::Unavailable)?;
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        let mut overrides = params.clone();
        if overrides.is_null() {
            overrides = json!({});
        }
        if let Some(fields) = overrides.as_object_mut() {
            for name in ["board", "offset", "after", "limit", "fingerprint", "fabrication_profile", "kinds", "nets", "severities"] {
                fields.remove(name);
            }
        }
        let page = Page::from_params(params)?;
        let mut effective = view.resolve_rules(&overrides)?;
        if let Some(document) = params.get("fabrication_profile") {
            let profile = capability::profile(document).map_err(|error| CommandError::InvalidParams(format!("fabrication_profile: {error}")))?;
            tighten_minimums(&mut effective, &profile);
            if view.authored_rules().is_some() {
                effective.values.validate_via_bounds().map_err(CommandError::InvalidParams)?;
            }
        }
        Ok((view, effective, page, Filter::from_params(params)?))
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
pub(crate) mod contour_tests;

#[cfg(test)]
pub(crate) mod short_tests;

#[cfg(test)]
mod jumper_tests;

#[cfg(test)]
mod hole_tests;

#[cfg(test)]
mod mask_bridge_tests;
#[cfg(test)]
mod mask_tests;
#[cfg(test)]
mod parallel_tests;
#[cfg(test)]
pub(crate) mod parallel_workers_tests;
#[cfg(test)]
mod profile_tests;

pub(super) mod courtyard;
pub(super) mod curved_outline;
mod holes;
pub(in crate::board) use holes::{drilled_holes, same_net as same_drill_net, violates as violates_drill_spacing};
mod mask;
mod mask_bridge;
pub(in crate::board) mod parallel;
pub(crate) mod placement;
pub(super) mod silkscreen;
/// Crossings take precedence on the board; outside, attribute by distance, then drawing ID.
fn edge_order(outside: bool, a: &(Uuid, f64, bool), b: &(Uuid, f64, bool)) -> std::cmp::Ordering {
    let crossing_priority = if outside { std::cmp::Ordering::Equal } else { b.2.cmp(&a.2) };
    crossing_priority.then_with(|| a.1.total_cmp(&b.1)).then_with(|| a.0.cmp(&b.0))
}

mod move_edge;
#[cfg(test)]
pub(super) use move_edge::EDGE_VISITS;
pub(super) use move_edge::MoveEdge;
mod move_outline;
pub(super) use move_outline::MoveOutline;
#[cfg(test)]
pub(super) use move_outline::{RELEASED as MOVE_OUTLINE_RELEASED, STEPS as MOVE_OUTLINE_STEPS};

mod job;
pub use job::{CheckJob, CheckProgress, CheckSource, CompletedCheck};

pub mod capability;

/// Apply only the profile entries that correspond to hard design-rule minimums. Each minimum
/// the profile raises is also recorded in `below_profile` with the looser value and its source.
fn tighten_minimums(effective: &mut super::rules::Effective, profile: &super::fabrication_profile::FabricationProfile) {
    use capability::{Limit, Wanted};
    let rules = &mut effective.values;
    for (field, minimum, entry) in [
        ("clearance_nm", &mut rules.clearance_nm, Limit::CopperSpacing),
        ("min_track_width_nm", &mut rules.min_track_width_nm, Limit::TraceWidth),
        ("edge_clearance_nm", &mut rules.edge_clearance_nm, Limit::CopperToEdge),
        ("min_via_diameter_nm", &mut rules.min_via_diameter_nm, Limit::ViaLand),
        ("min_annular_ring_nm", &mut rules.min_annular_ring_nm, Limit::AnnularRing),
    ] {
        if let Some(Wanted::Length(limit)) = entry.of(profile)
            && limit > *minimum
        {
            let rule_source = effective.sources.get(field).cloned().unwrap_or(super::rules::Source::Builtin);
            effective.below_profile.push(super::rules::BelowProfile {
                field: field.into(),
                rule_nm: *minimum,
                rule_source,
                profile_nm: limit,
                profile: profile.id,
                revision: profile.revision,
                entry,
            });
            *minimum = limit;
            effective
                .sources
                .insert(field.into(), super::rules::Source::FabricationProfile { profile: profile.id, revision: profile.revision, entry });
        }
    }
}

pub mod dirty;
pub use dirty::{ChangeKind, DirtyRegion, EditDelta, ObjectChange, RegionFootprint};

mod incremental_copper;
pub use incremental_copper::CopperCheck;

mod incremental_placement;
pub use incremental_placement::{PlacementCheck, PlacementReuse};

#[cfg(test)]
mod live_equivalence_tests;
