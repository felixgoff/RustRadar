//! Item U12's acceptance (plan stage 7; doc 06 §9, §10): the altitude chart and its export menu,
//! drawn from fixture trails in a 360 px panel (the flight panel's tab panel: 16 px padding, 328 px
//! of chart) at left 20, top 20 of a 400 × 440 canvas, and the four export formats written to a
//! folder.
//!
//! The GPU test draws the chart (`target/shots/u12-chart-*.png`) and checks what is drawn: the
//! end label over the last point while live, none near the ground or once ended, the message
//! when there is no trail. The rest drive the chart and the export menu through egui alone: the
//! point read by the pointer and the keys, the table, the menu's keys, the files written.
//!
//! The GPU test needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without
//! one it prints `skipped: …` and passes.

use crate::common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use common::shots::{Rect as Px, bounds, gpu, save};
use egui::{Area, Event, Frame, Id, Key, Modifiers, Order, PointerButton, Pos2, RawInput, Rect, Vec2};
use rustradar_app::state::aircraft::Answer;
use rustradar_app::ui::chart::{self, Chart, Placed};
use rustradar_app::ui::export_menu::{self, ExportFeeds};
use rustradar_app::ui::{anim, theme};
use rustradar_core::export::{EXPORT_FORMATS, ExportFormat, ExportMeta, export_path};
use rustradar_core::model::TrailPoint;
use rustradar_core::time::Clocks;
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};

/// The canvas, CSS px at scale 1.
const SIZE: [u32; 2] = [400, 440];
/// The panel's border box: its left top, its content (360 × 400) and the tab panel's padding.
const PANEL: Pos2 = Pos2::new(20.0, 20.0);
const CONTENT: Vec2 = Vec2::new(360.0, 400.0);
const PAD: f32 = 16.0;
const STOCKHOLM: &str = "Europe/Stockholm";

// ------------------------------------------------------------------------------------------------
// fixture trails

fn pt(i: u64, timestamp: u64, altitude: i32, ground_speed: u32) -> TrailPoint {
    TrailPoint {
        timestamp,
        latitude: 59.65 - i as f32 * 0.034,
        longitude: 17.92 - i as f32 * 0.042,
        altitude,
        ground_speed,
        track: 214,
        ..Default::default()
    }
}

fn climb() -> Vec<TrailPoint> {
    (0..60).map(|i| pt(i, 1_782_034_980 + 52 * i, (1_400 * i as i32).min(36_000), (180 + 9 * i as u32).min(448))).collect()
}

fn descend() -> Vec<TrailPoint> {
    (0..45).map(|i| pt(i, 1_782_040_000 + 40 * i, 36_000 - 350 * i as i32, 450 - 5 * i as u32)).collect()
}

fn low() -> Vec<TrailPoint> {
    (0..45).map(|i| pt(i, 1_782_040_000 + 40 * i, 36_000 - 800 * i as i32, 450 - 5 * i as u32)).collect()
}

fn long() -> Vec<TrailPoint> {
    (0..300)
        .map(|i| {
            let alt = if i < 20 {
                1_900 * i as i32
            } else if i < 270 {
                38_000
            } else {
                38_000 - 1_250 * (i as i32 - 270)
            };
            pt(i, 1_782_000_000 + 60 * i, alt, 470)
        })
        .collect()
}

fn meta() -> ExportMeta {
    ExportMeta {
        callsign: "SAS1417".into(),
        flight_number: "SK1417".into(),
        registration: "SE-ROR".into(),
        aircraft_type: "A20N".into(),
        origin: "ARN".into(),
        destination: "CPH".into(),
    }
}

/// The props of a scenario.
#[derive(Clone)]
struct Props {
    trail: Vec<TrailPoint>,
    zone: Option<&'static str>,
    place: Option<&'static str>,
    ended: bool,
    meta: ExportMeta,
}

impl Props {
    fn new(trail: Vec<TrailPoint>) -> Props {
        Props { trail, zone: Some(STOCKHOLM), place: Some("ARN"), ended: false, meta: meta() }
    }
}

// ------------------------------------------------------------------------------------------------
// where the files go

