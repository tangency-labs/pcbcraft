//! Review comments on the design: notes, replies and an open or resolved state, each pinned to
//! an object or a spot on a sheet or board. They are authored project data with their own
//! documents, so writing one changes no sheet or board file and no fabrication output.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    Command, CommandError, Param, ParamKind, Project, Session, WireEndpoint,
    board::{Pad, arc::geometry::ArcGeometry},
    nets::NetAddress,
    schematic::Point,
    schematic::{Terminal, parse_symbol_id},
};

/// Pin a new comment to an object or a spot.
pub const ADD: &str = "comment.add";
/// Answer a comment.
pub const REPLY: &str = "comment.reply";
/// Resolve or reopen a comment.
pub const SET_RESOLVED: &str = "comment.set_resolved";
/// Remove a comment with its replies.
pub const DELETE: &str = "comment.delete";
/// Read the comments with where their objects are now.
pub const LIST: &str = "comment.list";

/// Comments one project can hold.
pub const MAX_COMMENTS: usize = 1000;
/// Replies one comment can hold.
pub const MAX_REPLIES: usize = 100;
/// Characters in one comment or reply.
pub const MAX_TEXT: usize = 4000;
/// Characters in an author's name.
pub const MAX_AUTHOR: usize = 100;
/// Encoded size of all comment documents together.
const MAX_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const FORMAT: &str = "pcbcraft-comment/1";

const COMMENT: Param = Param { name: "comment", required: true, summary: "Comment ID from comment.list", kind: ParamKind::CommentId };
const TEXT: Param = Param { name: "text", required: true, summary: "What to say, at most 4000 characters", kind: ParamKind::CommentText };
const AUTHOR: Param = Param { name: "author", required: true, summary: "Name shown with it, at most 100 characters", kind: ParamKind::CommentAuthor };

pub(crate) const COMMANDS: [Command; 5] = [
    Command {
        id: ADD,
        title: "Add Review Comment",
        summary: "Pin a review comment to an object or a spot on a sheet or the board. Returns its ID. Undoable.",
        params: &[
            TEXT,
            AUTHOR,
            Param {
                name: "sheet",
                required: false,
                summary: "Sheet the comment is on; may be left out when the project has one sheet",
                kind: ParamKind::SheetId,
            },
            Param { name: "board", required: false, summary: "Board the comment is on, instead of a sheet", kind: ParamKind::BoardId },
            Param {
                name: "object",
                required: false,
                summary: "Object the comment follows. Sheets have symbols, pins and nets; boards have footprints, pads, tracks, arcs, vias, zones and nets. A net is named by its persistent UUID; a board-local net without one takes a comment on its copper or a spot instead",
                kind: ParamKind::CommentObject,
            },
            Param {
                name: "at",
                required: false,
                summary: "Spot in sheet or board coordinates; needed for a net or without an object",
                kind: ParamKind::Point,
            },
            crate::EXPECTED_REVISION,
        ],
    },
    Command {
        id: REPLY,
        title: "Reply to Review Comment",
        summary: "Add a reply to a review comment. Its open or resolved state stays. Undoable.",
        params: &[COMMENT, TEXT, AUTHOR, crate::EXPECTED_REVISION],
    },
    Command {
        id: SET_RESOLVED,
        title: "Resolve Review Comment",
        summary: "Mark a review comment resolved, or open again. Undoable.",
        params: &[
            COMMENT,
            Param { name: "resolved", required: true, summary: "true for resolved, false for open", kind: ParamKind::Flag },
            crate::EXPECTED_REVISION,
        ],
    },
    Command {
        id: DELETE,
        title: "Delete Review Comment",
        summary: "Delete a review comment and its replies. Undoable.",
        params: &[COMMENT, crate::EXPECTED_REVISION],
    },
    Command {
        id: LIST,
        title: "List Review Comments",
        summary: "List review comments, oldest first (in ID order within the same second), with their replies and where each object is now or that it no longer exists.",
        params: &[Param {
            name: "resolved",
            required: false,
            summary: "Only resolved comments when true, only open ones when false; all by default",
            kind: ParamKind::Flag,
        }],
    },
];

/// Whether [`Session::comment_command`] runs this command.
pub(crate) fn is_command(id: &str) -> bool {
    COMMANDS.iter().any(|command| command.id == id)
}

