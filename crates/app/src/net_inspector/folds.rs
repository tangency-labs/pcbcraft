//! The folding rows of the schematic Net Inspector by section and net name, for the live window
//! commands: which rows the card shows, and one row's fold. The row arrows write the same two
//! fold records.
use super::NetInspector;

/// The section of the schematic Net Inspector that holds a folding row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    /// **Connected nets**: a net of the active sheet, which folds its pins.
    Connected,
    /// **Across sheets**: a net that crosses sheets, which folds its sheets.
    AcrossSheets,
}

impl Section {
    /// The section names the window commands and `inspect_editor` use, in card order.
    pub(crate) const NAMES: &'static [&'static str] = &["connected", "across_sheets"];

    /// This section's name in the window commands and in `inspect_editor`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::AcrossSheets => "across_sheets",
        }
    }

    /// The section a window command names, if there is one.
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "connected" => Some(Self::Connected),
            "across_sheets" => Some(Self::AcrossSheets),
            _ => None,
        }
    }
}

/// One folding row the card shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Row<'a> {
    /// The section the row is in.
    pub(crate) section: Section,
    /// The net's name as the row shows it.
    pub(crate) net: &'a str,
    /// Whether the row shows its pins or sheets now. A search opens every net it lists.
    pub(crate) open: bool,
    /// Whether the row is recorded as folded, which shows once no search is active.
    pub(crate) folded: bool,
}

impl NetInspector {
    /// The folding rows the schematic card shows with its present search text, top to bottom,
    /// each with its index in its section's list. A connected net without pins has no arrow and
    /// is not a folding row, and a card without a project shows none. The rows are those of the
    /// project the card last drew.
    fn indexed_rows(&self) -> impl Iterator<Item = (usize, Row<'_>)> + '_ {
        let query = self.query.trim().to_lowercase();
        let searching = !query.is_empty();
        let sheets_query = query.clone();
        let connected = self
            .snapshot
            .iter()
            .flat_map(|snapshot| snapshot.nets.iter().enumerate())
            .filter(move |(_, net)| !net.pins.is_empty() && net.matches(&query))
            .map(move |(index, net)| {
                let folded = self.folded.contains(&index);
                (index, Row { section: Section::Connected, net: &net.name, open: !folded || searching, folded })
            });
        let across = self
            .snapshot
            .as_ref()
            .and(self.overview.as_ref())
            .and_then(|overview| overview.as_ref().ok())
            .into_iter()
            .flat_map(|overview| overview.nets.iter().enumerate())
            .filter(move |(_, net)| super::crosses(net, &sheets_query))
            .map(move |(index, net)| {
                let folded = self.folded_sheets.contains(&net.name);
                (index, Row { section: Section::AcrossSheets, net: &net.name, open: !folded || searching, folded })
            });
        connected.chain(across)
    }

    /// The folding rows the schematic card shows with its present search text, top to bottom.
    pub(crate) fn rows(&self) -> impl Iterator<Item = Row<'_>> + '_ {
        self.indexed_rows().map(|(_, row)| row)
    }

    /// Expand or fold the shown row of `net` in `section`, as its arrow does. While a search is
    /// active the card shows the row open either way, and the fold shows once the search is
    /// cleared. Change nothing and return how many shown rows have that name when it is not
    /// exactly one connected net: none for a net the card does not show or that has no arrow.
    /// The card keeps one fold for each cross-sheet net name, so any shown row of that name sets it.
    pub(crate) fn set_row(&mut self, section: Section, net: &str, open: bool) -> Result<(), usize> {
        let shown: Vec<usize> = self.indexed_rows().filter(|(_, row)| row.section == section && row.net == net).map(|(index, _)| index).collect();
        match (section, shown.as_slice()) {
            (_, []) => return Err(0),
            (Section::Connected, &[index]) if open => {
                self.folded.remove(&index);
            }
            (Section::Connected, &[index]) => {
                self.folded.insert(index);
            }
            (Section::Connected, rows) => return Err(rows.len()),
            (Section::AcrossSheets, _) if open => {
                self.folded_sheets.remove(net);
            }
            (Section::AcrossSheets, _) => {
                self.folded_sheets.insert(net.to_owned());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Row, Section};
    use crate::net_inspector::{Net, NetInspector, Snapshot};

    /// A card that drew `nets`, each a name and its pins, with no project behind it.
    fn card(nets: &[(&str, &[&str])]) -> NetInspector {
        let nets = nets
            .iter()
            .map(|(name, pins)| Net {
                name: (*name).to_owned(),
                aliases: Vec::new(),
                pins: pins.iter().map(|pin| (*pin).to_owned()).collect(),
                endpoint: None,
            })
            .collect();
        NetInspector { snapshot: Some(Snapshot { nets, unconnected: Vec::new() }), ..NetInspector::default() }
    }

    /// A net without pins has no arrow, so it is no folding row and takes no fold. Two nets that
    /// show one name are not picked by that name, and neither is folded.
    #[test]
    fn a_name_folds_only_one_shown_net_with_an_arrow() {
        let mut card = card(&[("Unconnected", &[]), ("SDA", &["R1.1"]), ("Unconnected", &["R2.1"]), ("Unconnected", &["R3.1"])]);
        let sda = |open, folded| Row { section: Section::Connected, net: "SDA", open, folded };
        assert_eq!(card.rows().count(), 3, "the net without pins is not listed");
        assert_eq!(card.rows().next(), Some(sda(true, false)));

        assert_eq!(card.set_row(Section::Connected, "Unconnected", false), Err(2));
        assert_eq!(card.set_row(Section::Connected, "GND", false), Err(0));
        assert_eq!(card.set_row(Section::AcrossSheets, "SDA", false), Err(0));
        assert!(card.folded.is_empty() && card.folded_sheets.is_empty(), "a refused fold records nothing");

        assert_eq!(card.set_row(Section::Connected, "SDA", false), Ok(()));
        assert_eq!(card.rows().next(), Some(sda(false, true)));
    }

    /// A search lists only the nets it matches and shows them open. A fold set meanwhile is
    /// recorded and shows once the search text is empty again.
    #[test]
    fn a_fold_set_during_a_search_shows_when_the_search_ends() {
        let mut card = card(&[("SDA", &["R1.1"]), ("SCL", &["R2.1"])]);
        card.query = " r1 ".to_owned();
        assert_eq!(card.set_row(Section::Connected, "SCL", false), Err(0), "the search hides SCL");
        assert_eq!(card.set_row(Section::Connected, "SDA", false), Ok(()));
        assert_eq!(card.rows().collect::<Vec<_>>(), [Row { section: Section::Connected, net: "SDA", open: true, folded: true }]);
        card.query.clear();
        assert_eq!(card.rows().map(|row| (row.net, row.open)).collect::<Vec<_>>(), [("SDA", false), ("SCL", true)]);
    }
}
