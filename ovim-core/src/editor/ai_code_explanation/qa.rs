//! Inline walkthrough Q&A composer, thread navigation, and answer streaming.

use super::FOLLOW_LATEST_ANSWER;
use crate::ai::tools::ToolResult;
use crate::editor::ai_chat_state::{
    CodeExplanationContinuation, CodeExplanationExchange, CodeExplanationInteraction,
    PendingWalkthroughCall, QueuedChatInputKind,
};
use crate::editor::code_explanation::CodeExplanationStep;
use crate::editor::Editor;

impl Editor {
    pub fn hide_code_explanation_thread(&mut self) -> bool {
        let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        else {
            return false;
        };
        if pending.visible_exchange.take().is_none() {
            return false;
        }
        pending.answer_scroll = 0;
        self.render_cache.code_explanation_answer_max_scroll = 0;
        self.set_status_message("Back to walkthrough step — t reopens its thread");
        true
    }

    pub fn open_code_explanation_thread(&mut self) -> bool {
        let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        else {
            return false;
        };
        let Some(last) = pending.threads[pending.current].len().checked_sub(1) else {
            self.set_status_message("No questions on this step yet — Space asks");
            return false;
        };
        pending.visible_exchange = Some(last);
        pending.answer_scroll = 0;
        true
    }

    pub fn move_code_explanation_exchange(&mut self, forward: bool) -> bool {
        let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        else {
            return false;
        };
        let Some(current) = pending.visible_exchange else {
            return false;
        };
        let next = if forward {
            (current + 1).min(pending.threads[pending.current].len().saturating_sub(1))
        } else {
            current.saturating_sub(1)
        };
        pending.visible_exchange = Some(next);
        pending.answer_scroll = 0;
        next != current
    }

    pub fn begin_code_explanation_question(&mut self) -> bool {
        let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        else {
            return false;
        };
        if !matches!(pending.interaction, CodeExplanationInteraction::Navigating) {
            return false;
        }
        pending.interaction = CodeExplanationInteraction::Composing {
            input: String::new(),
            cursor: 0,
        };
        pending.answer_scroll = 0;
        self.set_status_message(
            "Ask about this walkthrough step — Enter sends, Shift-Enter adds a line, Esc cancels",
        );
        true
    }

    pub fn cancel_code_explanation_question(&mut self) -> bool {
        let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        else {
            return false;
        };
        if !matches!(
            pending.interaction,
            CodeExplanationInteraction::Composing { .. }
        ) {
            return false;
        }
        pending.interaction = CodeExplanationInteraction::Navigating;
        pending.visible_exchange = None;
        self.set_status_message("Cancelled walkthrough question");
        true
    }

    pub fn insert_code_explanation_question_char(&mut self, character: char) -> bool {
        let Some(CodeExplanationInteraction::Composing { input, cursor }) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
            .map(|pending| &mut pending.interaction)
        else {
            return false;
        };
        input.insert(*cursor, character);
        *cursor += character.len_utf8();
        true
    }

