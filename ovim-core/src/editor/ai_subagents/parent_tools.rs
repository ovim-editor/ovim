//! Root-chat delegated-agent parent tool dispatch and snapshot capture.

use super::{
    supervisor_config, ActiveSubagentRoot, AiSubagentRun, FollowupAgentArguments,
    InterruptAgentArguments, SendMessageArguments, SpawnAgentArguments,
};
use crate::agent_runtime::{
    AgentCapability, AgentKindName, AgentLoopBudget, AgentLoopInputFactory, AgentRoleTemplate,
    AgentSupervisor, CompletionContract, DelegatedAgentKind, DelegationContextMode,
    DelegationEnvelope, DelegationExpectedOutput, DelegationIdentity, DispatchRequest,
    FollowupAgentRequest, ModelFallbackPolicy, ReasoningEffort, RequestedModelRoute,
    SendAgentMessageRequest, SnapshotDiagnostic, SnapshotSymbol, WorkspaceAssignment,
    WorkspacePolicy, WorkspaceStrategy,
};
use crate::ai::chat_types::ToolCallInfo;
use crate::ai::tools::subagents::{
    is_parent_control_tool, FOLLOWUP_AGENT_TOOL, INTERRUPT_AGENT_TOOL, LIST_AGENTS_TOOL,
    READ_HANDOFF_ATTACHMENT_TOOL, SEND_MESSAGE_TOOL, SPAWN_AGENT_TOOL, WAIT_AGENT_TOOL,
};
use crate::ai::tools::{ToolDefinition, ToolResult};
use crate::editor::Editor;
use crate::run_log::{
    AgentId, BaseManifestId, EventActor, EventId, EventKind, ManifestId, NewRunEvent, RepoPath,
    RunEventSink, WorkspaceId,
};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;

impl Editor {
    /// Parent controls are a root-runtime capability, not ordinary profile
    /// tools. Merely registering a profile or opening a chat never exposes
    /// them; the durable root binding must be active and exact.
    pub(crate) fn ai_subagent_parent_tools_visible(&self) -> bool {
        if self.ai_chat_uses_external_agent() {
            return false;
        }
        self.active_subagent_root().is_ok()
            && self
                .ai_state
                .subagents
                .parent_tools()
                .is_ok_and(|tools| !tools.is_empty())
    }

    pub(crate) fn ai_subagent_parent_tools(&self) -> Vec<ToolDefinition> {
        if !self.ai_subagent_parent_tools_visible() {
            return Vec::new();
        }
        self.ai_state.subagents.parent_tools().unwrap_or_default()
    }

    pub(crate) fn is_ai_subagent_control_tool(&self, name: &str) -> bool {
        is_parent_control_tool(name)
    }

    pub(crate) fn execute_ai_subagent_control_tool(&mut self, call: &ToolCallInfo) -> ToolResult {
        if !is_parent_control_tool(&call.name) {
            return ToolResult::Error("unknown delegated-agent control".into());
        }
        let definition = match self
            .ai_subagent_parent_tools()
            .into_iter()
            .find(|definition| definition.name == call.name)
        {
            Some(definition) => definition,
            None => {
                return ToolResult::Error(
                    "delegated-agent controls require an enabled durable root turn with DispatchAgents authority"
                        .into(),
                )
            }
        };
        if let Some(schema) = definition.custom_input_schema.as_ref()
            && let Err(error) = schema.validate_instance(&call.arguments)
        {
            return ToolResult::Error(format!("invalid {} arguments: {error}", call.name));
        }

        let result = match call.name.as_str() {
            SPAWN_AGENT_TOOL => self.spawn_ai_subagent(&call.arguments),
            LIST_AGENTS_TOOL => self.list_ai_subagents(),
            READ_HANDOFF_ATTACHMENT_TOOL => self.read_ai_handoff_attachment(&call.arguments),
            SEND_MESSAGE_TOOL => self.send_ai_subagent_message(&call.arguments),
            FOLLOWUP_AGENT_TOOL => Err(
                "followup_agent is asynchronous and must be dispatched through the editor turn loop"
                    .into(),
            ),
            WAIT_AGENT_TOOL => Err(
                "wait_agent is asynchronous and must be dispatched through the editor turn loop"
                    .into(),
            ),
            INTERRUPT_AGENT_TOOL => Err(
                "interrupt_agent is asynchronous and must be dispatched through the editor turn loop"
                    .into(),
            ),
            _ => unreachable!("parent-control name was checked above"),
        };
        match result {
            Ok(value) => ToolResult::Success(value.to_string()),
            Err(error) => ToolResult::Error(error),
        }
    }

