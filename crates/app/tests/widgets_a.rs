//! Item U3's acceptance (plan stage 7; doc 06 §1.4, §2.8): the widget gallery drawn by egui
//! through `ui::widgets`, as a window frame draws the UI, on SwiftShader.
//!
//! - each widget shows its state: hovered, pressed, primary, disabled (dimmed), a count pill with
//!   its number, badges and alerts in their tones, a spinner that turns clockwise, a live dot that
//!   pulses and an ended one that is hollow (`target/shots/u3-widget-gallery.png`).
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

use crate::common;

use common::shots::{Rect, bounds, gpu, pixel, save};
use egui::{Align, Color32, Event, Layout, Pos2, RawInput, Sense, UiBuilder, Vec2};
use rustradar_app::ui::icons::{self, Icon};
use rustradar_app::ui::text;
use rustradar_app::ui::theme;
use rustradar_app::ui::widgets::alert::Alert;
use rustradar_app::ui::widgets::badge::{Badge, Tone};
use rustradar_app::ui::widgets::button::{self, Button};
use rustradar_app::ui::widgets::icon_button::IconButton;
use rustradar_app::ui::widgets::live_dot::LiveDot;
use rustradar_app::ui::widgets::skeleton::Skeleton;
use rustradar_app::ui::widgets::{spinner, tooltip};
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};

/// The canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];

/// The frames' times: the last at 2.8 s, a whole number of skeleton cycles (1.4 s).
const TIMES: [f64; 3] = [0.0, 1.0, 2.8];

/// egui alone onto a target cleared to `--ink`, as the window's UI pass draws it (U1's canvas).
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

    /// A frame at egui time `time` with the pointer at `pointer` and `draw` as the UI.
    fn frame(&mut self, gpu: &Gpu, time: f64, pointer: Option<Pos2>, draw: impl FnMut(&mut egui::Ui)) {
        let raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            time: Some(time),
            events: pointer.map(Event::PointerMoved).into_iter().collect(),
            ..Default::default()
        };
        let output = self.ctx.run_ui(raw, draw);
        let (device, queue) = (&gpu.device, &gpu.queue);
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: self.target.size(), pixels_per_point: output.pixels_per_point };
        let mut textures = output.textures_delta;
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui.update_texture(device, queue, id, delta);
            }
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("widgets") });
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
    }

    fn read(&self, gpu: &Gpu) -> Image {
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        self.target.read(gpu).expect("read back")
    }
}

/// Runs `add` in a child of `ui` whose top left corner is `at` (a left-to-right row).
fn at<R>(ui: &mut egui::Ui, at: Pos2, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let max = egui::Rect::from_min_size(at, Vec2::new(SIZE[0] as f32 - at.x, SIZE[1] as f32 - at.y));
    ui.scope_builder(UiBuilder::new().max_rect(max).layout(Layout::left_to_right(Align::Min)), |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(theme::SPACE_3, theme::SPACE_3);
        add(ui)
    })
    .inner
}

/// A `.surface` card from `min` to `max`.
fn card(ui: &egui::Ui, min: Pos2, max: Pos2) {
    let rect = egui::Rect::from_min_max(min, max);
    ui.painter().rect(rect, theme::RADIUS, theme::SURFACE, egui::Stroke::new(1.0, theme::LINE), egui::StrokeKind::Inside);
}

/// A screen rectangle as the pixels it covers.
fn px(rect: egui::Rect) -> Rect {
    let x0 = rect.min.x.floor().max(0.0) as u32;
    let y0 = rect.min.y.floor().max(0.0) as u32;
    Rect { x0, y0, x1: rect.max.x.ceil() as u32, y1: rect.max.y.ceil() as u32 }
}

