//! Text reflow for `gq`: the lines of each paragraph are joined and broken
//! again so that none is wider than the wrap width.
//!
//! A paragraph ends at a blank line, where the comment marker changes, and
//! before a list item. What starts its lines is kept:
//!
//! ```text
//! // a comment keeps its marker        - a list item is indented
//! // on every line                       under its text
//! ```

use crate::buffer::Buffer;
use crate::display::{display_width, grapheme_display_width};
use crate::unicode::CharCol;
use unicode_segmentation::UnicodeSegmentation;

/// What the lines of a buffer can start with, besides their indent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Leaders {
    /// Markers of a comment that runs to the end of the line (`//`, `#`).
    pub line_comments: &'static [&'static str],
    /// Whether `*` continues a `/* ... */` comment. Otherwise it is a list item.
    pub star_continues_comment: bool,
    /// Whether the buffer is code. Only its comments are reflowed then.
    pub code: bool,
}

/// A line split into what it starts with and its text.
#[derive(Debug, Clone, Copy)]
struct Line<'a> {
    /// The comment marker, which every line of a paragraph repeats.
    marker: Option<&'a str>,
    /// Indent, comment marker and the blanks after it.
    prefix: &'a str,
    /// A bullet or a number and the blanks after it, when the line starts a
    /// list item.
    item: &'a str,
    text: &'a str,
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn ends_word(rest: &str) -> bool {
    rest.chars().next().is_none_or(is_blank)
}

/// The comment marker that `body`, a line without its indent, starts with.
/// `///`, `//!` and `##` are markers too.
fn comment_marker(body: &str, leaders: Leaders) -> Option<&str> {
    let line_comment = leaders
        .line_comments
        .iter()
        .filter(|marker| body.starts_with(**marker))
        .max_by_key(|marker| marker.len())
        .map(|marker| {
            let repeated = marker.chars().next_back().unwrap_or('/');
            let more = body[marker.len()..]
                .chars()
                .take_while(|c| *c == repeated || *c == '!')
                .count();
            marker.len() + more
        });
    let star = (leaders.star_continues_comment && body.starts_with('*')).then_some(1);
    let len = line_comment.or(star)?;
    ends_word(&body[len..]).then_some(&body[..len])
}

/// The length of the bullet (`-`, `*`, `+`) or number (`1.`, `2)`) that
/// `text` starts with, or 0.
fn list_marker_len(text: &str) -> usize {
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let len = match text[digits..].chars().next() {
        Some('.' | ')') if (1..=3).contains(&digits) => digits + 1,
        Some('-' | '*' | '+') if digits == 0 => 1,
        _ => return 0,
    };
    if text[len..].starts_with(is_blank) {
        len
    } else {
        0
    }
}

fn split_line<'a>(line: &'a str, leaders: Leaders) -> Line<'a> {
    let body = line.trim_start_matches(is_blank);
    let marker = comment_marker(body, leaders);
    let after_marker = body[marker.map_or(0, str::len)..].trim_start_matches(is_blank);
    let item_len = list_marker_len(after_marker);
    let text = after_marker[item_len..].trim_start_matches(is_blank);
    Line {
        marker,
        prefix: &line[..line.len() - after_marker.len()],
        item: &after_marker[..after_marker.len() - text.len()],
        text,
    }
}

#[derive(Clone, Copy)]
struct Fence<'a> {
    marker: Option<&'a str>,
    delimiter: u8,
    length: usize,
}

fn fence_run(text: &str) -> Option<(u8, usize, &str)> {
    let delimiter = *text.as_bytes().first()?;
    if !matches!(delimiter, b'`' | b'~') {
        return None;
    }
    let length = text.bytes().take_while(|&byte| byte == delimiter).count();
    (length >= 3).then_some((delimiter, length, &text[length..]))
}

