//! Place names and airport codes (item B4; doc 01 §5.9; row 18 of doc 03 §3): today's
//! `label-tiles` and `labels` layers (G:610-752, 2743-2754). The rules (which features are labels,
//! their text, size, colour and priority, the horizon filter, the marked airports, deck's collision
//! filter) are `rustradar_scene::labels_map`'s; this file fetches the tiles, lays the text out,
//! runs the collision filter for each frame's camera and draws the text with the SDF pipeline.
//!
//! What today's app does, and so this layer:
//! - **When.** On every basemap, while the label setting is on (`tileUrl && labels && fontsReady`;
//!   the fonts are embedded here, so always ready): [`Input::shown`]. The URL is the app's
//!   fetcher's business, as for the vector map.
//! - **Tiles** (`label-tiles`): a TileLayer of its own over OpenFreeMap, `minZoom 0`, `maxZoom 14`,
//!   `tileSize 512` (`scene::tiles::VECTOR_TILES`, deck's rule), TileLayer's defaults otherwise
//!   (`maxRequests` 6, a cache of five times the selection). It draws nothing itself: each tile is
//!   decoded on the worker pool into its labels (`labels_map::decode`: the `place` and
//!   `aerodrome_label` layers, `isLabel`). One tile set serves both projections.
//! - **Which labels** (`onViewportLoad`, `labelsInView`, `withoutMarked`). The selected tiles'
//!   labels in selection order (deck's `tileset.selectedTiles`), each as it comes in; where one is
//!   still to come, those of the tiles shown there before stay. Nothing is de-duplicated,
//!   although OpenMapTiles' `place` layer carries a buffer of about a tile round each tile, so a
//!   place sits in the labels of up to nine neighbouring tiles (doc 01 §5.9 says one): the copies
//!   share position and priority, so in the collision map the last drawn takes every texel and the
//!   others fade to 0, and one copy is drawn, as today. Of them, at zoom ≤ 6 only those
//!   facing the camera (`labels_map::InView`, with today's cache by the rounded centre) and never an
//!   airport with a marker of its own ([`Input::marked`]). Both filters read the scene refresh's
//!   view, as `buildLayers` does; the collision filter reads each frame's camera, as deck's effect
//!   does.
//! - **Collision** (`labels_map::collision_fades`): highest priority first, a label is drawn
//!   when its text box (grown by a small margin) meets no label drawn before it, so labels never
//!   overlap. It is recomputed whenever the camera, the canvas, the labels or the label size
//!   change.
//! - **Text** (`labels` TextLayer): Overpass at weight 600 from an SDF atlas (64 px, buffer 6),
//!   size `labelSize` px × `sizeScale = labelScale` ([`Input::label_scale`]), colour `labelColor`,
//!   halo 3 SDF px in `[6,12,19,220]`, anchored in the middle and centred vertically on the point
//!   at altitude 0, billboards, `LABEL_PARAMETERS` (no cull, depth `always`, no depth write).
//! - **Picking.** Every label drawn is pickable (a click on an airport's code focuses that airport,
//!   G:3732-3734; on a place it does nothing, but it is still what the pointer is over).
//!   [`Input::drawn`] is a handle the layer fills each frame with the labels it draws, each with its
//!   anchor and the rectangle round its glyph quads as drawn; [`Drawn::picks`] makes the pick list
//!   (rectangles, depth `always`, keyed by the airport's code or `None` for a place).
//!
//! Deviations from today's app, all but the first invisible or nearly so:
//! - deck changes the labels only once every selected tile is in, so a moving map had none on its
//!   new ground, then all of them at once;
//! - deck picks a label where its glyph quads are (each glyph's whole atlas frame); here the
//!   rectangle round them, which differs only at the ends of a row of letters of unequal height;
//! - the collision fade is applied to the colour's 8-bit alpha (deck multiplies the float);
//! - on the flat map a label is drawn on the world copy nearest the view (deck: the one its
//!   longitude names, which only matters across the antimeridian above zoom 12);
//!
//! The scene builder fills [`Input`] at each scene refresh: `shown` from the label setting,
//! `label_scale` from the label size setting, `marked` from the focused airport and the selected
//! flight's route, and the same [`Drawn`] handle each time (kept by whoever picks).

use std::sync::{Arc, Mutex, MutexGuard};

use glam::DVec4;
use rustradar_scene::declutter::Rect;
use rustradar_scene::declutter::Group;
use rustradar_scene::labels_map::{self, InView, MapLabel, Placing};
use rustradar_scene::pick::{DepthTest, PickList};
use rustradar_scene::text::{Face, FontSettings, GlyphAtlas, LaidText, TextLayout};
use rustradar_scene::tiles::VECTOR_TILES;

