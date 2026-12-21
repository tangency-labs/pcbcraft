//! The Comments card and the comment markers on sheets and boards. The engine's `comment.*`
//! commands own the comments; this keeps only what one window shows, so nothing here is saved.

use egui::{Rect, Ui};
use pcbcraft_chrome::{controls, library_sources, menu::MenuItem, properties, shell, units::Unit, workspace};
use pcbcraft_engine::{
    Project, Session,
    board::{
        correspondence::Source,
        view::{BoardTarget, BoardView},
    },
    review_comments::{self, MAX_AUTHOR, MAX_TEXT, Object, PadAddress, PinAddress, Place, Reply},
    schematic::{Point, WireEndpoint},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Dialog, PcbApp, ViewId, editor_view::DocumentTarget, editor_view::EditorView, net_highlight::Probe};

/// Which comments the list and the canvas show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    Open,
    Resolved,
    All,
}

impl Filter {
    /// Whether a comment in this state is listed: `Open` takes unresolved comments, `Resolved` takes
    /// resolved ones, and `All` takes both.
    fn shows(self, resolved: bool) -> bool {
        match self {
            Self::Open => !resolved,
            Self::Resolved => resolved,
            Self::All => true,
        }
    }
}

/// One comment with the names and the place it has in the current design.
#[derive(Debug)]
struct Row {
    id: Uuid,
    place: Place,
    at: Point,
    /// What the comment is on, such as `C3`, or that it no longer exists.
    subject: String,
    /// The sheet or board it is on.
    drawing: String,
    resolved: bool,
    author: String,
    created: String,
    text: String,
    replies: Vec<Reply>,
}

/// A comment being written. It attaches to the selected object, or else to the last clicked spot.
#[derive(Debug, Default)]
struct Draft {
    text: String,
    spot: Option<(Place, Point)>,
}

/// What the new comment would be pinned to.
#[derive(Clone, Debug)]
struct Subject {
    place: Place,
    object: Option<Object>,
    /// Given for a spot or a net. An object's own position is used otherwise.
    at: Option<Point>,
    label: String,
}

