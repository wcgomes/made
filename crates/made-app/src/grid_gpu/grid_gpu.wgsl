// The terminal grid, drawn from per-cell records.
//
// One instance per (viewport row, column) pair: the row map says which slot of
// the pane's instance ring holds the row's records, and an instance past the
// row's record count is discarded in the vertex stage. All positions are
// whole device pixels from the edge table the CPU computed, so nothing here
// rounds. Glyph and graphic texels are read one per pixel with `textureLoad`,
// never filtered.
//
// Passes (three draws, in this order, from one render pass):
//   1. `vs_background`  opaque cell backgrounds where flagged
//   2. `vs_glyph`       glyphs and graphics from the atlas, then a double
//                       line's gap in the cell's background color
//   3. `vs_decoration`  underline and strikethrough, then `vs_cursor`
//
// The fragment stage follows egui-wgpu's rule for the framebuffer encoding:
// premultiplied sRGB-encoded colors are written as they are for a gamma
// framebuffer and converted to linear for an sRGB one (`egui.wgsl`).

const FLAG_UNDERLINE: u32 = 1u;
const FLAG_STRIKETHROUGH: u32 = 2u;
const FLAG_WIDE_LEAD: u32 = 4u;
const FLAG_COLOR_GLYPH: u32 = 8u;
const FLAG_BACKGROUND: u32 = 16u;

const NO_SLOT: u32 = 0xffffffffu;

// Set when the pipeline is created, from the target format.
override linear_framebuffer: bool = false;

struct Params {
    screen: vec2<f32>,
    cols: u32,
    rows: u32,
    // Underline then strikethrough, three pieces each: top and bottom in
    // device pixels below the row's top edge, and coverage.
    decoration: array<vec4<f32>, 6>,
    cursor_rects: array<vec4<f32>, 5>,
    cursor_colors: array<vec4<f32>, 5>,
}

struct Slot {
    // Texel rectangle in the atlas: x, y, width, height.
    rect: vec4<u32>,
    // Device pixels from the cell origin to the quad's top-left.
    offset: vec2<i32>,
    // Slot of the double line's gap, or NO_SLOT.
    gap: u32,
    padding: u32,
}

@group(0) @binding(0) var<uniform> params: Params;
// Four words per record: column | flags << 16, slot, fg, bg.
@group(0) @binding(1) var<storage, read> records: array<vec4<u32>>;
// Per viewport row: the slot of the instance ring it draws and its record count.
@group(0) @binding(2) var<storage, read> row_map: array<vec2<u32>>;
// `cols + 1` column edges, then `rows + 1` row edges.
@group(0) @binding(3) var<storage, read> edges: array<i32>;
@group(0) @binding(4) var<storage, read> slots: array<Slot>;

@group(1) @binding(0) var atlas: texture_2d<f32>;

struct Out {
    @builtin(position) position: vec4<f32>,
    // Premultiplied, sRGB-encoded.
    @location(0) color: vec4<f32>,
    // The quad's top-left in device pixels and the atlas texel drawn there.
    @location(1) @interpolate(flat) origin: vec4<i32>,
    @location(2) @interpolate(flat) textured: u32,
}

fn discarded() -> Out {
    var out: Out;
    out.position = vec4<f32>(2.0, 2.0, 0.0, 1.0);
    out.color = vec4<f32>(0.0);
    out.origin = vec4<i32>(0);
    out.textured = 0u;
    return out;
}

fn unpack_color(color: u32) -> vec4<f32> {
    return vec4<f32>(
        f32(color & 255u),
        f32((color >> 8u) & 255u),
        f32((color >> 16u) & 255u),
        f32((color >> 24u) & 255u),
    ) / 255.0;
}

// The corner of a quad's two triangles for `index` in 0..6, as 0 or 1 per axis.
fn corner(index: u32) -> vec2<f32> {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
    );
    return corners[index];
}

fn quad(rect: vec4<f32>, vertex: u32, color: vec4<f32>, texel: vec2<i32>, textured: u32) -> Out {
    let at = mix(rect.xy, rect.zw, corner(vertex));
    var out: Out;
    out.position = vec4<f32>(
        2.0 * at.x / params.screen.x - 1.0,
        1.0 - 2.0 * at.y / params.screen.y,
        0.0,
        1.0,
    );
    out.color = color;
    out.origin = vec4<i32>(vec2<i32>(rect.xy), texel);
    out.textured = textured;
    return out;
}

// The record an instance draws, or false for the unused tail of a row's slot.
struct Cell {
    valid: bool,
    row: u32,
    column: u32,
    flags: u32,
    slot: u32,
    fg: vec4<f32>,
    bg: vec4<f32>,
}

