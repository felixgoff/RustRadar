//! `ground-city` (item R3; doc 04 §1 row 5a, §6.6, §6.9, §13; `realistic-ground.ts`'s
//! `cityGroundLayer`, `RG:820-858`; G:1041, G:2660): the realistic map's ground on the flat map,
//! its tiles picked by their distance from the camera, Streets GL's close by and OpenMapTiles'
//! further off, drawn with the ground shader.
//!
//! What today's app does, and so this layer:
//! - **When.** On the realistic basemap while the view is the flat map (zoom > 12), in place of
//!   `ground-globe` ([`super::vector::GroundGlobe`]): today's layer list holds one or the other,
//!   so deck drops this layer's tiles when the globe comes back, and here they are cleared.
//! - **Tiles by distance** (`LodMVTLayer` with `GROUND_LOD`, `lod-tileset.ts`): [`LodSelect`] over
//!   [`ground_lod`] (levels 9–14 and 16, bias 0.5, nothing past 80 km; 512-px tiles, no zoom
//!   offset, no `minZoom`), each tile's zoom from its distance to the camera (doc 04 §13.2), with
//!   the look-ahead while zooming (§13.3: the view a level further on, at most 32 tiles, after
//!   every tile in view). Refined `best-available`: a loaded coarser tile (or finer ones) stands
//!   in for a tile still to come, clipped to what is left of it (below), so no place is drawn twice
//!   and none is left bare while its tiles load; in the window OpenMapTiles' zoom 14 over Streets
//!   GL's tiles still to come is loaded first for that ([`TileSetOptions::rough_zoom`]).
//!   [`MAX_REQUESTS`] requests at a time, a cache of `DEFAULT_CACHE_SCALE` times the selection.
//! - **Two sources** (`cityGroundSources`, §13.5): zooms 9–14 from OpenMapTiles (OpenFreeMap,
//!   `io::OPENFREEMAP`) reading [`GROUND_LAYERS`], zoom 16 from Streets GL (`io::STREETS_GL`,
//!   `backend::streets_gl`: its only zoom; `sglFetch` asks for no other) reading
//!   [`SGL_GROUND_LAYERS`] (`common`, `natural`, `water`, `highways`: each field, garden, wood
//!   and road as mapped, through `scene::ground`'s rules for Streets GL's `type`s, `sglPath`'s
//!   lanes, widths and surfaces and `fieldPaint`'s rows). Each tile is decoded on the worker pool
//!   by `scene::tess::ground::tessellate` the flat map's way (binary tiles in tile units, lines
//!   open, the bridges split off and raised to their decks), uploaded within the frame's budget,
//!   and drawn in its tile frame, coarse tiles first.
//! - **Each tile's passes** (`GroundTile.renderLayers`, doc 04 §6.9), in this order: its areas,
//!   its lines' edging, its lines (so no road's pavement covers another's asphalt where they
//!   meet), then its bridges: their decks' shadows and their structures (`super::bridges`: slab,
//!   parapets, piers, lit, depth written so what passes under a deck is hidden by it), then
//!   `-bridge-edges` and `-bridge-lines` on their decks in metres (the ground shader). `SURFACE_NO_CULL`
//!   throughout (no depth written but by the structures, nothing culled); lines in metres with round
//!   joints and caps, at least 0.6 px wide on OpenMapTiles' tiles and as wide as they are on
//!   Streets GL's (`renderCityGround`: `lineWidthMinPixels: z >= 16 ? 0 : 0.6`; [`line_width`]).
//! - **Clipped to the tile's square** (MVTLayer's `ClipExtension` on the flat map, every pass):
//!   with the stencil, as the vector map does, so a tile's buffer never shows. The tiles are drawn
//!   finest first and each sample once ([`SQUARE`]): a finer tile shows as soon as it is in, the
//!   coarser one standing in (`best-available`) filling only what is left.
//!
//! The survey's road widths (`withSurvey`, item R9) are [`super::roads`]': from zoom 14 the layer
//! asks for them round the view's centre ([`Roads::prepare`]), decodes its tiles with them
//! ([`decode_surveyed`]) and, as more come, decodes its selected tiles again. Not here: the land
//! cover under it (R8), the ground rails and platforms over it (R9, `super::rails`).
//!
//! On the 3D terrain the tiles are draped into its covers, but for the bridges from zoom
//! [`STANDING_ZOOM`] on, which stand on it (`super::bridges`).
//!
//! Deviations, invisible:
//! - deck's clip discards by the fragment's own map position, the stencil by where the tile's
//!   square lies on the screen, at the ground: a raised bridge near a tile's edge is cut where
//!   the ground square's edge is seen, not where its deck crosses the edge. Both tiles carry the
//!   bridge in their buffer, so it still shows once and whole;
//! - the clip is per MSAA sample (antialiased) where deck's discard is per pixel.
//!
//! [`TileOverlay`] draws each tile drawn as a square in a colour of its own (its zoom, its column
//! and row), half see-through, instead of the ground: a debug view (tests check with it that the
//! tiles meet without a gap and never overlap).
//!
//! How it is checked (the tests below):
//! - V5 from the fixtures through the overlay: every pixel covered exactly once, by the tile the
//!   CPU finds on the ground under it, every selected tile in, none missing from the fixtures.
//!   At V5 (zoom 15.5, pitched 60°) **every** tile is Streets GL's zoom 16, today as here: the
//!   farthest ground in view is 3.7 view heights from the camera, where the LOD wants 15.5, and
//!   16 is the next level. Plan R3's "far ones from coarser levels" is seen at V5 tilted to the
//!   realistic map's 75°: zoom 16 near, 14 and 13 further up, each level no finer than the one
//!   below it, nothing past deck's far plane (10 camera heights, 15 view heights out: there the
//!   LOD wants 13); every tile there from a stand-in fetcher, as the fixtures hold V5's only.
//! - Zooming in from 13 to 15.5 with Streets GL's tiles held back: the coarser tiles stand in for
//!   each zoom-16 tile wanted, none twice, the view a level further in is asked for ahead; once
//!   they come, only zoom 16 is drawn.
//! - V5 on the realistic map: the water, gardens and pavements all show, the water apart from the
//!   rest.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use rustradar_core::mvt;
use rustradar_scene::crop_fields;
use rustradar_scene::ground::{GROUND_LAYERS, SGL_GROUND_LAYERS};
use rustradar_scene::lod::{Lod, TILE_SIZE};
use rustradar_scene::streets_gl::SGL_ZOOM;
use rustradar_scene::tess::ground::{self as tess, GroundTile};
use rustradar_scene::tiles::TileBounds;

use super::bridges::{self, BridgeStructures, StandingBridges, TileBridges};
use super::roads::{Roads, Survey};
use super::vector::{Decoded, GroundGlobe};
use super::{GroundShader, GroundVertex, LineMesh, LineWidth, Lines};
use crate::frame::FrameSlot;
use crate::io::{self, Fetch, TileFetcher};
use crate::jobs::Cancel;
use crate::layers::vector_map::{CLIP_MARK, CLIP_RESET, CLIPPED};
use crate::layers::{DrawCx, Init, LodSelect, PrepareCx, Source, TileIndex, TileSet, TileSetOptions, note_drawn_changes};
use crate::pipelines::fill::{self, Fill};
use crate::state::{DrawState, LOW_STENCIL, SHADOW_STENCIL_REFERENCE, WATER_STENCIL};
use crate::tiles::RETRY_FAILED_AFTER;

/// The zooms OpenMapTiles' tiles serve in the city ground (`cityGroundSources`).
pub const OMT_ZOOMS: [u32; 6] = [9, 10, 11, 12, 13, 14];

/// `GROUND_LOD` (G:1041): the realistic ground on the flat map by its distance, Streets GL's zoom
/// 16 close by, OpenMapTiles' at every zoom they have further off, nothing past 80 km.
pub fn ground_lod() -> Lod {
    Lod { levels: vec![9, 10, 11, 12, 13, 14, SGL_ZOOM], bias: 0.5, max_distance: 80_000.0 }
}

/// The tiles whose bridges stand on the 3D terrain: from the zoom the traffic on them is drawn at
/// (`scene::traffic::MIN_TILE_ZOOM`).
pub const STANDING_ZOOM: u32 = 14;

/// The city ground's sources by zoom: OpenFreeMap at [`OMT_ZOOMS`], Streets GL at its zoom.
pub fn sources() -> Vec<Source> {
    vec![Source::at(io::OPENFREEMAP, OMT_ZOOMS.to_vec()), Source::at(io::STREETS_GL, vec![SGL_ZOOM])]
}

/// How narrow a tile's lines may get (`renderCityGround`): Streets GL's as wide as they are,
/// OpenMapTiles' at least a hairline.
pub fn line_width(tile: TileIndex) -> LineWidth {
    if tile.z >= SGL_ZOOM { LineWidth::Exact } else { LineWidth::Hairline }
}

/// The source layers a tile reads: Streets GL's at its zoom, else OpenMapTiles'.
pub fn layers(tile: TileIndex) -> &'static [&'static str] {
    if tile.z >= SGL_ZOOM { &SGL_GROUND_LAYERS } else { &GROUND_LAYERS }
}

/// The decode step, on the worker pool: the flat map's tessellation of the tile's source layers
/// (`None` for a tile with nothing to draw).
pub fn decode(tile: TileIndex, bytes: &[u8], cancel: &Cancel) -> Result<Option<Decoded>, String> {
    decode_surveyed(tile, bytes, &Survey::default(), &Survey::default(), cancel)
}

/// [`decode`] with the survey's road widths (`withSurvey`, item R9: [`super::roads`]) and the main
/// roads' conditions.
pub fn decode_surveyed(tile: TileIndex, bytes: &[u8], survey: &Survey, conditions: &Survey, cancel: &Cancel) -> Result<Option<Decoded>, String> {
    let survey = |tile, lines: &mut _| {
        survey.apply(tile, lines);
        conditions.apply_states(tile, lines);
    };
    match tess::tessellate_surveyed(tile, bytes, layers(tile), true, &survey, &|| cancel.is_cancelled()) {
        Ok(decoded) if decoded.is_empty() => Ok(None),
        Ok(decoded) => Ok(Some(Decoded(decoded))),
        Err(tess::Cancelled) => Err("cancelled".into()),
    }
}

