//! Pitched roofs and Overture's heights (item R6; doc 04 §7.5, §7.7; row 9.4 of doc 04 §1):
//! Streets GL's buildings on the realistic map with the roofs their tiles map (`tileRoofs`,
//! `building-layer.ts`; `roofs.ts`, ported as `rustradar_scene::roofs`) and, where a building has
//! neither a height nor levels mapped, the height Overture Maps gives it (`sglBuildingFetch`,
//! `withOvertureHeights`, `overture.ts`; its pure part is `rustradar_scene::overture`). The
//! buildings themselves are R4's [`super::buildings_realistic`], whose tiles are decoded here
//! ([`decode`]) and whose draw loop draws each tile's roofs after its buildings ([`Roofs`]).
//!
//! What today's app does, and so this module:
//! - **Overture's heights** (`sglBuildingFetch`): a Streets GL tile's buildings with neither
//!   `height` nor `levels` (as loaders.gl's binary tiles read them: a numeric property a building
//!   lacks is 0, and 0 is none) are looked up by the middle of their vertices (every ring of every
//!   polygon of the feature, each ring's closing point included) in the zoom-14 tiles of Overture's
//!   buildings archive ([`OVERTURE`], `backend::overture` through the app's tile fetcher): the tallest
//!   Overture building or part whose outline holds the point gives its height, else its floors
//!   as `levels` ([`Overture::heights_at`], `heightsAt`). Overture's tiles are kept as
//!   `tileBuildings` keeps them: the last [`overture::TILES_CACHED`] asked for (as many again of the
//!   estimates), first in first out. A tile that could not be had has no buildings for the tile that asked, but is not kept
//!   (`tileBuildings` keeps it so): a network drop must not flatten a city for good. Once any building has been given
//!   a height, every building's `height` and `levels` read as the `Float32Array`s
//!   `withOvertureHeights` writes them into (`f32`; 0 where the column was not numeric).
//! - **Pitched roofs** (`tileRoofs`, only in Streets GL's tiles, which stand: zoom 16): for each
//!   building with a pitched roof type (`pitched`), a roof height above 0 and not a roof on posts,
//!   each of its polygons in metres east and north of the tile's north-west corner (the tile's
//!   width `2π · 6 378 137 · cos(middle latitude) / 2^z`) is roofed by `roof_parts` from its eaves
//!   (`height − roofHeight`), with its gables; each corner carries the building's look
//!   (`styleAt`'s seed, `buildingStyle`): a gable a wall of the façade without windows, its
//!   texture in bays and storeys (`u / 4, v / 3.3`); a roof face along its own slope in metres,
//!   in the shader's colour for its roofing, or in its own mapped `roofColor` toned down as a wall
//!   colour is (`hexRgb`). deck draws the mesh in `METER_OFFSETS` from the tile's corner
//!   (SimpleMeshLayer, `composeModelMatrix`), which reads metres with math.gl's 40 030 km round
//!   the Earth at the corner's latitude (and its first-order change northwards): so today's roofs
//!   are 0.11 % larger about the tile's corner than the walls they stand on (up to 0.35 m at the
//!   far corner of a zoom-16 tile), and the port puts each corner where deck does
//!   ([`deck_meter_offset`]).
//! - **Shaded** in their roofing (tiles, metal, eternit, felt) along each face's own slope, in their
//!   mapped colour or their material's, the gables as their building's wall. (The web app before
//!   lost each corner's material on the way to its shader and drew them all as plain plaster.)
//! - **Drawn** after the tile's buildings with the building shader's roof entry points
//!   (`vs_roof`, `fs_roof`: `RoofExtension`'s `roofInject`, the tangent across the slope, no shade
//!   at the foot) and `NO_CULL`, not clipped to the tile (the roofs' SimpleMeshLayer has no
//!   `ClipExtension`): a building over a tile's edge has its whole roof from each tile it is in.
//!
//! Where the work is done: [`decode`] runs on the worker pool as the tile's decode step, with the
//! heights that are in by then. It asks for those that are not and never waits for them (a few jobs
//! that did held up the ground, the roads and the trees): such a tile stands as its own data has it,
//! and is loaded again once they have come ([`Overture::arrived`], which the layer asks each frame).
//! Headless, the fixture folder's archive answers at once ([`archive_tile`], read by `io::DirTiles`).
//!
//! Deviations, invisible: a roof's heights are in the tile frame's metres, as its walls' (deck's
//! `METER_OFFSETS` reads them at the tile's corner: within 0.1 % of the walls' metres); an
//! Overture tile whose request the fetcher dropped is asked again by the next tile that needs it
//! (today's failed promise stays cached as no buildings).

use std::collections::{HashMap, VecDeque};
use std::f64::consts::PI;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use rustradar_core::mvt::{self, GeomType};
use rustradar_scene::overture::{self, Building, Feature, Geometry, Height, Polygons, Span};
use rustradar_scene::roofs::{RoofInput, pitched, roof_parts};
use rustradar_scene::streets_gl::{Properties, sgl_building};
use rustradar_scene::tess::buildings::{
    self as tess, BuildingLook, CITY_CLOSE_ZOOM, RealisticTile, RealisticVertex, ROOF_FACE, ROOF_OWN_COLOUR, SGL_SOURCE_LAYER, STYLE_WALL,
};
use rustradar_scene::tiles::{TileIndex, osm_tile_to_lng_lat};
use serde_json::Value;

use super::buildings_realistic::BuildingShader;
use super::{DrawCx, Init};
use crate::frame::FrameSlot;
use crate::io::{Fetch, FetchError, FetchResult, TileFetcher};
use crate::jobs::Cancel;
use crate::pipelines::fill;
use crate::state::DrawState;
use crate::tiles::TileRuntime;

/// Overture's buildings archive, as the app's tile fetcher is asked for it (`backend::overture::
/// NAME`): zoom-14 tiles of MVT, gunzipped, layers `building` and `building_part`.
pub const OVERTURE: &str = "overture";

/// A fixture folder's archive of Overture's buildings (`backend::overture::FIXTURE`), in the
/// folder or beside its `tiles` folder.
pub const OVERTURE_FIXTURE: &str = "overture/buildings.pmtiles";

/// EUBUCCO's estimated heights, as the tile fetcher is asked for them: the tiles of
/// [`ESTIMATES_FILE`], which a fixture folder may hold too.
pub const ESTIMATES: &str = "building-heights";
pub const ESTIMATES_FILE: &str = "building-heights.pmtiles";

/// A window bay and a storey (`BAY_M`, `STOREY_M`): a gable's texture, in its units.
const BAY_M: f64 = tess::BAY_M;
const STOREY_M: f64 = tess::STOREY_M;

/// Web Mercator's equator (`EARTH_CIRCUMFERENCE` of `building-layer.ts`), metres.
const EARTH_CIRCUMFERENCE: f64 = 2.0 * PI * 6_378_137.0;
/// Degrees to radians (`DEG`, as `building-layer.ts` multiplies by it: a roof's corners are the
/// TypeScript's to the last bit).
const DEG: f64 = PI / 180.0;

// --- Overture's heights ----------------------------------------------------------------------------

/// A zoom-14 tile of heights: its source ([`OVERTURE`] or [`ESTIMATES`]), `x` and `y`.
type Key = (&'static str, u32, u32);

/// A tile's buildings with a height or floors, read from its bytes by the first worker to need them.
type Buildings = LazyLock<Vec<Building>, Box<dyn FnOnce() -> Vec<Building> + Send>>;

/// A tile of heights as the map keeps it.
enum Kept {
    Loading(Fetch),
    /// `None`: there is no tile there.
    Ready(Option<Arc<Buildings>>),
}

impl Kept {
    /// The tile `key` as `answer` has it; `None` where it could not be had.
    fn answered((source, x, y): Key, answer: FetchResult) -> Option<Self> {
        let read = if source == OVERTURE { tall_buildings_of } else { overture::estimates_of };
        Some(Kept::Ready(answer.ok()?.map(|bytes| Arc::new(Buildings::new(Box::new(move || read(&bytes, x, y)))))))
    }
}

/// What [`Overture`] keeps: the tiles of heights, in the order first asked for.
struct Store {
    /// The tile runtime's generation the tiles came through (a new fetcher drops them, as it does
    /// every tile set's tiles).
    generation: u64,
    tiles: HashMap<Key, Kept>,
    order: VecDeque<Key>,
    /// The map's tiles decoded without some of their heights, and which those are.
    waiting: HashMap<TileIndex, Vec<Key>>,
}

impl Store {
    fn new(generation: u64) -> Self {
        Store { generation, tiles: HashMap::new(), order: VecDeque::new(), waiting: HashMap::new() }
    }

    /// The tile `key`, asked of `fetcher` where it is not kept; `None` where it can't be had.
    fn tile(&mut self, key: Key, fetcher: &dyn TileFetcher) -> Option<&Kept> {
        if !self.tiles.contains_key(&key) {
            let (source, x, y) = key;
            let mut fetch = Fetch::start(fetcher, source.into(), TileIndex::new(x, y, overture::ZOOM));
            // (a fixture folder has answered by now)
            let kept = match fetch.poll() {
                Some(answer) => Kept::answered(key, answer)?,
                None => Kept::Loading(fetch),
            };
            // the oldest go, but those a tile of the map still waits for
            while self.tiles.len() >= 2 * overture::TILES_CACHED
                && let Some(i) = self.order.iter().position(|k| !self.waiting.values().flatten().any(|w| w == k))
                && let Some(oldest) = self.order.remove(i)
            {
                self.tiles.remove(&oldest);
            }
            self.order.push_back(key);
            self.tiles.insert(key, kept);
        }
        self.tiles.get(&key)
    }
}

/// Overture's tiles for the map's Streets GL buildings (`tileBuildings`'s cache, `heightsAt`) and
/// EUBUCCO's estimates beside them, fetched through the tile runtime's fetcher as the sources
/// [`OVERTURE`] and [`ESTIMATES`]. Cheap to clone; every clone shares the tiles. The worker pool
/// takes the heights that are in ([`Self::heights_at`]), and nothing waits for the others: the
/// layer looks for them each frame ([`Self::arrived`]).
#[derive(Clone)]
pub struct Overture(Arc<(Mutex<Store>, TileRuntime)>);

impl std::fmt::Debug for Overture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Overture").field("tiles", &self.len()).finish_non_exhaustive()
    }
}

