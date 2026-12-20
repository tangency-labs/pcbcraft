use super::*;
use crate::{DELETE_SYMBOL, PLACE_RESISTOR, SET_SYMBOL_FIELDS, Session, error_codes::ErrorCode};
use serde_json::json;
use std::sync::Arc;

/// Build a graph from parts given as (class, nets of terminals "1", "2", ...). Net sizes count
/// the listed terminals plus `extra[net]` terminals of unplaced parts.
fn graph(parts: &[(usize, &[Option<usize>])], extra: &[usize]) -> Graph {
    let nets = parts.iter().flat_map(|(_, pins)| pins.iter().flatten().copied()).chain(0..extra.len()).max().map_or(0, |net| net + 1);
    let mut graph = Graph { parts: Vec::new(), net_size: vec![0; nets], members_by_terminal: vec![BTreeMap::new(); nets] };
    for (net, count) in extra.iter().enumerate() {
        graph.net_size[net] += count;
    }
    for (index, (class, pins)) in parts.iter().enumerate() {
        let pins: Vec<_> = pins.iter().enumerate().map(|(pin, net)| ((pin + 1).to_string(), *net)).collect();
        for (terminal, net) in &pins {
            if let Some(net) = net {
                graph.net_size[*net] += 1;
                graph.add_net_member(*net, terminal.clone(), index);
            }
        }
        graph.parts.push(Part { class: *class, pins });
    }
    graph
}

const GND: usize = 0;

/// Three parts given as (class, nets of their terminals).
type Channel = [(usize, Vec<Option<usize>>); 3];

/// One channel: two equal resistors (class 0) from node `n` to ground, and one of class 1
/// with terminal 2 on `n` and terminal 1 on `input` (or open).
fn channel(n: usize, input: Option<usize>) -> Channel {
    [(0, vec![Some(n), Some(GND)]), (0, vec![Some(n), Some(GND)]), (1, vec![input, Some(n)])]
}

/// Flatten channels into graph input.
fn channels(list: &[Channel], extra: &[usize]) -> Graph {
    let parts: Vec<(usize, &[Option<usize>])> = list.iter().flatten().map(|(class, pins)| (*class, pins.as_slice())).collect();
    graph(&parts, extra)
}

/// Each case states the targets expected for source channel 0 (parts 0, 1, 2). It covers the
/// distinctions the matcher must make: equal copies, internal vs external nets, the shared net
/// identity rule, open vs connected terminals, part classes, and distinct external inputs.
#[test]
fn matcher_case_table() {
    struct Case {
        name: &'static str,
        graph: Graph,
        targets: Vec<Vec<usize>>,
    }
    let cases = [
        Case {
            name: "three equal channels",
            graph: channels(&[channel(1, None), channel(2, None), channel(3, None)], &[]),
            targets: vec![vec![3, 4, 5], vec![6, 7, 8]],
        },
        Case {
            name: "distinct external inputs map one to one",
            graph: channels(&[channel(1, Some(4)), channel(2, Some(5)), channel(3, Some(6))], &[0, 0, 0, 0, 1, 1, 1]),
            targets: vec![vec![3, 4, 5], vec![6, 7, 8]],
        },
        Case {
            name: "an internal node that leaves the target is refused",
            graph: channels(&[channel(1, None), channel(2, None), channel(3, None)], &[0, 0, 1]),
            targets: vec![vec![6, 7, 8]],
        },
        Case {
            name: "a source node that leaves the block needs a target node that leaves too",
            graph: channels(&[channel(1, None), channel(2, None), channel(3, None)], &[0, 1, 0, 1]),
            targets: vec![vec![6, 7, 8]],
        },
        Case {
            name: "a target net touching the source must be the same net",
            graph: channels(&[channel(1, None), [(0, vec![Some(2), Some(1)]), (0, vec![Some(2), Some(1)]), (1, vec![None, Some(2)])]], &[]),
            targets: vec![],
        },
        Case {
            name: "an open terminal does not match a connected one",
            graph: channels(&[channel(1, None), channel(2, Some(4)), channel(3, None)], &[0, 0, 0, 0, 1]),
            targets: vec![vec![6, 7, 8]],
        },
        Case {
            name: "a different part class does not match",
            graph: channels(
                &[channel(1, None), [(0, vec![Some(2), Some(GND)]), (2, vec![Some(2), Some(GND)]), (1, vec![None, Some(2)])], channel(3, None)],
                &[],
            ),
            targets: vec![vec![6, 7, 8]],
        },
    ];
    for case in cases {
        let found = case.graph.match_targets(&[0, 1, 2]).unwrap();
        let mut parts: Vec<Vec<usize>> = found.iter().map(|target| target.parts.iter().map(|part| part.unwrap()).collect()).collect();
        for target in &mut parts {
            target[..2].sort_unstable();
        }
        assert_eq!(parts, case.targets, "{}", case.name);
        for target in found {
            assert_eq!(target.ambiguous, vec![vec![0, 1]], "{}", case.name);
        }
    }
}

/// Parts that the connectivity tells apart are never reported as exchangeable, and a block
/// with no net of its own decides nothing, so it has no targets.
#[test]
fn only_undecidable_parts_are_ambiguous() {
    // Two resistors in series between distinct nets: their order is fixed by the external nets.
    let series =
        graph(&[(0, &[Some(1), Some(2)]), (0, &[Some(2), Some(3)]), (0, &[Some(4), Some(5)]), (0, &[Some(5), Some(6)])], &[0, 1, 0, 1, 1, 0, 1]);
    let found = series.match_targets(&[0, 1]).unwrap();
    assert_eq!(found, vec![Target { parts: vec![Some(2), Some(3)], ambiguous: vec![] }]);
    // An unconnected single-part block could pair with any part of its class.
    let loose = graph(&[(0, &[None, None]), (0, &[None, None]), (1, &[None, None]), (0, &[None, None])], &[]);
    assert!(loose.match_targets(&[0]).unwrap().is_empty());
}

