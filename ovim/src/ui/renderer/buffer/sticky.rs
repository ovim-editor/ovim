//! Pins the heading of the file being read to the top of the diff review.

use super::context::BufferRenderContext;
use crate::syntax::{HighlightGroup, UiGroup};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    widgets::{Clear, Paragraph},
    Frame,
};

/// Draws the current file's heading over the first row once that heading has
/// scrolled out of view. The row stays put when the text scrolls sideways.
pub(super) fn render_sticky_heading(frame: &mut Frame, ctx: &BufferRenderContext<'_>, area: Rect) {
    let Some(review) = ctx.diff_review_tints else {
        return;
    };
    if area.width == 0 {
        return;
    }
    let Some(heading) =
        review.pinned_heading(ctx.start_line, ctx.cursor_line_idx, area.height as usize)
    else {
        return;
    };
    let color = |color| crate::key_convert::convert_core_color(color);
    let style = Style::default()
        .fg(color(ctx.theme.get_color(HighlightGroup::DiffHeader)))
        .bg(color(ctx.theme.get_ui_color(UiGroup::CursorLine)))
        .add_modifier(Modifier::BOLD);
    let row = Rect::new(area.x, area.y, area.width, 1);
    // The line underneath may be longer than the heading and styled.
    frame.render_widget(Clear, row);
    frame.render_widget(Paragraph::new(heading.text).style(style), row);
}
