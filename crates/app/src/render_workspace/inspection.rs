//! View-only material overrides. Geometry remains cached across probe and opacity edits.
use pcbcraft_board_solid::board1_xy;
use pcbcraft_chrome::render_workspace::Opacity;
use pcbcraft_engine::board::view::{BoardView, PadView};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Inspection {
    pub layers: BTreeMap<Uuid, u8>,
    pub opacity: Opacity,
    pub net: Option<usize>,
}

/// A physical object, never a display name. Barrel centers use the substrate mesh frame.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Tag {
    Substrate,
    Track(Uuid),
    Via(Uuid),
    Pour(Uuid),
    Pad(bool, Option<usize>),
    Plating([i64; 2]),
    Art,
    Component,
}

impl Tag {
    /// Preserve the hole class and snapshot membership for a pad face.
    pub fn pad(pad: &PadView) -> Self {
        Self::Pad(pad.through_hole, pad.net_membership)
    }
}

#[derive(Default)]
pub(super) struct Membership {
    routed: BTreeMap<Uuid, usize>,
    pours: BTreeMap<Uuid, usize>,
    barrels: BTreeMap<[i64; 2], usize>,
}

impl Membership {
    /// Resolve physical copper against the frame's captured fill, propagating connectivity errors.
    pub fn collect(board: BoardView<'_>, fill: Option<&pcbcraft_engine::board::fill::Fill>) -> Result<Self, String> {
        let copper = board.copper_presentation_with_fill(true, fill)?;
        let mut pours: BTreeMap<_, _> = copper.pad_nets.values().copied().collect();
        let routed: BTreeMap<_, _> = board
            .tracks()
            .iter()
            .map(|t| t.id)
            .chain(board.arc_tracks().iter().map(|t| t.id))
            .chain(board.vias().iter().map(|v| v.id))
            .filter_map(|id| Some((id, copper.net_memberships.get(copper.copper.island_for(&id)?)?.as_ref().copied()?)))
            .collect();
        pours.extend(copper.net_ids.into_iter().zip(copper.net_memberships).filter_map(|(id, m)| id.zip(m)));

        let mut barrels: BTreeMap<_, _> =
            board.vias().iter().filter(|v| v.span.is_none()).filter_map(|v| Some((board1_xy(v.at), *routed.get(&v.id)?))).collect();
        barrels.extend(
            board.footprints().flat_map(|fp| fp.pads).filter(|p| p.drill_nm.is_some()).filter_map(|p| Some((board1_xy(p.center), p.net_membership?))),
        );
        Ok(Self { routed, pours, barrels })
    }

    /// Look up the electrical group for a drawable face, if any.
    fn member(&self, tag: Tag) -> Option<usize> {
        match tag {
            Tag::Track(id) | Tag::Via(id) => self.routed.get(&id).copied(),
            Tag::Plating(xy) => self.barrels.get(&xy).copied(),
            Tag::Pour(id) => self.pours.get(&id).copied(),
            _ => None,
        }
    }
}

impl Inspection {
    /// Whether cached geometry needs an inspection palette.
    pub fn active(&self) -> bool {
        self.net.is_some() || self.opacity != Opacity::default() || !self.layers.is_empty()
    }

    /// Combine layer and category opacity with the current net emphasis.
    pub fn color(&self, tag: Tag, layer: Option<Uuid>, mut rgba: [u8; 4], members: Option<&Membership>) -> [u8; 4] {
        let o = &self.opacity;
        let filter = match tag {
            Tag::Substrate => o.substrate,
            Tag::Track(_) => o.tracks,
            Tag::Via(_) => o.vias,
            Tag::Pour(_) => o.pours,
            Tag::Pad(true, _) => o.through_hole,
            Tag::Pad(false, _) => o.smd,
            Tag::Plating(_) => o.plating,
            Tag::Component => o.components,
            Tag::Art => 100,
        };
        let layer = layer.and_then(|id| self.layers.get(&id).copied()).unwrap_or(100);
        // Preserve the layer and category settings when clearing the temporary isolation.
        let strength = if let Some(net) = self.net {
            let member = match tag {
                Tag::Pad(_, id) => id,
                _ => members.and_then(|m| m.member(tag)),
            };
            if member == Some(net) {
                rgba = [255, 225, 117, 255];
                255
            } else {
                match tag {
                    Tag::Substrate | Tag::Art | Tag::Component | Tag::Pour(_) => 18,
                    _ => 48,
                }
            }
        } else {
            255
        };
        rgba[3] = ((strength * u32::from(filter) * u32::from(layer) + 5000) / 10000) as u8;
        rgba
    }
}

/// Outcome of the requested probe for the current preview, independent of mesh readiness.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum NetEmphasis {
    Off,
    Pending,
    Applied,
    Unavailable,
}

#[derive(Default)]
pub(super) struct Picker {
    #[cfg(not(target_arch = "wasm32"))]
    pub components: ComponentSearch,
    revision: Option<u64>,
    query: String,
    nets: Vec<(String, usize)>,
    open: bool,
}

