//! Item U20's acceptance for the update toast (plan stage 7; doc 06 §22): the toast as the window's
//! UI pass draws it, on SwiftShader.
//!
//! - `the_toast`: `target/shots/u20-toast.png` (1440 × 900): the card at the window's bottom left,
//!   the amber icon, the primary button and the close button; under the pointer the button
//!   lightens (`u20-toast-hover.png`).
//! - `restart_and_its_failure`: Restart disables itself as `Restarting…`, dimmed
//!   (`u20-toast-restarting.png`); the updater's failure comes back as a taller card
//!   (`u20-toast-error.png`); Later hides it.
//! - `android_on_a_phone`: `Download` and its note at 390 × 844, the card within the window
//!   (`u20-toast-android.png`).
//! - `the_toast_through_the_window`: through the window's engine with the shell: the toast over the
//!   sidebar, kept on top after a click on the sidebar (`u20-toast-window.png`).
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

mod common;

use std::sync::mpsc;

use common::shots::{gpu, pixel, save};
use egui::{Event, Pos2, RawInput, Rect, Vec2};
use rustradar_app::app::Engine;
use rustradar_app::state::aircraft::Answer;
use rustradar_app::state::shortcuts::Open;
use rustradar_app::state::{Action, AppState, Startup};
use rustradar_app::ui::theme;
use rustradar_app::ui::toast::{self, Shown, Updater};
use rustradar_core::geo::Basemap;
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};
use rustradar_map::io;
use rustradar_scene::camera::ViewState;

const DESKTOP: [u32; 2] = [1440, 900];
const PHONE: [u32; 2] = [390, 844];
const VERSION: &str = "0.4.0";
const ERROR: &str = "Error: Couldn't install the update: the download's signature does not match.";

const INK: [u8; 3] = [30, 30, 30];
const AMBER: [u8; 3] = [55, 142, 240];

/// egui alone onto a target cleared to `--ink`, as the window's UI pass draws it.
struct Canvas {
    ctx: egui::Context,
    egui: egui_wgpu::Renderer,
    target: Offscreen,
    size: [u32; 2],
    time: f64,
}

impl Canvas {
    fn new(gpu: &Gpu, size: [u32; 2]) -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let egui = egui_wgpu::Renderer::new(&gpu.device, FORMAT, egui_wgpu::RendererOptions::default());
        Canvas { ctx, egui, target: Offscreen::new(gpu, size), size, time: 0.0 }
    }

    /// A frame of the toast as `shown` says, 0.25 s after the last: the card's rectangle.
    fn frame(&mut self, gpu: &Gpu, events: Vec<Event>, shown: Shown<'_>) -> Option<Rect> {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(self.size[0] as f32, self.size[1] as f32))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.time += 0.25;
        let mut card = None;
        let output = self.ctx.run_ui(raw, |ui| card = toast::show(ui.ctx(), shown));
        let (device, queue) = (&gpu.device, &gpu.queue);
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: self.target.size(), pixels_per_point: output.pixels_per_point };
        let mut textures = output.textures_delta;
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui.update_texture(device, queue, id, delta);
            }
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("toast") });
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
        // SwiftShader's workers must be done before the process ends (exiting while they still
        // run the last frame crashes in them)
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        for id in textures.free.drain() {
            self.egui.free_texture(&id);
        }
        card
    }

    /// Four quiet frames (the hover's 150 ms over), then the picture.
    fn settle(&mut self, gpu: &Gpu, shown: Shown<'_>) -> Image {
        for _ in 0..4 {
            self.frame(gpu, Vec::new(), shown);
        }
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        self.target.read(gpu).expect("read back")
    }

    /// A click at `at` (moved there first), over two frames.
    fn click(&mut self, gpu: &Gpu, at: Pos2, shown: Shown<'_>) {
        let press = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
        self.frame(gpu, vec![Event::PointerMoved(at), press(true)], shown);
        self.frame(gpu, vec![press(false)], shown);
    }
}

fn desktop(version: Option<&str>) -> Shown<'_> {
    Shown { version, android: false, dialog_open: false, dev_open: false }
}

fn rgb(image: &Image, x: u32, y: u32) -> [u8; 3] {
    let [r, g, b, _] = pixel(image, x, y);
    [r, g, b]
}

/// The pixels in `x0..x1 × y0..y1` that `keep` keeps.
fn count(image: &Image, (x0, x1): (u32, u32), (y0, y1): (u32, u32), keep: impl Fn([u8; 3]) -> bool) -> usize {
    (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| keep(rgb(image, x, y))).count()
}

