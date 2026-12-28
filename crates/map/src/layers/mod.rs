//! The map's layers (plan 1.4.7): persistent objects in a fixed order, not descriptors diffed by id.
//!
//! [`ordered`] makes one struct per row group of the layer table of doc 03 §3, in draw order;
//! `MapRenderer` prepares and draws them in that order every frame, and each one works out from the
//! [`SceneInput`] whether it has anything to draw. Each layer file also defines the `Input` its
//! scene builder fills (a field of [`SceneInput`] of the same name).
//!
//! Stage 2 creates every file as a stub that draws nothing; the item named in its header fills it
//! and keeps `new(&Init) -> Self`. A layer added later (a new file) adds its `pub mod` line here,
//! its row in [`ordered`] and its `Input` field in `SceneInput`.
//!
//! The order, with the rows of doc 03 §3:
//!
//! | Layer | Rows | Filled by |
//! |---|---|---|
//! | [`sky::Sky`] | the realistic sky behind everything (doc 04 §3.6) | R1 |
//! | [`earth::Earth`] | 1 `earth` | E5 |
//! | [`terrain::Terrain`] | 2 `terrain-surface` | Z1, Z2 |
//! | [`imagery::Imagery`] | 3a `imagery` | B6 |
//! | [`ground::land::GroundLand`] | 3 `ground-land` (realistic) | R1 |
//! | [`ground::Ground`] | 3c–3f realistic land, land cover, city ground or ground, rail ground | R1–R3, R8–R10 |
//! | [`airport_paint::AirportPaint`] | the realistic runways' and taxiways' paint, over the ground | — |
//! | [`ground::rails::GroundRails`] | 3f `ground-rails-*`, `ground-platforms` (realistic) | R9 |
//! | [`earth::Land`] | 3i `land` | E5 |
//! | [`hillshade::Hillshade`] | 3b, 3g, 3j shaded relief | R12 |
//! | [`apron_lights::ApronLightMaps`] | the realistic airports' floodlights' light on the aprons (lighting the ground's colour) | — |
//! | [`clouds::Clouds`] | 3h `clouds-*` | R10 |
//! | [`lightning::Lightning`] | the port's own | |
//! | [`vector_map::VectorMap`] | 3k `map-*`, 3l `aeroway-true-*` | B2, B3 |
//! | [`rail::Rail`] | 4 rail network | T4, T7 |
//! | [`radar::Radar`] | 5a, 5b radar tiles, lifted radar, measured volumes | W1–W4 |
//! | [`night::Night`] | 6 `night` | B5 |
//! | [`sky::Sky::air`] | the realistic globe's atmosphere, seen from space | — |
//! | [`buildings::Buildings`] | 7 city buildings (dark, satellite) | B7 |
//! | [`airport_models::AirportModels`] | the realistic airports' terminals, hangars, car parks, towers, masts and jet bridges (standing in for their tile buildings) | — |
//! | [`buildings_realistic::BuildingsRealistic`] | 7 city buildings (realistic) | R4–R6 |
//! | [`trees::Trees`] | 8 trees | R7 |
//! | [`traffic::Traffic`] | the realistic map's road traffic: vehicles and their lamps | — |
//! | [`airfield_lights::AirfieldLights`] | the realistic airports' runway, approach and taxiway lights | — |
//! | [`apron_lights::ApronLights`] | the realistic airports' apron floodlights' lamp heads | — |
//! | [`street_lights::StreetLights`] | the realistic map's street lamps and their light on the ground | — |
//! | [`airport_models::AirportModelLights`] | the airport models' obstruction lights and car park lamps | — |
//! | [`ships::Ships`] | 9–11 ship halo, ships, ship ring | H2–H4 |
//! | [`blocks::Blocks`] | 12 signal blocks | T5 |
//! | [`trains::Trains`] | 13–17 train route, halo, trains, sightings, ring | T2, T3, T6, T9 |
//! | [`labels::Labels`] | 18 `label-tiles`, `labels` | B4 |
//! | [`rockets::Rockets`] | the port's own | |
//! | [`route::Route`] | 19–21 trail shadow, trail, route | A8 |
//! | [`markers::Markers`] | 22–24 route airports, focused airport, searched place | A8 |
//! | [`aircraft::Aircraft`] | 25–29 shadows, gear and models, icon outlines, icons, labels | A2, A4–A7 |
//! | [`markers::SelectionRing`] | 30 `selection-ring` | A8 |
//!
//! The terrain-draping hooks (stage 9): [`Layer::drape`] says how a layer stands on the 3D terrain;
//! while the terrain is drawn the renderer leaves the [`Drape::Cover`] layers out of the map pass
//! and draws them into the terrain tiles' covers instead ([`Pass::Cover`], `terrain::cover`), whose
//! bookkeeping the terrain layer hands it ([`Layer::covers`]); a [`Drape::Part`] layer is drawn in
//! both, its flat parts where [`DrawCx::draws_draped`] says. The tiles a cover layer draws
//! differently each frame reach the covers through [`PrepareCx::update_tiles`], and what it redraws
//! otherwise through [`note_drawn_changes`] ([`drawn_changes`]), or by place through
//! [`note_drawn_area`] ([`drawn_areas`]: what is not tiled, item G3).
//!
//! Tiles (plan 1.4.8; the renderer owns the runtime, item T1). A layer with tiles keeps a
//! [`TileSet`] made in `new` with [`Init::tile_set`]: its sources (names of [`crate::io`]), its
//! selection ([`DeckSelect`] for deck's rule, [`LodSelect`] for the distance LOD),
//! its limits and refinement, and its decode function, which runs on the shared worker pool
//! (bytes → `core::mvt` → `scene::tess` → CPU buffers in tile-local units). Each `prepare` it calls
//! [`PrepareCx::update_tiles`] once: the set selects for this frame's camera, collects answers,
//! decodes, and uploads decoded tiles within the frame's [`UploadBudget`], which all layers share,
//! through the layer's upload function (CPU buffers → GPU buffers, on the main thread). Then for
//! each tile of [`TileSet::visible`] it pushes the tile's frame ([`PrepareCx::tile_frame`]) and
//! draws it in `draw`. Its [`Layer::pending`] is [`TileSet::loading`] while it draws (the headless
//! path renders until no layer is pending). A layer that stops drawing (another basemap) calls
//! [`TileSet::clear`] or keeps its cache, but reports pending only while it draws.
//!
//! Lights: every lit layer reads the scene's one [`LightRig`] (`SceneInput::lights`, aimed at each
//! scene refresh, G:2723) and hands it to its mesh pipelines with [`PrepareCx::set_lights`].

