//! Schematic sources of the Compare card. Build all display strings on the comparison worker.
use super::*;
use pcbcraft_engine::board::{
    diff::design::{self, PartChange},
    update::{Blocker, NetState, TerminalKey},
};

/// Which comparison source the Compare card displays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Source {
    /// Object-level board diff against an earlier saved copy.
    #[default]
    Board,
    /// Pending Update PCB reconciliation changes for the open project.
    Outstanding,
    /// Accepted board baseline compared against a selected saved schematic copy.
    Saved,
}

impl Source {
    /// Available sources in UI order with their stable inspection key and menu label.
    pub(super) const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::Board, "board", "Board revision"),
        (Self::Outstanding, "outstanding", "Outstanding schematic changes"),
        (Self::Saved, "saved", "Saved schematic"),
    ];

    /// Stable key reported for this source in `inspect_editor` output.
    pub(super) fn key(self) -> &'static str {
        Self::ALL.into_iter().find(|(source, ..)| *source == self).map_or("board", |(_, key, _)| key)
    }
}

/// One displayed section of a schematic comparison review, holding the full count alongside a
/// bounded prefix of `(label, detail)` rows.
#[derive(Debug)]
struct Category {
    title: &'static str,
    total: usize,
    rows: Vec<(String, String)>,
}

/// Off-thread schematic comparison report rendered inside the Compare card, keeping limitations,
/// categorized change rows, and the currently selected row.
#[derive(Debug)]
pub(super) struct Review {
    limits: Vec<&'static str>,
    categories: Vec<Category>,
    selected: Option<(usize, usize)>,
}

/// Keep only the display prefix, including for the full Update PCB preview.
fn category<T>(title: &'static str, total: usize, rows: &[T], render: impl Fn(&T) -> (String, String)) -> Category {
    Category { title, total, rows: rows.iter().take(64).map(render).collect() }
}

/// Format an added, removed, or edited part row as `(summary_label, multiline_details)`,
/// including before/after states, typed quantity text, terminals, package mapping, and
/// unconnected pads when present.
fn part(row: &PartChange) -> (String, String) {
    let mut text = String::new();
    for (label, state) in [("Before", &row.before), ("After", &row.after)] {
        if let Some(state) = state {
            text.push_str(&format!(
                "{label}: {} · {} · {}:{} v{}\n",
                state.reference,
                state.display_value(),
                state.library,
                state.definition,
                state.revision
            ));
            if state.primary_quantity.is_some() {
                text.push_str(&format!("Typed quantity · stored text: {}\n", state.value));
            }
            text.push_str(&format!("Terminals: {}\n", state.terminals.join(", ")));
            if let Some(package) = &state.package {
                text.push_str(&format!(
                    "{}:{} v{} · mapping {}\n",
                    package.library.as_deref().unwrap_or("legacy"),
                    package.definition,
                    package.revision,
                    json!(package.mapping)
                ));
                if !package.unconnected_pads.is_empty() {
                    text.push_str(&format!("Unconnected pads: {}\n", package.unconnected_pads.join(", ")));
                }
            }
        } else {
            text.push_str(&format!("{label}: absent\n"));
        }
    }
    let kind = match (&row.before, &row.after) {
        (None, _) => "added".into(),
        (_, None) => "removed".into(),
        _ => row.fields.join(", "),
    };
    (format!("Part {} · {kind}", row.id), text)
}

/// Format an unresolved part row using its component number and [`part`] details.
fn unresolved(row: &PartChange) -> (String, String) {
    (format!("Part {}", row.id), part(row).1)
}

/// Format up to 16 logical terminals alongside the total terminal count.
fn terminals(pins: &[TerminalKey]) -> String {
    let shown = pins.iter().take(16).map(|pin| format!("{}:{}", pin.component, pin.terminal)).collect::<Vec<_>>();
    format!("Showing {} of {} terminals: {}", shown.len(), pins.len(), shown.join(", "))
}

/// Format a net change row using its display name (falling back to joined net names) and
/// terminal summary.
fn net(row: &NetState) -> (String, String) {
    let name = row.display_name.clone().unwrap_or_else(|| row.names.join(", "));
    (format!("{name} · {} terminals", row.terminals.len()), terminals(&row.terminals))
}

/// Format a saved-comparison logical connection group with its total count and retained pins.
fn group(row: &design::ConnectionGroup) -> (String, String) {
    let pins = row.terminals.iter().map(|pin| format!("{}:{}", pin.component, pin.terminal)).collect::<Vec<_>>();
    (format!("{} terminals", row.terminal_count), format!("Showing {}: {}", pins.len(), pins.join(", ")))
}

