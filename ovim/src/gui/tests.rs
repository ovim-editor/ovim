use super::panels::*;
use super::projection::*;
use super::*;
use crate::syntax::HighlightGroup;

/// The walkthrough card reads `startLine`, `questionCount`, ... in camelCase.
/// Tagged enums need `rename_all_fields`; `rename_all` alone only renames
/// the variant tags, which rendered titles like `src/main.rs:undefined`.
#[test]
fn walkthrough_variant_fields_serialize_in_camel_case() {
    let page = serde_json::to_value(GuiCodeExplanationPage::Code {
        path: "src/main.rs".into(),
        start_line: 4,
        end_line: 9,
        comment: String::new(),
    })
    .unwrap();
    assert_eq!(page["kind"], "code");
    assert_eq!(page["startLine"], 4);
    assert_eq!(page["endLine"], 9);
    let diff = serde_json::to_value(GuiCodeExplanationPage::Diff {
        title: "t".into(),
        old_path: Some("a".into()),
        new_path: Some("b".into()),
        comment: String::new(),
    })
    .unwrap();
    assert_eq!(diff["oldPath"], "a");
    assert_eq!(diff["newPath"], "b");
    let discussion = serde_json::to_value(GuiCodeExplanationDiscussion::Navigating {
        question_count: 2,
        exchange_total: 3,
        latest_question: Some("why?".into()),
        latest_answer: Some("because".into()),
        latest_failed: false,
    })
    .unwrap();
    assert_eq!(discussion["state"], "navigating");
    assert_eq!(discussion["questionCount"], 2);
    assert_eq!(discussion["exchangeTotal"], 3);
    assert_eq!(discussion["latestQuestion"], "why?");
    assert_eq!(discussion["latestAnswer"], "because");
    assert_eq!(discussion["latestFailed"], false);
}

/// OV-00473: the GUI gets one fold mark per line (innermost fold), and a
/// click on a header toggles it through the same core command as `za`.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn gui_lines_carry_the_fold_gutter_mark() {
    let mut editor = Editor::with_content("a {\n  b {\n    c\n  }\n}\nd\n");
    editor
        .buffer_mut()
        .set_file_path("/tmp/fold_gui.txt".into());
    handle_viewport_resize(&mut editor, 100, 30);
    // Fold commands compute the folds; open everything, close the inner one.
    editor.fold_command('R');
    let marks = |editor: &Editor| -> Vec<Option<String>> {
        snapshot(editor, 1).panes[0]
            .lines
            .iter()
            .map(|line| line.fold.clone())
            .collect()
    };
    let text = |value: &str| Some(value.to_string());
    assert_eq!(
        marks(&editor),
        [
            text("open"),
            text("open"),
            text("inside"),
            text("inside"),
            None,
            None
        ]
    );
    assert!(editor.toggle_fold_at_gutter(1));
    let closed = snapshot(&editor, 2).panes[0].lines.clone();
    // The body of the closed fold is not projected; its header says so.
    assert_eq!(closed[1].fold.as_deref(), Some("closed"));
    assert_eq!(closed[1].folded, Some(1));
    assert!(!editor.toggle_fold_at_gutter(5), "no fold starts on `d`");
}

/// OV-00469: the placeholder of an expanded snippet (typing replaces it)
/// is highlighted in the GUI like in the terminal.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn gui_highlights_the_untouched_snippet_placeholder() {
    let mut editor = Editor::with_content("ca");
    editor
        .buffer_mut()
        .set_file_path("/tmp/snippet_gui.txt".into());
    handle_viewport_resize(&mut editor, 100, 30);
    editor.start_change_building(editor.cursor_position());
    editor.set_mode(Mode::Insert);
    editor
        .buffer_mut()
        .set_cursor_char_col(0, crate::unicode::CharCol(2));
    let item = lsp_types::CompletionItem {
        label: "call".into(),
        insert_text: Some("call(${1:first}, ${2:second})".into()),
        insert_text_format: Some(lsp_types::InsertTextFormat::SNIPPET),
        ..Default::default()
    };
    editor
        .completion_menu_mut()
        .show(vec![item], 0, "ca".into());
    editor.accept_completion();
    assert_eq!(editor.buffer().line_text(0).unwrap(), "call(first, second)");

    let selected = |editor: &Editor| -> String {
        snapshot(editor, 1).panes[0].lines[0]
            .segments
            .iter()
            .filter(|segment| segment.selected)
            .map(|segment| segment.text.clone())
            .collect()
    };
    assert_eq!(selected(&editor), "first");
    // Typing over the placeholder drops the highlight.
    for ch in "x".chars() {
        crate::editor::InputHandler::handle_key_event(
            &mut editor,
            ovim_core::KeyEvent::new(ovim_core::KeyCode::Char(ch), ovim_core::Modifiers::NONE),
        )
        .unwrap();
    }
    assert_eq!(selected(&editor), "");
}

/// OV-00477: thread rows are clickable in the GUI debug panel (they were
/// plain notes): the row says which thread is shown and activating
/// another one switches the panel to its stack, like Enter in the TUI.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn gui_debug_panel_lists_threads_and_switches_between_them() {
    use ovim_core::dap::types::DapThread;
    let mut editor = Editor::default();
    {
        let state = &mut editor.dap_manager_mut().state;
        state.panels_visible = true;
        state.is_running = false;
        state.stopped_thread = Some(1);
        state.event_thread = Some(1);
        state.threads = vec![
            DapThread {
                id: 1,
                name: "main".into(),
                ..Default::default()
            },
            DapThread {
                id: 7,
                name: "worker".into(),
                ..Default::default()
            },
        ];
    }
    let threads = |editor: &Editor| -> Vec<(usize, String, bool)> {
        gui_debug_rows(editor)
            .into_iter()
            .filter(|row| row.kind == "thread")
            .map(|row| (row.index, row.label, row.selected))
            .collect()
    };
    let rows = threads(&editor);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].1, "main (1)");
    assert!(rows[0].2 && !rows[1].2, "main is the shown thread");

    // The same request the click sends.
    editor.dap_manager_mut().state.panel.cursor = rows[1].0;
    editor.debug_panel_activate();
    let rows = threads(&editor);
    assert!(!rows[0].2 && rows[1].2, "the worker is shown now: {rows:?}");
    assert_eq!(editor.debug_state().stopped_thread, Some(7));
}

