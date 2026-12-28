//! Live train positions in Sweden: every train on the national network,
//! from Trafikverket's open API with the key from the keys page (see
//! trafikverket.rs). CC0.
//!
//! A stale answer (up to `STALE_MAX`) is returned at once while a fresh one
//! is fetched in the background; calls keep a gap between them and back off
//! after failures or a 429. Between calls, the live streams patch the cached
//! answer (`patch`).
//!
//! Only the trains near the view, and a followed one, have their way ahead
//! along the track worked out: the rest stay where they were reported until
//! the view comes near (`ways_ahead`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::task::AbortHandle;

use crate::trafikverket::{TrainEvent, Untraced};
use crate::{CmdResult, Following, Wake, now_ms};

pub(crate) const USER_AGENT: &str = concat!(
    "RustRadar/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/felixgoff/RustRadar)"
);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Minimum gap between two calls to the same source.
const GAP: Duration = Duration::from_secs(2);
/// A cached answer older than its source's TTL is refreshed; until this age
/// it is still shown meanwhile.
const STALE_MAX: Duration = Duration::from_secs(120);
const BACKOFF_BASE: Duration = Duration::from_secs(15);
const BACKOFF_MAX: Duration = Duration::from_secs(600);
/// Answers kept (one: the whole network).
const CACHE_LIMIT: usize = 2;

// A train on the map, its kind, where it comes from, and a position report as the dev map marks
// it: `rustradar_core::model`.
pub use rustradar_core::model::{Sighting, Train, TrainKind as Kind, TrainSource};

/// Degrees; `west > east` crosses the antimeridian.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl Area {
    const WORLD: Area = Area { west: -180.0, south: -90.0, east: 180.0, north: 90.0 };

    /// From a view as the map reports it: longitudes wrapped, latitudes ordered.
    fn view(west: f64, south: f64, east: f64, north: f64) -> Option<Area> {
        if ![west, south, east, north].iter().all(|x| x.is_finite()) {
            return None;
        }
        let (south, north) = (south.min(north).max(-90.0), north.max(south).min(90.0));
        if east - west >= 360.0 {
            return Some(Area { south, north, ..Area::WORLD });
        }
        let wrap = |x: f64| (x + 180.0).rem_euclid(360.0) - 180.0;
        Some(Area { west: wrap(west), south, east: wrap(east), north })
    }

    fn lon_ranges(&self) -> Vec<(f64, f64)> {
        if self.west <= self.east {
            vec![(self.west, self.east)]
        } else {
            vec![(self.west, 180.0), (-180.0, self.east)]
        }
    }

    fn intersects(&self, other: &Area) -> bool {
        self.south <= other.north
            && other.south <= self.north
            && self
                .lon_ranges()
                .iter()
                .any(|(w, e)| other.lon_ranges().iter().any(|(ow, oe)| *w <= *oe && *ow <= *e))
    }

    fn contains(&self, lat: f64, lon: f64) -> bool {
        lat >= self.south
            && lat <= self.north
            && self.lon_ranges().iter().any(|(w, e)| lon >= *w && lon <= *e)
    }

    /// Widened by `share` of its size on every side (for small pans).
    fn padded(&self, share: f64) -> Area {
        self.widened((self.north - self.south) * share, (self.east - self.west).rem_euclid(360.0) * share)
    }

    /// Widened by this many degrees on every side.
    fn widened(&self, dlat: f64, dlon: f64) -> Area {
        let (south, north) = ((self.south - dlat).max(-90.0), (self.north + dlat).min(90.0));
        let width = (self.east - self.west).rem_euclid(360.0);
        if width + 2.0 * dlon >= 360.0 || (self.west == -180.0 && self.east == 180.0) {
            return Area { south, north, ..Area::WORLD };
        }
        let wrap = |x: f64| (x + 180.0).rem_euclid(360.0) - 180.0;
        Area { west: wrap(self.west - dlon), south, east: wrap(self.east + dlon), north }
    }
}

/// The view the map last asked for the trains in.
static VIEW: Mutex<Option<Area>> = Mutex::new(None);