#[derive(Debug)]
enum Action {
    /// Show the comment's place and its thread.
    Show(Uuid),
    Add(Value),
    Reply(Uuid, Value),
    Run(&'static str, Value),
}

/// The card's state in one window.
#[derive(Debug)]
pub(super) struct Comments {
    pub(super) open: bool,
    pub(super) rect: Rect,
    pub(super) collapsed: bool,
    filter: Filter,
    markers: bool,
    selected: Option<Uuid>,
    /// Scroll the chosen thread into view once, after it was chosen.
    reveal: bool,
    draft: Option<Draft>,
    /// The draft waits while a thread is read; **Continue comment…** shows it again.
    draft_waits: bool,
    reply: String,
    /// The project opening and revision `rows` was read from.
    source: Option<(Uuid, u64, u64)>,
    rows: Vec<Row>,
    subject: Option<Subject>,
    /// The last highlighted net looked up for a new comment, so frames without an edit reuse it.
    net: Option<FoundNet>,
    action: Option<Action>,
}

/// The stored identity of a highlighted net, and what it was looked up for.
#[derive(Debug)]
struct FoundNet {
    source: (Uuid, u64, u64),
    end: WireEndpoint,
    place: Place,
    /// `None` when the net has no stored identity or is not on the sheet shown.
    id: Option<Uuid>,
}

impl Default for Comments {
    /// Closed, with open comments marked on the canvas.
    fn default() -> Self {
        Self {
            open: false,
            rect: Rect::NOTHING,
            collapsed: false,
            filter: Filter::default(),
            markers: true,
            selected: None,
            reveal: false,
            draft: None,
            draft_waits: false,
            reply: String::new(),
            source: None,
            rows: Vec::new(),
            subject: None,
            net: None,
            action: None,
        }
    }
}

/// The name of an object, or `None` when it no longer exists. `net_name` gives the name of a net by its
/// identity, and is asked only for a net.
fn object_name(project: &Project, object: &Object, net_name: impl FnOnce(Uuid) -> Option<String>) -> Option<String> {
    let symbol = |id: &str| {
        let placed = project.sheets().find_map(|sheet| project.for_sheet(sheet.target)?.symbols().iter().find(|s| s.id() == id).cloned())?;
        let name = placed.display_reference(&project.reference(&placed));
        Some(if name.is_empty() { id.to_owned() } else { name })
    };
    let footprint = |id: &str| {
        let footprint = project.board_view(project.board_target()?)?.footprint(id)?;
        Some(if footprint.reference.is_empty() { id.to_owned() } else { footprint.reference.into_owned() })
    };
    Some(match object {
        Object::Symbol(id) => symbol(id)?,
        Object::Pin(pin) => format!("{} pin {}", symbol(&pin.symbol)?, pin.terminal),
        Object::Footprint(id) => footprint(id)?,
        Object::Pad(pad) => format!("{} pad {}", footprint(&pad.footprint)?, pad.pad),
        Object::Net(id) => net_name(*id).map_or_else(|| "Net".into(), |name| format!("Net {name}")),
        Object::Track(_) => "Track".into(),
        Object::Arc(_) => "Arc track".into(),
        Object::Via(_) => "Via".into(),
        Object::Zone(_) => "Zone".into(),
    })
}

/// The kind of an object that has been deleted, which is all that is left to name it by.
fn missing_name(object: Option<&Object>) -> &'static str {
    match object {
        None => "Deleted sheet or board",
        Some(Object::Symbol(_)) => "Deleted symbol",
        Some(Object::Pin(_)) => "Deleted pin",
        Some(Object::Footprint(_)) => "Deleted footprint",
        Some(Object::Pad(_)) => "Deleted pad",
        Some(Object::Net(_)) => "Net no longer here",
        Some(Object::Track(_) | Object::Arc(_)) => "Deleted track",
        Some(Object::Via(_)) => "Deleted via",
        Some(Object::Zone(_)) => "Deleted zone",
    }
}

/// Read every comment with its current name and place, oldest first. The nets and their names are
/// read once for all comments.
fn read(project: &Project) -> Vec<Row> {
    let locator = review_comments::Locator::new(project);
    let net_names = std::cell::OnceCell::new();
    let net_name = |id| net_names.get_or_init(|| project.net_identity_names()).get(&id).cloned();
    let mut comments: Vec<_> = project.review_comments().values().collect();
    comments.sort_by(|a, b| (&a.created, a.id).cmp(&(&b.created, b.id)));
    comments
        .into_iter()
        .map(|comment| {
            let location = locator.locate(&comment.anchor);
            let object = comment.anchor.object.as_ref();
            let subject = match object {
                _ if !location.exists => missing_name(object).to_owned(),
                Some(object) => object_name(project, object, net_name).unwrap_or_else(|| missing_name(Some(object)).to_owned()),
                None => "Spot".into(),
            };
            let drawing = match location.place {
                Place::Sheet(id) => project.sheets().find(|sheet| sheet.target.id() == id).map(|sheet| sheet.name.to_string()).unwrap_or_default(),
                Place::Board(_) => "PCB".into(),
            };
            Row {
                id: comment.id,
                place: location.place,
                at: location.at,
                subject,
                drawing,
                resolved: comment.resolved,
                author: comment.author.clone(),
                created: comment.created.clone(),
                text: comment.text.clone(),
                replies: comment.replies.clone(),
            }
        })
        .collect()
}

/// The drawing a view shows, when comments can be placed on it.
fn view_place(view: &EditorView) -> Option<Place> {
    match view.target()? {
        DocumentTarget::Sheet(sheet) => Some(Place::Sheet(sheet.id())),
        DocumentTarget::Board(board) => Some(Place::Board(board.board)),
        DocumentTarget::BoardWorkspace(_) => None,
    }
}

