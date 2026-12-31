//! The conversation with a connected agent, a lighter rewrite of SolidCraft's agent chat state
//! (`crates/ui-egui/src/agent_chat/mod.rs` and `gate.rs`, see `ATTRIBUTION.md`). The agent runs
//! as an ACP backend from `craft-agents` and reaches the open window through its own live MCP
//! endpoint; every request from that endpoint passes [`gate`] before the editor runs it, and the
//! ones that need the person's answer wait here as [`Approval`]s.

use std::time::{Duration, Instant, SystemTime};

use craft_agents::{
    acp::{self, McpBridge, ModelInfo},
    agents::{Entry, Mode},
    backend::{AuthMethod, ChatBackend, ConfigOption, Event, PermissionOption, PromptPart, StartContext, ToolStatus},
};
use serde_json::Value;

use crate::live_control::{LiveControl, Request};

/// Most conversation items kept; older ones scroll away.
const MAX_ITEMS: usize = 400;
/// Longest text kept for one item, in bytes, so a runaway reply stays bounded.
const MAX_TEXT: usize = 64 * 1024;
/// How long a held tool call waits for Allow or Deny before the chat declines it.
const APPROVAL_WAIT: Duration = Duration::from_secs(acp::APPROVAL_WAIT_S);
/// How long a closed chat keeps trying to remove the agent's working folder. Windows refuses
/// while the agent or the tools bridge still runs in it, and ending them takes up to about three
/// seconds (`craft_agents::process`), so this leaves room for that (#218).
pub(super) const WORKDIR_RELEASE_LIMIT: Duration = Duration::from_secs(5);
/// Pause between attempts to remove the agent's working folder.
const WORKDIR_RETRY_PAUSE: Duration = Duration::from_millis(50);

/// `text` cut to at most `max` bytes on a character boundary, and whether it was cut.
fn capped(text: &str, max: usize) -> (&str, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// Where the connection stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum State {
    #[default]
    Disconnected,
    Connecting,
    Ready,
    /// A message is being answered.
    Running,
    /// The agent needs the person to sign in with one of its methods.
    SignIn(Vec<AuthMethod>),
    Failed(String),
}

/// One entry in the conversation.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Item {
    /// The person's message and when it was sent.
    User(String, SystemTime),
    /// Streamed text; `thought` is the agent's reasoning, shown dimmed. `parsed` holds the
    /// reply's Markdown once drawn, so it is parsed once rather than every frame; it is cleared
    /// whenever more text arrives and goes with the item when old items are dropped.
    Agent {
        thought: bool,
        text: String,
        parsed: std::cell::OnceCell<Vec<craft_agents::markdown::Block>>,
        /// The reply reached [`MAX_TEXT`]: the rest was dropped, and the panel says so.
        cut: bool,
        /// When the first part arrived. Later parts of the same reply leave it alone.
        at: SystemTime,
    },
    Tool {
        id: String,
        title: ToolTitle,
        status: Option<ToolStatus>,
        input: Option<Value>,
        output: Option<String>,
    },
    Plan(Vec<(String, String)>),
    /// A confirmed local edit, distinct from messages supplied by the agent.
    Edit(String),
    Notice(String),
    /// How a task ended and how long it ran, kept in the conversation after it.
    Task {
        outcome: Outcome,
        elapsed: Duration,
    },
}

/// How a task ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Completed,
    /// The person stopped it, or the agent ended it early.
    Stopped,
    /// The agent exited, lost its session, needs sign-in, or its request failed.
    Failed,
}

/// Keep the original title and identify calls whose name comes from PCBcraft's tool catalog.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ToolTitle {
    pub(super) raw: String,
    pub(super) pcbcraft: Option<String>,
}

/// A question waiting for the person: the agent's own permission request, or a tool call the
/// gate is holding.
pub(crate) struct Approval {
    pub(super) id: u64,
    pub(super) title: String,
    pub(super) detail: String,
    pub(crate) source: Source,
    /// When it began waiting; a held tool call is declined after [`APPROVAL_WAIT`].
    pub(super) since: Instant,
}

impl std::fmt::Debug for Approval {
    /// Name the question without the held request.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Approval").field("id", &self.id).field("title", &self.title).finish_non_exhaustive()
    }
}

/// What an [`Approval`] answers.
pub(crate) enum Source {
    /// The agent asked before running something of its own; answered with one of its options.
    Agent { key: u64, options: Vec<PermissionOption> },
    /// A request from the chat's endpoint, held until allowed or denied. `command` names the
    /// command in notices and denials; `scope` is the key remembered for "always allow".
    Tool { request: Request, command: String, scope: String },
}

/// Remembered approval scope for `part_groups.remove` when it rebinds memberships to another
/// group, kept apart from plain removal so an older "Always allow" for `part_groups.remove`
/// cannot silently authorize a bulk membership rewrite.
pub(crate) const PART_GROUP_REBIND_APPROVAL: &str = "part_groups.remove#rebind";

/// The remembered-approval key for an `engine.execute` command and its `params`.
pub(crate) fn approval_scope<'a>(command: &'a str, params: &Value) -> &'a str {
    if pcbcraft_engine::part_groups::is_rebind(command, params) { PART_GROUP_REBIND_APPROVAL } else { command }
}

/// The person's answer to an approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// An agent permission option, by id.
    Option(String),
    Allow,
    AlwaysAllow,
    Deny,
}

/// What the gate does with a request from the chat's endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Run,
    Ask,
}

/// Decide whether a live request from the chat runs at once or waits for the person. Reading
/// always runs. Under Ask every command waits; under Edits project and view commands run while
/// saving, replacing the project, closing windows, deleting arrangements and previewing host
/// STEP files wait; All runs everything. A scope the person always allowed for this agent runs
/// too, as does a headless-only command, which the editor refuses at once rather than after
/// asking. The editor's own refusals still apply after.
pub(crate) fn gate(mode: Mode, method: &str, command: Option<&str>, params: &Value, always: impl Fn(&str) -> bool) -> Verdict {
    let Some(command) = command.filter(|_| method == "engine.execute") else {
        return Verdict::Run;
    };
    if matches!(command, "ui.inspect" | "ui.handles" | "ui.at" | "ui.project" | "ui.window" | "ui.screenshot" | "ui.cancel" | "app.inspect_step") {
        return Verdict::Run;
    }
    let scope = approval_scope(command, params);
    if always(scope) || pcbcraft_engine::headless_only(command) {
        return Verdict::Run;
    }
    match mode {
        Mode::All => Verdict::Run,
        Mode::Ask => Verdict::Ask,
        Mode::Edits if asks_under_edits(command) => Verdict::Ask,
        Mode::Edits => Verdict::Run,
    }
}

