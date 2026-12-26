//! How high Sweden's roofs are, as Lantmäteriet measures them from air photos: its surface height
//! model (`Ythöjdmodell`, 0.25 m a pixel, flown again every few years) and its bare ground
//! (`Markhöjdmodell`, 1 m), both CC BY 4.0, for `scene::measured_roofs` (the format:
//! [`rustradar_core::lm_heights`]).
//!
//! The files are found through Lantmäteriet's open index and read in small parts (cloud-optimised
//! GeoTIFFs in SWEREF 99 TM, [`crate::canopy`]'s reader), which takes the user's own login from the
//! keys page. It goes to [`FILES`] alone, never along a redirect, and after a refusal no more until
//! the keys are saved again; without one the asks wait for it.
//!
//! The answers are kept beside the map's tiles, the least recently used going first past
//! [`crate::tiles::CAP_BYTES`].
//!
//! shortcut: an answer kept is never asked again, so a new flight shows once it has been pushed out.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use futures_util::future::try_join_all;
use indexmap::IndexMap;
use reqwest::StatusCode;
use rustradar_core::lm_heights::{ACROSS, BYTES, DOTS, GROUND_ACROSS, NONE, ZOOM, code};
use tokio::sync::{OnceCell, Semaphore, watch};

use crate::CmdResult;
use crate::canopy::{HEAD_BYTES, MAX_HEAD_BYTES, TiffError, TiffImage, decode_floats, is_mask, parse_tiff};

/// The open index of the files.
const INDEX: &str = "https://api.lantmateriet.se/stac-hojd/v1/search";
/// Where the files are: the only place the login goes.
const FILES: &str = "https://dl1.lantmateriet.se/";
/// The credit the licence asks for.
pub const ATTRIBUTION: &str = "Building heights: Ythöjdmodell and Markhöjdmodell © Lantmäteriet, processed (CC BY 4.0)";
const FOLDER: &str = "lm-heights";
const TIMEOUT: Duration = Duration::from_secs(30);
/// Tiles read at a time.
const AT_ONCE: usize = 4;
/// The squares the index is asked about.
const SQUARE_ZOOM: u32 = 13;
/// The parts of files kept, half a megabyte each: neighbouring tiles share them.
const PARTS_KEPT: usize = 64;
/// The coarsest pixels good enough, metres: the surface's, and the ground's.
const SURFACE_M: f64 = 0.6;
const GROUND_M: f64 = 2.1;

/// Longitude and latitude, degrees, as SWEREF 99 TM's east and north, metres (Lantmäteriet's
/// Gauss-Krüger formulas; `scripts/flow.py` has the way back).
fn sweref99tm(lon: f64, lat: f64) -> [f64; 2] {
    let f = 1.0 / 298.257_222_101_f64;
    let (e2, n) = (f * (2.0 - f), f / (2.0 - f));
    let radius = 6_378_137.0 / (1.0 + n) * (1.0 + n.powi(2) / 4.0 + n.powi(4) / 64.0);
    let (phi, dl) = (lat.to_radians(), (lon - 15.0).to_radians());
    let s = phi.sin().powi(2);
    let conformal = phi
        - phi.sin()
            * phi.cos()
            * (e2 + (5.0 * e2.powi(2) - e2.powi(3)) / 6.0 * s
                + (104.0 * e2.powi(3) - 45.0 * e2.powi(4)) / 120.0 * s.powi(2)
                + 1237.0 * e2.powi(4) / 1260.0 * s.powi(3));
    let (xi, eta) = ((conformal.tan() / dl.cos()).atan(), (conformal.cos() * dl.sin()).atanh());
    let series = [
        n / 2.0 - 2.0 * n.powi(2) / 3.0 + 5.0 * n.powi(3) / 16.0 + 41.0 * n.powi(4) / 180.0,
        13.0 * n.powi(2) / 48.0 - 3.0 * n.powi(3) / 5.0 + 557.0 * n.powi(4) / 1440.0,
        61.0 * n.powi(3) / 240.0 - 103.0 * n.powi(4) / 140.0,
        49561.0 * n.powi(4) / 161_280.0,
    ];
    let (mut north, mut east) = (xi, eta);
    for (i, b) in series.into_iter().enumerate() {
        let k = 2.0 * (i + 1) as f64;
        north += b * (k * xi).sin() * (k * eta).cosh();
        east += b * (k * xi).cos() * (k * eta).sinh();
    }
    [500_000.0 + 0.9996 * radius * east, 0.9996 * radius * north]
}