/// The only selected object of a view that a comment can follow. An inspected pin or pad comes
/// before the part it belongs to.
fn selected_object(view: &EditorView, board: Option<BoardView<'_>>) -> Option<Object> {
    match view.inspection.as_slice() {
        [Source::Terminal(pin)] => return serde_json::from_value::<PinAddress>(pin.terminal.inspect()).ok().map(Object::Pin),
        [Source::Pad(pad)] => {
            let address = pad.pad.inspect();
            let text = |name: &str| address[name].as_str().map(str::to_owned);
            return Some(Object::Pad(PadAddress { footprint: text("footprint")?, pad: text("pad")? }));
        }
        _ => {}
    }
    let Some(board) = board else {
        return view.schematic.selection.single_symbol().map(|id| Object::Symbol(id.to_owned()));
    };
    let state = &view.board;
    let zone = state.zones.selected.as_deref().and_then(|id| Uuid::parse_str(id).ok());
    match (state.selection.len(), state.tracks.selected.len(), zone) {
        (1, 0, None) => state.selection.first().cloned().map(Object::Footprint),
        (0, 1, None) => {
            let id = *state.tracks.selected.first()?;
            if board.vias().iter().any(|via| via.id == id) {
                Some(Object::Via(id))
            } else if board.arc_tracks().iter().any(|arc| arc.id == id) {
                Some(Object::Arc(id))
            } else {
                board.tracks().iter().any(|track| track.id == id).then_some(Object::Track(id))
            }
        }
        (0, 0, Some(id)) => Some(Object::Zone(id)),
        _ => None,
    }
}

/// `2026-01-31T12:05:00Z` as `2026-01-31 12:05 UTC`.
fn time_label(created: &str) -> String {
    match (created.get(..10), created.get(11..16)) {
        (Some(date), Some(time)) => format!("{date} {time} UTC"),
        _ => created.to_owned(),
    }
}

/// The first line of a text, for a one-line row.
fn first_line(text: &str) -> &str {
    text.trim().lines().next().unwrap_or_default()
}

/// An author and a text that the commands accept.
fn complete(author: &str, text: &str) -> bool {
    !author.trim().is_empty() && !text.trim().is_empty()
}

/// Show who wrote something, when, and the text with its line breaks.
fn written(ui: &mut Ui, author: &str, created: &str, text: &str) {
    ui.label(egui::RichText::new(author).strong());
    ui.label(shell::dim(time_label(created)));
    ui.add(egui::Label::new(text).wrap());
    ui.add_space(6.);
}

impl Comments {
    /// Read the comments again after an edit, and what a new comment would attach to: the selected
    /// object, or the clicked spot. `net` is the net highlighted in `view`; the spot is then on it.
    fn refresh(&mut self, session: &Session, view: &EditorView, net: Option<&Probe>) {
        let Some(project) = session.project() else {
            let (open, markers, rect) = (self.open, self.markers, self.rect);
            *self = Self { open, markers, rect, ..Self::default() };
            return;
        };
        let source = (project.id(), session.history_root_revision(), session.revision());
        if self.source != Some(source) {
            if self.source.is_some_and(|(id, opening, _)| (id, opening) != (source.0, source.1)) {
                self.selected = None;
                self.draft = None;
                self.reply.clear();
            }
            self.source = Some(source);
            self.rows = read(project);
            if self.selected.is_some_and(|id| !self.rows.iter().any(|row| row.id == id)) {
                self.selected = None;
                self.reply.clear();
            }
        }
        let spot = self.draft.as_ref().filter(|_| !self.draft_waits).map(|draft| draft.spot);
        let end = net.and_then(|net| net.schematic.as_ref()?.first().copied());
        let net_id = spot.flatten().zip(end).and_then(|((place, _), end)| self.net_identity(project, source, end, place));
        self.subject = spot.and_then(|spot| {
            let place = view_place(view)?;
            let board = match view.target()? {
                DocumentTarget::Board(target) => Some(project.board_view(target)?),
                _ => None,
            };
            if let Some(object) = selected_object(view, board)
                && let Some(label) = object_name(project, &object, |id| project.net_identity_names().remove(&id))
            {
                return Some(Subject { place, object: Some(object), at: None, label });
            }
            let (place, at) = spot.filter(|(drawn, _)| *drawn == place)?;
            Some(match net.zip(net_id) {
                Some((net, id)) => Subject { place, object: Some(Object::Net(id)), at: Some(at), label: format!("net {}", net.name) },
                None => Subject { place, object: None, at: Some(at), label: "the clicked spot".into() },
            })
        });
    }

