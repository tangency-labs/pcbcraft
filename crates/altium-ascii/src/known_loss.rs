//! Routes records the caller marks as incomplete to replacement sources.
//!
//! The caller supplies [`LossRules`] and handles unmatched records. For each match, [`route`]
//! asks each [`ReplacementSource`] in order until one supplies a replacement. If none does,
//! the report marks the object as *source lossy* and cannot be signed off.
//!
//! The tests model TrueType text without font data and board regions without outline vertices.
//! These are synthetic examples, not verified rules about what Altium Designer exports.

use std::fmt;

use serde::Serialize;

use crate::framing::Record;
use crate::values::ValueError;

/// The omission a caller's rule assigns to a matching record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LossKind {
    /// TrueType text the caller treats as missing font data.
    TrueTypeText,
    /// A board region the caller treats as missing outline vertices.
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

    /// The loss kind of the first rule `record` passes, or `None` when no rule matches.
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
    /// The omission identified by the matching rule.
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

/// A caller-provided source of replacements for objects flagged by [`LossRules`].
pub trait ReplacementSource {
    /// The source's name for the report, for example "Gerber X2 export".
    fn name(&self) -> &str;

    /// The replacement for `object`, read from `record` where that helps to match it, or `None`
    /// when this source does not hold it. For regions without vertices, the router skips
    /// replacements that contain no points and tries the next source.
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
    /// None of the supplied sources provided a replacement.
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
            .find_map(|source| {
                let replacement = source.replace(&object, record)?;
                let Replacement::Outlines(outlines) = &replacement;
                if loss == LossKind::RegionWithoutVertices && outlines.iter().all(Vec::is_empty) {
                    return None;
                }
                Some(Outcome::FromSource { source: source.name().into(), replacement })
            })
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
