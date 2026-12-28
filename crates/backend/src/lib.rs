//! RustRadar's backend without Tauri: HTTP, caches, feeds and streams.
//!
//! The modules moved here from `src-tauri/src` (plan 1.2, doc 07 §10). This file holds what replaces
//! the Tauri facilities they leaned on: the folders ([`Dirs`]), events to the UI ([`BackendEvent`],
//! [`Notifier`]), ordered streams to one caller ([`Following`]) and the runtime background work is
//! spawned on ([`rt`]); and [`Backend`], what was Tauri's managed `AppState`, with the requests that
//! use it (Flightradar24, reference data, radar, session, keys, export). Requests that only use
//! module state stay free functions in their modules (`trains::in_view`, `ships::details`, ...).

pub mod adsblol;
pub mod airport_osm;
pub mod aurora;
pub mod board;
pub mod canopy;
pub mod clouds;
pub mod convert;
pub mod devlog;
pub mod export;
pub mod fields;
pub mod flow;
pub mod geocode;
pub mod greenness;
pub mod images;
pub mod keys;
pub mod landcover;
pub mod landmarks;
pub mod launches;
pub mod lines;
pub mod lightning;
pub mod liveries;
pub mod mobile_update;
pub mod mrms;
pub mod obstacles;
pub mod opensky;
pub mod osm_platforms;
pub mod overture;
pub mod radar;
pub mod rail;
pub mod rail_motion;
pub mod rainviewer;
pub mod nasr;
pub mod reference;
pub mod roads;
pub mod runways;
pub mod session;
pub mod ships;
pub mod sth;
pub mod streets_gl;
pub mod snow;
pub mod taxiways;
pub mod terrain;
pub mod tiles;
pub mod trafikverket;
pub mod train_class;
pub mod train_media;
pub mod trains;
pub mod weather;
pub mod xplane;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fr24::Fr24;
use fr24::grpc::{
    BoundingBox, FlightDetailsParams, FlightDetailsRecord, FollowFlightParams, LiveFeedParams, TopFlightRecord,
    TopFlightsParams,
};
use fr24::json::{AirportListParams, FindEntry, FindParams, FlightListParams, FlightListQuery, FlightListRecord};
use fr24::proto::common::Icon;
use futures_util::StreamExt;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::AbortHandle;

/// What every request answers with: the UI prints the error's text as it is.
pub type CmdResult<T> = Result<T, String>;

/// Whether the track, signal and platform stores stay off the network and only answer from what they
/// hold: in this crate's tests.
pub(crate) const OFFLINE: bool = cfg!(test);

/// The app's identifier: its folders are named after it, as Tauri named them.
pub const APP_ID: &str = "com.felix.rustradar";

/// The User-Agent of the app's own requests (tiles, rail, Trafikverket, canopy, clouds, Overture,
/// land cover, RainViewer, trains), as today's app sends it: `RustRadar/{version}` with the release
/// version. The version is this crate's, which the version tools keep at the app's (`cargo xtask
/// bump` and `scripts/version.mjs` count `crates/backend`), so a build carries the version CI writes
/// into the files before building it, as today's `src-tauri` modules carried the Tauri app's. The
/// requests with a purpose of their own name it in their module (`adsblol`, `airport_osm`,
/// `geocode`, `taxiways`, `train_media`).
pub const USER_AGENT: &str = concat!("RustRadar/", env!("CARGO_PKG_VERSION"), " (+https://github.com/felixgoff/RustRadar)");

/// Unix milliseconds now.
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or_default()
}

/// The folders the backend reads and writes, resolved once by the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    /// Everything that can be fetched again: reference data, tiles, colours.
    pub cache: PathBuf,
    /// What the user entered: `keys.json`.
    pub config: PathBuf,
    /// Where exports are saved; none on phones.
    pub downloads: Option<PathBuf>,
}

impl Dirs {
    /// The folders of a desktop install, the same ones the Tauri build used, so the keys file and
    /// every cache carry over. None when the system names no cache or config folder (and on phones,
    /// which have their own).
    pub fn desktop() -> Option<Self> {
        Some(Self {
            cache: dirs::cache_dir()?.join(APP_ID),
            config: dirs::config_dir()?.join(APP_ID),
            downloads: dirs::download_dir().or_else(dirs::home_dir),
        })
    }

    /// A file in the cache folder.
    pub fn cache_file(&self, name: &str) -> PathBuf {
        self.cache.join(name)
    }

    /// A file in the config folder.
    pub fn config_file(&self, name: &str) -> PathBuf {
        self.config.join(name)
    }

    /// Tells the modules that keep files between runs where to: the rail network's tiles (and beside
    /// them the signals') and the stations' platforms. Only the first call counts.
    pub fn share_cache(&self) {
        osm_platforms::set_cache_dir(self.cache.clone());
        rail::set_cache_dir(self.cache.clone());
    }
}

/// Something background work tells the UI without having been asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendEvent {
    /// A live stream moved trains in the cache: ask `trains::in_view` again (throttle 1500 ms).
    TrainsChanged,
    /// A newer version is ready: downloaded (desktop) or downloadable (Android).
    UpdateReady { version: String },
}

/// Called after every event or finished request, so the UI thread draws again.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// How background work reaches the UI: an event on the queue, then a wake. Cheap to clone.
#[derive(Clone)]
pub struct Notifier {
    events: std::sync::mpsc::Sender<BackendEvent>,
    wake: Wake,
}

impl Notifier {
    pub fn new(events: std::sync::mpsc::Sender<BackendEvent>, wake: Wake) -> Self {
        Self { events, wake }
    }

    /// Queues `event` and wakes the UI. False once the UI's end of the queue is gone.
    pub fn notify(&self, event: BackendEvent) -> bool {
        let sent = self.events.send(event).is_ok();
        (self.wake)();
        sent
    }

    /// Wakes the UI without an event: a request finished, a stream delivered.
    pub fn wake(&self) {
        (self.wake)();
    }

    /// The wake on its own, for a [`Following`].
    pub fn waker(&self) -> Wake {
        self.wake.clone()
    }
}

/// The sending end of a [`Following`]: what a `tauri::ipc::Channel` was to the stream's task.
pub struct FollowSender<T> {
    tx: UnboundedSender<T>,
    wake: Wake,
}

impl<T> Clone for FollowSender<T> {
    fn clone(&self) -> Self {
        Self { tx: self.tx.clone(), wake: self.wake.clone() }
    }
}

impl<T> FollowSender<T> {
    /// Sends `event` and wakes the UI. An error (with the event back) once the receiver is gone,
    /// which is when the task should end.
    pub fn send(&self, event: T) -> Result<(), T> {
        let sent = self.tx.send(event).map_err(|e| e.0);
        if sent.is_ok() {
            (self.wake)();
        }
        sent
    }

