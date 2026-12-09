//! Editor buffer, layout, syntax-segment, markdown, and theme projections for GUI snapshots.

use super::diff;
use super::panels::{
    ai_chat, completion, debug_panel, file_tree, lsp_manager, picker, problem_list, prompt,
    run_console, search_replace, signature_help, test_panel,
};
use super::projected_workspace_path;
use super::types::*;
use crate::color::Color;
use crate::editor::Editor;
use crate::git::LineStatus;
use crate::mode::Mode;
use crate::syntax::{HighlightGroup, UiGroup};
use crate::unicode::GraphemeCol;
use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;

const SNAPSHOT_OVERSCAN: usize = 4;
const HORIZONTAL_OVERSCAN: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct GuiLayoutCacheKey {
    line_identity: usize,
    width: usize,
    tab_width: usize,
    inline: std::sync::Arc<[(usize, std::sync::Arc<str>)]>,
}

#[derive(Default)]
pub(super) struct GuiProjectionCache {
    layouts: std::collections::HashMap<
        GuiLayoutCacheKey,
        std::sync::Arc<ovim_core::line_layout::IndexedLineLayout>,
    >,
    used: std::collections::HashSet<GuiLayoutCacheKey>,
    diff_reviews: std::collections::HashMap<(u64, usize), diff::GuiDiffDocument>,
    used_diff_reviews: std::collections::HashSet<(u64, usize)>,
}

impl GuiProjectionCache {
    pub(super) fn begin_snapshot(&mut self) {
        self.used.clear();
        self.used_diff_reviews.clear();
    }

    pub(super) fn finish_snapshot(&mut self) {
        self.layouts.retain(|key, _| self.used.contains(key));
        self.diff_reviews
            .retain(|key, _| self.used_diff_reviews.contains(key));
    }

    fn diff_review(
        &mut self,
        editor: &Editor,
        buffer: &crate::buffer::Buffer,
    ) -> Option<diff::GuiDiffDocument> {
        let key = (buffer.id(), buffer.version());
        self.used_diff_reviews.insert(key);
        if let Some(review) = self.diff_reviews.get(&key) {
            return Some(review.clone());
        }
        let review =
            diff::GuiDiffDocument(std::sync::Arc::new(diff::project_diff(editor, buffer)?));
        self.diff_reviews.insert(key, review.clone());
        Some(review)
    }

    pub(super) fn layout(
        &mut self,
        line: std::sync::Arc<ovim_core::text_index::LineIndex>,
        width: usize,
        tab_width: usize,
        inline: std::sync::Arc<[(usize, std::sync::Arc<str>)]>,
    ) -> std::sync::Arc<ovim_core::line_layout::IndexedLineLayout> {
        let key = GuiLayoutCacheKey {
            line_identity: std::sync::Arc::as_ptr(&line) as usize,
            width,
            tab_width,
            inline: inline.clone(),
        };
        self.used.insert(key.clone());
        if let Some(layout) = self.layouts.get(&key) {
            return layout.clone();
        }
        let layout =
            std::sync::Arc::new(ovim_core::line_layout::IndexedLineLayout::with_inline_text(
                line, width, tab_width, inline,
            ));
        self.layouts.insert(key, layout.clone());
        layout
    }
}

fn project_markdown(editor: &Editor, buffer_id: u64) -> Option<GuiMarkdownDocument> {
    let document = editor.pseudocode_markdown(buffer_id)?;
    Some(GuiMarkdownDocument {
        text: document.text.clone(),
        view_lines: document.view_lines.clone(),
        highlights: document
            .highlights
            .iter()
            .map(|line| {
                line.iter()
                    .map(|(range, group)| GuiMarkdownHighlight {
                        start: range.start,
                        end: range.end,
                        token: syntax_name(*group).to_string(),
                    })
                    .collect()
            })
            .collect(),
    })
}

/// Project the editor into a bounded DOM-friendly view model.
pub fn snapshot(editor: &Editor, revision: u64) -> GuiSnapshot {
    snapshot_with_cache(editor, revision, &mut GuiProjectionCache::default())
}

