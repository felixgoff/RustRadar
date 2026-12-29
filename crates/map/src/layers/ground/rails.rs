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
//! On the 3D terrain (item G3; deck's `TerrainExtension`): the deepest tiles' tracks in 3D lie on it
//! as smooth lines, on straight bridges where there are any ([`Laid`]: one worker's job for both, so
//! that bed, sleepers and decks are at one height), and the trains and signals on them; the tracks,
//! their ballast, the far bridges and the platforms' lines (PathLayers) are draped into the terrain's
//! covers ([`crate::layers::Drape::Part`]); the platforms' areas (an extruded layer: deck's offset
//! mode) stand on it in the map pass, each vertex raised by the ground under it ([`Standing`], as the
//! buildings), through `vs_platform`'s ground attribute.
//!
//! Deviations, invisible: as the city ground's (the stencil clips where the tile's square is
//! seen at the ground, so a platform's top 0.6 m up is cut where the square's edge is seen, not
//! where the top crosses it; both tiles hold the platform, so it shows once and whole). On the 3D
//! terrain the standing platforms are not clipped (the stencil's square lies at sea level; deck
//! clips by position): a platform over a tile's edge is in both tiles and drawn the same twice.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use bytemuck::{Pod, Zeroable};
use rustradar_core::geo::Basemap;
use rustradar_scene::bridges::{self as deck, Bridges, Span, Structures};
use rustradar_scene::geom::path::LocalMercator;
use rustradar_scene::ground_rails::{self as scene, GroundLines, PlatformsTile};
use rustradar_scene::hillshade::terrain_surface;
use rustradar_scene::terrain::heights::{HeightGrid, Heights};
use rustradar_scene::tess::ground::explicit;
use rustradar_scene::track::{BoxVertex, Profile, Sleeper, Stands, TrackCell, TrackMesh, TrackVertex, sleeper_box};

pub use rustradar_scene::ground_rails::{PLATFORM_TILES, PLATFORMS_MIN_PIXELS, RAIL_TILES as RAIL_TILESET, RAILS_MIN_PIXELS, platform_lod};

use super::bridges::{self, BridgeStructures, TileBridges};
use super::city::DECKS;
use super::{GroundShader, LineMesh, LineWidth, Lines, load_textures};
use crate::frame::FrameSlot;
use crate::jobs::{Cancel, Job, JobPoll, Pool};
use crate::layers::vector_map::{CLIP_MARK, CLIP_RESET, CLIPPED, MAX_REQUESTS};
use crate::layers::terrain::ground::{Ground, StandBudget, Standing, lay_tracks};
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

/// A rail tile's passes, the ground's in explicit paints, and a deepest one's for the 3D terrain (for
/// the cache's budget).
pub struct Rails(pub GroundLines, pub Option<Arc<Railway>>);

impl ByteSize for Rails {
    fn byte_size(&self) -> usize {
        self.0.byte_size() + self.1.as_ref().map_or(0, |r| r.profile.byte_size() + r.stands.byte_size())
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
/// location 0, normal at 2, paint at 1; its base is in a buffer of its own ([`BASE_LAYOUT`]).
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
        Ok(lines) => {
            let mut lines = explicit_lines(lines);
            let deepest = flat && Some(f64::from(tile.z)) == RAIL_TILESET.max_zoom;
            let bridges = std::mem::take(&mut lines.structures.standing);
            let railway = deepest.then(|| Arc::new(Railway::new(&lines.track, bridges)));
            Ok(Some(Rails(lines, railway)))
        }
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
    /// The tracks and bridges on the 3D terrain, where they lie on it.
    pub laid: Option<Laid>,
    pub track: Option<TrackMeshes>,
}

/// A buffer with these `contents` (wgpu refuses an empty one).
fn buffer(device: &wgpu::Device, label: &str, contents: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    let mut padded = contents.to_vec();
    padded.resize(contents.len().max(16), 0);
    wgpu::util::DeviceExt::create_buffer_init(device, &wgpu::util::BufferInitDescriptor { label: Some(label), contents: &padded, usage })
}

/// What each of a track's vertices and each of its sleepers stands on.
type Bases = [wgpu::Buffer; 2];

fn base_buffers(device: &wgpu::Device, bases: [Vec<f32>; 2]) -> Bases {
    bases.map(|b| buffer(device, "what the track stands on", bytemuck::cast_slice(&b), wgpu::BufferUsages::VERTEX))
}

/// A tile's track in 3D on the GPU: the bed and rails, the sleepers, what each stands on off the 3D
/// terrain, the cells to pick what is near, and the beds' shadow for the light it was cast from.
pub struct TrackMeshes {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    bases: Bases,
    sleepers: wgpu::Buffer,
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
        let level: Vec<f32> = t.sections.iter().map(|s| s.base).collect();
        Some(TrackMeshes {
            vertices: buffer(device, "track", bytemuck::cast_slice(&t.vertices), wgpu::BufferUsages::VERTEX),
            indices: buffer(device, "track", bytemuck::cast_slice(&t.indices), wgpu::BufferUsages::INDEX),
            bases: base_buffers(device, t.stands().bases(&level, |_| false)),
            sleepers: buffer(device, "sleepers", bytemuck::cast_slice(&t.sleepers), wgpu::BufferUsages::VERTEX),
            cells: t.cells.clone(),
            outlines: t.outlines.clone(),
            metres_per_unit: t.metres_per_unit,
            shadow: None,
            near: Vec::new(),
        })
    }

