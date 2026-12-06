//! Operator + motion handling in normal mode.
//!
//! Handles pending operators combined with motions:
//! - `dd`, `dw`, `dW`, `de`, `dE`, `db`, `dB`, `d$`, `dh`, `dl`, `d0`, `d^`
//!   `dj`, `dk`, `d{`, `d}`, `d%`, `dG`, `dgg`, `df`, `dt`, `dF`, `dT`
//! - `yy`, `yw`, `yW`, `ye`, `yE`, `yb`, `yB`, `y$`, `yh`, `y0`, `y^`
//!   `yj`, `yk`, `y{`, `y}`, `yG`, `ygg`, `yf`, `yt`, `yF`, `yT`
//! - `cc`, `cw`, `cW`, `ce`, `cE`, `cb`, `cB`, `c$`, `ch`, `cl`, `c0`, `c^`
//!   `cj`, `ck`, `c{`, `c}`, `cG`, `cgg`, `cf`, `ct`, `cF`, `cT`
//! - `>>`, `>j`, `>k`, `>G`, `>gg`
//! - `<<`, `<j`, `<k`, `<G`, `<gg`
//! - `zf{motion}`
//! - `gu*`, `gU*`, `g~*`

use crate::editor::input::helpers;
use crate::editor::{
    CharMotion, CursorPos, Editor, InputState, Operator, PendingChangeRepeat, RegisterType,
    TextObjectPrefix,
};
use crate::mode::Mode;
use crate::repeat_action::{CaseTarget, CaseTransform, RepeatAction};
use crate::{KeyCode, KeyEvent};
use anyhow::Result;

use super::super::case;
use super::operator_motion::{apply_lines, apply_motion_operator};
use crate::motion_range::Motion;

/// The transformation behind `gu`, `gU` and `g~`.
fn case_transform(operator: Operator) -> CaseTransform {
    match operator {
        Operator::Lowercase => CaseTransform::Lower,
        Operator::Uppercase => CaseTransform::Upper,
        _ => CaseTransform::Toggle,
    }
}

