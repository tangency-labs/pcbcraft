//! View-local routing sizes and reusable numeric presets, independent of board setup profiles.
use crate::{Dialog, PcbApp, ViewInput, editor_view::ViewId};
use pcbcraft_chrome::{
    automation, controls, shell,
    units::{self, Unit},
    workspace,
};
use pcbcraft_engine::board::track::{MAX_VIA_DIAMETER_NM, MAX_WIDTH_NM, MIN_VIA_DRILL_NM, MIN_WIDTH_NM};
use serde::{Deserialize, Serialize};

pub(super) const STORAGE_KEY: &str = "pcbcraft.routing-size-presets.v1";
const MAX_PRESETS: usize = 128;
const WIDTHS: &[i64] = &[100_000, 150_000, 200_000, 250_000, 300_000, 400_000, 500_000, 750_000, 1_000_000];
const VIAS: &[[i64; 2]] = &[[400_000, 200_000], [600_000, 300_000], [800_000, 400_000], [1_000_000, 500_000]];

/// User-added sizes are stored in local application settings; built-in choices are implicit.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Presets {
    widths: Vec<i64>,
    vias: Vec<[i64; 2]>,
    #[serde(skip)]
    pub(super) dirty: bool,
}

impl Presets {
    /// Invalid or oversized settings fall back to the built-in choices without touching a board.
    pub(super) fn from_storage(text: Option<String>) -> Self {
        text.filter(|text| text.len() <= 16_384)
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .filter(|saved| {
                saved.widths.len() <= MAX_PRESETS
                    && saved.vias.len() <= MAX_PRESETS
                    && saved.widths.iter().all(|width| Size::Width(*width).valid())
                    && saved.vias.iter().all(|via| Size::Via(*via).valid())
            })
            .map(|mut saved| {
                saved.widths.sort_unstable();
                saved.widths.dedup();
                saved.vias.sort_unstable();
                saved.vias.dedup();
                saved
            })
            .unwrap_or_default()
    }

    /// Persist only user-added canonical nanometres, never display-unit approximations.
    pub(super) fn storage_text(&self) -> Option<String> {
        serde_json::to_string(self).ok()
    }

    /// Keep the current value selectable even when it came from an older view or another tool.
    fn choices(&self, current: Size) -> Vec<Size> {
        let mut choices: Vec<_> = match current {
            Size::Width(_) => WIDTHS.iter().chain(&self.widths).copied().map(Size::Width).collect(),
            Size::Via(_) => VIAS.iter().chain(&self.vias).copied().map(Size::Via).collect(),
        };
        choices.push(current);
        choices.sort_unstable();
        choices.dedup();
        choices
    }

    /// Validate before saving and bound local collections; repeated sizes consume no new slot.
    fn remember(&mut self, size: Size) -> Result<(), String> {
        if !size.valid() {
            return Err("Size is outside the supported range.".into());
        }
        let count = self.widths.len() + self.vias.len();
        let result = match size {
            Size::Width(width) => insert(&mut self.widths, WIDTHS, width),
            Size::Via(via) => insert(&mut self.vias, VIAS, via),
        };
        self.dirty |= count != self.widths.len() + self.vias.len();
        result
    }
}

/// Add one distinct custom choice atomically; built-in values need no saved duplicate.
fn insert<T: Ord + Copy>(saved: &mut Vec<T>, defaults: &[T], value: T) -> Result<(), String> {
    if saved.contains(&value) || defaults.contains(&value) {
        return Ok(());
    }
    if saved.len() >= MAX_PRESETS {
        return Err("The preset list is full. Uncheck Save as preset to use this value once.".into());
    }
    saved.push(value);
    saved.sort_unstable();
    Ok(())
}

/// Via pad and drill dimensions are one choice so a dropdown never constructs an invalid pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Size {
    Width(i64),
    Via([i64; 2]),
}

