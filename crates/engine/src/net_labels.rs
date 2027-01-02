//! Named electrical anchors and shared revision-checked editing commands.
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Place a local, global or bus text label.
pub const ADD: &str = "schematic.place_net_label";
/// Change a named anchor's properties, orientation or position.
pub const SET: &str = "schematic.set_net_label";
/// Remove a named anchor and wires directly attached to its identity.
pub const DELETE: &str = "schematic.delete_net_label";
/// Per-sheet limit independent of component and wire counts.
pub const MAX_LABELS: usize = 256;
/// Refusal for a shape on a local or bus label, from commands and stored documents alike.
const SHAPE_NEEDS_GLOBAL: &str = "only a global label has a shape";
/// Refusal returned whenever a command or document tries to end a wire on a bus label.
pub(crate) const BUS_WIRE_ENDPOINT_REFUSAL: &str = "a bus label cannot end a wire; connect its members through ordinary labels";

pub mod bus;
pub mod name_loss;

/// Text labels are sheet-scoped, global or a sheet-scoped vector bus; power symbols use
/// native definitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Local,
    Global,
    /// Names a range of member nets (see [`bus`]); each member joins the same-sheet net of
    /// that member name.
    Bus,
}
impl Style {
    /// Whether matching names connect outside this sheet.
    pub fn global(self) -> bool {
        self == Self::Global
    }
    /// Whether the label is a single-net contact at its anchor. A bus label stands for several
    /// nets, so it touches no pin or wire and cannot end a wire.
    pub fn contact(self) -> bool {
        self != Self::Bus
    }
}

