//! Write an original guided-routing project for interactive inspection; no route is precommitted.
use pcbcraft_engine as engine;
#[allow(dead_code)] // The shared fixture also exports a synthetic footprint recipe for tests.
#[path = "demo_support/circular_guide.rs"]
mod fixture;

/// Export through the production codec, refusing to overwrite an existing project.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: circular_guide_demo NEW_PROJECT.pc")?;
    let session = fixture::demo()?;
    let snapshot = session.snapshot().ok_or("project")?;
    let bytes = engine::persistence::encode_packed(snapshot)?;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    std::io::Write::write_all(&mut file, &bytes)?;
    Ok(())
}