pub mod aircraft;
pub mod airfield_lights;
pub mod airport_paint;
pub mod airport_models;
pub mod apron_lights;
pub mod blocks;
pub mod building_shadows;
pub mod buildings;
pub mod buildings_realistic;
pub mod clouds;
pub mod earth;
pub mod ground;
pub mod hillshade;
pub mod imagery;
pub mod labels;
pub mod markers;
pub mod night;
pub mod lightning;
pub mod objects;
pub mod radar;
pub mod rail;
pub mod rockets;
pub mod roofs;
pub mod route;
pub mod ship_models;
pub mod ships;
pub mod sightings;
pub mod sky;
pub mod street_lights;
pub mod terrain;
pub mod traffic;
pub mod train_cars;
pub mod train_route;
pub mod trains;
pub mod trees;
pub mod vector_map;

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustradar_core::geo::Basemap;
use rustradar_scene::lod::tile_in_view;
use rustradar_scene::terrain::cover::tiles_meet;

use crate::frame::{Bindings, FrameArena, FrameSlot, ViewFrame};
use crate::gpu::Gpu;
use crate::jobs::Cancel;
use crate::pipelines::mesh::{LightRig, MeshPipeline};
use crate::renderer::SceneInput;
use crate::textures::RealisticTextures;
pub use crate::tiles::{ByteSize, DeckSelect, GroundSelect, LodSelect, Refinement, Select, Source, TileIndex, TileRuntime, TileSet, TileSetOptions, UploadBudget};

