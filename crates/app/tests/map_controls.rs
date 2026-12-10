//! Item U16's acceptance (plan stage 7; doc 06 §19): the map controls and their menus.
//!
//! - `u16-turned.png`: zoomed in to 18, tilted and turned, signed in: zoom in dimmer than zoom
//!   out, the tilt pressed, the compass needle in the accent, the key in `--live`;
//! - through egui: an airport board open, the column and the layers menu beside the panel, not
//!   under it;
//! - `u16-window-v1.png`: through the window's engine over the globe: the layers button opens the
//!   menu, its Terrain row and Satellite reach the settings, Escape and a press on the map close
//!   it.
//!
//! The GPU tests need a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without
//! one they print `skipped: …` and pass.

mod common;

use std::sync::Arc;

use common::shots::{Rect, bounds, gpu, pixel, save};
use common::NOW_MS;
use egui::{Color32, Event, Key, PointerButton, Pos2, RawInput, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::state::shortcuts::Menu;
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_app::ui::map_controls::{self, Placed};
use rustradar_app::ui::shell::{self, Slots};
use rustradar_app::ui::theme;
use rustradar_core::geo::Basemap;
use rustradar_core::model::SessionInfo;
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};
use rustradar_map::io::DirTiles;
use rustradar_scene::camera::ViewState;

/// The desktop canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];
/// V1, the initial view.
const V1: ViewState = ViewState { longitude: 10.0, latitude: 35.0, zoom: 1.9, bearing: 0.0, pitch: 0.0, position: None };

/// egui alone onto a target cleared to `--ink`, as the window's UI pass draws it.
struct Canvas {
    ctx: egui::Context,
    egui: egui_wgpu::Renderer,
    target: Offscreen,
}

impl Canvas {
    fn new(gpu: &Gpu) -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let egui = egui_wgpu::Renderer::new(&gpu.device, FORMAT, egui_wgpu::RendererOptions::default());
        Canvas { ctx, egui, target: Offscreen::new(gpu, SIZE) }
    }

    /// A frame at egui time `time`: the shell (without its slots unless `shell`) and the controls
    /// as the UI pass draws them.
    fn frame(&mut self, gpu: &Gpu, time: f64, state: &AppState, shell: bool) -> Placed {
        let raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            time: Some(time),
            ..Default::default()
        };
        let mut placed = Placed::default();
        let mut actions: Vec<Action> = Vec::new();
        let output = self.ctx.run_ui(raw, |ui| {
            map_controls::escape(ui.ctx(), state, &mut actions);
            if shell {
                shell::show(ui.ctx(), state, NOW_MS, &mut actions, &Slots::APP);
            }
            placed = map_controls::ui(ui.ctx(), state, &mut actions);
        });
        let (device, queue) = (&gpu.device, &gpu.queue);
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: self.target.size(), pixels_per_point: output.pixels_per_point };
        let mut textures = output.textures_delta;
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui.update_texture(device, queue, id, delta);
            }
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("u16") });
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
        placed
    }

    /// Frames at egui times 0–3 s (an anchored area is sized in its first frame, the popover's
    /// whole-pixel height takes the second, the entry and the inset ease out), then the picture.
    fn settle(&mut self, gpu: &Gpu, state: &AppState, shell: bool) -> (Placed, Image) {
        let mut placed = Placed::default();
        for time in [0.0, 1.0, 2.0, 3.0] {
            placed = self.frame(gpu, time, state, shell);
        }
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        (placed, self.target.read(gpu).expect("read back"))
    }
}

fn state_at(view: ViewState) -> AppState {
    AppState::new(Startup::default(), None, None, None, view, SIZE.map(f64::from))
}

