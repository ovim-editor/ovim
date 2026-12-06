//! Provider-independent multi-agent dispatch and scheduling policy.
//!
//! This module allocates ovim agent identities and records scheduling state. It
//! deliberately does not start provider sessions or create Git worktrees.

mod projection;
mod rehydrate;
mod snapshot;
mod types;

#[cfg(test)]
mod tests;

pub use projection::{AgentFollowProjection, ProjectedAgent, ProjectionError};
pub(crate) use snapshot::validated_terminal_handoff;
pub use types::{
    AgentCapability, AgentDispatchRecord, AgentFollowupTurn, AgentKind, AgentKindName,
    AgentRoleTemplate, CompletionContract, DispatchError, DispatchHandle, DispatchRequest,
    DispatchState, DispatchTerminalRecord, FollowupAgentHandle, FollowupAgentRequest,
    WorkspaceAssignment, WorkspacePolicy, WorkspaceStrategy,
};

use crate::agent_runtime::{
    HandoffStatus, RequestedModelRoute, ResolvedModelRoute, SubagentModelCatalog, ValidatedHandoff,
};
use crate::run_log::{
    AgentFollowupBudgetSnapshot, AgentFollowupEvent, AgentHandoffEvent, AgentId, ArtifactId,
    EventActor, EventEnvelope, EventId, EventKind, NewRunEvent, OperationId, RunEventSink, RunId,
    TurnId, WorkspaceId, AGENT_FOLLOWUP_EVENT_VERSION,
};
use snapshot::{
    apply_runtime_operation, capability_snapshot, dispatch_record, dispatch_spec_snapshot,
    is_runtime_trace_event, lifecycle_event, same_effective_route, terminal_state_for_handoff,
    valid_task_name, valid_transition, validate_runtime_operation,
};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) struct ScheduledAgent {
    pub(super) handle: DispatchHandle,
    pub(super) role: AgentRoleTemplate,
    pub(super) requested_route: RequestedModelRoute,
    pub(super) resolved_route: ResolvedModelRoute,
    pub(super) task_name: String,
    pub(super) objective: String,
    pub(super) parent_agent_id: Option<AgentId>,
    pub(super) causing_turn_id: Option<TurnId>,
    pub(super) turn_generation: u32,
    pub(super) followup: Option<AgentFollowupTurn>,
    pub(super) followup_authorized: bool,
    pub(super) state: DispatchState,
    pub(super) queue_sequence: u64,
    pub(super) last_event_id: EventId,
    pub(super) pending_handoff: Option<PendingHandoff>,
    pub(super) runtime_operations: HashMap<OperationId, RuntimeOperationState>,
}

/// A validated handoff that is durable but whose terminal lifecycle event has
/// not been appended yet — the window between the two appends in
/// `finish_with_handoff_and_warnings`. The envelope is retained so the
/// transition can be resumed in-process via `complete_pending_handoff`
/// (with the parent still notified) instead of waiting for a restart
/// rehydrate. (OV-00318)
#[derive(Clone, Debug)]
pub(super) struct PendingHandoff {
    pub(super) status: HandoffStatus,
    pub(super) handoff_event: EventEnvelope,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RuntimeOperationState {
    Intended,
    Started,
    Terminal,
}

pub struct AgentDispatchScheduler {
    pub(super) run_id: RunId,
    pub(super) sink: Arc<dyn RunEventSink>,
    pub(super) model_catalog: Arc<SubagentModelCatalog>,
    pub(super) external_parent: Option<AgentId>,
    pub(super) agents: HashMap<AgentId, ScheduledAgent>,
    pub(super) shared_writer: HashMap<WorkspaceId, AgentId>,
}

impl AgentDispatchScheduler {
    pub fn new(
        run_id: RunId,
        sink: Arc<dyn RunEventSink>,
        model_catalog: Arc<SubagentModelCatalog>,
    ) -> Self {
        Self {
            run_id,
            sink,
            model_catalog,
            external_parent: None,
            agents: HashMap::new(),
            shared_writer: HashMap::new(),
        }
    }

