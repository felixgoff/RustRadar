//! The sidebar's lists, one per focus (doc 06 §14–16): the shell's list slots
//! ([`super::shell::Slots::aircraft_list`], `train_list`, `ship_list`).
//!
//! What the lists share lives here: the trains' and the ships' lists are one component in two
//! words (`TrainList.svelte`, `ShipList.svelte`: the header, the sort, the placeholders, the
//! messages and the notes), and the placeholder rows are the most tracked flights' too.

pub mod flights;
pub mod ships;
pub mod trains;

use egui::{Color32, Id, Pos2, Rect, Sense, Ui, Vec2};
use rustradar_core::geo::Rgb;
use rustradar_core::text::group_thousands;
use rustradar_core::trains::LatLon;
use rustradar_scene::camera::ViewState;

use super::panel;
use super::text::{self, Style};
use super::theme;
use super::widgets::button::Button;
use super::widgets::segmented::{Choice, Segmented};
use super::widgets::{skeleton, tooltip};

/// Rows drawn at most: a long list is narrowed with the search, not scrolled through.
pub const LIMIT: usize = 150;
/// The sort's tooltip.
pub const SORT_TOOLTIP: &str = "Distance is from the centre of the map";

/// The header's and the sort's padding at the sides and below (`padding: 0 var(--space-2)
/// var(--space-2)`).
pub const PAD: f32 = theme::SPACE_2;
/// How far the count's line box starts below the title's (their baselines lined up: Chromium's
/// layout of today's markup).
pub const HINT_DROP: f32 = 2.0;
/// A row's padding, and its grid gaps: across, and between the two lines (`gap: 2px
/// var(--space-2)`).
pub const ROW_PAD: f32 = theme::SPACE_2;
pub const ROW_GAP: Vec2 = Vec2::new(theme::SPACE_2, 2.0);
/// The swatch's side and its gap to the name (`.name { gap: var(--space-2) }`).
pub const SWATCH: f32 = 8.0;
pub const NAME_GAP: f32 = theme::SPACE_2;
/// The second line's indent.
pub const SUB_INDENT: f32 = 16.0;
/// The placeholder rows: how many, and their skeletons' heights (the first line's, the second's).
pub const SKELETON_ROWS: usize = 6;
pub const SKELETON_HEIGHT: f32 = 12.0;
pub const SKELETON_WIDE_HEIGHT: f32 = 10.0;
/// The message's padding and the gap between its parts (`.message`).
pub const MESSAGE_PAD: f32 = theme::SPACE_2;
pub const MESSAGE_GAP: f32 = theme::SPACE_3;
/// The notes' padding: top and sides, bottom (`padding: var(--space-2) var(--space-2)
/// var(--space-1)`).
pub const NOTE_PAD: f32 = theme::SPACE_2;
pub const NOTE_PAD_BOTTOM: f32 = theme::SPACE_1;

/// The title (`h2`: 14 px at 650).
pub const fn title_style() -> Style {
    Style::ui(theme::TEXT_BASE, theme::WEIGHT_BADGE, theme::TEXT_1)
}

/// The count on the header's right (`.hint.data`: Mono 12 px `--text-3`).
pub const fn hint_style() -> Style {
    Style::data(theme::TEXT_SM, theme::WEIGHT_REGULAR, theme::TEXT_3)
}

/// The second line (`.sub`: 12 px `--text-2`), and its quiet part (`--text-3`).
pub const fn sub_style(quiet: bool) -> Style {
    Style::ui(theme::TEXT_SM, theme::WEIGHT_REGULAR, if quiet { theme::TEXT_3 } else { theme::TEXT_2 })
}

/// The measure (`.measure.data`: Mono 12 px `--text-2`).
pub const fn measure_style() -> Style {
    Style::data(theme::TEXT_SM, theme::WEIGHT_REGULAR, theme::TEXT_2)
}

/// The message (`.message`: 13 px `--text-2`).
pub const fn message_style() -> Style {
    Style::ui(theme::TEXT_MD, theme::WEIGHT_REGULAR, theme::TEXT_2)
}

