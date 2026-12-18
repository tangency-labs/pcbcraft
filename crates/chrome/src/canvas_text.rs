//! Continuously scaled canvas text over a bounded set of shared-font raster sizes.
//! Interface controls retain the toolkit's ordinary pixel-aligned text rendering.

use egui::{Align, Align2, Color32, FontId, Galley, Painter, Pos2, Rect, epaint::TextShape};
use std::sync::Arc;

mod formatted;

/// Lay out noneditable single-line canvas text at its requested physical screen size.
/// Glyphs come from a bounded raster-size bucket; mesh positions and ink bounds scale
/// continuously, so camera animation does not rasterize every glyph at each intermediate size.
/// Invalid sizes yield empty text. The painter owns DPI-sensitive font/atlas caching.
pub fn layout_no_wrap(painter: &Painter, text: String, font: FontId, color: Color32) -> Arc<Galley> {
    layout(painter, text, font, color, Align::Min)
}

/// Ellipsize one line when it exceeds the available canvas width.
pub fn layout_bounded(painter: &Painter, text: String, mut font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let requested = font.size;
    let raster = raster_size(&font);
    font.size = raster;
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap.max_width = width * (raster / requested);
    job.wrap.max_rows = 1;
    layout_scaled(painter, job, requested, raster, color)
}

/// Lay out canvas text with explicit line alignment, including multiline pad annotations.
/// This is for painted labels and their visual hit bounds, not editable text/caret geometry.
/// Beyond the largest raster bucket the mesh continues scaling without unbounded font sizes.
/// The galley's job retains its raster font size; use its scaled mesh/bounds for visual size.
pub fn layout(painter: &Painter, mut text: String, mut font: FontId, color: Color32, align: Align) -> Arc<Galley> {
    let requested = if font.size.is_finite() && font.size > 0. {
        font.size
    } else {
        text.clear();
        1.
    };
    let raster = raster_size(&font);
    font.size = raster;
    let mut job = egui::text::LayoutJob::simple(text, font, color, f32::INFINITY);
    job.halign = align;
    layout_scaled(painter, job, requested, raster, color)
}

/// Lay out one line of canvas text made of differently coloured runs, such as a resolved
/// title-block value with an unresolved reference marked. Sizing and raster reuse match
/// [`layout`]; an invalid size yields empty text.
pub fn layout_runs(painter: &Painter, runs: &[(&str, Color32)], mut font: FontId) -> Arc<Galley> {
    let valid = font.size.is_finite() && font.size > 0.;
    let requested = if valid { font.size } else { 1. };
    let raster = raster_size(&font);
    font.size = raster;
    let mut job = egui::text::LayoutJob::default();
    for (text, color) in runs.iter().filter(|_| valid) {
        job.append(text, 0., egui::TextFormat::simple(font.clone(), *color));
    }
    let color = runs.first().map_or(Color32::PLACEHOLDER, |(_, color)| *color);
    layout_scaled(painter, job, requested, raster, color)
}

/// Keep overview glyphs near their display size so narrow stems survive texture sampling.
/// The PCB's monospaced annotations retain their existing shared raster during zoom.
fn raster_size(font: &FontId) -> f32 {
    let size = font.size;
    if font.family == egui::FontFamily::Proportional {
        if size <= 7. {
            return 8.;
        }
        if size <= 14. {
            return 12.;
        }
        if size <= 24. {
            return 20.;
        }
    }
    if size <= 32. {
        32.
    } else if size <= 64. {
        64.
    } else {
        128.
    }
}