/// The accent's pixels in `card`, right of its icon: the primary button's fill, and its middle.
fn button(image: &Image, card: Rect) -> (usize, Pos2) {
    let (x0, x1, y0, y1) = (card.left() as u32 + 40, card.right() as u32, card.top() as u32, card.bottom() as u32);
    let pixels: Vec<(u32, u32)> = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| rgb(image, x, y) == AMBER).collect();
    assert!(!pixels.is_empty(), "the primary button in {card:?}");
    let (xs, ys) = (pixels.iter().map(|p| p.0), pixels.iter().map(|p| p.1));
    let (left, right, top, bottom) = (xs.clone().min().unwrap(), xs.max().unwrap(), ys.clone().min().unwrap(), ys.max().unwrap());
    (pixels.len(), Pos2::new((left + right) as f32 / 2.0, (top + bottom) as f32 / 2.0))
}

/// An updater that answers what it is handed, or never.
struct Canned(Option<Result<(), String>>);

impl Updater for Canned {
    fn restart_to_update(&mut self) -> Answer<Result<(), String>> {
        let (tx, rx) = mpsc::channel();
        if let Some(answer) = self.0.take() {
            tx.send(answer).unwrap();
        } else {
            // never answers while the test runs
            std::mem::forget(tx);
        }
        rx.into()
    }
}

/// The plain offer at 1440 × 900 and its button under the pointer.
#[test]
fn the_toast() {
    let Some(gpu) = gpu() else { return };
    let mut c = Canvas::new(&gpu, DESKTOP);
    let shown = desktop(Some(VERSION));
    let image = c.settle(&gpu, shown);
    save(&image, "u20-toast.png");
    let card = c.frame(&gpu, Vec::new(), shown).expect("shown");
    // at the window's bottom left, the map round it
    assert!(card.left() < 40.0 && card.bottom() < 900.0 && card.bottom() > 800.0 && card.right() < 720.0, "{card:?}");
    assert_eq!(rgb(&image, card.right() as u32 + 4, card.center().y as u32), INK, "right of the card");
    // the primary button filled with the accent
    let (fill, middle) = button(&image, card);
    assert!(fill > 500, "the button's fill: {fill} px");
    // the icon's stroke in the accent at the card's left
    let (left, top, bottom) = (card.left() as u32, card.top() as u32, card.bottom() as u32);
    let icon = count(&image, (left, left + 40), (top, bottom), |[r, g, b]| b > 150 && b > r + 60 && g > r);
    assert!(icon > 20, "the RefreshCw icon in --amber: {icon} px");
    // the close button's X at its right
    let right = card.right() as u32;
    let x = count(&image, (right - 40, right), (top, bottom), |p| p[0] > 120);
    assert!(x > 15, "the X drawn: {x} px");

    // under the pointer the button lightens
    c.frame(&gpu, vec![Event::PointerMoved(middle)], shown);
    let image = c.settle(&gpu, shown);
    save(&image, "u20-toast-hover.png");
    let hovered = rgb(&image, middle.x as u32, middle.y as u32 - 10);
    assert!(hovered != AMBER && hovered[2] >= AMBER[2], "lighter: {hovered:?}");
}

/// Restart, its failure and Later.
#[test]
fn restart_and_its_failure() {
    let Some(gpu) = gpu() else { return };
    let mut c = Canvas::new(&gpu, DESKTOP);
    let shown = desktop(Some(VERSION));
    toast::install_updater(&c.ctx, Box::new(Canned(None)));
    let image = c.settle(&gpu, shown);
    let card = c.frame(&gpu, Vec::new(), shown).expect("shown");
    let (_, middle) = button(&image, card);
    c.click(&gpu, middle, shown);
    c.frame(&gpu, vec![Event::PointerGone], shown);
    let image = c.settle(&gpu, shown);
    save(&image, "u20-toast-restarting.png");
    {
        let t = toast::toast(&c.ctx);
        let t = t.lock().unwrap();
        assert!(t.restarting);
        assert_eq!(t.button_label(false), toast::RESTARTING);
    }
    // disabled: dimmed, no pixel of the full accent in it
    let card = c.frame(&gpu, Vec::new(), shown).expect("shown");
    let dimmed = rgb(&image, middle.x as u32, middle.y as u32 - 10);
    assert!(dimmed[2] < AMBER[2] && dimmed[2] > dimmed[0], "dimmed: {dimmed:?}");
    let (left, right, top, bottom) = (card.left() as u32 + 40, card.right() as u32, card.top() as u32, card.bottom() as u32);
    assert_eq!(count(&image, (left, right), (top, bottom), |p| p == AMBER), 0, "no full accent");
    // a click on the disabled button asks nothing more
    c.click(&gpu, middle, shown);

    // the failure: a fresh toast whose updater answers at once
    drop(c);
    let mut c = Canvas::new(&gpu, DESKTOP);
    toast::install_updater(&c.ctx, Box::new(Canned(Some(Err(ERROR.into())))));
    c.settle(&gpu, shown);
    let one_row = c.frame(&gpu, Vec::new(), shown).expect("shown");
    c.click(&gpu, middle, shown);
    c.frame(&gpu, vec![Event::PointerGone], shown);
    let image = c.settle(&gpu, shown);
    save(&image, "u20-toast-error.png");
    {
        let t = toast::toast(&c.ctx);
        let t = t.lock().unwrap();
        assert!(!t.restarting, "enabled again");
        assert_eq!(t.sub(false), "Couldn't install the update: the download's signature does not match.");
    }
    // the longer message: a taller card, the button still enabled
    let card = c.frame(&gpu, Vec::new(), shown).expect("shown");
    assert!(card.height() > one_row.height(), "{card:?} against {one_row:?}");
    let (fill, _) = button(&image, card);
    assert!(fill > 500, "enabled: {fill} px of the accent");

    // Later hides it for this version, and a newer one shows again
    c.click(&gpu, Pos2::new(card.right() - 14.0, card.center().y), shown);
    assert_eq!(c.frame(&gpu, Vec::new(), shown), None, "dismissed");
    assert!(c.frame(&gpu, Vec::new(), desktop(Some("0.4.1"))).is_some(), "a newer version shows it again");
}

