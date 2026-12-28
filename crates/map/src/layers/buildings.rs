//! Plain buildings on the dark and satellite maps (item B7; doc 01 §9.3; doc 04 §7.1, §7.6, §13;
//! row 7 of doc 03 §3): OpenFreeMap's buildings as today's app draws them through `BuildingLayer`
//! (`building-layer.ts`, `cityBuildingLayer`, G:1039-1092), extruded and lit at every level of
//! detail, with their shadows on the ground. The tessellation is `rustradar_scene::tess::buildings`; the
//! realistic map's buildings (façades, roofs, foot shade) are items R4–R6.
//!
//! What today's app does, and so this layer:
//! - **When.** With the *buildings* setting on, on the dark and satellite maps, once the TileJSON
//!   has given the tile URL, whenever the camera is under the clouds: on the globe too (the old app
//!   drew them on the flat map only, zoom > 12, G:2694), dissolving away as the camera climbs above
//!   the clouds (`tess::presence`, by its height above the ground, not the zoom).
//!   The scene builder sets [`Input::shown`] from the setting (`app::scene_builder::base`); this
//!   layer works out the projection and the basemap. When it stops drawing it drops its tiles and
//!   their shadows, as deck finalizes a layer that leaves the list.
//! - **Tiles** by their distance from the camera (`LodMVTLayer`): [`BuildingSelect`], a
//!   [`LodSelect`] reaching as far as the view calls for (`tess::lod_for`: 25 km close in, up to
//!   60 km from far up, the nearest `tess::MAX_TILES` tiles; far tiles' outlines simplified within
//!   2 m, `tess::far_polygons`), over `tess::plain_lod()` (levels 13 and 14, bias 0.5: OpenFreeMap's zooms,
//!   [`tess::SOURCE_ZOOMS`]; the old app also asked for a zoom 16 these maps have no source for,
//!   and drew nothing close in) with the look-ahead while zooming, 8 requests at once, refined by `keepCoarserUntilIn`
//!   ([`Refinement::KeepCoarserUntilIn`]: a coarser tile is drawn in place of finer ones until they
//!   are all in, never with them, and stays for a finer one that came back empty). Tiles are
//!   decoded on the worker pool and drawn in deck's order, coarse to fine ([`TileSet::visible`]).
//! - **Each tile**, far (zoom 13) or near (zoom 14) alike, so a switch of level changes only the
//!   footprints' detail (the old app laid its far tiles flat and unlit): first its shadows on the ground (`-shadow`, a
//!   SolidPolygonLayer in `SHADOW_COLOR` `[4,8,16]` at the sun's alpha, with the `SHADOW` draw state
//!   of the stencil rule: a pixel is darkened once per frame, whichever shadow comes first), then
//!   its buildings extruded and lit in `BUILDING_COLOR` with `BUILDING_MATERIAL` ([`MATERIAL`]:
//!   ambient 0.42, diffuse 0.6, shininess 16, specular `[60,66,80]`) by the scene's lights
//!   ([`PrepareCx::set_lights`]; the scene builder aims the key light at the sun over buildings,
//!   G:2723), per vertex (SolidPolygonLayer's Gouraud shading). Buildings are drawn with `NO_CULL`
//!   (depth tested and written), shadows depth tested but not written, so buildings drawn before
//!   hide later tiles' shadows behind them, and a tile's own shadows are under its buildings.
//! - **Clipped to the tile's square** (MVTLayer's `ClipExtension` on the flat map, by fragment:
//!   SolidPolygonLayer has no `instancePositions`): a fragment of a building whose position on the
//!   map, straight down, lies outside its tile's square is discarded, so a building on a tile's edge
//!   is cut by an upright plane there and each tile draws its own part. The shadows are not clipped
//!   (deck adds the extension to the buildings' sublayer only): a shadow reaches into the next tile.
//!   Here the clip is a test in the buildings' fragment shader ([`SHADER`]: `mesh.wgsl`'s lighting
//!   with an entry of this layer's own), as deck's, on the fragment's tile units.
//! - **Shadows** (doc 04 §7.6): cast per tile with the sun held until it has moved a quarter of a
//!   degree (`tess::ShadowSun`, at the feed clock: `shadowSun(motion.now())`), the sun taken at the
//!   tile's middle. A new tile gets its shadows at once; when the sun has moved, tiles on screen are
//!   recast within [`tess::RECAST_BUDGET_MS`] of main-thread time a frame (at least one a frame),
//!   the rest keeping their old shadows meanwhile (`renderLayers`' recasting budget). The layer is
//!   [`Layer::pending`] while any is left to recast, so a shot waits for them.
//!
//! - **Crossfade** ([`LodFade`]): as tiles refine, a tile coming in dissolves in over
//!   [`LOD_FADE`] while the one it replaces dissolves out through the complementary screen-door
//!   band (each frame's `pad`, the shader's `lod_dissolved`), so no pixel shows both and nothing
//!   pops; the layer is pending meanwhile. The bands are narrowed to the share of a tile that
//!   stands in the view (`tess::tile_presence`: the camera's height, and the tile thinning away
//!   over the last part of the reach), so nothing pops above the clouds or at the reach's edge.
//!   Shadows are cast out to `tess::SHADOW_REACH_M`, their alpha fading with
//!   `tess::shadow_presence` (each tile's own fill style).
//! - **On the 3D terrain** (item Z3, `terrain::ground`; deck's `TerrainExtension`): a near tile's
//!   buildings stand on the ground vertex by vertex (an extruded layer is *offset*: each vertex is
//!   raised by the ground under it), through a vertex buffer of the ground's heights under them
//!   ([`Standing`]). The worker that decodes a tile stands it too ([`stood`]), so it comes in
//!   standing; where the terrain tiles under it change, a worker works its heights out again and it
//!   stands as it stood until they are in. The shadows are draped into the terrain's covers.
//!
//! How it is checked: V4 draws its buildings; V5 for the lit faces and the shadows (each darkens
//! the land or the water exactly once); the far tiles at zoom 12.1; the cut at a tile's square;
//! the recast as the sun moves.
//!
//! Deviation, invisible: the walls are vertices of their own, not deck's instanced quads (the
//! same triangles, lit at the same corners). The clip is per pixel, as deck's discard is (aliased,
//! where the vector map's stencil clip is antialiased).

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytemuck::Zeroable;
use rustradar_core::geo::Basemap;
use rustradar_scene::lod::TILE_SIZE;
use rustradar_scene::tess::buildings::{self as tess, BuildingTile, BuildingVertex, Footprints, ShadowSun, TileShadows};

use rustradar_scene::camera::Viewport;
use rustradar_scene::lod::Selection;

use super::{ByteSize, DrawCx, Init, Layer, LodSelect, Pass, PrepareCx, Refinement, Select, Source, TileIndex, TileSet, TileSetOptions};
use crate::frame::{FrameSlot, ViewFrame};
use crate::gpu::Gpu;
use crate::io;
use crate::layers::terrain::ground::{Ground, Standing};
use crate::jobs::Cancel;
use crate::pipelines::fill::{self, Fill};
use crate::pipelines::mesh::{self, LightRig, LightsUniform, Material, StyleUniform};
use crate::pipelines::{Desc, build, shadow};
use crate::shaders;
use crate::state::DrawState;