/// Preserve the same layout and hit boxes across overview buckets. Font hinting
/// rounds advances differently at each size, especially for narrow letters.
fn layout_scaled(painter: &Painter, job: egui::text::LayoutJob, requested: f32, raster: f32, color: Color32) -> Arc<Galley> {
    if raster >= 32. || job.text.is_empty() {
        return scaled(formatted::layout(painter, job), requested / raster, color);
    }
    let mut reference = job.clone();
    for section in &mut reference.sections {
        section.format.font_id.size = 32.;
    }
    reference.wrap.max_width *= 32. / raster;
    let metrics = formatted::layout(painter, reference);
    let ink = formatted::layout(painter, job);
    // Keep truncation stable even at a width where rounding changes the last visible glyph.
    if metrics.elided || ink.elided || ink.rows.len() != metrics.rows.len() {
        return scaled(metrics, requested / 32., color);
    }
    let logical = egui::emath::TSTransform::from_scaling(requested / 32.);
    let rect = logical * metrics.rect;
    let mut scale = requested / raster;
    if ink.rect.width() * scale > rect.width() && rect.width() > 0. {
        scale = rect.width() / ink.rect.width();
    }
    let mut result = scaled(ink, scale, color);
    Arc::make_mut(&mut result).rect = rect;
    result
}

/// Scale a galley laid out at its raster size to the requested size; scale 1 returns it as is.
fn scaled(galley: Arc<Galley>, scale: f32, color: Color32) -> Arc<Galley> {
    if scale == 1. {
        return galley;
    }
    let mut shape = TextShape::new(Pos2::ZERO, galley, color);
    shape.transform(egui::emath::TSTransform::from_scaling(scale));
    shape.galley
}

