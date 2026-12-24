//! Title-bar dragging for dialogs shown through the shared toolkit's modal host.
//!
//! The pinned toolkit's `Container::modal` builds egui's modal area with
//! `Modal::default_area`, which is anchored to the viewport centre, and `ModalHost` exposes
//! neither that area nor a position. Its movable `Window` path is not modal. Rather than fork
//! the host, this adapter gives it a frameless body that spans the whole viewport and draws the
//! dialog's own frame inside that body at the dragged offset. Because the host's area always
//! covers the viewport, its centred anchor resolves to the viewport origin and the card's
//! position depends only on the card itself. The host still draws the backdrop and owns focus,
//! Escape and input shielding, and every widget keeps its real screen position for automation
//! targets.
//!
//! A resizable dialog adds drag grips on the card's left, right and bottom edges and its bottom
//! corners. The adapter does not size the card itself: it hands the growth a grip asked for to
//! the content, which owns its size limits, and keeps the edge opposite the grip where it was
//! when the card's measured size follows.
use egui::emath::GuiRounding;
use egui::{Context, Frame, Id, ModalResponse, Rect, Sense, Ui, UiBuilder, Vec2, pos2, vec2};
use solidcraft_ui_kit::{self as kit, Container, Surface};

/// Per-dialog placement, kept in egui's temporary memory for the session.
#[derive(Clone, Copy, Default)]
struct Placement {
    /// Displacement of the card's centre from the viewport centre, already clamped.
    offset: Vec2,
    /// Card size measured in the previous pass; `None` until the card has been laid out once.
    size: Option<Vec2>,
    /// The current press began on a control inside the title band, so it must not move the card.
    blocked: bool,
    /// Where the card was drawn in the latest pass; `None` until it has been drawn.
    card: Option<Rect>,
    /// Growth the resize grips asked for and the content has not been given yet.
    growth: Vec2,
    /// The frame whose grip drag was last added to `growth`, and the frame the content was last
    /// given growth in. Each happens once per frame, so a pass that is discarded and run again
    /// neither counts one pointer move twice nor drops the growth of that frame.
    grown: Option<u64>,
    given: Option<u64>,
    /// Which way a size change moves the card's centre, per axis: `1` keeps the left or top edge
    /// in place (a right or bottom grip), `-1` keeps the right edge (a left grip).
    anchor: Vec2,
}

/// The resize grips of a card: a name for live targets, the edge each one moves (`-1` left, `1`
/// right or bottom, `0` neither) and its pointer cursor.
const GRIPS: [(&str, Vec2, egui::CursorIcon); 5] = [
    ("left", vec2(-1.0, 0.0), egui::CursorIcon::ResizeHorizontal),
    ("right", vec2(1.0, 0.0), egui::CursorIcon::ResizeHorizontal),
    ("bottom", vec2(0.0, 1.0), egui::CursorIcon::ResizeVertical),
    ("bottom_left", vec2(-1.0, 1.0), egui::CursorIcon::ResizeNeSw),
    ("bottom_right", vec2(1.0, 1.0), egui::CursorIcon::ResizeNwSe),
];

/// The pointer area of the grip that moves `edge` of `card`: a band `reach` points to each side
/// of an edge, between the corners, or a square of twice that around a bottom corner. The side
/// bands start below the top corners, which stay with the title bar.
fn grip_rect(card: Rect, edge: Vec2, reach: f32) -> Rect {
    let corner = 2.0 * reach;
    let depth = if edge.x != 0.0 && edge.y != 0.0 { corner } else { reach };
    let x = if edge.x < 0.0 {
        card.left() - reach..=card.left() + depth
    } else if edge.x > 0.0 {
        card.right() - depth..=card.right() + reach
    } else {
        card.left() + corner..=card.right() - corner
    };
    let y = if edge.y > 0.0 { card.bottom() - depth..=card.bottom() + reach } else { card.top() + corner..=card.bottom() - corner };
    Rect::from_x_y_ranges(x, y)
}

