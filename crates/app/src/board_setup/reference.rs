//! Board-local reference-intent drafts and review of an ordinary whole-board zone.
use super::{Candidate, Context, Edit, PcbApp, Ui, form, json, properties, units};
use pcbcraft_chrome::{automation, controls, shell};
use pcbcraft_engine::board::{
    plane_zone::{APPLY_PLANE_ZONE, PREVIEW_PLANE_ZONE, PlaneZoneReview},
    reference_intent::{
        PlaneDefault, ReferenceBinding, ReferenceBindingState, ReferenceIntent, ReferenceProfile, ReferenceSide, ReferenceTarget, SignalReferences,
    },
    view::BoardView,
    zones::{Connection, Options},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const HANDLE: &str = "board_setup:reference";
type Choices = Vec<(Uuid, String)>;

/// An incomplete layer/net pair remains visible in the draft, and cannot be applied.
#[derive(Clone, Copy, Debug)]
struct SideDraft {
    layer: Uuid,
    net: Option<Uuid>,
}

/// One signal row has independently authored choices toward the front and the back.
#[derive(Clone, Debug, Default)]
struct SignalDraft {
    above: Option<SideDraft>,
    below: Option<SideDraft>,
}

/// Keep draft signal rows by physical layer identity across navigation and stackup changes.
#[derive(Debug)]
struct ProfileDraft {
    id: Uuid,
    name: String,
    signals: BTreeMap<Uuid, SignalDraft>,
}

impl From<ReferenceProfile> for ProfileDraft {
    fn from(profile: ReferenceProfile) -> Self {
        let side = |target: ReferenceTarget| SideDraft { layer: target.layer, net: Some(target.net) };
        Self {
            id: profile.id,
            name: profile.name,
            signals: profile
                .signals
                .into_iter()
                .map(|row| (row.signal_layer, SignalDraft { above: row.above.map(side), below: row.below.map(side) }))
                .collect(),
        }
    }
}

impl ProfileDraft {
    /// Pack exact layer/net IDs; refuse to drop a partially entered reference on Apply.
    fn value(&self) -> Result<ReferenceProfile, String> {
        let side = |draft: Option<SideDraft>, direction| {
            draft
                .map(|side| {
                    side.net
                        .map(|net| ReferenceTarget { layer: side.layer, net })
                        .ok_or_else(|| format!("Choose a net for the {direction} reference in ‘{}’, or clear its layer.", self.name))
                })
                .transpose()
        };
        Ok(ReferenceProfile {
            id: self.id,
            name: self.name.clone(),
            signals: self
                .signals
                .iter()
                .map(|(&signal_layer, row)| Ok(SignalReferences { signal_layer, above: side(row.above, "above")?, below: side(row.below, "below")? }))
                .collect::<Result<_, String>>()?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Tab {
    #[default]
    Profiles,
    Generate,
}

/// Static inputs for the addressed board at the form's revision. Net inspection can be
/// expensive, so capture it lazily on this page and never rerun it from paint.
#[derive(Debug)]
struct BoardChoices {
    nets: Result<Choices, String>,
    saved_defaults: Choices,
    needs_review: BTreeMap<ReferenceBinding, (ReferenceTarget, ReferenceBindingState)>,
    /// The board's minimum track width, the narrowest hatch line a generated zone may start with.
    min_track_width_nm: i64,
}

impl BoardChoices {
    /// Distinguish saved defaults, even historical ones, from currently assignable nets.
    fn capture(board: BoardView<'_>) -> Self {
        let intent = board.reference_intent();
        Self {
            min_track_width_nm: board.effective_rules().values.min_track_width_nm,
            nets: board.inspect_zone_nets().map(|rows| {
                crate::board_net_choice::net_choices(&rows)
                    .into_iter()
                    .filter_map(|choice| {
                        let id = choice.id?;
                        (board.zone_net_state(id) == "active").then_some((id, choice.label))
                    })
                    .collect()
            }),
            needs_review: board
                .reference_bindings_needing_review()
                .filter_map(|(binding, state)| Some((binding, (intent.binding_target(binding)?, state))))
                .collect(),
            saved_defaults: board
                .setup()
                .into_iter()
                .flat_map(|setup| {
                    setup.copper_stack().filter_map(move |stratum| {
                        intent.plane_default(stratum.layer)?;
                        setup.layers().iter().find(|layer| layer.id == stratum.layer).map(|layer| (layer.id, layer.name.clone()))
                    })
                })
                .collect(),
        }
    }
}

/// Only cards belonging to the current form can access the disposable draft/review.
#[derive(Debug, Default)]
pub(super) struct Draft {
    original: ReferenceIntent,
    profiles: Vec<ProfileDraft>,
    choices: Option<BoardChoices>,
    reaffirmed: BTreeSet<ReferenceBinding>,
    tab: Tab,
    profile: Option<Uuid>,
    signal_layer: Option<Uuid>,
    generation: Generation,
}

impl Draft {
    /// Capture only saved intent while the modal opens; ordinary setup pages need no net graph.
    pub(super) fn new(original: ReferenceIntent) -> Self {
        let profiles = original.profiles().iter().cloned().map(ProfileDraft::from).collect();
        Self { original, profiles, ..Self::default() }
    }

    /// Supply an explicit replacement only when the canonical candidate differs. An empty
    /// replacement clears intent. Leaving it omitted protects the normal preserve behavior.
    /// Saved plane defaults ride along unchanged except one naming a layer the candidate
    /// stackup no longer carries: the panel cannot reassign it, so it drops with the layer.
    pub(super) fn replacement(&self, candidate: &Candidate) -> Result<Option<ReferenceIntent>, String> {
        let copper: Vec<_> = copper_choices(candidate).iter().map(|(id, _)| *id).collect();
        let defaults = self
            .original
            .plane_defaults()
            .iter()
            .filter(|row| copper.contains(&row.layer))
            .map(|row| PlaneDefault { layer: row.layer, net: row.net })
            .collect();
        let profiles = self.profiles.iter().map(ProfileDraft::value).collect::<Result<_, _>>()?;
        let rebuilt = ReferenceIntent::new(defaults, profiles)?;
        Ok((rebuilt != self.original).then_some(rebuilt))
    }

    /// Include only deliberately staged, unchanged saved targets in the engine request. Changed
    /// targets are validated and attested by the engine as new bindings, not reaffirmations.
    pub(super) fn write_params(&self, candidate: &Candidate, params: &mut Value) -> Result<(), String> {
        let replacement = self.replacement(candidate)?;
        let candidate = replacement.as_ref().unwrap_or(&self.original);
        let reaffirmed: Vec<_> = self
            .reaffirmed
            .iter()
            .filter(|&&binding| candidate.binding_target(binding).is_some_and(|target| self.original.binding_target(binding) == Some(target)))
            .collect();
        if !reaffirmed.is_empty() {
            params["review_reference_bindings"] = json!(reaffirmed);
        }
        if let Some(replacement) = replacement {
            params["reference_intent"] = json!(replacement);
        }
        Ok(())
    }

    /// Read one complete profile side, without requiring other draft rows to be complete.
    fn profile_target(profiles: &[ProfileDraft], profile: Uuid, signal_layer: Uuid, side: ReferenceSide) -> Option<ReferenceTarget> {
        let row = profiles.iter().find(|row| row.id == profile)?.signals.get(&signal_layer)?;
        let target = match side {
            ReferenceSide::Above => row.above,
            ReferenceSide::Below => row.below,
        }?;
        Some(ReferenceTarget { layer: target.layer, net: target.net? })
    }

    /// Show review at the exact draft target that needs it. Changes to the selection never
    /// carry an earlier affirmation to another target, even when they reuse a UUID elsewhere.
    fn binding_review(
        ui: &mut Ui,
        choices: &BoardChoices,
        reaffirmed: &mut BTreeSet<ReferenceBinding>,
        binding: ReferenceBinding,
        draft_target: Option<ReferenceTarget>,
        (label, key): (&str, &str),
    ) {
        let Some(&(target, state)) = choices.needs_review.get(&binding) else { return };
        if draft_target != Some(target) {
            reaffirmed.remove(&binding);
            return;
        }
        let net = choices.nets.as_ref().ok().and_then(|nets| choice_label(nets, target.net)).map_or_else(|| target.net.to_string(), str::to_owned);
        if state == ReferenceBindingState::Split {
            ui.label(format!("{label} net {net} split. Confirm that the current branch is still the intended reference, or choose another net."));
            let pending = reaffirmed.contains(&binding);
            if controls::named_button(ui, true, if pending { "Undo pending reaffirmation" } else { "Reaffirm current net" }, key).clicked() {
                if pending {
                    reaffirmed.remove(&binding);
                } else {
                    reaffirmed.insert(binding);
                }
            }
            if pending {
                ui.label("Reaffirmation pending. Apply board setup to save it.");
            }
        } else {
            ui.label(format!("{label} net {net} is {}. Choose an active net or clear the binding.", state.as_str()));
        }
    }

    /// Even a same-form edit clears the prior generation review; revision authority for its
    /// acceptance is never extended. A staged reaffirmation survives an unrelated edit while
    /// its binding still needs review — the engine revalidates it against the current branch
    /// resolution on Apply — and is dropped once the binding no longer needs one.
    pub(super) fn context_changed(&mut self, board: BoardView<'_>) {
        self.choices = None;
        self.reaffirmed.retain(|binding| board.reference_binding_state(*binding).is_some_and(|state| state != ReferenceBindingState::Ready));
        self.generation.option_input_pending = false;
        self.generation.pullback_input_pending = false;
        self.generation.reset_option_input = true;
        self.invalidate_review();
    }

    /// Keep an expired form inspectable, but remove its ability to accept the old preview.
    pub(super) fn invalidate_review(&mut self) {
        self.generation.review = None;
    }
}

#[derive(Debug, Default)]
struct Generation {
    layer: Option<Uuid>,
    net: Option<Uuid>,
    review: Option<PlaneZoneReview>,
    notice: Option<String>,
    options: Options,
    pullback_nm: i64,
    tie_to_outline: bool,
    option_input_pending: bool,
    pullback_input_pending: bool,
    reset_option_input: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Preview,
    Create,
}

impl Edit {
    /// Present the disposable intent draft and a separate command-backed generator from saved
    /// defaults. Browse and edit controls do not call setup or change a physical zone.
    pub(super) fn references(&mut self, ui: &mut Ui, board: Option<BoardView<'_>>, valid: bool) -> Option<Action> {
        form::heading(ui, "Reference planes");
        if self.initializing || self.board.is_none() {
            ui.label("Apply the physical stackup before configuring reference planes.");
            return None;
        }
        let board = board.filter(|_| valid);
        if let Some(board) = board {
            self.reference.choices.get_or_insert_with(|| BoardChoices::capture(board));
        }
        let draft = &mut self.reference;
        let Some(choices) = &draft.choices else { return None };
        let nets = match &choices.nets {
            Ok(nets) => {
                if nets.is_empty() && draft.tab != Tab::Generate {
                    ui.label("No active registered nets. A net can be registered with nets.promote or by assigning it to an ordinary copper zone.");
                }
                nets.as_slice()
            }
            Err(error) => {
                ui.label(shell::error(format!("Board nets could not be listed: {error}")));
                &[]
            }
        };
        properties::named_tabs(
            ui,
            &mut draft.tab,
            &[(Tab::Profiles, "profiles", "Reference profiles"), (Tab::Generate, "generate", "Create zone")],
            &format!("{HANDLE}:tab"),
        );
        ui.add_enabled_ui(valid, |ui| match draft.tab {
            Tab::Profiles => {
                let layers = copper_choices(&self.candidate);
                if let Err(error) = profiles(ui, &layers, nets, &mut draft.profiles, &mut draft.profile, &mut draft.signal_layer) {
                    self.error = Some(error);
                }
                if let (Some(profile), Some(signal_layer)) = (draft.profile, draft.signal_layer) {
                    for (side, label) in [(ReferenceSide::Above, "Above"), (ReferenceSide::Below, "Below")] {
                        let binding = ReferenceBinding::ProfileSide { profile, signal_layer, side };
                        let target = Draft::profile_target(&draft.profiles, profile, signal_layer, side);
                        Draft::binding_review(
                            ui,
                            choices,
                            &mut draft.reaffirmed,
                            binding,
                            target,
                            (label, &format!("{HANDLE}:profile:{profile}:{signal_layer}:{}:reaffirm", side.as_str())),
                        );
                    }
                }
                None
            }
            Tab::Generate => {
                let layers = copper_choices(&self.candidate);
                draft.generation.show(ui, choices, &layers, &draft.original, nets, (self.unit, self.source.revision), self.profile_ticket.is_none())
            }
        })
        .inner
    }
}

/// Use candidate copper order for above and below and draft labels for the editor only.
fn copper_choices(candidate: &Candidate) -> Choices {
    candidate
        .setup
        .copper_stack()
        .filter_map(|stratum| {
            candidate.setup.layers().iter().position(|layer| layer.id == stratum.layer).map(|index| (stratum.layer, candidate.names[index].clone()))
        })
        .collect()
}

/// A shared bounded chooser displays unresolved held IDs but only publishes valid replacement
/// choices. Disabled controls and all popup rows have stable context-specific handles.
fn choice(ui: &mut Ui, label: &str, handle: &str, value: &mut Option<Uuid>, options: &[(Uuid, String)], empty: &str, clearable: bool) {
    let shown = value.map_or_else(|| empty.to_owned(), |id| choice_label(options, id).map_or_else(|| format!("Needs review · {id}"), str::to_owned));
    form::field(ui, label, |ui| {
        let trigger = ui
            .add_enabled_ui(!options.is_empty() || clearable, |ui| {
                controls::Choice::from_id_salt(handle)
                    .selected_text(&shown)
                    .show_ui(ui, |ui| {
                        if clearable {
                            let option = ui.selectable_value(value, None, empty);
                            automation::publish(ui, &option, format!("{handle}:none"));
                        }
                        for (id, display) in options {
                            let option = ui.selectable_value(value, Some(*id), display).on_hover_text(display);
                            automation::publish(ui, &option, format!("{handle}:{id}"));
                        }
                    })
                    .response
            })
            .inner;
        trigger.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, trigger.enabled(), label);
            info.current_text_value = Some(shown.clone());
            info
        });
        automation::publish(ui, &trigger.on_hover_text(shown), handle);
    });
}

/// Look up a display label without assigning by it.
fn choice_label(options: &[(Uuid, String)], id: Uuid) -> Option<&str> {
    options.iter().find(|(key, _)| *key == id).map(|(_, name)| name.as_str())
}

/// Retain removed layers as selectable rows only to make their old bindings editable/clearable.
fn with_retired_layers(layers: &[(Uuid, String)], old: impl Iterator<Item = Uuid>) -> Choices {
    let mut result = layers.to_vec();
    result.extend(old.filter(|id| choice_label(layers, *id).is_none()).map(|id| (id, format!("Removed layer · {id}"))));
    result
}

/// Select a named board-local profile by UUID; create/rename/remove stay in the setup draft.
fn profiles(
    ui: &mut Ui,
    copper: &[(Uuid, String)],
    nets: &[(Uuid, String)],
    profiles: &mut Vec<ProfileDraft>,
    profile: &mut Option<Uuid>,
    signal_layer: &mut Option<Uuid>,
) -> Result<(), String> {
    ui.label(
        "Map a signal layer to exact reference layers and nets. Above is toward the front; below is toward the back. Defaults are not inherited.",
    );
    form::card(ui, |ui| {
        let key = format!("{HANDLE}:profile");
        let choices: Choices = profiles
            .iter()
            .map(|profile| (profile.id, if profile.name.is_empty() { "Untitled reference profile".into() } else { profile.name.clone() }))
            .collect();
        if profile.is_none_or(|id| choice_label(&choices, id).is_none()) {
            *profile = choices.first().map(|(id, _)| *id);
        }
        let before = *profile;
        choice(ui, "Reference profile", &key, profile, &choices, "No profiles", false);
        let changed = *profile != before;
        if controls::named_button(ui, profiles.len() < ReferenceIntent::MAX_PROFILES, "Add reference profile", format!("{key}:add")).clicked() {
            let name = new_profile_name(profiles);
            let new = ReferenceProfile::new_draft(name).map_err(|error| error.to_string())?;
            *profile = Some(new.id);
            *signal_layer = None;
            profiles.push(new.into());
            // Draw the new profile next frame, below the now-settled chooser.
            ui.ctx().request_repaint();
            return Ok(());
        }
        if changed {
            *signal_layer = None;
        }
        if let Some(current) = profiles.iter_mut().find(|row| Some(row.id) == *profile) {
            let key = format!("{key}:{}", current.id);
            ui.push_id(current.id, |ui| {
                form::named_text(ui, "Reference profile name", &mut current.name, format!("{key}:name"));
                signal(ui, &key, copper, nets, signal_layer, &mut current.signals);
            });
            if controls::named_button(ui, true, "Remove reference profile", format!("{key}:remove")).clicked() {
                profiles.retain(|row| Some(row.id) != *profile);
                *profile = None;
                *signal_layer = None;
            }
        }
        Ok(())
    })
}

/// Pick a valid placeholder without colliding with an existing, case-insensitive draft name.
fn new_profile_name(profiles: &[ProfileDraft]) -> String {
    let names: std::collections::BTreeSet<_> = profiles.iter().map(|profile| profile.name.to_lowercase()).collect();
    let index = (1..=profiles.len()).find(|index| !names.contains(&format!("reference profile {index}"))).unwrap_or(profiles.len() + 1);
    format!("Reference profile {index}")
}

/// View an existing mapping or author a new one without inserting empty rows by browsing.
fn signal(
    ui: &mut Ui,
    parent: &str,
    copper: &[(Uuid, String)],
    nets: &[(Uuid, String)],
    selected: &mut Option<Uuid>,
    rows: &mut BTreeMap<Uuid, SignalDraft>,
) {
    let layers = with_retired_layers(copper, rows.keys().copied());
    if selected.is_none_or(|id| choice_label(&layers, id).is_none()) {
        *selected = copper.first().map(|(id, _)| *id);
    }
    choice(ui, "Signal layer", &format!("{parent}:signal"), selected, &layers, "Choose a layer…", false);
    let Some(layer) = *selected else { return };
    let key = format!("{parent}:{layer}");
    let before = rows.get(&layer);
    let mut row = before.cloned().unwrap_or_default();
    if let Some(position) = copper.iter().position(|(id, _)| *id == layer) {
        reference_side(ui, "Above", &format!("{key}:above"), &copper[..position], nets, &mut row.above);
        reference_side(ui, "Below", &format!("{key}:below"), &copper[position + 1..], nets, &mut row.below);
    } else {
        ui.label("This mapped signal layer was removed from the draft stack. Remove the mapping before applying.");
    }
    let remove = controls::named_button(ui, before.is_some(), "Remove signal mapping", format!("{key}:remove")).clicked();
    if remove || (row.above.is_none() && row.below.is_none()) {
        rows.remove(&layer);
    } else {
        rows.insert(layer, row);
    }
}

/// The layer and net are independent form fields, not inferred from a layer default. Clearing
/// a reference layer explicitly removes that side; its history is not copied to another layer.
fn reference_side(ui: &mut Ui, side: &str, key: &str, copper: &[(Uuid, String)], nets: &[(Uuid, String)], value: &mut Option<SideDraft>) {
    let old_layer = value.map(|side| side.layer);
    let mut layer = old_layer;
    choice(ui, &format!("{side} layer"), &format!("{key}:layer"), &mut layer, copper, "None", old_layer.is_some() || !copper.is_empty());
    *value = layer.map(|layer| {
        let mut net = value.and_then(|old| (old.layer == layer).then_some(old.net).flatten());
        let valid_layer = choice_label(copper, layer).is_some();
        choice(ui, &format!("{side} net"), &format!("{key}:net"), &mut net, if valid_layer { nets } else { &[] }, "Choose a net…", valid_layer);
        SideDraft { layer, net }
    });
}

impl Generation {
    /// Layers and nets are offered directly; a saved default only prefills the selection. This
    /// shortcut creates zones on layers without authored zones and can confirm an exact match
    /// without editing. It does not consume setup drafts.
    #[allow(clippy::too_many_arguments)]
    fn show(
        &mut self,
        ui: &mut Ui,
        choices: &BoardChoices,
        copper: &[(Uuid, String)],
        intent: &ReferenceIntent,
        nets: &[(Uuid, String)],
        (unit, revision): (units::Unit, u64),
        available: bool,
    ) -> Option<Action> {
        let saved = &choices.saved_defaults;
        ui.label(
            "Pick a copper layer and a plane net to preview a whole-board zone. This shortcut only creates a zone on a layer without existing zones.",
        );
        ui.label("Unapplied changes in Board setup are not used.");
        form::card(ui, |ui| {
            let before = self.layer;
            if self.layer.is_none_or(|id| choice_label(copper, id).is_none()) {
                // Prefer a layer that already carries a default; any copper layer is otherwise
                // a valid target because the net is chosen directly.
                self.layer = saved.first().map(|(id, _)| *id).or_else(|| copper.first().map(|(id, _)| *id));
            }
            choice(ui, "Plane layer", &format!("{HANDLE}:generate:layer"), &mut self.layer, copper, "No copper layers", false);
            if self.layer != before {
                self.review = None;
                self.notice = None;
                self.net = None;
                self.options = Options::new_zone();
                self.pullback_nm = 0;
                self.tie_to_outline = false;
                self.option_input_pending = false;
                self.pullback_input_pending = false;
                self.reset_option_input = true;
            }
            // A ready saved default prefills the net; any other saved default needs review and
            // is offered only as a label, never as the selection.
            let default_net = self.layer.and_then(|layer| intent.plane_default(layer)).filter(|&net| choice_label(nets, net).is_some());
            let needs_review = self.layer.is_some_and(|layer| choices.needs_review.contains_key(&ReferenceBinding::PlaneDefault { layer }));
            if self.net.is_none() {
                self.net = (!needs_review).then_some(()).and(default_net);
            }
            let net_before = self.net;
            choice(ui, "Plane net", &format!("{HANDLE}:generate:net"), &mut self.net, nets, "Choose a net…", false);
            // A changed net invalidates the reviewed plan exactly like a changed layer: clear
            // the preview and its notice at once so Create can never submit a stale acceptance.
            if self.net != net_before && net_before.is_some() {
                self.review = None;
                self.notice = None;
                self.options = Options::new_zone();
                self.pullback_nm = 0;
                self.tie_to_outline = false;
                self.option_input_pending = false;
                self.pullback_input_pending = false;
                self.reset_option_input = true;
            }
            if needs_review {
                ui.label("The saved default needs review. Choose a net above to generate anyway, or reaffirm it via the reference review commands.");
            }
            if let Some(layer) = self.layer {
                let key = format!("{HANDLE}:generate:options");
                let pullback_handle = format!("{HANDLE}:generate:pullback");
                let before = self.options.clone();
                let tie_before = self.tie_to_outline;
                let pullback_before = self.pullback_nm;
                controls::named_collapsing(ui, "plane_zone_options", "Zone settings", false, None, key.clone(), |ui| {
                    ui.push_id(layer, |ui| {
                        let reset_inputs = std::mem::take(&mut self.reset_option_input);
                        if reset_inputs {
                            crate::board_zones::discard_options_input(ui, &key);
                            crate::board_panels::properties::discard_zone_length(ui, ("Outline pullback", &pullback_handle));
                        }
                        self.option_input_pending =
                            crate::board_zones::edit_options(ui, &mut self.options, &key, unit, (revision, true), choices.min_track_width_nm);
                        let tie_toggle = controls::checkbox(ui, &mut self.tie_to_outline, "Tie to Board Outline");
                        automation::publish(ui, &tie_toggle, format!("{HANDLE}:generate:tie_to_outline"));
                        ui.label("Outline pullback");
                        let (next_pullback, pullback_waiting) = crate::board_panels::properties::pullback_length(
                            ui,
                            ("Outline pullback", &pullback_handle),
                            self.pullback_nm,
                            unit,
                            (revision, true),
                        );
                        if let Some(pullback) = next_pullback {
                            self.pullback_nm = pullback;
                        }
                        self.pullback_input_pending = pullback_waiting;
                    });
                });
                if self.option_input_pending
                    || self.pullback_input_pending
                    || self.options != before
                    || self.tie_to_outline != tie_before
                    || self.pullback_nm != pullback_before
                {
                    self.review = None;
                    self.notice = None;
                }
                if self.option_input_pending || self.pullback_input_pending {
                    ui.label(shell::dim("Finish or cancel the input in Zone settings before previewing."));
                }
            }
            let mut action = None;
            if controls::named_button(
                ui,
                available && self.layer.is_some() && self.net.is_some() && !self.option_input_pending && !self.pullback_input_pending,
                "Preview whole-board zone",
                format!("{HANDLE}:generate:preview"),
            )
            .clicked()
            {
                action = Some(Action::Preview);
            }
            if let Some(review) = &self.review {
                show_review(ui, review, unit);
                let label = if review.plan.existing_zone.is_some() { "Confirm existing zone" } else { "Create plane zone" };
                ui.horizontal_wrapped(|ui| {
                    if controls::named_button(ui, available, label, format!("{HANDLE}:generate:create")).clicked() {
                        action = Some(Action::Create);
                    }
                    if controls::named_button(ui, true, "Discard zone preview", format!("{HANDLE}:generate:discard")).clicked() {
                        self.review = None;
                    }
                });
            }
            if let Some(notice) = &self.notice {
                ui.label(notice);
            }
            action
        })
    }
}

/// Show the exact envelope and standard zone settings; preview is not a fill or SI finding.
fn show_review(ui: &mut Ui, review: &PlaneZoneReview, unit: units::Unit) {
    let plan = &review.plan;
    properties::section(ui, "Zone preview");
    let bounds = plan.points.iter().fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |[min_x, min_y, max_x, max_y], p| {
        [min_x.min(p.x_nm), min_y.min(p.y_nm), max_x.max(p.x_nm), max_y.max(p.y_nm)]
    });
    let length = |nm| units::label(nm, unit);
    ui.label(format!("Envelope: X {} to {}, Y {} to {}", length(bounds[0]), length(bounds[2]), length(bounds[1]), length(bounds[3])))
        .on_hover_text(format!("Exact envelope: X {} to {} nm, Y {} to {} nm", bounds[0], bounds[2], bounds[1], bounds[3]));
    let exact = |nm| units::edit_label(nm, unit);
    if plan.pullback_nm > 0 || plan.tied_to_outline {
        let mode = if plan.tied_to_outline { "Tied to Board Outline" } else { "Fixed outline" };
        ui.label(format!("Outline pullback: {} · {mode}", exact(plan.pullback_nm)));
    }
    let settings = &plan.options;
    let connection = match settings.connection {
        Connection::Thermal => "Thermal",
        Connection::Solid => "Solid",
        Connection::None => "None",
    };
    let clearance = settings.clearance_nm.map_or_else(|| "board rules".to_owned(), exact);
    ui.label(format!("Priority {} · {connection} connection · Clearance: {clearance}", settings.priority));
    ui.label(format!("Thermal gap: {} · Spoke width: {}", exact(settings.thermal_gap_nm), exact(settings.spoke_width_nm)));
    ui.label(if settings.remove_unconnected_islands { "Unconnected islands: Remove" } else { "Unconnected islands: Keep" });
    // The pour removes copper narrower than this, so Create never commits a width the operator was not shown.
    ui.label(if settings.min_width_nm > 0 {
        format!("Minimum copper width: {}", exact(settings.min_width_nm))
    } else {
        "Minimum copper width: Off".to_owned()
    });
    if settings.min_island_area_nm2 > 0 {
        ui.label(format!("Minimum island area: {} nm²", settings.min_island_area_nm2));
    }
    if let Some(zone) = plan.existing_zone {
        ui.label(format!("Zone {zone} already matches this preview. Confirming it will not edit the board."));
    } else if plan.tied_to_outline {
        ui.label("Creates a plane zone tied to the Board Outline. Future outline edits regenerate it with the same pullback in the same undo step until you break the tie in Properties.");
    } else {
        ui.label("Creates one ordinary editable zone. Its fixed outline will not follow future board-outline changes. Normal pouring clips copper to the board and cutouts.");
    }
}

impl PcbApp {
    /// Submit only the visible review from this modal's board, revision and selected layer. An
    /// error clears the prior review, not other drafts. Only a committed Create rebinds
    /// the modal and invalidates revision-bound choices; confirming an existing zone does not.
    pub(super) fn reference_action(&mut self, ctx: &Context, edit: &mut Edit, action: Action) {
        let Some(board) = edit.board else { return };
        let generation = &mut edit.reference.generation;
        let Some(layer) = generation.layer else { return };
        let Some(net) = generation.net else { return };
        let mut params = json!({"board":board.board,"expected_revision":edit.source.revision,"layer":layer,"net":net});
        generation.notice = None;
        edit.error = match action {
            Action::Preview => {
                generation.review = None;
                params["options"] = json!(generation.options);
                if generation.pullback_nm > 0 {
                    params["pullback_nm"] = json!(generation.pullback_nm);
                }
                if generation.tie_to_outline {
                    params["tie_to_outline"] = json!(true);
                }
                match self.session.execute(PREVIEW_PLANE_ZONE, &params).map_err(|error| error.to_string()).and_then(|result| {
                    serde_json::from_value::<PlaneZoneReview>(result).map_err(|error| format!("Could not read zone review: {error}"))
                }) {
                    Ok(review) => {
                        generation.review = Some(review);
                        None
                    }
                    Err(error) => Some(error),
                }
            }
            Action::Create => {
                let Some(review) = generation.review.take().filter(|review| {
                    review.board == board.board
                        && review.expected_revision == edit.source.revision
                        && review.plan.layer == layer
                        && review.plan.net == net
                        && review.plan.options == generation.options
                        && review.plan.pullback_nm == generation.pullback_nm
                        && review.plan.tied_to_outline == generation.tie_to_outline
                        && !generation.option_input_pending
                        && !generation.pullback_input_pending
                }) else {
                    return;
                };
                params["acceptance"] = Value::String(review.acceptance);
                params["options"] = json!(review.plan.options);
                if review.plan.pullback_nm > 0 {
                    params["pullback_nm"] = json!(review.plan.pullback_nm);
                }
                if review.plan.tied_to_outline {
                    params["tie_to_outline"] = json!(true);
                }
                self.run(APPLY_PLANE_ZONE, &params);
                if let Some(error) = self.message.take() {
                    Some(error)
                } else {
                    let changed = self.session.revision() != edit.source.revision;
                    self.refresh_setup_rule_context(edit);
                    edit.reference.generation.notice = Some(
                        if changed {
                            "Zone outline created. Use the normal Pour copper controls to inspect the fill."
                        } else {
                            "The reviewed zone already exists. No change made."
                        }
                        .into(),
                    );
                    self.repaint_editors(ctx);
                    return;
                }
            }
        };
        ctx.request_repaint();
    }
}