/// Try to handle a pending operator with motion.
///
/// Returns `Ok(true)` if the key was handled, `Ok(false)` otherwise.
pub fn try_handle(editor: &mut Editor, key_event: KeyEvent) -> Result<bool> {
    let (operator, operator_count, g_prefix) = match *editor.input_state() {
        InputState::OperatorPending { operator, count } => (operator, count, false),
        InputState::GPrefix {
            operator: Some(operator),
        } => (operator, None, true),
        _ => return Ok(false),
    };

    // Digits after the operator start the motion's own count (`d10j`); `0` only
    // continues one, otherwise it is the line-start motion.
    if let KeyCode::Char(c @ '0'..='9') = key_event.code {
        if !g_prefix && (c != '0' || editor.count().is_some()) {
            editor.append_count(c as usize - '0' as usize);
            return Ok(true);
        }
    }
    // The motion is here: `[n]op[m]motion` repeats it n * m times.
    if let Some(operator_count) = operator_count {
        let motion_count = editor.count().unwrap_or(1);
        editor.set_count(operator_count.saturating_mul(motion_count));
    }
    let count = editor.effective_count();

    // After an operator, `g` only continues as the `gg`, `gn` and `gN`
    // motions; anything else (another operator such as `gu`, `gw`, Esc)
    // cancels the whole command, as in vim.
    if g_prefix {
        return match key_event.code {
            KeyCode::Char('g') => handle_gg_motion(editor, operator, count),
            // gn / gN select a search match: pending_commands applies the operator.
            KeyCode::Char('n' | 'N') => Ok(false),
            code => {
                editor.reset_input_state();
                match Motion::from_key(code, true) {
                    Some(motion) => apply_motion_operator(editor, operator, motion, count)?,
                    None => editor.clear_count(),
                }
                Ok(true)
            }
        };
    }

    // `d/pat<CR>`: the search runs first, then the operator is applied to the
    // range it covered (see `finish_operator_search`).
    if let KeyCode::Char(c @ ('/' | '?')) = key_event.code {
        editor.begin_search_with_operator(c == '/', operator);
        return Ok(true);
    }

    // K is not a motion, so operator+K should just cancel the operator
    if key_event.code == KeyCode::Char('K') {
        editor.reset_input_state();
        editor.clear_count();
        return Ok(true);
    }

    // Handle character motions with operators (df, dt, cf, ct, yf, yt, etc.)
    if let Some(handled) = try_handle_char_motion_with_operator(editor, operator, key_event)? {
        return Ok(handled);
    }

    // Handle 'g' prefix for gg motion and gn/gN motions
    // All linewise operators support gg: dgg, ygg, cgg, >gg, <gg, zfgg
    // dgn, ygn, cgn ARE also supported (gn is a search motion)
    if key_event.code == KeyCode::Char('g')
        && matches!(
            operator,
            Operator::Indent
                | Operator::Dedent
                | Operator::AutoIndent
                | Operator::Fold
                | Operator::Change
                | Operator::Delete
                | Operator::Yank
                | Operator::Lowercase
                | Operator::Uppercase
                | Operator::ToggleCase
                | Operator::Surround
        )
    {
        editor.set_input_state(InputState::GPrefix {
            operator: Some(operator),
        });
        return Ok(true);
    }

    // Handle G motion with operators
    if key_event.code == KeyCode::Char('G') {
        return handle_g_motion(editor, operator, count);
    }

    // Clear pending operator for the main match (will be restored if needed)
    editor.reset_input_state();

    // `j` / `k` fail on the last / first line, which cancels the operator
    // (`dj` there deletes nothing), as does a doubled operator with a count
    // (`2dd`); a count reaching past the edge is clamped.
    let doubled = matches!(
        (operator, key_event.code),
        (Operator::Delete, KeyCode::Char('d'))
            | (Operator::Yank, KeyCode::Char('y'))
            | (Operator::Change, KeyCode::Char('c'))
            | (Operator::Indent, KeyCode::Char('>'))
            | (Operator::Dedent, KeyCode::Char('<'))
            | (Operator::AutoIndent, KeyCode::Char('='))
            | (Operator::Lowercase, KeyCode::Char('u'))
            | (Operator::Uppercase, KeyCode::Char('U'))
            | (Operator::ToggleCase, KeyCode::Char('~'))
    );
    let at_edge = match key_event.code {
        KeyCode::Char('j') | KeyCode::Down => helpers::linewise_count_fails(editor, 2),
        KeyCode::Char('k') | KeyCode::Up => editor.buffer().cursor().line() == 0,
        _ => doubled && helpers::linewise_count_fails(editor, count),
    };
    if at_edge {
        editor.clear_count();
        editor.signal_macro_abort();
        return Ok(true);
    }

    let handled = match (operator, key_event.code) {
        // =====================================================================
        // Built-in vim-surround operations (ds, cs, ys, yss)
        // =====================================================================
        (Operator::Delete, KeyCode::Char('s')) => {
            editor.clear_count();
            editor.set_input_state(InputState::Surround(
                crate::editor::input_state::SurroundState::DeleteTarget,
            ));
            true
        }
        (Operator::Change, KeyCode::Char('s')) => {
            editor.clear_count();
            editor.set_input_state(InputState::Surround(
                crate::editor::input_state::SurroundState::ChangeOld,
            ));
            true
        }
        (Operator::Yank, KeyCode::Char('s')) => {
            editor.enter_operator_pending(Operator::Surround);
            true
        }
        (Operator::Surround, KeyCode::Char('s')) => {
            super::super::surround::begin_line_surround(editor, count);
            true
        }

        // =====================================================================
        // Linewise doubled operators (dd, yy, cc, guu/gUU/g~~, >>, ==, <<)
        // =====================================================================
        (Operator::Delete, KeyCode::Char('d')) => {
            let count = editor.linewise_count_over_folds(count);
            handle_dd(editor, count)?;
            true
        }
        (Operator::Yank, KeyCode::Char('y')) => {
            let count = editor.linewise_count_over_folds(count);
            let start_line = editor.buffer().cursor().line();
            let end_line = (start_line + count).min(editor.buffer().line_count()) - 1;
            let yanked = helpers::yank_line(editor.buffer(), count)?;
            editor.yank_to_register_with_type(yanked, RegisterType::Line);
            editor.set_yank_flash_lines(start_line, end_line);
            editor.clear_count();
            true
        }
        (Operator::Change, KeyCode::Char('c')) => {
            handle_cc(editor, count)?;
            true
        }
        (Operator::Lowercase, KeyCode::Char('u'))
        | (Operator::Uppercase, KeyCode::Char('U'))
        | (Operator::ToggleCase, KeyCode::Char('~')) => {
            let count = editor.linewise_count_over_folds(count);
            case::change_case(
                editor,
                case_transform(operator),
                CaseTarget::Lines { count },
            )?;
            editor.clear_count();
            true
        }
        (Operator::Indent, KeyCode::Char('>')) => {
            let count = editor.linewise_count_over_folds(count);
            let cursor = editor.buffer().cursor();
            let cursor_before = CursorPos::new(cursor.line(), cursor.col());
            let start_line = cursor.line();
            let end_line = start_line + count;
            helpers::indent_lines_with_tracking(editor, start_line, end_line, cursor_before)?;
            editor.clear_count();
            true
        }
        (Operator::AutoIndent, KeyCode::Char('=')) => {
            let count = editor.linewise_count_over_folds(count);
            let cursor = editor.buffer().cursor();
            let start_line = cursor.line();
            let end_line = start_line + count;
            let options = editor.indent_options();
            helpers::auto_indent_lines_with_tracking(editor, start_line, end_line, options)?;
            editor.clear_count();
            true
        }
        (Operator::Dedent, KeyCode::Char('<')) => {
            let count = editor.linewise_count_over_folds(count);
            let cursor = editor.buffer().cursor();
            let cursor_before = CursorPos::new(cursor.line(), cursor.col());
            let start_line = cursor.line();
            let end_line = start_line + count;
            helpers::dedent_lines_with_tracking(editor, start_line, end_line, cursor_before)?;
            editor.clear_count();
            true
        }

        // =====================================================================
        // Text object prefixes
        // =====================================================================
        (_, KeyCode::Char(c @ ('i' | 'a'))) => {
            editor.set_input_state(InputState::TextObjectPending {
                operator: Some(operator),
                prefix: TextObjectPrefix::from_char(c).expect("i or a"),
            });
            true
        }

        // Any other motion: resolve it to a range and apply the operator to that.
        (_, code) => match Motion::from_key(code, false) {
            Some(motion) => {
                apply_motion_operator(editor, operator, motion, count)?;
                true
            }
            None => {
                editor.clear_count();
                // Esc, function keys, `:` and the `z` / `[` / `]` prefixes keep their
                // own meaning; every other key is not a motion, so it cancels the
                // operator and is swallowed (vim beeps) instead of running as a
                // command of its own (`dx`).
                !matches!(
                    code,
                    KeyCode::Esc | KeyCode::F(_) | KeyCode::Char(':' | 'z' | '[' | ']')
                )
            }
        },
    };

    Ok(handled)
}