/// A named electrical anchor, without a component reference, footprint or hidden supply pin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub id: u64,
    pub name: String,
    pub style: Style,
    /// Signal direction drawn by a global label's outline. Only global labels carry one; it
    /// changes the drawing, never which names connect. Absent means the plain global tag.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "shape")]
    pub shape: Option<Shape>,
    pub at: Point,
    pub rotation: u16,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "text_layout")]
    pub text: Option<schematic::fields::Layout>,
}
/// Global-label shapes share the five hierarchical interface directions and spellings.
pub type Shape = crate::hierarchy::Direction;
/// Omission means no shape; an explicit null in a stored record is refused like `text`. Only
/// one of the five strings is accepted, never serde's map form such as `{"input": null}`.
fn shape<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Shape>, D::Error> {
    let spelling = String::deserialize(d)?;
    parse_shape(&spelling).map(Some).ok_or_else(|| serde::de::Error::custom(format!("unknown global label shape {spelling:?}")))
}
/// The shape a stored or command spelling names, or `None` for any other text.
pub(crate) fn parse_shape(spelling: &str) -> Option<Shape> {
    Shape::ALL.into_iter().find(|shape| shape.as_str() == spelling)
}
/// Omission preserves legacy text; explicit null cannot erase an authored appearance.
fn text_layout<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<schematic::fields::Layout>, D::Error> {
    schematic::fields::Layout::deserialize(d).map(Some)
}
/// Where an automatic local or bus name sits in label space: this far along the label and one grid
/// step above it, or below it once mirrored.
const NAME_ALONG_NM: i64 = schematic::GRID_NM * 4 / 10;
/// A label-space offset turned to a label's `rotation` in sheet axes (positive y points down).
fn turned(at: Point, rotation: u16) -> Point {
    let Point { x_nm: x, y_nm: y } = at;
    let (x_nm, y_nm) = match rotation {
        90 => (y, x.saturating_neg()),
        180 => (x.saturating_neg(), y.saturating_neg()),
        270 => (y.saturating_neg(), x),
        _ => (x, y),
    };
    Point { x_nm, y_nm }
}
impl Label {
    /// The explicit layout that draws a local or bus label's name where it is drawn without one.
    /// Names run towards the anchor on a label turned by 180 degrees and away from it otherwise.
    pub fn automatic_text(&self) -> schematic::fields::Layout {
        schematic::fields::Layout {
            offset: Some(Point { x_nm: NAME_ALONG_NM, y_nm: -schematic::GRID_NM }),
            align: if self.rotation == 180 { schematic::TextAlign::End } else { schematic::TextAlign::Start },
            ..Default::default()
        }
    }
    /// Turn the label to `rotation`. A name that [`Self::mirror`] put on the other side of a local
    /// or bus label keeps its side and is aligned for the new rotation, so it still runs clear of
    /// the anchor. Any other authored layout is left as it is, and so is a label already turned so.
    pub fn set_rotation(&mut self, rotation: u16) {
        if self.rotation == rotation {
            return;
        }
        self.rotation = rotation;
        if !self.style.global() && self.mirrored_beside() {
            let align = self.automatic_text().align;
            if let Some(text) = &mut self.text {
                text.align = align;
            }
        }
    }
    /// Whether the stored layout is one that [`Self::mirror`] gives a local or bus name: beside the
    /// label at the automatic distance, with nothing else set. A centred name was placed by hand.
    fn mirrored_beside(&self) -> bool {
        self.text.as_ref().is_some_and(|text| {
            text.offset.is_some_and(|at| at.x_nm == NAME_ALONG_NM && at.y_nm.abs() == schematic::GRID_NM)
                && text.align != schematic::TextAlign::Middle
                && *text == (schematic::fields::Layout { offset: text.offset, align: text.align, ..Default::default() })
        })
    }
    /// Drop a layout that says nothing: one that draws a local or bus name at its automatic place,
    /// and, when a label `was` local or bus and becomes global, the place beside it that a mirror
    /// chose, since a tag holds its name inside.
    fn tidy_text(&mut self, was: Option<Style>) {
        let idle = if self.style.global() {
            was.is_some_and(|was| !was.global()) && self.mirrored_beside()
        } else {
            self.text.as_ref() == Some(&self.automatic_text())
        };
        if idle {
            self.text = None;
        }
    }
    /// Reflect the label across one screen axis about its anchor, which stays where it is. The
    /// label flips its direction along the axis; a name placed by offset, and the name of every
    /// local or bus label, moves to its mirrored place, still reading the same way. A tag is
    /// symmetric across its own direction, so that mirror leaves it unchanged. The same mirror
    /// twice restores the label; a name back at its automatic place carries no layout again.
    pub fn mirror(&mut self, axis: schematic::MirrorAxis) {
        let (from, horizontal) = (self.rotation, axis == schematic::MirrorAxis::Horizontal);
        let automatic = self.automatic_text();
        self.rotation = (if horizontal { 540 - from % 360 } else { 360 - from % 360 }) % 360;
        let mut text = match (&self.text, self.style.global()) {
            (None, true) => return,
            (Some(text), true) if text.offset.is_none() => return,
            (Some(text), _) => text.clone(),
            (None, false) => automatic.clone(),
        };
        let at = turned(text.offset.or(automatic.offset).unwrap_or(Point { x_nm: 0, y_nm: 0 }), from);
        let at = if horizontal { Point { x_nm: at.x_nm.saturating_neg(), ..at } } else { Point { y_nm: at.y_nm.saturating_neg(), ..at } };
        text.offset = Some(turned(at, (360 - self.rotation) % 360));
        // A name lying along the mirrored axis swaps which end sits on its offset.
        if (text.rotation % 180 == 0) == horizontal {
            text.align = match text.align {
                schematic::TextAlign::Start => schematic::TextAlign::End,
                schematic::TextAlign::End => schematic::TextAlign::Start,
                schematic::TextAlign::Middle => schematic::TextAlign::Middle,
            };
        }
        self.text = (self.style.global() || text != self.automatic_text()).then_some(text);
    }
    /// Stable command identity independent of the displayed name.
    pub fn object_id(&self) -> String {
        format!("net-label-{}", self.id)
    }
    /// Editable properties and, for a single-net label, the endpoint accepted by draw-wire
    /// commands.
    pub fn inspect(&self) -> Value {
        let mut value = json!({"id":self.object_id(),"name":self.name,"style":self.style,"at":self.at,"rotation":self.rotation});
        if self.style.contact() {
            value["endpoint"] = WireEndpoint::NetLabel(self.id).inspect();
        }
        if let Some(shape) = self.shape {
            value["shape"] = json!(shape);
        }
        if let Some(text) = &self.text {
            value["text"] = json!(text);
        }
        value
    }
}
impl Project {
    /// Resolve scalar name variables for connectivity and presentation without rewriting the
    /// authored label. Unknowns or values outside native net-name limits keep the literal name.
    /// Formatting markers remain part of the net identity; this never strips an overbar.
    pub fn resolved_net_name<'a>(&self, name: &'a str) -> std::borrow::Cow<'a, str> {
        self.resolved_net_name_on_page(name, None)
    }

    /// Resolve electrical identity with an optional source instance page for a flat clipboard.
    pub(crate) fn resolved_net_name_on_page<'a>(&self, name: &'a str, page: Option<(usize, usize)>) -> std::borrow::Cow<'a, str> {
        if !name.contains("${") {
            return std::borrow::Cow::Borrowed(name);
        }
        let sheet = self.sheet_target();
        let resolved = match page {
            Some((number, total)) => self.resolve_text_for_output_page(sheet, name, number, total),
            None => self.resolve_text(Some(sheet), name),
        };
        if !resolved.unknown.is_empty()
            || resolved.text.trim().is_empty()
            || resolved.text.trim() != resolved.text
            || resolved.text.chars().count() > MAX_NAME
            || resolved.text.chars().any(char::is_control)
        {
            return std::borrow::Cow::Borrowed(name);
        }
        std::borrow::Cow::Owned(resolved.text)
    }

    /// Resolve a pin label in the child sheet that owns it.
    pub fn resolved_sheet_pin_name<'a>(&self, block: &crate::hierarchy::SheetSymbol, name: &'a str) -> std::borrow::Cow<'a, str> {
        if !name.contains("${") {
            return std::borrow::Cow::Borrowed(name);
        }
        self.for_sheet(crate::SheetTarget { project: self.id, sheet: block.child })
            .map_or(std::borrow::Cow::Borrowed(name), |child| child.resolved_net_name(name))
    }

    /// Compare variable-based electrical names before and after a metadata change.
    /// Literal-only sheets need no projection or resolution.
    pub(crate) fn electrical_names_change(&self, next: &Self) -> bool {
        self.sheets().enumerate().any(|(index, info)| {
            let sheet = &self.sheets[index];
            let mut names = sheet
                .net_labels
                .iter()
                .filter(|label| label.style.contact())
                .map(|label| label.name.as_str())
                .chain(sheet.labels.iter().map(|label| label.name.as_str()))
                .chain(
                    sheet
                        .symbols
                        .iter()
                        .filter(|symbol| symbol.definition.power_terminal().is_some())
                        .filter_map(|symbol| self.components.get(&symbol.component).map(|part| part.value())),
                )
                .filter(|name| name.contains("${"));
            let Some(first) = names.next() else { return false };
            let Some(before) = self.for_sheet(info.target) else { return false };
            let Some(after) = next.for_sheet(info.target) else { return true };
            std::iter::once(first).chain(names).any(|name| before.resolved_net_name(name) != after.resolved_net_name(name))
        })
    }

    /// Whether names, hierarchy or multi-unit parts require project-wide electrical resolution.
    pub(crate) fn requires_project_graph(&self) -> bool {
        self.sheets.iter().any(|sheet| {
            sheet.symbols.iter().any(|symbol| symbol.definition.units.len() > 1)
                || !sheet.net_labels.is_empty()
                || !sheet.labels.is_empty()
                || sheet.symbols.iter().any(|s| s.definition.power_terminal().is_some())
        })
    }
    /// Explicit definition roles name ordinary terminals from the owning component's Value.
    /// Library IDs and drawings never participate in electrical interpretation.
    pub fn power_terminals(&self) -> impl Iterator<Item = (WireEndpoint, &str, Point)> {
        self.symbols().iter().filter_map(|symbol| {
            let number = symbol.definition.power_terminal()?;
            let index = symbol.unit_definition().pin_index(number)?;
            let component = self.component(symbol)?;
            Some((WireEndpoint::Terminal(symbol.terminals()[index]), component.value(), symbol.pins()[index]))
        })
    }

    /// Named anchors on the addressed schematic sheet.
    pub fn net_labels(&self) -> &[Label] {
        &self.net_labels
    }
    /// Preview an existing marker's geometry without changing its identity or history. Attached
    /// wire endpoints use the preview position; unknown IDs or invalid geometry are rejected.
    pub fn preview_net_label(&self, id: u64, at: Point, rotation: u16) -> Result<Self, CommandError> {
        let mut next = self.clone();
        let index = self
            .net_labels
            .iter()
            .position(|label| label.id == id)
            .ok_or_else(|| CommandError::NotFound("unknown net label on this sheet".into()))?;
        let label = &mut Arc::make_mut(&mut next.sheet_mut().net_labels)[index];
        label.at = at;
        label.rotation = rotation;
        next.validate_net_labels().map_err(CommandError::InvalidParams)?;
        next.sheet_mut().connectivity = Arc::default();
        next.named_graph = Arc::default();
        Ok(next)
    }

    /// Validate records before adoption; codecs also check IDs against every other object type.
    pub(crate) fn validate_net_labels(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        for sheet in self.sheets.iter() {
            crate::limits::check("net_labels", MAX_LABELS, sheet.net_labels.len())?;
            for label in sheet.net_labels.iter() {
                persistence::validate_id(&mut ids, label.id)?;
                if label.name.is_empty()
                    || label.name.trim() != label.name
                    || label.name.chars().count() > MAX_NAME
                    || label.name.chars().any(char::is_control)
                {
                    return Err("net name must contain 1–200 characters without surrounding whitespace or control characters".into());
                }
                if label.shape.is_some() && !label.style.global() {
                    return Err(SHAPE_NEEDS_GLOBAL.into());
                }
                if label.style == Style::Bus {
                    bus::members(&label.name)?;
                    if sheet.wires.iter().any(|wire| wire.endpoints.contains(&WireEndpoint::NetLabel(label.id))) {
                        return Err(BUS_WIRE_ENDPOINT_REFUSAL.into());
                    }
                }
                if let Some(text) = &label.text {
                    schematic::fields::validate_layouts(&BTreeMap::from([("value".into(), text.clone())]), &schematic::fields::Metadata::default())?;
                }
                if !wire::valid_point(&label.at) || !matches!(label.rotation, 0 | 90 | 180 | 270) {
                    return Err("invalid named-label position or quarter-turn rotation".into());
                }
            }
        }
        Ok(())
    }
    /// Resolve names and hierarchy project-wide before projecting back to a sheet. All
    /// aliases remain visible; display primary uses UTF-8 byte ordering.
    pub(crate) fn named_connectivity(&self, whole_project: bool) -> Connectivity {
        let graph = self.named_graph.get_or_init(|| self.build_named_graph(None));
        let mut graph = crate::phase_timing::timed("graph_clone", || graph.clone());
        if !whole_project {
            crate::phase_timing::timed("retain_sheet", || {
                let own: BTreeSet<_> = self
                    .symbols()
                    .iter()
                    .flat_map(|s| s.terminals().into_iter().map(WireEndpoint::Terminal))
                    .chain(self.hierarchy_endpoints().map(|(end, _)| end))
                    .chain(self.junctions().map(|(id, _)| WireEndpoint::Junction(id)))
                    .collect();
                graph.retain_endpoints(&own);
            });
        }
        graph
    }

    /// Borrow the authoritative whole-project graph for bounded read-only report preparation.
    /// The cache remains attached to this immutable project; no second graph store is created.
    pub fn borrowed_electrical_connectivity(&self) -> &Connectivity {
        self.named_graph.get_or_init(|| self.build_named_graph(None))
    }

    /// Anchors that electrically join every wire through their point on this sheet.
    /// Keep the same contact set when simplifying routes or checking a moved wire.
    pub(crate) fn wire_markers(&self) -> impl Iterator<Item = (WireEndpoint, &str, Point, bool)> {
        self.hierarchical_labels()
            .iter()
            .map(|label| (WireEndpoint::Label(label.id), label.name.as_str(), label.at, false))
            .chain(
                self.net_labels()
                    .iter()
                    .filter(|label| label.style.contact())
                    .map(|label| (WireEndpoint::NetLabel(label.id), label.name.as_str(), label.at, label.style.global())),
            )
            .chain(self.power_terminals().map(|(end, name, at)| (end, name, at, true)))
    }

    /// Endpoints an ordinary named marker can join by exact coincidence on this sheet.
    pub(crate) fn named_contact_endpoints(&self) -> impl Iterator<Item = (WireEndpoint, Point)> + '_ {
        self.symbols()
            .iter()
            .flat_map(|symbol| symbol.terminals().into_iter().map(WireEndpoint::Terminal).zip(symbol.pins()))
            .chain(self.hierarchy_endpoints())
    }

    /// Build the full graph once per immutable snapshot. Cache pin positions and routes once
    /// per sheet rather than resolving each wire's geometry again for every label. A flat
    /// clipboard may supply its source page instead of using the fragment's page order.
    pub(crate) fn build_named_graph(&self, source_page: Option<(usize, usize)>) -> Connectivity {
        crate::phase_timing::timed("named_graph", || {
            let mut graph = self.build_net_topology(source_page);
            crate::phase_timing::timed("display", || crate::nets::display::assign(self, &mut graph));
            graph
        })
    }

    /// The groups and authored names of [`Self::build_named_graph`], before display names are
    /// assigned: the local graph alone when no sheet needs project-wide resolution, otherwise
    /// names and hierarchy joined across sheets. The net registry is not an input, so the result
    /// stays valid when only the registry changes.
    pub(crate) fn build_net_topology(&self, source_page: Option<(usize, usize)>) -> Connectivity {
        self.build_topology(source_page, None)
    }

    /// Placement trials must filter individual contacts, even at coincident markers.
    pub(crate) fn topology_with_contacts(
        &self,
        source_page: Option<(usize, usize)>,
        mut include: impl FnMut(WireEndpoint, WireEndpoint) -> bool,
    ) -> Connectivity {
        self.build_topology(source_page, Some(&mut include))
    }

    fn build_topology(
        &self,
        source_page: Option<(usize, usize)>,
        mut filter: Option<&mut dyn FnMut(WireEndpoint, WireEndpoint) -> bool>,
    ) -> Connectivity {
        let (symbols, wires) = crate::phase_timing::timed("inputs", || {
            let symbols: Vec<_> = self.all_symbols().cloned().collect();
            let wires: Vec<_> = self.sheets.iter().flat_map(|s| s.wires.iter().cloned()).collect();
            (symbols, wires)
        });
        if !crate::phase_timing::timed("requires_project_graph", || self.requires_project_graph()) {
            return crate::phase_timing::timed("build", || Connectivity::build(&symbols, &wires));
        }
        let mut links = Vec::new();
        let mut names = BTreeMap::new();
        let mut globals = BTreeMap::new();
        for sheet in self.sheets() {
            let Some(project) = self.for_sheet(sheet.target) else {
                continue;
            };
            for block in project.sheet_symbols() {
                links.extend(project.sheet_pins(block).map(|pin| [WireEndpoint::SheetPin(pin.label.id), WireEndpoint::Label(pin.label.id)]));
            }
            project.collect_sheet_named_links(source_page, &mut links, &mut filter, |end, name, global| {
                names.insert(end, (u8::from(!global), name.to_owned()));
                if global { globals.insert(name.to_owned(), end) } else { None }
            });
        }
        let mut graph = Connectivity::build_linked(&symbols, &wires, links);
        graph.assign_names(&names);
        graph
    }

    /// Electrical membership on this sheet alone, before cross-sheet hierarchy, global names
    /// and logical pin aliases on other sheets can join otherwise separate local groups.
    pub(crate) fn sheet_local_named_connectivity(&self) -> Connectivity {
        let mut links = Vec::new();
        self.collect_sheet_named_links(None, &mut links, &mut None, |_, _, _| None);
        Connectivity::build_linked(self.symbols(), self.wires(), links)
    }

    /// Collect name joins and marker contacts. The whole-project builder may return an extra
    /// edge via the naming callback (the previous global marker); local builds omit that edge.
    fn collect_sheet_named_links(
        &self,
        source_page: Option<(usize, usize)>,
        links: &mut Vec<[WireEndpoint; 2]>,
        filter: &mut Option<&mut dyn FnMut(WireEndpoint, WireEndpoint) -> bool>,
        mut named: impl FnMut(WireEndpoint, &str, bool) -> Option<WireEndpoint>,
    ) {
        let mut contacts: BTreeMap<(i64, i64), Vec<WireEndpoint>> = BTreeMap::new();
        for (end, at) in self.named_contact_endpoints() {
            contacts.entry((at.x_nm, at.y_nm)).or_default().push(end);
        }
        // A filtered placement trial cannot collapse coincident markers: they may lie on
        // opposite sides of the paste boundary. Only that trial needs the full per-marker scan.
        let routes = filter.as_ref().map(|_| self.wires().iter().map(|wire| (wire.endpoints()[0], self.wire_path(wire))).collect::<Vec<_>>());
        // One representative marker per coordinate is enough: coincident markers join it below.
        let mut by_xy = BTreeMap::new();
        let mut by_yx = BTreeMap::new();
        let mut contacts_joined = BTreeSet::new();
        let mut unjoined: BTreeMap<WireEndpoint, Vec<WireEndpoint>> = BTreeMap::new();
        let mut local = BTreeMap::new();
        // Bus labels make no contact of their own: their members take the nets of the
        // ordinary same-sheet anchors named here.
        for (end, name, at, global) in self.wire_markers() {
            let name = self.resolved_net_name_on_page(name, source_page);
            links.push([end, end]);
            if let Some(previous) = named(end, name.as_ref(), global) {
                links.push([previous, end]);
            }
            if let Some(previous) = local.insert(name, end) {
                links.push([previous, end]);
            }
            let coord = (at.x_nm, at.y_nm);
            if let (Some(include), Some(routes)) = (filter.as_mut(), &routes) {
                if let Some(ends) = contacts.get(&coord) {
                    let reached = ends.iter().copied().filter(|other| *other != end && port_contact(end, *other));
                    links.extend(reached.filter(|other| include(end, *other)).map(|other| [end, other]));
                }
                for (target, path) in routes {
                    if wire::path_contains_point(path, at) && include(end, *target) {
                        links.push([end, *target]);
                    }
                }
                continue;
            }
            let representative = *by_xy.entry(coord).or_insert_with(|| {
                by_yx.insert((at.y_nm, at.x_nm), end);
                end
            });
            // A child port connects the pins it sits on, as a text label does, but placing it
            // on a different port or sheet pin does not join the two interfaces.
            if !matches!(end, WireEndpoint::Label(_)) {
                if contacts_joined.insert(coord) {
                    unjoined.remove(&representative);
                    if let Some(ends) = contacts.get(&coord) {
                        links.extend(ends.iter().copied().filter(|other| *other != end).map(|other| [end, other]));
                    }
                }
            } else {
                if let Some(ends) = contacts.get(&coord) {
                    links.extend(ends.iter().copied().filter(|other| port_contact(end, *other)).map(|other| [end, other]));
                }
                if representative != end && !contacts_joined.contains(&coord) {
                    unjoined.entry(representative).or_default().push(end);
                }
            }
        }
        if by_xy.is_empty() {
            return;
        }
        let mut join_route = |end, target| {
            links.push([end, target]);
            if let Some(others) = unjoined.remove(&end) {
                links.extend(others.into_iter().map(|other| [end, other]));
            }
        };
        for wire in self.wires() {
            let route = self.wire_path(wire);
            let target = wire.endpoints()[0];
            if let Some(first) = route.first()
                && let Some(&end) = by_xy.get(&(first.x_nm, first.y_nm))
            {
                join_route(end, target);
            }
            for segment in route.windows(2) {
                let (a, b) = (segment[0], segment[1]);
                let (index, line, lo, hi) = if a.x_nm == b.x_nm {
                    (&by_xy, a.x_nm, a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm))
                } else if a.y_nm == b.y_nm {
                    (&by_yx, a.y_nm, a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm))
                } else {
                    continue;
                };
                for (_, &end) in index.range((line, lo)..=(line, hi)) {
                    join_route(end, target);
                }
            }
        }
    }
}