    /// Admit one root agent owned by the interactive runtime rather than this
    /// scheduler. Child lifecycle still records that exact parent and causing
    /// turn; only execution ownership stays outside the delegated scheduler.
    pub fn set_external_parent(&mut self, parent: AgentId) {
        self.external_parent = Some(parent);
    }

    pub fn dispatch(&mut self, request: DispatchRequest) -> Result<DispatchHandle, DispatchError> {
        self.validate_request(&request)?;
        let resolved_route = self
            .model_catalog
            .resolve(
                &request.requested_route,
                !request.role.capabilities.is_empty(),
            )
            .map_err(DispatchError::ModelRoute)?;
        let agent_id = AgentId::new();
        if request.role.can_write()
            && matches!(
                request.workspace.strategy,
                WorkspaceStrategy::SharedWorkspace
            )
        {
            if let Some(holder) = self.shared_writer.get(&request.workspace.workspace_id) {
                return Err(DispatchError::SharedWorkspaceWriterHeld {
                    workspace_id: request.workspace.workspace_id.clone(),
                    holder: holder.clone(),
                });
            }
        }
        let handle = DispatchHandle {
            run_id: self.run_id.clone(),
            agent_id: agent_id.clone(),
            workspace: request.workspace.clone(),
        };
        let created_event = self
            .sink
            .append(NewRunEvent {
                run_id: self.run_id.clone(),
                caused_by: request.caused_by_event.clone(),
                operation_id: None,
                provider_call_id: None,
                actor: request
                    .parent_agent_id
                    .clone()
                    .map(EventActor::Agent)
                    .unwrap_or_else(|| EventActor::System("agent_scheduler".into())),
                agent_id: Some(agent_id.clone()),
                turn_id: request.causing_turn_id.clone(),
                workspace_id: Some(request.workspace.workspace_id.clone()),
                branch_id: None,
                kind: lifecycle_event(
                    &agent_id,
                    request.parent_agent_id.clone(),
                    &request.role,
                    Some(request.objective.clone()),
                    Some(dispatch_spec_snapshot(
                        &request.role,
                        &request.task_name,
                        &request.requested_route,
                        &resolved_route,
                        &request.workspace.strategy,
                    )),
                    DispatchState::Created,
                    None,
                ),
            })
            .map_err(DispatchError::RunLog)?;
        let queued_event = self
            .sink
            .append(NewRunEvent {
                run_id: self.run_id.clone(),
                caused_by: Some(created_event.event_id.clone()),
                operation_id: None,
                provider_call_id: None,
                actor: EventActor::System("agent_scheduler".into()),
                agent_id: Some(agent_id.clone()),
                turn_id: request.causing_turn_id.clone(),
                workspace_id: Some(request.workspace.workspace_id.clone()),
                branch_id: None,
                kind: lifecycle_event(
                    &agent_id,
                    request.parent_agent_id.clone(),
                    &request.role,
                    Some(request.objective.clone()),
                    None,
                    DispatchState::Queued,
                    None,
                ),
            })
            .map_err(|source| DispatchError::QueueAfterCreationFailed {
                agent_id: agent_id.clone(),
                created_event_id: created_event.event_id,
                source,
            })?;
        if request.role.can_write()
            && matches!(
                request.workspace.strategy,
                WorkspaceStrategy::SharedWorkspace
            )
        {
            self.shared_writer
                .insert(request.workspace.workspace_id.clone(), agent_id.clone());
        }
        self.agents.insert(
            agent_id,
            ScheduledAgent {
                handle: handle.clone(),
                role: request.role,
                requested_route: request.requested_route,
                resolved_route,
                task_name: request.task_name,
                objective: request.objective,
                parent_agent_id: request.parent_agent_id,
                causing_turn_id: request.causing_turn_id,
                turn_generation: 0,
                followup: None,
                followup_authorized: false,
                state: DispatchState::Queued,
                queue_sequence: queued_event.sequence,
                last_event_id: queued_event.event_id,
                pending_handoff: None,
                runtime_operations: HashMap::new(),
            },
        );
        Ok(handle)
    }

