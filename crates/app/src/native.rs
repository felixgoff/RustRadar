//! The bridge to a native interface (SwiftUI on iPhone and Mac, WinUI on Windows): the app's state
//! as one JSON document the platform draws with its own controls, and the taps it sends back as
//! the app's [`Action`]s. The map, the feeds and the rules stay here; a platform's side only lays
//! out what [`Model::document`] says, so all of them and the egui interface say the same words.
//!
//! - The platform calls [`rustradar_native_register`] before the app starts (`platform/ios`); the
//!   Mac's is linked in (`build.rs`), and Windows's is loaded from the `winui` folder beside the
//!   executable (`platform/windows/native`). `RUSTRADAR_UI=egui` turns it off.
//!   Once the window exists it is handed the window's view and [`send`]; if it says no (an older
//!   system), the egui interface is drawn as before.
//! - After a frame, at most every [`EVERY_MS`], it is handed the document if that has changed.
//! - Everything runs on the main thread but [`send`], which may be called from any.
//!
//! egui still draws what has no native twin yet: the keys dialog, the shortcuts' help, the map's
//! tooltip and hover card, the error card and the update toast.

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{Mutex, OnceLock, PoisonError};

use rustradar_backend::Wake;
use rustradar_core::geo::Basemap;
use rustradar_core::model::BoardMode;
use rustradar_core::places::place_detail;
use rustradar_core::readings::degrees;
use rustradar_core::settings::{EXAGGERATION_RANGE, MODES, Mode};
use rustradar_core::ship_details::lat_lon;
use rustradar_core::ship_list::{ShipSort, ship_name};
use rustradar_core::ships::ship_kind_label;
use rustradar_core::trains::{position_at, stop_view, train_position_age, train_source_name};
use serde_json::{Value, json};

use crate::state::search::{self, Row, flight_detail};
use crate::state::shortcuts::{Open, Toggle};
use crate::state::{Action, AppState, Setting, airport, ships};
use crate::ui::flight_panel::{self, overview};
use crate::ui::lists::{flights as flight_list, ships as ship_list, trains as train_list};
use crate::ui::{airport_panel, attribution, map_controls, menus, ship_panel, train_panel};

/// At most this often is the document made and handed over.
pub const EVERY_MS: f64 = 250.0;
/// shortcut: a list hands over its first rows only (the search narrows it); page it if anyone
/// scrolls that far.
pub const LIST_MAX: usize = 200;

/// Takes the window's native view and the way to send commands; answers whether it will draw.
pub type Attach = extern "C" fn(view: *mut c_void, send: extern "C" fn(*const c_char)) -> bool;
/// Takes the document, UTF-8, valid during the call.
pub type Update = extern "C" fn(json: *const c_char);

static PLATFORM: OnceLock<(Attach, Update)> = OnceLock::new();
static COMMANDS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static WAKE: OnceLock<Wake> = OnceLock::new();

/// The platform's interface, registered before the app starts.
#[unsafe(no_mangle)]
pub extern "C" fn rustradar_native_register(attach: Attach, update: Update) {
    let _ = PLATFORM.set((attach, update));
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    safe fn rustradar_native_attach(view: *mut c_void, send: extern "C" fn(*const c_char)) -> bool;
    safe fn rustradar_native_update(json: *const c_char);
}

/// The WinUI interface's library, there when the app was packaged with it.
#[cfg(windows)]
pub mod windows {
    use std::ffi::{CStr, c_char, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::OnceLock;

    use super::{Attach, Update, rustradar_native_register};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(library: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    /// The library's own dependencies come from its folder.
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 8;

    static MESSAGE: OnceLock<extern "C" fn(*const c_void) -> bool> = OnceLock::new();

    pub(super) fn load() {
        let Some(path) = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("winui").join("rustradar_native.dll"))) else { return };
        if !path.exists() {
            return;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: the path is NUL-terminated; the functions are Host.cpp's, with these signatures,
        // and the library is never unloaded
        unsafe {
            let library = LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
            if library.is_null() {
                log::warn!("native: {} does not load: {}", path.display(), std::io::Error::last_os_error());
                return;
            }
            let find = |name: &CStr| GetProcAddress(library, name.as_ptr());
            let (attach, update, message) = (find(c"rustradar_native_attach"), find(c"rustradar_native_update"), find(c"rustradar_native_message"));
            if attach.is_null() || update.is_null() || message.is_null() {
                log::warn!("native: {} is not the interface's library", path.display());
                return;
            }
            let _ = MESSAGE.set(std::mem::transmute::<*mut c_void, extern "C" fn(*const c_void) -> bool>(message));
            rustradar_native_register(std::mem::transmute::<*mut c_void, Attach>(attach), std::mem::transmute::<*mut c_void, Update>(update));
        }
    }

    /// A window message before winit dispatches it (`with_msg_hook`): whether the interface took it.
    pub fn message(message: *const c_void) -> bool {
        MESSAGE.get().is_some_and(|take| take(message))
    }
}

/// A command from the platform, as [`Model::action`] reads it: applied before the next frame.
extern "C" fn send(json: *const c_char) {
    if json.is_null() {
        return;
    }
    // SAFETY: the platform hands over a NUL-terminated string that lives through the call
    let text = unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned();
    COMMANDS.lock().unwrap_or_else(PoisonError::into_inner).push(text);
    if let Some(wake) = WAKE.get() {
        wake();
    }
}

/// A native interface drawn over the window.
pub struct Native {
    update: Update,
    model: Model,
    last: String,
    due_ms: f64,
    /// The pointer is over the platform's own controls (macOS: the window under them sees it move
    /// too), so not over the map.
    pub covered: bool,
}

impl Native {
    /// The registered interface on the window's native `view`; `None` without one, or when it
    /// declines.
    pub fn attach(view: *mut c_void, wake: Wake) -> Option<Native> {
        if std::env::var_os("RUSTRADAR_UI").is_some_and(|ui| ui == "egui") {
            return None;
        }
        #[cfg(target_os = "macos")]
        rustradar_native_register(rustradar_native_attach, rustradar_native_update);
        #[cfg(windows)]
        windows::load();
        let &(attach, update) = PLATFORM.get()?;
        let _ = WAKE.set(wake);
        attach(view, send).then(|| Native { update, model: Model::default(), last: String::new(), due_ms: 0.0, covered: false })
    }

