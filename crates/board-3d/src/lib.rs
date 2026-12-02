//! Headless 3D board views without a window: a scene derived from one addressed board, an
//! orthographic camera with orbit, pan, zoom and named views, and a deterministic software
//! renderer for PNG snapshots.
//!
//! The scene and camera do not depend on a graphics device. A hardware renderer can draw the
//! same scene through the same camera; the software renderer stays the deterministic reference
//! for snapshots. Nothing here edits a project, makes an undo step or is saved.

pub mod camera;
pub mod render;
pub mod scene;

pub use camera::{Camera, NamedView};
pub use pcbcraft_board_solid::Thickness;
pub use render::{Difference, Image, render, render_cancellable, snapshot};
pub use scene::Scene;

/// Why a scene or a snapshot could not be made.
#[derive(Debug)]
pub enum Error {
    /// The board solid could not be built or tessellated; the geometry code says why.
    Geometry(pcbcraft_geometry::GeometryError),
    /// A snapshot side was zero or above [`render::MAX_SIDE`].
    InvalidSize { width: u32, height: u32 },
    /// A PNG could not be encoded or decoded.
    Png(String),
}

impl From<pcbcraft_geometry::GeometryError> for Error {
    fn from(error: pcbcraft_geometry::GeometryError) -> Self {
        Self::Geometry(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Geometry(error) => write!(f, "{error}"),
            Self::InvalidSize { width, height } => {
                write!(f, "snapshot size {width} × {height} must be between 1 and {} pixels on each side", render::MAX_SIDE)
            }
            Self::Png(message) => write!(f, "PNG: {message}"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests;
