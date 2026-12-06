//! Interactive AI code-explanation walkthrough lifecycle, caching, and view projection.

mod parsing;
mod qa;

#[cfg(test)]
mod tests;

use crate::ai::chat_types::ToolCallInfo;
use crate::ai::tools::ToolResult;
use crate::editor::ai_chat_state::{
    CodeExplanationContinuation, CodeExplanationInteraction, PendingCodeExplanation,
    PendingWalkthroughCall,
};
use crate::editor::code_explanation::{
    concept_body_row_limit, safe_code_rows, CodeExplanationDiscussionView, CodeExplanationPageView,
    CodeExplanationStep, CodeExplanationView, MAX_WALKTHROUGH_CACHE_BYTES,
    MAX_WALKTHROUGH_CACHE_ENTRIES,
};
use crate::editor::Editor;
use std::collections::HashSet;

/// A newly submitted walkthrough question follows the newest wrapped answer
/// row. The renderer clamps this sentinel to its layout-dependent scroll bound;
/// the first manual scroll replaces it with an explicit offset.
pub(super) const FOLLOW_LATEST_ANSWER: usize = usize::MAX;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CodeExplanationSourceMetrics {
    pub(super) line_count: usize,
    pub(super) visual_rows: Option<usize>,
    pub(super) line_visual_rows: Option<Vec<(usize, usize)>>,
}

impl Editor {
    /// Conservative range that remains visible above the walkthrough card.
    /// The upper bound keeps the schema useful before the first render and on
    /// unusually tall terminals without encouraging broad, unfocused blocks.
    pub fn ai_code_explanation_safe_range_lines(&self) -> usize {
        let viewport = self
            .render_cache
            .last_buffer_area
            .map(|area| area.height as usize)
            .unwrap_or_else(|| self.viewport_height());
        safe_code_rows((viewport > 0).then_some(viewport))
    }

    pub fn ai_code_explanation_concept_page_rows(&self) -> usize {
        let viewport = self
            .render_cache
            .last_buffer_area
            .map(|area| area.height as usize)
            .unwrap_or_else(|| self.viewport_height());
        concept_body_row_limit((viewport > 0).then_some(viewport))
    }

    pub fn ai_code_explanation_view(&self) -> Option<CodeExplanationView> {
        let pending = self
            .ai_state
            .chat
            .as_ref()?
            .pending_code_explanation
            .as_ref()?;
        let step = pending.steps.get(pending.current)?;
        let exchanges = pending.threads.get(pending.current)?;
        let discussion = match &pending.interaction {
            CodeExplanationInteraction::Composing { input, cursor } => {
                CodeExplanationDiscussionView::Composing {
                    input: input.clone(),
                    cursor: *cursor,
                    question_count: exchanges.len(),
                }
            }
            CodeExplanationInteraction::Answering { step, exchange }
                if *step == pending.current && pending.visible_exchange == Some(*exchange) =>
            {
                let exchange = pending.threads.get(*step)?.get(*exchange)?;
                CodeExplanationDiscussionView::Answering {
                    question: exchange.question.clone(),
                    answer: exchange.answer.clone(),
                    question_count: pending.threads[*step].len(),
                }
            }
            _ => {
                let latest = pending
                    .visible_exchange
                    .and_then(|index| exchanges.get(index));
                CodeExplanationDiscussionView::Navigating {
                    question_count: pending
                        .visible_exchange
                        .map_or(exchanges.len(), |index| index + 1),
                    exchange_total: exchanges.len(),
                    latest_question: latest.map(|exchange| exchange.question.clone()),
                    latest_answer: latest.map(|exchange| exchange.answer.clone()),
                    latest_failed: latest.is_some_and(|exchange| exchange.failed),
                }
            }
        };
        let page = match step {
            CodeExplanationStep::Concept { title, body } => CodeExplanationPageView::Concept {
                title: title.clone(),
                body: body.clone(),
            },
            CodeExplanationStep::Code {
                path,
                start_line,
                end_line,
                comment,
                ..
            } => CodeExplanationPageView::Code {
                path: path.clone(),
                start_line: *start_line,
                end_line: *end_line,
                comment: comment.clone(),
            },
            CodeExplanationStep::Diff {
                title,
                old_path,
                new_path,
                comment,
                ..
            } => CodeExplanationPageView::Diff {
                title: title.clone(),
                old_path: old_path.clone(),
                new_path: new_path.clone(),
                comment: comment.clone(),
            },
        };
        Some(CodeExplanationView {
            current: pending.current + 1,
            total: pending.steps.len(),
            answer_scroll: pending.answer_scroll,
            page,
            discussion,
        })
    }

