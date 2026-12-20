//! Resolve a schematic bus by name or label ID to its board-side member connections and pads.
//!
//! Selection is read-only and preserves written bus order (ascending or descending). Returned
//! airwire endpoints keep `at` coordinates so callers can orient start and end sides consistently,
//! then project each chosen endpoint to `{footprint, pad}` (dropping `at`) for
//! [`crate::ROUTE_BUNDLE`]. Members without a matched board counterpart stay in the list with an
//! explicit status and are never silently dropped.

use super::{
    ratsnest::Endpoint,
    view::{BoardView, NetCounterpart},
};
use crate::{CommandError, Project, Session, SheetTarget, net_labels::Style, schematic::Point};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Resolve a schematic bus to its board connections (airwires) and pads in written bus order.
pub const RESOLVE_BUS: &str = "pcb.resolve_bus_connections";

/// Correspondence status of one bus member between the schematic sheet and accepted board state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberStatus {
    /// Matched to an accepted board net in this snapshot.
    Matched,
    /// Present in the schematic, awaiting a reviewed board update to reconcile membership.
    PendingUpdate,
    /// Present in the schematic without a supported board counterpart (for example no board-eligible terminal).
    Unavailable,
    /// No same-sheet contact on the bus's sheet gives this member a schematic net.
    NoNet,
}

/// One end of an unrouted board connection (airwire), with coordinates for choosing and orienting
/// endpoints before projecting `{footprint, pad}` for [`crate::ROUTE_BUNDLE`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConnectionEndpoint {
    pub footprint: String,
    pub pad: String,
    pub at: Point,
}

/// One unrouted board airwire belonging to a resolved bus member net.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BusConnection {
    pub from: ConnectionEndpoint,
    pub to: ConnectionEndpoint,
}

/// One physical board pad belonging to a resolved bus member net.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BusPad {
    pub footprint: String,
    pub pad: String,
}

/// Resolution result for one member of a schematic bus, in written bus order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BusMember {
    pub name: String,
    pub schematic_net: Option<String>,
    pub board_net: Option<usize>,
    pub status: MemberStatus,
    pub connections: Vec<BusConnection>,
    pub pads: Vec<BusPad>,
}

/// Ordered member connections and pads resolved for one schematic bus on a board snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BusConnections {
    pub members: Vec<BusMember>,
    pub connection_count: usize,
}

/// Selector for [`RESOLVE_BUS`]: either by bus name (with optional sheet) or by `(sheet, label)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BusTarget {
    ByName { name: String, sheet: Option<Uuid> },
    ByLabel { sheet: Uuid, label: u64 },
}

/// JSON Schema for the `bus` parameter of [`RESOLVE_BUS`].
pub(crate) fn target_schema() -> Value {
    let uuid = json!({"type": "string", "format": "uuid"});
    json!({"oneOf": [
        {
            "type": "object",
            "additionalProperties": false,
            "required": ["name"],
            "properties": {
                "name": {"type": "string", "minLength": 1, "maxLength": crate::MAX_NAME},
                "sheet": uuid
            }
        },
        {
            "type": "object",
            "additionalProperties": false,
            "required": ["sheet", "label"],
            "properties": {
                "sheet": uuid,
                "label": {"type": "string", "pattern": "^net-label-[1-9][0-9]*$"}
            }
        }
    ]})
}

/// Parse and validate the `bus` selector against [`target_schema`].
pub(crate) fn parse_target(value: &Value) -> Result<BusTarget, &'static str> {
    let error = "must be `{name, sheet?}` or `{sheet, label}`";
    let Some(object) = value.as_object() else {
        return Err(error);
    };
    if let Some(name_value) = object.get("name") {
        if object.keys().any(|key| key != "name" && key != "sheet") {
            return Err(error);
        }
        let Some(name) = name_value.as_str().filter(|text| !text.is_empty() && text.chars().count() <= crate::MAX_NAME) else {
            return Err("must give a non-empty bus name (1–200 characters)");
        };
        let sheet = match object.get("sheet") {
            None => None,
            Some(sheet_value) => {
                let Some(id) = sheet_value.as_str().and_then(|text| Uuid::parse_str(text).ok()) else {
                    return Err("must give a valid sheet UUID");
                };
                Some(id)
            }
        };
        return Ok(BusTarget::ByName { name: name.to_owned(), sheet });
    }
    if let Some(label_value) = object.get("label") {
        if object.len() != 2 || !object.contains_key("sheet") {
            return Err(error);
        }
        let Some(sheet) = object.get("sheet").and_then(Value::as_str).and_then(|text| Uuid::parse_str(text).ok()) else {
            return Err("must give a valid sheet UUID");
        };
        let Some(label) = label_value.as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "net-label-")) else {
            return Err("must identify a net label (`net-label-N`)");
        };
        return Ok(BusTarget::ByLabel { sheet, label });
    }
    Err(error)
}