/// Writes each file into `dir` as the backend does (`backend::export::save`), noting the names.
struct Downloads {
    dir: Option<PathBuf>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl ExportFeeds for Downloads {
    fn save(&mut self, file_name: &str, contents: String) -> Answer<Result<PathBuf, String>> {
        self.asked.lock().unwrap().push(file_name.to_owned());
        Answer::ready(rustradar_backend::export::save(self.dir.as_deref(), file_name, &contents))
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rustradar-u12-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ------------------------------------------------------------------------------------------------
// drawing

fn context() -> egui::Context {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    anim::set_reduced_motion(&ctx, true);
    ctx
}

/// One pass at egui time `time` with `events`: the export menu's Escape step first (as the
/// window's UI pass), then the panel with the chart. Where the chart put things, and what of the
/// input reached past it.
fn pass(ctx: &egui::Context, time: f64, props: &Props, events: Vec<Event>) -> (Placed, Vec<Event>, egui::FullOutput) {
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
        time: Some(time),
        events,
        ..Default::default()
    };
    let mut placed = None;
    let mut left = Vec::new();
    let output = ctx.run_ui(raw, |ui| {
        let ctx = ui.ctx().clone();
        export_menu::escape(&ctx);
        Area::new(Id::unique("panel")).order(Order::Middle).fixed_pos(PANEL).constrain(false).fade_in(false).show(&ctx, |ui| {
            theme::surface().show(ui, |ui| {
                ui.set_width(CONTENT.x);
                ui.set_min_height(CONTENT.y);
                // the panel's `overflow` cuts what hangs past its padding box
                ui.set_clip_rect(Rect::from_min_size(PANEL + Vec2::splat(1.0), CONTENT));
                Frame::NONE.inner_margin(PAD).show(ui, |ui| {
                    ui.set_width(CONTENT.x - 2.0 * PAD);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let chart = Chart { trail: &props.trail, time_zone: props.zone, place: props.place, ended: props.ended, export: Some(&props.meta) };
                    placed = Some(chart::chart(ui, Id::unique("chart"), &chart, &Clocks::default()));
                });
            });
        });
        left = ctx.input(|i| i.events.clone());
    });
    (placed.expect("the chart drawn"), left, output)
}

fn move_to(at: Pos2) -> Vec<Event> {
    vec![Event::PointerMoved(at)]
}

fn click(at: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(at),
        Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() },
        Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() },
    ]
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }
}

fn press(k: Key) -> Vec<Event> {
    vec![key(k, Modifiers::NONE)]
}

/// egui alone onto a target cleared to `--ink`.
struct Canvas {
    ctx: egui::Context,
    egui: egui_wgpu::Renderer,
    target: Offscreen,
}

impl Canvas {
    fn new(gpu: &Gpu) -> Self {
        let egui = egui_wgpu::Renderer::new(&gpu.device, FORMAT, egui_wgpu::RendererOptions::default());
        Canvas { ctx: context(), egui, target: Offscreen::new(gpu, SIZE) }
    }

    fn frame(&mut self, gpu: &Gpu, time: f64, props: &Props, events: Vec<Event>) -> Placed {
        let (placed, _, output) = pass(&self.ctx, time, props, events);
        let (device, queue) = (&gpu.device, &gpu.queue);
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: self.target.size(), pixels_per_point: output.pixels_per_point };
        let mut textures = output.textures_delta;
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui.update_texture(device, queue, id, delta);
            }
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("altitude chart") });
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
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        placed
    }

    fn read(&self, gpu: &Gpu) -> Image {
        self.target.read(gpu).expect("read back")
    }
}

/// Draws `props` for a second of egui time: the picture and where the chart put things.
fn shot(gpu: &Gpu, props: &Props) -> (Image, Placed) {
    let mut canvas = Canvas::new(gpu);
    canvas.frame(gpu, 0.0, props, Vec::new());
    canvas.frame(gpu, 0.5, props, Vec::new());
    let placed = canvas.frame(gpu, 1.0, props, Vec::new());
    (canvas.read(gpu), placed)
}

// ------------------------------------------------------------------------------------------------
// checks

/// `r`'s pixels.
fn px(r: Rect) -> Px {
    Px { x0: r.left() as u32, y0: r.top() as u32, x1: r.right().ceil() as u32, y1: r.bottom().ceil() as u32 }
}

/// Whether there is ink of text in `c` (within 24) inside `r`.
fn ink(image: &Image, r: Rect, c: egui::Color32) -> bool {
    bounds(image, px(r), |p| (0..3).all(|i| p[i].abs_diff([c.r(), c.g(), c.b()][i]) <= 24)).is_some()
}

