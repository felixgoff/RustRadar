//! Live ship positions (AIS) from VesselFinder's public map: the same binary
//! feed its own web map reads, asked for the area in view at the zoom in view.
//!
//! The server thins ships out by zoom, so a world view brings a couple of
//! thousand and a harbour close in brings every one there. It is a free map
//! with no key, used politely: one request at a time, at least `GAP` apart,
//! an area already fetched within `REUSE` is answered from memory, and a
//! refusal or failure backs off. Ships are credited to VesselFinder where they
//! are shown.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::CmdResult;

const URL: &str = "https://www.vesselfinder.com/api/pub/mp3";
/// The feed answers browsers; a plain client is turned away.
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const REFERER: &str = "https://www.vesselfinder.com/";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
/// An area within the last one fetched, at the same zoom, is answered from it for this long.
const REUSE: Duration = Duration::from_secs(10);
/// Minimum gap between any two requests.
const GAP: Duration = Duration::from_secs(2);
const BACKOFF_BASE: Duration = Duration::from_secs(10);
const BACKOFF_MAX: Duration = Duration::from_secs(600);
/// Coordinates in the feed are degrees times this.
const SCALE: f64 = 600_000.0;
/// The zooms asked for (OpenLayers zooms, 256 px tiles). The feed answers
/// with no ships at all from 17 up, while 16 already has every ship in view
/// with its dimensions, so closer views ask at 16.
const MIN_ZOOM: u8 = 2;
const MAX_ZOOM: u8 = 16;
/// At and below this zoom the site asks for the whole width of the world.
const WORLD_ZOOM: u8 = 3;
/// Above this zoom each ship carries its name, dimensions and true heading.
const DIMS_ZOOM: u8 = 13;
/// The map's own latitude limits.
const SOUTH_LIMIT: f64 = -85.0;
const NORTH_LIMIT: f64 = 89.0;
/// The site's full-width longitude span, ±179.99°.
const WORLD_LON: i64 = 107_994_000;
/// Each side of the view is widened by this share, so small pans reuse the answer.
const PAD: f64 = 0.1;
/// The feed answers an area more than about 30 map tiles (256 px) a side at
/// the zoom asked with next to nothing: a tilted or ultrawide view can be
/// that big. Areas are kept within this many tiles a side.
const MAX_SPAN_TILES: f64 = 26.0;
/// From this zoom up the feed carries ships' dimensions (for hulls and models).
const DETAIL_ZOOM: u8 = 14;

// A ship on the map, an AIS navigational status, and what VesselFinder knows about one ship
// (values the feed leaves out, or gives as 0 where 0 means "not known", are `None`):
// `rustradar_core::model`.
pub use rustradar_core::model::{NavStatus, Ship, ShipDetails};

/// Big-endian reads that stop at the end of the buffer instead of panicking.
struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let end = self.at.checked_add(N)?;
        let bytes = self.buf.get(self.at..end)?.try_into().ok()?;
        self.at = end;
        Some(bytes)
    }
    fn i8(&mut self) -> Option<i8> {
        self.take::<1>().map(i8::from_be_bytes)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take::<2>().map(u16::from_be_bytes)
    }
    fn i16(&mut self) -> Option<i16> {
        self.take::<2>().map(i16::from_be_bytes)
    }
    fn i32(&mut self) -> Option<i32> {
        self.take::<4>().map(i32::from_be_bytes)
    }
    /// A ship's id: the low four bytes, then the high one.
    fn id(&mut self) -> Option<u64> {
        let low = self.take::<4>().map(u32::from_be_bytes)?;
        let [high] = self.take::<1>()?;
        Some(u64::from(high) << 32 | u64::from(low))
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        let end = self.at.checked_add(n)?;
        (end <= self.buf.len()).then(|| self.at = end)
    }
    fn done(&self) -> bool {
        self.at >= self.buf.len()
    }
}

/// One record; `None` when the buffer ends inside it.
fn record(r: &mut Reader, zoom: u8, selected: u64) -> Option<Option<Ship>> {
    let w = r.u16()?;
    let id = r.id()?;
    let lat = f64::from(r.i32()?) / SCALE;
    let lon = f64::from(r.i32()?) / SCALE;
    let is_selected = selected != 0 && id == selected;
    if is_selected {
        r.skip(6)?; // course, speed and a spare
    }
    r.skip(1)?; // td
    let name_len = if zoom > DIMS_ZOOM { usize::try_from(r.i8()?).ok()? } else { 0 };
    let end = r.at.checked_add(name_len)?;
    let name_bytes = r.buf.get(r.at..end)?;
    r.at = end;
    if is_selected {
        r.skip(4)?; // timestamp
    }
    let kind = ((w & 0x00F0) >> 4) as u8;
    let icon = ((w & 0x3F00) >> 8) as u8;
    let sar = w & 2 != 0;
    let mut heading = (icon < 32).then(|| f32::from(icon) * 11.25);
    let mut dims = None;
    if zoom > DIMS_ZOOM {
        let [bow, stern, port, stbd, hdg] = [r.i16()?, r.i16()?, r.i16()?, r.i16()?, r.i16()?];
        let (b, s, p, t) = (i32::from(bow), i32::from(stern), i32::from(port), i32::from(stbd));
        if b >= 0 && s >= 0 && p >= 0 && t >= 0 && b + s > 0 && p + t > 0 && b + s <= 500 && p < 63 && t < 63 {
            dims = Some([bow as u16, stern as u16, port as u16, stbd as u16]);
        }
        if (0..=360).contains(&hdg) {
            heading = Some(f32::from(hdg) % 360.0);
        }
    } else if sar {
        r.skip(2)?; // altitude
    }
    if !(lat.abs() <= 90.0 && lon.abs() <= 180.0) || id == 0 {
        return Some(None);
    }
    let name: String = name_bytes.iter().map(|&b| b as char).collect();
    Some(Some(Ship {
        id,
        lat,
        lon,
        name: name.trim().to_owned(),
        kind,
        size: if zoom > 6 {
            match w & 0xC000 {
                0xC000 => 2,
                0x8000 => 0,
                _ => 1,
            }
        } else {
            1
        },
        heading,
        old: w & 1 != 0,
        dims,
        frames: Vec::new(),
    }))
}

