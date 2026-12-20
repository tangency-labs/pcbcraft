//! Coordinate transforms shared by package previews and the board viewer.
use pcbcraft_engine::library::parts::{ModelRecord, UpAxis};
use solidcore_record::Vec3;

/// Use exactly the board viewer's local axes for the package editor.
pub(crate) fn alignment_transform(alignment: Option<pcbcraft_engine::library::parts::Alignment>) -> pcbcraft_geometry::Transform {
    let translation_nm = alignment.and_then(|a| a.offset).map_or([0; 3], |o| [o.x_nm, o.y_nm, o.z_nm]);
    let rotation = alignment.and_then(|a| a.rotation_mdeg).unwrap_or_default();
    let [(sx, cx), (sy, cy), (sz, cz)] = [rotation.x, rotation.y, rotation.z].map(|v| (f64::from(v) * 0.001).to_radians().sin_cos());
    // Columns of Rx · Ry · Rz, the images of the model's basis vectors.
    let axes = [
        [cy * cz, cx * sz + sx * sy * cz, sx * sz - cx * sy * cz],
        [-cy * sz, cx * cz - sx * sy * sz, sx * cz + cx * sy * sz],
        [sy, -sx * cy, cx * cy],
    ];
    pcbcraft_geometry::Transform { axes, translation_nm }
}

/// Apply F = T(offset) · Rx(+90°) for Y-up records, then convert nm to renderer millimetres.
pub(crate) fn point([x, y, z]: [i64; 3], record: &ModelRecord) -> Vec3 {
    let [x, y, z] = [x as f64, y as f64, z as f64];
    let frame = record.source_frame;
    let [x, y, z] = if frame.is_some_and(|frame| frame.up_axis == Some(UpAxis::Y)) { [x, -z, y] } else { [x, y, z] };
    let offset = frame.and_then(|frame| frame.origin_offset);
    Vec3::new(
        (x + offset.map_or(0, |offset| offset.x_nm) as f64) / 1_000_000.0,
        (y + offset.map_or(0, |offset| offset.y_nm) as f64) / 1_000_000.0,
        (z + offset.map_or(0, |offset| offset.z_nm) as f64) / 1_000_000.0,
    )
}
