//! Item U4's acceptance (plan stage 7; doc 06 §6.1, §11, §11.1, §12.1–12.2, §7 item 6): the
//! second widget gallery drawn by egui through `ui::widgets`, as a window frame draws the UI, on
//! SwiftShader.
//!
//! - `the_widget_gallery`: segmented groups, toggle rows, chips, token inputs, tabs, text fields
//!   and both sliders in four `.surface` cards (an aircraft filter panel's body, a layers and
//!   settings popover, the train and ship filters, a detail panel's tabs and fields)
//!   (`target/shots/u4-widget-gallery.png`), each showing its state: a switch on or off, the
//!   chosen option filled (faded when disabled), chips on and off, the slider's span, the chosen
//!   tab underlined, a focused token input with its suggestions under it.
//! - `hover_states`: what the pointer resting on a chip, an option, a tab or a link changes.
//!
//! Needs a wgpu adapter (SwiftShader or lavapipe through `VK_ICD_FILENAMES`); without one it prints
//! `skipped: …` and passes.

use crate::common;

use common::shots::{Rect, bounds, gpu, pixel, save};
use egui::{Color32, CornerRadius, Id, Pos2, RawInput, Sense, Stroke, StrokeKind, Vec2};
use rustradar_app::ui::icons::{Icon, STROKE_THIN};
use rustradar_app::ui::text::{self, Style};
use rustradar_app::ui::theme;
use rustradar_app::ui::widgets::chips::{self, Chip, ChipOption, FilterChips, Kind};
use rustradar_app::ui::widgets::range_slider::{DualRange, Range};
use rustradar_app::ui::widgets::segmented::{Choice, Segmented};
use rustradar_app::ui::widgets::tabs::{Tab, Tabs};
use rustradar_app::ui::widgets::text_field::{self, TextField};
use rustradar_app::ui::widgets::toggle_row::ToggleRow;
use rustradar_app::ui::widgets::token_input::{self, Suggestion, TokenInput};
use rustradar_map::Gpu;
use rustradar_map::headless::{FORMAT, Image, Offscreen};

/// The canvas, CSS px, at scale 1.
const SIZE: [u32; 2] = [1440, 900];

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

    /// A frame at egui time `time` with `draw` as the UI.
    fn frame(&mut self, gpu: &Gpu, time: f64, draw: impl FnMut(&mut egui::Ui)) {
        self.frame_with(gpu, time, None, draw);
    }

    /// A frame at egui time `time` with the pointer at `pointer` and `draw` as the UI.
    fn frame_with(&mut self, gpu: &Gpu, time: f64, pointer: Option<Pos2>, draw: impl FnMut(&mut egui::Ui)) {
        let raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(SIZE[0] as f32, SIZE[1] as f32))),
            time: Some(time),
            events: pointer.map(egui::Event::PointerMoved).into_iter().collect(),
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

/// A `.surface` card at `pos`, `width` wide (border box), with `padding` and `gap` between its
/// parts (a flex column), holding `add`.
fn card<R>(ui: &mut egui::Ui, name: &str, pos: Pos2, width: f32, padding: f32, gap: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> (egui::Rect, R) {
    let shown = egui::Area::new(Id::NULL.with(name)).fixed_pos(pos).fade_in(false).show(ui.ctx(), |ui| {
        theme::surface()
            .inner_margin(padding)
            .show(ui, |ui| {
                ui.set_width(width - 2.0 * (padding + theme::BORDER));
                ui.spacing_mut().item_spacing = Vec2::new(0.0, gap);
                add(ui)
            })
            .inner
    });
    (shown.response.rect, shown.inner)
}

/// A filter group's label: 12 px at 600 in `--text-2`.
fn group_label(ui: &mut egui::Ui, label: &str) -> egui::Rect {
    text::label(ui, text::job(label, &Style::ui(theme::TEXT_SM, 600, theme::TEXT_2)), Sense::hover()).rect
}

/// A quiet line: 12 px `--text-3`, wrapped.
fn hint(ui: &mut egui::Ui, hint: &str) -> egui::Rect {
    let w = ui.available_width();
    text::label(ui, text::wrapped(hint, &Style::ui(theme::TEXT_SM, theme::WEIGHT_REGULAR, theme::TEXT_3), w), Sense::hover()).rect
}

/// Runs `add` with the vertical gap `gap` between its parts.
fn column<R>(ui: &mut egui::Ui, gap: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = gap;
        add(ui)
    })
    .inner
}

