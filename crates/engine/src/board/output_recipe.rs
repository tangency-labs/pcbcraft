//! Authored fabrication selections. A recipe is not an export run or a destination.

use super::{
    assembly::{PlacementColumn, placement_columns_schema, validate_placement_columns},
    assembly_profile::{Adoption, normalize_number},
    origin::Anchor,
};
use crate::{
    CommandError, Project, Session,
    persistence::layout::{RESERVED_PORTABLE_SEGMENTS, portable_segment},
};
use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fmt, marker::PhantomData, sync::Arc};
use uuid::Uuid;

/// Replace one authored recipe or remove it with null.
pub const SET_OUTPUT_RECIPE: &str = "pcb.set_output_recipe";

/// Allocate an identity for a new saved output recipe.
pub fn new_id() -> Result<Uuid, CommandError> {
    crate::fresh_id()
}

/// Convert a human-facing output name to the portable stem used by saved recipes and files.
pub fn file_stem_from_name(name: &str) -> Result<String, String> {
    if !name.bytes().any(|byte| byte.is_ascii_alphanumeric()) {
        return Err("Enter an output name containing a letter A–Z or a digit.".into());
    }
    let stem = crate::persistence::layout::slug(name);
    if !portable_segment(&stem) {
        return Err("Choose another output name. This one is reserved by Windows.".into());
    }
    Ok(stem)
}

/// Suggest a portable output stem from the project title.
pub fn default_file_stem(title: &str) -> String {
    file_stem_from_name(title).unwrap_or_else(|_| "board".into())
}

const MAX_RECIPES: usize = 32;
const MAX_RECIPE_LAYERS: usize = 128;
const MAX_RECIPE_NAME: usize = 80;
const MAX_FILE_STEM: usize = 48;
/// Trimmed, nonempty recipe name without C0/C1 control characters.
pub(crate) const RECIPE_NAME_PATTERN: &str =
    "^[^\\s\\u0000-\\u001f\\u007f-\\u009f](?:[^\\u0000-\\u001f\\u007f-\\u009f]*[^\\s\\u0000-\\u001f\\u007f-\\u009f])?(?![\\s\\S])";
/// Lowercase ASCII file stem with interior hyphens only.
const FILE_STEM_PATTERN: &str = "^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?![\\s\\S])";
/// Lowercase hyphenated layer UUID, the spelling the engine writes. One spelling per layer lets
/// the published `uniqueItems` refuse the same duplicates as the decoded runtime check.
pub(crate) const LAYER_ID_PATTERN: &str = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?![\\s\\S])";

/// The desired output units, not the units of authored board coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum Units {
    Mm,
    In,
}

impl TryFrom<String> for Units {
    type Error = &'static str;

    /// Accept the two published string spellings, not externally tagged objects.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "mm" => Ok(Self::Mm),
            "in" => Ok(Self::In),
            _ => Err("output recipe units must be mm or in"),
        }
    }
}

/// One saved recipe identified independently of its display name and board path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub id: Uuid,
    #[serde(deserialize_with = "keyed")]
    pub content: Content,
}

/// The authored selections shared by the native codec and the edit command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Content {
    pub name: String,
    pub board: Uuid,
    pub units: Units,
    pub file_stem: String,
    pub gerber_layers: Vec<Uuid>,
    pub drill: bool,
    /// Add Gerber X3 assembly layers to the package. They only add files: the recipe still
    /// selects at least one Gerber layer or the drill files.
    #[serde(default, skip_serializing_if = "off")]
    pub assembly_layers: bool,
    /// Repeat the addressed board, not a stored snapshot of its geometry.
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub panel: Option<super::panel::Panel>,
    /// Add the bare-board test netlist to the package. Like the assembly layers it only adds a
    /// file.
    #[serde(default, skip_serializing_if = "off")]
    pub test_netlist: bool,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub origin: Option<Anchor>,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub assembly_profile: Option<Adoption>,
    /// Optional placement CSV column order and custom titles. Omitted when absent so existing
    /// recipes and projects keep their saved bytes.
    #[serde(default, deserialize_with = "present_placement_columns", skip_serializing_if = "Option::is_none")]
    pub placement_columns: Option<Vec<PlacementColumn>>,
}

/// A record that must be a keyed object, never the positional sequence a derived struct also reads.
/// The key stream still reaches Serde's missing, duplicate and unknown field checks.
pub(crate) struct Keyed<T>(pub(crate) T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Keyed<T> {
    /// Refuse arrays and other non-map shapes before decoding the typed record.
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Object<T> {
            type Value = Keyed<T>;

            /// Describe the only allowed shape.
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }

            /// Decode the closed typed value directly from its map.
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Keyed)
            }
        }
        deserializer.deserialize_map(Object(PhantomData))
    }
}

/// Decode one required record from its keyed object form.
pub(crate) fn keyed<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    Keyed::deserialize(deserializer).map(|Keyed(value)| value)
}

/// Decode an optional field that, when present, must be a keyed object; explicit null is refused.
fn present_keyed<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    keyed(deserializer).map(Some)
}

