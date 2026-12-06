//! Editor UI state, approval prompts, composer controls, and headless control-plane API.

use super::{ensure_run_agent, supervisor_config, AiSubagentRun};
use crate::agent_runtime::{
    AgentApprovalKey, AgentApprovalResponse, AgentApprovalResponseDecision, AgentApprovalSnapshot,
    AgentControlPlaneSnapshot, AgentLoopInputFactory, AgentSnapshot, AgentSupervisor,
    FollowupAgentRequest, SendAgentMessageRequest,
};
use crate::ai::chat_types::ToolCallInfo;
use crate::ai::tools::subagents::{FOLLOWUP_AGENT_TOOL, INTERRUPT_AGENT_TOOL, SEND_MESSAGE_TOOL};
use crate::ai::tools::ToolResult;
use crate::editor::Editor;
use crate::run_log::{AgentId, EventId, OperationId, RunEventSink, RunId, TurnId};
use serde_json::json;
use std::sync::Arc;

impl Editor {
    /// Project delegated-agent state for the current chat through the exact
    /// versioned snapshot used by headless API clients.
    pub fn ai_agent_current_snapshot(&self) -> Result<Option<AgentControlPlaneSnapshot>, String> {
        let Some(run_id) = self.current_subagent_run_id() else {
            return Ok(None);
        };
        self.ai_agent_snapshot(&run_id).map(Some)
    }

    /// The delegated-agent run bound to the active chat, if any. Shared by the
    /// snapshot projection and the per-tick repaint check so both agree on which
    /// run is live without duplicating the binding lookup.
    pub(super) fn current_subagent_run_id(&self) -> Option<RunId> {
        self.ai_state.chat.as_ref()?;
        self.ai_state
            .durable_chat_bindings
            .get(&self.ai_chat_conversation_key())
            .map(|binding| binding.binding.run_id.clone())
    }

    /// Mark the chat dirty when the delegated-agent control plane advances, so
    /// agent cards refresh live even while the parent turn is idle. The check is
    /// O(1) against the durable watermark; the snapshot itself is only rebuilt
    /// on the next render (and then memoized).
    pub fn poll_ai_subagent_repaint(&mut self) -> bool {
        let mut dirty = false;
        let control_error = self
            .ai_state
            .subagents
            .pending_ui_control_errors
            .lock()
            .ok()
            .and_then(|mut errors| {
                let last = errors.pop();
                errors.clear();
                last
            });
        if let Some(error) = control_error {
            self.set_status_message(format!("Delegated agent control failed: {error}"));
            dirty = true;
        }
        let Some(run_id) = self.current_subagent_run_id() else {
            return dirty;
        };
        let current = match self.headless_subagent_run(&run_id) {
            Ok(run) => run.store.last_sequence(&run_id).ok().flatten().unwrap_or(0),
            Err(_) => 0,
        };
        let Some(chat) = self.ai_state.chat.as_mut() else {
            return dirty;
        };
        if chat.last_observed_agent_sequence == current {
            return dirty;
        }
        chat.last_observed_agent_sequence = current;
        true
    }

    pub fn ai_agent_tree_cursor(&self) -> usize {
        self.ai_state
            .chat
            .as_ref()
            .map_or(0, |chat| chat.agent_tree_cursor)
    }

    pub fn ai_agent_tree_focused(&self) -> bool {
        self.ai_state
            .chat
            .as_ref()
            .is_some_and(|chat| chat.agent_tree_focused)
    }

