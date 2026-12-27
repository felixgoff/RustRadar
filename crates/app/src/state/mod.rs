//! The app's state machine (plan 2.2 steps 1–3, doc 06 §3): one [`AppState`] on the main thread,
//! with one file per feed or concern.
//!
//! Each frame the window (and the headless path) calls, in this order:
//! 1. [`AppState::poll`]: drains the backend's events, then lets every part take its answers and
//!    start the requests whose time has come, through a [`Cx`].
//! 2. [`AppState::advance_camera`]: the running transition, then the camera's own per-frame work
//!    (follow lock, ground height) in [`camera`].
//! 3. The scene builders read the state ([`crate::scene_builder`]); the UI reads it and returns
//!    [`Action`]s, applied with [`AppState::apply`].
//!
//! The parts and who fills them (each file starts as a stub that holds nothing and does nothing):
//!
//! | Part | Concern | Item |
//! |---|---|---|
//! | [`settings`] | `settings.json`: load, debounced save | U5 |
//! | [`shortcuts`] | keyboard shortcuts → actions | U6 |
//! | [`camera`] | camera lock on an aircraft, ground height under the camera | A10, Z4 |
//! | [`pick`] | hover and click on the map | A9 |
//! | [`aircraft`] | the aircraft feed, top flights, reference data | A1 |
//! | [`flight`] | the selected flight: follow stream, OpenSky, adsb.lol | A8 |
//! | [`liveries`] | airline livery colours | A2 |
//! | [`taxiways`] | taxiway networks for the motion model | A11 |
//! | [`airport_osm`] | airports' OSM buildings and floodlight masts for the realistic map | — |
//! | [`airport`] | the airport board | U13 |
//! | [`trains`] | trains in view, the selected train, its route | T1 |
//! | [`blocks`] | signal blocks | T5 |
//! | [`ships`] | ships in view, the selected ship | H1 |
//! | [`weather`] | live weather for the realistic sky | R11 |
//! | [`radar`] | weather radar frames | W5 |
//! | [`theme`] | the interface's theme and what of it is open | — |
//! | [`search`] | the search box's remote search and geocoding | U8 |

pub mod aircraft;
pub mod airport;
pub mod airport_osm;
pub mod basemap;
pub mod blocks;
pub mod camera;
pub mod dev;
pub mod flight;
pub mod liveries;
pub mod pick;
pub mod radar;
pub mod search;
pub mod settings;
pub mod ships;
pub mod shortcuts;
pub mod taxiways;
pub mod theme;
pub mod trains;
pub mod weather;

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{SystemTime, UNIX_EPOCH};

use rustradar_backend::clouds::{self, Feed};
use rustradar_backend::launches::Launches;
use rustradar_backend::{Backend, BackendEvent, aurora, greenness, lightning, snow};
use rustradar_core::filters::Filters;
use rustradar_core::train_list::TrainFilters;
use rustradar_core::ship_list::ShipFilters;
use rustradar_core::geo::Basemap;
use rustradar_core::motion::aircraft::Motion;
use rustradar_core::settings::{Mode, Persisted};
use rustradar_scene::camera::{self as cam, ViewState};
use rustradar_scene::controller::Controller;

use crate::requests::Requests;

/// What the command line asked of the state (plan section 8).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Startup {
    /// The basemap to show, over the saved setting (`--basemap`). The settings store ([`settings`])
    /// keeps it when it loads the file.
    pub basemap: Option<Basemap>,
    /// Canned feeds from this folder instead of the network (`--fixture`): the feeds read it.
    pub fixture: Option<PathBuf>,
    /// The demo trains (`--demo`, today's `#demo`; doc 06 §3.9).
    pub demo: bool,
}

/// The two clocks of a frame (doc 03 §20.12), Unix milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clocks {
    /// The local clock: ships, trains, camera transitions, the realistic sky.
    pub local_ms: f64,
    /// The feed clock, synced to the aircraft feed's server ([`Motion::now`]): aircraft, their
    /// shadows, the night layer.
    pub feed_ms: f64,
}

/// The local clock: the system clock, or (`--now`) one that starts at a given time and runs on,
/// or one that stands still (shots).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clock {
    /// Added to the system clock.
    offset_ms: f64,
    /// A clock that stands still at this time.
    fixed_ms: Option<f64>,
}

/// The system clock, Unix milliseconds.
pub fn system_now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

impl Clock {
    /// The system clock.
    pub fn system() -> Self {
        Clock { offset_ms: 0.0, fixed_ms: None }
    }

