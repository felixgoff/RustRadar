//! Plain buildings, the CPU side (item B7; doc 01 §9.3; doc 04 §7.1, §7.6, §13): OpenFreeMap's
//! `building` layer as today's app draws it on the dark and satellite maps (`cityBuildingLayer`,
//! G:1039-1092, through `BuildingLayer`, `building-layer.ts`, an `LodMVTLayer`, `lod-tileset.ts`).
//! The GPU side is `rustradar_map::layers::buildings`. The realistic map's buildings (item R4:
//! each building's look, walls with their bays and storeys, Streets GL's tiles) are the second
//! half of this file, from [`tessellate_realistic`]; their GPU side is
//! `rustradar_map::layers::buildings_realistic`.
//!
//! What today's app does, and so this module:
//! - **Which tiles.** With the *buildings* setting on (G:2694), on the globe and the flat map alike
//!   whenever the camera is under the clouds (the old app drew them only above zoom 12): see
//!   [`presence`] and [`view_tiles`]. The tiles are picked by their distance from the camera,
//!   [`city_lod`] (`CITY_LOD`, levels 13, 14 and 16, bias 0.5) out to the view's [`reach_m`] (25 km
//!   close in, as the old app's, up to [`FAR_REACH_M`] from far up), each zoom from its own source: on the
//!   dark and satellite maps OpenFreeMap's `building` layer at zooms 13 and 14 ([`SOURCE_ZOOMS`],
//!   G:1047-1053); zoom 16 is Streets GL's, a source only the realistic map has, so on these maps
//!   a tile of 16 comes back empty (`LodMVTLayer.getTileData` resolves `null`) and its coarser
//!   ancestor, if one is cached, stands in (`keepCoarserUntilIn`). Requests: 8 at once
//!   ([`MAX_REQUESTS`]).
//! - **Every tile stands.** Every level of [`city_lod`] is extruded ([`CITY_CLOSE_ZOOM`] is its
//!   coarsest): walls and a flat roof at the building's height, lit, with shadows
//!   ([`tile_shadows`]), so a tile's buildings look the same at every level of detail and only
//!   their footprints' detail changes as tiles refine (the old app drew its far zoom-13 tiles flat
//!   on the ground, a jump at every switch). A zoom-13 tile's shadows cost about as much as a
//!   zoom-14 one's: OpenFreeMap keeps only its larger buildings there.
//! - **Heights** ([`building_height`], `buildingHeight`, `BL:36-43`): `hide_3d ? 0 :
//!   Number(render_height ?? 6)` metres, read as deck reads loaders.gl's binary tiles (the flat
//!   map's): a numeric property a feature lacks reads 0 when the tile's other features have it as
//!   a number, so `?? 6` applies only when no feature of the tile has a numeric `render_height`
//!   ([`Heights`]). Buildings stand on the ground (`render_min_height` is not used). The heights
//!   go to the GPU as deck's `elevations` attribute does, as `f32`.
//! - **Rings** as loaders.gl's binary MVT reads them (`loadFlatGeometry`, `classifyRingsFlat`): in
//!   tile units (the layer's numbers over its `extent`, `f32` as its typed arrays hold them), each
//!   ring closed by its ClosePath (the first point repeated), rings of no area dropped, grouped
//!   into polygons by the turn of the first ring with an area (the same turn starts a polygon, the
//!   other is a hole of the polygon before it). Each polygon is one building of deck's
//!   SolidPolygonLayer, with its feature's properties.
//! - **Extrusion** as deck's SolidPolygonLayer draws it with `_normalize: false` (GeoJsonLayer's
//!   binary polygons) and `_windingOrder: 'CCW'` (`BUILDING_SUBLAYER_PROPS`, G:979): the roof is
//!   the polygon's earcut triangles at the building's height, normal up; each edge of each ring
//!   is a wall from the ground to the height, its normal `(dv, du)` east and north for the edge
//!   `(du, dv)` in tile units (`v` south): outward for an outline that turns counter-clockwise in
//!   the tile's numbers, as MVT's outlines do, and into a hole for a hole. Lighting is per vertex
//!   (Gouraud: SolidPolygonLayer's `gouraudMaterial`), so a wall is four vertices of its own and a
//!   roof shares its ring's.
//! - **Shadows** ([`tile_shadows`], `tileShadows`, `BL:95-129`): per extruded tile and per sun,
//!   `crate::building_shadow::building_shadows` of its footprints, the sun taken at the tile's
//!   middle, in the tile's units; alpha `0.35 · sunlight(up)`, none under
//!   `rustradar_core::sun::SHADOW_MIN_ALPHA` or with the sun down; colour [`SHADOW_COLOR`]
//!   ([`shadow_color`]). The sun is held until it has moved a quarter of a degree
//!   ([`ShadowSun`], `shadowSun`, G:981-994).
//!
//! Deviations, invisible: a wall of no length or no height is left out (deck draws it, with no
//! area); a ring whose ClosePath is missing, or of fewer than three points, is left out
//! (`rustradar_core::mvt::Feature::rings`; loaders.gl keeps one of three points or more without
//! its ClosePath, unclosed); the roof's triangles are `crate::geom::earcut`'s, the earcut 2.2.4
//! deck runs (doc 05 §13.1). On the flat map
//! deck also cuts each tile's buildings at the tile's square (MVTLayer's `ClipExtension`); that is
//! the layer's (the map side's), as is the stencil rule of the shadows.

use std::f64::consts::PI;

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use rustradar_core::mvt::{self, Feature, GeomType, Value};
use rustradar_core::num::{js_round, to_int32};
use rustradar_core::sun::{SHADOW_MIN_ALPHA, local_sun, sun_direction, sunlight};

use crate::building_shadow::{self, BUILDING_SHADOW_ALPHA, shadow_step};
use crate::camera::{Viewport, ViewportBase};
use crate::clouds::CLOUD_HEIGHT_M;
use crate::lod::{distance_tile_indices, tile_distance_m};
use crate::geom::earcut::earcut;
use crate::geom::walls_axis;
use crate::lod::Lod;
use crate::night_windows::{self, WindowKind, window_kind};
use crate::roofs::pitched;
use crate::streets_gl::{Facade, Properties, RoofMaterial, SglBuilding, sgl_building};
use crate::tiles::{TileIndex, osm_tile_to_lng_lat};

/// The MVT layer the buildings are read from (`BUILDING_LOAD_OPTIONS`, G:971).
pub const SOURCE_LAYER: &str = "building";

/// The zooms OpenFreeMap serves the buildings at (G:1049): the others of [`city_lod`] have no
/// source on the dark and satellite maps.
pub const SOURCE_ZOOMS: [u32; 2] = [13, 14];

/// From this tile zoom on the buildings stand up and cast shadows: [`city_lod`]'s coarsest level,
/// so every tile does (a coarser one, only ever asked for by tests, is drawn flat).
pub const CITY_CLOSE_ZOOM: u32 = 13;

/// Requests at once (`maxRequests: 8`, G:1066).
pub const MAX_REQUESTS: usize = 8;

/// The buildings' colour on the dark and satellite maps (`BUILDING_COLOR`, G:978).
pub const BUILDING_COLOR: [u8; 3] = [58, 68, 84];

/// The building material (`BUILDING_MATERIAL`, G:972-977): ambient, diffuse, shininess and the
/// specular colour (0–255).
pub const BUILDING_AMBIENT: f64 = 0.42;
pub const BUILDING_DIFFUSE: f64 = 0.6;
pub const BUILDING_SHININESS: f64 = 16.0;
pub const BUILDING_SPECULAR: [f64; 3] = [60.0, 66.0, 80.0];

/// The shadows' colour on the dark and satellite maps (`SHADOW_COLOR`, G:358: the app's navy ink).
pub const SHADOW_COLOR: [u8; 3] = [4, 8, 16];

/// How dark the shadows are against their own (the dark and satellite maps': 1, `shadowStrength`'s
/// default).
pub const SHADOW_STRENGTH: f64 = 1.0;

/// A building's height when its tile gives none, metres (`buildingHeight`).
pub const DEFAULT_HEIGHT_M: f64 = 6.0;

/// Main-thread time a frame may spend recasting shadows once the sun has moved; at least one tile
/// is recast each frame (`RECAST_BUDGET_MS`, `BL:313`).
pub const RECAST_BUDGET_MS: f64 = 4.0;

/// Web Mercator's equator, metres (`EARTH_CIRCUMFERENCE`, `BL:24`).
const EARTH_CIRCUMFERENCE: f64 = 2.0 * PI * 6_378_137.0;

/// `CITY_LOD` (G:1039): the buildings' tiles by their distance from the camera. Its 25 km is the
/// least reach; [`lod_for`] sets each view's.
pub fn city_lod() -> Lod {
    Lod { levels: vec![13, 14, 16], bias: 0.5, max_distance: 25_000.0 }
}

/// The dark and satellite maps' buildings by distance: [`city_lod`] without its zoom 16, which
/// they have no source for, so the nearest tiles are OpenFreeMap's zoom 14 (the old app asked for
/// zoom 16 there and drew nothing close in unless a coarser tile happened to be cached).
pub fn plain_lod() -> Lod {
    Lod { levels: SOURCE_ZOOMS.to_vec(), ..city_lod() }
}

// --- how far out, and how high up, the buildings stand -----------------------------------------
//
// The old app drew buildings only on the flat map (zoom > 12) and within 25 km. Here they stand
// whenever the camera is under the clouds ([`CLOUD_HEIGHT_M`], the height the cloud layer is drawn
// at), on the globe too, by the camera's height above the ground rather than the zoom, so a view
// pitched towards the horizon from zoom 10 keeps its city. Above the clouds they dissolve away
// ([`presence`]) until [`BUILDINGS_GONE_M`]; far out they thin away towards the edge of their reach
// ([`reach_m`], [`edge_presence`]), so no tile pops in or out at its edge. OpenFreeMap has no
// building tiles under zoom 13 ([`SOURCE_ZOOMS`]): the far ones are its zoom-13 blocks, at most
// [`MAX_TILES`] of them, the nearest kept.

/// Up to this camera height above the ground the buildings stand in full, metres: the clouds'.
pub const BUILDINGS_FULL_M: f64 = CLOUD_HEIGHT_M;
/// From here up they are gone, metres. Between, they dissolve away: a band kept narrow, as a
/// partly dissolved city is a static screen-door stipple that also eats into the icons over it, so
/// zooming crosses it but no view rests in it (zoom 12 looking straight down, some 13 km up, has
/// none).
pub const BUILDINGS_GONE_M: f64 = 1.1 * CLOUD_HEIGHT_M;
/// The buildings reach at least this far from the camera, metres (the old `CITY_LOD`'s)...
pub const NEAR_REACH_M: f64 = 25_000.0;
/// ...this many times the camera's distance from the middle of the view...
pub const REACH_DISTANCES: f64 = 1.6;
/// ...and never farther than this, metres.
pub const FAR_REACH_M: f64 = 60_000.0;
/// Over this last part of their reach they thin away.
pub const EDGE_FADE: f64 = 0.3;
/// How far a building reaches out of its tile, up or as a shadow beside it, metres: a view that
/// shows its top alone still has its tile.
pub const TALLEST_M: f64 = 300.0;
/// At most this many building tiles are asked for at once, the nearest ones.
pub const MAX_TILES: usize = 320;
/// The decoded tiles a building layer keeps, bytes: about twice the farthest view's (zoom 10
/// pitched 75° over Stockholm holds some 80 MB of realistic tiles).
pub const CACHE_BYTES: usize = 192 << 20;

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The camera's height above the ground (sea level), metres.
pub fn camera_height_m(viewport: &ViewportBase) -> f64 {
    viewport.focal_distance * viewport.height * viewport.meters_per_pixel() * viewport.pitch.to_radians().cos()
}

/// How much of the buildings stands at a camera `height_m` above the ground: 1 under the clouds,
/// dissolving away to 0 at [`BUILDINGS_GONE_M`].
pub fn presence(height_m: f64) -> f64 {
    1.0 - smoothstep(BUILDINGS_FULL_M, BUILDINGS_GONE_M, height_m)
}

/// How far from the camera buildings stand in this view, metres.
pub fn reach_m(viewport: &ViewportBase) -> f64 {
    let distance = viewport.focal_distance * viewport.height * viewport.meters_per_pixel();
    (REACH_DISTANCES * distance).clamp(NEAR_REACH_M, FAR_REACH_M)
}

/// How much of a tile `distance_m` from the camera stands, for a reach of `reach_m`: whole until
/// the last [`EDGE_FADE`] of it, thinning to nothing at its end.
pub fn edge_presence(distance_m: f64, reach_m: f64) -> f64 {
    1.0 - smoothstep(reach_m * (1.0 - EDGE_FADE), reach_m, distance_m)
}

/// `lod` for this view: out to [`reach_m`]; `None` when the camera is too high for buildings.
pub fn lod_for(lod: &Lod, viewport: &Viewport) -> Option<Lod> {
    (presence(camera_height_m(viewport)) > 0.0).then(|| Lod { max_distance: reach_m(viewport), ..lod.clone() })
}

/// The buildings' tiles of a view by distance ([`lod_for`]), the nearest [`MAX_TILES`] of them.
pub fn view_tiles(lod: &Lod, viewport: &Viewport) -> Vec<TileIndex> {
    let Some(lod) = lod_for(lod, viewport) else { return Vec::new() };
    let mut tiles = distance_tile_indices(viewport, &lod, None, 0.0);
    keep_nearest(viewport, &mut tiles, MAX_TILES);
    tiles
}

/// Keeps the `max` tiles nearest the camera, in their order.
pub fn keep_nearest(viewport: &Viewport, tiles: &mut Vec<TileIndex>, max: usize) {
    if tiles.len() <= max {
        return;
    }
    let mut by_distance: Vec<(f64, TileIndex)> = tiles.iter().map(|&t| (tile_distance_m(viewport, t, [0.0; 2]), t)).collect();
    by_distance.sort_by(|a, b| a.0.total_cmp(&b.0));
    let keep: std::collections::HashSet<TileIndex> = by_distance[..max].iter().map(|&(_, t)| t).collect();
    tiles.retain(|t| keep.contains(t));
}

/// Shadows are cast out to this far from the camera, metres, fading away over its last
/// [`EDGE_FADE`]: farther out a building's shadow is under a pixel, and casting them costs.
pub const SHADOW_REACH_M: f64 = 25_000.0;

/// How strong `tile`'s shadows are in this view, 0–1: as the buildings with the camera's height,
/// and fading out towards [`SHADOW_REACH_M`].
pub fn shadow_presence(viewport: &Viewport, tile: TileIndex) -> f64 {
    presence(camera_height_m(viewport)) * edge_presence(tile_distance_m(viewport, tile, [0.0; 2]), SHADOW_REACH_M)
}

/// How much of `tile` stands in this view: the camera's height ([`presence`]) and the tile's
/// distance against the reach ([`edge_presence`]), 0–1.
pub fn tile_presence(viewport: &Viewport, tile: TileIndex) -> f64 {
    presence(camera_height_m(viewport)) * edge_presence(tile_distance_m(viewport, tile, [0.0; 2]), reach_m(viewport))
}

/// `SHADOW_SUN_STEP` (G:985): the cosine of a quarter of a degree; the shadows are recast once the
/// sun has moved that far.
pub fn shadow_sun_step() -> f64 {
    ((0.25 * PI) / 180.0).cos()
}