fn rgb(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

/// `top` (premultiplied) over the opaque `under`, as egui blends it, each channel ±0.5.
fn over(top: Color32, under: Color32) -> [f64; 3] {
    let a = f64::from(top.a()) / 255.0;
    [0, 1, 2].map(|i| f64::from(top.to_array()[i]) + f64::from(under.to_array()[i]) * (1.0 - a))
}

#[track_caller]
fn assert_near(p: [u8; 4], want: [f64; 3], tolerance: f64, what: &str) {
    for c in 0..3 {
        assert!((f64::from(p[c]) - want[c]).abs() <= tolerance, "{what}: {p:?} for {want:?}");
    }
}

fn lum(p: [u8; 4]) -> f64 {
    (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
}

/// Where the gallery put its parts.
#[derive(Debug, Clone)]
struct Gallery {
    card: egui::Rect,
    plain: egui::Rect,
    pressed: egui::Rect,
    hovered: egui::Rect,
    primary: egui::Rect,
    disabled: egui::Rect,
    icon_buttons: Vec<egui::Rect>,
    badges: Vec<(Tone, egui::Rect)>,
    spinners: Vec<(f32, egui::Rect)>,
    live: egui::Rect,
    ended: egui::Rect,
    error: egui::Rect,
    warn: egui::Rect,
}

impl Default for Gallery {
    fn default() -> Self {
        let n = egui::Rect::NOTHING;
        Gallery {
            card: n,
            plain: n,
            pressed: n,
            hovered: n,
            primary: n,
            disabled: n,
            icon_buttons: Vec::new(),
            badges: Vec::new(),
            spinners: Vec::new(),
            live: n,
            ended: n,
            error: n,
            warn: n,
        }
    }
}

/// The gallery: every widget of U3 in its states on a `.surface` card.
fn gallery(ui: &mut egui::Ui, g: &mut Gallery) {
    g.card = egui::Rect::from_min_max(Pos2::new(16.0, 16.0), Pos2::new(1100.0, 600.0));
    card(ui, g.card.min, g.card.max);
    let x = 40.0;
    // each button from a whole pixel, as the sidebar's layout puts them
    let mut left = x;
    let mut next = |ui: &mut egui::Ui, b: Button| {
        let rect = at(ui, Pos2::new(left, 40.0), |ui| b.show(ui).rect);
        left = rect.max.x.ceil() + theme::SPACE_3;
        rect
    };
    g.plain = next(ui, Button::text_only("Show all trains"));
    next(ui, Button::new().icon(button::icon(Icon::Funnel)).text("Filters"));
    g.pressed = next(ui, Button::new().icon(button::icon(Icon::Funnel)).text("Filters").count(3).pressed(true));
    g.hovered = next(ui, Button::new().icon(button::icon(Icon::RefreshCw)).text("Try again"));
    g.disabled = next(ui, Button::new().icon(button::icon(Icon::RefreshCw)).text("Retry now").enabled(false));
    next(ui, Button::new().icon(button::icon(Icon::LocateFixed)).compact().pressed(true).label("Follow"));
    next(ui, Button::new().text("Flightradar24").icon(button::icon(Icon::ExternalLink)));
    g.primary = next(ui, Button::new().spinner(spinner::SIZE).text("Save and sign in").primary());
    next(ui, Button::text_only("Restart").primary_hover(theme::AMBER_HOVER).enabled(false).dim_when_disabled(0.7));
    at(ui, Pos2::new(x, 96.0), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for b in [
            IconButton::of(Icon::Layers, 18.0, "Map layers"),
            IconButton::of(Icon::Settings, 18.0, "Settings").pressed(true),
            IconButton::of(Icon::KeyRound, 18.0, "API keys").icon_color(theme::LIVE),
            IconButton::of(Icon::Keyboard, 18.0, "Keyboard shortcuts"),
            IconButton::of(Icon::Plus, 18.0, "Zoom in").enabled(false),
            IconButton::new(Icon::Navigation2.at(18.0, icons::STROKE_THIN).rotated(-30f32.to_radians()), "Reset to north up").icon_color(theme::AMBER),
            IconButton::of(Icon::X, 18.0, "Close"),
        ] {
            g.icon_buttons.push(b.show(ui).rect);
        }
    });
    at(ui, Pos2::new(x, 148.0), |ui| {
        for (text, tone) in [("Filed flight plan", Tone::Good), ("Old position", Tone::Warn), ("Cancelled", Tone::Bad), ("Estimated", Tone::Neutral)] {
            g.badges.push((tone, Badge::new(text, tone).show(ui).rect));
        }
        Badge::new("Updated 3 min ago", Tone::Warn).size(theme::TEXT_SM).show(ui);
    });
    at(ui, Pos2::new(x, 186.0), |ui| {
        Skeleton::new(240.0, 12.0).show(ui);
        Skeleton::new(90.0, 12.0).show(ui);
        Skeleton::new(120.0, 64.0).show(ui);
    });
    at(ui, Pos2::new(x, 270.0), |ui| {
        // the spinner at four turns of its cycle, drawn as it is drawn at each
        for phase in [0.0f32, 0.25, 0.5, 0.75] {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            icons::paint(ui.painter(), rect, spinner::spec(spinner::SIZE, phase), theme::TEXT_2);
            g.spinners.push((phase, rect));
        }
        spinner::show(ui, spinner::SIZE, theme::TEXT_2);
        spinner::show(ui, spinner::SIZE_SMALL, theme::TEXT_3);
        ui.add_space(24.0);
        g.live = LiveDot::Live.show(ui).rect;
        text::label(ui, text::job("Live", &text::Style::ui(theme::TEXT_MD, 600, theme::LIVE)), Sense::hover());
        ui.add_space(24.0);
        g.ended = LiveDot::Ended.show(ui).rect;
        text::label(ui, text::job("Last seen 14:02 CEST", &text::Style::ui(theme::TEXT_MD, 400, theme::TEXT_2)), Sense::hover());
    });
    at(ui, Pos2::new(x, 320.0), |ui| {
        ui.set_width(286.0);
        g.error = Alert::error("Can't reach Flightradar24. Trying again in 12 s.")
            .detail("error sending request for url (https://data-cloud.flightradar24.com/zones/fcgi/feed.js)")
            .show_with(ui, |ui| {
                Button::new().icon(button::icon(Icon::RefreshCw)).text("Retry now").show(ui);
            })
            .rect;
    });
    at(ui, Pos2::new(x + 320.0, 320.0), |ui| {
        ui.set_width(286.0);
        g.warn = Alert::warn("Flightradar24 is limiting requests. Slowing down; next update in 21 s.").show(ui).rect;
    });
    at(ui, Pos2::new(x + 640.0, 320.0), |ui| {
        tooltip::frame().show(ui, |ui| text::label(ui, text::wrapped("Filters (F)", &tooltip::style(), tooltip::MAX_WIDTH), Sense::hover()));
    });
}

/// The bounds of the pixels in `rect` that differ from `under` by more than `by` (mean of the
/// channels).
fn ink_bounds(image: &Image, rect: Rect, under: [u8; 4], by: f64) -> Option<Rect> {
    bounds(image, rect, |p| (lum(p) - lum(under)).abs() > by)
}

/// The ink-weighted centre of the pixels in `rect` brighter than `under`.
fn ink_centre(image: &Image, rect: Rect, under: [u8; 4]) -> [f64; 2] {
    let (mut sx, mut sy, mut sw) = (0.0, 0.0, 0.0);
    for (x, y) in rect.pixels() {
        let w = (lum(pixel(image, x, y)) - lum(under)).max(0.0);
        sx += w * (f64::from(x) + 0.5);
        sy += w * (f64::from(y) + 0.5);
        sw += w;
    }
    [sx / sw, sy / sw]
}

#[test]
fn the_widget_gallery() {
    let Some(gpu) = gpu() else { return };
    let mut canvas = Canvas::new(&gpu);
    let mut g = Gallery::default();
    let mut pointer = None;
    for time in TIMES {
        g = Gallery::default();
        canvas.frame(&gpu, time, pointer, |ui| gallery(ui, &mut g));
        pointer = Some(g.hovered.center());
    }
    let image = canvas.read(&gpu);
    save(&image, "u3-widget-gallery.png");
    eprintln!("{g:?}");
    let surface = rgb(theme::SURFACE);

    // the pressed toggle: --amber-soft over --surface inside, its count pill's number drawn
    let pressed = px(g.pressed);
    let py = pressed.centre()[1] as u32;
    assert_near(pixel(&image, pressed.x0 + 3, py), over(theme::AMBER_SOFT, theme::SURFACE), 0.5, "pressed fill");
    let pill = Rect { x0: pressed.x1 - 13 - 18, y0: pressed.y0 + 7, x1: pressed.x1 - 13, y1: pressed.y1 - 7 };
    assert!(ink_bounds(&image, pill, rgb(theme::AMBER), 40.0).is_some(), "the pill's number");
    // not pressed: transparent
    let plain = px(g.plain);
    assert_eq!(pixel(&image, plain.x0 + 3, plain.centre()[1] as u32), surface, "transparent inside the border");

    // hovered (the pointer rests on it): --surface-hover inside
    let hovered = px(g.hovered);
    assert_eq!(pixel(&image, hovered.x0 + 3, hovered.centre()[1] as u32), rgb(theme::SURFACE_HOVER), "hover fill");
    // primary: --amber to its edge, white label
    let primary = px(g.primary);
    assert_eq!(pixel(&image, primary.x0, primary.centre()[1] as u32), rgb(theme::AMBER), "primary to its edge");
    assert_eq!(pixel(&image, primary.x0 + 3, primary.centre()[1] as u32), rgb(theme::AMBER));

    // icon buttons: transparent; pressed --amber-soft; disabled dimmed
    let ib = &g.icon_buttons;
    assert_eq!(pixel(&image, px(ib[0]).x0 + 2, px(ib[0]).y0 + 2), surface);
    assert_near(pixel(&image, px(ib[1]).x0 + 2, px(ib[1]).y0 + 2), over(theme::AMBER_SOFT, theme::SURFACE), 0.5, "pressed icon button");
    let brightest = |r: egui::Rect| px(r).pixels().map(|(x, y)| lum(pixel(&image, x, y))).fold(0.0, f64::max);
    let (normal, disabled) = (brightest(ib[0]), brightest(ib[4]));
    // --text-2 at full strength against --text-3 at half
    assert!(normal > 150.0 && disabled < 50.0 + (168.0 - 50.0) * 0.5 + 6.0, "{normal} {disabled}");
    let green = px(ib[2]).pixels().map(|(x, y)| pixel(&image, x, y)).filter(|p| p[1] > p[0] + 40).count();
    assert!(green > 20, "the signed-in key in --live: {green}");

    // badges: their tones' fills over --surface, their text drawn
    for (tone, rect) in &g.badges {
        let (fill, _) = tone.colors();
        let r = px(*rect);
        assert_near(pixel(&image, r.x0 + 2, r.centre()[1] as u32), over(fill, theme::SURFACE), 1.0, &format!("{tone:?} badge"));
        assert!(ink_bounds(&image, Rect { x0: r.x0 + 4, y0: r.y0 + 1, x1: r.x1 - 4, y1: r.y1 - 1 }, pixel(&image, r.x0 + 2, r.centre()[1] as u32), 30.0).is_some(), "{tone:?} text");
    }

    // the spinner turns clockwise: its ink's centre a quarter turn on at each step
    let angles: Vec<f64> = g
        .spinners
        .iter()
        .map(|(_, rect)| {
            let r = px(*rect);
            let c = ink_centre(&image, r, surface);
            let [ox, oy] = r.centre();
            (c[1] - oy).atan2(c[0] - ox).to_degrees()
        })
        .collect();
    eprintln!("spinner ink angles {angles:?}");
    for pair in angles.windows(2) {
        let turn = (pair[1] - pair[0]).rem_euclid(360.0);
        assert!((turn - 90.0).abs() < 6.0, "a quarter turn clockwise: {turn}");
    }

    // the live dot: --live inside, its pulse spilling past the 8 px; the ended dot hollow
    let live = px(g.live);
    let [lx, ly] = live.centre().map(|v| v as u32);
    assert_eq!(pixel(&image, lx, ly), rgb(theme::LIVE));
    let ring = pixel(&image, live.x1 + 1, ly);
    assert!(ring[1] > ring[0] + 10 && lum(ring) > lum(surface) + 5.0, "the pulse ring past the dot: {ring:?}");
    let ended = px(g.ended);
    let [ex, ey] = ended.centre().map(|v| v as u32);
    assert_eq!(pixel(&image, ex, ey), surface, "hollow");
    assert!(lum(pixel(&image, ended.x0, ey)) > lum(surface) + 30.0, "its ring");

    // the alerts: their fills, the icon in the tone's colour
    let error = px(g.error);
    assert_near(pixel(&image, error.x0 + 2, error.y0 + 2), over(theme::DANGER_SOFT, theme::SURFACE), 1.0, "error fill");
    let warn = px(g.warn);
    assert_near(pixel(&image, warn.x0 + 2, warn.y0 + 2), over(theme::WARN_SOFT, theme::SURFACE), 1.0, "warn fill");
    let red = Rect { x0: error.x0 + 12, y0: error.y0 + 12, x1: error.x0 + 29, y1: error.y0 + 30 }.pixels().filter(|&(x, y)| {
        let p = pixel(&image, x, y);
        p[0] > p[1] + 60
    });
    assert!(red.count() > 15, "the danger triangle");
}