/// Commands that touch files, replace the project or close a window: they ask even under Edits.
fn asks_under_edits(command: &str) -> bool {
    command.starts_with("file.")
        || command.starts_with("ui.")
        || pcbcraft_engine::replaces_project(command)
        || matches!(command, "window.close" | "arrangement.delete" | "app.preview_step")
}

/// The chat: its backend, conversation, the agent's own options and pending approvals.
#[derive(Default)]
pub(super) struct Chat {
    backend: Option<Box<dyn ChatBackend>>,
    pub(super) state: State,
    pub(super) items: Vec<Item>,
    /// The agent this conversation is connected to.
    pub(super) agent: Option<Entry>,
    pub(super) config: Vec<ConfigOption>,
    pub(super) models: Option<(String, Vec<ModelInfo>)>,
    pub(super) modes: Option<(String, Vec<(String, String)>)>,
    /// Whether the agent took the PCBCraft tools; `Some(false)` means it can only talk.
    pub(super) tools: Option<bool>,
    pub(super) approvals: Vec<Approval>,
    next_approval: u64,
    /// The chat's own live endpoint, for the agent's MCP bridge.
    control: Option<LiveControl>,
    /// An empty working folder for the agent, removed when the chat disconnects.
    workdir: Option<tempfile::TempDir>,
    /// The private folder holding the endpoint's token file, apart from the agent's working
    /// folder and removed when the chat disconnects.
    token_dir: Option<tempfile::TempDir>,
    /// This connection's MCP server name ([`acp::bridge_name`]), random per chat, by which the
    /// agent's permission questions about PCBCraft's own tools are told apart from others.
    bridge_name: Option<String>,
    /// Whether a message is being answered. Tool calls run only then: once the person stops the
    /// reply or starts a new chat, calls already on their way are refused, not run.
    turn_open: bool,
    /// When the task being answered began. Only a message that starts a task sets it, so a
    /// message sent into a running task leaves the timer alone.
    pub(super) task_started: Option<Instant>,
}

impl std::fmt::Debug for Chat {
    /// Summarize the conversation without its contents or the endpoint's credential.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chat")
            .field("state", &self.state)
            .field("items", &self.items.len())
            .field("approvals", &self.approvals.len())
            .finish_non_exhaustive()
    }
}

impl Drop for Chat {
    /// End the agent and everything it started, without blocking the window.
    fn drop(&mut self) {
        if let Some(backend) = self.backend.as_mut() {
            backend.shutdown(false);
        }
        if let Some(workdir) = self.workdir.take() {
            let _ = release_workdir(workdir);
        }
    }
}

impl Chat {
    /// Start `entry` with a fresh endpoint and working folder: an ACP agent as a child process,
    /// or a model endpoint that PCBCraft talks to itself with its stored key. The bridge needs
    /// `pcbcraft-cli` beside the app; without it the agent can talk but not reach the project.
    pub(super) fn connect(&mut self, ctx: &egui::Context, entry: Entry) {
        // A failed key lookup or working-directory setup can leave the report
        // open without ever starting an endpoint or attaching a backend.
        if let Err(error) = crate::diagnostics::revoke_pending_clear() {
            self.state = State::Failed(error.to_string());
            return;
        }
        self.disconnect();
        let key = match (entry.kind.is_api() && entry.key).then(|| super::host::endpoint_key(&entry.id, &entry.base_url)) {
            None => None,
            Some(Ok(Some(key))) => Some(key),
            Some(Ok(None)) => {
                self.state = State::Failed("No key is stored for this endpoint. Edit it in Preferences › AI to add one.".to_owned());
                return;
            }
            Some(Err(error)) => {
                self.state = State::Failed(error);
                return;
            }
        };
        let workdir = match tempfile::Builder::new().prefix("pcbcraft-agent-").tempdir() {
            Ok(dir) => dir,
            Err(error) => {
                self.state = State::Failed(format!("Could not make the agent's working folder: {error}"));
                return;
            }
        };
        let control = match LiveControl::start_with_wait(ctx, Duration::from_secs(acp::ENDPOINT_WAIT_S)) {
            // Even chat without project access must stay offline during deletion.
            Err(error) if error.kind() == std::io::ErrorKind::ResourceBusy => {
                self.state = State::Failed(error.to_string());
                return;
            }
            result => result.ok(),
        };
        let token = control.as_ref().map(|control| (control.port(), write_token_file(control.port(), control.secret())));
        // A fresh random part per connection, so no other MCP server can share the bridge's name.
        let name = craft_control::loopback::Token::generate().ok().and_then(|nonce| nonce.secret().get(..12).map(acp::bridge_name));
        let (bridge, token_dir) = match (token, cli_path(), name) {
            (Some((port, Ok((dir, token_file)))), Some(cli), Some(name)) => (Some(McpBridge { name, cli, port, token_file }), Some(dir)),
            (_, _, None) => {
                self.items.push(Item::Notice(
                    "No random name could be made for the chat's tools, so the agent can talk but not reach the project.".to_owned(),
                ));
                (None, None)
            }
            (Some((_, Err(error))), Some(_), _) => {
                self.items
                    .push(Item::Notice(format!("Could not write the chat's token file ({error}), so the agent can talk but not reach the project.")));
                (None, None)
            }
            (None, _, _) => {
                self.items.push(Item::Notice("The chat's endpoint did not start, so the agent can talk but not reach the project.".to_owned()));
                (None, None)
            }
            (_, None, _) => {
                self.items
                    .push(Item::Notice("pcbcraft-cli was not found beside PCBCraft, so the agent can talk but not reach the project.".to_owned()));
                (None, None)
            }
        };
        let wake_ctx = ctx.clone();
        let bridge_name = bridge.as_ref().map(|bridge| bridge.name.clone());
        let start = StartContext { cwd: workdir.path().to_path_buf(), bridge, tools: None, wake: Box::new(move || wake_ctx.request_repaint()) };
        let started: Result<Box<dyn ChatBackend>, String> = match entry.kind.protocol() {
            None => craft_agents::acp_client::AcpBackend::start(&entry.argv, start).map(|backend| Box::new(backend) as Box<dyn ChatBackend>),
            Some(protocol) => {
                let config = craft_agents::api_client::ApiConfig {
                    name: entry.name.clone(),
                    protocol,
                    base_url: entry.base_url.clone(),
                    model: entry.model.clone(),
                    key,
                    http: std::sync::Arc::new(super::host::http),
                    request_timeout_s: entry.request_timeout_s,
                    reasoning_effort: entry.reasoning_effort.clone(),
                };
                craft_agents::api_client::ApiBackend::start(config, start).map(|backend| Box::new(backend) as Box<dyn ChatBackend>)
            }
        };
        match started {
            Ok(backend) => {
                self.attach(backend, entry);
                self.control = control;
                self.workdir = Some(workdir);
                self.token_dir = token_dir;
                self.bridge_name = bridge_name;
            }
            Err(error) => {
                // A backend that failed after starting a process ends it in the background.
                let _ = release_workdir(workdir);
                self.state = State::Failed(entry.problem_hint().unwrap_or(error));
            }
        }
    }