/// A part tied to the block only by nets shared with the whole board, such as a decoupling
/// capacitor, is left undecided rather than paired with whichever such part comes first.
#[test]
fn parts_tied_only_by_shared_nets_are_undecided() {
    const VCC: usize = 1;
    let (n0, n1) = (2, 3);
    // R0 and C0 form the source, B is a bulk capacitor outside every copy, and R1 and C1 form
    // the copy. Unplaced terminals on n0 and n1 make those nets leave the blocks.
    let board = graph(
        &[
            (0, &[Some(n0), Some(GND)]),
            (1, &[Some(VCC), Some(GND)]),
            (1, &[Some(VCC), Some(GND)]),
            (0, &[Some(n1), Some(GND)]),
            (1, &[Some(VCC), Some(GND)]),
        ],
        &[0, 0, 1, 1],
    );
    assert_eq!(board.match_targets(&[0, 1]).unwrap(), vec![Target { parts: vec![Some(3), None], ambiguous: vec![] }]);
    // The capacitor alone has no net of its own, so nothing decides a copy of it.
    assert!(board.match_targets(&[1]).unwrap().is_empty());
}

/// A rarer shared-net-only part in the source block must not mask decidable copies when signal
/// nets leave the block to a placed external part such as a connector.
#[test]
fn rarer_shared_net_part_does_not_mask_decidable_copies() {
    const VCC: usize = 1;
    let (n0, n1, n2) = (2, 3, 4);
    // Source [R0=0, C0=1]: R0 connects n0 to placed connector J1=5 (rarity(R)=3 > rarity(C)=2),
    // so C0 sorts ahead of R0 even though only R0 can anchor copies R1=2 and R2=3.
    let board = graph(
        &[
            (0, &[Some(n0), Some(GND)]),
            (1, &[Some(VCC), Some(GND)]),
            (0, &[Some(n1), Some(GND)]),
            (0, &[Some(n2), Some(GND)]),
            (1, &[Some(VCC), Some(GND)]),
            (2, &[Some(n0), Some(n1), Some(n2)]),
        ],
        &[],
    );
    assert_eq!(
        board.match_targets(&[0, 1]).unwrap(),
        vec![Target { parts: vec![Some(2), None], ambiguous: vec![] }, Target { parts: vec![Some(3), None], ambiguous: vec![] }]
    );
}

/// An unconnected part in the source block stays undecided and does not prevent connected parts
/// of the block from matching their copies.
#[test]
fn unconnected_part_in_source_does_not_mask_decidable_copies() {
    let (n0, n1) = (1, 2);
    // Source [R0=0, M0=1]: M0 has no connected pins, while R0 connects n0 to placed part J1=4
    // and matches copy R1=2; spare M1=3 stays unmatched.
    let board =
        graph(&[(0, &[Some(n0), Some(GND)]), (1, &[None, None]), (0, &[Some(n1), Some(GND)]), (1, &[None, None]), (2, &[Some(n0), Some(n1)])], &[]);
    assert_eq!(board.match_targets(&[0, 1]).unwrap(), vec![Target { parts: vec![Some(2), None], ambiguous: vec![] }]);
}

/// Separate private sub-groups joined only by a shared net never split one physical copy into
/// multiple partial targets; if the first group has no copies, matching falls through to the next.
#[test]
fn separate_private_groups_joined_only_by_shared_net_do_not_split_targets() {
    let (a0, b0, a1, b1) = (1, 2, 3, 4);
    // Source [R0=0, C0=1, L0=2, D0=3]: {R0, C0} shares private net a0 and {L0, D0} shares
    // private net b0, meeting only on shared GND. One physical copy [4, 5, 6, 7] yields one
    // target for the anchored group with the separate group left undecided.
    let both = graph(
        &[
            (0, &[Some(a0), Some(GND)]),
            (1, &[Some(a0), Some(GND)]),
            (2, &[Some(b0), Some(GND)]),
            (3, &[Some(b0), Some(GND)]),
            (0, &[Some(a1), Some(GND)]),
            (1, &[Some(a1), Some(GND)]),
            (2, &[Some(b1), Some(GND)]),
            (3, &[Some(b1), Some(GND)]),
        ],
        &[],
    );
    assert_eq!(both.match_targets(&[0, 1, 2, 3]).unwrap(), vec![Target { parts: vec![Some(4), Some(5), None, None], ambiguous: vec![] }]);
    // When only the second group has a copy, the first group yields nothing and matching falls
    // through to the second group.
    let second_only = graph(
        &[
            (0, &[Some(a0), Some(GND)]),
            (1, &[Some(a0), Some(GND)]),
            (2, &[Some(b0), Some(GND)]),
            (3, &[Some(b0), Some(GND)]),
            (2, &[Some(b1), Some(GND)]),
            (3, &[Some(b1), Some(GND)]),
        ],
        &[],
    );
    assert_eq!(second_only.match_targets(&[0, 1, 2, 3]).unwrap(), vec![Target { parts: vec![None, None, Some(4), Some(5)], ambiguous: vec![] }]);
}

/// A target net that leaves the target block cannot map to a different net that touches the
/// source block, even when every net's inside/outside cardinality matches.
#[test]
fn target_net_touching_source_must_be_the_same_net() {
    // Five identical resistors in series: R0(1,2), R1(2,3), R2(3,4), R3(4,5), R4(5,6), with
    // extra unplaced terminals on nets 1 and 6 so nets 1, 3, 5 all leave their two-part blocks.
    // Source [R0, R1]: candidate [R2, R3] matches every net cardinality but maps source net 1 to
    // net 3 (which touches source part R1), so only the disjoint copy [R3, R4] may match.
    let chain = graph(
        &[(0, &[Some(1), Some(2)]), (0, &[Some(2), Some(3)]), (0, &[Some(3), Some(4)]), (0, &[Some(4), Some(5)]), (0, &[Some(5), Some(6)])],
        &[0, 1, 0, 0, 0, 0, 1],
    );
    assert_eq!(chain.match_targets(&[0, 1]).unwrap(), vec![Target { parts: vec![Some(3), Some(4)], ambiguous: vec![] }]);
}

