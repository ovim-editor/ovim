//! Provider-facing nested subagent tools and handoff attachment handling.

use super::{
    preserved_invalid_result, supervisor_config, AiSubagentRun, FollowupAgentArguments,
    InterruptAgentArguments, SendMessageArguments, SpawnAgentArguments,
};
use crate::agent_runtime::{
    AgentCapability, AgentDispatchRecord, AgentFuture, AgentKindName, AgentLoopBudget,
    AgentLoopInputFactory, AgentRoleTemplate, AgentSupervisor, AgentToolCall, AgentToolError,
    AgentToolExtension, AgentToolResult, CompletionContract, DelegatedAgentKind,
    DelegatedAgentPolicy, DelegationContextMode, DelegationEnvelope, DelegationExpectedOutput,
    DelegationIdentity, DispatchRequest, FollowupAgentRequest, ModelFallbackPolicy,
    ReasoningEffort, RequestedModelRoute, ScopedTool, SendAgentMessageRequest,
    SubagentModelCatalog, WorkspaceAssignment, WorkspacePolicy, WorkspaceStrategy,
    MAX_HANDOFF_ATTACHMENTS, MAX_HANDOFF_ATTACHMENT_BYTES, MAX_HANDOFF_ATTACHMENT_TOTAL_BYTES,
};
use crate::ai::tools::subagents::{
    delegated_attachment_tools, delegated_parent_control_tools, CREATE_HANDOFF_ATTACHMENT_TOOL,
    FOLLOWUP_AGENT_TOOL, INTERRUPT_AGENT_TOOL, LIST_AGENTS_TOOL, READ_HANDOFF_ATTACHMENT_TOOL,
    SEND_MESSAGE_TOOL, SPAWN_AGENT_TOOL, WAIT_AGENT_TOOL,
};
use crate::run_log::{
    AgentAttachmentEvent, AgentId, ArtifactExportPolicy, ArtifactId, ArtifactRecord,
    ArtifactRetention, ArtifactSource, ArtifactState, ContentRepresentation, EventActor, EventKind,
    ManifestId, NewRunEvent, RunEventSink, WorkspaceId, AGENT_ATTACHMENT_EVENT_VERSION,
};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, Weak};

/// Bridges provider-facing child controls back into the run-owned durable
/// supervisor. The weak run reference avoids a cycle through the input
/// factory, which owns this extension for the lifetime of provider sessions.
pub(super) struct EditorAgentToolExtension {
    run: Mutex<Weak<AiSubagentRun>>,
    policy: DelegatedAgentPolicy,
    catalog: Arc<SubagentModelCatalog>,
}

impl EditorAgentToolExtension {
    pub(super) fn new(policy: DelegatedAgentPolicy, catalog: Arc<SubagentModelCatalog>) -> Self {
        Self {
            run: Mutex::new(Weak::new()),
            policy,
            catalog,
        }
    }

    pub(super) fn attach(&self, run: &Arc<AiSubagentRun>) -> Result<(), String> {
        let mut slot = self
            .run
            .lock()
            .map_err(|_| "delegated control run binding is poisoned".to_string())?;
        if slot.strong_count() > 0 {
            return Err("delegated control run is already attached".into());
        }
        *slot = Arc::downgrade(run);
        Ok(())
    }

    fn attached_run(&self) -> Result<Arc<AiSubagentRun>, AgentToolError> {
        self.run
            .lock()
            .map_err(|_| AgentToolError::new("delegated control run binding is poisoned"))?
            .upgrade()
            .ok_or_else(|| AgentToolError::new("delegated control run is unavailable"))
    }
}

impl AgentToolExtension for EditorAgentToolExtension {
    fn scoped_tools(&self, dispatch: &AgentDispatchRecord) -> Result<Vec<ScopedTool>, String> {
        let mut tools = delegated_attachment_tools().map_err(|error| error.to_string())?;
        if !dispatch
            .role
            .capabilities
            .contains(&AgentCapability::DispatchAgents)
        {
            return Ok(tools);
        }
        tools.extend(
            delegated_parent_control_tools(self.catalog.as_ref(), &self.policy)
                .map_err(|error| error.to_string())?,
        );
        Ok(tools)
    }