/// A place in tiles of zoom `z` as longitude and latitude.
fn lon_lat(x: f64, y: f64, z: u32) -> [f64; 2] {
    let n = 2f64.powi(z as i32);
    [x / n * 360.0 - 180.0, (std::f64::consts::PI * (1.0 - 2.0 * y / n)).sinh().atan().to_degrees()]
}

/// One of the height models' files.
#[derive(Debug, Clone, PartialEq)]
struct File {
    url: String,
    ground: bool,
    /// West, south, east, north, SWEREF 99 TM.
    bounds: [f64; 4],
}

/// The newest file of each square in the index's answer, those under `files` only.
fn newest(index: &[u8], files: &str) -> CmdResult<Vec<File>> {
    let json: serde_json::Value = serde_json::from_slice(index).map_err(|e| format!("Lantmäteriet's index: {e}"))?;
    let mut found: Vec<(&str, File)> = json["features"]
        .as_array()
        .ok_or("Lantmäteriet's index: no features")?
        .iter()
        .filter_map(|f| {
            let data = &f["assets"]["data"];
            let bounds: Vec<f64> = data["proj:bbox"].as_array()?.iter().filter_map(|v| v.as_f64()).collect();
            let url = data["href"].as_str().filter(|u| u.starts_with(files))?.to_owned();
            Some((f["properties"]["datetime"].as_str()?, File { url, ground: f["collection"] == "dtm-cog", bounds: bounds.try_into().ok()? }))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(a.0));
    let mut out: Vec<File> = Vec::new();
    for (_, file) in found {
        if !out.iter().any(|o| (o.ground, o.bounds) == (file.ground, file.bounds)) {
            out.push(file);
        }
    }
    Ok(out)
}

/// A user name and a password.
type Login = (String, String);

#[derive(Debug, Clone, PartialEq)]
enum Failure {
    /// The login is no good (401), or has no access to this file (403).
    Refused(StatusCode),
    Other(String),
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Failure::Other(e)
    }
}

/// What is asked once and kept, the `N` asked last (a failure is asked again).
struct Kept<K, V, const N: usize>(Mutex<IndexMap<K, Arc<OnceCell<V>>>>);

impl<K: std::hash::Hash + Eq, V: Clone, const N: usize> Kept<K, V, N> {
    async fn get(&self, key: K, ask: impl Future<Output = Result<V, Failure>>) -> Result<V, Failure> {
        let cell = {
            let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let cell = kept.shift_remove(&key).unwrap_or_default();
            kept.insert(key, Arc::clone(&cell));
            if kept.len() > N {
                kept.shift_remove_index(0);
            }
            cell
        };
        cell.get_or_try_init(|| ask).await.cloned()
    }
}

struct Heights {
    http: reqwest::Client,
    index: String,
    files: String,
    squares: Kept<(u32, u32), Arc<Vec<File>>, 64>,
    /// Each file's images, largest first.
    heads: Kept<String, Arc<Vec<TiffImage>>, 32>,
    /// Internal tiles, as [`code`]s.
    parts: Kept<(String, u64), Arc<Vec<u16>>, PARTS_KEPT>,
    slots: Semaphore,
    /// The save whose login was refused.
    refused: AtomicU64,
}