/// When every source terminal is open, no net can be mapped, so matching returns no targets
/// immediately with zero candidate trials rather than exhausting the trial budget.
#[test]
fn all_unconnected_source_returns_empty_without_exhausting_budget() {
    let parts = vec![(0, &[None, None][..]); 1_200];
    let source: Vec<usize> = (0..MAX_SOURCE_PARTS).collect();
    let (targets, steps) = graph(&parts, &[]).match_targets_with_steps(&source).unwrap();
    assert!(targets.is_empty());
    assert_eq!(steps, 0);
}

/// A board too large for the trial budget is refused with the cap, not answered partially,
/// even on a search that can map a net and already found an earlier copy.
#[test]
fn trial_budget_is_a_refusal() {
    let mut parts: Vec<(usize, &[Option<usize>])> = Vec::with_capacity(MAX_STEPS + 3);
    // Source part 0 connects on net 1 (leaving the block) and shared GND.
    parts.push((0, &[Some(1), Some(GND)]));
    // Candidate 1 is a genuine copy mapping net 1 -> net 2.
    parts.push((0, &[Some(2), Some(GND)]));
    // Remaining same-class parts sit on GND so each candidate charges one trial and fails.
    parts.extend(std::iter::repeat_n((0, &[Some(GND), Some(GND)][..]), MAX_STEPS + 1));
    let error = graph(&parts, &[0, 1, 1]).match_targets(&[0]).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "{error}");
}

/// Indexing net members by `(net, terminal)` rejects seeds on a large rail when the next
/// required terminal has no members on that rail, without scanning the rail for each seed,
/// while populated lookups preserve all candidates in deterministic part order.
#[test]
fn large_rail_missing_terminal_rejects_seeds_without_rail_scan() {
    const RAIL_PARTS: usize = 10_000;
    let src_ext = 0usize;
    let copy_ext = 1usize;
    let big_rail = 2usize;
    let mut specs: Vec<(usize, Vec<Option<usize>>)> = Vec::with_capacity(RAIL_PARTS + 4);
    // Source block [0, 1] of the same class: part 0 anchors on pin "1" of `src_ext` (tie-broken
    // ahead of part 1 by part index), and part 1 requires pin "2" on the mapped net.
    specs.push((0, vec![Some(src_ext), None]));
    specs.push((0, vec![None, Some(src_ext)]));
    // 10,000 same-class candidates on `big_rail` at pin "1" only (`big_rail` has zero pin-"2" members).
    for _ in 0..RAIL_PARTS {
        specs.push((0, vec![Some(big_rail), None]));
    }
    // One genuine copy [RAIL_PARTS + 2, RAIL_PARTS + 3] on `copy_ext`.
    specs.push((0, vec![Some(copy_ext), None]));
    specs.push((0, vec![None, Some(copy_ext)]));

    let borrowed: Vec<(usize, &[Option<usize>])> = specs.iter().map(|(class, pins)| (*class, pins.as_slice())).collect();
    let board = graph(&borrowed, &[1, 1, 0]);
    let (found, steps) = board.match_targets_with_steps(&[0, 1]).unwrap();
    assert_eq!(found, vec![Target { parts: vec![Some(RAIL_PARTS + 2), Some(RAIL_PARTS + 3)], ambiguous: vec![] }]);
    // All 10,000 rail seeds are tried (charging 1 trial each) and rejected immediately via the
    // empty `(big_rail, "2")` bucket without scanning the rail; the genuine copy adds 2 trials.
    assert!((RAIL_PARTS..=RAIL_PARTS + 10).contains(&steps), "expected every rail seed to be tried once without rail scans, got {steps}");

    // Populated `(net, terminal)` buckets keep candidates sorted and deduplicated in part order.
    let mut manual = Graph { parts: Vec::new(), net_size: vec![4], members_by_terminal: vec![BTreeMap::new()] };
    for part in [5, 2, 5, 1, 2] {
        manual.add_net_member(0, "1".into(), part);
    }
    assert_eq!(manual.members_by_terminal[0].get("1").map(Vec::as_slice), Some(&[1, 2, 5][..]));
}

