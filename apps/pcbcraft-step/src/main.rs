//! This module is loaded only in the browser board worker.
fn main() {}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn step_preview(bytes: &[u8]) -> Result<Vec<f64>, String> {
    let read = pcbcraft_geometry::read_step_preview(bytes).map_err(|e| e.to_string())?;
    if let Some(refusal) = read.refused.first() {
        return Err(refusal.message.clone());
    }
    let mut out = Vec::new();
    for placement in read.placements {
        let body = read.bodies.get(placement.body).ok_or("Missing STEP body")?.transformed(&placement.transform).map_err(|e| e.to_string())?;
        let colored = pcbcraft_geometry::substrate::tessellate_colored(&body, 10_000).map_err(|e| e.to_string())?;
        let mesh = colored.mesh;
        if out.len() / 10 + mesh.triangles.len() > 500_000 {
            return Err("STEP preview exceeds 500,000 triangles.".into());
        }
        // Nine nanometre coordinates and a packed RGBA value (-1 for the default).
        for (i, tri) in mesh.triangles.iter().enumerate() {
            for &index in tri {
                out.extend(mesh.positions_nm[index as usize].map(|v| v as f64));
            }
            out.push(colored.colors.get(i).copied().flatten().map_or(-1., |rgba| f64::from(u32::from_le_bytes(rgba))));
        }
    }
    Ok(out)
}