/// What the scene builder hands this layer (`SceneInput`'s field of the same name).
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// The *buildings* setting (G:2694). Off in a scene made with `SceneInput::new`; the layer also
    /// draws only on the flat map and not on the realistic map (items R4–R6).
    pub shown: bool,
}

impl Input {
    /// Buildings drawn.
    pub const SHOWN: Input = Input { shown: true };
}

/// `BUILDING_MATERIAL` (G:972-977).
pub const MATERIAL: Material = Material {
    ambient: tess::BUILDING_AMBIENT,
    diffuse: tess::BUILDING_DIFFUSE,
    shininess: tess::BUILDING_SHININESS,
    specular_color: tess::BUILDING_SPECULAR,
    unlit: false,
};

/// The buildings' colour as deck's `getFillColor`, opaque.
pub const COLOR: [u8; 4] = [tess::BUILDING_COLOR[0], tess::BUILDING_COLOR[1], tess::BUILDING_COLOR[2], 255];

/// The buildings' shader: `mesh.wgsl` (its lights, style and `shade`) with this layer's entry, a
/// vertex of position and normal lit per vertex as `vs_local` does, and the tile's square clip.
pub const SHADER: &str = concat!(
    include_str!("../shaders/mesh.wgsl"),
    r#"
// ---- the plain buildings (layers/buildings.rs) ----

// `tess::buildings::BuildingVertex`: (u, v) tile units (v south) and metres up; the normal east,
// north, up; and from a buffer of its own the 3D terrain's height under it, metres (Z3).
struct BuildingVertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) ground: f32,
}

struct BuildingVaryings {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    // the tile units, for the clip
    @location(1) tile: vec2<f32>,
}

// deck's SolidPolygonLayer in the style's colour, lit per vertex as `vs_local` (an unlit style
// gives the colour as it is: the far tiles' flat footprints).
@vertex
fn vs_building(v: BuildingVertex) -> BuildingVaryings {
    // standing on the 3D terrain (Z3: deck's offset mode, each vertex by the ground under it)
    let p = project_local(v.position + vec3<f32>(0.0, 0.0, v.ground));
    let normal = unit(local_basis(v.position.xy) * v.normal);
    var out: BuildingVaryings;
    out.clip = p.clip;
    out.color = vec4<f32>(shade(lights, style, style.color.rgb, globals.camera_render, p.rel, normal, lights.key_render), style.color.a * style.opacity);
    out.tile = v.position.xy;
    return out;
}

// deck's ClipExtension by fragment (`clip_isInBounds`, bounds [0, 0, 1, 1] in tile units): the
// map's x within [west, east), y within [south, north), so u in [0, 1) and v (south) in (0, 1].
@fragment
fn fs_building(in: BuildingVaryings) -> @location(0) vec4<f32> {
    if (in.tile.x < 0.0 || in.tile.x >= 1.0 || in.tile.y <= 0.0 || in.tile.y > 1.0 || lod_dissolved(in.clip.xy)) {
        discard;
    }
    return in.color;
}
"#
);

/// The vertex buffer layout of [`BuildingVertex`]: position and normal at locations 0 and 1.
pub const VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<BuildingVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
};

/// Vertex buffer 1: the 3D terrain's height under each vertex ([`Standing`], item Z3), location 2.
pub const GROUND_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<f32>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![2 => Float32],
};

impl ByteSize for BuildingTile {
    fn byte_size(&self) -> usize {
        BuildingTile::byte_size(self)
    }
}

/// A decoded tile, standing.
impl<D: ByteSize> ByteSize for (D, Standing) {
    fn byte_size(&self) -> usize {
        self.0.byte_size()
    }
}

/// The vertices at `places` (`(u, v, metres)`) in `tile` standing on `ground`, its layer's of this
/// frame: worked out where the tile is decoded, on the worker pool.
pub fn stood(gpu: &Gpu, ground: &Mutex<Ground>, tile: TileIndex, places: impl Iterator<Item = [f32; 3]>) -> Standing {
    let ground = ground.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let mut standing = Standing::new(&gpu.device, &places.collect::<Vec<_>>(), |&at| at);
    standing.stand(&gpu.queue, tile, &ground);
    standing
}

/// A tile on the GPU: its buildings, and its footprints (for its shadows, recast on the CPU as the
/// sun moves).
pub struct TileMeshes {
    /// Standing and lit (zoom ≥ 14), or flat and unlit.
    pub extruded: bool,
    pub mesh: fill::Mesh<BuildingVertex>,
    pub footprints: Footprints,
    /// The 3D terrain's height under each vertex (item Z3; a far tile's stays at the sea: it is
    /// draped).
    pub standing: Standing,
    /// Which upload made it (a tile loaded again is a new one: its shadows are cast anew).
    serial: u64,
    /// How high it stands and how far out of the tile it reaches, metres.
    extent: [f64; 2],
}

/// The upload step, on the main thread.
pub fn upload(device: &wgpu::Device, tile: TileIndex, (decoded, standing): (BuildingTile, Standing), serial: u64) -> TileMeshes {
    TileMeshes {
        extent: extent(tile, decoded.vertices.iter().map(|v| v.position)),
        extruded: decoded.extruded,
        mesh: fill::Mesh::new(device, "buildings", &decoded.vertices, &decoded.indices),
        standing,
        footprints: decoded.footprints,
        serial,
    }
}

/// The decode step, on the worker pool (`None` for a tile with no buildings).
pub fn decode(tile: TileIndex, bytes: &[u8], cancel: &Cancel) -> Result<Option<BuildingTile>, String> {
    match tess::tessellate(tile, bytes, tess::CITY_CLOSE_ZOOM, &|| cancel.is_cancelled()) {
        Ok(decoded) if decoded.is_empty() => Ok(None),
        Ok(decoded) => Ok(Some(decoded)),
        Err(tess::Cancelled) => Err("cancelled".into()),
    }
}

/// A tile's shadows as the fill pipeline draws them: `positions` on the ground in tile units, each
/// vertex in [`tess::shadow_color`].
pub fn shadow_vertices(shadows: &TileShadows) -> Vec<fill::Vertex> {
    let color = tess::shadow_color(shadows.alpha, tess::SHADOW_STRENGTH);
    shadows.positions.chunks_exact(2).map(|p| fill::Vertex { position: [p[0], p[1], 0.0], color }).collect()
}

/// The buildings' tile selection (both maps'): `LodSelect` over a LOD reaching as far as the view
/// calls for (`tess::lod_for`: farther the farther the camera is), nothing once the camera is too
/// far above the clouds, and only the nearest `tess::MAX_TILES` tiles.
pub struct BuildingSelect(pub LodSelect);

impl BuildingSelect {
    pub fn new(lod: rustradar_scene::lod::Lod) -> Self {
        BuildingSelect(LodSelect::new(lod, TILE_SIZE).reaching(tess::TALLEST_M))
    }
}

impl Select for BuildingSelect {
    fn select(&mut self, viewport: &Viewport, ground: &Ground, cached: &dyn Fn(TileIndex) -> bool) -> Selection {
        let Some(lod) = tess::lod_for(&self.0.lod, viewport) else { return Selection::default() };
        self.0.lod = lod;
        let mut selection = self.0.select(viewport, ground, cached);
        tess::keep_nearest(viewport, &mut selection.tiles, tess::MAX_TILES);
        selection
    }