/// The drawing a comment is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Sheet(Uuid),
    Board(Uuid),
}

/// The object a comment follows, named as in commands and inspection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Object {
    Symbol(String),
    Pin(PinAddress),
    Net(Uuid),
    Footprint(String),
    Pad(PadAddress),
    Track(Uuid),
    Arc(Uuid),
    Via(Uuid),
    Zone(Uuid),
}

/// One pin of a placed symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinAddress {
    pub symbol: String,
    pub terminal: String,
}

impl PinAddress {
    /// The pin as commands address it, or `None` for a malformed ID.
    fn terminal(&self) -> Option<Terminal> {
        Terminal::parse(&json!(self))
    }
}

/// Move the comments on pins that package completion renumbered: each comment on a terminal in
/// `terminals` follows it to the terminal it became. The saved position stays, and other
/// comments are untouched; `comments` is cloned only when one of them moves.
pub(crate) fn follow_terminals(comments: &mut Arc<Comments>, terminals: &BTreeMap<Terminal, Terminal>) {
    let moved = |comment: &Comment| match &comment.anchor.object {
        Some(Object::Pin(pin)) => pin.terminal().and_then(|from| terminals.get(&from)).copied(),
        _ => None,
    };
    let moves: Vec<(Uuid, Terminal)> = comments.values().filter_map(|comment| Some((comment.id, moved(comment)?))).collect();
    if moves.is_empty() {
        return;
    }
    let comments = Arc::make_mut(comments);
    for (id, to) in moves {
        let Ok(pin) = serde_json::from_value::<PinAddress>(to.inspect()) else { continue };
        if let Some(comment) = comments.get_mut(&id) {
            Arc::make_mut(comment).anchor.object = Some(Object::Pin(pin));
        }
    }
}

/// One pad of a placed footprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PadAddress {
    pub footprint: String,
    pub pad: String,
}

/// Where a comment belongs. `at` is where it was written: it marks a spot, a net, or an object
/// that no longer exists. A live object is shown where it is now, so moving it edits no comment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub place: Place,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub object: Option<Object>,
    pub at: Point,
}

/// Something one person wrote, with the UTC time it was added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub id: Uuid,
    pub author: String,
    pub created: String,
    pub text: String,
}

/// One comment and its replies, stored as one document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub id: Uuid,
    pub anchor: Anchor,
    pub resolved: bool,
    pub author: String,
    pub created: String,
    pub text: String,
    /// In the order they were added.
    pub replies: Vec<Reply>,
}

/// The stored form of [`Comment`], in the field order of the file.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: String,
    id: Uuid,
    author: String,
    created: String,
    text: String,
    resolved: bool,
    anchor: Anchor,
    replies: Vec<Reply>,
}

/// What a comment points at in the current design.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Location {
    /// The sheet or board the object is on, or where the comment was written.
    pub place: Place,
    /// Current position of the object, or where the comment was written.
    pub at: Point,
    /// Whether the sheet or board, and the object if there is one, still exist.
    pub exists: bool,
}

/// A project's comments by ID.
pub type Comments = BTreeMap<Uuid, Arc<Comment>>;

impl Comment {
    /// Read one comment document and check its contents and bounds.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
        crate::persistence::reject_duplicate_json_keys(text)?;
        let stored: Stored = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if stored.format != FORMAT {
            return Err(format!("expected format {FORMAT}"));
        }
        let comment = Self {
            id: stored.id,
            anchor: stored.anchor,
            resolved: stored.resolved,
            author: stored.author,
            created: stored.created,
            text: stored.text,
            replies: stored.replies,
        };
        comment.validate()?;
        Ok(comment)
    }

    /// Write the document with a fixed field order, so a save without changes keeps its bytes.
    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        let mut bytes = serde_json::to_vec_pretty(&Stored {
            format: FORMAT.into(),
            id: self.id,
            author: self.author.clone(),
            created: self.created.clone(),
            text: self.text.clone(),
            resolved: self.resolved,
            anchor: self.anchor.clone(),
            replies: self.replies.clone(),
        })
        .map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Refuse contents the commands would not write. The anchor's object need not exist.
    fn validate(&self) -> Result<(), String> {
        let written = std::iter::once((self.id, &self.author, &self.created, &self.text))
            .chain(self.replies.iter().map(|reply| (reply.id, &reply.author, &reply.created, &reply.text)));
        let mut ids = BTreeSet::new();
        for (id, author, created, text) in written {
            if id.is_nil() || !ids.insert(id) {
                return Err("comment and reply IDs must be distinct and not nil".into());
            }
            check_author(author)?;
            check_text(text)?;
            if !is_utc_time(created) {
                return Err("created must be a UTC time such as 2026-01-31T12:00:00Z".into());
            }
        }
        if self.replies.len() > MAX_REPLIES {
            return Err(format!("a comment holds at most {MAX_REPLIES} replies"));
        }
        self.anchor.validate()
    }
}