/// The airlines in the gallery's token input.
const AIRLINES: [(&str, &str, u32); 5] = [("DLH", "Lufthansa", 41), ("KLM", "KLM Royal Dutch Airlines", 33), ("RYR", "Ryanair", 30), ("BAW", "British Airways", 12), ("SAS", "Scandinavian Airlines System", 9)];

/// What the gallery puts where.
#[derive(Debug, Clone)]
struct Parts {
    cards: Vec<egui::Rect>,
    filter_field: egui::Rect,
    categories: Vec<egui::Rect>,
    dual: egui::Rect,
    airlines: egui::Rect,
    types: egui::Rect,
    basemap: egui::Rect,
    sky: egui::Rect,
    toggles: Vec<egui::Rect>,
    size: egui::Rect,
    range: egui::Rect,
    kind: egui::Rect,
    delayed: egui::Rect,
    motion: egui::Rect,
    sizes: egui::Rect,
    flight_tabs: egui::Rect,
    airport_tabs: egui::Rect,
    search: egui::Rect,
    filled: egui::Rect,
    password: egui::Rect,
    sort: egui::Rect,
}

impl Default for Parts {
    fn default() -> Self {
        let n = egui::Rect::NOTHING;
        Parts {
            cards: Vec::new(),
            filter_field: n,
            categories: Vec::new(),
            dual: n,
            airlines: n,
            types: n,
            basemap: n,
            sky: n,
            toggles: Vec::new(),
            size: n,
            range: n,
            kind: n,
            delayed: n,
            motion: n,
            sizes: n,
            flight_tabs: n,
            airport_tabs: n,
            search: n,
            filled: n,
            password: n,
            sort: n,
        }
    }
}

/// The values the gallery's widgets show.
struct Values {
    filter_text: String,
    low: f64,
    high: f64,
    airlines: Vec<String>,
    types: Vec<String>,
    basemap: u8,
    sky: u8,
    toggles: [bool; 4],
    size: u8,
    exaggeration: f64,
    kinds_hidden: Vec<u8>,
    operators_hidden: Vec<u8>,
    delayed: bool,
    motion: u8,
    sizes_hidden: Vec<u8>,
    flight_tab: u8,
    airport_tab: u8,
    search: String,
    filled: String,
    password: String,
    sort: u8,
}

impl Default for Values {
    fn default() -> Self {
        Values {
            filter_text: String::new(),
            low: 10_000.0,
            high: 30_000.0,
            airlines: vec!["BAW".into(), "SAS".into()],
            types: vec![],
            basemap: 0,
            sky: 1,
            toggles: [true, false, true, false],
            size: 1,
            exaggeration: 4.0,
            kinds_hidden: vec![2],
            operators_hidden: vec![],
            delayed: false,
            motion: 1,
            sizes_hidden: vec![],
            flight_tab: 1,
            airport_tab: 0,
            search: String::new(),
            filled: "LH400".into(),
            password: "hunter22".into(),
            sort: 0,
        }
    }
}

