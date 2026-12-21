//! Motions after an operator that have no hand-written (operator, motion) arm.
//!
//! A [`Motion`] moves the cursor to its target and says how vim classifies the
//! range it spans ([`Reach`]); [`apply_between`] then applies any operator to that
//! classified range uniformly, so each new motion is one enum variant instead of
//! a handler per operator.

use crate::editor::input::char_motion::{
    apply_charwise_operator, apply_linewise_operator, resolve_mark,
};
use crate::editor::input::{case, helpers};
use crate::editor::{CursorPos, Editor, FindDirection, Motions, Operator};
use crate::motion_range::{Motion, MotionRange, Wise};
use crate::repeat_action::{CaseTransform, RepeatAction};
use crate::unicode::{CharCol, GraphemeCol};
use crate::KeyCode;
use anyhow::Result;

/// How the range from the cursor to a motion's target is classified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::editor::input) enum Reach {
    /// The target character is not part of the range (`:help exclusive`).
    Exclusive,
    /// The target character is part of the range.
    Inclusive,
    /// Whole lines from the cursor line to the target line.
    Linewise,
}

impl Motion {
    /// The motion a key stands for after an operator (`g_prefix`: after `g`).
    pub(super) fn from_key(code: KeyCode, g_prefix: bool) -> Option<Self> {
        Some(match (g_prefix, code) {
            (true, KeyCode::Char('e')) => Self::WordEndBackward { big: false },
            (true, KeyCode::Char('E')) => Self::WordEndBackward { big: true },
            (true, _) => return None,
            (false, KeyCode::Char('h') | KeyCode::Left | KeyCode::Backspace) => Self::Left,
            (false, KeyCode::Char('l' | ' ') | KeyCode::Right) => Self::Right,
            (false, KeyCode::Char('j') | KeyCode::Down) => Self::Down,
            (false, KeyCode::Char('k') | KeyCode::Up) => Self::Up,
            (false, KeyCode::Char('w')) => Self::WordForward { big: false },
            (false, KeyCode::Char('W')) => Self::WordForward { big: true },
            (false, KeyCode::Char('b')) => Self::WordBackward { big: false },
            (false, KeyCode::Char('B')) => Self::WordBackward { big: true },
            (false, KeyCode::Char('e')) => Self::WordEnd { big: false },
            (false, KeyCode::Char('E')) => Self::WordEnd { big: true },
            (false, KeyCode::Char('0')) => Self::LineStart,
            (false, KeyCode::Char('^')) => Self::FirstNonBlank,
            (false, KeyCode::Char('$')) => Self::LineEnd,
            (false, KeyCode::Char('_')) => Self::FirstNonBlankDown,
            (false, KeyCode::Char('+') | KeyCode::Enter) => Self::NextLine,
            (false, KeyCode::Char('-')) => Self::PreviousLine,
            (false, KeyCode::Char('|')) => Self::Column,
            (false, KeyCode::Char('}')) => Self::ParagraphForward,
            (false, KeyCode::Char('{')) => Self::ParagraphBackward,
            (false, KeyCode::Char(')')) => Self::SentenceForward,
            (false, KeyCode::Char('(')) => Self::SentenceBackward,
            (false, KeyCode::Char('%')) => Self::MatchingBracket,
            (false, KeyCode::Char('n')) => Self::SearchNext,
            (false, KeyCode::Char('N')) => Self::SearchPrevious,
            (false, KeyCode::Char(';')) => Self::FindRepeat { reverse: false },
            (false, KeyCode::Char(',')) => Self::FindRepeat { reverse: true },
            _ => return None,
        })
    }

