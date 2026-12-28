//! The in-app Assistant: a chat with a coding agent the person already has (Claude Code, Codex,
//! OpenCode and others that speak the Agent Client Protocol), as in SolidCraft's agent chat. The
//! agent reaches the open project through its own live MCP endpoint, so it runs the same commands
//! as the menus and any MCP client, sharing undo; the permission gate decides which of them wait
//! for the person. Agents come from `craft-agents` (see `ATTRIBUTION.md`).

mod chat;
mod edit_menu;
mod host;
mod settings;
mod transcript;

pub(crate) use chat::{Answer, Approval, Source, Verdict, approval_scope, gate};
pub(super) use settings::{Form as AgentForm, Request as SettingsRequest};

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

use craft_agents::{
    agents::{self, Entry, Mode},
    backend::TestError,
    discover::Detection,
    markdown::{self, Block, Span},
};
use egui::{Align, Context, Layout, Rect, RichText, ScrollArea, TextEdit, Ui};
use pcbcraft_chrome::{Tokens, assistant as chrome, shell::dim};
use pcbcraft_engine::{Project, Session};
use serde::{Deserialize, Serialize};

use chat::{Chat, Item, State};
use settings::Settings;

/// The main workspace supplies the panel bounds and the desktop decoration policy.
pub(super) struct Workspace {
    pub bounds: Rect,
    pub integrated_titlebar: bool,
}

/// Longest tool input or output shown on its card.
const MAX_TOOL_DETAIL: usize = 2000;

#[derive(Debug, Default, PartialEq, Eq)]
enum Visibility {
    #[default]
    Hidden,
    Minimized,
    Open,
}

#[derive(Debug, Default)]
pub(super) struct Assistant {
    visibility: Visibility,
    dock: chrome::Dock,
    popped: bool,
    window_placed: bool,
    window_place: Option<(egui::Pos2, egui::Vec2)>,
    panel_rect: Option<Rect>,
    keyboard_active: bool,
    confirm_new: bool,
    settings: Settings,
    settings_request: Option<SettingsRequest>,
    settings_changed: bool,
    connect_on_first_frame: bool,
    project: Option<Arc<Project>>,
    draft: String,
    chat: Chat,
    /// Installed agents found by the last search, and the search in progress.
    detection: Option<Detection>,
    detecting: Option<Receiver<Detection>>,
    /// Sign-in results seen when agents connected, by agent id.
    login_results: HashMap<String, bool>,
    /// Connection tests running, by agent id, and their results.
    tests: Vec<(String, Receiver<Result<String, TestError>>)>,
    test_results: BTreeMap<String, Result<String, String>>,
    /// Held tool calls the person answered this frame, for the editor to run or refuse.
    answers: Vec<(Approval, Answer)>,
    /// The saved model was sent to this connection's agent.
    model_restored: bool,
}

#[derive(Deserialize, Serialize)]
struct WindowSetting {
    left: bool,
    width: Option<f32>,
    popped: bool,
    place: Option<[f32; 4]>,
}

impl WindowSetting {
    /// Reject invalid geometry while allowing monitors left of or above the main display.
    fn usable_place([x, y, width, height]: [f32; 4]) -> Option<(egui::Pos2, egui::Vec2)> {
        let usable = x.abs() <= 100_000.0 && y.abs() <= 100_000.0 && [width, height].iter().all(|v| (320.0..=10_000.0).contains(v));
        usable.then_some((egui::pos2(x, y), egui::vec2(width, height)))
    }
}

impl Assistant {
    /// Restore the saved AI settings and window layout, including startup preferences.
    pub(super) fn from_setting(layout: Option<&str>, settings: Option<&str>) -> Self {
        let settings = Settings::load(settings);
        let mut assistant = Self::default();
        if settings.show_features && settings.open_at_start {
            assistant.visibility = Visibility::Open;
        }
        assistant.connect_on_first_frame = settings.show_features && settings.connect_at_start;
        assistant.settings = settings;
        if let Some(layout) = layout.and_then(|text| serde_json::from_str::<WindowSetting>(text).ok()) {
            assistant.dock = chrome::Dock { left: layout.left, width: layout.width.filter(|width| (280.0..=572.0).contains(width)) };
            assistant.popped = layout.popped;
            assistant.window_place = layout.place.and_then(WindowSetting::usable_place);
        }
        assistant
    }

    /// Store the dock edge, width, and detached window position with the editor preferences.
    pub(super) fn layout_setting(&self) -> String {
        let place = self.window_place.map(|(position, size)| [position.x, position.y, size.x, size.y]);
        serde_json::to_string(&WindowSetting { left: self.dock.left, width: self.dock.width, popped: self.popped, place }).unwrap_or_default()
    }

    /// Serialize the AI settings and added agents without any credentials.
    pub(super) fn settings_text(&self) -> String {
        serde_json::to_string(&self.settings).unwrap_or_default()
    }

    /// Tell the editor to persist changes after this frame.
    pub(super) fn take_settings_changed(&mut self) -> bool {
        std::mem::take(&mut self.settings_changed)
    }

    /// Transfer a settings shortcut from the chat to the editor's modal.
    pub(super) fn take_settings_request(&mut self) -> Option<SettingsRequest> {
        self.settings_request.take()
    }

    /// Whether the editor should expose Assistant entry points.
    pub(super) fn enabled(&self) -> bool {
        self.settings.show_features
    }

    /// Whether the app bar should include the Assistant button.
    pub(super) fn toolbar_visible(&self) -> bool {
        self.enabled() && self.settings.toolbar
    }

    /// Report whether the view is open and whether an agent is connected and answering.
    pub(super) fn toolbar_state(&self) -> (bool, chrome::Status) {
        (self.visibility == Visibility::Open, self.connection_status())
    }

    /// Handle chat shortcuts and return whether the conversation owns the editing keys. Exact
    /// bindings on the actions in `ignore` do not block modifier-tolerant matching of New Chat.
    pub(super) fn shortcuts(&mut self, ctx: &Context, keymap: &crate::keymap::Keymap, ignore: &[&str]) -> bool {
        if ctx.input(|input| input.pointer.any_pressed()) {
            self.keyboard_active = self.panel_rect.zip(ctx.pointer_interact_pos()).is_some_and(|(rect, point)| rect.contains(point));
        }
        let owns_keys = self.keyboard_active || ctx.memory(|memory| memory.has_focus(egui::Id::unique("assistant_draft_input")));
        if owns_keys {
            self.chat_shortcuts(ctx, keymap, ignore);
        }
        owns_keys
    }

    /// The card covering this workspace, excluding a detached window or hidden feature.
    /// Uses current geometry so a resize does not leave Fit targeting last frame's bounds.
    pub(super) fn covered_rect(&self, workspace: Rect) -> Rect {
        match self.visibility {
            _ if !self.settings.show_features => Rect::NOTHING,
            Visibility::Minimized => chrome::entry_bounds(workspace),
            Visibility::Open if !self.popped => chrome::drawer_bounds(workspace, self.dock),
            _ => Rect::NOTHING,
        }
    }

    /// Open the last-used view, or hide it if currently open.
    pub(super) fn toggle(&mut self, ctx: &Context) {
        if self.visibility == Visibility::Open {
            self.hide(ctx, Visibility::Hidden);
        } else {
            self.open(ctx);
        }
        ctx.request_repaint();
    }

    /// Show the current conversation on return to the workspace.
    pub(super) fn open(&mut self, ctx: &Context) {
        self.visibility = Visibility::Open;
        ctx.request_repaint();
    }

    /// Release conversation focus and keep the agent available when hiding the view.
    fn hide(&mut self, ctx: &Context, visibility: Visibility) {
        self.visibility = visibility;
        self.window_placed = false;
        self.confirm_new = false;
        self.release_focus(ctx);
    }