/// Decodes a response asked for at `zoom` (the feed's zoom, which decides
/// what each record carries). Stops at a truncated record.
pub fn parse(buf: &[u8], zoom: u8) -> Vec<Ship> {
    // a header shorter than its own minimum carries no extra fields
    let extra = if buf.len() >= 12 {
        usize::from(u16::from_be_bytes([buf[1], buf[2]]))
    } else {
        0
    };
    let mut r = Reader { buf, at: extra };
    let Some(selected) = r.id() else { return Vec::new() };
    let mut ships = Vec::new();
    while !r.done() {
        match record(&mut r, zoom, selected) {
            Some(Some(ship)) => ships.push(ship),
            Some(None) => {}
            None => break,
        }
    }
    ships
}

/// The zoom and area to ask for, within what the feed answers (see
/// `MAX_SPAN_TILES`), padding included: a view too big for its zoom is asked at
/// a lower one (fewer ships, but all of the view), except that close in, where
/// ships come with their dimensions, the area is cut down around its centre.
pub fn fit_view(west: f64, south: f64, east: f64, north: f64, zoom: u8) -> (u8, [f64; 4]) {
    let width = if east >= west { east - west } else { east + 360.0 - west };
    let height = (north - south).abs();
    let max = |z: u8| MAX_SPAN_TILES * 360.0 / 2f64.powi(i32::from(z)) / (1.0 + 2.0 * PAD);
    let mut zoom = zoom;
    while zoom > WORLD_ZOOM && (width > max(zoom) || height > max(zoom)) {
        if zoom != DETAIL_ZOOM {
            zoom -= 1;
            continue;
        }
        let limit = max(zoom);
        let centre_lon = west + width / 2.0;
        let centre_lat = (south + north) / 2.0;
        let (w, h) = (width.min(limit) / 2.0, height.min(limit) / 2.0);
        let wrap = |lon: f64| (lon + 540.0).rem_euclid(360.0) - 180.0;
        return (zoom, [wrap(centre_lon - w), centre_lat - h, wrap(centre_lon + w), centre_lat + h]);
    }
    (zoom, [west, south, east, north])
}

/// The feed's zoom for a deck.gl zoom: deck.gl's tiles are 512 px, the map's 256.
pub fn feed_zoom(deck_zoom: f64) -> u8 {
    if !deck_zoom.is_finite() {
        return MIN_ZOOM;
    }
    (deck_zoom + 1.0).floor().clamp(f64::from(MIN_ZOOM), f64::from(MAX_ZOOM)) as u8
}

/// One request's area, in the feed's integer units: `[west, south, east, north]`.
type Bbox = [i64; 4];

fn units(deg: f64) -> i64 {
    (deg * SCALE).round() as i64
}

/// The areas to ask for: one, or two when the view crosses the antimeridian;
/// the whole width of the world zoomed out.
pub fn areas(west: f64, south: f64, east: f64, north: f64, zoom: u8) -> Result<Vec<Bbox>, String> {
    if ![west, south, east, north].iter().all(|v| v.is_finite()) {
        return Err("not an area".into());
    }
    let (mut south, mut north) = (south.min(north), south.max(north));
    let mut width = if east >= west { east - west } else { east + 360.0 - west };
    if zoom > WORLD_ZOOM {
        let pad_lat = (north - south) * PAD;
        south -= pad_lat;
        north += pad_lat;
        width += 2.0 * width * PAD;
    }
    let south = south.clamp(SOUTH_LIMIT, NORTH_LIMIT);
    let north = north.clamp(SOUTH_LIMIT, NORTH_LIMIT);
    if north <= south {
        return Err("the area is off the map".into());
    }
    let (s, n) = (units(south), units(north));
    if zoom <= WORLD_ZOOM || width >= 359.0 {
        return Ok(vec![[-WORLD_LON, s, WORLD_LON, n]]);
    }
    let centre = west + (if east >= west { east - west } else { east + 360.0 - west }) / 2.0;
    let wrap = |lon: f64| (lon + 540.0).rem_euclid(360.0) - 180.0;
    let (w, e) = (wrap(centre - width / 2.0), wrap(centre + width / 2.0));
    Ok(if w <= e {
        vec![[units(w), s, units(e), n]]
    } else {
        vec![[units(w), s, units(180.0) - 1, n], [units(-180.0), s, units(e), n]]
    })
}

