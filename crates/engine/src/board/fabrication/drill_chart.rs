//! The drill chart of one fabrication export: a row for every tool of each drill file written.

use super::{DRILL_DECIMALS, DrillHits, DrillPlating, DrillTool, mm};
use crate::board::finished_hole::FinishedHole;
use serde::Serialize;
use std::collections::BTreeMap;

/// One drill tool as its drill file declares it, and how many holes that file drills with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DrillChartRow {
    /// The drill file the tool belongs to.
    pub plating: DrillPlating,
    /// For a blind or buried via file, the 1-based copper layers its holes run between, counted
    /// from the top; absent for the files that cross the whole board.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<[usize; 2]>,
    /// The tool number declared in that file; `T1` is 1.
    pub tool: usize,
    /// The tool diameter as written, in nanometres: every hole or slot width that rounds to this
    /// 0.001 mm size is cut with this one tool.
    pub diameter_nm: i64,
    /// The diameter exactly as the tool declaration writes it, in millimeters.
    pub size_mm: String,
    /// Tolerance and press-fit of the holes, when they have either.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_hole: Option<FinishedHole>,
    /// Round hits and finished slots cut with this tool.
    pub count: usize,
}

/// The drill tools of one export: the plated file's tools first, then those of each blind or
/// buried via file from the top layers down, then the non-plated file's, each in declaration order. It is generated with the drill files, never edited by hand.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DrillChart {
    pub rows: Vec<DrillChartRow>,
}

impl DrillChart {
    /// Describe the hole census handed to the drill writer. Tools are numbered as the writer
    /// numbers them: from 1 in ascending diameter, one per tolerance and press-fit, separately in each file. A non-plated census
    /// with no holes writes no file and contributes no rows.
    pub(super) fn new(plated: &DrillHits, spans: &BTreeMap<[usize; 2], DrillHits>, non_plated: &DrillHits) -> Self {
        let files = std::iter::once((DrillPlating::Plated, None, plated))
            .chain(spans.iter().map(|(layers, holes)| (DrillPlating::Plated, Some(*layers), holes)))
            .chain(std::iter::once((DrillPlating::NonPlated, None, non_plated)));
        let rows = files
            .flat_map(|(plating, layers, holes)| {
                holes.iter().enumerate().map(move |(index, (&DrillTool { diameter_nm, finished }, points))| DrillChartRow {
                    plating,
                    layers,
                    tool: index + 1,
                    diameter_nm,
                    size_mm: mm(diameter_nm, DRILL_DECIMALS),
                    finished_hole: finished,
                    count: points.len(),
                })
            })
            .collect();
        Self { rows }
    }
}
