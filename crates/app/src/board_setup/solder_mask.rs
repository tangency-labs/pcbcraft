//! Front and back solder mask fields on the Physical stackup page. They edit the stackup's
//! surface dielectric entries only; mask artwork, openings and fabrication output are unchanged.
use super::*;
use pcbcraft_engine::board::{materials::Source, setup::SolderMask};

/// One side's draft text. Blank fields mean no entry; a source revision or locator set through
/// the command survives only while the source document text is unchanged.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fields {
    original: Option<SolderMask>,
    thickness: Length,
    dk: String,
    df: String,
    material: String,
    source: String,
}

/// Seed a thickness as a bare number in `unit`, since the field shows the unit beside it. The
/// unedited text still returns the exact stored value through [`Length::value`].
fn bare_length(value: Option<i64>, unit: units::Unit) -> Length {
    let text = value.map(|nm| units::label(nm, unit).trim_end_matches(unit.symbol()).trim_end().to_owned()).unwrap_or_default();
    Length { original: value, initial: text.clone(), text }
}

/// A typical 20 µm mask in the display unit, shown only as an empty-field example.
pub(super) fn thickness_example(unit: units::Unit) -> &'static str {
    match unit {
        units::Unit::Mm => "e.g. 0.020",
        units::Unit::Mil => "e.g. 0.8",
    }
}

/// Show exact millionths as a short decimal: 3,800,000 is "3.8".
fn millionths(value: u32) -> String {
    let text = format!("{}.{:06}", value / 1_000_000, value % 1_000_000);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Parse a dimensionless decimal into exact millionths, keeping blank as unknown.
fn parse_millionths(text: &str, what: &str) -> Result<Option<u32>, String> {
    materials::decimal(text, 6)
        .map_err(|error| format!("{what}: {error}"))?
        .map(|value| u32::try_from(value).map_err(|_| format!("{what} is out of range")))
        .transpose()
}

impl Fields {
    /// Seed the draft from the stored entry, or blank fields when the side has none.
    pub(super) fn new(mask: Option<&SolderMask>, unit: units::Unit) -> Self {
        Self {
            original: mask.cloned(),
            thickness: bare_length(mask.map(|mask| mask.thickness_nm), unit),
            dk: mask.map(|mask| millionths(mask.dk_millionths)).unwrap_or_default(),
            df: mask.and_then(|mask| mask.df_millionths).map(millionths).unwrap_or_default(),
            material: mask.and_then(|mask| mask.material.clone()).unwrap_or_default(),
            source: mask.and_then(|mask| mask.source.as_ref()).map(|source| source.document.clone()).unwrap_or_default(),
        }
    }

    /// Build the entry. All-blank fields give `None`; any other field without both a thickness
    /// and a Dk is an error. Range checks stay with the engine's shared validation.
    pub(super) fn value(&self, side: &str, unit: units::Unit) -> Result<Option<SolderMask>, String> {
        let thickness = self.thickness.value(unit)?;
        let dk = parse_millionths(&self.dk, &format!("{side} solder mask Dk"))?;
        let df = parse_millionths(&self.df, &format!("{side} solder mask loss tangent"))?;
        if thickness.is_none() && dk.is_none() && df.is_none() && self.material.is_empty() && self.source.is_empty() {
            return Ok(None);
        }
        let (Some(thickness_nm), Some(dk_millionths)) = (thickness, dk) else {
            return Err(format!("{side} solder mask needs a thickness and a Dk; clear all its fields to leave it unspecified"));
        };
        // A revision or locator belongs to its document, so drop both when the document text changes.
        let kept = self.original.as_ref().and_then(|mask| mask.source.as_ref()).filter(|source| source.document == self.source);
        let source = (!self.source.is_empty()).then(|| Source {
            document: self.source.clone(),
            revision: kept.and_then(|source| source.revision.clone()),
            locator: kept.and_then(|source| source.locator.clone()),
        });
        Ok(Some(SolderMask {
            thickness_nm,
            dk_millionths,
            df_millionths: df,
            material: (!self.material.is_empty()).then(|| self.material.clone()),
            source,
        }))
    }

    /// Draw one side under its Front or Back card heading. Labels stay short because the heading
    /// names the side; accessible names keep it. Thickness shows the display unit beside its
    /// input. Examples appear only in empty fields and are never stored, so unknown stays unset.
    /// Handles use `board_setup:stackup:solder_mask:<side>:<field>`.
    fn show(&mut self, ui: &mut Ui, side: &str, unit: units::Unit) {
        let title = if side == "front" { "Front" } else { "Back" };
        let handle = format!("board_setup:stackup:solder_mask:{side}");
        let name = |field: &str| format!("{title} solder mask {field}");
        properties::section(ui, &format!("{title} solder mask"));
        form::card(ui, |ui| {
            let fields = [
                ("Thickness", "thickness", Some(unit.symbol()), thickness_example(unit), &mut self.thickness.text),
                ("Dk", "Dk", None, "e.g. 3.8", &mut self.dk),
                ("Loss tangent", "loss tangent", None, "Optional, e.g. 0.02", &mut self.df),
                ("Material", "material", None, "Optional", &mut self.material),
                ("Source", "source", None, "Optional", &mut self.source),
            ];
            for ((label, field, suffix, example, value), id) in fields.into_iter().zip(["thickness", "dk", "df", "material", "source"]) {
                form::named_value(ui, label, &name(field), value, suffix, example, format!("{handle}:{id}"));
            }
        });
    }
}

impl Edit {
    /// Stage both surfaces' mask entries with the rest of the draft; Apply validates them.
    pub(super) fn solder_masks(ui: &mut Ui, candidate: &mut Candidate, unit: units::Unit) {
        ui.label(pcbcraft_chrome::shell::dim(MASK_HINT));
        for (fields, side) in candidate.masks.iter_mut().zip(["front", "back"]) {
            fields.show(ui, side, unit);
        }
    }
}

/// The one note above both mask cards: what blank means and what an entry needs.
const MASK_HINT: &str = "Leave a side blank when its mask is unknown. To enter a mask, give its thickness and Dk from the \
                         fabricator. These values feed calculations only; mask openings and fabrication files are unchanged.";

#[cfg(test)]
mod tests {
    use super::*;

    /// Millionths display and parsing are exact inverses for the shown precision.
    #[test]
    fn millionths_round_trip_through_display_text() {
        for value in [3_800_000, 3_500_000, 20_000, 1, 1_000_001] {
            assert_eq!(parse_millionths(&millionths(value), "Dk"), Ok(Some(value)));
        }
        assert_eq!(millionths(3_800_000), "3.8");
        assert_eq!(millionths(4_000_000), "4");
        assert_eq!(parse_millionths("", "Dk"), Ok(None));
        assert!(parse_millionths("-0.1", "Df").is_err());
    }

    /// A stored source revision and locator stay with their document and are dropped when the
    /// document text changes, so they never describe a different source.
    #[test]
    fn source_details_follow_their_document() {
        let unit = units::Unit::Mm;
        let stored = SolderMask {
            thickness_nm: 20_000,
            dk_millionths: 3_800_000,
            df_millionths: None,
            material: None,
            source: Some(Source { document: "Note A".into(), revision: Some("B".into()), locator: Some("p. 3".into()) }),
        };
        let mut fields = Fields::new(Some(&stored), unit);
        assert_eq!(fields.value("front", unit).unwrap().unwrap().source, stored.source);
        fields.source = "Note C".into();
        let source = fields.value("front", unit).unwrap().unwrap().source.unwrap();
        assert_eq!((source.document.as_str(), source.revision, source.locator), ("Note C", None, None));
    }
}
