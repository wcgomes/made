//! What every terminal pane shares for GPU drawing: the glyph atlas, the list
//! of closed panes and the framebuffer format. The app installs it once in
//! egui's context data when it has a wgpu render state; a pane that finds none
//! (a headless harness without wgpu) draws with the old painter path instead.

use std::sync::{Arc, Mutex, PoisonError};

use eframe::{
    egui::{self, Id},
    egui_wgpu::RenderState,
    wgpu,
};

use super::{GlyphAtlas, PaneEvictions};

/// The state shared by all panes of one egui context.
#[derive(Clone)]
pub struct GridShared {
    /// Format of the framebuffer the callbacks draw into.
    pub target_format: wgpu::TextureFormat,
    /// The one glyph atlas, for every pane.
    pub atlas: Arc<Mutex<GlyphAtlas>>,
    /// Where a closing pane reports its id.
    pub evictions: PaneEvictions,
}

fn shared_id() -> Id {
    Id::unique("made-grid-gpu-shared")
}

impl GridShared {
    /// Install the shared state for the render state `state` into `ctx`,
    /// replacing any earlier one.
    pub fn install(ctx: &egui::Context, state: &RenderState) {
        let max_dimension = state.device.limits().max_texture_dimension_2d;
        let shared = Self {
            target_format: state.target_format,
            atlas: Arc::new(Mutex::new(GlyphAtlas::new(max_dimension))),
            evictions: PaneEvictions::new(),
        };
        ctx.data_mut(|data| data.insert_temp(shared_id(), shared));
    }

    /// The installed state, if the app has a wgpu render state.
    pub fn get(ctx: &egui::Context) -> Option<Self> {
        ctx.data(|data| data.get_temp::<Self>(shared_id()))
    }

    /// Finish the atlas frame of this pass: copy the texels of every glyph the
    /// panes laid out into their slots. Call it once per pass, after every pane
    /// has built its records. Does nothing without installed state.
    pub fn end_frame(ctx: &egui::Context) {
        if let Some(shared) = Self::get(ctx) {
            shared
                .atlas
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .end_frame(ctx);
        }
    }
}