    fn is_ahead(&self, tile: TileIndex) -> bool {
        self.0.is_ahead(tile)
    }

    fn round(&self) -> &[TileIndex] {
        self.0.round()
    }

    fn min_zoom(&self) -> u32 {
        self.0.min_zoom()
    }
}

/// How long a tile takes to dissolve in, or out, when the level of detail changes.
pub const LOD_FADE: Duration = Duration::from_millis(300);

/// A tile's dissolve band for its frame (`Frame::pad`, read by the shaders' `lod_dissolved`): it
/// draws the pixels whose screen-door threshold lies in `[lo, hi)`.
pub type Band = [f32; 2];

/// Fully drawn.
pub const WHOLE: Band = [0.0, 2.0];

/// The buildings' crossfade between levels of detail: a tile that starts to be drawn dissolves
/// in over [`LOD_FADE`] and the one it replaces (a coarser parent, finer children, one that fell
/// out of the selection) dissolves out over the same time while it is still cached, through
/// complementary screen-door bands, so the switch shows no pop and no pixel is drawn by both.
#[derive(Debug, Default)]
pub struct LodFade {
    /// Each tile drawn or dissolving out: since when, and whether it is leaving.
    tiles: HashMap<TileIndex, (Instant, bool)>,
    /// Whether any tile is mid-fade.
    busy: bool,
}

impl LodFade {
    /// This frame's draws: `visible` (in draw order) with their bands, after the tiles leaving
    /// that `cached` still holds. `now` is the frame's clock.
    pub fn update(&mut self, now: Instant, visible: &[TileIndex], cached: impl Fn(TileIndex) -> bool) -> Vec<(TileIndex, Band)> {
        let progress = |since: Instant| (now.saturating_duration_since(since).as_secs_f32() / LOD_FADE.as_secs_f32()).min(1.0);
        let back = |p: f32| now.checked_sub(LOD_FADE.mul_f32(p)).unwrap_or(now);
        let mut out = Vec::with_capacity(visible.len());
        // leaving: each continues from where it stood
        self.tiles.retain(|tile, (since, leaving)| {
            if visible.contains(tile) {
                return true;
            }
            if !*leaving {
                *since = back(1.0 - progress(*since));
                *leaving = true;
            }
            let p = progress(*since);
            if p >= 1.0 || !cached(*tile) {
                return false;
            }
            out.push((*tile, [p, 2.0]));
            true
        });
        self.busy = !out.is_empty();
        for &tile in visible {
            let (since, leaving) = self.tiles.entry(tile).or_insert((now, false));
            if *leaving {
                *since = back(1.0 - progress(*since));
                *leaving = false;
            }
            let p = progress(*since);
            self.busy |= p < 1.0;
            out.push((tile, if p < 1.0 { [0.0, p] } else { WHOLE }));
        }
        out
    }

    /// Whether a tile is still dissolving in or out (the picture changes by itself).
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Forgets every tile (the layer stopped drawing).
    pub fn clear(&mut self) {
        self.tiles.clear();
        self.busy = false;
    }
}

/// How high the buildings of a tile's `vertices` stand and how far out of it they reach, metres.
pub fn extent(tile: TileIndex, vertices: impl Iterator<Item = [f32; 3]>) -> [f64; 2] {
    let [tall, out] = vertices.fold([0f32; 2], |[tall, out], [u, v, h]| [tall.max(h), out.max(-u).max(u - 1.0).max(-v).max(v - 1.0)]);
    let [_, lat] = rustradar_scene::tiles::osm_tile_to_lng_lat(0.0, f64::from(tile.y) + 0.5, tile.z);
    // (a hundredth more: the tile's middle stands for all its latitudes)
    [f64::from(tall), f64::from(out) * 1.01 * 40_075_016.686 * lat.to_radians().cos() / 2f64.powi(tile.z as i32)]
}

/// `tile`'s frame with its dissolve `band`.
/// It is narrowed to the share of the tile that stands in this view (`tess::tile_presence`: none
/// high above the clouds, thinning away at the edge of the buildings' reach), so a tile dissolves
/// away there instead of popping out; the shadows' alpha follows its top (`pad.y`, at most 1).
/// With whether all of it is drawn (`lod_dissolved` leaves nothing out).
pub fn faded_frame(cx: &mut PrepareCx<'_>, tile: TileIndex, band: Band) -> (FrameSlot, bool) {
    let mut frame = cx.view.tile(tile, 0.0);
    let stands = tess::tile_presence(&cx.view.viewport, tile) as f32;
    frame.pad = [band[0], band[1].min(stands)];
    (cx.frames.push(&frame), frame.pad[0] <= 0.0 && frame.pad[1] >= 1.0)
}

/// `tile`'s frame for its shadows on the realistic map (`overlay.wgsl` reads their strength,
/// `tess::shadow_presence`, from `pad.y`).
pub fn shadow_frame(cx: &mut PrepareCx<'_>, tile: TileIndex) -> FrameSlot {
    let mut frame = cx.view.tile(tile, 0.0);
    frame.pad = [0.0, tess::shadow_presence(&cx.view.viewport, tile) as f32];
    cx.frames.push(&frame)
}

/// A tile's shadows under one sun.
struct Cast {
    /// The upload whose footprints cast them.
    serial: u64,
    sun: [f64; 3],
    /// `None` when they cast none (the sun too low, nothing tall).
    mesh: Option<fill::Mesh<fill::Vertex>>,
    /// Their alpha this frame (`tess::shadow_presence`), as last written to `style`.
    alpha: f32,
    style: fill::Style,
}

/// The buildings' pipeline: [`SHADER`]'s entry with a draw state, and its lights buffer (group 2:
/// the lights and a [`StyleUniform`], as the mesh pipeline's).
pub struct BuildingPipeline {
    pipeline: wgpu::RenderPipeline,
    group_layout: wgpu::BindGroupLayout,
    lights: wgpu::Buffer,
}

/// One draw style of a [`BuildingPipeline`].
pub struct Style {
    group: wgpu::BindGroup,
}

