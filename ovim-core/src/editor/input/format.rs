//! `gq`: reflow lines so that none is wider than the wrap width.

use crate::editor::{Editor, TextObjectType};
use crate::repeat_action::RepeatAction;

/// The wrap width and the tab width that `gq` works with.
fn widths(editor: &Editor) -> (usize, usize) {
    (
        editor.options.wrap_width(),
        editor.indent_options().tab_width,
    )
}

/// `gq{motion}`: reflow the lines `first..=last` as one undo step. The
/// caller sets what `.` repeats.
pub(super) fn reflow_lines(editor: &mut Editor, first: usize, last: usize) {
    let (width, tab_width) = widths(editor);
    editor.record_operation(
        |buffer| crate::reflow::reflow_lines(buffer, first, last, width, tab_width),
        None,
    );
}

/// `gq}`: reflow the lines from `first` up to `line`, which the motion
/// stopped at the start of. The cursor ends on `line`, as in vim.
pub(super) fn reflow_lines_before(editor: &mut Editor, first: usize, line: usize) {
    let (width, tab_width) = widths(editor);
    editor.record_operation(
        |buffer| {
            crate::reflow::reflow_lines(buffer, first, line - 1, width, tab_width);
            let next = buffer.cursor().line() + 1;
            if next < buffer.line_count() {
                buffer.set_cursor_char_col(next, buffer.first_non_blank_col(next));
            }
        },
        None,
    );
}

/// `gqq` and Visual `gq`: `.` reflows as many lines from the cursor.
pub(super) fn reflow_counted_lines(editor: &mut Editor, first: usize, last: usize) {
    let (width, tab_width) = widths(editor);
    reflow_lines(editor, first, last);
    editor.set_repeat_action(RepeatAction::ReflowLines {
        line_count: last.saturating_sub(first) + 1,
        width,
        tab_width,
    });
}

/// `gqip`: `.` reflows the same kind of text object at the cursor.
pub(super) fn reflow_text_object(
    editor: &mut Editor,
    object_type: TextObjectType,
    count: usize,
    (first, last): (usize, usize),
) {
    let (width, tab_width) = widths(editor);
    reflow_lines(editor, first, last);
    editor.set_repeat_action(RepeatAction::ReflowTextObject {
        object_type,
        count,
        width,
        tab_width,
    });
}