impl Review {
    /// Build a read-only schematic review for `board` on a worker thread.
    ///
    /// Pass `saved: Some(project)` to run [`design::compare_saved`] against that saved copy, or
    /// `saved: None` to run [`design::outstanding`] for pending Update PCB changes. When opening
    /// migrated bundled libraries, `original` supplies the pre-upgrade accepted footprint pins so
    /// saved comparisons check the exact original pins while that opening baseline remains active
    /// (ignored for Outstanding or after a subsequent board acceptance).
    ///
    /// # Errors
    ///
    /// Propagates engine comparison failures such as a missing board, mismatched project or board
    /// target, missing accepted baseline, library migration failure, or Update PCB reconciliation
    /// error.
    pub(super) fn build(
        current: &Project,
        saved: Option<&Project>,
        board: BoardTarget,
        original: Option<&design::SavedDesign>,
    ) -> Result<Self, String> {
        let (limits, categories) = if let Some(saved) = saved {
            let report = design::compare_saved(current, saved, board, original)?;
            let categories = vec![
                category("Parts", report.components.total, &report.components.rows, part),
                category("Uncertain", report.uncertain.total, &report.uncertain.rows, |row| {
                    let (label, text) = part(&row.candidates);
                    (
                        label,
                        format!(
                            "{}\n{text}Groups before: {}\nGroups after: {}",
                            row.reason.replace('_', " "),
                            json!(row.accepted_groups),
                            json!(row.selected_groups)
                        ),
                    )
                }),
                category(
                    "Unresolved on board",
                    report.unresolved_board_part_instances.total,
                    &report.unresolved_board_part_instances.rows,
                    unresolved,
                ),
                category("Unresolved in save", report.unresolved_selected_parts.total, &report.unresolved_selected_parts.rows, unresolved),
                category("Connections added", report.connections.added.total, &report.connections.added.rows, group),
                category("Connections removed", report.connections.removed.total, &report.connections.removed.rows, group),
                category("Footprint definitions", report.library.total, &report.library.rows, |pin| {
                    (
                        format!("{}:{} v{}", pin.library, pin.footprint, pin.board_revision),
                        format!("Exact pin: {}. Newest saved revision: {}", json!(pin.exact_pin), json!(pin.newest_saved_revision)),
                    )
                }),
            ];
            (report.limitations, categories)
        } else {
            let report = design::outstanding(current, board)?;
            let changes = &report.changes;
            let categories = vec![
                category("Parts", report.details.total, &report.details.rows, part),
                category("Nets added", changes.added_nets.len(), &changes.added_nets, net),
                category("Nets removed", changes.removed_nets.len(), &changes.removed_nets, net),
                category("Net records", changes.promoted_nets.len(), &changes.promoted_nets, |net| {
                    (format!("{} → {}", net.from, net.to), terminals(&net.terminals))
                }),
                category("Blockers", changes.blockers.len(), &changes.blockers, |blocker| {
                    let reason = match blocker {
                        Blocker::MissingPackage { .. } => "Missing footprint assignment".into(),
                        Blocker::PadOverrideConflict { footprint, pads, .. } => {
                            format!("Footprint {footprint}: conflicting pad overrides on {}", pads.join(", "))
                        }
                    };
                    (format!("Part {}", blocker.component()), reason)
                }),
            ];
            (report.limitations, categories)
        };
        Ok(Self { limits, categories, selected: None })
    }

    /// Return the retained `(label, detail)` rows of one named category for UI tests.
    #[cfg(test)]
    pub(super) fn category_rows(&self, title: &str) -> &[(String, String)] {
        self.categories.iter().find(|category| category.title == title).map_or(&[], |category| category.rows.as_slice())
    }

    /// Serialize the review's revision, full category counts, and limitation notices for
    /// `inspect_editor` output.
    pub(super) fn inspect(&self, revision: u64) -> Value {
        let counts: BTreeMap<_, _> = self.categories.iter().map(|category| (category.title, category.total)).collect();
        json!({"revision":revision,"counts":counts,"limitations":self.limits})
    }

    /// Render limitation notices, the scrollable categorized list (marking truncated categories
    /// that exceed the 64-row prefix), and the selected row's details.
    pub(super) fn show(&mut self, ui: &mut Ui) {
        for limit in &self.limits {
            ui.add(egui::Label::new(shell::dim(*limit)).wrap());
        }
        egui::ScrollArea::vertical().id_salt("design_changes").max_height(LIST_HEIGHT).show(ui, |ui| {
            for (index, category) in self.categories.iter().enumerate() {
                let title = format!("{} ({})", category.title, category.total);
                ui.strong(title);
                for (row, (label, _)) in category.rows.iter().enumerate() {
                    let key = Some((index, row));
                    if ui.selectable_label(self.selected == key, label).clicked() {
                        self.selected = key;
                    }
                }
                if category.total > category.rows.len() {
                    ui.label("Only the first 64 changes are shown.");
                }
            }
        });
        if let Some((index, row)) = self.selected {
            let (label, detail) = &self.categories[index].rows[row];
            ui.strong(label.as_str());
            egui::ScrollArea::vertical().id_salt("design_details").max_height(140.).show(ui, |ui| {
                ui.add(egui::Label::new(detail.as_str()).wrap());
            });
        }
    }
}
