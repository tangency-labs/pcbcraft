//! Original PCB dimension illustrations; geometry is illustrative and never edits the model.
use egui::{Pos2, Rect, Stroke, Ui, vec2};
use pcbcraft_chrome::Tokens;
use pcbcraft_engine::{board::rules::Field, net_classes::Property};

/// Human dimensional labels are shared by the authored and effective presentations.
pub(super) fn label(property: Property) -> &'static str {
    field_label(property.board_field())
}

/// Human dimensional labels for every board-default rule field.
pub(super) fn field_label(field: Field) -> &'static str {
    use Field::*;
    match field {
        ClearanceNm => "Copper clearance",
        MinTrackWidthNm => "Minimum track width",
        EdgeClearanceNm => "Board edge clearance",
        MinAnnularRingNm => "Minimum annular ring",
        MinViaDiameterNm => "Minimum via diameter",
        MaxViaDiameterNm => "Maximum via diameter",
        MinViaDrillNm => "Minimum via drill",
        MaxViaDrillNm => "Maximum via drill",
        MinPlatedDrillNm => "Minimum plated pad drill",
        MaxPlatedDrillNm => "Maximum plated pad drill",
        MinPlatedSlotWidthNm => "Minimum plated slot width",
        MaxPlatedSlotWidthNm => "Maximum plated slot width",
        MinNonPlatedDrillNm => "Minimum non-plated drill",
        MaxNonPlatedDrillNm => "Maximum non-plated drill",
        MinNonPlatedSlotWidthNm => "Minimum non-plated slot width",
        MaxNonPlatedSlotWidthNm => "Maximum non-plated slot width",
        PreferredTrackWidthNm => "Preferred track width",
        PreferredViaDiameterNm => "Preferred via diameter",
        PreferredViaDrillNm => "Preferred via drill",
    }
}

/// Describe the measured boundaries independently of color, scale and the current numeric value.
fn description(field: Field) -> &'static str {
    use Field::*;
    match field {
        ClearanceNm => "Space between copper edges on different nets.",
        MinTrackWidthNm | PreferredTrackWidthNm => "Width across the copper track.",
        EdgeClearanceNm => "Space from copper to the board edge.",
        MinAnnularRingNm => "Radial copper from the drill edge to the outside of the via. The ring is on both sides of the hole.",
        MinViaDiameterNm | MaxViaDiameterNm | PreferredViaDiameterNm => "Outside diameter of the via copper, including the hole.",
        MinViaDrillNm | MaxViaDrillNm | PreferredViaDrillNm => "Diameter of the drilled hole inside the via.",
        MinPlatedDrillNm | MaxPlatedDrillNm => "Finished diameter of the plated circular drill inside a through-hole component pad.",
        MinPlatedSlotWidthNm | MaxPlatedSlotWidthNm => "Finished width across the narrow dimension of a plated slot.",
        MinNonPlatedDrillNm | MaxNonPlatedDrillNm => "Finished diameter of a non-plated mounting or tooling hole without copper plating.",
        MinNonPlatedSlotWidthNm | MaxNonPlatedSlotWidthNm => {
            "Finished width across the narrow dimension of a non-plated mechanical slot without copper plating."
        }
    }
}

/// Draw a fixed-scale example of the named net-class property beside its field.
pub(super) fn show(ui: &mut Ui, property: Property) {
    show_field(ui, property.board_field());
}

/// Labels and boundary descriptions of the optional drill-spacing and solder-mask rules, by
/// schema field name. Unknown names describe hole to copper.
pub(super) fn optional_label(field: &str) -> (&'static str, &'static str) {
    match field {
        "hole_to_hole_nm" => ("Hole to hole", "Space between the edges of two drilled holes, on any nets, including two vias of one net."),
        "min_mask_sliver_nm" => (
            "Minimum mask sliver",
            "Width of the strip of solder mask left between two openings on the same side. Openings that overlap or touch are not checked.",
        ),
        _ => ("Hole to copper", "Space from the edge of a drilled hole to copper of another net, on every copper layer the hole passes through."),
    }
}