#[test]
fn gui_diff_geometry_tracks_the_focused_pane_width() {
    let mut editor = Editor::default();
    for columns in [210, 90] {
        handle_viewport_resize(&mut editor, columns, 40);
        update_diff_review_geometry(&mut editor);
        let pane = editor.window_manager().unwrap().focused_window().unwrap();
        assert_eq!(
            editor.render_cache.last_buffer_area.unwrap().width,
            pane.width()
        );
        assert_eq!(
            editor.render_cache.last_text_width,
            compute_text_width(&editor, pane.width())
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn gui_split_review_separator_tracks_pane_resizes() {
    let directory = tempfile::tempdir().unwrap();
    let repository = git2::Repository::init(directory.path()).unwrap();
    repository.set_head("refs/heads/main").unwrap();
    let path = directory.path().join("sample.rs");
    std::fs::write(&path, "fn main() {\n    let value = 1;\n}\n").unwrap();
    let mut index = repository.index().unwrap();
    index.add_path(Path::new("sample.rs")).unwrap();
    index.write().unwrap();
    let tree = repository.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = git2::Signature::now("Ovim", "ovim@example.com").unwrap();
    repository
        .commit(Some("HEAD"), &signature, &signature, "base", &tree, &[])
        .unwrap();
    std::fs::write(&path, "fn main() {\n    let value = 2;\n}\n").unwrap();

    let mut editor = Editor::default();
    editor.options.textwidth = None;
    editor.open_file(&path).unwrap();
    handle_viewport_resize(&mut editor, 180, 40);
    update_diff_review_geometry(&mut editor);
    editor.open_diff_review(None).unwrap();
    editor.set_diff_review_layout(crate::editor::DiffLayout::Split);

    for columns in [180, 240] {
        handle_viewport_resize(&mut editor, columns, 40);
        update_diff_review_geometry(&mut editor);
        let separator = editor
            .buffer()
            .rope()
            .lines()
            .find_map(|line| {
                let text = line.to_string();
                text.contains("let value = 1;")
                    .then(|| text.chars().position(|character| character == '│'))
                    .flatten()
            })
            .unwrap();
        let center = (editor.render_cache.last_text_width - 1) / 2;
        assert!(
            separator.abs_diff(center) <= 1,
            "{columns}-column pane has separator at {separator}, expected {center}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn replace_in_files_review_projects_rows_checkboxes_and_previews() {
    let directory = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(directory.path()).unwrap();
    std::fs::create_dir(root.join(".git")).unwrap();
    std::fs::write(root.join("a.txt"), "one foo\ntwo\nfoo foo\n").unwrap();
    let mut editor = Editor::default();
    editor.open_file(root.join("a.txt")).unwrap();
    assert!(search_replace(&editor).is_none());

    editor.open_search_replace(Some("foo".to_string()));
    editor.run_search_replace_now();
    editor.search_replace_panel_mut().unwrap().replace = crate::editor::SingleLineInput::new("bar");
    editor.search_replace_panel_mut().unwrap().selected = 2;
    editor.search_replace_panel_mut().unwrap().toggle_selected();

    let panel = search_replace(&editor).expect("panel projected while open");
    assert_eq!(panel.total_matches, 3);
    assert_eq!(panel.checked_matches, 2);
    assert_eq!(panel.file_count, 1);
    assert_eq!(panel.rows.len(), 4, "one file row and three matches");
    assert_eq!(panel.rows[0].kind, "file");
    assert_eq!(panel.rows[0].state, "partial");
    assert_eq!(panel.rows[1].before, "one ");
    assert_eq!(panel.rows[1].matched, "foo");
    assert_eq!(panel.rows[1].replacement, "bar");
    assert_eq!(panel.rows[2].state, "unchecked");
    assert_eq!(panel.rows[3].line, 3);

    editor.close_search_replace();
    assert!(
        search_replace(&editor).is_none(),
        "hidden panels are not projected"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn file_tree_projects_all_loaded_rows_and_repeated_reveals() {
    let directory = tempfile::tempdir().unwrap();
    for index in 0..420 {
        std::fs::write(directory.path().join(format!("module-{index:03}.rs")), "").unwrap();
    }
    let mut editor = Editor::default();
    editor.file_tree_mut().open(directory.path());
    let target = directory.path().join("module-350.rs");
    editor.open_file(&target).unwrap();
    editor.toggle_file_tree();
    let first = file_tree(&editor).unwrap();
    assert!(first.items.len() > 420);
    assert_eq!(first.items[first.selected].name, "module-350.rs");
    editor.set_mode(Mode::Normal);
    editor.toggle_file_tree();
    let second = file_tree(&editor).unwrap();
    assert_eq!(second.selected, first.selected);
    assert_eq!(second.reveal_generation, first.reveal_generation + 1);
    editor.file_tree_mut().select_next();
    let next = file_tree(&editor).unwrap();
    assert_eq!(next.reveal_generation, second.reveal_generation);
    assert_eq!(next.selected, second.selected + 1);
}

#[tokio::test]
async fn claude_profile_projects_the_external_runtime_to_gui() {
    let mut editor = Editor::default();
    let mut profile = editor.ai_state.config.profiles["local"].clone();
    profile.provider = ovim_core::ai::AiProviderKind::ClaudeCode;
    profile.name = "claude_code".into();
    profile.model = "default".into();
    editor
        .ai_state
        .config
        .profiles
        .insert(profile.name.clone(), profile);
    assert!(editor.ai_set_profile("claude_code"));
    activate_gui_ai_chat(&mut editor).unwrap();
    let view = snapshot(&editor, 1);
    let chat = view.ai_chat.unwrap();
    assert_eq!(chat.profile, "claude_code");
    assert!(chat.external_agent);
    assert!(!chat.yolo_mode);
    assert_eq!(chat.comprehension_policy, "off");
    assert!(!chat.reasoning_efforts.contains(&"none".to_string()));
    assert!(chat.setup.is_none());
    assert_eq!(chat.model, "default");
    assert!(chat
        .profiles
        .iter()
        .any(|option| option.id == "claude_code" && option.model == "claude-fable-5-1"));
    let (reply, response) = oneshot::channel();
    handle_request(
        GuiRequest::SelectAiProfile {
            profile: "claude_code".into(),
            model: Some("claude-fable-5-1".into()),
            reply,
        },
        &mut editor,
        &mut (100, 30),
        &mut 1,
        &mut GuiProjectionCache::default(),
    )
    .await;
    response.await.unwrap().unwrap();
    assert_eq!(
        snapshot(&editor, 2).ai_chat.unwrap().model,
        "claude-fable-5-1"
    );
    assert_eq!(
        editor.ai_state.config.profiles["claude_code"].model,
        "default"
    );
}

#[test]
fn gui_projection_cache_reuses_warm_layout_and_releases_stale_line_versions() {
    let mut cache = GuiProjectionCache::default();
    let old_line = ovim_core::text_index::LineIndex::from_text("abcdefgh");
    let old_line_weak = std::sync::Arc::downgrade(&old_line);
    let first_inline: std::sync::Arc<[(usize, std::sync::Arc<str>)]> =
        std::sync::Arc::from([(2, std::sync::Arc::<str>::from(": A"))]);

    cache.begin_snapshot();
    let first = cache.layout(old_line.clone(), 4, 4, first_inline.clone());
    cache.finish_snapshot();
    let first_weak = std::sync::Arc::downgrade(&first);

    cache.begin_snapshot();
    let warm = cache.layout(old_line.clone(), 4, 4, first_inline);
    assert!(std::sync::Arc::ptr_eq(&first, &warm));
    let changed_inline = cache.layout(
        old_line.clone(),
        4,
        4,
        std::sync::Arc::from([(2, std::sync::Arc::<str>::from(": B"))]),
    );
    assert!(!std::sync::Arc::ptr_eq(&warm, &changed_inline));
    let inline_text: String = changed_inline
        .row_fragments(0..changed_inline.row_count())
        .iter()
        .flat_map(|row| &row.fragments)
        .filter(|fragment| {
            matches!(
                fragment.kind,
                ovim_core::line_layout::LayoutFragmentKind::InlineDecoration { .. }
            )
        })
        .map(|fragment| fragment.text.as_str())
        .collect();
    assert_eq!(inline_text, ": B");
    cache.finish_snapshot();

    drop(first);
    drop(warm);
    drop(changed_inline);
    drop(old_line);

    let new_line = ovim_core::text_index::LineIndex::from_text("abcdXefgh");
    cache.begin_snapshot();
    let current = cache.layout(new_line, 4, 4, std::sync::Arc::from([]));
    cache.finish_snapshot();

    assert!(first_weak.upgrade().is_none());
    assert!(old_line_weak.upgrade().is_none());
    assert_eq!(current.line().len_chars(), 9);
}

#[test]
fn markdown_pseudo_snapshot_carries_document_for_every_pane_of_its_buffer() {
    let mut editor = Editor::with_content("# Hello\n\n**world**\n");
    editor.set_file_path("/example/readme.md".into());
    editor.split_window_vertical();
    editor.set_pseudocode(true).unwrap();
    let view = snapshot(&editor, 1);
    let focused = view.panes.iter().find(|pane| pane.focused).unwrap();
    assert_eq!(focused.buffer_id, editor.buffer().id());
    assert_eq!(focused.file_name, "Pseudocode: readme.md");
    assert!(view
        .panes
        .iter()
        .all(|pane| pane.markdown.is_some() && pane.file_name == "Pseudocode: readme.md"));
    let document = focused.markdown.as_ref().unwrap();
    assert_eq!(document.text, "# Hello\n\n**world**\n");
    assert_eq!(document.view_lines, vec![0, 1, 2]);
    assert!(view.read_only);
    assert!(view.file_path.is_none());
    editor.set_pseudocode(false).unwrap();
    assert!(snapshot(&editor, 2)
        .panes
        .iter()
        .all(|pane| pane.markdown.is_none()));
}

#[test]
fn gui_chat_activation_dismisses_a_transient_picker() {
    let workspace = tempfile::tempdir().unwrap();
    let mut editor = Editor::new();
    editor.set_picker(crate::editor::Picker::new_file_finder(
        workspace.path().to_path_buf(),
        workspace.path().to_path_buf(),
    ));
    editor.set_mode(Mode::Picker);

    activate_gui_ai_chat(&mut editor).unwrap();

    assert_eq!(editor.mode(), Mode::AiChat);
    assert!(editor.picker().is_none());
    editor.close_ai_chat();
    assert_eq!(editor.mode(), Mode::Normal);
}

#[test]
fn gui_chat_activation_is_idempotent_and_preserves_the_draft() {
    let mut editor = Editor::new();
    let mode = editor.mode();
    activate_gui_ai_chat(&mut editor).unwrap();
    editor.ai_state.chat.as_mut().unwrap().input = "keep this draft".into();

    activate_gui_ai_chat(&mut editor).unwrap();

    assert_eq!(editor.mode(), Mode::AiChat);
    assert_eq!(editor.ai_chat_input(), "keep this draft");
    editor.close_ai_chat();
    assert_eq!(editor.mode(), mode);
}

#[test]
fn overlay_columns_use_rendered_tab_and_wide_character_widths() {
    let editor = Editor::with_content("\t界x\n");

    assert_eq!(display_column(editor.buffer(), 0, 1, 4), 4);
    assert_eq!(display_column(editor.buffer(), 0, 2, 4), 6);
}

#[test]
fn snapshot_is_bounded_and_preserves_cursor_and_syntax() {
    let content: String = (0..200)
        .map(|line| format!("let value_{line} = {line};\n"))
        .collect();
    let mut editor = Editor::with_content(&content);
    editor.set_file_path("sample.rs".to_string());
    editor.buffer_mut().enable_syntax_highlighting();
    editor.set_viewport_height(20);
    editor
        .buffer_mut()
        .cursor_mut()
        .set_position(10, GraphemeCol(4));

    let view = snapshot(&editor, 7);

    assert_eq!(view.revision, 7);
    assert_eq!(view.cursor.line, 10);
    assert!(view.expand_tab);
    assert!(view.lines.len() <= 24);
    assert!(view
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .any(|span| { span.token.as_deref() == Some("keyword") }));
    assert!(view
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .any(|span| span.cursor));
}

#[test]
fn diff_visual_selection_becomes_an_inline_chat_attachment() {
    let mut editor = Editor::with_content("");
    editor.open_diff_buffer_in_new_tab(
        "Diff · src/main.rs",
        "comparison: HEAD...WORKTREE\nfile: src/main.rs\n\n@@ -1 +1 @@\n-old\n+new\n",
    );
    editor.set_mode(Mode::VisualLine);
    editor.set_visual_start(4, 0);
    editor
        .buffer_mut()
        .cursor_mut()
        .set_position(5, GraphemeCol(0));
    editor.start_ai_chat_from_visual().unwrap();

    let attachment = editor.ai_chat_pending_code_attachment().unwrap();
    assert_eq!(attachment.path.as_deref(), Some("src/main.rs"));
    assert_eq!(
        attachment.source_context.as_deref(),
        Some("comparison: HEAD...WORKTREE\nfile: src/main.rs")
    );
    let view = snapshot(&editor, 1);
    let projected = view.ai_chat.unwrap().pending_code_attachment.unwrap();
    assert_eq!(projected.label, "src/main.rs:5–6");
    assert!(view.lines[4..=5]
        .iter()
        .flat_map(|line| &line.segments)
        .all(|segment| segment.selected));

    editor.close_ai_chat();
    let closed = snapshot(&editor, 2);
    assert_eq!(editor.mode(), Mode::Normal);
    assert!(closed
        .lines
        .iter()
        .flat_map(|line| &line.segments)
        .all(|segment| !segment.selected));
    assert!(editor.ai_chat_pending_code_attachment().is_some());

    editor
        .open_ai_chat(ovim_core::ai::ChatOpts {
            name: "chat".into(),
            ..Default::default()
        })
        .unwrap();
    let reopened = snapshot(&editor, 3);
    assert!(reopened.lines[4..=5]
        .iter()
        .flat_map(|line| &line.segments)
        .all(|segment| segment.selected));
}

#[tokio::test]
async fn gui_startup_preserves_dashboard_until_a_file_is_opened() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sample.txt");
    std::fs::write(&path, "first\nsecond\n").unwrap();
    let mut editor = Editor::new();

    open_startup_file(&mut editor, None).await;
    assert!(snapshot(&editor, 1).dashboard);
    open_startup_file(
        &mut editor,
        Some(FileArg::parse(directory.path().to_str().unwrap())),
    )
    .await;
    assert!(snapshot(&editor, 2).dashboard);
    assert_eq!(
        editor.picker_base_dir(),
        directory.path().canonicalize().unwrap()
    );

    open_startup_file(
        &mut editor,
        Some(FileArg::parse(&format!("{}:2:2", path.display()))),
    )
    .await;
    assert!(!snapshot(&editor, 3).dashboard);
    assert_eq!(editor.mode(), Mode::Normal);
    assert_eq!(editor.buffer().cursor().line(), 1);
    assert_eq!(editor.buffer().cursor().col().0, 1);
}

#[tokio::test]
async fn gui_chat_input_response_preserves_rejected_and_noop_action_drafts() {
    let mut editor = Editor::with_content("");
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();
    let mut revision = 7;
    for (draft, expected) in [
        ("/unknown", "/unknown"),
        ("/unknown", "/unknown"),
        ("", ""),
        ("/yolo on", ""),
    ] {
        let previous = editor.ai_chat_input().to_string();
        let previous_cursor = editor.ai_chat_input_cursor();
        let (reply, response) = oneshot::channel();
        handle_request(
            GuiRequest::UpdateChatInput {
                expected_input: previous,
                expected_cursor: previous_cursor,
                input: draft.to_string(),
                cursor: draft.len(),
                action: Some(GuiKeyInput {
                    key: "Enter".into(),
                    shift: false,
                    control: false,
                    alt: false,
                    meta: false,
                }),
                reply,
            },
            &mut editor,
            &mut (100, 30),
            &mut revision,
            &mut GuiProjectionCache::default(),
        )
        .await;
        assert_eq!(
            response.await.unwrap().unwrap(),
            GuiChatInputState {
                input: expected.to_string(),
                cursor: expected.len(),
                revision: 7,
            }
        );
        assert_eq!(editor.ai_chat_input(), expected);
        assert!(editor
            .ai_state
            .chat
            .as_ref()
            .unwrap()
            .runtime_turn
            .is_none());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn gui_chat_cursor_accepts_only_full_draft_utf8_boundaries() {
    let mut editor = Editor::with_content("");
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();
    let chat = editor.ai_state.chat.as_mut().unwrap();
    chat.input = "a界b".into();
    chat.input_cursor = chat.input.len();

    assert!(set_gui_chat_input_cursor(&mut editor, 1).is_ok());
    assert_eq!(editor.ai_chat_input_cursor(), 1);
    assert!(set_gui_chat_input_cursor(&mut editor, 2).is_err());
    assert_eq!(editor.ai_chat_input_cursor(), 1);
    assert!(set_gui_chat_input_cursor(&mut editor, 4).is_ok());
    assert_eq!(editor.ai_chat_input_cursor(), 4);
    assert_eq!(
        editor.ai_chat_focus(),
        ovim_core::ai::chat_types::ChatFocus::TextInput
    );
    let profile = editor.ai_chat_effective_profile();
    assert!(editor.ai_set_profile(&profile));
    assert!(editor.set_ai_chat_reasoning_effort("high"));
    assert_eq!(editor.ai_chat_input(), "a界b");
    let projected = snapshot(&editor, 1).ai_chat.unwrap();
    assert!(projected.profiles.iter().any(|option| option.id == profile));
    assert_eq!(projected.reasoning_effort_selection, "high");
    assert!(projected
        .reasoning_efforts
        .iter()
        .any(|effort| effort == "max"));
}

#[tokio::test(flavor = "multi_thread")]
async fn snapshot_projects_active_code_walkthrough() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let file = dir.path().join("demo.rs");
    std::fs::write(&file, "fn demo() {}\n".repeat(100)).unwrap();
    let mut editor = Editor::default();
    editor.open_file(&file).unwrap();
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();
    let call = ovim_core::ai::chat_types::ToolCallInfo {
        id: "gui-walkthrough".into(),
        name: "explain_with_codebase".into(),
        arguments: serde_json::json!({
            "steps": [
                {
                    "type": "concept",
                    "title": "The entry point",
                    "body": "Start with the user-visible behavior."
                },
                {
                    "type": "code",
                    "path": file.to_string_lossy(),
                    "start_line": 40,
                    "comment": "This function is the entry point."
                }
            ]
        }),
    };
    let key = {
        let chat = editor.ai_state.chat.as_ref().unwrap();
        (chat.origin_buffer_id, chat.opts.name.clone())
    };
    let conversation = editor.ai_state.conversations.get_mut(&key).unwrap();
    conversation.append_assistant_message_with_tools(
        String::new(),
        "test".into(),
        vec![call.clone()],
    );
    conversation.append_tool_result(call.id.clone(), "Walkthrough complete.".into());
    assert!(
        editor.replay_code_explanation(&call.id),
        "{}",
        editor.status_message()
    );
    editor.ai_state.chat.as_mut().unwrap().streaming_thinking =
        Some("Inspecting the walkthrough state".into());

    let chat_snapshot = snapshot(&editor, 1).ai_chat.unwrap();
    assert!(chat_snapshot.thinking_live);
    assert_eq!(
        chat_snapshot.streaming_thinking.as_deref(),
        Some("Inspecting the walkthrough state")
    );
    assert!(chat_snapshot
        .messages
        .iter()
        .all(|message| message.id.split_once(':').is_some()));
    let walkthrough = chat_snapshot.code_explanation.expect("active walkthrough");
    assert_eq!(walkthrough.current, 1);
    assert_eq!(walkthrough.total, 2);
    assert!(matches!(
        walkthrough.page,
        GuiCodeExplanationPage::Concept { ref title, ref body }
            if title == "The entry point" && body.contains("user-visible")
    ));
    assert!(matches!(
        walkthrough.discussion,
        GuiCodeExplanationDiscussion::Navigating {
            question_count: 0,
            ..
        }
    ));

    assert!(editor.move_code_explanation(true));
    let code_page = snapshot(&editor, 2)
        .ai_chat
        .unwrap()
        .code_explanation
        .expect("code walkthrough page");
    assert_eq!(code_page.current, 2);
    assert!(matches!(
        code_page.page,
        GuiCodeExplanationPage::Code {
            ref path,
            start_line: 40,
            end_line: 40,
            ref comment,
        } if path == "demo.rs" && comment.contains("entry point")
    ));

    handle_viewport_resize(&mut editor, 100, 30);
    let (reply, response) = oneshot::channel();
    handle_request(
        GuiRequest::PositionWalkthrough {
            current: 2,
            rows: 11,
            reply,
        },
        &mut editor,
        &mut (100, 30),
        &mut 3,
        &mut GuiProjectionCache::default(),
    )
    .await;
    response.await.unwrap().unwrap();
    assert_eq!(snapshot(&editor, 3).first_line, 34);
    let (reply, response) = oneshot::channel();
    handle_request(
        GuiRequest::Key {
            input: GuiKeyInput {
                key: "e".into(),
                control: true,
                shift: false,
                alt: false,
                meta: false,
            },
            reply,
        },
        &mut editor,
        &mut (100, 30),
        &mut 4,
        &mut GuiProjectionCache::default(),
    )
    .await;
    response.await.unwrap().unwrap();
    assert_eq!(snapshot(&editor, 4).first_line, 35);
    let (reply, response) = oneshot::channel();
    handle_request(
        GuiRequest::PositionWalkthrough {
            current: 1,
            rows: 1,
            reply,
        },
        &mut editor,
        &mut (100, 30),
        &mut 5,
        &mut GuiProjectionCache::default(),
    )
    .await;
    response.await.unwrap().unwrap();
    assert_eq!(
        snapshot(&editor, 5).first_line,
        35,
        "stale page geometry must not undo manual scrolling"
    );
}

/// The chat card only offers "Allow and remember" and child-agent
/// decisions when core can honor them; a stale click must fail loudly
/// instead of answering some other approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn gui_policy_rejects_unavailable_remember_and_child_approvals() {
    let mut editor = Editor::default();
    activate_gui_ai_chat(&mut editor).unwrap();
    let chat = snapshot(&editor, 1).ai_chat.unwrap();
    assert!(chat.approval.is_none());
    assert!(!chat.approval_can_remember);
    assert!(chat.agent_approval.is_none());
    for (action, target) in [
        ("approve-tool-remember", None),
        ("approve-agent", Some("evt_missing")),
        ("deny-agent", Some("evt_missing")),
        ("approve-agent", None),
    ] {
        let (reply, response) = oneshot::channel();
        handle_request(
            GuiRequest::AiPolicy {
                action: action.into(),
                target: target.map(str::to_string),
                reply,
            },
            &mut editor,
            &mut (100, 30),
            &mut 2,
            &mut GuiProjectionCache::default(),
        )
        .await;
        assert!(
            response.await.unwrap().is_err(),
            "{action} must fail without a matching pending approval"
        );
    }
}

#[test]
fn xterm_palette_resolution_covers_cube_and_grayscale() {
    assert_eq!(indexed_rgb(16), (0, 0, 0));
    assert_eq!(indexed_rgb(21), (0, 0, 255));
    assert_eq!(indexed_rgb(231), (255, 255, 255));
    assert_eq!(indexed_rgb(232), (8, 8, 8));
    assert_eq!(indexed_rgb(255), (238, 238, 238));
}

#[test]
fn dropped_gui_image_reaches_chat_snapshot() {
    let path = std::env::temp_dir().join(format!(
        "ovim-gui-image-{}-{}.png",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ));
    std::fs::write(&path, b"\x89PNG\r\n\x1a\nfixture").unwrap();
    let mut editor = Editor::new();
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();

    attach_chat_images(&mut editor, std::slice::from_ref(&path)).unwrap();
    let view = snapshot(&editor, 1);

    assert_eq!(editor.ai_chat_pending_images().len(), 1);
    assert_eq!(
        view.ai_chat.unwrap().pending_images,
        vec![path.file_name().unwrap().to_string_lossy().to_string()]
    );
    editor
        .attach_ai_chat_image_data("clipboard.png", b"\x89PNG\r\n\x1a\nfixture".to_vec())
        .unwrap();
    assert_eq!(
        snapshot(&editor, 2).ai_chat.unwrap().pending_images,
        vec![
            path.file_name().unwrap().to_string_lossy().to_string(),
            "Pasted image 2".to_string(),
        ]
    );
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn submitted_image_remains_visible_in_the_transcript_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("layout.png");
    std::fs::write(&path, b"\x89PNG\r\n\x1a\nfixture").unwrap();
    let mut editor = Editor::new();
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();
    attach_chat_images(&mut editor, std::slice::from_ref(&path)).unwrap();
    let chat = editor.ai_state.chat.as_mut().unwrap();
    chat.input = "Inspect this layout".into();
    chat.input_cursor = chat.input.len();

    editor.submit_ai_chat_message().unwrap();

    let view = snapshot(&editor, 1).ai_chat.unwrap();
    assert!(view.pending_images.is_empty());
    assert_eq!(view.messages[0].images, vec!["layout.png"]);
    editor.cancel_ai_chat_generation();
}

#[test]
fn invalid_multi_image_drop_does_not_partially_attach() {
    let directory = tempfile::tempdir().unwrap();
    let valid = directory.path().join("valid.png");
    let invalid = directory.path().join("notes.txt");
    std::fs::write(&valid, b"\x89PNG\r\n\x1a\nfixture").unwrap();
    std::fs::write(&invalid, b"not an image").unwrap();
    let mut editor = Editor::new();
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();

    let error = attach_chat_images(&mut editor, &[valid, invalid]).unwrap_err();

    assert!(error.to_string().contains("Unsupported image format"));
    assert!(editor.ai_chat_pending_images().is_empty());
}

#[test]
fn unicode_tabs_controls_and_wrap_rows_use_terminal_cell_geometry() {
    let (start, segments) = segments_for_line(
        "\t界\u{7f}e\u{301}",
        0,
        0,
        1,
        Mode::Normal,
        None,
        &[],
        &[],
        4,
        None,
    );

    assert_eq!(start, 0);
    assert_eq!(
        segments.iter().map(|segment| segment.cells).sum::<usize>(),
        9
    );
    assert_eq!(segments[0].text, "    ");
    assert_eq!(segments[1].text, "界");
    assert_eq!(segments[1].cells, 2);
    assert_eq!(segments[2].text, "^?");
    assert!(segments[1].cursor);

    let rows = split_visual_rows(segments, Some(4));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].0, 0);
    assert_eq!(rows[1].0, 4);
    assert_eq!(rows[2].0, 8);
    assert_eq!(
        rows[0].1.iter().map(|segment| segment.cells).sum::<usize>(),
        4
    );
}

#[test]
fn wide_graphemes_are_never_merged_with_neighbouring_runs() {
    // Unstyled text: every segment shares token/selection state, so only
    // the wide-grapheme rule keeps these from collapsing into one run.
    let (_, per_grapheme) = segments_for_line(
        "ab日本cd😀e",
        0,
        1,
        0,
        Mode::Normal,
        None,
        &[],
        &[],
        4,
        None,
    );
    let segments = coalesce_segments(per_grapheme);

    let runs: Vec<(&str, usize)> = segments
        .iter()
        .map(|segment| (segment.text.as_str(), segment.cells))
        .collect();
    assert_eq!(
        runs,
        vec![
            ("ab", 2),
            ("日", 2),
            ("本", 2),
            ("cd", 2),
            ("😀", 2),
            ("e", 1)
        ]
    );
}

#[test]
fn horizontal_projection_bounds_a_generated_long_line() {
    let text = "x".repeat(100_000);
    let (start, segments) = segments_for_line(
        &text,
        0,
        1,
        0,
        Mode::Normal,
        None,
        &[],
        &[],
        4,
        Some((49_900, 50_100)),
    );

    assert_eq!(start, 49_900);
    assert_eq!(segments.len(), 200);
    assert_eq!(
        segments.iter().map(|segment| segment.cells).sum::<usize>(),
        200
    );
}

#[test]
fn gui_interval_sweeps_preserve_overlap_precedence_and_search_union() {
    let highlights = vec![
        (0..6, HighlightGroup::String),
        (2..4, HighlightGroup::Comment),
        (1..5, HighlightGroup::Keyword),
    ];
    let searches = vec![(4, 6), (1, 3)];

    let (_, segments) = segments_for_line(
        "abcdef",
        0,
        1,
        0,
        Mode::Normal,
        None,
        &highlights,
        &searches,
        4,
        None,
    );

    assert_eq!(
        segments[0].token.as_deref(),
        Some(syntax_name(HighlightGroup::String))
    );
    assert_eq!(
        segments[1].token.as_deref(),
        Some(syntax_name(HighlightGroup::Keyword))
    );
    assert_eq!(
        segments[2].token.as_deref(),
        Some(syntax_name(HighlightGroup::Keyword))
    );
    assert_eq!(
        segments[4].token.as_deref(),
        Some(syntax_name(HighlightGroup::Keyword))
    );
    assert_eq!(
        segments[5].token.as_deref(),
        Some(syntax_name(HighlightGroup::String))
    );
    assert!(!segments[0].search_match);
    assert!(segments[1].search_match);
    assert!(segments[2].search_match);
    assert!(!segments[3].search_match);
    assert!(segments[4].search_match);
    assert!(segments[5].search_match);
}

async fn send_request(
    editor: &mut Editor,
    build: impl FnOnce(oneshot::Sender<Result<(), String>>) -> GuiRequest,
) -> Result<(), String> {
    let (reply, response) = oneshot::channel();
    handle_request(
        build(reply),
        editor,
        &mut (100, 30),
        &mut 1,
        &mut GuiProjectionCache::default(),
    )
    .await;
    response.await.unwrap()
}

fn focused_pane(editor: &Editor) -> Option<usize> {
    snapshot(editor, 1)
        .panes
        .iter()
        .position(|pane| pane.focused)
}

fn key_input(key: &str) -> GuiKeyInput {
    GuiKeyInput {
        key: key.into(),
        control: false,
        shift: false,
        alt: false,
        meta: false,
    }
}

#[test]
fn keys_without_editor_meaning_are_ignored_not_errors() {
    for key in [
        "CapsLock",
        "AltGraph",
        "NumLock",
        "ContextMenu",
        "Pause",
        "PrintScreen",
        "ScrollLock",
        "Unidentified",
        "Dead",
        "Process",
        "OS",
        "Super",
        "Hyper",
        "Fn",
        "FnLock",
        "Insert",
        "Shift",
    ] {
        assert!(
            matches!(key_input(key).into_core(), Ok(None)),
            "{key} should be dropped silently"
        );
    }
    for (key, number) in [("F1", 1), ("F24", 24)] {
        assert_eq!(
            key_input(key).into_core().unwrap().unwrap().code,
            ovim_core::KeyCode::F(number),
        );
    }
    assert_eq!(
        key_input("F25").into_core().unwrap().unwrap().code,
        ovim_core::KeyCode::Null,
    );
    assert!(matches!(key_input("a").into_core(), Ok(Some(_))));
    assert!(
        key_input("a b").into_core().is_err(),
        "text is still validated"
    );
}

#[tokio::test]
async fn terminal_commands_reach_the_gui_from_keys_and_command_actions() {
    for (typed, command) in [
        (true, "term"),
        (true, "term printf x | cat"),
        (false, "terminal"),
        (false, "shell printf x | cat"),
    ] {
        let mut editor = Editor::with_content("keep this buffer\n");
        if typed {
            for character in format!(":{command}").chars() {
                send_request(&mut editor, |reply| GuiRequest::Key {
                    input: key_input(&character.to_string()),
                    reply,
                })
                .await
                .unwrap();
            }
            send_request(&mut editor, |reply| GuiRequest::Key {
                input: key_input("Enter"),
                reply,
            })
            .await
            .unwrap();
        } else {
            send_request(&mut editor, |reply| GuiRequest::EditorCommand {
                command: command.to_string(),
                reply,
            })
            .await
            .unwrap();
        }
        let request = editor
            .tick(&mut TickState::new())
            .await
            .terminal_request
            .unwrap();
        let (sender, mut receiver) = watch::channel(None);
        dispatch_terminal_request(&mut editor, request, &sender);
        receiver.changed().await.unwrap();
        assert_eq!(
            receiver
                .borrow_and_update()
                .as_ref()
                .unwrap()
                .command
                .as_deref(),
            command.contains(' ').then_some("printf x | cat")
        );
        assert_eq!(editor.buffer().rope().to_string(), "keep this buffer\n");
        assert!(editor
            .tick(&mut TickState::new())
            .await
            .terminal_request
            .is_none());
    }
}

#[test]
fn terminal_request_reports_a_disconnected_frontend() {
    let (sender, _) = watch::channel(None);
    let mut editor = Editor::new();
    dispatch_terminal_request(
        &mut editor,
        TerminalRequest::Session(ovim_core::editor::PendingTerminalSession { command: None }),
        &sender,
    );
    assert_eq!(
        editor.status_message(),
        "Terminal frontend is not connected"
    );
}

#[test]
fn unicode_gui_keys_are_dispatched_as_characters() {
    for (key, character) in [("é", 'é'), ("中", '中'), ("🦀", '🦀')] {
        assert_eq!(
            key_input(key).into_core().unwrap().unwrap().code,
            ovim_core::KeyCode::Char(character),
            "{key} must not be parsed as a function key",
        );
    }
}

#[tokio::test]
async fn ignored_key_leaves_status_and_pending_operator_alone() {
    let mut editor = Editor::with_content("one two\n");
    send_request(&mut editor, |reply| GuiRequest::Key {
        input: key_input("d"),
        reply,
    })
    .await
    .unwrap();
    send_request(&mut editor, |reply| GuiRequest::Key {
        input: key_input("CapsLock"),
        reply,
    })
    .await
    .unwrap();
    assert!(editor.status_message().is_empty());
    send_request(&mut editor, |reply| GuiRequest::Key {
        input: key_input("w"),
        reply,
    })
    .await
    .unwrap();
    assert_eq!(editor.buffer().rope().to_string(), "two\n");
}

#[test]
fn snapshot_reports_the_macro_register_being_recorded() {
    let mut editor = Editor::with_content("one\n");
    assert_eq!(snapshot(&editor, 1).recording, None);
    let json = serde_json::to_value(snapshot(&editor, 1)).unwrap();
    assert!(json.get("recording").is_none());
    let press = |editor: &mut Editor, key: char| {
        crate::editor::InputHandler::handle_key_event(
            editor,
            ovim_core::KeyEvent::new(ovim_core::KeyCode::Char(key), ovim_core::Modifiers::NONE),
        )
        .unwrap();
    };
    press(&mut editor, 'q');
    press(&mut editor, 'q');
    assert_eq!(snapshot(&editor, 2).recording.as_deref(), Some("q"));
    let json = serde_json::to_value(snapshot(&editor, 2)).unwrap();
    assert_eq!(json["recording"], "q");
    press(&mut editor, 'q');
    assert_eq!(snapshot(&editor, 3).recording, None);
}

/// vim: `vjj` from "a" over an empty line to "b" highlights the empty line
/// like the others (nvim --clean, checked with screenattr).
#[test]
fn visual_selection_highlights_empty_lines_with_and_without_wrap() {
    for wrap in [false, true] {
        let mut editor = Editor::with_content("a\n\nb\n");
        editor.options.wrap = wrap;
        handle_viewport_resize(&mut editor, 100, 30);
        editor.set_visual_start(0, 0);
        editor.set_mode(Mode::Visual);
        editor
            .buffer_mut()
            .cursor_mut()
            .set_position(2, ovim_core::unicode::GraphemeCol(0));
        let view = snapshot(&editor, 1);
        let lines = &view.panes[0].lines;
        let selected = |line: usize| lines[line].segments.iter().any(|segment| segment.selected);
        assert!(selected(0) && selected(1) && selected(2), "wrap={wrap}");

        // Outside the selection the placeholder stays plain.
        editor.set_mode(Mode::Normal);
        let view = snapshot(&editor, 2);
        assert!(
            view.panes[0].lines[1]
                .segments
                .iter()
                .all(|segment| !segment.selected),
            "wrap={wrap}"
        );
    }
}

#[tokio::test]
async fn click_in_insert_mode_keeps_insert_and_breaks_the_undo_group() {
    let mut editor = Editor::with_content("abcdef\nsecond\n");
    handle_viewport_resize(&mut editor, 100, 30);
    for key in ["i", "X", "Y"] {
        send_request(&mut editor, |reply| GuiRequest::Key {
            input: key_input(key),
            reply,
        })
        .await
        .unwrap();
    }
    send_request(&mut editor, |reply| GuiRequest::SetCursor {
        pane: 0,
        line: 1,
        display_column: 3,
        reply,
    })
    .await
    .unwrap();
    assert_eq!(editor.mode(), Mode::Insert);
    for key in ["Z", "Z", "Escape"] {
        send_request(&mut editor, |reply| GuiRequest::Key {
            input: key_input(key),
            reply,
        })
        .await
        .unwrap();
    }
    // vim (nvim --clean, mouse click mid-insert): `u` removes only "ZZ".
    assert_eq!(editor.buffer().rope().to_string(), "XYabcdef\nsecZZond\n");
    editor.undo();
    assert_eq!(editor.buffer().rope().to_string(), "XYabcdef\nsecond\n");
}

#[tokio::test]
async fn click_leaves_visual_and_command_modes_through_escape() {
    let mut editor = Editor::with_content("abc\ndef\n");
    handle_viewport_resize(&mut editor, 100, 30);
    for key in ["v", "l"] {
        send_request(&mut editor, |reply| GuiRequest::Key {
            input: key_input(key),
            reply,
        })
        .await
        .unwrap();
    }
    assert_eq!(editor.mode(), Mode::Visual);
    send_request(&mut editor, |reply| GuiRequest::SetCursor {
        pane: 0,
        line: 1,
        display_column: 1,
        reply,
    })
    .await
    .unwrap();
    assert_eq!(editor.mode(), Mode::Normal);
    assert_eq!(editor.buffer().cursor().line(), 1);
    assert_eq!(editor.buffer().cursor().col().0, 1);

    send_request(&mut editor, |reply| GuiRequest::Key {
        input: key_input(":"),
        reply,
    })
    .await
    .unwrap();
    assert_eq!(editor.mode(), Mode::Command);
    send_request(&mut editor, |reply| GuiRequest::SetCursor {
        pane: 0,
        line: 0,
        display_column: 0,
        reply,
    })
    .await
    .unwrap();
    assert_eq!(editor.mode(), Mode::Normal);
    assert_eq!(editor.command_line(), "");
}

async fn mouse(
    editor: &mut Editor,
    kind: GuiMouseKind,
    line: usize,
    display_column: usize,
    click_count: u8,
    shift: bool,
) -> Result<(), String> {
    send_request(editor, |reply| GuiRequest::Mouse {
        pane: 0,
        line,
        display_column,
        kind,
        click_count,
        shift,
        reply,
    })
    .await
}

fn selected_text(editor: &Editor) -> String {
    editor.visual_selection_text().unwrap_or_default()
}

#[tokio::test]
async fn mouse_drag_selects_charwise_and_projects_the_selection() {
    // nvim --clean (mouse=a): press (1,3), drag, release (2,9) -> `v` v=[1,3] cur=[2,9].
    let mut editor = Editor::with_content("foo bar baz\nhello world  x\nlast line\n");
    handle_viewport_resize(&mut editor, 100, 30);
    mouse(&mut editor, GuiMouseKind::Down, 0, 2, 1, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Normal);
    mouse(&mut editor, GuiMouseKind::Drag, 0, 5, 1, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Visual);
    mouse(&mut editor, GuiMouseKind::Up, 1, 8, 1, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Visual);
    assert_eq!(selected_text(&editor), "o bar baz\nhello wor");
    let view = snapshot(&editor, 1);
    assert!(view.panes[0].lines[0]
        .segments
        .iter()
        .any(|segment| segment.selected));
    assert!(view.panes[0].lines[1]
        .segments
        .iter()
        .any(|segment| segment.selected));
    assert!(view.panes[0].lines[2]
        .segments
        .iter()
        .all(|segment| !segment.selected));
    // A later plain press leaves Visual and places the cursor (nvim: mode `n`).
    mouse(&mut editor, GuiMouseKind::Down, 2, 3, 1, false)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Up, 2, 3, 1, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Normal);
    assert_eq!(editor.buffer().cursor().line(), 2);
    assert_eq!(editor.buffer().cursor().col().0, 3);
}

#[tokio::test]
async fn mouse_multi_click_selects_word_then_line_and_drag_extends_them() {
    // nvim: double-click `bar` -> `v` v=[1,5] cur=[1,7]; drag into `world` -> cur=[2,11].
    let mut editor = Editor::with_content("foo bar baz\nhello world  x\nlast line\n");
    handle_viewport_resize(&mut editor, 100, 30);
    for count in [1, 2] {
        mouse(&mut editor, GuiMouseKind::Down, 0, 5, count, false)
            .await
            .unwrap();
        if count == 1 {
            mouse(&mut editor, GuiMouseKind::Up, 0, 5, 1, false)
                .await
                .unwrap();
        }
    }
    assert_eq!(editor.mode(), Mode::Visual);
    assert_eq!(selected_text(&editor), "bar");
    mouse(&mut editor, GuiMouseKind::Drag, 1, 8, 2, false)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Up, 1, 8, 2, false)
        .await
        .unwrap();
    assert_eq!(selected_text(&editor), "bar baz\nhello world");

    // nvim: triple-click -> `V` on that line.
    mouse(&mut editor, GuiMouseKind::Down, 2, 3, 3, false)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Up, 2, 3, 3, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::VisualLine);
    assert_eq!(selected_text(&editor), "last line");
}

#[tokio::test]
async fn mouse_shift_press_extends_from_the_cursor_or_the_far_end() {
    // nvim: cursor (1,3), shift-click (2,6) -> `v` v=[1,3] cur=[2,6]; then
    // shift-click (1,1) moves the end nearest the click -> v=[2,6] cur=[1,1].
    let mut editor = Editor::with_content("foo bar baz\nhello world  x\n");
    handle_viewport_resize(&mut editor, 100, 30);
    for key in ["l", "l"] {
        send_request(&mut editor, |reply| GuiRequest::Key {
            input: key_input(key),
            reply,
        })
        .await
        .unwrap();
    }
    mouse(&mut editor, GuiMouseKind::Down, 1, 5, 1, true)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Up, 1, 5, 1, true)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Visual);
    assert_eq!(selected_text(&editor), "o bar baz\nhello ");
    mouse(&mut editor, GuiMouseKind::Down, 0, 0, 1, true)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Visual);
    assert_eq!(selected_text(&editor), "foo bar baz\nhello ");
}