/// The layer, an empty one, that a tile carries while the crop fields of its square
/// (`scene::crop_fields::square`) are still to come. The ground, shown without them, then asks for the
/// square itself, as Streets GL's tile there (which has none at that zoom).
pub const FIELDS_TO_COME: &str = "fields-to-come";

/// Squares of crop fields on their way at once.
const FIELDS_AT_ONCE: usize = 4;

/// Sweden's crop fields fetched behind the ground.
#[derive(Default)]
struct Fields {
    /// The squares tiles came without ([`FIELDS_TO_COME`]).
    lacking: Arc<Mutex<Vec<TileIndex>>>,
    asking: Vec<(TileIndex, Fetch)>,
    /// When each was last asked for: again after [`RETRY_FAILED_AFTER`] at the soonest.
    asked: HashMap<TileIndex, Instant>,
}

impl Fields {
    /// Asks for the lacking squares under the `selected` tiles; those that have come, with fields in them.
    fn prepare(&mut self, fetcher: &dyn TileFetcher, selected: &[TileIndex]) -> Vec<TileIndex> {
        let mut lacking = self.lacking.lock().unwrap_or_else(PoisonError::into_inner);
        let mut came = Vec::new();
        self.asking.retain_mut(|(square, fetch)| {
            match fetch.poll() {
                None => return true,
                Some(Ok(fields)) => {
                    lacking.retain(|s| s != square);
                    came.extend(fields.is_some_and(|f| !f.is_empty()).then_some(*square));
                }
                Some(Err(e)) => log::debug!("crop fields {square:?}: {e}"),
            }
            false
        });
        for &square in lacking.iter() {
            if self.asking.len() < FIELDS_AT_ONCE
                && self.asked.get(&square).is_none_or(|at| at.elapsed() >= RETRY_FAILED_AFTER)
                && selected.iter().any(|&t| square.contains(t))
            {
                self.asked.insert(square, Instant::now());
                self.asking.push((square, Fetch::start(fetcher, io::STREETS_GL.into(), square)));
            }
        }
        came
    }
}

/// `roads`' frame ([`Roads::prepare`]): the bounds of each stretch of road that came in it.
pub(crate) fn stretches_come(roads: &mut Roads, cx: &PrepareCx<'_>) -> Vec<TileBounds> {
    let survey = roads.survey();
    let known = survey.read().pieces().len();
    if !roads.prepare(cx) {
        return Vec::new();
    }
    let nowhere = TileBounds { west: f64::INFINITY, north: f64::NEG_INFINITY, east: f64::NEG_INFINITY, south: f64::INFINITY };
    let bounds = |line: &[[f64; 2]]| line.iter().fold(nowhere, |b, &[lon, lat]| TileBounds { west: b.west.min(lon), north: b.north.max(lat), east: b.east.max(lon), south: b.south.min(lat) });
    survey.read().pieces()[known..].iter().map(|piece| bounds(&piece.line)).collect()
}

/// Whether a road of `tile` may be on one of `stretches`: its roads go on up to a tenth of a tile past
/// its edge, and a stretch is a road's within 20 m, another tenth at zoom 16.
pub(crate) fn stretches_reach(tile: TileIndex, stretches: &[TileBounds]) -> bool {
    let b = tile.bounds();
    let (w, h) = (0.2 * (b.east - b.west), 0.2 * (b.north - b.south));
    stretches.iter().any(|s| s.west < b.east + w && s.east > b.west - w && s.south < b.north + h && s.north > b.south - h)
}

/// A tile on the GPU: its passes and its bridges' structures.
pub struct CityMeshes {
    pub areas: fill::Mesh<GroundVertex>,
    /// Its water's areas alone ([`water_areas`]), which mark the water at night.
    pub water: fill::Mesh<GroundVertex>,
    pub edges: LineMesh,
    pub lines: LineMesh,
    pub bridge_edges: LineMesh,
    pub bridge_lines: LineMesh,
    pub structures: Option<TileBridges>,
    /// The bridges for the 3D terrain, from [`STANDING_ZOOM`], and the roads' first metres under them: their
    /// edging and themselves, for its covers.
    pub standing: Option<StandingBridges>,
    pub feet: [LineMesh; 2],
}

/// A tile's water's triangles (those of a surface whose layer is −1, as `vs_water` keeps them), as
/// a mesh of their own: their vertices and indices into them.
pub fn water_areas(decoded: &GroundTile) -> (Vec<GroundVertex>, Vec<u32>) {
    let layers = rustradar_scene::ground::surface_table(|s| s.layer());
    let water = |v: &GroundVertex| layers.get(usize::from(v.surface)).is_some_and(|&l| l < 0.0);
    let mut renumbered: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for t in decoded.indices.chunks_exact(3) {
        if !t.iter().all(|&i| decoded.vertices.get(i as usize).is_some_and(water)) {
            continue;
        }
        for &i in t {
            let k = *renumbered.entry(i).or_insert_with(|| {
                vertices.push(decoded.vertices[i as usize]);
                vertices.len() as u32 - 1
            });
            indices.push(k);
        }
    }
    (vertices, indices)
}

/// The upload step, on the main thread.
pub fn upload(device: &wgpu::Device, tile: TileIndex, decoded: &GroundTile) -> CityMeshes {
    let (water_vertices, water_indices) = water_areas(decoded);
    let standing = (tile.z >= STANDING_ZOOM).then(|| StandingBridges::new(&decoded.structures, &decoded.bridge_edges, &decoded.bridge_lines)).flatten();
    let feet = if standing.is_some() { decoded.structures.standing.feet(tile) } else { Default::default() };
    CityMeshes {
        areas: fill::Mesh::new(device, "city ground areas", &decoded.vertices, &decoded.indices),
        water: fill::Mesh::new(device, "city ground water", &water_vertices, &water_indices),
        edges: LineMesh::new(device, "city ground edges", &decoded.edges),
        lines: LineMesh::new(device, "city ground lines", &decoded.lines),
        bridge_edges: LineMesh::new(device, "city ground bridge edges", &decoded.bridge_edges),
        bridge_lines: LineMesh::new(device, "city ground bridge lines", &decoded.bridge_lines),
        structures: bridges::upload(device, &decoded.structures),
        standing,
        feet: feet.map(|lines| LineMesh::new(device, "city ground under bridges", &lines)),
    }
}

/// Depth written inside the tile's square (the platforms' state, `layers::ground::rails`).
pub const DECKS: DrawState = DrawState { depth_write: true, ..CLIPPED };

/// City ground tiles loading at once: as many as the backend asks of one host.
pub const MAX_REQUESTS: usize = 12;

// The tiles are drawn finest first, each sample once, so a finer tile shows as soon as it is in and
// the coarser one standing in fills only what is left. In the stencil's low bits: 0 untouched, 1 the
// square being drawn, 2 drawn by a finer tile.

/// The stencil reference while the tiles are drawn: 1 in the low bits, with the water's bit.
const REFERENCE: u32 = WATER_STENCIL | 1;

const fn stencil(compare: wgpu::CompareFunction, pass_op: wgpu::StencilOperation) -> Option<wgpu::StencilFaceState> {
    let keep = wgpu::StencilOperation::Keep;
    Some(wgpu::StencilFaceState { compare, fail_op: keep, depth_fail_op: keep, pass_op })
}

/// The tile's square sets 1 on the samples no finer tile has drawn (the reference, 1, over their 0).
const MARK: DrawState = DrawState { stencil: stencil(wgpu::CompareFunction::Greater, wgpu::StencilOperation::IncrementClamp), ..CLIP_MARK };

/// Drawn only where the square's 1 is.
pub const SQUARE: DrawState = DrawState { stencil: stencil(wgpu::CompareFunction::Equal, wgpu::StencilOperation::Keep), ..CLIPPED };

/// The square again, its 1s now 2: taken.
const SEAL: DrawState = DrawState { stencil: stencil(wgpu::CompareFunction::Equal, wgpu::StencilOperation::IncrementClamp), ..CLIP_MARK };

/// At night, the stencil's water bit ([`WATER_STENCIL`]) set where a tile's water is drawn, inside
/// its square, for the lights' reflections on it (`pipelines::glow`).
pub const WATER_MARK: DrawState = DrawState {
    stencil: stencil(wgpu::CompareFunction::Equal, wgpu::StencilOperation::Replace),
    stencil_masks: [LOW_STENCIL, WATER_STENCIL],
    ..CLIPPED
};

/// The tile's square, `[0, 1]²` in tile units, and the stencil passes that clip a tile to it.
struct Clip {
    square: fill::Mesh<fill::Vertex>,
    mark: Fill,
    mark_style: fill::Style,
    seal: Fill,
    seal_style: fill::Style,
    reset: Fill,
    reset_style: fill::Style,
}

impl Clip {
    fn new(init: &Init<'_>) -> Self {
        let device = &init.gpu.device;
        let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]].map(|[u, v]| fill::Vertex { position: [u, v, 0.0], color: [0; 4] });
        let square = fill::Mesh::new(device, "city ground clip", &corners, &[0, 1, 2, 0, 2, 3]);
        let mark = Fill::stencil(init, "city ground clip", MARK);
        let seal = Fill::stencil(init, "city ground clip seal", SEAL);
        let reset = Fill::stencil(init, "city ground clip reset", CLIP_RESET);
        let mark_style = mark.style(device, fill::OPAQUE);
        let reset_style = reset.style(device, fill::OPAQUE);
        let seal_style = seal.style(device, fill::OPAQUE);
        Clip { square, mark, mark_style, seal, seal_style, reset, reset_style }
    }
}

