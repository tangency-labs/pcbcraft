//! Snapshot-owned picker indices and query pages, built in the shared cancellable queue.

use super::choice_label;
use crate::board_drc::jobs::Work;
use pcbcraft_engine::{Project, board::drc::CheckProgress, nets::PairChooserInterfaceIndex};
use std::{collections::BTreeMap, ops::Bound, sync::Arc};
use uuid::Uuid;

/// One rendered choice; result pages share the label with the immutable index.
pub(super) type Entry = (Uuid, Arc<str>);
/// The renderer needs at most 50 entries and one witness that results were truncated.
const PAGE_WINDOW: usize = 51;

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
pub(super) struct Index {
    pairs: OrderedRows,
    nets: OrderedRows,
    members: BTreeMap<Uuid, (bool, Arc<str>)>,
    pub(super) active_unpaired: usize,
}

impl Index {
    pub(super) fn label(&self, id: Uuid) -> Option<&str> {
        self.members.get(&id).map(|(_, label)| label.as_ref())
    }

    pub(super) fn active(&self, id: Uuid) -> bool {
        self.members.get(&id).is_some_and(|(active, _)| *active)
    }
}

/// One page per chooser, for a single query and selected relationship.
#[derive(Debug, Default)]
pub(super) struct Pages {
    pub(super) pairs: Vec<Entry>,
    pub(super) positive: Vec<Entry>,
    pub(super) negative: Vec<Entry>,
}

pub(super) enum Output {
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
        cursor: Option<Arc<str>>,
        in_nets: bool,
        pages: Pages,
    },
}

/// The native queue runs these phases off the editor thread. The browser runs bounded slices;
/// neither phase calls a graph builder or serializes project data.
pub(super) struct Job {
    phase: Option<Phase>,
    output: Option<Output>,
    visited: usize,
}

impl Job {
    /// Capture pairs and net identities incrementally without running a graph builder.
    pub(super) fn capture(project: Arc<Project>) -> Self {
        Self {
            phase: Some(Phase::Capture { project, index: Box::default(), claims: BTreeMap::new(), interfaces: None, row: 0 }),
            output: None,
            visited: 0,
        }
    }

    /// Canonicalize the search once. Unchanged key and selection reuse the completed pages.
    pub(super) fn filter(index: Arc<Index>, query: &str, selected: Option<Uuid>, retained: [Option<Uuid>; 2]) -> Self {
        let phase =
            Phase::Filter { index, query: query.trim().to_lowercase(), selected, retained, cursor: None, in_nets: false, pages: Pages::default() };
        Self { phase: Some(phase), output: None, visited: 0 }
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
                                index.nets.insert(entry.entry.1.clone(), entry);
                            }
                            *row += 1;
                        } else {
                            self.output = Some(Output::Index(Arc::from(std::mem::take(index))));
                            break;
                        }
                    }
                }
                Phase::Filter { index, query, selected, retained, cursor, in_nets, pages } => {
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
                        if row.folded.contains(query.as_str()) {
                            if *in_nets {
                                let free = row.active && (row.owner.is_none() || row.owner == *selected);
                                if pages.positive.len() < PAGE_WINDOW && (free || retained[0] == Some(row.entry.0)) {
                                    pages.positive.push(row.entry.clone());
                                }
                                if pages.negative.len() < PAGE_WINDOW && (free || retained[1] == Some(row.entry.0)) {
                                    pages.negative.push(row.entry.clone());
                                }
                            } else {
                                pages.pairs.push(row.entry.clone());
                            }
                        }
                    } else if *in_nets {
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