    /// Reopen one completed/interrupted child as a fresh turn on the same
    /// Ovim identity. The authorization event is durable before Queued, so a
    /// stop at either edge is replayable without interpreting a terminal child
    /// as still running.
    pub fn begin_followup(
        &mut self,
        request: FollowupAgentRequest,
    ) -> Result<FollowupAgentHandle, DispatchError> {
        if request.objective.trim().is_empty() || request.objective.len() > 8 * 1024 {
            return Err(DispatchError::InvalidFollowupObjective);
        }
        if request.budget.timeout.is_zero()
            || request.budget.max_provider_events == 0
            || request.budget.max_tool_calls == 0
        {
            return Err(DispatchError::InvalidFollowupBudget);
        }
        let agent = self
            .agents
            .get(&request.agent_id)
            .ok_or_else(|| DispatchError::UnknownAgent(request.agent_id.clone()))?;
        if !matches!(
            agent.state,
            DispatchState::Completed | DispatchState::Interrupted
        ) || agent.followup_authorized
        {
            return Err(DispatchError::FollowupIneligible {
                agent_id: request.agent_id,
                state: agent.state.clone(),
            });
        }
        let expected_parent = agent
            .parent_agent_id
            .as_ref()
            .or(self.external_parent.as_ref())
            .ok_or_else(|| DispatchError::UnknownParent(request.parent_agent_id.clone()))?;
        if expected_parent != &request.parent_agent_id {
            return Err(DispatchError::FollowupParentMismatch {
                agent_id: request.agent_id,
                parent_agent_id: request.parent_agent_id,
            });
        }
        let parent_event = self
            .sink
            .event(&self.run_id, &request.caused_by_event)
            .map_err(DispatchError::RunLog)?
            .ok_or_else(|| DispatchError::CausingEventNotFound(request.caused_by_event.clone()))?;
        if parent_event.agent_id.as_ref() != Some(expected_parent)
            || parent_event.turn_id.as_ref() != Some(&request.causing_turn_id)
        {
            return Err(DispatchError::FollowupParentCauseMismatch(
                request.caused_by_event,
            ));
        }
        let capabilities = request
            .capabilities
            .unwrap_or_else(|| agent.role.capabilities.clone());
        if capabilities.is_empty() || !capabilities.is_subset(&agent.role.capabilities) {
            return Err(DispatchError::FollowupCapabilityWidening(
                agent.handle.agent_id.clone(),
            ));
        }
        let resolved = self
            .model_catalog
            .resolve(&agent.requested_route, true)
            .map_err(DispatchError::ModelRoute)?;
        if !same_effective_route(&resolved, &agent.resolved_route) {
            return Err(DispatchError::FollowupRouteChanged(
                agent.handle.agent_id.clone(),
            ));
        }
        let prior_terminal_event = self
            .sink
            .event(&self.run_id, &agent.last_event_id)
            .map_err(DispatchError::RunLog)?
            .ok_or_else(|| DispatchError::InvalidHistory("terminal event is missing".into()))?;
        let prior_handoff_event_id = prior_terminal_event.caused_by.clone().ok_or_else(|| {
            DispatchError::InvalidHistory("terminal event has no handoff cause".into())
        })?;
        let prior_handoff_event = self
            .sink
            .event(&self.run_id, &prior_handoff_event_id)
            .map_err(DispatchError::RunLog)?
            .ok_or_else(|| DispatchError::InvalidHistory("prior handoff is missing".into()))?;
        let EventKind::AgentHandoff(prior_handoff) = prior_handoff_event.kind else {
            return Err(DispatchError::InvalidHistory(
                "terminal cause is not a handoff".into(),
            ));
        };
        let turn_generation = agent
            .turn_generation
            .checked_add(1)
            .ok_or(DispatchError::FollowupGenerationOverflow)?;
        let followup_turn_id = TurnId::new();
        let timeout_millis = u64::try_from(request.budget.timeout.as_millis())
            .map_err(|_| DispatchError::InvalidFollowupBudget)?;
        let followup_event = self
            .sink
            .append(NewRunEvent {
                run_id: self.run_id.clone(),
                caused_by: Some(prior_terminal_event.event_id.clone()),
                operation_id: None,
                provider_call_id: None,
                actor: EventActor::Agent(request.parent_agent_id.clone()),
                agent_id: Some(agent.handle.agent_id.clone()),
                turn_id: Some(followup_turn_id.clone()),
                workspace_id: Some(agent.handle.workspace.workspace_id.clone()),
                branch_id: None,
                kind: EventKind::AgentFollowup(AgentFollowupEvent {
                    version: AGENT_FOLLOWUP_EVENT_VERSION,
                    agent_id: agent.handle.agent_id.clone(),
                    turn_generation,
                    followup_turn_id: followup_turn_id.clone(),
                    parent_agent_id: request.parent_agent_id,
                    parent_turn_id: request.causing_turn_id.clone(),
                    parent_event_id: parent_event.event_id,
                    prior_terminal_event_id: prior_terminal_event.event_id.clone(),
                    prior_handoff_event_id: prior_handoff_event_id.clone(),
                    objective: request.objective.clone(),
                    effective_capabilities: capabilities.iter().map(capability_snapshot).collect(),
                    budget: AgentFollowupBudgetSnapshot {
                        timeout_millis,
                        max_provider_events: request.budget.max_provider_events,
                        max_tool_calls: request.budget.max_tool_calls,
                    },
                    retained_session_requested: request.retained_session_requested,
                }),
            })
            .map_err(DispatchError::RunLog)?;
        let agent = self
            .agents
            .get_mut(&request.agent_id)
            .expect("follow-up agent checked above");
        agent.role.capabilities = capabilities;
        agent.objective = request.objective.clone();
        agent.causing_turn_id = Some(followup_turn_id.clone());
        agent.turn_generation = turn_generation;
        agent.followup = Some(AgentFollowupTurn {
            turn_generation,
            followup_turn_id: followup_turn_id.clone(),
            parent_turn_id: request.causing_turn_id,
            parent_event_id: request.caused_by_event,
            prior_terminal_event_id: prior_terminal_event.event_id,
            prior_handoff_event_id,
            objective: request.objective,
            prior_handoff_summary: prior_handoff.handoff.as_handoff().summary.clone(),
            budget: request.budget,
            retained_session_requested: request.retained_session_requested,
        });
        agent.followup_authorized = true;
        agent.last_event_id = followup_event.event_id.clone();
        let handle = agent.handle.clone();
        self.transition_internal(
            &handle,
            DispatchState::Queued,
            Some(format!(
                "follow-up turn generation {turn_generation} queued"
            )),
            false,
            true,
        )?;
        Ok(FollowupAgentHandle {
            handle,
            followup_turn_id,
            turn_generation,
            followup_event_id: followup_event.event_id,
        })
    }

