//! Event-log rehydration and crash-recovery completion for `AgentDispatchScheduler`.

use super::projection::projected_state;
use super::snapshot::{
    apply_runtime_operation, is_runtime_trace_event, restore_capability, restore_dispatch_spec,
    same_effective_route, terminal_state_for_handoff, valid_transition, validate_runtime_operation,
    validated_terminal_handoff,
};
use super::{
    AgentDispatchScheduler, AgentFollowupTurn, DispatchError, DispatchHandle, DispatchState,
    DispatchTerminalRecord, PendingHandoff, RuntimeOperationState, ScheduledAgent,
    WorkspaceAssignment, WorkspaceStrategy,
};
use crate::agent_runtime::{AgentLoopBudget, HandoffStatus, SubagentModelCatalog};
use crate::run_log::{
    AgentFollowupEvent, AgentLifecycleState, EventActor, EventEnvelope, EventKind, RunEventSink,
    RunId, ToolOutcome, AGENT_FOLLOWUP_EVENT_VERSION,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

impl AgentDispatchScheduler {
    pub fn rehydrate(
        run_id: RunId,
        sink: Arc<dyn RunEventSink>,
        model_catalog: Arc<SubagentModelCatalog>,
    ) -> Result<Self, DispatchError> {
        let mut events = sink.events(&run_id).map_err(DispatchError::RunLog)?;
        events.sort_by_key(|event| event.sequence);
        let mut scheduler = Self::new(run_id.clone(), sink, model_catalog);
        let mut ignored_agents = BTreeSet::new();

        for event in &events {
            if event.run_id != run_id {
                return Err(DispatchError::InvalidHistory(format!(
                    "event {} belongs to run {}, expected {}",
                    event.event_id, event.run_id, run_id
                )));
            }
            if let EventKind::AgentHandoff(recorded) = &event.kind {
                let agent_id = event.agent_id.as_ref().ok_or_else(|| {
                    DispatchError::InvalidHistory(format!(
                        "handoff {} has no agent identity",
                        event.event_id
                    ))
                })?;
                if ignored_agents.contains(agent_id) {
                    continue;
                }
                let agent = scheduler.agents.get_mut(agent_id).ok_or_else(|| {
                    DispatchError::InvalidHistory(format!(
                        "handoff {} belongs to unknown scheduler agent {}",
                        event.event_id, agent_id
                    ))
                })?;
                if event.workspace_id.as_ref() != Some(&agent.handle.workspace.workspace_id) {
                    return Err(DispatchError::InvalidHistory(format!(
                        "agent {} handoff changed workspace identity",
                        agent_id
                    )));
                }
                if event.caused_by.as_ref() != Some(&agent.last_event_id) {
                    return Err(DispatchError::InvalidHistory(format!(
                        "agent {} handoff is not causally contiguous",
                        agent_id
                    )));
                }
                if agent.pending_handoff.is_some() {
                    return Err(DispatchError::InvalidHistory(format!(
                        "agent {} recorded more than one pending handoff",
                        agent_id
                    )));
                }
                if agent
                    .runtime_operations
                    .values()
                    .any(|state| *state != RuntimeOperationState::Terminal)
                {
                    return Err(DispatchError::InvalidHistory(format!(
                        "agent {agent_id} recorded a handoff with an outstanding tool operation"
                    )));
                }
                let target = terminal_state_for_handoff(recorded.handoff.status());
                if !valid_transition(&agent.state, &target) {
                    return Err(DispatchError::InvalidHistory(format!(
                        "agent {} recorded a handoff from invalid state {:?}",
                        agent_id, agent.state
                    )));
                }
                agent.last_event_id = event.event_id.clone();
                agent.pending_handoff = Some(PendingHandoff {
                    status: recorded.handoff.status(),
                    handoff_event: event.clone(),
                });
                continue;
            }

            if let EventKind::AgentFollowup(followup) = &event.kind {
                scheduler.apply_rehydrated_followup(event, followup)?;
                continue;
            }

            let EventKind::AgentLifecycle(lifecycle) = &event.kind else {
                if let Some(agent_id) = event.agent_id.as_ref()
                    && scheduler.agents.contains_key(agent_id)
                    && is_runtime_trace_event(&event.kind)
                {
                    scheduler.apply_rehydrated_runtime_event(event)?;
                }
                continue;
            };
            if event.agent_id.as_ref() != Some(&lifecycle.agent_id) {
                return Err(DispatchError::InvalidHistory(format!(
                    "agent lifecycle {} disagrees with its envelope",
                    lifecycle.agent_id
                )));
            }

            if !scheduler.agents.contains_key(&lifecycle.agent_id) {
                let Some(spec) = lifecycle.dispatch_spec.as_ref() else {
                    // Root/provider agents are normalized by the runtime too,
                    // but are outside scheduler ownership.
                    ignored_agents.insert(lifecycle.agent_id.clone());
                    continue;
                };
                if lifecycle.state != AgentLifecycleState::Created {
                    return Err(DispatchError::InvalidHistory(format!(
                        "agent {} has a dispatch spec outside Created",
                        lifecycle.agent_id
                    )));
                }
                let workspace_id = event.workspace_id.clone().ok_or_else(|| {
                    DispatchError::InvalidHistory(format!(
                        "agent {} has no persisted workspace identity",
                        lifecycle.agent_id
                    ))
                })?;
                let objective = lifecycle
                    .objective
                    .clone()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        DispatchError::InvalidHistory(format!(
                            "agent {} has no persisted objective",
                            lifecycle.agent_id
                        ))
                    })?;
                let (role, strategy, requested_route, resolved_route) =
                    restore_dispatch_spec(&lifecycle.kind, spec)?;
                if role.can_write()
                    && matches!(strategy, WorkspaceStrategy::ReadOnlySnapshot { .. })
                {
                    return Err(DispatchError::InvalidHistory(format!(
                        "write-capable agent {} was persisted in a read-only workspace",
                        lifecycle.agent_id
                    )));
                }
                scheduler.agents.insert(
                    lifecycle.agent_id.clone(),
                    ScheduledAgent {
                        handle: DispatchHandle {
                            run_id: run_id.clone(),
                            agent_id: lifecycle.agent_id.clone(),
                            workspace: WorkspaceAssignment {
                                workspace_id,
                                strategy,
                            },
                        },
                        role,
                        requested_route,
                        resolved_route,
                        task_name: spec
                            .task_name
                            .clone()
                            .unwrap_or_else(|| lifecycle.agent_id.to_string()),
                        objective,
                        parent_agent_id: lifecycle.parent_agent_id.clone(),
                        causing_turn_id: event.turn_id.clone(),
                        turn_generation: 0,
                        followup: None,
                        followup_authorized: false,
                        state: DispatchState::Created,
                        queue_sequence: event.sequence,
                        last_event_id: event.event_id.clone(),
                        pending_handoff: None,
                        runtime_operations: HashMap::new(),
                    },
                );
                continue;
            }
            if ignored_agents.contains(&lifecycle.agent_id) {
                continue;
            }

            let agent = scheduler
                .agents
                .get_mut(&lifecycle.agent_id)
                .expect("scheduler agent checked above");
            if lifecycle.dispatch_spec.is_some() {
                return Err(DispatchError::InvalidHistory(format!(
                    "agent {} repeats its dispatch spec",
                    lifecycle.agent_id
                )));
            }
            if event.workspace_id.as_ref() != Some(&agent.handle.workspace.workspace_id) {
                return Err(DispatchError::InvalidHistory(format!(
                    "agent {} changed workspace identity",
                    lifecycle.agent_id
                )));
            }
            if lifecycle.parent_agent_id != agent.parent_agent_id
                || event.turn_id != agent.causing_turn_id
                || lifecycle.kind != agent.role.name.to_string()
                || lifecycle.objective.as_deref() != Some(agent.objective.as_str())
            {
                return Err(DispatchError::InvalidHistory(format!(
                    "agent {} changed immutable dispatch identity",
                    lifecycle.agent_id
                )));
            }
            if event.caused_by.as_ref() != Some(&agent.last_event_id) {
                return Err(DispatchError::InvalidHistory(format!(
                    "agent {} lifecycle is not causally contiguous",
                    lifecycle.agent_id
                )));
            }
            let next = projected_state(&lifecycle.state);
            match (agent.pending_handoff.as_ref().map(|p| p.status), &next) {
                (None, DispatchState::Completed) => {
                    return Err(DispatchError::InvalidHistory(format!(
                        "agent {} completed without a validated handoff",
                        lifecycle.agent_id
                    )));
                }
                (Some(status), next) if *next != terminal_state_for_handoff(status) => {
                    return Err(DispatchError::InvalidHistory(format!(
                        "agent {} lifecycle {:?} contradicts handoff status {:?}",
                        lifecycle.agent_id, next, status
                    )));
                }
                _ => {}
            }
            let legacy_start = agent.state == DispatchState::Queued
                && lifecycle.state == AgentLifecycleState::Started;
            let authorized_followup = agent.followup_authorized
                && agent.state.is_terminal()
                && next == DispatchState::Queued;
            if !legacy_start && !authorized_followup && !valid_transition(&agent.state, &next) {
                return Err(DispatchError::InvalidHistory(format!(
                    "agent {} has invalid transition {:?} -> {:?}",
                    lifecycle.agent_id, agent.state, next
                )));
            }
            agent.state = next.clone();
            if next == DispatchState::Queued {
                agent.queue_sequence = event.sequence;
            }
            if authorized_followup {
                agent.followup_authorized = false;
            }
            agent.last_event_id = event.event_id.clone();
            if next.is_terminal() {
                agent.pending_handoff = None;
            }
        }

        // A crash can land between the durable validated handoff and its
        // lifecycle event. The handoff is already the completion gate, so
        // recovery finishes that exact terminal transition rather than
        // downgrading it to an ambiguous interruption.
        let pending_handoffs = scheduler
            .agents
            .values()
            .filter_map(|agent| {
                agent
                    .pending_handoff
                    .as_ref()
                    .map(|pending| (agent.handle.clone(), pending.status))
            })
            .collect::<Vec<_>>();
        for (handle, status) in pending_handoffs {
            scheduler.transition_internal(
                &handle,
                terminal_state_for_handoff(status),
                Some("recovered terminal state from durable validated handoff".into()),
                true,
                false,
            )?;
        }

        // A crash can also land after durable follow-up authorization and
        // before the Queued lifecycle. Resume only that never-started turn.
        let pending_followups = scheduler
            .agents
            .values()
            .filter(|agent| agent.followup_authorized && agent.state.is_terminal())
            .map(|agent| agent.handle.clone())
            .collect::<Vec<_>>();
        for handle in pending_followups {
            scheduler.transition_internal(
                &handle,
                DispatchState::Queued,
                Some("recovered queued state from durable follow-up authorization".into()),
                false,
                true,
            )?;
        }

        let ambiguous = scheduler
            .agents
            .values()
            .filter(|agent| {
                matches!(
                    agent.state,
                    DispatchState::Created
                        | DispatchState::Starting
                        | DispatchState::Running
                        | DispatchState::WaitingForAgent
                        | DispatchState::WaitingForTool
                        | DispatchState::WaitingForUser
                )
            })
            .map(|agent| agent.handle.clone())
            .collect::<Vec<_>>();
        for handle in ambiguous {
            scheduler.terminate_conservatively(
                &handle,
                HandoffStatus::Interrupted,
                "interrupted while recovering scheduler after process restart",
            )?;
        }

        // A never-started child may be retried only if the current catalog
        // still resolves the exact effective route recorded at dispatch.
        // Configuration drift must not silently reroute durable queued work.
        let invalid_queued_routes = scheduler
            .agents
            .values()
            .filter(|agent| agent.state == DispatchState::Queued)
            .filter_map(|agent| {
                let current = scheduler
                    .model_catalog
                    .resolve(&agent.requested_route, !agent.role.capabilities.is_empty());
                match current {
                    Ok(current) if same_effective_route(&current, &agent.resolved_route) => None,
                    Ok(_) => Some((
                        agent.handle.clone(),
                        "queued child route changed under the current model catalog".to_string(),
                    )),
                    Err(error) => Some((
                        agent.handle.clone(),
                        format!(
                            "queued child route is unavailable under the current model catalog: {error}"
                        ),
                    )),
                }
            })
            .collect::<Vec<_>>();
        for (handle, detail) in invalid_queued_routes {
            scheduler.terminate_conservatively(&handle, HandoffStatus::Interrupted, &detail)?;
        }

        for agent in scheduler.agents.values() {
            if agent.state.is_terminal()
                || !agent.role.can_write()
                || !matches!(
                    agent.handle.workspace.strategy,
                    WorkspaceStrategy::SharedWorkspace
                )
            {
                continue;
            }
            if let Some(holder) = scheduler.shared_writer.insert(
                agent.handle.workspace.workspace_id.clone(),
                agent.handle.agent_id.clone(),
            ) {
                return Err(DispatchError::InvalidHistory(format!(
                    "shared workspace {} has nonterminal writers {} and {}",
                    agent.handle.workspace.workspace_id, holder, agent.handle.agent_id
                )));
            }
        }
        Ok(scheduler)
    }

    fn apply_rehydrated_runtime_event(
        &mut self,
        event: &EventEnvelope,
    ) -> Result<(), DispatchError> {
        let agent_id = event.agent_id.as_ref().expect("caller checked identity");
        let agent = self.agents.get(agent_id).expect("caller checked agent");
        if event.workspace_id.as_ref() != Some(&agent.handle.workspace.workspace_id)
            || event.turn_id != agent.causing_turn_id
            || event.caused_by.as_ref() != Some(&agent.last_event_id)
            || agent.state.is_terminal()
        {
            return Err(DispatchError::InvalidHistory(format!(
                "agent {agent_id} has a non-contiguous runtime event"
            )));
        }
        validate_runtime_operation(agent, &event.kind, event.operation_id.as_ref())?;
        let agent = self.agents.get_mut(agent_id).expect("checked above");
        apply_runtime_operation(agent, &event.kind, event.operation_id.as_ref())?;
        agent.last_event_id = event.event_id.clone();
        Ok(())
    }

    fn apply_rehydrated_followup(
        &mut self,
        envelope: &EventEnvelope,
        followup: &AgentFollowupEvent,
    ) -> Result<(), DispatchError> {
        if followup.version != AGENT_FOLLOWUP_EVENT_VERSION {
            return Err(DispatchError::InvalidHistory(format!(
                "unsupported follow-up event version {}",
                followup.version
            )));
        }
        let agent = self.agents.get(&followup.agent_id).ok_or_else(|| {
            DispatchError::InvalidHistory(format!(
                "follow-up {} belongs to unknown agent {}",
                envelope.event_id, followup.agent_id
            ))
        })?;
        // Standalone schedulers may use an external parent that is supplied
        // by the supervisor rather than persisted in the original child spec.
        // In that case the durable follow-up event and its validated parent
        // event are the recovery authority.
        let expected_parent = agent
            .parent_agent_id
            .as_ref()
            .unwrap_or(&followup.parent_agent_id);
        if envelope.agent_id.as_ref() != Some(&followup.agent_id)
            || envelope.turn_id.as_ref() != Some(&followup.followup_turn_id)
            || envelope.workspace_id.as_ref() != Some(&agent.handle.workspace.workspace_id)
            || envelope.caused_by.as_ref() != Some(&agent.last_event_id)
            || envelope.actor != EventActor::Agent(followup.parent_agent_id.clone())
            || expected_parent != &followup.parent_agent_id
            || followup.prior_terminal_event_id != agent.last_event_id
            || !matches!(
                agent.state,
                DispatchState::Completed | DispatchState::Interrupted
            )
            || agent.followup_authorized
        {
            return Err(DispatchError::InvalidHistory(format!(
                "follow-up {} is not authorized from the recorded terminal boundary",
                envelope.event_id
            )));
        }
        if followup.turn_generation != agent.turn_generation.saturating_add(1)
            || followup.objective.trim().is_empty()
            || followup.objective.len() > 8 * 1024
            || followup.budget.timeout_millis == 0
            || followup.budget.max_provider_events == 0
            || followup.budget.max_tool_calls == 0
        {
            return Err(DispatchError::InvalidHistory(format!(
                "follow-up {} has an invalid generation, objective, or budget",
                envelope.event_id
            )));
        }
        let parent_event = self
            .sink
            .event(&self.run_id, &followup.parent_event_id)
            .map_err(DispatchError::RunLog)?
            .ok_or_else(|| {
                DispatchError::InvalidHistory("follow-up parent event is missing".into())
            })?;
        if parent_event.agent_id.as_ref() != Some(&followup.parent_agent_id)
            || parent_event.turn_id.as_ref() != Some(&followup.parent_turn_id)
        {
            return Err(DispatchError::InvalidHistory(
                "follow-up parent cause has the wrong agent or turn".into(),
            ));
        }
        let prior_terminal = self
            .sink
            .event(&self.run_id, &followup.prior_terminal_event_id)
            .map_err(DispatchError::RunLog)?
            .ok_or_else(|| {
                DispatchError::InvalidHistory("follow-up terminal event is missing".into())
            })?;
        if prior_terminal.caused_by.as_ref() != Some(&followup.prior_handoff_event_id) {
            return Err(DispatchError::InvalidHistory(
                "follow-up terminal does not reference its recorded handoff".into(),
            ));
        }
        let prior_handoff = self
            .sink
            .event(&self.run_id, &followup.prior_handoff_event_id)
            .map_err(DispatchError::RunLog)?
            .ok_or_else(|| {
                DispatchError::InvalidHistory("follow-up handoff event is missing".into())
            })?;
        let EventKind::AgentHandoff(prior_handoff) = prior_handoff.kind else {
            return Err(DispatchError::InvalidHistory(
                "follow-up handoff ID is not an agent handoff".into(),
            ));
        };
        let capabilities = followup
            .effective_capabilities
            .iter()
            .map(restore_capability)
            .collect::<BTreeSet<_>>();
        if capabilities.len() != followup.effective_capabilities.len()
            || capabilities.is_empty()
            || !capabilities.is_subset(&agent.role.capabilities)
        {
            return Err(DispatchError::InvalidHistory(
                "follow-up capabilities widen or repeat the prior ceiling".into(),
            ));
        }
        let timeout = std::time::Duration::from_millis(followup.budget.timeout_millis);
        let agent = self
            .agents
            .get_mut(&followup.agent_id)
            .expect("follow-up agent checked above");
        agent.role.capabilities = capabilities;
        agent.objective = followup.objective.clone();
        agent.causing_turn_id = Some(followup.followup_turn_id.clone());
        agent.turn_generation = followup.turn_generation;
        agent.followup = Some(AgentFollowupTurn {
            turn_generation: followup.turn_generation,
            followup_turn_id: followup.followup_turn_id.clone(),
            parent_turn_id: followup.parent_turn_id.clone(),
            parent_event_id: followup.parent_event_id.clone(),
            prior_terminal_event_id: followup.prior_terminal_event_id.clone(),
            prior_handoff_event_id: followup.prior_handoff_event_id.clone(),
            objective: followup.objective.clone(),
            prior_handoff_summary: prior_handoff.handoff.as_handoff().summary.clone(),
            budget: AgentLoopBudget {
                timeout,
                max_provider_events: followup.budget.max_provider_events,
                max_tool_calls: followup.budget.max_tool_calls,
            },
            retained_session_requested: followup.retained_session_requested,
        });
        agent.followup_authorized = true;
        agent.last_event_id = envelope.event_id.clone();
        Ok(())
    }

    /// Resume the terminal lifecycle transition for a dispatch whose validated
    /// handoff is already durable but whose lifecycle append failed — the
    /// in-process counterpart of the rehydrate repair. Returns `Ok(None)` when
    /// no handoff is pending. (OV-00318)
    pub(crate) fn complete_pending_handoff(
        &mut self,
        handle: &DispatchHandle,
    ) -> Result<Option<DispatchTerminalRecord>, DispatchError> {
        let Some(pending) = self
            .agents
            .get(&handle.agent_id)
            .and_then(|agent| agent.pending_handoff.clone())
        else {
            return Ok(None);
        };
        let terminal_event = self.transition_internal(
            handle,
            terminal_state_for_handoff(pending.status),
            Some("terminal state resumed from durable validated handoff".into()),
            true,
            false,
        )?;
        Ok(Some(DispatchTerminalRecord {
            handoff_event: pending.handoff_event,
            terminal_event,
        }))
    }

    pub(crate) fn terminate_conservatively(
        &mut self,
        handle: &DispatchHandle,
        status: HandoffStatus,
        detail: &str,
    ) -> Result<DispatchTerminalRecord, DispatchError> {
        // A durable handoff may already exist from an earlier attempt that
        // failed between its two appends; finishing that transition is the
        // only valid way forward (a second handoff would be refused).
        if let Some(terminal) = self.complete_pending_handoff(handle)? {
            return Ok(terminal);
        }
        let open = self
            .agents
            .get(&handle.agent_id)
            .ok_or_else(|| DispatchError::UnknownAgent(handle.agent_id.clone()))?
            .runtime_operations
            .iter()
            .filter(|(_, state)| **state != RuntimeOperationState::Terminal)
            .map(|(operation_id, state)| (operation_id.clone(), *state))
            .collect::<Vec<_>>();
        for (operation_id, state) in open {
            self.record_runtime_event(
                handle,
                EventKind::ToolResult(crate::run_log::ToolResultEvent {
                    outcome: if state == RuntimeOperationState::Started {
                        ToolOutcome::UnknownAfterCrash
                    } else {
                        ToolOutcome::Failed
                    },
                    summary: Some(
                        "tool operation interrupted while recovering after process restart".into(),
                    ),
                    result: None,
                }),
                Some(operation_id),
                None,
            )?;
        }
        self.finish_with_handoff(handle, validated_terminal_handoff(status, detail)?)
    }
}