/// Mark the bottom-right corner of a resizable `card` with three short diagonal strokes.
fn paint_corner_mark(ui: &Ui, card: Rect) {
    let t = crate::Tokens::get();
    let corner = card.right_bottom() - Vec2::splat(t.space_4);
    for step in 1..=3 {
        let reach = t.space_4 * step as f32;
        ui.painter().line_segment([corner - vec2(reach, 0.0), corner - vec2(0.0, reach)], egui::Stroke::new(1.0, t.text_dim));
    }
}

/// Clamp a card on one axis of the `lo..hi` viewport span.
///
/// A card at least as large as the span, or with a NaN size, keeps a leading-edge placement with
/// no offset. Otherwise the offset is limited so the card stays inside the span, and a non-finite
/// offset resets to the centre. Returns the card's start and the clamped offset.
fn axis(lo: f32, hi: f32, size: f32, offset: f32) -> (f32, f32) {
    let span = hi - lo;
    if size.is_nan() || size >= span {
        return (lo, 0.0);
    }
    let limit = (span - size) / 2.0;
    let offset = if offset.is_finite() { offset.clamp(-limit, limit) } else { 0.0 };
    ((lo + hi) / 2.0 - size / 2.0 + offset, offset)
}

/// Place a card of `size` in `viewport` at the requested centre `offset`, clamped on both axes.
/// Returns the card rectangle and the clamped offset.
fn layout(viewport: Rect, size: Vec2, offset: Vec2) -> (Rect, Vec2) {
    let (x, dx) = axis(viewport.min.x, viewport.max.x, size.x, offset.x);
    let (y, dy) = axis(viewport.min.y, viewport.max.y, size.y, offset.y);
    (Rect::from_min_size(pos2(x, y), size), vec2(dx, dy))
}

/// The parts of `bounds` outside `card`: up to one strip per side.
fn outside_strips(bounds: Rect, card: Rect) -> impl Iterator<Item = Rect> {
    [
        Rect::from_min_max(bounds.min, pos2(card.min.x, bounds.max.y)),
        Rect::from_min_max(pos2(card.max.x, bounds.min.y), bounds.max),
        Rect::from_min_max(bounds.min, pos2(bounds.max.x, card.min.y)),
        Rect::from_min_max(pos2(bounds.min.x, card.max.y), bounds.max),
    ]
    .into_iter()
    .filter(|strip| strip.width() > 0.0 && strip.height() > 0.0)
}

/// Show `content` in the shared modal host with `frame` as its card, and let the user move the
/// card by dragging its title bar.
///
/// The title bar is the card's top `kit::header_height()` band, which every shared dialog header
/// fills. A press there drags the card unless it starts on a control inside the band, such as
/// the header's close button; fields and buttons in the body never move it. The card stays inside
/// the viewport, including after the window shrinks, and a card larger than the viewport on an
/// axis keeps a leading-edge placement there. The offset is kept per `id` in egui's temporary
/// memory for the session, so a reopened dialog returns where it was left; it is not saved to
/// disk.
///
/// The card is positioned from its size in the previous pass. When the measured size changes,
/// such as on first open or after the window or content resizes, the pass is discarded and a
/// repaint is requested so the card is redrawn at its settled position. Subpixel differences
/// from measuring the card at its new position do not trigger another layout pass.
///
/// The host still draws the backdrop and owns focus, Escape and input shielding. A click outside
/// the card is reported as `backdrop_response`, so callers that dismiss on backdrop clicks behave
/// as before.
pub(crate) fn show<T>(ctx: &Context, id: Id, frame: Frame, content: impl FnOnce(&mut Ui) -> T) -> ModalResponse<T> {
    show_resizable(ctx, id, frame, None, |ui, _| content(ui))
}

