use super::decorations::{
    apply_eol_decorations, line_decoration_cache_hash, pad_line_to, place_eol_on_line,
    EolPlacement, EOL_DIAG_GAP,
};
use super::diagnostic_underline::{
    detect_underline_color, diagnostic_underline_for, sort_most_severe_first, RemappedDiagnostic,
};
use super::gutter::line_is_in_walkthrough;
use super::indexed::{render_indexed_fragments, resolve_indexed_syntax, IndexedRowStyles};
use super::*;
use crate::syntax::HighlightGroup;
use ratatui::{
    style::Modifier,
    text::{Line, Span},
};

#[test]
fn walkthrough_range_marks_every_inclusive_logical_line() {
    let range = Some((4, 6));
    assert!(!line_is_in_walkthrough(range, 3));
    assert!(line_is_in_walkthrough(range, 4));
    assert!(line_is_in_walkthrough(range, 5));
    assert!(line_is_in_walkthrough(range, 6));
    assert!(!line_is_in_walkthrough(range, 7));
    assert!(!line_is_in_walkthrough(None, 5));
}

fn plain_indexed_styles(theme: &Theme) -> IndexedRowStyles<'_> {
    IndexedRowStyles {
        theme,
        syntax: Vec::new(),
        selected: None,
        search: &[],
        diagnostics: Vec::new(),
        backgrounds: Vec::new(),
        cursorline: false,
        yank: None,
        ai: None,
        links: &[],
        bracket: None,
        walkthrough: false,
    }
}