/// Whether this place is within `km` of what that view's answer covers.
pub fn near(lat: f64, lon: f64, km: f64) -> bool {
    let dlat = km / 111.0;
    let view = *VIEW.lock().unwrap_or_else(|e| e.into_inner());
    view.is_some_and(|v| v.padded(0.1).widened(dlat, dlat / lat.to_radians().cos()).contains(lat, lon))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Trafikverket,
}

pub const SOURCES: [Source; 1] = [Source::Trafikverket];

impl Source {
    /// Sweden, and its lines to Oslo, Copenhagen and Narvik (a little
    /// generous at the edges), as `(west, south, east, north)`.
    fn covers(self, view: &Area) -> bool {
        let (west, south, east, north) = (10.5, 55.0, 24.5, 69.5);
        Area { west, south, east, north }.intersects(view)
    }

    fn ttl(self) -> Duration {
        // the trains come live from the streams; while they bring nothing, asked for often
        Duration::from_secs(if crate::trafikverket::streams_live() { 30 } else { 10 })
    }

    /// Display name in errors.
    fn label(self) -> &'static str {
        "Trafikverket"
    }

    /// The cache key and area to ask for a view: the whole network, once for all.
    fn request(self, _view: &Area) -> (String, Area) {
        ("all".into(), Area::WORLD)
    }
}

// ---------------------------------------------------------------- helpers

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Unix ms of an RFC 3339 time: `2026-10-13T06:15:15.000Z`, `2026-10-12T23:11:39-07:00`.
pub fn unix_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let field = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (field(0..4)?, field(5..7)?, field(8..10)?);
    let (h, mi, sec) = (field(11..13)?, field(14..16)?, field(17..19)?);
    let mut rest = &s[19..];
    let mut ms = 0;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        let scaled: String = frac[..digits].chars().chain("000".chars()).take(3).collect();
        ms = scaled.parse::<i64>().ok()?;
        rest = &frac[digits..];
    }
    let offset_min = match rest {
        "Z" | "z" | "" => 0,
        _ => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hh = rest.get(1..3)?.parse::<i64>().ok()?;
            let mm = rest.get(rest.len() - 2..)?.parse::<i64>().ok()?;
            sign * (hh * 60 + mm)
        }
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset_min * 60;
    Some(secs * 1000 + ms)
}

// ------------------------------------------------------------ fetching

/// A train in the cached answer: shared, not copied, with whoever reads it.
#[derive(Clone, Debug)]
pub struct Kept {
    pub train: Arc<Train>,
    /// While it is only where its report put it: what its way ahead is to be worked out from.
    pub untraced: Option<Arc<Untraced>>,
}

impl std::ops::Deref for Kept {
    type Target = Train;
    fn deref(&self) -> &Train {
        &self.train
    }
}

/// Cached answers and politeness bookkeeping, per source.
#[derive(Default)]
struct SourceState {
    entries: HashMap<String, (Instant, Arc<Vec<Kept>>)>,
    /// Keys with a background refresh under way.
    refreshing: HashSet<String>,
    next: Option<Instant>,
    blocked_until: Option<Instant>,
    failures: u32,
}

impl SourceState {
    /// A cached answer no older than `STALE_MAX`, and whether it's fresh.
    fn cached(&self, key: &str, ttl: Duration) -> Option<(bool, Arc<Vec<Kept>>)> {
        let (at, trains) = self.entries.get(key)?;
        let age = at.elapsed();
        (age < STALE_MAX).then(|| (age < ttl, trains.clone()))
    }

    fn store(&mut self, key: String, trains: Arc<Vec<Kept>>) {
        if self.entries.len() >= CACHE_LIMIT
            && !self.entries.contains_key(&key)
            && let Some(oldest) = self.entries.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, (Instant::now(), trains));
    }

    fn blocked(&self) -> Option<Duration> {
        let left = self.blocked_until?.saturating_duration_since(Instant::now());
        (!left.is_zero()).then_some(left)
    }

    /// Reserves the next call slot; returns how long to wait for it.
    fn reserve(&mut self) -> Duration {
        let now = Instant::now();
        let at = self.next.filter(|t| *t > now).unwrap_or(now);
        self.next = Some(at + GAP);
        at - now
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
}

