//! How far apart neighbouring lanes of a bundle lie: one gap everywhere, or a gap of their own for
//! the two nets of a saved differential pair.
use super::*;

/// One saved differential pair with both nets in the bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Coupled {
    /// The saved pair's UUID and display name.
    pub(super) id: Uuid,
    pub(super) name: String,
    /// The bundle members on the positive and the negative net, by their index in the request.
    pub(super) members: [usize; 2],
}

/// The edge-to-edge gaps asked for between the members of a bundle, which are named by their index
/// in the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Spacing {
    gap_nm: i64,
    /// The pairs that keep a gap of their own, and that gap. Without one this is `None`, and pairs
    /// are ordinary neighbours.
    coupled: Option<(i64, Vec<Coupled>)>,
}

impl Spacing {
    /// The same gap between all neighbours.
    pub(super) fn uniform(gap_nm: i64) -> Self {
        Self { gap_nm, coupled: None }
    }

    /// `pair_gap_nm` between the two nets of each of `pairs` and `gap_nm` between all others.
    pub(super) fn with_pairs(gap_nm: i64, pair_gap_nm: i64, pairs: Vec<Coupled>) -> Self {
        Self { gap_nm, coupled: Some((pair_gap_nm, pairs)) }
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

    /// The pairs that keep their own gap.
    pub(super) fn pairs(&self) -> &[Coupled] {
        self.coupled.as_ref().map_or(&[], |(_, pairs)| pairs)
    }

    /// The gap asked for within pairs, when one was.
    pub(super) fn pair_gap_nm(&self) -> Option<i64> {
        self.coupled.as_ref().map(|(gap_nm, _)| *gap_nm)
    }

    /// The gap asked for between two members and the parameter that asks for it. The order of the two
    /// does not matter.
    pub(super) fn asked(&self, first: usize, second: usize) -> (&'static str, i64) {
        let couples = |pair: &Coupled| pair.members == [first, second] || pair.members == [second, first];
        match &self.coupled {
            Some((pair_gap_nm, pairs)) if pairs.iter().any(couples) => ("pair_gap_nm", *pair_gap_nm),
            _ => ("gap_nm", self.gap_nm),
        }
    }

    /// The gap asked for between two members.
    pub(super) fn between(&self, first: usize, second: usize) -> i64 {
        self.asked(first, second).1
    }

    /// The gaps between the neighbours of `count` members, for the span of the bundle. Their order is
    /// not that of the lanes, as it does not change the sum.
    pub(super) fn gaps(&self, count: usize) -> Vec<i64> {
        let within = self.coupled.iter().flat_map(|(gap_nm, pairs)| std::iter::repeat_n(*gap_nm, pairs.len()));
        within.chain(std::iter::repeat(self.gap_nm)).take(count.saturating_sub(1)).collect()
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
