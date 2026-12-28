//! What covers the land, 10 m by 10 m, for the realistic map where the map's own data says
//! nothing (item R8; doc 04 §11; `landcover.ts`): woods with their kind of trees, wetland, heath,
//! fields, rock.
//!
//! - In Sweden, Naturvårdsverket's Nationella Marktäckedata (NMD2023, CC0), from its WMS
//!   ([`nmd_url`]): each class drawn in its legend's exact colour, read back here to the class
//!   ([`nmd_classes`]); clear where it has nothing (past the borders and out at sea).
//! - Elsewhere, and where NMD is clear, ESA WorldCover 2021 (CC BY 4.0) from zoom
//!   [`WORLD_COVER_MIN_ZOOM`], out of ESA's own files ([`WORLD_COVER`], [`world_cover_file`]): class
//!   codes ([`world_cover_class`]) every 1/12000 of a degree, read by ranges as the canopy's are.
//!
//! What today's `landCover(tile)` does, and so [`LandCover::tile`]: NMD's picture of the tile
//! when its middle is in Sweden's box ([`in_sweden`]); WorldCover's when that is not to be had or
//! is clear somewhere ([`wants_world_cover`]), filling NMD's clear pixels ([`combine`]); NMD's
//! picture read as stored (no colour management, no premultiplying), drawn to [`SIZE`] × [`SIZE`]
//! without smoothing ([`pixels`]), WorldCover's class under each pixel's middle; a tile with
//! neither is none. The [`MAX_CACHED`] tiles asked last are kept, the most recently used last,
//! each ask while one is on its way waits for that one, and a tile that came to nothing is
//! forgotten once it has (asked again next time). A tile that came to nothing because an ask
//! failed is an error, so the map asks for it again.
//!
//! The map asks through the app's tile fetcher for the source [`NAME`]: a tile's classes, the
//! answer `SIZE²` bytes, one class a pixel from the north-west corner, row by row (the land cover
//! ground, `map::layers::ground::landcover`, and the trees, `map::layers::trees`, the same tiles
//! kept once here as today's one cache serves both). A tile past zoom [`MAX_ZOOM`] (the trees' at
//! 16) is cut out of the one the ground has there, a smaller square. The app's fetcher hands those
//! asks to [`tile`] (the network through [`global`]); the pictures and the files' ranges are kept
//! like every other tile in `backend::tiles`' disk cache (folders [`NMD`]: fresh for the server's
//! `max-age`, else 7 days; and [`WORLDCOVER`]; a stale copy is shown while a new one is fetched). A
//! `--fixture` folder's pictures (its `tiles/nmd` and `tiles/worldcover`) are put together by the
//! map itself, `map::io::DirTiles`, the same way.
//!
//! `scene::landcover` has the same tables and rules (ported with `landcover.ts` in stage 1); this
//! module cannot see it (the backend depends on `core` only), so the two are kept equal by hand
//! and the app's tests compare them (and both decodes over the fixture pictures).
//!
//! Deviations, invisible: the pictures go through the app's disk cache instead of the browser's;
//! a picture's pixels whose alpha is neither 0 nor 255 keep their colours exactly (a 2D canvas
//! holds them premultiplied and gives them back rounded; neither server sends any).

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use indexmap::IndexMap;
use rustradar_core::num::to_fixed;

use crate::CmdResult;
use crate::canopy::Files;
use crate::tiles::{DEFAULT_FRESH, Tiles};

/// The source of a tile's classes, as the map's land cover ground asks the app's tile fetcher
/// for it (`map::layers::ground::landcover::LAND_COVER`).
pub const NAME: &str = "landcover";
/// NMD's pictures: their folder in the disk cache, as a fixture folder's `tiles/nmd`.
pub const NMD: &str = "nmd";
/// WorldCover: its files' ranges' folder in the disk cache, and a fixture folder's pictures of it
/// (`tiles/worldcover`).
pub const WORLDCOVER: &str = "worldcover";
/// Their credit (`LANDCOVER_ATTRIBUTION`).
pub const ATTRIBUTION: &str = "Land cover: NMD2023 Naturvårdsverket · ESA WorldCover 2021";
/// Pixels across a tile read, and classes across a tile's answer.
pub const SIZE: usize = 256;
/// Tiles kept, the most recently used last (`MAX_CACHED`).
pub const MAX_CACHED: usize = 96;
/// NMD's WMS (`NMD_WMS`).
pub const NMD_WMS: &str = "https://geodata.naturvardsverket.se/geoserver/wms";
/// ESA's files of WorldCover 2021, each `<key>.tif` ([`world_cover_file`]).
pub const WORLD_COVER: &str = "https://esa-worldcover.s3.eu-central-1.amazonaws.com/v200/2021/map/";
/// Degrees across one of them, either way.
const FILE_DEGREES: f64 = 3.0;
/// WorldCover is read from this zoom.
pub const WORLD_COVER_MIN_ZOOM: u32 = 6;
/// The deepest zoom read: its pixels are finer than the data's 10 m.
pub const MAX_ZOOM: u32 = 14;
/// How long an ask of ESA's files may take.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Half the web mercator world, metres.
const HALF_WORLD: f64 = 20_037_508.342789244;

/// The classes, the map's own (`LC`; `scene::landcover::lc`'s twins).
pub mod lc {
    pub const NONE: u8 = 0;
    pub const CONIFERS: u8 = 1;
    pub const MIXED: u8 = 2;
    pub const BROADLEAVES: u8 = 3;
    /// Trees, kind not known (WorldCover).
    pub const FOREST: u8 = 4;
    /// Felled, growing back.
    pub const CLEARCUT: u8 = 5;
    pub const WETLAND: u8 = 6;
    pub const ARABLE: u8 = 7;
    pub const GRASS: u8 = 8;
    pub const SHRUB: u8 = 9;
    pub const HEATH: u8 = 10;
    pub const BARE: u8 = 11;
    pub const BUILT: u8 = 12;
    pub const WATER: u8 = 13;
    pub const SNOW: u8 = 14;
}

