//! The phone layout (the default theme's) as the window's engine draws it over the map, Android's
//! interface, with the notch and the home bar injected:
//!
//! - the search clear of the notch, what it finds under it (`u19-browse.png`);
//! - a flight's and a train's details in the sheet, pulled up and down by its handle, closed by
//!   Android's back (`u19-flight-{peek,sheet,full}.png`, `u19-train.png`);
//! - the settings as a sheet of their own (`u19-menu.png`);
//! - a phone on its side: the panels in a column clear of the notch (`u19-landscape.png`).
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;

use common::shots::{gpu, pixel, save};
use common::{NOW_MS, fixtures};
use egui::{Color32, Event, PointerButton, Pos2, SafeAreaInsets, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::state::flight::SelectOptions;
use rustradar_app::state::shortcuts::Menu;
use rustradar_app::state::theme::Shown;
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_core::geo::Basemap;
use rustradar_core::settings::Mode;
use rustradar_core::model::{FlightDetails, FlightProgress};
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};
use rustradar_map::io::DirTiles;
use rustradar_scene::camera::ViewState;

/// A phone's canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [390, 844];

fn insets(top: f32, bottom: f32) -> SafeAreaInsets {
    SafeAreaInsets(egui::epaint::MarginF32 { left: 0.0, right: 0.0, top, bottom })
}

/// The window: the engine with the shell on, drawing onto an offscreen target.
struct Window {
    engine: Engine,
    target: Offscreen,
    egui_s: f64,
    insets: SafeAreaInsets,
    size: [u32; 2],
}

impl Window {
    fn new(gpu: &Gpu, state: AppState, insets: SafeAreaInsets) -> Self {
        Window::sized(gpu, state, insets, SIZE)
    }

    fn sized(gpu: &Gpu, state: AppState, insets: SafeAreaInsets, size: [u32; 2]) -> Self {
        let mut engine = Engine::new(gpu, FORMAT, state);
        engine.map.set_tiles(Arc::new(DirTiles::fixtures()), None);
        engine.shell = true;
        engine.draw = false;
        Window { engine, target: Offscreen::new(gpu, size), egui_s: 0.0, insets, size }
    }

    /// A frame at local time `now`, egui's clock a quarter of a second on (every transition of
    /// 220 ms is over by the next).
    fn frame(&mut self, gpu: &Gpu, now: f64) {
        self.frame_with(gpu, Vec::new(), now);
    }

