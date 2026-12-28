//! `ground-rails-*` and `ground-platforms` (item R9; doc 02 §8.6; doc 04 §6.9; `realistic-ground.ts`'s
//! `railGroundLayers`, `RG:865-924`, G:2663): on the realistic map, the railways the trains run on
//! (OpenRailwayMap's tracks on their ballast) as part of the ground, and close in on the flat map
//! the stations' platforms standing up beside them. The tiles are made on the worker pool by
//! `scene::ground_rails` (item T9); this layer fetches, uploads and draws them with the ground
//! shader.
//!
//! What today's app does, and so this layer:
//! - **When.** In the app (`OWN_RAILS = isTauri()`: always in the native app) on the realistic
//!   basemap while the scene shows the ground ([`super::Input`]), pushed right after the ground's
//!   tiles and before the relief (G:2663): [`crate::layers::ordered`] puts it after
//!   [`super::Ground`]. While it draws, the ground's own railways are left out but for trams' rails
//!   in the street (`scene::ground::OWN_RAILS`).
//! - **`ground-rails-flat` / `ground-rails-globe`**: the backend's rail tiles (the rail map's
//!   source, [`RAIL_SOURCE`]: `backend::rail::tile` through the app's fetcher; layer
//!   `railway_line_high`) by deck's own rule at tile zooms 7 to 12 ([`RAIL_TILESET`]: 512 px,
//!   `SPEED_TILE_ZOOMS`, over-zoomed past 12), one MVTLayer and cache per projection: the one the
//!   view is not in leaves deck's list, its tiles with it. deck's TileLayer defaults: 6 requests at
//!   a time, best-available refinement. Each tile's passes (`GroundTile.renderLayers`): the
//!   tracks' ballast (`-edges`), the tracks (`-lines`), and on the flat map its bridges: their
//!   structures (`layers::ground::bridges`: slab, edge beams and piers, lit), then
//!   `-bridge-edges` and `-bridge-lines` on their decks in metres, the trains' height function
//!   (`scene::bridges::rise`). Widths in
//!   metres, at least 0.6 px ([`RAILS_MIN_PIXELS`]), round joints and caps; `SURFACE_NO_CULL` (no
//!   depth written but by the structures); on the flat map clipped to the tile's square (MVTLayer's
//!   `ClipExtension`), with the stencil as the city ground does.
//! - **`ground-platforms`** (the flat map only): the same backend's `standard_railway_platforms`
//!   at tile zoom 15 alone ([`PLATFORM_TILES`]), by distance (`LodMVTLayer` with `PLATFORM_LOD`:
//!   zoom 15 within 4 km of the camera, [`platform_lod`]; no tile while the view is under the
//!   layer's `minZoom` 15; `keepCoarserUntilIn`). Each platform's polygon stands 0.6 m tall, its
//!   top and sides in `AREAS.platform` (paint 9), unlit by deck (`material: false`): the ground
//!   shader lights a side by its facing (`rg_wall`, here `vs_platform`'s level normal) and the
//!   top as any area. A platform mapped as a line lies flat as `PATHS.pedestrian` (5 m, no
//!   minimum width). Drawn in `solid`'s parameters (`NO_CULL`: depth written, so it hides what
//!   is behind it), clipped to the tile's square.
//!
//! **Paints.** `scene::ground_rails` hands the ground's paints as deck carries them (RGB a tint,
//! alpha 255 less the surface id); the decode step turns the ground's passes into the shader's
//! explicit attributes (`tess::ground::explicit`, `[r, g, b, id]`).
//!
//! How it is checked (the tests below): the tiles, zooms, widths and states are today's; a
//! fixture tile's tracks lie on their ballast in the ground's paints; and at Stockholm C from the
//! fixtures (the plan's station view) the tracks and their ballast are drawn where the CPU puts
//! OpenRailwayMap's lines, and the platforms stand where the CPU puts their outlines, lighter
//! than the tracks beside them; only the realistic map asks for the tiles, the platforms only on
//! the flat map from zoom 15.
//!
//! On the 3D terrain (item G3; deck's `TerrainExtension`): the bridges of the deepest tiles stand
//! (`layers::ground::bridges`), the trains on them; the tracks, their ballast, the far bridges
//! and the platforms' lines (PathLayers) are draped into the terrain's covers
//! ([`crate::layers::Drape::Part`]); the platforms' areas (an extruded layer: deck's offset mode)
//! stand on it in the map pass, each vertex raised by the ground under it ([`Standing`], as the
//! buildings), through `vs_platform`'s ground attribute.
//!
//! Deviations, invisible: as the city ground's (the stencil clips where the tile's square is
//! seen at the ground, so a platform's top 0.6 m up is cut where the square's edge is seen, not
//! where the top crosses it; both tiles hold the platform, so it shows once and whole). On the 3D
//! terrain the standing platforms are not clipped (the stencil's square lies at sea level; deck
//! clips by position): a platform over a tile's edge is in both tiles and drawn the same twice.

use bytemuck::{Pod, Zeroable};
use rustradar_core::geo::Basemap;
use rustradar_scene::ground_rails::{self as scene, GroundLines, PlatformsTile};
use rustradar_scene::tess::ground::explicit;
use rustradar_scene::track::{BoxVertex, Sleeper, TrackCell, TrackMesh, TrackVertex, sleeper_box};

pub use rustradar_scene::ground_rails::{PLATFORM_TILES, PLATFORMS_MIN_PIXELS, RAIL_TILES as RAIL_TILESET, RAILS_MIN_PIXELS, platform_lod};

use super::bridges::{self, BridgeStructures, StandingBridges, TileBridges};
use super::city::DECKS;
use super::{GroundShader, LineMesh, LineWidth, load_textures};
use crate::frame::FrameSlot;
use crate::jobs::Cancel;
use crate::layers::vector_map::{CLIP_MARK, CLIP_RESET, CLIPPED, MAX_REQUESTS};
use crate::layers::terrain::ground::{StandBudget, Standing};
use crate::layers::{ByteSize, DrawCx, Init, Layer, LodSelect, Pass, PrepareCx, Refinement, Source, TileIndex, TileSet, TileSetOptions};
use crate::pipelines::fill;
use crate::pipelines::path::Segment as PathSegment;
use crate::state::DrawState;

/// The tiles' source: the backend's rail tiles, the rail map's (`railTilesUrl()`).
pub const RAIL_SOURCE: &str = crate::layers::rail::RAIL_TILES;

/// The platforms' `solid` parameters inside the tile's square: unculled, depth written.
pub const SOLID: DrawState = DECKS;

/// The rails' lines: hairlines far out (`lineWidthMinPixels: 0.6`).
pub const RAILS_WIDTH: LineWidth = LineWidth::Hairline;
/// The platforms' lines: as wide as they are (no minimum).
pub const PLATFORMS_WIDTH: LineWidth = LineWidth::Exact;

// ------------------------------------------------------------------ decoding

/// A rail tile's passes, the ground's in explicit paints (for the cache's budget).
pub struct Rails(pub GroundLines);

impl ByteSize for Rails {
    fn byte_size(&self) -> usize {
        self.0.byte_size()
    }
}

/// One vertex of the platforms' mesh as `vs_platform` reads it: `(u, v, h)` in the tile's frame,
/// the paint as the ground shader's explicit attributes (tint and surface id), the normal east,
/// north, up (level on a side, up on the top). 28 bytes, `#[repr(C)]`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct PlatformVertex {
    pub position: [f32; 3],
    pub paint: [u8; 4],
    pub normal: [f32; 3],
}

/// [`PlatformVertex`]: position at location 0, paint (`Uint8x4`) at 1, normal at 2.
pub const PLATFORM_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<PlatformVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint8x4, 2 => Float32x3],
};

/// The ground under each platform vertex on the 3D terrain (item G3, [`Standing`]): metres at
/// location 3, 0 at sea level.
pub const PLATFORM_GROUND_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<f32>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![3 => Float32],
};

