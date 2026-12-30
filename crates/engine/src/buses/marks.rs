//! Drawing-only notation for a bus between two hierarchical ports.
use super::*;

/// One width annotation shared by the editor and printed schematic.
pub struct BusWidthMark {
    pub bus_id: u64,
    pub slash: [Point; 2],
    pub count_at: Point,
    pub width: usize,
}

impl Project {
    /// Mark a direct port-to-port run once. A breakout, joined trunk or local
    /// declaration can have several different widths, so leave those alone.
    pub fn bus_width_marks(&self) -> Vec<BusWidthMark> {
        if self.buses.is_empty() {
            return Vec::new();
        }
        let mut ports = BTreeMap::new();
        for (label, p) in self.bus_ports() {
            ports.entry((p.x_nm, p.y_nm)).and_modify(|name| *name = None).or_insert(Some(&label.name));
        }
        if ports.len() < 2 {
            return Vec::new();
        }
        let mut wires = None;
        self.buses
            .iter()
            .filter_map(|run| {
                let name = |p: &Point| ports.get(&(p.x_nm, p.y_nm)).copied().flatten();
                let mut a = bus::members(name(run.points.first()?)?).ok()?;
                let mut b = bus::members(name(run.points.last()?)?).ok()?;
                a.sort_unstable();
                b.sort_unstable();
                if a != b
                    || self.bus_entries.iter().any(|e| run.contains(e.at))
                    || self.net_labels().iter().any(|l| l.style == Style::Bus && run.contains(l.at))
                    || self
                        .buses
                        .iter()
                        .any(|other| other.id != run.id && (other.ends().any(|p| run.contains(p)) || run.ends().any(|p| other.contains(p))))
                {
                    return None;
                }
                let paths = wires.get_or_insert_with(|| self.wires().iter().map(|w| self.wire_path(w)).collect::<Vec<_>>());
                run.points
                    .windows(2)
                    .filter_map(|leg| {
                        let [p, q] = [leg[0], leg[1]];
                        let length = (q.x_nm - p.x_nm).abs() + (q.y_nm - p.y_nm).abs();
                        if length < 6 * GRID_NM {
                            return None;
                        }
                        let x = (p.x_nm + q.x_nm) / 2;
                        let y = (p.y_nm + q.y_nm) / 2;
                        // Keep the slash and number clear of crossings and nearby anchors.
                        let near = |p: Point| (p.x_nm - x).abs() < 2 * GRID_NM && (p.y_nm - y).abs() < 2 * GRID_NM;
                        let crosses = |s: &[Point]| {
                            near(Point {
                                x_nm: x.clamp(s[0].x_nm.min(s[1].x_nm), s[0].x_nm.max(s[1].x_nm)),
                                y_nm: y.clamp(s[0].y_nm.min(s[1].y_nm), s[0].y_nm.max(s[1].y_nm)),
                            })
                        };
                        if paths.iter().any(|path| path.windows(2).any(crosses))
                            || self.buses.iter().any(|bus| bus.points.windows(2).any(|s| !std::ptr::eq(s, leg) && crosses(s)))
                            || self.net_labels().iter().any(|l| near(l.at))
                            || self.texts().iter().any(|t| near(t.at))
                            || self.bus_entries.iter().any(|e| crosses(&[e.at, e.wire_end()]))
                        {
                            return None;
                        }
                        let at = |dx: i64, dy: i64| Point { x_nm: x + dx * GRID_NM / 4, y_nm: y + dy * GRID_NM / 4 };
                        let (slash, count_at) =
                            if p.y_nm == q.y_nm { ([at(-2, 3), at(2, -3)], at(-4, -4)) } else { ([at(-3, 2), at(3, -2)], at(5, 0)) };
                        Some((length, BusWidthMark { bus_id: run.id, slash, count_at, width: a.len() }))
                    })
                    .max_by_key(|(length, _)| *length)
                    .map(|(_, mark)| mark)
            })
            .collect()
    }
}
