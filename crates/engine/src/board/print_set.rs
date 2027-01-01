//! Saved print sets: a named list of pages, each a choice of board layers seen from one side at
//! one scale, with its own title block. A print set is authored project data like an output
//! recipe; [`EXPORT_PRINT_SET`] turns one into a vector PDF without editing the project.

use super::{
    assembly_profile::normalize_number,
    output_recipe::{Keyed, LAYER_ID_PATTERN, RECIPE_NAME_PATTERN, is_edge_whitespace, keyed},
};
use crate::{Command, CommandError, Param, ParamKind, Project, Session};
use base64::Engine as _;
use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// Replace one saved print set or remove it with null.
pub const SET_PRINT_SET: &str = "pcb.set_print_set";
/// Draw one saved print set as a vector PDF, without editing the project.
pub const EXPORT_PRINT_SET: &str = "pcb.export_print_set";

const MAX_PRINT_SETS: usize = 32;
const MAX_PAGES: usize = 32;
const MAX_PAGE_LAYERS: usize = 32;
const MAX_NAME: usize = 80;
const MAX_TITLE: usize = 80;
const MAX_REVISION: usize = 32;
const MAX_NOTES: usize = 240;
/// `fit`, or `drawing:board` with whole numbers from 1 to 999.
const SCALE_PATTERN: &str = "^(?:fit|[1-9][0-9]{0,2}:[1-9][0-9]{0,2})(?![\\s\\S])";

pub(crate) const SET_COMMAND: Command = Command {
    id: SET_PRINT_SET,
    title: "Set Print Set",
    summary: "Save or remove a print set in one undo step. A print set is a named list of pages; each page lists board layers by ID, the side it is seen from (bottom pages are mirrored), its scale and its title block. Layers are resolved when the set is exported, not when it is saved. Does not generate files.",
    params: &[
        Param { required: true, ..crate::EXPECTED_REVISION },
        Param { name: "print_set", required: true, summary: "Stable print set UUID; a new UUID creates a print set", kind: ParamKind::PrintSetId },
        Param { name: "content", required: true, summary: "Complete print set, or null to remove it", kind: ParamKind::PrintSetContent },
    ],
};

pub(crate) const EXPORT_COMMAND: Command = Command {
    id: EXPORT_PRINT_SET,
    title: "Generate Print Set PDF",
    summary: "Export a saved print set as one vector PDF. Pages follow the saved order without editing the project. Each page draws its layers, in the listed order, using the fabrication plots or assembly artwork, with the closed Board Outline added last if omitted, at the page's scale: an explicit drawing:board ratio such as 1:1, or fit to the paper. A bottom page is the view from below, mirrored left to right, and its title block says so. The title block carries the page title, revision and notes, the project and print set names, the page number, the side, the scale and the layer names as searchable text. Presentation is stored per page, so the editor theme, selection and view never change the document, and the same project gives the same bytes. Refused when a page names a layer the board does not have (the refusal names the layer ID), an unsupported layer, a missing title property, a ratio that does not fit the paper, or a board the fabrication writer refuses. Returns the suggested file name, its base64 contents and each page's ID, title, side, mirroring and scale; the caller writes the file.",
    params: &[
        crate::BOARD,
        Param { name: "print_set", required: true, summary: "Saved print set UUID from inspect_project", kind: ParamKind::PrintSetId },
    ],
};

/// The paper a page is printed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum Paper {
    A4,
    A3,
    Letter,
    Tabloid,
}

impl TryFrom<String> for Paper {
    type Error = &'static str;

    /// Accept the published string spellings only.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "a4" => Ok(Self::A4),
            "a3" => Ok(Self::A3),
            "letter" => Ok(Self::Letter),
            "tabloid" => Ok(Self::Tabloid),
            _ => Err("print set paper must be a4, a3, letter or tabloid"),
        }
    }
}

impl Paper {
    /// Landscape width and height in PDF points.
    fn landscape_points(self) -> [f64; 2] {
        match self {
            Self::A4 => [841.89, 595.28],
            Self::A3 => [1190.55, 841.89],
            Self::Letter => [792., 612.],
            Self::Tabloid => [1224., 792.],
        }
    }

    /// Width and height in PDF points as turned.
    pub fn points(self, orientation: Orientation) -> [f64; 2] {
        let [long, short] = self.landscape_points();
        match orientation {
            Orientation::Landscape => [long, short],
            Orientation::Portrait => [short, long],
        }
    }