    pub(crate) fn prepare_ai_subagent_async_control(
        &self,
        call: &ToolCallInfo,
    ) -> Result<PreparedAsyncSubagentControl, String> {
        if !matches!(
            call.name.as_str(),
            WAIT_AGENT_TOOL | INTERRUPT_AGENT_TOOL | FOLLOWUP_AGENT_TOOL
        ) {
            return Err("delegated-agent control does not run asynchronously".into());
        }
        let definition = self
            .ai_subagent_parent_tools()
            .into_iter()
            .find(|definition| definition.name == call.name)
            .ok_or_else(|| {
                "delegated-agent controls require an enabled durable root turn with DispatchAgents authority"
                    .to_string()
            })?;
        if let Some(schema) = definition.custom_input_schema.as_ref() {
            schema
                .validate_instance(&call.arguments)
                .map_err(|error| format!("invalid {} arguments: {error}", call.name))?;
        }
        let root = self.active_subagent_root()?;
        self.prepare_ai_subagent_async_control_for_root(call, root)
    }

    pub(super) fn prepare_ai_subagent_operator_control(
        &self,
        call: &ToolCallInfo,
    ) -> Result<PreparedAsyncSubagentControl, String> {
        if !matches!(
            call.name.as_str(),
            INTERRUPT_AGENT_TOOL | FOLLOWUP_AGENT_TOOL
        ) {
            return Err("operator control is not available from the agent tree".into());
        }
        if !self
            .ai_state
            .subagents
            .parent_capabilities()
            .contains(&AgentCapability::DispatchAgents)
        {
            return Err("delegated-agent operator controls are disabled".into());
        }
        let definition = self
            .ai_state
            .subagents
            .parent_tools()?
            .into_iter()
            .find(|definition| definition.name == call.name)
            .ok_or_else(|| format!("unknown delegated-agent operator control {}", call.name))?;
        if let Some(schema) = definition.custom_input_schema.as_ref() {
            schema
                .validate_instance(&call.arguments)
                .map_err(|error| format!("invalid {} arguments: {error}", call.name))?;
        }
        let target = call
            .arguments
            .get("agent_id")
            .and_then(|value| value.as_str());
        let root = self.operator_subagent_root(&call.name, target)?;
        self.prepare_ai_subagent_async_control_for_root(call, root)
    }