    /// Attach a scripted backend with a real chat endpoint and token file, as [`Self::connect`]
    /// would: the endpoint's port and the file the bridge reads.
    #[cfg(test)]
    pub(super) fn attach_with_endpoint(&mut self, ctx: &egui::Context, backend: Box<dyn ChatBackend>, entry: Entry) -> (u16, std::path::PathBuf) {
        self.attach(backend, entry);
        let control = LiveControl::start_with_wait(ctx, Duration::from_secs(acp::ENDPOINT_WAIT_S)).unwrap_or_else(|error| panic!("{error}"));
        let (dir, token_file) = write_token_file(control.port(), control.secret()).unwrap_or_else(|error| panic!("{error}"));
        let port = control.port();
        self.control = Some(control);
        self.token_dir = Some(dir);
        self.bridge_name = Some(acp::bridge_name("0123456789ab"));
        (port, token_file)
    }

    /// The agent's working folder while connected, for tests that check it is removed.
    #[cfg(test)]
    pub(super) fn workdir_path(&self) -> Option<std::path::PathBuf> {
        self.workdir.as_ref().map(|dir| dir.path().to_path_buf())
    }

    /// Use an already started backend for `entry`. Tests attach a scripted one.
    pub(super) fn attach(&mut self, backend: Box<dyn ChatBackend>, entry: Entry) {
        self.backend = Some(backend);
        self.agent = Some(entry);
        self.state = State::Connecting;
    }

    /// End the agent, revoke its endpoint, deny anything waiting and keep the conversation.
    pub(super) fn disconnect(&mut self) {
        if let Some(mut backend) = self.backend.take() {
            backend.shutdown(false);
        }
        self.deny_all("The chat disconnected.");
        self.control = None;
        if let Some(workdir) = self.workdir.take() {
            let _ = release_workdir(workdir);
        }
        self.token_dir = None;
        self.bridge_name = None;
        self.end_task(Outcome::Stopped);
        self.turn_open = false;
        self.config.clear();
        self.models = None;
        self.modes = None;
        self.tools = None;
        if !matches!(self.state, State::Failed(_)) {
            self.state = State::Disconnected;
        }
    }

    /// Whether an agent is connected or connecting.
    pub(super) fn connected(&self) -> bool {
        self.backend.is_some()
    }

    /// Clear the conversation; a connected agent starts a fresh session.
    pub(super) fn new_conversation(&mut self) {
        self.task_started = None;
        self.items.clear();
        self.close_turn("A new chat started.");
        self.deny_all("A new chat started.");
        if let Some(backend) = self.backend.as_mut() {
            backend.new_session();
            self.state = State::Connecting;
        }
    }

    /// Send a message when the agent is ready for one.
    pub(super) fn send(&mut self, text: &str) -> bool {
        let Some(backend) = self.backend.as_mut().filter(|_| self.state == State::Ready) else { return false };
        backend.prompt(&[PromptPart::Text(text.to_owned())]);
        self.push(Item::User(text.to_owned(), SystemTime::now()));
        self.state = State::Running;
        self.turn_open = true;
        self.task_started = Some(Instant::now());
        // This reply's requests are a generation of their own: nothing from before runs in it.
        if let Some(control) = &self.control {
            control.next_generation();
        }
        true
    }

    /// Stop the message being answered. Held tool calls are denied with it, and calls still on
    /// their way are refused when they arrive (see [`Self::turn_open`]).
    pub(super) fn stop(&mut self) {
        self.end_task(Outcome::Stopped);
        self.close_turn("Stopped.");
        if let Some(backend) = self.backend.as_mut() {
            backend.cancel();
        }
        self.deny_all("Stopped.");
    }

    /// Bring the connected agent up to its saved settings without a restart: its name, and an
    /// endpoint's request timeout and reasoning effort, which it uses from its next request on.
    pub(super) fn retune(&mut self, saved: &craft_agents::agents::AgentConfig) {
        let (Some(entry), Some(backend)) = (self.agent.as_mut(), self.backend.as_mut()) else { return };
        if entry.request_timeout_s != saved.request_timeout_s {
            backend.set_request_timeout(saved.request_timeout_s);
            entry.request_timeout_s = saved.request_timeout_s;
        }
        if entry.reasoning_effort != saved.reasoning_effort {
            backend.set_reasoning_effort(&saved.reasoning_effort);
            entry.reasoning_effort.clone_from(&saved.reasoning_effort);
        }
        entry.name.clone_from(&saved.name);
    }

    /// Whether a message is being answered, so its tool calls may run.
    pub(super) fn turn_open(&self) -> bool {
        self.turn_open
    }

    /// How long the task being answered has run so far.
    pub(super) fn elapsed(&self) -> Option<Duration> {
        self.task_started.map(|started| started.elapsed())
    }

    /// Record how the running task ended and how long it took. A task ends once: a Stop followed
    /// by the agent's own end, or an end with no task running, adds nothing.
    fn end_task(&mut self, outcome: Outcome) {
        if let Some(started) = self.task_started.take() {
            self.push(Item::Task { outcome, elapsed: started.elapsed() });
        }
    }

    /// The endpoint's current request generation; only requests stamped with it may run.
    pub(super) fn generation(&self) -> Option<u64> {
        self.control.as_ref().map(LiveControl::current)
    }

    /// Bind queued input to this exact endpoint as well as its originating reply generation.
    pub(super) fn automation_owner(&self, generation: u64) -> Option<crate::ui_automation::Owner> {
        self.control.as_ref().map(|control| control.automation_owner(true, generation))
    }

    /// End the turn and revoke queued or held tool requests. Agent-owned permission questions
    /// are separate; explicit Stop and New Chat still dismiss those through `deny_all`.
    fn close_turn(&mut self, reason: &str) {
        self.turn_open = false;
        if let Some(control) = &self.control {
            control.next_generation();
        }
        let mut pending = std::mem::take(&mut self.approvals);
        for approval in pending.drain(..) {
            match approval.source {
                Source::Tool { request, .. } => {
                    request.answer(Err(pcbcraft_mcp::Failure::new(pcbcraft_engine::error_codes::ErrorCode::Cancelled, reason)));
                }
                Source::Agent { .. } => self.approvals.push(approval),
            }
        }
    }