    /// The identity a comment at `place` stores for the net that `end` is on. It is looked up once for
    /// each revision, net and place: it reads the whole project's nets, and every frame asks for it.
    fn net_identity(&mut self, project: &Project, source: (Uuid, u64, u64), end: WireEndpoint, place: Place) -> Option<Uuid> {
        if let Some(found) = self.net.as_ref().filter(|found| (found.source, found.end, found.place) == (source, end, place)) {
            return found.id;
        }
        let id = project.net_identity_at(end).filter(|id| match place {
            Place::Sheet(sheet) => project.net_is_on_sheet(*id, sheet),
            Place::Board(_) => project.net_is_on_board(*id),
        });
        self.net = Some(FoundNet { source, end, place, id });
        id
    }

    /// Draw the card through its own panel, docked in `dock` or floating over `canvas`. `author`
    /// is the name kept between comments. Without `enabled` the comments can be read and shown
    /// on the canvas, but not changed.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &Ui,
        view: ViewId,
        panel: &mut workspace::panels::Panel,
        canvas: Rect,
        dock: Rect,
        author: &mut String,
        unit: Unit,
        enabled: bool,
    ) {
        if !self.open {
            self.rect = Rect::NOTHING;
            return;
        }
        let width = if canvas.width() < workspace::panels::COMPACT_HOST_WIDTH { canvas.width() } else { 280. };
        let (rect, collapse, close) =
            panel.show_resizable(ui, ui.scope_id().with("comments"), "Comments", canvas, dock, self.collapsed, width, |ui| {
                properties::inspector_body(ui);
                self.body(ui, view, author, unit, enabled);
            });
        self.rect = rect;
        if close {
            self.open = false;
        }
        if collapse {
            self.collapsed = !self.collapsed;
        }
    }

    /// The filter, the list, the chosen thread and the form for a new comment.
    fn body(&mut self, ui: &mut Ui, view: ViewId, author: &mut String, unit: Unit, enabled: bool) {
        if self.source.is_none() {
            ui.label(shell::dim("No project open"));
            return;
        }
        if self.draft.is_some() && !self.draft_waits {
            self.form(ui, view, author, unit, enabled);
            return;
        }
        let add = if self.draft.is_some() { "Continue comment…" } else { "Add comment…" };
        if controls::form_button(ui, enabled, add, format!("comments:{}:add", view.0)).clicked() {
            self.draft.get_or_insert_default();
            self.draft_waits = false;
            ui.ctx().request_repaint();
        }
        ui.add_space(6.);
        let resolved = self.rows.iter().filter(|row| row.resolved).count();
        let open = format!("Open {}", self.rows.len() - resolved);
        let done = format!("Resolved {resolved}");
        properties::named_tabs(
            ui,
            &mut self.filter,
            &[(Filter::Open, "open", &open), (Filter::Resolved, "resolved", &done), (Filter::All, "all", "All")],
            &format!("comments:{}:filter", view.0),
        );
        controls::named_checkbox(ui, &mut self.markers, "Show on canvas", format!("comments:{}:markers", view.0));
        ui.add_space(6.);
        let mut listed = 0;
        for row in self.rows.iter().filter(|row| self.filter.shows(row.resolved) || self.selected == Some(row.id)) {
            listed += 1;
            let label = format!("{} · {}", row.subject, first_line(&row.text));
            let replies = match row.replies.len() {
                0 => String::new(),
                1 => "1 reply".into(),
                count => format!("{count} replies"),
            };
            let selected = self.selected == Some(row.id);
            let response =
                library_sources::labeled_row(ui, selected, true, &label, &replies).on_hover_text(format!("{} · {}", row.author, row.drawing));
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &label));
            pcbcraft_chrome::automation::publish(ui, &response, format!("comments:{}:comment:{}", view.0, row.id));
            if response.clicked() {
                self.action = Some(Action::Show(row.id));
            }
        }
        if listed == 0 {
            ui.label(shell::dim(match self.filter {
                Filter::Open => "No open comments",
                Filter::Resolved => "No resolved comments",
                Filter::All => "No comments",
            }));
        }
        if let Some(row) = self.selected.and_then(|id| self.rows.iter().find(|row| row.id == id)) {
            let top = ui.cursor().top();
            properties::section(ui, &row.subject);
            written(ui, &row.author, &row.created, &row.text);
            for reply in &row.replies {
                written(ui, &reply.author, &reply.created, &reply.text);
            }
            if std::mem::take(&mut self.reveal) {
                ui.scroll_to_rect(Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.cursor().top()), None);
            }
            let handle = |name: &str| format!("comments:{}:{name}", view.0);
            ui.add_enabled_ui(enabled, |ui| {
                properties::named_text_area(ui, "Reply", &mut self.reply, handle("reply_text"), 2, MAX_TEXT);
                author_field(ui, author, handle("author"));
            });
            ui.horizontal_wrapped(|ui| {
                if controls::form_button(ui, enabled && complete(author, &self.reply), "Reply", handle("reply")).clicked() {
                    let params = json!({"comment":row.id,"text":self.reply.trim(),"author":author.trim()});
                    self.action = Some(Action::Reply(row.id, params));
                }
                let (label, resolved) = if row.resolved { ("Reopen", false) } else { ("Resolve", true) };
                if controls::form_button(ui, enabled, label, handle("resolve")).clicked() {
                    self.action = Some(Action::Run(review_comments::SET_RESOLVED, json!({"comment":row.id,"resolved":resolved})));
                }
                if controls::form_button(ui, enabled, "Delete", handle("delete")).clicked() {
                    self.action = Some(Action::Run(review_comments::DELETE, json!({"comment":row.id})));
                }
            });
        }
    }

    /// The form for a new comment. Its subject follows the selection and clicks on the canvas
    /// until it is added.
    fn form(&mut self, ui: &mut Ui, view: ViewId, author: &mut String, unit: Unit, enabled: bool) {
        let handle = |name: &str| format!("comments:{}:{name}", view.0);
        let Some(draft) = &mut self.draft else { return };
        properties::section(ui, "New comment");
        match &self.subject {
            Some(Subject { label, at: Some(at), .. }) => {
                let [x, y] = [at.x_nm, at.y_nm].map(|nm| pcbcraft_chrome::units::label(nm, unit));
                ui.label(format!("On {label}: {x}, {y}"));
            }
            Some(subject) => {
                ui.label(format!("On {}", subject.label));
            }
            None => {
                ui.label(shell::dim("Click an object or a spot on the canvas"));
            }
        }
        ui.add_space(6.);
        ui.add_enabled_ui(enabled, |ui| {
            properties::named_text_area(ui, "Text", &mut draft.text, handle("new_text"), 4, MAX_TEXT);
            author_field(ui, author, handle("author"));
        });
        let mut cancel = false;
        ui.horizontal(|ui| {
            let ready = enabled && complete(author, &draft.text);
            if controls::form_button(ui, ready && self.subject.is_some(), "Add", handle("create")).clicked()
                && let Some(subject) = &self.subject
            {
                let mut params = json!({"text":draft.text.trim(),"author":author.trim()});
                match subject.place {
                    Place::Sheet(id) => params["sheet"] = json!(id),
                    Place::Board(id) => params["board"] = json!(id),
                }
                if let Some(object) = &subject.object {
                    params["object"] = json!(object);
                }
                if let Some(at) = subject.at {
                    params["at"] = json!(at);
                }
                self.action = Some(Action::Add(params));
            }
            cancel = controls::form_button(ui, true, "Cancel", handle("cancel")).clicked();
        });
        if cancel {
            self.draft = None;
            self.subject = None;
        }
    }
}