impl Heights {
    fn new(index: &str, files: &str) -> CmdResult<Self> {
        let http = fr24::client_builder()
            .user_agent(crate::USER_AGENT)
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        let (squares, heads, parts) = (Kept(Mutex::default()), Kept(Mutex::default()), Kept(Mutex::default()));
        Ok(Heights { http, index: index.to_owned(), files: files.to_owned(), squares, heads, parts, slots: Semaphore::new(AT_ONCE), refused: AtomicU64::new(u64::MAX) })
    }

    /// The bytes `[start, end)` of a file, fewer where it ends first: the one place the login is used.
    async fn read(&self, login: &Login, url: &str, start: u64, end: u64) -> Result<Vec<u8>, Failure> {
        if !url.starts_with(&self.files) {
            return Err(Failure::Other(format!("{url}: not one of Lantmäteriet's files")));
        }
        let ask = self.http.get(url).basic_auth(&login.0, Some(&login.1)).header(reqwest::header::RANGE, format!("bytes={start}-{}", end - 1));
        let answer = ask.send().await.map_err(|e| e.to_string())?;
        match answer.status() {
            StatusCode::PARTIAL_CONTENT => Ok(answer.bytes().await.map_err(|e| e.to_string())?.to_vec()),
            s @ (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => Err(Failure::Refused(s)),
            s => Err(Failure::Other(format!("{url}: {s} for a range"))),
        }
    }

    /// The files over the square `x`/`y` of [`SQUARE_ZOOM`] and a little round it.
    async fn square(&self, x: u32, y: u32) -> Result<Arc<Vec<File>>, Failure> {
        self.squares
            .get((x, y), async {
                let ([w, n], [e, s]) = (lon_lat(f64::from(x) - 0.1, f64::from(y) - 0.1, SQUARE_ZOOM), lon_lat(f64::from(x) + 1.1, f64::from(y) + 1.1, SQUARE_ZOOM));
                let url = format!("{}?collections=dsm-cog,dtm-cog&bbox={w:.6},{s:.6},{e:.6},{n:.6}&limit=1000", self.index);
                let answer = self.http.get(url).send().await.and_then(reqwest::Response::error_for_status).map_err(|e| e.to_string())?;
                let body = answer.bytes().await.map_err(|e| e.to_string())?;
                Ok(Arc::new(newest(&body, &self.files)?))
            })
            .await
    }

    async fn images(&self, login: &Login, url: &str) -> Result<Arc<Vec<TiffImage>>, Failure> {
        self.heads
            .get(url.to_owned(), async {
                let mut head = Vec::new();
                loop {
                    let have = head.len() as u64;
                    let more = self.read(login, url, have, have + HEAD_BYTES).await?;
                    let ended = more.is_empty();
                    head.extend(more);
                    match parse_tiff(&head) {
                        Ok(mut images) => {
                            images.retain(|i| !is_mask(i.new_subfile_type));
                            images.sort_by_key(|i| std::cmp::Reverse(i.width));
                            return Ok(Arc::new(images));
                        }
                        Err(TiffError::Short(need)) if !ended && need <= MAX_HEAD_BYTES => {}
                        Err(e) => return Err(Failure::Other(format!("{url}: {e:?}"))),
                    }
                }
            })
            .await
    }

    /// The heights at `n` × `n` dots spread evenly over the square between four corners (north-west,
    /// north-east, south-west, south-east), from the files' pixels no coarser than `fine` metres.
    async fn dots(&self, login: &Login, files: &[&File], corners: [[f64; 2]; 4], n: usize, fine: f64) -> Result<Vec<u16>, Failure> {
        let mut out = vec![NONE; n * n];
        let reach = |k: usize| (corners.iter().map(|c| c[k]).fold(f64::INFINITY, f64::min), corners.iter().map(|c| c[k]).fold(f64::NEG_INFINITY, f64::max));
        let ((w, e), (s, north)) = (reach(0), reach(1));
        for file in files {
            let [west, south, east, top] = file.bounds;
            if w >= east || e <= west || s >= top || north <= south {
                continue;
            }
            let images = self.images(login, &file.url).await?;
            let metres = |i: &TiffImage| (east - west) / f64::from(i.width);
            let Some(image) = images.iter().rfind(|i| metres(i) <= fine).or(images.first()) else { continue };
            let pixel = metres(image);
            let (tw, th) = (image.tile_width as usize, image.tile_height as usize);
            let across = (image.width as usize).div_ceil(tw);
            // the internal tiles from one place to another, along one side
            let span = |from: f64, to: f64, size: u32, tile: usize| {
                let last = f64::from(size - 1);
                (from / pixel).clamp(0.0, last) as usize / tile..=(to / pixel).clamp(0.0, last) as usize / tile
            };
            let columns = span(w - west, e - west, image.width, tw);
            let wanted = span(top - north, top - s, image.height, th).flat_map(|row| columns.clone().map(move |col| row * across + col));
            let parts: IndexMap<usize, Arc<Vec<u16>>> =
                try_join_all(wanted.map(|k| async move { Ok::<_, Failure>((k, self.part(login, &file.url, image, k).await?)) })).await?.into_iter().collect();
            for (k, dot) in out.iter_mut().enumerate() {
                let (u, v) = (((k % n) as f64 + 0.5) / n as f64, ((k / n) as f64 + 0.5) / n as f64);
                let at = |i: usize| (corners[0][i] * (1.0 - u) + corners[1][i] * u) * (1.0 - v) + (corners[2][i] * (1.0 - u) + corners[3][i] * u) * v;
                let (px, py) = ((at(0) - west) / pixel, (top - at(1)) / pixel);
                if px < 0.0 || py < 0.0 || px >= f64::from(image.width) || py >= f64::from(image.height) {
                    continue;
                }
                let (px, py) = (px as usize, py as usize);
                if let Some(part) = parts.get(&(py / th * across + px / tw)) {
                    *dot = part[py % th * tw + px % tw];
                }
            }
        }
        Ok(out)
    }

    /// Internal tile `k` of a file's `image`.
    async fn part(&self, login: &Login, url: &str, image: &TiffImage, k: usize) -> Result<Arc<Vec<u16>>, Failure> {
        let (Some(&offset), Some(&count)) = (image.offsets.get(k), image.byte_counts.get(k)) else { return Err(Failure::Other(format!("{url}: no tile {k}"))) };
        // (a tile without bytes has no heights)
        if count == 0 {
            return Ok(Arc::new(vec![NONE; image.tile_width as usize * image.tile_height as usize]));
        }
        if count > MAX_HEAD_BYTES {
            return Err(Failure::Other(format!("{url}: a tile of {count} bytes")));
        }
        self.parts
            .get((url.to_owned(), offset), async {
                let stored = self.read(login, url, offset, offset + count).await?;
                let image = TiffImage { offsets: Vec::new(), byte_counts: Vec::new(), ..image.clone() };
                let heights = tokio::task::spawn_blocking(move || decode_floats(&image, &stored)).await.map_err(|e| e.to_string())??;
                Ok(Arc::new(heights.into_iter().map(code).collect()))
            })
            .await
    }

    /// Map tile `x`/`y`'s answer; none where nothing is measured.
    async fn tile(&self, login: &Login, x: u32, y: u32) -> Result<Option<Vec<u8>>, Failure> {
        let up = ZOOM - SQUARE_ZOOM;
        let files = self.square(x >> up, y >> up).await?;
        let (surface, ground): (Vec<&File>, Vec<&File>) = files.iter().partition(|f| !f.ground);
        // (over so small a square the two projections differ by a stretch and a turn)
        let round = (ACROSS / DOTS - 1) as f64 / 2.0;
        let corner = |dx: f64, dy: f64| {
            let [lon, lat] = lon_lat(f64::from(x) + dx, f64::from(y) + dy, ZOOM);
            sweref99tm(lon, lat)
        };
        let corners = [corner(-round, -round), corner(1.0 + round, -round), corner(-round, 1.0 + round), corner(1.0 + round, 1.0 + round)];
        let ground = self.dots(login, &ground, corners, GROUND_ACROSS, GROUND_M).await?;
        if ground.iter().all(|&h| h == NONE) {
            return Ok(None);
        }
        let surface = self.dots(login, &surface, corners, ACROSS, SURFACE_M).await?;
        if surface.iter().all(|&h| h == NONE) {
            return Ok(None);
        }
        Ok(Some(surface.into_iter().chain(ground).flat_map(u16::to_le_bytes).collect()))
    }

    /// Tile `x`/`y`'s answer from disk or its files, once `login` has one that was not refused:
    /// after a refusal it is looked for again at the next of the `saves`.
    async fn wait(&self, folder: &Path, saves: &watch::Sender<u64>, login: impl Fn() -> Option<Login>, x: u32, y: u32) -> CmdResult<Option<Vec<u8>>> {
        let mut saves = saves.subscribe();
        loop {
            let save = *saves.borrow_and_update();
            if let Some(login) = login() {
                let _slot = self.slots.acquire().await.map_err(|e| e.to_string())?;
                if let Some(kept) = kept(folder, x, y).await {
                    return Ok(Some(kept));
                }
                if self.refused.load(Ordering::Relaxed) != save {
                    match self.tile(&login, x, y).await {
                        Ok(answer) => {
                            if let Some(answer) = &answer {
                                keep(folder, x, y, answer.clone());
                            }
                            return Ok(answer);
                        }
                        Err(Failure::Refused(status)) => {
                            log::warn!("Lantmäteriet refused the login ({status})");
                            self.refused.store(save, Ordering::Relaxed);
                        }
                        Err(Failure::Other(e)) => return Err(e),
                    }
                }
            }
            saves.changed().await.map_err(|e| e.to_string())?;
        }
    }

    /// Whether `login` opens a file of each height model (Stockholm's).
    async fn check(&self, login: &Login) -> CmdResult<()> {
        let files = match self.square(4508, 2408).await {
            Ok(files) => files,
            Err(e) => return Err(format!("Couldn't reach Lantmäteriet to try the login: {e:?}")),
        };
        for (ground, name) in [(false, "Ythöjdmodell"), (true, "Markhöjdmodell")] {
            let file = files.iter().find(|f| f.ground == ground).ok_or("Lantmäteriet's index has no file to try the login on")?;
            match self.read(login, &file.url, 0, 16).await {
                Ok(_) => {}
                Err(Failure::Refused(StatusCode::FORBIDDEN)) => return Err(format!("Saved, but this Lantmäteriet login has no access to {name} yet: ask for it on Geotorget")),
                Err(Failure::Refused(_)) => return Err("Saved, but Lantmäteriet didn't accept the login".into()),
                Err(Failure::Other(e)) => return Err(format!("Couldn't reach Lantmäteriet to try the login: {e}")),
            }
        }
        Ok(())
    }
}

fn global() -> CmdResult<&'static Heights> {
    static HEIGHTS: OnceLock<CmdResult<Heights>> = OnceLock::new();
    HEIGHTS.get_or_init(|| Heights::new(INDEX, FILES)).as_ref().map_err(Clone::clone)
}

