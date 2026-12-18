//! Resumable outline assembly. [`OutlineSteps`] and [`CutoutSteps`] return the same contours and
//! the same first error as [`super::outline_contours`] and [`super::validate_outline_cutouts`], but
//! advance a caller-chosen number of elementary operations per call: one vertex, one endpoint, one
//! edge pair, one containment edge, one nesting entry or one contour. Callers on a work budget
//! can yield and cancel between calls; dropping the value is the cancellation.

use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Unbounded};

use super::{BoardPoint, MAX_OUTLINE_POINTS, OutlinePath, Region, between, bounded, intersects, invalid, turn};
use crate::{GeometryError, Result};

const BAD_PATH: &str = "outline paths need bounded, distinct vertices within the board drawing limit";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Stop after the closed loops, as `closed_loops` returns them.
    Loops,
    /// Keep the nested regions for the cutout comparison.
    Regions,
    /// Flatten regions into exteriors followed by their holes, as `outline_contours` does.
    Contours,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Validate,
    Ends,
    Chain,
    Release,
    Edges,
    Pairs,
    Parents,
    Nest,
    Collect,
    Done,
}

/// One open path being followed through its matching endpoints.
struct Chain {
    points: Vec<BoardPoint>,
    first: BoardPoint,
    /// The path being copied, whether it runs backwards, and the next vertex position.
    part: Option<(usize, bool, usize)>,
}

/// Resumable [`super::outline_contours`].
pub struct OutlineSteps {
    paths: Vec<OutlinePath>,
    mode: Mode,
    stage: Stage,
    work: u64,
    failed: Option<GeometryError>,
    // Closed loops.
    path: usize,
    point: usize,
    total: usize,
    buffer: Vec<BoardPoint>,
    ends: BTreeMap<BoardPoint, Vec<usize>>,
    end: Option<BoardPoint>,
    used: Vec<bool>,
    chain: Option<Chain>,
    loops: Vec<Vec<BoardPoint>>,
    // Regions.
    owner: usize,
    edge: usize,
    edges: Vec<(usize, usize, BoardPoint, BoardPoint)>,
    pair: (usize, usize),
    parents: Vec<Vec<usize>>,
    /// Contour tested, candidate parent, parent edge and the parity so far.
    contain: (usize, usize, usize, bool),
    regions: BTreeMap<usize, Region>,
    region: usize,
    scan: usize,
    best: Option<usize>,
    released: bool,
    flattening: Option<(Region, usize)>,
    output: Vec<Region>,
    contours: Vec<Vec<BoardPoint>>,
}

impl OutlineSteps {
    /// Assemble outline centre lines into exteriors and cutouts, as [`super::outline_contours`].
    pub fn contours(paths: Vec<OutlinePath>) -> Self {
        Self::with_mode(paths, Mode::Contours)
    }

    fn with_mode(paths: Vec<OutlinePath>, mode: Mode) -> Self {
        Self {
            paths,
            mode,
            stage: Stage::Validate,
            work: 0,
            failed: None,
            path: 0,
            point: 0,
            total: 0,
            buffer: Vec::new(),
            ends: BTreeMap::new(),
            end: None,
            used: Vec::new(),
            chain: None,
            loops: Vec::new(),
            owner: 0,
            edge: 0,
            edges: Vec::new(),
            pair: (0, 1),
            parents: Vec::new(),
            contain: (0, 0, 0, false),
            regions: BTreeMap::new(),
            region: 0,
            scan: 0,
            best: None,
            released: false,
            flattening: None,
            output: Vec::new(),
            contours: Vec::new(),
        }
    }

