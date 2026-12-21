//! Pattern commands: `:s[ubstitute]`, `:g[lobal]`, `:v[global]`.
//!
//! Patterns are vim patterns, compiled by [`crate::search_pattern`].

use super::edit::cursor_to_first_non_blank;
use super::marked_lines::MarkedLines;
use super::parse::parse;
use super::replacement::Replacement;
use super::Ex;
use crate::command_result::{err, ok, ok_silent, CommandResult};
use crate::edit::Edit;
use crate::editor::{CursorPos, Editor, LastSubstitute, RegisterType};
use crate::search_pattern::{self, CaseOptions};
use crate::unicode::{CharCol, GraphemeCol};

/// Splits `{delim}pattern{delim}replacement{delim}flags` into its fields.
/// `\{delim}` is a literal delimiter; other escapes are kept for the regex
/// and replacement engines. The replacement and flags may be omitted (vim:
/// `:s/pat` deletes the match). Returns `None` for an invalid delimiter.
fn split_substitute_parts(body: &str) -> Option<(String, String, String)> {
    let mut chars = body.chars();
    let delimiter = chars.next()?;
    if delimiter.is_alphanumeric() || matches!(delimiter, '\\' | '"' | '|' | ' ') {
        return None;
    }

    let mut fields: Vec<String> = vec![String::new()];
    let mut escaped = false;
    for ch in chars {
        let fields_so_far = fields.len();
        let field = fields.last_mut().expect("at least one field");
        if escaped {
            if ch != delimiter {
                field.push('\\');
            }
            field.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == delimiter && fields_so_far < 3 {
            fields.push(String::new());
        } else {
            field.push(ch);
        }
    }
    if escaped {
        fields.last_mut().expect("at least one field").push('\\');
    }
    let mut fields = fields.into_iter();
    let pattern = fields.next().unwrap_or_default();
    let replacement = fields.next().unwrap_or_default();
    let flags = fields.next().unwrap_or_default();
    Some((pattern, replacement, flags))
}

/// A parsed `:s` body ready to run on lines.
struct Substitution {
    regex: regex::Regex,
    replacement: Replacement,
    /// The replacement as typed, for the confirm prompt.
    typed_replacement: String,
    global: bool,
    pattern: String,
}

impl Substitution {
    fn apply<'a>(&self, line: &'a str) -> std::borrow::Cow<'a, str> {
        let expand = |captures: &regex::Captures| self.replacement.expand(captures);
        if self.global {
            self.regex.replace_all(line, expand)
        } else {
            self.regex.replace(line, expand)
        }
    }
}

/// Which pattern a repeated substitution searches for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RepeatPattern {
    /// The pattern of the last `:s` (`:s`, `:&`).
    Substitute,
    /// The last search pattern, which `/` and `*` also set (`:~`, flag `r`).
    Search,
}

/// Whether the body of `:s` repeats the last substitution: it is empty, or
/// has a flag where a new pattern has its delimiter. An ampersand in
/// `:s&old&new&` is a delimiter, unlike the second `&` in `:&&`.
fn repeats_last_substitution(body: &str) -> bool {
    body.chars()
        .next()
        .is_none_or(|first| "cegriIp".contains(first))
}

/// `:s [flags]`, `:& [flags]` and `:~ [flags]`: the last substitution again,
/// with the flags given. `&` in front of them keeps the flags it had.
fn repeat_substitution(
    editor: &mut Editor,
    flags: &str,
    which: RepeatPattern,
) -> Result<(Substitution, String), CommandResult> {
    let Some(last) = editor.last_substitute().cloned() else {
        return Err(err("E33: No previous substitute regular expression"));
    };
    let flags = match flags.strip_prefix('&') {
        Some(more) => format!("{}{more}", last.flags),
        None => flags.to_string(),
    };
    if let Some(rest) = flags.find(|flag| !"cegiInpr".contains(flag)) {
        return Err(err(format!(
            "E488: Trailing characters: {}",
            &flags[rest..]
        )));
    }
    let pattern = if which == RepeatPattern::Search || flags.contains('r') {
        let search = editor.registers().get_last_search().to_string();
        if search.is_empty() {
            return Err(err("E35: No previous regular expression"));
        }
        search
    } else {
        last.pattern
    };
    build_substitution(editor, pattern, last.replacement, flags)
}

