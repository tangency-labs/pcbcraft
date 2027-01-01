//! Read-only disconnected copper island review data model and deterministic ordering.
//!
//! Reads connectivity exclusively from [`pcbcraft_engine::board::fill::Fill::island_connectivity`]
//! — the exact current-fill classification used to color and hatch the 2D board canvas.
//! Never recalculates connectivity from zone outlines, direct contact counts or mesh proximity.
use super::PourKey;
use egui::Color32;
use pcbcraft_chrome::{pour_inspector as chrome, units};
use pcbcraft_engine::{
    board::{
        fill::{Fill, FillIdentity, IslandConnectivity, IslandStatus, ProblemKind, island_point},
        setup::LayerPurpose,
        view::BoardView,
    },
    schematic::Point,
};
use std::{cmp::Reverse, collections::BTreeMap};
use uuid::Uuid;

/// Exact non-durable fill authority binding an island target to one opening, authored revision,
/// board target, fill authority, slot stamp and immutable `Fill` instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FillAuthority {
    pub(crate) opening: u64,
    pub(crate) revision: u64,
    pub(crate) identity: FillIdentity,
}

/// Addresses one retained copper patch strictly within its exact fill result.
/// An island index is never a durable identity across refills, edits, undo/redo, removal or
/// board switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IslandTarget {
    pub(crate) authority: FillAuthority,
    pub(crate) key: PourKey,
    pub(crate) zone_index: usize,
    pub(crate) island_index: usize,
}

/// Counts of retained copper islands by connectivity classification from the current fill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct IslandCounts {
    pub(crate) floating: usize,
    pub(crate) split: usize,
    pub(crate) unanchored: usize,
    pub(crate) unknown: usize,
    /// Connected retained patches with no direct pad or via contact that reach the net's
    /// reference terminal group indirectly through tracks, arcs or overlapping copper.
    /// Counted to distinguish indirect connections from isolated copper; never flagged.
    pub(crate) indirect_connected: usize,
}

impl IslandCounts {
    /// Total number of affected (non-connected) retained patches requiring review.
    pub(crate) fn flagged(self) -> usize {
        self.floating + self.split + self.unanchored + self.unknown
    }

    /// Record one retained patch's classification into these counts.
    ///
    /// Increments the matching non-connected counter (`floating`, `split`, `unanchored`, or
    /// `unknown`). For `Connected` patches, increments `indirect_connected` only when the patch
    /// has no direct pad or via contact (`connectivity.indirect_only()`) and leaves flagged
    /// counts unchanged.
    pub(crate) fn observe(&mut self, connectivity: IslandConnectivity) {
        match connectivity.status {
            IslandStatus::Connected => {
                if connectivity.indirect_only() {
                    self.indirect_connected += 1;
                }
            }
            IslandStatus::Floating => self.floating += 1,
            IslandStatus::Split => self.split += 1,
            IslandStatus::Unanchored => self.unanchored += 1,
            IslandStatus::Unknown => self.unknown += 1,
        }
    }

    /// Concise breakdown of non-zero flagged statuses (e.g. `"2 floating, 1 split"`).
    pub(crate) fn summary_parts(self) -> String {
        let mut parts = Vec::new();
        if self.floating > 0 {
            parts.push(format!("{} floating", self.floating));
        }
        if self.split > 0 {
            parts.push(format!("{} split", self.split));
        }
        if self.unanchored > 0 {
            parts.push(format!("{} unanchored", self.unanchored));
        }
        if self.unknown > 0 {
            parts.push(format!("{} unknown", self.unknown));
        }
        parts.join(", ")
    }
}

/// One authored pour whose fill was skipped or unavailable inside a completed `Fill`
/// (such as `ProblemKind::NetUnavailable` for an inactive or ambiguous net).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IncompleteZone {
    pub(crate) zone: Uuid,
    pub(crate) net: String,
    pub(crate) message: String,
}

