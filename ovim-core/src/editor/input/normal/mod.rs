//! Normal mode input handling.
//!
//! This module dispatches normal mode key events to specialized handlers.
//! Each handler returns `Result<bool>`:
//! - `Ok(true)` - Key was handled, stop dispatching
//! - `Ok(false)` - Key was not handled, try next handler
//! - `Err(_)` - Error occurred

mod editing_commands;
mod mode_transitions;
mod motions_input;
mod operator_motion;
mod operators;
mod pending_commands;
mod text_objects;

pub(super) use operator_motion::{apply_motion_operator, finish_operator_search};

/// A cursor motion as Normal mode runs it, for the modes that share them.
pub(super) fn handle_motion(editor: &mut Editor, key_event: KeyEvent) -> Result<bool> {
    motions_input::try_handle(editor, key_event)
}

/// The word (`big`: the WORD) under or after the cursor, as `*` picks it.
pub(super) fn word_under_cursor(editor: &Editor, big: bool) -> Option<String> {
    if big {
        let cursor = editor.buffer().cursor();
        let line = editor.buffer().line_text(cursor.line())?;
        let graphemes: Vec<&str> =
            unicode_segmentation::UnicodeSegmentation::graphemes(&*line, true).collect();
        let blank = |index: usize| graphemes[index].chars().all(char::is_whitespace);
        let on = (cursor.col().0..graphemes.len()).find(|&index| !blank(index))?;
        let start = (0..on)
            .rev()
            .find(|&index| blank(index))
            .map_or(0, |index| index + 1);
        let end = (on..graphemes.len())
            .find(|&index| blank(index))
            .unwrap_or(graphemes.len());
        return Some(graphemes[start..end].concat());
    }
    motions_input::word_at_or_after_cursor(editor).map(|(word, _)| word)
}

/// `.` for an operator over a motion. `inserted_text` is what a `c{motion}`
/// typed, `None` for every other operator.
pub(in crate::editor) fn repeat_operator_motion(
    editor: &mut Editor,
    operator: crate::editor::Operator,
    motion: crate::motion_range::Motion,
    count: usize,
    inserted_text: Option<&str>,
) -> Result<()> {
    match inserted_text {
        Some(text) => operator_motion::repeat_change(editor, motion, count, text),
        None => operator_motion::apply_motion_operator(editor, operator, motion, count),
    }
}

use crate::editor::Editor;
use crate::{KeyCode, KeyEvent, Modifiers};
use anyhow::Result;

/// Handle a key event in normal mode.
///
/// This dispatcher tries each handler in priority order until one handles the key.
pub fn handle_normal_mode(editor: &mut Editor, key_event: KeyEvent) -> Result<()> {
    if editor.handle_pseudocode_key(key_event) {
        return Ok(());
    }
    // The run console can be passive rather than focused, so Escape must hide it
    // even when a pending operator or multi-key command consumes the key. The
    // test panel stays: Escape is part of ordinary editing, and `<Space>tt`
    // closes the panel.
    if key_event.code == KeyCode::Esc {
        editor.close_run_console();
    }

    // 0. Buffer-local keys of the branch diff review (Enter / q / r / s). Only
    //    when nothing is pending so `]c`, counts and searches still work.
    if try_handle_diff_review_key(editor, key_event) {
        return Ok(());
    }

    // 1. Try pending operators (dd, dw, yy, etc.)
    if operators::try_handle(editor, key_event)? {
        return Ok(());
    }

    // 2. Try text objects after operator (diw, ci", etc.)
    if text_objects::try_handle(editor, key_event)? {
        return Ok(());
    }

    // 3. Try pending commands (g*, z*, m*, etc.)
    if pending_commands::try_handle(editor, key_event)? {
        return Ok(());
    }

    // 4. Try mode transitions (i, a, v, :, etc.)
    if mode_transitions::try_handle(editor, key_event)? {
        return Ok(());
    }

    // 5. Try editing commands (x, D, p, etc.)
    if editing_commands::try_handle(editor, key_event)? {
        return Ok(());
    }

    // 6. Try motions (h, j, k, l, w, b, etc.)
    if motions_input::try_handle(editor, key_event)? {
        return Ok(());
    }

    // 7. Set up operators and pending commands for multi-key sequences
    if setup_pending_state(editor, key_event)? {
        return Ok(());
    }

    // Clear count on unrecognized key
    editor.clear_count();
    Ok(())
}