    fn prepare_ai_subagent_async_control_for_root(
        &self,
        call: &ToolCallInfo,
        root: ActiveSubagentRoot,
    ) -> Result<PreparedAsyncSubagentControl, String> {
        let run = self.ai_state.subagents.run(
            root.store,
            root.run_id,
            root.root_agent_id.clone(),
            root.repository_id,
            root.repository_root.clone(),
        )?;
        match call.name.as_str() {
            WAIT_AGENT_TOOL => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Arguments {
                    timeout_seconds: u64,
                }
                let args: Arguments = serde_json::from_value(call.arguments.clone())
                    .map_err(|error| error.to_string())?;
                Ok(PreparedAsyncSubagentControl::Wait {
                    mailbox: run
                        .supervisor
                        .mailbox(root.root_agent_id)
                        .map_err(|e| e.to_string())?,
                    timeout: std::time::Duration::from_secs(args.timeout_seconds),
                })
            }
            INTERRUPT_AGENT_TOOL => {
                let args: InterruptAgentArguments = serde_json::from_value(call.arguments.clone())
                    .map_err(|error| error.to_string())?;
                let agent_id = AgentId::parse(args.agent_id).map_err(|error| error.to_string())?;
                Ok(PreparedAsyncSubagentControl::Interrupt {
                    supervisor: run.supervisor.clone(),
                    agent_id,
                    reason: args.reason,
                })
            }
            FOLLOWUP_AGENT_TOOL => {
                let args: FollowupAgentArguments = serde_json::from_value(call.arguments.clone())
                    .map_err(|error| error.to_string())?;
                let agent_id = AgentId::parse(args.agent_id).map_err(|error| error.to_string())?;
                let record = run
                    .supervisor
                    .dispatches()
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .find(|record| record.handle.agent_id == agent_id)
                    .ok_or_else(|| format!("unknown delegated agent {agent_id}"))?;
                let dependencies = run
                    .input_factory
                    .build(&record)
                    .map_err(|error| error.to_string())?;
                let budget = dependencies.budget.unwrap_or_else(|| {
                    supervisor_config(self.ai_state.subagents.policy()).child_budget
                });
                Ok(PreparedAsyncSubagentControl::Followup {
                    supervisor: run.supervisor.clone(),
                    request: FollowupAgentRequest {
                        agent_id,
                        parent_agent_id: root.root_agent_id,
                        causing_turn_id: root.turn_id,
                        caused_by_event: root.caused_by_event,
                        objective: args.objective,
                        capabilities: None,
                        budget,
                        retained_session_requested: false,
                    },
                })
            }
            _ => unreachable!(),
        }
    }

    pub(crate) fn begin_pending_ai_subagent_control(
        &mut self,
        call: ToolCallInfo,
        continuation: crate::editor::ai_chat_state::ToolExecutionContinuation,
    ) -> Result<
        (),
        (
            ToolResult,
            Box<crate::editor::ai_chat_state::ToolExecutionContinuation>,
        ),
    > {
        if self.ai_state.chat.is_none() {
            return Err((
                ToolResult::Error("no active chat session".into()),
                Box::new(continuation),
            ));
        }
        let prepared = match self.prepare_ai_subagent_async_control(&call) {
            Ok(prepared) => prepared,
            Err(error) => return Err((ToolResult::Error(error), Box::new(continuation))),
        };
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = sender.send(prepared.execute().await);
        });
        if self.park_ai_turn(crate::editor::ai_chat_state::PendingSubagentControl {
            tool_call: call,
            continuation,
            receiver,
            task,
        }) {
            if let Some(chat) = self.ai_state.chat.as_mut() {
                chat.waiting = true;
            }
            self.set_status_message("Waiting for delegated-agent activity");
        }
        Ok(())
    }

    pub(crate) fn poll_pending_ai_subagent_control(&mut self) -> bool {
        let user_steering = self.ai_state.chat.as_ref().is_some_and(|chat| {
            !chat.queued_inputs.is_empty()
                && chat
                    .parked_as::<crate::editor::ai_chat_state::PendingSubagentControl>()
                    .is_some_and(|pending| pending.tool_call.name == WAIT_AGENT_TOOL)
        });
        let received = if user_steering {
            Some(ToolResult::Success(
                json!({ "outcome": "user_steering", "updates": [] }).to_string(),
            ))
        } else {
            let Some(pending) = self.ai_state.chat.as_mut().and_then(|chat| {
                chat.parked_as_mut::<crate::editor::ai_chat_state::PendingSubagentControl>()
            }) else {
                return false;
            };
            match pending.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return false,
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Some(ToolResult::Error(
                    "delegated-agent control stopped without returning a result".into(),
                )),
            }
        };
        let pending = self
            .ai_state
            .chat
            .as_mut()
            .and_then(|chat| {
                chat.take_parked_as::<crate::editor::ai_chat_state::PendingSubagentControl>()
            })
            .expect("pending delegated-agent control exists");
        if user_steering {
            pending.task.abort();
        }
        let mut result = received.expect("completed control produced a result");
        if pending.tool_call.name == WAIT_AGENT_TOOL
            && !user_steering
            && let ToolResult::Success(payload) = &result
            && let Err(error) = self.consume_ai_subagent_updates(payload)
        {
            result = ToolResult::Error(error);
        }
        self.set_status_message(String::new());
        self.resume_tool_continuation(
            pending.tool_call,
            pending.continuation,
            result,
            "delegated-agent tool",
        )
    }

    pub(super) fn consume_ai_subagent_updates(&self, payload: &str) -> Result<(), String> {
        let value: serde_json::Value = serde_json::from_str(payload)
            .map_err(|error| format!("invalid delegated-agent wait result: {error}"))?;
        let Some(updates) = value.get("updates").and_then(serde_json::Value::as_array) else {
            return Ok(());
        };
        if updates.is_empty() {
            return Ok(());
        }
        let root = self.active_subagent_root()?;
        let run = self.ai_state.subagents.run(
            root.store,
            root.run_id,
            root.root_agent_id.clone(),
            root.repository_id,
            root.repository_root,
        )?;
        let mailbox = run
            .supervisor
            .mailbox(root.root_agent_id)
            .map_err(|error| error.to_string())?;
        for update in updates {
            let id = update
                .get("notification_event_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "delegated-agent update has no event identity".to_string())?;
            mailbox
                .consume(&EventId::parse(id).map_err(|error| error.to_string())?)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(super) fn active_subagent_root(&self) -> Result<ActiveSubagentRoot, String> {
        self.ai_state
            .subagents
            .ensure_compatible(&self.ai_state.config)?;
        let turn = self
            .active_ai_runtime_turn()
            .ok_or_else(|| "there is no active root agent turn".to_string())?;
        let services = self
            .ai_state
            .durable_runs
            .as_ref()
            .ok_or_else(|| "durable run storage is unavailable".to_string())?;
        let binding = self
            .ai_state
            .durable_chat_bindings
            .get(&self.ai_chat_conversation_key())
            .ok_or_else(|| "the active chat has no durable root binding".to_string())?;
        if binding.binding.run_id != turn.run_id
            || binding.binding.root_agent_id != turn.agent_id
            || binding.binding.workspace_id != turn.workspace_id
        {
            return Err("active root turn does not match its durable binding".into());
        }
        let caused_by_event = self
            .ai_state
            .agent_runtime
            .selected_branch_tip(&binding.locator)
            .cloned()
            .ok_or_else(|| "active root branch has no durable causal tip".to_string())?;
        let repository_root = self
            .ai_repo_root()
            .ok_or_else(|| "delegated agents require an active Git repository".to_string())?;
        Ok(ActiveSubagentRoot {
            store: services.store.clone(),
            run_id: turn.run_id,
            root_agent_id: turn.agent_id,
            repository_id: binding.binding.key.repository_id.clone(),
            turn_id: turn.turn_id,
            caused_by_event,
            repository_root,
        })
    }

    /// Resolve the durable run for a human control independently of whether
    /// the root model still has an active turn. The operator action gets its
    /// own user-authored causal event, chained from the selected branch tip,
    /// while retaining the last root turn identity required by message and
    /// follow-up records.
    fn operator_subagent_root(
        &self,
        action: &str,
        target_agent_id: Option<&str>,
    ) -> Result<ActiveSubagentRoot, String> {
        self.ai_state
            .subagents
            .ensure_compatible(&self.ai_state.config)?;
        let services = self
            .ai_state
            .durable_runs
            .as_ref()
            .ok_or_else(|| "durable run storage is unavailable".to_string())?;
        let binding = self
            .ai_state
            .durable_chat_bindings
            .get(&self.ai_chat_conversation_key())
            .ok_or_else(|| "the active chat has no durable root binding".to_string())?
            .binding
            .clone();
        let events = services
            .store
            .events(&binding.run_id)
            .map_err(|error| error.to_string())?;
        let turn_id = events
            .iter()
            .rev()
            .find(|event| {
                event.agent_id.as_ref() == Some(&binding.root_agent_id) && event.turn_id.is_some()
            })
            .and_then(|event| event.turn_id.clone())
            .ok_or_else(|| {
                "durable root has no attributed turn for operator control".to_string()
            })?;
        let caused_by = events
            .iter()
            .rev()
            .find(|event| event.branch_id.as_ref() == Some(&binding.selected_branch_id))
            .or_else(|| events.last())
            .map(|event| event.event_id.clone())
            .ok_or_else(|| "durable root has no causal history for operator control".to_string())?;
        // Validate the target BEFORE recording the operator event, so a
        // mistyped or stale agent id leaves no durable audit residue. The run
        // may legitimately not be constructed yet (first control after a
        // restart); the prepare path then validates it instead. (OV-00320)
        if let (Some(target), Ok(run)) = (
            target_agent_id,
            self.ai_state.subagents.registered_run(&binding.run_id),
        ) {
            let agent_id = AgentId::parse(target).map_err(|error| error.to_string())?;
            let known = run
                .supervisor
                .dispatches()
                .map_err(|error| error.to_string())?
                .iter()
                .any(|record| record.handle.agent_id == agent_id);
            if !known {
                return Err(format!("unknown delegated agent {agent_id}"));
            }
        }
        let operator_event_id = match services.store.append(NewRunEvent {
            run_id: binding.run_id.clone(),
            caused_by: Some(caused_by.clone()),
            operation_id: None,
            provider_call_id: None,
            actor: EventActor::User,
            agent_id: Some(binding.root_agent_id.clone()),
            turn_id: Some(turn_id.clone()),
            workspace_id: Some(binding.workspace_id.clone()),
            branch_id: Some(binding.selected_branch_id),
            kind: EventKind::Unknown {
                name: "agent_operator_control".into(),
                payload: json!({
                    "action": action,
                    "target_agent_id": target_agent_id,
                }),
            },
        }) {
            Ok(event) => event.event_id,
            // The interrupt must stay available when the disk is full: the
            // audit event is not causally required to cancel a live child
            // (cancellation itself is write-free, and recording the terminal
            // state is parked and retried once appends succeed again). Other
            // controls chain their own durable events off the operator event,
            // so for them a failed append stays fatal. (OV-00320)
            Err(error) if action == INTERRUPT_AGENT_TOOL => {
                crate::log_warn!(
                    "agent_runtime",
                    "operator interrupt could not be recorded durably ({error}); proceeding without an audit event"
                );
                caused_by
            }
            Err(error) => return Err(error.to_string()),
        };
        let repository_root = self
            .ai_repo_root()
            .ok_or_else(|| "delegated agents require an active Git repository".to_string())?;
        Ok(ActiveSubagentRoot {
            store: services.store.clone(),
            run_id: binding.run_id,
            root_agent_id: binding.root_agent_id,
            repository_id: binding.key.repository_id,
            turn_id,
            caused_by_event: operator_event_id,
            repository_root,
        })
    }

    fn spawn_ai_subagent(
        &mut self,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let args: SpawnAgentArguments =
            serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())?;
        let root = self.active_subagent_root()?;
        let effort = ReasoningEffort::new(args.reasoning_effort.clone())
            .map_err(|error| error.to_string())?;
        let requested_route = RequestedModelRoute {
            catalog_model_id: args.model,
            reasoning_effort: effort,
            fallback_policy: ModelFallbackPolicy::FailClosed,
        };
        // Resolve before allocating any child, workspace, manifest, or
        // lifecycle identity. Invalid model/effort pairs leave no durable
        // dispatch residue.
        let catalog = self.ai_state.subagents.catalog()?;
        let resolved = catalog
            .resolve(&requested_route, true)
            .map_err(|error| error.to_string())?;

        let run = self.ai_state.subagents.run(
            root.store,
            root.run_id.clone(),
            root.root_agent_id.clone(),
            root.repository_id.clone(),
            root.repository_root.clone(),
        )?;
        let manifest_id = ManifestId::new();
        let base_manifest_id = BaseManifestId::new();
        let workspace_id = WorkspaceId::new();
        let capture = self
            .capture_ai_base_manifest(
                &root.repository_root,
                root.repository_id,
                base_manifest_id,
                chrono::Utc::now().to_rfc3339(),
                &run.artifact_store,
            )
            .map_err(|error| error.to_string())?;
        let symbols = self.capture_snapshot_symbols(&root.repository_root);
        let diagnostics = self.capture_snapshot_diagnostics();
        run.register_manifest(manifest_id.clone(), capture.manifest, &root.repository_root)?;

        let agent_kind = match args.agent_kind.as_str() {
            "explorer" => DelegatedAgentKind::Explorer,
            "reviewer" => DelegatedAgentKind::Reviewer,
            _ => return Err("only explorer and reviewer delegated roles are supported".into()),
        };
        let expected_output = match args.expected_output.as_str() {
            "analysis" => DelegationExpectedOutput::Analysis,
            "review_report" => DelegationExpectedOutput::ReviewReport,
            "verification" => DelegationExpectedOutput::Verification,
            _ => return Err("unsupported delegated output contract".into()),
        };
        if args.context_mode != "brief" {
            return Err("only brief delegated context is supported".into());
        }
        let role_name = match agent_kind {
            DelegatedAgentKind::Explorer => AgentKindName::Explorer,
            DelegatedAgentKind::Reviewer => AgentKindName::Reviewer,
        };
        let mut capabilities = BTreeSet::from([AgentCapability::Read]);
        if self.ai_state.subagents.policy().max_depth > 1 {
            capabilities.insert(AgentCapability::DispatchAgents);
        }
        let role = AgentRoleTemplate {
            name: role_name,
            instructions: if capabilities.contains(&AgentCapability::DispatchAgents) {
                "Use only the immutable captured snapshot. You may coordinate bounded read-only descendants for independent work, then synthesize their evidence without mutating source or performing external effects beyond delegated-agent control.".into()
            } else {
                "Use only the immutable captured snapshot. Report bounded evidence and never mutate source or perform external effects.".into()
            },
            capabilities: capabilities.clone(),
            workspace_policy: WorkspacePolicy::ReadOnlyProjection,
            completion_contract: CompletionContract::ReviewReport,
        };
        let envelope = DelegationEnvelope {
            version: 1,
            task_name: args.task_name.clone(),
            objective: args.objective.clone(),
            agent_kind,
            context_mode: DelegationContextMode::Brief,
            expected_output,
            done_when: args.done_when,
            non_goals: args.non_goals,
            relevant_paths: args.relevant_paths,
            parent_brief: None,
            identity: Some(Box::new(DelegationIdentity {
                run_id: root.run_id.clone(),
                parent_agent_id: root.root_agent_id.clone(),
                causing_turn_id: root.turn_id.clone(),
                causing_event_id: root.caused_by_event.clone(),
                workspace_id: workspace_id.clone(),
                manifest_id: manifest_id.clone(),
            })),
            effective_capabilities: capabilities
                .iter()
                .map(|capability| match capability {
                    AgentCapability::Read => "read",
                    AgentCapability::DispatchAgents => "dispatch_agents",
                    _ => "unsupported",
                })
                .map(str::to_string)
                .collect(),
            timeout_seconds: args.timeout_seconds,
            workspace_warnings: capture
                .adapter_issues
                .into_iter()
                .map(|issue| crate::agent_runtime::AgentWorkspaceWarning {
                    kind: crate::agent_runtime::AgentWorkspaceWarningKind::CaptureIssue,
                    path: issue.path,
                    artifact_id: None,
                    detail: issue.detail,
                })
                .collect(),
        };
        run.register_prepared_delegation(
            manifest_id.clone(),
            envelope,
            AgentLoopBudget {
                timeout: std::time::Duration::from_secs(args.timeout_seconds),
                max_provider_events: self
                    .ai_state
                    .subagents
                    .policy()
                    .budgets
                    .max_provider_events_per_agent,
                max_tool_calls: self
                    .ai_state
                    .subagents
                    .policy()
                    .budgets
                    .max_tool_calls_per_agent,
            },
            symbols,
            diagnostics,
        )?;
        let handle = run
            .supervisor
            .dispatch_nonblocking(DispatchRequest {
                task_name: args.task_name.clone(),
                objective: args.objective,
                role,
                requested_route,
                parent_agent_id: Some(root.root_agent_id),
                causing_turn_id: Some(root.turn_id),
                caused_by_event: Some(root.caused_by_event),
                workspace: WorkspaceAssignment {
                    workspace_id,
                    strategy: WorkspaceStrategy::ReadOnlySnapshot {
                        manifest_id: Some(manifest_id.clone()),
                    },
                },
            })
            .map_err(|error| error.to_string())?;
        let state = run
            .supervisor
            .state(&handle.agent_id)
            .map_err(|error| error.to_string())?
            .map(|state| format!("{state:?}").to_lowercase())
            .unwrap_or_else(|| "created".into());
        Ok(json!({
            "task_name": args.task_name,
            "run_id": handle.run_id,
            "agent_id": handle.agent_id,
            "workspace_id": handle.workspace.workspace_id,
            "manifest_id": manifest_id,
            "model": resolved.catalog_model_id,
            "profile": resolved.profile_name,
            "provider": resolved.provider,
            "reasoning_effort": resolved.reasoning_effort,
            "state": state
        }))
    }

    fn send_ai_subagent_message(
        &self,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let args: SendMessageArguments =
            serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())?;
        let root = self.active_subagent_root()?;
        let run = self.ai_state.subagents.run(
            root.store,
            root.run_id,
            root.root_agent_id.clone(),
            root.repository_id,
            root.repository_root,
        )?;
        let recipient_agent_id =
            AgentId::parse(args.agent_id).map_err(|error| error.to_string())?;
        let message = run
            .supervisor
            .send_message(SendAgentMessageRequest {
                sender_agent_id: root.root_agent_id,
                recipient_agent_id,
                causing_turn_id: root.turn_id,
                caused_by_event: root.caused_by_event,
                content: args.message,
            })
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "outcome": "queued",
            "message_event_id": message.message_event_id,
            "agent_id": message.recipient_agent_id,
            "state": "queued"
        }))
    }

    pub(super) fn send_ai_subagent_operator_message(
        &self,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let args: SendMessageArguments =
            serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())?;
        let root = self.operator_subagent_root(SEND_MESSAGE_TOOL, Some(&args.agent_id))?;
        let run = self.ai_state.subagents.run(
            root.store,
            root.run_id,
            root.root_agent_id.clone(),
            root.repository_id,
            root.repository_root,
        )?;
        let recipient_agent_id =
            AgentId::parse(args.agent_id).map_err(|error| error.to_string())?;
        let message = run
            .supervisor
            .send_message(SendAgentMessageRequest {
                sender_agent_id: root.root_agent_id,
                recipient_agent_id,
                causing_turn_id: root.turn_id,
                caused_by_event: root.caused_by_event,
                content: args.message,
            })
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "outcome": "queued",
            "message_event_id": message.message_event_id,
            "agent_id": message.recipient_agent_id,
            "state": "queued"
        }))
    }

    fn list_ai_subagents(&self) -> Result<serde_json::Value, String> {
        let root = self.active_subagent_root()?;
        let run = self.ai_state.subagents.run(
            root.store,
            root.run_id,
            root.root_agent_id.clone(),
            root.repository_id,
            root.repository_root,
        )?;
        let pending = run
            .supervisor
            .mailbox(root.root_agent_id)
            .map_err(|error| error.to_string())?
            .pending()
            .map_err(|error| error.to_string())?;
        let pending_approvals = run
            .approval_broker
            .pending()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|approval| {
                json!({
                    "request_event_id": approval.request_event_id,
                    "agent_id": approval.key.agent_id,
                    "operation_id": approval.key.operation_id,
                    "task_name": approval.request.task_name,
                    "ancestry": approval.request.ancestry,
                    "role": approval.request.role,
                    "model": approval.request.model,
                    "reasoning_effort": approval.request.reasoning_effort,
                    "tool": approval.request.tool_name,
                    "effect": approval.request.normalized_effect,
                    "workspace": approval.request.workspace,
                    "reason": approval.request.reason,
                    "created_at": approval.request.created_at,
                    "deadline_at": approval.request.deadline_at,
                })
            })
            .collect::<Vec<_>>();
        let messages = run
            .supervisor
            .messages()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|message| {
                let (state, detail) = match message.state {
                    crate::agent_runtime::AgentMessageState::Queued => ("queued", None),
                    crate::agent_runtime::AgentMessageState::Delivering { .. } => {
                        ("delivering", None)
                    }
                    crate::agent_runtime::AgentMessageState::Delivered { .. } => {
                        ("delivered", None)
                    }
                    crate::agent_runtime::AgentMessageState::Rejected { detail, .. } => {
                        ("rejected", Some(detail))
                    }
                };
                json!({
                    "message_event_id": message.message_event_id,
                    "sender_agent_id": message.sender_agent_id,
                    "recipient_agent_id": message.recipient_agent_id,
                    "state": state,
                    "detail": detail,
                    "consumed": message.consumption_event_id.is_some(),
                })
            })
            .collect::<Vec<_>>();
        let records = run
            .supervisor
            .dispatches()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|record| {
                json!({
                    "task_name": record.task_name,
                    "agent_id": record.handle.agent_id,
                    "parent_agent_id": record.parent_agent_id,
                    "workspace_id": record.handle.workspace.workspace_id,
                    "workspace": format!("{:?}", record.handle.workspace.strategy),
                    "agent_kind": record.role.name.to_string(),
                    "model": record.resolved_route.catalog_model_id,
                    "profile": record.resolved_route.profile_name,
                    "provider": record.resolved_route.provider,
                    "reasoning_effort": record.resolved_route.reasoning_effort,
                    "state": format!("{:?}", record.state).to_lowercase(),
                    "queue_sequence": record.queue_sequence,
                    "turn_generation": record.turn_generation,
                    "followup_turn_id": record.followup.as_ref().map(|turn| &turn.followup_turn_id),
                })
            })
            .collect::<Vec<_>>();
        let pending_attention = pending.len() + pending_approvals.len();
        Ok(json!({
            "agents": records,
            "pending_approvals": pending_approvals,
            "messages": messages,
            "pending_attention": pending_attention,
        }))
    }

    fn read_ai_handoff_attachment(
        &self,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let root = self.active_subagent_root()?;
        let run = self.ai_state.subagents.run(
            root.store,
            root.run_id,
            root.root_agent_id.clone(),
            root.repository_id,
            root.repository_root,
        )?;
        run.read_handoff_attachment(&root.root_agent_id, arguments)
    }

    fn capture_snapshot_symbols(&self, repository_root: &Path) -> Vec<SnapshotSymbol> {
        let Some(path) = self.buffer().file_path().map(Path::new) else {
            return Vec::new();
        };
        let Ok(relative) = path.strip_prefix(repository_root) else {
            return Vec::new();
        };
        let Ok(path) = RepoPath::parse(relative.to_string_lossy().replace('\\', "/")) else {
            return Vec::new();
        };
        fn flatten(
            output: &mut Vec<SnapshotSymbol>,
            path: &RepoPath,
            symbols: &[crate::navigation_types::OutlineSymbol],
        ) {
            for symbol in symbols {
                // The name's position (0-based), else the symbol's first line.
                let (line, column) = symbol
                    .selection
                    .unwrap_or((symbol.start_line.saturating_sub(1), 0));
                output.push(SnapshotSymbol {
                    name: symbol.name.clone(),
                    kind: symbol.kind.clone(),
                    path: path.clone(),
                    line: line + 1,
                    column: column + 1,
                });
                flatten(output, path, &symbol.children);
            }
        }
        let mut captured = Vec::new();
        flatten(&mut captured, &path, self.outline_symbols());
        captured
    }

    fn capture_snapshot_diagnostics(&self) -> Vec<SnapshotDiagnostic> {
        self.get_project_diagnostics_for_chat()
            .into_iter()
            .filter(|file| {
                file.buffer_revision
                    .is_some_and(|revision| file.lsp_versions.contains(&(revision as i32)))
            })
            .filter_map(|file| {
                let path = RepoPath::parse(file.path).ok()?;
                Some(
                    file.diagnostics
                        .into_iter()
                        .map(move |diagnostic| SnapshotDiagnostic {
                            path: path.clone(),
                            line: diagnostic.line as usize + 1,
                            column: diagnostic.start_character as usize + 1,
                            severity: diagnostic.severity.unwrap_or_else(|| "unknown".into()),
                            message: diagnostic.message,
                        }),
                )
            })
            .flatten()
            .collect()
    }
}