    /// A clock that reads `unix_ms` now and runs on from there.
    pub fn starting_at(unix_ms: f64) -> Self {
        Clock { offset_ms: unix_ms - system_now_ms(), fixed_ms: None }
    }

    /// A clock that always reads `unix_ms`.
    pub fn fixed(unix_ms: f64) -> Self {
        Clock { offset_ms: 0.0, fixed_ms: Some(unix_ms) }
    }

    /// Unix milliseconds now.
    pub fn now_ms(&self) -> f64 {
        self.fixed_ms.unwrap_or_else(|| system_now_ms() + self.offset_ms)
    }
}

/// What a part of the state may ask for at the end of its step.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Wants {
    /// Rebuild the scene this frame (new data, a selection or a hover changed: plan 1.4.9).
    pub scene: bool,
    /// Come back no later than this (local Unix ms): the next feed request, a debounce, a retry.
    pub wake_at: Option<f64>,
}

impl Wants {
    /// Asks for a frame by `at_ms` at the latest; the earliest asked for wins.
    pub fn wake_at(&mut self, at_ms: f64) {
        self.wake_at = Some(self.wake_at.map_or(at_ms, |t| t.min(at_ms)));
    }

    /// Both asks.
    pub fn merge(&mut self, other: Wants) {
        self.scene |= other.scene;
        if let Some(at) = other.wake_at {
            self.wake_at(at);
        }
    }
}

/// What a part gets each frame: the clocks, the camera, the shared state, the backend and the way to
/// start requests, this frame's backend events, and where to put its [`Wants`].
pub struct Cx<'a> {
    pub clocks: Clocks,
    /// The camera: parts may move it (a fly-to when details arrive, the follow lock).
    pub controller: &'a mut Controller,
    /// The aircraft motion model (fed by the aircraft feed, asked by the scene builder).
    pub motion: &'a mut Motion,
    /// Settings and filters.
    pub persisted: &'a mut Persisted,
    /// `None` when the backend could not start (no folders): the map runs without feeds.
    pub backend: Option<&'a Backend>,
    /// `None` without a runtime (unit tests).
    pub requests: Option<&'a Requests>,
    pub startup: &'a Startup,
    /// The backend's events since the last frame, in order.
    pub events: &'a [BackendEvent],
    pub wants: &'a mut Wants,
}

