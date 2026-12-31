//! Design check of a planned copper edit against the board it was planned from.
//!
//! Planners check spacing as they go. Some findings only show on the whole board: copper joined
//! or cut by refilled zones, thermal spokes, solder-mask openings and long parallel runs. The gate
//! runs the ordinary design check on both boards and matches their findings one by one, so a
//! finding that goes away at one place never hides a new one at another.
use super::{
    Copper,
    host_fill::HostFill,
    straighten::{fill_before_and_after, has_active_zones},
};
use crate::{
    CommandError, Project,
    board::{
        drc::{CheckJob, Kind, Origin, Report, Violation},
        fill::{Fill, IslandComponent},
        view::BoardView,
        work::{Source, yield_unit},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

/// Checker work units spent between two yields.
const CHECK_BUDGET: usize = 256;

/// A finding the planned board has and the starting board lacks.
pub(super) struct NewFinding {
    /// Names this finding the same way on every planned board that shows it.
    pub(super) key: String,
    /// `None` when refilled zones would connect other pads and vias than now.
    pub(super) kind: Option<Kind>,
    /// The finding's own message, or what the refilled zones would do.
    pub(super) message: String,
    /// Names of the objects involved, zones first when a zone is the cause.
    pub(super) items: Vec<String>,
}

impl NewFinding {
    /// Why an edit with this finding is refused, opening with `subject`.
    pub(super) fn refusal(&self, subject: &str) -> CommandError {
        CommandError::InvalidParams(match self.kind {
            None => format!("{subject} would {}.", self.message),
            Some(_) => format!("{subject} would add a design check finding: {}", self.message),
        })
    }
}

/// Compares planned boards with one starting board, whose fill and report are made once.
pub(super) struct DesignGate<'a> {
    source: &'a Source,
    canceled: &'a AtomicBool,
    host: &'a HostFill,
    canceled_message: &'static str,
    /// Common names of tracks that an edit may replace with one another.
    aliases: BTreeMap<String, String>,
    fill: Option<Arc<Fill>>,
    baseline: Option<Report>,
}

impl<'a> DesignGate<'a> {
    /// Capture the starting board; nothing is calculated until the first comparison.
    pub(super) fn new(source: &'a Source, canceled: &'a AtomicBool, host: &'a HostFill, canceled_message: &'static str) -> Self {
        Self { source, canceled, host, canceled_message, aliases: BTreeMap::new(), fill: None, baseline: None }
    }

    /// Compare findings on these tracks by the names given here. For an edit that merges tracks,
    /// where a finding that stays can go by the ID of another track afterwards.
    pub(super) fn with_aliases(self, aliases: BTreeMap<String, String>) -> Self {
        Self { aliases, ..self }
    }

    /// What the design check finds on `next` and not on the starting board, changes of the
    /// connections through filled zones first.
    ///
    /// # Errors
    /// `InvalidParams` when the zones of the starting board cannot be filled, so there is nothing
    /// to compare with, `CapExceeded` for an unverifiable report and `Unavailable` on cancellation.
    pub(super) async fn new_findings(&mut self, next: &Arc<Project>) -> Result<Vec<NewFinding>, CommandError> {
        let (snapshot, target) = (&self.source.snapshot, self.source.target);
        let mut found = Vec::new();
        let mut filled = None;
        if has_active_zones(snapshot, target) {
            filled = fill_before_and_after(snapshot, target, next, &mut self.fill, self.canceled, self.host, self.canceled_message).await?;
            let Some(before) = &self.fill else {
                return Err(CommandError::InvalidParams(
                    "A copper zone on this board cannot be filled, so connections through filled zones cannot be checked.".into(),
                ));
            };
            let Some(after) = &filled else {
                found.push(NewFinding {
                    key: "zone fill".into(),
                    kind: Some(Kind::ZoneFillUnavailable),
                    message: "The copper zones could not be filled.".into(),
                    items: Vec::new(),
                });
                return Ok(found);
            };
            connection_changes(before, after, &mut found);
        }
        let before = match self.baseline.take() {
            Some(report) => report,
            None => self.report(snapshot.clone(), self.fill.clone()).await?,
        };
        let after = self.report(next.clone(), filled).await?;
        // Equal totals cannot certify a changed, unlisted tail. An unchanged fingerprint covers
        // the entire report, including findings outside the retained page.
        if after.total > after.violations.len() && after.fingerprint != before.fingerprint {
            return Err(CommandError::CapExceeded("Too many design findings to verify the changed board. Resolve existing findings first.".into()));
        }
        if let Some(view) = snapshot.board_view(target) {
            Names { view, aliases: &self.aliases }.added(&before, &after, &mut found);
        }
        self.baseline = Some(before);
        Ok(found)
    }

    /// The complete design check of one board with the fill already made for it.
    async fn report(&self, snapshot: Arc<Project>, fill: Option<Arc<Fill>>) -> Result<Report, CommandError> {
        let unavailable = || CommandError::Unavailable("Board unavailable.".into());
        let effective = snapshot.board_view(self.source.target).ok_or_else(unavailable)?.effective_rules();
        let source = Source { fill_authority: snapshot.fill_authority(), fill_slot_stamp: None, snapshot, effective, ..self.source.clone() };
        let mut job = CheckJob::planned(source, fill);
        while !job.step(CHECK_BUDGET) {
            yield_unit().await;
            if self.canceled.load(Ordering::Acquire) {
                return Err(CommandError::Unavailable(self.canceled_message.into()));
            }
        }
        job.take_report().ok_or_else(unavailable)
    }
}

/// Two pads or vias that share a copper island on one board and not on another.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Parted {
    pub(super) pair: [String; 2],
    /// Their island on the board that joins them.
    pub(super) island: usize,
}

