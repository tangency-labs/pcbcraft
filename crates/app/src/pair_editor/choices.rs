//! Snapshot-owned picker indices and query pages, built in the shared cancellable queue.

use super::choice_label;
use crate::board_drc::jobs::Work;
use pcbcraft_engine::{Project, board::drc::CheckProgress, nets::PairChooserInterfaceIndex};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::Arc,
};
use uuid::Uuid;

/// One rendered choice; result pages share the label with the immutable index.
pub(crate) type Entry = (Uuid, Arc<str>);
/// The renderer shows at most this many entries of a page.
pub(crate) const VISIBLE: usize = 50;
/// The renderer needs at most [`VISIBLE`] entries and one witness that results were truncated.
const PAGE_WINDOW: usize = VISIBLE + 1;

#[derive(Debug)]
struct Row {
    entry: Entry,
    folded: String,
    active: bool,
    owner: Option<Uuid>,
}

impl Row {
    fn new(id: Uuid, name: &str, active: bool, owner: Option<Uuid>) -> Self {
        let label = choice_label(name, id);
        let folded = label.to_lowercase();
        Self { entry: (id, Arc::from(label)), folded, active, owner }
    }
}

type OrderedRows = BTreeMap<Arc<str>, Row>;

/// Built once per captured snapshot. Filtering does not recreate membership or fold labels.
#[derive(Debug, Default)]
pub(crate) struct Index {
    pairs: OrderedRows,
    nets: OrderedRows,
    members: BTreeMap<Uuid, (bool, Arc<str>)>,
    /// The registry's display name of each indexed net, without the UUID the chooser label adds.
    names: BTreeMap<Uuid, Arc<str>>,
    pub(crate) active_unpaired: usize,
}

impl Index {
    /// The chooser label of an indexed net, [`choice_label`]'s name and UUID, or `None` when the
    /// UUID was not indexed: a net neither active nor claimed by a pair, or an unknown UUID.
    pub(crate) fn label(&self, id: Uuid) -> Option<&str> {
        self.members.get(&id).map(|(_, label)| label.as_ref())
    }

    /// The net registry's display name of an indexed net, such as `CLK_P`, without the UUID
    /// [`Index::label`] adds; `None` for a UUID that was not indexed.
    pub(crate) fn name(&self, id: Uuid) -> Option<&str> {
        self.names.get(&id).map(AsRef::as_ref)
    }

    /// Whether an indexed net is active. `false` both for an indexed inactive net and for a
    /// UUID that was not indexed; use [`Index::label`] to tell the two apart.
    pub(crate) fn active(&self, id: Uuid) -> bool {
        self.members.get(&id).is_some_and(|(active, _)| *active)
    }
}

/// One page per chooser, for a single query and selected relationship.
#[derive(Debug, Default)]
pub(crate) struct Pages {
    pub(crate) pairs: Vec<Entry>,
    pub(crate) positive: Vec<Entry>,
    pub(crate) negative: Vec<Entry>,
}

pub(crate) enum Output {
    Index(Arc<Index>),
    Pages(Pages),
}

enum Phase {
    Capture {
        project: Arc<Project>,
        index: Box<Index>,
        claims: BTreeMap<Uuid, Uuid>,
        interfaces: Option<PairChooserInterfaceIndex>,
        row: usize,
    },
    Filter {
        index: Arc<Index>,
        query: String,
        selected: Option<Uuid>,
        retained: [Option<Uuid>; 2],
        /// Pairs and nets left out of every page before it is limited, such as those already
        /// chosen elsewhere in the form.
        excluded: BTreeSet<Uuid>,
        /// Per net chooser: its saved endpoint matches the query and is not on the page yet, so
        /// one visible slot stays reserved for it.
        reserved: [bool; 2],
        /// Per net chooser: the first alternative left out to keep that slot, appended as the
        /// truncation witness once the scan ends.
        overflow: [Option<Entry>; 2],
        cursor: Option<Arc<str>>,
        in_nets: bool,
        pages: Pages,
    },
}

