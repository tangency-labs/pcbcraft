//! Board objects that share chosen properties with one object.
//!
//! [`Candidates::capture`] reads one board snapshot once: every object of the subject's kind with
//! its properties. A caller can then try property sets without reading the board again. Nothing
//! here selects or edits; an owner applies the returned IDs through its own selection or command.

use super::{
    class_rules::NetRules,
    clipboard::BoardSelection,
    view::{BoardTarget, BoardView},
};
use crate::{CommandError, Session};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// List the objects that share the named properties with one track, arc, via or footprint.
pub const FIND_MATCHING: &str = "pcb.find_matching_objects";

/// What is compared. Objects of different kinds never match; straight tracks and arcs are one
/// kind, because one route uses both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Track,
    Via,
    Footprint,
}

/// A property two objects can share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Property {
    Net,
    NetClass,
    Layer,
    Width,
    Diameter,
    Drill,
    Footprint,
    Value,
    Side,
}

impl Property {
    /// Every property, in the order an object lists them.
    pub const ALL: [Self; 9] =
        [Self::Net, Self::NetClass, Self::Layer, Self::Width, Self::Diameter, Self::Drill, Self::Footprint, Self::Value, Self::Side];

    /// The command spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Net => "net",
            Self::NetClass => "net_class",
            Self::Layer => "layer",
            Self::Width => "width",
            Self::Diameter => "diameter",
            Self::Drill => "drill",
            Self::Footprint => "footprint",
            Self::Value => "value",
            Self::Side => "side",
        }
    }

    /// Read the command spelling; anything else is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|property| property.as_str() == text)
    }
}

/// A property's value as it is compared. Nets, classes, layers and footprints compare by identity,
/// so equal names never make two of them match.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Quality {
    /// Membership index of this snapshot.
    Net(usize),
    /// Every class assigned to the net; empty for a net without one.
    Classes(BTreeSet<Uuid>),
    Layer(Uuid),
    Nm(i64),
    Text(String),
    /// A footprint's library, or none for one without a library definition, and its definition in
    /// it. Placements pinned to different revisions of one definition still match.
    Footprint {
        library: Option<String>,
        definition: String,
    },
    Bottom(bool),
}

/// A property of the subject to show beside its choice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub property: Property,
    pub value: Shown,
}

/// A property's display value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Shown {
    /// A length in nanometres.
    Nm(i64),
    Text(String),
}

#[derive(Clone, Debug)]
enum ObjectId {
    Track(Uuid),
    Arc(Uuid),
    Via(Uuid),
    Footprint(String),
}

impl ObjectId {
    /// Whether `text` is this object's exact ID.
    fn is(&self, text: &str) -> bool {
        match self {
            Self::Track(id) | Self::Arc(id) | Self::Via(id) => Uuid::try_parse(text).is_ok_and(|text| text == *id),
            Self::Footprint(id) => id == text,
        }
    }

    /// Add this object to the set of its kind in `items`.
    fn insert_into(&self, items: &mut BoardSelection) {
        match self {
            Self::Track(id) => drop(items.tracks.insert(*id)),
            Self::Arc(id) => drop(items.arcs.insert(*id)),
            Self::Via(id) => drop(items.vias.insert(*id)),
            Self::Footprint(id) => drop(items.footprints.insert(id.clone())),
        }
    }

    /// Whether `items` holds this object in the set of its kind.
    fn is_in(&self, items: &BoardSelection) -> bool {
        match self {
            Self::Track(id) => items.tracks.contains(id),
            Self::Arc(id) => items.arcs.contains(id),
            Self::Via(id) => items.vias.contains(id),
            Self::Footprint(id) => items.footprints.contains(id),
        }
    }
}

struct Row {
    id: ObjectId,
    locked: bool,
    qualities: Vec<(Property, Quality)>,
}

impl Row {
    fn quality(&self, property: Property) -> Option<&Quality> {
        self.qualities.iter().find(|(known, _)| *known == property).map(|(_, quality)| quality)
    }
}

/// The objects that share the chosen properties, the subject included.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Matches {
    pub items: BoardSelection,
    /// How many of `items` are locked.
    pub locked: usize,
}

/// One object and everything of its kind on the same board snapshot.
pub struct Candidates {
    pub board: BoardTarget,
    pub kind: Kind,
    /// The subject's properties with their values, in [`Property::ALL`] order.
    pub offers: Vec<Offer>,
    /// Why the subject has no net to compare, when its kind has one.
    pub without_net: Option<String>,
    subject: Vec<(Property, Quality)>,
    rows: Vec<Row>,
}