impl BuildingPipeline {
    pub fn new(init: &Init<'_>, label: &str, state: DrawState) -> Self {
        let device = &init.gpu.device;
        let uniform = |binding, size: usize| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(size as u64),
            },
            count: None,
        };
        let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("building lights and style"),
            entries: &[uniform(0, size_of::<LightsUniform>()), uniform(1, size_of::<StyleUniform>())],
        });
        let lights = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("building lights"),
                contents: bytemuck::bytes_of(&LightsUniform::zeroed()),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        let module = shaders::module(device, label, SHADER);
        let pipeline = build(
            init,
            &Desc {
                label,
                module: &module,
                vertex_entry: "vs_building",
                fragment_entry: "fs_building",
                buffers: &[Some(VERTEX_LAYOUT), Some(GROUND_LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleList,
                state,
                groups: &[&group_layout],
            },
        );
        BuildingPipeline { pipeline, group_layout, lights }
    }

    /// This frame's lights (every frame: the render frame turns with the camera).
    pub fn set_lights(&self, queue: &wgpu::Queue, rig: &LightRig, view: &ViewFrame) {
        queue.write_buffer(&self.lights, 0, bytemuck::bytes_of(&LightsUniform::new(rig, view)));
    }

    /// A style: `material` with the fill colour `color`.
    pub fn style(&self, device: &wgpu::Device, material: &Material, color: [u8; 4]) -> Style {
        let buffer = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("building style"),
                contents: bytemuck::bytes_of(&StyleUniform::new(material, 1.0, color)),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("building lights and style"),
            layout: &self.group_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.lights.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: buffer.as_entire_binding() },
            ],
        });
        Style { group }
    }

    /// Draws `mesh` in the tile frame `frame` with `style`, standing on the ground `standing`
    /// says is under its vertices.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, frame: FrameSlot, style: &Style, mesh: &fill::Mesh<BuildingVertex>, standing: &Standing) {
        if mesh.index_count() == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(mesh::STYLE_GROUP, &style.group, &[]);
        cx.bind_frame(pass, frame);
        standing.bind(pass, 1);
        mesh.draw(pass);
    }
}

/// Row 7: `buildings-city` (dark and satellite).
pub struct Buildings {
    tiles: TileSet<(BuildingTile, Standing), TileMeshes>,
    /// This frame's ground, for the workers ([`stood`]).
    ground: Arc<Mutex<Ground>>,
    pipeline: BuildingPipeline,
    /// Every tile: lit in `BUILDING_COLOR` with [`MATERIAL`].
    lit: Style,
    shadows: Fill,
    /// The sun the shadows are cast with.
    sun: ShadowSun,
    /// Each tile's shadows, by tile (deck's `shadowCache`, by content).
    casts: HashMap<TileIndex, Cast>,
    /// The last upload's number.
    serial: u64,
    /// Whether this frame draws.
    shown: bool,
    /// Tiles on screen left with shadows of an older sun this frame.
    stale: usize,
    /// Tiles on screen standing on an older ground until a worker has their heights on this one (Z3).
    unstood: usize,
    /// This frame's tiles in draw order, each with its frame
    /// (and whether its buildings are in view: its shadows are draped whatever the view).
    drawn: Vec<(FrameSlot, TileIndex, bool)>,
    /// The crossfade as tiles refine.
    fade: LodFade,
}

impl Buildings {
    pub fn new(init: &Init<'_>) -> Self {
        let device = &init.gpu.device;
        let ground = Arc::<Mutex<Ground>>::default();
        let (gpu, under) = (init.gpu.clone(), Arc::clone(&ground));
        let tiles = init.tile_set(
            vec![Source::at(io::OPENFREEMAP, tess::SOURCE_ZOOMS.to_vec())],
            BuildingSelect::new(tess::plain_lod()),
            TileSetOptions {
                max_requests: tess::MAX_REQUESTS,
                max_cache_bytes: Some(tess::CACHE_BYTES),
                refinement: Refinement::KeepCoarserUntilIn,
                ..Default::default()
            },
            move |tile, bytes, cancel| {
                Ok(decode(tile, &bytes, cancel)?.map(|decoded| {
                    let standing = if decoded.extruded {
                        stood(&gpu, &under, tile, decoded.vertices.iter().map(|v| v.position))
                    } else {
                        Standing::at_sea(&gpu.device, decoded.vertices.len())
                    };
                    (decoded, standing)
                }))
            },
        );
        let pipeline = BuildingPipeline::new(init, "buildings", DrawState::NO_CULL);
        let lit = pipeline.style(device, &MATERIAL, COLOR);
        let shadows = shadow::fill(init, "building shadows");
        Buildings {
            tiles,
            ground,
            pipeline,
            lit,
            shadows,
            sun: ShadowSun::default(),
            casts: HashMap::new(),
            serial: 0,
            shown: false,
            stale: 0,
            unstood: 0,
            drawn: Vec::new(),
            fade: LodFade::default(),
        }
    }

    /// The tile set (for tests).
    pub fn tiles(&self) -> &TileSet<(BuildingTile, Standing), TileMeshes> {
        &self.tiles
    }

    /// Casts the shadows of the tiles on screen under `sun` (`renderLayers` and `shadowsOf`): a
    /// tile without shadows of its own gets them at once; one with an older sun's is recast while
    /// the frame's budget lasts (at least one a frame); the others wait for the next frame.
    fn cast(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, viewport: &Viewport, sun: [f64; 3]) {
        let until = Instant::now() + Duration::from_secs_f64(tess::RECAST_BUDGET_MS / 1000.0);
        let mut recast_any = false;
        self.stale = 0;
        for (tile, meshes) in self.tiles.visible() {
            // (none far out, or high above the clouds)
            let alpha = tess::shadow_presence(viewport, tile) as f32;
            if let Some(cast) = self.casts.get_mut(&tile).filter(|c| c.alpha != alpha) {
                cast.style.set(queue, [1.0, 1.0, 1.0, alpha]);
                cast.alpha = alpha;
            }
            if !meshes.extruded || alpha <= 0.0 {
                continue;
            }
            let cached = self.casts.get(&tile).filter(|c| c.serial == meshes.serial);
            if cached.is_some_and(|c| c.sun == sun) {
                continue;
            }
            if cached.is_some() && recast_any && Instant::now() > until {
                self.stale += 1;
                continue;
            }
            recast_any = true;
            let mesh = tess::tile_shadows(tile, &meshes.footprints, sun)
                .map(|s| fill::Mesh::new(device, "building shadows", &shadow_vertices(&s), &s.indices));
            let style = self.shadows.style(device, [1.0, 1.0, 1.0, alpha]);
            self.casts.insert(tile, Cast { serial: meshes.serial, sun, mesh, alpha, style });
            // (draped over the 3D terrain, stage 9: the covers under it are drawn again)
            crate::layers::note_drawn_changes([tile]);
        }
        // (deck's are keyed by content: gone with it)
        let tiles = &self.tiles;
        self.casts.retain(|&tile, cast| tiles.get(tile).is_some_and(|m| m.serial == cast.serial));
    }
}

