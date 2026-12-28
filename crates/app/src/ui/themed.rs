//! A theme (`rustradar_core::theme`, docs/THEMES.md) drawn with egui: Android, Linux, and a system
//! too old for its own interface. The panels and their pieces come from the document the native
//! interfaces draw (`crate::native::Model::document`), and what is pressed goes back as the same
//! commands, so every platform shows and does the same.
//!
//! Pieces are placed by hand: each is told where it starts and how wide it may be, and answers how
//! large it was. What must be known beforehand (what is left for a piece that grows, a panel as
//! wide as its content) is the size of the frame before, kept in [`Themed::sizes`].

use std::collections::HashMap;
use std::sync::Arc;

use egui::emath::GuiRounding;
use egui::epaint::shape_transform::adjust_colors;
use egui::epaint::{RectShape, Shadow};
use egui::{
    Area, Color32, ComboBox, Context, CornerRadius, Id, Key, LayerId, OpenUrl, Order, Pos2, Rect, Response, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder,
    Vec2, WidgetInfo, pos2, vec2,
};
use rustradar_core::theme::{At, Color, Edge, Kind, Layout, Look, Node, Panel, Side, Style as As};
use rustradar_core::settings::Mode;
use serde_json::{Value, json};

use super::icons::{self, Icon, STROKE_THIN};
use super::panel::{self, Remote};
use super::shell::{self, Pass, Slots};
use super::text::{self, Style};
use super::widgets::button::{self, Button};
use super::widgets::range_slider::Range;
use super::widgets::toggle_row::ToggleRow;
use super::widgets::{spinner, text_field, tooltip};
use super::{anim, theme};
use crate::native::{EVERY_MS, Model};
use crate::state::shortcuts::Menu;
use crate::state::theme::PHONE_WIDTH;
use crate::state::{Action, AppState};

/// The settings' and the filters' card.
const CARD: Vec2 = vec2(360.0, 560.0);
/// The status bar the phone layouts were drawn under.
const STATUS_BAR: f32 = 47.0;

// (each `Area` is told the whole window: by itself it draws nothing over a phone's notch and home bar)

/// The interface between frames.
#[derive(Default)]
pub struct Themed {
    pub model: Model,
    document: Value,
    /// The layout the document was made for: it holds only what that shows.
    layout: Option<Arc<Layout>>,
    due_ms: f64,
    /// Where what is picked is on the map.
    pub at: Option<[f64; 2]>,
    sizes: HashMap<Id, Vec2>,
    /// How far up a sheet is (0 its peek, 1 as the theme has it, 2 the whole way), and how far it is
    /// pulled down now.
    sheets: HashMap<String, (usize, f32)>,
}

fn color(c: Color) -> Color32 {
    let [r, g, b, a] = c.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}
fn white(alpha: f32) -> Color32 {
    Color32::from_white_alpha(theme::alpha(alpha))
}
fn corner(radius: f32, size: Vec2) -> CornerRadius {
    CornerRadius::same(radius.min(size.x / 2.0).min(size.y / 2.0).round().min(255.0) as u8)
}
fn word<'v>(v: &'v Value, key: &str) -> &'v str {
    v[key].as_str().unwrap_or_default()
}
fn number(v: &Value, key: &str) -> f32 {
    v[key].as_f64().unwrap_or(0.0) as f32
}
fn list<'v>(v: &'v Value, key: &str) -> &'v [Value] {
    v[key].as_array().map_or(&[], Vec::as_slice)
}
fn mode_icon(kind: &str) -> Icon {
    match kind {
        "aircraft" | "flight" => Icon::Plane,
        "trains" | "train" => Icon::TrainFront,
        "ships" | "ship" => Icon::Ship,
        _ => Icon::MapPin,
    }
}

/// The older parts of the interface (the dialogs, the filters, the switches) in the colours of
/// `look`: they are drawn in the fixed ones of [`theme`], each of which has its own here.
pub fn recolour(shapes: &mut [egui::epaint::ClippedShape], look: &Look) {
    let panel = color(look.panel).to_opaque();
    let (accent, text, muted) = (color(look.accent), color(look.text), color(look.muted));
    let lighter = |by: f32| panel.lerp_to_gamma(Color32::WHITE, by);
    let table = [
        (theme::INK, panel.lerp_to_gamma(Color32::BLACK, 0.35)),
        (theme::SURFACE, panel),
        (theme::SURFACE_RAISED, lighter(0.06)),
        (theme::SURFACE_HOVER, lighter(0.12)),
        (theme::LINE, lighter(0.09)),
        (theme::LINE_CONTROL, lighter(0.28)),
        (theme::TEXT_1, text),
        (theme::TEXT_2, text.lerp_to_gamma(muted, 0.5)),
        (theme::TEXT_3, muted),
        (theme::AMBER, accent),
        (theme::AMBER_HOVER, accent.lerp_to_gamma(Color32::WHITE, 0.12)),
        (theme::AMBER_INK, color(look.on_accent)),
        (theme::AMBER_SOFT, accent.gamma_multiply(0.18)),
        (theme::SERIES_1, accent),
        (theme::LIVE, color(look.good)),
        (theme::WARN, color(look.warn)),
        (theme::DANGER, color(look.bad)),
    ];
    for shape in shapes {
        adjust_colors(&mut shape.shape, move |c| {
            if let Some((_, to)) = table.iter().find(|(from, _)| from == c) {
                *c = *to;
            }
        });
    }
}

impl Themed {
    pub fn new(ctx: &Context) -> Themed {
        Themed { model: Model::new(super::toast::toast(ctx)), ..Themed::default() }
    }

    /// The interface for `state`; what is pressed is left in `actions`. Answers how much of the
    /// window's bottom a phone's sheet covers.
    pub fn ui(&mut self, ctx: &Context, state: &AppState, now_ms: f64, actions: &mut Vec<Action>) -> f32 {
        shell::keys(ctx, state, actions);
        let layout = state.layout();
        if self.model.poll(state, now_ms, actions) || now_ms >= self.due_ms || self.layout.as_ref() != Some(&layout) {
            self.due_ms = now_ms + EVERY_MS;
            self.document = self.model.document(state, now_ms);
            self.layout = Some(Arc::clone(&layout));
        }
        // ages and countdowns tick once a second
        ctx.request_repaint_after_secs(1.0);

        let document = std::mem::take(&mut self.document);
        let look = state.look();
        let mut window = ctx.viewport_rect();
        window.max.x -= state.dev_inset()[0] as f32;
        let column = state.column().map(|c| c as f32);
        let phone = column.is_some() || window.width() < PHONE_WIDTH as f32;
        let room = vec2(column.unwrap_or(window.width()), window.height());
        let shift = if phone && column.is_none() { (ctx.input(|i| i.safe_area_insets().0.top) - STATUS_BAR).max(0.0) } else { 0.0 };
        // a phone on its side: its column clear of a notch there
        let left = if column.is_some() { ctx.input(|i| i.safe_area_insets().0.left) } else { 0.0 };
        let mut draw = Draw {
            left,
            look: &look,
            doc: &document,
            state,
            phone,
            sizes: &mut self.sizes,
            sent: Vec::new(),
            settings: None,
            focus: shell::take_focus_search(ctx),
            top: None,
        };
        let mut front = Vec::new();
        let mut covered = 0.0_f32;
        if let Some(at) = &layout.window {
            front.extend(surround(ctx, place(at, room, shift).translate(vec2(left, 0.0)), window, &look));
        }
        for panel in &layout.panels {
            let id = Id::unique(("rustradar::themed", &panel.id));
            let rect = if let Some(side) = panel.at.beside {
                let Some([x, y]) = self.at else { continue };
                draw.held(ctx, id, panel, side, pos2(x as f32, y as f32), room)
            } else {
                draw.panel(ctx, id, panel, room, shift, self.sheets.entry(panel.id.clone()).or_insert((1, 0.0)))
            };
            if panel.peek.is_some() {
                covered = covered.max(room.y - rect.top());
            }
            front.push(LayerId::new(Order::Middle, id));
        }
        front.extend(draw.overlay(ctx, room, shift, now_ms, actions));
        // from the back to the front, whatever was pressed last
        ctx.memory_mut(|m| front.into_iter().for_each(|layer| m.areas_mut().move_to_top(layer)));

        if let Some(on) = draw.settings {
            actions.push(Action::SetMenu(on.then_some(Menu::Settings)));
        }
        let sent = draw.sent;
        // what was asked for shows in the next frame; the row under the pointer is lit on the map alone
        if !actions.is_empty() || sent.iter().any(|c| c["do"] != "hover") {
            self.due_ms = 0.0;
        }
        for command in sent {
            match self.model.action(state, &command, now_ms) {
                Some(asked) => actions.extend(asked),
                None => log::warn!("themed: not a command: {} {}", command["do"], command["id"]),
            }
        }
        self.document = document;
        if self.due_ms == 0.0 {
            ctx.request_repaint();
        }
        covered
    }
}

/// Where `at` is in `room`, for one whose size is given.
fn place(at: &At, room: Vec2, shift: f32) -> Rect {
    let top = at.top.map(|t| t + shift);
    let width = at.width.unwrap_or_else(|| room.x - at.left.unwrap_or(0.0) - at.right.unwrap_or(0.0));
    let height = at.height.unwrap_or_else(|| room.y - top.unwrap_or(0.0) - at.bottom.unwrap_or(0.0));
    let x = at.left.unwrap_or_else(|| room.x - at.right.unwrap_or(0.0) - width);
    let y = top.unwrap_or_else(|| room.y - at.bottom.unwrap_or(0.0) - height);
    Rect::from_min_size(pos2(x, y), vec2(width, height))
}

/// The page's colour round `hole`, through which the map shows.
fn surround(ctx: &Context, hole: Rect, window: Rect, look: &Look) -> Vec<LayerId> {
    let page = color(look.page);
    let strips = [
        Rect::from_min_max(window.min, pos2(window.right(), hole.top())),
        Rect::from_min_max(pos2(window.left(), hole.bottom()), window.max),
        Rect::from_min_max(pos2(window.left(), hole.top()), pos2(hole.left(), hole.bottom())),
        Rect::from_min_max(pos2(hole.right(), hole.top()), pos2(window.right(), hole.bottom())),
    ];
    let mut layers = Vec::new();
    for (n, strip) in strips.into_iter().enumerate().filter(|(_, s)| s.is_positive()) {
        let id = Id::unique(("rustradar::themed::page", n));
        Area::new(id).order(Order::Middle).fixed_pos(strip.min).constrain_to(ctx.viewport_rect()).constrain(false).fade_in(false).show(ctx, |ui| {
            ui.allocate_rect(strip, Sense::click_and_drag());
            ui.painter().rect_filled(strip, 0, page);
            if n == 0 && look.radius > 0.0 {
                // the hole's rounded corners
                let ring = RectShape::new(hole, CornerRadius::same(24), Color32::TRANSPARENT, Stroke::new(12.0, page), StrokeKind::Outside);
                ui.painter().with_clip_rect(window).add(ring);
            }
        });
        layers.push(LayerId::new(Order::Middle, id));
    }
    layers
}

/// What a button looks like.
#[derive(Clone, Copy, PartialEq)]
enum Press {
    Go,
    Plain,
    Bare,
    Fill(Color32),
}

struct Draw<'a> {
    /// Where the panels' room starts.
    left: f32,
    look: &'a Look,
    doc: &'a Value,
    state: &'a AppState,
    phone: bool,
    sizes: &'a mut HashMap<Id, Vec2>,
    sent: Vec<Value>,
    /// The settings are opened or closed.
    settings: Option<bool>,
    /// The search takes the keyboard.
    focus: bool,
    /// The panel's corners, for a photo at its very top.
    top: Option<f32>,
}