impl Size {
    /// Use the engine's supported bounds; preset selection does not qualify manufacturing rules.
    fn valid(self) -> bool {
        match self {
            Self::Width(width) => (MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&width),
            Self::Via([pad, drill]) => pad <= MAX_VIA_DIAMETER_NM && (MIN_VIA_DRILL_NM..pad).contains(&drill),
        }
    }

    fn handle(self, view: ViewId) -> String {
        let kind = match self {
            Self::Width(_) => "width",
            Self::Via(_) => "via",
        };
        format!("routing_size:{}:{kind}", view.0)
    }

    /// Format paired values with the same unit and retain exact integers behind the display.
    fn label(self, unit: Unit) -> String {
        match self {
            Self::Width(width) => units::label(width, unit),
            Self::Via([pad, drill]) => format!("{} / {}", units::label(pad, unit).trim_end_matches(unit.symbol()).trim(), units::label(drill, unit)),
        }
    }
}

/// A captured custom-size form, retaining partially typed input until Use or cancellation.
#[derive(Debug)]
pub(super) struct Edit {
    source: ViewInput,
    current: Size,
    unit: Unit,
    first: String,
    second: String,
    save: bool,
    focused: bool,
    error: Option<String>,
}

impl Edit {
    /// The dialog's Cancel target `routing_size:<view>:width|via:cancel`, which
    /// `editor.inspect` reports as its dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.current.handle(self.source.view()))
    }

    /// Capture both display units and view authority so other windows cannot redirect this edit.
    fn new(source: ViewInput, current: Size, unit: Unit) -> Self {
        let (first, second) = match current {
            Size::Width(width) => (width, 0),
            Size::Via([pad, drill]) => (pad, drill),
        };
        Self {
            source,
            current,
            unit,
            first: units::edit_label(first, unit),
            second: units::edit_label(second, unit),
            save: true,
            focused: false,
            error: None,
        }
    }

    /// Explicit units override the captured display unit. Invalid pairs remain editable as a draft.
    fn value(&self) -> Result<Size, String> {
        let first = units::parse_length(&self.first, self.unit).map_err(|e| e.to_string())?;
        let value = match self.current {
            Size::Width(_) => Size::Width(first),
            Size::Via(_) => Size::Via([first, units::parse_length(&self.second, self.unit).map_err(|e| e.to_string())?]),
        };
        if value.valid() {
            Ok(value)
        } else {
            Err(match value {
                Size::Width(_) => {
                    format!("Width must be between {} and {}.", units::label(MIN_WIDTH_NM, self.unit), units::label(MAX_WIDTH_NM, self.unit))
                }
                Size::Via(_) => format!(
                    "Drill must be at least {} and smaller than the pad; pad must be at most {}.",
                    units::label(MIN_VIA_DRILL_NM, self.unit),
                    units::label(MAX_VIA_DIAMETER_NM, self.unit)
                ),
            })
        }
    }
}

/// Draw a themed ribbon dropdown and return a preset selection or a request for custom entry.
fn picker(ui: &mut egui::Ui, view: ViewId, current: Size, presets: &Presets, unit: Unit, enabled: bool, compact: bool) -> Option<Option<Size>> {
    let title = match current {
        Size::Width(_) => "Track / line width",
        Size::Via(_) => "Via pad / drill",
    };
    let handle = current.handle(view);
    let mut action = None;
    workspace::ribbon_field(ui, title, compact, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            let response = controls::Choice::from_id_salt(title)
                .selected_text(current.label(unit))
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for size in presets.choices(current) {
                        let response = ui.selectable_label(size == current, size.label(unit));
                        let name = match size {
                            Size::Width(width) => format!("{handle}:preset:{width}"),
                            Size::Via([pad, drill]) => format!("{handle}:preset:{pad}:{drill}"),
                        };
                        automation::publish(ui, &response, name);
                        if response.clicked() {
                            action = Some(Some(size));
                        }
                    }
                    ui.separator();
                    let custom = controls::button(ui, "Custom…");
                    automation::publish(ui, &custom, format!("{handle}:custom"));
                    if custom.clicked() {
                        action = Some(None);
                    }
                })
                .response;
            automation::publish(ui, &response, &handle);
            response.accessible_name(title)
        })
        .inner
    });
    action
}