use super::{DeckSelect, DrawCx, Drape, Init, Layer, Pass, PrepareCx, Source, TileIndex, TileSet, TileSetOptions};
use crate::tiles::TileState;
use crate::frame::ViewFrame;
use crate::io;
use crate::pipelines::text::{AtlasTexture, BackgroundStyle, Glyph, Label, TextBatch, TextPipeline, TextStyle};
use crate::state::DrawState;

/// deck TileLayer's `maxRequests` default, which `label-tiles` keeps.
pub const MAX_REQUESTS: usize = 6;

/// The label size setting's default (`labelScale`, doc 06 §23 `labelSize: 1`).
pub const DEFAULT_LABEL_SCALE: f64 = 1.0;

/// What the scene builder hands this layer (`SceneInput`'s field of the same name).
#[derive(Debug, Clone)]
pub struct Input {
    /// Whether the labels are drawn: the label setting (G:2743). Off in a scene made with
    /// `SceneInput::new`.
    pub shown: bool,
    /// The label size setting (`labelScale`): the text's `sizeScale`. The collision filter tests
    /// every label at 1.3 whatever this is.
    pub label_scale: f64,
    /// The airport codes that have a marker of their own (the focused airport, the selected
    /// flight's origin and destination, G:2744-2746): their labels are left out.
    pub marked: Vec<String>,
    /// Where the layer writes what it draws each frame (for picking).
    pub drawn: Drawn,
}

impl Default for Input {
    fn default() -> Self {
        Input { shown: false, label_scale: DEFAULT_LABEL_SCALE, marked: Vec::new(), drawn: Drawn::default() }
    }
}

impl Input {
    /// The labels drawn at the default size, no airport marked.
    pub fn shown() -> Input {
        Input { shown: true, ..Input::default() }
    }
}

/// One label the layer draws this frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub text: String,
    /// The airport's code, `None` for a place.
    pub iata: Option<String>,
    /// The feature's name (`nameOf`): an airport's tooltip says it (item T8).
    pub name: String,
    /// Where it is, degrees.
    pub lon: f64,
    pub lat: f64,
    /// Its anchor on the screen, CSS pixels from the canvas's top left.
    pub anchor: [f64; 2],
    /// NDC depth of the anchor (`Viewport::project`'s third component).
    pub depth: f64,
    /// The rectangle round its glyph quads as drawn (at the label size setting), CSS pixels.
    pub rect: Rect,
    /// deck's collision fade, `(0.0001, 1]`.
    pub fade: f64,
    pub priority: f64,
    /// `labelColor`, before the fade.
    pub color: [u8; 4],
    /// `labelSize`, CSS pixels before the label size setting.
    pub size: f64,
}

/// A handle to the labels the layer drew in its last frame, in draw order. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct Drawn(Arc<Mutex<Vec<Shown>>>);

impl Drawn {
    fn lock(&self) -> MutexGuard<'_, Vec<Shown>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The labels drawn, in draw order (later on top).
    pub fn labels(&self) -> Vec<Shown> {
        self.lock().clone()
    }

    /// The labels drawn as a pick list in draw order: each its rectangle at its depth, under
    /// `LABEL_PARAMETERS` (depth `always`), keyed by its airport's code (`None` for a place).
    pub fn picks(&self) -> PickList<Option<String>> {
        let mut list = PickList::new();
        for shown in self.lock().iter() {
            list.rect(shown.iata.clone(), shown.rect, shown.depth, DepthTest::Always);
        }
        list
    }

    fn set(&self, labels: Vec<Shown>) {
        *self.lock() = labels;
    }
}

/// What the last placement was worked out for; the same again needs no new one.
#[derive(Debug, Clone, PartialEq)]
struct Placed {
    view: rustradar_scene::camera::ViewState,
    size: [f64; 2],
    map_scale: f64,
    common_centre: glam::DVec3,
    version: u64,
    data: Vec<usize>,
    label_scale: f64,
    generation: u64,
    /// The 3D terrain's ground the labels stand on (Z3).
    ground: u64,
}

/// Row 18: `label-tiles`, `labels`.
pub struct Labels {
    tiles: TileSet<Vec<MapLabel>>,
    /// The tile set's loading state at the last frame.
    was_loaded: bool,
    /// The tiles [`Self::features`] are from.
    from: Vec<TileIndex>,
    /// `labelFeatures`: the labels of the tiles shown.
    features: Vec<MapLabel>,
    /// Moves on with each new `features`.
    version: u64,
    in_view: InView,
    /// Each feature's text laid out in [`Self::atlas`] (`None` until it is needed), valid for
    /// [`Self::laid_generation`].
    laid: Vec<Option<LaidText>>,
    laid_generation: u64,
    atlas: GlyphAtlas,
    texture: AtlasTexture,
    pipeline: TextPipeline,
    batch: TextBatch,
    collision: Group<u64>,
    placed: Option<Placed>,
    /// Whether this frame draws.
    shown: bool,
}

