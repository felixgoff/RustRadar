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
//! egui draws nothing of the interface then, but the developers' panel in debug builds. What
//! follows the pointer over the map is handed over by itself, every frame it moves ([`hover_of`]).

pub mod detail;
pub mod pages;
#[cfg(debug_assertions)]
mod pose;

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use rustradar_backend::Wake;
use rustradar_core::geo::Basemap;
use rustradar_core::model::{BoardMode, airline_logo_url};
use rustradar_core::places::place_detail;
use rustradar_core::settings::{EXAGGERATION_RANGE, MODES, Mode};
use rustradar_core::ship_list::{ShipSort, ship_title};
use rustradar_core::text::group_thousands;
use rustradar_core::theme::Kind;
use rustradar_core::train_list::TrainSort;
use rustradar_scene::rail::{SPEED_LEGEND_UNIT, next_shown_zoom, rail_speeds, speed_legend, speed_legend_shown};
use serde_json::{Value, json};

use self::detail::Details;
use self::pages::{Pages, button};
use crate::state::pick::HoverCard;
use crate::state::search::{self, Row, flight_detail};
use crate::state::shortcuts::{Open, Toggle};
use crate::state::theme::Shown;
use crate::state::{Action, AppState, Setting, airport, ships};
use crate::ui::lists::{flights as flight_list, ships as ship_list, trains as train_list};
use crate::ui::sidebar::{self, Notice};
use crate::ui::toast::Toast;
use crate::ui::{attribution, hover_card, map_controls, menus, tooltip};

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

/// The iPhone's screen's brightest over its white, an `f32`'s bits, as the Swift host last said it.
#[cfg(target_os = "ios")]
static HEADROOM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1.0f32.to_bits());

