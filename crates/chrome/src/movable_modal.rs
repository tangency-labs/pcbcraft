//! Title-bar dragging for dialogs shown through the shared toolkit's modal host.
//!
//! The pinned toolkit's `Container::modal` builds egui's modal area with
//! `Modal::default_area`, which is anchored to the viewport centre, and `ModalHost` exposes
//! neither that area nor a position. Its movable `Window` path is not modal. Rather than fork
//! the host, this adapter gives it a frameless body and draws the dialog's own frame inside that
//! body at the dragged offset. Transparent padding on the opposite side keeps the host's centred
//! area around the moved card, so the host still draws the backdrop and owns focus, Escape and
//! input shielding, and every widget keeps its real screen position for automation targets.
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
}

/// Where a card of a given size sits for a requested offset.
#[derive(Debug, PartialEq)]
struct Layout {
    /// The visible card.
    card: Rect,
    /// The card plus the transparent padding that centres it in the host's area.
    padded: Rect,
    /// The offset after clamping.
    offset: Vec2,
}

/// Clamp a card on one axis of the `lo..hi` viewport span.
///
/// A card at least as large as the span keeps the host's leading-edge placement with no offset.
/// Otherwise the offset is limited so the card stays inside the span. Returns the card's start,
/// the padded band's start and end, and the clamped offset.
fn axis(lo: f32, hi: f32, size: f32, offset: f32) -> (f32, f32, f32, f32) {
    let span = hi - lo;
    // Written so that a NaN size also takes the fixed branch.
    if !(size < span) {
        return (lo, lo, lo + size.max(0.0), 0.0);
    }
    let limit = (span - size) / 2.0;
    let offset = if offset.is_finite() { offset.clamp(-limit, limit) } else { 0.0 };
    let centre = (lo + hi) / 2.0;
    (centre - size / 2.0 + offset, centre - size / 2.0 - offset.abs(), centre + size / 2.0 + offset.abs(), offset)
}

/// Place a card of `size` in `viewport` at the requested centre `offset`, clamped on both axes.
fn layout(viewport: Rect, size: Vec2, offset: Vec2) -> Layout {
    let (x, x0, x1, dx) = axis(viewport.min.x, viewport.max.x, size.x, offset.x);
    let (y, y0, y1, dy) = axis(viewport.min.y, viewport.max.y, size.y, offset.y);
    Layout { card: Rect::from_min_size(pos2(x, y), size), padded: Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)), offset: vec2(dx, dy) }
}