    fn reach(self, editor: &Editor, cw_word_end: bool) -> Reach {
        if cw_word_end {
            return Reach::Inclusive;
        }
        match self {
            Self::Down
            | Self::Up
            | Self::FirstNonBlankDown
            | Self::NextLine
            | Self::PreviousLine
            | Self::GotoLastLine { .. }
            | Self::GotoFirstLine { .. }
            | Self::Mark {
                line_wise: true, ..
            } => Reach::Linewise,
            Self::WordEnd { .. }
            | Self::WordEndBackward { .. }
            | Self::LineEnd
            | Self::MatchingBracket
            | Self::CharFind { forward: true, .. } => Reach::Inclusive,
            Self::ParagraphForward if Motions::paragraph_end_is_inclusive(editor.buffer()) => {
                Reach::Inclusive
            }
            // The repeated find is inclusive going forward, exclusive going back.
            Self::FindRepeat { reverse } => match editor.get_last_find().map(|find| find.2) {
                Some(direction) if (direction == FindDirection::Forward) != reverse => {
                    Reach::Inclusive
                }
                _ => Reach::Exclusive,
            },
            _ => Reach::Exclusive,
        }
    }

    /// Moves the cursor to the target of the motion; `false` when the motion
    /// fails (vim then cancels the operator).
    fn apply(self, editor: &mut Editor, count: usize, cw_word_end: bool) -> bool {
        let before = editor.cursor_position();
        match self {
            Self::Left => {
                let col = before.col.0.saturating_sub(count);
                editor.buffer_mut().cursor_mut().set_col(GraphemeCol(col));
                return true;
            }
            Self::Right => {
                // Past the last character: an operator may take it.
                let len = editor.buffer().line_index(before.line).grapheme_count();
                let col = (before.col.0 + count).min(len);
                editor.buffer_mut().cursor_mut().set_col(GraphemeCol(col));
                return true;
            }
            Self::Down => {
                let steps = editor.down_count_over_folds(count);
                let last = editor.buffer().line_count().saturating_sub(1);
                let line = (before.line + steps).min(last);
                editor.buffer_mut().cursor_mut().set_line(line);
                return line != before.line;
            }
            Self::Up => {
                let line = before.line.saturating_sub(count);
                editor.buffer_mut().cursor_mut().set_line(line);
                return line != before.line;
            }
            Self::WordForward { big } if cw_word_end => {
                // Vim `:help cw`: on a non-blank, `cw`/`cW` changes to the end
                // of the current word (inclusive) instead of eating trailing spaces.
                let buf = editor.buffer_mut();
                if big {
                    Motions::word_end_forward_big_prefer_current(buf, count);
                } else {
                    Motions::word_end_forward_prefer_current(buf, count);
                }
            }
            Self::WordForward { big } => {
                // With an operator the last word stops at the end of its line, unless
                // it started on an empty line: then the range reaches the next
                // word and the exclusive rules (`MotionRange`) classify it.
                let buf = editor.buffer_mut();
                let (line, end) = buf.operator_word_forward_end(count, big);
                let natural_line = buf.cursor().line();
                if !(line < natural_line && buf.line_len(line) == 0) {
                    let col = buf.line_index(line).char_to_grapheme(end);
                    buf.cursor_mut().set_position(line, col);
                }
            }
            Self::WordBackward { big } => {
                let buf = editor.buffer_mut();
                if big {
                    Motions::word_backward_big(buf, count)
                } else {
                    Motions::word_backward(buf, count)
                }
            }
            Self::WordEnd { big } => {
                let buf = editor.buffer_mut();
                if big {
                    Motions::word_end_forward_big(buf, count)
                } else {
                    Motions::word_end_forward(buf, count)
                }
            }
            Self::WordEndBackward { big } => {
                let buf = editor.buffer_mut();
                if big {
                    Motions::word_end_backward_big(buf, count)
                } else {
                    Motions::word_end_backward(buf, count)
                }
            }
            Self::LineStart => editor.buffer_mut().cursor_mut().set_col(GraphemeCol::ZERO),
            Self::FirstNonBlank => Motions::first_non_blank(editor.buffer_mut()),
            Self::LineEnd => {
                let last = editor.buffer().line_count().saturating_sub(1);
                // `2$` on the last line: there is no line below to end on.
                if count > 1 && before.line == last {
                    return false;
                }
                let line = (before.line + count - 1).min(last);
                let len = editor.buffer().line_index(line).grapheme_count();
                editor
                    .buffer_mut()
                    .cursor_mut()
                    .set_position(line, GraphemeCol(len.saturating_sub(1)));
            }
            Self::FirstNonBlankDown => {
                let last = editor.buffer().line_count().saturating_sub(1);
                if count > 1 && before.line >= last {
                    return false;
                }
                let line = (before.line + count - 1).min(last);
                editor.buffer_mut().cursor_mut().set_line(line);
                Motions::first_non_blank(editor.buffer_mut());
            }
            Self::NextLine => Motions::plus_motion(editor.buffer_mut(), count),
            Self::PreviousLine => Motions::minus_motion(editor.buffer_mut(), count),
            Self::Column => {
                let len = editor.buffer().line_index(before.line).grapheme_count();
                let col = (count - 1).min(len.saturating_sub(1));
                editor.buffer_mut().cursor_mut().set_col(GraphemeCol(col));
            }
            Self::ParagraphForward => {
                if !Motions::paragraph_forward(editor.buffer_mut(), count) {
                    return false;
                }
            }
            Self::ParagraphBackward => {
                if !Motions::paragraph_backward(editor.buffer_mut(), count) {
                    return false;
                }
            }
            Self::SentenceForward => Motions::sentence_forward(editor.buffer_mut(), count),
            Self::SentenceBackward => Motions::sentence_backward(editor.buffer_mut(), count),
            Self::MatchingBracket => {
                return Motions::jump_to_matching_bracket(editor.buffer_mut());
            }
            Self::SearchNext | Self::SearchPrevious => {
                let reverse = matches!(self, Self::SearchPrevious);
                let Some((line, col)) = editor.search_target(reverse, count) else {
                    return false;
                };
                editor
                    .buffer_mut()
                    .cursor_mut()
                    .set_position(line, GraphemeCol(col));
            }
            Self::FindRepeat { reverse } => {
                // Reads the repeat count itself.
                editor.set_count(count);
                return editor.repeat_last_find(reverse);
            }
            Self::CharFind {
                target,
                forward,
                till,
            } => {
                let char_motion = match (forward, till) {
                    (true, false) => crate::editor::CharMotion::Find,
                    (true, true) => crate::editor::CharMotion::Till,
                    (false, false) => crate::editor::CharMotion::FindBack,
                    (false, true) => crate::editor::CharMotion::TillBack,
                };
                let moved = char_motion.execute(editor.buffer_mut(), target, count);
                if moved {
                    editor.set_last_find(target, char_motion.find_type(), char_motion.direction());
                }
                return moved;
            }
            Self::Mark { target, line_wise } => {
                let Some((mark_line, mark_col)) = resolve_mark(editor, target) else {
                    return false;
                };
                let col = if line_wise {
                    let fnb = editor.buffer().first_non_blank_col(mark_line);
                    editor.buffer().line_index(mark_line).char_to_grapheme(fnb)
                } else {
                    GraphemeCol(mark_col)
                };
                editor
                    .buffer_mut()
                    .cursor_mut()
                    .set_position(mark_line, col);
                return true;
            }
            Self::GotoLastLine { explicit_count } => {
                let max_line = editor.buffer().line_count().saturating_sub(1);
                let line = if explicit_count {
                    count.saturating_sub(1).min(max_line)
                } else {
                    max_line
                };
                editor.buffer_mut().cursor_mut().set_line(line);
                Motions::first_non_blank(editor.buffer_mut());
                return true;
            }
            Self::GotoFirstLine { explicit_count } => {
                let max_line = editor.buffer().line_count().saturating_sub(1);
                let line = if explicit_count {
                    count.saturating_sub(1).min(max_line)
                } else {
                    0
                };
                editor.buffer_mut().cursor_mut().set_line(line);
                Motions::first_non_blank(editor.buffer_mut());
                return true;
            }
        }
        // These fail (vim beeps) when there is nowhere to go: no word before the
        // first one, no line after the last. `WordEnd` is inclusive and still
        // takes the character under the cursor at EOF (or enters Insert on `ce`
        // at an empty line), so it does not fail in place.
        let fails_in_place = matches!(
            self,
            Self::WordBackward { .. }
                | Self::WordEndBackward { .. }
                | Self::ParagraphBackward
                | Self::SentenceBackward
                | Self::NextLine
                | Self::PreviousLine
        );
        !fails_in_place || editor.cursor_position() != before
    }
}

