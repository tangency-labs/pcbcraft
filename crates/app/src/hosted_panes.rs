//! Experimental pane contributions over bounded, transport-independent session messages.
//!
//! This is an internal host seam, not a plugin ABI or a craft-embed wire protocol.
//! A provider owns its worker/process and resources. The UI never joins it or
//! performs IPC; cancelling a registration is an atomic signal to that owner.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    time::{Duration, Instant},
};

use egui::{Context, Rect, TextureHandle, Ui};
use pcbcraft_chrome::{automation, controls, editor, workspace};

#[cfg(test)]
mod tests;

/// Application-owned metadata; identity is independent of labels or visual order.
#[derive(Clone, Debug)]
pub struct Contribution {
    pub owner: String,
    pub id: String,
    pub title: String,
}

/// One session request, scoped to a monotonically increasing runtime generation.
#[derive(Debug)]
pub struct Command {
    pub generation: u64,
    pub request: Request,
}

/// Host intent. Providers translate it to their own transport off the UI thread.
#[derive(Debug)]
pub enum Request {
    Start { visible: bool },
    Stop,
    Visibility(bool),
    Resize { pixels: [u32; 2], scale: f32 },
    Input { events: Vec<egui::Event>, focused: bool },
}

/// A provider completion can affect only the generation that requested it.
#[derive(Debug)]
pub struct Event {
    pub generation: u64,
    pub update: Update,
}

/// Disposable presentation updates, never electrical commands or authored data.
pub enum Update {
    Ready,
    /// Immutable texture managed through egui's ordinary texture lifecycle.
    /// Foreign GPU textures need a separately qualified lease adapter.
    Frame(TextureHandle),
    /// Immutable renderer registration whose owner retains and frees its GPU resource.
    LeasedFrame(Arc<dyn FrameLease>),
    Stopped,
    Failed(String),
}

/// A provider-owned immutable frame registration. Dropping the last lease must not
/// block, join a worker or wait for a GPU. Providers must complete foreign reads
/// before publishing and retain resources until the renderer no longer needs them.
pub trait FrameLease: Send + Sync {
    /// Return a registration in this host's renderer, with the whole texture usable.
    fn texture_id(&self) -> egui::TextureId;
}

enum Presentation {
    Managed(TextureHandle),
    Leased(Arc<dyn FrameLease>),
}

impl Presentation {
    /// Share one paint path while each frame retains its own resource owner.
    fn id(&self) -> egui::TextureId {
        match self {
            Self::Managed(texture) => texture.id(),
            Self::Leased(lease) => lease.texture_id(),
        }
    }
}

impl std::fmt::Debug for Update {
    /// Describe a frame by its local texture identity, without dumping resource contents.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ready => f.write_str("Ready"),
            Self::LeasedFrame(frame) => f.debug_tuple("LeasedFrame").field(&frame.texture_id()).finish(),
            Self::Stopped => f.write_str("Stopped"),
            Self::Frame(texture) => f.debug_tuple("Frame").field(&texture.id()).finish(),
            Self::Failed(error) => f.debug_tuple("Failed").field(error).finish(),
        }
    }
}

/// The provider receives bounded requests and observes cancellation independently.
pub struct Provider {
    pub commands: Receiver<Command>,
    events: SyncSender<Event>,
    cancelled: Arc<AtomicBool>,
    wake: Context,
}

impl Provider {
    /// Publish without blocking. A full queue remains the provider's responsibility;
    /// it may coalesce frames, but must retain lifecycle completions for retry.
    pub fn publish(&self, event: Event) -> Result<(), mpsc::TrySendError<Event>> {
        self.events.try_send(event)?;
        self.wake.request_repaint();
        Ok(())
    }

    /// Stop owned work and release resources when the host withdraws this port.
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// A nonblocking port into a provider; no child handle or socket lives in the UI.
pub struct Port {
    commands: SyncSender<Command>,
    events: Receiver<Event>,
    cancelled: Arc<AtomicBool>,
}

impl std::fmt::Debug for Port {
    /// Report cancellation state without exposing transport details or provider data.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Port").field("cancelled", &self.cancelled.load(Ordering::Relaxed)).finish_non_exhaustive()
    }
}

impl Port {
    /// Construct bounded mailboxes. Dropping the port cancels its provider.
    pub fn channel(ctx: &Context) -> (Self, Provider) {
        let (commands, receiver) = mpsc::sync_channel(8);
        let (events, updates) = mpsc::sync_channel(4);
        let cancelled = Arc::new(AtomicBool::new(false));
        (Self { commands, events: updates, cancelled: cancelled.clone() }, Provider { commands: receiver, events, cancelled, wake: ctx.clone() })
    }
}

