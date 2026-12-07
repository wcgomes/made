//! The GPU side of the grid renderer: pipelines, the atlas texture, one
//! instance ring per pane, and the `egui_wgpu` callback that keeps them current
//! and draws.
//!
//! # State lives in `CallbackResources`
//!
//! The callback is rebuilt every frame, so everything that outlives a frame is
//! in one [`GridGpu`] in egui-wgpu's `CallbackResources`: the pipelines, the
//! shared atlas texture, the slot table, and for each pane its instance ring,
//! row map and edge table. When `prepare` finds none (first frame, or a lost
//! device made egui-wgpu build a new renderer) it builds one from the target
//! format the callback carries and uploads everything, because every pane then
//! holds nothing.
//!
//! # Generations, not dirty flags
//!
//! egui-wgpu prepares only the callbacks that reach the final paint jobs, so a
//! minimized window, a culled pane or a skipped pass never runs `prepare`, and
//! the CPU never learns what the GPU has seen. So `prepare` does not consume
//! anything: the GPU keeps what it holds (the content id of each instance
//! slot, the number of atlas slots it has, the edge table's geometry) and
//! each `prepare` writes whatever the callback's state differs in. Rows that
//! changed in a frame that was skipped are uploaded by the next one that
//! draws.
//!
//! # Rows
//!
//! A pane's instance buffer is a ring of one slot per viewport row, each with
//! room for a record per column. [`plan_row_slots`] decides which slot each
//! viewport row draws; the row map the shader reads is that assignment turned
//! around (per ring slot: the viewport row it shows and how many of its records
//! are live), because an instance is a position in the ring and the shader
//! needs its row. A scroll rewrites the row map and the one new row.
//!
//! # No storage buffers
//!
//! The GL backend wgpu falls back to on Linux has no vertex-stage storage
//! buffers (`max_storage_buffers_per_shader_stage` is 0 in its downlevel
//! limits), so the pipeline binds none:
//!
//! * the cell records are the instance buffer itself, an instance-rate vertex
//!   buffer (`Uint32x4`, one 16-byte record per instance), drawn in one draw
//!   per pass over the whole ring;
//! * the row map, the edge table and the slot table are data textures
//!   (`Rgba32Uint`, [`DATA_WIDTH`] texels per row, read with `textureLoad`), not
//!   uniform arrays, because their sizes are unbounded (a pane has as many
//!   rows and columns as the window fits, the atlas as many slots as glyphs
//!   it has seen) while a uniform binding is capped at 16 KiB on that backend;
//! * the parameters stay a single small uniform of fixed size.
//!
//! The tests create their device with those downlevel limits, so wgpu's
//! validation rejects a pipeline that needs more.

use std::{
    collections::HashMap,
    mem::size_of,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
};

use bytemuck::{Pod, Zeroable};
use eframe::{
    egui::{self, PaintCallbackInfo},
    egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor},
    wgpu,
};

use super::{
    atlas::{AtlasRect, GlyphAtlas, SlotInfo},
    geometry::{cursor_rects, CursorPaint, GridGeometry, CURSOR_RECTS},
    records::{CellRecord, RecordStore, NO_SLOT},
    slots::{plan_row_slots, NO_ID},
};

/// Texels per row of a data texture: entry `i` is at `(i % DATA_WIDTH,
/// i / DATA_WIDTH)`. Mirrored by the shader. Within the 2048-texel texture
/// limit of the downlevel profile, so a table holds up to two million texels.
const DATA_WIDTH: usize = 1024;

/// Identifies a pane's GPU state. Panes allocate one when they are created.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PaneId(u64);

impl PaneId {
    /// A new id, different from every other the process has issued.
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Panes that closed, whose GPU state the next `prepare` frees. Shared by the
/// app and every callback, so it survives the [`GridGpu`] being rebuilt.
#[derive(Clone, Debug, Default)]
pub struct PaneEvictions(Arc<Mutex<Vec<PaneId>>>);

impl PaneEvictions {
    /// A list nobody has pushed to.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark `pane` closed.
    pub fn push(&self, pane: PaneId) {
        lock(&self.0).push(pane);
    }