    pub fn ai_chat_has_pending_code_explanation(&self) -> bool {
        self.ai_state
            .chat
            .as_ref()
            .is_some_and(|chat| chat.pending_code_explanation.is_some())
    }

    /// Whether the visible buffer is the detached, read-only source snapshot
    /// created for a walkthrough code page.
    ///
    /// This buffer is deliberately not an LSP document. Diagnostics and inlay
    /// hints cached for the live file must therefore not be projected onto it,
    /// even when line numbers happen to overlap.
    pub fn ai_code_explanation_is_presenting_snapshot(&self) -> bool {
        let current_id = self.buffer().id();
        self.ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.pending_code_explanation.as_ref())
            .and_then(|pending| pending.presentation_buffer_id)
            == Some(current_id)
    }

    fn cached_code_explanation_steps(
        &mut self,
        tool_call_id: &str,
    ) -> Option<Vec<CodeExplanationStep>> {
        let chat = self.ai_state.chat.as_mut()?;
        let position = chat
            .code_explanation_cache
            .iter()
            .position(|entry| entry.tool_call_id == tool_call_id)?;
        let entry = chat.code_explanation_cache.remove(position)?;
        let steps = entry.steps.clone();
        chat.code_explanation_cache.push_back(entry);
        Some(steps)
    }

    fn retain_code_explanation_steps(&mut self, tool_call_id: &str, steps: &[CodeExplanationStep]) {
        let mut seen = HashSet::new();
        let bytes = steps
            .iter()
            .filter_map(|step| match step {
                CodeExplanationStep::Code {
                    absolute_path,
                    snapshot: Some(snapshot),
                    ..
                } if seen.insert(absolute_path.clone()) => Some(snapshot.len()),
                CodeExplanationStep::Diff { patch, .. } => Some(patch.len()),
                _ => None,
            })
            .sum::<usize>();
        let Some(chat) = self.ai_state.chat.as_mut() else {
            return;
        };

        if let Some(position) = chat
            .code_explanation_cache
            .iter()
            .position(|entry| entry.tool_call_id == tool_call_id)
        {
            if let Some(previous) = chat.code_explanation_cache.remove(position) {
                chat.code_explanation_cache_bytes = chat
                    .code_explanation_cache_bytes
                    .saturating_sub(previous.bytes);
            }
        }
        if bytes > MAX_WALKTHROUGH_CACHE_BYTES {
            return;
        }
        while chat.code_explanation_cache_bytes.saturating_add(bytes) > MAX_WALKTHROUGH_CACHE_BYTES
            || chat.code_explanation_cache.len() >= MAX_WALKTHROUGH_CACHE_ENTRIES
        {
            let Some(evicted) = chat.code_explanation_cache.pop_front() else {
                break;
            };
            chat.code_explanation_cache_bytes = chat
                .code_explanation_cache_bytes
                .saturating_sub(evicted.bytes);
        }
        chat.code_explanation_cache
            .push_back(super::ai_chat_state::CachedCodeExplanation {
                tool_call_id: tool_call_id.to_string(),
                steps: steps.to_vec(),
                bytes,
            });
        chat.code_explanation_cache_bytes = chat.code_explanation_cache_bytes.saturating_add(bytes);
    }

    /// Replay a completed walkthrough from its retained invocation snapshot.
    /// Evicted entries and deliberately uncached large files fall back to the
    /// current workspace and are validated again.
    pub fn replay_code_explanation(&mut self, tool_call_id: &str) -> bool {
        if self.ai_chat_waiting() || self.ai_chat_has_pending_code_explanation() {
            self.set_status_message("Finish the active agent work before replaying a walkthrough");
            return false;
        }
        let Some(tool_call) = self
            .ai_chat_tool_event_call(tool_call_id)
            .filter(|call| call.name == "explain_with_codebase")
            .cloned()
        else {
            self.set_status_message("That walkthrough is no longer available to replay");
            return false;
        };

        match self.begin_code_explanation(tool_call, None) {
            Ok(()) => true,
            Err((error, _)) => {
                let message = match error {
                    ToolResult::Success(message) | ToolResult::Error(message) => message,
                };
                self.set_status_message(format!("Could not replay walkthrough: {message}"));
                false
            }
        }
    }

    /// Open a walkthrough for `tool_call`. `continuation` is the blocked
    /// call to resume when the user finishes; `None` is a local replay.
    pub(in crate::editor) fn begin_code_explanation(
        &mut self,
        tool_call: ToolCallInfo,
        continuation: Option<CodeExplanationContinuation>,
    ) -> Result<(), (ToolResult, Option<Box<CodeExplanationContinuation>>)> {
        let replay = continuation.is_none();
        let cached_steps = replay
            .then(|| self.cached_code_explanation_steps(&tool_call.id))
            .flatten();
        let steps = if let Some(steps) = cached_steps {
            steps
        } else {
            match self.parse_code_explanation_steps(&tool_call.arguments) {
                Ok(steps) => steps,
                Err(error) => return Err((error, continuation.map(Box::new))),
            }
        };
        let Some(chat) = self.ai_state.chat.as_ref() else {
            return Err((
                ToolResult::Error("AI chat is not open".to_string()),
                continuation.map(Box::new),
            ));
        };
        // One walkthrough at a time, and its call is the turn's only park.
        if chat.pending_code_explanation.is_some()
            || (continuation.is_some() && chat.parked().is_some())
        {
            return Err((
                ToolResult::Error(
                    "Finish or dismiss the current walkthrough before starting another".into(),
                ),
                continuation.map(Box::new),
            ));
        }
        self.retain_code_explanation_steps(&tool_call.id, &steps);
        let Some(chat) = self.ai_state.chat.as_mut() else {
            unreachable!("chat checked above");
        };
        let original_active_buffer_id = chat.active_buffer_id;
        if let Some(continuation) = continuation {
            let blocked = PendingWalkthroughCall {
                tool_call: tool_call.clone(),
                continuation,
            };
            if chat.park(blocked).is_err() {
                unreachable!("walkthrough parking was checked above");
            }
        }
        chat.pending_code_explanation = Some(PendingCodeExplanation {
            tool_call,
            threads: vec![Vec::new(); steps.len()],
            steps,
            current: 0,
            answer_scroll: 0,
            visible_exchange: None,
            interaction: CodeExplanationInteraction::Navigating,
            original_active_buffer_id,
            presentation_buffer_id: None,
            replay,
        });
        chat.waiting = false;

        if let Err(error) = self.show_current_code_explanation_step() {
            let chat = self
                .ai_state
                .chat
                .as_mut()
                .expect("installed walkthrough keeps its chat");
            let pending = chat
                .pending_code_explanation
                .take()
                .expect("installed walkthrough disappeared before activation");
            let blocked = chat.take_parked_as::<PendingWalkthroughCall>();
            chat.active_buffer_id = original_active_buffer_id;
            self.discard_code_explanation_presentation_buffer(
                pending.presentation_buffer_id,
                pending.original_active_buffer_id,
            );
            return Err((error, blocked.map(|blocked| Box::new(blocked.continuation))));
        }

        self.ai_state.ai_attention_generation =
            self.ai_state.ai_attention_generation.saturating_add(1);
        self.set_status_message(
            "Walkthrough ready — Left/Right pages, Space asks, Enter advances, Esc dismisses",
        );
        Ok(())
    }

    pub fn move_code_explanation(&mut self, forward: bool) -> bool {
        let changed = {
            let Some(pending) = self
                .ai_state
                .chat
                .as_mut()
                .and_then(|chat| chat.pending_code_explanation.as_mut())
            else {
                return false;
            };
            let next = if forward {
                (pending.current + 1).min(pending.steps.len().saturating_sub(1))
            } else {
                pending.current.saturating_sub(1)
            };
            if next == pending.current {
                false
            } else {
                pending.current = next;
                pending.visible_exchange = None;
                pending.answer_scroll = 0;
                true
            }
        };
        if changed {
            if let Err(error) = self.show_current_code_explanation_step() {
                self.set_status_message(format!("Could not show walkthrough step: {error:?}"));
            }
        }
        changed
    }

    /// Enter advances through a walkthrough and only unblocks the agent from
    /// the final step. This avoids completing a multi-step explanation with
    /// one accidental key press on its first card.
    pub fn advance_or_finish_code_explanation(&mut self) -> bool {
        let is_last = self
            .ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.pending_code_explanation.as_ref())
            .is_some_and(|pending| pending.current + 1 >= pending.steps.len());
        if is_last {
            self.finish_code_explanation(false)
        } else {
            self.move_code_explanation(true)
        }
    }

    pub fn finish_code_explanation(&mut self, dismissed: bool) -> bool {
        let Some(chat) = self.ai_state.chat.as_mut() else {
            return false;
        };
        let Some(pending) = chat.pending_code_explanation.take() else {
            return false;
        };
        let blocked = chat.take_parked_as::<PendingWalkthroughCall>();

        self.discard_code_explanation_presentation_buffer(
            pending.presentation_buffer_id,
            pending.original_active_buffer_id,
        );
        if let Some(chat) = self.ai_state.chat.as_mut() {
            chat.active_buffer_id = pending.original_active_buffer_id;
        }
        self.ai_state.active_selection = None;

        let is_replay = pending.replay;
        let question_count = pending.threads.iter().map(Vec::len).sum::<usize>();
        let outcome = if is_replay && dismissed {
            format!(
                "Dismissed replay at page {} of {}.",
                pending.current + 1,
                pending.steps.len()
            )
        } else if is_replay {
            format!(
                "Completed walkthrough replay ({} pages).",
                pending.steps.len()
            )
        } else if blocked.is_none() && dismissed {
            format!(
                "Dismissed walkthrough at page {} of {} after {} question(s).",
                pending.current + 1,
                pending.steps.len(),
                question_count
            )
        } else if blocked.is_none() {
            format!(
                "Completed walkthrough ({} pages, {} question(s)).",
                pending.steps.len(),
                question_count
            )
        } else if dismissed {
            format!(
                "User dismissed the walkthrough at page {} of {}.",
                pending.current + 1,
                pending.steps.len()
            )
        } else {
            format!(
                "User completed the walkthrough ({} pages).",
                pending.steps.len()
            )
        };
        let result = ToolResult::Success(outcome.clone());

        if let Some(blocked) = blocked {
            self.resolve_code_explanation_call(blocked, result);
        }

        self.set_status_message(outcome);
        true
    }

    fn resolve_code_explanation_call(
        &mut self,
        blocked: PendingWalkthroughCall,
        result: ToolResult,
    ) {
        match blocked.continuation {
            CodeExplanationContinuation::EditorMcp {
                request_id,
                rpc_id,
                response,
            } => {
                let _ = response.send(super::ai_editor_mcp::walkthrough_reply(
                    rpc_id,
                    &request_id,
                    result,
                ));
                if let Some(chat) = self.ai_state.chat.as_mut() {
                    chat.waiting = true;
                }
            }
            CodeExplanationContinuation::Tool(continuation) => {
                self.resume_tool_continuation(
                    blocked.tool_call,
                    continuation,
                    result,
                    "walkthrough",
                );
            }
        }
    }
}