/// Matching a 100-part block across 6 copies on 1,000-part and 10,000-part boards with
/// same-class filler parts on shared power rails avoids rail scans and cubic ambiguity checks,
/// keeping total candidate trials bounded well below `MAX_STEPS`.
#[test]
fn large_board_with_shared_ground_matches_without_rail_scan() {
    const VCC: usize = 1;
    const BLOCK: usize = 100;
    const COPIES: usize = 6;
    for total_parts in [1_000usize, 10_000usize] {
        let mut specs: Vec<(usize, Vec<Option<usize>>)> = Vec::with_capacity(total_parts);
        let mut next_net = 2usize;
        let mut external_nets = Vec::new();
        for _ in 0..COPIES {
            let start_net = next_net;
            external_nets.push(start_net);
            for index in 0..BLOCK {
                let left = start_net + index;
                let right = left + 1;
                specs.push((index % 10, vec![Some(left), Some(right), Some(GND), Some(VCC)]));
            }
            external_nets.push(start_net + BLOCK);
            next_net += BLOCK + 1;
        }
        // Fill the rest of the board with same-class parts sharing GND and VCC, including
        // two-part pairs that exercise both `assign()` and `next_anchored()`.
        let mut filler = 0usize;
        while specs.len() + 2 <= total_parts {
            let class = filler % 10;
            if filler.is_multiple_of(4) {
                let left = next_net;
                let mid = next_net + 1;
                let right = next_net + 2;
                external_nets.push(left);
                external_nets.push(right);
                next_net += 3;
                specs.push((class, vec![Some(left), Some(mid), Some(GND), Some(VCC)]));
                specs.push(((class + 1) % 10, vec![Some(mid), Some(right), Some(GND), Some(VCC)]));
            } else {
                specs.push((class, vec![None, None, Some(GND), Some(VCC)]));
                specs.push(((class + 1) % 10, vec![Some(GND), Some(VCC), Some(GND), Some(VCC)]));
            }
            filler += 2;
        }
        while specs.len() < total_parts {
            specs.push((0, vec![None, None, Some(GND), Some(VCC)]));
        }
        let mut extra = vec![0usize; next_net];
        for net in external_nets {
            extra[net] = 1;
        }
        let borrowed: Vec<(usize, &[Option<usize>])> = specs.iter().map(|(class, pins)| (*class, pins.as_slice())).collect();
        let board = graph(&borrowed, &extra);
        let source: Vec<usize> = (0..BLOCK).collect();
        let started = std::time::Instant::now();
        let (found, steps) = board.match_targets_with_steps(&source).unwrap();
        let elapsed_us = started.elapsed().as_micros();
        eprintln!(
            "match_block_targets scale: total_parts={total_parts} block={BLOCK} copies={COPIES} targets={} steps={steps} elapsed_us={elapsed_us}",
            found.len()
        );
        assert_eq!(found.len(), COPIES - 1);
        assert!(
            steps <= total_parts / 2 + BLOCK * COPIES,
            "expected linear trial count without rail scan or cubic ambiguity, got {steps} for {total_parts} parts"
        );
        for (copy, target) in found.iter().enumerate() {
            let base = (copy + 1) * BLOCK;
            let expected: Vec<Option<usize>> = (base..base + BLOCK).map(Some).collect();
            assert_eq!(target.parts, expected);
            assert!(target.ambiguous.is_empty());
        }
    }
}

/// Deterministic same-class ladders up to `MAX_SOURCE_PARTS` (256) match without blowing
/// `MAX_STEPS` in `exchangeable()`, while genuinely symmetric rings still report all
/// exchangeable parts.
#[test]
fn same_class_ladder_matches_without_cubic_ambiguity_blowup() {
    for (block, copies) in [(100usize, 3usize), (MAX_SOURCE_PARTS, 2usize)] {
        let mut specs: Vec<(usize, Vec<Option<usize>>)> = Vec::with_capacity(block * copies);
        let mut next_net = 1usize;
        let mut external_nets = Vec::new();
        for _ in 0..copies {
            let start_net = next_net;
            external_nets.push(start_net);
            for index in 0..block {
                specs.push((0, vec![Some(start_net + index), Some(start_net + index + 1), Some(GND)]));
            }
            external_nets.push(start_net + block);
            next_net += block + 1;
        }
        let mut extra = vec![0usize; next_net];
        for net in external_nets {
            extra[net] = 1;
        }
        let borrowed: Vec<(usize, &[Option<usize>])> = specs.iter().map(|(class, pins)| (*class, pins.as_slice())).collect();
        let board = graph(&borrowed, &extra);
        let source: Vec<usize> = (0..block).collect();
        let (found, steps) = board.match_targets_with_steps(&source).unwrap();
        assert_eq!(found.len(), copies - 1, "block={block} copies={copies}");
        assert!(steps <= block * copies * 4, "1-WL pre-partition should avoid cubic ambiguity search: block={block} copies={copies} steps={steps}");
        for (copy, target) in found.iter().enumerate() {
            let base = (copy + 1) * block;
            let expected: Vec<Option<usize>> = (base..base + block).map(Some).collect();
            assert_eq!(target.parts, expected);
            assert!(target.ambiguous.is_empty());
        }
    }

    // A symmetric 4-part ring of identical parts remains fully exchangeable under rotation.
    let mut ring_specs: Vec<(usize, Vec<Option<usize>>)> = Vec::new();
    for copy in 0..2usize {
        let base = 1 + copy * 4;
        for index in 0..4usize {
            ring_specs.push((0, vec![Some(base + index), Some(base + (index + 1) % 4), Some(GND)]));
        }
    }
    let borrowed: Vec<(usize, &[Option<usize>])> = ring_specs.iter().map(|(class, pins)| (*class, pins.as_slice())).collect();
    let ring = graph(&borrowed, &[]);
    let found = ring.match_targets(&[0, 1, 2, 3]).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].ambiguous, vec![vec![0, 1, 2, 3]]);
}