#[test]
fn the_end_label_and_the_message() {
    let Some(gpu) = gpu() else { return };
    // climbing, then level: the end label `36,000 ft` in --text-2 in the plot
    let (image, placed) = shot(&gpu, &Props::new(climb()));
    save(&image, "u12-chart-climb.png");
    assert!(placed.zone.is_some() && placed.export.is_some() && placed.toggle.is_some());
    assert!(ink(&image, placed.plot.expect("the plot"), theme::TEXT_2), "the end label");
    // descending with room under the dot: a label too
    let (image, placed) = shot(&gpu, &Props::new(descend()));
    save(&image, "u12-chart-descend.png");
    assert!(ink(&image, placed.plot.unwrap(), theme::TEXT_2), "the end label under the dot");
    // near the ground: none
    let (image, placed) = shot(&gpu, &Props::new(low()));
    save(&image, "u12-chart-low.png");
    assert!(!ink(&image, placed.plot.unwrap(), theme::TEXT_2), "no end label");
    let (image, _) = shot(&gpu, &Props::new(long()));
    save(&image, "u12-chart-long.png");
    // ended: the label dimmed, no longer --text-2
    let props = Props { zone: None, place: None, ended: true, ..Props::new(climb()) };
    let (image, placed) = shot(&gpu, &props);
    save(&image, "u12-chart-ended.png");
    assert!(!ink(&image, placed.plot.unwrap(), theme::TEXT_2), "the end label dimmed");
    // no trail: no plot, no tools, the message under the header
    let (image, placed) = shot(&gpu, &Props::new(Vec::new()));
    save(&image, "u12-chart-empty.png");
    assert!(placed.plot.is_none() && placed.zone.is_none() && placed.export.is_none());
    let below = Rect::from_min_max(Pos2::new(placed.rect.left(), placed.header.bottom()), placed.rect.max);
    assert!(ink(&image, below, theme::TEXT_3), "the message");
}

// ------------------------------------------------------------------------------------------------
// behaviour, through egui alone

/// [`pass`] without a picture: the textures egui made are let go.
fn step(ctx: &egui::Context, time: f64, props: &Props, events: Vec<Event>) -> (Placed, Vec<Event>) {
    let (placed, left, mut output) = pass(ctx, time, props, events);
    output.textures_delta.clear();
    (placed, left)
}

/// A context with the chart drawn twice (an area is sized on its first pass), and `feeds`.
fn ready(props: &Props, feeds: Option<Box<dyn ExportFeeds>>) -> (egui::Context, Placed) {
    let ctx = context();
    if let Some(feeds) = feeds {
        export_menu::install_feeds(&ctx, feeds);
    }
    step(&ctx, 0.0, props, Vec::new());
    let (placed, _) = step(&ctx, 0.5, props, Vec::new());
    (ctx, placed)
}

fn open(ctx: &egui::Context) -> bool {
    export_menu::menu(ctx).lock().unwrap().open
}

fn focused(ctx: &egui::Context) -> Option<Id> {
    ctx.memory(|m| m.focused())
}

#[test]
fn the_pointer_reads_the_nearest_point_and_leaving_clears_it() {
    let props = Props::new(climb());
    let (ctx, placed) = ready(&props, None);
    let plot = placed.plot.unwrap();
    let (p, _) = step(&ctx, 1.0, &props, move_to(plot.min + Vec2::new(120.0, 60.0)));
    let tip = p.tip.expect("a point read");
    assert!((tip.left() - (plot.left() + 120.305 + 10.0)).abs() < 0.01, "the 16th point: {tip:?}");
    // resting, it stays
    let (p, _) = step(&ctx, 1.1, &props, Vec::new());
    assert!(p.tip.is_some());
    // leaving the plot clears it
    let (p, _) = step(&ctx, 1.2, &props, move_to(Pos2::new(200.0, 300.0)));
    assert!(p.tip.is_none());
    // the pointer's time is held to the span: left of the plot's margin reads the first point
    let (p, _) = step(&ctx, 1.3, &props, move_to(plot.min + Vec2::new(10.0, 60.0)));
    assert!((p.tip.unwrap().left() - (plot.left() + 46.0 + 10.0)).abs() < 0.01);
}