fn url(bbox: &Bbox, zoom: u8, nonce: u32) -> String {
    let [w, s, e, n] = bbox;
    if zoom <= WORLD_ZOOM {
        format!("{URL}?bbox={w},{s},{e},{n}&zoom={zoom}&mmsi=0&mcbe=1")
    } else {
        format!("{URL}?bbox={w},{s},{e},{n}&zoom={zoom}&mmsi=0&ref={}&mcbe=1", nonce % 100_000)
    }
}

/// What was fetched last, and the politeness bookkeeping.
#[derive(Default)]
struct Cache {
    last: Option<Fetched>,
    /// No request before this moment.
    next: Option<Instant>,
    /// No requests before this: the last ones failed or were refused.
    blocked_until: Option<Instant>,
    failures: u32,
    /// How many views were asked for ([`in_view`]).
    views: u64,
}

struct Fetched {
    at: Instant,
    zoom: u8,
    areas: Vec<Bbox>,
    ships: Vec<Ship>,
}

impl Fetched {
    /// Whether this answer already covers `areas` at `zoom`.
    fn covers(&self, zoom: u8, areas: &[Bbox]) -> bool {
        zoom == self.zoom
            && areas.iter().all(|[w, s, e, n]| {
                self.areas
                    .iter()
                    .any(|[fw, fs, fe, fnorth]| fw <= w && fs <= s && fe >= e && fnorth >= n)
            })
    }
}

impl Cache {
    fn fresh(&self, zoom: u8, areas: &[Bbox]) -> Option<Vec<Ship>> {
        let last = self.last.as_ref()?;
        (last.at.elapsed() < REUSE && last.covers(zoom, areas)).then(|| last.ships.clone())
    }

    fn failed(&mut self, retry_after: Option<Duration>) {
        self.failures = self.failures.saturating_add(1);
        let doubling = BACKOFF_BASE.saturating_mul(1 << self.failures.min(8).saturating_sub(1));
        let wait = retry_after.unwrap_or(doubling).min(BACKOFF_MAX);
        self.blocked_until = Some(Instant::now() + wait);
    }

    fn succeeded(&mut self) {
        self.failures = 0;
        self.blocked_until = None;
    }

    /// Reserves the next request slot; returns how long to wait for it.
    fn reserve(&mut self) -> Duration {
        let now = Instant::now();
        let at = self.next.filter(|t| *t > now).unwrap_or(now);
        self.next = Some(at + GAP);
        at - now
    }

    /// Takes the next request slot for the `view`th view asked for if it is due; returns how long
    /// to wait if not. A view gives its turn up to a newer one: nobody waits for its ships any more.
    fn turn(&mut self, view: u64) -> Result<Duration, String> {
        if view != self.views {
            return Err("a newer view was asked for".into());
        }
        let wait = self.next.map_or(Duration::ZERO, |t| t.saturating_duration_since(Instant::now()));
        if wait.is_zero() {
            self.reserve();
        }
        Ok(wait)
    }
}

fn state() -> &'static tokio::sync::Mutex<Cache> {
    static CACHE: OnceLock<tokio::sync::Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Held for the whole of a fetch: one at a time.
fn in_flight() -> &'static tokio::sync::Mutex<()> {
    static GATE: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    GATE.get_or_init(Default::default)
}

fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let c = fr24::client_builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .gzip(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(CLIENT.get_or_init(|| c))
}

fn nonce() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
        .unwrap_or_default()
}

async fn request(url: &str) -> Result<Vec<u8>, (String, Option<Duration>)> {
    let call = crate::devlog::start("VesselFinder", "GET", url, None);
    let answer = fetch_bytes(url).await;
    if let Some(c) = call {
        match &answer {
            Ok(body) => c.finish(200, body),
            Err((e, _)) => c.fail(e),
        }
    }
    answer
}

async fn fetch_bytes(url: &str) -> Result<Vec<u8>, (String, Option<Duration>)> {
    let response = client()
        .map_err(|e| (e, None))?
        .get(url)
        .header("accept", "*/*")
        .header("referer", REFERER)
        .send()
        .await
        .map_err(|e| (format!("can't reach VesselFinder: {e}"), None))?;
    let status = response.status();
    if !status.is_success() {
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let message = if status.as_u16() == 429 {
            "VesselFinder asked us to slow down".to_owned()
        } else {
            format!("VesselFinder answered {status}")
        };
        return Err((message, retry_after));
    }
    let body = response.bytes().await.map_err(|e| (e.to_string(), None))?;
    if body.len() < 4 {
        return Err(("VesselFinder sent an empty answer".into(), None));
    }
    Ok(body.to_vec())
}

// ------------------------------------------------------------- names

/// Names seen so far by ship: the feed sends them close in only, the ship cards always.
fn names() -> &'static std::sync::Mutex<HashMap<u64, String>> {
    static N: OnceLock<std::sync::Mutex<HashMap<u64, String>>> = OnceLock::new();
    N.get_or_init(Default::default)
}

/// Remembers the names `ships` came with, and gives the ones without theirs where it is known.
fn name(ships: &mut [Ship]) {
    let mut names = names().lock().unwrap_or_else(|e| e.into_inner());
    for ship in ships {
        if !ship.name.is_empty() {
            names.insert(ship.id, ship.name.clone());
        } else if let Some(known) = names.get(&ship.id) {
            ship.name.clone_from(known);
        }
    }
}

// ------------------------------------------------------------ motion

