//! Time one normal wire deletion starting with an oversized, in-memory synthetic sheet.
use super::{GRID_NM, MAX_LABELS, MAX_WIRES, Point, ROW, ROWS, Wire, WireEndpoint, copy_row, paste, place_first_row, row_x, row_y};
use crate::{DELETE_WIRE, PLACE_SYMBOL, Project, Session, Terminal, net_labels};
use serde_json::json;
use std::{collections::BTreeMap, error::Error, sync::Arc, time::Instant};

/// The branch wire to delete and the two trunk pins that must stay connected.
pub(super) struct Branch {
    wire: String,
    trunk: [Terminal; 2],
    tap: Terminal,
}

/// Bind the two resistor terminals in left-to-right order, irrespective of library pin ordering.
fn pins(project: &Project, mut terminals: Vec<Terminal>) -> Result<[(Terminal, Point); 2], Box<dyn Error>> {
    let right = terminals.pop().ok_or("missing second resistor pin")?;
    let left = terminals.pop().ok_or("missing first resistor pin")?;
    assert!(terminals.is_empty());
    let mut pins = [left, right].map(|pin| (pin, project.terminal_position(pin)));
    pins.sort_by_key(|(_, at)| at.map(|at| at.x_nm));
    Ok([(pins[0].0, pins[0].1.ok_or("missing left pin position")?), (pins[1].0, pins[1].1.ok_or("missing right pin position")?)])
}

/// Insert one straight synthetic route with an explicitly assigned object ID.
fn wire(wires: &mut Vec<Wire>, high: &mut u64, from: WireEndpoint, to: WireEndpoint) -> u64 {
    *high += 1;
    wires.push(Wire { ordinal: *high, endpoints: [from, to], bends: Some(Vec::new()), locked: false });
    *high
}

/// Generate a single sheet with two four-leg nets per resistor pair. Add a third pin to
/// the first trunk by a removable tap. Each label names its own net at its middle junction.
/// Only fixture construction skips count admission: the shipped loader still rejects the
/// sheet and the timed edit uses the unmodified shared editor/MCP transaction.
pub(super) fn fixture() -> Result<(Arc<Project>, Branch), Box<dyn Error>> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Connectivity timing"}))?;
    place_first_row(&mut session)?;
    let row = copy_row(&mut session);
    let target = session.project().ok_or("missing project")?.sheets().next().ok_or("missing sheet")?.target;
    for index in 1..ROWS {
        paste(&mut session, &row, target, index)?;
    }
    // Keep the right tap pin left of the first trunk; only the branch wire should connect it.
    let tap_at = Point { x_nm: row_x(0) - 12 * GRID_NM, y_nm: (row_y(0) + row_y(1)) / 2 };
    session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":tap_at.x_nm,"y_nm":tap_at.y_nm,"expected_revision":session.revision()}))?;
    let seed = session.snapshot().ok_or("missing placed-symbol snapshot")?;
    let by_pos: BTreeMap<_, _> = seed.symbols().iter().map(|symbol| ((symbol.position.x_nm, symbol.position.y_nm), symbol)).collect();
    let [_, (tap, tap_pin)] = pins(&seed, by_pos.get(&(tap_at.x_nm, tap_at.y_nm)).ok_or("missing tap resistor")?.terminals())?;
    let mut high = seed.allocation_high_water();
    let (mut wires, mut labels, mut junctions) = (Vec::new(), Vec::new(), BTreeMap::new());
    let mut branch = None;
    for row in (0..ROWS).step_by(2) {
        for column in 0..ROW {
            let x = row_x(column);
            let top = pins(&seed, by_pos.get(&(x, row_y(row))).ok_or("missing top resistor")?.terminals())?;
            let bottom = pins(&seed, by_pos.get(&(x, row_y(row + 1))).ok_or("missing bottom resistor")?.terminals())?;
            for ((from, start), (to, end)) in top.into_iter().zip(bottom) {
                assert_eq!(start.x_nm, end.x_nm);
                let num = wires.len() / 4;
                let mut previous = WireEndpoint::Terminal(from);
                for leg in 1..4 {
                    let at = Point { x_nm: start.x_nm, y_nm: start.y_nm + leg * (end.y_nm - start.y_nm) / 4 };
                    high += 1;
                    junctions.insert(high, at);
                    let junction = WireEndpoint::Junction(high);
                    wire(&mut wires, &mut high, previous, junction);
                    if leg == 2 && num <= MAX_LABELS {
                        high += 1;
                        labels.push(net_labels::Label {
                            id: high,
                            name: format!("N{num}"),
                            style: net_labels::Style::Local,
                            shape: None,
                            at,
                            rotation: 0,
                            text: None,
                        });
                    }
                    if num == 0 && leg == 2 {
                        assert!(tap_pin.x_nm < at.x_nm);
                        assert_eq!(tap_pin.y_nm, at.y_nm);
                        branch = Some((junction, [from, to]));
                    }
                    previous = junction;
                }
                wire(&mut wires, &mut high, previous, WireEndpoint::Terminal(to));
            }
        }
    }
    let (junction, trunk) = branch.ok_or("missing first trunk junction")?;
    let branch_ordinal = wire(&mut wires, &mut high, junction, WireEndpoint::Terminal(tap));
    let branch = Branch { wire: format!("wire-{branch_ordinal}"), trunk, tap };
    let mut project = (*seed).clone();
    let sheet = project.sheet_mut();
    sheet.wires = Arc::new(wires);
    sheet.junctions = Arc::new(junctions);
    sheet.net_labels = Arc::new(labels);
    sheet.connectivity = Arc::default();
    project.named_graph = Arc::default();
    project.numeric_id_high_water = Some(high);
    project.reconcile_nets(Some(&seed))?;
    Ok((Arc::new(project), branch))
}

