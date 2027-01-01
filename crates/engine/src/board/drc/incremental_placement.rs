//! Reuse courtyard, silkscreen and drill-spacing findings across edits to one open board.
//!
//! Each update captures the courtyards, legend ink, mask openings and holes of the whole
//! board again, which takes time at least linear in the board (index builds are n log n);
//! each changed courtyard queries same-face courtyards with intersecting bounds, and any
//! copper change repeats every hole's copper window query, though not its measurements.
//! The pair and gap decisions, the costly part, are repeated only where an input of that
//! decision changed (unless a family's captured order or rules force a full check); every
//! other finding is kept.

use super::{
    Contour, Findings, MAX_LISTED, MAX_PAGE_OFFSET, Page, Report, Violation,
    courtyard::Courtyard,
    holes::{self, Hole, HoleCheck},
    silkscreen,
};
use crate::{
    CommandError,
    board::{
        clearance::{Authority, ClearanceQuery, Object, index::Tree},
        rules::HoleSpacing,
        view::BoardView,
    },
};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// Courtyard overlap, silkscreen clearance and hole-spacing findings of one open board,
/// equal to the findings of those kinds in an ordinary design check of the same snapshot:
/// `courtyard_overlap`, `silkscreen_clearance`, `silkscreen_unavailable`, `hole_to_hole` and
/// `hole_to_copper`. Courtyard rule-area findings and every other kind stay with the ordinary
/// design check. [`Self::report`] lists the first capped page of these findings with exact
/// totals, and [`Self::report_page`] reads any later page over the cached findings.
pub struct PlacementCheck {
    query: ClearanceQuery,
    courtyards: Courtyards,
    silk: Silk,
    holes: Holes,
    reused: PlacementReuse,
    report: Report,
}

/// How many objects kept their findings from the prior result in the last update: courtyards,
/// legend ink objects and holes (counted once for their hole-to-copper findings). A new check
/// and a family checked in full count zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlacementReuse {
    pub courtyards: usize,
    pub inks: usize,
    pub holes: usize,
}

impl PlacementCheck {
    /// Check a complete, canonical query in full. Disposable routing and teardrop projections
    /// are refused even when their source authority is current.
    pub fn new(query: ClearanceQuery) -> Result<Self, CommandError> {
        let view = query.complete_view()?;
        let courtyards = Courtyards::full(capture_courtyards(view));
        let silk = Silk::full(view);
        let holes = Holes::full(&query, view);
        let report = report(&query, view, &courtyards, &silk, &holes, Page::default());
        Ok(Self { query, courtyards, silk, holes, reused: PlacementReuse::default(), report })
    }

    /// Advance to a complete capture of the same open board at the same or a later revision.
    /// Findings whose inputs did not change are kept; the rest are decided again with the
    /// ordinary predicates. A family whose captured order or rules changed is checked in full.
    /// Refusals (another board, session or opening, an older revision, a projection) leave the
    /// previous result and authority untouched.
    pub fn update(&mut self, query: ClearanceQuery) -> Result<(), CommandError> {
        if !self.authority().same_open_board(query.authority()) || query.authority().revision() < self.authority().revision() {
            return Err(CommandError::InvalidParams("placement check requires the same open board and a nondecreasing revision".into()));
        }
        let view = query.complete_view()?;
        let (courtyards, reused_courtyards) = self.courtyards.update(capture_courtyards(view));
        let (silk, inks) = self.silk.update(view);
        let (holes, reused_holes) = self.holes.update(&self.query, &query, view);
        self.report = report(&query, view, &courtyards, &silk, &holes, Page::default());
        self.reused = PlacementReuse { courtyards: reused_courtyards, inks, holes: reused_holes };
        self.courtyards = courtyards;
        self.silk = silk;
        self.holes = holes;
        self.query = query;
        Ok(())
    }

    /// Snapshot authority. Consumers must check `is_current` before displaying findings as current.
    pub fn authority(&self) -> &Authority {
        self.query.authority()
    }

    /// The default first page of findings in the same order and representation as ordinary DRC.
    /// When `next` or `next_offset` is present, read later pages from [`Self::report_page`].
    pub fn report(&self) -> &Report {
        &self.report
    }

