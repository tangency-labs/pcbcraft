//! Front and back solder mask fields on the Physical stackup page. They edit the stackup's
//! surface dielectric entries only; mask artwork, openings and fabrication output are unchanged.
use super::*;
use pcbcraft_engine::board::{materials::Source, setup::SolderMask};

/// One side's draft text. Blank fields mean no entry; a source revision or locator set through
/// the command survives only while the source document text is unchanged.
#[derive(Debug)]
pub(super) struct Fields {
    original: Option<SolderMask>,
    thickness: Length,
    dk: String,
    df: String,
    material: String,
    source: String,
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
            thickness: Length::new(mask.map(|mask| mask.thickness_nm), unit),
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

    /// Draw one side's named fields; handles use `board_setup:stackup:solder_mask:<side>:<field>`.
    fn show(&mut self, ui: &mut Ui, side: &str, unit: units::Unit) {
        let title = if side == "front" { "Front" } else { "Back" };
        let handle = format!("board_setup:stackup:solder_mask:{side}");
        properties::section(ui, &format!("{title} solder mask"));
        form::card(ui, |ui| {
            form::named_text(ui, &format!("{title} mask thickness ({})", unit.symbol()), &mut self.thickness.text, format!("{handle}:thickness"));
            form::named_text(ui, &format!("{title} mask Dk"), &mut self.dk, format!("{handle}:dk"));
            form::named_text(ui, &format!("{title} mask loss tangent (Df)"), &mut self.df, format!("{handle}:df"));
            form::named_text(ui, &format!("{title} mask material"), &mut self.material, format!("{handle}:material"));
            form::named_text(ui, &format!("{title} mask source"), &mut self.source, format!("{handle}:source"));
        });
    }
}

impl Edit {
    /// Stage both surfaces' mask entries with the rest of the draft; Apply validates them.
    pub(super) fn solder_masks(ui: &mut Ui, candidate: &mut Candidate, unit: units::Unit) {
        for (fields, side) in candidate.masks.iter_mut().zip(["front", "back"]) {
            fields.show(ui, side, unit);
        }
        ui.label("Leave every field blank when the mask is unknown. These entries describe the coating for calculations; mask openings and fabrication files are unchanged.");
    }
}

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