/// When an isolated channel ground (pin 0) maps to a large board-wide `GND_MAIN` rail during
/// candidate trials, `next_anchored()` chooses the smaller mapped local signal net first (MRV)
/// instead of scanning all 2,000 rail members.
#[test]
fn isolated_channel_ground_does_not_scan_board_ground_rail() {
    const CHANNELS: usize = 3;
    const CHANNEL_LEN: usize = 20;
    const FILLER_PAIRS: usize = 1_000;
    let gnd_main = 0usize;
    let mut next_net = 1usize;
    let mut external_nets = vec![gnd_main];
    let mut specs: Vec<(usize, Vec<Option<usize>>)> = Vec::with_capacity(CHANNELS * CHANNEL_LEN + FILLER_PAIRS * 2);

    for _ in 0..CHANNELS {
        let ch_gnd = next_net;
        let start_net = next_net + 1;
        external_nets.push(ch_gnd);
        external_nets.push(start_net);
        for index in 0..CHANNEL_LEN {
            specs.push((0, vec![Some(ch_gnd), Some(start_net + index), Some(start_net + index + 1)]));
        }
        external_nets.push(start_net + CHANNEL_LEN);
        next_net = start_net + CHANNEL_LEN + 1;
    }

    // 2,000 same-class filler parts on GND_MAIN arranged in 2-part chains so anchor trials on
    // GND_MAIN map `ch_gnd -> gnd_main` and enter `next_anchored()`.
    for _ in 0..FILLER_PAIRS {
        let ext_a = next_net;
        let mid = next_net + 1;
        let ext_b = next_net + 2;
        external_nets.push(ext_a);
        external_nets.push(ext_b);
        next_net += 3;
        specs.push((0, vec![Some(gnd_main), Some(ext_a), Some(mid)]));
        specs.push((0, vec![Some(gnd_main), Some(mid), Some(ext_b)]));
    }

    let mut extra = vec![0usize; next_net];
    for net in external_nets {
        extra[net] = 1;
    }
    let borrowed: Vec<(usize, &[Option<usize>])> = specs.iter().map(|(class, pins)| (*class, pins.as_slice())).collect();
    let board = graph(&borrowed, &extra);
    let source: Vec<usize> = (0..CHANNEL_LEN).collect();
    let (found, steps) = board.match_targets_with_steps(&source).unwrap();
    assert_eq!(found.len(), CHANNELS - 1);
    assert!(steps < 10_000, "MRV should pick the 2-member local net instead of scanning GND_MAIN: steps={steps}");
    for (copy, target) in found.iter().enumerate() {
        let base = (copy + 1) * CHANNEL_LEN;
        let expected: Vec<Option<usize>> = (base..base + CHANNEL_LEN).map(Some).collect();
        assert_eq!(target.parts, expected);
        assert!(target.ambiguous.is_empty());
    }
}

/// The published command contract schema for `pcb.match_block_targets` agrees with
/// `MAX_SOURCE_PARTS` (256) and `check_params` accepts 256 unique IDs while refusing 257.
#[test]
fn contract_schema_matches_source_block_limit() {
    let command = crate::command(MATCH_BLOCK_TARGETS).expect("match_block_targets command registered");
    let footprints_param = command.params.iter().find(|param| param.name == "footprints").expect("footprints param");
    let schema = footprints_param.kind.schema();
    assert_eq!(schema["maxItems"].as_u64(), Some(MAX_SOURCE_PARTS as u64));
    assert_eq!(schema["minItems"].as_u64(), Some(1));
    assert_eq!(schema["uniqueItems"].as_bool(), Some(true));

    let at_limit: Vec<String> = (1..=MAX_SOURCE_PARTS).map(|index| format!("footprint-{index}")).collect();
    let over_limit: Vec<String> = (1..=MAX_SOURCE_PARTS + 1).map(|index| format!("footprint-{index}")).collect();
    assert!(crate::check_params(command, &json!({"footprints":at_limit})).is_ok());
    let error = crate::check_params(command, &json!({"footprints":over_limit})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams, "{error}");
}