/// How a layer stands on 3D terrain (plan 1.4.12, stage 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drape {
    /// Drawn as it is (sky, earth, terrain, clouds).
    None,
    /// Drawn top-down into the terrain tiles' cover textures (ground, hillshade, rail map, radar
    /// ground, shadows, foot shade, night).
    Cover,
    /// Its flat parts (lines, shadows on the ground) drawn into the covers, the rest standing in
    /// the map pass: deck drapes a sublayer of a composite layer, or offsets it, by its own kind.
    Part,
    /// Raised on the CPU by the terrain height where its instances are built (buildings, trees,
    /// vehicles, labels, markers).
    Offset,
}

/// Which pass a layer is drawing into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The map pass: [`crate::target::MAP_FORMAT`] with MSAA and depth/stencil.
    Map,
    /// A terrain cover pass (stage 9, `terrain::cover`): one terrain tile's square seen from
    /// straight above, into a texture of the same format, sample count and depth/stencil as the map
    /// pass's; only [`Drape::Cover`] and [`Drape::Part`] layers are drawn into it.
    Cover,
}

impl Pass {
    /// Whether a layer that stands on the terrain as `drape` draws in this pass: every layer in the
    /// map pass (the renderer leaves the cover layers out of it while the terrain is drawn), the
    /// cover layers and those draped in part in a cover pass too.
    pub fn draws(self, drape: Drape) -> bool {
        self == Pass::Map || drape.into_covers()
    }
}

impl Drape {
    /// Whether some of what the layer draws goes into the terrain's covers.
    pub fn into_covers(self) -> bool {
        matches!(self, Drape::Cover | Drape::Part)
    }
}

thread_local! {
    /// The tiles whose drawing changed in the layer being prepared, while the renderer listens
    /// ([`listen_for_drawn_changes`], [`drawn_changes`]): filled by [`PrepareCx::update_tiles`].
    static DRAWN_CHANGES: RefCell<Option<Vec<TileIndex>>> = const { RefCell::new(None) };
    /// The places where what the layer being prepared draws into the covers changed, while the
    /// renderer listens ([`note_drawn_area`], [`drawn_areas`]; item G3).
    static DRAWN_AREAS: RefCell<Option<Vec<terrain::cover::DrawnArea>>> = const { RefCell::new(None) };
}

/// From now on (on this thread) [`PrepareCx::update_tiles`] notes the tiles whose drawing changed:
/// those that came to be drawn or stopped being drawn, or, when only their content changed, every
/// tile drawn. The renderer listens around each cover layer's `prepare` while the terrain is drawn.
pub fn listen_for_drawn_changes() {
    DRAWN_CHANGES.with(|c| *c.borrow_mut() = Some(Vec::new()));
    DRAWN_AREAS.with(|c| *c.borrow_mut() = Some(Vec::new()));
}

/// The tiles noted since [`listen_for_drawn_changes`]; it stops listening.
pub fn drawn_changes() -> Vec<TileIndex> {
    DRAWN_CHANGES.with(|c| c.borrow_mut().take()).unwrap_or_default()
}

/// What a layer draws into the terrain's covers changed in `tiles` other than through
/// [`PrepareCx::update_tiles`] (shadows recast for a new sun, say): the covers they meet are drawn
/// again. Nothing while the renderer does not listen (the terrain not drawn).
pub fn note_drawn_changes(tiles: impl IntoIterator<Item = TileIndex>) {
    DRAWN_CHANGES.with(|c| {
        if let Some(log) = c.borrow_mut().as_mut() {
            log.extend(tiles);
        }
    });
}

