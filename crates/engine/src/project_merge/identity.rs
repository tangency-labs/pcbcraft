//! Renumbering of the second copy's new objects.
//!
//! Parts, symbols, wires, labels and footprints are numbered from one counter per project, so two
//! copies always give their new objects the same numbers. Every reference to a moved number
//! changes with it. A number or an ID such as `footprint-12` under a field this module does not
//! know is refused when it could be one of them: a wrong guess would silently join the wrong
//! objects. Library names and pinned definition identities are never object numbers.
use serde_json::{Map, Value, json};

/// Fields that hold an object number, or a list of them.
const OBJECT_FIELDS: &[&str] = &[
    "id",
    "component",
    "symbol",
    "junction",
    "label",
    "net_label",
    "sheet_pin",
    "object",
    "footprint",
    "fp",
    "wire",
    "parent_slot",
    "part_instance",
    "imported_aliases",
    "no_connect_ends",
];
/// Maps with object numbers as their keys.
const OBJECT_MAPS: &[&str] = &["components", "population", "overrides", "substitutions"];
/// Authored text, values and pin or pad names. Nothing in them is an object number.
const TEXT_FIELDS: &[&str] = &[
    "reference",
    "value",
    "name",
    "names",
    "display_name",
    "text",
    "author",
    "content",
    "description",
    "metadata",
    "parameters",
    "fields",
    "pin",
    "terminal",
    "pad",
    "mapping",
    "pad_overrides",
    "unconnected_pads",
    "file_stem",
    "unit",
    // Pinned library identities: a library, a definition name or a `{library, id, revision}`
    // reference such as a part's or manufacturer part's. A definition may be called `symbol-12`.
    "library",
    "definition",
    "manufacturer",
];
/// Counts, revisions, angles and positions in a stored dictionary, such as the group list of a
/// compact part-group membership row.
const PLAIN_FIELDS: &[&str] = &[
    "definition_revision",
    "revision",
    "reference_number",
    "generated_number",
    "numeric_id_high_water",
    "rotation",
    "priority",
    "pin_1_pad",
    "at_nm",
    "groups",
    "removal_limit",
];
/// Endings of measured values.
const UNITS: &[&str] = &["_nm", "_nm2", "_ppm", "_hz", "_um", "_mdeg", "_udeg", "_bytes"];
/// Prefixes of object IDs written as text, such as `footprint-12`.
const PREFIXES: &[&str] =
    &["component", "footprint", "symbol", "wire", "junction", "label", "net-label", "sheet-pin", "bus", "bus-entry", "text", "graphic"];

/// Moves the object numbers above `after`, up to `last`, by `shift`.
pub(super) struct Renumber {
    pub after: u64,
    pub last: u64,
    pub shift: u64,
}

impl Renumber {
    /// Whether the second copy has new numbers that the first copy used too.
    pub fn needed(&self) -> bool {
        self.shift > 0 && self.last > self.after
    }

    fn moves(&self, number: u64) -> bool {
        number > self.after && number <= self.last
    }

    /// Renumber one document in place. Pinned library files hold their own numbering and are
    /// left alone. Fails with the field's path when a number or text ID cannot be told apart.
    pub fn document(&self, path: &str, document: &mut Value) -> Result<(), String> {
        if path.starts_with("library/") {
            return Ok(());
        }
        self.value("", document).map_err(|field| {
            format!("{path}: the merge does not know whether `{field}` names an object, so it cannot give the new objects of theirs free numbers.")
        })
    }