    pub fn transition(
        &mut self,
        handle: &DispatchHandle,
        next: DispatchState,
        detail: Option<String>,
    ) -> Result<EventEnvelope, DispatchError> {
        self.transition_internal(handle, next, detail, false, false)
    }

    /// Record a completed result only after the provider payload has become a
    /// [`ValidatedHandoff`]. The handoff event is appended first and is the
    /// causal parent of the Completed lifecycle event.
    pub fn complete_with_handoff(
        &mut self,
        handle: &DispatchHandle,
        handoff: ValidatedHandoff,
    ) -> Result<DispatchTerminalRecord, DispatchError> {
        if handoff.status() != HandoffStatus::Completed {
            return Err(DispatchError::HandoffStatusMismatch {
                expected: HandoffStatus::Completed,
                actual: handoff.status(),
            });
        }
        self.finish_with_handoff(handle, handoff)
    }

    /// Failed, interrupted, and timed-out children retain the same structured
    /// partial evidence contract. Timed-out handoffs project to Interrupted in
    /// the current lifecycle vocabulary.
    pub fn finish_with_handoff(
        &mut self,
        handle: &DispatchHandle,
        handoff: ValidatedHandoff,
    ) -> Result<DispatchTerminalRecord, DispatchError> {
        self.finish_with_handoff_and_warnings(handle, handoff, Vec::new())
    }