    /// The commands sent since the last frame, applied. Returns whether anything changed.
    pub fn take_commands(&mut self, state: &mut AppState, local_ms: f64) -> bool {
        let commands = std::mem::take(&mut *COMMANDS.lock().unwrap_or_else(PoisonError::into_inner));
        let mut changed = false;
        for command in commands {
            let command: Value = serde_json::from_str(&command).unwrap_or_default();
            if command["do"] == "covered" {
                self.covered = command["on"] == true;
                continue;
            }
            match self.model.action(state, &command, local_ms) {
                Some(action) => changed |= state.apply(action, local_ms),
                None => log::warn!("native: not a command: {command}"),
            }
        }
        if changed {
            self.due_ms = 0.0;
        }
        changed
    }

    /// Hands the document over when it is due and has changed. Returns when to look again.
    pub fn show(&mut self, state: &AppState, local_ms: f64) -> f64 {
        if local_ms >= self.due_ms {
            self.due_ms = local_ms + EVERY_MS;
            let json = self.model.document(state, local_ms).to_string();
            if json != self.last
                && let Ok(text) = CString::new(json.as_str())
            {
                (self.update)(text.as_ptr());
                self.last = json;
            }
        }
        // ages and countdowns tick once a second
        local_ms + 1000.0
    }
}

/// What the document needs beside the state: the selected train's stops, as its panel loads them.
#[derive(Default)]
pub struct Model {
    train: train_panel::Loads,
    pass: u64,
}

fn row(label: &str, value: impl Into<String>) -> Value {
    json!({ "label": label, "value": value.into() })
}

fn section(title: &str, rows: Vec<Value>) -> Value {
    json!({ "title": title, "rows": rows })
}

fn toggle(id: &str, title: &str, hint: &str, on: bool) -> Value {
    json!({ "kind": "toggle", "id": id, "title": title, "hint": hint, "on": on })
}

fn choice(id: &str, title: &str, hint: &str, value: &str, options: impl IntoIterator<Item = (String, &'static str)>) -> Value {
    let options: Vec<Value> = options.into_iter().map(|(id, title)| json!({ "id": id, "title": title })).collect();
    json!({ "kind": "choice", "id": id, "title": title, "hint": hint, "value": value, "options": options })
}

fn basemap_id(b: Basemap) -> &'static str {
    match b {
        Basemap::Dark => "dark",
        Basemap::Satellite => "satellite",
        Basemap::Realistic => "realistic",
    }
}

/// A name the platforms and the commands know a value by (its serde name).
fn id_of(v: &impl serde::Serialize) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn mode_title(mode: Mode) -> &'static str {
    match mode {
        Mode::Aircraft => "Flights",
        Mode::Trains => "Trains",
        Mode::Ships => "Ships",
    }
}

impl Model {
    /// Everything the interface shows for `state` at local time `now_ms`.
    pub fn document(&mut self, state: &AppState, now_ms: f64) -> Value {
        let s = &state.persisted.settings;
        let view = state.controller.view();
        let modes: Vec<Value> = MODES
            .into_iter()
            .filter(|m| *m != Mode::Trains || state.trains.offered())
            .map(|m| json!({ "id": m.as_str(), "title": mode_title(m), "shown": m == s.mode || s.also_show.contains(&m) }))
            .collect();
        json!({
            "mode": s.mode.as_str(),
            "modes": modes,
            "search": search_of(state, now_ms),
            "list": list_of(state, now_ms),
            "detail": self.detail(state, now_ms),
            "settings": settings_of(state),
            // the map data's licences ask for them in sight
            "credits": attribution::Attribution::of(state, now_ms).text(),
            "tilted": view.pitch > map_controls::TILTED_ABOVE,
            "bearing": view.bearing.round(),
            // a dialog egui draws over the map: the platform makes room for it
            "dialog": state.shortcuts.keys_open() || state.shortcuts.help_open(),
            "error": state.aircraft.feed_error().filter(|_| s.mode == Mode::Aircraft),
        })
    }