/// What a layer draws into the terrain's covers changed within `area` other than through its tiles
/// (item G3: the radar's measured ground, the signal blocks, the train route, the trail's shadow):
/// the covers that show some of it are drawn again ([`terrain::cover::Covers::invalidate_areas`]).
/// Nothing while the renderer does not listen (the terrain not drawn).
pub fn note_drawn_area(area: terrain::cover::DrawnArea) {
    DRAWN_AREAS.with(|c| {
        if let Some(log) = c.borrow_mut().as_mut() {
            log.push(area);
        }
    });
}

/// The areas noted since [`listen_for_drawn_changes`]; it stops listening for them.
pub fn drawn_areas() -> Vec<terrain::cover::DrawnArea> {
    DRAWN_AREAS.with(|c| c.borrow_mut().take()).unwrap_or_default()
}

/// What a layer is made with.
pub struct Init<'a> {
    pub gpu: &'a Gpu,
    /// Groups 0 and 1, and the pipeline layout helper.
    pub bindings: &'a Bindings,
    /// The map pass's colour format.
    pub color_format: wgpu::TextureFormat,
    /// The map pass's sample count (4, or 1 where the adapter cannot).
    pub samples: u32,
    /// The renderer's tile runtime: the app's fetcher and the worker pool (also for work that is
    /// not tiles: `cx.tiles.pool`).
    pub tiles: &'a TileRuntime,
}

impl Init<'_> {
    /// The map pass's multisample state.
    pub fn multisample(&self) -> wgpu::MultisampleState {
        wgpu::MultisampleState { count: self.samples, ..Default::default() }
    }

    /// A tile set on the renderer's runtime: tiles from `sources` (a tile's zoom picks the first
    /// that serves it), chosen by `select`, within `options`, decoded by `decode` on the worker
    /// pool (`D`: CPU content; `T`: what the layer's upload makes of it). See [`TileSet::new`].
    pub fn tile_set<D: ByteSize + Send + 'static, T>(
        &self,
        sources: Vec<Source>,
        select: impl Select + 'static,
        options: TileSetOptions,
        decode: impl Fn(TileIndex, Vec<u8>, &Cancel) -> Result<Option<D>, String> + Send + Sync + 'static,
    ) -> TileSet<D, T> {
        TileSet::new(self.tiles, sources, select, options, decode)
    }
}

/// What `prepare` gets, on the main thread before encoding.
pub struct PrepareCx<'a> {
    pub gpu: &'a Gpu,
    /// This scene refresh's input.
    pub scene: &'a SceneInput,
    /// This frame's camera and globals.
    pub view: &'a ViewFrame,
    /// Where this frame's local Mercator frames go ([`ViewFrame::local`], [`ViewFrame::tile`]).
    pub frames: &'a mut FrameArena,
    /// The local clock, Unix ms.
    pub local_now_ms: f64,
    /// The renderer's tile runtime (as [`Init::tiles`]).
    pub tiles: &'a TileRuntime,
    /// What may still be uploaded this frame, shared by every layer in draw order (plan 1.4.4: 16
    /// tiles or 8 MB a frame in the window; no limit headless).
    pub budget: &'a mut UploadBudget,
    /// The realistic map's textures, shared by its layers (doc 04 §5): the stand-ins until a layer
    /// starts them loading (`ground::load_textures`), then the files' once they are all in.
    pub textures: &'a mut RealisticTextures,
    /// This frame's realistic light (`look::frame_look` for the frame's camera and the local
    /// clock), worked out once a frame for every layer that reads it.
    pub look: crate::look::Look,
    /// The lightning there is this frame.
    pub flashes: &'a lightning::Flashes,
    /// Whether the ground marks water in the stencil this frame (`state::WATER_STENCIL`: set by
    /// the realistic ground's prepare, before the lights' layers; [`DrawCx::water`]).
    pub water: bool,
    /// How much of the street lamps shows in place of the ground's own far lights, 0 to 1: the last
    /// frame's until the street lamps' layer sets this frame's.
    pub street_lamps: f32,
}

