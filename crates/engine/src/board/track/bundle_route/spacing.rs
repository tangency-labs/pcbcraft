//! How far apart neighbouring lanes of a bundle lie: one gap everywhere, a gap of their own for the
//! two nets of a saved differential pair and beside chosen nets, and the distance their starts have.
use super::*;

/// Which of the gaps asked for lies between two neighbouring tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapKind {
    /// Between single tracks and pairs.
    Tracks,
    /// Within a differential pair.
    Pair,
    /// Beside a track, or a pair, with a gap of its own around it.
    Wide,
}

impl GapKind {
    /// Every kind, in the order of [`Gaps::asked_nm`].
    pub const ALL: [Self; 3] = [Self::Tracks, Self::Pair, Self::Wide];
}

/// The edge-to-edge gaps asked for between tracks side by side, which are named by their index.
/// A track without an entry in `partners` or `wide` is an ordinary one.
#[derive(Clone, Debug, PartialEq)]
pub struct Gaps {
    /// The gap of each [`GapKind`].
    pub asked_nm: [i64; 3],
    /// For each track, the other one of its differential pair.
    pub partners: Vec<Option<usize>>,
    /// Whether each track has the wide gap on both sides. One track of a pair stands for the pair.
    pub wide: Vec<bool>,
    /// The places the tracks keep, when they keep the distances of their starts.
    starts: Option<Starts>,
}

/// Where tracks that keep the distances of their starts lie across the route.
#[derive(Clone, Debug, PartialEq)]
struct Starts {
    /// Where the tracks start.
    across: Vec<f64>,
    /// The same, with every pair closed up to its own gap.
    places: Vec<f64>,
}

impl Gaps {
    /// Tracks that lie as far apart as asked, wherever they start; see the fields.
    pub fn new(asked_nm: [i64; 3], partners: Vec<Option<usize>>, wide: Vec<bool>) -> Self {
        Self { asked_nm, partners, wide, starts: None }
    }

    /// The other track of the pair that `track` belongs to.
    pub fn partner(&self, track: usize) -> Option<usize> {
        self.partners.get(track).copied().flatten()
    }

    /// Whether `track`, or the pair it belongs to, has the wide gap on both sides.
    pub fn is_wide(&self, track: usize) -> bool {
        let chosen = |track: usize| self.wide.get(track) == Some(&true);
        chosen(track) || self.partner(track).is_some_and(chosen)
    }

    /// Which gap is asked for between two tracks, in either order. The one within a pair goes before
    /// the one around it.
    pub fn kind(&self, first: usize, second: usize) -> GapKind {
        if self.partner(first) == Some(second) {
            GapKind::Pair
        } else if self.is_wide(first) || self.is_wide(second) {
            GapKind::Wide
        } else {
            GapKind::Tracks
        }
    }

    /// The gap asked for between two tracks.
    pub fn asked(&self, first: usize, second: usize) -> i64 {
        self.asked_nm[self.kind(first, second) as usize]
    }

    /// Keep neighbours as far apart as their starts, which lie at `across` (see [`places_across`]), where
    /// that is more than the gap asked for. `widths_nm` are the tracks' widths. A pair that closes up to its
    /// own gap does so about its middle, so the tracks beside it stay where their starts are.
    pub fn keep_starts(&mut self, across: &[f64], widths_nm: &[i64]) {
        let mut places = across.to_vec();
        for (track, partner) in self.partners.iter().enumerate() {
            let Some(partner) = partner.filter(|partner| *partner > track) else { continue };
            let (Some(&a), Some(&b), Some(wa), Some(wb)) = (across.get(track), across.get(partner), widths_nm.get(track), widths_nm.get(partner))
            else {
                continue;
            };
            let pitch = self.asked_nm[GapKind::Pair as usize] as f64 + (wa + wb) as f64 / 2.;
            let half = pitch.min((a - b).abs()) / 2. * (a - b).signum();
            (places[track], places[partner]) = ((a + b) / 2. + half, (a + b) / 2. - half);
        }
        self.starts = Some(Starts { across: across.to_vec(), places });
    }

    /// The same tracks with other gaps asked for, in the order of [`GapKind::ALL`]. Tracks that keep the
    /// distances of their starts still do, around pairs with their new gap.
    pub fn asking(&self, asked_nm: [i64; 3], widths_nm: &[i64]) -> Self {
        let mut gaps = Self { asked_nm, ..self.clone() };
        if let Some(Starts { across, .. }) = &self.starts {
            gaps.keep_starts(across, widths_nm);
        }
        gaps
    }