// --- the rules (`scene::landcover`'s twins) ----------------------------------------------------

/// NMD2023 (v2) colours (`0xRRGGBB`), as its legend gives them, to the map's classes, in the
/// TypeScript's order (`landcover.ts:48-64`).
const NMD_COLOURS: &[(u8, &[u32])] = &[
    // forest on firm ground and on wetland: pine, spruce, mixed conifers; conifers with broadleaves; broadleaves; felled
    (lc::CONIFERS, &[0x6E8C05, 0x2D5F00, 0x4E7000, 0x598C55, 0x305E50, 0x23735A]),
    (lc::MIXED, &[0x38A800, 0x438870]),
    (lc::BROADLEAVES, &[0x4CE600, 0xAAFF00, 0x97E600, 0x89CD9B, 0xA5F578, 0xABCD78, 0x00E6A9, 0x55FF00]),
    (lc::CLEARCUT, &[0xCDCD66, 0x898944]),
    // open wetland, of every kind
    (lc::WETLAND, &[0xC29ED7, 0x894465, 0xCD6699, 0xF57AB6, 0xD69DBC, 0x73004C, 0xA80084, 0xE600A9, 0xFF00C5]),
    (lc::WETLAND, &[0x704489, 0xAA66CD, 0xCA7AF5, 0x4C0073, 0x8400A8, 0xA900E6, 0xC500FF]),
    (lc::ARABLE, &[0xFFFFBE]),
    (lc::BARE, &[0xE1E1E1, 0x800080]),
    (lc::SHRUB, &[0xCCD79E, 0xABC9A6, 0x9EB591]),
    (lc::HEATH, &[0xD7C29E, 0xCDAA66, 0x897044]),
    (lc::GRASS, &[0xFFEBAF, 0xFFD37F, 0xFFBF7F]),
    (lc::BUILT, &[0x5A1414, 0xE5464B, 0x191919]),
    (lc::WATER, &[0x6699CD, 0x8ACCFA]),
];

/// The class NMD draws in `colour` (`0xRRGGBB`), none for any other colour.
pub fn nmd_class(colour: u32) -> u8 {
    // (the later of two entries for a colour would win, as in the TypeScript's record; none is
    // named twice)
    NMD_COLOURS.iter().rev().find(|(_, colours)| colours.contains(&colour)).map_or(lc::NONE, |&(class, _)| class)
}

/// WorldCover's codes to the map's classes.
pub fn world_cover_class(code: u8) -> u8 {
    match code {
        10 => lc::FOREST,
        20 => lc::SHRUB,
        30 => lc::GRASS,
        40 => lc::ARABLE,
        50 => lc::BUILT,
        60 => lc::BARE,
        70 => lc::SNOW,
        80 => lc::WATER,
        90 => lc::WETLAND,
        95 => lc::BROADLEAVES,
        100 => lc::HEATH,
        _ => lc::NONE,
    }
}

/// An NMD picture's pixels (RGBA) to classes: none where it is clear (alpha under 128) or not one
/// of its colours.
pub fn nmd_classes(rgba: &[u8]) -> Vec<u8> {
    // (a table of every colour the legend has, looked up once a pixel)
    static TABLE: OnceLock<std::collections::HashMap<u32, u8>> = OnceLock::new();
    let table = TABLE.get_or_init(|| NMD_COLOURS.iter().flat_map(|&(class, colours)| colours.iter().map(move |&c| (c, class))).collect());
    rgba.chunks_exact(4)
        .map(|px| {
            if px[3] < 128 {
                return lc::NONE;
            }
            let colour = (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]);
            table.get(&colour).copied().unwrap_or(lc::NONE)
        })
        .collect()
}

/// A tile's corners in web mercator metres: west, south, east, north.
pub fn bbox(x: u32, y: u32, z: u32) -> [f64; 4] {
    let span = (2.0 * HALF_WORLD) / 2f64.powi(z as i32);
    let west = -HALF_WORLD + f64::from(x) * span;
    let north = HALF_WORLD - f64::from(y) * span;
    [west, north - span, west + span, north]
}

/// Whether a tile's middle is in Sweden's box (NMD's): longitude 10.5–24.5, latitude 55–69.2.
pub fn in_sweden(x: u32, y: u32, z: u32) -> bool {
    let n = 2f64.powi(z as i32);
    let lon = ((f64::from(x) + 0.5) / n) * 360.0 - 180.0;
    let lat = ((std::f64::consts::PI * (1.0 - (2.0 * (f64::from(y) + 0.5)) / n)).sinh().atan() * 180.0) / std::f64::consts::PI;
    lon > 10.5 && lon < 24.5 && lat > 55.0 && lat < 69.2
}

/// NMD's picture of a tile from the WMS at `wms` ([`NMD_WMS`]): [`SIZE`] pixels across, in web
/// mercator, clear where it has nothing; the box to the millimetre.
pub fn nmd_url_at(wms: &str, x: u32, y: u32, z: u32) -> String {
    let bbox = bbox(x, y, z).map(|v| to_fixed(v, 3)).join(",");
    format!(
        "{wms}?service=WMS&version=1.3.0&request=GetMap&layers=lc-nmd:LC.LandCoverRaster.Bas.2023.v2.x&styles=&crs=EPSG:3857\
         &bbox={bbox}&width={SIZE}&height={SIZE}&format=image/png&transparent=true"
    )
}

/// NMD's picture of a tile (`nmdUrl`).
pub fn nmd_url(x: u32, y: u32, z: u32) -> String {
    nmd_url_at(NMD_WMS, x, y, z)
}