/// Keys that only apply while the branch diff review buffer is current.
fn try_handle_diff_review_key(editor: &mut Editor, key_event: KeyEvent) -> bool {
    use crate::editor::InputState;

    if !editor.is_diff_review_buffer()
        || !matches!(editor.input_state(), InputState::Normal)
        || editor.count().is_some()
    {
        return false;
    }
    match key_event.code {
        KeyCode::Char('x')
            if !key_event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT) =>
        {
            editor.toggle_diff_review_check_at_cursor()
        }
        KeyCode::Char('X')
            if !key_event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT) =>
        {
            editor.toggle_diff_review_show_checked()
        }
        KeyCode::Enter => editor.diff_review_open_at_cursor(),
        KeyCode::Char('q') => editor.close_diff_review(),
        KeyCode::Char('r') => editor.refresh_diff_review(),
        KeyCode::Char('s') => editor.toggle_diff_review_layout(),
        KeyCode::Char('K')
            if !key_event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT) =>
        {
            editor.expand_diff_context_at_cursor(true)
        }
        KeyCode::Char('J')
            if !key_event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT) =>
        {
            editor.expand_diff_context_at_cursor(false)
        }
        KeyCode::Char('w')
            if key_event.modifiers.is_empty()
                && editor
                    .diff_review()
                    .is_some_and(|state| state.custom().is_some()) =>
        {
            editor.toggle_diff_review_equal_changes();
        }
        KeyCode::Char('a')
            if key_event.modifiers.is_empty()
                && editor
                    .diff_review()
                    .and_then(|state| state.custom())
                    .is_some_and(|review| {
                        review
                            .sections
                            .iter()
                            .any(|section| section.message.is_some())
                    }) =>
        {
            editor.toggle_diff_review_notes();
        }
        KeyCode::Char('o')
            if !key_event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT) =>
        {
            editor.begin_diff_comment(false)
        }
        KeyCode::Char('O')
            if !key_event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT) =>
        {
            editor.begin_diff_comment(true)
        }
        KeyCode::Char('D')
            if !key_event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT)
                && editor.delete_diff_comment_at_cursor() => {}
        KeyCode::Char('o') if key_event.modifiers.contains(Modifiers::ALT) => {
            if let Err(error) = editor.toggle_diff_review_overlay() {
                editor.set_status_message(format!("Diff overlay: {error:#}"));
            }
        }
        KeyCode::Char('O') if key_event.modifiers.contains(Modifiers::ALT) => {
            if let Err(error) = editor.open_saved_diff_overlay() {
                editor.set_status_message(format!("Diff overlay: {error:#}"));
            }
        }
        _ => return false,
    }
    true
}

/// Set up pending operators or commands for multi-key sequences.
fn setup_pending_state(editor: &mut Editor, key_event: KeyEvent) -> Result<bool> {
    use crate::editor::{CharMotion, InputState, Operator};

    let KeyCode::Char(key) = key_event.code else {
        return Ok(false);
    };
    // Ctrl/Alt chords are never the plain-letter command (`<C-c>` is not `c`).
    if key_event
        .modifiers
        .intersects(Modifiers::CONTROL | Modifiers::ALT)
    {
        return Ok(false);
    }
    let awaiting = |motion| InputState::AwaitingChar {
        motion,
        operator: None,
    };
    let operator = match key {
        'd' => Some(Operator::Delete),
        'y' => Some(Operator::Yank),
        'c' => Some(Operator::Change),
        '>' => Some(Operator::Indent),
        '<' => Some(Operator::Dedent),
        '=' => Some(Operator::AutoIndent),
        _ => None,
    };
    if let Some(operator) = operator {
        editor.enter_operator_pending(operator);
        return Ok(true);
    }
    let state = match key {
        'g' => InputState::GPrefix { operator: None },
        'z' => InputState::ZPrefix,
        'Z' => InputState::QuitPrefix,
        '[' | ']' => InputState::BracketPrefix { bracket: key },
        '"' => InputState::RegisterPending,
        'q' if editor.is_recording_macro() => {
            editor.stop_macro_recording();
            return Ok(true);
        }
        'q' => InputState::MacroPrefix { is_recording: true },
        '@' => InputState::MacroPrefix {
            is_recording: false,
        },
        'm' => awaiting(CharMotion::Mark),
        '\'' => awaiting(CharMotion::JumpMarkLine),
        '`' => awaiting(CharMotion::JumpMarkExact),
        'r' => awaiting(CharMotion::Replace),
        'f' => awaiting(CharMotion::Find),
        'F' => awaiting(CharMotion::FindBack),
        't' => awaiting(CharMotion::Till),
        'T' => awaiting(CharMotion::TillBack),
        // Leader key (configurable via vim.g.mapleader, default: space)
        c if c == editor.leader_key() => InputState::Leader { keys: vec![] },
        _ => return Ok(false),
    };
    editor.set_input_state(state);
    Ok(true)
}
