//! Shared links measure every pair of chains as separate chains do.
use super::*;

/// Deterministic pseudo-random numbers, so that a failing case can be replayed.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % bound as u64).unwrap()
    }
}

/// Random declarations over a few nets: missing, needing review, out of range, or a voltage,
/// peak or not, small or large enough to overflow a sum, against Earth or any net, itself included.
fn declarations(numbers: &mut Numbers, nets: usize) -> Vec<Step> {
    let volts = [0, 1, -3, 5_000_000_000_000_000_000, i128::MAX / 3, i128::MAX, -i128::MAX];
    (0..nets)
        .map(|_| match numbers.below(10) {
            0 => Err(None),
            1 => Err(Some(Reason::DeclarationUnclear)),
            2 => Err(Some(Reason::OutOfRange)),
            _ => {
                let reference = numbers.below(nets + 1);
                let next = if reference == nets { Node::Earth } else { Node::Net(Uuid::from_u128(reference as u128)) };
                let volts = volts[numbers.below(volts.len())];
                Ok(if numbers.below(3) == 0 { (next, -volts, volts) } else { (next, volts, volts) })
            }
        })
        .collect()
}

/// Every pair of starts, in either order, gets the same answer from shared links as from two
/// chains: the first shared reference, circular declarations and the reasons a chain stops.
#[test]
fn shared_links_measure_like_separate_chains() {
    let mut numbers = Numbers(0x1599);
    for _ in 0..2_000 {
        let nets = 1 + numbers.below(8);
        let declared = declarations(&mut numbers, nets);
        let step = |net: Uuid| declared[usize::try_from(net.as_u128()).unwrap()];
        let mut links = Links::new(nets, step);
        let starts: Vec<Node> = (0..nets).map(|net| Node::Net(Uuid::from_u128(net as u128))).chain([Node::Undeclared(0), Node::Earth]).collect();
        for &start in starts.iter().rev() {
            links.resolve(start);
        }
        for &start in &starts {
            for &other in &starts {
                let separate = Chain::walk(start, step).highest_to(&Chain::walk(other, step));
                assert_eq!(links.highest(start, other, |node| Chain::walk(node, step)), separate, "{start:?} {other:?} {declared:?}");
            }
        }
    }
}

/// A ladder reads each declaration once, however many chains run through it.
#[test]
fn a_ladder_reads_each_declaration_once() {
    let length = 1_000_u128;
    let reads = std::cell::Cell::new(0);
    let step = |net: Uuid| {
        reads.set(reads.get() + 1);
        let below = net.as_u128().checked_sub(1).map_or(Node::Earth, |below| Node::Net(Uuid::from_u128(below)));
        Ok((below, 1, 1))
    };
    let mut links = Links::new(1_000, step);
    for net in 0..length {
        links.resolve(Node::Net(Uuid::from_u128(net)));
    }
    assert_eq!(reads.get(), 1_000);
    let (top, bottom) = (Node::Net(Uuid::from_u128(length - 1)), Node::Net(Uuid::from_u128(0)));
    let quantum = |node: Node| Chain::walk(node, |net| Ok((Node::Net(net), 0, 0)));
    assert_eq!(links.highest(top, bottom, quantum), Ok(999));
}