    /// Build one page of the cached placement findings in the same canonical order as
    /// [`Self::report`], continuing from an earlier report's `next` cursor or `next_offset`
    /// without re-running the board checks. Validates page bounds to match [`Page::from_params`]:
    /// `limit` must be in `1..=MAX_LISTED`, `offset` must be at most [`MAX_PAGE_OFFSET`], and
    /// `offset` may not be combined with `after`.
    pub fn report_page(&self, page: Page) -> Result<Report, CommandError> {
        if page.limit == 0 || page.limit > MAX_LISTED {
            return Err(CommandError::InvalidParams(format!("limit must be an integer from 1 to {MAX_LISTED}")));
        }
        if page.after.is_some() && page.offset != 0 {
            return Err(CommandError::InvalidParams("give either offset or after, not both".into()));
        }
        if page.offset > MAX_PAGE_OFFSET as usize {
            return Err(CommandError::InvalidParams(format!(
                "offset must be an integer from 0 to {MAX_PAGE_OFFSET}; read later findings with after set to the report's next cursor"
            )));
        }
        let view = self.query.complete_view()?;
        Ok(report(&self.query, view, &self.courtyards, &self.silk, &self.holes, page))
    }

    /// What the last update kept from the prior result.
    pub fn reused(&self) -> PlacementReuse {
        self.reused
    }
}

/// Push the families in the order of the design check, with its report rules and provenance,
/// listing the requested page of the canonical finding order.
fn report(query: &ClearanceQuery, view: BoardView<'_>, courtyards: &Courtyards, silk: &Silk, holes: &Holes, page: Page) -> Report {
    let mut found = Findings::new(page);
    for (_, finding) in courtyards.pairs.iter().flatten() {
        found.push(finding.clone());
    }
    for finding in silk.errors.iter().chain(silk.inks.iter().flatten()) {
        found.push(finding.clone());
    }
    for (pairs, copper) in holes.pairs.iter().zip(&holes.copper) {
        for finding in pairs.iter().map(|(_, finding)| finding).chain(copper) {
            found.push(finding.clone());
        }
    }
    if let Some(page) = found.replay() {
        return report(query, view, courtyards, silk, holes, page);
    }
    let authority = query.authority();
    let class_rules = authority.class_rules().filter(|context| !context.policies.is_empty()).cloned();
    found.finish(view, authority.rules().clone(), class_rules)
}

/// Findings of pairs `(i, j)` with `i < j`, listed under `i` by ascending `j`.
type Pairs = Vec<Vec<(usize, Violation)>>;

/// For each current item, its unchanged prior index, if any. `None` when the unchanged items
/// are not in their prior relative order, so prior pair orientation cannot be kept.
fn unchanged<K: std::hash::Hash + Eq, T>(
    prior: &[(K, T)],
    current: impl IntoIterator<Item = (K, T)>,
    same: impl Fn(&T, &T) -> bool,
) -> Option<Vec<Option<usize>>> {
    let index: HashMap<&K, usize> = prior.iter().enumerate().map(|(i, (key, _))| (key, i)).collect();
    if index.len() != prior.len() {
        return None;
    }
    let previous: Vec<_> = current.into_iter().map(|(key, value)| index.get(&key).copied().filter(|&old| same(&prior[old].1, &value))).collect();
    previous.iter().flatten().is_sorted_by(|a, b| a < b).then_some(previous)
}

/// Keep prior pairs between two unchanged items and decide again every pair with a changed or
/// new item, among that item's `near` candidates. `near` must be symmetric (`j` in `near(i)`
/// whenever `i` in `near(j)`), duplicate-free, and include every pair `measure` could report.
/// Unordered pairs are measured once in `(i.min(j), i.max(j))` order without retaining keys
/// for rejected pairs: when both endpoints changed, only the visit with `changed < other`
/// measures the pair.
fn carry_pairs(
    prior: &Pairs,
    previous: &[Option<usize>],
    near: impl Fn(usize) -> Vec<usize>,
    measure: impl Fn(usize, usize) -> Option<Violation>,
) -> Pairs {
    let mut current = vec![None; prior.len()];
    for (new, old) in previous.iter().enumerate() {
        if let Some(old) = old {
            current[*old] = Some(new);
        }
    }
    let mut pairs: Pairs = vec![Vec::new(); previous.len()];
    for (new, old) in previous.iter().enumerate() {
        let Some(old) = old else { continue };
        pairs[new].extend(prior[*old].iter().filter_map(|(j, finding)| Some((current[*j]?, finding.clone()))));
    }
    for changed in (0..previous.len()).filter(|&i| previous[i].is_none()) {
        for other in near(changed) {
            if other == changed || (previous[other].is_none() && other < changed) {
                continue;
            }
            let (first, second) = (changed.min(other), changed.max(other));
            if let Some(finding) = measure(first, second) {
                pairs[first].push((second, finding));
            }
        }
    }
    for list in &mut pairs {
        list.sort_by_key(|(j, _)| *j);
    }
    pairs
}

