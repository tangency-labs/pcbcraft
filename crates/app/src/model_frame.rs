//! Coordinate transforms shared by package previews and the board viewer.
use pcbcraft_engine::library::parts::{ModelRecord, UpAxis};
use solidcore_record::Vec3;

/// Share local axes with footprint inspection and the package editor.
pub(crate) use pcbcraft_engine::board::model_pose::alignment_transform;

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