#[tokio::test]
async fn mouse_drag_from_insert_mode_ends_the_insert_session() {
    // nvim: from Insert, a drag selects in Visual mode; the typed text is its
    // own undo step (a click has always been one).
    let mut editor = Editor::with_content("abcdef\nsecond\n");
    handle_viewport_resize(&mut editor, 100, 30);
    for key in ["i", "X", "Y"] {
        send_request(&mut editor, |reply| GuiRequest::Key {
            input: key_input(key),
            reply,
        })
        .await
        .unwrap();
    }
    mouse(&mut editor, GuiMouseKind::Down, 0, 4, 1, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Insert);
    mouse(&mut editor, GuiMouseKind::Drag, 1, 3, 1, false)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Up, 1, 3, 1, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Visual);
    assert_eq!(selected_text(&editor), "cdef\nseco");
    assert_eq!(editor.buffer().rope().to_string(), "XYabcdef\nsecond\n");
    editor.undo();
    assert_eq!(editor.buffer().rope().to_string(), "abcdef\nsecond\n");
}

#[tokio::test]
async fn mouse_maps_display_columns_through_tabs_and_wide_characters() {
    let mut editor = Editor::with_content("a\tb\n日本語x\n");
    handle_viewport_resize(&mut editor, 100, 30);
    // Tab width 4: `b` starts at display column 4; each CJK cell pair is one grapheme.
    mouse(&mut editor, GuiMouseKind::Down, 0, 4, 1, false)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Drag, 1, 3, 1, false)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Up, 1, 3, 1, false)
        .await
        .unwrap();
    assert_eq!(selected_text(&editor), "b\n日本");
    // A line past the end of the buffer clamps to the last line.
    mouse(&mut editor, GuiMouseKind::Down, 0, 0, 1, false)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Drag, 50, 0, 1, false)
        .await
        .unwrap();
    mouse(&mut editor, GuiMouseKind::Up, 50, 0, 1, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Visual);
    assert!(editor.buffer().cursor().line() >= 1);
}

