//! Item U14's acceptance (plan stage 7; doc 06 §8.1, §12, §15, §24.4): the trains list, the train
//! filter panel and the train panel as the shell draws them with the app's slots, from the demo
//! trains (`rustradar_app::dev::demo_trains` through V3's centre at the shots' clock, some given a
//! destination, a delay or no speed) as a `--fixture` folder's `trains_in_view.json`, with the
//! stops of `train_stops.json`.
//!
//! - `u14-list.png`: the list sorted by delay with a selected train (and its panel), rows with
//!   and without a destination, badges of every tone and none, a speed not known;
//! - `u14-list-distance.png`, `u14-list-states.png`: sorted by distance; loading, the feeds
//!   failed, none matching with Show all;
//! - `u14-filters.png`: the filter panel with a kind and an operator left out (one no longer
//!   running), an unknown operator;
//! - `u14-panel.png`, `u14-panel-long.png`, `u14-panel-bare.png`: the panel with its stops
//!   (passed, the next with a note, cancelled and early, the last), a long name and destination
//!   with a stale report and the stops loading, a standing train with no timetable;
//! - `u14-window-v3.png`: `--demo` at V3 through the window's engine over the map, a row under the
//!   pointer highlighting its train.
//!
//! The checks are of behaviour: what is shown for which state, in which order, on screen and
//! without overlapping.
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

mod common;

use std::sync::Arc;

use common::NOW_MS;
use common::shots::{Rect, bounds, gpu, pixel, save};
use egui::{Color32, Pos2, RawInput, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::dev::demo_trains;
use rustradar_app::state::shortcuts::Open;
use rustradar_app::state::aircraft::Answer;
use rustradar_app::state::trains::{FIXTURE_TRAINS, TrainFeeds, TrainStream, Trains};
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_app::ui::shell::{self, Placed, Slots};
use rustradar_app::ui::train_panel::FIXTURE_STOPS;
use rustradar_app::ui::{lists, theme};
use rustradar_core::geo::{Area, Basemap};
use rustradar_core::model::{StopTime, TrafikverketKeyStatus as KeyStatus, Train, TrainKind, TrainRoute, TrainStop};
use rustradar_core::settings::Mode;
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};
use rustradar_map::io::DirTiles;
use rustradar_scene::camera::ViewState;

/// The desktop canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];
/// V3: the demo trains run through its centre.
const V3: ViewState = ViewState { longitude: 18.07, latitude: 59.33, zoom: 9.0, bearing: 0.0, pitch: 0.0, position: None };
/// The shots' clock in Unix seconds.
const S: i64 = (NOW_MS / 1000.0) as i64;

/// egui alone onto a target cleared to `--ink`, as the window's UI pass draws it.
struct Canvas {
    ctx: egui::Context,
    egui: egui_wgpu::Renderer,
    target: Offscreen,
    size: [u32; 2],
}

impl Canvas {
    fn new(gpu: &Gpu) -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let egui = egui_wgpu::Renderer::new(&gpu.device, FORMAT, egui_wgpu::RendererOptions::default());
        Canvas { ctx, egui, target: Offscreen::new(gpu, SIZE), size: SIZE }
    }

    /// A frame of the shell with the app's slots for `state` at egui time `time` with `events`.
    fn frame(&mut self, gpu: &Gpu, time: f64, state: &AppState, events: Vec<egui::Event>) -> (Placed, Vec<Action>) {
        let raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(self.size[0] as f32, self.size[1] as f32))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut placed = Placed::default();
        let mut actions = Vec::new();
        let output = self.ctx.run_ui(raw, |ui| placed = shell::show(ui.ctx(), state, NOW_MS, &mut actions, &Slots::APP));
        let (device, queue) = (&gpu.device, &gpu.queue);
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: self.target.size(), pixels_per_point: output.pixels_per_point };
        let mut textures = output.textures_delta;
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui.update_texture(device, queue, id, delta);
            }
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("u14") });
        let mut commands = self.egui.update_buffers(device, queue, &mut encoder, &primitives, &screen);
        {
            let [r, g, b, _] = theme::INK.to_array().map(|c| f64::from(c) / 255.0);
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: self.target.view(),
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.egui.render(&mut pass, &primitives, &screen);
        }
        commands.push(encoder.finish());
        queue.submit(commands);
        for id in textures.free.drain() {
            self.egui.free_texture(&id);
        }
        (placed, actions)
    }

    /// Frames at egui times 0–3 s (areas are sized on their first frame, the sidebar solves its
    /// heights from the last frame's measures, the panel enters over 200 ms), then the picture and
    /// the last frame's actions.
    fn settle(&mut self, gpu: &Gpu, state: &AppState) -> (Placed, Vec<Action>, Image) {
        let mut placed = Placed::default();
        let mut actions = Vec::new();
        for time in [0.0, 1.0, 2.0, 3.0] {
            (placed, actions) = self.frame(gpu, time, state, Vec::new());
        }
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        (placed, actions, self.target.read(gpu).expect("read back"))
    }
}

