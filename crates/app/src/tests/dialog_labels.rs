//! Form labels and choices that were cut off at the default column width show in full.
use super::{board_views::board_harness, *};
use egui::accesskit::Role;

/// Width the default label column gives every label; a label that needs more is cut off there.
const DEFAULT_COLUMN: f32 = 72.0;

/// The drawn width of the text label `text`.
fn label_width(h: &Harness<'_, PcbApp>, text: &str) -> f32 {
    h.get_by_role_and_label(Role::Label, text).rect().width()
}

/// Output Setup widens its label column to fit its longest label.
#[test]
fn output_setup_shows_its_labels_in_full() {
    let mut h = board_harness();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.state_mut().begin_output_setup();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::OutputSetup(_)));
    for label in ["Recipe name", "Output name", "ZIP filename"] {
        let width = label_width(&h, label);
        assert!(width > DEFAULT_COLUMN, "{label} is {width} wide");
    }
}