    /// Whether a walkthrough question is currently being composed.
    pub fn has_code_explanation_question_draft(&self) -> bool {
        self.ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.pending_code_explanation.as_ref())
            .is_some_and(|pending| {
                matches!(
                    pending.interaction,
                    CodeExplanationInteraction::Composing { .. }
                )
            })
    }

    /// Inserts pasted text into the walkthrough question at its cursor.
    /// Returns `false` when no walkthrough question is being composed.
    pub fn insert_code_explanation_question_text(&mut self, text: &str) -> bool {
        let Some(CodeExplanationInteraction::Composing { input, cursor }) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
            .map(|pending| &mut pending.interaction)
        else {
            return false;
        };
        input.insert_str(*cursor, text);
        *cursor += text.len();
        true
    }

    /// Deletes the character after the cursor of the walkthrough question.
    pub fn delete_code_explanation_question_forward(&mut self) -> bool {
        let Some(CodeExplanationInteraction::Composing { input, cursor }) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
            .map(|pending| &mut pending.interaction)
        else {
            return false;
        };
        if let Some(next) = input[*cursor..].chars().next() {
            input.drain(*cursor..*cursor + next.len_utf8());
        }
        true
    }

    /// Moves the walkthrough question cursor to the start (`Home`) or end
    /// (`End`) of the line it is on.
    pub fn move_code_explanation_question_cursor_to_line_edge(&mut self, end: bool) -> bool {
        let Some(CodeExplanationInteraction::Composing { input, cursor }) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
            .map(|pending| &mut pending.interaction)
        else {
            return false;
        };
        *cursor = if end {
            input[*cursor..]
                .find('\n')
                .map_or(input.len(), |offset| *cursor + offset)
        } else {
            input[..*cursor].rfind('\n').map_or(0, |index| index + 1)
        };
        true
    }

    pub fn backspace_code_explanation_question(&mut self) -> bool {
        let Some(CodeExplanationInteraction::Composing { input, cursor }) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
            .map(|pending| &mut pending.interaction)
        else {
            return false;
        };
        let Some(previous) = input[..*cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
        else {
            return true;
        };
        input.drain(previous..*cursor);
        *cursor = previous;
        true
    }

    pub fn move_code_explanation_question_cursor(&mut self, forward: bool) -> bool {
        let Some(CodeExplanationInteraction::Composing { input, cursor }) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
            .map(|pending| &mut pending.interaction)
        else {
            return false;
        };
        if forward {
            if *cursor < input.len() {
                *cursor = input[*cursor..]
                    .char_indices()
                    .nth(1)
                    .map(|(offset, _)| *cursor + offset)
                    .unwrap_or(input.len());
            }
        } else if *cursor > 0 {
            *cursor = input[..*cursor]
                .char_indices()
                .next_back()
                .map(|(index, _)| index)
                .unwrap_or(0);
        }
        true
    }

    pub fn submit_code_explanation_question(&mut self) -> Result<bool, String> {
        let (step_index, step, question, blocked) = {
            let Some(chat) = self.ai_state.chat.as_mut() else {
                return Ok(false);
            };
            let Some(pending) = chat.pending_code_explanation.as_mut() else {
                return Ok(false);
            };
            let CodeExplanationInteraction::Composing { input, .. } = &pending.interaction else {
                return Ok(false);
            };
            let question = input.trim().to_string();
            if question.is_empty() {
                return Err("walkthrough question cannot be empty".into());
            }
            let step_index = pending.current;
            let step = pending
                .steps
                .get(step_index)
                .cloned()
                .ok_or_else(|| "walkthrough step is no longer available".to_string())?;
            let exchange = pending.threads[step_index].len();
            pending.threads[step_index].push(CodeExplanationExchange {
                question: question.clone(),
                answer: String::new(),
                failed: false,
            });
            pending.interaction = CodeExplanationInteraction::Answering {
                step: step_index,
                exchange,
            };
            pending.visible_exchange = Some(exchange);
            pending.answer_scroll = FOLLOW_LATEST_ANSWER;
            // Asking turns a replay into a live discussion.
            pending.replay = false;
            (
                step_index,
                step,
                question,
                chat.take_parked_as::<PendingWalkthroughCall>(),
            )
        };

        let prompt = walkthrough_question_prompt(step_index, &step, &question);
        let outcome = ToolResult::Success(format!(
            "The user paused the walkthrough at page {} to ask a question. Answer the attached user steering directly and concisely, using read-only investigation if needed. Do not edit files, restart the walkthrough, or continue implementation. Question: {}",
            step_index + 1,
            question
        ));

        match blocked {
            Some(
                blocked @ PendingWalkthroughCall {
                    continuation: CodeExplanationContinuation::EditorMcp { .. },
                    ..
                },
            ) => {
                // The question travels in the MCP result to the running Claude
                // turn. Queueing another turn as well would ask it twice.
                self.clear_ai_chat_input();
                self.resolve_code_explanation_call(blocked, outcome);
            }
            None => {
                if let Some(chat) = self.ai_state.chat.as_mut() {
                    chat.input = prompt;
                    chat.input_cursor = chat.input.len();
                }
                self.submit_ai_chat_message()
                    .map_err(|error| error.to_string())?;
            }
            Some(blocked) => {
                if let Some(chat) = self.ai_state.chat.as_mut() {
                    chat.input = prompt;
                    chat.input_cursor = chat.input.len();
                }
                // `blocked` has already been unparked, so it must reach
                // resolve_* on every path out of here — a dropped Batch never
                // emits a tool_result for the explain_with_codebase tool_use
                // (malforming the next request) and a dropped Dynamic loses its
                // oneshot sender, with no way back: finish_code_explanation
                // would find nothing parked. Queueing is infallible, so that is
                // guaranteed by construction rather than by error handling.
                self.queue_current_ai_chat_input(QueuedChatInputKind::Steer);
                self.resolve_code_explanation_call(blocked, outcome);
            }
        }
        self.set_status_message(format!(
            "Answering walkthrough question for step {}",
            step_index + 1
        ));
        Ok(true)
    }

    pub(crate) fn append_code_explanation_answer(&mut self, content: &str) {
        let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        else {
            return;
        };
        let CodeExplanationInteraction::Answering { step, exchange } = pending.interaction else {
            return;
        };
        if let Some(answer) = pending
            .threads
            .get_mut(step)
            .and_then(|thread| thread.get_mut(exchange))
        {
            answer.answer.push_str(content);
        }
    }

    pub(crate) fn finish_code_explanation_answer(&mut self, error: Option<&str>) {
        let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        else {
            return;
        };
        let CodeExplanationInteraction::Answering { step, exchange } = pending.interaction else {
            return;
        };
        if let Some(answer) = pending
            .threads
            .get_mut(step)
            .and_then(|thread| thread.get_mut(exchange))
        {
            if let Some(error) = error {
                answer.failed = true;
                if answer.answer.is_empty() {
                    answer.answer = error.to_string();
                }
            } else if answer.answer.trim().is_empty() {
                answer.failed = true;
                answer.answer = "The agent completed without an answer.".into();
            }
        }
        pending.interaction = CodeExplanationInteraction::Navigating;
        self.set_status_message(
            "Walkthrough answer ready — t opens thread; Esc returns to step; Enter continues",
        );
    }

    pub fn ai_code_explanation_answering(&self) -> bool {
        self.ai_state.chat.as_ref().is_some_and(|chat| {
            chat.pending_code_explanation
                .as_ref()
                .is_some_and(|pending| {
                    matches!(
                        pending.interaction,
                        CodeExplanationInteraction::Answering { .. }
                    )
                })
        })
    }

    /// Scrolls the answer rendered inside the walkthrough card. The renderer
    /// supplies the exact bound because Markdown styling affects wrapping.
    pub fn scroll_code_explanation_answer(&mut self, forward: bool) -> bool {
        let max_scroll = self.render_cache.code_explanation_answer_max_scroll;
        let Some(pending) = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| chat.pending_code_explanation.as_mut())
        else {
            return false;
        };
        let current = pending.answer_scroll.min(max_scroll);
        let next = if forward {
            current.saturating_add(1).min(max_scroll)
        } else {
            current.saturating_sub(1)
        };
        pending.answer_scroll = next;
        next != current
    }
}