fn parse_substitution(
    editor: &mut Editor,
    body: &str,
) -> Result<(Substitution, String), CommandResult> {
    if repeats_last_substitution(body) {
        return repeat_substitution(editor, body, RepeatPattern::Substitute);
    }
    let Some((raw_pattern, raw_replacement, flags)) = split_substitute_parts(body) else {
        return Err(err(
            "E146: Regular expressions can't be delimited by letters",
        ));
    };
    // An empty pattern reuses the last search (`:%s//bar/`).
    let pattern = if raw_pattern.is_empty() {
        let last = editor.registers().get_last_search().to_string();
        if last.is_empty() {
            return Err(err("E35: No previous regular expression"));
        }
        last
    } else {
        raw_pattern
    };
    build_substitution(editor, pattern, raw_replacement, flags)
}

/// Compile the substitution and remember it as the last one.
fn build_substitution(
    editor: &mut Editor,
    pattern: String,
    raw_replacement: String,
    flags: String,
) -> Result<(Substitution, String), CommandResult> {
    // `i` / `I` override 'ignorecase' and 'smartcase' for this command.
    let forced = if flags.contains('I') {
        Some(false)
    } else {
        flags.contains('i').then_some(true)
    };
    let regex = search_pattern::compile(&pattern, CaseOptions::of(&editor.options), forced)
        .map_err(|error| err(search_pattern::error_message(&error, &pattern)))?;
    editor.set_last_search_pattern(&pattern);
    editor.set_last_substitute(LastSubstitute {
        pattern: pattern.clone(),
        replacement: raw_replacement.clone(),
        flags: flags.clone(),
    });
    Ok((
        Substitution {
            regex,
            replacement: Replacement::parse(&raw_replacement),
            typed_replacement: raw_replacement,
            global: flags.contains('g'),
            pattern,
        },
        flags,
    ))
}

/// What [`substitute_lines`] changed.
struct Substituted {
    /// How many lines the substitution changed.
    lines: usize,
}

/// Substitute on 0-based `lines` as one undo step, bottom-up: a replacement
/// containing `\r` splits its line and would shift the lines below it
/// (OV-00244).
fn substitute_lines(
    editor: &mut Editor,
    substitution: &Substitution,
    lines: impl DoubleEndedIterator<Item = usize>,
) -> Substituted {
    let cursor_before = editor.cursor_position();
    let ((last_line, changed), edits) = editor.buffer_mut().record(|buffer| {
        let mut last_changed = None;
        let mut changed = 0;
        for line in lines.rev() {
            let Some(text) = buffer.line_text(line) else {
                continue;
            };
            let replaced = substitution.apply(&text);
            if replaced != text {
                let length = text.chars().count();
                let replaced = replaced.into_owned();
                buffer.delete_range(line, CharCol::ZERO, line, CharCol(length));
                buffer.insert_text_at(line, CharCol::ZERO, &replaced);
                // Lines split by `\r` push the last changed line down.
                let added = replaced.matches('\n').count();
                last_changed = Some(last_changed.map_or(line + added, |last: usize| last + added));
                changed += 1;
            }
        }
        (last_changed, changed)
    });
    if !edits.is_empty() {
        if let Some(line) = last_line {
            cursor_to_first_non_blank(editor, line);
        }
        let cursor_after = editor.cursor_position();
        editor.push_recorded_undo(edits, cursor_before, cursor_after);
    }
    Substituted { lines: changed }
}