/// The 3D track's vertices (`scene::track::TrackVertex`, its paint made explicit): position at
/// location 0, normal at 2, paint at 1; its base is the [`Standing`] buffer ([`BASE_LAYOUT`]).
pub const TRACK_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<TrackVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 2 => Float32x3, 1 => Uint8x4],
};

/// What each of the track's vertices stands on, metres, at location 3.
pub const BASE_LAYOUT: wgpu::VertexBufferLayout<'static> = PLATFORM_GROUND_LAYOUT;

/// The sleeper box's vertices (`scene::track::BoxVertex`): corner at 0, normal at 2, paint at 1.
pub const BOX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<BoxVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 2 => Float32x3, 1 => Uint8x4],
};

/// The sleepers (`scene::track::Sleeper`), one an instance: middle at 4, way at 5.
pub const SLEEPER_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<Sleeper>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![4 => Float32x2, 5 => Float32x2],
};

/// What each sleeper stands on, metres, at location 3.
pub const SLEEPER_BASE_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<f32>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![3 => Float32],
};

/// The 3D track is drawn only while the camera is this close to some of it, metres (the shader
/// dissolves it away by then: `TRACK_GONE_M` in ground.wgsl).
pub const TRACK_DRAWN_M: f64 = 1050.0;

/// A platform tile, decoded: the standing platforms and the lines.
pub struct Platforms {
    pub vertices: Vec<PlatformVertex>,
    pub indices: Vec<u32>,
    pub lines: GroundLines,
}

impl ByteSize for Platforms {
    fn byte_size(&self) -> usize {
        size_of_val(self.vertices.as_slice()) + size_of_val(self.indices.as_slice()) + self.lines.byte_size()
    }
}

/// The ground's passes of `lines` in the shader's explicit paints.
pub fn explicit_lines(lines: GroundLines) -> GroundLines {
    let paint = |segments: Vec<PathSegment>| segments.into_iter().map(|s| PathSegment { color: explicit(s.color), ..s }).collect();
    let mut track = lines.track;
    for v in &mut track.vertices {
        v.paint = explicit(v.paint);
    }
    GroundLines {
        track,
        edges: paint(lines.edges),
        lines: paint(lines.lines),
        bridge_edges: paint(lines.bridge_edges),
        bridge_lines: paint(lines.bridge_lines),
        ..lines
    }
}

/// A platform tile in the shader's attributes.
pub fn explicit_platforms(tile: PlatformsTile) -> Platforms {
    let vertices = tile.vertices.iter().map(|v| PlatformVertex { position: v.position, paint: explicit(v.paint), normal: v.normal }).collect();
    Platforms { vertices, indices: tile.indices, lines: explicit_lines(tile.lines) }
}

/// The rails' decode step, on the worker pool: the tile the way of the flat map (`flat`, its
/// bridges raised) or the globe (`None` for a tile with nothing to draw).
pub fn decode_rails(tile: TileIndex, bytes: &[u8], flat: bool, cancel: &Cancel) -> Result<Option<Rails>, String> {
    match scene::rails_tile(tile, bytes, flat, &|| cancel.is_cancelled()) {
        Ok(lines) if lines.is_empty() => Ok(None),
        Ok(lines) => Ok(Some(Rails(explicit_lines(lines)))),
        Err(scene::Cancelled) => Err("cancelled".into()),
    }
}

/// The platforms' decode step, on the worker pool.
pub fn decode_platforms(tile: TileIndex, bytes: &[u8], cancel: &Cancel) -> Result<Option<Platforms>, String> {
    match scene::platforms_tile(tile, bytes, &|| cancel.is_cancelled()) {
        Ok(decoded) if decoded.is_empty() => Ok(None),
        Ok(decoded) => Ok(Some(explicit_platforms(decoded))),
        Err(scene::Cancelled) => Err("cancelled".into()),
    }
}

// ------------------------------------------------------------------ on the GPU

/// A tile's line passes on the GPU.
pub struct LineMeshes {
    pub edges: LineMesh,
    pub lines: LineMesh,
    pub bridge_edges: LineMesh,
    pub bridge_lines: LineMesh,
    pub structures: Option<TileBridges>,
    /// The bridges for the 3D terrain, where they stand on it.
    pub standing: Option<StandingBridges>,
    pub track: Option<TrackMeshes>,
}

/// A tile's track in 3D on the GPU: the bed and rails, the sleepers, what each stands on, the
/// cells to pick what is near, and the beds' shadow for the light it was cast from.
pub struct TrackMeshes {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    bases: Standing,
    sleepers: wgpu::Buffer,
    sleeper_bases: Standing,
    cells: Vec<TrackCell>,
    outlines: Vec<Vec<([[f32; 3]; 2], f32)>>,
    metres_per_unit: f64,
    shadow: Option<([f32; 3], fill::Mesh<fill::Vertex>)>,
    /// This frame's cells near the camera.
    near: Vec<usize>,
}

impl TrackMeshes {
    fn new(device: &wgpu::Device, t: &TrackMesh) -> Option<Self> {
        if t.is_empty() {
            return None;
        }
        let buffer = |label: &str, contents: &[u8], usage| {
            let mut padded = contents.to_vec();
            padded.resize(contents.len().max(16), 0);
            wgpu::util::DeviceExt::create_buffer_init(device, &wgpu::util::BufferInitDescriptor { label: Some(label), contents: &padded, usage })
        };
        let places = t.vertices.iter().map(|v| [v.position[0], v.position[1]]).collect();
        let bases = t.vertices.iter().map(|v| v.base).collect();
        let sleeper_places = t.sleepers.iter().map(|s| s.at).collect();
        let sleeper_bases = t.sleepers.iter().map(|s| s.base).collect();
        Some(TrackMeshes {
            vertices: buffer("track", bytemuck::cast_slice(&t.vertices), wgpu::BufferUsages::VERTEX),
            indices: buffer("track", bytemuck::cast_slice(&t.indices), wgpu::BufferUsages::INDEX),
            bases: Standing::on_bases(device, places, bases),
            sleepers: buffer("sleepers", bytemuck::cast_slice(&t.sleepers), wgpu::BufferUsages::VERTEX),
            sleeper_bases: Standing::on_bases(device, sleeper_places, sleeper_bases),
            cells: t.cells.clone(),
            outlines: t.outlines.clone(),
            metres_per_unit: t.metres_per_unit,
            shadow: None,
            near: Vec::new(),
        })
    }

    /// Picks the cells within [`TRACK_DRAWN_M`] of the camera (`camera` in common units, `scale`
    /// common units per metre) for `tile`.
    fn pick_near(&mut self, tile: TileIndex, camera: [f64; 3], scale: f64) {
        let extent = 512.0 / f64::from(1u32 << tile.z);
        self.near.clear();
        for (i, c) in self.cells.iter().enumerate() {
            let x = (f64::from(tile.x) + f64::from(c.centre[0])) * extent;
            let y = 512.0 - (f64::from(tile.y) + f64::from(c.centre[1])) * extent;
            let level = ((x - camera[0]).hypot(y - camera[1]) / scale - f64::from(c.radius_m)).max(0.0);
            let metres = level.hypot(camera[2] / scale);
            if metres < TRACK_DRAWN_M {
                self.near.push(i);
            }
        }
    }

    /// The beds' shadows on what they stand on, cast toward `-light` (east, north, up), as the
    /// bridges' decks cast theirs.
    fn shade(&mut self, device: &wgpu::Device, light: [f64; 3]) {
        let key = light.map(|c| c as f32);
        if self.shadow.as_ref().is_some_and(|(was, _)| was.iter().zip(key).all(|(a, b)| (a - b).abs() <= 0.01)) {
            return;
        }
        let (mut vertices, mut indices) = (Vec::new(), Vec::new());
        if -light[2] > 0.15 {
            let m = self.metres_per_unit;
            let (east, north) = (light[0] / -light[2], light[1] / -light[2]);
            let k = (3.0 / east.hypot(north)).min(1.0);
            let (du, dv) = (east * k / m, -north * k / m);
            for outline in &self.outlines {
                for (i, (pair, base)) in outline.iter().enumerate() {
                    let start = vertices.len() as u32;
                    vertices.extend(pair.map(|p| {
                        let h = f64::from(p[2] - base).max(0.0);
                        fill::Vertex { position: [(f64::from(p[0]) + du * h) as f32, (f64::from(p[1]) + dv * h) as f32, *base], color: TRACK_SHADOW }
                    }));
                    if i > 0 {
                        indices.extend([start - 2, start - 1, start + 1, start - 2, start + 1, start]);
                    }
                }
            }
        }
        self.shadow = Some((key, fill::Mesh::new(device, "track shadows", &vertices, &indices)));
    }