/// Paint an anchored upright label using the same scaled layout that picking measures.
pub fn paint(painter: &Painter, at: Pos2, anchor: Align2, text: String, font: FontId, color: Color32) -> Rect {
    let galley = layout_no_wrap(painter, text, font, color);
    let bounds = anchor.anchor_size(at, galley.size());
    painter.galley(bounds.min, galley, color);
    bounds
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Markup changes actual glyph meshes and measured ink, including scripts and rotated bars.
    #[test]
    fn document_markup_has_visible_bars_scripts_and_matching_bounds() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let plain = layout_no_wrap(ui.painter(), "RESET".into(), FontId::proportional(24.), Color32::WHITE);
            let barred = layout_no_wrap(ui.painter(), "~{RESET}".into(), FontId::proportional(24.), Color32::WHITE);
            assert_eq!(barred.job.text, "RESET");
            assert!(barred.num_vertices > plain.num_vertices);
            assert!(barred.mesh_bounds.top() < plain.mesh_bounds.top());
            let scripted = layout_no_wrap(ui.painter(), "V_{out} + V^{2}".into(), FontId::proportional(24.), Color32::WHITE);
            assert_eq!(scripted.job.text, "Vout + V2");
            let glyphs = &scripted.rows[0].glyphs;
            assert!(glyphs[1].pos.y > glyphs[0].pos.y);
            assert!(glyphs.last().unwrap().pos.y < glyphs[0].pos.y);
            let shape = TextShape::new(Pos2::new(100., 100.), scripted, Color32::WHITE).with_angle(0.7);
            assert!(shape.visual_bounding_rect().is_finite());
            ui.painter().add(shape);
        });
        output.textures_delta.clear();
    }

    /// Empty, multiline and bounded expressions keep finite pick bounds and section colours.
    #[test]
    fn markup_layout_preserves_empty_multiline_and_coloured_bounds() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            for text in ["~{}", "V_{out}\n~{RESET}", "${~{unknown}}", "V^{unfinished"] {
                let galley = layout(ui.painter(), text.into(), FontId::proportional(20.), Color32::WHITE, Align::Center);
                assert!(galley.size().is_finite(), "{text}: {:?}", galley.size());
            }
            let runs = [("~{", Color32::WHITE), ("RESET", Color32::RED), ("} V_{", Color32::WHITE), ("out", Color32::GREEN), ("}", Color32::WHITE)];
            let galley = layout_runs(ui.painter(), &runs, FontId::proportional(20.));
            assert_eq!(galley.job.text, "RESET Vout");
            assert!(galley.rows.iter().flat_map(|row| &row.visuals.mesh.vertices).any(|vertex| vertex.color == Color32::RED));
            assert!(galley.rows.iter().flat_map(|row| &row.visuals.mesh.vertices).any(|vertex| vertex.color == Color32::GREEN));
            let limited = layout_bounded(ui.painter(), "~{RESET} V_{out} lengthy label".into(), FontId::proportional(20.), Color32::WHITE, 80.);
            assert!(limited.elided && limited.size().is_finite());
        });
        output.textures_delta.clear();
    }

    /// At typical sheet overview scales avoid subsampling an entire 32-point glyph
    /// into a few pixels. A continuous zoom still touches only three small rasters.
    #[test]
    fn schematic_overview_uses_bounded_near_size_rasters() {
        let mut rasters = std::collections::BTreeSet::new();
        for tick in 40..=240 {
            let size = tick as f32 / 10.;
            let raster = raster_size(&FontId::proportional(size));
            assert!((0.8..=2.).contains(&(raster / size)));
            rasters.insert(raster as u32);
            assert_eq!(raster_size(&FontId::monospace(size)), 32.);
        }
        assert!(rasters.len() <= 3);
    }

    /// Sheet labels should keep the same footprint in drawing units while zooming.
    #[test]
    fn overview_rasters_preserve_label_bounds() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let label = |size| layout_no_wrap(ui.painter(), "R17 SENSOR_INPUT".into(), FontId::proportional(size), Color32::WHITE);
            let reference = label(32.).size() / 32.;
            for size in [6., 10., 18., 25.] {
                assert!((label(size).size() / size - reference).length() < 0.001);
            }
        });
        output.textures_delta.clear();
    }

    /// Many intermediate camera scales must share warmed glyphs rather than uploading a new
    /// raster atlas each frame. Their layout and visual bounds still scale continuously.
    #[test]
    fn continuous_canvas_sizes_reuse_warm_font_rasters() {
        for ppp in [1., 2.] {
            let ctx = egui::Context::default();
            crate::install(&ctx);
            ctx.set_pixels_per_point(ppp);
            let mut first = None;
            for frame in 0..48 {
                let size = 8.1 + frame as f32 / 16.;
                let mut measured = None;
                let mut output = ctx.run_ui(
                    egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.))), ..Default::default() },
                    |ui| {
                        let galley = layout_no_wrap(ui.painter(), "R17 10 kΩ SENSOR_INPUT".into(), FontId::proportional(size), Color32::WHITE);
                        measured = Some(galley.size());
                        ui.painter().galley(Pos2::new(30., 30.), galley, Color32::WHITE);
                    },
                );
                if frame > 1 {
                    assert!(output.textures_delta.set.is_empty(), "frame {frame}, dpi {ppp}");
                }
                let bounds = measured.unwrap();
                let normalized = bounds / size;
                if let Some(first) = first {
                    assert!((normalized - first).length() < 0.001);
                } else {
                    first = Some(normalized);
                }
                output.textures_delta.clear();
            }
        }
    }

    /// Centered multiline pad text retains the same scaled line and rotated ink geometry
    /// used for picking, rather than snapping its displayed size to the raster bucket.
    #[test]
    fn multiline_alignment_and_rotated_bounds_follow_requested_scale() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let small = layout(ui.painter(), "12\nGND".into(), FontId::monospace(8.5), Color32::WHITE, Align::Center);
            let large = layout(ui.painter(), "12\nGND".into(), FontId::monospace(10.5), Color32::WHITE, Align::Center);
            let ratio = 10.5 / 8.5;
            assert!((large.size() - small.size() * ratio).length() < 0.001);
            assert_eq!(small.rows.len(), 2);
            assert!((large.rows[1].pos - small.rows[1].pos * ratio).length() < 0.001);
            let small = TextShape::new(Pos2::ZERO, small, Color32::WHITE).with_angle(std::f32::consts::FRAC_PI_2).visual_bounding_rect();
            let large = TextShape::new(Pos2::ZERO, large, Color32::WHITE).with_angle(std::f32::consts::FRAC_PI_2).visual_bounding_rect();
            assert!((large.size() - small.size() * ratio).length() < 0.001);
            for size in [f32::NAN, f32::INFINITY, 0., -1.] {
                let hidden = layout_no_wrap(ui.painter(), "hidden".into(), FontId::proportional(size), Color32::WHITE);
                assert!(hidden.job.text.is_empty());
                assert_eq!(hidden.num_vertices, 0);
            }
        });
        output.textures_delta.clear();
    }
}