/// The work stopped: its tile was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl Overture {
    pub fn new(runtime: &TileRuntime) -> Self {
        Overture(Arc::new((Mutex::new(Store::new(runtime.generation())), runtime.clone())))
    }

    fn lock(&self) -> MutexGuard<'_, Store> {
        let mut store = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        let generation = self.0.1.generation();
        if store.generation != generation {
            *store = Store::new(generation);
        }
        store
    }

    /// How many tiles of heights it keeps (loaded or loading).
    pub fn len(&self) -> usize {
        self.lock().tiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// What is known by now of the heights of the buildings `spans` of the map's tile `tile`: the
    /// tallest Overture building (or part) at each one's middle (`heightsAt`), and EUBUCCO's
    /// estimate where that is better. With how many tiles of heights are still to come: they are
    /// asked for, and `tile` waits for them ([`Self::arrived`]).
    pub fn heights_at(&self, tile: TileIndex, spans: &[Span]) -> (Vec<Option<Height>>, usize) {
        let points: Vec<[f64; 2]> = spans.iter().map(|s| s.at).collect();
        let middles: Vec<[f64; 2]> = spans.iter().map(|s| s.middle).collect();
        let fetcher = self.0.1.fetcher();
        let mut store = self.lock();
        store.waiting.remove(&tile);
        let mut held = |source, places: &[[f64; 2]]| {
            let n = 1i64 << overture::ZOOM;
            let mut held = HashMap::new();
            // (a tile off the world has none)
            for (x, y) in overture::tiles_of(places).into_iter().filter(|(x, y)| (0..n).contains(x) && (0..n).contains(y)) {
                let key = (source, x as u32, y as u32);
                match store.tile(key, &*fetcher) {
                    Some(Kept::Ready(Some(buildings))) => _ = held.insert((x, y), Arc::clone(buildings)),
                    Some(Kept::Loading(_)) => store.waiting.entry(tile).or_default().push(key),
                    Some(Kept::Ready(None)) | None => {}
                }
            }
            held
        };
        let (tall, estimates) = (held(OVERTURE, &points), held(ESTIMATES, &middles));
        let missing = store.waiting.get(&tile).map_or(0, Vec::len);
        drop(store);
        let read = |held: HashMap<(i64, i64), Arc<Buildings>>| held.into_iter().map(|(at, buildings)| (at, Vec::clone(&buildings))).collect::<HashMap<_, _>>();
        let (tall, estimates) = (read(tall), read(estimates));
        let found = overture::heights_at(&points, &tall);
        (spans.iter().zip(found).map(|(span, found)| overture::with_estimate(found, overture::estimate_at(span, &estimates))).collect(), missing)
    }

    /// The map's tiles to load again, now that heights they were decoded without are in (looked
    /// for, never waited for): once nothing a tile waits for is still on its way, and only if some
    /// of it came. One whose heights all failed stays as it is: the next tile to need them asks
    /// again. What no tile the map still holds (`held`) waits for is not fetched on.
    pub fn arrived(&self, held: impl Fn(TileIndex) -> bool) -> Vec<TileIndex> {
        let mut store = self.lock();
        let Store { tiles, order, waiting, .. } = &mut *store;
        waiting.retain(|&tile, _| held(tile));
        tiles.retain(|key, kept| {
            let Kept::Loading(fetch) = kept else { return true };
            if !waiting.values().flatten().any(|k| k == key) {
                return false;
            }
            let Some(answer) = fetch.poll() else { return true };
            Kept::answered(*key, answer).map(|ready| *kept = ready).is_some()
        });
        order.retain(|key| tiles.contains_key(key));
        let mut again = Vec::new();
        waiting.retain(|&tile, keys| {
            let loading = keys.iter().any(|key| matches!(tiles.get(key), Some(Kept::Loading(_))));
            if !loading && keys.iter().any(|key| matches!(tiles.get(key), Some(Kept::Ready(Some(_))))) {
                again.push(tile);
            }
            loading
        });
        again
    }

    /// Whether a tile of the map that is `shown` waits for heights.
    pub fn awaited_by(&self, shown: impl Fn(TileIndex) -> bool) -> bool {
        self.lock().waiting.keys().any(|&tile| shown(tile))
    }
}

/// An Overture tile's buildings with a height or floors (`tileBuildings`' parse and
/// `tallBuildings`): its `building` then `building_part` layers decoded as loaders.gl's MVT loader
/// hands them over as GeoJSON in longitude and latitude (`shape: "geojson"`, `coordinates:
/// "wgs84"`): each ring closed, rings of no area dropped (but a lone ring), grouped into polygons
/// by the turn of the first (`classifyRings`), projected as `projectToLngLat` does.
pub fn tall_buildings_of(mvt: &[u8], x: u32, y: u32) -> Vec<Building> {
    let mut features = Vec::new();
    for name in overture::LAYERS {
        let Some(layer) = mvt::layer(mvt, name) else { continue };
        let extent = layer.extent;
        let size = extent * 2f64.powi(overture::ZOOM as i32);
        let (x0, y0) = (extent * f64::from(x), extent * f64::from(y));
        let lng_lat = |(px, py): (f64, f64)| -> [f64; 2] {
            let lon = ((px + x0) * 360.0) / size - 180.0;
            let y2 = 180.0 - ((py + y0) * 360.0) / size;
            [lon, (360.0 / PI) * ((y2 * PI) / 180.0).exp().atan() - 90.0]
        };
        for feature in layer.features() {
            let geometry = match feature.kind {
                GeomType::Polygon => {
                    let rings: Vec<Vec<(f64, f64)>> = feature
                        .rings()
                        .into_iter()
                        .map(|mut ring| {
                            ring.push(ring[0]);
                            ring
                        })
                        .collect();
                    let polygons: Vec<Vec<Vec<[f64; 2]>>> =
                        classify_rings(rings).into_iter().map(|polygon| polygon.into_iter().map(|ring| ring.into_iter().map(lng_lat).collect()).collect()).collect();
                    match <[_; 1]>::try_from(polygons) {
                        Ok([polygon]) => Geometry::Polygon(polygon),
                        Err(polygons) => Geometry::MultiPolygon(polygons),
                    }
                }
                _ => Geometry::Other,
            };
            features.push(Feature { geometry, properties: feature.json_properties() });
        }
    }
    overture::tall_buildings(features)
}

/// loaders.gl's `classifyRings`: rings of no area left out (`signedArea`), the first one's turn
/// starting each polygon and the other turn a hole of the one before; a lone ring is a polygon
/// whatever its area.
fn classify_rings(rings: Vec<Vec<(f64, f64)>>) -> Vec<Vec<Vec<(f64, f64)>>> {
    if rings.len() <= 1 {
        return vec![rings];
    }
    let signed_area = |ring: &[(f64, f64)]| {
        let mut sum = 0.0;
        let mut j = ring.len().wrapping_sub(1);
        for i in 0..ring.len() {
            let (p1, p2) = (ring[i], ring[j]);
            sum += (p2.0 - p1.0) * (p1.1 + p2.1);
            j = i;
        }
        sum
    };
    let mut polygons = Vec::new();
    let mut polygon: Option<Vec<Vec<(f64, f64)>>> = None;
    let mut ccw = None;
    for ring in rings {
        let area = signed_area(&ring);
        if area == 0.0 {
            continue;
        }
        let ccw = *ccw.get_or_insert(area < 0.0);
        if ccw == (area < 0.0) {
            if let Some(done) = polygon.take() {
                polygons.push(done);
            }
            polygon = Some(vec![ring]);
        } else if let Some(polygon) = &mut polygon {
            polygon.push(ring);
        }
    }
    polygons.extend(polygon);
    polygons
}

/// Whether a layer's `key` is a numeric column of loaders.gl's binary tile (`deduceArrayType`):
/// every feature that has it gives a finite number.
fn numeric_column(layer: &mvt::Layer<'_>, key: &str) -> bool {
    layer.features().all(|f| match f.get(key) {
        None => true,
        Some(&mvt::Value::Num(n)) => n.is_finite(),
        Some(_) => false,
    })
}

/// What a Streets GL tile's buildings are given by Overture (`withOvertureHeights`), applied to
/// each building's properties by [`Self::apply`] before they are read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Given {
    /// Whether anything was found at all (else nothing changes).
    found: bool,
    /// Whether `height` and `levels` are numeric columns of the tile.
    numeric: [bool; 2],
    /// By the feature's place in its layer: what Overture has for it.
    heights: HashMap<usize, Height>,
}

impl Given {
    /// How many buildings were given a height or levels.
    pub fn len(&self) -> usize {
        self.heights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    /// The `index`th feature's properties as the layer reads them once Overture's heights are in:
    /// `height` and `levels` from the `Float32Array` columns `withOvertureHeights` makes (each
    /// value rounded to `f32`, 0 where the column was not numeric), Overture's own height (else
    /// its floors as levels) where it was given one.
    pub fn apply(&self, index: usize, p: &mut Properties) {
        if !self.found {
            return;
        }
        let column = |p: &Properties, name: &str, numeric: bool| if numeric { p.get(name).and_then(Value::as_f64).unwrap_or(0.0) as f32 } else { 0.0 };
        let (mut height, mut levels) = (column(p, "height", self.numeric[0]), column(p, "levels", self.numeric[1]));
        if let Some(f) = self.heights.get(&index) {
            if f.height > 0.0 {
                height = f.height as f32;
            } else {
                levels = f.floors as f32;
            }
        }
        p.insert("height".into(), Value::from(f64::from(height)));
        p.insert("levels".into(), Value::from(f64::from(levels)));
    }
}

/// Overture's heights for the buildings of Streets GL's tile `tile` (`bytes`, as served):
/// `withOvertureHeights` with `heights_at` answering for the buildings' middles. Nothing is asked
/// where every building has a height or levels.
pub fn overture_heights(tile: TileIndex, bytes: &[u8], heights_at: impl FnOnce(&[Span]) -> Vec<Option<Height>>) -> Given {
    let Some(layer) = mvt::layers_named(bytes, &[SGL_SOURCE_LAYER]).into_iter().next() else { return Given::default() };
    let numeric = [numeric_column(&layer, "height"), numeric_column(&layer, "levels")];
    // the tile's polygons as loaders.gl's binary tile holds them: each vertex its feature
    let mut polygons = Polygons { size: 2, ..Polygons::default() };
    let mut columns: [Vec<f32>; 2] = [Vec::new(), Vec::new()];
    let extent = layer.extent;
    for (index, feature) in layer.features().enumerate() {
        if feature.kind != GeomType::Polygon {
            continue;
        }
        let values = ["height", "levels"].map(|name| match feature.get(name) {
            Some(&mvt::Value::Num(n)) => n as f32,
            _ => 0.0,
        });
        for ring in tess::binary_polygons(&feature, extent).iter().flatten() {
            for &[u, v] in ring {
                polygons.positions.extend([f64::from(u), f64::from(v)]);
                polygons.feature_ids.push(index as u32);
                for (column, value) in columns.iter_mut().zip(values) {
                    column.push(value);
                }
            }
        }
    }
    for ((name, column), numeric) in ["height", "levels"].into_iter().zip(columns).zip(numeric) {
        if numeric {
            polygons.numeric_props.insert(name.to_owned(), column);
        }
    }
    let spans = overture::unheighted(&polygons, tile.x, tile.y, tile.z);
    if spans.is_empty() {
        return Given::default();
    }
    let found = heights_at(&spans);
    let mut given = Given { found: found.iter().any(Option::is_some), numeric, heights: HashMap::new() };
    for (span, height) in spans.iter().zip(found) {
        if let Some(height) = height {
            given.heights.insert(polygons.feature_ids[span.start] as usize, height);
        }
    }
    given
}

// --- the roofs ---------------------------------------------------------------------------------------

/// deck's `METER_OFFSETS` from the tile's north-west corner (`[west, north, 0]`), as its
/// `project_offset_` reads `x` metres east and `y` north there: math.gl's units per metre at the
/// corner's latitude (`getDistanceScales` with `highPrecision`: 512 units round 40 030 km), the
/// east one changing with `y` (`unitsPerMeter2`). In the tile's units (`v` south).
pub fn deck_meter_offset(tile: TileIndex, x: f64, y: f64) -> [f64; 2] {
    const WORLD_SIZE: f64 = 512.0;
    const DEGREES_TO_RADIANS: f64 = PI / 180.0;
    let [_, north] = osm_tile_to_lng_lat(f64::from(tile.x), f64::from(tile.y), tile.z);
    let lat_cosine = (north * DEGREES_TO_RADIANS).cos();
    let units_per_degree_y = (WORLD_SIZE / 360.0) / lat_cosine;
    let units_per_metre = WORLD_SIZE / rustradar_scene::camera::MERCATOR_EARTH_CIRCUMFERENCE_M / lat_cosine;
    let lat_cosine2 = (DEGREES_TO_RADIANS * (north * DEGREES_TO_RADIANS).tan()) / lat_cosine;
    let units_per_degree2 = (WORLD_SIZE / rustradar_scene::camera::MERCATOR_EARTH_CIRCUMFERENCE_M) * lat_cosine2;
    let units_per_metre2 = (units_per_degree2 / units_per_degree_y) * units_per_metre;
    let units_per_tile = WORLD_SIZE / 2f64.powi(tile.z as i32);
    [x * (units_per_metre + units_per_metre2 * y) / units_per_tile, -(y * units_per_metre) / units_per_tile]
}

/// JavaScript's `String(v)` of a property's value.
fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => rustradar_core::num::js_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        // (an array's `String` joins its items, null as nothing)
        Value::Array(items) => items.iter().map(|v| if v.is_null() { String::new() } else { js_string(v) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// JavaScript's `Number(v)` of a property (`undefined` is NaN).
fn js_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(v) if v.is_null() => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let s = s.trim();
            match s {
                "" => 0.0,
                "Infinity" | "+Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ if s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E')) => s.parse().unwrap_or(f64::NAN),
                _ => f64::NAN,
            }
        }
        Some(_) => f64::NAN,
    }
}