/// The native queue runs these phases off the editor thread. The browser runs bounded slices;
/// neither phase calls a graph builder or serializes project data.
pub(crate) struct Job {
    phase: Option<Phase>,
    output: Option<Output>,
    visited: usize,
}

impl Job {
    /// Capture pairs and net identities incrementally without running a graph builder.
    pub(crate) fn capture(project: Arc<Project>) -> Self {
        Self {
            phase: Some(Phase::Capture { project, index: Box::default(), claims: BTreeMap::new(), interfaces: None, row: 0 }),
            output: None,
            visited: 0,
        }
    }

    /// Canonicalize the search once. Unchanged key and selection reuse the completed pages.
    /// A saved endpoint that matches the query always lands among the visible entries of its
    /// chooser, however many alternatives sort before it.
    pub(crate) fn filter(index: Arc<Index>, query: &str, selected: Option<Uuid>, retained: [Option<Uuid>; 2]) -> Self {
        let query = query.trim().to_lowercase();
        let reserved =
            retained.map(|id| id.and_then(|id| index.members.get(&id)).is_some_and(|(_, label)| label.to_lowercase().contains(query.as_str())));
        let phase = Phase::Filter {
            index,
            query,
            selected,
            retained,
            excluded: BTreeSet::new(),
            reserved,
            overflow: [None, None],
            cursor: None,
            in_nets: false,
            pages: Pages::default(),
        };
        Self { phase: Some(phase), output: None, visited: 0 }
    }

    /// Leave these pair and net UUIDs out of a filter's pages before they are limited, so the
    /// visible entries and the truncation witness count only the choices still offered. A
    /// capture job is unchanged.
    pub(crate) fn excluding(mut self, ids: BTreeSet<Uuid>) -> Self {
        if let Some(Phase::Filter { excluded, .. }) = self.phase.as_mut() {
            *excluded = ids;
        }
        self
    }
}

/// Continue the ordered traversal without rescanning its prefix on subsequent slices.
fn next<'a>(rows: &'a OrderedRows, cursor: Option<&str>) -> Option<(&'a Arc<str>, &'a Row)> {
    if let Some(cursor) = cursor { rows.range::<str, _>((Bound::Excluded(cursor), Bound::Unbounded)).next() } else { rows.first_key_value() }
}

impl Work for Job {
    type Output = Output;
    // Each queue belongs to one modal; its host checks source view, revision and exact project Arc.
    type Source = ();
    #[cfg(any(target_arch = "wasm32", test))]
    const BROWSER_BATCH: usize = 32;

    fn source(&self) -> &Self::Source {
        &()
    }

    fn progress(&self) -> CheckProgress {
        CheckProgress { stage: "Preparing pair choices", completed: self.visited, total: self.visited + usize::from(self.phase.is_some()) }
    }