/// [`show`], and with `grips` the user can also resize the card by dragging its left, right or
/// bottom edge or a bottom corner. The top edge stays with the title bar, which moves the card.
///
/// `grips` is the prefix of the grips' live targets: `{grips}:left`, `:right`, `:bottom`,
/// `:bottom_left` and `:bottom_right`. `content` receives the growth in points the grips asked
/// for since the previous frame, zero in most passes and negative to shrink, and decides how far
/// its own limits let the card follow; this adapter never sizes the card itself. When the
/// measured card then changes size, the edge opposite the dragged grip stays where it was, within
/// the viewport. Growth reaches the content one frame after the drag that asked for it, and a
/// pass that is discarded and run again in the same frame neither repeats nor drops it. Growth
/// still waiting when the dialog closes is dropped, so the dialog reopens at the size it had.
pub(crate) fn show_resizable<T>(
    ctx: &Context,
    id: Id,
    frame: Frame,
    grips: Option<&str>,
    content: impl FnOnce(&mut Ui, Vec2) -> T,
) -> ModalResponse<T> {
    let key = id.with("movable_modal");
    let viewport = ctx.content_rect();
    let pixels = ctx.pixels_per_point();
    let mut placement = ctx.data(|data| data.get_temp::<Placement>(key)).unwrap_or_default();
    let mut outside_click = None;
    let frame_nr = ctx.cumulative_frame_nr();
    // Growth is given on the frame after its drag. A dialog that was not shown then was closed
    // in between: it reopens at the size it had, without the growth it never got.
    if placement.given.is_some_and(|last| last + 1 < frame_nr) {
        placement.growth = Vec2::ZERO;
    }
    let growth = if placement.given == Some(frame_nr) { Vec2::ZERO } else { std::mem::take(&mut placement.growth) };
    placement.given = Some(frame_nr);
    let mut modal = Container::new(ctx, Surface::Window).modal(id).frame(Frame::NONE).show(ctx, |ui| {
        let card_min = match placement.size {
            Some(size) => {
                let (before, offset) = layout(viewport, size, placement.offset);
                // Registered before the content, so the header's own controls stay on top of it.
                let band = Rect::from_min_size(before.min, vec2(size.x, kit::header_height().min(size.y)));
                // Not focusable: the band and the outside strips are pointer targets only, so
                // Tab never stops on an invisible widget and they add no focus nodes.
                let title = ui.interact(band, key.with("title"), Sense::DRAG);
                if ui.input(|input| input.pointer.primary_pressed()) {
                    let layer = ui.layer_id();
                    placement.blocked = ctx.viewport(|state| {
                        state
                            .hits
                            .click
                            .is_some_and(|hit| hit.layer_id == layer && hit.interact_rect.intersects(band) && !hit.interact_rect.contains_rect(band))
                    });
                }
                let mut offset = offset;
                if title.dragged() && !placement.blocked {
                    offset += title.drag_delta();
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                let (after, offset) = layout(viewport, size, offset);
                placement.offset = offset;
                after.min.round_to_pixels(pixels).round_ui()
            }
            None => ui.max_rect().min,
        };
        let size = placement.size.unwrap_or_else(|| ui.max_rect().size());
        let mut card_ui =
            ui.new_child(UiBuilder::new().id_salt("movable_modal_card").max_rect(Rect::from_min_size(card_min, size)).layout(*ui.layout()));
        let shown = Container::show_backing(&mut card_ui, frame, |ui| content(ui, growth));
        let card = shown.response.rect;
        // Spanning the viewport pins the host's centred area to the viewport origin.
        let bounds = viewport.union(card);
        ui.expand_to_include_rect(bounds);
        for (index, strip) in outside_strips(bounds, card).enumerate() {
            let response = ui.interact(strip, key.with(("outside", index)), Sense::CLICK);
            if response.clicked() {
                outside_click = Some(response);
            }
        }
        // Registered after the content and the outside strips, so a grip wins the pointer on the
        // card's border from both of them.
        if let Some(handle) = grips {
            let reach = crate::Tokens::get().space_4;
            paint_corner_mark(ui, card);
            for (name, edge, cursor) in GRIPS {
                let rect = grip_rect(card, edge, reach);
                let grip = ui.interact(rect, key.with(("resize", name)), Sense::DRAG).on_hover_cursor(cursor);
                crate::automation::region(ui, format!("{handle}:{name}"), rect, true);
                if grip.dragged() {
                    ctx.set_cursor_icon(cursor);
                    if placement.grown != Some(frame_nr) {
                        placement.growth += vec2(edge.x * grip.drag_delta().x, edge.y * grip.drag_delta().y);
                        placement.grown = Some(frame_nr);
                    }
                    placement.anchor = edge;
                }
            }
        }
        placement.card = Some(card);
        let measured = card.size();
        // At fractional zoom, subtracting the card's edges can vary with its snapped position.
        // Re-centering for that measurement noise can move it back and keep repainting.
        if placement.size.is_none_or(|previous| ((measured - previous).abs() * pixels).max_elem() >= 0.5) {
            // A resize keeps the edge opposite its grip: the centre moves by half the change.
            if let Some(previous) = placement.size.filter(|_| growth != Vec2::ZERO) {
                placement.offset += placement.anchor * (measured - previous) / 2.0;
            }
            placement.size = Some(measured);
            ctx.request_discard("movable dialog size changed");
            ctx.request_repaint();
        }
        shown.inner
    });
    if let Some(response) = outside_click {
        modal.backdrop_response = response;
    }
    ctx.data_mut(|data| data.insert_temp(key, placement));
    modal
}

/// The card rectangle drawn for dialog `id` in the latest pass, if it has been shown.
pub(crate) fn card_rect(ctx: &Context, id: Id) -> Option<Rect> {
    ctx.data(|data| data.get_temp::<Placement>(id.with("movable_modal"))).and_then(|placement| placement.card)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0))
    }

    /// A zero offset centres the card, an offset moves it, and the area outside it is covered.
    #[test]
    fn offset_moves_the_card() {
        let (centred, _) = layout(viewport(), vec2(400.0, 200.0), Vec2::ZERO);
        assert_eq!(centred, Rect::from_min_size(pos2(300.0, 300.0), vec2(400.0, 200.0)));
        let (moved, offset) = layout(viewport(), vec2(400.0, 200.0), vec2(100.0, -50.0));
        assert_eq!(moved.min, pos2(400.0, 250.0));
        assert_eq!(offset, vec2(100.0, -50.0));
        let area: f32 = outside_strips(viewport(), moved).map(|strip| strip.area()).sum();
        assert!(area >= viewport().area() - moved.area(), "strips cover everything outside the card");
        assert!(outside_strips(viewport(), moved).all(|strip| !strip.intersects(moved.shrink(0.5))));
    }

    /// The card cannot leave the viewport, and an oversized axis keeps the leading edge.
    #[test]
    fn offset_is_clamped_to_the_viewport() {
        let (far, offset) = layout(viewport(), vec2(400.0, 200.0), vec2(5000.0, -5000.0));
        assert_eq!(offset, vec2(300.0, -300.0));
        assert_eq!(far.max.x, 1000.0);
        assert_eq!(far.min.y, 0.0);
        let (wide, offset) = layout(viewport(), vec2(1200.0, 200.0), vec2(80.0, 40.0));
        assert_eq!(offset, vec2(0.0, 40.0));
        assert_eq!(wide.min.x, 0.0);
        let (_, offset) = layout(viewport(), vec2(f32::NAN, 200.0), vec2(f32::NAN, f32::INFINITY));
        assert_eq!(offset, Vec2::ZERO);
    }

    /// Each grip straddles the edge it moves, the bottom corners belong to the corner grips, and
    /// the top corners are left to the title bar.
    #[test]
    fn grips_cover_the_side_and_bottom_edges_without_overlapping() {
        let card = Rect::from_min_size(pos2(100.0, 100.0), vec2(400.0, 300.0));
        let rects: Vec<Rect> = GRIPS.iter().map(|(_, edge, _)| grip_rect(card, *edge, 4.0)).collect();
        for (index, rect) in rects.iter().enumerate() {
            assert!(rect.is_positive(), "{rect:?}");
            assert!(rects.iter().skip(index + 1).all(|other| !other.intersects(rect.shrink(0.1))), "{rects:?}");
            assert!(rect.top() >= card.top() + 8.0, "the top corners stay with the title bar: {rect:?}");
        }
        let grip = |name: &str| rects[GRIPS.iter().position(|(grip, ..)| *grip == name).unwrap()];
        assert!(grip("left").contains(pos2(card.left(), card.center().y)) && grip("right").contains(pos2(card.right(), card.center().y)));
        assert!(grip("bottom").contains(pos2(card.center().x, card.bottom())));
        assert!(grip("bottom_left").contains(card.left_bottom()) && grip("bottom_right").contains(card.right_bottom()));
    }

    /// What one pass of the test dialog reports.
    struct Pass {
        field: Rect,
        field_id: Id,
        card: Rect,
        close: Option<egui::Pos2>,
        action: crate::catalog::FormAction,
    }

    /// Run one pass of a shared property dialog containing a single text field.
    fn pass(ctx: &Context, size: Vec2, events: Vec<egui::Event>) -> Pass {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)), events, ..Default::default() };
        let mut field = Rect::NOTHING;
        let mut field_id = Id::NULL;
        let mut action = None;
        let mut close = None;
        let mut output = ctx.run_ui(input, |ui| {
            crate::begin_frame();
            let mut text = String::from("value");
            action = Some(crate::catalog::property_form(ui.ctx(), "movable_modal_test", "Movable", 360.0, "OK", |ui| {
                let response = ui.text_edit_singleline(&mut text);
                (field, field_id) = (response.rect, response.id);
            }));
            close = solidcraft_ui_registry::handle_at("dialog:close");
        });
        output.textures_delta.clear();
        let card = card_rect(ctx, Id::unique("movable_modal_test")).unwrap_or(Rect::NOTHING);
        Pass { field, field_id, card, close, action: action.expect("dialog shown") }
    }

    /// Press at `from`, move to `to` in steps and release there.
    fn drag(ctx: &Context, size: Vec2, from: egui::Pos2, to: egui::Pos2) -> Pass {
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        pass(ctx, size, vec![egui::Event::PointerMoved(from), button(from, true)]);
        for step in 1..=4 {
            pass(ctx, size, vec![egui::Event::PointerMoved(from.lerp(to, step as f32 / 4.0))]);
        }
        pass(ctx, size, vec![button(to, false), egui::Event::PointerGone]);
        pass(ctx, size, Vec::new())
    }

    fn click(ctx: &Context, size: Vec2, at: egui::Pos2) -> Pass {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        pass(ctx, size, vec![egui::Event::PointerMoved(at), button(true)]);
        pass(ctx, size, vec![button(false)])
    }

    /// One frame of a bare resizable card. With `shown` false nothing is drawn, as while its
    /// dialog is closed. Returns the growth the content was given.
    fn resizable_pass(ctx: &Context, events: Vec<egui::Event>, shown: bool) -> Vec2 {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0))), events, ..Default::default() };
        let mut given = Vec2::ZERO;
        let mut output = ctx.run_ui(input, |ui| {
            crate::begin_frame();
            if shown {
                show_resizable(ui.ctx(), Id::unique("movable_modal_resize_test"), Frame::NONE, Some("test:resize"), |ui, growth| {
                    given += growth;
                    ui.allocate_space(vec2(300.0, 200.0));
                });
            }
        });
        output.textures_delta.clear();
        given
    }

    /// A grip drag reaches the content one frame later. When the dialog closes in between, the
    /// growth of that last frame is dropped: the reopened dialog does not change size.
    #[test]
    fn growth_from_a_grip_drag_is_dropped_when_the_dialog_closes_before_it_is_given() {
        crate::install_text();
        let ctx = Context::default();
        for _ in 0..3 {
            resizable_pass(&ctx, Vec::new(), true);
        }
        let card = card_rect(&ctx, Id::unique("movable_modal_resize_test")).expect("the card is drawn");
        let grip = pos2(card.right(), card.center().y);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        resizable_pass(&ctx, vec![egui::Event::PointerMoved(grip), button(grip, true)], true);
        resizable_pass(&ctx, vec![egui::Event::PointerMoved(grip + vec2(20.0, 0.0))], true);
        let live = resizable_pass(&ctx, vec![egui::Event::PointerMoved(grip + vec2(50.0, 0.0))], true);
        assert!(live.x > 0.0 && live.y == 0.0, "an open dialog is given the drag of the frame before: {live:?}");
        // The drag of the last frame is still waiting when the dialog closes.
        resizable_pass(&ctx, vec![button(grip + vec2(50.0, 0.0), false), egui::Event::PointerGone], false);
        resizable_pass(&ctx, Vec::new(), false);
        let reopened = resizable_pass(&ctx, Vec::new(), true);
        assert_eq!(reopened, Vec2::ZERO, "a reopened dialog starts with no growth");
    }

    /// Dragging the title moves the whole dialog and stops at the window edge. Dragging from the
    /// text field or the header's close button leaves it in place, and a click beside the moved
    /// dialog still dismisses it like the backdrop.
    #[test]
    fn title_drag_moves_and_clamps_the_dialog_but_fields_do_not() {
        crate::install_text();
        let ctx = Context::default();
        let size = vec2(1000.0, 700.0);
        for _ in 0..3 {
            pass(&ctx, size, Vec::new());
        }
        let start = pass(&ctx, size, Vec::new());
        assert!(start.card.width() > 0.0 && start.card.contains_rect(start.field), "field drawn inside the card");
        assert!((start.card.center() - ctx.content_rect().center()).length() < 1.0, "opens centred");
        let title = |pass: &Pass| pass.card.left_top() + vec2(pass.card.width() / 3.0, kit::header_height() / 2.0);

        let moved = drag(&ctx, size, title(&start), title(&start) + vec2(-150.0, -100.0));
        assert_eq!(moved.field.min - start.field.min, vec2(-150.0, -100.0), "title drag moves the field with the card");
        assert!(!moved.action.close);

        let clamped = drag(&ctx, size, title(&moved), title(&moved) + vec2(-5000.0, -5000.0));
        assert_eq!(clamped.card.min, pos2(0.0, 0.0), "dialog stops at the window's top-left corner");
        assert_eq!(clamped.field.min - start.field.min, clamped.card.min - start.card.min);
        let far = drag(&ctx, size, title(&clamped), title(&clamped) + vec2(5000.0, 5000.0));
        assert_eq!(far.card.max, pos2(1000.0, 700.0), "dialog stops at the window's bottom-right corner");

        let field = drag(&ctx, size, far.field.center(), far.field.center() + vec2(-200.0, -200.0));
        assert_eq!(field.field, far.field, "dragging inside a field does not move the dialog");
        let close = field.close.expect("header publishes its close control");
        let header = drag(&ctx, size, close, close + vec2(-200.0, -200.0));
        assert_eq!(header.field, far.field, "dragging from the close button does not move the dialog");
        assert!(!header.action.close, "a drag off the close button does not close the dialog");

        // A narrower window keeps the remembered dialog inside it.
        pass(&ctx, vec2(600.0, 500.0), Vec::new());
        let narrow = pass(&ctx, vec2(600.0, 500.0), Vec::new());
        assert!(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0)).contains_rect(narrow.card), "dialog kept inside a narrower window");

        // The dialog sits at the bottom-right; a click up and to its left lands outside the card.
        let outside = click(&ctx, vec2(600.0, 500.0), pos2(narrow.card.left() - 40.0, narrow.card.top() - 40.0).max(pos2(2.0, 2.0)));
        assert!(outside.action.close, "a click beside the moved dialog dismisses it");
    }

    /// Tab moves through the dialog's own controls only: the title band and the click strips
    /// around the card take pointer input but never keyboard focus.
    #[test]
    fn tab_never_focuses_the_title_band_or_outside_strips() {
        crate::install_text();
        let ctx = Context::default();
        let size = vec2(1000.0, 700.0);
        for _ in 0..3 {
            pass(&ctx, size, Vec::new());
        }
        let key = Id::unique("movable_modal_test").with("movable_modal");
        let hidden: Vec<Id> = std::iter::once(key.with("title")).chain((0..4_usize).map(|index| key.with(("outside", index)))).collect();
        let tab = || egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let mut visited = Vec::new();
        let mut field_id = Id::NULL;
        for _ in 0..12 {
            field_id = pass(&ctx, size, vec![tab()]).field_id;
            pass(&ctx, size, Vec::new());
            visited.extend(ctx.memory(|memory| memory.focused()));
        }
        assert!(visited.contains(&field_id), "Tab reaches the dialog's field: {visited:?}");
        assert!(visited.iter().all(|id| !hidden.contains(id)), "Tab stopped on an invisible dialog target: {visited:?}");
    }
}