// ------------------------------------------------------------------------------------------------
// fixtures

/// A folder of the test's own.
struct Folder(std::path::PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rustradar-u14-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        Folder(dir)
    }

    fn write(&self, name: &str, json: Vec<u8>) {
        std::fs::write(self.0.join(name), json).expect("a fixture file");
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The demo trains through V3's centre at the shots' clock, `edit` given each.
fn trains(edit: impl Fn(usize, &mut Train)) -> Vec<Train> {
    let mut trains = demo_trains(V3.latitude, V3.longitude, NOW_MS as i64);
    for (i, t) in trains.iter_mut().enumerate() {
        edit(i, t);
    }
    trains
}

/// The list's trains: destinations, delays of each tone, no speed.
fn list_trains() -> Vec<Train> {
    trains(|i, t| match i {
        0 => {
            t.destination = Some("Malmö C".into());
            t.delay_minutes = Some(7);
        }
        1 => {
            t.destination = Some("Göteborg Central via Skövde and Herrljunga".into());
            t.delay_minutes = Some(34);
        }
        3 => t.delay_minutes = Some(-2),
        4 => {
            t.delay_minutes = None;
            t.speed_kmh = None;
        }
        _ => {}
    })
}

fn time(planned: Option<i64>, estimated: Option<i64>, actual: Option<i64>) -> Option<StopTime> {
    Some(StopTime { planned, estimated, actual })
}

/// The panel's stops: two passed (late), the next late with a note, one cancelled and early, the
/// last.
fn stops() -> Vec<TrainStop> {
    let stop = |name: &str, arrival, departure, track: Option<&str>, canceled, notes: &[&str]| TrainStop {
        name: name.into(),
        arrival,
        departure,
        track: track.map(Into::into),
        canceled,
        notes: notes.iter().map(|n| (*n).to_owned()).collect(),
        ..Default::default()
    };
    vec![
        stop("Stockholm Central", None, time(Some(S - 1800), None, Some(S - 1740)), Some("14"), false, &[]),
        stop("Södertälje Syd", time(Some(S - 600), None, Some(S - 540)), time(Some(S - 540), None, Some(S - 480)), Some("3"), false, &[]),
        stop("Katrineholm Central", time(Some(S + 1140), Some(S + 1380), None), time(Some(S + 1200), Some(S + 1440), None), Some("2"), false, &["Signal failure near Flen"]),
        stop("Norrköping Central", time(Some(S + 3000), None, None), time(Some(S + 3060), Some(S + 2940), None), None, true, &[]),
        stop("Linköping Central", time(Some(S + 4500), None, None), None, Some("1a"), false, &[]),
    ]
}

/// A state on `dir` with `trains` answered, trains the focus, polled until they are in.
fn state(dir: &Folder, trains: &[Train]) -> AppState {
    dir.write(FIXTURE_TRAINS, serde_json::to_vec(trains).unwrap());
    let startup = Startup { basemap: Some(Basemap::Dark), fixture: Some(dir.0.clone()), ..Default::default() };
    let mut s = AppState::new(startup, None, None, None, V3, SIZE.map(f64::from));
    s.persisted.settings.mode = Mode::Trains;
    for t in [NOW_MS, NOW_MS + 16.0, NOW_MS + 32.0] {
        s.poll(t);
    }
    assert!(s.trains.loaded(), "the fixture's trains are in");
    s
}

/// The index of the train with `id` in the loaded trains.
fn index(state: &AppState, id: &str) -> usize {
    state.trains.trains().iter().position(|t| t.id == id).expect("a loaded train")
}

// ------------------------------------------------------------------------------------------------
// checks

fn rgb(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

/// The rectangle of pixels within 2 levels of `c` in `area`.
fn painted(image: &Image, area: Rect, c: Color32) -> Option<Rect> {
    bounds(image, area, |p| (0..3).all(|i| p[i].abs_diff(rgb(c)[i]) <= 2))
}

fn rect(r: egui::Rect) -> Rect {
    Rect::new(r.left().round() as u32, r.top().round() as u32, r.width().round() as u32, r.height().round() as u32)
}

// ------------------------------------------------------------------------------------------------
// the list

fn row(ctx: &egui::Context, id: &str) -> egui::Rect {
    ctx.read_response(egui::Id::unique(("rustradar::lists::trains::row", id))).expect("the row").rect
}

#[test]
fn the_list_sorted_by_delay_with_a_train_picked() {
    let Some(gpu) = gpu() else { return };
    let dir = Folder::new("list");
    let mut state = state(&dir, &list_trains());
    let picked = index(&state, "trafikverket:demo:2");
    assert!(state.apply(Action::PickTrain(picked), NOW_MS + 40.0));
    let mut canvas = Canvas::new(&gpu);
    let (placed, actions, image) = canvas.settle(&gpu, &state);
    save(&image, "u14-list.png");
    assert!(actions.is_empty(), "drawing alone asks nothing: {actions:?}");
    let card = placed.sidebar.list.expect("the list card");
    // the rows sorted by delay, top to bottom, inside the card
    let order = ["trafikverket:demo:1", "trafikverket:demo:0", "trafikverket:demo:5", "trafikverket:demo:2", "trafikverket:demo:3", "trafikverket:demo:4"];
    let rows: Vec<egui::Rect> = order.iter().map(|id| row(&canvas.ctx, id)).collect();
    for pair in rows.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top() + 0.5, "in order, apart: {pair:?}");
    }
    assert!(rows.iter().all(|r| card.contains_rect(*r)), "inside the card {card:?}: {rows:?}");
    // the selected row filled --amber-soft
    let selected = rect(row(&canvas.ctx, "trafikverket:demo:2"));
    assert!(painted(&image, selected, Color32::from_rgb(51, 67, 84)).is_some(), "the selected row's fill");
}

