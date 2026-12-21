//! Deliberately injected, synthetic supply observations. Not a provider or a saved format.
use crate::{Session, library::parts::Reference};
use serde::Serialize;
use std::collections::BTreeMap;

/// Exact decimal display value at an inclusive quantity break; no conversion or costing.
#[derive(Clone, Debug, Serialize)]
pub struct PriceBreak {
    pub quantity: u32,
    pub unit_price: String,
}

/// One independently attributed observation, captured at the bundle's timestamp.
#[derive(Clone, Debug, Serialize)]
pub struct Offer {
    pub supplier: String,
    pub sku: Option<String>,
    pub packaging: Option<String>,
    pub minimum_order: Option<u32>,
    pub stock: Option<u32>,
    pub availability: Option<String>,
    pub currency: Option<String>,
    pub breaks: Vec<PriceBreak>,
    pub source: String,
}

fn text(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 120 || value.chars().any(char::is_control) {
        return Err("Supply fixture text must contain 1–120 printable characters.".into());
    }
    Ok(value.to_owned())
}

impl Offer {
    fn validate(&mut self) -> Result<(), String> {
        self.supplier = text(&self.supplier)?;
        self.source = text(&self.source)?;
        for field in [&mut self.sku, &mut self.packaging, &mut self.availability].into_iter().flatten() {
            *field = text(field)?;
        }
        if self.currency.as_ref().is_some_and(|code| code.len() != 3 || !code.bytes().all(|c| c.is_ascii_uppercase())) {
            return Err("Use a three-letter uppercase currency code.".into());
        }
        if self.breaks.len() > 64 {
            return Err("Supply fixtures allow at most 64 breaks per offer.".into());
        }
        self.breaks.sort_by_key(|tier| tier.quantity);
        let mut previous = 0;
        for tier in &self.breaks {
            let price = tier.unit_price.as_str();
            if tier.quantity <= previous
                || price.len() > 32
                || !price.split('.').all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                || price.matches('.').count() > 1
            {
                return Err("Use distinct positive quantities and nonnegative decimal unit prices.".into());
            }
            previous = tier.quantity;
        }
        Ok(())
    }
}

/// Time is simulated by the fixture host, never by a background clock. Retention is opt-in.
#[derive(Clone, Debug, Serialize)]
struct Batch {
    observed_at: String,
    offers: Vec<Offer>,
    age_hours: u32,
    refresh_failed: bool,
    retain_hours: Option<u32>,
}

/// One dated observation bundle for an exact orderable part. Missing observations are unknown.
/// Price and lifecycle are display text; neither is used in a design decision.
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    date: String,
    source: String,
    price: Option<String>,
    stock: Option<u32>,
    lifecycle: Option<String>,
    #[serde(flatten)]
    batch: Option<Batch>,
}

impl Snapshot {
    /// Require dated, attributed and bounded display data before a fixture can be installed.
    pub fn new(date: &str, source: &str, price: Option<&str>, stock: Option<u32>, lifecycle: Option<&str>) -> Result<Self, String> {
        if !valid_date(date) {
            return Err("Supply fixtures require a date in YYYY-MM-DD form.".into());
        }
        if price.is_none() && stock.is_none() && lifecycle.is_none() {
            return Err("A supply fixture needs at least one observation.".into());
        }
        Ok(Self {
            date: date.into(),
            source: text(source)?,
            price: price.map(text).transpose()?,
            stock,
            lifecycle: lifecycle.map(text).transpose()?,
            batch: None,
        })
    }

    /// A single synthetic capture (UTC, whole seconds). All suppliers share its observation time.
    pub fn from_offers(
        observed_at: &str,
        source: &str,
        lifecycle: Option<&str>,
        mut offers: Vec<Offer>,
        retain_hours: Option<u32>,
    ) -> Result<Self, String> {
        let valid_time = observed_at.as_bytes().get(10..).is_some_and(|time| {
            time.len() == 10
                && time[0] == b'T'
                && time[3] == b':'
                && time[6] == b':'
                && time[9] == b'Z'
                && [1, 4, 7].into_iter().all(|i| {
                    time[i].is_ascii_digit()
                        && time[i + 1].is_ascii_digit()
                        && (time[i] - b'0') * 10 + time[i + 1] - b'0' < if i == 1 { 24 } else { 60 }
                })
        });
        let date = observed_at.get(..10).unwrap_or_default();
        if !valid_date(date) || !valid_time {
            return Err("Use a UTC capture time in YYYY-MM-DDTHH:MM:SSZ form.".into());
        }
        if offers.is_empty() || offers.len() > 32 {
            return Err("Supply fixtures require 1–32 offers.".into());
        }
        for offer in &mut offers {
            offer.validate()?;
        }
        Ok(Self {
            date: date.into(),
            source: text(source)?,
            price: None,
            stock: None,
            lifecycle: lifecycle.map(text).transpose()?,
            batch: Some(Batch { observed_at: observed_at.into(), offers, age_hours: 0, refresh_failed: false, retain_hours }),
        })
    }

