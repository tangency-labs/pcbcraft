//! Shared read-only presentation for fixture supply observations.
use pcbcraft_chrome::{controls, properties};
use pcbcraft_engine::{Session, library::parts::Reference};

/// Render the opt-in collapsed fixture section without offering any edits.
pub(crate) fn show(ui: &mut egui::Ui, session: &Session, orderable: Option<&Reference>) {
    if !session.supply_fixtures_enabled() {
        return;
    }
    controls::collapsing(ui, "supply_snapshot", "Supply snapshot", false, None, |ui| {
        let Some(snapshot) = orderable.and_then(|reference| session.supply_fixture(reference)) else {
            ui.label("No supply data");
            return;
        };
        for (label, value) in [
            ("Price", snapshot.price().map(str::to_owned)),
            ("Stock", snapshot.stock().map(|stock| stock.to_string())),
            ("Lifecycle", snapshot.lifecycle().map(str::to_owned)),
        ] {
            properties::field(ui, label, |ui| {
                if let Some(value) = value {
                    let text = format!("{value} · {} · {} (synthetic fixture)", snapshot.date(), snapshot.source());
                    ui.add(egui::Label::new(&text).truncate().show_tooltip_when_elided(false)).on_hover_text(&text);
                } else {
                    ui.label("Unknown");
                }
            });
        }
    });
}
