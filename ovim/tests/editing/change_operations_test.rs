#![allow(non_snake_case)]

use crate::helpers;
use helpers::EditorTest;

// ============================================================================
// 'c' command - Change operator (delete and enter insert mode)
// ============================================================================

#[test]
fn test_cw_change_word() {
    let mut test = EditorTest::new("hello world test");

    test.keys("cw") // Change word
        .type_text("goodbye")
        .press_esc();

    assert_eq!(test.buffer_content(), "goodbye world test\n");
    test.assert_cursor(0, 6);
}

#[test]
fn test_cw_multiple_words() {
    let mut test = EditorTest::new("one two three four");

    test.keys("cw")
        .type_text("first")
        .press_esc()
        .keys("w") // Move to next word
        .keys("cw")
        .type_text("second")
        .press_esc();

    assert_eq!(test.buffer_content(), "first second three four\n");
    test.assert_cursor(0, 11);
}

#[test]
fn test_cw_at_end() {
    let mut test = EditorTest::new("hello world");

    test.keys("w") // Move to "world"
        .keys("cw")
        .type_text("universe")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello universe\n");
    test.assert_cursor(0, 13);
}

#[test]
fn test_cw_single_char() {
    let mut test = EditorTest::new("x y z");

    test.keys("cw").type_text("alpha").press_esc();

    assert_eq!(test.buffer_content(), "alpha y z\n");
    test.assert_cursor(0, 4);
}

// ----------------------------------------------------------------------------
// cw/cW blank vs non-blank special case (`:help cw`).
//
// `cw`/`cW` act like `ce`/`cE` ONLY when the cursor is on a non-blank: they
// change up to the word end and leave trailing whitespace. When the cursor is
// on a blank, they act like `dw`/`dW`: change only the whitespace run, leaving
// the following word intact. (Regression: `cw` used to swallow the next word on
// a blank; `cW` used to swallow the trailing whitespace on a non-blank.)
// ----------------------------------------------------------------------------

#[test]
fn test_cw_on_blank_changes_only_whitespace() {
    let mut test = EditorTest::new("hello world");
    test.keys("lllll"); // cursor on the space (col 5)
    test.keys("cw").type_text("X").press_esc();
    // Only the single space is changed; "world" survives.
    assert_eq!(test.buffer_content(), "helloXworld\n");
    test.assert_cursor(0, 5);
}

#[test]
fn test_cw_on_multiple_blanks_changes_only_whitespace() {
    let mut test = EditorTest::new("foo   bar");
    test.keys("lll"); // cursor on first of three spaces (col 3)
    test.keys("cw").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "fooXbar\n");
    test.assert_cursor(0, 3);
}

#[test]
fn test_cw_on_nonblank_leaves_trailing_space() {
    // Regression guard: the non-blank ce-like case must be unchanged.
    let mut test = EditorTest::new("hello world");
    test.keys("cw").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "X world\n");
    // Esc steps the cursor back onto the inserted "X" at col 0.
    test.assert_cursor(0, 0);
}

#[test]
fn test_cW_on_nonblank_leaves_trailing_space() {
    let mut test = EditorTest::new("hello world");
    test.keys("cW").type_text("X").press_esc();
    // cW changes the WORD only, leaving the space (was: "Xworld").
    assert_eq!(test.buffer_content(), "X world\n");
    test.assert_cursor(0, 0);
}

#[test]
fn test_cW_on_nonblank_with_multiple_spaces() {
    let mut test = EditorTest::new("hello   world");
    test.keys("cW").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "X   world\n");
    test.assert_cursor(0, 0);
}

#[test]
fn test_cW_spans_punctuation_in_word() {
    // A big-WORD includes punctuation: cW on "foo.bar" changes all of it.
    let mut test = EditorTest::new("foo.bar baz");
    test.keys("cW").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "X baz\n");
    test.assert_cursor(0, 0);
}

#[test]
fn test_cW_on_blank_changes_only_whitespace() {
    let mut test = EditorTest::new("hello world");
    test.keys("lllll"); // cursor on the space (col 5)
    test.keys("cW").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "helloXworld\n");
    test.assert_cursor(0, 5);
}

#[test]
fn test_cw_on_blank_run_to_eol_appends() {
    // Trailing whitespace that reaches end of line: the insert point must land
    // at EOL (append), not be clamped back one char. (Was: "worXd".)
    let mut test = EditorTest::new("word   ");
    test.keys("llll"); // cursor on the first trailing space (col 4)
    test.keys("cw").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "wordX\n");
}