/// Handle character motions with operators (df, dt, cf, ct, yf, yt, etc.)
fn try_handle_char_motion_with_operator(
    editor: &mut Editor,
    operator: Operator,
    key_event: KeyEvent,
) -> Result<Option<bool>> {
    let motion = match key_event.code {
        KeyCode::Char('f') => CharMotion::Find,
        KeyCode::Char('t') => CharMotion::Till,
        KeyCode::Char('F') => CharMotion::FindBack,
        KeyCode::Char('T') => CharMotion::TillBack,
        KeyCode::Char('`') => CharMotion::JumpMarkExact,
        KeyCode::Char('\'') => CharMotion::JumpMarkLine,
        _ => return Ok(None),
    };

    editor.set_input_state(InputState::AwaitingChar {
        motion,
        operator: Some(operator),
    });
    Ok(Some(true))
}

/// Handle G motion with operator (dG, cG, yG, >G, <G, zfG)
fn handle_g_motion(editor: &mut Editor, operator: Operator, count: usize) -> Result<bool> {
    editor.reset_input_state();
    let cursor = editor.buffer().cursor();
    let cursor_before = CursorPos::new(cursor.line(), cursor.col());
    let cursor_line = cursor.line();
    let max_line = editor.buffer().line_count().saturating_sub(1);
    let target_line = if editor.count().is_some() {
        count.saturating_sub(1).min(max_line)
    } else {
        max_line
    };

    // Normalize so start_line <= end_line
    let start_line = cursor_line.min(target_line);
    let end_line = cursor_line.max(target_line);

    match operator {
        Operator::Indent => {
            helpers::indent_lines_with_tracking(editor, start_line, end_line + 1, cursor_before)?;
        }
        Operator::Dedent => {
            helpers::dedent_lines_with_tracking(editor, start_line, end_line + 1, cursor_before)?;
        }
        Operator::AutoIndent => {
            let options = editor.indent_options();
            helpers::auto_indent_lines_with_tracking(editor, start_line, end_line + 1, options)?;
        }
        Operator::Delete => {
            let deleted = editor.record_operation(
                |buf| buf.delete_to_last_line(target_line),
                Some(RepeatAction::DeleteToLastLine { target_line }),
            );
            if !deleted.is_empty() {
                editor.delete_to_register_with_type(deleted, RegisterType::Line);
            }
        }
        Operator::Yank => {
            // Yank from start_line to end_line (inclusive, line-wise).
            // `line_text` strips terminators; re-add `\n` per line so the
            // register stores linewise content with the standard one-`\n`-
            // per-line shape.
            let mut yanked = String::new();
            for line_idx in start_line..=end_line {
                if let Some(line) = editor.buffer().line_text(line_idx) {
                    yanked.push_str(&line);
                    yanked.push('\n');
                }
            }
            editor.yank_to_register_with_type(yanked, RegisterType::Line);
            editor.set_yank_flash_lines(start_line, end_line);
            // Cursor stays at original position for yank
        }
        Operator::Fold => {
            editor
                .buffer_mut()
                .fold_manager_mut()
                .create_fold(start_line, end_line);
        }
        Operator::Change => {
            change_lines(
                editor,
                start_line,
                end_line + 1,
                RepeatAction::DeleteToLastLine { target_line },
            )?;
        }
        Operator::Lowercase | Operator::Uppercase | Operator::ToggleCase | Operator::Surround => {
            apply_lines(editor, operator, start_line, end_line, cursor_before)?;
        }
    }

    editor.clear_count();
    Ok(true)
}

