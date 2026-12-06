//! Read-only object filtering over an explicitly addressed board snapshot.

use super::{
    setup::LayerPurpose,
    via_nets::Memberships,
    view::{BoardTarget, BoardView},
};
use crate::{
    Project, Session,
    query::{self, Comparison, Expression, ExpressionKind, ParseError, Predicate, TextField},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, Weak},
};
use uuid::Uuid;

/// Routed copper kinds understood by this evaluator. Page order is not part of this type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum ObjectKind {
    Track,
    Arc,
    Via,
}

/// A matching object's authored identity, never a name or result position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ObjectMatch {
    pub kind: ObjectKind,
    pub id: Uuid,
}

/// A complete result from one addressed revision. This is not authority to edit a board.
#[derive(Debug)]
pub struct Matches {
    board: BoardTarget,
    revision: u64,
    pub objects: Vec<ObjectMatch>,
    snapshot: Weak<Project>,
    session: Weak<()>,
}

impl Matches {
    /// The explicitly addressed physical board and owning project.
    pub fn board(&self) -> BoardTarget {
        self.board
    }

    /// The runtime revision that supplied the matching identities.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Reject another session, a reopened project or a stale or replaced snapshot. Keeping a
    /// result does not pin old project contents or an undo entry in memory.
    pub fn is_current(&self, session: &Session) -> bool {
        self.revision == session.revision()
            && self.session.ptr_eq(&Arc::downgrade(&session.clearance_identity))
            && session.snapshot().is_some_and(|snapshot| self.snapshot.ptr_eq(&Arc::downgrade(&snapshot)))
    }
}

/// A query refusal. Semantic offsets are zero-based UTF-8 bytes at the predicate span's start.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    Syntax(ParseError),
    UnknownBoard,
    UnknownValue { field: TextField, value: String, offset: usize },
    AmbiguousValue { field: TextField, value: String, offset: usize },
    UnsupportedPredicate { offset: usize },
    UnsupportedGeometry,
    UnsupportedTeardrops,
}

impl fmt::Display for Error {
    /// Include original source position for syntax and predicate errors, not board identity errors.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(error) => fmt::Display::fmt(error, f),
            Self::UnknownBoard => f.write_str("The addressed board is not open in this session."),
            Self::UnknownValue { field, value, offset } => write!(f, "byte {offset}: unknown {field:?} value {value:?}"),
            Self::AmbiguousValue { field, value, offset } => write!(f, "byte {offset}: ambiguous {field:?} value {value:?}"),
            Self::UnsupportedPredicate { offset } => write!(f, "byte {offset}: predicate is not supported for routed copper"),
            Self::UnsupportedGeometry => f.write_str("board contains unsupported or invalid circular copper geometry"),
            Self::UnsupportedTeardrops => f.write_str(super::teardrop::UNSUPPORTED),
        }
    }
}

impl std::error::Error for Error {}

impl Session {
    /// Filter the addressed board's routed copper (straight tracks, circular arcs and through vias)
    /// without edits, selection changes or history. Accepts bounded query text rather than a
    /// caller-constructed tree. Unknown or ambiguous values and unsupported predicates refuse the
    /// whole request, even on an empty board. A board with teardrops or invalid circular copper
    /// refuses the request instead of returning partial rows.
    pub fn query_board_objects(&self, target: BoardTarget, text: &str) -> Result<Matches, Error> {
        let syntax = query::parse(text).map_err(Error::Syntax)?;
        let snapshot = self.snapshot().ok_or(Error::UnknownBoard)?;
        let board = snapshot.board_view(target).ok_or(Error::UnknownBoard)?;
        let bound = bind_board_query(board, &syntax.expression)?;
        let membership = match bound.intent {
            Some(intent) if !board.tracks().is_empty() || !board.arc_tracks().is_empty() || !board.vias().is_empty() => {
                board.copper_query_memberships(&intent).map_err(|_| Error::UnsupportedGeometry)?
            }
            _ => {
                for arc in board.arc_tracks() {
                    super::arc::geometry::ArcGeometry::from_track(arc).map_err(|_| Error::UnsupportedGeometry)?;
                }
                BTreeMap::new()
            }
        };
        let tracks = board.tracks().iter().map(|track| Row {
            object: ObjectMatch { kind: ObjectKind::Track, id: track.id },
            layers: std::slice::from_ref(&track.layer),
            net: membership.get(&track.id).copied(),
        });
        let arcs = board.arc_tracks().iter().map(|arc| Row {
            object: ObjectMatch { kind: ObjectKind::Arc, id: arc.id },
            layers: std::slice::from_ref(&arc.layer),
            net: membership.get(&arc.id).copied(),
        });
        let vias = board.vias().iter().map(|via| Row {
            object: ObjectMatch { kind: ObjectKind::Via, id: via.id },
            layers: &bound.copper_layers,
            net: membership.get(&via.id).copied(),
        });
        Ok(Matches {
            board: target,
            revision: self.revision(),
            objects: matching(&bound.predicate, tracks.chain(arcs).chain(vias)),
            snapshot: Arc::downgrade(&snapshot),
            session: Arc::downgrade(&self.clearance_identity),
        })
    }
}