    /// The ground under each vertex and sleeper on the 3D terrain (or their bases off it), worked out
    /// on `pool`. Whether some of it is to come.
    fn stand(&mut self, queue: &wgpu::Queue, pool: &crate::jobs::Pool, tile: TileIndex, ground: &crate::layers::terrain::ground::Ground) -> bool {
        self.bases.stand_on(queue, pool, tile, ground) | self.sleeper_bases.stand_on(queue, pool, tile, ground)
    }
}

/// The track beds' shadow: the bridges' blue-black, lighter.
const TRACK_SHADOW: [u8; 4] = [6, 12, 28, 70];

impl LineMeshes {
    pub fn new(device: &wgpu::Device, label: &str, l: &GroundLines) -> Self {
        LineMeshes {
            edges: LineMesh::new(device, label, &l.edges),
            lines: LineMesh::new(device, label, &l.lines),
            bridge_edges: LineMesh::new(device, label, &l.bridge_edges),
            bridge_lines: LineMesh::new(device, label, &l.bridge_lines),
            structures: bridges::upload(device, &l.structures),
            standing: None,
            track: TrackMeshes::new(device, &l.track),
        }
    }
}

/// A platform tile on the GPU.
pub struct PlatformMeshes {
    pub platforms: fill::Mesh<PlatformVertex>,
    pub lines: LineMeshes,
    /// The ground under each of the platforms' vertices on the 3D terrain (item G3).
    pub standing: Standing,
}

/// What one set of line passes is drawn with: the ground shader's lines pipeline, the bridges'
/// structures, and the lines' minimum width.
struct LinePipelines<'a> {
    lines: &'a wgpu::RenderPipeline,
    structures: &'a BridgeStructures,
    width: LineWidth,
}

/// A tile's line passes and bridges in its frame.
fn draw_passes(pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, slot: FrameSlot, m: &LineMeshes, p: &LinePipelines<'_>) {
    if !m.edges.is_empty() || !m.lines.is_empty() {
        shader.begin(pass, p.lines, p.width);
        shader.draw_edges(pass, cx, slot, &m.edges, p.width);
        shader.draw_lines(pass, cx, slot, &m.lines);
    }
    p.structures.draw_shadows(pass, cx, slot, m.structures.as_ref());
    let stands = if cx.scene.terrain.shown { m.standing.is_some() } else { m.structures.is_some() };
    if !stands && (!m.bridge_edges.is_empty() || !m.bridge_lines.is_empty()) {
        shader.begin(pass, p.lines, p.width);
        shader.draw_lines(pass, cx, slot, &m.bridge_edges);
        shader.draw_lines(pass, cx, slot, &m.bridge_lines);
    }
}

/// The tile's square, `[0, 1]²` in tile units, and the stencil passes that clip a tile to it (as
/// the city ground's).
struct Clip {
    square: fill::Mesh<fill::Vertex>,
    mark: fill::Fill,
    mark_style: fill::Style,
    reset: fill::Fill,
    reset_style: fill::Style,
}

impl Clip {
    fn new(init: &Init<'_>) -> Self {
        let device = &init.gpu.device;
        let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]].map(|[u, v]| fill::Vertex { position: [u, v, 0.0], color: [0; 4] });
        let square = fill::Mesh::new(device, "ground rails clip", &corners, &[0, 1, 2, 0, 2, 3]);
        let mark = fill::Fill::stencil(init, "ground rails clip", CLIP_MARK);
        let reset = fill::Fill::stencil(init, "ground rails clip reset", CLIP_RESET);
        let mark_style = mark.style(device, fill::OPAQUE);
        let reset_style = reset.style(device, fill::OPAQUE);
        Clip { square, mark, mark_style, reset, reset_style }
    }

    fn mark(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, slot: FrameSlot) {
        self.mark.draw(pass, cx, slot, &self.mark_style, &self.square);
    }

    fn reset(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, slot: FrameSlot) {
        self.reset.draw(pass, cx, slot, &self.reset_style, &self.square);
    }
}

// ------------------------------------------------------------------ the layer

/// Which of the layers deck holds this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// `ground-rails-globe`.
    Globe,
    /// `ground-rails-flat` and `ground-platforms`.
    Flat,
}

/// Row 3f of doc 04 §1 (`railGroundLayers`): the ground rails on either projection and the
/// platforms on the flat map.
pub struct GroundRails {
    shader: GroundShader,
    /// The tracks on the flat map (clipped) and on the globe (not).
    flat_lines: wgpu::RenderPipeline,
    globe_lines: wgpu::RenderPipeline,
    /// The bridges' structures.
    structures: BridgeStructures,
    /// The platforms standing and their lines, in [`SOLID`].
    platform_areas: wgpu::RenderPipeline,
    /// The platforms standing on the 3D terrain, unclipped (`NO_CULL`, item G3): the stencil's
    /// square lies at sea level.
    platform_areas_on_terrain: wgpu::RenderPipeline,
    platform_lines: wgpu::RenderPipeline,
    /// The 3D track (item R13): its beds and rails, its sleepers (one box, instanced), the beds'
    /// shadows.
    track: wgpu::RenderPipeline,
    sleepers: wgpu::RenderPipeline,
    sleeper_box: fill::Mesh<BoxVertex>,
    track_shadows: fill::Fill,
    track_shadow_style: fill::Style,
    /// This frame draws the 3D track (the flat map, close in).
    track_drawn: bool,
    clip: Clip,
    flat: TileSet<Rails, LineMeshes>,
    globe: TileSet<Rails, LineMeshes>,
    platforms: TileSet<Platforms, PlatformMeshes>,
    shown: Option<Shown>,
    /// This frame's rail and platform tiles in draw order, each with its frame.
    rails_drawn: Vec<(FrameSlot, TileIndex)>,
    platforms_drawn: Vec<(FrameSlot, TileIndex)>,
    /// Platform tiles left to stand on the 3D terrain's ground again (the frame's time ran out).
    unstood: usize,
}

impl GroundRails {
    pub fn new(init: &Init<'_>) -> Self {
        let shader = GroundShader::new(init, "ground-rails");
        let rails = |flat: bool| -> TileSet<Rails, LineMeshes> {
            init.tile_set(
                vec![Source::new(RAIL_SOURCE)],
                crate::layers::rail::lod_select(rustradar_scene::rail::speed_lod(), RAIL_TILESET),
                TileSetOptions { max_requests: MAX_REQUESTS, ..Default::default() },
                move |tile, bytes, cancel| decode_rails(tile, &bytes, flat, cancel),
            )
        };
        let mut select = LodSelect::new(platform_lod(), PLATFORM_TILES.tile_size);
        select.min_zoom = PLATFORM_TILES.min_zoom;
        let platforms = init.tile_set(
            vec![Source::new(RAIL_SOURCE)],
            select,
            TileSetOptions { max_requests: MAX_REQUESTS, refinement: Refinement::KeepCoarserUntilIn, ..Default::default() },
            |tile, bytes, cancel| decode_platforms(tile, &bytes, cancel),
        );
        let track_shadows = fill::Fill::new(init, "ground-rails track shadows", DrawState::SURFACE_NO_CULL);
        GroundRails {
            flat_lines: shader.lines(init, "ground-rails-flat", CLIPPED),
            globe_lines: shader.lines(init, "ground-rails-globe", DrawState::SURFACE_NO_CULL),
            structures: BridgeStructures::new(init, "ground rails bridges", &shader),
            platform_areas: shader.platforms(init, "ground-platforms", SOLID),
            platform_areas_on_terrain: shader.platforms(init, "ground-platforms on the terrain", DrawState::NO_CULL),
            platform_lines: shader.lines(init, "ground-platforms lines", SOLID),
            track: shader.track(init, "ground-rails track", DrawState::NO_CULL),
            sleepers: shader.sleepers(init, "ground-rails sleepers", DrawState::NO_CULL),
            sleeper_box: {
                let (vertices, indices) = sleeper_box();
                let vertices: Vec<BoxVertex> = vertices.into_iter().map(|v| BoxVertex { paint: explicit(v.paint), ..v }).collect();
                fill::Mesh::new(&init.gpu.device, "sleeper", &vertices, &indices)
            },
            track_shadow_style: track_shadows.style(&init.gpu.device, fill::OPAQUE),
            track_shadows,
            track_drawn: false,
            shader,
            clip: Clip::new(init),
            flat: rails(true),
            globe: rails(false),
            platforms,
            shown: None,
            rails_drawn: Vec::new(),
            platforms_drawn: Vec::new(),
            unstood: 0,
        }
    }