/// No trains in view, none of them answered, and none matching: the list's messages.
#[test]
fn the_list_s_states() {
    let Some(gpu) = gpu() else { return };
    let mut canvas = Canvas::new(&gpu);
    // loading: the feeds never answer
    let mut loading = AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, V3, SIZE.map(f64::from));
    loading.persisted.settings.mode = Mode::Trains;
    loading.trains = Trains::with_feeds(Some(Box::new(Silent { fail: false })));
    loading.poll(NOW_MS);
    assert_eq!(lists::trains::body(&loading, 0), lists::trains::Body::Loading);
    let (placed, _, image) = canvas.settle(&gpu, &loading);
    save(&image, "u14-list-loading.png");
    assert!(placed.sidebar.list.is_some(), "the list card");

    // failed
    let mut failed = AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, V3, SIZE.map(f64::from));
    failed.persisted.settings.mode = Mode::Trains;
    failed.trains = Trains::with_feeds(Some(Box::new(Silent { fail: true })));
    // asked once the camera has stood 600 ms
    for t in [NOW_MS, NOW_MS + 16.0, NOW_MS + 700.0, NOW_MS + 716.0] {
        failed.poll(t);
    }
    assert_eq!(lists::trains::body(&failed, 0), lists::trains::Body::NoneInView { failed: true });
    let mut canvas = Canvas::new(&gpu);
    let (placed, _, image) = canvas.settle(&gpu, &failed);
    save(&image, "u14-list-failed.png");
    assert!(placed.sidebar.list.is_some(), "the list card");

    // none matching: the search
    let dir = Folder::new("nomatch");
    let mut none = state(&dir, &list_trains());
    none.search.hand_over("Uppsala".into());
    assert!(none.apply(Action::Search(rustradar_app::state::search::Ask::Typed), NOW_MS + 40.0));
    let mut canvas = Canvas::new(&gpu);
    let (placed, _, image) = canvas.settle(&gpu, &none);
    save(&image, "u14-list-nomatch.png");
    assert!(placed.sidebar.list.is_some(), "the list card");
}

/// Train feeds that never answer, or fail at once.
struct Silent {
    fail: bool,
}

impl TrainFeeds for Silent {
    fn key_status(&mut self) -> Answer<Result<KeyStatus, String>> {
        Answer::ready(Ok(KeyStatus::Ok))
    }