/// `:s///n`: report how many matches (one per line without `g`) the
/// substitution would replace, leaving the buffer and cursor alone.
fn count_matches(
    editor: &Editor,
    substitution: &Substitution,
    lines: impl Iterator<Item = usize>,
    quiet: bool,
) -> CommandResult {
    let (mut matches, mut matching_lines) = (0, 0);
    for line in lines {
        let Some(text) = editor.buffer().line_text(line) else {
            continue;
        };
        let found = if substitution.global {
            substitution.regex.find_iter(&text).count()
        } else {
            usize::from(substitution.regex.is_match(&text))
        };
        if found > 0 {
            matches += found;
            matching_lines += 1;
        }
    }
    if matches == 0 {
        return if quiet {
            ok_silent()
        } else {
            err(format!("E486: Pattern not found: {}", substitution.pattern))
        };
    }
    ok(format!(
        "{matches} match{} on {matching_lines} line{}",
        if matches == 1 { "" } else { "es" },
        if matching_lines == 1 { "" } else { "s" }
    ))
}

/// `:[range]s[ubstitute]/{pattern}/{string}/[flags]` with flags `g`, `i`,
/// `I`, `c` (confirm each), `e` (no error when nothing matches) and `n`
/// (only count the matches).
pub(super) fn substitute(editor: &mut Editor, ex: &Ex) -> CommandResult {
    let (start, end) = ex.range.expect("line-range command").indexes();
    let end = end.min(editor.buffer().line_count().saturating_sub(1));
    run_substitution(editor, ex.command.names[0], ex.args, start..=end, false)
}

/// A plain range and the matching lines of `:global` share the same
/// substitution semantics, including count-only and interactive confirmation.
fn run_substitution(
    editor: &mut Editor,
    command: &str,
    args: &str,
    lines: impl DoubleEndedIterator<Item = usize>,
    in_global: bool,
) -> CommandResult {
    let parsed = match command {
        "&" => repeat_substitution(editor, args, RepeatPattern::Substitute),
        "~" => repeat_substitution(editor, args, RepeatPattern::Search),
        _ => parse_substitution(editor, args),
    };
    let (substitution, flags) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return error,
    };
    // Counting changes nothing, so it also works in a read-only buffer.
    if flags.contains('n') {
        return count_matches(editor, &substitution, lines, flags.contains('e'));
    }
    if !editor.buffer().is_modifiable() {
        return super::edit::unmodifiable();
    }
    if flags.contains('c') {
        let mut matches = Vec::new();
        for line in lines {
            let Some(text) = editor.buffer().line_text(line) else {
                continue;
            };
            // Advance through the line once, even when many matches follow
            // a long Unicode prefix.
            let (mut byte, mut column) = (0, 0);
            for captures in substitution.regex.captures_iter(&text) {
                let whole = captures.get(0).expect("group 0 is the whole match");
                let replacement = substitution.replacement.expand(&captures);
                let start = column + text[byte..whole.start()].chars().count();
                column = start + whole.as_str().chars().count();
                byte = whole.end();
                matches.push((line, start, column, replacement));
                if !substitution.global {
                    break;
                }
            }
        }
        if matches.is_empty() {
            return err(format!("E486: Pattern not found: {}", substitution.pattern));
        }
        // The typed replacement keeps the prompt on one line (`\r`).
        let message = format!(
            "replace with {} ({} matches) (y/n/a/q/l)",
            substitution.typed_replacement,
            matches.len()
        );
        editor.start_substitute_confirm(matches, substitution.regex);
        return ok(message);
    }

    let changed = substitute_lines(editor, &substitution, lines).lines;
    if in_global {
        return ok(format!("Substituted on {changed} line(s)"));
    }
    if changed == 0 && !flags.contains('e') {
        // `:cdo` / `:cfdo` rely on this error to stop at a failing entry.
        return err(format!("E486: Pattern not found: {}", substitution.pattern));
    }
    ok_silent()
}

