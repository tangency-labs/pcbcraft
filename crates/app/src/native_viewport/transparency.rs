//! Camera-dependent index order for the browser's transparent pass.
use solidcraft_viewport_gpu::view::TRI_SIZE;

pub(super) struct FaceOrder {
    centers: Vec<[f32; 3]>,
    depths: Vec<(f32, u32)>,
    indices: Vec<u8>,
    back: Option<[f32; 3]>,
}

impl FaceOrder {
    /// Read the leading XYZ coordinates of each packed vertex once per mesh upload.
    pub(super) fn new(vertices: &[u8]) -> Self {
        let centers = vertices
            .as_chunks::<{ 3 * TRI_SIZE }>()
            .0
            .iter()
            .map(|triangle| {
                let mut center = [0.0; 3];
                for vertex in triangle.as_chunks::<TRI_SIZE>().0 {
                    for (sum, bytes) in center.iter_mut().zip(vertex.as_chunks::<4>().0) {
                        *sum += f32::from_le_bytes(*bytes) / 3.0;
                    }
                }
                center
            })
            .collect();
        Self { centers, depths: Vec::new(), indices: Vec::new(), back: None }
    }

    /// Sort far to near along the camera's eye-facing axis. Centroid order approximates
    /// intersecting faces. Panning and zooming preserve the previous index buffer.
    pub(super) fn update(&mut self, back: [f32; 3]) -> Option<&[u8]> {
        if self.back == Some(back) {
            return None;
        }
        self.back = Some(back);
        self.depths.clear();
        self.depths.extend(self.centers.iter().enumerate().map(|(face, p)| (p[0] * back[0] + p[1] * back[1] + p[2] * back[2], face as u32 * 3)));
        self.depths.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.indices.clear();
        for &(_, first) in &self.depths {
            for index in first..first + 3 {
                self.indices.extend_from_slice(&index.to_le_bytes());
            }
        }
        Some(&self.indices)
    }
}

/// Orbiting to the opposite side reverses layer order without reversing face winding.
#[test]
fn translucent_faces_follow_camera() {
    let mut vertices = vec![0; 6 * TRI_SIZE];
    for (vertex, z) in vertices.as_chunks_mut::<TRI_SIZE>().0.iter_mut().zip([1f32, 1., 1., -1., -1., -1.]) {
        vertex[8..12].copy_from_slice(&z.to_le_bytes());
    }
    let mut order = FaceOrder::new(&vertices);
    let bytes = |indices: [u32; 6]| indices.into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>();
    assert_eq!(order.update([0., 0., 1.]).unwrap(), bytes([3, 4, 5, 0, 1, 2]));
    assert!(order.update([0., 0., 1.]).is_none());
    assert_eq!(order.update([0., 0., -1.]).unwrap(), bytes([0, 1, 2, 3, 4, 5]));
}
