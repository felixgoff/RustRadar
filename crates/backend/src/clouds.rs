//! The clouds as they are now, the world over, for the realistic globe (item R10; doc 04 §9;
//! `clouds.ts`): EUMETSAT's world cloud map (EUMETView), its geostationary satellites' infrared at
//! 10.8 µm stitched round the Earth every three hours, one JPEG of 4096 × 1934 over
//! [`BOUNDS`] (the map's clouds layer turns its grey into cloud).
//!
//! [`Feed`] is `cloudPicture(onLoad)`: called while the clouds show (the app's state, each frame
//! on the realistic basemap below zoom 6.5, as today's `buildLayers` calls it at each render),
//! it asks for the picture when it is due ([`is_due`]: not while an ask is out; an hour after the
//! last ask once there is a picture, five minutes while there is none; the time counts from the
//! ask's start, success or not) and hands over the latest [`Picture`] once one has come. A failed
//! ask (no answer, a status that is not ok, a body that is no picture) keeps the picture there
//! was, as today's `.catch(() => {})` does.
//!
//! The daily snow map ([`crate::snow`]), the lightning ([`crate::lightning`]), the northern lights
//! ([`crate::aurora`]) and the rocket launches ([`crate::launches`]) are had the same way, each by its
//! [`Spec`].
//!
//! Sources: the network ([`Source::Network`]: [`URL`] through the app's HTTP client on the
//! runtime, waking the main thread when the answer is in), a `--fixture` folder ([`Source::Fixture`]:
//! [`FIXTURE`] in it, read at the ask itself, so the first frame that asks has it), or none
//! ([`Source::None`]: shots without a fixture folder and tests never ask).
//!
//! The picture is handed over as the JPEG's bytes ([`Picture::jpeg`]), checked to be a picture
//! (its header read, as `createImageBitmap` would refuse what is not one); the map decodes it on
//! its worker pool. `scene::clouds` has the same constants and the same rule (`picture_due`),
//! ported with `clouds.ts` in stage 1; this module cannot see it (the backend depends on `core`
//! only), so the two are kept equal by hand.
//!
//! Deviations: the ask gives up after [`TIMEOUT`] (a `fetch` has no time limit, and an ask that
//! never ends would stop the asking for good); the picture is not cached on disk (today's browser
//! cache may keep it, for at most what EUMETView's headers allow).

use std::fmt::Debug;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::runtime::Handle;

use crate::{CmdResult, Wake};

/// Who to credit (`CLOUDS_ATTRIBUTION`).
pub const ATTRIBUTION: &str = "Clouds: © EUMETSAT";
/// The picture's edges, `[west, south, east, north]` (`CLOUD_BOUNDS`): as far north and south as
/// the flat map goes.
pub const BOUNDS: [f64; 4] = [-180.0, -85.0, 180.0, 85.0];
/// The picture: WMS 1.3.0 in EPSG:4326, so its bounding box is latitude first (`clouds.ts`'s
/// `URL`).
pub const URL: &str = "https://view.eumetsat.int/geoserver/wms?service=WMS&version=1.3.0&request=GetMap&layers=mumi:worldcloudmap_ir108&styles=&crs=EPSG:4326&bbox=-85,-180,85,180&width=4096&height=1934&format=image/jpeg";
/// A newer picture is asked for this long after the last ask, ms (`REFRESH_MS`).
pub const REFRESH_MS: f64 = 60.0 * 60_000.0;
/// While there is no picture (after a failure), asked for again this soon, ms (`RETRY_MS`).
pub const RETRY_MS: f64 = 5.0 * 60_000.0;
/// How long an ask may take.
pub const TIMEOUT: Duration = Duration::from_secs(120);
/// A `--fixture` folder's picture, as `cargo xtask fixtures` keeps it (`clouds/`, with a `.json`
/// saying when it was fetched).
pub const FIXTURE: &str = "clouds/worldcloudmap_ir108.jpg";

/// What a [`Feed`] asks for.
#[derive(Debug, Clone, Copy)]
pub struct Spec<T> {
    /// Where it is at a time (Unix ms): the first of these that answers with one that can be read.
    pub urls: fn(f64) -> Vec<String>,
    /// Its file in a `--fixture` folder.
    pub fixture: &'static str,
    /// A newer one is asked for this long after the last ask, ms.
    pub refresh_ms: f64,
    pub read: fn(Vec<u8>) -> CmdResult<T>,
}