impl PcbApp {
    /// Dropdowns select upcoming geometry only. Their presets remain separate from board setup.
    /// While Route › Pair is armed, the pair's own fields take the place of the track and via
    /// sizes, which that tool does not use.
    /// They are disabled while a routed edit is being published, which a size change would cancel.
    pub(super) fn board_size_controls(&mut self, ui: &mut egui::Ui, enabled: bool, compact: bool) {
        let enabled = enabled && !self.views.active.board.tracks.committing();
        if let Some(project) = self.views.active.snapshot(&self.session)
            && let Some(board) = self.views.active.board.target.and_then(|target| project.board_view(target))
        {
            self.views.active.board.tracks.sync_rules(board);
        }
        if self.views.active.board.tracks.pair.tool {
            return self.pair_size_controls(ui, compact);
        }
        if self.views.active.board.tracks.bundle.tool {
            return self.group_size_controls(ui, compact);
        }
        if self.views.active.board.tracks.tune.tool {
            return self.tune_controls(ui, compact);
        }
        let unit = self.preferences.units;
        let width = Size::Width(self.views.active.board.tracks.width_nm);
        let via = Size::Via([self.views.active.board.tracks.via_diameter_nm, self.views.active.board.tracks.via_drill_nm]);
        let view = self.views.active.id();
        for current in [width, via] {
            match picker(ui, view, current, &self.routing_presets, unit, enabled, compact) {
                Some(Some(value)) => set_size(&mut self.views.active.board.tracks, value),
                Some(None) => {
                    if let Some(source) = self.views.active.input(&self.session) {
                        self.dialog = Dialog::RoutingSize(Edit::new(source, current, unit));
                    }
                }
                None => {}
            }
        }
        if self.views.active.board.tracks.tool {
            self.track_radius_control(ui, enabled, compact);
        }
    }

    /// The corner radius of new tracks, shown while the track tool is armed. Text confirmed with
    /// Enter or by leaving the changed field applies to the current draft at once and to later
    /// tracks; a refused value is reported in the status bar with the field restored. The live
    /// target is `routing_size:{view}:corner_radius`.
    fn track_radius_control(&mut self, ui: &mut egui::Ui, enabled: bool, compact: bool) {
        const TITLE: &str = "Corner radius";
        let unit = self.preferences.units;
        let view = self.views.active.id();
        let tracks = &mut self.views.active.board.tracks;
        let enabled = enabled && !tracks.committing();
        let shown = units::edit_label(tracks.corner_radius.requested().unwrap_or(0), unit);
        if !tracks.corner_radius_editing {
            tracks.corner_radius_text.clone_from(&shown);
        }
        let response = workspace::ribbon_field(ui, TITLE, compact, |ui| {
            pcbcraft_chrome::rule_form::length_field(ui, &mut tracks.corner_radius_text, enabled, "Track corner radius")
        });
        automation::publish(ui, &response, format!("routing_size:{}:corner_radius", view.0));
        tracks.corner_radius_dirty = tracks.corner_radius_text != shown;
        if response.gained_focus() {
            tracks.corner_radius_editing = true;
        }
        if response.lost_focus() {
            tracks.corner_radius_editing = false;
            if enabled
                && tracks.corner_radius_text != shown
                && let Err(error) = units::parse_length(&tracks.corner_radius_text, unit)
                    .map_err(|error| error.to_string())
                    .and_then(|value| tracks.corner_radius.select(value))
            {
                routing_error(ui, view, "corner_radius", &mut self.message, Some(format!("{TITLE}: {error}")));
            } else if enabled {
                routing_error(ui, view, "corner_radius", &mut self.message, None);
            }
        }
    }