#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn rustradar_native_headroom(headroom: f32) {
    HEADROOM.store(headroom.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

#[cfg(target_os = "ios")]
pub(crate) fn headroom() -> f32 {
    f32::from_bits(HEADROOM.load(std::sync::atomic::Ordering::Relaxed))
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    safe fn rustradar_native_attach(view: *mut c_void, send: extern "C" fn(*const c_char)) -> bool;
    safe fn rustradar_native_update(json: *const c_char);
    pub(crate) safe fn rustradar_native_active() -> bool;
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
    /// Retry was pressed on the notice of a stopped map.
    pub retry_map: bool,
    hover: String,
    at: String,
}

impl Native {
    /// The registered interface on the window's native `view`; `None` without one, or when it
    /// declines.
    pub fn attach(view: *mut c_void, wake: Wake, toast: Arc<Mutex<Toast>>) -> Option<Native> {
        if std::env::var_os("RUSTRADAR_UI").is_some_and(|ui| ui == "egui") {
            return None;
        }
        #[cfg(target_os = "macos")]
        rustradar_native_register(rustradar_native_attach, rustradar_native_update);
        #[cfg(windows)]
        windows::load();
        let &(attach, update) = PLATFORM.get()?;
        let _ = WAKE.set(wake);
        attach(view, send).then(|| Native {
            update,
            model: Model::new(toast),
            last: String::new(),
            due_ms: 0.0,
            covered: false,
            retry_map: false,
            hover: String::new(),
            at: String::new(),
        })
    }

    /// The commands sent since the last frame, applied. Returns whether anything changed.
    pub fn take_commands(&mut self, state: &mut AppState, local_ms: f64) -> bool {
        let commands = std::mem::take(&mut *COMMANDS.lock().unwrap_or_else(PoisonError::into_inner));
        let mut changed = false;
        for command in commands {
            let command: Value = serde_json::from_str(&command).unwrap_or_default();
            match command["do"].as_str() {
                Some("covered") => {
                    self.covered = command["on"] == true;
                    continue;
                }
                Some("press") if command["id"] == "retryMap" => {
                    self.retry_map = true;
                    continue;
                }
                // the row is lit on the map: the document stays as it is
                Some("hover") => {}
                _ => self.due_ms = 0.0,
            }
            match self.model.action(state, &command, local_ms) {
                Some(actions) => {
                    for action in actions {
                        changed |= state.apply(action, local_ms);
                    }
                }
                // (without its text: it may be a password)
                None => log::warn!("native: not a command: {} {}", command["do"], command["id"]),
            }
        }
        let mut actions = Vec::new();
        if self.model.poll(state, local_ms, &mut actions) {
            self.due_ms = 0.0;
        }
        for action in actions {
            changed |= state.apply(action, local_ms);
        }
        changed
    }

    /// The search takes the keyboard.
    pub fn focus_search(&mut self) {
        self.model.focus += 1;
        self.due_ms = 0.0;
    }

    /// Hands over what is under the pointer now, and the document when it is due, each if it has
    /// changed; `error`: the map stopped ([`Model::error`]). Returns when to look again.
    pub fn show(&mut self, state: &AppState, local_ms: f64, card: Option<&HoverCard>, at: Option<[f64; 2]>, error: Option<(String, String)>) -> f64 {
        let hand = |json: String, last: &mut String| {
            if json != *last
                && let Ok(text) = CString::new(json.as_str())
            {
                (self.update)(text.as_ptr());
                *last = json;
            }
        };
        hand(json!({ "hover": hover_of(card, state.pick.tooltip()) }).to_string(), &mut self.hover);
        // where what is picked is on the map, to a tenth of a pixel
        hand(json!({ "at": at.map(|at| at.map(|v| (v * 10.0).round() / 10.0)) }).to_string(), &mut self.at);
        if self.model.error != error {
            self.model.error = error;
            self.due_ms = 0.0;
        }
        if local_ms >= self.due_ms {
            self.due_ms = local_ms + EVERY_MS;
            hand(self.model.document(state, local_ms).to_string(), &mut self.last);
        }
        // ages and countdowns tick once a second
        local_ms + 1000.0
    }
}

/// What the map shows beside the pointer: an aircraft's card, or a few lines on a ship, a train, a
/// signal or an airport; null for nothing.
fn hover_of(card: Option<&HoverCard>, tip: Option<&tooltip::Shown>) -> Value {
    if let Some(card) = card {
        let image = card.info.as_ref().and_then(|i| i.images.first());
        let logo = card.info.as_ref().map_or(0, |i| i.logo_id);
        let kind: Vec<&str> = [card.flight.typecode.as_str(), card.flight.reg.as_str()].into_iter().filter(|t| !t.is_empty()).collect();
        let lines: Vec<Value> = [kind.join(" · "), hover_card::route(&card.from, &card.to), hover_card::numbers(&card.flight)]
            .into_iter()
            .filter(|l| !l.is_empty())
            .map(|l| json!({ "text": l, "tone": "" }))
            .collect();
        return json!({
            "x": card.pointer[0].round(), "y": card.pointer[1].round(), "title": hover_card::callsign(&card.flight), "lines": lines,
            "photo": image.map(|i| if i.thumbnail.is_empty() { &i.medium } else { &i.thumbnail }),
            "credit": image.filter(|i| !i.copyright.is_empty()).map(|i| format!("© {}", i.copyright)),
            "logo": (logo != 0).then(|| airline_logo_url(logo)), "progress": card.progress.map(|p| p.value.clamp(0.0, 1.0)),
        });
    }
    let Some(tip) = tip else { return Value::Null };
    let mut rows = tip.tip.rows.iter().map(|r| (tooltip::collapse(&r.text), if r.class == tooltip::Class::Warn { "warn" } else { "" })).filter(|(t, _)| !t.is_empty());
    let title = rows.next().map(|r| r.0).unwrap_or_default();
    let lines: Vec<Value> = rows.map(|(text, tone)| json!({ "text": text, "tone": tone })).collect();
    json!({ "x": tip.at[0].round(), "y": tip.at[1].round(), "title": title, "lines": lines, "photo": null, "credit": null, "logo": null, "progress": null })
}

/// The document's makers and what they keep beside the state.
#[derive(Default)]
pub struct Model {
    pub pages: Pages,
    details: Details,
    order: Order,
    /// The map stopped: what went wrong, and everything about it to copy.
    pub error: Option<(String, String)>,
    /// How often the search was asked to take the keyboard (the key /).
    focus: u32,
    /// The zoom the speed map's key was last looked at for.
    key_zoom: f64,
    /// What the details were last about.
    picked: Option<String>,
}

fn toggle(id: &str, title: &str, hint: &str, on: bool) -> Value {
    json!({ "kind": "toggle", "id": id, "title": title, "hint": hint, "on": on })
}

fn choice(id: &str, title: &str, hint: &str, value: &str, options: impl IntoIterator<Item = (String, &'static str)>) -> Value {
    choice_of(id, title, hint, value, options.into_iter().map(|(id, title)| (id, title.to_owned())))
}

fn choice_of(id: &str, title: &str, hint: &str, value: &str, options: impl IntoIterator<Item = (String, String)>) -> Value {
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
    pub fn new(toast: Arc<Mutex<Toast>>) -> Model {
        Model { pages: Pages::new(toast), ..Model::default() }
    }

    /// What arrived or was picked on the map since the last frame; whether the document has changed.
    pub fn poll(&mut self, state: &AppState, now_ms: f64, actions: &mut Vec<Action>) -> bool {
        let picked = state.picked();
        let other = picked != self.picked;
        // the details of something else picked take the filters' place
        if other && picked.is_some() && state.shortcuts.filters_open() {
            actions.push(Action::Open(Open::Filters, false));
        }
        self.picked = picked;
        other | self.pages.poll(state, actions) | self.details.poll(now_ms)
    }

    /// Everything the interface shows for `state` at local time `now_ms`.
    pub fn document(&mut self, state: &AppState, now_ms: f64) -> Value {
        let s = &state.persisted.settings;
        let view = state.controller.view();
        let modes: Vec<Value> = MODES
            .into_iter()
            .filter(|m| *m != Mode::Trains || state.trains.offered())
            .map(|m| json!({ "id": m.as_str(), "title": mode_title(m), "shown": m == s.mode || s.also_show.contains(&m) }))
            .collect();
        let layout = state.layout();
        // (a debug build's picture that picks the list's first waits for it, shown or not)
        let listed = layout.has(&[Kind::List, Kind::Heading]) || cfg!(debug_assertions) && std::env::var_os("RUSTRADAR_SHOW").is_some();
        #[allow(unused_mut)]
        let mut document = json!({
            "look": state.look(),
            "layout": *layout,
            "column": state.column(),
            // how much of its right side is the developers' panel's
            "dev": state.dev_inset()[0],
            "folded": state.themes.shows(Shown::Folded), "mapOnly": state.themes.shows(Shown::MapOnly), "browsing": state.themes.shows(Shown::Browsing), "details": state.details_open(),
            "quick": if layout.has(&[Kind::QuickFilters]) { self.pages.quick(state) } else { vec![] },
            "mode": s.mode.as_str(),
            "modeTitle": mode_title(s.mode),
            "modes": modes,
            "search": search_of(state, now_ms, self.focus),
            "list": if listed { list_of(state, now_ms, &mut self.order) } else { unlisted(s.mode) },
            "detail": self.details.document(state, now_ms),
            "page": self.pages.document(state, now_ms),
            "notices": self.pages.notices(state, self.error.as_ref()),
            "speeds": self.speeds(state),
            "filters": pages::active(state),
            "settings": settings_of(state),
            // the map data's licences ask for them in sight
            "credits": attribution::Attribution::of(state, now_ms).text(),
            "tilted": view.pitch > map_controls::TILTED_ABOVE,
            "bearing": view.bearing.round(),
            "error": sidebar::notice(state, now_ms).map(|n| if let Notice::Failed { error, .. } = n { error } else { n.text() }),
        });
        #[cfg(debug_assertions)]
        pose::strike(&mut document);
        document
    }

    /// The colours of the map's speed limits, while it shows them.
    fn speeds(&mut self, state: &AppState) -> Value {
        let s = &state.persisted.settings;
        self.key_zoom = next_shown_zoom(self.key_zoom, state.controller.view().zoom);
        if !speed_legend_shown(s.rail_map, rail_speeds(s.rail_map, s.rail_shows), self.key_zoom) {
            return Value::Null;
        }
        let bands: Vec<Value> = speed_legend().into_iter().map(|c| json!({ "text": c.text, "color": format!("#{:02x}{:02x}{:02x}", c.rgb[0], c.rgb[1], c.rgb[2]) })).collect();
        json!({ "unit": SPEED_LEGEND_UNIT, "bands": bands })
    }

    /// The actions a command asks for: `{"do": NAME, "id": …}` with what the name needs; none when
    /// it changed only what is kept here. `None`: not a command. Typed text and a train's place in
    /// the list are put into `state` as the egui interface does.
    pub fn action(&mut self, state: &AppState, command: &Value, now_ms: f64) -> Option<Vec<Action>> {
        if let Some(actions) = self.details.action(state, command, now_ms) {
            return Some(actions);
        }
        let id = command["id"].as_str().unwrap_or_default();
        let on = command["on"].as_bool();
        let number = command["value"].as_f64();
        let s = &state.persisted.settings;
        Some(vec![match command["do"].as_str()? {
            "mode" => Action::SetMode(Mode::from_name(id)?),
            "alsoShow" => Action::ToggleShown(Mode::from_name(id)?),
            "search" => {
                state.search.hand_over(command["text"].as_str()?.to_owned());
                Action::Search(search::Ask::Typed)
            }
            // (sent again by the field as a pick empties it: the picked place keeps its marker)
            "clearSearch" if state.search.query(s.mode).is_empty() => return Some(Vec::new()),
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
            "browse" => Action::Show(Shown::Browsing, on?),
            "details" => Action::Show(Shown::Details, on?),
            "fold" => Action::Show(Shown::Folded, on?),
            "mapOnly" => Action::Show(Shown::MapOnly, on?),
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
            "filters" => Action::ToggleOpen(Open::Filters),
            "closePage" => Action::Open(pages::page(id)?, false),
            "press" => return self.pages.press(state, id),
            "showAll" => return Some(vec![Action::Search(search::Ask::EmptyQuery), pages::reset(state)]),
            // the row under the pointer, drawn highlighted on the map
            "hover" => match s.mode {
                Mode::Aircraft => return Some(vec![]),
                Mode::Trains => Action::HoverTrain(state.trains.trains().iter().position(|t| t.id == id)),
                Mode::Ships => Action::HoverShip(id.parse().ok()),
            },
            "set" => match id {
                "theme" => Action::Set(Setting::Theme(state.themes.all().position(|t| Some(t.id.as_str()) == command["value"].as_str())?)),
                "basemap" => Action::SetBasemap(menus::BASEMAPS.into_iter().find(|(b, ..)| Some(basemap_id(*b)) == command["value"].as_str())?.0),
                "sky" => Action::Set(Setting::Sky(menus::SKIES.into_iter().find(|(v, _)| Some(id_of(v).as_str()) == command["value"].as_str())?.0)),
                "railShows" => Action::Set(Setting::RailShows(menus::RAIL_SHOWS.into_iter().find(|(v, _)| Some(v.as_str()) == command["value"].as_str())?.0)),
                "labelSize" => Action::Set(Setting::LabelSize(menus::LABEL_SIZES.into_iter().find(|(v, _)| Some(v.to_string().as_str()) == command["value"].as_str())?.0)),
                "exaggeration" => Action::Set(Setting::Exaggeration(number?.round().clamp(EXAGGERATION_RANGE.0, EXAGGERATION_RANGE.1))),
                "tiltShift" => Action::Set(Setting::TiltShift(on?)),
                "adsb" => Action::Set(Setting::Adsb(on?)),
                "devMode" => Action::Set(Setting::DevMode(on?)),
                _ => {
                    let (what, now) = match id {
                        "labels" => (Toggle::Labels, s.labels),
                        "buildings" => (Toggle::Buildings, s.buildings),
                        "aircraftLabels" => (Toggle::AircraftLabels, s.aircraft_labels),
                        "daylight" => (Toggle::Daylight, s.daylight),
                        "weather" => (Toggle::Weather, s.weather),
                        "railMap" => (Toggle::RailMap, s.rail_map),
                        "terrain" => (Toggle::Terrain, s.terrain),
                        _ => return self.pages.set(state, id, command),
                    };
                    // the switch says how it should be, the action only turns it over
                    if now == on? {
                        return Some(vec![]);
                    }
                    Action::Toggle(what)
                }
            },
            _ => return None,
        }])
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
    // the other kinds on the map, for a search that names them all
    for kind in [Mode::Trains, Mode::Ships].into_iter().filter(|k| *k != mode && state.persisted.settings.also_show.contains(k)) {
        let group = search::local_words(kind).map_or("", |(heading, _)| heading);
        for (n, l) in search::rows_of(state, kind, state.search.query(mode), now_ms).into_iter().enumerate() {
            rows.push((Row::Also(kind, n), format!("{}:{}", kind.as_str(), l.key), kind.as_str(), l.label, l.detail, group));
        }
    }
    for (n, p) in state.search.places().results().iter().enumerate() {
        rows.push((Row::Place(n), format!("p:{}:{},{}", p.label, p.lat, p.lon), "place", p.name.clone(), place_detail(p), "Places"));
    }
    rows
}

fn search_of(state: &AppState, now_ms: f64, focus: u32) -> Value {
    let mode = state.persisted.settings.mode;
    let query = state.search.query(mode);
    let rows: Vec<Value> = results(state, now_ms)
        .into_iter()
        .map(|(_, key, icon, title, detail, group)| json!({ "id": key, "icon": icon, "title": title, "subtitle": detail, "group": group }))
        .collect();
    // (the ships' and the trains' lists say it themselves)
    let message = match state.search.flights() {
        _ if mode != Mode::Aircraft || query.is_empty() => String::new(),
        search::Phase::Error => "Flight search failed. Check your connection and try again.".into(),
        _ if !rows.is_empty() => String::new(),
        _ if state.search.searching() => "Searching\u{2026}".into(),
        search::Phase::Done(_) => format!("No live flights or airports match \u{201c}{query}\u{201d}."),
        _ => String::new(),
    };
    json!({
        "message": message,
        "query": query, "placeholder": search::placeholder(mode, cfg!(any(target_os = "ios", target_os = "android"))),
        "placeholderAll": if cfg!(any(target_os = "ios", target_os = "android")) { "Flight, train, ship, place" } else { "Search flights, trains, ships, places" },
        "searching": state.search.searching(), "results": rows, "focus": focus,
    })
}

/// A list that no panel shows: its title alone, which the button back to it says.
fn unlisted(mode: Mode) -> Value {
    let title = match mode {
        Mode::Aircraft => flight_list::TITLE,
        Mode::Trains => train_list::TITLE,
        Mode::Ships => ship_list::TITLE,
    };
    json!({ "title": title, "watched": false, "columns": [], "total": 0, "rows": [], "phase": "rows", "message": "" })
}

/// A list's order, kept until what it is made of changes: comparing hundreds of names takes longer
/// than the rest of a document.
#[derive(Default)]
struct Order {
    of: Value,
    /// Places in what is loaded.
    places: Vec<usize>,
}

impl Order {
    /// What `list` makes of `all`, made again only when `of` is new.
    fn keep<'a, T>(&mut self, of: Value, all: &'a [T], list: impl FnOnce() -> Vec<&'a T>) -> Vec<&'a T> {
        if self.of != of {
            self.places = list().into_iter().filter_map(|t| all.element_offset(t)).collect();
            self.of = of;
        }
        self.places.iter().filter_map(|&n| all.get(n)).collect()
    }
}

fn list_of(state: &AppState, now_ms: f64, order: &mut Order) -> Value {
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
                        "value": group_thousands(f64::from(f.live_clicks)), "letters": letters(&f.flight_number, &f.callsign),
                        "cells": [f.from_iata, f.to_iata, flight_list::type_text(f)], "selected": state.flight.selected_id() == Some(f.flight_id),
                    })
                })
                .collect();
            let (phase, message) = match flight_list::body(state) {
                flight_list::Body::Failed => ("failed", flight_list::FAILED),
                flight_list::Body::Loading => ("loading", ""),
                flight_list::Body::Rows => ("rows", ""),
            };
            json!({ "title": flight_list::TITLE, "watched": true, "columns": ["Flight", "From", "To", "Aircraft", "Watching"], "total": rows.len(), "rows": rows, "phase": phase, "message": message, "canRetry": true })
        }
        Mode::Trains => {
            let (trains, filters) = (&state.trains, &state.persisted.train_filters);
            let sort = filters.sort;
            // trains only leave as their run ends: as many are the same ones
            let running = trains.matching(filters, query, now_ms).count();
            let of = json!(["trains", trains.trains_generation(), filters, query, running, (sort == TrainSort::Distance).then_some([centre.lat, centre.lon])]);
            let listed = order.keep(of, trains.trains(), || train_list::listed(state, query, now_ms));
            let rows: Vec<Value> = listed
                .iter()
                .take(LIST_MAX)
                .map(|t| {
                    let badge = train_list::delay_badge(t).map(|(text, tone)| json!({ "text": text, "tone": format!("{tone:?}").to_lowercase() }));
                    json!({
                        "id": t.id, "title": t.name, "subtitle": t.destination.as_deref().unwrap_or_default(),
                        "value": train_list::measure_text(t, sort, centre).unwrap_or_default(), "badge": badge, "letters": "",
                        "cells": [t.destination.as_deref().unwrap_or_default(), t.operator.as_deref().unwrap_or_default(), rustradar_core::trains::train_label(t.kind)],
                        "selected": state.trains.selected_id() == Some(t.id.as_str()),
                    })
                })
                .collect();
            let all = train_list::SORTS.into_iter().map(|(v, t)| (id_of(&v), t)).collect();
            let (phase, message) = words(state.trains.loaded(), state.trains.failed(), state.trains.trains().is_empty(), rows.is_empty(), [train_list::FAILED, train_list::NONE_IN_VIEW, train_list::NO_MATCH]);
            let show_all = (message == train_list::NO_MATCH).then_some(train_list::SHOW_ALL);
            json!({ "title": train_list::TITLE, "watched": false, "columns": ["Train", "To", "Operator", "Kind", ""], "total": listed.len(), "rows": rows, "phase": phase, "message": message, "sort": sorts(id_of(&sort), all), "showAll": show_all })
        }
        Mode::Ships => {
            let filters = &state.persisted.ship_filters;
            let sort = filters.sort;
            let of = json!(["ships", state.ships.ships_generation(), filters, query, (sort == ShipSort::Distance).then_some([centre.lat, centre.lon])]);
            let listed = order.keep(of, state.ships.ships(), || ship_list::listed(state, query));
            let sizes = ships::sizes_known(view.zoom);
            let rows: Vec<Value> = listed
                .iter()
                .take(LIST_MAX)
                .map(|ship| {
                    let subtitle = [ship_list::kind_text(ship), ship_list::motion_text(ship)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
                    json!({
                        "id": ship.id.to_string(), "title": ship_title(ship),
                        "subtitle": subtitle, "letters": "", "cells": [ship_list::kind_text(ship), ship_list::motion_text(ship), String::new()],
                        "value": ship_list::measure_text(ship, sort, centre, sizes), "selected": state.ships.selected_ship_id() == Some(ship.id),
                    })
                })
                .collect();
            let all = ship_list::SORTS.into_iter().map(|(v, t)| (id_of(&v), t)).collect();
            let (phase, message) = words(state.ships.loaded(), state.ships.failed(), state.ships.ships().is_empty(), rows.is_empty(), [ship_list::FAILED, ship_list::NONE_IN_VIEW, ship_list::NO_MATCH]);
            let show_all = (message == ship_list::NO_MATCH).then_some(ship_list::SHOW_ALL);
            json!({ "title": ship_list::TITLE, "watched": false, "columns": ["Ship", "Kind", "Moving", "", ""], "total": listed.len(), "rows": rows, "phase": phase, "message": message, "sort": sorts(id_of(&sort), all), "showAll": show_all })
        }
    }
}