/// The key of the file whose south-west corner is so many files east of Greenwich and north of the
/// equator.
pub fn world_cover_file(east: i32, north: i32) -> String {
    let (lon, lat) = (east * FILE_DEGREES as i32, north * FILE_DEGREES as i32);
    format!("ESA_WorldCover_10m_2021_v200_{}{:02}{}{:03}_Map", if lat < 0 { 'S' } else { 'N' }, lat.abs(), if lon < 0 { 'W' } else { 'E' }, lon.abs())
}

/// Whether WorldCover is wanted for a tile with these NMD classes: none (out of Sweden, or not to
/// be had), or clear somewhere.
pub fn wants_world_cover(nmd: Option<&[u8]>) -> bool {
    nmd.is_none_or(|classes| classes.contains(&lc::NONE))
}

/// A tile's classes from NMD's and WorldCover's, either missing: NMD's where it has one,
/// WorldCover's where it is clear; none when neither came.
pub fn combine(nmd: Option<Vec<u8>>, world: Option<Vec<u8>>) -> Option<Vec<u8>> {
    match (nmd, world) {
        (Some(mut classes), Some(world)) => {
            for (i, c) in classes.iter_mut().enumerate() {
                if *c == lc::NONE {
                    // (a store of `undefined` into a Uint8Array is 0)
                    *c = world.get(i).copied().unwrap_or(lc::NONE);
                }
            }
            Some(classes)
        }
        (None, world) => world,
        (nmd, None) => nmd,
    }
}

/// A picture's pixels (`pixels`): its RGBA exactly as stored (no colour management, no
/// premultiplying), drawn to [`SIZE`] × [`SIZE`] without smoothing (each pixel the picture's
/// under its middle); none for bytes that are no picture.
pub fn pixels(picture: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(picture).ok()?.to_rgba8();
    let (w, h) = image.dimensions();
    if (w as usize, h as usize) == (SIZE, SIZE) {
        return Some(image.into_raw());
    }
    if w == 0 || h == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE {
        let sy = (((y as f64 + 0.5) * f64::from(h)) / SIZE as f64) as u32;
        for x in 0..SIZE {
            let sx = (((x as f64 + 0.5) * f64::from(w)) / SIZE as f64) as u32;
            out.extend_from_slice(&image.get_pixel(sx.min(w - 1), sy.min(h - 1)).0);
        }
    }
    Some(out)
}

// --- the network -------------------------------------------------------------------------------

/// Where the pictures are asked for: the live servers ([`Endpoints::live`]), or a test's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    /// NMD's WMS ([`NMD_WMS`]).
    pub nmd_wms: String,
    /// WorldCover's files ([`WORLD_COVER`]).
    pub world_cover: String,
}

impl Endpoints {
    pub fn live() -> Self {
        Endpoints { nmd_wms: NMD_WMS.to_owned(), world_cover: WORLD_COVER.to_owned() }
    }
}

/// A tile's answer on its way, shared by everyone who asks for it meanwhile.
type Pending = Shared<BoxFuture<'static, CmdResult<Option<Arc<[u8]>>>>>;

/// Today's `landCover` and its caches (see the module docs). Cheap to clone; every clone is the
/// same.
#[derive(Clone)]
pub struct LandCover {
    inner: Arc<Inner>,
}

struct Inner {
    endpoints: Endpoints,
    tiles: Tiles,
    world: Files,
    /// The tiles asked last, the most recently used last.
    cache: Mutex<IndexMap<(u32, u32, u32), Pending>>,
}

impl std::fmt::Debug for LandCover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LandCover").field("endpoints", &self.inner.endpoints).field("cached", &self.cached().len()).finish_non_exhaustive()
    }
}

impl LandCover {
    /// Land cover from `endpoints`, WorldCover's files asked with `http`; what they bring is kept in `tiles`.
    pub fn new(http: reqwest::Client, endpoints: Endpoints, tiles: &Tiles) -> Self {
        let world = Files::network(http, WORLDCOVER, &endpoints.world_cover, tiles);
        LandCover { inner: Arc::new(Inner { endpoints, tiles: tiles.clone(), world, cache: Mutex::default() }) }
    }

    /// The tiles kept, least recently used first (`z, x, y`).
    pub fn cached(&self) -> Vec<(u32, u32, u32)> {
        self.inner.cache.lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect()
    }

    /// NMD's picture of tile `z/x/y` as the WMS sends it (kept in the folder [`NMD`]): none where the
    /// server has nothing (404).
    pub async fn nmd_picture(&self, z: u32, x: u32, y: u32) -> CmdResult<Option<Vec<u8>>> {
        self.inner.tiles.get(&format!("{NMD}/{z}/{x}/{y}"), &nmd_url_at(&self.inner.endpoints.nmd_wms, x, y, z), DEFAULT_FRESH).await
    }