/// Applies `operator` over the range from the cursor to `motion`'s target. The
/// cursor is left where the operator puts it (the start of the range).
pub(in crate::editor::input) fn apply_motion_operator(
    editor: &mut Editor,
    operator: Operator,
    motion: Motion,
    count: usize,
) -> Result<()> {
    let start = editor.cursor_position();

    // Vim: `dl`/`d$`/`cl`/`c$`/`D`/`C` on a closed fold header cover the whole fold.
    if count == 1
        && matches!(motion, Motion::Right | Motion::LineEnd)
        && matches!(operator, Operator::Delete | Operator::Change)
    {
        if let Some((fold_start, fold_end)) = editor.closed_fold_at_cursor() {
            editor.clear_count();
            apply_lines(editor, operator, fold_start, fold_end, start, start)?;
            let lines = fold_end - fold_start + 1;
            if operator == Operator::Delete {
                editor.set_repeat_action(RepeatAction::DeleteLines { count: lines });
            } else if let Some(pending) = editor.editing.pending_change_repeat.as_mut() {
                pending.delete_action = Some(RepeatAction::DeleteLines { count: lines });
                pending.linewise = true;
            }
            return Ok(());
        }
    }

    let cw_word_end = operator == Operator::Change
        && matches!(motion, Motion::WordForward { .. })
        && !editor.buffer().cursor_on_blank();
    let moved = motion.apply(editor, count, cw_word_end);
    // After the motion: where a `}` ended decides whether it is inclusive.
    let reach = motion.reach(editor, cw_word_end);
    let target = editor.cursor_position();
    editor
        .buffer_mut()
        .cursor_mut()
        .set_position(start.line, start.col);
    editor.clear_count();
    if !moved {
        return Ok(());
    }
    let version = editor.buffer().version();
    apply_between(editor, operator, start, target, reach)?;

    // `.` runs the same operator over the same motion from the new cursor.
    let repeat = RepeatAction::OperatorMotion {
        operator,
        motion,
        count,
    };
    match operator {
        // Becomes `RepeatAction::Change` with the typed text when Insert ends.
        Operator::Change => {
            if let Some(pending) = editor.editing.pending_change_repeat.as_mut() {
                pending.delete_action = Some(repeat);
            }
        }
        Operator::Yank | Operator::Fold => {}
        Operator::Surround => {
            if let crate::editor::InputState::Surround(
                crate::editor::input_state::SurroundState::AddDelim { range, .. },
            ) = editor.input_state().clone()
            {
                editor.set_input_state(crate::editor::InputState::Surround(
                    crate::editor::input_state::SurroundState::AddDelim {
                        range,
                        repeat: crate::editor::input_state::SurroundRepeatOrigin::Motion {
                            motion,
                            count,
                        },
                    },
                ));
            }
        }
        // Case and shift operators always update `.` even when the current text
        // already matches (e.g. `gUw` on uppercase text followed by `w.`).
        Operator::Lowercase
        | Operator::Uppercase
        | Operator::ToggleCase
        | Operator::Indent
        | Operator::Dedent
        | Operator::AutoIndent
        | Operator::Format => editor.set_repeat_action(repeat),
        _ if editor.buffer().version() != version => editor.set_repeat_action(repeat),
        _ => {}
    }
    Ok(())
}