    /// Validate custom dimensions and optional local storage before changing the originating view.
    /// Escape, backdrop dismissal and stale authority leave both its dimensions and presets alone.
    pub(super) fn routing_size_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        let via = matches!(edit.current, Size::Via(_));
        let handle = edit.current.handle(edit.source.view());
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog(ctx, "routing_size", if via { "Custom Via Size" } else { "Custom Width" }, |ui| {
            let label = ui.label(if via { "Pad diameter" } else { "Width" });
            let response = ui.add(egui::TextEdit::singleline(&mut edit.first).desired_width(f32::INFINITY)).labelled_by(label.id);
            let field = if via { "pad" } else { "value" };
            automation::publish(ui, &response, format!("{handle}:{field}"));
            if !edit.focused {
                response.request_focus();
                edit.focused = true;
            }
            submit |= response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if via {
                let label = ui.label("Drill diameter");
                let response = ui.add(egui::TextEdit::singleline(&mut edit.second).desired_width(f32::INFINITY)).labelled_by(label.id);
                automation::publish(ui, &response, format!("{handle}:drill"));
                submit |= response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            }
            let save = ui.checkbox(&mut edit.save, "Save as preset");
            automation::publish(ui, &save, format!("{handle}:save_preset"));
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.horizontal(|ui| {
                let use_size = controls::button(ui, "Use");
                let cancel_size = controls::button(ui, "Cancel");
                automation::publish(ui, &use_size, format!("{handle}:use"));
                automation::publish(ui, &cancel_size, edit.dismiss_target());
                submit |= use_size.clicked();
                cancel = cancel_size.clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if submit {
            if !self.views.view(edit.source.view()).is_some_and(|view| view.accepts(edit.source, &self.session)) {
                self.message = Some("View or project changed; reopen the size control to continue.".into());
                return;
            }
            match edit.value().and_then(|value| {
                if edit.save {
                    self.routing_presets.remember(value)?;
                }
                Ok(value)
            }) {
                Ok(value) => {
                    if let Some(view) = self.views.view_mut(edit.source.view()) {
                        set_size(&mut view.board.tracks, value);
                    }
                    return;
                }
                Err(error) => edit.error = Some(error),
            }
        }
        self.dialog = Dialog::RoutingSize(edit);
    }
}

impl PcbApp {
    /// Route › Pair's width, gap and corner radius fields, shown while the pair tool is armed. Each field shows
    /// the value the next preview uses, from the pair's net-class rules at pickup; text entered
    /// and confirmed with Enter or by leaving the changed field becomes an explicit choice for this view,
    /// and a refused value is reported in the status bar with the field restored. All are live
    /// targets: `routing_size:{view}:pair_width`, `pair_gap` and `pair_radius`.
    pub(super) fn pair_size_controls(&mut self, ui: &mut egui::Ui, compact: bool) {
        use crate::board_tracks::pair::Size as PairSize;
        let fields = [
            (PairSize::Width, "Pair width", "Differential pair track width", "pair_width"),
            (PairSize::Gap, "Pair gap", "Differential pair gap", "pair_gap"),
            (PairSize::Radius, "Corner radius", "Differential pair corner radius", "pair_radius"),
        ];
        let unit = self.preferences.units;
        let tracks = &self.views.active.board.tracks;
        let row = SizeRow { view: self.views.active.id(), unit, enabled: !tracks.committing() && !tracks.pair.via_pending(), compact };
        let pair = &mut self.views.active.board.tracks.pair;
        for (index, (size, title, name, key)) in fields.into_iter().enumerate() {
            let shown = units::edit_label(pair.size(size), unit);
            let entered = row.field(
                ui,
                (title, name, key),
                shown,
                (&mut pair.text[index], &mut self.message),
                (&mut pair.editing[index], &mut pair.edited[index]),
            );
            if let Some(Err(error)) = entered.map(|value| value.and_then(|value| pair.select(size, value))) {
                routing_error(ui, row.view, key, &mut self.message, Some(format!("{title}: {error}")));
            }
        }
    }

    /// Route › Track group's width, gap and corner radius fields, as [`Self::pair_size_controls`]
    /// has for a pair. The width reads "By net" while the picked nets' rules ask for different ones.
    /// While both nets of a saved differential pair are picked, a field for the gap within pairs joins
    /// them, and while a net is chosen for a wider gap, one for that. All are live targets:
    /// `routing_size:{view}:group_width`, `group_gap`, `group_pair_gap`, `group_wide_gap` and `group_radius`.
    pub(super) fn group_size_controls(&mut self, ui: &mut egui::Ui, compact: bool) {
        use crate::board_tracks::bundle::Size as GroupSize;
        let fields = [
            (GroupSize::Width, "Track width", "Width of every track in the group", "group_width"),
            (GroupSize::Gap, "Track gap", "Gap between neighbouring tracks", "group_gap"),
            (GroupSize::PairGap, "Pair gap", "Gap within each differential pair", "group_pair_gap"),
            (GroupSize::WideGap, "Wide gap", "Gap on both sides of the nets with a wider gap", "group_wide_gap"),
            (GroupSize::Radius, "Corner radius", "Corner radius of the innermost track", "group_radius"),
        ];
        let unit = self.preferences.units;
        let row = SizeRow { view: self.views.active.id(), unit, enabled: !self.views.active.board.tracks.committing(), compact };
        let group = &mut self.views.active.board.tracks.bundle;
        for (size, title, name, key) in fields {
            let index = size.index();
            let shown = match size {
                GroupSize::PairGap => group.has_pairs(),
                GroupSize::WideGap => group.has_wide(),
                _ => true,
            };
            if !shown {
                // Text left in the field when its last net went is no pending edit.
                (group.editing[index], group.edited[index]) = (false, false);
                continue;
            }
            let shown = group.label(size, unit);
            let entered = row.field(
                ui,
                (title, name, key),
                shown,
                (&mut group.text[index], &mut self.message),
                (&mut group.editing[index], &mut group.edited[index]),
            );
            if let Some(Err(error)) = entered.map(|value| value.and_then(|value| group.select(size, value))) {
                routing_error(ui, row.view, key, &mut self.message, Some(format!("{title}: {error}")));
            }
        }
    }
}

impl PcbApp {
    /// Route › Tune length's options in place of the track and via sizes: the meander's spacing,
    /// highest bump and pitch, which read "Auto" while the tool sets them, and whether the bumps rise
    /// on the pointer's side or alternate on both. A typed length confirmed with Enter or by leaving the
    /// changed field applies to the next preview; a refused one is reported in the status bar
    /// with the field restored. The live targets are `routing_size:{view}:tune_spacing`,
    /// `…:tune_min_height`, `…:tune_max_height`, `…:tune_pitch` and `routing_size:{view}:tune_sides` with its rows `…:tune_sides:one` and `…:tune_sides:both`.
    pub(super) fn tune_controls(&mut self, ui: &mut egui::Ui, compact: bool) {
        let unit = self.preferences.units;
        let view = self.views.active.id();
        let enabled = !self.views.active.board.tracks.committing();
        let tune = &mut self.views.active.board.tracks.tune;
        tune.unit = unit;
        let fields = [
            (&mut tune.spacing, "Spacing", "tune_spacing", "Meander spacing"),
            (&mut tune.min_height, "Min height", "tune_min_height", "Lowest meander bump"),
            (&mut tune.max_height, "Max height", "tune_max_height", "Highest meander bump"),
            (&mut tune.pitch, "Pitch", "tune_pitch", "Distance between meander bumps"),
        ];
        for (field, title, key, name) in fields {
            let shown = field.label(unit);
            if !field.editing {
                field.text.clone_from(&shown);
            }
            let response = workspace::ribbon_field_with_extra_width(ui, title, compact, workspace::NARROW_FIELD, |ui| {
                pcbcraft_chrome::rule_form::length_field(ui, &mut field.text, enabled, name)
            });
            automation::publish(ui, &response, format!("routing_size:{}:{key}", view.0));
            if response.gained_focus() {
                (field.editing, field.edited) = (true, false);
            }
            field.edited |= response.changed();
            if response.lost_focus() {
                field.editing = false;
                routing_error(ui, view, key, &mut self.message, None);
                if field.edited && field.text != shown {
                    let text = field.text.clone();
                    if let Err(error) = field.select(&text, unit) {
                        routing_error(ui, view, key, &mut self.message, Some(format!("{title}: {error}")));
                    }
                }
            }
        }
        // The same ribbon dropdown as the track width and via size pickers, so it sits on their
        // line with their caption and fits their slot.
        const SIDES: &str = "Bumps";
        let handle = format!("routing_size:{}:tune_sides", view.0);
        let choices = [(false, "one", "One side"), (true, "both", "Both sides")];
        let current = choices.iter().find(|(both, _, _)| *both == tune.both_sides).map_or("", |(_, _, name)| *name);
        let mut both = tune.both_sides;
        workspace::ribbon_field(ui, SIDES, compact, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                // The last field of the strip: keep the box, its arrow and its border inside the
                // ribbon's visible controls area, which the wider Active layer field can push it past.
                let visible = ui.clip_rect().right() - ui.max_rect().left() - pcbcraft_chrome::Tokens::get().space_4;
                let choice =
                    controls::Choice::from_id_salt(SIDES).selected_text(current).width(ui.available_width().min(visible)).show_ui(ui, |ui| {
                        for (value, key, name) in choices {
                            let response = ui.selectable_label(value == both, name);
                            automation::publish(ui, &response, format!("{handle}:{key}"));
                            if response.clicked() {
                                both = value;
                            }
                        }
                    });
                let response = choice.response;
                automation::publish(ui, &response, &handle);
                response.accessible_name("Meander bumps")
            })
            .inner
        });
        tune.both_sides = both;
    }
}