fn states() -> &'static Mutex<HashMap<Source, SourceState>> {
    static STATES: OnceLock<Mutex<HashMap<Source, SourceState>>> = OnceLock::new();
    STATES.get_or_init(Default::default)
}

fn with_state<T>(source: Source, f: impl FnOnce(&mut SourceState) -> T) -> T {
    let mut states = states().lock().unwrap_or_else(|e| e.into_inner());
    f(states.entry(source).or_default())
}

/// Held for the whole of a fetch: one call per source at a time.
fn gate(source: Source) -> &'static tokio::sync::Mutex<()> {
    static GATES: OnceLock<[tokio::sync::Mutex<()>; SOURCES.len()]> = OnceLock::new();
    let gates = GATES.get_or_init(Default::default);
    &gates[SOURCES.iter().position(|s| *s == source).unwrap_or(0)]
}

pub(crate) fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let c = client_waiting(REQUEST_TIMEOUT)?;
    Ok(CLIENT.get_or_init(|| c))
}

pub(crate) fn client_waiting(timeout: Duration) -> Result<reqwest::Client, String> {
    fr24::client_builder().user_agent(USER_AGENT).timeout(timeout).gzip(true).build().map_err(|e| e.to_string())
}

type Failure = (String, Option<Duration>);

/// One call to the source.
pub async fn fetch(source: Source, _area: &Area) -> Result<Vec<Kept>, Failure> {
    let http = client().map_err(|e| (e, None))?;
    match source {
        Source::Trafikverket => {
            let key = crate::keys::current().trafikverket;
            crate::trafikverket::trains(http, &key, now_ms()).await.map_err(|e| (e, None))
        }
    }
}

/// Fetches `key` within the source's politeness rules and caches it.
async fn refresh(source: Source, key: String, area: Area) -> Result<Arc<Vec<Kept>>, String> {
    let _gate = gate(source).lock().await;
    let ready = with_state(source, |s| {
        if let Some((true, hit)) = s.cached(&key, source.ttl()) {
            return Ok(Ok(hit));
        }
        if let Some(left) = s.blocked() {
            return Ok(Err(format!("{} is resting; retrying in {} s", source.label(), left.as_secs().max(1))));
        }
        Err(s.reserve())
    });
    let wait = match ready {
        Ok(done) => {
            with_state(source, |s| s.refreshing.remove(&key));
            return done;
        }
        Err(wait) => wait,
    };
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
    let result = fetch(source, &area).await;
    with_state(source, |s| {
        s.refreshing.remove(&key);
        match result {
            Ok(mut trains) => {
                s.succeeded();
                // a train the stream moved on since keeps its newer report
                if let Some((_, had)) = s.entries.get(&key) {
                    let newer: HashMap<&str, &Kept> = had.iter().map(|t| (t.id.as_str(), t)).collect();
                    for t in &mut trains {
                        if let Some(n) = newer.get(t.id.as_str()).filter(|n| n.position_unix > t.position_unix) {
                            *t = (*n).clone();
                        }
                    }
                }
                let trains = Arc::new(trains);
                s.store(key, trains.clone());
                Ok(trains)
            }
            Err((e, retry_after)) => {
                s.failed(retry_after);
                eprintln!("trains: {e}");
                Err(e)
            }
        }
    })
}

/// The source's trains in `view`: cached, stale while a refresh runs, or fetched now.
async fn from_source(source: Source, view: Area) -> Result<Vec<Train>, String> {
    let (key, area) = source.request(&view);
    let cached = with_state(source, |s| {
        let hit = s.cached(&key, source.ttl());
        if let Some((false, _)) = &hit
            && s.blocked().is_none()
            && s.refreshing.insert(key.clone())
        {
            crate::rt().spawn(refresh(source, key.clone(), area));
        }
        hit
    });
    if cached.is_none() {
        refresh(source, key.clone(), area).await?;
    }
    ways_ahead(source).await;
    let within = view.padded(0.1);
    Ok(listed(source).iter().filter(|t| within.contains(t.lat, t.lon)).map(|t| Train::clone(t)).collect())
}