    fn trains_in_view(&mut self, _area: Area, _zoom: f64) -> Answer<Result<Vec<Train>, String>> {
        if self.fail {
            return Answer::ready(Err("unreachable".into()));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::mem::forget(tx);
        Answer::Channel(rx)
    }

    fn watch_trains(&mut self, _ids: Vec<String>) {}

    fn hide_train_operators(&mut self, _names: Vec<String>) {}

    fn follow_train(&mut self, _id: &str) -> Result<TrainStream, String> {
        Err("no stream".into())
    }

    fn unfollow_train(&mut self) {}

    fn train_route(&mut self, _id: &str) -> Answer<Result<TrainRoute, String>> {
        Answer::ready(Err("no route".into()))
    }
}

// ------------------------------------------------------------------------------------------------
// the panel

/// The panel trains: the selected one by its id, edited by `edit`, its stops `stops`.
fn panel_state(dir: &Folder, id: &str, edit: impl Fn(&mut Train), stops: Option<Vec<TrainStop>>) -> AppState {
    let all = trains(|_, t| {
        if t.id == id {
            edit(t);
        }
    });
    if let Some(stops) = stops {
        dir.write(FIXTURE_STOPS, serde_json::to_vec(&std::collections::HashMap::from([(id.to_owned(), stops)])).unwrap());
    }
    let mut state = state(dir, &all);
    let picked = index(&state, id);
    assert!(state.apply(Action::PickTrain(picked), NOW_MS + 40.0));
    state
}

#[test]
fn the_panel_with_its_stops() {
    let Some(gpu) = gpu() else { return };
    let dir = Folder::new("panel");
    let mut state = panel_state(
        &dir,
        "trafikverket:demo:1",
        |t| {
            t.destination = Some("Linköping Central".into());
            t.delay_minutes = Some(7);
        },
        Some(stops()),
    );
    state.trains.set_following(true);
    let mut canvas = Canvas::new(&gpu);
    let (placed, _, image) = canvas.settle(&gpu, &state);
    save(&image, "u14-panel.png");
    let (kind, panel) = placed.panel.expect("the panel");
    assert_eq!(kind, shell::Panel::Train);
    // on screen
    assert!(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32)).contains_rect(panel), "{panel:?}");
}

#[test]
fn the_panel_long_and_bare() {
    let Some(gpu) = gpu() else { return };
    let dir = Folder::new("panel-long");
    let state = panel_state(
        &dir,
        "trafikverket:demo:0",
        |t| {
            t.name = "Arlanda Express Stockholm 7041".into();
            t.speed_kmh = None;
            t.heading = None;
            t.frames.clear();
            t.destination = Some("Arlanda Terminal 2".into());
            t.delay_minutes = Some(34);
            t.position_unix = S - 600;
        },
        None,
    );
    let mut canvas = Canvas::new(&gpu);
    let (placed, _, image) = canvas.settle(&gpu, &state);
    save(&image, "u14-panel-long.png");
    let (_, panel) = placed.panel.expect("the panel");
    // no moving cell: no rule down the strip (a column of --line the strip's height)
    let column = |x: u32| (panel.top() as u32 + 4..panel.top() as u32 + 60).all(|y| (0..3).all(|i| pixel(&image, x, y)[i].abs_diff(68) <= 2));
    assert!(!(panel.left() as u32 + 30..panel.right() as u32 - 2).any(column), "a bare strip");

    let dir = Folder::new("panel-bare");
    let state = panel_state(
        &dir,
        "trafikverket:demo:4",
        |t| {
            t.speed_kmh = None;
            t.heading = None;
            t.frames.clear();
            t.delay_minutes = None;
            t.operator = None;
        },
        Some(Vec::new()),
    );
    let mut canvas = Canvas::new(&gpu);
    let (placed, _, image) = canvas.settle(&gpu, &state);
    save(&image, "u14-panel-bare.png");
    assert_eq!(placed.panel.map(|(kind, _)| kind), Some(shell::Panel::Train), "the panel");
}

// ------------------------------------------------------------------------------------------------
// the filter panel

