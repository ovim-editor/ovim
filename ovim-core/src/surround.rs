//! Built-in vim-surround style delimiter operations (`ds`, `cs`, `ys`, `yss`, Visual `S`).
//!
//! Operates directly on rope character offsets so multi-line delimiters,
//! multi-byte UTF-8 / emoji, and nested pairs are handled safely. All edits
//! apply the closing delimiter before the opening delimiter so the opening
//! offset never shifts.

use crate::buffer::Buffer;
use crate::unicode::{grapheme_to_char_col, CharCol, GraphemeCol};

/// A replacement pair inserted around text (e.g. `("(", ")")` or `("<div>", "</div>")`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurroundReplacement {
    pub open: String,
    pub close: String,
}

/// Result of parsing a replacement delimiter keypress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplacementKey {
    /// Delimiter is complete and ready to apply.
    Ready(SurroundReplacement),
    /// `<` or `t`: prompt the user for an HTML/XML tag name (terminated by `>` or `<CR>`).
    TagPrompt,
    /// Unrecognized key — cancel the surround operation.
    Cancel,
}

impl SurroundReplacement {
    /// Parses a single replacement delimiter character according to `vim-surround` conventions.
    ///
    /// - Opening brackets `(`, `[`, `{` pad the inner text with one space (`( text )`).
    /// - Closing brackets `)`, `]`, `}`, `>` and aliases `b`, `r`, `B`, `a` wrap tightly (`(text)`).
    /// - `<` and `t` initiate an interactive tag prompt.
    /// - Quotes (`'`, `"`, `` ` ``), space, and other non-alphanumeric punctuation wrap symmetrically.
    pub fn from_char(ch: char) -> ReplacementKey {
        match ch {
            '(' => ReplacementKey::Ready(Self::new("( ", " )")),
            ')' | 'b' => ReplacementKey::Ready(Self::new("(", ")")),
            '[' => ReplacementKey::Ready(Self::new("[ ", " ]")),
            ']' | 'r' => ReplacementKey::Ready(Self::new("[", "]")),
            '{' => ReplacementKey::Ready(Self::new("{ ", " }")),
            '}' | 'B' => ReplacementKey::Ready(Self::new("{", "}")),
            '>' | 'a' => ReplacementKey::Ready(Self::new("<", ">")),
            '<' | 't' => ReplacementKey::TagPrompt,
            c if !c.is_alphanumeric() && !c.is_control() => {
                let s = c.to_string();
                ReplacementKey::Ready(Self::new(s.clone(), s))
            }
            _ => ReplacementKey::Cancel,
        }
    }

    /// Parses raw tag prompt input (e.g. `div class="card"` or `<em>`) into open/close tags.
    pub fn from_tag_input(raw: &str) -> Option<Self> {
        let trimmed = raw
            .trim()
            .strip_prefix('<')
            .unwrap_or(raw.trim())
            .strip_suffix('>')
            .unwrap_or_else(|| raw.trim().strip_prefix('<').unwrap_or(raw.trim()))
            .trim();
        if trimmed.is_empty() {
            return None;
        }
        let tag_name = trimmed.split_whitespace().next()?;
        if tag_name.is_empty()
            || !tag_name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        {
            return None;
        }
        Some(Self {
            open: format!("<{trimmed}>"),
            close: format!("</{tag_name}>"),
        })
    }

    pub fn new(open: impl Into<String>, close: impl Into<String>) -> Self {
        Self {
            open: open.into(),
            close: close.into(),
        }
    }
}

/// Which existing surrounding delimiter to locate for `ds` / `cs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurroundTarget {
    /// Paired delimiters (`()`, `[]`, `{}`, `<>`).
    /// When `trim_inner_space` is true (user typed the opening bracket `(`, `[`, `{`, `<`),
    /// a single adjacent horizontal space inside each delimiter is included in the replaced span.
    Pair {
        open: char,
        close: char,
        trim_inner_space: bool,
    },
    /// Symmetric single-character delimiter (`'`, `"`, `` ` ``, `*`, `_`, etc.).
    Symmetric(char),
    /// HTML/XML tag pair (`t`).
    Tag,
}