impl PrepareCx<'_> {
    /// One frame of `set`'s work ([`TileSet::update`]) for this frame's camera, within the frame's
    /// upload budget; `upload` turns a decoded tile into what the layer draws, on the main thread.
    /// Whether the tiles drawn changed.
    pub fn update_tiles<D: ByteSize + Send + 'static, T>(&mut self, set: &mut TileSet<D, T>, mut upload: impl FnMut(&Gpu, TileIndex, D) -> T) -> bool {
        let gpu = self.gpu;
        let listening = DRAWN_CHANGES.with(|c| c.borrow().is_some());
        let before: Vec<TileIndex> = if listening { set.visible().map(|(t, _)| t).collect() } else { Vec::new() };
        let mut arrived = Vec::new();
        set.stand_on(&self.scene.stands_on);
        let changed = set.update(&self.view.viewport, self.budget, |tile, decoded| {
            arrived.push(tile);
            upload(gpu, tile, decoded)
        });
        if listening && (changed || !arrived.is_empty()) {
            // (the terrain's covers: what came, what went, or all drawn when only their content
            // changed; a selected tile's content arriving or replaced changes no visibility)
            let after: Vec<TileIndex> = set.visible().map(|(t, _)| t).collect();
            let mut moved: Vec<TileIndex> = before.iter().filter(|t| !after.contains(t)).chain(after.iter().filter(|t| !before.contains(t))).copied().collect();
            let replaced: Vec<TileIndex> = arrived.into_iter().filter(|t| before.contains(t)).collect();
            moved.extend(replaced);
            if moved.is_empty() && changed {
                moved = after;
            }
            DRAWN_CHANGES.with(|c| c.borrow_mut().as_mut().map(|log| log.extend(moved)));
        }
        changed
    }

    /// Pushes the local Mercator frame of `tile` (tile units, `v` south; `z_offset_m` metres up,
    /// [`ViewFrame::tile`]) for this frame's draws.
    pub fn tile_frame(&mut self, tile: TileIndex, z_offset_m: f64) -> FrameSlot {
        self.frames.push(&self.view.tile(tile, z_offset_m))
    }

    /// The lowest and highest ground under `tile`, metres.
    pub fn ground_under(&self, tile: TileIndex) -> [f64; 2] {
        self.scene.stands_on.range(tile).unwrap_or_default()
    }

    /// Whether anything standing in `tile` up to `tall` metres high, or reaching `out` metres out of
    /// it, is in this frame's view (on the globe every tile selected is taken to be).
    pub fn in_view(&self, tile: TileIndex, tall: f64, out: f64) -> bool {
        let [low, high] = self.ground_under(tile);
        self.view.is_globe() || tile_in_view(&self.view.viewport, tile, [low, high + tall], out)
    }

    /// The scene's light rig (`SceneInput::lights`).
    pub fn lights(&self) -> &LightRig {
        &self.scene.lights
    }

    /// Writes this frame's lights ([`Self::mesh_lights`], turned for this frame's camera) into
    /// `pipeline`: every frame, for each mesh pipeline a layer draws with.
    pub fn set_lights(&self, pipeline: &MeshPipeline) {
        pipeline.set_lights(&self.gpu.queue, &self.mesh_lights(), self.view);
    }

    /// The rig this frame's meshes are lit by: the scene's, and on the realistic map dimmed by its
    /// night ([`LightRig::at_night`]) as the realistic light has it for this frame ([`Self::look`]:
    /// the local clock and the camera), so the meshes darken with the land, not by a clock of
    /// their own.
    pub fn mesh_lights(&self) -> LightRig {
        let rig = self.scene.lights;
        if self.scene.basemap != Basemap::Realistic {
            return rig;
        }
        // (from far out the globe shows each place's own day: the night of the view's centre
        // dims nothing then, the realistic globe's sphere among them)
        rig.at_night(self.look.night * (1.0 - self.look.globe))
    }
}

