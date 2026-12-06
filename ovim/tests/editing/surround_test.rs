use crate::helpers;
use helpers::EditorTest;
use ovim_core::Mode;

// ============================================================================
// cs — Change surrounding delimiter
// ============================================================================

#[test]
fn cs_quotes_basic_escaped_empty_and_lookahead() {
    // Classic cs'"
    let mut test = EditorTest::new("let s = 'hello world';");
    test.keys("fhcs'\"");
    assert_eq!(test.buffer_content(), "let s = \"hello world\";\n");
    test.assert_cursor(0, 8);

    // Reverse cs"'
    test.keys("cs\"'");
    assert_eq!(test.buffer_content(), "let s = 'hello world';\n");

    // Backticks
    test.keys("cs'`");
    assert_eq!(test.buffer_content(), "let s = `hello world`;\n");

    // Escaped inner quotes are ignored
    let mut escaped = EditorTest::new("say \"hi \\\"there\\\"\"");
    escaped.keys("fhcs\"'");
    assert_eq!(escaped.buffer_content(), "say 'hi \\\"there\\\"'\n");

    // Empty quotes
    let mut empty = EditorTest::new("let s = '';");
    empty.keys("f'cs'\"");
    assert_eq!(empty.buffer_content(), "let s = \"\";\n");

    // Lookahead on same line when cursor is before the quotes
    let mut ahead = EditorTest::new("const x = 'foo';");
    ahead.keys("cs'\"");
    assert_eq!(ahead.buffer_content(), "const x = \"foo\";\n");
}

#[test]
fn cs_brackets_spacing_and_aliases() {
    // Closing bracket target keeps inner content tight; opening bracket replacement adds padding
    let mut test = EditorTest::new("(hello)");
    test.keys("lcs)(");
    assert_eq!(test.buffer_content(), "( hello )\n");

    // Opening bracket target strips single inner spaces; closing bracket replacement is tight
    test.keys("lcs()");
    assert_eq!(test.buffer_content(), "(hello)\n");

    // ( foo ) + cs([ -> [ foo ] (no double spaces)
    let mut padded = EditorTest::new("( foo )");
    padded.keys("ffcs([");
    assert_eq!(padded.buffer_content(), "[ foo ]\n");

    // Aliases: b = ), B = }, r = ], a = >
    let mut aliases = EditorTest::new("(hello)");
    aliases.keys("lcsbB");
    assert_eq!(aliases.buffer_content(), "{hello}\n");
    aliases.keys("csBr");
    assert_eq!(aliases.buffer_content(), "[hello]\n");
    aliases.keys("csra");
    assert_eq!(aliases.buffer_content(), "<hello>\n");
    aliases.keys("csab");
    assert_eq!(aliases.buffer_content(), "(hello)\n");
}

#[test]
fn cs_multiline_and_nested_brackets() {
    let mut test = EditorTest::new("{\n    let x = 1;\n}");
    test.keys("jcs}]");
    assert_eq!(test.buffer_content(), "[\n    let x = 1;\n]\n");

    // Nested: innermost pair around cursor
    let mut nested = EditorTest::new("(outer (inner) end)");
    nested.keys("fics)]");
    assert_eq!(nested.buffer_content(), "(outer [inner] end)\n");
}

#[test]
fn cs_tags_and_symmetric_punctuation() {
    // Change HTML tag name (with > terminator)
    let mut test = EditorTest::new("<div class=\"card\">hello</div>");
    test.keys("fhcst").press('<').type_text("section>");
    assert_eq!(test.buffer_content(), "<section>hello</section>\n");

    // Change tag with attributes and <CR> terminator via `t`
    test.keys("cstt")
        .type_text("p class=\"lead\"")
        .press_enter();
    assert_eq!(test.buffer_content(), "<p class=\"lead\">hello</p>\n");

    // Change tag to quotes
    test.keys("cst\"");
    assert_eq!(test.buffer_content(), "\"hello\"\n");

    // Change quotes to tag
    test.keys("cs\"").press('<').type_text("em>");
    assert_eq!(test.buffer_content(), "<em>hello</em>\n");

    // Symmetric punctuation (Markdown emphasis)
    let mut md = EditorTest::new("make *bold* text");
    md.keys("fbcs*_");
    assert_eq!(md.buffer_content(), "make _bold_ text\n");
}

// ============================================================================
// ds — Delete surrounding delimiter
// ============================================================================

#[test]
fn ds_quotes_brackets_tags_and_register_preservation() {
    let mut test = EditorTest::new("keep \"hello\" world");
    // Yank "keep" so we can verify ds does not clobber the unnamed register
    test.keys("yiwfhds\"");
    assert_eq!(test.buffer_content(), "keep hello world\n");
    test.keys("$p");
    assert_eq!(test.buffer_content(), "keep hello worldkeep\n");

    // ds( trims single inner spaces; ds) preserves them
    let mut padded = EditorTest::new("( foo )");
    padded.keys("ffds(");
    assert_eq!(padded.buffer_content(), "foo\n");

    let mut tight = EditorTest::new("( foo )");
    tight.keys("ffds)");
    assert_eq!(tight.buffer_content(), " foo \n");

    // Tags (skipping self-closing and closed sibling tags)
    let mut html = EditorTest::new("<div><br/><span>a</span> body</div>");
    html.keys("fbdst");
    assert_eq!(html.buffer_content(), "<br/><span>a</span> body\n");
}