    fn take(&self) -> Vec<PaneId> {
        std::mem::take(&mut *lock(&self.0))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the GPU side has been asked to upload, for the headless tests and
/// diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuCounters {
    /// Rows whose records were written to an instance buffer.
    pub rows_uploaded: u64,
    /// Writes to instance buffers: rows in neighbouring slots share one.
    pub buffer_writes: u64,
    /// Texels written to the atlas texture.
    pub atlas_texels_uploaded: u64,
    /// Row maps written.
    pub row_map_uploads: u64,
    /// Edge tables written.
    pub edge_uploads: u64,
    /// Times the atlas texture was replaced by a larger one.
    pub atlas_growths: u64,
    /// Callbacks that drew nothing because their records were built for an
    /// atlas epoch that is over.
    pub stale_callbacks: u64,
}

/// The paint callback of one pane for one frame.
///
/// The fields are everything the GPU needs to catch up with the CPU: nothing
/// per cell is copied into the callback, only `Arc`s of the pane's record store
/// and the shared atlas.
pub struct GridCallback {
    /// The pane.
    pub pane: PaneId,
    /// The framebuffer format the pipelines are built for.
    pub target_format: wgpu::TextureFormat,
    /// Where closed panes are reported.
    pub evictions: PaneEvictions,
    /// The atlas the records' slots point into, with its texels complete
    /// (`end_frame` has run).
    pub atlas: Arc<Mutex<GlyphAtlas>>,
    /// The records of the pane's rows, their content ids and the atlas slot
    /// count they need.
    pub store: Arc<RecordStore>,
    /// Where the cells are.
    pub geometry: GridGeometry,
    /// The cursor to draw, if any.
    pub cursor: Option<CursorPaint>,
}

impl CallbackTrait for GridCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if resources
            .get::<GridGpu>()
            .is_none_or(|gpu| gpu.target_format != self.target_format)
        {
            resources.insert(GridGpu::new(
                device,
                self.target_format,
                self.evictions.clone(),
            ));
        }
        if let Some(gpu) = resources.get_mut::<GridGpu>() {
            gpu.prepare_pane(device, queue, screen, self);
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        if let Some(gpu) = resources.get::<GridGpu>() {
            gpu.paint_pane(self.pane, &info, pass);
        }
    }
}

/// Everything the GPU keeps between frames. See the module documentation.
pub struct GridGpu {
    target_format: wgpu::TextureFormat,
    evictions: PaneEvictions,
    pipelines: Pipelines,
    pane_layout: wgpu::BindGroupLayout,
    atlas: AtlasGpu,
    slot_table: SlotTable,
    panes: HashMap<PaneId, PaneGpu>,
    counters: GpuCounters,
    /// The records of a run of slots being written, reused.
    scratch: Vec<CellRecord>,
}

struct Pipelines {
    background: wgpu::RenderPipeline,
    glyph: wgpu::RenderPipeline,
    decoration: wgpu::RenderPipeline,
    cursor: wgpu::RenderPipeline,
}

/// The shared atlas texture and what of the CPU atlas it holds.
struct AtlasGpu {
    layout: wgpu::BindGroupLayout,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    dimension: u32,
    /// The CPU atlas epoch the texture's slots belong to.
    epoch: u64,
    /// Slots below this index are uploaded: metadata and texels.
    slot_count: u32,
}

/// Per-slot placement the shader reads, parallel to the atlas's slots: two
/// texels of a data texture per slot.
struct SlotTable {
    texture: wgpu::Texture,
    capacity: u32,
    /// Changes when the texture is replaced, which invalidates pane bind groups.
    version: u64,
}

/// One pane's state.
struct PaneGpu {
    rows: usize,
    cols: usize,
    /// The instance-rate vertex buffer: the ring of record slots.
    instances: wgpu::Buffer,
    /// Data texture, one entry per ring slot.
    row_map: wgpu::Texture,
    /// Data texture, one edge per entry.
    edges: wgpu::Texture,
    params: wgpu::Buffer,
    /// What each ring slot holds, as a content id ([`NO_ID`]: nothing usable).
    held: Vec<u64>,
    /// The row map as last written, `(slot, record count)` per row.
    mapped: Vec<[u32; 2]>,
    /// The geometry the edge table was computed for.
    geometry: Option<GridGeometry>,
    /// The atlas epoch the held records' slots belong to.
    epoch: u64,
    bind_group: wgpu::BindGroup,
    slot_table_version: u64,
    /// The last `prepare` left it drawable.
    drawable: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    screen: [f32; 2],
    cols: u32,
    rows: u32,
    decoration: [[f32; 4]; 6],
    cursor_rects: [[f32; 4]; CURSOR_RECTS],
    cursor_colors: [[f32; 4]; CURSOR_RECTS],
}

/// Two texels of the slot table: the rect, then offset x, offset y, gap.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SlotGpu {
    rect: [u32; 4],
    offset: [i32; 2],
    gap: u32,
    padding: u32,
}