    fn execute(
        &self,
        call: AgentToolCall,
    ) -> AgentFuture<'_, Result<AgentToolResult, AgentToolError>> {
        Box::pin(async move {
            let run = self.attached_run()?;
            let result = match call.tool_name.as_str() {
                SPAWN_AGENT_TOOL => run.spawn_nested_agent(&call, &self.policy, &self.catalog),
                LIST_AGENTS_TOOL => run.list_nested_agents(&call.handle.agent_id),
                WAIT_AGENT_TOOL => run.wait_nested_agents(&call).await,
                SEND_MESSAGE_TOOL => run.send_nested_agent_message(&call),
                FOLLOWUP_AGENT_TOOL => run.followup_nested_agent(&call, &self.policy).await,
                INTERRUPT_AGENT_TOOL => run.interrupt_nested_agent(&call).await,
                CREATE_HANDOFF_ATTACHMENT_TOOL => run.create_handoff_attachment(&call),
                READ_HANDOFF_ATTACHMENT_TOOL => {
                    run.read_handoff_attachment(&call.handle.agent_id, &call.arguments)
                }
                _ => Err(format!(
                    "{} is not a delegated coordination tool",
                    call.tool_name
                )),
            }
            .map_err(AgentToolError::new)?;
            Ok(AgentToolResult::completed(Some(result)))
        })
    }
}

impl AiSubagentRun {
    pub(super) fn create_handoff_attachment(
        &self,
        call: &AgentToolCall,
    ) -> Result<serde_json::Value, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Arguments {
            name: String,
            media_type: String,
            content: String,
        }
        let args: Arguments =
            serde_json::from_value(call.arguments.clone()).map_err(|error| error.to_string())?;
        if args.name.trim().is_empty() || args.name.contains('/') || args.name.contains('\\') {
            return Err("attachment name must be a non-empty file name".into());
        }
        if !valid_media_type(&args.media_type) {
            return Err(
                "attachment media_type must be a normalized IANA-style type/subtype".into(),
            );
        }
        if args.content.len() > MAX_HANDOFF_ATTACHMENT_BYTES {
            return Err(format!(
                "attachment is {} bytes, maximum is {MAX_HANDOFF_ATTACHMENT_BYTES}",
                args.content.len()
            ));
        }
        let events = self
            .store
            .events(&self.run_id)
            .map_err(|error| error.to_string())?;
        let owned = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::AgentAttachment(attachment)
                    if event.agent_id.as_ref() == Some(&call.handle.agent_id) =>
                {
                    Some(attachment)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let prior_bytes = owned
            .iter()
            .filter_map(|attachment| match attachment.artifact.state {
                ArtifactState::Available { byte_len, .. } => Some(byte_len),
                _ => None,
            })
            .sum::<u64>();
        validate_attachment_budget(owned.len(), prior_bytes, args.content.len())?;
        let stored = self
            .artifact_store
            .put_bytes(args.content.as_bytes())
            .map_err(|error| error.to_string())?;
        let artifact = ArtifactRecord {
            artifact_id: ArtifactId::new(),
            state: ArtifactState::Available {
                blob_id: stored.blob_id,
                byte_len: stored.byte_len,
            },
            source: ArtifactSource::AgentHandoff {
                name: args.name.clone(),
            },
            representation: ContentRepresentation::EditorText {
                encoding: Some("utf-8".into()),
                line_endings: None,
            },
            media_type: Some(args.media_type.clone()),
            retention: ArtifactRetention::Run,
            export_policy: ArtifactExportPolicy::Include,
        };
        self.store
            .append(NewRunEvent {
                run_id: self.run_id.clone(),
                caused_by: Some(call.caused_by_event.clone()),
                operation_id: None,
                provider_call_id: None,
                actor: EventActor::Agent(call.handle.agent_id.clone()),
                agent_id: Some(call.handle.agent_id.clone()),
                turn_id: call.causing_turn_id.clone(),
                workspace_id: Some(call.handle.workspace.workspace_id.clone()),
                branch_id: None,
                kind: EventKind::AgentAttachment(AgentAttachmentEvent {
                    version: AGENT_ATTACHMENT_EVENT_VERSION,
                    name: args.name.clone(),
                    artifact: artifact.clone(),
                }),
            })
            .map_err(|error| error.to_string())?;
        Ok(
            json!({ "artifact_id": artifact.artifact_id, "name": args.name,
            "media_type": args.media_type, "byte_len": stored.byte_len }),
        )
    }