impl Anchor {
    /// Check IDs, coordinates and that the object's kind belongs on this kind of drawing.
    fn validate(&self) -> Result<(), String> {
        let (Place::Sheet(place) | Place::Board(place)) = self.place;
        if place.is_nil() {
            return Err("a comment needs the ID of its sheet or board".into());
        }
        if !crate::wire::valid_point(&self.at) {
            return Err("a comment must be inside the drawing area".into());
        }
        let on_sheet = matches!(self.place, Place::Sheet(_));
        let (valid, fits) = match &self.object {
            None => (true, true),
            Some(Object::Symbol(id)) => (parse_symbol_id(id).is_some(), on_sheet),
            Some(Object::Pin(pin)) => (pin.terminal().is_some(), on_sheet),
            Some(Object::Net(id)) => (!id.is_nil(), true),
            Some(Object::Footprint(id)) => (Pad::parse(id, "1").is_some(), !on_sheet),
            Some(Object::Pad(pad)) => (Pad::parse(&pad.footprint, &pad.pad).is_some(), !on_sheet),
            Some(Object::Track(id) | Object::Arc(id) | Object::Via(id) | Object::Zone(id)) => (!id.is_nil(), !on_sheet),
        };
        if !valid {
            return Err("a comment's object has an invalid ID".into());
        }
        if !fits {
            return Err(if on_sheet { "that object is not on a sheet" } else { "that object is not on a board" }.into());
        }
        Ok(())
    }
}

impl Object {
    /// The placed symbol this object is or belongs to.
    fn symbol(&self) -> Option<u64> {
        match self {
            Self::Symbol(id) => parse_symbol_id(id),
            Self::Pin(pin) => parse_symbol_id(&pin.symbol),
            _ => None,
        }
    }

    /// The command schema: one object kind with its ID.
    pub(crate) fn schema() -> Value {
        let text = || json!({"type":"string","minLength":1,"maxLength":64});
        let single = |name: &str, value: Value| json!({"type":"object","properties":{name:value},"required":[name],"additionalProperties":false});
        let pair = |first: &str, second: &str| json!({"type":"object","properties":{first:text(),second:text()},"required":[first,second],"additionalProperties":false});
        let uuid = || json!({"type":"string","format":"uuid"});
        json!({"oneOf":[
            single("symbol", text()),
            single("pin", pair("symbol", "terminal")),
            single("net", uuid()),
            single("footprint", text()),
            single("pad", pair("footprint", "pad")),
            single("track", uuid()),
            single("arc", uuid()),
            single("via", uuid()),
            single("zone", uuid()),
        ]})
    }
}

/// The part of `comment.add`'s schema that refuses `sheet` and `board` together, as the handler
/// does. Either alone, or neither for a one-sheet project, is accepted.
pub(crate) fn add_place_exclusion() -> Value {
    json!({"required": ["sheet", "board"]})
}

/// The condition under which `comment.add` needs `at`: no `object`, or a net, whose position the
/// handler cannot infer. Other objects take their own position when `at` is left out.
pub(crate) fn add_needs_at() -> Value {
    json!({"not": {"required": ["object"], "properties": {"object": {"not": {"required": ["net"]}}}}})
}

/// Text must say something and stay within the limit. Line breaks and tabs are kept.
pub(crate) fn check_text(text: &str) -> Result<(), &'static str> {
    if text.trim().is_empty() || text.chars().count() > MAX_TEXT || text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t')) {
        return Err("must be 1 to 4000 characters of text");
    }
    Ok(())
}

