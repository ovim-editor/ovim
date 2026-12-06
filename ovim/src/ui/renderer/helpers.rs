use crate::display::control_char_caret;
use crate::editor::Editor;
use ovim_core::unicode::GraphemeCol;

/// Result of expanding tabs and control characters for rendering.
/// Carries the expanded text alongside the byte mapping needed to remap
/// byte offsets from the original source text into the expanded coordinate space.
pub struct ExpandedLine {
    /// Expanded text (tabs → spaces, control chars → caret notation).
    pub text: String,
    /// Byte mapping: `byte_mapping[i] = (original_byte, expanded_byte)`.
    pub byte_mapping: Vec<(usize, usize)>,
}

/// Expands tabs and control characters for rendering.
pub fn expand_tabs_with_mapping(text: &str, tab_width: usize) -> ExpandedLine {
    let mut result = String::with_capacity(text.len() * 2);
    let mut display_col = 0;
    let mut byte_mapping = Vec::new(); // original_byte_idx -> expanded_byte_idx

    let mut expanded_byte_pos = 0;

    // Walk graphemes so tab stops after multi-scalar emoji (VS16/ZWJ
    // sequences) use the rendered width, not the sum of scalar widths.
    use unicode_segmentation::UnicodeSegmentation;
    for (grapheme_start, grapheme) in text.grapheme_indices(true) {
        let mut grapheme_chars = grapheme.chars();
        let first_char = grapheme_chars.next().unwrap_or(' ');
        let is_single_char = grapheme_chars.next().is_none();

        if is_single_char && first_char == '\t' {
            byte_mapping.push((grapheme_start, expanded_byte_pos));
            // Calculate spaces needed to reach next tab stop
            let spaces_to_add = tab_width - (display_col % tab_width);
            result.push_str(&" ".repeat(spaces_to_add));
            expanded_byte_pos += spaces_to_add;
            display_col += spaces_to_add;
        } else if is_single_char && control_char_caret(first_char).is_some() {
            let caret = control_char_caret(first_char).unwrap();
            byte_mapping.push((grapheme_start, expanded_byte_pos));
            result.push(caret[0]); // '^'
            result.push(caret[1]); // notation char
            expanded_byte_pos += 2;
            display_col += 2;
        } else {
            for (offset, ch) in grapheme.char_indices() {
                byte_mapping.push((grapheme_start + offset, expanded_byte_pos));
                result.push(ch);
                expanded_byte_pos += ch.len_utf8();
            }
            // Rendered width of the whole grapheme (emoji sequences = 2)
            display_col += crate::display::grapheme_display_width(grapheme);
        }
    }

    // Add final mapping for end position
    byte_mapping.push((text.len(), expanded_byte_pos));

    ExpandedLine {
        text: result,
        byte_mapping,
    }
}

/// Expands tabs and control characters (simple version without mapping)
pub fn expand_tabs(text: &str, tab_width: usize) -> String {
    expand_tabs_with_mapping(text, tab_width).text
}

/// Converts a grapheme column (cursor.col()) to a display column.
///
/// Iterates graphemes directly and sums their display widths, handling tabs.
/// This is correct for multi-codepoint graphemes (ZWJ emoji, combining marks)
/// where `char_col_to_display_col` would over-count by summing per-char widths.
#[cfg(test)]
pub fn grapheme_col_to_display_col(text: &str, grapheme_col: usize, tab_width: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;

    let mut display_col = 0;
    for (i, grapheme) in text.graphemes(true).enumerate() {
        if i >= grapheme_col {
            break;
        }
        if grapheme == "\t" {
            let spaces = tab_width - (display_col % tab_width);
            display_col += spaces;
        } else {
            display_col += crate::display::grapheme_display_width(grapheme);
        }
    }
    display_col
}