    /// Charge one interface-index entry, identity, pair, or query candidate per unit of
    /// `budget`. When a warm snapshot needs its shared interface map for label or port names,
    /// warm that map incrementally within the same frame budget before reading the record.
    /// Ordered insertion builds display order incrementally without a final monolithic sort.
    fn step(&mut self, budget: usize) -> bool {
        let Some(phase) = self.phase.as_mut() else { return true };
        let mut remaining = budget;
        while remaining > 0 {
            match phase {
                Phase::Capture { project, index, claims, interfaces, row } => {
                    if let Some(builder) = interfaces.as_mut() {
                        let (used, ready) = project.step_pair_chooser_interface_index(builder, remaining);
                        self.visited += used;
                        remaining -= used;
                        if ready {
                            *interfaces = None;
                            continue;
                        }
                        break;
                    }
                    let pairs = project.differential_pairs();
                    if let Some(pair) = pairs.get(*row) {
                        self.visited += 1;
                        remaining -= 1;
                        let entry = Row::new(pair.id, &pair.name, false, None);
                        index.pairs.insert(entry.entry.1.clone(), entry);
                        claims.insert(pair.positive, pair.id);
                        claims.insert(pair.negative, pair.id);
                        *row += 1;
                    } else {
                        let record_index = *row - pairs.len();
                        if project.pair_chooser_identity_needs_interface_index(record_index) {
                            *interfaces = Some(PairChooserInterfaceIndex::default());
                            continue;
                        }
                        self.visited += 1;
                        remaining -= 1;
                        if let Some((id, active, label)) = project.pair_chooser_identity(record_index) {
                            let owner = claims.get(&id).copied();
                            if active || owner.is_some() {
                                let entry = Row::new(id, &label, active, owner);
                                index.active_unpaired += usize::from(active && owner.is_none());
                                index.members.insert(id, (active, entry.entry.1.clone()));
                                index.names.insert(id, Arc::from(label.as_str()));
                                index.nets.insert(entry.entry.1.clone(), entry);
                            }
                            *row += 1;
                        } else {
                            self.output = Some(Output::Index(Arc::from(std::mem::take(index))));
                            break;
                        }
                    }
                }
                Phase::Filter { index, query, selected, retained, excluded, reserved, overflow, cursor, in_nets, pages } => {
                    self.visited += 1;
                    remaining -= 1;
                    let window_full = if *in_nets {
                        pages.positive.len() == PAGE_WINDOW && pages.negative.len() == PAGE_WINDOW
                    } else {
                        pages.pairs.len() == PAGE_WINDOW
                    };
                    let rows = if *in_nets { &index.nets } else { &index.pairs };
                    if let Some((key, row)) = (!window_full).then(|| next(rows, cursor.as_deref())).flatten() {
                        *cursor = Some(key.clone());
                        if row.folded.contains(query.as_str()) && !excluded.contains(&row.entry.0) {
                            if *in_nets {
                                let free = row.active && (row.owner.is_none() || row.owner == *selected);
                                for (side, page) in [&mut pages.positive, &mut pages.negative].into_iter().enumerate() {
                                    if retained[side] == Some(row.entry.0) {
                                        reserved[side] = false;
                                        if page.len() < PAGE_WINDOW {
                                            page.push(row.entry.clone());
                                        }
                                    } else if free {
                                        // Alternatives fill every visible slot but the reserved one.
                                        let limit = if reserved[side] { VISIBLE - 1 } else { PAGE_WINDOW };
                                        if page.len() < limit {
                                            page.push(row.entry.clone());
                                        } else if reserved[side] && overflow[side].is_none() {
                                            overflow[side] = Some(row.entry.clone());
                                        }
                                    }
                                }
                            } else {
                                pages.pairs.push(row.entry.clone());
                            }
                        }
                    } else if *in_nets {
                        for (page, witness) in [&mut pages.positive, &mut pages.negative].into_iter().zip(overflow.iter_mut()) {
                            if page.len() < PAGE_WINDOW
                                && let Some(witness) = witness.take()
                            {
                                page.push(witness);
                            }
                        }
                        self.output = Some(Output::Pages(std::mem::take(pages)));
                        break;
                    } else {
                        *in_nets = true;
                        *cursor = None;
                    }
                }
            }
        }
        if self.output.is_some() {
            self.phase = None;
        }
        self.phase.is_none()
    }

