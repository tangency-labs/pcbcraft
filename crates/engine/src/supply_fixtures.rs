//! Deliberately injected, synthetic supply observations. Not a provider or a saved format.
use crate::{Session, library::parts::Reference};
use serde::Serialize;
use std::collections::BTreeMap;

/// One dated observation bundle for an exact orderable part. Missing observations are unknown.
/// Price and lifecycle are display text; neither is used in a design decision.
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    date: String,
    source: String,
    price: Option<String>,
    stock: Option<u32>,
    lifecycle: Option<String>,
}

impl Snapshot {
    /// Require dated, attributed and bounded display data before a fixture can be installed.
    pub fn new(date: &str, source: &str, price: Option<&str>, stock: Option<u32>, lifecycle: Option<&str>) -> Result<Self, String> {
        if !valid_date(date) {
            return Err("Supply fixtures require a date in YYYY-MM-DD form.".into());
        }
        let text = |value: &str| {
            let value = value.trim();
            if value.is_empty() || value.chars().count() > 120 || value.chars().any(char::is_control) {
                return Err("Supply fixture text must contain 1–120 printable characters.".to_owned());
            }
            Ok(value.to_owned())
        };
        if price.is_none() && stock.is_none() && lifecycle.is_none() {
            return Err("A supply fixture needs at least one observation.".into());
        }
        Ok(Self { date: date.into(), source: text(source)?, price: price.map(text).transpose()?, stock, lifecycle: lifecycle.map(text).transpose()? })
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
        self.supply_fixtures = fixtures;
        Ok(())
    }

    /// Whether to display fixture-aware empty states as well as matching observations.
    pub fn supply_fixtures_enabled(&self) -> bool {
        self.supply_fixtures.is_some()
    }

    /// Never fall back to another revision, a generic part, or a manufacturer name.
    pub fn supply_fixture(&self, orderable: &Reference) -> Option<&Snapshot> {
        self.supply_fixtures.as_ref()?.get(orderable)
    }
}
