//! Published KiCad hole post-machining geometry, kept separate from the finished through drill.

use super::{Node, nm, optional_word, unique};

/// A face recess specified independently of the through opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    Counterbore { diameter_nm: i64, depth_nm: i64 },
    Countersink { diameter_nm: i64, angle_mdeg: u32 },
}

/// Optional cuts on the physical front and back faces of a KiCad hole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PostMachining {
    pub front: Option<Cut>,
    pub back: Option<Cut>,
}

impl PostMachining {
    /// Read at most one record per physical face. A written `none` leaves that face unmachined.
    pub(super) fn read(node: &Node<'_>) -> Result<Self, &'static str> {
        Ok(Self {
            front: unique(node, "front_post_machining")?.map(cut).transpose()?.flatten(),
            back: unique(node, "back_post_machining")?.map(cut).transpose()?.flatten(),
        })
    }
}

/// Decode a bounded recess or report the unsupported mode or invalid dimension.
fn cut(node: &Node<'_>) -> Result<Option<Cut>, &'static str> {
    let dimension = |key| {
        let source: f64 = optional_word(node, key)?.ok_or(key)?.parse().map_err(|_| key)?;
        nm(source).filter(|value| (1..=100_000_000).contains(value)).ok_or(key)
    };
    match (node.args().len(), node.text(0)) {
        (1, Some("none")) => Ok(None),
        (3, Some("counterbore")) => Ok(Some(Cut::Counterbore { diameter_nm: dimension("size")?, depth_nm: dimension("depth")? })),
        (3, Some("countersink")) => {
            let angle: f64 = optional_word(node, "angle")?.ok_or("angle")?.parse().map_err(|_| "angle")?;
            let angle_mdeg = (angle * 1000.).round();
            if !(1. ..=179_999.).contains(&angle_mdeg) {
                return Err("countersink angle");
            }
            Ok(Some(Cut::Countersink { diameter_nm: dimension("size")?, angle_mdeg: angle_mdeg as u32 }))
        }
        _ => Err("hole post-machining mode or geometry"),
    }
}