/// The login saved now, if there is one.
fn login() -> Option<Login> {
    let keys = crate::keys::current();
    (!keys.lantmateriet_user.is_empty() && !keys.lantmateriet_password.is_empty()).then_some((keys.lantmateriet_user, keys.lantmateriet_password))
}

/// Whether a login is saved (the map then says where the heights are from).
pub fn has_login() -> bool {
    login().is_some()
}

/// Tries the login saved now: what is wrong with it, for the keys page.
pub async fn check() -> CmdResult<()> {
    match login() {
        Some(login) => global()?.check(&login).await,
        None => Ok(()),
    }
}

/// The measured heights round tile `z/x/y`; `tiles` is the map tiles' folder. Waits until there is
/// a login that is not refused (the map drops the ask when the tile goes).
pub async fn tile(tiles: &Path, z: u32, x: u32, y: u32) -> CmdResult<Option<Vec<u8>>> {
    if z != ZOOM {
        return Ok(None);
    }
    global()?.wait(&tiles.with_file_name(FOLDER), crate::keys::saves(), login, x, y).await
}

fn file(folder: &Path, x: u32, y: u32) -> PathBuf {
    folder.join(format!("{x}-{y}.z"))
}

async fn kept(folder: &Path, x: u32, y: u32) -> Option<Vec<u8>> {
    let file = file(folder, x, y);
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::with_capacity(BYTES);
        flate2::read::ZlibDecoder::new(std::fs::File::open(&file).ok()?).read_to_end(&mut out).ok()?;
        crate::tiles::touch(&file);
        (out.len() == BYTES).then_some(out)
    })
    .await
    .ok()?
}

