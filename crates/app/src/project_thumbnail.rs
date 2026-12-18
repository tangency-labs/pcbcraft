//! Read-only Home previews, preferring a populated board over its schematic.
use egui::{Painter, Rect};
#[cfg(any(test, not(target_arch = "wasm32")))]
use pcbcraft_engine::Project;

#[cfg(not(target_arch = "wasm32"))]
mod cache;
#[cfg(any(test, not(target_arch = "wasm32")))]
mod layout;

/// Fit transparent board renders to the same card geometry on desktop and web.
pub(crate) fn paint_texture(painter: &Painter, rect: Rect, texture: &egui::TextureHandle) {
    use egui::{Color32, Pos2};
    let size = texture.size_vec2();
    let scale = (rect.width() / size.x).min(rect.height() / size.y);
    let destination = Rect::from_center_size(rect.center(), size * scale);
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    painter.image(texture.id(), destination, uv, Color32::WHITE);
}

#[cfg(any(test, not(target_arch = "wasm32")))]
/// Cached presentation from one saved project snapshot. Preparation never opens a session.
#[derive(Debug)]
pub(crate) enum Thumbnail {
    #[cfg(not(target_arch = "wasm32"))]
    ThreeD(crate::render_workspace::Thumbnail),
    Layout(layout::Thumbnail),
    Schematic(crate::schematic_canvas::Thumbnail),
}

#[cfg(any(test, not(target_arch = "wasm32")))]
impl Thumbnail {
    /// Use the first populated board in saved order. Unsupported 3D geometry falls back to
    /// layout, and projects without usable board content retain their schematic preview.
    pub(crate) fn new(project: &Project) -> Option<Self> {
        Self::prepare(project, None)
    }

    /// Signal an optional second pass only for uncached, populated primary boards.
    pub(super) fn prepare(
        project: &Project,
        #[cfg_attr(target_arch = "wasm32", allow(unused_variables))] mut defer: Option<&mut bool>,
    ) -> Option<Self> {
        #[cfg(not(target_arch = "wasm32"))]
        let cache = project.boards().find(|board| layout::has_content(*board)).and_then(|_| cache::Cache::for_project(project));
        for board in project.boards().filter(|board| layout::has_content(*board)) {
            #[cfg(not(target_arch = "wasm32"))]
            {
                if let Some(image) = cache.as_ref().and_then(|cache| cache.get(board.target.board)) {
                    return Some(Self::ThreeD(crate::render_workspace::Thumbnail::from_pixels(image)));
                }
                if let Some(upgrade) = defer.as_deref_mut()
                    && project.board_target() == Some(board.target)
                    && !project.placed_models().is_empty()
                {
                    if let Some(preview) = crate::render_workspace::Thumbnail::bare(board) {
                        *upgrade = true;
                        return Some(Self::ThreeD(preview));
                    }
                } else if let Some(preview) = crate::render_workspace::Thumbnail::new(board, project) {
                    if let Some(cache) = &cache
                        && let Some(image) = preview.pixels_for_cache()
                    {
                        cache.put(board.target.board, &image);
                    }
                    return Some(Self::ThreeD(preview));
                }
            }
            if let Some(preview) = layout::Thumbnail::new(board) {
                return Some(Self::Layout(preview));
            }
        }
        crate::schematic_canvas::Thumbnail::new(project).map(Self::Schematic)
    }

    /// Board previews are admitted only with meaningful content. Schematic previews can
    /// still represent an empty sheet using Home's existing empty state.
    pub(crate) fn is_empty(&self) -> bool {
        matches!(self, Self::Schematic(preview) if preview.is_empty())
    }

    /// Draw a cached preview within the card using its existing clipping and paper settings.
    pub(crate) fn paint(&self, painter: &Painter, rect: Rect, appearance: pcbcraft_chrome::paper::Appearance) {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::ThreeD(preview) => preview.paint(painter, rect),
            Self::Layout(preview) => preview.paint(painter, rect, appearance),
            Self::Schematic(preview) => preview.paint(painter, rect, appearance),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::{Session, schematic::Point};
    use serde_json::json;

    /// An initialized but unpopulated board leaves the schematic thumbnail available.
    /// A routed board without a closed outline uses layout on every target.
    #[test]
    fn board_content_and_outline_control_the_fallback() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let original = session.snapshot().unwrap();
        assert!(matches!(Thumbnail::new(&original), Some(Thumbnail::Schematic(_))));
        let board = original.boards().next().unwrap();
        let layer = board.setup().unwrap().copper_stack().next().unwrap().layer;
        session
            .apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({
                    "board":board.target.board,"layer":layer,"width_nm":250_000,
                    "points":[Point{x_nm:0,y_nm:0},Point{x_nm:5_000_000,y_nm:0}],
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
        let project = session.snapshot().unwrap();
        let before = pcbcraft_engine::persistence::encode_documents(project.clone()).unwrap();
        let preview = Thumbnail::new(&project).unwrap();
        assert!(matches!(preview, Thumbnail::Layout(_)));
        assert!(!preview.is_empty());
        assert_eq!(pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }

    /// Demos use the same preferred preview type as recent projects.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn bundled_board_previews_prefer_available_3d() {
        for example in &crate::example_projects::EXAMPLES {
            let project = example.decode().unwrap();
            assert!(matches!(Thumbnail::new(&project), Some(Thumbnail::ThreeD(_))), "{}", example.id);
        }
    }
}
