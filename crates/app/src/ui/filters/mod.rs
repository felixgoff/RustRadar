//! The sidebar's filter panels, one per focus (doc 06 §11–13): the shell's filter slots
//! ([`super::shell::Slots::aircraft_filters`], `train_filters`, `ship_filters`).
//!
//! The three share their frame ([`show`]): the header ([`aircraft`]'s constants: `Filters`,
//! `{shown} of {total} shown`, `Reset`, the close button, the rule under them) over the body,
//! which scrolls within the height the sidebar gives.

pub mod aircraft;
pub mod ships;
pub mod trains;

use egui::{Color32, Frame, Id, Margin, Pos2, Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2};

use self::aircraft::{BODY_PAD, CLOSE, CLOSE_TOOLTIP, HEADER_GAP, HEADER_HEIGHT, HEADER_PAD, HEADER_PAD_LEFT, TITLE, shown_style, shown_text, title_style};
use crate::state::Action;
use crate::state::shortcuts::Open;
use crate::ui::icons::Icon;
use crate::ui::shell::Pass;
use crate::ui::text::{self, Style};
use crate::ui::theme;
use crate::ui::widgets::chips;
use crate::ui::widgets::icon_button::{self, IconButton};

/// What a panel's header says: `shown` of `total` shown, and whether Reset is on (`active`: a
/// group narrows the list).
#[derive(Debug, Clone, Copy)]
pub struct Counts {
    pub shown: usize,
    pub total: usize,
    pub active: bool,
}

/// A filter panel in the sidebar (the shell's [`FilterSlot`](super::shell::FilterSlot)): the
/// header over `body`, which edits `filters` (Reset sets them to `reset` of them first); ids under
/// `salt` (`{salt}::reset`, `{salt}::body`). Draws within the height `ui` allows and answers its
/// natural height, header and whole body.
pub fn show<F>(ui: &mut Ui, pass: &mut Pass<'_>, salt: &str, filters: &mut F, counts: Counts, reset: impl FnOnce(&F) -> F, body: impl FnOnce(&mut Ui, &mut F)) -> f32 {
    let available = ui.available_height();
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    if header(ui, pass, salt, counts) {
        *filters = reset(filters);
    }
    let body_max = (available - HEADER_HEIGHT).max(0.0);
    let out = ScrollArea::vertical().id_salt(format!("{salt}::body")).max_height(body_max).auto_shrink([false, true]).show(ui, |ui| {
        Frame::NONE.inner_margin(Margin::same(BODY_PAD as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            body(ui, filters);
        });
    });
    // the card ends on a whole pixel, as Chromium snaps a box's edges (the height the sidebar
    // solves may not; egui's debug builds flag a fractional edge)
    let bottom = ui.max_rect().bottom().ceil();
    ui.expand_to_include_y(bottom);
    HEADER_HEIGHT + out.content_size.y
}

/// The header; answers whether Reset was clicked (the close button's action is pushed here).
fn header(ui: &mut Ui, pass: &mut Pass<'_>, salt: &str, counts: Counts) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, HEADER_HEIGHT), Sense::hover());
    let row = Rect::from_min_max(
        Pos2::new(rect.left() + HEADER_PAD_LEFT, rect.top() + HEADER_PAD),
        Pos2::new(rect.right() - HEADER_PAD, rect.top() + HEADER_PAD + icon_button::SIZE),
    );
    let middle = row.center().y;
    // the close button on the right, Reset before it, in child uis (the header's allocation is
    // the layout's)
    let close = Rect::from_min_size(Pos2::new(row.right() - icon_button::SIZE, row.top()), Vec2::splat(icon_button::SIZE));
    let closed = IconButton::of(Icon::X, 16.0, CLOSE).tooltip(CLOSE_TOOLTIP).show(&mut ui.new_child(UiBuilder::new().max_rect(close))).clicked();
    let reset_label = "Reset";
    let link = Style::ui(theme::TEXT_SM, 600, theme::AMBER);
    let reset_w = text::measure(ui.ctx(), text::job(reset_label, &link)).x + 2.0 * chips::LINK_PAD.x;
    let reset_h = link.line_px() + 2.0 * chips::LINK_PAD.y;
    let reset_rect = Rect::from_min_size(Pos2::new(close.left() - HEADER_GAP - reset_w, middle - reset_h / 2.0), Vec2::new(reset_w, reset_h));
    let reset = chips::text_button(&mut ui.new_child(UiBuilder::new().max_rect(reset_rect)), Id::unique(format!("{salt}::reset")), reset_label, counts.active).clicked();

    let painter = ui.painter();
    let title = painter.layout_job(text::job(TITLE, &title_style()));
    let title_w = title.size().x;
    painter.galley(Pos2::new(row.left(), middle - title.size().y / 2.0), title, Color32::PLACEHOLDER);
    let shown = painter.layout_job(text::tabular(text::job(&shown_text(counts.shown, counts.total), &shown_style())));
    painter.galley(Pos2::new(row.left() + title_w + HEADER_GAP, middle - shown.size().y / 2.0), shown, Color32::PLACEHOLDER);
    painter.hline(rect.x_range(), rect.bottom() - theme::BORDER / 2.0, Stroke::new(theme::BORDER, theme::LINE));

    if closed {
        pass.actions.push(Action::Open(Open::Filters, false));
    }
    reset
}