/// One flagged retained copper patch surfaced in the Pour Inspector island review and optional
/// DRC card supplemental warnings list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct IslandReviewEntry {
    pub(crate) target: IslandTarget,
    pub(crate) stack_index: usize,
    pub(crate) priority: u16,
    pub(crate) net_id: Uuid,
    pub(crate) net: String,
    pub(crate) layer: String,
    pub(crate) layer_color: Color32,
    pub(crate) pour_label: String,
    pub(crate) connectivity: IslandConnectivity,
    pub(crate) area_nm2: f64,
    pub(crate) bounds_nm: [f64; 4],
    /// Verified point strictly on retained copper (`island.region.contains == Ok(Some(true))`),
    /// never the center of a hole or void, or `None` when no strictly interior integer point
    /// could be verified.
    pub(crate) location: Option<Point>,
}

impl IslandReviewEntry {
    /// Human-readable status label (`"Floating"`, `"Split"`, `"Unanchored"`, `"Unknown"`, or
    /// `"Connected"`) for row headers, details, and accessibility text.
    pub(crate) fn status_label(&self) -> &'static str {
        match self.connectivity.status {
            IslandStatus::Floating => "Floating",
            IslandStatus::Split => "Split",
            IslandStatus::Unanchored => "Unanchored",
            IslandStatus::Unknown => "Unknown",
            IslandStatus::Connected => "Connected",
        }
    }

    /// Matches the 2D canvas warning accent palette used for disconnected copper patterns.
    pub(crate) fn status_color(&self) -> Color32 {
        match self.connectivity.status {
            IslandStatus::Floating => Color32::from_rgb(255, 127, 98),
            IslandStatus::Split | IslandStatus::Unanchored => Color32::from_rgb(255, 215, 96),
            IslandStatus::Unknown => Color32::from_rgb(210, 215, 224),
            IslandStatus::Connected => Color32::from_rgb(120, 200, 140),
        }
    }

    /// Plain-English explanation of why this retained patch is flagged, distinguishing indirect
    /// copper-group connections from genuinely isolated material.
    pub(crate) fn reason(&self) -> &'static str {
        match self.connectivity.status {
            IslandStatus::Floating => "Isolated copper: no same-net pad or via is reachable anywhere in this patch's copper group.",
            IslandStatus::Split if self.connectivity.indirect_only() => {
                "Indirectly connected to a split same-net pad or via group (via track, arc or pour), but disconnected from the net's reference group."
            }
            IslandStatus::Split => "Directly contacts a same-net pad or via, but this copper group is split from the net's reference terminal group.",
            IslandStatus::Unanchored if self.connectivity.indirect_only() => {
                "Indirectly connected to a via through tracks, arcs or overlapping pours on a net with no pad reference."
            }
            IslandStatus::Unanchored => "Directly contacts a via on a net with no pad reference terminal.",
            IslandStatus::Unknown => "Net membership could not be resolved reliably for this copper group.",
            IslandStatus::Connected => "Connected to the net's reference terminal group.",
        }
    }

    /// Concise direct vs indirect pad/via contact description for rows and details.
    pub(crate) fn contacts_summary(&self) -> String {
        let c = self.connectivity;
        match c.status {
            IslandStatus::Floating => "0 direct pads, 0 direct vias · isolated".to_owned(),
            IslandStatus::Split | IslandStatus::Unanchored if c.indirect_only() => {
                format!("No direct pad/via · indirect ({}, {} in group)", plural(c.group_pads, "pad"), plural(c.group_vias, "via"))
            }
            IslandStatus::Split | IslandStatus::Unanchored => {
                format!(
                    "Direct: {}, {} (group: {}, {})",
                    plural(c.direct_pads, "pad"),
                    plural(c.direct_vias, "via"),
                    plural(c.group_pads, "pad"),
                    plural(c.group_vias, "via")
                )
            }
            IslandStatus::Unknown => {
                format!("Direct: {}, {} · unresolved group", plural(c.direct_pads, "pad"), plural(c.direct_vias, "via"))
            }
            IslandStatus::Connected if c.indirect_only() => {
                format!("Indirect connection ({}, {} in group)", plural(c.group_pads, "pad"), plural(c.group_vias, "via"))
            }
            IslandStatus::Connected => {
                format!("Direct: {}, {}", plural(c.direct_pads, "pad"), plural(c.direct_vias, "via"))
            }
        }
    }

    /// Format this patch's retained copper area in square millimetres for inspector and DRC rows.
    pub(crate) fn area_text(&self) -> String {
        chrome::format_area_mm2(self.area_nm2)
    }

    /// Format this patch's verified retained-copper coordinate in `unit`, or return
    /// `"location unavailable"` when no strictly interior copper point could be verified.
    pub(crate) fn location_text(&self, unit: units::Unit) -> String {
        match self.location {
            Some(point) => format!("({}, {})", units::label(point.x_nm, unit), units::label(point.y_nm, unit)),
            None => "location unavailable".to_owned(),
        }
    }

    /// Build the full screen-reader label for this patch in `unit`, including status, net, layer,
    /// pour label, area, `"at <coords>"` (or `"location unavailable"` when `location` is `None`),
    /// contact summary, and plain-English reason.
    pub(crate) fn accessible_label(&self, unit: units::Unit) -> String {
        let location = match self.location {
            Some(_) => format!("at {}", self.location_text(unit)),
            None => "location unavailable".to_owned(),
        };
        format!(
            "{} island on {} {} ({}) · area {} · {} · {} · {}",
            self.status_label(),
            self.net,
            self.layer,
            self.pour_label,
            self.area_text(),
            location,
            self.contacts_summary(),
            self.reason()
        )
    }

    /// Format the compact single-line summary shown in the DRC card's supplemental pour island
    /// warnings list, using `unit` for the verified copper location.
    pub(crate) fn drc_row_text(&self, unit: units::Unit) -> String {
        format!("{} · {} · {} ({}) · {} · {}", self.status_label(), self.net, self.layer, self.pour_label, self.area_text(), self.location_text(unit))
    }
}