impl SlotGpu {
    fn new(info: &SlotInfo) -> Self {
        Self {
            rect: [info.rect.x, info.rect.y, info.rect.w, info.rect.h],
            offset: info.offset,
            gap: info.gap.map_or(NO_SLOT, |gap| gap.index()),
            padding: 0,
        }
    }
}

/// Slots the slot table starts with.
const START_SLOTS: u32 = 1024;

impl GridGpu {
    /// The pipelines, the atlas texture and the slot table, with no panes.
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        evictions: PaneEvictions,
    ) -> Self {
        let data = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Uint,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let pane_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("grid_gpu_pane_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Params>() as u64),
                    },
                    count: None,
                },
                data(1),
                data(2),
                data(3),
            ],
        });
        let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("grid_gpu_atlas_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipelines = Pipelines::new(device, target_format, &pane_layout, &atlas_layout);
        let dimension = 1;
        let (texture, bind_group) = atlas_texture(device, &atlas_layout, dimension);
        Self {
            target_format,
            evictions,
            pipelines,
            pane_layout,
            atlas: AtlasGpu {
                layout: atlas_layout,
                texture,
                bind_group,
                dimension,
                epoch: 0,
                slot_count: 0,
            },
            slot_table: SlotTable {
                texture: data_texture(device, "grid_gpu_slots", 2 * START_SLOTS as usize),
                capacity: START_SLOTS,
                version: 0,
            },
            panes: HashMap::new(),
            counters: GpuCounters::default(),
            scratch: Vec::new(),
        }
    }

    /// What has been uploaded so far.
    pub fn counters(&self) -> GpuCounters {
        self.counters
    }

    /// Panes that hold GPU state.
    pub fn pane_count(&self) -> usize {
        self.panes.len()
    }

    /// Whether `pane` holds GPU state.
    pub fn has_pane(&self, pane: PaneId) -> bool {
        self.panes.contains_key(&pane)
    }

    fn prepare_pane(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        callback: &GridCallback,
    ) {
        for pane in self.evictions.take() {
            self.panes.remove(&pane);
        }
        let store = &*callback.store;
        let geometry = callback.geometry;
        let (rows, cols) = (geometry.rows, geometry.cols);
        let atlas = lock(&callback.atlas);
        let stale = atlas.epoch() != store.epoch();
        let malformed = store.rows().len() != rows || rows == 0 || cols == 0;
        if stale || malformed {
            self.counters.stale_callbacks += u64::from(stale);
            if let Some(pane) = self.panes.get_mut(&callback.pane) {
                pane.drawable = false;
            }
            return;
        }

        self.sync_atlas(device, queue, &atlas, store.slot_count());
        drop(atlas);

        let pane = self.panes.entry(callback.pane).or_insert_with(|| {
            PaneGpu::new(device, &self.pane_layout, &self.slot_table, rows, cols)
        });
        if pane.rows != rows || pane.cols != cols {
            *pane = PaneGpu::new(device, &self.pane_layout, &self.slot_table, rows, cols);
        }
        if pane.slot_table_version != self.slot_table.version {
            pane.bind_group = pane.make_bind_group(device, &self.pane_layout, &self.slot_table);
            pane.slot_table_version = self.slot_table.version;
        }
        if pane.epoch != self.atlas.epoch {
            // The held records point into slots of an epoch that is over.
            pane.held.fill(NO_ID);
            pane.epoch = self.atlas.epoch;
        }

        if pane.geometry != Some(geometry) {
            let edges: Vec<[u32; 4]> = geometry
                .edge_table()
                .iter()
                .map(|&edge| [edge as u32, 0, 0, 0])
                .collect();
            write_data(queue, &pane.edges, 0, bytemuck::cast_slice(&edges));
            pane.geometry = Some(geometry);
            self.counters.edge_uploads += 1;
        }

        let plan = plan_row_slots(&mut pane.held, store.row_ids());
        self.counters.rows_uploaded += plan.uploads.len() as u64;
        // Rows in neighbouring slots go in one write, one staging allocation
        // for the run. A slot holds `cols` records and a row fills the start of
        // it; the row map's count says how many the shader reads.
        let mut uploads = plan.uploads.clone();
        uploads.sort_unstable_by_key(|&(_, slot)| slot);
        let mut index = 0;
        while index < uploads.len() {
            let first = uploads[index].1;
            let mut end = index + 1;
            while end < uploads.len() && uploads[end].1 == first + (end - index) as u32 {
                end += 1;
            }
            let run = &uploads[index..end];
            index = end;
            if run
                .iter()
                .all(|&(row, _)| store.rows()[row].len().min(cols) == 0)
            {
                continue;
            }
            self.scratch.clear();
            self.scratch.resize(run.len() * cols, CellRecord::zeroed());
            for (position, &(row, _)) in run.iter().enumerate() {
                let records = store.rows()[row].as_ref();
                let records = &records[..records.len().min(cols)];
                self.scratch[position * cols..][..records.len()].copy_from_slice(records);
            }
            let offset = u64::from(first) * (cols * size_of::<CellRecord>()) as u64;
            queue.write_buffer(&pane.instances, offset, bytemuck::cast_slice(&self.scratch));
            self.counters.buffer_writes += 1;
        }
        let mapped: Vec<[u32; 2]> = plan
            .map
            .iter()
            .zip(store.rows())
            .map(|(&slot, records)| [slot, records.len().min(cols) as u32])
            .collect();
        if mapped != pane.mapped {
            // Turned around, per ring slot. The plan gives every row a slot of
            // its own, so every slot is written.
            let mut by_slot = vec![[0_u32; 4]; rows];
            for (row, &[slot, count]) in mapped.iter().enumerate() {
                by_slot[slot as usize] = [row as u32, count, 0, 0];
            }
            write_data(queue, &pane.row_map, 0, bytemuck::cast_slice(&by_slot));
            pane.mapped = mapped;
            self.counters.row_map_uploads += 1;
        }

        let rects = cursor_rects(&geometry, callback.cursor);
        let params = Params {
            screen: [
                screen.size_in_pixels[0] as f32,
                screen.size_in_pixels[1] as f32,
            ],
            cols: cols as u32,
            rows: rows as u32,
            decoration: geometry.decoration_lines(),
            cursor_rects: rects.map(|rect| rect.rect),
            cursor_colors: rects.map(|rect| rect.color),
        };
        queue.write_buffer(&pane.params, 0, bytemuck::bytes_of(&params));
        pane.drawable = true;
    }

    /// Bring the atlas texture and the slot table up to `slot_count` slots of
    /// the CPU atlas.
    fn sync_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas: &GlyphAtlas,
        slot_count: u32,
    ) {
        let slot_count = slot_count.min(atlas.slot_count());
        let new_epoch = self.atlas.epoch != atlas.epoch();
        if new_epoch {
            // Slot numbers start again: nothing of the old epoch is usable.
            self.atlas.epoch = atlas.epoch();
            self.atlas.slot_count = 0;
        }
        if self.atlas.dimension != atlas.dimension() {
            let (texture, bind_group) =
                atlas_texture(device, &self.atlas.layout, atlas.dimension());
            if self.atlas.slot_count > 0 && self.atlas.dimension > 1 {
                // Growth keeps every slot where it is: copy what the old
                // texture holds into the corner of the new one. A separate
                // submission, so it runs before the texel writes below, which
                // the queue orders after it.
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("grid_gpu_atlas_growth"),
                });
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.atlas.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: self.atlas.dimension,
                        height: self.atlas.dimension,
                        depth_or_array_layers: 1,
                    },
                );
                queue.submit([encoder.finish()]);
            } else {
                self.atlas.slot_count = 0;
            }
            self.atlas.texture = texture;
            self.atlas.bind_group = bind_group;
            if self.atlas.dimension > 1 {
                self.counters.atlas_growths += 1;
            }
            self.atlas.dimension = atlas.dimension();
        }

        let first = self.atlas.slot_count.min(slot_count);
        if slot_count > self.slot_table.capacity {
            let capacity = slot_count.next_power_of_two();
            self.slot_table = SlotTable {
                texture: data_texture(device, "grid_gpu_slots", 2 * capacity as usize),
                capacity,
                version: self.slot_table.version + 1,
            };
            // The new texture is empty: every slot's metadata goes in again.
            self.write_slot_metadata(queue, atlas, 0, slot_count);
        } else {
            self.write_slot_metadata(queue, atlas, first, slot_count);
        }
        for slot in &atlas.slots()[first as usize..slot_count as usize] {
            if slot.is_empty() {
                continue;
            }
            self.write_texels(queue, atlas, slot.rect);
        }
        self.atlas.slot_count = self.atlas.slot_count.max(slot_count);
    }

    fn write_slot_metadata(&self, queue: &wgpu::Queue, atlas: &GlyphAtlas, from: u32, to: u32) {
        if from >= to {
            return;
        }
        let table: Vec<SlotGpu> = atlas.slots()[from as usize..to as usize]
            .iter()
            .map(SlotGpu::new)
            .collect();
        write_data(
            queue,
            &self.slot_table.texture,
            2 * from as usize,
            bytemuck::cast_slice(&table),
        );
    }

    fn write_texels(&mut self, queue: &wgpu::Queue, atlas: &GlyphAtlas, rect: AtlasRect) {
        let pixels = atlas.region_pixels(rect);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x,
                    y: rect.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * rect.w),
                rows_per_image: Some(rect.h),
            },
            wgpu::Extent3d {
                width: rect.w,
                height: rect.h,
                depth_or_array_layers: 1,
            },
        );
        self.counters.atlas_texels_uploaded += u64::from(rect.w) * u64::from(rect.h);
    }

    fn paint_pane(
        &self,
        id: PaneId,
        info: &PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
    ) {
        let Some(pane) = self.panes.get(&id).filter(|pane| pane.drawable) else {
            return;
        };
        // Scissor to the grid rect, within the clip the pane is drawn under.
        let grid = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        let left = grid.left_px.max(clip.left_px);
        let top = grid.top_px.max(clip.top_px);
        let right = (grid.left_px + grid.width_px).min(clip.left_px + clip.width_px);
        let bottom = (grid.top_px + grid.height_px).min(clip.top_px + clip.height_px);
        if right <= left || bottom <= top {
            return;
        }
        // Positions are device pixels from the screen's corner, so the
        // viewport is the whole screen rather than the pane's rect (which is
        // clamped to the screen).
        pass.set_viewport(
            0.0,
            0.0,
            info.screen_size_px[0] as f32,
            info.screen_size_px[1] as f32,
            0.0,
            1.0,
        );
        pass.set_scissor_rect(
            left as u32,
            top as u32,
            (right - left) as u32,
            (bottom - top) as u32,
        );
        pass.set_bind_group(0, &pane.bind_group, &[]);
        pass.set_bind_group(1, &self.atlas.bind_group, &[]);
        pass.set_vertex_buffer(0, pane.instances.slice(..));
        let instances = (pane.rows * pane.cols) as u32;
        pass.set_pipeline(&self.pipelines.background);
        pass.draw(0..6, 0..instances);
        pass.set_pipeline(&self.pipelines.glyph);
        pass.draw(0..12, 0..instances);
        pass.set_pipeline(&self.pipelines.decoration);
        pass.draw(0..36, 0..instances);
        pass.set_pipeline(&self.pipelines.cursor);
        pass.draw(0..(6 * CURSOR_RECTS) as u32, 0..1);
    }
}