impl SurroundTarget {
    /// Parses a target delimiter key for `ds<target>` or `cs<old><new>`.
    pub fn from_char(ch: char) -> Option<Self> {
        match ch {
            '(' => Some(Self::Pair {
                open: '(',
                close: ')',
                trim_inner_space: true,
            }),
            ')' | 'b' => Some(Self::Pair {
                open: '(',
                close: ')',
                trim_inner_space: false,
            }),
            '[' => Some(Self::Pair {
                open: '[',
                close: ']',
                trim_inner_space: true,
            }),
            ']' | 'r' => Some(Self::Pair {
                open: '[',
                close: ']',
                trim_inner_space: false,
            }),
            '{' => Some(Self::Pair {
                open: '{',
                close: '}',
                trim_inner_space: true,
            }),
            '}' | 'B' => Some(Self::Pair {
                open: '{',
                close: '}',
                trim_inner_space: false,
            }),
            '<' => Some(Self::Pair {
                open: '<',
                close: '>',
                trim_inner_space: true,
            }),
            '>' | 'a' => Some(Self::Pair {
                open: '<',
                close: '>',
                trim_inner_space: false,
            }),
            't' => Some(Self::Tag),
            c if !c.is_alphanumeric() && !c.is_control() && !c.is_whitespace() => {
                Some(Self::Symmetric(c))
            }
            _ => None,
        }
    }
}

/// Half-open rope character-offset spans of an existing surrounding delimiter pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurroundSpans {
    pub open_start: usize,
    pub open_end: usize,
    pub close_start: usize,
    pub close_end: usize,
}

/// Finds the surrounding delimiter pair matching `target` at or ahead of the cursor.
pub fn find_surround(buffer: &Buffer, target: SurroundTarget) -> Option<SurroundSpans> {
    match target {
        SurroundTarget::Symmetric(ch) => find_symmetric(buffer, ch),
        SurroundTarget::Pair {
            open,
            close,
            trim_inner_space,
        } => find_pair(buffer, open, close, trim_inner_space),
        SurroundTarget::Tag => find_tag(buffer),
    }
}

/// Locates a symmetric delimiter pair on the cursor's line (respecting `\` escapes).
/// Matches the pair containing the cursor, or looks ahead on the same line if none contains it.
fn find_symmetric(buffer: &Buffer, delim: char) -> Option<SurroundSpans> {
    let line_idx = buffer.cursor().line();
    if line_idx >= buffer.line_count() {
        return None;
    }
    let line_text = crate::display::line_content(buffer.rope(), line_idx);
    let chars: Vec<char> = line_text.chars().collect();
    if chars.is_empty() {
        return None;
    }

    let is_escaped = |pos: usize| -> bool {
        let mut backslashes = 0;
        let mut p = pos;
        while p > 0 && chars[p - 1] == '\\' {
            backslashes += 1;
            p -= 1;
        }
        backslashes % 2 == 1
    };

    let positions: Vec<usize> = chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| c == delim && !is_escaped(i))
        .map(|(i, _)| i)
        .collect();

    if positions.len() < 2 {
        return None;
    }

    let col = buffer.cursor_char_col().0.min(chars.len() - 1);
    let line_start = buffer.rope().line_to_char(line_idx);

    for &[open_col, close_col] in positions.as_chunks::<2>().0 {
        if col <= close_col {
            return Some(SurroundSpans {
                open_start: line_start + open_col,
                open_end: line_start + open_col + 1,
                close_start: line_start + close_col,
                close_end: line_start + close_col + 1,
            });
        }
    }

    None
}