/// Decode an optional placement column list: each item must be a keyed object; explicit null is refused.
fn present_placement_columns<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<PlacementColumn>>, D::Error> {
    Vec::<Keyed<PlacementColumn>>::deserialize(deserializer).map(|columns| Some(columns.into_iter().map(|Keyed(column)| column).collect()))
}

/// Compare effective headers too: explicitly naming a standard title does not change the CSV.
pub(crate) fn is_standard_layout(columns: &[PlacementColumn]) -> bool {
    columns.iter().map(|column| column.field).eq(super::assembly::PlacementField::ALL)
        && columns.iter().all(|column| column.header() == column.field.default_title())
}

/// The native recipe list, when present: an array of keyed recipe objects. Explicit null is refused.
pub(crate) fn stored_recipes<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<Recipe>>, D::Error> {
    Vec::<Keyed<Recipe>>::deserialize(deserializer).map(|recipes| Some(recipes.into_iter().map(|Keyed(recipe)| recipe).collect()))
}

/// Leading or trailing characters rejected by both runtime validation and ECMA-262 `\s`.
pub(crate) fn is_edge_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

/// Leave a switch out of recipes that keep it off, so their saved bytes and the projects that
/// predate the switch do not change.
fn off(value: &bool) -> bool {
    !value
}

impl Content {
    /// Validate authored data without resolving layers or profile revisions at save time.
    /// A later design change may leave a selection unresolved; that is not a save error.
    /// Assembly layers and the test netlist only add files, so they never stand in for a Gerber
    /// layer or drill.
    pub fn validate(&self) -> Result<(), String> {
        if self.board.is_nil()
            || self.name.is_empty()
            || self.name.trim_matches(is_edge_whitespace) != self.name
            || self.name.chars().count() > MAX_RECIPE_NAME
            || self.name.chars().any(char::is_control)
        {
            return Err("An output recipe requires a board UUID and a trimmed, nonempty name of at most 80 characters.".into());
        }
        if self.file_stem.len() > MAX_FILE_STEM || !portable_segment(&self.file_stem) {
            return Err("The output recipe file stem must be a portable name of at most 48 ASCII characters.".into());
        }
        if self.gerber_layers.len() > MAX_RECIPE_LAYERS
            || self.gerber_layers.iter().any(Uuid::is_nil)
            || self.gerber_layers.iter().collect::<BTreeSet<_>>().len() != self.gerber_layers.len()
            || (!self.drill && self.gerber_layers.is_empty())
        {
            return Err("Select distinct non-nil Gerber layer UUIDs (at most 128), drill, or both.".into());
        }
        if let Some(panel) = &self.panel {
            panel.validate()?;
            if self.assembly_layers || self.test_netlist || self.placement_columns.is_some() {
                return Err(
                    "Panel recipes support bare-board layers only. Clear assembly layers, custom placement columns and the test netlist.".into()
                );
            }
        }
        if let Some(anchor) = self.origin {
            anchor.validate()?;
        }
        if self.assembly_profile.as_ref().is_some_and(|address| address.profile.is_nil() || address.revision == 0) {
            return Err("An output recipe assembly profile address requires a non-nil UUID and positive revision.".into());
        }
        if let Some(columns) = &self.placement_columns {
            validate_placement_columns(columns)?;
        }
        Ok(())
    }
}

/// Check the native catalog against its explicitly registered board and recipe identity bounds.
pub(crate) fn validate_recipes(recipes: &[Recipe], board: Option<Uuid>) -> Result<(), String> {
    if recipes.len() > MAX_RECIPES {
        return Err(format!("A project can store at most {MAX_RECIPES} output recipes."));
    }
    let mut ids = BTreeSet::new();
    for recipe in recipes {
        if recipe.id.is_nil() || !ids.insert(recipe.id) || Some(recipe.content.board) != board {
            return Err("Output recipes require distinct non-nil IDs and must target the registered board.".into());
        }
        recipe.content.validate()?;
    }
    Ok(())
}

/// Describe a complete recipe replacement, or null to remove it. The assembly-layer and test
/// netlist switches are optional boolean properties; the published `anyOf` still requires drill
/// or a Gerber layer.
pub(crate) fn schema() -> Value {
    let id = crate::non_nil_uuid_schema();
    let mut layer_id = id.clone();
    layer_id["pattern"] = json!(LAYER_ID_PATTERN);
    let origin = super::origin::schema();
    json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,
        "required":["name","board","units","file_stem","gerber_layers","drill"],
        "anyOf":[{"properties":{"drill":{"const":true}}},{"properties":{"gerber_layers":{"minItems":1}}}],"properties":{
            "name":{"type":"string","minLength":1,"maxLength":MAX_RECIPE_NAME,"pattern":RECIPE_NAME_PATTERN},
            "board":id,
            "units":{"type":"string","enum":["mm","in"]},
            "file_stem":{"type":"string","minLength":1,"maxLength":MAX_FILE_STEM,"pattern":FILE_STEM_PATTERN,"not":{"enum":RESERVED_PORTABLE_SEGMENTS}},
            "gerber_layers":{"type":"array","maxItems":MAX_RECIPE_LAYERS,"uniqueItems":true,"items":layer_id},
            "drill":{"type":"boolean"},
            "assembly_layers":{"type":"boolean"},
            "panel":super::panel::schema(),
            "test_netlist":{"type":"boolean"},
            "origin":{"oneOf":origin["oneOf"].as_array().into_iter().flatten().filter(|item| item["type"] != "null").collect::<Vec<_>>()},
            "assembly_profile":{"type":"object","additionalProperties":false,"required":["profile","revision"],
                "properties":{"profile":id,"revision":{"type":"integer","minimum":1,"maximum":u32::MAX}}},
            "placement_columns":placement_columns_schema()
        }
    }]})
}

