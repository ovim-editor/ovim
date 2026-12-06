use crate::ai::chat_types::{NodeId, ToolCallInfo, ToolSummaryKind};

use super::ai_chat_state::ToolEventSummary;
use super::Editor;

impl Editor {
    /// Streaming content being accumulated (not yet committed).
    pub fn ai_chat_streaming_content(&self) -> Option<&str> {
        self.ai_state
            .chat
            .as_ref()
            .and_then(|c| c.streaming_content.as_deref())
    }

    /// Streaming thinking being accumulated (not yet committed).
    pub fn ai_chat_streaming_thinking(&self) -> Option<&str> {
        self.ai_state
            .chat
            .as_ref()
            .and_then(|c| c.streaming_thinking.as_deref())
    }

    /// Whether tokens are actively streaming in.
    pub fn ai_chat_is_streaming(&self) -> bool {
        self.ai_state
            .chat
            .as_ref()
            .map(|c| c.waiting && c.streaming_content.is_some())
            .unwrap_or(false)
    }

    /// Compact summary metadata for a completed tool call.
    pub fn ai_chat_tool_event_summary(&self, tool_call_id: &str) -> Option<&ToolEventSummary> {
        self.ai_state
            .chat
            .as_ref()
            .and_then(|c| c.tool_event_summaries.get(tool_call_id))
    }

    /// Convenience accessor for renderer callsites.
    pub fn ai_chat_tool_event_summary_parts(
        &self,
        tool_call_id: &str,
    ) -> Option<(ToolSummaryKind, &str)> {
        self.ai_chat_tool_event_summary(tool_call_id)
            .map(|s| (s.kind, s.label.as_str()))
    }

    /// Original call metadata for rendering expanded tool details.
    pub fn ai_chat_tool_event_call(&self, tool_call_id: &str) -> Option<&ToolCallInfo> {
        self.ai_chat_tool_event_summary(tool_call_id)
            .map(|summary| &summary.call)
            .or_else(|| {
                self.ai_chat_messages()
                    .iter()
                    .flat_map(|message| message.tool_calls.iter())
                    .find(|call| call.id == tool_call_id)
            })
    }

    /// Human-readable summary of a tool call for both Ovim built-in tools and
    /// external-agent tools (such as Claude Code's `Bash`/`Read`/`Edit`/`Grep`).
    pub fn ai_chat_summarize_tool_call(&self, tc: &ToolCallInfo) -> (ToolSummaryKind, String) {
        self.summarize_tool_call_parts(tc)
    }