    /// The name used in refusals.
    pub fn label(self) -> &'static str {
        match self {
            Self::A4 => "A4",
            Self::A3 => "A3",
            Self::Letter => "Letter",
            Self::Tabloid => "Tabloid",
        }
    }
}

/// Which way the paper is turned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum Orientation {
    Landscape,
    Portrait,
}

impl TryFrom<String> for Orientation {
    type Error = &'static str;

    /// Accept the published string spellings only.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "landscape" => Ok(Self::Landscape),
            "portrait" => Ok(Self::Portrait),
            _ => Err("print set orientation must be landscape or portrait"),
        }
    }
}

/// The side a page is seen from. A bottom page is the view from below: mirrored left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum PageSide {
    Top,
    Bottom,
}

impl TryFrom<String> for PageSide {
    type Error = &'static str;

    /// Accept the published string spellings only.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "top" => Ok(Self::Top),
            "bottom" => Ok(Self::Bottom),
            _ => Err("print set page side must be top or bottom"),
        }
    }
}

/// How large the board is drawn: fitted to the paper, or an explicit ratio of drawing length to
/// board length, so `1:1` is actual size and `2:1` twice it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Scale {
    Fit,
    Ratio { drawing: u16, board: u16 },
}

impl TryFrom<String> for Scale {
    type Error = &'static str;

    /// Accept `fit` or `drawing:board` with whole numbers from 1 to 999, without leading zeros.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        const REFUSAL: &str = "print set page scale must be fit or a ratio such as 1:1 or 1:2 with whole numbers from 1 to 999";
        if value == "fit" {
            return Ok(Self::Fit);
        }
        let number = |text: &str| -> Option<u16> {
            if text.is_empty() || text.len() > 3 || text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            text.parse().ok()
        };
        let (drawing, board) = value.split_once(':').ok_or(REFUSAL)?;
        Ok(Self::Ratio { drawing: number(drawing).ok_or(REFUSAL)?, board: number(board).ok_or(REFUSAL)? })
    }
}

impl From<Scale> for String {
    /// The published spelling.
    fn from(scale: Scale) -> Self {
        match scale {
            Scale::Fit => "fit".into(),
            Scale::Ratio { drawing, board } => format!("{drawing}:{board}"),
        }
    }
}

/// A literal never undergoes substitution. A property reads the current project snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Field {
    Literal(String),
    Binding { property: String },
}

impl<'de> Deserialize<'de> for Field {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Binding {
            property: String,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Literal(String),
            Property(Keyed<Binding>),
        }
        Ok(match Input::deserialize(deserializer)? {
            Input::Literal(text) => Self::Literal(text),
            Input::Property(Keyed(binding)) => Self::Binding { property: binding.property },
        })
    }
}

impl Field {
    fn valid(&self, max: usize) -> bool {
        match self {
            Self::Literal(text) => line(text, max),
            Self::Binding { property } => line(property, MAX_NAME),
        }
    }

    /// Literals were validated on input. Check the current property value against the same
    /// destination limit at export, independently of the length of its name.
    fn resolve(&self, project: &Project, page: usize, max: usize) -> Result<String, CommandError> {
        match self {
            Self::Literal(text) => Ok(text.clone()),
            Self::Binding { property } => {
                let value = project.parameter_value(crate::parameters::Scope::Project, None, property);
                value.filter(|value| line(value, max)).ok_or_else(|| {
                    CommandError::Unavailable(format!(
                        "Print set page {page}: project property {property} must supply a trimmed, nonempty line of at most {max} characters."
                    ))
                })
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitleBlock {
    pub title: Field,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_field")]
    pub revision: Option<Field>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_field")]
    pub notes: Option<Field>,
}

/// Title block text ready for layout, with no property lookups left to the renderer.
pub(super) struct ResolvedTitleBlock {
    pub(super) title: String,
    pub(super) revision: Option<String>,
    pub(super) notes: Option<String>,
}

impl TitleBlock {
    /// Resolve against one project snapshot, refusing missing or invalid values before layout.
    pub(super) fn resolve(&self, project: &Project, page: usize) -> Result<ResolvedTitleBlock, CommandError> {
        Ok(ResolvedTitleBlock {
            title: self.title.resolve(project, page, MAX_TITLE)?,
            revision: self.revision.as_ref().map(|field| field.resolve(project, page, MAX_REVISION)).transpose()?,
            notes: self.notes.as_ref().map(|field| field.resolve(project, page, MAX_NOTES)).transpose()?,
        })
    }
}

fn present_field<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<Option<Field>, D::Error> {
    Field::deserialize(deserializer).map(Some)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum Mode {
    Monochrome,
    Colour,
}

impl TryFrom<String> for Mode {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "monochrome" => Ok(Self::Monochrome),
            "colour" => Ok(Self::Colour),
            _ => Err("print set mode must be monochrome or colour"),
        }
    }
}

/// Drawing annotation weight is a paper dimension, never a change to copper width.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    pub mode: Mode,
    pub line_weight_nm: u32,
}

/// One page of a set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageSpec {
    pub id: Uuid,
    pub board: Uuid,
    pub paper: Paper,
    pub orientation: Orientation,
    pub mirrored: bool,
    #[serde(deserialize_with = "keyed")]
    pub presentation: Presentation,
    /// Board layer IDs, drawn in this order; later layers are drawn over earlier ones.
    pub layers: Vec<Uuid>,
    pub side: PageSide,
    pub scale: Scale,
    #[serde(deserialize_with = "keyed")]
    pub title_block: TitleBlock,
}

/// The authored content shared by the native codec and the edit command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Content {
    pub name: String,
    #[serde(deserialize_with = "keyed_pages")]
    pub pages: Vec<PageSpec>,
}