    /// Which layers the last frame drew.
    pub fn shown(&self) -> Option<Shown> {
        self.shown
    }
}

/// Drops a tile set's tiles (deck drops a layer that leaves its list, and its tiles with it).
fn drop_tiles<D: ByteSize + Send + 'static, T>(set: &mut TileSet<D, T>) {
    if !set.is_empty() {
        set.clear();
    }
}

impl GroundRails {
    /// The 3D track of the cells near the camera (the map pass, flat map): the beds' shadows (off
    /// the 3D terrain), then the beds and rails, then the sleepers.
    fn draw_track(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let tracks = || self.rails_drawn.iter().filter_map(|&(slot, tile)| Some((slot, self.flat.get(tile)?.track.as_ref()?))).filter(|(_, t)| !t.near.is_empty());
        if !cx.scene.terrain.shown {
            for (slot, t) in tracks() {
                if let Some((_, shadow)) = &t.shadow {
                    self.track_shadows.draw(pass, cx, slot, &self.track_shadow_style, shadow);
                }
            }
        }
        self.shader.begin(pass, &self.track, RAILS_WIDTH);
        for (slot, t) in tracks() {
            cx.bind_frame(pass, slot);
            pass.set_vertex_buffer(0, t.vertices.slice(..));
            t.bases.bind(pass, 1);
            pass.set_index_buffer(t.indices.slice(..), wgpu::IndexFormat::Uint32);
            for &i in &t.near {
                let r = &t.cells[i].indices;
                if !r.is_empty() {
                    pass.draw_indexed(r.clone(), 0, 0..1);
                }
            }
        }
        self.shader.begin(pass, &self.sleepers, RAILS_WIDTH);
        for (slot, t) in tracks() {
            cx.bind_frame(pass, slot);
            self.sleeper_box.bind(pass);
            pass.set_vertex_buffer(1, t.sleepers.slice(..));
            t.sleeper_bases.bind(pass, 2);
            for &i in &t.near {
                let r = &t.cells[i].sleepers;
                if !r.is_empty() {
                    pass.draw_indexed(0..self.sleeper_box.index_count(), 0, r.clone());
                }
            }
        }
    }
}

impl Layer for GroundRails {
    fn name(&self) -> &'static str {
        "ground-rails"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.rails_drawn.clear();
        self.platforms_drawn.clear();
        self.unstood = 0;
        let realistic = cx.scene.ground.shown && cx.scene.basemap == Basemap::Realistic;
        self.shown = realistic.then(|| if cx.view.is_globe() { Shown::Globe } else { Shown::Flat });
        match self.shown {
            None => {
                drop_tiles(&mut self.flat);
                drop_tiles(&mut self.globe);
                drop_tiles(&mut self.platforms);
                return;
            }
            Some(Shown::Globe) => {
                drop_tiles(&mut self.flat);
                drop_tiles(&mut self.platforms);
            }
            Some(Shown::Flat) => drop_tiles(&mut self.globe),
        }
        load_textures(cx);
        self.shader.prepare(cx);
        self.structures.prepare(cx);
        let flat = self.shown == Some(Shown::Flat);
        let rails = if flat { &mut self.flat } else { &mut self.globe };
        cx.update_tiles(rails, |gpu, tile, decoded| {
            let l = &decoded.0;
            let deepest = Some(f64::from(tile.z)) == RAIL_TILESET.max_zoom;
            LineMeshes {
                standing: deepest.then(|| StandingBridges::new(&l.structures, &l.bridge_edges, &l.bridge_lines)).flatten(),
                ..LineMeshes::new(&gpu.device, "ground rails", l)
            }
        });
        for (tile, _) in rails.visible() {
            self.rails_drawn.push((cx.tile_frame(tile, 0.0), tile));
        }
        for &(_, tile) in &self.rails_drawn {
            let Some(m) = rails.get_mut(tile) else { continue };
            if !cx.scene.terrain.shown {
                self.structures.shade(&cx.gpu.device, m.structures.as_mut());
            } else if let Some(standing) = &mut m.standing {
                self.unstood += usize::from(standing.stand(&cx.gpu.device, &cx.tiles.pool, tile, &cx.scene.stands_on));
            }
        }
        // the 3D track close in on the flat map: the cells near the camera, standing on what is
        // under them, their shadows for this light
        self.track_drawn = false;
        if flat {
            let viewport = &cx.view.viewport;
            let camera = viewport.camera_position.to_array();
            let scale = viewport.distance_scales.units_per_meter[2];
            let light = cx.scene.lights.key_direction;
            let terrain = cx.scene.terrain.shown;
            for &(_, tile) in &self.rails_drawn {
                let Some(t) = rails.get_mut(tile).and_then(|m| m.track.as_mut()) else { continue };
                t.pick_near(tile, camera, scale);
                if t.near.is_empty() {
                    continue;
                }
                self.track_drawn = true;
                self.unstood += usize::from(t.stand(&cx.gpu.queue, &cx.tiles.pool, tile, &cx.scene.stands_on));
                if !terrain {
                    t.shade(&cx.gpu.device, light);
                }
            }
        }
        if flat {
            cx.update_tiles(&mut self.platforms, |gpu, _tile, decoded| PlatformMeshes {
                platforms: fill::Mesh::new(&gpu.device, "ground-platforms", &decoded.vertices, &decoded.indices),
                lines: LineMeshes::new(&gpu.device, "ground-platforms lines", &decoded.lines),
                standing: Standing::new(&gpu.device, &decoded.vertices, |v| v.position),
            });
            // the platforms (deck's extruded layer: offset) standing on the 3D terrain, each vertex on
            // the ground under it, as the buildings do (item G3)
            let mut budget = StandBudget::default();
            let visible: Vec<TileIndex> = self.platforms.visible().map(|(t, _)| t).collect();
            for tile in visible {
                if let Some(m) = self.platforms.get_mut(tile)
                    && m.standing.stale(tile, &cx.scene.stands_on)
                    && budget.take()
                {
                    m.standing.stand(&cx.gpu.queue, tile, &cx.scene.stands_on);
                }
            }
            self.unstood += budget.left;
            for (tile, _) in self.platforms.visible() {
                self.platforms_drawn.push((cx.tile_frame(tile, 0.0), tile));
            }
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let Some(shown) = self.shown else { return };
        if !cx.pass.draws(self.drape()) {
            return;
        }
        // on the 3D terrain the rails and the platforms' lines (deck's PathLayers) are draped into
        // the covers, the platforms' areas (an extruded layer: deck's offset mode) stand on it in the
        // map pass (item G3)
        let (draped, standing) = (cx.draws_draped(), cx.pass == Pass::Map);
        let shader = &self.shader;
        match shown {
            Shown::Globe if !draped => {}
            Shown::Globe => {
                // (GeoJSON on the globe: nothing raised, nothing clipped: a line reaches a little way out of
                // its tile, but the next tile holds it there too)
                let p = LinePipelines { lines: &self.globe_lines, structures: &self.structures, width: RAILS_WIDTH };
                for &(slot, tile) in self.rails_drawn.iter().filter(|(_, t)| cx.meets(*t)) {
                    if let Some(m) = self.globe.get(tile) {
                        draw_passes(pass, cx, shader, slot, m, &p);
                    }
                }
            }
            Shown::Flat => {
                let p = LinePipelines { lines: &self.flat_lines, structures: &self.structures, width: RAILS_WIDTH };
                for &(slot, tile) in self.rails_drawn.iter().filter(|(_, t)| cx.meets(*t)) {
                    let Some(m) = self.flat.get(tile).filter(|_| draped) else { continue };
                    self.clip.mark(pass, cx, slot);
                    draw_passes(pass, cx, shader, slot, m, &p);
                    self.clip.reset(pass, cx, slot);
                }
                for &(slot, tile) in self.rails_drawn.iter().filter(|_| standing) {
                    let Some(m) = self.flat.get(tile) else { continue };
                    if !cx.scene.terrain.shown {
                        self.structures.draw_flat(pass, cx, shader, slot, m.structures.as_ref(), [&m.bridge_edges, &m.bridge_lines], RAILS_WIDTH);
                    } else if let Some(bridges) = &m.standing {
                        self.structures.draw_standing(pass, cx, shader, slot, bridges, RAILS_WIDTH);
                    }
                }
                if standing && self.track_drawn {
                    self.draw_track(pass, cx);
                }
                // `ground-platforms`: its areas standing, then its lines, all in `solid`'s parameters
                let p = LinePipelines { lines: &self.platform_lines, structures: &self.structures, width: PLATFORMS_WIDTH };
                for &(slot, tile) in self.platforms_drawn.iter().filter(|(_, t)| cx.meets(*t)) {
                    let Some(m) = self.platforms.get(tile) else { continue };
                    // (standing on the terrain they are not clipped: the stencil's square lies at
                    // sea level; a platform over a tile's edge is in both tiles and drawn the same)
                    if draped {
                        self.clip.mark(pass, cx, slot);
                    }
                    if standing && m.platforms.index_count() > 0 {
                        let areas = if draped { &self.platform_areas } else { &self.platform_areas_on_terrain };
                        shader.begin(pass, areas, PLATFORMS_WIDTH);
                        cx.bind_frame(pass, slot);
                        m.standing.bind(pass, 1);
                        m.platforms.draw(pass);
                    }
                    if draped {
                        draw_passes(pass, cx, shader, slot, &m.lines, &p);
                        self.clip.reset(pass, cx, slot);
                    }
                }
            }
        }
    }