impl PaneGpu {
    fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        slot_table: &SlotTable,
        rows: usize,
        cols: usize,
    ) -> Self {
        let buffer = |label, size: usize, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let instances = buffer(
            "grid_gpu_instances",
            rows * cols * size_of::<CellRecord>(),
            wgpu::BufferUsages::VERTEX,
        );
        let row_map = data_texture(device, "grid_gpu_row_map", rows);
        let edges = data_texture(device, "grid_gpu_edges", cols + rows + 2);
        let params = buffer(
            "grid_gpu_params",
            size_of::<Params>(),
            wgpu::BufferUsages::UNIFORM,
        );
        Self {
            rows,
            cols,
            bind_group: bind_group(device, layout, &params, &row_map, &edges, slot_table),
            instances,
            row_map,
            edges,
            params,
            held: vec![NO_ID; rows],
            mapped: Vec::new(),
            geometry: None,
            epoch: 0,
            slot_table_version: slot_table.version,
            drawable: false,
        }
    }

    fn make_bind_group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        slot_table: &SlotTable,
    ) -> wgpu::BindGroup {
        bind_group(
            device,
            layout,
            &self.params,
            &self.row_map,
            &self.edges,
            slot_table,
        )
    }
}

fn bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    params: &wgpu::Buffer,
    row_map: &wgpu::Texture,
    edges: &wgpu::Texture,
    slot_table: &SlotTable,
) -> wgpu::BindGroup {
    let view =
        |texture: &wgpu::Texture| texture.create_view(&wgpu::TextureViewDescriptor::default());
    let (row_map, edges, slots) = (view(row_map), view(edges), view(&slot_table.texture));
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("grid_gpu_pane"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: params.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&row_map),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&edges),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&slots),
            },
        ],
    })
}

