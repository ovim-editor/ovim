use super::qa::walkthrough_question_prompt;
use super::*;
use crate::ai::chat_types::ToolCallInfo;
use crate::ai::tools::ToolResult;
use crate::editor::ai_chat_state::{CodeExplanationContinuation, CodeExplanationExchange};
use crate::editor::code_explanation::{
    CodeExplanationPageView, CodeExplanationStep, MAX_WALKTHROUGH_CACHE_BYTES,
    MIN_UNCACHEABLE_WALKTHROUGH_FILE_BYTES,
};
use crate::editor::Editor;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

mod diff_prompt_tests {
    use super::*;

    #[test]
    fn diff_question_quotes_frozen_patch_and_paths() {
        let step = CodeExplanationStep::Diff {
            title: "Guard".into(),
            old_path: Some("before.rs".into()),
            new_path: Some("after.rs".into()),
            patch: Arc::from("--- before.rs\n+++ after.rs\n@@ -3,1 +7,1 @@\n-old\n+new\n"),
            focus: (4, 5),
            comment: "The new guard rejects empty input.".into(),
        };
        let prompt = walkthrough_question_prompt(1, &step, "What changed?");
        assert!(prompt.contains("before.rs → after.rs"));
        assert!(prompt.contains("> -old\n> +new"));
        assert!(prompt.contains("What changed?"));
    }
}

use crate::ai::chat_types::{ChatOpts, ProviderSteerUpdate, StreamChunk};

fn setup_editor() -> (tempfile::TempDir, Editor, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    git2::Repository::init(dir.path()).expect("init repository");
    let first = dir.path().join("first.rs");
    let second = dir.path().join("second.rs");
    std::fs::write(
        &first,
        (1..=50)
            .map(|line| format!("// first {line}\n"))
            .collect::<String>(),
    )
    .expect("first file");
    std::fs::write(
        &second,
        (1..=60)
            .map(|line| format!("// second {line}\n"))
            .collect::<String>(),
    )
    .expect("second file");

    let mut editor = Editor::default();
    editor.open_file(&first).expect("open first");
    editor
        .open_ai_chat(ChatOpts {
            allow_edits: true,
            ..Default::default()
        })
        .expect("open chat");
    let profile = editor.ai_state.active_profile.clone();
    editor
        .ai_state
        .config
        .profiles
        .get_mut(&profile)
        .expect("active profile")
        .scope
        .files = crate::ai::FileScope::Project;
    editor.set_viewport_height(24);
    (dir, editor, first, second)
}

fn call(steps: serde_json::Value) -> ToolCallInfo {
    ToolCallInfo {
        id: "explain-1".into(),
        name: "explain_with_codebase".into(),
        arguments: json!({ "steps": steps }),
    }
}

