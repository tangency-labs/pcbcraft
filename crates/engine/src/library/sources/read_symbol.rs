//! Read-only, size-bounded projection of one symbol definition for automation clients.
//!
//! The reply reuses the native saved-symbol serialization for drawings, defaults and
//! attribution, and replaces each unit's saved pin rows with a flat pin projection that names
//! the terminal's number, name, electrical type, position, orientation and length. Positions
//! are integer nanometres in definition axes (positive Y down) from the symbol's center, the
//! same units as native symbol files and project inspection.
use super::{Key, Kind};
use crate::{
    CommandError, Session,
    schematic::{PinDefinition, SymbolDefinition, SymbolPlacement},
};
use serde_json::{Value, json};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// Largest serialized `library.read_symbol` reply, in UTF-8 bytes. It stays well below the
/// 16 MiB live reply limit; native symbol files are themselves limited to 1 MiB.
pub const MAX_REPLY_BYTES: usize = 4 << 20;

/// The library address parameters, all required together when `symbol` is absent.
const LIBRARY_ADDRESS: [&str; 3] = ["library", "definition", "definition_revision"];

/// Which of the two address forms the parameters of `library.read_symbol` use.
enum Address<'a> {
    /// A placed symbol ID.
    Placed(&'a str),
    /// One loaded catalog record.
    Library,
}

/// Decide between the two address forms, refusing neither, both and a partial library address.
fn address(params: &Value) -> Result<Address<'_>, CommandError> {
    let library_fields = LIBRARY_ADDRESS.iter().filter(|name| params.get(**name).is_some_and(|value| !value.is_null())).count();
    match (params.get("symbol").and_then(Value::as_str), library_fields) {
        (Some(symbol), 0) => Ok(Address::Placed(symbol)),
        (None, 3) => Ok(Address::Library),
        (Some(_), _) => {
            Err(CommandError::InvalidParams("Give either `symbol` or `library`, `definition` and `definition_revision`, not both.".into()))
        }
        (None, _) => Err(CommandError::InvalidParams("Give `symbol`, or all of `library`, `definition` and `definition_revision`.".into())),
    }
}

impl Session {
    /// Return one symbol definition without changing the project, history or catalog.
    ///
    /// Callers give either `symbol`, a placed symbol ID anywhere in the open project, which
    /// reads the definition pinned in the project (including imported definitions absent from
    /// every library), or all of `library`, `definition` and `definition_revision`, which reads
    /// one exact loaded catalog record.
    ///
    /// # Errors
    /// `InvalidParams` when both or neither address forms are given, or the library address is
    /// partial or malformed. `Unavailable` when a placed symbol is requested without an open
    /// project, or the catalog record conflicts between sources. `NotFound` for an unknown
    /// placed symbol or an unavailable catalog record. `CapExceeded` when the reply would exceed
    /// [`MAX_REPLY_BYTES`].
    pub(crate) fn read_symbol(&self, params: &Value) -> Result<Value, CommandError> {
        let reply = match address(params)? {
            Address::Placed(symbol) => self.read_placed_symbol(symbol)?,
            Address::Library => self.read_library_symbol(params)?,
        };
        let size = serde_json::to_vec(&reply).map_err(|error| CommandError::InvalidParams(error.to_string()))?.len();
        if size > MAX_REPLY_BYTES {
            return Err(CommandError::CapExceeded(format!(
                "The symbol definition reply is {size} bytes, over the {} MiB limit.",
                MAX_REPLY_BYTES >> 20
            )));
        }
        Ok(reply)
    }

    /// The definition that `library.read_symbol` describes for the same address parameters, and
    /// the unit that a placed symbol shows. `params` holds only address parameters and is checked
    /// like the command's. Nothing changes.
    ///
    /// # Errors
    /// The address errors of `library.read_symbol`: `InvalidParams`, `Unavailable` or `NotFound`.
    pub fn addressed_symbol(&self, params: &Value) -> Result<(Arc<SymbolDefinition>, Option<String>), CommandError> {
        let command = crate::command(super::READ_SYMBOL).ok_or_else(|| CommandError::Unknown(super::READ_SYMBOL.to_owned()))?;
        crate::check_params(command, params)?;
        match address(params)? {
            Address::Placed(symbol) => {
                self.placed_symbol(symbol).map(|placement| (placement.definition.clone(), Some(placement.unit_id().to_owned())))
            }
            Address::Library => self.library_symbol(params).map(|(definition, _)| (definition, None)),
        }
    }