impl Drop for Port {
    /// Cancellation never waits for a provider, GPU or child process.
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed(String),
}

struct Pane {
    contribution: Contribution,
    port: Port,
    phase: Phase,
    generation: u64,
    since: Instant,
    texture: Option<Presentation>,
    rect: Rect,
    focused: bool,
    pressed: Vec<egui::PointerButton>,
    layer: Option<egui::LayerId>,
    widget: Option<egui::Id>,
    visible: bool,
    size: Option<([u32; 2], f32)>,
    notice: Option<String>,
}

/// Runtime registrations shared by the workspace surface and ribbon projection.
/// The first slice shows one contribution beside the main host's editor views.
pub(crate) struct Host {
    panes: BTreeMap<String, Pane>,
    active: Option<String>,
    next_generation: u64,
    ratio: f32,
}

impl std::fmt::Debug for Host {
    /// Report registration state without formatting provider resources.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host").field("active", &self.active).field("registered", &self.panes.len()).finish_non_exhaustive()
    }
}

impl Default for Host {
    /// No registration means no chrome, input routing, worker or layout change.
    fn default() -> Self {
        Self { panes: BTreeMap::new(), active: None, next_generation: 1, ratio: 0.6 }
    }
}

impl Host {
    /// Avoid constructing any extra UI scope when no contributed surface is visible.
    pub(crate) fn visible(&self) -> bool {
        self.active.as_ref().and_then(|key| self.panes.get(key)).is_some_and(|pane| pane.visible)
    }

    /// Withdraw one registration; dropping its port cancels only that provider.
    pub(crate) fn unregister(&mut self, key: &str) -> bool {
        let removed = self.panes.remove(key).is_some();
        if self.active.as_deref() == Some(key) {
            self.active = None;
        }
        removed
    }

    /// Register a namespaced contribution atomically; reject duplicates and unbounded labels.
    pub(crate) fn register(&mut self, contribution: Contribution, port: Port) -> Result<String, String> {
        let valid =
            |id: &str| !id.is_empty() && id.len() <= 80 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
        if !valid(&contribution.owner) || !valid(&contribution.id) || contribution.title.trim().is_empty() || contribution.title.chars().count() > 80
        {
            return Err("Contribution identity or title is invalid.".into());
        }
        let key = format!("{}:{}", contribution.owner, contribution.id);
        if !self.panes.is_empty() {
            return Err("This experimental host already has a pane contribution.".into());
        }
        self.panes.insert(
            key.clone(),
            Pane {
                contribution,
                port,
                phase: Phase::Stopped,
                generation: 0,
                since: Instant::now(),
                texture: None,
                rect: Rect::NOTHING,
                focused: false,
                pressed: Vec::new(),
                layer: None,
                widget: None,
                visible: true,
                size: None,
                notice: None,
            },
        );
        self.active = Some(key.clone());
        Ok(key)
    }

    /// Start/stop share one guarded path for ribbon, header and named UI input.
    fn action(&mut self, key: &str, mut request: Request) -> Result<(), String> {
        let pane = self.panes.get_mut(key).ok_or("The contributed pane is unavailable.")?;
        let generation = match request {
            Request::Start { .. } if matches!(pane.phase, Phase::Stopped | Phase::Failed(_)) && !pane.port.cancelled.load(Ordering::Acquire) => {
                self.next_generation
            }
            Request::Stop if matches!(pane.phase, Phase::Starting | Phase::Running) => pane.generation,
            Request::Visibility(_) => pane.generation,
            _ => return Err("This pane action is unavailable in its current state.".into()),
        };
        if matches!(request, Request::Start { .. }) {
            request = Request::Start { visible: pane.visible };
        }
        let start = matches!(request, Request::Start { .. });
        let next = if start { self.next_generation.checked_add(1).ok_or("Pane session identities are exhausted.")? } else { self.next_generation };
        let visibility = if let Request::Visibility(shown) = request { Some(shown) } else { None };
        // Nothing changes when a bounded queue refuses the request.
        if visibility.is_none() || matches!(pane.phase, Phase::Starting | Phase::Running | Phase::Stopping) {
            pane.port
                .commands
                .try_send(Command { generation, request })
                .map_err(|error| format!("The pane provider could not accept the action: {error}"))?;
        }
        pane.notice = None;
        if let Some(shown) = visibility {
            pane.visible = shown;
            pane.focused = false;
            pane.rect = Rect::NOTHING;
        } else if start {
            self.next_generation = next;
            pane.pressed.clear();
            pane.generation = generation;
            pane.phase = Phase::Starting;
            pane.texture = None;
            pane.size = None;
            pane.since = Instant::now();
        } else {
            pane.phase = Phase::Stopping;
            pane.texture = None;
            pane.focused = false;
            pane.since = Instant::now();
        }
        Ok(())
    }