/// An airline's two letters, from the flight's number, else its callsign's first two.
pub fn letters(number: &str, callsign: &str) -> String {
    let of = |t: &str| t.chars().take(2).collect::<String>();
    if number.chars().count() > 2 { of(number) } else { of(callsign) }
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
    let theme = choice_of("theme", "Theme", "How RustRadar looks", &state.theme().id, state.themes.all().map(|t| (t.id.clone(), t.name.clone())));
    #[allow(unused_mut)]
    let mut look = vec![theme];
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        look.push(button("addTheme", "Add theme…", true));
        look.push(button("copyTheme", "Save a copy…", true));
        if state.themes.is_own(&state.theme().id) {
            look.push(button("removeTheme", "Remove this theme", true));
        }
    }
    let mut developer = vec![toggle("devMode", "Dev mode", "Live data, and controls to test rocket launches, storms and more", s.dev_mode)];
    if s.dev_mode {
        developer.push(button("openDev", "Open the panel", !state.shortcuts.dev_open()));
    }
    let said = state.themes.said.as_ref().map(|(said, _)| said);
    json!([{ "title": "Look", "items": look, "note": said }, { "title": "Map", "items": map }, { "title": "Aircraft", "items": aircraft }, { "title": "Sky", "items": sky }, { "title": "Developer", "items": developer }])
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::{LiveFlight, Train};
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::dev::demo_trains;
    use crate::persist::tests::TempDir;
    use crate::ui::flight_panel;
    use crate::state::{Startup, flight::SelectOptions, trains};

    const T0: f64 = 1.782e12;

    fn state() -> AppState {
        AppState::new(Startup::default(), None, None, None, ViewState::INITIAL, [390.0, 844.0])
    }

    /// The demo's trains in focus, one of them at the end of its run.
    fn with_trains(dir: &TempDir) -> AppState {
        let mut trains = demo_trains(59.33, 18.07, T0 as i64);
        trains[3].ended_unix = Some((T0 / 1000.0) as i64);
        std::fs::write(dir.0.join(trains::FIXTURE_TRAINS), serde_json::to_vec(&trains).expect("JSON")).expect("written");
        let mut s = AppState::new(Startup { fixture: Some(dir.0.clone()), ..Startup::default() }, None, None, None, ViewState::INITIAL, [390.0, 844.0]);
        s.persisted.settings.mode = Mode::Trains;
        for n in 0..3 {
            s.poll(T0 + f64::from(n));
        }
        assert_eq!(s.trains.trains().len(), trains.len());
        s
    }

    /// Sends a command as a platform does. Returns whether it was understood.
    fn tell(model: &mut Model, state: &mut AppState, command: Value) -> bool {
        let action = model.action(state, &command, T0);
        let known = action.is_some();
        for a in action.into_iter().flatten() {
            state.apply(a, T0);
        }
        known
    }

    #[test]
    fn every_setting_the_document_offers_can_be_set() {
        let (mut model, mut s) = (Model::default(), state());
        // the realistic map and the rail map, so that every setting is offered
        assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": "basemap", "value": "realistic" })));
        assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": "railMap", "on": true })));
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
                            assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": id, "on": on })), "{id}");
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
                            assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": id, "value": option["id"] })), "{id}");
                            assert_eq!(find(&model.document(&s, T0))["value"], option["id"], "{id}");
                        }
                    }
                    "button" => assert!(model.action(&s, &json!({ "do": "press", "id": id }), T0).is_some(), "{id}"),
                    _ => {
                        assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": id, "value": 99.0 })));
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
        assert_eq!((&detail["numbers"][1]["text"], &detail["numbers"][0]["text"]), (&json!("300 kt"), &json!("12,000 ft")));
        assert_eq!((&detail["timeline"][0]["title"], &detail["letters"]), (&json!("Left ARN"), &json!("SA")));
        // the rest only once the whole details are open
        assert_eq!(detail["sections"], json!([]));
        assert!(tell(&mut model, &mut s, json!({ "do": "details", "on": true })));
        assert_eq!(model.document(&s, T0)["detail"]["sections"][0]["rows"][1], json!({ "label": "Speed", "value": "300 kt" }));
        // closed first, then the flight
        assert!(tell(&mut model, &mut s, json!({ "do": "close" })));
        assert_eq!(model.document(&s, T0)["detail"]["title"], "SAS123");
        let following = detail["following"].as_bool().expect("following");
        assert!(tell(&mut model, &mut s, json!({ "do": "follow" })));
        assert_eq!(model.document(&s, T0)["detail"]["following"], !following);
        assert!(tell(&mut model, &mut s, json!({ "do": "close" })));
        assert_eq!(model.document(&s, T0)["detail"], Value::Null);
    }

    #[test]
    fn every_theme_shows_everything_that_can_be_picked() {
        let panels = |model: &mut Model, s: &AppState| model.document(s, T0)["layout"]["panels"].as_array().expect("panels").len();
        for n in 0..5 {
            let (mut model, mut s) = (Model::default(), state());
            let id = s.themes.all().nth(n).expect("a theme").id.clone();
            assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": "theme", "value": id })));
            assert_eq!(s.theme().id, id);
            for size in [[390.0, 844.0], [844.0, 390.0], [900.0, 600.0], [1440.0, 900.0]] {
                s.controller.set_size(size);
                for what in ["details", "browse", "fold", "mapOnly"] {
                    assert!(tell(&mut model, &mut s, json!({ "do": what, "on": true })));
                    assert!(panels(&mut model, &s) > 1, "{id} {what} {size:?}");
                    assert!(tell(&mut model, &mut s, json!({ "do": what, "on": false })));
                }
            }
        }
        assert!(!tell(&mut Model::default(), &mut state(), json!({ "do": "set", "id": "theme", "value": "none such" })));
    }

    /// The documents of the drawings' content, one for each theme, window and case, into the folder
    /// RUSTRADAR_POSES (with RUSTRADAR_POSE=1): a platform's pieces drawn from them stand beside the drawings.
    #[test]
    #[ignore = "writes files, to compare by eye"]
    fn writes_the_poses() {
        let folder = std::path::PathBuf::from(std::env::var_os("RUSTRADAR_POSES").expect("RUSTRADAR_POSES"));
        for n in 0..5 {
            for (window, size) in [("wide", [1200.0, 750.0]), ("small", [900.0, 600.0]), ("phone", [390.0, 844.0])] {
                for case in ["picked", "none", "details", "browse", "fold", "mapOnly"] {
                    let (mut model, mut s) = (Model::default(), state());
                    s.controller.set_size(size);
                    let id = s.themes.all().nth(n).expect("a theme").id.clone();
                    tell(&mut model, &mut s, json!({ "do": "set", "id": "theme", "value": id }));
                    if case != "none" && case != "browse" {
                        let hint = LiveFlight { id: 7, callsign: "KLM794".into(), origin: "GRU".into(), destination: "AMS".into(), alt: 37_000, speed: 522, ..Default::default() };
                        s.select_flight(Some(7), SelectOptions { hint: Some(hint), ..Default::default() }, T0);
                        s.sync_flight(T0);
                        s.themes.follow(s.picked());
                    }
                    tell(&mut model, &mut s, json!({ "do": case, "on": true }));
                    std::fs::write(folder.join(format!("{id}-{window}-{case}.json")), model.document(&s, T0).to_string()).expect("written");
                }
            }
        }
    }

    #[test]
    fn only_what_is_shown_is_worked_out() {
        let dir = TempDir::new("native-shown");
        let (mut model, mut s) = (Model::default(), with_trains(&dir));
        let document = model.document(&s, T0);
        assert_eq!((&document["list"]["title"], &document["list"]["rows"], &document["quick"]), (&json!(train_list::TITLE), &json!([]), &json!([])));
        assert!(tell(&mut model, &mut s, json!({ "do": "browse", "on": true })));
        let list = model.document(&s, T0)["list"].clone();
        assert_eq!((&list["total"], &list), (&json!(6), &list_of(&s, T0, &mut Order::default())));
        // the theme with the quick filters
        s.controller.set_size([1200.0, 750.0]);
        assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": "theme", "value": "workspace" })));
        let quick = model.document(&s, T0)["quick"].clone();
        assert_ne!(quick, json!([]));
        assert_eq!(quick, json!(model.pages.quick(&s)));
    }

    #[test]
    fn a_list_s_order_is_kept_and_stays_right() {
        let dir = TempDir::new("native-order");
        let mut s = with_trains(&dir);
        let mut order = Order::default();
        for (sort, _) in train_list::SORTS {
            s.persisted.train_filters.sort = sort;
            // a train leaves in between
            for (now, total) in [(T0, 6), (T0 + 60_000.0, 5)] {
                let list = list_of(&s, now, &mut order);
                assert_eq!((&list["total"], &list), (&json!(total), &list_of(&s, now, &mut Order::default())));
            }
        }
        assert_eq!(order.keep(order.of.clone(), s.trains.trains(), || panic!("worked out again")).len(), 5);
    }

    /// The row under the pointer is lit on the map: no new document for it.
    #[test]
    fn a_hovered_row_makes_no_document() {
        extern "C" fn update(_: *const c_char) {}
        let dir = TempDir::new("native-hover");
        let mut s = with_trains(&dir);
        let mut native = Native { update, model: Model::default(), last: String::new(), due_ms: 0.0, covered: false, retry_map: false, hover: String::new(), at: String::new() };
        native.show(&s, T0, None, None, None);
        send(cr#"{ "do": "hover", "id": "trafikverket:demo:1" }"#.as_ptr());
        assert!(native.take_commands(&mut s, T0));
        assert_eq!((s.hovered_train.as_deref(), native.due_ms), (Some("trafikverket:demo:1"), T0 + EVERY_MS));
        send(cr#"{ "do": "browse", "on": true }"#.as_ptr());
        assert!(native.take_commands(&mut s, T0));
        assert_eq!(native.due_ms, 0.0);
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
        assert!(tell(&mut model, &mut s, json!({ "do": "search", "text": "sas" })));
        assert_eq!(model.document(&s, T0)["search"]["query"], "sas");
        assert!(tell(&mut model, &mut s, json!({ "do": "clearSearch" })));
        assert_eq!(model.document(&s, T0)["search"]["query"], "");
        // a place just picked, the field already empty: its marker stays
        s.flight.set_place(Some(crate::state::flight::MarkedPlace { lon: 13.2, lat: 55.7, name: "Lund".into() }));
        assert!(tell(&mut model, &mut s, json!({ "do": "clearSearch" })));
        assert!(s.flight.place().is_some());
        for bad in [json!({}), json!([]), json!({ "do": "mode", "id": "cars" }), json!({ "do": "set", "id": "labels" }), json!({ "do": "zoom" }), json!({ "do": "result", "id": "f:1" })] {
            assert!(!tell(&mut model, &mut s, bad.clone()), "{bad}");
        }
    }

    fn item(page: &Value, id: &str) -> Value {
        let groups = page["groups"].as_array().cloned().unwrap_or_default();
        groups.iter().flat_map(|g| g["items"].as_array().cloned().unwrap_or_default()).find(|i| i["id"] == id).unwrap_or_default()
    }

    /// Every filter the page offers can be set, in every mode, and Reset puts it all back.
    #[test]
    fn every_filter_can_be_set_and_reset() {
        let (mut model, mut s) = (Model::default(), state());
        s.trains = trains::Trains::demo();
        assert!(tell(&mut model, &mut s, json!({ "do": "filters" })));
        for mode in ["aircraft", "trains", "ships"] {
            assert!(tell(&mut model, &mut s, json!({ "do": "mode", "id": mode })));
            let page = model.document(&s, T0)["page"].clone();
            assert_eq!((&page["id"], &page["secondary"]["enabled"]), (&json!("filters"), &json!(false)), "{mode}");
            for group in page["groups"].as_array().expect("groups") {
                for control in group["items"].as_array().expect("items") {
                    let id = control["id"].as_str().expect("an id");
                    let (key, commands) = match control["kind"].as_str().expect("a kind") {
                        "toggle" => ("on", vec![json!({ "on": control["on"] == false })]),
                        "choice" => ("value", vec![json!({ "value": control["options"][1]["id"] })]),
                        "text" => ("value", vec![json!({ "value": "BAW" })]),
                        "range" => ("low", vec![json!({ "low": 12_400.0, "high": 12_000.0 })]),
                        "tokens" => ("picked", vec![json!({ "query": "sa" }), json!({ "entry": "sas" })]),
                        "checks" => ("options", vec![json!({ "value": control["options"][0]["id"], "on": false }), json!({ "on": true }), json!({ "on": false })]),
                        kind => panic!("{kind}"),
                    };
                    for mut command in commands {
                        command["do"] = "set".into();
                        command["id"] = id.into();
                        assert!(tell(&mut model, &mut s, command.clone()), "{command}");
                    }
                    let now = item(&model.document(&s, T0)["page"], id);
                    if control["options"] != json!([]) || key != "options" {
                        assert_ne!(now[key], control[key], "{id}");
                    }
                }
            }
            assert!(model.document(&s, T0)["filters"].as_u64() > Some(0), "{mode}");
            assert!(tell(&mut model, &mut s, json!({ "do": "press", "id": "resetFilters" })));
            assert_eq!(model.document(&s, T0)["filters"], 0, "{mode}");
        }
        assert_eq!(s.persisted.filters, rustradar_core::filters::Filters::default());
        assert!(tell(&mut model, &mut s, json!({ "do": "closePage", "id": "filters" })));
        assert!(model.document(&s, T0)["page"].is_null());
    }

    #[test]
    fn the_altitudes_two_ends_stay_a_step_apart() {
        let (mut model, mut s) = (Model::default(), state());
        assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": "altitude", "low": 12_400.0, "high": 12_000.0 })));
        assert_eq!(s.persisted.filters.altitude, (12_000, 13_000));
    }

    /// A field takes the document's text only when the app changed it, not as the answer to a key.
    #[test]
    fn typing_is_not_undone_by_its_own_answer() {
        let (mut model, mut s) = (Model::default(), state());
        assert!(tell(&mut model, &mut s, json!({ "do": "filters" })));
        let first = item(&model.document(&s, T0)["page"], "text")["revision"].clone();
        assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": "text", "value": "BA" })));
        assert_eq!(item(&model.document(&s, T0)["page"], "text")["revision"], first);
        assert!(tell(&mut model, &mut s, json!({ "do": "press", "id": "resetFilters" })));
        assert_ne!(item(&model.document(&s, T0)["page"], "text")["revision"], first);
    }

    #[test]
    fn keys_are_saved_and_kept() {
        let (mut model, mut s) = (Model::default(), state());
        let poll = |model: &mut Model, s: &AppState| model.pages.poll(s, &mut Vec::new());
        assert!(tell(&mut model, &mut s, json!({ "do": "keys" })));
        poll(&mut model, &s);
        let page = model.document(&s, T0)["page"].clone();
        assert_eq!((&page["id"], &page["primary"]["enabled"]), (&json!("keys"), &json!(false)));
        assert!(tell(&mut model, &mut s, json!({ "do": "set", "id": "trafikverket", "value": "abc" })));
        assert_eq!(model.document(&s, T0)["page"]["primary"]["enabled"], true);
        assert!(tell(&mut model, &mut s, json!({ "do": "press", "id": "saveKeys" })));
        poll(&mut model, &s);
        let page = model.document(&s, T0)["page"].clone();
        assert_eq!((&page["status"]["text"], &page["primary"]["enabled"]), (&json!("Saved"), &json!(false)));
        // opened again, it is still there
        assert!(tell(&mut model, &mut s, json!({ "do": "closePage", "id": "keys" })));
        poll(&mut model, &s);
        assert!(tell(&mut model, &mut s, json!({ "do": "keys" })));
        poll(&mut model, &s);
        assert_eq!(item(&model.document(&s, T0)["page"], "trafikverket")["value"], "abc");
    }

    #[test]
    fn a_flight_has_its_tabs_and_its_chart() {
        use rustradar_core::model::{FlightDetails, TrailPoint};
        let (mut model, mut s) = (Model::default(), state());
        let hint = LiveFlight { id: 7, callsign: "SAS1".into(), reg: "SE-ABC".into(), ..LiveFlight::default() };
        s.select_flight(Some(7), SelectOptions { hint: Some(hint), ..SelectOptions::default() }, T0);
        s.sync_flight(T0);
        // the default theme has its chart in the whole details
        assert_eq!(model.document(&s, T0)["detail"]["chart"], Value::Null);
        assert!(tell(&mut model, &mut s, json!({ "do": "details", "on": true })));
        let detail = model.document(&s, T0)["detail"].clone();
        assert_eq!(detail["chart"]["points"], json!([]));
        assert!(detail["chart"]["empty"].is_string());
        for (tab, title) in [("route", "Route"), ("aircraft", "Aircraft"), ("history", "Recent flights"), ("", "Now")] {
            assert!(tell(&mut model, &mut s, json!({ "do": "tab", "id": tab })));
            assert_eq!(model.document(&s, T0)["detail"]["sections"][0]["title"], title);
        }
        // a long track is thinned, its highest and last points kept
        let mut trail: Vec<TrailPoint> = (0..1000).map(|i| TrailPoint { timestamp: 1_782_000_000 + i * 10, altitude: 30_000, ..TrailPoint::default() }).collect();
        trail[501].altitude = 31_000;
        let details = FlightDetails { trail, ..FlightDetails::default() };
        let mut view = flight_panel::View::of(&s, T0).expect("a flight");
        view.details = Some(&details);
        let chart = model.details.chart(&view);
        let points = chart["points"].as_array().expect("points");
        assert!((200..=242).contains(&points.len()), "{}", points.len());
        assert!(points.iter().any(|p| p["altitude"] == 31_000));
        assert_eq!(points.last().map(|p| &p["t"]), Some(&json!(1_782_009_990)));
        assert!(chart["xTicks"].as_array().is_some_and(|t| t.len() > 1));
    }

    #[test]
    fn a_stopped_map_and_an_update_are_said() {
        let (mut model, mut s) = (Model::default(), state());
        assert_eq!(model.document(&s, T0)["notices"], json!([]));
        model.error = Some(("lost".into(), "all of it".into()));
        s.update_ready = Some("9.9.9".into());
        let notices = model.document(&s, T0)["notices"].clone();
        assert_eq!((&notices[0]["copy"], &notices[1]["title"]), (&json!("all of it"), &json!("RustRadar 9.9.9 is ready")));
        assert!(tell(&mut model, &mut s, json!({ "do": "press", "id": "later" })));
        assert_eq!(model.document(&s, T0)["notices"].as_array().map(Vec::len), Some(1));
    }
}