    /// The legacy single-observation fixture has day precision only.
    pub fn observed_at(&self) -> &str {
        self.batch.as_ref().map_or(self.date(), |batch| &batch.observed_at)
    }

    pub fn offers(&self) -> &[Offer] {
        self.batch.as_ref().map_or(&[], |batch| &batch.offers)
    }

    pub fn age_hours(&self) -> Option<u32> {
        self.batch.as_ref().map(|batch| batch.age_hours)
    }

    pub fn refresh_failed(&self) -> bool {
        self.batch.as_ref().is_some_and(|batch| batch.refresh_failed)
    }

    /// Calendar date of all observations in this bundle.
    pub fn date(&self) -> &str {
        &self.date
    }
    /// Source label displayed alongside every observed value.
    pub fn source(&self) -> &str {
        &self.source
    }
    /// Display-only price, including the fixture's currency when supplied.
    pub fn price(&self) -> Option<&str> {
        self.price.as_deref()
    }
    /// Observed count, with zero distinct from an absent observation.
    pub fn stock(&self) -> Option<u32> {
        self.stock
    }
    /// Display-only lifecycle observation.
    pub fn lifecycle(&self) -> Option<&str> {
        self.lifecycle.as_deref()
    }
}

/// Accept only an ISO calendar date, including Gregorian leap-day validity.
fn valid_date(date: &str) -> bool {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !b[..4].iter().chain(&b[5..7]).chain(&b[8..]).all(u8::is_ascii_digit) {
        return false;
    }
    let year = date[..4].parse::<u16>().unwrap_or_default();
    let month = date[5..7].parse::<usize>().unwrap_or_default();
    let day = date[8..].parse::<u8>().unwrap_or_default();
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = [0, 31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    year > 0 && day > 0 && days.get(month).is_some_and(|limit| day <= *limit)
}

impl Session {
    /// Install a complete set of synthetic fixtures in this session, or turn fixture display off.
    /// This host-only hook is not an editor command, provider interface, file load or history edit.
    pub fn set_supply_fixtures(&mut self, fixtures: Option<BTreeMap<Reference, Snapshot>>) -> Result<(), String> {
        if let Some(fixtures) = &fixtures {
            for reference in fixtures.keys() {
                reference.validate()?;
            }
        }
        self.supply_fixtures = fixtures.map(|map| map.into_iter().map(|(key, snapshot)| (key, Some(snapshot))).collect());
        // Fixture changes affect inspection without advancing the authored revision.
        self.inspection_summary_cache = std::sync::Mutex::new(None);
        Ok(())
    }

    /// Replace one exact observation on success. On failure advance simulated time since
    /// the previous attempt; repeated failures cannot renew the original retention window.
    pub fn refresh_supply_fixture(&mut self, reference: &Reference, replacement: Option<Snapshot>, elapsed_hours: u32) -> Result<(), String> {
        reference.validate()?;
        let fixtures = self.supply_fixtures.as_mut().ok_or("Supply fixtures are disabled.")?;
        if let Some(snapshot) = replacement {
            if snapshot.refresh_failed() {
                return Err("A successful refresh requires a new observation.".into());
            }
            fixtures.insert(reference.clone(), Some(snapshot));
        } else {
            let retained = fixtures.get_mut(reference).and_then(Option::as_mut).and_then(|snapshot| snapshot.batch.as_mut()).is_some_and(|batch| {
                let Some(age) = batch.age_hours.checked_add(elapsed_hours) else { return false };
                batch.age_hours = age;
                batch.refresh_failed = true;
                batch.retain_hours.is_some_and(|limit| age < limit)
            });
            if !retained {
                fixtures.insert(reference.clone(), None);
            }
        }
        self.inspection_summary_cache = std::sync::Mutex::new(None);
        Ok(())
    }

    /// Whether to display fixture-aware empty states as well as matching observations.
    pub fn supply_fixtures_enabled(&self) -> bool {
        self.supply_fixtures.is_some()
    }

    /// Never fall back to another revision, a generic part, or a manufacturer name.
    pub fn supply_fixture(&self, orderable: &Reference) -> Option<&Snapshot> {
        self.supply_fixtures.as_ref()?.get(orderable)?.as_ref()
    }

    /// A failed refresh without permission to display a prior observation.
    pub fn supply_refresh_expired(&self, orderable: &Reference) -> bool {
        matches!(self.supply_fixtures.as_ref().and_then(|map| map.get(orderable)), Some(None))
    }
}
