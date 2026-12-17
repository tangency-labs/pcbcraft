//! Reuse the distributed native library records as pinned inputs for regeneration.
use pcbcraft_engine::{
    Session,
    library::sources::{Documents, NativeSource},
};
use serde_json::json;
use std::{error::Error, fs, path::Path, sync::Arc};

pub(super) const LIBRARY: &str = "pcbcraft-demos";

/// Load the example’s pinned part and model records and embed geometry when placing parts.
pub(crate) fn install(session: &mut Session, stem: &str) -> Result<(), Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(stem);
    let mut docs = Documents::new();
    docs.insert(
        "library.json".into(),
        json!({"format":"pcbcraft-library/1","id":LIBRARY,"name":"PCBcraft demos","license":"MIT OR Apache-2.0"}).to_string(),
    );
    for kind in ["models", "parts"] {
        for entry in fs::read_dir(root.join("library").join(kind).join(LIBRARY))? {
            let file = entry?.path();
            if let Some(id) = file.file_name().and_then(|s| s.to_str()).and_then(|s| s.strip_suffix(".r1.json")) {
                docs.insert(format!("{kind}/{id}.json"), fs::read_to_string(file)?);
            }
        }
    }
    install_records(session, &docs, root.join("assets"))
}

/// Reject even partial loads so a skipped model cannot silently lose its package body.
fn install_records(session: &mut Session, docs: &Documents, assets: std::path::PathBuf) -> Result<(), Box<dyn Error>> {
    let source = NativeSource::load(docs)?;
    if !source.problems().is_empty() {
        return Err(format!("demo library: {}", source.problems().join("\n")).into());
    }
    let source = source.with_model_reader(move |record| fs::read(assets.join(format!("{}.step", record.geometry.sha256))).map_err(|e| e.to_string()));
    session.install_library_source(LIBRARY, Arc::new(source))?;
    session.apply("project.set_model_storage", &json!({"expected_revision":session.revision(),"default":"embed"}))?;
    Ok(())
}

/// Every demo footprint needs a body in the documents shared by both offline outputs.
pub(super) fn verify_embedded(project: &pcbcraft_engine::Project, documents: &pcbcraft_engine::persistence::Documents) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let models = project.placed_models();
    let footprints = project.boards().map(|board| board.footprints().count()).sum::<usize>();
    let placements = models.iter().map(|model| model.placements.len()).sum::<usize>();
    if placements != footprints || placements == 0 {
        return Err(format!("demo has {placements} model placements for {footprints} footprints"));
    }
    for model in models {
        if project.model_storage().mode(&model.record.reference()) != pcbcraft_engine::part_instances::model_storage::ModelMode::Embed {
            return Err(format!("{} is linked instead of embedded", model.record.id));
        }
        let geometry = &model.record.geometry;
        let path = format!("assets/{}.step", geometry.sha256);
        let bytes = documents.get(&path).ok_or_else(|| format!("{} missing {path}", model.record.id))?;
        if bytes.len() as u64 != geometry.size_bytes || format!("{:x}", Sha256::digest(bytes)) != geometry.sha256 {
            return Err(format!("{} invalid {path}", model.record.id));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_support::Demo;

    /// Exercise the real resistor mapping without changing any distributed files.
    fn resistor_records() -> Documents {
        [
            ("library.json", r#"{"format":"pcbcraft-library/1","id":"pcbcraft-demos","name":"Test","license":"MIT"}"#),
            ("parts/resistor.json", include_str!("../../../../examples/dual-led/library/parts/pcbcraft-demos/resistor.r1.json")),
            ("models/r-0603-1608metric.json", include_str!("../../../../examples/dual-led/library/models/pcbcraft-demos/r-0603-1608metric.r1.json")),
        ]
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text.to_owned()))
        .collect()
    }

    #[test]
    fn invalid_record_prevents_installation() {
        let mut demo = Demo::new("Invalid record").unwrap();
        let mut docs = resistor_records();
        let model = docs.get_mut("models/r-0603-1608metric.json").unwrap();
        let mut record: serde_json::Value = serde_json::from_str(model).unwrap();
        record["geometry"]["sha256"] = json!("a".repeat(63));
        *model = record.to_string();
        let err = install_records(&mut demo.session, &docs, "unused".into()).unwrap_err();
        assert!(err.to_string().contains("sha256"), "{err}");
    }

    #[test]
    fn missing_step_stops_placement_before_field_edits() {
        let mut demo = Demo::new("Missing asset").unwrap();
        install_records(&mut demo.session, &resistor_records(), "missing-demo-assets".into()).unwrap();
        let err = demo.place("R1", "basic-components", "resistor", "470", (0, 0, 0, false)).unwrap_err();
        assert!(err.to_string().contains("r-0603-1608metric"), "{err}");
        assert_eq!(demo.session.model_notices()[0]["code"], "model_not_embedded");
    }

    #[test]
    fn publication_requires_matching_step_bytes() {
        let mut packed = pcbcraft_engine::persistence::decode_packed(include_bytes!("../../../../examples/dual-led.pc")).unwrap();
        verify_embedded(&packed.project, &packed.documents).unwrap();
        let path = packed.documents.keys().find(|path| path.ends_with(".step")).unwrap().clone();
        packed.documents.get_mut(&path).unwrap()[0] ^= 1;
        assert!(verify_embedded(&packed.project, &packed.documents).unwrap_err().contains(&path));
        packed.documents.remove(&path);
        assert!(verify_embedded(&packed.project, &packed.documents).unwrap_err().contains(&path));
    }
}
