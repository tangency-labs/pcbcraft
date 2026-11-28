//! Geometric proximity of through stitching vias at explicit straight-route transitions.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use uuid::Uuid;

use super::super::{
    fill::Fill,
    impedance::Profile,
    track::{Track, Via},
    view::BoardView,
};
use crate::Point;

const MAX_SCANNED_ISLANDS: usize = 4096;
const MAX_SCANNED_CONTACTS: usize = 262_144;
type PlanesByNet = BTreeMap<Uuid, BTreeSet<Uuid>>;
type PlaneContacts = BTreeMap<(Uuid, Uuid), BTreeSet<usize>>;

/// A usable layer mapping declares at least one plane and binds every declared plane to an active UUID.
fn planes(view: BoardView<'_>, profile: &Profile, signal: Uuid) -> Option<PlanesByNet> {
    let mapping = profile.layers.iter().find(|mapping| mapping.signal == signal)?;
    let mut result = PlanesByNet::new();
    let references = [(mapping.reference_above, mapping.reference_above_net), (mapping.reference_below, mapping.reference_below_net)];
    for (layer, net) in references {
        if let Some(layer) = layer {
            let net = net.filter(|net| view.zone_net_state(*net) == "active")?;
            result.entry(net).or_default().insert(layer);
        }
    }
    (!result.is_empty()).then_some(result)
}

/// Read the direct same-net contact indices retained by the current fill, not its merged islands.
/// A merged island can join indirectly through other vias, which says nothing about this stitch.
fn contacts(fill: &Fill, planes: &mut PlaneContacts, via_count: usize) -> Result<(), &'static str> {
    // The fill preserves the geometry-node index space in its member partition:
    // lands, then straight tracks, then through vias (no arcs). Mechanical holes never become contacts.
    let first_via = fill.members.iter().map(Vec::len).sum::<usize>().checked_sub(via_count).ok_or("Invalid fill topology.")?;
    let mut islands = 0;
    let mut remaining_contacts = MAX_SCANNED_CONTACTS;
    for zone in &fill.zones {
        let Some(indices) = planes.get_mut(&(zone.net, zone.layer)) else { continue };
        islands += zone.islands.len();
        if islands > MAX_SCANNED_ISLANDS {
            return Err("Return-via distance exceeds the supported island scan limit.");
        }
        for island in &zone.islands {
            remaining_contacts =
                remaining_contacts.checked_sub(island.contacts.len()).ok_or("Return-via distance exceeds the supported contact scan limit.")?;
            indices.extend(island.contacts.iter().filter_map(|node| node.checked_sub(first_via).filter(|index| *index < via_count)));
        }
    }
    Ok(())
}

