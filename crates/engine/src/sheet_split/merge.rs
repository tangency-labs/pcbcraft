//! Merging a single-use child sheet back into its parent sheet, with a read-only preview.
//!
//! The preview names the objects that would move onto the parent sheet with their identities
//! unchanged, the hierarchical ports and sheet symbol that would be removed, any coordinate
//! offset needed to avoid landing on parent objects, and any sheet-local name or designator
//! conflicts or child buses and bus entries that block the merge. It never edits the project.
//! The merge applies that plan as one undo step and refuses any result whose netlist differs
//! from the one it started from.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    CommandError, Project, Session, SheetTarget,
    clipboard::allocate,
    hierarchy::Direction,
    nets::{Anchor, AnchorKind, State},
    no_connect::Attachment,
    schematic::{Connectivity, GRID_NM, MAX_CENTER_NM, Point, Wire, WireEndpoint, wiring::Terminal},
};

use super::{EndpointNets, MovedSymbol, SheetEndpoints, forget_connectivity, unreached};

/// Preview merging a child sheet back into its parent sheet without editing.
pub const PREVIEW_MERGE: &str = "schematic.preview_merge_sheet";

/// Merge a child sheet back into its parent sheet as one undo step.
pub const MERGE: &str = "schematic.merge_sheet";

#[cfg(test)]
mod tests;

/// One hierarchical port on the child sheet (and its matching pin on the parent sheet symbol)
/// that is removed when the child sheet folds back into its parent.
#[derive(Debug, Serialize)]
struct RemovedPort {
    id: String,
    name: String,
    direction: Direction,
}

/// Separate nets that would share a sheet-local name after merge. The ID lists identify
/// the participating net labels, retained hierarchical labels, and power symbol placements.
#[derive(Debug, Serialize)]
struct LocalLabelConflict {
    name: String,
    parent_labels: Vec<String>,
    child_labels: Vec<String>,
}

/// Two distinct part instances on parent and child that share a reference designator.
/// Merging refuses rather than re-annotating silently.
#[derive(Debug, Serialize)]
struct DesignatorClash {
    reference: String,
    parent_part_instance: String,
    child_part_instance: String,
}

/// A net whose only name came from a removed child port; after the merge its terminals stay
/// connected on the same net, but its name reverts to a generated `Net-NNNN` number.
#[derive(Debug, Serialize)]
struct RenamedNet {
    port: String,
    net: String,
}

/// A sheet parameter that a moved child text note reaches with `@sheet.Name`, typed in the note
/// or nested in a `@project` or sheet parameter value the note shows, and that would show a
/// different value on the parent sheet, because the child's own parameter list is removed with
/// the child sheet. Merging refuses rather than change what the note says.
#[derive(Debug, Serialize)]
struct SheetParameterConflict {
    /// The parameter name as the reference spells it.
    name: String,
    /// The notes (`text-*`) that refer to it.
    texts: Vec<String>,
    /// What the notes show on the child sheet now.
    child_value: String,
    /// What they would show on the parent sheet.
    parent_value: String,
}

/// What `schematic.preview_merge_sheet` reports and `schematic.merge_sheet` applies.
#[derive(Debug, Serialize)]
struct MergePreview {
    sheet: Uuid,
    sheet_name: String,
    parent_sheet: Uuid,
    parent_sheet_name: String,
    can_merge: bool,
    symbols: Vec<MovedSymbol>,
    part_instances: Vec<String>,
    wires: Vec<String>,
    junctions: Vec<String>,
    net_labels: Vec<String>,
    /// Free text notes on the child sheet, which move onto the parent sheet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    texts: Vec<String>,
    /// Standalone lines and rectangles on the child sheet, which move onto the parent sheet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    graphics: Vec<String>,
    no_connects: Vec<Attachment>,
    removed_ports: Vec<RemovedPort>,
    renamed_nets: Vec<RenamedNet>,
    offset: Point,
    local_label_conflicts: Vec<LocalLabelConflict>,
    designator_clashes: Vec<DesignatorClash>,
    /// Sheet parameters whose `@sheet` references in moved text notes would change value.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sheet_parameter_conflicts: Vec<SheetParameterConflict>,
    /// Buses (`bus-*`) on the child sheet. The merge does not move buses, so any of them
    /// blocks it rather than being deleted with the child sheet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    child_buses: Vec<String>,
    /// Bus entries (`bus-entry-*`) on the child sheet; like buses, any of them blocks the merge.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    child_bus_entries: Vec<String>,
    /// Why Apply would refuse a merge that has no conflicts, so the preview never offers a
    /// merge the engine then refuses. Absent when the merge would apply.
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<String>,
    #[serde(skip)]
    parent_index: usize,
    #[serde(skip)]
    child_index: usize,
    #[serde(skip)]
    block_id: u64,
}

/// Whether `point` lies within the schematic coordinate bounds.
fn in_bounds(point: Point) -> bool {
    (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&point.x_nm) && (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&point.y_nm)
}

/// Shift `point` by `offset`, refusing overflow or out-of-bounds coordinates.
fn shift_point(point: Point, offset: Point) -> Result<Point, CommandError> {
    if offset.x_nm == 0 && offset.y_nm == 0 {
        return Ok(point);
    }
    let shifted = Point {
        x_nm: point.x_nm.checked_add(offset.x_nm).ok_or_else(|| CommandError::InvalidParams("merged coordinate overflow".into()))?,
        y_nm: point.y_nm.checked_add(offset.y_nm).ok_or_else(|| CommandError::InvalidParams("merged coordinate overflow".into()))?,
    };
    if !in_bounds(shifted) {
        return Err(CommandError::InvalidParams("merged geometry would exceed sheet coordinate bounds".into()));
    }
    Ok(shifted)
}

/// Round `delta` up to a non-negative multiple of `GRID_NM`.
fn snap_up_grid(delta: i64) -> i64 {
    if delta <= 0 {
        return 0;
    }
    let rem = delta % GRID_NM;
    if rem == 0 { delta } else { delta.saturating_add(GRID_NM - rem) }
}

/// Return the ordinals of wires on `child` that terminate on a child hierarchical port being
/// removed by the merge.
fn removed_child_wire_ordinals(child: &crate::sheets::SchematicSheet) -> BTreeSet<u64> {
    let child_label_ids: BTreeSet<u64> = child.labels.iter().map(|label| label.id).collect();
    let is_removed_port = |end: WireEndpoint| matches!(end, WireEndpoint::Label(id) | WireEndpoint::SheetPin(id) if child_label_ids.contains(&id));
    child.wires.iter().filter(|wire| wire.endpoints.iter().any(|end| is_removed_port(*end))).map(|wire| wire.ordinal).collect()
}