/// One vertex of a building mesh: `(u, v, h)` in the tile's frame (tile units, `v` south, metres
/// up) and its normal east, north, up (not unit length). 24 bytes, `#[repr(C)]`, for the map's
/// building pipeline (`bytemuck::cast_slice`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct BuildingVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
}

/// A tile's footprints in the layout of loaders.gl's binary polygons
/// ([`crate::building_shadow::Footprints`]): `x, y` tile units per vertex, each ring closed; where
/// each polygon and each ring starts, each list ending with the vertex count; and each polygon's
/// height (what its shadow is cast from, `castHeight`: OpenFreeMap's is the drawn height).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Footprints {
    pub positions: Vec<f32>,
    pub polygon_starts: Vec<u32>,
    pub ring_starts: Vec<u32>,
    pub heights: Vec<f32>,
}

impl Footprints {
    /// How many polygons (buildings) it holds.
    pub fn len(&self) -> usize {
        self.heights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    /// As [`building_shadow::building_shadows`] takes them.
    pub fn as_shadow_input(&self) -> building_shadow::Footprints<'_, f32> {
        building_shadow::Footprints { positions: &self.positions, size: 2, polygon_starts: &self.polygon_starts, ring_starts: &self.ring_starts }
    }

    /// Its polygons less those `drop` says (one a polygon).
    pub fn without(&self, drop: &[bool]) -> Footprints {
        let mut out = Footprints::default();
        let polygons = self.polygon_starts.len().saturating_sub(1);
        for p in 0..polygons {
            if drop.get(p).copied().unwrap_or(false) {
                continue;
            }
            let (from, to) = (self.polygon_starts[p], self.polygon_starts[p + 1]);
            out.polygon_starts.push((out.positions.len() / 2) as u32);
            for w in self.ring_starts.windows(2).filter(|w| w[0] >= from && w[0] < to) {
                out.ring_starts.push((out.positions.len() / 2) as u32);
                out.positions.extend_from_slice(&self.positions[2 * w[0] as usize..2 * w[1] as usize]);
            }
            out.heights.push(self.heights[p]);
        }
        if polygons > 0 {
            out.polygon_starts.push((out.positions.len() / 2) as u32);
            out.ring_starts.push((out.positions.len() / 2) as u32);
        }
        out
    }

    /// The bytes it holds.
    pub fn byte_size(&self) -> usize {
        size_of_val(self.positions.as_slice())
            + size_of_val(self.polygon_starts.as_slice())
            + size_of_val(self.ring_starts.as_slice())
            + size_of_val(self.heights.as_slice())
    }
}

/// One tile of buildings, tessellated.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildingTile {
    /// Whether its buildings stand (zoom ≥ [`CITY_CLOSE_ZOOM`]): walls and lit roofs, shadows; else
    /// footprints flat on the ground, unlit.
    pub extruded: bool,
    pub vertices: Vec<BuildingVertex>,
    /// Three indices into [`Self::vertices`] per triangle, building after building, each one's
    /// walls then its roof.
    pub indices: Vec<u32>,
    /// What its shadows are cast from (extruded tiles only; empty for a flat one).
    pub footprints: Footprints,
}

impl BuildingTile {
    /// Whether it draws nothing.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// The bytes it holds (for the tile cache's budget).
    pub fn byte_size(&self) -> usize {
        size_of_val(self.vertices.as_slice()) + size_of_val(self.indices.as_slice()) + self.footprints.byte_size()
    }
}

/// [`tessellate`] stopped because its job was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// JavaScript's truthiness of a property (`undefined` when absent).
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None => false,
        Some(Value::Str(s)) => !s.is_empty(),
        Some(&Value::Num(n)) => n != 0.0 && !n.is_nan(),
        Some(&Value::Bool(b)) => b,
    }
}

/// JavaScript's `Number(value)` of a property that is there: a boolean as 1 or 0, a string as
/// `StringToNumber` reads it ([`string_to_number`]).
fn number(v: &Value) -> f64 {
    match *v {
        Value::Str(s) => string_to_number(s),
        Value::Num(n) => n,
        Value::Bool(b) => f64::from(u8::from(b)),
    }
}

/// ECMAScript's `StringToNumber`: white space and line terminators trimmed; empty is 0;
/// `0x`/`0o`/`0b` integers (no sign); a decimal literal with an optional sign, digits with an
/// optional point, an optional exponent, or `Infinity`; anything else `NaN`.
fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = t.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return digits.chars().fold(0.0, |n, c| n * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0)));
        }
    }
    let (sign, body) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    let bytes = body.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize| {
        let start = *i;
        while *i < bytes.len() && bytes[*i].is_ascii_digit() {
            *i += 1;
        }
        *i - start
    };
    let mut mantissa = digits(&mut i);
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        mantissa += digits(&mut i);
    }
    if mantissa == 0 {
        return f64::NAN;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return f64::NAN;
        }
    }
    if i != bytes.len() {
        return f64::NAN;
    }
    body.parse::<f64>().map_or(f64::NAN, |n| sign * n)
}

/// How a tile's features read the two properties a height needs, as loaders.gl's binary tiles hold
/// them (`extractNumericPropTypes`, `fillNumericProperties`): a property every feature that has it
/// gives as a finite number is numeric, and a feature without it reads 0; any other property is
/// kept as it is, and a feature without it reads `undefined`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Heights {
    /// `render_height` is numeric in the tile.
    pub numeric_height: bool,
}

impl Heights {
    /// What the features of a `building` layer make of `render_height`.
    pub fn of(layer: &mvt::Layer<'_>) -> Self {
        let mut seen = false;
        let mut numeric = true;
        for feature in layer.features() {
            if let Some(v) = feature.get("render_height") {
                seen = true;
                numeric &= matches!(*v, Value::Num(n) if n.is_finite());
            }
        }
        Heights { numeric_height: seen && numeric }
    }
}

/// A building's height as drawn, metres (`buildingHeight`, `BL:36-43`, for OpenFreeMap's
/// buildings): `hide_3d ? 0 : Number(render_height ?? 6)`, with the tile's properties read as
/// `heights` says.
pub fn building_height(feature: &Feature<'_>, heights: Heights) -> f64 {
    if truthy(feature.get("hide_3d")) {
        return 0.0;
    }
    match feature.get("render_height") {
        Some(v) => number(v),
        None if heights.numeric_height => 0.0,
        None => DEFAULT_HEIGHT_M,
    }
}

/// The height a building of OpenFreeMap's zoom-13 tiles stands at, metres: those tiles merge the
/// buildings into blocks and give no heights at all, and the area-weighted median of the zoom-14
/// tiles' heights in the fixtures' cities is about 15 m; 12 m keeps the far blocks close to what
/// the near tiles show instead of the 6 m sheds [`DEFAULT_HEIGHT_M`] would make of a city.
pub const MERGED_HEIGHT_M: f64 = 12.0;

/// A building's height on `tile`: [`building_height`], except that a zoom-13 tile's merged blocks
/// without a height stand at [`MERGED_HEIGHT_M`].
pub fn tile_building_height(tile: TileIndex, feature: &Feature<'_>, heights: Heights) -> f64 {
    let height = building_height(feature, heights);
    if tile.z < 14 && !heights.numeric_height && feature.get("render_height").is_none() && height == DEFAULT_HEIGHT_M { MERGED_HEIGHT_M } else { height }
}

/// math.gl's `getPolygonSignedArea` of a closed ring of `x, y` pairs (its sign is a turn; only its
/// sign and whether it is 0 matter here).
fn ring_area(ring: &[[f64; 2]]) -> f64 {
    let n = ring.len();
    if n < 2 {
        return 0.0;
    }
    let mut area = 0.0;
    let mut j = n - 1;
    for i in 0..n {
        area += (ring[i][0] - ring[j][0]) * (ring[i][1] + ring[j][1]);
        j = i;
    }
    area / 2.0
}

/// A feature's polygons as loaders.gl's binary tiles hold them (`loadFlatGeometry`,
/// `classifyRingsFlat`): its rings closed, in tile units (`f32`), those of no area dropped, grouped
/// by the turn of the first ring with an area. A single ring is a polygon whatever its area.
pub fn binary_polygons(feature: &Feature<'_>, extent: f64) -> Vec<Vec<Vec<[f32; 2]>>> {
    let rings: Vec<Vec<[f64; 2]>> = feature
        .rings()
        .into_iter()
        .map(|ring| {
            let first = ring[0];
            ring.iter().chain(std::iter::once(&first)).map(|&(x, y)| [x, y]).collect()
        })
        .collect();
    let units = |ring: &[[f64; 2]]| -> Vec<[f32; 2]> { ring.iter().map(|&[x, y]| [(x / extent) as f32, (y / extent) as f32]).collect() };
    if rings.len() <= 1 {
        return rings.iter().map(|r| vec![units(r)]).collect();
    }
    let mut polygons: Vec<Vec<Vec<[f32; 2]>>> = Vec::new();
    let mut polygon: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut ccw = None;
    for ring in &rings {
        let area = ring_area(ring);
        if area == 0.0 {
            continue;
        }
        let ccw = *ccw.get_or_insert(area < 0.0);
        if ccw == (area < 0.0) {
            if !polygon.is_empty() {
                polygons.push(std::mem::take(&mut polygon));
            }
            polygon.push(units(ring));
        } else {
            polygon.push(units(ring));
        }
    }
    if !polygon.is_empty() {
        polygons.push(polygon);
    }
    polygons
}

/// How far a far tile's outlines may stray from OpenFreeMap's, metres ([`far_polygons`]).
pub const FAR_SIMPLIFY_M: f64 = 2.0;

/// [`binary_polygons`] of a far tile (zoom < 14: OpenFreeMap's merged blocks, which the distance
/// LOD only takes kilometres away, where a pixel is metres across), each ring simplified to within
/// [`FAR_SIMPLIFY_M`] of its outline (Douglas–Peucker), so its walls and roofs take fewer vertices.
/// A ring that would fall to less than a triangle keeps its points; a near tile's are as they are.
pub fn far_polygons(tile: TileIndex, feature: &Feature<'_>, extent: f64) -> Vec<Vec<Vec<[f32; 2]>>> {
    simplified(tile, binary_polygons(feature, extent))
}

/// `polygons` of `tile` simplified as [`far_polygons`] has them.
fn simplified(tile: TileIndex, mut polygons: Vec<Vec<Vec<[f32; 2]>>>) -> Vec<Vec<Vec<[f32; 2]>>> {
    if tile.z >= 14 {
        return polygons;
    }
    let [_, lat] = tile_middle(tile);
    let tile_m = EARTH_CIRCUMFERENCE * lat.to_radians().cos() / 2f64.powi(tile.z as i32);
    let tolerance = (FAR_SIMPLIFY_M / tile_m) as f32;
    for ring in polygons.iter_mut().flatten() {
        let simpler = simplify_closed(ring, tolerance);
        if simpler.len() >= 4 {
            *ring = simpler;
        }
    }
    polygons
}

/// A closed ring (its first point repeated at its end) simplified by Douglas–Peucker within
/// `tolerance`, still closed.
fn simplify_closed(ring: &[[f32; 2]], tolerance: f32) -> Vec<[f32; 2]> {
    let n = ring.len();
    if n <= 4 {
        return ring.to_vec();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    // a closed ring's ends meet: split it at the point farthest from its start first
    let far = (1..n - 1).max_by(|&a, &b| dist2(ring[a], ring[0]).total_cmp(&dist2(ring[b], ring[0]))).unwrap_or(1);
    keep[far] = true;
    let mut stack = vec![(0, far), (far, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (mut worst, mut at) = (0.0f32, a);
        for i in a + 1..b {
            let d = segment_distance(ring[i], ring[a], ring[b]);
            if d > worst {
                (worst, at) = (d, i);
            }
        }
        if worst > tolerance {
            keep[at] = true;
            stack.push((a, at));
            stack.push((at, b));
        }
    }
    ring.iter().zip(keep).filter_map(|(p, k)| k.then_some(*p)).collect()
}

fn dist2(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}

/// How far `p` is from the segment `a`–`b`.
fn segment_distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    dist2(p, [a[0] + t * dx, a[1] + t * dy]).sqrt()
}

/// Builds one tile.
struct Builder {
    extruded: bool,
    tile: BuildingTile,
}

impl Builder {
    /// One building: its rings (closed, tile units), `height` metres tall.
    fn building(&mut self, rings: &[Vec<[f32; 2]>], height: f32) {
        let out = &mut self.tile;
        if self.extruded {
            let f = &mut out.footprints;
            f.polygon_starts.push((f.positions.len() / 2) as u32);
            for ring in rings {
                f.ring_starts.push((f.positions.len() / 2) as u32);
                f.positions.extend(ring.iter().flatten());
            }
            f.heights.push(height);
            // the walls: each edge from the ground to the height (deck's side model; the ring's
            // last vertex, its first repeated, starts no wall)
            if height > 0.0 {
                for ring in rings {
                    for edge in ring.windows(2) {
                        let ([u0, v0], [u1, v1]) = (edge[0], edge[1]);
                        let (du, dv) = (u1 - u0, v1 - v0);
                        if du == 0.0 && dv == 0.0 {
                            continue;
                        }
                        let normal = [dv, du, 0.0];
                        let base = out.vertices.len() as u32;
                        for [u, v, h] in [[u0, v0, 0.0], [u1, v1, 0.0], [u1, v1, height], [u0, v0, height]] {
                            out.vertices.push(BuildingVertex { position: [u, v, h], normal });
                        }
                        out.indices.extend([0, 1, 2, 0, 2, 3].map(|k| base + k));
                    }
                }
            }
        }
        // the roof (flat tiles: the footprint on the ground), earcut's triangles of the polygon
        let top = if self.extruded { height } else { 0.0 };
        let mut positions = Vec::new();
        let mut holes = Vec::new();
        for (i, ring) in rings.iter().enumerate() {
            if i > 0 {
                holes.push(positions.len() / 2);
            }
            positions.extend(ring.iter().flat_map(|&[u, v]| [f64::from(u), f64::from(v)]));
        }
        let triangles = earcut(&positions, &holes, 2);
        if triangles.is_empty() {
            return;
        }
        let base = out.vertices.len() as u32;
        for ring in rings {
            for &[u, v] in ring {
                out.vertices.push(BuildingVertex { position: [u, v, top], normal: [0.0, 0.0, 1.0] });
            }
        }
        out.indices.extend(triangles.into_iter().map(|i| base + i as u32));
    }
}

/// The buildings of one OpenFreeMap tile (`bytes`, the tile as served, decompressed) at `tile`:
/// extruded when its zoom is at least `close_from_zoom` ([`CITY_CLOSE_ZOOM`]), flat otherwise.
/// `cancelled` is asked between features; once it says so the work stops.
pub fn tessellate(tile: TileIndex, bytes: &[u8], close_from_zoom: u32, cancelled: &dyn Fn() -> bool) -> Result<BuildingTile, Cancelled> {
    let extruded = tile.z >= close_from_zoom;
    let mut b = Builder { extruded, tile: BuildingTile { extruded, ..Default::default() } };
    for layer in mvt::layers_named(bytes, &[SOURCE_LAYER]) {
        let heights = Heights::of(&layer);
        for feature in layer.features() {
            if cancelled() {
                return Err(Cancelled);
            }
            if feature.kind != GeomType::Polygon {
                continue;
            }
            // deck's `elevations` attribute: f32
            let height = tile_building_height(tile, &feature, heights) as f32;
            for polygon in far_polygons(tile, &feature, layer.extent) {
                b.building(&polygon, height);
            }
        }
    }
    let f = &mut b.tile.footprints;
    if b.tile.extruded {
        f.polygon_starts.push((f.positions.len() / 2) as u32);
        f.ring_starts.push((f.positions.len() / 2) as u32);
    }
    Ok(b.tile)
}

/// A tile's shadows for one sun: triangles on the ground in its units, and their alpha.
#[derive(Debug, Clone, PartialEq)]
pub struct TileShadows {
    /// `x, y` tile units per vertex.
    pub positions: Vec<f32>,
    pub indices: Vec<u32>,
    /// `BUILDING_SHADOW_ALPHA · sunlight(up)` at the tile's middle.
    pub alpha: f64,
}

/// The middle of a tile, `[lon, lat]`: deck's tile `bbox` (`tileToBoundingBox`) halved.
pub fn tile_middle(tile: TileIndex) -> [f64; 2] {
    let [west, north] = osm_tile_to_lng_lat(f64::from(tile.x), f64::from(tile.y), tile.z);
    let [east, south] = osm_tile_to_lng_lat(f64::from(tile.x) + 1.0, f64::from(tile.y) + 1.0, tile.z);
    [(west + east) / 2.0, (north + south) / 2.0]
}

/// The shadows of a tile's buildings under `sun` (the sun's direction from the Earth's centre,
/// `rustradar_core::sun::sun_direction`), in the tile's units (`tileShadows`, `BL:95-129`): `None`
/// when the sun is too low (alpha under `SHADOW_MIN_ALPHA`) or down, or nothing casts one.
pub fn tile_shadows(tile: TileIndex, footprints: &Footprints, sun: [f64; 3]) -> Option<TileShadows> {
    let [lon, lat] = tile_middle(tile);
    let to_sun = local_sun(sun, lat, lon);
    let alpha = BUILDING_SHADOW_ALPHA * sunlight(to_sun[2]);
    let step = shadow_step(to_sun);
    let step = match step {
        Some(step) if alpha >= SHADOW_MIN_ALPHA => step,
        _ => return None,
    };
    if footprints.polygon_starts.len() < 2 {
        return None;
    }
    // a tile's width in metres on the ground, at its middle
    let tile_metres = (EARTH_CIRCUMFERENCE * (lat * PI / 180.0).cos()) / 2f64.powi(tile.z as i32);
    let mesh = building_shadow::building_shadows(&footprints.as_shadow_input(), &footprints.heights, [step[0] / tile_metres, -step[1] / tile_metres])?;
    Some(TileShadows { positions: mesh.positions, indices: mesh.indices, alpha })
}

/// The shadow layer's colour (`[...shadowColor, round(min(1, alpha · strength) · 255)]`).
pub fn shadow_color(alpha: f64, strength: f64) -> [u8; 4] {
    let a = js_round(js_min(1.0, alpha * strength) * 255.0);
    [SHADOW_COLOR[0], SHADOW_COLOR[1], SHADOW_COLOR[2], a.clamp(0.0, 255.0) as u8]
}

/// `Math.min(a, b)` (NaN stays NaN).
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

/// The sun the buildings' shadows are cast with (`shadowSun`, G:981-994): the real sun, held until
/// it has moved a quarter of a degree (about once a minute), so the shadows are not recast every
/// frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ShadowSun {
    held: Option<[f64; 3]>,
}