/// Android's wording on a 390 × 844 phone.
#[test]
fn android_on_a_phone() {
    let Some(gpu) = gpu() else { return };
    let mut c = Canvas::new(&gpu, PHONE);
    let shown = Shown { android: true, ..desktop(Some(VERSION)) };
    let image = c.settle(&gpu, shown);
    save(&image, "u20-toast-android.png");
    // within the window, Download in the accent
    let card = c.frame(&gpu, Vec::new(), shown).expect("shown");
    assert!(card.left() >= 0.0 && card.right() <= 390.0 && card.bottom() < 844.0, "{card:?}");
    let (fill, _) = button(&image, card);
    assert!(fill > 300, "Download: {fill} px of the accent");
    let t = toast::toast(&c.ctx);
    let mut t = t.lock().unwrap();
    assert_eq!((t.button_label(true), t.sub(true)), (toast::DOWNLOAD, toast::SUB_ANDROID));
    t.restart(true);
    assert!(!t.restarting, "Android's button stays enabled");
}

/// Through the window's engine: the toast over the bottom of the sidebar's column (the filter panel
/// open), still on top after the sidebar is clicked; under the keys dialog's backdrop while it is
/// open.
#[test]
fn the_toast_through_the_window() {
    let Some(gpu) = gpu() else { return };
    let now = common::NOW_MS;
    let mut state = AppState::new(Startup { basemap: Some(Basemap::Dark), ..Default::default() }, None, None, None, ViewState::INITIAL, DESKTOP.map(f64::from));
    state.update_ready = Some(VERSION.into());
    // the filter panel open: the sidebar's column reaches 40 above the bottom, under the toast
    state.apply(Action::Open(Open::Filters, true), now);
    let mut engine = Engine::new(&gpu, FORMAT, state);
    engine.map.set_tiles(io::offline(), None);
    engine.shell = true;
    let target = Offscreen::new(&gpu, DESKTOP);
    let mut egui_s = 0.0;
    let mut frame = |engine: &mut Engine, events: Vec<Event>, t: f64| {
        let mut input = RawInput {
            time: Some(egui_s),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(DESKTOP[0] as f32, DESKTOP[1] as f32))),
            events,
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
        egui_s += 0.25;
        engine.frame(&gpu, target.view(), DESKTOP, 1.0, input, now + t);
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    };
    for t in 0..4 {
        frame(&mut engine, Vec::new(), f64::from(t) * 100.0);
    }
    let image = target.read(&gpu).expect("read back");
    assert_ne!(rgb(&image, 24, 790), INK, "the sidebar's column behind the toast");
    let accent = |image: &Image| count(image, (16, 600), (700, 900), |p| p == AMBER);
    let before = accent(&image);
    assert!(before > 500, "the toast's button: {before} px");
    // a click on the sidebar's card (which comes to the top of its layer)
    let at = Pos2::new(200.0, 60.0);
    let press = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
    frame(&mut engine, vec![Event::PointerMoved(at), press(true)], 500.0);
    frame(&mut engine, vec![press(false)], 600.0);
    for t in 0..3 {
        frame(&mut engine, Vec::new(), 700.0 + f64::from(t) * 100.0);
    }
    let image = target.read(&gpu).expect("read back");
    save(&image, "u20-toast-window.png");
    assert_eq!(accent(&image), before, "the toast still over the sidebar");

    // the keys dialog: the toast under its backdrop, dimmed
    engine.state.apply(Action::Open(Open::Keys, true), now + 1000.0);
    for t in 0..4 {
        frame(&mut engine, Vec::new(), 1100.0 + f64::from(t) * 100.0);
    }
    let image = target.read(&gpu).expect("read back");
    assert_eq!(accent(&image), 0, "the button dimmed under the backdrop");
}