    /// Adopt a bounded number of completions, rejecting stale generations and terminal frames.
    pub(crate) fn poll(&mut self, ctx: &Context) {
        for pane in self.panes.values_mut() {
            for _ in 0..4 {
                let event = match pane.port.events.try_recv() {
                    Ok(event) => event,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        if !matches!(pane.phase, Phase::Stopped | Phase::Failed(_)) {
                            Self::fail(pane, "The pane provider disconnected.".into());
                        }
                        break;
                    }
                };
                if event.generation != pane.generation || matches!(pane.phase, Phase::Stopped | Phase::Failed(_)) {
                    continue;
                }
                match event.update {
                    Update::Ready if pane.phase == Phase::Starting => pane.phase = Phase::Running,
                    Update::Frame(texture) if pane.phase == Phase::Running => pane.texture = Some(Presentation::Managed(texture)),
                    Update::LeasedFrame(frame) if pane.phase == Phase::Running => pane.texture = Some(Presentation::Leased(frame)),
                    Update::Stopped => {
                        pane.phase = Phase::Stopped;
                        pane.texture = None;
                        pane.focused = false;
                    }
                    Update::Failed(error) => Self::fail(pane, error),
                    _ => {}
                }
            }
            if matches!(pane.phase, Phase::Starting | Phase::Stopping) {
                if pane.since.elapsed() >= Duration::from_secs(5) {
                    Self::fail(pane, "The pane provider did not finish the lifecycle request.".into());
                } else {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
            }
        }
    }

    /// Retire input/resources after a failed peer; cancellation is handled off the UI thread.
    fn fail(pane: &mut Pane, message: String) {
        pane.port.cancelled.store(true, Ordering::Release);
        pane.phase = Phase::Failed(message.chars().take(512).collect());
        pane.texture = None;
        pane.focused = false;
        pane.rect = Rect::NOTHING;
    }

    /// Only the active surface may pass a reserved host shortcut through egui focus.
    pub(crate) fn owns_keyboard(&self, ctx: &Context) -> bool {
        self.active
            .as_ref()
            .and_then(|key| self.panes.get(key))
            .is_some_and(|pane| pane.focused && pane.widget.is_some_and(|id| ctx.memory(|memory| memory.has_focus(id))))
    }

