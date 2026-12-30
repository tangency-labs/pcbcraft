//! Layer catalog and physical-stackup presentation over one disposable candidate.
use super::*;
use pcbcraft_chrome::automation;

/// The schema and engine use this same bounded even range; presets do not limit the editor to 2/4.
fn copper_count(ui: &mut Ui, count: &mut u64) -> bool {
    let previous = *count;
    form::field(ui, "Copper layers", |ui| {
        let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("copper_count")
            .selected_text(count.to_string())
            .show_ui(ui, |ui| {
                for n in (2..=64).step_by(2) {
                    let option = ui.selectable_value(count, n, n.to_string());
                    pcbcraft_chrome::automation::publish(ui, &option, format!("board_setup:copper_count:{n}"));
                }
            })
            .response;
        trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Copper layers"));
        pcbcraft_chrome::automation::publish(ui, &trigger, "board_setup:copper_count");
    });
    *count != previous
}

/// The row address follows a physical layer or dielectric through draft reordering.
fn stratum_handle(stratum: &Stratum) -> String {
    match stratum {
        Stratum::Copper { layer, .. } => format!("board_setup:stackup:copper:{layer}"),
        Stratum::Dielectric { id, .. } => format!("board_setup:stackup:dielectric:{id}"),
        Stratum::ThermalDielectric { id, .. } => format!("board_setup:stackup:thermal_dielectric:{id}"),
        Stratum::MetalBase { id, .. } => format!("board_setup:stackup:metal_base:{id}"),
    }
}

/// Material identities remain pinned by ID/revision; None never invents an FR-4 specification.
fn material_choice(ui: &mut Ui, id: impl egui::AsIdSalt, reference: &mut Option<MaterialRef>, materials: &[Material], handle: &str) {
    let text = reference
        .and_then(|r| materials.iter().find(|m| m.reference() == r))
        .map(|m| format!("{} · r{}", m.name, m.revision))
        .unwrap_or_else(|| "Unspecified".into());
    let trigger = pcbcraft_chrome::controls::Choice::from_id_salt(id)
        .selected_text(text)
        .show_ui(ui, |ui| {
            let unspecified = ui.selectable_value(reference, None, "Unspecified");
            automation::publish(ui, &unspecified, format!("{handle}:unspecified"));
            for material in materials {
                let option = ui.selectable_value(reference, Some(material.reference()), format!("{} · r{}", material.name, material.revision));
                automation::publish(ui, &option, format!("{handle}:{}:{}", material.id, material.revision));
            }
        })
        .response;
    trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Material specification"));
    automation::publish(ui, &trigger, handle);
}

/// Pinned material selector for strata that require an existing embedded material revision.
fn pinned_material_choice(ui: &mut Ui, id: impl egui::AsIdSalt, reference: &mut MaterialRef, materials: &[Material], handle: &str) {
    let text =
        materials.iter().find(|m| m.reference() == *reference).map(|m| format!("{} · r{}", m.name, m.revision)).unwrap_or_else(|| "Unknown".into());
    let trigger = pcbcraft_chrome::controls::Choice::from_id_salt(id)
        .selected_text(text)
        .show_ui(ui, |ui| {
            for material in materials {
                let option = ui.selectable_value(reference, material.reference(), format!("{} · r{}", material.name, material.revision));
                automation::publish(ui, &option, format!("{handle}:{}:{}", material.id, material.revision));
            }
        })
        .response;
    trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Pinned material"));
    automation::publish(ui, &trigger, handle);
}

