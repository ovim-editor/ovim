//! Side-panel, overlay, and prompt view-model projections for the native GUI.

use super::picker_preview;
use super::projection::display_column;
use super::types::*;
use crate::editor::Editor;
use crate::mode::Mode;
use std::path::Path;

const MAX_PICKER_ITEMS: usize = 24;
const MAX_COMPLETION_ITEMS: usize = 12;

pub(super) fn chat_setup(editor: &Editor) -> Option<GuiChatSetup> {
    if let Some(dialog) = editor.provider_choice_dialog() {
        let mut actions: Vec<GuiChatSetupAction> = dialog
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| GuiChatSetupAction {
                label: option.label.clone(),
                // Digits pick directly in core, so the button and the key agree.
                key: (index + 1).to_string(),
                detail: Some(option.detail.clone()),
            })
            .collect();
        actions.push(GuiChatSetupAction {
            label: "Not now".to_string(),
            key: "Escape".to_string(),
            detail: None,
        });
        return Some(GuiChatSetup {
            kind: "providerChoice".to_string(),
            title: "How should AI chat run?".to_string(),
            detail: "Pick how Ovim runs inference. You can change it later from the model picker."
                .to_string(),
            masked_input: None,
            input_cursor: None,
            error: None,
            actions,
        });
    }
    if let Some(summary) = editor.codex_auth_dialog_summary() {
        use ovim_core::editor::CodexAuthDialogPhase;
        let (title, detail, actions) = match summary.phase {
            CodexAuthDialogPhase::Offer => (
                "Sign in to Codex",
                summary.detail.unwrap_or_else(|| {
                    "Use your ChatGPT plan for Codex inference inside Ovim.".to_string()
                }),
                vec![
                    ("Sign in", "Enter"),
                    ("Use device code", "d"),
                    ("Open browser", "b"),
                    ("Not now", "Escape"),
                ],
            ),
            CodexAuthDialogPhase::CheckingAccount => (
                "Checking Codex sign-in",
                "Checking sign-in with the installed Codex CLI."
                    .to_string(),
                vec![("Cancel", "Escape")],
            ),
            CodexAuthDialogPhase::StartingBrowser => (
                "Starting Codex sign-in",
                "Waiting for Codex to provide the browser sign-in link.".to_string(),
                vec![("Cancel", "Escape")],
            ),
            CodexAuthDialogPhase::PreparingDeviceCode => (
                "Preparing device sign-in",
                "Requesting a one-time code for SSH or a headless machine.".to_string(),
                vec![("Cancel", "Escape")],
            ),
            CodexAuthDialogPhase::WaitingForDeviceCode => (
                "Finish Codex device sign-in",
                format!(
                    "Open {} and enter the one-time code {}. Continue only if you started this login in Ovim.",
                    summary
                        .authorize_url
                        .as_deref()
                        .unwrap_or("the OpenAI device sign-in page"),
                    summary.user_code.as_deref().unwrap_or("shown by Ovim")
                ),
                vec![("Cancel", "Escape")],
            ),
            CodexAuthDialogPhase::WaitingForBrowser => (
                "Finish sign-in in your browser",
                "Ovim will continue automatically when OpenAI sign-in succeeds.".to_string(),
                vec![("Reopen browser", "o"), ("Cancel", "Escape")],
            ),
            CodexAuthDialogPhase::Error => (
                "Codex sign-in needs attention",
                summary.detail.unwrap_or_else(|| {
                    "Codex sign-in failed; your draft is preserved.".to_string()
                }),
                vec![
                    ("Try again", "Enter"),
                    ("Use device code", "d"),
                    ("Open browser", "b"),
                    ("Cancel", "Escape"),
                ],
            ),
        };
        return Some(GuiChatSetup {
            kind: "codexAuth".to_string(),
            title: title.to_string(),
            detail,
            masked_input: None,
            input_cursor: None,
            error: None,
            actions: actions
                .into_iter()
                .map(|(label, key)| GuiChatSetupAction {
                    label: label.to_string(),
                    key: key.to_string(),
                    ..Default::default()
                })
                .collect(),
        });
    }

    let (input, cursor, error, environment_override) = editor.ai_chat_exa_setup_summary()?;
    let cursor = input[..cursor.min(input.len())].chars().count();
    Some(GuiChatSetup {
        kind: "exaKey".to_string(),
        title: "Enable web search".to_string(),
        detail: if environment_override {
            "EXA_API_KEY is set in the environment. Update or unset it there to replace it."
                .to_string()
        } else {
            "Paste an Exa API key to enable live web search, or skip this optional setup."
                .to_string()
        },
        masked_input: Some("•".repeat(input.chars().count())),
        input_cursor: Some(cursor),
        error,
        actions: vec![
            GuiChatSetupAction {
                label: "Save key".to_string(),
                key: "Enter".to_string(),
                ..Default::default()
            },
            GuiChatSetupAction {
                label: "Not now".to_string(),
                key: "Escape".to_string(),
                ..Default::default()
            },
        ],
    })
}