    /// How far the middle between the outermost tracks moves to the left when pairs close up at the edge
    /// of the bundle, for tracks that keep the places of their starts at `across`. Zero otherwise. The
    /// command lays the tracks that far to the left of the centerline it is given.
    pub fn middle_shift(&self, across: &[f64]) -> f64 {
        let Some(Starts { places, .. }) = &self.starts else { return 0. };
        let moved = |outermost: Option<usize>| outermost.and_then(|track| Some(places.get(track)? - across.get(track)?)).unwrap_or(0.);
        let by_place = |a: &usize, b: &usize| across[*a].total_cmp(&across[*b]);
        (moved((0..across.len()).max_by(by_place)) + moved((0..across.len()).min_by(by_place))) / 2.
    }

    /// Whether the tracks keep the distances of their starts.
    pub fn keeps_starts(&self) -> bool {
        self.starts.is_some()
    }

    /// The distance between the starts of two neighbours, centre to centre, that their tracks keep.
    /// `None` within a pair, and when the tracks do not keep it.
    pub fn start_pitch(&self, first: usize, second: usize) -> Option<f64> {
        let Starts { places, .. } = self.starts.as_ref().filter(|_| self.kind(first, second) != GapKind::Pair)?;
        Some((places.get(first)? - places.get(second)?).abs())
    }

    /// How far apart two neighbours of these widths are laid, centre to centre. `widen_nm` is added to
    /// the gap asked for, not to a wider distance that their starts give.
    pub fn pitch(&self, [first, second]: [usize; 2], widths_nm: [i64; 2], widen_nm: i64) -> f64 {
        let asked = (self.asked(first, second) + widen_nm) as f64 + (widths_nm[0] + widths_nm[1]) as f64 / 2.;
        self.start_pitch(first, second).map_or(asked, |start| start.max(asked))
    }

    /// The edge-to-edge gap of [`Self::pitch`] without widening, in whole nanometres, rounded down.
    pub fn laid(&self, tracks: [usize; 2], widths_nm: [i64; 2]) -> i64 {
        (self.pitch(tracks, widths_nm, 0) - (widths_nm[0] + widths_nm[1]) as f64 / 2.).floor() as i64
    }

    /// The gaps between neighbours from left to right, for tracks of `widths_nm` whose starts lie at
    /// `across` (see [`places_across`]).
    pub fn between_neighbours(&self, across: &[f64], widths_nm: &[i64]) -> Vec<i64> {
        let mut order: Vec<usize> = (0..across.len().min(widths_nm.len())).collect();
        order.sort_by(|a, b| across[*b].total_cmp(&across[*a]));
        order.windows(2).map(|pair| self.laid([pair[0], pair[1]], [widths_nm[pair[0]], widths_nm[pair[1]]])).collect()
    }
}

/// How far each of `points` lies to the left of the first one for a route in the unit `direction`.
pub fn places_across(points: &[Point], direction: (f64, f64)) -> Vec<f64> {
    let normal = geometry::left_normal(direction);
    let beside = |from: &Point, at: &Point| geometry::dot(normal, ((at.x_nm - from.x_nm) as f64, (at.y_nm - from.y_nm) as f64));
    points.first().map_or_else(Vec::new, |first| points.iter().map(|at| beside(first, at)).collect())
}

/// One saved differential pair with both nets in the bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Coupled {
    /// The saved pair's UUID and display name.
    pub(super) id: Uuid,
    pub(super) name: String,
    /// The bundle members on the positive and the negative net, by their index in the request.
    pub(super) members: [usize; 2],
}

/// The [`Gaps`] of a request, whose tracks are its members, with the saved pairs in it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Spacing {
    pub(super) gaps: Gaps,
    /// The pairs that keep a gap of their own. Without such a gap this is `None`, and pairs are ordinary
    /// neighbours.
    coupled: Option<Vec<Coupled>>,
}

impl Spacing {
    /// The same gap between all neighbours.
    pub(super) fn uniform(gap_nm: i64) -> Self {
        Self { gaps: Gaps::new([gap_nm; 3], Vec::new(), Vec::new()), coupled: None }
    }

    /// `pair_gap_nm` between the two nets of each of `pairs` and `gap_nm` between all others.
    pub(super) fn with_pairs(gap_nm: i64, pair_gap_nm: i64, pairs: Vec<Coupled>) -> Self {
        let mut spacing = Self::uniform(gap_nm);
        spacing.gaps.asked_nm[GapKind::Pair as usize] = pair_gap_nm;
        let count = pairs.iter().flat_map(|pair| pair.members).max().map_or(0, |last| last + 1);
        spacing.gaps.partners = vec![None; count];
        for [positive, negative] in pairs.iter().map(|pair| pair.members) {
            spacing.gaps.partners[positive] = Some(negative);
            spacing.gaps.partners[negative] = Some(positive);
        }
        spacing.coupled = Some(pairs);
        spacing
    }