    /// Drop the conversation's keyboard ownership on a window transition.
    fn release_focus(&mut self, ctx: &Context) {
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused()
                && (self.keyboard_active || id == egui::Id::unique("assistant_draft_input"))
            {
                memory.surrender_focus(id);
            }
        });
        self.keyboard_active = false;
        self.panel_rect = None;
    }

    /// Receive backend events and retire expired approvals without dispatching editor work.
    /// Logic-only passes also use this when the native window does not paint.
    pub(super) fn poll_chat_events(&mut self, ctx: &Context) {
        if !self.settings.show_features {
            return;
        }
        self.chat.poll(self.mode(), self.settings.agents.auto_approve_bridge);
        if let Some(due) = self.chat.next_expiry() {
            ctx.request_repaint_after(due);
        }
        // The running task's time counts up in the status, expanded or collapsed.
        if self.chat.elapsed().is_some() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }

    /// Advance the agent and render the conversation. Home passes no workspace and suspends its
    /// view. Held tool calls the person answers are handed to the editor through
    /// [`Self::take_answers`]; the conversation itself never edits the session.
    /// `has_document` also admits independent library workspaces without a project.
    pub(super) fn show(
        &mut self,
        ctx: &Context,
        workspace: Option<Workspace>,
        session: &Session,
        can_edit: bool,
        has_document: bool,
        keymap: &crate::keymap::Keymap,
    ) {
        self.sync_project(session);
        if !self.settings.show_features {
            return;
        }
        if self.visibility != Visibility::Hidden || self.connect_on_first_frame {
            self.ensure_detection(ctx);
        }
        self.poll_jobs();
        self.poll_chat_events(ctx);
        self.restore_model();
        if self.connect_on_first_frame && self.detection.is_some() {
            self.connect_on_first_frame = false;
            self.connect(ctx);
        }
        let Some(Workspace { bounds: workspace, integrated_titlebar }) = workspace else {
            self.release_focus(ctx);
            self.window_placed = false;
            return;
        };
        let action = match self.visibility {
            Visibility::Hidden => None,
            Visibility::Minimized => {
                if chrome::minimized(ctx, workspace, self.connection_status()) {
                    self.visibility = Visibility::Open;
                    ctx.request_repaint();
                }
                None
            }
            Visibility::Open if self.popped => self.show_window(ctx, session, can_edit, has_document, keymap, integrated_titlebar),
            Visibility::Open => {
                let mut dock = self.dock;
                let (action, rect) = chrome::drawer(ctx, workspace, &mut dock, self.connection_status(), |ui| {
                    self.panel(ui, session, can_edit, has_document);
                });
                self.dock = dock;
                self.panel_rect = Some(rect);
                action
            }
        };
        if let Some(action) = action {
            self.window_action(ctx, action);
            ctx.request_repaint();
        }
    }

    /// Move the conversation into a native viewport and remember where it was on this run.
    fn show_window(
        &mut self,
        ctx: &Context,
        session: &Session,
        can_edit: bool,
        has_document: bool,
        keymap: &crate::keymap::Keymap,
        integrated_titlebar: bool,
    ) -> Option<chrome::Action> {
        let title = session.project().map_or_else(|| "Assistant".to_owned(), |p| format!("{} — Assistant", p.name));
        let builder = egui::ViewportBuilder::default().with_title(title).with_app_id(crate::APP_ID).with_min_inner_size([320.0, 320.0]);
        // Embedded egui windows use the default title bar as their drag handle.
        let mut builder = if ctx.embed_viewports() {
            builder
        } else if integrated_titlebar {
            crate::desktop_window_chrome(builder)
        } else {
            builder.with_decorations(true)
        };
        if !self.window_placed {
            builder = match self.window_place {
                Some((position, size)) => builder.with_position(position).with_inner_size(size),
                None => builder.with_inner_size([460.0, 680.0]),
            };
        }
        self.window_placed = true;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("pcbcraft_assistant"), builder, |ui, class| {
            if class != egui::ViewportClass::EmbeddedWindow {
                let (outer, inner, close) = ui.ctx().input(|input| {
                    let viewport = input.viewport();
                    (viewport.outer_rect, viewport.inner_rect, viewport.close_requested())
                });
                if let Some((outer, inner)) = outer.zip(inner)
                    && inner.width() >= 320.0
                    && inner.height() >= 320.0
                {
                    self.window_place = Some((outer.min, inner.size()));
                }
                // A plain-key toggle stays with a focused text field; command chords still close.
                let typing = ui.ctx().egui_wants_keyboard_input();
                if close || keymap.consume_unless_typing(ui.ctx(), crate::keymap::ASSISTANT_TOGGLE, typing) {
                    return Some(chrome::Action::Close);
                }
                self.chat_shortcuts(ui.ctx(), keymap, &[]);
            } else {
                self.panel_rect = Some(ui.max_rect());
            }
            let status = self.connection_status();
            chrome::window(ui, status, integrated_titlebar && class != egui::ViewportClass::EmbeddedWindow, |ui| {
                self.panel(ui, session, can_edit, has_document)
            })
        })
    }

    /// Keep new-chat and stop shortcuts inside the conversation when it owns the keyboard.
    /// While the draft (or another text field) has focus, only command chords start a new chat;
    /// a plain-key binding keeps typing in the draft.
    fn chat_shortcuts(&mut self, ctx: &Context, keymap: &crate::keymap::Keymap, ignore: &[&str]) {
        if keymap.consume_unless_typing_ignoring(ctx, crate::keymap::ASSISTANT_NEW_CHAT, ctx.egui_wants_keyboard_input(), ignore) {
            self.request_new_chat();
        }
        if self.chat.state == State::Running && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.chat.stop();
        }
    }

    /// Keep chat and agent state when moving, folding, or closing the view.
    fn window_action(&mut self, ctx: &Context, action: chrome::Action) {
        match action {
            chrome::Action::Close => self.hide(ctx, Visibility::Hidden),
            chrome::Action::Minimize => self.hide(ctx, Visibility::Minimized),
            chrome::Action::NewChat => self.request_new_chat(),
            chrome::Action::PopOut | chrome::Action::Dock => {
                self.release_focus(ctx);
                self.window_placed = false;
                self.popped = action == chrome::Action::PopOut;
            }
        }
    }

    /// Ask before clearing a conversation or draft.
    fn request_new_chat(&mut self) {
        self.confirm_new = !self.chat.items.is_empty() || !self.draft.is_empty();
        if !self.confirm_new {
            self.new_chat();
        }
    }

    /// Clear the conversation and draft; a connected agent starts a fresh session.
    fn new_chat(&mut self) {
        self.draft.clear();
        self.chat.new_conversation();
        self.confirm_new = false;
    }

    /// Start a fresh conversation on a project switch. The agent stays connected.
    fn sync_project(&mut self, session: &Session) {
        let changed = match (&self.project, session.project()) {
            (Some(previous), Some(current)) => !previous.same_document(current),
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.project = session.snapshot();
            self.new_chat();
        }
    }

    /// Look for installed agents once the Assistant or its settings are used. Hidden, it starts
    /// no programs.
    fn ensure_detection(&mut self, ctx: &Context) {
        if self.detection.is_none() && self.detecting.is_none() {
            self.detect(ctx);
        }
    }

    /// Look for installed agents in the background. Detection never signs in or starts a session.
    fn detect(&mut self, ctx: &Context) {
        // Unit tests never probe the machine's installed agents: what they find, and when, would
        // vary by machine and load. `craft_agents::discover` tests detection on fake folders.
        if cfg!(test) {
            self.detection = Some(Detection::default());
            return;
        }
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let started = std::thread::Builder::new().name("pcbcraft-agent-detect".to_owned()).spawn(move || {
            let _ = send.send(craft_agents::discover::detect());
            ctx.request_repaint();
        });
        if started.is_ok() {
            self.detecting = Some(receive);
        } else {
            self.detection = Some(Detection::default());
        }
    }

    /// Collect finished detection and connection tests.
    fn poll_jobs(&mut self) {
        if let Some(receive) = &self.detecting {
            match receive.try_recv() {
                Ok(detection) => {
                    self.detection = Some(detection);
                    self.detecting = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.detection.get_or_insert_with(Detection::default);
                    self.detecting = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        let mut finished = Vec::new();
        self.tests.retain(|(id, receive)| match receive.try_recv() {
            Ok(result) => {
                finished.push((id.clone(), result));
                false
            }
            Err(TryRecvError::Disconnected) => {
                finished.push((id.clone(), Err(TestError::Other("The test stopped unexpectedly.".to_owned()))));
                false
            }
            Err(TryRecvError::Empty) => true,
        });
        for (id, result) in finished {
            if matches!(result, Err(TestError::AuthRequired)) {
                self.login_results.insert(id.clone(), false);
            } else if result.is_ok() {
                self.login_results.insert(id.clone(), true);
            }
            self.test_results.insert(id, result.map_err(|error| error.message().to_owned()));
        }
    }

    /// Check in the background that `entry` answers, without opening the chat: an ACP agent is
    /// started and asked to open a session; an endpoint is asked for its models and the model.
    fn test_agent(&mut self, ctx: &Context, entry: &Entry) {
        let (send, receive) = mpsc::sync_channel(1);
        let id = entry.id.clone();
        let entry = entry.clone();
        let ctx = ctx.clone();
        let started = std::thread::Builder::new().name("pcbcraft-agent-test".to_owned()).spawn(move || {
            let result = match entry.kind.protocol() {
                None => tempfile::tempdir()
                    .map_err(|error| TestError::Other(format!("Could not make a working folder: {error}")))
                    .and_then(|dir| craft_agents::acp_client::test_agent(&entry.argv, dir.path())),
                Some(protocol) => test_endpoint(&entry, protocol).map_err(TestError::Other),
            };
            let _ = send.send(result);
            ctx.request_repaint();
        });
        match started {
            Ok(_) => {
                self.test_results.remove(&id);
                self.tests.push((id.clone(), receive));
            }
            Err(_) => {
                self.test_results.insert(id.clone(), Err("Could not start the test.".to_owned()));
            }
        }
    }

    /// Every agent the chat can use: the installed ones found, then the ones the person added.
    fn entries(&self) -> Vec<Entry> {
        let found = self.detection.as_ref().map_or(&[][..], |detection| detection.found.as_slice());
        agents::entries(&self.settings.agents, found, &self.login_results)
    }

    /// The agent the next connection uses: the one picked, else the default, else the first.
    fn current(&self) -> Option<Entry> {
        agents::current(&self.settings.agents, &self.entries(), self.settings.picked.as_deref())
    }

    /// The permission mode for the connected (or picked) agent.
    pub(super) fn mode(&self) -> Mode {
        let id = self.chat.agent.as_ref().map(|agent| agent.id.clone()).or_else(|| self.current().map(|agent| agent.id));
        agents::mode_for(&self.settings.agents, id.as_deref().unwrap_or_default())
    }

    /// Whether the person always allows `scope` for the connected agent.
    pub(super) fn always_allowed(&self, scope: &str) -> bool {
        self.chat.agent.as_ref().is_some_and(|agent| agents::always_allowed(&self.settings.agents, &agent.id, scope))
    }

    /// Remember an "always allow" answer for the connected agent.
    fn remember(&mut self, scope: &str) {
        if let Some(agent) = self.chat.agent.as_ref().map(|agent| agent.id.clone()) {
            agents::remember(&mut self.settings.agents, &agent, scope);
            self.settings_changed = true;
        }
    }

    /// Connect the current agent.
    fn connect(&mut self, ctx: &Context) {
        match self.current() {
            Some(entry) => {
                self.model_restored = false;
                self.chat.connect(ctx, entry);
            }
            None => self.chat.push(Item::Notice("No agent is installed. Preferences › AI lists the ones you can install.".to_owned())),
        }
    }

    /// Send the model last chosen for this agent once it lists its models. An endpoint is Ready
    /// before its listing arrives (that takes a request), so this waits for a model option or
    /// list, trying again each frame, and only then counts as done.
    fn restore_model(&mut self) {
        let listed = self.chat.models.is_some() || self.chat.config.iter().any(|option| option.category == "model");
        if self.model_restored || self.chat.state != State::Ready || !listed {
            return;
        }
        self.model_restored = true;
        let Some(agent) = self.chat.agent.as_ref() else { return };
        let Some(saved) = self.settings.agents.agent_models.get(&agent.id).cloned() else { return };
        if let Some(option) = self.chat.config.iter().find(|option| option.category == "model").cloned() {
            if option.current_value != saved && option.options.iter().any(|choice| choice.value == saved) {
                self.chat.set_option(&option.id, &saved);
            }
        } else if let Some((current, models)) = &self.chat.models
            && *current != saved
            && models.iter().any(|model| model.id == saved)
        {
            self.chat.set_model(&saved);
        }
    }

    /// Remember the model chosen for the connected agent, for its next connection.
    fn remember_model(&mut self, model: &str) {
        if let Some(agent) = self.chat.agent.as_ref().map(|agent| agent.id.clone()) {
            self.settings.agents.agent_models.insert(agent, model.to_owned());
            self.settings_changed = true;
        }
    }

    /// Hold a tool call from the chat's endpoint for the person's answer.
    pub(super) fn hold(&mut self, request: crate::live_control::Request, command: String, scope: String, detail: String) {
        self.chat.hold(request, command, scope, detail);
        if self.visibility != Visibility::Open {
            self.visibility = Visibility::Open;
        }
    }

    /// The chat endpoint's next request, for the editor to gate and run.
    pub(super) fn take_request(&mut self) -> Option<crate::live_control::Request> {
        self.chat.take_request()
    }

    /// Whether the chat is answering a message, so its tool calls may run.
    pub(crate) fn turn_open(&self) -> bool {
        self.chat.turn_open()
    }

    /// Chat can connect even when the local endpoint fails to start.
    pub(crate) fn connected(&self) -> bool {
        self.chat.connected()
    }

    /// The chat endpoint's current request generation, if it is running.
    pub(crate) fn generation(&self) -> Option<u64> {
        self.chat.generation()
    }

    /// Retain endpoint revocation and reply ownership for queued ordinary UI input.
    pub(super) fn automation_owner(&self, generation: u64) -> Option<crate::ui_automation::Owner> {
        self.chat.automation_owner(generation)
    }

    /// The approvals the person answered since the last frame, each once, for the editor to run
    /// or refuse. "Always allow" is remembered when the person answers.
    pub(super) fn take_answers(&mut self) -> Vec<(Approval, Answer)> {
        std::mem::take(&mut self.answers)
    }

    /// Apply the person's answer to an approval: agent questions go back to the agent, held tool
    /// calls go to the editor.
    fn answer(&mut self, id: u64, answer: Answer) {
        let Some(approval) = self.chat.take_approval(id) else { return };
        match &approval.source {
            chat::Source::Agent { key, .. } => {
                let option = match &answer {
                    Answer::Option(option) => Some(option.as_str()),
                    _ => None,
                };
                self.chat.answer_agent(*key, option);
            }
            chat::Source::Tool { scope, .. } => {
                if answer == Answer::AlwaysAllow {
                    let scope = scope.clone();
                    self.remember(&scope);
                }
                self.answers.push((approval, answer));
            }
        }
    }

    /// Note an edit the agent made, in the conversation.
    pub(super) fn note(&mut self, text: String) {
        self.chat.push(Item::Edit(text));
    }

    /// Draw the agent row, conversation and questions for the active document context.
    /// Synthetic passes disable these controls; consent handlers also check provenance.
    /// Document availability is separate from temporary edit refusals.
    fn panel(&mut self, ui: &mut Ui, session: &Session, can_edit: bool, has_document: bool) {
        let human = pcbcraft_chrome::automation::human_input(ui.ctx());
        ui.add_enabled_ui(human, |ui| self.panel_contents(ui, session, can_edit, has_document));
    }

    /// Render chat controls with the caller's input provenance retained through nested popups.
    fn panel_contents(&mut self, ui: &mut Ui, session: &Session, can_edit: bool, has_document: bool) {
        let t = Tokens::get();
        if self.confirm_new {
            ui.label("Start a new chat? This clears the conversation and draft.");
            ui.horizontal(|ui| {
                if pcbcraft_chrome::controls::button(ui, "Start new chat").clicked() {
                    self.new_chat();
                } else if pcbcraft_chrome::controls::button(ui, "Keep chat").clicked() {
                    self.confirm_new = false;
                }
            });
            return;
        }
        self.agent_controls(ui);
        self.option_pickers(ui);
        if self.chat.items.is_empty() {
            ui.add_space(t.space_8);
            ui.label(dim("The agent works on open documents through the same commands as the menus. Edits are undoable."));
        }
        chrome::composer(ui, |ui| self.composer(ui, session, can_edit, has_document));
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            self.approvals(ui);
            ui.separator();
            ScrollArea::vertical().id_salt("assistant_messages").stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                ui.vertical(|ui| {
                    let agent = self.chat.agent.as_ref().map_or("Agent", |agent| agent.name.as_str()).to_owned();
                    transcript::show(ui, &self.chat.items, &agent, self.chat.turn_open());
                });
            });
        });
    }

    /// Cards for the questions waiting for the person, with their answers.
    fn approvals(&mut self, ui: &mut Ui) {
        let mut answered = None;
        for approval in &self.chat.approvals {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.strong(&approval.title);
                if !approval.detail.is_empty() {
                    const MAX_APPROVAL_DETAIL_HEIGHT: f32 = 140.0;
                    let detail = dim(&approval.detail);
                    let height = egui::WidgetText::from(detail.clone())
                        .into_galley(ui, Some(egui::TextWrapMode::Wrap), ui.available_width().max(1.0), egui::TextStyle::Body)
                        .size()
                        .y;
                    if height > MAX_APPROVAL_DETAIL_HEIGHT {
                        ScrollArea::vertical()
                            .id_salt(("assistant_approval_detail", approval.id))
                            .max_height(MAX_APPROVAL_DETAIL_HEIGHT)
                            .min_scrolled_height(MAX_APPROVAL_DETAIL_HEIGHT)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(detail).wrap());
                                });
                            });
                    } else {
                        ui.add(egui::Label::new(detail).wrap());
                    }
                }
                ui.horizontal_wrapped(|ui| match &approval.source {
                    chat::Source::Tool { command, scope, .. } => {
                        if pcbcraft_chrome::controls::button(ui, "Allow").clicked() {
                            answered = Some((approval.id, Answer::Allow));
                        }
                        let hover = if scope == command {
                            "Allow this command for this agent from now on"
                        } else {
                            "Allow part-group rebind removal for this agent from now on"
                        };
                        if pcbcraft_chrome::controls::button(ui, "Always allow").on_hover_text(hover).clicked() {
                            answered = Some((approval.id, Answer::AlwaysAllow));
                        }
                        if pcbcraft_chrome::controls::button(ui, "Deny").clicked() {
                            answered = Some((approval.id, Answer::Deny));
                        }
                    }
                    chat::Source::Agent { options, .. } => {
                        for option in options {
                            if pcbcraft_chrome::controls::button(ui, &option.name).clicked() {
                                answered = Some((approval.id, Answer::Option(option.id.clone())));
                            }
                        }
                        if pcbcraft_chrome::controls::button(ui, "Cancel").clicked() {
                            answered = Some((approval.id, Answer::Deny));
                        }
                    }
                });
            });
        }
        if pcbcraft_chrome::automation::human_input(ui.ctx())
            && let Some((id, answer)) = answered
        {
            self.answer(id, answer);
        }
    }

    /// Show outstanding approvals and pending cancellation ahead of ordinary activity. An approval
    /// keeps the time of the task still running behind it.
    fn connection_status(&self) -> chrome::Status {
        if !self.chat.approvals.is_empty() {
            return chrome::Status::Waiting(self.chat.elapsed());
        }
        match self.chat.state {
            State::Disconnected => chrome::Status::Disconnected,
            State::Connecting => chrome::Status::Connecting,
            State::Ready => chrome::Status::Ready,
            State::Running if !self.chat.turn_open() => chrome::Status::Stopping,
            State::Running => chrome::Status::Working(self.chat.elapsed().unwrap_or_default()),
            State::SignIn(_) => chrome::Status::SignIn,
            State::Failed(_) => chrome::Status::Failed,
        }
    }

    /// Pick the agent, connect or disconnect it, and sign in when it asks.
    fn agent_controls(&mut self, ui: &mut Ui) {
        let entries = self.entries();
        let current = self.current();
        let label = current.as_ref().map_or_else(
            || if self.detecting.is_some() { "Looking for agents…".to_owned() } else { "No agent found".to_owned() },
            |entry| entry.name.clone(),
        );
        let mut picked = None;
        let missing: Vec<(&'static str, &'static str)> =
            self.detection.as_ref().map(|detection| detection.missing.iter().map(|agent| (agent.name, agent.install)).collect()).unwrap_or_default();
        chrome::agent_switcher(ui, &label, true, |ui| {
            for entry in &entries {
                let selected = current.as_ref().is_some_and(|current| current.id == entry.id);
                if ui.selectable_label(selected, &entry.name).on_hover_text(entry.detail()).clicked() {
                    picked = Some(entry.id.clone());
                }
            }
            for (name, install) in &missing {
                ui.add_enabled(false, egui::Button::selectable(false, format!("{name} (not installed)")))
                    .on_disabled_hover_text(format!("Install with: {install}"));
            }
            ui.separator();
            if pcbcraft_chrome::controls::button(ui, "Add agent…").clicked() {
                self.settings_request = Some(SettingsRequest::Add(Box::default()));
                ui.close();
            }
            if pcbcraft_chrome::controls::button(ui, "AI settings…").clicked() {
                self.settings_request = Some(SettingsRequest::Settings);
                ui.close();
            }
        });
        if let Some(id) = picked.filter(|id| current.as_ref().is_none_or(|current| &current.id != id)) {
            self.settings.picked = Some(id);
            self.settings_changed = true;
            if self.chat.connected() {
                self.chat.disconnect();
            }
        }
        ui.horizontal_wrapped(|ui| {
            if self.chat.connected() {
                if pcbcraft_chrome::controls::button(ui, "Disconnect").clicked() {
                    self.chat.disconnect();
                }
            } else {
                let label = if matches!(self.chat.state, State::Failed(_)) { "Retry" } else { "Connect" };
                if pcbcraft_chrome::controls::enabled_button(ui, current.is_some(), label).clicked() {
                    self.connect(ui.ctx());
                }
            }
            if self.chat.tools == Some(false) {
                ui.label(dim("No project tools"));
            }
        });
        match self.chat.state.clone() {
            State::Failed(error) => {
                ui.label(pcbcraft_chrome::shell::error(error));
            }
            State::SignIn(methods) => {
                ui.horizontal(|ui| {
                    ui.label("Sign in to continue.");
                    // A terminal or environment sign-in happens outside; the agent restarts to see it.
                    if pcbcraft_chrome::controls::button(ui, "Retry").on_hover_text("Restart the agent after signing in elsewhere").clicked() {
                        self.connect(ui.ctx());
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for method in methods {
                        match &method.kind {
                            craft_agents::acp::AuthKind::Agent => {
                                if pcbcraft_chrome::controls::button(ui, &method.name).on_hover_text(&method.description).clicked() {
                                    self.chat.sign_in(&method.id);
                                }
                            }
                            craft_agents::acp::AuthKind::Terminal { .. } => {
                                ui.label(dim(format!("{}: sign in from a terminal, then Retry.", method.name)));
                            }
                            craft_agents::acp::AuthKind::EnvVar { vars } => {
                                ui.label(dim(format!("{}: set {} before starting PCBCraft.", method.name, vars.join(", "))));
                            }
                        }
                    }
                });
            }
            _ => {}
        }
    }

    /// The agent's own options (model, effort, mode) as it lists them, as SolidCraft's chat header
    /// shows them. A chosen model is remembered for the agent.
    fn option_pickers(&mut self, ui: &mut Ui) {
        let idle = self.chat.state == State::Ready && pcbcraft_chrome::automation::human_input(ui.ctx());
        let mut chosen: Option<(String, String, bool)> = None;
        let mut model = None;
        let mut mode = None;
        ui.horizontal_wrapped(|ui| {
            // Disabling the row itself keeps each control in it, so a full row wraps.
            if !idle {
                ui.disable();
            }
            if self.chat.config.is_empty() {
                if let Some((current, models)) = &self.chat.models {
                    let shown = models.iter().find(|m| &m.id == current).map_or(current.as_str(), |m| m.name.as_str());
                    let rows: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.description.as_str())).collect();
                    model = option_picker(ui, "assistant_model", "Model", "Assistant model", (current, shown), &rows);
                }
                if let Some((current, modes)) = &self.chat.modes {
                    let shown = modes.iter().find(|(id, _)| id == current).map_or(current.as_str(), |(_, name)| name.as_str());
                    let rows: Vec<_> = modes.iter().map(|(id, name)| (id.as_str(), name.as_str(), "")).collect();
                    mode = option_picker(ui, "assistant_mode", "Mode", "Assistant permission mode", (current, shown), &rows);
                }
            }
            for option in &self.chat.config {
                let current = option.current_value.as_str();
                let shown = option.options.iter().find(|choice| choice.value == current).map_or(current, |choice| choice.name.as_str());
                let rows: Vec<_> =
                    option.options.iter().map(|choice| (choice.value.as_str(), choice.name.as_str(), choice.description.as_str())).collect();
                if let Some(value) = option_picker(ui, ("assistant_option", &option.id), &option.name, &option.name, (current, shown), &rows) {
                    chosen = Some((option.id.clone(), value, option.category == "model"));
                }
            }
        });
        if !pcbcraft_chrome::automation::human_input(ui.ctx()) {
            return;
        }
        if let Some((id, value, is_model)) = chosen {
            self.chat.set_option(&id, &value);
            if is_model {
                self.remember_model(&value);
            }
        }
        if let Some(value) = model {
            self.chat.set_model(&value);
            self.remember_model(&value);
        }
        if let Some(value) = mode {
            self.chat.set_mode(&value);
        }
    }

    /// Keep the prompt above Send/Stop, retaining typed input while edits are paused.
    /// Raw Enter submission requires human provenance as well as focus and an editable document.
    /// A library document can provide context even when no project session is open.
    fn composer(&mut self, ui: &mut Ui, _session: &Session, can_edit: bool, has_document: bool) {
        let human = pcbcraft_chrome::automation::human_input(ui.ctx());
        let running = self.chat.state == State::Running;
        let can_send = has_document && can_edit && self.chat.state == State::Ready && !self.draft.trim().is_empty();
        let draft_id = egui::Id::unique("assistant_draft_input");
        let enter = can_send
            && human
            && ui.memory(|memory| memory.has_focus(draft_id))
            && ui.input_mut(|input| input.modifiers == egui::Modifiers::NONE && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        ScrollArea::vertical().id_salt("assistant_draft").max_height(96.0).auto_shrink([false, true]).show(ui, |ui| {
            edit_menu::draft(
                ui,
                draft_id,
                has_document,
                TextEdit::multiline(&mut self.draft)
                    .interactive(human)
                    .hint_text("Ask about the document or request a change…")
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .char_limit(8192),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if running {
                if pcbcraft_chrome::controls::button(ui, "Stop").clicked() {
                    self.chat.stop();
                }
                ui.spinner();
                // The header hides its status in a narrow panel; the time stays beside Stop.
                if let Some(elapsed) = self.chat.elapsed() {
                    chrome::meta(ui, &chrome::elapsed_label(elapsed));
                }
            } else if pcbcraft_chrome::controls::enabled_button(ui, can_send, "Send").on_hover_text("Send (Enter)").clicked() || enter {
                let text = self.draft.trim().to_owned();
                if self.chat.send(&text) {
                    self.draft.clear();
                }
            }
            if !has_document {
                ui.label(dim("Open or create a document to start."));
            } else if !self.chat.connected() {
                ui.label(dim("Connect an agent to start."));
            }
        });
    }
}

/// Ask an endpoint for its models and whether `entry`'s model answers, with its stored key.
fn test_endpoint(entry: &Entry, protocol: craft_agents::agents::Protocol) -> Result<String, String> {
    use craft_agents::{agents::Protocol, api_client};
    let key = if entry.key { host::endpoint_key(&entry.id, &entry.base_url)? } else { None };
    if entry.key && key.is_none() {
        return Err("No key is stored for this endpoint. Edit it to add one.".to_owned());
    }
    let http: craft_agents::backend::HttpFn = Arc::new(host::http);
    match protocol {
        Protocol::OpenAi => api_client::test_endpoint(&http, &entry.base_url, key.as_deref(), &entry.model),
        Protocol::Anthropic => api_client::test_anthropic_endpoint(&http, &entry.base_url, key.as_deref(), &entry.model),
    }
}

/// One dropdown of the agent's options, as wide as its label and longest value where the panel has
/// room. `rows` are (value, name, description) and `current` is the (value, name) in use. Hover text
/// carries the full setting and row names, which a narrow panel cuts off. Returns a clicked row's
/// value.
fn option_picker(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    label: &str,
    accessible_name: &str,
    current: (&str, &str),
    rows: &[(&str, &str, &str)],
) -> Option<String> {
    let (value, shown) = current;
    let text = format!("{label}: {shown}");
    let settings: Vec<_> = rows.iter().map(|(_, name, _)| format!("{label}: {name}")).collect();
    let mut picked = None;
    pcbcraft_chrome::controls::Choice::from_id_salt(id)
        .selected_text(text.as_str())
        .fit(ui, settings.iter().map(String::as_str))
        .show_ui(ui, |ui| {
            for (row, name, description) in rows {
                let hover = if description.is_empty() { (*name).to_owned() } else { format!("{name}\n{description}") };
                if ui.selectable_label(*row == value, *name).on_hover_text(hover).clicked() {
                    picked = Some((*row).to_owned());
                }
            }
        })
        .response
        .on_hover_text(text.as_str())
        .on_disabled_hover_text(text.as_str())
        .accessible_name(accessible_name);
    picked
}

/// One conversation item: the person's message, the agent's reply or thought, a tool call card,
/// its plan, or a notice.
fn conversation_item(ui: &mut Ui, item: &Item, agent: &str, active: bool) {
    match item {
        Item::User(text, at) => {
            let bubble = ui.scope(|ui| {
                chrome::user_bubble(ui, text, |ui| {
                    edit_menu::copy_button(ui, "Copy message", text);
                    chrome::meta(ui, &transcript::clock(*at));
                });
            });
            edit_menu::message(ui, &bubble.response, "Copy message", text);
        }
        Item::Agent { thought: false, text, parsed, cut, at } => {
            ui.horizontal(|ui| {
                ui.strong(agent);
                chrome::meta(ui, &transcript::clock(*at));
                edit_menu::copy_button(ui, "Copy reply", text);
            });
            let reply = ui.scope(|ui| chrome::prose(ui, |ui| markdown_view(ui, parsed.get_or_init(|| markdown::parse(text)))));
            edit_menu::message(ui, &reply.response, "Copy reply", text);
            if *cut {
                ui.label(dim("The rest of this reply was dropped: it passed 64 KiB."));
            }
        }
        Item::Agent { thought: true, text, .. } => {
            ui.label(dim(text.chars().take(MAX_TOOL_DETAIL).collect::<String>()));
        }
        Item::Tool { id, title, status, input, output } => {
            transcript::tool(ui, id, title, *status, input.as_ref(), output.as_deref(), active);
        }
        Item::Plan(entries) => {
            ui.strong("Plan");
            for (text, status) in entries {
                let mark = match status.as_str() {
                    "completed" => "[x]",
                    "in_progress" => "[>]",
                    _ => "[ ]",
                };
                ui.label(format!("{mark} {text}"));
            }
        }
        Item::Notice(text) | Item::Edit(text) => {
            ui.label(dim(text));
        }
        Item::Task { outcome, elapsed } => {
            chrome::meta(ui, &transcript::task_label(*outcome, *elapsed));
        }
    }
}

/// An agent's Markdown reply: paragraphs, headings, lists, quotes, code and links.
fn markdown_view(ui: &mut Ui, blocks: &[Block]) {
    for block in blocks {
        match block {
            Block::Paragraph(spans) => spans_view(ui, spans),
            Block::Heading { spans, .. } => {
                ui.strong(markdown::plain(spans));
            }
            Block::Code { text, .. } | Block::Pre(text) => {
                egui::Frame::group(ui.style()).show(ui, |ui| ui.monospace(text));
            }
            Block::List { ordered, start, items } => {
                for (index, item) in items.iter().enumerate() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(if *ordered { format!("{}.", start.saturating_add(index as u64)) } else { "•".to_owned() });
                        spans_view(ui, item);
                    });
                }
            }
            Block::Quote(spans) => {
                ui.label(dim(markdown::plain(spans)));
            }
            Block::Rule => {
                ui.separator();
            }
        }
    }
}