pub(super) fn prompt(editor: &Editor) -> Option<GuiPrompt> {
    match editor.mode() {
        Mode::Command => Some(GuiPrompt {
            prefix: ":".to_string(),
            text: editor.command_line().to_string(),
            cursor: editor.command_cursor(),
        }),
        Mode::Search => Some(GuiPrompt {
            prefix: if editor.search_forward() { "/" } else { "?" }.to_string(),
            text: editor.search_buffer().to_string(),
            cursor: editor.search_cursor(),
        }),
        Mode::RenameInput => Some(GuiPrompt {
            prefix: "rename".to_string(),
            text: editor.rename_buffer().to_string(),
            cursor: editor.rename_cursor(),
        }),
        _ => None,
    }
}

pub(super) fn picker(editor: &Editor) -> Option<GuiPicker> {
    let picker = editor.picker()?;
    let title = match picker.mode() {
        crate::editor::PickerMode::FindFiles => "Find files",
        crate::editor::PickerMode::LiveGrep => "Search project",
        crate::editor::PickerMode::Custom => "Choose an action",
        crate::editor::PickerMode::Completion => "Completions",
        crate::editor::PickerMode::LspLocations => "Locations",
    };
    let title = picker.title().unwrap_or(title);
    let total = picker.filtered_result_count();
    let selected = picker.selected_index();
    let start = centered_window_start(selected, total, MAX_PICKER_ITEMS);
    let items = (start..total.min(start + MAX_PICKER_ITEMS))
        .filter_map(|index| picker.filtered_result(index).map(|item| (index, item)))
        .map(|(index, item)| GuiPickerItem {
            index,
            display: item.display.clone(),
            location: item.location.clone(),
            detail: if picker.is_symbol_search() {
                // `kind · container  file:line`
                let columns =
                    ovim_core::editor::project_nav::symbol_row_columns(item, picker.base_dir());
                Some(match &columns.container {
                    Some(container) => {
                        format!("{} \u{b7} {}  {}", columns.kind, container, columns.file)
                    }
                    None => format!("{}  {}", columns.kind, columns.file),
                })
            } else {
                item.content.clone()
            },
            matched: item.match_positions.clone(),
        })
        .collect();
    Some(GuiPicker {
        title: title.to_string(),
        query: picker.query().to_string(),
        file_filter: picker
            .has_file_filter()
            .then(|| picker.file_filter().to_string()),
        selected,
        total,
        items,
        shows_preview: picker_preview::shows_preview(picker),
        preview: picker_preview::picker_preview(editor),
    })
}

pub(super) fn signature_help(
    editor: &Editor,
    buffer: &crate::buffer::Buffer,
    tab_width: usize,
) -> Option<GuiSignatureHelp> {
    if editor.mode() != Mode::Insert {
        return None;
    }
    let signature = editor.signature_help()?;
    let (before, active, after) = signature.label_segments();
    let (line, column) = signature.anchor;
    Some(GuiSignatureHelp {
        before,
        active,
        after,
        documentation: signature
            .parameter_documentation
            .clone()
            .or_else(|| signature.documentation.clone()),
        signature_index: signature.signature_index,
        signature_count: signature.signature_count,
        line,
        display_column: display_column(buffer, line, column, tab_width),
    })
}