#[test]
fn the_filter_panel() {
    let Some(gpu) = gpu() else { return };
    let dir = Folder::new("filters");
    let mut state = state(&dir, &trains(|i, t| if i == 5 { t.operator = None }));
    state.persisted.train_filters.hidden_kinds = vec![TrainKind::Suburban];
    state.persisted.train_filters.hidden_operators = vec!["Arriva".into()];
    assert!(state.apply(Action::Open(Open::Filters, true), NOW_MS + 40.0));
    // in a 900 px window: the panel gives way to the list's least height and scrolls its body
    let mut canvas = Canvas::new(&gpu);
    let (placed, _, image) = canvas.settle(&gpu, &state);
    save(&image, "u14-filters.png");
    let filters = placed.sidebar.filters.expect("the filter panel");
    let list = placed.sidebar.list.expect("the list card");
    assert!(list.top() - filters.bottom() >= 10.9, "12 apart: {filters:?} {list:?}");
    // egui's debug builds mark an edge off the pixel grid in orange: none
    assert!(bounds(&image, Rect::whole(&image), |p| p[0] > 230 && (140..180).contains(&p[1]) && p[2] < 40).is_none(), "no unaligned edge");
}

// ------------------------------------------------------------------------------------------------
// through the window

/// The window's engine with the shell on, drawing into an offscreen target.
struct Window {
    engine: Engine,
    target: Offscreen,
    egui_s: f64,
}

impl Window {
    fn frame(&mut self, gpu: &Gpu, events: Vec<egui::Event>, now: f64) {
        let mut input = RawInput {
            time: Some(self.egui_s),
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            events,
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        self.egui_s += 0.25;
        self.engine.frame(gpu, self.target.view(), SIZE, 1.0, input, now);
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    }
}

/// `--demo` at V3 with trains the focus, through the window's engine over the map: the list of the
/// demo trains, a train's panel, and a row under the pointer highlighting its train on the map.
#[test]
fn the_demo_trains_through_the_window() {
    let Some(gpu) = gpu() else { return };
    let mut state = AppState::new(Startup { basemap: Some(Basemap::Dark), demo: true, ..Default::default() }, None, None, None, V3, SIZE.map(f64::from));
    state.persisted.settings.mode = Mode::Trains;
    state.poll(NOW_MS);
    assert_eq!(state.trains.trains().len(), 6, "the demo trains");
    let sj = state.trains.trains().iter().find(|t| t.id == "trafikverket:demo:1").cloned().unwrap();
    state.select_train(Some(sj), NOW_MS);
    let mut engine = Engine::new(&gpu, FORMAT, state);
    engine.map.set_tiles(Arc::new(DirTiles::fixtures()), None);
    engine.shell = true;
    engine.draw = false;
    let mut w = Window { engine, target: Offscreen::new(&gpu, SIZE), egui_s: 0.0 };
    let started = std::time::Instant::now();
    loop {
        w.frame(&gpu, Vec::new(), NOW_MS);
        if !w.engine.map.pending() || started.elapsed() > rustradar_map::headless::MAX_WAIT {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    for _ in 0..3 {
        w.frame(&gpu, Vec::new(), NOW_MS);
    }
    // the pointer on Öresundståg's row: its train highlighted on the map at the next scene
    let id = "trafikverket:demo:2";
    let at = w.engine.egui.read_response(egui::Id::unique(("rustradar::lists::trains::row", id))).expect("the row").rect.center();
    w.frame(&gpu, vec![egui::Event::PointerMoved(at)], NOW_MS + 16.0);
    assert_eq!(w.engine.state.hovered_train.as_deref(), Some(id));
    w.engine.draw = true;
    w.frame(&gpu, Vec::new(), NOW_MS + 32.0);
    let latest = &w.engine.scene.trains.latest;
    let lit: Vec<&str> = latest.icons.iter().zip(&latest.ids).filter(|(i, _)| i.highlighted).map(|(_, id)| id.as_str()).collect();
    assert_eq!(lit, [id], "the hovered train on the map");
    let image = w.target.read(&gpu).expect("read back");
    save(&image, "u14-window-v3.png");
    // the map between the list card and the panel
    // (the dark map's land is --surface's grey: its water and roads tell it from a card)
    let map = Rect::new(400, 100, 600, 700);
    let other = map.pixels().filter(|&(x, y)| pixel(&image, x, y) != rgb(theme::SURFACE)).count();
    assert!(other * 5 > map.len(), "the map between them: {other} of {}", map.len());
    // the list's rows: the selected train on --amber-soft, the hovered one on --surface-hover
    let row = |id: &str| rect(w.engine.egui.read_response(egui::Id::unique(("rustradar::lists::trains::row", id))).expect("the row").rect);
    assert!(painted(&image, row("trafikverket:demo:1"), Color32::from_rgb(51, 67, 84)).is_some(), "the selected row");
    assert!(painted(&image, row(id), theme::SURFACE_HOVER).is_some(), "the hovered row");
}