#[test]
fn test_cW_on_blank_run_to_eol_appends() {
    let mut test = EditorTest::new("word   ");
    test.keys("llll");
    test.keys("cW").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "wordX\n");
}

// ----------------------------------------------------------------------------
// ce/cE/c% at end of line: the insert point must land at the append position
// (col == line_len), not be clamped back one char. Same root cause as the cw
// EOL fix — change operators reuse delete methods that clamp for normal mode.
// ----------------------------------------------------------------------------

#[test]
fn test_ce_at_eol_appends() {
    let mut test = EditorTest::new("ab cd");
    test.keys("lll"); // cursor on 'c' (col 3), last word
    test.keys("ce").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "ab X\n"); // was "abX "
    test.assert_cursor(0, 3);
}

#[test]
fn test_cE_at_eol_appends() {
    let mut test = EditorTest::new("ab cd");
    test.keys("lll");
    test.keys("cE").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "ab X\n");
    test.assert_cursor(0, 3);
}

#[test]
fn test_ce_not_at_eol_unchanged() {
    // Guard: ce on a non-final word still leaves the trailing space.
    let mut test = EditorTest::new("ab cd ef");
    test.keys("ce").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "X cd ef\n");
    test.assert_cursor(0, 0);
}

#[test]
fn test_c_percent_at_eol_appends() {
    // Bracket pair that ends at end of line.
    let mut test = EditorTest::new("x=(foo)");
    test.keys("ll"); // cursor on '(' (col 2)
    test.keys("c%").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "x=X\n"); // was "xX=" — clamp pulled the insert point back to col 1
    test.assert_cursor(0, 2);
}

#[test]
fn test_ce_dot_repeat_at_eol() {
    // `.` must replay the un-clamped change_word_end, matching the live edit.
    let mut test = EditorTest::new("ab cd\nef gh");
    test.keys("lll"); // line 0, 'c'
    test.keys("ce").type_text("X").press_esc();
    assert_eq!(test.buffer_content(), "ab X\nef gh\n");
    test.keys("j"); // line 1, col 3 = 'g'
    test.keys(".");
    assert_eq!(test.buffer_content(), "ab X\nef X\n");
}

#[test]
fn test_cw_dot_repeat_on_blank() {
    // `.` must replay the corrected blank-case semantics, not the live edit's.
    let mut test = EditorTest::new("a b c d");
    test.keys("l"); // cursor on first space (col 1)
    test.keys("cw").type_text("-").press_esc(); // "a-b c d", cursor on '-'
    assert_eq!(test.buffer_content(), "a-b c d\n");
    // Move onto the next space and repeat.
    test.keys("ll"); // onto the space before 'c'
    test.keys(".");
    assert_eq!(test.buffer_content(), "a-b-c d\n");
}

// ============================================================================
// 'cc' command - Change entire line
// ============================================================================

#[test]
fn test_cc_basic() {
    let mut test = EditorTest::new("line 1\nline 2\nline 3");

    test.keys("cc") // Change line
        .type_text("changed line")
        .press_esc();

    assert_eq!(test.buffer_content(), "changed line\nline 2\nline 3\n");
    test.assert_cursor(0, 11);
}

#[test]
fn test_cc_indented_line() {
    // Vim preserves the original line's indentation on cc
    let mut test = EditorTest::new("    indented line\nother");

    test.keys("cc").type_text("new line").press_esc();

    assert_eq!(test.buffer_content(), "    new line\nother\n");
    test.assert_cursor(0, 11);
}

#[test]
fn test_cc_last_line() {
    let mut test = EditorTest::new("line 1\nline 2");

    test.press('j') // Move to last line
        .keys("cc")
        .type_text("changed last")
        .press_esc();

    assert_eq!(test.buffer_content(), "line 1\nchanged last\n");
    test.assert_cursor(1, 11);
}

#[test]
fn test_cc_single_line() {
    let mut test = EditorTest::new("only line");

    test.keys("cc").type_text("replaced").press_esc();

    assert_eq!(test.buffer_content(), "replaced\n");
    test.assert_cursor(0, 7);
}