    /// Whether the receiver is gone.
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// A running stream: events arrive in order; dropping it (or calling [`Following::stop`]) aborts
/// the task.
pub struct Following<T> {
    pub rx: UnboundedReceiver<T>,
    task: AbortHandle,
}

impl<T: Send + 'static> Following<T> {
    /// Starts `task` on the backend's runtime ([`rt`]), handing it the sending end. `wake` is called
    /// after every event sent.
    pub fn spawn<F, Fut>(wake: Wake, task: F) -> Self
    where
        F: FnOnce(FollowSender<T>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self::spawn_on(rt(), wake, task)
    }

    /// As [`Following::spawn`], on a runtime of the caller's choosing.
    pub fn spawn_on<F, Fut>(rt: &Handle, wake: Wake, task: F) -> Self
    where
        F: FnOnce(FollowSender<T>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let (tx, rx) = unbounded_channel();
        let task = rt.spawn(task(FollowSender { tx, wake })).abort_handle();
        Self { rx, task }
    }
}

impl<T> Following<T> {
    /// The next event if one is waiting: what the UI drains each frame.
    pub fn try_recv(&mut self) -> Option<T> {
        self.rx.try_recv().ok()
    }

    /// The handle the task can be aborted with by whoever replaces this stream.
    pub fn abort_handle(&self) -> AbortHandle {
        self.task.clone()
    }

    /// Whether the task has ended, by itself or aborted.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Ends the stream.
    pub fn stop(self) {}
}

impl<T> Drop for Following<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn rt_cell() -> &'static OnceLock<Handle> {
    static RT: OnceLock<Handle> = OnceLock::new();
    &RT
}

/// Sets the runtime background work is spawned on. Call it once at start, before anything else in
/// this crate; a second call is ignored (false).
pub fn set_rt(handle: Handle) -> bool {
    rt_cell().set(handle).is_ok()
}

/// The runtime background work is spawned on, from any thread: several spawns happen in synchronous
/// functions (`rail::tracks_of`, `osm_platforms::near`, the signal tiles), which the UI thread may
/// call, and `tokio::spawn` panics outside a runtime.
///
/// Panics when [`set_rt`] was never called and the caller isn't inside a runtime either (inside
/// one, that runtime is taken, which is what a `#[tokio::test]` gets).
pub fn rt() -> &'static Handle {
    rt_cell().get_or_init(|| {
        Handle::try_current().expect("rustradar_backend::set_rt must be called before background work starts")
    })
}

// ------------------------------------------------------------------ the backend

/// Number of concurrent requests when fetching the world feed.
const WORLD_CONCURRENCY: usize = 8;
/// Give up following a flight after this many consecutive failed subscriptions.
const FOLLOW_MAX_FAILURES: u32 = 3;
const FOLLOW_RETRY_DELAY: Duration = Duration::from_secs(3);

/// What the UI asks things of: the Flightradar24 client and what is loaded once, the folders, the
/// runtime and the way back to the UI. Cheap to clone; every clone is the same backend.
#[derive(Clone)]
pub struct Backend {
    inner: Arc<Inner>,
}

/// After a failed load of the FAA's runway lights, they are tried again this much later.
const NASR_RETRY: Duration = Duration::from_secs(300);
/// A load of the FAA's runway lights gives up after this long.
const NASR_TIMEOUT: Duration = Duration::from_secs(60);

/// The FAA's runway lights as loaded so far, and how their load goes.
#[derive(Default)]
struct NasrSlot {
    ends: Option<Arc<nasr::Ends>>,
    /// Fetched in the AIRAC cycle in effect: not loaded again.
    fresh: bool,
    loading: bool,
    /// After a failure: not tried again before.
    retry_at: Option<Instant>,
}

struct Inner {
    /// Swapped out when signing in or out.
    fr24: RwLock<Arc<Fr24>>,
    /// The `FollowFlight` stream of the selected flight.
    follow: Mutex<Option<AbortHandle>>,
    /// Airlines and airports, loaded once.
    reference: tokio::sync::Mutex<Option<Arc<reference::ReferenceData>>>,
    /// Runways by airport, loaded once.
    runways: tokio::sync::Mutex<Option<Arc<runways::RunwayData>>>,
    /// The FAA's runway end lights (US runways), loaded in the background when a US airport's
    /// runways are first asked for ([`Backend::nasr`]).
    nasr: Mutex<NasrSlot>,
    /// Counts the loads of `nasr` that landed ([`Backend::runway_lights_changed`]).
    nasr_landed: tokio::sync::watch::Sender<u64>,
    /// Logo-derived livery colours per IATA code, loaded from disk on first use.
    colors: tokio::sync::Mutex<Option<liveries::ColorCache>>,
    /// The newest volume from each 3D radar source, keyed by its name.
    radar: tokio::sync::Mutex<HashMap<&'static str, Arc<radar::Volume>>>,
    /// When the volume fetched last gets too old to show, Unix seconds.
    radar_until: AtomicI64,
    /// Sources with a fetch under way, so overlapping calls don't duplicate it.
    radar_fetching: Mutex<HashSet<&'static str>>,
    /// OpenSky tracks per aircraft, and whether it told us to back off.
    opensky: tokio::sync::Mutex<opensky::Cache>,
    dirs: Dirs,
    rt: Handle,
    /// The events and the wake, to the UI.
    notifier: Notifier,
}

impl Inner {
    fn client(&self) -> Arc<Fr24> {
        self.fr24.read().unwrap().clone()
    }
}