    /// Forward input before ordinary editor shortcuts can see it. Coordinates are pane-local.
    pub(crate) fn input(&mut self, ctx: &Context, enabled: bool, reserved: impl Fn(egui::Key, egui::Modifiers) -> bool) {
        let Some(pane) = self.active.as_ref().and_then(|key| self.panes.get_mut(key)) else { return };
        let old_focus = pane.focused;
        let active = enabled && pane.visible && pane.phase == Phase::Running && ctx.input(|input| input.focused);
        let uncovered = |at| pane.rect.contains(at) && pane.layer.is_none_or(|layer| ctx.layer_id_at(at) == Some(layer));
        let other_widget = ctx.memory(|memory| memory.focused().is_some_and(|id| Some(id) != pane.widget));
        let mut events = Vec::new();
        if !active || other_widget {
            pane.focused = false;
            // A release outside the window may never arrive. Cancel off-surface so
            // egui clears each held button without clicking a guest control.
            for button in pane.pressed.drain(..) {
                events.push(egui::Event::PointerButton { pos: egui::pos2(-1.0, -1.0), button, pressed: false, modifiers: egui::Modifiers::NONE });
            }
            if !events.is_empty() {
                events.push(egui::Event::PointerGone);
            }
        }
        if active {
            let origin = pane.rect.min.to_vec2();
            let pointer = ctx.input(|input| input.pointer.interact_pos());
            let mut remaining = ctx.input_mut(|input| std::mem::take(&mut input.events));
            remaining.retain(|event| {
                match event {
                    egui::Event::PointerButton { pos, button, pressed, modifiers } => {
                        let inside = uncovered(*pos);
                        if *pressed {
                            pane.focused = inside;
                            if inside && !pane.pressed.contains(button) {
                                pane.pressed.push(*button);
                            }
                        }
                        let owned = pane.pressed.contains(button);
                        if owned {
                            events.push(egui::Event::PointerButton { pos: *pos - origin, button: *button, pressed: *pressed, modifiers: *modifiers });
                        }
                        if !pressed {
                            pane.pressed.retain(|held| held != button);
                        }
                    }
                    egui::Event::PointerMoved(at) => {
                        if uncovered(*at) || !pane.pressed.is_empty() {
                            events.push(egui::Event::PointerMoved(*at - origin));
                        }
                    }
                    egui::Event::Key { key, modifiers, .. } if reserved(*key, *modifiers) => return true,
                    egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) if pane.focused => {
                        events.push(event.clone());
                        return false;
                    }
                    egui::Event::MouseWheel { .. } | egui::Event::Zoom(_) if pointer.is_some_and(uncovered) => events.push(event.clone()),
                    _ => {}
                }
                true
            });
            ctx.input_mut(|input| input.events = remaining);
        }
        let focused = pane.focused;
        if (!events.is_empty() || old_focus != focused)
            && pane.port.commands.try_send(Command { generation: pane.generation, request: Request::Input { events, focused } }).is_err()
        {
            Self::fail(pane, "The pane input queue is unavailable; its session was cancelled.".into());
        }
    }

    /// Reserve a transient split using existing pane geometry and paint its contribution.
    pub(crate) fn paint(&mut self, ui: &mut Ui, area: Rect) -> Rect {
        let Some(key) = self.active.clone() else { return area };
        if !self.panes.get(&key).is_some_and(|pane| pane.visible) {
            return area;
        }
        let mut split = ui.new_child(egui::UiBuilder::new().id_salt("hosted_panes").max_rect(area));
        let [editor_area, pane_area] = editor::split(&mut split, &mut self.ratio, editor::SplitAxis::Auto);
        let pane = match self.panes.get_mut(&key) {
            Some(pane) => pane,
            None => return area,
        };
        let mut action = None;
        workspace::contributed_pane(ui, &key, pane_area, |ui| {
            ui.horizontal(|ui| {
                ui.strong(&pane.contribution.title);
                if controls::named_button(ui, true, "Hide", format!("hosted:{key}:hide")).clicked() {
                    action = Some(Request::Visibility(false));
                }
            });
            ui.horizontal(|ui| {
                let start = matches!(pane.phase, Phase::Stopped | Phase::Failed(_)) && !pane.port.cancelled.load(Ordering::Acquire);
                if controls::named_button(ui, start, "Start", format!("hosted:{key}:start")).clicked() {
                    action = Some(Request::Start { visible: pane.visible });
                }
                if controls::named_button(ui, matches!(pane.phase, Phase::Starting | Phase::Running), "Stop", format!("hosted:{key}:stop")).clicked()
                {
                    action = Some(Request::Stop);
                }
                ui.label(match &pane.phase {
                    Phase::Stopped => "Stopped",
                    Phase::Starting => "Starting…",
                    Phase::Running => "Running",
                    Phase::Stopping => "Stopping…",
                    Phase::Failed(_) => "Unavailable",
                });
            });
            if let Phase::Failed(error) = &pane.phase {
                ui.label(error);
            }
            if let Some(notice) = &pane.notice {
                ui.label(notice);
            }
            let (rect, response) = ui.allocate_exact_size(ui.available_size().max(egui::vec2(1.0, 1.0)), egui::Sense::click_and_drag());
            automation::publish_enabled(ui, &response, format!("hosted:{key}:surface"), pane.phase == Phase::Running);
            pane.rect = rect;
            pane.layer = Some(ui.layer_id());
            pane.widget = Some(response.id);
            if pane.focused {
                response.request_focus();
            }
            if let Some(texture) = &pane.texture {
                ui.painter().image(texture.id(), rect, Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            }
            let scale = ui.ctx().pixels_per_point();
            let pixels = [(rect.width() * scale).round().clamp(1.0, 8192.0) as u32, (rect.height() * scale).round().clamp(1.0, 8192.0) as u32];
            if pane.phase == Phase::Running
                && pane.size != Some((pixels, scale))
                && pane.port.commands.try_send(Command { generation: pane.generation, request: Request::Resize { pixels, scale } }).is_ok()
            {
                pane.size = Some((pixels, scale));
            }
        });
        if let Some(request) = action {
            self.run_action(&key, request);
        }
        editor_area
    }

    /// The same owned descriptor contributes a ribbon action and a workspace pane.
    pub(crate) fn ribbon(&mut self, ui: &mut Ui) {
        let Some(key) = self.active.clone() else { return };
        let Some(pane) = self.panes.get(&key) else { return };
        let mut visible = pane.visible;
        let title = pane.contribution.title.clone();
        workspace::ribbon_separator(ui);
        workspace::ribbon_control(ui, &title, 110.0, |ui| {
            if controls::named_checkbox(ui, &mut visible, "Show pane", format!("hosted:{key}:toggle")).changed() {
                self.run_action(&key, Request::Visibility(visible));
            }
        });
    }

    /// Preserve a refused action as presentation feedback without changing the session.
    fn run_action(&mut self, key: &str, request: Request) {
        if let Err(error) = self.action(key, request)
            && let Some(pane) = self.panes.get_mut(key)
        {
            pane.notice = Some(error);
        }
    }
}