impl Candidates {
    /// Read the properties of `object`, a track, arc or via UUID or a placed footprint's ID, and
    /// of every other object of its kind. Copper gets its net from the contacts of authored
    /// copper, never from a zone fill. Copper on no net, or joining several, has neither a net
    /// nor a net class; the same holds for all copper when the contacts cannot be resolved.
    pub fn capture(view: BoardView<'_>, object: &str) -> Result<Self, CommandError> {
        let kind = if view.vias().iter().any(|via| ObjectId::Via(via.id).is(object)) {
            Kind::Via
        } else if view
            .tracks()
            .iter()
            .map(|track| track.id)
            .chain(view.arc_tracks().iter().map(|arc| arc.id))
            .any(|id| ObjectId::Track(id).is(object))
        {
            Kind::Track
        } else if view.footprints().any(|footprint| footprint.id == object) {
            Kind::Footprint
        } else {
            return Err(CommandError::NotFound(format!("{object} is not a track, arc, via or footprint of this board.")));
        };
        let (rows, nets) = match kind {
            Kind::Footprint => (footprints(view), None),
            Kind::Track | Kind::Via => {
                let nets = Nets::capture(view);
                (copper(view, kind, nets.as_ref().ok()), Some(nets))
            }
        };
        let subject = rows.iter().find(|row| row.id.is(object)).map(|row| row.qualities.clone()).unwrap_or_default();
        let without_net = match &nets {
            Some(Err(reason)) => Some(reason.clone()),
            Some(Ok(_)) if !subject.iter().any(|(property, _)| *property == Property::Net) => Some("This copper is not on one net.".into()),
            _ => None,
        };
        let names = nets.and_then(Result::ok);
        let offers = subject.iter().map(|(property, quality)| Offer { property: *property, value: shown(view, names.as_ref(), quality) }).collect();
        Ok(Self { board: view.target, kind, offers, without_net, subject, rows })
    }