/// A tile's pitched roofs as `tileRoofs` hands them to deck: each corner of each triangle (three a
/// triangle) with the mesh's attributes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TileRoofs {
    /// East, north and up, metres from the tile's north-west corner (`METER_OFFSETS`).
    pub positions: Vec<[f64; 3]>,
    pub normals: Vec<[f64; 3]>,
    /// `texCoords`: a gable's in bays and storeys, a roof face's in metres along it.
    pub tex_coords: Vec<[f64; 2]>,
    /// `colors` as bytes (the mesh has them over 255): the building's wall colour, or a roof
    /// face's own mapped colour.
    pub colors: Vec<[u8; 3]>,
    /// `rr_info`: the building's code (`255 − alpha` of its look), 0, a roof face's kind (0 for a
    /// gable, [`ROOF_FACE`], [`ROOF_OWN_COLOUR`]), 1 for a gable.
    pub info: Vec<[u8; 4]>,
    /// Each roof's first vertex and its building's anchor (`tess::Anchors`: the airport models
    /// leave out a roof with its building).
    pub anchors: tess::Anchors,
}

impl TileRoofs {
    pub fn len(&self) -> usize {
        self.info.len()
    }

    pub fn is_empty(&self) -> bool {
        self.info.is_empty()
    }

    /// Corner `k`'s façade, roof, kind and wall bit ([`RealisticVertex::style`]). A flat
    /// roof's concrete or picture (parapets, plant) is no pitched roof's: tiles.
    pub fn style(&self, k: usize) -> [u8; 4] {
        let [code, _, kind, wall] = self.info[k];
        let roof = code / tess::FACADES;
        [code % tess::FACADES, if roof == tess::CONCRETE || roof >= tess::FLAT1 { tess::TILES } else { roof }, kind, if wall == 1 { STYLE_WALL } else { 0 }]
    }

    /// As the building shader's vertices in `tile`'s frame: each corner where deck draws it
    /// ([`deck_meter_offset`]), its colour with its building's alpha, its code as façade and roof.
    pub fn vertices(&self, tile: TileIndex) -> Vec<RealisticVertex> {
        (0..self.len())
            .map(|k| {
                let [x, y, z] = self.positions[k];
                let [u, v] = deck_meter_offset(tile, x, y);
                let [r, g, b] = self.colors[k];
                RealisticVertex {
                    position: [u as f32, v as f32, z as f32],
                    normal: self.normals[k].map(|n| n as f32),
                    uv: self.tex_coords[k].map(|t| t as f32),
                    tint: [r, g, b, 255],
                    style: self.style(k),
                }
            })
            .collect()
    }
}

/// The pitched roofs of Streets GL's tile `tile` (`bytes`, as served; `tileRoofs`), each
/// building's properties first handed to `adjust` with its place in its layer (Overture's
/// heights, [`Given::apply`]). `cancelled` is asked between buildings.
pub fn tile_roofs(tile: TileIndex, bytes: &[u8], adjust: &dyn Fn(usize, &mut Properties), cancelled: &dyn Fn() -> bool) -> Result<TileRoofs, Cancelled> {
    let mut out = TileRoofs::default();
    let [_, lat] = tess::tile_middle(tile);
    // a tile's width in metres on the ground, at its middle
    let tile_metres = (EARTH_CIRCUMFERENCE * (lat * DEG).cos()) / 2f64.powi(tile.z as i32);
    for layer in mvt::layers_named(bytes, &[SGL_SOURCE_LAYER]) {
        for (index, feature) in layer.features().enumerate() {
            if cancelled() {
                return Err(Cancelled);
            }
            if feature.kind != GeomType::Polygon {
                continue;
            }
            let polygons = tess::binary_polygons(&feature, layer.extent);
            if polygons.is_empty() {
                continue;
            }
            let mut p = feature.json_properties();
            p.insert("layerName".into(), Value::from(SGL_SOURCE_LAYER));
            adjust(index, &mut p);
            let b = sgl_building(&p);
            if !pitched(b.roof_type) || b.roof_height <= 0.0 || p.get("buildingType").and_then(Value::as_str) == Some("roof") {
                continue;
            }
            // `String(properties.roofOrientation ?? "")`, `Number(properties.roofDirection) || undefined`
            let orientation = match p.get("roofOrientation") {
                None | Some(Value::Null) => String::new(),
                Some(v) => js_string(v),
            };
            let direction = Some(js_number(p.get("roofDirection"))).filter(|d| *d != 0.0 && !d.is_nan());
            // a roof colour mapped, its own (toned down as a wall's: `hexRgb`); else the shader's
            // for its kind
            let roof_colour = b.roof_colour.as_deref().map(|c| tess::building_style(0, 0.0, Some(c), BuildingLook::default()));
            for rings in &polygons {
                // its rings, in metres (the tile's y runs south)
                let own: Vec<Vec<[f64; 2]>> =
                    rings.iter().map(|ring| ring.iter().map(|&[u, v]| [f64::from(u) * tile_metres, -f64::from(v) * tile_metres]).collect()).collect();
                let parts = roof_parts(&RoofInput {
                    ring: &own[0],
                    holes: &own[1..],
                    base: b.height - b.roof_height,
                    height: b.roof_height,
                    shape: b.roof_type,
                    orientation: Some(&orientation),
                    direction,
                });
                if parts.walls.is_empty() {
                    continue;
                }
                let style = tess::building_style(tess::style_seed(tile, rings), tess::realistic_height(&p, &b), b.colour.as_deref(), tess::sgl_look(&b));
                let code = 255 - style[3];
                out.anchors.push(out.info.len() as u32, &rings[0]);
                for (k, &wall) in parts.walls.iter().enumerate() {
                    out.positions.push([parts.positions[k * 3], parts.positions[k * 3 + 1], parts.positions[k * 3 + 2]]);
                    out.normals.push([parts.normals[k * 3], parts.normals[k * 3 + 1], parts.normals[k * 3 + 2]]);
                    let [u, v] = [parts.uvs[k * 2], parts.uvs[k * 2 + 1]];
                    out.tex_coords.push(if wall { [u / BAY_M, v / STOREY_M] } else { [u, v] });
                    let colour = match roof_colour {
                        Some(c) if !wall => c,
                        _ => style,
                    };
                    out.colors.push([colour[0], colour[1], colour[2]]);
                    let kind = match (wall, roof_colour) {
                        (true, _) => 0,
                        (false, Some(_)) => ROOF_OWN_COLOUR,
                        (false, None) => ROOF_FACE,
                    };
                    out.info.push([code, 0, kind, u8::from(wall)]);
                }
            }
        }
    }
    Ok(out)
}

/// A realistic tile's decode step (the buildings layer's, on the worker pool): Streets GL's tiles
/// with the heights `overture` has by now (when it is given; none without) and their pitched roofs,
/// then `tess::tessellate_realistic_with`; OpenFreeMap's as R4 decodes them. `None` for a tile with
/// no buildings.
pub fn decode(tile: TileIndex, bytes: &[u8], cancel: &Cancel, overture: Option<&Overture>) -> Result<Option<RealisticTile>, String> {
    let cancelled = || cancel.is_cancelled();
    let sgl = tile.z >= rustradar_scene::streets_gl::SGL_ZOOM;
    let mut missing = 0;
    let given = match overture {
        Some(overture) if sgl => overture_heights(tile, bytes, |spans| {
            let (heights, to_come) = overture.heights_at(tile, spans);
            missing = to_come;
            heights
        }),
        _ => Given::default(),
    };
    let adjust = |index: usize, p: &mut Properties| given.apply(index, p);
    let mut decoded = match tess::tessellate_realistic_with(tile, bytes, CITY_CLOSE_ZOOM, &cancelled, &adjust) {
        Ok(decoded) => decoded,
        Err(tess::Cancelled) => return Err("cancelled".into()),
    };
    // (only Streets GL's tiles say how their roofs are shaped; far tiles have none)
    if decoded.sgl && decoded.extruded {
        let roofs = tile_roofs(tile, bytes, &adjust, &cancelled).map_err(|Cancelled| "cancelled".to_owned())?;
        decoded.roofs = roofs.vertices(tile);
        decoded.roof_anchors = roofs.anchors;
    }
    // a corner no ring has for each tile of heights to come: a tile's shadows are kept by how many
    // corners it has, and must be cast anew once it has all its heights
    decoded.footprints.positions.extend([0.5; 2].repeat(missing));
    decoded.inside_first();
    Ok((!decoded.is_empty()).then_some(decoded))
}