/// Validate a `bus` parameter for [`crate::ParamKind::BusSelectionTarget`].
pub(crate) fn validate_target(value: &Value) -> Result<(), &'static str> {
    parse_target(value).map(|_| ())
}

fn endpoint_from(endpoint: &Endpoint) -> ConnectionEndpoint {
    ConnectionEndpoint { footprint: endpoint.footprint.clone(), pad: endpoint.pad.number.as_str().to_owned(), at: endpoint.position }
}

fn pad_sort_key(pad: &BusPad) -> (u64, &str, &str) {
    let numeric = pad.footprint.strip_prefix("footprint-").and_then(|digits| digits.parse::<u64>().ok()).unwrap_or(u64::MAX);
    (numeric, pad.footprint.as_str(), pad.pad.as_str())
}

impl Project {
    /// Locate one schematic `Style::Bus` label by name (with optional sheet) or by `(sheet, label)`.
    /// Returns `(sheet_target, label_object_id, label_name)` without mutating the project.
    pub(crate) fn resolve_bus_label(&self, target: &BusTarget) -> Result<(SheetTarget, String, String), CommandError> {
        match target {
            BusTarget::ByLabel { sheet, label } => {
                let sheet_target = self
                    .sheets()
                    .find(|info| info.target.id() == *sheet)
                    .map(|info| info.target)
                    .ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
                let projected = self.for_sheet(sheet_target).ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
                let found = projected
                    .net_labels()
                    .iter()
                    .find(|item| item.id == *label)
                    .ok_or_else(|| CommandError::NotFound("unknown net label on this sheet".into()))?;
                if found.style != Style::Bus {
                    return Err(CommandError::InvalidParams("the requested net label is not a bus".into()));
                }
                Ok((sheet_target, found.object_id(), found.name.clone()))
            }
            BusTarget::ByName { name, sheet: Some(sheet) } => {
                let sheet_info =
                    self.sheets().find(|info| info.target.id() == *sheet).ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
                let projected = self.for_sheet(sheet_info.target).ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
                let found = projected
                    .net_labels()
                    .iter()
                    .find(|item| item.style == Style::Bus && item.name == *name)
                    .ok_or_else(|| CommandError::NotFound(format!("no bus label named `{name}` on sheet {}", sheet_info.name)))?;
                Ok((sheet_info.target, found.object_id(), found.name.clone()))
            }
            BusTarget::ByName { name, sheet: None } => {
                let mut matches = Vec::new();
                for info in self.sheets() {
                    if let Some(projected) = self.for_sheet(info.target)
                        && let Some(found) = projected.net_labels().iter().find(|item| item.style == Style::Bus && item.name == *name)
                    {
                        matches.push((info.target, info.name.to_owned(), found.object_id(), found.name.clone()));
                    }
                }
                match matches.as_slice() {
                    [] => Err(CommandError::NotFound(format!("no bus label named `{name}`"))),
                    [(sheet_target, _, label_id, label_name)] => Ok((*sheet_target, label_id.clone(), label_name.clone())),
                    many => {
                        let names: Vec<&str> = many.iter().map(|(_, sheet_name, _, _)| sheet_name.as_str()).collect();
                        Err(CommandError::InvalidParams(format!("bus `{name}` appears on sheets {}; give `sheet`", names.join(", "))))
                    }
                }
            }
        }
    }
}