#[test]
fn test_cc_with_count() {
    let mut test = EditorTest::new("line 1\nline 2\nline 3\nline 4");

    test.keys("3cc") // Change 3 lines
        .type_text("replacement")
        .press_esc();

    assert_eq!(test.buffer_content(), "replacement\nline 4\n");
    test.assert_cursor(0, 10);
}

// ============================================================================
// 'C' command - Change to end of line
// ============================================================================

#[test]
fn test_C_basic() {
    let mut test = EditorTest::new("hello world");

    test.keys("w") // Move to "world"
        .press('C') // Change to end
        .type_text("universe")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello universe\n");
    test.assert_cursor(0, 13);
}

#[test]
fn test_C_from_beginning() {
    let mut test = EditorTest::new("entire line content");

    test.press('C') // Change entire line
        .type_text("new content")
        .press_esc();

    assert_eq!(test.buffer_content(), "new content\n");
    test.assert_cursor(0, 10);
}

#[test]
fn test_C_at_end() {
    let mut test = EditorTest::new("hello world");

    test.keys("$") // Move to end
        .press('C') // Should delete nothing, enter insert
        .type_text("!")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello worl!\n");
    test.assert_cursor(0, 10);
}

#[test]
fn test_C_empty_line() {
    let mut test = EditorTest::new("hello\n\nworld");

    test.press('j') // Move to empty line
        .press('C')
        .type_text("inserted")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello\ninserted\nworld\n");
    test.assert_cursor(1, 7);
}

// ============================================================================
// 'c$' command - Change to end of line (same as C)
// ============================================================================

#[test]
fn test_c_dollar() {
    let mut test = EditorTest::new("hello world test");

    test.keys("w") // Move to "world"
        .keys("c$")
        .type_text("end")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello end\n");
    test.assert_cursor(0, 8);
}

// ============================================================================
// 'c0' command - Change to beginning of line
// ============================================================================

#[test]
fn test_c_zero() {
    let mut test = EditorTest::new("hello world");

    test.keys("w") // Move to "world" (col 6)
        .keys("c0") // Delete from col 0 to cursor, enter insert
        .type_text("start ")
        .press_esc();

    // c0 deletes "hello " (cols 0-5), types "start " → "start world"
    assert_eq!(test.buffer_content(), "start world\n");
    test.assert_cursor(0, 5);
}

#[test]
fn test_c_zero_at_beginning() {
    let mut test = EditorTest::new("hello world");

    test.keys("c0") // At col 0, nothing to delete, enters insert mode
        .type_text("x")
        .press_esc();

    // c0 at col 0 deletes nothing, enters insert, types "x" → "xhello world"
    assert_eq!(test.buffer_content(), "xhello world\n");
    test.assert_cursor(0, 0);
}

// ============================================================================
// Text object changes - 'ciw', 'caw'
// ============================================================================

#[test]
fn test_ciw_inner_word() {
    let mut test = EditorTest::new("hello world test");

    test.keys("w") // Move to "world"
        .keys("ciw") // Change inner word (does NOT include trailing space - that's aw)
        .type_text("earth")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello earth test\n");
    test.assert_cursor(0, 10);
}

#[test]
fn test_ciw_from_middle() {
    let mut test = EditorTest::new("hello world");

    test.keys("lll") // Move into "hello"
        .keys("ciw") // iw does NOT include trailing space
        .type_text("goodbye")
        .press_esc();

    // ciw deletes the entire word regardless of cursor position (correct Vim behavior)
    assert_eq!(test.buffer_content(), "goodbye world\n");
    test.assert_cursor(0, 6);
}

#[test]
fn test_caw_around_word() {
    let mut test = EditorTest::new("hello world test");

    test.keys("w") // Move to "world"
        .keys("caw") // Change around word (includes spaces)
        .type_text("earth")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello earthtest\n");
    test.assert_cursor(0, 10);
}

#[test]
fn test_caw_first_word() {
    let mut test = EditorTest::new("hello world");

    test.keys("caw").type_text("goodbye").press_esc();

    assert_eq!(test.buffer_content(), "goodbyeworld\n");
    test.assert_cursor(0, 6);
}

#[test]
fn test_caw_last_word() {
    let mut test = EditorTest::new("hello world");

    test.keys("w").keys("caw").type_text("universe").press_esc();

    // For last word on line, aw includes LEADING whitespace (Vim behavior)
    // So caw on "world" deletes " world", leaving "hello"
    assert_eq!(test.buffer_content(), "hellouniverse\n");
    test.assert_cursor(0, 12);
}