/// Locates a matched paired delimiter across the buffer (tracking nesting depth).
/// Looks enclosing around the cursor first; if none encloses it, looks ahead on the cursor line.
fn find_pair(
    buffer: &Buffer,
    open_char: char,
    close_char: char,
    trim_inner_space: bool,
) -> Option<SurroundSpans> {
    let cursor_line = buffer.cursor().line();
    if cursor_line >= buffer.line_count() {
        return None;
    }
    let rope = buffer.rope();
    let len = rope.len_chars();
    if len == 0 {
        return None;
    }
    let line_start = rope.line_to_char(cursor_line);
    let line_len = buffer.line_len(cursor_line);
    let cursor_col = buffer.cursor_char_col().0;
    let cursor_offset = (line_start + cursor_col).min(len - 1);

    let find_matching_close = |open_pos: usize| -> Option<usize> {
        let mut depth: i32 = 0;
        for i in (open_pos + 1)..len {
            let ch = rope.char(i);
            if ch == open_char {
                depth += 1;
            } else if ch == close_char {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
        }
        None
    };

    let find_matching_open = |close_pos: usize| -> Option<usize> {
        let mut depth: i32 = 0;
        for i in (0..close_pos).rev() {
            let ch = rope.char(i);
            if ch == close_char {
                depth += 1;
            } else if ch == open_char {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
        }
        None
    };

    let (open_pos, close_pos) = if rope.char(cursor_offset) == open_char {
        let close = find_matching_close(cursor_offset)?;
        (cursor_offset, close)
    } else if rope.char(cursor_offset) == close_char {
        let open = find_matching_open(cursor_offset)?;
        (open, cursor_offset)
    } else if let Some(open) = find_matching_open(cursor_offset) {
        let close = find_matching_close(open)?;
        if close >= cursor_offset {
            (open, close)
        } else {
            return None;
        }
    } else {
        // Look ahead on the cursor's line for an opening delimiter.
        let line_end = line_start + line_len;
        let mut found = None;
        for i in (cursor_offset + 1)..line_end {
            if rope.char(i) == open_char {
                if let Some(close) = find_matching_close(i) {
                    found = Some((i, close));
                }
                break;
            }
        }
        found?
    };

    let mut open_end = open_pos + 1;
    let mut close_start = close_pos;

    if trim_inner_space {
        if open_end < close_start && rope.char(open_end) == ' ' {
            open_end += 1;
        }
        if close_start > open_end && rope.char(close_start - 1) == ' ' {
            close_start -= 1;
        }
    }

    Some(SurroundSpans {
        open_start: open_pos,
        open_end,
        close_start,
        close_end: close_pos + 1,
    })
}

/// Locates the innermost HTML/XML tag pair enclosing the cursor (or starting ahead on its line).
fn find_tag(buffer: &Buffer) -> Option<SurroundSpans> {
    let cursor_line = buffer.cursor().line();
    if cursor_line >= buffer.line_count() {
        return None;
    }
    let rope = buffer.rope();
    let line_start = rope.line_to_char(cursor_line);
    let line_end = line_start + buffer.line_len(cursor_line);
    let cursor_offset = line_start + buffer.cursor_char_col().0;

    let text = rope.to_string();
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }

    let pairs = collect_tag_pairs(&chars);

    // Prefer the innermost enclosing pair (smallest total span containing cursor_offset).
    let enclosing = pairs
        .iter()
        .copied()
        .filter(|span| span.open_start <= cursor_offset && cursor_offset < span.close_end)
        .min_by_key(|span| span.close_end - span.open_start);

    if enclosing.is_some() {
        return enclosing;
    }

    // Otherwise look ahead on the cursor's line for the first opening tag.
    pairs
        .into_iter()
        .filter(|span| span.open_start > cursor_offset && span.open_start < line_end)
        .min_by_key(|span| span.open_start)
}

/// Scans `chars` and returns all matched `<tag ...>...</tag>` pairs.
fn collect_tag_pairs(chars: &[char]) -> Vec<SurroundSpans> {
    let mut stack: Vec<(String, usize, usize)> = Vec::new();
    let mut pairs: Vec<SurroundSpans> = Vec::new();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        if chars[i] != '<' {
            i += 1;
            continue;
        }

        // Skip comments `<!-- ... -->` and declarations `<! ... >` / `<? ... ?>`.
        if i + 1 < len && matches!(chars[i + 1], '!' | '?') {
            if i + 3 < len && chars[i + 1] == '!' && chars[i + 2] == '-' && chars[i + 3] == '-' {
                i += 4;
                while i + 2 < len
                    && !(chars[i] == '-' && chars[i + 1] == '-' && chars[i + 2] == '>')
                {
                    i += 1;
                }
                i = (i + 3).min(len);
            } else {
                while i < len && chars[i] != '>' {
                    i += 1;
                }
                i = (i + 1).min(len);
            }
            continue;
        }

        let is_closing = i + 1 < len && chars[i + 1] == '/';
        let name_start = if is_closing { i + 2 } else { i + 1 };
        let mut name_end = name_start;
        while name_end < len
            && (chars[name_end].is_alphanumeric()
                || matches!(chars[name_end], '-' | '_' | ':' | '.'))
        {
            name_end += 1;
        }

        if name_end == name_start
            || name_end >= len
            || (!chars[name_end].is_whitespace() && !matches!(chars[name_end], '>' | '/'))
        {
            i += 1;
            continue;
        }

        let name: String = chars[name_start..name_end].iter().collect();

        // Find the matching `>`, ignoring `>` inside quoted attribute values.
        let mut j = name_end;
        let mut quote: Option<char> = None;
        while j < len {
            let ch = chars[j];
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
            } else if ch == '"' || ch == '\'' {
                quote = Some(ch);
            } else if ch == '>' {
                break;
            }
            j += 1;
        }
        if j >= len {
            break;
        }

        let tag_end = j + 1;
        if is_closing {
            if let Some(pos) = stack
                .iter()
                .rposition(|(open_name, _, _)| open_name == &name)
            {
                let (_, open_start, open_end) = stack.remove(pos);
                // Discard any unclosed inner tags opened inside this closed parent.
                stack.truncate(pos);
                pairs.push(SurroundSpans {
                    open_start,
                    open_end,
                    close_start: i,
                    close_end: tag_end,
                });
            }
        } else {
            let self_closing = j > name_start && chars[j - 1] == '/';
            if !self_closing {
                stack.push((name, i, tag_end));
            }
        }

        i = tag_end;
    }

    pairs
}

