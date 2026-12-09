//! Renders the buffer text area and its gutter.
//!
//! All logical lines render through the unified indexed-fragment pipeline,
//! with per-frame caching of rendered rows for unchanged lines.

mod context;
mod decorations;
mod diagnostic_underline;
mod gutter;
mod indexed;
mod lenses;
mod overlays;
mod rows;
mod sticky;
#[cfg(test)]
mod tests;

pub use self::diagnostic_underline::set_underline_color_support;

use self::context::{BufferRenderContext, RenderState};
use self::indexed::emit_indexed_line;
use self::rows::RowOutput;
use crate::editor::Editor;
use crate::syntax::{Theme, UiGroup};
use ovim_core::buffer::Cursor;
use ratatui::{
    layout::Rect,
    style::{Color, Style},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::layout::BufferLayout;
use super::line_cache::LineRenderCache;

/// Window-specific rendering context for multi-window support.
/// When provided, these values override the editor's focused window state.
#[derive(Default)]
pub struct WindowRenderContext {
    /// Override cursor position (for non-focused windows)
    pub cursor: Option<Cursor>,
    /// Override scroll offset (for non-focused windows)
    pub scroll_offset: Option<usize>,
    /// Override visual sub-row offset within the top line (for non-focused windows)
    pub scroll_subrow: Option<usize>,
    /// Override horizontal scroll offset (for non-focused windows)
    pub horizontal_offset: Option<usize>,
    /// Use this window's own soft-wrap map (built at *this* window's content
    /// width) instead of the editor-global one. `None` ⇒ use `editor.wrap_map()`
    /// (single-window / focused-window path). (roadmap 19 / OV-00209)
    pub wrap_map_window_index: Option<usize>,
}

/// Splits the layout into the gutter (left of `buffer_area`) and text_area
/// (from end of gutter to right edge of render_area). When render_area equals
/// buffer_area (the common case), text_area is exactly buffer_area minus the
/// gutter — same as before. In centered mode render_area extends past
/// buffer_area, giving text_area a wider rect that includes the diagnostic
/// margin.
fn buffer_areas(layout: &BufferLayout) -> (Option<Rect>, Rect) {
    let area = layout.buffer_area;
    let gutter_width_u16 = layout.gutter_width as u16;
    let render_area = layout.render_area;
    let render_right = render_area.x + render_area.width;
    let gutter_area = if layout.gutter_width > 0 {
        Some(Rect {
            x: area.x,
            y: area.y,
            width: gutter_width_u16,
            height: area.height,
        })
    } else {
        None
    };
    let text_area = Rect {
        x: area.x + gutter_width_u16,
        y: area.y,
        width: render_right.saturating_sub(area.x + gutter_width_u16),
        height: area.height,
    };
    (gutter_area, text_area)
}

/// Renders the buffer content and returns the viewport start line.
pub fn render_buffer(
    frame: &mut Frame,
    editor: &Editor,
    theme: &Theme,
    layout: &BufferLayout,
    line_cache: &mut LineRenderCache,
    window_context: Option<&WindowRenderContext>,
) -> usize {
    let ctx = BufferRenderContext::new(editor, theme, layout, window_context);
    let (gutter_area, text_area) = buffer_areas(layout);
    line_cache.begin_frame(ctx.cache_frame);

    // Build the visible text with syntax highlighting
    let mut state = RenderState {
        line_cache,
        out: RowOutput::default(),
    };

    let mut line_idx = ctx.start_line;
    while line_idx < ctx.line_count && state.out.has_room(&ctx) {
        // Lines inside a closed fold are not drawn: skip the whole body.
        if let Some((start, end)) = ctx.buffer.fold_manager().closed_fold_at(line_idx) {
            if line_idx > start {
                line_idx = end + 1;
                continue;
            }
        }
        if line_idx < ctx.buffer.rope().len_lines() {
            render_logical_line(&ctx, &mut state, line_idx);
        } else {
            // Line beyond end of file - clear it
            state.out.push_blank(&ctx);
        }
        line_idx += 1;
    }

    // Fill remaining rows with blanks
    while state.out.has_room(&ctx) {
        state.out.push_blank(&ctx);
    }

    let lens_targets = lenses::visible_targets(editor, &state.out, text_area);

    // Render gutter
    if let Some(gutter_area) = gutter_area {
        let gutter_paragraph = Paragraph::new(state.out.gutter_lines);
        frame.render_widget(gutter_paragraph, gutter_area);
    }

    let paragraph = Paragraph::new(state.out.lines)
        .block(Block::default().borders(Borders::NONE))
        .style(Style::default().bg(Color::Reset));
    frame.render_widget(paragraph, text_area);
    for target in &lens_targets {
        if editor.render_cache.hovered_code_lens == Some(target.area) {
            for x in target.area.x..target.area.x + target.area.width {
                frame.buffer_mut()[(x, target.area.y)].set_style(
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(ratatui::style::Modifier::UNDERLINED),
                );
            }
        }
    }
    editor
        .render_cache
        .code_lens_targets
        .borrow_mut()
        .extend(lens_targets);
    sticky::render_sticky_heading(frame, &ctx, layout.buffer_area);
    if let Some(rail) = layout.scrollbar_area {
        let (total, top) = ctx.scrollbar_extent();
        render_diff_scrollbar(frame, rail, total, top, theme);
    }

    ctx.start_line
}

/// Draws one logical line into `state.out`, serving cached rows for stable
/// unchanged lines and rendering via the indexed-fragment pipeline otherwise.
fn render_logical_line(
    ctx: &BufferRenderContext<'_>,
    state: &mut RenderState<'_>,
    line_idx: usize,
) {
    let line = ctx.line_frame(line_idx);
    let can_cache_rows = line.is_stable && !(line_idx == ctx.start_line && ctx.top_skip > 0);
    if can_cache_rows {
        if let Some(cached_rows) = state.line_cache.get(&line.cache_key) {
            let cached_rows = cached_rows.to_vec();
            for (row_idx, row) in cached_rows.into_iter().enumerate() {
                if !state.out.has_room(ctx) {
                    break;
                }
                state.out.push_row(
                    ctx,
                    line.line_idx,
                    ctx.has_wrap && row_idx > 0,
                    line.diagnostics,
                    row,
                );
            }
            return;
        }
    }

    let source_index = ctx.buffer.line_index(line_idx);
    emit_indexed_line(ctx, state, &line, &source_index, can_cache_rows);
}

fn render_diff_scrollbar(frame: &mut Frame, area: Rect, total: usize, top: usize, theme: &Theme) {
    let height = usize::from(area.height);
    if height == 0 {
        return;
    }
    let thumb = (height.saturating_mul(height) / total.max(1)).clamp(1, height);
    let travel = height - thumb;
    let scrollable = total.saturating_sub(height);
    let start = top.min(scrollable).saturating_mul(travel) / scrollable.max(1);
    for row in 0..height {
        let selected = (start..start + thumb).contains(&row);
        let group = if selected {
            UiGroup::LineNumberCurrent
        } else {
            UiGroup::LineNumber
        };
        let style = Style::default()
            .fg(crate::key_convert::convert_core_color(
                theme.get_ui_color(group),
            ))
            .bg(crate::key_convert::convert_core_color(
                theme.get_ui_color(UiGroup::Background),
            ));
        frame.render_widget(
            Paragraph::new(if selected { "┃" } else { "│" }).style(style),
            Rect::new(area.x, area.y + row as u16, 1, 1),
        );
    }
}