/// Handle gg motion with operator (dgg, ygg, cgg, >gg, <gg, zfgg, ysgg)
fn handle_gg_motion(editor: &mut Editor, operator: Operator, count: usize) -> Result<bool> {
    editor.reset_input_state();

    let cursor_line = editor.buffer().cursor().line();
    let cursor_before = CursorPos::new(cursor_line, editor.buffer().cursor().col());
    let max_line = editor.buffer().line_count().saturating_sub(1);
    let target_line = if editor.count().is_some() {
        count.saturating_sub(1).min(max_line)
    } else {
        0
    };

    // Normalize so start_line <= end_line
    let start_line = cursor_line.min(target_line);
    let end_line = cursor_line.max(target_line);

    match operator {
        Operator::Delete => {
            let deleted = editor.record_operation(
                |buf| buf.delete_to_first_line(target_line),
                Some(RepeatAction::DeleteToFirstLine { target_line }),
            );
            if !deleted.is_empty() {
                editor.delete_to_register_with_type(deleted, RegisterType::Line);
            }
        }
        Operator::Yank => {
            // Yank from start_line to end_line (inclusive, line-wise).
            // `line_text` strips terminators; re-add `\n` per line so the
            // register stores linewise content with the standard one-`\n`-
            // per-line shape.
            let mut yanked = String::new();
            for line_idx in start_line..=end_line {
                if let Some(line) = editor.buffer().line_text(line_idx) {
                    yanked.push_str(&line);
                    yanked.push('\n');
                }
            }
            editor.yank_to_register_with_type(yanked, RegisterType::Line);
            editor.set_yank_flash_lines(start_line, end_line);
            // Cursor stays at original position for yank
        }
        Operator::Indent => {
            helpers::indent_lines_with_tracking(editor, start_line, end_line + 1, cursor_before)?;
        }
        Operator::Dedent => {
            helpers::dedent_lines_with_tracking(editor, start_line, end_line + 1, cursor_before)?;
        }
        Operator::AutoIndent => {
            let options = editor.indent_options();
            helpers::auto_indent_lines_with_tracking(editor, start_line, end_line + 1, options)?;
        }
        Operator::Fold => {
            editor
                .buffer_mut()
                .fold_manager_mut()
                .create_fold(start_line, end_line);
        }
        Operator::Change => {
            change_lines(
                editor,
                start_line,
                end_line + 1,
                RepeatAction::DeleteToFirstLine { target_line },
            )?;
        }
        Operator::Lowercase | Operator::Uppercase | Operator::ToggleCase | Operator::Surround => {
            apply_lines(editor, operator, start_line, end_line, cursor_before)?;
        }
    }

    editor.clear_count();
    Ok(true)
}