    /// Picks the cells within [`TRACK_DRAWN_M`] of the camera (`camera` in common units, `scale`
    /// common units per metre) for `tile`, on `ground` so high at its lowest and highest, metres.
    fn pick_near(&mut self, tile: TileIndex, camera: [f64; 3], scale: f64, ground: [f64; 2]) {
        self.near.clear();
        self.near.extend((0..self.cells.len()).filter(|&i| metres_off(&self.cells[i], tile, camera, scale, ground) < TRACK_DRAWN_M));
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
}

/// How far off the camera a cell of `tile`'s track is at least, metres ([`TrackMeshes::pick_near`]).
fn metres_off(cell: &TrackCell, tile: TileIndex, camera: [f64; 3], scale: f64, [low, high]: [f64; 2]) -> f64 {
    let extent = 512.0 / f64::from(1u32 << tile.z);
    let x = (f64::from(tile.x) + f64::from(cell.centre[0])) * extent;
    let y = 512.0 - (f64::from(tile.y) + f64::from(cell.centre[1])) * extent;
    let level = ((x - camera[0]).hypot(y - camera[1]) / scale - f64::from(cell.radius_m)).max(0.0);
    let up = camera[2] / scale;
    level.hypot((up - high).max(low - up).max(0.0))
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
            laid: None,
            track: TrackMeshes::new(device, &l.track),
        }
    }
}

// ------------------------------------------------------------------ on the 3D terrain

/// A deepest tile's tracks and bridges for the 3D terrain, before the ground is known: made with the
/// tile.
pub struct Railway {
    profile: Arc<Profile>,
    stands: Stands,
    bridges: Bridges,
}

/// Another deepest tile's, and the ground last read for its tracks.
type Beside = (TileIndex, Arc<Railway>, Arc<Vec<f32>>);

/// How a tile's tracks lie, and on what.
#[derive(Default)]
struct Lie {
    /// How high each section of the tracks is, metres.
    heights: Arc<Vec<f32>>,
    /// The ground as last known, for where it is not drawn any more: at the tracks' samples, and at the
    /// places the bridges' decks were worked out from.
    read: Arc<Vec<f32>>,
    known: HashMap<[u64; 2], f64>,
    /// The other tiles its bridges go on in, kept as long.
    rest: Vec<Beside>,
    /// The terrain's tiles over all those places, down to its deepest, and the grids there; the rail tiles
    /// that would tell more and were not there.
    under: HashSet<TileIndex>,
    grids: Vec<Weak<HeightGrid>>,
    missing: HashSet<TileIndex>,
}

impl Lie {
    /// Whether no terrain has come under it since (it stays where some went).
    fn is_right(&self, ground: &Ground) -> bool {
        let known = |grid: &Arc<HeightGrid>| self.grids.iter().any(|g| std::ptr::eq(g.as_ptr(), Arc::as_ptr(grid)));
        ground.heights().into_iter().flat_map(Heights::grids).all(|(t, grid)| !self.under.contains(&t) || known(grid))
    }
}

/// What a tile's tracks and bridges are laid on: the terrain, and the deepest tiles there are, its own
/// first; and what of that was asked for ([`Lie`]).
struct Site<'a> {
    heights: &'a Heights,
    tiles: Vec<Beside>,
    known: RefCell<HashMap<[u64; 2], f64>>,
    under: RefCell<HashSet<TileIndex>>,
    used: RefCell<HashSet<usize>>,
    missing: RefCell<HashSet<TileIndex>>,
}

/// The tile that holds a place in units of `tile`.
fn holder(tile: TileIndex, place: [f64; 2]) -> TileIndex {
    TileIndex::new((f64::from(tile.x) + place[0]).floor() as u32, (f64::from(tile.y) + place[1]).floor() as u32, tile.z)
}

/// A place in units of `tile` in those of another.
fn seen_from(of: TileIndex, tile: TileIndex, [u, v]: [f64; 2]) -> [f64; 2] {
    [u + f64::from(tile.x) - f64::from(of.x), v + f64::from(tile.y) - f64::from(of.y)]
}