/// The feed gives no speed or course, only where each ship is: they are
/// worked out here from where it was when last seen to move.
struct Track {
    lat: f64,
    lon: f64,
    /// When this position was first seen, Unix ms.
    since: i64,
    /// Last seen at all, for forgetting ships out of view.
    seen: i64,
    /// Speed (m/s) and course (degrees), once seen to move.
    velocity: Option<(f64, f64)>,
}

/// Faster than any ship (about 50 knots): a jump, not a voyage.
const MAX_SHIP_SPEED: f64 = 26.0;
/// Moves seen further apart than this say little about the speed now.
const MAX_TRACK_GAP_MS: i64 = 20 * 60_000;
/// Ships out of sight this long are forgotten.
const FORGET_MS: i64 = 30 * 60_000;

fn tracks() -> &'static std::sync::Mutex<HashMap<u64, Track>> {
    static T: OnceLock<std::sync::Mutex<HashMap<u64, Track>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn unix_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Updates what is known of each ship's motion and gives the moving ones frames.
fn track(ships: &mut [Ship], now: i64) {
    let mut tracks = tracks().lock().unwrap_or_else(|e| e.into_inner());
    for ship in ships.iter_mut() {
        let here = (ship.lat, ship.lon);
        let t = tracks.entry(ship.id).or_insert(Track { lat: ship.lat, lon: ship.lon, since: now, seen: now, velocity: None });
        t.seen = now;
        let moved = crate::rail_motion::distance((t.lat, t.lon), here);
        if moved > 3.0 {
            let dt = now - t.since;
            let speed = moved / (dt.max(1) as f64 / 1000.0);
            t.velocity = ((5_000..=MAX_TRACK_GAP_MS).contains(&dt) && speed <= MAX_SHIP_SPEED)
                .then(|| (speed, crate::rail_motion::course((t.lat, t.lon), here)));
            (t.lat, t.lon, t.since) = (ship.lat, ship.lon, now);
        } else if now - t.since > MAX_TRACK_GAP_MS {
            // still for a long while: moored or anchored
            t.velocity = None;
        }
        ship.frames = match t.velocity {
            Some((speed, course)) if !ship.old && speed > 0.2 => {
                crate::rail_motion::frames(ship.lat, ship.lon, t.since, Some(speed), Some(course), now)
            }
            _ => Vec::new(),
        };
    }
    tracks.retain(|_, t| now - t.seen < FORGET_MS);
}

/// Ships in an area (degrees; `west > east` crosses the antimeridian) at a
/// deck.gl zoom, as many as VesselFinder shows at that zoom.
pub async fn in_view(west: f64, south: f64, east: f64, north: f64, zoom: f64) -> CmdResult<Vec<Ship>> {
    let (zoom, [west, south, east, north]) = fit_view(west, south, east, north, feed_zoom(zoom));
    let areas = areas(west, south, east, north, zoom)?;
    let view = {
        let mut cache = state().lock().await;
        cache.views += 1;
        cache.views
    };
    let _gate = in_flight().lock().await;
    let mut ships: Vec<Ship> = Vec::new();
    {
        let cache = state().lock().await;
        if let Some(hit) = cache.fresh(zoom, &areas) {
            return Ok(hit);
        }
        if let Some(until) = cache.blocked_until {
            let left = until.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                return Err(format!("VesselFinder is resting; retrying in {} s", left.as_secs().max(1)));
            }
        }
    }
    for area in &areas {
        loop {
            let wait = state().lock().await.turn(view)?;
            if wait.is_zero() {
                break;
            }
            tokio::time::sleep(wait).await;
        }
        match request(&url(area, zoom, nonce())).await {
            Ok(body) => ships.extend(parse(&body, zoom)),
            Err((e, retry_after)) => {
                state().lock().await.failed(retry_after);
                return Err(e);
            }
        }
    }
    // two halves of a view across the antimeridian can both carry a ship on it
    if areas.len() > 1 {
        let mut seen = std::collections::HashSet::new();
        ships.retain(|s| seen.insert(s.id));
    }
    name(&mut ships);
    track(&mut ships, unix_ms());
    let mut cache = state().lock().await;
    cache.succeeded();
    cache.last = Some(Fetched { at: Instant::now(), zoom, areas, ships: ships.clone() });
    Ok(ships)
}

// One ship's particulars, from the card VesselFinder's map opens on a click.

const CLICK_URL: &str = "https://www.vesselfinder.com/api/pub/click3";
/// A ship's card is answered from memory for this long.
const DETAILS_REUSE: Duration = Duration::from_secs(60);

/// The AIS navigational status's wording; none for "not defined" (15), the
/// reserved codes and anything out of range.
fn nav_status(code: i64) -> Option<NavStatus> {
    let label = match code {
        0 => "Under way using engine",
        1 => "At anchor",
        2 => "Not under command",
        3 => "Restricted manoeuvrability",
        4 => "Constrained by draught",
        5 => "Moored",
        6 => "Aground",
        7 => "Engaged in fishing",
        8 => "Under way sailing",
        11 => "Towing astern",
        12 => "Pushing ahead or towing alongside",
        14 => "Emergency beacon active",
        _ => return None,
    };
    Some(NavStatus { code: code as u8, label: label.to_owned() })
}