    fn frame_with(&mut self, gpu: &Gpu, events: Vec<Event>, now: f64) {
        let mut input = egui::RawInput {
            time: Some(self.egui_s),
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(self.size[0] as f32, self.size[1] as f32))),
            events,
            safe_area_insets: Some(self.insets),
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        self.egui_s += 0.25;
        self.engine.frame(gpu, self.target.view(), self.size, 1.0, input, now);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("the frame");
    }

    /// A press at `at`, then frames for what it moves.
    fn click(&mut self, gpu: &Gpu, at: Pos2, now: f64) {
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)], vec![], vec![], vec![]] {
            self.frame_with(gpu, events, now);
        }
    }

    #[track_caller]
    fn panel(&self, panel: &str) -> egui::Rect {
        common::panel(&self.engine.egui, panel)
    }

    /// Frames until the map's tiles are in.
    fn settle(&mut self, gpu: &Gpu, now: f64) {
        let started = std::time::Instant::now();
        loop {
            self.frame(gpu, now);
            if !self.engine.map.pending() || started.elapsed() > rustradar_map::headless::MAX_WAIT {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Frames for the UI to settle (the sheet measures its summary in one, eases in the next, the
    /// rail follows it in the one after), the last one drawn and read back.
    fn shot(&mut self, gpu: &Gpu, now: f64) -> Image {
        for _ in 0..4 {
            self.frame(gpu, now);
        }
        self.engine.draw = true;
        self.frame(gpu, now);
        self.engine.draw = false;
        self.target.read(gpu).expect("read back")
    }
}

fn rgb(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

fn dark_state(startup: Startup) -> AppState {
    AppState::new(Startup { basemap: Some(Basemap::Dark), ..startup }, None, None, None, ViewState::INITIAL, SIZE.map(f64::from))
}

/// The themes are drawn under a 47 px status bar: a 59 px notch moves what is at the top 12 down.
#[test]
fn the_search_clear_of_the_notch() {
    let Some(gpu) = gpu() else { return };
    let mut window = Window::new(&gpu, dark_state(Startup::default()), insets(59.0, 34.0));
    window.settle(&gpu, NOW_MS);
    assert_eq!(window.panel("search").bottom(), 844.0 - 22.0, "the search along the bottom");
    // pressed, it goes to the top, what it finds under it
    window.click(&gpu, common::placed(&window.engine.egui, egui::Id::unique("rustradar::themed::search")).expect("the field").center(), NOW_MS);
    assert!(window.engine.state.themes.shows(Shown::Browsing));
    let image = window.shot(&gpu, NOW_MS);
    save(&image, "u19-browse.png");
    let (search, found) = (window.panel("search"), window.panel("found"));
    assert_eq!(search.top(), 52.0 + 12.0);
    assert_eq!((found.top(), found.bottom()), (120.0 + 12.0, 844.0 - 38.0));
    assert!(search.bottom() < found.top(), "{search:?} over {found:?}");
    assert_eq!(pixel(&image, 200, found.bottom() as u32 - 4), rgb(common::PANEL), "the list's panel");
    // Android's back closes it
    assert!(window.engine.state.apply(Action::CloseTop, NOW_MS));
    window.frame(&gpu, NOW_MS);
    window.frame(&gpu, NOW_MS);
    assert_eq!(window.panel("search").bottom(), 844.0 - 22.0);
}

/// A `--fixture` folder holding the synthetic snapshot, with details for flight `id`.
fn flight_folder(id: u32) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("u19-synthetic");
    fixtures::write_fixture(&dir, &fixtures::synthetic_snapshot(NOW_MS)).expect("the fixture folder");
    let details = FlightDetails { progress: Some(FlightProgress { traversed_distance: 300_000, remaining_distance: 400_000, progress_pct: 43, ..Default::default() }), ..Default::default() };
    let folder = dir.join("flight_details");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("{id}.json")), serde_json::to_vec(&details).unwrap()).unwrap();
    dir
}

/// A flight's details in the sheet, 600 high: pulled up the whole way and down to its peek by its
/// handle.
#[test]
fn a_flight_in_the_sheet() {
    let Some(gpu) = gpu() else { return };
    let id = fixtures::FIRST_ID;
    let startup = Startup { fixture: Some(flight_folder(id)), ..Default::default() };
    let mut state = dark_state(startup);
    state.poll(NOW_MS);
    state.poll(NOW_MS + 16.0);
    assert!(state.aircraft.snapshot().is_some(), "the fixture's snapshot");
    let mut window = Window::new(&gpu, state, insets(47.0, 34.0));
    window.settle(&gpu, NOW_MS);
    window.engine.state.select_flight(Some(id), SelectOptions::default(), NOW_MS);
    window.frame(&gpu, NOW_MS);
    window.engine.state.themes.show(Shown::Details, true);
    let now = NOW_MS + 100.0;
    let image = window.shot(&gpu, now);
    save(&image, "u19-flight-sheet.png");
    let whole = window.panel("card");
    assert_eq!((whole.top(), whole.bottom()), (844.0 - 8.0 - 600.0, 844.0 - 8.0));
    assert_eq!(pixel(&image, 200, whole.bottom() as u32 - 4), rgb(common::PANEL), "its fill");
    let handle = |window: &Window| common::placed(&window.engine.egui, common::piece("card", &[]).with("handle")).expect("the handle").center();
    // up the whole way: to 52 from the top
    window.click(&gpu, handle(&window), now);
    save(&window.shot(&gpu, now), "u19-flight-full.png");
    assert_eq!(window.panel("card").top(), 52.0);
    // down to its peek, the title and the cross still in it
    window.click(&gpu, handle(&window), now);
    save(&window.shot(&gpu, now), "u19-flight-peek.png");
    let peek = window.panel("card");
    assert_eq!(peek.height(), 170.0);
    let cross = common::placed(&window.engine.egui, common::piece("card", &[0, 1])).expect("the cross");
    assert!(peek.contains_rect(cross), "{cross:?} in {peek:?}");
    // Android's back: the details, then the flight
    assert!(window.engine.state.apply(Action::CloseTop, now));
    assert!(!window.engine.state.themes.shows(Shown::Details));
    assert_eq!(window.engine.state.flight.selected_id(), Some(id));
    assert!(window.engine.state.apply(Action::CloseTop, now));
    assert_eq!(window.engine.state.flight.selected_id(), None);
    assert!(!window.engine.state.closable(), "then the app leaves");
}

/// The settings as a sheet of their own along the bottom.
#[test]
fn a_menu_as_a_sheet() {
    let Some(gpu) = gpu() else { return };
    let mut window = Window::new(&gpu, dark_state(Startup::default()), insets(47.0, 34.0));
    window.settle(&gpu, NOW_MS);
    window.engine.state.apply(Action::SetMenu(Some(Menu::Settings)), NOW_MS);
    let image = window.shot(&gpu, NOW_MS);
    save(&image, "u19-menu.png");
    // 640 high, 8 from the edges
    for (x, y) in [(200, 844 - 8 - 640 + 3), (200, 844 - 8 - 3), (8 + 3, 500), (390 - 8 - 3, 500)] {
        assert_eq!(pixel(&image, x, y), rgb(common::PANEL), "the sheet at {x}, {y}");
    }
    let cross = common::placed(&window.engine.egui, common::card().with("close")).expect("the cross").center();
    window.click(&gpu, cross, NOW_MS);
    assert_eq!(window.engine.state.shortcuts.menu(), None);
}

/// A train's details in the sheet, Follow among them.
#[test]
fn a_train_in_the_sheet() {
    let Some(gpu) = gpu() else { return };
    let mut state = dark_state(Startup { demo: true, ..Default::default() });
    state.persisted.settings.mode = Mode::Trains;
    for t in [NOW_MS, NOW_MS + 16.0, NOW_MS + 32.0] {
        state.poll(t);
    }
    assert!(state.trains.loaded() && !state.trains.trains().is_empty(), "the demo trains");
    let mut window = Window::new(&gpu, state, insets(47.0, 34.0));
    window.settle(&gpu, NOW_MS);
    assert!(window.engine.state.apply(Action::PickTrain(0), NOW_MS));
    window.frame(&gpu, NOW_MS);
    window.engine.state.themes.show(Shown::Details, true);
    let image = window.shot(&gpu, NOW_MS + 100.0);
    save(&image, "u19-train.png");
    let sheet = window.panel("card");
    let follow = common::placed(&window.engine.egui, common::piece("card", &[4]).with("follow")).expect("Follow");
    assert!(sheet.contains_rect(follow), "{follow:?} in {sheet:?}");
    window.click(&gpu, follow.center(), NOW_MS + 200.0);
    assert!(window.engine.state.trains.following(), "followed");
}

/// A phone on its side: the panels in a column down the left, clear of the notch there.
#[test]
fn on_its_side() {
    let Some(gpu) = gpu() else { return };
    let size = [844, 390];
    let side = SafeAreaInsets(egui::epaint::MarginF32 { left: 47.0, right: 47.0, top: 0.0, bottom: 21.0 });
    let state = AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, ViewState::INITIAL, size.map(f64::from));
    let mut window = Window::sized(&gpu, state, side, size);
    window.settle(&gpu, NOW_MS);
    save(&window.shot(&gpu, NOW_MS), "u19-landscape.png");
    let search = window.panel("search");
    assert_eq!((search.left(), search.right()), (47.0 + 14.0, 47.0 + 390.0 - 14.0));
    // the settings too
    window.engine.state.apply(Action::SetMenu(Some(Menu::Settings)), NOW_MS);
    window.frame(&gpu, NOW_MS);
    window.frame(&gpu, NOW_MS);
    let cross = common::placed(&window.engine.egui, common::card().with("close")).expect("the cross");
    assert!(cross.right() < 47.0 + 390.0 && cross.left() > 47.0, "{cross:?}");
}