    /// Ask the agent to sign in by itself with `method`.
    pub(super) fn sign_in(&mut self, method: &str) {
        if let Some(backend) = self.backend.as_mut() {
            backend.authenticate(method);
            self.state = State::Connecting;
        }
    }

    /// Choose a value of one of the agent's own options (model, effort, mode).
    pub(super) fn set_option(&mut self, id: &str, value: &str) {
        if let Some(backend) = self.backend.as_mut() {
            backend.set_config_option(id, value);
        }
    }

    /// Use one of the models the agent listed.
    pub(super) fn set_model(&mut self, model: &str) {
        if let Some(backend) = self.backend.as_mut() {
            backend.set_model(model);
        }
        if let Some((current, _)) = self.models.as_mut() {
            current.clone_from(&model.to_owned());
        }
    }

    /// Switch to one of the agent's modes.
    pub(super) fn set_mode(&mut self, mode: &str) {
        if let Some(backend) = self.backend.as_mut() {
            backend.set_mode(mode);
        }
        if let Some((current, _)) = self.modes.as_mut() {
            current.clone_from(&mode.to_owned());
        }
    }

    /// The chat endpoint's next request, if any. A stopped endpoint disconnects the chat.
    pub(super) fn take_request(&mut self) -> Option<Request> {
        match self.control.as_ref().map(LiveControl::poll) {
            Some(Ok(request)) => request,
            Some(Err(error)) => {
                self.push(Item::Notice(error));
                self.disconnect();
                None
            }
            None => None,
        }
    }

    /// Hold a request until the person answers. `title` and `detail` describe it.
    pub(super) fn hold(&mut self, request: Request, command: String, scope: String, detail: String) {
        let id = self.next_id();
        let since = Instant::now();
        let title = if scope == PART_GROUP_REBIND_APPROVAL { format!("Allow `{command}` (rebind members)?") } else { format!("Allow `{command}`?") };
        self.approvals.push(Approval { id, title, detail, source: Source::Tool { request, command, scope }, since });
    }

    /// Take the approval answered with `id`, for the editor to act on.
    pub(super) fn take_approval(&mut self, id: u64) -> Option<Approval> {
        let index = self.approvals.iter().position(|approval| approval.id == id)?;
        Some(self.approvals.remove(index))
    }

    /// Answer an agent permission question with one of its options.
    pub(super) fn answer_agent(&mut self, key: u64, option: Option<&str>) {
        if let Some(backend) = self.backend.as_mut() {
            backend.answer_permission(key, option);
        }
    }

    /// Decline held tool calls nobody answered within [`APPROVAL_WAIT`], telling the agent the
    /// command did not run, before its connection gives up waiting. One whose caller already
    /// gave up is dropped the same way; its answer goes nowhere.
    fn decline_overdue(&mut self, now: Instant) {
        let overdue: Vec<u64> = self
            .approvals
            .iter()
            .filter(|approval| match &approval.source {
                Source::Tool { request, .. } => request.expired() || now.saturating_duration_since(approval.since) >= APPROVAL_WAIT,
                Source::Agent { .. } => false,
            })
            .map(|approval| approval.id)
            .collect();
        for id in overdue {
            if let Some(Approval { source: Source::Tool { request, command, .. }, .. }) = self.take_approval(id) {
                let minutes = APPROVAL_WAIT.as_secs() / 60;
                request.answer(Err(pcbcraft_mcp::Failure::new(
                    pcbcraft_engine::error_codes::ErrorCode::Cancelled,
                    format!("Nobody answered within {minutes} minutes, so `{command}` was not run."),
                )));
                self.push(Item::Notice(format!("`{command}` waited {minutes} minutes without an answer and was declined.")));
            }
        }
    }

    /// How long until the next held tool call is declined, so the window can repaint then.
    pub(super) fn next_expiry(&self) -> Option<Duration> {
        let now = Instant::now();
        self.approvals
            .iter()
            .filter(|approval| matches!(approval.source, Source::Tool { .. }))
            .map(|approval| APPROVAL_WAIT.saturating_sub(now.saturating_duration_since(approval.since)))
            .min()
    }

    /// Advance the backend: apply its events to the conversation and the options, answer its
    /// permission questions about PCBCraft's own tools (the gate checks those calls), and drop
    /// held requests whose caller gave up. `mode` decides the agent's other questions; with
    /// `auto_bridge` off, its questions about PCBCraft's tools are asked too.
    pub(super) fn poll(&mut self, mode: Mode, auto_bridge: bool) {
        self.decline_overdue(Instant::now());
        let events = self.backend.as_mut().map(|backend| backend.poll()).unwrap_or_default();
        for event in events {
            // Events after the backend ended (a failed setup, an exit) belong to no session.
            if self.backend.is_none() {
                break;
            }
            self.event(event, mode, auto_bridge);
        }
    }