impl Labels {
    pub fn new(init: &Init<'_>) -> Self {
        let tiles = init.tile_set(
            vec![Source::new(io::OPENFREEMAP)],
            DeckSelect(VECTOR_TILES),
            TileSetOptions { max_requests: MAX_REQUESTS, ..Default::default() },
            |tile, bytes, _cancel| Ok(Some(labels_map::decode(tile, &bytes))),
        );
        let mut atlas = GlyphAtlas::new(FontSettings::LABELS);
        let texture = AtlasTexture::new(init.gpu, "label glyphs", &mut atlas);
        let pipeline = TextPipeline::new(init, "labels", DrawState::LABEL);
        let batch = pipeline.batch(&init.gpu.device, "labels", &texture);
        Labels {
            tiles,
            was_loaded: false,
            from: Vec::new(),
            features: Vec::new(),
            version: 0,
            in_view: InView::default(),
            laid: Vec::new(),
            laid_generation: 0,
            atlas,
            texture,
            pipeline,
            batch,
            collision: Group::labels(),
            placed: None,
            shown: false,
        }
    }

    /// The label tiles (for tests).
    pub fn tiles(&self) -> &TileSet<Vec<MapLabel>> {
        &self.tiles
    }

    /// `labelFeatures` (for tests).
    pub fn features(&self) -> &[MapLabel] {
        &self.features
    }

    /// The tiles whose labels show: the selected ones that are in, in selection order, then those
    /// shown before where a selected one is still to come.
    fn sources(&self) -> Vec<TileIndex> {
        let (mut sources, waiting): (Vec<_>, Vec<_>) = self.tiles.selected().iter().partition(|&&t| self.tiles.get(t).is_some());
        let waiting: Vec<_> = waiting.into_iter().filter(|&t| !matches!(self.tiles.state(t), Some(TileState::Empty | TileState::Failed))).collect();
        let held = |t: &TileIndex| !sources.contains(t) && self.tiles.get(*t).is_some() && waiting.iter().any(|w| w.contains(*t) || t.contains(*w));
        let held: Vec<_> = self.from.iter().copied().filter(held).collect();
        sources.extend(held);
        sources
    }

    /// `onLabelTiles`: the labels of the tiles `from`.
    fn show(&mut self, from: Vec<TileIndex>) {
        self.features = from.iter().filter_map(|&t| self.tiles.get(t)).flatten().cloned().collect();
        self.from = from;
        self.version += 1;
        self.in_view.reset();
        self.laid = vec![None; self.features.len()];
        self.atlas.tick();
    }

    /// Lays out the text of `data`'s features not laid out yet, again from scratch whenever the
    /// atlas packs itself anew (which moves the glyphs).
    fn lay_out(&mut self, data: &[usize]) {
        for _ in 0..4 {
            let generation = self.atlas.generation();
            if generation != self.laid_generation {
                self.laid.iter_mut().for_each(|l| *l = None);
                self.laid_generation = generation;
            }
            for &i in data {
                if self.laid[i].is_none() {
                    self.laid[i] = Some(self.atlas.layout(Face::LABEL, &self.features[i].text, &TextLayout::DEFAULT));
                }
            }
            if self.atlas.generation() == generation {
                return;
            }
        }
    }
}

/// A world x difference moved into `[−256, 256)`.
fn wrap_world_x(dx: f64) -> f64 {
    const WORLD: f64 = 512.0;
    dx - WORLD * ((dx + WORLD / 2.0) / WORLD).floor()
}

/// Where a label at `[lon, lat]` (`h` metres up: 0, or the 3D terrain's ground there) is drawn in
/// `view`: its anchor in CSS pixels from the top left, its scale (1: text keeps its size on the
/// screen near and far), and its NDC depth; `None` when it is not in front of the camera.
fn place_anchor(view: &ViewFrame, [lon, lat]: [f64; 2], h: f64) -> Option<([f64; 2], f64, f64)> {
    let mut p = view.viewport.project_position([lon, lat, h]);
    let vp = &*view.viewport;
    if !view.is_globe() {
        p.x = vp.center.x + wrap_world_x(p.x - vp.center.x);
    }
    let clip = vp.view_projection_matrix * DVec4::new(p.x, p.y, p.z, 1.0);
    // (NaN is not in front either)
    if clip.w.is_nan() || clip.w <= 0.0 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some(([(ndc.x + 1.0) / 2.0 * vp.width, (1.0 - ndc.y) / 2.0 * vp.height], 1.0, ndc.z))
}