/// What the UI and the keys ask the state to do (plan 2.2: actions, not callbacks). The UI
/// returns them from its pass; [`AppState::apply`] carries them out after it. Stage 7 adds the
/// rest (select, filter, open a panel, ...).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// Close the top thing (Escape, Android back; doc 06 §3.11).
    CloseTop,
    /// `zoomBy(delta)`: keys `+ = -`, the map controls.
    ZoomBy(f64),
    /// North up, looking straight down: key `n`, the compass.
    ResetOrientation,
    /// Tilt to `pitch` degrees: key `t`, the tilt button.
    SetPitch(f64),
    /// `flyTo(lon, lat, zoom?)`.
    FlyTo { longitude: f64, latitude: f64, zoom: Option<f64> },
    /// The focus (the mode bar, keys `p i s`; the trains only while offered): [`AppState::set_mode`].
    SetMode(Mode),
    /// Another kind also on the map or not (the mode bar's eye, `Shift+P I S`):
    /// [`AppState::toggle_shown`].
    ToggleShown(Mode),
    /// The camera follows the selected flight, train or ship, or lets go (key `c`, the panels'
    /// Follow): [`AppState::toggle_following`].
    ToggleFollow,
    /// The train panel's Reload: the selected train's newest report, stops and route again.
    ReloadTrain,
    /// Shows a basemap (keys `1 2 3`, the layers menu): [`AppState::set_basemap`].
    SetBasemap(Basemap),
    /// A setting on or off (keys `l b k d w r e`, the menus): [`AppState::toggle_setting`].
    Toggle(shortcuts::Toggle),
    /// Opens or closes the filter panel, the shortcuts help, the keys dialog or the dev panel
    /// ([`AppState::set_open`]).
    Open(shortcuts::Open, bool),
    /// The same, the other way from how it is (key `f`, the Filters button, key `?`).
    ToggleOpen(shortcuts::Open),
    /// The map controls' menu open, or none ([`AppState::set_menu`]).
    SetMenu(Option<shortcuts::Menu>),
    /// "Retry now" under the aircraft feed's error (`refresh()`).
    RetryFeed,
    /// The search box's typing, picks and clearing ([`AppState::search_ask`]).
    Search(search::Ask),
    /// A list's pick: `select(id, {fly: true})` (the most tracked list, U9).
    PickFlight(u32),
    /// The most tracked list's "Try again" (`refreshTop`).
    RetryTop,
    /// The aircraft filter panel's change: the filters it handed over in
    /// [`AppState::filters_handed`] replace `persisted.filters` (U9).
    SetFilters,
    /// The flight panel's close button and back row: `select(null)` (U10).
    CloseFlight,
    /// The flight panel's origin (`false`) or destination (`true`) code: `openAirport(code)` with
    /// the code it shows, `origin?.iata || flight.origin` (U10).
    OpenAirportOf { destination: bool },
    /// The airport board's tabs, Show more, Try again, rows and close ([`AppState::board_ask`],
    /// U13).
    Board(airport::Ask),
    /// The trains list's sort and Show all, the train filter panel's chips, Delayed only and Reset:
    /// the filters handed over in [`AppState::train_filters_handed`] replace
    /// `persisted.train_filters` (U14).
    SetTrainFilters,
    /// A row of the trains list: `pickTrain(train)` with the train at this index of
    /// [`trains::Trains::trains`] (U14).
    PickTrain(usize),
    /// The pointer or the keyboard on a row of the trains list, or off the rows (`hoveredTrainId`):
    /// the train at this index of [`trains::Trains::trains`] is drawn highlighted (U14).
    HoverTrain(Option<usize>),
    /// The train panel's close button: `selectTrain(null)` (U14).
    CloseTrain,
    /// The ships list's sort and Show all, the ship filter panel's chips, movement, Hide old
    /// positions and Reset: the filters handed over in [`AppState::ship_filters_handed`] replace
    /// `persisted.ship_filters` (U15).
    SetShipFilters,
    /// A row of the ships list: `pickShip(ship)` with the loaded ship of this id (U15).
    PickShip(u64),
    /// The pointer or the keyboard on a row of the ships list (its id), or off the rows
    /// (`hoveredShipMmsi`): that ship is drawn highlighted (U15).
    HoverShip(Option<u64>),
    /// The ship panel's close button: `selectShip(null)` (U15).
    CloseShip,
    /// The ship panel's Try again: `loadShipCard(selectedShip.id)` (U15).
    RetryShipCard,
    /// A choice of the map controls' menus that no key makes (U16): [`AppState::set_setting`].
    Set(Setting),
    /// The keys dialog signed in to Flightradar24 or out (U17): the session it answered, then
    /// `refreshSoon()` and the selected flight's stream asked for again (`handleSignIn`,
    /// `handleSignOut`).
    Session(rustradar_core::model::SessionInfo),
    /// The phone's bottom sheet dragged, tapped or keyed to a detent (U19): [`AppState::sheet`].
    Sheet(crate::ui::sheet::Detent),
    /// A part of the theme opened or closed ([`theme::Themes::show`]).
    Show(theme::Shown, bool),
    /// The settings' buttons for the user's own themes ([`AppState::theme_file`]).
    ThemeFile(theme::File),
    /// The developers' panel's controls ([`AppState::dev_ask`]).
    Dev(dev::Ask),
}

/// A setting the layers and settings menus choose and no key toggles (U16).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Setting {
    /// The realistic map's weather.
    Sky(rustradar_core::weather::Sky),
    TiltShift(bool),
    /// What the rail map shows.
    RailShows(rustradar_core::settings::RailShows),
    /// The place names' size, a multiple of the default.
    LabelSize(f64),
    /// The altitude exaggeration, 1 to 40.
    Exaggeration(f64),
    /// Aircraft-reported data from adsb.lol.
    Adsb(bool),
    /// The theme at this place of [`theme::Themes::all`].
    Theme(usize),
    /// The developers' panel, which opens and closes with it.
    DevMode(bool),
}