/// An author's name is one line without surrounding spaces: control characters and the Unicode
/// line and paragraph separators (U+2028, U+2029) are refused, spaces inside are kept. Commands
/// and saved documents use the same rule.
pub(crate) fn check_author(author: &str) -> Result<(), &'static str> {
    let breaks_line = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if author.is_empty() || author.trim() != author || author.chars().count() > MAX_AUTHOR || author.chars().any(breaks_line) {
        return Err("must be a name of 1 to 100 characters on one line, without spaces around it");
    }
    Ok(())
}

/// Whether the text is a date and time of the calendar in the form `YYYY-MM-DDThh:mm:ssZ`. It
/// orders and labels comments only.
fn is_utc_time(text: &str) -> bool {
    let pattern = b"0000-00-00T00:00:00Z";
    let shaped = text.len() == pattern.len()
        && text.bytes().zip(pattern).all(|(byte, &expected)| if expected == b'0' { byte.is_ascii_digit() } else { byte == expected });
    let number = |range: std::ops::Range<usize>| text.get(range).and_then(|digits| digits.parse::<u32>().ok()).unwrap_or(u32::MAX);
    let year = number(0..4);
    let days = match number(5..7) {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        _ => 0,
    };
    shaped && (1..=days).contains(&number(8..10)) && number(11..13) < 24 && number(14..16) < 60 && number(17..19) < 60
}

/// Each comment's document, ready to store.
///
/// # Errors
/// When there are more than [`MAX_COMMENTS`], or together they exceed [`MAX_BYTES`]. A resolved
/// comment counts with the size it has when open, so it can always be opened again.
pub(crate) fn encoded(comments: &Comments) -> Result<Vec<(Uuid, Vec<u8>)>, String> {
    if comments.len() > MAX_COMMENTS {
        return Err(format!("A project holds at most {MAX_COMMENTS} review comments."));
    }
    let documents = comments.values().map(|comment| Ok((comment.id, comment.encode()?))).collect::<Result<Vec<_>, String>>()?;
    // `false` is one byte longer than `true`.
    let reopening = comments.values().filter(|comment| comment.resolved).count();
    if documents.iter().map(|(_, bytes)| bytes.len()).sum::<usize>() + reopening > MAX_BYTES {
        return Err("The project's review comments exceed 4 MiB.".into());
    }
    Ok(documents)
}

/// Check the number and encoded size of a project's comments, as [`encoded`] does.
pub(crate) fn check_totals(comments: &Comments) -> Result<(), String> {
    encoded(comments).map(drop)
}

/// Finds what comments point at in one snapshot. It reads the project's nets at most once, and only
/// when a comment is on a net.
pub struct Locator<'a> {
    project: &'a Project,
    nets: std::cell::OnceCell<NetPlaces>,
}

/// Where the nets with a stored identity are.
#[derive(Default)]
struct NetPlaces {
    /// Sheet and net, for every net that has a pin, label or sheet pin there.
    on_sheets: BTreeSet<(Uuid, Uuid)>,
    on_board: BTreeSet<Uuid>,
}

impl NetPlaces {
    /// Read every net once. Empty when the project's net identities cannot be resolved.
    fn new(project: &Project) -> Self {
        let Ok(ids) = project.persistent_net_ids() else { return Self::default() };
        let graph = project.borrowed_electrical_connectivity();
        let members: BTreeMap<_, _> = ids
            .iter()
            .enumerate()
            .filter_map(|(row, id)| Some((row, (*id)?)))
            .flat_map(|(row, id)| graph.endpoints(row).map(move |end| (end, id)))
            .collect();
        let mut places = Self::default();
        for sheet in project.sheets().filter_map(|sheet| project.for_sheet(sheet.target)) {
            let pins = sheet.symbols().iter().flat_map(|symbol| symbol.terminals()).map(WireEndpoint::Terminal);
            let labels = sheet.net_labels.iter().map(|label| WireEndpoint::NetLabel(label.id));
            let ends = pins.chain(labels).chain(sheet.hierarchy_endpoints().map(|(end, _)| end));
            places.on_sheets.extend(ends.filter_map(|end| Some((sheet.sheet_target().sheet, *members.get(&end)?))));
        }
        if let Some(board) = project.board_target().and_then(|target| project.board_view(target)) {
            let present = board.schematic_nets_present();
            places.on_board = ids.iter().zip(present).filter_map(|(id, present)| id.filter(|_| present)).collect();
            let vias = project.board.vias.iter().filter_map(|via| via.net_assignment);
            let zones = project.board.zones.iter().map(|zone| NetAddress { project: project.id, scope: project.net_scope(), net: zone.net });
            places.on_board.extend(vias.chain(zones).filter(|address| project.via_net_state(*address) == "active").map(|address| address.net));
        }
        places
    }
}