impl Site<'_> {
    /// The terrain's height at a place in units of `tile`, NaN where it is not drawn.
    fn terrain(&self, tile: TileIndex, place: [f64; 2]) -> f64 {
        let deepest = terrain_surface(&[]).max_zoom;
        let world = LocalMercator::tile(tile).to_world(place);
        let [u, v] = LocalMercator::tile(TileIndex::ROOT).from_world(world).map(|c| (c * f64::from(1u32 << deepest)).floor() as u32);
        let mut over = Some(TileIndex::new(u, v, deepest));
        while let Some(t) = over.filter(|t| self.under.borrow_mut().insert(*t)) {
            over = t.parent();
        }
        self.heights.at_world(world.to_array()).unwrap_or(f64::NAN)
    }

    /// Which of the tiles that is, where it is there.
    fn there(&self, tile: TileIndex) -> Option<usize> {
        let k = self.tiles.iter().position(|t| t.0 == tile);
        self.missing.borrow_mut().extend(k.is_none().then_some(tile));
        k
    }

    /// What a bridge stands on at a place in units of `tile`: the tracks on the ground there as the tile has
    /// them that holds it, so that the bridge is the same in every tile, else the terrain.
    fn under(&self, tile: TileIndex, place: [f64; 2]) -> f64 {
        let k = self.there(holder(tile, place)).or_else(|| self.there(tile)).unwrap_or(0);
        self.used.borrow_mut().insert(k);
        let (of, railway, read) = &self.tiles[k];
        let at = seen_from(*of, tile, place);
        let high = railway.profile.under(|p| self.terrain(*of, p), read, at).unwrap_or_else(|| self.terrain(*of, at));
        let key = LocalMercator::tile(tile).to_world(place).to_array().map(f64::to_bits);
        let mut known = self.known.borrow_mut();
        if high.is_nan() {
            return known.get(&key).copied().unwrap_or(high);
        }
        known.insert(key, high);
        high
    }

    /// The decks of the `k`th tile's bridges, the rest of those that its edge cuts out of the others.
    fn decks(&self, k: usize) -> Vec<Span> {
        let index = |t: TileIndex| deck::TileIndex { x: t.x, y: t.y, z: t.z };
        let others: Vec<usize> = (0..self.tiles.len()).filter(|&o| o != k).collect();
        let spans: Vec<_> = others.iter().map(|&o| (index(self.tiles[o].0), &self.tiles[o].1.bridges.spans)).collect();
        let (tile, railway, _) = &self.tiles[k];
        let (whole, used, lost) = railway.bridges.spans.whole(index(*tile), &spans);
        self.used.borrow_mut().extend(used.into_iter().map(|i| others[i]));
        self.missing.borrow_mut().extend(lost.into_iter().map(|p| holder(*tile, p)));
        whole.on(|p| self.under(*tile, p))
    }

    /// How high the first tile's tracks are where its edge cuts them, if they lead up to a bridge that starts
    /// past it: the tile there may have that alone.
    fn edge(&self) -> Vec<Option<f64>> {
        let (tile, railway, _) = &self.tiles[0];
        let mut decks: HashMap<usize, Vec<Span>> = HashMap::new();
        let edge = |place: [f64; 2]| {
            let k = self.there(holder(*tile, place.map(|c| c + (c - 0.5) * 1e-3)))?;
            let (of, beside, _) = &self.tiles[k];
            let (piece, along) = beside.profile.deck_at(seen_from(*of, *tile, place))?;
            self.used.borrow_mut().insert(k);
            Some(decks.entry(k).or_insert_with(|| self.decks(k))[piece].height(along))
        };
        railway.profile.cuts().map(edge).collect()
    }
}

impl Railway {
    fn new(track: &TrackMesh, bridges: Bridges) -> Self {
        Railway { profile: Arc::new(Profile::new(track, &bridges)), stands: track.stands(), bridges }
    }

    /// The tracks and bridges of `tile` on the terrain's `heights`, with the tiles `beside`, from how they
    /// lay: how the tracks lie, and the bridges' structures and their edging and lines.
    fn lay(self: &Arc<Self>, tile: TileIndex, heights: &Heights, was: &Lie, beside: &[Beside]) -> (Lie, Structures, [Vec<PathSegment>; 2]) {
        let known = RefCell::new(was.known.clone());
        let mut site = Site { heights, tiles: Vec::new(), known, under: RefCell::default(), used: RefCell::default(), missing: RefCell::default() };
        let read = Arc::new(self.profile.read(|p| site.terrain(tile, p), &was.read));
        site.tiles = std::iter::once((tile, Arc::clone(self), Arc::clone(&read))).chain(beside.iter().cloned()).collect();
        let decks = site.decks(0);
        let lie = self.profile.heights(&self.profile.smooth(&read), &decks, &site.edge());
        let (structures, lines) = self.bridges.on(tile, &decks, &|p| site.terrain(tile, p));
        let Site { tiles, known, under, used, missing, .. } = site;
        let under = under.into_inner();
        let lie = Lie {
            heights: Arc::new(lie),
            read,
            known: known.into_inner(),
            rest: used.into_inner().into_iter().filter(|&k| k > 0).map(|k| tiles[k].clone()).collect(),
            grids: heights.grids().filter(|(t, _)| under.contains(t)).map(|(_, grid)| Arc::downgrade(grid)).collect(),
            under,
            missing: missing.into_inner(),
        };
        (lie, structures, lines)
    }
}

/// A deepest tile's tracks and bridges lying on the 3D terrain.
pub struct Laid {
    railway: Arc<Railway>,
    lie: Option<Arc<Lie>>,
    /// The ground they were last found to lie right on ([`Ground::version`]).
    right_on: u64,
    drawn: Option<Lying>,
    /// Being laid by a worker.
    laying: Option<Job<(Lie, Lying)>>,
}

