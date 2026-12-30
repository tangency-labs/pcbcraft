//! Named interaction geometry layered over the pinned Craft widget registry.
use egui::{Context, LayerId, Rect, Response, Ui};

/// One visible control, including its clipped hit area and ordinary enabled state.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Host-supplied alias, independent of physical desktop coordinates.
    pub name: String,
    /// Visible, clipped hit area in the current viewport's logical points.
    pub rect: Rect,
    /// The host's action guard combined with the response's ordinary enabled state.
    pub enabled: bool,
    layer: LayerId,
}

/// A named control that exists but is folded away: a ribbon command in a collapsed group's
/// drop-down or in the » menu. `reveal` names the visible control that shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Folded {
    /// The control's own name, the same one it has when it is visible.
    pub name: String,
    /// The visible target that opens the menu holding it, such as `toolbar:Connect:menu`.
    pub reveal: String,
    /// The host's action guard, as for a visible [`Target`].
    pub enabled: bool,
}

/// Context storage is shared by native viewports; collection ownership must include the host.
fn collection_key(ctx: &Context) -> egui::Id {
    egui::Id::unique(("pcbcraft.named_targets", ctx.viewport_id()))
}

/// Folded controls are collected beside the visible targets, under the same ownership.
fn folded_key(ctx: &Context) -> egui::Id {
    egui::Id::unique(("pcbcraft.folded_targets", ctx.viewport_id()))
}

/// A reveal request for `viewport`, addressed by the window rather than the current pass.
fn reveal_key(viewport: egui::ViewportId) -> egui::Id {
    egui::Id::unique(("pcbcraft.reveal_request", viewport))
}

/// Passes of the addressed window after which an unanswered reveal request is dropped, so a
/// request whose control never drew (another workspace, Home) cannot open a menu later.
const REVEAL_PASSES: u64 = 8;

/// Mark the provenance of this viewport's current raw-input pass, including retained or cleanup
/// batches. Only the host's raw-input adapter sets this flag; it is not client-controlled.
pub fn mark_synthetic_input(ctx: &Context, synthetic: bool) {
    let key = egui::Id::unique(("pcbcraft.synthetic_input", ctx.viewport_id()));
    ctx.data_mut(|data| data.insert_temp(key, synthetic));
}

/// Whether UI handlers may treat this pass as human consent. Coordinate input and keyboard
/// activation obey the same rule as named clicks; another viewport has independent provenance.
pub fn human_input(ctx: &Context) -> bool {
    let key = egui::Id::unique(("pcbcraft.synthetic_input", ctx.viewport_id()));
    !ctx.data(|data| data.get_temp::<bool>(key)).unwrap_or(false)
}

/// Enable this viewport's collection; nested viewports must opt in independently. Ordinary
/// drawing retains no target snapshots, and shared background layers never establish ownership.
pub fn begin(ctx: &Context, enabled: bool) {
    solidcraft_ui_registry::clear_handles();
    let key = collection_key(ctx);
    let folded = folded_key(ctx);
    ctx.data_mut(|data| {
        data.insert_temp(key, enabled.then(Vec::<Target>::new));
        data.insert_temp(folded, enabled.then(Vec::<Folded>::new));
    });
}

/// Draw a background surface whose controls are represented by an active modal.
pub fn without_targets<R>(ctx: &Context, draw: impl FnOnce() -> R) -> R {
    let (key, folded) = (collection_key(ctx), folded_key(ctx));
    let saved = ctx.data_mut(|data| {
        (
            std::mem::take(data.get_temp_mut_or_default::<Option<Vec<Target>>>(key)),
            std::mem::take(data.get_temp_mut_or_default::<Option<Vec<Folded>>>(folded)),
        )
    });
    let result = draw();
    ctx.data_mut(|data| {
        data.insert_temp(key, saved.0);
        data.insert_temp(folded, saved.1);
    });
    result
}

/// Publish an explicit interaction name through the shared registry. Invisible sizing passes
/// and fully clipped controls have no target; duplicates are retained for ambiguity checks.
pub fn publish(ui: &Ui, response: &Response, name: impl Into<String>) {
    publish_enabled(ui, response, name, true);
}

/// Retain a host's explicit enabled state when the shared control guards its action separately
/// from the egui response, as the pinned ribbon and menu do.
pub fn publish_enabled(ui: &Ui, response: &Response, name: impl Into<String>, enabled: bool) {
    let rect = response.interact_rect.intersect(ui.clip_rect());
    if ui.is_sizing_pass() || !ui.is_visible() || !rect.is_positive() {
        return;
    }
    let name = name.into();
    let key = collection_key(ui.ctx());
    ui.ctx().data_mut(|data| {
        if let Some(targets) = data.get_temp_mut_or_default::<Option<Vec<Target>>>(key) {
            solidcraft_ui_registry::publish_target(&name, rect);
            targets.push(Target { name, rect, enabled: enabled && response.enabled(), layer: response.layer_id });
        }
    });
}