/// Choose the grid-aligned placement offset for child objects moving onto `parent`.
///
/// When no child symbol, junction, net label or text note shares an exact coordinate with a
/// parent symbol, junction, net label or text note (the normal case right after
/// `schematic.split_sheet` when staying and moved objects had distinct anchors), objects keep
/// their coordinates (`(0, 0)`). Otherwise—including when preexisting coincident anchors were
/// split across parent and child—the child's bounding box is shifted right of the parent's
/// rightmost checked anchor with a `4 * GRID_NM` margin so merged child objects do not stack
/// on those parent anchors. Standalone drawings move by the same offset but never cause one:
/// they carry no connection, and neighbouring frames often share a corner.
fn placement_offset(project: &Project, parent_index: usize, child_index: usize) -> Result<Point, CommandError> {
    let Some(parent) = project.sheets.get(parent_index) else {
        return Err(CommandError::NotFound("unknown parent sheet".into()));
    };
    let Some(child) = project.sheets.get(child_index) else {
        return Err(CommandError::NotFound("unknown sheet ID".into()));
    };
    let parent_points: BTreeSet<(i64, i64)> = parent
        .symbols
        .iter()
        .map(|symbol| (symbol.position.x_nm, symbol.position.y_nm))
        .chain(parent.junctions.values().map(|pt| (pt.x_nm, pt.y_nm)))
        .chain(parent.net_labels.iter().map(|label| (label.at.x_nm, label.at.y_nm)))
        .chain(parent.texts.iter().map(|text| (text.at.x_nm, text.at.y_nm)))
        .collect();
    let child_points: Vec<Point> = child
        .symbols
        .iter()
        .map(|symbol| symbol.position)
        .chain(child.junctions.values().copied())
        .chain(child.net_labels.iter().map(|label| label.at))
        .chain(child.texts.iter().map(|text| text.at))
        .collect();
    if child_points.is_empty() || !child_points.iter().any(|pt| parent_points.contains(&(pt.x_nm, pt.y_nm))) {
        return Ok(Point { x_nm: 0, y_nm: 0 });
    }
    let parent_max_x = parent_points.iter().map(|&(x_nm, _)| x_nm).max().unwrap_or(0);
    let child_min_x = child_points.iter().map(|pt| pt.x_nm).min().unwrap_or(0);
    let dx = snap_up_grid(parent_max_x.saturating_sub(child_min_x).saturating_add(4 * GRID_NM));
    let offset = Point { x_nm: dx, y_nm: 0 };
    let removed_child_wires = removed_child_wire_ordinals(child);
    let wire_bends =
        child.wires.iter().filter(|wire| !removed_child_wires.contains(&wire.ordinal)).filter_map(|wire| wire.bends.as_ref()).flatten().copied();
    let leg_bends =
        child.generated_legs.iter().filter(|leg| !removed_child_wires.contains(&leg.wire)).filter_map(|leg| leg.bends.as_ref()).flatten().copied();
    // Verify every shifted coordinate on retained geometry (excluding discarded port wires and
    // their generated legs) stays inside sheet bounds.
    for pt in child_points.into_iter().chain(wire_bends).chain(leg_bends) {
        shift_point(pt, offset)?;
    }
    Ok(offset)
}

type NameParticipants = BTreeMap<String, (Vec<String>, BTreeSet<Option<usize>>)>;

/// Collect the sheet-local namespace used by the named graph, excluding hierarchical labels
/// on the child being removed. Power names and terminals come from the same projection as
/// the graph, and conflict rows report their symbol IDs, not the owning part IDs.
fn merge_name_participants(sheet: &Project, keep_ports: bool, graph: &Connectivity) -> NameParticipants {
    let mut by_name = NameParticipants::new();
    let mut add = |name: &str, id: String, end| {
        let (ids, nets) = by_name.entry(sheet.resolved_net_name(name).into_owned()).or_default();
        ids.push(id);
        nets.insert(graph.overview_net_index(end));
    };
    for label in sheet.hierarchical_labels().iter().filter(|_| keep_ports) {
        add(&label.name, format!("label-{}", label.id), WireEndpoint::Label(label.id));
    }
    for label in sheet.net_labels().iter().filter(|label| label.style.contact()) {
        add(&label.name, label.object_id(), WireEndpoint::NetLabel(label.id));
    }
    for (end, name, _) in sheet.power_terminals() {
        if let WireEndpoint::Terminal(pin) = end {
            add(name, crate::schematic::symbol_id(pin.symbol), end);
        }
    }
    by_name
}

/// Report names that would join separate groups in the parent's sheet-local namespace.
/// Matching names are safe only when every participant already belongs to one known group,
/// even if that group has no component terminals.
fn local_label_conflicts(project: &Project, parent_index: usize, child_index: usize) -> Vec<LocalLabelConflict> {
    let parent = Project { sheet_index: parent_index, ..project.clone() };
    let child = Project { sheet_index: child_index, ..project.clone() };
    let graph = project.borrowed_electrical_connectivity();
    let parent_names = merge_name_participants(&parent, true, graph);
    let mut child_names = merge_name_participants(&child, false, graph);
    let mut conflicts = Vec::new();
    for (name, (parent_labels, parent_nets)) in parent_names {
        let Some((child_labels, child_nets)) = child_names.remove(&name) else {
            continue;
        };
        let same_single_net = parent_nets.len() == 1 && !parent_nets.contains(&None) && parent_nets == child_nets;
        if !same_single_net {
            conflicts.push(LocalLabelConflict { name, parent_labels, child_labels });
        }
    }
    conflicts
}

/// Detect distinct part instances on parent and child that share a non-placeholder designator.
/// References are matched case-sensitively to match `SET_SYMBOL_FIELDS`. Units of the same part
/// instance (`a.component == b.component`) are allowed across sheets.
fn designator_clashes(project: &Project, parent_index: usize, child_index: usize) -> Vec<DesignatorClash> {
    let (Some(parent), Some(child)) = (project.sheets.get(parent_index), project.sheets.get(child_index)) else {
        return Vec::new();
    };
    let mut parent_refs: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
    for symbol in parent.symbols.iter() {
        let reference = project.reference(symbol);
        let trimmed = reference.trim();
        if trimmed.is_empty() || trimmed.ends_with('?') {
            continue;
        }
        let entry = parent_refs.entry(trimmed.to_owned()).or_default();
        if !entry.iter().any(|(comp, _)| *comp == symbol.component) {
            entry.push((symbol.component, reference));
        }
    }
    let mut seen = BTreeSet::new();
    let mut clashes = Vec::new();
    for symbol in child.symbols.iter() {
        let reference = project.reference(symbol);
        let trimmed = reference.trim();
        if trimmed.is_empty() || trimmed.ends_with('?') {
            continue;
        }
        let Some(matches) = parent_refs.get(trimmed) else {
            continue;
        };
        for (parent_comp, parent_ref) in matches {
            if *parent_comp != symbol.component && seen.insert((*parent_comp, symbol.component)) {
                clashes.push(DesignatorClash {
                    reference: parent_ref.clone(),
                    parent_part_instance: format!("component-{parent_comp}"),
                    child_part_instance: symbol.component_id(),
                });
            }
        }
    }
    clashes
}