/// `ground-city`'s tiles and their pipelines.
pub struct GroundCity {
    tiles: TileSet<Decoded, CityMeshes>,
    /// The ground shader's areas and lines inside the tile's square ([`SQUARE`]).
    areas: wgpu::RenderPipeline,
    lines: Lines,
    /// The water's stencil ([`WATER_MARK`]), drawn while [`GroundCity::mark_water`] asks.
    water: wgpu::RenderPipeline,
    marks_water: bool,
    /// The bridges' structures.
    structures: BridgeStructures,
    clip: Clip,
    /// The survey's road widths the tiles are decoded with (item R9).
    roads: Roads,
    /// The main roads' conditions, while the sky is today's.
    conditions: Roads,
    fields: Fields,
    shown: bool,
    /// How many squares of ski slopes its tiles were asked for with ([`crate::tiles::TileRuntime::slopes_since`]).
    slopes: usize,
    /// Bridges are still being raised onto the 3D terrain.
    rising: bool,
    /// This frame's tiles in draw order, each with its frame.
    drawn: Vec<(FrameSlot, TileIndex)>,
    /// Those of them whose bridges are drawn.
    bridged: Vec<(FrameSlot, TileIndex)>,
}

impl GroundCity {
    /// The layer, its ground pipelines made with `shader`.
    pub fn new(init: &Init<'_>, shader: &GroundShader) -> Self {
        let roads = Roads::new(super::roads::ROAD_WIDTHS);
        let survey = roads.survey();
        let conditions = Roads::new(super::roads::ROAD_CONDITIONS);
        let states = conditions.survey();
        let fields = Fields::default();
        let lacking = Arc::clone(&fields.lacking);
        let tiles = init.tile_set(
            sources(),
            LodSelect::new(ground_lod(), TILE_SIZE),
            TileSetOptions { max_requests: MAX_REQUESTS, rough_zoom: OMT_ZOOMS.last().copied(), ..Default::default() },
            move |tile, bytes, cancel| {
                if mvt::layers_called(&bytes, FIELDS_TO_COME).next().is_some()
                    && let Some(square) = crop_fields::square(tile)
                {
                    let mut lacking = lacking.lock().unwrap_or_else(PoisonError::into_inner);
                    if !lacking.contains(&square) {
                        lacking.push(square);
                    }
                }
                decode_surveyed(tile, &bytes, &survey, &states, cancel)
            },
        );
        GroundCity {
            tiles,
            areas: shader.areas(init, "city ground areas", SQUARE),
            lines: shader.edged_lines(init, "city ground lines", SQUARE),
            water: shader.water(init, "city ground water", WATER_MARK),
            marks_water: false,
            structures: BridgeStructures::new(init, "city ground bridges", shader),
            clip: Clip::new(init),
            roads,
            conditions,
            fields,
            shown: false,
            slopes: 0,
            rising: false,
            drawn: Vec::new(),
            bridged: Vec::new(),
        }
    }

    /// Whether this frame's draws mark where the water is in the stencil (at night: the lights'
    /// reflections show there alone); whether any water is marked (a tile drawn has some).
    pub fn mark_water(&mut self, on: bool) -> bool {
        self.marks_water = on;
        on && self.drawn.iter().any(|&(_, tile)| self.tiles.get(tile).is_some_and(|m| m.water.index_count() > 0))
    }

    /// The survey's road widths (item R9; tests).
    pub fn roads(&self) -> &Roads {
        &self.roads
    }

    /// The tile set (tests, the overlay).
    pub fn tiles(&self) -> &TileSet<Decoded, CityMeshes> {
        &self.tiles
    }

    /// This frame's tiles in draw order (coarse to fine).
    pub fn drawn(&self) -> impl Iterator<Item = TileIndex> + '_ {
        self.drawn.iter().map(|&(_, tile)| tile)
    }

    /// This frame: the tiles for the camera when `shown` (the realistic map's ground on the flat
    /// map), else none (and the cache dropped, as deck drops the layer).
    pub fn prepare(&mut self, cx: &mut PrepareCx<'_>, shown: bool) {
        let before = std::mem::take(&mut self.drawn);
        let mut bridged = std::mem::take(&mut self.bridged);
        self.shown = shown;
        self.rising = false;
        if !shown {
            if !self.tiles.is_empty() {
                self.tiles.clear();
            }
            return;
        }
        // the survey's roads close in (G:2658); as more come, the tiles they are in take them
        let mut stretches = stretches_come(&mut self.roads, cx);
        if cx.scene.ground.conditions {
            stretches.extend(stretches_come(&mut self.conditions, cx));
        } else if self.conditions.forget() {
            self.tiles.reload_all();
        }
        let slopes = cx.tiles.slopes_since(self.slopes);
        self.slopes += slopes.len();
        if !stretches.is_empty() || !slopes.is_empty() {
            self.tiles.reload_where(|tile| stretches_reach(tile, &stretches) || slopes.iter().any(|square| square.contains(tile)));
        }
        let mut arrived = Vec::new();
        self.tiles.stand_on(&cx.scene.stands_on);
        self.tiles.update(&cx.view.viewport, cx.budget, |tile, decoded| {
            arrived.push(tile);
            upload(&cx.gpu.device, tile, &decoded.0)
        });
        let fields = self.fields.prepare(&*cx.tiles.fetcher(), self.tiles.selected());
        if !fields.is_empty() {
            self.tiles.reload_where(|tile| fields.iter().any(|square| square.contains(tile)));
        }
        self.structures.prepare(cx);
        for (tile, _) in self.tiles.visible() {
            self.drawn.push((cx.tile_frame(tile, 0.0), tile));
        }
        // (as `PrepareCx::update_tiles` notes them for the terrain's covers, but not a coarser tile that
        // goes once the finer ones in it are in: they hid it)
        let is_in = |tiles: &[(FrameSlot, TileIndex)], tile| tiles.iter().any(|t| t.1 == tile);
        let bare = |tile: TileIndex| self.tiles.selected().iter().any(|&t| tile.contains(t) && self.tiles.get(t).is_none());
        note_drawn_changes(arrived.into_iter().filter(|&t| is_in(&before, t)));
        note_drawn_changes(self.drawn.iter().map(|d| d.1).filter(|&t| !is_in(&before, t)));
        note_drawn_changes(before.iter().map(|b| b.1).filter(|&t| !is_in(&self.drawn, t) && bare(t)));
        // (no stencil clips the bridges, and a coarser tile standing in has the same ones as the finer
        // in it: while some are still to come, whichever drew them last frame goes on)
        bridged.retain(|b| self.drawn.iter().any(|d| d.1 == b.1));
        let loading = !self.tiles.is_loaded();
        for &(slot, tile) in &self.drawn {
            let mut others = bridged.iter().filter(|b| b.1.z > tile.z).chain(&self.bridged);
            if loading && others.any(|b| tile.contains(b.1) || b.1.contains(tile)) {
                continue;
            }
            if self.tiles.get(tile).is_some_and(|m| m.structures.is_some() || m.standing.is_some()) {
                self.bridged.push((slot, tile));
            }
        }
        for &(_, tile) in &self.drawn {
            let Some(m) = self.tiles.get_mut(tile) else { continue };
            if !cx.scene.terrain.shown {
                self.structures.shade(&cx.gpu.device, m.structures.as_mut());
            } else if let Some(standing) = &mut m.standing {
                self.rising |= standing.stand(&cx.gpu.device, &cx.tiles.pool, tile, &cx.scene.stands_on);
            }
        }
    }

    /// Each tile's passes and bridges inside its square, after `shader`'s `prepare` this frame; then
    /// `under`'s coarse tiles in what no tile has filled.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, under: &GroundGlobe) {
        let clip = &self.clip;
        pass.set_stencil_reference(REFERENCE);
        for &(slot, tile) in self.drawn.iter().rev().filter(|(_, t)| cx.meets(*t)) {
            let Some(m) = self.tiles.get(tile) else { continue };
            let width = line_width(tile);
            clip.mark.draw(pass, cx, slot, &clip.mark_style, &clip.square);
            if m.areas.index_count() > 0 {
                shader.begin(pass, &self.areas, width);
                shader.draw_areas(pass, cx, slot, &m.areas);
            }
            if self.marks_water && m.water.index_count() > 0 {
                shader.begin(pass, &self.water, width);
                shader.draw_areas(pass, cx, slot, &m.water);
            }
            if cx.scene.terrain.shown {
                // (a road runs on a little under its deck: over its own round end, under a road that passes there)
                shader.draw_edged(pass, cx, &self.lines, (slot, tile), [&m.edges, &m.feet[0]], width);
                shader.draw_edged(pass, cx, &self.lines, (slot, tile), [&m.feet[1], &m.lines], width);
            } else {
                shader.draw_edged(pass, cx, &self.lines, (slot, tile), [&m.edges, &m.lines], width);
            }
            self.structures.draw_shadows(pass, cx, slot, m.structures.as_ref());
            // (those that stand, on the 3D terrain or without it, are drawn after all the ground)
            let stands = if cx.scene.terrain.shown { m.standing.is_some() } else { m.structures.is_some() };
            if !stands && (!m.bridge_edges.is_empty() || !m.bridge_lines.is_empty()) {
                shader.begin(pass, &self.lines.whole, width);
                shader.draw_lines(pass, cx, slot, &m.bridge_edges);
                shader.draw_lines(pass, cx, slot, &m.bridge_lines);
            }
            clip.seal.draw(pass, cx, slot, &clip.seal_style, &clip.square);
        }
        let under = || under.drawn().rev().filter(|(_, t, _)| cx.meets(*t));
        for (slot, tile, m) in under() {
            clip.mark.draw(pass, cx, slot, &clip.mark_style, &clip.square);
            if m.areas.index_count() > 0 {
                shader.begin(pass, &self.areas, LineWidth::Hairline);
                shader.draw_areas(pass, cx, slot, &m.areas);
            }
            shader.draw_edged(pass, cx, &self.lines, (slot, tile), [&m.edges, &m.lines], LineWidth::Hairline);
            clip.seal.draw(pass, cx, slot, &clip.seal_style, &clip.square);
        }
        // (the low bits back to 0 for what is drawn after, and the reference with them)
        let drawn = self.drawn.iter().filter(|(_, t)| cx.meets(*t)).map(|&(slot, _)| slot);
        for slot in drawn.chain(under().map(|(slot, ..)| slot)) {
            clip.reset.draw(pass, cx, slot, &clip.reset_style, &clip.square);
        }
        pass.set_stencil_reference(SHADOW_STENCIL_REFERENCE);
        if !cx.scene.terrain.shown {
            for &(slot, tile) in &self.bridged {
                let Some(m) = self.tiles.get(tile) else { continue };
                self.structures.draw_flat(pass, cx, shader, (slot, tile), m.structures.as_ref(), [&m.bridge_edges, &m.bridge_lines], line_width(tile));
            }
        }
    }

    /// The bridges standing on the 3D terrain (the map pass).
    pub fn draw_standing(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader) {
        for &(slot, tile) in &self.bridged {
            if let Some(standing) = self.tiles.get(tile).and_then(|m| m.standing.as_ref()) {
                self.structures.draw_standing(pass, cx, shader, (slot, tile), standing, line_width(tile));
            }
        }
    }

    /// Whether tiles in view (or the survey's roads) are still to come.
    pub fn pending(&self) -> bool {
        self.shown && (self.tiles.loading() || self.roads.pending() || self.conditions.pending() || !self.fields.asking.is_empty() || self.rising)
    }
}

