//! The findings one report lists: the longest prefix in report order whose estimated bytes fit
//! the report budget. Findings past it are counted per rule, never refused.
use super::{CaptureSource, CheckError, ContactTerminal, Finding, PadOccurrenceRef, Reference, RuleId, Subject, budget::Budget};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BinaryHeap},
};

/// A borrowed [`Subject`] with the same variants and fields in the same order, so it orders
/// exactly like the subject it describes without copying its strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SubjectKey<'a> {
    Footprint { footprint: &'a Reference, source: &'a CaptureSource },
    Pad { footprint: &'a Reference, number: &'a str, source: &'a CaptureSource },
    PasteWindow { footprint: &'a Reference, number: &'a str, window: u16, source: &'a CaptureSource },
    Terminal { part: &'a Reference, package: &'a str, terminal: &'a str, source: &'a CaptureSource },
    PackagePad { part: &'a Reference, package: &'a str, number: &'a str, source: &'a CaptureSource },
    Contact { symbol: &'a Reference, unit: &'a str, at_nm: [i64; 2], terminals: &'a [ContactTerminal], source: &'a CaptureSource },
}

impl<'a> SubjectKey<'a> {
    /// Borrow `subject` as a key of the same variant with each field borrowed in the same
    /// order (only the `[i64; 2]` contact position is copied), without cloning a string.
    /// Because the variant order and field order match [`Subject`], two keys compare exactly
    /// as their subjects do; [`Listed::key`] relies on that so the report order of borrowed
    /// keys is the subjects' own order.
    pub(super) fn of(subject: &'a Subject) -> Self {
        match subject {
            Subject::Footprint { footprint, source } => Self::Footprint { footprint, source },
            Subject::Pad { footprint, number, source } => Self::Pad { footprint, number, source },
            Subject::PasteWindow { footprint, number, window, source } => Self::PasteWindow { footprint, number, window: *window, source },
            Subject::Terminal { part, package, terminal, source } => Self::Terminal { part, package, terminal, source },
            Subject::PackagePad { part, package, number, source } => Self::PackagePad { part, package, number, source },
            Subject::Contact { symbol, unit, at_nm, terminals, source } => Self::Contact { symbol, unit, at_nm: *at_nm, terminals, source },
        }
    }
}

/// Report order: rule, subject, then first occurrence.
type Key<'a> = (RuleId, SubjectKey<'a>, Option<&'a PadOccurrenceRef>);

/// One listed finding, its estimated bytes and its evaluation sequence, which breaks ties the
/// way a stable sort of the evaluation order would.
#[derive(Debug)]
struct Listed {
    finding: Finding,
    bytes: usize,
    sequence: usize,
}

impl Listed {
    fn key(&self) -> Key<'_> {
        (self.finding.rule, SubjectKey::of(&self.finding.subject), self.finding.occurrences.first())
    }
}

impl PartialEq for Listed {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Listed {}

impl PartialOrd for Listed {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Listed {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key()).then(self.sequence.cmp(&other.sequence))
    }
}

/// Collects findings in evaluation order and keeps the longest report-order prefix that fits.
///
/// Invariant: every listed finding comes before `cutoff` in report order, and `cutoff` is the
/// first finding offered so far that is not listed. A finding at or after the cutoff is only
/// counted, without building it. One that fits is listed; one that does not displaces listed
/// findings that come after it, last first, until the rest fit, and the last one displaced
/// becomes the cutoff. The listed findings are therefore always exactly the offered findings
/// before the cutoff, the longest such prefix that fits.
pub(super) struct Listing<'b> {
    output: &'b mut Budget,
    listed: BinaryHeap<Listed>,
    cutoff: Option<Listed>,
    omitted: BTreeMap<RuleId, usize>,
    sequence: usize,
}

impl<'b> Listing<'b> {
    /// Reserve the report envelope, so even an empty report fits.
    pub(super) fn new(output: &'b mut Budget) -> Result<Self, CheckError> {
        output.envelope()?;
        Ok(Self { output, listed: BinaryHeap::new(), cutoff: None, omitted: BTreeMap::new(), sequence: 0 })
    }

    /// Offer one finding by its report-order key and estimated bytes. `build` runs only when the
    /// finding may be listed, so findings past the cutoff cost a comparison and a count.
    pub(super) fn offer(
        &mut self,
        rule: RuleId,
        subject: SubjectKey<'_>,
        first: Option<&PadOccurrenceRef>,
        bytes: usize,
        build: impl FnOnce() -> Finding,
    ) -> Result<(), CheckError> {
        self.output.checkpoint()?;
        let sequence = self.sequence;
        self.sequence = self.sequence.saturating_add(1);
        let key = (rule, subject, first);
        // A later sequence makes an equal key come after the cutoff too.
        if self.cutoff.as_ref().is_some_and(|cutoff| key >= cutoff.key()) {
            self.omit(rule);
            return Ok(());
        }
        if bytes <= self.output.remaining {
            self.output.remaining -= bytes;
            self.listed.push(Listed { finding: build(), bytes, sequence });
            return Ok(());
        }
        if self.listed.peek().is_none_or(|last| last.key() <= key) {
            self.displace(Listed { finding: build(), bytes, sequence });
            return Ok(());
        }
        let mut deficit = bytes - self.output.remaining;
        self.output.remaining = 0;
        self.listed.push(Listed { finding: build(), bytes, sequence });
        while deficit > 0 {
            let Some(last) = self.listed.pop() else { break };
            if last.bytes >= deficit {
                self.output.remaining = last.bytes - deficit;
                deficit = 0;
            } else {
                deficit -= last.bytes;
            }
            self.displace(last);
        }
        Ok(())
    }

    /// Count a finding that is not listed and make it the cutoff; it precedes the old cutoff.
    fn displace(&mut self, finding: Listed) {
        self.omit(finding.finding.rule);
        self.cutoff = Some(finding);
    }

    fn omit(&mut self, rule: RuleId) {
        let count = self.omitted.entry(rule).or_default();
        *count = count.saturating_add(1);
    }

    /// The listed findings in report order and the count of findings past them, per rule.
    pub(super) fn finish(self) -> (Vec<Finding>, BTreeMap<RuleId, usize>) {
        (self.listed.into_sorted_vec().into_iter().map(|listed| listed.finding).collect(), self.omitted)
    }
}