fn batch_continuation() -> Option<CodeExplanationContinuation> {
    Some(CodeExplanationContinuation::Tool(
        crate::editor::ai_chat_state::ToolExecutionContinuation::Batch {
            runtime_tool: None,
            runtime_turn: None,
            remaining_tool_calls: Vec::new(),
            model_name: "test".into(),
        },
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_centers_full_ranges_and_gui_scroll_chords_preserve_selection() {
    let (_dir, mut editor, first, _second) = setup_editor();
    std::fs::write(
        &first,
        (1..=100)
            .map(|i| format!("// row {i}\n"))
            .collect::<String>(),
    )
    .unwrap();
    // The invocation snapshot prefers the open buffer, so reload its contents.
    editor.buffer_mut().replace_content(
        &(1..=100)
            .map(|i| format!("// row {i}\n"))
            .collect::<String>(),
    );
    let result = editor.begin_code_explanation(
        call(json!([{
            "path": first.to_string_lossy(), "start_line": 40, "end_line": 43,
            "comment": "A complete range."
        }])),
        batch_continuation(),
    );
    if let Err((error, _)) = result {
        panic!("{error:?}");
    }
    let view = editor.ai_code_explanation_view().unwrap();
    assert!(
        matches!(view.page, CodeExplanationPageView::Code { ref path, .. } if path == "first.rs")
    );
    editor.position_code_explanation(14);
    assert_eq!(editor.scroll_offset(), 34);
    editor.position_code_explanation(3);
    assert_eq!(editor.scroll_offset(), 39);
    let selection = editor.ai_state.active_selection.clone().unwrap();
    for (key, expected) in [('e', 40), ('y', 39)] {
        crate::editor::input::InputHandler::handle_key_event(
            &mut editor,
            crate::KeyEvent::new(crate::KeyCode::Char(key), crate::Modifiers::CONTROL),
        )
        .unwrap();
        assert_eq!(editor.scroll_offset(), expected);
        let active = editor.ai_state.active_selection.as_ref().unwrap();
        assert_eq!(
            (active.start_line, active.end_line),
            (selection.start_line, selection.end_line)
        );
        assert!(editor.ai_chat_has_pending_code_explanation());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_position_counts_wrapped_rows_and_preserves_eof_visibility() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let source = (0..50)
        .map(|_| "abcdefghijklmnopqrst\n")
        .collect::<String>();
    editor.buffer_mut().replace_content(&source);
    if let Err((error, _)) = editor.begin_code_explanation(
        call(json!([{
            "path": "first.rs", "start_line": 48, "end_line": 50, "comment": "End of file."
        }])),
        batch_continuation(),
    ) {
        panic!("{error:?}");
    }
    editor.options.wrap = true;
    editor.render_cache.last_text_width = 10;
    editor.position_code_explanation(12);
    let map = editor.wrap_map().unwrap();
    let start = map.logical_to_visual(47);
    let end = map.logical_to_visual(50);
    let top = map.viewport_top_visual_row(editor.scroll_offset(), editor.scroll_subrow());
    assert_eq!(start - top, (12 - (end - start)) / 2);
    assert!(end - top <= 12);
    editor.position_code_explanation(2);
    assert_eq!(editor.scroll_offset(), 47);
    assert_eq!(editor.scroll_subrow(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn walkthrough_accepts_absolute_paths_under_an_approved_external_root() {
    let (_project, mut editor, _first, _second) = setup_editor();
    let external = tempfile::tempdir().unwrap();
    let source = external.path().join("external.rs");
    std::fs::write(&source, "fn external() {}\n").unwrap();
    editor
        .ai_state
        .chat
        .as_mut()
        .unwrap()
        .approved_external_roots
        .push(external.path().canonicalize().unwrap());

    let steps = editor
        .parse_code_explanation_steps(&json!({ "steps": [{
            "type": "code",
            "path": source,
            "start_line": 1,
            "comment": "This source is in an attached external root."
        }]}))
        .expect("approved absolute path should be accepted");

    assert!(matches!(
        &steps[0],
        CodeExplanationStep::Code { absolute_path, .. } if absolute_path == &source.canonicalize().unwrap()
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn walkthrough_rejects_unapproved_absolute_paths_with_actionable_guidance() {
    let (_project, editor, _first, _second) = setup_editor();
    let external = tempfile::NamedTempFile::new().unwrap();
    let error = editor
        .parse_code_explanation_steps(&json!({ "steps": [{
            "type": "code",
            "path": external.path(),
            "start_line": 1,
            "comment": "This source has not been approved."
        }]}))
        .unwrap_err();

    let ToolResult::Error(message) = error else {
        panic!("expected an error");
    };
    assert!(message.contains("Use read_file_at_path or list_files"));
}

#[tokio::test(flavor = "multi_thread")]
async fn escape_returns_to_step_and_thread_can_be_reopened_during_and_after_streaming() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([
        {"path": "first.rs", "start_line": 2, "comment": "First step."},
        {"path": "second.rs", "start_line": 2, "comment": "Second step."}
    ]));
    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("{error:?}");
    }
    // Seed a prior exchange and an active stream; stream events still go
    // through the same append/finish methods as a provider response.
    let pending = editor
        .ai_state
        .chat
        .as_mut()
        .unwrap()
        .pending_code_explanation
        .as_mut()
        .unwrap();
    pending.threads[0] = vec![
        CodeExplanationExchange {
            question: "Earlier?".into(),
            answer: "Earlier answer".into(),
            failed: false,
        },
        CodeExplanationExchange {
            question: "More?".into(),
            answer: "Part one".into(),
            failed: false,
        },
    ];
    pending.visible_exchange = Some(1);
    pending.interaction = CodeExplanationInteraction::Answering {
        step: 0,
        exchange: 1,
    };
    let key = |editor: &mut Editor, code| {
        crate::editor::input::InputHandler::handle_key_event(
            editor,
            crate::KeyEvent::new(code, crate::Modifiers::NONE),
        )
        .unwrap();
    };
    key(&mut editor, crate::KeyCode::Esc);
    let view = editor.ai_code_explanation_view().unwrap();
    assert_eq!(view.current, 1);
    assert!(matches!(
        view.discussion,
        CodeExplanationDiscussionView::Navigating {
            latest_answer: None,
            ..
        }
    ));
    assert!(editor.ai_code_explanation_answering());
    editor.append_code_explanation_answer(" and two");
    editor.finish_code_explanation_answer(None);
    assert!(matches!(
        editor.ai_code_explanation_view().unwrap().discussion,
        CodeExplanationDiscussionView::Navigating {
            latest_answer: None,
            ..
        }
    ));
    key(&mut editor, crate::KeyCode::Char('t'));
    assert!(
        matches!(editor.ai_code_explanation_view().unwrap().discussion,
        CodeExplanationDiscussionView::Navigating { latest_answer: Some(ref answer), .. } if answer == "Part one and two")
    );
    key(&mut editor, crate::KeyCode::Char('['));
    assert!(
        matches!(editor.ai_code_explanation_view().unwrap().discussion,
        CodeExplanationDiscussionView::Navigating { latest_question: Some(ref question), question_count: 1, exchange_total: 2, .. } if question == "Earlier?")
    );
    key(&mut editor, crate::KeyCode::Char(']'));
    key(&mut editor, crate::KeyCode::Right);
    key(&mut editor, crate::KeyCode::Char('t'));
    assert!(matches!(
        editor.ai_code_explanation_view().unwrap().discussion,
        CodeExplanationDiscussionView::Navigating {
            latest_answer: None,
            ..
        }
    ));
    key(&mut editor, crate::KeyCode::Left);
    key(&mut editor, crate::KeyCode::Char('t'));
    key(&mut editor, crate::KeyCode::Esc);
    assert_eq!(editor.ai_code_explanation_view().unwrap().current, 1);
    key(&mut editor, crate::KeyCode::Esc);
    assert!(!editor.ai_chat_has_pending_code_explanation());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn walkthrough_question_resumes_root_turn_and_remains_in_conversation() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([{
        "path": "first.rs",
        "start_line": 2,
        "comment": "The history handler maps alternate navigation keys."
    }]));
    let turn = editor
        .begin_ai_runtime_turn("explain the history handler")
        .unwrap();
    let runtime_tool = editor
        .ai_runtime_record_tool_intent(&turn, &tool_call)
        .unwrap();
    editor.ai_runtime_start_tool(&turn, &runtime_tool).unwrap();
    let (stream_tx, stream_rx) = tokio::sync::mpsc::unbounded_channel();
    let (steer_tx, mut steer_rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async { std::future::pending::<()>().await });
    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
    let chat = editor.ai_state.chat.as_mut().unwrap();
    chat.runtime_turn = Some(Box::new(turn.clone()));
    chat.streaming_content = Some(String::new());
    chat.pending_job = Some(crate::editor::ai_chat_state::PendingAiChatJob {
        receiver: stream_rx,
        task,
        profile_name: "test".into(),
        model_name: "test".into(),
        turn: Box::new(turn.clone()),
        branch_generation: 0,
        steer_tx: Some(steer_tx),
    });
    if let Err((error, _)) = editor.begin_code_explanation(
        tool_call,
        Some(CodeExplanationContinuation::Tool(
            crate::editor::ai_chat_state::ToolExecutionContinuation::Dynamic {
                runtime_tool,
                runtime_turn: turn,
                response: response_tx,
            },
        )),
    ) {
        panic!("could not start walkthrough: {error:?}");
    }

    let input = crate::editor::input::InputHandler::handle_key_event;
    input(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Char(' '), crate::Modifiers::NONE),
    )
    .unwrap();
    for character in "Why is k used here?".chars() {
        input(
            &mut editor,
            crate::KeyEvent::new(crate::KeyCode::Char(character), crate::Modifiers::NONE),
        )
        .unwrap();
    }
    input(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Enter, crate::Modifiers::NONE),
    )
    .unwrap();

    let ProviderSteerUpdate::Queue { id, content } = steer_rx.recv().await.unwrap() else {
        panic!("walkthrough question should steer the root turn")
    };
    assert!(content.contains("> Walkthrough page 1 · first.rs:2"));
    assert!(content.contains("Why is k used here?"));
    assert!(response_rx.await.unwrap().unwrap().text.contains("paused"));
    assert!(editor.ai_chat_has_pending_code_explanation());
    assert!(editor.ai_code_explanation_answering());
    assert_eq!(
        editor.ai_code_explanation_view().unwrap().answer_scroll,
        FOLLOW_LATEST_ANSWER,
        "a new answer should follow its latest streamed rows"
    );
    let profile = editor
        .ai_state
        .config
        .resolve_profile(&editor.ai_state.active_profile)
        .unwrap()
        .clone();
    let schema_has = |schemas: &[serde_json::Value], name: &str| {
        schemas.iter().any(|schema| {
            schema
                .get("name")
                .or_else(|| schema.pointer("/function/name"))
                .and_then(serde_json::Value::as_str)
                == Some(name)
        })
    };
    assert!(!schema_has(
        &editor.build_tool_schemas_for_chat(&profile),
        "edit_range"
    ));
    let mutation = ToolCallInfo {
        id: "edit-during-answer".into(),
        name: "edit_range".into(),
        arguments: json!({
            "path": "first.rs",
            "start_line": 2,
            "end_line": 2,
            "content": "// changed"
        }),
    };
    assert!(matches!(
        editor.dispatch_tool_call_with_approval(&mutation, None),
        crate::editor::ai_chat_tools::ToolDispatchOutcome::Completed(
            ToolResult::Error(ref error)
        ) if error.contains("unavailable while answering a walkthrough question")
    ));

    stream_tx
        .send(StreamChunk::SteerAccepted {
            id,
            content: content.clone(),
        })
        .unwrap();
    stream_tx
        .send(StreamChunk::Content(
            "It is an alternate key only while history has focus.".into(),
        ))
        .unwrap();
    stream_tx.send(StreamChunk::Done).unwrap();
    assert!(editor.poll_pending_ai_chat_job());

    let view = editor.ai_code_explanation_view().unwrap();
    assert!(matches!(
        view.discussion,
        CodeExplanationDiscussionView::Navigating {
            question_count: 1,
            exchange_total: 1,
            latest_question: Some(ref question),
            latest_answer: Some(ref answer),
            latest_failed: false,
        } if question == "Why is k used here?"
            && answer == "It is an alternate key only while history has focus."
    ));
    assert_eq!(
        editor.ai_chat_activity(),
        crate::editor::AiChatActivity::WaitingCodeExplanation
    );
    assert_eq!(
        editor.status_message(),
        "Walkthrough answer ready — t opens thread; Esc returns to step; Enter continues"
    );
    let messages = editor.ai_chat_messages();
    assert!(messages.iter().any(
        |message| message.role == crate::ai::chat_types::ChatRole::User
            && message.content == content
    ));
    assert!(messages.iter().any(|message| {
        message.role == crate::ai::chat_types::ChatRole::Assistant
            && message.content == "It is an alternate key only while history has focus."
    }));
    assert!(schema_has(
        &editor.build_tool_schemas_for_chat(&profile),
        "edit_range"
    ));

    input(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Char(' '), crate::Modifiers::NONE),
    )
    .unwrap();
    for character in "What focus transition enables it?".chars() {
        input(
            &mut editor,
            crate::KeyEvent::new(crate::KeyCode::Char(character), crate::Modifiers::NONE),
        )
        .unwrap();
    }
    input(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Enter, crate::Modifiers::NONE),
    )
    .unwrap();
    let replacement = {
        let chat = editor.ai_state.chat.as_mut().unwrap();
        let previous = chat.pending_job.take().expect("second question job");
        previous.task.abort();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(async { std::future::pending::<()>().await });
        chat.pending_job = Some(crate::editor::ai_chat_state::PendingAiChatJob {
            receiver: rx,
            task,
            profile_name: previous.profile_name.clone(),
            model_name: previous.model_name.clone(),
            turn: previous.turn.clone(),
            branch_generation: previous.branch_generation,
            steer_tx: None,
        });
        tx
    };
    replacement
        .send(StreamChunk::Content(
            "Up moves focus from the first composer row into history.".into(),
        ))
        .unwrap();
    replacement.send(StreamChunk::Done).unwrap();
    assert!(editor.poll_pending_ai_chat_job());
    assert!(matches!(
        editor.ai_code_explanation_view().unwrap().discussion,
        CodeExplanationDiscussionView::Navigating {
            question_count: 2,
            exchange_total: 2,
            latest_question: Some(ref question),
            latest_answer: Some(ref answer),
            latest_failed: false,
        } if question == "What focus transition enables it?"
            && answer == "Up moves focus from the first composer row into history."
    ));

    assert!(editor.finish_code_explanation(false));
    assert!(!editor.ai_chat_has_pending_code_explanation());
    assert!(editor
        .ai_chat_messages()
        .iter()
        .any(|message| message.content.contains("Why is k used here?")));
}

#[test]
fn safe_range_reserves_space_for_the_walkthrough_card() {
    let mut editor = Editor::default();
    editor.set_viewport_height(0);
    assert_eq!(editor.ai_code_explanation_safe_range_lines(), 40);
    editor.set_viewport_height(24);
    assert_eq!(editor.ai_code_explanation_safe_range_lines(), 14);
    editor.set_viewport_height(6);
    assert_eq!(editor.ai_code_explanation_safe_range_lines(), 1);
    editor.set_last_layout(
        crate::Rect {
            x: 0,
            y: 0,
            width: 80,
            height: 18,
        },
        0,
        72,
        0,
    );
    assert_eq!(editor.ai_code_explanation_safe_range_lines(), 8);
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_answer_scroll_controls_are_bounded_and_reset_between_steps() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([
        {
            "path": "first.rs",
            "start_line": 2,
            "comment": "The entry point validates the request."
        },
        {
            "path": "second.rs",
            "start_line": 7,
            "comment": "The handoff occurs here."
        }
    ]));
    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("could not start walkthrough: {error:?}");
    }
    editor.render_cache.code_explanation_answer_max_scroll = 2;

    crate::editor::input::InputHandler::handle_key_event(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Down, crate::Modifiers::NONE),
    )
    .unwrap();
    assert_eq!(editor.ai_code_explanation_view().unwrap().answer_scroll, 1);
    for _ in 0..2 {
        crate::editor::input::mouse::handle_mouse_event(
            &mut editor,
            crate::MouseEvent {
                kind: crate::MouseEventKind::ScrollDown,
                column: 10,
                row: 5,
            },
        )
        .unwrap();
    }
    assert_eq!(editor.ai_code_explanation_view().unwrap().answer_scroll, 2);
    crate::editor::input::InputHandler::handle_key_event(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Up, crate::Modifiers::NONE),
    )
    .unwrap();
    assert_eq!(editor.ai_code_explanation_view().unwrap().answer_scroll, 1);

    assert!(editor.move_code_explanation(true));
    assert_eq!(editor.ai_code_explanation_view().unwrap().answer_scroll, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_opens_and_selects_each_step_without_retargeting_the_agent() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let original_target = editor.ai_state.chat.as_ref().unwrap().active_buffer_id;
    let tool_call = call(json!([
        {
            "path": "first.rs",
            "start_line": 2,
            "end_line": 4,
            "comment": "The entry point validates the request."
        },
        {
            "path": "second.rs",
            "start_line": 7,
            "comment": "The handoff occurs here."
        }
    ]));

    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("could not start walkthrough: {error:?}");
    }
    assert!(editor.ai_chat_has_pending_code_explanation());
    assert!(editor.buffer().file_path().is_none());
    assert_eq!(editor.buffer().line_text(1).as_deref(), Some("// first 2"));
    assert_eq!(editor.ai_code_explanation_view().unwrap().current, 1);
    let selection = editor.ai_state.active_selection.as_ref().unwrap();
    assert_eq!((selection.start_line, selection.end_line), (1, 3));
    assert_eq!(editor.scroll_offset(), 0);

    assert!(editor.move_code_explanation(true));
    assert!(editor.buffer().file_path().is_none());
    assert_eq!(editor.buffer().line_text(6).as_deref(), Some("// second 7"));
    assert_eq!(editor.ai_code_explanation_view().unwrap().current, 2);

    editor.finish_code_explanation(true);
    assert!(!editor.ai_chat_has_pending_code_explanation());
    assert_eq!(
        editor.ai_state.chat.as_ref().unwrap().active_buffer_id,
        original_target
    );
    assert!(editor.ai_state.active_selection.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_snapshot_tab_shows_source_file_name() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([
        {
            "path": "first.rs",
            "start_line": 2,
            "comment": "The entry point validates the request."
        },
        {
            "path": "second.rs",
            "start_line": 7,
            "comment": "The handoff occurs here."
        }
    ]));

    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("could not start walkthrough: {error:?}");
    }

    // The snapshot buffer stays pathless (no LSP identity, no save
    // target) but presents the source file's name instead of "[No Name]".
    assert!(editor.buffer().file_path().is_none());
    assert_eq!(editor.buffer().display_name(), Some("first.rs"));
    assert_eq!(editor.get_tab_title(editor.current_tab_index()), "first.rs");

    assert!(editor.move_code_explanation(true));
    assert_eq!(editor.buffer().display_name(), Some("second.rs"));
    assert_eq!(
        editor.get_tab_title(editor.current_tab_index()),
        "second.rs"
    );

    editor.finish_code_explanation(true);
    assert_eq!(editor.get_tab_title(editor.current_tab_index()), "first.rs");
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_keeps_invocation_snapshot_after_external_edit_and_delete() {
    let (_dir, mut editor, _first, second) = setup_editor();
    let original_buffer_count = editor.buffer_count();
    let tool_call = call(json!([
        {
            "path": "first.rs",
            "start_line": 2,
            "comment": "The first page gives the harness time to edit another file."
        },
        {
            "path": "second.rs",
            "start_line": 7,
            "comment": "This page must still use the version captured at invocation."
        }
    ]));

    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("walkthrough should start: {error:?}");
    }
    std::fs::write(&second, "replacement line 1\nreplacement line 2\n")
        .expect("replace source after capture");
    std::fs::remove_file(&second).expect("delete live source after replacement");

    assert!(editor.move_code_explanation(true));
    assert_eq!(editor.buffer().line_text(6).as_deref(), Some("// second 7"));
    assert_eq!(editor.buffer_count(), original_buffer_count + 1);

    assert!(editor.finish_code_explanation(false));
    assert_eq!(editor.buffer_count(), original_buffer_count);
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_snapshot_does_not_follow_later_unsaved_buffer_edits() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let source_buffer_id = editor.ai_state.chat.as_ref().unwrap().active_buffer_id;
    let tool_call = call(json!([{
        "path": "first.rs",
        "start_line": 2,
        "comment": "The walkthrough renders an immutable buffer snapshot."
    }]));

    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("walkthrough should start: {error:?}");
    }
    assert!(editor.ai_code_explanation_is_presenting_snapshot());
    editor
        .get_buffer_by_id_mut(source_buffer_id)
        .unwrap()
        .replace_all("changed after invocation\n");

    assert_eq!(editor.buffer().line_text(1).as_deref(), Some("// first 2"));
    assert_eq!(
        editor
            .get_buffer_by_id(source_buffer_id)
            .unwrap()
            .line_text(0)
            .as_deref(),
        Some("changed after invocation")
    );

    assert!(editor.finish_code_explanation(false));
    assert!(!editor.ai_code_explanation_is_presenting_snapshot());
}