impl Draw<'_> {
    fn send(&mut self, what: &str) {
        self.sent.push(json!({ "do": what }));
    }
    fn send_id(&mut self, what: &str, id: &str) {
        self.sent.push(json!({ "do": what, "id": id }));
    }
    fn send_on(&mut self, what: &str, on: bool) {
        self.sent.push(json!({ "do": what, "on": on }));
    }
    fn send_value(&mut self, what: &str, value: Value) {
        self.sent.push(json!({ "do": what, "value": value }));
    }

    fn tone(&self, tone: &str) -> Color32 {
        color(match tone {
            "good" => self.look.good,
            "warn" => self.look.warn,
            "bad" => self.look.bad,
            _ => self.look.muted,
        })
    }
    fn ink(&self) -> Color32 {
        color(self.look.text)
    }
    fn muted(&self) -> Color32 {
        color(self.look.muted)
    }

    /// Whether `node` has anything to show now.
    fn shows(&self, node: &Node) -> bool {
        let detail = &self.doc["detail"];
        let any = |key: &str| !list(detail, key).is_empty();
        match node.piece {
            Kind::Row | Kind::Column => node.items.iter().any(|n| !matches!(n.piece, Kind::Space | Kind::Line) && self.shows(n)),
            Kind::Title | Kind::Hero | Kind::Close | Kind::Details | Kind::Sections => detail.is_object(),
            Kind::Back => detail.is_object() || self.doc["mapOnly"] == true,
            Kind::Photo => !word(detail, "photo").is_empty(),
            Kind::Route => detail["origin"].is_object() && detail["destination"].is_object(),
            Kind::Numbers => any("numbers"),
            Kind::Chart => detail["chart"].is_object(),
            Kind::Timeline => any("timeline"),
            Kind::Earlier => any("earlier"),
            Kind::Follow => detail["following"].is_boolean(),
            Kind::Actions => detail["following"].is_boolean() || detail["canShow"] == true || detail["link"].is_object(),
            _ => true,
        }
    }

    // ---- panels --------------------------------------------------------------------------------

    /// A panel in its place. Answers where that is.
    fn panel(&mut self, ctx: &Context, id: Id, panel: &Panel, room: Vec2, shift: f32, sheet: &mut (usize, f32)) -> Rect {
        let at = &panel.at;
        let last = self.sizes.get(&id).copied();
        let top = at.top.map(|t| t + shift);
        let most = (room.y - top.unwrap_or(52.0 + shift) - at.bottom.unwrap_or(14.0)).max(60.0);
        let width = at.width.or_else(|| Some(room.x - at.left? - at.right?));
        let mut height = at.height.or_else(|| (top.is_some() && at.bottom.is_some()).then_some(most)).map(|h| h.min(most));
        if let (Some(peek), Some(whole)) = (panel.peek, height) {
            let target = ctx.animate_value_with_time(id.with("sheet"), [peek, whole, most][sheet.0], anim::duration(ctx, 0.25));
            height = Some((target - sheet.1).clamp(peek.min(most), most));
        }
        let size = vec2(width.unwrap_or(last.map_or(0.0, |s| s.x)), height.unwrap_or(last.map_or(0.0, |s| s.y)));
        let x = if at.centre { (room.x - size.x) / 2.0 } else { at.left.unwrap_or_else(|| room.x - at.right.unwrap_or(0.0) - size.x) };
        let y = top.unwrap_or_else(|| room.y - at.bottom.unwrap_or(0.0) - size.y);
        let rect = Rect::from_min_size(pos2(self.left + x, y), size);
        self.framed(ctx, id, panel, rect, width, height, panel.peek.map(|_| sheet));
        rect
    }

    /// The card beside what is picked on the map (`point`), or above it, with a tail to it; on the
    /// other side where it would leave the window.
    fn held(&mut self, ctx: &Context, id: Id, panel: &Panel, side: Side, point: Pos2, room: Vec2) -> Rect {
        let start = vec2(self.left, 0.0);
        let point = point - start;
        let margin = panel.at.left.unwrap_or(14.0);
        let width = if side == Side::Above { room.x - 2.0 * margin } else { panel.at.width.unwrap_or(316.0) };
        let height = self.sizes.get(&id).map_or(0.0, |s| s.y);
        let (min, tail) = if side == Side::Above {
            let first = point.y - 46.0 - height >= 52.0;
            let top = if first { point.y - 46.0 - height } else { (point.y + 46.0).max(52.0) }.min(room.y - height - 14.0);
            let x = point.x.clamp(margin + 40.0, (room.x - margin - 40.0).max(margin + 40.0));
            (pos2(margin, top), if first { [vec2(x - 15.0, top + height), vec2(x + 15.0, top + height), vec2(x, top + height + 15.0)] } else { [vec2(x - 15.0, top), vec2(x, top - 15.0), vec2(x + 15.0, top)] })
        } else {
            let first = point.x + 44.0 + width <= room.x - 14.0;
            let left = if first { (point.x + 44.0).max(14.0) } else { (point.x - 44.0).min(room.x - 14.0) - width };
            let top = (point.y - 150.0).max(point.y + 34.0 - height).max(66.0).min(room.y - height - 14.0);
            let y = point.y.max(top + 34.0).min(top + height - 34.0);
            let (base, tip) = if first { (left, left - 15.0) } else { (left + width, left + width + 15.0) };
            (pos2(left, top), [vec2(base, y - 15.0), vec2(tip, y), vec2(base, y + 15.0)])
        };
        let rect = Rect::from_min_size(min + start, vec2(width, height));
        self.framed(ctx, id, panel, rect, Some(width), None, None);
        if height > 0.0 {
            let fill = self.solid(panel.fill.unwrap_or(self.look.panel));
            ctx.layer_painter(LayerId::new(Order::Middle, id)).add(Shape::convex_polygon(tail.map(|t| (t + start).to_pos2()).to_vec(), fill, Stroke::NONE));
        }
        rect
    }

    /// A panel's colour: solid, with no blur behind it to keep its words readable.
    fn solid(&self, fill: Color) -> Color32 {
        let [r, g, b, _] = fill.0;
        Color32::from_rgb(r, g, b)
    }

    /// `panel` drawn at `rect`; a `width` or `height` that is not given is what its pieces need,
    /// which the next frame knows.
    #[allow(clippy::too_many_arguments)]
    fn framed(&mut self, ctx: &Context, id: Id, panel: &Panel, rect: Rect, width: Option<f32>, height: Option<f32>, sheet: Option<&mut (usize, f32)>) {
        let rect = rect.round_ui();
        let border = if panel.bare || panel.edge.is_some() { 0.0 } else { 1.0 };
        let padding = vec2(panel.padding[1] + border, panel.padding[0] + border);
        let radius = if panel.edge.is_some() { 0.0 } else { panel.radius.unwrap_or(self.look.radius) };
        let fresh = (width.is_none() || height.is_none()) && !self.sizes.contains_key(&id);
        let only_credits = panel.pieces.iter().all(|n| n.piece == Kind::Credits);
        Area::new(id).order(Order::Middle).fixed_pos(rect.min).constrain_to(ctx.viewport_rect()).constrain(false).fade_in(false).interactable(!only_credits).show(ctx, |ui| {
            if fresh {
                ui.multiply_opacity(0.0);
                ctx.request_repaint();
            }
            if !only_credits {
                ui.interact(rect, id.with("back"), Sense::click_and_drag());
            }
            ui.expand_to_include_rect(rect);
            let round = corner(radius, rect.size());
            if !panel.bare {
                let fill = panel.fill.unwrap_or(self.look.panel);
                if panel.edge.is_none() {
                    ui.painter().add(Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(theme::alpha(0.38)) }.as_shape(rect, round));
                }
                ui.painter().rect_filled(rect, round, self.solid(fill));
            }
            let mut inner = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect));
            inner.set_clip_rect(rect.expand(if panel.bare { 4.0 } else { 0.0 }));
            let ui_ = &mut inner;
            let inside = rect.shrink2(padding);
            self.top = Some(radius);
            let mut size = Vec2::ZERO;
            let wide = width.map(|_| inside.width());
            if height.is_some() && panel.pieces.iter().any(|n| n.piece == Kind::Sections) {
                let locked = sheet.as_ref().is_some_and(|s| s.0 == 0);
                scroll(ui_).id_salt(id.with("scroll")).scroll([false, !locked]).show(ui_, |ui| {
                    let start = ui.cursor().min + padding;
                    size = self.stack(ui, &panel.pieces, id, start, wide, None, false, panel.gap, padding);
                    ui.allocate_rect(Rect::from_min_size(start - padding, size + 2.0 * padding), Sense::hover());
                });
            } else {
                size = self.stack(ui_, &panel.pieces, id, inside.min, wide, height.map(|_| inside.height()), false, panel.gap, padding);
            }
            let size = size + 2.0 * padding;
            if self.sizes.insert(id, size).is_none_or(|last| (last - size).abs().max_elem() > 0.5) && (width.is_none() || height.is_none()) {
                ctx.request_repaint();
            }
            // the line over what reaches the edges
            if let Some(edge) = panel.edge {
                let line = match edge {
                    Edge::Left => rect.with_max_x(rect.left() + 1.0),
                    Edge::Right => rect.with_min_x(rect.right() - 1.0),
                    Edge::Top => rect.with_max_y(rect.top() + 1.0),
                    Edge::Bottom => rect.with_min_y(rect.bottom() - 1.0),
                };
                ui.painter().rect_filled(line, 0, color(self.look.border));
            } else if !panel.bare {
                ui.painter().rect_stroke(rect, round, Stroke::new(1.0, color(self.look.border)), StrokeKind::Inside);
            }
            if let Some(sheet) = sheet {
                self.handle(ui, id, rect, sheet);
            }
        });
    }

    /// Pulls a sheet up and down; pressing it does so without a drag.
    fn handle(&mut self, ui: &mut Ui, id: Id, rect: Rect, sheet: &mut (usize, f32)) {
        let grip = Rect::from_min_size(rect.min, vec2(rect.width(), 21.0));
        let r = ui.interact(grip, id.with("handle"), Sense::click_and_drag());
        let name = if sheet.0 == 2 { "Lower the panel" } else { "Raise the panel" };
        r.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.top() + 10.5), vec2(38.0, 5.0));
        ui.painter().rect_filled(bar, 3, white(0.4));
        if r.dragged() {
            sheet.1 += r.drag_delta().y;
        }
        if r.drag_stopped() {
            let way = sheet.1 + ui.input(|i| i.pointer.velocity().y) * 0.2;
            let steps = if way.abs() > 400.0 { 2 } else { usize::from(way.abs() > 60.0) };
            sheet.0 = if way < 0.0 { (sheet.0 + steps).min(2) } else { sheet.0.saturating_sub(steps) };
            sheet.1 = 0.0;
        } else if r.clicked() {
            sheet.0 = [1, 2, 0][sheet.0];
        }
    }

    /// Pieces under each other, or side by side; a line goes with what follows it. Answers the room they took.
    #[allow(clippy::too_many_arguments)]
    fn stack(&mut self, ui: &mut Ui, nodes: &[Node], id: Id, at: Pos2, width: Option<f32>, height: Option<f32>, across: bool, gap: f32, padding: Vec2) -> Vec2 {
        let shown: Vec<(Id, &Node)> = nodes.iter().enumerate().filter(|(i, n)| self.shows(n) && (n.piece != Kind::Line || nodes.get(i + 1).is_none_or(|next| self.shows(next)))).map(|(i, n)| (id.with(i), n)).collect();
        let grows = |n: &Node| n.grow && !(across && n.width.is_some());
        let taken = |sizes: &HashMap<Id, Vec2>, (id, n): &(Id, &Node)| if across { n.width.unwrap_or_else(|| sizes.get(id).map_or(0.0, |s| s.x)) } else { sizes.get(id).map_or(0.0, |s| s.y) };
        let fixed: f32 = shown.iter().filter(|(_, n)| !grows(n)).map(|n| taken(self.sizes, n)).sum::<f32>() + gap * shown.len().saturating_sub(1) as f32;
        let growing = shown.iter().filter(|(_, n)| grows(n)).count().max(1) as f32;
        let room = if across { width } else { height };
        let rest = room.map(|r| ((r - fixed) / growing).max(0.0));
        let line = if across { height.unwrap_or_else(|| shown.iter().filter(|(_, n)| n.piece != Kind::Line).map(|(id, _)| self.sizes.get(id).map_or(0.0, |s| s.y)).fold(0.0, f32::max)) } else { 0.0 };
        let mut used = Vec2::ZERO;
        for (n, (id, node)) in shown.iter().enumerate() {
            let before = self.sizes.get(id).copied();
            let mut start = if across { pos2(at.x + used.x, at.y) } else { pos2(at.x, at.y + used.y) };
            let (mut w, h);
            if across {
                (w, h) = (if grows(node) { rest } else { node.width }, if node.piece == Kind::Line { Some(line) } else { None });
                if node.piece != Kind::Line {
                    start.y += ((line - before.map_or(line, |s| s.y)) / 2.0).max(0.0);
                }
            } else {
                (w, h) = (node.width.or(width), if grows(node) { rest } else { None });
                if node.bleed {
                    start.x -= padding.x;
                    w = w.map(|w| w + 2.0 * padding.x);
                    if n == 0 {
                        start.y -= padding.y;
                    } else {
                        self.top = None;
                    }
                } else if n > 0 {
                    self.top = None;
                }
            }
            let mut size = self.piece(ui, node, *id, start, w, h, padding);
            if across && (grows(node) || node.width.is_some()) {
                size.x = w.unwrap_or(size.x);
            }
            if !across {
                if grows(node) {
                    size.y = h.unwrap_or(size.y);
                }
                if node.bleed && n == 0 {
                    size.y -= padding.y;
                }
            }
            if before.is_none_or(|b| (b - size).abs().max_elem() > 0.5) {
                self.sizes.insert(*id, size);
                ui.ctx().request_repaint();
            }
            let gap = if n + 1 < shown.len() { gap } else { 0.0 };
            used = if across { vec2(used.x + size.x + gap, used.y.max(size.y)) } else { vec2(used.x.max(if node.bleed { size.x - 2.0 * padding.x } else { size.x }), used.y + size.y + gap) };
        }
        used
    }

    /// One piece at `at`, `width` wide if that is given, else as wide as it needs.
    #[allow(clippy::too_many_arguments)]
    fn piece(&mut self, ui: &mut Ui, node: &Node, id: Id, at: Pos2, width: Option<f32>, height: Option<f32>, padding: Vec2) -> Vec2 {
        let doc = self.doc;
        let detail = &doc["detail"];
        let button = self.look.button;
        let full = width.unwrap_or(0.0);
        match node.piece {
            Kind::Row => self.stack(ui, &node.items, id, at, width, height, true, node.gap.unwrap_or(10.0), padding),
            Kind::Column => self.stack(ui, &node.items, id, at, width, height, false, node.gap.unwrap_or(10.0), padding),
            Kind::Space => vec2(node.width.unwrap_or(0.0), node.height.unwrap_or(0.0)),
            Kind::Line => {
                let size = height.map_or(vec2(full, 1.0), |h| vec2(1.0, h));
                ui.painter().rect_filled(Rect::from_min_size(at, size), 0, white(0.12));
                size
            }
            Kind::Search => self.search(ui, node, id, at, full, height),
            Kind::Modes => self.modes(ui, node, id, at, full),
            Kind::Filters => {
                let on = number(doc, "filters");
                let name = if on > 0.0 { format!("Filters, {on} on") } else { "Filters (F)".into() };
                let rect = Rect::from_min_size(at, Vec2::splat(button));
                if self.press(ui, id, rect, Press::Bare, Some(Icon::Funnel), "", &name) {
                    self.send("filters");
                }
                if on > 0.0 {
                    ui.painter().circle_filled(rect.right_top() + vec2(-9.0, 9.0), 4.0, color(self.look.accent));
                }
                rect.size()
            }
            Kind::QuickFilters => self.quick_filters(ui, id, at, full),
            Kind::Heading => self.heading(ui, node, id, at, full),
            Kind::List => self.list(ui, node, id, at, vec2(full, height.unwrap_or(if self.phone { 44.0 } else { 36.0 }))),
            Kind::Settings => {
                if self.line_button(ui, id, Rect::from_min_size(at, vec2(full, 34.0)), Icon::Settings, "Settings", false) {
                    self.settings = Some(true);
                }
                vec2(full, 34.0)
            }
            Kind::Fold => {
                let folded = doc["folded"] == true;
                let (icon, name) = if folded { (Icon::ChevronLeft, "Show the panel") } else { (Icon::ChevronRight, "Hide the panel") };
                if self.press(ui, id, Rect::from_min_size(at, Vec2::splat(button)), Press::Bare, Some(icon), "", name) {
                    self.send_on("fold", !folded);
                }
                Vec2::splat(button)
            }
            Kind::Back => {
                let title = word(&doc["list"], "title");
                let alone = doc["mapOnly"] == true;
                let (kind, label) = if node.style == As::Text { (Press::Bare, title) } else { (Press::Fill(Color32::from_rgb(20, 26, 40)), "") };
                let size = vec2(if label.is_empty() { button } else { self.width(ui, label, self.look.text_size, 400) + 35.0 }, button);
                let name = if alone { "Back to the details".into() } else { format!("Back to {title}") };
                if self.press(ui, id, Rect::from_min_size(at, size), kind, Some(Icon::ChevronLeft), label, &name) {
                    if alone { self.send_on("mapOnly", false) } else { self.send("close") }
                }
                size
            }
            Kind::Photo => {
                let size = vec2(full, node.height.unwrap_or(120.0));
                self.photo(ui, id, Rect::from_min_size(at, size), if node.bleed { None } else { Some(self.look.tile) });
                if size.y >= 80.0 {
                    self.caption(ui, id, Rect::from_min_size(pos2(at.x, at.y + size.y - 28.0), vec2(full, 28.0)));
                }
                size
            }
            Kind::Hero => self.hero(ui, node, id, at, full),
            Kind::Title => self.title(ui, node, id, at, width),
            Kind::Route => self.route(ui, node.size.unwrap_or(28.0), id, at, full),
            Kind::Numbers => self.numbers(ui, node, at, full),
            Kind::Chart => self.chart(ui, id, at, vec2(full, node.height.unwrap_or(74.0))),
            Kind::Timeline => self.timeline(ui, at, full),
            Kind::Earlier => {
                let size = self.look.text_size;
                let mut y = at.y + self.text(ui, at, "Before this flight", size, 600, self.ink(), full).y + 4.0;
                for row in list(detail, "earlier").iter().take(node.most.unwrap_or(3)) {
                    ui.painter().rect_filled(Rect::from_min_size(pos2(at.x, y), vec2(full, 1.0)), 0, white(0.1));
                    y += 8.0;
                    let value = self.right(ui, pos2(at.x + full, y), word(row, "value"), size, 400, self.tone(word(row, "tone")));
                    self.text(ui, pos2(at.x, y), word(row, "title"), size, 600, self.ink(), 56.0);
                    y += self.text(ui, pos2(at.x + 66.0, y), word(row, "note"), size, 400, self.muted(), full - 76.0 - value).y + 7.0;
                }
                vec2(full, y - at.y)
            }
            Kind::Sections => self.sections(ui, id, at, full),
            Kind::Actions => self.actions(ui, id, at, full),
            Kind::Follow => self.follow(ui, id, at, if node.style == As::Text { None } else { width }, node.style == As::Text),
            Kind::Details => {
                let size = vec2(width.unwrap_or_else(|| self.width(ui, "Details", self.look.text_size, 400) + 28.0), button);
                if self.press(ui, id, Rect::from_min_size(at, size), Press::Plain, None, "Details", "Details") {
                    self.send_on("details", true);
                }
                size
            }
            Kind::Close => {
                let name = detail["back"].as_str().unwrap_or("Close");
                if self.press(ui, id, Rect::from_min_size(at, Vec2::splat(button)), Press::Bare, Some(Icon::X), "", name) {
                    self.send("close");
                }
                Vec2::splat(button)
            }
            Kind::MapButtons => self.map_buttons(ui, node, id, at),
            Kind::OpenMap => {
                let size = vec2(self.width(ui, "Open map", self.look.text_size, 400) + 28.0, button);
                if self.press(ui, id, Rect::from_min_size(at, size), Press::Fill(Color32::from_rgba_unmultiplied(44, 51, 66, 235)), None, "Open map", "Open map") {
                    self.send_on("mapOnly", true);
                }
                size
            }
            Kind::Credits => {
                let said = word(doc, "credits");
                let mut job = text::wrapped(said, &Style::ui(12.0, 400, Color32::from_rgb(0xd5, 0xdb, 0xe6)), 300.0);
                job.wrap.max_rows = 2;
                let galley = ui.painter().layout_job(job);
                ui.painter().galley_with_override_text_color(at + vec2(0.0, 1.0), galley.clone(), Color32::from_black_alpha(200));
                ui.painter().galley(at, galley.clone(), Color32::WHITE);
                ui.interact(Rect::from_min_size(at, galley.size()), id, Sense::hover()).widget_info(|| WidgetInfo::labeled(Role::Label, true, said));
                galley.size()
            }
        }
    }

    // ---- words, icons and buttons --------------------------------------------------------------

    fn width(&self, ui: &Ui, text: &str, size: f32, weight: u16) -> f32 {
        ui.painter().layout_job(text::job(text, &Style::ui(size, weight, Color32::WHITE))).size().x.ceil()
    }

    /// One line of text, cut at `most`. Answers the room it takes, lines being as high as the themes
    /// were drawn with.
    #[allow(clippy::too_many_arguments)]
    fn text(&self, ui: &Ui, at: Pos2, text: &str, size: f32, weight: u16, ink: Color32, most: f32) -> Vec2 {
        let line = size * 1.35;
        if text.is_empty() {
            return vec2(0.0, line);
        }
        // (the app's fonts have no arrow)
        let text = text.replace('→', "–");
        let galley = ui.painter().layout_job(text::truncated(&text, &Style::ui(size, weight, ink), most.max(0.0)));
        let wide = galley.size().x;
        ui.painter().galley(pos2(at.x, at.y + (line - galley.size().y) / 2.0), galley, ink);
        vec2(wide, line)
    }

    /// The same up to `at`; answers its width.
    fn right(&self, ui: &Ui, at: Pos2, text: &str, size: f32, weight: u16, ink: Color32) -> f32 {
        let wide = self.width(ui, text, size, weight);
        self.text(ui, pos2(at.x - wide, at.y), text, size, weight, ink, wide + 1.0);
        wide
    }

    fn centred(&self, ui: &Ui, rect: Rect, text: &str, size: f32, weight: u16, ink: Color32) {
        let wide = self.width(ui, text, size, weight).min(rect.width());
        self.text(ui, pos2(rect.center().x - wide / 2.0, rect.center().y - size * 1.35 / 2.0), text, size, weight, ink, rect.width() + 1.0);
    }

    /// `rect` made to be pressed, as `name` to a screen reader.
    fn hit(&self, ui: &Ui, id: Id, rect: Rect, name: &str, on: Option<bool>) -> Response {
        let r = ui.interact(rect, id, Sense::click());
        r.widget_info(|| match on {
            Some(on) => WidgetInfo::selected(Role::Button, true, on, name),
            None => WidgetInfo::labeled(Role::Button, true, name),
        });
        if r.has_focus() {
            button::focus_ring(ui.painter(), rect.shrink(4.0), theme::RADIUS);
        }
        r
    }

    /// A button with an icon, words or both.
    #[allow(clippy::too_many_arguments)]
    fn press(&self, ui: &Ui, id: Id, rect: Rect, kind: Press, icon: Option<Icon>, label: &str, name: &str) -> bool {
        self.press_turned(ui, id, rect, kind, icon.map(|i| i.at(18.0, STROKE_THIN)), label, name)
    }

    #[allow(clippy::too_many_arguments)]
    fn press_turned(&self, ui: &Ui, id: Id, rect: Rect, kind: Press, icon: Option<icons::Spec>, label: &str, name: &str) -> bool {
        let r = self.hit(ui, id, rect, name, None);
        let (fill, ink) = match kind {
            Press::Go => (color(self.look.accent), color(self.look.on_accent)),
            Press::Plain => (color(self.look.fill), self.ink()),
            Press::Bare => (Color32::TRANSPARENT, self.ink()),
            Press::Fill(c) => (c, self.ink()),
        };
        let round = corner(self.look.control, rect.size());
        ui.painter().rect_filled(rect, round, fill);
        if r.hovered() {
            ui.painter().rect_filled(rect, round, white(if r.is_pointer_button_down_on() { 0.04 } else { 0.08 }));
        }
        let size = self.look.text_size;
        let weight = if kind == Press::Go { 600 } else { 400 };
        let words = if label.is_empty() { 0.0 } else { self.width(ui, label, size, weight) };
        let sign = icon.map_or(0.0, |i| i.size);
        let gap = if words > 0.0 && sign > 0.0 { 7.0 } else { 0.0 };
        let start = rect.center().x - (words + sign + gap) / 2.0;
        if let Some(icon) = icon {
            icons::paint(ui.painter(), Rect::from_center_size(pos2(start + sign / 2.0, rect.center().y), icon.size_vec()), icon, ink);
        }
        self.text(ui, pos2(start + sign + gap, rect.center().y - size * 1.35 / 2.0), label, size, weight, ink, rect.width());
        let clicked = r.clicked();
        if label.is_empty() {
            tooltip::show(r, name);
        }
        clicked
    }

    /// A line of the panel at the side.
    fn line_button(&self, ui: &Ui, id: Id, rect: Rect, icon: Icon, label: &str, on: bool) -> bool {
        let r = self.hit(ui, id, rect, label, Some(on));
        self.chosen(ui, rect, on, r.hovered(), if self.look.filled { 8.0 } else { 4.0 });
        let ink = if on && self.look.filled { color(self.look.on_accent) } else { self.ink() };
        icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.left() + 18.5, rect.center().y), Vec2::splat(17.0)), icon.at(17.0, STROKE_THIN), ink);
        let size = self.look.text_size;
        self.text(ui, pos2(rect.left() + 37.0, rect.center().y - size * 1.35 / 2.0), label, size, 400, ink, rect.width() - 47.0);
        r.clicked()
    }

    /// Behind the chosen one of a list, and the one under the pointer.
    fn chosen(&self, ui: &Ui, rect: Rect, on: bool, over: bool, radius: f32) {
        let fill = if on { if self.look.filled { color(self.look.accent) } else { white(0.1) } } else if over { white(0.05) } else { return };
        ui.painter().rect_filled(rect, corner(radius, rect.size()), fill);
        if on && !self.look.filled {
            ui.painter().rect_filled(rect.with_max_x(rect.left() + 3.0), 0, color(self.look.accent));
        }
    }

    /// An airline's letters, or what the row is of.
    fn mark(&self, ui: &Ui, at: Pos2, letters: &str, kind: &str, size: f32) {
        let rect = Rect::from_min_size(at, Vec2::splat(size));
        let round = CornerRadius::same(if self.look.filled { (size / 4.0).floor().max(4.0) as u8 } else { 4 });
        if letters.is_empty() {
            ui.painter().rect_filled(rect, round, color(self.look.fill));
            icons::paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat((size * 0.55).round())), mode_icon(kind).at((size * 0.55).round(), STROKE_THIN), self.ink());
        } else {
            ui.painter().rect_filled(rect, round, Color32::from_rgb(0xea, 0xf3, 0xfb));
            self.centred(ui, rect, letters, (size * 0.4).round().max(12.0), 700, Color32::from_rgb(0x0b, 0x4a, 0x78));
        }
    }

    /// One of a few, side by side. Answers the one pressed.
    fn segments(&self, ui: &Ui, id: Id, rect: Rect, items: &[Value], chosen: &str) -> Option<String> {
        ui.painter().rect_filled(rect, corner(99.0, rect.size()), white(0.09));
        let inner = rect.shrink(2.0);
        let each = inner.width() / items.len().max(1) as f32;
        let mut pressed = None;
        for (n, item) in items.iter().enumerate() {
            let on = word(item, "id") == chosen;
            let at = Rect::from_min_size(pos2(inner.left() + each * n as f32, inner.top()), vec2(each, inner.height()));
            let r = self.hit(ui, id.with(n), at, word(item, "title"), Some(on));
            if on || r.hovered() {
                ui.painter().rect_filled(at, corner(99.0, at.size()), white(if on { 0.2 } else { 0.06 }));
            }
            self.centred(ui, at.shrink2(vec2(4.0, 0.0)), word(item, "title"), self.look.text_size, if on { 600 } else { 400 }, self.ink());
            if r.clicked() {
                pressed = Some(word(item, "id").to_owned());
            }
        }
        pressed
    }

    fn segments_height(&self) -> f32 {
        if self.phone { 38.0 } else { 30.0 }
    }

    // ---- finding things ------------------------------------------------------------------------

    fn search(&mut self, ui: &mut Ui, node: &Node, id: Id, at: Pos2, width: f32, height: Option<f32>) -> Vec2 {
        let browsing = self.doc["browsing"] == true;
        if node.style == As::Tabs {
            // (a button as large as its panel, over the padding of a row's height)
            let size = vec2(width, height.unwrap_or(60.0));
            let (icon, name) = if browsing { (Icon::X, "Close search") } else { (Icon::Search, "Search") };
            if self.press_turned(ui, id, Rect::from_min_size(at, size), Press::Bare, Some(icon.at(22.0, STROKE_THIN)), "", name) {
                self.send_on("browse", !browsing);
                self.focus = !browsing;
            }
            return size;
        }
        let look = self.look;
        let rect = Rect::from_min_size(at, vec2(width, look.field));
        if !node.bare {
            ui.painter().rect_filled(rect, corner(look.control, rect.size()), color(look.fill));
        }
        let muted = self.muted();
        icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.left() + 20.5, rect.center().y), Vec2::splat(17.0)), Icon::Search.at(17.0, STROKE_THIN), muted);
        let mode = self.state.persisted.settings.mode;
        let was = self.state.search.query(mode).to_owned();
        let mut query = was.clone();
        let field = Rect::from_min_max(pos2(rect.left() + 37.0, rect.top()), pos2(rect.right() - 40.0, rect.bottom()));
        let found = &self.doc["search"];
        let hint = word(found, if node.style == As::Everything { "placeholderAll" } else { "placeholder" });
        let edit = Id::unique("rustradar::themed::search");
        let style = Style::ui(look.text_size, 400, self.ink());
        let r = text_field::edit(ui, edit, &mut query, field, &style, "", false);
        if query.is_empty() {
            self.text(ui, pos2(field.left(), field.center().y - look.text_size * 1.35 / 2.0), hint, look.text_size, 400, muted, field.width());
        }
        r.widget_info(|| WidgetInfo::text_edit(true, &was, &query, "Search"));
        if std::mem::take(&mut self.focus) {
            r.request_focus();
        }
        if r.gained_focus() {
            self.send_on("browse", true);
        }
        if query != was {
            if query.is_empty() { self.send("clearSearch") } else { self.sent.push(json!({ "do": "search", "text": query })) }
        }
        let typing = r.has_focus() || r.lost_focus();
        let mut leave = typing && ui.input(|i| i.key_pressed(Key::Escape));
        if typing && ui.input(|i| i.key_pressed(Key::Enter)) && let Some(first) = list(found, "results").first() {
            r.surrender_focus();
            self.pick_result(word(first, "id"));
        }
        if !query.is_empty() || browsing {
            let clear = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), Vec2::splat(28.0));
            leave |= self.press_turned(ui, id.with("clear"), clear, Press::Bare, Some(Icon::X.at(15.0, STROKE_THIN)), "", "Close search");
        }
        if leave {
            r.surrender_focus();
            self.send("clearSearch");
            self.send_on("browse", false);
        }
        rect.size()
    }

    fn pick_result(&mut self, id: &str) {
        self.send_id("result", id);
        self.send_on("browse", false);
    }

    fn modes(&mut self, ui: &mut Ui, node: &Node, id: Id, at: Pos2, width: f32) -> Vec2 {
        let modes = list(self.doc, "modes");
        let now = word(self.doc, "mode");
        match node.style {
            As::Links => {
                for (n, mode) in modes.iter().enumerate() {
                    let rect = Rect::from_min_size(pos2(at.x, at.y + 36.0 * n as f32), vec2(width, 34.0));
                    if self.line_button(ui, id.with(n), rect, mode_icon(word(mode, "id")), word(mode, "title"), word(mode, "id") == now) {
                        self.send_id("mode", word(mode, "id"));
                    }
                }
                vec2(width, 36.0 * modes.len() as f32 - 2.0)
            }
            As::Tabs => {
                let alone = self.doc["mapOnly"] == true;
                let each = width / (modes.len() + 1) as f32;
                for n in 0..=modes.len() {
                    let (icon, title, on) = match n.checked_sub(1) {
                        None => (Icon::Map, "Map", alone),
                        Some(m) => (mode_icon(word(&modes[m], "id")), word(&modes[m], "title"), !alone && word(&modes[m], "id") == now),
                    };
                    let rect = Rect::from_min_size(pos2(at.x + each * n as f32, at.y), vec2(each, 52.0));
                    let r = self.hit(ui, id.with(n), rect, title, Some(on));
                    if on {
                        ui.painter().rect_filled(rect, corner(99.0, rect.size()), white(0.12));
                    }
                    let ink = if on { Color32::from_rgb(0x8c, 0xc4, 0xff) } else { self.ink() };
                    icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.center().x, rect.top() + 17.0), Vec2::splat(20.0)), icon.at(20.0, STROKE_THIN), ink);
                    self.centred(ui, Rect::from_min_size(pos2(rect.left(), rect.top() + 28.0), vec2(each, 18.0)), title, 12.0, 400, ink);
                    if r.clicked() {
                        self.send_on("mapOnly", n == 0);
                        if n > 0 {
                            self.send_id("mode", word(&modes[n - 1], "id"));
                        }
                    }
                }
                vec2(width, 52.0)
            }
            _ => {
                let size = vec2(width, self.segments_height());
                if let Some(mode) = self.segments(ui, id, Rect::from_min_size(at, size), modes, now) {
                    self.send_id("mode", &mode);
                }
                size
            }
        }
    }

    /// A few filters in sight: checks, and the highest altitude.
    fn quick_filters(&mut self, ui: &mut Ui, id: Id, at: Pos2, width: f32) -> Vec2 {
        let (size, small) = (self.look.text_size, self.look.small);
        let (left, inner) = (at.x + 10.0, width - 20.0);
        let mut y = at.y;
        let on = number(self.doc, "filters");
        let all = if on > 0.0 { format!("All filters ({on})") } else { "All filters".into() };
        for (n, item) in list(self.doc, "quick").iter().enumerate() {
            let checks = word(item, "kind") == "checks";
            let title = if checks { "Show" } else { word(item, "title") };
            if n == 0 {
                let wide = self.width(ui, &all, small, 400);
                let rect = Rect::from_min_size(pos2(left + inner - wide, y), vec2(wide, small * 1.35));
                if self.hit(ui, id.with("all"), rect, &all, None).clicked() {
                    self.send("filters");
                }
                self.text(ui, rect.min, &all, small, 400, self.muted(), wide + 1.0);
            }
            y += self.text(ui, pos2(left, y), title, small, 600, self.muted(), inner).y + 8.0;
            let of = word(item, "id");
            if checks {
                for option in list(item, "options") {
                    let checked = option["on"] == true;
                    let galley = ui.painter().layout_job(text::wrapped(word(option, "title"), &Style::ui(size, 400, self.ink()), inner - 25.0));
                    let high = galley.size().y.max(size * 1.35);
                    let rect = Rect::from_min_size(pos2(left, y), vec2(inner, high));
                    let r = self.hit(ui, id.with((of, word(option, "id"))), rect, word(option, "title"), Some(checked));
                    let tick = Rect::from_center_size(pos2(left + 8.0, rect.center().y), Vec2::splat(16.0));
                    if checked {
                        ui.painter().rect_filled(tick, 4, color(self.look.accent));
                        icons::paint(ui.painter(), tick.shrink(2.0), Icon::Check.at(12.0, icons::STROKE_BOLD), color(self.look.on_accent));
                    } else {
                        ui.painter().rect_stroke(tick, 4, Stroke::new(1.5, self.muted()), StrokeKind::Inside);
                    }
                    ui.painter().galley(pos2(left + 25.0, rect.center().y - galley.size().y / 2.0), galley, self.ink());
                    if r.clicked() {
                        self.sent.push(json!({ "do": "set", "id": of, "value": word(option, "id"), "on": !checked }));
                    }
                    y += high + 8.0;
                }
                y += 6.0;
            } else {
                let mut high = f64::from(number(item, "high"));
                let mut child = ui.new_child(UiBuilder::new().id_salt(id.with(n)).max_rect(Rect::from_min_size(pos2(left, y), vec2(inner, 24.0))));
                let r = Range::new((id, n), f64::from(number(item, "min")), f64::from(number(item, "max")), f64::from(number(item, "step")).max(1.0)).show(&mut child, &mut high);
                r.widget_info(|| WidgetInfo::slider(true, high, "Highest altitude"));
                if high as f32 != number(item, "high") {
                    self.sent.push(json!({ "do": "set", "id": of, "low": item["low"], "high": high }));
                }
                y += 26.0;
                let feet = |v: f32| format!("{} ft", rustradar_core::text::group_thousands(f64::from(v)));
                let low = number(item, "low");
                self.right(ui, pos2(left + inner, y), &feet(high as f32), small, 400, self.muted());
                y += self.text(ui, pos2(left, y), &if low > 0.0 { feet(low) } else { "Ground".into() }, small, 400, self.muted(), inner).y;
            }
        }
        vec2(width, y - at.y)
    }

    fn heading(&mut self, ui: &mut Ui, node: &Node, id: Id, at: Pos2, width: f32) -> Vec2 {
        let list_ = &self.doc["list"];
        let words = node.style == As::Text;
        let size = if words { node.size.unwrap_or(16.0) } else { self.look.text_size };
        let edge = if words { 4.0 } else { 10.0 };
        let mut right = at.x + width - edge;
        if let Some(sort) = Some(&list_["sort"]).filter(|s| s.is_object()) {
            let options = list(sort, "options");
            let now = word(sort, "value");
            let title = options.iter().find(|o| word(o, "id") == now).map_or("Sort", |o| word(o, "title"));
            let wide = (self.width(ui, title, self.look.small, 400) + 56.0).min(width / 2.0);
            let rect = Rect::from_min_size(pos2(right - wide, at.y + size * 1.35 / 2.0 - 13.0), vec2(wide, 26.0));
            let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect));
            child.spacing_mut().interact_size.y = 26.0;
            let mut picked = None;
            let box_ = ComboBox::from_id_salt(id).width(wide).wrap_mode(egui::TextWrapMode::Extend).selected_text(title).show_ui(&mut child, |ui| {
                for option in options {
                    if ui.selectable_label(word(option, "id") == now, word(option, "title")).clicked() {
                        picked = Some(word(option, "id"));
                    }
                }
            });
            box_.response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, word(sort, "title")));
            if let Some(sort) = picked {
                self.send_id("sort", sort);
            }
            right -= wide + 8.0;
        }
        if !words {
            let small = self.look.small;
            let y = at.y + (size - small) * 1.35 / 2.0;
            if list_["watched"] == true {
                let wide = self.right(ui, pos2(right, y), "watching", small, 400, self.muted());
                icons::paint(ui.painter(), Rect::from_center_size(pos2(right - wide - 13.0, y + small * 0.675), Vec2::splat(14.0)), Icon::Eye.at(14.0, STROKE_THIN), self.muted());
                right -= wide + 26.0;
            } else if word(list_, "phase") == "rows" {
                right -= self.right(ui, pos2(right, y), &number(list_, "total").to_string(), small, 400, self.muted()) + 8.0;
            }
        }
        let title = if words { word(self.doc, "modeTitle") } else { word(list_, "title") };
        self.text(ui, pos2(at.x + edge, at.y), title, size, if words { 700 } else { 600 }, self.ink(), right - at.x - edge);
        vec2(width, size * 1.35)
    }

    /// The list: rows, chips or a table; what a search found takes its place.
    fn list(&mut self, ui: &mut Ui, node: &Node, id: Id, at: Pos2, size: Vec2) -> Vec2 {
        let doc = self.doc;
        let (list_, found) = (&doc["list"], &doc["search"]);
        let results = list(found, "results");
        let rows = list(list_, "rows");
        let mut rect = Rect::from_min_size(at, size);
        let searching = node.style != As::Chips && !word(found, "query").is_empty() && (!results.is_empty() || !word(found, "message").is_empty());
        let listed = !searching && word(list_, "phase") == "rows" && doc["error"].is_null();
        let table = node.style == As::Table;
        if listed && table {
            let columns: Vec<&str> = list(list_, "columns").iter().filter_map(Value::as_str).collect();
            self.cells(ui, Rect::from_min_size(at, vec2(size.x, 32.0)), &columns, 0.0, 600, self.muted());
            ui.painter().rect_filled(Rect::from_min_size(pos2(at.x, at.y + 31.0), vec2(size.x, 1.0)), 0, white(0.12));
            rect.min.y += 32.0;
        }
        let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        if node.style == As::Chips {
            if listed {
                self.chips(&mut child, node, id, rows);
            }
            return size;
        }
        scroll(&mut child).id_salt(id).show(&mut child, |ui| {
            if searching {
                self.found(ui, id, results);
            } else if !listed {
                self.message(ui, id);
            } else {
                let mut over = "";
                for (n, row) in rows.iter().enumerate() {
                    let id = id.with(word(row, "id"));
                    let high = if table { 30.0 } else { (self.two_lines() + 2.0 * node.gap.unwrap_or(8.0)).max(32.0) };
                    let (rect, _) = ui.allocate_exact_size(vec2(size.x, high), Sense::hover());
                    if !table {
                        ui.add_space(2.0);
                    }
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let name = format!("{}, {}, {}", word(row, "title"), word(row, "subtitle"), word(row, "value"));
                    let on = row["selected"] == true && !node.bare;
                    let r = self.hit(ui, id, rect, &name, Some(on));
                    if table {
                        self.table_row(ui, rect, row, on, n % 2 == 1, r.hovered());
                    } else {
                        self.entry(ui, rect, row, on, r.hovered());
                    }
                    if r.hovered() {
                        over = word(row, "id");
                    }
                    if r.clicked() {
                        self.send_id("pick", word(row, "id"));
                    }
                }
                // the row under the pointer is highlighted on the map, until the pointer leaves it
                let lit = match self.state.persisted.settings.mode {
                    Mode::Aircraft => over.to_owned(),
                    Mode::Trains => self.state.hovered_train.clone().unwrap_or_default(),
                    Mode::Ships => self.state.hovered_ship.map_or_else(String::new, |id| id.to_string()),
                };
                if over != lit {
                    self.send_id("hover", over);
                }
                let more = number(list_, "total") - rows.len() as f32;
                if more > 0.0 && !rows.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(vec2(size.x, 36.0), Sense::hover());
                    self.text(ui, rect.min + vec2(10.0, 8.0), &format!("{more} more. Search or zoom in to see them."), self.look.small, 400, self.muted(), size.x - 20.0);
                }
            }
        });
        size
    }

    fn two_lines(&self) -> f32 {
        (self.look.text_size + self.look.small) * 1.35 + 1.0
    }

    /// A title over a smaller line, in the middle of `rect`.
    fn both(&self, ui: &Ui, rect: Rect, title: &str, under: &str, muted: Color32) {
        let y = rect.center().y - if under.is_empty() { self.look.text_size * 1.35 } else { self.two_lines() } / 2.0;
        let first = self.text(ui, pos2(rect.left(), y), title, self.look.text_size, 600, self.ink(), rect.width());
        self.text(ui, pos2(rect.left(), y + first.y + 1.0), under, self.look.small, 400, muted, rect.width());
    }

    fn entry(&self, ui: &Ui, rect: Rect, row: &Value, on: bool, over: bool) {
        self.chosen(ui, rect, on, over, if self.look.filled { 12.0 } else { 4.0 });
        let muted = if on { self.ink() } else { self.muted() };
        self.mark(ui, pos2(rect.left() + 10.0, rect.center().y - 16.0), word(row, "letters"), word(self.doc, "mode"), 32.0);
        let small = self.look.small;
        let badge = &row["badge"];
        let mut y = rect.center().y - small * 1.35 * if badge.is_object() { 1.0 } else { 0.5 };
        let mut wide = self.right(ui, pos2(rect.right() - 10.0, y), word(row, "value"), small, 400, muted);
        if badge.is_object() {
            y += small * 1.35;
            wide = wide.max(self.right(ui, pos2(rect.right() - 10.0, y), word(badge, "text"), small, 400, self.tone(word(badge, "tone"))));
        }
        self.both(ui, Rect::from_min_max(pos2(rect.left() + 52.0, rect.top()), pos2(rect.right() - 20.0 - wide, rect.bottom())), word(row, "title"), word(row, "subtitle"), muted);
    }

    fn table_row(&self, ui: &Ui, rect: Rect, row: &Value, on: bool, odd: bool, over: bool) {
        let accent = color(self.look.accent);
        let fill = if on { if self.look.filled { accent } else { accent.gamma_multiply(0.16) } } else { white(if over { 0.07 } else if odd { 0.035 } else { 0.0 }) };
        ui.painter().rect_filled(rect, 0, fill);
        self.mark(ui, pos2(rect.left() + 12.0, rect.center().y - 10.0), word(row, "letters"), word(self.doc, "mode"), 20.0);
        let mut cells = vec![word(row, "title")];
        cells.extend(list(row, "cells").iter().take(3).map(|c| c.as_str().unwrap_or_default()));
        cells.push(if row["badge"].is_object() { word(&row["badge"], "text") } else { word(row, "value") });
        self.cells(ui, rect, &cells, 28.0, 400, self.ink());
    }

    /// A table's line: its columns' shares of the width, the last to the right.
    fn cells(&self, ui: &Ui, rect: Rect, texts: &[&str], indent: f32, weight: u16, ink: Color32) {
        const SHARES: [f32; 5] = [0.247, 0.125, 0.118, 0.32, 0.19];
        let mut x = rect.left();
        let y = rect.center().y - 13.0 * 1.35 / 2.0;
        for (n, (share, text)) in SHARES.into_iter().zip(texts).enumerate() {
            let wide = rect.width() * share;
            let (weight, indent) = if n == 0 { (600, indent) } else { (weight, 0.0) };
            if n == 4 {
                self.right(ui, pos2(x + wide - 12.0, y), text, 13.0, weight, ink);
            } else {
                self.text(ui, pos2(x + 12.0 + indent, y), text, 13.0, weight, ink, wide - 24.0 - indent);
            }
            x += wide;
        }
    }

    fn chips(&mut self, ui: &mut Ui, node: &Node, id: Id, rows: &[Value]) {
        let look = self.look;
        let (high, sign, end) = if self.phone { (44.0, 24.0, 14.0) } else { (36.0, 20.0, 12.0) };
        ScrollArea::horizontal().id_salt(id).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(node.gap.unwrap_or(8.0), 0.0);
                for row in rows.iter().take(node.most.unwrap_or(12)) {
                    let on = row["selected"] == true;
                    let (title, value) = (word(row, "title"), if self.phone { "" } else { word(row, "value") });
                    let weight = if on && self.phone { 600 } else { 400 };
                    let words = self.width(ui, title, look.text_size, weight);
                    let after = if value.is_empty() { 0.0 } else { self.width(ui, value, 12.0, 400) + 7.0 };
                    let (rect, _) = ui.allocate_exact_size(vec2(8.0 + sign + 7.0 + words + after + end, high), Sense::hover());
                    let r = self.hit(ui, id.with(word(row, "id")), rect, &format!("{title}, {}", word(row, "value")), Some(on));
                    let filled = on && look.filled;
                    let round = corner(look.control.min(22.0), rect.size());
                    ui.painter().rect_filled(rect, round, color(if filled { look.accent } else { look.chip }));
                    if r.hovered() && !filled {
                        ui.painter().rect_filled(rect, round, white(0.06));
                    }
                    self.mark(ui, pos2(rect.left() + 8.0, rect.center().y - sign / 2.0), word(row, "letters"), word(self.doc, "mode"), sign);
                    let ink = if filled { color(look.on_accent) } else { self.ink() };
                    let x = rect.left() + 15.0 + sign;
                    self.text(ui, pos2(x, rect.center().y - look.text_size * 0.675), title, look.text_size, weight, ink, words + 1.0);
                    self.text(ui, pos2(x + words + 7.0, rect.center().y - 12.0 * 0.675), value, 12.0, 400, if on { ink } else { self.muted() }, after);
                    if on && !look.filled {
                        ui.painter().rect_filled(rect.with_min_y(rect.bottom() - 3.0), 0, color(look.accent));
                    }
                    if r.clicked() {
                        self.send_id("pick", word(row, "id"));
                    }
                }
            });
        });
    }

    fn found(&mut self, ui: &mut Ui, id: Id, results: &[Value]) {
        let small = self.look.small;
        let width = ui.available_width();
        let message = word(&self.doc["search"], "message");
        if !message.is_empty() {
            self.say(ui, message);
        }
        let mut group = "";
        for result in results {
            if word(result, "group") != group {
                group = word(result, "group");
                let (rect, _) = ui.allocate_exact_size(vec2(width, small * 1.35 + 8.0), Sense::hover());
                self.text(ui, rect.min + vec2(10.0, 6.0), group, small, 600, self.muted(), width - 20.0);
            }
            let (rect, _) = ui.allocate_exact_size(vec2(width, self.two_lines() + 16.0), Sense::hover());
            let (title, under) = (word(result, "title"), word(result, "subtitle"));
            let r = self.hit(ui, id.with(word(result, "id")), rect, &format!("{title}, {under}"), None);
            self.chosen(ui, rect, false, r.hovered(), 8.0);
            self.mark(ui, pos2(rect.left() + 10.0, rect.center().y - 16.0), "", word(result, "icon"), 32.0);
            self.both(ui, Rect::from_min_max(pos2(rect.left() + 52.0, rect.top()), pos2(rect.right() - 10.0, rect.bottom())), title, under, self.muted());
            if r.clicked() {
                self.pick_result(word(result, "id"));
            }
        }
    }

    /// `words` in a list's place, on as many lines as they need.
    fn say(&self, ui: &mut Ui, words: &str) {
        let width = ui.available_width();
        let galley = ui.painter().layout_job(text::wrapped(words, &Style::ui(self.look.text_size, 400, self.muted()), width - 20.0));
        let (rect, r) = ui.allocate_exact_size(vec2(width, galley.size().y + 12.0), Sense::hover());
        r.widget_info(|| WidgetInfo::labeled(Role::Label, true, words));
        ui.painter().galley(rect.min + vec2(10.0, 4.0), galley, self.muted());
    }

    /// Why there is no list, and what to do about it.
    fn message(&mut self, ui: &mut Ui, id: Id) {
        let list_ = &self.doc["list"];
        let error = self.doc["error"].as_str();
        let width = ui.available_width();
        if error.is_none() && word(list_, "phase") == "loading" {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| spinner::show(ui, 24.0, self.muted()));
            return;
        }
        self.say(ui, error.unwrap_or(word(list_, "message")));
        let all = list_["showAll"].as_str().filter(|_| error.is_none());
        let (label, what) = match (error, all) {
            (Some(_), _) => ("Try again", "retryFeed"),
            (None, Some(all)) => (all, "showAll"),
            _ if word(list_, "phase") == "failed" && list_["canRetry"] == true => ("Try again", "retry"),
            _ => return,
        };
        let size = vec2(self.width(ui, label, self.look.text_size, 400) + 28.0, self.look.button);
        let (rect, _) = ui.allocate_exact_size(vec2(width, size.y), Sense::hover());
        if self.press(ui, id.with("again"), Rect::from_min_size(rect.min + vec2(10.0, 0.0), size), Press::Plain, None, label, label) {
            self.send(what);
        }
    }

    // ---- what is picked ------------------------------------------------------------------------

    /// The photo over `rect`; without a `radius` it reaches the panel's edges.
    fn photo(&self, ui: &Ui, id: Id, rect: Rect, radius: Option<f32>) {
        let detail = &self.doc["detail"];
        let round = match (radius, self.top) {
            (Some(r), _) => corner(r, rect.size()),
            (None, Some(r)) => CornerRadius { nw: r as u8, ne: r as u8, sw: 0, se: 0 },
            _ => CornerRadius::ZERO,
        };
        ui.painter().rect_filled(rect, round, color(self.look.fill));
        if let Remote::Ready(texture) = panel::remote(ui.ctx(), word(detail, "photo")) {
            ui.painter().add(RectShape::filled(rect, round, Color32::WHITE).with_texture(texture.id, panel::cover_uv(texture.size, rect.size())));
        }
        let r = ui.interact(rect, id.with("photo"), Sense::hover());
        r.widget_info(|| WidgetInfo::labeled(Role::Image, true, format!("Photo of {}", word(detail, "title"))));
    }

    /// Who took the photo, and the way to the others.
    fn caption(&mut self, ui: &Ui, id: Id, rect: Rect) {
        let detail = &self.doc["detail"];
        let photos = number(detail, "photos");
        let mut right = rect.right() - 6.0;
        if photos > 1.0 {
            for (icon, name, by) in [(Icon::ChevronRight, "Next photo", 1), (Icon::ChevronLeft, "Previous photo", -1)] {
                let at = Rect::from_min_size(pos2(right - 28.0, rect.top()), Vec2::splat(28.0));
                if self.press_turned(ui, id.with(name), at, Press::Bare, Some(icon.at(14.0, 2.0)), "", name) {
                    self.send_value("photo", json!(by));
                }
                right -= 28.0;
                if by == 1 {
                    right -= self.right(ui, pos2(right, rect.top() + 6.5), &format!("{}/{photos}", number(detail, "photoAt")), 11.0, 400, Color32::WHITE);
                }
            }
        }
        let credit = word(detail, "photoCredit");
        let at = pos2(rect.left() + 10.0, rect.top() + 6.5);
        let size = self.text(ui, at + vec2(0.0, 1.0), credit, 11.0, 400, theme::PHOTO_TEXT_SHADOW, right - at.x);
        self.text(ui, at, credit, 11.0, 400, Color32::WHITE, right - at.x);
        if let Some(page) = detail["photoLink"].as_str() && !credit.is_empty() && self.hit(ui, id.with("credit"), Rect::from_min_size(at, size), credit, None).clicked() {
            ui.ctx().open_url(OpenUrl::new_tab(page));
        }
    }

    fn follow(&mut self, ui: &Ui, id: Id, at: Pos2, width: Option<f32>, words: bool) -> Vec2 {
        let label = if self.doc["detail"]["following"] == true { "Following" } else { "Follow" };
        let natural = self.width(ui, label, self.look.text_size, 600) + 28.0 + if words { 0.0 } else { 25.0 };
        let size = vec2(width.unwrap_or(natural), self.look.button);
        if self.press(ui, id, Rect::from_min_size(at, size), Press::Go, (!words).then_some(Icon::LocateFixed), label, label) {
            self.send("follow");
        }
        size
    }

    fn hero(&mut self, ui: &mut Ui, node: &Node, id: Id, at: Pos2, width: f32) -> Vec2 {
        let detail = &self.doc["detail"];
        let pictured = !word(detail, "photo").is_empty();
        let whole = node.height.unwrap_or(206.0);
        let size = vec2(width, if pictured || !node.bleed { whole } else { whole.min(130.0) });
        let rect = Rect::from_min_size(at, size);
        self.photo(ui, id, rect, None);
        // darker towards the words
        let shade = |a: f32| Color32::from_rgba_unmultiplied(10, 16, 30, theme::alpha(a));
        let mut mesh = egui::Mesh::default();
        for (y, a) in [(rect.top() + size.y * 0.35, 0.0), (rect.bottom(), 0.86)] {
            mesh.colored_vertex(pos2(rect.left(), y), shade(a));
            mesh.colored_vertex(pos2(rect.right(), y), shade(a));
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(1, 3, 2);
        ui.painter().add(mesh);
        let mut right = rect.right() - 20.0;
        if detail["following"].is_boolean() {
            let wide = self.sizes.get(&id.with("follow")).map_or(100.0, |s| s.x);
            let took = self.follow(ui, id.with("follow"), pos2(right - wide, rect.bottom() - 14.0 - self.look.button), None, false);
            self.sizes.insert(id.with("follow"), took);
            right -= took.x + 10.0;
        }
        let under = [word(detail, "subtitle"), word(detail, "registration")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let large = node.size.unwrap_or(34.0);
        let small = self.look.small + 1.0;
        let top = rect.bottom() - 14.0 - small * 1.35 - large * 1.2;
        let words = Rect::from_min_max(pos2(rect.left() + 20.0, top), pos2(right, rect.bottom() - 14.0));
        if self.hit(ui, id.with("title"), words, &format!("{}, all details", word(detail, "title")), None).clicked() {
            self.send_on("details", true);
        }
        self.text(ui, words.min - vec2(0.0, large * 0.08), word(detail, "title"), large, 700, self.ink(), words.width());
        self.text(ui, pos2(words.left(), rect.bottom() - 14.0 - small * 1.35), &under, small, 400, self.ink(), words.width());
        self.caption(ui, id, Rect::from_min_size(rect.min + vec2(0.0, if self.phone { 52.0 } else { 8.0 }), vec2(width, 28.0)));
        size
    }

    fn title(&mut self, ui: &mut Ui, node: &Node, id: Id, at: Pos2, width: Option<f32>) -> Vec2 {
        let detail = &self.doc["detail"];
        let words = node.style == As::Text;
        let sign = if words { 0.0 } else if node.width.is_some() { 34.0 } else { 38.0 };
        let left = if words { 0.0 } else { sign + 10.0 };
        let large = node.size.unwrap_or(self.look.text_size + 5.0);
        let small = self.look.small;
        let short = word(detail, "short");
        let under = if words && !short.is_empty() { short } else { word(detail, "subtitle") };
        let badges = list(detail, "badges");
        let high = large * 1.35 + if under.is_empty() { 0.0 } else { small * 1.35 + 1.0 } + badges.len() as f32 * (small * 1.35 + 1.0);
        let whole = high.max(sign);
        let most = width.map_or(f32::MAX, |w| w - left);
        let title = word(detail, "title");
        let mut y = at.y + (whole - high) / 2.0;
        let x = at.x + left;
        let mut wide = self.text(ui, pos2(x, y), title, large, 700, self.ink(), most).x;
        y += large * 1.35 + 1.0;
        if !under.is_empty() {
            wide = wide.max(self.text(ui, pos2(x, y), under, small, 400, self.muted(), most).x);
            y += small * 1.35 + 1.0;
        }
        for badge in badges {
            wide = wide.max(self.text(ui, pos2(x, y), word(badge, "text"), small, 600, self.tone(word(badge, "tone")), most).x);
            y += small * 1.35 + 1.0;
        }
        if !words {
            let box_ = Rect::from_min_size(pos2(at.x, at.y + (whole - sign) / 2.0), Vec2::splat(sign));
            self.mark(ui, box_.min, word(detail, "letters"), word(detail, "kind"), sign);
            if let Remote::Ready(texture) = panel::remote(ui.ctx(), word(detail, "logo")) {
                ui.painter().rect_filled(box_, corner(sign / 4.0, box_.size()), Color32::WHITE);
                let fit = texture.size * ((sign - 6.0) / texture.size.max_elem().max(1.0));
                ui.painter().image(texture.id, Rect::from_center_size(box_.center(), fit), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
            }
        }
        let size = vec2(width.unwrap_or(left + wide), whole);
        if self.hit(ui, id, Rect::from_min_size(at, size), &format!("{title}, all details"), None).clicked() {
            self.send_on("details", true);
        }
        size
    }

    fn route(&mut self, ui: &mut Ui, large: f32, id: Id, at: Pos2, width: f32) -> Vec2 {
        let detail = &self.doc["detail"];
        let (from, to) = (&detail["origin"], &detail["destination"]);
        let codes = [(from, "origin"), (to, "destination")].map(|(end, what)| {
            let code = word(end, "code");
            let wide = self.width(ui, if code.is_empty() { "–" } else { code }, large, 700);
            let x = if what == "origin" { at.x } else { at.x + width - wide };
            let rect = Rect::from_min_size(pos2(x, at.y), vec2(wide, large * 1.35));
            self.text(ui, rect.min, if code.is_empty() { "–" } else { code }, large, 700, self.ink(), wide + 1.0);
            if !code.is_empty() && self.hit(ui, id.with(what), rect, &format!("{}, {code}", word(end, "city")), None).clicked() {
                self.send(what);
            }
            rect
        });
        let left = word(detail, "left");
        if !left.is_empty() {
            let between = Rect::from_min_max(pos2(codes[0].right() + 10.0, at.y), pos2(codes[1].left() - 10.0, codes[0].bottom()));
            self.centred(ui, between, &format!("{left} left"), self.look.text_size, 400, self.ink());
        }
        let done = number(&detail["progress"], "value").clamp(0.0, 1.0);
        let bar = Rect::from_min_size(pos2(at.x, codes[0].bottom() + 7.0), vec2(width, 5.0));
        ui.painter().rect_filled(bar, 3, white(0.18));
        ui.painter().rect_filled(bar.with_max_x(bar.left() + width * done), 3, color(self.look.accent));
        ui.interact(bar, id.with("progress"), Sense::hover()).widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, format!("Flight progress, {:.0} percent", done * 100.0)));
        let small = self.look.small;
        let top = bar.bottom() + 7.0;
        let mut bottom = top;
        for (end, right) in [(from, false), (to, true)] {
            let mut y = top;
            let half = width / 2.0 - 4.0;
            let city = word(end, "city");
            if !city.is_empty() {
                if right { self.right(ui, pos2(at.x + width, y), city, small, 400, self.muted()) } else { self.text(ui, pos2(at.x, y), city, small, 400, self.muted(), half).x };
                y += small * 1.35 + 1.0;
            }
            let (time, note) = (word(end, "time"), word(end, "note"));
            if !time.is_empty() {
                let time = if note.is_empty() { time.to_owned() } else { format!("{time} · ") };
                let (a, b) = (self.width(ui, &time, small, 400), self.width(ui, note, small, 400));
                let x = if right { at.x + width - a - b } else { at.x };
                self.text(ui, pos2(x, y), &time, small, 400, self.muted(), a + 1.0);
                self.text(ui, pos2(x + a, y), note, small, 400, self.tone(word(end, "tone")), b + 1.0);
                y += small * 1.35;
            }
            bottom = bottom.max(y);
        }
        vec2(width, bottom - at.y)
    }

    fn numbers(&mut self, ui: &mut Ui, node: &Node, at: Pos2, width: f32) -> Vec2 {
        let detail = &self.doc["detail"];
        let mut all: Vec<&Value> = list(detail, "numbers").iter().collect();
        if node.style == As::Rows {
            all.extend(list(detail, "facts"));
        }
        all.truncate(if node.style == As::Text { 3 } else { node.most.unwrap_or(4) });
        let (size, small) = (self.look.text_size, self.look.small);
        match node.style {
            As::Text => {
                let each = width / all.len().max(1) as f32;
                for (n, item) in all.iter().enumerate() {
                    let rect = Rect::from_min_size(pos2(at.x + each * n as f32, at.y), vec2(each, size * 1.35));
                    match n {
                        0 => _ = self.text(ui, rect.min, word(item, "text"), size, 600, self.ink(), each),
                        _ if n + 1 == all.len() => _ = self.right(ui, rect.right_top(), word(item, "text"), size, 600, self.ink()),
                        _ => self.centred(ui, rect, word(item, "text"), size, 600, self.ink()),
                    }
                }
                vec2(width, size * 1.35)
            }
            As::Dials => {
                let side = node.size.unwrap_or(92.0);
                let gap = node.gap.unwrap_or(14.0);
                for (n, item) in all.iter().enumerate() {
                    self.dial(ui, pos2(at.x + (side + gap) * n as f32, at.y), side, item);
                }
                vec2((side + gap) * all.len() as f32 - gap, side + 4.0 + small.min(12.0) * 1.35)
            }
            As::Rows => {
                let high = size * 1.35 + 15.0;
                for (n, item) in all.iter().enumerate() {
                    let y = at.y + high * n as f32;
                    let wide = self.right(ui, pos2(at.x + width, y + 7.0), word(item, "text"), size, 600, self.ink());
                    self.text(ui, pos2(at.x, y + 7.0), word(item, "title"), size, 400, self.muted(), width - wide - 8.0);
                    ui.painter().rect_filled(Rect::from_min_size(pos2(at.x, y + high - 1.0), vec2(width, 1.0)), 0, white(0.09));
                }
                vec2(width, high * all.len() as f32)
            }
            _ => {
                let large = node.size.unwrap_or(20.0);
                let tile = vec2((width - 8.0) / 2.0, (small + large) * 1.35 + 18.0);
                for (n, item) in all.iter().enumerate() {
                    let rect = Rect::from_min_size(at + vec2((n % 2) as f32 * (tile.x + 8.0), (n / 2) as f32 * (tile.y + 8.0)), tile);
                    ui.painter().rect_filled(rect, corner(self.look.tile, tile), color(self.look.fill));
                    self.text(ui, rect.min + vec2(12.0, 9.0), word(item, "title"), small, 400, self.muted(), tile.x - 24.0);
                    self.text(ui, rect.min + vec2(12.0, 9.0 + small * 1.35), word(item, "text"), large, 600, self.ink(), tile.x - 24.0);
                }
                let rows = all.len().div_ceil(2) as f32;
                vec2(width, rows * (tile.y + 8.0) - 8.0)
            }
        }
    }

    /// A number on a dial, or the way it points.
    fn dial(&self, ui: &Ui, at: Pos2, side: f32, item: &Value) {
        let centre = at + Vec2::splat(side / 2.0);
        let by = side / 100.0;
        let turn = item["turn"].as_f64();
        let arc = |share: f32, ink: Color32| {
            let points = (0..=48).map(|n| 135.0 + 270.0 * share * n as f32 / 48.0).map(|a: f32| centre + 42.0 * by * Vec2::angled(a.to_radians())).collect();
            ui.painter().add(Shape::line(points, Stroke::new(5.0 * by, ink)));
        };
        if let Some(turn) = turn {
            for n in 0..24 {
                let way = Vec2::angled((n as f32 * 15.0).to_radians());
                ui.painter().line_segment([centre + way * 39.5 * by, centre + way * 44.5 * by], Stroke::new(1.5, white(0.16)));
            }
            // (Lucide's aircraft flies to the upper right)
            let icon = Icon::Plane.at((36.0 * by).round(), STROKE_THIN).rotated((turn as f32 - 45.0).to_radians());
            icons::paint(ui.painter(), Rect::from_center_size(centre, icon.size_vec()), icon, color(self.look.accent));
        } else {
            arc(1.0, white(0.16));
            let share = number(item, "share").clamp(0.0, 1.0);
            if share > 0.005 {
                arc(share, color(self.look.accent));
            }
            let large = (side * 0.2).round();
            let line = |y: f32| Rect::from_center_size(pos2(centre.x, y), vec2(side, 14.0));
            self.centred(ui, line(centre.y - 6.0 * by), word(item, "value"), large, 700, self.ink());
            self.centred(ui, line(centre.y + 13.0 * by), word(item, "unit"), 12.0, 400, self.muted());
        }
        let label = if turn.is_some() { format!("{} {}", word(item, "title"), word(item, "value")) } else { word(item, "title").to_owned() };
        let small = self.look.small.min(12.0);
        self.centred(ui, Rect::from_min_size(at + vec2(-6.0, side + 4.0), vec2(side + 12.0, small * 1.35)), &label, small, 400, self.muted());
    }

    /// The altitude over the flight, read by pointing at it.
    fn chart(&mut self, ui: &mut Ui, id: Id, at: Pos2, plot: Vec2) -> Vec2 {
        let chart = &self.doc["detail"]["chart"];
        let (size, small) = (self.look.text_size, self.look.small);
        let line = size * 1.35;
        let points = list(chart, "points");
        let mut said = word(chart, "zone");
        self.text(ui, at, "Altitude", size, 600, self.ink(), plot.x);
        if let Some(empty) = chart["empty"].as_str() {
            let galley = ui.painter().layout_job(text::wrapped(empty, &Style::ui(small, 400, self.muted()), plot.x));
            let took = vec2(plot.x, line + 2.0 + galley.size().y);
            ui.painter().galley(at + vec2(0.0, line + 2.0), galley, self.muted());
            return took;
        }
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            self.right(ui, pos2(at.x + plot.x, at.y + (size - small) * 0.675), said, small, 400, self.muted());
            return vec2(plot.x, line);
        };
        let rect = Rect::from_min_size(pos2(at.x, at.y + line + 5.0), plot);
        let (from, top) = (number(first, "t"), number(chart, "top").max(1.0));
        let span = (number(last, "t") - from).max(1.0);
        let on = |p: &Value| pos2(rect.left() + (number(p, "t") - from) / span * plot.x, rect.bottom() - number(p, "altitude") / top * plot.y);
        for n in 1..3 {
            ui.painter().rect_filled(Rect::from_min_size(pos2(rect.left(), rect.top() + plot.y * n as f32 / 3.0), vec2(plot.x, 1.0)), 0, white(0.12));
        }
        let curve: Vec<Pos2> = points.iter().map(on).collect();
        let accent = color(self.look.accent);
        let mut under = egui::Mesh::default();
        for (n, p) in curve.iter().enumerate() {
            under.colored_vertex(*p, accent.gamma_multiply(0.25));
            under.colored_vertex(pos2(p.x, rect.bottom()), accent.gamma_multiply(0.25));
            if let Some(n) = n.checked_sub(1) {
                let n = n as u32 * 2;
                under.add_triangle(n, n + 1, n + 2);
                under.add_triangle(n + 1, n + 2, n + 3);
            }
        }
        ui.painter().add(under);
        ui.painter().add(Shape::line(curve, Stroke::new(2.0, accent)));
        let r = ui.interact(rect, id, Sense::hover());
        r.widget_info(|| WidgetInfo::labeled(Role::Image, true, format!("Altitude. {}", word(chart, "summary"))));
        if let Some(pointer) = r.hover_pos() {
            let near = points.iter().min_by(|a, b| (on(a).x - pointer.x).abs().total_cmp(&(on(b).x - pointer.x).abs())).unwrap_or(first);
            said = word(near, "text");
            ui.painter().circle_filled(on(near), 4.0, accent);
        }
        self.right(ui, pos2(at.x + plot.x, at.y + (size - small) * 0.675), said, small, 400, self.muted());
        // each time in the middle of its place, those that would touch the one before left out
        let mut end = f32::MIN;
        for tick in list(chart, "xTicks") {
            let text = word(tick, "text");
            let wide = self.width(ui, text, small, 400);
            let x = (rect.left() + (number(tick, "at") - from) / span * plot.x - wide / 2.0).clamp(rect.left(), (rect.right() - wide).max(rect.left()));
            if x >= end {
                self.text(ui, pos2(x, rect.bottom() + 5.0), text, small, 400, self.muted(), wide + 1.0);
                end = x + wide + 1.0;
            }
        }
        vec2(plot.x, line + 10.0 + plot.y + small * 1.35)
    }

    /// Where it left, where it is, where it lands.
    fn timeline(&mut self, ui: &mut Ui, at: Pos2, width: f32) -> Vec2 {
        let steps = list(&self.doc["detail"], "timeline");
        let (large, small) = (self.look.text_size + 1.0, self.look.small + 1.0);
        let accent = color(self.look.accent);
        let mut y = at.y;
        for (n, step) in steps.iter().enumerate() {
            let state = word(step, "state");
            let last = n + 1 == steps.len();
            let (note, rest) = (word(step, "note"), word(step, "rest"));
            let high = large * 1.35 + if note.is_empty() && rest.is_empty() { 0.0 } else { small * 1.35 + 1.0 } + if last { 0.0 } else { 16.0 };
            if !last {
                ui.painter().rect_filled(Rect::from_min_size(pos2(at.x + 10.5, y + 10.0), vec2(3.0, high)), 0, if state == "ahead" { white(0.22) } else { accent });
            }
            let side = if state == "now" { 20.0 } else { 14.0 };
            let dot = pos2(at.x + 12.0, y + 3.0 + side / 2.0);
            if state == "ahead" {
                ui.painter().circle(dot, side / 2.0 - 1.5, Color32::from_rgb(0x0c, 0x12, 0x24), Stroke::new(3.0, Color32::from_rgb(0x8c, 0x97, 0xa8)));
            } else {
                ui.painter().circle_filled(dot, side / 2.0, accent);
            }
            if state == "now" {
                icons::paint(ui.painter(), Rect::from_center_size(dot, Vec2::splat(13.0)), Icon::Plane.at(13.0, 2.0).rotated(-std::f32::consts::FRAC_PI_4), color(self.look.on_accent));
            }
            let x = at.x + 36.0;
            let wide = self.right(ui, pos2(at.x + width, y), word(step, "value"), large, 600, self.ink());
            self.text(ui, pos2(x, y), word(step, "title"), large, 600, self.ink(), width - 44.0 - wide);
            let under = pos2(x, y + large * 1.35 + 1.0);
            let first = self.text(ui, under, note, small, 400, self.tone(word(step, "tone")), width - 36.0).x;
            let rest = if note.is_empty() || rest.is_empty() { rest.to_owned() } else { format!(" · {rest}") };
            self.text(ui, pos2(under.x + first, under.y), &rest, small, 400, self.muted(), width - 36.0 - first);
            y += high;
        }
        vec2(width, y - at.y)
    }

    fn actions(&mut self, ui: &mut Ui, id: Id, at: Pos2, width: f32) -> Vec2 {
        let detail = &self.doc["detail"];
        let button = self.look.button;
        let size = self.look.text_size;
        let mut right = at.x + width;
        let mut put = |draw: &mut Self, ui: &Ui, label: &str| {
            let wide = draw.width(ui, label, size, 400) + 28.0;
            right -= wide + 8.0;
            draw.press(ui, id.with(label), Rect::from_min_size(pos2(right + 8.0, at.y), vec2(wide, button)), Press::Plain, None, label, label)
        };
        if let Some(url) = detail["link"]["url"].as_str().filter(|_| word(detail, "kind") != "flight") && put(self, ui, word(&detail["link"], "title")) {
            ui.ctx().open_url(OpenUrl::new_tab(url));
        }
        if detail["canReload"] == true && put(self, ui, "Reload") {
            self.send("reload");
        }
        if word(detail, "kind") == "flight" {
            for (label, tab) in [("Aircraft", "aircraft"), ("Route", "route")] {
                if put(self, ui, label) {
                    self.send_id("tab", tab);
                }
            }
        }
        let room = right - at.x;
        if detail["following"].is_boolean() {
            self.follow(ui, id.with("follow"), at, Some(room), false);
        } else if detail["canShow"] == true && self.press(ui, id.with("show"), Rect::from_min_size(at, vec2(room, button)), Press::Go, None, "Show on map", "Show on map") {
            self.send("showAirport");
        }
        vec2(width, button)
    }

    /// Everything else there is to know, under headings of its own.
    fn sections(&mut self, ui: &mut Ui, id: Id, at: Pos2, width: f32) -> Vec2 {
        let detail = &self.doc["detail"];
        let (size, small) = (self.look.text_size, self.look.small);
        let mut y = at.y;
        let tabs = list(detail, "tabs");
        if !tabs.is_empty() {
            let rect = Rect::from_min_size(at, vec2(width, self.segments_height()));
            if let Some(tab) = self.segments(ui, id.with("tabs"), rect, tabs, word(detail, "tab")) {
                self.send_id("tab", &tab);
            }
            y = rect.bottom() + 8.0;
        }
        let export = &detail["chart"]["export"];
        if export.is_object() && !tabs.is_empty() {
            let mut x = at.x;
            let on = export["enabled"] == true;
            x += self.text(ui, pos2(x, y + (self.look.button - size * 1.35) / 2.0), word(export, "title"), size, 400, self.muted(), width).x + 8.0;
            for format in list(export, "formats") {
                let label = word(format, "title");
                let rect = Rect::from_min_size(pos2(x, y), vec2(self.width(ui, label, size, 400) + 28.0, self.look.button));
                x = rect.right() + 6.0;
                if on && self.press(ui, id.with(("export", label)), rect, Press::Plain, None, label, word(format, "hint")) {
                    self.send_id("export", word(format, "id"));
                }
            }
            y += self.look.button + 8.0;
        }
        let para = |ui: &Ui, y: &mut f32, words: &str| {
            if !words.is_empty() {
                let galley = ui.painter().layout_job(text::wrapped(words, &Style::ui(small, 400, color(self.look.muted)), width));
                ui.painter().galley(pos2(at.x, *y), galley.clone(), Color32::WHITE);
                *y += galley.size().y + 6.0;
            }
        };
        para(ui, &mut y, word(detail, "note"));

        let board = &detail["board"];
        let mut sections: Vec<Value> = list(detail, "sections").to_vec();
        if board.is_object() {
            let arrivals = word(board, "mode") == "arrivals";
            let ways = [json!({ "id": "departures", "title": "Departures" }), json!({ "id": "arrivals", "title": "Arrivals" })];
            let rect = Rect::from_min_size(pos2(at.x, y), vec2(width, self.segments_height()));
            if let Some(mode) = self.segments(ui, id.with("board"), rect, &ways, if arrivals { "arrivals" } else { "departures" }) {
                self.send_id("boardMode", &mode);
            }
            y = rect.bottom() + 8.0;
            let mut rows: Vec<Value> = list(board, "rows")
                .iter()
                .map(|r| {
                    let note = [word(r, "subtitle"), word(r, "note")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
                    json!({ "label": format!("{}  {}", word(r, "time"), word(r, "title")), "note": note, "value": word(r, "status"), "tone": r["tone"], "do": if r["enabled"] == true { json!("boardPick") } else { Value::Null }, "id": r["id"] })
                })
                .collect();
            let plain = |label: &str, then: Option<&str>| json!({ "label": label, "value": "", "do": then });
            match word(board, "phase") {
                "loading" => rows.push(plain("Loading…", None)),
                "empty" => rows.push(plain("No flights listed.", None)),
                "failed" => rows.push(plain("Couldn't load the board. Try again", Some("boardRetry"))),
                _ => {}
            }
            if board["more"] == true {
                rows.push(plain(if board["busy"] == true { "Loading…" } else { "Show more" }, Some("boardMore")));
            }
            sections.push(json!({ "title": "", "rows": rows }));
        }
        for (s, section) in sections.iter().enumerate() {
            let title = word(section, "title");
            if !title.is_empty() {
                y += 8.0;
                y += self.text(ui, pos2(at.x, y), title, size, 600, self.ink(), width).y + 4.0;
            }
            for (n, row) in list(section, "rows").iter().enumerate() {
                y += self.fact(ui, id.with((s, n)), pos2(at.x, y), width, row);
            }
            let ink = self.muted();
            let note = word(section, "note");
            if !note.is_empty() {
                let galley = ui.painter().layout_job(text::wrapped(note, &Style::ui(small, 400, ink), width));
                y += 4.0;
                ui.painter().galley(pos2(at.x, y), galley.clone(), ink);
                y += galley.size().y + 6.0;
            }
        }
        vec2(width, y - at.y)
    }

    /// A line of the details; pressing it does what it says. Answers its height.
    fn fact(&mut self, ui: &mut Ui, id: Id, at: Pos2, width: f32, row: &Value) -> f32 {
        let (size, small) = (self.look.text_size, self.look.small);
        let (label, value, note) = (word(row, "label"), word(row, "value"), word(row, "note"));
        let dim = |c: Color32| if row["dim"] == true { c.gamma_multiply(0.55) } else { c };
        let (then, url) = (row["do"].as_str(), row["url"].as_str());
        let tone = if word(row, "tone").is_empty() { self.ink() } else { self.tone(word(row, "tone")) };
        let ink = if then.is_some() || url.is_some() { self.ink() } else { self.muted() };
        let indent = if row["swatch"].is_object() { 38.0 } else { 0.0 };
        let lay = |text: &str, size: f32, weight: u16, ink: Color32, most: f32| ui.painter().layout_job(text::wrapped(text, &Style::ui(size, weight, ink), most));
        let right = lay(value, size, 600, dim(tone), width * 0.6);
        let left = lay(if label.is_empty() { note } else { label }, if label.is_empty() { small } else { size }, 400, dim(ink), width - indent - right.size().x - 8.0);
        let under = lay(if label.is_empty() { "" } else { note }, small, 400, dim(self.muted()), width - indent - right.size().x - 8.0);
        let below = if label.is_empty() || note.is_empty() { 0.0 } else { under.size().y + 1.0 };
        let high = (left.size().y + below).max(right.size().y) + 14.0;
        let rect = Rect::from_min_size(at, vec2(width, high));
        if then.is_some() || url.is_some() {
            let r = self.hit(ui, id, rect, &format!("{label} {value}"), None);
            if r.hovered() {
                ui.painter().rect_filled(rect.expand2(vec2(6.0, 0.0)), 6, white(0.05));
            }
            if r.clicked() {
                match (then, url) {
                    (Some(then), _) => self.sent.push(json!({ "do": then, "id": row["id"] })),
                    (_, Some(url)) => ui.ctx().open_url(OpenUrl::new_tab(url)),
                    _ => {}
                }
            }
        } else {
            ui.interact(rect, id, Sense::hover()).widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{label} {value} {note}")));
        }
        if let Some(colors) = row["swatch"]["colors"].as_array() {
            let colors: Vec<Color32> = colors.iter().filter_map(|c| Color32::from_hex(c.as_str()?).ok()).collect();
            let y = at.y + 7.0 + size * 0.675;
            let dashes = if row["swatch"]["dashed"] == true { 3 } else { 1 };
            for n in 0..colors.len().max(1) * dashes {
                let each = 28.0 / (colors.len().max(1) * dashes) as f32;
                let part = Rect::from_min_size(pos2(at.x + each * n as f32, y - 1.5), vec2(if dashes > 1 { each * 0.6 } else { each }, 3.0));
                ui.painter().rect_filled(part, 1, colors.get(n / dashes).copied().unwrap_or(Color32::WHITE));
            }
        }
        let y = at.y + 7.0;
        ui.painter().galley(pos2(at.x + width - right.size().x, y), right, Color32::WHITE);
        let next = y + left.size().y + 1.0;
        ui.painter().galley(pos2(at.x + indent, y), left, Color32::WHITE);
        ui.painter().galley(pos2(at.x + indent, next), under, Color32::WHITE);
        high
    }

    // ---- the map, and what opens over it -------------------------------------------------------

    fn map_buttons(&mut self, ui: &mut Ui, node: &Node, id: Id, at: Pos2) -> Vec2 {
        let side = self.look.button;
        let step = if node.style == As::Tall { vec2(0.0, side + node.gap.unwrap_or(2.0)) } else { vec2(side + node.gap.unwrap_or(2.0), 0.0) };
        // a phone's fingers zoom
        let most = node.most.unwrap_or(5).min(if self.phone { 3 } else { 5 });
        let count = if most > 3 { 5 } else { most.max(2) };
        let rect = |n: usize| Rect::from_min_size(at + step * n as f32, Vec2::splat(side));
        if self.press(ui, id.with(0), rect(0), Press::Bare, Some(Icon::Map), "", "Map style and settings") {
            self.settings = Some(self.state.shortcuts.menu() != Some(Menu::Settings));
        }
        let tilted = self.doc["tilted"] == true;
        if self.press(ui, id.with(1), rect(1), Press::Bare, None, if tilted { "2D" } else { "3D" }, if tilted { "Look straight down (T)" } else { "Tilt to 3D (T)" }) {
            self.send("tilt");
        }
        if count > 2 {
            let needle = Icon::Navigation2.at(18.0, STROKE_THIN).rotated(-number(self.doc, "bearing").to_radians());
            if self.press_turned(ui, id.with(2), rect(2), Press::Bare, Some(needle), "", "North up (N)") {
                self.send("north");
            }
        }
        if count > 3 {
            for (n, icon, name, by) in [(3, Icon::Plus, "Zoom in (+)", 1), (4, Icon::Minus, "Zoom out (-)", -1)] {
                if self.press(ui, id.with(n), rect(n), Press::Bare, Some(icon), "", name) {
                    self.send_value("zoom", json!(by));
                }
            }
        }
        step * (count - 1) as f32 + Vec2::splat(side)
    }

    /// The filters or the settings, in a card over the panels.
    fn overlay(&mut self, ctx: &Context, room: Vec2, shift: f32, now_ms: f64, actions: &mut Vec<Action>) -> Option<LayerId> {
        let filters = self.state.shortcuts.filters_open();
        if !filters && self.state.shortcuts.menu() != Some(Menu::Settings) {
            return None;
        }
        let id = Id::unique("rustradar::themed::card");
        let rect = if self.phone {
            let height = (room.y - 60.0 - shift).min(640.0);
            Rect::from_min_size(pos2(8.0, room.y - 8.0 - height), vec2(room.x - 16.0, height))
        } else {
            let height = CARD.y.min(room.y - 70.0);
            Rect::from_min_size(pos2(room.x - 14.0 - CARD.x, 56.0), vec2(CARD.x, height))
        }
        .translate(vec2(self.left, 0.0));
        let look = self.look;
        Area::new(id).order(Order::Middle).fixed_pos(rect.min).constrain_to(ctx.viewport_rect()).constrain(false).fade_in(false).show(ctx, |ui| {
            ui.allocate_rect(rect, Sense::click_and_drag());
            let round = corner(look.radius.min(20.0), rect.size());
            ui.painter().add(Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(theme::alpha(0.38)) }.as_shape(rect, round));
            ui.painter().rect_filled(rect, round, color(look.panel).to_opaque());
            ui.painter().rect_stroke(rect, round, Stroke::new(1.0, color(look.border)), StrokeKind::Inside);
            let mut child = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 6.0))));
            let ui = &mut child;
            let head = Rect::from_min_size(ui.max_rect().min, vec2(ui.max_rect().width(), look.button));
            if !filters {
                self.text(ui, pos2(head.left() + 10.0, head.center().y - 11.5), "Settings", 17.0, 700, self.ink(), 200.0);
                let cross = Rect::from_min_size(pos2(head.right() - look.button, head.top()), Vec2::splat(look.button));
                if self.press(ui, id.with("close"), cross, Press::Bare, Some(Icon::X), "", "Close") {
                    self.settings = Some(false);
                }
            }
            let body = Rect::from_min_max(pos2(head.left(), if filters { head.top() } else { head.bottom() + 4.0 }), ui.max_rect().max);
            let mut child = ui.new_child(UiBuilder::new().id_salt(filters).max_rect(body));
            if filters {
                let mode = self.state.persisted.settings.mode;
                if let Some(slot) = Slots::APP.filters(mode) {
                    child.set_max_height(body.height());
                    slot(&mut child, &mut Pass { state: self.state, now_ms, actions });
                }
            } else {
                scroll(&mut child).id_salt("settings").show(&mut child, |ui| {
                    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 0)).show(ui, |ui| self.settings_list(ui));
                });
            }
        });
        Some(LayerId::new(Order::Middle, id))
    }

    fn settings_list(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
        let label = |ui: &mut Ui, words: &str, style: Style| {
            if !words.is_empty() {
                ui.add(egui::Label::new(text::wrapped(words, &style, ui.available_width())));
            }
        };
        let title = Style::ui(self.look.text_size, 600, self.ink());
        let hint = Style::ui(self.look.small, 400, self.muted());
        let now = word(self.doc, "mode");
        label(ui, "Also show", title);
        for mode in list(self.doc, "modes").iter().filter(|m| word(m, "id") != now) {
            let mut on = mode["shown"] == true;
            let was = on;
            ToggleRow::new(word(mode, "id"), word(mode, "title")).show(ui, &mut on);
            if on != was {
                self.send_id("alsoShow", word(mode, "id"));
            }
        }
        for group in list(self.doc, "settings") {
            ui.add_space(4.0);
            label(ui, word(group, "title"), title);
            for item in list(group, "items") {
                let id = word(item, "id");
                match word(item, "kind") {
                    "toggle" => {
                        let mut on = item["on"] == true;
                        let was = on;
                        ToggleRow::new(id, word(item, "title")).hint(word(item, "hint")).show(ui, &mut on);
                        if on != was {
                            self.sent.push(json!({ "do": "set", "id": id, "on": on }));
                        }
                    }
                    "choice" => {
                        let options = list(item, "options");
                        let current = word(item, "value");
                        label(ui, word(item, "title"), title.weight(400));
                        let shown = options.iter().find(|o| word(o, "id") == current).map_or("", |o| word(o, "title"));
                        let r = ComboBox::from_id_salt(id).width(ui.available_width()).selected_text(shown).show_ui(ui, |ui| {
                            for option in options {
                                if ui.selectable_label(word(option, "id") == current, word(option, "title")).clicked() {
                                    self.sent.push(json!({ "do": "set", "id": id, "value": word(option, "id") }));
                                }
                            }
                        });
                        r.response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, format!("{}, {shown}", word(item, "title"))));
                        label(ui, word(item, "hint"), hint);
                    }
                    "slider" => {
                        let mut value = f64::from(number(item, "number"));
                        let was = value;
                        label(ui, word(item, "title"), title.weight(400));
                        let r = Range::new(id, f64::from(number(item, "min")), f64::from(number(item, "max")), 1.0).show(ui, &mut value);
                        r.widget_info(|| WidgetInfo::slider(true, value, word(item, "title")));
                        label(ui, &format!("{value:.0}×. {}", word(item, "hint")), hint);
                        if value != was {
                            self.sent.push(json!({ "do": "set", "id": id, "value": value }));
                        }
                    }
                    "button" => {
                        if Button::text_only(word(item, "title")).enabled(item["enabled"] != false).show(ui).clicked() {
                            self.send_id("press", id);
                        }
                    }
                    kind => debug_assert!(false, "no such setting: {kind}"),
                }
            }
            label(ui, word(group, "note"), hint);
        }
        ui.add_space(4.0);
        for (title, what) in [("API keys and Flightradar24 login", "keys"), ("Keyboard shortcuts", "help")] {
            if Button::text_only(title).show(ui).clicked() {
                self.send(what);
                self.settings = Some(false);
            }
        }
        ui.add_space(12.0);
    }
}

