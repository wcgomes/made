//! GPU-side terminal grid renderer.
//!
//! The grid is drawn from per-cell records held on the GPU instead of laying
//! out and tessellating text every frame (`specs/changes/instanced-terminal-renderer`).
//! This module is built up in steps; it holds the CPU glyph atlas the records
//! point into. `atlas` explains why glyph pixels come from egui and why cell
//! graphics are rasterized here.

mod atlas;

pub use atlas::{
    AtlasCounters, AtlasKey, AtlasRect, FrameReport, GlyphAtlas, GlyphKey, GraphicKey, SlotId,
    SlotInfo, SlotKind,
};
