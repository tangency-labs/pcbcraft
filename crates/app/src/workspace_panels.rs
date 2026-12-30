//! Per-view card placement and edge stacking stay outside the electrical session.
use crate::PcbApp;
#[cfg(not(target_arch = "wasm32"))]
use crate::editor_view::{ViewId, Workspace};
use egui::Rect;
use pcbcraft_chrome::workspace::panels::{Panel, PanelState, Position};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value, json};

pub(super) const LAYERS: usize = 0;
pub(super) const PROPERTIES: usize = 1;
pub(super) const FILTERS: usize = 2;
pub(super) const ROUTER: usize = 3;
/// Net Inspector, Comments, Pour Inspector and Voltage Drop each have their own slot, so opening one
/// never replaces or moves Properties.
pub(super) const NETS: usize = 4;
pub(super) const COMMENTS: usize = 5;
pub(super) const POURS: usize = 6;
pub(super) const VOLTAGE_DROP: usize = 7;
pub(super) const BROWSER: usize = 8;
pub(super) const PANEL_COUNT: usize = 9;

/// Fresh contextual cards reproduce the FigCraft left/right arrangement. The inspectors start
/// on the right, stacked under Properties above Selection filters.
pub(super) fn defaults() -> [Panel; PANEL_COUNT] {
    [
        Panel::new(Position::Left),
        Panel::new(Position::Right),
        Panel::new(Position::Right),
        Panel::new(Position::Floating),
        Panel::new(Position::Right),
        Panel::new(Position::Right),
        Panel::new(Position::Right),
        Panel::new(Position::Right),
        Panel::new(Position::Left),
    ]
}

/// Older arrangement records have the same edge defaults as new views.
pub(super) fn saved_defaults() -> SavedPanels {
    SavedPanels::capture(&defaults())
}

/// Named card identities keep local arrangement records independent of runtime slot ordering.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct SavedPanels {
    browser: PanelState,
    layers: PanelState,
    properties: PanelState,
    selection_filters: PanelState,
    router_settings: PanelState,
    /// Absent from records saved before the inspectors had their own slots; they take the defaults.
    net_inspector: PanelState,
    comments: PanelState,
    pour_inspector: PanelState,
    /// Left out while it has its default place, so builds without this panel still read the record.
    #[serde(skip_serializing_if = "is_default_voltage_drop")]
    voltage_drop: PanelState,
}

/// Whether the Voltage Drop card has its default place. Dropping any card gives every card an
/// explicit rank ([`insert_card`]); its own default rank orders it as no rank does ([`order`]).
fn is_default_voltage_drop(state: &PanelState) -> bool {
    let default_rank = STACK.iter().position(|&id| id == VOLTAGE_DROP);
    let dock_index = state.dock_index.filter(|&rank| Some(usize::from(rank)) != default_rank);
    PanelState { dock_index, ..*state } == Panel::new(Position::Right).saved_state()
}

impl Default for SavedPanels {
    fn default() -> Self {
        saved_defaults()
    }
}

impl SavedPanels {
    /// Capture positions without serializing any active pointer gesture.
    pub(super) fn capture(panels: &[Panel; PANEL_COUNT]) -> Self {
        Self {
            browser: panels[BROWSER].saved_state(),
            layers: panels[LAYERS].saved_state(),
            properties: panels[PROPERTIES].saved_state(),
            selection_filters: panels[FILTERS].saved_state(),
            router_settings: panels[ROUTER].saved_state(),
            net_inspector: panels[NETS].saved_state(),
            comments: panels[COMMENTS].saved_state(),
            pour_inspector: panels[POURS].saved_state(),
            voltage_drop: panels[VOLTAGE_DROP].saved_state(),
        }
    }
    /// Refuse invalid saved coordinates before adopting any part of the arrangement.
    pub(super) fn valid(&self) -> bool {
        [
            self.browser,
            self.layers,
            self.properties,
            self.selection_filters,
            self.router_settings,
            self.net_inspector,
            self.comments,
            self.pour_inspector,
            self.voltage_drop,
        ]
        .iter()
        .all(PanelState::valid)
    }
    /// Recreate runtime cards in their initial slot order with no drag ownership.
    pub(super) fn restore(&self) -> [Panel; PANEL_COUNT] {
        [
            Panel::from_state(self.layers),
            Panel::from_state(self.properties),
            Panel::from_state(self.selection_filters),
            Panel::from_state(self.router_settings),
            Panel::from_state(self.net_inspector),
            Panel::from_state(self.comments),
            Panel::from_state(self.pour_inspector),
            Panel::from_state(self.voltage_drop),
            Panel::from_state(self.browser),
        ]
    }
}

