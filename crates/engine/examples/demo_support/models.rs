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
    let source = NativeSource::load(&docs)?
        .with_model_reader(move |record| fs::read(root.join("assets").join(format!("{}.step", record.geometry.sha256))).map_err(|e| e.to_string()));
    session.install_library_source(LIBRARY, Arc::new(source))?;
    session.apply("project.set_model_storage", &json!({"expected_revision":session.revision(),"default":"embed"}))?;
    Ok(())
}