    /// WorldCover's classes of tile `z/x/y`, each the file's under its pixel's middle, from the smallest
    /// of the file's images that is as fine: none under [`WORLD_COVER_MIN_ZOOM`] (nothing is asked), and
    /// where ESA has no file (the open sea).
    pub async fn world_cover(&self, z: u32, x: u32, y: u32) -> CmdResult<Option<Vec<u8>>> {
        if z < WORLD_COVER_MIN_ZOOM {
            return Ok(None);
        }
        // a pixel's middle, in files east of Greenwich and north of the equator
        let across = 2f64.powi(z as i32) * SIZE as f64;
        let place = |tile: u32, px: usize| (f64::from(tile) * SIZE as f64 + px as f64 + 0.5) / across;
        let east: Vec<f64> = (0..SIZE).map(|px| (place(x, px) * 360.0 - 180.0) / FILE_DEGREES).collect();
        let north: Vec<f64> = (0..SIZE).map(|py| (std::f64::consts::PI * (1.0 - 2.0 * place(y, py))).sinh().atan().to_degrees() / FILE_DEGREES).collect();
        let files = |from: f64, to: f64| from.floor() as i32..=to.floor() as i32;
        let mut classes = None;
        for (n, e) in files(north[SIZE - 1], north[0]).flat_map(|n| files(east[0], east[SIZE - 1]).map(move |e| (n, e))) {
            let key = world_cover_file(e, n);
            let Some(images) = self.inner.world.images(&key).await? else { continue };
            let fine = images.iter().rposition(|im| f64::from(im.width) * 360.0 / FILE_DEGREES >= across);
            let i = fine.unwrap_or(0);
            let Some(image) = images.get(i) else { continue };
            let [wide, high, tile_wide, tile_high] = [image.width, image.height, image.tile_width, image.tile_height].map(|v| v as usize);
            // the pixels in this file, each with its column or row there
            let columns: Vec<(usize, usize)> = (0..SIZE).filter(|&px| east[px].floor() as i32 == e).map(|px| (px, ((east[px] - f64::from(e)) * wide as f64) as usize)).collect();
            let rows: Vec<(usize, usize)> = (0..SIZE).filter(|&py| north[py].floor() as i32 == n).map(|py| (py, ((f64::from(n + 1) - north[py]) * high as f64) as usize)).collect();
            let classes = classes.get_or_insert_with(|| vec![lc::NONE; SIZE * SIZE]);
            for rows in rows.chunk_by(|a, b| a.1 / tile_high == b.1 / tile_high) {
                for columns in columns.chunk_by(|a, b| a.1 / tile_wide == b.1 / tile_wide) {
                    let k = rows[0].1 / tile_high * wide.div_ceil(tile_wide) + columns[0].1 / tile_wide;
                    let Some(codes) = self.inner.world.pixels(&key, &images, i, k).await? else { continue };
                    for &(py, row) in rows {
                        for &(px, column) in columns {
                            classes[py * SIZE + px] = world_cover_class(codes[row % tile_high * tile_wide + column % tile_wide]);
                        }
                    }
                }
            }
        }
        Ok(classes)
    }

    /// Tile `z/x/y`'s classes (`landCover`, see the module docs): [`SIZE`]² of them from its
    /// north-west corner, row by row, or none where there are none to be had, or why
    /// they could not be asked for. Kept (the [`MAX_CACHED`] asked last); an ask while the tile is on its way waits for the same answer,
    /// which comes to its end whoever waits. Spawns on the current tokio runtime.
    pub fn tile(&self, z: u32, x: u32, y: u32) -> impl Future<Output = CmdResult<Option<Arc<[u8]>>>> + Send + 'static {
        let key = (z, x, y);
        let mut cache = self.inner.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = cache.shift_remove(&key) {
            // the most recently used last
            cache.insert(key, hit.clone());
            return hit;
        }
        let this = self.clone();
        let work = tokio::spawn(async move {
            let got = this.classes(z, x, y).await;
            if !matches!(got, Ok(Some(_))) {
                // a failure is asked again once forgotten
                this.inner.cache.lock().unwrap_or_else(PoisonError::into_inner).shift_remove(&key);
            }
            got
        });
        let pending: Pending = async move { work.await.unwrap_or_else(|e| Err(e.to_string())) }.boxed().shared();
        cache.insert(key, pending.clone());
        while cache.len() > MAX_CACHED {
            cache.shift_remove_index(0);
        }
        pending
    }

    /// One tile's classes, asked for now: an error only when an ask failed and the other gave none.
    async fn classes(&self, z: u32, x: u32, y: u32) -> CmdResult<Option<Arc<[u8]>>> {
        let (mut classes, mut failed) = (None, None);
        if in_sweden(x, y, z) {
            match self.nmd_picture(z, x, y).await {
                Ok(png) => classes = png.and_then(|png| pixels(&png)).map(|px| nmd_classes(&px)),
                Err(e) => failed = Some(e),
            }
        }
        // past NMD's edge, WorldCover's
        if wants_world_cover(classes.as_deref()) {
            match self.world_cover(z, x, y).await {
                Ok(world) => classes = combine(classes, world),
                Err(e) => failed = Some(e),
            }
        }
        match (classes, failed) {
            (None, Some(e)) => Err(e),
            (classes, _) => Ok(classes.map(Arc::from)),
        }
    }
}

/// The app's land cover: the live servers, WorldCover's files read through the app's HTTP client
/// (`fr24::client_builder()`, doc 07 §2.3), what they bring kept in `tiles`, made at the first ask.
pub fn global(tiles: &Tiles) -> Option<&'static LandCover> {
    static LAND_COVER: OnceLock<Option<LandCover>> = OnceLock::new();
    LAND_COVER
        .get_or_init(|| {
            let http = fr24::client_builder()
                .user_agent(crate::USER_AGENT)
                .timeout(TIMEOUT)
                .build()
                .ok()?;
            Some(LandCover::new(http, Endpoints::live(), tiles))
        })
        .as_ref()
}

/// Tile `z/x/y`'s classes from the app's land cover ([`global`]): the answer for the source [`NAME`]
/// (`Ok(None)`: none to be had).
pub async fn tile(tiles: &Tiles, z: u32, x: u32, y: u32) -> CmdResult<Option<Vec<u8>>> {
    let land = global(tiles).ok_or("no HTTP client for the land cover")?;
    let up = z.saturating_sub(MAX_ZOOM);
    Ok(land.tile(z - up, x >> up, y >> up).await?.map(|classes| part(&classes, up, x, y)))
}