/// Read the `/pattern/` of `:g` and the command after it.
fn split_global(args: &str) -> Option<(String, &str)> {
    let delimiter = args.chars().next()?;
    if delimiter.is_alphanumeric() || matches!(delimiter, '\\' | '"' | '|' | ' ') {
        return None;
    }
    let body = &args[delimiter.len_utf8()..];
    let mut pattern = String::new();
    let mut escaped = false;
    for (index, c) in body.char_indices() {
        if escaped {
            if c != delimiter {
                pattern.push('\\');
            }
            pattern.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == delimiter {
            return Some((pattern, body[index + c.len_utf8()..].trim()));
        } else {
            pattern.push(c);
        }
    }
    Some((pattern, ""))
}

/// `:[range]g[lobal][!]/{pattern}/[cmd]` and `:[range]v[global]/{pattern}/[cmd]`
/// (default range: the whole buffer, default command: `:p`). `:d`, `:y`, `:s`
/// and `:p` run on all the lines at once; anything else, and any of those
/// followed by `|`, runs line by line with the cursor on each line, as one
/// undo step. The marked lines move with their text: see [`MarkedLines`].
pub(super) fn global(editor: &mut Editor, ex: &Ex) -> CommandResult {
    let invert = ex.bang || ex.command.names[0].starts_with('v');
    let Some((pattern, command)) = split_global(ex.args) else {
        return err("E476: Invalid command");
    };
    let pattern = if pattern.is_empty() {
        let last = editor.registers().get_last_search().to_string();
        if last.is_empty() {
            return err("E35: No previous regular expression");
        }
        last
    } else {
        pattern
    };
    let regex = match search_pattern::compile(&pattern, CaseOptions::of(&editor.options), None) {
        Ok(regex) => regex,
        Err(error) => return err(search_pattern::error_message(&error, &pattern)),
    };
    editor.set_last_search_pattern(&pattern);
    let range = ex.range.expect("line-range command");
    let (start, end) = range.indexes();
    let end = end.min(editor.buffer().line_count().saturating_sub(1));
    let lines: Vec<usize> = (start..=end)
        .filter(|&line| {
            editor
                .buffer()
                .line_text(line)
                .is_some_and(|text| regex.is_match(&text) != invert)
        })
        .collect();
    if lines.is_empty() {
        return ok(if invert {
            format!("Pattern found in every line: {pattern}")
        } else {
            format!("Pattern not found: {pattern}")
        });
    }
    let command = if command.is_empty() { "p" } else { command };
    let sub = match parse(command) {
        Ok(sub) => sub,
        Err(error) => return err(error.message(command)),
    };
    if matches!(sub.command.names[0], "g[lobal]" | "v[global]") {
        return err("E147: Cannot do :global recursive");
    }
    // Commands that go on after a `|` need a run per line.
    let whole = sub.range.is_none() && sub.next.is_none();
    match sub.command.names[0] {
        "d[elete]" if whole => global_delete(editor, &lines),
        "y[ank]" if whole => {
            let text = lines
                .iter()
                .filter_map(|&line| editor.buffer().line_text(line))
                .map(|text| format!("{text}\n"))
                .collect();
            editor.yank_to_register_with_type(text, RegisterType::Line);
            ok(format!("Yanked {} line(s)", lines.len()))
        }
        "p[rint]" if whole => {
            let mut output: Vec<String> = lines
                .iter()
                .take(10)
                .filter_map(|&line| {
                    editor
                        .buffer()
                        .line_text(line)
                        .map(|text| format!("{}: {text}", line + 1))
                })
                .collect();
            if lines.len() > 10 {
                output.push(format!("... and {} more lines", lines.len() - 10));
            }
            cursor_to_first_non_blank(editor, *lines.last().expect("non-empty"));
            ok(output.join("\n"))
        }
        command @ ("s[ubstitute]" | "&" | "~") if whole => {
            run_substitution(editor, command, sub.args, lines.into_iter(), true)
        }
        _ => super::edit::one_undo_step(editor, |editor| global_each_line(editor, &lines, command)),
    }
}

fn global_delete(editor: &mut Editor, lines: &[usize]) -> CommandResult {
    if !editor.buffer().is_modifiable() {
        return super::edit::unmodifiable();
    }
    let cursor_before = editor.cursor_position();
    let (mut deleted, edits) = editor.buffer_mut().record(|buffer| {
        let mut deleted = Vec::new();
        // One edit per contiguous run keeps undo and cache invalidation
        // proportional to the number of gaps, even when every line matches.
        for run in lines.chunk_by(|a, b| *a + 1 == *b).rev() {
            let end = run[run.len() - 1] + 1;
            let text = buffer.delete_range(run[0], CharCol::ZERO, end, CharCol::ZERO);
            if !text.is_empty() {
                deleted.push(text);
            }
        }
        deleted
    });
    deleted.reverse();
    editor.delete_to_register_with_type(deleted.concat(), RegisterType::Line);
    // vim: the cursor ends where the last deleted line was.
    let last = lines[lines.len() - 1] + 1 - lines.len();
    cursor_to_first_non_blank(editor, last);
    if !edits.is_empty() {
        let cursor_after = CursorPos::new(
            editor.buffer().cursor().line(),
            editor.buffer().cursor().col(),
        );
        editor.push_recorded_undo(edits, cursor_before, cursor_after);
    }
    ok(format!("Deleted {} line(s)", lines.len()))
}

/// How many chars `edits` added to the text.
fn net_change(edits: &[&Edit]) -> isize {
    edits
        .iter()
        .map(|edit| match edit {
            Edit::Insert { text, .. } => text.chars().count() as isize,
            Edit::Delete { text, .. } => -(text.chars().count() as isize),
        })
        .sum()
}

/// Run `command` with the cursor on each of the 0-based `lines`, top-down.
/// Vim marks the lines and visits them wherever the commands before moved
/// them, skipping the ones they deleted or joined away. An error stops the
/// rest, as in vim.
fn global_each_line(editor: &mut Editor, lines: &[usize], command: &str) -> CommandResult {
    let buffer = editor.buffer().id();
    let mut marked = MarkedLines::new(editor.buffer().rope(), lines);
    let mut result = ok_silent();
    while let Some(line) = marked.next(editor.buffer().rope()) {
        editor
            .buffer_mut()
            .cursor_mut()
            .set_position(line, GraphemeCol::ZERO);
        let version = editor.buffer().version();
        let chars_before = editor.buffer().rope().len_chars();
        let outcome = super::run_line(editor, command);
        if let CommandResult::Error(_) = outcome {
            return outcome;
        }
        if editor.buffer().id() != buffer {
            break;
        }
        let chars_after = editor.buffer().rope().len_chars();
        match editor.buffer().edit_log().edits_since(version as u64) {
            Some(edits) if net_change(&edits) == chars_after as isize - chars_before as isize => {
                marked.follow(&edits)
            }
            // The log lost some of the edits (it keeps a limited number, and
            // is cleared by bulk changes): assume they all came before the
            // lines still to visit.
            _ => marked.follow_unknown(chars_after as isize - chars_before as isize),
        }
        if let CommandResult::Success(success) = &outcome {
            if success.message.is_some() {
                result = outcome;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitute_parser_takes_any_delimiter_and_optional_fields() {
        assert_eq!(
            split_substitute_parts(r"/a\/b/c\/d/g"),
            Some(("a/b".to_owned(), "c/d".to_owned(), "g".to_owned()))
        );
        assert_eq!(
            split_substitute_parts("#a#b#"),
            Some(("a".to_owned(), "b".to_owned(), String::new()))
        );
        assert_eq!(
            split_substitute_parts("/pattern"),
            Some(("pattern".to_owned(), String::new(), String::new()))
        );
        assert_eq!(split_substitute_parts("abc"), None);
    }
}