/// Converts a rope char offset into `(line, CharCol)`.
fn char_offset_to_line_col(buffer: &Buffer, offset: usize) -> (usize, CharCol) {
    let rope = buffer.rope();
    let clamped = offset.min(rope.len_chars());
    let line = rope.char_to_line(clamped);
    let col = clamped - rope.line_to_char(line);
    (line, CharCol(col))
}

/// Replaces `spans` in `buffer` with `open_text` and `close_text`, positioning the cursor
/// at the start of the opening span.
///
/// Must be called inside `buffer.record(...)` for single-step undo.
pub fn replace_spans_in_buffer(
    buffer: &mut Buffer,
    spans: SurroundSpans,
    open_text: &str,
    close_text: &str,
) {
    // Edit closing span first so opening offsets remain valid.
    let (cl_start_line, cl_start_col) = char_offset_to_line_col(buffer, spans.close_start);
    let (cl_end_line, cl_end_col) = char_offset_to_line_col(buffer, spans.close_end);
    if spans.close_start < spans.close_end {
        buffer.delete_range(cl_start_line, cl_start_col, cl_end_line, cl_end_col);
    }
    if !close_text.is_empty() {
        buffer.insert_text_at(cl_start_line, cl_start_col, close_text);
    }

    // Edit opening span second.
    let (op_start_line, op_start_col) = char_offset_to_line_col(buffer, spans.open_start);
    let (op_end_line, op_end_col) = char_offset_to_line_col(buffer, spans.open_end);
    if spans.open_start < spans.open_end {
        buffer.delete_range(op_start_line, op_start_col, op_end_line, op_end_col);
    }
    if !open_text.is_empty() {
        buffer.insert_text_at(op_start_line, op_start_col, open_text);
    }

    buffer.set_cursor_char_col(op_start_line, op_start_col);
}