/// A parsed board query bound to one immutable board view, ready for synchronous or
/// step-budgeted evaluation against linear copper.
pub(super) struct BoundQuery {
    pub(super) predicate: Filter,
    pub(super) copper_layers: Vec<Uuid>,
    pub(super) intent: Option<Memberships>,
}

/// Bind query values to the addressed snapshot before scanning any copper objects.
pub(super) fn bind_board_query(board: BoardView<'_>, expression: &Expression) -> Result<BoundQuery, Error> {
    let layers = board.layers();
    let mut context = Context { board, layers: Catalog::default(), nets: None };
    for layer in &layers {
        context.layers.insert(layer.name.clone(), layer.id);
    }
    let predicate = context.bind(expression)?;
    board.require_no_teardrops().map_err(|_| Error::UnsupportedTeardrops)?;
    let copper_layers = layers.iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
    Ok(BoundQuery { predicate, copper_layers, intent: context.nets.map(|(_, intent)| intent) })
}

/// A name can alias one identity but must not silently choose between distinct identities.
struct Catalog<Id>(BTreeMap<String, Option<Id>>);

impl<Id> Default for Catalog<Id> {
    /// Start with no named identities.
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<Id: Copy + Eq> Catalog<Id> {
    /// Multiple sightings of the same name and identity are harmless; collisions stay ambiguous.
    fn insert(&mut self, name: String, id: Id) {
        self.0
            .entry(name)
            .and_modify(|entry| {
                if *entry != Some(id) {
                    *entry = None;
                }
            })
            .or_insert(Some(id));
    }

    /// Resolve a case-sensitive label, without using it to compare physical membership.
    fn resolve(&self, field: TextField, value: &str, offset: usize) -> Result<Id, Error> {
        match self.0.get(value) {
            Some(Some(id)) => Ok(*id),
            Some(None) => Err(Error::AmbiguousValue { field, value: value.to_owned(), offset }),
            None => Err(Error::UnknownValue { field, value: value.to_owned(), offset }),
        }
    }
}

struct Context<'a> {
    board: BoardView<'a>,
    layers: Catalog<Uuid>,
    nets: Option<(Catalog<usize>, Memberships)>,
}

impl Context<'_> {
    /// Resolve all branches before scanning any objects. The original string never drives
    /// comparison against an object's display labels; only resolved identities do.
    fn bind(&mut self, expr: &Expression) -> Result<Filter, Error> {
        let offset = expr.span.start;
        Ok(match &expr.kind {
            ExpressionKind::Constant(value) => Filter::Constant(*value),
            ExpressionKind::Not(child) => Filter::Not(Box::new(self.bind(child)?)),
            ExpressionKind::And(children) => Filter::All(children.iter().map(|child| self.bind(child)).collect::<Result<_, _>>()?),
            ExpressionKind::Or(children) => Filter::Any(children.iter().map(|child| self.bind(child)).collect::<Result<_, _>>()?),
            ExpressionKind::Predicate(Predicate::Text { field, comparison, value }) => {
                let positive = match field {
                    TextField::Kind => Filter::Kind(match value.as_str() {
                        "track" => ObjectKind::Track,
                        "arc" => ObjectKind::Arc,
                        "via" => ObjectKind::Via,
                        _ => return Err(Error::UnknownValue { field: *field, value: value.clone(), offset }),
                    }),
                    TextField::Layer => Filter::Layer(self.layers.resolve(*field, value, offset)?),
                    TextField::Net => {
                        let (catalog, _) = self.nets.get_or_insert_with(|| net_catalog(self.board));
                        Filter::Net(catalog.resolve(*field, value, offset)?)
                    }
                    _ => return Err(Error::UnsupportedPredicate { offset }),
                };
                match comparison {
                    Comparison::Equal => positive,
                    Comparison::NotEqual => Filter::Not(Box::new(positive)),
                    _ => return Err(Error::UnsupportedPredicate { offset }),
                }
            }
            ExpressionKind::Predicate(_) => return Err(Error::UnsupportedPredicate { offset }),
        })
    }
}