#[tokio::test]
async fn mouse_leaves_command_mode_and_rejects_unknown_panes() {
    let mut editor = Editor::with_content("abc\ndef\n");
    handle_viewport_resize(&mut editor, 100, 30);
    send_request(&mut editor, |reply| GuiRequest::Key {
        input: key_input(":"),
        reply,
    })
    .await
    .unwrap();
    mouse(&mut editor, GuiMouseKind::Down, 1, 1, 1, false)
        .await
        .unwrap();
    assert_eq!(editor.mode(), Mode::Normal);
    assert_eq!(editor.buffer().cursor().line(), 1);
    let (reply, response) = oneshot::channel();
    handle_request(
        GuiRequest::Mouse {
            pane: 7,
            line: 0,
            display_column: 0,
            kind: GuiMouseKind::Down,
            click_count: 1,
            shift: false,
            reply,
        },
        &mut editor,
        &mut (100, 30),
        &mut 1,
        &mut GuiProjectionCache::default(),
    )
    .await;
    assert!(response.await.unwrap().is_err());
}

#[test]
fn mouse_kind_deserializes_from_the_frontend_strings() {
    let kinds: Vec<GuiMouseKind> = serde_json::from_str(r#"["down","drag","up"]"#).unwrap();
    assert_eq!(
        kinds,
        [GuiMouseKind::Down, GuiMouseKind::Drag, GuiMouseKind::Up]
    );
}

#[tokio::test]
async fn scroll_moves_one_pane_without_keys_focus_or_pending_state() {
    let content: String = (0..200).map(|line| format!("line {line}\n")).collect();
    let mut editor = Editor::with_content(&content);
    editor.init_window_manager(100, 30);
    editor.split_window_vertical();
    handle_viewport_resize(&mut editor, 100, 30);
    assert!(editor.focus_window(1));
    assert_eq!(focused_pane(&editor), Some(1));
    let first_line = |editor: &Editor, pane: usize| snapshot(editor, 1).panes[pane].first_line;
    assert_eq!(first_line(&editor, 0), 0);

    // A pending operator and a macro recording both survive the scroll.
    for key in ["q", "q", "d"] {
        send_request(&mut editor, |reply| GuiRequest::Key {
            input: key_input(key),
            reply,
        })
        .await
        .unwrap();
    }
    let recorded_before = editor.buffer().cursor().line();
    send_request(&mut editor, |reply| GuiRequest::Scroll {
        pane: 0,
        lines: 5,
        reply,
    })
    .await
    .unwrap();
    assert_eq!(first_line(&editor, 0), 5, "the other pane scrolled");
    assert_eq!(focused_pane(&editor), Some(1), "focus is untouched");
    assert!(editor.is_recording_macro());
    assert!(!editor.input_state().is_normal(), "operator still pending");
    assert_eq!(editor.buffer().cursor().line(), recorded_before);

    // Up again, in a mode that would not take Ctrl-Y (Insert).
    editor.set_mode(Mode::Insert);
    send_request(&mut editor, |reply| GuiRequest::Scroll {
        pane: 0,
        lines: -3,
        reply,
    })
    .await
    .unwrap();
    assert_eq!(first_line(&editor, 0), 2);
    assert_eq!(editor.mode(), Mode::Insert);

    // The focused pane keeps the cursor inside its viewport, like Ctrl-E.
    editor.set_mode(Mode::Normal);
    editor.reset_input_state();
    send_request(&mut editor, |reply| GuiRequest::Scroll {
        pane: 1,
        lines: 10,
        reply,
    })
    .await
    .unwrap();
    assert_eq!(first_line(&editor, 1), 10);
    assert!(editor.buffer().cursor().line() >= 10);

    let missing = send_request(&mut editor, |reply| GuiRequest::Scroll {
        pane: 9,
        lines: 1,
        reply,
    })
    .await;
    assert!(missing.is_err());
}

#[test]
fn snapshot_projects_the_real_split_tree() {
    let mut editor = Editor::with_content("one\ntwo\nthree\n");
    editor.init_window_manager(100, 30);
    editor.split_window_vertical();
    editor.focus_next_window();
    editor.split_window_horizontal();

    let view = snapshot(&editor, 3);

    assert_eq!(view.panes.len(), 3);
    assert_eq!(view.panes.iter().filter(|pane| pane.focused).count(), 1);
    assert!(matches!(
        view.layout,
        GuiLayoutNode::Split {
            direction,
            second,
            ..
        } if direction == "vertical" && matches!(*second, GuiLayoutNode::Split { ref direction, .. } if direction == "horizontal")
    ));
}

/// Windows share the editor's current buffer, as in the terminal UI. An
/// unfocused pane must show what the user gets after focusing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn every_split_pane_shows_the_current_buffer_after_buffer_switches() {
    let directory = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(directory.path()).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join("util.rs"), "pub fn util() {}\n").unwrap();
    std::fs::write(root.join("long.txt"), "long\n").unwrap();
    let mut editor = Editor::default();
    editor.init_window_manager(100, 30);
    editor.open_file(root.join("main.rs")).unwrap();
    editor.open_file(root.join("util.rs")).unwrap();
    editor.open_file(root.join("main.rs")).unwrap();

    let pane_files = |editor: &Editor| -> Vec<(String, String)> {
        snapshot(editor, 1)
            .panes
            .iter()
            .map(|pane| {
                let text = pane.lines[0]
                    .segments
                    .iter()
                    .map(|segment| segment.text.as_str())
                    .collect();
                (pane.file_name.clone(), text)
            })
            .collect()
    };
    let main = ("main.rs".to_string(), "fn main() {}".to_string());

    editor.split_window_vertical();
    assert_eq!(pane_files(&editor), vec![main.clone(), main.clone()]);

    editor.focus_next_window();
    assert_eq!(pane_files(&editor), vec![main.clone(), main.clone()]);

    editor.focus_prev_window();
    editor.open_file(root.join("long.txt")).unwrap();
    let long = ("long.txt".to_string(), "long".to_string());
    assert_eq!(pane_files(&editor), vec![long.clone(), long.clone()]);

    editor.focus_next_window();
    assert_eq!(pane_files(&editor), vec![long.clone(), long]);
    let view = snapshot(&editor, 1);
    assert!(view
        .panes
        .iter()
        .all(|pane| pane.buffer_id == editor.buffer().id()));
}