/// Pads and vias that `joined` connects and `apart` does not, each paired with the first member of
/// its island. Island numbers of the two boards are never compared with each other.
pub(super) fn parted(joined: &Copper, apart: &Copper) -> Vec<Parted> {
    let pads = joined.pads.iter().map(|(pad, &island)| (format!("{}:{}", pad.0, pad.1), island, apart.pads.get(pad)));
    let vias = joined.vias.iter().map(|(via, &island)| (via.to_string(), island, apart.vias.get(via)));
    let mut first = BTreeMap::<usize, (String, Option<usize>)>::new();
    let mut found = Vec::new();
    for (name, island, other) in pads.chain(vias) {
        let (leader, expected) = first.entry(island).or_insert_with(|| (name.clone(), other.copied()));
        if other.is_none() || other != expected.as_ref() {
            found.push(Parted { pair: [leader.clone(), name], island });
        }
    }
    found
}

/// Report pads and vias that refilled zones would cut apart or join.
fn connection_changes(before: &Fill, after: &Fill, found: &mut Vec<NewFinding>) {
    let cases = [
        (parted(&before.copper, &after.copper), before, "cut", "disconnect copper joined by a filled zone"),
        (parted(&after.copper, &before.copper), after, "join", "connect previously separate copper through a filled zone"),
    ];
    for (changes, fill, key, message) in cases {
        for Parted { pair, island } in changes {
            // The browser's fills do not say which island a zone belongs to, so each may be it.
            let part = |index: usize, count: usize| {
                (0..count).any(|at| fill.island_component(index, at).is_none_or(|component| component == IslandComponent::Copper(island)))
            };
            let zones: BTreeSet<_> =
                fill.zones.iter().enumerate().filter(|(index, zone)| part(*index, zone.islands.len())).map(|(_, zone)| zone.id.to_string()).collect();
            found.push(NewFinding {
                key: format!("{key} {} {}", pair[0], pair[1]),
                kind: None,
                message: message.into(),
                items: zones.into_iter().chain(pair).collect(),
            });
        }
    }
}

/// What makes two findings the same one on two boards.
struct Identity {
    key: String,
    /// Members the finding may lose, but not gain, and still be the same.
    members: BTreeSet<String>,
    /// How far a parallel run goes; zero for other kinds.
    length_nm: i64,
}

impl Identity {
    /// Whether this finding is `old`, or less of it. Lengths are rounded to whole nanometres.
    fn continues(&self, old: &Self) -> bool {
        self.members.is_subset(&old.members) && self.length_nm <= old.length_nm
    }
}

/// Resolves the names in findings against the starting board.
struct Names<'a> {
    view: BoardView<'a>,
    aliases: &'a BTreeMap<String, String>,
}