impl Edit {
    /// Board-wide print dimensions stay staged with layers and stackup until one atomic Apply.
    /// Invalid fields and preview failures are visible immediately beside the form controls.
    pub(super) fn silkscreen(&mut self, ui: &mut Ui) {
        form::heading(ui, "Silkscreen");
        properties::split(ui, |ui, section| {
            if section == 0 {
                let [height, stroke, clearance] = &mut self.silkscreen;
                form::silkscreen(ui, [&mut height.text, &mut stroke.text, &mut clearance.text]);
                properties::section(ui, "Designator readability");
                form::card(ui, |ui| {
                    form::field(ui, "Keep readable", |ui| {
                        let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("silkscreen_text_readability")
                            .selected_text(readability_label(self.text_readability))
                            .show_ui(ui, |ui| {
                                for (mode, key) in [
                                    (pcbcraft_engine::board::silkscreen::TextReadability::Off, "off"),
                                    (pcbcraft_engine::board::silkscreen::TextReadability::BottomOrRight, "bottom_or_right"),
                                    (pcbcraft_engine::board::silkscreen::TextReadability::BottomOrLeft, "bottom_or_left"),
                                ] {
                                    let option = ui.selectable_value(&mut self.text_readability, mode, readability_label(mode));
                                    automation::publish(ui, &option, format!("board_setup:silkscreen:text_readability:{key}"));
                                }
                            })
                            .response;
                        trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Keep readable"));
                        automation::publish(ui, &trigger, "board_setup:silkscreen:text_readability");
                    });
                    ui.label(
                        "Flips rotated reference designators 180° in place for display, Gerber silkscreen and assembly drawings without changing part rotation.",
                    );
                });
            } else {
                let (style, preview) =
                    match self.silk_style().and_then(|style| pcbcraft_engine::board::silkscreen::preview(style).map(|p| (style, p))) {
                        Ok(value) => value,
                        Err(error) => {
                            properties::section(ui, "Preview");
                            ui.label(pcbcraft_chrome::shell::error(&error));
                            return;
                        }
                    };
                let paths = preview
                    .paths
                    .iter()
                    .map(|path| path.iter().map(|p| [p.x_nm as f32 / 1_000_000., p.y_nm as f32 / 1_000_000.]).collect())
                    .collect::<Vec<_>>();
                let pads = preview
                    .pads
                    .iter()
                    .map(|p| {
                        [
                            p.center.x_nm as f32 / 1_000_000.,
                            p.center.y_nm as f32 / 1_000_000.,
                            p.width_nm as f32 / 1_000_000.,
                            p.height_nm as f32 / 1_000_000.,
                        ]
                    })
                    .collect::<Vec<_>>();
                form::silkscreen_preview(ui, &paths, &pads, style.stroke_width_nm as f32 / 1_000_000., style.pad_clearance_nm as f32 / 1_000_000.);
            }
        });
    }