impl ShadowSun {
    /// The sun to cast with at `now_ms` (the feed clock): the one held, or the sun now once it has
    /// moved [`shadow_sun_step`] from it.
    pub fn at(&mut self, now_ms: f64) -> [f64; 3] {
        let sun = sun_direction(now_ms);
        match self.held {
            Some(held) if sun[0] * held[0] + sun[1] * held[1] + sun[2] * held[2] >= shadow_sun_step() => held,
            _ => {
                self.held = Some(sun);
                sun
            }
        }
    }

    /// The sun held, if any.
    pub fn held(&self) -> Option<[f64; 3]> {
        self.held
    }
}

// ------------------------------------------------------------------ the realistic map's buildings
//
// Item R4 (doc 04 §7.1–7.3; `building-layer.ts`'s `wallColoursOf`, `styleAt`, `buildingHeight`,
// `castHeight`, `lookOf`; `realistic.ts`'s `buildingStyle`, `roofColour`, `hash`, `pickWeighted`,
// and the vertex half of its `rbuildInject`): `buildings-city-realistic` (G:1056-1092), drawn by
// `rustradar_map`'s `layers::buildings_realistic` through `shaders/building.wgsl`.
//
// What today's app does, and so this part ([`tessellate_realistic`]):
// - **Sources.** OpenFreeMap's `building` layer at zooms 13 and 14, Streets GL's `buildings` at its
//   zoom 16 ([`REALISTIC_SOURCE_ZOOMS`], `cityBuildingSources`, G:1047-1053), by `CITY_LOD`
//   ([`city_lod`]). A feature's properties are read as loaders.gl's binary tiles hand them to the
//   accessors, `layerName` included.
// - **Heights** ([`realistic_height`], `buildingHeight`): OpenFreeMap's as the plain buildings';
//   Streets GL's from `scene::streets_gl::sgl_building`: a roof on posts (`buildingType` "roof")
//   none, else up to its eaves where its roof is pitched (`roofs::pitched`, the roof mesh is item
//   R6's) and half way up the roof otherwise. Every building stands on the ground. What its shadow
//   is cast from ([`cast_height`], `castHeight`, item R5's): OpenFreeMap's the same, Streets GL's
//   half way up its roof (none for a roof on posts).
// - **Each building's look** ([`building_style`], `buildingStyle`): picked by a seed from the
//   middle of its outline in the world ([`style_seed`], `styleAt`: the mean of the polygon's
//   vertices, every ring's closing point included, at zoom-23 precision), so it is the same in a
//   zoom-14 and a zoom-16 tile and each time it loads; its façade and roof as Streets GL maps them
//   (`lookOf`, [`sgl_look`]) or picked by the seed and the height, its wall colour the one mapped
//   (`colour` in OpenMapTiles, Streets GL's `color`) toned down, else one of its façade's
//   [`WALL_COLOURS`] with a little jitter. deck carries the façade and roof in the colour's alpha
//   (`255 − (façade + 5·roof)`); here a vertex carries the RGBA as deck's `fillColors` has it
//   ([`RealisticVertex::tint`]) and the façade and roof explicitly ([`RealisticVertex::style`],
//   doc 04 §16.1).
// - **Walls as explicit quads** (doc 04 §16.3; deck's instanced sides): each ring edge a quad from
//   the ground to the height, its normal out of the outline as the plain buildings' (deck's side
//   normal), and its texture coordinates worked out here as `rbuildInject`'s vertex part does on
//   the GPU: whole 4 m bays to the wall (`round(length / 4)`, the wall's own length in metres;
//   none: the plain wall, `length / 4` across), whole 3.3 m storeys to the building (at least
//   one), `uv = (along · bays, up · storeys)`, `along` from the edge's end to its start as deck's
//   side of a counter-clockwise ring runs (so the façade reads left to right from outside, and
//   the same windows are lit at night). Roofs flat at the height, earcut's triangles as the plain
//   buildings'; their texture lies along the building's walls ([`walls_axis`]).
// - **Far tiles** stand as the near ones (every level is at least [`CITY_CLOSE_ZOOM`]), in the
//   same look: the seed is the building's place in the world, so its colour, façade and roof stay
//   as the tiles refine.
//
// Not here: Overture's heights for Streets GL's buildings that have none (`sglBuildingFetch`,
// item R6: it writes `height` or `levels` into a building's properties before this reads them),
// the pitched roofs' meshes (R6), the shadows and foot shade (R5: [`RealisticTile::footprints`]).
//
// Deviation, invisible: a wall's length is its own, at the tile's middle latitude, where deck's
// shader divides the common-space length by the view centre's units per metre (both math.gl's
// 40.03e6 m round the Earth); the bays of a wall change only where its length lies within a hair
// of a half bay.

/// The MVT layer of Streets GL's buildings (`cityBuildingSources`: `layers: ["buildings"]`).
pub const SGL_SOURCE_LAYER: &str = "buildings";

/// The zooms the realistic map's buildings come from (`cityBuildingSources`, G:1047-1053):
/// OpenFreeMap's at 13 and 14 ([`SOURCE_ZOOMS`]), Streets GL's at its own zoom.
pub const REALISTIC_SOURCE_ZOOMS: [u32; 3] = [13, 14, crate::streets_gl::SGL_ZOOM];

/// A window bay and a storey, metres (`BAY_M`, `STOREY_M`, `R:582-583`).
pub const BAY_M: f64 = 4.0;
pub const STOREY_M: f64 = 3.3;

/// Façades (`FACADES`, `R:1006-1007`), in the shader's order.
pub const FACADES: u8 = 5;
pub const PLASTER: u8 = 0;
pub const BRICK: u8 = 1;
pub const BLOCK: u8 = 2;
pub const WOOD: u8 = 3;
pub const GLASS: u8 = 4;
/// Roofs (`R:1009`), in the shader's order: tar, concrete, metal, tiles, eternit, and two of
/// Streets GL's flat roofs with their plant.
pub const TAR: u8 = 0;
pub const CONCRETE: u8 = 1;
pub const METAL: u8 = 2;
pub const TILES: u8 = 3;
pub const ETERNIT: u8 = 4;
pub const FLAT1: u8 = 5;
pub const FLAT3: u8 = 6;

/// Each façade's colours, sRGB (`WALL_COLOURS`, `R:1012-1047`): its texture is near white where
/// tinted, so these are the walls'.
pub const WALL_COLOURS: [&[[u8; 3]]; 5] = [
    // plaster: off-whites, stone, sand and putty, a muted pink and a grey green
    &[[226, 222, 212], [218, 210, 194], [208, 198, 178], [204, 204, 200], [216, 204, 192], [198, 204, 200], [222, 214, 190]],
    // brick: weathered reds and browns, one pale
    &[[140, 104, 92], [124, 94, 84], [160, 134, 116], [110, 88, 80], [182, 166, 146]],
    // concrete
    &[[200, 198, 194], [184, 182, 178], [210, 206, 198]],
    // Falu red, ochre, white and grey: wooden houses as the north has them
    &[[124, 70, 60], [124, 70, 60], [190, 170, 128], [222, 220, 212], [160, 162, 158]],
    // glass
    &[[176, 186, 192], [168, 178, 176], [190, 186, 176]],
];

/// The colours OpenStreetMap's `building:colour` most often names, as `#rrggbb` (`NAMED`,
/// `R:1053-1075`).
pub fn named_colour(name: &str) -> Option<&'static str> {
    Some(match name {
        "white" => "#f2f0ea",
        "black" => "#3a3a3a",
        "grey" | "gray" => "#9a9a9a",
        "lightgrey" | "lightgray" => "#c8c8c8",
        "darkgrey" | "darkgray" => "#6a6a6a",
        "silver" => "#c0c0c0",
        "red" => "#b04a3a",
        "maroon" => "#7a3028",
        "brown" => "#8a5a40",
        "tan" => "#d2b48c",
        "beige" => "#e6dcc0",
        "cream" => "#f0e6c8",
        "yellow" => "#e8d27a",
        "gold" => "#d8b860",
        "orange" => "#d88a50",
        "pink" => "#e0b0b0",
        "green" => "#8aa080",
        "blue" => "#8098b0",
        _ => return None,
    })
}

/// `Math.imul`.
fn imul(a: i32, b: i32) -> i32 {
    a.wrapping_mul(b)
}

/// A hash of `seed`, 0 to 1, a different one for each `salt` (`hash`, `R:1078-1082`).
pub fn style_hash(seed: i32, salt: i32) -> f64 {
    let mut h = imul(seed ^ imul(salt.wrapping_add(1), 0x9e37_79b9_u32 as i32), 0x85eb_ca6b_u32 as i32) as u32;
    h = imul((h ^ (h >> 13)) as i32, 0xc2b2_ae35_u32 as i32) as u32;
    f64::from(h ^ (h >> 16)) / 4_294_967_296.0
}

/// `pickWeighted`: walk `weights` taking each one's weight off `r · total`.
fn pick_weighted(r: f64, weights: &[(u8, f64)]) -> u8 {
    let total = weights.iter().fold(0.0, |s, &(_, w)| s + w);
    let mut left = r * total;
    for &(value, w) in weights {
        if left < w {
            return value;
        }
        left -= w;
    }
    weights[weights.len() - 1].0
}

/// A building's roof as its seed and height pick it (both `buildingStyle` and `roofColour`).
fn picked_roof(seed: i32, height: f64) -> u8 {
    if height < 10.0 {
        pick_weighted(style_hash(seed, 3), &[(TILES, 0.55), (METAL, 0.2), (ETERNIT, 0.15), (TAR, 0.1)])
    } else {
        pick_weighted(style_hash(seed, 3), &[(TAR, 0.35), (CONCRETE, 0.25), (FLAT1, 0.2), (FLAT3, 0.15), (METAL, 0.05)])
    }
}

/// A building's façade (0–4) and roof (the shader's order) where its map data says
/// (`BuildingLook`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BuildingLook {
    pub facade: Option<u8>,
    pub roof: Option<u8>,
}

/// A building's look (`buildingStyle`, `R:1128-1169`), picked by `seed` (the same each time it is
/// loaded) and its `height`: its wall colour (the one OpenStreetMap maps for it, toned down, where
/// it has one) and in the alpha its façade and roof (`255 − (façade + 5 · roof)`), which the
/// shader reads.
pub fn building_style(seed: i32, height: f64, colour: Option<&str>, look: BuildingLook) -> [u8; 4] {
    let facade = look.facade.unwrap_or_else(|| {
        if height > 30.0 && style_hash(seed, 1) < 0.55 {
            GLASS
        } else {
            let block = if height > 12.0 { 0.25 } else { 0.1 };
            let wood = if height < 9.0 { 0.22 } else { 0.02 };
            pick_weighted(style_hash(seed, 2), &[(PLASTER, 0.42), (BRICK, 0.28), (BLOCK, block), (WOOD, wood)])
        }
    });
    let roof = look.roof.unwrap_or_else(|| picked_roof(seed, height));
    // (`NAMED[colour.toLowerCase()] ?? colour`, then `/^#[0-9a-f]{6}$/i`)
    let hex = colour.map(|c| named_colour(&c.to_lowercase()).map_or_else(|| c.to_owned(), str::to_owned));
    let parsed = hex.as_deref().and_then(|h| {
        let digits = h.strip_prefix('#')?;
        (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u32::from_str_radix(digits, 16).ok()).flatten()
    });
    let rgb = match parsed {
        Some(v) => {
            // toned well down, most of the way to its own grey and a little towards a light one:
            // OpenStreetMap's colours are names, not paint
            let c = [v >> 16, (v >> 8) & 255, v & 255].map(f64::from);
            let grey = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            c.map(|c| js_round(c * 0.4 + grey * 0.4 + 180.0 * 0.2) as u8)
        }
        None => {
            let list = WALL_COLOURS[usize::from(facade)];
            let base = list[(style_hash(seed, 4) * list.len() as f64).floor() as usize];
            // a little variety within each
            let j = js_round((style_hash(seed, 5) - 0.5) * 14.0);
            base.map(|c| (f64::from(c) + j).clamp(0.0, 255.0) as u8)
        }
    };
    [rgb[0], rgb[1], rgb[2], 255 - (facade + FACADES * roof)]
}