#[test]
fn publish_gate_skips_idle_frames_and_emits_dirty_state_once() {
    let mut editor = Editor::with_content("hello\n");
    let mut revision = 1;
    let mut previous = snapshot(&editor, revision);
    let mut render_version = editor.render_input_version();
    let (updates, receiver) = watch::channel(None);
    let mut projection_cache = GuiProjectionCache::default();

    publish_if_changed(
        &editor,
        &mut revision,
        &mut previous,
        &mut render_version,
        &updates,
        &mut projection_cache,
    );
    assert!(receiver.borrow().is_none());

    editor.set_status_message("saved");
    editor.mark_dirty();
    publish_if_changed(
        &editor,
        &mut revision,
        &mut previous,
        &mut render_version,
        &updates,
        &mut projection_cache,
    );
    assert_eq!(
        receiver.borrow().as_ref().map(|view| view.revision),
        Some(2)
    );

    updates.send_replace(None);
    publish_if_changed(
        &editor,
        &mut revision,
        &mut previous,
        &mut render_version,
        &updates,
        &mut projection_cache,
    );
    assert!(receiver.borrow().is_none());
}

#[test]
fn publish_gate_emits_quit_state_without_a_render_change() {
    let mut editor = Editor::with_content("hello\n");
    let mut revision = 1;
    let mut previous = snapshot(&editor, revision);
    let mut render_version = editor.render_input_version();
    let initial_render_version = render_version;
    let (updates, receiver) = watch::channel(None);
    let mut projection_cache = GuiProjectionCache::default();

    editor.quit();
    assert_eq!(editor.render_input_version(), initial_render_version);

    publish_if_changed(
        &editor,
        &mut revision,
        &mut previous,
        &mut render_version,
        &updates,
        &mut projection_cache,
    );

    let update = receiver.borrow();
    let update = update.as_ref().expect("quit snapshot should be published");
    assert!(update.should_quit);
    assert_eq!(update.revision, 2);
}