    pub fn ai_agent_selected_id(&self) -> Option<&str> {
        self.ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.selected_agent_id.as_deref())
    }

    /// Select the primary conversation or a delegated agent without starting a composer action.
    pub fn select_ai_agent_for_navigation(&mut self, agent_id: Option<&str>) -> bool {
        let cursor = match agent_id {
            Some(agent_id) => {
                let Ok(Some(snapshot)) = self.ai_agent_current_snapshot() else {
                    return false;
                };
                let Some(index) = snapshot
                    .hierarchy()
                    .iter()
                    .position(|agent| agent.agent_id.as_str() == agent_id)
                else {
                    return false;
                };
                index + 1
            }
            None => 0,
        };
        let Some(chat) = self.ai_state.chat.as_mut() else {
            return false;
        };
        chat.selected_agent_id = agent_id.map(str::to_string);
        chat.agent_tree_cursor = cursor;
        chat.agent_tree_focused = true;
        chat.focus = crate::ai::chat_types::ChatFocus::TreePanel;
        true
    }

    pub fn ai_agent_followed_id(&self) -> Option<&str> {
        self.ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.followed_agent_id.as_deref())
    }

    pub fn ai_agent_follow_status(&self) -> Option<String> {
        let followed = self.ai_agent_followed_id()?;
        let snapshot = self.ai_agent_current_snapshot().ok().flatten()?;
        let agent = snapshot
            .agents
            .iter()
            .find(|agent| agent.agent_id.as_str() == followed)?;
        Some(format!(
            "{} · {} · {} · {}",
            agent.task_name,
            agent.resolved_route.model,
            agent.resolved_route.reasoning_effort,
            agent.lifecycle.replace('_', " ")
        ))
    }

    pub(crate) fn ai_agent_has_pending_approval(&self) -> bool {
        self.ai_agent_current_snapshot()
            .ok()
            .flatten()
            .is_some_and(|snapshot| snapshot.oldest_pending_approval().is_some())
    }

    /// Resolve the exact oldest request displayed by the child approval
    /// prompt, through the same broker entry point used by the API.
    pub(crate) fn ai_agent_resolve_pending_approval(&mut self, allow: bool) -> Result<(), String> {
        self.ai_agent_resolve_approval_for(None, allow)
    }

    /// Resolve the pending approval for a specific child, falling back to the
    /// globally-oldest one when that child has none. The agent tree passes the
    /// highlighted child so `a`/`d` act on what the user selected, while the
    /// non-blocking `Ctrl-Y`/`Ctrl-N` shortcuts pass `None` for the oldest.
    pub(crate) fn ai_agent_resolve_approval_for(
        &mut self,
        agent_id: Option<&str>,
        allow: bool,
    ) -> Result<(), String> {
        let snapshot = self
            .ai_agent_current_snapshot()?
            .ok_or_else(|| "there is no delegated-agent run for this chat".to_string())?;
        let (agent, approval) = agent_id
            .and_then(|id| snapshot.oldest_pending_approval_for(id))
            .or_else(|| snapshot.oldest_pending_approval())
            .ok_or_else(|| "there is no pending delegated-agent approval".to_string())?;
        self.respond_agent_approval(&snapshot, agent, approval, allow)
    }

    /// Resolve one specific pending child approval, identified by the request
    /// event the frontend displayed. Unlike the oldest-pending shortcuts this
    /// never retargets: if that request was already resolved (or a different
    /// one became oldest in the meantime) the call fails instead of answering
    /// an approval the user has not seen.
    pub fn ai_agent_resolve_approval_request(
        &mut self,
        request_event_id: &str,
        allow: bool,
    ) -> Result<(), String> {
        let snapshot = self
            .ai_agent_current_snapshot()?
            .ok_or_else(|| "there is no delegated-agent run for this chat".to_string())?;
        let (agent, approval) = snapshot
            .agents
            .iter()
            .flat_map(|agent| {
                agent
                    .approvals
                    .iter()
                    .filter(|approval| approval.state == "pending")
                    .map(move |approval| (agent, approval))
            })
            .find(|(_, approval)| approval.request_event_id.as_str() == request_event_id)
            .ok_or_else(|| "that delegated-agent approval is no longer pending".to_string())?;
        self.respond_agent_approval(&snapshot, agent, approval, allow)
    }

    fn respond_agent_approval(
        &mut self,
        snapshot: &AgentControlPlaneSnapshot,
        agent: &AgentSnapshot,
        approval: &AgentApprovalSnapshot,
        allow: bool,
    ) -> Result<(), String> {
        self.ai_agent_respond_approval(
            &snapshot.run_id,
            &agent.agent_id,
            agent.turn_generation,
            approval.operation_id.clone(),
            approval.request_event_id.clone(),
            allow,
            (!allow).then(|| "Denied from the Ovim agent tree".to_string()),
        )?;
        self.set_status_message(format!(
            "{} {} approval for {}",
            if allow { "Allowed" } else { "Denied" },
            approval.tool_name,
            agent.task_name
        ));
        Ok(())
    }

    pub(crate) fn ai_agent_composer_action(
        &self,
    ) -> Option<crate::editor::ai_chat_state::AgentComposerActionKind> {
        self.ai_state
            .chat
            .as_ref()
            .and_then(|chat| chat.pending_agent_composer_action.as_ref())
            .map(|action| action.kind)
    }

    pub fn ai_agent_composer_prompt(&self) -> Option<&'static str> {
        match self.ai_agent_composer_action()? {
            crate::editor::ai_chat_state::AgentComposerActionKind::Message => Some("m> "),
            crate::editor::ai_chat_state::AgentComposerActionKind::Followup => Some("r> "),
        }
    }

    pub fn ai_agent_composer_title(&self) -> Option<String> {
        let action = self
            .ai_state
            .chat
            .as_ref()?
            .pending_agent_composer_action
            .as_ref()?;
        let target = self
            .ai_agent_current_snapshot()
            .ok()
            .flatten()
            .and_then(|snapshot| {
                snapshot
                    .agents
                    .into_iter()
                    .find(|agent| agent.agent_id.as_str() == action.agent_id)
                    .map(|agent| agent.task_name)
            })
            .unwrap_or_else(|| action.agent_id.chars().take(12).collect());
        Some(format!(
            " {} → {target} ",
            match action.kind {
                crate::editor::ai_chat_state::AgentComposerActionKind::Message => "steer",
                crate::editor::ai_chat_state::AgentComposerActionKind::Followup => "resume",
            }
        ))
    }

    pub(crate) fn begin_ai_agent_composer_action(
        &mut self,
        agent_id: String,
        kind: crate::editor::ai_chat_state::AgentComposerActionKind,
    ) -> Result<(), String> {
        let snapshot = self
            .ai_agent_current_snapshot()?
            .ok_or_else(|| "there is no delegated-agent run for this chat".to_string())?;
        let agent = snapshot
            .agents
            .iter()
            .find(|agent| agent.agent_id.as_str() == agent_id)
            .ok_or_else(|| format!("unknown delegated agent {agent_id}"))?;
        let valid_state = match kind {
            crate::editor::ai_chat_state::AgentComposerActionKind::Message => matches!(
                agent.lifecycle.as_str(),
                "starting"
                    | "running"
                    | "waiting_for_agent"
                    | "waiting_for_tool"
                    | "waiting_for_user"
            ),
            crate::editor::ai_chat_state::AgentComposerActionKind::Followup => {
                agent.parent_agent_id.as_ref() == Some(&snapshot.root_agent_id)
                    && matches!(agent.lifecycle.as_str(), "completed" | "interrupted")
            }
        };
        if !valid_state {
            return Err(format!(
                "{} is not available while {} is {}",
                match kind {
                    crate::editor::ai_chat_state::AgentComposerActionKind::Message => "message",
                    crate::editor::ai_chat_state::AgentComposerActionKind::Followup => "follow-up",
                },
                agent.task_name,
                agent.lifecycle.replace('_', " ")
            ));
        }
        let chat = self
            .ai_state
            .chat
            .as_mut()
            .ok_or_else(|| "there is no active chat composer".to_string())?;
        if chat.pending_agent_composer_action.is_some() {
            return Err("a delegated-agent composer action is already active".into());
        }
        let previous_input = std::mem::take(&mut chat.input);
        let previous_cursor = chat.input_cursor;
        chat.input_cursor = 0;
        chat.pending_agent_composer_action =
            Some(crate::editor::ai_chat_state::PendingAgentComposerAction {
                kind,
                agent_id,
                previous_input,
                previous_cursor,
            });
        chat.focus = crate::ai::chat_types::ChatFocus::TextInput;
        self.set_status_message(match kind {
            crate::editor::ai_chat_state::AgentComposerActionKind::Message => {
                format!("Steer {} and press Enter; Esc cancels", agent.task_name)
            }
            crate::editor::ai_chat_state::AgentComposerActionKind::Followup => format!(
                "Set the next objective for {} and press Enter; Esc cancels",
                agent.task_name
            ),
        });
        Ok(())
    }

    pub(crate) fn cancel_ai_agent_composer_action(&mut self) -> bool {
        let Some(chat) = self.ai_state.chat.as_mut() else {
            return false;
        };
        let Some(action) = chat.pending_agent_composer_action.take() else {
            return false;
        };
        chat.input = action.previous_input;
        chat.input_cursor = action.previous_cursor.min(chat.input.len());
        chat.selected_agent_id = None;
        self.set_status_message("Cancelled delegated-agent action");
        true
    }

    pub(crate) fn submit_ai_agent_composer_action(&mut self) -> Result<bool, String> {
        let Some(chat) = self.ai_state.chat.as_ref() else {
            return Ok(false);
        };
        let Some(action) = chat.pending_agent_composer_action.as_ref() else {
            return Ok(false);
        };
        let content = chat.input.trim().to_string();
        if content.is_empty() {
            return Err("delegated-agent message/objective cannot be empty".into());
        }
        let action_kind = action.kind;
        let agent_id = action.agent_id.clone();

        let (tool_name, arguments, status) = match action_kind {
            crate::editor::ai_chat_state::AgentComposerActionKind::Message => (
                SEND_MESSAGE_TOOL,
                json!({"agent_id": agent_id.clone(), "message": content}),
                "Message queued for delegated agent",
            ),
            crate::editor::ai_chat_state::AgentComposerActionKind::Followup => (
                FOLLOWUP_AGENT_TOOL,
                json!({"agent_id": agent_id.clone(), "objective": content}),
                "Follow-up queued for delegated agent",
            ),
        };
        let call = ToolCallInfo {
            id: format!("ui-{tool_name}-{agent_id}"),
            name: tool_name.into(),
            arguments,
        };
        if action_kind == crate::editor::ai_chat_state::AgentComposerActionKind::Message {
            self.send_ai_subagent_operator_message(&call.arguments)?;
            self.set_status_message(status);
        } else {
            self.spawn_ai_agent_ui_control(call, status)?;
        }
        // Only clear the composer draft after the fallible send/spawn succeeds
        // so a transient error never discards the user's message. (OV-00322)
        // Selecting an agent establishes a conversation context, not a
        // one-shot command. Keep the primary draft parked until Esc/Primary,
        // and route subsequent input to the same child. A restarted child is
        // steerable after its follow-up turn begins.
        if let Some(chat) = self.ai_state.chat.as_mut() {
            chat.input.clear();
            chat.input_cursor = 0;
            if let Some(pending) = chat.pending_agent_composer_action.as_mut() {
                pending.kind = crate::editor::ai_chat_state::AgentComposerActionKind::Message;
            }
        }
        Ok(true)
    }

    pub(crate) fn interrupt_ai_agent_from_ui(&mut self, agent_id: String) -> Result<(), String> {
        self.spawn_ai_agent_ui_control(
            ToolCallInfo {
                id: format!("ui-interrupt-{agent_id}"),
                name: INTERRUPT_AGENT_TOOL.into(),
                arguments: json!({
                    "agent_id": agent_id,
                    "reason": "Interrupted from the Ovim agent tree"
                }),
            },
            "Interrupt requested for delegated agent",
        )
    }

    fn spawn_ai_agent_ui_control(
        &mut self,
        call: ToolCallInfo,
        status: &'static str,
    ) -> Result<(), String> {
        let prepared = self.prepare_ai_subagent_operator_control(&call)?;
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| "delegated-agent controls require an async runtime".to_string())?;
        let errors = Arc::clone(&self.ai_state.subagents.pending_ui_control_errors);
        runtime.spawn(async move {
            if let ToolResult::Error(error) = prepared.execute().await {
                crate::log_warn!(
                    "agent_runtime",
                    "delegated-agent UI control failed: {error}"
                );
                if let Ok(mut queue) = errors.lock() {
                    queue.push(error);
                }
            }
        });
        self.set_status_message(status);
        Ok(())
    }

    pub(super) fn headless_subagent_run(
        &self,
        run_id: &RunId,
    ) -> Result<Arc<AiSubagentRun>, String> {
        if let Ok(run) = self.ai_state.subagents.registered_run(run_id) {
            return Ok(run);
        }
        let binding = self
            .ai_state
            .durable_chat_bindings
            .values()
            .find(|binding| &binding.binding.run_id == run_id)
            .cloned()
            .ok_or_else(|| format!("unknown or inactive delegated-agent run {run_id}"))?;
        let services = self
            .ai_state
            .durable_runs
            .as_ref()
            .ok_or_else(|| "durable run storage is unavailable".to_string())?;
        let repository_root = self
            .ai_repo_root()
            .ok_or_else(|| "delegated agents require an active Git repository".to_string())?;
        self.ai_state.subagents.run(
            services.store.clone(),
            run_id.clone(),
            binding.binding.root_agent_id,
            binding.binding.key.repository_id,
            repository_root,
        )
    }

    /// Build one restart-safe, transport-neutral snapshot from the existing
    /// editor-owned supervisor and durable projections.
    pub fn ai_agent_snapshot(&self, run_id: &RunId) -> Result<AgentControlPlaneSnapshot, String> {
        let run = self.headless_subagent_run(run_id)?;
        let last_sequence = run
            .store
            .last_sequence(run_id)
            .map_err(|error| error.to_string())?;
        if let Some(cached) = self
            .ai_state
            .subagents
            .cached_snapshot(run_id, last_sequence)
        {
            return Ok(cached);
        }
        let events = run
            .store
            .events(run_id)
            .map_err(|error| error.to_string())?;
        let pending_notifications = run
            .supervisor
            .mailbox(run.root_agent_id.clone())
            .map_err(|error| error.to_string())?
            .pending()
            .map_err(|error| error.to_string())?
            .len();
        let snapshot = crate::agent_runtime::build_agent_snapshot(
            run_id.clone(),
            run.root_agent_id.clone(),
            run.supervisor
                .dispatches()
                .map_err(|error| error.to_string())?,
            &events,
            run.supervisor
                .messages()
                .map_err(|error| error.to_string())?,
            run.approval_broker
                .pending()
                .map_err(|error| error.to_string())?,
            run.approval_broker
                .resolved()
                .map_err(|error| error.to_string())?,
            pending_notifications,
        )?;
        self.ai_state
            .subagents
            .cache_snapshot(run_id.clone(), last_sequence, &snapshot);
        Ok(snapshot)
    }

    pub fn ai_agent_events(
        &self,
        run_id: &RunId,
        agent_id: &AgentId,
        after_sequence: u64,
        limit: usize,
    ) -> Result<Vec<crate::run_log::EventEnvelope>, String> {
        if !(1..=1_000).contains(&limit) {
            return Err("agent event limit must be between 1 and 1000".into());
        }
        let run = self.headless_subagent_run(run_id)?;
        ensure_run_agent(&run, agent_id, None)?;
        // Page through the tail rather than decoding the whole run and filtering
        // in memory. The agent filter cannot be pushed into the SQL LIMIT (the
        // limit would bound rows scanned, not rows matching this agent), so
        // instead we walk bounded pages and stop as soon as `limit` events for
        // this agent have been found. Memory stays at one page regardless of run
        // size, and a client tailing with `after_sequence` no longer pays for the
        // history it has already seen.
        const PAGE: usize = 512;
        let mut collected = Vec::with_capacity(limit.min(PAGE));
        let mut cursor = after_sequence;
        loop {
            let page = run
                .store
                .events_after(run_id, Some(cursor), Some(PAGE))
                .map_err(|error| error.to_string())?;
            let Some(last) = page.last() else {
                break;
            };
            cursor = last.sequence;
            for event in page {
                if event.agent_id.as_ref() == Some(agent_id) {
                    collected.push(event);
                    if collected.len() >= limit {
                        return Ok(collected);
                    }
                }
            }
        }
        Ok(collected)
    }

    pub fn prepare_ai_agent_wait(
        &self,
        run_id: &RunId,
        agent_id: &AgentId,
        turn_generation: u32,
        timeout: std::time::Duration,
    ) -> Result<PreparedHeadlessAgentControl, String> {
        if timeout.is_zero() || timeout > std::time::Duration::from_secs(60) {
            return Err("agent wait timeout must be between 1ms and 60s".into());
        }
        let run = self.headless_subagent_run(run_id)?;
        ensure_run_agent(&run, agent_id, Some(turn_generation))?;
        Ok(PreparedHeadlessAgentControl::Wait {
            mailbox: run
                .supervisor
                .mailbox(run.root_agent_id.clone())
                .map_err(|error| error.to_string())?,
            agent_id: agent_id.clone(),
            timeout,
        })
    }

    pub fn prepare_ai_agent_interrupt(
        &self,
        run_id: &RunId,
        agent_id: &AgentId,
        turn_generation: u32,
        reason: String,
    ) -> Result<PreparedHeadlessAgentControl, String> {
        let run = self.headless_subagent_run(run_id)?;
        ensure_run_agent(&run, agent_id, Some(turn_generation))?;
        Ok(PreparedHeadlessAgentControl::Interrupt {
            supervisor: run.supervisor.clone(),
            agent_id: agent_id.clone(),
            reason,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ai_agent_send_message(
        &self,
        run_id: &RunId,
        agent_id: &AgentId,
        turn_generation: u32,
        parent_agent_id: AgentId,
        causing_turn_id: TurnId,
        caused_by_event: EventId,
        content: String,
    ) -> Result<serde_json::Value, String> {
        let run = self.headless_subagent_run(run_id)?;
        ensure_run_agent(&run, agent_id, Some(turn_generation))?;
        if parent_agent_id != run.root_agent_id {
            return Err("message parent does not match the run root agent".into());
        }
        let message = run
            .supervisor
            .send_message(SendAgentMessageRequest {
                sender_agent_id: parent_agent_id,
                recipient_agent_id: agent_id.clone(),
                causing_turn_id,
                caused_by_event,
                content,
            })
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "outcome": "queued",
            "run_id": run_id,
            "agent_id": agent_id,
            "message_event_id": message.message_event_id,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_ai_agent_followup(
        &self,
        run_id: &RunId,
        agent_id: &AgentId,
        turn_generation: u32,
        parent_agent_id: AgentId,
        causing_turn_id: TurnId,
        caused_by_event: EventId,
        objective: String,
    ) -> Result<PreparedHeadlessAgentControl, String> {
        let run = self.headless_subagent_run(run_id)?;
        let record = ensure_run_agent(&run, agent_id, Some(turn_generation))?;
        if parent_agent_id != run.root_agent_id {
            return Err("follow-up parent does not match the run root agent".into());
        }
        let dependencies = run
            .input_factory
            .build(&record)
            .map_err(|error| error.to_string())?;
        let budget = dependencies
            .budget
            .unwrap_or_else(|| supervisor_config(self.ai_state.subagents.policy()).child_budget);
        Ok(PreparedHeadlessAgentControl::Followup {
            supervisor: run.supervisor.clone(),
            request: FollowupAgentRequest {
                agent_id: agent_id.clone(),
                parent_agent_id,
                causing_turn_id,
                caused_by_event,
                objective,
                capabilities: None,
                budget,
                retained_session_requested: false,
            },
        })
    }

    pub fn ai_agent_respond_approval(
        &self,
        run_id: &RunId,
        agent_id: &AgentId,
        turn_generation: u32,
        operation_id: OperationId,
        request_event_id: EventId,
        allow: bool,
        reason: Option<String>,
    ) -> Result<serde_json::Value, String> {
        let run = self.headless_subagent_run(run_id)?;
        ensure_run_agent(&run, agent_id, Some(turn_generation))?;
        let decision = if allow {
            AgentApprovalResponseDecision::Allow
        } else {
            AgentApprovalResponseDecision::Deny { reason }
        };
        run.approval_broker
            .respond(AgentApprovalResponse {
                key: AgentApprovalKey {
                    run_id: run_id.clone(),
                    agent_id: agent_id.clone(),
                    operation_id: operation_id.clone(),
                },
                request_event_id: request_event_id.clone(),
                decision,
            })
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "outcome": if allow { "allowed" } else { "denied" },
            "run_id": run_id,
            "agent_id": agent_id,
            "operation_id": operation_id,
            "request_event_id": request_event_id,
        }))
    }
}