#[tokio::test(flavor = "multi_thread")]
async fn concept_pages_and_code_pages_share_one_linear_sequence() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let original_target = editor.ai_state.chat.as_ref().unwrap().active_buffer_id;
    let tool_call = call(json!([
        {
            "type": "concept",
            "title": "Two layers of history",
            "body": "Input recall and conversation navigation are separate concerns."
        },
        {
            "type": "code",
            "path": "second.rs",
            "start_line": 7,
            "comment": "This line performs the navigation handoff."
        }
    ]));

    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("could not start walkthrough: {error:?}");
    }
    assert!(matches!(
        editor.ai_code_explanation_view().unwrap().page,
        CodeExplanationPageView::Concept { ref title, .. }
            if title == "Two layers of history"
    ));
    assert!(editor.ai_state.active_selection.is_none());

    assert!(editor.move_code_explanation(true));
    assert!(matches!(
        editor.ai_code_explanation_view().unwrap().page,
        CodeExplanationPageView::Code { start_line: 7, .. }
    ));
    assert!(editor.buffer().file_path().is_none());
    assert_eq!(editor.buffer().line_text(6).as_deref(), Some("// second 7"));
    assert!(editor.ai_state.active_selection.is_some());

    assert!(editor.move_code_explanation(false));
    assert!(matches!(
        editor.ai_code_explanation_view().unwrap().page,
        CodeExplanationPageView::Concept { .. }
    ));
    assert!(editor.ai_state.active_selection.is_none());
    assert_eq!(
        editor
            .ai_state
            .chat
            .as_ref()
            .unwrap()
            .pending_code_explanation
            .as_ref()
            .unwrap()
            .original_active_buffer_id,
        original_target,
        "the original agent target must remain available for completion"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn concept_page_overflow_requests_semantic_pagination() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    editor.set_last_layout(
        crate::Rect {
            x: 0,
            y: 0,
            width: 32,
            height: 16,
        },
        0,
        32,
        0,
    );
    let tool_call = call(json!([{
        "type": "concept",
        "title": "An overloaded introduction",
        "body": "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty twenty-one twenty-two twenty-three twenty-four twenty-five twenty-six twenty-seven twenty-eight twenty-nine thirty thirty-one thirty-two thirty-three thirty-four thirty-five thirty-six thirty-seven thirty-eight thirty-nine forty"
    }]));

    let error = editor
        .begin_code_explanation(tool_call, batch_continuation())
        .expect_err("dense concept page should fail")
        .0;
    let ToolResult::Error(error) = error else {
        panic!("expected tool error")
    };
    assert!(error.contains("concept body wraps to"), "{error}");
    assert!(error.contains("current maximum is 8"), "{error}");
    assert!(error.contains("focused concept pages"), "{error}");
    assert!(
        error.contains("rather than truncating or compressing"),
        "{error}"
    );
}