/// A number the feed may send as a number or a string; `None` for anything else.
fn number(v: &serde_json::Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

/// A number where 0 (or less) means "not known".
fn positive(v: &serde_json::Value, key: &str) -> Option<f64> {
    number(v, key).filter(|n| *n > 0.0)
}

fn text(v: &serde_json::Value, key: &str) -> Option<String> {
    let s = v.get(key)?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// Reads VesselFinder's ship card.
pub fn parse_details(body: &[u8]) -> Result<ShipDetails, String> {
    let v: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("VesselFinder sent an unreadable ship card: {e}"))?;
    if !v.is_object() {
        return Err("VesselFinder sent an unreadable ship card".into());
    }
    let mmsi = positive(&v, "mmsi").map_or(0, |n| n as u32);
    let satellite = v.get("sl").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let reported = positive(&v, "ts").map(|t| t as i64);
    let by_satellite = positive(&v, "slts").map(|t| t as i64);
    Ok(ShipDetails {
        // a ship that never broadcast its name is listed under its MMSI
        name: text(&v, "name").filter(|n| *n != mmsi.to_string()),
        imo: positive(&v, "imo").map(|n| n as u32),
        mmsi,
        type_label: text(&v, "type").filter(|t| !t.eq_ignore_ascii_case("unknown type")),
        flag: text(&v, "country"),
        flag_code: text(&v, "a2").map(|c| c.to_uppercase()),
        length_m: positive(&v, "al"),
        beam_m: positive(&v, "aw"),
        // decimetres
        draught_m: positive(&v, "draught").map(|d| d / 10.0),
        max_draught_m: positive(&v, "drm"),
        gross_tonnage: positive(&v, "gt").map(|n| n as u32),
        deadweight: positive(&v, "dw").map(|n| n as u32),
        year_built: positive(&v, "y").filter(|y| *y >= 1800.0 && *y < 2200.0).map(|y| y as u16),
        destination: text(&v, "dest"),
        eta_unix: positive(&v, "etaTS").map(|t| t as i64),
        // AIS's own "not available": 102.3 kn and 360°
        speed_kn: number(&v, "ss").filter(|s| (0.0..102.3).contains(s)),
        course_deg: number(&v, "cu").filter(|c| (0.0..360.0).contains(c)),
        nav_status: number(&v, ".ns").and_then(|c| nav_status(c as i64)),
        // a satellite fix has its own time
        position_unix: if satellite { by_satellite.or(reported) } else { reported },
        satellite,
        photo_id: text(&v, "pic"),
        sar: number(&v, "m9") == Some(1.0) || mmsi.to_string().starts_with("111"),
    })
}

fn details_cache() -> &'static tokio::sync::Mutex<HashMap<u64, (Instant, ShipDetails)>> {
    static CACHE: OnceLock<tokio::sync::Mutex<HashMap<u64, (Instant, ShipDetails)>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// One ship's particulars, voyage and last report. Shares the map feed's
/// spacing and backoff (it is the same host); a ship asked for within a minute
/// is answered from memory.
pub async fn details(id: u64) -> CmdResult<ShipDetails> {
    if id == 0 {
        return Err("not a ship".into());
    }
    {
        let mut cache = details_cache().lock().await;
        cache.retain(|_, (at, _)| at.elapsed() < DETAILS_REUSE);
        if let Some((_, hit)) = cache.get(&id) {
            return Ok(hit.clone());
        }
    }
    let wait = {
        let mut cache = state().lock().await;
        if let Some(until) = cache.blocked_until {
            let left = until.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                return Err(format!("VesselFinder is resting; retrying in {} s", left.as_secs().max(1)));
            }
        }
        cache.reserve()
    };
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
    let body = match request(&format!("{CLICK_URL}/{id}")).await {
        Ok(body) => body,
        Err((e, retry_after)) => {
            state().lock().await.failed(retry_after);
            return Err(e);
        }
    };
    state().lock().await.succeeded();
    let details = parse_details(&body)?;
    if let Some(name) = &details.name {
        names().lock().unwrap_or_else(|e| e.into_inner()).insert(id, name.clone());
    }
    details_cache().lock().await.insert(id, (Instant::now(), details.clone()));
    Ok(details)
}

#[cfg(test)]
mod tests {
    use super::*;

    const Z2: &[u8] = include_bytes!("../tests/data/vesselfinder-z2.bin");
    const Z3: &[u8] = include_bytes!("../tests/data/vesselfinder-z3.bin");
    const Z5: &[u8] = include_bytes!("../tests/data/vesselfinder-z5.bin");
    const Z8: &[u8] = include_bytes!("../tests/data/vesselfinder-z8.bin");
    const Z9: &[u8] = include_bytes!("../tests/data/vesselfinder-z9.bin");
    const Z14: &[u8] = include_bytes!("../tests/data/vesselfinder-z14.bin");

    /// Parses like `parse` but also says where it stopped.
    fn parse_to_end(buf: &[u8], zoom: u8) -> (usize, usize) {
        let start = 5 + usize::from(u16::from_be_bytes([buf[1], buf[2]]));
        let mut r = Reader { buf, at: start };
        let mut n = 0;
        while !r.done() {
            record(&mut r, zoom, 0).expect("record cut short");
            n += 1;
        }
        (n, r.at)
    }