/// The author's name, kept in the preferences for the next comment.
fn author_field(ui: &mut Ui, author: &mut String, handle: String) {
    if properties::named_text(ui, "Name", author, handle).changed() && author.chars().count() > MAX_AUTHOR {
        *author = author.chars().take(MAX_AUTHOR).collect();
    }
}

impl PcbApp {
    /// Read the comments before the cards and canvases of this window are drawn.
    pub(super) fn refresh_comments(&mut self) {
        let net = self.views.net_probe_for(self.views.active.id(), &self.session);
        self.comments.refresh(&self.session, &self.views.active, net);
    }

    /// Whether comments can be changed now: no dialog, Home or pending file action owns input.
    pub(super) fn comments_enabled(&self) -> bool {
        !self.home && !self.project_action_pending() && matches!(self.dialog, Dialog::None)
    }

    /// Apply what was chosen in the card or on a marker, once no canvas borrows the project.
    pub(super) fn apply_comment_action(&mut self, ctx: &egui::Context) {
        let Some(action) = self.comments.action.take() else { return };
        match action {
            Action::Show(id) => self.show_comment(id),
            Action::Run(command, params) => {
                self.run_comment(command, params);
            }
            Action::Reply(id, params) => {
                if self.run_comment(review_comments::REPLY, params) {
                    self.comments.reply.clear();
                    self.comments.selected = Some(id);
                }
            }
            Action::Add(params) => {
                let before: Vec<_> = self.comments.rows.iter().map(|row| row.id).collect();
                if self.run_comment(review_comments::ADD, params) {
                    self.comments.draft = None;
                    self.comments.reply.clear();
                    self.comments.filter = Filter::Open;
                    self.comments.selected =
                        self.session.project().and_then(|project| project.review_comments().keys().copied().find(|id| !before.contains(id)));
                }
            }
        }
        self.repaint_editors(ctx);
    }

