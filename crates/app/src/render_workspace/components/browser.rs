//! The preview worker retains only the previous board's verified local meshes.
use super::*;
use js_sys::{Float64Array, Function, Promise, Uint8Array};
use std::cell::RefCell;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

thread_local! {
    static PREVIOUS: RefCell<BTreeMap<ModelGroupKey, Arc<Vec<Triangle>>>> = RefCell::default();
}

impl Bodies {
    pub(in crate::render_workspace) async fn embedded(
        models: Vec<PlacedModel>,
        stock: &BoardMesh,
        thickness: i64,
        read: &Function,
    ) -> Result<Self, JsValue> {
        let mut bounds = Bounds::EMPTY;
        for &[x, y, z] in &stock.positions_nm {
            bounds.add(Vec3::new(x as f64, y as f64, z as f64) * 1e-6);
        }
        let mut result = Self { center: Some(bounds.center()), thickness, ..Self::default() };
        let mut remaining = MAX_TRIANGLES;
        let mut next = BTreeMap::new();
        let catalog = Catalog::default();
        // Submit at most two imports concurrently. Consume them in placement order
        // so scheduling cannot affect which occurrences fit the triangle budget.
        let mut pending_count: usize = models.iter().map(|m| m.placements.len()).sum();
        let mut jobs = models
            .into_iter()
            .map(|model| {
                let cached = PREVIOUS.with_borrow(|old| old.get(&model.group_key()).cloned());
                let job = if cached.is_none() && model.is_embedded() && model.record.geometry.size_bytes <= 16 * 1024 * 1024 {
                    model.read(&catalog).ok().and_then(|bytes| {
                        read.call2(&JsValue::UNDEFINED, &JsValue::from_str(&model.record.geometry.sha256), &Uint8Array::from(bytes.as_ref()))
                            .ok()?
                            .dyn_into::<Promise>()
                            .ok()
                    })
                } else {
                    None
                };
                (model, cached, job)
            })
            .peekable();
        while let Some((model, cached, job)) = jobs.next() {
            let count = model.placements.len();
            if remaining == 0 {
                result.skipped += pending_count;
                break;
            }
            pending_count -= count;
            let key = model.group_key();
            let local = if let Some(local) = cached {
                local
            } else {
                let Some(job) = job else {
                    result.skipped += count;
                    continue;
                };
                let _ = jobs.peek();
                let data = JsFuture::from(job).await?;
                let Ok(data) = data.dyn_into::<Float64Array>() else {
                    result.skipped += count;
                    continue;
                };
                let mut local = Vec::new();
                for tri in data.to_vec().chunks_exact(10) {
                    let points = [0, 3, 6].map(|i| crate::model_frame::point([tri[i] as i64, tri[i + 1] as i64, tri[i + 2] as i64], &model.record));
                    local.push((points, (tri[9] >= 0.).then(|| (tri[9] as u32).to_le_bytes())));
                }
                Arc::new(local)
            };
            let kept = count.min(remaining.checked_div(local.len()).unwrap_or_default());
            result.skipped += count - kept;
            if kept > 0 {
                remaining -= kept * local.len();
                next.insert(model.group_key(), Arc::clone(&local));
                result.groups.insert(key, Group { local, placements: model.placements[..kept].to_vec() });
            }
        }
        PREVIOUS.set(next);
        Ok(result)
    }
}
