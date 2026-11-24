//! Objects an ASCII save is known to lose, routed to the source that still holds them.
//!
//! A plain-text save keeps some objects incompletely: a TrueType text keeps its font name but
//! no font data, and a board-shape region keeps its kind but none of its outline vertices.
//! Such an object is never taken from the ASCII save. [`LossRules`] recognise the records that
//! hold one, and [`route`] asks each [`ReplacementSource`] in turn for it: the binary board, or
//! the Gerber X2 or STEP export of it. When no source supplies an object it is reported as
//! *source lossy*, and a report that holds one cannot be signed off.
//!
//! Every other record, a multi-line text included, is read from the ASCII save as usual.

use std::fmt;

use serde::Serialize;

use crate::framing::Record;
use crate::values::ValueError;

/// What an ASCII save loses of an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LossKind {
    /// A text in a TrueType font: the save keeps the font's name but none of its glyphs.
    TrueTypeText,
    /// A board-shape region: the save keeps its kind but none of its outline vertices.
    RegionWithoutVertices,
}

impl fmt::Display for LossKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TrueTypeText => "TrueType text without font data",
            Self::RegionWithoutVertices => "region without outline vertices",
        })
    }
}

/// How a record shows that it holds a lost object.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Test {
    /// The named flag property is `TRUE`.
    FlagSet(String),
    /// The record has no property of the given name.
    Lacks(String),
}

/// One rule: records of a kind that pass a test hold an object of a loss kind.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    loss: LossKind,
    record_kind: Vec<u8>,
    test: Test,
}

/// The rules that recognise records holding a lost object. Names compare without regard to
/// ASCII case.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LossRules {
    rules: Vec<Rule>,
}

impl LossRules {
    /// No rules: nothing is treated as lost.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records of `record_kind` whose flag `flag` is `TRUE` hold an object of kind `loss`.
    pub fn with_flag_rule(mut self, loss: LossKind, record_kind: &str, flag: &str) -> Self {
        self.rules.push(Rule { loss, record_kind: record_kind.as_bytes().to_vec(), test: Test::FlagSet(flag.into()) });
        self
    }

    /// Records of `record_kind` without a `property` property hold an object of kind `loss`.
    pub fn with_missing_property_rule(mut self, loss: LossKind, record_kind: &str, property: &str) -> Self {
        self.rules.push(Rule { loss, record_kind: record_kind.as_bytes().to_vec(), test: Test::Lacks(property.into()) });
        self
    }

    /// The loss kind of the first rule `record` passes, or `None` when it holds no lost object.
    pub fn classify(&self, record: &Record) -> Result<Option<LossKind>, ValueError> {
        let Some(kind) = record.kind() else {
            return Ok(None);
        };
        for rule in self.rules.iter().filter(|rule| rule.record_kind.eq_ignore_ascii_case(kind)) {
            let passes = match &rule.test {
                Test::FlagSet(flag) => record.flag(flag)? == Some(true),
                Test::Lacks(property) => record.property(property).is_none(),
            };
            if passes {
                return Ok(Some(rule.loss));
            }
        }
        Ok(None)
    }
}

/// A lost object, as the ASCII save locates it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LostObject {
    /// What the save loses of it.
    pub loss: LossKind,
    /// Its 0-based position among the lost objects of the same loss kind, in file order.
    pub ordinal: u64,
    /// The record's kind, as written.
    pub record_kind: String,
    /// The byte offset at which its record starts.
    pub offset: u64,
    /// The 1-based line on which its record starts.
    pub line: u64,
}

/// A point in nanometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Point {
    /// X in nanometres.
    pub x: i64,
    /// Y in nanometres.
    pub y: i64,
}

/// What a replacement source supplies for a lost object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Replacement {
    /// Closed outlines in nanometres: the glyphs of a text, or the outline of a region.
    Outlines(Vec<Vec<Point>>),
}

/// A source that still holds what an ASCII save loses: the binary board, or an export of it.
pub trait ReplacementSource {
    /// The source's name for the report, for example "Gerber X2 export".
    fn name(&self) -> &str;

    /// The replacement for `object`, read from `record` where that helps to match it, or `None`
    /// when this source does not hold it.
    fn replace(&self, object: &LostObject, record: &Record) -> Option<Replacement>;
}

/// Where a lost object comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum Outcome {
    /// Taken from the named source.
    FromSource {
        /// The source's name.
        source: String,
        /// What it supplied.
        replacement: Replacement,
    },
    /// No source supplied it: the ASCII save is all there is, and it is incomplete.
    SourceLossy,
}

/// One lost object and where it comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RoutedObject {
    /// The object, as the ASCII save locates it.
    pub object: LostObject,
    /// Where it comes from.
    pub outcome: Outcome,
}

/// Every lost object of a file and where each comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LossReport {
    /// The lost objects, in file order.
    pub objects: Vec<RoutedObject>,
}

impl LossReport {
    /// The objects no source supplied.
    pub fn source_lossy(&self) -> impl Iterator<Item = &LostObject> {
        self.objects.iter().filter(|routed| routed.outcome == Outcome::SourceLossy).map(|routed| &routed.object)
    }

    /// Whether the import can be signed off: only when no object is source lossy.
    pub fn can_sign_off(&self) -> bool {
        self.source_lossy().next().is_none()
    }
}

/// Collects a [`LossReport`] one record at a time.
pub struct LossRouter<'a> {
    rules: &'a LossRules,
    sources: &'a [&'a dyn ReplacementSource],
    counts: Vec<(LossKind, u64)>,
    report: LossReport,
}

impl<'a> LossRouter<'a> {
    /// Starts routing with `rules`, asking `sources` in order.
    pub fn new(rules: &'a LossRules, sources: &'a [&'a dyn ReplacementSource]) -> Self {
        Self { rules, sources, counts: Vec::new(), report: LossReport::default() }
    }

    /// Routes `record` when it holds a lost object; returns whether it does.
    ///
    /// A record that holds one must not be read from the ASCII save.
    pub fn add(&mut self, record: &Record) -> Result<bool, ValueError> {
        let Some(loss) = self.rules.classify(record)? else {
            return Ok(false);
        };
        let ordinal = match self.counts.iter_mut().find(|(kind, _)| *kind == loss) {
            Some((_, count)) => {
                *count += 1;
                *count - 1
            }
            None => {
                self.counts.push((loss, 1));
                0
            }
        };
        let object = LostObject {
            loss,
            ordinal,
            record_kind: record.kind().map(|kind| String::from_utf8_lossy(kind).into_owned()).unwrap_or_default(),
            offset: record.offset(),
            line: record.line(),
        };
        let outcome = self
            .sources
            .iter()
            .find_map(|source| source.replace(&object, record).map(|replacement| Outcome::FromSource { source: source.name().into(), replacement }))
            .unwrap_or(Outcome::SourceLossy);
        self.report.objects.push(RoutedObject { object, outcome });
        Ok(true)
    }

    /// The finished report.
    pub fn finish(self) -> LossReport {
        self.report
    }
}

/// Routes every lost object among `records`, asking `sources` in order.
pub fn route<'r>(
    records: impl IntoIterator<Item = &'r Record>,
    rules: &LossRules,
    sources: &[&dyn ReplacementSource],
) -> Result<LossReport, ValueError> {
    let mut router = LossRouter::new(rules, sources);
    for record in records {
        router.add(record)?;
    }
    Ok(router.finish())
}

#[cfg(test)]
mod tests;