/// Widen integer courtyard bounds into finite `f64` bounds so rounding never drops an
/// overlapping pair.
fn courtyard_bounds_f64(bounds: [i64; 4]) -> [f64; 4] {
    let min = |v: i64| {
        let f = v as f64;
        if (f as i128) > i128::from(v) { f.next_down() } else { f }
    };
    let max = |v: i64| {
        let f = v as f64;
        if (f as i128) < i128::from(v) { f.next_up() } else { f }
    };
    [min(bounds[0]), min(bounds[1]), max(bounds[2]), max(bounds[3])]
}

/// Same-face bounds index for courtyards: front (0) and back (1), preserving capture order.
struct CourtyardIndex {
    faces: [(Vec<usize>, Tree); 2],
}

impl CourtyardIndex {
    /// Index captured courtyards by placement side so pair queries visit only same-face
    /// courtyards with intersecting bounds.
    fn new(courtyards: &[Courtyard]) -> Self {
        let mut sources = [Vec::new(), Vec::new()];
        let mut bounds = [Vec::new(), Vec::new()];
        for (index, courtyard) in courtyards.iter().enumerate() {
            let side = usize::from(courtyard.bottom());
            sources[side].push(index);
            bounds[side].push(courtyard_bounds_f64(courtyard.bounds()));
        }
        let [front_src, back_src] = sources;
        let [front_bounds, back_bounds] = bounds;
        Self { faces: [(front_src, Tree::new(front_bounds)), (back_src, Tree::new(back_bounds))] }
    }

    /// Same-face courtyard indices whose bounds meet `courtyard`'s bounds, in ascending order.
    fn candidates(&self, courtyard: &Courtyard) -> Vec<usize> {
        let (source, tree) = &self.faces[usize::from(courtyard.bottom())];
        tree.candidates(courtyard_bounds_f64(courtyard.bounds()), 0.0).into_iter().map(|i| source[i]).collect()
    }
}

fn capture_courtyards(view: BoardView<'_>) -> Vec<Courtyard> {
    view.footprints().filter_map(|footprint| Courtyard::capture(&footprint)).collect()
}

/// Courtyards in placement order and the overlap findings of each with later courtyards.
struct Courtyards {
    courtyards: Vec<Courtyard>,
    pairs: Pairs,
}

impl Courtyards {
    fn full(courtyards: Vec<Courtyard>) -> Self {
        let previous = vec![None; courtyards.len()];
        Self::with(courtyards, &Vec::new(), &previous)
    }

    /// An overlap depends only on the two captured courtyards, so a pair of unchanged
    /// courtyards keeps its finding unless prior ids repeat or change order. Each changed or
    /// new courtyard is compared against same-face courtyards with intersecting bounds.
    fn update(&self, courtyards: Vec<Courtyard>) -> (Self, usize) {
        let prior: Vec<_> = self.courtyards.iter().map(|courtyard| (courtyard.id(), courtyard)).collect();
        let Some(previous) = unchanged(&prior, courtyards.iter().map(|courtyard| (courtyard.id(), courtyard)), |a, b| a == b) else {
            return (Self::full(courtyards), 0);
        };
        let reused = previous.iter().flatten().count();
        (Self::with(courtyards, &self.pairs, &previous), reused)
    }

    /// Keep prior overlaps between unchanged courtyards and check each changed or new
    /// courtyard against same-face courtyards with intersecting bounds.
    fn with(courtyards: Vec<Courtyard>, prior: &Pairs, previous: &[Option<usize>]) -> Self {
        let index = previous.iter().any(Option::is_none).then(|| CourtyardIndex::new(&courtyards));
        let pairs = carry_pairs(
            prior,
            previous,
            |i| index.as_ref().map_or_else(Vec::new, |index| index.candidates(&courtyards[i])),
            |i, j| courtyards[i].overlap(&courtyards[j]),
        );
        Self { courtyards, pairs }
    }
}