/// Pages as an array of keyed objects.
fn keyed_pages<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<Vec<PageSpec>, D::Error> {
    Vec::<Keyed<PageSpec>>::deserialize(deserializer).map(|pages| pages.into_iter().map(|Keyed(page)| page).collect())
}

/// One saved print set identified independently of its display name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrintSet {
    pub id: Uuid,
    #[serde(deserialize_with = "keyed")]
    pub content: Content,
}

/// The native print set list, when present: an array of keyed objects. Explicit null is refused.
pub(crate) fn stored_print_sets<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<PrintSet>>, D::Error> {
    Vec::<Keyed<PrintSet>>::deserialize(deserializer).map(|sets| Some(sets.into_iter().map(|Keyed(set)| set).collect()))
}

/// A trimmed line of at most `max` characters without control characters.
fn line(text: &str, max: usize) -> bool {
    !text.is_empty() && text.trim_matches(is_edge_whitespace) == text && text.chars().count() <= max && !text.chars().any(char::is_control)
}

impl Content {
    /// Validate authored data without resolving layers: a later design change may leave a layer
    /// unresolved, and export refuses it then, naming it.
    pub fn validate(&self) -> Result<(), String> {
        if !line(&self.name, MAX_NAME) {
            return Err("A print set requires a trimmed, nonempty name of at most 80 characters.".into());
        }
        if self.pages.is_empty() || self.pages.len() > MAX_PAGES {
            return Err(format!("A print set has from 1 to {MAX_PAGES} pages."));
        }
        let mut ids = BTreeSet::new();
        for (index, page) in self.pages.iter().enumerate() {
            let number = index + 1;
            if page.id.is_nil() || !ids.insert(page.id) {
                return Err(format!("Print set page {number} has a nil or duplicate page ID {}.", page.id));
            }
            if page.board.is_nil() {
                return Err(format!("Print set page {number} has a nil board ID."));
            }
            if page.mirrored != (page.side == PageSide::Bottom) {
                return Err(format!("Print set page {number}: only bottom views must be mirrored."));
            }
            if !(100_000..=1_000_000).contains(&page.presentation.line_weight_nm) {
                return Err(format!("Print set page {number}: line weight must be 0.1 to 1 mm."));
            }
            if page.layers.is_empty()
                || page.layers.len() > MAX_PAGE_LAYERS
                || page.layers.iter().any(Uuid::is_nil)
                || page.layers.iter().collect::<BTreeSet<_>>().len() != page.layers.len()
            {
                return Err(format!("Print set page {number} must list from 1 to {MAX_PAGE_LAYERS} distinct non-nil layer UUIDs."));
            }
            if let Scale::Ratio { drawing, board } = page.scale
                && !((1..=999).contains(&drawing) && (1..=999).contains(&board))
            {
                return Err(format!("Print set page {number} scale must use whole numbers from 1 to 999."));
            }
            let block = &page.title_block;
            if !block.title.valid(MAX_TITLE) {
                return Err(format!("Print set page {number} needs a trimmed, nonempty title of at most {MAX_TITLE} characters."));
            }
            if block.revision.as_ref().is_some_and(|revision| !revision.valid(MAX_REVISION)) {
                return Err(format!("Print set page {number} revision must be a trimmed, nonempty line of at most {MAX_REVISION} characters."));
            }
            if block.notes.as_ref().is_some_and(|notes| !notes.valid(MAX_NOTES)) {
                return Err(format!("Print set page {number} notes must be a trimmed, nonempty line of at most {MAX_NOTES} characters."));
            }
        }
        Ok(())
    }
}