impl Layer for Buildings {
    fn name(&self) -> &'static str {
        "buildings"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.drawn.clear();
        self.shown = cx.scene.buildings.shown && cx.scene.basemap != Basemap::Realistic;
        if !self.shown {
            // deck drops a layer that leaves the list, its tiles and their shadows with it
            if !self.tiles.is_empty() {
                self.tiles.clear();
            }
            self.casts.clear();
            self.fade.clear();
            self.stale = 0;
            return;
        }
        *self.ground.lock().unwrap_or_else(PoisonError::into_inner) = cx.scene.stands_on.clone();
        let serial = &mut self.serial;
        cx.update_tiles(&mut self.tiles, |gpu, tile, decoded| {
            *serial += 1;
            upload(&gpu.device, tile, decoded, *serial)
        });
        let sun = self.sun.at(cx.scene.feed_now_ms);
        self.cast(&cx.gpu.device, &cx.gpu.queue, &cx.view.viewport, sun);
        // standing on the 3D terrain where it is drawn (Z3)
        let visible: Vec<TileIndex> = self.tiles.visible().map(|(t, _)| t).collect();
        self.unstood = 0;
        for &tile in &visible {
            if let Some(m) = self.tiles.get_mut(tile)
                && m.extruded
            {
                self.unstood += usize::from(m.standing.stand_on(&cx.gpu.queue, &cx.tiles.pool, tile, &cx.scene.stands_on));
            }
        }
        self.pipeline.set_lights(&cx.gpu.queue, cx.lights(), cx.view);
        let tiles = &self.tiles;
        for (tile, band) in self.fade.update(Instant::now(), &visible, |t| tiles.get(t).is_some()) {
            let seen = tiles.get(tile).is_some_and(|m| cx.in_view(tile, m.extent[0], m.extent[1]));
            self.drawn.push((faded_frame(cx, tile, band).0, tile, seen));
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if !cx.pass.draws(self.drape()) {
            return;
        }
        // stage 9: the shadows draped over the 3D terrain, the buildings standing
        let (draped, standing) = (cx.draws_draped(), cx.pass == Pass::Map);
        for &(slot, tile, seen) in &self.drawn {
            let Some(meshes) = self.tiles.get(tile) else { continue };
            // under the tile's buildings, on the ground; not clipped to the tile (a tile
            // dissolving out keeps its shadows to the end: each pixel is darkened once anyway)
            if draped
                && let Some(cast) = self.casts.get(&tile).filter(|c| c.serial == meshes.serial && c.alpha > 0.0)
                && let Some(shadows) = &cast.mesh
            {
                self.shadows.draw(pass, cx, slot, &cast.style, shadows);
            }
            if standing && seen {
                self.pipeline.draw(pass, cx, slot, &self.lit, &meshes.mesh, &meshes.standing);
            }
        }
    }

    fn drape(&self) -> super::Drape {
        super::Drape::Part
    }