fn to_string(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// A live flight, an answer of `live_flights`, and what a followed flight's stream brings
// (`Backend::follow_flight`): `rustradar_core::model`.
pub use rustradar_core::model::{FollowEvent, LiveFlight, LiveSnapshot};

/// Furthest back a buffered position may be; anything else is corrupt
/// (upstream occasionally sends an underflowed delta near 2^32).
const MAX_BUFFER_MS: u32 = 60_000;

/// The usable part of a position buffer (recent history, newest first):
/// strictly increasing times back from the report, within range.
fn buffered_positions(buffer: Option<&fr24::proto::common::PositionBuffer>) -> Vec<[i32; 3]> {
    let mut last = 0;
    let mut out = Vec::new();
    for p in buffer.map(|b| b.recent_positions_list.as_slice()).unwrap_or_default() {
        if p.delta_ms > last && p.delta_ms <= MAX_BUFFER_MS {
            last = p.delta_ms;
            out.push([p.delta_lat, p.delta_lon, p.delta_ms as i32]);
        }
    }
    out
}

/// A live feed's flight as the globe gets it (without `vspeed`).
fn live_flight(f: fr24::proto::common::Flight) -> LiveFlight {
    let positions = buffered_positions(f.position_buffer.as_ref());
    let extra = f.extra_info.unwrap_or_default();
    let route = extra.route.unwrap_or_default();
    LiveFlight {
        id: f.flightid as u32,
        lat: f.lat,
        lon: f.lon,
        track: f.track,
        alt: f.alt,
        speed: f.speed,
        on_ground: f.on_ground,
        timestamp_ms: f.timestamp_ms,
        callsign: f.callsign,
        flight: extra.flight,
        reg: extra.reg,
        typecode: extra.r#type,
        origin: route.from,
        destination: route.to,
        icon: Icon::try_from(f.icon)
            .map(|i| i.as_str_name().to_owned())
            .unwrap_or_default(),
        positions,
        vspeed: None,
    }
}

async fn follow_task(fr24: Arc<Fr24>, flight_id: u32, channel: FollowSender<FollowEvent>) {
    let mut details = FlightDetailsRecord::default();
    let mut failures = 0;
    loop {
        let mut received = false;
        match fr24
            .follow_flight(&FollowFlightParams::new(flight_id))
            .await
        {
            Ok(stream) => {
                let mut stream = std::pin::pin!(stream);
                while let Some(message) = stream.next().await {
                    match message {
                        Ok(message) => {
                            received = true;
                            let update = FlightDetailsRecord::from(&message);
                            // the first message of a subscription is a full snapshot
                            if update.aircraft.is_some() {
                                details = update;
                            } else {
                                details.apply_update(update);
                            }
                            if channel
                                .send(FollowEvent::Details(Box::new(convert::flight_details(details.clone()))))
                                .is_err()
                            {
                                return;
                            }
                        }
                        Err(e) => {
                            let _ = channel.send(FollowEvent::Error(e.to_string()));
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                let _ = channel.send(FollowEvent::Error(e.to_string()));
            }
        }
        failures = if received { 0 } else { failures + 1 };
        if failures >= FOLLOW_MAX_FAILURES {
            let _ = channel.send(FollowEvent::Ended("flight is no longer live".into()));
            return;
        }
        tokio::time::sleep(FOLLOW_RETRY_DELAY).await;
    }
}

/// Sources of measured 3D reflectivity with the region each one covers. A
/// volume costs tens of megabytes to fetch, so a source is only asked for
/// when its region is actually in view.
const RADAR_SOURCES: [(&str, radar::Bounds); 1] = [("mrms", mrms::BOUNDS)];

/// How long after failing the launch login is tried again: twice as long each time, up to the most.
const LOGIN_RETRY: Duration = Duration::from_secs(5);
const LOGIN_RETRY_MAX: Duration = Duration::from_secs(300);

/// Whether a login failed for a reason that passes (no connection, a busy server) rather than for
/// its details.
fn passing(e: &fr24::Error) -> bool {
    matches!(e, fr24::Error::Http(e) if e.status().is_none_or(|s| s.is_server_error() || s == reqwest::StatusCode::TOO_MANY_REQUESTS))
}

/// Whether a source's region overlaps the view; `None` is the whole world.
fn in_view(bounds: &radar::Bounds, area: Option<&BoundingBox>) -> bool {
    let Some(area) = area else {
        return true;
    };
    if f64::from(area.south) > bounds.north || f64::from(area.north) < bounds.south {
        return false;
    }
    let (west, east) = (f64::from(area.west), f64::from(area.east));
    if west > east {
        // the view straddles the antimeridian, so it is really two spans:
        // west..180 and -180..east. Neither radar region wraps itself.
        bounds.east >= west || bounds.west <= east
    } else {
        bounds.west <= east && bounds.east >= west
    }
}

impl Backend {
    /// Builds the HTTP client, stores the folders, loads `keys.json`, starts the two Trafikverket
    /// supervisors and the launch login. `rt` is where background work runs (also made [`rt`] if
    /// none is set yet); `events` is how it reaches the UI; `wake` is called after every event or
    /// stream message so the UI thread draws again.
    pub fn start(
        dirs: Dirs,
        rt: Handle,
        events: std::sync::mpsc::Sender<BackendEvent>,
        wake: Wake,
    ) -> CmdResult<Backend> {
        set_rt(rt.clone());
        let fr24 = Fr24::new().map_err(|e| format!("failed to build http client: {e}"))?;
        let backend = Backend::with(fr24, dirs, rt, Notifier::new(events, wake));
        backend.inner.dirs.share_cache();
        // every Swedish train's position as it comes, while the map shows them
        trafikverket::start_operator_streams(backend.inner.notifier.clone());
        // and the trains in view, close up, as live as a followed one
        trafikverket::start_view_streams(backend.inner.notifier.clone());
        // log in with the login saved on the keys page, else with credentials
        // from the environment or the fr24 config file, if any; until then
        // (or without them) requests are anonymous
        let saved = keys::load(&backend.inner.dirs);
        backend.log_in(saved);
        Ok(backend)
    }

    /// A backend around `fr24` that has started nothing.
    fn with(fr24: Fr24, dirs: Dirs, rt: Handle, notifier: Notifier) -> Backend {
        Backend {
            inner: Arc::new(Inner {
                fr24: RwLock::new(Arc::new(fr24)),
                follow: Mutex::new(None),
                reference: tokio::sync::Mutex::new(None),
                runways: tokio::sync::Mutex::new(None),
                nasr: Mutex::new(NasrSlot::default()),
                nasr_landed: tokio::sync::watch::Sender::new(0),
                colors: tokio::sync::Mutex::new(None),
                radar: tokio::sync::Mutex::new(HashMap::new()),
                radar_until: AtomicI64::new(i64::MAX),
                radar_fetching: Mutex::new(HashSet::new()),
                opensky: tokio::sync::Mutex::new(opensky::Cache::default()),
                dirs,
                rt,
                notifier,
            }),
        }
    }

    /// The launch login, in the background: a sign-in or sign-out made meanwhile wins. Without a
    /// connection yet, or with the server busy, it is tried again.
    fn log_in(&self, saved: keys::Keys) {
        let inner = self.inner.clone();
        self.inner.rt.spawn(async move {
            let before = inner.client();
            let creds = (!saved.fr24_email.is_empty() && !saved.fr24_password.is_empty()).then_some(
                fr24::auth::Credentials::UsernamePassword {
                    username: saved.fr24_email,
                    password: saved.fr24_password,
                },
            );
            let mut wait = LOGIN_RETRY;
            while Arc::ptr_eq(&inner.client(), &before) {
                let mut fr24 = Fr24::clone(&before);
                match fr24.login(creds.clone()).await {
                    Ok(Some(_)) => {
                        // a sign-in or sign-out made meanwhile wins
                        let swapped = {
                            let mut slot = inner.fr24.write().unwrap();
                            let swap = Arc::ptr_eq(&slot, &before);
                            if swap {
                                *slot = Arc::new(fr24);
                            }
                            swap
                        };
                        if swapped {
                            // the session shown has changed
                            inner.notifier.wake();
                        }
                        return;
                    }
                    Ok(None) => return,
                    Err(e) if passing(&e) => log::warn!("fr24 login failed, tried again in {} s: {e}", wait.as_secs()),
                    Err(e) => return log::warn!("fr24 login failed, continuing anonymously: {e}"),
                }
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(LOGIN_RETRY_MAX);
            }
        });
    }

    /// The Flightradar24 client in use now (signed in or not).
    pub fn client(&self) -> Arc<Fr24> {
        self.inner.client()
    }

    /// The folders it reads and writes.
    pub fn dirs(&self) -> &Dirs {
        &self.inner.dirs
    }

    /// The runtime its background work runs on.
    pub fn rt(&self) -> &Handle {
        &self.inner.rt
    }

    /// The UI's wake, for streams started outside it (`trains::follow`).
    pub fn waker(&self) -> Wake {
        self.inner.notifier.waker()
    }

    // ------------------------------------------------------------ Flightradar24

    /// Live flights within `area` (or the whole world), optionally only the
    /// given categories (`fr24::proto::common::Service` values). They are asked
    /// for in parts: `part` gets each one's flights as they come while others are
    /// still out, which shows by an area `missing` without `errors`. The answer
    /// has them all.
    pub async fn live_flights(
        &self,
        area: Option<BoundingBox>,
        services: Option<Vec<i32>>,
        mut part: impl FnMut(LiveSnapshot),
    ) -> CmdResult<LiveSnapshot> {
        let fr24 = self.client();
        let start = Instant::now();
        let area = area.unwrap_or(fr24::bbox::WORLD);
        let mut template = LiveFeedParams {
            limit: fr24.live_feed_limit(),
            ..LiveFeedParams::new(area)
        };
        if let Some(services) = services.filter(|s| !s.is_empty()) {
            template.services = services;
        }
        // vertical speed is a signed-in field; anonymous requests get four, all used
        let signed_in = fr24.auth().is_some();
        if signed_in {
            template.fields.push(fr24::grpc::LiveFeedField::Vspeed);
        }
        let flight = |f: fr24::proto::common::Flight| {
            let vspeed = f.extra_info.as_ref().map(|e| e.vspeed);
            LiveFlight {
                vspeed: if signed_in { vspeed } else { None },
                ..live_flight(f)
            }
        };
        let world = fr24
            .live_feed_area(&template, area, WORLD_CONCURRENCY, |feed, before| {
                part(LiveSnapshot {
                    flights: feed.flights[before..].iter().cloned().map(flight).collect(),
                    server_time_ms: feed.server_time_ms,
                    requests: feed.requests,
                    errors: Vec::new(),
                    missing: vec![convert::bounding_box(area)],
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    authenticated: signed_in,
                });
            })
            .await;
        if world.flights.is_empty()
            && let Some((_, e)) = world.errors.first()
        {
            return Err(e.to_string());
        }
        Ok(LiveSnapshot {
            server_time_ms: world.server_time_ms,
            requests: world.requests,
            errors: world
                .errors
                .iter()
                .map(|(b, e)| format!("{:.0}..{:.0}: {e}", b.west, b.east))
                .collect(),
            missing: world.errors.iter().map(|(b, _)| convert::bounding_box(*b)).collect(),
            flights: world.flights.into_iter().map(flight).collect(),
            elapsed_ms: start.elapsed().as_millis() as u64,
            authenticated: signed_in,
        })
    }

    pub async fn flight_details(&self, flight_id: u32) -> CmdResult<FlightDetailsRecord> {
        let response = self
            .client()
            .flight_details(&FlightDetailsParams::new(flight_id))
            .await
            .map_err(to_string)?;
        Ok(FlightDetailsRecord::from(&response))
    }

    /// Streams live updates for a flight. Replaces any previously followed flight.
    pub fn follow_flight(&self, flight_id: u32) -> Following<FollowEvent> {
        let fr24 = self.client();
        self.follow(move |tx| follow_task(fr24, flight_id, tx))
    }

    /// Starts `task` as the followed flight's stream, in place of the one before.
    fn follow<F, Fut>(&self, task: F) -> Following<FollowEvent>
    where
        F: FnOnce(FollowSender<FollowEvent>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let following = Following::spawn_on(&self.inner.rt, self.waker(), task);
        if let Some(previous) = self.inner.follow.lock().unwrap().replace(following.abort_handle()) {
            previous.abort();
        }
        following
    }

    pub fn unfollow_flight(&self) {
        if let Some(task) = self.inner.follow.lock().unwrap().take() {
            task.abort();
        }
    }

    /// The most tracked flights right now.
    pub async fn top_flights(&self) -> CmdResult<Vec<TopFlightRecord>> {
        let response = self
            .client()
            .top_flights(&TopFlightsParams { limit: 10 })
            .await
            .map_err(to_string)?;
        Ok(response
            .scoreboard_list
            .iter()
            .map(TopFlightRecord::from)
            .collect())
    }

    /// Search for live flights, airports, operators, schedules and aircraft.
    pub async fn search(&self, query: &str) -> CmdResult<Vec<FindEntry>> {
        let query = query.trim();
        if query.len() < 2 {
            return Ok(Vec::new());
        }
        let find = self
            .client()
            .find(&FindParams {
                query: query.to_owned(),
                limit: 20,
            })
            .await
            .map_err(to_string)?;
        Ok(find.results)
    }

    /// Airlines and airports, from a disk cache refreshed weekly.
    pub async fn reference_data(&self) -> CmdResult<Arc<reference::ReferenceData>> {
        let mut slot = self.inner.reference.lock().await;
        if let Some(data) = slot.as_ref() {
            return Ok(data.clone());
        }
        let path = self.inner.dirs.cache_file("reference.json");
        let data = Arc::new(reference::load(&self.client(), &path).await?);
        *slot = Some(data.clone());
        Ok(data)
    }

    /// The runways of the given airports (ICAO codes), from a disk cache of
    /// OurAirports' list refreshed weekly. Airports it doesn't know are left out.
    pub async fn airport_runways(&self, airports: Vec<String>) -> CmdResult<HashMap<String, Vec<runways::Runway>>> {
        let data = {
            let mut slot = self.inner.runways.lock().await;
            match slot.as_ref() {
                Some(data) => data.clone(),
                None => {
                    let path = self.inner.dirs.cache_file("runways.json");
                    let http = self.client().http().clone();
                    let data = Arc::new(runways::load(&http, &path).await?);
                    *slot = Some(data.clone());
                    data
                }
            }
        };
        let mut found: HashMap<String, Vec<runways::Runway>> = airports
            .into_iter()
            .take(16)
            .filter_map(|code| {
                let code = code.trim().to_ascii_uppercase();
                let list = data.airports.get(&code)?.clone();
                Some((code, list))
            })
            .collect();
        // US runways' ends take the FAA's lights (approach lights, PAPI, centreline...): the
        // realistic map's airfield lights; anything else, or a failed load, leaves them as they are
        // (North America and the Caribbean, with Guam and the Northern Marianas, and American Samoa)
        let american = |r: &runways::Runway| {
            r.ends.iter().any(|e| {
                ((15.0..=72.0).contains(&e.lat) && (-180.0..=-64.0).contains(&e.lon))
                    || ((13.0..=21.0).contains(&e.lat) && (144.0..=146.5).contains(&e.lon))
                    || ((-15.0..=-10.0).contains(&e.lat) && (-172.0..=-168.0).contains(&e.lon))
            })
        };
        // (never waited for: the runways go out at once, and the app asks again when the lights
        // land, [`Backend::runway_lights_changed`])
        if found.values().flatten().any(american)
            && let Some(ends) = self.nasr()
        {
            for list in found.values_mut() {
                nasr::attach(list, &ends);
            }
        }
        Ok(found)
    }

    /// The FAA's runway end lights as loaded so far, never waited for: asking starts their load in
    /// the background when they are not this cycle's (the copy on disk first, however old, then
    /// the FAA's), and a failed load is tried again [`NASR_RETRY`] later.
    fn nasr(&self) -> Option<Arc<nasr::Ends>> {
        let mut slot = self.inner.nasr.lock().unwrap();
        let due = !slot.fresh && !slot.loading && slot.retry_at.is_none_or(|t| Instant::now() >= t);
        if due {
            slot.loading = true;
            let backend = self.clone();
            self.inner.rt.spawn(async move { backend.load_nasr().await });
        }
        slot.ends.clone()
    }

    /// Loads the FAA's runway lights into the slot (see [`Backend::nasr`]).
    async fn load_nasr(&self) {
        let path = self.inner.dirs.cache_file(nasr::CACHE_FILE);
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or_default();
        let have = self.inner.nasr.lock().unwrap().ends.is_some();
        if !have {
            let cached = path.clone();
            if let Ok(Some(data)) = tokio::task::spawn_blocking(move || nasr::read_cache(&cached)).await {
                let fresh = nasr::fresh(&data, now_ms);
                self.nasr_loaded(data, fresh);
                if fresh {
                    self.inner.nasr.lock().unwrap().loading = false;
                    return;
                }
            }
        }
        let http = self.client().http().clone();
        let fetched = tokio::time::timeout(NASR_TIMEOUT, nasr::fetch_and_cache(&http, &path, now_ms))
            .await
            .unwrap_or_else(|_| Err("the FAA's runway lights took too long".into()));
        match fetched {
            Ok(data) => self.nasr_loaded(data, true),
            Err(e) => {
                log::warn!("{e} (tried again in {} s)", NASR_RETRY.as_secs());
                self.inner.nasr.lock().unwrap().retry_at = Some(Instant::now() + NASR_RETRY);
            }
        }
        self.inner.nasr.lock().unwrap().loading = false;
    }

    fn nasr_loaded(&self, data: nasr::NasrData, fresh: bool) {
        let ends = Arc::new(nasr::Ends::new(data.ends));
        {
            let mut slot = self.inner.nasr.lock().unwrap();
            slot.ends = Some(ends);
            slot.fresh = fresh;
        }
        self.inner.nasr_landed.send_modify(|n| *n += 1);
    }

    /// Waits until the FAA's runway lights have landed more than `seen` times (start from 0), and
    /// says how many times: then the runways of US airports asked for before have changed, and
    /// are worth asking for again.
    pub async fn runway_lights_changed(&self, seen: u64) -> u64 {
        let mut landed = self.inner.nasr_landed.subscribe();
        let landed = landed.wait_for(|n| *n > seen).await.map(|n| *n);
        match landed {
            Ok(n) => n,
            // (the sender lives as long as the backend this holds)
            Err(_) => std::future::pending().await,
        }
    }

    /// Arrivals or departures at an airport (IATA code), one page at a time.
    pub async fn airport_board(&self, code: &str, mode: board::Mode, page: Option<u32>) -> CmdResult<board::Board> {
        let params = AirportListParams {
            page: page.unwrap_or(1),
            limit: 25,
            ..AirportListParams::new(code.trim().to_uppercase(), board::api(mode))
        };
        let response = self
            .client()
            .airport_list(&params)
            .await
            .map_err(to_string)?;
        Ok(board::parse(&response, mode))
    }

    /// The latest flights flown by an aircraft, newest first.
    pub async fn aircraft_history(&self, registration: &str) -> CmdResult<Vec<FlightListRecord>> {
        let params = FlightListParams {
            limit: 10,
            ..FlightListParams::new(FlightListQuery::Reg(registration.trim().to_owned()))
        };
        let response = self
            .client()
            .flight_list(&params)
            .await
            .map_err(to_string)?;
        Ok(FlightListRecord::all(&response))
    }

    /// Livery colours derived from airline logos, per IATA code. Unknown codes
    /// are fetched (at most 40 per call) and remembered on disk.
    pub async fn airline_colors(&self, iatas: Vec<String>) -> CmdResult<HashMap<String, Option<liveries::LogoColors>>> {
        let path = self.inner.dirs.cache_file("livery-colors-2.json");
        let mut slot = self.inner.colors.lock().await;
        let cache = slot.get_or_insert_with(|| liveries::read_cache(&path));
        let wanted: Vec<String> = iatas
            .into_iter()
            .filter(|code| liveries::is_iata(code))
            .take(40)
            .collect();
        let missing: Vec<String> = wanted
            .iter()
            .filter(|code| !cache.contains_key(*code))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let fr24 = self.client();
            let fetched: Vec<Option<(String, Option<liveries::LogoColors>)>> =
                futures_util::stream::iter(missing)
                    .map(|code| {
                        let http = fr24.http().clone();
                        async move { liveries::fetch(&http, &code).await.ok().map(|colors| (code, colors)) }
                    })
                    .buffer_unordered(6)
                    .collect()
                    .await;
            cache.extend(fetched.into_iter().flatten());
            liveries::write_cache(&path, cache);
        }
        Ok(wanted
            .into_iter()
            .map(|code| {
                let colors = cache.get(&code).copied().flatten();
                (code, colors)
            })
            .collect())
    }

    /// The flight an aircraft is on now, as tracked by the OpenSky Network.
    /// `icao24` is the six-digit hex Mode S address.
    pub async fn opensky_track(&self, icao24: &str) -> CmdResult<Vec<opensky::TrackPoint>> {
        let http = self.client().http().clone();
        let mut cache = self.inner.opensky.lock().await;
        opensky::track(&http, &mut cache, icao24).await
    }

    // ------------------------------------------------------------ session and keys

    pub fn session_info(&self) -> session::SessionInfo {
        session::session_info(&self.client())
    }

    pub async fn sign_in(&self, email: &str, password: String) -> CmdResult<session::SessionInfo> {
        let (fr24, session) = session::sign_in(&self.client(), email, password).await?;
        *self.inner.fr24.write().unwrap() = Arc::new(fr24);
        Ok(session)
    }

    pub fn sign_out(&self) -> session::SessionInfo {
        let (fr24, session) = session::sign_out(&self.client());
        *self.inner.fr24.write().unwrap() = Arc::new(fr24);
        session
    }

    /// The keys in use now.
    pub fn keys(&self) -> keys::Keys {
        keys::current()
    }

    /// Saves the keys to `keys.json` and puts them in use. Blocking file I/O.
    pub fn save_keys(&self, keys: keys::Keys) -> CmdResult<keys::Keys> {
        keys::save(&self.inner.dirs, keys)
    }

    // ------------------------------------------------------------ radar

    /// The newest 3D radar volumes for the sources visible in `area` (or
    /// everywhere, when it is `None`): NOAA MRMS over North America, fetched at
    /// most every few minutes. Anything already
    /// cached is returned either way, unless it is over an hour old. The images
    /// themselves are then read with [`Backend::radar_image`].
    pub async fn radar_frame(&self, area: Option<BoundingBox>) -> CmdResult<Vec<radar::VolumeInfo>> {
        let state = &self.inner;
        let http = state.client().http().clone();
        let stale: Vec<&'static str> = {
            let held = state.radar.lock().await;
            RADAR_SOURCES
                .iter()
                .filter(|(source, bounds)| {
                    in_view(bounds, area.as_ref())
                        && held
                            .get(source)
                            .is_none_or(|v| v.fetched.elapsed() >= radar::MAX_AGE)
                })
                .map(|(source, _)| *source)
                .collect()
        };
        // the frontend polls on a timer without waiting for the previous call, and
        // a fetch can outlast one tick, so claim each source for the duration
        let claimed: Vec<&'static str> = {
            let mut fetching = state.radar_fetching.lock().unwrap();
            stale
                .into_iter()
                .filter(|source| fetching.insert(source))
                .collect()
        };
        if !claimed.is_empty() {
            // (the only source)
            match mrms::fetch(&http).await {
                Ok(volume) => self.hold_rain(volume).await,
                // keep showing the previous volume if a refresh fails
                Err(e) => eprintln!("mrms radar unavailable: {e}"),
            }
            let mut fetching = state.radar_fetching.lock().unwrap();
            for source in &claimed {
                fetching.remove(source);
            }
        }
        let held = state.radar.lock().await;
        // only a fetch we actually ran and that produced nothing is a failure;
        // a view with no radar coverage legitimately has nothing to show
        if held.is_empty() && !claimed.is_empty() {
            return Err("no radar volume could be loaded".into());
        }
        // rain kept while its source is late or out of reach would pass for new
        if mrms::time_now() > state.radar_until.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        Ok(held.values().map(|v| v.info()).collect())
    }

    async fn hold_rain(&self, volume: radar::Volume) {
        let mut held = self.inner.radar.lock().await;
        self.inner.radar_until.store(volume.time + mrms::MAX_AGE_S, Ordering::Relaxed);
        held.insert("mrms", Arc::new(volume));
    }

    /// One layer of a source's current volume: `ground` or a height in km such as
    /// `3` (isoband shapes, see `radar::contour`), or `coverage` (one byte per
    /// mask cell).
    pub async fn radar_image(&self, source: &str, name: &str) -> CmdResult<Vec<u8>> {
        let volume = self
            .inner
            .radar
            .lock()
            .await
            .get(source)
            .cloned()
            .ok_or("no such radar source")?;
        let bytes = volume.image(name).ok_or("no image by that name")?;
        Ok(bytes)
    }

    // ------------------------------------------------------------ export

    /// Writes an exported file (built by the caller) to the Downloads folder
    /// without overwriting anything there; where it went. Blocking file I/O.
    pub fn save_export(&self, file_name: &str, contents: &str) -> CmdResult<PathBuf> {
        export::save(self.inner.dirs.downloads.as_deref(), file_name, contents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn counter() -> (Arc<AtomicUsize>, Wake) {
        let n = Arc::new(AtomicUsize::new(0));
        let m = n.clone();
        (n, Arc::new(move || {
            m.fetch_add(1, Ordering::SeqCst);
        }))
    }

    #[test]
    fn a_notifier_queues_the_event_and_wakes_the_ui() {
        let (woken, wake) = counter();
        let (tx, rx) = std::sync::mpsc::channel();
        let notifier = Notifier::new(tx, wake);
        assert!(notifier.clone().notify(BackendEvent::TrainsChanged));
        assert!(notifier.notify(BackendEvent::UpdateReady { version: "1.2.3".into() }));
        assert_eq!(rx.try_recv(), Ok(BackendEvent::TrainsChanged));
        assert_eq!(rx.try_recv(), Ok(BackendEvent::UpdateReady { version: "1.2.3".into() }));
        assert_eq!(woken.load(Ordering::SeqCst), 2);
        notifier.wake();
        assert_eq!(woken.load(Ordering::SeqCst), 3);
        // the UI gone: nothing to queue on, said so
        drop(rx);
        assert!(!notifier.notify(BackendEvent::TrainsChanged));
    }

    #[tokio::test]
    async fn a_following_delivers_in_order_and_wakes_after_each() {
        let (woken, wake) = counter();
        let mut following = Following::spawn_on(&Handle::current(), wake, |tx| async move {
            for i in 0..3 {
                tx.send(i).unwrap();
            }
        });
        let mut got = Vec::new();
        while let Some(v) = following.rx.recv().await {
            got.push(v);
        }
        assert_eq!(got, [0, 1, 2]);
        assert_eq!(woken.load(Ordering::SeqCst), 3);
        assert_eq!(following.try_recv(), None);
    }

    #[tokio::test]
    async fn dropping_a_following_aborts_its_task() {
        let (_, wake) = counter();
        let (ended_tx, ended_rx) = tokio::sync::oneshot::channel::<()>();
        let following = Following::<u32>::spawn_on(&Handle::current(), wake, |tx| async move {
            // held until the task is dropped, which closes the other end
            let _held = ended_tx;
            tx.send(1).unwrap();
            std::future::pending::<()>().await;
        });
        let task = following.abort_handle();
        drop(following);
        tokio::time::timeout(Duration::from_secs(5), ended_rx).await.expect("the task was aborted").unwrap_err();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !task.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn sending_fails_once_the_receiver_is_gone() {
        let (woken, wake) = counter();
        let (tx, rx) = unbounded_channel();
        let sender = FollowSender { tx, wake };
        assert_eq!(sender.send(1), Ok(()));
        drop(rx);
        assert!(sender.is_closed());
        assert_eq!(sender.send(2), Err(2));
        assert_eq!(woken.load(Ordering::SeqCst), 1, "no wake for an event nobody gets");
    }

    #[test]
    fn desktop_folders_are_named_after_the_app() {
        // CI containers may have no home at all: then there is nothing to check
        let Some(dirs) = Dirs::desktop() else { return };
        assert!(dirs.cache.ends_with(APP_ID) && dirs.config.ends_with(APP_ID));
        assert_eq!(dirs.cache_file("reference.json"), dirs.cache.join("reference.json"));
        assert_eq!(dirs.config_file("keys.json"), dirs.config.join("keys.json"));
    }

    #[tokio::test]
    async fn the_runtime_is_the_callers_until_one_is_set() {
        // the first use inside a runtime takes that runtime, unless a test has set one (only
        // `lasting_rt`, which outlives every test, is ever set)
        let n = rt().spawn(async { 7 }).await.unwrap();
        assert_eq!(n, 7);
    }

    fn bbox(south: f32, north: f32, west: f32, east: f32) -> BoundingBox {
        BoundingBox {
            south,
            north,
            west,
            east,
        }
    }

    #[test]
    fn buffered_positions_keep_only_sane_increasing_times() {
        use fr24::proto::common::{PositionBuffer, RecentPosition};
        let at = |delta_ms| RecentPosition { delta_lat: 1, delta_lon: 2, delta_ms };
        let buffer = PositionBuffer {
            recent_positions_list: vec![at(2000), at(1500), at(4000), at(4_294_961_250), at(6000)],
        };
        let kept: Vec<i32> = buffered_positions(Some(&buffer)).iter().map(|p| p[2]).collect();
        assert_eq!(kept, [2000, 4000, 6000]);
        assert!(buffered_positions(None).is_empty());
    }

    #[tokio::test]
    async fn a_login_is_tried_again_only_for_what_passes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        // three answers, then nobody
        tokio::spawn(async move {
            for status in ["503 Service Unavailable", "429 Too Many Requests", "403 Forbidden"] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = socket.read(&mut [0; 1024]).await;
                let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        let http = fr24::client_builder().no_proxy().build().unwrap();
        let mut again = Vec::new();
        for _ in 0..4 {
            let e = http.get(&at).send().await.and_then(reqwest::Response::error_for_status).unwrap_err();
            again.push(passing(&fr24::Error::Http(e)));
        }
        assert_eq!(again, [true, true, false, true]);
        assert!(!passing(&fr24::Error::Auth("wrong password".into())));
    }

    #[test]
    fn only_sources_in_view_are_fetched() {
        let mrms = RADAR_SOURCES[0].1;
        // no view at all means the whole globe
        assert!(in_view(&mrms, None));
        // the US plains see it, central Europe and the south Pacific don't
        assert!(in_view(&mrms, Some(&bbox(35.0, 45.0, -105.0, -95.0))));
        assert!(!in_view(&mrms, Some(&bbox(47.0, 54.0, 5.0, 15.0))));
        assert!(!in_view(&mrms, Some(&bbox(-40.0, -10.0, -150.0, -120.0))));
    }

    #[test]
    fn views_across_the_antimeridian() {
        let mrms = RADAR_SOURCES[0].1;
        // Alaska to Japan: west of the dateline, so no US east of -130
        let far_north = bbox(40.0, 60.0, 140.0, -140.0);
        assert!(!in_view(&mrms, Some(&far_north)));
        // a wrap wide enough to reach back over the CONUS grid
        let wide = bbox(20.0, 55.0, 140.0, -100.0);
        assert!(in_view(&mrms, Some(&wide)));
    }

    /// Folders of its own for one test, removed when it ends.
    struct TempDirs(Dirs);

    impl TempDirs {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("rustradar-backend-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            Self(Dirs { cache: root.join("cache"), config: root.join("config"), downloads: Some(root.join("downloads")) })
        }
    }

    impl Drop for TempDirs {
        fn drop(&mut self) {
            if let Some(root) = self.0.cache.parent() {
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }

    /// A runtime that outlives every test: one a test runtime's end would take
    /// down must not become [`rt`], which outlives them all.
    fn lasting_rt() -> Handle {
        static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        RT.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap()
        })
        .handle()
        .clone()
    }

    /// A backend that has started nothing (no streams, no login).
    fn quiet_backend(dirs: Dirs, rt: Handle) -> (Backend, std::sync::mpsc::Receiver<BackendEvent>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (_, wake) = counter();
        (Backend::with(Fr24::new().unwrap(), dirs, rt, Notifier::new(tx, wake)), rx)
    }

    #[test]
    fn keys_are_saved_in_the_config_folder_and_read_at_start() {
        // the only test that sets the keys in use, which are one process-wide cell
        let temp = TempDirs::new("keys");
        let (backend, _events) = quiet_backend(temp.0.clone(), lasting_rt());
        // no Flightradar24 login here: starting would sign in with it
        let keys = keys::Keys { trafiklab_gtfs: " gtfs \n".into(), trafiklab_oxyfi: "oxyfi".into(), ..Default::default() };
        let saved = backend.save_keys(keys).unwrap();
        assert_eq!(saved.trafiklab_gtfs, "gtfs");
        assert_eq!(backend.keys(), saved);
        let file = temp.0.config.join("keys.json");
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(json["trafiklabGtfs"], "gtfs");
        assert_eq!(json["fr24Password"], "");
        assert!(!temp.0.config.join("keys.json.tmp").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }

        // a new start reads them back
        *keys::cell().write().unwrap() = keys::Keys::default();
        let (tx, _rx) = std::sync::mpsc::channel();
        let started = Backend::start(temp.0.clone(), lasting_rt(), tx, Arc::new(|| {})).unwrap();
        assert_eq!(started.keys(), saved);
        assert_eq!(started.dirs(), &temp.0);
    }

    #[test]
    fn exports_go_to_the_downloads_folder() {
        let temp = TempDirs::new("export");
        let (backend, _events) = quiet_backend(temp.0.clone(), lasting_rt());
        let first = backend.save_export("BAW117 LHR-JFK.kml", "<kml/>").unwrap();
        assert_eq!(first, temp.0.downloads.clone().unwrap().join("BAW117 LHR-JFK.kml"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "<kml/>");
        let second = backend.save_export("BAW117 LHR-JFK.kml", "<kml/>").unwrap();
        assert!(second.ends_with("BAW117 LHR-JFK (2).kml"));
        // phones have no Downloads folder
        let (phone, _events) = quiet_backend(Dirs { downloads: None, ..temp.0.clone() }, lasting_rt());
        assert_eq!(phone.save_export("a.kml", "").unwrap_err(), "No Downloads folder to save to");
    }

    #[tokio::test]
    async fn radar_images_need_a_volume() {
        let temp = TempDirs::new("radar");
        let (backend, _events) = quiet_backend(temp.0.clone(), Handle::current());
        assert_eq!(backend.radar_image("mrms", "3").await.unwrap_err(), "no such radar source");
        // a view nothing covers fetches nothing, and that is no failure
        let pacific = bbox(-40.0, -10.0, -150.0, -120.0);
        assert!(backend.radar_frame(Some(pacific)).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn rain_over_an_hour_old_is_not_answered() {
        let temp = TempDirs::new("rain");
        let (backend, _events) = quiet_backend(temp.0.clone(), Handle::current());
        for (age, shown) in [(59 * 60, 1), (61 * 60, 0)] {
            // (just fetched, so nothing is asked for)
            let volume = radar::Volume {
                source: "mrms",
                time: mrms::time_now() - age,
                fetched: Instant::now(),
                bounds: mrms::BOUNDS,
                ground: Vec::new(),
                levels: Vec::new(),
                coverage: Vec::new(),
                coverage_size: (0, 0),
            };
            backend.hold_rain(volume).await;
            assert_eq!(backend.radar_volumes(None).await.unwrap().len(), shown, "{age} s old");
        }
    }

    /// A US airport's runways come at once, without the FAA's lights while they load (here from
    /// this cycle's copy on disk, nothing fetched); their landing is told, and the runways asked
    /// for again then carry them.
    #[tokio::test]
    async fn runway_lights_never_hold_the_runways_up() {
        let temp = TempDirs::new("nasr");
        let (backend, _events) = quiet_backend(temp.0.clone(), Handle::current());
        let end = |ident: &str, lat: f64, lon: f64| runways::RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft: 0.0, lights: None };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        let ksfo = runways::Runway { surface: "ASP".into(), ends: [end("10L", 37.6287, -122.3934), end("28R", 37.6135, -122.3571)], ..runways::Runway::default() };
        let data = runways::RunwayData { fetched_at: now, airports: HashMap::from([("KSFO".to_string(), vec![ksfo])]) };
        std::fs::create_dir_all(&temp.0.cache).unwrap();
        std::fs::write(temp.0.cache_file("runways.json"), serde_json::to_vec(&data).unwrap()).unwrap();
        let lit = |approach: &str| rustradar_core::model::EndLights { approach: approach.into(), centreline: Some(true), ..Default::default() };
        let ends = vec![
            nasr::NasrEnd { ident: "10L".into(), lat: 37.62873872, lon: -122.39339186, lights: lit("") },
            nasr::NasrEnd { ident: "28R".into(), lat: 37.61353361, lon: -122.35714111, lights: lit("ALSF2") },
        ];
        let cached = nasr::NasrData { fetched_at: now, archive: "test".into(), ends };
        std::fs::write(temp.0.cache_file(nasr::CACHE_FILE), serde_json::to_vec(&cached).unwrap()).unwrap();

        let first = tokio::time::timeout(Duration::from_secs(5), backend.airport_runways(vec!["KSFO".into()])).await.unwrap().unwrap();
        assert_eq!(first["KSFO"][0].ends[1].lights, None, "not waited for");
        let landed = tokio::time::timeout(Duration::from_secs(5), backend.runway_lights_changed(0)).await.unwrap();
        assert_eq!(landed, 1);
        let again = backend.airport_runways(vec!["KSFO".into()]).await.unwrap();
        assert_eq!(again["KSFO"][0].ends[1].lights.as_ref().unwrap().approach, "ALSF2");
        // this cycle's: not loaded again
        assert!(!backend.inner.nasr.lock().unwrap().loading);
        assert!(tokio::time::timeout(Duration::from_millis(200), backend.runway_lights_changed(1)).await.is_err());
    }

    #[tokio::test]
    async fn signing_out_swaps_the_client_for_every_clone() {
        let temp = TempDirs::new("session");
        let (backend, _events) = quiet_backend(temp.0.clone(), Handle::current());
        let other = backend.clone();
        let before = backend.client();
        let session = backend.sign_out();
        assert!(!session.authenticated && session.expires.is_none());
        assert!(!Arc::ptr_eq(&before, &other.client()), "a clone sees the new client");
        assert!(!other.session_info().authenticated);
    }

    #[tokio::test]
    async fn following_a_flight_replaces_the_one_before() {
        let temp = TempDirs::new("follow");
        let (backend, _events) = quiet_backend(temp.0.clone(), Handle::current());
        // streams that never end by themselves (and never reach the network)
        let first = backend.follow(|_| std::future::pending());
        let second = backend.follow(|_| std::future::pending());
        let ended = |f: &Following<FollowEvent>| {
            let task = f.abort_handle();
            async move {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !task.is_finished() {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .is_ok()
            }
        };
        assert!(ended(&first).await, "the first flight is no longer followed");
        assert!(!second.is_finished());
        backend.unfollow_flight();
        assert!(ended(&second).await, "nor is any once unfollowed");
    }

    /// The version a build publishes: the app package's (`rustradar`, the Tauri app now and the
    /// native app after stage 12) as `Cargo.lock` holds it; CI writes the release version there
    /// (`cargo xtask bump`, `scripts/version.mjs`) before building.
    fn release_version() -> String {
        let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock")).unwrap();
        let mut lines = lock.lines().map(str::trim_end);
        while let Some(line) = lines.next() {
            if line == r#"name = "rustradar""# {
                let version = lines.next().and_then(|l| l.strip_prefix(r#"version = ""#)?.strip_suffix('"'));
                return version.expect("the app's Cargo.lock entry has a version").to_owned();
            }
        }
        panic!("Cargo.lock has no entry for the package rustradar");
    }

    #[test]
    fn the_user_agents_carry_the_release_version() {
        let release = release_version();
        assert_eq!(env!("CARGO_PKG_VERSION"), release, "this crate's version is the app's: `cargo xtask bump {release}`");
        // byte for byte today's (src-tauri/src at v0.3.16), with the version the build publishes
        let agent = |about: &str| format!("RustRadar/{release} ({about})");
        let repository = "+https://github.com/felixgoff/RustRadar";
        assert_eq!(USER_AGENT, agent(repository));
        assert_eq!(trains::USER_AGENT, agent(repository));
        assert_eq!(adsblol::USER_AGENT, agent(&format!("desktop flight radar; {repository}")));
        assert_eq!(geocode::USER_AGENT, agent(&format!("desktop flight radar; place search; {repository}")));
        assert_eq!(
            taxiways::USER_AGENT,
            agent(&format!("desktop flight radar; airport taxiways for ground traffic; {repository}"))
        );
        assert_eq!(
            airport_osm::USER_AGENT,
            agent(&format!("desktop flight radar; airport buildings and floodlights for the 3D map; {repository}"))
        );
        assert_eq!(train_media::USER_AGENT, agent(&format!("{repository}; train pictures")));
    }

    #[test]
    fn every_user_agent_is_built_from_this_crates_version() {
        // a `"RustRadar/…` literal anywhere outside the tests is followed by this crate's version,
        // so no request can carry another (the app's version is this crate's, the test above)
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut sites = 0;
        for entry in std::fs::read_dir(&src).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let code = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (at, needle) in code.match_indices("\"RustRadar/") {
                let rest: String = code[at + needle.len()..].chars().filter(|c| !c.is_whitespace()).take(28).collect();
                assert_eq!(rest, r#"",env!("CARGO_PKG_VERSION"),"#, "{}: a user agent with another version", path.display());
                sites += 1;
            }
        }
        // the crate's, trains' and the four with a purpose of their own at least
        assert!(sites >= 6, "{sites}");
    }
}