impl Picker {
    /// Cache names per revision and return a selection or explicit clear only on user input.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        board: BoardView<'_>,
        revision: u64,
        probe: Option<&(usize, String)>,
        emphasis: NetEmphasis,
    ) -> Option<Option<usize>> {
        use pcbcraft_chrome::controls;
        ui.separator();
        let mut choice = None;
        ui.horizontal(|ui| {
            if ui.selectable_label(self.open, "Net Inspector").clicked() {
                self.open = !self.open;
            }
            if probe.is_some() && controls::small_button(ui, "Clear").clicked() {
                choice = Some(None);
            }
        });
        if let Some((_, name)) = probe {
            ui.label(egui::RichText::new(name).strong()).on_hover_text(name);
            if emphasis == NetEmphasis::Unavailable {
                ui.label("3D net highlighting unavailable");
            }
        }
        if !self.open {
            return choice;
        }
        if self.revision != Some(revision) {
            let mut names = board.net_intent_names();
            for id in board.footprints().flat_map(|fp| fp.pads).filter_map(|pad| pad.net_membership) {
                if let std::collections::btree_map::Entry::Vacant(entry) = names.entry(id)
                    && let Some(name) = board.net_membership_name(id)
                {
                    entry.insert(name);
                }
            }
            self.nets = names.into_iter().map(|(id, name)| (name, id)).collect();
            self.nets.sort();
            self.revision = Some(revision);
        }
        controls::search(ui, ui.scope_id().with("net_filter"), &mut self.query, "Search nets", "Search nets");
        let query = self.query.to_lowercase();
        let mut any = false;
        for (name, index) in &self.nets {
            if !query.is_empty() && !name.to_lowercase().contains(&query) {
                continue;
            }
            any = true;
            let selected = probe.is_some_and(|(id, _)| id == index);
            if ui.push_id(index, |ui| ui.add(egui::Button::selectable(selected, name).truncate()).on_hover_text(name).clicked()).inner {
                choice = Some((!selected).then_some(*index));
            }
        }
        if !any {
            ui.weak("No matching nets");
        }
        choice
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(super) struct ComponentSearch {
    open: bool,
    query: String,
    revision: Option<u64>,
    rows: Vec<(String, String, String)>,
    matches: Vec<usize>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ComponentSearch {
    /// Index only placed items, joining manufacturer data by component ID rather than designator.
    fn index(&mut self, project: &pcbcraft_engine::Project, board: BoardView<'_>) {
        let parts: BTreeMap<_, _> = project.components().map(|part| (part.id(), part)).collect();
        self.rows = board
            .footprints()
            .map(|fp| {
                let mut label = format!("{}  {}", fp.reference, fp.value);
                if let Some(part) = parts.get(&fp.component) {
                    let field = part.metadata.fields.get("manufacturer_part_number").map(|f| f.value.as_str());
                    let selected = part.part.as_ref().and_then(|p| p.manufacturer.as_ref()).map(|m| m.mpn.as_str());
                    for mpn in field.into_iter().chain(selected) {
                        if !mpn.is_empty() && !label.ends_with(mpn) {
                            label.push_str("  ");
                            label.push_str(mpn);
                        }
                    }
                }
                let key = label.to_lowercase();
                (fp.id, label, key)
            })
            .collect();
        self.rows.sort_by(|a, b| a.2.cmp(&b.2));
    }

    /// The pane resets its inspector when switching boards. Defer the index until expanded.
    pub fn show(&mut self, ui: &mut egui::Ui, project: &pcbcraft_engine::Project, board: BoardView<'_>, revision: u64) -> Option<String> {
        ui.separator();
        let header = ui.selectable_label(self.open, "Components");
        pcbcraft_chrome::automation::publish(ui, &header, "render:components");
        if header.clicked() {
            self.open = !self.open;
        }
        if !self.open {
            return None;
        }
        let refresh = self.revision != Some(revision);
        if refresh {
            self.index(project, board);
            self.revision = Some(revision);
        }
        let changed = pcbcraft_chrome::controls::search(
            ui,
            ui.scope_id().with("component_filter"),
            &mut self.query,
            "Reference, value or MPN",
            "Search 3D components",
        )
        .changed();
        if refresh || changed {
            let query = self.query.trim().to_lowercase();
            self.matches = self.rows.iter().enumerate().filter_map(|(i, (_, _, key))| key.contains(&query).then_some(i)).collect();
        }
        if self.matches.is_empty() {
            ui.weak("No matching components");
            return None;
        }
        let height = ui.spacing().interact_size.y;
        let mut list = egui::ScrollArea::vertical().id_salt("component_matches").max_height(height * 6.0);
        if changed {
            list = list.vertical_scroll_offset(0.0);
        }
        let mut choice = None;
        list.show_rows(ui, height, self.matches.len(), |ui, range| {
            for &index in &self.matches[range] {
                let (id, label, _) = &self.rows[index];
                let row = ui
                    .push_id(id, |ui| {
                        ui.add_sized([ui.available_width(), height], egui::Button::selectable(false, label).truncate()).on_hover_text(label)
                    })
                    .inner;
                pcbcraft_chrome::automation::publish(ui, &row, format!("render:component:{id}"));
                if row.clicked() {
                    choice = Some(id.clone());
                }
            }
        });
        choice
    }
}