pub(super) fn snapshot_with_cache(
    editor: &Editor,
    revision: u64,
    projection_cache: &mut GuiProjectionCache,
) -> GuiSnapshot {
    projection_cache.begin_snapshot();
    let buffer = editor.buffer();
    let cursor = buffer.cursor();
    let total_lines = buffer.line_count();
    let first_line = editor.scroll_offset().min(total_lines.saturating_sub(1));
    let visible = editor.viewport_height().max(1) + SNAPSHOT_OVERSCAN;
    let tab_width = editor.indent_options().tab_width.max(1);
    let wrap_width = editor
        .options
        .wrap
        .then(|| editor.wrap_map().map(|map| map.wrap_width()))
        .flatten();
    let active_window_width = editor
        .window_manager()
        .and_then(|manager| manager.get_window(manager.focused_window_index()))
        .map(|window| window.width())
        .unwrap_or(120);
    let text_view_width = crate::frontend::compute_text_width(editor, active_window_width).max(1);
    let lines = project_lines(
        editor,
        buffer,
        cursor.line(),
        cursor.col().0,
        first_line,
        editor.scroll_subrow(),
        visible,
        true,
        tab_width,
        wrap_width,
        editor.wrap_map(),
        projection_cache,
        editor.horizontal_offset(),
        text_view_width,
    );

    let file_path = buffer.file_path().map(str::to_string);
    let file_name = file_path
        .as_deref()
        .and_then(|path| Path::new(path).file_name())
        .and_then(|name| name.to_str())
        .or_else(|| buffer.display_name())
        .unwrap_or("Untitled")
        .to_string();
    let workspace_path =
        projected_workspace_path(editor).map(|path| path.to_string_lossy().into_owned());
    let project_name = workspace_path
        .as_deref()
        .and_then(|path| Path::new(path).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("ovim")
        .to_string();
    let language = file_path
        .as_deref()
        .and_then(|path| editor.language_id_for_path(path))
        .unwrap_or_else(|| "plain text".to_string());
    let (errors, warnings, information, hints) = editor.cached_diagnostic_count();
    let (added, modified, removed) = buffer.git_status().change_counts();
    let cursor_display_column = display_column(buffer, cursor.line(), cursor.col().0, tab_width);
    let (layout, panes) = project_panes(
        editor,
        &file_name,
        &lines,
        first_line,
        cursor_display_column,
        tab_width,
        projection_cache,
    );

    let snapshot = GuiSnapshot {
        revision,
        mode: editor.mode().display_name().to_string(),
        dashboard: editor.should_show_dashboard(),
        file_path,
        file_name,
        workspace_path,
        project_name,
        language,
        encoding: buffer.encoding().display_name().to_string(),
        line_ending: buffer.line_ending().display_name().to_string(),
        modified: buffer.is_modified(),
        has_unsaved_changes: editor.any_buffer_modified(),
        buffer_revision: buffer.version(),
        read_only: buffer.is_read_only(),
        selection_text: editor.visual_selection_text(),
        cursor: GuiCursor {
            line: cursor.line(),
            column: cursor.col().0,
            display_column: cursor_display_column,
        },
        horizontal_offset: editor.horizontal_offset(),
        wrap: editor.options.wrap,
        tab_width,
        expand_tab: editor.indent_options().expand_tab,
        first_line,
        total_lines,
        lines,
        layout,
        panes,
        tabs: (0..editor.tab_count())
            .map(|index| {
                let active = index == editor.current_tab_index();
                let modified = if active {
                    buffer.is_modified()
                } else {
                    editor
                        .tab_page_manager()
                        .tab(index)
                        .and_then(|tab| tab.buffer_id())
                        .and_then(|id| editor.get_buffer_by_id(id))
                        .is_some_and(|buffer| buffer.is_modified())
                };
                GuiTab {
                    id: editor
                        .tab_page_manager()
                        .tab(index)
                        .map_or(0, ovim_core::editor::TabPage::id),
                    index,
                    title: editor.get_tab_title(index),
                    active,
                    modified,
                }
            })
            .collect(),
        git_branch: editor.git_branch().map(str::to_string),
        recording: editor.is_recording_macro().then(|| {
            editor
                .recording_register()
                .map(String::from)
                .unwrap_or_default()
        }),
        symbol_breadcrumbs: editor
            .breadcrumbs()
            .into_iter()
            .map(|item| GuiBreadcrumb {
                name: item.name,
                kind: item.kind,
            })
            .collect(),
        git_changes: GuiGitChanges {
            added,
            modified,
            removed,
        },
        diagnostics: GuiDiagnostics {
            errors,
            warnings,
            information,
            hints,
        },
        lsp_status: editor.lsp_status().to_string(),
        status_message: editor.status_message().to_string(),
        prompt: prompt(editor),
        picker: picker(editor),
        completion: completion(editor),
        hover: editor.hover_info().map(|content| {
            let position = editor.hover_position();
            GuiHover {
                content: content.to_string(),
                line: position.map(|position| position.0),
                display_column: position
                    .map(|(line, column)| display_column(buffer, line, column, tab_width)),
            }
        }),
        signature_help: signature_help(editor, buffer, tab_width),
        file_tree: file_tree(editor),
        ai_chat: ai_chat(editor),
        test_panel: test_panel(editor),
        problems: problem_list(editor),
        search_replace: search_replace(editor),
        lsp_manager: lsp_manager(editor),
        debug: debug_panel(editor),
        run_console: run_console(editor),
        theme: theme(editor),
        should_quit: editor.should_quit(),
    };
    projection_cache.finish_snapshot();
    snapshot
}

pub(super) fn display_column(
    buffer: &crate::buffer::Buffer,
    line: usize,
    grapheme_column: usize,
    tab_width: usize,
) -> usize {
    let index = buffer.line_index(line);
    let char_column = index.grapheme_to_char(GraphemeCol(grapheme_column));
    index.char_to_display(char_column.0, tab_width)
}

fn diff_line_kind(text: &str) -> &'static str {
    if text.starts_with("@@") {
        "hunk"
    } else if text.starts_with('+') && !text.starts_with("+++") {
        "added"
    } else if text.starts_with('-') && !text.starts_with("---") {
        "removed"
    } else if text.starts_with("diff --git")
        || text.starts_with("index ")
        || text.starts_with("---")
        || text.starts_with("+++")
        || text.starts_with("comparison:")
        || text.starts_with("file:")
    {
        "header"
    } else {
        "context"
    }
}

