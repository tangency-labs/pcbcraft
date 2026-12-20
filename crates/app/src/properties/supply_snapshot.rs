//! Shared read-only presentation for fixture supply observations.
use pcbcraft_chrome::{controls, properties};
use pcbcraft_engine::{
    Session,
    library::parts::Reference,
    supply_fixtures::{Offer, PriceBreak, Snapshot},
};
use std::collections::BTreeMap;

/// Render the opt-in collapsed fixture section without offering any edits.
pub(crate) fn show(ui: &mut egui::Ui, session: &Session, orderable: Option<&Reference>) {
    if !session.supply_fixtures_enabled() {
        return;
    }
    controls::collapsing(ui, "supply_snapshot", "Supply snapshot", false, None, |ui| {
        let Some(snapshot) = orderable.and_then(|reference| session.supply_fixture(reference)) else {
            if orderable.is_some_and(|key| session.supply_refresh_expired(key)) {
                line(ui, "Refresh failed · no retained observation");
            }
            ui.label("No supply data");
            return;
        };
        if let Some(age) = snapshot.age_hours() {
            let status = if snapshot.refresh_failed() { "Refresh failed · stale" } else { "Refresh successful" };
            line(ui, format!("{status} · {age} h old · synthetic fixture"));
            line(ui, format!("Manufacturer lifecycle: {}", snapshot.lifecycle().unwrap_or("Unknown")));
            line(ui, format!("{} · {}", snapshot.source(), snapshot.observed_at()));
            offers(ui, snapshot);
            return;
        }
        // Original day-only fixtures don't specify a quantity tier or refresh history.
        if snapshot.price().is_some() {
            line(ui, "Price as supplied · quantity break unknown");
        }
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

fn line(ui: &mut egui::Ui, value: impl Into<egui::WidgetText>) {
    ui.add(egui::Label::new(value).wrap());
}

fn price(offer: &Offer, tier: &PriceBreak) -> String {
    format!("{} {} each at {}+", offer.currency.as_deref().unwrap_or("Currency unknown"), tier.unit_price, tier.quantity)
}

fn count(value: Option<u32>) -> String {
    value.map_or_else(|| "Unknown".into(), |n| n.to_string())
}

fn offers(ui: &mut egui::Ui, snapshot: &Snapshot) {
    // Prefer the most widely shared exact break, then the smallest quantity. Never interpolate.
    let mut coverage = BTreeMap::new();
    for tier in snapshot.offers().iter().flat_map(|offer| &offer.breaks) {
        *coverage.entry(tier.quantity).or_insert(0usize) += 1;
    }
    for (index, offer) in snapshot.offers().iter().enumerate() {
        ui.separator();
        line(ui, egui::RichText::new(format!("{} · {}", offer.supplier, offer.packaging.as_deref().unwrap_or("Packaging unknown"))).strong());
        line(ui, format!("Stock: {} · {}", count(offer.stock), offer.availability.as_deref().unwrap_or("Availability unknown")));
        let tier = offer.breaks.iter().rev().max_by_key(|tier| coverage[&tier.quantity]);
        line(ui, tier.map_or_else(|| "Unit price unknown".into(), |tier| price(offer, tier)));
        let title = format!("Offer {} details", index + 1);
        controls::collapsing(ui, ("offer", index), &title, false, None, |ui| {
            line(ui, format!("SKU: {}", offer.sku.as_deref().unwrap_or("Unknown")));
            line(ui, format!("Minimum order: {}", count(offer.minimum_order)));
            for tier in &offer.breaks {
                line(ui, price(offer, tier));
            }
            line(ui, format!("{} · {}", offer.source, snapshot.observed_at()));
        });
    }
}