    /// The gaps that `gap_nm` and `pair_gap_nm` ask for between tracks on the nets `memberships`.
    /// A saved pair with one net in the bundle is left out, as that net is an ordinary track.
    ///
    /// # Errors
    /// A gap that is not above zero, or a pair with both nets in the bundle that awaits review.
    pub(super) fn resolve(view: BoardView<'_>, memberships: &[usize], gap_nm: i64, pair_gap_nm: Option<i64>) -> Result<Self, CommandError> {
        if gap_nm <= 0 {
            return Err(CommandError::InvalidParams("gap_nm must be above zero; the tracks may not touch".into()));
        }
        let Some(pair_gap_nm) = pair_gap_nm else { return Ok(Self::uniform(gap_nm)) };
        if pair_gap_nm <= 0 {
            return Err(CommandError::InvalidParams("pair_gap_nm must be above zero; the two tracks of a pair may not touch".into()));
        }
        let place = |membership: usize| memberships.iter().position(|candidate| *candidate == membership);
        let mut pairs = Vec::new();
        for SavedPair { pair, review } in saved_pairs(view, memberships) {
            let (Some(positive), Some(negative)) = (place(pair.positive), place(pair.negative)) else { continue };
            if let Some(reason) = review {
                return Err(CommandError::InvalidParams(format!("pair {} needs review ({reason}); review it before routing", pair.name)));
            }
            pairs.push(Coupled { id: pair.id, name: pair.name, members: [positive, negative] });
        }
        Ok(Self::with_pairs(gap_nm, pair_gap_nm, pairs))
    }

    /// Ask for `wide_gap_nm` on both sides of each member in `wide_starts`, of `count` members. Unchanged
    /// without either.
    ///
    /// # Errors
    /// One of the two without the other, a gap that is not above zero, or an index without a member.
    pub(super) fn with_wide(mut self, wide_gap_nm: Option<i64>, wide_starts: Option<&[usize]>, count: usize) -> Result<Self, CommandError> {
        let (gap_nm, starts) = match (wide_gap_nm, wide_starts) {
            (None, None) => return Ok(self),
            (Some(gap_nm), Some(starts)) => (gap_nm, starts),
            (Some(_), None) => {
                return Err(CommandError::InvalidParams("wide_gap_nm needs wide_starts, the nets to lay that far from the others".into()));
            }
            (None, Some(_)) => return Err(CommandError::InvalidParams("wide_starts needs wide_gap_nm, the gap on both sides of those nets".into())),
        };
        if gap_nm <= 0 {
            return Err(CommandError::InvalidParams("wide_gap_nm must be above zero; the tracks may not touch".into()));
        }
        if let Some(index) = starts.iter().find(|index| **index >= count) {
            return Err(CommandError::InvalidParams(format!(
                "wide_starts names starts[{index}], but starts has only {count} entries, counted from 0"
            )));
        }
        self.gaps.asked_nm[GapKind::Wide as usize] = gap_nm;
        self.gaps.wide = (0..count).map(|index| starts.contains(&index)).collect();
        Ok(self)
    }

    /// The pairs that keep their own gap.
    pub(super) fn pairs(&self) -> &[Coupled] {
        self.coupled.as_deref().unwrap_or_default()
    }

    /// The gap asked for within pairs, when one was.
    pub(super) fn pair_gap_nm(&self) -> Option<i64> {
        self.coupled.as_ref().map(|_| self.gaps.asked_nm[GapKind::Pair as usize])
    }

    /// The gap asked for between two members and the parameter that asks for it. The order of the two
    /// does not matter.
    pub(super) fn asked(&self, first: usize, second: usize) -> (&'static str, i64) {
        let parameter = match self.gaps.kind(first, second) {
            GapKind::Tracks => "gap_nm",
            GapKind::Pair => "pair_gap_nm",
            GapKind::Wide => "wide_gap_nm",
        };
        (parameter, self.gaps.asked(first, second))
    }

    /// Whether the two nets of every pair lie in neighbouring lanes of `order`, the members from left
    /// to right. Refuses the first pair that does not, with the member to the right of its left one.
    pub(super) fn check_order(&self, order: &[usize]) -> Result<(), Refusal> {
        for pair in self.pairs() {
            let lanes = pair.members.map(|member| order.iter().position(|candidate| *candidate == member));
            let [Some(a), Some(b)] = lanes else { continue };
            if a.abs_diff(b) > 1 {
                return Err(Refusal::Parted { members: pair.members, between: order[a.min(b) + 1] });
            }
        }
        Ok(())
    }

    /// The name of the pair with these members.
    pub(super) fn pair_name(&self, members: [usize; 2]) -> &str {
        self.pairs().iter().find(|pair| pair.members == members).map_or("", |pair| pair.name.as_str())
    }
}
