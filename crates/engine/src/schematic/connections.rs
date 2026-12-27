//! Whether one symbol definition can stand in for another without touching a placed part's wiring.
use super::{PinDefinition, SymbolDefinition, SymbolUnit};

/// The units and terminals a later definition adds after every existing one, in their order.
/// Both are empty when the definitions have the same units and terminals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Appended {
    /// Unit IDs listed after the existing units. Nothing places them: they start unplaced.
    pub units: Vec<String>,
    /// Terminal IDs listed after the existing terminals. Only appended units show them.
    pub terminals: Vec<String>,
}

impl Appended {
    /// True when neither units nor terminals are appended.
    pub(crate) fn is_empty(&self) -> bool {
        self.units.is_empty() && self.terminals.is_empty()
    }
}

impl SymbolDefinition {
    /// Why `next` would change a placed symbol's connections, or which units and terminals it
    /// only appends; [`Appended`] is empty when they all stay the same.
    ///
    /// Compares the power behavior, the terminals, the units with the pins each one shows, and every
    /// pin through [`pin_change`]. Order counts for units and terminals: placements store their
    /// unit by index. The existing units and terminals must therefore come first, by position and
    /// unchanged; `next` may list more after them. An appended terminal must be shown only by
    /// appended units, so every existing unit keeps exactly its pins. Without an appended unit, a
    /// new terminal is refused as before. Names, drawings and other metadata are left to the caller,
    /// which decides what else its edit may change.
    pub(crate) fn connection_change(&self, next: &Self) -> Result<Appended, String> {
        if self.behavior != next.behavior {
            return Err("the power behavior changes".into());
        }
        let Some((units, added_units)) = next.units.split_at_checked(self.units.len()) else {
            return Err("units are added, removed, renamed or reordered".into());
        };
        if !self.units.iter().map(SymbolUnit::unit_id).eq(units.iter().map(SymbolUnit::unit_id)) {
            return Err("units are added, removed, renamed or reordered".into());
        }
        let terminals_changed = || "pins are added, removed, renumbered or reordered".to_owned();
        let (pins, added_pins) = next.pins.split_at_checked(self.pins.len()).ok_or_else(terminals_changed)?;
        // Every terminal is shown by some unit, so one that no appended unit can show would
        // have to join an existing unit: keep the earlier result for that.
        if added_units.is_empty() && !added_pins.is_empty() {
            return Err(terminals_changed());
        }
        let terminals = std::iter::once((None, &self.pins[..], pins));
        let units = self.units.iter().zip(units).map(|(old, new)| (Some(old.unit_id()), &old.pins[..], &new.pins[..]));
        let change = terminals.chain(units).find_map(|(unit, old, new)| {
            if !old.iter().map(|pin| &pin.number).eq(new.iter().map(|pin| &pin.number)) {
                return Some(match unit {
                    Some(unit) => format!("unit {unit} shows different pins"),
                    None => terminals_changed(),
                });
            }
            old.iter().zip(new).find_map(|(old, new)| pin_change(old, new).map(|reason| format!("pin {} {reason}", old.number)))
        });
        match change {
            Some(reason) => Err(reason),
            None => Ok(Appended {
                units: added_units.iter().map(|unit| unit.unit_id().to_owned()).collect(),
                terminals: added_pins.iter().map(|pin| pin.number.clone()).collect(),
            }),
        }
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

#[cfg(test)]
mod tests {
    use super::Appended;
    use crate::schematic::SymbolDefinition;
    use serde_json::{Value, json};
    use std::sync::Arc;

    /// A two-terminal symbol with one unit, `main`, in the multi-unit format.
    fn base() -> Value {
        json!({
            "library": "demo",
            "format": "pcbcraft-symbol/4",
            "id": "divider",
            "revision": 1,
            "name": "Divider",
            "reference_prefix": "U",
            "default_value": "1k",
            "terminals": [{"id":"1","electrical_type":"passive"},{"id":"2","electrical_type":"passive"}],
            "units": [{"id":"main","drawing":[],"pins":[{"terminal":"1","at_nm":[-5_080_000,0]},{"terminal":"2","at_nm":[5_080_000,0]}]}]
        })
    }

    /// Read `value` as a project's saved copy of a library symbol.
    fn read(value: &Value) -> Arc<SymbolDefinition> {
        crate::library::read_saved_copy(value.clone()).unwrap()
    }

    /// Append unit `id` showing `terminal`, which joins the terminal table when it is new.
    fn append_unit(symbol: &mut Value, id: &str, terminal: &str) {
        symbol["units"].as_array_mut().unwrap().push(json!({"id":id,"drawing":[],"pins":[{"terminal":terminal,"at_nm":[0,5_080_000]}]}));
        let terminals = symbol["terminals"].as_array_mut().unwrap();
        if !terminals.iter().any(|known| known["id"] == terminal) {
            terminals.push(json!({"id":terminal,"electrical_type":"passive"}));
        }
    }

    /// Compare [`base`] with a later revision of it that `edit` changes.
    fn change(edit: impl FnOnce(&mut Value)) -> Result<Appended, String> {
        let mut later = base();
        later["revision"] = json!(2);
        edit(&mut later);
        read(&base()).connection_change(&read(&later))
    }

    /// The expected result for these appended unit and terminal IDs.
    fn appended(units: &[&str], terminals: &[&str]) -> Appended {
        Appended { units: units.iter().map(|unit| (*unit).to_owned()).collect(), terminals: terminals.iter().map(|id| (*id).to_owned()).collect() }
    }

    /// A revision that changes only metadata appends nothing.
    #[test]
    fn identical_connections_append_nothing() {
        assert_eq!(change(|later| later["name"] = json!("Renamed")), Ok(Appended::default()));
    }

    /// An appended unit may show existing terminals, new ones, or both; new ones are listed once.
    #[test]
    fn appended_units_and_their_new_terminals_are_listed_in_order() {
        assert_eq!(change(|later| append_unit(later, "unit-b", "2")), Ok(appended(&["unit-b"], &[])));
        assert_eq!(change(|later| append_unit(later, "unit-b", "3")), Ok(appended(&["unit-b"], &["3"])));
        let two = change(|later| {
            append_unit(later, "unit-b", "3");
            append_unit(later, "unit-c", "4");
            later["units"][2]["pins"].as_array_mut().unwrap().push(json!({"terminal":"1","at_nm":[0,-5_080_000]}));
        });
        assert_eq!(two, Ok(appended(&["unit-b", "unit-c"], &["3", "4"])));
    }

    /// Appending a unit never excuses a change to the existing units, terminals or pins.
    #[test]
    fn appended_units_still_check_the_existing_ones() {
        type Edit = fn(&mut Value);
        let cases: [(&str, Edit); 5] = [
            ("units are added, removed, renamed or reordered", |later| {
                append_unit(later, "unit-b", "2");
                later["units"].as_array_mut().unwrap().swap(0, 1);
            }),
            ("units are added, removed, renamed or reordered", |later| {
                append_unit(later, "unit-b", "2");
                later["units"][0]["id"] = json!("first");
            }),
            ("unit main shows different pins", |later| {
                append_unit(later, "unit-b", "3");
                later["units"][0]["pins"].as_array_mut().unwrap().push(json!({"terminal":"3","at_nm":[0,5_080_000]}));
            }),
            ("pins are added, removed, renumbered or reordered", |later| {
                append_unit(later, "unit-b", "3");
                later["terminals"].as_array_mut().unwrap().swap(1, 2);
            }),
            ("pin 2 moves to another connection point", |later| {
                append_unit(later, "unit-b", "3");
                later["units"][0]["pins"][1]["at_nm"] = json!([5_080_000, 1_270_000]);
            }),
        ];
        for (reason, edit) in cases {
            assert_eq!(change(edit), Err(reason.to_owned()), "{reason}");
        }
    }

    /// Without an appended unit, an added or removed terminal is refused with the earlier reason.
    #[test]
    fn a_new_terminal_without_an_appended_unit_keeps_the_earlier_reason() {
        let joined = change(|later| {
            later["terminals"].as_array_mut().unwrap().push(json!({"id":"3","electrical_type":"passive"}));
            later["units"][0]["pins"].as_array_mut().unwrap().push(json!({"terminal":"3","at_nm":[0,5_080_000]}));
        });
        assert_eq!(joined, Err("pins are added, removed, renumbered or reordered".to_owned()));
        let removed = change(|later| {
            later["units"].as_array_mut().unwrap().clear();
            append_unit(later, "main", "1");
            later["terminals"].as_array_mut().unwrap().truncate(1);
        });
        assert_eq!(removed, Err("pins are added, removed, renumbered or reordered".to_owned()));
    }

    /// Dropping a unit is never an append.
    #[test]
    fn fewer_units_are_refused() {
        let mut two = base();
        append_unit(&mut two, "unit-b", "2");
        let fewer = read(&two).connection_change(&read(&base()));
        assert_eq!(fewer, Err("units are added, removed, renamed or reordered".to_owned()));
    }
}