/// Default order also breaks ties when a card is reopened or a layout predates reordering.
const STACK: [usize; PANEL_COUNT] = [BROWSER, LAYERS, PROPERTIES, NETS, COMMENTS, ROUTER, POURS, VOLTAGE_DROP, FILTERS];

/// Use the saved column order, falling back to the default paint sequence.
pub(super) fn order(panels: &[Panel; PANEL_COUNT]) -> [usize; PANEL_COUNT] {
    let mut indices = STACK;
    indices.sort_by_key(|&i| {
        let state = panels[i].saved_state();
        if i == BROWSER && state.dock_last && state.dock_index.is_none() {
            return usize::MAX;
        }
        state.dock_index.map_or_else(|| STACK.iter().position(|&id| id == i).unwrap_or(STACK.len()), usize::from)
    });
    indices
}

/// A leading Browser measures its tree first. Elsewhere it shares the column allocation.
pub(super) fn deferred_browser(panels: &[Panel; PANEL_COUNT]) -> bool {
    panels[BROWSER].position() != Position::Floating && order(panels)[0] != BROWSER
}

/// Only pull a card up to an already painted neighbour. A reordered card above it may
/// still be waiting for its paint pass, in which case its measured slot must stay reserved.
pub(super) fn above(panels: &[Panel; PANEL_COUNT], index: usize, drawn: &[Rect; PANEL_COUNT]) -> Vec<Rect> {
    let side = panels[index].position();
    let mut out = Vec::new();
    for id in order(panels).into_iter().take_while(|i| *i != index) {
        if panels[id].position() == side {
            if id == BROWSER && deferred_browser(panels) {
                return Vec::new();
            }
            if !drawn[id].is_positive() && STACK.iter().position(|&i| i == id) > STACK.iter().position(|&i| i == index) {
                return Vec::new();
            }
            out.push(drawn[id]);
        }
    }
    out
}

/// Preview and commit the same insertion boundary for every draggable card.
pub(super) fn insert_card(
    ui: &egui::Ui,
    area: Rect,
    panels: &mut [Panel; PANEL_COUNT],
    cards: &[Rect; PANEL_COUNT],
    catalog: Option<(Position, Rect)>,
) {
    let Some((moving, (side, y, released))) = panels.iter().enumerate().find_map(|(i, p)| p.insertion().map(|request| (i, request))) else { return };
    let mut members: Vec<_> = order(panels).into_iter().filter(|&i| i != moving && on_side(panels, i, side, cards[i]).is_positive()).collect();
    let mut top = area.top();
    if let Some((edge, rect)) = catalog
        && edge == side
    {
        top = top.max(rect.bottom());
    }
    let at = members.partition_point(|&i| cards[i].center().y < y);
    if !released {
        let bottom = if at == 0 { top } else { cards[members[at - 1]].bottom() };
        let line = members.get(at).map_or(bottom + 6., |&i| (bottom + cards[i].top()) * 0.5);
        Panel::insertion_marker(ui, area, side, line, cards[moving].width());
        return;
    }
    panels[moving].set_position(side, None);
    members.insert(at, moving);
    // Keep the slots of hidden cards and the other column while normalizing older layouts.
    let mut replacement = members.iter().copied();
    for (rank, id) in order(panels).into_iter().enumerate() {
        let id = if members.contains(&id) { replacement.next().unwrap_or(id) } else { id };
        panels[id].set_dock_index(rank as u8);
    }
}

/// On wide boards the verification results can sit beside the dock without squeezing Properties.
#[cfg(not(target_arch = "wasm32"))]
pub(super) const WIDE_VERIFICATION: f32 = 1200.;