/// Writes an answer to disk behind the map's back, and trims the folder.
fn keep(folder: &Path, x: u32, y: u32, answer: Vec<u8>) {
    let (folder, file) = (folder.to_owned(), file(folder, x, y));
    tokio::task::spawn_blocking(move || {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&folder)?;
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            z.write_all(&answer)?;
            let tmp = file.with_extension("tmp");
            std::fs::write(&tmp, z.finish()?)?;
            std::fs::rename(&tmp, &file)
        };
        if let Err(e) = write() {
            log::warn!("measured heights not kept: {e}");
        }
        crate::tiles::trim_dir(&folder, crate::tiles::CAP_BYTES);
    });
}

#[cfg(test)]
mod tests {
    use rustradar_core::lm_heights::metres;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// The corners of `658_67`'s files as `scripts/flow.py` turns them back, which are the index's
    /// own `bbox`.
    #[test]
    fn places_on_the_swedish_grid() {
        for (lon, lat, east, north) in [
            (17.985_811_674_830_718, 59.302_082_397_195_1, 670_000.0, 6_577_500.0),
            (18.031_646_550_730_85, 59.323_488_590_049_71, 672_500.0, 6_580_000.0),
            (12.976_799_120_896_679, 55.591_736_170_879_955, 372_500.0, 6_162_500.0),
            (15.0, 60.436_277_195_793_26, 500_000.0, 6_700_000.0),
        ] {
            let [e, n] = sweref99tm(lon, lat);
            assert!((e - east).abs() < 0.001 && (n - north).abs() < 0.001, "{e} {n}");
        }
    }

