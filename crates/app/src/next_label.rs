//! Enter right after placing a schematic label opens the dialog for the next one of its kind.
use crate::{Dialog, PcbApp, editor_view::ViewInput, hierarchy, schematic_canvas::Tool};
use pcbcraft_engine::{hierarchy::Direction, net_labels::Style, schematic::PinOrientation};

/// The kind and facing that the next label takes over from the one just placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `rotation` is set when the placed label was turned by hand instead of facing its pin.
    Net {
        style: Style,
        rotation: Option<u16>,
    },
    Hierarchical {
        direction: Direction,
        orientation: PinOrientation,
    },
}

/// A placed label that Enter can follow up. It stands only while the view's input is the one
/// captured after the placement, so an edit, Undo, or a change of sheet or view ends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Offer {
    source: ViewInput,
    kind: Kind,
}

impl PcbApp {
    /// Remember a label that was just placed. Callers report only successful placements.
    pub(crate) fn offer_next_label(&mut self, kind: Kind) {
        self.views.active.schematic.next_label = self.views.active.input(&self.session).map(|source| Offer { source, kind });
    }

    /// Open the dialog for the next label on a fresh Enter, and report whether it did. The copy
    /// that repeated placement leaves on the pointer gives way to the dialog, which takes over a
    /// turn made on it. Any other tool, a selection or a newer document state withdraws the
    /// offer. A control that holds the keyboard focus keeps its Enter.
    pub(crate) fn take_next_label(&mut self, ctx: &egui::Context) -> bool {
        let Some(offer) = self.views.active.schematic.next_label else {
            return false;
        };
        let schematic = &self.views.active.schematic;
        let copy = match &schematic.tool {
            Some(Tool::NetLabel { label, orient_to_pin, .. }) if label.id == 0 => Some((!orient_to_pin).then_some(label.rotation)),
            _ => None,
        };
        let stands = (schematic.tool.is_none() || copy.is_some())
            && schematic.selection.is_empty()
            && schematic.selected_hierarchy.is_none()
            && self.views.active.input(&self.session) == Some(offer.source);
        if !stands {
            self.views.active.schematic.next_label = None;
            return false;
        }
        if ctx.memory(|memory| memory.focused().is_some()) || !fresh_enter(ctx) {
            return false;
        }
        self.views.active.schematic.next_label = None;
        self.views.active.schematic.tool = None;
        match offer.kind {
            Kind::Net { style, rotation } => {
                let rotation = copy.unwrap_or(rotation);
                self.begin_net_label(style);
                if let (Dialog::NetLabel(edit), Some(rotation)) = (&mut self.dialog, rotation) {
                    edit.keep_rotation(rotation);
                }
            }
            Kind::Hierarchical { direction, orientation } => {
                self.begin_hierarchy(hierarchy::Kind::Label);
                if let Dialog::Hierarchy(edit) = &mut self.dialog {
                    edit.face(direction, orientation);
                }
            }
        }
        true
    }
}

/// Consume this frame's plain Enter presses and report whether one was fresh. Repeats of a held
/// key are dropped, so an Enter that already acted cannot act again.
pub(crate) fn fresh_enter(ctx: &egui::Context) -> bool {
    ctx.input_mut(|input| {
        let mut fresh = false;
        input.events.retain(|event| match event {
            egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat, modifiers, .. } if modifiers.is_none() => {
                fresh |= !repeat;
                false
            }
            _ => true,
        });
        fresh
    })
}