/// Wraps a char-column half-open range `[start, end)` in `buffer` with `replacement`.
///
/// Must be called inside `buffer.record(...)`.
pub fn wrap_char_range_in_buffer(
    buffer: &mut Buffer,
    start_line: usize,
    start_col: CharCol,
    end_line: usize,
    end_col: CharCol,
    replacement: &SurroundReplacement,
) {
    let rope = buffer.rope();
    if start_line >= buffer.line_count() || end_line >= buffer.line_count() {
        return;
    }
    let start_clamped = start_col.0.min(buffer.line_len(start_line));
    let end_clamped = end_col.0.min(buffer.line_len(end_line));
    let start_offset = rope.line_to_char(start_line) + start_clamped;
    let end_offset = rope.line_to_char(end_line) + end_clamped;
    let (open_off, close_off) = if start_offset <= end_offset {
        (start_offset, end_offset)
    } else {
        (end_offset, start_offset)
    };
    let spans = SurroundSpans {
        open_start: open_off,
        open_end: open_off,
        close_start: close_off,
        close_end: close_off,
    };
    replace_spans_in_buffer(buffer, spans, &replacement.open, &replacement.close);
}

/// Wraps lines `first_line..=last_line` linewise: inserts `{indent}{open}` on a new line
/// above `first_line` and `{indent}{close}` on a new line below `last_line`.
///
/// Must be called inside `buffer.record(...)`.
pub fn wrap_lines_block_in_buffer(
    buffer: &mut Buffer,
    first_line: usize,
    last_line: usize,
    replacement: &SurroundReplacement,
) {
    let line_count = buffer.line_count();
    if line_count == 0 || first_line >= line_count {
        return;
    }
    let last_line = last_line.min(line_count - 1);

    // Match the indentation of the first non-blank line in the range (or `first_line`).
    let indent: String = (first_line..=last_line)
        .filter_map(|line| buffer.line_text(line).map(|t| t.to_string()))
        .find(|text| !text.trim().is_empty())
        .or_else(|| buffer.line_text(first_line).map(|t| t.to_string()))
        .map(|text| {
            text.chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect()
        })
        .unwrap_or_default();

    let open_line = format!("{indent}{}\n", replacement.open.trim_end());
    let close_line = format!("\n{indent}{}", replacement.close.trim_start());

    // Insert closing line after `last_line` first so `first_line` index stays unchanged.
    let last_len = CharCol(buffer.line_len(last_line));
    buffer.insert_text_at(last_line, last_len, &close_line);

    // Insert opening line before `first_line`.
    buffer.insert_text_at(first_line, CharCol(0), &open_line);

    let first_non_blank = buffer.first_non_blank_col(first_line);
    buffer.set_cursor_char_col(first_line, first_non_blank);
}

/// Wraps a visual-block column range `[start_col, end_col_inclusive]` (grapheme columns)
/// on each line in `start_line..=end_line`.
///
/// Must be called inside `buffer.record(...)`.
pub fn wrap_visual_block_in_buffer(
    buffer: &mut Buffer,
    start_line: usize,
    end_line: usize,
    start_col: GraphemeCol,
    end_col_inclusive: GraphemeCol,
    extend_to_eol: bool,
    replacement: &SurroundReplacement,
) {
    let line_count = buffer.line_count();
    if line_count == 0 || start_line >= line_count {
        return;
    }
    let end_line = end_line.min(line_count - 1);

    for line in (start_line..=end_line).rev() {
        let Some(text) = buffer.line_text(line).map(|t| t.to_string()) else {
            continue;
        };
        let gcount = crate::unicode::grapheme_count(&text);
        if start_col.0 >= gcount && gcount > 0 {
            continue;
        }
        if gcount == 0 {
            continue;
        }
        let end_g = if extend_to_eol {
            gcount
        } else {
            (end_col_inclusive.0 + 1).min(gcount)
        };
        let start_c = grapheme_to_char_col(&text, start_col);
        let end_c = grapheme_to_char_col(&text, GraphemeCol(end_g));
        if !replacement.close.is_empty() {
            buffer.insert_text_at(line, end_c, &replacement.close);
        }
        if !replacement.open.is_empty() {
            buffer.insert_text_at(line, start_c, &replacement.open);
        }
    }

    buffer.cursor_mut().set_position(start_line, start_col);
}