/// `.` after `c{motion}`: change over the motion again and type the same text.
pub(super) fn repeat_change(
    editor: &mut Editor,
    motion: Motion,
    count: usize,
    inserted_text: &str,
) -> Result<()> {
    apply_motion_operator(editor, Operator::Change, motion, count)?;
    if editor.mode() != crate::mode::Mode::Insert {
        return Ok(());
    }
    if !inserted_text.is_empty() {
        let line = editor.buffer().cursor().line();
        let col = editor.buffer().cursor_char_col();
        editor.record_session_edit(|buffer| {
            buffer.insert_text_at_positioning_cursor(line, col, inserted_text)
        });
    }
    crate::editor::input::insert_mode::finish_insert_mode(editor, false);
    Ok(())
}

/// Applies `operator` to the range between two positions in `reach` terms.
pub(in crate::editor::input) fn apply_between(
    editor: &mut Editor,
    operator: Operator,
    start: CursorPos,
    target: CursorPos,
    reach: Reach,
) -> Result<()> {
    if reach == Reach::Linewise {
        let (first, last) = (start.line.min(target.line), start.line.max(target.line));
        let anchor = if (target.line, target.col.0) < (start.line, start.col.0) {
            target
        } else {
            start
        };
        return apply_lines(editor, operator, first, last, start, anchor);
    }

    let ((from_line, from_col), (to_line, mut to_col)) = {
        let a = (start.line, start.col.0);
        let b = (target.line, target.col.0);
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    };
    // `gq` works on whole lines. A motion that stops at the start of a line
    // (`gq}`) leaves that line out and puts the cursor on it.
    if operator == Operator::Format {
        let stops_at_line_start = reach == Reach::Exclusive && to_col == 0 && to_line > from_line;
        if stops_at_line_start {
            super::super::format::reflow_lines_before(editor, from_line, to_line);
        } else {
            super::super::format::reflow_lines(editor, from_line, to_line);
        }
        return Ok(());
    }

    if reach == Reach::Inclusive {
        to_col += 1;
    }

    // Vim's exclusive adjustments (`:help exclusive`) work on character columns.
    let buffer = editor.buffer();
    let char_col = |line: usize, grapheme: usize| {
        buffer
            .line_index(line)
            .grapheme_to_char(GraphemeCol(grapheme))
    };
    let range = MotionRange::from_exclusive(
        buffer,
        (from_line, char_col(from_line, from_col)),
        (to_line, char_col(to_line, to_col)),
    );
    if range.wise == Wise::Linewise
        || (operator == Operator::Delete && delete_takes_whole_lines(buffer, &range))
    {
        return apply_lines(editor, operator, range.start.0, range.end.0, start, start);
    }
    apply_chars(editor, operator, range, start)
}