#[test]
fn the_plot_s_keys_step_through_the_points() {
    let props = Props::new(climb());
    let (ctx, placed) = ready(&props, None);
    let plot = placed.plot.unwrap();
    let x_of = |i: usize| plot.left() + 46.0 + i as f32 * 274.0 / 59.0;
    // Tab: the zone note is no stop; the toggle and the export, then the plot
    let mut t = 1.0;
    let mut reached = None;
    for _ in 0..4 {
        let (p, _) = step(&ctx, t, &props, press(Key::Tab));
        t += 0.1;
        if p.tip.is_some() {
            reached = Some(p);
            break;
        }
    }
    let p = reached.expect("the plot takes the keyboard");
    // focus reads the last point (flipped: past the middle)
    assert!((p.tip.unwrap().right() - (x_of(59) - 10.0)).abs() < 0.05);
    let (p, _) = step(&ctx, t, &props, press(Key::ArrowLeft));
    assert!((p.tip.unwrap().right() - (x_of(58) - 10.0)).abs() < 0.05);
    // Shift: a tenth of the points
    let (p, _) = step(&ctx, t + 0.1, &props, vec![key(Key::ArrowLeft, Modifiers::SHIFT)]);
    assert!((p.tip.unwrap().right() - (x_of(52) - 10.0)).abs() < 0.05);
    let (p, left) = step(&ctx, t + 0.2, &props, press(Key::Home));
    assert!((p.tip.unwrap().left() - (x_of(0) + 10.0)).abs() < 0.05);
    assert!(left.is_empty(), "the keys go no further: {left:?}");
    let (p, _) = step(&ctx, t + 0.3, &props, press(Key::End));
    assert!((p.tip.unwrap().right() - (x_of(59) - 10.0)).abs() < 0.05);
    // the keyboard leaving clears it
    let (p, _) = step(&ctx, t + 0.4, &props, press(Key::Tab));
    assert!(p.tip.is_none());
}

#[test]
fn the_toggle_shows_the_table_and_the_chart_starts_afresh_when_drawn_again() {
    let props = Props::new(climb());
    let (ctx, placed) = ready(&props, None);
    let (p, _) = step(&ctx, 1.0, &props, click(placed.toggle.unwrap().center()));
    assert!(p.table.is_some(), "the click's pass draws the table");
    let (p, _) = step(&ctx, 1.1, &props, Vec::new());
    assert!(p.table.is_some() && p.plot.is_none());
    // a pass without the chart (another tab, the panel closed): the table is forgotten
    let raw = RawInput { time: Some(1.2), ..Default::default() };
    let _ = ctx.run_ui(raw, |_| {});
    let (p, _) = step(&ctx, 1.3, &props, Vec::new());
    assert!(p.table.is_none() && p.plot.is_some());
}

#[test]
fn the_menu_opens_cycles_and_closes() {
    let props = Props::new(climb());
    let (ctx, placed) = ready(&props, None);
    let trigger = placed.export.unwrap().center();
    step(&ctx, 1.0, &props, click(trigger));
    assert!(open(&ctx));
    assert_eq!(focused(&ctx), Some(export_menu::trigger_id()), "the clicked button");
    // the first item takes the keyboard at the next pass
    step(&ctx, 1.1, &props, Vec::new());
    assert_eq!(focused(&ctx), Some(export_menu::item_id(0)));
    // Down, Down, Up: the second; Up twice wraps to the last
    for k in [Key::ArrowDown, Key::ArrowDown, Key::ArrowUp] {
        step(&ctx, 1.2, &props, press(k));
    }
    assert_eq!(focused(&ctx), Some(export_menu::item_id(1)));
    step(&ctx, 1.3, &props, press(Key::ArrowUp));
    let (_, left) = step(&ctx, 1.4, &props, press(Key::ArrowUp));
    assert_eq!(focused(&ctx), Some(export_menu::item_id(3)));
    assert!(left.is_empty(), "the arrows are the menu's");
    // Escape closes it, goes no further, and the trigger takes the keyboard
    let (_, left) = step(&ctx, 1.5, &props, press(Key::Escape));
    assert!(!open(&ctx));
    assert!(left.is_empty(), "the page's Escape does not see it: {left:?}");
    assert_eq!(focused(&ctx), Some(export_menu::trigger_id()));
    // with the menu closed, Escape goes on to the page
    let (_, left) = step(&ctx, 1.6, &props, press(Key::Escape));
    assert!(matches!(left[..], [Event::Key { key: Key::Escape, .. }]), "{left:?}");
    // a click outside closes it; the trigger toggles it
    step(&ctx, 2.0, &props, click(trigger));
    assert!(open(&ctx));
    step(&ctx, 2.1, &props, click(Pos2::new(60.0, 300.0)));
    assert!(!open(&ctx));
    step(&ctx, 2.2, &props, click(trigger));
    step(&ctx, 2.3, &props, click(trigger));
    assert!(!open(&ctx), "the trigger again closes it");
    // the keyboard leaving it (Tab past the last item) closes it
    step(&ctx, 2.4, &props, click(trigger));
    step(&ctx, 2.5, &props, Vec::new());
    for _ in 0..3 {
        step(&ctx, 2.6, &props, press(Key::ArrowDown));
    }
    assert_eq!(focused(&ctx), Some(export_menu::item_id(3)));
    step(&ctx, 2.7, &props, press(Key::Tab));
    step(&ctx, 2.8, &props, Vec::new());
    assert!(!open(&ctx), "focus left the menu");
}