/// Inline Markdown in one wrapped line: bold, italic, code and links.
fn spans_view(ui: &mut Ui, spans: &[Span]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for span in spans {
            match span {
                Span::Text(text) => ui.label(text),
                Span::Bold(text) => ui.label(RichText::new(text).strong()),
                Span::Italic(text) => ui.label(RichText::new(text).italics()),
                Span::Code(text) => ui.label(RichText::new(text).code()),
                Span::Link { label, url } => ui.hyperlink_to(label, url),
            };
        }
    });
}

#[cfg(test)]
mod tests {
    use egui_kittest::{Harness, kittest::Queryable};

    use crate::{PcbApp, tests::click};

    use serde_json::json;

    use super::*;

    /// Moving, folding, or hiding the Assistant retains its draft and never starts an agent.
    #[test]
    fn assistant_window_actions_keep_the_conversation() -> Result<(), Box<dyn std::error::Error>> {
        let mut app = PcbApp::default().with_integrated_titlebar(true);
        app.session.apply("project.new", &json!({"name": "Assistant fixture"}))?;
        // Going through Home can need several preview frames before the editor settles.
        let mut harness = Harness::builder().with_max_steps(16).with_size(egui::vec2(1280.0, 800.0)).build_ui_state(|ui, app| app.frame(ui), app);
        harness.run();
        assert!(harness.query_by_label("Pop out Assistant").is_none());

        click(&mut harness, "Assistant");
        let original = harness.state().assistant.panel_rect.unwrap();
        harness.state_mut().assistant.draft = "Explain this schematic".to_owned();
        harness.run();
        let start = original.left_top() + egui::vec2(18.0, 25.0);
        let end = egui::pos2(80.0, start.y);
        harness.drag_at(start);
        harness.run();
        harness.hover_at(end);
        harness.run();
        harness.drop_at(end);
        harness.run();
        assert!(harness.state().assistant.dock.left);

        let panel = harness.state().assistant.panel_rect.unwrap();
        let start = panel.right_center();
        let end = start + egui::vec2(40.0, 0.0);
        harness.drag_at(start);
        harness.run();
        harness.hover_at(end);
        harness.run();
        harness.drop_at(end);
        harness.run();
        assert!(harness.state().assistant.panel_rect.unwrap().width() > panel.width());

        click(&mut harness, "Home");
        assert!(harness.state().home);
        assert!(harness.query_by_label("Pop out Assistant").is_none());
        click(&mut harness, "Assistant");
        assert!(!harness.state().home);
        assert_eq!(harness.state().assistant.draft, "Explain this schematic");

        click(&mut harness, "Pop out Assistant");
        assert!(harness.state().assistant.popped);
        click(&mut harness, "Dock Assistant");
        assert!(!harness.state().assistant.popped);
        click(&mut harness, "Minimize Assistant");
        click(&mut harness, "Expand Assistant");
        click(&mut harness, "Close Assistant");
        harness.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::A);
        harness.run();
        assert_eq!(harness.state().assistant.draft, "Explain this schematic");
        assert!(!harness.state().assistant.chat.connected());
        click(&mut harness, "New chat");
        click(&mut harness, "Keep chat");
        assert_eq!(harness.state().assistant.draft, "Explain this schematic");
        click(&mut harness, "New chat");
        click(&mut harness, "Start new chat");
        assert!(harness.state().assistant.draft.is_empty());