/// The resolved legend check, its setup and aperture errors, and each ink object's findings.
struct Silk {
    check: silkscreen::Check,
    errors: Vec<Violation>,
    inks: Vec<Vec<Violation>>,
}

impl Silk {
    /// Capture every footprint's legend and the openings near it, as ordinary DRC does: at the
    /// board's `pad_clearance_nm`, without a requested override. Returns the setup and aperture
    /// errors with the check that gives each ink object's findings.
    fn capture(view: BoardView<'_>) -> (Vec<Violation>, silkscreen::Check) {
        let mut capture = silkscreen::Capture::new(view);
        for footprint in view.footprints() {
            capture.footprint(view, &footprint);
        }
        capture.resolve(view, view.silkscreen().pad_clearance_nm)
    }

    fn full(view: BoardView<'_>) -> Self {
        let (errors, check) = Self::capture(view);
        let inks = check.inks().iter().map(|ink| check.ink_findings(ink)).collect();
        Self { check, errors, inks }
    }

    /// An ink object's findings depend on its strokes and face, the clearance and the openings
    /// near its strokes. It keeps them when the first three are equal and no opening object
    /// that changed, appeared or vanished on its face lies (before or after) within the
    /// clearance of a stroke's bounds. The errors are captured again each time.
    fn update(&self, view: BoardView<'_>) -> (Self, usize) {
        let (errors, check) = Self::capture(view);
        let clearance = check.clearance();
        if clearance != self.check.clearance() {
            let inks = check.inks().iter().map(|ink| check.ink_findings(ink)).collect();
            return (Self { check, errors, inks }, 0);
        }
        let changed = [0, 1].map(|side| changed_openings(self.check.openings(side), check.openings(side)));
        let mut prior = HashMap::<&str, Option<usize>>::new();
        for (index, ink) in self.check.inks().iter().enumerate() {
            // An item named twice is never matched, so its findings are always decided again.
            prior.entry(&ink.item).and_modify(|slot| *slot = None).or_insert(Some(index));
        }
        let mut reused = 0;
        let inks = check
            .inks()
            .iter()
            .map(|ink| {
                let kept = prior.get(&*ink.item).copied().flatten().filter(|&old| {
                    let before = &self.check.inks()[old];
                    before.side == ink.side
                        && before.strokes == ink.strokes
                        && ink.strokes.iter().all(|stroke| changed[ink.side].candidates(stroke.bounds(), clearance + 1.0).is_empty())
                });
                match kept {
                    Some(old) => {
                        reused += 1;
                        self.inks[old].clone()
                    }
                    None => check.ink_findings(ink),
                }
            })
            .collect();
        (Self { check, errors, inks }, reused)
    }
}

/// Index the bounds, before and after, of every opening object whose ordered shapes differ.
fn changed_openings(before: &[silkscreen::Shape], after: &[silkscreen::Shape]) -> Tree {
    fn group(shapes: &[silkscreen::Shape]) -> HashMap<&str, Vec<&Contour>> {
        let mut items = HashMap::<&str, Vec<&Contour>>::new();
        for shape in shapes {
            items.entry(&shape.item).or_default().push(&shape.contour);
        }
        items
    }
    let (old, new) = (group(before), group(after));
    let mut bounds = Vec::new();
    for (item, contours) in old.iter().chain(&new) {
        if old.get(item) != new.get(item) {
            bounds.extend(contours.iter().map(|contour| contour.bounds()));
        }
    }
    Tree::new(bounds)
}

/// Holes in report order, their pair findings, and each hole's hole-to-copper findings.
struct Holes {
    rules: HoleSpacing,
    copper_layers: Vec<Uuid>,
    /// Hole name and occurrence of that name, with the hole.
    holes: Vec<((String, usize), Hole)>,
    pairs: Pairs,
    copper: Vec<Vec<Violation>>,
}

impl Holes {
    fn check(query: &ClearanceQuery, view: BoardView<'_>) -> (HoleSpacing, HoleCheck) {
        let rules = query.authority().rules().hole_spacing;
        let check = HoleCheck::new(view, query.geometry(), holes::board_holes(view), &rules);
        (rules, check)
    }

    fn full(query: &ClearanceQuery, view: BoardView<'_>) -> Self {
        let (rules, check) = Self::check(query, view);
        let previous = vec![None; check.holes().len()];
        let copper = (0..previous.len()).map(|index| check.copper_findings(index, query.geometry())).collect();
        Self::with(rules, &check, query, &Vec::new(), &previous, copper)
    }