/// Check the native catalog against its registered board and identity bounds.
pub(crate) fn validate_print_sets(sets: &[PrintSet], board: Option<Uuid>) -> Result<(), String> {
    if sets.len() > MAX_PRINT_SETS {
        return Err(format!("A project can store at most {MAX_PRINT_SETS} print sets."));
    }
    let mut ids = BTreeSet::new();
    for set in sets {
        if set.id.is_nil() || !ids.insert(set.id) {
            return Err("Print sets require distinct non-nil IDs and must target the registered board.".into());
        }
        set.content.validate()?;
        for (index, page) in set.content.pages.iter().enumerate() {
            if Some(page.board) != board {
                return Err(format!("Print set page {} names {}, not the registered board.", index + 1, page.board));
            }
        }
    }
    Ok(())
}

/// Describe a complete print set replacement, or null to remove it.
pub(crate) fn schema() -> Value {
    let id = crate::non_nil_uuid_schema();
    let mut layer_id = id.clone();
    layer_id["pattern"] = json!(LAYER_ID_PATTERN);
    let text = |max: usize| json!({"type":"string","minLength":1,"maxLength":max,"pattern":RECIPE_NAME_PATTERN});
    let field = |max| json!({"oneOf":[text(max),{"type":"object","additionalProperties":false,"required":["property"],"properties":{"property":text(MAX_NAME)}}]});
    json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,
        "required":["name","pages"],"properties":{
            "name":text(MAX_NAME),
            "pages":{"type":"array","minItems":1,"maxItems":MAX_PAGES,"items":{"type":"object","additionalProperties":false,
                "required":["id","board","paper","orientation","mirrored","presentation","layers","side","scale","title_block"],"properties":{
                    "id":id,
            "board":id,
            "paper":{"type":"string","enum":["a4","a3","letter","tabloid"]},
            "orientation":{"type":"string","enum":["landscape","portrait"]},
                    "mirrored":{"type":"boolean"},
                    "presentation":{"type":"object","additionalProperties":false,"required":["mode","line_weight_nm"],"properties":{
                        "mode":{"type":"string","enum":["monochrome","colour"]},
                        "line_weight_nm":{"type":"integer","minimum":100000,"maximum":1000000}
                    }},
                    "layers":{"type":"array","minItems":1,"maxItems":MAX_PAGE_LAYERS,"uniqueItems":true,"items":layer_id},
                    "side":{"type":"string","enum":["top","bottom"]},
                    "scale":{"type":"string","pattern":SCALE_PATTERN},
                    "title_block":{"type":"object","additionalProperties":false,"required":["title"],"properties":{
                        "title":field(MAX_TITLE),
                        "revision":field(MAX_REVISION),
                        "notes":field(MAX_NOTES)
                    }}
                }}}
        }
    }]})
}

/// Decode the same content type used in native documents and apply its intrinsic bounds.
/// Integer-valued JSON numbers in `presentation.line_weight_nm` are accepted, as the published
/// integer schema allows them; native documents keep their exact integer syntax.
pub(super) fn parse(value: &Value) -> Result<Option<Content>, String> {
    if !canonical_layer_ids(value) {
        return Err("Print set layer UUIDs must use the lowercase hyphenated spelling.".into());
    }
    let mut value = value.clone();
    if let Some(pages) = value.as_object_mut().and_then(|object| object.get_mut("pages")).and_then(Value::as_array_mut) {
        if pages.len() > MAX_PAGES {
            return Err(format!("A print set has from 1 to {MAX_PAGES} pages."));
        }
        for page in pages.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(weight) = page.get_mut("presentation").and_then(Value::as_object_mut).and_then(|p| p.get_mut("line_weight_nm")) {
                normalize_number(weight);
            }
        }
    }
    let content = serde_json::from_value::<Option<Keyed<Content>>>(value).map_err(|error| error.to_string())?.map(|Keyed(content)| content);
    if let Some(content) = &content {
        content.validate()?;
    }
    Ok(content)
}

