//! Item U2's acceptance (plan stage 7; doc 06 §26): the icon sheet drawn by egui through
//! `ui::icons`, as a window frame draws the UI, on SwiftShader.
//!
//! - every icon of doc 06 §26 has ink at 14, 16, 18 and 20 px, at scale 1 and 2;
//! - stroke 2.5 covers more ink than 1.75 (and 2 lies between), icon by icon and size by size;
//! - each icon stays in its cell, and the rasterised icons are cached.
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes. Shots go to `target/shots/u2-*.png`.

use crate::common;

use common::shots::{Rect, area, gpu, save};
use egui::{Color32, CornerRadius, Pos2, RawInput, Vec2};
use rustradar_app::ui::icons::{self, Icon, STROKE_BOLD, STROKE_REGULAR, STROKE_THIN};
use rustradar_app::ui::theme;
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};

/// The canvas, points.
const SIZE: [u32; 2] = [1440, 900];

/// egui alone onto a target cleared to `--ink`, as the window's UI pass draws it.
struct Canvas {
    ctx: egui::Context,
    egui: egui_wgpu::Renderer,
    target: Offscreen,
    scale: f32,
}

impl Canvas {
    fn new(gpu: &Gpu, scale: f32) -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let egui = egui_wgpu::Renderer::new(&gpu.device, FORMAT, egui_wgpu::RendererOptions::default());
        let size = SIZE.map(|n| (n as f32 * scale) as u32);
        Canvas { ctx, egui, target: Offscreen::new(gpu, size), scale }
    }

    /// A frame at egui time `time` with `draw` as the UI.
    fn frame(&mut self, gpu: &Gpu, time: f64, draw: impl FnMut(&mut egui::Ui)) {
        let mut raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            time: Some(time),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.scale);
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
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("icon sheet") });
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

    /// `rect` (points) as the pixels it covers.
    fn px(&self, rect: egui::Rect) -> Rect {
        let s = self.scale;
        Rect { x0: (rect.min.x * s).floor() as u32, y0: (rect.min.y * s).floor() as u32, x1: (rect.max.x * s).ceil() as u32, y1: (rect.max.y * s).ceil() as u32 }
    }
}

fn rgba(c: Color32) -> [u8; 4] {
    [c.r(), c.g(), c.b(), 255]
}

/// The sizes the acceptance asks for, and the strokes in use.
const SIZES: [f32; 4] = [14.0, 16.0, 18.0, 20.0];
const STROKES: [f32; 3] = [STROKE_THIN, STROKE_REGULAR, STROKE_BOLD];
/// The sheet's cell pitch, points.
const PITCH: f32 = 34.0;
/// The sheet's corner, points.
const ORIGIN: Pos2 = Pos2::new(40.0, 40.0);

/// The sheet: a `.surface` card, a column per icon, a row per (stroke, size), each icon centred in
/// its cell in `--text-2`; under it the rotated uses (the 45° progress plane, the compass at 30°,
/// the spinner at 120.5°). Returns each cell's rect by (icon, stroke, size).
fn sheet(ui: &mut egui::Ui) -> Vec<(Icon, f32, f32, egui::Rect)> {
    let painter = ui.painter();
    let rows = (STROKES.len() * SIZES.len()) as f32;
    let card = egui::Rect::from_min_size(ORIGIN - Vec2::splat(16.0), Vec2::new(Icon::ALL.len() as f32 * PITCH + 32.0, (rows + 1.0) * PITCH + 32.0));
    painter.rect(card, CornerRadius::same(theme::RADIUS), theme::SURFACE, egui::Stroke::new(1.0, theme::LINE), egui::StrokeKind::Inside);
    let mut cells = Vec::new();
    for (row, (stroke, size)) in STROKES.iter().flat_map(|&s| SIZES.iter().map(move |&z| (s, z))).enumerate() {
        for (column, icon) in Icon::ALL.into_iter().enumerate() {
            let cell = egui::Rect::from_min_size(ORIGIN + Vec2::new(column as f32 * PITCH, row as f32 * PITCH), Vec2::splat(PITCH));
            icons::paint(painter, cell, icon.at(size, stroke), theme::TEXT_2);
            cells.push((icon, stroke, size, cell));
        }
    }
    let y = ORIGIN.y + rows * PITCH;
    for (i, (spec, color)) in [
        (Icon::Plane.at(14.0, STROKE_REGULAR).rotated(45f32.to_radians()), theme::AMBER),
        (Icon::Navigation2.at(18.0, STROKE_THIN).rotated(-30f32.to_radians()), theme::AMBER),
        (Icon::LoaderCircle.at(14.0, STROKE_REGULAR).rotated(120.5f32.to_radians()), theme::TEXT_2),
        (Icon::ChevronRight.at(14.0, STROKE_REGULAR).rotated(90f32.to_radians()), theme::TEXT_2),
        (Icon::Check.at(12.0, STROKE_BOLD), theme::AMBER),
        (Icon::ArrowRight.at(11.0, STROKE_REGULAR), theme::TEXT_3),
        (Icon::Eye.at(13.0, STROKE_THIN), theme::TEXT_3),
        (Icon::Plane.at(15.0, STROKE_THIN), theme::AMBER_INK),
    ]
    .into_iter()
    .enumerate()
    {
        let cell = egui::Rect::from_min_size(Pos2::new(ORIGIN.x + i as f32 * PITCH, y), Vec2::splat(PITCH));
        if color == theme::AMBER_INK {
            painter.rect_filled(cell.shrink(4.0), CornerRadius::same(theme::RADIUS), theme::AMBER);
        }
        icons::paint(painter, cell, spec, color);
    }
    cells
}