    /// Renumber `value`, stored under `key`; list items are stored under their list's key. Text and
    /// library fields are skipped whole, except a `pin` or `pad` that is an address. A moving
    /// number or text ID changes only under an object field, and a moving number under a field that
    /// is neither an object, plain nor measured one is refused, as is a moving text ID outside an
    /// object field. Map keys move only in [`OBJECT_MAPS`]. An error is the path of an unknown
    /// field.
    fn value(&self, key: &str, value: &mut Value) -> Result<(), String> {
        // The `pin` or `pad` a review comment follows is an object that names its symbol or
        // footprint beside the pin's or pad's own name; elsewhere these fields are plain names.
        let address = matches!(key, "pin" | "pad") && (value.get("symbol").is_some() || value.get("footprint").is_some());
        if TEXT_FIELDS.contains(&key) && !address {
            return Ok(());
        }
        match value {
            Value::Object(fields) if key == "local_nets" => self.fields(fields),
            // Waivers store sorted object names. Only the footprint number moves; pad names
            // and indexed mechanical openings belong to that footprint's definition.
            Value::Object(fields) if key == "waivers" => {
                if let Some(Value::Array(items)) = fields.get_mut("items") {
                    for item in items.iter_mut() {
                        let Some(text) = item.as_str() else { continue };
                        let (object, suffix) = text.split_at(text.find(':').unwrap_or(text.len()));
                        if let Some(moved) = self.token(object) {
                            *item = json!(format!("{moved}{suffix}"));
                        }
                    }
                    items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                }
                Ok(())
            }
            // A `{library, id, revision}` reference pins a library item, whose `id` is a library
            // name even when it reads like `symbol-12`.
            Value::Object(fields) if is_library_reference(fields) => Ok(()),
            // A decoupling tie names its capacitor and the part it serves by number; `part` is
            // something else in other records, and `pins` are the part's own pin names.
            Value::Object(fields) if key == "ties" && fields.contains_key("capacitor") => {
                for name in ["capacitor", "part"] {
                    if let Some(component) = fields.get_mut(name) {
                        self.value("component", component)?;
                    }
                }
                Ok(())
            }
            Value::Object(fields) => {
                if OBJECT_MAPS.contains(&key) {
                    *fields = self.renamed(fields);
                } else if let Some(name) = fields.keys().find(|name| name.parse().is_ok_and(|number| self.moves(number))) {
                    return Err(name.clone());
                }
                self.fields(fields)
            }
            Value::Array(items) => {
                for item in items {
                    // Rows of this table number nets, not objects; only `footprint` is an object.
                    if key == "local_nets" {
                        if let Some(footprint) = item.get_mut("footprint") {
                            self.value("footprint", footprint)?;
                        }
                        continue;
                    }
                    self.value(key, item)?;
                }
                Ok(())
            }
            Value::Number(number) => {
                let Some(number) = number.as_u64().filter(|number| self.moves(*number)) else { return Ok(()) };
                if OBJECT_FIELDS.contains(&key) {
                    *value = json!(number + self.shift);
                } else if !PLAIN_FIELDS.contains(&key) && !UNITS.iter().any(|unit| key.ends_with(unit)) {
                    return Err(key.to_owned());
                }
                Ok(())
            }
            // Only a field that names an object holds an ID as text; elsewhere a moving one is unknown.
            Value::String(text) => match self.token(text) {
                Some(moved) if OBJECT_FIELDS.contains(&key) => {
                    *text = moved;
                    Ok(())
                }
                Some(_) => Err(key.to_owned()),
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }

    fn fields(&self, fields: &mut Map<String, Value>) -> Result<(), String> {
        for (key, value) in fields {
            self.value(key, value).map_err(|inner| if inner == *key { inner } else { format!("{key}.{inner}") })?;
        }
        Ok(())
    }

    /// The same map with object-number keys moved.
    fn renamed(&self, fields: &Map<String, Value>) -> Map<String, Value> {
        let moved = |key: &String| match key.parse::<u64>() {
            Ok(number) if self.moves(number) => (number + self.shift).to_string(),
            _ => self.token(key).unwrap_or_else(|| key.clone()),
        };
        fields.iter().map(|(key, value)| (moved(key), value.clone())).collect()
    }

    /// `footprint-12` with its number moved, or `None` for any other text.
    fn token(&self, text: &str) -> Option<String> {
        let (prefix, number) = text.rsplit_once('-')?;
        let number = number.parse().ok().filter(|number| self.moves(*number) && PREFIXES.contains(&prefix))?;
        Some(format!("{prefix}-{}", number + self.shift))
    }
}

/// Whether `fields` is exactly a pinned library reference `{library, id, revision}`, such as a
/// part's category. Its `id` names a library item, never a project object.
fn is_library_reference(fields: &Map<String, Value>) -> bool {
    fields.len() == 3 && ["library", "id", "revision"].iter().all(|key| fields.contains_key(*key))
}