/// The app's state: the camera, the clocks' sync, settings, and one part per feed.
pub struct AppState {
    pub startup: Startup,
    pub backend: Option<Backend>,
    pub requests: Option<Requests>,
    events: Option<Receiver<BackendEvent>>,
    pub persisted: Persisted,
    /// The camera (deck's controller and the app's moves).
    pub controller: Controller,
    pub motion: Motion,
    /// A newer version is ready (`BackendEvent::UpdateReady`), for the update toast.
    pub update_ready: Option<String>,
    pub settings: settings::Store,
    pub shortcuts: shortcuts::Shortcuts,
    pub camera: camera::Camera,
    pub pick: pick::Pick,
    pub aircraft: aircraft::Aircraft,
    pub flight: flight::Flight,
    pub liveries: liveries::Liveries,
    pub taxiways: taxiways::Taxiways,
    pub airport_osm: airport_osm::AirportOsm,
    pub airport: airport::Airport,
    pub trains: trains::Trains,
    pub blocks: blocks::Blocks,
    pub ships: ships::Ships,
    pub weather: weather::Weather,
    pub radar: radar::Radar,
    /// The realistic globe's cloud picture (R10; `clouds.ts`'s `cloudPicture`): the `--fixture`
    /// folder's, else EUMETSAT's through the runtime, asked for while the clouds show.
    pub clouds: Feed,
    /// Where snow lies and the sea is frozen today, had the same way.
    pub snow: Feed<snow::Map>,
    /// How green the land is these weeks.
    pub greenness: Feed<greenness::Map>,
    /// The last minutes' lightning.
    pub lightning: Feed<lightning::Places>,
    /// The northern and southern lights.
    pub aurora: Feed<aurora::Oval>,
    /// The coming rocket launches.
    pub launches: Launches,
    pub search: search::Search,
    /// The aircraft filter panel's new filters, for the [`Action::SetFilters`] it pushes with
    /// them (the action is `Copy`).
    pub filters_handed: Cell<Option<Filters>>,
    /// The train filters the trains list or the train filter panel handed over, for the
    /// [`Action::SetTrainFilters`] pushed with them (U14).
    pub train_filters_handed: Cell<Option<TrainFilters>>,
    /// The id of the train hovered in the trains list (`hoveredTrainId`; U14): the trains' scene
    /// builder draws it highlighted while trains are the focus.
    pub hovered_train: Option<String>,
    /// The ship filters the ships list or the ship filter panel handed over, for the
    /// [`Action::SetShipFilters`] pushed with them (U15).
    pub ship_filters_handed: Cell<Option<ShipFilters>>,
    /// The id of the ship hovered in the ships list (`hoveredShipMmsi`; U15): the ships' scene
    /// builder draws it highlighted while ships are the focus.
    pub hovered_ship: Option<u64>,
    /// The phone's bottom sheet: how far up it is (`sheetDetent`, U19).
    pub sheet: crate::ui::sheet::Sheet,
    pub themes: theme::Themes,
    pub dev: dev::Dev,
    /// The viewer's clocks: a time without a zone reads in the viewer's own (the browser's in
    /// today's app). UTC from [`AppState::new`], as tests and shots keep it; the window sets the
    /// system's ([`crate::platform::time_zone`]; item F1).
    pub viewer_clocks: rustradar_core::time::Clocks,
}

impl AppState {
    /// The state at start: the camera at `view` on a canvas of `size` CSS pixels, default settings
    /// with the command line's basemap, nothing loaded. `backend` and `events` are what
    /// `Backend::start` gave (none in tests or when it could not start).
    pub fn new(
        startup: Startup,
        backend: Option<Backend>,
        requests: Option<Requests>,
        events: Option<Receiver<BackendEvent>>,
        view: ViewState,
        size: [f64; 2],
    ) -> Self {
        // the saved settings from the backend's config folder, `--basemap` over them (U5)
        let (settings, persisted) = settings::Store::open(backend.as_ref().map(Backend::dirs), &startup);
        if persisted.settings.dev_mode {
            rustradar_backend::devlog::set_dev_mode(true);
        }
        let themes = theme::Themes::open(backend.as_ref().map(|b| b.dirs().config_file("")));
        let (fixture, network) = (startup.fixture.clone(), requests.as_ref().map(|r| (r.rt().clone(), r.wake())));
        let clouds = Feed::new(clouds::CLOUDS, fixture.as_deref(), network.clone());
        let snow = Feed::new(snow::FEED, fixture.as_deref(), network.clone());
        let greenness = Feed::new(greenness::FEED, fixture.as_deref(), network.clone());
        let lightning = Feed::new(lightning::FEED, fixture.as_deref(), network.clone());
        let aurora = Feed::new(aurora::FEED, fixture.as_deref(), network.clone());
        let launches = Launches::new(fixture.as_deref(), network, backend.as_ref().map(|b| b.dirs().cache.clone()));
        let mut controller = Controller::new(view, size);
        // `createDeck` starts free (`controllerFor(false)`) with the basemap's limits
        controller.set_limits(cam::limits(persisted.settings.basemap, None), cam::max_zoom_now(None));
        AppState {
            startup,
            backend,
            requests,
            events,
            persisted,
            controller,
            motion: Motion::new(),
            update_ready: None,
            settings,
            shortcuts: Default::default(),
            camera: Default::default(),
            pick: Default::default(),
            aircraft: Default::default(),
            flight: Default::default(),
            liveries: Default::default(),
            taxiways: Default::default(),
            airport_osm: Default::default(),
            airport: Default::default(),
            trains: Default::default(),
            blocks: Default::default(),
            ships: Default::default(),
            weather: Default::default(),
            radar: Default::default(),
            clouds,
            snow,
            greenness,
            lightning,
            aurora,
            launches,
            search: Default::default(),
            filters_handed: Cell::new(None),
            train_filters_handed: Cell::new(None),
            hovered_train: None,
            ship_filters_handed: Cell::new(None),
            hovered_ship: None,
            sheet: Default::default(),
            themes,
            dev: Default::default(),
            viewer_clocks: Default::default(),
        }
    }