    /// A hole pair depends only on the two holes (their drilled contours and layers and, for
    /// vias, everything that can make them copies) and the rule. A hole's copper
    /// findings depend on its contour, its own copper and the copper in its window, with
    /// their kinds, layers, intended nets and contact islands; they are kept when none of that
    /// copper changed. Changed copper is expanded to its whole old and new islands, since a
    /// split or merge changes which copper counts as the hole's own net.
    fn update(&self, before: &ClearanceQuery, after: &ClearanceQuery, view: BoardView<'_>) -> (Self, usize) {
        let (rules, check) = Self::check(after, view);
        let geometry = after.geometry();
        let current = keyed(&check);
        let previous =
            if rules == self.rules && check.copper_layers() == self.copper_layers { unchanged(&self.holes, current, |a, b| a == b) } else { None };
        let Some(previous) = previous else { return (Self::full(after, view), 0) };
        let affected = if rules.hole_to_copper_nm.is_some() { changed_copper(before, after) } else { BTreeSet::new() };
        let mut reused = 0;
        let copper = previous
            .iter()
            .enumerate()
            .map(|(index, old)| {
                let kept = old.filter(|&old| {
                    let hole = &check.holes()[index].name;
                    !affected.contains(hole.as_str())
                        && self.copper[old].iter().all(|finding| finding.items.iter().all(|item| !affected.contains(item.as_str())))
                        && (affected.is_empty()
                            || check.copper_candidates(index, geometry).iter().all(|&item| !affected.contains(geometry.items[item].name.as_str())))
                });
                match kept {
                    Some(old) => {
                        reused += 1;
                        self.copper[old].clone()
                    }
                    None => check.copper_findings(index, geometry),
                }
            })
            .collect();
        (Self::with(rules, &check, after, &self.pairs, &previous, copper), reused)
    }

    fn with(
        rules: HoleSpacing,
        check: &HoleCheck,
        query: &ClearanceQuery,
        prior: &Pairs,
        previous: &[Option<usize>],
        copper: Vec<Vec<Violation>>,
    ) -> Self {
        let geometry = query.geometry();
        let pairs = carry_pairs(prior, previous, |index| check.pair_candidates(index, geometry), |i, j| check.measure_pair(i, j));
        Self { rules, copper_layers: check.copper_layers().to_vec(), holes: keyed(check), pairs, copper }
    }
}

/// Key each hole by its name and the occurrence of that name, as one object can drill several.
fn keyed(check: &HoleCheck) -> Vec<((String, usize), Hole)> {
    let mut seen = HashMap::<&str, usize>::new();
    check
        .holes()
        .iter()
        .map(|hole| {
            let occurrence = seen.entry(&hole.name).or_default();
            *occurrence += 1;
            ((hole.name.clone(), *occurrence - 1), hole.clone())
        })
        .collect()
}

/// Names of copper objects whose ordered items differ in kind, contour, layers, opening flag or
/// intended nets, or that appeared or vanished, with every object of their old and new islands.
fn changed_copper<'a>(before: &'a ClearanceQuery, after: &'a ClearanceQuery) -> BTreeSet<&'a str> {
    let group = |query: &'a ClearanceQuery| {
        let mut items = HashMap::<&'a str, Vec<&'a Object>>::new();
        for item in query.objects() {
            items.entry(item.name.as_str()).or_default().push(item);
        }
        items
    };
    let same = |a: &Object, b: &Object| {
        a.kind == b.kind && a.contour == b.contour && a.layers == b.layers && a.mechanical == b.mechanical && a.intended_nets == b.intended_nets
    };
    let (old, new) = (group(before), group(after));
    let mut seeds = BTreeSet::new();
    for (name, items) in &old {
        if new.get(name).is_none_or(|others| others.len() != items.len() || !items.iter().zip(others).all(|(a, b)| same(a, b))) {
            seeds.insert(*name);
        }
    }
    seeds.extend(new.keys().filter(|name| !old.contains_key(*name)));
    let mut affected = seeds.clone();
    for query in [before, after] {
        let items = query.objects();
        for island in &query.geometry().members {
            if island.iter().any(|&i| seeds.contains(items[i].name.as_str())) {
                affected.extend(island.iter().map(|&i| items[i].name.as_str()));
            }
        }
    }
    affected
}

#[cfg(test)]
mod tests;