    /// Find one placed unit on any sheet of the open project. Symbol IDs are unique across sheets,
    /// so no sheet parameter is needed.
    fn placed_symbol(&self, id: &str) -> Result<&SymbolPlacement, CommandError> {
        let project = self.project().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let unknown = || CommandError::NotFound(format!("No placed symbol {id} in the open project."));
        let ordinal = crate::schematic::parse_symbol_id(id).ok_or_else(unknown)?;
        project.all_symbols().find(|placement| placement.ordinal == ordinal).ok_or_else(unknown)
    }

    /// Read the definition pinned by one placed unit.
    fn read_placed_symbol(&self, id: &str) -> Result<Value, CommandError> {
        let placement = self.placed_symbol(id)?;
        Ok(json!({
            "revision": self.revision(),
            "source": "project",
            "instance": {
                "symbol": placement.id(),
                "part_instance": placement.component_id(),
                "unit": placement.unit_id(),
                "field_layout": &placement.field_layout,
            },
            "definition": describe(&placement.definition)?,
        }))
    }

    /// Find one exact, unambiguous loaded catalog revision and its license. Conflicting copies are
    /// refused rather than resolved to either source.
    fn library_symbol(&self, params: &Value) -> Result<(Arc<SymbolDefinition>, String), CommandError> {
        let revision = params["definition_revision"]
            .as_u64()
            .and_then(|revision| u32::try_from(revision).ok())
            .filter(|revision| *revision > 0)
            .ok_or_else(|| CommandError::InvalidParams("Definition references require a positive revision.".into()))?;
        let key = Key {
            library: params["library"].as_str().unwrap_or_default().into(),
            kind: Kind::Symbol,
            id: params["definition"].as_str().unwrap_or_default().into(),
            revision,
        };
        super::super::check_id(&key.library).and_then(|()| super::super::check_id(&key.id)).map_err(CommandError::InvalidParams)?;
        let catalog = self.libraries();
        if catalog.conflicting(&key) {
            return Err(CommandError::Unavailable(format!("Symbol {}/{} r{} has conflicting loaded copies.", key.library, key.id, key.revision)));
        }
        let item = catalog.item(&key).map_err(CommandError::NotFound)?;
        let definition = item.symbol().ok_or_else(|| CommandError::NotFound(format!("{}/{} is not a symbol.", key.library, key.id)))?;
        Ok((definition, item.license.clone()))
    }

    /// Read one exact loaded catalog revision.
    fn read_library_symbol(&self, params: &Value) -> Result<Value, CommandError> {
        let (definition, license) = self.library_symbol(params)?;
        Ok(json!({
            "revision": self.revision(),
            "source": "library",
            "license": license,
            "definition": describe(&definition)?,
        }))
    }
}

/// Project a definition through its native saved form. Each unit keeps its native `id` and
/// `drawing`; its `pins` become flat rows from [`pin_row`], and the redundant terminal table is
/// dropped because every row repeats its terminal's name, type and alternates.
fn describe(definition: &SymbolDefinition) -> Result<Value, CommandError> {
    let mut native = serde_json::to_value(crate::library::saved_copy(definition)).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    if let Some(object) = native.as_object_mut() {
        object.remove("terminals");
    }
    if let Some(units) = native["units"].as_array_mut() {
        for (saved, unit) in units.iter_mut().zip(definition.units()) {
            let rows = unit
                .pins()
                .iter()
                .map(|pin| pin_row(pin, definition.pins().iter().find(|terminal| terminal.number == pin.number).unwrap_or(pin)))
                .collect();
            saved["pins"] = Value::Array(rows);
        }
    }
    Ok(native)
}

/// One drawn pin with its terminal's logical data. `orientation` and `length_nm` are null for
/// legacy pins without a native appearance, whose leads are ordinary drawing strokes.
fn pin_row(pin: &PinDefinition, terminal: &PinDefinition) -> Value {
    let appearance = pin.appearance.as_ref();
    json!({
        "number": pin.number,
        "name": terminal.name,
        "electrical_type": terminal.electrical_type.as_str(),
        "x_nm": pin.offset.x_nm,
        "y_nm": pin.offset.y_nm,
        "orientation": appearance.map(|appearance| appearance.orientation),
        "length_nm": appearance.map(|appearance| appearance.length_nm),
        "appearance": appearance,
        "alternates": terminal.alternates,
    })
}
