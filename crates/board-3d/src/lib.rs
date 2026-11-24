//! The 3D board view without a window: a scene derived from one addressed board, an
//! orthographic camera with orbit, pan, zoom and named views, and a reference renderer that
//! writes the same pixels in headless runs as in the viewport.
//!
//! The scene and camera do not depend on a graphics device. A hardware renderer can draw the
//! same scene through the same camera; the software renderer stays the reference for snapshots.
//! Measurements and section planes are read from the same scene.
//! Nothing here edits a project, makes an undo step or is saved.

pub mod camera;
pub mod measure;
pub mod render;
pub mod scene;
pub mod section;

pub use camera::{Camera, NamedView};
pub use pcbcraft_board_solid::Thickness;
pub use render::{Difference, Image, render, snapshot};
pub use scene::{BodyKind, Hole, Scene, SceneBody};

/// Why a scene or a snapshot could not be made.
#[derive(Debug)]
pub enum Error {
    /// The board solid could not be built or tessellated; the geometry code says why.
    Geometry(pcbcraft_geometry::GeometryError),
    /// A snapshot side was zero or above [`render::MAX_SIDE`].
    InvalidSize { width: u32, height: u32 },
    /// A PNG could not be encoded or decoded.
    Png(String),
    /// A section tilt was outside ±[`section::MAX_TILT_DEG`] degrees or not a number.
    InvalidTilt(f64),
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
            Self::InvalidTilt(tilt) => write!(f, "section tilt {tilt}° must be between -{0}° and {0}°", section::MAX_TILT_DEG),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests;
