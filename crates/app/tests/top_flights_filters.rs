//! Item U9's acceptance (plan stage 7; doc 06 §11, §14): the aircraft list (TopFlights) and the
//! aircraft filter panel as the shell draws them with the app's slots.
//!
//! - `u9-list-loading.png`: no feed: the list card's six placeholder rows;
//! - `u9-list-rows.png`, `u9-list-failed.png`: rows from a fixture (a selected one, one with no
//!   route, one with no callsign, a long type cut short) and the failure with Try again;
//! - `u9-filters.png`: the panel open in a 1440 × 900 window, giving way to the list's least
//!   height;
//! - `u9-filters-whole.png`, `u9-filters-set.png`: on a canvas tall enough for all of it, with the
//!   defaults and with filters set (chips in the three token inputs, categories off, a range, one
//!   box off): Reset off and on, the range's span between its thumbs;
//! - `u9-filters-suggestions.png`: the airlines' suggestions after a click in the field and an
//!   `a` typed, under the field.
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

use crate::common;

use common::NOW_MS;
use common::shots::{Rect, bounds, gpu, pixel, save};
use egui::{Color32, Id, Pos2, RawInput, Vec2};
use rustradar_app::state::aircraft::{FIXTURE_LIVE, FIXTURE_REFERENCE, FIXTURE_TOP};
use rustradar_app::state::shortcuts::Open;
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_app::ui::lists::flights;
use rustradar_app::ui::shell::{self, Placed, Slots};
use rustradar_app::ui::theme;
use rustradar_core::filters::Filters;
use rustradar_core::geo::Basemap;
use rustradar_core::model::{Airline, Airport, LiveFlight, LiveSnapshot, ReferenceData, TopFlight};
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};
use rustradar_scene::camera::ViewState;

/// A desktop canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];
/// A canvas tall enough for the whole filter panel over the list's least height.
const TALL: [u32; 2] = [1440, 1200];

/// egui alone onto a target cleared to `--ink`, as the window's UI pass draws it.
struct Canvas {
    ctx: egui::Context,
    egui: egui_wgpu::Renderer,
    target: Offscreen,
    size: [u32; 2],
}

impl Canvas {
    fn new(gpu: &Gpu) -> Self {
        Canvas::sized(gpu, SIZE)
    }

    fn sized(gpu: &Gpu, size: [u32; 2]) -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let egui = egui_wgpu::Renderer::new(&gpu.device, FORMAT, egui_wgpu::RendererOptions::default());
        Canvas { ctx, egui, target: Offscreen::new(gpu, size), size }
    }

    /// A frame of the shell with the app's slots for `state` at egui time `time`.
    fn frame(&mut self, gpu: &Gpu, time: f64, state: &AppState) -> (Placed, Vec<Action>) {
        self.frame_with(gpu, time, state, Vec::new())
    }

    /// A frame with `events` as its input.
    fn frame_with(&mut self, gpu: &Gpu, time: f64, state: &AppState, events: Vec<egui::Event>) -> (Placed, Vec<Action>) {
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
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("u9") });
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
    /// heights from the last frame's measures), then the picture.
    fn settle(&mut self, gpu: &Gpu, state: &AppState) -> (Placed, Image) {
        let mut placed = Placed::default();
        for time in [0.0, 1.0, 2.0, 3.0] {
            let (p, actions) = self.frame(gpu, time, state);
            assert!(actions.is_empty(), "drawing alone asks nothing: {actions:?}");
            placed = p;
        }
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        (placed, self.target.read(gpu).expect("read back"))
    }
}

// ------------------------------------------------------------------------------------------------
// fixtures