/// Keep the verification header and a scrollable body reachable even when a
/// floating inspector leaves only a thin strip of uncovered canvas.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn verification_space(canvas: Rect, covered: &[Rect]) -> Option<Rect> {
    pcbcraft_chrome::workspace::catalog::uncovered_where(canvas, covered, verification_fits)
}

#[cfg(not(target_arch = "wasm32"))]
fn verification_fits(rect: Rect) -> bool {
    rect.width() >= 320. && rect.height() >= 180.
}

/// A large floating panel can leave an uncovered strip too small for verification controls.
/// Prefer clear space, then the right dock, and finally overlay the canvas if both are exhausted.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn verification_area(canvas: Rect, dock: Rect, covered: &[Rect]) -> Rect {
    if canvas.width() >= WIDE_VERIFICATION
        && let Some(clear) = verification_space(canvas, covered)
    {
        return clear;
    }
    if verification_fits(dock) { dock } else { canvas }
}

/// Narrow schematic docks occupy the same horizontal space. A deferred Browser
/// needs a shared vertical allocation because its measured bottom is not available yet.
pub(super) fn shared_stack(canvas: Rect, schematic: bool, deferred: bool) -> bool {
    schematic && deferred && canvas.width() < pcbcraft_chrome::workspace::panels::COMPACT_HOST_WIDTH
}

/// Allocate slots in the saved order.
/// Floating panels consume no dock space.
pub(super) fn areas(
    canvas: Rect,
    browser: Rect,
    panels: &[Panel; PANEL_COUNT],
    visible: [bool; PANEL_COUNT - 1],
    schematic: bool,
    reserve_right: f32,
    catalog: Option<(Position, Rect)>,
) -> [Rect; PANEL_COUNT] {
    let mut result = [canvas; PANEL_COUNT];
    let deferred = browser.is_positive() && deferred_browser(panels);
    let shared = shared_stack(canvas, schematic, deferred);
    for side in [Position::Left, Position::Right] {
        if shared && side == Position::Right {
            break;
        }
        let bottom = if side == Position::Right { canvas.bottom() - reserve_right } else { canvas.bottom() };
        let members: Vec<_> = order(panels)
            .into_iter()
            .filter(|&i| {
                let position = panels[i].position();
                let shown = if i == BROWSER { deferred } else { visible[i] };
                shown && position != Position::Floating && (shared || position == side)
            })
            .collect();
        if members.is_empty() {
            continue;
        }
        let top = if browser.is_positive()
            && !deferred
            && panels[BROWSER].position() != Position::Floating
            && (side == panels[BROWSER].position() || (schematic && canvas.width() < pcbcraft_chrome::workspace::panels::COMPACT_HOST_WIDTH))
        {
            browser.bottom()
        } else {
            canvas.top()
        };
        let top = catalog.filter(|(edge, rect)| (shared || *edge == side) && rect.is_positive()).map_or(top, |(_, rect)| top.max(rect.bottom()));
        let height = (bottom - top).max(0.0);
        let filter_limit = if members.len() == 1 { height } else { height * 0.45 };
        let wanted: Vec<_> = members
            .iter()
            .map(|&i| {
                let preferred = panels[i].wanted_height();
                if i == FILTERS {
                    Some(preferred.unwrap_or(pcbcraft_chrome::workspace::panels::FILTER_DOCK_HEIGHT).min(filter_limit))
                } else {
                    preferred
                }
            })
            .collect();
        let mut y = top;
        for (id, each) in members.into_iter().zip(share(height, &wanted)) {
            let height = if id == FILTERS {
                each.min(panels[id].wanted_height().unwrap_or(pcbcraft_chrome::workspace::panels::FILTER_DOCK_HEIGHT))
            } else {
                each
            };
            result[id] = Rect::from_min_max(egui::pos2(canvas.left(), y), egui::pos2(canvas.right(), y + height));
            y += height;
        }
    }
    result
}