/// The source's cached answer as it is now.
fn listed(source: Source) -> Arc<Vec<Kept>> {
    let (key, _) = source.request(&Area::WORLD);
    with_state(source, |s| s.entries.get(&key).map(|(_, trains)| trains.clone())).unwrap_or_default()
}

/// The trains whose ways ahead the map needs and that wait for them: those that can be in sight first,
/// neighbours together.
pub fn untraced(source: Source) -> Vec<Arc<Untraced>> {
    let now = now_ms();
    let mut waiting: Vec<_> = listed(source).iter().filter_map(|t| t.untraced.clone()).filter(|u| u.report.wanted(now)).collect();
    waiting.sort_by_cached_key(|u| (!u.report.near_view(0.0, now), u.report.place()));
    waiting
}

/// Puts trains whose ways ahead are worked out in the places of those that waited for them, unless a
/// newer report has taken the place meanwhile.
pub fn traced(source: Source, mut trains: Vec<(Arc<Untraced>, Kept)>) {
    let (key, _) = source.request(&Area::WORLD);
    with_state(source, |s| {
        let Some((_, list)) = s.entries.get_mut(&key) else { return };
        for t in Arc::make_mut(list) {
            let waited = |(u, _): &(Arc<Untraced>, Kept)| t.untraced.as_ref().is_some_and(|w| Arc::ptr_eq(w, u));
            if let Some(i) = trains.iter().position(waited) {
                *t = trains.swap_remove(i).1;
            }
        }
    });
}

/// An answer waits this long at most for the ways ahead of the trains in it. After that they go out
/// as reported, and the map is told when their ways are in.
const WAYS_WAIT: Duration = Duration::from_millis(500);