#[test]
fn concept_page_question_quotes_the_page_without_a_fake_code_range() {
    let prompt = walkthrough_question_prompt(
        0,
        &CodeExplanationStep::Concept {
            title: "Two layers of history".into(),
            body: "Input recall and conversation navigation are separate.".into(),
        },
        "Which layer owns Up?",
    );

    assert!(prompt.contains("> Walkthrough page 1 · Concept: Two layers of history"));
    assert!(prompt.contains("> Input recall and conversation navigation are separate."));
    assert!(prompt.contains("Which layer owns Up?"));
    assert!(!prompt.contains(".rs:"));
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_controls_recover_after_visual_mode_corruption() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([
        {
            "path": "first.rs",
            "start_line": 2,
            "comment": "The entry point validates the request."
        },
        {
            "path": "second.rs",
            "start_line": 7,
            "comment": "The handoff occurs here."
        }
    ]));
    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("could not start walkthrough: {error:?}");
    }

    // Before pointer gestures were made inert, dragging over walkthrough
    // code could switch the editor to Visual mode and bypass AiChat input.
    editor.set_mode(crate::mode::Mode::Visual);
    crate::editor::input::InputHandler::handle_key_event(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Right, crate::Modifiers::NONE),
    )
    .unwrap();
    assert_eq!(editor.mode(), crate::mode::Mode::AiChat);
    assert_eq!(editor.ai_code_explanation_view().unwrap().current, 2);

    editor.set_mode(crate::mode::Mode::Visual);
    crate::editor::input::InputHandler::handle_key_event(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Esc, crate::Modifiers::NONE),
    )
    .unwrap();
    assert!(!editor.ai_chat_has_pending_code_explanation());
}