/// Share `height` between cards stacked in one column. A card whose wanted height fits within an
/// even share gets exactly that, and what it leaves is shared again among the rest, so short
/// cards stop clipping their neighbours while long ones split the remaining room evenly. A card
/// with no wanted height takes an even share of what is left. The last card can grow into any unused
/// space immediately. Its scroll area still shrinks to fit short content.
fn share(height: f32, wanted: &[Option<f32>]) -> Vec<f32> {
    let mut heights = vec![0.0; wanted.len()];
    let mut open: Vec<usize> = (0..wanted.len()).collect();
    let mut room = height.max(0.0);
    while !open.is_empty() {
        let even = room / open.len() as f32;
        let fits: Vec<usize> = open.iter().copied().filter(|i| wanted[*i].is_some_and(|wanted| wanted <= even)).collect();
        if fits.is_empty() {
            open.iter().for_each(|i| heights[*i] = even);
            return heights;
        }
        for i in fits {
            heights[i] = wanted[i].unwrap_or_default();
            room -= heights[i];
            open.retain(|open| *open != i);
        }
    }
    // Capping the final card at its previous measurement clips new rows for one frame
    // and can introduce a scrollbar that shifts click targets even in a one-card column.
    if let Some(last) = heights.last_mut() {
        *last += room.max(0.0);
    }
    heights
}

/// In the Compact panel style, start a docked card directly beneath the cards already drawn
/// above it in the same column, instead of at its precomputed share of the column, so a column
/// reads as one stack with no canvas between its cards. `above` holds the rectangles actually
/// shown this frame for earlier cards on the same side; empty or hidden ones are ignored. The
/// slot keeps its bottom edge and becomes empty when the cards above exhaust it. Floating
/// style, and slots with nothing above, are unchanged.
pub(super) fn follow(slot: Rect, above: impl IntoIterator<Item = Rect>, compact: bool) -> Rect {
    if !compact || !slot.is_positive() {
        return slot;
    }
    match above.into_iter().filter(|rect| rect.is_positive()).map(|rect| rect.bottom()).reduce(f32::max) {
        Some(bottom) => Rect::from_min_max(egui::pos2(slot.left(), bottom.min(slot.bottom())), slot.max),
        _ => slot,
    }
}

/// The shown rectangle of card `index` when it is docked on `side`; nothing otherwise.
pub(super) fn on_side(panels: &[Panel; PANEL_COUNT], index: usize, side: Position, rect: Rect) -> Rect {
    if panels[index].position() == side && side != Position::Floating { rect } else { Rect::NOTHING }
}

/// Only docked cards reserve space for the canvas navigation bar.
pub(super) fn docked_cards(panels: &[Panel; PANEL_COUNT], cards: &[Rect; PANEL_COUNT]) -> [Rect; PANEL_COUNT] {
    std::array::from_fn(|i| if panels[i].position() == Position::Floating { Rect::NOTHING } else { cards[i] })
}

/// The top card on each edge bounds the breadcrumb and count, regardless of its identity.
pub(super) fn heading_edges(panels: &[Panel; PANEL_COUNT], cards: &[Rect; PANEL_COUNT], catalog: Option<(Position, Rect)>) -> [Rect; 2] {
    [Position::Left, Position::Right].map(|side| {
        panels
            .iter()
            .zip(cards)
            .filter(|(p, r)| p.position() == side && r.is_positive())
            .map(|(_, r)| *r)
            .chain(catalog.filter(|(edge, rect)| *edge == side && rect.is_positive()).map(|(_, rect)| rect))
            .min_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap_or(Rect::NOTHING)
    })
}