/// `:help d`: a delete over several lines that starts in the indent of its
/// first line and leaves nothing but blanks on its last takes the lines
/// whole, so no line of blanks stays behind.
fn delete_takes_whole_lines(buffer: &crate::buffer::Buffer, range: &MotionRange) -> bool {
    let ((first, from), (last, to)) = (range.start, range.end);
    if first == last {
        return false;
    }
    let blank = |line: usize, columns: std::ops::Range<usize>| {
        buffer.line_text(line).is_some_and(|text| {
            text.chars()
                .skip(columns.start)
                .take(columns.end.saturating_sub(columns.start))
                .all(|c| c == ' ' || c == '\t')
        })
    };
    blank(first, 0..from.0) && blank(last, to.0..usize::MAX)
}

fn apply_chars(
    editor: &mut Editor,
    operator: Operator,
    range: MotionRange,
    cursor_before: CursorPos,
) -> Result<()> {
    let grapheme_bounds = |editor: &Editor| {
        let buffer = editor.buffer();
        let to_grapheme =
            |(line, col): (usize, CharCol)| (line, buffer.line_index(line).char_to_grapheme(col).0);
        (to_grapheme(range.start), to_grapheme(range.end))
    };
    match operator {
        Operator::Delete | Operator::Change | Operator::Yank => {
            apply_charwise_operator(editor, operator, cursor_before, range);
        }
        Operator::Lowercase | Operator::Uppercase | Operator::ToggleCase => {
            let (from, to) = grapheme_bounds(editor);
            case::change_case_range(editor, case_transform(operator), from, to);
        }
        // Indenting and folding work on the lines the range touches.
        // `apply_between` reflows before a range is made.
        Operator::Format => {}
        Operator::Indent | Operator::Dedent | Operator::AutoIndent | Operator::Fold => {
            let (from, to) = grapheme_bounds(editor);
            let last = if to.1 == 0 && to.0 > from.0 {
                to.0 - 1
            } else {
                to.0
            };
            apply_lines(editor, operator, from.0, last, cursor_before, cursor_before)?;
        }
        Operator::Surround => {
            let (from, to) = grapheme_bounds(editor);
            super::super::surround::begin_char_range_surround(
                editor,
                from,
                to,
                crate::editor::input_state::SurroundRepeatOrigin::None,
            );
        }
    }
    Ok(())
}