#[test]
fn nothing_to_export_and_without_a_backend() {
    // one position: drawable needs two, so neither the tools nor the trigger show
    let props = Props::new(climb().into_iter().take(1).collect());
    let (_, placed) = ready(&props, None);
    assert!(placed.export.is_none() && placed.plot.is_none());
    // two positions without a place: the trigger enabled; without a backend the save fails
    let mut props = Props::new(climb());
    for p in &mut props.trail[2..] {
        p.latitude = f32::NAN;
    }
    let ctx = context();
    step(&ctx, 0.0, &props, Vec::new());
    let (placed, _) = step(&ctx, 0.5, &props, Vec::new());
    step(&ctx, 1.0, &props, click(placed.export.unwrap().center()));
    let (p, _) = step(&ctx, 1.1, &props, Vec::new());
    assert!(open(&ctx));
    step(&ctx, 1.2, &props, press(Key::Enter));
    assert!(export_menu::menu(&ctx).lock().unwrap().busy, "Saving…");
    step(&ctx, 1.3, &props, Vec::new());
    let menu = export_menu::menu(&ctx);
    let m = menu.lock().unwrap();
    assert!(!m.busy && !m.open);
    assert_eq!(m.label(), export_menu::NOT_SAVED);
    assert_eq!(m.status.as_ref().map(|s| s.text.as_str()), Some("Couldn't save the path: Not available: the app's backend didn't start."));
    assert_eq!(m.title(2), "Couldn't save the path: Not available: the app's backend didn't start.");
    let _ = p;
}

#[test]
fn export_writes_the_four_formats_to_downloads() {
    let dir = temp_dir("formats");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let props = Props::new(climb());
    let (ctx, placed) = ready(&props, Some(Box::new(Downloads { dir: Some(dir.clone()), asked: asked.clone() })));
    let trigger = placed.export.unwrap().center();
    let mut t = 1.0;
    for (n, f) in EXPORT_FORMATS.iter().enumerate() {
        // open, the item's place (the menu under the trigger's block), chosen
        step(&ctx, t, &props, click(trigger));
        step(&ctx, t + 0.01, &props, Vec::new());
        for _ in 0..n {
            step(&ctx, t + 0.02, &props, press(Key::ArrowDown));
        }
        step(&ctx, t + 0.03, &props, press(Key::Enter));
        let (p, _) = step(&ctx, t + 0.04, &props, Vec::new());
        let file = dir.join(format!("SAS1417 ARN-CPH 2026-06-21.{}", f.format.as_str()));
        let written = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        assert_eq!(written, export_path(&props.trail, &props.meta, f.format), "{:?}", f.format);
        let m = export_menu::menu(&ctx);
        let m = m.lock().unwrap();
        assert_eq!(m.status.as_ref().map(|s| s.text.clone()), Some(format!("Saved SAS1417 ARN-CPH 2026-06-21.{}", f.format.as_str())));
        assert!(!m.open && !m.busy && m.label() == export_menu::SAVED, "{m:?}");
        drop(m);
        assert_eq!(focused(&ctx), Some(export_menu::trigger_id()), "the trigger takes the keyboard back");
        let _ = p;
        t += 1.0;
    }
    assert_eq!(asked.lock().unwrap().len(), 4);
    // a name taken is numbered, as the backend does
    step(&ctx, t, &props, click(trigger));
    step(&ctx, t + 0.01, &props, Vec::new());
    step(&ctx, t + 0.02, &props, press(Key::Enter));
    step(&ctx, t + 0.03, &props, Vec::new());
    assert!(dir.join("SAS1417 ARN-CPH 2026-06-21 (2).kml").exists());
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names.len(), 5, "{names:?}");
    // `Saved` for 5 s, then `Export` again
    let label = |ctx: &egui::Context| export_menu::menu(ctx).lock().unwrap().label();
    step(&ctx, t + 0.03 + 4.9, &props, Vec::new());
    assert_eq!(label(&ctx), export_menu::SAVED);
    step(&ctx, t + 0.03 + 5.01, &props, Vec::new());
    assert_eq!(label(&ctx), export_menu::EXPORT);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = ExportFormat::Kml;
}