/// The gallery: the four cards (see the module docs).
fn gallery(ui: &mut egui::Ui, v: &mut Values, p: &mut Parts) {
    let (a, _) = card(ui, "a", Pos2::new(16.0, 16.0), 320.0, 16.0, 16.0, |ui| {
        column(ui, 4.0, |ui| {
            group_label(ui, "Callsign, flight or registration");
            p.filter_field = TextField::new("filter-text", &mut v.filter_text).placeholder("e.g. BAW, LH400, D-AIM").show(ui).frame;
        });
        column(ui, 0.0, |ui| {
            chips::legend(ui, Id::NULL.with("categories"), "Categories", &[("All", true), ("None", true)]);
            ui.add_space(chips::LEGEND_GAP);
            let on = [true, true, false, true, false, false, true, false, false, false, true, true];
            let names = ["Passenger", "Cargo", "Military and government", "Business jets", "General aviation", "Helicopters", "Lighter than air", "Gliders", "Drones", "Ground vehicles", "Other", "Uncategorised"];
            let list: Vec<Chip<'_>> = names.iter().zip(on).map(|(n, on)| Chip::new(Kind::Category, n, on)).collect();
            p.categories = chips::chips(ui, Id::NULL.with("category-chips"), &list, true).iter().map(|r| r.rect).collect();
        });
        column(ui, 0.0, |ui| {
            // FilterPanel's altitude legend: the label, and the value on its baseline at the right
            let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.8), Sense::hover());
            let label = ui.painter().layout_job(text::job("Altitude", &Style::ui(theme::TEXT_SM, 600, theme::TEXT_2)));
            ui.painter().galley(row.min, label, Color32::PLACEHOLDER);
            let value = ui.painter().layout_job(text::job("10,000 – 30,000 ft", &Style::data(theme::TEXT_SM, theme::WEIGHT_REGULAR, theme::TEXT_1)));
            ui.painter().galley(Pos2::new(row.right() - value.size().x, row.top()), value, Color32::PLACEHOLDER);
            ui.add_space(8.0);
            p.dual = DualRange::new("altitude", 0.0, 50_000.0, 1_000.0).show(ui, &mut v.low, &mut v.high).rect;
        });
        let suggest = |q: &str, picked: &[String]| -> Vec<Suggestion> {
            let q = token_input::js_trim(q).to_uppercase();
            AIRLINES
                .iter()
                .filter(|(code, name, _)| !picked.iter().any(|v| v == code) && (q.is_empty() || code.starts_with(&q) || name.to_uppercase().contains(&q)))
                .take(6)
                .map(|(code, name, n)| Suggestion::new(*code, *name).detail(format!("{code} · {n} live")))
                .collect()
        };
        let chip = |code: &str| AIRLINES.iter().find(|(c, ..)| *c == code).map_or(code.to_owned(), |(c, name, _)| format!("{c} {name}"));
        p.airlines = TokenInput::new("airlines", "Airlines", suggest).free(token_input::three_letters).chip(chip).placeholder("Name or code").show(ui, &mut v.airlines).rect;
        p.types = TokenInput::new("types", "Aircraft types", |_: &str, _: &[String]| Vec::new())
            .free(token_input::type_code)
            .placeholder("e.g. A388 or B77")
            .hint("A type code, or its start: B77 matches every Boeing 777.")
            .show(ui, &mut v.types)
            .rect;
        // the airlines' input has the focus, so its suggestions show
        let edit = ui.make_persistent_id(Id::NULL.with("airlines")).with("edit");
        if ui.memory(|m| m.focused().is_none()) {
            ui.memory_mut(|m| m.request_focus(edit));
        }
    });
    let (b, _) = card(ui, "b", Pos2::new(352.0, 16.0), 306.0, 16.0, 6.0, |ui| {
        let basemaps = [Choice::new(0u8, "Dark").key("1"), Choice::new(1, "Satellite").key("2"), Choice::new(2, "Realistic").key("3")];
        p.basemap = Segmented::new("basemap", "Basemap", &basemaps).hide_legend().show(ui, &mut v.basemap).rect;
        ui.add_space(4.0);
        let skies = [Choice::new(0u8, "Live"), Choice::new(1, "Sun"), Choice::new(2, "Clouds"), Choice::new(3, "Rain"), Choice::new(4, "Fog"), Choice::new(5, "Snow")];
        p.sky = Segmented::new("sky", "Weather", &skies).columns(3).show(ui, &mut v.sky).rect;
        // LayersMenu's `section > .segmented { margin-bottom: 4px }` holds for both groups
        ui.add_space(4.0);
        let rows = [("Tilt-shift", Some("Top and bottom blurred, like a miniature"), None), ("Terrain", Some("Mountains and valleys in relief"), Some("E")), ("3D buildings", Some("Appear at street level"), Some("B")), ("Place names", None, Some("L"))];
        for (i, (label, h, key)) in rows.into_iter().enumerate() {
            let mut row = ToggleRow::new(("toggle", i), label);
            if let Some(h) = h {
                row = row.hint(h);
            }
            if let Some(k) = key {
                row = row.key(k);
            }
            p.toggles.push(row.show(ui, &mut v.toggles[i]).rect);
        }
        // the settings menu after a rule
        ui.add_space(6.0);
        let (rule, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(rule, CornerRadius::ZERO, theme::LINE);
        ui.add_space(6.0);
        column(ui, 4.0, |ui| {
            let sizes = [Choice::new(0u8, "Small"), Choice::new(1, "Medium"), Choice::new(2, "Large"), Choice::new(3, "Extra large")];
            p.size = Segmented::new("label-size", "Place name size", &sizes).columns(2).disabled(true).show(ui, &mut v.size).rect;
            hint(ui, "Place names are off in Layers");
        });
        column(ui, 8.0, |ui| {
            let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.2), Sense::hover());
            let label = ui.painter().layout_job(text::job("Altitude exaggeration", &Style::ui(theme::TEXT_MD, theme::WEIGHT_REGULAR, theme::TEXT_1)));
            ui.painter().galley(row.min, label, Color32::PLACEHOLDER);
            let value = ui.painter().layout_job(text::job("×4", &Style::data(theme::TEXT_MD, theme::WEIGHT_REGULAR, theme::AMBER)));
            ui.painter().galley(Pos2::new(row.right() - value.size().x, row.top()), value, Color32::PLACEHOLDER);
            p.range = Range::new("exaggeration", 1.0, 40.0, 1.0).show(ui, &mut v.exaggeration).rect;
            ui.add_space(-4.0);
            hint(ui, "Applies when zoomed out; true scale up close");
        });
    });
    let (c, _) = card(ui, "c", Pos2::new(674.0, 16.0), 320.0, 16.0, 16.0, |ui| {
        let kinds = [
            ChipOption::new(0u8, "High-speed").color(Color32::from_rgb(226, 92, 196)).count(12),
            ChipOption::new(1, "Intercity").color(Color32::from_rgb(128, 132, 246)).count(87),
            ChipOption::new(2, "Regional").color(Color32::from_rgb(96, 212, 160)).count(1_412),
            ChipOption::new(3, "Suburban").color(Color32::from_rgb(112, 190, 232)).count(230),
            ChipOption::new(4, "Other").color(Color32::from_rgb(158, 150, 140)).count(0),
        ];
        p.kind = FilterChips::new("kind", "Kind", &kinds).show(ui, &mut v.kinds_hidden).rect;
        let operators = [ChipOption::new(0u8, "SJ").color(Color32::from_rgb(232, 232, 236)).count(64), ChipOption::new(1, "SL").color(Color32::from_rgb(70, 146, 236)).count(198), ChipOption::new(2, "Unknown").count(3)];
        FilterChips::new("operator", "Operator", &operators).hint("Each operator's trains come live on their own stream; one left out isn't streamed.").show(ui, &mut v.operators_hidden);
        p.delayed = ToggleRow::new("delayed", "Delayed only").hint("5 min or more late, as the operator reports").show(ui, &mut v.delayed).rect;
        column(ui, 8.0, |ui| {
            group_label(ui, "Movement");
            let motions = [Choice::new(0u8, "All"), Choice::new(1, "Under way"), Choice::new(2, "Moored")];
            p.motion = Segmented::new("motion", "Movement", &motions).hide_legend().show(ui, &mut v.motion).rect;
            hint(ui, "Moored includes ships reporting no heading.");
        });
        let sizes = [ChipOption::new(0u8, "Small"), ChipOption::new(1, "Medium"), ChipOption::new(2, "Large")];
        p.sizes = FilterChips::new("sizes", "Size", &sizes).hint("Zoom in to tell sizes apart: zoomed out, VesselFinder lists every ship as medium.").disabled(true).show(ui, &mut v.sizes_hidden).rect;
    });
    let (d, _) = card(ui, "d", Pos2::new(1010.0, 16.0), 360.0, 0.0, 0.0, |ui| {
        let flight = [Tab::new(0u8, "Overview"), Tab::new(1, "Route"), Tab::new(2, "Aircraft"), Tab::new(3, "History")];
        p.flight_tabs = Tabs::new("flight-tabs", &flight).show(ui, &mut v.flight_tab).rect;
        ui.add_space(16.0);
        let airport = [Tab::new(0u8, "Departures").icon(Icon::PlaneTakeoff), Tab::new(1, "Arrivals").icon(Icon::PlaneLanding)];
        p.airport_tabs = Tabs::new("airport-tabs", &airport).show(ui, &mut v.airport_tab).rect;
        egui::Frame::new().inner_margin(16.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            p.search = search_box(ui, &mut v.search);
            column(ui, 4.0, |ui| {
                group_label(ui, "Callsign, flight or registration");
                p.filled = TextField::new("filled", &mut v.filled).show(ui).frame;
            });
            column(ui, 4.0, |ui| {
                group_label(ui, "Password");
                p.password = TextField::new("password", &mut v.password).password(true).show(ui).frame;
            });
            let sorts = [Choice::new(0u8, "Size"), Choice::new(1, "Name"), Choice::new(2, "Distance")];
            p.sort = Segmented::new("sort", "Sort ships by", &sorts).hide_legend().show(ui, &mut v.sort).rect;
        });
    });
    p.cards = vec![a, b, c, d];
}