/// A data texture with room for `entries` texels of four words, in rows of
/// [`DATA_WIDTH`].
fn data_texture(device: &wgpu::Device, label: &str, entries: usize) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: DATA_WIDTH as u32,
            height: entries.div_ceil(DATA_WIDTH).max(1) as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// Write `bytes`, whole texels of four words, into `texture` from texel
/// `first` on, a texture row at a time.
fn write_data(queue: &wgpu::Queue, texture: &wgpu::Texture, first: usize, bytes: &[u8]) {
    const TEXEL: usize = 16;
    let mut at = first;
    let mut rest = bytes;
    while !rest.is_empty() {
        let x = at % DATA_WIDTH;
        let (head, tail) = rest.split_at(rest.len().min((DATA_WIDTH - x) * TEXEL));
        let texels = head.len() / TEXEL;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: x as u32,
                    y: (at / DATA_WIDTH) as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            head,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(head.len() as u32),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: texels as u32,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        at += texels;
        rest = tail;
    }
}

fn atlas_texture(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    dimension: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("grid_gpu_atlas"),
        size: wgpu::Extent3d {
            width: dimension,
            height: dimension,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("grid_gpu_atlas"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(
                &texture.create_view(&wgpu::TextureViewDescriptor::default()),
            ),
        }],
    });
    (texture, bind_group)
}

