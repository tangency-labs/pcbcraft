//! Optional manufacturing checks for fan-out and signal escapes. A drill crosses every layer it passes, all
//! of them for a pad or a through via and only its own for a blind or buried via; ordinary
//! layer-local copper clearance does not imply either spacing rule.
use super::*;
use crate::board::{
    clearance::index::Tree,
    drc::{drilled_holes, same_drill_net, violates_drill_spacing},
    rules::HoleSpacing,
};

struct Drill {
    name: String,
    contour: Contour,
    owners: Vec<usize>,
}

pub(crate) struct Drills {
    rules: HoleSpacing,
    source: Vec<Drill>,
    tree: Tree,
    staged: Vec<Drill>,
}

impl Drills {
    /// Index drilled holes unless both `hole_to_hole_nm` and `hole_to_copper_nm`
    /// are unset. Only in that case does planning skip the index and return `None`.
    pub(in crate::board::track) fn new(view: BoardView<'_>, query: &ClearanceQuery) -> Option<Self> {
        let rules = view.effective_rules().hole_spacing;
        if rules.is_empty() {
            return None;
        }
        let mut owners = BTreeMap::<_, Vec<usize>>::new();
        for (index, item) in query.objects().iter().enumerate() {
            if matches!(item.kind, ObjectKind::Pad | ObjectKind::Via) {
                owners.entry(item.name.as_str()).or_default().push(index);
            }
        }
        let source: Vec<_> = drilled_holes(view)
            .into_iter()
            .map(|(name, contour)| Drill { owners: owners.remove(name.as_str()).unwrap_or_default(), name, contour })
            .collect();
        let tree = Tree::new(source.iter().map(|hole| hole.contour.bounds()).collect());
        Some(Self { rules, source, tree, staged: Vec::new() })
    }

    pub(in super::super) fn stage(&mut self, pad: usize, contour: Contour, name: &str) {
        self.staged.push(Drill { name: format!("planned via for {name}"), contour, owners: vec![pad] });
    }

    /// Return nearby source holes and all staged holes. Callers measure the exact gap.
    fn near(&self, contour: &Contour, limit: i64) -> impl Iterator<Item = &Drill> {
        self.tree.candidates(contour.bounds(), limit as f64).into_iter().map(|i| &self.source[i]).chain(&self.staged)
    }

    /// Existing and previously accepted drills against a track, via land or reserved continuation
    /// on `layers`. The hole of a blind or buried via is skipped where it does not reach any of
    /// those layers; any other hole goes through the whole board.
    pub(in super::super) fn check_copper(&self, query: &ClearanceQuery, pad: usize, copper: &Contour, layers: &[Uuid], at: Point) -> Option<Block> {
        let limit = self.rules.hole_to_copper_nm?;
        let objects = query.objects();
        self.near(copper, limit).find_map(|hole| {
            if hole.owners.iter().any(|&owner| same_drill_net(&objects[owner], &objects[pad])) {
                return None;
            }
            let via_only = !hole.owners.is_empty() && hole.owners.iter().all(|&owner| objects[owner].kind == ObjectKind::Via);
            if via_only && !hole.owners.iter().any(|&owner| objects[owner].layers.iter().any(|layer| layers.contains(layer))) {
                return None;
            }
            copper_block(&hole.contour, copper, limit, &hole.name, at)
        })
    }

    /// The first hole whose copper spacing rule `copper`, a new shape of the source object
    /// `object` on `layers`, would break.
    pub(in crate::board::track) fn blocking_hole(&self, query: &ClearanceQuery, object: usize, copper: &Contour, layers: &[Uuid]) -> Option<String> {
        self.check_copper(query, object, copper, layers, query.objects()[object].at).map(|block| block.other)
    }

    /// A new drill against all other holes, then source and overlay copper. Its own
    /// tracks and land have not entered the overlay yet and are exempt by construction.
    pub(in super::super) fn check_drill(&self, planner: &Planner<'_>, pad: usize, drill: &Contour, at: Point) -> Result<Option<Block>, CommandError> {
        if let Some(limit) = self.rules.hole_to_hole_nm {
            for hole in self.near(drill, limit) {
                let gap = drill.gap(&hole.contour);
                if violates_drill_spacing(gap, limit) {
                    return Ok(Some(Block { rule: "hole_to_hole", other: hole.name.clone(), required_nm: Some(limit), actual_nm: Some(gap), at }));
                }
            }
        }
        let Some(limit) = self.rules.hole_to_copper_nm else { return Ok(None) };
        let objects = planner.query.objects();
        for index in planner.query.candidates_within(drill, &planner.copper, limit as f64)? {
            let item = &objects[index];
            if !item.mechanical
                && matches!(item.kind, ObjectKind::Pad | ObjectKind::Track | ObjectKind::Via)
                && !same_drill_net(&objects[pad], item)
                && let Some(block) = copper_block(drill, &item.contour, limit, &item.name, at)
            {
                return Ok(Some(block));
            }
        }
        for (&id, name) in &planner.escape_obstacles {
            if let Some(item) = planner.overlay.object(ObstacleId::Added(id))
                && !same_drill_net(&objects[pad], item)
                && let Some(block) = copper_block(drill, &item.contour, limit, name, at)
            {
                return Ok(Some(block));
            }
        }
        Ok(None)
    }
}

fn copper_block(drill: &Contour, copper: &Contour, limit: i64, other: &str, at: Point) -> Option<Block> {
    let gap = drill.clearance_gap(copper, drill.gap(copper), limit as f64);
    violates_drill_spacing(gap, limit).then(|| Block {
        rule: "hole_to_copper",
        other: other.to_owned(),
        required_nm: Some(limit),
        actual_nm: Some(gap),
        at,
    })
}
