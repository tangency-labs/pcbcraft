//! Document markup over the shared font rasterizer. The toolkit has no document-markup
//! component; this adapter decorates its galleys while keeping the ordinary-text fast path.
use std::sync::Arc;

use egui::{Galley, Painter, Pos2, Rect, Vec2, text::LayoutJob};
use pcbcraft_text::Format;

/// Lay out styled document text with raised/lowered baselines and overbar geometry.
/// Glyph meshes, visual bounds and logical row heights change together, so rotated painting
/// and the callers' hit testing see the same ink. This is not editable caret layout.
pub(super) fn layout(painter: &Painter, mut job: LayoutJob) -> Arc<Galley> {
    if !pcbcraft_text::has_markup(&job.text) {
        return painter.layout_job(job);
    }
    let raw = job.text.clone();
    let runs = pcbcraft_text::runs(&raw);
    if runs.iter().map(|r| r.text.len()).sum::<usize>() == raw.len() && runs.iter().all(|r| r.format == Format::default()) {
        return painter.layout_job(job);
    }
    let Some(base) = job.sections.first().map(|s| s.format.clone()) else { return painter.layout_job(job) };
    let metrics = painter.layout_no_wrap("M".into(), base.font_id.clone(), base.color);
    let baseline = metrics.rows.first().and_then(|r| r.glyphs.first()).map_or(base.font_id.size, |g| g.pos.y);
    let cap_height = metrics.rows.first().map_or(base.font_id.size, |row| (baseline - row.visuals.mesh_bounds.top()).max(1.));
    let sections = std::mem::take(&mut job.sections);
    job.text.clear();
    let mut formats = Vec::new();
    let mut colors = Vec::new();
    for run in runs {
        let start = run.text.as_ptr() as usize - raw.as_ptr() as usize;
        let end = start + run.text.len();
        for section in &sections {
            let range = start.max(usize::from(section.byte_range.start))..end.min(usize::from(section.byte_range.end));
            if range.is_empty() {
                continue;
            }
            let text = &raw[range];
            let mut format = section.format.clone();
            format.font_id.size *= run.format.scale;
            job.append(text, 0., format.clone());
            formats.extend(std::iter::repeat_n(run.format, text.chars().count()));
            colors.extend(std::iter::repeat_n(format.color, text.chars().count()));
        }
    }
    let mut galley = (*painter.layout_job(job)).clone();
    let mut cursor = 0;
    let mut added_height = 0.;
    galley.rect = Rect::NOTHING;
    galley.mesh_bounds = Rect::NOTHING;
    galley.num_vertices = 0;
    galley.num_indices = 0;
    for placed in &mut galley.rows {
        let row = Arc::make_mut(&mut placed.row);
        let mut bars = Vec::new();
        for index in 0..row.glyphs.len() {
            let format = formats.get(cursor).copied().unwrap_or_default();
            let color = colors.get(cursor).copied().unwrap_or(base.color);
            cursor += 1;
            let start = row.glyphs[index].first_vertex as usize;
            let end = row.glyphs.get(index + 1).map_or(row.visuals.glyph_vertex_range.end, |g| g.first_vertex as usize);
            let glyph = &mut row.glyphs[index];
            let dy = baseline - glyph.pos.y - format.rise * cap_height;
            glyph.pos.y += dy;
            if let Some(vertices) = row.visuals.mesh.vertices.get_mut(start..end) {
                for vertex in vertices {
                    vertex.pos.y += dy;
                }
            }
            if let Some(height) = format.overbar {
                let thickness = (base.font_id.size / 15.).max(1.);
                let y = baseline - height * cap_height;
                bars.push((Rect::from_min_size(Pos2::new(glyph.pos.x, y), Vec2::new(glyph.advance_width, thickness)), color));
            }
        }
        if placed.ends_with_newline {
            cursor += 1;
        }
        // Insert bars immediately before the glyphs so text-color overrides include them.
        // Keeping their indices before every glyph also keeps color-glyph detection accurate.
        let insertion = row.visuals.glyph_vertex_range.start;
        let previous_len = row.visuals.mesh.vertices.len();
        for (rect, color) in bars {
            row.visuals.mesh.add_colored_rect(rect, color);
        }
        let extra = row.visuals.mesh.vertices.len() - previous_len;
        if extra != 0 {
            row.visuals.mesh.vertices[insertion..].rotate_right(extra);
            for index in &mut row.visuals.mesh.indices {
                let old = *index as usize;
                if old >= previous_len {
                    *index = (insertion + old - previous_len) as u32;
                } else if old >= insertion {
                    *index += extra as u32;
                }
            }
            for glyph in &mut row.glyphs {
                glyph.first_vertex += extra as u32;
            }
            row.visuals.glyph_vertex_range.end += extra;
        }
        let bounds = row.visuals.mesh.calc_bounds();
        let lift = -bounds.top().min(0.);
        let old_height = row.size.y;
        row.size.y = old_height.max(bounds.bottom()) + lift;
        if lift > 0. {
            row.visuals.mesh.translate(Vec2::new(0., lift));
            for glyph in &mut row.glyphs {
                glyph.pos.y += lift;
            }
        }
        row.visuals.mesh_bounds = row.visuals.mesh.calc_bounds();
        placed.pos.y += added_height;
        added_height += row.size.y - old_height;
        galley.rect = galley.rect.union(Rect::from_min_size(placed.pos, row.size));
        galley.mesh_bounds = galley.mesh_bounds.union(row.visuals.mesh_bounds.translate(placed.pos.to_vec2()));
        galley.num_vertices += row.visuals.mesh.vertices.len();
        galley.num_indices += row.visuals.mesh.indices.len();
    }
    Arc::new(galley)
}