    fn detail(&mut self, state: &AppState, now_ms: f64) -> Value {
        if let Some(view) = flight_panel::View::of(state, now_ms) {
            flight(&view)
        } else if let Some(code) = state.airport.code() {
            board(state, code, now_ms)
        } else if state.ships.selected().is_some() {
            ship(state, now_ms)
        } else if state.trains.selected().is_some() {
            self.train(state, now_ms)
        } else {
            Value::Null
        }
    }

    fn train(&mut self, state: &AppState, now_ms: f64) -> Value {
        let Some(train) = state.trains.selected() else { return Value::Null };
        self.pass += 1;
        self.train.update(state, train, now_ms, self.pass);
        let clocks = &state.viewer_clocks;
        let place = position_at(train, now_ms as i64);
        let mut badges = Vec::new();
        if let Some((text, tone)) = train_list::delay_badge(train) {
            badges.push(json!({ "text": text, "tone": format!("{tone:?}").to_lowercase() }));
        }
        let mut now = vec![row("Speed", train_panel::speed_text(train))];
        if let Some(to) = train.destination.as_deref().filter(|d| !d.is_empty()) {
            now.push(row(train_panel::DESTINATION, to));
        }
        now.push(row("Reported", train_position_age(train.position_unix, now_ms as i64).label));
        let stops = state.trains.live_stops().or(self.train.stops());
        let stops: Vec<Value> = match stops {
            Some(stops) => stops
                .iter()
                .map(|stop| {
                    let v = stop_view(stop);
                    let mut note: Vec<String> = stop.notes.clone();
                    if let Some(track) = stop.track.as_deref().filter(|t| !t.is_empty()) {
                        note.insert(0, format!("Track {track}"));
                    }
                    if stop.canceled {
                        note.insert(0, train_panel::CANCELLED.to_owned());
                    }
                    let late = v.late.unwrap_or(0);
                    let tone = if stop.canceled { "bad" } else if late > 0 { "warn" } else { "" };
                    json!({ "label": stop.name, "value": clocks.clock_at(v.time, None), "note": note.join(" · "), "tone": tone, "dim": v.passed })
                })
                .collect(),
            None if !train_panel::timetabled(train) => vec![json!({ "label": train_panel::NO_TIMETABLE, "value": "" })],
            None if self.train.stops_failed() => vec![json!({ "label": train_panel::STOPS_FAILED, "value": "" })],
            None => vec![json!({ "label": train_panel::STOPS_LOADING, "value": "" })],
        };
        let about = vec![
            row("Operator", train.operator.as_deref().unwrap_or(train_panel::NOT_GIVEN)),
            row("Source", train_source_name(train.source)),
            row("Position", lat_lon(place.lat, place.lon)),
        ];
        json!({
            "kind": "train", "id": train.id, "title": train.name, "subtitle": rustradar_core::trains::train_label(train.kind),
            "badges": badges, "following": state.trains.following(), "canReload": true, "reloading": state.trains.reloading(now_ms),
            "photo": self.train.media().and_then(|m| m.photo.as_ref()).map(|p| &p.url),
            "sections": [section("Now", now), section(train_panel::STOPS, stops), section("About", about)],
        })
    }