/// Whether every string layer ID of every page is a UUID in its lowercase hyphenated spelling,
/// as the published pattern requires. Other values are left to decoding.
fn canonical_layer_ids(value: &Value) -> bool {
    let pages = value.get("pages").and_then(Value::as_array).into_iter().flatten();
    pages
        .filter_map(|page| page.get("layers").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .all(|text| Uuid::parse_str(text).is_ok_and(|id| id.hyphenated().to_string() == text))
}

/// Validate the command content without a project; the edit will check board ownership.
pub(crate) fn valid_content(value: &Value) -> bool {
    parse(value).is_ok()
}

/// One generated print set document.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintedSet {
    /// Suggested file name: `<project>-<print set>.pdf`.
    pub name: String,
    /// The pages drawn, in order.
    pub pages: Vec<PrintedPage>,
    /// The PDF document.
    pub bytes: Vec<u8>,
}

/// What one page shows.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PrintedPage {
    pub id: Uuid,
    pub title: String,
    pub side: PageSide,
    /// Whether the page is mirrored left to right, as a bottom page is.
    pub mirrored: bool,
    /// The authored scale.
    pub scale: Scale,
    /// Drawing millimetres per board millimetre, rounded to six decimals; 1 at actual size.
    pub paper_per_board: f64,
}

impl Project {
    /// Saved print sets in stable ID order.
    pub fn print_sets(&self) -> &[PrintSet] {
        &self.print_sets
    }
}

impl Session {
    /// Edit one print set at the supplied project revision. Publish no state on refusal or no-op.
    /// The first print set adopts native folder and occurrence metadata in the same undo step.
    pub(crate) fn set_print_set(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let id: Uuid = serde_json::from_value(params["print_set"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        if id.is_nil() {
            return Err(CommandError::InvalidParams("Print set ID must be a non-nil UUID.".into()));
        }
        let content = parse(&params["content"]).map_err(CommandError::InvalidParams)?;
        let mut candidate = project.clone();
        let sets = Arc::make_mut(&mut candidate.print_sets);
        match (sets.binary_search_by_key(&id, |set| set.id), content) {
            (Ok(index), Some(content)) if sets[index].content == content => return Ok(()),
            (Ok(index), Some(content)) => sets[index].content = content,
            (Ok(index), None) => {
                sets.remove(index);
            }
            (Err(index), Some(content)) => sets.insert(index, PrintSet { id, content }),
            (Err(_), None) => return Ok(()),
        }
        validate_print_sets(sets, project.board_target().map(|target| target.board)).map_err(CommandError::InvalidParams)?;
        if !sets.is_empty() {
            if candidate.layout.is_none() {
                candidate = candidate.with_board_folders(".").map_err(CommandError::InvalidParams)?;
            }
            if !candidate.has_sheet_occurrences() {
                candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
            // Print sets grow the project entry point; use the native writer's exact limits so a
            // saved set always reopens.
            crate::persistence::encode_documents(Arc::new(candidate.clone())).map_err(CommandError::InvalidParams)?;
        }
        self.change(candidate)
    }

    /// Draw the saved print set `params.print_set` of the addressed board (`params.board`, or the
    /// only board) as [`EXPORT_PRINT_SET`] does and return the document itself, for a host that
    /// writes the file. In a read-only session a copper zone fill that has not been calculated is
    /// poured in memory first, as `pcb.export_fabrication` does; nothing is edited.
    pub fn print_set_document(&self, params: &Value) -> Result<PrintedSet, CommandError> {
        let project = self.open_project()?;
        let board = match params.get("board").filter(|board| !board.is_null()) {
            None => None,
            Some(board) => Some(board.as_str().ok_or_else(|| CommandError::InvalidParams("board must be a board UUID string".into()))?),
        };
        let target = project.resolve_board(board)?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let id: Uuid = serde_json::from_value(params["print_set"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let set = project
            .print_sets()
            .iter()
            .find(|set| set.id == id)
            .ok_or_else(|| CommandError::NotFound(format!("The board has no print set {id}.")))?;
        self.pour_missing_print_fill(view, set)?;
        view.print_set(set)
    }

    /// Answer [`EXPORT_PRINT_SET`] with the PDF of [`Self::print_set_document`] as base64 and
    /// what each page shows. Edits nothing.
    pub(crate) fn print_set_report(&self, params: &Value) -> Result<Value, CommandError> {
        let printed = self.print_set_document(params)?;
        let contents = base64::engine::general_purpose::STANDARD.encode(&printed.bytes);
        Ok(json!({"revision": self.revision, "file": {"name": printed.name, "encoding": "base64", "contents": contents}, "pages": printed.pages}))
    }
}

#[cfg(test)]
mod tests;
