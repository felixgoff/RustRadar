//! Item U8's acceptance (plan stage 7; doc 06 §5): the search box in the window's shell, from
//! canned searches in a `--fixture` folder (`search_find.json`, `search_places.json`).
//!
//! - `search-dropdown` (`target/shots/u8-search-dropdown.png`): `/` focuses the field, `sk1` is
//!   typed, the two searches settle after their debounces, and the panel under the field has the
//!   flights and the airport, then the places; Enter picks the first;
//! - `search-ships` (`target/shots/u8-search-ships.png`): the ships' local search, at once;
//! - `search-messages` (`target/shots/u8-search-messages.png`, `u8-search-nothing.png`): a failed
//!   flight search and one that finds nothing each say so.
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;

use common::NOW_MS;
use common::shots::{Rect, count, gpu, save};
use egui::{Color32, Event, Key, Pos2, RawInput, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::native::Model;
use rustradar_app::state::search::{FIXTURE_FIND, FIXTURE_PLACES};
use rustradar_app::state::{AppState, Startup};
use rustradar_core::geo::Basemap;
use rustradar_core::model::Ship;
use rustradar_core::settings::Mode;
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};
use rustradar_map::io::DirTiles;
use rustradar_scene::camera::ViewState;

/// A desktop canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];

/// What Flightradar24's search answers for `sk1`: two live flights, an operator (not shown) and
/// an airport.
const FIND: &str = r#"[
  {"id": "3a4b5c6", "label": "SK1415 / SAS1415", "type": "live", "match": "begins",
   "detail": {"lat": 59.65, "lon": 17.93, "route": "Stockholm (ARN) - Copenhagen (CPH)", "ac_type": "A20N", "callsign": "SAS1415", "flight": "SK1415", "reg": "SE-ROM"}},
  {"id": "3a4b5d1", "label": "SK1417 / SAS1417", "type": "live", "match": "begins",
   "detail": {"lat": 55.6, "lon": 12.6, "route": null, "ac_type": "CRJ9", "callsign": "SAS1417", "flight": "SK1417"}},
  {"id": "SAS", "label": "SAS Scandinavian Airlines", "type": "operator", "detail": {"operator_id": 72, "iata": "SK", "logo": null}},
  {"id": "SKX", "label": "Skelleftea Airport (SFT / ESNS)", "type": "airport", "detail": {"lat": 64.62, "lon": 21.08, "size": 10}}
]"#;

/// What Photon answers: two places.
const PLACES: &str = r#"[
  {"name": "Skansen", "label": "Skansen, Djurgardsslatten, 115 21 Stockholm, Sweden", "kind": "poi", "category": "Museum", "lat": 59.326, "lon": 18.104},
  {"name": "Skarholmen", "label": "Skarholmen, Stockholm, Sweden", "kind": "district", "lat": 59.277, "lon": 17.907}
]"#;

/// A fixture folder `name` with the synthetic snapshot, and the searches' answers that are given.
fn fixture(name: &str, find: Option<&str>, places: Option<&str>, ships: &[Ship]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    common::fixtures::write_fixture(&dir, &common::fixtures::synthetic_snapshot(NOW_MS)).expect("the fixture folder");
    for (file, body) in [(FIXTURE_FIND, find), (FIXTURE_PLACES, places)] {
        if let Some(body) = body {
            std::fs::write(dir.join(file), body).expect("a search file");
        }
    }
    if !ships.is_empty() {
        std::fs::write(dir.join("ships_in_view.json"), serde_json::to_vec(ships).unwrap()).expect("the ships");
    }
    dir
}

/// The window's frames, drawn offscreen, with egui's events; the local clock 100 ms on a frame.
struct Window {
    engine: Engine,
    target: Offscreen,
    egui_s: f64,
    now: f64,
}

impl Window {
    fn new(gpu: &Gpu, dir: PathBuf, mode: Mode, view: ViewState) -> Window {
        let startup = Startup { basemap: Some(Basemap::Dark), fixture: Some(dir), demo: false };
        let mut state = AppState::new(startup, None, None, None, view, SIZE.map(f64::from));
        state.persisted.settings.mode = mode;
        let mut engine = Engine::new(gpu, FORMAT, state);
        engine.map.set_tiles(Arc::new(DirTiles::fixtures()), None);
        engine.shell = true;
        engine.draw = false;
        Window { engine, target: Offscreen::new(gpu, SIZE), egui_s: 0.0, now: NOW_MS }
    }

