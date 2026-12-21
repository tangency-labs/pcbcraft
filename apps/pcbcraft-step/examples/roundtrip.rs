//! Exercise the browser kernel with the same stack as the board worker.
//! Run the wasm-bindgen Node target and call roundtrip() from its generated module.
fn main() {}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn roundtrip() -> Result<u64, String> {
    use pcbcraft_geometry::{Body, read_step_preview, write_step};
    let body = Body::cuboid("Block", [0; 3], [1_000_000, 2_000_000, 3_000_000]).map_err(|e| e.to_string())?;
    let before = body.bounding_box().map_err(|e| e.to_string())?;
    let bytes = write_step("fixture", &[body]).map_err(|e| e.to_string())?;
    let read = read_step_preview(&bytes).map_err(|e| e.to_string())?;
    if !read.refused.is_empty() || read.bodies.len() != 1 {
        return Err("Expected one solid after STEP round trip".into());
    }
    let after = read.bodies[0].bounding_box().map_err(|e| e.to_string())?;
    let deviation = after.max_deviation_nm(&before);
    if deviation > 1_000 {
        return Err("STEP round trip exceeds 1 µm deviation".into());
    }
    Ok(deviation as u64)
}
