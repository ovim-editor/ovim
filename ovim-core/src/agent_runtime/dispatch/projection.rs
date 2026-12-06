//! Read-only follow and agent-tree projection rehydrated from run events.

use super::snapshot::valid_transition;
use super::DispatchState;
use crate::run_log::{
    AgentDispatchSpecSnapshot, AgentId, AgentLifecycleState, EventEnvelope, EventKind, TurnId,
    WorkspaceId,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectedAgent {
    pub agent_id: AgentId,
    pub parent_agent_id: Option<AgentId>,
    pub causing_turn_id: Option<TurnId>,
    pub kind: String,
    pub objective: Option<String>,
    pub workspace_id: Option<WorkspaceId>,
    pub dispatch_spec: Option<Box<AgentDispatchSpecSnapshot>>,
    pub state: DispatchState,
    pub turn_generation: u32,
}

/// UI-facing selection is deliberately separate from scheduler ownership and
/// writer leases. Switching it cannot pause, resume, or cancel an agent.
#[derive(Clone, Debug, Default)]
pub struct AgentFollowProjection {
    agents: BTreeMap<AgentId, ProjectedAgent>,
    children: BTreeMap<AgentId, Vec<AgentId>>,
    selected: Option<AgentId>,
    followed: Option<AgentId>,
}

impl AgentFollowProjection {
    pub fn rehydrate(events: &[EventEnvelope]) -> Result<Self, ProjectionError> {
        let mut ordered: Vec<_> = events.iter().collect();
        ordered.sort_by_key(|event| event.sequence);
        let mut projection = Self::default();
        let mut followup_authorized = BTreeSet::new();
        for event in ordered {
            if let EventKind::AgentFollowup(followup) = &event.kind {
                let agent = projection
                    .agents
                    .get_mut(&followup.agent_id)
                    .ok_or_else(|| ProjectionError::UnknownAgent(followup.agent_id.clone()))?;
                if !agent.state.is_terminal()
                    || followup.turn_generation != agent.turn_generation.saturating_add(1)
                    || event.agent_id.as_ref() != Some(&followup.agent_id)
                    || event.turn_id.as_ref() != Some(&followup.followup_turn_id)
                    || event.workspace_id != agent.workspace_id
                {
                    return Err(ProjectionError::InvalidFollowup(followup.agent_id.clone()));
                }
                agent.turn_generation = followup.turn_generation;
                agent.causing_turn_id = Some(followup.followup_turn_id.clone());
                agent.objective = Some(followup.objective.clone());
                followup_authorized.insert(followup.agent_id.clone());
                continue;
            }
            let EventKind::AgentLifecycle(lifecycle) = &event.kind else {
                continue;
            };
            if event.agent_id.as_ref() != Some(&lifecycle.agent_id) {
                return Err(ProjectionError::EnvelopeAgentMismatch(
                    lifecycle.agent_id.clone(),
                ));
            }
            let state = projected_state(&lifecycle.state);
            match projection.agents.get_mut(&lifecycle.agent_id) {
                None => {
                    if !matches!(state, DispatchState::Created | DispatchState::Queued) {
                        return Err(ProjectionError::LifecycleBeforeDispatch(
                            lifecycle.agent_id.clone(),
                        ));
                    }
                    if let Some(parent) = &lifecycle.parent_agent_id {
                        if !projection.agents.contains_key(parent) {
                            return Err(ProjectionError::UnknownParent(parent.clone()));
                        }
                        projection
                            .children
                            .entry(parent.clone())
                            .or_default()
                            .push(lifecycle.agent_id.clone());
                    }
                    projection.agents.insert(
                        lifecycle.agent_id.clone(),
                        ProjectedAgent {
                            agent_id: lifecycle.agent_id.clone(),
                            parent_agent_id: lifecycle.parent_agent_id.clone(),
                            causing_turn_id: event.turn_id.clone(),
                            kind: lifecycle.kind.clone(),
                            objective: lifecycle.objective.clone(),
                            workspace_id: event.workspace_id.clone(),
                            dispatch_spec: lifecycle.dispatch_spec.clone(),
                            state,
                            turn_generation: 0,
                        },
                    );
                    if projection.selected.is_none() {
                        projection.selected = Some(lifecycle.agent_id.clone());
                    }
                }
                Some(agent) => {
                    if agent.parent_agent_id != lifecycle.parent_agent_id {
                        return Err(ProjectionError::ParentChanged(agent.agent_id.clone()));
                    }
                    if lifecycle.dispatch_spec.is_some() {
                        return Err(ProjectionError::DispatchSpecRepeated(
                            agent.agent_id.clone(),
                        ));
                    }
                    let legacy_start = agent.state == DispatchState::Queued
                        && lifecycle.state == AgentLifecycleState::Started;
                    let authorized_followup = followup_authorized.contains(&agent.agent_id)
                        && agent.state.is_terminal()
                        && state == DispatchState::Queued;
                    if !legacy_start
                        && !authorized_followup
                        && !valid_transition(&agent.state, &state)
                    {
                        return Err(ProjectionError::InvalidLifecycle {
                            agent_id: agent.agent_id.clone(),
                            from: agent.state.clone(),
                            to: state,
                        });
                    }
                    agent.state = state;
                    if authorized_followup {
                        followup_authorized.remove(&agent.agent_id);
                    }
                }
            }
        }
        projection.followed = projection.selected.clone();
        Ok(projection)
    }

    pub fn agents(&self) -> &BTreeMap<AgentId, ProjectedAgent> {
        &self.agents
    }

    pub fn children(&self, agent_id: &AgentId) -> &[AgentId] {
        self.children
            .get(agent_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn selected(&self) -> Option<&AgentId> {
        self.selected.as_ref()
    }

    pub fn followed(&self) -> Option<&AgentId> {
        self.followed.as_ref()
    }

    pub fn select(&mut self, agent_id: AgentId) -> Result<(), ProjectionError> {
        if !self.agents.contains_key(&agent_id) {
            return Err(ProjectionError::UnknownAgent(agent_id));
        }
        self.selected = Some(agent_id);
        Ok(())
    }

    pub fn follow(&mut self, agent_id: AgentId) -> Result<(), ProjectionError> {
        if !self.agents.contains_key(&agent_id) {
            return Err(ProjectionError::UnknownAgent(agent_id));
        }
        self.followed = Some(agent_id);
        Ok(())
    }
}

pub(super) fn projected_state(state: &AgentLifecycleState) -> DispatchState {
    match state {
        AgentLifecycleState::Created => DispatchState::Created,
        AgentLifecycleState::Dispatched | AgentLifecycleState::Queued => DispatchState::Queued,
        AgentLifecycleState::Starting => DispatchState::Starting,
        AgentLifecycleState::Started | AgentLifecycleState::Running => DispatchState::Running,
        AgentLifecycleState::Waiting | AgentLifecycleState::WaitingForAgent => {
            DispatchState::WaitingForAgent
        }
        AgentLifecycleState::WaitingForTool => DispatchState::WaitingForTool,
        AgentLifecycleState::Blocked | AgentLifecycleState::WaitingForUser => {
            DispatchState::WaitingForUser
        }
        AgentLifecycleState::Completed => DispatchState::Completed,
        AgentLifecycleState::Interrupted => DispatchState::Interrupted,
        AgentLifecycleState::Failed => DispatchState::Failed,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    EnvelopeAgentMismatch(AgentId),
    LifecycleBeforeDispatch(AgentId),
    UnknownParent(AgentId),
    ParentChanged(AgentId),
    DispatchSpecRepeated(AgentId),
    InvalidFollowup(AgentId),
    InvalidLifecycle {
        agent_id: AgentId,
        from: DispatchState,
        to: DispatchState,
    },
    UnknownAgent(AgentId),
}

impl fmt::Display for ProjectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ProjectionError {}