impl PcbApp {
    /// Apply a card position atomically through the GUI/live shared placement state. Layers
    /// requires a PCB view; Properties also supports definition panes. Unknown panels, bad
    /// coordinates and unavailable views change nothing.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_panel_position(&mut self, id: ViewId, params: &Value) -> Result<(), String> {
        let view = self
            .views
            .view(id)
            .filter(|view| view.library.is_some() || view.definition.is_some() || !view.unavailable())
            .ok_or("Panel placement requires an available editor view")?;
        let panel = match params["panel"].as_str() {
            Some("layers") if !view.auxiliary() && view.workspace == Workspace::Board => LAYERS,
            Some("properties") => PROPERTIES,
            Some("preview") if view.library.is_some() => PROPERTIES,
            Some("browser") if !view.auxiliary() => BROWSER,
            Some("selection_filters") if !view.auxiliary() => FILTERS,
            Some("net_inspector") if !view.auxiliary() => NETS,
            Some("comments") if !view.auxiliary() => COMMENTS,
            Some("pour_inspector") if !view.auxiliary() && view.workspace == Workspace::Board => POURS,
            Some("voltage_drop") if !view.auxiliary() && view.workspace == Workspace::Board => VOLTAGE_DROP,
            _ => return Err("That panel is unavailable in this workspace".into()),
        };
        let position = match params["position"].as_str() {
            Some("left") => Position::Left,
            Some("right") => Position::Right,
            Some("floating") => Position::Floating,
            _ => return Err("Use left, right or floating for panel position".into()),
        };
        let at = match (params.get("x"), params.get("y")) {
            (None, None) => None,
            (Some(x), Some(y)) if position == Position::Floating => {
                let (x, y) = (x.as_f64().ok_or("x must be a number")?, y.as_f64().ok_or("y must be a number")?);
                Some([x as f32, y as f32])
            }
            _ => return Err("Floating coordinates require both x and y".into()),
        };
        let size = match (params.get("width"), params.get("height")) {
            (None, None) => view.panels[panel].saved_state().size,
            (Some(width), Some(height))
                if position == Position::Floating
                    && ((view.library.is_some() && panel == PROPERTIES) || [BROWSER, NETS, COMMENTS, POURS, VOLTAGE_DROP].contains(&panel)) =>
            {
                Some([width.as_f64().ok_or("width must be a number")? as f32, height.as_f64().ok_or("height must be a number")? as f32])
            }
            _ => return Err("Dimensions require both width and height, for a floating Library Preview or inspector".into()),
        };
        let state = PanelState { position, at, size, dock_last: false, dock_index: view.panels[panel].saved_state().dock_index };
        if !state.valid() {
            return Err("Panel coordinates are out of range".into());
        }
        self.views.view_mut(id).ok_or("The addressed view closed")?.panels[panel] = Panel::from_state(state);
        Ok(())
    }

    /// Cancel a card drag before Escape reaches a canvas tool, restoring its previous anchor.
    pub(super) fn take_panel_escape(&mut self, ctx: &egui::Context) -> bool {
        if !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return false;
        }
        let mut cancelled = false;
        for panel in &mut self.views.active.panels {
            cancelled |= panel.cancel_drag();
        }
        cancelled |= self.power_tree.cancel_drag();
        if cancelled {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            ctx.request_repaint();
        }
        cancelled
    }
}