    #[test]
    fn decodes_the_samples_to_the_end() {
        for (buf, zoom, count) in [(Z2, 2, 1223), (Z3, 3, 1968), (Z5, 5, 782), (Z8, 8, 980), (Z9, 9, 746), (Z14, 14, 332)] {
            let (n, end) = parse_to_end(buf, zoom);
            assert_eq!((n, end), (count, buf.len()), "zoom {zoom}");
            let ships = parse(buf, zoom);
            assert!(ships.len() <= count && ships.len() > count * 9 / 10, "zoom {zoom}: {}", ships.len());
            for s in &ships {
                assert!(s.lat.abs() <= 90.0 && s.lon.abs() <= 180.0);
                assert!(s.heading.is_none_or(|h| (0.0..360.0).contains(&h)));
                assert!(s.size <= 2 && s.kind < 16);
            }
        }
    }

    #[test]
    fn names_come_close_in_and_are_kept_further_out() {
        let mut close = parse(Z14, 14);
        assert!(close.iter().filter(|s| !s.name.is_empty()).count() > 300);
        let mut wide = parse(Z9, 9);
        assert!(wide.iter().all(|s| s.name.is_empty()));
        name(&mut close);
        name(&mut wide);
        // the same ship has the same id at every zoom
        let named: Vec<_> = wide.iter().filter(|s| !s.name.is_empty()).collect();
        assert!(named.len() > 40, "{}", named.len());
        assert!(named.iter().all(|s| close.iter().any(|c| c.id == s.id && c.name == s.name)));
    }

    #[test]
    fn sizes_and_headings() {
        // zoomed out every ship is medium; close in there are all three
        assert!(parse(Z5, 5).iter().all(|s| s.size == 1));
        let z8 = parse(Z8, 8);
        for size in 0..=2 {
            assert!(z8.iter().any(|s| s.size == size), "size {size}");
        }
        let world = parse(Z3, 3);
        let moving = world.iter().filter(|s| s.heading.is_some()).count();
        assert!(moving > 1000 && moving < world.len(), "{moving}");
        // the common types are all there
        for kind in [3, 4, 6, 8] {
            assert!(world.iter().any(|s| s.kind == kind), "kind {kind}");
        }
        assert!(world.iter().all(|s| s.dims.is_none()));
    }

    #[test]
    fn close_in_ships_have_dimensions() {
        let harbour = parse(Z14, 14);
        let sized: Vec<_> = harbour.iter().filter_map(|s| s.dims).collect();
        assert!(sized.len() > harbour.len() / 2, "{} of {}", sized.len(), harbour.len());
        for [bow, stern, port, stbd] in sized {
            assert!(bow + stern > 0 && bow + stern <= 500 && port < 63 && stbd < 63);
        }
        // moored ships have no icon heading, but many report a true heading
        assert!(harbour.iter().filter(|s| s.heading.is_some()).count() > 3);
    }

    #[test]
    fn survives_truncation_and_junk() {
        for cut in [0, 1, 3, 4, 11, 12, 16, 17, 30, Z14.len() / 2, Z14.len() - 1] {
            let ships = parse(&Z14[..cut], 14);
            assert!(ships.len() <= 332);
        }
        // the zoom decides the record layout: the wrong one must not panic
        let _ = parse(Z2, 14);
        let _ = parse(Z14, 2);
        let junk: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let _ = parse(&junk, 9);
        let _ = parse(&junk, 15);
        assert!(parse(&[0x43, 0, 0, 0], 3).is_empty());
    }

    #[test]
    fn zooms_and_areas() {
        assert_eq!(feed_zoom(0.5), 2);
        assert_eq!(feed_zoom(2.9), 3);
        assert_eq!(feed_zoom(13.2), 14);
        assert_eq!(feed_zoom(25.0), 16);
        // the feed is empty from 17 up
        assert_eq!(feed_zoom(16.4), 16);
        assert_eq!(feed_zoom(f64::NAN), 2);

        // zoomed out: the site's full-width form, no nonce
        let world = areas(-30.0, -70.0, 60.0, 80.0, 3).unwrap();
        assert_eq!(world, vec![[-WORLD_LON, units(-70.0), WORLD_LON, units(80.0)]]);
        assert!(!url(&world[0], 3, 7).contains("ref="));
        assert!(url(&world[0], 5, 123_456).contains("&ref=23456&"));

        // a regional view, padded and clamped to the map
        let [[w, s, e, n]] = areas(4.0, 51.0, 5.0, 52.0, 9).unwrap()[..] else { panic!() };
        assert_eq!((w, s, e, n), (units(3.9), units(50.9), units(5.1), units(52.1)));
        let polar = areas(-10.0, 80.0, 10.0, 90.0, 6).unwrap();
        assert_eq!(polar[0][3], units(NORTH_LIMIT));

        // across the antimeridian: two requests, either side of it
        let pacific = areas(170.0, -20.0, -170.0, 0.0, 6).unwrap();
        assert_eq!(pacific.len(), 2);
        assert!(pacific[0][0] < units(170.0) && pacific[0][2] < units(180.0));
        assert!(pacific[1][0] == units(-180.0) && pacific[1][2] > units(-170.0));

        assert!(areas(f64::NAN, 0.0, 1.0, 1.0, 9).is_err());
        assert!(areas(0.0, 89.5, 1.0, 89.9, 9).is_err());
    }

    #[test]
    fn reuses_a_covering_answer() {
        let fetched = Fetched {
            at: Instant::now(),
            zoom: 9,
            areas: areas(4.0, 51.0, 5.0, 52.0, 9).unwrap(),
            ships: Vec::new(),
        };
        assert!(fetched.covers(9, &areas(4.05, 51.05, 4.95, 51.95, 9).unwrap()));
        assert!(!fetched.covers(10, &areas(4.05, 51.05, 4.95, 51.95, 10).unwrap()));
        assert!(!fetched.covers(9, &areas(4.5, 51.0, 5.5, 52.0, 9).unwrap()));
    }