/// A debug view of the tiles a [`GroundCity`] draws: each one's square, half see-through, in its
/// [`TileOverlay::colour`], drawn without a clip (so a place two tiles cover shows twice).
pub struct TileOverlay {
    fill: Fill,
    style: fill::Style,
    /// Each drawn tile's square in its colour.
    squares: HashMap<TileIndex, fill::Mesh<fill::Vertex>>,
}

impl TileOverlay {
    /// The overlay's alpha (128 of 255).
    pub const ALPHA: u8 = 128;

    pub fn new(init: &Init<'_>) -> Self {
        let fill = Fill::new(init, "city ground tile overlay", DrawState::SURFACE_NO_CULL);
        let style = fill.style(&init.gpu.device, fill::OPAQUE);
        TileOverlay { fill, style, squares: HashMap::new() }
    }

    /// A tile's colour: red full, green its zoom × 15, blue full on the tiles whose column and
    /// row add up to an odd number (a checkerboard at each zoom), alpha [`Self::ALPHA`].
    pub fn colour(tile: TileIndex) -> [u8; 4] {
        let odd = (tile.x + tile.y) % 2 == 1;
        [255, (tile.z * 15).min(255) as u8, if odd { 255 } else { 0 }, Self::ALPHA]
    }

    /// The squares of the tiles `city` draws this frame (after its `prepare`).
    pub fn prepare(&mut self, cx: &PrepareCx<'_>, city: &GroundCity) {
        let device = &cx.gpu.device;
        self.squares.retain(|tile, _| city.drawn.iter().any(|&(_, t)| t == *tile));
        for &(_, tile) in &city.drawn {
            self.squares.entry(tile).or_insert_with(|| {
                let color = Self::colour(tile);
                let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]].map(|[u, v]| fill::Vertex { position: [u, v, 0.0], color });
                fill::Mesh::new(device, "city ground tile overlay", &corners, &[0, 1, 2, 0, 2, 3])
            });
        }
    }

    /// The square of each tile `city` draws this frame, in its colour.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, city: &GroundCity) {
        for &(slot, tile) in &city.drawn {
            if let Some(square) = self.squares.get(&tile) {
                self.fill.draw(pass, cx, slot, &self.style, square);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};

    use rustradar_core::geo::Basemap;
    use rustradar_core::model::RoadPiece;
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::{ViewState, lng_lat_to_world, world_to_lng_lat};
    use rustradar_scene::geom::path::LocalMercator;
    use rustradar_scene::ground::WATER_ID;

    use super::super::roads::ROAD_WIDTHS;
    use super::*;
    use crate::frame::ViewFrame;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_waiting, render_with};
    use crate::io::{DirTiles, FetchRequest, FetchResult, TileFetcher};
    use crate::layers::{Layer, Pass, earth, ground, sky};
    use crate::renderer::{MapRenderer, SceneInput};
    use crate::target::CLEAR_RGB;

    /// 2026-06-21 10:00 UTC: noon in Stockholm.
    const MIDSUMMER: f64 = 1_782_036_000_000.0;
    /// V5 (plan section 8): Stockholm city, pitched, on a 1440 × 900 canvas.
    const V5: ViewState = ViewState { latitude: 59.3293, longitude: 18.0686, zoom: 15.5, pitch: 60.0, bearing: 20.0, position: None };
    const SIZE: [f64; 2] = [1440.0, 900.0];

    /// A tile's water is a mesh of its own: its water's triangles alone (a lake's two, the land's
    /// and a mixed one left out), their vertices renumbered from 0, each once; a tile without has
    /// none.
    #[test]
    fn a_tile_s_water_is_a_mesh_of_its_own() {
        let v = |x: f32, surface: u8| GroundVertex { position: [x, 0.0, 0.0], tint: [255; 3], surface };
        let tile = GroundTile {
            vertices: vec![v(0.0, 2), v(1.0, 2), v(2.0, 2), v(3.0, WATER_ID), v(4.0, WATER_ID), v(5.0, WATER_ID), v(6.0, WATER_ID)],
            indices: vec![0, 1, 2, 3, 4, 5, 4, 5, 6, 2, 3, 4],
            ..GroundTile::default()
        };
        let (vertices, indices) = water_areas(&tile);
        assert_eq!(indices, [0, 1, 2, 1, 2, 3]);
        assert_eq!(vertices.iter().map(|v| v.position[0]).collect::<Vec<_>>(), [3.0, 4.0, 5.0, 6.0]);
        let land = GroundTile { indices: vec![0, 1, 2], ..tile };
        assert!(water_areas(&land).1.is_empty());
    }

    fn shots_dir() -> PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    /// The source a city tile comes from.
    fn source_of(tile: TileIndex) -> &'static str {
        if tile.z == SGL_ZOOM { io::STREETS_GL } else { io::OPENFREEMAP }
    }

    /// Whether `drawn` covers every place of `selected` once at most: no drawn tile lies in
    /// another, and every selected tile lies in a drawn one or is covered whole by drawn finer
    /// ones.
    fn partition(drawn: &[TileIndex], selected: &[TileIndex]) -> Result<(), String> {
        for (i, &a) in drawn.iter().enumerate() {
            if let Some(&b) = drawn[i + 1..].iter().find(|&&b| a.contains(b) || b.contains(a)) {
                return Err(format!("{a:?} and {b:?} are both drawn"));
            }
        }
        gaps(drawn, selected)
    }

    fn covered(tile: TileIndex, drawn: &[TileIndex]) -> bool {
        if drawn.iter().any(|d| d.contains(tile)) {
            return true;
        }
        tile.z < 20 && drawn.iter().any(|&d| tile.contains(d)) && tile.children().iter().all(|&c| covered(c, drawn))
    }

    /// Whether every place of `selected` lies under a drawn tile.
    fn gaps(drawn: &[TileIndex], selected: &[TileIndex]) -> Result<(), String> {
        match selected.iter().find(|&&s| !covered(s, drawn)) {
            Some(gap) => Err(format!("nothing drawn over {gap:?}")),
            None => Ok(()),
        }
    }

    /// The tile of `drawn` holding the point `[lon, lat]`.
    fn tile_at(drawn: &[TileIndex], lng_lat: [f64; 2]) -> Option<TileIndex> {
        let [x, y] = lng_lat_to_world(lng_lat);
        drawn.iter().copied().find(|t| {
            let n = 2f64.powi(t.z as i32);
            let (tx, ty) = (x / 512.0 * n, (512.0 - y) / 512.0 * n);
            tx.floor() == f64::from(t.x) && ty.floor() == f64::from(t.y)
        })
    }

    /// What the overlay layer saw each frame.
    #[derive(Debug, Default, Clone)]
    struct Seen {
        drawn: Vec<TileIndex>,
        /// Those of them whose bridges are drawn.
        bridged: Vec<TileIndex>,
        selected: Vec<TileIndex>,
        /// Selected tiles still on their way.
        loading: Vec<TileIndex>,
        /// Tiles cached, and those of them loading ahead.
        cached: usize,
        ahead: usize,
    }

    /// A layer of its own for the tests: the city ground's tiles (shown on the flat map whatever
    /// the scene says) drawn as [`TileOverlay`]'s squares, noting what it drew.
    struct Overlay {
        city: GroundCity,
        overlay: TileOverlay,
        seen: Arc<Mutex<Seen>>,
    }

    impl Overlay {
        fn new(renderer: &MapRenderer, gpu: &crate::gpu::Gpu) -> (Self, Arc<Mutex<Seen>>) {
            let init = renderer.init(gpu);
            let shader = GroundShader::new(&init, "test ground");
            let seen = Arc::new(Mutex::new(Seen::default()));
            (Overlay { city: GroundCity::new(&init, &shader), overlay: TileOverlay::new(&init), seen: seen.clone() }, seen)
        }
    }

    impl Layer for Overlay {
        fn name(&self) -> &'static str {
            "city ground tile overlay"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.city.prepare(cx, !cx.view.is_globe());
            self.overlay.prepare(cx, &self.city);
            let tiles = self.city.tiles();
            let selected = tiles.selected().to_vec();
            let loading = selected.iter().copied().filter(|&t| matches!(tiles.state(t), Some(s) if !matches!(s, crate::tiles::TileState::Loaded | crate::tiles::TileState::Empty | crate::tiles::TileState::Failed))).collect();
            let cached = tiles.len();
            let ahead = tiles.cached().filter(|&t| tiles.is_ahead(t)).count();
            let bridged = self.city.bridged.iter().map(|b| b.1).collect();
            *self.seen.lock().unwrap() = Seen { drawn: self.city.drawn().collect(), bridged, selected, loading, cached, ahead };
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            if cx.pass == Pass::Map {
                self.overlay.draw(pass, cx, &self.city);
            }
        }

        fn pending(&self) -> bool {
            self.city.pending()
        }
    }

    #[test]
    fn the_lod_and_the_sources_are_today_s() {
        let lod = ground_lod();
        assert_eq!(lod.levels, [9, 10, 11, 12, 13, 14, 16]);
        assert_eq!((lod.bias, lod.max_distance), (0.5, 80_000.0));
        let sources = sources();
        let serving = |z: u32| sources.iter().filter(|s| s.zooms.as_ref().is_some_and(|zooms| zooms.contains(&z))).map(|s| &*s.name).collect::<Vec<_>>();
        for z in 9..=14 {
            assert_eq!(serving(z), [io::OPENFREEMAP], "zoom {z}");
        }
        assert_eq!(serving(16), [io::STREETS_GL]);
        assert!(serving(15).is_empty() && serving(8).is_empty());
        assert_eq!(line_width(TileIndex::new(36057, 19273, 16)), LineWidth::Exact);
        assert_eq!(line_width(TileIndex::new(9014, 4818, 14)), LineWidth::Hairline);
        assert!(DECKS.depth_write && DECKS.cull.is_none() && DECKS.stencil == CLIPPED.stencil);
    }

    /// A tile decodes by its zoom's source: OpenMapTiles' layers below 16, Streets GL's at 16, the
    /// flat map's way (a Streets GL tile has its fields, gardens and roads; a bridge raised).
    #[test]
    fn a_tile_decodes_from_its_zoom_s_source() {
        let fixtures = DirTiles::fixtures();
        let omt = TileIndex::new(9014, 4818, 14);
        let bytes = fixtures.read(io::OPENFREEMAP, omt).expect("read").expect("a V5 tile");
        let decoded = decode(omt, &bytes, &Cancel::new()).expect("decoded").expect("ground");
        assert!(!decoded.0.indices.is_empty() && !decoded.0.lines.is_empty());
        assert_eq!(decoded.0, tess::tessellate(omt, &bytes, &GROUND_LAYERS, true, &|| false).expect("tessellated"));
        let sgl = fixtures.tiles(io::STREETS_GL).into_iter().find(|&t| matches!(fixtures.held(io::STREETS_GL, t), io::Held::Tile(_))).expect("a Streets GL tile");
        let bytes = fixtures.read(io::STREETS_GL, sgl).expect("read").expect("a tile");
        let decoded = decode(sgl, &bytes, &Cancel::new()).expect("decoded").expect("ground");
        assert_eq!(decoded.0, tess::tessellate(sgl, &bytes, &SGL_GROUND_LAYERS, true, &|| false).expect("tessellated"));
        // (OpenMapTiles' layers are not in a Streets GL tile as its server sends it, without the bridges)
        let io::Held::Tile(path) = fixtures.held(io::STREETS_GL, sgl) else { unreachable!() };
        assert!(matches!(decode(TileIndex::new(sgl.x / 4, sgl.y / 4, 14), &std::fs::read(path).unwrap(), &Cancel::new()), Ok(None)));
        assert!(matches!(decode(omt, &[], &Cancel::new()), Ok(None)));
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(decode(sgl, &bytes, &cancel).is_err());
    }

    /// The overlay's colour channel of a pixel covered `n` times by squares of value `v` over the
    /// map's clear colour.
    fn layered(v: u8, n: u32) -> f64 {
        let a = f64::from(TileOverlay::ALPHA) / 255.0;
        (0..n).fold(f64::from(CLEAR_RGB[0]), |c, _| f64::from(v) * a + c * (1.0 - a))
    }

    /// A fetcher with a tile everywhere: every OpenMapTiles request gets one fixture tile's bytes,
    /// every Streets GL request another's (what is in them does not matter to the overlay; each
    /// decodes to something). Streets GL's answers can be held back.
    struct Everywhere {
        omt: Vec<u8>,
        sgl: Vec<u8>,
        /// While `Some`, Streets GL's requests wait here.
        held: Mutex<Option<Vec<Sender<FetchResult>>>>,
        /// Every other Streets GL tile (by column and row) is empty.
        half: AtomicBool,
    }

    impl Everywhere {
        fn new(hold: bool) -> Arc<Self> {
            let fixtures = DirTiles::fixtures();
            let bytes = |source: &str, tile: TileIndex| fixtures.read(source, tile).expect("read").expect("a fixture tile");
            Arc::new(Everywhere {
                omt: bytes(io::OPENFREEMAP, TileIndex::new(9014, 4818, 14)),
                sgl: bytes(io::STREETS_GL, TileIndex::new(36057, 19273, 16)),
                held: Mutex::new(hold.then(Vec::new)),
                half: AtomicBool::new(false),
            })
        }

        fn hold(&self) {
            self.held.lock().unwrap().get_or_insert_with(Vec::new);
        }

        /// Answers every Streets GL request held, and goes on holding.
        fn answer(&self) {
            for tx in self.held.lock().unwrap().iter_mut().flat_map(|held| held.drain(..)) {
                let _ = tx.send(Ok(Some(self.sgl.clone())));
            }
        }

        /// Answers every Streets GL request held, and holds no more.
        fn release(&self) {
            for tx in self.held.lock().unwrap().take().unwrap_or_default() {
                let _ = tx.send(Ok(Some(self.sgl.clone())));
            }
        }
    }

    impl TileFetcher for Everywhere {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            let (tx, rx) = mpsc::channel();
            if &*request.source == io::STREETS_GL {
                if self.half.load(Ordering::Relaxed) && (request.tile.x + request.tile.y).is_multiple_of(2) {
                    let _ = tx.send(Ok(None));
                    return rx;
                }
                if let Some(waiting) = self.held.lock().unwrap().as_mut() {
                    waiting.push(tx);
                    return rx;
                }
                let _ = tx.send(Ok(Some(self.sgl.clone())));
            } else {
                // (the ground rails, the road widths, the land cover: nothing)
                let _ = tx.send(Ok((&*request.source == io::OPENFREEMAP).then(|| self.omt.clone())));
            }
            rx
        }
    }

    /// A renderer drawing nothing but the city ground's [`TileOverlay`] (over the map's clear
    /// colour), its tiles from `fetcher`.
    fn overlay_renderer(gpu: &crate::gpu::Gpu, fetcher: Arc<dyn TileFetcher>) -> (MapRenderer, Arc<Mutex<Seen>>) {
        let mut renderer = MapRenderer::new(gpu, FORMAT);
        renderer.set_tiles(fetcher, None);
        let (overlay, seen) = Overlay::new(&renderer, gpu);
        renderer.add_layer(Box::new(overlay));
        (renderer, seen)
    }

    /// The realistic map's scene of `view` with nothing shown (the overlay draws on its own).
    fn bare(view: ViewState) -> SceneInput {
        let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = MIDSUMMER;
        scene
    }

    /// The overlay's checks on `image` of `view`: every pixel whose point on the ground lies in a
    /// selected tile is covered exactly once, every other pixel not at all (none twice anywhere),
    /// and each pixel's colour is that of the drawn tile the CPU finds under it. Rows above
    /// `ground_from` (the horizon's neighbourhood) are only checked not to be covered twice. The
    /// zoom drawn at each pixel of the middle column, bottom to top.
    fn check_overlay(image: &Image, view: &ViewState, seen: &Seen, ground_from: u32) -> Vec<u32> {
        let Seen { drawn, selected, .. } = seen;
        partition(drawn, selected).expect("the tiles drawn cover the selection once");
        let frame = ViewFrame::new(view, SIZE, 1.0, 0.0);
        let point = |x: f64, y: f64| frame.viewport.unproject([x, y], 0.0);
        let (once, twice) = (layered(255, 1), layered(255, 2));
        let (mut gaps, mut doubles, mut strays, mut checked, mut wrong) = (0, 0, 0, 0, Vec::new());
        for y in 0..image.height {
            for x in 0..image.width {
                let p = image.pixel(x, y);
                let r = f64::from(p[0]);
                if (r - twice).abs() < (r - once).abs() {
                    doubles += 1;
                }
                if y < ground_from || x % 3 != 0 || y % 3 != 0 {
                    continue;
                }
                let (fx, fy) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                let in_selection = tile_at(selected, point(fx, fy)).is_some();
                // (not within a pixel and a half of a tile's edge: a seam blends two squares)
                let near_edge = [(-1.5, 0.0), (1.5, 0.0), (0.0, -1.5), (0.0, 1.5)].iter().any(|&(dx, dy)| tile_at(drawn, point(fx + dx, fy + dy)) != tile_at(drawn, point(fx, fy)));
                let covered = (r - once).abs() <= 8.0;
                if in_selection && !covered && !near_edge {
                    gaps += 1;
                }
                if !in_selection && (r - f64::from(CLEAR_RGB[0])).abs() > 8.0 && !near_edge {
                    strays += 1;
                }
                if let Some(tile) = tile_at(drawn, point(fx, fy))
                    && !near_edge
                {
                    checked += 1;
                    let want = TileOverlay::colour(tile);
                    if (1..3).any(|c| (f64::from(p[c]) - layered(want[c], 1)).abs() > 4.0) {
                        wrong.push(([x, y], tile, p));
                    }
                }
            }
        }
        eprintln!(
            "{} tiles drawn; {checked} pixels checked: {gaps} uncovered in the selection, {strays} covered outside it, {doubles} covered twice, {} of another tile's colour {:?}",
            drawn.len(),
            wrong.len(),
            &wrong[..wrong.len().min(4)]
        );
        assert!(checked > 10_000);
        assert_eq!((gaps, strays, doubles), (0, 0, 0));
        assert!(wrong.is_empty());
        (ground_from..image.height).rev().step_by(10).filter_map(|y| tile_at(drawn, point(720.5, f64::from(y) + 0.5)).map(|t| t.z)).collect()
    }

    /// The zooms drawn, with how many tiles each.
    fn by_zoom(drawn: &[TileIndex]) -> BTreeMap<u32, usize> {
        let mut zooms = BTreeMap::new();
        for t in drawn {
            *zooms.entry(t.z).or_default() += 1;
        }
        zooms
    }

    /// R3's acceptance, by the tile-id overlay, at V5 from the fixtures: each tile the city ground
    /// draws is a half see-through square in its own colour. Every pixel is covered exactly once
    /// (no gap, no place drawn twice) by the tile the CPU finds on the ground under it, every
    /// tile the selection asked for is in, and none is missing from the fixtures. At V5 every
    /// tile is near enough for Streets GL's zoom 16 (the farthest ground in view, at the top, is
    /// 3.7 view heights from the camera: the LOD wants zoom 15.5 and up there, and 16 is the next
    /// level), as in today's app; [`tilted_to_75_near_tiles_are_zoom_16_and_far_ones_coarser`]
    /// sees the coarser levels further off.
    #[test]
    fn v5_from_the_fixtures_is_streets_gl_s_zoom_16_drawn_once_over() {
        let Some(gpu) = gpu() else { return };
        let fixtures = Arc::new(DirTiles::fixtures());
        let (mut renderer, seen) = overlay_renderer(&gpu, fixtures.clone());
        let image = render_with(&gpu, &mut renderer, &bare(V5), 1.0).expect("rendered");
        image.save_png(&shots_dir().join("r3-city-overlay-v5.png")).expect("png");
        assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
        assert!(fixtures.misses().is_empty(), "tiles the fixtures lack: {:?}", fixtures.misses());
        let seen = seen.lock().unwrap().clone();
        eprintln!("V5: tiles drawn by zoom {:?}", by_zoom(&seen.drawn));
        assert_eq!(seen.drawn.iter().copied().collect::<HashSet<_>>(), seen.selected.iter().copied().collect::<HashSet<_>>(), "every selected tile is in");
        assert!(seen.drawn.iter().all(|t| t.z == SGL_ZOOM), "{:?}", by_zoom(&seen.drawn));
        let zooms = check_overlay(&image, &V5, &seen, 0);
        assert!(zooms.iter().all(|&z| z == SGL_ZOOM));
    }

    /// The tile-id overlay at V5 tilted to the realistic map's 75° (the horizon in view): near
    /// tiles are Streets GL's zoom 16, and further off OpenMapTiles' 14 and 13 (up to deck's far
    /// plane, 15 view heights out), each
    /// level further up the screen no finer than the one below it; every pixel of the ground in
    /// the selection is covered once by the tile under it, the far ground past it (and the sky)
    /// by none. (Every tile from [`Everywhere`]: the fixtures hold V5's tiles only.)
    #[test]
    fn tilted_to_75_near_tiles_are_zoom_16_and_far_ones_coarser() {
        let Some(gpu) = gpu() else { return };
        let (mut renderer, seen) = overlay_renderer(&gpu, Everywhere::new(false));
        let view = ViewState { pitch: 75.0, ..V5 };
        let image = render_with(&gpu, &mut renderer, &bare(view), 1.0).expect("rendered");
        image.save_png(&shots_dir().join("r3-city-overlay-v5-75.png")).expect("png");
        assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
        let seen = seen.lock().unwrap().clone();
        let zooms = by_zoom(&seen.drawn);
        eprintln!("V5 at 75°: tiles drawn by zoom {zooms:?}");
        assert_eq!(seen.drawn.iter().copied().collect::<HashSet<_>>(), seen.selected.iter().copied().collect::<HashSet<_>>());
        // (deck's far plane is 10 camera heights out: nothing past 15 view heights, where the LOD
        // wants 13)
        assert!(zooms.contains_key(&SGL_ZOOM) && zooms.contains_key(&14) && zooms.contains_key(&13), "{zooms:?}");
        assert!(!zooms.contains_key(&15) && zooms.keys().all(|&z| z >= 13));
        // the horizon is 0.098 of the height down at 75° (fovy 36.87°): the ground from 0.15
        let column = check_overlay(&image, &view, &seen, 135);
        eprintln!("zooms up the middle: {column:?}");
        assert_eq!(column[0], SGL_ZOOM);
        assert!(column.windows(2).all(|w| w[1] <= w[0]), "{column:?}");
        assert!(*column.last().expect("rows") <= 13);
    }

    /// Zooming in (§13.4): while Streets GL's zoom 16 tiles are on their way, the coarser tiles
    /// already in stand in for them (no gap); once they are in, they are drawn and the coarser ones
    /// over them are not.
    #[test]
    fn zooming_in_the_coarser_tiles_stand_in_until_the_finer_are_in() {
        let Some(gpu) = gpu() else { return };
        let fetcher = Everywhere::new(false);
        let (mut renderer, seen) = overlay_renderer(&gpu, fetcher.clone());
        // at zoom 13 the tiles in view are OpenMapTiles' 14 and coarser (even straight under the
        // camera, 0.75 view heights away, the LOD wants 14)
        let far = ViewState { zoom: 13.0, ..V5 };
        render_with(&gpu, &mut renderer, &bare(far), 1.0).expect("rendered");
        let before = seen.lock().unwrap().clone();
        eprintln!("at zoom 13: {:?}", by_zoom(&before.drawn));
        assert!(before.drawn.iter().all(|t| t.z <= 14) && before.drawn.iter().any(|t| t.z == 14));
        partition(&before.drawn, &before.selected).expect("covered once");
        // in to V5 with Streets GL holding its tiles back
        fetcher.hold();
        renderer.update(bare(V5));
        let mut stand_ins = 0;
        for frame in 0..30 {
            renderer.prepare(&gpu, MIDSUMMER);
            let now = seen.lock().unwrap().clone();
            if frame == 0 {
                // (the view a level further in, zoom 16.5, asked for ahead: §13.3)
                assert!(now.ahead > 0, "nothing loads ahead while zooming in");
            }
            let fine: Vec<TileIndex> = now.selected.iter().copied().filter(|t| t.z == SGL_ZOOM).collect();
            assert!(!fine.is_empty() && fine.iter().all(|t| now.loading.contains(t)), "zoom 16's tiles are held back");
            assert!(now.drawn.iter().all(|t| t.z <= 14), "a zoom-16 tile drawn while held: {:?}", by_zoom(&now.drawn));
            // each zoom-16 tile wanted has a coarser one drawn over its place
            gaps(&now.drawn, &fine).unwrap_or_else(|e| panic!("frame {frame}: {e}"));
            stand_ins = now.drawn.iter().filter(|d| fine.iter().any(|&f| d.contains(f))).count();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        eprintln!("{stand_ins} coarser tiles stood in for zoom 16's while they were held");
        assert!(stand_ins > 0);
        // they come in: drawn, and nothing coarser over them
        fetcher.release();
        render_with(&gpu, &mut renderer, &bare(V5), 1.0).expect("rendered");
        let after = seen.lock().unwrap().clone();
        assert!(after.drawn.iter().all(|t| t.z == SGL_ZOOM), "{:?}", by_zoom(&after.drawn));
        partition(&after.drawn, &after.selected).expect("covered once");
        assert_eq!(after.drawn.len(), after.selected.len());
    }

    /// Where somebody watches, OpenMapTiles' zoom 14 stands in at once for Streets GL's tiles still to
    /// come: no gap and no bridge twice while they come in, none that was there gone on the way, and
    /// nothing of it in the finished picture.
    #[test]
    fn the_rough_ground_shows_at_once_and_is_gone_once_the_detail_is_in() {
        let Some(gpu) = gpu() else { return };
        let fetcher = Everywhere::new(true);
        let (mut renderer, seen) = overlay_renderer(&gpu, fetcher.clone());
        renderer.set_tiles(fetcher.clone(), Some(Arc::new(|| ())));
        let wait = |renderer: &mut MapRenderer, done: &dyn Fn(&Seen) -> bool| {
            for _ in 0..1000 {
                renderer.prepare(&gpu, MIDSUMMER);
                let now = seen.lock().unwrap().clone();
                partition(&now.bridged, &[]).expect("each bridge once");
                if done(&now) {
                    return now;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("not in 1000 frames: {:?}", seen.lock().unwrap());
        };
        let scene = |view| SceneInput { ground: ground::Input::SHOWN, ..bare(view) };
        let fine = |tiles: &[TileIndex]| tiles.iter().filter(|t| t.z == SGL_ZOOM).count();
        renderer.update(scene(V5));
        let rough = wait(&mut renderer, &|s| !s.drawn.is_empty() && gaps(&s.drawn, &s.selected).is_ok());
        assert!(rough.drawn.iter().all(|t| t.z == 14) && rough.bridged == rough.drawn && rough.loading == rough.selected && renderer.pending());
        // some of the detail in: the rough ground still over the rest, its bridges too
        fetcher.answer();
        let some = wait(&mut renderer, &|s| fine(&s.drawn) > 0);
        assert!(gaps(&some.drawn, &some.selected).is_ok() && fine(&some.bridged) == 0 && renderer.pending());
        fetcher.release();
        let all = wait(&mut renderer, &|s| s.loading.is_empty());
        assert_eq!(all.drawn.len(), all.selected.len());
        // moved on, the detail drawn already keeps its bridges
        fetcher.hold();
        let moved = ViewState { longitude: V5.longitude + 0.01, ..V5 };
        renderer.update(scene(moved));
        let now = wait(&mut renderer, &|s| gaps(&s.drawn, &s.selected).is_ok());
        assert!(!now.loading.is_empty() && fine(&now.bridged) > 0 && all.bridged.iter().filter(|t| now.drawn.contains(t)).all(|t| now.bridged.contains(t)), "{now:?}");
        fetcher.release();
        // finished, as where nobody watches
        let image = render_with(&gpu, &mut renderer, &scene(moved), 1.0).expect("rendered");
        let (mut plain, unwatched) = overlay_renderer(&gpu, fetcher);
        assert!(image == render_with(&gpu, &mut plain, &scene(moved), 1.0).expect("rendered"), "the rough ground shows in the finished picture");
        let tiles = |s: &Mutex<Seen>| {
            let Seen { mut drawn, mut bridged, .. } = s.lock().unwrap().clone();
            drawn.sort_by_key(|t| t.id());
            bridged.sort_by_key(|t| t.id());
            (drawn, bridged)
        };
        assert_eq!(tiles(&seen), tiles(&unwatched));
    }

    /// [`Everywhere`], what comes behind the ground held: the crop fields (its tiles say they are to come,
    /// but for the squares `kept`) and the survey's roads.
    struct Behind {
        ground: Arc<Everywhere>,
        kept: Mutex<Vec<TileIndex>>,
        held: Mutex<Vec<(TileIndex, Sender<FetchResult>)>>,
        /// The ground's tiles asked for.
        asked: Mutex<Vec<TileIndex>>,
    }

    impl TileFetcher for Behind {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            let tile = request.tile;
            if tile.z == crop_fields::ZOOM || &*request.source == ROAD_WIDTHS {
                let (tx, rx) = mpsc::channel();
                self.held.lock().unwrap().push((tile, tx));
                return rx;
            }
            self.asked.lock().unwrap().push(tile);
            let bytes = self.ground.fetch(request).recv().unwrap().unwrap().unwrap();
            let kept = crop_fields::square(tile).is_none_or(|square| self.kept.lock().unwrap().contains(&square));
            io::answered(Ok(Some(if kept { bytes } else { mvt::with_areas(bytes, FIELDS_TO_COME, 4096, &[]) })))
        }
    }

    /// The ground is there without the crop fields still to come, a few of whose squares are asked for
    /// at a time. A square of fields, of surveyed roads or of ski slopes that comes has the tiles it
    /// reaches asked for again and no other, one without anything in it none.
    #[test]
    fn what_comes_behind_the_ground_reloads_only_the_tiles_it_reaches() {
        let Some(gpu) = gpu() else { return };
        let fetcher = Arc::new(Behind { ground: Everywhere::new(false), kept: Default::default(), held: Default::default(), asked: Default::default() });
        let (mut renderer, seen) = overlay_renderer(&gpu, fetcher.clone());
        renderer.update(bare(V5));
        // the ground's tiles asked for until nothing but what is held is still to come
        let settle = |renderer: &mut MapRenderer| {
            for _ in 0..40 {
                renderer.prepare(&gpu, MIDSUMMER);
                renderer.tiles().pool.wait_idle();
            }
            let mut asked = std::mem::take(&mut *fetcher.asked.lock().unwrap());
            asked.sort_by_key(|t| t.id());
            asked
        };
        let all = settle(&mut renderer);
        let now = seen.lock().unwrap().clone();
        assert!(now.loading.is_empty() && now.drawn.len() == now.selected.len() && all.len() == all.iter().collect::<HashSet<_>>().len() && renderer.pending());
        let of = |reached: &dyn Fn(TileIndex) -> bool| all.iter().copied().filter(|&t| reached(t)).collect::<Vec<_>>();
        let held = |fields: bool| fetcher.held.lock().unwrap().extract_if(.., |(t, _)| (t.z == crop_fields::ZOOM) == fields).collect::<Vec<_>>();
        let mut fields = held(true);
        assert_eq!(fields.len(), FIELDS_AT_ONCE);
        let mut came = Vec::new();
        while let Some((square, tx)) = fields.pop() {
            let some = came.is_empty();
            fetcher.kept.lock().unwrap().push(square);
            tx.send(Ok(Some(if some { b"fields".to_vec() } else { Vec::new() }))).unwrap();
            assert_eq!(settle(&mut renderer), if some { of(&|t| square.contains(t)) } else { Vec::new() }, "{square:?}");
            came.extend(of(&|t| square.contains(t)));
            fields.extend(held(true));
        }
        assert!(came.len() == all.len() && renderer.pending());
        let tile = all[all.len() / 2];
        let b = tile.bounds();
        let at = |x: f64| [b.west + (b.east - b.west) * x, (b.north + b.south) / 2.0];
        for (i, (_, tx)) in held(false).into_iter().enumerate() {
            let line = [vec![at(0.4), at(0.6)], vec![at(0.7), at(0.9)]].into_iter().nth(i);
            let stretch = |line| serde_json::to_vec(&[RoadPiece { line, width: 9.0, ..Default::default() }]).unwrap();
            let reached = [of(&|t| t == tile), of(&|t| t.y == tile.y && (t.x == tile.x || t.x == tile.x + 1))].into_iter().nth(i);
            tx.send(Ok(line.map(stretch))).unwrap();
            assert_eq!(settle(&mut renderer), reached.unwrap_or_default());
        }
        assert!(!renderer.pending() && fetcher.held.lock().unwrap().is_empty());
        let slope = TileIndex::new(tile.x >> 1, tile.y >> 1, tile.z - 1);
        renderer.tiles().slopes_came(slope);
        assert_eq!(settle(&mut renderer), of(&|t| slope.contains(t)));
        renderer.tiles().slopes_came(slope);
        assert_eq!(settle(&mut renderer), []);
    }

    /// Zooming in, each zoom-16 tile shows as soon as it is in, without waiting for its neighbours:
    /// with every other one empty (as one still to come), the others look as they do once all are
    /// in, and the coarser tile fills the empty ones' places.
    #[test]
    fn each_zoom_16_tile_shows_as_soon_as_it_is_in() {
        let Some(gpu) = gpu() else { return };
        let shot = |hold: bool| {
            let fetcher = Everywhere::new(false);
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            renderer.set_tiles(fetcher.clone(), None);
            let scene = |view: ViewState| SceneInput { ground: ground::Input::SHOWN, ..bare(view) };
            render_with(&gpu, &mut renderer, &scene(ViewState { zoom: 13.0, ..V5 }), 1.0).expect("rendered");
            fetcher.half.store(hold, Ordering::Relaxed);
            render_with(&gpu, &mut renderer, &scene(V5), 1.0).expect("rendered")
        };
        let (all, half) = (shot(false), shot(true));
        let frame = ViewFrame::new(&V5, SIZE, 1.0, 0.0);
        let selected = rustradar_scene::lod::distance_tile_indices(&frame.viewport, &ground_lod(), None, 0.0);
        let tile = |x: u32, y: u32| tile_at(&selected, frame.viewport.unproject([f64::from(x) + 0.5, f64::from(y) + 0.5], 0.0));
        // [pixels of the tiles that are in, of the held ones]: how many, how many differ
        let mut seen = [[0u32; 2]; 2];
        for y in (all.height / 2..all.height - 8).step_by(3) {
            for x in (8..all.width - 8).step_by(3) {
                let Some(t) = tile(x, y).filter(|t| t.z == SGL_ZOOM) else { continue };
                if [(x - 4, y - 4), (x + 4, y - 4), (x - 4, y + 4), (x + 4, y + 4)].iter().any(|&(x, y)| tile(x, y) != Some(t)) {
                    continue;
                }
                let held = usize::from((t.x + t.y).is_multiple_of(2));
                let differs = all.pixel(x, y).iter().zip(half.pixel(x, y)).any(|(&a, b)| a.abs_diff(b) > 8);
                seen[held][0] += 1;
                seen[held][1] += u32::from(differs);
            }
        }
        eprintln!("in: {:?}, held: {:?}", seen[0], seen[1]);
        assert!(seen[0][0] > 500 && seen[1][0] > 500, "too little to tell: {seen:?}");
        assert!(seen[0][1] * 100 < seen[0][0], "a tile that is in is not drawn as it is: {seen:?}");
        assert!(seen[1][1] * 10 > seen[1][0], "the held tiles look loaded, so this tells nothing: {seen:?}");
    }

    /// An ocean everywhere: every OpenMapTiles tile is one square of water, until they are held back.
    #[derive(Default)]
    struct Ocean {
        held: AtomicBool,
        waiting: Mutex<Vec<Sender<FetchResult>>>,
    }

    impl TileFetcher for Ocean {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            // a vector tile with the layer `water`: one square, 64 units past the tile's edges
            const WATER: &[u8] = b"\x1a\x20\x78\x02\x0a\x05water\x12\x12\x18\x03\x22\x0e\x09\x7f\x7f\x1a\x80\x42\x00\x00\x80\x42\xff\x41\x00\x0f\x28\x80\x20";
            let (tx, rx) = mpsc::channel();
            if self.held.load(Ordering::Relaxed) {
                self.waiting.lock().unwrap().push(tx);
            } else {
                let _ = tx.send(Ok((&*request.source == io::OPENFREEMAP).then(|| WATER.to_vec())));
            }
            rx
        }
    }

    /// Zooming in and out over the sea with no new tile coming in, across the change from the globe
    /// to the flat map too: it is sea everywhere, never the bare land under the tiles.
    #[test]
    fn the_sea_never_turns_to_land_while_zooming() {
        let Some(gpu) = gpu() else { return };
        for (from, to) in [(8.0, [9.0, 11.0, 11.9, 12.1, 14.0]), (14.0, [13.0, 12.1, 11.9, 9.0, 5.0])] {
            let fetcher = Arc::new(Ocean::default());
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            // (with a wake: somebody watches)
            renderer.set_tiles(fetcher.clone(), Some(Arc::new(|| ())));
            let scene = |zoom| {
                let view = ViewState { latitude: 35.0, longitude: -40.0, zoom, pitch: 0.0, bearing: 0.0, position: None };
                let mut scene = SceneInput::new(view, [800.0, 600.0], 1.0, Basemap::Realistic);
                (scene.local_now_ms, scene.ground, scene.earth) = (MIDSUMMER, ground::Input::SHOWN, earth::Input::SHOWN);
                scene
            };
            // (the sun's glints on the waves are white, not land)
            let land = |image: &Image| image.rgba.chunks_exact(4).filter(|p| p[1] >= p[2] && p[2] < 150).count();
            let settled = render_with(&gpu, &mut renderer, &scene(from), 1.0).expect("rendered");
            assert_eq!(land(&settled), 0, "zoom {from} with its tiles in");
            // (the tiles kept ready come after those in view)
            for _ in 0..100 {
                renderer.prepare(&gpu, MIDSUMMER);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            fetcher.held.store(true, Ordering::Relaxed);
            let bare: Vec<(f64, usize)> = to.map(|zoom| {
                let image = render_waiting(&gpu, &mut renderer, &scene(zoom), 1.0, std::time::Duration::ZERO).expect("rendered");
                (zoom, land(&image))
            }).into();
            assert!(bare.iter().all(|b| b.1 == 0), "from zoom {from}, land pixels by zoom: {bare:?}");
        }
    }

    /// The city ground is the flat map's: on the globe (zoom 12 and under) it asks for nothing and
    /// drops its tiles, as deck drops `ground-city` from the layer list there.
    #[test]
    fn on_the_globe_the_city_ground_drops_its_tiles() {
        let Some(gpu) = gpu() else { return };
        let (mut renderer, seen) = overlay_renderer(&gpu, Everywhere::new(false));
        render_with(&gpu, &mut renderer, &bare(ViewState { zoom: 12.1, ..V5 }), 1.0).expect("rendered");
        let flat = seen.lock().unwrap().clone();
        assert!(flat.cached > 0 && !flat.drawn.is_empty());
        render_with(&gpu, &mut renderer, &bare(ViewState { zoom: 11.9, ..V5 }), 1.0).expect("rendered");
        let globe = seen.lock().unwrap().clone();
        assert_eq!((globe.cached, globe.drawn.len(), globe.selected.len()), (0, 0, 0));
        assert!(!renderer.pending());
    }

    /// A pixel no area of the drawn tiles covers (the land under them), and one near a line.
    const LAND: u8 = 254;
    const NEAR_LINE: u8 = 255;

    /// Which surface the city ground shows at each pixel of `view`, worked out on the CPU from the
    /// fixture tiles `drawn`: each pixel belongs to the drawn tile its point on the ground lies in
    /// (the tile clip), where the last of that tile's triangles over the pixel's centre gives the
    /// surface ([`LAND`] where none does), and [`NEAR_LINE`] within a pixel and a half of a line
    /// (its edging and itself, bridges too, as wide as they are drawn there).
    struct SurfaceMap {
        width: usize,
        height: usize,
        surfaces: Vec<u8>,
    }

    impl SurfaceMap {
        fn new(view: &ViewFrame, drawn: &[TileIndex], [width, height]: [usize; 2]) -> Self {
            let fixtures = DirTiles::fixtures();
            let owner: Vec<Option<usize>> = (0..width * height)
                .map(|i| {
                    let lng_lat = view.viewport.unproject([(i % width) as f64 + 0.5, (i / width) as f64 + 0.5], 0.0);
                    tile_at(drawn, lng_lat).and_then(|t| drawn.iter().position(|&d| d == t))
                })
                .collect();
            let mut surfaces = vec![LAND; width * height];
            for (k, &tile) in drawn.iter().enumerate() {
                let bytes = fixtures.read(source_of(tile), tile).expect("read").expect("a fixture tile");
                let Some(Decoded(ground)) = decode(tile, &bytes, &Cancel::new()).expect("decoded") else { continue };
                let local = LocalMercator::tile(tile);
                let world = |u: f64, v: f64| local.to_world([u, v]).to_array();
                let screen = |w: [f64; 2]| {
                    let [x, y, _] = view.viewport.project([world_to_lng_lat(w)[0], world_to_lng_lat(w)[1], 0.0]);
                    [x, y]
                };
                let mine = |x: usize, y: usize| owner[y * width + x] == Some(k);
                let points: Vec<[f64; 2]> = ground.vertices.iter().map(|v| screen(world(f64::from(v.position[0]), f64::from(v.position[1])))).collect();
                for tri in ground.indices.chunks_exact(3) {
                    let [a, b, c] = [0, 1, 2].map(|i| points[tri[i] as usize]);
                    let surface = ground.vertices[tri[0] as usize].surface;
                    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                    if area == 0.0 || !area.is_finite() {
                        continue;
                    }
                    let edge = |p: [f64; 2], q: [f64; 2], x: f64, y: f64| ((q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0])) * area.signum();
                    let (x0, x1) = (a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize, (a[0].max(b[0]).max(c[0]).ceil().max(0.0) as usize).min(width));
                    let (y0, y1) = (a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize, (a[1].max(b[1]).max(c[1]).ceil().max(0.0) as usize).min(height));
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                            if mine(x, y) && edge(a, b, px, py) >= 0.0 && edge(b, c, px, py) >= 0.0 && edge(c, a, px, py) >= 0.0 {
                                surfaces[y * width + x] = surface;
                            }
                        }
                    }
                }
                // the lines: half their width on the screen at each end (metres along the map's
                // axes, the larger), a pixel and a half more
                let metres = 40_075_016.686 * f64::to_radians(world_to_lng_lat(world(0.5, 0.5))[1]).cos() / 2f64.powi(tile.z as i32);
                for seg in ground.line_passes().iter().flat_map(|(_, s)| s.iter()) {
                    let half_units = f64::from(seg.width) / 2.0 / metres;
                    let ends = [seg.start, seg.end].map(|p| {
                        let (u, v) = (f64::from(p[0]), f64::from(p[1]));
                        let at = screen(world(u, v));
                        let across = [screen(world(u + half_units, v)), screen(world(u, v + half_units))]
                            .iter()
                            .map(|q| (q[0] - at[0]).hypot(q[1] - at[1]))
                            .fold(0.0f64, f64::max);
                        (at, across)
                    });
                    let ([a, half_a], [b, half_b]) = ([ends[0].0, [ends[0].1, 0.0]], [ends[1].0, [ends[1].1, 0.0]]);
                    let half = half_a[0].max(half_b[0]).max(0.3) + 1.5;
                    let (x0, x1) = ((a[0].min(b[0]) - half).floor().max(0.0) as usize, ((a[0].max(b[0]) + half).ceil().max(0.0) as usize).min(width));
                    let (y0, y1) = ((a[1].min(b[1]) - half).floor().max(0.0) as usize, ((a[1].max(b[1]) + half).ceil().max(0.0) as usize).min(height));
                    let d = [b[0] - a[0], b[1] - a[1]];
                    let length2 = d[0] * d[0] + d[1] * d[1];
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let q = [x as f64 + 0.5 - a[0], y as f64 + 0.5 - a[1]];
                            let t = if length2 > 0.0 { ((q[0] * d[0] + q[1] * d[1]) / length2).clamp(0.0, 1.0) } else { 0.0 };
                            if (q[0] - t * d[0]).hypot(q[1] - t * d[1]) <= half && mine(x, y) {
                                surfaces[y * width + x] = NEAR_LINE;
                            }
                        }
                    }
                }
            }
            SurfaceMap { width, height, surfaces }
        }

        /// The surface at `(x, y)` when every pixel within 3 px has it too.
        fn inner(&self, x: usize, y: usize) -> Option<u8> {
            if x < 3 || y < 3 || x + 3 >= self.width || y + 3 >= self.height {
                return None;
            }
            let s = self.surfaces[y * self.width + x];
            let same = (y - 3..=y + 3).all(|y| (x - 3..=x + 3).all(|x| self.surfaces[y * self.width + x] == s));
            (same && s != NEAR_LINE).then_some(s)
        }
    }

    /// The per-channel median of `colours`.
    fn median(colours: &mut [[u8; 3]]) -> [u8; 3] {
        std::array::from_fn(|i| {
            colours.sort_by_key(|c| c[i]);
            colours[colours.len() / 2][i]
        })
    }

    /// V5 on the realistic map (midsummer noon, the sunny sky), the city ground from the
    /// fixtures: Streets GL's water, gardens, pavements and roads close in. The water, the gardens
    /// and the paving all show (the classes worked out on the CPU from the same tiles), the water
    /// apart from the rest.
    #[test]
    fn v5_shows_streets_gl_s_ground() {
        let Some(gpu) = gpu() else { return };
        let fixtures = Arc::new(DirTiles::fixtures());
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(fixtures.clone(), None);
        let mut scene = SceneInput::new(V5, SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = MIDSUMMER;
        scene.earth = earth::Input::SHOWN;
        scene.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = ground::Input::SHOWN;
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        image.save_png(&shots_dir().join("r3-city-v5.png")).expect("png");
        assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
        assert!(fixtures.misses().is_empty(), "tiles the fixtures lack: {:?}", fixtures.misses());
        let view = ViewFrame::new(&V5, SIZE, 1.0, 0.0);
        let drawn: Vec<TileIndex> = {
            let mut selected = rustradar_scene::lod::distance_tile_indices(&view.viewport, &ground_lod(), None, 0.0);
            selected.sort_by_key(|t| t.z);
            selected
        };
        let map = SurfaceMap::new(&view, &drawn, [1440, 900]);
        let mut classes: BTreeMap<u8, Vec<[u8; 3]>> = BTreeMap::new();
        // the canvas away from its edges
        for y in (76..880).step_by(2) {
            for x in (340..1380).step_by(2) {
                if let Some(s) = map.inner(x as usize, y as usize) {
                    let mine = image.pixel(x, y);
                    classes.entry(s).or_default().push([mine[0], mine[1], mine[2]]);
                }
            }
        }
        let mut medians = BTreeMap::new();
        for (&surface, mine) in &mut classes {
            if mine.len() < 100 {
                continue;
            }
            let m = median(mine);
            eprintln!("surface {surface:3}: {} pixels, {m:?}", mine.len());
            medians.insert(surface, m);
        }
        // the water, the gardens and the pavements all show
        for surface in [WATER_ID, 5, 9] {
            assert!(medians.contains_key(&surface), "no surface {surface} in {:?}", medians.keys());
        }
        // the water apart from the land, the gardens, the soil and the paving
        let distance = |a: [u8; 3], b: [u8; 3]| (0..3).map(|i| (f64::from(a[i]) - f64::from(b[i])).powi(2)).sum::<f64>().sqrt();
        for surface in [LAND, 5, 8, 9] {
            if let Some(&colour) = medians.get(&surface) {
                assert!(distance(medians[&WATER_ID], colour) > 24.0, "the water and surface {surface} alike");
            }
        }
    }
}