/// The cloud picture's.
pub const CLOUDS: Spec<Picture> = Spec { urls: |_| vec![URL.to_owned()], fixture: FIXTURE, refresh_ms: REFRESH_MS, read: Picture::new };

/// Whether to ask for the picture at `now_ms` (`cloudPicture`'s test): not while an ask is out
/// (`loading`), else `refresh_ms` after the last ask (`asked_at_ms`, `None` before the first:
/// the TypeScript's `-Infinity`) once there is a picture, [`RETRY_MS`] while there is none.
pub fn is_due(now_ms: f64, asked_at_ms: Option<f64>, have_picture: bool, loading: bool, refresh_ms: f64) -> bool {
    let wait = if have_picture { refresh_ms } else { RETRY_MS };
    !loading && asked_at_ms.is_none_or(|asked| now_ms - asked > wait)
}

/// A cloud picture as it came: the JPEG's bytes (shared, so the map's scene takes it without a
/// copy) and its size from its header.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub jpeg: Arc<[u8]>,
    pub width: u32,
    pub height: u32,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({} × {}, {} bytes)", self.width, self.height, self.jpeg.len())
    }
}

impl Picture {
    /// `bytes` as a picture: an error when its header is not one an image decoder reads (an
    /// error page, a WMS exception sent with status 200).
    pub fn new(bytes: Vec<u8>) -> CmdResult<Picture> {
        let (width, height) = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|e| e.to_string())?
            .into_dimensions()
            .map_err(|e| format!("the cloud picture is no picture: {e}"))?;
        Ok(Picture { jpeg: bytes.into(), width, height })
    }
}

/// The client the picture is asked with: the app's (`fr24::client_builder()`, doc 07 §2.3).
fn client() -> Option<&'static reqwest::Client> {
    static C: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    C.get_or_init(|| {
        fr24::client_builder()
            .user_agent(crate::USER_AGENT)
            .timeout(TIMEOUT)
            // (the northern lights' numbers are a sixth as large)
            .gzip(true)
            .build()
            .ok()
    })
    .as_ref()
}

/// What is at `url`, asked with `http`: an error when it cannot be had or its status is not ok.
pub async fn fetch(http: &reqwest::Client, url: &str) -> CmdResult<Vec<u8>> {
    let response = http.get(url).send().await.map_err(|e| format!("can't reach the server: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("the server answered {}", status.as_u16()));
    }
    Ok(response.bytes().await.map_err(|e| e.to_string())?.to_vec())
}

/// The wake, which has no `Debug` of its own.
struct Waker(Wake);

impl Debug for Waker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Wake")
    }
}

/// Where a [`Feed`]'s pictures come from.
#[derive(Debug)]
enum Source {
    /// Nowhere: never asked.
    None,
    /// A `--fixture` folder, read at the ask.
    Fixture(PathBuf),
    /// The network: the spec's (`url` instead in tests) through `http` on `rt`, `wake` once the
    /// answer is in.
    Network { rt: Handle, wake: Waker, http: Option<reqwest::Client>, url: Option<String> },
}

/// `cloudPicture`: the latest cloud picture, and the asks for a newer one (see the module docs).
#[derive(Debug)]
pub struct Feed<T = Picture> {
    spec: Spec<T>,
    source: Source,
    /// When the last ask started (local Unix ms; `askedAt`).
    asked_at_ms: Option<f64>,
    /// The ask out (`loading`): its answer, once.
    loading: Option<Receiver<CmdResult<T>>>,
    /// The latest picture (`image`).
    picture: Option<T>,
}

