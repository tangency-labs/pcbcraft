//! Which wire ends survive cleanup, resolved only for the ends cleanup asks about, so a drag
//! frame on a large sheet does not count the degree of every end before it starts.

use crate::schematic::{Wire, WireEndpoint};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

/// Ends counted one by one before the whole degree table is built once.
const SINGLE_COUNTS: usize = 32;

/// Pins, original free ends, marked ends and real branches as of the edit's start, plus the
/// ends protected or released since. At the start every end that is not a degree-two
/// junction is protected, and so is every no-connect marked end.
pub(super) struct Protected {
    wires: Arc<Vec<Wire>>,
    marked: Arc<BTreeSet<u64>>,
    added: HashSet<WireEndpoint>,
    removed: HashSet<WireEndpoint>,
    degree: RefCell<Degree>,
}

/// Start degrees counted so far: single ends, then the whole table.
#[derive(Default)]
struct Degree {
    counted: HashMap<WireEndpoint, usize>,
    all: Option<HashMap<WireEndpoint, usize>>,
}

impl Protected {
    /// Capture the start state; nothing is counted yet.
    pub(super) fn new(wires: Arc<Vec<Wire>>, marked: Arc<BTreeSet<u64>>) -> Self {
        Self { wires, marked, added: HashSet::new(), removed: HashSet::new(), degree: RefCell::default() }
    }

    /// The number of start wire ends at this identity (a wire joining it to itself counts twice).
    fn start_degree(&self, end: WireEndpoint) -> usize {
        let mut degree = self.degree.borrow_mut();
        if let Some(all) = &degree.all {
            return all.get(&end).copied().unwrap_or(0);
        }
        if let Some(&count) = degree.counted.get(&end) {
            return count;
        }
        let ends = self.wires.iter().flat_map(|wire| wire.endpoints);
        if degree.counted.len() < SINGLE_COUNTS {
            let count = ends.filter(|&other| other == end).count();
            degree.counted.insert(end, count);
            return count;
        }
        let mut all = HashMap::with_capacity(2 * self.wires.len());
        for other in ends {
            *all.entry(other).or_insert(0) += 1;
        }
        let count = all.get(&end).copied().unwrap_or(0);
        degree.all = Some(all);
        count
    }

    /// Whether `end` was protected at the edit's start, ignoring later `insert` and `remove`:
    /// a no-connect marked junction always is; any other end is when the start wires reach it
    /// and it is not a junction with exactly two start wire ends. Degrees come from the start
    /// wire list captured by `new`, never from the candidate's live wires.
    fn at_start(&self, end: WireEndpoint) -> bool {
        if let WireEndpoint::Junction(id) = end
            && self.marked.contains(&id)
        {
            return true;
        }
        let degree = self.start_degree(end);
        degree > 0 && (degree != 2 || !matches!(end, WireEndpoint::Junction(_)))
    }

    /// Whether `end` is protected now: an explicit `insert` wins, an explicit `remove` releases
    /// it, and otherwise its start-snapshot membership (`at_start`) decides. Live wire degree is
    /// never consulted, so an end that becomes a branch during the edit is protected only when
    /// inserted.
    pub(super) fn contains(&self, end: &WireEndpoint) -> bool {
        self.added.contains(end) || (!self.removed.contains(end) && self.at_start(*end))
    }

    /// Protect `end` explicitly, overriding both its start membership and any earlier release.
    pub(super) fn insert(&mut self, end: WireEndpoint) {
        self.removed.remove(&end);
        self.added.insert(end);
    }

    /// Release an end; true when it was protected.
    pub(super) fn remove(&mut self, end: &WireEndpoint) -> bool {
        let was = self.contains(end);
        self.added.remove(end);
        self.removed.insert(*end);
        was
    }
}