// ============================================================================
// Change with motions
// ============================================================================

#[test]
fn test_ce_change_to_end_of_word() {
    let mut test = EditorTest::new("hello world");

    test.keys("ce") // Change to end of "hello" (inclusive), enter insert
        .type_text("i")
        .press_esc();

    // ce deletes "hello" (cols 0-4), types "i" → "i world"
    assert_eq!(test.buffer_content(), "i world\n");
    test.assert_cursor(0, 0);
}

#[test]
fn test_cb_change_backward() {
    let mut test = EditorTest::new("hello world");

    test.keys("$") // End of line (col 10, on 'd')
        .keys("cb") // Change backward word (delete "worl", cols 6-9)
        .type_text("earth")
        .press_esc();

    // cb from 'd' deletes backward to start of "world" → "hello d", then "earth" → "hello earthd"
    assert_eq!(test.buffer_content(), "hello earthd\n");
    test.assert_cursor(0, 10);
}

#[test]
fn test_cj_change_line_and_below() {
    let mut test = EditorTest::new("line 1\nline 2\nline 3");

    test.keys("cj") // Change current and next line
        .type_text("merged")
        .press_esc();

    assert_eq!(test.buffer_content(), "merged\nline 3\n");
    test.assert_cursor(0, 5);
}

#[test]
fn test_ck_change_line_and_above() {
    let mut test = EditorTest::new("line 1\nline 2\nline 3");

    test.press('j') // Move to line 2 (line 1, 0-indexed)
        .keys("ck")
        .type_text("merged")
        .press_esc();

    assert_eq!(test.buffer_content(), "merged\nline 3\n");
    test.assert_cursor(0, 5);
}

// ============================================================================
// Change with count
// ============================================================================

#[test]
fn test_c2w_change_two_words() {
    let mut test = EditorTest::new("one two three four");

    test.keys("c2w") // Change 2 words
        .type_text("first")
        .press_esc();

    assert_eq!(test.buffer_content(), "first three four\n");
    test.assert_cursor(0, 4);
}

#[test]
fn test_c3l_change_3_chars() {
    let mut test = EditorTest::new("hello world");

    test.keys("c3l") // Change 3 chars to the right
        .type_text("XYZ")
        .press_esc();

    assert_eq!(test.buffer_content(), "XYZlo world\n");
    test.assert_cursor(0, 2);
}

#[test]
fn test_2cw_change_word_twice() {
    let mut test = EditorTest::new("one two three four");

    test.keys("2cw") // Count before operator
        .type_text("first")
        .press_esc();

    assert_eq!(test.buffer_content(), "first three four\n");
    test.assert_cursor(0, 4);
}

// ============================================================================
// Change with text objects - quotes, parens, brackets
// ============================================================================

#[test]
fn test_ci_double_quote() {
    let mut test = EditorTest::new(r#"hello "world" test"#);

    test.keys("f\"") // Move to first quote
        .keys("ci\"") // Change inside quotes
        .type_text("universe")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello \"universe\" test\n");
    test.assert_cursor(0, 14);
}