/// Computes the trimmed inline content span of `start_line..=end_line` for `yss`.
/// Leading horizontal whitespace on `start_line` and trailing horizontal whitespace on
/// `end_line` are excluded, matching `vim-surround`'s `yss`.
pub fn trimmed_lines_range(
    buffer: &Buffer,
    start_line: usize,
    count: usize,
) -> Option<(usize, CharCol, usize, CharCol)> {
    let line_count = buffer.line_count();
    if line_count == 0 || start_line >= line_count {
        return None;
    }
    let end_line = (start_line + count.saturating_sub(1)).min(line_count - 1);
    let first_text = buffer.line_text(start_line)?;
    let start_col = first_text
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .count();
    let last_text = buffer.line_text(end_line)?;
    let last_chars: Vec<char> = last_text.chars().collect();
    let mut end_col = last_chars.len();
    while end_col > 0 && matches!(last_chars[end_col - 1], ' ' | '\t') {
        end_col -= 1;
    }
    if start_line == end_line && end_col < start_col {
        // Whitespace-only line: wrap empty span at end of indent.
        return Some((start_line, CharCol(start_col), end_line, CharCol(start_col)));
    }
    Some((start_line, CharCol(start_col), end_line, CharCol(end_col)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unicode::GraphemeCol;

    fn buf_at(text: &str, line: usize, col: usize) -> Buffer {
        let mut buf = Buffer::new_from_str(text);
        buf.cursor_mut().set_position(line, GraphemeCol(col));
        buf
    }

    #[test]
    fn find_symmetric_handles_inside_lookahead_escaped_and_empty() {
        let b = buf_at("let s = \"he\\\"llo\";", 0, 10);
        let spans = find_surround(&b, SurroundTarget::Symmetric('"')).unwrap();
        assert_eq!((spans.open_start, spans.close_start), (8, 16));

        // Lookahead before quotes
        let b2 = buf_at("let s = 'abc';", 0, 0);
        let spans2 = find_surround(&b2, SurroundTarget::Symmetric('\'')).unwrap();
        assert_eq!((spans2.open_start, spans2.close_start), (8, 12));

        // Empty quotes
        let b3 = buf_at("''", 0, 0);
        let spans3 = find_surround(&b3, SurroundTarget::Symmetric('\'')).unwrap();
        assert_eq!((spans3.open_start, spans3.close_start), (0, 1));
    }

    #[test]
    fn find_pair_respects_nesting_multiline_and_inner_space_trim() {
        let b = buf_at("( foo(bar) )", 0, 3);
        let tight = find_surround(&b, SurroundTarget::from_char(')').unwrap()).unwrap();
        assert_eq!(
            (
                tight.open_start,
                tight.open_end,
                tight.close_start,
                tight.close_end
            ),
            (0, 1, 11, 12)
        );
        let trimmed = find_surround(&b, SurroundTarget::from_char('(').unwrap()).unwrap();
        assert_eq!(
            (
                trimmed.open_start,
                trimmed.open_end,
                trimmed.close_start,
                trimmed.close_end
            ),
            (0, 2, 10, 12)
        );
    }

    #[test]
    fn find_tag_skips_closed_siblings_and_self_closing_tags() {
        let b = buf_at("<div class=\"a\"><br/><span>x</span> hello</div>", 0, 37);
        let spans = find_surround(&b, SurroundTarget::Tag).unwrap();
        let text = b.rope().to_string();
        assert_eq!(&text[spans.open_start..spans.open_end], "<div class=\"a\">");
        assert_eq!(&text[spans.close_start..spans.close_end], "</div>");
    }

    #[test]
    fn parse_tag_input_with_attributes() {
        let rep = SurroundReplacement::from_tag_input("div class=\"hero\"").unwrap();
        assert_eq!(rep.open, "<div class=\"hero\">");
        assert_eq!(rep.close, "</div>");
        assert!(SurroundReplacement::from_tag_input("   ").is_none());
    }
}