        let assistant = &harness.state().assistant;
        let saved = Assistant::from_setting(Some(&assistant.layout_setting()), None);
        assert_eq!(saved.dock.left, assistant.dock.left);
        assert_eq!(saved.dock.width, assistant.dock.width);
        assert_eq!(saved.visibility, Visibility::Hidden);
        Ok(())
    }

    /// Clicking the chat keeps canvas/search shortcuts with the Assistant while application shortcuts still work.
    #[test]
    fn assistant_focus_keeps_application_shortcuts_available() -> Result<(), Box<dyn std::error::Error>> {
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"name": "Assistant shortcut fixture"}))?;
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app| app.frame(ui), app);
        harness.run();
        harness.key_press(egui::Key::A);
        harness.run();
        harness.get_by_label("Close Parts Catalog");
        click(&mut harness, "Cancel");
        click(&mut harness, "Assistant");
        let point = harness.state().assistant.panel_rect.ok_or("Assistant panel is missing")?.center();
        harness.drag_at(point);
        harness.run();
        harness.drop_at(point);
        harness.run();
        assert!(harness.state().assistant.keyboard_active);
        harness.key_press(egui::Key::Escape);
        harness.run();
        assert!(!harness.state().parts.open);
        harness.key_press(egui::Key::A);
        harness.run();
        assert!(matches!(harness.state().dialog, crate::Dialog::None));
        assert!(!harness.state().parts.open, "Assistant focus must not open the catalog");
        assert!(harness.query_by_label("Search parts").is_none());
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
        harness.run();
        assert!(matches!(harness.state().dialog, crate::Dialog::Preferences(_)));
        Ok(())
    }

    /// #336: in the library workspaces, Assistant focus also leaves Preferences on Ctrl+,.
    #[test]
    fn library_assistant_focus_keeps_preferences_available() -> Result<(), Box<dyn std::error::Error>> {
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"name": "Library shortcut fixture"}))?;
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app| app.frame(ui), app);
        harness.run();
        for workspace in ["Symbol Editor", "Parts Library"] {
            click(&mut harness, "Choose workspace");
            click(&mut harness, workspace);
            click(&mut harness, "Assistant");
            let point = harness.state().assistant.panel_rect.ok_or("Assistant panel is missing")?.center();
            harness.drag_at(point);
            harness.run();
            harness.drop_at(point);
            harness.run();
            assert!(harness.state().assistant.keyboard_active, "{workspace}");
            harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
            harness.run();
            assert!(matches!(harness.state().dialog, crate::Dialog::Preferences(_)), "{workspace}");
            harness.state_mut().dialog = crate::Dialog::None;
            click(&mut harness, "Close Assistant");
        }
        Ok(())
    }
}

#[cfg(test)]
mod library_tests;