/// Reserve the diagram cell and give it the same accessible caption and hover as its rule.
/// Returns the rectangle to paint, or `None` when it is scrolled out of view.
fn diagram_cell(ui: &mut Ui, label: &str, description: &str) -> Option<Rect> {
    let (rect, response) = ui.allocate_exact_size(vec2(104., 48.), egui::Sense::hover());
    let caption = format!("{label} diagram: {description}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &caption));
    response.on_hover_text(format!("{description} Illustrative, not to scale."));
    ui.is_rect_visible(rect).then_some(rect)
}

/// Draw a fixed-scale example of an optional rule: two holes for hole to hole, a hole beside
/// a track for hole to copper, or two pads whose mask openings leave a strip of mask for the
/// minimum mask sliver.
pub(super) fn show_optional(ui: &mut Ui, field: &str) {
    let (label, description) = optional_label(field);
    let Some(rect) = diagram_cell(ui, label, description) else { return };
    let t = Tokens::get();
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let at = |x, y| rect.min + vec2(x, y);
    let dimension = Stroke::new(1.5, t.accent);
    let hole = |center| {
        painter.circle_filled(center, 10., t.dialog_body);
        painter.circle_stroke(center, 10., Stroke::new(1., t.text_dim));
    };
    if field == "min_mask_sliver_nm" {
        // Two pads, each inside its expanded mask opening; the dimension spans the mask between.
        let opening = Stroke::new(1., t.text_dim);
        for (left, right) in [(6., 46.), (58., 98.)] {
            painter.rect_stroke(Rect::from_min_max(at(left, 6.), at(right, 42.)), 4., opening, egui::StrokeKind::Inside);
            painter.rect_filled(Rect::from_min_max(at(left + 6., 12.), at(right - 6., 36.)), 2., t.stack_copper);
        }
        measure(&painter, at(46., 24.), at(58., 24.), dimension);
    } else if field == "hole_to_hole_nm" {
        painter.circle_filled(at(24., 24.), 17., t.stack_copper);
        painter.circle_filled(at(80., 24.), 17., t.stack_copper);
        hole(at(24., 24.));
        hole(at(80., 24.));
        measure(&painter, at(34., 24.), at(70., 24.), dimension);
    } else {
        // An inner layer without a land: the rule still measures from the drill edge.
        hole(at(24., 24.));
        painter.rect_filled(Rect::from_min_max(at(74., 2.), at(92., 46.)), 0., t.stack_copper);
        measure(&painter, at(34., 24.), at(74., 24.), dimension);
    }
}

/// Draw a fixed-scale example of the named dimension beside its field. Screen readers receive
/// the same boundary description as the hover; the drawing is not a live geometry preview.
pub(super) fn show_field(ui: &mut Ui, field: Field) {
    let Some(rect) = diagram_cell(ui, field_label(field), description(field)) else { return };
    let t = Tokens::get();
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let at = |x, y| rect.min + vec2(x, y);
    let copper = t.stack_copper;
    let dimension = Stroke::new(1.5, t.accent);
    use Field::*;
    match field {
        ClearanceNm => {
            painter.rect_filled(Rect::from_min_max(at(8., 6.), at(40., 42.)), 4., copper);
            painter.rect_filled(Rect::from_min_max(at(68., 6.), at(100., 42.)), 4., copper);
            measure(&painter, at(40., 24.), at(68., 24.), dimension);
        }
        EdgeClearanceNm => {
            painter.rect_filled(Rect::from_min_max(at(8., 10.), at(46., 38.)), 4., copper);
            painter.line_segment([at(77., 2.), at(77., 46.)], Stroke::new(2., t.text_dim));
            for y in [2., 14., 26., 38.] {
                painter.line_segment([at(80., y + 8.), at(88., y)], Stroke::new(1., t.text_dim));
            }
            measure(&painter, at(46., 24.), at(77., 24.), dimension);
        }
        MinTrackWidthNm | PreferredTrackWidthNm => {
            painter.rect_filled(Rect::from_min_max(at(8., 14.), at(74., 34.)), 0., copper);
            for y in [14., 34.] {
                painter.line_segment([at(77., y), at(98., y)], Stroke::new(1., t.text_dim));
            }
            measure(&painter, at(89., 14.), at(89., 34.), dimension);
        }
        MinPlatedSlotWidthNm | MaxPlatedSlotWidthNm => {
            painter.rect_filled(Rect::from_min_max(at(10., 8.), at(74., 40.)), 16., copper);
            painter.rect_filled(Rect::from_min_max(at(18., 16.), at(66., 32.)), 8., t.dialog_body);
            painter.rect_stroke(Rect::from_min_max(at(18., 16.), at(66., 32.)), 8., Stroke::new(1., t.text_dim), egui::StrokeKind::Middle);
            for y in [16., 32.] {
                painter.line_segment([at(77., y), at(98., y)], Stroke::new(1., t.text_dim));
            }
            measure(&painter, at(89., 16.), at(89., 32.), dimension);
        }
        MinNonPlatedDrillNm | MaxNonPlatedDrillNm => {
            let center = at(48., 24.);
            painter.circle_filled(center, 15., t.dialog_body);
            painter.circle_stroke(center, 15., Stroke::new(1.5, t.text_dim));
            measure(&painter, at(33., 24.), at(63., 24.), dimension);
        }
        MinNonPlatedSlotWidthNm | MaxNonPlatedSlotWidthNm => {
            painter.rect_filled(Rect::from_min_max(at(14., 14.), at(70., 34.)), 10., t.dialog_body);
            painter.rect_stroke(Rect::from_min_max(at(14., 14.), at(70., 34.)), 10., Stroke::new(1.5, t.text_dim), egui::StrokeKind::Middle);
            for y in [14., 34.] {
                painter.line_segment([at(74., y), at(98., y)], Stroke::new(1., t.text_dim));
            }
            measure(&painter, at(89., 14.), at(89., 34.), dimension);
        }
        MinAnnularRingNm
        | MinViaDiameterNm
        | MaxViaDiameterNm
        | PreferredViaDiameterNm
        | MinViaDrillNm
        | MaxViaDrillNm
        | PreferredViaDrillNm
        | MinPlatedDrillNm
        | MaxPlatedDrillNm => {
            let center = at(44., 24.);
            painter.circle_filled(center, 21., copper);
            painter.circle_filled(center, 10., t.dialog_body);
            painter.circle_stroke(center, 10., Stroke::new(1., t.text_dim));
            let (left, right) = match field {
                MinAnnularRingNm => (54., 65.),
                MinViaDrillNm | MaxViaDrillNm | PreferredViaDrillNm | MinPlatedDrillNm | MaxPlatedDrillNm => (34., 54.),
                _ => (23., 65.),
            };
            measure(&painter, at(left, 24.), at(right, 24.), dimension);
        }
    }
}

/// Mark the exact measured endpoints with extension ticks and inward-facing arrowheads.
fn measure(painter: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    let direction = (b - a).normalized();
    let normal = vec2(-direction.y, direction.x);
    painter.line_segment([a, b], stroke);
    for (point, inward) in [(a, direction), (b, -direction)] {
        painter.line_segment([point - normal * 5., point + normal * 5.], stroke);
        for side in [-1., 1.] {
            painter.line_segment([point, point + inward * 3.5 + normal * 2.5 * side], stroke);
        }
    }
}