/// Format a non-negative integer count with a regular English noun, returning `"1 <noun>"` for
/// `count == 1` and `"<count> <noun>s"` otherwise.
fn plural(count: usize, noun: &str) -> String {
    if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
}

/// Convert nanometre `[left, top, right, bottom]` bounds into a deterministic rounded
/// `(top, left, bottom, right)` sort key for stable island ordering.
fn bounds_sort_key(bounds: [f64; 4]) -> (i64, i64, i64, i64) {
    let [left, top, right, bottom] = bounds;
    (top.round() as i64, left.round() as i64, bottom.round() as i64, right.round() as i64)
}

/// Build board-wide counts, the deterministically ordered list of flagged retained copper
/// patches, and any skipped/unavailable authored-zone diagnostics from one exact completed `Fill`.
pub(crate) fn build_island_review(
    view: BoardView<'_>,
    fill: &Fill,
    authority: &FillAuthority,
    net_names: &BTreeMap<Uuid, String>,
    appearance: &crate::board_appearance::Appearance,
) -> (IslandCounts, Vec<IslandReviewEntry>, Vec<IncompleteZone>) {
    let stack_order: BTreeMap<Uuid, usize> =
        view.setup().into_iter().flat_map(|setup| setup.copper_stack()).enumerate().map(|(index, copper)| (copper.layer, index)).collect();
    let fallback_base = stack_order.len();
    let copper_layers: Vec<_> = view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).collect();
    let layer_info: BTreeMap<Uuid, (usize, String, Color32)> = copper_layers
        .iter()
        .enumerate()
        .map(|(catalog_index, layer)| {
            let stack_index = stack_order.get(&layer.id).copied().unwrap_or(fallback_base + catalog_index);
            (layer.id, (stack_index, layer.name.clone(), appearance.color(view, layer)))
        })
        .collect();
    let authored_zones = view.zones();
    let zone_priorities: BTreeMap<Uuid, u16> = authored_zones.iter().map(|zone| (zone.id, zone.options.priority)).collect();
    let zone_nets: BTreeMap<Uuid, Uuid> = authored_zones.iter().map(|zone| (zone.id, zone.net)).collect();

    let mut total_counts = IslandCounts::default();
    let mut entries = Vec::new();

    for (zone_index, zone_fill) in fill.zones.iter().enumerate() {
        let key = PourKey { zone: zone_fill.id, layer: zone_fill.layer };
        let (stack_index, layer_name, layer_color) =
            layer_info.get(&zone_fill.layer).cloned().unwrap_or((usize::MAX, "Unknown layer".to_owned(), Color32::GRAY));
        let priority = zone_priorities.get(&zone_fill.id).copied().unwrap_or(0);
        let net = net_names.get(&zone_fill.net).cloned().unwrap_or_else(|| crate::board_appearance::unnamed_net(zone_fill.net));
        let simple = zone_fill.id.simple().to_string();
        let pour_label = format!("P{priority} · #{}", &simple[..6]);

        for (island_index, island) in zone_fill.islands.iter().enumerate() {
            let connectivity = fill.island_connectivity(zone_index, island_index).unwrap_or(IslandConnectivity {
                component: pcbcraft_engine::board::fill::IslandComponent::Floating(island_index),
                status: IslandStatus::Unknown,
                direct_pad: false,
                direct_via: false,
                direct_pads: 0,
                direct_vias: 0,
                group_pads: 0,
                group_vias: 0,
            });
            total_counts.observe(connectivity);
            if connectivity.status == IslandStatus::Connected {
                continue;
            }
            let area_nm2 = island.region.area().map_or(0.0, |area| area.value_nm2.max(0.0));
            let bounds_nm = island.region.bounds_nm().unwrap_or([0.0; 4]);
            let location = island_point(island);
            entries.push(IslandReviewEntry {
                target: IslandTarget { authority: authority.clone(), key, zone_index, island_index },
                stack_index,
                priority,
                net_id: zone_fill.net,
                net: net.clone(),
                layer: layer_name.clone(),
                layer_color,
                pour_label: pour_label.clone(),
                connectivity,
                area_nm2,
                bounds_nm,
                location,
            });
        }
    }

    entries.sort_by_key(|entry| {
        (
            entry.stack_index,
            Reverse(entry.priority),
            entry.target.key.zone,
            bounds_sort_key(entry.bounds_nm),
            entry.location.map(|point| (0u8, point.y_nm, point.x_nm)).unwrap_or((1, i64::MAX, i64::MAX)),
            entry.target.island_index,
        )
    });

    let mut incomplete_by_zone: BTreeMap<Uuid, IncompleteZone> = BTreeMap::new();
    for problem in &fill.problems {
        if matches!(problem.kind, ProblemKind::NetUnavailable | ProblemKind::Unavailable) {
            incomplete_by_zone.entry(problem.zone).or_insert_with(|| {
                let net = zone_nets
                    .get(&problem.zone)
                    .map(|net_id| net_names.get(net_id).cloned().unwrap_or_else(|| crate::board_appearance::unnamed_net(*net_id)))
                    .unwrap_or_else(|| "Unknown net".to_owned());
                IncompleteZone { zone: problem.zone, net, message: problem.message.clone() }
            });
        }
    }
    let incomplete_zones: Vec<IncompleteZone> = incomplete_by_zone.into_values().collect();

    (total_counts, entries, incomplete_zones)
}

/// Step forward or backward through a list of length `len`, visiting every element once in
/// either direction before wrapping.
pub(crate) fn step_index(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match current {
        None => {
            if forward {
                0
            } else {
                len - 1
            }
        }
        Some(index) if index >= len => {
            if forward {
                0
            } else {
                len - 1
            }
        }
        Some(index) => {
            if forward {
                (index + 1) % len
            } else {
                (index + len - 1) % len
            }
        }
    })
}

/// Whether keyboard stepping in the Pour Inspector is allowed in this host and UI focus state.
/// Desktop hosts require OS window focus; browser hosts allow keys when the canvas/tab is active.
/// Never intercepts keys while disabled, collapsed, a popup is open, or a canvas tool owns input.
pub(crate) fn keyboard_ready(in_browser: bool, window_focused: bool, enabled: bool, collapsed: bool, popup_open: bool, tool_busy: bool) -> bool {
    enabled && !collapsed && !popup_open && !tool_busy && (in_browser || window_focused)
}

#[cfg(test)]
mod tests;