    pub(super) fn read_handoff_attachment(
        &self,
        reader: &AgentId,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Arguments {
            artifact_id: ArtifactId,
        }
        let args: Arguments =
            serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())?;
        let events = self
            .store
            .events(&self.run_id)
            .map_err(|error| error.to_string())?;
        let (owner, attachment) = events
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::AgentAttachment(value)
                    if value.artifact.artifact_id == args.artifact_id =>
                {
                    event.agent_id.as_ref().map(|owner| (owner, value))
                }
                _ => None,
            })
            .ok_or_else(|| format!("unknown handoff attachment {}", args.artifact_id))?;
        let records = self
            .supervisor
            .dispatches()
            .map_err(|error| error.to_string())?;
        let authorized = reader == &self.root_agent_id
            || reader == owner
            || records
                .iter()
                .find(|record| &record.handle.agent_id == owner)
                .is_some_and(|record| record.parent_agent_id.as_ref() == Some(reader));
        if !authorized {
            return Err("attachment is not owned by this agent or a direct child".into());
        }
        let ArtifactState::Available { blob_id, .. } = attachment.artifact.state else {
            return Err("attachment content is unavailable".into());
        };
        let bytes = self
            .artifact_store
            .read(blob_id)
            .map_err(|error| error.to_string())?;
        let content =
            String::from_utf8(bytes).map_err(|_| "attachment is not UTF-8 text".to_string())?;
        Ok(
            json!({ "artifact_id": args.artifact_id, "name": attachment.name,
            "media_type": attachment.artifact.media_type, "content": content }),
        )
    }

    fn spawn_nested_agent(
        &self,
        call: &AgentToolCall,
        policy: &DelegatedAgentPolicy,
        catalog: &SubagentModelCatalog,
    ) -> Result<serde_json::Value, String> {
        let args: SpawnAgentArguments =
            serde_json::from_value(call.arguments.clone()).map_err(|error| error.to_string())?;
        let causing_turn_id = call
            .causing_turn_id
            .clone()
            .ok_or_else(|| "nested delegation requires an attributed parent turn".to_string())?;
        let records = self
            .supervisor
            .dispatches()
            .map_err(|error| error.to_string())?;
        let parent_depth =
            agent_record_depth(&records, &call.handle.agent_id, &self.root_agent_id)?;
        let child_depth = parent_depth.saturating_add(1);
        if child_depth > policy.max_depth {
            return Err(format!(
                "delegation depth {child_depth} exceeds configured maximum {}",
                policy.max_depth
            ));
        }
        let parent = records
            .iter()
            .find(|record| record.handle.agent_id == call.handle.agent_id)
            .ok_or_else(|| format!("unknown delegated parent {}", call.handle.agent_id))?;
        if parent.handle.workspace != call.handle.workspace {
            return Err("delegated parent workspace identity changed".into());
        }
        let source_manifest_id = match &parent.handle.workspace.strategy {
            WorkspaceStrategy::ReadOnlySnapshot {
                manifest_id: Some(manifest_id),
            } => manifest_id,
            _ => return Err("nested delegation requires an immutable parent snapshot".into()),
        };

        let effort = ReasoningEffort::new(args.reasoning_effort.clone())
            .map_err(|error| error.to_string())?;
        let requested_route = RequestedModelRoute {
            catalog_model_id: args.model,
            reasoning_effort: effort,
            fallback_policy: ModelFallbackPolicy::FailClosed,
        };
        let resolved = catalog
            .resolve(&requested_route, true)
            .map_err(|error| error.to_string())?;
        let (agent_kind, role_name) = match args.agent_kind.as_str() {
            "explorer" => (DelegatedAgentKind::Explorer, AgentKindName::Explorer),
            "reviewer" => (DelegatedAgentKind::Reviewer, AgentKindName::Reviewer),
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

        // A descendant gets a fresh durable manifest identity while reading
        // exactly the parent's immutable content. This preserves one envelope
        // per dispatch and prevents live editor changes from leaking downward.
        let source_manifest = self
            .manifest_registry
            .load(source_manifest_id)
            .map_err(|error| error.to_string())?;
        let source_prepared = self
            .delegation_registry
            .load(source_manifest_id)
            .map_err(|error| error.to_string())?;
        let manifest_id = ManifestId::new();
        let workspace_id = WorkspaceId::new();
        self.register_manifest(manifest_id.clone(), source_manifest, &self.repository_root)?;

        let can_delegate = child_depth < policy.max_depth;
        let mut capabilities = BTreeSet::from([AgentCapability::Read]);
        if can_delegate {
            capabilities.insert(AgentCapability::DispatchAgents);
        }
        let role = AgentRoleTemplate {
            name: role_name,
            instructions: if can_delegate {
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
            parent_brief: Some(format!(
                "Delegated by {} at depth {parent_depth}; return evidence to that parent.",
                parent.task_name
            )),
            identity: Some(Box::new(DelegationIdentity {
                run_id: self.run_id.clone(),
                parent_agent_id: call.handle.agent_id.clone(),
                causing_turn_id: causing_turn_id.clone(),
                causing_event_id: call.caused_by_event.clone(),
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
            workspace_warnings: source_prepared.envelope.workspace_warnings.clone(),
        };
        self.register_prepared_delegation(
            manifest_id.clone(),
            envelope,
            AgentLoopBudget {
                timeout: std::time::Duration::from_secs(args.timeout_seconds),
                max_provider_events: policy.budgets.max_provider_events_per_agent,
                max_tool_calls: policy.budgets.max_tool_calls_per_agent,
            },
            source_prepared.symbols,
            source_prepared.diagnostics,
        )?;
        let handle = self
            .supervisor
            .dispatch_nonblocking(DispatchRequest {
                task_name: args.task_name.clone(),
                objective: args.objective,
                role,
                requested_route,
                parent_agent_id: Some(call.handle.agent_id.clone()),
                causing_turn_id: Some(causing_turn_id),
                caused_by_event: Some(call.caused_by_event.clone()),
                workspace: WorkspaceAssignment {
                    workspace_id,
                    strategy: WorkspaceStrategy::ReadOnlySnapshot {
                        manifest_id: Some(manifest_id.clone()),
                    },
                },
            })
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "outcome": "queued",
            "task_name": args.task_name,
            "run_id": handle.run_id,
            "agent_id": handle.agent_id,
            "parent_agent_id": call.handle.agent_id,
            "depth": child_depth,
            "remaining_depth": policy.max_depth.saturating_sub(child_depth),
            "workspace_id": handle.workspace.workspace_id,
            "manifest_id": manifest_id,
            "model": resolved.catalog_model_id,
            "reasoning_effort": resolved.reasoning_effort,
        }))
    }

    fn list_nested_agents(&self, parent: &AgentId) -> Result<serde_json::Value, String> {
        let records = self
            .supervisor
            .dispatches()
            .map_err(|error| error.to_string())?;
        let events = self
            .store
            .events(&self.run_id)
            .map_err(|error| error.to_string())?;
        let pending_notifications = self
            .supervisor
            .mailbox(parent.clone())
            .map_err(|error| error.to_string())?
            .pending()
            .map_err(|error| error.to_string())?
            .len();
        let snapshot = crate::agent_runtime::build_agent_snapshot(
            self.run_id.clone(),
            self.root_agent_id.clone(),
            records,
            &events,
            self.supervisor
                .messages()
                .map_err(|error| error.to_string())?,
            self.approval_broker
                .pending()
                .map_err(|error| error.to_string())?,
            self.approval_broker
                .resolved()
                .map_err(|error| error.to_string())?,
            pending_notifications,
        )?;
        let attention = snapshot.attention.clone();
        let pending_attention = snapshot.pending_attention;
        let pending_updates = snapshot.pending_updates;
        let agents = snapshot
            .agents
            .into_iter()
            .filter(|agent| {
                agent.parent_agent_id.as_ref() == Some(parent)
                    || agent.ancestry.iter().any(|ancestor| ancestor == parent)
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "agents": agents,
            "pending_attention": pending_attention,
            "pending_updates": pending_updates,
            "attention": attention,
        }))
    }

    async fn wait_nested_agents(&self, call: &AgentToolCall) -> Result<serde_json::Value, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Arguments {
            timeout_seconds: u64,
        }
        let args: Arguments =
            serde_json::from_value(call.arguments.clone()).map_err(|error| error.to_string())?;
        let mailbox = self
            .supervisor
            .mailbox(call.handle.agent_id.clone())
            .map_err(|error| error.to_string())?;
        match self
            .supervisor
            .wait_for_agent_updates(
                &call.handle,
                std::time::Duration::from_secs(args.timeout_seconds),
            )
            .await
            .map_err(|error| error.to_string())?
        {
            crate::agent_runtime::MailboxWaitOutcome::TimedOut => {
                Ok(json!({ "outcome": "timed_out", "updates": [] }))
            }
            crate::agent_runtime::MailboxWaitOutcome::Updates(entries) => {
                let events = self
                    .store
                    .events(&self.run_id)
                    .map_err(|error| error.to_string())?;
                let updates = entries
                    .iter()
                    .map(|entry| {
                        json!({
                            "notification_event_id": entry.notification_event_id,
                            "sequence": entry.sequence,
                            "recorded_at": entry.recorded_at,
                            "notification": entry.notification,
                            "preserved_invalid_result": preserved_invalid_result(
                                &events,
                                &entry.notification,
                            ),
                        })
                    })
                    .collect::<Vec<_>>();
                for entry in &entries {
                    mailbox
                        .consume(&entry.notification_event_id)
                        .map_err(|error| error.to_string())?;
                }
                Ok(json!({ "outcome": "updates", "updates": updates }))
            }
        }
    }

    fn send_nested_agent_message(&self, call: &AgentToolCall) -> Result<serde_json::Value, String> {
        let args: SendMessageArguments =
            serde_json::from_value(call.arguments.clone()).map_err(|error| error.to_string())?;
        let causing_turn_id = call
            .causing_turn_id
            .clone()
            .ok_or_else(|| "nested steering requires an attributed parent turn".to_string())?;
        let recipient = AgentId::parse(args.agent_id).map_err(|error| error.to_string())?;
        ensure_descendant_control(&self.supervisor, &call.handle.agent_id, &recipient)?;
        let message = self
            .supervisor
            .send_message(SendAgentMessageRequest {
                sender_agent_id: call.handle.agent_id.clone(),
                recipient_agent_id: recipient,
                causing_turn_id,
                caused_by_event: call.caused_by_event.clone(),
                content: args.message,
            })
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "outcome": "queued",
            "agent_id": message.recipient_agent_id,
            "message_event_id": message.message_event_id,
        }))
    }

    async fn followup_nested_agent(
        &self,
        call: &AgentToolCall,
        policy: &DelegatedAgentPolicy,
    ) -> Result<serde_json::Value, String> {
        let args: FollowupAgentArguments =
            serde_json::from_value(call.arguments.clone()).map_err(|error| error.to_string())?;
        let causing_turn_id = call
            .causing_turn_id
            .clone()
            .ok_or_else(|| "nested follow-up requires an attributed parent turn".to_string())?;
        let agent_id = AgentId::parse(args.agent_id).map_err(|error| error.to_string())?;
        ensure_descendant_control(&self.supervisor, &call.handle.agent_id, &agent_id)?;
        let record = self
            .supervisor
            .dispatches()
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|record| record.handle.agent_id == agent_id)
            .ok_or_else(|| format!("unknown delegated agent {agent_id}"))?;
        let budget = self
            .input_factory
            .build(&record)
            .map_err(|error| error.to_string())?
            .budget
            .unwrap_or_else(|| supervisor_config(policy).child_budget);
        let followup = self
            .supervisor
            .followup_agent(FollowupAgentRequest {
                agent_id,
                parent_agent_id: call.handle.agent_id.clone(),
                causing_turn_id,
                caused_by_event: call.caused_by_event.clone(),
                objective: args.objective,
                capabilities: None,
                budget,
                retained_session_requested: false,
            })
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "outcome": "queued",
            "agent_id": followup.handle.agent_id,
            "followup_turn_id": followup.followup_turn_id,
            "turn_generation": followup.turn_generation,
        }))
    }

    async fn interrupt_nested_agent(
        &self,
        call: &AgentToolCall,
    ) -> Result<serde_json::Value, String> {
        let args: InterruptAgentArguments =
            serde_json::from_value(call.arguments.clone()).map_err(|error| error.to_string())?;
        let agent_id = AgentId::parse(args.agent_id).map_err(|error| error.to_string())?;
        ensure_descendant_control(&self.supervisor, &call.handle.agent_id, &agent_id)?;
        let interrupted = self
            .supervisor
            .interrupt(&agent_id, args.reason)
            .await
            .map_err(|error| error.to_string())?;
        Ok(json!({ "outcome": "interrupted", "agent_ids": interrupted }))
    }
}