    pub fn finish_with_handoff_and_warnings(
        &mut self,
        handle: &DispatchHandle,
        handoff: ValidatedHandoff,
        workspace_warnings: Vec<super::AgentWorkspaceWarning>,
    ) -> Result<DispatchTerminalRecord, DispatchError> {
        let agent = self
            .agents
            .get(&handle.agent_id)
            .ok_or_else(|| DispatchError::UnknownAgent(handle.agent_id.clone()))?;
        if agent.handle.run_id != handle.run_id || agent.handle.workspace != handle.workspace {
            return Err(DispatchError::HandleMismatch(handle.agent_id.clone()));
        }
        let handoff_status = handoff.status();
        let handoff_version = handoff.as_handoff().version;
        let terminal_state = terminal_state_for_handoff(handoff_status);
        if !valid_transition(&agent.state, &terminal_state) {
            return Err(DispatchError::InvalidTransition {
                agent_id: handle.agent_id.clone(),
                from: agent.state.clone(),
                to: terminal_state,
            });
        }
        if agent.pending_handoff.is_some() {
            return Err(DispatchError::PendingHandoff(handle.agent_id.clone()));
        }
        if agent
            .runtime_operations
            .values()
            .any(|state| *state != RuntimeOperationState::Terminal)
        {
            return Err(DispatchError::OutstandingRuntimeOperations(
                handle.agent_id.clone(),
            ));
        }
        let handoff_event = self
            .sink
            .append(NewRunEvent {
                run_id: self.run_id.clone(),
                caused_by: Some(agent.last_event_id.clone()),
                operation_id: None,
                provider_call_id: None,
                actor: EventActor::System("agent_scheduler".into()),
                agent_id: Some(handle.agent_id.clone()),
                turn_id: agent.causing_turn_id.clone(),
                workspace_id: Some(handle.workspace.workspace_id.clone()),
                branch_id: None,
                kind: EventKind::AgentHandoff(AgentHandoffEvent {
                    handoff,
                    workspace_warnings,
                }),
            })
            .map_err(DispatchError::RunLog)?;
        let agent = self
            .agents
            .get_mut(&handle.agent_id)
            .expect("checked above");
        agent.last_event_id = handoff_event.event_id.clone();
        agent.pending_handoff = Some(PendingHandoff {
            status: handoff_status,
            handoff_event: handoff_event.clone(),
        });
        let terminal_event = self
            .transition_internal(
                handle,
                terminal_state,
                Some(format!(
                    "terminal state recorded from structured handoff v{}",
                    handoff_version
                )),
                true,
                false,
            )
            .map_err(|error| DispatchError::TerminalAfterHandoffFailed {
                handoff_event_id: handoff_event.event_id.clone(),
                source: Box::new(error),
            })?;
        Ok(DispatchTerminalRecord {
            handoff_event,
            terminal_event,
        })
    }