/// Ink (pixels of full `--text-2` over `--surface`) in each cell.
fn inks(canvas: &Canvas, image: &Image, cells: &[(Icon, f32, f32, egui::Rect)]) -> Vec<(Icon, f32, f32, f64)> {
    cells.iter().map(|&(icon, stroke, size, cell)| (icon, stroke, size, area(image, canvas.px(cell), rgba(theme::SURFACE), rgba(theme::TEXT_2)))).collect()
}

fn check_sheet(canvas: &Canvas, image: &Image, cells: &[(Icon, f32, f32, egui::Rect)]) {
    let inks = inks(canvas, image, cells);
    let ink = |icon: Icon, stroke: f32, size: f32| inks.iter().find(|i| (i.0, i.1, i.2) == (icon, stroke, size)).expect("a cell").3;
    let scale = f64::from(canvas.scale);
    for icon in Icon::ALL {
        for size in SIZES {
            let (thin, regular, bold) = (ink(icon, STROKE_THIN, size), ink(icon, STROKE_REGULAR, size), ink(icon, STROKE_BOLD, size));
            // the least inky icon (`minus`: one 14-unit line) holds 14 × 1.75 units² of ink
            let least = 14.0 * 1.75 * (f64::from(size) * scale / 24.0).powi(2) * 0.8;
            assert!(thin > least, "×{scale}: {icon:?} at {size} px has {thin:.1} px of ink");
            assert!(thin < regular && regular < bold, "×{scale}: {icon:?} at {size} px: ink {thin:.1}, {regular:.1}, {bold:.1} at 1.75, 2, 2.5");
            // ink grows about as the stroke (2.5 / 1.75 = 1.43) where lines dominate
            assert!(bold / thin > 1.2 && bold / thin < 1.6, "×{scale}: {icon:?} at {size} px: 2.5 against 1.75 is {:.2}", bold / thin);
        }
    }
    // a cell holds nothing but its icon: the corners of each cell stay --surface
    for &(icon, stroke, size, cell) in cells {
        let r = canvas.px(cell);
        for (x, y) in [(r.x0, r.y0), (r.x1 - 1, r.y0), (r.x0, r.y1 - 1), (r.x1 - 1, r.y1 - 1)] {
            assert_eq!(image.pixel(x, y), rgba(theme::SURFACE), "×{scale}: {icon:?} {size}/{stroke}: corner ({x}, {y})");
        }
    }
}

#[test]
fn the_icon_sheet() {
    let Some(gpu) = gpu() else { return };
    for scale in [1.0, 2.0] {
        let mut canvas = Canvas::new(&gpu, scale);
        let mut cells = Vec::new();
        canvas.frame(&gpu, 0.0, |ui| cells = sheet(ui));
        let image = canvas.read(&gpu);
        save(&image, &format!("u2-icon-sheet-x{scale}.png"));
        check_sheet(&canvas, &image, &cells);
        // every (icon, size, stroke) is one texture, the rotated uses four more (the chevron's
        // 90° and the arrow, eye, check and plane uses are at sizes of their own)
        assert_eq!(icons::cached(&canvas.ctx), Icon::ALL.len() * SIZES.len() * STROKES.len() + 8);
        // drawn again: nothing new is rasterised
        canvas.frame(&gpu, 1.0, |ui| cells = sheet(ui));
        assert_eq!(icons::cached(&canvas.ctx), Icon::ALL.len() * SIZES.len() * STROKES.len() + 8);
        assert_eq!(canvas.read(&gpu).rgba, image.rgba, "×{scale}: the same picture from the cache");
    }
}