pub(super) fn ensure_run_agent(
    run: &AiSubagentRun,
    agent_id: &AgentId,
    turn_generation: Option<u32>,
) -> Result<crate::agent_runtime::AgentDispatchRecord, String> {
    let record = run
        .supervisor
        .dispatches()
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|record| &record.handle.agent_id == agent_id)
        .ok_or_else(|| format!("agent {agent_id} does not belong to run {}", run.run_id))?;
    if turn_generation.is_some_and(|generation| generation != record.turn_generation) {
        return Err(format!(
            "stale agent generation: expected {}, current is {}",
            turn_generation.unwrap_or_default(),
            record.turn_generation
        ));
    }
    Ok(record)
}

pub(crate) enum PreparedAsyncSubagentControl {
    Wait {
        mailbox: crate::agent_runtime::AgentMailbox,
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

impl PreparedAsyncSubagentControl {
    pub(crate) async fn execute(self) -> ToolResult {
        let result: Result<serde_json::Value, String> = match self {
            Self::Wait { mailbox, timeout } => match mailbox.wait(timeout).await {
                Ok(crate::agent_runtime::MailboxWaitOutcome::TimedOut) => {
                    Ok(json!({ "outcome": "timed_out", "updates": [] }))
                }
                Ok(crate::agent_runtime::MailboxWaitOutcome::Updates(entries)) => {
                    let updates = entries
                        .iter()
                        .map(|entry| {
                            json!({
                                "notification_event_id": entry.notification_event_id,
                                "sequence": entry.sequence,
                                "recorded_at": entry.recorded_at,
                                "notification": entry.notification,
                            })
                        })
                        .collect::<Vec<_>>();
                    Ok(json!({ "outcome": "updates", "updates": updates }))
                }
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
                        "state": "queued",
                    })
                })
                .map_err(|error| error.to_string()),
        };
        match result {
            Ok(value) => ToolResult::Success(value.to_string()),
            Err(error) => ToolResult::Error(error),
        }
    }
}
