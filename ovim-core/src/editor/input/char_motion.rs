//! Character motion handler for f/t/F/T and other awaiting-char commands.
//!
//! This module handles the AwaitingChar input state, processing the target
//! character for find/till motions. It also handles operator combinations
//! like df, dt, cf, ct, plus r/m/'/` commands.

use crate::{KeyCode, KeyEvent};
use anyhow::Result;

use crate::editor::editing_state::PendingChangeRepeat;
use crate::editor::input_state::CharMotion;
use crate::editor::operators::Operator;
use crate::editor::CursorPos;
use crate::editor::Editor;
use crate::editor::RegisterType;
use crate::mode::Mode;
use crate::motion_range::{Motion, MotionRange};
use crate::repeat_action::RepeatAction;
use crate::unicode::GraphemeCol;

use super::normal::apply_motion_operator;

/// Handles the second key in a character motion sequence.
///
/// Called when the editor is in `InputState::AwaitingChar` state.
/// The `motion` indicates what type of motion (f/t/F/T),
/// and `operator` indicates if there's a pending operator (for df/dt/cf/ct).
pub fn handle_char_motion(
    editor: &mut Editor,
    key: KeyEvent,
    motion: CharMotion,
    operator: Option<Operator>,
) -> Result<()> {
    // Handle Escape - cancel the motion
    if key.code == KeyCode::Esc {
        editor.reset_input_state();
        editor.clear_count();
        return Ok(());
    }

    // `r<CR>` replaces with a line break; `r<Tab>` and `f<Tab>`/`t<Tab>`/`F<Tab>`/`T<Tab>`
    // treat Tab as the literal `\t` character (verified in `nvim --clean`).
    let key = match (motion, key.code) {
        (CharMotion::Replace, KeyCode::Enter) => KeyEvent::new(KeyCode::Char('\n'), key.modifiers),
        (
            CharMotion::Replace
            | CharMotion::Find
            | CharMotion::Till
            | CharMotion::FindBack
            | CharMotion::TillBack,
            KeyCode::Tab,
        ) => KeyEvent::new(KeyCode::Char('\t'), key.modifiers),
        _ => key,
    };

    // We need a character to proceed
    let KeyCode::Char(target) = key.code else {
        // Non-character key - cancel
        editor.reset_input_state();
        return Ok(());
    };

    let count = editor.effective_count();
    editor.reset_input_state();
    editor.clear_count();

    match motion {
        CharMotion::Find | CharMotion::Till | CharMotion::FindBack | CharMotion::TillBack => {
            handle_char_find(editor, motion, target, count, operator)?;
        }
        CharMotion::Replace => handle_replace_char(editor, target, count)?,
        CharMotion::Mark => handle_set_mark(editor, target),
        CharMotion::JumpMarkLine => {
            if let Some(op) = operator {
                apply_motion_operator(
                    editor,
                    op,
                    Motion::Mark {
                        target,
                        line_wise: true,
                    },
                    1,
                )?;
            } else {
                handle_jump_mark_line(editor, target);
            }
        }
        CharMotion::JumpMarkExact => {
            if let Some(op) = operator {
                apply_motion_operator(
                    editor,
                    op,
                    Motion::Mark {
                        target,
                        line_wise: false,
                    },
                    1,
                )?;
            } else {
                handle_jump_mark_exact(editor, target);
            }
        }
    }

    Ok(())
}

fn handle_replace_char(editor: &mut Editor, target: char, count: usize) -> Result<()> {
    if editor.mode().is_visual() {
        crate::editor::input::helpers::replace_visual_selection(editor, target)?;
        crate::editor::input::helpers::exit_visual_mode_to_normal(editor);
        return Ok(());
    }

    editor.record_operation(
        |buf| buf.replace_chars_at_cursor(target, count),
        Some(RepeatAction::ReplaceChar { ch: target, count }),
    );
    Ok(())
}

fn handle_set_mark(editor: &mut Editor, target: char) {
    if target.is_ascii_lowercase() || target.is_ascii_uppercase() {
        editor.set_mark(target);
    }
}

/// Resolves a mark character to a `(line, col)` position, if set.
pub(super) fn resolve_mark(editor: &Editor, target: char) -> Option<(usize, usize)> {
    if crate::editor::mark_jump::is_local_mark(target) {
        editor.local_mark(target)
    } else if matches!(target, '\'' | '`') {
        let mark = editor.context_mark_position();
        Some((mark.line, mark.col))
    } else {
        // Only local marks supported with operators for now.
        // Global marks (A-Z) involve file switching.
        None
    }
}

fn handle_jump_mark_line(editor: &mut Editor, target: char) {
    if target == '\'' {
        editor.jump_to_context_mark(true);
        return;
    }

    if !(target.is_ascii_lowercase()
        || target.is_ascii_uppercase()
        || matches!(target, '<' | '>' | '.' | '^'))
    {
        return;
    }

    editor.add_jump();
    let _ = editor.jump_to_mark_line(target);
}