/// What `draw` gets.
pub struct DrawCx<'a> {
    pub scene: &'a SceneInput,
    pub view: &'a ViewFrame,
    pub frames: &'a FrameArena,
    /// Group 0. At the start of the map pass the renderer binds it, and group 1 to the zero frame
    /// ([`FrameArena::DEFAULT`]); both stay bound across pipelines made with
    /// [`crate::pipelines::build`].
    pub globals: &'a wgpu::BindGroup,
    pub pass: Pass,
    /// The terrain tile whose cover is drawn (`None`: the map pass, the flat parts under it too).
    pub cover: Option<TileIndex>,
    /// Whether any water is marked for the lights' reflections this frame ([`PrepareCx::water`]):
    /// none drawn when not.
    pub water: bool,
}

impl DrawCx<'_> {
    /// Binds a frame pushed in `prepare` as group 1.
    pub fn bind_frame(&self, pass: &mut wgpu::RenderPass<'_>, slot: FrameSlot) {
        self.frames.bind(pass, slot);
    }

    /// Whether what is drawn within `tile`'s square shows in this pass: all of it but in a cover, where
    /// the tiles that do not meet it would cost the GPU their vertices for nothing.
    pub fn meets(&self, tile: TileIndex) -> bool {
        self.cover.is_none_or(|cover| tiles_meet(cover, tile))
    }

    /// [`Self::meets`] for what reaches out of `tile`: `[west, north, east, south]` in its units.
    pub fn meets_area(&self, tile: TileIndex, area: [f32; 4]) -> bool {
        self.cover.is_none_or(|cover| area_meets(cover, tile, area))
    }

    /// Whether a [`Drape::Part`] layer draws its flat parts in this pass: into the covers, or in
    /// the map pass while the 3D terrain is not drawn.
    pub fn draws_draped(&self) -> bool {
        self.pass == Pass::Cover || !self.scene.terrain.shown
    }
}

/// Whether `area` (`[west, north, east, south]` in `tile`'s units) meets `cover`'s square, on either
/// side of the antimeridian.
fn area_meets(cover: TileIndex, tile: TileIndex, area: [f32; 4]) -> bool {
    let [west, north, east, south] = area.map(f64::from);
    let (side, world) = (2f64.powi(tile.z as i32 - cover.z as i32), 2f64.powi(tile.z as i32));
    let (x, y) = (f64::from(cover.x) * side - f64::from(tile.x), f64::from(cover.y) * side - f64::from(tile.y));
    north < y + side && south > y && [x - world, x, x + world].iter().any(|x| west < x + side && east > *x)
}

/// One row group of doc 03 §3.
pub trait Layer {
    /// A short name for logs and tests.
    fn name(&self) -> &'static str;
    /// Main thread, before encoding: react to the view and the data, request tiles, upload
    /// buffers, push frames.
    fn prepare(&mut self, cx: &mut PrepareCx<'_>);
    /// Record draw calls for one pass.
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>);
    /// On the flat ground, before any layer draws: the depth alone of what is solid and hides much of
    /// that ground, whose colour is dear. (The 3D terrain's comes out of its covers, for less than this.)
    fn draw_depth(&self, _pass: &mut wgpu::RenderPass<'_>, _cx: &DrawCx<'_>) {}
    /// How it stands on 3D terrain (stage 9).
    fn drape(&self) -> Drape {
        Drape::None
    }
    /// The terrain's covers while it is drawn (the terrain layer's, stage 9): the renderer draws
    /// the [`Drape::Cover`] and [`Drape::Part`] layers into them.
    fn covers(&mut self) -> Option<&mut terrain::cover::Covers> {
        None
    }
    /// The part of the map target (x, y, width, height, pixels) where some of the ground in view has
    /// no terrain drawn over it yet (the terrain layer's), if any: the renderer draws the flat ground
    /// there, as with the terrain off.
    fn gaps(&self, _view: &ViewFrame) -> Option<[u32; 4]> {
        None
    }
    /// The ground the 3D layers stand on, the heights of the terrain's tiles drawn (the terrain
    /// layer's, item Z3): the renderer stands the scene on it.
    fn ground(&self) -> Option<terrain::ground::Ground> {
        None
    }
    /// Whether it still waits for work (tiles, jobs, textures) that will change the picture: the
    /// headless path renders until no layer does.
    fn pending(&self) -> bool {
        false
    }
    /// When what it draws next changes by itself (a light flashing on or off, a beacon sweeping,
    /// a vehicle driving), on the local clock, after `now_ms` (the clock of the frame it last
    /// prepared): the window draws a frame then ([`crate::renderer::MapRenderer::next_frame_ms`])
    /// and otherwise waits for input or data. A sharp flash needs a frame only at its edges, a
    /// sweep or a moving vehicle a steady rate; `now_ms` itself for "every frame". `None` while
    /// nothing it draws moves: a layer off, or whose lights are out by day, keeps the loop asleep.
    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        let _ = now_ms;
        None
    }
}

