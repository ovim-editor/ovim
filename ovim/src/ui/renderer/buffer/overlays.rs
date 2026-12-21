//! Matching-bracket search behind the bracket highlight overlay.

use crate::buffer::{Buffer, Cursor};

/// Bound the work per frame even on a single minified line. This limit only
/// applies to highlighting, not to explicit bracket motions.
const SEARCH_LIMIT: usize = 100_000;

/// Use the window's cursor, which can differ from the buffer's in a split.
pub(super) fn matching_bracket_pair(
    buffer: &Buffer,
    cursor: &Cursor,
) -> Option<((usize, usize), (usize, usize))> {
    let rope = buffer.rope();
    let line_idx = cursor.line();
    let line = rope.get_line(line_idx)?;
    let col = buffer.line_index(line_idx).grapheme_to_char(cursor.col()).0;
    let current_char = line.get_char(col)?;

    let (matching_char, search_forward) = match current_char {
        '(' => (')', true),
        ')' => ('(', false),
        '[' => (']', true),
        ']' => ('[', false),
        '{' => ('}', true),
        '}' => ('{', false),
        '<' => ('>', true),
        '>' => ('<', false),
        _ => return None,
    };

    let cursor_pos = rope.line_to_char(line_idx) + col;
    let mut depth = 1usize;
    let closes_pair = |c: char| {
        if c == current_char {
            depth += 1;
        } else if c == matching_char {
            depth -= 1;
        }
        depth == 0
    };
    let pos = if search_forward {
        let offset = rope
            .chars_at(cursor_pos + 1)
            .take(SEARCH_LIMIT)
            .position(closes_pair)?;
        cursor_pos + 1 + offset
    } else {
        let offset = rope
            .chars_at(cursor_pos)
            .reversed()
            .take(SEARCH_LIMIT)
            .position(closes_pair)?;
        cursor_pos - 1 - offset
    };

    let match_line = rope.char_to_line(pos);
    let match_col = pos - rope.line_to_char(match_line);
    Some(((line_idx, col), (match_line, match_col)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ovim_core::unicode::GraphemeCol;

    fn matching(text: &str, line: usize, col: usize) -> Option<(usize, usize)> {
        let buffer = Buffer::new_from_str(text);
        let cursor = Cursor::new(line, GraphemeCol(col));
        matching_bracket_pair(&buffer, &cursor).map(|(_, other)| other)
    }

    #[test]
    fn split_cursor_uses_graphemes_and_returns_character_columns() {
        let buffer = Buffer::new_from_str("[] e\u{301}(中)");
        let cursor = Cursor::new(0, GraphemeCol(4));
        assert_eq!(
            matching_bracket_pair(&buffer, &cursor),
            Some(((0, 5), (0, 7)))
        );
    }

    #[test]
    fn the_closing_bracket_is_found_past_nested_pairs_and_lines() {
        assert_eq!(matching("f(a, (b), c)\n", 0, 1), Some((0, 11)));
        assert_eq!(matching("fn f() {\n    g({});\n}\n", 0, 7), Some((2, 0)));
    }

    #[test]
    fn the_opening_bracket_is_found_backward() {
        assert_eq!(matching("f(a, (b), c)\n", 0, 11), Some((0, 1)));
        assert_eq!(matching("fn f() {\n    g({});\n}\n", 2, 0), Some((0, 7)));
        assert_eq!(matching("[x]", 0, 2), Some((0, 0)));
    }

    #[test]
    fn a_bracket_without_a_partner_has_no_match() {
        assert_eq!(matching("a -> b\n", 0, 3), None);
        assert_eq!(matching("if a < b {\n", 0, 5), None);
        assert_eq!(matching(")", 0, 0), None);
        assert_eq!(matching("word", 0, 1), None);
    }

    #[test]
    fn the_search_stops_at_its_limit() {
        let near = format!("({})", "x".repeat(SEARCH_LIMIT - 1));
        assert_eq!(matching(&near, 0, 0), Some((0, SEARCH_LIMIT)));
        assert_eq!(matching(&near, 0, SEARCH_LIMIT), Some((0, 0)));
        let far = format!("({})", "x".repeat(SEARCH_LIMIT));
        assert_eq!(matching(&far, 0, 0), None);
        assert_eq!(matching(&far, 0, SEARCH_LIMIT + 1), None);
    }
}