fn project_lines(
    editor: &Editor,
    buffer: &crate::buffer::Buffer,
    cursor_line: usize,
    cursor_column: usize,
    first_line: usize,
    scroll_subrow: usize,
    visible: usize,
    focused: bool,
    tab_width: usize,
    wrap_width: Option<usize>,
    wrap_map: Option<&crate::editor::WrapMap>,
    projection_cache: &mut GuiProjectionCache,
    horizontal_offset: usize,
    text_view_width: usize,
) -> Vec<GuiLine> {
    let attached_selection = editor
        .ai_chat_pending_code_attachment()
        .filter(|attachment| editor.mode() == Mode::AiChat && attachment.buffer_id == buffer.id())
        .map(|attachment| {
            (
                (attachment.start_line, 0),
                (attachment.end_line, usize::MAX),
            )
        });
    // Projected once for the frame. A line is marked for the diagnostics that
    // start on it, so a warning on a whole class marks one line of the gutter
    // and the overview ruler, not every line of the class.
    let diagnostics = focused.then(|| editor.project_diagnostics());
    // The untouched placeholder of an expanded snippet is drawn as a selection
    // (typing replaces it), like the terminal does (OV-00469).
    let placeholder_selection = editor
        .snippet_placeholder_highlight()
        .filter(|_| editor.visual_selection().is_none())
        .map(|(line, start, end)| ((line, start), (line, end.saturating_sub(1).max(start))));
    let selection = focused
        .then(|| {
            editor
                .visual_selection()
                .or(attached_selection)
                .or(placeholder_selection)
        })
        .flatten();
    let selection_mode = if editor.visual_selection().is_some() {
        editor.mode()
    } else if editor
        .ai_chat_pending_code_attachment()
        .is_some_and(|attachment| attachment.linewise)
    {
        Mode::VisualLine
    } else {
        Mode::Visual
    };
    let highlights = focused.then(|| editor.current_search()).flatten();
    let projected_decorations = if focused {
        editor
            .decorations
            .project_all(buffer.rope(), buffer.edit_log())
    } else {
        Default::default()
    };
    let mut projected = Vec::with_capacity(visible);

    'lines: for line_index in first_line..buffer.line_count() {
        // Lines inside a closed fold are not shown.
        if buffer.is_line_folded(line_index) {
            continue;
        }
        let indexed_line = buffer.line_index(line_index);
        let line_start = buffer.rope().line_to_char(line_index);
        let inline_text: std::sync::Arc<[(usize, std::sync::Arc<str>)]> = projected_decorations
            .for_line(line_index)
            .iter()
            .filter_map(|decoration| match decoration.placement {
                ovim_core::editor::decoration::DecorationPlacement::Inline { char_offset } => {
                    Some((
                        char_offset.saturating_sub(line_start),
                        std::sync::Arc::<str>::from(decoration.text.as_str()),
                    ))
                }
                ovim_core::editor::decoration::DecorationPlacement::EndOfLine { .. } => None,
            })
            .collect::<Vec<_>>()
            .into();
        let eol_display = indexed_line.display_width(tab_width)
            + inline_text
                .iter()
                .filter(|(anchor, _)| *anchor < indexed_line.len_chars())
                .map(|(_, text)| {
                    text.graphemes(true)
                        .map(crate::display::grapheme_display_width)
                        .sum::<usize>()
                })
                .sum::<usize>();
        let search_matches = highlights
            .map(|search| search.find_all_in_index(&indexed_line))
            .unwrap_or_default();
        let diagnostic = diagnostics
            .as_ref()
            .and_then(|diagnostics| diagnostics.line_severity(line_index))
            .map(|severity| match severity {
                lsp_types::DiagnosticSeverity::WARNING => "warning",
                lsp_types::DiagnosticSeverity::INFORMATION => "information",
                lsp_types::DiagnosticSeverity::HINT => "hint",
                _ => "error",
            })
            .map(str::to_string);

        let display_window = wrap_width.is_none().then(|| {
            (
                horizontal_offset.saturating_sub(HORIZONTAL_OVERSCAN),
                horizontal_offset
                    .saturating_add(text_view_width)
                    .saturating_add(HORIZONTAL_OVERSCAN),
            )
        });
        let remaining = visible.saturating_sub(projected.len());
        let visual_rows = if let Some(width) = wrap_width {
            let cached_layout = wrap_map
                .and_then(|map| map.line_layout(line_index))
                .filter(|layout| std::sync::Arc::ptr_eq(layout.line(), &indexed_line))
                .cloned();
            let layout = cached_layout.unwrap_or_else(|| {
                projection_cache.layout(indexed_line.clone(), width, tab_width, inline_text.clone())
            });
            let skip = if line_index == first_line {
                scroll_subrow.min(layout.row_count().saturating_sub(1))
            } else {
                0
            };
            let mut rows = layout
                .row_fragments(skip..skip.saturating_add(remaining))
                .into_iter()
                .map(|row| {
                    let byte_range = fragment_source_byte_range(&row.fragments);
                    let char_range = fragment_source_char_range(&row.fragments);
                    let syntax = buffer.highlights_in_byte_range(line_index, byte_range);
                    let visible_matches = matches_in_char_range(&search_matches, char_range);
                    let segments = gui_segments_from_layout(
                        &row.fragments,
                        line_index,
                        cursor_line,
                        cursor_column,
                        selection_mode,
                        selection,
                        &syntax,
                        visible_matches,
                    );
                    (row.index, row.display_start, segments)
                })
                .collect::<Vec<_>>();
            if line_index == cursor_line && cursor_column >= indexed_line.grapheme_count() {
                let position = layout.position_for_char(indexed_line.len_chars());
                if position.row >= skip && position.row < skip.saturating_add(remaining) {
                    let cursor = GuiSegment {
                        text: " ".to_string(),
                        cells: 1,
                        token: None,
                        cursor: true,
                        selected: false,
                        search_match: false,
                    };
                    if let Some((_, _, segments)) =
                        rows.iter_mut().find(|(row, _, _)| *row == position.row)
                    {
                        segments.push(cursor);
                    } else if rows.len() < remaining {
                        let display_start = layout
                            .display_range_for_row(layout.row_count().saturating_sub(1))
                            .map(|range| range.end)
                            .unwrap_or(0);
                        rows.push((position.row, display_start, vec![cursor]));
                    }
                }
            }
            rows
        } else {
            let (start, end) = display_window.unwrap_or((0, usize::MAX));
            let fragments = if inline_text.is_empty() {
                ovim_core::line_layout::source_fragments_for_display_range(
                    &indexed_line,
                    tab_width,
                    start..end,
                )
            } else {
                projection_cache
                    .layout(
                        indexed_line.clone(),
                        text_view_width,
                        tab_width,
                        inline_text.clone(),
                    )
                    .fragments_for_display_range(start..end)
            };
            let display_start = fragments
                .first()
                .map(|fragment| fragment.display_start)
                .unwrap_or(start);
            let byte_range = fragment_source_byte_range(&fragments);
            let char_range = fragment_source_char_range(&fragments);
            let syntax = buffer.highlights_in_byte_range(line_index, byte_range);
            let visible_matches = matches_in_char_range(&search_matches, char_range);
            let segments = gui_segments_from_layout(
                &fragments,
                line_index,
                cursor_line,
                cursor_column,
                selection_mode,
                selection,
                &syntax,
                visible_matches,
            );
            let mut segments = segments;
            if line_index == cursor_line
                && cursor_column >= indexed_line.grapheme_count()
                && eol_display >= start
                && eol_display < end
            {
                segments.push(GuiSegment {
                    text: " ".to_string(),
                    cells: 1,
                    token: None,
                    cursor: true,
                    selected: false,
                    search_match: false,
                });
            }
            vec![(0, display_start, segments)]
        };
        let breakpoint = buffer
            .file_path()
            .map(std::path::Path::new)
            .and_then(|path| editor.breakpoint_marker_in(path, line_index as u64 + 1))
            .map(|marker| {
                match marker {
                    ovim_core::editor::BreakpointMarker::Enabled => "enabled",
                    ovim_core::editor::BreakpointMarker::Conditional => "conditional",
                    ovim_core::editor::BreakpointMarker::Disabled => "disabled",
                }
                .to_string()
            });
        let executing = buffer
            .file_path()
            .map(std::path::Path::new)
            .zip(editor.execution_position())
            .is_some_and(|(path, (file, line))| {
                ovim_core::dap::same_debug_path(file, path) && line == line_index as u64 + 1
            });
        let eol_decorations: Vec<GuiEolDecoration> = if focused {
            use ovim_core::color::Color as CoreColor;
            use ovim_core::editor::decoration::{DecorationPlacement, DecorationSource};
            projected_decorations
                .for_line(line_index)
                .iter()
                .filter_map(|dec| {
                    if !matches!(dec.placement, DecorationPlacement::EndOfLine { .. }) {
                        return None;
                    }
                    match dec.source {
                        DecorationSource::DebugValue => {
                            let text = dec
                                .text
                                .trim_start()
                                .strip_prefix("//")
                                .map(str::trim)
                                .unwrap_or_else(|| dec.text.trim())
                                .to_string();
                            (!text.is_empty()).then(|| GuiEolDecoration {
                                text,
                                kind: "debugValue".to_string(),
                            })
                        }
                        DecorationSource::TestResult => {
                            let text = dec.text.trim().to_string();
                            let kind = match dec.style.fg {
                                Some(CoreColor::Green) => "testPass",
                                Some(CoreColor::Red) => "testFail",
                                _ => "testResult",
                            };
                            (!text.is_empty()).then(|| GuiEolDecoration {
                                text,
                                kind: kind.to_string(),
                            })
                        }
                        _ => None,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let git = buffer
            .git_status()
            .get_line_status(line_index)
            .map(|status| match status {
                LineStatus::Added => "added",
                LineStatus::Modified => "modified",
                LineStatus::Removed => "removed",
            })
            .map(str::to_string);

        let diff = buffer
            .display_name()
            .filter(|name| name.starts_with("Diff · "))
            .map(|_| {
                let prefix = indexed_line.slice_chars(0..indexed_line.len_chars().min(64));
                diff_line_kind(&prefix).to_string()
            });
        for (visual_index, display_start, mut segments) in visual_rows {
            let continuation = visual_index > 0;
            if segments.is_empty() {
                // An empty line has no cell of its own, so its placeholder
                // carries the selection (vim highlights the line break).
                segments.push(GuiSegment {
                    text: " ".to_string(),
                    cells: 1,
                    token: None,
                    cursor: line_index == cursor_line && cursor_column == 0,
                    selected: !continuation
                        && selection
                            .is_some_and(|range| selected_at(line_index, 0, selection_mode, range)),
                    search_match: false,
                });
            }
            projected.push(GuiLine {
                number: line_index + 1,
                continuation,
                display_start,
                current: cursor_line == line_index,
                segments,
                eol_decorations: if !continuation {
                    eol_decorations.clone()
                } else {
                    Vec::new()
                },
                code_lenses: if focused && !continuation {
                    editor
                        .code_lens_actions(line_index)
                        .into_iter()
                        .map(|action| GuiCodeLens {
                            index: action.index,
                            generation: editor.code_lens_generation(),
                            title: action.title,
                            mode: match action.mode {
                                ovim_core::launch::LaunchMode::Run => "run",
                                ovim_core::launch::LaunchMode::Debug => "debug",
                            }
                            .into(),
                            file_path: buffer.file_path().unwrap_or_default().into(),
                            version: buffer.version(),
                        })
                        .collect()
                } else {
                    Vec::new()
                },
                git: (!continuation).then(|| git.clone()).flatten(),
                diagnostic: (!continuation).then(|| diagnostic.clone()).flatten(),
                diff: (!continuation).then(|| diff.clone()).flatten(),
                breakpoint: (!continuation).then(|| breakpoint.clone()).flatten(),
                executing: !continuation && executing,
                folded: (!continuation)
                    .then(|| buffer.fold_manager().folded_line_count_at(line_index))
                    .flatten(),
                fold: (!continuation)
                    .then(|| {
                        buffer
                            .fold_manager()
                            .gutter_chain(line_index)
                            .last()
                            .and_then(|mark| match mark {
                                ovim_core::fold::FoldGutterMark::OpenStart => Some("open"),
                                ovim_core::fold::FoldGutterMark::ClosedStart => Some("closed"),
                                ovim_core::fold::FoldGutterMark::Inside => Some("inside"),
                                ovim_core::fold::FoldGutterMark::Blank => None,
                            })
                            .map(str::to_string)
                    })
                    .flatten()
                    .filter(|_| editor.options.foldcolumn > 0),
            });
            if projected.len() >= visible {
                break 'lines;
            }
        }
    }
    projected
}

fn project_panes(
    editor: &Editor,
    active_file_name: &str,
    active_lines: &[GuiLine],
    active_first_line: usize,
    active_display_column: usize,
    tab_width: usize,
    projection_cache: &mut GuiProjectionCache,
) -> (GuiLayoutNode, Vec<GuiPane>) {
    let Some(manager) = editor.window_manager() else {
        let cursor = editor.buffer().cursor();
        return (
            GuiLayoutNode::Pane { pane: 0 },
            vec![GuiPane {
                index: 0,
                buffer_id: editor.buffer().id(),
                focused: true,
                file_name: active_file_name.to_string(),
                modified: editor.buffer().is_modified(),
                cursor: GuiCursor {
                    line: cursor.line(),
                    column: cursor.col().0,
                    display_column: active_display_column,
                },
                first_line: active_first_line,
                scroll_subrow: editor.scroll_subrow(),
                horizontal_offset: editor.horizontal_offset(),
                total_lines: editor.buffer().line_count(),
                lines: active_lines.to_vec(),
                markdown: project_markdown(editor, editor.buffer().id()),
                diff_review: projection_cache.diff_review(editor, editor.buffer()),
            }],
        );
    };

    let mut pane_index = 0;
    let layout = project_layout(manager.root(), &mut pane_index);
    let focused_index = manager.focused_window_index();
    let panes = (0..manager.window_count())
        .filter_map(|index| {
            let window = manager.get_window(index)?;
            let focused = index == focused_index;
            // Every window views the editor's current buffer, as in the
            // terminal UI. Focusing a window keeps the current buffer, so
            // `Window::buffer_id` does not say what the pane shows.
            let buffer = editor.buffer();
            let cursor = if focused {
                editor.buffer().cursor()
            } else {
                window.cursor()
            };
            let first_line = if focused {
                active_first_line
            } else {
                window
                    .scroll_offset()
                    .min(buffer.line_count().saturating_sub(1))
            };
            let lines = if focused {
                active_lines.to_vec()
            } else {
                project_lines(
                    editor,
                    buffer,
                    cursor.line(),
                    cursor.col().0,
                    first_line,
                    window.scroll_subrow(),
                    window.height() as usize + SNAPSHOT_OVERSCAN,
                    false,
                    tab_width,
                    editor.options.wrap.then(|| {
                        crate::frontend::compute_text_width(editor, window.width()).max(1)
                    }),
                    window.wrap_map(),
                    projection_cache,
                    window.horizontal_offset(),
                    crate::frontend::compute_text_width(editor, window.width()).max(1),
                )
            };
            let cursor_line_index = buffer.line_index(cursor.line());
            let char_column = cursor_line_index.grapheme_to_char(cursor.col());
            let display_column = if focused {
                active_display_column
            } else {
                cursor_line_index.char_to_display(char_column.0, tab_width)
            };
            let file_name = buffer
                .file_path()
                .and_then(|path| Path::new(path).file_name())
                .and_then(|name| name.to_str())
                .or_else(|| buffer.display_name())
                .unwrap_or("Untitled")
                .to_string();

            Some(GuiPane {
                index,
                buffer_id: buffer.id(),
                focused,
                file_name,
                modified: buffer.is_modified(),
                cursor: GuiCursor {
                    line: cursor.line(),
                    column: cursor.col().0,
                    display_column,
                },
                first_line,
                scroll_subrow: window.scroll_subrow(),
                horizontal_offset: window.horizontal_offset(),
                total_lines: buffer.line_count(),
                lines,
                markdown: project_markdown(editor, buffer.id()),
                diff_review: projection_cache.diff_review(editor, buffer),
            })
        })
        .collect();
    (layout, panes)
}

fn project_layout(node: &crate::editor::WindowNode, pane: &mut usize) -> GuiLayoutNode {
    match node {
        crate::editor::WindowNode::Leaf(_) => {
            let index = *pane;
            *pane += 1;
            GuiLayoutNode::Pane { pane: index }
        }
        crate::editor::WindowNode::Split {
            direction,
            ratio,
            first,
            second,
        } => GuiLayoutNode::Split {
            direction: match direction {
                crate::editor::SplitDirection::Horizontal => "horizontal",
                crate::editor::SplitDirection::Vertical => "vertical",
            }
            .to_string(),
            ratio: *ratio,
            first: Box::new(project_layout(first, pane)),
            second: Box::new(project_layout(second, pane)),
        },
    }
}

fn fragment_source_byte_range(
    fragments: &[ovim_core::line_layout::LayoutFragment],
) -> std::ops::Range<usize> {
    fragment_source_range(fragments, |source| source.bytes.clone())
}

fn fragment_source_char_range(
    fragments: &[ovim_core::line_layout::LayoutFragment],
) -> std::ops::Range<usize> {
    fragment_source_range(fragments, |source| source.chars.clone())
}

fn fragment_source_range(
    fragments: &[ovim_core::line_layout::LayoutFragment],
    range: impl Fn(&ovim_core::line_layout::SourceSpan) -> std::ops::Range<usize>,
) -> std::ops::Range<usize> {
    let mut start = usize::MAX;
    let mut end = 0;
    for source in fragments
        .iter()
        .filter_map(|fragment| fragment.source.as_ref())
    {
        let source = range(source);
        start = start.min(source.start);
        end = end.max(source.end);
    }
    if start == usize::MAX {
        0..0
    } else {
        start..end
    }
}

fn matches_in_char_range(
    matches: &[(usize, usize)],
    range: std::ops::Range<usize>,
) -> &[(usize, usize)] {
    if range.start >= range.end {
        return &[];
    }
    let start = matches.partition_point(|&(_, end)| end <= range.start);
    let count = matches[start..].partition_point(|&(match_start, _)| match_start < range.end);
    &matches[start..start + count]
}

#[allow(clippy::too_many_arguments)]
fn gui_segments_from_layout(
    fragments: &[ovim_core::line_layout::LayoutFragment],
    line: usize,
    cursor_line: usize,
    cursor_column: usize,
    mode: Mode,
    selection: Option<((usize, usize), (usize, usize))>,
    highlights: &[(std::ops::Range<usize>, HighlightGroup)],
    search_matches: &[(usize, usize)],
) -> Vec<GuiSegment> {
    use ovim_core::line_layout::LayoutFragmentKind;

    let mut segments = Vec::new();
    let mut highlight_sweep = LastRangeSweep::new(highlights);
    let mut search_sweep = AnyRangeSweep::new(search_matches);

    for fragment in fragments {
        if matches!(fragment.kind, LayoutFragmentKind::Padding) {
            continue;
        }
        if matches!(fragment.kind, LayoutFragmentKind::InlineDecoration { .. }) {
            if !fragment.text.is_empty() {
                segments.push(GuiSegment {
                    text: fragment.text.clone(),
                    cells: fragment.cells,
                    token: None,
                    cursor: false,
                    selected: false,
                    search_match: false,
                });
            }
            continue;
        }
        let Some(source) = fragment.source.as_ref() else {
            continue;
        };

        match fragment.kind {
            LayoutFragmentKind::Text => {
                let mut char_offset = 0usize;
                for (grapheme_offset, (byte_offset, grapheme)) in
                    fragment.text.grapheme_indices(true).enumerate()
                {
                    let byte = source.bytes.start + byte_offset;
                    let char_column = source.chars.start + char_offset;
                    let grapheme_column = source.graphemes.start + grapheme_offset;
                    segments.push(GuiSegment {
                        text: grapheme.to_string(),
                        cells: crate::display::grapheme_display_width(grapheme),
                        token: highlight_sweep
                            .value_at(byte)
                            .map(|group| syntax_name(*group).to_string()),
                        cursor: line == cursor_line && grapheme_column == cursor_column,
                        selected: selection
                            .is_some_and(|range| selected_at(line, grapheme_column, mode, range)),
                        search_match: search_sweep.contains(char_column),
                    });
                    char_offset += grapheme.chars().count();
                }
            }
            LayoutFragmentKind::Tab | LayoutFragmentKind::Control => {
                let grapheme_column = source.graphemes.start;
                let char_column = source.chars.start;
                segments.push(GuiSegment {
                    text: fragment.text.clone(),
                    cells: fragment.cells,
                    token: highlight_sweep
                        .value_at(source.bytes.start)
                        .map(|group| syntax_name(*group).to_string()),
                    cursor: line == cursor_line && grapheme_column == cursor_column,
                    selected: selection
                        .is_some_and(|range| selected_at(line, grapheme_column, mode, range)),
                    search_match: search_sweep.contains(char_column),
                });
            }
            LayoutFragmentKind::InlineDecoration { .. } | LayoutFragmentKind::Padding => {}
        }
    }
    coalesce_segments(segments)
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(super) fn segments_for_line(
    text: &str,
    line: usize,
    cursor_line: usize,
    cursor_column: usize,
    mode: Mode,
    selection: Option<((usize, usize), (usize, usize))>,
    highlights: &[(std::ops::Range<usize>, HighlightGroup)],
    search_matches: &[(usize, usize)],
    tab_width: usize,
    display_window: Option<(usize, usize)>,
) -> (usize, Vec<GuiSegment>) {
    let mut segments: Vec<GuiSegment> = Vec::new();
    let mut display_column = 0usize;
    let mut char_column = 0usize;
    let mut grapheme_count = 0usize;
    let mut first_display_column = None;
    let mut highlight_sweep = LastRangeSweep::new(highlights);
    let mut search_sweep = AnyRangeSweep::new(search_matches);
    let mut reached_line_end = true;

    for (column, (byte, grapheme)) in text.grapheme_indices(true).enumerate() {
        if display_window.is_some_and(|(_, end)| display_column >= end) {
            reached_line_end = false;
            break;
        }

        let token = highlight_sweep
            .value_at(byte)
            .map(|group| syntax_name(*group));
        let cursor = line == cursor_line && column == cursor_column;
        let selected = selection.is_some_and(|range| selected_at(line, column, mode, range));
        let search_match = search_sweep.contains(char_column);
        let control = if grapheme.chars().count() == 1 {
            grapheme
                .chars()
                .next()
                .and_then(crate::display::control_char_caret)
        } else {
            None
        };
        let cells = if grapheme == "\t" {
            tab_width - (display_column % tab_width)
        } else if control.is_some() {
            2
        } else {
            crate::display::grapheme_display_width(grapheme)
        };

        let segment_end = display_column.saturating_add(cells);
        let visible =
            display_window.is_none_or(|(start, end)| segment_end > start && display_column < end);
        if visible {
            let rendered = if grapheme == "\t" {
                " ".repeat(cells)
            } else if let Some(caret) = control {
                caret.into_iter().collect()
            } else {
                grapheme.to_string()
            };
            first_display_column.get_or_insert(display_column);
            segments.push(GuiSegment {
                text: rendered,
                cells,
                token: token.map(str::to_string),
                cursor,
                selected,
                search_match,
            });
        }
        display_column += cells;
        char_column += grapheme.chars().count();
        grapheme_count = column + 1;
    }

    if reached_line_end && line == cursor_line && cursor_column >= grapheme_count {
        let visible = display_window.is_none_or(|(start, end)| {
            display_column.saturating_add(1) > start && display_column < end
        });
        if visible {
            first_display_column.get_or_insert(display_column);
        }
        if visible {
            segments.push(GuiSegment {
                text: " ".to_string(),
                cells: 1,
                token: None,
                cursor: true,
                selected: false,
                search_match: false,
            });
        }
    }
    if segments.is_empty() {
        let start = display_window.map_or(0, |(start, _)| start);
        first_display_column = Some(start);
        segments.push(GuiSegment {
            text: " ".to_string(),
            cells: 1,
            token: None,
            cursor: line == cursor_line,
            selected: false,
            search_match: false,
        });
    }
    (first_display_column.unwrap_or(0), segments)
}

/// Monotonic interval lookup that preserves the previous "last range wins"
/// rule for overlapping syntax highlights. Input order is the precedence
/// order; ranges do not need to be sorted by start.
struct LastRangeSweep<'a, T> {
    ranges: &'a [(std::ops::Range<usize>, T)],
    starts: Vec<usize>,
    next: usize,
    active: std::collections::BinaryHeap<usize>,
}

impl<'a, T> LastRangeSweep<'a, T> {
    fn new(ranges: &'a [(std::ops::Range<usize>, T)]) -> Self {
        let mut starts: Vec<usize> = (0..ranges.len()).collect();
        starts.sort_by_key(|&index| (ranges[index].0.start, index));
        Self {
            ranges,
            starts,
            next: 0,
            active: std::collections::BinaryHeap::new(),
        }
    }

    fn value_at(&mut self, position: usize) -> Option<&'a T> {
        while self.next < self.starts.len() {
            let index = self.starts[self.next];
            let range = &self.ranges[index].0;
            if range.start > position {
                break;
            }
            self.next += 1;
            if range.start < range.end {
                self.active.push(index);
            }
        }

        while let Some(&index) = self.active.peek() {
            if position < self.ranges[index].0.end {
                return Some(&self.ranges[index].1);
            }
            self.active.pop();
        }
        None
    }
}

/// Monotonic union lookup for search-match intervals.
struct AnyRangeSweep {
    ranges: Vec<(usize, usize)>,
    next: usize,
    active_ends: std::collections::BinaryHeap<usize>,
}

impl AnyRangeSweep {
    fn new(ranges: &[(usize, usize)]) -> Self {
        let mut ranges = ranges.to_vec();
        ranges.sort_unstable_by_key(|&(start, end)| (start, end));
        Self {
            ranges,
            next: 0,
            active_ends: std::collections::BinaryHeap::new(),
        }
    }

    fn contains(&mut self, position: usize) -> bool {
        while self.next < self.ranges.len() && self.ranges[self.next].0 <= position {
            let (start, end) = self.ranges[self.next];
            self.next += 1;
            if start < end {
                self.active_ends.push(end);
            }
        }
        while self.active_ends.peek().is_some_and(|&end| end <= position) {
            self.active_ends.pop();
        }
        !self.active_ends.is_empty()
    }
}

#[cfg(test)]
pub(super) fn split_visual_rows(
    segments: Vec<GuiSegment>,
    wrap_width: Option<usize>,
) -> Vec<(usize, Vec<GuiSegment>)> {
    let Some(width) = wrap_width.map(|width| width.max(1)) else {
        return vec![(0, coalesce_segments(segments))];
    };

    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut row_cells = 0usize;
    let mut flat_column = 0usize;
    let mut row_start = 0usize;

    for segment in segments {
        // Tabs are expanded to spaces by `segments_for_line`. Split those
        // cells independently because a tab may cross a wrap boundary.
        let pieces = if segment.cells > 1
            && segment.text.chars().count() == segment.cells
            && segment.text.chars().all(|ch| ch == ' ')
        {
            (0..segment.cells)
                .map(|_| GuiSegment {
                    text: " ".to_string(),
                    cells: 1,
                    token: segment.token.clone(),
                    cursor: segment.cursor,
                    selected: segment.selected,
                    search_match: segment.search_match,
                })
                .collect::<Vec<_>>()
        } else {
            vec![segment]
        };

        for piece in pieces {
            if !row.is_empty() && row_cells + piece.cells > width {
                rows.push((row_start, coalesce_segments(std::mem::take(&mut row))));
                row_start = flat_column;
                row_cells = 0;
            }
            row_cells += piece.cells;
            flat_column += piece.cells;
            row.push(piece);
        }
    }

    if !row.is_empty() {
        rows.push((row_start, coalesce_segments(row)));
    }
    if rows.is_empty() {
        rows.push((0, Vec::new()));
    }
    rows
}

/// A single grapheme that occupies more than one cell (CJK, emoji). The
/// frontend sizes every segment to `cells * cell_width`, so a wide glyph merged
/// into a run of narrow ones would drift off the cell grid whenever the font's
/// real advance differs from two cells. Keeping each wide grapheme in its own
/// segment pins every following glyph back onto the grid.
fn is_wide_grapheme(segment: &GuiSegment) -> bool {
    segment.cells >= 2 && segment.text.graphemes(true).count() == 1
}

pub(super) fn coalesce_segments(segments: Vec<GuiSegment>) -> Vec<GuiSegment> {
    let mut merged: Vec<GuiSegment> = Vec::with_capacity(segments.len());
    for segment in segments {
        if let Some(previous) = merged.last_mut()
            && !is_wide_grapheme(previous)
            && !is_wide_grapheme(&segment)
            && previous.token == segment.token
            && previous.selected == segment.selected
            && previous.search_match == segment.search_match
            && !previous.cursor
            && !segment.cursor
        {
            previous.text.push_str(&segment.text);
            previous.cells += segment.cells;
        } else {
            merged.push(segment);
        }
    }
    merged
}

fn selected_at(
    line: usize,
    column: usize,
    mode: Mode,
    ((start_line, start_col), (end_line, end_col)): ((usize, usize), (usize, usize)),
) -> bool {
    if line < start_line || line > end_line {
        return false;
    }
    match mode {
        Mode::VisualLine => true,
        Mode::VisualBlock => column >= start_col && column <= end_col,
        _ if start_line == end_line => column >= start_col && column <= end_col,
        _ if line == start_line => column >= start_col,
        _ if line == end_line => column <= end_col,
        _ => true,
    }
}

fn theme(editor: &Editor) -> GuiTheme {
    let fallback = crate::syntax::ColorScheme::default_dark();
    let scheme = editor.get_color_scheme().unwrap_or(&fallback);
    let syntax_groups = [
        HighlightGroup::Keyword,
        HighlightGroup::Function,
        HighlightGroup::Type,
        HighlightGroup::TypeBuiltin,
        HighlightGroup::String,
        HighlightGroup::Number,
        HighlightGroup::Comment,
        HighlightGroup::Operator,
        HighlightGroup::Variable,
        HighlightGroup::VariableBuiltin,
        HighlightGroup::Macro,
        HighlightGroup::Constant,
        HighlightGroup::Property,
        HighlightGroup::Parameter,
        HighlightGroup::Label,
        HighlightGroup::Punctuation,
        HighlightGroup::PunctuationDelimiter,
        HighlightGroup::Tag,
        HighlightGroup::Constructor,
        HighlightGroup::MarkupItalic,
        HighlightGroup::MarkupBold,
        HighlightGroup::MarkupHeading,
        HighlightGroup::MarkupRaw,
        HighlightGroup::SpecialKey,
        HighlightGroup::Other,
    ];
    let syntax = syntax_groups
        .into_iter()
        .map(|group| {
            (
                syntax_name(group).to_string(),
                color_css(scheme.get_syntax_color(group)),
            )
        })
        .collect();

    GuiTheme {
        name: scheme.name.clone(),
        background: color_css(scheme.get_ui_color(UiGroup::Background)),
        foreground: color_css(scheme.get_ui_color(UiGroup::Foreground)),
        surface: color_css(scheme.get_ui_color(UiGroup::MenuBackground)),
        surface_selected: color_css(scheme.get_ui_color(UiGroup::MenuSelected)),
        border: color_css(scheme.get_ui_color(UiGroup::Border)),
        accent: color_css(scheme.get_ui_color(UiGroup::TabActiveBg)),
        accent_foreground: color_css(scheme.get_ui_color(UiGroup::TabActiveFg)),
        muted: color_css(scheme.get_ui_color(UiGroup::LineNumber)),
        cursor_line: color_css(scheme.get_ui_color(UiGroup::CursorLine)),
        selection: color_css(scheme.get_ui_color(UiGroup::Visual)),
        search: color_css(scheme.get_ui_color(UiGroup::Search)),
        error: color_css(scheme.get_ui_color(UiGroup::Error)),
        warning: color_css(scheme.get_ui_color(UiGroup::Warning)),
        info: color_css(scheme.get_ui_color(UiGroup::Info)),
        success: color_css(scheme.get_ui_color(UiGroup::Success)),
        syntax,
    }
}

pub(super) fn syntax_name(group: HighlightGroup) -> &'static str {
    match group {
        HighlightGroup::Keyword => "keyword",
        HighlightGroup::Function => "function",
        HighlightGroup::Type => "type",
        HighlightGroup::TypeBuiltin => "type-builtin",
        HighlightGroup::String => "string",
        HighlightGroup::Number => "number",
        HighlightGroup::Comment => "comment",
        HighlightGroup::Operator => "operator",
        HighlightGroup::Variable => "variable",
        HighlightGroup::VariableBuiltin => "variable-builtin",
        HighlightGroup::Macro => "macro",
        HighlightGroup::Constant => "constant",
        HighlightGroup::Property => "property",
        HighlightGroup::Parameter => "parameter",
        HighlightGroup::Label => "label",
        HighlightGroup::Punctuation => "punctuation",
        HighlightGroup::PunctuationDelimiter => "punctuation-delimiter",
        HighlightGroup::Tag => "tag",
        HighlightGroup::Constructor => "constructor",
        HighlightGroup::MarkupItalic => "markup-italic",
        HighlightGroup::MarkupBold => "markup-bold",
        HighlightGroup::MarkupHeading => "markup-heading",
        HighlightGroup::MarkupRaw => "markup-raw",
        HighlightGroup::DiffAdded => "diff-added",
        HighlightGroup::DiffRemoved => "diff-removed",
        HighlightGroup::DiffHeader => "diff-header",
        HighlightGroup::DiffLocation => "diff-location",
        HighlightGroup::SpecialKey => "special-key",
        HighlightGroup::Other => "other",
    }
}

fn color_css(color: Color) -> String {
    let (red, green, blue) = match color {
        Color::Black => (0, 0, 0),
        Color::Red => (205, 49, 49),
        Color::Green => (13, 188, 121),
        Color::Yellow => (229, 229, 16),
        Color::Blue => (36, 114, 200),
        Color::Magenta => (188, 63, 188),
        Color::Cyan => (17, 168, 205),
        Color::White => (229, 229, 229),
        Color::DarkGray => (102, 102, 102),
        Color::LightRed => (241, 76, 76),
        Color::LightGreen => (35, 209, 139),
        Color::LightYellow => (245, 245, 67),
        Color::LightBlue => (59, 142, 234),
        Color::LightMagenta => (214, 112, 214),
        Color::LightCyan => (41, 184, 219),
        Color::Gray => (204, 204, 204),
        Color::Rgb(red, green, blue) => (red, green, blue),
        Color::Indexed(index) => indexed_rgb(index),
        Color::Reset => (205, 214, 244),
    };
    format!("#{red:02x}{green:02x}{blue:02x}")
}

pub(super) fn indexed_rgb(index: u8) -> (u8, u8, u8) {
    const ANSI: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    match index {
        0..=15 => ANSI[index as usize],
        16..=231 => {
            let cube = index - 16;
            let component = |value: u8| if value == 0 { 0 } else { 55 + value * 40 };
            (
                component(cube / 36),
                component((cube % 36) / 6),
                component(cube % 6),
            )
        }
        232..=255 => {
            let gray = 8 + (index - 232) * 10;
            (gray, gray, gray)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ovim_core::color::Color as CoreColor;
    use ovim_core::editor::decoration::{
        Decoration, DecorationPlacement, DecorationSource, DecorationStyle,
    };

    /// The panel is where watch is turned on, so it shows before any test ran.
    #[test]
    fn an_open_test_panel_without_runs_is_sent_with_the_watch_state() {
        let mut editor = Editor::with_content("fn main() {}\n");
        assert_eq!(snapshot(&editor, 0).test_panel, None);

        editor.toggle_test_panel();
        let panel = snapshot(&editor, 1).test_panel.expect("the open panel");
        assert!(!panel.watch);
        assert_eq!(panel.run, None);

        editor.toggle_test_watch();
        let panel = snapshot(&editor, 2).test_panel.expect("the open panel");
        assert!(panel.watch);
    }

    #[test]
    fn gui_projection_emits_inline_debug_values_and_test_badges_as_eol_decorations() {
        let mut editor = Editor::with_content(
            "class Calc {\n    void run() {\n        int x = 6;\n        int y = x + 4;\n    }\n}\n",
        );
        let rope = editor.buffer().rope().clone();
        let version = editor.buffer().version() as u64;
        editor.decorations.replace_source(
            DecorationSource::DebugValue,
            vec![Decoration {
                placement: DecorationPlacement::EndOfLine {
                    char_offset: rope.line_to_char(2),
                },
                source: DecorationSource::DebugValue,
                display_width: 10,
                text: "  // x = 6".to_string(),
                style: DecorationStyle::new(CoreColor::Gray).with_italic(),
                priority: 5,
                source_version: version,
            }],
            &rope,
        );
        editor.decorations.replace_source(
            DecorationSource::TestResult,
            vec![Decoration {
                placement: DecorationPlacement::EndOfLine {
                    char_offset: rope.line_to_char(1),
                },
                source: DecorationSource::TestResult,
                display_width: 8,
                text: "  ✓ 12ms".to_string(),
                style: DecorationStyle::new(CoreColor::Green),
                priority: 15,
                source_version: version,
            }],
            &rope,
        );

        let snap = snapshot(&editor, 1);
        let lines = &snap.panes[0].lines;
        let line2 = lines.iter().find(|l| l.number == 2).expect("line 2");
        let line3 = lines.iter().find(|l| l.number == 3).expect("line 3");
        assert!(
            line2
                .eol_decorations
                .iter()
                .any(|d| d.kind == "testPass" && d.text == "✓ 12ms"),
            "expected testPass eol decoration on line 2, got: {:?}",
            line2.eol_decorations
        );
        assert!(
            line3
                .eol_decorations
                .iter()
                .any(|d| d.kind == "debugValue" && d.text == "x = 6"),
            "expected debugValue eol decoration on line 3, got: {:?}",
            line3.eol_decorations
        );
    }
}