/// Find the sheet parameters that make the child's text notes show different text once the
/// notes sit on the parent sheet and the child's parameter list is gone, whether a note types the
/// `@sheet` reference or reaches it through a `@project` or sheet parameter value, grouped by the
/// parameter name as the reference spells it, in name order.
fn sheet_parameter_conflicts(project: &Project, parent_index: usize, child_index: usize) -> Vec<SheetParameterConflict> {
    let (Some(parent), Some(child)) = (project.sheets.get(parent_index), project.sheets.get(child_index)) else {
        return Vec::new();
    };
    let from = SheetTarget { project: project.id, sheet: child.sheet_id };
    let to = SheetTarget { project: project.id, sheet: parent.sheet_id };
    let mut by_name: BTreeMap<String, SheetParameterConflict> = BTreeMap::new();
    for text in child.texts.iter() {
        for (name, child_value, parent_value) in project.changed_sheet_references(from, to, &text.text) {
            let conflict =
                by_name.entry(name.clone()).or_insert_with(|| SheetParameterConflict { name, texts: Vec::new(), child_value, parent_value });
            conflict.texts.push(text.object_id());
        }
    }
    by_name.into_values().collect()
}

/// Map each placed symbol ordinal to its owning part-instance (component) ID across all sheets.
fn symbol_components(project: &Project) -> BTreeMap<u64, u64> {
    project.sheets.iter().flat_map(|sheet| sheet.symbols.iter().map(|symbol| (symbol.ordinal, symbol.component))).collect()
}

/// Whether `terminals` spans at least two distinct logical terminals `(component_id, pin_number)`,
/// which is the minimum unnamed terminal set the net registry retains as a meaningful net.
fn has_multiple_logical_terminals(components: &BTreeMap<u64, u64>, terminals: &[Terminal]) -> bool {
    let mut first = None;
    for terminal in terminals {
        let Some(&component) = components.get(&terminal.symbol) else {
            continue;
        };
        let key = (component, terminal.number());
        match first {
            None => first = Some(key),
            Some(existing) if existing != key => return true,
            Some(_) => {}
        }
    }
    false
}