    /// The basemap drawn now.
    pub fn basemap(&self) -> Basemap {
        self.persisted.settings.basemap
    }

    /// The frame's clocks for the local time `local_ms`.
    pub fn clocks(&self, local_ms: f64) -> Clocks {
        Clocks { local_ms, feed_ms: self.motion.now(local_ms) }
    }

    /// Whether the camera follows a vehicle with no transition of the app's running: then the scene
    /// is rebuilt every frame close in (doc 01 §2.6, `locked && Date.now() > transitionUntil`).
    pub fn locked_steady(&self, local_ms: f64) -> bool {
        self.controller.locked() && local_ms > self.controller.transition_until()
    }

    /// Step 2 of the frame loop: the backend's events, then every part's answers and requests.
    pub fn poll(&mut self, local_ms: f64) -> Wants {
        let events: Vec<BackendEvent> = self.events.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        let mut wants = Wants::default();
        for event in &events {
            if let BackendEvent::UpdateReady { version } = event {
                self.update_ready = Some(version.clone());
                wants.scene = true;
            }
        }
        let clocks = self.clocks(local_ms);
        let mut cx = Cx {
            clocks,
            controller: &mut self.controller,
            motion: &mut self.motion,
            persisted: &mut self.persisted,
            backend: self.backend.as_ref(),
            requests: self.requests.as_ref(),
            startup: &self.startup,
            events: &events,
            wants: &mut wants,
        };
        self.settings.poll(&mut cx);
        self.aircraft.poll(&mut cx);
        self.flight.poll(&mut cx);
        self.liveries.poll(&mut cx);
        self.taxiways.poll(&mut cx);
        self.airport_osm.poll(&mut cx);
        self.airport.poll(&mut cx);
        self.trains.set_flight_open(self.flight.selected_id().is_some());
        self.trains.poll(&mut cx);
        self.blocks.poll(&mut cx);
        let other_panel = self.flight.selected_id().is_some() || self.trains.selected_id().is_some() || self.airport.code().is_some();
        self.ships.set_other_panel_open(other_panel);
        self.ships.poll(&mut cx);
        self.weather.poll(&mut cx);
        self.radar.poll(&mut cx);
        self.search.poll(&mut cx);
        self.pick.poll(&mut cx);
        self.shortcuts.poll(&mut cx);
        // the cloud picture while the clouds show (R10: realistic, below zoom 6.5; `cloudPicture` in
        // `buildLayers`), a new one rebuilding the scene (`onLoad`)
        let clouds_shown = self.basemap() == Basemap::Realistic && rustradar_scene::clouds::cloud_opacity(self.controller.view().zoom) > 0.0;
        wants.scene |= self.clouds.poll(local_ms, clouds_shown);
        // today's snow and ice, the last minutes' lightning and the rocket launches, on the realistic map while its sky is today's
        let today = weather::weather_live(self.basemap(), self.persisted.settings.sky);
        wants.scene |= self.snow.poll(local_ms, today);
        wants.scene |= self.greenness.poll(local_ms, today);
        wants.scene |= self.lightning.poll(local_ms, today);
        wants.scene |= self.launches.poll(local_ms, today);
        // the northern lights, where some may be in sight
        let from_afar = self.controller.view().zoom < 10.0;
        let far_north = self.controller.view().latitude.abs() > 45.0;
        wants.scene |= self.aurora.poll(local_ms, today && (from_afar || far_north));
        // the phone's sheet lowers as a detail opens and rises again as the details close (U19)
        let board_alone = self.airport.code().is_some() && self.flight.selected().is_none();
        self.sheet.follow(crate::ui::shell::detail_open(self), board_alone);
        self.themes.follow(self.picked());
        self.poll_theme_file();
        wants
    }

