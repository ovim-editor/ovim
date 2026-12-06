//! Output buffers for rendered text rows and their corresponding gutter rows.

use super::context::BufferRenderContext;
use ratatui::text::Line;

/// Rows emitted so far: text rows, their gutter rows, and the visual-row budget.
#[derive(Default)]
pub(super) struct RowOutput {
    pub(super) logical_lines: Vec<Option<usize>>,
    pub(super) lines: Vec<Line<'static>>,
    pub(super) gutter_lines: Vec<Line<'static>>,
    pub(super) visual_rows_used: usize,
}

impl RowOutput {
    pub(super) fn has_room(&self, ctx: &BufferRenderContext<'_>) -> bool {
        self.visual_rows_used < ctx.visible_lines
    }

    /// Appends a text row and, when a gutter is drawn, its gutter row.
    pub(super) fn push_row(
        &mut self,
        ctx: &BufferRenderContext<'_>,
        line_idx: usize,
        is_continuation: bool,
        line_diagnostics: &[lsp_types::Diagnostic],
        row: Line<'static>,
    ) {
        if ctx.has_gutter {
            self.gutter_lines
                .push(ctx.gutter_row(line_idx, is_continuation, line_diagnostics));
        }
        self.logical_lines.push(Some(line_idx));
        self.lines.push(row);
        self.visual_rows_used += 1;
    }

    /// Appends a blank text row with no gutter row.
    pub(super) fn push_blank(&mut self, ctx: &BufferRenderContext<'_>) {
        self.logical_lines.push(None);
        self.lines.push(ctx.blank_row());
        self.visual_rows_used += 1;
    }
}
