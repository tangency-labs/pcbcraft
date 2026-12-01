//! Aggregate accounting for one library check. Charges are made on borrowed inputs before
//! copying them or adding entries to temporary or retained collections.
use super::{CaptureSource, CheckError, Reference};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Maximum aggregate work units for one check, derived from the 32 MiB native source limit.
///
/// Bound on what a natively loadable source (`<= 8,192` files, `<= 1 MiB` per file, `<= 32 MiB`
/// total UTF-8, `<= 1,024` pads/footprint, `<= 1,024` terminals/symbol, `<= 64` packages/part)
/// is charged for its own text. A string costs `32 + 6 * len`. Part identity (reference, document
/// path, symbol reference) is charged once per part, at most about 3,400 units for each of the
/// at most 8,192 files (about 28 M units in all). Each package is charged 256 plus its name and
/// footprint reference, against at least 70 bytes of package JSON. Each mapping entry
/// `"t":["p"],` is charged `64 + 4 * 32 + 12 * (len(t) + len(p))` (the entry and two
/// visits to each label), the most per byte of any element: 216 units for 10 bytes with one-byte
/// IDs, less with longer ones; an extra or unconnected pad is charged twice, 76 units for 4 bytes.
/// Findings add no unbacked work: each package with a symbol is charged for traversing its shared
/// list of terminals, each distinct pad checked for coverage is charged,
/// and repeated pads come from charged pads and map entries. A source is therefore charged at most
/// 22 units per byte (about 738 M units at 32 MiB), and `measure_native_limit_*` asserts that.
///
/// Release measurements of full 32 MiB sources (the ignored `measure_native_limit_*` tests)
/// charged 18.71 u/B for compact 1:1 terminal-to-pad maps, 16.41 for packages listing every pad
/// as unconnected, 6.61 for parts with the longest identities the formats allow (64-character
/// IDs, 128-byte file names, 64 packages per part and a symbol from another library), 4.54 for
/// symbol-less packages, 2.34 for compact 1,024-pad footprints and 1.46 for pretty-printed 32×32
/// BGAs. With packed assignments and shared terminal lists, the 1:1 map fixture added 91 MiB
/// of resident memory, down from 1,172 MiB. The largest observed increase was 237 MiB for
/// 345,792 packages with long part identities. The measurement excludes the process baseline
/// and the source text already held when the check begins.
///
/// Sizing the budget at `32 * MAX_SOURCE_BYTES` (`1,073,741,824` units) admits
/// every full 32 MiB native source, including desktop folder checks that cannot split a folder,
/// and leaves at least 335 M units for drafts and referenced catalog definitions (roughly 900
/// distinct 1,024-pad catalog footprints at about 375,000 units each), which bounds catalog
/// fan-out amplification.
pub(super) const MAX_WORK: usize = 32 * super::super::sources::MAX_SOURCE_BYTES;
/// Upper bound on the estimated compact bytes of the findings a report lists. It bounds the
/// listed rows, never the check: findings past it in report order are counted per rule but not
/// listed, and the report says how many. At the estimate's cost of about 1,000 bytes for an
/// ordinary finding (a 1,002-byte unaccounted pad of `acme/tps62130-rgt` in
/// `parts/tps62130-rgt.json`), 4 MiB lists about 4,000 findings: more than one review pass
/// fixes, while keeping a headless response and the retained rows to a few megabytes however
/// many findings a library has (a library with symbol fan-out can have millions). Measured in
/// release (`many_defective_parts_get_a_truncated_report_not_a_size_error`): 5,000 such parts
/// list 4,039 findings and count 961 more in a 1,918,890-byte report, checked in 129 ms.
pub(super) const MAX_REPORT_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct Budget {
    pub(super) remaining: usize,
    limit: usize,
    what: &'static str,
    cancel: Option<Arc<AtomicBool>>,
}

impl Budget {
    pub(super) fn work(limit: usize) -> Self {
        Self { remaining: limit, limit, what: "Library check work units", cancel: None }
    }

    pub(super) fn report(limit: usize) -> Self {
        Self { remaining: limit, limit, what: "Library check report byte budget", cancel: None }
    }

    pub(super) fn with_cancel(mut self, cancel: Option<Arc<AtomicBool>>) -> Self {
        self.cancel = cancel;
        self
    }

    /// Check for cancellation at bounded work boundaries before charging or allocating.
    pub(super) fn checkpoint(&self) -> Result<(), CheckError> {
        if self.cancel.as_ref().is_some_and(|cancel| cancel.load(Ordering::Relaxed)) {
            return Err(CheckError::Cancelled);
        }
        Ok(())
    }

    /// Refuse cancellation or exhausted work before allocating the charged data.
    pub(super) fn charge(&mut self, units: usize) -> Result<(), CheckError> {
        self.checkpoint()?;
        self.remaining = self.remaining.checked_sub(units).ok_or_else(|| CheckError::TooLarge { what: self.what.into(), limit: self.limit })?;
        Ok(())
    }

    /// Per-entry overhead, plus a byte-weighted charge even for unchecked input strings.
    pub(super) fn text(&mut self, text: &str) -> Result<(), CheckError> {
        self.charge(text_cost(text))
    }

    /// Charge both strings of a revision-qualified reference.
    pub(super) fn reference(&mut self, reference: &Reference) -> Result<(), CheckError> {
        self.text(&reference.library)?;
        self.text(&reference.id)
    }

    /// Only a document source carries variable-length path text.
    pub(super) fn source(&mut self, source: &CaptureSource) -> Result<(), CheckError> {
        if let CaptureSource::Document { path } = source {
            self.text(path)?;
        }
        Ok(())
    }

    /// Account for the report envelope even when there are no findings: the digest, stage,
    /// counts, `blocks_publish`, `truncated`, `omitted` and one total per rule, about 560 bytes
    /// with every number at 20 digits.
    pub(super) fn envelope(&mut self) -> Result<(), CheckError> {
        self.charge(1024)
    }

    /// Estimated compact bytes of one listed finding. 512 covers fixed JSON fields, static
    /// strings, numeric fields and separators. A pad occurrence needs at most 48 bytes including
    /// its comma (u64 index and u16 ordinal). The only variable text is in the subject; JSON
    /// escaping takes at most 6 bytes per UTF-8 byte. Each finding pays for its own copy, even
    /// when all findings refer to the same part or document.
    pub(super) fn finding_bytes(reference: &Reference, source: &CaptureSource, package: Option<&str>, number: &str, occurrences: usize) -> usize {
        let path = match source {
            CaptureSource::Document { path } => text_cost(path),
            CaptureSource::Draft | CaptureSource::Catalog => 0,
        };
        [
            512,
            48usize.saturating_mul(occurrences),
            text_cost(&reference.library),
            text_cost(&reference.id),
            path,
            package.map_or(0, text_cost),
            text_cost(number),
        ]
        .into_iter()
        .fold(0, usize::saturating_add)
    }
}

/// Work units, or estimated report bytes, for one string: per-entry overhead plus six per byte.
pub(super) fn text_cost(text: &str) -> usize {
    32usize.saturating_add(text.len().saturating_mul(6))
}