impl Pipelines {
    fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        pane_layout: &wgpu::BindGroupLayout,
        atlas_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let module = device.create_shader_module(wgpu::include_wgsl!("grid_gpu.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid_gpu_pipeline_layout"),
            bind_group_layouts: &[Some(pane_layout), Some(atlas_layout)],
            immediate_size: 0,
        });
        // egui-wgpu's rule: an sRGB framebuffer wants linear output.
        let linear = if target_format.is_srgb() { 1.0 } else { 0.0 };
        let attributes = wgpu::vertex_attr_array![0 => Uint32x4];
        let records = wgpu::VertexBufferLayout {
            array_stride: size_of::<CellRecord>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &attributes,
        };
        let pipeline = |label: &str, vertex: &str, buffers: &[Option<wgpu::VertexBufferLayout>]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vertex),
                    buffers,
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        // Premultiplied alpha, as egui blends.
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                                dst_factor: wgpu::BlendFactor::One,
                                operation: wgpu::BlendOperation::Add,
                            },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[("linear_framebuffer", linear)],
                        ..Default::default()
                    },
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let from_records = &[Some(records)];
        Self {
            background: pipeline("grid_gpu_background", "vs_background", from_records),
            glyph: pipeline("grid_gpu_glyph", "vs_glyph", from_records),
            decoration: pipeline("grid_gpu_decoration", "vs_decoration", from_records),
            // The cursor reads only the uniform.
            cursor: pipeline("grid_gpu_cursor", "vs_cursor", &[]),
        }
    }
}

/// The paint callback shape for `rect`, the grid's rect.
pub fn paint_callback(rect: egui::Rect, callback: GridCallback) -> egui::PaintCallback {
    egui_wgpu::Callback::new_paint_callback(rect, callback)
}