/// The coverage line in the message (`.coverage`: 12 px `--text-3`).
pub const fn coverage_style() -> Style {
    Style::ui(theme::TEXT_SM, theme::WEIGHT_REGULAR, theme::TEXT_3)
}

/// The notes under the rows (`.more`, `.foot`: 11 px `--text-3`).
pub const fn note_style() -> Style {
    Style::ui(theme::TEXT_XS, theme::WEIGHT_REGULAR, theme::TEXT_3)
}

/// A colour of `trains.ts` or `ships.ts` as egui's.
pub fn color(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

/// The map's centre for the distances, in 0.05° steps (`listCentre`), so a moving camera sorts
/// again now and then rather than every frame.
pub fn list_centre(view: &ViewState) -> LatLon {
    crate::state::search::list_centre(view.latitude, view.longitude)
}

/// The note past [`LIMIT`] rows: `{n} more; search or filter to narrow the list.`
pub fn more_text(listed: usize) -> Option<String> {
    (listed > LIMIT).then(|| format!("{} more; search or filter to narrow the list.", group_thousands((listed - LIMIT) as f64)))
}

/// What a list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// No answer yet and no failure: the placeholder rows.
    Loading,
    /// None in view: the feed failed (`true`) or there are none.
    NoneInView { failed: bool },
    /// Some in view, none listed: the message and Show all.
    NoMatch,
    /// The rows.
    Rows,
}

impl Body {
    /// What a list shows with its feed `loaded` or `failed`, `total` in view and `listed` listed.
    pub fn of(loaded: bool, failed: bool, total: usize, listed: usize) -> Body {
        if !loaded && !failed {
            Body::Loading
        } else if total == 0 {
            Body::NoneInView { failed }
        } else if listed == 0 {
            Body::NoMatch
        } else {
            Body::Rows
        }
    }
}

/// The header's height: the count's line box below its drop or the title's, and the padding.
pub fn header_height() -> f32 {
    title_style().line_px().max(HINT_DROP + hint_style().line_px()) + PAD
}

/// A placeholder row's height.
pub const fn skeleton_row_height() -> f32 {
    2.0 * ROW_PAD + SKELETON_HEIGHT + ROW_GAP.y + SKELETON_WIDE_HEIGHT
}

/// `text` in `style` wrapped across `width`, taking its CSS line boxes (rows × the line height,
/// not egui's whole-pixel rows) from `ui`'s layout; answers its rectangle.
pub fn paragraph(ui: &mut Ui, text: &str, style: &Style, width: f32) -> Rect {
    let laid = panel::Piece::text(text, style, panel::Fit::Wrap).lay_out(ui.ctx(), width);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, laid.size.y), Sense::hover());
    laid.paint(ui.painter(), rect.min);
    rect
}

/// The header: the `title`, and the count on the right.
fn header(ui: &mut Ui, title: &str, hint: Option<&str>) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, header_height()), Sense::hover());
    let painter = ui.painter();
    let line = |style: &Style, galley: &egui::Galley| (style.line_px() - galley.size().y) / 2.0;
    let title = painter.layout_job(text::job(title, &title_style()));
    let top = rect.top() + line(&title_style(), &title);
    painter.galley(Pos2::new(rect.left() + PAD, top), title, Color32::PLACEHOLDER);
    if let Some(hint) = hint {
        let galley = painter.layout_job(text::job(hint, &hint_style()));
        let top = rect.top() + HINT_DROP + line(&hint_style(), &galley);
        painter.galley(Pos2::new(rect.right() - PAD - galley.size().x, top), galley, Color32::PLACEHOLDER);
    }
}

/// The sort's segmented (`{salt}::sort`, without its legend), its tooltip over the whole `.sort`
/// box (`{salt}::sort-tip`).
fn sort<T: PartialEq + Copy>(ui: &mut Ui, salt: &str, legend: &str, sorts: &[(T, &str)], value: &mut T) {
    let width = ui.available_width();
    let choices: Vec<Choice<'_, T>> = sorts.iter().map(|&(v, label)| Choice::new(v, label)).collect();
    let top = ui.cursor().min;
    ui.horizontal(|ui| {
        ui.add_space(PAD);
        ui.vertical(|ui| {
            ui.set_width(width - 2.0 * PAD);
            Segmented::new(format!("{salt}::sort"), legend, &choices).hide_legend().show(ui, value);
        });
    });
    ui.add_space(PAD);
    let rect = Rect::from_min_max(top, Pos2::new(top.x + width, ui.cursor().min.y));
    tooltip::show(ui.interact(rect, Id::unique(format!("{salt}::sort-tip")), Sense::hover()), SORT_TOOLTIP);
}