/// A folder of the test's own.
struct Folder(std::path::PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rustradar-u9-{name}-{}", std::process::id()));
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

fn top(id: u32, callsign: &str, flight_number: &str, clicks: u32, from: &str, to: &str, description: &str) -> TopFlight {
    TopFlight {
        flight_id: id,
        live_clicks: clicks,
        callsign: callsign.into(),
        flight_number: flight_number.into(),
        from_iata: from.into(),
        to_iata: to.into(),
        full_description: description.into(),
        ..Default::default()
    }
}

/// The list's rows.
fn top_flights() -> Vec<TopFlight> {
    vec![
        top(1, "SAS1415", "SK1415", 12_345, "ARN", "CPH", "Airbus A320neo"),
        top(2, "BAW283", "BA283", 1443, "LHR", "LAX", "Boeing 777-336(ER)"),
        top(3, "", "DL1", 987, "", "", "Boeing 767-332(ER)"),
        top(4, "", "", 45, "JFK", "", ""),
        top(5, "AFR1", "AF1", 100_000, "CDG", "JFK", "Airbus A350-941 with a very long description that is cut"),
        top(6, "N12345", "", 7, "", "HNL", "Cessna 172"),
    ]
}

fn reference_data() -> ReferenceData {
    let airline = |icao: &str, iata: &str, name: &str| Airline { icao: icao.into(), iata: iata.into(), name: name.into() };
    let airport = |iata: &str, icao: &str, city: &str, name: &str| Airport { iata: iata.into(), icao: icao.into(), city: city.into(), name: name.into(), size: 50, ..Default::default() };
    ReferenceData {
        fetched_at: 0,
        airlines: vec![airline("SAS", "SK", "Scandinavian Airlines"), airline("DLH", "LH", "Lufthansa"), airline("AFR", "AF", "Air France")],
        airports: vec![airport("ARN", "ESSA", "Stockholm", "Arlanda"), airport("LHR", "EGLL", "London", "Heathrow")],
    }
}

/// A state on `dir` with the feed's answers in it, polled until they are in.
fn fixture_state(dir: &Folder) -> AppState {
    let startup = Startup { basemap: Some(Basemap::Dark), fixture: Some(dir.0.clone()), ..Default::default() };
    let mut s = AppState::new(startup, None, None, None, ViewState::INITIAL, SIZE.map(f64::from));
    for t in [NOW_MS, NOW_MS + 16.0, NOW_MS + 32.0] {
        s.poll(t);
    }
    s
}

// ------------------------------------------------------------------------------------------------
// checks

fn rgb(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

fn lum(p: [u8; 4]) -> f64 {
    (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
}

/// The bounds of the pixels in `area` brighter than `under` by more than 30 levels: text and icons.
fn ink(image: &Image, area: Rect, under: Color32) -> Option<Rect> {
    bounds(image, area, |p| lum(p) - lum(rgb(under)) > 30.0)
}

/// The rectangle of pixels within 2 levels of `c` in `area`.
fn painted(image: &Image, area: Rect, c: Color32) -> Option<Rect> {
    bounds(image, area, |p| (0..3).all(|i| p[i].abs_diff(rgb(c)[i]) <= 2))
}

#[track_caller]
fn near(got: f32, want: f32, tolerance: f32, what: &str) {
    assert!((got - want).abs() <= tolerance, "{what}: {got} for {want}");
}

fn rect(r: egui::Rect) -> Rect {
    Rect::new(r.left().round() as u32, r.top().round() as u32, r.width().round() as u32, r.height().round() as u32)
}

/// The tops of the skeleton bars in the list card's left column (x 40–47, clear of their rounded
/// corners) from `from` down to the card's bottom, each bar once.
fn bar_tops(image: &Image, card: Rect, from: u32) -> Vec<u32> {
    let mut tops = Vec::new();
    let mut inside = false;
    for y in from..card.y1 {
        let bar = (40..47).all(|x| lum(pixel(image, x, y)) > lum(rgb(theme::SURFACE)) + 6.0);
        if bar && !inside {
            tops.push(y);
        }
        inside = bar;
    }
    tops
}

// ------------------------------------------------------------------------------------------------
// the list

/// No feed: the placeholders.
#[test]
fn the_loading_list_shows_placeholders() {
    let Some(gpu) = gpu() else { return };
    let state = AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, ViewState::INITIAL, SIZE.map(f64::from));
    assert_eq!(flights::body(&state), flights::Body::Loading);
    let mut canvas = Canvas::new(&gpu);
    let (placed, image) = canvas.settle(&gpu, &state);
    save(&image, "u9-list-loading.png");
    let card = placed.sidebar.list.expect("the list card");
    // the title's ink in the header, the eye and its word right of it
    let title = ink(&image, Rect::new(card.left() as u32 + 9, card.top() as u32 + 9, 120, 28), theme::SURFACE).expect("the title");
    let hint = ink(&image, Rect::new(card.right() as u32 - 90, card.top() as u32 + 9, 80, 28), theme::SURFACE).expect("the hint");
    assert!(hint.x0 > title.x1, "{title:?} then {hint:?}");
    // six rows of two bars each, and the card's bottom edge
    let tops = bar_tops(&image, rect(card), (card.top() + 40.0) as u32);
    assert_eq!(tops.len(), 13, "{tops:?}");
}

/// Rows from a fixture: the selected flight, the second line's forms; and the failure.
#[test]
fn the_rows_and_the_failure() {
    let Some(gpu) = gpu() else { return };
    let dir = Folder::new("rows");
    dir.write(FIXTURE_TOP, serde_json::to_vec(&top_flights()).unwrap());
    let mut state = fixture_state(&dir);
    assert_eq!(flights::body(&state), flights::Body::Rows);
    // the second row selected (its panel is U10's: not drawn here)
    assert!(state.apply(Action::PickFlight(2), NOW_MS + 40.0));
    let mut canvas = Canvas::new(&gpu);
    let (placed, image) = canvas.settle(&gpu, &state);
    save(&image, "u9-list-rows.png");
    let card = placed.sidebar.list.expect("the list card");
    let row_top = |i: usize| card.top() + 13.0 + flights::header_height() + i as f32 * flights::row_height();
    let row = flights::row_height() as u32;
    // the selected row: its callsign in --amber, and no other row's
    let amber = |i: usize| bounds(&image, Rect::new(card.left() as u32 + 9, row_top(i) as u32, 150, row / 2), |p| p[2] > 180 && p[0] < 120);
    assert!(amber(1).is_some(), "the selected row's amber callsign");
    assert!(amber(0).is_none() && amber(2).is_none(), "the others' not");
    // the watchers at the row's right
    let watchers = ink(&image, Rect::new(card.right() as u32 - 80, row_top(0) as u32, 70, row / 2), theme::SURFACE).expect("the watchers");
    assert!(watchers.x0 as f32 > card.center().x, "{watchers:?}");
    // the long type cut within the row
    let long = ink(&image, Rect::new(card.left() as u32 + 2, row_top(4) as u32 + row / 2, card.width() as u32 - 4, row / 2), theme::SURFACE).expect("the fifth row's second line");
    assert!((long.x1 as f32) < card.right() - 1.0, "cut within the row: {long:?}");

    // the failure: nothing loaded and the ask failed
    let failing = Folder::new("failed");
    let state = fixture_state(&failing);
    assert_eq!(flights::body(&state), flights::Body::Failed);
    let mut canvas = Canvas::new(&gpu);
    let (placed, image) = canvas.settle(&gpu, &state);
    save(&image, "u9-list-failed.png");
    let card = placed.sidebar.list.expect("the list card");
    // Try again: a button's border under the message
    let body = card.top() as u32 + 13 + flights::header_height() as u32;
    let button = painted(&image, Rect::new(card.left() as u32 + 2, body, card.width() as u32 - 4, card.bottom() as u32 - body - 2), theme::LINE_CONTROL).expect("the button's border");
    assert!(button.height() > 16, "{button:?}");
}

// ------------------------------------------------------------------------------------------------
// the filter panel

/// The first row from `y0` to `y1` at column `x` whose pixel is within `tolerance` of `c`, as an
/// offset from `top`.
fn first_row(image: &Image, x: u32, top: f32, (y0, y1): (f32, f32), c: Color32, tolerance: u8) -> Option<f32> {
    ((top + y0) as u32..(top + y1) as u32).find(|&y| (0..3).all(|i| pixel(image, x, y)[i].abs_diff(rgb(c)[i]) <= tolerance)).map(|y| y as f32 - top)
}

#[test]
fn the_filter_panel() {
    let Some(gpu) = gpu() else { return };
    let dir = Folder::new("filters");
    let flights: Vec<LiveFlight> = (0..5).map(|i| LiveFlight { id: i + 1, callsign: format!("SAS{i}"), alt: 30_000, lat: 59.0, lon: 18.0, ..Default::default() }).collect();
    dir.write(FIXTURE_LIVE, serde_json::to_vec(&LiveSnapshot { flights, server_time_ms: NOW_MS as u64, ..Default::default() }).unwrap());
    dir.write(FIXTURE_REFERENCE, serde_json::to_vec(&reference_data()).unwrap());
    let mut state = fixture_state(&dir);
    assert!(state.apply(Action::Open(Open::Filters, true), NOW_MS + 40.0));

    // in a 1440 × 900 window: the panel gives way to the list's least height
    let mut canvas = Canvas::new(&gpu);
    let (placed, image) = canvas.settle(&gpu, &state);
    save(&image, "u9-filters.png");
    let panel = placed.sidebar.filters.expect("the filter panel");
    let list = placed.sidebar.list.expect("the list card");
    near(list.bottom(), 900.0 - 40.0, 0.5, "the column's bottom");
    // the panel's bottom is rounded up to a whole pixel, as every filter panel's is
    near(panel.bottom() + 12.0, list.top(), 1.0, "the list under the panel");
    assert!(list.height() < 200.0, "the list held at its least height: {list:?}");
    assert_eq!(pixel(&image, (panel.left() + 100.0) as u32, (panel.top() + 30.0) as u32), rgb(theme::SURFACE), "the panel drawn");

    // tall enough for all of it
    let mut canvas = Canvas::sized(&gpu, TALL);
    let (placed, image) = canvas.settle(&gpu, &state);
    save(&image, "u9-filters-whole.png");
    let panel = placed.sidebar.filters.expect("the filter panel");
    let id = |s: &str| Id::unique(s);
    let rect_of = |id: Id| canvas.ctx.read_response(id).unwrap_or_else(|| panic!("{id:?}")).rect;
    let reset = rect_of(id("rustradar::filters::aircraft::reset"));
    let air = rect_of(id("rustradar::filters::aircraft::airborne"));
    let ground = rect_of(id("rustradar::filters::aircraft::on_ground"));
    assert!(ground.left() > air.right(), "the boxes side by side, in order: {air:?} {ground:?}");
    // Reset is off: no --amber in it
    assert!(bounds(&image, rect(reset), |p| p[2] > 180 && p[0] < 120).is_none(), "Reset disabled");

    // the airlines' suggestions: a click in the field, an "a" typed: a list under the field
    let field_top = panel.top() + first_row(&image, (panel.left() + 290.0) as u32, panel.top(), (ground.bottom() - panel.top() + 8.0, panel.height()), theme::LINE_CONTROL, 3).expect("the airlines' field");
    let at = Pos2::new(panel.left() + 150.0, field_top + 21.0);
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
    let mut time = 4.0;
    for events in [vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)], vec![egui::Event::Text("a".into())], vec![], vec![]] {
        let (_, actions) = canvas.frame_with(&gpu, time, &state, events);
        assert!(actions.is_empty(), "typing a query changes no filter: {actions:?}");
        time += 0.5;
    }
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    let image = canvas.target.read(&gpu).expect("read back");
    save(&image, "u9-filters-suggestions.png");
    // the list under the field, its first row active, three rows: Scandinavian Airlines (5 live),
    // then Air France and Lufthansa by name
    let list_x = (panel.left() + 200.0) as u32;
    let list = first_row(&image, list_x, field_top, (30.0, 70.0), theme::LINE, 3).expect("the suggestions' border");
    let rows = (field_top + list + 1.0) as u32;
    let first = bounds(&image, Rect::new(list_x, rows, 2, 40), |p| (0..3).all(|i| p[i].abs_diff(rgb(theme::SURFACE_HOVER)[i]) <= 2)).expect("the first row, active");
    let below = first_row(&image, list_x, 0.0, (first.y1 as f32 + 1.0, first.y1 as f32 + 6.0 * first.height() as f32), theme::LINE, 3).expect("the list's bottom border");
    let three = 3.0 * first.height() as f32;
    assert!((below - first.y0 as f32 - three).abs() <= 8.0, "three rows: {first:?}, the bottom at {below}");

    // set filters: chips in the token inputs, categories off, a range, one box off
    state.persisted.filters = Filters {
        categories: vec![0, 1, 3, 4],
        altitude: (10_000, 35_000),
        airborne: true,
        on_ground: false,
        airlines: vec!["SAS".into(), "DLH".into()],
        types: vec!["B77".into()],
        airports: vec!["ARN".into()],
        text: "SAS".into(),
    };
    state.poll(NOW_MS + 100.0);
    let mut canvas = Canvas::sized(&gpu, TALL);
    let (placed, image) = canvas.settle(&gpu, &state);
    save(&image, "u9-filters-set.png");
    let panel = placed.sidebar.filters.expect("the filter panel");
    let reset = canvas.ctx.read_response(id("rustradar::filters::aircraft::reset")).expect("Reset").rect;
    assert!(bounds(&image, rect(reset), |p| p[2] > 180 && p[0] < 120).is_some(), "Reset in --amber");
    // the span between the thumbs in --amber, from 10,000 to 35,000 ft: from about a fifth of
    // the track to about seven tenths (the range is the row of the accent nearest above the boxes)
    let on = canvas.ctx.read_response(id("rustradar::filters::aircraft::airborne")).expect("In the air").rect;
    let amber = |p: [u8; 4]| (0..3).all(|i| p[i].abs_diff(rgb(theme::AMBER)[i]) <= 2);
    let slider_y = ((panel.top() as u32)..(on.top() as u32)).rev().find(|&y| (0..316).filter(|&x| amber(pixel(&image, panel.left() as u32 + 2 + x, y))).count() > 100).expect("the range's span");
    let span = bounds(&image, Rect::new(panel.left() as u32 + 2, slider_y, 316, 1), amber).expect("the span");
    let track = panel.width() - 2.0;
    let (from, to) = ((span.x0 as f32 - panel.left()) / track, (span.x1 as f32 - panel.left()) / track);
    assert!(from > 0.1 && from < 0.35 && to > 0.6 && to < 0.85, "the span {from}..{to} of the panel");
    // the box that is off: not filled with the accent, the one that is on is
    let off = canvas.ctx.read_response(id("rustradar::filters::aircraft::on_ground")).expect("On the ground").rect;
    let check = |r: egui::Rect| bounds(&image, Rect::new(r.left() as u32, r.top() as u32, 18, r.height() as u32), amber);
    assert!(check(on).is_some() && check(off).is_none(), "the boxes on and off");
}