/// Tracks and bridges lying on the terrain, on the GPU: what the tracks stand on, the bridges'
/// structures, and their edging and lines.
struct Lying {
    bases: Bases,
    structures: Option<TileBridges>,
    lines: [LineMesh; 2],
}

impl Laid {
    fn new(railway: Arc<Railway>) -> Self {
        Laid { railway, lie: None, right_on: 0, drawn: None, laying: None }
    }

    /// Lays them again on `pool` where the ground under them came or changed, or a tile they want of those
    /// `beside` did (and hands them to the GPU there); they lie as they lay until that is in. Whether some
    /// is to come.
    fn lay_on(&mut self, device: &wgpu::Device, pool: &Pool, tile: TileIndex, ground: &Ground, beside: &[Beside]) -> bool {
        if let Some(mut job) = self.laying.take() {
            match job.poll() {
                JobPoll::Pending => {
                    self.laying = Some(job);
                    return true;
                }
                JobPoll::Done((lie, drawn)) => (self.lie, self.drawn) = (Some(Arc::new(lie)), Some(drawn)),
                JobPoll::Cancelled | JobPoll::Lost => {}
            }
        }
        let version = ground.version();
        let is_right = |lie: &Arc<Lie>| !beside.iter().any(|b| lie.missing.contains(&b.0)) && (self.right_on == version || lie.is_right(ground));
        if ground.is_none() || self.lie.as_ref().is_some_and(is_right) {
            self.right_on = version;
            return false;
        }
        let was = self.lie.clone().unwrap_or_default();
        let gone = was.rest.iter().filter(|r| !beside.iter().any(|b| b.0 == r.0));
        let beside: Vec<Beside> = beside.iter().chain(gone).filter(|b| b.0 != tile).cloned().collect();
        let (railway, ground, device) = (Arc::clone(&self.railway), ground.clone(), device.clone());
        self.laying = Some(pool.spawn(0.0, move |_| {
            let none = Heights::default();
            let (lie, structures, [edges, lines]) = railway.lay(tile, ground.heights().unwrap_or(&none), &was, &beside);
            let bases = railway.stands.bases(&lie.heights, |section| railway.profile.is_sunk(section));
            let lines = [LineMesh::new(&device, "bridge edges on the terrain", &edges), LineMesh::new(&device, "bridge lines on the terrain", &lines)];
            let drawn = Lying { bases: base_buffers(&device, bases), structures: bridges::upload(&device, &structures), lines };
            (lie, drawn)
        }));
        true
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
    lines: &'a Lines,
    structures: &'a BridgeStructures,
    width: LineWidth,
}

/// A tile's line passes and bridges in its frame.
fn draw_passes(pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, (slot, tile): (FrameSlot, TileIndex), m: &LineMeshes, p: &LinePipelines<'_>) {
    shader.draw_edged(pass, cx, p.lines, (slot, tile), [&m.edges, &m.lines], p.width);
    p.structures.draw_shadows(pass, cx, slot, m.structures.as_ref());
    let stands = if cx.scene.terrain.shown { m.laid.is_some() } else { m.structures.is_some() };
    if !stands && (!m.bridge_edges.is_empty() || !m.bridge_lines.is_empty()) {
        shader.begin(pass, &p.lines.whole, p.width);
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
    flat_lines: Lines,
    globe_lines: Lines,
    /// The bridges' structures.
    structures: BridgeStructures,
    /// The platforms standing and their lines, in [`SOLID`].
    platform_areas: wgpu::RenderPipeline,
    /// The platforms standing on the 3D terrain, unclipped (`NO_CULL`, item G3): the stencil's
    /// square lies at sea level.
    platform_areas_on_terrain: wgpu::RenderPipeline,
    platform_lines: Lines,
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
            flat_lines: shader.edged_lines(init, "ground-rails-flat", CLIPPED),
            globe_lines: shader.edged_lines(init, "ground-rails-globe", DrawState::SURFACE_NO_CULL),
            structures: BridgeStructures::new(init, "ground rails bridges", &shader),
            platform_areas: shader.platforms(init, "ground-platforms", SOLID),
            platform_areas_on_terrain: shader.platforms(init, "ground-platforms on the terrain", DrawState::NO_CULL),
            platform_lines: shader.edged_lines(init, "ground-platforms lines", SOLID),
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
        let terrain = cx.scene.terrain.shown;
        let tracks = || {
            self.rails_drawn.iter().filter_map(|&(slot, tile)| {
                let m = self.flat.get(tile)?;
                let t = m.track.as_ref().filter(|t| !t.near.is_empty())?;
                let bases = if terrain { &m.laid.as_ref()?.drawn.as_ref()?.bases } else { &t.bases };
                Some((slot, t, bases))
            })
        };
        if !terrain {
            for (slot, t, _) in tracks() {
                if let Some((_, shadow)) = &t.shadow {
                    self.track_shadows.draw(pass, cx, slot, &self.track_shadow_style, shadow);
                }
            }
        }
        self.shader.begin(pass, &self.track, RAILS_WIDTH);
        for (slot, t, [bases, _]) in tracks() {
            cx.bind_frame(pass, slot);
            pass.set_vertex_buffer(0, t.vertices.slice(..));
            pass.set_vertex_buffer(1, bases.slice(..));
            pass.set_index_buffer(t.indices.slice(..), wgpu::IndexFormat::Uint32);
            for &i in &t.near {
                let r = &t.cells[i].indices;
                if !r.is_empty() {
                    pass.draw_indexed(r.clone(), 0, 0..1);
                }
            }
        }
        self.shader.begin(pass, &self.sleepers, RAILS_WIDTH);
        for (slot, t, [_, bases]) in tracks() {
            cx.bind_frame(pass, slot);
            self.sleeper_box.bind(pass);
            pass.set_vertex_buffer(1, t.sleepers.slice(..));
            pass.set_vertex_buffer(2, bases.slice(..));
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
                lay_tracks(Vec::new());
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
        cx.update_tiles(rails, |gpu, _tile, Rails(l, railway)| LineMeshes { laid: railway.map(Laid::new), ..LineMeshes::new(&gpu.device, "ground rails", &l) });
        for (tile, _) in rails.visible() {
            self.rails_drawn.push((cx.tile_frame(tile, 0.0), tile));
        }
        // on the 3D terrain the tracks and bridges lie on it, and what stands on them learns where
        let terrain = cx.scene.terrain.shown;
        let lying = |t: TileIndex| rails.get(t)?.laid.as_ref().map(|l| (t, Arc::clone(&l.railway), l.lie.as_ref().map(|l| Arc::clone(&l.read)).unwrap_or_default()));
        let beside: Vec<Beside> = rails.cached().filter(|_| terrain).filter_map(lying).collect();
        let mut tracks = Vec::new();
        for &(_, tile) in &self.rails_drawn {
            let Some(m) = rails.get_mut(tile) else { continue };
            if !terrain {
                self.structures.shade(&cx.gpu.device, m.structures.as_mut());
            } else if let Some(laid) = &mut m.laid {
                self.unstood += usize::from(laid.lay_on(&cx.gpu.device, &cx.tiles.pool, tile, &cx.scene.stands_on, &beside));
                tracks.extend(laid.lie.as_ref().map(|lie| (tile, Arc::clone(&laid.railway.profile), Arc::clone(&lie.heights))));
            }
        }
        lay_tracks(tracks);
        // the 3D track close in on the flat map: the cells near the camera, and off the 3D terrain their
        // shadows for this light
        self.track_drawn = false;
        if flat {
            let viewport = &cx.view.viewport;
            let camera = viewport.camera_position.to_array();
            let scale = viewport.distance_scales.units_per_meter[2];
            let light = cx.scene.lights.key_direction;
            for &(_, tile) in &self.rails_drawn {
                let Some(t) = rails.get_mut(tile).and_then(|m| m.track.as_mut()) else { continue };
                t.pick_near(tile, camera, scale, cx.ground_under(tile));
                if t.near.is_empty() {
                    continue;
                }
                self.track_drawn = true;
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
                        draw_passes(pass, cx, shader, (slot, tile), m, &p);
                    }
                }
            }
            Shown::Flat => {
                let p = LinePipelines { lines: &self.flat_lines, structures: &self.structures, width: RAILS_WIDTH };
                for &(slot, tile) in self.rails_drawn.iter().filter(|(_, t)| cx.meets(*t)) {
                    let Some(m) = self.flat.get(tile).filter(|_| draped) else { continue };
                    self.clip.mark(pass, cx, slot);
                    draw_passes(pass, cx, shader, (slot, tile), m, &p);
                    self.clip.reset(pass, cx, slot);
                }
                for &(slot, tile) in self.rails_drawn.iter().filter(|_| standing) {
                    let Some(m) = self.flat.get(tile) else { continue };
                    if !cx.scene.terrain.shown {
                        self.structures.draw_flat(pass, cx, shader, (slot, tile), m.structures.as_ref(), [&m.bridge_edges, &m.bridge_lines], RAILS_WIDTH);
                    } else if let Some(Lying { structures, lines: [edges, lines], .. }) = m.laid.as_ref().and_then(|l| l.drawn.as_ref()) {
                        self.structures.draw_flat(pass, cx, shader, (slot, tile), structures.as_ref(), [edges, lines], RAILS_WIDTH);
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
                        draw_passes(pass, cx, shader, (slot, tile), &m.lines, &p);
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
    use std::sync::Mutex;

    use glam::DVec2;
    use rustradar_core::mvt;
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::bridges::metres_per_unit;
    use rustradar_scene::camera::ViewState;
    use rustradar_scene::ground::PLATFORM_M;
    use rustradar_scene::terrain::heights::GRID_SIDE;
    use rustradar_scene::track::{BED_M, SLEEPER_TOP_M, STANDARD_GAUGE_M, TrackBuilder};

    use super::*;
    use crate::frame::ViewFrame;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::io::{DirTiles, FetchResult, FnFetcher, TileFetcher};
    use crate::layers::terrain::mesh;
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
            assert!(lines.lines.iter().all(|s| id(s.color) == 35 && s.color[..3] == [236, 234, 237]), "tracks");
            assert!(lines.edges.iter().all(|s| id(s.color) == 38 && s.color[..3] == [186; 3]), "ballast");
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

    // ------------------------------------------------------------------ on the 3D terrain

    /// What each vertex and each sleeper of a tile's track stands on over `ground`.
    fn laid(tile: TileIndex, railway: &Arc<Railway>, ground: &Ground, beside: &[Beside]) -> [Vec<f32>; 2] {
        let (lie, ..) = railway.lay(tile, ground.heights().expect("some ground"), &Lie::default(), beside);
        railway.stands.bases(&lie.heights, |s| railway.profile.is_sunk(s))
    }

    /// The terrain of the fixtures under `tiles`, as it is drawn.
    fn terrain(source: &str, tiles: impl IntoIterator<Item = TileIndex>) -> Ground {
        let options = mesh::loader_options(&terrain_surface(&[]));
        let heights = |t: TileIndex| {
            let held = DirTiles::fixtures().read(source, t).expect("read")?;
            Some((t, mesh::decode(t, &held, &Cancel::new(), &options).expect("decoded").expect("a mesh").heights))
        };
        Ground::new(Heights::new(tiles.into_iter().filter_map(heights)))
    }

    /// The railways round Zermatt out of OpenFreeMap's tiles (OpenRailwayMap's are not among the
    /// fixtures), but those in tunnels and on bridges.
    fn zermatt() -> Vec<(TileIndex, TrackMesh)> {
        let tiles = (8544..=8546).flat_map(|x| (5822..=5827).map(move |y| TileIndex::new(x, y, 14)));
        let track = |t: TileIndex| {
            let bytes = DirTiles::fixtures().read(crate::io::OPENFREEMAP, t).expect("read")?;
            let mut b = TrackBuilder::new(metres_per_unit(deck::TileIndex { x: t.x, y: t.y, z: t.z }));
            for layer in mvt::layers_named(&bytes, &["transportation"]) {
                for f in layer.features() {
                    let p = f.json_properties();
                    if f.kind == mvt::GeomType::LineString && p.get("class").is_some_and(|c| c == "rail" || c == "transit") && !p.contains_key("brunnel") {
                        for line in f.lines() {
                            let path: Vec<[f64; 3]> = line.iter().map(|&(x, y)| [x / layer.extent, y / layer.extent, 0.0]).collect();
                            b.push(&path, STANDARD_GAUGE_M);
                        }
                    }
                }
            }
            Some((t, b.finish())).filter(|(_, t)| !t.is_empty())
        };
        tiles.filter_map(track).collect()
    }

    /// Of a tile's sleepers: how many the ballast bed over them hides, how many lie where the ground
    /// comes over their bed, and all of them; none where `ground` is not known.
    fn hidden_and_buried(tile: TileIndex, t: &TrackMesh, ground: &Ground) -> [usize; 3] {
        let [bases, sleepers] = laid(tile, &Arc::new(Railway::new(t, Bridges::default())), ground, &[]);
        // the bed's top as it is drawn: its triangles by the squares of a 200th of the tile they are in
        const CELLS: f32 = 200.0;
        let square = |p: [f32; 2]| p.map(|c| (c * CELLS).floor() as i32);
        let mut tops: std::collections::HashMap<[i32; 2], Vec<[[f32; 3]; 3]>> = Default::default();
        for k in t.indices.chunks_exact(3) {
            let corners = [k[0], k[1], k[2]].map(|i| (t.vertices[i as usize], bases[i as usize]));
            if corners.iter().all(|(v, _)| v.position[2] == BED_M as f32 && v.normal[2] == 1.0) {
                let at = corners.map(|(v, base)| [v.position[0], v.position[1], base + v.position[2]]);
                let [low, high] = [f32::min as fn(f32, f32) -> f32, f32::max].map(|f| square([0, 1].map(|i| at.iter().map(|p| p[i]).reduce(f).expect("three"))));
                (low[0]..=high[0]).flat_map(|i| (low[1]..=high[1]).map(move |j| [i, j])).for_each(|c| tops.entry(c).or_default().push(at));
            }
        }
        let mut out = [0; 3];
        for (s, base) in t.sleepers.iter().zip(sleepers) {
            let world = LocalMercator::tile(tile).to_world(s.at.map(f64::from));
            let Some(under) = ground.heights().and_then(|h| h.at_world(world.to_array())) else { continue };
            let [x, y] = s.at;
            let bed = tops.get(&square(s.at)).into_iter().flatten().filter_map(|&[a, b, c]| {
                let twice = |p: [f32; 3], q: [f32; 3]| (p[0] - x) * (q[1] - y) - (p[1] - y) * (q[0] - x);
                let w = [twice(b, c), twice(c, a), twice(a, b)];
                let all: f32 = w.iter().sum();
                (all != 0.0 && w.iter().all(|w| w / all >= 0.0)).then(|| (w[0] * a[2] + w[1] * b[2] + w[2] * c[2]) / all)
            });
            let bed = bed.fold(f32::NEG_INFINITY, f32::max);
            assert!(bed.is_finite(), "a sleeper off its bed");
            out[0] += usize::from(base + (SLEEPER_TOP_M as f32) < bed);
            out[1] += usize::from(under as f32 > bed);
            out[2] += 1;
        }
        out
    }

    /// On the steep and bumpy ground round Zermatt every sleeper shows on its bed, and the ground comes
    /// over next to none of it.
    #[test]
    fn on_bumpy_ground_every_sleeper_shows_on_its_bed_and_the_bed_on_the_ground() {
        let tracks = zermatt();
        let mut total = [0; 3];
        for z in 13..=16 {
            let under = tracks.iter().flat_map(|(t, _)| {
                let k = |c: u32| if z < 14 { c >> (14 - z)..(c >> (14 - z)) + 1 } else { c << (z - 14)..(c + 1) << (z - 14) };
                k(t.x).flat_map(move |x| k(t.y).map(move |y| TileIndex::new(x, y, z)))
            });
            let ground = terrain(crate::io::MAPTERHORN, under);
            for (tile, t) in &tracks {
                total = std::array::from_fn(|i| total[i] + hidden_and_buried(*tile, t, &ground)[i]);
            }
        }
        let [hidden, buried, sleepers] = total;
        eprintln!("of {sleepers} sleepers {hidden} are under the bed, and {buried} where the ground is over it");
        assert!(sleepers > 20_000, "{sleepers}");
        // (a few centimetres where two tracks run into each other on a slope)
        assert!(1000 * hidden < sleepers && 100 * buried < sleepers, "of {sleepers} sleepers {hidden} are under the bed, and {buried} where the ground is over it");
    }

    /// Close in over high ground the track is as near as over the sea: the camera's height over the ground
    /// counts, not over the sea.
    #[test]
    fn on_high_ground_the_track_is_as_near_as_by_the_sea() {
        let tile = zermatt().remove(0).0;
        let cell = TrackCell { centre: [0.5; 2], radius_m: 200.0, indices: 0..0, sleepers: 0..0 };
        let off = |high: f64| {
            let world = LocalMercator::tile(tile).to_world([0.5; 2]);
            let scale = 512.0 / (rustradar_core::geo::EARTH_CIRCUMFERENCE_M * 46f64.to_radians().cos());
            metres_off(&cell, tile, [world.x + 500.0 * scale, world.y, (high + 400.0) * scale], scale, [high - 50.0, high])
        };
        assert!((off(0.0) - 500.0).abs() < 1.0 && (off(1600.0) - 500.0).abs() < 1.0, "{} m by the sea, {} m on high ground", off(0.0), off(1600.0));
    }

    /// Stockholm's rail tiles, two of them beside the first, and their tracks.
    const STOCKHOLM: [TileIndex; 3] = [RAILS_AT_C, TileIndex::new(2253, 1203, 12), TileIndex::new(2254, 1204, 12)];

    fn stockholm() -> [Rails; 3] {
        STOCKHOLM.map(|t| decode_rails(t, &fixture(RAIL_SOURCE, t), true, &Cancel::new()).unwrap().expect("tracks"))
    }

    /// Bumps a few metres high under them.
    fn bumps() -> Ground {
        let under = STOCKHOLM.iter().flat_map(|t| (0..64).map(|k| TileIndex::new(t.x * 8 + k % 8, t.y * 8 + k / 8, 15)));
        Ground::new(Heights::new(under.map(|t| {
            let at = move |u: f64, v: f64| {
                let [x, y] = [(f64::from(t.x) + u) * 620.0, (f64::from(t.y) + v) * 620.0];
                40.0 + (x / 7.0).sin() * (y / 9.0).cos() + 1.5 * ((x + y) / 23.0).sin() + 3.0 * (x / 90.0).cos() * (y / 110.0).sin()
            };
            (t, Arc::new(HeightGrid::from_fn(GRID_SIDE, at)))
        })))
    }

    /// Those beside the `i`th.
    fn beside(tiles: &[Rails; 3], i: usize) -> Vec<Beside> {
        (0..3).filter(|&k| k != i).map(|k| (STOCKHOLM[k], tiles[k].1.clone().expect("a deepest tile's"), Arc::default())).collect()
    }

    /// Two tiles meet at one height where a track crosses the edge between them, on their own ground and
    /// on bumps a few metres high.
    #[test]
    fn tracks_meet_at_one_height_at_a_tile_s_edge() {
        let tiles = stockholm();
        for ground in [terrain(crate::io::TERRARIUM, STOCKHOLM), bumps()] {
            // the places on the bed's edges where it crosses a tile's, in units of the first tile
            let on_edge = |i: usize, [p, q]: [f32; 2]| {
                let Rails(lines, railway) = &tiles[i];
                let [bases, _] = laid(STOCKHOLM[i], railway.as_ref().expect("a deepest tile's"), &ground, &beside(&tiles, i));
                let shift = [STOCKHOLM[i].x as f32 - STOCKHOLM[0].x as f32, STOCKHOLM[i].y as f32 - STOCKHOLM[0].y as f32];
                let at = move |v: &TrackVertex| [v.position[0] + shift[0], v.position[1] + shift[1]];
                let near = move |[u, v]: [f32; 2]| if p.is_nan() { (v - q).abs() < 6e-4 } else { (u - p).abs() < 6e-4 };
                let tops = lines.track.vertices.iter().zip(bases).filter(|(v, _)| v.normal[2] == 1.0 && v.position[2] == BED_M as f32);
                tops.map(move |(v, base)| (at(v), base)).filter(move |(at, _)| near(*at)).collect::<Vec<_>>()
            };
            for (other, edge) in [(1, [f32::NAN, 0.0]), (2, [1.0, f32::NAN])] {
                let (here, there) = (on_edge(0, edge), on_edge(other, edge));
                let mut met = 0;
                for (at, base) in &here {
                    for (_, other) in there.iter().filter(|(p, _)| (p[0] - at[0]).hypot(p[1] - at[1]) < 1e-6) {
                        assert!((base - other).abs() < 0.01, "{base} m and {other} m at {at:?}");
                        met += 1;
                    }
                }
                assert!(met >= 4, "{met} of {} places on the edge to {:?}", here.len(), STOCKHOLM[other]);
            }
        }
    }

    /// On a bridge the track in 3D lies on the deck, where the flat track is painted on it, and leads off it
    /// without a step.
    #[test]
    fn on_a_bridge_the_track_lies_on_its_deck() {
        let (tiles, ground) = (stockholm(), bumps());
        let railway = tiles[0].1.as_ref().expect("a deepest tile's");
        let (lie, _, [_, painted]) = railway.lay(RAILS_AT_C, ground.heights().expect("bumps"), &Lie::default(), &beside(&tiles, 0));
        let (mut up, mut low) = (Vec::new(), Vec::new());
        for s in &painted {
            // (its middle: at a switch on a bridge two lines have one end)
            let [a, b] = [s.start, s.end].map(|p| p.map(f64::from));
            let [u, v, deck] = std::array::from_fn(|i| (a[i] + b[i]) / 2.0);
            let way = DVec2::new(b[0] - a[0], b[1] - a[1]).normalize_or_zero().to_array();
            let Some(track) = railway.profile.at(&lie.heights, [u, v], Some(way)) else { continue };
            let world = LocalMercator::tile(RAILS_AT_C).to_world([u, v]);
            let Some(ground) = ground.heights().and_then(|h| h.at_world(world.to_array())) else { continue };
            if track > ground + 4.0 { &mut up } else { &mut low }.push((track - deck).abs());
        }
        let most = |off: &[f64]| off.iter().copied().fold(0.0, f64::max);
        // (on the ground up to one the bed covers what is between two sections)
        assert!(up.len() > 100 && most(&up) < 0.02 && most(&low) < BED_M, "{} pieces high up, the track {} m off them, {} m by the ground", up.len(), most(&up), most(&low));
        // (no step along any line, from the ground up to a deck and on)
        let sections = &tiles[0].0.track.sections;
        let steps = tiles[0].0.track.lines.iter().flat_map(|l| l.clone().zip(l.start + 1..l.end)).map(|(i, j)| (lie.heights[j] - lie.heights[i]).abs() / (sections[j].along - sections[i].along).max(1.0));
        assert!(steps.clone().all(|s| s < 0.5), "{:?}", steps.fold(0.0, f32::max));
    }

    /// Where a bridge begins no track that leads up to it ends under the ground.
    #[test]
    fn no_track_ends_under_the_ground_where_its_bridge_begins() {
        let (tiles, ground) = (stockholm(), bumps());
        let heights = ground.heights().expect("bumps");
        let mut over = Vec::new();
        for (i, Rails(lines, railway)) in tiles.iter().enumerate() {
            let (railway, track) = (railway.as_ref().expect("a deepest tile's"), &lines.track);
            let (lie, ..) = railway.lay(STOCKHOLM[i], heights, &Lie::default(), &beside(&tiles, i));
            // the ends of the lines on the ground, and of those on bridges
            let place = |k: usize| DVec2::from(track.sections[k].at.map(f64::from));
            let (sunk, raised): (Vec<_>, Vec<_>) = track.lines.iter().flat_map(|l| [l.start, l.end - 1]).partition(|&k| railway.profile.is_sunk(k));
            let meets = |k: &usize| raised.iter().any(|&r| place(r).distance(place(*k)) * track.metres_per_unit < 0.5);
            let under = |k: usize| heights.at_world(LocalMercator::tile(STOCKHOLM[i]).to_world(place(k).to_array()).to_array());
            over.extend(sunk.into_iter().filter(meets).filter_map(|k| Some(f64::from(lie.heights[k]) - under(k)?)));
        }
        let low: Vec<_> = over.iter().filter(|&&o| o < -0.01).collect();
        assert!(over.len() > 70 && low.is_empty(), "of {} tracks up to a bridge these end under the ground: {low:.2?} m", over.len());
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
    /// nearer) change, the tracks a little lighter than it; the pixels on the platforms' tops (the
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
        // the tracks and their ballast, in one colour but for the sleepers, a little lighter (and but where a
        // road's bridge hides them)
        assert!(track.len() > 1000 && share(&track) > 0.9, "tracks");
        assert!(ballast.len() > 500 && share(&ballast) > 0.88, "ballast");
        assert!((0.0..20.0).contains(&(luma(t) - luma(b))), "the ballast {b:?} against the tracks {t:?}");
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