    /// Apply one backend event.
    fn event(&mut self, event: Event, mode: Mode, auto_bridge: bool) {
        match event {
            Event::Documents(_) => {}
            Event::ToolsAvailable(available) => self.tools = Some(available),
            Event::Ready { agent, .. } => {
                if let Some(entry) = self.agent.as_mut().filter(|_| !agent.is_empty()) {
                    entry.version = Some(agent);
                }
                self.state = State::Ready;
            }
            Event::Text { thought, text } => self.stream(thought, &text),
            Event::Tool { id, title, kind, status, input, output } => {
                self.tool(id, title, kind.as_deref(), status, input, output);
            }
            Event::Plan(entries) => match self.items.last_mut() {
                Some(Item::Plan(plan)) => *plan = entries,
                _ => self.push(Item::Plan(entries)),
            },
            Event::Permission { key, title, kind, options } => {
                let allow = options.iter().find(|option| option.kind == "allow_once").map(|option| option.id.clone());
                let ours = auto_bridge && self.bridge_name.as_deref().is_some_and(|name| acp::is_bridge_tool(&title, kind.as_deref(), name));
                if ours || mode == Mode::All {
                    self.answer_agent(key, allow.as_deref());
                } else {
                    let id = self.next_id();
                    let detail = kind.map(|kind| format!("The agent wants to run a {kind} tool of its own.")).unwrap_or_default();
                    self.approvals.push(Approval { id, title, detail, source: Source::Agent { key, options }, since: Instant::now() });
                }
            }
            Event::AuthRequired { methods } => {
                self.end_task(Outcome::Failed);
                self.close_turn("The chat needs sign-in.");
                self.state = State::SignIn(methods);
            }
            Event::AuthStatus(status) => self.push(Item::Notice(status)),
            Event::Modes { current, available } => self.modes = Some((current, available)),
            Event::Models { current, available } => match self.models.as_mut() {
                Some(models) if available.is_empty() => models.0 = current,
                _ => self.models = Some((current, available)),
            },
            Event::ModelsNote(note) => {
                if let Some(note) = note {
                    self.push(Item::Notice(note));
                }
            }
            Event::ModelRejected(reason) => self.push(Item::Notice(format!("The agent refused that model: {reason}"))),
            Event::ConfigOptions(options) => self.config = options,
            Event::ConfigOptionFinished { result, .. } => match result {
                Ok(options) => self.config = options,
                Err(error) => self.push(Item::Notice(error)),
            },
            Event::TurnEnded { reason } => {
                let outcome = match reason.as_str() {
                    "" | "end_turn" => Outcome::Completed,
                    // The agent's own failure, not a stop: its request failed or it wants sign-in.
                    "error" | "auth" => Outcome::Failed,
                    _ => Outcome::Stopped,
                };
                // A failure brings its own message or the sign-in prompt; only a stop says why here.
                if outcome == Outcome::Stopped {
                    self.push(Item::Notice(format!("Stopped: {reason}")));
                }
                self.end_task(outcome);
                self.close_turn("The chat turn ended.");
                if self.state == State::Running {
                    self.state = State::Ready;
                }
            }
            Event::SetupFailed(reason) => {
                // The agent may keep running; end it so the panel offers Retry, as on exit.
                self.end_task(Outcome::Failed);
                self.disconnect();
                self.state = State::Failed(format!("The agent could not start a session: {reason}"));
            }
            Event::Error(error) => self.push(Item::Notice(error)),
            Event::Exited { tail } => {
                let reason = tail.last().cloned().unwrap_or_else(|| "The agent stopped.".to_owned());
                self.backend = None;
                self.end_task(Outcome::Failed);
                self.disconnect();
                self.state = State::Failed(reason);
            }
        }
    }

    /// Append streamed text to the agent's current reply or thought, or start a new one.
    fn stream(&mut self, thought: bool, text: &str) {
        if let Some(Item::Agent { thought: current, text: reply, parsed, cut, .. }) = self.items.last_mut()
            && *current == thought
        {
            // Once cut, the reply takes nothing more, so it never skips a part and goes on.
            if !*cut {
                let (part, short) = capped(text, MAX_TEXT.saturating_sub(reply.len()));
                reply.push_str(part);
                *cut = short;
                parsed.take();
            }
            return;
        }
        let (part, cut) = capped(text, MAX_TEXT);
        self.push(Item::Agent { thought, text: part.to_owned(), parsed: Default::default(), cut, at: SystemTime::now() });
    }

    /// Record or update a tool call, keeping the original title and its origin for display.
    fn tool(
        &mut self,
        id: String,
        title: Option<String>,
        kind: Option<&str>,
        status: Option<ToolStatus>,
        input: Option<Value>,
        output: Option<String>,
    ) {
        let title = title.map(|raw| {
            let pcbcraft = if self.agent.as_ref().is_some_and(|entry| entry.kind.protocol().is_some()) {
                Some(raw.clone())
            } else {
                self.bridge_name
                    .as_deref()
                    .filter(|server| acp::is_bridge_tool(&raw, kind, server))
                    .and_then(|server| raw.strip_prefix("mcp__")?.strip_prefix(server)?.strip_prefix("__"))
                    .map(str::to_owned)
            };
            ToolTitle { raw, pcbcraft }
        });
        let existing = self.items.iter_mut().rev().find_map(|item| match item {
            Item::Tool { id: current, title, status, input, output } if *current == id => Some((title, status, input, output)),
            _ => None,
        });
        match existing {
            Some((current_title, current_status, current_input, current_output)) => {
                if let Some(title) = title {
                    *current_title = title;
                }
                if status.is_some() {
                    *current_status = status;
                }
                if input.is_some() {
                    *current_input = input;
                }
                if let Some(output) = output {
                    *current_output = Some(capped(&output, MAX_TEXT).0.to_owned());
                }
            }
            None => {
                let output = output.map(|output| capped(&output, MAX_TEXT).0.to_owned());
                let title = title.unwrap_or_else(|| ToolTitle { raw: id.clone(), pcbcraft: None });
                self.push(Item::Tool { title, id, status, input, output });
            }
        }
    }

    /// Add an item, dropping the oldest beyond the limit.
    pub(super) fn push(&mut self, mut item: Item) {
        // Notices carry agent and endpoint messages; they are bounded like replies.
        if let Item::Notice(text) | Item::Edit(text) | Item::User(text, _) = &mut item {
            let (part, short) = capped(text, MAX_TEXT);
            if short {
                *text = format!("{part}…");
            }
        }
        if self.items.len() >= MAX_ITEMS {
            self.items.remove(0);
        }
        self.items.push(item);
    }

    fn next_id(&mut self) -> u64 {
        self.next_approval += 1;
        self.next_approval
    }

    /// Deny every waiting question: held tool calls get `reason`, agent questions are cancelled.
    fn deny_all(&mut self, reason: &str) {
        for approval in std::mem::take(&mut self.approvals) {
            match approval.source {
                Source::Tool { request, .. } => {
                    request.answer(Err(pcbcraft_mcp::Failure::new(pcbcraft_engine::error_codes::ErrorCode::Cancelled, reason)));
                }
                Source::Agent { key, .. } => self.answer_agent(key, None),
            }
        }
    }
}

/// Write `secret` to `<new private folder>/<port>.token` for the agent's MCP bridge, which
/// reads it with `--token-file`, so the credential never goes in the agent's session, arguments
/// or environment. Only the user may read it: on Unix the folder is `0700` and the file `0600`;
/// on Windows the file's inherited permissions are replaced by one entry for the user
/// ([`crate::live_control::restrict_to_user`]) while it is still empty, since the temporary folder may be shared.
/// Dropping the folder removes both.
fn write_token_file(port: u16, secret: &str) -> std::io::Result<(tempfile::TempDir, std::path::PathBuf)> {
    #[cfg(windows)]
    let restrict = crate::live_control::restrict_to_user;
    #[cfg(not(windows))]
    let restrict = |_: &std::path::Path| Ok(());
    write_token_file_with(port, secret, restrict)
}

