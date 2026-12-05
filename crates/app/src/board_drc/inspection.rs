//! Snapshot-only preparation for one activated row. The click never copies the row or walks copper.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use pcbcraft_engine::{
    SheetTarget,
    board::{
        drc::{CheckProgress, CheckSource, Report},
        view::ExtentTracker,
    },
    schematic::Point,
    selection::Selection,
};
use uuid::Uuid;

use super::{
    jobs::Work,
    overlay::{Cue, FindingSelection},
};

#[derive(Debug, Default)]
pub(crate) struct Counterparts {
    pub first_sheet: Option<SheetTarget>,
    pub schematic: HashMap<SheetTarget, (Point, Arc<Selection>)>,
    pub footprints: BTreeSet<String>,
    #[cfg(test)]
    pub symbols_visited: usize,
}

impl Counterparts {
    pub(crate) fn insert(&mut self, sheet: SheetTarget, unit: &pcbcraft_engine::schematic::SymbolPlacement) {
        self.first_sheet.get_or_insert(sheet);
        let (_, selection) = self.schematic.entry(sheet).or_insert_with(|| (unit.position, Arc::default()));
        Arc::make_mut(selection).symbols.insert(unit.id());
    }
}

#[derive(Debug)]
pub(super) struct Resolved {
    pub index: usize,
    pub at: Point,
    pub selection: FindingSelection,
    pub counterparts: Counterparts,
}

#[derive(Default)]
struct PlacementTargets {
    whole: bool,
    pads: BTreeSet<String>,
}

struct ActivePlacement {
    owner: String,
    targets: PlacementTargets,
    index: usize,
    tracker: ExtentTracker,
}

pub(super) struct Job {
    source: CheckSource,
    report: Arc<Report>,
    output: Option<Resolved>,
    next_address: usize,
    copper: BTreeSet<Uuid>,
    placements: BTreeMap<String, PlacementTargets>,
    placement: Option<ActivePlacement>,
    parts: BTreeSet<u64>,
    symbols: (usize, usize),
}

impl Job {
    pub fn new(source: CheckSource, report: Arc<Report>, index: usize) -> Option<Self> {
        let at = report.violations.get(index)?.at;
        Some(Self {
            source,
            report,
            output: Some(Resolved { index, at, selection: FindingSelection::default(), counterparts: Counterparts::default() }),
            next_address: 0,
            copper: BTreeSet::new(),
            placements: BTreeMap::new(),
            placement: None,
            parts: BTreeSet::new(),
            symbols: (0, 0),
        })
    }
}

impl Work for Job {
    type Output = Resolved;
    type Source = CheckSource;

    fn source(&self) -> &CheckSource {
        &self.source
    }

    fn progress(&self) -> CheckProgress {
        self.output.as_ref().map_or(CheckProgress { stage: "Finding ready", completed: 1, total: 1 }, |out| CheckProgress {
            stage: "Preparing finding",
            completed: self.next_address,
            total: self.report.violations[out.index].items.len(),
        })
    }

    fn step(&mut self, budget: usize) -> bool {
        let Some(out) = &mut self.output else { return true };
        let Some(view) = self.source.board_view() else { return true };
        let items = &self.report.violations[out.index].items;
        for _ in 0..budget {
            if let Some(item) = items.get(self.next_address) {
                self.next_address += 1;
                if let Some((owner, number)) = item.split_once(':') {
                    self.placements.entry(owner.to_owned()).or_default().pads.insert(number.to_owned());
                } else if let Ok(id) = Uuid::try_parse(item) {
                    if self.copper.insert(id) {
                        let tracks = view.tracks();
                        let vias = view.vias();
                        if let Ok(i) = tracks.binary_search_by_key(&id, |track| track.id) {
                            let track = &tracks[i];
                            let ends = [track.start, track.end];
                            out.selection.add(Cue::Track(ends), ends, (track.width_nm + 1) / 2);
                        } else if let Ok(i) = vias.binary_search_by_key(&id, |via| via.id) {
                            let via = &vias[i];
                            let radius_nm = (via.diameter_nm + 1) / 2;
                            out.selection.add(Cue::Via { at: via.at, radius_nm }, [via.at], radius_nm);
                        }
                    }
                } else if view.inspection_footprint(item).is_some() {
                    self.placements.entry(item.clone()).or_default().whole = true;
                }
            } else if let Some(active) = &mut self.placement {
                if let Some(footprint) = view.inspection_footprint(&active.owner) {
                    if active.targets.whole {
                        let total = footprint.extent_item_count();
                        if active.index < total {
                            if !active.targets.pads.is_empty() {
                                if let Some(number) = footprint.pad_number(active.index)
                                    && active.targets.pads.contains(number)
                                {
                                    for corners in footprint.pad_land_corners(active.index) {
                                        out.selection.add(Cue::Pad(corners), corners, 0);
                                    }
                                } else if let Some((number, corners)) = footprint.extent_pad_copper_artwork(active.index)
                                    && active.targets.pads.contains(number)
                                {
                                    out.selection.add(Cue::Pad(corners), corners, 0);
                                }
                            }
                            if let Some(bounds) = footprint.extent_item(active.index, &mut active.tracker) {
                                out.selection.include(bounds, 0);
                            }
                            active.index += 1;
                        } else {
                            self.placement = None;
                        }
                    } else if active.index < footprint.pad_count() {
                        if let Some(number) = footprint.pad_number(active.index)
                            && active.targets.pads.contains(number)
                        {
                            for corners in footprint.pad_land_corners(active.index) {
                                out.selection.add(Cue::Pad(corners), corners, 0);
                            }
                        }
                        active.index += 1;
                    } else {
                        let artwork_index = active.index - footprint.pad_count();
                        if artwork_index < footprint.layer_artwork_count() {
                            if let Some((number, corners)) = footprint.pad_copper_artwork(artwork_index)
                                && active.targets.pads.contains(number)
                            {
                                out.selection.add(Cue::Pad(corners), corners, 0);
                            }
                            active.index += 1;
                        } else {
                            self.placement = None;
                        }
                    }
                } else {
                    self.placement = None;
                }
            } else if let Some((owner, targets)) = self.placements.pop_first() {
                if view.inspection_footprint(&owner).is_none() {
                    continue;
                }
                if let Some(part) = view.footprint_part(&owner) {
                    self.parts.insert(part);
                }
                out.counterparts.footprints.insert(owner.clone());
                if targets.whole || !targets.pads.is_empty() {
                    self.placement = Some(ActivePlacement { owner, targets, index: 0, tracker: ExtentTracker::default() });
                }
            } else if !self.parts.is_empty()
                && let Some((sheet, part, unit)) = view.next_sheet_symbol(&mut self.symbols)
            {
                #[cfg(test)]
                {
                    out.counterparts.symbols_visited += 1;
                }
                if self.parts.contains(&part) {
                    out.counterparts.insert(sheet, unit);
                }
            } else {
                return true;
            }
        }
        false
    }

    fn take_output(&mut self) -> Result<Option<Self::Output>, String> {
        Ok(self.output.take())
    }
}