fn rgb(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

fn rect(r: egui::Rect) -> Rect {
    Rect { x0: r.left().round() as u32, y0: r.top().round() as u32, x1: r.right().round() as u32, y1: r.bottom().round() as u32 }
}

/// The pixels in `area` of exactly `c`, bounded.
fn painted(image: &Image, area: Rect, c: Color32) -> Option<Rect> {
    bounds(image, area, |p| p == rgb(c))
}

/// Ink in `area` that is not `under` (by more than 12 on a channel).
fn ink(image: &Image, area: Rect, under: Color32) -> Option<Rect> {
    let u = rgb(under);
    bounds(image, area, |p| (0..3).any(|i| p[i].abs_diff(u[i]) > 12))
}

/// The top and bottom halves of `r`.
fn halves(r: Rect) -> [Rect; 2] {
    let mid = (r.y0 + r.y1) / 2;
    [Rect { y1: mid, ..r }, Rect { y0: mid, ..r }]
}

/// Zoomed in to 18, tilted 45° and turned 30°, signed in to Flightradar24.
#[test]
fn the_controls_turned_and_signed_in() {
    let Some(gpu) = gpu() else { return };
    let mut canvas = Canvas::new(&gpu);
    let mut state = state_at(ViewState { zoom: 18.0, pitch: 45.0, bearing: 30.0, ..V1 });
    state.aircraft.set_session(SessionInfo { authenticated: true, expires: None });
    let (placed, image) = canvas.settle(&gpu, &state, false);
    save(&image, "u16-turned.png");
    let [buttons, zoom, view] = placed.stacks.map(rect);
    // the key (in the first stack) in --live
    assert!(painted(&image, buttons, theme::LIVE).is_some(), "the key in --live");
    // zoom in off at the deepest zoom: dimmer than zoom out
    let brightest = |area: Rect| area.pixels().map(|(x, y)| pixel(&image, x, y)[0]).max().unwrap();
    let [plus, minus] = halves(zoom).map(brightest);
    assert!(plus < minus, "zoom in off ({plus}), zoom out on ({minus})");
    // the tilt pressed, its icon in --amber; the compass on, its needle in --amber
    let [tilt, compass] = halves(view);
    assert!(painted(&image, tilt, theme::AMBER).is_some(), "the tilt's icon in --amber");
    assert!(ink(&image, compass, theme::SURFACE).is_some(), "the needle");
    assert!(compass.pixels().any(|(x, y)| { let p = pixel(&image, x, y); p[2] > 200 && p[0] < 80 }), "the needle in --amber");
}

/// The controls and the board's panel through egui (the shell with its slots): where they were
/// placed, after passes at egui times 0–3 s.
fn layout(state: &AppState) -> (Placed, egui::Rect) {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut placed = Placed::default();
    let mut panel = None;
    for time in [0.0, 1.0, 2.0, 3.0] {
        let raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            time: Some(time),
            ..Default::default()
        };
        let mut actions: Vec<Action> = Vec::new();
        let mut output = ctx.run_ui(raw, |ui| {
            map_controls::escape(ui.ctx(), state, &mut actions);
            panel = shell::show(ui.ctx(), state, NOW_MS, &mut actions, &Slots::APP).panel.map(|(_, r)| r);
            placed = map_controls::ui(ui.ctx(), state, &mut actions);
        });
        output.textures_delta.clear();
    }
    (placed, panel.expect("the board's panel"))
}

/// An airport board open: the column left of the panel, the layers menu with it.
#[test]
fn the_controls_beside_a_panel() {
    let mut state = state_at(V1);
    state.airport.open("ARN", NOW_MS);
    let (placed, panel) = layout(&state);
    assert!(placed.column.right() <= panel.left(), "the column {:?} beside the panel {panel:?}", placed.column);
    state.set_menu(Some(Menu::Layers));
    let (placed, panel) = layout(&state);
    let popover = placed.popover.expect("the popover");
    assert!(popover.right() <= panel.left() && popover.right() <= placed.column.left(), "the popover {popover:?} beside the column and the panel");
    assert!(popover.top() >= 0.0 && popover.bottom() <= SIZE[1] as f32, "in the window: {popover:?}");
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
    fn frame(&mut self, gpu: &Gpu, events: Vec<Event>, now: f64) {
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

    /// A click at `at`: the pointer moves there, presses and lets go, each in a frame.
    fn click(&mut self, gpu: &Gpu, at: Pos2, now: f64) {
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        self.frame(gpu, vec![Event::PointerMoved(at)], now);
        self.frame(gpu, vec![button(true)], now);
        self.frame(gpu, vec![button(false)], now);
    }
}

/// V1 through the window's engine: the layers button opens the menu, Terrain and Satellite reach
/// the settings, Escape closes the menu.
#[test]
fn the_menus_through_the_window() {
    let Some(gpu) = gpu() else { return };
    let state = AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, V1, SIZE.map(f64::from));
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
    // the layers button
    w.click(&gpu, Pos2::new(1405.0, 601.0), NOW_MS);
    assert_eq!(w.engine.state.shortcuts.menu(), Some(Menu::Layers));
    for _ in 0..4 {
        w.frame(&gpu, Vec::new(), NOW_MS);
    }
    // Terrain's row
    w.click(&gpu, Pos2::new(1120.0, 503.0), NOW_MS);
    assert!(w.engine.state.persisted.settings.terrain, "Terrain on");
    w.frame(&gpu, vec![Event::PointerMoved(Pos2::new(1200.0, 300.0))], NOW_MS);
    w.engine.draw = true;
    w.frame(&gpu, Vec::new(), NOW_MS);
    save(&w.target.read(&gpu).expect("read back"), "u16-window-v1.png");
    w.engine.draw = false;
    // Satellite
    w.click(&gpu, Pos2::new(1210.0, 458.0), NOW_MS);
    assert_eq!(w.engine.state.persisted.settings.basemap, Basemap::Satellite);
    // Escape closes the menu, and does nothing else
    let escape = |pressed| Event::Key { key: Key::Escape, physical_key: Some(Key::Escape), pressed, repeat: false, modifiers: Default::default() };
    w.frame(&gpu, vec![escape(true)], NOW_MS);
    w.frame(&gpu, vec![escape(false)], NOW_MS);
    assert_eq!(w.engine.state.shortcuts.menu(), None);
    // a press on the map closes it too
    w.click(&gpu, Pos2::new(1405.0, 601.0), NOW_MS);
    assert_eq!(w.engine.state.shortcuts.menu(), Some(Menu::Layers));
    w.click(&gpu, Pos2::new(600.0, 450.0), NOW_MS);
    assert_eq!(w.engine.state.shortcuts.menu(), None);
}