/// Author `channels` copies of the R/R/R channel through production commands, with labels on
/// terminals instead of wires. `odd_last` leaves the last channel's 1k part off its node.
pub(super) fn fixture(channels: usize, odd_last: bool, accept: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for index in 0..channels * 3 {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":(index as i64) * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }
    let symbols: Vec<_> = session.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    for (index, (symbol, component)) in symbols.iter().enumerate() {
        let value = if index % 3 == 2 { "1k" } else { "10k" };
        session
            .apply(
                SET_SYMBOL_FIELDS,
                &json!({"symbol":symbol,"reference":format!("R{}", index + 1),"value":value,"expected_revision":session.revision()}),
            )
            .unwrap();
        let definition = super::super::definition::basic_components("resistor-0402").unwrap();
        session
            .apply(
                super::super::assignment::ASSIGN_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        session
            .apply(
                super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
                &json!({"component":format!("component-{component}"),"x_nm":(index as i64) * 8_000_000,"y_nm":20_000_000,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    for index in 0..channels * 3 {
        let channel = index / 3 + 1;
        let node = if odd_last && channel == channels { "X".to_owned() } else { format!("N{channel}") };
        let labels: &[(usize, String)] = &match index % 3 {
            2 => [(1, node)].to_vec(),
            _ => [(0, format!("N{channel}")), (1, "GND".to_owned())].to_vec(),
        };
        for (terminal, name) in labels {
            let project = session.project().unwrap();
            let at = project.terminal_position(project.symbols[index].terminals()[*terminal]).unwrap();
            session
                .apply(
                    crate::net_labels::ADD,
                    &json!({"name":name,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
    }
    if accept {
        session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    }
    session
}

/// Placed footprint IDs in reference order R1, R2, ...
pub(super) fn footprints(session: &Session) -> Vec<String> {
    let project = session.project().unwrap();
    project
        .symbols
        .iter()
        .map(|symbol| {
            let footprint = project.board.footprints().iter().find(|footprint| footprint.component == symbol.component).unwrap();
            format!("footprint-{}", footprint.id)
        })
        .collect()
}

/// Three equal channels: the two other channels match, their 1k parts are fixed, and the
/// parallel 10k pair is reported as ambiguous with its references. The query edits nothing.
#[test]
fn three_channels_give_two_targets_with_the_parallel_pair_ambiguous() {
    let mut session = fixture(3, false, true);
    let ids = footprints(&session);
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let before = session.inspect();
    let params = json!({"footprints":[ids[0], ids[1], ids[2]]});
    let result = session.execute(MATCH_BLOCK_TARGETS, &params).unwrap();
    assert_eq!(result["revision"], revision);
    assert_eq!(
        result["block"]["source"],
        json!([
            {"footprint":ids[0],"reference":"R1"}, {"footprint":ids[1],"reference":"R2"}, {"footprint":ids[2],"reference":"R3"}
        ])
    );
    let targets = result["block"]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2, "{result}");
    for (target, channel) in targets.iter().zip([1, 2]) {
        let base = channel * 3;
        let parts = target["parts"].as_array().unwrap();
        assert_eq!(parts[2], json!({"source":ids[2],"target":ids[base + 2],"source_reference":"R3","target_reference":format!("R{}", base + 3)}));
        let mut pair: Vec<_> = parts[..2].iter().map(|part| part["target_reference"].as_str().unwrap().to_owned()).collect();
        pair.sort();
        assert_eq!(pair, [format!("R{}", base + 1), format!("R{}", base + 2)]);
        assert_eq!(target["undecided"], json!([]), "{target}");
        let ambiguous = target["ambiguous"].as_array().unwrap();
        assert_eq!(ambiguous.len(), 1, "{target}");
        assert_eq!(ambiguous[0]["source"], json!([ids[0], ids[1]]));
        assert_eq!(ambiguous[0]["references"], json!(["R1", "R2"]));
        let mut references: Vec<_> =
            ambiguous[0]["target_references"].as_array().unwrap().iter().map(|value| value.as_str().unwrap().to_owned()).collect();
        references.sort();
        assert_eq!(references, pair);
    }
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), before);
    assert_eq!(session.apply(MATCH_BLOCK_TARGETS, &params).unwrap(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), before);
}

/// A channel wired differently is not a target; the others still are.
#[test]
fn a_differently_wired_channel_is_not_a_target() {
    let mut session = fixture(3, true, true);
    let ids = footprints(&session);
    let result = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[ids[0], ids[1], ids[2]]})).unwrap();
    let targets = result["block"]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1, "{result}");
    assert_eq!(targets[0]["parts"][2]["target"], json!(ids[5]));
}

/// Matching needs accepted connectivity and known placed footprints, and every refusal leaves
/// the snapshot, revision and undo history unchanged.
#[test]
fn missing_baseline_and_unknown_footprints_are_refused() {
    let mut session = fixture(1, false, false);
    let ids = footprints(&session);
    let (revision, snapshot, before) = (session.revision(), session.snapshot().unwrap(), session.inspect());
    let error = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[ids[0]]})).unwrap_err();
    assert_eq!((error.code(), error.to_string().contains("no accepted connectivity")), (ErrorCode::Unavailable, true), "{error}");
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), before);

    let mut session = fixture(1, false, true);
    let (revision, snapshot, before) = (session.revision(), session.snapshot().unwrap(), session.inspect());
    let too_many: Vec<String> = (1..=MAX_SOURCE_PARTS + 1).map(|index| format!("footprint-{index}")).collect();
    for (params, code) in [
        (json!({"footprints":["footprint-999999"]}), ErrorCode::NotFound),
        (json!({"footprints":["symbol-1"]}), ErrorCode::InvalidParams),
        (json!({"footprints":[]}), ErrorCode::InvalidParams),
        (json!({"footprints":[ids[0], ids[0]]}), ErrorCode::InvalidParams),
        (json!({"footprints":[ids[0]],"board":uuid::Uuid::from_u128(7)}), ErrorCode::NotFound),
        (json!({"footprints":too_many}), ErrorCode::InvalidParams),
    ] {
        let error = session.execute(MATCH_BLOCK_TARGETS, &params).unwrap_err();
        assert_eq!(error.code(), code, "{params}: {error}");
        assert_eq!(session.revision(), revision, "{params}");
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()), "{params}");
        assert_eq!(session.inspect(), before, "{params}");
    }
}

/// Matching reads the accepted baseline rather than pending schematic edits, while live
/// references follow the schematic and fall back to the baseline when a symbol is deleted.
/// Placed footprints with no accepted component are skipped during matching and refused as
/// source footprints with `unavailable`.
#[test]
fn pending_schematic_edits_and_unaccepted_placements_follow_baseline() {
    let mut session = fixture(2, false, true);
    let ids = footprints(&session);
    let r6_symbol = session.project().unwrap().symbols[5].id();
    // Pending value, reference and net-label changes must not break accepted matching while the
    // symbol is live; the live reference is reported until the symbol is deleted.
    session.apply(SET_SYMBOL_FIELDS, &json!({"symbol":r6_symbol,"reference":"R60","value":"4.7k","expected_revision":session.revision()})).unwrap();
    let label = session.project().unwrap().net_labels().iter().find(|label| label.name == "N2").unwrap().clone();
    session
        .apply(
            crate::net_labels::SET,
            &json!({"id":label.object_id(),"name":"BROKEN","style":"global","x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"expected_revision":session.revision()}),
        )
        .unwrap();
    let result = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[ids[0], ids[1], ids[2]]})).unwrap();
    let targets = result["block"]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1, "{result}");
    assert_eq!(targets[0]["parts"][2]["target"], json!(ids[5]));
    assert_eq!(targets[0]["parts"][2]["target_reference"], json!("R60"));

    // Deleting a symbol retires its component into the retained baseline record using the
    // last-visible fields, so deleting after a pending value edit updates the retained baseline
    // value to "4.7k" and breaks the match.
    session.apply(DELETE_SYMBOL, &json!({"symbol":r6_symbol,"expected_revision":session.revision()})).unwrap();
    let result = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[ids[0], ids[1], ids[2]]})).unwrap();
    assert_eq!(result["block"]["targets"], json!([]), "{result}");

    // Deleting an unedited symbol removes its live component while keeping its accepted baseline
    // record, so matching still finds the target and falls back to the baseline reference.
    let mut session = fixture(2, false, true);
    let ids = footprints(&session);
    let r6_symbol = session.project().unwrap().symbols[5].id();
    let r6_component = session.project().unwrap().symbols[5].component;
    session.apply(DELETE_SYMBOL, &json!({"symbol":r6_symbol,"expected_revision":session.revision()})).unwrap();
    assert!(!session.project().unwrap().components.contains_key(&r6_component));
    let result = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[ids[0], ids[1], ids[2]]})).unwrap();
    let targets = result["block"]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1, "{result}");
    assert_eq!(targets[0]["parts"][2]["target"], json!(ids[5]));
    assert_eq!(targets[0]["parts"][2]["target_reference"], json!("R6"));

    // Drop a placed channel-3 footprint's component from the baseline so it is placed without an
    // accepted record: matching other channels skips it, and requesting it as a source fails.
    let mut session = fixture(3, false, true);
    let ids = footprints(&session);
    let dropped_component = session.project().unwrap().symbols[8].component;
    let mut next = session.project().unwrap().clone();
    let mut baseline = next.board.baseline.as_deref().unwrap().clone();
    baseline.components.remove(&dropped_component);
    for net in &mut baseline.nets {
        net.terminals.retain(|terminal| terminal.component != dropped_component);
    }
    baseline.nets.retain(|net| !net.terminals.is_empty());
    Arc::make_mut(&mut next.board).baseline = Some(Arc::new(baseline));
    session.open_snapshot(Arc::new(next));
    let result = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[ids[0], ids[1], ids[2]]})).unwrap();
    let targets = result["block"]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1, "{result}");
    assert_eq!(targets[0]["parts"][2]["target"], json!(ids[5]));
    let error = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[ids[8]]})).unwrap_err();
    assert_eq!((error.code(), error.to_string().contains("no accepted component")), (ErrorCode::Unavailable, true), "{error}");
}