fn render_indexed_line(text: &str, styles: &IndexedRowStyles<'_>) -> Line<'static> {
    let index = ovim_core::text_index::LineIndex::from_text(text);
    let width = text.len().max(1) * 4;
    let geometry =
        ovim_core::line_layout::IndexedLineLayout::new(index, width, 4, std::sync::Arc::from([]));
    let rows = geometry.row_fragments(0..1);
    render_indexed_fragments(&rows[0].fragments, styles, &[])
}

fn render_wrapped_rows(text: &str, width: usize) -> Vec<String> {
    let theme = Theme::default();
    let index = ovim_core::text_index::LineIndex::from_text(text);
    let geometry =
        ovim_core::line_layout::IndexedLineLayout::new(index, width, 4, std::sync::Arc::from([]));
    let plain = plain_indexed_styles(&theme);
    geometry
        .row_fragments(0..geometry.row_count())
        .iter()
        .map(|row| {
            let mut line = render_indexed_fragments(&row.fragments, &plain, &[]);
            pad_line_to(&mut line, width);
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

#[test]
fn indexed_visible_rows_handle_tabs_wide_chars_and_overlay_priority() {
    let theme = Theme::default();
    let text = "a\t中e\u{301}yz";
    let index = ovim_core::text_index::LineIndex::from_text(text);
    let geometry =
        ovim_core::line_layout::IndexedLineLayout::new(index, 5, 4, std::sync::Arc::from([]));
    let rows = geometry.row_fragments(0..geometry.row_count());
    let plain = plain_indexed_styles(&theme);
    let rendered: Vec<String> = rows
        .iter()
        .map(|row| {
            let mut line = render_indexed_fragments(&row.fragments, &plain, &[]);
            pad_line_to(&mut line, 5);
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();
    assert_eq!(rendered, vec!["a    ", "中e\u{301}yz"]);

    let mut styled = plain_indexed_styles(&theme);
    styled.selected = Some(1..3); // tab and CJK glyph, including split-tab spaces
    styled.search = &[(0, 4)];
    crate::ui::set_underline_color_support(Some(true));
    styled.diagnostics = vec![RemappedDiagnostic::new(
        1..3,
        Some(lsp_types::DiagnosticSeverity::ERROR),
    )];
    let row = render_indexed_fragments(&rows[0].fragments, &styled, &[]);
    let tab = row
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "   ")
        .unwrap();
    assert_eq!(
        tab.style.bg,
        Some(crate::key_convert::convert_core_color(
            theme.get_ui_color(UiGroup::Visual)
        ))
    );
    assert_eq!(tab.style.underline_color, Some(Color::Red));
    assert!(tab.style.add_modifier.contains(Modifier::UNDERLINED));
}

#[test]
fn indexed_syntax_sweep_preserves_original_specificity_after_clipping() {
    let highlights = vec![
        (0..100, HighlightGroup::String),
        (45..55, HighlightGroup::Keyword),
        (49..51, HighlightGroup::Function),
    ];
    let resolved = resolve_indexed_syntax(&highlights, 48..53);
    assert_eq!(
        resolved,
        vec![
            (48..49, HighlightGroup::Keyword),
            (49..51, HighlightGroup::Function),
            (51..53, HighlightGroup::Keyword)
        ]
    );
}

#[test]
fn long_line_subrow_renderer_seeks_directly_and_continues_to_next_line() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut editor = Editor::with_content(&format!("{}END\ntail\n", "a".repeat(10_000)));
    editor.options.wrap = true;
    editor.options.cursorline = false;
    editor.options.showmatch = false;
    editor.ensure_wrap_map(5);
    let layout = BufferLayout {
        buffer_area: Rect::new(0, 0, 5, 3),
        render_area: Rect::new(0, 0, 5, 3),
        gutter_width: 0,
        text_width: 5,
        line_num_width: 0,
        blame_width: 0,
        fold_width: 0,
        scrollbar_area: None,
    };
    let context = WindowRenderContext {
        scroll_offset: Some(0),
        scroll_subrow: Some(2000),
        ..Default::default()
    };
    let mut terminal = Terminal::new(TestBackend::new(5, 3)).unwrap();
    let mut cache = super::super::line_cache::LineRenderCache::new();
    terminal
        .draw(|frame| {
            render_buffer(
                frame,
                &editor,
                &Theme::default(),
                &layout,
                &mut cache,
                Some(&context),
            );
        })
        .unwrap();
    let cells = terminal.backend().buffer();
    let row = |y| (0..5).map(|x| cells[(x, y)].symbol()).collect::<String>();
    assert_eq!(row(0), "END  ");
    assert_eq!(row(1), "tail ");
    assert_eq!(row(2), "     ");
}

/// A long line scrolled to a wide glyph: the `<` covers the first visible
/// cell, so a glyph cut by the edge is hidden (blank for its other half)
/// and every later character sits exactly `h_offset` columns left of its
/// display column.
#[test]
fn long_nowrap_viewport_covers_the_wide_glyph_cut_by_the_left_edge() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut editor = Editor::with_content(&format!("{}界word", "x".repeat(5000)));
    editor.options.wrap = false;
    editor.options.cursorline = false;
    editor.options.showmatch = false;
    let layout = BufferLayout {
        buffer_area: Rect::new(0, 0, 5, 1),
        render_area: Rect::new(0, 0, 5, 1),
        gutter_width: 0,
        text_width: 5,
        line_num_width: 0,
        blame_width: 0,
        fold_width: 0,
        scrollbar_area: None,
    };
    // 界 fills columns 5000-5001 and `w` is column 5002.
    for (h_offset, expected) in [
        (5001, "<word"),
        (5000, "< wo>"),
        (4999, "<界 w>"),
        (4998, "<x界 >"),
    ] {
        let context = WindowRenderContext {
            scroll_offset: Some(0),
            horizontal_offset: Some(h_offset),
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(5, 1)).unwrap();
        let mut cache = super::super::line_cache::LineRenderCache::new();
        terminal
            .draw(|frame| {
                render_buffer(
                    frame,
                    &editor,
                    &Theme::default(),
                    &layout,
                    &mut cache,
                    Some(&context),
                );
            })
            .unwrap();
        let cells = terminal.backend().buffer();
        let row: String = (0..5).map(|x| cells[(x, 0)].symbol()).collect();
        assert_eq!(row, expected, "h_offset {h_offset}");
    }
}

#[test]
fn nowrap_viewport_renders_short_lines_indicators_and_zero_width() {
    use ratatui::{backend::TestBackend, Terminal};
    for (text, offset, width, expected) in [
        ("hello", 0, 10, "hello     "),
        ("hello world!", 0, 6, "hello>"),
        ("hello world!", 3, 6, "<o wo>"),
        ("a世b", 0, 5, "a世b "),
        ("a世b世c", 0, 5, "a世b>"),
        ("a世b世c", 3, 5, "<世c "),
        ("a界b界c", 0, 3, "a >"),
        ("a界b界c", 1, 4, "< b>"),
        ("界word", 1, 5, "<word"),
        ("hello", 0, 1, ">"),
        ("hello", 3, 1, "<"),
    ] {
        let mut editor = Editor::with_content(text);
        editor.options.wrap = false;
        editor.options.cursorline = false;
        editor.options.showmatch = false;
        let layout = BufferLayout {
            buffer_area: Rect::new(0, 0, width as u16, 1),
            render_area: Rect::new(0, 0, width as u16, 1),
            gutter_width: 0,
            text_width: width,
            line_num_width: 0,
            blame_width: 0,
            fold_width: 0,
            scrollbar_area: None,
        };
        let context = WindowRenderContext {
            scroll_offset: Some(0),
            horizontal_offset: Some(offset),
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(width as u16, 1)).unwrap();
        let mut cache = super::super::line_cache::LineRenderCache::new();
        terminal
            .draw(|frame| {
                render_buffer(
                    frame,
                    &editor,
                    &Theme::default(),
                    &layout,
                    &mut cache,
                    Some(&context),
                );
            })
            .unwrap();
        let cells = terminal.backend().buffer();
        let mut row = String::new();
        let mut x = 0usize;
        while x < width {
            let sym = cells[(x as u16, 0)].symbol();
            row.push_str(sym);
            x += crate::display::grapheme_display_width(sym).max(1);
        }
        assert_eq!(
            row, expected,
            "text={text:?}, offset={offset}, width={width}"
        );
    }
}

#[test]
fn nowrap_short_line_places_eol_diagnostic_adjacent_to_code() {
    use ovim_core::editor::decoration::{decorations_from_diagnostics, DecorationSource};
    use ratatui::{backend::TestBackend, Terminal};

    let mut editor = Editor::with_content("let x = 1;\n");
    editor.options.wrap = false;
    editor.options.cursorline = false;
    editor.options.showmatch = false;
    let diag = lsp_types::Diagnostic {
        range: lsp_types::Range::new(
            lsp_types::Position::new(0, 4),
            lsp_types::Position::new(0, 5),
        ),
        severity: Some(lsp_types::DiagnosticSeverity::ERROR),
        message: "unused x".to_string(),
        ..lsp_types::Diagnostic::default()
    };
    let rope = editor.buffer().rope().clone();
    let version = editor.buffer().version() as u64;
    editor.set_test_diagnostics(vec![diag.clone()]);
    editor.decorations.replace_source(
        DecorationSource::Diagnostic,
        decorations_from_diagnostics(&[diag], &rope, version),
        &rope,
    );

    let layout = BufferLayout {
        buffer_area: Rect::new(0, 0, 50, 1),
        render_area: Rect::new(0, 0, 50, 1),
        gutter_width: 0,
        text_width: 50,
        line_num_width: 0,
        blame_width: 0,
        fold_width: 0,
        scrollbar_area: None,
    };
    let mut terminal = Terminal::new(TestBackend::new(50, 1)).unwrap();
    let mut cache = super::super::line_cache::LineRenderCache::new();
    terminal
        .draw(|frame| {
            render_buffer(frame, &editor, &Theme::default(), &layout, &mut cache, None);
        })
        .unwrap();
    let cells = terminal.backend().buffer();
    let row: String = (0..50).map(|x| cells[(x, 0)].symbol()).collect();
    assert!(
        row.starts_with("let x = 1;  ") && row.contains("unused x"),
        "expected diagnostic adjacent to code on short nowrap line, got {row:?}"
    );
}

#[test]
fn long_concealed_line_uses_cached_source_mapping_for_visible_link_style() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut editor = Editor::with_content(&format!(
        "cursor\n{}[link](https://example.test)x\n",
        "a".repeat(5000)
    ));
    editor.buffer_mut().set_file_path("long.md".to_string());
    editor.options.wrap = true;
    editor.options.markdown_conceal = true;
    editor.options.cursorline = false;
    editor.options.showmatch = false;
    editor.ensure_wrap_map(5);
    let layout = BufferLayout {
        buffer_area: Rect::new(0, 0, 5, 1),
        render_area: Rect::new(0, 0, 5, 1),
        gutter_width: 0,
        text_width: 5,
        line_num_width: 0,
        blame_width: 0,
        fold_width: 0,
        scrollbar_area: None,
    };
    let context = WindowRenderContext {
        scroll_offset: Some(1),
        scroll_subrow: Some(1000),
        ..Default::default()
    };
    let mut terminal = Terminal::new(TestBackend::new(5, 1)).unwrap();
    let mut cache = super::super::line_cache::LineRenderCache::new();
    terminal
        .draw(|frame| {
            render_buffer(
                frame,
                &editor,
                &Theme::default(),
                &layout,
                &mut cache,
                Some(&context),
            );
        })
        .unwrap();
    let cells = terminal.backend().buffer();
    assert_eq!(
        (0..5).map(|x| cells[(x, 0)].symbol()).collect::<String>(),
        "linkx"
    );
    assert_eq!(cells[(0, 0)].fg, Color::Rgb(100, 149, 237));
    assert!(cells[(0, 0)].modifier.contains(Modifier::UNDERLINED));
    assert!(!cells[(4, 0)].modifier.contains(Modifier::UNDERLINED));
}

#[test]
fn test_indexed_wrap_wide_char_at_boundary() {
    // Width=4, content "abc世d"
    // 'a'=1, 'b'=1, 'c'=1, '世'=2 -> doesn't fit (3+2=5 > 4), pad row 1
    // Row 1: "abc " (padded), Row 2: "世d " (世=2 + d=1 + 1 space = 4)
    let rows = render_wrapped_rows("abc世d", 4);
    assert_eq!(rows, vec!["abc ", "世d "]);
}

#[test]
fn test_indexed_wrap_ascii_no_wide() {
    let rows = render_wrapped_rows("abcdefgh", 4);
    assert_eq!(rows, vec!["abcd", "efgh"]);
}

#[test]
fn test_indexed_wrap_fits_in_one_row() {
    let rows = render_wrapped_rows("ab", 4);
    assert_eq!(rows, vec!["ab  "]);
}

#[test]
fn test_apply_eol_decorations_on_padded_wrapped_row() {
    use ovim_core::editor::decoration::*;

    let mut first = Line::from(vec![Span::raw("let x = 1;"), Span::raw(" ".repeat(20))]);

    let dec = Decoration {
        placement: DecorationPlacement::EndOfLine { char_offset: 0 },
        source: DecorationSource::Diagnostic,
        text: "\u{f057} uh oh".to_string(),
        display_width: 7,
        style: DecorationStyle::new(ovim_core::color::Color::Red).with_italic(),
        priority: 0,
        source_version: 0,
    };

    apply_eol_decorations(&mut first, &[&dec], EolPlacement::Append { text_width: 30 });

    let mut rendered = String::new();
    for span in &first.spans {
        rendered.push_str(span.content.as_ref());
    }
    assert!(rendered.contains("uh oh"));

    let display_width: usize = rendered
        .chars()
        .map(crate::display::char_display_width)
        .sum();
    assert_eq!(display_width, 30);
}

/// Regression: under soft wrap (the default), rows padded to `text_width`
/// must still measure real content width (ignoring default-styled trailing
/// padding) so `place_eol_on_line` places diagnostics adjacent to code rather
/// than taking the edge overlay branch.
#[test]
fn test_padded_wrapped_row_gets_adjacent_eol_not_edge_overlay() {
    use ovim_core::editor::decoration::*;

    let text_width = 60;
    let mut row = Line::from(vec![
        Span::raw("let x = 1;"),
        Span::raw(" ".repeat(text_width - 10)),
    ]);

    let dec = Decoration {
        placement: DecorationPlacement::EndOfLine { char_offset: 0 },
        source: DecorationSource::Diagnostic,
        text: "unused variable: `x`".to_string(),
        display_width: 20,
        style: DecorationStyle::new(ovim_core::color::Color::Red).with_italic(),
        priority: 0,
        source_version: 0,
    };

    place_eol_on_line(&mut row, &[&dec], text_width, text_width);

    let rendered: String = row.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(
        rendered.starts_with("let x = 1;  unused variable: `x`"),
        "diagnostic must sit {EOL_DIAG_GAP} columns after the code, not at the far edge; got {rendered:?}"
    );
    let display_width: usize = rendered
        .chars()
        .map(crate::display::char_display_width)
        .sum();
    assert_eq!(display_width, text_width, "row is re-padded to full width");
}

/// A row whose real content fills the box still uses the overlay so the
/// diagnostic stays visible.
#[test]
fn test_full_content_row_still_overlays_at_edge() {
    use ovim_core::editor::decoration::*;

    let text_width = 40;
    let full: String = "x".repeat(text_width);
    let mut row = Line::from(full);

    let dec = Decoration {
        placement: DecorationPlacement::EndOfLine { char_offset: 0 },
        source: DecorationSource::Diagnostic,
        text: "too long".to_string(),
        display_width: 8,
        style: DecorationStyle::new(ovim_core::color::Color::Red).with_italic(),
        priority: 0,
        source_version: 0,
    };

    place_eol_on_line(&mut row, &[&dec], text_width, text_width);

    let rendered: String = row.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(
        rendered.ends_with("too long"),
        "overlay should place the message at the right edge; got {rendered:?}"
    );
    let display_width: usize = rendered
        .chars()
        .map(crate::display::char_display_width)
        .sum();
    assert_eq!(display_width, text_width);
}

/// OV-00329 regression: a diagnostic republish WITHOUT a buffer edit
/// (save → cargo-check adds a second diagnostic at a new span while the
/// top message stays the same) must change the line's render cache key.
#[test]
fn test_diagnostic_republish_without_edit_changes_line_cache_key() {
    use crate::ui::renderer::line_cache::{LineCacheFrame, LineRenderCache};
    use ovim_core::editor::decoration::{decorations_from_diagnostics, DecorationSource};

    let mut editor = Editor::with_content("let x = 1;\n");

    let top = lsp_types::Diagnostic {
        range: lsp_types::Range::new(
            lsp_types::Position::new(0, 4),
            lsp_types::Position::new(0, 5),
        ),
        severity: Some(lsp_types::DiagnosticSeverity::ERROR),
        message: "top message".to_string(),
        ..lsp_types::Diagnostic::default()
    };
    let extra = lsp_types::Diagnostic {
        range: lsp_types::Range::new(
            lsp_types::Position::new(0, 8),
            lsp_types::Position::new(0, 9),
        ),
        severity: Some(lsp_types::DiagnosticSeverity::WARNING),
        message: "second span".to_string(),
        ..lsp_types::Diagnostic::default()
    };

    let rope = editor.buffer().rope().clone();
    let version = editor.buffer().version() as u64;

    editor.set_test_diagnostics(vec![top.clone()]);
    editor.decorations.replace_source(
        DecorationSource::Diagnostic,
        decorations_from_diagnostics(std::slice::from_ref(&top), &rope, version),
        &rope,
    );
    let decs1 = editor
        .decorations
        .project_all(&rope, editor.buffer().edit_log());
    let h1 = line_decoration_cache_hash(&decs1, &editor.project_diagnostics(), 0);

    // Republish: second diagnostic at a new span, top message unchanged,
    // no buffer edit.
    editor.set_test_diagnostics(vec![top.clone(), extra.clone()]);
    editor.decorations.replace_source(
        DecorationSource::Diagnostic,
        decorations_from_diagnostics(&[top, extra], &rope, version),
        &rope,
    );
    let decs2 = editor
        .decorations
        .project_all(&rope, editor.buffer().edit_log());

    // The pre-fix key component cannot see the change (same best-severity
    // EOL decoration) — this is exactly the collision the fix closes.
    assert_eq!(decs1.line_hash(0), decs2.line_hash(0));

    let h2 = line_decoration_cache_hash(&decs2, &editor.project_diagnostics(), 0);
    assert_ne!(
        h2, h1,
        "cache key must change when the diagnostic set changes"
    );

    // And a row cached under the old key re-renders under the new one.
    let mut cache = LineRenderCache::new();
    let frame = LineCacheFrame {
        buffer_id: 1,
        buffer_version: 1,
        highlight_generation: 0,
        h_offset: 0,
        text_width: 80,
        render_width: 80,
        wrap: false,
        tab_width: 4,
        markdown_conceal: false,
    };
    cache.begin_frame(frame);
    cache.put(frame.key(0, h1), vec![Line::from("row")], true);
    assert!(cache.get(&frame.key(0, h1)).is_some());
    assert!(cache.get(&frame.key(0, h2)).is_none());
}

#[test]
fn test_render_line_empty_string() {
    let theme = Theme::default();
    let styles = plain_indexed_styles(&theme);
    let line = render_indexed_line("", &styles);
    assert!(line.spans.is_empty());
}

#[test]
fn test_render_line_plain_text_single_span() {
    let theme = Theme::default();
    let styles = plain_indexed_styles(&theme);
    let line = render_indexed_line("hello world", &styles);
    // No highlights → should coalesce into one span
    assert_eq!(line.spans.len(), 1);
    assert_eq!(line.spans[0].content.as_ref(), "hello world");
}

#[test]
fn test_render_line_syntax_highlight_splits_spans() {
    let theme = Theme::default();
    let mut styles = plain_indexed_styles(&theme);
    // Highlight bytes 0..2 ("fn") as Keyword
    styles.syntax = resolve_indexed_syntax(&[(0..2, HighlightGroup::Keyword)], 0..9);
    let line = render_indexed_line("fn main()", &styles);
    assert_eq!(line.spans.len(), 2);
    assert_eq!(line.spans[0].content.as_ref(), "fn");
    assert_eq!(line.spans[1].content.as_ref(), " main()");
}

#[test]
fn test_render_line_search_match_overrides_syntax() {
    let theme = Theme::default();
    let mut styles = plain_indexed_styles(&theme);
    styles.syntax = resolve_indexed_syntax(&[(0..5, HighlightGroup::Function)], 0..11);
    styles.search = &[(0, 5)];
    let line = render_indexed_line("hello world", &styles);
    assert_eq!(line.spans.len(), 2);
    assert_eq!(line.spans[0].content.as_ref(), "hello");
    assert_eq!(
        line.spans[0].style.bg,
        Some(crate::key_convert::convert_core_color(
            theme.get_ui_color(UiGroup::Search)
        ))
    );
}

#[test]
fn test_render_line_multibyte_chars() {
    let theme = Theme::default();
    let mut styles = plain_indexed_styles(&theme);
    // "aéb" - 'é' is 2 bytes in UTF-8. Highlight byte range 0..1 ("a" only).
    styles.syntax = resolve_indexed_syntax(&[(0..1, HighlightGroup::Keyword)], 0..4);
    let line = render_indexed_line("aéb", &styles);
    assert_eq!(line.spans.len(), 2);
    assert_eq!(line.spans[0].content.as_ref(), "a");
    assert_eq!(line.spans[1].content.as_ref(), "éb");
}

#[test]
fn test_render_line_diagnostic_underline() {
    let theme = Theme::default();
    let mut styles = plain_indexed_styles(&theme);
    styles.diagnostics = vec![RemappedDiagnostic::new(
        0..5,
        Some(lsp_types::DiagnosticSeverity::ERROR),
    )];
    let line = render_indexed_line("error here", &styles);
    assert!(line.spans[0]
        .style
        .add_modifier
        .contains(Modifier::UNDERLINED));
}

#[test]
fn a_diagnostic_underline_keeps_the_syntax_colour() {
    let theme = Theme::default();
    let keyword = Style::default().fg(Color::Magenta);
    let colored = diagnostic_underline_for(keyword, Color::Yellow, true);
    assert_eq!(colored.fg, Some(Color::Magenta));
    assert_eq!(colored.underline_color, Some(Color::Yellow));
    assert!(colored.add_modifier.contains(Modifier::UNDERLINED));
    // Without coloured underlines the severity can only show in the text.
    let fallback = diagnostic_underline_for(keyword, Color::Yellow, false);
    assert_eq!(fallback.fg, Some(Color::Yellow));
    assert_eq!(fallback.underline_color, None);

    // The render path asks the process-wide setting; say what this test
    // draws on instead of leaving it to the environment or to test order.
    crate::ui::set_underline_color_support(Some(true));
    let mut plain_styles = plain_indexed_styles(&theme);
    plain_styles.syntax = resolve_indexed_syntax(&[(0..5, HighlightGroup::Keyword)], 0..9);
    let plain = render_indexed_line("class Big", &plain_styles);

    let mut marked_styles = plain_indexed_styles(&theme);
    marked_styles.syntax = resolve_indexed_syntax(&[(0..5, HighlightGroup::Keyword)], 0..9);
    marked_styles.diagnostics = vec![RemappedDiagnostic::new(
        0..9,
        Some(lsp_types::DiagnosticSeverity::WARNING),
    )];
    let marked = render_indexed_line("class Big", &marked_styles);
    assert_eq!(plain.spans[0].style.fg, marked.spans[0].style.fg);
}

#[test]
fn underline_colour_is_used_only_where_the_terminal_is_known_to_have_it() {
    let detect = |vars: &[(&str, &str)]| {
        detect_underline_color(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        })
    };
    assert!(detect(&[("COLORTERM", "truecolor")]));
    assert!(detect(&[("TERM", "xterm-kitty")]));
    assert!(detect(&[("TERM", "xterm-ghostty")]));
    // Nothing says the terminal knows SGR 58: colour the text instead.
    assert!(!detect(&[("TERM", "xterm-256color")]));
    assert!(!detect(&[("TERM", "linux")]));
    assert!(!detect(&[]));
    assert!(!detect(&[
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "Apple_Terminal")
    ]));
    // GNU screen inherits COLORTERM from the terminal it runs in.
    assert!(!detect(&[("COLORTERM", "truecolor"), ("TERM", "screen")]));
    assert!(detect(&[
        ("COLORTERM", "truecolor"),
        ("TERM", "screen-256color"),
        ("TMUX", "/tmp/tmux-1000/default,1,0")
    ]));
    assert!(detect(&[("TERM", "foot-extra")]));
    assert!(!detect(&[("TERM", "barefoot")]));
    // The user's word beats detection, both ways.
    assert!(detect(&[
        ("TERM", "xterm-256color"),
        ("OVIM_UNDERLINE_COLOR", "1")
    ]));
    assert!(!detect(&[
        ("COLORTERM", "truecolor"),
        ("OVIM_UNDERLINE_COLOR", "0")
    ]));
}