#[test]
fn test_ca_double_quote() {
    let mut test = EditorTest::new(r#"hello "world" test"#);

    test.keys("f\"")
        .keys("ca\"") // nvim: the quotes and the blank after them
        .type_text("'universe'")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello 'universe'test\n");
    test.assert_cursor(0, 15);
}

#[test]
fn test_ci_paren() {
    let mut test = EditorTest::new("func(arg1, arg2)");

    test.keys("f(") // Move to paren
        .keys("ci(") // Change inside parens
        .type_text("x")
        .press_esc();

    assert_eq!(test.buffer_content(), "func(x)\n");
    test.assert_cursor(0, 5);
}

#[test]
fn test_ci_bracket() {
    let mut test = EditorTest::new("array[index]");

    test.keys("f[").keys("ci[").type_text("0").press_esc();

    assert_eq!(test.buffer_content(), "array[0]\n");
    test.assert_cursor(0, 6);
}

#[test]
fn test_ci_curly_brace() {
    let mut test = EditorTest::new("obj { key: value }");

    test.keys("f{").keys("ci{").type_text(" empty ").press_esc();

    assert_eq!(test.buffer_content(), "obj { empty }\n");
    test.assert_cursor(0, 11);
}

// ============================================================================
// Change with line motions
// ============================================================================

#[test]
fn test_cG_change_to_end_of_file() {
    let mut test = EditorTest::new("line 1\nline 2\nline 3\nline 4");

    test.press('j') // Move to line 2 (line 1, 0-indexed)
        .keys("cG") // Change to end
        .type_text("rest of file")
        .press_esc();

    assert_eq!(test.buffer_content(), "line 1\nrest of file\n");
    test.assert_cursor(1, 11);
}

#[test]
fn test_cgg_change_to_beginning_of_file() {
    let mut test = EditorTest::new("line 1\nline 2\nline 3\nline 4");

    test.keys("G") // Go to last line
        .keys("cgg") // Change to beginning
        .type_text("entire file")
        .press_esc();

    assert_eq!(test.buffer_content(), "entire file\n");
    test.assert_cursor(0, 10);
}

// ============================================================================
// Change and undo
// ============================================================================

#[test]
fn test_cw_and_undo() {
    let mut test = EditorTest::new("hello world");

    test.keys("cw").type_text("goodbye").press_esc().press('u'); // Undo

    assert_eq!(test.buffer_content(), "hello world\n");
    test.assert_cursor(0, 0);
}

#[test]
fn test_cc_and_undo() {
    let mut test = EditorTest::new("line 1\nline 2\nline 3");

    test.keys("cc").type_text("changed").press_esc().press('u');

    // Undo should restore original content
    assert_eq!(test.buffer_content(), "line 1\nline 2\nline 3\n");
    test.assert_cursor(0, 0);
}

#[test]
fn test_ciw_and_undo() {
    let mut test = EditorTest::new("hello world");

    test.keys("ciw").type_text("goodbye").press_esc().press('u');

    // Undo reverts the entire ciw operation
    assert_eq!(test.buffer_content(), "hello world\n");
    test.assert_cursor(0, 0);
}

// ============================================================================
// Change and repeat with dot
// ============================================================================

#[test]
fn test_cw_and_repeat() {
    let mut test = EditorTest::new("one two three four");

    test.keys("cw")
        .type_text("1")
        .press_esc()
        .keys("w") // Move to next word
        .press('.'); // Repeat change

    assert_eq!(test.buffer_content(), "1 1 three four\n");
    test.assert_cursor(0, 2);
}

#[test]
fn test_ciw_and_repeat() {
    let mut test = EditorTest::new("hello world test");

    test.keys("ciw") // ciw deletes "hello" (iw doesn't include trailing space)
        .type_text("X")
        .press_esc()
        .keys("w")
        .press('.'); // Repeat ciw X on "world"

    // After ciw X on "hello": "X world test"
    // After w and . on "world": "X X test"
    assert_eq!(test.buffer_content(), "X X test\n");
    test.assert_cursor(0, 2);
}

// ============================================================================
// Edge cases
// ============================================================================

#[test]
fn test_cw_at_last_char() {
    let mut test = EditorTest::new("hello");

    test.keys("$") // Move to last char
        .keys("cw")
        .type_text("X")
        .press_esc();

    assert_eq!(test.buffer_content(), "hellX\n");
    test.assert_cursor(0, 4);
}

#[test]
fn test_cc_empty_line() {
    let mut test = EditorTest::new("hello\n\nworld");

    test.press('j') // Move to empty line
        .keys("cc")
        .type_text("inserted")
        .press_esc();

    assert_eq!(test.buffer_content(), "hello\ninserted\nworld\n");
    test.assert_cursor(1, 7);
}

#[test]
fn test_ciw_single_char() {
    let mut test = EditorTest::new("a b c");

    test.keys("ciw").type_text("alpha").press_esc();

    // iw on single char "a" only deletes "a", not trailing space
    assert_eq!(test.buffer_content(), "alpha b c\n");
    test.assert_cursor(0, 4);
}

#[test]
fn test_change_at_end_of_line() {
    // c$ at end of line should still work - deletes the character under cursor
    let mut test = EditorTest::new("hello");

    test.keys("$") // End of line (cursor on 'o', column 4)
        .keys("c$") // Change to end - deletes 'o', enters insert mode
        .type_text("!")
        .press_esc();

    // "hello" -> delete 'o' -> "hell" -> type '!' -> "hell!"
    assert_eq!(test.buffer_content(), "hell!\n");
    test.assert_cursor(0, 4); // On '!' after Esc moves cursor left from col 5
}

// ============================================================================
// Change with visual mode
// ============================================================================

#[test]
fn test_visual_change() {
    let mut test = EditorTest::new("hello world");

    test.press('v')
        .keys("lll") // Select chars
        .press('c') // Change selection
        .type_text("X")
        .press_esc();

    assert_eq!(test.buffer_content(), "Xo world\n");
    test.assert_cursor(0, 0);
}

#[test]
fn test_visual_line_change() {
    // VisualLine-c deletes the selected line(s), opens a blank line at the
    // deletion site, and enters insert mode there — matching normal-mode
    // `cc`. Verified against Vim (`vim -N -u NONE`): on "line 1\nline 2\n
    // line 3\n", `Vjcreplaced<Esc>` produces "replaced\nline 3\n" with the
    // cursor on the trailing 'd' (row 0, col 7). Prior to the VisualLine-c
    // blank-line fix this test asserted "replacedline 3\n" — that was the
    // bug (no blank line was being opened, so the inserted text fused with
    // the surviving line 3).
    let mut test = EditorTest::new("line 1\nline 2\nline 3");

    test.press('V')
        .press('j') // Select 2 lines
        .press('c') // Change
        .type_text("replaced")
        .press_esc();

    assert_eq!(test.buffer_content(), "replaced\nline 3\n");
    test.assert_cursor(0, 7);
}

#[test]
fn test_visual_line_change_produces_blank_line() {
    // Plain `Vc<text><Esc>` on a linewise selection (no dot-repeat) must
    // open a blank line at the deletion site before inserting. Verified
    // against Vim: on "line one\nline two\nline three\n", `VcNEW<Esc>` →
    // "NEW\nline two\nline three\n".
    let mut test = EditorTest::new("line one\nline two\nline three\n");

    test.press('V').press('c').type_text("NEW").press_esc();

    assert_eq!(test.buffer_content(), "NEW\nline two\nline three\n");
}

#[test]
fn test_visual_line_change_preserves_indent() {
    // `Vc` on an indented line should preserve the original indent on the
    // opened blank line (matches normal-mode `cc`). Note: Vim only does
    // this when `autoindent` is on; ovim does it unconditionally to match
    // the `cc` / `S` convention already established in `handle_cc` /
    // `substitute_line`.
    let mut test = EditorTest::new("    indented\n    line two\n");

    test.press('V').press('c').type_text("new").press_esc();

    assert_eq!(test.buffer_content(), "    new\n    line two\n");
}

#[test]
fn test_visual_line_change_undo_restores_fully() {
    // A single `u` after `Vc<text><Esc>` must restore the pre-change
    // buffer (undo granularity: delete + open-blank + inserted text all
    // live in one undo entry). Mirrors `test_dot_after_visual_change_
    // multichar_preserves_undo_granularity` for the linewise path.
    let mut test = EditorTest::new("line one\nline two\nline three\n");

    test.press('V').press('c').type_text("NEW").press_esc();

    assert_eq!(test.buffer_content(), "NEW\nline two\nline three\n");

    test.press('u');

    assert_eq!(test.buffer_content(), "line one\nline two\nline three\n");
}

// ============================================================================
// Change with indentation
// ============================================================================

#[test]
fn test_cc_preserves_indentation() {
    let mut test = EditorTest::new("    indented line\n    another");

    test.keys("cc").type_text("new content").press_esc();

    assert_eq!(test.buffer_content(), "    new content\n    another\n");
    test.assert_cursor(0, 14);
}

#[test]
fn test_change_in_indented_context() {
    let mut test = EditorTest::new("    hello world");

    test.keys("w") // Move to "hello" (first word)
        .keys("ciw") // iw doesn't include trailing space
        .type_text("earth")
        .press_esc();

    assert_eq!(test.buffer_content(), "    earth world\n");
    test.assert_cursor(0, 8);
}

// ============================================================================
// Change with search
// ============================================================================

#[test]
fn test_change_to_search() {
    let mut test = EditorTest::new("hello world hello");

    // nvim --clean: `c/world<CR>X<Esc>` changes everything before "world" (exclusive).
    test.keys("c/world") // Change to "world"
        .press_enter()
        .type_text("X")
        .press_esc();

    assert_eq!(test.buffer_content(), "Xworld hello\n");
    test.assert_cursor(0, 0);
}