/// The search box's field (doc 06 §5.1) as U8 builds it on the text field: 38 px, 14 px text, the
/// `Search` icon, and the `/` key cap in the room kept at the right.
fn search_box(ui: &mut egui::Ui, query: &mut String) -> egui::Rect {
    let field = TextField::new("search", query).height(text_field::SEARCH_HEIGHT).size(theme::TEXT_BASE).icon(Icon::Search.at(16.0, STROKE_THIN)).trailing(20.0).native_padding().placeholder("Ship name or address").show(ui);
    let cap = egui::Rect::from_center_size(field.trailing.center(), Vec2::splat(20.0));
    ui.painter().rect_stroke(cap, CornerRadius::same(theme::RADIUS), Stroke::new(theme::BORDER, theme::LINE_CONTROL), StrokeKind::Inside);
    let slash = ui.painter().layout_job(text::job("/", &Style::data(theme::TEXT_XS, 600, theme::TEXT_3).letter_spacing(0.0)));
    ui.painter().galley(cap.center() - slash.size() / 2.0, slash, Color32::PLACEHOLDER);
    field.frame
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

fn lum(p: [u8; 4]) -> f64 {
    (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0
}

#[test]
fn the_widget_gallery() {
    let Some(gpu) = gpu() else { return };
    let mut canvas = Canvas::new(&gpu);
    let mut values = Values::default();
    let mut parts = Parts::default();
    // areas show from their second frame; the focus asked in the first opens the list in the second
    for time in [0.0, 1.0, 2.0] {
        parts = Parts::default();
        canvas.frame(&gpu, time, |ui| gallery(ui, &mut values, &mut parts));
    }
    let image = canvas.read(&gpu);
    save(&image, "u4-widget-gallery.png");
    eprintln!("{parts:#?}");

    // the switch at the right end of each row; on: --amber with the knob at the right
    for (i, (r, on)) in parts.toggles.iter().zip([true, false, true, false]).enumerate() {
        let track = Rect { x0: r.max.x as u32 - 34, y0: (r.center().y - 10.0).round() as u32, x1: r.max.x as u32, y1: (r.center().y + 10.0).round() as u32 };
        let mid_y = (track.y0 + track.y1) / 2;
        let track_colour = if on { theme::AMBER } else { theme::LINE_CONTROL };
        let knob_colour = if on { theme::AMBER_INK } else { theme::TEXT_1 };
        let (knob_x, empty_x) = if on { (track.x1 - 10, track.x0 + 6) } else { (track.x0 + 10, track.x1 - 6) };
        assert_eq!(pixel(&image, knob_x, mid_y), rgb(knob_colour), "toggle {i}: the knob");
        assert_eq!(pixel(&image, empty_x, mid_y), rgb(track_colour), "toggle {i}: the track");
    }

    // segmented: the chosen option filled, the others not
    let sort = px(parts.sort);
    let fill = bounds(&image, sort, |p| p == rgb(theme::AMBER)).expect("the chosen option");
    assert!(fill.x1 < sort.x0 + sort.width() / 2, "the first of three: {fill:?} in {sort:?}");
    // disabled: the chosen fill faded over the surface, never full --amber
    let size = px(parts.size);
    assert!(bounds(&image, size, |p| p[2] > p[0] + 40).is_some(), "the chosen option, faded");
    assert!(bounds(&image, size, |p| p == rgb(theme::AMBER)).is_none(), "faded, not full --amber");

    // chips: an off chip has no fill, an on chip --surface-raised, both a --line-control border
    let on = px(parts.categories[0]);
    let off = px(parts.categories[2]);
    assert_eq!(pixel(&image, on.x1 - 6, (on.y0 + on.y1) / 2), rgb(theme::SURFACE_RAISED), "an on chip");
    assert_eq!(pixel(&image, off.x1 - 6, (off.y0 + off.y1) / 2), rgb(theme::SURFACE), "an off chip");

    // the altitude slider: the span between the thumbs in --amber, the rail outside it not
    let dual = parts.dual;
    let rail_y = (dual.min.y + 10.0).floor() as u32;
    let span: Vec<u32> = (px(dual).x0..px(dual).x1).filter(|&x| pixel(&image, x, rail_y) == rgb(theme::AMBER)).collect();
    assert!(span.len() > 50, "the span: {} px", span.len());
    assert!(span[0] > px(dual).x0 + 20 && span[span.len() - 1] < px(dual).x1 - 20, "between the thumbs: {}–{}", span[0], span[span.len() - 1]);

    // tabs: the chosen tab underlined
    assert!(bounds(&image, px(parts.flight_tabs), |p| p == rgb(theme::AMBER)).is_some(), "an underline");

    // the focused token input: an --amber border and its suggestions under it
    let airlines = px(parts.airlines);
    let field_border = bounds(&image, airlines, |p| p == rgb(theme::AMBER)).expect("a focused border");
    assert!(airlines.y1 > field_border.y1 + 90, "the suggestions under the field: {airlines:?} {field_border:?}");
}

/// One of each hoverable part, the pointer over the one named.
fn hover_card(ui: &mut egui::Ui, rects: &mut Vec<egui::Rect>) {
    rects.clear();
    card(ui, "hover", Pos2::new(16.0, 16.0), 320.0, 16.0, 16.0, |ui| {
        let list = [Chip::new(Kind::Category, "Gliders", false), Chip::new(Kind::Category, "Drones", true)];
        rects.extend(chips::chips(ui, Id::NULL.with("hover-chips"), &list, true).iter().map(|r| r.rect));
        let sorts = [Choice::new(0u8, "Size"), Choice::new(1, "Name"), Choice::new(2, "Distance")];
        rects.push(Segmented::new("hover-sort", "Sort", &sorts).hide_legend().show(ui, &mut 0).rect);
        let tabs = [Tab::new(0u8, "Overview"), Tab::new(1, "Route")];
        rects.push(Tabs::new("hover-tabs", &tabs).show(ui, &mut 0).rect);
        rects.push(chips::text_button(ui, Id::NULL.with("hover-reset"), "Reset", true).rect);
    });
}

#[test]
fn hover_states() {
    let Some(gpu) = gpu() else { return };
    // where the pointer rests: an off chip, an on chip, the second option, the second tab, the link
    let mut rects = Vec::new();
    let mut canvas = Canvas::new(&gpu);
    for time in [0.0, 1.0] {
        canvas.frame(&gpu, time, |ui| hover_card(ui, &mut rects));
    }
    let [off, on, sort, tabs, reset] = [rects[0], rects[1], rects[2], rects[3], rects[4]];
    let option_w = (sort.width() - 6.0 - 4.0) / 3.0;
    let second_option = Pos2::new(sort.min.x + 3.0 + option_w * 1.5 + 2.0, sort.center().y);
    let second_tab = Pos2::new(tabs.min.x + 110.0, tabs.center().y);
    for (what, at) in [("an off chip", off.center()), ("an on chip", on.center()), ("an option", second_option), ("a tab", second_tab), ("the link", reset.center())] {
        let mut canvas = Canvas::new(&gpu);
        // the pointer arrives at 1 s; egui hit-tests against the last pass's widgets, so the
        // hover (and its 150 ms transition) starts at 2 s and is over at 3 s
        for (time, pointer) in [(0.0, None), (1.0, Some(at)), (2.0, Some(at)), (3.0, Some(at))] {
            canvas.frame_with(&gpu, time, pointer, |ui| hover_card(ui, &mut rects));
        }
        let image = canvas.read(&gpu);
        save(&image, &format!("u4-hover-{}.png", what.replace(' ', "-")));
        let p = |x: f32, y: f32| pixel(&image, x as u32, y as u32);
        match what {
            "an off chip" => assert_eq!(p(off.max.x - 5.0, off.center().y), rgb(theme::SURFACE_HOVER), "{what}"),
            "an on chip" => assert_eq!(p(on.max.x - 5.0, on.center().y), rgb(theme::SURFACE_RAISED), "{what}: the on fill wins"),
            "an option" => assert_eq!(p(second_option.x - option_w / 2.0 + 3.0, second_option.y), rgb(theme::SURFACE_HOVER), "{what}"),
            "a tab" => {
                // --text-1 under the pointer: the label's brightest ink is --text-1, not --text-3
                let r = px(egui::Rect::from_center_size(second_tab, Vec2::new(60.0, 20.0)));
                let brightest = r.pixels().map(|(x, y)| lum(pixel(&image, x, y))).fold(0.0, f64::max);
                assert!(brightest > 200.0, "{what}: {brightest}");
            }
            _ => {
                let want = [0usize, 1, 2].map(|c| f64::from(theme::AMBER_SOFT.to_array()[c]) + f64::from(theme::SURFACE.to_array()[c]) * (1.0 - f64::from(theme::AMBER_SOFT.a()) / 255.0));
                let got = p(reset.min.x + 1.5, reset.center().y);
                for c in 0..3 {
                    assert!((f64::from(got[c]) - want[c]).abs() <= 1.0, "{what}: {got:?} for {want:?}");
                }
            }
        }
    }
}