/// Returns a cursor-like source position in screen-relative text coordinates.
///
/// The normal wrapped path resolves the cursor through the current
/// [`IndexedLineLayout`](ovim_core::line_layout::IndexedLineLayout), using the
/// buffer's `LineIndex` to translate its grapheme column. This keeps cursor,
/// hover, and completion placement proportional to the indexed lookup rather
/// than materializing and scanning a long source line on every render.
///
/// A map made by a legacy constructor can lack a line layout. Only then do we
/// retain the older text-based calculation as a compatibility fallback.
pub fn cursor_screen_position(
    editor: &Editor,
    line: usize,
    grapheme_col: GraphemeCol,
    viewport_start: usize,
    text_width: usize,
) -> (usize, usize) {
    let buffer = editor.buffer();
    let line_index = buffer.line_index(line);
    let raw_char_col = line_index.grapheme_to_char(grapheme_col).0;

    if editor.options.wrap && text_width > 0 {
        if let Some(map) = editor.wrap_map() {
            if let Some(layout) = map.line_layout(line) {
                // Layouts for concealed Markdown lines use view character
                // coordinates. Cursor lines are deliberately raw, while hover
                // can target a concealed line, so map raw char -> raw byte ->
                // concealed view char before querying the cached layout.
                let layout_char_col = map
                    .line_transform(line)
                    .and_then(|transform| {
                        transform
                            .src_to_view
                            .get(line_index.char_to_byte(raw_char_col))
                            .copied()
                    })
                    .unwrap_or(raw_char_col);
                let position = layout.position_for_char(layout_char_col);
                let absolute_row = map.logical_to_visual(line) + position.row;
                let viewport_row =
                    map.viewport_top_visual_row(viewport_start, editor.scroll_subrow());
                return (absolute_row.saturating_sub(viewport_row), position.column);
            }
        }

        return legacy_wrapped_cursor_screen_position(
            editor,
            line,
            grapheme_col,
            viewport_start,
            text_width,
        );
    }

    let tab_width = editor.indent_options().tab_width;
    let display_col = line_index.char_to_display(raw_char_col, tab_width)
        + editor
            .projected_decorations()
            .inline_width_before(line, raw_char_col, buffer.rope());
    // Lines hidden by closed folds take no screen rows.
    let folds = buffer.fold_manager();
    let screen_line = folds
        .visible_index(line)
        .saturating_sub(folds.visible_index(viewport_start));
    (
        screen_line,
        display_col.saturating_sub(editor.horizontal_offset()),
    )
}

fn legacy_wrapped_cursor_screen_position(
    editor: &Editor,
    line: usize,
    grapheme_col: GraphemeCol,
    viewport_start: usize,
    text_width: usize,
) -> (usize, usize) {
    let buffer = editor.buffer();
    let rope = buffer.rope();
    let line_text = ovim_core::display::line_content(rope, line);
    let char_col = ovim_core::unicode::grapheme_to_char_col(&line_text, grapheme_col).0;
    let projected = editor.projected_decorations();
    let display_col = ovim_core::display::char_col_to_display_col(
        &line_text,
        char_col,
        editor.indent_options().tab_width,
    ) + projected.inline_width_before(line, char_col, rope);
    let inline_widths = projected.inline_decorations_for_line(line, rope);

    if let Some(map) = editor.wrap_map() {
        let (absolute_row, visual_col) =
            map.cursor_to_visual_with_decorations(line, display_col, &line_text, &inline_widths);
        let viewport_row = map.viewport_top_visual_row(viewport_start, editor.scroll_subrow());
        (absolute_row.saturating_sub(viewport_row), visual_col)
    } else {
        (
            line.saturating_sub(viewport_start) + display_col / text_width,
            display_col % text_width,
        )
    }
}