impl Layer for Labels {
    fn name(&self) -> &'static str {
        "labels"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        let scene = cx.scene;
        let input = &scene.labels;
        self.shown = input.shown;
        if !self.shown {
            // deck finalizes `label-tiles` with its tiles; `labelFeatures` stays
            if !self.tiles.is_empty() {
                self.tiles.clear();
            }
            self.was_loaded = false;
            self.from.clear();
            self.placed = None;
            input.drawn.set(Vec::new());
            return;
        }
        cx.update_tiles(&mut self.tiles, |_, _, labels| labels);
        let loaded = self.tiles.is_loaded();
        let from = self.sources();
        if from != self.from || (loaded && !self.was_loaded) {
            self.show(from);
        }
        self.was_loaded = loaded;

        // `textLayer(withoutMarked(labelsInView(cLon, cLat, zoom), marked), labelScale)`
        let scene_view = cx.scene.view;
        let mut data = labels_map::without_marked(self.in_view.labels(&self.features, scene_view.longitude, scene_view.latitude, scene_view.zoom), &self.features, &input.marked);
        data.retain(|&i| !cx.view.viewport.past_horizon([self.features[i].lon, self.features[i].lat, 0.0]));
        self.lay_out(&data);
        self.texture.sync(cx.gpu, &mut self.atlas);
        let label_scale = input.label_scale;
        let style = TextStyle::LABELS.scaled(label_scale);
        self.batch.set_style(&cx.gpu.queue, &style, &BackgroundStyle::DEFAULT, &FontSettings::LABELS, cx.view);

