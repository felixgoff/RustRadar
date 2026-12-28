//! A Rust port of [fr24](https://github.com/abc8747/fr24), a client for the
//! Flightradar24 gRPC-web and JSON APIs.
//!
//! ```no_run
//! # async fn run() -> fr24::Result<()> {
//! use fr24::{Fr24, grpc::{BoundingBox, LiveFeedParams, FlightRecord}};
//!
//! let fr24 = Fr24::new()?;
//! let bbox = BoundingBox { south: 42.0, north: 52.0, west: -8.0, east: 10.0 };
//! let response = fr24.live_feed(&LiveFeedParams::new(bbox)).await?;
//! for flight in &response.flights_list {
//!     println!("{:?}", FlightRecord::from(flight));
//! }
//! # Ok(()) }
//! ```
//!
//! Upstream's polars/parquet caching, CLI and TUI are not ported.

pub mod auth;
pub mod bbox;
mod error;
pub mod grpc;
pub mod headers;
pub mod json;
pub mod proto;
pub mod static_data;

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use futures_util::stream::FuturesUnordered;
use futures_util::{Stream, StreamExt};
use reqwest::header::HeaderMap;

pub use error::{Error, GrpcError, GrpcErrorKind, Result};

use auth::{Authentication, Credentials};
use grpc::{
    BoundingBox, FlightDetailsParams, FollowFlightParams, LiveFeedParams, NearestFlightsParams,
    TopFlightsParams,
};
use json::{AirportListParams, Find, FindParams, FlightListParams};
use proto::v1::{
    FlightDetailsResponse, FollowFlightResponse, LiveFeedResponse, NearestFlightsResponse,
    TopFlightsResponse,
};

/// Maximum number of times a saturated slice is halved by [`Fr24::live_feed_world`].
pub const MAX_WORLD_SPLITS: usize = 3;
/// A slice that has not answered by then has failed.
const SLICE_TIMEOUT: Duration = Duration::from_secs(8);

/// The result of [`Fr24::live_feed_world`].
#[derive(Debug, Default)]
pub struct WorldFeed {
    /// Flights, deduplicated by flight ID.
    pub flights: Vec<proto::common::Flight>,
    /// Latest server time across all responses, Unix milliseconds.
    pub server_time_ms: u64,
    /// Number of requests made.
    pub requests: usize,
    /// Slices that failed to load.
    pub errors: Vec<(BoundingBox, Error)>,
}

/// The high-level Flightradar24 client.
#[derive(Debug, Clone)]
pub struct Fr24 {
    http: reqwest::Client,
    auth: Option<Authentication>,
    device_id: String,
    grpc_headers: HeaderMap,
    json_headers: HeaderMap,
}

/// A [`reqwest::ClientBuilder`] that works on every platform the app runs on.
///
/// reqwest checks certificates with the platform's own verifier, which on
/// Android has to be initialised from Java first and panics otherwise. There
/// it is given Mozilla's root certificates instead.
pub fn client_builder() -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder();
    #[cfg(target_os = "android")]
    let builder = builder.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().filter_map(|der| reqwest::Certificate::from_der(der).ok()),
    );
    builder
}