impl<'a> Locator<'a> {
    /// Prepare to look up comments in `project`. Nothing is read yet.
    pub fn new(project: &'a Project) -> Self {
        Self { project, nets: std::cell::OnceCell::new() }
    }

    /// Where the nets are, read on first use.
    fn nets(&self) -> &NetPlaces {
        self.nets.get_or_init(|| NetPlaces::new(self.project))
    }

    /// Where a comment points now. Objects move and disappear without changing their comments. A
    /// symbol is found on whichever sheet holds it, since splitting a sheet moves symbols. A net
    /// has no position of its own, and must be on the sheet or board of the comment. For an object
    /// that is gone, the place and the point are those where the comment was written.
    pub fn locate(&self, anchor: &Anchor) -> Location {
        let project = self.project;
        let mut place = anchor.place;
        let (exists, at) = match (anchor.place, &anchor.object) {
            (Place::Sheet(sheet), Some(Object::Net(id))) => (self.nets().on_sheets.contains(&(sheet, *id)), None),
            (Place::Sheet(written), object) => {
                let sheet = object.as_ref().and_then(Object::symbol).and_then(|symbol| project.sheet_with_symbol(symbol)).unwrap_or(written);
                place = Place::Sheet(sheet);
                let sheet = project.for_sheet(crate::SheetTarget { project: project.id, sheet });
                sheet.map_or((false, None), |sheet| sheet.locate_on_sheet(anchor))
            }
            (Place::Board(id), object) => match (project.board_target().filter(|target| target.board == id), object) {
                (None, _) => (false, None),
                (Some(_), Some(Object::Net(net))) => (self.nets().on_board.contains(net), None),
                (Some(_), _) => project.locate_on_board(anchor),
            },
        };
        if !exists {
            place = anchor.place;
        }
        Location { place, at: at.unwrap_or(anchor.at), exists }
    }
}

impl Project {
    /// The project's review comments by ID.
    pub fn review_comments(&self) -> &Comments {
        &self.review_comments
    }

    /// Where one comment points now. Use a [`Locator`] for several.
    pub fn locate_comment(&self, anchor: &Anchor) -> Location {
        Locator::new(self).locate(anchor)
    }

    /// The sheet a placed symbol is on.
    fn sheet_with_symbol(&self, symbol: u64) -> Option<Uuid> {
        self.sheets.iter().find(|sheet| sheet.symbols.iter().any(|placed| placed.ordinal == symbol)).map(|sheet| sheet.sheet_id)
    }

    /// Find the anchor's object on this snapshot's addressed sheet. Nets are the [`Locator`]'s.
    fn locate_on_sheet(&self, anchor: &Anchor) -> (bool, Option<Point>) {
        let at = match &anchor.object {
            None => return (true, None),
            Some(Object::Symbol(id)) => {
                parse_symbol_id(id).and_then(|id| self.symbols().iter().find(|symbol| symbol.ordinal == id)).map(|s| s.position)
            }
            Some(Object::Pin(pin)) => pin.terminal().and_then(|pin| self.terminal_position(pin)),
            Some(_) => None,
        };
        (at.is_some(), at)
    }