/// A scrolling part, its bar over it.
fn scroll(ui: &mut Ui) -> ScrollArea {
    let s = ui.spacing_mut();
    s.item_spacing = Vec2::ZERO;
    s.scroll.floating = true;
    s.scroll.fade.strength = 0.0;
    ScrollArea::vertical().auto_shrink([false, false])
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::{LiveFlight, Ship, Train};
    use rustradar_map::gpu::Gpu;

    use super::*;
    use crate::state::shortcuts::Open;
    use crate::state::theme::Shown;
    use crate::state::flight::SelectOptions;
    use crate::{Options, headless};

    /// The interface pressed at `at`; what that asked for.
    fn pressed(themed: &mut Themed, ctx: &Context, state: &AppState, at: Pos2) -> Vec<Action> {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frames(themed, ctx, state, [vec![], vec![], vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)], vec![]])
    }

    /// The interface in a window, a frame for each of `events`, all at one moment; what they asked for.
    fn frames<const N: usize>(themed: &mut Themed, ctx: &Context, state: &AppState, events: [Vec<egui::Event>; N]) -> Vec<Action> {
        let mut asked = Vec::new();
        for events in events {
            let mut actions = Vec::new();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))), events, ..Default::default() };
            ctx.run_ui(input, |ui| _ = themed.ui(ui.ctx(), state, 0.0, &mut actions)).textures_delta.clear();
            asked.extend(actions);
        }
        asked
    }

    #[test]
    fn what_is_pressed_is_asked_for() {
        let ctx = Context::default();
        theme::apply(&ctx);
        let mut themed = Themed::new(&ctx);
        let mut s = AppState::new(crate::state::Startup::default(), None, None, None, rustradar_scene::camera::ViewState::INITIAL, [1200.0, 750.0]);
        s.persisted.settings.theme = "side-cards".into();
        assert_eq!(pressed(&mut themed, &ctx, &s, pos2(246.0, 132.0)), [Action::SetMode(rustradar_core::settings::Mode::Ships)]);
        assert_eq!(pressed(&mut themed, &ctx, &s, pos2(277.0, 90.0)), [Action::ToggleOpen(Open::Filters)]);
        // the map's first button, right of nothing picked: the settings
        assert_eq!(pressed(&mut themed, &ctx, &s, pos2(1030.0, 35.0)), [Action::SetMenu(Some(Menu::Settings))]);
    }

    /// A row under the pointer makes no new document; a list that comes to be shown does, at once.
    #[test]
    fn a_new_document_is_made_only_when_it_shows() {
        let ctx = Context::default();
        theme::apply(&ctx);
        let mut themed = Themed::new(&ctx);
        let demo = crate::state::Startup { demo: true, ..Default::default() };
        let mut s = AppState::new(demo, None, None, None, rustradar_scene::camera::ViewState::INITIAL, [1200.0, 750.0]);
        s.persisted.settings.mode = Mode::Trains;
        s.poll(0.0);
        let rows = |themed: &Themed| list(&themed.document["list"], "rows").len();
        assert_eq!((frames(&mut themed, &ctx, &s, [vec![], vec![]]), rows(&themed)), (vec![], 0));
        s.persisted.settings.theme = "side-cards".into();
        assert_eq!((frames(&mut themed, &ctx, &s, [vec![], vec![]]), rows(&themed)), (vec![], 6));
        let over = frames(&mut themed, &ctx, &s, [vec![egui::Event::PointerMoved(pos2(150.0, 260.0))], vec![]]);
        assert!(matches!(over[..], [Action::HoverTrain(Some(_)), ..]), "{over:?}");
        assert_eq!(themed.due_ms, EVERY_MS);
    }

    /// A theme of the user's own can leave a chart no room, or less than none.
    #[test]
    fn a_chart_with_no_room_is_drawn_all_the_same() {
        let ctx = Context::default();
        theme::apply(&ctx);
        let s = AppState::new(crate::state::Startup::default(), None, None, None, rustradar_scene::camera::ViewState::INITIAL, [1200.0, 750.0]);
        let doc = json!({ "detail": { "chart": {
            "points": [{ "t": 0, "altitude": 0 }, { "t": 280, "altitude": 38_000 }], "top": 45_000,
            "xTicks": [{ "at": 0, "text": "14:00" }, { "at": 280, "text": "20:00" }],
        } } });
        for width in [-60.0, 0.0, 5.0, 300.0] {
            let mut draw = Draw { left: 0.0, look: &s.look(), doc: &doc, state: &s, phone: false, sizes: &mut HashMap::new(), sent: Vec::new(), settings: None, focus: false, top: None };
            let mut took = Vec2::ZERO;
            ctx.run_ui(Default::default(), |ui| took = draw.chart(ui, Id::unique("chart"), pos2(20.0, 20.0), vec2(width, 74.0))).textures_delta.clear();
            assert_eq!(took.x, width);
        }
    }

    /// `RUSTRADAR_POSE=1 RUSTRADAR_POSES=FOLDER`: every theme as egui draws it, to hold beside its
    /// drawing. `RUSTRADAR_POSE_ONLY`: only the pictures whose name has this in it.
    #[test]
    #[ignore = "writes pictures"]
    fn draws_the_poses() {
        let folder = std::path::PathBuf::from(std::env::var_os("RUSTRADAR_POSES").expect("RUSTRADAR_POSES"));
        let only = std::env::var("RUSTRADAR_POSE_ONLY").unwrap_or_default();
        let gpu = Gpu::headless().expect("a graphics driver");
        for theme in rustradar_core::theme::THEMES.iter() {
            for (window, size) in [("wide", [1200, 750]), ("small", [900, 600]), ("phone", [390, 844]), ("side", [844, 390])] {
                for case in ["picked", "none", "details", "browse", "fold", "mapOnly", "filters", "settings", "ship", "train", "airport", "dev"] {
                    let name = format!("{}-{window}-{case}", theme.id);
                    if !name.contains(&only) {
                        continue;
                    }
                    let options = Options { size: Some(size), scale: Some(2.0), ui: true, fixture: std::env::var_os("RUSTRADAR_POSE_FIXTURE").map(Into::into), ..Options::default() };
                    let shot = headless::render_on_with(&gpu, &options, |s| {
                        s.persisted.settings.theme = theme.id.as_str().into();
                        if !matches!(case, "none" | "browse" | "filters" | "settings" | "ship" | "train" | "airport" | "dev") {
                            let hint = LiveFlight { id: 7, callsign: "KLM794".into(), origin: "GRU".into(), destination: "AMS".into(), lat: 28.0, lon: -10.0, alt: 37_000, speed: 522, ..Default::default() };
                            s.select_flight(Some(7), SelectOptions { hint: Some(hint), ..Default::default() }, 0.0);
                            s.themes.follow(s.picked());
                        }
                        match case {
                            "details" => _ = s.themes.show(Shown::Details, true),
                            "browse" => _ = s.themes.show(Shown::Browsing, true),
                            "fold" => _ = s.themes.show(Shown::Folded, true),
                            "mapOnly" => _ = s.themes.show(Shown::MapOnly, true),
                            "filters" => _ = s.apply(Action::Open(Open::Filters, true), 0.0),
                            "settings" => _ = s.set_menu(Some(Menu::Settings)),
                            "ship" => {
                                s.persisted.settings.mode = Mode::Ships;
                                s.select_ship(Some(Ship { id: 1, name: "STENA GERMANICA".into(), lat: 57.7, lon: 11.93, kind: 6, heading: Some(90.0), dims: Some([200, 40, 15, 14]), ..Default::default() }), 0.0);
                                s.themes.follow(s.picked());
                            }
                            "train" => {
                                s.trains = crate::state::trains::Trains::demo();
                                s.persisted.settings.mode = Mode::Trains;
                                let train = serde_json::json!({ "id": "trafikverket:2026-06-21:1", "source": "trafikverket", "name": "Pendeltåg 1", "kind": "suburban", "lat": 59.3, "lon": 18.0, "heading": 90.0, "speedKmh": 60.0, "destination": "Södertälje centrum", "operator": "SL", "delayMinutes": 4, "positionUnix": 0, "frames": [] });
                                s.select_train(Some(serde_json::from_value::<Train>(train).expect("a train")), 0.0);
                                s.themes.follow(s.picked());
                            }
                            "airport" => s.open_airport("ARN", 0.0),
                            "dev" => _ = s.set_open(Open::Dev, true),
                            _ => {}
                        }
                    });
                    shot.expect("drawn").image.save_png(&folder.join(format!("e-{name}.png"))).expect("written");
                }
            }
        }
    }
}