/// A tile as the layer decodes it from the committed fixtures (with the fixture archive's Overture
/// heights): the CPU twin of what the map's tests draw.
#[cfg(test)]
pub(crate) fn decode_from_fixtures(tile: TileIndex, bytes: &[u8], cancel: &Cancel) -> Result<Option<RealisticTile>, String> {
    static FIXTURES: std::sync::OnceLock<Overture> = std::sync::OnceLock::new();
    let overture = FIXTURES.get_or_init(|| Overture::new(&TileRuntime::new(Arc::new(crate::io::DirTiles::fixtures()), Arc::new(crate::jobs::Pool::new(1)))));
    decode(tile, bytes, cancel, Some(overture))
}

/// Which pixels of `view` the pitched roofs of `tiles` cover (each triangle projected and filled,
/// a pixel round it too, for its antialiased edge), whatever stands in front: for the map's tests
/// that read the ground between the buildings (a grey roof face can pass for shaded ground).
#[cfg(test)]
pub(crate) fn roof_cover(view: &crate::frame::ViewFrame, tiles: &[(TileIndex, RealisticTile)]) -> impl Fn(u32, u32) -> bool + use<> {
    let (w, h) = (view.globals.viewport[0] as usize, view.globals.viewport[1] as usize);
    let mut cover = vec![false; w * h];
    for (tile, decoded) in tiles {
        let screen = |p: [f32; 3]| {
            let [lon, lat] = osm_tile_to_lng_lat(f64::from(tile.x) + f64::from(p[0]), f64::from(tile.y) + f64::from(p[1]), tile.z);
            let [x, y, _] = view.viewport.project([lon, lat, f64::from(p[2])]);
            [x, y]
        };
        for t in decoded.roofs.chunks_exact(3) {
            let [a, b, c] = [screen(t[0].position), screen(t[1].position), screen(t[2].position)];
            let cross = |o: [f64; 2], p: [f64; 2], q: [f64; 2]| (p[0] - o[0]) * (q[1] - o[1]) - (p[1] - o[1]) * (q[0] - o[0]);
            let area = cross(a, b, c);
            if area == 0.0 || !area.is_finite() {
                continue;
            }
            let lo = |i: usize| (a[i].min(b[i]).min(c[i]).floor() - 1.0).max(0.0) as usize;
            let hi = |i: usize, n: usize| ((a[i].max(b[i]).max(c[i]).ceil() + 1.0).max(0.0) as usize).min(n);
            for y in lo(1)..hi(1, h) {
                for x in lo(0)..hi(0, w) {
                    // within a pixel of the triangle: its middle or a corner of the pixel round it in it
                    let inside = |p: [f64; 2]| {
                        let (u, v, s) = (cross(b, c, p) / area, cross(c, a, p) / area, cross(a, b, p) / area);
                        u >= 0.0 && v >= 0.0 && s >= 0.0
                    };
                    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                    if [[0.0, 0.0], [-1.5, -1.5], [1.5, -1.5], [-1.5, 1.5], [1.5, 1.5]].iter().any(|d| inside([px + d[0], py + d[1]])) {
                        cover[y * w + x] = true;
                    }
                }
            }
        }
    }
    move |x: u32, y: u32| cover.get(y as usize * w + x as usize).copied().unwrap_or(false)
}

// --- on the GPU ----------------------------------------------------------------------------------------

/// A tile's roofs on the GPU (`None`: it has none).
pub fn upload(device: &wgpu::Device, roofs: &[RealisticVertex]) -> Option<fill::Mesh<RealisticVertex>> {
    if roofs.is_empty() {
        return None;
    }
    let indices: Vec<u32> = (0..roofs.len() as u32).collect();
    Some(fill::Mesh::new(device, "realistic roofs", roofs, &indices))
}

/// Row 9.4 of doc 04 §1, `…-roofs`: the pipeline that draws a tile's roofs with the buildings'
/// shader, after its buildings.
pub struct Roofs {
    pipeline: wgpu::RenderPipeline,
    /// ...a tile's of which nothing is left out.
    whole: wgpu::RenderPipeline,
}

impl Roofs {
    pub fn new(init: &Init<'_>, shader: &BuildingShader) -> Self {
        let pipeline = |fragment_entry| shader.pipeline(init, "realistic roofs", "vs_roof", fragment_entry, DrawState::NO_CULL);
        Roofs { pipeline: pipeline("fs_roof"), whole: pipeline("fs_whole") }
    }

    /// Draws `mesh` in the tile frame `slot`, with `shader`'s light and textures (prepared this
    /// frame by the buildings), standing on the ground `standing` says is under its vertices (Z3; its
    /// own from the `first` on), each with its building's anchor in `anchors`; `whole`: nothing of it
    /// is left out.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        cx: &DrawCx<'_>,
        shader: &BuildingShader,
        (slot, whole): (FrameSlot, bool),
        mesh: &fill::Mesh<RealisticVertex>,
        (standing, first): (&crate::layers::terrain::ground::Standing, u32),
        anchors: &wgpu::Buffer,
    ) {
        shader.begin(pass, if whole { &self.whole } else { &self.pipeline });
        cx.bind_frame(pass, slot);
        standing.bind_from(pass, 1, first);
        pass.set_vertex_buffer(2, anchors.slice(..));
        mesh.draw(pass);
    }
}

// --- a fixture folder's archive ------------------------------------------------------------------------

/// The fixture folder of `root` (a folder of tiles, or the folder holding them): its archive of
/// Overture's buildings ([`OVERTURE_FIXTURE`], in `root` or beside it), as
/// `backend::overture::Archive::fixture` finds it.
pub fn fixture_archive(root: &Path) -> Option<std::path::PathBuf> {
    [root.join(OVERTURE_FIXTURE), root.join("..").join(OVERTURE_FIXTURE)].into_iter().find(|p| p.is_file())
}

/// PMTiles v3's tile id of `z`/`x`/`y` (the tiles of the zooms below, then the Hilbert curve's
/// place in the zoom; `zxyToTileId`).
fn tile_id(z: u32, x: u64, y: u64) -> u64 {
    let base = ((1u64 << (2 * z)) - 1) / 3;
    let (mut x, mut y) = (x, y);
    let mut d = 0;
    let mut s = (1u64 << z) / 2;
    while s > 0 {
        let rx = u64::from(x & s > 0);
        let ry = u64::from(y & s > 0);
        d += s * s * ((3 * rx) ^ ry);
        if ry == 0 {
            if rx == 1 {
                x = s - 1 - (x & (s - 1));
                y = s - 1 - (y & (s - 1));
            }
            std::mem::swap(&mut x, &mut y);
        }
        s /= 2;
    }
    base + d
}

/// One entry of a PMTiles directory: tiles `tile_id..tile_id + run_length` at `offset`, or (run
/// length 0) a leaf directory there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    tile_id: u64,
    offset: u64,
    length: u64,
    run_length: u64,
}

/// A PMTiles directory: varints of the count, the tile ids (as steps), the run lengths, the
/// lengths and the offsets (0: right after the entry before).
fn directory(bytes: &[u8]) -> Option<Vec<Entry>> {
    let mut at = 0;
    let mut varint = || -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *bytes.get(at)?;
            at += 1;
            v |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(v);
            }
        }
        None
    };
    let count = usize::try_from(varint()?).ok()?;
    if count > bytes.len() {
        return None;
    }
    let mut entries = vec![Entry { tile_id: 0, offset: 0, length: 0, run_length: 0 }; count];
    let mut last = 0u64;
    for e in &mut entries {
        last = last.checked_add(varint()?)?;
        e.tile_id = last;
    }
    for e in &mut entries {
        e.run_length = varint()?;
    }
    for e in &mut entries {
        e.length = varint()?;
    }
    for i in 0..count {
        let v = varint()?;
        entries[i].offset = if v == 0 && i > 0 { entries[i - 1].offset + entries[i - 1].length } else { v.checked_sub(1)? };
    }
    Some(entries)
}

/// `bytes` as stored with `compression` (PMTiles: 1 none, 2 gzip).
fn decompressed(bytes: &[u8], compression: u8) -> Result<Vec<u8>, String> {
    match compression {
        0 | 1 => Ok(bytes.to_vec()),
        2 => {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(bytes).read_to_end(&mut out).map_err(|e| e.to_string())?;
            Ok(out)
        }
        other => Err(format!("compression {other} is not read here")),
    }
}