pub(super) fn walkthrough_question_prompt(
    step_index: usize,
    step: &CodeExplanationStep,
    question: &str,
) -> String {
    let (label, teaching_text) = match step {
        CodeExplanationStep::Concept { title, body } => {
            (format!("Concept: {title}"), body.as_str())
        }
        CodeExplanationStep::Code {
            path,
            start_line,
            end_line,
            comment,
            ..
        } => {
            let range = if start_line == end_line {
                format!("{path}:{start_line}")
            } else {
                format!("{path}:{start_line}-{end_line}")
            };
            (range, comment.as_str())
        }
        CodeExplanationStep::Diff {
            title,
            old_path,
            new_path,
            comment,
            patch,
            ..
        } => {
            let paths = format!(
                "{} → {}",
                old_path.as_deref().unwrap_or("/dev/null"),
                new_path.as_deref().unwrap_or("/dev/null"),
            );
            let quoted_comment = comment
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            let quoted_patch = patch
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            return format!(
                "> Walkthrough page {} · Diff: {title} ({paths})\n{quoted_comment}\n{quoted_patch}\n\n{question}\n\nAnswer this question in the context of our existing conversation and the frozen diff section. Do not modify files or perform external actions; use read-only investigation only if needed.",
                step_index + 1,
            );
        }
    };
    let quoted_comment = teaching_text
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "> Walkthrough page {} · {label}\n{quoted_comment}\n\n{}\n\nAnswer this question in the context of our existing conversation and the codebase. Do not modify files or perform external actions; use read-only investigation only if needed.",
        step_index + 1,
        question
    )
}