/// What the size fields of a routing tool in the ribbon have in common.
struct SizeRow {
    view: ViewId,
    unit: Unit,
    enabled: bool,
    compact: bool,
}

// Several tools share field titles. Keep the originating field with its status text.
fn routing_error(ui: &egui::Ui, view: ViewId, key: &str, message: &mut Option<String>, error: Option<String>) {
    let id = egui::Id::unique("routing-field-error");
    let owner = egui::Id::unique((view.0, key));
    ui.data_mut(|data| {
        if let Some(error) = error {
            data.insert_temp(id, (owner, error.clone()));
            *message = Some(error);
        } else if let Some((field, text)) = data.get_temp::<(egui::Id, String)>(id)
            && field == owner
        {
            if message.as_ref() == Some(&text) {
                *message = None;
            }
            data.remove::<(egui::Id, String)>(id);
        }
    });
}
impl SizeRow {
    /// Draw one field with its title, accessible name and live target key. It shows `shown` until it is
    /// edited. Returns the length entered, or why the text is none, when the changed field is left.
    /// Leaving the field clears a `message` it reported earlier;
    /// other notices stay.
    fn field(
        &self,
        ui: &mut egui::Ui,
        (title, name, key): (&str, &str, &str),
        shown: String,
        (text, message): (&mut String, &mut Option<String>),
        (editing, edited): (&mut bool, &mut bool),
    ) -> Option<Result<i64, String>> {
        if !*editing {
            text.clone_from(&shown);
        }
        let response = workspace::ribbon_field(ui, title, self.compact, |ui| pcbcraft_chrome::rule_form::length_field(ui, text, self.enabled, name));
        automation::publish(ui, &response, format!("routing_size:{}:{key}", self.view.0));
        if response.gained_focus() {
            *editing = true;
            *edited = false;
        }
        *edited |= response.changed();
        if !response.lost_focus() {
            return None;
        }
        *editing = false;
        routing_error(ui, self.view, key, message, None);
        // Leaving a field as it was keeps following the rules, also when the display unit changed
        // while it had focus.
        (*edited && *text != shown).then(|| units::parse_length(text, self.unit).map_err(|error| error.to_string()))
    }
}

