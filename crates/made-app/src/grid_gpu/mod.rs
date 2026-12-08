//! GPU-side terminal grid renderer.
//!
//! The grid is drawn from per-cell records held on the GPU instead of laying
//! out and tessellating text every frame (`specs/changes/instanced-terminal-renderer`).
//! `atlas` is the CPU glyph atlas the records point into (and explains why
//! glyph pixels come from egui and why cell graphics are rasterized here);
//! `records` builds a pane's per-cell records from its row runs; `slots` and
//! `geometry` are the pure parts of the GPU side (which instance slot a row
//! draws from, where cell edges fall); `gpu` holds the pipelines, uploads and
//! the `egui_wgpu` callback, and `grid_gpu.wgsl` the shader; `shared` is what
//! the app installs for all panes (the atlas, the eviction list).

mod atlas;
mod geometry;
mod gpu;
mod records;
mod shared;
mod slots;

pub use atlas::{
    AtlasCounters, AtlasKey, AtlasRect, FrameReport, GlyphAtlas, GlyphKey, GraphicKey, SlotId,
    SlotInfo, SlotKind,
};
pub use geometry::{cursor_rects, CursorPaint, CursorRect, GridGeometry, CURSOR_RECTS};
pub use gpu::{paint_callback, GpuCounters, GridCallback, GridGpu, PaneEvictions, PaneId};
pub use records::{
    build_row_records, BuiltRow, CellRecord, RecordParams, RecordStore, BACKGROUND_DRAWN,
    COLOR_GLYPH, NO_SLOT, STRIKETHROUGH, UNDERLINE, WIDE_LEAD,
};
pub use shared::GridShared;
pub use slots::{plan_row_slots, SlotPlan, NO_ID};
