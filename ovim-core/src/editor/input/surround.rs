//! Input state handler and execution helpers for built-in vim-surround
//! (`ds`, `cs`, `ys`, `yss`, and Visual `S`).

use crate::editor::input::helpers;
use crate::editor::input_state::{
    InputState, SurroundAddRange, SurroundRepeatOrigin, SurroundState, SurroundTagAction,
};
use crate::editor::Editor;
use crate::mode::Mode;
use crate::repeat_action::RepeatAction;
use crate::surround::{
    find_surround, replace_spans_in_buffer, trimmed_lines_range, wrap_char_range_in_buffer,
    wrap_lines_block_in_buffer, wrap_visual_block_in_buffer, ReplacementKey, SurroundReplacement,
    SurroundTarget,
};
use crate::unicode::{grapheme_count, grapheme_to_char_col, CharCol, GraphemeCol};
use crate::{KeyCode, KeyEvent, Modifiers};
use anyhow::Result;

/// Handles a keypress while `editor.input_state()` is `InputState::Surround(state)`.
pub fn handle_surround_input(
    editor: &mut Editor,
    key_event: KeyEvent,
    state: SurroundState,
) -> Result<()> {
    // Esc or Ctrl-C cancels any pending surround sequence cleanly.
    if key_event.code == KeyCode::Esc
        || (key_event.code == KeyCode::Char('c')
            && key_event.modifiers.contains(Modifiers::CONTROL))
    {
        if matches!(state, SurroundState::TagPrompt { .. }) {
            editor.clear_status_message();
        }
        cancel_surround(editor);
        return Ok(());
    }

    match state {
        SurroundState::DeleteTarget => {
            let Some(ch) = plain_char(key_event) else {
                cancel_surround(editor);
                return Ok(());
            };
            editor.reset_input_state();
            editor.clear_count();
            if let Some(target) = SurroundTarget::from_char(ch) {
                execute_delete(editor, target);
            }
        }
        SurroundState::ChangeOld => {
            let Some(ch) = plain_char(key_event) else {
                cancel_surround(editor);
                return Ok(());
            };
            if let Some(target) = SurroundTarget::from_char(ch) {
                editor.set_input_state(InputState::Surround(SurroundState::ChangeNew { target }));
            } else {
                cancel_surround(editor);
            }
        }
        SurroundState::ChangeNew { target } => {
            let Some(ch) = plain_char(key_event) else {
                cancel_surround(editor);
                return Ok(());
            };
            match SurroundReplacement::from_char(ch) {
                ReplacementKey::Ready(replacement) => {
                    editor.reset_input_state();
                    editor.clear_count();
                    execute_change(editor, target, replacement);
                }
                ReplacementKey::TagPrompt => {
                    editor.set_input_state(InputState::Surround(SurroundState::TagPrompt {
                        action: SurroundTagAction::Change { target },
                        input: String::new(),
                    }));
                    editor.set_status_message("<".to_string());
                }
                ReplacementKey::Cancel => {
                    cancel_surround(editor);
                }
            }
        }
        SurroundState::AddDelim { range, repeat } => {
            let Some(ch) = plain_char(key_event) else {
                cancel_surround(editor);
                return Ok(());
            };
            match SurroundReplacement::from_char(ch) {
                ReplacementKey::Ready(replacement) => {
                    editor.reset_input_state();
                    editor.clear_count();
                    if editor.mode().is_visual() {
                        helpers::exit_visual_mode_to_normal(editor);
                    }
                    execute_add(editor, range, replacement, repeat);
                }
                ReplacementKey::TagPrompt => {
                    editor.set_input_state(InputState::Surround(SurroundState::TagPrompt {
                        action: SurroundTagAction::Add { range, repeat },
                        input: String::new(),
                    }));
                    editor.set_status_message("<".to_string());
                }
                ReplacementKey::Cancel => {
                    cancel_surround(editor);
                }
            }
        }
        SurroundState::TagPrompt { action, mut input } => match key_event.code {
            KeyCode::Enter | KeyCode::Char('>')
                if !key_event
                    .modifiers
                    .intersects(Modifiers::CONTROL | Modifiers::ALT) =>
            {
                editor.clear_status_message();
                editor.reset_input_state();
                editor.clear_count();
                let was_visual = editor.mode().is_visual();
                if was_visual {
                    helpers::exit_visual_mode_to_normal(editor);
                }
                if let Some(replacement) = SurroundReplacement::from_tag_input(&input) {
                    match action {
                        SurroundTagAction::Change { target } => {
                            execute_change(editor, target, replacement);
                        }
                        SurroundTagAction::Add { range, repeat } => {
                            execute_add(editor, range, replacement, repeat);
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                if input.pop().is_none() {
                    editor.clear_status_message();
                    cancel_surround(editor);
                } else {
                    editor.set_status_message(format!("<{input}"));
                    editor.set_input_state(InputState::Surround(SurroundState::TagPrompt {
                        action,
                        input,
                    }));
                }
            }
            KeyCode::Char(c)
                if !key_event
                    .modifiers
                    .intersects(Modifiers::CONTROL | Modifiers::ALT) =>
            {
                input.push(c);
                editor.set_status_message(format!("<{input}"));
                editor.set_input_state(InputState::Surround(SurroundState::TagPrompt {
                    action,
                    input,
                }));
            }
            _ => {
                editor.clear_status_message();
                cancel_surround(editor);
            }
        },
    }

    Ok(())
}

/// Captures the current visual selection and waits for a delimiter key (`S<delim>`).
pub fn begin_visual_surround(editor: &mut Editor) {
    let Some(((start_line, start_col), (end_line, end_col))) = editor.visual_selection() else {
        return;
    };
    let range = match editor.mode() {
        Mode::Visual => {
            let start_text = editor
                .buffer()
                .line_text(start_line)
                .map(|t| t.to_string())
                .unwrap_or_default();
            let end_text = editor
                .buffer()
                .line_text(end_line)
                .map(|t| t.to_string())
                .unwrap_or_default();
            let end_gcount = grapheme_count(&end_text);
            let start_c = grapheme_to_char_col(&start_text, GraphemeCol(start_col));
            let end_c = grapheme_to_char_col(&end_text, GraphemeCol((end_col + 1).min(end_gcount)));
            SurroundAddRange::Charwise {
                start_line,
                start_col: start_c,
                end_line,
                end_col: end_c,
            }
        }
        Mode::VisualLine => SurroundAddRange::Linewise {
            first_line: start_line,
            last_line: end_line,
        },
        Mode::VisualBlock => SurroundAddRange::Blockwise {
            start_line,
            end_line,
            start_col: GraphemeCol(start_col),
            end_col_inclusive: GraphemeCol(end_col),
            extend_to_eol: editor.visual_block_dollar(),
        },
        _ => return,
    };

    editor.set_input_state(InputState::Surround(SurroundState::AddDelim {
        range,
        repeat: SurroundRepeatOrigin::None,
    }));
}

/// Begins `yss` (inline trimmed line surround) for `count` lines from the cursor.
pub fn begin_line_surround(editor: &mut Editor, count: usize) {
    let start_line = editor.buffer().cursor().line();
    let Some((sl, sc, el, ec)) = trimmed_lines_range(editor.buffer(), start_line, count) else {
        editor.reset_input_state();
        editor.clear_count();
        return;
    };
    editor.clear_count();
    editor.set_input_state(InputState::Surround(SurroundState::AddDelim {
        range: SurroundAddRange::Charwise {
            start_line: sl,
            start_col: sc,
            end_line: el,
            end_col: ec,
        },
        repeat: SurroundRepeatOrigin::Line { count },
    }));
}

/// Begins `ys` over a resolved charwise grapheme range `(from_line, from_gcol)..(to_line, to_gcol)`.
pub fn begin_char_range_surround(
    editor: &mut Editor,
    from: (usize, usize),
    to: (usize, usize),
    repeat: SurroundRepeatOrigin,
) {
    let start_text = editor
        .buffer()
        .line_text(from.0)
        .map(|t| t.to_string())
        .unwrap_or_default();
    let end_text = editor
        .buffer()
        .line_text(to.0)
        .map(|t| t.to_string())
        .unwrap_or_default();
    let end_g = to.1.min(grapheme_count(&end_text));
    let start_col = grapheme_to_char_col(&start_text, GraphemeCol(from.1));
    let end_col = grapheme_to_char_col(&end_text, GraphemeCol(end_g));
    editor.set_input_state(InputState::Surround(SurroundState::AddDelim {
        range: SurroundAddRange::Charwise {
            start_line: from.0,
            start_col,
            end_line: to.0,
            end_col,
        },
        repeat,
    }));
}

/// Begins `ys` over a resolved char-column range (e.g. from a text object).
pub fn begin_text_object_surround(
    editor: &mut Editor,
    start_line: usize,
    start_col: CharCol,
    end_line: usize,
    end_col: CharCol,
    linewise: bool,
    repeat: SurroundRepeatOrigin,
) {
    let range = if linewise {
        let last_line = if end_col.0 == 0 && end_line > start_line {
            end_line - 1
        } else {
            end_line
        };
        SurroundAddRange::Linewise {
            first_line: start_line,
            last_line,
        }
    } else {
        SurroundAddRange::Charwise {
            start_line,
            start_col,
            end_line,
            end_col,
        }
    };
    editor.set_input_state(InputState::Surround(SurroundState::AddDelim {
        range,
        repeat,
    }));
}

/// Begins `ys` over whole lines `first_line..=last_line`.
pub fn begin_linewise_surround(
    editor: &mut Editor,
    first_line: usize,
    last_line: usize,
    repeat: SurroundRepeatOrigin,
) {
    editor.set_input_state(InputState::Surround(SurroundState::AddDelim {
        range: SurroundAddRange::Linewise {
            first_line,
            last_line,
        },
        repeat,
    }));
}

/// Executes `ds<target>` with single-step undo and dot-repeat.
pub fn execute_delete(editor: &mut Editor, target: SurroundTarget) {
    let Some(spans) = find_surround(editor.buffer(), target) else {
        return;
    };
    let cursor_before = editor.cursor_position();
    let ((), edits) = editor.buffer_mut().record(|buf| {
        replace_spans_in_buffer(buf, spans, "", "");
    });
    let cursor_after = editor.cursor_position();
    if !edits.is_empty() {
        editor.push_recorded_undo(edits, cursor_before, cursor_after);
        editor.set_repeat_action(RepeatAction::SurroundDelete { target });
    }
    helpers::clamp_cursor_to_buffer(editor);
}

/// Executes `cs<target><replacement>` with single-step undo and dot-repeat.
pub fn execute_change(
    editor: &mut Editor,
    target: SurroundTarget,
    replacement: SurroundReplacement,
) {
    let Some(spans) = find_surround(editor.buffer(), target) else {
        return;
    };
    let cursor_before = editor.cursor_position();
    let ((), edits) = editor.buffer_mut().record(|buf| {
        replace_spans_in_buffer(buf, spans, &replacement.open, &replacement.close);
    });
    let cursor_after = editor.cursor_position();
    if !edits.is_empty() {
        editor.push_recorded_undo(edits, cursor_before, cursor_after);
        editor.set_repeat_action(RepeatAction::SurroundChange {
            target,
            replacement,
        });
    }
    helpers::clamp_cursor_to_buffer(editor);
}

/// Executes `ys` / `yss` / Visual `S` with single-step undo and optional dot-repeat.
pub fn execute_add(
    editor: &mut Editor,
    range: SurroundAddRange,
    replacement: SurroundReplacement,
    repeat: SurroundRepeatOrigin,
) {
    let cursor_before = editor.cursor_position();
    let ((), edits) = editor.buffer_mut().record(|buf| match &range {
        SurroundAddRange::Charwise {
            start_line,
            start_col,
            end_line,
            end_col,
        } => {
            wrap_char_range_in_buffer(
                buf,
                *start_line,
                *start_col,
                *end_line,
                *end_col,
                &replacement,
            );
        }
        SurroundAddRange::Linewise {
            first_line,
            last_line,
        } => {
            wrap_lines_block_in_buffer(buf, *first_line, *last_line, &replacement);
        }
        SurroundAddRange::Blockwise {
            start_line,
            end_line,
            start_col,
            end_col_inclusive,
            extend_to_eol,
        } => {
            wrap_visual_block_in_buffer(
                buf,
                *start_line,
                *end_line,
                *start_col,
                *end_col_inclusive,
                *extend_to_eol,
                &replacement,
            );
        }
    });
    let cursor_after = editor.cursor_position();
    if !edits.is_empty() {
        editor.push_recorded_undo(edits, cursor_before, cursor_after);
        let repeat_action = match repeat {
            SurroundRepeatOrigin::Line { count } => {
                Some(RepeatAction::SurroundAddLine { count, replacement })
            }
            SurroundRepeatOrigin::TextObject { object_type, count } => {
                Some(RepeatAction::SurroundAddTextObject {
                    object_type,
                    count,
                    replacement,
                })
            }
            SurroundRepeatOrigin::Motion { motion, count } => {
                Some(RepeatAction::SurroundAddMotion {
                    motion,
                    count,
                    replacement,
                })
            }
            SurroundRepeatOrigin::None => None,
        };
        if let Some(action) = repeat_action {
            editor.set_repeat_action(action);
        }
    }
    helpers::clamp_cursor_to_buffer(editor);
}

/// Replays `ys{motion}<delim>` for `.` dot-repeat.
pub(in crate::editor) fn repeat_add_motion(
    editor: &mut Editor,
    motion: crate::motion_range::Motion,
    count: usize,
    replacement: &SurroundReplacement,
) -> Result<()> {
    // Run the motion through Operator::Surround to capture the range, then apply immediately.
    crate::editor::input::repeat_operator_motion(
        editor,
        crate::editor::Operator::Surround,
        motion,
        count,
        None,
    )?;
    if let InputState::Surround(SurroundState::AddDelim { range, repeat }) =
        editor.input_state().clone()
    {
        editor.reset_input_state();
        execute_add(editor, range, replacement.clone(), repeat);
    }
    Ok(())
}

fn cancel_surround(editor: &mut Editor) {
    editor.reset_input_state();
    editor.clear_count();
    if editor.mode().is_visual() {
        helpers::exit_visual_mode_to_normal(editor);
    }
}

fn plain_char(key_event: KeyEvent) -> Option<char> {
    if key_event
        .modifiers
        .intersects(Modifiers::CONTROL | Modifiers::ALT)
    {
        return None;
    }
    match key_event.code {
        KeyCode::Char(c) => Some(c),
        _ => None,
    }
}