    /// Find the anchor's object on the board. Nets are the [`Locator`]'s.
    fn locate_on_board(&self, anchor: &Anchor) -> (bool, Option<Point>) {
        let Some(board) = self.board_target().and_then(|target| self.board_view(target)) else { return (false, None) };
        let middle = |a: Point, b: Point| Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: a.y_nm.midpoint(b.y_nm) };
        let at = match &anchor.object {
            None => return (true, None),
            Some(Object::Footprint(id)) => board.footprint_position(id),
            Some(Object::Pad(pad)) => Pad::parse(&pad.footprint, &pad.pad).and_then(|pad| self.pad_position(pad)),
            Some(Object::Track(id)) => board.tracks().iter().find(|track| track.id == *id).map(|track| middle(track.start, track.end)),
            Some(Object::Arc(id)) => {
                board.arc_tracks().iter().find(|arc| arc.id == *id).and_then(|arc| Some(ArcGeometry::from_track(arc).ok()?.midpoint()))
            }
            Some(Object::Via(id)) => board.vias().iter().find(|via| via.id == *id).map(|via| via.at),
            // A zone is marked on its outline, which is always part of it; its middle may not be.
            Some(Object::Zone(id)) => board.zones().iter().find(|zone| zone.id == *id).and_then(|zone| zone.points.first().copied()),
            Some(_) => None,
        };
        (at.is_some(), at)
    }

    /// The identity a comment stores for the net that `endpoint` is on. `None` when the endpoint is
    /// on no net, or on one without a stored identity.
    pub fn net_identity_at(&self, endpoint: WireEndpoint) -> Option<Uuid> {
        let row = self.borrowed_electrical_connectivity().net_index_for_endpoint(endpoint)?;
        self.persistent_net_ids().ok()?.get(row).copied().flatten()
    }

    /// The names of the nets that have a stored identity.
    pub fn net_identity_names(&self) -> BTreeMap<Uuid, String> {
        let graph = self.borrowed_electrical_connectivity();
        let ids = self.persistent_net_ids().unwrap_or_default();
        ids.into_iter().enumerate().filter_map(|(row, id)| Some((id?, graph.net_name(row)))).collect()
    }

    /// Whether the net with this stored identity has a pin, label or sheet pin on `sheet`. A net can
    /// be on several sheets.
    pub fn net_is_on_sheet(&self, id: Uuid, sheet: Uuid) -> bool {
        Locator::new(self).nets().on_sheets.contains(&(sheet, id))
    }

    /// Whether the net with this stored identity is on the board: an accepted pad has it, or a via
    /// or zone is assigned to it.
    pub fn net_is_on_board(&self, id: Uuid) -> bool {
        Locator::new(self).nets().on_board.contains(&id)
    }

    /// One comment as commands report it.
    fn inspect_comment(&self, comment: &Comment, locator: &Locator<'_>) -> Value {
        let location = locator.locate(&comment.anchor);
        let mut value = json!({
            "id":comment.id,"author":comment.author,"created":comment.created,"text":comment.text,"resolved":comment.resolved,
            "place":location.place,"at":location.at,"exists":location.exists,"replies":comment.replies,
        });
        if let Some(object) = &comment.anchor.object {
            value["object"] = json!(object);
        }
        value
    }
}

impl Session {
    /// Run one comment command. Edits go through the ordinary undo history and revision checks;
    /// a refused edit changes nothing.
    pub(crate) fn comment_command(&mut self, id: &str, params: &Value) -> Result<Value, CommandError> {
        let command = COMMANDS.iter().find(|command| command.id == id).ok_or_else(|| CommandError::Unknown(id.into()))?;
        crate::check_params(command, params)?;
        if id == LIST {
            return self.list_comments(params);
        }
        self.check_revision(params)?;
        let project = self.open_project()?;
        let mut comments = project.review_comments.as_ref().clone();
        let comment = match id {
            ADD => {
                let comment = new_comment(project, params)?;
                let id = comment.id;
                comments.insert(id, Arc::new(comment));
                id
            }
            _ => {
                let id = addressed(params)?;
                let comment = comments.get_mut(&id).ok_or_else(|| CommandError::NotFound("unknown comment ID".into()))?;
                match id_action(command.id, params)? {
                    Action::Delete => {
                        comments.remove(&id);
                    }
                    Action::Resolve(resolved) if comment.resolved == resolved => {
                        return Ok(json!({"comment":id,"revision":self.revision()}));
                    }
                    Action::Resolve(resolved) => Arc::make_mut(comment).resolved = resolved,
                    Action::Reply(reply) => {
                        if comment.replies.len() >= MAX_REPLIES {
                            return Err(CommandError::Unavailable(format!("a comment holds at most {MAX_REPLIES} replies")));
                        }
                        Arc::make_mut(comment).replies.push(reply);
                    }
                }
                id
            }
        };
        check_totals(&comments).map_err(CommandError::Unavailable)?;
        let mut next = project.clone();
        next.review_comments = Arc::new(comments);
        next.owns_comments = true;
        let next = Arc::new(next);
        if id != DELETE {
            // The whole project must stay within what the native writer can save.
            crate::persistence::encode_documents(next.clone()).map_err(CommandError::Unavailable)?;
        }
        self.publish_prepared_change(Arc::unwrap_or_clone(next), 0);
        Ok(json!({"comment":comment,"revision":self.revision()}))
    }