pub(super) fn completion(editor: &Editor) -> Option<GuiCompletion> {
    use ovim_core::editor::{
        completion_documentation_markdown, completion_item_is_deprecated, completion_kind_style,
        completion_row_text,
    };
    let menu = editor.completion_menu();
    if !menu.is_visible() {
        return None;
    }
    let window = menu.window(MAX_COMPLETION_ITEMS);
    Some(GuiCompletion {
        selected: menu.selected_index(),
        total: menu.len(),
        documentation: menu
            .selected_item()
            .and_then(completion_documentation_markdown),
        items: window
            .filter_map(|index| {
                let item = menu.get(index)?;
                let text = completion_row_text(item);
                let kind = completion_kind_style(item.kind);
                Some(GuiCompletionItem {
                    index,
                    label: item.label.clone(),
                    detail: Some(text.label_suffix).filter(|s| !s.is_empty()),
                    description: Some(text.description).filter(|s| !s.is_empty()),
                    kind: item.kind.map(|kind| format!("{kind:?}")),
                    kind_glyph: kind.glyph.to_string(),
                    kind_class: kind.class.name().to_string(),
                    deprecated: completion_item_is_deprecated(item),
                    matched: menu.matched_positions(index).to_vec(),
                })
            })
            .collect(),
    })
}

pub(super) fn file_tree(editor: &Editor) -> Option<GuiFileTree> {
    let tree = editor.file_tree();
    let selected = tree.selected_index();
    tree.is_visible().then(|| GuiFileTree {
        reveal_generation: tree.reveal_generation(),
        root: tree.root_name().to_string(),
        selected,
        items: tree
            .flattened()
            .iter()
            .enumerate()
            .map(|(index, node)| GuiFileTreeItem {
                index,
                name: node.name().to_string(),
                path: node.path().to_string_lossy().to_string(),
                depth: node.depth(),
                directory: node.is_dir(),
                expanded: node.is_expanded(),
            })
            .collect(),
    })
}