    /// Stage construction and copper-count changes before catalog/physical edits; failed switches
    /// keep every field.
    fn count(&mut self, ui: &mut Ui) {
        let mut metal_base = self.candidate.setup.has_metal_base();
        let previous_construction = metal_base;
        form::field(ui, "Board construction", |ui| {
            let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("board_construction")
                .selected_text(if metal_base { "Single-copper metal base" } else { "Rigid" })
                .show_ui(ui, |ui| {
                    let rigid = ui.selectable_value(&mut metal_base, false, "Rigid");
                    automation::publish(ui, &rigid, "board_setup:construction:rigid");
                    let metal = ui.selectable_value(&mut metal_base, true, "Single-copper metal base");
                    automation::publish(ui, &metal, "board_setup:construction:metal_base");
                })
                .response;
            trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Board construction"));
            automation::publish(ui, &trigger, "board_setup:construction");
        });
        if metal_base != previous_construction {
            let switched = self
                .candidate
                .value(self.unit)
                .and_then(|s| if metal_base { s.with_metal_base(BaseMetal::Aluminium) } else { s.with_rigid() }.map_err(|e| e.to_string()));
            match switched {
                Ok(setup) => {
                    self.candidate = Candidate::new(setup, self.unit);
                    self.locked.clear();
                    self.selected_stratum = self.selected_stratum.min(self.candidate.setup.stackup().strata.len().saturating_sub(1));
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
        let candidate = &self.candidate;
        let mut count = candidate.setup.copper_layer_count();
        if candidate.setup.has_metal_base() {
            form::field(ui, "Copper layers", |ui| {
                ui.label("1 · front only");
            });
            return;
        }
        if copper_count(ui, &mut count) {
            match candidate.value(self.unit).and_then(|s| s.with_copper_count(count).map_err(|e| e.to_string())) {
                Ok(setup) => {
                    self.candidate = Candidate::new(setup, self.unit);
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
        if self.populated && self.candidate.setup.copper_layer_count() != self.original_copper {
            ui.label("Changing the copper count updates existing through-hole pad spans. Surface-mount pads retain front copper.");
        }
    }

    /// Catalog edits are staged as membership changes; occupied drawing layers are refused by
    /// shared engine validation. Required physical/outline roles remain present in this editor.
    pub(super) fn layers(&mut self, ui: &mut Ui) {
        form::heading(ui, "Board editor layers");
        self.count(ui);
        let candidate = &mut self.candidate;
        let t = pcbcraft_chrome::Tokens::get();
        form::card(ui, |ui| {
            let room = (ui.available_width() - ui.spacing().item_spacing.x * 3.).max(0.);
            let widths = [room * 0.09, room * 0.49, room * 0.26, room * 0.16];
            egui::Grid::new("catalog_layers").num_columns(4).show(ui, |ui| {
                for (title, width) in ["Use", "Layer name", "Purpose", "Side"].into_iter().zip(widths) {
                    form::table_label(ui, title, width);
                }
                ui.end_row();
                for layer in crate::board_panels::ordered_catalog(candidate.setup.layers().to_vec(), Some(&candidate.setup)) {
                    let Some(index) = candidate.setup.layers().iter().position(|l| l.id == layer.id) else { continue };
                    let required = matches!(layer.purpose, LayerPurpose::Copper | LayerPurpose::Outline | LayerPurpose::Courtyard);
                    ui.add_enabled_ui(!required, |ui| {
                        pcbcraft_chrome::controls::named_checkbox(
                            ui,
                            &mut candidate.enabled[index],
                            "",
                            format!("board_setup:layer:{}:use", layer.id),
                        )
                        .on_hover_text(if required { "Required layer" } else { "Remove this layer from the board catalog" })
                        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::CheckBox, !required, format!("Use layer {}", layer.name)))
                    });
                    let name =
                        ui.add_sized(egui::vec2(widths[1], t.control_height), properties::input(&mut candidate.names[index]).id_salt(layer.id));
                    name.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Layer name {}", layer.name)));
                    pcbcraft_chrome::automation::publish(ui, &name, format!("board_setup:layer:{}:name", layer.id));
                    form::table_label(ui, purpose_name(layer.purpose), widths[2]);
                    form::table_label(
                        ui,
                        match layer.side {
                            Some(Side::Front) => "Front",
                            Some(Side::Back) => "Back",
                            None if layer.purpose == LayerPurpose::Copper => "Internal",
                            None => "—",
                        },
                        widths[3],
                    );
                    ui.end_row();
                }
            });
        });
        properties::section(ui, "Add technical layer");
        let mut added = None;
        form::card(ui, |ui| {
            form::named_text(ui, "Layer name", &mut self.new_name, "board_setup:new_layer:name");
            form::field(ui, "Purpose", |ui| {
                let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("new_purpose")
                    .selected_text(purpose_name(self.new_purpose))
                    .show_ui(ui, |ui| {
                        for (key, purpose) in [
                            ("user", LayerPurpose::User),
                            ("mechanical", LayerPurpose::Mechanical),
                            ("outline", LayerPurpose::Outline),
                            ("silkscreen", LayerPurpose::Silkscreen),
                            ("fabrication", LayerPurpose::Fabrication),
                            ("courtyard", LayerPurpose::Courtyard),
                            ("mask", LayerPurpose::Mask),
                            ("paste", LayerPurpose::Paste),
                            ("adhesive", LayerPurpose::Adhesive),
                        ] {
                            let option = ui.selectable_value(&mut self.new_purpose, purpose, purpose_name(purpose));
                            automation::publish(ui, &option, format!("board_setup:new_layer:purpose:{key}"));
                            if option.changed() {
                                self.new_side = if matches!(purpose, LayerPurpose::User | LayerPurpose::Mechanical | LayerPurpose::Outline) {
                                    None
                                } else {
                                    Some(Side::Front)
                                };
                            }
                        }
                    })
                    .response
                    .accessible_name("Technical layer purpose");
                automation::publish(ui, &trigger, "board_setup:new_layer:purpose");
            });
            if self.new_purpose != LayerPurpose::Outline {
                form::field(ui, "Side", |ui| {
                    let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("new_side")
                        .selected_text(match self.new_side {
                            Some(Side::Front) => "Front",
                            Some(Side::Back) => "Back",
                            None => "Neither",
                        })
                        .show_ui(ui, |ui| {
                            if matches!(self.new_purpose, LayerPurpose::User | LayerPurpose::Mechanical) {
                                let option = ui.selectable_value(&mut self.new_side, None, "Neither");
                                automation::publish(ui, &option, "board_setup:new_layer:side:neither");
                            }
                            for (key, side, label) in [("front", Side::Front, "Front"), ("back", Side::Back, "Back")] {
                                let option = ui.selectable_value(&mut self.new_side, Some(side), label);
                                automation::publish(ui, &option, format!("board_setup:new_layer:side:{key}"));
                            }
                        })
                        .response
                        .accessible_name("Technical layer side");
                    automation::publish(ui, &trigger, "board_setup:new_layer:side");
                });
            }
            let add_layer = pcbcraft_chrome::controls::button(ui, "Add layer");
            automation::publish(ui, &add_layer, "board_setup:new_layer:add");
            if add_layer.clicked() {
                let result = candidate
                    .value(self.unit)
                    .and_then(|s| s.with_added_technical_layer(self.new_name.clone(), self.new_purpose, self.new_side).map_err(|e| e.to_string()));
                match result {
                    Ok(s) => {
                        added = Some(Candidate::new(s, self.unit));
                        self.new_name.clear();
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        });
        if let Some(candidate) = added {
            self.candidate = candidate;
        }
    }

    /// Laminate thickness is derived from all strata. Fitting changes only unlocked dielectric
    /// gaps and refuses missing copper, nonpositive remaining thickness or contradictory tolerance.
    pub(super) fn fit(&mut self) -> Result<(), String> {
        let candidate = &self.candidate;
        let target = units::parse_length(&self.target_thickness, self.unit).map_err(|e| e.to_string())?;
        let setup = candidate.value(self.unit)?;
        let locked = setup
            .stackup()
            .strata
            .iter()
            .filter_map(|s| if let Stratum::Dielectric { id, .. } = s { self.locked.contains(&id.to_string()).then_some(*id) } else { None })
            .collect();
        let fitted = setup.with_fitted_dielectrics(target, &locked).map_err(|e| e.to_string())?;
        self.candidate = Candidate::new(fitted, self.unit);
        Ok(())
    }

    /// Physical strata use a real cross-section beside per-gap material/construction controls.
    /// Core/prepreg references are selected by pinned identities and preserve unedited reports.
    pub(super) fn stackup(&mut self, ui: &mut Ui) {
        form::heading(ui, "Physical stackup");
        let mut preset = None;
        form::field(ui, "Starting stackup", |ui| {
            ui.add_enabled_ui(self.candidate.setup.copper_layer_count() == 2, |ui| {
                let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("starting_stackup")
                    .selected_text("Choose preset…")
                    .show_ui(ui, |ui| {
                        for value in pcbcraft_engine::board::setup::StackupPreset::ALL {
                            let option = ui.selectable_label(false, value.name());
                            use pcbcraft_engine::board::setup::StackupPreset;
                            let key = match value {
                                StackupPreset::Fr4OneOz => "fr4_1oz",
                                StackupPreset::Fr4TwoOz => "fr4_2oz",
                                StackupPreset::HighTgOneOz => "high_tg_1oz",
                            };
                            automation::publish(ui, &option, format!("board_setup:stackup:preset:{key}"));
                            if option.clicked() {
                                preset = Some(value);
                            }
                        }
                    })
                    .response;
                trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Starting stackup"));
                automation::publish(ui, &trigger, "board_setup:stackup:preset");
            });
        });
        if let Some(preset) = preset {
            match self.candidate.value(self.unit).and_then(|setup| setup.with_starting_stackup(preset).map_err(|e| e.to_string())) {
                Ok(setup) => {
                    self.candidate = Candidate::new(setup, self.unit);
                    self.locked.clear();
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
        self.count(ui);
        let candidate = &mut self.candidate;
        let total = candidate
            .thickness
            .iter()
            .try_fold(0_i64, |sum, length| length.value(self.unit).ok().flatten().filter(|n| *n > 0).and_then(|n| sum.checked_add(n)))
            .map(|n| units::label(n, self.unit))
            .unwrap_or_else(|| "Unspecified".into());
        form::field(ui, "Laminate thickness", |ui| {
            ui.label(total);
        });
        let bands: Vec<_> = candidate
            .setup
            .stackup()
            .strata
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let name = match s {
                    Stratum::Copper { layer, .. } => {
                        candidate.setup.layers().iter().position(|l| l.id == *layer).map(|n| candidate.names[n].clone()).unwrap_or_default()
                    }
                    Stratum::Dielectric { .. } => format!("Dielectric {}", i.div_ceil(2)),
                    Stratum::ThermalDielectric { .. } => "Thermal dielectric".into(),
                    Stratum::MetalBase { metal, .. } => match metal {
                        BaseMetal::Aluminium => "Aluminium base".into(),
                        BaseMetal::Copper => "Copper base".into(),
                    },
                };
                (name, candidate.thickness[i].value(self.unit).ok().flatten(), matches!(s, Stratum::Copper { .. }))
            })
            .collect();
        Self::stack_table(ui, candidate, &bands, &mut self.locked, &mut self.selected_stratum, self.unit);
        let mut metal_switch = None;
        if let Some(error) = Self::stratum_details(ui, candidate, self.selected_stratum, self.unit, &mut metal_switch) {
            self.error = Some(error);
        }
        properties::section(ui, "Finished board");
        form::card(ui, |ui| {
            form::named_text(ui, "Finished board thickness", &mut candidate.finished.text, "board_setup:stackup:finished_thickness");
            form::named_text(ui, "Finished board tolerance", &mut candidate.finished_tolerance.text, "board_setup:stackup:finished_tolerance");
            ui.label("Enter the fabricator’s finished dimensions, not the laminate sum. Leave unknown values blank.");
        });
        Self::solder_masks(ui, candidate, self.unit);
        Self::layer_groups(ui, candidate);
        if let Some(metal) = metal_switch {
            match self.candidate.value(self.unit).and_then(|s| s.with_metal_base(metal).map_err(|e| e.to_string())) {
                Ok(setup) => {
                    self.candidate = Candidate::new(setup, self.unit);
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
        if !self.candidate.setup.has_metal_base() {
            properties::section(ui, "Adjust dielectric thickness");
            form::card(ui, |ui| {
                form::named_text(ui, "Target thickness", &mut self.target_thickness, "board_setup:stackup:target_thickness");
                let fit = pcbcraft_chrome::controls::button(ui, "Fit unlocked dielectrics");
                automation::publish(ui, &fit, "board_setup:stackup:fit");
                if fit.clicked() {
                    self.error = self.fit().err();
                }
            });
        }
    }

    /// Edit authored memberships in the same draft as the stack; Apply remains one shared command.
    /// Invalid partial names stay visible until corrected, while layer IDs survive renames.
    fn layer_groups(ui: &mut Ui, candidate: &mut Candidate) {
        properties::section(ui, "Layer groups");
        let copper: Vec<_> = candidate
            .setup
            .copper_stack()
            .filter_map(|s| candidate.setup.layers().iter().position(|l| l.id == s.layer).map(|i| (s.layer, candidate.names[i].clone())))
            .collect();
        let mut remove = None;
        for (index, group) in candidate.groups.iter_mut().enumerate() {
            ui.push_id(group.id, |ui| {
                form::card(ui, |ui| {
                    let handle = format!("board_setup:stackup:group:{}", group.id);
                    form::named_text(ui, "Group name", &mut group.name, format!("{handle}:name"));
                    for (id, name) in &copper {
                        let mut selected = group.layers.contains(id);
                        let member = pcbcraft_chrome::controls::checkbox(ui, &mut selected, name);
                        automation::publish(ui, &member, format!("{handle}:member:{id}"));
                        if member.changed() {
                            if selected {
                                group.layers.push(*id);
                            } else {
                                group.layers.retain(|member| member != id);
                            }
                        }
                    }
                    let remove_group = pcbcraft_chrome::controls::button(ui, "Remove group");
                    automation::publish(ui, &remove_group, format!("{handle}:remove"));
                    if remove_group.clicked() {
                        remove = Some(index);
                    }
                })
            });
        }
        if let Some(index) = remove {
            candidate.groups.remove(index);
        }
        ui.add_enabled_ui(candidate.groups.len() < pcbcraft_engine::board::setup::groups::MAX_GROUPS, |ui| {
            let add_group = pcbcraft_chrome::controls::button(ui, "Add group");
            automation::publish(ui, &add_group, "board_setup:stackup:add_group");
            if add_group.clicked() {
                match UserLayerGroup::new() {
                    Ok(group) => candidate.groups.push(group),
                    Err(error) => {
                        ui.label(pcbcraft_chrome::shell::error(error.to_string()));
                    }
                }
            }
        });
        ui.label(
            "Outer/inner follow physical order. Mixed copper belongs to both plane and signal. Removed layers leave their user groups automatically.",
        );
    }

    /// Show each stratum and its illustration cell in one grid, so row geometry and scrolling
    /// remain aligned at any layer count. The selected gap's details follow the complete table.
    fn stack_table(
        ui: &mut Ui,
        candidate: &mut Candidate,
        bands: &[(String, Option<i64>, bool)],
        locked: &mut BTreeSet<String>,
        selected: &mut usize,
        unit: units::Unit,
    ) {
        let t = pcbcraft_chrome::Tokens::get();
        let preview_width = form::cross_section_column(ui);
        let columns = if preview_width.is_some() { 5 } else { 4 };
        let width = (ui.available_width() - preview_width.unwrap_or(0.) - ui.spacing().item_spacing.x * (columns - 1) as f32).max(0.);
        let widths = [width * 0.35, width * 0.27, width * 0.25, width * 0.13];
        let mut preview_rows = Vec::new();
        egui::Grid::new("physical_stack").num_columns(columns).show(ui, |ui| {
            if let Some(width) = preview_width {
                form::cross_section_heading(ui, width);
            }
            for (label, width) in
                ["Layer".to_owned(), format!("Thickness ({})", unit.symbol()), "Construction".to_owned(), "Lock".to_owned()].into_iter().zip(widths)
            {
                if label == "Lock" {
                    ui.add_sized(egui::vec2(width, t.control_height), egui::Label::new(label));
                } else {
                    form::stack_label(ui, &label, width);
                }
            }
            ui.end_row();
            for (i, (name, _, copper)) in bands.iter().enumerate() {
                if let Some(width) = preview_width {
                    let (row, _) = ui.allocate_exact_size(egui::vec2(width, t.control_height), egui::Sense::hover());
                    preview_rows.push(row);
                }
                let handle = stratum_handle(&candidate.setup.stackup().strata[i]);
                let select = form::stratum_row(ui, name, widths[0], *selected == i);
                automation::publish(ui, &select, format!("{handle}:select"));
                if select.clicked() {
                    *selected = i;
                }
                let thickness = ui.add_sized(
                    egui::vec2(widths[1], t.control_height),
                    properties::input(&mut candidate.thickness[i].text).id_salt(("thickness", i)).hint_text("Unspecified"),
                );
                thickness.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("{name} thickness")));
                automation::publish(ui, &thickness, format!("{handle}:thickness"));
                if thickness.gained_focus() {
                    *selected = i;
                }
                form::stack_label(
                    ui,
                    if *copper {
                        match candidate.thickness[i].value(unit).ok().flatten() {
                            Some(35_000) => "Copper · 1 oz",
                            Some(70_000) => "Copper · 2 oz",
                            Some(17_500) => "Copper · ½ oz",
                            _ => "Copper",
                        }
                    } else {
                        match candidate.setup.stackup().strata.get(i) {
                            Some(Stratum::ThermalDielectric { .. }) => "Thermal dielectric",
                            Some(Stratum::MetalBase { .. }) => "Metal base",
                            _ => match candidate.constructions.get(i).and_then(Option::as_ref) {
                                Some(Construction::Core { .. }) => "Core",
                                Some(Construction::Prepreg { .. }) => "Prepreg",
                                None => "Unspecified",
                            },
                        }
                    },
                    widths[2],
                );
                if let Stratum::Dielectric { id, .. } = &candidate.setup.stackup().strata[i] {
                    let mut is_locked = locked.contains(&id.to_string());
                    let lock = form::thickness_lock(ui, widths[3], &mut is_locked, &format!("Lock {name} thickness"));
                    automation::publish(ui, &lock, format!("{handle}:lock"));
                    if lock.changed() {
                        if is_locked {
                            locked.insert(id.to_string());
                        } else {
                            locked.remove(&id.to_string());
                        }
                    }
                } else {
                    ui.add_sized(egui::vec2(widths[3], t.control_height), egui::Label::new("—"));
                }
                ui.end_row();
            }
        });
        if preview_width.is_some() {
            form::cross_section(ui, bands, &preview_rows);
        }
    }

    /// The selected dielectric exposes construction, pinned materials and tolerance without
    /// burying the stack beneath a full form for every gap. Allocation failures remain visible.
    fn stratum_details(
        ui: &mut Ui,
        candidate: &mut Candidate,
        selected: usize,
        unit: units::Unit,
        metal_switch: &mut Option<BaseMetal>,
    ) -> Option<String> {
        let mut error = None;
        {
            let i = selected.min(candidate.setup.stackup().strata.len().saturating_sub(1));
            let stratum = &candidate.setup.stackup().strata[i];
            let handle = stratum_handle(stratum);
            let title = match stratum {
                Stratum::Copper { layer, .. } => {
                    candidate.setup.layers().iter().position(|l| l.id == *layer).map(|n| candidate.names[n].clone()).unwrap_or_default()
                }
                Stratum::Dielectric { .. } => format!("Dielectric {}", i.div_ceil(2)),
                Stratum::ThermalDielectric { .. } => "Thermal dielectric".into(),
                Stratum::MetalBase { metal, .. } => match metal {
                    BaseMetal::Aluminium => "Aluminium base".into(),
                    BaseMetal::Copper => "Copper base".into(),
                },
            };
            ui.push_id(i, |ui| {
                form::card(ui, |ui| {
                    let kind = match stratum {
                        Stratum::Copper { .. } => "Copper",
                        Stratum::Dielectric { .. } => "Dielectric",
                        Stratum::ThermalDielectric { .. } => "Thermal dielectric",
                        Stratum::MetalBase { .. } => "Metal base",
                    };
                    properties::identity(ui, &title, kind);
                    if let Stratum::MetalBase { metal, .. } = stratum {
                        let mut chosen = *metal;
                        form::field(ui, "Base metal", |ui| {
                            let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("base_metal")
                                .selected_text(match chosen {
                                    BaseMetal::Aluminium => "Aluminium",
                                    BaseMetal::Copper => "Copper",
                                })
                                .show_ui(ui, |ui| {
                                    let aluminium = ui.selectable_value(&mut chosen, BaseMetal::Aluminium, "Aluminium");
                                    automation::publish(ui, &aluminium, format!("{handle}:base_metal:aluminium"));
                                    let copper = ui.selectable_value(&mut chosen, BaseMetal::Copper, "Copper");
                                    automation::publish(ui, &copper, format!("{handle}:base_metal:copper"));
                                })
                                .response;
                            trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Base metal"));
                            automation::publish(ui, &trigger, format!("{handle}:base_metal"));
                        });
                        if chosen != *metal {
                            *metal_switch = Some(chosen);
                        }
                    }
                    if matches!(stratum, Stratum::ThermalDielectric { .. } | Stratum::MetalBase { .. }) {
                        if let Some(Some(reference)) = candidate.pinned_materials.get_mut(i) {
                            form::field(ui, "Pinned material", |ui| {
                                pinned_material_choice(ui, "pinned_material", reference, &candidate.materials, &format!("{handle}:material"));
                            });
                        }
                        if let Some(tolerance) = candidate.tolerance.get_mut(i) {
                            form::named_text(ui, "Thickness tolerance", &mut tolerance.text, format!("{handle}:tolerance"));
                        }
                    }
                    if matches!(stratum, Stratum::Copper { .. }) {
                        form::field(ui, "Copper role", |ui| {
                            let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("copper_role")
                                .selected_text(match candidate.roles[i] {
                                    None => "Unspecified",
                                    Some(CopperRole::Signal) => "Signal",
                                    Some(CopperRole::Plane) => "Plane",
                                    Some(CopperRole::Mixed) => "Mixed",
                                })
                                .show_ui(ui, |ui| {
                                    for (value, label) in [
                                        (None, "Unspecified"),
                                        (Some(CopperRole::Signal), "Signal"),
                                        (Some(CopperRole::Plane), "Plane"),
                                        (Some(CopperRole::Mixed), "Mixed"),
                                    ] {
                                        let option = ui.selectable_value(&mut candidate.roles[i], value, label);
                                        automation::publish(ui, &option, format!("{handle}:role:{}", label.to_ascii_lowercase()));
                                    }
                                })
                                .response;
                            trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Copper role"));
                            automation::publish(ui, &trigger, format!("{handle}:role"));
                        });
                    }
                    form::named_text(ui, "Thickness tolerance", &mut candidate.tolerance[i].text, format!("{handle}:tolerance"));
                    if let Stratum::Dielectric { .. } = stratum {
                        form::named_text(ui, "Material label", &mut candidate.material_labels[i], format!("{handle}:material_label"));
                        let mut kind = match candidate.constructions[i] {
                            Some(Construction::Core { .. }) => 1,
                            Some(Construction::Prepreg { .. }) => 2,
                            None => 0,
                        };
                        let before = kind;
                        form::field(ui, "Construction", |ui| {
                            let trigger = pcbcraft_chrome::controls::Choice::from_id_salt("construction")
                                .selected_text(["Unspecified", "Core", "Prepreg"][kind])
                                .show_ui(ui, |ui| {
                                    for (n, label) in ["Unspecified", "Core", "Prepreg"].iter().enumerate() {
                                        let option = ui.selectable_value(&mut kind, n, *label);
                                        automation::publish(ui, &option, format!("{handle}:construction:{}", label.to_ascii_lowercase()));
                                    }
                                })
                                .response;
                            trigger.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Construction"));
                            automation::publish(ui, &trigger, format!("{handle}:construction"));
                        });
                        if kind != before {
                            candidate.constructions[i] = match kind {
                                1 => Some(Construction::Core { material: None, glass_construction: None }),
                                2 => match PrepregPly::new() {
                                    Ok(p) => Some(Construction::Prepreg { plies: vec![p] }),
                                    Err(e) => {
                                        error = Some(e.to_string());
                                        candidate.constructions[i].clone()
                                    }
                                },
                                _ => None,
                            };
                        }
                        match &mut candidate.constructions[i] {
                            Some(Construction::Core { material, glass_construction }) => {
                                form::field(ui, "Material", |ui| {
                                    material_choice(ui, "core_material", material, &candidate.materials, &format!("{handle}:material"))
                                });
                                let mut glass = glass_construction.clone().unwrap_or_default();
                                if form::named_text(ui, "Glass construction", &mut glass, format!("{handle}:glass_construction")).changed() {
                                    *glass_construction = (!glass.is_empty()).then_some(glass);
                                }
                            }
                            Some(Construction::Prepreg { plies }) => {
                                let mut remove = None;
                                for (n, ply) in plies.iter_mut().enumerate() {
                                    ui.push_id(ply.id, |ui| {
                                        properties::section(ui, &format!("Ply {}", n + 1));
                                        let ply_handle = format!("{handle}:ply:{}", ply.id);
                                        material_choice(
                                            ui,
                                            "ply_material",
                                            &mut ply.material,
                                            &candidate.materials,
                                            &format!("{ply_handle}:material"),
                                        );
                                        let mut glass = ply.glass_style.clone().unwrap_or_default();
                                        if form::named_text(ui, "Glass style", &mut glass, format!("{ply_handle}:glass_style")).changed() {
                                            ply.glass_style = (!glass.is_empty()).then_some(glass);
                                        }
                                        let fields = candidate.plies.entry(ply.id.to_string()).or_insert_with(|| PlyFields::new(ply, unit));
                                        form::named_text(ui, "Resin content (%)", &mut fields.resin, format!("{ply_handle}:resin"));
                                        form::named_text(
                                            ui,
                                            "Nominal stock thickness",
                                            &mut fields.nominal.text,
                                            format!("{ply_handle}:nominal_thickness"),
                                        );
                                        let button = pcbcraft_chrome::controls::button(ui, "Remove ply");
                                        automation::publish(ui, &button, format!("{ply_handle}:remove"));
                                        if button.clicked() {
                                            remove = Some(n);
                                        }
                                    });
                                }
                                if let Some(n) = remove {
                                    plies.remove(n);
                                }
                                let button = pcbcraft_chrome::controls::button(ui, "Add ply");
                                automation::publish(ui, &button, format!("{handle}:add_ply"));
                                if button.clicked() {
                                    match PrepregPly::new() {
                                        Ok(ply) => plies.push(ply),
                                        Err(e) => error = Some(e.to_string()),
                                    }
                                }
                            }
                            None => {}
                        }
                    }
                })
            });
        }
        error
    }
}