    /// Currently active external-agent tool calls in start order.
    pub fn ai_chat_running_external_tools(&self) -> Vec<&ToolCallInfo> {
        self.ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.external_agent.as_ref())
            .map(|state| state.running_tools())
            .unwrap_or_default()
    }

    /// Short live status describing what the active AI turn is currently doing,
    /// or `None` when the chat is idle.
    pub fn ai_chat_live_status(&self) -> Option<String> {
        let chat = self.ai_state.chat.as_ref()?;
        match chat.activity() {
            super::AiChatActivity::Idle => None,
            super::AiChatActivity::WaitingToolApproval => {
                if self.ai_chat_has_external_question() {
                    Some("Waiting for your answer…".to_string())
                } else {
                    Some("Waiting for approval…".to_string())
                }
            }
            super::AiChatActivity::WaitingFolderApproval => {
                Some("Waiting for folder approval…".to_string())
            }
            super::AiChatActivity::WaitingCodeExplanation => {
                Some("Waiting on walkthrough…".to_string())
            }
            super::AiChatActivity::ClassifyingTool => Some("Reviewing command…".to_string()),
            super::AiChatActivity::RunningShell | super::AiChatActivity::RunningExternalTool => {
                let external_status = chat
                    .external_agent
                    .as_ref()
                    .and_then(|state| state.status.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(status) = external_status {
                    if status.starts_with("Subagent:") || status.starts_with("Compacting") {
                        return Some(status.to_string());
                    }
                    if let Some(last_tool) = self.ai_chat_running_external_tools().last().copied() {
                        let (_, summary) = self.summarize_tool_call_parts(last_tool);
                        if let Some(secs) = status
                            .rsplit_once('(')
                            .and_then(|(_, rest)| rest.strip_suffix(")…"))
                            .filter(|s| s.ends_with('s'))
                        {
                            return Some(format!("{summary} ({secs})…"));
                        }
                        return Some(format!("{summary}…"));
                    }
                    return Some(status.to_string());
                }
                if let Some(last_tool) = self.ai_chat_running_external_tools().last().copied() {
                    let (_, summary) = self.summarize_tool_call_parts(last_tool);
                    return Some(format!("{summary}…"));
                }
                if let Some(last_tool) = chat.streaming_tool_calls.last() {
                    if let Some(label) = self.ai_shell_process_row_label(&last_tool.id) {
                        return Some(label);
                    }
                    let (_, summary) = self.summarize_tool_call_parts(last_tool);
                    return Some(format!("{summary}…"));
                }
                Some("Working…".to_string())
            }
            super::AiChatActivity::Inference => {
                if let Some(status) = chat
                    .external_agent
                    .as_ref()
                    .and_then(|state| state.status.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(status.to_string());
                }
                if let Some(last_tool) = chat.streaming_tool_calls.last() {
                    let (_, summary) = self.summarize_tool_call_parts(last_tool);
                    return Some(format!("{summary}…"));
                }
                if chat
                    .streaming_thinking
                    .as_deref()
                    .is_some_and(|t| !t.trim().is_empty())
                {
                    return Some("Thinking…".to_string());
                }
                Some("Working…".to_string())
            }
        }
    }

    pub fn ai_chat_is_tool_event_expanded(&self, tool_call_id: &str) -> bool {
        self.ai_state
            .chat
            .as_ref()
            .is_some_and(|chat| chat.expanded_tool_events.contains(tool_call_id))
    }

    pub fn ai_chat_tool_replay_label(&self, tool_call_id: &str) -> Option<&'static str> {
        if self
            .ai_chat_tool_event_summary(tool_call_id)
            .is_some_and(|summary| summary.kind == ToolSummaryKind::Error)
        {
            return None;
        }
        match self.ai_chat_tool_event_call(tool_call_id)?.name.as_str() {
            "explain_with_codebase" => Some("Replay walkthrough"),
            "show_custom_diff" => {
                let completed = self.ai_chat_tool_event_summary(tool_call_id).is_some()
                    || self.ai_chat_messages().iter().any(|message| {
                        message.tool_call_id.as_deref() == Some(tool_call_id)
                            && super::ai_custom_diff::custom_diff_replay_id(&message.content)
                                .is_some()
                    });
                completed.then_some("Open diff")
            }
            _ => None,
        }
    }

    pub fn replay_ai_chat_tool(&mut self, tool_call_id: &str) -> bool {
        match self
            .ai_chat_tool_event_call(tool_call_id)
            .map(|call| call.name.as_str())
        {
            Some("explain_with_codebase") => self.replay_code_explanation(tool_call_id),
            Some("show_custom_diff") => self.replay_custom_diff(tool_call_id),
            _ => {
                self.set_status_message("This tool result has no saved review");
                false
            }
        }
    }

    pub fn toggle_ai_chat_tool_event(&mut self, tool_call_id: &str) {
        if let Some(chat) = self.ai_state.chat.as_mut() {
            if !chat.expanded_tool_events.remove(tool_call_id) {
                chat.expanded_tool_events.insert(tool_call_id.to_string());
            }
        }
    }

    /// Whether a thinking message with the given node ID is expanded.
    pub fn ai_chat_is_thinking_expanded(&self, node_id: NodeId) -> bool {
        self.ai_state
            .chat
            .as_ref()
            .map(|c| c.expanded_thinking.contains(&node_id))
            .unwrap_or(false)
    }
}