    fn take_output(&mut self) -> Result<Option<Output>, String> {
        Ok(self.output.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Index `alternatives` active unpaired nets labeled `Alt NNN`, plus two saved endpoints of
    /// `pair` whose labels sort after every alternative.
    fn index(alternatives: u128, pair: Uuid) -> (Arc<Index>, [Uuid; 2]) {
        let mut index = Index::default();
        let mut add = |id: Uuid, name: &str, owner: Option<Uuid>| {
            let row = Row::new(id, name, true, owner);
            index.active_unpaired += usize::from(owner.is_none());
            index.members.insert(id, (true, row.entry.1.clone()));
            index.nets.insert(row.entry.1.clone(), row);
        };
        for n in 0..alternatives {
            add(Uuid::from_u128(n + 1), &format!("Alt {n:03}"), None);
        }
        let saved = [Uuid::from_u128(1 << 64), Uuid::from_u128((1 << 64) + 1)];
        add(saved[0], "Zz saved positive", Some(pair));
        add(saved[1], "Zz saved negative", Some(pair));
        (Arc::new(index), saved)
    }

    fn pages(index: Arc<Index>, query: &str, selected: Option<Uuid>, retained: [Option<Uuid>; 2]) -> Pages {
        let mut job = Job::filter(index, query, selected, retained);
        while !job.step(Job::BROWSER_BATCH) {}
        match job.take_output() {
            Ok(Some(Output::Pages(pages))) => pages,
            _ => panic!("filter yields pages"),
        }
    }

    fn visible(page: &[Entry]) -> Vec<Uuid> {
        page.iter().take(VISIBLE).map(|(id, _)| *id).collect()
    }

    /// With more alternatives than visible slots sorting before them, each saved endpoint is
    /// still visible in its chooser and the page still says it was truncated.
    #[test]
    fn saved_endpoints_keep_a_visible_slot() {
        let pair = Uuid::from_u128(u128::MAX);
        for alternatives in [VISIBLE as u128 - 1, VISIBLE as u128, VISIBLE as u128 + 1, 120] {
            let (index, saved) = index(alternatives, pair);
            let pages = pages(index, "", Some(pair), saved.map(Some));
            for (side, page) in [&pages.positive, &pages.negative].into_iter().enumerate() {
                assert!(visible(page).contains(&saved[side]), "{alternatives} alternatives, side {side}: {page:?}");
                assert!(page.len() <= PAGE_WINDOW);
                // Every alternative and both saved nets are choices on each side.
                assert_eq!(page.len() > VISIBLE, alternatives + 2 > VISIBLE as u128, "{alternatives} alternatives, side {side}");
            }
        }
    }

    /// Excluded nets are left out before the page is limited: with one more match than the
    /// visible slots and the first excluded, every remaining match is visible and nothing is
    /// marked truncated; without the exclusion the page is truncated.
    #[test]
    fn excluded_choices_do_not_count_toward_the_limit() {
        let (index, _) = index(VISIBLE as u128 + 1, Uuid::from_u128(u128::MAX));
        let first = Uuid::from_u128(1);
        let run = |excluded: BTreeSet<Uuid>| {
            let mut job = Job::filter(index.clone(), "alt", None, [None, None]).excluding(excluded);
            while !job.step(Job::BROWSER_BATCH) {}
            match job.take_output() {
                Ok(Some(Output::Pages(pages))) => pages,
                _ => panic!("filter yields pages"),
            }
        };
        let all = run(BTreeSet::new());
        assert_eq!(all.positive.len(), PAGE_WINDOW, "{} matches", VISIBLE + 1);
        let pages = run(BTreeSet::from([first]));
        assert_eq!(pages.positive.len(), VISIBLE, "nothing is hidden: {:?}", pages.positive);
        assert!(!pages.positive.iter().any(|(id, _)| *id == first));
    }

    /// Without a saved endpoint, or when the query filters it out, the page is the first
    /// matching rows in label order, as before.
    #[test]
    fn unsaved_or_filtered_endpoints_reserve_nothing() {
        let pair = Uuid::from_u128(u128::MAX);
        let (index, saved) = index(120, pair);
        let first: Vec<_> = (1..=PAGE_WINDOW as u128).map(Uuid::from_u128).collect();
        let fresh = pages(index.clone(), "", None, [None, None]);
        let filtered = pages(index, "alt", Some(pair), saved.map(Some));
        for page in [&fresh.positive, &fresh.negative, &filtered.positive, &filtered.negative] {
            assert_eq!(page.iter().map(|(id, _)| *id).collect::<Vec<_>>(), first);
        }
    }
}