    /// Objects equal to the subject in every one of `properties`, only those in `within` when it
    /// is given. A property the subject does not have is refused, naming the ones it has.
    pub fn matching(&self, properties: &[Property], within: Option<&BoardSelection>) -> Result<Matches, CommandError> {
        let wanted = properties
            .iter()
            .map(|property| {
                self.subject.iter().find(|(known, _)| known == property).ok_or_else(|| {
                    let known = self.offers.iter().map(|offer| offer.property.as_str()).collect::<Vec<_>>().join(", ");
                    CommandError::InvalidParams(format!("The object has no {} to compare. It has: {known}.", property.as_str()))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut found = Matches::default();
        for row in &self.rows {
            if wanted.iter().all(|(property, quality)| row.quality(*property) == Some(quality)) && within.is_none_or(|items| row.id.is_in(items)) {
                row.id.insert_into(&mut found.items);
                found.locked += usize::from(row.locked);
            }
        }
        Ok(found)
    }
}

/// Net membership and class identities of one board's copper.
struct Nets {
    members: BTreeMap<Uuid, usize>,
    names: BTreeMap<usize, String>,
    /// `None` for a net whose classes could not be resolved.
    classes: BTreeMap<usize, Option<BTreeSet<Uuid>>>,
}

impl Nets {
    /// Resolve each copper object's one net, and the name and classes of every net found.
    fn capture(view: BoardView<'_>) -> Result<Self, String> {
        view.require_no_teardrops()?;
        let project = view.project();
        let intent = project.board_intent_memberships();
        let members = view.copper_query_memberships(&intent)?;
        let rules = NetRules::new(view, view.effective_rules());
        let graph = project.board.baseline.is_none().then(|| project.borrowed_electrical_connectivity());
        let (mut names, mut classes) = (BTreeMap::new(), BTreeMap::new());
        for member in members.values().copied().collect::<BTreeSet<_>>() {
            let accepted = || project.board.baseline.as_ref()?.net_name(member);
            let drawn = || Some(graph.as_ref()?.borrowed_net_name(member)?.to_owned());
            if let Some(name) = intent.names.get(&member).cloned().or_else(accepted).or_else(drawn) {
                names.insert(member, name);
            }
            let assigned = match &rules {
                Ok(Some(rules)) => rules
                    .resolve(project, &[member])
                    .ok()
                    .map(|applied| applied.map_or_else(BTreeSet::new, |applied| applied.bindings.iter().map(|binding| binding.class).collect())),
                Ok(None) => Some(BTreeSet::new()),
                Err(_) => None,
            };
            classes.insert(member, assigned);
        }
        Ok(Self { members, names, classes })
    }

    /// The net and class properties of one copper object; empty when it is not on one net.
    fn qualities(&self, id: Uuid) -> impl Iterator<Item = (Property, Quality)> + '_ {
        let member = self.members.get(&id).copied();
        let classes = member.and_then(|member| self.classes.get(&member)?.clone());
        member
            .map(|member| (Property::Net, Quality::Net(member)))
            .into_iter()
            .chain(classes.map(|classes| (Property::NetClass, Quality::Classes(classes))))
    }
}

/// Every via, or every straight track and arc, of the board.
fn copper(view: BoardView<'_>, kind: Kind, nets: Option<&Nets>) -> Vec<Row> {
    let row = |id: ObjectId, uuid: Uuid, locked: bool, own: [(Property, Quality); 2]| Row {
        id,
        locked,
        qualities: nets.into_iter().flat_map(|nets| nets.qualities(uuid)).chain(own).collect(),
    };
    let run = |layer: Uuid, width_nm: i64| [(Property::Layer, Quality::Layer(layer)), (Property::Width, Quality::Nm(width_nm))];
    if kind == Kind::Via {
        return view
            .vias()
            .iter()
            .map(|via| {
                let sizes = [(Property::Diameter, Quality::Nm(via.diameter_nm)), (Property::Drill, Quality::Nm(via.drill_nm))];
                row(ObjectId::Via(via.id), via.id, via.locked, sizes)
            })
            .collect();
    }
    let tracks = view.tracks().iter().map(|track| row(ObjectId::Track(track.id), track.id, track.locked, run(track.layer, track.width_nm)));
    let arcs = view.arc_tracks().iter().map(|arc| row(ObjectId::Arc(arc.id), arc.id, false, run(arc.layer, arc.width_nm)));
    tracks.chain(arcs).collect()
}

/// Every placed footprint. One without a value, such as a board-only placement, does not offer it.
fn footprints(view: BoardView<'_>) -> Vec<Row> {
    view.footprints()
        .map(|footprint| {
            let value = (!footprint.value.is_empty()).then(|| (Property::Value, Quality::Text(footprint.value.clone().into_owned())));
            let library = view.placement(&footprint.id).and_then(|placement| placement.library.clone());
            let definition = footprint.definition.clone().into_owned();
            Row {
                locked: footprint.locked,
                qualities: [(Property::Footprint, Quality::Footprint { library, definition })]
                    .into_iter()
                    .chain(value)
                    .chain([(Property::Side, Quality::Bottom(footprint.bottom))])
                    .collect(),
                id: ObjectId::Footprint(footprint.id),
            }
        })
        .collect()
}

/// The display value of one of the subject's properties.
fn shown(view: BoardView<'_>, nets: Option<&Nets>, quality: &Quality) -> Shown {
    let text = match quality {
        Quality::Nm(nm) => return Shown::Nm(*nm),
        Quality::Net(member) => nets.and_then(|nets| nets.names.get(member).cloned()).unwrap_or_else(|| "Unnamed net".into()),
        Quality::Classes(classes) if classes.is_empty() => "No class".into(),
        Quality::Classes(classes) => {
            classes.iter().map(|class| view.net_class_name(*class).unwrap_or("Unknown class")).collect::<Vec<_>>().join(", ")
        }
        Quality::Layer(id) => view.layers().iter().find(|layer| layer.id == *id).map_or_else(|| "Unknown layer".into(), |layer| layer.name.clone()),
        Quality::Text(text) | Quality::Footprint { definition: text, .. } => text.clone(),
        Quality::Bottom(bottom) => if *bottom { "Bottom" } else { "Top" }.into(),
    };
    Shown::Text(text)
}

impl Session {
    /// Answer [`FIND_MATCHING`] without changing anything. Without `properties` only the object's
    /// own properties are returned. `items` has the shape board edits take, so a caller can pass
    /// it on; `locked` counts the ones an edit would refuse.
    pub(crate) fn matching_objects(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let object = params["object"].as_str().ok_or_else(|| CommandError::InvalidParams("`object` must be a board object ID".into()))?;
        let within = params
            .get("within")
            .map(|items| BoardSelection::parse(items).ok_or_else(|| CommandError::InvalidParams("`within` must be a board selection".into())))
            .transpose()?;
        let candidates = Candidates::capture(view, object)?;
        let mut report = json!({"board": target, "object": object, "kind": candidates.kind, "available": candidates.offers});
        if let Some(reason) = &candidates.without_net {
            report["without_net"] = json!(reason);
        }
        if let Some(names) = params.get("properties").and_then(Value::as_array) {
            let properties = names
                .iter()
                .map(|name| name.as_str().and_then(Property::parse).ok_or_else(|| CommandError::InvalidParams("unknown property".into())))
                .collect::<Result<Vec<_>, _>>()?;
            let found = candidates.matching(&properties, within.as_ref())?;
            report["total"] = json!(found.items.len());
            report["locked"] = json!(found.locked);
            report["items"] = json!(found.items);
        }
        Ok(json!({"revision": self.revision(), "matching_objects": report}))
    }
}

#[cfg(test)]
mod tests;