#[cfg(test)]
mod chat_tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
        thread,
        time::{Duration, Instant},
    };

    use craft_agents::{
        agents::{Entry, Kind},
        backend::{ChatBackend, Event, PermissionOption, PromptPart},
    };
    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_mcp::{Backend, live::Remote};
    use serde_json::{Value, json};

    use crate::PcbApp;

    /// Click `label` and draw a few frames: while a reply runs, its spinner keeps repainting, so
    /// the harness can't wait for the window to settle.
    fn click(harness: &mut Harness<'_, PcbApp>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    use super::*;

    /// What the scripted agent was told, and the events it will report next.
    #[derive(Default)]
    struct Script {
        events: VecDeque<Event>,
        prompts: Vec<String>,
        answers: Vec<(u64, Option<String>)>,
        shut_down: bool,
        models: Vec<String>,
        options: Vec<(String, String)>,
    }

    /// A backend that reports scripted events and records what the chat sends it.
    struct Fake(Arc<Mutex<Script>>);

    impl ChatBackend for Fake {
        fn poll(&mut self) -> Vec<Event> {
            self.0.lock().map(|mut script| script.events.drain(..).collect()).unwrap_or_default()
        }
        /// Record a text message the chat sent.
        fn prompt(&mut self, parts: &[PromptPart]) {
            if let (Ok(mut script), [PromptPart::Text(text)]) = (self.0.lock(), parts) {
                script.prompts.push(text.clone());
            }
        }
        fn cancel(&mut self) {}
        fn new_session(&mut self) {}
        /// Record the chat's answer to a permission question.
        fn answer_permission(&mut self, key: u64, option: Option<&str>) {
            if let Ok(mut script) = self.0.lock() {
                script.answers.push((key, option.map(str::to_owned)));
            }
        }
        fn authenticate(&mut self, _method: &str) {}
        /// Record a model the chat chose.
        fn set_model(&mut self, model: &str) {
            if let Ok(mut script) = self.0.lock() {
                script.models.push(model.to_owned());
            }
        }
        /// Record an option the chat set.
        fn set_config_option(&mut self, id: &str, value: &str) {
            if let Ok(mut script) = self.0.lock() {
                script.options.push((id.to_owned(), value.to_owned()));
            }
        }
        /// Record that the chat ended the agent.
        fn shutdown(&mut self, _wait: bool) {
            if let Ok(mut script) = self.0.lock() {
                script.shut_down = true;
            }
        }
    }

    fn entry() -> Entry {
        Entry {
            id: "fake".to_owned(),
            name: "Fake agent".to_owned(),
            kind: Kind::Acp,
            argv: vec!["fake".to_owned()],
            version: None,
            login: "",
            found: false,
            base_url: String::new(),
            model: String::new(),
            key: false,
            request_timeout_s: 60,
            reasoning_effort: String::new(),
            problem: None,
            install: "",
        }
    }

    fn option(id: &str, kind: &str) -> PermissionOption {
        PermissionOption { id: id.to_owned(), name: id.to_owned(), kind: kind.to_owned() }
    }

    // Isolate the process-wide logger and force tempdir creation to fail before bind.
    #[cfg(unix)]
    #[test]
    fn diagnostics_revoke_preview_before_assistant_workdir_failure() {
        const CHILD: &str = "PCBCRAFT_TEST_ASSISTANT_WORKDIR_FAILURE";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(CHILD, "1")
                .env("TMPDIR", "/dev/null")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let _guard = crate::diagnostics::start(None, None, None);
        let valid = crate::diagnostics::preview_validity();
        assert!(valid());
        let mut chat = Chat::default();
        chat.connect(&egui::Context::default(), entry());
        assert!(matches!(chat.state, State::Failed(ref msg) if msg.contains("working folder")));
        assert!(!valid());
    }

    #[test]
    fn diagnostics_restrict_history_for_chat_without_endpoint() {
        let mut app = PcbApp::default();
        app.assistant.chat.attach(Box::new(Fake(Arc::default())), entry());
        assert!(app.assistant.generation().is_none());
        assert!(app.assistant.connected());
        app.assistant.chat.disconnect();
        assert!(!app.assistant.connected());
    }

    /// The window, the scripted agent and the chat endpoint's port and token file.
    type Fixture = (Harness<'static, PcbApp>, Arc<Mutex<Script>>, (u16, std::path::PathBuf));

    /// A project with two wired resistors, the Assistant open and the scripted agent ready.
    fn harness_with_agent() -> Result<Fixture, Box<dyn std::error::Error>> {
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"name": "chat"}))?;
        for (x, revision) in [(0, 1), (20_000_000, 2)] {
            app.session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm": x, "y_nm": 0, "expected_revision": revision}))?;
        }
        app.session.apply(
            pcbcraft_engine::CONNECT_PINS,
            &json!({"from": {"symbol": "symbol-2", "terminal": "2"}, "to": {"symbol": "symbol-3", "terminal": "1"}, "expected_revision": 3}),
        )?;
        app.assistant.detection = Some(Default::default());
        let script = Arc::new(Mutex::new(Script::default()));
        // Ending the chat stops its endpoint, whose worker asks for one more repaint as it exits. That
        // can land in any frame, so leave room for frames beyond the default limit of four.
        let mut harness = Harness::builder().with_max_steps(16).with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app| app.frame(ui), app);
        harness.run();
        click(&mut harness, "Assistant");
        let ctx = harness.ctx.clone();
        let endpoint = harness.state_mut().assistant.chat.attach_with_endpoint(&ctx, Box::new(Fake(Arc::clone(&script))), entry());
        script.lock().map_err(|_| "poisoned")?.events.push_back(Event::Ready { agent: "Fake 1.0".to_owned(), images: false });
        harness.run();
        Ok((harness, script, endpoint))
    }

    /// The option controls are as wide as their text and wrap onto more rows inside the panel at
    /// every dock width. A name longer than the panel stays inside it, and choosing a row still
    /// sends that option's value.
    #[test]
    fn option_controls_fit_their_text_and_wrap() -> Result<(), Box<dyn std::error::Error>> {
        use craft_agents::acp::{ConfigChoice, ConfigOption};
        use egui::accesskit::Role;
        let (mut harness, script, _endpoint) = harness_with_agent()?;
        let choice =
            |value: &str, name: &str| ConfigChoice { value: value.into(), name: name.into(), description: String::new(), group: Default::default() };
        let option = |id: &str, name: &str, options: Vec<ConfigChoice>| ConfigOption {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            category: id.into(),
            current_value: options[0].value.clone(),
            options,
        };
        let long = "Extended reasoning model with a very long name that no docked panel can show on a single row of text at all";
        push(
            &script,
            Event::ConfigOptions(vec![
                option("model", "Model", vec![choice("large", "Large model"), choice("small", "Small model")]),
                option("speed", "Fast mode", vec![choice("off", "Off"), choice("on", "On")]),
                option("agent", "Agent", vec![choice("default", "Default agent"), choice("review", "Review")]),
                option("variant", "Variant", vec![choice("long", long)]),
            ]),
        );
        harness.run_steps(3);
        for width in [280.0, 360.0, 572.0] {
            harness.state_mut().assistant.dock.width = Some(width);
            harness.run_steps(4);
            let panel = harness.state().assistant.panel_rect.ok_or("Assistant panel is missing")?;
            let rects = ["Model", "Fast mode", "Agent", "Variant"].map(|name| harness.get_by_role_and_label(Role::ComboBox, name).rect());
            for rect in rects {
                assert!(rect.left() >= panel.left() && rect.right() <= panel.right(), "{width}: {rect:?} in {panel:?}");
            }
            for (rect, text) in rects.iter().zip(["Model: Large model", "Fast mode: Off", "Agent: Default agent"]) {
                let font = egui::TextStyle::Button.resolve(&harness.ctx.global_style());
                let needed = harness.ctx.fonts_mut(|fonts| fonts.layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE).size().x);
                assert!(rect.width() > needed, "{width}: {text} needs {needed}, has {}", rect.width());
            }
            assert!(rects[3].top() >= rects[0].bottom(), "{width}: the long setting has its own row, {rects:?}");
            assert_eq!(harness.get_by_role_and_label(Role::ComboBox, "Variant").value().as_deref(), Some(format!("Variant: {long}").as_str()));
        }
        // While a reply runs the controls are disabled, and hover still gives the full setting.
        open_turn(&mut harness);
        let variant = harness.get_by_role_and_label(Role::ComboBox, "Variant");
        assert!(egui_kittest::kittest::NodeT::accesskit_node(&variant).is_disabled());
        let center = variant.rect().center();
        harness.hover_at(center);
        harness.run_steps(60);
        assert!(harness.query_by_label(&format!("Variant: {long}")).is_some(), "the disabled setting has no hover text");
        push(&script, Event::TurnEnded { reason: "end_turn".into() });
        harness.run_steps(3);
        harness.get_by_role_and_label(Role::ComboBox, "Fast mode").click();
        harness.run_steps(3);
        click(&mut harness, "On");
        assert_eq!(script.lock().map_err(|_| "poisoned")?.options, [("speed".to_owned(), "on".to_owned())]);
        Ok(())
    }

    /// Send the scripted agent a message, so its tool calls may run as in a real reply.
    fn open_turn(harness: &mut Harness<'_, PcbApp>) {
        assert!(harness.state_mut().assistant.chat.send("Go ahead"));
        harness.run_steps(2);
    }

    /// Queue an event for the scripted agent to report on its next poll.
    fn push(script: &Arc<Mutex<Script>>, event: Event) {
        if let Ok(mut script) = script.lock() {
            script.events.push_back(event);
        }
    }

    /// Run `command` through the bridge while the window runs, retaining typed failures; when
    /// `answer` is given, press it once the approval card shows.
    fn call(
        harness: &mut Harness<'_, PcbApp>,
        endpoint: &(u16, std::path::PathBuf),
        command: &str,
        params: Value,
        answer: Option<&str>,
    ) -> Result<Value, pcbcraft_mcp::Failure> {
        bridge_call(harness, endpoint, "engine.execute", json!({"command": command, "params": params, "inspect": false}), answer)
    }

    fn bridge_call(
        harness: &mut Harness<'_, PcbApp>,
        endpoint: &(u16, std::path::PathBuf),
        method: &str,
        params: Value,
        answer: Option<&str>,
    ) -> Result<Value, pcbcraft_mcp::Failure> {
        thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let mut remote = Remote::from_token_file(endpoint.0, &endpoint.1)?.with_wait(30);
                remote.call(method, params)
            });
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut answered = answer.is_none();
            while !worker.is_finished() && Instant::now() < deadline {
                harness.run_steps(1);
                if !answered
                    && let Some(answer) = answer
                    && harness.query_by_label(answer).is_some()
                {
                    click(harness, answer);
                    answered = true;
                }
                thread::sleep(Duration::from_millis(2));
            }
            assert!(worker.is_finished(), "the chat endpoint did not answer {method}");
            // Draw what the answer changed, such as the edit's note.
            harness.run_steps(2);
            worker.join().unwrap_or_else(|_| Err("worker panicked".into()))
        })
    }

    #[test]
    fn minimized_assistant_tracks_the_turn() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, script, _endpoint) = harness_with_agent()?;
        open_turn(&mut h);
        h.get_by_label("Minimize Assistant").click();
        h.run_steps(4);
        h.get_by_label("Expand Assistant");
        h.get_by_label_contains("Working… ");
        h.state_mut().assistant.chat.stop();
        h.run_steps(3);
        h.get_by_label("Stopping…");
        push(&script, Event::TurnEnded { reason: "cancelled".into() });
        h.run();
        h.get_by_label("Ready");
        assert!(h.query_by_label_contains("Working…").is_none());
        click(&mut h, "Expand Assistant");
        h.get_by_label("Minimize Assistant");
        Ok(())
    }

    /// The text a Copy button put on the clipboard, drawing until the press lands.
    fn copied(harness: &mut Harness<'_, PcbApp>) -> Option<String> {
        (0..4).find_map(|_| {
            harness.step();
            harness.output().platform_output.commands.iter().find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
        })
    }

    /// Messages and replies offer a visible Copy that takes keyboard focus and works while the
    /// reply streams, taking the original text only. The status counts the task's time, and
    /// each task keeps how long it ran once it completes, is stopped or fails.
    #[test]
    fn messages_offer_copy_and_tasks_keep_their_duration() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, script, _endpoint) = harness_with_agent()?;
        open_turn(&mut h);
        h.get_by_label_contains("Working… ");
        let reply = "Use `R1`:\n\n```\nnet A\n```";
        push(&script, Event::Text { thought: false, text: reply.to_owned() });
        h.run_steps(3);
        h.get_by_label("Copy reply").focus();
        h.run_steps(2);
        assert!(egui_kittest::kittest::NodeT::accesskit_node(&h.get_by_label("Copy reply")).is_focused(), "Copy takes keyboard focus");
        h.get_by_label("Copy reply").click();
        assert_eq!(copied(&mut h).as_deref(), Some(reply), "a streaming reply is copied as written");
        h.get_by_label("Copy message").click();
        assert_eq!(copied(&mut h).as_deref(), Some("Go ahead"));

        push(&script, Event::TurnEnded { reason: "end_turn".to_owned() });
        h.run();
        h.get_by_label_contains("Completed in ");
        open_turn(&mut h);
        h.state_mut().assistant.chat.stop();
        h.run_steps(3);
        h.get_by_label_contains("Stopped after ");
        push(&script, Event::TurnEnded { reason: "cancelled".to_owned() });
        h.run();
        open_turn(&mut h);
        push(&script, Event::Exited { tail: Vec::new() });
        h.run();
        h.get_by_label_contains("Failed after ");
        assert_eq!(h.query_all_by_label_contains("Stopped after ").count(), 1, "a stopped task is timed once");
        Ok(())
    }

    /// Collapsing and reopening the panel leaves the task's start alone, and every message
    /// shows the local time it was sent or began.
    #[test]
    fn a_collapsed_assistant_keeps_counting_the_same_task() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, script, _endpoint) = harness_with_agent()?;
        open_turn(&mut h);
        push(&script, Event::Text { thought: false, text: "On it".to_owned() });
        h.run_steps(3);
        let times: Vec<_> = h
            .state()
            .assistant
            .chat
            .items
            .iter()
            .filter_map(|item| match item {
                Item::User(_, at) | Item::Agent { at, .. } => Some(transcript::clock(*at)),
                _ => None,
            })
            .collect();
        assert_eq!(times.len(), 2);
        for time in &times {
            assert!(h.query_all_by_label(time).count() >= 1, "{time} is shown");
        }
        h.state_mut().assistant.chat.task_started = Instant::now().checked_sub(Duration::from_secs(75));
        h.get_by_label("Minimize Assistant").click();
        h.run_steps(4);
        h.get_by_label_contains("Working… 1m ");
        click(&mut h, "Expand Assistant");
        h.get_by_label_contains("Working… 1m ");
        assert!(h.state().assistant.chat.elapsed().is_some_and(|elapsed| elapsed >= Duration::from_secs(75)));
        Ok(())
    }

    /// An approval asked for mid-task keeps the task's time on the minimized strip; once the
    /// task has ended, a remaining approval shows no time.
    #[test]
    fn a_waiting_approval_keeps_the_running_task_time() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, script, _endpoint) = harness_with_agent()?;
        open_turn(&mut h);
        h.state_mut().assistant.chat.task_started = Instant::now().checked_sub(Duration::from_secs(75));
        click(&mut h, "Minimize Assistant");
        push(
            &script,
            Event::Permission {
                key: 9,
                title: "Read agent notes".to_owned(),
                kind: Some("read".to_owned()),
                options: vec![option("yes", "allow_once"), option("no", "reject_once")],
            },
        );
        h.run_steps(4);
        h.get_by_label_contains("Needs approval · 1m ");
        push(&script, Event::TurnEnded { reason: "end_turn".into() });
        h.run_steps(4);
        h.get_by_label("Needs approval");
        Ok(())
    }

    #[test]
    fn minimized_assistant_shows_an_approval_after_the_turn_ends() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, script, _endpoint) = harness_with_agent()?;
        open_turn(&mut h);
        click(&mut h, "Minimize Assistant");
        push(
            &script,
            Event::Permission {
                key: 8,
                title: "Read agent notes".to_owned(),
                kind: Some("read".to_owned()),
                options: vec![option("yes", "allow_once"), option("no", "reject_once")],
            },
        );
        push(&script, Event::TurnEnded { reason: "end_turn".into() });
        h.run_steps(4);
        assert_eq!(h.state().assistant.chat.state, State::Ready);
        h.get_by_label("Needs approval");
        click(&mut h, "Expand Assistant");
        click(&mut h, "no");
        h.get_by_label("Ready");
        assert!(h.query_by_label("Needs approval").is_none());
        Ok(())
    }

    #[test]
    fn assistant_accepts_a_follow_up_while_the_render_pane_has_focus() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, script, _endpoint) = harness_with_agent()?;
        open_turn(&mut h);
        let ctx = h.ctx.clone();
        h.state_mut().place_render(&ctx, pcbcraft_chrome::workspace::Placement::Beside)?;
        h.run_steps(3);
        push(&script, Event::TurnEnded { reason: "end_turn".into() });
        h.state_mut().assistant.draft = "Show the bottom side".into();
        h.run_steps(4);
        assert!(h.state().views.active.render.is_some());
        click(&mut h, "Send");
        assert_eq!(script.lock().map_err(|_| "poisoned")?.prompts, ["Go ahead", "Show the bottom side"]);
        assert!(h.state().views.active.render.is_some());
        Ok(())
    }

    /// Replies stream into the conversation as Markdown; the agent's questions about PCBCraft's
    /// tools are allowed for it (the gate checks those calls), others wait for the person.
    #[test]
    fn the_chat_streams_replies_and_asks_only_about_the_agents_own_tools() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, script, _) = harness_with_agent()?;
        harness.get_by_label("Ready");
        harness.state_mut().assistant.draft = "Delete the wire".to_owned();
        harness.run();
        harness.get_by_label("Send").click();
        harness.run_steps(2);
        assert_eq!(script.lock().map_err(|_| "poisoned")?.prompts, ["Delete the wire"]);
        harness.get_by_label("Delete the wire");
        push(&script, Event::Text { thought: false, text: "Deleting **wire-4**".to_owned() });
        push(
            &script,
            Event::Permission {
                key: 7,
                title: format!("mcp__{}__execute", craft_agents::acp::bridge_name("0123456789ab")),
                kind: Some("other".to_owned()),
                options: vec![option("ok", "allow_once"), option("no", "reject_once")],
            },
        );
        push(
            &script,
            Event::Permission {
                key: 8,
                title: "Run rm -rf".to_owned(),
                kind: Some("execute".to_owned()),
                options: vec![option("ok", "allow_once"), option("no", "reject_once")],
            },
        );
        harness.run_steps(2);
        harness.get_by_label("wire-4");
        assert_eq!(script.lock().map_err(|_| "poisoned")?.answers, [(7, Some("ok".to_owned()))]);
        harness.get_by_label("Run rm -rf");
        harness.get_by_label("no").click();
        harness.run_steps(2);
        assert_eq!(script.lock().map_err(|_| "poisoned")?.answers.last(), Some(&(8, Some("no".to_owned()))));
        push(&script, Event::TurnEnded { reason: "end_turn".to_owned() });
        harness.run();
        assert_eq!(harness.state().assistant.chat.state, State::Ready);
        Ok(())
    }

    /// A held tool call nobody answers is declined before any connection gives up: the agent
    /// hears that the command did not run, the card goes and nothing changes.
    #[test]
    fn an_unanswered_tool_call_is_declined_with_an_answer() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, _script, endpoint) = harness_with_agent()?;
        open_turn(&mut harness);
        let unsaved = harness.state().files.dirty(&harness.state().session);
        let result = thread::scope(|scope| {
            let request = json!({"command": "file.save", "params": {}, "inspect": false});
            let endpoint = &endpoint;
            let worker = scope.spawn(move || {
                let mut remote = Remote::from_token_file(endpoint.0, &endpoint.1)?.with_wait(30);
                remote.call("engine.execute", request)
            });
            let deadline = Instant::now() + Duration::from_secs(10);
            while !worker.is_finished() && Instant::now() < deadline {
                harness.run_steps(1);
                if let Some(approval) = harness.state_mut().assistant.chat.approvals.first_mut()
                    && let Some(long_ago) = Instant::now().checked_sub(Duration::from_secs(craft_agents::acp::APPROVAL_WAIT_S + 1))
                {
                    approval.since = long_ago;
                }
                thread::sleep(Duration::from_millis(2));
            }
            worker.join().unwrap_or_else(|_| Err("worker panicked".into()))
        });
        let error = result.err().ok_or("the unanswered save ran")?;
        assert!(error.message().contains("`file.save` was not run"), "{error}");
        assert_eq!(error.code(), "cancelled");
        assert!(harness.state().assistant.chat.approvals.is_empty());
        harness.get_by_label("`file.save` waited 4 minutes without an answer and was declined.");
        assert_eq!(harness.state().files.dirty(&harness.state().session), unsaved);
        Ok(())
    }

    /// Tool calls run only while a message is answered: after Stop, or once a new chat starts
    /// (as a project switch does), a call still on its way is refused and changes nothing.
    #[test]
    fn calls_after_stop_or_a_new_chat_do_not_run() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, script, endpoint) = harness_with_agent()?;
        let revision = harness.state().session.revision();
        let delete = json!({"wire": "wire-4", "expected_revision": revision});
        let idle = call(&mut harness, &endpoint, pcbcraft_engine::DELETE_WIRE, delete.clone(), None).unwrap_err();
        assert_eq!(idle.code(), "cancelled");
        assert!(idle.message().contains("did not run"), "no reply was asked for: {idle}");

        open_turn(&mut harness);
        harness.state_mut().assistant.chat.stop();
        let stopped = call(&mut harness, &endpoint, pcbcraft_engine::DELETE_WIRE, delete.clone(), None).unwrap_err();
        assert_eq!(stopped.code(), "cancelled");
        assert!(stopped.message().contains("`schematic.delete_wire` did not run"), "{stopped}");
        let inspected = call(&mut harness, &endpoint, "view.fit", json!({"view": 0}), None).unwrap_err();
        assert_eq!(inspected.code(), "cancelled");
        assert!(inspected.message().contains("did not run"), "window commands are refused too: {inspected}");

        push(&script, Event::TurnEnded { reason: "cancelled".to_owned() });
        harness.run_steps(2);
        open_turn(&mut harness);
        assert!(harness.state().assistant.chat.turn_open());
        harness.state_mut().assistant.new_chat();
        let reset = call(&mut harness, &endpoint, pcbcraft_engine::DELETE_WIRE, delete, None).unwrap_err();
        assert_eq!(reset.code(), "cancelled");
        assert!(reset.message().contains("did not run"), "{reset}");
        assert_eq!(harness.state().session.revision(), revision);
        Ok(())
    }

    /// Ending the reply releases even an uncollected design check. A later reply may start its
    /// own check, but cannot collect the previous reply's report.
    #[test]
    fn design_check_tickets_retire_when_the_assistant_turn_ends() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, script, endpoint) = harness_with_agent()?;
        let session = &mut harness.state_mut().session;
        session.apply("pcb.create_board", &json!({"expected_revision":session.revision()}))?;
        let revision = session.revision();
        let snapshot = session.snapshot().ok_or("missing project")?;
        let inspected = session.inspect();
        let method = pcbcraft_mcp::design_check::METHOD;
        open_turn(&mut harness);
        for reason in ["cancelled", "end_turn"] {
            let started = bridge_call(&mut harness, &endpoint, method, json!({"action":"start"}), None)?;
            assert_eq!(started["state"], "running");
            let poll = json!({"action":"poll","job":started["job"].as_str().ok_or("missing ticket")?});
            if reason == "cancelled" {
                harness.state_mut().assistant.chat.stop();
                harness.run_steps(4);
                assert!(harness.state().remote_check.idle());
            }
            push(&script, Event::TurnEnded { reason: reason.to_owned() });
            harness.run_steps(4);
            assert!(harness.state().remote_check.idle());
            assert_eq!(bridge_call(&mut harness, &endpoint, method, poll.clone(), None).unwrap_err().code(), "cancelled");
            open_turn(&mut harness);
            assert_eq!(bridge_call(&mut harness, &endpoint, method, poll, None).unwrap_err().code(), "not_found");
        }
        let session = &harness.state().session;
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().ok_or("missing project after check")?));
        assert_eq!(session.inspect(), inspected);
        Ok(())
    }

    /// A request that reached the endpoint before Stop doesn't run in the next reply, even when
    /// the person sends a new message before the window serves it: each reply has a generation
    /// of its own, checked right before a request runs.
    #[test]
    fn a_request_from_a_stopped_reply_does_not_run_in_the_next() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, _script, endpoint) = harness_with_agent()?;
        let revision = harness.state().session.revision();
        open_turn(&mut harness);
        harness.state_mut().assistant.chat.stop();
        let result = thread::scope(|scope| {
            let request =
                json!({"command": pcbcraft_engine::DELETE_WIRE, "params": {"wire": "wire-4", "expected_revision": revision}, "inspect": false});
            let endpoint = &endpoint;
            let worker = scope.spawn(move || {
                let mut remote = Remote::from_token_file(endpoint.0, &endpoint.1)?.with_wait(30);
                remote.call("engine.execute", request)
            });
            // Let it reach the endpoint's queue while no frame serves it, then start a new reply.
            thread::sleep(Duration::from_millis(500));
            harness.state_mut().assistant.chat.state = State::Ready;
            assert!(harness.state_mut().assistant.chat.send("Try again"));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !worker.is_finished() && Instant::now() < deadline {
                harness.run_steps(1);
                thread::sleep(Duration::from_millis(2));
            }
            worker.join().unwrap_or_else(|_| Err("worker panicked".into()))
        });
        let error = result.err().ok_or("the stopped reply's edit ran in the next one")?;
        assert!(error.message().contains("did not run"), "{error}");
        assert_eq!(error.code(), "cancelled");
        assert_eq!(harness.state().session.revision(), revision);
        Ok(())
    }

    /// Only this chat's bridge, by its random name, gets the agent's permission questions
    /// answered for it; a server under the old fixed name is asked about like any other tool.
    #[test]
    fn only_this_chats_bridge_is_allowed_without_asking() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, script, _) = harness_with_agent()?;
        harness.state_mut().assistant.settings.agents.ai_permissions = craft_agents::agents::Mode::Ask;
        let ask = |key, title: String| Event::Permission {
            key,
            title,
            kind: Some("other".to_owned()),
            options: vec![option("ok", "allow_once"), option("no", "reject_once")],
        };
        let ours = format!("mcp__{}__execute", craft_agents::acp::bridge_name("0123456789ab"));
        push(&script, ask(1, ours.clone()));
        push(&script, ask(2, "mcp__pcbcraft-app__execute".to_owned()));
        harness.run();
        assert_eq!(script.lock().map_err(|_| "poisoned")?.answers, [(1, Some("ok".to_owned()))]);
        harness.get_by_label("mcp__pcbcraft-app__execute");

        // The person can choose to confirm the agent's requests for PCBCraft's tools too.
        harness.state_mut().assistant.settings.agents.auto_approve_bridge = false;
        push(&script, ask(3, ours.clone()));
        harness.run();
        assert_eq!(script.lock().map_err(|_| "poisoned")?.answers.len(), 1, "nothing more was answered for the person");
        harness.get_by_label(&ours);
        Ok(())
    }

    /// An endpoint reports Ready before it lists its models; the model chosen last time is still
    /// sent once the list arrives, and only once.
    #[test]
    fn the_saved_model_is_restored_when_the_list_arrives_after_ready() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, script, _) = harness_with_agent()?;
        harness.state_mut().assistant.settings.agents.agent_models.insert("fake".to_owned(), "large".to_owned());
        harness.state_mut().assistant.model_restored = false;
        harness.run();
        assert!(script.lock().map_err(|_| "poisoned")?.models.is_empty(), "nothing to restore before the list");
        let model = |id: &str| craft_agents::acp::ModelInfo { id: id.to_owned(), name: id.to_owned(), description: String::new() };
        push(&script, Event::Models { current: "small".to_owned(), available: vec![model("small"), model("large")] });
        harness.run();
        push(&script, Event::Models { current: "small".to_owned(), available: Vec::new() });
        harness.run();
        assert_eq!(script.lock().map_err(|_| "poisoned")?.models, ["large"]);
        Ok(())
    }

    /// Signing in from a terminal happens outside the chat, so the sign-in state offers Retry.
    #[test]
    fn the_sign_in_state_offers_retry() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, script, _) = harness_with_agent()?;
        push(&script, Event::AuthRequired { methods: Vec::new() });
        harness.run();
        harness.get_by_label("Sign in to continue.");
        harness.get_by_label("Retry");
        Ok(())
    }

    /// An agent that refuses the session but keeps running is ended, so the panel offers Retry
    /// with the reason instead of Disconnect.
    #[test]
    fn a_refused_session_offers_retry_while_the_agent_still_runs() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, script, _) = harness_with_agent()?;
        harness.state_mut().assistant.chat.state = State::Connecting;
        push(&script, Event::SetupFailed("no workspace".to_owned()));
        push(&script, Event::Text { thought: false, text: "late".to_owned() });
        harness.run();
        assert!(script.lock().map_err(|_| "poisoned")?.shut_down, "the agent is ended");
        assert!(!harness.state().assistant.chat.connected());
        assert_eq!(harness.state().assistant.chat.state, State::Failed("The agent could not start a session: no workspace".to_owned()));
        harness.get_by_label("Retry");
        assert!(harness.query_by_label("Disconnect").is_none());
        assert!(harness.query_by_label("late").is_none(), "nothing from the ended agent is shown");
        Ok(())
    }

    /// Under Edits a project edit shares undo; denying a save reports denied without an edit.
    /// Under Ask a view command waits for Allow, and Always allow is remembered.
    #[test]
    fn the_gate_reports_denied_and_remembers_allowed_tool_calls() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, _script, endpoint) = harness_with_agent()?;
        open_turn(&mut harness);
        let revision = harness.state().session.revision();
        let deleted = call(&mut harness, &endpoint, pcbcraft_engine::DELETE_WIRE, json!({"wire": "wire-4", "expected_revision": revision}), None)?;
        assert_eq!(deleted["revision"], revision + 1);
        harness.get_by_label("Edited: Delete Wire. Undo reverts it.");
        click(&mut harness, "Undo");
        assert_eq!(harness.state().session.project().map(|project| project.wires().len()), Some(1));

        let before_denial = harness.state().session.inspect();
        let denied = call(&mut harness, &endpoint, "file.save", json!({}), Some("Deny")).unwrap_err();
        assert_eq!(denied.code(), "denied");
        assert!(denied.message().contains("denied `file.save`"), "{denied}");
        assert_eq!(harness.state().session.inspect(), before_denial);
        assert!(harness.state().assistant.chat.approvals.is_empty());

        harness.state_mut().assistant.settings.agents.ai_permissions = craft_agents::agents::Mode::Ask;
        let fit = json!({"view": 0});
        call(&mut harness, &endpoint, "view.fit", fit.clone(), Some("Allow"))?;
        call(&mut harness, &endpoint, "view.fit", fit.clone(), Some("Always allow"))?;
        assert!(harness.state().assistant.always_allowed("view.fit"));
        call(&mut harness, &endpoint, "view.fit", fit, None)?;
        let inspected = call(&mut harness, &endpoint, "edit.undo", Value::Null, Some("Allow"));
        if let Err(error) = inspected {
            assert_eq!(error.code(), "unavailable");
            assert!(error.message().contains("nothing to undo"), "{error}");
        }
        Ok(())
    }

    /// Under Ask, a remembered "Always allow" for `part_groups.remove` still prompts before
    /// rebinding memberships to another group; Allow covers only that request, while Always allow
    /// on rebind remembers the distinct rebind scope without auto-allowing plain removal.
    #[test]
    fn remembered_part_group_removal_still_asks_before_rebinding() -> Result<(), Box<dyn std::error::Error>> {
        use chat::PART_GROUP_REBIND_APPROVAL;
        use pcbcraft_engine::part_groups::{CREATE, INSPECT, INSPECT_GROUPS, REMOVE, SET_GROUPS};

        let (mut harness, _script, endpoint) = harness_with_agent()?;
        open_turn(&mut harness);

        let create_group = |harness: &mut Harness<'_, PcbApp>, name: &str| -> Result<String, Box<dyn std::error::Error>> {
            let rev = harness.state().session.revision();
            harness.state_mut().session.apply(CREATE, &json!({"name": name, "expected_revision": rev}))?;
            let report = harness.state_mut().session.execute(INSPECT, &json!({}))?;
            let id = report["part_groups"]["groups"]
                .as_array()
                .and_then(|groups| groups.iter().rev().find(|g| g["name"] == name))
                .and_then(|group| group["id"].as_str())
                .ok_or("created group missing")?
                .to_owned();
            Ok(id)
        };

        let empty_a = create_group(&mut harness, "Empty A")?;
        let empty_b = create_group(&mut harness, "Empty B")?;
        let source_a = create_group(&mut harness, "Source A")?;
        let source_b = create_group(&mut harness, "Source B")?;
        let source_c = create_group(&mut harness, "Source C")?;
        let dest = create_group(&mut harness, "Dest")?;

        let part = harness.state().session.project().ok_or("project")?.part_instance_addresses().next().ok_or("part instance")?;
        let rev = harness.state().session.revision();
        harness
            .state_mut()
            .session
            .apply(SET_GROUPS, &json!({"part_instance": part, "groups": [source_a, source_b, source_c], "expected_revision": rev}))?;
        harness.run_steps(2);

        harness.state_mut().assistant.settings.agents.ai_permissions = craft_agents::agents::Mode::Ask;

        // Grant "Always allow" for plain `part_groups.remove` (no rebind).
        let rev = harness.state().session.revision();
        call(&mut harness, &endpoint, REMOVE, json!({"group": empty_a, "expected_revision": rev}), Some("Always allow"))?;
        assert!(harness.state().assistant.always_allowed(REMOVE));
        assert!(!harness.state().assistant.always_allowed(PART_GROUP_REBIND_APPROVAL));

        // A read-only dry_run preview (even with `rebind`) stays covered by plain removal and does not edit.
        let rev = harness.state().session.revision();
        let preview_params = json!({"group": source_a, "rebind": dest, "dry_run": true, "expected_revision": rev});
        let preview = call(&mut harness, &endpoint, REMOVE, preview_params, None)?;
        assert_eq!(preview["revision"], rev);
        assert_eq!(harness.state().session.revision(), rev);

        // A real rebind must still prompt despite the remembered plain removal grant; denying leaves state unchanged.
        let before = harness.state().session.inspect();
        let denied = thread::scope(|scope| {
            let request = json!({"command": REMOVE, "params": {"group": source_a, "rebind": dest, "expected_revision": rev}, "inspect": false});
            let endpoint = &endpoint;
            let worker = scope.spawn(move || {
                let mut remote = Remote::from_token_file(endpoint.0, &endpoint.1)?.with_wait(30);
                remote.call("engine.execute", request)
            });
            let deadline = Instant::now() + Duration::from_secs(10);
            while harness.state().assistant.chat.approvals.is_empty() && Instant::now() < deadline {
                harness.run_steps(1);
                thread::sleep(Duration::from_millis(2));
            }
            harness.run_steps(2);
            harness.get_by_label("Allow `part_groups.remove` (rebind members)?");
            click(&mut harness, "Deny");
            while !worker.is_finished() && Instant::now() < deadline {
                harness.run_steps(1);
                thread::sleep(Duration::from_millis(2));
            }
            harness.run_steps(2);
            worker.join().unwrap_or_else(|_| Err("worker panicked".into()))
        })
        .unwrap_err();
        assert_eq!(denied.code(), "denied");
        assert_eq!(harness.state().session.inspect(), before);
        assert!(!harness.state().assistant.always_allowed(PART_GROUP_REBIND_APPROVAL));

        // One-time "Allow" executes that exact rebind through the background worker without remembering the rebind scope.
        let rev = harness.state().session.revision();
        let rebound_a = call(&mut harness, &endpoint, REMOVE, json!({"group": source_a, "rebind": dest, "expected_revision": rev}), Some("Allow"))?;
        assert_eq!(rebound_a["revision"], rev + 1);
        assert!(!harness.state().assistant.always_allowed(PART_GROUP_REBIND_APPROVAL));

        // Because Allow was one-time, the next rebind still prompts; "Always allow" remembers only the rebind scope.
        let rev = harness.state().session.revision();
        let rebind_b = json!({"group": source_b, "rebind": dest, "expected_revision": rev});
        let rebound_b = call(&mut harness, &endpoint, REMOVE, rebind_b, Some("Always allow"))?;
        assert_eq!(rebound_b["revision"], rev + 1);
        assert!(harness.state().assistant.always_allowed(PART_GROUP_REBIND_APPROVAL));

        // Subsequent rebinds run without prompting.
        let rev = harness.state().session.revision();
        let rebound_c = call(&mut harness, &endpoint, REMOVE, json!({"group": source_c, "rebind": dest, "expected_revision": rev}), None)?;
        assert_eq!(rebound_c["revision"], rev + 1);

        // All three source groups were removed and every membership moved to `dest`.
        let groups_report = harness.state_mut().session.execute(INSPECT_GROUPS, &json!({"part_instance": part}))?;
        assert_eq!(groups_report["part_instance_memberships"], json!([{"part_instance": part, "groups": [dest]}]));

        // Saved settings round-trip both remembered scopes.
        let saved = serde_json::to_string(&harness.state().assistant.settings)?;
        let reloaded = Settings::load(Some(&saved));
        assert!(agents::always_allowed(&reloaded.agents, "fake", REMOVE));
        assert!(agents::always_allowed(&reloaded.agents, "fake", PART_GROUP_REBIND_APPROVAL));

        // Having only the rebind scope remembered still asks for plain removal.
        if let Some(list) = harness.state_mut().assistant.settings.agents.agent_always_allow.get_mut("fake") {
            list.retain(|scope| scope != REMOVE);
        }
        assert!(!harness.state().assistant.always_allowed(REMOVE));
        assert!(harness.state().assistant.always_allowed(PART_GROUP_REBIND_APPROVAL));
        let rev = harness.state().session.revision();
        let denied_plain = call(&mut harness, &endpoint, REMOVE, json!({"group": empty_b, "expected_revision": rev}), Some("Deny")).unwrap_err();
        assert_eq!(denied_plain.code(), "denied");
        assert_eq!(harness.state().session.revision(), rev);
        Ok(())
    }

    /// Synthetic coordinate clicks and focused-key activation cannot answer or remember a held
    /// tool request; an ordinary human answer still releases it through the existing gate.
    #[test]
    fn synthetic_input_cannot_grant_or_remember_tool_approval() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, _script, endpoint) = harness_with_agent()?;
        open_turn(&mut h);
        h.state_mut().assistant.settings.agents.ai_permissions = craft_agents::agents::Mode::Ask;
        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let mut remote = Remote::from_token_file(endpoint.0, &endpoint.1).unwrap().with_wait(10);
                remote.call("engine.execute", json!({"command":"view.fit","params":{"view":0}}))
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while h.state().assistant.chat.approvals.is_empty() && Instant::now() < deadline {
                h.run_steps(1);
                thread::sleep(Duration::from_millis(2));
            }
            h.run_steps(2);
            for label in ["Allow", "Always allow"] {
                let at = h.get_by_label(label).rect().center();
                pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, true);
                h.input_mut().events.extend([
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
                    egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
                ]);
                h.step();
                assert_eq!(h.state().assistant.chat.approvals.len(), 1);
                assert!(!h.state().assistant.always_allowed("view.fit"));
                assert!(!worker.is_finished());
                pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, false);
                h.run_steps(2);
            }
            h.get_by_label("Always allow").focus();
            h.run_steps(2);
            pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, true);
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
            assert_eq!(h.state().assistant.chat.approvals.len(), 1);
            assert!(!h.state().assistant.always_allowed("view.fit"));
            pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, false);
            h.run_steps(2);
            h.get_by_label("Always allow").click();
            h.run_steps(2);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !worker.is_finished() && Instant::now() < deadline {
                h.step();
                thread::sleep(Duration::from_millis(2));
            }
            assert!(worker.join().unwrap().is_ok());
        });
        assert!(h.state().assistant.always_allowed("view.fit"));
        Ok(())
    }

    /// Agent-provided approval options use the same human-consent boundary as held MCP calls.
    #[test]
    fn synthetic_input_cannot_answer_an_agent_permission_question() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, script, _endpoint) = harness_with_agent()?;
        open_turn(&mut h);
        push(
            &script,
            Event::Permission {
                key: 42,
                title: "Run fixture operation".into(),
                kind: Some("execute".into()),
                options: vec![option("approve-once", "allow_once"), option("reject-once", "reject_once")],
            },
        );
        h.run_steps(2);
        h.get_by_label("approve-once").focus();
        h.run_steps(2);
        pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, true);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().assistant.chat.approvals.len(), 1);
        assert!(script.lock().map_err(|_| "poisoned")?.answers.is_empty());
        pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, false);
        h.run_steps(2);
        h.get_by_label("approve-once").click();
        h.run_steps(2);
        assert_eq!(script.lock().map_err(|_| "poisoned")?.answers, [(42, Some("approve-once".to_owned()))]);
        Ok(())
    }

    /// A focused draft survives synthetic Enter without a prompt, message or turn; ordinary
    /// Enter still sends it through the existing chat path.
    #[test]
    fn synthetic_enter_cannot_send_a_focused_assistant_draft() -> Result<(), Box<dyn std::error::Error>> {
        let (mut h, script, _endpoint) = harness_with_agent()?;
        let draft = "Explain this unsent draft";
        h.state_mut().assistant.draft = draft.to_owned();
        h.run();
        let items = h.state().assistant.chat.items.len();
        let generation = h.state().assistant.generation();
        let draft_id = egui::Id::unique("assistant_draft_input");
        h.ctx.memory_mut(|memory| memory.request_focus(draft_id));
        pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, true);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert!(script.lock().map_err(|_| "poisoned")?.prompts.is_empty());
        assert_eq!(h.state().assistant.draft, draft);
        assert_eq!(h.state().assistant.chat.items.len(), items);
        assert_eq!(h.state().assistant.generation(), generation);
        assert!(!h.state().assistant.turn_open());
        pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, false);
        h.run();
        h.ctx.memory_mut(|memory| memory.request_focus(draft_id));
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(script.lock().map_err(|_| "poisoned")?.prompts, [draft]);
        assert!(h.state().assistant.draft.is_empty());
        assert!(h.state().assistant.turn_open());
        Ok(())
    }

    /// Each request's first line and body, in order.
    type Seen = Arc<Mutex<Vec<(String, String)>>>;

    /// Serve `replies` as an OpenAI-compatible endpoint on this computer, one connection each,
    /// recording each request's first line and body.
    fn endpoint(replies: Vec<Value>) -> Result<(u16, Seen), std::io::Error> {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        thread::spawn(move || {
            let mut replies = replies.into_iter();
            for stream in listener.incoming().map_while(Result::ok) {
                let mut reader = BufReader::new(stream);
                let (mut first, mut length) = (String::new(), 0);
                if reader.read_line(&mut first).is_err() {
                    continue;
                }
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                if let Ok(mut seen) = record.lock() {
                    seen.push((first.trim().to_owned(), String::from_utf8_lossy(&body).into_owned()));
                }
                let answer = replies.next().unwrap_or_else(|| json!({"error": {"message": "no more replies"}})).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = reader.get_mut().write_all(response.as_bytes());
            }
        });
        Ok((port, seen))
    }

    /// A model endpoint on this computer connects through the desktop's HTTP client: its models
    /// are listed, a message goes to its chat completions and the reply streams into the chat.
    #[test]
    fn a_model_endpoint_answers_through_the_desktop_http_client() -> Result<(), Box<dyn std::error::Error>> {
        let (port, seen) = endpoint(vec![
            json!({"data": [{"id": "test-model"}, {"id": "other-model"}]}),
            json!({"choices": [{"message": {"role": "assistant", "content": "Hello from **the endpoint**"}, "finish_reason": "stop"}]}),
        ])?;
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"name": "endpoint"}))?;
        app.assistant.detection = Some(Default::default());
        app.assistant.settings.agents.agents.push(craft_agents::agents::AgentConfig {
            id: "api-1".to_owned(),
            name: "Local model".to_owned(),
            kind: Kind::Api,
            base_url: format!("http://127.0.0.1:{port}/v1"),
            model: "test-model".to_owned(),
            request_timeout_s: 30,
            ..Default::default()
        });
        let mut harness = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app| app.frame(ui), app);
        harness.run();
        click(&mut harness, "Assistant");
        assert_eq!(harness.state().assistant.current().map(|agent| agent.name), Some("Local model".to_owned()));
        click(&mut harness, "Connect");
        let wait = |harness: &mut Harness<'_, PcbApp>, done: &dyn Fn(&PcbApp) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(harness.state()) && Instant::now() < deadline {
                harness.step();
                thread::sleep(Duration::from_millis(5));
            }
            assert!(done(harness.state()), "{:?}", harness.state().assistant.chat);
        };
        wait(&mut harness, &|app| {
            app.assistant.chat.state == State::Ready && app.assistant.chat.models.as_ref().is_some_and(|(_, models)| models.len() == 2)
        });
        assert!(harness.state_mut().assistant.chat.send("hi"));
        wait(&mut harness, &|app| app.assistant.chat.state == State::Ready);
        harness.run_steps(2);
        harness.get_by_label("the endpoint");
        let seen = seen.lock().map_err(|_| "poisoned")?.clone();
        assert_eq!(seen[0].0, "GET /v1/models HTTP/1.1");
        assert_eq!(seen[1].0, "POST /v1/chat/completions HTTP/1.1");
        let body: Value = serde_json::from_str(&seen[1].1)?;
        assert_eq!(body["model"], "test-model");
        assert!(body["messages"].as_array().is_some_and(|messages| messages.iter().any(|message| message["content"] == "hi")), "{body}");

        // Disconnecting removes the agent's working folder once the tools bridge has ended (#218;
        // cargo puts `pcbcraft-cli` on PATH for tests when it is built, so the bridge runs then).
        let workdir = harness.state().assistant.chat.workdir_path().ok_or("connected chats have a working folder")?;
        harness.state_mut().assistant.chat.disconnect();
        let deadline = Instant::now() + chat::WORKDIR_RELEASE_LIMIT;
        while workdir.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!workdir.exists(), "{} was left behind", workdir.display());
        Ok(())
    }

    /// Under the default Auto-allow project edits mode, `app.preview_step` waits for human
    /// approval before touching any host file, while read-only `app.inspect_step` runs without
    /// asking and tracks an approved STEP import to completion.
    #[test]
    fn preview_step_waits_for_approval_under_default_edits_mode_while_inspect_step_runs() -> Result<(), Box<dyn std::error::Error>> {
        let (mut harness, _script, endpoint) = harness_with_agent()?;
        assert_eq!(harness.state().assistant.settings.agents.ai_permissions, craft_agents::agents::Mode::Edits);
        {
            let session = &mut harness.state_mut().session;
            session.apply("pcb.create_board", &json!({"expected_revision": session.revision()}))?;
            session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": session.revision()}))?;
            let project = session.project().ok_or("project")?;
            let board = project.board_view(project.board_target().ok_or("board")?).ok_or("board view")?;
            let outline_layer = board
                .layers()
                .into_iter()
                .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
                .ok_or("outline layer")?
                .id;
            let points = [[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]
                .into_iter()
                .map(|[x_nm, y_nm]| json!({"x_nm": x_nm, "y_nm": y_nm}))
                .collect::<Vec<_>>();
            session.apply(
                pcbcraft_engine::ADD_DRAWING,
                &json!({"layer": outline_layer, "points": points, "closed": true, "stroke_nm": 250_000, "expected_revision": session.revision()}),
            )?;
        }
        let ctx = harness.ctx.clone();
        harness.state_mut().place_render(&ctx, pcbcraft_chrome::workspace::Placement::Beside)?;
        let view = harness.state().views.active.id().0;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let inspection = crate::window_commands::inspect_editor(harness.state());
            let ready = inspection["views"]
                .as_array()
                .and_then(|views| views.iter().find(|entry| entry["id"] == view))
                .is_some_and(|entry| entry["render"]["status"] == "ready");
            if ready {
                break;
            }
            assert!(Instant::now() < deadline, "3D render preview did not become ready");
            harness.step();
            thread::sleep(Duration::from_millis(5));
        }

        let dir = tempfile::tempdir()?;
        let step_path = dir.path().join("enclosure.step");
        let body = pcbcraft_geometry::Body::cuboid("Enclosure", [0, 0, 0], [10_000_000, 10_000_000, 5_000_000])?;
        std::fs::write(&step_path, pcbcraft_geometry::write_step("Enclosure", &[body])?)?;
        let text_path = dir.path().join("secret.txt");
        std::fs::write(&text_path, b"not a STEP file")?;

        open_turn(&mut harness);

        // Read-only `app.inspect_step` runs without prompting under default Edits mode.
        let initial = call(&mut harness, &endpoint, "app.inspect_step", json!({"view": view}), None)?;
        assert_eq!(initial["step_reference"]["view"], view);
        assert_eq!(initial["step_reference"]["pending"], false);
        assert!(initial["step_reference"]["request_id"].is_null());

        // Under default Edits mode, `app.preview_step` waits for approval; Deny refuses before
        // any file access or worker launch. A >300-character path stays complete in the card so
        // the person sees the exact file PCBCraft will read, not a truncated prefix.
        let mut long_step_path = dir.path().to_path_buf();
        for i in 0..16 {
            long_step_path.push(format!("mechanical_enclosure_segment_{i:02}_0123456789abcdef0123456789abcdef"));
        }
        long_step_path.push("distinct_enclosure_tail.step");
        let long_step_str = long_step_path.to_string_lossy().into_owned();
        assert!(long_step_str.chars().count() > 1000, "path should exceed both 300-char cap and scroll threshold: {long_step_str}");

        let denied = thread::scope(|scope| {
            let request = json!({"command": "app.preview_step", "params": {"view": view, "path": &long_step_str, "y_up": true}, "inspect": false});
            let endpoint = &endpoint;
            let worker = scope.spawn(move || {
                let mut remote = Remote::from_token_file(endpoint.0, &endpoint.1)?.with_wait(30);
                remote.call("engine.execute", request)
            });
            let deadline = Instant::now() + Duration::from_secs(10);
            while harness.state().assistant.chat.approvals.is_empty() && Instant::now() < deadline {
                harness.run_steps(1);
                thread::sleep(Duration::from_millis(2));
            }
            harness.run_steps(2);
            harness.get_by_label("Allow `app.preview_step`?");
            let expected_detail = format!("STEP file: {long_step_str:?}\nView {view}, Y-up");
            assert_eq!(harness.state().assistant.chat.approvals[0].detail, expected_detail);
            harness.get_by_label(&expected_detail);
            if let Some(panel) = harness.state().assistant.panel_rect {
                let deny_rect = harness.get_by_label("Deny").rect();
                assert!(panel.contains_rect(deny_rect), "Deny button {deny_rect:?} must stay inside panel {panel:?}");
            }
            click(&mut harness, "Deny");
            while !worker.is_finished() && Instant::now() < deadline {
                harness.run_steps(1);
                thread::sleep(Duration::from_millis(2));
            }
            harness.run_steps(2);
            worker.join().unwrap_or_else(|_| Err("worker panicked".into()))
        })
        .unwrap_err();
        assert_eq!(denied.code(), "denied");
        let after_deny = call(&mut harness, &endpoint, "app.inspect_step", json!({"view": view}), None)?;
        assert_eq!(after_deny["step_reference"]["pending"], false);
        assert!(after_deny["step_reference"]["request_id"].is_null());
        assert!(after_deny["step_reference"]["source"].is_null());

        // Even when approved, a non-STEP path is rejected before reading the file.
        let bad_suffix = call(&mut harness, &endpoint, "app.preview_step", json!({"view": view, "path": &text_path}), Some("Allow")).unwrap_err();
        assert!(bad_suffix.message().contains("Choose a .step or .stp file."), "{bad_suffix}");
        let after_bad = call(&mut harness, &endpoint, "app.inspect_step", json!({"view": view}), None)?;
        assert!(after_bad["step_reference"]["request_id"].is_null());

        // Approving a valid `.step` path starts the import and `app.inspect_step` tracks completion.
        let started = call(&mut harness, &endpoint, "app.preview_step", json!({"view": view, "path": &step_path}), Some("Allow"))?;
        let request_id = started["step_reference"]["request_id"].as_u64().ok_or("missing request_id")?;
        assert_eq!(started["step_reference"]["pending"], true);
        let settle_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let polled = call(&mut harness, &endpoint, "app.inspect_step", json!({"view": view}), None)?;
            let status = &polled["step_reference"];
            assert_eq!(status["view"], view);
            assert_eq!(status["request_id"], request_id);
            if status["pending"] == false {
                assert!(status["error"].is_null(), "{status}");
                assert_eq!(status["occurrences"], 1);
                break;
            }
            assert!(Instant::now() < settle_deadline, "approved STEP preview did not settle");
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}