    fn pending(&self) -> bool {
        self.shown && (self.tiles.loading() || self.stale > 0 || self.unstood > 0 || self.fade.busy())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::path::{Path as FilePath, PathBuf};
    use std::rc::Rc;
    use std::sync::mpsc::Receiver;

    use rustradar_scene::camera::{ViewState, viewport_for};
    use rustradar_scene::lod::distance_tile_indices;

    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::io::{DirTiles, FetchRequest, FetchResult, TileFetcher};
    use crate::layers::{Drape, earth, vector_map};
    use crate::renderer::{MapRenderer, SceneInput};
    use crate::shaders;

    /// 2026-06-21 10:00 UTC, about noon in Stockholm.
    const NOW: f64 = 1_782_036_000_000.0;

    fn view(latitude: f64, longitude: f64, zoom: f64, pitch: f64, bearing: f64) -> ViewState {
        ViewState { latitude, longitude, zoom, pitch, bearing, position: None }
    }

    fn v4() -> ViewState {
        view(59.6519, 17.9186, 13.5, 45.0, 30.0)
    }

    fn v5() -> ViewState {
        view(59.3293, 18.0686, 15.5, 60.0, 20.0)
    }

    /// The dark map with its buildings at `view` on a `size` canvas, at [`NOW`], the key
    /// light aimed as the scene builder aims it.
    fn dark(view: ViewState, size: [f64; 2]) -> SceneInput {
        dark_at(view, size, NOW)
    }

    /// [`dark`] at the clock `now`.
    fn dark_at(view: ViewState, size: [f64; 2], now: f64) -> SceneInput {
        let mut scene = SceneInput::new(view, size, 1.0, Basemap::Dark);
        scene.local_now_ms = now;
        scene.feed_now_ms = now;
        scene.earth = earth::Input::SHOWN;
        scene.vector_map = vector_map::Input::SHOWN;
        scene.buildings = Input::SHOWN;
        scene.aim_lights(true);
        scene
    }

    fn shots_dir() -> PathBuf {
        let dir = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    /// Renders `scenes` one after another with one renderer on the fixtures (as the camera moves
    /// from one to the next), saving the last as `name`.
    fn shots(gpu: &crate::gpu::Gpu, scenes: &[SceneInput], name: &str) -> (Image, Arc<DirTiles>) {
        let fixtures = Arc::new(DirTiles::fixtures());
        let mut renderer = MapRenderer::new(gpu, FORMAT);
        renderer.set_tiles(fixtures.clone(), None);
        let mut image = None;
        for scene in scenes {
            image = Some(render_with(gpu, &mut renderer, scene, 1.0).expect("rendered"));
            assert!(!renderer.pending(), "still loading: {:?}", renderer.pending_layers());
        }
        let image = image.expect("a scene");
        image.save_png(&shots_dir().join(name)).expect("the shot written");
        (image, fixtures)
    }

    /// Whether a pixel is a building's: bluish, as the building colour lit any way is, and no
    /// ground of the dark map nor a shadow on it is.
    fn is_building(p: [u8; 4]) -> bool {
        i32::from(p[2]) - i32::from(p[0]) >= 9
    }

    #[test]
    fn the_shader_validates_and_its_vertex_matches_the_scene_s() {
        shaders::tests::validate("buildings", &shaders::expand(SHADER).expect("libraries known"));
        assert_eq!(VERTEX_LAYOUT.array_stride, 24);
        assert_eq!(std::mem::offset_of!(BuildingVertex, normal), 12);
    }

    #[test]
    fn a_fixture_tile_decodes_to_buildings() {
        let tile = TileIndex::new(9014, 4818, 14);
        let bytes = DirTiles::fixtures().read(io::OPENFREEMAP, tile).expect("read").expect("a V5 tile");
        let decoded = decode(tile, &bytes, &Cancel::new()).expect("decoded").expect("buildings");
        assert!(decoded.extruded && !decoded.footprints.is_empty());
        assert_eq!(ByteSize::byte_size(&decoded), decoded.byte_size());
        assert_eq!(decode(tile, &[], &Cancel::new()), Ok(None));
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(decode(tile, &bytes, &cancel).is_err());
    }

    /// The fixture tiles, with every request noted.
    struct Noted {
        tiles: DirTiles,
        asked: Mutex<Vec<(String, TileIndex)>>,
    }

    impl TileFetcher for Noted {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            self.asked.lock().unwrap_or_else(|e| e.into_inner()).push((request.source.to_string(), request.tile));
            self.tiles.fetch(request)
        }
    }

    /// The tiles of `scene` (whose only tile layer is the buildings) the layer asks for.
    fn asked(gpu: &crate::gpu::Gpu, scene: &SceneInput) -> Vec<(String, TileIndex)> {
        let noted = Arc::new(Noted { tiles: DirTiles::fixtures(), asked: Mutex::new(Vec::new()) });
        let mut renderer = MapRenderer::new(gpu, FORMAT);
        renderer.set_tiles(noted.clone(), None);
        render_with(gpu, &mut renderer, scene, 1.0).expect("rendered");
        assert!(!renderer.pending(), "still loading: {:?}", renderer.pending_layers());
        noted.asked.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The buildings draw on the dark and satellite maps with the setting on (G:2694), whenever the
    /// camera is under the clouds, on the globe too; the realistic map's are items R4–R6. Their
    /// tiles are OpenFreeMap's at zooms 13 and 14, picked by distance: at V4 both.
    #[test]
    fn they_load_on_the_dark_and_satellite_maps_under_the_clouds_with_the_setting_on() {
        let Some(gpu) = gpu() else { return };
        let size = [1440.0, 900.0];
        let only = |view: ViewState, basemap: Basemap, shown: bool| {
            let mut scene = SceneInput::new(view, size, 1.0, basemap);
            scene.feed_now_ms = NOW;
            scene.buildings = Input { shown };
            scene
        };
        let viewport = viewport_for(&v4(), size);
        let wanted: Vec<TileIndex> = distance_tile_indices(&viewport, &tess::plain_lod(), None, 0.0);
        assert!(wanted.iter().any(|t| t.z == 13) && wanted.iter().any(|t| t.z == 14) && wanted.iter().all(|t| t.z != 16), "{wanted:?}");
        let mut on_dark = Vec::new();
        for basemap in [Basemap::Dark, Basemap::Satellite] {
            // (the satellite map's imagery asks for Esri's tiles: only OpenFreeMap's are the buildings')
            let asked: Vec<_> = asked(&gpu, &only(v4(), basemap, true)).into_iter().filter(|(source, _)| source == io::OPENFREEMAP).collect();
            if basemap == Basemap::Dark {
                on_dark = asked.iter().map(|&(_, t)| t).collect();
            }
            assert!(asked.iter().all(|(_, t)| tess::SOURCE_ZOOMS.contains(&t.z)), "{asked:?}");
            for tile in &wanted {
                assert!(asked.iter().any(|(_, t)| t == tile), "{basemap:?}: {tile:?} not asked");
            }
        }
        let openfreemap = |scene: &SceneInput| asked(&gpu, scene).into_iter().filter(|(source, _)| source == io::OPENFREEMAP).count();
        // on the realistic map these draw nothing: what OpenFreeMap is asked for there is the
        // realistic buildings' (`buildings_realistic`, R4), the same tiles once each, not twice
        let mut on_realistic: Vec<TileIndex> =
            asked(&gpu, &only(v4(), Basemap::Realistic, true)).into_iter().filter(|(source, _)| source == io::OPENFREEMAP).map(|(_, t)| t).collect();
        let key = |t: &TileIndex| (t.z, t.x, t.y);
        on_dark.sort_by_key(key);
        on_realistic.sort_by_key(key);
        assert_eq!(on_realistic, on_dark);
        assert_eq!(openfreemap(&only(v4(), Basemap::Dark, false)), 0);
        // on the globe under the clouds (zoom 12 pitched 45°: the camera 6 km up) its zoom-13
        // blocks; from far above the clouds (zoom 9 looking down: 66 km up) none
        let globe = ViewState { zoom: 12.0, ..v4() };
        assert!(viewport_for(&globe, size).is_globe());
        let wanted = tess::view_tiles(&tess::plain_lod(), &viewport_for(&globe, size));
        assert!(!wanted.is_empty() && wanted.iter().all(|t| t.z == 13), "{wanted:?}");
        let asked_there: Vec<TileIndex> = asked(&gpu, &only(globe, Basemap::Dark, true)).into_iter().map(|(_, t)| t).collect();
        assert!(wanted.iter().all(|t| asked_there.contains(t)), "{asked_there:?}");
        assert_eq!(openfreemap(&only(ViewState { zoom: 9.0, pitch: 0.0, ..v4() }, Basemap::Dark, true)), 0);
    }

    /// Opened straight at V5 (zoom 15.5, pitched 60°), the selection wants OpenFreeMap's zoom-14
    /// tiles close in (`plain_lod` has no zoom 16 to ask for on these maps), so the buildings stand
    /// there at once (the old app asked for zoom 16, which has no source here, and showed none).
    #[test]
    fn opened_straight_at_v5_the_dark_map_stands_its_buildings_close_in() {
        let size = [1440.0, 900.0];
        let viewport = viewport_for(&v5(), size);
        let wanted = distance_tile_indices(&viewport, &tess::plain_lod(), None, 0.0);
        assert!(!wanted.is_empty() && wanted.iter().all(|t| t.z == 14), "{wanted:?}");
        let Some(gpu) = gpu() else { return };
        let (image, fixtures) = shots(&gpu, &[dark(v5(), size)], "b7-dark-v5-straight-1440x900.png");
        assert!(fixtures.misses_in(&v5(), size).is_empty(), "{:?}", fixtures.misses_in(&v5(), size));
        let buildings = image.rgba.chunks_exact(4).filter(|p| is_building([p[0], p[1], p[2], p[3]])).count();
        assert!(buildings > 100_000, "{buildings}");
    }

    /// V4 (Arlanda, zoom 13.5 pitched 45° and turned 30°: zoom-14 tiles standing nearly
    /// everywhere, a few far zoom-13 ones flat at the top): the buildings are drawn.
    #[test]
    fn v4_draws_the_buildings() {
        let Some(gpu) = gpu() else { return };
        let (image, fixtures) = shots(&gpu, &[dark(v4(), [1440.0, 900.0])], "b7-dark-v4-1440x900.png");
        assert!(fixtures.misses_in(&v4(), [1440.0, 900.0]).is_empty(), "the fixtures lack {:?}", fixtures.misses_in(&v4(), [1440.0, 900.0]));
        let buildings = image.rgba.chunks_exact(4).filter(|p| is_building([p[0], p[1], p[2], p[3]])).count();
        eprintln!("V4: {buildings} building px");
        assert!(buildings > 10_000, "{buildings}");
    }

    /// V4 at zoom 12.1, just onto the flat map: every tile the distance LOD takes is a far one of
    /// zoom 13, and its buildings stand lit with their shadows as the near tiles' do (the old app
    /// laid them flat and unlit, a jump at every switch).
    #[test]
    fn far_tiles_stand_lit_as_the_near_ones() {
        let Some(gpu) = gpu() else { return };
        let view = ViewState { zoom: 12.1, ..v4() };
        let size = [1440.0, 900.0];
        let wanted = distance_tile_indices(&viewport_for(&view, size), &tess::plain_lod(), None, 0.0);
        assert!(!wanted.is_empty() && wanted.iter().all(|t| t.z == 13), "{wanted:?}");
        let (image, fixtures) = shots(&gpu, &[dark(view, size)], "b7-dark-v4-z12.1-1440x900.png");
        assert!(fixtures.misses_in(&view, size).is_empty(), "the fixtures lack {:?}", fixtures.misses_in(&view, size));
        let pixels: Vec<[u8; 4]> = image.rgba.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect();
        let flat = pixels.iter().filter(|p| p[..3] == tess::BUILDING_COLOR).count();
        let buildings = pixels.iter().filter(|p| is_building(**p)).count();
        let lit = pixels.iter().filter(|p| is_building(**p) && p[2] > tess::BUILDING_COLOR[2]).count();
        let shadow = pixels.iter().filter(|p| p[..3] == shadowed([50, 50, 50], 1)).count();
        eprintln!("V4 at 12.1: {flat} px in the flat building colour of {buildings} building px; {lit} brighter, {shadow} shadowed");
        assert!(buildings > 2_000 && lit * 2 > buildings, "{lit} of {buildings}");
        assert!(flat * 10 < buildings, "{flat} of {buildings}");
        assert!(shadow > 0, "{shadow}");
    }

    /// The ink of `ground` with the buildings' shadow blended over it `times` times at the full
    /// sun's alpha, as the GPU rounds it.
    fn shadowed(ground: [u8; 3], times: usize) -> [u8; 3] {
        let [r, g, b, a] = tess::shadow_color(rustradar_scene::building_shadow::BUILDING_SHADOW_ALPHA, tess::SHADOW_STRENGTH);
        let a = f64::from(a) / 255.0;
        (0..times).fold(ground, |c, _| std::array::from_fn(|i| (f64::from(c[i]) + (f64::from([r, g, b][i]) - f64::from(c[i])) * a).round() as u8))
    }

    /// V5 (Stockholm city, zoom 15.5 pitched 60° and turned 20°), arrived at as one does, from
    /// zoom 14 looking straight down (so its zoom-14 tiles stand in for the zoom-16 ones the dark
    /// map has no source for): the buildings stand, their faces lit in different brightnesses by
    /// the sun-aimed key light; their shadows lie on the ground, the land and the water each
    /// darkened exactly once, and no pixel darker than the darkest single shadow, though the
    /// shadows' parallelograms overlap (the stencil rule).
    #[test]
    fn v5_shows_lit_buildings_and_their_shadows_darkening_once() {
        let Some(gpu) = gpu() else { return };
        let size = [1440.0, 900.0];
        let arriving = ViewState { zoom: 14.0, pitch: 0.0, ..v5() };
        let (image, _) = shots(&gpu, &[dark(arriving, size), dark(v5(), size)], "b7-dark-v5-1440x900.png");
        let pixels: Vec<[u8; 4]> = image.rgba.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect();
        // lit faces: building pixels over a range of brightness, in several well-filled bands
        let buildings: Vec<u32> = pixels.iter().filter(|p| is_building(**p)).map(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])).collect();
        let mut bands = [0usize; 64];
        for &sum in &buildings {
            bands[(sum / 12) as usize] += 1;
        }
        let filled = bands.iter().filter(|&&n| n * 30 > buildings.len()).count();
        eprintln!("V5: {} building pixels; brightness bands {:?}", buildings.len(), bands.iter().enumerate().filter(|(_, n)| **n > 0).collect::<Vec<_>>());
        assert!(buildings.len() > 200_000, "{}", buildings.len());
        assert!(filled >= 5, "{filled} bands");
        // the CPU twin: a roof (up), a wall facing the sun and one facing away, at the centre
        let vf = ViewFrame::new(&v5(), size, 1.0, 0.0);
        let rig = crate::renderer::scene_lights(&v5(), NOW, true);
        let camera = glam::Vec3::from(vf.globals.camera_render).as_dvec3();
        let to_sun = rustradar_core::sun::local_sun(rustradar_core::sun::sun_direction(NOW), v5().latitude, v5().longitude);
        let toward = glam::DVec3::new(to_sun[0], to_sun[1], 0.0).normalize();
        let color = tess::BUILDING_COLOR.map(|c| f64::from(c) / 255.0);
        let face = |n: glam::DVec3| rig.shade(&MATERIAL, color, n, camera, glam::DVec3::from_array(rig.key_direction)).map(|c| c * 255.0);
        let (roof, sunny, shaded) = (face(glam::DVec3::Z), face(toward), face(-toward));
        eprintln!("V5 twin: roof {roof:.1?}, a wall facing the sun {sunny:.1?}, one facing away {shaded:.1?}");
        assert!(shaded[2] + 10.0 < sunny[2] && shaded[2] + 10.0 < roof[2]);
        // shadows: once on the land and on the water, never twice
        let count = |rgb: [u8; 3]| pixels.iter().filter(|p| p[..3] == rgb).count();
        let (land, water) = ([50, 50, 50], [30, 30, 30]);
        let (on_land, on_water) = (count(shadowed(land, 1)), count(shadowed(water, 1)));
        let twice = count(shadowed(land, 2)) + count(shadowed(water, 2));
        let darkest = shadowed(water, 1).iter().map(|&c| u32::from(c)).sum::<u32>();
        let darker = pixels.iter().filter(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]) < darkest).count();
        eprintln!("V5 shadows: {on_land} px on the land {:?}, {on_water} on the water {:?}; twice {twice}; darker than the darkest single one {darker}", shadowed(land, 1), shadowed(water, 1));
        assert!(on_land > 5_000 && on_water > 50, "{on_land}, {on_water}");
        assert_eq!(twice, 0);
        assert_eq!(darker, 0);
        // and they do overlap: the centre tile's shadows under this sun cover places twice
        let tile = TileIndex::new(9014, 4818, 14);
        let bytes = DirTiles::fixtures().read(io::OPENFREEMAP, tile).expect("read").expect("the centre tile");
        let decoded = decode(tile, &bytes, &Cancel::new()).expect("decoded").expect("buildings");
        let sun = ShadowSun::default().at(NOW);
        let shadows = tess::tile_shadows(tile, &decoded.footprints, sun).expect("shadows at noon");
        assert!(overlapping_cells(&shadows, 2048) > 1_000);
    }

    /// Once the sun has moved a quarter of a degree the tiles on screen are recast (within the
    /// frame's budget, the layer pending until all are): half an hour on, V5 is exactly what a
    /// renderer that cast them at that time draws, and its shadows have moved.
    #[test]
    fn shadows_are_recast_when_the_sun_moves() {
        let Some(gpu) = gpu() else { return };
        let size = [1440.0, 900.0];
        let arriving = ViewState { zoom: 14.0, pitch: 0.0, ..v5() };
        let later = NOW + 1_800_000.0;
        let (before, _) = shots(&gpu, &[dark(arriving, size), dark(v5(), size)], "b7-dark-v5-1440x900.png");
        let (recast, _) = shots(&gpu, &[dark(arriving, size), dark(v5(), size), dark_at(v5(), size, later)], "b7-dark-v5-recast-1440x900.png");
        let (fresh, _) = shots(&gpu, &[dark_at(arriving, size, later), dark_at(v5(), size, later)], "b7-dark-v5-later-1440x900.png");
        let differ = |a: &Image, b: &Image| a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).filter(|(p, q)| p != q).count();
        let shade = shadowed([50, 50, 50], 1);
        let moved = before.rgba.chunks_exact(4).zip(recast.rgba.chunks_exact(4)).filter(|(p, q)| (p[..3] == shade) != (q[..3] == shade)).count();
        eprintln!("recast: {} px differ from the fresh cast, {} from half an hour before; {moved} px in or out of a shadow on the land", differ(&recast, &fresh), differ(&recast, &before));
        assert_eq!(differ(&recast, &fresh), 0);
        assert!(moved > 1_000, "{moved}");
    }

    /// Cells of an `n` × `n` grid over the tile whose centre two or more of `shadows`' triangles
    /// cover.
    fn overlapping_cells(shadows: &TileShadows, n: usize) -> usize {
        let mut cover = vec![0u8; n * n];
        let p = |i: u32| [f64::from(shadows.positions[2 * i as usize]), f64::from(shadows.positions[2 * i as usize + 1])];
        for t in shadows.indices.chunks_exact(3) {
            let [a, b, c] = [p(t[0]), p(t[1]), p(t[2])];
            let lo = |k: usize| ((a[k].min(b[k]).min(c[k]) * n as f64).floor().max(0.0) as usize).min(n);
            let hi = |k: usize| ((a[k].max(b[k]).max(c[k]) * n as f64).ceil().max(0.0) as usize).min(n);
            let edge = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
            let area = edge(a, b, c);
            if area == 0.0 {
                continue;
            }
            for y in lo(1)..hi(1) {
                for x in lo(0)..hi(0) {
                    let q = [(x as f64 + 0.5) / n as f64, (y as f64 + 0.5) / n as f64];
                    let (w0, w1, w2) = (edge(b, c, q) / area, edge(c, a, q) / area, edge(a, b, q) / area);
                    if w0 > 0.0 && w1 > 0.0 && w2 > 0.0 {
                        cover[y * n + x] = cover[y * n + x].saturating_add(1);
                    }
                }
            }
        }
        cover.iter().filter(|&&c| c >= 2).count()
    }

    /// On the flat map each tile's buildings are cut at its square, upright (deck's
    /// `ClipExtension`): a building straddling the edge of two tiles is drawn once, half by each,
    /// and with only one of the two tiles served it is cut there.
    #[test]
    fn a_tile_s_buildings_are_cut_at_its_square() {
        let Some(gpu) = gpu() else { return };
        // V4's middle at zoom 13.2, looking straight down: its z14 tile (300 px across), the
        // others not served
        let view = ViewState { zoom: 13.2, pitch: 0.0, bearing: 0.0, ..v4() };
        let size = [600.0, 600.0];
        let centre = TileIndex::new(9007, 4789, 14);
        struct One(DirTiles, TileIndex);
        impl TileFetcher for One {
            fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
                let (tx, rx) = std::sync::mpsc::channel();
                let answer = if request.tile == self.1 { self.0.read(&request.source, request.tile) } else { Ok(None) };
                let _ = tx.send(answer);
                rx
            }
        }
        // the tile holds buildings reaching more than 3 px past its square (into its buffer)
        let bytes = DirTiles::fixtures().read(io::OPENFREEMAP, centre).expect("read").expect("V4's middle");
        let decoded = decode(centre, &bytes, &Cancel::new()).expect("decoded").expect("buildings");
        let past = decoded.vertices.iter().filter(|v| v.position[..2].iter().any(|&c| !(-0.01..=1.01).contains(&c))).count();
        assert!(past > 10, "{past}");
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(One(DirTiles::fixtures(), centre)), None);
        let mut scene = dark(view, size);
        scene.vector_map = vector_map::Input::default();
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        image.save_png(&shots_dir().join("b7-one-tile.png")).expect("written");
        // the tile's square on the screen (straight down, north up)
        let vf = ViewFrame::new(&view, size, 1.0, 0.0);
        let corner = |x: u32, y: u32| {
            let lnglat = rustradar_scene::tiles::osm_tile_to_lng_lat(f64::from(x), f64::from(y), 14);
            let p = vf.viewport.project([lnglat[0], lnglat[1], 0.0]);
            [p[0], p[1]]
        };
        let [west, north] = corner(centre.x, centre.y);
        let [east, south] = corner(centre.x + 1, centre.y + 1);
        let (mut inside, mut outside) = (0, 0);
        for y in 0..600u32 {
            for x in 0..600u32 {
                if !is_building(image.pixel(x, y)) {
                    continue;
                }
                let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                // (a roof up to 2 px past the line: the walls lean out of a view straight down only
                // a little, and the camera is 1.5 heights away)
                if px >= west - 2.0 && px <= east + 2.0 && py >= north - 2.0 && py <= south + 2.0 {
                    inside += 1;
                } else {
                    outside += 1;
                }
            }
        }
        eprintln!("one tile [{west:.1}, {north:.1}]–[{east:.1}, {south:.1}]: {inside} building pixels inside, {outside} outside");
        assert!(inside > 1_000, "{inside}");
        assert_eq!(outside, 0);
    }

    /// A layer to be looked into while a renderer draws it.
    pub(crate) struct Watch<L>(pub Rc<RefCell<L>>);

    impl<L: Layer> Layer for Watch<L> {
        fn name(&self) -> &'static str {
            "watch"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.0.borrow_mut().prepare(cx);
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            self.0.borrow().draw(pass, cx);
        }

        fn drape(&self) -> Drape {
            self.0.borrow().drape()
        }

        fn pending(&self) -> bool {
            self.0.borrow().pending()
        }
    }

    /// On the 3D terrain (a plateau 40 m up) the tiles come in standing, their heights worked out by
    /// the workers that decoded them. Once the ground under them changes (here the terrain goes)
    /// they stand as they stood, the layer pending, until the workers have the new ones.
    #[test]
    fn workers_stand_the_buildings_on_the_ground() {
        let Some(gpu) = gpu() else { return };
        let mut plateau = std::io::Cursor::new(Vec::new());
        // (terrarium's 32768 + 40 m)
        image::RgbImage::from_pixel(256, 256, image::Rgb([128, 40, 0])).write_to(&mut plateau, image::ImageFormat::Png).expect("a PNG");
        let (plateau, fixtures) = (plateau.into_inner(), DirTiles::fixtures());
        let tiles = move |source: &str, tile| if source == io::MAPTERHORN { Ok(Some(plateau.clone())) } else { fixtures.read(source, tile) };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(io::FnFetcher(tiles)), None);
        renderer.remove_layer("buildings");
        let watch = Rc::new(RefCell::new(Buildings::new(&renderer.init(&gpu))));
        renderer.add_layer(Box::new(Watch(Rc::clone(&watch))));
        let mut scene = dark(view(46.02, 7.75, 14.5, 45.0, 0.0), [320.0, 200.0]);
        // a frame: how many tiles are drawn, how many of them on an older ground, how many a worker
        // is raising, and whether anything is still to come
        let mut frame = |terrain: bool, buildings: bool| {
            scene.terrain.shown = terrain;
            scene.buildings.shown = buildings;
            renderer.update(scene.clone());
            renderer.prepare(&gpu, NOW);
            gpu.queue.submit([]);
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
            std::thread::sleep(Duration::from_millis(5));
            let buildings = watch.borrow();
            let old = buildings.tiles.visible().filter(|(tile, m)| m.standing.stale(*tile, renderer.ground())).count();
            (buildings.tiles.visible().count(), old, buildings.unstood, renderer.pending())
        };
        let until = Instant::now() + crate::headless::max_wait();
        while frame(true, false).3 {
            assert!(Instant::now() < until, "the terrain is still loading");
        }
        let tiles = loop {
            let (tiles, old, rising, pending) = frame(true, true);
            assert_eq!((old, rising), (0, 0));
            assert!(Instant::now() < until, "the buildings are still loading");
            if !pending {
                break tiles;
            }
        };
        assert!(tiles > 0);
        let changed = loop {
            let now = frame(false, true);
            if now.2 > 0 {
                break now;
            }
            assert!(Instant::now() < until, "the terrain is still there");
        };
        assert_eq!(changed, (tiles, tiles, tiles, true));
        while frame(false, true).3 {
            assert!(Instant::now() < until, "the buildings are still rising");
        }
        assert_eq!(frame(false, true), (tiles, 0, 0, false));
    }
}