/// Tile `tile` of the PMTiles v3 archive in the file at `path`, as `backend::overture::Archive::
/// tile_now` reads it (pmtiles' `get_tile_decompressed`): `Ok(None)` where the archive holds none
/// (or none at that zoom). For fixture folders (`io::DirTiles`); the app's network archive is the
/// backend's.
pub fn archive_tile(path: &Path, tile: TileIndex) -> FetchResult {
    let failed = |why: String| FetchError::Failed(format!("{}: {why}", path.display()));
    let file = std::fs::read(path).map_err(|e| failed(e.to_string()))?;
    let header = file.get(..127).ok_or_else(|| failed("no PMTiles header".into()))?;
    if &header[..7] != b"PMTiles" || header[7] != 3 {
        return Err(failed("not a PMTiles v3 archive".into()));
    }
    let u64_at = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().expect("8 bytes"));
    let (root, leaves, data) = ((u64_at(8), u64_at(16)), u64_at(40), u64_at(56));
    let (internal, compression, min_zoom, max_zoom) = (header[97], header[98], header[100], header[101]);
    if tile.z > 31 || !(u32::from(min_zoom)..=u32::from(max_zoom)).contains(&tile.z) {
        return Ok(None);
    }
    let slice = |offset: u64, length: u64| -> Result<&[u8], FetchError> {
        let start = usize::try_from(offset).map_err(|e| failed(e.to_string()))?;
        let end = start.checked_add(usize::try_from(length).map_err(|e| failed(e.to_string()))?).ok_or_else(|| failed("a range past the end".into()))?;
        file.get(start..end).ok_or_else(|| failed("a range past the end".into()))
    };
    let id = tile_id(tile.z, u64::from(tile.x), u64::from(tile.y));
    let (mut offset, mut length) = root;
    // (the root, then at most three levels of leaves, as pmtiles reads them)
    for depth in 0..4 {
        let entries = directory(&decompressed(slice(offset, length)?, internal).map_err(failed)?).ok_or_else(|| failed("a broken directory".into()))?;
        let found = match entries.binary_search_by_key(&id, |e| e.tile_id) {
            Ok(i) => Some(entries[i]),
            Err(0) => None,
            Err(i) => Some(entries[i - 1]),
        };
        let Some(entry) = found else { return Ok(None) };
        if entry.run_length == 0 {
            if depth == 3 {
                break;
            }
            (offset, length) = (leaves + entry.offset, entry.length);
            continue;
        }
        if id >= entry.tile_id + entry.run_length {
            return Ok(None);
        }
        return decompressed(slice(data + entry.offset, entry.length)?, compression).map(Some).map_err(failed);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, Sender};
    use std::time::{Duration, Instant};

    use rustradar_core::geo::Basemap;
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::ViewState;
    use rustradar_scene::lod::distance_tile_indices;
    use rustradar_scene::streets_gl::SGL_ZOOM;

    use super::*;
    use crate::frame::ViewFrame;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::io::{self, DirTiles, FetchRequest, FnFetcher};
    use crate::layers::buildings::tests::Watch;
    use crate::layers::buildings_realistic::BuildingsRealistic;
    use crate::layers::{buildings, earth, ground, sky};
    use crate::renderer::{MapRenderer, SceneInput};

    /// The committed archive: 4 zoom-14 tiles round the close-ups (plan, "Fixtures for stages
    /// 8-10").
    fn archive() -> PathBuf {
        fixture_archive(&io::fixture_tiles_dir()).expect("the committed archive")
    }

    /// The archive's tiles.
    const HELD: [(u32, u32); 4] = [(9013, 4817), (9013, 4818), (9014, 4817), (9014, 4818)];

    fn sgl_fixture(tile: TileIndex) -> Vec<u8> {
        DirTiles::fixtures().read(io::STREETS_GL, tile).expect("read").expect("a fixture tile")
    }

    fn shots_dir() -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    /// The fixture tiles, every request counted by source.
    struct Counted {
        tiles: DirTiles,
        overture: AtomicUsize,
    }

    impl TileFetcher for Counted {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            if &*request.source == OVERTURE {
                self.overture.fetch_add(1, Ordering::SeqCst);
            }
            self.tiles.fetch(request)
        }
    }

    /// The fixture tiles, but the buildings' heights only once told to answer; every request noted.
    struct HeightsLater {
        tiles: DirTiles,
        asked: Mutex<Vec<TileIndex>>,
        heights: Mutex<Vec<(FetchRequest, Sender<FetchResult>)>>,
    }

    impl HeightsLater {
        fn new() -> Arc<Self> {
            Arc::new(HeightsLater { tiles: DirTiles::fixtures(), asked: Mutex::default(), heights: Mutex::default() })
        }

        /// Answers every request for heights so far: the fixtures' tile, or a failure.
        fn answer(&self, fail: bool) {
            for (request, answer) in self.heights.lock().unwrap().drain(..) {
                let _ = answer.send(if fail { Err(FetchError::Failed("timed out".into())) } else { self.tiles.read(&request.source, request.tile) });
            }
        }

        fn asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    impl TileFetcher for HeightsLater {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            self.asked.lock().unwrap().push(request.tile);
            if ![OVERTURE, ESTIMATES].contains(&&*request.source) {
                return self.tiles.fetch(request);
            }
            let (answer, later) = std::sync::mpsc::channel();
            self.heights.lock().unwrap().push((request, answer));
            later
        }
    }

    #[test]
    fn pmtiles_ids_run_along_the_hilbert_curve() {
        // (the specification's examples)
        assert_eq!(tile_id(0, 0, 0), 0);
        assert_eq!([tile_id(1, 0, 0), tile_id(1, 0, 1), tile_id(1, 1, 1), tile_id(1, 1, 0)], [1, 2, 3, 4]);
        assert_eq!(tile_id(2, 0, 0), 5);
        assert_eq!(tile_id(3, 0, 0), 21);
        assert_eq!(tile_id(20, 0, 0), 366_503_875_925);
        // every tile of a zoom once, in 4^z places after the zooms below
        let mut ids: Vec<u64> = (0..8).flat_map(|x| (0..8).map(move |y| tile_id(3, x, y))).collect();
        ids.sort_unstable();
        assert_eq!(ids, (21..21 + 64).collect::<Vec<_>>());
    }

    /// The fixture folder's archive answers its four tiles (MVT with Overture's two layers), none
    /// for the tiles it lacks or another zoom; the folder of tiles and the folder beside it both
    /// find it, and `io::DirTiles` hands it out as the source [`OVERTURE`].
    #[test]
    fn a_fixture_archive_s_tiles() {
        let path = archive();
        for (x, y) in HELD {
            let mvt = archive_tile(&path, TileIndex::new(x, y, 14)).expect("read").expect("held");
            let names: Vec<&str> = mvt::layers(&mvt).map(|l| l.name).collect();
            assert_eq!(names, ["building", "building_part"], "{x}/{y}");
            assert_eq!(DirTiles::fixtures().read(OVERTURE, TileIndex::new(x, y, 14)), Ok(Some(mvt)));
        }
        assert_eq!(archive_tile(&path, TileIndex::new(9015, 4817, 14)), Ok(None));
        assert_eq!(archive_tile(&path, TileIndex::new(4506, 2408, 13)), Ok(None));
        assert!(archive_tile(Path::new("/nonexistent/buildings.pmtiles"), TileIndex::new(9013, 4817, 14)).is_err());
        assert_eq!(fixture_archive(&io::fixture_tiles_dir().join("..")), Some(path));
        assert!(fixture_archive(Path::new("/nonexistent")).is_none());
    }

    /// An Overture tile's buildings: thousands with a height or floors, each outline within the
    /// tile (with MVT's buffer) in longitude and latitude, the tallest Stockholm's towers.
    #[test]
    fn an_overture_tile_s_tall_buildings() {
        let (x, y) = (9014, 4818);
        let mvt = archive_tile(&archive(), TileIndex::new(x, y, 14)).expect("read").expect("held");
        let buildings = tall_buildings_of(&mvt, x, y);
        let [west, north] = osm_tile_to_lng_lat(f64::from(x), f64::from(y), 14);
        let [east, south] = osm_tile_to_lng_lat(f64::from(x + 1), f64::from(y + 1), 14);
        let (dx, dy) = ((east - west) / 4.0, (north - south) / 4.0);
        let tallest = buildings.iter().map(|b| b.height).fold(0.0, f64::max);
        let with_height = buildings.iter().filter(|b| b.height > 0.0).count();
        eprintln!("{} buildings with a height or floors ({with_height} with a height), the tallest {tallest} m", buildings.len());
        assert!(buildings.len() > 500, "{}", buildings.len());
        assert!((40.0..200.0).contains(&tallest), "{tallest}");
        for b in &buildings {
            assert!(b.height > 0.0 || b.floors > 0.0);
            assert!(b.ring.len() >= 4 && b.ring.first() == b.ring.last());
            let [w, s, e, n] = b.bbox;
            assert!(w >= west - dx && e <= east + dx && s >= south - dy && n <= north + dy, "{:?}", b.bbox);
        }
    }

    #[test]
    fn rings_classify_as_loaders_gl_s() {
        let square = |x: f64, s: f64| vec![(x, 0.0), (x, s), (x + s, s), (x + s, 0.0), (x, 0.0)];
        let mut hole = square(1.0, 1.0);
        hole.reverse();
        let flat = vec![(0.0, 0.0), (5.0, 0.0), (0.0, 0.0)];
        let polygons = classify_rings(vec![square(0.0, 4.0), flat.clone(), hole.clone(), square(10.0, 2.0)]);
        assert_eq!(polygons, vec![vec![square(0.0, 4.0), hole], vec![square(10.0, 2.0)]]);
        // a lone ring is a polygon whatever its area
        assert_eq!(classify_rings(vec![flat.clone()]), vec![vec![flat]]);
    }

    /// deck's metre offsets from a tile's corner: east 0.11 % past the tile's own metres (math.gl's
    /// 40 030 km against Web Mercator's radius, at the corner's latitude, not the middle's), north
    /// the same, the east one growing southwards with the latitude's cosine.
    #[test]
    fn meter_offsets_land_where_deck_puts_them() {
        let tile = TileIndex::new(36057, 19273, 16);
        let [_, lat] = tess::tile_middle(tile);
        let tile_metres = (EARTH_CIRCUMFERENCE * (lat * DEG).cos()) / 2f64.powi(16);
        let [u, v] = deck_meter_offset(tile, tile_metres, -tile_metres);
        // the far corner, in the tile's own metres, as deck draws it
        assert!((u - 1.00116).abs() < 1e-4 && (v - 1.00110).abs() < 1e-4, "{u} {v}");
        assert_eq!(deck_meter_offset(tile, 0.0, 0.0), [0.0, -0.0]);
        // north-west of the corner by a metre, and the east scale changing south
        let [a, _] = deck_meter_offset(tile, 1.0, 0.0);
        let [b, _] = deck_meter_offset(tile, 1.0, -300.0);
        assert!(b < a && (a - b) / a < 1e-4, "{a} {b}");
    }

    /// A building of Streets GL's fixture tile at V5 without a height or levels takes Overture's
    /// where the archive has one: about every such building whose middle lies in a building of the
    /// archive; the others keep theirs (as `f32`s); with no archive, nothing changes.
    #[test]
    fn streets_gl_s_unheighted_buildings_take_overture_s() {
        let tile = TileIndex::new(36057, 19273, 16);
        let bytes = sgl_fixture(tile);
        let runtime = TileRuntime::new(Arc::new(DirTiles::fixtures()), Arc::new(crate::jobs::Pool::new(1)));
        let overture = Overture::new(&runtime);
        let given = overture_heights(tile, &bytes, |spans| overture.heights_at(tile, spans).0);
        let layer = mvt::layers_named(&bytes, &[SGL_SOURCE_LAYER]).into_iter().next().expect("the buildings");
        let unheighted =
            layer.features().filter(|f| f.kind == GeomType::Polygon && f.num_or_zero("height").is_none() && f.num_or_zero("levels").is_none()).count();
        eprintln!("{} of {} buildings without a height or levels took Overture's", given.len(), unheighted);
        assert!(given.found && given.len() * 2 > unheighted && given.len() <= unheighted, "{} of {unheighted}", given.len());
        // (Overture's tile and the estimates' beside it)
        assert_eq!(overture.len(), 2);
        // given: a height (else levels) where there was none; the others the same, but as f32
        let (mut taller, mut kept) = (0, 0);
        for (index, feature) in layer.features().enumerate() {
            let mut p = feature.json_properties();
            let before = (p.get("height").and_then(Value::as_f64), p.get("levels").and_then(Value::as_f64));
            given.apply(index, &mut p);
            let after = (p["height"].as_f64().expect("a number"), p["levels"].as_f64().expect("a number"));
            match given.heights.get(&index) {
                Some(h) if h.height > 0.0 => {
                    assert_eq!(after.0, f64::from(h.height as f32));
                    taller += 1;
                }
                Some(h) => assert_eq!(after.1, f64::from(h.floors as f32)),
                None => {
                    assert_eq!(after.0, f64::from(before.0.unwrap_or(0.0) as f32));
                    assert_eq!(after.1, f64::from(before.1.unwrap_or(0.0) as f32));
                    kept += 1;
                }
            }
        }
        assert!(taller > 0 && kept > 0);
        // the tile's decode takes them: a building's walls stand to Overture's height
        let plain = decode(tile, &bytes, &Cancel::new(), None).expect("decoded").expect("buildings");
        let heighted = decode(tile, &bytes, &Cancel::new(), Some(&overture)).expect("decoded").expect("buildings");
        let top = |t: &RealisticTile| t.vertices.iter().map(|v| v.position[2]).fold(0.0f32, f32::max);
        eprintln!("the tallest wall {} m, with Overture's heights {} m", top(&plain), top(&heighted));
        assert_ne!(plain.footprints.heights, heighted.footprints.heights);
        // an archive that has nothing asks once and changes nothing
        let empty = TileRuntime::offline(1);
        let none = Overture::new(&empty);
        let nothing = overture_heights(tile, &bytes, |spans| none.heights_at(tile, spans).0);
        assert!(!nothing.found && nothing.is_empty());
        let mut p = layer.feature(0).expect("a building").json_properties();
        let before = p.clone();
        nothing.apply(0, &mut p);
        assert_eq!(p, before);
    }

    /// A building in the middle of the zoom-14 tile `x`/`y`, and a tile of the map it is in.
    fn building_in(x: u32, y: u32) -> (TileIndex, [Span; 1]) {
        let at = osm_tile_to_lng_lat(f64::from(x) + 0.5, f64::from(y) + 0.5, overture::ZOOM);
        (TileIndex::new(4 * x + 2, 4 * y + 2, SGL_ZOOM), [Span { start: 0, end: 0, at, middle: at, reach: 0.0 }])
    }

    /// The store keeps each tile once for every tile that asks (one fetch), at most
    /// `TILES_CACHED` for each of the two sources, the first asked for going first; a new fetcher
    /// drops them.
    #[test]
    fn overture_s_tiles_are_kept_and_asked_once() {
        let counted = Arc::new(Counted { tiles: DirTiles::fixtures(), overture: AtomicUsize::new(0) });
        let runtime = TileRuntime::new(counted.clone(), Arc::new(crate::jobs::Pool::new(1)));
        let overture = Overture::new(&runtime);
        let ask = |x: u32, y: u32| {
            let (tile, spans) = building_in(x, y);
            overture.heights_at(tile, &spans)
        };
        std::thread::scope(|s| (0..4).for_each(|_| _ = s.spawn(|| assert_eq!(ask(9014, 4818).1, 0))));
        assert_eq!(counted.overture.load(Ordering::SeqCst), 1);
        for i in 0..overture::TILES_CACHED as u32 + 2 {
            ask(i, 0);
        }
        assert_eq!(overture.len(), 2 * overture::TILES_CACHED);
        // the first went first
        ask(9014, 4818);
        assert_eq!(counted.overture.load(Ordering::SeqCst), 2 + overture::TILES_CACHED + 2);
        runtime.set_fetcher(counted.clone());
        assert!(overture.is_empty());
    }

    /// A tile whose fetch failed has no buildings, but is not kept: the next to need it asks
    /// again (a network drop must not flatten its city until it falls out of the store).
    #[test]
    fn a_failed_overture_tile_is_asked_again() {
        let failing = Arc::new(AtomicBool::new(true));
        let asked = Arc::new(AtomicUsize::new(0));
        let tiles = Arc::new(DirTiles::fixtures());
        let fetcher = {
            let (failing, asked) = (failing.clone(), asked.clone());
            FnFetcher(move |source: &str, tile| {
                asked.fetch_add(1, Ordering::SeqCst);
                if failing.load(Ordering::SeqCst) { Err(FetchError::Failed("429".into())) } else { tiles.read(source, tile) }
            })
        };
        let runtime = TileRuntime::new(Arc::new(fetcher), Arc::new(crate::jobs::Pool::new(1)));
        let overture = Overture::new(&runtime);
        let tile = TileIndex::new(36057, 19273, 16);
        let bytes = sgl_fixture(tile);
        let given = || overture_heights(tile, &bytes, |spans| overture.heights_at(tile, spans).0);
        assert!(given().is_empty() && overture.is_empty() && !overture.awaited_by(|_| true));
        failing.store(false, Ordering::SeqCst);
        assert!(!given().is_empty());
        // (Overture's tile and the estimates', twice)
        assert_eq!(asked.load(Ordering::SeqCst), 4);
    }

    /// A job that panics while it fetches a tile leaves nothing loading for the others to wait on.
    #[test]
    fn a_panic_while_fetching_leaves_no_tile_loading() {
        let fetcher = FnFetcher(|_: &str, _| -> FetchResult { panic!("the fetcher broke") });
        let runtime = TileRuntime::new(Arc::new(fetcher), Arc::new(crate::jobs::Pool::new(1)));
        let overture = Overture::new(&runtime);
        let panicked = {
            let (overture, (tile, spans)) = (overture.clone(), building_in(1, 1));
            std::thread::spawn(move || overture.heights_at(tile, &spans))
        };
        assert!(panicked.join().is_err());
        assert!(overture.is_empty() && !overture.awaited_by(|_| true));
    }

    /// A tile decoded before its heights are in does not wait for them: it is as its own data has
    /// it. Once they have come it is to be loaded again, once, and is then the very tile it is with
    /// the heights there from the start. Where they fail nothing is loaded again (the next decode
    /// asks anew), and a tile the map has let go waits no more, its heights' requests dropped.
    #[test]
    fn heights_that_come_late_give_the_same_tile() {
        let tile = TileIndex::new(36057, 19273, 16);
        let bytes = sgl_fixture(tile);
        let bare = decode(tile, &bytes, &Cancel::new(), None).expect("decoded").expect("buildings");
        let from_the_start = decode_from_fixtures(tile, &bytes, &Cancel::new()).expect("decoded").expect("buildings");
        assert_ne!(bare.vertices, from_the_start.vertices);
        let later = HeightsLater::new();
        let overture = Overture::new(&TileRuntime::new(later.clone(), Arc::new(crate::jobs::Pool::new(1))));
        let decoded = || decode(tile, &bytes, &Cancel::new(), Some(&overture)).expect("decoded").expect("buildings");
        let settled = || overture.arrived(|_| true).is_empty() && !overture.awaited_by(|_| true);

        let early = decoded();
        assert_eq!((&early.vertices, &early.indices, &early.roofs), (&bare.vertices, &bare.indices, &bare.roofs));
        // (its shadows, kept by its footprints' corners, are not taken for the tile's with its heights)
        assert_ne!(early.footprints.positions.len(), from_the_start.footprints.positions.len());
        assert!(overture.arrived(|_| true).is_empty() && overture.awaited_by(|t| t == tile));
        later.answer(true);
        assert!(settled() && overture.is_empty());

        assert_eq!(decoded(), early);
        later.answer(false);
        assert_eq!(overture.arrived(|_| true), [tile]);
        assert!(settled());
        assert_eq!(decoded(), from_the_start);
        assert!(settled());
        assert_eq!(later.asked(), 4);

        let (elsewhere, spans) = building_in(1, 1);
        assert_eq!(overture.heights_at(elsewhere, &spans), (vec![None], 2));
        assert!(overture.arrived(|t| t != elsewhere).is_empty() && settled());
        assert!(later.heights.lock().unwrap().iter().all(|(request, _)| request.cancel.is_cancelled()));
    }

    /// The pitched roofs of Streets GL's fixture tiles in Gamla stan: triangles of roof faces
    /// (normals up the slope, the kinds `tileRoofs` gives them) and gables (walls, normals level);
    /// each roof's lowest corners at its building's eaves, where the walls stop; every building
    /// with a pitched roof roofed; on the GPU every corner as today's shader reads it.
    #[test]
    fn streets_gl_s_pitched_roofs() {
        let (mut faces, mut gables, mut own, mut buildings, mut roofed) = (0, 0, 0, 0, 0);
        // (Gamla stan's: the old town's roofs)
        for tile in [TileIndex::new(36057, 19275, 16), TileIndex::new(36057, 19274, 16), TileIndex::new(36056, 19275, 16), TileIndex::new(36058, 19275, 16)] {
            let bytes = sgl_fixture(tile);
            let roofs = tile_roofs(tile, &bytes, &|_, _| {}, &|| false).expect("not cancelled");
            assert_eq!(roofs.len() % 3, 0);
            for k in 0..roofs.len() {
                let n = roofs.normals[k];
                if roofs.info[k][3] == 1 {
                    gables += 1;
                    assert_eq!(roofs.info[k][2], 0);
                    assert!(n[2].abs() < 1e-9 && (n[0].hypot(n[1]) - 1.0).abs() < 1e-9, "{n:?}");
                } else {
                    faces += 1;
                    assert!(n[2] > 0.0 && n[2] < 1.0, "{n:?}");
                    assert!([ROOF_FACE, ROOF_OWN_COLOUR].contains(&roofs.info[k][2]));
                    own += usize::from(roofs.info[k][2] == ROOF_OWN_COLOUR);
                }
            }
            // on the GPU: where deck draws them, within the tile give or take the buildings over its
            // edge, each in its colour and as today's shader reads it
            let decoded = decode(tile, &bytes, &Cancel::new(), None).expect("decoded").expect("buildings");
            assert_eq!(decoded.roofs, roofs.vertices(tile));
            for (k, (v, colour)) in decoded.roofs.iter().zip(&roofs.colors).enumerate() {
                assert_eq!((v.style, &v.tint[..3]), (roofs.style(k), &colour[..]));
                assert!((-0.3..1.3).contains(&v.position[0]) && (-0.3..1.3).contains(&v.position[1]), "{:?}", v.position);
            }
            let layer = mvt::layers_named(&bytes, &[SGL_SOURCE_LAYER]).into_iter().next().expect("the buildings");
            for feature in layer.features().filter(|f| f.kind == GeomType::Polygon) {
                let mut p = feature.json_properties();
                p.insert("layerName".into(), Value::from(SGL_SOURCE_LAYER));
                let b = sgl_building(&p);
                if pitched(b.roof_type) && b.roof_height > 0.0 && p.get("buildingType").and_then(Value::as_str) != Some("roof") {
                    buildings += 1;
                    // its walls stop at the eaves
                    assert_eq!(tess::realistic_height(&p, &b), b.height - b.roof_height);
                    // (a footprint under a square metre, or too thin, has none)
                    let eaves = b.height - b.roof_height;
                    roofed += usize::from(roofs.positions.iter().any(|p| (p[2] - eaves).abs() < 1e-9));
                }
            }
        }
        eprintln!("{buildings} buildings with pitched roofs ({roofed} roofed from their eaves): {} roof triangles ({own} corners in their own colour), {} gable triangles", faces / 3, gables / 3);
        assert!(buildings >= 20 && faces > 0 && gables > 0, "{buildings} {faces} {gables}");
        assert!(roofed * 10 >= buildings * 9, "{roofed} of {buildings}");
    }

    /// Today's `tileRoofs` and `withOvertureHeights` (but in the port's own muted colours), run
    /// under bun on Streets GL's fixture tiles in Gamla stan and at V5 (`building-layer.ts`'s
    /// `tileRoofs` as written, through the app's own `roofs.ts`, `streets-gl.ts`, `realistic.ts`
    /// and `overture.ts`, loaders.gl's binary tiles, and `fetch` answering from the committed
    /// archive): each tile's roof corners (positions to the millimetre, normals to 1e-5, texture
    /// coordinates to 1e-3, colours, `rr_info`) as an FNV-1a digest of their numbers as `i32`s, the
    /// first corner spelled out, before and after Overture's heights; and every building's `height`
    /// and `levels` after them (its place among the tile's polygons, millimetres).
    #[test]
    fn roofs_and_overture_heights_are_today_s() {
        type Today = (TileIndex, usize, u32, u32, u32, usize, [i64; 15]);
        let today: [Today; 5] = [
            (TileIndex::new(36057, 19275, 16), 2859, 0x6168b75b, 0x6168b75b, 0xbabed857, 186, [335960, -144453, 20000, -33851, -26510, 90285, 320869, 160114, 207, 203, 195, 2, 0, 1, 0]),
            (TileIndex::new(36057, 19274, 16), 2541, 0x25ced307, 0x23d49243, 0x76efaa6a, 152, [158434, -203959, 6518, -5384, 19214, 97989, -97523, 234837, 216, 212, 201, 11, 0, 1, 0]),
            (TileIndex::new(36056, 19275, 16), 471, 0xfbaec420, 0xfbaec420, 0x1da85ba1, 18, [197943, -71072, 28000, 15706, 2009, 98739, -95608, -184332, 212, 203, 168, 10, 0, 1, 0]),
            (TileIndex::new(36058, 19275, 16), 3576, 0xf0a122f1, 0xf0a122f1, 0x630c2df7, 129, [59258, -214049, 16101, -11837, -26156, 95790, 142241, -163365, 224, 214, 197, 10, 0, 1, 0]),
            (TileIndex::new(36057, 19273, 16), 339, 0x0cc4_44ef, 0x0cc4_44ef, 0xeba871df, 18, [55375, -66453, 20000, -15770, 29565, 94219, -17583, 82479, 190, 188, 184, 7, 0, 1, 0]),
        ];
        let fnv = |values: &[i64]| {
            let mut h: u32 = 0x811c_9dc5;
            for &v in values {
                for byte in (v as i32 as u32).to_le_bytes() {
                    h ^= u32::from(byte);
                    h = h.wrapping_mul(0x0100_0193);
                }
            }
            h
        };
        let round = |x: f64, by: f64| rustradar_core::num::js_round(x * by) as i64;
        let rows = |t: &TileRoofs| -> Vec<i64> {
            let mut v = Vec::new();
            for k in 0..t.len() {
                v.extend(t.positions[k].map(|n| round(n, 1000.0)));
                v.extend(t.normals[k].map(|n| round(n, 1e5)));
                v.extend(t.tex_coords[k].map(|n| round(n, 1000.0)));
                v.extend(t.colors[k].map(i64::from));
                v.extend(t.info[k].map(i64::from));
            }
            v
        };
        let runtime = TileRuntime::new(Arc::new(DirTiles::fixtures()), Arc::new(crate::jobs::Pool::new(1)));
        let overture = Overture::new(&runtime);
        for (tile, corners, plain_digest, overture_digest, heights_digest, features, first) in today {
            let bytes = sgl_fixture(tile);
            let plain = tile_roofs(tile, &bytes, &|_, _| {}, &|| false).expect("not cancelled");
            let got = rows(&plain);
            assert_eq!(plain.len(), corners, "{tile:?}");
            assert_eq!(got[..15], first, "{tile:?}");
            assert_eq!(fnv(&got), plain_digest, "{tile:?}");
            let given = overture_heights(tile, &bytes, |spans| overture.heights_at(tile, spans).0);
            let with = tile_roofs(tile, &bytes, &|i, p| given.apply(i, p), &|| false).expect("not cancelled");
            assert_eq!(fnv(&rows(&with)), overture_digest, "{tile:?}");
            // every building's height and levels as the layer reads them, by its place among the
            // tile's polygons
            let layer = mvt::layers_named(&bytes, &[SGL_SOURCE_LAYER]).into_iter().next().expect("the buildings");
            let (mut heights, mut polygon) = (Vec::new(), 0);
            for (index, feature) in layer.features().enumerate() {
                if feature.kind != GeomType::Polygon {
                    continue;
                }
                polygon += 1;
                if tess::binary_polygons(&feature, layer.extent).is_empty() {
                    continue;
                }
                let mut p = feature.json_properties();
                given.apply(index, &mut p);
                let read = |key: &str| p.get(key).and_then(Value::as_f64).unwrap_or(0.0);
                heights.extend([polygon - 1, round(read("height"), 1000.0), round(read("levels"), 1000.0)]);
            }
            assert_eq!(heights.len() / 3, features, "{tile:?}");
            assert_eq!(fnv(&heights), heights_digest, "{tile:?}: {:?}", &heights[..12]);
        }
        // (the one zoom-14 tile all five lie in, asked once of each source)
        assert_eq!(overture.len(), 2);
    }

    /// 2026-06-21 06:00 UTC: a summer morning in Stockholm, the sun low in the east (the faces
    /// towards it lit, the others in its shade).
    const MORNING: f64 = 1_782_021_600_000.0;
    /// Gamla stan close in, from the south: the old town's pitched roofs.
    const OLD_TOWN: ViewState = ViewState { latitude: 59.3245, longitude: 18.0710, zoom: 17.5, pitch: 55.0, bearing: 0.0, position: None };
    const SIZE: [f64; 2] = [1100.0, 720.0];

    fn realistic(view: ViewState, now: f64) -> SceneInput {
        let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = now;
        scene.feed_now_ms = now;
        scene.earth = earth::Input::SHOWN;
        scene.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = ground::Input::SHOWN;
        scene.buildings = buildings::Input::SHOWN;
        scene
    }

    /// The fixture tiles, Streets GL's only at `keep` (none elsewhere).
    struct OnlyOne {
        tiles: DirTiles,
        keep: TileIndex,
    }

    impl TileFetcher for OnlyOne {
        fn fetch(&self, request: FetchRequest) -> Receiver<FetchResult> {
            if &*request.source == io::STREETS_GL && request.tile != self.keep {
                return io::answered(Ok(None));
            }
            self.tiles.fetch(request)
        }
    }

    /// `tile`'s roofs as the layer makes them (with the fixtures' Overture heights): today's mesh,
    /// and its vertices in the tile's frame.
    fn fixture_roofs(tile: TileIndex) -> Option<(TileRoofs, Vec<RealisticVertex>)> {
        let bytes = DirTiles::fixtures().read(io::STREETS_GL, tile).ok()??;
        let decoded = decode_from_fixtures(tile, &bytes, &Cancel::new()).ok()??;
        let runtime = TileRuntime::new(Arc::new(DirTiles::fixtures()), Arc::new(crate::jobs::Pool::new(1)));
        let overture = Overture::new(&runtime);
        let given = overture_heights(tile, &bytes, |spans| overture.heights_at(tile, spans).0);
        let roofs = tile_roofs(tile, &bytes, &|i, p| given.apply(i, p), &|| false).ok()?;
        assert_eq!(decoded.roofs, roofs.vertices(tile));
        Some((roofs, decoded.roofs))
    }

    /// A point of a tile (its units, metres up) on the screen of `view`.
    fn screen(view: &ViewFrame, tile: TileIndex, p: [f32; 3]) -> glam::DVec2 {
        let [lon, lat] = osm_tile_to_lng_lat(f64::from(tile.x) + f64::from(p[0]), f64::from(tile.y) + f64::from(p[1]), tile.z);
        let [x, y, _] = view.viewport.project([lon, lat, f64::from(p[2])]);
        glam::DVec2::new(x, y)
    }

    fn luma(p: [u8; 4]) -> f64 {
        0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
    }

    /// The median of the 3 × 3 pixels round `at` (by luma).
    fn median_pixel(image: &Image, at: glam::DVec2) -> [u8; 4] {
        let mut patch: Vec<[u8; 4]> = (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (dx, dy))).map(|(dx, dy)| image.pixel((at.x as i32 + dx) as u32, (at.y as i32 + dy) as u32)).collect();
        patch.sort_by(|p, q| luma(*p).total_cmp(&luma(*q)));
        patch[4]
    }

    /// The roof shot: Gamla stan from the fixtures on a summer morning. Each large roof face
    /// turned to the camera is drawn where it stands, in its mapped
    /// roof colour, else its roofing's (a warm one warm, a grey one grey); the faces turned most to the
    /// low sun lighter than those turned least.
    #[test]
    fn old_town_roofs_stand_in_their_colours() {
        let Some(gpu) = gpu() else { return };
        let fixtures = Arc::new(DirTiles::fixtures());
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(fixtures.clone(), None);
        let image = render_with(&gpu, &mut renderer, &realistic(OLD_TOWN, MORNING), 1.0).expect("rendered");
        assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
        image.save_png(&shots_dir().join("r6-old-town-roofs.png")).expect("png");
        let view = ViewFrame::new(&OLD_TOWN, SIZE, 1.0, 0.0);
        let camera = glam::Vec3::from(view.globals.camera_render).as_dvec3();
        let to_sun = rustradar_core::sun::local_sun(rustradar_core::sun::sun_direction(MORNING), OLD_TOWN.latitude, OLD_TOWN.longitude);
        let sun = glam::DVec3::from_array(to_sun).normalize();
        // (faces in a warm colour of their own, and faces in a grey roofing's: how many of each,
        // and how many drawn in that hue)
        let (mut warm, mut warm_drawn, mut grey, mut grey_drawn) = (0, 0, 0, 0);
        let (mut lit_by, mut seen) = (Vec::new(), 0);
        for tile in distance_tile_indices(&view.viewport, &tess::city_lod(), None, 0.0) {
            if tile.z != SGL_ZOOM {
                continue;
            }
            let Some((roofs, vertices)) = fixture_roofs(tile) else { continue };
            for (k, t) in vertices.chunks_exact(3).enumerate() {
                if roofs.info[3 * k][3] == 1 {
                    continue;
                }
                // the face's middle on the screen, and how big and how turned to the camera it is
                let middle: [f32; 3] = std::array::from_fn(|i| (t[0].position[i] + t[1].position[i] + t[2].position[i]) / 3.0);
                let [a, b, c] = [screen(&view, tile, t[0].position), screen(&view, tile, t[1].position), screen(&view, tile, t[2].position)];
                let area = ((b - a).perp_dot(c - a) / 2.0).abs();
                let m = screen(&view, tile, middle);
                if area < 400.0 || m.x < 4.0 || m.y < 4.0 || m.x > SIZE[0] - 4.0 || m.y > SIZE[1] - 4.0 {
                    continue;
                }
                let n = glam::DVec3::from_array(t[0].normal.map(f64::from)).normalize();
                let [lon, lat] = osm_tile_to_lng_lat(f64::from(tile.x) + f64::from(middle[0]), f64::from(tile.y) + f64::from(middle[1]), tile.z);
                let at = view.common_offset([lon, lat], f64::from(middle[2])).as_dvec3();
                if n.dot((camera - at).normalize()) < 0.3 {
                    continue;
                }
                // (a face hidden behind a taller building is not this face's colour: the median of
                // a small patch at its middle)
                let p = median_pixel(&image, m);
                seen += 1;
                let [r, g, b] = [t[0].tint[0], t[0].tint[1], t[0].tint[2]].map(i32::from);
                // (a face with no colour of its own mapped: its roofing's, picked as `building.wgsl` does)
                let which = (f64::from(r) * 71.23 + f64::from(g) * 43.17 + f64::from(b) * 36.19) / 255.0 % 1.0;
                let [r, g, b] = match t[0].style[1] {
                    _ if roofs.info[3 * k][2] == ROOF_OWN_COLOUR => [r, g, b],
                    tess::TILES if which < 0.75 => [149, 115, 101],
                    tess::METAL if (0.4..0.7).contains(&which) => [127, 82, 69],
                    // copper is neither
                    tess::METAL if (0.7..0.82).contains(&which) => [104, 137, 126],
                    _ => [136, 136, 136],
                };
                let [pr, pg, pb] = [p[0], p[1], p[2]].map(i32::from);
                if r > b + 40 && r >= g {
                    warm += 1;
                    warm_drawn += usize::from(pr > pb + 10);
                } else if (r - b).abs() <= 8 && (r - g).abs() <= 8 {
                    grey += 1;
                    grey_drawn += usize::from((pr - pb).abs() <= 24 && (pr - pg).abs() <= 24);
                }
                lit_by.push((n.dot(sun), luma(p)));
            }
        }
        // the quarter of the faces turned most to the sun against the quarter turned least
        lit_by.sort_by(|a, b| a.0.total_cmp(&b.0));
        let quarter = lit_by.len() / 4;
        let median = |v: &[(f64, f64)]| {
            let mut l: Vec<f64> = v.iter().map(|f| f.1).collect();
            l.sort_by(f64::total_cmp);
            (v[v.len() / 2].0, l[l.len() / 2])
        };
        let ((least, dark), (most, lit)) = (median(&lit_by[..quarter]), median(&lit_by[lit_by.len() - quarter..]));
        eprintln!(
            "{seen} roof faces seen; {warm_drawn} of {warm} in a warm colour drawn warm, {grey_drawn} of {grey} in a grey drawn grey; turned to the sun by {most:.2}, luma {lit:.1}, by {least:.2}, luma {dark:.1}"
        );
        assert!(seen >= 30, "{seen}");
        assert!(warm >= 3 && warm_drawn * 10 >= warm * 8, "{warm_drawn} of {warm}");
        assert!(grey >= 5 && grey_drawn * 10 >= grey * 8, "{grey_drawn} of {grey}");
        assert!(most > least + 0.2 && lit > dark + 15.0, "{lit} against {dark}");
    }

    /// A roof is drawn whole from its tile, not cut at the tile's edge (the roofs' SimpleMeshLayer
    /// has no `ClipExtension`): with only one Streets GL tile served, a roof face of a building
    /// over that tile's edge shows past the edge in the same colour as inside it, where without
    /// the tile the ground is.
    #[test]
    fn a_roof_over_its_tile_s_edge_is_drawn_whole() {
        let Some(gpu) = gpu() else { return };
        let view = ViewFrame::new(&OLD_TOWN, SIZE, 1.0, 0.0);
        // a roof face of a tile in view with a corner well past the tile's edge (0.6 m and more)
        // and one inside: the point a fifth of the way from its middle to each, on the screen
        let mut picked = None;
        'tiles: for tile in distance_tile_indices(&view.viewport, &tess::city_lod(), None, 0.0) {
            if tile.z != SGL_ZOOM {
                continue;
            }
            let Some((roofs, vertices)) = fixture_roofs(tile) else { continue };
            for (k, t) in vertices.chunks_exact(3).enumerate() {
                if roofs.info[3 * k][3] == 1 {
                    continue;
                }
                let past = |p: [f32; 3]| p[0] < -0.002 || p[0] > 1.002 || p[1] < -0.002 || p[1] > 1.002;
                let inside = |p: [f32; 3]| (0.002..0.998).contains(&p[0]) && (0.002..0.998).contains(&p[1]);
                let (Some(out), Some(within)) = (t.iter().find(|v| past(v.position)), t.iter().find(|v| inside(v.position))) else { continue };
                let middle: [f32; 3] = std::array::from_fn(|i| (t[0].position[i] + t[1].position[i] + t[2].position[i]) / 3.0);
                let toward = |p: [f32; 3], k: f32| -> [f32; 3] { std::array::from_fn(|i| p[i] + (middle[i] - p[i]) * k) };
                let (o, w) = (toward(out.position, 0.2), toward(within.position, 0.2));
                if !past(o) || !inside(w) {
                    continue;
                }
                let (so, sw) = (screen(&view, tile, o), screen(&view, tile, w));
                let on = |s: glam::DVec2| s.x > 8.0 && s.y > 8.0 && s.x < SIZE[0] - 8.0 && s.y < SIZE[1] - 8.0;
                let [a, b, c] = [screen(&view, tile, t[0].position), screen(&view, tile, t[1].position), screen(&view, tile, t[2].position)];
                if on(so) && on(sw) && ((b - a).perp_dot(c - a) / 2.0).abs() > 300.0 {
                    picked = Some((tile, so, sw));
                    break 'tiles;
                }
            }
        }
        let (tile, past, within) = picked.expect("a roof over a tile's edge in view");
        let shot = |keep: TileIndex| {
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            renderer.set_tiles(Arc::new(OnlyOne { tiles: DirTiles::fixtures(), keep }), None);
            let image = render_with(&gpu, &mut renderer, &realistic(OLD_TOWN, MORNING), 1.0).expect("rendered");
            assert!(!renderer.pending(), "{:?}", renderer.pending_layers());
            image
        };
        let alone = shot(tile);
        alone.save_png(&shots_dir().join("r6-one-tile-roofs.png")).expect("png");
        // (no Streets GL tile at all: the zoom-16 tiles there are empty)
        let none = shot(TileIndex::new(0, 0, SGL_ZOOM));
        let (a, b, c) = (median_pixel(&alone, past), median_pixel(&alone, within), median_pixel(&none, past));
        eprintln!("tile {tile:?}: the roof past its edge {a:?}, inside it {b:?}; without the tile there {c:?}");
        let close = |p: [u8; 4], q: [u8; 4], d: u8| (0..3).all(|i| p[i].abs_diff(q[i]) <= d);
        assert!(close(a, b, 24), "{a:?} against {b:?}");
        assert!(!close(a, c, 12), "{a:?} against the ground's {c:?}");
    }

    /// Gamla stan's south end, a cluster of buildings with Overture's heights, in a small window
    /// with a watched buildings' layer.
    struct OldTown<'a> {
        gpu: &'a crate::gpu::Gpu,
        renderer: MapRenderer,
        watch: Rc<RefCell<BuildingsRealistic>>,
        scene: SceneInput,
    }

    impl<'a> OldTown<'a> {
        fn new(gpu: &'a crate::gpu::Gpu, tiles: Arc<dyn TileFetcher>) -> Self {
            let mut renderer = MapRenderer::new(gpu, FORMAT);
            renderer.set_tiles(tiles, None);
            renderer.remove_layer("buildings-realistic");
            let watch = Rc::new(RefCell::new(BuildingsRealistic::new(&renderer.init(gpu))));
            renderer.add_layer(Box::new(Watch(Rc::clone(&watch))));
            let mut scene = realistic(ViewState { latitude: 59.3227, longitude: 18.0722, ..OLD_TOWN }, MORNING);
            scene.size = [320.0, 200.0];
            renderer.update(scene.clone());
            OldTown { gpu, renderer, watch, scene }
        }

        /// Prepares frames until every layer but the buildings' has all it waits for, and the
        /// buildings' has its tiles.
        fn load(&mut self) {
            let since = Instant::now();
            loop {
                self.renderer.prepare(self.gpu, MORNING);
                self.gpu.queue.submit([]);
                let _ = self.gpu.device.poll(wgpu::PollType::wait_indefinitely());
                let waiting = self.renderer.pending_layers();
                if waiting.iter().all(|&l| l == "watch") && self.watch.borrow().tiles().is_loaded() {
                    break;
                }
                assert!(since.elapsed() < crate::headless::max_wait(), "still waiting: {waiting:?}, {:?}", self.watch.borrow().tiles());
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(self.watch.borrow().tiles().visible().count() > 0);
        }

        fn shot(&mut self) -> Image {
            let image = render_with(self.gpu, &mut self.renderer, &self.scene, 1.0).expect("rendered");
            assert!(!self.renderer.pending(), "{:?}", self.renderer.pending_layers());
            image
        }
    }

    /// With heights that never come the ground and the buildings come in all the same, and only
    /// the buildings wait on. Heights that fail in the end have nothing loaded again.
    #[test]
    fn heights_that_never_come_hold_up_nothing() {
        let Some(gpu) = gpu() else { return };
        let later = HeightsLater::new();
        let mut town = OldTown::new(&gpu, later.clone());
        town.load();
        assert_eq!(town.renderer.pending_layers(), ["watch"]);
        let asked = later.asked();
        later.answer(true);
        town.shot();
        for _ in 0..20 {
            town.renderer.prepare(&gpu, MORNING);
        }
        assert_eq!(later.asked(), asked);
        assert!(!town.renderer.pending());
    }

    /// Heights that come late have their tiles loaded once more, and the picture is then, dot for
    /// dot (the shadows too), the one with the heights there from the start.
    #[test]
    fn heights_that_come_late_give_the_same_picture() {
        let Some(gpu) = gpu() else { return };
        let from_the_start = OldTown::new(&gpu, Arc::new(DirTiles::fixtures())).shot();
        let later = HeightsLater::new();
        let mut town = OldTown::new(&gpu, later.clone());
        town.load();
        let early = crate::headless::render_waiting(&gpu, &mut town.renderer, &town.scene, 1.0, Duration::from_secs(1)).expect("rendered");
        let (asked, tiles) = (later.asked(), town.watch.borrow().tiles().selected().len());
        later.answer(false);
        let late = town.shot();
        assert!((1..=tiles).contains(&(later.asked() - asked)), "{} asked again of {tiles}", later.asked() - asked);
        let differ = |a: &Image, b: &Image| a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)).filter(|(a, b)| a != b).count();
        assert!(differ(&early, &from_the_start) > 100, "the heights show nowhere: {}", differ(&early, &from_the_start));
        assert_eq!(differ(&late, &from_the_start), 0);
    }
}