impl Fr24 {
    /// Create an anonymous client with sensible timeouts.
    pub fn new() -> Result<Self> {
        let http = client_builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self::with_client(http))
    }

    /// Create an anonymous client from an existing [`reqwest::Client`].
    ///
    /// Note that a total request timeout on the client will also cut off
    /// long-lived streams such as [`Fr24::follow_flight`].
    pub fn with_client(http: reqwest::Client) -> Self {
        let device_id = headers::device_id().to_owned();
        Self {
            grpc_headers: headers::grpc_headers(&device_id, None),
            json_headers: headers::json_headers(&device_id),
            http,
            auth: None,
            device_id,
        }
    }

    /// Log in, reading credentials from the environment / config file if
    /// `creds` is `None`. Falls back to anonymous access if there are no
    /// credentials or the token has expired.
    pub async fn login(&mut self, creds: Option<Credentials>) -> Result<Option<&Authentication>> {
        let creds = match creds {
            Some(c) => Some(c),
            None => auth::get_credentials(auth::default_config_file().as_deref()),
        };
        let auth = match creds {
            Some(creds) => auth::login(&self.http, &creds).await?,
            None => None,
        };
        self.set_auth(auth);
        Ok(self.auth.as_ref())
    }

    pub fn set_auth(&mut self, auth: Option<Authentication>) {
        let token = auth.as_ref().and_then(|a| a.access_token());
        self.grpc_headers = headers::grpc_headers(&self.device_id, token);
        self.auth = auth;
    }

    pub fn auth(&self) -> Option<&Authentication> {
        self.auth.as_ref()
    }

    /// Maximum number of flights per live feed request.
    pub fn live_feed_limit(&self) -> i32 {
        if self.auth().and_then(|a| a.access_token()).is_some() {
            2000
        } else {
            1500
        }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    //
    // gRPC
    //

    pub async fn live_feed(&self, params: &LiveFeedParams) -> Result<LiveFeedResponse> {
        self.unary("LiveFeed", &params.to_proto()).await
    }

    /// Fetch the live feed for the entire world by splitting it into
    /// longitude slices (see [`bbox::world_at`]) and querying them
    /// concurrently. `template` provides everything but the bounding box.
    ///
    /// Slices that hit `template.limit` are split in half and re-fetched, up
    /// to [`MAX_WORLD_SPLITS`] times, since the per-request limit would
    /// otherwise silently drop flights in congested airspace.
    pub async fn live_feed_world(
        &self,
        template: &LiveFeedParams,
        concurrency: usize,
    ) -> WorldFeed {
        self.live_feed_area(template, bbox::WORLD, concurrency, |_, _| {})
            .await
    }

    /// Like [`Fr24::live_feed_world`], but only for the slices overlapping
    /// `area` (see [`bbox::area_at`]). `part` is called whenever a slice has
    /// brought flights and others are still to come, with the feed so far and
    /// how many flights it had before.
    pub async fn live_feed_area(
        &self,
        template: &LiveFeedParams,
        area: BoundingBox,
        concurrency: usize,
        part: impl FnMut(&WorldFeed, usize),
    ) -> WorldFeed {
        let slices = bbox::area_at(area, headers::now_s());
        let ask = |bounding_box| async move {
            let params = LiveFeedParams {
                bounding_box,
                ..template.clone()
            };
            self.live_feed(&params).await
        };
        let limit = template.limit as usize;
        by_slice(slices, limit, concurrency, SLICE_TIMEOUT, ask, part).await
    }

    pub async fn nearest_flights(
        &self,
        params: &NearestFlightsParams,
    ) -> Result<NearestFlightsResponse> {
        self.unary("NearestFlights", &params.to_proto()).await
    }

    /// Follow a live flight. The first message contains the full details
    /// (aircraft info, trail...), subsequent ones only contain updates.
    pub async fn follow_flight(
        &self,
        params: &FollowFlightParams,
    ) -> Result<impl Stream<Item = Result<FollowFlightResponse>> + use<>> {
        grpc::server_stream(
            &self.http,
            &self.grpc_headers,
            "FollowFlight",
            &params.to_proto(),
        )
        .await
    }

    pub async fn top_flights(&self, params: &TopFlightsParams) -> Result<TopFlightsResponse> {
        self.unary("TopFlights", &params.to_proto()).await
    }

    /// Returns an empty `DATA` frame error if the flight is not live.
    pub async fn flight_details(
        &self,
        params: &FlightDetailsParams,
    ) -> Result<FlightDetailsResponse> {
        self.unary("FlightDetails", &params.to_proto()).await
    }

    async fn unary<Resp: prost::Message + Default>(
        &self,
        method: &str,
        message: &impl prost::Message,
    ) -> Result<Resp> {
        grpc::unary(&self.http, &self.grpc_headers, method, message).await
    }

    //
    // JSON
    //

    /// Query flight list data. To determine if there are more pages, check
    /// `.result.response.page.more`.
    pub async fn flight_list(&self, params: &FlightListParams) -> Result<serde_json::Value> {
        self.get_json(
            "https://api.flightradar24.com/common/v1/flight/list.json",
            params.query_pairs(),
        )
        .await
    }

    pub async fn airport_list(&self, params: &AirportListParams) -> Result<serde_json::Value> {
        self.get_json(
            "https://api.flightradar24.com/common/v1/airport.json",
            params.query_pairs(),
        )
        .await
    }

    /// General search.
    pub async fn find(&self, params: &FindParams) -> Result<Find> {
        self.get_json(
            "https://www.flightradar24.com/v1/search/web/find",
            params.query_pairs(),
        )
        .await
    }

    //
    // static reference data
    //

    /// All airlines known to Flightradar24 (name, IATA and ICAO codes).
    pub async fn airlines(&self) -> Result<static_data::Rows<static_data::Airline>> {
        self.get_static(static_data::AIRLINES_URL, &[]).await
    }

    /// All airports known to Flightradar24, with positions and timezones.
    pub async fn airports(&self) -> Result<static_data::Rows<static_data::Airport>> {
        self.get_static(static_data::AIRPORTS_URL, &[("version", "0")])
            .await
    }

    async fn get_static<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let mut headers = headers::default_headers();
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("*/*"),
        );
        let response = self
            .http
            .get(url)
            .headers(headers)
            .query(query)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Error::HttpStatus(response.status()));
        }
        let bytes = response.bytes().await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        mut query: Vec<(&'static str, String)>,
    ) -> Result<T> {
        // with_auth
        match self.auth().and_then(|a| a.subscription_key()) {
            Some(key) => query.push(("token", key.to_owned())),
            None => query.push(("device", self.device_id.clone())),
        }
        let response = self
            .http
            .get(url)
            .headers(self.json_headers.clone())
            .query(&query)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Error::HttpStatus(response.status()));
        }
        let bytes = response.bytes().await?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