    fn feature(collection: &str, day: &str, href: &str) -> serde_json::Value {
        serde_json::json!({"collection": collection, "properties": {"datetime": day}, "assets": {"data": {"href": href, "proj:bbox": BOUNDS}}})
    }

    /// 2 km round the test's tile in Stockholm.
    const BOUNDS: [f64; 4] = [673_000.0, 6_580_000.0, 675_000.0, 6_582_000.0];

    #[test]
    fn the_newest_file_of_each_square_is_read() {
        let index = serde_json::json!({"features": [
            feature("dsm-cog", "2023-05-09", "https://dl1.lantmateriet.se/old.tif"),
            feature("dsm-cog", "2025-05-31", "https://dl1.lantmateriet.se/new.tif"),
            feature("dtm-cog", "2022-10-10", "https://dl1.lantmateriet.se/ground.tif"),
            feature("dsm-cog", "2026-05-31", "https://dl1.lantmateriet.se.example.com/elsewhere.tif"),
        ]});
        let files = newest(index.to_string().as_bytes(), FILES).unwrap();
        assert_eq!(files.iter().map(|f| (f.url.as_str(), f.ground)).collect::<Vec<_>>(), [("https://dl1.lantmateriet.se/new.tif", false), ("https://dl1.lantmateriet.se/ground.tif", true)]);
        assert!(newest(b"busy", FILES).is_err());
    }