/// The classes of tile `x, y` cut out of those of the tile `up` zooms above it.
fn part(classes: &[u8], up: u32, x: u32, y: u32) -> Vec<u8> {
    let size = SIZE >> up;
    let from = |t: u32| (t as usize % (1 << up)) * size;
    (from(y)..from(y) + size).flat_map(|row| &classes[row * SIZE + from(x)..][..size]).copied().collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::tiles::{CAP_BYTES, Config, PER_HOST};

    /// The committed fixture pictures (plan, "Fixtures for stages 8-10"): `tiles/nmd` and
    /// `tiles/worldcover`.
    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../map/tests/data/tiles")
    }

    fn fixture(source: &str, z: u32, x: u32, y: u32) -> Vec<u8> {
        let path = fixtures().join(format!("{source}/{z}/{x}/{y}.png"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// Every fixture picture of `source`, as `(z, x, y, path)`.
    fn every(source: &str) -> Vec<(u32, u32, u32, PathBuf)> {
        let mut out = Vec::new();
        let numbered = |dir: &Path| -> Vec<(u32, PathBuf)> {
            let mut v: Vec<(u32, PathBuf)> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| Some((e.path().file_stem()?.to_str()?.parse().ok()?, e.path())))
                .collect();
            v.sort();
            v
        };
        for (z, zdir) in numbered(&fixtures().join(source)) {
            for (x, xdir) in numbered(&zdir) {
                for (y, path) in numbered(&xdir) {
                    out.push((z, x, y, path));
                }
            }
        }
        out
    }

    /// Classes counted: `counts[c]` cells of class `c`.
    fn histogram(classes: &[u8]) -> Vec<(u8, usize)> {
        let mut counts = [0usize; 256];
        for &c in classes {
            counts[usize::from(c)] += 1;
        }
        counts.iter().enumerate().filter(|(_, n)| **n > 0).map(|(c, &n)| (c as u8, n)).collect()
    }

    // --- the rules, as `landcover.test.ts` and the scene's twins have them ----------------------

    #[test]
    fn nmds_colours_back_to_their_classes_pine_birch_a_mire_a_field_clear_and_unknown_are_none() {
        let rgba = [[0x6e, 0x8c, 0x05, 255], [0x4c, 0xe6, 0x00, 255], [0xc2, 0x9e, 0xd7, 255], [0xff, 0xff, 0xbe, 255], [0x6e, 0x8c, 0x05, 0], [1, 2, 3, 255]].concat();
        assert_eq!(nmd_classes(&rgba), [lc::CONIFERS, lc::BROADLEAVES, lc::WETLAND, lc::ARABLE, lc::NONE, lc::NONE]);
    }

    #[test]
    fn every_legend_colour_is_read_back_and_no_colour_is_named_twice() {
        let count: usize = NMD_COLOURS.iter().map(|(_, colours)| colours.len()).sum();
        assert_eq!(count, 51);
        let mut seen = std::collections::HashSet::new();
        for &(class, colours) in NMD_COLOURS {
            for &colour in colours {
                assert!(seen.insert(colour), "#{colour:06X} twice");
                let [_, r, g, b] = colour.to_be_bytes();
                assert_eq!(nmd_classes(&[r, g, b, 128]), [class], "#{colour:06X}");
                assert_eq!(nmd_class(colour), class);
                // (alpha under 128 is clear)
                assert_eq!(nmd_classes(&[r, g, b, 127]), [lc::NONE]);
            }
        }
        // the wetland's two lines, and nothing else is a class
        assert_eq!(NMD_COLOURS.iter().filter(|(c, _)| *c == lc::WETLAND).map(|(_, v)| v.len()).sum::<usize>(), 16);
        assert_eq!(nmd_class(0x000000), lc::NONE);
        assert_eq!(nmd_class(0xFFFFFF), lc::NONE);
    }

    #[test]
    fn worldcovers_eleven_codes_and_nothing_else() {
        let known: Vec<(u8, u8)> = (0..=255).map(|code| (code, world_cover_class(code))).filter(|&(_, c)| c != lc::NONE).collect();
        assert_eq!(
            known,
            [
                (10, lc::FOREST),
                (20, lc::SHRUB),
                (30, lc::GRASS),
                (40, lc::ARABLE),
                (50, lc::BUILT),
                (60, lc::BARE),
                (70, lc::SNOW),
                (80, lc::WATER),
                (90, lc::WETLAND),
                (95, lc::BROADLEAVES),
                (100, lc::HEATH)
            ]
        );
    }

    #[test]
    fn nmds_url_names_the_tiles_box_to_the_millimetre() {
        // Lund's zoom-14 tile and quarters of the world, as the TypeScript writes them
        assert_eq!(
            nmd_url(8792, 5125, 14),
            "https://geodata.naturvardsverket.se/geoserver/wms?service=WMS&version=1.3.0&request=GetMap\
             &layers=lc-nmd:LC.LandCoverRaster.Bas.2023.v2.x&styles=&crs=EPSG:3857\
             &bbox=1467590.943,7499389.719,1470036.928,7501835.704&width=256&height=256&format=image/png&transparent=true"
        );
        assert!(nmd_url(0, 1, 1).contains("&bbox=-20037508.343,-20037508.343,0.000,0.000&"));
        assert!(nmd_url(3, 1, 2).contains("&bbox=10018754.171,0.000,20037508.343,10018754.171&"));
        assert_eq!(bbox(0, 0, 0), [-HALF_WORLD, -HALF_WORLD, HALF_WORLD, HALF_WORLD]);
    }

    #[test]
    fn sweden_by_its_tiles_middles() {
        // Lund and Kiruna in; Berlin south of the box, Bergen west of it
        assert!(in_sweden(8792, 5125, 14));
        assert!(in_sweden(569, 246, 10));
        assert!(!in_sweden(8801, 5374, 14));
        assert!(!in_sweden(527, 295, 10));
        // the fixtures' tiles round Arlanda and Stockholm
        for (z, x, y, _) in every(NMD) {
            assert!(in_sweden(x, y, z), "{z}/{x}/{y}");
        }
    }

    #[test]
    fn worldcovers_files_are_named_by_their_south_west_corner() {
        assert_eq!(world_cover_file(0, 16), "ESA_WorldCover_10m_2021_v200_N48E000_Map");
        assert_eq!(world_cover_file(-25, 13), "ESA_WorldCover_10m_2021_v200_N39W075_Map");
        assert_eq!(world_cover_file(50, -12), "ESA_WorldCover_10m_2021_v200_S36E150_Map");
    }

    #[test]
    fn nmd_first_worldcover_where_it_is_clear() {
        assert!(wants_world_cover(None));
        assert!(wants_world_cover(Some(&[1, 0, 2])));
        assert!(!wants_world_cover(Some(&[1, 3, 2])));
        assert_eq!(combine(None, None), None);
        assert_eq!(combine(None, Some(vec![4, 4])), Some(vec![4, 4]));
        assert_eq!(combine(Some(vec![0, 1]), None), Some(vec![0, 1]));
        assert_eq!(combine(Some(vec![0, 1, 0]), Some(vec![13, 4])), Some(vec![13, 1, 0]));
    }

    // --- the fixture pictures --------------------------------------------------------------------

    /// The fixtures' pictures decode as the servers drew them: 256 × 256, NMD's opaque pixels
    /// every one a legend colour and its clear ones fully clear, WorldCover's greys every one a
    /// code; two tiles' classes counted as an independent reading (PIL) counts them.
    #[test]
    fn the_fixture_pictures_decode_to_their_classes() {
        let (nmd, world) = (every(NMD), every(WORLDCOVER));
        assert_eq!((nmd.len(), world.len()), (66, 66));
        for (z, x, y, path) in &nmd {
            let px = pixels(&std::fs::read(path).unwrap()).unwrap_or_else(|| panic!("{z}/{x}/{y} is no picture"));
            assert_eq!(px.len(), SIZE * SIZE * 4);
            let classes = nmd_classes(&px);
            for (p, &c) in px.chunks_exact(4).zip(&classes) {
                assert!(p[3] == 0 || p[3] == 255, "{z}/{x}/{y}: alpha {}", p[3]);
                assert!(p[3] == 0 || c != lc::NONE, "{z}/{x}/{y}: #{:02X}{:02X}{:02X} is no legend colour", p[0], p[1], p[2]);
            }
        }
        for (z, x, y, path) in &world {
            let px = pixels(&std::fs::read(path).unwrap()).unwrap_or_else(|| panic!("{z}/{x}/{y} is no picture"));
            for p in px.chunks_exact(4) {
                assert!(p[3] == 0 || (world_cover_class(p[0]) != lc::NONE && p[0] == p[1] && p[1] == p[2]), "{z}/{x}/{y}: {p:?}");
            }
        }
        // Arlanda's west (V4) and the middle of Stockholm (V5's close-up), counted by PIL
        let at = |z, x, y| histogram(&nmd_classes(&pixels(&fixture(NMD, z, x, y)).unwrap()));
        assert_eq!(
            at(14, 9007, 4787),
            [(1, 10873), (2, 2183), (3, 13804), (5, 13577), (6, 4032), (7, 580), (8, 7491), (9, 1887), (10, 5894), (11, 748), (12, 4417), (13, 50)]
        );
        assert_eq!(at(16, 36057, 19273), [(1, 961), (2, 1405), (3, 2750), (8, 2536), (9, 871), (10, 1521), (11, 264), (12, 38314), (13, 16914)]);
    }

    #[test]
    fn a_tile_past_zoom_14_is_its_part_of_the_one_there() {
        // each class its cell's column + 4 × row, 64 pixels a cell: the sixteen zoom-16 tiles
        let classes: Vec<u8> = (0..SIZE * SIZE).map(|i| ((i % SIZE) / 64 + 4 * (i / SIZE / 64)) as u8).collect();
        for (x, y) in [(0, 0), (3, 0), (1, 2), (3, 3)] {
            assert_eq!(part(&classes, 2, 36048 + x, 19272 + y), vec![(x + 4 * y) as u8; 64 * 64], "{x} {y}");
        }
        assert_eq!(part(&classes, 0, 9013, 4818), classes);
    }

    #[test]
    fn a_picture_of_another_size_is_drawn_to_256_without_smoothing_and_no_picture_is_none() {
        // 2 × 2: each quarter of the tile one pixel's colour
        let mut small = image::RgbaImage::new(2, 2);
        for (x, y, p) in small.enumerate_pixels_mut() {
            *p = image::Rgba([x as u8 * 100, y as u8 * 100, 7, 255]);
        }
        let mut png = Vec::new();
        small.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let px = pixels(&png).unwrap();
        let at = |x: usize, y: usize| &px[(y * SIZE + x) * 4..][..4];
        assert_eq!(at(0, 0), [0, 0, 7, 255]);
        assert_eq!(at(127, 127), [0, 0, 7, 255]);
        assert_eq!(at(128, 0), [100, 0, 7, 255]);
        assert_eq!(at(0, 128), [0, 100, 7, 255]);
        assert_eq!(at(255, 255), [100, 100, 7, 255]);
        assert_eq!(pixels(b"no picture"), None);
        assert_eq!(pixels(&[]), None);
    }

    // --- over the network --------------------------------------------------------------------------

    /// What the test server answers.
    struct Answers {
        /// NMD's picture by its box's west edge (`bbox=<west>,…`), else 404.
        nmd: Vec<(String, Vec<u8>)>,
        /// WorldCover's file by its corner (`N48E000`), else 404; an empty one answers 500.
        world: Vec<(String, Vec<u8>)>,
    }

    /// A server on 127.0.0.1 standing in for both, noting each request (`METHOD path`).
    async fn server(answers: Answers) -> (Endpoints, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (noted, answers) = (asked.clone(), Arc::new(answers));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (noted, answers) = (noted.clone(), answers.clone());
                tokio::spawn(async move {
                    let (mut head, mut buf) = (Vec::new(), [0u8; 4096]);
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&head).into_owned();
                    let mut words = text.split_whitespace();
                    let (method, path) = (words.next().unwrap_or("").to_owned(), words.next().unwrap_or("/").to_owned());
                    noted.lock().unwrap().push(format!("{method} {path}"));
                    let (status, body): (u16, Vec<u8>) = if let Some((_, file)) = answers.world.iter().find(|(corner, _)| path == format!("/world/ESA_WorldCover_10m_2021_v200_{corner}_Map.tif")) {
                        let range = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_owned)).unwrap();
                        let (from, last) = range.trim().split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())).unwrap();
                        file.get(from..=last).map_or((500, Vec::new()), |part| (206, part.to_vec()))
                    } else if path.starts_with("/wms?") {
                        let found = answers.nmd.iter().find(|(west, _)| path.contains(&format!("&bbox={west},")));
                        found.map_or((404, Vec::new()), |(_, png)| (200, png.clone()))
                    } else {
                        (404, Vec::new())
                    };
                    let head = format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (Endpoints { nmd_wms: format!("{base}/wms"), world_cover: format!("{base}/world/") }, asked)
    }

    /// A cache folder of its own for one test, removed when it ends.
    struct TempRoot(PathBuf);

    static ROOTS: AtomicUsize = AtomicUsize::new(0);

    impl TempRoot {
        fn new() -> Self {
            let n = ROOTS.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("rustradar-landcover-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            Self(root)
        }

        fn tiles(&self) -> Tiles {
            Tiles::with_config(Config { root: self.0.clone(), cap_bytes: CAP_BYTES, per_host: PER_HOST, client: Some(client()) }).unwrap()
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn client() -> reqwest::Client {
        fr24::client_builder().no_proxy().timeout(Duration::from_secs(10)).build().unwrap()
    }

    /// The west edge of a tile's box as NMD's URL writes it.
    fn west(x: u32, y: u32, z: u32) -> String {
        to_fixed(bbox(x, y, z)[0], 3)
    }

    /// One of ESA's files, 32 × 32 pixels: four internal tiles, each of one code.
    fn file(codes: [u8; 4]) -> Vec<u8> {
        let mut tiff = [b"II*\0".as_slice(), &8u32.to_le_bytes(), &9u16.to_le_bytes()].concat();
        for (tag, count, value) in [(256u16, 1u32, 32u32), (257, 1, 32), (258, 1, 8), (259, 1, 1), (277, 1, 1), (322, 1, 16), (323, 1, 16), (324, 4, 122), (325, 4, 138)] {
            tiff.extend([&tag.to_le_bytes()[..], &4u16.to_le_bytes(), &count.to_le_bytes(), &value.to_le_bytes()].concat());
        }
        tiff.extend([0; 4]);
        tiff.extend((0..4u32).flat_map(|k| (154 + 256 * k).to_le_bytes()));
        tiff.extend([256u32; 4].iter().flat_map(|n| n.to_le_bytes()));
        tiff.extend(codes.iter().flat_map(|&code| [code; 256]));
        // (longer than the first block read)
        tiff.resize(70_000, 0);
        tiff
    }

    /// A picture `SIZE` across of one colour, its left `clear` columns clear.
    fn solid_png(rgb: [u8; 3], clear: usize) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(SIZE as u32, SIZE as u32, |x, _| if (x as usize) < clear { image::Rgba([0, 0, 0, 0]) } else { image::Rgba([rgb[0], rgb[1], rgb[2], 255]) });
        let mut png = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        png
    }

    /// A fixture tile through the network path: NMD's picture alone (it is clear nowhere), its
    /// classes as the picture's, kept on disk under `nmd/`; asked again it comes from the cache in
    /// memory, nothing asked of the servers; WorldCover never asked for.
    #[tokio::test]
    async fn a_swedish_tile_is_nmd_s_and_is_kept() {
        let root = TempRoot::new();
        let (endpoints, asked) = server(Answers { nmd: vec![(west(9007, 4787, 14), fixture(NMD, 14, 9007, 4787))], world: vec![] }).await;
        let land = LandCover::new(client(), endpoints, &root.tiles());
        let classes = land.tile(14, 9007, 4787).await.unwrap().expect("classes");
        assert_eq!(&*classes, nmd_classes(&pixels(&fixture(NMD, 14, 9007, 4787)).unwrap()).as_slice());
        assert!(root.0.join("nmd/14/9007/4787").is_file());
        assert_eq!(asked.lock().unwrap().len(), 1, "{:?}", asked.lock().unwrap());
        assert!(asked.lock().unwrap()[0].starts_with("GET /wms?service=WMS&version=1.3.0&request=GetMap&layers=lc-nmd:"));
        let again = land.tile(14, 9007, 4787).await.unwrap().expect("classes");
        assert!(Arc::ptr_eq(&classes, &again));
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert_eq!(land.cached(), [(14, 9007, 4787)]);
    }

    /// Past NMD's edge: where its picture is clear WorldCover's classes fill it; out of Sweden
    /// WorldCover's alone; under zoom 6 nothing is to be had, and nothing is asked.
    #[tokio::test]
    async fn worldcover_fills_what_nmd_leaves_clear_and_stands_alone_abroad() {
        let root = TempRoot::new();
        // a tile on Sweden's edge, NMD's left half clear (pine), WorldCover farmland; Berlin
        let (edge, berlin) = ((8792, 5125, 14), (8801, 5374, 14));
        let (endpoints, asked) = server(Answers {
            nmd: vec![(west(edge.0, edge.1, edge.2), solid_png([0x6E, 0x8C, 0x05], 100))],
            world: vec![("N54E012".into(), file([40; 4])), ("N51E012".into(), file([10; 4]))],
        })
        .await;
        let land = LandCover::new(client(), endpoints, &root.tiles());
        let classes = land.tile(edge.2, edge.0, edge.1).await.unwrap().expect("classes");
        assert_eq!(classes.len(), SIZE * SIZE);
        for y in [0, 128, 255] {
            for x in [0, 99, 100, 255] {
                assert_eq!(classes[y * SIZE + x], if x < 100 { lc::ARABLE } else { lc::CONIFERS }, "{x}, {y}");
            }
        }
        let abroad = land.tile(berlin.2, berlin.0, berlin.1).await.unwrap().expect("classes");
        assert!(abroad.iter().all(|&c| c == lc::FOREST));
        assert_eq!(land.tile(5, 16, 10).await, Ok(None));
        // NMD's picture, and of each file its first block and the pixels under the tile (Berlin's lies
        // over two rows of them)
        let asks = asked.lock().unwrap().clone();
        assert_eq!(asks.len(), 1 + 2 + 3, "{asks:?}");
        assert_eq!(land.nmd_picture(14, 8792, 5125).await, Ok(Some(solid_png([0x6E, 0x8C, 0x05], 100))));
        // at the next start nothing is asked: it is on disk
        let (endpoints, asked) = server(Answers { nmd: vec![], world: vec![] }).await;
        let land = LandCover::new(client(), Endpoints { nmd_wms: String::new(), ..endpoints }, &root.tiles());
        assert!(land.tile(berlin.2, berlin.0, berlin.1).await.is_ok_and(|classes| classes == Some(abroad)), "{asked:?}");
    }

    /// Each pixel is the file's under its middle, over the corner of four files, one of them the sea's.
    #[tokio::test]
    async fn worldcover_is_read_where_each_pixel_lies() {
        let root = TempRoot::new();
        let world = vec![("N51E009".into(), file([10, 20, 30, 40])), ("N51E012".into(), file([50, 60, 70, 80])), ("N54E009".into(), file([10, 20, 30, 40]))];
        let (endpoints, _) = server(Answers { nmd: vec![], world }).await;
        let land = LandCover::new(client(), endpoints, &root.tiles());
        let classes = land.world_cover(8, 136, 82).await.unwrap().expect("classes");
        // where 12° E and 54° N lie in the tile
        let column = (12.0 + 180.0) / 360.0 * 65536.0 - 136.0 * 256.0;
        let row = (1.0 - 54f64.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * 65536.0 - 82.0 * 256.0;
        for (i, &class) in classes.iter().enumerate() {
            let (east, south) = ((i % SIZE) as f64 + 0.5 > column, (i / SIZE) as f64 + 0.5 > row);
            assert_eq!(class, [[lc::ARABLE, lc::NONE], [lc::SHRUB, lc::BUILT]][usize::from(south)][usize::from(east)], "{} {}", i % SIZE, i / SIZE);
        }
    }

    #[tokio::test]
    async fn failures_are_asked_again() {
        let root = TempRoot::new();
        let (endpoints, asked) = server(Answers { nmd: vec![], world: vec![("N57E015".into(), vec![])] }).await;
        let land = LandCover::new(client(), endpoints, &root.tiles());
        for times in 1..=2 {
            assert!(land.tile(14, 9007, 4787).await.is_err());
            assert!(land.cached().is_empty());
            assert_eq!(asked.lock().unwrap().iter().filter(|a| a.contains("/world/")).count(), times);
        }
    }

    /// Asks for one tile while it is on its way wait for the same answer (one request); past
    /// [`MAX_CACHED`] tiles the least recently used are forgotten, a hit moving to the back.
    #[tokio::test]
    async fn asks_share_a_tile_on_its_way_and_the_least_recently_used_go_first() {
        let root = TempRoot::new();
        let png = solid_png([0x38, 0xA8, 0x00], 0);
        let nmd: Vec<(String, Vec<u8>)> = (0..MAX_CACHED as u32 + 2).map(|i| (west(9000 + i, 4787, 14), png.clone())).collect();
        let (endpoints, asked) = server(Answers { nmd, world: vec![] }).await;
        let land = LandCover::new(client(), endpoints, &root.tiles());
        let (a, b) = tokio::join!(land.tile(14, 9000, 4787), land.tile(14, 9000, 4787));
        assert!(Arc::ptr_eq(&a.unwrap().unwrap(), &b.unwrap().unwrap()));
        assert_eq!(asked.lock().unwrap().len(), 1);
        for i in 1..MAX_CACHED as u32 {
            assert!(land.tile(14, 9000 + i, 4787).await.unwrap().is_some_and(|c| c.iter().all(|&c| c == lc::MIXED)));
        }
        assert_eq!(land.cached().len(), MAX_CACHED);
        // the first, used again, outlives the second
        land.tile(14, 9000, 4787).await.unwrap();
        land.tile(14, 9000 + MAX_CACHED as u32, 4787).await.unwrap();
        let cached = land.cached();
        assert_eq!(cached.len(), MAX_CACHED);
        assert!(cached.contains(&(14, 9000, 4787)) && !cached.contains(&(14, 9001, 4787)));
        assert_eq!(cached.last(), Some(&(14, 9000 + MAX_CACHED as u32, 4787)));
        assert_eq!(asked.lock().unwrap().len(), MAX_CACHED + 1);
    }
}