/// Identify nets whose only name comes from a hierarchical port on `child_index` and that
/// still retain a meaningful multi-terminal net after merge, so removing that port reverts
/// the net to its generated number. Single-terminal port-only nets cannot keep a persistent
/// net identity without a name and are refused during merge preparation instead.
fn renamed_port_only_nets(project: &Project, child_index: usize) -> Vec<RenamedNet> {
    let Some(child) = project.sheets.get(child_index) else {
        return Vec::new();
    };
    let graph = project.borrowed_electrical_connectivity();
    let components = symbol_components(project);
    let mut named_elsewhere = BTreeSet::new();
    for (sheet_idx, sheet) in project.sheets.iter().enumerate() {
        for label in sheet.net_labels.iter().filter(|label| label.style.contact()) {
            if let Some(net) = graph.overview_net_index(WireEndpoint::NetLabel(label.id)) {
                named_elsewhere.insert(net);
            }
        }
        if sheet_idx != child_index {
            for label in sheet.labels.iter() {
                if let Some(net) = graph.overview_net_index(WireEndpoint::Label(label.id)) {
                    named_elsewhere.insert(net);
                }
            }
        }
        for symbol in sheet.symbols.iter() {
            if symbol.definition.power_terminal().is_some() {
                for terminal in symbol.terminals() {
                    if let Some(net) = graph.net_index_for(terminal) {
                        named_elsewhere.insert(net);
                    }
                }
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut renamed = Vec::new();
    for label in child.labels.iter() {
        let Some(net) =
            graph.overview_net_index(WireEndpoint::Label(label.id)).or_else(|| graph.overview_net_index(WireEndpoint::SheetPin(label.id)))
        else {
            continue;
        };
        if !named_elsewhere.contains(&net)
            && graph.nets.get(net).is_some_and(|terminals| has_multiple_logical_terminals(&components, terminals))
            && seen.insert((net, label.name.clone()))
        {
            renamed.push(RenamedNet { port: label.name.clone(), net: graph.net_name(net) });
        }
    }
    renamed
}

/// Identify removed child port names on terminal-bearing nets that would become unnamed with
/// fewer than two distinct logical terminals after merge. Removing such a port either drops
/// the terminal from connectivity or leaves an unnamed single-terminal stub that the net
/// registry treats as non-meaningful and would silently retire.
fn dropped_single_terminal_port_nets(
    project: &Project,
    before: &Connectivity,
    after: &Connectivity,
    removed_ports_by_net: &BTreeMap<usize, BTreeSet<String>>,
) -> Vec<String> {
    if removed_ports_by_net.is_empty() {
        return Vec::new();
    }
    let components = symbol_components(project);
    let mut dropped = BTreeSet::new();
    for (&index, ports) in removed_ports_by_net {
        let Some(terminals) = before.nets.get(index) else {
            continue;
        };
        if terminals.is_empty() || has_multiple_logical_terminals(&components, terminals) {
            continue;
        }
        if before.net_names(index).iter().any(|name| !ports.contains(name)) {
            continue;
        }
        if terminals.first().and_then(|terminal| after.net_index_for(*terminal)).is_some_and(|other| !after.net_names(other).is_empty()) {
            continue;
        }
        dropped.extend(ports.iter().cloned());
    }
    dropped.into_iter().collect()
}

/// Collect `before` connectivity indices whose active persistent net record carries authored
/// properties or explicit references (wire appearance, class bindings, authored intent,
/// differential pair membership, voltage intent reference, ambiguity branch, or board zone/via
/// assignment), distinguishing authored persistent nets from bare auto-allocated port records.
fn authored_persistent_net_indices(project: &Project, before: &Connectivity) -> BTreeSet<usize> {
    if project.net_registry.records.is_empty() {
        return BTreeSet::new();
    }
    let scope = project.net_scope();
    let referenced_ids: BTreeSet<Uuid> = project
        .net_registry
        .pairs
        .iter()
        .flat_map(|pair| [pair.positive, pair.negative])
        .chain(project.board.zones.iter().map(|zone| zone.net))
        .chain(
            project
                .board
                .vias
                .iter()
                .filter_map(|via| via.net_assignment.as_ref())
                .filter(|address| address.project == project.id && address.scope == scope)
                .map(|address| address.net),
        )
        .chain(project.net_registry.records.iter().filter_map(|record| record.authored_intent.referenced_net()))
        .chain(project.net_classes.definitions.iter().filter_map(|class| class.authored_intent.referenced_net()))
        .chain(
            project
                .net_registry
                .records
                .iter()
                .flat_map(|record| match &record.state {
                    State::Ambiguous { branches, .. } => branches.as_slice(),
                    _ => &[],
                })
                .copied(),
        )
        .collect();
    project
        .net_registry
        .records
        .iter()
        .filter(|record| {
            matches!(record.state, State::Active {})
                && (record.appearance.is_some()
                    || !record.class_bindings.is_empty()
                    || !record.authored_intent.is_empty()
                    || referenced_ids.contains(&record.id))
        })
        .filter_map(|record| project.anchor_endpoint(&record.primary))
        .filter_map(|end| before.overview_net_index(end))
        .collect()
}

/// Identify removed child port names on zero-terminal nets that carry authored persistent net
/// state and have no surviving contact net label or non-removed hierarchical port anchor.
/// Removing such a port leaves no identity anchor after merge, so reconciliation would silently
/// retire the persistent net record without a successor and drop its authored properties.
fn retired_persistent_port_nets(
    project: &Project,
    before: &Connectivity,
    removed_ports_by_net: &BTreeMap<usize, BTreeSet<String>>,
    removed_label_ids: &BTreeSet<u64>,
) -> Vec<String> {
    if removed_ports_by_net.is_empty() || project.net_registry.records.is_empty() {
        return Vec::new();
    }
    let authored_nets = authored_persistent_net_indices(project, before);
    if authored_nets.is_empty() {
        return Vec::new();
    }
    let mut retired = BTreeSet::new();
    for (&index, ports) in removed_ports_by_net {
        if !before.nets.get(index).is_some_and(Vec::is_empty) || !authored_nets.contains(&index) {
            continue;
        }
        let has_surviving_anchor = before.endpoints(index).any(|end| match end {
            WireEndpoint::NetLabel(_) => true,
            WireEndpoint::Label(id) => !removed_label_ids.contains(&id),
            _ => false,
        });
        if !has_surviving_anchor {
            retired.extend(ports.iter().cloned());
        }
    }
    retired.into_iter().collect()
}

/// Build the shared merge plan used by both [`PREVIEW_MERGE`] and [`MERGE`].
fn merge_plan(project: &Project, child_id: Uuid) -> Result<MergePreview, CommandError> {
    let child_index =
        project.sheets.iter().position(|sheet| sheet.sheet_id == child_id).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
    let Some(child) = project.sheets.get(child_index) else {
        return Err(CommandError::NotFound("unknown sheet ID".into()));
    };

    let mut placements = Vec::new();
    for (sheet_idx, sheet) in project.sheets.iter().enumerate() {
        for block in sheet.subsheets.iter() {
            if block.child == child_id {
                placements.push((sheet_idx, block.id));
            }
        }
    }
    let (parent_index, block_id) = match placements.as_slice() {
        [] => return Err(CommandError::InvalidParams("Only a child sheet placed inside a parent sheet can be merged.".into())),
        [(parent_index, block_id)] => (*parent_index, *block_id),
        _ => return Err(CommandError::InvalidParams("A child sheet placed more than once cannot be merged into one parent.".into())),
    };
    if parent_index == child_index {
        return Err(CommandError::InvalidParams("A sheet cannot be merged into itself.".into()));
    }
    if !child.subsheets.is_empty() {
        return Err(CommandError::InvalidParams("Merge this sheet's child sheets before merging it into its parent.".into()));
    }
    let Some(parent) = project.sheets.get(parent_index) else {
        return Err(CommandError::NotFound("unknown parent sheet".into()));
    };

    let offset = placement_offset(project, parent_index, child_index)?;
    let local_label_conflicts = local_label_conflicts(project, parent_index, child_index);
    let designator_clashes = designator_clashes(project, parent_index, child_index);
    let sheet_parameter_conflicts = sheet_parameter_conflicts(project, parent_index, child_index);

    let removed_child_wires = removed_child_wire_ordinals(child);
    let symbols: Vec<MovedSymbol> = child
        .symbols
        .iter()
        .map(|symbol| MovedSymbol { symbol: symbol.id(), part_instance: symbol.component_id(), reference: project.reference(symbol) })
        .collect();
    let part_instances: Vec<String> =
        child.symbols.iter().map(|symbol| symbol.component).collect::<BTreeSet<_>>().into_iter().map(|id| format!("component-{id}")).collect();
    let wires: Vec<String> = child.wires.iter().filter(|wire| !removed_child_wires.contains(&wire.ordinal)).map(|wire| wire.id()).collect();
    let junctions: Vec<String> = child.junctions.keys().map(|id| format!("junction-{id}")).collect();
    let net_labels: Vec<String> = child.net_labels.iter().map(|label| label.object_id()).collect();
    let texts: Vec<String> = child.texts.iter().map(|text| text.object_id()).collect();
    let graphics: Vec<String> = child.graphics.iter().map(|graphic| graphic.object_id()).collect();
    let child_buses: Vec<String> = child.buses.iter().map(|bus| bus.object_id()).collect();
    let child_bus_entries: Vec<String> = child.bus_entries.iter().map(|entry| entry.object_id()).collect();
    let no_connects: Vec<Attachment> = project
        .sheets()
        .find(|sheet| sheet.target.id() == child_id)
        .and_then(|sheet| project.for_sheet(sheet.target))
        .map(|view| view.no_connect_appearances().map(|(marker, _)| marker).collect::<BTreeSet<_>>().into_iter().collect())
        .unwrap_or_default();
    let removed_ports: Vec<RemovedPort> = child
        .labels
        .iter()
        .map(|label| RemovedPort { id: format!("label-{}", label.id), name: label.name.clone(), direction: label.direction })
        .collect();
    let renamed_nets = renamed_port_only_nets(project, child_index);

    Ok(MergePreview {
        sheet: child.sheet_id,
        sheet_name: child.sheet_name.clone(),
        parent_sheet: parent.sheet_id,
        parent_sheet_name: parent.sheet_name.clone(),
        can_merge: local_label_conflicts.is_empty()
            && designator_clashes.is_empty()
            && sheet_parameter_conflicts.is_empty()
            && child_buses.is_empty()
            && child_bus_entries.is_empty(),
        symbols,
        part_instances,
        wires,
        junctions,
        net_labels,
        texts,
        graphics,
        no_connects,
        removed_ports,
        renamed_nets,
        offset,
        local_label_conflicts,
        designator_clashes,
        sheet_parameter_conflicts,
        child_buses,
        child_bus_entries,
        refusal: None,
        parent_index,
        child_index,
        block_id,
    })
}

/// Keep the partition of terminals, surviving name markers, and surviving junctions on
/// retained wires, including label-only and free-wire groups. Only removed child ports may
/// lose their names, and junctions on pruned disposable port stubs are ignored. The reverse
/// map test rejects two old groups collapsing into one new group.
fn same_merged_netlist(
    before: &Connectivity,
    after: &Connectivity,
    removed_ports_by_net: &BTreeMap<usize, BTreeSet<String>>,
    removed_label_ids: &BTreeSet<u64>,
    surviving_junctions: &BTreeSet<u64>,
) -> bool {
    let populated = |graph: &Connectivity| graph.nets.iter().filter(|net| !net.is_empty()).count();
    let after_endpoints: BTreeMap<_, _> = (0..after.nets.len())
        .flat_map(|index| {
            after
                .endpoints(index)
                .filter(|end| matches!(end, WireEndpoint::Label(_) | WireEndpoint::NetLabel(_) | WireEndpoint::Junction(_)))
                .map(move |end| (end, index))
        })
        .collect();
    let mut seen_after = BTreeSet::new();
    populated(before) == populated(after)
        && before.nets.iter().enumerate().all(|(index, net)| {
            let mut mapped = None;
            if let Some(first) = net.first() {
                let Some(other) = after.net_index_for(*first) else {
                    return false;
                };
                mapped = Some(other);
            }
            for end in before.endpoints(index).filter(|end| match end {
                WireEndpoint::NetLabel(_) => true,
                WireEndpoint::Label(id) => !removed_label_ids.contains(id),
                WireEndpoint::Junction(id) => surviving_junctions.contains(id),
                _ => false,
            }) {
                let Some(&other) = after_endpoints.get(&end) else {
                    return false;
                };
                if *mapped.get_or_insert(other) != other {
                    return false;
                }
            }
            let Some(other) = mapped else {
                return true;
            };
            let members: BTreeSet<_> = net.iter().collect();
            let allowed_dropped = removed_ports_by_net.get(&index);
            seen_after.insert(other)
                && after.nets.get(other).is_some_and(|other| other.iter().collect::<BTreeSet<_>>() == members)
                && before
                    .net_names(index)
                    .iter()
                    .filter(|name| !allowed_dropped.is_some_and(|dropped| dropped.contains(name.as_str())))
                    .all(|name| after.net_names(other).binary_search(name).is_ok())
        })
}

/// Map each surviving contact net label on the child sheet from its pre-merge child sheet
/// occurrence anchor to its post-merge parent sheet occurrence anchor so net reconciliation
/// carries authored net properties (including wire appearance) forward.
fn relocated_label_anchors(project: &Project, plan: &MergePreview) -> BTreeMap<Anchor, Anchor> {
    let (Some(parent), Some(child)) = (project.sheets.get(plan.parent_index), project.sheets.get(plan.child_index)) else {
        return BTreeMap::new();
    };
    let (Some(parent_occ), Some(child_occ)) = (
        project.sheet_occurrence(SheetTarget { project: project.id, sheet: parent.sheet_id }),
        project.sheet_occurrence(SheetTarget { project: project.id, sheet: child.sheet_id }),
    ) else {
        return BTreeMap::new();
    };
    let scope = project.net_scope();
    child
        .net_labels
        .iter()
        .filter(|label| label.style.contact())
        .map(|label| {
            let old =
                Anchor { kind: AnchorKind::Label, project: project.id, scope, occurrence: child_occ.id, object: label.id, terminal: String::new() };
            let new = Anchor { occurrence: parent_occ.id, ..old.clone() };
            (old, new)
        })
        .collect()
}

/// Pick a valid in-bounds coordinate for a synthetic unmarked hub junction that avoids
/// every coordinate in `blocked` (marked wire ends, marked pins, and previously allocated hubs).
fn unmarked_hub_point(anchor: Point, blocked: &BTreeSet<(i64, i64)>) -> Option<Point> {
    let free = |pt: Point| in_bounds(pt) && !blocked.contains(&(pt.x_nm, pt.y_nm));
    if free(anchor) {
        return Some(anchor);
    }
    for radius in 1_i64..=100 {
        let span = radius * GRID_NM;
        for step in -radius..=radius {
            let along = step * GRID_NM;
            for (dx, dy) in [(span, along), (-span, along), (along, span), (along, -span)] {
                let Some(x_nm) = anchor.x_nm.checked_add(dx) else { continue };
                let Some(y_nm) = anchor.y_nm.checked_add(dy) else { continue };
                let pt = Point { x_nm, y_nm };
                if free(pt) {
                    return Some(pt);
                }
            }
        }
    }
    None
}

/// Apply `plan` to `project` and return the edited project with `child` folded into `parent`.
fn merge(project: &Project, plan: &MergePreview, cursor: &mut u64) -> Result<Project, CommandError> {
    if !plan.designator_clashes.is_empty() {
        let refs: Vec<&str> = plan.designator_clashes.iter().map(|clash| clash.reference.as_str()).collect();
        return Err(CommandError::InvalidParams(format!("Cannot merge because parent and child share designator(s): {}.", refs.join(", "))));
    }
    if !plan.local_label_conflicts.is_empty() {
        let names: Vec<&str> = plan.local_label_conflicts.iter().map(|conflict| conflict.name.as_str()).collect();
        return Err(CommandError::InvalidParams(format!("Merging would short separate nets sharing sheet-local name(s): {}.", names.join(", "))));
    }
    if !plan.sheet_parameter_conflicts.is_empty() {
        let names: Vec<&str> = plan.sheet_parameter_conflicts.iter().map(|conflict| conflict.name.as_str()).collect();
        return Err(CommandError::InvalidParams(format!(
            "Merging would change what moved text notes show: the child sheet's parameter(s) {} would read differently on the parent sheet; set the same value on the parent sheet or edit the notes before merging.",
            names.join(", ")
        )));
    }
    if !plan.child_buses.is_empty() || !plan.child_bus_entries.is_empty() {
        let ids: Vec<&str> = plan.child_buses.iter().chain(&plan.child_bus_entries).map(String::as_str).collect();
        return Err(CommandError::InvalidParams(format!(
            "Cannot merge because the merge does not move buses or bus entries, and the child sheet has {}; delete them from the child sheet before merging.",
            ids.join(", ")
        )));
    }

    let Some(parent_before) = project.sheets.get(plan.parent_index) else {
        return Err(CommandError::NotFound("unknown parent sheet".into()));
    };
    let Some(child_before) = project.sheets.get(plan.child_index) else {
        return Err(CommandError::NotFound("unknown sheet ID".into()));
    };
    if parent_before.symbols.len() + child_before.symbols.len() > crate::schematic::MAX_SYMBOLS {
        return Err(CommandError::CapExceeded(format!("parent sheet would exceed {} symbols", crate::schematic::MAX_SYMBOLS)));
    }
    if parent_before.net_labels.len() + child_before.net_labels.len() > crate::net_labels::MAX_LABELS {
        return Err(CommandError::CapExceeded(format!("parent sheet would exceed {} net labels", crate::net_labels::MAX_LABELS)));
    }
    if parent_before.texts.len() + child_before.texts.len() > crate::sheet_text::MAX_TEXTS {
        return Err(CommandError::CapExceeded(format!("parent sheet would exceed {} text notes", crate::sheet_text::MAX_TEXTS)));
    }
    if parent_before.graphics.len() + child_before.graphics.len() > crate::sheet_graphics::MAX_GRAPHICS {
        return Err(CommandError::CapExceeded(format!("parent sheet would exceed {} drawings", crate::sheet_graphics::MAX_GRAPHICS)));
    }

    let before_graph = project.borrowed_electrical_connectivity();
    let before_nets = EndpointNets::new(before_graph);
    let child_label_ids: BTreeSet<u64> = child_before.labels.iter().map(|label| label.id).collect();
    let is_removed_port = |end: WireEndpoint| matches!(end, WireEndpoint::Label(id) | WireEndpoint::SheetPin(id) if child_label_ids.contains(&id));

    let mut removed_ports_by_net: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    let child_project = project
        .for_sheet(crate::SheetTarget { project: project.id, sheet: child_before.sheet_id })
        .ok_or_else(|| CommandError::NotFound("unknown child sheet".into()))?;
    for label in child_before.labels.iter() {
        if let Some(net) = before_graph
            .overview_net_index(WireEndpoint::Label(label.id))
            .or_else(|| before_graph.overview_net_index(WireEndpoint::SheetPin(label.id)))
        {
            removed_ports_by_net.entry(net).or_default().insert(child_project.resolved_net_name(&label.name).into_owned());
        }
    }
    let mut removed_pin_pos_by_net: BTreeMap<usize, Point> = BTreeMap::new();
    if let Some(block) = parent_before.subsheets.iter().find(|block| block.id == plan.block_id) {
        for pin in project.sheet_pins(block) {
            if let Some(net) = before_graph
                .overview_net_index(WireEndpoint::SheetPin(pin.label.id))
                .or_else(|| before_graph.overview_net_index(WireEndpoint::Label(pin.label.id)))
            {
                removed_pin_pos_by_net.entry(net).or_insert(pin.at);
            }
        }
    }

    // Collect every surviving endpoint that was directly wired to a removed port or sheet pin,
    // grouped by its pre-merge net so all branches meeting at the removed boundary reconnect.
    let mut rejoin_by_net: BTreeMap<usize, (Vec<WireEndpoint>, BTreeSet<WireEndpoint>)> = BTreeMap::new();
    let push_rejoin = |map: &mut BTreeMap<usize, (Vec<WireEndpoint>, BTreeSet<WireEndpoint>)>, net: usize, end: WireEndpoint| {
        let (ends, seen) = map.entry(net).or_default();
        if seen.insert(end) {
            ends.push(end);
        }
    };
    let mut removed_parent_wires = BTreeSet::new();
    for wire in parent_before.wires.iter() {
        if wire.endpoints.iter().any(|end| is_removed_port(*end)) {
            removed_parent_wires.insert(wire.ordinal);
            for end in wire.endpoints {
                if !is_removed_port(end)
                    && let Some(net) = before_nets.net_index(end)
                {
                    push_rejoin(&mut rejoin_by_net, net, end);
                }
            }
        }
    }
    let mut removed_child_wires = BTreeSet::new();
    for wire in child_before.wires.iter() {
        if wire.endpoints.iter().any(|end| is_removed_port(*end)) {
            removed_child_wires.insert(wire.ordinal);
            for end in wire.endpoints {
                if !is_removed_port(end)
                    && let Some(net) = before_nets.net_index(end)
                {
                    push_rejoin(&mut rejoin_by_net, net, end);
                }
            }
        }
    }
    // A child port can also join a local net label on the child sheet by name without a wire;
    // include surviving terminals and net labels on each removed port's net so `unreached`
    // reconnects any branch that lost its link when the port disappeared.
    for &net in removed_ports_by_net.keys() {
        if let Some(terminals) = before_graph.nets.get(net) {
            for &terminal in terminals {
                push_rejoin(&mut rejoin_by_net, net, WireEndpoint::Terminal(terminal));
            }
        }
    }
    for label in parent_before.net_labels.iter().chain(child_before.net_labels.iter()) {
        let end = WireEndpoint::NetLabel(label.id);
        if let Some(net) = before_graph.overview_net_index(end)
            && removed_ports_by_net.contains_key(&net)
        {
            push_rejoin(&mut rejoin_by_net, net, end);
        }
    }

    let offset = plan.offset;
    let mut moved_symbols = Vec::with_capacity(child_before.symbols.len());
    for symbol in child_before.symbols.iter() {
        let mut copy = symbol.clone();
        copy.position = shift_point(copy.position, offset)?;
        moved_symbols.push(copy);
    }
    let mut moved_junctions = BTreeMap::new();
    for (&id, &at) in child_before.junctions.iter() {
        moved_junctions.insert(id, shift_point(at, offset)?);
    }
    let mut moved_net_labels = Vec::with_capacity(child_before.net_labels.len());
    for label in child_before.net_labels.iter() {
        let mut copy = label.clone();
        copy.at = shift_point(copy.at, offset)?;
        moved_net_labels.push(copy);
    }
    let mut moved_texts = Vec::with_capacity(child_before.texts.len());
    for text in child_before.texts.iter() {
        let mut copy = text.clone();
        copy.at = shift_point(copy.at, offset)?;
        copy.validate().map_err(CommandError::InvalidParams)?;
        moved_texts.push(copy);
    }
    let mut moved_graphics = Vec::with_capacity(child_before.graphics.len());
    for graphic in child_before.graphics.iter() {
        let mut copy = graphic.clone();
        copy.shape = copy.shape.mapped(|point| shift_point(point, offset))?;
        copy.validate().map_err(CommandError::InvalidParams)?;
        moved_graphics.push(copy);
    }
    let mut moved_wires = Vec::new();
    for wire in child_before.wires.iter() {
        if removed_child_wires.contains(&wire.ordinal) {
            continue;
        }
        let mut copy = wire.clone();
        if let Some(bends) = copy.bends.as_ref() {
            let mut shifted = Vec::with_capacity(bends.len());
            for &pt in bends {
                shifted.push(shift_point(pt, offset)?);
            }
            copy.bends = Some(shifted);
        }
        moved_wires.push(copy);
    }
    let mut moved_generated_legs = Vec::new();
    for leg in child_before.generated_legs.iter() {
        if removed_child_wires.contains(&leg.wire) {
            continue;
        }
        let mut copy = leg.clone();
        if let Some(bends) = copy.bends.as_ref() {
            let mut shifted = Vec::with_capacity(bends.len());
            for &pt in bends {
                shifted.push(shift_point(pt, offset)?);
            }
            copy.bends = Some(shifted);
        }
        moved_generated_legs.push(copy);
    }
    let moved_no_connect_ends: Vec<_> = child_before.no_connect_ends.iter().copied().collect();

    let mut next = project.clone();
    let new_parent_index = if plan.child_index < plan.parent_index { plan.parent_index - 1 } else { plan.parent_index };

    {
        let sheets = Arc::make_mut(&mut next.sheets);
        let Some(parent) = sheets.get_mut(plan.parent_index) else {
            return Err(CommandError::NotFound("unknown parent sheet".into()));
        };
        Arc::make_mut(&mut parent.subsheets).retain(|block| block.id != plan.block_id && block.child != plan.sheet);
        Arc::make_mut(&mut parent.wires).retain(|wire| !removed_parent_wires.contains(&wire.ordinal));
        Arc::make_mut(&mut parent.generated_legs).retain(|leg| !removed_parent_wires.contains(&leg.wire));

        let symbols = Arc::make_mut(&mut parent.symbols);
        symbols.extend(moved_symbols);
        symbols.sort_by_key(|symbol| symbol.ordinal);

        let wires = Arc::make_mut(&mut parent.wires);
        wires.extend(moved_wires);
        wires.sort_by_key(|wire| wire.ordinal);

        Arc::make_mut(&mut parent.junctions).extend(moved_junctions);

        let net_labels = Arc::make_mut(&mut parent.net_labels);
        net_labels.extend(moved_net_labels);
        net_labels.sort_by_key(|label| label.id);

        let texts = Arc::make_mut(&mut parent.texts);
        texts.extend(moved_texts);
        texts.sort_by_key(|text| text.id);

        let graphics = Arc::make_mut(&mut parent.graphics);
        graphics.extend(moved_graphics);
        graphics.sort_by_key(|graphic| graphic.id);

        let legs = Arc::make_mut(&mut parent.generated_legs);
        legs.extend(moved_generated_legs);
        legs.sort_by_key(|leg| leg.wire);

        Arc::make_mut(&mut parent.no_connect_ends).extend(moved_no_connect_ends);

        sheets.remove(plan.child_index);
    }
    Arc::make_mut(&mut next.simulation_setups).remove(&plan.sheet);

    next.sheet_index = new_parent_index;
    forget_connectivity(&mut next);

    // Rejoin any separated branches of nets that previously crossed the removed ports.
    let partial = next.electrical_connectivity();
    let partial_nets = EndpointNets::new(&partial);
    let parent_ends = SheetEndpoints::new(&next, new_parent_index);
    let marked_ends = next.sheets.get(new_parent_index).map(|sheet| sheet.no_connect_ends.as_ref().clone()).unwrap_or_default();
    let is_marked = |end: WireEndpoint| matches!(end, WireEndpoint::Junction(id) if marked_ends.contains(&id));
    let mut blocked_hub_points: BTreeSet<(i64, i64)> = next.no_connect_appearances().map(|(_, pt)| (pt.x_nm, pt.y_nm)).collect();
    let mut new_hubs = Vec::new();
    let mut joins = Vec::new();
    for (&net, (ends, _)) in &rejoin_by_net {
        let on_sheet: Vec<_> = ends.iter().copied().filter(|end| parent_ends.contains(*end)).collect();
        if on_sheet.len() < 2 {
            continue;
        }
        let unmarked: Vec<_> = on_sheet.iter().copied().filter(|end| !is_marked(*end)).collect();
        let marked: Vec<_> = on_sheet.iter().copied().filter(|end| is_marked(*end)).collect();
        if let Some((&hub, rest_unmarked)) = unmarked.split_first() {
            // Prefer an unmarked hub and visit unmarked members before marked ones so marked
            // dangling ends remain degree-1 leaves and never become multi-branch hubs.
            let members: Vec<_> = rest_unmarked.iter().copied().chain(marked).collect();
            for end in unreached(&parent_ends, &partial_nets, hub, &members) {
                joins.push((hub, end));
            }
        } else if let Some((&first, rest_marked)) = marked.split_first() {
            let targets = unreached(&parent_ends, &partial_nets, first, rest_marked);
            match targets.as_slice() {
                [] => {}
                [other] => joins.push((first, *other)),
                _ => {
                    // Three or more branches of only marked ends would turn any existing endpoint
                    // into a multi-branch hub (`no_connect_not_dangling`), so bridge them through
                    // a fresh unmarked junction instead.
                    let fallback = match first {
                        WireEndpoint::Junction(id) => next.sheets.get(new_parent_index).and_then(|sheet| sheet.junctions.get(&id).copied()),
                        _ => None,
                    };
                    let anchor = removed_pin_pos_by_net.get(&net).copied().or(fallback).unwrap_or(Point { x_nm: 0, y_nm: 0 });
                    let at = unmarked_hub_point(anchor, &blocked_hub_points)
                        .ok_or_else(|| CommandError::InvalidParams("no in-bounds position available for merge hub".into()))?;
                    let hub_id = allocate(cursor)?;
                    blocked_hub_points.insert((at.x_nm, at.y_nm));
                    new_hubs.push((hub_id, at));
                    let hub = WireEndpoint::Junction(hub_id);
                    joins.push((hub, first));
                    for end in targets {
                        joins.push((hub, end));
                    }
                }
            }
        }
    }
    if !new_hubs.is_empty() {
        Arc::make_mut(&mut next.sheet_mut().junctions).extend(new_hubs);
    }
    if !joins.is_empty() {
        let wires = Arc::make_mut(&mut next.sheet_mut().wires);
        for (hub, end) in joins {
            // Match the decoder's canonical order for wires without bends on the first save.
            let mut endpoints = [hub, end];
            endpoints.sort_unstable();
            wires.push(Wire { ordinal: allocate(cursor)?, endpoints, bends: None, locked: false });
        }
        wires.sort_by_key(|wire| wire.ordinal);
    }
    // The wire limit is project-wide (the loader and per-sheet edits count every sheet), so the
    // rejoin wires are checked against the whole project, not only the merged parent sheet.
    if next.sheets.iter().map(|sheet| sheet.wires.len()).sum::<usize>() > crate::schematic::wiring::MAX_WIRES {
        return Err(CommandError::CapExceeded(format!("the project would exceed {} wires", crate::schematic::wiring::MAX_WIRES)));
    }

    next.prune_junctions();
    if next.sheets.get(new_parent_index).is_some_and(|sheet| sheet.junctions.len() > crate::schematic::wiring::MAX_WIRES * 2) {
        return Err(CommandError::CapExceeded(format!("parent sheet would exceed {} junctions", crate::schematic::wiring::MAX_WIRES * 2)));
    }
    // Canonical session snapshots always project the root sheet, even after a nested merge.
    next.sheet_index = 0;
    forget_connectivity(&mut next);

    let surviving_junctions: BTreeSet<u64> = next
        .sheets
        .iter()
        .flat_map(|sheet| sheet.wires.iter().flat_map(|wire| wire.endpoints))
        .filter_map(|end| match end {
            WireEndpoint::Junction(id) => Some(id),
            _ => None,
        })
        .collect();
    let after_graph = next.borrowed_electrical_connectivity();
    let dropped_ports = dropped_single_terminal_port_nets(project, before_graph, after_graph, &removed_ports_by_net);
    if !dropped_ports.is_empty() {
        return Err(CommandError::InvalidParams(format!(
            "Merging this sheet would change the netlist: removing port(s) {} leaves a single-terminal net that cannot retain a persistent net identity; add a net label or connect another terminal before merging.",
            dropped_ports.join(", ")
        )));
    }
    let retired_ports = retired_persistent_port_nets(project, before_graph, &removed_ports_by_net, &child_label_ids);
    if !retired_ports.is_empty() {
        return Err(CommandError::InvalidParams(format!(
            "Merging this sheet would retire a persistent net identity: removing port(s) {} leaves no surviving terminal, label, or port anchor for a net with authored persistent properties; add a net label or connect terminals before merging.",
            retired_ports.join(", ")
        )));
    }
    if !same_merged_netlist(before_graph, after_graph, &removed_ports_by_net, &child_label_ids, &surviving_junctions) {
        return Err(CommandError::InvalidParams("Merging this sheet would change the netlist.".into()));
    }
    next.validate_hierarchy().map_err(CommandError::InvalidParams)?;
    next.numeric_id_high_water = Some(next.allocation_high_water().max(cursor.saturating_sub(1)));
    crate::clipboard::validate_candidate(next)
}

impl Session {
    /// Build the candidate merged project and its relocated label anchors for `plan`.
    /// Shared by [`Self::preview_merge`] and [`Self::merge_sheet`].
    fn build_merge_candidate(&self, project: &Project, plan: &MergePreview) -> Result<(Project, BTreeMap<Anchor, Anchor>), CommandError> {
        let relocated = relocated_label_anchors(project, plan);
        let mut cursor = self.next_object_id()?;
        let next = merge(project, plan, &mut cursor)?;
        crate::limits::check("part_instances", crate::schematic::MAX_SYMBOLS, next.components.len()).map_err(CommandError::CapExceeded)?;
        crate::limits::check("wires", crate::schematic::wiring::MAX_WIRES, next.sheets.iter().map(|sheet| sheet.wires.len()).sum())
            .map_err(CommandError::CapExceeded)?;
        Ok((next, relocated))
    }

    /// Report what merging a child sheet back into its parent sheet would move, remove and
    /// conflict with, at the current revision. Runs the same non-publishing preparation as
    /// Apply (including net reconciliation with relocated anchors and relation checks) and
    /// publishes nothing.
    pub(crate) fn preview_merge(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_sheet(params.get("sheet").and_then(Value::as_str))?;
        let mut preview = merge_plan(project, target.id())?;
        if preview.can_merge {
            // Run the same candidate construction and non-publishing preparation that Apply runs,
            // so can_merge promises only what Apply will accept and publish.
            let prepared = self
                .build_merge_candidate(project, &preview)
                .and_then(|(next, relocated)| self.prepare_change_with_relocated_anchors(next, &relocated));
            match prepared {
                Ok(prepared) => {
                    let new_parent_index = if preview.child_index < preview.parent_index { preview.parent_index - 1 } else { preview.parent_index };
                    if let Some(parent_after) = prepared.snapshot.sheets.get(new_parent_index) {
                        preview.junctions.retain(|id| {
                            id.strip_prefix("junction-")
                                .and_then(|raw| raw.parse::<u64>().ok())
                                .is_some_and(|jid| parent_after.junctions.contains_key(&jid))
                        });
                        preview.no_connects.retain(|marker| match marker {
                            Attachment::Pin(_) => true,
                            Attachment::WireEnd(target) => target.ordinal().is_some_and(|jid| parent_after.no_connect_ends.contains(&jid)),
                        });
                    }
                }
                Err(error) => {
                    preview.can_merge = false;
                    preview.refusal = Some(error.to_string());
                }
            }
        }
        Ok(json!({"revision":self.revision(), "merge_preview":preview}))
    }

    /// Merge a child sheet back into its parent sheet as one undo step.
    /// Refusals leave the project, revision and history unchanged.
    pub(crate) fn merge_sheet(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_sheet(params.get("sheet").and_then(Value::as_str))?;
        let plan = merge_plan(project, target.id())?;
        let (next, relocated) = self.build_merge_candidate(project, &plan)?;
        self.change_with_relocated_anchors(next, relocated)
    }
}
