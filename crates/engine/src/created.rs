//! The identity of the object that a creating schematic command made, as its reply reports it.

use serde_json::{Value, json};
use uuid::Uuid;

/// The object that `schematic.create_sheet`, `schematic.add_hierarchical_label`,
/// `schematic.place_text` or `schematic.place_symbol` created. Its handler returns it once the
/// edit has committed, and the `execute` replies name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Created {
    /// A new child sheet, and the object number of the sheet symbol that places it on its parent.
    Sheet { sheet: Uuid, sheet_symbol: u64 },
    /// The object number of a new hierarchical label.
    Label(u64),
    /// The object number of a new text note.
    Text(u64),
    /// The ordinal of a newly placed symbol.
    Symbol(u64),
}

impl Created {
    /// Add the reply fields naming this object to `reply`, in the ID forms that inspection and
    /// the editing commands use: `sheet_id` (a UUID) and `sheet_symbol_id` for a sheet, and
    /// `label_id`, `text_id` or `symbol_id` otherwise. A reply that is not a JSON object is left
    /// unchanged.
    pub(crate) fn attach(self, reply: &mut Value) {
        let Some(fields) = reply.as_object_mut() else { return };
        match self {
            Created::Sheet { sheet, sheet_symbol } => {
                fields.insert("sheet_id".into(), json!(sheet));
                fields.insert("sheet_symbol_id".into(), json!(format!("sheet-symbol-{sheet_symbol}")));
            }
            Created::Label(id) => {
                fields.insert("label_id".into(), json!(format!("label-{id}")));
            }
            Created::Text(id) => {
                fields.insert("text_id".into(), json!(format!("text-{id}")));
            }
            Created::Symbol(ordinal) => {
                fields.insert("symbol_id".into(), json!(crate::schematic::symbol_id(ordinal)));
            }
        }
    }
}