/// Decode the same content type used in native documents and apply its intrinsic bounds.
/// Integer-valued JSON numbers in the origin point and profile revision are accepted, as the
/// published integer schema allows them; native documents keep their exact integer syntax.
pub(super) fn parse(value: &Value) -> Result<Option<Content>, String> {
    if !canonical_layer_ids(value) {
        return Err("Gerber layer UUIDs must use the lowercase hyphenated spelling.".into());
    }
    let mut value = value.clone();
    if let Some(object) = value.as_object_mut() {
        if let Some(panel) = object.get_mut("panel").and_then(Value::as_object_mut) {
            for field in panel.values_mut() {
                match field {
                    Value::Array(items) => {
                        for item in items {
                            match item {
                                Value::Array(coords) => coords.iter_mut().for_each(normalize_number),
                                number => normalize_number(number),
                            }
                        }
                    }
                    number => normalize_number(number),
                }
            }
        }
        if let Some(origin) = object.get_mut("origin").and_then(Value::as_object_mut) {
            for axis in ["x_nm", "y_nm"] {
                if let Some(number) = origin.get_mut(axis) {
                    normalize_number(number);
                }
            }
        }
        if let Some(revision) = object.get_mut("assembly_profile").and_then(Value::as_object_mut).and_then(|profile| profile.get_mut("revision")) {
            normalize_number(revision);
        }
    }
    let mut content = serde_json::from_value::<Option<Keyed<Content>>>(value).map_err(|error| error.to_string())?.map(|Keyed(content)| content);
    if let Some(content) = &mut content {
        // Validate an explicit reset before treating it as omitted for panel compatibility.
        if let Some(columns) = content.placement_columns.as_deref().filter(|columns| is_standard_layout(columns)) {
            validate_placement_columns(columns)?;
            content.placement_columns = None;
        }
        content.validate()?;
    }
    Ok(content)
}

/// Whether every string Gerber layer ID is a UUID in its lowercase hyphenated spelling, as the
/// published pattern requires. Other values are left to decoding, which reports their type.
fn canonical_layer_ids(value: &Value) -> bool {
    value.get("gerber_layers").and_then(Value::as_array).is_none_or(|layers| {
        layers.iter().filter_map(Value::as_str).all(|text| Uuid::parse_str(text).is_ok_and(|id| id.hyphenated().to_string() == text))
    })
}

/// Validate the command content without a project; the edit will check board ownership.
pub(crate) fn valid_content(value: &Value) -> bool {
    parse(value).is_ok()
}

impl Project {
    /// Authored recipes in stable ID order; output runs are not part of this collection.
    pub fn output_recipes(&self) -> &[Recipe] {
        &self.output_recipes
    }
}

impl Session {
    /// Edit one recipe at the supplied project revision. Publish no state on refusal or no-op.
    /// The first recipe adopts native folder and occurrence metadata in the same undo step.
    pub(crate) fn set_output_recipe(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let id: Uuid = serde_json::from_value(params["recipe"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        if id.is_nil() {
            return Err(CommandError::InvalidParams("Output recipe ID must be a non-nil UUID.".into()));
        }
        let content = parse(&params["content"]).map_err(CommandError::InvalidParams)?;
        let mut candidate = project.clone();
        let recipes = Arc::make_mut(&mut candidate.output_recipes);
        match (recipes.binary_search_by_key(&id, |recipe| recipe.id), content) {
            (Ok(index), Some(content)) if recipes[index].content == content => return Ok(()),
            (Ok(index), Some(content)) => recipes[index].content = content,
            (Ok(index), None) => {
                recipes.remove(index);
            }
            (Err(index), Some(content)) => recipes.insert(index, Recipe { id, content }),
            (Err(_), None) => return Ok(()),
        }
        validate_recipes(recipes, project.board_target().map(|target| target.board)).map_err(CommandError::InvalidParams)?;
        if !recipes.is_empty() {
            if candidate.layout.is_none() {
                candidate = candidate.with_board_folders(".").map_err(CommandError::InvalidParams)?;
            }
            if !candidate.has_sheet_occurrences() {
                candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
            // Recipes grow the project entry point, which the board-size preflight does not
            // cover. Use the native writer's exact limits so a saved recipe always reopens.
            crate::persistence::encode_documents(Arc::new(candidate.clone())).map_err(CommandError::InvalidParams)?;
        }
        self.change(candidate)
    }
}

#[cfg(test)]
mod tests;