    /// The action a command asks for: `{"do": NAME, "id": …}` with what the name needs. Typed text
    /// and a train's place in the list are put into `state` as the egui interface does.
    pub fn action(&self, state: &AppState, command: &Value, now_ms: f64) -> Option<Action> {
        let id = command["id"].as_str().unwrap_or_default();
        let on = command["on"].as_bool();
        let number = command["value"].as_f64();
        let s = &state.persisted.settings;
        Some(match command["do"].as_str()? {
            "mode" => Action::SetMode(Mode::from_name(id)?),
            "alsoShow" => Action::ToggleShown(Mode::from_name(id)?),
            "search" => {
                state.search.hand_over(command["text"].as_str()?.to_owned());
                Action::Search(search::Ask::Typed)
            }
            "clearSearch" => Action::Search(search::Ask::Clear),
            // by its key: the results may have changed since they were drawn
            "result" => Action::Search(search::Ask::Pick(results(state, now_ms).into_iter().find(|(_, key, ..)| key == id)?.0)),
            "pick" => match s.mode {
                Mode::Aircraft => Action::PickFlight(id.parse().ok()?),
                Mode::Trains => Action::PickTrain(state.trains.trains().iter().position(|t| t.id == id)?),
                Mode::Ships => Action::PickShip(id.parse().ok()?),
            },
            "sort" => match s.mode {
                Mode::Aircraft => return None,
                Mode::Trains => {
                    let sort = train_list::SORTS.into_iter().find(|(v, _)| id_of(v) == id)?.0;
                    state.train_filters_handed.set(Some(rustradar_core::train_list::TrainFilters { sort, ..state.persisted.train_filters.clone() }));
                    Action::SetTrainFilters
                }
                Mode::Ships => {
                    let sort = ship_list::SORTS.into_iter().find(|(v, _)| id_of(v) == id)?.0;
                    state.ship_filters_handed.set(Some(rustradar_core::ship_list::ShipFilters { sort, ..state.persisted.ship_filters.clone() }));
                    Action::SetShipFilters
                }
            },
            "retry" => match s.mode {
                Mode::Aircraft => Action::RetryTop,
                _ => return None,
            },
            "retryFeed" => Action::RetryFeed,
            "close" => Action::CloseTop,
            "follow" => Action::ToggleFollow,
            "reload" => Action::ReloadTrain,
            "origin" => Action::OpenAirportOf { destination: false },
            "destination" => Action::OpenAirportOf { destination: true },
            "boardMode" => Action::Board(airport::Ask::Mode(if id == "arrivals" { BoardMode::Arrivals } else { BoardMode::Departures })),
            "boardMore" => Action::Board(airport::Ask::More),
            "boardRetry" => Action::Board(airport::Ask::Retry),
            "boardPick" => Action::Board(airport::Ask::Pick(id.parse().ok()?)),
            "zoom" => Action::ZoomBy(number?.clamp(-4.0, 4.0)),
            "north" => Action::ResetOrientation,
            "tilt" => Action::SetPitch(if state.controller.view().pitch > map_controls::TILTED_ABOVE { 0.0 } else { map_controls::TILT }),
            "keys" => Action::Open(Open::Keys, true),
            "help" => Action::Open(Open::Help, true),
            "set" => match id {
                "basemap" => Action::SetBasemap(menus::BASEMAPS.into_iter().find(|(b, ..)| Some(basemap_id(*b)) == command["value"].as_str())?.0),
                "sky" => Action::Set(Setting::Sky(menus::SKIES.into_iter().find(|(v, _)| Some(id_of(v).as_str()) == command["value"].as_str())?.0)),
                "railShows" => Action::Set(Setting::RailShows(menus::RAIL_SHOWS.into_iter().find(|(v, _)| Some(v.as_str()) == command["value"].as_str())?.0)),
                "labelSize" => Action::Set(Setting::LabelSize(menus::LABEL_SIZES.into_iter().find(|(v, _)| Some(v.to_string().as_str()) == command["value"].as_str())?.0)),
                "exaggeration" => Action::Set(Setting::Exaggeration(number?.round().clamp(EXAGGERATION_RANGE.0, EXAGGERATION_RANGE.1))),
                "tiltShift" => Action::Set(Setting::TiltShift(on?)),
                "adsb" => Action::Set(Setting::Adsb(on?)),
                _ => {
                    let (what, now) = match id {
                        "labels" => (Toggle::Labels, s.labels),
                        "buildings" => (Toggle::Buildings, s.buildings),
                        "aircraftLabels" => (Toggle::AircraftLabels, s.aircraft_labels),
                        "daylight" => (Toggle::Daylight, s.daylight),
                        "weather" => (Toggle::Weather, s.weather),
                        "railMap" => (Toggle::RailMap, s.rail_map),
                        "terrain" => (Toggle::Terrain, s.terrain),
                        _ => return None,
                    };
                    // the switch says how it should be, the action only turns it over: nothing to
                    // do when it is so already (a zoom by nothing)
                    if now == on? { Action::ZoomBy(0.0) } else { Action::Toggle(what) }
                }
            },
            _ => return None,
        })
    }
}

/// The search's rows: what picks each, its key, its symbol, title, detail and group.
fn results(state: &AppState, now_ms: f64) -> Vec<(Row, String, &'static str, String, String, &'static str)> {
    let mode = state.persisted.settings.mode;
    let mut rows = Vec::new();
    for (n, e) in state.search.flights().results().iter().enumerate() {
        let live = matches!(e.detail, rustradar_core::model::FindDetail::Live(_));
        rows.push((Row::Flight(n), format!("f:{}", e.id), if live { "aircraft" } else { "airport" }, e.label.clone(), flight_detail(e), "Flights and airports"));
    }
    let group = search::local_words(mode).map_or("", |(heading, _)| heading);
    for (n, l) in search::local_rows(state, state.search.query(mode), now_ms).into_iter().enumerate() {
        rows.push((Row::Local(n), format!("l:{}", l.key), mode.as_str(), l.label, l.detail, group));
    }
    for (n, p) in state.search.places().results().iter().enumerate() {
        rows.push((Row::Place(n), format!("p:{}:{},{}", p.label, p.lat, p.lon), "place", p.name.clone(), place_detail(p), "Places"));
    }
    rows
}