    pub(super) fn transition_internal(
        &mut self,
        handle: &DispatchHandle,
        next: DispatchState,
        detail: Option<String>,
        from_validated_handoff: bool,
        from_followup: bool,
    ) -> Result<EventEnvelope, DispatchError> {
        let agent = self
            .agents
            .get(&handle.agent_id)
            .ok_or_else(|| DispatchError::UnknownAgent(handle.agent_id.clone()))?;
        if agent.handle.run_id != handle.run_id || agent.handle.workspace != handle.workspace {
            return Err(DispatchError::HandleMismatch(handle.agent_id.clone()));
        }
        let authorized_followup = from_followup
            && agent.followup_authorized
            && agent.state.is_terminal()
            && next == DispatchState::Queued;
        if !valid_transition(&agent.state, &next) && !authorized_followup {
            return Err(DispatchError::InvalidTransition {
                agent_id: handle.agent_id.clone(),
                from: agent.state.clone(),
                to: next,
            });
        }
        if next == DispatchState::Completed && !from_validated_handoff {
            return Err(DispatchError::CompletionRequiresValidatedHandoff(
                handle.agent_id.clone(),
            ));
        }
        if from_validated_handoff {
            let status = agent
                .pending_handoff
                .as_ref()
                .map(|pending| pending.status)
                .ok_or_else(|| DispatchError::MissingPendingHandoff(handle.agent_id.clone()))?;
            if terminal_state_for_handoff(status) != next {
                return Err(DispatchError::PendingHandoffTransitionMismatch {
                    status,
                    lifecycle: next,
                });
            }
        } else if agent.pending_handoff.is_some() {
            return Err(DispatchError::PendingHandoff(handle.agent_id.clone()));
        }
        if from_followup && !authorized_followup {
            return Err(DispatchError::FollowupNotAuthorized(
                handle.agent_id.clone(),
            ));
        }
        let event = self
            .sink
            .append(NewRunEvent {
                run_id: self.run_id.clone(),
                caused_by: Some(agent.last_event_id.clone()),
                operation_id: None,
                provider_call_id: None,
                actor: EventActor::System("agent_scheduler".into()),
                agent_id: Some(handle.agent_id.clone()),
                turn_id: agent.causing_turn_id.clone(),
                workspace_id: Some(handle.workspace.workspace_id.clone()),
                branch_id: None,
                kind: lifecycle_event(
                    &handle.agent_id,
                    agent.parent_agent_id.clone(),
                    &agent.role,
                    Some(agent.objective.clone()),
                    None,
                    next.clone(),
                    detail,
                ),
            })
            .map_err(DispatchError::RunLog)?;
        let agent = self
            .agents
            .get_mut(&handle.agent_id)
            .expect("checked above");
        agent.state = next.clone();
        agent.last_event_id = event.event_id.clone();
        if next.is_terminal() {
            agent.pending_handoff = None;
            if self.shared_writer.get(&handle.workspace.workspace_id) == Some(&handle.agent_id) {
                self.shared_writer.remove(&handle.workspace.workspace_id);
            }
        }
        if authorized_followup {
            agent.followup_authorized = false;
            agent.queue_sequence = event.sequence;
        }
        Ok(event)
    }

    pub fn state(&self, agent_id: &AgentId) -> Option<&DispatchState> {
        self.agents.get(agent_id).map(|agent| &agent.state)
    }

    pub fn requested_route(&self, agent_id: &AgentId) -> Option<&RequestedModelRoute> {
        self.agents
            .get(agent_id)
            .map(|agent| &agent.requested_route)
    }

    pub fn resolved_route(&self, agent_id: &AgentId) -> Option<&ResolvedModelRoute> {
        self.agents.get(agent_id).map(|agent| &agent.resolved_route)
    }

    /// FIFO-ready queued work for the supervisor.
    pub fn queued_dispatches(&self) -> Vec<AgentDispatchRecord> {
        let mut queued = self
            .agents
            .values()
            .filter(|agent| agent.state == DispatchState::Queued)
            .map(dispatch_record)
            .collect::<Vec<_>>();
        queued.sort_by_key(|agent| agent.queue_sequence);
        queued
    }

    pub fn dispatch_record(&self, agent_id: &AgentId) -> Option<AgentDispatchRecord> {
        self.agents.get(agent_id).map(dispatch_record)
    }

    pub fn dispatch_records(&self) -> Vec<AgentDispatchRecord> {
        let mut records = self
            .agents
            .values()
            .map(dispatch_record)
            .collect::<Vec<_>>();
        records.sort_by_key(|agent| agent.queue_sequence);
        records
    }

    pub fn validate_handoff_attachments(
        &self,
        handle: &DispatchHandle,
        attachments: &[ArtifactId],
    ) -> Result<(), String> {
        if !self.agents.contains_key(&handle.agent_id) {
            return Err(format!("unknown agent {}", handle.agent_id));
        }
        let events = self
            .sink
            .events(&self.run_id)
            .map_err(|error| error.to_string())?;
        for artifact_id in attachments {
            let owned = events.iter().any(|event| {
                event.agent_id.as_ref() == Some(&handle.agent_id)
                    && matches!(
                        &event.kind,
                        EventKind::AgentAttachment(attachment)
                            if attachment.artifact.artifact_id == *artifact_id
                    )
            });
            if !owned {
                return Err(format!(
                    "artifact {artifact_id} was not durably created by agent {}",
                    handle.agent_id
                ));
            }
        }
        Ok(())
    }