pub(super) fn validate_attachment_budget(
    existing_count: usize,
    existing_bytes: u64,
    requested_bytes: usize,
) -> Result<(), String> {
    if existing_count >= MAX_HANDOFF_ATTACHMENTS {
        return Err(format!(
            "agent already created the maximum of {MAX_HANDOFF_ATTACHMENTS} handoff attachments"
        ));
    }
    let requested_bytes = u64::try_from(requested_bytes)
        .map_err(|_| "attachment size does not fit durable accounting".to_string())?;
    let total_limit =
        u64::try_from(MAX_HANDOFF_ATTACHMENT_TOTAL_BYTES).expect("attachment total limit fits u64");
    if existing_bytes.saturating_add(requested_bytes) > total_limit {
        return Err(format!(
            "agent handoff attachments would exceed the {MAX_HANDOFF_ATTACHMENT_TOTAL_BYTES}-byte total limit"
        ));
    }
    Ok(())
}

fn valid_media_type(value: &str) -> bool {
    fn token(value: &str) -> bool {
        !value.is_empty()
            && value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(
                        byte,
                        b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
                    )
            })
    }
    value
        .split_once('/')
        .is_some_and(|(kind, subtype)| token(kind) && token(subtype))
}

fn agent_record_depth(
    records: &[AgentDispatchRecord],
    agent_id: &AgentId,
    root_agent_id: &AgentId,
) -> Result<usize, String> {
    let mut current = agent_id;
    let mut seen = BTreeSet::new();
    let mut depth = 0usize;
    while current != root_agent_id {
        if !seen.insert(current.clone()) {
            return Err("delegated ancestry contains a cycle".into());
        }
        let record = records
            .iter()
            .find(|record| &record.handle.agent_id == current)
            .ok_or_else(|| format!("unknown delegated ancestor {current}"))?;
        depth = depth.saturating_add(1);
        current = record
            .parent_agent_id
            .as_ref()
            .ok_or_else(|| format!("delegated agent {current} has no parent"))?;
    }
    Ok(depth)
}

fn ensure_descendant_control(
    supervisor: &AgentSupervisor,
    parent: &AgentId,
    target: &AgentId,
) -> Result<(), String> {
    let records = supervisor.dispatches().map_err(|error| error.to_string())?;
    let target_record = records
        .iter()
        .find(|record| &record.handle.agent_id == target)
        .ok_or_else(|| format!("unknown delegated agent {target}"))?;
    if target_record.parent_agent_id.as_ref() != Some(parent) {
        return Err(format!(
            "delegated agent {parent} may control only its direct children"
        ));
    }
    Ok(())
}