    /// List the comments that match the filter, oldest first. Comments written in the same second
    /// follow in ID order, so the order stays the same after the project is reopened.
    fn list_comments(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let wanted = params["resolved"].as_bool();
        let locator = Locator::new(project);
        let mut comments: Vec<_> =
            project.review_comments.values().filter(|comment| wanted.is_none_or(|resolved| comment.resolved == resolved)).collect();
        comments.sort_by(|a, b| (&a.created, a.id).cmp(&(&b.created, b.id)));
        let comments: Vec<_> = comments.into_iter().map(|comment| project.inspect_comment(comment, &locator)).collect();
        Ok(json!({"comments":comments,"revision":self.revision()}))
    }
}

/// A change to one existing comment.
enum Action {
    Delete,
    Resolve(bool),
    Reply(Reply),
}

/// Read the change a checked command asks for.
fn id_action(id: &str, params: &Value) -> Result<Action, CommandError> {
    Ok(match id {
        DELETE => Action::Delete,
        SET_RESOLVED => Action::Resolve(params["resolved"] == true),
        _ => {
            let (id, author, created, text) = written(params)?;
            Action::Reply(Reply { id, author, created, text })
        }
    })
}

/// The comment ID of a checked command.
fn addressed(params: &Value) -> Result<Uuid, CommandError> {
    params["comment"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| CommandError::InvalidParams("`comment` must be a comment ID".into()))
}

/// A new ID and the current time with the author and text of a checked command.
fn written(params: &Value) -> Result<(Uuid, String, String, String), CommandError> {
    let text = |name: &str| params[name].as_str().map(str::to_owned).ok_or_else(|| CommandError::InvalidParams(format!("`{name}` is required")));
    let created = crate::board::fabrication::utc_now().ok_or_else(|| CommandError::Unavailable("the system clock has no valid time".into()))?;
    Ok((crate::fresh_id()?, text("author")?, created, text("text")?))
}

/// Build a comment on an existing object or spot. Without `at`, it takes the object's position,
/// which must be inside the drawing area too.
fn new_comment(project: &Project, params: &Value) -> Result<Comment, CommandError> {
    let invalid = CommandError::InvalidParams;
    if params.get("sheet").is_some() && params.get("board").is_some() {
        return Err(invalid("give `sheet` or `board`, not both".into()));
    }
    let place = match params["board"].as_str() {
        Some(board) => Place::Board(project.resolve_board(Some(board))?.board),
        None => Place::Sheet(project.resolve_sheet(params["sheet"].as_str())?.sheet),
    };
    let object: Option<Object> = match params.get("object") {
        Some(object) => Some(serde_json::from_value(object.clone()).map_err(|error| invalid(format!("`object`: {error}")))?),
        None => None,
    };
    let at: Option<Point> = match params.get("at") {
        Some(at) => Some(serde_json::from_value(at.clone()).map_err(|error| invalid(format!("`at`: {error}")))?),
        None => None,
    };
    if at.is_none() && matches!(object, None | Some(Object::Net(_))) {
        return Err(invalid("`at` is required for a spot or a net".into()));
    }
    let mut anchor = Anchor { place, object, at: at.unwrap_or(Point { x_nm: 0, y_nm: 0 }) };
    anchor.validate().map_err(invalid)?;
    let location = project.locate_comment(&anchor);
    if !location.exists || location.place != anchor.place {
        return Err(CommandError::NotFound("the comment's object is not on that sheet or board".into()));
    }
    if at.is_none() {
        anchor.at = location.at;
        anchor.validate().map_err(CommandError::Unavailable)?;
    }
    let (id, author, created, text) = written(params)?;
    Ok(Comment { id, anchor, resolved: false, author, created, text, replies: Vec::new() })
}

#[cfg(test)]
mod tests;