/// A building's roof as seen from far out, sRGB (`roofColour`, `R:1100-1120`): its roof (as
/// [`building_style`] picks it by `seed` and height) in its texture's mean colour under the
/// building shader's tint for it. Today's app has it but switches it on nowhere (doc 04 §17.1);
/// kept for the post-parity far tiles.
pub fn roof_colour(seed: i32, height: f64) -> [u8; 3] {
    let roof = picked_roof(seed, height);
    let which = style_hash(seed, 6);
    match roof {
        TILES if which < 0.75 => [140, 107, 95],
        TILES => [126, 127, 133],
        METAL if which < 0.8 => [165, 171, 176],
        METAL => [136, 146, 143],
        TAR => [64, 64, 64],
        CONCRETE => [139, 139, 139],
        ETERNIT => [88, 86, 84],
        FLAT1 => [100, 99, 100],
        _ => [142, 144, 144],
    }
}

/// The seed of a building's look (`styleAt`, `BL:219-231`): the mean of its polygon's vertices
/// (`rings` closed, in its tile's units), in the world in the tile grid's units at zoom 23,
/// `imul(gx, 73 856 093) ^ imul(gy, 19 349 663)`: the same in a zoom-14 and a zoom-16 tile.
pub fn style_seed(tile: TileIndex, rings: &[Vec<[f32; 2]>]) -> i32 {
    let (mut sx, mut sy, mut n) = (0.0, 0.0, 0usize);
    for ring in rings {
        for &[x, y] in ring {
            sx += f64::from(x);
            sy += f64::from(y);
            n += 1;
        }
    }
    let n = n.max(1) as f64;
    let scale = 2f64.powi(23 - tile.z as i32);
    let gx = js_round((f64::from(tile.x) + sx / n) * scale);
    let gy = js_round((f64::from(tile.y) + sy / n) * scale);
    imul(to_int32(gx), 73_856_093) ^ imul(to_int32(gy), 19_349_663)
}

/// Streets GL's mapped façades and roofs in the shader's order (`SGL_FACADES`, `SGL_ROOFS`,
/// `BL:52-53`; `lookOf`).
pub fn sgl_look(b: &SglBuilding) -> BuildingLook {
    let facade = b.facade.map(|f| match f {
        Facade::Plaster => PLASTER,
        Facade::Brick => BRICK,
        Facade::CementBlock => BLOCK,
        Facade::Wood => WOOD,
        Facade::Glass => GLASS,
    });
    let roof = b.roof.map(|r| match r {
        RoofMaterial::Tar => TAR,
        RoofMaterial::Concrete => CONCRETE,
        RoofMaterial::Metal | RoofMaterial::Glass => METAL,
        RoofMaterial::Tiles | RoofMaterial::Thatch => TILES,
        RoofMaterial::Eternit => ETERNIT,
        RoofMaterial::Grass => FLAT3,
    });
    BuildingLook { facade, roof }
}

/// Whether a Streets GL building is a roof on posts (`buildingType` "roof").
fn is_roof(p: &Properties) -> bool {
    p.get("buildingType").and_then(serde_json::Value::as_str) == Some("roof")
}

/// A Streets GL building's height as drawn, metres (`buildingHeight` for `layerName` "buildings"):
/// a roof on posts none; else to its eaves where its roof is pitched (the roof mesh stands on
/// them), half way up its roof otherwise.
pub fn realistic_height(p: &Properties, b: &SglBuilding) -> f64 {
    if is_roof(p) {
        return 0.0;
    }
    b.height - if pitched(b.roof_type) { b.roof_height } else { b.roof_height / 2.0 }
}

/// What a Streets GL building's shadow is cast from (`castHeight`): half way up its roof, none for
/// a roof on posts.
pub fn cast_height(p: &Properties, b: &SglBuilding) -> f64 {
    if is_roof(p) { 0.0 } else { b.height - b.roof_height / 2.0 }
}

/// [`RealisticVertex::style`]'s fourth byte: a wall.
pub const STYLE_WALL: u8 = 1;
/// ... a wall with a window to each bay (`rb_bays > 0.5`).
pub const STYLE_BAYS: u8 = 2;
/// ... a wall of a building whose windows stay dark at night (the port's own, `building.wgsl`'s
/// night): one of [`WindowKind::Dark`] ([`window_kind`]: a shed, a warehouse, a big low box, a
/// small part on a roof).
pub const STYLE_DARK: u8 = 4;

/// A wall's third style byte ([`RealisticVertex::style`]): its building's [`WindowKind`] in the low
/// bits, five bits of the building's `seed` over them (with its colour, the seed of its lit
/// windows in `building.wgsl`).
pub fn wall_windows(kind: WindowKind, seed: i32) -> u8 {
    kind as u8 | (((style_hash(seed, 7) * 32.0) as u8 & 31) << night_windows::SEED_SHIFT)
}

/// The area of a ring (closed, tile units), square tile units.
fn footprint_area(ring: &[[f32; 2]]) -> f64 {
    0.5 * ring.windows(2).map(|e| f64::from(e[0][0]) * f64::from(e[1][1]) - f64::from(e[1][0]) * f64::from(e[0][1])).sum::<f64>().abs()
}

/// How much of a flat roof its picture (parapets, plant) covers, metres (`building.wgsl`'s
/// `ROOF_PLAN_M`).
pub const ROOF_PLAN_M: f64 = 18.0;

/// [`RealisticVertex::style`]'s third byte for a roof (`rb_info.z`): its texture fixed to the
/// world (a far tile's footprint), in metres along its own face (a flat roof along its building's
/// walls, a pitched one's face), along it in its own mapped colour (R6).
pub const ROOF_WORLD: u8 = 0;
pub const ROOF_FACE: u8 = 1;
pub const ROOF_OWN_COLOUR: u8 = 2;

/// One vertex of a realistic building: what deck's solid-polygon shaders and `rbuildInject` give
/// the building shader, made explicit (doc 04 §16.1). 40 bytes, `#[repr(C)]`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct RealisticVertex {
    /// `(u, v, h)` in the tile's frame: tile units (`v` south) and metres up.
    pub position: [f32; 3],
    /// East, north, up (not unit length): a wall's out of its outline, a roof's up.
    pub normal: [f32; 3],
    /// `rb_uv`: a wall's bays along it (going on from the ring's walls before it, whole bays) and
    /// storeys up it (a part on a roof's from its own foot, under 0 below it); a roof's
    /// metres along its building's walls (a pitched one's face, R6).
    pub uv: [f32; 2],
    /// The building's RGBA as [`building_style`] gives it (deck's `fillColors`): sRGB, alpha
    /// `255 − (façade + 5 · roof)` (a far tile's flat footprint is drawn in it as it is).
    pub tint: [u8; 4],
    /// Façade, roof, [`ROOF_WORLD`] (or R6's kinds; a wall's: [`wall_windows`]), and
    /// [`STYLE_WALL`] | [`STYLE_BAYS`] | [`STYLE_DARK`].
    pub style: [u8; 4],
}

/// One tile of the realistic map's buildings, tessellated.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RealisticTile {
    /// Whether its buildings stand (zoom ≥ [`CITY_CLOSE_ZOOM`]): walls and roofs in the building
    /// shader; else footprints flat on the ground, unlit, in each building's colour.
    pub extruded: bool,
    /// Streets GL's (zoom 16) rather than OpenFreeMap's.
    pub sgl: bool,
    pub vertices: Vec<RealisticVertex>,
    /// Three indices into [`Self::vertices`] per triangle, building after building, each one's
    /// walls then its roof (until [`Self::inside_first`]).
    pub indices: Vec<u32>,
    /// How many of [`Self::indices`], from the first, are triangles that lie inside the tile
    /// ([`Self::inside_first`]): the shader need not cut them at its edge.
    pub inside: u32,
    /// What its shadows and foot shade are cast from (extruded tiles only): each polygon's
    /// [`cast_height`] (OpenFreeMap's: its drawn height).
    pub footprints: Footprints,
    /// Its pitched roofs and their gables (Streets GL's tiles; item R6, `rustradar_map`'s
    /// `layers::roofs`): triangles, three vertices each, drawn after the buildings through
    /// `vs_roof`.
    pub roofs: Vec<RealisticVertex>,
    /// Each building's first vertex of [`Self::vertices`] and its anchor (extruded tiles only, a
    /// building each of [`Self::footprints`]' polygons), and each pitched roof's of [`Self::roofs`]:
    /// where the realistic map's airport models' replace masks are read for it, so a tile building
    /// a model stands in for is left out whole (`rustradar_scene::airport_models::ReplaceMask`).
    pub anchors: Anchors,
    pub roof_anchors: Anchors,
}

/// Where each building's vertices start in a mesh (in order) and its anchor: the middle of its
/// outline's box, tile units.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Anchors {
    pub starts: Vec<u32>,
    pub at: Vec<[f32; 2]>,
}

/// An anchor in [`Anchors::per_vertex`]: none (a far tile's, or a vertex before any building's).
pub const NO_ANCHOR: [u16; 2] = [0, 0];
/// [`Anchors::per_vertex`]'s span: tile units from `ANCHOR_SPAN[0]` to `ANCHOR_SPAN[1]` (a
/// building's box reaches a little over its tile's edge) over 1 to 65 535.
pub const ANCHOR_SPAN: [f32; 2] = [-0.5, 1.5];

impl Anchors {
    /// A building whose vertices start at `start`, its outline `ring` (tile units; none: no
    /// anchor, NaN).
    pub fn push(&mut self, start: u32, ring: &[[f32; 2]]) {
        let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        for p in ring {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        self.starts.push(start);
        self.at.push(if lo[0] <= hi[0] { [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])] } else { [f32::NAN; 2] });
    }

    /// An anchor as the shader reads it (`Unorm16x2` over [`ANCHOR_SPAN`]; [`NO_ANCHOR`] for
    /// none).
    pub fn encode(at: [f32; 2]) -> [u16; 2] {
        if at.iter().any(|x| !x.is_finite()) {
            return NO_ANCHOR;
        }
        at.map(|x| ((x - ANCHOR_SPAN[0]) / (ANCHOR_SPAN[1] - ANCHOR_SPAN[0]) * 65535.0).round().clamp(1.0, 65535.0) as u16)
    }

    /// Each of a mesh's `vertices` vertices' anchor ([`Self::encode`]d; [`NO_ANCHOR`] before the
    /// first building's).
    pub fn per_vertex(&self, vertices: usize) -> Vec<[u16; 2]> {
        let mut out = vec![NO_ANCHOR; vertices];
        for (k, (&start, &at)) in self.starts.iter().zip(&self.at).enumerate() {
            let end = self.starts.get(k + 1).map_or(vertices, |&e| e as usize).min(vertices);
            out[(start as usize).min(end)..end].fill(Self::encode(at));
        }
        out
    }

    pub fn byte_size(&self) -> usize {
        size_of_val(self.starts.as_slice()) + size_of_val(self.at.as_slice())
    }
}

impl RealisticTile {
    /// Whether it draws nothing.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty() && self.roofs.is_empty()
    }

    /// Puts the triangles that lie inside the tile first ([`Self::inside`]), then those that cross
    /// its edge, each part in its order; those that lie outside it (the rest of a building on the
    /// edge, which the next tile draws) go. The west and south edges are this tile's, the other two
    /// the next ones' (`outside_tile` in `building.wgsl`).
    pub fn inside_first(&mut self) {
        let (mut inside, mut crossing) = (Vec::with_capacity(self.indices.len()), Vec::new());
        for t in self.indices.as_chunks::<3>().0 {
            let p = t.map(|i| self.vertices[i as usize].position);
            let beyond: [fn([f32; 3]) -> bool; 4] = [|p| p[0] < 0.0, |p| p[0] >= 1.0, |p| p[1] <= 0.0, |p| p[1] > 1.0];
            if beyond.iter().any(|b| p.iter().all(|&p| b(p))) {
                continue;
            }
            let crosses = beyond.iter().any(|b| p.iter().any(|&p| b(p)));
            if crosses { &mut crossing } else { &mut inside }.extend(t);
        }
        self.inside = inside.len() as u32;
        inside.extend(crossing);
        self.indices = inside;
    }

    /// The bytes it holds (for the tile cache's budget).
    pub fn byte_size(&self) -> usize {
        size_of_val(self.vertices.as_slice())
            + size_of_val(self.indices.as_slice())
            + self.footprints.byte_size()
            + size_of_val(self.roofs.as_slice())
            + self.anchors.byte_size()
            + self.roof_anchors.byte_size()
    }
}

/// One building of a realistic tile: what its look and shape are made from.
pub struct RealisticBuilding<'a> {
    /// Its polygon: rings closed, tile units (the outline first).
    pub rings: &'a [Vec<[f32; 2]>],
    /// Drawn height (deck's `elevations`, `f32`) and what its look is picked with (`f64`).
    pub height: f32,
    pub style_height: f64,
    /// What its shadow is cast from.
    pub cast_height: f32,
    pub colour: Option<&'a str>,
    pub look: BuildingLook,
    /// Its look's seed ([`style_seed`] of its outline as the tile gives it, before a far tile's
    /// is simplified).
    pub seed: i32,
    /// What the map says it is (Streets GL's `buildingType`; none from OpenFreeMap): how its
    /// windows are lit at night ([`window_kind`]).
    pub building_type: Option<&'a str>,
    /// Where its part starts, metres up: Streets GL's `minHeight`, or the roof of a bigger building
    /// of the tile it stands on (`Hosts`); 0 on the ground. Its walls still stand on the ground; no
    /// window is lit under it.
    pub min_height: f64,
}

/// Builds one realistic tile.
struct RealisticBuilder {
    /// Metres per tile unit at the tile's middle (math.gl's circumference, as deck's shader).
    metres_per_unit: f64,
    out: RealisticTile,
}

impl RealisticBuilder {
    fn new(tile: TileIndex, extruded: bool, sgl: bool) -> Self {
        let [_, lat] = tile_middle(tile);
        let metres_per_unit = crate::camera::MERCATOR_EARTH_CIRCUMFERENCE_M * (lat * PI / 180.0).cos() / 2f64.powi(tile.z as i32);
        RealisticBuilder { metres_per_unit, out: RealisticTile { extruded, sgl, ..Default::default() } }
    }