        let placed = Placed {
            view: cx.view.view,
            size: cx.view.size,
            map_scale: cx.scene.map_scale,
            common_centre: cx.view.common_centre,
            version: self.version,
            data,
            label_scale,
            generation: self.laid_generation,
            ground: cx.scene.stands_on.version(),
        };
        if self.placed.as_ref() == Some(&placed) {
            return;
        }
        // the collision pass for this camera, then the labels it leaves
        let ground = &cx.scene.stands_on;
        let anchors: Vec<_> = placed
            .data
            .iter()
            .map(|&i| {
                let at = [self.features[i].lon, self.features[i].lat];
                place_anchor(cx.view, at, ground.at(at))
            })
            .collect();
        let empty = LaidText { glyphs: Vec::new(), rect: [0.0; 4], font_size: FontSettings::LABELS.font_size, generation: 0 };
        let placings: Vec<Placing<'_>> = placed
            .data
            .iter()
            .zip(&anchors)
            .map(|(&i, at)| {
                let f = &self.features[i];
                Placing {
                    key: f.key(),
                    anchor: at.map(|(anchor, _, _)| anchor),
                    perspective: at.map_or(1.0, |(_, k, _)| k),
                    priority: f.priority_at(cx.view.view.zoom),
                    size: f.size * label_scale,
                    text: self.laid[i].as_ref().unwrap_or(&empty),
                }
            })
            .collect();
        let fades = labels_map::collision_fades(&mut self.collision, cx.view.size, &placings);
        let mut glyphs: Vec<Glyph> = Vec::new();
        let mut shown = Vec::new();
        for ((placing, &fade), (&i, at)) in placings.iter().zip(&fades).zip(placed.data.iter().zip(&anchors)) {
            let Some((anchor, perspective, depth)) = *at else { continue };
            if !labels_map::drawn(fade) {
                continue;
            }
            let f = &self.features[i];
            let mut color = f.color;
            color[3] = (f64::from(color[3]) * fade).round() as u8;
            // (on the 3D terrain, raised by the ground under it: Z3)
            let label = Label::at(cx.view, [f.lon, f.lat, cx.scene.stands_on.at([f.lon, f.lat])], f.size, color);
            glyphs.extend(label.glyphs(placing.text));
            let Some(rect) = labels_map::bounds(labels_map::glyph_quads(placing.text, anchor, f.size * label_scale, perspective)) else { continue };
            shown.push(Shown { text: f.text.clone(), iata: f.iata.clone(), name: f.name.clone(), lon: f.lon, lat: f.lat, anchor, depth, rect, fade, priority: f.priority, color: f.color, size: f.size });
        }
        self.batch.set_glyphs(&cx.gpu.device, &cx.gpu.queue, &glyphs);
        input.drawn.set(shown);
        self.placed = Some(placed);
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if cx.pass != Pass::Map || !self.shown || self.batch.is_empty() {
            return;
        }
        self.pipeline.draw(pass, &self.batch);
    }

    fn drape(&self) -> Drape {
        Drape::Offset
    }

    fn pending(&self) -> bool {
        self.shown && self.tiles.loading()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path as FilePath, PathBuf};
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::{Duration, Instant};

    use rustradar_core::geo::{Basemap, cos_angle};
    use rustradar_scene::camera::ViewState;
    use rustradar_scene::labels_map::{AIRPORT_COLOR, CITY_COLOR};

    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, Offscreen, render_with};
    use crate::io::{DirTiles, FetchRequest, FetchResult, FnFetcher, TileFetcher};
    use crate::layers::{earth, vector_map};
    use crate::renderer::{MapRenderer, SceneInput};

    fn view(latitude: f64, longitude: f64, zoom: f64, pitch: f64, bearing: f64) -> ViewState {
        ViewState { latitude, longitude, zoom, pitch, bearing, position: None }
    }

    /// The plan's named views (section 8).
    fn v1() -> ViewState {
        view(35.0, 10.0, 1.9, 0.0, 0.0)
    }
    fn v2() -> ViewState {
        view(52.0, 10.0, 4.5, 0.0, 0.0)
    }
    fn v3() -> ViewState {
        view(59.33, 18.07, 9.0, 0.0, 0.0)
    }

    const SIZE: [f64; 2] = [1440.0, 900.0];

    /// The scene of `view` on `basemap` with the labels drawn by `labels`: the earth and, on the
    /// dark basemap, the vector map under them.
    fn scene(view: ViewState, basemap: Basemap, labels: Input) -> SceneInput {
        let mut scene = SceneInput::new(view, SIZE, 1.0, basemap);
        scene.earth = earth::Input::SHOWN;
        scene.vector_map = vector_map::Input { shown: basemap == Basemap::Dark };
        scene.labels = labels;
        scene
    }

    fn renderer(gpu: &crate::gpu::Gpu, fetcher: Arc<dyn TileFetcher>) -> MapRenderer {
        let mut renderer = MapRenderer::new(gpu, FORMAT);
        renderer.set_tiles(fetcher, None);
        renderer
    }

    fn shots_dir() -> PathBuf {
        let dir = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    fn save(image: &Image, name: &str) {
        image.save_png(&shots_dir().join(name)).expect("the shot written");
    }

    /// `scene` rendered once nothing is loading any more: [`render_with`] again on the same
    /// renderer (its tiles carry over) while a layer is still pending after its wait, as a debug
    /// build on a busy machine can take longer than one wait.
    fn settled(gpu: &crate::gpu::Gpu, renderer: &mut MapRenderer, scene: &SceneInput) -> Image {
        let mut image = render_with(gpu, renderer, scene, 1.0).expect("rendered");
        for _ in 0..4 {
            if !renderer.pending() {
                break;
            }
            image = render_with(gpu, renderer, scene, 1.0).expect("rendered");
        }
        image
    }

    /// A dark shot of `view` with `labels` from the fixtures at 1440 × 900, saved as `name`, with
    /// no tile missing; the picture and the labels drawn.
    fn shot(view: ViewState, labels: Input, name: &str) -> Option<(Image, Vec<Shown>)> {
        let gpu = gpu()?;
        let fixtures = Arc::new(DirTiles::fixtures());
        let mut renderer = renderer(&gpu, fixtures.clone());
        let drawn = labels.drawn.clone();
        let image = settled(&gpu, &mut renderer, &scene(view, Basemap::Dark, labels));
        save(&image, name);
        assert!(!renderer.pending(), "still loading: {:?}", renderer.pending_layers());
        assert!(fixtures.misses().is_empty(), "the fixtures lack {:?}", fixtures.misses());
        Some((image, drawn.labels()))
    }

    /// The map at 1440 × 900 clear of the UI's places.
    const MAP: [u32; 4] = [360, 80, 1370, 880];

    fn named<'a>(drawn: &'a [Shown], text: &str) -> &'a Shown {
        drawn.iter().find(|s| s.text == text).unwrap_or_else(|| panic!("{text:?} is not drawn"))
    }

    /// Pixels in [`MAP`] within `tolerance` levels of `rgb` on each channel.
    fn near(image: &Image, rgb: [u8; 3], tolerance: u8) -> usize {
        let [x0, y0, x1, y1] = MAP;
        (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| image.pixel(x, y)[..3].iter().zip(rgb).all(|(&a, b)| a.abs_diff(b) <= tolerance)).count()
    }

    /// No two labels drawn overlap.
    fn assert_no_overlaps(drawn: &[Shown]) {
        for (i, a) in drawn.iter().enumerate() {
            for b in &drawn[i + 1..] {
                assert!(!a.rect.overlaps(&b.rect), "{:?} overlaps {:?}", a.text, b.text);
            }
        }
    }

    /// The decode step on a V3 fixture tile: Stockholm's name and Bromma's code with today's text,
    /// size, colour and priority.
    #[test]
    fn a_fixture_tile_gives_place_names_and_airport_codes() {
        let tile = TileIndex::new(281, 150, 9);
        let bytes = DirTiles::fixtures().read(io::OPENFREEMAP, tile).expect("read").expect("a V3 tile");
        let labels = labels_map::decode(tile, &bytes);
        let find = |text: &str| labels.iter().find(|l| l.text == text).unwrap_or_else(|| panic!("no {text:?} in {}", labels.len()));
        let stockholm = find("Stockholm");
        assert_eq!((stockholm.size, stockholm.color, stockholm.priority, stockholm.iata.as_deref()), (14.0, CITY_COLOR, 780.0, None));
        assert!((stockholm.lon - 18.07).abs() < 0.05 && (stockholm.lat - 59.33).abs() < 0.05, "{stockholm:?}");
        let bromma = find("BMA");
        assert_eq!((bromma.size, bromma.color, bromma.priority, bromma.iata.as_deref()), (12.0, AIRPORT_COLOR, 600.0, Some("BMA")));
        // places first, then airports, as loaders.gl walks `layers`
        let first_airport = labels.iter().position(|l| l.iata.is_some()).expect("an airport");
        assert!(labels[first_airport..].iter().all(|l| l.iata.is_some()));
    }

    /// V2 (Europe, zoom 4.5): country and city names in their colours, none overlapping.
    #[test]
    fn v2_draws_country_and_city_names() {
        let Some((image, drawn)) = shot(v2(), Input::shown(), "b4-dark-v2-1440x900.png") else { return };
        let cities = near(&image, [241, 238, 231], 2);
        let countries = near(&image, [162, 172, 183], 2);
        eprintln!("V2: {} labels; city pixels {cities}, country {countries}", drawn.len());
        assert_no_overlaps(&drawn);
        assert!(cities > 1_000 && countries > 200, "city {cities}, country {countries}");
        for text in ["Berlin", "Paris", "London", "GERMANY"] {
            assert_eq!(named(&drawn, text).fade, 1.0, "{text}");
        }
    }

    /// V3 (Stockholm, zoom 9): the city's name in `(241,238,231)`, Bromma's code in
    /// `(55,142,240)`, none overlapping. The pick list gives Bromma's code under its label.
    #[test]
    fn v3_draws_the_city_s_name_and_bromma_s_code() {
        let Some((image, drawn)) = shot(v3(), Input::shown(), "b4-dark-v3-1440x900.png") else { return };
        let cities = near(&image, [241, 238, 231], 2);
        let airports = near(&image, [55, 142, 240], 0);
        eprintln!("V3: {} labels; city pixels {cities}, airport {airports}", drawn.len());
        assert_no_overlaps(&drawn);
        assert!(cities > 100 && airports > 15, "city {cities}, airport {airports}");
        let stockholm = named(&drawn, "Stockholm");
        let bromma = named(&drawn, "BMA");
        assert_eq!((stockholm.fade, stockholm.color, bromma.fade, bromma.iata.as_deref()), (1.0, CITY_COLOR, 1.0, Some("BMA")));
        // picking: Bromma's code at its anchor, Stockholm's name (a place: no code) at its own
        let frame = ViewFrame::new(&v3(), SIZE, 1.0, 0.0);
        let picks = Input::shown().drawn.picks();
        assert!(picks.is_empty(), "a new handle holds nothing");
        let handle = Input::shown();
        handle.drawn.set(drawn.clone());
        let picks = handle.drawn.picks();
        assert_eq!(picks.len(), drawn.len());
        let hit = picks.pick(&frame.viewport, bromma.anchor, 1.0).expect("a label under Bromma's anchor");
        assert_eq!((hit.key.as_deref(), hit.distance_px), (Some("BMA"), 0.0));
        let hit = picks.pick(&frame.viewport, stockholm.anchor, 1.0).expect("a label under Stockholm's anchor");
        assert_eq!((drawn[hit.index].text.as_str(), hit.key), ("Stockholm", &None));
    }

    /// The label size setting scales the text drawn and the room it takes: larger labels, each 1.5
    /// times as wide, no more of them, none overlapping. A marked airport loses its label.
    #[test]
    fn the_size_setting_scales_the_text_and_marked_airports_lose_their_labels() {
        let Some(gpu) = gpu() else { return };
        let mut renderer = renderer(&gpu, Arc::new(DirTiles::fixtures()));
        let mut run = |labels: Input| {
            let drawn = labels.drawn.clone();
            settled(&gpu, &mut renderer, &scene(v3(), Basemap::Dark, labels));
            drawn.labels()
        };
        let normal = run(Input::shown());
        let large = run(Input { label_scale: 1.5, ..Input::shown() });
        let marked = run(Input { marked: vec!["BMA".into(), "ARN".into()], ..Input::shown() });
        assert!(large.len() <= normal.len(), "{} large, {} normal", large.len(), normal.len());
        assert_no_overlaps(&large);
        for b in &large {
            let Some(a) = normal.iter().find(|a| a.text == b.text && a.anchor == b.anchor) else { continue };
            let (wa, wb) = (a.rect.width(), b.rect.width());
            assert!((wb - 1.5 * wa).abs() < 1e-6, "{}: {wa} → {wb}", a.text);
        }
        assert!(normal.iter().any(|s| s.iata.as_deref() == Some("BMA")));
        assert!(marked.iter().all(|s| s.iata.as_deref() != Some("BMA")), "BMA is marked");
        assert_eq!(named(&marked, "Stockholm").fade, 1.0);
    }

    /// V1 (the whole globe, zoom 1.9): only labels facing the camera (`cosAngle > 0.42` from the
    /// view's centre), so nothing on the far side shows through the globe; country names and big
    /// cities, none overlapping.
    #[test]
    fn far_out_only_labels_facing_the_camera_are_drawn() {
        let Some((_image, drawn)) = shot(v1(), Input::shown(), "b4-dark-v1-1440x900.png") else { return };
        let v = v1();
        eprintln!("V1: {} labels: {:?}", drawn.len(), drawn.iter().map(|s| s.text.as_str()).collect::<Vec<_>>());
        assert!(drawn.len() > 10 && drawn.iter().any(|s| s.color == labels_map::COUNTRY_COLOR), "{drawn:?}");
        assert_no_overlaps(&drawn);
        for s in &drawn {
            assert!(cos_angle(s.lon, s.lat, v.longitude, v.latitude) > labels_map::HORIZON_MIN_COS, "{s:?}");
        }
    }

    /// A fetcher that keeps back the tiles of `held` until it is opened, and answers every other
    /// tile from the fixtures at once.
    struct Gate {
        tiles: DirTiles,
        held: Mutex<Vec<TileIndex>>,
        waiting: Mutex<Vec<(TileIndex, Sender<FetchResult>)>>,
    }

    impl Gate {
        fn new(held: Vec<TileIndex>) -> Arc<Self> {
            Arc::new(Gate { tiles: DirTiles::fixtures(), held: Mutex::new(held), waiting: Mutex::new(Vec::new()) })
        }

        /// Answers the tiles held back (with the bytes of `instead`, when given), and from now on
        /// every tile at once.
        fn open(&self, instead: Option<TileIndex>) {
            self.held.lock().unwrap().clear();
            for (tile, tx) in self.waiting.lock().unwrap().drain(..) {
                let _ = tx.send(self.tiles.read(io::OPENFREEMAP, instead.unwrap_or(tile)));
            }
        }

        fn hold(&self, tiles: Vec<TileIndex>) {
            *self.held.lock().unwrap() = tiles;
        }

        fn waiting(&self) -> usize {
            self.waiting.lock().unwrap().len()
        }
    }

    impl TileFetcher for Gate {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            if self.held.lock().unwrap().contains(&request.tile) {
                let (tx, rx) = mpsc::channel();
                self.waiting.lock().unwrap().push((request.tile, tx));
                rx
            } else {
                self.tiles.fetch(request)
            }
        }
    }

    /// The z9 tile under `[lon, lat]`.
    fn z9([lon, lat]: [f64; 2]) -> TileIndex {
        let n = 512.0;
        let phi = lat.to_radians();
        let y = (1.0 - (phi.tan() + 1.0 / phi.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
        TileIndex::new(((lon + 180.0) / 360.0 * n).floor() as u32, y.floor() as u32, 9)
    }

    /// Each tile's labels show as it comes in. While one is held back the others' are drawn; after a
    /// pan the labels already there stay (moved with the camera). Every label tile also carries its
    /// neighbours' places (OpenMapTiles' place buffer), so the tile held back after the pan is
    /// answered with the bytes of 279/150 to tell its labels apart: Eskilstuna's lands 4 columns
    /// east, in the sea off the archipelago, where no other tile has a label.
    #[test]
    fn labels_show_as_their_tiles_come_in() {
        let Some(gpu) = gpu() else { return };
        // 1000 × 400 px at V3 spans about 17.38° to 18.76° east (z9 columns 280 to 282, row 150);
        // 0.6° further east it reaches into column 283
        let size = [1000.0, 400.0];
        let start = v3();
        let east = ViewState { longitude: start.longitude + 0.6, ..start };
        let new_tile = z9([19.1, start.latitude]);
        assert_eq!((new_tile.x, new_tile.y), (283, 150));
        let gate = Gate::new(vec![z9([start.longitude, start.latitude])]);
        let mut renderer = renderer(&gpu, gate.clone());
        let target = Offscreen::new(&gpu, [1000, 400]);
        let input = Input::shown();
        let drawn = input.drawn.clone();
        let frames = |renderer: &mut MapRenderer, view: ViewState, until: &dyn Fn(&MapRenderer) -> bool| {
            let mut scene = SceneInput::new(view, size, 1.0, Basemap::Dark);
            scene.labels = input.clone();
            renderer.update(scene);
            let started = Instant::now();
            while !until(renderer) && started.elapsed() < Duration::from_secs(120) {
                renderer.render(&gpu, target.view(), target.size(), 0.0);
                gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("polled");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // every tile but the centre's: theirs already
        frames(&mut renderer, start, &|_| gate.waiting() > 0);
        let asked = Instant::now();
        frames(&mut renderer, start, &|_| asked.elapsed() > Duration::from_secs(2));
        assert!(renderer.pending(), "the held tile keeps the layer loading");
        assert!(!drawn.labels().is_empty(), "nothing drawn before the last tile is in");
        // the centre's tile comes in: the labels of every selected tile
        gate.open(None);
        frames(&mut renderer, start, &|r| !r.pending());
        let before = drawn.labels();
        assert!(before.iter().any(|s| s.text == "Stockholm"), "{before:?}");
        // a pan that selects one more tile, held back: the old labels, moved
        gate.hold(vec![new_tile]);
        frames(&mut renderer, east, &|_| gate.waiting() > 0);
        let asked = Instant::now();
        frames(&mut renderer, east, &|_| asked.elapsed() > Duration::from_secs(2));
        let during = drawn.labels();
        assert!(!during.is_empty() && !during.iter().any(|s| s.text == "Eskilstuna"), "{during:?}");
        let mut common = 0;
        for s in &during {
            let Some(old) = before.iter().find(|b| b.text == s.text && b.lon == s.lon && b.lat == s.lat) else { continue };
            assert!(s.anchor[0] < old.anchor[0] - 300.0, "{:?} did not move with the pan: {:?} → {:?}", s.text, old.anchor, s.anchor);
            common += 1;
        }
        assert!(common > 10, "{common} labels drawn before and after the pan");
        // the tile comes in: its labels too
        gate.open(Some(TileIndex::new(279, 150, 9)));
        frames(&mut renderer, east, &|r| !r.pending());
        let after = drawn.labels();
        let new = |s: &&Shown| z9([s.lon, s.lat]) == new_tile && !during.iter().any(|d| d.text == s.text);
        assert!(after.iter().any(|s| new(&s)), "none of the new tile's labels: {after:?}");
    }

    /// The labels show on every basemap while the setting is on; off, nothing is asked for and
    /// nothing is drawn or pickable.
    #[test]
    fn labels_show_on_every_basemap_and_nothing_is_asked_while_off() {
        let Some(gpu) = gpu() else { return };
        let size = [600.0, 400.0];
        let asked: Arc<Mutex<Vec<TileIndex>>> = Arc::default();
        let noted = asked.clone();
        let tiles = DirTiles::fixtures();
        let fetcher = Arc::new(FnFetcher(move |source: &str, tile| {
            if source == io::OPENFREEMAP {
                noted.lock().unwrap().push(tile);
            }
            tiles.read(source, tile)
        }));
        let mut renderer = renderer(&gpu, fetcher);
        let off = Input::default();
        let drawn = off.drawn.clone();
        let mut scene = SceneInput::new(v3(), size, 1.0, Basemap::Dark);
        scene.labels = off;
        render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        assert!(asked.lock().unwrap().is_empty() && drawn.labels().is_empty());
        for basemap in [Basemap::Satellite, Basemap::Dark] {
            let input = Input::shown();
            let drawn = input.drawn.clone();
            let mut scene = SceneInput::new(v3(), size, 1.0, basemap);
            scene.labels = input.clone();
            settled(&gpu, &mut renderer, &scene);
            assert!(drawn.labels().iter().any(|s| s.text == "Stockholm"), "{basemap:?}");
            // turned off: nothing drawn, nothing to pick
            scene.labels = Input { shown: false, ..input };
            render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            assert!(drawn.labels().is_empty() && drawn.picks().is_empty(), "{basemap:?}");
        }
    }
}