    /// While nothing is drawn (a hidden window, where [`Self::poll`] rests): takes what the followed
    /// flight's and train's streams sent, which would pile up without end.
    pub fn take_streams(&mut self, local_ms: f64) {
        self.flight.take_events(&mut self.controller, local_ms);
        self.trains.take_stream();
    }

    /// Following a train or ship (the page's `followingVehicle`: the trains' or the ships' follow
    /// flag), before [`Self::advance_camera`]: [`camera::Camera::follow_vehicle`] with `at`, where
    /// the followed vehicle is drawn now
    /// ([`crate::scene_builder::SceneBuilder::vehicle_at`]).
    pub fn follow_vehicle(&mut self, at: Option<[f64; 2]>, local_ms: f64) {
        let wanted = self.trains.following() || self.ships.following();
        self.camera.follow_vehicle(wanted, at, &mut self.controller, local_ms);
    }

    /// Step 3: advances the running transition, then the camera's own work. Returns whether the
    /// camera moved, and what [`camera`] wants.
    pub fn advance_camera(&mut self, local_ms: f64) -> (bool, Wants) {
        let before = self.controller.view();
        self.controller.update(local_ms);
        let mut wants = Wants::default();
        let clocks = self.clocks(local_ms);
        let mut cx = Cx {
            clocks,
            controller: &mut self.controller,
            motion: &mut self.motion,
            persisted: &mut self.persisted,
            backend: self.backend.as_ref(),
            requests: self.requests.as_ref(),
            startup: &self.startup,
            events: &[],
            wants: &mut wants,
        };
        self.camera.poll(&mut cx);
        (self.controller.view() != before, wants)
    }