    fn building(&mut self, b: &RealisticBuilding<'_>) {
        let tint = building_style(b.seed, b.style_height, b.colour, b.look);
        let code = 255 - tint[3];
        let (facade, roof) = (code % FACADES, code / FACADES);
        let out = &mut self.out;
        let height = b.height;
        if out.extruded {
            out.anchors.push(out.vertices.len() as u32, b.rings.first().map_or(&[], Vec::as_slice));
            let f = &mut out.footprints;
            f.polygon_starts.push((f.positions.len() / 2) as u32);
            for ring in b.rings {
                f.ring_starts.push((f.positions.len() / 2) as u32);
                f.positions.extend(ring.iter().flatten());
            }
            f.heights.push(b.cast_height);
            if height > 0.0 {
                // whole storeys to the building (Streets GL's way): f32, as the shader worked it out
                let levels = (height / STOREY_M as f32 + 0.5).floor().max(1.0);
                // (the outline less its holes)
                let area = polygon_area(b.rings) * self.metres_per_unit * self.metres_per_unit;
                let kind = window_kind(b.building_type, area, f64::from(height), b.min_height, style_hash(b.seed, 8));
                let dark = if kind == WindowKind::Dark { STYLE_DARK } else { 0 };
                let windows = wall_windows(kind, b.seed);
                // a part on a roof: its storeys counted from its own foot (whole storeys, so its
                // façade is the same), none lit under it (`building.wgsl`: v under 0)
                let under = if b.min_height > 0.0 { (b.min_height / STOREY_M).round().min(f64::from(levels)) as f32 } else { 0.0 };
                for ring in b.rings {
                    // each wall's bays go on from the last one's round the ring (whole bays, so each
                    // façade is the same), so its windows at night are its own and not its
                    // neighbours' facing the same way
                    let mut from = 0.0f32;
                    for edge in ring.windows(2) {
                        let ([u0, v0], [u1, v1]) = (edge[0], edge[1]);
                        let (du, dv) = (u1 - u0, v1 - v0);
                        if du == 0.0 && dv == 0.0 {
                            continue;
                        }
                        // the wall's length, metres, and whole bays of windows to it
                        let length = (f64::from(du).hypot(f64::from(dv)) * self.metres_per_unit) as f32;
                        let bays = (length / BAY_M as f32 + 0.5).floor();
                        let across = if bays > 0.5 { bays } else { length / BAY_M as f32 };
                        let normal = [dv, du, 0.0];
                        let style = [facade, roof, windows, STYLE_WALL | if bays > 0.5 { STYLE_BAYS } else { 0 } | dark];
                        let base = out.vertices.len() as u32;
                        // deck's side of a counter-clockwise ring (`RING_WINDING_ORDER_CW` 0) runs
                        // from the edge's end back to its start (`pos` is the next vertex), so its
                        // `positions.x`, and the texture's u, grows from there: along
                        // `cross(up, normal)`, left to right seen from outside
                        let (top, end) = (levels - under, from + across);
                        for ([u, v, h], uv) in [
                            ([u1, v1, 0.0], [from, -under]),
                            ([u0, v0, 0.0], [end, -under]),
                            ([u0, v0, height], [end, top]),
                            ([u1, v1, height], [from, top]),
                        ] {
                            out.vertices.push(RealisticVertex { position: [u, v, h], normal, uv, tint, style });
                        }
                        out.indices.extend([0, 1, 2, 0, 2, 3].map(|k| base + k));
                        from += bays;
                    }
                }
            }
        }
        // the roof (flat tiles: the footprint on the ground), earcut's triangles of the polygon
        let top = if out.extruded { height } else { 0.0 };
        let mut positions = Vec::new();
        let mut holes = Vec::new();
        for (i, ring) in b.rings.iter().enumerate() {
            if i > 0 {
                holes.push(positions.len() / 2);
            }
            positions.extend(ring.iter().flat_map(|&[u, v]| [f64::from(u), f64::from(v)]));
        }
        let triangles = earcut(&positions, &holes, 2);
        if triangles.is_empty() {
            return;
        }
        let base = out.vertices.len() as u32;
        let style = [facade, roof, if out.extruded { ROOF_FACE } else { ROOF_WORLD }, 0];
        // its texture along the building's own walls, from its corner, in metres
        let metres = |[u, v]: [f32; 2]| DVec2::new(f64::from(u), -f64::from(v)) * self.metres_per_unit;
        let outline = &b.rings[0];
        // (not the straight cuts at a tile's edge)
        let cut = |a: [f32; 2], b: [f32; 2]| (0..2).any(|k| a[k] == b[k] && !(0.0..1.0).contains(&a[k]));
        let axis = walls_axis(outline.windows(2).filter(|e| !cut(e[0], e[1])).map(|e| metres(e[1]) - metres(e[0])));
        let along = |p: [f32; 2]| DVec2::new(metres(p).dot(axis), metres(p).dot(axis.perp()));
        let (lo, hi) = outline.iter().map(|&p| along(p)).fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(lo, hi), p| (lo.min(p), hi.max(p)));
        // (a pictured roof, parapets and plant: whole repeats of it to the building)
        let size = (hi - lo).max(DVec2::ONE);
        let fit = if roof >= FLAT1 { (size / ROOF_PLAN_M).round().max(DVec2::ONE) * ROOF_PLAN_M / size } else { DVec2::ONE };
        for ring in b.rings {
            for &[u, v] in ring {
                let uv = if out.extruded { ((along([u, v]) - lo) * fit).as_vec2().to_array() } else { [0.0; 2] };
                out.vertices.push(RealisticVertex { position: [u, v, top], normal: [0.0, 0.0, 1.0], uv, tint, style });
            }
        }
        out.indices.extend(triangles.into_iter().map(|i| base + i as u32));
    }
}

/// A realistic tile's building as read from its feature, before it is built.
enum Read<'a> {
    /// Streets GL's: its drawn height, what its shadow is cast from, the building and its properties.
    Sgl { height: f64, cast: f64, building: SglBuilding, properties: Properties },
    /// OpenFreeMap's: its height and colour.
    Plain { height: f64, colour: Option<&'a str> },
}

impl Read<'_> {
    fn height(&self) -> f64 {
        match self {
            Read::Sgl { height, .. } | Read::Plain { height, .. } => *height,
        }
    }
}

/// A tile's big buildings (from [`Hosts::MIN_AREA_M2`]), whose roofs a small one may stand on: the
/// map often draws a plant room, a skylight or a tower on a terminal or a podium as a building of
/// its own, from the ground, with no `minHeight`. Its walls inside the host are hidden; only their
/// top shows, and it lights no window under the host's roof ([`RealisticBuilding::min_height`]).
#[derive(Default)]
struct Hosts<'a> {
    hosts: Vec<Host<'a>>,
}

/// A big building of [`Hosts`].
struct Host<'a> {
    /// Its rings (the outline first), its outline's bounds (`[u0, v0, u1, v1]`), its height and
    /// area (m²).
    rings: &'a [Vec<[f32; 2]>],
    bounds: [f32; 4],
    height: f64,
    area: f64,
}

impl<'a> Hosts<'a> {
    const MIN_AREA_M2: f64 = 2000.0;

    fn of(polygons: impl Iterator<Item = (&'a Vec<Vec<[f32; 2]>>, f64)>, metres_per_unit: f64) -> Self {
        let mut hosts = Vec::new();
        for (rings, height) in polygons {
            let Some(outline) = rings.first() else { continue };
            let area = polygon_area(rings) * metres_per_unit * metres_per_unit;
            if area < Self::MIN_AREA_M2 || height <= 0.0 {
                continue;
            }
            let bounds = outline.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, &[u, v]| [b[0].min(u), b[1].min(v), b[2].max(u), b[3].max(v)]);
            hosts.push(Host { rings: rings.as_slice(), bounds, height, area });
        }
        Hosts { hosts }
    }

    /// The height a building of `rings` and `height` stands on: the highest roof (up to its own
    /// height) of a host at least four times its area that its outline's middle lies in; 0 on the
    /// ground.
    fn foot(&self, rings: &[Vec<[f32; 2]>], height: f64, metres_per_unit: f64) -> f64 {
        let Some(outline) = rings.first().filter(|r| r.len() > 1) else { return 0.0 };
        if self.hosts.is_empty() {
            return 0.0;
        }
        let area = polygon_area(rings) * metres_per_unit * metres_per_unit;
        let n = (outline.len() - 1) as f32;
        let [cu, cv] = outline[..outline.len() - 1].iter().fold([0.0f32; 2], |c, p| [c[0] + p[0] / n, c[1] + p[1] / n]);
        let mut foot = 0.0f64;
        for host in &self.hosts {
            let [u0, v0, u1, v1] = host.bounds;
            if host.area < 4.0 * area || cu < u0 || cu > u1 || cv < v0 || cv > v1 {
                continue;
            }
            if ring_contains(&host.rings[0], [cu, cv]) && !host.rings[1..].iter().any(|hole| ring_contains(hole, [cu, cv])) {
                foot = foot.max(host.height.min(height));
            }
        }
        foot
    }
}

/// A polygon's area (its outline less its holes), square tile units.
fn polygon_area(rings: &[Vec<[f32; 2]>]) -> f64 {
    rings.iter().enumerate().map(|(i, r)| if i == 0 { footprint_area(r) } else { -footprint_area(r) }).sum()
}

/// Whether the point `p` lies in the closed ring `ring` (even-odd).
fn ring_contains(ring: &[[f32; 2]], [x, y]: [f32; 2]) -> bool {
    let mut inside = false;
    for e in ring.windows(2) {
        let ([x0, y0], [x1, y1]) = (e[0], e[1]);
        if (y0 > y) != (y1 > y) && x < x0 + (x1 - x0) * (y - y0) / (y1 - y0) {
            inside = !inside;
        }
    }
    inside
}

/// The buildings of one tile of the realistic map (`bytes`, the tile as served, decompressed) at
/// `tile`: Streets GL's `buildings` at its zoom, else OpenFreeMap's `building`; extruded when its
/// zoom is at least `close_from_zoom` ([`CITY_CLOSE_ZOOM`]), flat otherwise. `cancelled` is asked
/// between features; once it says so the work stops.
pub fn tessellate_realistic(tile: TileIndex, bytes: &[u8], close_from_zoom: u32, cancelled: &dyn Fn() -> bool) -> Result<RealisticTile, Cancelled> {
    tessellate_realistic_with(tile, bytes, close_from_zoom, cancelled, &|_, _| {})
}