    /// Run one comment edit at the current revision; a refusal shows in the status bar and
    /// leaves the typed text.
    fn run_comment(&mut self, command: &str, mut params: Value) -> bool {
        params["expected_revision"] = json!(self.session.revision());
        self.run_project_command(command, &params, None).is_none()
    }

    /// Choose a comment and center its place, opening its sheet or the board in this pane group
    /// when another document is shown.
    fn show_comment(&mut self, id: Uuid) {
        let Some((place, at)) = self.comments.rows.iter().find(|row| row.id == id).map(|row| (row.place, row.at)) else { return };
        if self.comments.selected != Some(id) {
            self.comments.reply.clear();
        }
        self.comments.selected = Some(id);
        self.comments.reveal = true;
        self.comments.draft_waits = self.comments.draft.is_some();
        self.comments.open = true;
        self.comments.collapsed = false;
        if view_place(&self.views.active) == Some(place) {
            self.views.active.camera.center_on(at);
            return;
        }
        let Some(project) = self.session.project() else { return };
        let target = match place {
            Place::Sheet(id) => project.sheets().map(|sheet| sheet.target).find(|sheet| sheet.id() == id).map(DocumentTarget::Sheet),
            Place::Board(board) => Some(DocumentTarget::Board(BoardTarget { project: project.id(), board })),
        };
        let active = self.views.active.id();
        let shown = target.and_then(|target| self.views.open_document(active, target, &self.session));
        match shown.and_then(|view| self.views.view_mut(view)) {
            Some(view) => view.camera.request_center(at),
            None => self.message = Some("The sheet or board of this comment no longer exists".into()),
        }
    }