/// The parts of `padded` outside `card`: up to one strip per side.
fn padding_strips(padded: Rect, card: Rect) -> impl Iterator<Item = Rect> {
    [
        Rect::from_min_max(padded.min, pos2(card.min.x, padded.max.y)),
        Rect::from_min_max(pos2(card.max.x, padded.min.y), padded.max),
        Rect::from_min_max(padded.min, pos2(padded.max.x, card.min.y)),
        Rect::from_min_max(pos2(padded.min.x, card.max.y), padded.max),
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
/// axis keeps the host's leading-edge placement there. The offset is kept per `id` in egui's
/// temporary memory for the session, so a reopened dialog returns where it was left; it is not
/// saved to disk.
///
/// The host still draws the backdrop and owns focus, Escape and input shielding. A click in the
/// transparent padding beside a moved card is reported as `backdrop_response`, so callers that
/// dismiss on backdrop clicks behave as before.
pub(crate) fn show<T>(ctx: &Context, id: Id, frame: Frame, content: impl FnOnce(&mut Ui) -> T) -> ModalResponse<T> {
    let key = id.with("movable_modal");
    let viewport = ctx.content_rect();
    let pixels = ctx.pixels_per_point();
    let mut placement = ctx.data(|data| data.get_temp::<Placement>(key)).unwrap_or_default();
    let mut padding_click = None;
    let mut modal = Container::new(ctx, Surface::Window).modal(id).frame(Frame::NONE).show(ctx, |ui| {
        let card_min = match placement.size {
            Some(size) => {
                let before = layout(viewport, size, placement.offset);
                // Registered before the content, so the header's own controls stay on top of it.
                let band = Rect::from_min_size(before.card.min, vec2(size.x, kit::header_height().min(size.y)));
                let title = ui.interact(band, key.with("title"), Sense::drag());
                if ui.input(|input| input.pointer.primary_pressed()) {
                    let layer = ui.layer_id();
                    placement.blocked = ctx.viewport(|state| {
                        state
                            .hits
                            .click
                            .is_some_and(|hit| hit.layer_id == layer && hit.interact_rect.intersects(band) && !hit.interact_rect.contains_rect(band))
                    });
                }
                let mut offset = before.offset;
                if title.dragged() && !placement.blocked {
                    offset += title.drag_delta();
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                let after = layout(viewport, size, offset);
                placement.offset = after.offset;
                after.card.min.round_to_pixels(pixels).round_ui()
            }
            None => ui.max_rect().min,
        };
        let size = placement.size.unwrap_or_else(|| ui.max_rect().size());
        let mut card_ui =
            ui.new_child(UiBuilder::new().id_salt("movable_modal_card").max_rect(Rect::from_min_size(card_min, size)).layout(*ui.layout()));
        let shown = Container::show_backing(&mut card_ui, frame, content);
        let card = shown.response.rect;
        let padded = layout(viewport, card.size(), placement.offset).padded.union(card);
        ui.expand_to_include_rect(padded);
        for (index, strip) in padding_strips(padded, card).enumerate() {
            let response = ui.interact(strip, key.with(("padding", index)), Sense::click());
            if response.clicked() {
                padding_click = Some(response);
            }
        }
        if placement.size != Some(card.size()) {
            placement.size = Some(card.size());
            ctx.request_repaint();
        }
        shown.inner
    });
    if let Some(response) = padding_click {
        modal.backdrop_response = response;
    }
    ctx.data_mut(|data| data.insert_temp(key, placement));
    modal
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0))
    }

    /// A centred card has no padding, and a moved card is padded on the opposite side.
    #[test]
    fn offset_moves_the_card_and_pads_the_other_side() {
        let centred = layout(viewport(), vec2(400.0, 200.0), Vec2::ZERO);
        assert_eq!(centred.card, Rect::from_min_size(pos2(300.0, 300.0), vec2(400.0, 200.0)));
        assert_eq!(centred.padded, centred.card);
        let moved = layout(viewport(), vec2(400.0, 200.0), vec2(100.0, -50.0));
        assert_eq!(moved.card.min, pos2(400.0, 250.0));
        assert_eq!(moved.padded.center(), viewport().center());
        assert!(moved.padded.contains_rect(moved.card));
        assert_eq!(padding_strips(moved.padded, moved.card).count(), 2);
    }

    /// The card cannot leave the viewport, and an oversized axis keeps the leading edge.
    #[test]
    fn offset_is_clamped_to_the_viewport() {
        let far = layout(viewport(), vec2(400.0, 200.0), vec2(5000.0, -5000.0));
        assert_eq!(far.offset, vec2(300.0, -300.0));
        assert_eq!(far.card.max.x, 1000.0);
        assert_eq!(far.card.min.y, 0.0);
        let wide = layout(viewport(), vec2(1200.0, 200.0), vec2(80.0, 40.0));
        assert_eq!(wide.offset, vec2(0.0, 40.0));
        assert_eq!(wide.card.min.x, 0.0);
        let broken = layout(viewport(), vec2(f32::NAN, 200.0), vec2(f32::NAN, f32::INFINITY));
        assert_eq!(broken.offset, Vec2::ZERO);
    }

    /// What one pass of the test dialog reports.
    struct Pass {
        field: Rect,
        card: Rect,
        close: Option<egui::Pos2>,
        action: crate::catalog::FormAction,
    }

    /// Run one pass of a shared property dialog containing a single text field.
    fn pass(ctx: &Context, size: Vec2, events: Vec<egui::Event>) -> Pass {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)), events, ..Default::default() };
        let mut field = Rect::NOTHING;
        let mut action = None;
        let mut close = None;
        let mut output = ctx.run_ui(input, |ui| {
            crate::begin_frame();
            let mut text = String::from("value");
            action = Some(crate::catalog::property_form(ui.ctx(), "movable_modal_test", "Movable", 360.0, "OK", |ui| {
                field = ui.text_edit_singleline(&mut text).rect;
            }));
            close = solidcraft_ui_registry::handle_at("dialog:close");
        });
        output.textures_delta.clear();
        let placement = ctx.data(|data| data.get_temp::<Placement>(Id::unique("movable_modal_test").with("movable_modal"))).unwrap_or_default();
        let card = layout(ctx.content_rect(), placement.size.unwrap_or_default(), placement.offset).card;
        Pass { field, card, close, action: action.expect("dialog shown") }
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

        // The dialog sits at the bottom-right, so the top-left corner is padding, not backdrop.
        let outside = click(&ctx, vec2(600.0, 500.0), pos2(narrow.card.left() - 40.0, narrow.card.top() - 40.0).max(pos2(2.0, 2.0)));
        assert!(outside.action.close, "a click beside the moved dialog dismisses it");
    }
}