/// The six placeholder rows: `widths(i)` on the left of row `i`'s two lines, `right` wide on the
/// first line's right.
fn loading(ui: &mut Ui, right: f32, widths: fn(usize) -> (f32, f32)) {
    let width = ui.available_width();
    for i in 0..SKELETON_ROWS {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, skeleton_row_height()), Sense::hover());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let (left, wide) = widths(i);
        let top = rect.top() + ROW_PAD;
        let x = rect.left() + ROW_PAD;
        let painter = ui.painter();
        skeleton::paint(painter, Rect::from_min_size(Pos2::new(x, top), Vec2::new(left, SKELETON_HEIGHT)), theme::RADIUS);
        skeleton::paint(painter, Rect::from_min_size(Pos2::new(rect.right() - ROW_PAD - right, top), Vec2::new(right, SKELETON_HEIGHT)), theme::RADIUS);
        let second = top + SKELETON_HEIGHT + ROW_GAP.y;
        skeleton::paint(painter, Rect::from_min_size(Pos2::new(x, second), Vec2::new(wide, SKELETON_WIDE_HEIGHT)), theme::RADIUS);
    }
}

/// `.message`: its parts top-down, 12 apart, padding 8 round them.
fn message(ui: &mut Ui, salt: &str, add: impl FnOnce(&mut Ui, f32)) {
    let width = ui.available_width();
    let inner = width - 2.0 * MESSAGE_PAD;
    let at = Rect::from_min_size(ui.cursor().min + Vec2::splat(MESSAGE_PAD), Vec2::new(inner, f32::INFINITY));
    let height = panel::region(ui, format!("{salt}::message"), at, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.set_width(inner);
        add(ui, inner);
        ui.min_rect().height()
    });
    ui.allocate_exact_size(Vec2::new(width, height + 2.0 * MESSAGE_PAD), Sense::hover());
}

/// None in view: why (`text`), and where they come from (`coverage`).
fn none_in_view(ui: &mut Ui, salt: &str, text: &str, coverage: &str) {
    message(ui, salt, |ui, width| {
        paragraph(ui, text, &message_style(), width);
        ui.add_space(MESSAGE_GAP);
        paragraph(ui, coverage, &coverage_style(), width);
    });
}

/// None match the search and the filters: `text` and the `show_all` button; answers whether it
/// was clicked.
fn no_match(ui: &mut Ui, salt: &str, text: &str, show_all: &str) -> bool {
    let mut clicked = false;
    message(ui, salt, |ui, width| {
        paragraph(ui, text, &message_style(), width);
        ui.add_space(MESSAGE_GAP);
        // a button takes the message's colour (`button { color: inherit }`)
        clicked = Button::text_only(show_all).color(theme::TEXT_2).show(ui).clicked();
    });
    clicked
}

/// The notes under the rows: how many more past the limit, and the `coverage` line.
fn notes(ui: &mut Ui, listed: usize, coverage: &str) {
    let width = ui.available_width();
    let more = more_text(listed);
    for (i, line) in more.iter().map(String::as_str).chain([coverage]).enumerate() {
        let top = if i == 0 { NOTE_PAD } else { 0.0 };
        let job = text::wrapped(line, &note_style(), width - 2.0 * NOTE_PAD);
        let galley = ui.painter().layout_job(job);
        let rows = galley.rows.len().max(1) as f32;
        let height = top + rows * note_style().line_px() + NOTE_PAD_BOTTOM;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        let at = Pos2::new(rect.left() + NOTE_PAD, rect.top() + top + (rows * note_style().line_px() - galley.size().y) / 2.0);
        ui.painter().galley(at, galley, Color32::PLACEHOLDER);
    }
}