/// Inspection uses stable panel identities, with placement expressed in logical host coordinates.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn inspect(panels: &[Panel; PANEL_COUNT]) -> Value {
    json!({
        "browser": panels[BROWSER].saved_state(),
        "layers": panels[LAYERS].saved_state(),
        "properties": panels[PROPERTIES].saved_state(),
        "selection_filters": panels[FILTERS].saved_state(),
        "net_inspector": panels[NETS].saved_state(),
        "comments": panels[COMMENTS].saved_state(),
        "pour_inspector": panels[POURS].saved_state(),
        "voltage_drop": panels[VOLTAGE_DROP].saved_state(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn verification_controls_reject_a_shallow_uncovered_strip() {
        let canvas = Rect::from_min_max(pos2(0., 0.), pos2(1400., 400.));
        let inspector = Rect::from_min_max(canvas.min, pos2(1400., 370.));
        assert_eq!(verification_space(canvas, &[inspector]), None);
        assert_eq!(verification_space(canvas, &[]), Some(canvas));
    }

    #[test]
    fn verification_controls_choose_a_smaller_region_that_fits() {
        let canvas = Rect::from_min_max(pos2(0., 0.), pos2(1400., 400.));
        let inspector = Rect::from_min_max(canvas.min, pos2(1080., 250.));
        // The 1400 × 150 strip below the inspector has more area than the usable space beside it.
        assert_eq!(pcbcraft_chrome::workspace::catalog::uncovered(canvas, &[inspector]).height(), 150.);
        assert_eq!(verification_space(canvas, &[inspector]), Some(Rect::from_min_max(pos2(1080., 0.), canvas.max)));
        let narrow = Rect::from_min_max(canvas.min, pos2(1081., 250.));
        assert_eq!(verification_space(canvas, &[narrow]), None);
    }

    /// Short cards keep their own height and the rest share what they leave.
    #[test]
    fn a_column_gives_spare_room_to_the_cards_that_need_it() {
        assert_eq!(share(600., &[Some(380.)]), vec![600.]);
        assert_eq!(share(600., &[None, None, None]), vec![200., 200., 200.]);
        assert_eq!(share(600., &[Some(100.), None, Some(500.)]), vec![100., 250., 250.]);
        assert_eq!(share(600., &[Some(100.), Some(50.), Some(80.)]), vec![100., 50., 450.], "the last card can grow");
        assert_eq!(share(300., &[Some(400.), Some(400.)]), vec![150., 150.]);
    }

    #[test]
    fn filters_leave_room_for_inspector_bodies_in_a_crowded_column() {
        let canvas = Rect::from_min_max(pos2(0., 0.), pos2(1280., 600.));
        let slots = areas(canvas, Rect::NOTHING, &defaults(), [false, true, true, false, true, true, true, false], false, 0., None);
        for id in [PROPERTIES, NETS, COMMENTS, POURS, FILTERS] {
            assert_eq!(slots[id].height(), 120.);
        }
        assert_eq!(slots[POURS].bottom(), slots[FILTERS].top());
        assert_eq!(slots[FILTERS].bottom(), canvas.bottom());
        let slots = areas(canvas, Rect::NOTHING, &defaults(), [false, false, true, false, false, false, false, false], false, 0., None);
        assert_eq!(slots[FILTERS].height(), pcbcraft_chrome::workspace::panels::FILTER_DOCK_HEIGHT);
    }

    #[test]
    fn deferred_browser_and_opposite_inspector_share_only_narrow_schematic_slots() {
        let mut panels = defaults();
        panels[NETS].set_dock_index(0);
        panels[BROWSER].set_dock_index(1);
        panels[BROWSER].set_position(Position::Left, None);
        for width in [420., 1200.] {
            let canvas = Rect::from_min_max(pos2(0., 0.), pos2(width, 800.));
            let slots = areas(canvas, canvas, &panels, [false, false, false, false, true, false, false, false], true, 0., None);
            if width < 600. {
                assert!(slots[NETS].is_positive() && slots[BROWSER].is_positive());
                assert_eq!(slots[NETS].bottom(), slots[BROWSER].top());
            } else {
                assert_eq!(slots[NETS], canvas);
                assert_eq!(slots[BROWSER], canvas);
            }
        }
    }

    /// Compact columns close up under the card drawn above; Floating keeps the shared split.
    #[test]
    fn compact_cards_follow_the_card_above() {
        let slot = Rect::from_min_max(pos2(0., 400.), pos2(300., 800.));
        let properties = Rect::from_min_max(pos2(40., 0.), pos2(300., 220.));
        assert_eq!(follow(slot, [properties], true), Rect::from_min_max(pos2(0., 220.), pos2(300., 800.)));
        assert_eq!(follow(slot, [properties], false), slot, "floating keeps its split");
        assert_eq!(follow(slot, [Rect::NOTHING], true), slot, "a hidden card above is ignored");
        for bottom in [800., 900.] {
            let exhausted = follow(slot, [Rect::from_min_max(pos2(40., 0.), pos2(300., bottom))], true);
            assert_eq!(exhausted.bottom(), slot.bottom());
            assert_eq!(exhausted.height(), 0., "an exhausted column hides the next card instead of reusing its slot");
        }
        let mut panels = defaults();
        panels[PROPERTIES].set_position(Position::Right, None);
        panels[FILTERS].set_position(Position::Left, None);
        assert_eq!(on_side(&panels, PROPERTIES, Position::Left, properties), Rect::NOTHING);
        assert_eq!(on_side(&panels, PROPERTIES, Position::Right, properties), properties);
    }
}