/// Whether `marker` contacts `other`, an endpoint at its exact point. Text labels and power
/// terminals contact every coincident endpoint; a hierarchical label only contacts pins, so a
/// port placed on another port or sheet pin does not join the two interfaces.
fn port_contact(marker: WireEndpoint, other: WireEndpoint) -> bool {
    !matches!(marker, WireEndpoint::Label(_)) || matches!(other, WireEndpoint::Terminal(_))
}

impl Session {
    /// Validate an isolated candidate before publishing one undoable edit. Unknown/foreign
    /// IDs and stale revisions leave state intact; unchanged properties do not advance history.
    /// A marker touching a pin, wire, or another contact cannot become a bus, even if it moves.
    /// With keep_connected, moving captures the old marker's wire/pin contacts before updating
    /// metadata, committing the connected geometry and properties in one undo step.
    pub(crate) fn edit_net_label(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let mut project = self.open_project()?.clone();
        let index = if command == ADD {
            None
        } else {
            let id = params["id"].as_str().and_then(|s| schematic::wiring::parse_id(s, "net-label-"));
            Some(
                project
                    .net_labels
                    .iter()
                    .position(|l| Some(l.id) == id)
                    .ok_or_else(|| CommandError::NotFound("unknown net label on this sheet".into()))?,
            )
        };
        if command == DELETE {
            if let Some(index) = index {
                let id = Arc::make_mut(&mut project.sheet_mut().net_labels).remove(index).id;
                Arc::make_mut(&mut project.sheet_mut().wires).retain(|w| !w.endpoints.contains(&WireEndpoint::NetLabel(id)));
                project.prune_junctions();
            }
        } else {
            if index.is_none() {
                crate::limits::check("net_labels", MAX_LABELS, project.net_labels.len() + 1).map_err(CommandError::CapExceeded)?;
            }
            let id = match index {
                Some(index) => project.net_labels[index].id,
                None => self.next_object_id()?,
            };
            let style: Style =
                serde_json::from_value(params["style"].clone()).map_err(|_| CommandError::InvalidParams("unknown label style".into()))?;
            let mut label = Label {
                id,
                name: params["name"].as_str().unwrap_or_default().into(),
                style,
                shape: requested_shape(params, style, index.and_then(|i| project.net_labels[i].shape))?,
                at: Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() },
                rotation: params["rotation"].as_u64().unwrap_or(0) as u16,
                text: params
                    .get("text")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()
                    .map_err(|e| CommandError::InvalidParams(format!("invalid text appearance: {e}")))?
                    .or_else(|| index.and_then(|i| project.net_labels[i].text.clone())),
            };
            label.tidy_text(index.map(|i| project.net_labels[i].style));
            match index {
                Some(index) if project.net_labels[index] == label => return Ok(()),
                Some(index) => {
                    let old = &project.net_labels[index];
                    if old.style.contact() && label.style == Style::Bus {
                        let endpoint = WireEndpoint::NetLabel(old.id);
                        if project.wires().iter().any(|wire| wire.endpoints().contains(&endpoint)) {
                            return Err(CommandError::InvalidParams(BUS_WIRE_ENDPOINT_REFUSAL.into()));
                        }
                        // The named graph links the old anchor to other coincident endpoints
                        // and to every wire route through it, even without a wire endpoint there.
                        if project.named_contact_endpoints().any(|(other, at)| other != endpoint && at == old.at)
                            || project.wires().iter().any(|wire| wire::path_contains_point(&project.wire_path(wire), old.at))
                        {
                            return Err(CommandError::InvalidParams(
                                "a label touching a pin, wire, or another contact cannot become a bus label".into(),
                            ));
                        }
                    }
                    // A bus label holds no contacts, so there is nothing to carry along.
                    let contact = old.style.contact() && label.style.contact();
                    if contact && params["keep_connected"].as_bool().unwrap_or(false) && old.at != label.at {
                        project = project.dragged_net_label(label.id, label.at, label.rotation, self.revision(), wire::auto_heal(params))?;
                    }
                    Arc::make_mut(&mut project.sheet_mut().net_labels)[index] = label;
                }
                None => Arc::make_mut(&mut project.sheet_mut().net_labels).push(label),
            }
            project.validate_net_labels().map_err(CommandError::InvalidParams)?;
        }
        project.sheet_mut().connectivity = Arc::default();
        self.change(project)?;
        Ok(())
    }
}
/// The shape a placed or edited label keeps. An explicit `shape` sets it and `null` clears it.
/// Omitting it keeps the edited label's shape while the label stays global, so callers that do
/// not know about shapes leave them alone; a label that stops being global loses its shape.
/// A shape requested for a local or bus label, or an unknown spelling, is refused.
fn requested_shape(params: &Value, style: Style, existing: Option<Shape>) -> Result<Option<Shape>, CommandError> {
    let shape = match params.get("shape") {
        None => return Ok(existing.filter(|_| style.global())),
        Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .and_then(parse_shape)
                .ok_or_else(|| CommandError::InvalidParams("shape must be input, output, bidirectional, tri_state, passive or null".into()))?,
        ),
    };
    if shape.is_some() && !style.global() {
        return Err(CommandError::InvalidParams(SHAPE_NEEDS_GLOBAL.into()));
    }
    Ok(shape)
}
#[cfg(test)]
mod tests;