    fn drape(&self) -> crate::layers::Drape {
        crate::layers::Drape::Part
    }

    fn pending(&self) -> bool {
        match self.shown {
            None => false,
            Some(Shown::Globe) => self.globe.loading(),
            Some(Shown::Flat) => self.flat.loading() || self.platforms.loading() || self.unstood > 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use glam::DVec2;
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::ViewState;
    use rustradar_scene::geom::path::LocalMercator;
    use rustradar_scene::ground::PLATFORM_M;

    use super::*;
    use crate::frame::ViewFrame;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::io::{DirTiles, FetchResult, FnFetcher, TileFetcher};
    use crate::layers::{earth, ground, hillshade, sky};
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-06-21 10:00 UTC: noon in Stockholm (the reference pictures' clock).
    const MIDSUMMER: f64 = 1_782_036_000_000.0;
    /// The plan's station view (`CLOSE_UP_VIEWS`): Stockholm C at zoom 16, pitched 45°.
    const STOCKHOLM_C: ViewState = ViewState { latitude: 59.3311, longitude: 18.0573, zoom: 16.0, pitch: 45.0, bearing: 0.0, position: None };
    /// The fixtures' close-up size.
    const SIZE: [f64; 2] = [1100.0, 720.0];
    /// The z12 rail tile and the z15 platform tile under the station.
    const RAILS_AT_C: TileIndex = TileIndex::new(2253, 1204, 12);
    const PLATFORMS_AT_C: TileIndex = TileIndex::new(18027, 9636, 15);

    fn shots_dir() -> PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    fn fixture(source: &str, tile: TileIndex) -> Vec<u8> {
        match DirTiles::fixtures().read(source, tile) {
            Ok(Some(bytes)) => bytes,
            other => panic!("{source} {tile:?}: {other:?}"),
        }
    }

    /// The surface id an explicit paint carries.
    fn id(color: [u8; 4]) -> u8 {
        color[3]
    }

    #[test]
    fn the_layers_are_today_s() {
        // the rail map's tiles, zooms 7 to 12, 512 px; the platforms' at 15 alone within 4 km
        assert_eq!(RAIL_SOURCE, "openrailwaymap");
        assert_eq!((RAIL_TILESET.min_zoom, RAIL_TILESET.max_zoom, RAIL_TILESET.tile_size), (Some(7.0), Some(12.0), 512.0));
        assert_eq!((PLATFORM_TILES.min_zoom, PLATFORM_TILES.max_zoom, PLATFORM_TILES.tile_size), (Some(15.0), Some(15.0), 512.0));
        let lod = platform_lod();
        assert_eq!((lod.levels.as_slice(), lod.max_distance), (&[15u32][..], 4000.0));
        // hairlines far out on the rails, none on the platforms
        assert_eq!((RAILS_WIDTH.min_pixels(), PLATFORMS_WIDTH.min_pixels()), (RAILS_MIN_PIXELS, PLATFORMS_MIN_PIXELS));
        assert_eq!((RAILS_MIN_PIXELS, PLATFORMS_MIN_PIXELS), (0.6, 0.0));
        // the platforms in `solid`'s parameters: unculled, depth written, tested; clipped
        assert!(SOLID.cull.is_none() && SOLID.depth_write && SOLID.depth_compare == wgpu::CompareFunction::LessEqual);
        assert_eq!(SOLID.stencil, CLIPPED.stencil);
        // the rails as the rest of the ground: no depth written, unculled
        assert!(CLIPPED.cull.is_none() && !CLIPPED.depth_write);
        assert!(DrawState::SURFACE_NO_CULL.cull.is_none() && !DrawState::SURFACE_NO_CULL.depth_write);
    }

    /// Stockholm C's z12 tile: every track on its ballast (`ROADS.rail`, 2.6 m of paint 35 on 1 m
    /// a side of paint 38; light rail as `ROADS.transit`, 2.2 m on 0.6 m), in the ground's
    /// explicit paints, the same on both projections but for the bridges, raised on the flat map
    /// only.
    #[test]
    fn a_fixture_tile_s_tracks_lie_on_their_ballast_in_the_ground_s_paints() {
        let bytes = fixture(RAIL_SOURCE, RAILS_AT_C);
        let never = Cancel::new();
        let flat = decode_rails(RAILS_AT_C, &bytes, true, &never).unwrap().expect("tracks").0;
        let globe = decode_rails(RAILS_AT_C, &bytes, false, &never).unwrap().expect("tracks").0;
        for lines in [&flat, &globe] {
            assert!(lines.lines.len() > 500, "{}", lines.lines.len());
            assert!(lines.lines.iter().all(|s| id(s.color) == 35 && s.color[..3] == [255; 3]), "tracks");
            assert!(lines.edges.iter().all(|s| id(s.color) == 38 && s.color[..3] == [255; 3]), "ballast");
            assert!(lines.lines.iter().all(|s| s.width == 2.6 || s.width == 2.2));
            assert!(lines.edges.iter().all(|s| s.width == 4.6 || s.width == 3.4));
        }
        // every track's ballast (no railway here without an edge)
        assert_eq!(globe.lines.len(), globe.edges.len());
        assert!(globe.bridge_lines.is_empty() && globe.structures.is_empty());
        // Stockholm's bridges split off on the flat map: their ballast and tracks up on their 6 m
        // decks, on their structures
        assert!(!flat.bridge_lines.is_empty(), "the tile's bridges");
        assert!(flat.bridge_lines.iter().all(|s| id(s.color) == 35));
        let top = flat.bridge_lines.iter().map(|s| f64::from(s.start[2])).fold(0.0, f64::max);
        assert_eq!(top, 6.0);
        assert!(flat.bridge_lines.iter().filter(|s| s.start[2] > 3.0).count() * 2 > flat.bridge_lines.len(), "up on their decks");
        assert!(!flat.structures.is_empty());
        assert!(flat.lines.len() + flat.bridge_lines.len() >= globe.lines.len());
    }

    /// Stockholm C's platform tile: each platform stands 0.6 m tall in paint 9, its top lit as
    /// the ground is (normal up), its sides level and facing out of the outline.
    #[test]
    fn a_fixture_tile_s_platforms_stand_0_6_m_with_their_sides_facing_out() {
        let bytes = fixture(RAIL_SOURCE, PLATFORMS_AT_C);
        let platforms = decode_platforms(PLATFORMS_AT_C, &bytes, &Cancel::new()).unwrap().expect("platforms");
        assert!(platforms.indices.len() > 300, "{}", platforms.indices.len());
        assert!(platforms.vertices.iter().all(|v| v.paint == [255, 255, 255, 9]));
        let (mut tops, mut sides) = (0, 0);
        for t in platforms.indices.chunks_exact(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| platforms.vertices[i as usize]);
            if a.normal == [0.0, 0.0, 1.0] {
                tops += 1;
                assert!([a, b, c].iter().all(|v| v.position[2] == PLATFORM_M as f32 && v.normal == a.normal));
            } else {
                sides += 1;
                let n = DVec2::new(f64::from(a.normal[0]), f64::from(a.normal[1]));
                assert!((n.length() - 1.0).abs() < 1e-5 && a.normal[2] == 0.0, "{:?}", a.normal);
                assert!([a, b, c].iter().all(|v| v.normal == a.normal && (v.position[2] == 0.0 || v.position[2] == PLATFORM_M as f32)));
            }
        }
        assert!(tops > 20 && sides > 40, "{tops} tops, {sides} side triangles");
        // facing out: from a side's middle a step along its normal leaves its platform's top (the
        // triangles of the same platform's top: some platforms are mapped twice over), a step back
        // enters it. A platform's vertices: its sides' quads, then its top's.
        let mut polygon = vec![0usize; platforms.vertices.len()];
        for i in 1..platforms.vertices.len() {
            let (was_top, side) = (platforms.vertices[i - 1].normal[2] == 1.0, platforms.vertices[i].normal[2] == 0.0);
            polygon[i] = polygon[i - 1] + usize::from(was_top && side);
        }
        let at = |i: u32| {
            let v = platforms.vertices[i as usize];
            DVec2::new(f64::from(v.position[0]), f64::from(v.position[1]))
        };
        let tops: Vec<(usize, [DVec2; 3])> = platforms
            .indices
            .chunks_exact(3)
            .filter(|t| platforms.vertices[t[0] as usize].normal[2] == 1.0)
            .map(|t| (polygon[t[0] as usize], [at(t[0]), at(t[1]), at(t[2])]))
            .collect();
        let inside = |k: usize, p: DVec2| {
            tops.iter().filter(|(of, _)| *of == k).any(|&(_, [a, b, c])| {
                let s = |p1: DVec2, p2: DVec2| (p2 - p1).perp_dot(p - p1);
                let (d1, d2, d3) = (s(a, b), s(b, c), s(c, a));
                !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
            })
        };
        let (mut out, mut checked) = (0, 0);
        // a step of 0.3 m in tile units, the normal's north turned to the tile's v (south)
        let metre = 1.0 / (rustradar_core::geo::EARTH_CIRCUMFERENCE_M * 59.3311f64.to_radians().cos() / 2f64.powi(15));
        // (a side is a quad's two triangles `b, b+1, b+2` and `b, b+2, b+3`, its edge `b` to `b+1`)
        for t in platforms.indices.chunks_exact(3) {
            let v = platforms.vertices[t[0] as usize];
            if v.normal[2] != 0.0 || t[1] != t[0] + 1 {
                continue;
            }
            let mid = (at(t[0]) + at(t[1])) / 2.0;
            let n = DVec2::new(f64::from(v.normal[0]), -f64::from(v.normal[1])) * 0.3 * metre;
            let k = polygon[t[0] as usize];
            checked += 1;
            if !inside(k, mid + n) && inside(k, mid - n) {
                out += 1;
            }
        }
        assert!(checked > 20 && out as f64 >= 0.9 * checked as f64, "{out} of {checked} sides face out");
    }

    // ------------------------------------------------------------------ on the GPU

    /// The fixtures, with the rail tiles there or not.
    fn fetcher(rails: bool) -> Arc<dyn TileFetcher> {
        let dir = DirTiles::fixtures();
        Arc::new(FnFetcher(move |source: &str, tile: TileIndex| -> FetchResult {
            if source == RAIL_SOURCE && !rails {
                return Ok(None);
            }
            dir.read(source, tile)
        }))
    }

    /// The realistic map of `view` as the app's scene builder has it (sky, earth, ground, relief),
    /// sunny at midsummer noon.
    fn realistic(view: ViewState) -> SceneInput {
        let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = MIDSUMMER;
        scene.feed_now_ms = MIDSUMMER;
        scene.earth = earth::Input::SHOWN;
        scene.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = ground::Input::SHOWN;
        scene.hillshade = hillshade::Input { shown: true, terrain: false };
        scene
    }

    fn shoot(gpu: &crate::gpu::Gpu, scene: &SceneInput, rails: bool) -> Image {
        let mut renderer = MapRenderer::new(gpu, FORMAT);
        renderer.set_tiles(fetcher(rails), None);
        let image = render_with(gpu, &mut renderer, scene, 1.0).expect("rendered");
        assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
        image
    }

    fn median(values: &mut [[u8; 3]]) -> [u8; 3] {
        std::array::from_fn(|c| {
            let mut v: Vec<u8> = values.iter().map(|p| p[c]).collect();
            v.sort_unstable();
            v[v.len() / 2]
        })
    }

    fn luma(c: [u8; 3]) -> f64 {
        0.2126 * f64::from(c[0]) + 0.7152 * f64::from(c[1]) + 0.0722 * f64::from(c[2])
    }

    /// A tile's segments (tile units), in cells of a 64th of the tile for looking up what is near
    /// a point.
    struct Near {
        cells: std::collections::HashMap<(i32, i32), Vec<(DVec2, DVec2)>>,
    }

    impl Near {
        const CELLS: f64 = 64.0;

        fn new(segments: impl Iterator<Item = (DVec2, DVec2)>) -> Self {
            let mut cells: std::collections::HashMap<(i32, i32), Vec<(DVec2, DVec2)>> = Default::default();
            for (a, b) in segments {
                let (lo, hi) = (a.min(b) * Self::CELLS, a.max(b) * Self::CELLS);
                for j in (lo.y.floor() as i32 - 1)..=(hi.y.floor() as i32 + 1) {
                    for i in (lo.x.floor() as i32 - 1)..=(hi.x.floor() as i32 + 1) {
                        cells.entry((i, j)).or_default().push((a, b));
                    }
                }
            }
            Near { cells }
        }

        /// The distance from `p` to the nearest segment, tile units (infinite past a cell).
        fn distance(&self, p: DVec2) -> f64 {
            let key = ((p.x * Self::CELLS).floor() as i32, (p.y * Self::CELLS).floor() as i32);
            self.cells.get(&key).map_or(f64::INFINITY, |segments| {
                segments
                    .iter()
                    .map(|&(a, b)| {
                        let ab = b - a;
                        let t = if ab.length_squared() > 0.0 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                        (a + ab * t - p).length()
                    })
                    .fold(f64::INFINITY, f64::min)
            })
        }
    }

    /// The acceptance shot (plan R9): Stockholm C from the fixtures, the plan's station view.
    /// Against the same view without the rail tiles: the pixels on OpenRailwayMap's tracks (as the
    /// CPU puts their middles, within 0.6 m) and on their ballast (1.5 to 2.1 m out, no other track
    /// nearer) change, the ballast's colour not the tracks'; the pixels on the platforms' tops (the
    /// CPU's outlines 0.6 m up) change, lighter than the tracks; and the ground far from both is
    /// left as it was.
    #[test]
    fn stockholm_c_s_tracks_lie_on_their_ballast_beside_standing_platforms() {
        let Some(gpu) = gpu() else { return };
        let scene = realistic(STOCKHOLM_C);
        let (with, without) = (shoot(&gpu, &scene, true), shoot(&gpu, &scene, false));
        with.save_png(&shots_dir().join("r9-stockholm-c.png")).expect("png");
        without.save_png(&shots_dir().join("r9-stockholm-c-without.png")).expect("png");
        // the CPU's tracks (z12, on the ground) and platforms' tops (z15)
        let never = Cancel::new();
        let rails = decode_rails(RAILS_AT_C, &fixture(RAIL_SOURCE, RAILS_AT_C), true, &never).unwrap().unwrap().0;
        let at = |s: &PathSegment| (DVec2::new(f64::from(s.start[0]), f64::from(s.start[1])), DVec2::new(f64::from(s.end[0]), f64::from(s.end[1])));
        let tracks = Near::new(rails.lines.iter().map(at));
        let bridges = Near::new(rails.bridge_lines.iter().map(at));
        let platforms = decode_platforms(PLATFORMS_AT_C, &fixture(RAIL_SOURCE, PLATFORMS_AT_C), &never).unwrap().unwrap();
        let tops: Vec<[DVec2; 3]> = platforms
            .indices
            .chunks_exact(3)
            .filter(|t| platforms.vertices[t[0] as usize].normal[2] == 1.0)
            .map(|t| [t[0], t[1], t[2]].map(|i| {
                let v = platforms.vertices[i as usize];
                DVec2::new(f64::from(v.position[0]), f64::from(v.position[1]))
            }))
            .collect();
        let in_top = |p: DVec2| {
            tops.iter().any(|&[a, b, c]| {
                let s = |p1: DVec2, p2: DVec2| (p2 - p1).perp_dot(p - p1);
                let (d1, d2, d3) = (s(a, b), s(b, c), s(c, a));
                !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
            })
        };
        let view = ViewFrame::new(&STOCKHOLM_C, SIZE, 1.0, 0.0);
        let (rails_frame, platforms_frame) = (LocalMercator::tile(RAILS_AT_C), LocalMercator::tile(PLATFORMS_AT_C));
        let in_tile = |frame: &LocalMercator, [lon, lat]: [f64; 2]| {
            let [x, y] = rustradar_scene::camera::lng_lat_to_world([lon, lat]);
            let [u, v] = frame.from_world(DVec2::new(x, y));
            DVec2::new(u, v)
        };
        // metres in the z12 tile's units
        let metre = 1.0 / (rustradar_core::geo::EARTH_CIRCUMFERENCE_M * STOCKHOLM_C.latitude.to_radians().cos() / 2f64.powi(12));
        let (mut track, mut ballast, mut tops_seen, mut elsewhere) = (Vec::new(), Vec::new(), Vec::new(), (0, 0));
        // (the map's pixels; the top rows are far, where a metre is under a pixel)
        for y in (240..720).step_by(2) {
            for x in (0..1100).step_by(2) {
                let pixel = [f64::from(x) + 0.5, f64::from(y) + 0.5];
                let (a, b) = (with.pixel(x, y), without.pixel(x, y));
                let changed = (0..3).any(|c| a[c].abs_diff(b[c]) > 6);
                let colour = [a[0], a[1], a[2]];
                let top = in_top(in_tile(&platforms_frame, view.viewport.unproject(pixel, PLATFORM_M)));
                let ground = in_tile(&rails_frame, view.viewport.unproject(pixel, 0.0));
                let on_ground = !top && !in_top(in_tile(&platforms_frame, view.viewport.unproject(pixel, 0.0)));
                let d = tracks.distance(ground) / metre;
                let bridge = bridges.distance(ground) / metre < 12.0;
                if top {
                    tops_seen.push((changed, colour));
                } else if on_ground && !bridge && d < 0.6 {
                    track.push((changed, colour));
                } else if on_ground && !bridge && (1.5..2.1).contains(&d) {
                    ballast.push((changed, colour));
                } else if on_ground && !bridge && d > 4.0 {
                    elsewhere.0 += 1;
                    if changed {
                        elsewhere.1 += 1;
                    }
                }
            }
        }
        let share = |v: &[(bool, [u8; 3])]| v.iter().filter(|(c, _)| *c).count() as f64 / v.len().max(1) as f64;
        let colours = |v: &[(bool, [u8; 3])]| {
            let mut c: Vec<[u8; 3]> = v.iter().map(|&(_, c)| c).collect();
            median(&mut c)
        };
        let (t, b, p) = (colours(&track), colours(&ballast), colours(&tops_seen));
        eprintln!(
            "tracks {} px, {:.3} changed, median {t:?}; ballast {} px, {:.3} changed, median {b:?}; platform tops {} px, {:.3} changed, median {p:?}; elsewhere {} of {} changed",
            track.len(),
            share(&track),
            ballast.len(),
            share(&ballast),
            tops_seen.len(),
            share(&tops_seen),
            elsewhere.1,
            elsewhere.0
        );
        // the tracks and their ballast, in surfaces of their own (but where a road's bridge hides them)
        assert!(track.len() > 1000 && share(&track) > 0.9, "tracks");
        assert!(ballast.len() > 500 && share(&ballast) > 0.88, "ballast");
        let apart = (0..3).map(|i| (f64::from(t[i]) - f64::from(b[i])).powi(2)).sum::<f64>().sqrt();
        assert!(apart > 20.0, "the ballast {b:?} against the tracks {t:?}");
        // the platforms standing over the ground, paved, lighter than the tracks
        assert!(tops_seen.len() > 3000 && share(&tops_seen) > 0.75, "platforms");
        assert!(luma(p) > luma(t) + 10.0, "the platforms {p:?} against the tracks {t:?}");
        // and the rest of the ground as it was
        assert!(f64::from(elsewhere.1) < 0.03 * f64::from(elsewhere.0), "{elsewhere:?}");
    }

    /// On the 3D terrain (item G3): over a plateau 40 m up, the camera's target on it, Stockholm C's
    /// platforms stand on the ground (each vertex raised by the ground under it, deck's offset mode
    /// for their extruded layer) where the CPU puts their tops 40.6 m up, lighter than the tracks
    /// draped beside them; nothing is left waiting to stand.
    #[test]
    fn on_the_terrain_stockholm_c_s_platforms_stand_on_the_ground() {
        let Some(gpu) = gpu() else { return };
        const PLATEAU_M: f64 = 40.0;
        let plateau = {
            let v = ((PLATEAU_M + 32768.0) * 256.0).round() as u32;
            let image = image::RgbImage::from_pixel(256, 256, image::Rgb([(v >> 16) as u8, (v >> 8) as u8, v as u8]));
            let mut png = Vec::new();
            image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).expect("a PNG");
            png
        };
        let on = |rails: bool| -> Arc<dyn TileFetcher> {
            let dir = DirTiles::fixtures();
            let plateau = plateau.clone();
            Arc::new(FnFetcher(move |source: &str, tile: TileIndex| -> FetchResult {
                match source {
                    s if s == crate::io::MAPTERHORN => Ok(Some(plateau.clone())),
                    s if s == RAIL_SOURCE && !rails => Ok(None),
                    _ => dir.read(source, tile),
                }
            }))
        };
        let view = ViewState { position: Some([0.0, 0.0, PLATEAU_M]), ..STOCKHOLM_C };
        let mut scene = realistic(view);
        scene.terrain = crate::layers::terrain::Input { shown: true };
        let shoot_on = |rails: bool| {
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            renderer.set_tiles(on(rails), None);
            // (the terrain takes longer than a shot's own wait on a busy CI machine)
            let image = crate::headless::render_waiting(&gpu, &mut renderer, &scene, 1.0, std::time::Duration::from_secs(600)).expect("rendered");
            assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
            assert!(!renderer.ground().is_none(), "the scene stands on the terrain");
            image
        };
        let (with, without) = (shoot_on(true), shoot_on(false));
        with.save_png(&shots_dir().join("g3-stockholm-c-on-a-plateau.png")).expect("png");
        let never = Cancel::new();
        let platforms = decode_platforms(PLATFORMS_AT_C, &fixture(RAIL_SOURCE, PLATFORMS_AT_C), &never).unwrap().unwrap();
        let tops: Vec<[DVec2; 3]> = platforms
            .indices
            .chunks_exact(3)
            .filter(|t| platforms.vertices[t[0] as usize].normal[2] == 1.0)
            .map(|t| [t[0], t[1], t[2]].map(|i| DVec2::new(f64::from(platforms.vertices[i as usize].position[0]), f64::from(platforms.vertices[i as usize].position[1]))))
            .collect();
        let in_top = |p: DVec2| {
            tops.iter().any(|&[a, b, c]| {
                let s = |p1: DVec2, p2: DVec2| (p2 - p1).perp_dot(p - p1);
                let (d1, d2, d3) = (s(a, b), s(b, c), s(c, a));
                !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
            })
        };
        let frame = ViewFrame::new(&view, SIZE, 1.0, 0.0);
        let platforms_frame = LocalMercator::tile(PLATFORMS_AT_C);
        let top_at = |pixel: [f64; 2], h: f64| {
            let [x, y] = rustradar_scene::camera::lng_lat_to_world(frame.viewport.unproject(pixel, h));
            let [u, v] = platforms_frame.from_world(DVec2::new(x, y));
            in_top(DVec2::new(u, v))
        };
        let mut tops_seen: Vec<(bool, [u8; 3])> = Vec::new();
        for y in (240..720).step_by(2) {
            for x in (0..1100).step_by(2) {
                let pixel = [f64::from(x) + 0.5, f64::from(y) + 0.5];
                if top_at(pixel, PLATEAU_M + PLATFORM_M) {
                    let (a, b) = (with.pixel(x, y), without.pixel(x, y));
                    tops_seen.push(((0..3).any(|c| a[c].abs_diff(b[c]) > 6), [a[0], a[1], a[2]]));
                }
            }
        }
        let changed = tops_seen.iter().filter(|(c, _)| *c).count();
        let mut colours: Vec<[u8; 3]> = tops_seen.iter().map(|&(_, c)| c).collect();
        let top = median(&mut colours);
        eprintln!("on a 40 m plateau: {} platform-top px, {changed} drawn, median {top:?}", tops_seen.len());
        assert!(tops_seen.len() > 3000 && changed * 4 > tops_seen.len() * 3, "{changed} of {}", tops_seen.len());
    }

    /// Only the realistic map asks for the rail tiles: by deck's rule at zooms 7 to 12 on either
    /// projection, and on the flat map from zoom 15 the platforms' zoom 15 tiles within 4 km. Not
    /// the dark map, not a scene without the ground.
    #[test]
    fn only_the_realistic_map_asks_for_rails_and_the_flat_map_close_in_for_platforms() {
        let Some(gpu) = gpu() else { return };
        let asked = Arc::new(Mutex::new(Vec::new()));
        let noted = asked.clone();
        let dir = DirTiles::fixtures();
        let fetcher: Arc<dyn TileFetcher> = Arc::new(FnFetcher(move |source: &str, tile: TileIndex| -> FetchResult {
            if source == RAIL_SOURCE {
                noted.lock().unwrap().push(tile);
            }
            dir.read(source, tile)
        }));
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(fetcher, None);
        let mut take = |scene: SceneInput| -> Vec<TileIndex> {
            render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            std::mem::take(&mut *asked.lock().unwrap())
        };
        let mut dark = realistic(STOCKHOLM_C);
        dark.basemap = Basemap::Dark;
        let mut bare = realistic(STOCKHOLM_C);
        bare.ground = ground::Input::default();
        assert_eq!(take(dark), []);
        assert_eq!(take(bare), []);
        // the globe: rail tiles alone, at deck's zoom for 512-px tiles (round(10) = 10)
        let globe = take(realistic(ViewState { zoom: 10.0, pitch: 0.0, ..STOCKHOLM_C }));
        assert!(!globe.is_empty() && globe.iter().all(|t| t.z == 10), "{globe:?}");
        // the flat map under zoom 15: the tracks at 12 (deck's 14, clamped), no platform yet
        let flat = take(realistic(ViewState { zoom: 14.9, ..STOCKHOLM_C }));
        assert!(!flat.is_empty() && flat.iter().all(|t| t.z == 12), "{flat:?}");
        // the station view: platform tiles within 4 km of the camera, those under the centre among them
        let close = take(realistic(STOCKHOLM_C));
        let platforms: Vec<TileIndex> = close.iter().copied().filter(|t| t.z == 15).collect();
        assert!(platforms.contains(&PLATFORMS_AT_C), "{close:?}");
        assert!(close.iter().all(|t| t.z == 12 || t.z == 15), "{close:?}");
        // (within 4 km of the camera: no tile's middle much further from the view's centre)
        let [x, y] = rustradar_scene::camera::lng_lat_to_world([STOCKHOLM_C.longitude, STOCKHOLM_C.latitude]);
        let metres_per_unit = rustradar_core::geo::EARTH_CIRCUMFERENCE_M * STOCKHOLM_C.latitude.to_radians().cos() / 512.0;
        for t in &platforms {
            let metres = (LocalMercator::tile(*t).to_world([0.5, 0.5]) - DVec2::new(x, y)).length() * metres_per_unit;
            assert!(metres < 5000.0, "{t:?} {metres} m out");
        }
    }

    /// On the globe (`ground-rails-globe`, zoom 11.6 over Stockholm C: deck's zoom 12 tiles, the
    /// fixtures'), the tracks are drawn from the same tiles the globe's way, far out a hairline:
    /// the pixels at the middles of the CPU's tracks change against the view without them.
    #[test]
    fn on_the_globe_the_tracks_are_hairlines() {
        let Some(gpu) = gpu() else { return };
        let view = ViewState { zoom: 11.6, pitch: 0.0, ..STOCKHOLM_C };
        let scene = realistic(view);
        let (with, without) = (shoot(&gpu, &scene, true), shoot(&gpu, &scene, false));
        with.save_png(&shots_dir().join("r9-globe.png")).expect("png");
        let rails = decode_rails(RAILS_AT_C, &fixture(RAIL_SOURCE, RAILS_AT_C), false, &Cancel::new()).unwrap().unwrap().0;
        let frame = ViewFrame::new(&view, SIZE, 1.0, 0.0);
        assert!(frame.viewport.is_globe());
        let tile = LocalMercator::tile(RAILS_AT_C);
        let (mut seen, mut changed) = (0, 0);
        for s in &rails.lines {
            let mid = [(f64::from(s.start[0]) + f64::from(s.end[0])) / 2.0, (f64::from(s.start[1]) + f64::from(s.end[1])) / 2.0];
            let [lon, lat] = rustradar_scene::camera::world_to_lng_lat(tile.to_world(mid).to_array());
            let [x, y, _] = frame.viewport.project([lon, lat, 0.0]);
            if !(2.0..1098.0).contains(&x) || !(2.0..718.0).contains(&y) {
                continue;
            }
            seen += 1;
            let (a, b) = (with.pixel(x as u32, y as u32), without.pixel(x as u32, y as u32));
            if (0..3).any(|c| a[c].abs_diff(b[c]) > 6) {
                changed += 1;
            }
        }
        eprintln!("{changed} of {seen} track middles changed");
        assert!(seen > 200 && f64::from(changed) > 0.7 * f64::from(seen), "{changed} of {seen}");
    }
}