    /// Carries out an action of the UI or the keys at `local_ms`. Returns whether it did
    /// something (for [`Action::CloseTop`]: whether something was closed; on Android the app
    /// leaves only when nothing was).
    pub fn apply(&mut self, action: Action, local_ms: f64) -> bool {
        match action {
            Action::CloseTop => self.close_top(local_ms),
            Action::ZoomBy(delta) => {
                self.controller.zoom_by(delta, local_ms);
                true
            }
            Action::ResetOrientation => {
                self.controller.reset_orientation(local_ms);
                true
            }
            Action::SetPitch(pitch) => {
                self.controller.set_pitch(pitch, local_ms);
                true
            }
            Action::FlyTo { longitude, latitude, zoom } => {
                self.controller.fly_to(longitude, latitude, zoom, local_ms);
                true
            }
            Action::SetMode(mode) => self.set_mode(mode),
            Action::ToggleShown(kind) => self.toggle_shown(kind),
            Action::ToggleFollow => self.toggle_following(local_ms),
            Action::ReloadTrain => self.trains.reload_selected(local_ms),
            Action::SetBasemap(basemap) => self.set_basemap(basemap, local_ms),
            Action::Toggle(what) => self.toggle_setting(what),
            Action::Open(what, open) => self.set_open(what, open),
            Action::ToggleOpen(what) => self.set_open(what, !self.shortcuts.is_open(what)),
            Action::SetMenu(menu) => self.set_menu(menu),
            Action::RetryFeed => {
                self.aircraft.retry();
                true
            }
            Action::Search(ask) => self.search_ask(ask, local_ms),
            Action::PickFlight(id) => {
                self.select_flight(Some(id), flight::SelectOptions { fly: true, ..Default::default() }, local_ms);
                true
            }
            Action::RetryTop => {
                self.aircraft.retry_top();
                true
            }
            Action::SetFilters => match self.filters_handed.take() {
                Some(filters) if filters != self.persisted.filters => {
                    self.persisted.filters = filters;
                    true
                }
                _ => false,
            },
            Action::CloseFlight => {
                let open = self.flight.selected_id().is_some();
                self.select_flight(None, flight::SelectOptions::default(), local_ms);
                open
            }
            Action::OpenAirportOf { destination } => {
                let Some(row) = self.flight.selected() else { return false };
                let airport = self.flight.route().and_then(|r| if destination { r.destination.as_ref() } else { r.origin.as_ref() });
                let fallback = if destination { &row.destination } else { &row.origin };
                let code = airport.map(|a| a.iata.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| fallback.clone());
                if code.is_empty() {
                    return false;
                }
                // `openAirport(code)`: the board, and the flight, the ship and the train let go
                self.airport.open(&code, local_ms);
                self.select_flight(None, flight::SelectOptions::default(), local_ms);
                self.select_ship(None, local_ms);
                self.select_train(None, local_ms);
                true
            }
            Action::Board(ask) => self.board_ask(ask, local_ms),
            Action::SetTrainFilters => match self.train_filters_handed.take() {
                Some(filters) if filters != self.persisted.train_filters => {
                    self.persisted.train_filters = filters;
                    true
                }
                _ => false,
            },
            Action::PickTrain(index) => match self.trains.trains().get(index).cloned() {
                Some(train) => {
                    self.pick_train(train, local_ms);
                    true
                }
                None => false,
            },
            Action::HoverTrain(index) => {
                let id = index.and_then(|i| self.trains.trains().get(i)).map(|t| t.id.clone());
                let changed = id != self.hovered_train;
                self.hovered_train = id;
                changed
            }
            Action::CloseTrain => {
                let open = self.trains.selected_id().is_some();
                self.select_train(None, local_ms);
                open
            }
            Action::SetShipFilters => match self.ship_filters_handed.take() {
                Some(filters) if filters != self.persisted.ship_filters => {
                    self.persisted.ship_filters = filters;
                    true
                }
                _ => false,
            },
            Action::PickShip(id) => match self.ships.ships().iter().find(|s| s.id == id).cloned() {
                Some(ship) => {
                    self.pick_ship(ship, local_ms);
                    true
                }
                None => false,
            },
            Action::HoverShip(id) => {
                let changed = id != self.hovered_ship;
                self.hovered_ship = id;
                changed
            }
            Action::CloseShip => {
                let open = self.ships.selected().is_some();
                self.select_ship(None, local_ms);
                open
            }
            Action::RetryShipCard => {
                let open = self.ships.selected().is_some();
                self.ships.retry_card();
                open
            }
            Action::Set(Setting::DevMode(on)) => self.set_dev_mode(on, local_ms),
            Action::Set(setting) => self.set_setting(setting),
            Action::Session(session) => {
                self.aircraft.set_session(session);
                self.aircraft.refresh_soon();
                self.restart_follow(local_ms);
                true
            }
            Action::Sheet(detent) => self.sheet.set(detent),
            Action::Show(what, on) => self.themes.show(what, on),
            Action::ThemeFile(what) => self.theme_file(what),
            Action::Dev(ask) => self.dev_ask(ask, local_ms),
        }
    }