pub(super) fn ai_chat(editor: &Editor) -> Option<GuiAiChat> {
    (editor.mode() == Mode::AiChat).then(|| {
        let messages = editor.ai_chat_messages();
        let focus = editor.ai_chat_focus();
        let selected_index = (focus == ovim_core::ai::chat_types::ChatFocus::MessageHistory)
            .then(|| editor.ai_chat_history_selected_index())
            .flatten();
        let start = selected_index
            .map(|selected| centered_window_start(selected, messages.len(), 40))
            .unwrap_or_else(|| messages.len().saturating_sub(40));
        let (conversation_instance, message_node_ids) = editor
            .ai_state
            .chat
            .as_ref()
            .and_then(|chat| {
                editor
                    .ai_state
                    .conversations
                    .get(&(chat.origin_buffer_id, chat.opts.name.clone()))
            })
            .map(|conversation| {
                (
                    conversation.instance_id(),
                    conversation.node_ids_for_active_branch().to_vec(),
                )
            })
            .unwrap_or_default();
        let tool_calls_by_id = messages
            .iter()
            .flat_map(|message| message.tool_calls.iter())
            .map(|tool| (tool.id.as_str(), tool))
            .collect::<std::collections::HashMap<_, _>>();
        let selected_queued_id = editor.ai_chat_history_selected_queued_id();
        GuiAiChat {
            external_agent: editor.ai_chat_uses_external_agent(),
            external_question: editor.ai_chat_has_external_question(),
            profile: editor.ai_chat_effective_profile(),
            model: editor.ai_chat_selected_model().to_string(),
            pending_diff_comments: editor.pending_diff_comments().map(|c| c.message()),
            pending_code_attachment: editor.ai_chat_pending_code_attachment().map(|attachment| {
                GuiCodeAttachment {
                    buffer_id: attachment.buffer_id,
                    label: attachment.label(),
                    start_line: attachment.start_line,
                    start_column: attachment.start_column,
                    end_line: attachment.end_line,
                    end_column: attachment.end_column,
                    linewise: attachment.linewise,
                }
            }),
            profiles: editor.ai_chat_model_options(),
            reasoning_effort: editor.ai_chat_reasoning_effort(),
            reasoning_effort_selection: editor.ai_chat_reasoning_effort_selection(),
            reasoning_effort_default: editor.ai_chat_default_reasoning_effort(),
            reasoning_efforts: editor
                .ai_chat_reasoning_efforts()
                .iter()
                .map(|effort| (*effort).to_string())
                .collect(),
            permission_mode: editor.ai_chat_permission_mode().map(str::to_owned),
            permission_modes: editor.ai_chat_pickable_permission_modes(),
            yolo_mode: editor.ai_chat_yolo_mode(),
            shell_allowed: editor.ai_chat_shell_allowed_session(),
            comprehension_policy: editor.ai_chat_comprehension_policy().as_str().to_string(),
            comprehension_checkpoint: editor
                .ai_chat_comprehension_checkpoint_summary()
                .map(str::to_string),
            activity: editor.ai_chat_activity().as_str().to_string(),
            live_status: editor.ai_chat_live_status(),
            waiting: editor.ai_chat_waiting(),
            input: editor.ai_chat_input().to_string(),
            input_cursor: editor.ai_chat_input_cursor(),
            pending_images: projected_image_names(editor.ai_chat_pending_images()),
            queued_inputs: editor
                .ai_chat_queued_inputs()
                .map(|item| GuiQueuedChatInput {
                    id: item.id,
                    kind: match item.kind {
                        ovim_core::editor::QueuedChatInputKind::Steer => "steer",
                        ovim_core::editor::QueuedChatInputKind::FollowUp => "followUp",
                        ovim_core::editor::QueuedChatInputKind::Command => "command",
                    }
                    .to_string(),
                    content: truncate_panel_text(&item.content, 8_000),
                    image_count: item.images.len(),
                    has_code_attachment: item.code_attachment.is_some()
                        || item.diff_comments.is_some(),
                    selected: selected_queued_id == Some(item.id),
                })
                .collect(),
            setup: chat_setup(editor),
            messages: messages[start..]
                .iter()
                .enumerate()
                .map(|(offset, message)| {
                    let (attachment, visible_content) =
                        ovim_core::editor::split_code_attachment_message(&message.content)
                            .map(|(label, content)| (Some(label), content))
                            .unwrap_or((None, message.content.as_str()));
                    GuiChatMessage {
                        index: start + offset,
                        selected: selected_index == Some(start + offset),
                        id: message_node_ids
                            .get(start + offset)
                            .map(|node_id| format!("{conversation_instance}:{node_id}"))
                            .unwrap_or_else(|| {
                                format!("{conversation_instance}:{}", start + offset)
                            }),
                        role: match message.role {
                            ovim_core::ai::chat_types::ChatRole::User => "user",
                            ovim_core::ai::chat_types::ChatRole::Assistant => "assistant",
                            ovim_core::ai::chat_types::ChatRole::Thinking => "thinking",
                            ovim_core::ai::chat_types::ChatRole::Error => "error",
                            ovim_core::ai::chat_types::ChatRole::Tool => "tool",
                        }
                        .to_string(),
                        content: truncate_panel_text(visible_content, 8_000),
                        attachment,
                        model: message.model.clone(),
                        tool_name: message
                            .tool_call_id
                            .as_deref()
                            .and_then(|id| tool_calls_by_id.get(id))
                            .map(|tool| tool.name.clone()),
                        tool_summary: message.tool_call_id.as_deref().and_then(|id| {
                            editor
                                .ai_chat_tool_event_summary(id)
                                .map(|summary| summary.label.clone())
                                .or_else(|| {
                                    tool_calls_by_id
                                        .get(id)
                                        .map(|tool| editor.ai_chat_summarize_tool_call(tool).1)
                                })
                        }),
                        replay_tool_call_id: message
                            .tool_call_id
                            .as_deref()
                            .filter(|id| editor.ai_chat_tool_replay_label(id).is_some())
                            .map(str::to_owned),
                        replay_label: message
                            .tool_call_id
                            .as_deref()
                            .and_then(|id| editor.ai_chat_tool_replay_label(id))
                            .map(str::to_owned),
                        tools: message
                            .tool_calls
                            .iter()
                            .take(24)
                            .map(|tool| editor.ai_chat_summarize_tool_call(tool).1)
                            .collect(),
                        images: projected_image_names(&message.images),
                    }
                })
                .collect(),
            streaming: editor
                .ai_chat_streaming_content()
                .filter(|content| !content.is_empty())
                .map(|content| truncate_panel_text(content, 12_000)),
            streaming_thinking: editor
                .ai_chat_streaming_thinking()
                .filter(|content| !content.is_empty())
                .map(|content| truncate_panel_text(content, 12_000)),
            thinking_live: editor.ai_chat_streaming_thinking().is_some(),
            focus: match focus {
                ovim_core::ai::chat_types::ChatFocus::TextInput => "textInput",
                ovim_core::ai::chat_types::ChatFocus::MessageHistory => "messageHistory",
                ovim_core::ai::chat_types::ChatFocus::ModelSelector => "modelSelector",
                ovim_core::ai::chat_types::ChatFocus::TreePanel => "treePanel",
            }
            .to_string(),
            agents: editor
                .ai_agent_current_snapshot()
                .ok()
                .flatten()
                .map(|snapshot| {
                    snapshot
                        .hierarchy()
                        .into_iter()
                        .map(|agent| GuiAgentOption {
                            id: agent.agent_id.to_string(),
                            task_name: agent.task_name.clone(),
                            lifecycle: agent.lifecycle.clone(),
                            model: agent.resolved_route.model.clone(),
                            depth: agent.ancestry.len().saturating_sub(1),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            selected_agent_id: editor.ai_agent_selected_id().map(str::to_string),
            followed_agent_id: editor.ai_agent_followed_id().map(str::to_string),
            agent_cursor: editor.ai_agent_tree_cursor(),
            approval: editor
                .ai_chat_pending_tool_approval_summary()
                .or_else(|| editor.ai_chat_pending_no_repo_folder_approval_summary()),
            approval_can_remember: editor.ai_chat_pending_tool_approval_can_remember(),
            agent_approval: agent_approval(editor),
            code_explanation: code_explanation(editor),
        }
    })
}

fn agent_approval(editor: &Editor) -> Option<GuiAgentApproval> {
    let snapshot = editor.ai_agent_current_snapshot().ok().flatten()?;
    let (agent, approval) = snapshot.oldest_pending_approval()?;
    let prompt = crate::ui::project_agent_approval_prompt(&snapshot)?;
    Some(GuiAgentApproval {
        request_id: approval.request_event_id.as_str().to_string(),
        agent_id: agent.agent_id.to_string(),
        agent_name: agent.task_name.clone(),
        summary: prompt.summary,
    })
}

fn projected_image_names(images: &[ovim_core::ai::chat_types::ImageAttachment]) -> Vec<String> {
    images
        .iter()
        .enumerate()
        .map(|(index, image)| {
            let name = image
                .path
                .file_name()
                .unwrap_or(image.path.as_os_str())
                .to_string_lossy();
            if name.starts_with("clipboard-") {
                format!("Pasted image {}", index + 1)
            } else {
                name.to_string()
            }
        })
        .collect()
}

pub(super) fn code_explanation(editor: &Editor) -> Option<GuiCodeExplanation> {
    let view = editor.ai_code_explanation_view()?;
    let page = match view.page {
        ovim_core::editor::CodeExplanationPageView::Concept { title, body } => {
            GuiCodeExplanationPage::Concept { title, body }
        }
        ovim_core::editor::CodeExplanationPageView::Code {
            path,
            start_line,
            end_line,
            comment,
        } => GuiCodeExplanationPage::Code {
            path,
            start_line,
            end_line,
            comment,
        },
        ovim_core::editor::CodeExplanationPageView::Diff {
            title,
            old_path,
            new_path,
            comment,
        } => GuiCodeExplanationPage::Diff {
            title,
            old_path,
            new_path,
            comment,
        },
    };
    let discussion = match view.discussion {
        ovim_core::editor::CodeExplanationDiscussionView::Navigating {
            question_count,
            exchange_total,
            latest_question,
            latest_answer,
            latest_failed,
        } => GuiCodeExplanationDiscussion::Navigating {
            question_count,
            exchange_total,
            latest_question,
            latest_answer,
            latest_failed,
        },
        ovim_core::editor::CodeExplanationDiscussionView::Composing {
            input,
            cursor,
            question_count,
        } => GuiCodeExplanationDiscussion::Composing {
            input,
            cursor,
            question_count,
        },
        ovim_core::editor::CodeExplanationDiscussionView::Answering {
            question,
            answer,
            question_count,
        } => GuiCodeExplanationDiscussion::Answering {
            question,
            answer,
            question_count,
        },
    };
    Some(GuiCodeExplanation {
        answer_in_progress: editor.ai_code_explanation_answering(),
        current: view.current,
        total: view.total,
        page,
        discussion,
    })
}

pub(super) fn test_panel(editor: &Editor) -> Option<GuiTestPanel> {
    editor.is_test_panel_open().then(|| GuiTestPanel {
        watch: editor.options.test_watch,
        run: editor.test_panel().latest().map(test_run),
    })
}

fn test_run(run: &ovim_core::editor::TestRun) -> GuiTestRun {
    let start = run.lines.len().saturating_sub(300);
    GuiTestRun {
        scope: run.scope_label.to_string(),
        command: run.command.clone(),
        directory: run.dir_name.clone(),
        status: format!("{:?}", run.status).to_lowercase(),
        elapsed_ms: ((run.elapsed().as_millis().min(u64::MAX as u128) as u64) / 100) * 100,
        summary: run.summary.clone(),
        failure: run.failures.first().map(|failure| GuiTestFailure {
            message: failure.message.clone(),
            file: failure
                .location
                .as_ref()
                .map(|location| location.path.to_string_lossy().to_string()),
            line: failure.location.as_ref().map(|location| location.line),
            column: failure
                .location
                .as_ref()
                .and_then(|location| location.column),
        }),
        truncated: run.truncated + start,
        lines: run.lines[start..]
            .iter()
            .map(|line| truncate_panel_text(line, 2_000))
            .collect(),
    }
}

pub(super) fn problem_list(editor: &Editor) -> Option<GuiProblemList> {
    let (kind, list) = if editor.is_quickfix_window_open() {
        ("quickfix", editor.quickfix_list())
    } else if editor.is_location_window_open() {
        ("location", editor.location_list())
    } else {
        return None;
    };
    let selected = list.selected_index();
    let start = selected
        .saturating_sub(60)
        .min(list.len().saturating_sub(200));
    let items = list
        .entries()
        .iter()
        .enumerate()
        .skip(start)
        .take(200)
        .map(|(index, entry)| GuiProblem {
            index,
            severity: format!("{:?}", entry.entry_type).to_lowercase(),
            file: entry
                .filename
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .unwrap_or("")
                .to_string(),
            line: entry.lnum,
            column: entry.col,
            message: truncate_panel_text(&entry.text, 2_000),
        })
        .collect();
    Some(GuiProblemList {
        kind: kind.to_string(),
        title: list.title().to_string(),
        selected,
        total: list.len(),
        items,
    })
}

pub(super) fn search_replace(editor: &Editor) -> Option<GuiSearchReplace> {
    use crate::editor::search_replace::ReviewRow;
    if !editor.is_search_replace_open() {
        return None;
    }
    let panel = editor.search_replace_panel()?;
    let rows = panel.rows();
    let start = centered_window_start(panel.selected, rows.len(), 200);
    let items = rows
        .iter()
        .enumerate()
        .skip(start)
        .take(200)
        .map(|(index, row)| match *row {
            ReviewRow::File(file) => {
                let file = &panel.results[file];
                let checked = file.checked_count();
                GuiSearchReplaceRow {
                    index,
                    kind: "file".to_string(),
                    state: if checked == file.matches.len() {
                        "checked"
                    } else if checked == 0 {
                        "unchecked"
                    } else {
                        "partial"
                    }
                    .to_string(),
                    path: file.rel.clone(),
                    line: 0,
                    count: file.matches.len(),
                    before: String::new(),
                    matched: String::new(),
                    replacement: String::new(),
                    after: String::new(),
                }
            }
            ReviewRow::Match(file, m) => {
                let file = &panel.results[file];
                let entry = &file.matches[m];
                let text = &entry.found.line_text;
                GuiSearchReplaceRow {
                    index,
                    kind: "match".to_string(),
                    state: if entry.checked {
                        "checked"
                    } else {
                        "unchecked"
                    }
                    .to_string(),
                    path: file.rel.clone(),
                    line: entry.found.line + 1,
                    count: 0,
                    before: truncate_panel_text(text[..entry.found.start_byte].trim_start(), 200),
                    matched: truncate_panel_text(
                        &text[entry.found.start_byte..entry.found.end_byte],
                        200,
                    ),
                    replacement: truncate_panel_text(&panel.replacement_for(&entry.found), 200),
                    after: truncate_panel_text(text[entry.found.end_byte..].trim_end(), 200),
                }
            }
        })
        .collect();
    Some(GuiSearchReplace {
        find: panel.find.text().to_string(),
        replace: panel.replace.text().to_string(),
        files: panel.files.text().to_string(),
        focus: panel.focus.as_str().to_string(),
        regex: panel.regex,
        case_sensitive: panel.case_sensitive,
        whole_word: panel.whole_word,
        searching: panel.searching,
        searched: panel.searched,
        truncated: panel.truncated,
        error: panel.error.clone(),
        total_matches: panel.total_matches(),
        checked_matches: panel.checked_matches(),
        file_count: panel.results.len(),
        selected: panel.selected,
        rows: items,
    })
}

pub(super) fn lsp_manager(editor: &Editor) -> Option<GuiLspManager> {
    let panel = editor.lsp_manager_panel()?;
    let filtered = panel.filtered_entries();
    let selected_position = filtered
        .iter()
        .position(|(index, _)| *index == panel.selected_index)
        .unwrap_or(0);
    let start = centered_window_start(selected_position, filtered.len(), 200);
    let items = filtered
        .into_iter()
        .skip(start)
        .take(200)
        .map(|(index, entry)| GuiLspEntry {
            index,
            language: entry.language_name.clone(),
            section: entry.section.label().to_string(),
            command: entry.lsp_command.clone(),
            state: entry.server_state.clone(),
            installing: panel.active_installs.get(&entry.language_id).map(|status| {
                use crate::editor::lsp_manager_panel::InstallStatus;
                match status {
                    InstallStatus::Installing(message) => message.clone(),
                    InstallStatus::Success => "installed".to_string(),
                    InstallStatus::Failed(error) => format!("failed: {error}"),
                }
            }),
            install_hint: entry.install_hint.clone(),
            extensions: entry.extensions.clone(),
            root_markers: entry.root_markers.clone(),
            capabilities: entry.capabilities.clone(),
        })
        .collect();
    Some(GuiLspManager {
        filter: panel.filter_query().to_string(),
        selected: panel.selected_index,
        show_detail: panel.show_detail,
        items,
    })
}

pub(super) fn gui_debug_rows(editor: &Editor) -> Vec<GuiDebugRow> {
    use ovim_core::dap::panel::RowKind;
    let mut in_stack = false;
    editor
        .debug_panel_rows()
        .into_iter()
        .enumerate()
        .filter_map(|(index, row)| {
            // The call stack has its own list in the GUI.
            match &row.kind {
                RowKind::Header => in_stack = row.label.starts_with("Call Stack"),
                RowKind::Note if in_stack => return None,
                RowKind::Frame { .. } | RowKind::FrameworkFramesToggle { .. } => return None,
                _ => {}
            }
            if in_stack {
                return None;
            }
            let mut selected = false;
            let (kind, expandable, expanded, enabled, conditional) = match &row.kind {
                RowKind::Header => ("header", false, false, None, false),
                RowKind::Note => ("note", false, false, None, false),
                RowKind::Frame { .. } | RowKind::FrameworkFramesToggle { .. } => return None,
                RowKind::Variable { var_ref, expanded } => {
                    ("variable", *var_ref > 0, *expanded, None, false)
                }
                RowKind::Watch {
                    var_ref, expanded, ..
                } => ("watch", *var_ref > 0, *expanded, None, false),
                RowKind::Breakpoint {
                    enabled,
                    conditional,
                    ..
                } => ("breakpoint", false, false, Some(*enabled), *conditional),
                RowKind::Exception { enabled, .. } => {
                    ("exception", false, false, Some(*enabled), false)
                }
                // Clicking a thread inspects it, like Enter in the TUI panel.
                RowKind::Thread {
                    selected: is_selected,
                    ..
                } => {
                    selected = *is_selected;
                    ("thread", false, false, None, false)
                }
                RowKind::Watchpoint { verified, .. } => {
                    ("watchpoint", false, false, Some(*verified), false)
                }
            };
            Some(GuiDebugRow {
                index,
                kind: kind.to_string(),
                depth: row.depth,
                label: truncate_panel_text(&row.label, 300),
                value: row.value.map(|v| truncate_panel_text(&v, 300)),
                type_name: row.type_,
                expandable,
                expanded,
                enabled,
                conditional,
                selected,
            })
        })
        .take(400)
        .collect()
}

pub(super) fn debug_panel(editor: &Editor) -> Option<GuiDebugPanel> {
    let debug = editor.debug_state();
    debug.panels_visible.then(|| GuiDebugPanel {
        running: debug.is_running,
        rows: gui_debug_rows(editor),
        reason: debug.stop_reason.clone(),
        execution_line: debug.execution_line,
        supports_restart_frame: editor.dap_manager().supports_restart_frame() == Some(true),
        supports_step_back: editor.dap_manager().supports_step_back() == Some(true),
        supports_redefine_classes: editor.dap_manager().supports_redefine_classes() == Some(true),
        supports_data_breakpoints: editor.dap_manager().supports_data_breakpoints() == Some(true),
        supports_step_in_targets: editor.dap_manager().supports_step_in_targets() == Some(true),
        deadlocks: debug
            .deadlocks
            .iter()
            .map(|d| truncate_panel_text(&d.description, 300))
            .collect(),
        step_in_targets: debug
            .step_in_targets
            .iter()
            .take(12)
            .map(|t| GuiDebugStepInTarget {
                id: t.id,
                label: truncate_panel_text(&t.label, 80),
            })
            .collect(),
        stack: debug
            .stack_frames
            .iter()
            .enumerate()
            .take(150)
            .map(|(index, frame)| GuiDebugFrame {
                index,
                name: frame.name.clone(),
                file: frame
                    .source
                    .as_ref()
                    .and_then(|source| source.name.as_deref().or(source.path.as_deref()))
                    .unwrap_or("")
                    .to_string(),
                line: frame.line,
                selected: index == debug.selected_frame,
                subtle: frame.is_framework_frame(),
            })
            .collect(),
        output: debug
            .output_lines
            .iter()
            .rev()
            .take(300)
            .rev()
            .map(|line| truncate_panel_text(line, 2_000))
            .collect(),
    })
}

pub(super) fn run_console(editor: &Editor) -> Option<GuiRunConsole> {
    use ovim_core::launch::{LineKind, RunOutcome, RunStatus};
    let console = editor.run_console();
    if !console.open {
        return None;
    }
    let run = console.viewed()?;
    let (status, active) = match &run.status {
        RunStatus::Active(_) => ("running", true),
        RunStatus::Done(RunOutcome::Succeeded) => ("succeeded", false),
        RunStatus::Done(RunOutcome::Stopped) | RunStatus::Done(RunOutcome::Ended) => {
            ("stopped", false)
        }
        RunStatus::Done(RunOutcome::Failed) | RunStatus::Done(RunOutcome::BuildFailed) => {
            ("failed", false)
        }
        RunStatus::Done(RunOutcome::Error(_)) => ("error", false),
    };
    let start = run.lines.len().saturating_sub(500);
    Some(GuiRunConsole {
        title: run.title.clone(),
        mode: match run.mode {
            ovim_core::launch::LaunchMode::Run => "run",
            ovim_core::launch::LaunchMode::Debug => "debug",
        }
        .to_string(),
        status: status.to_string(),
        status_text: run.status_text(),
        active,
        command: run.command.clone(),
        exit_code: run.exit_code,
        elapsed_ms: ((run.elapsed().as_millis().min(u64::MAX as u128) as u64) / 100) * 100,
        run_index: console.viewed_index().map(|i| i + 1).unwrap_or(1),
        run_count: console.runs.len(),
        truncated: run.truncated + start,
        first_index: start,
        lines: run.lines[start..]
            .iter()
            .map(|line| GuiRunLine {
                kind: match line.kind {
                    LineKind::Stdout => "stdout",
                    LineKind::Stderr => "stderr",
                    LineKind::Build => "build",
                    LineKind::System => "system",
                    LineKind::Debugger => "debugger",
                }
                .to_string(),
                text: truncate_panel_text(&line.text, 2_000),
                jumpable: line.location.is_some(),
            })
            .collect(),
    })
}

fn centered_window_start(selected: usize, total: usize, capacity: usize) -> usize {
    if total <= capacity {
        return 0;
    }
    selected
        .saturating_sub(capacity / 2)
        .min(total.saturating_sub(capacity))
}

fn truncate_panel_text(text: &str, max_graphemes: usize) -> String {
    let truncated = crate::unicode::truncate_graphemes(text, max_graphemes);
    if truncated.len() == text.len() {
        text.to_string()
    } else {
        format!("{truncated}…")
    }
}