// ============================================================================
// ys / yss — Add surrounding delimiter
// ============================================================================

#[test]
fn ys_text_objects_motions_and_yss() {
    // ysiw"
    let mut test = EditorTest::new("hello world");
    test.keys("ysiw\"");
    assert_eq!(test.buffer_content(), "\"hello\" world\n");

    // ysiw( adds inner spaces (W jumps past `"hello"` to `world`)
    test.keys("Wysiw(");
    assert_eq!(test.buffer_content(), "\"hello\" ( world )\n");

    // ys$" wraps to end of line
    let mut eol = EditorTest::new("foo bar baz");
    eol.keys("wys$\"");
    assert_eq!(eol.buffer_content(), "foo \"bar baz\"\n");

    // ysf." wraps through `.`
    let mut find = EditorTest::new("a.b c");
    find.keys("ysf.)");
    assert_eq!(find.buffer_content(), "(a.)b c\n");

    // ysiw<em> wraps word in HTML tag
    let mut tag = EditorTest::new("hello world");
    tag.keys("ysiw").press('<').type_text("em>");
    assert_eq!(tag.buffer_content(), "<em>hello</em> world\n");

    // yss wraps trimmed content of current line (preserving indentation & trailing spaces)
    let mut line = EditorTest::new("    hello world  ");
    line.keys("yss)");
    assert_eq!(line.buffer_content(), "    (hello world)  \n");

    // 2yss wraps 2 lines inline
    let mut two = EditorTest::new("  first\n  second  \nthird");
    two.keys("2yss\"");
    assert_eq!(two.buffer_content(), "  \"first\n  second\"  \nthird\n");
}

// ============================================================================
// Visual S — Surround visual selection (Normal S remains cc)
// ============================================================================

#[test]
fn visual_s_charwise_linewise_and_blockwise() {
    // Characterwise Visual S"
    let mut ch = EditorTest::new("hello world");
    ch.keys("viwS\"");
    assert_eq!(ch.buffer_content(), "\"hello\" world\n");
    assert_eq!(ch.mode(), Mode::Normal);

    // Linewise Visual V S{
    let mut ln = EditorTest::new("    alpha\n    beta\ngamma");
    ln.keys("VjS{");
    assert_eq!(
        ln.buffer_content(),
        "    {\n    alpha\n    beta\n    }\ngamma\n"
    );
    assert_eq!(ln.mode(), Mode::Normal);

    // Blockwise Visual <C-v> S"
    let mut blk = EditorTest::new("foo bar\nbaz qux");
    blk.keys("<C-v>jllS\"");
    assert_eq!(blk.buffer_content(), "\"foo\" bar\n\"baz\" qux\n");
    assert_eq!(blk.mode(), Mode::Normal);

    // Normal mode S is untouched (still cc)
    let mut norm = EditorTest::new("  old line");
    norm.keys("Snew<Esc>");
    assert_eq!(norm.buffer_content(), "  new\n");
}

// ============================================================================
// Atomic undo, dot-repeat, Unicode, and cancellation
// ============================================================================

#[test]
fn surround_atomic_undo_and_dot_repeat() {
    // Single `u` undoes both delimiters for cs, ds, ys, yss
    let mut test = EditorTest::new("'one' 'two'");
    test.keys("lcs'\"");
    assert_eq!(test.buffer_content(), "\"one\" 'two'\n");
    test.keys("u");
    assert_eq!(test.buffer_content(), "'one' 'two'\n");
    test.keys("<C-r>");
    assert_eq!(test.buffer_content(), "\"one\" 'two'\n");

    // Dot-repeat cs'" on the second string
    test.keys("ft.");
    assert_eq!(test.buffer_content(), "\"one\" \"two\"\n");

    // Dot-repeat ds"
    test.keys("0lds\"ft.");
    assert_eq!(test.buffer_content(), "one two\n");

    // Dot-repeat ysiw) (W jumps past `(one)` to `two`)
    test.keys("0ysiw)W.");
    assert_eq!(test.buffer_content(), "(one) (two)\n");

    // Dot-repeat yss"
    let mut lines = EditorTest::new("alpha\nbeta");
    lines.keys("yss\"j.");
    assert_eq!(lines.buffer_content(), "\"alpha\"\n\"beta\"\n");

    // Dot-repeat ys$" (j keeps col 2, landing on `b` of `bar`)
    let mut motions = EditorTest::new("a foo\nb bar");
    motions.keys("wys$\"j.");
    assert_eq!(motions.buffer_content(), "a \"foo\"\nb \"bar\"\n");
}

#[test]
fn surround_unicode_and_escape_cancellation() {
    let mut uni = EditorTest::new("'héllo 🌍' café");
    uni.keys("lcs'\"");
    assert_eq!(uni.buffer_content(), "\"héllo 🌍\" café\n");
    uni.keys("fcysiw(");
    assert_eq!(uni.buffer_content(), "\"héllo 🌍\" ( café )\n");

    // Esc cancels cleanly at every intermediate state
    let mut cancel = EditorTest::new("'hello'");
    cancel
        .keys("ds<Esc>cs<Esc>cs'<Esc>cst")
        .press('<')
        .type_text("div")
        .press_esc()
        .keys("ysiw<Esc>viwS<Esc>");
    assert_eq!(cancel.buffer_content(), "'hello'\n");
    assert_eq!(cancel.mode(), Mode::Normal);
}
