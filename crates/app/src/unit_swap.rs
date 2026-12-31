//! "Swap Unit…" exchanges the unit drawn by one placed symbol with an equivalent unit of the
//! same component. The engine decides which units are equivalent and plans every pin change;
//! this form picks the other unit and shows the engine's preview before anything changes.

use crate::{Dialog, PcbApp, ViewInput};
use pcbcraft_chrome::{automation, controls, properties, shell};
use pcbcraft_engine::schematic::swap_units::SWAP_UNITS;
use serde_json::{Value, json};

/// Shown in place of the preview once the form no longer matches its view or revision.
const STALE: &str = "View or project changed. Cancel, then choose Swap Unit again.";
/// Tallest pin list before it scrolls.
const LIST_HEIGHT: f32 = 260.0;

/// The form's captured symbol, the units it can swap with, and the preview of the chosen one.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    symbol: String,
    /// The symbol's reference with its unit, such as `U1 A`.
    reference: String,
    /// Equivalent placed units as symbol ID and reference.
    choices: Vec<(String, String)>,
    with: String,
    /// The unit the preview answers for, and the engine's `unit_swap` report or refusal.
    preview: Option<(String, Result<Value, String>)>,
}

impl Edit {
    /// The live target prefix `unit_swap:<view>` of this form's controls.
    fn scope(&self) -> String {
        format!("unit_swap:{}", self.source.view().0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// The command parameters for the chosen unit at the captured revision.
    fn request(&self, dry_run: bool) -> Value {
        json!({"symbol":self.symbol,"with":self.with,"dry_run":dry_run,"expected_revision":self.source.revision})
    }

    /// The displayed reference of a symbol that takes part in the swap.
    fn name(&self, symbol: &str) -> &str {
        self.choices.iter().find(|(id, _)| id == symbol).map_or(&self.reference, |(_, name)| name)
    }
}

/// A pin with its footprint pads when they are not simply the pin's own number.
fn pin_label(pin: &Value, pads: &Value) -> String {
    let pin = pin.as_str().unwrap_or_default();
    let pads: Vec<_> = pads.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    match pads.as_slice() {
        [] => pin.to_owned(),
        [pad] if *pad == pin => pin.to_owned(),
        [pad] => format!("{pin} (pad {pad})"),
        pads => format!("{pin} (pads {})", pads.join(", ")),
    }
}

impl PcbApp {
    /// Open the form for the one selected symbol when its component has an equivalent placed
    /// unit. An open dialog, an active tool or any other selection opens nothing.
    pub(super) fn begin_unit_swap(&mut self) {
        let Some(symbol) = self.views.active.schematic.selection.single_symbol().map(str::to_owned) else { return };
        if !matches!(self.dialog, Dialog::None) || self.views.active.schematic.tool.is_some() {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(project) = self.views.active.snapshot(&self.session) else { return };
        let Some(placed) = project.symbols().iter().find(|placed| placed.id() == symbol) else { return };
        let Some(part) = project.component(placed) else { return };
        let choices = project.swappable_units(&symbol);
        let Some((with, _)) = choices.first().cloned() else { return };
        let reference = placed.display_reference(part.reference());
        self.message = None;
        self.dialog = Dialog::UnitSwap(Box::new(Edit { source, symbol, reference, choices, with, preview: None }));
    }

    /// Render the form. Cancel and closing change nothing, a refusal stays on screen, and Swap
    /// runs only for the preview that was shown. Once the originating view or the project
    /// changes, only Cancel remains.
    pub(super) fn unit_swap_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source));
        if current && edit.preview.as_ref().is_none_or(|(with, _)| *with != edit.with) {
            let answer = self.session.execute(SWAP_UNITS, &edit.request(true)).map(|reply| reply["unit_swap"].clone());
            edit.preview = Some((edit.with.clone(), answer.map_err(|error| error.to_string())));
        }
        let ready = current && matches!(&edit.preview, Some((_, Ok(_))));
        let scope = edit.scope();
        let title = format!("Swap Unit {}", edit.reference);
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut egui::Ui, edit: &mut Box<Edit>| {
            let options: Vec<_> = edit.choices.iter().map(|(id, name)| (id.as_str(), name.clone())).collect();
            properties::named_choice(ui, "Swap with", "unit_swap_with", &mut edit.with, &options, &format!("{scope}:with"));
            ui.add_space(6.0);
            match &edit.preview {
                _ if !current => {
                    ui.label(shell::error(STALE));
                }
                Some((_, Ok(report))) => {
                    ui.label("The drawings and wires stay in place. These pins change:");
                    pin_list(ui, edit, report);
                    ui.label(shell::dim("Use Update PCB to review the change on the board."));
                }
                Some((_, Err(reason))) => {
                    ui.label(shell::error(reason.as_str()));
                }
                None => {}
            }
        };
        let closing = shell::form_dialog_width(ctx, "unit_swap", &title, 440.0, &mut edit, body, |ui, edit| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let swap = ui.add_enabled(ready, controls::action("Swap Units", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &swap, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = swap.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            return;
        }
        // Another unit chosen in this same frame has no preview yet: show it first.
        let shown = edit.preview.as_ref().is_some_and(|(with, _)| *with == edit.with);
        if submit && ready && shown {
            match self.session.apply(SWAP_UNITS, &edit.request(false)) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                    return;
                }
                Err(error) => edit.preview = Some((edit.with.clone(), Err(error.to_string()))),
            }
        } else if !shown {
            ctx.request_repaint();
        }
        self.dialog = Dialog::UnitSwap(edit);
    }
}

/// One line per drawn pin: the unit's drawing, its pin now and after the swap, and its net.
fn pin_list(ui: &mut egui::Ui, edit: &Edit, report: &Value) {
    egui::ScrollArea::vertical().id_salt("unit_swap_list").max_height(LIST_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
        egui::Grid::new("unit_swap_pins").num_columns(4).striped(true).spacing([24.0, 4.0]).show(ui, |ui| {
            for heading in ["Drawing", "Pin now", "Pin after", "Net"] {
                ui.strong(heading);
            }
            ui.end_row();
            for pin in report["pins"].as_array().into_iter().flatten() {
                ui.label(edit.name(pin["symbol"].as_str().unwrap_or_default()));
                ui.label(pin_label(&pin["from"], &pin["from_pads"]));
                ui.label(pin_label(&pin["to"], &pin["to_pads"]));
                ui.label(pin["net"].as_str().unwrap_or("Unconnected"));
                ui.end_row();
            }
        });
    });
}