    /// Sets `setting` (saved and drawn from the next poll on); returns whether it changed.
    pub fn set_setting(&mut self, setting: Setting) -> bool {
        let s = &mut self.persisted.settings;
        match setting {
            Setting::Sky(v) => std::mem::replace(&mut s.sky, v) != v,
            Setting::TiltShift(v) => std::mem::replace(&mut s.tilt_shift, v) != v,
            Setting::RailShows(v) => std::mem::replace(&mut s.rail_shows, v) != v,
            Setting::LabelSize(v) => std::mem::replace(&mut s.label_size, v) != v,
            Setting::Exaggeration(v) => std::mem::replace(&mut s.exaggeration, v) != v,
            Setting::Adsb(v) => std::mem::replace(&mut s.adsb, v) != v,
            Setting::DevMode(v) => std::mem::replace(&mut s.dev_mode, v) != v,
            Setting::Theme(n) => {
                let Some(theme) = self.themes.all().nth(n) else { return false };
                let changed = theme.id != s.theme;
                s.theme = theme.id.clone().into();
                changed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use rustradar_scene::camera::{LIMITS, REALISTIC_LIMITS};
    use rustradar_scene::controller::ZOOM_BY_MS;

    use super::*;

    fn state(startup: Startup) -> AppState {
        AppState::new(startup, None, None, None, ViewState::INITIAL, [1440.0, 900.0])
    }

    #[test]
    fn the_command_line_basemap_wins_and_sets_its_limits() {
        let dark = state(Startup::default());
        assert_eq!(dark.basemap(), Basemap::Dark);
        assert_eq!(dark.controller.limits(), LIMITS);
        assert_eq!(dark.controller.view(), ViewState::INITIAL);
        let realistic = state(Startup { basemap: Some(Basemap::Realistic), ..Default::default() });
        assert_eq!(realistic.basemap(), Basemap::Realistic);
        assert_eq!(realistic.controller.limits(), REALISTIC_LIMITS);
        assert_eq!(realistic.controller.max_zoom_now(), 20.0);
    }

    #[test]
    fn clocks_fixed_running_and_synced() {
        assert_eq!(Clock::fixed(1.7e12).now_ms(), 1.7e12);
        let running = Clock::starting_at(1.0e12);
        let a = running.now_ms();
        assert!((a - 1.0e12).abs() < 1000.0, "{a}");
        assert!(running.now_ms() >= a);
        let system = Clock::system().now_ms();
        assert!((system - system_now_ms()).abs() < 1000.0);
        // before the first snapshot the feed clock is the local one
        let mut s = state(Startup::default());
        assert_eq!(s.clocks(1.7e12), Clocks { local_ms: 1.7e12, feed_ms: 1.7e12 });
        s.motion.sync_clock(1.7e12 + 2500.0, 1.7e12);
        assert_eq!(s.clocks(1.7e12).feed_ms, 1.7e12 + 2500.0);
    }

    #[test]
    fn poll_drains_the_backend_events_and_keeps_the_update() {
        let (tx, rx) = mpsc::channel();
        let mut s = AppState::new(Startup::default(), None, None, Some(rx), ViewState::INITIAL, [800.0, 600.0]);
        assert_eq!(s.poll(0.0), Wants::default());
        tx.send(BackendEvent::TrainsChanged).unwrap();
        tx.send(BackendEvent::UpdateReady { version: "2.0.0".into() }).unwrap();
        let wants = s.poll(1.0);
        assert!(wants.scene);
        assert_eq!(s.update_ready.as_deref(), Some("2.0.0"));
        // drained: nothing the second time
        assert_eq!(s.poll(2.0), Wants::default());
    }

    #[test]
    fn camera_actions_run_the_controllers_moves() {
        let mut s = state(Startup::default());
        let t0 = 1.0e12;
        assert!(s.apply(Action::ZoomBy(1.0), t0));
        let (moved, _) = s.advance_camera(t0 + ZOOM_BY_MS / 2.0);
        assert!(moved);
        assert!(s.controller.in_transition());
        let (moved, _) = s.advance_camera(t0 + ZOOM_BY_MS);
        assert!(moved);
        assert!(!s.controller.in_transition());
        assert!((s.controller.view().zoom - 2.9).abs() < 1e-9, "{:?}", s.controller.view());
        let (moved, _) = s.advance_camera(t0 + ZOOM_BY_MS + 16.0);
        assert!(!moved, "nothing runs once the transition has ended");
        assert!(!s.apply(Action::CloseTop, t0), "nothing is open to close");
        assert!(s.apply(Action::SetPitch(55.0), t0 + 1000.0));
        s.advance_camera(t0 + 2000.0);
        assert_eq!(s.controller.view().pitch, 55.0);
        assert!(s.apply(Action::ResetOrientation, t0 + 3000.0));
        s.advance_camera(t0 + 4000.0);
        assert_eq!(s.controller.view().pitch, 0.0);
        assert!(s.apply(Action::FlyTo { longitude: 18.07, latitude: 59.33, zoom: Some(9.0) }, t0 + 5000.0));
        s.advance_camera(t0 + 7000.0);
        let v = s.controller.view();
        assert!((v.longitude - 18.07).abs() < 1e-9 && (v.latitude - 59.33).abs() < 1e-9, "{v:?}");
    }

    #[test]
    fn wants_keep_the_earliest_wake() {
        let mut w = Wants::default();
        w.wake_at(500.0);
        w.wake_at(200.0);
        w.wake_at(900.0);
        assert_eq!(w.wake_at, Some(200.0));
        let mut other = Wants { scene: true, wake_at: Some(100.0) };
        other.merge(w);
        assert_eq!(other, Wants { scene: true, wake_at: Some(100.0) });
    }

    #[test]
    fn locked_steady_waits_for_the_apps_own_moves() {
        let mut s = state(Startup::default());
        assert!(!s.locked_steady(0.0));
        s.controller.set_locked(true);
        assert!(s.locked_steady(1.0));
        s.controller.fly_to(18.0, 59.0, None, 10.0);
        assert!(!s.locked_steady(500.0), "a fly-to is running");
        assert!(s.locked_steady(10.0 + 1600.0));
    }
}