    /// Run at most `budget` operations (at least one). `Ok(true)` once the result is ready; an
    /// error is the same one the single-call function returns, and is repeated on later calls.
    pub fn step(&mut self, budget: usize) -> Result<bool> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        for _ in 0..budget.max(1) {
            if self.stage == Stage::Done {
                return Ok(true);
            }
            self.work += 1;
            if let Err(error) = self.advance() {
                self.failed = Some(error.clone());
                return Err(error);
            }
        }
        Ok(self.stage == Stage::Done)
    }

    /// Operations performed so far.
    pub fn work(&self) -> u64 {
        self.work
    }

    /// The finished contours, in the order [`super::outline_contours`] returns them. Empty before
    /// the steps finish.
    pub fn take_contours(&mut self) -> Vec<Vec<BoardPoint>> {
        if self.stage == Stage::Done { std::mem::take(&mut self.contours) } else { Vec::new() }
    }

    fn take_paths(&mut self) -> Vec<OutlinePath> {
        std::mem::take(&mut self.paths)
    }

    fn advance(&mut self) -> Result<()> {
        match self.stage {
            Stage::Validate => self.validate(),
            Stage::Ends => self.check_ends(),
            Stage::Chain => self.chain(),
            Stage::Release => {
                // Free one endpoint list per operation instead of dropping the map at once.
                if self.ends.pop_first().is_none() {
                    self.stage = if self.mode == Mode::Loops { Stage::Done } else { Stage::Edges };
                }
                Ok(())
            }
            Stage::Edges => self.collect_edge(),
            Stage::Pairs => self.check_pair(),
            Stage::Parents => {
                self.contain_step();
                Ok(())
            }
            Stage::Nest => {
                self.nest();
                Ok(())
            }
            Stage::Collect => {
                self.collect_region();
                Ok(())
            }
            Stage::Done => Ok(()),
        }
    }

    /// One vertex of one path, or the end of a path.
    fn validate(&mut self) -> Result<()> {
        if self.paths.is_empty() {
            return Err(invalid("draw a closed Board Outline before building the substrate"));
        }
        let index = self.path;
        let Some(path) = self.paths.get(index) else {
            self.stage = Stage::Ends;
            return Ok(());
        };
        let points = &path.points;
        if self.point == 0 {
            self.total = self.total.saturating_add(points.len());
            if self.total > MAX_OUTLINE_POINTS || points.len() < if path.closed { 3 } else { 2 } {
                return Err(invalid(BAD_PATH));
            }
        }
        let (first, last) = (points[0], points[points.len() - 1]);
        if let Some(&p) = points.get(self.point) {
            if !bounded(p) || (self.point > 0 && points[self.point - 1] == p) {
                return Err(invalid(BAD_PATH));
            }
            if path.closed || first == last {
                self.buffer.push(p);
            }
            self.point += 1;
            return Ok(());
        }
        if path.closed {
            if first == last {
                return Err(invalid("a closed drawing must not repeat its first vertex"));
            }
            self.loops.push(std::mem::take(&mut self.buffer));
        } else if first == last {
            self.buffer.pop();
            self.loops.push(std::mem::take(&mut self.buffer));
        } else {
            self.ends.entry(first).or_default().push(index);
            self.ends.entry(last).or_default().push(index);
        }
        self.path += 1;
        self.point = 0;
        Ok(())
    }

    /// One endpoint: every open-path end must be shared by exactly two paths.
    fn check_ends(&mut self) -> Result<()> {
        let next = match self.end {
            None => self.ends.iter().next(),
            Some(key) => self.ends.range((Excluded(key), Unbounded)).next(),
        };
        match next {
            Some((&key, indices)) => {
                if indices.len() != 2 {
                    return Err(invalid("Board Outline endpoints must form closed, unbranched contours"));
                }
                self.end = Some(key);
            }
            None => {
                self.used = vec![false; self.paths.len()];
                self.path = 0;
                self.stage = Stage::Chain;
            }
        }
        Ok(())
    }

    /// One copied vertex, one endpoint lookup, or one skipped path.
    fn chain(&mut self) -> Result<()> {
        if let Some(chain) = &mut self.chain {
            if let Some((index, reversed, pos)) = chain.part {
                let part = &self.paths[index].points;
                if pos < part.len() {
                    chain.points.push(if reversed { part[part.len() - 1 - pos] } else { part[pos] });
                    chain.part = Some((index, reversed, pos + 1));
                } else {
                    chain.part = None;
                }
                return Ok(());
            }
            let end = chain.points.last().copied();
            if end.is_none() || end == Some(chain.first) {
                chain.points.pop();
                let points = std::mem::take(&mut chain.points);
                self.chain = None;
                self.loops.push(points);
                self.path += 1;
                return Ok(());
            }
            let used = &self.used;
            let next = end
                .and_then(|end| self.ends.get(&end))
                .and_then(|indices| indices.iter().copied().find(|&i| !used[i]))
                .ok_or_else(|| invalid("Board Outline is not a closed contour"))?;
            self.used[next] = true;
            let forward = self.paths[next].points.first() == end.as_ref();
            chain.part = Some((next, !forward, 1));
            return Ok(());
        }
        let Some(path) = self.paths.get(self.path) else {
            self.stage = Stage::Release;
            return Ok(());
        };
        if path.closed || path.points.first() == path.points.last() || self.used[self.path] {
            self.path += 1;
            return Ok(());
        }
        let first = path.points[0];
        self.used[self.path] = true;
        self.chain = Some(Chain { points: Vec::new(), first, part: Some((self.path, false, 0)) });
        Ok(())
    }

    /// One contour edge, rejecting short contours and edges that double back.
    fn collect_edge(&mut self) -> Result<()> {
        let Some(points) = self.loops.get(self.owner) else {
            self.stage = Stage::Pairs;
            self.pair = (0, 1);
            return Ok(());
        };
        if self.edge == 0 && points.len() < 3 {
            return Err(invalid("an outline contour needs at least three vertices"));
        }
        let n = points.len();
        if self.edge == n {
            self.owner += 1;
            self.edge = 0;
            return Ok(());
        }
        let i = self.edge;
        let (a, b, c) = (points[i], points[(i + 1) % n], points[(i + 2) % n]);
        if turn(a, b, c) == 0 && (between(a, b, c) || between(b, c, a)) {
            return Err(invalid("an outline contour doubles back along an edge"));
        }
        self.edges.push((self.owner, i, a, b));
        self.edge += 1;
        Ok(())
    }

    /// One pair of edges: contours must not cross or touch, except adjacent edges of one contour.
    fn check_pair(&mut self) -> Result<()> {
        let (index, other) = self.pair;
        let Some(&(owner, i, a, b)) = self.edges.get(index) else {
            self.stage = Stage::Parents;
            return Ok(());
        };
        let Some(&(next, j, c, d)) = self.edges.get(other) else {
            self.pair = (index + 1, index + 2);
            return Ok(());
        };
        let adjacent = owner == next && (j == i + 1 || (i == 0 && j + 1 == self.loops[owner].len()));
        if !adjacent && intersects(a, b, c, d) {
            return Err(invalid("Board Outline contours cross or touch"));
        }
        self.pair = (index, other + 1);
        Ok(())
    }

    /// One edge of the ray-parity test of a contour's first vertex against another contour.
    fn contain_step(&mut self) {
        let (i, j, k, inside) = self.contain;
        let Some(ring) = self.loops.get(i) else {
            self.region = 0;
            self.stage = Stage::Nest;
            return;
        };
        if self.parents.len() == i {
            self.parents.push(Vec::new());
        }
        if j == i {
            self.contain = (i, j + 1, 0, false);
            return;
        }
        let Some(other) = self.loops.get(j) else {
            self.contain = (i + 1, 0, 0, false);
            return;
        };
        let Some(&a) = other.get(k) else {
            if inside {
                self.parents[i].push(j);
            }
            self.contain = (i, j + 1, 0, false);
            return;
        };
        let (b, p) = (other[(k + 1) % other.len()], ring[0]);
        let (ay, by, py) = (a.0[1], b.0[1], p.0[1]);
        let crosses = (ay > py) != (by > py) && ((turn(a, b, p) > 0) == (by > ay));
        self.contain = (i, j, k + 1, inside ^ crosses);
    }

    /// One nesting entry: even depth is an exterior; odd depth attaches to its deepest container.
    fn nest(&mut self) {
        let i = self.region;
        let Some(nesting) = self.parents.get(i) else {
            self.stage = Stage::Collect;
            return;
        };
        if nesting.len().is_multiple_of(2) {
            let points = std::mem::take(&mut self.loops[i]);
            self.regions.entry(i).or_insert_with(|| Region { outer: Vec::new(), holes: Vec::new() }).outer = points;
            self.region += 1;
            return;
        }
        if let Some(&j) = nesting.get(self.scan) {
            // The last of equally deep containers wins, as `max_by_key` chooses.
            if self.best.is_none_or(|best| self.parents[j].len() >= self.parents[best].len()) {
                self.best = Some(j);
            }
            self.scan += 1;
            return;
        }
        if let Some(parent) = self.best.take() {
            let points = std::mem::take(&mut self.loops[i]);
            self.regions.entry(parent).or_insert_with(|| Region { outer: Vec::new(), holes: Vec::new() }).holes.push(points);
        }
        self.scan = 0;
        self.region += 1;
    }

    /// Release one nesting list, then move out one region or one contour.
    fn collect_region(&mut self) {
        if !self.released {
            if self.parents.pop().is_none() {
                self.released = true;
            }
            return;
        }
        if let Some((region, next)) = &mut self.flattening {
            let contour = match next.checked_sub(1) {
                None => Some(std::mem::take(&mut region.outer)),
                Some(hole) => region.holes.get_mut(hole).map(std::mem::take),
            };
            match contour {
                Some(contour) => {
                    self.contours.push(contour);
                    *next += 1;
                }
                None => self.flattening = None,
            }
            return;
        }
        match self.regions.pop_first() {
            Some((_, region)) if self.mode == Mode::Contours => self.flattening = Some((region, 0)),
            Some((_, region)) => self.output.push(region),
            None => self.stage = Stage::Done,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CutoutStage {
    Cutouts,
    Original,
    Combine,
    Resolved,
    Exteriors,
    Holes,
    Done,
}

/// Resumable [`super::validate_outline_cutouts`].
pub struct CutoutSteps {
    stage: CutoutStage,
    work: u64,
    failed: Option<GeometryError>,
    has_cutouts: bool,
    cutouts: OutlineSteps,
    original: OutlineSteps,
    resolved: Option<OutlineSteps>,
    outline_paths: std::vec::IntoIter<OutlinePath>,
    cutout_paths: std::vec::IntoIter<OutlinePath>,
    combined: Vec<OutlinePath>,
    /// Region or cutout, region, hole and vertex of the comparison in progress.
    cursor: (usize, usize, usize, usize),
}

impl CutoutSteps {
    /// Check that every cutout is a distinct void that leaves the outline's exteriors intact.
    pub fn new(outline: Vec<OutlinePath>, cutouts: Vec<OutlinePath>) -> Self {
        let has_cutouts = !cutouts.is_empty();
        Self {
            stage: if has_cutouts { CutoutStage::Cutouts } else { CutoutStage::Original },
            work: 0,
            failed: None,
            has_cutouts,
            cutouts: OutlineSteps::with_mode(cutouts, Mode::Loops),
            original: OutlineSteps::with_mode(outline, Mode::Regions),
            resolved: None,
            outline_paths: Vec::new().into_iter(),
            cutout_paths: Vec::new().into_iter(),
            combined: Vec::new(),
            cursor: (0, 0, 0, 0),
        }
    }

    /// Run at most `budget` operations (at least one). `Ok(true)` once the cutouts are accepted.
    pub fn step(&mut self, budget: usize) -> Result<bool> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let mut left = budget.max(1);
        while left > 0 && self.stage != CutoutStage::Done {
            let before = self.inner_work();
            let result = self.advance(left);
            // A nested pass reports what it used; a stage change or comparison counts as one.
            let used = usize::try_from(self.inner_work() - before).unwrap_or(left).clamp(1, left);
            self.work += used as u64;
            left -= used;
            if let Err(error) = result {
                self.failed = Some(error.clone());
                return Err(error);
            }
        }
        Ok(self.stage == CutoutStage::Done)
    }

    /// Operations performed so far.
    pub fn work(&self) -> u64 {
        self.work
    }

    fn inner_work(&self) -> u64 {
        self.cutouts.work() + self.original.work() + self.resolved.as_ref().map_or(0, OutlineSteps::work)
    }

    /// Spend up to `left` operations on the current stage.
    fn advance(&mut self, left: usize) -> Result<()> {
        match self.stage {
            CutoutStage::Cutouts => {
                if self.cutouts.step(left)? {
                    self.cutout_paths = self.cutouts.take_paths().into_iter();
                    self.stage = CutoutStage::Original;
                }
            }
            CutoutStage::Original => {
                if self.original.step(left)? {
                    self.outline_paths = self.original.take_paths().into_iter();
                    self.stage = if self.has_cutouts { CutoutStage::Combine } else { CutoutStage::Done };
                }
            }
            CutoutStage::Combine => {
                // Move one path per operation: the outline's paths, then the cutouts'.
                match self.outline_paths.next().or_else(|| self.cutout_paths.next()) {
                    Some(path) => self.combined.push(path),
                    None => {
                        self.resolved = Some(OutlineSteps::with_mode(std::mem::take(&mut self.combined), Mode::Regions));
                        self.stage = CutoutStage::Resolved;
                    }
                }
            }
            CutoutStage::Resolved => {
                if let Some(resolved) = &mut self.resolved
                    && resolved.step(left)?
                {
                    self.cursor = (0, 0, 0, 0);
                    self.stage = CutoutStage::Exteriors;
                }
            }
            CutoutStage::Exteriors => self.compare_exterior()?,
            CutoutStage::Holes => self.find_hole()?,
            CutoutStage::Done => (),
        }
        Ok(())
    }

    fn resolved_regions(&self) -> &[Region] {
        self.resolved.as_ref().map(|resolved| resolved.output.as_slice()).unwrap_or_default()
    }

    /// One vertex of the exterior comparison: adding cutouts must leave every exterior as it was.
    fn compare_exterior(&mut self) -> Result<()> {
        let (region, vertex, _, _) = self.cursor;
        let next = match (self.original.output.get(region), self.resolved_regions().get(region)) {
            (None, None) => None,
            (Some(before), Some(after)) if before.outer.len() == after.outer.len() => match before.outer.get(vertex) {
                Some(point) if after.outer[vertex] != *point => return Err(enclosed()),
                Some(_) => Some((region, vertex + 1, 0, 0)),
                None => Some((region + 1, 0, 0, 0)),
            },
            _ => return Err(enclosed()),
        };
        match next {
            Some(cursor) => self.cursor = cursor,
            None => {
                self.cursor = (0, 0, 0, 0);
                self.stage = CutoutStage::Holes;
            }
        }
        Ok(())
    }

    /// One vertex of the search for each cutout among the resolved holes.
    fn find_hole(&mut self) -> Result<()> {
        let (cutout, region, hole, vertex) = self.cursor;
        let Some(ring) = self.cutouts.loops.get(cutout) else {
            self.stage = CutoutStage::Done;
            return Ok(());
        };
        let Some(found) = self.resolved_regions().get(region) else { return Err(enclosed()) };
        let next = match found.holes.get(hole) {
            None => (cutout, region + 1, 0, 0),
            Some(candidate) if candidate.len() != ring.len() => (cutout, region, hole + 1, 0),
            Some(candidate) => match ring.get(vertex) {
                Some(point) if candidate[vertex] != *point => (cutout, region, hole + 1, 0),
                Some(_) => (cutout, region, hole, vertex + 1),
                None => (cutout + 1, 0, 0, 0),
            },
        };
        self.cursor = next;
        Ok(())
    }
}

fn enclosed() -> GeometryError {
    invalid("footprint cutouts must be enclosed by board material and clear of other contours")
}

#[cfg(test)]
mod tests {
    use super::super::{outline_contours, validate_outline_cutouts};
    use super::*;

    fn ring(points: &[(i64, i64)]) -> OutlinePath {
        OutlinePath { points: points.iter().map(|&(x, y)| BoardPoint([x, y])).collect(), closed: true }
    }

    fn open(points: &[(i64, i64)]) -> OutlinePath {
        OutlinePath { closed: false, ..ring(points) }
    }

    fn square(x: i64, y: i64, size: i64) -> OutlinePath {
        ring(&[(x, y), (x + size, y), (x + size, y + size), (x, y + size)])
    }

    /// A 256-vertex polygon approximating a circle.
    fn circle(cx: i64, cy: i64, r: f64) -> OutlinePath {
        OutlinePath {
            points: (0..256)
                .map(|i| {
                    let angle = std::f64::consts::TAU * f64::from(i) / 256.;
                    BoardPoint([cx + (r * angle.cos()).round() as i64, cy + (r * angle.sin()).round() as i64])
                })
                .collect(),
            closed: true,
        }
    }

    /// Run with `budget` per call, checking the bound on every call, and return the result.
    fn contours(paths: &[OutlinePath], budget: usize) -> Result<Vec<Vec<BoardPoint>>> {
        let mut steps = OutlineSteps::contours(paths.to_vec());
        loop {
            let before = steps.work();
            let done = steps.step(budget);
            assert!(steps.work() - before <= budget as u64);
            if done? {
                return Ok(steps.take_contours());
            }
        }
    }

    fn cutouts(outline: &[OutlinePath], holes: &[OutlinePath], budget: usize) -> Result<()> {
        let mut steps = CutoutSteps::new(outline.to_vec(), holes.to_vec());
        loop {
            let before = steps.work();
            let done = steps.step(budget);
            assert!(steps.work() - before <= budget as u64);
            if done? {
                return Ok(());
            }
        }
    }

    fn cases() -> Vec<Vec<OutlinePath>> {
        let outer = square(0, 0, 1000);
        vec![
            vec![],
            vec![outer.clone()],
            vec![outer.clone(), square(100, 100, 100), square(300, 300, 400), square(400, 400, 100)],
            vec![square(0, 0, 100), square(200, 0, 100), square(500, 500, 100)],
            vec![open(&[(0, 0), (100, 0), (100, 100)]), open(&[(0, 0), (0, 100), (100, 100)])],
            vec![open(&[(0, 0), (100, 0), (100, 100)]), open(&[(100, 100), (0, 100), (0, 0)]), square(20, 20, 10)],
            vec![open(&[(0, 0), (100, 0), (100, 100), (0, 100), (0, 0)])],
            vec![open(&[(0, 0), (100, 0), (100, 100)])],
            vec![open(&[(0, 0), (100, 0)]), open(&[(0, 0), (0, 100)]), open(&[(0, 0), (50, 50)])],
            vec![outer.clone(), square(500, 500, 600)],
            vec![outer.clone(), square(0, 0, 500)],
            vec![ring(&[(0, 0), (100, 0), (0, 0), (0, 100)])],
            vec![ring(&[(0, 0), (100, 0), (200, 0)])],
            vec![ring(&[(0, 0), (100, 0), (100, 100), (0, 0)])],
            vec![ring(&[(0, 0), (0, 0), (100, 100)])],
            vec![ring(&[(0, 0), (100, 0)])],
            vec![ring(&[(0, 0), (i64::MAX, 0), (100, 100)])],
            vec![ring(&[(0, 0), (100, 100), (100, 0), (0, 100)])],
            vec![circle(0, 0, 4000.), circle(0, 0, 3000.), circle(0, 0, 2000.), circle(0, 0, 1000.), circle(6000, 0, 1000.)],
            (0..17).map(|_| circle(0, 0, 4000.)).collect(),
        ]
    }

    /// Every budget gives the single-call contours, or its error, without exceeding the budget.
    #[test]
    fn stepped_contours_match_outline_contours() {
        for paths in cases() {
            let expected = outline_contours(&paths);
            for budget in [1, 7, 256, usize::MAX] {
                assert_eq!(contours(&paths, budget), expected, "{paths:?} at budget {budget}");
            }
        }
    }

    /// Cutout placement decides the same way as the single call, one bounded operation at a time.
    #[test]
    fn stepped_cutouts_match_validate_outline_cutouts() {
        let holes = [
            vec![],
            vec![circle(5000, 5000, 1000.)],
            vec![circle(3000, 3000, 1000.), circle(7000, 7000, 1000.), square(6000, 1000, 500)],
            vec![circle(3000, 3000, 1000.), circle(3500, 3000, 1000.)],
            vec![circle(0, 5000, 1000.)],
            vec![circle(50_000, 5000, 1000.)],
            vec![square(-100, -100, 20_000)],
            vec![open(&[(1000, 1000), (2000, 1000)])],
            vec![ring(&[(0, 0), (100, 0)])],
        ];
        let outlines = [
            vec![square(0, 0, 10_000)],
            vec![square(0, 0, 10_000), square(20_000, 0, 10_000)],
            vec![square(0, 0, 10_000), square(1000, 1000, 8000)],
            vec![],
            vec![open(&[(0, 0), (100, 0)])],
        ];
        for outline in &outlines {
            for holes in &holes {
                let expected = validate_outline_cutouts(outline, holes);
                for budget in [1, 7, 256, usize::MAX] {
                    assert_eq!(cutouts(outline, holes, budget), expected, "{outline:?} {holes:?} at budget {budget}");
                }
            }
        }
    }

    /// A maximal outline yields many times, and dropping it mid-way is the cancellation.
    #[test]
    fn stepped_contours_yield_at_the_vertex_limit() {
        let mut paths = vec![square(-10_000, -10_000, 20_000)];
        paths.extend((0..15).map(|i| circle(-8000 + i * 1100, 0, 500.)));
        assert_eq!(paths.iter().map(|path| path.points.len()).sum::<usize>(), 4 + 15 * 256);
        let expected = outline_contours(&paths).unwrap();
        let mut steps = OutlineSteps::contours(paths.clone());
        let mut calls = 0;
        while !steps.step(256).unwrap() {
            calls += 1;
        }
        assert!(calls > 1000, "{calls} calls");
        assert_eq!(steps.take_contours(), expected);
        let mut cancelled = OutlineSteps::contours(paths);
        for _ in 0..100 {
            assert!(!cancelled.step(256).unwrap());
        }
        assert!(cancelled.take_contours().is_empty());
    }
}