pub enum PreparedHeadlessAgentControl {
    Wait {
        mailbox: crate::agent_runtime::AgentMailbox,
        agent_id: AgentId,
        timeout: std::time::Duration,
    },
    Interrupt {
        supervisor: AgentSupervisor,
        agent_id: AgentId,
        reason: String,
    },
    Followup {
        supervisor: AgentSupervisor,
        request: FollowupAgentRequest,
    },
}

impl PreparedHeadlessAgentControl {
    pub async fn execute(self) -> Result<serde_json::Value, String> {
        match self {
            Self::Wait {
                mailbox,
                agent_id,
                timeout,
            } => match mailbox.wait_for_agent(&agent_id, timeout).await {
                Ok(crate::agent_runtime::MailboxWaitOutcome::TimedOut) => {
                    Ok(json!({ "outcome": "timed_out", "agent_id": agent_id, "updates": [] }))
                }
                Ok(crate::agent_runtime::MailboxWaitOutcome::Updates(entries)) => Ok(json!({
                    "outcome": "updates",
                    "agent_id": agent_id,
                    "updates": entries.into_iter().map(|entry| json!({
                        "notification_event_id": entry.notification_event_id,
                        "sequence": entry.sequence,
                        "recorded_at": entry.recorded_at,
                        "notification": entry.notification,
                    })).collect::<Vec<_>>()
                })),
                Err(error) => Err(error.to_string()),
            },
            Self::Interrupt {
                supervisor,
                agent_id,
                reason,
            } => supervisor
                .interrupt(&agent_id, reason)
                .await
                .map(|agents| json!({ "outcome": "interrupted", "agent_ids": agents }))
                .map_err(|error| error.to_string()),
            Self::Followup {
                supervisor,
                request,
            } => supervisor
                .followup_agent(request)
                .await
                .map(|followup| {
                    json!({
                        "outcome": "queued",
                        "agent_id": followup.handle.agent_id,
                        "followup_turn_id": followup.followup_turn_id,
                        "turn_generation": followup.turn_generation,
                    })
                })
                .map_err(|error| error.to_string()),
        }
    }
}