#[tokio::test(flavor = "multi_thread")]
async fn ignored_walkthrough_keys_preserve_the_pinned_viewport() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([
        {
            "path": "first.rs",
            "start_line": 2,
            "comment": "The entry point validates the request."
        },
        {
            "path": "second.rs",
            "start_line": 7,
            "comment": "The handoff occurs here."
        }
    ]));
    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("could not start walkthrough: {error:?}");
    }
    crate::editor::input::InputHandler::handle_key_event(
        &mut editor,
        crate::KeyEvent::new(crate::KeyCode::Right, crate::Modifiers::NONE),
    )
    .unwrap();
    let pinned_offset = editor.scroll_offset();
    assert_eq!(pinned_offset, 0);

    // Repeating an ignored key used to consume the initial viewport pin and
    // then let the shared scrolloff pass pull the selection toward center.
    for code in [crate::KeyCode::Up, crate::KeyCode::Down, crate::KeyCode::Up] {
        crate::editor::input::InputHandler::handle_key_event(
            &mut editor,
            crate::KeyEvent::new(code, crate::Modifiers::NONE),
        )
        .unwrap();
        assert_eq!(editor.scroll_offset(), pinned_offset);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_pointer_gestures_cannot_enter_visual_mode() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([{
        "path": "first.rs",
        "start_line": 2,
        "comment": "The entry point validates the request."
    }]));
    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("could not start walkthrough: {error:?}");
    }

    // Simulate a drag already in progress when the walkthrough takes over.
    editor.set_mode(crate::mode::Mode::Visual);
    editor.render_cache.mouse_state.is_dragging = true;
    editor.render_cache.mouse_state.drag_origin = Some((0, 0));
    crate::editor::input::mouse::handle_mouse_event(
        &mut editor,
        crate::MouseEvent {
            kind: crate::MouseEventKind::Drag(crate::MouseButton::Left),
            column: 10,
            row: 5,
        },
    )
    .unwrap();

    assert_eq!(editor.mode(), crate::mode::Mode::AiChat);
    assert!(!editor.render_cache.mouse_state.is_dragging);
    assert!(editor.render_cache.mouse_state.drag_origin.is_none());
    assert!(editor.ai_chat_has_pending_code_explanation());
}