fn opens_fence(line: Line<'_>) -> Option<Fence<'_>> {
    let (delimiter, length, rest) = fence_run(line.text)?;
    (delimiter != b'`' || !rest.contains('`')).then_some(Fence {
        marker: line.marker,
        delimiter,
        length,
    })
}

fn closes_fence(line: Line<'_>, fence: Fence<'_>) -> bool {
    line.marker == fence.marker
        && line.item.is_empty()
        && fence_run(line.text).is_some_and(|(delimiter, length, rest)| {
            delimiter == fence.delimiter && length >= fence.length && rest.trim().is_empty()
        })
}

fn markdown_boundary(text: &str) -> bool {
    let heading = text.trim_start_matches('#');
    let is_heading = (1..=6).contains(&(text.len() - heading.len())) && ends_word(heading);
    let trimmed = text.trim_end_matches(is_blank);
    let separator = trimmed
        .chars()
        .next()
        .filter(|c| matches!(c, '=' | '-' | '*' | '_'))
        .is_some_and(|marker| {
            let mut count = 0;
            for c in trimmed.chars().filter(|&c| !is_blank(c)) {
                if c != marker {
                    return false;
                }
                count += 1;
            }
            count >= if matches!(marker, '=' | '-') { 1 } else { 3 }
        });
    trimmed.is_empty()
        || is_heading
        || trimmed.starts_with('|')
        || separator
        || ["-", "+", "*"].contains(&trimmed)
        || text.ends_with("  ")
        || trimmed.ends_with('\\')
}

/// A paragraph being collected: what its lines start with and its joined text.
struct Paragraph {
    start_of_first: String,
    start_of_rest: String,
    text: String,
}

impl Paragraph {
    fn new(line: Line, tab_width: usize) -> Self {
        let start_of_first = format!("{}{}", line.prefix, line.item);
        // The lines under a list item line up with its text.
        let hanging = display_width(&start_of_first, tab_width)
            .saturating_sub(display_width(line.prefix, tab_width));
        Self {
            start_of_rest: format!("{}{}", line.prefix, " ".repeat(hanging)),
            start_of_first,
            text: line.text.trim_end_matches(is_blank).to_string(),
        }
    }

    /// Add the text of the next line as `J` would: one space at the seam,
    /// none after white space or before `)`.
    fn join(&mut self, text: &str) {
        let text = text.trim_end_matches(is_blank);
        if !self.text.ends_with(is_blank) && !text.starts_with(')') {
            self.text.push(' ');
        }
        self.text.push_str(text);
    }

    fn wrap_into(self, lines: &mut Vec<String>, width: usize, tab_width: usize) {
        let mut start = self.start_of_first.as_str();
        let mut rest = self.text.as_str();
        loop {
            let column = display_width(start, tab_width);
            let Some((end, next)) = line_break(rest, column, width, tab_width) else {
                lines.push(format!("{start}{rest}"));
                return;
            };
            lines.push(format!("{start}{}", &rest[..end]));
            rest = &rest[next..];
            start = &self.start_of_rest;
        }
    }
}

/// Where to break `text` so that the first part fits within `width` columns
/// wide: the byte range of the blanks to replace with the line break. A word
/// wider than `room` stays whole. `None` when `text` fits or has no blank to
/// break at.
fn line_break(
    text: &str,
    mut column: usize,
    width: usize,
    tab_width: usize,
) -> Option<(usize, usize)> {
    let mut chosen = None;
    let mut blanks_start = None;
    for (index, grapheme) in text.grapheme_indices(true) {
        if matches!(grapheme, " " | "\t") {
            blanks_start.get_or_insert(index);
            column += if grapheme == "\t" {
                tab_width - column % tab_width
            } else {
                1
            };
            continue;
        }
        if let Some(start) = blanks_start.take() {
            if column > width {
                return Some((start, index));
            }
            chosen = Some((start, index));
        }
        column += grapheme_display_width(grapheme);
        if column > width
            && let Some(break_at) = chosen
        {
            return Some(break_at);
        }
    }
    None
}

/// Reflow `lines` to `width` columns. Lines that are not text to reflow are
/// kept as they are and separate the paragraphs: empty lines, comment lines
/// with nothing after the marker, code beside the comments, Markdown
/// headings, table rows and fenced code.
pub fn reflow(lines: &[&str], width: usize, tab_width: usize, leaders: Leaders) -> Vec<String> {
    reflow_classified(lines, width, tab_width, leaders, &[], None)
}

fn reflow_classified<'a>(
    lines: &[&'a str],
    width: usize,
    tab_width: usize,
    leaders: Leaders,
    comments: &[bool],
    mut fence: Option<Fence<'a>>,
) -> Vec<String> {
    let tab_width = tab_width.max(1);
    let mut reflowed = Vec::new();
    let mut open: Option<(Option<&str>, Paragraph)> = None;
    for (index, &line) in lines.iter().enumerate() {
        let split = split_line(line, leaders);
        let code = leaders.code
            && (split.marker.is_none() || !comments.get(index).copied().unwrap_or(true));
        let fenced = match fence {
            Some(active) if split.marker == active.marker && !code => {
                if closes_fence(split, active) {
                    fence = None;
                }
                true
            }
            _ => {
                fence = (!code).then(|| opens_fence(split)).flatten();
                fence.is_some()
            }
        };
        let body = &line[split.prefix.len()..];
        let block_boundary =
            split.marker == Some("*") && (split.text.contains("*/") || split.text.contains("/*"));
        let kept = code || fenced || block_boundary || markdown_boundary(body);
        let continues = !kept
            && split.item.is_empty()
            && matches!(&open, Some((marker, _)) if *marker == split.marker);
        if let (true, Some((_, paragraph))) = (continues, &mut open) {
            paragraph.join(split.text);
            continue;
        }
        if let Some((_, paragraph)) = open.take() {
            paragraph.wrap_into(&mut reflowed, width, tab_width);
        }
        if kept {
            reflowed.push(line.to_string());
        } else {
            open = Some((split.marker, Paragraph::new(split, tab_width)));
        }
    }
    if let Some((_, paragraph)) = open {
        paragraph.wrap_into(&mut reflowed, width, tab_width);
    }
    reflowed
}

/// A range in Markdown may start after the opening delimiter. Scan preceding
/// lines without retaining their text, apart from the active delimiter line.
fn preceding_markdown_fence(buffer: &Buffer, first: usize, leaders: Leaders) -> Option<String> {
    let mut opening: Option<String> = None;
    for index in 0..first {
        let line = buffer.line_text(index)?;
        let split = split_line(&line, leaders);
        let active = opening
            .as_deref()
            .and_then(|line| opens_fence(split_line(line, leaders)));
        match active {
            Some(fence) if split.marker == fence.marker => {
                if closes_fence(split, fence) {
                    opening = None;
                }
            }
            _ => {
                opening = opens_fence(split).is_some().then(|| line.into_owned());
            }
        }
    }
    opening
}

/// Reflow the lines `first..=last` of `buffer`. The cursor ends on the first
/// non-blank of the last reflowed line, as after vim's `gq`.
pub fn reflow_lines(
    buffer: &mut Buffer,
    first: usize,
    last: usize,
    width: usize,
    tab_width: usize,
) {
    let last = last.min(buffer.line_count().saturating_sub(1));
    if first > last {
        return;
    }
    let lines: Vec<String> = (first..=last)
        .map(|line| buffer.line_text(line).unwrap_or_default().into_owned())
        .collect();
    let borrowed: Vec<&str> = lines.iter().map(String::as_str).collect();
    let leaders = crate::auto_indent::comment_leaders(buffer);
    let comments = if leaders.code {
        crate::auto_indent::reflowable_comments(buffer, first, last)
    } else {
        Vec::new()
    };
    let opening = if leaders.line_comments == [">"] {
        preceding_markdown_fence(buffer, first, leaders)
    } else {
        None
    };
    let fence = opening
        .as_deref()
        .and_then(|line| opens_fence(split_line(line, leaders)));
    let reflowed = reflow_classified(&borrowed, width, tab_width, leaders, &comments, fence);
    if reflowed != lines {
        let end = CharCol(buffer.line_len(last));
        buffer.delete_range(first, CharCol::ZERO, last, end);
        buffer.insert_text_at(first, CharCol::ZERO, &reflowed.join("\n"));
    }
    let cursor_line = first + reflowed.len().saturating_sub(1);
    buffer.set_cursor_char_col(cursor_line, buffer.first_non_blank_col(cursor_line));
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: Leaders = Leaders {
        line_comments: &[],
        star_continues_comment: false,
        code: false,
    };
    const CODE: Leaders = Leaders {
        line_comments: &["//"],
        star_continues_comment: true,
        code: true,
    };

    fn reflowed(text: &str, width: usize, leaders: Leaders) -> String {
        let lines: Vec<&str> = text.lines().collect();
        reflow(&lines, width, 4, leaders).join("\n")
    }

    // The expected texts of the three tests below are what `nvim --clean`
    // gives for `:set tw=30` and `gqG` on the same lines in a `.txt` file.
    #[test]
    fn a_paragraph_is_joined_and_broken_at_the_width() {
        assert_eq!(
            reflowed(
                "The quick brown fox jumps over the lazy dog and keeps running far.\nSecond line here.",
                30,
                TEXT
            ),
            "The quick brown fox jumps over\nthe lazy dog and keeps running\nfar. Second line here."
        );
    }

    #[test]
    fn the_indent_of_the_first_line_is_kept_and_blank_lines_separate() {
        assert_eq!(
            reflowed(
                "one\ntwo\n\n    indented paragraph that is quite long and must wrap somewhere\n    more of it",
                30,
                TEXT
            ),
            "one two\n\n    indented paragraph that is\n    quite long and must wrap\n    somewhere more of it"
        );
    }

    #[test]
    fn a_list_item_gets_a_hanging_indent_and_starts_a_paragraph() {
        assert_eq!(
            reflowed(
                "- list item that is long enough to wrap around here ok\n- second item",
                30,
                TEXT
            ),
            "- list item that is long\n  enough to wrap around here\n  ok\n- second item"
        );
    }

    #[test]
    fn a_comment_keeps_its_marker_on_every_line() {
        assert_eq!(
            reflowed(
                "    // a comment line that is quite long and needs to wrap\n    // second comment line\n    let x = 1;",
                30,
                CODE
            ),
            "    // a comment line that is\n    // quite long and needs to\n    // wrap second comment\n    // line\n    let x = 1;"
        );
    }

    #[test]
    fn doc_comments_and_block_comment_lines_are_their_own_paragraphs() {
        assert_eq!(
            reflowed(
                "/// doc one\n/// doc two\n// plain\n * star one\n * star two",
                40,
                CODE
            ),
            "/// doc one doc two\n// plain\n * star one star two"
        );
    }

    #[test]
    fn a_bare_comment_marker_separates_paragraphs() {
        assert_eq!(
            reflowed("// one\n// two\n//\n// three\n// four", 40, CODE),
            "// one two\n//\n// three four"
        );
    }

    #[test]
    fn code_beside_a_comment_is_kept() {
        let text = "fn main() {\n    let x = 1;\n    // one\n    // two\n    let y = 2;\n}";
        assert_eq!(
            reflowed(text, 40, CODE),
            "fn main() {\n    let x = 1;\n    // one two\n    let y = 2;\n}"
        );
    }

    #[test]
    fn a_list_item_in_a_comment_starts_a_paragraph() {
        assert_eq!(
            reflowed(
                "/// Intro text\n/// here.\n/// - first item that is long\n///   and continues\n/// 2. numbered",
                30,
                CODE
            ),
            "/// Intro text here.\n/// - first item that is long\n///   and continues\n/// 2. numbered"
        );
    }

    #[test]
    fn headings_table_rows_and_fenced_code_are_kept() {
        let text = "# Title\ntext one\ntext two\n| a | b |\n| 1 | 2 |\n```\nlet a = 1;\nlet b = 2;\n```\nafter one\nafter two";
        assert_eq!(
            reflowed(text, 40, TEXT),
            "# Title\ntext one text two\n| a | b |\n| 1 | 2 |\n```\nlet a = 1;\nlet b = 2;\n```\nafter one after two"
        );
    }

    #[test]
    fn a_quote_keeps_its_marker() {
        let markdown = Leaders {
            line_comments: &[">"],
            ..TEXT
        };
        assert_eq!(
            reflowed("> quoted one\n> quoted two\nplain", 40, markdown),
            "> quoted one quoted two\nplain"
        );
    }

    #[test]
    fn a_word_wider_than_the_width_stays_whole() {
        assert_eq!(
            reflowed("a https://example.com/a/very/long/link b c", 10, TEXT),
            "a\nhttps://example.com/a/very/long/link\nb c"
        );
    }

    #[test]
    fn fences_ignore_shorter_runs_and_other_delimiters() {
        let text = "comment one\ncomment two\n````rust\n```\n~~~\nlet a = 1;\nlet b = 2;\n````\nafter one\nafter two";
        assert_eq!(
            reflowed(text, 40, TEXT),
            "comment one comment two\n````rust\n```\n~~~\nlet a = 1;\nlet b = 2;\n````\nafter one after two"
        );
    }

    #[test]
    fn markdown_underlines_and_hard_breaks_keep_their_lines() {
        let text = "Title\n=====\nfirst break  \nsecond break\\\nlast line";
        assert_eq!(reflowed(text, 40, TEXT), text);
    }

    #[test]
    fn a_star_line_containing_a_block_comment_boundary_is_kept() {
        let text = " * prose\n * end */ run_code();\n * more prose";
        assert_eq!(reflowed(text, 20, CODE), text);
    }

    #[test]
    fn a_markdown_range_can_start_inside_a_fence() {
        let mut buffer = Buffer::new_from_str("````\nfirst code line\nsecond code line\n````");
        buffer.set_file_path("notes.md".to_string());

        reflow_lines(&mut buffer, 1, 2, 8, 4);

        assert_eq!(buffer.line_text(1).as_deref(), Some("first code line"));
        assert_eq!(buffer.line_text(2).as_deref(), Some("second code line"));
    }

    #[test]
    fn tabs_use_the_absolute_column_and_emoji_stay_whole() {
        assert_eq!(reflowed("  a\tb c", 5, TEXT), "  a\tb\n  c");
        assert_eq!(reflowed("👩‍💻 👩‍💻 👩‍💻", 5, TEXT), "👩‍💻 👩‍💻\n👩‍💻");
    }

    #[test]
    fn lines_that_fit_are_left_alone() {
        let text = "short line\n\nanother";
        assert_eq!(reflowed(text, 80, TEXT), text);
    }
}