impl Names<'_> {
    /// Whether an item is a track or a zone, which can be part of the same finding or not as widths
    /// and fills change. Pads, vias, holes and drawings stay as they are.
    fn is_loose(&self, item: &str) -> bool {
        Uuid::parse_str(item).is_ok_and(|id| self.layer(id).is_some() || self.view.zones().iter().any(|zone| zone.id == id))
    }

    /// The layer of a straight or circular track.
    fn layer(&self, id: Uuid) -> Option<Uuid> {
        let tracks = self.view.tracks();
        let straight = tracks.binary_search_by_key(&id, |track| track.id).ok().map(|at| tracks[at].layer);
        straight.or_else(|| self.view.arc_tracks().iter().find(|arc| arc.id == id).map(|arc| arc.layer))
    }

    /// What a finding is compared by. Two findings can only be the same one when their keys are
    /// equal. The key holds the kind, the parallel rule or solder-mask face the finding came from,
    /// the layer it was measured on, and names that depend on the kind:
    /// - an unrouted net: its nets, because the pads a missing line joins are a choice;
    /// - a parallel run: both nets and the layers of its tracks;
    /// - a short or solder-mask bridge: its pads, vias, holes and drawings, or all its items when it
    ///   has only tracks and zones;
    /// - a zone that misses a connection: the zone;
    /// - any other kind: all its items.
    ///
    /// All items of a parallel run, all nets and items of a short or bridge, and the other items of
    /// a zone finding are members: they may go but not be added. A parallel run may get shorter but
    /// not longer (see [`Identity::continues`]).
    /// Item names go through `aliases` first, so tracks that an edit merges or replaces compare
    /// equal. Pads and other fixed items, and the items of a zone finding, keep their own names.
    fn identity(&self, finding: &Violation) -> Identity {
        let nets = || finding.nets.iter().map(|net| net.net.to_string()).collect::<BTreeSet<_>>();
        let named = || finding.items.iter().map(|item| self.aliases.get(item).unwrap_or(item).clone()).collect::<BTreeSet<_>>();
        let (names, members) = match finding.kind {
            // Which pads an unrouted line joins is a choice; how many lines a net lacks is not.
            Kind::Unconnected if !finding.nets.is_empty() => (nets(), BTreeSet::new()),
            // One finding covers all of two nets on one layer or pair of layers.
            Kind::ParallelRun => {
                let layers = finding.items.iter().filter_map(|item| self.layer(Uuid::parse_str(item).ok()?));
                (nets().into_iter().chain(layers.map(|layer| layer.to_string())).collect(), named())
            }
            // A different opening or a newly exposed track is not the old bridge, even if the
            // nets are the same. Gloss may have renamed a surviving leg of the same copper.
            Kind::SolderMaskBridge | Kind::Short => {
                let fixed: BTreeSet<_> = finding.items.iter().filter(|item| !self.is_loose(item)).cloned().collect();
                let members = nets().into_iter().chain(named()).collect();
                (if fixed.is_empty() { named() } else { fixed }, members)
            }
            Kind::ZoneDisconnected => (finding.items.iter().take(1).cloned().collect(), finding.items.iter().skip(1).cloned().collect()),
            _ => (named(), BTreeSet::new()),
        };
        let rule = match finding.origin {
            Origin::Parallel(index) => index.to_string(),
            // A through-hole pad is open on both faces, so its name does not tell them apart.
            Origin::MaskFace(side) => format!("{side:?}"),
            _ => String::new(),
        };
        let layer = finding.measure.and_then(|measure| measure.layer).map(|layer| layer.to_string()).unwrap_or_default();
        let names = names.into_iter().collect::<Vec<_>>().join(" ");
        let length_nm = finding.measure.filter(|_| finding.kind == Kind::ParallelRun).map_or(0, |measure| measure.value);
        Identity { key: format!("{:?} {rule} {layer} {names}", finding.kind), members, length_nm }
    }

    /// Findings of `after` that continue none of `before`. Consume each match only once.
    fn added(&self, before: &Report, after: &Report, found: &mut Vec<NewFinding>) {
        let mut known = BTreeMap::<String, Vec<Identity>>::new();
        for finding in &before.violations {
            let identity = self.identity(finding);
            known.entry(identity.key.clone()).or_default().push(identity);
        }
        for finding in &after.violations {
            let identity = self.identity(finding);
            if let Some(old) = known.get_mut(&identity.key)
                && let Some(at) = old.iter().position(|old| identity.continues(old))
            {
                old.swap_remove(at);
            } else {
                found.push(NewFinding {
                    key: identity.key,
                    kind: Some(finding.kind),
                    message: finding.message.clone(),
                    items: finding.items.clone(),
                });
            }
        }
    }
}