/// Block matching reads only accepted parts, pins, nets and references, so boards with circular
/// tracks or active teardrops still match while parameter validation and board resolution run.
#[test]
fn matches_on_boards_with_circular_tracks_and_active_teardrops() {
    use super::super::{
        arc::{ArcTrack, Direction, SET_ARCS},
        setup::LayerPurpose,
        teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, ViaTeardrop},
        track::tests::{copper_layers, view},
    };
    use crate::{ADD_DRAWING, ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, schematic::Point};

    let mut with_arc = fixture(2, false, true);
    let ids = footprints(&with_arc);
    with_arc
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":with_arc.revision()}))
        .unwrap();
    let board_id = view(&with_arc).target.board;
    let layer = copper_layers(&with_arc)[0];
    let arc = ArcTrack {
        id: uuid::Uuid::from_u128(0xa11c),
        layer,
        width_nm: 250_000,
        center: Point { x_nm: 0, y_nm: 40_000_000 },
        start: Point { x_nm: 5_000_000, y_nm: 40_000_000 },
        end: Point { x_nm: 0, y_nm: 45_000_000 },
        direction: Direction::Clockwise,
    };
    with_arc.apply(SET_ARCS, &json!({"board":board_id,"expected_revision":with_arc.revision(),"arcs":[arc]})).unwrap();
    assert!(!with_arc.project().unwrap().board.arcs.is_empty());

    let mut with_teardrop = fixture(2, false, true);
    let teardrop_ids = footprints(&with_teardrop);
    with_teardrop
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":with_teardrop.revision()}))
        .unwrap();
    let target = view(&with_teardrop).target;
    let outline = view(&with_teardrop).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(-10_000_000, -10_000_000), (60_000_000, -10_000_000), (60_000_000, 60_000_000), (-10_000_000, 60_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    with_teardrop
        .apply(
            ADD_DRAWING,
            &json!({"board":target.board,"layer":outline,"points":corners,"closed":true,"expected_revision":with_teardrop.revision()}),
        )
        .unwrap();
    let layer = copper_layers(&with_teardrop)[0];
    let center = Point { x_nm: 0, y_nm: 50_000_000 };
    let end = Point { x_nm: 600_000, y_nm: 50_000_000 };
    with_teardrop
        .apply(ADD_VIA, &json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":with_teardrop.revision()}))
        .unwrap();
    with_teardrop
        .apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":[center, end],"expected_revision":with_teardrop.revision()}))
        .unwrap();
    let board = view(&with_teardrop);
    let intent = ViaTeardrop {
        id: uuid::Uuid::from_u128(1),
        board: target,
        via: board.vias().iter().find(|via| via.at == center).unwrap().id,
        track: board.tracks().iter().find(|track| track.start == center).unwrap().id,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    with_teardrop
        .apply(
            EDIT_TEARDROPS,
            &json!({"board":target.board,"expected_revision":with_teardrop.revision(),"edits":{"add":[Record::from(intent)],"remove":[]}}),
        )
        .unwrap();
    assert!(!with_teardrop.project().unwrap().board.teardrops.is_empty());

    for (label, session, ids) in [("arc", &mut with_arc, &ids), ("teardrop", &mut with_teardrop, &teardrop_ids)] {
        let revision = session.revision();
        let snapshot = session.snapshot().unwrap();
        let params = json!({"footprints":[ids[0], ids[1], ids[2]]});
        let result = session.execute(MATCH_BLOCK_TARGETS, &params).unwrap();
        let targets = result["block"]["targets"].as_array().unwrap();
        assert_eq!(targets.len(), 1, "{label}: {result}");
        assert_eq!(targets[0]["parts"][2]["target"], json!(ids[5]), "{label}: {result}");
        assert_eq!(session.apply(MATCH_BLOCK_TARGETS, &params).unwrap(), revision, "{label}");
        assert_eq!(session.revision(), revision, "{label}");
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()), "{label}");

        let invalid = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[]})).unwrap_err();
        assert_eq!(invalid.code(), ErrorCode::InvalidParams, "{label}: {invalid}");
        let missing = session.execute(MATCH_BLOCK_TARGETS, &json!({"footprints":[ids[0]],"board":uuid::Uuid::from_u128(7)})).unwrap_err();
        assert_eq!(missing.code(), ErrorCode::NotFound, "{label}: {missing}");
    }
}