#[test]
fn snapshot_projects_ai_safety_controls() {
    let mut editor = Editor::new();
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();
    assert!(editor.set_ai_chat_yolo_mode(true));
    assert!(
        editor.set_ai_chat_comprehension_policy(ovim_core::editor::ComprehensionPolicy::Commit,)
    );

    let chat = snapshot(&editor, 1).ai_chat.expect("chat projection");
    assert!(chat.yolo_mode);
    assert_eq!(chat.comprehension_policy, "commit");
    assert!(chat.comprehension_checkpoint.is_none());
}

#[test]
fn vector_feedback_opens_chat_and_preserves_an_existing_draft() {
    let mut editor = Editor::with_content("documentsize 24x24\n");
    editor.set_file_path("icons/close.STROK".to_string());
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();
    editor.ai_state.chat.as_mut().unwrap().input = "Keep this context.".to_string();

    draft_vector_feedback(&mut editor, "Make the stroke feel less heavy.").unwrap();

    assert_eq!(editor.mode(), Mode::AiChat);
    let input = &editor.ai_state.chat.as_ref().unwrap().input;
    assert!(input.starts_with("Keep this context.\n\n"));
    assert!(input.contains("Vector review for `close.STROK`"));
    assert!(input.contains("Make the stroke feel less heavy."));
    assert_eq!(editor.ai_chat_input_cursor(), input.len());
}