    /// A TIFF of 2 km by 2 km, 4 m a pixel, in one tile, whose height at a pixel is `height(x, y)`.
    fn tiff(height: impl Fn(usize, usize) -> f32) -> Vec<u8> {
        let mut out = b"II*\0\x08\0\0\0".to_vec();
        let tags: [(u16, u32); 10] =
            [(256, 500), (257, 500), (258, 32), (259, 1), (277, 1), (322, 512), (323, 512), (324, 8 + 2 + 12 * 10 + 4), (325, 512 * 512 * 4), (339, 3)];
        out.extend(10u16.to_le_bytes());
        for (tag, value) in tags {
            out.extend(tag.to_le_bytes());
            out.extend(4u16.to_le_bytes());
            out.extend(1u32.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out.extend([0; 4]);
        out.extend((0..512 * 512).flat_map(|i| height(i % 512, i / 512).to_le_bytes()));
        out
    }

    type Asked = Arc<Mutex<Vec<(String, bool)>>>;

    /// A server on this computer that notes each path asked for and whether it came with a login;
    /// `answer` gives a status, headers and the whole file, cut to the range.
    async fn server(answer: impl Fn(&str) -> (u16, String, Vec<u8>) + Send + Sync + 'static) -> (String, Asked) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let asked = Asked::default();
        let (noted, answer) = (Arc::clone(&asked), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (noted, answer) = (Arc::clone(&noted), Arc::clone(&answer));
                tokio::spawn(async move {
                    let (mut head, mut buf) = (Vec::new(), [0u8; 2048]);
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&head).to_ascii_lowercase();
                    let path = text.split_whitespace().nth(1).unwrap().to_owned();
                    noted.lock().unwrap().push((path.clone(), text.contains("authorization:")));
                    let (status, headers, mut body) = answer(&path);
                    if let Some((a, b)) = text.lines().find_map(|l| l.strip_prefix("range: bytes=")).and_then(|r| r.trim().split_once('-')) {
                        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                        body = body.get(a..(b + 1).min(body.len())).unwrap_or_default().to_vec();
                    }
                    let _ = socket.write_all(format!("HTTP/1.1 {status} x\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        (base, asked)
    }

    fn login() -> Login {
        ("test-user".into(), "test-password".into())
    }

    /// The tile that BOUNDS is round.
    const TILE: (u32, u32) = (36055, 19272);

    /// A tile from files on a server: the surface climbs eastwards over a level ground, the login
    /// goes to the files and not to the index.
    #[tokio::test]
    async fn a_tile_is_read_from_its_files() {
        let (index, plain) = server(|_| (500, String::new(), Vec::new())).await;
        let (files, asked) = server(|path| (206, String::new(), if path.contains("ground") { tiff(|_, _| 12.0) } else { tiff(|x, _| 20.0 + x as f32 * 0.1) })).await;
        let answer = serde_json::json!({"features": [feature("dsm-cog", "2025", &format!("{files}surface.tif")), feature("dtm-cog", "2025", &format!("{files}ground.tif"))]});
        let (index_of, _) = server(move |_| (200, String::new(), answer.to_string().into_bytes())).await;
        // an index that fails is no tile, and no login went to it
        assert!(matches!(Heights::new(&index, &files).unwrap().tile(&login(), TILE.0, TILE.1).await, Err(Failure::Other(_))));
        assert!(plain.lock().unwrap().iter().all(|(_, login)| !login));

        let heights = Heights::new(&index_of, &files).unwrap();
        let bytes = heights.tile(&login(), TILE.0, TILE.1).await.unwrap().expect("heights");
        assert_eq!(bytes.len(), BYTES);
        let at = |k: usize| metres(u16::from_le_bytes([bytes[2 * k], bytes[2 * k + 1]]));
        assert_eq!(at(ACROSS * ACROSS + 5), Some(12.0));
        // the middle of the tile, where it is on the Swedish grid
        let [lon, lat] = lon_lat(f64::from(TILE.0) + 0.5, f64::from(TILE.1) + 0.5, ZOOM);
        let east = sweref99tm(lon, lat)[0];
        let want = 20.0 + ((east - BOUNDS[0]) / 4.0).floor() * 0.1;
        let got = at(ACROSS * ACROSS / 2 + ACROSS / 2).unwrap();
        assert!((got - want).abs() < 0.16, "{got} for {want}");
        let n = asked.lock().unwrap().len();
        assert!(asked.lock().unwrap().iter().all(|(_, login)| *login));
        heights.tile(&login(), TILE.0 + 1, TILE.1).await.unwrap();
        assert_eq!(asked.lock().unwrap().len(), n, "the neighbour shares what was read");
    }

    /// The login goes to no address but the files', not along a redirect, and a refusal is told
    /// apart from a failure.
    #[tokio::test]
    async fn the_login_goes_nowhere_else() {
        let (other, elsewhere) = server(|_| (206, String::new(), vec![0; 64])).await;
        let to = other.clone();
        let (files, _) = server(move |path| match path {
            "/moved" => (302, format!("Location: {to}x\r\n"), Vec::new()),
            "/closed" => (403, String::new(), Vec::new()),
            _ => (401, String::new(), Vec::new()),
        })
        .await;
        let heights = Heights::new(&files, &files).unwrap();
        let read = async |url: String| heights.read(&login(), &url, 0, 16).await;
        assert!(matches!(read(format!("{other}x")).await, Err(Failure::Other(_))));
        assert!(matches!(read(format!("{files}moved")).await, Err(Failure::Other(_))));
        assert_eq!(read(format!("{files}closed")).await, Err(Failure::Refused(StatusCode::FORBIDDEN)));
        assert_eq!(read(format!("{files}x")).await, Err(Failure::Refused(StatusCode::UNAUTHORIZED)));
        assert_eq!(*elsewhere.lock().unwrap(), []);
        assert!(FILES.starts_with("https://") && FILES.ends_with('/'));
    }

    /// A refused login is not sent again, by any tile, until the keys are saved again.
    #[tokio::test]
    async fn a_refused_login_waits_for_the_next_save() {
        let (files, asked) = server(|_| (401, String::new(), Vec::new())).await;
        let answer = serde_json::json!({"features": [feature("dsm-cog", "2025", &format!("{files}surface.tif")), feature("dtm-cog", "2025", &format!("{files}ground.tif"))]});
        let (index, _) = server(move |_| (200, String::new(), answer.to_string().into_bytes())).await;
        let heights = Heights::new(&index, &files).unwrap();
        let (saves, nowhere) = (watch::Sender::new(0), Path::new("/nonexistent"));
        let wait = async |x| tokio::time::timeout(Duration::from_millis(300), heights.wait(nowhere, &saves, || Some(login()), x, TILE.1)).await;
        assert!(wait(TILE.0).await.is_err() && wait(TILE.0 + 1).await.is_err(), "still waiting");
        assert_eq!(asked.lock().unwrap().len(), 1);
        saves.send_modify(|n| *n += 1);
        assert!(wait(TILE.0).await.is_err());
        assert_eq!(asked.lock().unwrap().len(), 2);
    }

    /// Lantmäteriet's own index, and an open file beside the heights that is laid out as they are.
    #[tokio::test]
    #[ignore = "asks Lantmäteriet"]
    async fn live_index() {
        let heights = global().unwrap();
        let files = heights.square(4508, 2408).await.unwrap();
        assert!(files.iter().any(|f| f.ground) && files.iter().any(|f| !f.ground), "{files:?}");
        let open = files.iter().find(|f| !f.ground).unwrap().url.replace("/data/", "/pub/").replace("_dsm.tif", "_class.tif");
        let answer = heights.http.get(&open).header("Range", "bytes=0-131071").send().await.unwrap();
        let images = parse_tiff(&answer.bytes().await.unwrap()).unwrap();
        assert_eq!((images[0].width, images[0].tile_width, images[1].width), (10_000, 512, 5_000));
    }
}