fn handle_jump_mark_exact(editor: &mut Editor, target: char) {
    if target == '`' {
        editor.jump_to_context_mark(false);
        return;
    }

    if !(target.is_ascii_lowercase()
        || target.is_ascii_uppercase()
        || matches!(target, '<' | '>' | '.' | '^' | '[' | ']'))
    {
        return;
    }

    editor.add_jump();
    let _ = editor.jump_to_mark(target);
}

// ---------------------------------------------------------------------------
// Unified f/t/F/T handler
// ---------------------------------------------------------------------------

/// Handles all four character find motions (f/t/F/T) and their operator
/// combinations (df/dt/cf/ct/yf/yt etc.).
fn handle_char_find(
    editor: &mut Editor,
    motion: CharMotion,
    target: char,
    count: usize,
    operator: Option<Operator>,
) -> Result<()> {
    if let Some(op) = operator {
        return apply_motion_operator(
            editor,
            op,
            Motion::CharFind {
                target,
                forward: motion.is_forward(),
                till: motion.is_till(),
            },
            count,
        );
    }

    let moved = motion.execute(editor.buffer_mut(), target, count);
    if moved {
        // Store for ; and , repeat
        editor.set_last_find(target, motion.find_type(), motion.direction());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Operator application
// ---------------------------------------------------------------------------

/// Applies a character-wise operator (delete/change/yank) to a normalized `MotionRange`.
pub(super) fn apply_charwise_operator(
    editor: &mut Editor,
    operator: Operator,
    cursor_before: CursorPos,
    range: MotionRange,
) {
    let (start_line, start_char_col) = range.start;
    let (end_line, end_char_col) = range.end;

    match operator {
        Operator::Delete => {
            let (deleted, edits) = editor.buffer_mut().record(|buf| {
                let d = buf.delete_range(start_line, start_char_col, end_line, end_char_col);
                buf.set_cursor_char_col(start_line, start_char_col);
                buf.validate_cursor_position();
                d
            });
            let cursor_after = editor.cursor_position();

            if !edits.is_empty() {
                if !deleted.is_empty() {
                    editor.delete_to_register_with_type(deleted, RegisterType::Character);
                }
                editor.push_recorded_undo(edits, cursor_before, cursor_after);
            }
        }
        Operator::Change => {
            let register = editor.pending_register();
            let (deleted, edits) = editor.buffer_mut().record(|buf| {
                let d = buf.delete_range(start_line, start_char_col, end_line, end_char_col);
                buf.set_cursor_char_col(start_line, start_char_col);
                d
            });
            let delete_token = if !edits.is_empty() {
                let cursor_after = editor.cursor_position();
                let token = editor.push_recorded_undo(edits, cursor_before, cursor_after);
                if !deleted.is_empty() {
                    editor.delete_to_register_with_type(deleted, RegisterType::Character);
                }
                Some(token)
            } else {
                None
            };

            editor
                .buffer_mut()
                .change_manager_mut()
                .last_repeat_register = register;
            editor.set_pending_change_repeat(PendingChangeRepeat {
                delete_action: None,
                linewise: false,
                delete_token,
            });
            editor.start_change_building(editor.cursor_position());
            editor.set_mode(Mode::Insert);
        }
        Operator::Yank => {
            let yanked = editor.buffer().yank_motion_range(range);
            let start_col = editor
                .buffer()
                .line_index(start_line)
                .char_to_grapheme(start_char_col);
            let end_col = editor
                .buffer()
                .line_index(end_line)
                .char_to_grapheme(end_char_col);
            if !yanked.is_empty() {
                editor.yank_to_register_with_type(yanked, RegisterType::Character);
                editor.set_yank_flash_range(
                    start_line,
                    start_col,
                    end_line,
                    GraphemeCol(end_col.0.saturating_sub(1)),
                );
            }
            editor
                .buffer_mut()
                .cursor_mut()
                .set_position(start_line, start_col);
        }
        _ => {}
    }
}

/// Applies a line-wise delete or yank operator to inclusive lines `start_line..=end_line`.
pub(super) fn apply_linewise_operator(
    editor: &mut Editor,
    operator: Operator,
    start_line: usize,
    end_line: usize,
) {
    let line_count = end_line - start_line + 1;

    match operator {
        Operator::Delete => {
            let deleted = editor.record_operation(
                |buf| {
                    buf.cursor_mut().set_position(start_line, GraphemeCol(0));
                    buf.delete_lines(line_count)
                },
                None,
            );
            if !deleted.is_empty() {
                editor.delete_to_register_with_type(deleted, RegisterType::Line);
            }
        }
        Operator::Yank => {
            let mut yanked = String::new();
            for line_idx in start_line..=end_line {
                if let Some(line) = editor.buffer().line_text(line_idx) {
                    // line_text strips terminators — re-add them or the
                    // register holds one glued line (OV-00292).
                    yanked.push_str(&line);
                    yanked.push('\n');
                }
            }
            editor.yank_to_register_with_type(yanked, RegisterType::Line);
            editor.set_yank_flash_lines(start_line, end_line);
        }
        _ => {}
    }
}