fn search_of(state: &AppState, now_ms: f64) -> Value {
    let mode = state.persisted.settings.mode;
    let rows: Vec<Value> = results(state, now_ms)
        .into_iter()
        .map(|(_, key, icon, title, detail, group)| json!({ "id": key, "icon": icon, "title": title, "subtitle": detail, "group": group }))
        .collect();
    json!({
        "query": state.search.query(mode), "placeholder": search::placeholder(mode, cfg!(any(target_os = "ios", target_os = "android"))),
        "searching": state.search.searching(), "results": rows,
    })
}

fn list_of(state: &AppState, now_ms: f64) -> Value {
    let view = state.controller.view();
    let centre = search::list_centre(view.latitude, view.longitude);
    let query = state.search.list_query(state.persisted.settings.mode);
    let sorts = |now: String, all: Vec<(String, &'static str)>| choice("sort", "Sort by", "", &now, all);
    match state.persisted.settings.mode {
        Mode::Aircraft => {
            let rows: Vec<Value> = state
                .aircraft
                .top()
                .unwrap_or_default()
                .iter()
                .map(|f| {
                    let route = flight_list::route(f).map_or_else(|| flight_list::NO_ROUTE.to_owned(), |(a, b)| format!("{a} → {b}"));
                    let sub = [route.as_str(), flight_list::type_text(f)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
                    json!({
                        "id": f.flight_id.to_string(), "title": flight_list::callsign_text(f), "subtitle": sub,
                        "value": flight_list::watchers_text(f.live_clicks), "selected": state.flight.selected_id() == Some(f.flight_id),
                    })
                })
                .collect();
            let (phase, message) = match flight_list::body(state) {
                flight_list::Body::Failed => ("failed", flight_list::FAILED),
                flight_list::Body::Loading => ("loading", ""),
                flight_list::Body::Rows => ("rows", ""),
            };
            json!({ "title": flight_list::TITLE, "total": rows.len(), "rows": rows, "phase": phase, "message": message, "canRetry": true })
        }
        Mode::Trains => {
            let sort = state.persisted.train_filters.sort;
            let listed = train_list::listed(state, query, now_ms);
            let rows: Vec<Value> = listed
                .iter()
                .take(LIST_MAX)
                .map(|t| {
                    let badge = train_list::delay_badge(t).map(|(text, tone)| json!({ "text": text, "tone": format!("{tone:?}").to_lowercase() }));
                    json!({
                        "id": t.id, "title": t.name, "subtitle": t.destination.as_deref().unwrap_or_default(),
                        "value": train_list::measure_text(t, sort, centre).unwrap_or_default(), "badge": badge,
                        "selected": state.trains.selected_id() == Some(t.id.as_str()),
                    })
                })
                .collect();
            let all = train_list::SORTS.into_iter().map(|(v, t)| (id_of(&v), t)).collect();
            let (phase, message) = words(state.trains.loaded(), state.trains.failed(), state.trains.trains().is_empty(), rows.is_empty(), [train_list::FAILED, train_list::NONE_IN_VIEW, train_list::NO_MATCH]);
            json!({ "title": train_list::TITLE, "total": listed.len(), "rows": rows, "phase": phase, "message": message, "sort": sorts(id_of(&sort), all) })
        }
        Mode::Ships => {
            let sort: ShipSort = state.persisted.ship_filters.sort;
            let listed = ship_list::listed(state, query);
            let sizes = ships::sizes_known(view.zoom);
            let rows: Vec<Value> = listed
                .iter()
                .take(LIST_MAX)
                .map(|ship| {
                    let name = ship_name(ship);
                    let title = if name.is_empty() { format!("{}{}", ship_list::MMSI_PREFIX, ship.mmsi) } else { name.to_owned() };
                    json!({
                        "id": ship.mmsi.to_string(), "title": title,
                        "subtitle": format!("{} · {}", ship_kind_label(ship.kind), ship_list::motion_text(ship)),
                        "value": ship_list::measure_text(ship, sort, centre, sizes), "selected": state.ships.selected_mmsi() == Some(ship.mmsi),
                    })
                })
                .collect();
            let all = ship_list::SORTS.into_iter().map(|(v, t)| (id_of(&v), t)).collect();
            let (phase, message) = words(state.ships.loaded(), state.ships.failed(), state.ships.ships().is_empty(), rows.is_empty(), [ship_list::FAILED, ship_list::NONE_IN_VIEW, ship_list::NO_MATCH]);
            json!({ "title": ship_list::TITLE, "total": listed.len(), "rows": rows, "phase": phase, "message": message, "sort": sorts(id_of(&sort), all) })
        }
    }
}

/// A list's phase and what it says without rows: `[failed, none in view, no match]`.
fn words(loaded: bool, failed: bool, none: bool, no_rows: bool, said: [&'static str; 3]) -> (&'static str, &'static str) {
    match (no_rows, loaded) {
        (false, _) => ("rows", ""),
        _ if failed => ("failed", said[0]),
        (true, false) => ("loading", ""),
        (true, true) => ("empty", if none { said[1] } else { said[2] }),
    }
}

fn flight(view: &flight_panel::View<'_>) -> Value {
    let title = [view.flight.callsign.as_str(), view.flight.flight.as_str()].into_iter().find(|t| !t.is_empty()).unwrap_or(flight_panel::NO_CALLSIGN);
    let mut badges = Vec::new();
    if view.ended() {
        badges.push(json!({ "text": flight_panel::AS_LAST_REPORTED, "tone": "warn" }));
    }
    if view.diverted() {
        badges.push(json!({ "text": "Diverted", "tone": "bad" }));
    }
    // each end of the route: its code, its city, and when in its own time
    let end = |destination: bool| {
        let (airport, when) = if destination { (view.destination(), view.arrival()) } else { (view.origin(), view.departure()) };
        let zone = airport.map(|a| a.timezone.as_str()).filter(|z| !z.is_empty());
        let time = if when.time == 0 { String::new() } else { view.clocks.clock_at(f64::from(when.time), zone) };
        json!({
            "code": view.code(destination), "city": airport.map_or("", |a| a.city.as_str()), "label": when.label, "time": time,
            "note": when.delay.as_ref().map(|d| &d.label), "tone": when.delay.as_ref().map(|d| d.tone.as_str()),
        })
    };
    let values = overview::Values::of(view);
    let track = view.info().map_or(view.flight.track, |i| i.track);
    let mut now = vec![row("Altitude", view.level()), row("Speed", view.speed()), row("Track", degrees(f64::from(track)))];
    if let Some(vs) = values.fr24_vs.or(values.measured_vs) {
        now.push(row("Vertical speed", overview::signed(Some(vs))));
    }
    if values.fr24_squawk != 0 {
        now.push(row("Squawk", overview::squawk(values.fr24_squawk)));
    } else if let Some(m) = view.measured.filter(|m| !m.squawk.is_empty()) {
        now.push(row("Squawk", m.squawk.as_str()));
    }
    let mut aircraft = Vec::new();
    let about = view.aircraft();
    for (label, value) in [
        ("Type", about.map(|a| a.full_description.as_str()).filter(|d| !d.is_empty()).unwrap_or(view.typecode())),
        ("Registration", view.registration()),
        ("Owner", about.map_or("", |a| a.registered_owners.as_str())),
    ] {
        if !value.is_empty() {
            aircraft.push(row(label, value));
        }
    }
    if let Some(age) = about.and_then(|a| a.age) {
        aircraft.push(row("Age", format!("{age} years")));
    }
    let image = about.and_then(|a| a.images.first());
    json!({
        "kind": "flight", "id": view.flight.id.to_string(), "title": title, "subtitle": view.airline.map_or("", |a| a.name.as_str()),
        "badges": badges, "following": view.following, "loading": view.loading(), "back": view.back,
        "photo": image.map(|i| if i.medium.is_empty() { &i.thumbnail } else { &i.medium }),
        "photoCredit": image.filter(|i| !i.copyright.is_empty()).map(|i| format!("© {}", i.copyright)),
        "origin": end(false), "destination": end(true),
        "progress": view.progress().map(|p| json!({ "value": view.pct() / 100.0, "text": flight_panel::distances(p) })),
        "link": { "title": "Flightradar24", "url": view.fr24_url() },
        "sections": [section("Now", now), section("Aircraft", aircraft)],
    })
}

fn board(state: &AppState, code: &str, now_ms: f64) -> Value {
    let airport = state.aircraft.reference_airports().iter().find(|a| a.iata.eq_ignore_ascii_case(code)).map(|a| &**a);
    let zone = airport_panel::zone(airport);
    let clocks = &state.viewer_clocks;
    let mode = state.airport.mode();
    let rows = state.airport.rows().unwrap_or_default();
    let days = airport_panel::day_headings(clocks, rows, zone, now_ms);
    let rows: Vec<Value> = rows
        .iter()
        .zip(days)
        .map(|(r, day)| {
            let (place, iata) = airport_panel::place_text(mode, r);
            json!({
                "id": r.flight_id.unwrap_or(0).to_string(), "day": day, "enabled": airport_panel::enabled(r),
                "time": clocks.clock_at(r.scheduled, zone), "title": airport_panel::number_text(r),
                "subtitle": iata.map_or_else(|| place.clone(), |c| format!("{place} ({c})")), "note": airport_panel::extra_text(r),
                "status": r.status, "tone": rustradar_core::time::tone_of(r.status_color.as_deref()).map(|t| t.as_str()),
            })
        })
        .collect();
    let place = airport_panel::place_of(airport);
    let subtitle = if place.is_empty() { code.to_owned() } else { format!("{code} · {place}") };
    let phase = match airport_panel::body(state) {
        airport_panel::Body::Failed => "failed",
        airport_panel::Body::Loading => "loading",
        airport_panel::Body::Empty => "empty",
        airport_panel::Body::Rows => "rows",
    };
    json!({
        "kind": "airport", "id": code, "title": airport.map_or(airport_panel::NO_NAME, |a| a.name.as_str()),
        "subtitle": subtitle,
        "sections": [], "badges": [],
        "board": {
            "mode": if mode == BoardMode::Arrivals { "arrivals" } else { "departures" }, "phase": phase, "rows": rows,
            "more": state.airport.more(), "busy": state.airport.busy(), "note": airport_panel::updated_text(clocks, state.airport.updated_at(), code, zone),
        },
    })
}

fn ship(state: &AppState, now_ms: f64) -> Value {
    let Some(ship) = state.ships.selected() else { return Value::Null };
    let view = ship_panel::View {
        ship,
        details: state.ships.card_details(),
        error: state.ships.card_error(),
        now: now_ms,
        following: state.ships.following(),
        clocks: state.viewer_clocks.clone(),
    };
    let mut voyage = vec![row(ship_panel::DESTINATION, view.destination().unwrap_or(ship_panel::NOT_GIVEN))];
    if let Some(eta) = view.eta() {
        let label = if view.eta_passed() { ship_panel::ETA_PASSED } else { ship_panel::ETA };
        voyage.push(row(label, view.clocks.clock_with_zone(eta, Some("UTC"))));
    }
    if view.moving() {
        voyage.push(row("Speed", view.speed()));
        voyage.push(row("Course", view.course()));
    }
    if let Some(age) = view.age() {
        voyage.push(row("Reported", age.label));
    }
    let facts = view.facts().into_iter().map(|f| row(f.label, f.value)).collect();
    json!({
        "kind": "ship", "id": ship.mmsi.to_string(), "title": view.name(), "subtitle": view.subtitle(), "badges": [],
        "following": view.following, "loading": view.loading(), "note": view.error.map(|_| ship_panel::FAILED).map(str::to_owned).or(view.crew_note()),
        "photo": view.photo_id().map(|id| rustradar_core::model::ship_photo_url(id, false)), "photoCredit": view.photo_id().map(|_| ship_panel::PHOTO_CREDIT),
        "link": { "title": ship_panel::VESSELFINDER, "url": rustradar_core::model::ship_page_url(ship.mmsi) },
        "sections": [section("Voyage", voyage), section("Ship", facts)],
    })
}

/// The layers and settings menus, as [`menus`] has them.
fn settings_of(state: &AppState) -> Value {
    let s = &state.persisted.settings;
    let mut map = vec![choice("basemap", "Map", "", basemap_id(s.basemap), menus::BASEMAPS.map(|(b, t, _)| (basemap_id(b).to_owned(), t)))];
    if s.basemap == Basemap::Realistic {
        map.push(choice("sky", "Weather", "", &id_of(&s.sky), menus::SKIES.map(|(v, t)| (id_of(&v), t))));
        map.push(toggle("tiltShift", "Tilt-shift", "Top and bottom blurred, like a miniature", s.tilt_shift));
    }
    map.push(toggle("terrain", "Terrain", "Mountains and valleys in relief", s.terrain));
    map.push(toggle("buildings", "3D buildings", "Appear at street level", s.buildings));
    map.push(toggle("labels", "Place names", "", s.labels));
    if s.labels {
        map.push(choice("labelSize", "Place name size", "", &s.label_size.to_string(), menus::LABEL_SIZES.map(|(v, t)| (v.to_string(), t))));
    }
    map.push(toggle("railMap", "Rail map", "Railway lines from OpenStreetMap", s.rail_map));
    if s.rail_map {
        map.push(choice("railShows", "The rail map shows", menus::rail_shows_note(s.rail_shows), s.rail_shows.as_str(), menus::RAIL_SHOWS.map(|(v, t)| (v.as_str().to_owned(), t))));
    }
    let aircraft = vec![
        toggle("aircraftLabels", "Aircraft labels", "Callsign next to each aircraft", s.aircraft_labels),
        toggle("adsb", "Aircraft-reported data", "Heading, bank and autopilot, from adsb.lol", s.adsb),
        json!({
            "kind": "slider", "id": "exaggeration", "title": "Altitude exaggeration", "hint": "Applies when zoomed out; true scale up close",
            "number": s.exaggeration, "min": EXAGGERATION_RANGE.0, "max": EXAGGERATION_RANGE.1,
        }),
    ];
    let sky = vec![
        toggle("weather", "Weather radar", "Rain and snow, every 10 min", s.weather),
        toggle("daylight", "Day and night", "Shades where the sun has set", s.daylight),
    ];
    json!([{ "title": "Map", "items": map }, { "title": "Aircraft", "items": aircraft }, { "title": "Sky", "items": sky }])
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::{LiveFlight, Train};
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::state::{Startup, flight::SelectOptions, trains};

    const T0: f64 = 1.782e12;

    fn state() -> AppState {
        AppState::new(Startup::default(), None, None, None, ViewState::INITIAL, [390.0, 844.0])
    }

    /// Sends a command as a platform does. Returns whether it was understood.
    fn tell(model: &Model, state: &mut AppState, command: Value) -> bool {
        let action = model.action(state, &command, T0);
        action.map(|a| state.apply(a, T0)).is_some()
    }

    #[test]
    fn every_setting_the_document_offers_can_be_set() {
        let (mut model, mut s) = (Model::default(), state());
        // the realistic map and the rail map, so that every setting is offered
        assert!(tell(&model, &mut s, json!({ "do": "set", "id": "basemap", "value": "realistic" })));
        assert!(tell(&model, &mut s, json!({ "do": "set", "id": "railMap", "on": true })));
        let mut seen = 0;
        for group in model.document(&s, T0)["settings"].as_array().expect("groups") {
            for item in group["items"].as_array().expect("items") {
                let id = item["id"].as_str().expect("an id");
                let find = |doc: &Value| -> Value {
                    let groups = doc["settings"].as_array().unwrap().clone();
                    groups.iter().flat_map(|g| g["items"].as_array().unwrap().clone()).find(|i| i["id"] == id).unwrap_or_default()
                };
                match item["kind"].as_str().expect("a kind") {
                    "toggle" => {
                        for on in [false, true, true] {
                            assert!(tell(&model, &mut s, json!({ "do": "set", "id": id, "on": on })), "{id}");
                            assert_eq!(find(&model.document(&s, T0))["on"], on, "{id}");
                        }
                    }
                    "choice" => {
                        // the first one last: the realistic map must stay for the others
                        let mut options = item["options"].as_array().expect("options").clone();
                        if id != "basemap" {
                            options.reverse();
                        }
                        for option in options {
                            assert!(tell(&model, &mut s, json!({ "do": "set", "id": id, "value": option["id"] })), "{id}");
                            assert_eq!(find(&model.document(&s, T0))["value"], option["id"], "{id}");
                        }
                    }
                    _ => {
                        assert!(tell(&model, &mut s, json!({ "do": "set", "id": id, "value": 99.0 })));
                        assert_eq!(find(&model.document(&s, T0))["number"], item["max"], "{id} is kept in its range");
                    }
                }
                seen += 1;
            }
        }
        assert!(seen >= 14, "{seen}");
    }

    #[test]
    fn a_flight_is_picked_followed_and_closed() {
        let (mut model, mut s) = (Model::default(), state());
        assert_eq!(model.document(&s, T0)["detail"], Value::Null);
        let hint = LiveFlight { id: 7, callsign: "SAS123".into(), origin: "ARN".into(), destination: "CPH".into(), alt: 12_000, speed: 300, ..Default::default() };
        s.select_flight(Some(7), SelectOptions { hint: Some(hint), ..Default::default() }, T0);
        s.sync_flight(T0);
        let detail = model.document(&s, T0)["detail"].clone();
        assert_eq!((&detail["kind"], &detail["title"], &detail["origin"]["code"]), (&json!("flight"), &json!("SAS123"), &json!("ARN")));
        assert_eq!(detail["sections"][0]["rows"][1], json!({ "label": "Speed", "value": "300 kt" }));
        let following = detail["following"].as_bool().expect("following");
        assert!(tell(&model, &mut s, json!({ "do": "follow" })));
        assert_eq!(model.document(&s, T0)["detail"]["following"], !following);
        assert!(tell(&model, &mut s, json!({ "do": "close" })));
        assert_eq!(model.document(&s, T0)["detail"], Value::Null);
    }

    #[test]
    fn a_train_shows_its_card() {
        let (mut model, mut s) = (Model::default(), state());
        s.trains = trains::Trains::demo();
        let train: Train = serde_json::from_value(json!({
            "id": "t1", "source": "trafikverket", "name": "X2000 531", "kind": "highSpeed", "lat": 59.3, "lon": 18.0, "heading": null,
            "speedKmh": 180.0, "destination": "Malmö", "operator": "SJ", "delayMinutes": 4, "positionUnix": (T0 / 1000.0) as i64, "frames": [],
        }))
        .expect("a train");
        s.select_train(Some(train), T0);
        let detail = model.document(&s, T0)["detail"].clone();
        assert_eq!((&detail["kind"], &detail["title"]), (&json!("train"), &json!("X2000 531")));
        assert_eq!(detail["badges"][0]["text"], "4 min late");
    }

    #[test]
    fn typing_searches_and_nonsense_does_nothing() {
        let (mut model, mut s) = (Model::default(), state());
        assert!(tell(&model, &mut s, json!({ "do": "search", "text": "sas" })));
        assert_eq!(model.document(&s, T0)["search"]["query"], "sas");
        assert!(tell(&model, &mut s, json!({ "do": "clearSearch" })));
        assert_eq!(model.document(&s, T0)["search"]["query"], "");
        for bad in [json!({}), json!([]), json!({ "do": "mode", "id": "cars" }), json!({ "do": "set", "id": "labels" }), json!({ "do": "zoom" }), json!({ "do": "result", "id": "f:1" })] {
            assert!(!tell(&model, &mut s, bad.clone()), "{bad}");
        }
    }
}