/// Apply a validated preset without changing the project, undo history or another view's tool.
fn set_size(tracks: &mut crate::board_tracks::State, value: Size) {
    match value {
        Size::Width(width) => tracks.select_width(width),
        Size::Via([pad, drill]) => tracks.select_via(pad, drill),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opening Custom and accepting unchanged mil values preserves every stored nanometre.
    #[test]
    fn unchanged_custom_mil_values_round_trip_exactly() {
        let mut h = crate::tests::harness();
        h.state_mut().run("project.new", &serde_json::json!({}));
        h.run();
        let source = h.state().views.active.input(h.state().session()).unwrap();
        for current in [Size::Width(300_000), Size::Width(254_001), Size::Via([600_000, 300_000]), Size::Via([762_001, 304_801])] {
            let edit = Edit::new(source, current, Unit::Mil);
            assert_eq!(edit.value().unwrap(), current);
        }
    }

    /// Saved custom choices round-trip exactly and cannot bypass engine bounds or grow unbounded.
    #[test]
    fn custom_presets_round_trip_and_reject_invalid_storage() {
        let mut saved = Presets::default();
        saved.remember(Size::Width(508_000)).unwrap();
        saved.remember(Size::Via([762_000, 304_800])).unwrap();
        let text = saved.storage_text();
        let restored = Presets::from_storage(text.clone());
        assert_eq!(restored.storage_text(), text);
        assert!(restored.choices(Size::Width(250_000)).contains(&Size::Width(508_000)));
        assert!(restored.choices(Size::Via([600_000, 300_000])).contains(&Size::Via([762_000, 304_800])));
        saved.remember(Size::Width(508_000)).unwrap();
        saved.remember(Size::Via([600_000, 300_000])).unwrap();
        assert_eq!(saved.storage_text(), text);
        for invalid in [Size::Width(0), Size::Width(MAX_WIDTH_NM + 1), Size::Via([300_000, 300_000]), Size::Via([400_000, 49_999])] {
            assert!(saved.remember(invalid).is_err());
            assert_eq!(saved.storage_text(), text);
        }
        let empty = Presets::default().storage_text();
        for invalid in [
            "{\"widths\":[0],\"vias\":[]}".to_owned(),
            "{\"widths\":[],\"vias\":[[300000,300000]]}".to_owned(),
            " ".repeat(16_385),
            serde_json::to_string(&Presets { widths: vec![250_000; MAX_PRESETS + 1], ..Presets::default() }).unwrap(),
        ] {
            assert_eq!(Presets::from_storage(Some(invalid)).storage_text(), empty);
        }
    }

    /// Presets use the launcher's ordinary settings path and flush without a project save.
    #[test]
    fn custom_presets_survive_launcher_restart() {
        #[derive(Default)]
        struct Storage(std::collections::BTreeMap<String, String>);
        impl eframe::Storage for Storage {
            fn get_string(&self, key: &str) -> Option<String> {
                self.0.get(key).cloned()
            }
            fn set_string(&mut self, key: &str, value: String) {
                self.0.insert(key.into(), value);
            }
            fn remove_string(&mut self, key: &str) {
                self.0.remove(key);
            }
            fn flush(&mut self) {}
        }
        let mut app = PcbApp::default();
        app.routing_presets.remember(Size::Width(508_000)).unwrap();
        app.routing_presets.remember(Size::Via([762_000, 304_800])).unwrap();
        assert!(app.routing_presets.dirty);
        let saved = app.routing_presets.storage_text();
        let mut storage = Storage::default();
        eframe::App::save(&mut app, &mut storage);
        assert!(!app.routing_presets.dirty);
        let mut cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        cc.storage = Some(&storage);
        let restored = PcbApp::new(&cc);
        assert_eq!(restored.routing_presets.storage_text(), saved);
        assert!(!restored.routing_presets.dirty);
    }
}