/// The reply byte budget matches the exact compact JSON encoding of `parts`, `undecided` and
/// `ambiguous` rows, accepting at the exact byte boundary and refusing one byte below it.
#[test]
fn reply_budget_exact_boundary_matches_serialized_bytes() {
    let mut session = fixture(3, false, false);
    // Add one unconnected 10k resistor before accepting the baseline so every target carries an `undecided` row.
    session.apply(PLACE_RESISTOR, &json!({"x_nm":200_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let extra = session.project().unwrap().symbols.last().unwrap().clone();
    session.apply(SET_SYMBOL_FIELDS, &json!({"symbol":extra.id(),"reference":"R99","value":"10k","expected_revision":session.revision()})).unwrap();
    let definition = super::super::definition::basic_components("resistor-0402").unwrap();
    session
        .apply(
            super::super::assignment::ASSIGN_FOOTPRINT,
            &json!({"component":format!("component-{}", extra.component),"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            super::super::assignment::PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component":format!("component-{}", extra.component),"x_nm":200_000_000,"y_nm":20_000_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    session.apply(super::super::update::INITIALIZE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();

    let ids = footprints(&session);
    let params = json!({"footprints":[ids[0], ids[1], ids[2], ids[9]]});
    let full = session.execute(MATCH_BLOCK_TARGETS, &params).unwrap();
    assert_eq!(full["block"]["targets"].as_array().unwrap().len(), 2);
    assert_eq!(full["block"]["targets"][0]["undecided"].as_array().unwrap().len(), 1);
    assert_eq!(full["block"]["targets"][0]["ambiguous"].as_array().unwrap().len(), 1);

    let exact_bytes = serde_json::to_vec(&full).unwrap().len();
    assert_eq!(session.match_block_targets_within(&params, exact_bytes).unwrap(), full);
    let refused = session.match_block_targets_within(&params, exact_bytes - 1).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::CapExceeded, "{refused}");

    // Also verify the exact boundary when there are zero targets (shell + source rows only).
    let empty_params = json!({"footprints":[ids[9]]});
    let empty_reply = session.execute(MATCH_BLOCK_TARGETS, &empty_params).unwrap();
    assert_eq!(empty_reply["block"]["targets"], json!([]));
    let empty_bytes = serde_json::to_vec(&empty_reply).unwrap().len();
    assert_eq!(session.match_block_targets_within(&empty_params, empty_bytes).unwrap(), empty_reply);
    let refused_empty = session.match_block_targets_within(&empty_params, empty_bytes - 1).unwrap_err();
    assert_eq!(refused_empty.code(), ErrorCode::CapExceeded, "{refused_empty}");
}

/// A selection with 1 anchored footprint and 255 unconnected footprints against 2,000 matching
/// one-part targets stays well below `MAX_STEPS` (~2,000 trials) but would expand to 510,000
/// `undecided` rows (> `MAX_REPLY_BYTES` and > the 16 MiB live frame limit). Both `execute` and
/// `execute_without_inspection` (`inspect: false` path) refuse it with `cap_exceeded` before
/// expanding the rows and leave the project unchanged.
#[test]
fn reply_budget_refuses_oversized_undecided_expansion() {
    use super::super::update::{NetState, TerminalKey};

    let mut session = fixture(1, false, true);
    let mut project = session.project().unwrap().clone();
    let template_fp = project.board.footprints()[0].clone();
    let mut baseline = project.board.baseline.as_deref().unwrap().clone();
    let template_comp = baseline.components[&template_fp.component].clone();
    baseline.nets.clear();

    let fp_base = project.board.footprints().iter().map(|fp| fp.id).max().unwrap_or(0) + 10;
    let comp_base = baseline.components.keys().copied().max().unwrap_or(0) + 10;
    const TARGET_COPIES: usize = 2_000;
    let total = MAX_SOURCE_PARTS + TARGET_COPIES;

    let mut new_footprints = Vec::with_capacity(total);
    for index in 0..total {
        let fp_id = fp_base + index as u64;
        let comp_id = comp_base + index as u64;
        let mut comp = template_comp.clone();
        comp.reference = format!("R{}", index + 100);
        baseline.components.insert(comp_id, comp);
        if index == 0 || index >= MAX_SOURCE_PARTS {
            // Anchored source part (index 0) and each of the 2,000 targets sit on their own
            // 2-terminal external net (with one unplaced terminal), while source parts 1..256
            // remain unconnected.
            baseline.nets.push(NetState {
                display_name: None,
                terminals: vec![
                    TerminalKey { component: comp_id, terminal: "1".into() },
                    TerminalKey { component: comp_base + 100_000 + index as u64, terminal: "1".into() },
                ],
                names: vec![format!("EXT_{index}")],
                origin: None,
            });
        }
        let mut fp = template_fp.clone();
        fp.id = fp_id;
        fp.component = comp_id;
        new_footprints.push(fp);
    }
    let board = Arc::make_mut(&mut project.board);
    board.baseline = Some(Arc::new(baseline));
    for fp in new_footprints {
        board.append_saved(fp).unwrap();
    }
    session.open_snapshot(Arc::new(project));

    let source_ids: Vec<String> = (0..MAX_SOURCE_PARTS).map(|index| format!("footprint-{}", fp_base + index as u64)).collect();
    let params = json!({"footprints": source_ids});
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let before = session.inspect();

    let err = session.execute(MATCH_BLOCK_TARGETS, &params).unwrap_err();
    assert_eq!(err.code(), ErrorCode::CapExceeded, "{err}");
    let err_no_inspect = session.execute_without_inspection(MATCH_BLOCK_TARGETS, &params).unwrap_err();
    assert_eq!(err_no_inspect.code(), ErrorCode::CapExceeded, "{err_no_inspect}");
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), before);
}