impl BoardView<'_> {
    /// Resolve `members` (in written bus order) from `sheet_project` (a [`Project::for_sheet`]
    /// projection of this board's snapshot) onto accepted board nets, airwires and pads.
    ///
    /// Propagates ratsnest errors (such as missing accepted connectivity or teardrops).
    pub fn bus_connections(self, sheet_project: &Project, members: &[String]) -> Result<BusConnections, String> {
        let ratsnest = self.ratsnest()?;
        let counterparts = self.net_counterparts();
        let graph = sheet_project.borrowed_electrical_connectivity();

        let mut airwires_by_net: BTreeMap<usize, Vec<BusConnection>> = BTreeMap::new();
        for line in &ratsnest.lines {
            airwires_by_net.entry(line.net).or_default().push(BusConnection { from: endpoint_from(&line.from), to: endpoint_from(&line.to) });
        }

        let mut resolved_rows: Vec<(String, Option<String>, Option<usize>, MemberStatus)> = Vec::with_capacity(members.len());
        let mut matched_nets: BTreeSet<usize> = BTreeSet::new();
        for member in members {
            let Some(schematic_index) = sheet_project.member_contact(member).and_then(|end| graph.overview_net_index(end)) else {
                resolved_rows.push((member.clone(), None, None, MemberStatus::NoNet));
                continue;
            };
            let schematic_net = Some(graph.net_name(schematic_index));
            match counterparts.schematic_to_board(schematic_index) {
                NetCounterpart::Matched(board_net) => {
                    matched_nets.insert(board_net);
                    resolved_rows.push((member.clone(), schematic_net, Some(board_net), MemberStatus::Matched));
                }
                NetCounterpart::PendingUpdate => {
                    resolved_rows.push((member.clone(), schematic_net, None, MemberStatus::PendingUpdate));
                }
                NetCounterpart::Unavailable => {
                    resolved_rows.push((member.clone(), schematic_net, None, MemberStatus::Unavailable));
                }
            }
        }

        let mut pads_by_net: BTreeMap<usize, Vec<BusPad>> = BTreeMap::new();
        if !matched_nets.is_empty() {
            for footprint in self.footprints_for_copper() {
                for pad in footprint.pads {
                    if let Some(net) = pad.net_membership
                        && matched_nets.contains(&net)
                    {
                        pads_by_net.entry(net).or_default().push(BusPad { footprint: footprint.id.clone(), pad: pad.number });
                    }
                }
            }
            for pads in pads_by_net.values_mut() {
                pads.sort_by(|a, b| pad_sort_key(a).cmp(&pad_sort_key(b)));
                pads.dedup();
            }
        }

        let mut connection_count = 0usize;
        let members = resolved_rows
            .into_iter()
            .map(|(name, schematic_net, board_net, status)| {
                let connections = board_net.and_then(|net| airwires_by_net.get(&net).cloned()).unwrap_or_default();
                let pads = board_net.and_then(|net| pads_by_net.get(&net).cloned()).unwrap_or_default();
                connection_count += connections.len();
                BusMember { name, schematic_net, board_net, status, connections, pads }
            })
            .collect();

        Ok(BusConnections { members, connection_count })
    }
}

impl Session {
    /// Answer [`RESOLVE_BUS`] without changing revision, history or saved bytes.
    pub(crate) fn resolve_bus_connections(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let bus_target = parse_target(&params["bus"]).map_err(|message| CommandError::InvalidParams(format!("`bus` {message}")))?;
        let (sheet_target, label_id, label_name) = project.resolve_bus_label(&bus_target)?;
        let members = crate::net_labels::bus::members(&label_name).map_err(CommandError::InvalidParams)?;
        let sheet_project = project.for_sheet(sheet_target).ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
        let resolved = view.bus_connections(&sheet_project, &members).map_err(CommandError::Unavailable)?;
        Ok(json!({
            "board": target.board,
            "revision": self.revision(),
            "bus": {
                "name": label_name,
                "sheet": sheet_target.id(),
                "label": label_id,
            },
            "members": resolved.members,
            "connection_count": resolved.connection_count,
        }))
    }
}

#[cfg(test)]
mod tests;