// =====================================================================
// Individual operator handlers
// =====================================================================

fn handle_dd(editor: &mut Editor, count: usize) -> Result<()> {
    let deleted = editor.record_operation(
        |buf| buf.delete_lines(count),
        Some(RepeatAction::DeleteLines { count }),
    );
    if !deleted.is_empty() {
        editor.delete_to_register_with_type(deleted, RegisterType::Line);
    }
    editor.clear_count();
    Ok(())
}

/// Shared ceremony for a **charwise** change operator (`s`, …): record the
/// deletion, push an undo token, yank the deleted text to the
/// register, register the dot-repeat action, and drop into insert mode.
///
/// The `delete` closure performs the deletion and must leave the cursor at the
/// insert point. Change deletes must NOT clamp the cursor to the normal-mode
/// bound — in insert mode `col == line_len` (append at EOL) is valid. Use the
/// `Buffer::change_*` methods (un-clamped), not the `delete_*` ones used by the
/// `d` operators. Linewise changes (`cc`, `cj`, `ck`) don't use this.
pub(super) fn change_with(
    editor: &mut Editor,
    delete_action: RepeatAction,
    delete: impl FnOnce(&mut crate::buffer::Buffer) -> String,
) -> Result<()> {
    let cursor_before = editor.cursor_position();
    let register = editor.pending_register();

    let (deleted, edits) = editor.buffer_mut().record(delete);
    let delete_token = if !edits.is_empty() {
        let cursor_after = editor.cursor_position();
        Some(editor.push_recorded_undo(edits, cursor_before, cursor_after))
    } else {
        None
    };
    if !deleted.is_empty() {
        editor.delete_to_register(deleted);
        editor.mark_buffer_modified();
    }

    editor
        .buffer_mut()
        .change_manager_mut()
        .last_repeat_register = register;
    editor.set_pending_change_repeat(PendingChangeRepeat {
        delete_action,
        linewise: false,
        delete_token,
    });
    editor.start_change_building(editor.cursor_position());
    editor.clear_count();
    editor.set_mode(Mode::Insert);
    Ok(())
}

pub(super) fn change_lines(
    editor: &mut Editor,
    start_line: usize,
    end_line: usize,
    delete_action: RepeatAction,
) -> Result<()> {
    let cursor_before = editor.cursor_position();
    let (deleted, edits) = editor
        .buffer_mut()
        .record(|buf| buf.change_lines(start_line, end_line));
    let cursor_after = editor.cursor_position();
    let delete_token = if edits.is_empty() {
        None
    } else {
        Some(editor.push_recorded_undo(edits, cursor_before, cursor_after))
    };
    editor.delete_to_register_with_type(deleted, RegisterType::Line);
    editor.set_pending_change_repeat(PendingChangeRepeat {
        delete_action,
        linewise: true,
        delete_token,
    });
    editor.start_change_building(cursor_after);
    editor.clear_count();
    editor.set_mode(Mode::Insert);
    Ok(())
}

fn handle_cc(editor: &mut Editor, count: usize) -> Result<()> {
    let count = editor.linewise_count_over_folds(count);
    let start = editor.buffer().cursor().line();
    let end = (start + count).min(editor.buffer().line_count());
    change_lines(editor, start, end, RepeatAction::DeleteLines { count })
}