fn read_cell(instance: u32) -> Cell {
    var result: Cell;
    result.valid = false;
    let row = instance / params.cols;
    let index = instance % params.cols;
    let entry = row_map[row];
    if index >= entry.y {
        return result;
    }
    let record = records[entry.x * params.cols + index];
    result.valid = true;
    result.row = row;
    result.column = record.x & 0xffffu;
    result.flags = record.x >> 16u;
    result.slot = record.y;
    result.fg = unpack_color(record.z);
    result.bg = unpack_color(record.w);
    return result;
}

fn cell_left(cell: Cell) -> f32 {
    return f32(edges[cell.column]);
}

fn cell_right(cell: Cell) -> f32 {
    var cols = 1u;
    if (cell.flags & FLAG_WIDE_LEAD) != 0u {
        cols = 2u;
    }
    return f32(edges[min(cell.column + cols, params.cols)]);
}

fn cell_top(cell: Cell) -> f32 {
    return f32(edges[params.cols + 1u + cell.row]);
}

fn cell_bottom(cell: Cell) -> f32 {
    return f32(edges[params.cols + 2u + cell.row]);
}

@vertex
fn vs_background(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> Out {
    let c = read_cell(instance);
    if !c.valid || (c.flags & FLAG_BACKGROUND) == 0u {
        return discarded();
    }
    let rect = vec4<f32>(cell_left(c), cell_top(c), cell_right(c), cell_bottom(c));
    return quad(rect, vertex, c.bg, vec2<i32>(0), 0u);
}

// Six vertices for the glyph or graphic, six for the double line's gap.
@vertex
fn vs_glyph(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> Out {
    let c = read_cell(instance);
    if !c.valid || c.slot == NO_SLOT {
        return discarded();
    }
    var slot = slots[c.slot];
    var color = vec4<f32>(c.fg.rgb, 1.0);
    if (c.flags & FLAG_COLOR_GLYPH) != 0u {
        color = vec4<f32>(1.0);
    }
    if vertex >= 6u {
        // The gap is coverage in the background color, over the ink.
        if slot.gap == NO_SLOT {
            return discarded();
        }
        slot = slots[slot.gap];
        color = vec4<f32>(c.bg.rgb, 1.0);
    }
    if slot.rect.z == 0u || slot.rect.w == 0u {
        return discarded();
    }
    let left = cell_left(c) + f32(slot.offset.x);
    let top = cell_top(c) + f32(slot.offset.y);
    let rect = vec4<f32>(left, top, left + f32(slot.rect.z), top + f32(slot.rect.w));
    return quad(rect, vertex % 6u, color, vec2<i32>(slot.rect.xy), 1u);
}

// Six pieces of six vertices: the underline's three, then the strikethrough's.
// A piece is a run of pixel rows drawn with the line's coverage as alpha.
@vertex
fn vs_decoration(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> Out {
    let c = read_cell(instance);
    let piece = vertex / 6u;
    let line = params.decoration[piece];
    var flag = FLAG_UNDERLINE;
    if piece >= 3u {
        flag = FLAG_STRIKETHROUGH;
    }
    if !c.valid || line.z <= 0.0 || (c.flags & flag) == 0u {
        return discarded();
    }
    let top = cell_top(c);
    let rect = vec4<f32>(cell_left(c), top + line.x, cell_right(c), top + line.y);
    return quad(rect, vertex % 6u, vec4<f32>(c.fg.rgb, 1.0) * line.z, vec2<i32>(0), 0u);
}

// Five rectangles, six vertices each; an unused one has no color.
@vertex
fn vs_cursor(@builtin(vertex_index) vertex: u32) -> Out {
    let index = vertex / 6u;
    let color = params.cursor_colors[index];
    if color.a == 0.0 {
        return discarded();
    }
    return quad(params.cursor_rects[index], vertex % 6u, color, vec2<i32>(0), 0u);
}

// 0-1 linear from 0-1 sRGB gamma, as in egui.wgsl.
fn linear_from_gamma_rgb(srgb: vec3<f32>) -> vec3<f32> {
    let cutoff = srgb < vec3<f32>(0.04045);
    let lower = srgb / vec3<f32>(12.92);
    let higher = pow((srgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(higher, lower, cutoff);
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    var color = in.color;
    if in.textured != 0u {
        // One texel per device pixel: the pixel's offset into its quad.
        let texel = in.origin.zw + vec2<i32>(in.position.xy) - in.origin.xy;
        color = color * textureLoad(atlas, texel, 0);
    }
    if linear_framebuffer {
        return vec4<f32>(linear_from_gamma_rgb(color.rgb), color.a);
    }
    return color;
}