    /// Append a provider/tool event to this child’s causal trace and advance
    /// the scheduler-owned tip used by handoff completion and recovery.
    pub fn record_runtime_event(
        &mut self,
        handle: &DispatchHandle,
        kind: EventKind,
        operation_id: Option<OperationId>,
        provider_call_id: Option<String>,
    ) -> Result<EventEnvelope, DispatchError> {
        let agent = self
            .agents
            .get(&handle.agent_id)
            .ok_or_else(|| DispatchError::UnknownAgent(handle.agent_id.clone()))?;
        if agent.handle != *handle {
            return Err(DispatchError::HandleMismatch(handle.agent_id.clone()));
        }
        if agent.state.is_terminal() || !is_runtime_trace_event(&kind) {
            return Err(DispatchError::InvalidRuntimeEvent(handle.agent_id.clone()));
        }
        validate_runtime_operation(agent, &kind, operation_id.as_ref())?;
        let event = self
            .sink
            .append(NewRunEvent {
                run_id: self.run_id.clone(),
                caused_by: Some(agent.last_event_id.clone()),
                operation_id: operation_id.clone(),
                provider_call_id,
                actor: EventActor::Agent(handle.agent_id.clone()),
                agent_id: Some(handle.agent_id.clone()),
                turn_id: agent.causing_turn_id.clone(),
                workspace_id: Some(handle.workspace.workspace_id.clone()),
                branch_id: None,
                kind: kind.clone(),
            })
            .map_err(DispatchError::RunLog)?;
        let agent = self
            .agents
            .get_mut(&handle.agent_id)
            .expect("checked above");
        apply_runtime_operation(agent, &kind, operation_id.as_ref())?;
        agent.last_event_id = event.event_id.clone();
        Ok(event)
    }

    fn validate_request(&self, request: &DispatchRequest) -> Result<(), DispatchError> {
        if !valid_task_name(&request.task_name) {
            return Err(DispatchError::InvalidTaskName(request.task_name.clone()));
        }
        if self
            .agents
            .values()
            .any(|agent| agent.task_name == request.task_name)
        {
            return Err(DispatchError::DuplicateTaskName(request.task_name.clone()));
        }
        if request.objective.trim().is_empty() {
            return Err(DispatchError::EmptyObjective);
        }
        match (&request.parent_agent_id, &request.causing_turn_id) {
            (Some(parent), Some(turn))
                if !self.agents.contains_key(parent)
                    && self.external_parent.as_ref() != Some(parent) =>
            {
                let _ = turn;
                return Err(DispatchError::UnknownParent(parent.clone()));
            }
            (Some(parent), Some(turn)) => {
                let cause_id = request
                    .caused_by_event
                    .as_ref()
                    .ok_or(DispatchError::ChildMissingCausingEvent)?;
                let cause = self
                    .sink
                    .event(&self.run_id, cause_id)
                    .map_err(DispatchError::RunLog)?
                    .ok_or_else(|| DispatchError::CausingEventNotFound(cause_id.clone()))?;
                if cause.run_id != self.run_id {
                    return Err(DispatchError::CausingEventWrongRun(cause_id.clone()));
                }
                if cause.agent_id.as_ref() != Some(parent) {
                    return Err(DispatchError::CausingEventAgentMismatch {
                        event_id: cause_id.clone(),
                        expected: parent.clone(),
                        actual: cause.agent_id,
                    });
                }
                if cause.turn_id.as_ref() != Some(turn) {
                    return Err(DispatchError::CausingEventTurnMismatch {
                        event_id: cause_id.clone(),
                        expected: turn.clone(),
                        actual: cause.turn_id,
                    });
                }
            }
            (Some(_), None) => return Err(DispatchError::ChildMissingCausingTurn),
            (None, Some(_)) => return Err(DispatchError::TurnWithoutParent),
            _ => {}
        }
        if request.role.can_write()
            && matches!(
                request.workspace.strategy,
                WorkspaceStrategy::ReadOnlySnapshot { .. }
            )
        {
            return Err(DispatchError::WriteCapabilityInReadOnlyWorkspace);
        }
        Ok(())
    }
}