/// [`tessellate_realistic`], with each Streets GL building's properties handed to `adjust` before
/// they are read, with the building's place among its layer's features (item R6: Overture's
/// heights, `sglBuildingFetch`).
pub fn tessellate_realistic_with(
    tile: TileIndex,
    bytes: &[u8],
    close_from_zoom: u32,
    cancelled: &dyn Fn() -> bool,
    adjust: &dyn Fn(usize, &mut Properties),
) -> Result<RealisticTile, Cancelled> {
    let sgl = tile.z >= crate::streets_gl::SGL_ZOOM;
    let mut b = RealisticBuilder::new(tile, tile.z >= close_from_zoom, sgl);
    let name = if sgl { SGL_SOURCE_LAYER } else { SOURCE_LAYER };
    // (a launch pad's own model stands in for what is mapped on it)
    let pads: Vec<_> = crate::launch_pads::kept_clear(tile.z, tile.x, tile.y).collect();
    let on_pad = |rings: &[Vec<[f32; 2]>]| {
        let mut box_of = Anchors::default();
        box_of.push(0, rings.first().map_or(&[], Vec::as_slice));
        let [x, y] = box_of.at[0].map(f64::from);
        pads.iter().any(|(at, r)| (at[0] - x).hypot(at[1] - y) < *r)
    };
    for layer in mvt::layers_named(bytes, &[name]) {
        let heights = Heights::of(&layer);
        // every building of the layer first, so that each can be told whether it stands on
        // another's roof ([`Hosts`])
        let mut staged = Vec::new();
        for (index, feature) in layer.features().enumerate() {
            if cancelled() {
                return Err(Cancelled);
            }
            if feature.kind != GeomType::Polygon {
                continue;
            }
            let polygons = binary_polygons(&feature, layer.extent);
            let seeds: Vec<i32> = polygons.iter().map(|rings| style_seed(tile, rings)).collect();
            let polygons = simplified(tile, polygons);
            let read = if sgl {
                let mut p = feature.json_properties();
                p.insert("layerName".into(), serde_json::Value::from(SGL_SOURCE_LAYER));
                adjust(index, &mut p);
                let sgl = sgl_building(&p);
                let height = realistic_height(&p, &sgl);
                let cast = cast_height(&p, &sgl);
                Read::Sgl { height, cast, building: sgl, properties: p }
            } else {
                let colour = match feature.get("colour") {
                    Some(Value::Str(s)) => Some(*s),
                    _ => None,
                };
                Read::Plain { height: tile_building_height(tile, &feature, heights), colour }
            };
            staged.push((polygons, seeds, read));
        }
        let hosts = if b.out.extruded { Hosts::of(staged.iter().flat_map(|(polygons, _, read)| polygons.iter().map(|p| (p, read.height()))), b.metres_per_unit) } else { Hosts::default() };
        for (polygons, seeds, read) in &staged {
            if cancelled() {
                return Err(Cancelled);
            }
            for (rings, &seed) in polygons.iter().zip(seeds).filter(|(rings, _)| pads.is_empty() || !on_pad(rings)) {
                let foot = hosts.foot(rings, read.height(), b.metres_per_unit);
                let building = match read {
                    Read::Sgl { height, cast, building, properties } => RealisticBuilding {
                        rings,
                        height: *height as f32,
                        style_height: *height,
                        cast_height: *cast as f32,
                        colour: building.colour.as_deref(),
                        look: sgl_look(building),
                        seed,
                        building_type: properties.get("buildingType").and_then(serde_json::Value::as_str),
                        min_height: building.min_height.max(foot),
                    },
                    Read::Plain { height, colour } => RealisticBuilding {
                        rings,
                        height: *height as f32,
                        style_height: *height,
                        cast_height: *height as f32,
                        colour: *colour,
                        seed,
                        look: BuildingLook::default(),
                        building_type: None,
                        min_height: foot,
                    },
                };
                b.building(&building);
            }
        }
    }
    let f = &mut b.out.footprints;
    if b.out.extruded {
        f.polygon_starts.push((f.positions.len() / 2) as u32);
        f.ring_starts.push((f.positions.len() / 2) as u32);
    }
    Ok(b.out)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn stockholm(zoom: f64, pitch: f64) -> Viewport {
        let view = crate::camera::ViewState { latitude: 59.3293, longitude: 18.0686, zoom, pitch, bearing: 20.0, position: None };
        crate::camera::viewport_for(&view, [1000.0, 620.0])
    }

    /// The triangles inside a tile come first, then those over its edge; those outside go. A wall
    /// along an edge is one tile's alone: the west edge's stays, the east edge's goes.
    #[test]
    fn a_tile_s_triangles_inside_it_come_first() {
        let at = |x: f32, y: f32| RealisticVertex { position: [x, y, 0.0], ..bytemuck::Zeroable::zeroed() };
        let crossing = [at(0.9, 0.5), at(1.1, 0.5), at(0.9, 0.6)];
        let outside = [at(1.1, 0.5), at(1.2, 0.5), at(1.1, 0.6)];
        let inside = [at(0.1, 0.5), at(0.2, 0.5), at(0.1, 0.6)];
        let along = |x| [at(x, 0.1), at(x, 0.2), at(x, 0.1)];
        let mut tile = RealisticTile { vertices: [crossing, outside, inside, along(0.0), along(1.0)].concat(), indices: (0..15).collect(), ..Default::default() };
        tile.inside_first();
        assert_eq!((tile.inside, tile.indices), (6, vec![6, 7, 8, 9, 10, 11, 0, 1, 2]));
    }

    /// Under the clouds the buildings stand in full, whatever the zoom; above them they dissolve
    /// away smoothly, gone a tenth higher.
    #[test]
    fn buildings_stand_under_the_clouds_and_dissolve_above_them() {
        assert_eq!(presence(0.0), 1.0);
        assert_eq!(presence(CLOUD_HEIGHT_M), 1.0);
        assert_eq!(presence(BUILDINGS_GONE_M), 0.0);
        let mut last = 1.0;
        for step in 0..=100 {
            let p = presence(CLOUD_HEIGHT_M + f64::from(step) * 10.0);
            assert!(p <= last && last - p < 0.02, "{step}: {p} after {last}");
            last = p;
        }
        // by the camera's height, not the zoom: zoom 10 pitched 75° is under the clouds, zoom 11
        // looking straight down is not, nor is zoom 10 at all
        let height = |zoom, pitch| camera_height_m(&stockholm(zoom, pitch));
        assert!(height(10.0, 75.0) < CLOUD_HEIGHT_M, "{}", height(10.0, 75.0));
        assert!(height(11.0, 0.0) > CLOUD_HEIGHT_M, "{}", height(11.0, 0.0));
        assert_eq!(lod_for(&plain_lod(), &stockholm(10.0, 0.0)), None);
        assert!(view_tiles(&plain_lod(), &stockholm(10.0, 0.0)).is_empty());
    }

    /// Far views on the globe (zoom ≤ 12) take OpenFreeMap's zoom-13 blocks out to their reach,
    /// within the tile budget; the reach grows with the camera's distance, the old 25 km close in.
    #[test]
    fn far_views_take_zoom_13_tiles_out_to_their_reach_within_the_budget() {
        for (zoom, pitch, at_least) in [(10.0, 75.0, 200), (11.0, 60.0, 60), (12.0, 0.0, 15), (12.0, 60.0, 50)] {
            let viewport = stockholm(zoom, pitch);
            assert!(viewport.is_globe());
            let tiles = view_tiles(&plain_lod(), &viewport);
            assert!(tiles.len() >= at_least && tiles.len() <= MAX_TILES, "zoom {zoom} pitch {pitch}: {}", tiles.len());
            assert!(zoom >= 12.0 || tiles.iter().all(|t| t.z == 13), "{tiles:?}");
            let reach = reach_m(&viewport);
            assert!(tiles.iter().all(|&t| tile_distance_m(&viewport, t, [0.0; 2]) <= reach));
        }
        assert_eq!(reach_m(&stockholm(14.0, 60.0)), NEAR_REACH_M);
        assert_eq!(reach_m(&stockholm(9.0, 75.0)), FAR_REACH_M);
        // close in, as before: zoom 14 near, 13 farther
        let near = view_tiles(&plain_lod(), &stockholm(14.0, 60.0));
        assert!(near.iter().any(|t| t.z == 14) && near.iter().any(|t| t.z == 13), "{near:?}");
        // the budget keeps the nearest
        let viewport = stockholm(10.0, 75.0);
        let mut tiles = view_tiles(&plain_lod(), &viewport);
        let farthest = tiles.iter().map(|&t| tile_distance_m(&viewport, t, [0.0; 2])).fold(0.0, f64::max);
        keep_nearest(&viewport, &mut tiles, 50);
        assert_eq!(tiles.len(), 50);
        assert!(tiles.iter().all(|&t| tile_distance_m(&viewport, t, [0.0; 2]) < farthest));
    }

    /// A tile thins away over the last part of the reach (no pop where it leaves), and its shadows
    /// well before.
    #[test]
    fn tiles_thin_away_towards_the_edge_of_the_reach() {
        assert_eq!(edge_presence(0.0, 30_000.0), 1.0);
        assert_eq!(edge_presence(30_000.0 * (1.0 - EDGE_FADE), 30_000.0), 1.0);
        assert!((edge_presence(30_000.0 * (1.0 - EDGE_FADE / 2.0), 30_000.0) - 0.5).abs() < 1e-9);
        assert_eq!(edge_presence(30_000.0, 30_000.0), 0.0);
        let viewport = stockholm(11.0, 60.0);
        for tile in view_tiles(&plain_lod(), &viewport) {
            let (stands, shadows) = (tile_presence(&viewport, tile), shadow_presence(&viewport, tile));
            assert!((0.0..=1.0).contains(&stands) && shadows <= stands, "{tile:?}: {stands} {shadows}");
        }
    }

    /// A far tile's outlines are simplified within `FAR_SIMPLIFY_M`: fewer points, closed, none
    /// more than the tolerance off; a near tile's are as OpenFreeMap gives them.
    #[test]
    fn far_tiles_outlines_are_simplified_within_two_metres() {
        let (far, near) = (TileIndex { z: 13, x: 4507, y: 2409 }, TileIndex { z: 14, x: 9014, y: 4818 });
        let count = |tile: TileIndex, simplified: bool| {
            let bytes = fixture(tile.z, tile.x, tile.y);
            let mut points = 0;
            for layer in mvt::layers_named(&bytes, &[SOURCE_LAYER]) {
                for feature in layer.features().filter(|f| f.kind == GeomType::Polygon) {
                    let polygons = if simplified { far_polygons(tile, &feature, layer.extent) } else { binary_polygons(&feature, layer.extent) };
                    for ring in polygons.iter().flatten() {
                        assert!(ring.len() >= 4 && ring.first() == ring.last());
                        points += ring.len();
                    }
                }
            }
            points
        };
        assert!(count(far, true) * 10 < count(far, false) * 9, "{} of {}", count(far, true), count(far, false));
        assert_eq!(count(near, true), count(near, false));
        // a square with a kink of a metre in one side loses the kink, keeps its corners
        let unit = 1.0 / 2500.0;
        let ring = vec![[0.0, 0.0], [0.5, unit as f32], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]];
        assert_eq!(simplify_closed(&ring, 2.0 * unit as f32), vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]);
    }

    fn fixture(z: u32, x: u32, y: u32) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../map/tests/data/tiles/openfreemap/{z}/{x}/{y}.pbf"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// A tile of one layer named `name`, features of `(properties, rings)` with integer
    /// coordinates (extent 4096): a minimal MVT encoder for the tests.
    /// A test feature: its properties and its rings.
    type TestFeature<'a> = (&'a [(&'a str, Value<'a>)], &'a [&'a [(i64, i64)]]);

    fn mvt_tile(name: &str, features: &[TestFeature<'_>]) -> Vec<u8> {
        fn varint(out: &mut Vec<u8>, mut v: u64) {
            loop {
                let byte = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(byte);
                    return;
                }
                out.push(byte | 0x80);
            }
        }
        fn field(out: &mut Vec<u8>, number: u64, bytes: &[u8]) {
            varint(out, (number << 3) | 2);
            varint(out, bytes.len() as u64);
            out.extend_from_slice(bytes);
        }
        let zigzag = |v: i64| ((v << 1) ^ (v >> 63)) as u64;
        let mut keys: Vec<&str> = Vec::new();
        let mut values: Vec<Vec<u8>> = Vec::new();
        let mut layer = Vec::new();
        field(&mut layer, 1, name.as_bytes());
        for (properties, rings) in features {
            let mut tags = Vec::new();
            for (key, value) in properties.iter() {
                let k = keys.iter().position(|k| k == key).unwrap_or_else(|| {
                    keys.push(key);
                    keys.len() - 1
                });
                let mut encoded = Vec::new();
                match *value {
                    Value::Str(s) => field(&mut encoded, 1, s.as_bytes()),
                    Value::Num(n) => {
                        varint(&mut encoded, (3 << 3) | 1);
                        encoded.extend_from_slice(&n.to_le_bytes());
                    }
                    Value::Bool(b) => {
                        varint(&mut encoded, 7 << 3);
                        varint(&mut encoded, u64::from(b));
                    }
                }
                values.push(encoded);
                varint(&mut tags, k as u64);
                varint(&mut tags, (values.len() - 1) as u64);
            }
            let mut geometry = Vec::new();
            let (mut x, mut y) = (0, 0);
            for ring in rings.iter() {
                varint(&mut geometry, (1 << 3) | 1);
                varint(&mut geometry, zigzag(ring[0].0 - x));
                varint(&mut geometry, zigzag(ring[0].1 - y));
                (x, y) = ring[0];
                varint(&mut geometry, ((ring.len() as u64 - 1) << 3) | 2);
                for &(px, py) in &ring[1..] {
                    varint(&mut geometry, zigzag(px - x));
                    varint(&mut geometry, zigzag(py - y));
                    (x, y) = (px, py);
                }
                varint(&mut geometry, (1 << 3) | 7);
            }
            let mut feature = Vec::new();
            field(&mut feature, 2, &tags);
            varint(&mut feature, 3 << 3);
            varint(&mut feature, 3);
            field(&mut feature, 4, &geometry);
            field(&mut layer, 2, &feature);
        }
        for key in keys {
            field(&mut layer, 3, key.as_bytes());
        }
        for value in values {
            field(&mut layer, 4, &value);
        }
        varint(&mut layer, 15 << 3);
        varint(&mut layer, 2);
        let mut tile = Vec::new();
        field(&mut tile, 3, &layer);
        tile
    }

    /// A square building 1024 units (a quarter of the tile) across, from `(1024, 1024)`, its outline
    /// counter-clockwise in the tile's numbers (an MVT outline: a positive area by the surveyor's
    /// formula with y down).
    const SQUARE: [(i64, i64); 4] = [(1024, 1024), (2048, 1024), (2048, 2048), (1024, 2048)];

    const Z14: TileIndex = TileIndex { x: 9014, y: 4818, z: 14 };

    #[test]
    fn heights_are_read_as_decks_binary_tiles_read_them() {
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let tile = mvt_tile(
            "building",
            &[
                (&[("render_height", Value::Num(21.5))], square),
                (&[("render_height", Value::Num(30.0)), ("hide_3d", Value::Bool(true))], square),
                // no render_height in a tile whose others have it as a number: 0, not 6
                (&[("colour", Value::Str("#aabbcc"))], square),
            ],
        );
        let layer = mvt::layer(&tile, "building").expect("the layer");
        let heights = Heights::of(&layer);
        assert!(heights.numeric_height);
        let got: Vec<f64> = layer.features().map(|f| building_height(&f, heights)).collect();
        assert_eq!(got, [21.5, 0.0, 0.0]);
        // with no numeric render_height anywhere, `?? 6`; a string is read as Number reads it
        let tile = mvt_tile("building", &[(&[], square), (&[("render_height", Value::Str(" 12.5 "))], square)]);
        let layer = mvt::layer(&tile, "building").expect("the layer");
        let heights = Heights::of(&layer);
        assert!(!heights.numeric_height);
        let got: Vec<f64> = layer.features().map(|f| building_height(&f, heights)).collect();
        assert_eq!(got, [DEFAULT_HEIGHT_M, 12.5]);
    }

    #[test]
    fn an_extruded_square_has_four_walls_facing_out_and_a_roof_at_its_height() {
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let tile = mvt_tile("building", &[(&[("render_height", Value::Num(20.0))], square)]);
        let out = tessellate(Z14, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        assert!(out.extruded);
        // four walls of four vertices, the roof's five (the ring closed)
        assert_eq!(out.vertices.len(), 4 * 4 + 5);
        assert_eq!(out.indices.len(), 4 * 6 + 2 * 3);
        let walls = &out.vertices[..16];
        // each wall's normal points away from the square's middle (0.375, 0.375), east and north
        for wall in walls.chunks(4) {
            let mid = [(wall[0].position[0] + wall[1].position[0]) / 2.0, (wall[0].position[1] + wall[1].position[1]) / 2.0];
            let out_east = mid[0] - 0.375;
            let out_north = -(mid[1] - 0.375);
            let n = wall[0].normal;
            assert!(n[0] * out_east + n[1] * out_north > 0.0, "{wall:?}");
            assert_eq!(n[2], 0.0);
            assert!(wall.iter().all(|v| v.normal == n));
            assert_eq!(wall.iter().map(|v| v.position[2]).collect::<Vec<_>>(), [0.0, 0.0, 20.0, 20.0]);
        }
        let roof = &out.vertices[16..];
        assert!(roof.iter().all(|v| v.position[2] == 20.0 && v.normal == [0.0, 0.0, 1.0]));
        // the roof's two triangles cover the square
        let area: f32 = out.indices[24..]
            .chunks(3)
            .map(|t| {
                let p = |k: usize| out.vertices[t[k] as usize].position;
                let (a, b, c) = (p(0), p(1), p(2));
                ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() / 2.0
            })
            .sum();
        assert!((area - 0.0625).abs() < 1e-6, "{area}");
        // its footprint, for the shadows: one polygon of one closed ring, 20 m
        assert_eq!(out.footprints.heights, [20.0]);
        assert_eq!(out.footprints.polygon_starts, [0, 5]);
        assert_eq!(out.footprints.ring_starts, [0, 5]);
        assert_eq!(out.footprints.positions.len(), 10);
        assert_eq!(out.footprints.positions[..2], out.footprints.positions[8..]);
    }

    #[test]
    fn a_far_tile_stands_and_casts_shadows_as_a_near_one() {
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let tile = mvt_tile("building", &[(&[("render_height", Value::Num(20.0))], square)]);
        let far = TileIndex { x: 4507, y: 2409, z: 13 };
        let out = tessellate(far, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        assert!(out.extruded);
        // four walls of four vertices, and the roof's five at the height
        assert_eq!(out.vertices.len(), 4 * 4 + 5);
        assert!(out.vertices.iter().filter(|v| v.normal == [0.0, 0.0, 1.0]).all(|v| v.position[2] == 20.0));
        assert_eq!(out.footprints.len(), 1);
        assert!(tile_shadows(far, &out.footprints, [0.5, 0.0, 0.5]).is_some());
        // a coarser tile than any level (tests only) still lies flat
        let flat = tessellate(far, &tile, 14, &|| false).expect("not cancelled");
        assert!(!flat.extruded && flat.vertices.iter().all(|v| v.position[2] == 0.0));
    }

    #[test]
    fn a_hole_s_walls_face_into_it_and_rings_of_no_area_are_dropped() {
        // an outline, a hole in it, and a ring of no area
        let hole: &[(i64, i64)] = &[(1280, 1280), (1280, 1792), (1792, 1792), (1792, 1280)];
        let flat: &[(i64, i64)] = &[(100, 100), (200, 100), (300, 100)];
        let rings: &[&[(i64, i64)]] = &[&SQUARE, hole, flat];
        let tile = mvt_tile("building", &[(&[("render_height", Value::Num(10.0))], rings)]);
        let layer = mvt::layer(&tile, "building").expect("the layer");
        let feature = layer.features().next().expect("a feature");
        let polygons = binary_polygons(&feature, layer.extent);
        assert_eq!(polygons.len(), 1);
        assert_eq!(polygons[0].len(), 2, "the outline and its hole");
        let out = tessellate(Z14, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        // the hole's walls: normals toward the hole's middle (0.375, 0.375)
        let hole_walls = &out.vertices[16..32];
        for wall in hole_walls.chunks(4) {
            let mid = [(wall[0].position[0] + wall[1].position[0]) / 2.0, (wall[0].position[1] + wall[1].position[1]) / 2.0];
            let (to_east, to_north) = (0.375 - mid[0], -(0.375 - mid[1]));
            let n = wall[0].normal;
            assert!(n[0] * to_east + n[1] * to_north > 0.0, "{wall:?}");
        }
        // the roof covers the ring between them: 0.0625 − 0.015625
        let roof_indices = &out.indices[8 * 6..];
        let area: f32 = roof_indices
            .chunks(3)
            .map(|t| {
                let p = |k: usize| out.vertices[t[k] as usize].position;
                let (a, b, c) = (p(0), p(1), p(2));
                ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() / 2.0
            })
            .sum();
        assert!((area - 0.046875).abs() < 1e-6, "{area}");
        assert_eq!(out.footprints.ring_starts, [0, 5, 10]);
    }

    #[test]
    fn shadows_fall_away_from_the_sun_and_fade_with_it() {
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let tile = mvt_tile("building", &[(&[("render_height", Value::Num(20.0))], square)]);
        let out = tessellate(Z14, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        let [lon, lat] = tile_middle(Z14);
        // the sun in the south-east at 30°: from the Earth's centre, by turning back `local_sun`
        let to_sun_at = |east: f64, north: f64, up: f64| {
            let (sl, cl) = (lat.to_radians().sin(), lat.to_radians().cos());
            let (so, co) = (lon.to_radians().sin(), lon.to_radians().cos());
            [-so * east - sl * co * north + cl * co * up, co * east - sl * so * north + cl * so * up, cl * north + sl * up]
        };
        let alt = 30f64.to_radians();
        let az = 135f64.to_radians();
        let sun = to_sun_at(alt.cos() * az.sin(), alt.cos() * az.cos(), alt.sin());
        let shadows = tile_shadows(Z14, &out.footprints, sun).expect("shadows");
        assert!((shadows.alpha - BUILDING_SHADOW_ALPHA).abs() < 1e-12, "full sun: {}", shadows.alpha);
        // two walls (north and west) cast, toward the north-west: x smaller, y smaller (v south)
        assert_eq!(shadows.indices.len(), 12);
        let tile_metres = (EARTH_CIRCUMFERENCE * lat.to_radians().cos()) / 2f64.powi(14);
        let reach = 20.0 / alt.tan() / tile_metres;
        let min_x = shadows.positions.chunks(2).map(|p| f64::from(p[0])).fold(f64::INFINITY, f64::min);
        let min_y = shadows.positions.chunks(2).map(|p| f64::from(p[1])).fold(f64::INFINITY, f64::min);
        let along = reach * 45f64.to_radians().sin();
        assert!((min_x - (0.25 - along)).abs() < 1e-5, "{min_x} against {}", 0.25 - along);
        assert!((min_y - (0.25 - along)).abs() < 1e-5, "{min_y}");
        assert_eq!(shadow_color(shadows.alpha, SHADOW_STRENGTH), [4, 8, 16, 89]);
        // at 3° the alpha is halved; under the horizon, none
        let low = 3f64.to_radians();
        let sun = to_sun_at(low.cos() * az.sin(), low.cos() * az.cos(), low.sin());
        let half = tile_shadows(Z14, &out.footprints, sun).expect("a pale shadow");
        assert!((half.alpha - BUILDING_SHADOW_ALPHA / 2.0).abs() < 1e-9, "{}", half.alpha);
        let below = to_sun_at(az.sin(), az.cos(), -0.1);
        assert_eq!(tile_shadows(Z14, &out.footprints, below), None);
        // just over the horizon the alpha is under SHADOW_MIN_ALPHA: none
        let grazing = 0.5f64.to_radians();
        let sun = to_sun_at(grazing.cos() * az.sin(), grazing.cos() * az.cos(), grazing.sin());
        assert_eq!(tile_shadows(Z14, &out.footprints, sun), None);
    }

    #[test]
    fn the_shadow_sun_is_held_for_a_quarter_of_a_degree() {
        let mut sun = ShadowSun::default();
        let t0 = 1_782_036_000_000.0;
        let first = sun.at(t0);
        assert_eq!(first, sun_direction(t0));
        // the sun turns 0.25° of longitude a minute, at midsummer 0.25° · cos 23.4° = 0.23° on
        // the sky: held a minute, moved 75 s on (0.29°)
        assert_eq!(sun.at(t0 + 61_000.0), first);
        let moved = sun.at(t0 + 75_000.0);
        assert_ne!(moved, first);
        assert_eq!(moved, sun_direction(t0 + 75_000.0));
        // and held again from there
        assert_eq!(sun.at(t0 + 90_000.0), moved);
        assert_eq!(sun.held(), Some(moved));
    }

    /// The fixtures' tiles of V5 (Stockholm city) and V4 (Arlanda): z14 and z13 tiles have walls,
    /// roofs and footprints; a tile with no buildings gives nothing; a
    /// cancelled job stops.
    #[test]
    fn fixture_tiles_tessellate() {
        let close = TileIndex { x: 9014, y: 4818, z: 14 };
        let out = tessellate(close, &fixture(14, 9014, 4818), CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        let buildings = out.footprints.len();
        let walls = out.vertices.iter().filter(|v| v.normal[2] == 0.0).count() / 4;
        eprintln!("14/9014/4818: {buildings} buildings, {walls} walls, {} vertices, {} indices, {} bytes", out.vertices.len(), out.indices.len(), out.byte_size());
        assert!(buildings > 500, "{buildings}");
        assert!(walls > 4 * buildings);
        let tallest = out.footprints.heights.iter().copied().fold(0.0, f32::max);
        assert!(tallest > 20.0, "{tallest}");
        // every roof vertex is at its building's height, every wall vertex on the ground or there
        assert!(out.vertices.iter().all(|v| v.position[2] >= 0.0 && v.position[2] <= tallest));
        let far = TileIndex { x: 4507, y: 2409, z: 13 };
        let far = tessellate(far, &fixture(13, 4507, 2409), CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        assert!(far.extruded && !far.footprints.is_empty());
        assert!(far.vertices.iter().any(|v| f64::from(v.position[2]) == MERGED_HEIGHT_M));
        assert!(tessellate(close, &[], CITY_CLOSE_ZOOM, &|| false).expect("not cancelled").is_empty());
        assert_eq!(tessellate(close, &fixture(14, 9014, 4818), CITY_CLOSE_ZOOM, &|| true), Err(Cancelled));
    }

    #[test]
    fn the_lod_and_the_constants_are_today_s() {
        assert_eq!(city_lod(), Lod { levels: vec![13, 14, 16], bias: 0.5, max_distance: 25_000.0 });
        assert!((1.0 - shadow_sun_step() - 9.519e-6).abs() < 1e-9, "{}", shadow_sun_step());
        assert_eq!(size_of::<BuildingVertex>(), 24);
        assert_eq!(string_to_number("0x10"), 16.0);
        assert!(string_to_number("12 m").is_nan());
    }

    // ---- the realistic map's buildings (R4) ----

    /// `buildingStyle` and `roofColour` as `realistic.ts` picks them (run under bun), in the port's
    /// own muted palette (its colours, no longer the TypeScript's; the picks are): seeds over the
    /// whole 32-bit range, heights each side of the thresholds, colours mapped as
    /// `#rrggbb` (either case) or by name (either case), unknown ones, mapped façades and roofs.
    #[test]
    fn building_style_is_today_s() {
        let look = |facade: Option<u8>, roof: Option<u8>| BuildingLook { facade, roof };
        /// Seed, height, colour, mapped look, and today's RGBA.
        type Case<'a> = (i32, f64, Option<&'a str>, BuildingLook, [u8; 4]);
        let cases: [Case<'_>; 10] = [
            (0, 0.0, None, look(None, None), [228, 226, 218, 237]),
            (123_456_789, 5.0, None, look(None, None), [196, 176, 134, 237]),
            (-987_654_321, 35.0, None, look(None, None), [179, 189, 195, 251]),
            (42, 12.5, Some("#aabbcc"), look(None, None), [178, 185, 191, 228]),
            (7, 8.0, Some("Red"), look(None, None), [144, 103, 97, 245]),
            (99, 40.0, Some("white"), look(Some(1), None), [229, 228, 226, 229]),
            (1000, 20.0, Some("nonsense"), look(None, Some(6)), [214, 210, 202, 223]),
            (-1, 3.0, None, look(Some(0), Some(3)), [199, 199, 195, 240]),
            (i32::MAX, 31.0, None, look(None, None), [181, 191, 197, 226]),
            (i32::MIN, 9.0, Some("#ABCDEF"), look(None, None), [184, 198, 212, 239]),
        ];
        for (seed, height, colour, look, today) in cases {
            assert_eq!(building_style(seed, height, colour, look), today, "{seed} {height} {colour:?} {look:?}");
        }
        for (seed, height, today) in [(0, 0.0, [140, 107, 95]), (5, 5.0, [126, 127, 133]), (77, 20.0, [139, 139, 139]), (-12_345, 9.9, [64, 64, 64]), (31_337, 50.0, [64, 64, 64])] {
            assert_eq!(roof_colour(seed, height), today, "{seed} {height}");
        }
        // the shader's decoding of the alpha gives back the façade and the roof
        let [_, _, _, a] = building_style(0, 0.0, None, look(Some(GLASS), Some(FLAT3)));
        assert_eq!(((255 - a) % FACADES, (255 - a) / FACADES), (GLASS, FLAT3));
    }

    /// Each building of four fixture tiles (two of Streets GL's at V5, OpenFreeMap's zoom-14 tile
    /// under V5's centre and a zoom-13 one) as today's app styles it: its vertex count, seed,
    /// height (`f32`, in mm) and RGBA, as `building-layer.ts`'s `styleAt` and `buildingHeight` give
    /// them over loaders.gl's binary tiles under bun (the colours in the port's own muted palette), as
    /// an FNV-1a digest of the lot (with the first rows spelled out).
    #[test]
    fn fixture_buildings_look_as_today_s() {
        fn sgl_fixture(z: u32, x: u32, y: u32) -> Vec<u8> {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../map/tests/data/tiles/streets-gl/{z}/{x}/{y}.pbf"));
            std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        }
        /// `[vertices, seed, height mm, r, g, b, a]` of each building, as the TypeScript lists them.
        fn rows(tile: TileIndex, bytes: &[u8]) -> Vec<[i64; 7]> {
            let sgl = tile.z >= crate::streets_gl::SGL_ZOOM;
            let mut out = Vec::new();
            for layer in mvt::layers_named(bytes, &[if sgl { SGL_SOURCE_LAYER } else { SOURCE_LAYER }]) {
                let heights = Heights::of(&layer);
                for feature in layer.features().filter(|f| f.kind == GeomType::Polygon) {
                    let (height, colour, look) = if sgl {
                        let mut p = feature.json_properties();
                        p.insert("layerName".into(), serde_json::Value::from(SGL_SOURCE_LAYER));
                        let b = sgl_building(&p);
                        (realistic_height(&p, &b), b.colour.clone(), sgl_look(&b))
                    } else {
                        let colour = match feature.get("colour") {
                            Some(Value::Str(s)) => Some((*s).to_owned()),
                            _ => None,
                        };
                        (tile_building_height(tile, &feature, heights), colour, BuildingLook::default())
                    };
                    for rings in binary_polygons(&feature, layer.extent) {
                        let seed = style_seed(tile, &rings);
                        let [r, g, b, a] = building_style(seed, height, colour.as_deref(), look);
                        let n = rings.iter().map(Vec::len).sum::<usize>();
                        let mm = js_round(f64::from(height as f32) * 1000.0) as i64;
                        out.push([n as i64, i64::from(seed), mm, i64::from(r), i64::from(g), i64::from(b), i64::from(a)]);
                    }
                }
            }
            out
        }
        fn fnv(rows: &[[i64; 7]]) -> u32 {
            let mut h: u32 = 0x811c_9dc5;
            for &v in rows.iter().flatten() {
                for byte in (v as u32).to_le_bytes() {
                    h ^= u32::from(byte);
                    h = h.wrapping_mul(0x0100_0193);
                }
            }
            h
        }
        let today: [(TileIndex, usize, u32, [[i64; 7]; 3]); 4] = [
            (
                TileIndex { x: 36057, y: 19267, z: 16 },
                38,
                0x623c_87a5,
                [[14, -226_391_345, 12000, 133, 97, 85, 229], [28, -1_847_315_158, 73000, 133, 75, 75, 239], [28, 1_106_534_311, 16000, 193, 191, 187, 253]],
            ),
            (
                TileIndex { x: 36056, y: 19269, z: 16 },
                23,
                0x3219_c43d,
                [[53, -1_076_731_213, 4000, 212, 200, 188, 240], [82, -893_807_872, 4000, 204, 194, 174, 240], [23, 1_892_200_301, 4000, 205, 201, 193, 233]],
            ),
            (
                TileIndex { x: 9014, y: 4818, z: 14 },
                1106,
                0x9ca6_738c,
                [[5, 1_969_432_688, 0, 177, 161, 141, 239], [5, -183_671_296, 2000, 121, 91, 81, 239], [5, -1_072_268_540, 3000, 211, 201, 181, 240]],
            ),
            (
                TileIndex { x: 4507, y: 2409, z: 13 },
                489,
                0x3b23_6c4b,
                [[6, -418_412_049, 12000, 210, 200, 180, 255], [6, 1_371_270_478, 12000, 226, 222, 212, 250], [10, -1_885_692_243, 12000, 137, 101, 89, 224]],
            ),
        ];
        for (tile, count, digest, first) in today {
            let bytes = if tile.z == 16 { sgl_fixture(tile.z, tile.x, tile.y) } else { fixture(tile.z, tile.x, tile.y) };
            let got = rows(tile, &bytes);
            assert_eq!(got.len(), count, "{tile:?}");
            assert_eq!(got[..3], first, "{tile:?}");
            assert_eq!(fnv(&got), digest, "{tile:?}: {got:?}");
            // the tile's vertices carry those colours
            let out = tessellate_realistic(tile, &bytes, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
            assert_eq!(out.sgl, tile.z == 16);
            assert_eq!(out.extruded, tile.z >= CITY_CLOSE_ZOOM);
            let tints: std::collections::HashSet<[u8; 4]> = got.iter().map(|r| [r[3], r[4], r[5], r[6]].map(|c| c as u8)).collect();
            assert!(out.vertices.iter().all(|v| tints.contains(&v.tint)), "{tile:?}");
            assert_eq!(out.footprints.len(), if out.extruded { count } else { 0 });
        }
    }

    /// A wall is a quad from the ground to the height with whole 4 m bays along it and whole
    /// 3.3 m storeys up it (`rbuildInject`'s vertex part), its normal out of the outline; a wall
    /// under 2 m has no bay, its plain texture `length / 4` across; the roof lies flat at the
    /// height, its texture on the world's (`rl_t`). Each vertex carries the building's RGBA and its
    /// façade and roof.
    #[test]
    fn big_low_boxes_are_dark_at_night() {
        // (which kinds are dark: `night_windows`' tests.) The plain tests' square (some 600 m a
        // side) 12 m high is a big low box, dark; 20 m high a big block (a terminal's hall at an
        // aerodrome, an office elsewhere: since the lit-windows rework's review); each wall carries
        // its kind and five bits of its building's seed
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let style = |h: f64| {
            let tile = mvt_tile("building", &[(&[("render_height", Value::Num(h))], square)]);
            let v = tessellate_realistic(Z14, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled").vertices[0];
            (v.style[2] & night_windows::KIND_BITS, v.style[3])
        };
        assert_eq!(style(12.0), (WindowKind::Dark as u8, STYLE_WALL | STYLE_BAYS | STYLE_DARK));
        assert_eq!(style(20.0), (WindowKind::Block as u8, STYLE_WALL | STYLE_BAYS));
        assert_eq!(WindowKind::from_code(wall_windows(WindowKind::Office, 12345)), WindowKind::Office);
        let seeds: std::collections::HashSet<u8> = (0..200).map(|s| wall_windows(WindowKind::Residential, s) >> night_windows::SEED_SHIFT).collect();
        assert!(seeds.len() > 25, "{}", seeds.len());
        assert_eq!(footprint_area(&[[0.0, 0.0], [2.0, 0.0], [2.0, 3.0], [0.0, 3.0], [0.0, 0.0]]), 6.0);
    }

    /// Each building of an extruded tile has its anchor (the middle of its outline's box) on all
    /// its vertices, one a footprint; a footprint dropped leaves the others as they were.
    #[test]
    fn each_building_has_its_anchor_and_its_footprint() {
        let sliver: &[(i64, i64)] = &[(3000, 3000), (3005, 3000), (3005, 3400), (3000, 3400)];
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let thin: &[&[(i64, i64)]] = &[sliver];
        let tile = mvt_tile("building", &[(&[("render_height", Value::Num(20.0))], square), (&[("render_height", Value::Num(2.0))], thin)]);
        let out = tessellate_realistic(Z14, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        assert_eq!(out.anchors.starts.len(), 2);
        assert_eq!(out.anchors.at.len(), out.footprints.len());
        let per = out.anchors.per_vertex(out.vertices.len());
        let decode = |a: [u16; 2]| a.map(|x| ANCHOR_SPAN[0] + f32::from(x) / 65535.0 * (ANCHOR_SPAN[1] - ANCHOR_SPAN[0]));
        let start = out.anchors.starts[1] as usize;
        assert!(per[..start].iter().all(|&a| a == per[0]));
        assert!(per[start..].iter().all(|&a| a == per[start]) && per[0] != per[start]);
        // (the square's middle at 0.375, 0.375; the sliver's at 3002.5, 3200 of 4096)
        for (a, want) in [(decode(per[0]), [0.375, 0.375]), (decode(per[start]), [3002.5 / 4096.0, 3200.0 / 4096.0])] {
            assert!((a[0] - want[0]).abs() < 1e-4 && (a[1] - want[1]).abs() < 1e-4, "{a:?} {want:?}");
        }
        assert_eq!(Anchors::encode([f32::NAN; 2]), NO_ANCHOR);
        assert_ne!(Anchors::encode([-3.0, 7.0]), NO_ANCHOR);
        // the square's footprint dropped: the sliver's left as it was
        let kept = out.footprints.without(&[true, false]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept.heights, [out.footprints.heights[1]]);
        let second = out.footprints.polygon_starts[1] as usize..out.footprints.polygon_starts[2] as usize;
        assert_eq!(kept.positions, out.footprints.positions[2 * second.start..2 * second.end]);
        assert_eq!(out.footprints.without(&[false, false]), out.footprints);
    }

    #[test]
    fn a_realistic_wall_has_whole_bays_and_storeys() {
        // the square of the plain tests, and a sliver 1.5 m wide in the same tile
        let sliver: &[(i64, i64)] = &[(3000, 3000), (3005, 3000), (3005, 3400), (3000, 3400)];
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let thin: &[&[(i64, i64)]] = &[sliver];
        let tile = mvt_tile("building", &[(&[("render_height", Value::Num(20.0))], square), (&[("render_height", Value::Num(2.0))], thin)]);
        let out = tessellate_realistic(Z14, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        assert!(out.extruded && !out.sgl);
        let [_, lat] = tile_middle(Z14);
        let metres_per_unit = crate::camera::MERCATOR_EARTH_CIRCUMFERENCE_M * lat.to_radians().cos() / 2f64.powi(14);
        let side = 0.25 * metres_per_unit;
        let bays = (side / BAY_M).round() as f32;
        let levels = (20.0f64 / STOREY_M).round() as f32;
        eprintln!("a side of {side:.1} m: {bays} bays, {levels} storeys");
        let walls = &out.vertices[..16];
        let tint = walls[0].tint;
        for (i, wall) in walls.chunks(4).enumerate() {
            // (each wall's bays going on from the last one's round the ring)
            let from = i as f32 * bays;
            assert_eq!(wall.iter().map(|v| v.uv).collect::<Vec<_>>(), [[from, 0.0], [from + bays, 0.0], [from + bays, levels], [from, levels]]);
            assert_eq!(wall.iter().map(|v| v.position[2]).collect::<Vec<_>>(), [0.0, 0.0, 20.0, 20.0]);
            let code = 255 - tint[3];
            // (a square some 600 m a side, 20 m high: a big block, a hall at an aerodrome)
            let windows = wall[0].style[2];
            assert_eq!(WindowKind::from_code(windows), WindowKind::Block);
            assert!(wall.iter().all(|v| v.tint == tint && v.style == [code % FACADES, code / FACADES, windows, STYLE_WALL | STYLE_BAYS]));
            // out of the square (its middle at 0.375, 0.375; v south)
            let mid = [(wall[0].position[0] + wall[1].position[0]) / 2.0, (wall[0].position[1] + wall[1].position[1]) / 2.0];
            let n = wall[0].normal;
            assert!(n[0] * (mid[0] - 0.375) - n[1] * (mid[1] - 0.375) > 0.0);
            // u grows as deck's side of a counter-clockwise ring runs, from the edge's end back to
            // its start: along `cross(up, n)` (east, north), left to right seen from outside
            let along = [wall[1].position[0] - wall[0].position[0], wall[0].position[1] - wall[1].position[1]];
            let tangent = [-n[1], n[0]];
            assert!(along[0] * tangent[0] + along[1] * tangent[1] > 0.0, "{along:?} against {tangent:?}");
        }
        // the first wall is the outline's first edge, from its second corner back to its first
        let ring = [SQUARE[0], SQUARE[1]].map(|(x, y)| [x as f32 / 4096.0, y as f32 / 4096.0]);
        assert_eq!([walls[0].position, walls[1].position].map(|p| [p[0], p[1]]), [ring[1], ring[0]]);
        let roof = &out.vertices[16..21];
        assert!(roof.iter().all(|v| v.position[2] == 20.0 && v.normal == [0.0, 0.0, 1.0] && v.style[2..] == [ROOF_FACE, 0] && v.tint == tint));
        // its texture from the building's corner, along its walls
        assert!(roof.iter().all(|v| v.uv.iter().all(|&c| c >= 0.0)) && roof.iter().any(|v| v.uv.iter().all(|&c| c < 1e-3)), "{:?}", roof.iter().map(|v| v.uv).collect::<Vec<_>>());
        // the sliver's short walls: no bay, the plain wall a fraction across
        let sliver_walls: Vec<&RealisticVertex> = out.vertices[21..].iter().filter(|v| v.style[3] & STYLE_WALL != 0).collect();
        let short = sliver_walls.chunks(4).find(|w| w[1].uv[0] - w[0].uv[0] < 1.0).expect("a short wall");
        let width = 5.0 / 4096.0 * metres_per_unit;
        assert!((f64::from(short[1].uv[0] - short[0].uv[0]) - width / BAY_M).abs() < 1e-4, "{:?} for {width} m", short[1].uv);
        assert!(short.iter().all(|v| v.style[3] == STYLE_WALL));
        assert_eq!(short[2].uv[1], 1.0, "at least one storey");
        // footprints for the shadows: the drawn heights
        assert_eq!(out.footprints.heights, [20.0, 2.0]);
    }

    /// Streets GL's buildings (`buildingHeight` for `layerName` "buildings"): a pitched roof's
    /// walls stop at its eaves, a flat roof's half way up it, a roof on posts lies flat; their
    /// shadows are cast from half way up the roof (none for the roof on posts); a mapped material
    /// and colour give the façade, the roof and the wall colour.
    #[test]
    fn streets_gl_buildings_stand_to_their_eaves_in_their_mapped_looks() {
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let tile = mvt_tile(
            "buildings",
            &[
                (&[("height", Value::Num(20.0)), ("roofHeight", Value::Num(6.0)), ("roofType", Value::Str("gabled")), ("material", Value::Str("brick")), ("roofMaterial", Value::Str("tiles"))], square),
                (&[("height", Value::Num(20.0)), ("roofHeight", Value::Num(6.0)), ("color", Value::Num(f64::from(0x00ff_0000u32)))], square),
                (&[("height", Value::Num(5.0)), ("buildingType", Value::Str("roof"))], square),
            ],
        );
        let z16 = TileIndex { x: 36057, y: 19267, z: 16 };
        let out = tessellate_realistic(z16, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        assert!(out.sgl && out.extruded);
        assert_eq!(out.footprints.heights, [17.0, 17.0, 0.0]);
        let tops: Vec<f32> = out.vertices.iter().filter(|v| v.normal == [0.0, 0.0, 1.0]).map(|v| v.position[2]).collect();
        assert_eq!(tops, [14.0, 14.0, 14.0, 14.0, 14.0, 17.0, 17.0, 17.0, 17.0, 17.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        // the roof on posts has no walls: 2 × 4 walls of 4 vertices and three roofs of 5
        assert_eq!(out.vertices.len(), 2 * 16 + 3 * 5);
        // brick with tiles; red (Streets GL's 0xff0000, the map's "red" toned down)
        assert_eq!(out.vertices[0].style[..2], [BRICK, TILES]);
        let red = out.vertices.iter().find(|v| v.position[2] == 17.0).expect("the red one").tint;
        assert_eq!(red[..3], [144, 103, 97]);
    }

    /// A part standing on a roof (Streets GL's `minHeight`): its walls still stand on the ground,
    /// its storeys counted from its own foot (under 0 below it: no window lit there at night); a
    /// small one (a plant room) is dark at night, a tall one lit above its foot.
    #[test]
    fn a_part_on_a_roof_lights_no_window_under_its_foot() {
        let small: &[(i64, i64)] = &[(3000, 3000), (3010, 3000), (3010, 3010), (3000, 3010)];
        let square: &[&[(i64, i64)]] = &[&SQUARE];
        let plant: &[&[(i64, i64)]] = &[small];
        let tile = mvt_tile(
            "buildings",
            &[
                (&[("height", Value::Num(66.0)), ("minHeight", Value::Num(19.8)), ("buildingType", Value::Str("office"))], square),
                (&[("height", Value::Num(23.0)), ("minHeight", Value::Num(20.0))], plant),
            ],
        );
        let z16 = TileIndex { x: 36057, y: 19267, z: 16 };
        let out = tessellate_realistic(z16, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        let walls: Vec<&RealisticVertex> = out.vertices.iter().filter(|v| v.style[3] & STYLE_WALL != 0).collect();
        let tower = &walls[..16];
        // 66 m: 20 storeys, 6 of them under its foot at 19.8 m
        assert!(tower.chunks(4).all(|w| w[0].position[2] == 0.0 && w[0].uv[1] == -6.0 && w[2].uv[1] == 14.0));
        assert_eq!(WindowKind::from_code(tower[0].style[2]), WindowKind::Office);
        assert_eq!(tower[0].style[3] & STYLE_DARK, 0);
        let plant = &walls[16..];
        assert!(!plant.is_empty() && plant.iter().all(|v| v.style[3] & STYLE_DARK != 0));
        // drawn as buildings of their own on a terminal 20 m high, with no `minHeight`: a skylight
        // (a triangle 25 m high) dark, a tower 60 m high lit from the terminal's roof up; a shed in
        // its courtyard stays on the ground
        let terminal: &[(i64, i64)] = &[(1000, 1000), (3000, 1000), (3000, 3000), (1000, 3000)];
        let court: &[(i64, i64)] = &[(2400, 2400), (2400, 2800), (2800, 2800), (2800, 2400)];
        let skylight: &[(i64, i64)] = &[(1500, 1500), (1600, 1500), (1550, 1580)];
        let tower: &[(i64, i64)] = &[(1100, 1100), (1600, 1100), (1600, 1600), (1100, 1600)];
        let shed: &[(i64, i64)] = &[(2500, 2500), (2700, 2500), (2700, 2700), (2500, 2700)];
        let terminal: &[&[(i64, i64)]] = &[terminal, court];
        let skylight: &[&[(i64, i64)]] = &[skylight];
        let tower: &[&[(i64, i64)]] = &[tower];
        let shed: &[&[(i64, i64)]] = &[shed];
        let tile = mvt_tile(
            "buildings",
            &[
                (&[("height", Value::Num(20.0))], terminal),
                (&[("height", Value::Num(25.0))], skylight),
                (&[("height", Value::Num(60.0))], tower),
                (&[("height", Value::Num(9.9)), ("buildingType", Value::Str("office"))], shed),
            ],
        );
        let out = tessellate_realistic(z16, &tile, CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        let walls: Vec<&RealisticVertex> = out.vertices.iter().filter(|v| v.style[3] & STYLE_WALL != 0).collect();
        // (the terminal's outline and courtyard: 8 walls)
        let (skylight, rest) = walls[32..].split_at(12);
        assert!(skylight.iter().all(|v| v.style[3] & STYLE_DARK != 0));
        let (tower, shed) = rest.split_at(16);
        assert!(tower.chunks(4).all(|w| w[0].uv[1] == -6.0 && w[0].style[3] & STYLE_DARK == 0), "{tower:?}");
        assert!(shed.chunks(4).all(|w| w[0].uv[1] == 0.0 && w[0].style[3] & STYLE_DARK == 0), "{shed:?}");
    }

    /// A far tile (zoom 13) of the realistic map stands as a near one: walls with their façades,
    /// roofs, footprints for the shadows, each building in its own colour; a cancelled job stops; a
    /// tile without buildings gives nothing.
    #[test]
    fn a_far_realistic_tile_stands_in_each_building_s_colour() {
        let far = TileIndex { x: 4507, y: 2409, z: 13 };
        let out = tessellate_realistic(far, &fixture(13, 4507, 2409), CITY_CLOSE_ZOOM, &|| false).expect("not cancelled");
        assert!(out.extruded && !out.is_empty());
        assert!(out.vertices.iter().any(|v| v.style[3] & STYLE_WALL != 0 && f64::from(v.position[2]) == MERGED_HEIGHT_M));
        assert!(!out.footprints.is_empty());
        let colours: std::collections::HashSet<[u8; 4]> = out.vertices.iter().map(|v| v.tint).collect();
        assert!(colours.len() > 50, "{}", colours.len());
        assert!(out.vertices.iter().all(|v| v.tint[3] >= 255 - (GLASS + FACADES * FLAT3)));
        assert!(tessellate_realistic(far, &[], CITY_CLOSE_ZOOM, &|| false).expect("not cancelled").is_empty());
        assert_eq!(tessellate_realistic(far, &fixture(13, 4507, 2409), CITY_CLOSE_ZOOM, &|| true), Err(Cancelled));
        assert_eq!(size_of::<RealisticVertex>(), 40);
        assert_eq!(REALISTIC_SOURCE_ZOOMS, [13, 14, 16]);
    }
}