#[test]
fn the_most_severe_overlapping_diagnostic_owns_the_underline() {
    crate::ui::set_underline_color_support(Some(true));
    let theme = Theme::default();
    let mut diags = vec![
        RemappedDiagnostic::new(0..5, Some(lsp_types::DiagnosticSeverity::HINT)),
        RemappedDiagnostic::new(0..5, Some(lsp_types::DiagnosticSeverity::ERROR)),
    ];
    sort_most_severe_first(&mut diags);
    let mut styles = plain_indexed_styles(&theme);
    styles.diagnostics = diags;
    let line = render_indexed_line("error here", &styles);
    assert_eq!(line.spans[0].style.underline_color, Some(Color::Red));
}

#[test]
fn test_render_line_most_specific_syntax_wins() {
    let theme = Theme::default();
    let mut styles = plain_indexed_styles(&theme);
    styles.syntax = resolve_indexed_syntax(
        &[
            (0..10, HighlightGroup::Variable),
            (2..4, HighlightGroup::Keyword),
        ],
        0..10,
    );
    let line = render_indexed_line("abcdefghij", &styles);
    assert_eq!(line.spans.len(), 3);
    assert_eq!(line.spans[0].content.as_ref(), "ab");
    assert_eq!(line.spans[1].content.as_ref(), "cd");
    assert_eq!(line.spans[2].content.as_ref(), "efghij");
}