/// Smoke-test the edit in CI. In a release build, measure five fresh sessions after one warm-up;
/// include command validation, history and connectivity reconciliation, but not fixture or oracle.
#[test]
fn delete_wire_rebuilds_connectivity_on_an_oversized_sheet() -> Result<(), Box<dyn Error>> {
    let (before, branch) = fixture()?;
    let [first, second] = branch.trunk;
    let (symbols, wires, labels, retained) =
        (before.symbols().len(), before.wires().len(), before.net_labels().len(), before.net_registry.records.len());
    assert_eq!((symbols, wires, labels, retained), (1025, MAX_WIRES + 1, MAX_LABELS + 1, 1024));
    let connected = before.connectivity().net_for(first).ok_or("missing connected trunk")?;
    assert_eq!(connected.len(), 3);
    assert!(connected.contains(&second) && connected.contains(&branch.tap));

    let (warmups, runs) = if cfg!(debug_assertions) { (0, 1) } else { (1, 5) };
    let mut samples = Vec::with_capacity(runs);
    for run in 0..warmups + runs {
        let mut session = Session::default();
        session.open_snapshot(before.clone());
        let revision = session.revision();
        let params = json!({"wire":branch.wire,"expected_revision":revision});
        let start = Instant::now();
        let result = session.apply(DELETE_WIRE, &params);
        let elapsed = start.elapsed();
        assert_eq!(result?, revision + 1);

        let after = session.snapshot().ok_or("missing edited snapshot")?;
        let connected = after.connectivity().net_for(first).ok_or("missing edited trunk")?;
        assert_eq!(connected.len(), 2);
        assert!(connected.contains(&second) && !connected.contains(&branch.tap));
        assert!(after.connectivity().unconnected.contains(&branch.tap));
        assert_eq!((after.wires().len(), after.net_labels().len(), after.net_registry.records.len()), (wires - 1, labels, retained));
        assert_eq!(before.wires().len(), wires);
        if run >= warmups {
            samples.push(elapsed.as_nanos());
        }
    }
    let mut sorted = samples.clone();
    sorted.sort_unstable();
    let median = sorted[runs / 2];
    println!(
        "connectivity_delete_wire symbols={symbols} wires={wires} labels={labels} retained_nets={retained} warmups={warmups} samples_ns={samples:?} median_ns={median}"
    );
    Ok(())
}