/// Applies `operator` to whole lines `first..=last`.
///
/// `cursor_before` is the pre-command cursor recorded for undo; `anchor` is
/// the earlier endpoint (`min(start, target)`) whose column Vim uses for yank
/// and case cursor landing.
pub(super) fn apply_lines(
    editor: &mut Editor,
    operator: Operator,
    first: usize,
    last: usize,
    cursor_before: CursorPos,
    anchor: CursorPos,
) -> Result<()> {
    match operator {
        // As `cj`: one undo step with the text typed after it. `.` repeats
        // only what the caller then names (a motion); search-backed changes
        // leave `delete_action: None`.
        Operator::Change => {
            super::operators::change_lines(editor, first, last + 1, None)?;
            if let Some(pending) = editor.editing.pending_change_repeat.as_mut() {
                pending.linewise = false;
            }
        }
        Operator::Delete | Operator::Yank => {
            apply_linewise_operator(editor, operator, first, last);
            if operator == Operator::Yank {
                // A yank leaves the cursor on the first line of the range.
                let col = anchor.col.0.min(
                    editor
                        .buffer()
                        .line_index(first)
                        .grapheme_count()
                        .saturating_sub(1),
                );
                editor
                    .buffer_mut()
                    .cursor_mut()
                    .set_position(first, GraphemeCol(col));
            }
        }
        Operator::Indent => {
            helpers::indent_lines_with_tracking(editor, first, last + 1, cursor_before)?
        }
        Operator::Dedent => {
            helpers::dedent_lines_with_tracking(editor, first, last + 1, cursor_before)?
        }
        Operator::AutoIndent => {
            let options = editor.indent_options();
            helpers::auto_indent_lines_with_tracking(editor, first, last + 1, options)?;
            // The cursor ends on the first line of the range, like `>`.
            let first_non_blank = editor.buffer().first_non_blank_col(first);
            editor
                .buffer_mut()
                .set_cursor_char_col(first, first_non_blank);
        }
        Operator::Format => super::super::format::reflow_lines(editor, first, last),
        Operator::Fold => {
            editor
                .buffer_mut()
                .fold_manager_mut()
                .create_fold(first, last);
        }
        Operator::Surround => {
            super::super::surround::begin_linewise_surround(
                editor,
                first,
                last,
                crate::editor::input_state::SurroundRepeatOrigin::None,
            );
        }
        Operator::Lowercase | Operator::Uppercase | Operator::ToggleCase => {
            let len =
                |editor: &Editor, line: usize| editor.buffer().line_index(line).grapheme_count();
            let last_len = len(editor, last);
            case::change_case_range(
                editor,
                case_transform(operator),
                (first, 0),
                (last, last_len),
            );
            let col = anchor.col.0.min(len(editor, first).saturating_sub(1));
            editor
                .buffer_mut()
                .cursor_mut()
                .set_position(first, GraphemeCol(col));
        }
    }
    Ok(())
}

fn case_transform(operator: Operator) -> CaseTransform {
    match operator {
        Operator::Lowercase => CaseTransform::Lower,
        Operator::Uppercase => CaseTransform::Upper,
        _ => CaseTransform::Toggle,
    }
}

/// Finishes `d/pat<CR>` and friends: the search has moved the cursor to the
/// match; apply the operator from where the search began.
pub(in crate::editor::input) fn finish_operator_search(
    editor: &mut Editor,
    operator: Operator,
    origin: (usize, usize),
) -> Result<()> {
    let target = editor.cursor_position();
    let start = CursorPos::new(origin.0, GraphemeCol(origin.1));
    editor
        .buffer_mut()
        .cursor_mut()
        .set_position(start.line, start.col);
    apply_between(editor, operator, start, target, Reach::Exclusive)
}
