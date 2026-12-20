//! Schematic sources of the Compare card. Build all display strings on the comparison worker.
use super::*;
use pcbcraft_engine::board::diff::design::{self, PartChange};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Source {
    #[default]
    Board,
    Outstanding,
    Saved,
}

impl Source {
    pub(super) const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::Board, "board", "Board revision"),
        (Self::Outstanding, "outstanding", "Outstanding schematic changes"),
        (Self::Saved, "saved", "Saved schematic"),
    ];

    pub(super) fn key(self) -> &'static str {
        Self::ALL.into_iter().find(|(source, ..)| *source == self).unwrap().1
    }
}

#[derive(Debug)]
struct Category {
    title: &'static str,
    total: usize,
    rows: Vec<(String, String)>,
}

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
            if let Some(package) = &state.package {
                text.push_str(&format!("{} v{} · {}\n", package.definition, package.revision, json!(package.mapping)));
            }
        } else {
            text.push_str(&format!("{label}: absent\n"));
        }
    }
    let kind = match (&row.before, &row.after) {
        (None, _) => "selected only".into(),
        (_, None) => "accepted only".into(),
        _ => row.fields.join(", "),
    };
    (format!("Part {} · {kind}", row.id), text)
}

fn group(row: &design::ConnectionGroup) -> (String, String) {
    let pins = row.terminals.iter().map(|pin| format!("{}:{}", pin.component, pin.terminal)).collect::<Vec<_>>();
    (format!("{} terminals", row.terminal_count), format!("Showing {}: {}", pins.len(), pins.join(", ")))
}

impl Review {
    pub(super) fn build(current: &Project, saved: Option<&Project>, board: BoardTarget) -> Result<Self, String> {
        let (limits, categories) = if let Some(saved) = saved {
            let report = design::compare(current, saved, board)?;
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
                category("Unresolved on board", report.unresolved_board_part_instances.total, &report.unresolved_board_part_instances.rows, part),
                category("Unresolved in save", report.unresolved_selected_parts.total, &report.unresolved_selected_parts.rows, part),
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
                category("Parts", report.details.total, &report.details.rows, |row| {
                    let (_, text) = part(row);
                    (format!("Part {}", row.id), text)
                }),
                category("Nets added", changes.added_nets.len(), &changes.added_nets, |net| {
                    (format!("{} terminals", net.terminals.len()), json!(net).to_string())
                }),
                category("Nets removed", changes.removed_nets.len(), &changes.removed_nets, |net| {
                    (format!("{} terminals", net.terminals.len()), json!(net).to_string())
                }),
                category("Net records", changes.promoted_nets.len(), &changes.promoted_nets, |net| {
                    (format!("{} → {}", net.from, net.to), json!(net).to_string())
                }),
                category("Blockers", changes.blockers.len(), &changes.blockers, |blocker| {
                    (format!("Part {}", blocker.component()), json!(blocker).to_string())
                }),
            ];
            (report.limitations, categories)
        };
        Ok(Self { limits, categories, selected: None })
    }

    pub(super) fn inspect(&self, revision: u64) -> Value {
        let counts: BTreeMap<_, _> = self.categories.iter().map(|category| (category.title, category.total)).collect();
        json!({"revision":revision,"counts":counts,"limitations":self.limits})
    }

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
            ui.strong(label);
            egui::ScrollArea::vertical().id_salt("design_details").max_height(140.).show(ui, |ui| {
                ui.add(egui::Label::new(detail).wrap());
            });
        }
    }
}