/// [`write_token_file`], with `restrict` limiting the new, empty file to the user (Windows). When
/// it fails, the file is removed and no secret is written.
fn write_token_file_with(
    port: u16,
    secret: &str,
    restrict: impl FnOnce(&std::path::Path) -> std::io::Result<()>,
) -> std::io::Result<(tempfile::TempDir, std::path::PathBuf)> {
    use std::io::Write;
    let dir = tempfile::Builder::new().prefix("pcbcraft-control-").tempdir()?;
    let path = dir.path().join(format!("{port}.token"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    if let Err(error) = restrict(&path) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    file.write_all(secret.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok((dir, path))
}

/// Remove the agent's working folder `dir` and anything the agent left in it. The agent and the
/// tools bridge are ended in the background, and on Windows the folder can't be removed while
/// either still runs in it, so a folder that won't go yet is retried on a thread for up to
/// [`WORKDIR_RELEASE_LIMIT`] and the window never waits (#218). Returns that thread, if one was
/// started, for tests to wait on. A folder still held after the limit, or one whose retry thread
/// can't start, is left behind with a warning in the log.
fn release_workdir(dir: tempfile::TempDir) -> Option<std::thread::JoinHandle<()>> {
    // Keep the path so a failed delete isn't forgotten, as dropping `TempDir` would do.
    let path = dir.keep();
    if remove_workdir(&path) {
        return None;
    }
    // The log names the folder, so a leftover one can be traced to this.
    let shown = path.display().to_string();
    std::thread::Builder::new()
        .name("pcbcraft-agent-workdir".to_owned())
        .spawn(move || {
            let deadline = Instant::now() + WORKDIR_RELEASE_LIMIT;
            while Instant::now() < deadline {
                std::thread::sleep(WORKDIR_RETRY_PAUSE);
                if remove_workdir(&path) {
                    return;
                }
            }
            log::warn!("assistant: the agent's working folder {} is still in use, so it was left", path.display());
        })
        .map_err(|error| log::warn!("assistant: could not retry removing the agent's working folder {shown}: {error}"))
        .ok()
}

/// Delete `path` and what it holds; whether it is gone, counting a folder already gone.
fn remove_workdir(path: &std::path::Path) -> bool {
    match std::fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// `pcbcraft-cli` beside the running app, or on PATH as a fallback when the app's folder can't
/// be read. `None` when neither exists.
fn cli_path() -> Option<std::path::PathBuf> {
    let name = if cfg!(windows) { "pcbcraft-cli.exe" } else { "pcbcraft-cli" };
    let beside = std::env::current_exe().ok().map(|exe| exe.with_file_name(name)).filter(|path| path.is_file());
    beside.or_else(|| craft_agents::discover::find_in(name.trim_end_matches(".exe"), &craft_agents::discover::search_dirs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Retain the current bridge identity and leave unrelated ACP titles alone even after disconnect.
    #[test]
    fn tool_titles_only_identify_calls_from_this_bridge() {
        let server = acp::bridge_name("0123456789ab");
        let own = format!("mcp__{server}__execute");
        let other = format!("mcp__{}__execute", acp::bridge_name("abcdef012345"));
        let mut chat = Chat::default();
        chat.bridge_name = Some(server);
        for (index, (title, expected)) in [("execute", None), (&other, None), (&own, Some("execute"))].into_iter().enumerate() {
            chat.tool(index.to_string(), Some(title.to_owned()), Some("other"), None, None, None);
            assert!(matches!(
                chat.items.last(),
                Some(Item::Tool { title: actual, .. }) if actual.raw == title && actual.pcbcraft.as_deref() == expected
            ));
        }
        chat.disconnect();
        assert!(matches!(chat.items.last(), Some(Item::Tool { title, .. }) if title.pcbcraft.as_deref() == Some("execute")));
    }

    /// A normal turn end clears held tool requests without dismissing the agent's own questions.
    #[test]
    fn ended_turn_releases_held_tool_requests() {
        let mut chat = Chat::default();
        chat.turn_open = true;
        let (request, reply) = crate::live_control::Request::local(serde_json::Value::Null, Instant::now() + APPROVAL_WAIT, 0);
        chat.hold(request, pcbcraft_engine::SET_BOARD_SETUP.into(), pcbcraft_engine::SET_BOARD_SETUP.into(), String::new());
        chat.event(Event::TurnEnded { reason: "end_turn".into() }, Mode::Ask, true);
        assert!(!chat.turn_open());
        assert!(chat.approvals.is_empty());
        let answer = reply.try_recv().unwrap();
        assert_eq!(answer["code"], "cancelled");
        assert_eq!(answer["error"], "The chat turn ended.");
    }

    /// Windows: open `path` so nobody can delete it, as a process running in the folder holds it.
    #[cfg(windows)]
    fn hold_open(path: &std::path::Path) -> Option<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        /// Share reading and writing but not deleting.
        const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        /// Needed to open a folder rather than a file.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .map(Some)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Elsewhere a process running in a folder never stops it being deleted, so nothing is held.
    #[cfg(not(windows))]
    fn hold_open(_: &std::path::Path) -> Option<std::fs::File> {
        None
    }

    /// A working folder that can't be deleted yet is deleted, with what the agent left in it,
    /// once whatever held it lets go. Guards #218: on Windows the tools bridge still ran in the
    /// folder when the chat dropped it, the delete failed and an empty `pcbcraft-agent-*` folder
    /// stayed behind after every chat.
    #[test]
    fn a_held_working_folder_is_removed_once_released() {
        let dir = tempfile::Builder::new().prefix("pcbcraft-agent-").tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = dir.path().to_path_buf();
        std::fs::write(path.join("notes.txt"), "agent output").unwrap_or_else(|error| panic!("{error}"));
        let holder = hold_open(&path);
        let retry = release_workdir(dir);
        assert_eq!(retry.is_some(), cfg!(windows), "only Windows refuses a held folder");
        assert_eq!(path.exists(), cfg!(windows));
        drop(holder);
        if let Some(retry) = retry {
            retry.join().unwrap_or_else(|_| panic!("the retry thread panicked"));
        }
        assert!(!path.exists(), "{} was left behind", path.display());
    }

    /// Reading always runs; Edits holds files, project replacement and window closing; Ask holds
    /// every command; All and remembered answers run them.
    #[test]
    fn the_gate_follows_the_permission_mode() {
        let never = |_: &str| false;
        let empty = Value::Null;
        for method in ["project.inspect", "editor.inspect", "engine.commands", "project.cross_probe"] {
            assert_eq!(gate(Mode::Ask, method, None, &empty, never), Verdict::Run, "{method}");
        }
        let run = |mode, command| gate(mode, "engine.execute", Some(command), &empty, never);
        for command in ["schematic.delete_wire", "edit.undo", "view.split", "app.set_preferences", "project.rename"] {
            assert_eq!(run(Mode::Edits, command), Verdict::Run, "{command}");
            assert_eq!(run(Mode::Ask, command), Verdict::Ask, "{command}");
        }
        for command in [
            "file.save",
            "project.new",
            "window.close",
            "arrangement.delete",
            "app.preview_step",
            "ui.click",
            "ui.key",
            "ui.text",
            "ui.drag",
            "ui.move",
            "ui.scroll",
            "ui.resize",
        ] {
            assert_eq!(run(Mode::Edits, command), Verdict::Ask, "{command}");
            assert_eq!(run(Mode::All, command), Verdict::Run, "{command}");
        }
        assert_eq!(gate(Mode::Ask, "engine.execute", Some("file.save"), &empty, |scope| scope == "file.save"), Verdict::Run);
        for command in ["ui.inspect", "ui.handles", "ui.at", "ui.project", "ui.window", "ui.screenshot", "ui.cancel", "app.inspect_step"] {
            assert_eq!(run(Mode::Ask, command), Verdict::Run, "{command}");
            assert_eq!(run(Mode::Edits, command), Verdict::Run, "{command}");
        }
        // The editor refuses a headless-only command at once; asking first would be for nothing.
        for mode in [Mode::Ask, Mode::Edits] {
            assert_eq!(run(mode, pcbcraft_engine::kicad_import::IMPORT), Verdict::Run);
        }
    }

    /// A remembered plain `part_groups.remove` grant does not authorize a bulk membership rebind
    /// under Ask, and a remembered rebind grant does not authorize plain removal.
    #[test]
    fn part_group_rebind_has_its_own_approval_scope() {
        use pcbcraft_engine::part_groups::REMOVE;
        use serde_json::json;

        let plain = json!({"group": "00000000-0000-4000-8000-000000000001", "expected_revision": 1});
        let preview = json!({"group": "00000000-0000-4000-8000-000000000001", "dry_run": true, "expected_revision": 1});
        let preview_rebind = json!({
            "group": "00000000-0000-4000-8000-000000000001",
            "rebind": "00000000-0000-4000-8000-000000000002",
            "dry_run": true,
            "expected_revision": 1,
        });
        let rebind = json!({
            "group": "00000000-0000-4000-8000-000000000001",
            "rebind": "00000000-0000-4000-8000-000000000002",
            "expected_revision": 1,
        });
        let rebind_dry_false = json!({
            "group": "00000000-0000-4000-8000-000000000001",
            "rebind": "00000000-0000-4000-8000-000000000002",
            "dry_run": false,
            "expected_revision": 1,
        });
        let rebind_null = json!({"group": "00000000-0000-4000-8000-000000000001", "rebind": null, "expected_revision": 1});
        let rebind_bad_dry = json!({
            "group": "00000000-0000-4000-8000-000000000001",
            "rebind": "00000000-0000-4000-8000-000000000002",
            "dry_run": "true",
            "expected_revision": 1,
        });

        for params in [&plain, &preview, &preview_rebind] {
            assert_eq!(approval_scope(REMOVE, params), REMOVE);
            assert_eq!(gate(Mode::Ask, "engine.execute", Some(REMOVE), params, |scope| scope == REMOVE), Verdict::Run);
            assert_eq!(gate(Mode::Ask, "engine.execute", Some(REMOVE), params, |scope| scope == PART_GROUP_REBIND_APPROVAL), Verdict::Ask);
        }
        for params in [&rebind, &rebind_dry_false, &rebind_null, &rebind_bad_dry] {
            assert_eq!(approval_scope(REMOVE, params), PART_GROUP_REBIND_APPROVAL);
            assert_eq!(gate(Mode::Ask, "engine.execute", Some(REMOVE), params, |scope| scope == REMOVE), Verdict::Ask);
            assert_eq!(gate(Mode::Ask, "engine.execute", Some(REMOVE), params, |scope| scope == PART_GROUP_REBIND_APPROVAL), Verdict::Run);
            assert_eq!(gate(Mode::Edits, "engine.execute", Some(REMOVE), params, |_| false), Verdict::Run);
            assert_eq!(gate(Mode::All, "engine.execute", Some(REMOVE), params, |_| false), Verdict::Run);
        }
    }

    /// A reply's parsed Markdown is kept until more of it streams in, so drawing doesn't reparse it.
    #[test]
    fn streamed_text_clears_the_parsed_reply() {
        let mut chat = Chat::default();
        chat.stream(false, "**Hello**");
        let parsed = |chat: &Chat| match chat.items.last() {
            Some(Item::Agent { parsed, .. }) => parsed.get().cloned(),
            _ => None,
        };
        if let Some(Item::Agent { text, parsed, .. }) = chat.items.last() {
            parsed.get_or_init(|| craft_agents::markdown::parse(text));
        }
        assert!(parsed(&chat).is_some());
        chat.stream(false, " world");
        assert_eq!(parsed(&chat), None, "new text is parsed again when drawn");
        assert!(matches!(chat.items.as_slice(), [Item::Agent { text, .. }] if text == "**Hello** world"));
    }

    /// A reply shows when it began: text that streams in later does not move its time.
    #[test]
    fn a_streamed_reply_keeps_the_time_of_its_first_part() {
        let mut chat = Chat::default();
        chat.stream(false, "Hello");
        if let Some(Item::Agent { at, .. }) = chat.items.last_mut() {
            *at = SystemTime::UNIX_EPOCH;
        }
        chat.stream(false, " world");
        assert!(matches!(chat.items.as_slice(), [Item::Agent { text, at, .. }] if text == "Hello world" && *at == SystemTime::UNIX_EPOCH));
    }

    /// A task's time is recorded once, when it first ends, and a new chat starts without one.
    #[test]
    fn a_task_records_its_duration_once() {
        let mut chat = Chat::default();
        assert_eq!(chat.elapsed(), None);
        chat.task_started = Instant::now().checked_sub(Duration::from_secs(75));
        assert!(chat.elapsed().is_some_and(|elapsed| elapsed >= Duration::from_secs(75)));
        chat.stop();
        chat.event(Event::TurnEnded { reason: "cancelled".to_owned() }, Mode::Ask, false);
        let tasks: Vec<_> = chat
            .items
            .iter()
            .filter_map(|item| if let Item::Task { outcome, elapsed } = item { Some((*outcome, elapsed.as_secs())) } else { None })
            .collect();
        assert!(matches!(tasks.as_slice(), [(Outcome::Stopped, 75..=135)]), "{tasks:?}");
        assert_eq!(chat.elapsed(), None);
        chat.task_started = Some(Instant::now());
        chat.new_conversation();
        assert!(chat.items.is_empty() && chat.elapsed().is_none());
    }

    /// A request error or a sign-in demand ends the task as failed, and the sign-in event that
    /// follows adds nothing; an answer the agent cut short is still a stop. Only a stop gets the
    /// stop notice.
    #[test]
    fn error_and_sign_in_endings_are_recorded_as_failed() {
        let outcomes = |reason: &str| {
            let mut chat = Chat::default();
            chat.task_started = Some(Instant::now());
            chat.event(Event::TurnEnded { reason: reason.to_owned() }, Mode::Ask, false);
            chat.event(Event::AuthRequired { methods: Vec::new() }, Mode::Ask, false);
            chat.items.iter().filter_map(|item| if let Item::Task { outcome, .. } = item { Some(*outcome) } else { None }).collect::<Vec<_>>()
        };
        assert_eq!(outcomes("error"), [Outcome::Failed]);
        assert_eq!(outcomes("auth"), [Outcome::Failed]);
        assert_eq!(outcomes("max_tokens"), [Outcome::Stopped]);
        assert_eq!(outcomes(""), [Outcome::Completed]);
        let stop_notices = |reason: &str| {
            let mut chat = Chat::default();
            chat.task_started = Some(Instant::now());
            chat.event(Event::TurnEnded { reason: reason.to_owned() }, Mode::Ask, false);
            chat.items.iter().filter(|item| matches!(item, Item::Notice(notice) if notice.starts_with("Stopped"))).count()
        };
        assert_eq!(stop_notices("error"), 0);
        assert_eq!(stop_notices("auth"), 0);
        assert_eq!(stop_notices("max_tokens"), 1);
        assert_eq!(stop_notices("end_turn"), 0);
    }

    /// Replies are capped in bytes on a character boundary, from their first chunk on, and once
    /// cut take nothing more; notices are capped the same way.
    #[test]
    fn long_replies_are_cut_once_in_bytes() {
        let mut chat = Chat::default();
        chat.stream(false, &"ä".repeat(MAX_TEXT));
        let reply = |chat: &Chat| match chat.items.last() {
            Some(Item::Agent { text, cut, .. }) => Some((text.len(), *cut)),
            _ => None,
        };
        assert_eq!(reply(&chat), Some((MAX_TEXT, true)), "two-byte characters fill exactly the cap");
        chat.stream(false, "more");
        assert_eq!(reply(&chat), Some((MAX_TEXT, true)), "a cut reply takes nothing more");

        let mut chat = Chat::default();
        chat.stream(false, &"a".repeat(MAX_TEXT - 3));
        chat.stream(false, "ääää");
        assert_eq!(reply(&chat), Some((MAX_TEXT - 1, true)), "the part that fits is kept, on a character boundary");
        chat.stream(false, "b");
        assert_eq!(reply(&chat), Some((MAX_TEXT - 1, true)), "no later chunk fills the gap");

        chat.push(Item::Notice("x".repeat(MAX_TEXT * 2)));
        assert!(matches!(chat.items.last(), Some(Item::Notice(text)) if text.len() <= MAX_TEXT + '…'.len_utf8()));
    }

    /// Only the bridge's real tools are taken for its tools: the list in `craft-agents` is the
    /// MCP server's own.
    #[test]
    fn the_bridge_tool_list_matches_the_mcp_server() {
        let served: Vec<String> = pcbcraft_mcp::tool_definitions().iter().filter_map(|tool| tool["name"].as_str().map(str::to_owned)).collect();
        let mut listed: Vec<&str> = acp::BRIDGE_TOOLS.to_vec();
        let mut served: Vec<&str> = served.iter().map(String::as_str).collect();
        listed.sort_unstable();
        served.sort_unstable();
        assert_eq!(listed, served);
    }

    /// The assistant note points to the workflow guide the MCP server lists as a resource.
    #[test]
    fn the_assistant_note_points_to_the_served_workflow_guide() {
        let mut server = pcbcraft_mcp::Server::new(Box::new(pcbcraft_mcp::Headless::default()));
        let listed = server.handle(serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "resources/list"})).unwrap_or_default();
        let guide = listed["result"]["resources"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|r| r["uri"].as_str().filter(|uri| uri.starts_with("pcbcraft://guides/")));
        assert!(guide.is_some_and(|uri| acp::SYSTEM_NOTE.contains(uri)), "{listed}");
    }

    /// The note must point to actual skill names in this build, even for tools-only agents.
    #[test]
    fn the_assistant_note_names_the_bundled_skills() {
        let mut server = pcbcraft_mcp::Server::new(Box::new(pcbcraft_mcp::Headless::default()));
        let listed = server
            .handle(serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"skill_reference","arguments":{}}}))
            .unwrap_or_default();
        let skills = listed["result"]["structuredContent"]["skills"].as_array().unwrap();
        assert!(!skills.is_empty() && acp::SYSTEM_NOTE.contains("skill_reference"));
        for skill in skills {
            assert!(acp::SYSTEM_NOTE.contains(skill["name"].as_str().unwrap()));
        }
    }

    /// The token file holds the secret, is the user's alone and goes when its folder is dropped.
    #[test]
    fn the_token_file_is_private_and_removed_with_its_folder() -> std::io::Result<()> {
        let (dir, path) = write_token_file(41234, "0123456789abcdef0123456789abcdef")?;
        assert_eq!(std::fs::read_to_string(&path)?, "0123456789abcdef0123456789abcdef\n");
        assert_eq!(path.file_name().and_then(|name| name.to_str()), Some("41234.token"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.path())?.permissions().mode() & 0o777, 0o700);
            assert_eq!(std::fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        }
        drop(dir);
        assert!(!path.exists());
        Ok(())
    }

    /// The file is restricted while empty; when that fails, it is removed and no secret is written.
    #[test]
    fn a_token_file_that_could_not_be_restricted_gets_no_secret() {
        let mut seen = None;
        let result = write_token_file_with(41234, "0123456789abcdef0123456789abcdef", |path| {
            seen = Some((path.to_path_buf(), std::fs::read(path)));
            Err(std::io::Error::other("icacls could not restrict it"))
        });
        assert!(result.is_err());
        let (path, contents) = seen.unwrap_or_else(|| panic!("the file was not restricted"));
        assert_eq!(contents.ok(), Some(Vec::new()), "restricted before the secret goes in");
        assert!(!path.exists(), "an unrestricted file is removed");
    }
}