/// Resolve accepted display names and aliases to snapshot memberships. Without an accepted
/// baseline the same snapshot electrical graph as the copper resolver supplies names. Active
/// explicit via intent can also name memberships for islands with no accepted pads.
fn net_catalog(board: BoardView<'_>) -> (Catalog<usize>, Memberships) {
    let project = board.project();
    let mut catalog = Catalog::default();
    if let Some(baseline) = &project.board.baseline {
        for (id, net) in baseline.nets.iter().enumerate() {
            if let Some(name) = baseline.resolved_net_name(id) {
                catalog.insert(name, id);
            }
            for name in &net.names {
                catalog.insert(name.clone(), id);
            }
        }
    } else {
        let graph = project.borrowed_electrical_connectivity();
        for id in 0..graph.nets.len() {
            if let Some(name) = graph.borrowed_net_name(id) {
                catalog.insert(name.to_owned(), id);
            }
            for name in graph.net_names(id) {
                catalog.insert(name.clone(), id);
            }
        }
    }
    for (member, name) in project.board.local_nets.names() {
        catalog.insert(name, member);
    }
    let referenced: BTreeSet<_> = board
        .vias()
        .iter()
        .filter_map(|via| via.net_assignment.filter(|address| board.via_net_state(*address) == "active").map(|address| address.net))
        .collect();
    let intent = project.board_intent_memberships_with_aliases(|net, member, name, aliases| {
        if referenced.contains(&net) {
            if let Some(name) = name {
                catalog.insert(name.to_owned(), member);
            }
            for alias in aliases {
                catalog.insert(alias.clone(), member);
            }
        }
    });
    (catalog, intent)
}

/// A typed projection, separate from board geometry and independent of object names.
pub(super) struct Row<'a> {
    pub(super) object: ObjectMatch,
    pub(super) layers: &'a [Uuid],
    pub(super) net: Option<usize>,
}

pub(super) enum Filter {
    Constant(bool),
    Kind(ObjectKind),
    Layer(Uuid),
    Net(usize),
    Not(Box<Filter>),
    All(Vec<Filter>),
    Any(Vec<Filter>),
}

/// Iterative continuation frame for step-budgeted predicate evaluation.
enum EvalFrame<'a> {
    Not,
    All { children: &'a [Filter], next: usize },
    Any { children: &'a [Filter], next: usize },
}

impl Filter {
    /// Evaluate bounded boolean syntax; a missing membership never matches positive net equality.
    fn matches(&self, row: &Row<'_>) -> bool {
        match self {
            Self::Constant(value) => *value,
            Self::Kind(kind) => row.object.kind == *kind,
            Self::Layer(layer) => row.layers.contains(layer),
            Self::Net(net) => row.net == Some(*net),
            Self::Not(child) => !child.matches(row),
            Self::All(children) => children.iter().all(|child| child.matches(row)),
            Self::Any(children) => children.iter().any(|child| child.matches(row)),
        }
    }

    /// Evaluate the same boolean predicate iteratively, yielding one work unit per visited node
    /// so wide flat conjunctions or disjunctions over large boards stay bounded and cancellable.
    pub(super) async fn matches_async(&self, row: &Row<'_>) -> bool {
        let mut stack = Vec::new();
        let mut current = self;
        loop {
            super::work::yield_unit().await;
            let mut value = match current {
                Self::Constant(value) => *value,
                Self::Kind(kind) => row.object.kind == *kind,
                Self::Layer(layer) => row.layers.contains(layer),
                Self::Net(net) => row.net == Some(*net),
                Self::Not(child) => {
                    stack.push(EvalFrame::Not);
                    current = child;
                    continue;
                }
                Self::All(children) => match children.first() {
                    Some(first) => {
                        stack.push(EvalFrame::All { children, next: 1 });
                        current = first;
                        continue;
                    }
                    None => true,
                },
                Self::Any(children) => match children.first() {
                    Some(first) => {
                        stack.push(EvalFrame::Any { children, next: 1 });
                        current = first;
                        continue;
                    }
                    None => false,
                },
            };
            let mut next_node = None;
            while let Some(frame) = stack.pop() {
                match frame {
                    EvalFrame::Not => value = !value,
                    EvalFrame::All { children, next } => {
                        if value && let Some(child) = children.get(next) {
                            stack.push(EvalFrame::All { children, next: next + 1 });
                            next_node = Some(child);
                            break;
                        }
                    }
                    EvalFrame::Any { children, next } => {
                        if !value && let Some(child) = children.get(next) {
                            stack.push(EvalFrame::Any { children, next: next + 1 });
                            next_node = Some(child);
                            break;
                        }
                    }
                }
            }
            match next_node {
                Some(child) => current = child,
                None => return value,
            }
        }
    }
}

/// Keep only matching authored identities; at most one output per input object.
fn matching<'a>(filter: &Filter, rows: impl Iterator<Item = Row<'a>>) -> Vec<ObjectMatch> {
    rows.filter_map(|row| filter.matches(&row).then_some(row.object)).collect()
}

#[cfg(test)]
mod tests;
