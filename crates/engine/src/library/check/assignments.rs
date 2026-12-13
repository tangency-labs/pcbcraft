//! Compact immutable package assignments. Native part maps are decoded one document at a time.
use serde::{Serialize, Serializer, ser::SerializeMap};
use std::collections::BTreeMap;

/// Store a sequence of strings in one buffer without allocating for each pad label.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PadLabels(Option<Box<LabelBuffer>>);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LabelBuffer {
    text: String,
    ends: Vec<usize>,
}

impl LabelBuffer {
    /// Append a label and record its new UTF-8 end offset.
    fn push(&mut self, label: &str) {
        self.text.push_str(label);
        self.ends.push(self.text.len());
    }

    /// Return a label by its recorded UTF-8 byte boundaries.
    fn get(&self, index: usize) -> &str {
        let start = index.checked_sub(1).map_or(0, |previous| self.ends[previous]);
        &self.text[start..self.ends[index]]
    }

    fn iter(&self) -> impl ExactSizeIterator<Item = &str> {
        (0..self.ends.len()).map(|index| self.get(index))
    }
}

impl PadLabels {
    /// Pack unconnected pad labels once, preserving their authored order.
    pub(super) fn from_labels(labels: &[String]) -> Self {
        if labels.is_empty() {
            return Self::default();
        }
        let mut buffer = LabelBuffer { text: String::with_capacity(labels.iter().map(String::len).sum()), ends: Vec::with_capacity(labels.len()) };
        for label in labels {
            buffer.push(label);
        }
        Self(Some(Box::new(buffer)))
    }

    /// Iterate in authored order, including repeated assignments.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().flat_map(|buffer| buffer.iter())
    }

    /// Whether the package lists any unconnected pads.
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

impl Serialize for PadLabels {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

/// A terminal-to-pad map in terminal order, with contiguous pad labels and one end index per terminal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalMapping(Option<Box<MappingBuffer>>);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MappingBuffer {
    terminals: LabelBuffer,
    pads: LabelBuffer,
    pad_ends: Vec<usize>,
}

impl TerminalMapping {
    /// Pack an already validated map in its canonical order and preserve each pad list verbatim.
    pub(super) fn from_map(mapping: &BTreeMap<String, Vec<String>>) -> Self {
        if mapping.is_empty() {
            return Self::default();
        }
        let mut buffer = MappingBuffer::default();
        for (terminal, pads) in mapping {
            buffer.terminals.push(terminal);
            for pad in pads {
                buffer.pads.push(pad);
            }
            buffer.pad_ends.push(buffer.pads.ends.len());
        }
        Self(Some(Box::new(buffer)))
    }

    /// Number of entries in the authored map, including empty lists.
    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |buffer| buffer.pad_ends.len())
    }

    /// Whether the authored map has any terminal entries.
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.iter().flat_map(|buffer| buffer.terminals.iter())
    }

    pub(super) fn pads(&self) -> impl Iterator<Item = &str> {
        self.0.iter().flat_map(|buffer| buffer.pads.iter())
    }

    /// Return the number of assignments for an exact, case-sensitive terminal ID.
    pub(super) fn count(&self, terminal: &str) -> usize {
        let Some(buffer) = &self.0 else { return 0 };
        let mut left = 0;
        let mut right = buffer.pad_ends.len();
        while left < right {
            let middle = left + (right - left) / 2;
            if buffer.terminals.get(middle) < terminal {
                left = middle + 1;
            } else {
                right = middle;
            }
        }
        if left < buffer.pad_ends.len() && buffer.terminals.get(left) == terminal { buffer.pad_range(left).len() } else { 0 }
    }
}

impl MappingBuffer {
    /// Locate the contiguous range of pads assigned to this terminal.
    fn pad_range(&self, index: usize) -> std::ops::Range<usize> {
        let start = index.checked_sub(1).map_or(0, |previous| self.pad_ends[previous]);
        start..self.pad_ends[index]
    }
}

impl Serialize for TerminalMapping {
    /// Emit the same terminal keys, order and pad lists as the original native map.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.len()))?;
        if let Some(buffer) = &self.0 {
            for (index, terminal) in buffer.terminals.iter().enumerate() {
                map.serialize_entry(terminal, &MappedPads { buffer, index })?;
            }
        }
        map.end()
    }
}

struct MappedPads<'a> {
    buffer: &'a MappingBuffer,
    index: usize,
}

impl Serialize for MappedPads<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.buffer.pad_range(self.index).map(|index| self.buffer.pads.get(index)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Check the original JSON shape and the evaluator's exact assignment counts.
    #[test]
    fn retains_canonical_labels_and_repeated_assignments() {
        let map = BTreeMap::from([("A".into(), vec!["4".into(), "4".into()]), ("B".into(), Vec::new()), ("C".into(), vec!["é".into(), "\"".into()])]);
        let packed = TerminalMapping::from_map(&map);
        assert_eq!(serde_json::to_string(&packed).unwrap(), serde_json::to_string(&map).unwrap());
        assert_eq!(packed.keys().collect::<Vec<_>>(), ["A", "B", "C"]);
        assert_eq!(packed.pads().collect::<Vec<_>>(), ["4", "4", "é", "\""]);
        assert_eq!(["A", "B", "C", "D"].map(|terminal| packed.count(terminal)), [2, 0, 2, 0]);
        assert_eq!(serde_json::to_string(&TerminalMapping::default()).unwrap(), "{}");

        let labels = vec!["4".into(), "4".into(), "é".into()];
        let packed = PadLabels::from_labels(&labels);
        assert_eq!(serde_json::to_string(&packed).unwrap(), serde_json::to_string(&labels).unwrap());
        assert_eq!(serde_json::to_string(&PadLabels::default()).unwrap(), "[]");
    }
}