/// Truncates text to fit within a display width, accounting for wide characters
pub fn truncate_to_width(text: &str, max_width: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    let mut result = String::new();
    let mut display_width = 0;

    for grapheme in text.graphemes(true) {
        let g_width = crate::display::grapheme_display_width(grapheme);
        if display_width + g_width > max_width {
            break;
        }
        result.push_str(grapheme);
        display_width += g_width;
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_cursor_position_handles_a_far_long_line() {
        let mut editor = Editor::with_content(&"x".repeat(1_000_000));
        editor.options.wrap = true;
        editor.ensure_wrap_map(80);

        assert_eq!(
            cursor_screen_position(&editor, 0, GraphemeCol(1_000_000), 0, 80),
            (12_500, 0)
        );
    }

    #[test]
    fn indexed_cursor_position_maps_hover_through_markdown_concealment() {
        let mut editor =
            Editor::with_content("editing\nprefix [label](https://example.test) suffix\n");
        editor.set_file_path("/tmp/position.md".to_string());
        editor.options.wrap = true;
        editor.ensure_wrap_map(12);

        let raw_index = editor.buffer().line_index(1);
        let raw_col = raw_index.grapheme_count();
        // Concealed text is "prefix label suffix" (19 cells), following
        // the one-row "editing" line: its end is absolute row 2, column 7.
        assert_eq!(
            cursor_screen_position(&editor, 1, GraphemeCol(raw_col), 0, 12),
            (2, 7)
        );
    }

    #[test]
    fn test_expand_tabs_basic() {
        let ExpandedLine { text, .. } = expand_tabs_with_mapping("\thello", 4);
        assert_eq!(text, "    hello");
    }

    #[test]
    fn test_expand_control_chars() {
        // ESC (0x1B) → ^[
        assert_eq!(expand_tabs("\x1b[31m", 4), "^[[31m");
        assert_eq!(expand_tabs("a\x00b", 4), "a^@b");
        assert_eq!(expand_tabs("x\x7fy", 4), "x^?y");
        assert_eq!(expand_tabs("\x1b[31mred\x1b[0m", 4), "^[[31mred^[[0m");
        assert_eq!(expand_tabs("hello world", 4), "hello world");
    }

    #[test]
    fn test_byte_mapping_with_control_chars() {
        // "a\x01b" → "a^Ab"
        let ExpandedLine {
            text,
            byte_mapping: mapping,
        } = expand_tabs_with_mapping("a\x01b", 4);
        assert_eq!(text, "a^Ab");
        // mapping: orig 0 → exp 0 ('a'), orig 1 → exp 1 ('\x01' → ^A), orig 2 → exp 3 ('b'), end
        assert_eq!(mapping[0], (0, 0));
        assert_eq!(mapping[1], (1, 1));
        assert_eq!(mapping[2], (2, 3));
        assert_eq!(mapping[3], (3, 4)); // end sentinel
    }

    // ================================================================
    // grapheme_col_to_display_col tests
    // ================================================================

    #[test]
    fn test_grapheme_display_col_ascii() {
        // ASCII: grapheme index == char index == display col
        assert_eq!(grapheme_col_to_display_col("hello", 0, 4), 0);
        assert_eq!(grapheme_col_to_display_col("hello", 3, 4), 3);
        assert_eq!(grapheme_col_to_display_col("hello", 5, 4), 5);
    }

    #[test]
    fn test_grapheme_display_col_zwj_emoji() {
        // "a👨‍👩‍👧‍👦b" — 3 graphemes, 8 chars (a=1, ZWJ emoji=6 chars, b=1)
        // Grapheme 0 ('a') → char 0 → display 0
        // Grapheme 1 (emoji) → char 1 → display 1 (emoji is width 2)
        // Grapheme 2 ('b') → char 7 → display 3 (after emoji width 2)
        let text = "a👨\u{200D}👩\u{200D}👧\u{200D}👦b";
        assert_eq!(grapheme_col_to_display_col(text, 0, 4), 0);
        assert_eq!(grapheme_col_to_display_col(text, 1, 4), 1);
        assert_eq!(grapheme_col_to_display_col(text, 2, 4), 3);
    }

    #[test]
    fn test_grapheme_display_col_combining_mark() {
        // "e\u{0301}x" = 'é' + 'x' — 2 graphemes, 3 chars
        // Grapheme 0 (é) → char 0 → display 0
        // Grapheme 1 (x) → char 2 → display 1 (combining mark is zero-width)
        let text = "e\u{0301}x";
        assert_eq!(grapheme_col_to_display_col(text, 0, 4), 0);
        assert_eq!(grapheme_col_to_display_col(text, 1, 4), 1);
    }

    #[test]
    fn test_grapheme_display_col_flag_emoji() {
        // "a🇺🇸b" — 3 graphemes, 4 chars (regional indicators are 2 chars)
        // Grapheme 0 ('a') → char 0 → display 0
        // Grapheme 1 (flag) → char 1 → display 1
        // Grapheme 2 ('b') → char 3 → display 3 (flag is width 2)
        let text = "a🇺🇸b";
        assert_eq!(grapheme_col_to_display_col(text, 0, 4), 0);
        assert_eq!(grapheme_col_to_display_col(text, 1, 4), 1);
        assert_eq!(grapheme_col_to_display_col(text, 2, 4), 3);
    }

    #[test]
    fn test_grapheme_display_col_with_tab() {
        // "👨‍👩‍👧‍👦\tx" — 3 graphemes (emoji, tab, x)
        // Emoji is width 2, tab at col 2 expands by 2 to reach col 4
        let text = "👨\u{200D}👩\u{200D}👧\u{200D}👦\tx";
        assert_eq!(grapheme_col_to_display_col(text, 0, 4), 0); // emoji at display 0
        assert_eq!(grapheme_col_to_display_col(text, 1, 4), 2); // tab starts at display 2
        assert_eq!(grapheme_col_to_display_col(text, 2, 4), 4); // x after tab expands to col 4
    }

    #[test]
    fn test_grapheme_display_col_cjk() {
        // "你好x" — 3 graphemes, 3 chars, but CJK chars are width 2
        assert_eq!(grapheme_col_to_display_col("你好x", 0, 4), 0);
        assert_eq!(grapheme_col_to_display_col("你好x", 1, 4), 2);
        assert_eq!(grapheme_col_to_display_col("你好x", 2, 4), 4);
    }
}