/// Publish a control that keeps its name while folded into a menu that `reveal` opens.
/// Invisible and sizing passes publish nothing, as for visible targets.
pub fn publish_folded(ui: &Ui, name: impl Into<String>, reveal: impl Into<String>, enabled: bool) {
    if ui.is_sizing_pass() || !ui.is_visible() {
        return;
    }
    let key = folded_key(ui.ctx());
    let folded = Folded { name: name.into(), reveal: reveal.into(), enabled: enabled && ui.is_enabled() };
    ui.ctx().data_mut(|data| {
        if let Some(list) = data.get_temp_mut_or_default::<Option<Vec<Folded>>>(key) {
            list.push(folded);
        }
    });
}

/// Ask `viewport`'s next passes to open the menu holding the folded control `name`. The
/// control that owns the menu consumes the request ([`take_reveal`]); it lapses unanswered
/// after a few passes of that window.
pub fn request_reveal(ctx: &Context, viewport: egui::ViewportId, name: &str) {
    let pass = ctx.cumulative_pass_nr_for(viewport);
    ctx.data_mut(|data| data.insert_temp(reveal_key(viewport), (name.to_owned(), pass)));
}

/// Drop `viewport`'s pending reveal request, so a menu is not opened for input that was
/// cancelled or stopped before the control owning it consumed the request.
pub fn withdraw_reveal(ctx: &Context, viewport: egui::ViewportId) {
    ctx.data_mut(|data| data.remove_temp::<(String, u64)>(reveal_key(viewport)));
}

/// Take this window's pending reveal request, if it is recent. Only one request is kept per
/// window; a newer one replaces it.
pub fn take_reveal(ctx: &Context) -> Option<String> {
    // Build the key before locking the context: reading the viewport inside `data_mut` deadlocks.
    let key = reveal_key(ctx.viewport_id());
    let (name, pass) = ctx.data_mut(|data| data.remove_temp::<(String, u64)>(key))?;
    (ctx.cumulative_pass_nr().saturating_sub(pass) <= REVEAL_PASSES).then_some(name)
}

/// Name a host-owned canvas region without adding a widget or changing its input routing.
pub fn region(ui: &Ui, name: impl Into<String>, rect: Rect, enabled: bool) {
    let rect = rect.intersect(ui.clip_rect());
    if ui.is_sizing_pass() || !ui.is_visible() {
        return;
    }
    layer_region(ui.ctx(), ui.layer_id(), name, rect, enabled && ui.is_enabled());
}

/// Draw a toolkit table's resizable header row and publish the dividers it drew as live targets
/// named `dialog:column_divider:{id}:{index}`. The toolkit records them only in its own registry,
/// which the live handle list does not read. `id` is the table's id and `widths` the key its
/// dragged widths are stored under.
pub(crate) fn resizable_headers(ui: &mut Ui, table: &solidcraft_ui_kit::Table<'_>, id: &str, widths: egui::Id) {
    let prefix = format!("dialog:column_divider:{id}:");
    // Another table with the same id may have drawn earlier in this pass.
    let earlier = solidcraft_ui_registry::rects(&prefix).len();
    table.headers_resizable(ui, widths, |_, _| false);
    for (name, rect) in solidcraft_ui_registry::rects(&prefix).into_iter().skip(earlier) {
        region(ui, name, rect, true);
    }
}

/// Publish a clipped region from a shared popup whose layout is owned by the toolkit.
pub(crate) fn layer_region(ctx: &Context, layer: LayerId, name: impl Into<String>, rect: Rect, enabled: bool) {
    if !rect.is_positive() {
        return;
    }
    let name = name.into();
    let key = collection_key(ctx);
    ctx.data_mut(|data| {
        if let Some(targets) = data.get_temp_mut_or_default::<Option<Vec<Target>>>(key) {
            solidcraft_ui_registry::publish_target(&name, rect);
            targets.push(Target { name, rect, enabled, layer });
        }
    });
}

/// Folded controls of this host after drawing, given its visible `targets`. A control that is
/// visible after all (its menu is open) is left out, and so is one whose revealing control is
/// not visible, such as a ribbon covered by a modal.
pub fn folded(ctx: &Context, targets: &[Target]) -> Vec<Folded> {
    let key = folded_key(ctx);
    ctx.data(|data| data.get_temp::<Option<Vec<Folded>>>(key))
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .filter(|folded| !targets.iter().any(|t| t.name == folded.name) && targets.iter().any(|t| t.name == folded.reveal))
        .collect()
}

/// Snapshot this host after drawing. Exclude controls covered by a popup or modal at their
/// click point, so a named click cannot accidentally hit the overlying control instead.
pub fn targets(ctx: &Context) -> Vec<Target> {
    let key = collection_key(ctx);
    ctx.data(|data| data.get_temp::<Option<Vec<Target>>>(key))
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .filter(|target| ctx.layer_id_at(target.rect.center()) == Some(target.layer))
        .collect()
}