#[tokio::test(flavor = "multi_thread")]
async fn cached_replay_keeps_source_syntax_and_restores_the_lsp_target() {
    let (_dir, mut editor, first, _second) = setup_editor();
    let source_buffer_id = editor.ai_state.chat.as_ref().unwrap().active_buffer_id;
    let tool_call = call(json!([{
        "path": "first.rs",
        "start_line": 2,
        "comment": "The cached replay must preserve this source version."
    }]));
    editor
        .conversation_mut()
        .unwrap()
        .append_assistant_message_with_tools(String::new(), "test".into(), vec![tool_call.clone()]);

    if let Err((error, _)) = editor.begin_code_explanation(tool_call.clone(), batch_continuation())
    {
        panic!("walkthrough should start: {error:?}");
    }
    assert!(editor.buffer().has_syntax_highlighting());
    assert!(!editor.lsp.state.needs_lsp_init);
    assert_eq!(
        editor.ai_state.chat.as_ref().unwrap().active_buffer_id,
        source_buffer_id
    );
    assert!(editor.finish_code_explanation(false));
    assert!(editor.lsp.state.needs_lsp_init);

    editor
        .get_buffer_by_id_mut(source_buffer_id)
        .unwrap()
        .replace_all("changed after the walkthrough\n");
    std::fs::remove_file(first).expect("cached replay must survive source deletion");
    assert!(editor.replay_code_explanation(&tool_call.id));
    assert_eq!(editor.buffer().line_text(1).as_deref(), Some("// first 2"));
    assert!(editor.buffer().has_syntax_highlighting());
    assert!(!editor.lsp.state.needs_lsp_init);
    assert_eq!(
        editor.ai_state.chat.as_ref().unwrap().active_buffer_id,
        source_buffer_id
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_cache_evicts_oldest_tutorial_before_exceeding_ten_megabytes() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let make_steps = |prefix: &str| {
        ["a.rs", "b.rs"]
            .into_iter()
            .map(|name| CodeExplanationStep::Code {
                path: name.into(),
                absolute_path: PathBuf::from(format!("{prefix}-{name}")),
                snapshot: Some(Arc::from("x".repeat(3 * 1024 * 1024))),
                start_line: 1,
                end_line: 1,
                comment: "Cached source.".into(),
            })
            .collect::<Vec<_>>()
    };

    editor.retain_code_explanation_steps("older", &make_steps("older"));
    editor.retain_code_explanation_steps("newer", &make_steps("newer"));

    let chat = editor.ai_state.chat.as_ref().unwrap();
    assert_eq!(chat.code_explanation_cache.len(), 1);
    assert_eq!(chat.code_explanation_cache[0].tool_call_id, "newer");
    assert_eq!(chat.code_explanation_cache_bytes, 6 * 1024 * 1024);
    assert!(chat.code_explanation_cache_bytes <= MAX_WALKTHROUGH_CACHE_BYTES);
}

#[tokio::test(flavor = "multi_thread")]
async fn five_megabyte_files_are_read_on_demand_instead_of_retained() {
    let (dir, mut editor, _first, _second) = setup_editor();
    let large = dir.path().join("large.rs");
    let mut original = b"// original large source\n".to_vec();
    original.resize(MIN_UNCACHEABLE_WALKTHROUGH_FILE_BYTES, b' ');
    std::fs::write(&large, original).unwrap();
    let tool_call = call(json!([{
        "path": "large.rs",
        "start_line": 1,
        "comment": "Large files are intentionally loaded only for the visible page."
    }]));
    editor
        .conversation_mut()
        .unwrap()
        .append_assistant_message_with_tools(String::new(), "test".into(), vec![tool_call.clone()]);

    if let Err((error, _)) = editor.begin_code_explanation(tool_call.clone(), batch_continuation())
    {
        panic!("large walkthrough should start: {error:?}");
    }
    let pending = editor
        .ai_state
        .chat
        .as_ref()
        .unwrap()
        .pending_code_explanation
        .as_ref()
        .unwrap();
    assert!(matches!(
        &pending.steps[0],
        CodeExplanationStep::Code { snapshot: None, .. }
    ));
    assert_eq!(
        editor
            .ai_state
            .chat
            .as_ref()
            .unwrap()
            .code_explanation_cache_bytes,
        0
    );
    assert_eq!(
        editor.buffer().line_text(0).as_deref(),
        Some("// original large source")
    );
    assert!(editor.finish_code_explanation(false));

    let mut replacement = b"// replacement read on replay\n".to_vec();
    replacement.resize(MIN_UNCACHEABLE_WALKTHROUGH_FILE_BYTES, b' ');
    std::fs::write(&large, replacement).unwrap();
    assert!(editor.replay_code_explanation(&tool_call.id));
    assert_eq!(
        editor.buffer().line_text(0).as_deref(),
        Some("// replacement read on replay")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn completed_walkthrough_replays_locally_without_changing_history() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([
        {
            "path": "first.rs",
            "start_line": 2,
            "end_line": 4,
            "comment": "The entry point validates the request."
        },
        {
            "path": "second.rs",
            "start_line": 7,
            "comment": "The handoff occurs here."
        }
    ]));
    let conversation = editor.conversation_mut().unwrap();
    conversation.append_assistant_message_with_tools(
        String::new(),
        "test".into(),
        vec![tool_call.clone()],
    );
    conversation.append_tool_result(
        tool_call.id.clone(),
        "User completed the code walkthrough (2 steps).".into(),
    );
    let history_len = editor.ai_chat_messages().len();

    assert!(editor.replay_code_explanation(&tool_call.id));
    assert_eq!(editor.ai_code_explanation_view().unwrap().total, 2);
    assert!(!editor.ai_chat_waiting());
    assert!(editor.advance_or_finish_code_explanation());
    assert!(editor.advance_or_finish_code_explanation());

    assert!(!editor.ai_chat_has_pending_code_explanation());
    assert_eq!(editor.ai_chat_messages().len(), history_len);
    assert!(!editor.ai_chat_waiting());
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_rejects_ranges_larger_than_the_live_safe_range() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([{
        "path": "first.rs",
        "start_line": 1,
        "end_line": 17,
        "comment": "Too broad."
    }]));

    let error = editor
        .begin_code_explanation(tool_call, batch_continuation())
        .expect_err("oversized range should fail")
        .0;
    let ToolResult::Error(error) = error else {
        panic!("expected tool error")
    };
    assert!(error.contains("maximum is 14"), "{error}");
    assert!(error.contains("first.rs:1-17"), "{error}");
    assert!(!editor.ai_chat_has_pending_code_explanation());
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_rejects_logical_ranges_that_overflow_after_wrapping() {
    let (dir, mut editor, _first, _second) = setup_editor();
    let wrapped = dir.path().join("wrapped.rs");
    std::fs::write(
        &wrapped,
        (1..=20)
            .map(|line| format!("// line {line} has enough words to wrap several times\n"))
            .collect::<String>(),
    )
    .unwrap();
    editor.options.wrap = true;
    editor.set_last_layout(
        crate::Rect {
            x: 0,
            y: 0,
            width: 24,
            height: 24,
        },
        4,
        12,
        0,
    );
    let tool_call = call(json!([{
        "path": "wrapped.rs",
        "start_line": 1,
        "end_line": 4,
        "comment": "A logically short but visually tall range."
    }]));

    let error = editor
        .begin_code_explanation(tool_call, batch_continuation())
        .expect_err("wrapped range should fail")
        .0;
    let ToolResult::Error(error) = error else {
        panic!("expected tool error")
    };
    assert!(error.contains("visual rows"), "{error}");
    assert!(error.contains("maximum 14"), "{error}");
    assert!(error.contains("wrapped.rs:1-4"), "{error}");
    assert!(error.contains("Suggested safe endpoint"), "{error}");
    assert!(error.contains("Longest wrapped lines"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_validation_uses_the_full_width_that_replaces_chat() {
    let (dir, mut editor, _first, _second) = setup_editor();
    let wide = dir.path().join("wide.rs");
    std::fs::write(
        &wide,
        (1..=4)
            .map(|line| format!("// {line} {}\n", "word ".repeat(10)))
            .collect::<String>(),
    )
    .unwrap();
    editor.options.wrap = true;
    editor.set_last_layout(
        crate::Rect {
            x: 0,
            y: 0,
            width: 30,
            height: 24,
        },
        4,
        10,
        0,
    );
    editor.render_cache.last_chat_area = Some(crate::Rect {
        x: 30,
        y: 0,
        width: 50,
        height: 24,
    });
    let tool_call = call(json!([{
        "path": "wide.rs",
        "start_line": 1,
        "end_line": 4,
        "comment": "Four related declarations form one cohesive block."
    }]));

    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("full-width walkthrough should fit: {error:?}");
    }
    assert!(editor.ai_chat_has_pending_code_explanation());
}

#[tokio::test(flavor = "multi_thread")]
async fn source_metrics_prefer_unsaved_buffer_content_over_disk() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    editor
        .buffer_mut()
        .replace_all("an unsaved line that wraps\nsecond line\n");
    let path = PathBuf::from(editor.buffer().file_path().unwrap());
    let snapshot = editor.capture_code_explanation_source(&path).unwrap();

    let metrics = editor.code_explanation_source_metrics(&snapshot, 1, 1, Some(8));

    assert_eq!(metrics.line_count, 3);
    assert!(metrics.visual_rows.unwrap() > 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn enter_advances_before_it_completes_the_walkthrough() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    let tool_call = call(json!([
        {
            "path": "first.rs",
            "start_line": 2,
            "comment": "First concept."
        },
        {
            "path": "second.rs",
            "start_line": 7,
            "comment": "Second concept."
        }
    ]));
    if let Err((error, _)) = editor.begin_code_explanation(tool_call, batch_continuation()) {
        panic!("could not start walkthrough: {error:?}");
    }

    assert!(editor.advance_or_finish_code_explanation());
    assert_eq!(editor.ai_code_explanation_view().unwrap().current, 2);
    assert!(editor.ai_chat_has_pending_code_explanation());

    assert!(editor.advance_or_finish_code_explanation());
    assert!(!editor.ai_chat_has_pending_code_explanation());
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_rejects_comments_that_cannot_fit_in_the_card() {
    let (_dir, mut editor, _first, _second) = setup_editor();
    editor.set_last_layout(
        crate::Rect {
            x: 0,
            y: 0,
            width: 32,
            height: 24,
        },
        0,
        32,
        0,
    );
    let tool_call = call(json!([{
        "path": "first.rs",
        "start_line": 1,
        "comment": "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty twenty-one twenty-two twenty-three twenty-four twenty-five twenty-six twenty-seven twenty-eight"
    }]));

    let error = editor
        .begin_code_explanation(tool_call, batch_continuation())
        .expect_err("long comment should fail")
        .0;
    let ToolResult::Error(error) = error else {
        panic!("expected tool error")
    };
    assert!(error.contains("comment wraps to"), "{error}");
    assert!(error.contains("within 5 rows"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn walkthrough_schema_contains_structured_steps_and_live_range_guidance() {
    let (_dir, editor, _first, _second) = setup_editor();
    let profile = editor
        .ai_state
        .config
        .resolve_profile(&editor.ai_state.active_profile)
        .unwrap();
    let schemas = editor.build_tool_schemas_for_chat(profile);
    let schema = schemas
        .iter()
        .find(|schema| schema["function"]["name"] == "explain_with_codebase")
        .expect("walkthrough schema");

    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("at most 14 visual code rows"));
    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("hides chat"));
    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("understanding depends on seeing concrete code locations in sequence"));
    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("revisit a line or range"));
    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("Do not use it for a short answer"));
    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("prerequisite before its consequence"));
    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("Do not select an entire function"));
    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("two new ideas"));
    let steps = &schema["function"]["parameters"]["properties"]["steps"];
    assert_eq!(steps["type"], "array");
    let concept = &steps["items"]["oneOf"][0];
    let code = &steps["items"]["oneOf"][1];
    assert_eq!(concept["required"], json!(["type", "title", "body"]));
    assert_eq!(
        code["required"],
        json!(["type", "path", "start_line", "comment"])
    );
    assert_eq!(concept["properties"]["type"]["const"], "concept");
    assert_eq!(code["properties"]["type"]["const"], "code");
    assert!(code["properties"]["end_line"].is_object());
    assert!(steps["description"]
        .as_str()
        .unwrap()
        .contains("single-line anchors"));
    assert!(steps["description"]
        .as_str()
        .unwrap()
        .contains("Repeating a range is encouraged"));
    assert!(steps["description"]
        .as_str()
        .unwrap()
        .contains("smallest condition, assignment, call, or block"));
    assert!(steps["description"]
        .as_str()
        .unwrap()
        .contains("split it into two pages"));
    assert!(code["properties"]["end_line"]["description"]
        .as_str()
        .unwrap()
        .contains("smallest cohesive block"));
    assert!(code["properties"]["end_line"]["description"]
        .as_str()
        .unwrap()
        .contains("surrounding function"));
    assert!(code["properties"]["comment"]["description"]
        .as_str()
        .unwrap()
        .contains("exactly one easy-to-understand idea"));
    assert!(code["properties"]["comment"]["description"]
        .as_str()
        .unwrap()
        .contains("front-load later details"));
    assert!(concept["properties"]["body"]["description"]
        .as_str()
        .unwrap()
        .contains("split it into consecutive concept pages"));
    assert!(steps["description"]
        .as_str()
        .unwrap()
        .contains("at most 12 wrapped body rows"));
    assert!(schema["function"]["description"]
        .as_str()
        .unwrap()
        .contains("pedagogical sequence would reduce cognitive load"));
}