/// Every layer, in draw order (the table above).
pub fn ordered(init: &Init<'_>) -> Vec<Box<dyn Layer>> {
    ordered_on(init, making_threads(init.gpu.adapter.get_info().backend))
}

/// How many threads make the layers, whose time goes into compiling their shaders: one a core, up to
/// 8 (more gain nothing: one layer alone, the ground's rails, is near a third of the work), on a
/// phone up to 4, for the memory each takes. One on OpenGL, where wgpu compiles one shader at a time
/// and panics when another waits too long for its turn (1 s on Windows).
fn making_threads(backend: wgpu::Backend) -> usize {
    let most = match backend {
        wgpu::Backend::Gl => 1,
        _ if cfg!(any(target_os = "android", target_os = "ios")) => 4,
        _ => 8,
    };
    std::thread::available_parallelism().map_or(4, |n| n.get()).min(most)
}

/// [`ordered`], made on `threads` threads, this one among them.
fn ordered_on(init: &Init<'_>, threads: usize) -> Vec<Box<dyn Layer>> {
    // (the airfield's lights, the street lamps and the aircraft's lights are drawn with one glow
    // pipeline, the vehicles' lamps with its params)
    let glow = crate::pipelines::glow::Glow::new(init, "glows");
    // (the apron floodlights' maps hand what they make to their heads and the aircraft)
    let floodlit = apron_lights::Floodlit::default();
    // (the airport models hand the buildings the masks of the tile buildings they stand in for,
    // and their lights to their glows)
    let replaced = buildings_realistic::Replaced::default();
    let models_shown = airport_models::ModelsShown::default();
    // (the clouds hand their picture to the lightning that lights them)
    let cloud_picture = lightning::CloudPicture::default();
    let makers: &[&(dyn Fn() -> Box<dyn Layer + Send> + Sync)] = &[
        &|| Box::new(sky::Sky::new(init)),
        &|| Box::new(earth::Earth::new(init)),
        &|| Box::new(terrain::Terrain::new(init)),
        &|| Box::new(imagery::Imagery::new(init)),
        &|| Box::new(ground::land::GroundLand::new(init)),
        &|| Box::new(ground::landcover::GroundLandCover::new(init)),
        &|| Box::new(ground::Ground::new(init)),
        &|| Box::new(airport_paint::AirportPaint::new(init)),
        &|| Box::new(ground::rails::GroundRails::new(init)),
        &|| Box::new(earth::Land::new(init)),
        &|| Box::new(hillshade::Hillshade::new(init)),
        &|| Box::new(apron_lights::ApronLightMaps::new(init, &glow, floodlit.clone())),
        &|| Box::new(clouds::Clouds::with_picture(init, cloud_picture.clone())),
        &|| Box::new(vector_map::VectorMap::new(init)),
        &|| Box::new(rail::Rail::new(init)),
        &|| Box::new(radar::Radar::new(init)),
        &|| Box::new(night::Night::new(init)),
        &|| Box::new(sky::Sky::air(init)),
        &|| Box::new(buildings::Buildings::new(init)),
        &|| Box::new(airport_models::AirportModels::new(init, replaced.clone(), models_shown.clone(), floodlit.clone())),
        &|| Box::new(buildings_realistic::BuildingsRealistic::with_replaced(init, replaced.clone())),
        &|| Box::new(trees::Trees::new(init)),
        &|| Box::new(objects::MapObjects::new(init, glow.clone())),
        &|| Box::new(traffic::Traffic::with_glow(init, &glow)),
        &|| Box::new(lightning::Lightning::new(init, glow.clone(), cloud_picture.clone())),
        &|| Box::new(airfield_lights::AirfieldLights::with_glow(init, glow.clone())),
        &|| Box::new(apron_lights::ApronLights::with_glow(init, glow.clone(), floodlit.clone())),
        &|| Box::new(street_lights::StreetLights::with_glow(init, glow.clone())),
        &|| Box::new(airport_models::AirportModelLights::with_glow(init, glow.clone(), models_shown.clone())),

        &|| Box::new(ships::Ships::new(init)),
        &|| Box::new(blocks::Blocks::new(init)),
        &|| Box::new(trains::Trains::new(init)),
        &|| Box::new(labels::Labels::new(init)),
        // (over the places' names: a rocket the camera follows is nearer than any of them)
        &|| Box::new(rockets::Rockets::new(init)),
        &|| Box::new(route::Route::new(init)),
        &|| Box::new(markers::Markers::new(init)),
        &|| Box::new(aircraft::Aircraft::with_glow(init, glow.clone()).floodlit_by(floodlit.clone())),
        &|| Box::new(markers::SelectionRing::new(init)),
    ];
    // each thread takes the next one left, with its place in the order
    let next = AtomicUsize::new(0);
    let make = || std::iter::repeat_with(|| next.fetch_add(1, Ordering::Relaxed)).map_while(|i| makers.get(i).map(|maker| (i, maker()))).collect::<Vec<_>>();
    let mut layers = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(make)).collect();
        let mut layers = make();
        for other in others {
            layers.extend(other.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        layers
    });
    layers.sort_unstable_by_key(|(i, _)| *i);
    layers.into_iter().map(|(_, layer)| layer as Box<dyn Layer>).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Many threads make the layers one makes, in the same order (`headless`'s tests spell it out).
    #[test]
    fn many_threads_make_the_same_layers_in_the_same_order() {
        let Some(gpu) = crate::gpu::testing::gpu() else { return };
        let (bindings, tiles) = (Bindings::new(&gpu.device), TileRuntime::offline(1));
        let init = Init { gpu: &gpu, bindings: &bindings, color_format: wgpu::TextureFormat::Rgba8Unorm, samples: 4, tiles: &tiles };
        let names = |threads| ordered_on(&init, threads).iter().map(|l| l.name()).collect::<Vec<_>>();
        assert_eq!(names(4), names(1));
        assert_eq!(making_threads(wgpu::Backend::Gl), 1, "OpenGL compiles one shader at a time");
    }

    /// An area meets the cover it reaches into, whatever their zooms and over the antimeridian too.
    #[test]
    fn an_area_meets_the_covers_it_reaches_into() {
        let (tile, inside) = (TileIndex::new(4, 4, 4), [0.1, 0.1, 0.9, 0.9]);
        assert!(area_meets(tile, tile, inside) && area_meets(TileIndex::new(1, 1, 2), tile, inside) && area_meets(TileIndex::new(17, 17, 6), tile, inside));
        let east = TileIndex::new(5, 4, 4);
        assert!(!area_meets(east, tile, inside) && area_meets(east, tile, [0.1, 0.1, 1.2, 0.9]));
        assert!(!area_meets(TileIndex::new(4, 3, 4), tile, inside) && area_meets(TileIndex::new(4, 3, 4), tile, [0.1, -0.1, 0.9, 0.9]));
        assert!(area_meets(TileIndex::new(0, 4, 4), TileIndex::new(15, 4, 4), [0.1, 0.1, 1.2, 0.9]));
    }
}