impl<T: Send + 'static> Feed<T> {
    /// The feed for the app: the `--fixture` folder's when there is one, else the network's on
    /// `network`'s runtime when there is one, else one that never asks.
    pub fn new(spec: Spec<T>, fixture: Option<&Path>, network: Option<(Handle, Wake)>) -> Self {
        let source = match (fixture, network) {
            (Some(dir), _) => Source::Fixture(dir.into()),
            (None, Some((rt, wake))) => Source::Network { rt, wake: Waker(wake), http: None, url: None },
            (None, None) => Source::None,
        };
        Feed { spec, source, asked_at_ms: None, loading: None, picture: None }
    }

    /// Goes on from `picture`, asked for at `asked_at_ms` (one kept from an earlier run).
    pub fn resume(&mut self, picture: T, asked_at_ms: f64) {
        (self.picture, self.asked_at_ms) = (Some(picture), Some(asked_at_ms));
    }

    /// The next picture is due this long after the last ask.
    pub fn set_refresh_ms(&mut self, refresh_ms: f64) {
        self.spec.refresh_ms = refresh_ms;
    }

    /// One frame of `cloudPicture`: while the clouds are `wanted` (they show), asks for the
    /// picture when it is due at `now_ms` (local Unix ms); then takes the answer if it is in.
    /// Whether a new picture came (the scene should be built again: today's `onLoad`).
    pub fn poll(&mut self, now_ms: f64, wanted: bool) -> bool {
        if wanted && !matches!(self.source, Source::None) && is_due(now_ms, self.asked_at_ms, self.picture.is_some(), self.loading.is_some(), self.spec.refresh_ms) {
            self.asked_at_ms = Some(now_ms);
            self.loading = Some(self.ask(now_ms));
        }
        let Some(rx) = &self.loading else { return false };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("the ask went away".to_owned()),
        };
        self.loading = None;
        match answer {
            Ok(picture) => {
                self.picture = Some(picture);
                true
            }
            Err(e) => {
                log::warn!("{}: {e}", self.spec.fixture);
                false
            }
        }
    }

    /// Starts an ask; its answer comes on the receiver (at once from a fixture folder).
    fn ask(&self, now_ms: f64) -> Receiver<CmdResult<T>> {
        let (tx, rx) = mpsc::channel();
        let Spec { urls, fixture, read, .. } = self.spec;
        match &self.source {
            Source::None => {}
            Source::Fixture(dir) => {
                let path = dir.join(fixture);
                let _ = tx.send(std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display())).and_then(read));
            }
            Source::Network { rt, wake, http, url } => {
                let (wake, http) = (wake.0.clone(), http.clone());
                let urls = url.clone().map_or_else(|| urls(now_ms), |url| vec![url]);
                rt.spawn(async move {
                    let mut answer = Err("no HTTP client".to_owned());
                    if let Some(http) = http.or_else(|| client().cloned()) {
                        for url in urls {
                            answer = match fetch(&http, &url).await {
                                // (the snow map takes most of a second to read)
                                Ok(bytes) => tokio::task::spawn_blocking(move || read(bytes)).await.unwrap_or_else(|e| Err(e.to_string())),
                                Err(e) => Err(e),
                            };
                            if answer.is_ok() {
                                break;
                            }
                        }
                    }
                    // (a feed that is gone wants nothing)
                    let _ = tx.send(answer);
                    wake();
                });
            }
        }
        rx
    }

    /// The latest picture (`image`; `None` until one has come).
    pub fn picture(&self) -> Option<&T> {
        self.picture.as_ref()
    }

    /// Whether an ask is out (`loading`).
    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    /// When the last ask started (`askedAt`; `None` before the first).
    pub fn asked_at_ms(&self) -> Option<f64> {
        self.asked_at_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Semaphore;

    const T0: f64 = 1_794_446_629_000.0;

    /// The committed fixture folder (`crates/map/tests/data`).
    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/tests/data")
    }

    /// A small grey JPEG.
    fn jpeg() -> Vec<u8> {
        let picture = image::GrayImage::from_fn(16, 8, |x, y| image::Luma([(x * 16 + y) as u8]));
        let mut out = Vec::new();
        image::DynamicImage::ImageLuma8(picture).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg).expect("a JPEG");
        out
    }

    #[test]
    fn the_url_asks_for_the_bounds_latitude_first() {
        let [west, south, east, north] = BOUNDS;
        assert!(URL.contains(&format!("&bbox={south},{west},{north},{east}&")));
        assert!(URL.ends_with("&width=4096&height=1934&format=image/jpeg"));
        assert!(URL.starts_with("https://view.eumetsat.int/geoserver/wms?service=WMS&version=1.3.0&request=GetMap&layers=mumi:worldcloudmap_ir108&styles="));
    }

    /// `clouds.ts`'s rule, as `scene::clouds::picture_due` has it.
    #[test]
    fn asked_for_hourly_and_again_soon_after_a_failure() {
        assert!(is_due(0.0, None, false, false, REFRESH_MS));
        assert!(!is_due(0.0, None, false, true, REFRESH_MS));
        assert!(!is_due(1000.0 + RETRY_MS, Some(1000.0), false, false, REFRESH_MS));
        assert!(is_due(1001.0 + RETRY_MS, Some(1000.0), false, false, REFRESH_MS));
        assert!(!is_due(1001.0 + RETRY_MS, Some(1000.0), true, false, REFRESH_MS));
        assert!(is_due(1001.0 + REFRESH_MS, Some(1000.0), true, false, REFRESH_MS));
        assert!(!is_due(1001.0 + REFRESH_MS, Some(1000.0), true, true, REFRESH_MS));
        assert_eq!((REFRESH_MS, RETRY_MS), (3_600_000.0, 300_000.0));
    }

    #[test]
    fn the_fixture_picture_is_eumetsats_4096_by_1934() {
        let picture = Picture::new(std::fs::read(fixture_dir().join(FIXTURE)).unwrap()).expect("the committed picture");
        assert_eq!((picture.width, picture.height), (4096, 1934));
        assert_eq!(&picture.jpeg[..3], &[0xff, 0xd8, 0xff]);
        let json = std::fs::read_to_string(fixture_dir().join("clouds/worldcloudmap_ir108.json")).unwrap();
        assert!(json.contains(&format!("\"url\": \"{URL}\"")), "{json}");
    }

    #[test]
    fn what_is_no_picture_is_refused() {
        assert!(Picture::new(b"<?xml version=\"1.0\"?><ServiceExceptionReport/>".to_vec()).is_err());
        assert!(Picture::new(Vec::new()).is_err());
        let p = Picture::new(jpeg()).unwrap();
        assert_eq!((p.width, p.height), (16, 8));
        assert_eq!(format!("{p:?}"), format!("Picture(16 × 8, {} bytes)", p.jpeg.len()));
    }

    /// A fixture folder's picture is there at the first poll that wants it, not before; asked
    /// again hourly while wanted.
    #[test]
    fn a_fixture_folder_answers_at_once() {
        let mut feed = Feed::new(CLOUDS, Some(&fixture_dir()), None);
        assert!(!feed.poll(T0, false), "not wanted: not asked");
        assert_eq!((feed.picture(), feed.asked_at_ms()), (None, None));
        assert!(feed.poll(T0, true));
        assert_eq!(feed.picture().map(|p| (p.width, p.height)), Some((4096, 1934)));
        assert_eq!((feed.asked_at_ms(), feed.loading()), (Some(T0), false));
        assert!(!feed.poll(T0 + REFRESH_MS, true), "an hour is not more than an hour");
        assert!(feed.poll(T0 + REFRESH_MS + 1.0, true), "asked again");
        assert_eq!(feed.asked_at_ms(), Some(T0 + REFRESH_MS + 1.0));
        // a folder without the picture: none, asked again after five minutes
        let mut missing = Feed::new(CLOUDS, Some(Path::new("/nonexistent")), None);
        assert!(!missing.poll(T0, true));
        assert_eq!((missing.picture(), missing.asked_at_ms(), missing.loading()), (None, Some(T0), false));
        assert!(!missing.poll(T0 + RETRY_MS, true));
        assert_eq!(missing.asked_at_ms(), Some(T0));
        missing.poll(T0 + RETRY_MS + 1.0, true);
        assert_eq!(missing.asked_at_ms(), Some(T0 + RETRY_MS + 1.0));
    }

    #[test]
    fn a_feed_without_a_source_never_asks() {
        let mut feed = Feed::new(CLOUDS, None, None);
        assert!(!feed.poll(T0, true));
        assert_eq!((feed.picture(), feed.asked_at_ms(), feed.loading()), (None, None, false));
        assert!(matches!(Feed::new(CLOUDS, None, None).source, Source::None));
        assert!(matches!(Feed::new(CLOUDS, Some(&fixture_dir()), None).source, Source::Fixture(_)));
    }

    /// An HTTP/1.1 server on 127.0.0.1 answering every request with `status` and `body`, counting
    /// the requests.
    async fn serve(status: u16, body: Vec<u8>) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        serve_held(status, body, Arc::new(Semaphore::new(Semaphore::MAX_PERMITS))).await
    }

    /// [`serve`], each answer held until `gate` has a permit for it (the request counted when it
    /// comes): a test can look at the feed while its ask is out, however fast the server is.
    async fn serve_held(status: u16, body: Vec<u8>, gate: Arc<Semaphore>) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let body: Arc<[u8]> = body.into();
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (h, body, gate) = (h.clone(), body.clone(), gate.clone());
                tokio::spawn(async move {
                    let (mut head, mut buf) = (Vec::new(), [0u8; 1024]);
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    h.fetch_add(1, Ordering::SeqCst);
                    let Ok(_open) = gate.acquire().await else { return };
                    let out = format!("HTTP/1.1 {status} Test\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = socket.write_all(out.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (base, hits, task)
    }

    fn local_client() -> reqwest::Client {
        fr24::client_builder().no_proxy().timeout(Duration::from_secs(10)).build().unwrap()
    }

    #[tokio::test]
    async fn a_picture_is_read_and_a_failure_is_an_error() {
        let (base, hits, task) = serve(200, jpeg()).await;
        let p = Picture::new(fetch(&local_client(), &base).await.unwrap()).unwrap();
        assert_eq!((p.width, p.height, hits.load(Ordering::SeqCst)), (16, 8, 1));
        task.abort();
        let (base, _, task) = serve(503, jpeg()).await;
        assert_eq!(fetch(&local_client(), &base).await, Err("the server answered 503".to_owned()));
        task.abort();
        // a WMS exception comes with status 200
        let (base, _, task) = serve(200, b"<ServiceExceptionReport/>".to_vec()).await;
        assert!(Picture::new(fetch(&local_client(), &base).await.unwrap()).is_err());
        task.abort();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let gone = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        assert!(fetch(&local_client(), &gone).await.unwrap_err().starts_with("can't reach the server"));
    }

    /// The network's feed, from `url` with `http`.
    fn network_from(rt: Handle, wake: Wake, http: reqwest::Client, url: impl Into<String>) -> Feed {
        let source = Source::Network { rt, wake: Waker(wake), http: Some(http), url: Some(url.into()) };
        Feed { source, ..Feed::new(CLOUDS, None, None) }
    }

    /// Polls `feed` until its ask is answered (or 5 s pass).
    fn settle(feed: &mut Feed, now_ms: f64, wanted: bool) -> bool {
        let start = std::time::Instant::now();
        loop {
            let changed = feed.poll(now_ms, wanted);
            if changed || !feed.loading() || start.elapsed() > Duration::from_secs(5) {
                return changed;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Over the network: one ask out at a time, the answer taken with a wake; a failure keeps
    /// the picture and waits an hour, none before the first picture five minutes.
    #[test]
    fn the_network_is_asked_while_wanted_and_one_ask_at_a_time() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        // (the answer held until the test has seen the ask out: on a busy machine the server
        // could answer before the first poll looked)
        let gate = Arc::new(Semaphore::new(0));
        let (base, hits, task) = rt.block_on(serve_held(200, jpeg(), gate.clone()));
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let wake: Wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let mut feed = network_from(rt.handle().clone(), wake, local_client(), base.clone());
        assert!(!feed.poll(T0, false));
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(!feed.poll(T0, true));
        assert!(feed.loading());
        // while it is out no second ask, though five minutes have passed
        assert!(!feed.poll(T0 + RETRY_MS + 1.0, true));
        assert!(feed.loading());
        gate.add_permits(16);
        assert!(settle(&mut feed, T0 + RETRY_MS + 1.0, true));
        // (the wake comes right after the answer is sent)
        let start = std::time::Instant::now();
        while wakes.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!((hits.load(Ordering::SeqCst), wakes.load(Ordering::SeqCst)), (1, 1));
        assert_eq!(feed.picture().map(|p| p.width), Some(16));
        assert_eq!(feed.asked_at_ms(), Some(T0));
        task.abort();
        // the server gone: the ask fails, the picture stays, the next ask an hour after this one
        let at = T0 + REFRESH_MS + 1.0;
        feed.poll(at, true);
        assert!(!settle(&mut feed, at, true));
        assert_eq!(feed.picture().map(|p| p.width), Some(16));
        assert!(!feed.poll(at + RETRY_MS + 1.0, true) && !feed.loading(), "with a picture, not after five minutes");
        // with none: five minutes
        let mut fresh = network_from(rt.handle().clone(), Arc::new(|| {}), local_client(), base);
        fresh.poll(T0, true);
        assert!(!settle(&mut fresh, T0, true));
        assert_eq!(fresh.picture(), None);
        fresh.poll(T0 + RETRY_MS + 1.0, true);
        assert_eq!(fresh.asked_at_ms(), Some(T0 + RETRY_MS + 1.0));
    }
}