    /// Draw the markers of one pane over its canvas, and note where a new comment was clicked. A
    /// bubble opens its thread, or a menu of threads when several comments are on its point. It takes a click only while no tool or drag owns the canvas.
    pub(super) fn comment_markers(&mut self, ui: &mut Ui, id: ViewId) {
        let Some(view) = self.views.view(id) else { return };
        let Some((place, canvas)) = view_place(view).zip(view.camera.painted_rect()) else { return };
        let idle = if matches!(place, Place::Board(_)) {
            !crate::board_clipboard::busy(&view.board)
        } else {
            view.schematic.tool.is_none() && !view.schematic.clipboard.active()
        };
        let usable = self.comments_enabled() && idle;
        let enabled = usable && !egui::Popup::is_any_open(ui.ctx());
        let mut on_marker = false;
        if self.comments.markers {
            // Comments on one point share a bubble, so all of them stay within reach there.
            let mut points = std::collections::BTreeMap::<(i64, i64), Vec<&Row>>::new();
            for row in self.comments.rows.iter().filter(|row| row.place == place) {
                if self.comments.filter.shows(row.resolved) || (self.comments.open && self.comments.selected == Some(row.id)) {
                    points.entry((row.at.x_nm, row.at.y_nm)).or_default().push(row);
                }
            }
            for rows in points.values() {
                let Some(first) = rows.first() else { continue };
                let at = view.camera.screen(first.at, canvas);
                if !canvas.intersects(pcbcraft_chrome::comment_marker::bounds(at)) {
                    continue;
                }
                let single = rows.len() == 1;
                let name = |row: &Row| format!("{}: {}", row.author, first_line(&row.text));
                let label = if single { name(first) } else { format!("{} comments", rows.len()) };
                let key = ui.scope_id().with(("comment_marker", id, first.id));
                let menu = key.with("menu");
                // The open menu of this bubble must not turn the bubble off.
                let enabled = enabled || (usable && egui::Popup::is_id_open(ui.ctx(), menu));
                let marker = pcbcraft_chrome::comment_marker::Marker {
                    at,
                    count: rows.len(),
                    resolved: rows.iter().all(|row| row.resolved),
                    selected: self.comments.open && rows.iter().any(|row| self.comments.selected == Some(row.id)),
                    label: &label,
                };
                let Some(response) = pcbcraft_chrome::comment_marker::show(ui, key, marker, enabled) else { continue };
                on_marker |= response.contains_pointer();
                let handle = |row: &Row| format!("comment_marker:{}:{}", id.0, row.id);
                let chosen = if single {
                    pcbcraft_chrome::automation::publish(ui, &response, handle(first));
                    response.clicked().then_some(first.id)
                } else {
                    pcbcraft_chrome::automation::publish(ui, &response, format!("comment_markers:{}:{}", id.0, first.id));
                    pcbcraft_chrome::menu::list_below(&response, menu, canvas.height() / 2., |ui| {
                        rows.iter().fold(None, |chosen, row| {
                            let selected = self.comments.open && self.comments.selected == Some(row.id);
                            let clicked = MenuItem::new(&name(row)).named(&handle(row)).choice(selected).show(ui);
                            if clicked { Some(row.id) } else { chosen }
                        })
                    })
                    .flatten()
                };
                if let Some(id) = chosen {
                    self.comments.action = Some(Action::Show(id));
                }
            }
        }
        // A click while the card is closed or collapsed is not meant for the comment it hides.
        let drafting = enabled && !on_marker && !self.comments.draft_waits && self.comments.open && !self.comments.collapsed;
        if let Some(draft) = self.comments.draft.as_mut().filter(|_| drafting)
            && ui.input(|input| input.pointer.primary_clicked())
            && let Some(pointer) = ui.input(|input| input.pointer.interact_pos()).filter(|at| canvas.contains(*at))
            && ui.ctx().layer_id_at(pointer).is_none_or(|layer| layer.order == egui::Order::Background)
        {
            draft.spot = Some((place, view.camera.snap(pointer, canvas)));
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
#[path = "comments/tests.rs"]
mod tests;