#[test]
fn vector_feedback_rejects_non_strok_buffers() {
    let mut editor = Editor::with_content("hello\n");
    editor.set_file_path("notes.txt".to_string());
    assert!(draft_vector_feedback(&mut editor, "change this").is_err());
    assert!(editor.ai_state.chat.is_none());
}

#[test]
fn snapshot_projects_claude_tool_summaries_and_live_status() {
    let mut editor = Editor::new();
    editor
        .open_ai_chat(ovim_core::ai::chat_types::ChatOpts::default())
        .unwrap();
    let call = ovim_core::ai::chat_types::ToolCallInfo {
        id: "toolu_bash_1".into(),
        name: "Bash".into(),
        arguments: serde_json::json!({
            "command": "cargo test -p ovim-core",
            "description": "Run core tests"
        }),
    };
    let key = {
        let chat = editor.ai_state.chat.as_ref().unwrap();
        (chat.origin_buffer_id, chat.opts.name.clone())
    };
    let conv = editor
        .ai_state
        .conversations
        .get_mut(&key)
        .expect("active conversation");
    conv.append_assistant_message_with_tools(String::new(), "claude".into(), vec![call.clone()]);
    conv.append_tool_result("toolu_bash_1".into(), "ok".into());
    if let Some(chat) = editor.ai_state.chat.as_mut() {
        chat.waiting = true;
        chat.streaming_tool_calls.push(call);
    }

    let chat = snapshot(&editor, 1).ai_chat.expect("chat projection");
    assert_eq!(chat.live_status.as_deref(), Some("Run core tests…"));
    let assistant = chat
        .messages
        .iter()
        .find(|m| m.role == "assistant")
        .expect("assistant tool call message");
    assert_eq!(assistant.tools, vec!["Run core tests"]);
    let tool = chat
        .messages
        .iter()
        .find(|m| m.role == "tool")
        .expect("tool result message");
    assert_eq!(tool.tool_name.as_deref(), Some("Bash"));
    assert_eq!(tool.tool_summary.as_deref(), Some("Run core tests"));
}