/// Enumerate centered straight-route layer changes at either end of the selected track.
/// An endpoint with several coincident through vias is ambiguous, not a passing transition.
fn transitions<'a>(view: BoardView<'a>, track: &Track) -> Result<Vec<(&'a Via, Uuid)>, &'static str> {
    let mut transitions = Vec::new();
    for endpoint in [track.start, track.end] {
        let mut at = view.vias().iter().filter(|via| via.at == endpoint);
        let Some(via) = at.next() else { continue };
        if at.next().is_some() {
            return Err("More than one through via occupies a signal endpoint.");
        }
        let other_layers: BTreeSet<_> = view
            .tracks()
            .iter()
            .filter(|other| other.layer != track.layer && (other.start == endpoint || other.end == endpoint))
            .map(|other| other.layer)
            .collect();
        transitions.extend(other_layers.into_iter().map(|layer| (via, layer)));
    }
    Ok(transitions)
}

/// Compare integer-nanometre center distances exactly before rounding a reported measurement.
fn distance_squared(a: Point, b: Point) -> u128 {
    u128::from(a.x_nm.abs_diff(b.x_nm)).pow(2) + u128::from(a.y_nm.abs_diff(b.y_nm)).pow(2)
}

/// Report the nearest through via directly touching the expected fill on every involved plane.
/// Candidate order breaks equal-distance ties by UUID; at the limit the check passes.
fn measure(view: BoardView<'_>, signal: &Via, net: Uuid, layers: &BTreeSet<Uuid>, contacts: &PlaneContacts, limit_nm: i64) -> Value {
    let nearest = layers
        .iter()
        .map(|layer| &contacts[&(net, *layer)])
        .min_by_key(|indices| indices.len())
        .into_iter()
        .flatten()
        .copied()
        .filter(|i| layers.iter().all(|layer| contacts[&(net, *layer)].contains(i)))
        .filter_map(|i| view.vias().get(i))
        .filter(|via| via.id != signal.id && via.net_assignment.is_none_or(|address| address.net == net && view.via_net_state(address) == "active"))
        .map(|via| (distance_squared(signal.at, via.at), via.id, via.at))
        .min_by_key(|candidate| (candidate.0, candidate.1));
    let (nearest_via, finding) = match nearest {
        None => (Value::Null, json!("no_return_via")),
        Some((squared, id, at)) => (
            json!({"id":id,"at":at,"distance_nm":(squared as f64).sqrt().round() as i64}),
            if squared > (limit_nm as u128).pow(2) { json!("beyond_limit") } else { Value::Null },
        ),
    };
    json!({"expected_net":net,"reference_layers":layers,"nearest_via":nearest_via,"finding":finding})
}

/// Use current fill only, with no refill, geometry rebuild, edit or electrical-model inference.
/// If a net retains all the same reference planes across a transition, no stitch is required for it.
pub(super) fn inspect(view: BoardView<'_>, fill: &Fill, track: &Track, profile: &Profile, limit_nm: i64) -> Value {
    let unavailable = |message: &str| json!({"state":"unavailable","limit_nm":limit_nm,"message":message});
    let transitions = match transitions(view, track) {
        Ok(transitions) => transitions,
        Err(message) => return unavailable(message),
    };
    if transitions.is_empty() {
        return json!({"state":"evaluated","limit_nm":limit_nm,"transitions":[]});
    }
    let source = planes(view, profile, track.layer);
    let prepared: Vec<_> = transitions.into_iter().map(|(via, layer)| (via, layer, planes(view, profile, layer))).collect();
    let mut plane_contacts = PlaneContacts::new();
    if let Some(source) = &source {
        for (_, _, target) in &prepared {
            if let Some(target) = target.as_ref().filter(|target| source.keys().eq(target.keys())) {
                for (net, from) in source {
                    let to = &target[net];
                    if from != to {
                        plane_contacts.extend(from.union(to).map(|layer| ((*net, *layer), BTreeSet::new())));
                    }
                }
            }
        }
    }
    if !plane_contacts.is_empty()
        && let Err(message) = contacts(fill, &mut plane_contacts, view.vias().len())
    {
        return unavailable(message);
    }
    let rows: Vec<_> = prepared
        .into_iter()
        .map(|(via, layer, target)| {
            let result = match (&source, target) {
                (Some(source), Some(target)) if source.keys().eq(target.keys()) => {
                    let checks: Vec<_> = source
                        .iter()
                        .filter_map(|(net, from)| {
                            let to = &target[net];
                            (from != to).then(|| measure(view, via, *net, &from.union(to).copied().collect(), &plane_contacts, limit_nm))
                        })
                        .collect();
                    if checks.is_empty() { json!({"state":"no_plane_change"}) } else { json!({"state":"measured","checks":checks}) }
                }
                (Some(_), Some(_)) => {
                    json!({"state":"unsupported_model","message":"Reference net sets differ; stitching-capacitor paths are not modeled."})
                }
                _ => json!({"state":"unavailable","message":"Both signal layers need fully bound active reference mappings."}),
            };
            json!({"signal_via":via.id,"at":via.at,"to_signal_layer":layer,"result":result})
        })
        .collect();
    json!({"state":"evaluated","limit_nm":limit_nm,"transitions":rows})
}