    #[test]
    fn backs_off_after_failures() {
        let mut cache = Cache::default();
        assert!(cache.reserve().is_zero());
        assert!(cache.reserve() >= GAP - Duration::from_millis(50));
        cache.failed(None);
        let first = cache.blocked_until.unwrap();
        cache.failed(None);
        assert!(cache.blocked_until.unwrap() > first);
        cache.failed(Some(Duration::from_secs(5_000)));
        assert!(cache.blocked_until.unwrap() <= Instant::now() + BACKOFF_MAX);
        cache.succeeded();
        assert!(cache.blocked_until.is_none());
    }

    #[test]
    fn the_newest_view_goes_first() {
        let mut cache = Cache { views: 1, ..Default::default() };
        assert!(cache.turn(1).unwrap().is_zero());
        cache.views = 2;
        assert!(cache.turn(2).unwrap() > Duration::ZERO, "one request at a time, two seconds apart");
        // a third one comes while the second waits, and gets its turn when it is due
        cache.views = 3;
        cache.next = Some(Instant::now());
        assert!(cache.turn(2).is_err());
        assert!(cache.turn(3).unwrap().is_zero());
    }

    const COSCO: &str = r#"{"mmsi":477135600,"ss":4.7,"country":"Singapore","imo":9472189,"al":366,"pic":"9472189-477135600-299be9811ce3bed383f282988903c896","dest":"UKSOU","type":"Container Ship","m9":0,"gt":141823,"a2":"sg","r":2,"cu":88.5,"dw":140146,".ns":0,"etaTS":1793300400,"draught":93,"aw":48,"slp":false,"name":"COSCO EXCELLENCE","y":2012,"sl":false,"drm":"15.5","scn":0,"ts":1791837457}"#;
    const MARAN: &str = r#"{"mmsi":311027700,"country":"Bahamas","imo":9438858,"pic":"9438858-311027700-a3b9df2ac00f8c75f52175a724744580","dest":"CAPTAIN OF","type":"Crude Oil Tanker","dw":109290,"etaTS":1791808200,"sl":true,"drm":"15.0","scn":0,"ss":0.3,"al":249,"m9":0,"gt":66563,"slts":1791837386,"a2":"bs","r":2,"cu":146.5,".ns":0,"draught":92,"aw":44,"slp":false,"name":"MARAN AMUNDSEN","y":2010,"ts":1791835274}"#;

    #[test]
    fn reads_ship_cards() {
        let cosco = parse_details(COSCO.as_bytes()).unwrap();
        assert_eq!(
            cosco,
            ShipDetails {
                name: Some("COSCO EXCELLENCE".into()),
                imo: Some(9_472_189),
                mmsi: 477_135_600,
                type_label: Some("Container Ship".into()),
                flag: Some("Singapore".into()),
                flag_code: Some("SG".into()),
                length_m: Some(366.0),
                beam_m: Some(48.0),
                draught_m: Some(9.3),
                max_draught_m: Some(15.5),
                gross_tonnage: Some(141_823),
                deadweight: Some(140_146),
                year_built: Some(2012),
                destination: Some("UKSOU".into()),
                eta_unix: Some(1_793_300_400),
                speed_kn: Some(4.7),
                course_deg: Some(88.5),
                nav_status: Some(NavStatus { code: 0, label: "Under way using engine".into() }),
                position_unix: Some(1_791_837_457),
                satellite: false,
                photo_id: Some("9472189-477135600-299be9811ce3bed383f282988903c896".into()),
                sar: false,
            }
        );
        let json = serde_json::to_value(&cosco).unwrap();
        for key in ["typeLabel", "flagCode", "lengthM", "maxDraughtM", "grossTonnage", "etaUnix", "navStatus", "positionUnix", "photoId"] {
            assert!(json.get(key).is_some(), "{key}");
        }

        // a satellite fix carries its own, newer time
        let maran = parse_details(MARAN.as_bytes()).unwrap();
        assert!(maran.satellite);
        assert_eq!(maran.position_unix, Some(1_791_837_386));
        assert_eq!(maran.destination.as_deref(), Some("CAPTAIN OF"));
        assert_eq!((maran.length_m, maran.beam_m, maran.draught_m, maran.max_draught_m), (Some(249.0), Some(44.0), Some(9.2), Some(15.0)));
        assert_eq!((maran.speed_kn, maran.course_deg), (Some(0.3), Some(146.5)));
        assert_eq!((maran.flag_code.as_deref(), maran.year_built, maran.imo), (Some("BS"), Some(2010), Some(9_438_858)));
    }