/// [`Fr24::live_feed_area`] for `slices`, each asked for with `ask`.
async fn by_slice<F: Future<Output = Result<LiveFeedResponse>>>(
    slices: Vec<BoundingBox>,
    limit: usize,
    concurrency: usize,
    timeout: Duration,
    ask: impl Fn(BoundingBox) -> F,
    mut part: impl FnMut(&WorldFeed, usize),
) -> WorldFeed {
    let mut world = WorldFeed::default();
    let mut seen = HashSet::new();
    // each with how often it was halved
    let mut pending: VecDeque<_> = slices.into_iter().map(|bbox| (bbox, 0)).collect();
    let mut out = FuturesUnordered::new();
    loop {
        while out.len() < concurrency.max(1)
            && let Some((bbox, splits)) = pending.pop_front()
        {
            let answer = tokio::time::timeout(timeout, ask(bbox));
            out.push(async move { (bbox, splits, answer.await) });
            world.requests += 1;
        }
        let Some((bbox, splits, answer)) = out.next().await else {
            return world;
        };
        match answer {
            Ok(Ok(r)) if r.flights_list.len() >= limit && splits < MAX_WORLD_SPLITS => {
                let mid = (bbox.west + bbox.east) / 2.0;
                pending.push_back((BoundingBox { east: mid, ..bbox }, splits + 1));
                pending.push_back((BoundingBox { west: mid, ..bbox }, splits + 1));
            }
            Ok(Ok(r)) => {
                let before = world.flights.len();
                world.server_time_ms = world.server_time_ms.max(r.server_time_ms);
                world.flights.extend(
                    r.flights_list
                        .into_iter()
                        .filter(|f| seen.insert(f.flightid)),
                );
                let more = !(pending.is_empty() && out.is_empty());
                if more && world.flights.len() > before {
                    part(&world, before);
                }
            }
            Ok(Err(e)) => world.errors.push((bbox, e)),
            Err(_) => {
                let e = GrpcError {
                    // deadline exceeded
                    status: Some(4),
                    message: Some(format!("no answer in {} s", timeout.as_secs())),
                    ..GrpcError::new(GrpcErrorKind::Status)
                };
                world.errors.push((bbox, e.into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_slow_slice_holds_back_no_other_and_is_given_up() {
        let slice = |west: f32, east| BoundingBox { west, east, ..bbox::WORLD };
        let slices = vec![slice(0.0, 10.0), slice(10.0, 20.0), slice(20.0, 30.0)];
        // the first never answers; the second is full, so its halves are asked for
        let ask = |b: BoundingBox| async move {
            let count = match (b.west as i32, b.east as i32) {
                (0, _) => std::future::pending().await,
                (10, 20) => 2,
                _ => 1,
            };
            let flight = |i| proto::common::Flight { flightid: b.west as i32 + i, ..Default::default() };
            Ok(LiveFeedResponse { flights_list: (0..count).map(flight).collect(), ..Default::default() })
        };
        let mut came = Vec::new();
        let world = by_slice(slices, 2, 2, Duration::from_millis(200), ask, |feed, before| {
            came.push(feed.flights[before..].iter().map(|f| f.flightid).collect::<Vec<_>>());
        })
        .await;
        // (only told of while the first is still out)
        assert_eq!(came, [[20], [10], [15]]);
        assert_eq!((world.flights.len(), world.requests), (3, 5));
        let [(missing, e)] = &world.errors[..] else { panic!("{:?}", world.errors) };
        assert_eq!(*missing, slice(0.0, 10.0));
        assert!(e.to_string().contains("no answer"), "{e}");
    }
}