/// Has the ways ahead worked out that the map needs and that aren't yet, one after the other (the map
/// needs the other cores), and waits a moment for those in sight: so a train is on its way along the
/// track when it comes into view, not put there afterwards.
async fn ways_ahead(source: Source) {
    static TRACING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let until = Instant::now() + WAYS_WAIT;
    loop {
        let waiting = untraced(source);
        let Some(first) = waiting.first() else { return };
        if let Ok(turn) = TRACING.try_lock() {
            crate::rt().spawn_blocking(move || {
                let _turn = turn;
                crate::trafikverket::trace_near();
            });
        }
        if Instant::now() >= until || !first.report.near_view(0.0, now_ms()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Puts trains a live stream moved into the source's cached answer, in
/// place of their older selves; trains not there yet are added. Whether
/// anything changed. The cache's age is left alone: the regular refresh
/// still comes, for the trains that stopped reporting.
pub fn patch(source: Source, moved: Vec<Kept>) -> bool {
    let (key, _) = source.request(&Area::WORLD);
    with_state(source, |s| {
        let Some((at, had)) = s.entries.get(&key) else { return false };
        let at = *at;
        let mut trains: Vec<Kept> = had.as_ref().clone();
        let mut index: HashMap<String, usize> = trains.iter().enumerate().map(|(i, t)| (t.id.clone(), i)).collect();
        let mut changed = false;
        for t in moved {
            match index.get(&t.id) {
                Some(&i) if trains[i].position_unix >= t.position_unix => {}
                Some(&i) => {
                    trains[i] = t;
                    changed = true;
                }
                None => {
                    index.insert(t.id.clone(), trains.len());
                    trains.push(t);
                    changed = true;
                }
            }
        }
        if changed {
            s.entries.insert(key, (at, Arc::new(trains)));
        }
        changed
    })
}

/// When the map last asked for Trafikverket's trains, Unix ms.
static TRAFIKVERKET_ASKED: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
/// The operators' live streams run while the map asked for them this recently.
const WANTED_FOR_MS: i64 = 120_000;

/// Whether the map shows Trafikverket's trains: their live stream is worth running.
pub fn trafikverket_wanted() -> bool {
    now_ms() - TRAFIKVERKET_ASKED.load(std::sync::atomic::Ordering::Relaxed) < WANTED_FOR_MS
}

/// The sources worth asking for a view at a deck.gl zoom.
pub fn sources_for(view: &Area, _zoom: f64) -> Vec<Source> {
    let keyed = !crate::keys::current().trafikverket.is_empty();
    SOURCES.into_iter().filter(|s| keyed && s.covers(view)).collect()
}

/// The followed train's id, and its stream.
fn followed() -> &'static Mutex<Option<(String, AbortHandle)>> {
    static F: OnceLock<Mutex<Option<(String, AbortHandle)>>> = OnceLock::new();
    F.get_or_init(Default::default)
}

pub fn followed_id() -> Option<String> {
    followed().lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|f| f.0.clone())
}

/// Streams live updates of a train (its position and its stops) until
/// [`unfollow`], another train is followed or the [`Following`] is dropped.
/// Trafikverket's trains only: the other sources have no stream, so nothing
/// comes for theirs. `wake` is called after every event.
pub fn follow(id: String, wake: Wake) -> CmdResult<Following<TrainEvent>> {
    let key = crate::keys::current().trafikverket;
    let http = (id.starts_with("trafikverket:") && !key.is_empty()).then(client).transpose()?.cloned();
    let streamed = http.is_some().then(|| id.clone());
    let following = Following::spawn(wake, |tx| async move {
        if let Some(http) = http {
            crate::trafikverket::follow(http, key, id, tx).await;
        }
    });
    let task = streamed.map(|id| (id, following.abort_handle()));
    if let Some((_, previous)) = std::mem::replace(&mut *followed().lock().unwrap_or_else(|e| e.into_inner()), task) {
        previous.abort();
    }
    Ok(following)
}

/// Forgets how a train is drawn, so it is worked out anew from its newest report (the panel's
/// Reload, with `follow` again for that report).
pub fn redraw(id: &str) {
    if id.starts_with("trafikverket:") {
        crate::trafikverket::redraw(id);
    }
}

pub fn unfollow() {
    if let Some((_, task)) = followed().lock().unwrap_or_else(|e| e.into_inner()).take() {
        task.abort();
    }
}

/// The whole way of a train along the track, for the sources that have its
/// timetable. Made from the track loaded so far: while `complete` is false,
/// ask again in a moment.
pub async fn route(id: String) -> CmdResult<crate::trafikverket::TrainRoute> {
    let key = crate::keys::current().trafikverket;
    // a whole run is a few hundred kilometres of track: off the async threads
    crate::rt()
        .spawn_blocking(move || crate::trafikverket::route(&id, &key))
        .await
        .map_err(|e| e.to_string())?
}

/// The signal blocks starting in an area (close in: the signals are only
/// mapped at street level), and whether its track and signals are all here.
pub async fn blocks(west: f64, south: f64, east: f64, north: f64) -> CmdResult<TrainBlocks> {
    crate::rt().spawn_blocking(move || {
        let (blocks, complete) = crate::rail::blocks::blocks_in(south, west, north, east);
        // and the bridges and tunnels their track runs over and through
        let pad = 0.03;
        let structures = crate::rail::structures_in(south - pad, west - pad, north + pad, east + pad);
        TrainBlocks { blocks, structures, complete }
    })
    .await
    .map_err(|e| e.to_string())
}

// The signal blocks starting in an area, the bridges and tunnels of their track, and whether all
// of it is here: `rustradar_core::model`.
pub use rustradar_core::model::TrainBlocks;

/// The trains the map shows close up (by id): streamed live, every few
/// seconds, like a followed one. Trafikverket's only; an empty list stops it.
pub fn watch(ids: Vec<String>) {
    let ids: Vec<String> = ids.into_iter().filter(|id| id.starts_with("trafikverket:")).collect();
    crate::trafikverket::watch(&ids);
}

/// The operators the map leaves out (as trains name them; "" for trains
/// whose operator isn't known): their trains aren't streamed live.
pub fn hide_operators(names: Vec<String>) {
    crate::trafikverket::hide_operators(names);
}

/// Every stop of a train, for the sources that have its timetable; none for the others.
pub async fn stops(id: &str) -> CmdResult<Vec<crate::trafikverket::Stop>> {
    if id.starts_with("trafikverket:") {
        let key = crate::keys::current().trafikverket;
        return crate::trafikverket::stops(client()?, &key, id).await;
    }
    Ok(Vec::new())
}

/// Trains in an area (degrees; `west > east` crosses the antimeridian) at a
/// deck.gl zoom, merged from every regional source covering it. A source
/// that fails is left out (and logged); only when all fail is it an error.
pub async fn in_view(west: f64, south: f64, east: f64, north: f64, zoom: f64) -> CmdResult<Vec<Train>> {
    let view = Area::view(west, south, east, north).ok_or("not an area")?;
    *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = Some(view);
    let sources = sources_for(&view, if zoom.is_finite() { zoom } else { 0.0 });
    if sources.contains(&Source::Trafikverket) {
        TRAFIKVERKET_ASKED.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    }
    let results = futures_util::future::join_all(sources.iter().map(|s| from_source(*s, view))).await;
    let mut trains = Vec::new();
    let mut errors = Vec::new();
    for result in results {
        match result {
            Ok(found) => trains.extend(found),
            Err(e) => errors.push(e),
        }
    }
    if trains.is_empty() && !errors.is_empty() && errors.len() == sources.len() {
        return Err(errors.join("; "));
    }
    // the others go straight on until their way along the track is in, which then finds them close by
    let now = now_ms();
    for t in trains.iter_mut().filter(|t| t.frames.is_empty()) {
        let (speed, heading) = (t.speed_kmh.map(|s| f64::from(s) / 3.6), t.heading.map(f64::from));
        t.frames = crate::rail_motion::frames(t.lat, t.lon, t.position_unix * 1000, speed, heading, now);
    }
    Ok(trains)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rail_motion::{ahead, distance};
    use crate::trafikverket::{Report, make_trains, trace_near, train};

    /// Held by the tests that fill the cached answer.
    static LIST: Mutex<()> = Mutex::new(());

    #[tokio::test]
    async fn only_trains_near_the_view_are_traced_the_others_once_it_comes_near() {
        let _list = LIST.lock().unwrap_or_else(|e| e.into_inner());
        let (source, now, none) = (Source::Trafikverket, now_ms(), HashMap::new());
        let (here, there) = ((66.0, 21.0), (67.0, 22.0));
        // 1 km along the track there, 3 m beside it
        let report = |number: &str, at: (f64, f64)| Report {
            advertised: None,
            operational: Some(number.into()),
            date: None,
            lat: at.0 + 3.0 / 111_000.0,
            lon: at.1 + 1.0 / (111.0 * at.0.to_radians().cos()),
            bearing: Some(90.0),
            speed: Some(120.0),
            at_ms: now - 5_000,
        };
        let (near, far) = (report("near", here), report("far", there));
        let look = |at: (f64, f64)| *VIEW.lock().unwrap() = Area::view(at.1, at.0 - 0.02, at.1 + 0.1, at.0 + 0.02);
        let runs_along = |track: (f64, f64), t: &Train| {
            let off = |f: &(f64, f64, i64)| distance((f.0, f.1), ahead(track, 90.0, distance(track, (f.0, f.1))));
            t.frames.len() > 2 && t.frames.iter().all(|f| off(f) < 1.0)
        };
        look(here);
        crate::rail::lay_track_for_tests(here);

        crate::rail::lacked();
        let trains = make_trains(&[near.clone(), far.clone()], &none, now, |r| r.wanted(now));
        assert_eq!(*trains[0].train, train(&near, None, &none, &HashMap::new(), &HashMap::new(), now, true));
        assert!(trains[0].untraced.is_none() && runs_along(here, &trains[0]), "{:?}", trains[0].frames);
        // the far one is where it was reported, and nobody asked for the track there
        assert_eq!((trains[1].lat, trains[1].lon), (far.lat, far.lon));
        assert!(trains[1].untraced.is_some() && trains[1].frames.is_empty());
        assert_eq!(crate::rail::lacked(), []);

        with_state(source, |s| s.store(source.request(&Area::WORLD).0, Arc::new(trains)));
        assert!(untraced(source).is_empty());
        look(there);
        // it waits for its track, then is on its way along it
        let tracing = std::thread::spawn(trace_near);
        crate::rail::lay_track_for_tests(there);
        tracing.join().unwrap();
        let far = listed(source)[1].clone();
        with_state(source, |s| s.entries.clear());
        assert!(far.untraced.is_none() && runs_along(there, &far), "{:?}", far.frames);
    }

    #[tokio::test]
    async fn a_train_is_wanted_near_the_view_where_it_can_have_come_since_and_when_followed() {
        let _list = LIST.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();
        *VIEW.lock().unwrap() = Area::view(21.0, 68.0, 21.1, 68.04);
        // 0.1 of a degree north of it: 11 km
        let report = |age_s: i64| Report {
            advertised: None,
            operational: Some("apart".into()),
            date: None,
            lat: 68.14,
            lon: 21.05,
            bearing: None,
            speed: None,
            at_ms: now - age_s * 1000,
        };
        assert!(!report(10).wanted(now));
        assert!(report(180).wanted(now), "drawn on into the view since, it stays there");
        let task = tokio::spawn(async {}).abort_handle();
        *followed().lock().unwrap() = Some(("trafikverket:2026-10-14:~apart".into(), task));
        assert!(report(10).wanted(now));
        unfollow();
        assert!(!report(10).wanted(now));
    }

    #[test]
    fn parses_times() {
        assert_eq!(unix_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_ms("2026-10-13T06:15:00Z"), Some(1_791_872_100_000));
        assert_eq!(unix_ms("2026-10-13T08:15:00+02:00"), Some(1_791_872_100_000));
        assert_eq!(unix_ms("2026-10-12T23:15:00-07:00"), Some(1_791_872_100_000));
        assert_eq!(unix_ms("2026-10-13T06:15:00.250Z"), Some(1_791_872_100_250));
        assert_eq!(unix_ms("2026-10-13T06:15:00.585246Z"), Some(1_791_872_100_585));
        assert_eq!(unix_ms("2024-02-29T12:00:00Z"), Some(1_709_208_000_000));
        assert_eq!(unix_ms("13 Oct 2026"), None);
        assert_eq!(unix_ms("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn areas_and_coverage() {
        let stockholm = Area::view(17.8, 59.2, 18.3, 59.4).unwrap();
        assert!(Source::Trafikverket.covers(&stockholm));
        let berlin = Area::view(13.0, 52.3, 13.8, 52.7).unwrap();
        assert!(!Source::Trafikverket.covers(&berlin));
        let world = Area::view(-180.0, -85.0, 180.0, 85.0).unwrap();
        assert!(Source::Trafikverket.covers(&world));
        assert_eq!(Source::Trafikverket.request(&stockholm).0, "all");
        // unwrapped longitudes from the map
        let shifted = Area::view(384.5, 60.0, 385.5, 60.4).unwrap();
        assert!((shifted.west - 24.5).abs() < 1e-9);
        assert!(Area::view(f64::NAN, 0.0, 1.0, 1.0).is_none());
        assert!(Area::view(-200.0, -10.0, 200.0, 10.0).unwrap().contains(0.0, 179.0));
        let pacific = Area::view(140.0, 40.0, -140.0, 60.0).unwrap();
        assert!(pacific.contains(50.0, 179.5) && pacific.contains(50.0, -150.0) && !pacific.contains(50.0, 0.0));
    }

    #[test]
    fn streamed_trains_are_patched_in_newest_first() {
        let t = |id: &str, at: i64| Train {
            id: id.into(),
            source: TrainSource::Trafikverket,
            name: id.into(),
            kind: Kind::Regional,
            lat: 59.0,
            lon: 18.0,
            heading: None,
            speed_kmh: None,
            destination: None,
            operator: None,
            delay_minutes: None,
            position_unix: at,
            frames: Vec::new(),
            reports: Vec::new(),
            predicted: Vec::new(),
            cars: None,
            tail: Vec::new(),
            structures: Vec::new(),
            ended_unix: None,
            shape: None,
            model: None,
        };
        let t = |id: &str, at| Kept { train: Arc::new(t(id, at)), untraced: None };
        let _list = LIST.lock().unwrap_or_else(|e| e.into_inner());
        let source = Source::Trafikverket;
        let (key, _) = source.request(&Area::WORLD);
        with_state(source, |s| s.entries.clear());
        assert!(!patch(source, vec![t("a", 10)]), "nothing to patch before the first answer");
        with_state(source, |s| s.store(key.clone(), Arc::new(vec![t("a", 10), t("b", 10)])));
        assert!(!patch(source, vec![t("a", 5)]), "an older report changes nothing");
        assert!(patch(source, vec![t("a", 20), t("c", 20)]));
        let now = with_state(source, |s| s.entries.get(&key).unwrap().1.clone());
        let at = |id: &str| now.iter().find(|x| x.id == id).map(|x| x.position_unix);
        assert_eq!((at("a"), at("b"), at("c")), (Some(20), Some(10), Some(20)));
        with_state(source, |s| s.entries.clear());
    }

    #[test]
    fn caches_and_backs_off() {
        let mut s = SourceState::default();
        let trains = Arc::new(vec![]);
        s.store("a".into(), trains);
        assert!(matches!(s.cached("a", Duration::from_secs(30)), Some((true, _))));
        assert!(matches!(s.cached("a", Duration::ZERO), Some((false, _))), "stale but usable");
        assert!(s.cached("b", Duration::from_secs(30)).is_none());
        for i in 0..40 {
            s.store(format!("k{i}"), Arc::new(vec![]));
        }
        assert!(s.entries.len() <= CACHE_LIMIT);

        assert!(s.reserve().is_zero());
        assert!(s.reserve() > GAP - Duration::from_millis(50));
        s.failed(None);
        let first = s.blocked_until.unwrap();
        s.failed(None);
        assert!(s.blocked_until.unwrap() > first, "backoff grows");
        for _ in 0..20 {
            s.failed(None);
        }
        assert!(s.blocked_until.unwrap() <= Instant::now() + BACKOFF_MAX);
        s.failed(Some(Duration::from_secs(5)));
        assert!(s.blocked().unwrap() <= Duration::from_secs(5));
        s.succeeded();
        assert!(s.blocked().is_none() && s.failures == 0);
    }

    #[test]
    fn serializes_camel_case() {
        let t = Train {
            id: "trafikverket:1".into(),
            source: TrainSource::Trafikverket,
            name: "SJ 1".into(),
            kind: Kind::HighSpeed,
            lat: 59.33,
            lon: 18.06,
            heading: Some(90.0),
            speed_kmh: Some(120.0),
            destination: Some("Göteborg C".into()),
            operator: Some("SJ".into()),
            delay_minutes: Some(3),
            position_unix: 1_791_872_100,
            frames: vec![(59.33, 18.06, 1_791_872_100_000)],
            reports: Vec::new(),
            predicted: Vec::new(),
            cars: Some(6),
            tail: Vec::new(),
            structures: Vec::new(),
            ended_unix: None,
            shape: None,
            model: None,
        };
        let json = serde_json::to_value(&t).unwrap();
        for key in ["speedKmh", "delayMinutes", "positionUnix", "frames", "heading", "destination", "operator"] {
            assert!(json.get(key).is_some(), "{key}");
        }
        assert_eq!(json["kind"], "highSpeed");
        assert_eq!(json["frames"][0], serde_json::json!([59.33, 18.06, 1_791_872_100_000_i64]));
    }
}