    #[test]
    fn unknowns_are_none() {
        let bare = parse_details(br#"{"mmsi":111232506,"ss":102.3,"cu":360,"imo":0,"al":0,"aw":0,"draught":0,"drm":"","gt":0,"dw":0,"y":0,"pic":"","dest":" ","etaTS":0,".ns":15,"m9":1,"name":"","sl":true,"ts":1791837457}"#).unwrap();
        assert_eq!(bare.name, None);
        assert_eq!((bare.speed_kn, bare.course_deg, bare.imo, bare.length_m, bare.draught_m, bare.max_draught_m), (None, None, None, None, None, None));
        assert_eq!((bare.gross_tonnage, bare.deadweight, bare.year_built, bare.photo_id, bare.destination, bare.eta_unix), (None, None, None, None, None, None));
        assert_eq!(bare.nav_status, None);
        // satellite without its own time keeps the report's
        assert_eq!(bare.position_unix, Some(1_791_837_457));
        assert!(bare.sar);
        // a ship VesselFinder knows nothing about, as it answers live
        let unknown = parse_details(br#"{"mmsi":477135600,"ss":-1,"country":"Hong Kong","imo":0,"al":0,"pic":"","dest":"","type":"unknown type","m9":0,"gt":0,"d2":0,"a2":"hk","cu":-1,"r":0,"dw":0,"etaTS":0,"draught":0,"aw":0,"lc.":0,"name":"477135600","y":0,"drm":0,"sc.":0,"ts":-1}"#).unwrap();
        assert_eq!((unknown.name, unknown.type_label, unknown.speed_kn, unknown.course_deg, unknown.position_unix), (None, None, None, None, None));
        assert_eq!((unknown.flag.as_deref(), unknown.flag_code.as_deref(), unknown.nav_status), (Some("Hong Kong"), Some("HK"), None));
        // a ship at rest has a speed of 0, which is known
        assert_eq!(parse_details(br#"{"ss":0,"cu":0}"#).unwrap().speed_kn, Some(0.0));
        assert_eq!(nav_status(5).unwrap().label, "Moored");
        assert!(parse_details(b"[]").is_err());
        assert!(parse_details(b"<html>").is_err());
    }

    /// One live ship card; run by hand with `cargo test live_ship_details -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_ship_details() {
        let ship = details(629_382_304_621).await.unwrap();
        eprintln!("{ship:#?}");
        assert_eq!(ship.mmsi, 244_806_000);
        assert!(ship.flag.is_some());
    }

    /// One live call; run by hand with `cargo test live_vesselfinder -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_vesselfinder() {
        let ships = in_view(3.9, 51.8, 4.6, 52.1, 10.0).await.unwrap();
        assert!(!ships.is_empty());
    }

    #[test]
    fn views_too_big_for_their_zoom_are_asked_within_the_feed_limit() {
        let fits = |zoom: u8, [w, s, e, n]: [f64; 4]| {
            let max = MAX_SPAN_TILES * 360.0 / 2f64.powi(i32::from(zoom));
            let width = if e >= w { e - w } else { e + 360.0 - w };
            width * (1.0 + 2.0 * PAD) <= max + 1e-9 && (n - s) * (1.0 + 2.0 * PAD) <= max + 1e-9
        };
        // a 1x1 degree view at zoom 12 is fine as it is
        assert_eq!(fit_view(3.5, 51.5, 4.5, 52.5, 12), (12, [3.5, 51.5, 4.5, 52.5]));
        // a tilted view reaching 8 degrees to the horizon: asked lower down, all of it
        let (zoom, area) = fit_view(0.0, 50.0, 8.0, 58.0, 12);
        assert!(zoom < 12 && fits(zoom, area));
        assert_eq!(area, [0.0, 50.0, 8.0, 58.0]);
        // close in, the zoom with dimensions is kept and the area cut around its centre
        let (zoom, area) = fit_view(3.0, 51.0, 5.0, 53.0, 16);
        assert_eq!(zoom, DETAIL_ZOOM);
        assert!(fits(zoom, area));
        assert!(((area[0] + area[2]) / 2.0 - 4.0).abs() < 1e-9 && ((area[1] + area[3]) / 2.0 - 52.0).abs() < 1e-9);
        // across the antimeridian
        let (zoom, area) = fit_view(170.0, -20.0, -170.0, 0.0, 9);
        assert!(fits(zoom, area));
        // the whole world at low zoom is the feed's own full-width request
        assert_eq!(fit_view(-180.0, -80.0, 180.0, 80.0, 3).0, 3);
    }

    #[test]
    fn a_ship_seen_to_move_glides_on_at_its_speed() {
        let ship = |lat: f64, lon: f64| Ship {
            id: 999_000_001,
            lat,
            lon,
            name: "TEST".into(),
            kind: 4,
            size: 1,
            heading: Some(90.0),
            old: false,
            dims: None,
            frames: Vec::new(),
        };
        let t0 = 1_800_000_000_000;
        let mut first = [ship(57.0, 11.0)];
        track(&mut first, t0);
        assert!(first[0].frames.is_empty(), "not yet seen to move");

        // 100 m east in 10 s: 10 m/s
        let east = crate::rail_motion::ahead((57.0, 11.0), 90.0, 100.0);
        let mut second = [ship(east.0, east.1)];
        track(&mut second, t0 + 10_000);
        let f = &second[0].frames;
        assert!(f.len() >= 2);
        let (a, b) = (f[0], f[f.len() - 1]);
        let speed = crate::rail_motion::distance((a.0, a.1), (b.0, b.1)) / ((b.2 - a.2) as f64 / 1000.0);
        assert!((speed - 10.0).abs() < 0.2, "{speed} m/s");
        assert!(b.1 > a.1, "on east");

        // a jump of 50 km in 10 s is no voyage
        let far = crate::rail_motion::ahead(east, 90.0, 50_000.0);
        let mut third = [ship(far.0, far.1)];
        track(&mut third, t0 + 20_000);
        assert!(third[0].frames.is_empty());
    }
}
