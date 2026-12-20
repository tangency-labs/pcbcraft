//! A native chooser can outlive its form or view. Count workers across all viewports
//! independently of result delivery, so automatic focus changes need not poll hidden UI.
use egui::{Context, Id, ViewportId};

pub(crate) struct NativePicker {
    ctx: Context,
    viewport: ViewportId,
}

impl NativePicker {
    /// Acquire before spawning. Move the guard into the worker, not its receiver.
    pub(crate) fn start(ctx: &Context) -> Self {
        ctx.data_mut(|data| *data.get_temp_mut_or_default::<usize>(Self::id()) += 1);
        Self { ctx: ctx.clone(), viewport: ctx.viewport_id() }
    }

    pub(crate) fn busy(ctx: &Context) -> bool {
        ctx.data(|data| data.get_temp::<usize>(Self::id()).unwrap_or_default() != 0)
    }

    fn id() -> Id {
        Id::unique("pcbcraft-native-file-pickers")
    }
}

impl Drop for NativePicker {
    /// Also wake the app on spawn failure, worker unwind or a closed origin viewport.
    fn drop(&mut self) {
        self.ctx.data_mut(|data| {
            let count = data.get_temp_mut_or_default::<usize>(Self::id());
            *count = count.saturating_sub(1);
        });
        self.ctx.request_repaint_of(ViewportId::ROOT);
        if self.viewport != ViewportId::ROOT {
            self.ctx.request_repaint_of(self.viewport);
        }
    }
}
