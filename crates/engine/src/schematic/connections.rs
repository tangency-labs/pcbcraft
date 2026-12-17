//! Whether one symbol definition can stand in for another without touching a placed part's wiring.
use super::{PinDefinition, SymbolDefinition, SymbolUnit};

impl SymbolDefinition {
    /// Why `next` would change a placed symbol's connections, or `None` when they all stay the same.
    ///
    /// Compares the power behavior, the terminals, the units with the pins each one shows, and every
    /// pin through [`pin_change`]. Order counts for units and terminals: placements store their
    /// unit by index. Names, drawings and other metadata are left to the caller, which decides what
    /// else its edit may change.
    pub(crate) fn connection_change(&self, next: &Self) -> Option<String> {
        if self.behavior != next.behavior {
            return Some("the power behavior changes".into());
        }
        if !self.units.iter().map(SymbolUnit::unit_id).eq(next.units.iter().map(SymbolUnit::unit_id)) {
            return Some("units are added, removed, renamed or reordered".into());
        }
        let terminals = std::iter::once((None, &self.pins, &next.pins));
        let units = self.units.iter().zip(&next.units).map(|(old, new)| (Some(old.unit_id()), &old.pins, &new.pins));
        terminals.chain(units).find_map(|(unit, old, new)| {
            if !old.iter().map(|pin| &pin.number).eq(new.iter().map(|pin| &pin.number)) {
                return Some(match unit {
                    Some(unit) => format!("unit {unit} shows different pins"),
                    None => "pins are added, removed, renumbered or reordered".into(),
                });
            }
            old.iter().zip(new).find_map(|(old, new)| pin_change(old, new).map(|reason| format!("pin {} {reason}", old.number)))
        })
    }
}

/// What changes electrically between two definitions of the same pin, worded to follow "pin 3",
/// or `None` when only its name, appearance or order of alternate functions differs. Alternate
/// functions are selected by name, so their order has no effect. The caller has matched the pin
/// numbers; names within one pin are unique since loading.
fn pin_change(old: &PinDefinition, next: &PinDefinition) -> Option<&'static str> {
    if old.offset != next.offset {
        return Some("moves to another connection point");
    }
    if old.electrical_type != next.electrical_type {
        return Some("changes its electrical type");
    }
    let same_functions =
        old.alternates.len() == next.alternates.len() && old.alternates.iter().all(|function| next.alternate(&function.name) == Some(function));
    (!same_functions).then_some("changes its alternate functions")
}