    fn frame(&mut self, gpu: &Gpu, events: Vec<Event>) {
        let mut input = RawInput {
            time: Some(self.egui_s),
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            events,
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        self.egui_s += 0.1;
        self.now += 100.0;
        self.engine.frame(gpu, self.target.view(), SIZE, 1.0, input, self.now);
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// `/`, then `text` typed into the field, then frames past both debounces and until the map
    /// has its tiles; then a drawn frame: its picture.
    fn search(&mut self, gpu: &Gpu, text: &str) -> Image {
        self.frame(gpu, Vec::new());
        self.frame(gpu, vec![Event::Key { key: Key::Slash, physical_key: Some(Key::Slash), pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }, Event::Text("/".into())]);
        self.frame(gpu, vec![Event::Text(text.into())]);
        self.settle(gpu)
    }

    fn settle(&mut self, gpu: &Gpu) -> Image {
        let started = std::time::Instant::now();
        for _ in 0..6 {
            self.frame(gpu, Vec::new());
        }
        while self.engine.map.pending() && started.elapsed() < rustradar_map::headless::MAX_WAIT {
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.frame(gpu, Vec::new());
        }
        self.engine.draw = true;
        self.frame(gpu, Vec::new());
        self.engine.draw = false;
        self.target.read(gpu).expect("read back")
    }
}

fn rgb(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

fn lum(p: [u8; 4]) -> f64 {
    (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
}

/// A result's row, by its key.
fn row(w: &Window, key: &str) -> Option<egui::Rect> {
    common::placed(&w.engine.egui, common::piece("found", &[2]).with(key))
}

/// How many pixels of text and icons the list has.
fn ink(w: &Window, image: &Image) -> usize {
    let r = common::panel(&w.engine.egui, "found");
    // under the modes and the heading
    count(image, Rect::new(r.left() as u32 + 12, r.top() as u32 + 84, r.width() as u32 - 24, r.height() as u32 - 96), |p| lum(p) - lum(rgb(common::PANEL)) > 60.0)
}

/// What the interface is told to say about the search.
fn said(w: &Window) -> String {
    Model::default().document(&w.engine.state, w.now)["search"]["message"].as_str().expect("a message").to_owned()
}

#[test]
fn search_dropdown() {
    let Some(gpu) = gpu() else { return };
    let dir = fixture("u8-search", Some(FIND), Some(PLACES), &[]);
    let mut w = Window::new(&gpu, dir, Mode::Aircraft, ViewState::INITIAL);
    let image = w.search(&gpu, "sk1");
    save(&image, "u8-search-dropdown.png");
    let search = &w.engine.state.search;
    assert_eq!(search.query(Mode::Aircraft), "sk1");
    assert_eq!(search.flights().results().len(), 3, "the operator left out");
    assert_eq!(search.places().results().len(), 2);

    // the two flights and the airport, then the places, under each other in the panel
    let panel = common::panel(&w.engine.egui, "found");
    let rows: Vec<f32> = ["f:3a4b5c6", "f:3a4b5d1", "f:SKX", "p:Skansen, Djurgardsslatten, 115 21 Stockholm, Sweden:59.326,18.104", "p:Skarholmen, Stockholm, Sweden:59.277,17.907"]
        .map(|key| row(&w, key).unwrap_or_else(|| panic!("the row {key}")))
        .iter()
        .inspect(|r| assert!(panel.contains_rect(**r), "{r:?} in {panel:?}"))
        .map(egui::Rect::top)
        .collect();
    assert!(rows.is_sorted(), "{rows:?}");
    assert!(ink(&w, &image) > 500, "their words");
    assert_eq!(said(&w), "");

    // Enter picks the first
    w.frame(&gpu, vec![Event::Key { key: Key::Enter, physical_key: Some(Key::Enter), pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }]);
    w.frame(&gpu, Vec::new());
    assert_eq!(w.engine.state.flight.selected_id(), Some(0x03a4_b5c6));
}

fn ship(id: u64, name: &str, kind: u8, lat: f64) -> Ship {
    Ship { id, lat, lon: 18.07, name: name.into(), kind, size: 2, ..Default::default() }
}

#[test]
fn search_ships() {
    let Some(gpu) = gpu() else { return };
    let ships = [ship(265_100_001, "STENA DANICA", 3, 59.33), ship(265_100_002, "STENA JUTLANDICA", 3, 59.34), ship(265_100_003, "STENA SCANDICA", 6, 59.35), ship(265_100_004, "BIRKA", 3, 59.36)];
    let dir = fixture("u8-search-ships", None, None, &ships);
    let view = ViewState { latitude: 59.33, longitude: 18.07, zoom: 9.0, ..ViewState::INITIAL };
    let mut w = Window::new(&gpu, dir, Mode::Ships, view);
    let image = w.search(&gpu, "stena");
    save(&image, "u8-search-ships.png");
    assert_eq!(w.engine.state.search.list_query(Mode::Ships), "stena", "the ships' query narrows their list");
    // the three that match, and not the fourth
    for id in 265_100_001..=265_100_003_u64 {
        assert!(row(&w, &format!("l:{id}")).is_some(), "{id}");
    }
    assert!(row(&w, "l:265100004").is_none(), "BIRKA does not match");
}

#[test]
fn search_messages() {
    let Some(gpu) = gpu() else { return };
    // no search files: the flight search fails; Photon finds nothing
    let dir = fixture("u8-search-messages", None, Some("[]"), &[]);
    let mut w = Window::new(&gpu, dir, Mode::Aircraft, ViewState::INITIAL);
    let image = w.search(&gpu, "zzzz");
    save(&image, "u8-search-messages.png");
    assert_eq!(said(&w), "Flight search failed. Check your connection and try again.");
    assert!(ink(&w, &image) > 200, "it is said");
    // one that finds nothing says so
    let dir = fixture("u8-search-nothing", Some("[]"), Some("[]"), &[]);
    let mut w = Window::new(&gpu, dir, Mode::Aircraft, ViewState::INITIAL);
    let image = w.search(&gpu, "zzzz");
    save(&image, "u8-search-nothing.png");
    assert_eq!(said(&w), "No live flights or airports match \u{201c}zzzz\u{201d}.");
    assert!(ink(&w, &image) > 200, "it is said");
}
