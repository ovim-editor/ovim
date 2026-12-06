//! Public data types, role templates, and error definitions for agent dispatch.

use crate::agent_runtime::{
    AgentLoopBudget, HandoffStatus, ModelRouteError, RequestedModelRoute, ResolvedModelRoute,
};
use crate::run_log::{
    AgentId, EventEnvelope, EventId, ManifestId, OperationId, RunId, RunLogError, TurnId,
    WorkspaceId,
};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentCapability {
    Read,
    Navigate,
    SafeShell,
    Shell,
    WorkspaceWrite,
    ExternalEffects,
    DispatchAgents,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentKindName {
    Implementer,
    Explorer,
    Verifier,
    Reviewer,
    Safety,
    Planner,
    Custom(String),
}

impl fmt::Display for AgentKindName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Implementer => formatter.write_str("implementer"),
            Self::Explorer => formatter.write_str("explorer"),
            Self::Verifier => formatter.write_str("verifier"),
            Self::Reviewer => formatter.write_str("reviewer"),
            Self::Safety => formatter.write_str("safety"),
            Self::Planner => formatter.write_str("planner"),
            Self::Custom(name) => write!(formatter, "custom:{name}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspacePolicy {
    SharedWorkspace,
    IsolatedWorktree,
    ReadOnlyProjection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompletionContract {
    StructuredHandoff,
    ReviewReport,
    SafetyVerdict,
    Plan,
    Custom(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRoleTemplate {
    pub name: AgentKindName,
    pub instructions: String,
    pub capabilities: BTreeSet<AgentCapability>,
    pub workspace_policy: WorkspacePolicy,
    pub completion_contract: CompletionContract,
}

impl AgentRoleTemplate {
    pub fn built_in(name: AgentKindName) -> Self {
        let capabilities = |values: &[AgentCapability]| values.iter().cloned().collect();
        match name {
            AgentKindName::Implementer => Self {
                name,
                instructions: "Implement the delegated objective and verify recorded changes."
                    .into(),
                capabilities: capabilities(&[
                    AgentCapability::Read,
                    AgentCapability::Navigate,
                    AgentCapability::Shell,
                    AgentCapability::WorkspaceWrite,
                ]),
                workspace_policy: WorkspacePolicy::IsolatedWorktree,
                completion_contract: CompletionContract::StructuredHandoff,
            },
            AgentKindName::Explorer => Self {
                name,
                instructions: "Explore the delegated question without mutating source.".into(),
                capabilities: capabilities(&[
                    AgentCapability::Read,
                    AgentCapability::Navigate,
                    AgentCapability::SafeShell,
                ]),
                workspace_policy: WorkspacePolicy::ReadOnlyProjection,
                completion_contract: CompletionContract::ReviewReport,
            },
            AgentKindName::Verifier => Self {
                name,
                instructions: "Run verification and report evidence and failures.".into(),
                capabilities: capabilities(&[
                    AgentCapability::Read,
                    AgentCapability::Navigate,
                    AgentCapability::Shell,
                ]),
                workspace_policy: WorkspacePolicy::IsolatedWorktree,
                completion_contract: CompletionContract::StructuredHandoff,
            },
            AgentKindName::Reviewer => Self {
                name,
                instructions: "Review the selected source state without changing it.".into(),
                capabilities: capabilities(&[AgentCapability::Read, AgentCapability::Navigate]),
                workspace_policy: WorkspacePolicy::ReadOnlyProjection,
                completion_contract: CompletionContract::ReviewReport,
            },
            AgentKindName::Safety => Self {
                name,
                instructions: "Classify the proposed action against explicit user authorization."
                    .into(),
                capabilities: capabilities(&[AgentCapability::Read]),
                workspace_policy: WorkspacePolicy::ReadOnlyProjection,
                completion_contract: CompletionContract::SafetyVerdict,
            },
            AgentKindName::Planner => Self {
                name,
                instructions: "Decompose objectives and dispatch appropriately scoped agents."
                    .into(),
                capabilities: capabilities(&[
                    AgentCapability::Read,
                    AgentCapability::Navigate,
                    AgentCapability::DispatchAgents,
                ]),
                workspace_policy: WorkspacePolicy::ReadOnlyProjection,
                completion_contract: CompletionContract::Plan,
            },
            AgentKindName::Custom(_) => Self {
                name,
                instructions: String::new(),
                capabilities: BTreeSet::new(),
                workspace_policy: WorkspacePolicy::ReadOnlyProjection,
                completion_contract: CompletionContract::Custom("unspecified".into()),
            },
        }
    }

    pub fn can_write(&self) -> bool {
        self.capabilities.contains(&AgentCapability::WorkspaceWrite)
            // Arbitrary shell can mutate files even when the agent's primary
            // role is verification rather than implementation.
            || self.capabilities.contains(&AgentCapability::Shell)
    }
}

/// Compatibility name for callers that constructed role presets before
/// routing moved to `DispatchRequest`. It no longer contains model policy.
pub type AgentKind = AgentRoleTemplate;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceStrategy {
    SharedWorkspace,
    IsolatedWorktree {
        base_manifest_id: Option<ManifestId>,
    },
    ReadOnlySnapshot {
        manifest_id: Option<ManifestId>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceAssignment {
    pub workspace_id: WorkspaceId,
    pub strategy: WorkspaceStrategy,
}

#[derive(Clone, Debug)]
pub struct DispatchRequest {
    pub task_name: String,
    pub objective: String,
    pub role: AgentRoleTemplate,
    pub requested_route: RequestedModelRoute,
    pub parent_agent_id: Option<AgentId>,
    pub causing_turn_id: Option<TurnId>,
    pub caused_by_event: Option<EventId>,
    pub workspace: WorkspaceAssignment,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchHandle {
    pub run_id: RunId,
    pub agent_id: AgentId,
    pub workspace: WorkspaceAssignment,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchState {
    Created,
    Queued,
    Starting,
    Running,
    WaitingForAgent,
    WaitingForTool,
    WaitingForUser,
    Completed,
    Interrupted,
    Failed,
}

impl DispatchState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Interrupted | Self::Failed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFollowupTurn {
    pub turn_generation: u32,
    pub followup_turn_id: TurnId,
    pub parent_turn_id: TurnId,
    pub parent_event_id: EventId,
    pub prior_terminal_event_id: EventId,
    pub prior_handoff_event_id: EventId,
    pub objective: String,
    pub prior_handoff_summary: String,
    pub budget: AgentLoopBudget,
    pub retained_session_requested: bool,
}

#[derive(Clone, Debug)]
pub struct FollowupAgentRequest {
    pub agent_id: AgentId,
    pub parent_agent_id: AgentId,
    pub causing_turn_id: TurnId,
    pub caused_by_event: EventId,
    pub objective: String,
    /// Omitted to preserve the current capability ceiling. A supplied set may
    /// only narrow it.
    pub capabilities: Option<BTreeSet<AgentCapability>>,
    pub budget: AgentLoopBudget,
    pub retained_session_requested: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FollowupAgentHandle {
    pub handle: DispatchHandle,
    pub followup_turn_id: TurnId,
    pub turn_generation: u32,
    pub followup_event_id: EventId,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DispatchTerminalRecord {
    pub handoff_event: EventEnvelope,
    pub terminal_event: EventEnvelope,
}

#[derive(Clone, Debug)]
pub struct AgentDispatchRecord {
    pub handle: DispatchHandle,
    pub role: AgentRoleTemplate,
    pub requested_route: RequestedModelRoute,
    pub resolved_route: ResolvedModelRoute,
    pub task_name: String,
    pub objective: String,
    pub parent_agent_id: Option<AgentId>,
    pub causing_turn_id: Option<TurnId>,
    pub turn_generation: u32,
    pub followup: Option<AgentFollowupTurn>,
    pub state: DispatchState,
    pub queue_sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    InvalidHistory(String),
    ModelRoute(ModelRouteError),
    InvalidTaskName(String),
    DuplicateTaskName(String),
    EmptyObjective,
    UnknownParent(AgentId),
    ChildMissingCausingTurn,
    ChildMissingCausingEvent,
    TurnWithoutParent,
    CausingEventNotFound(EventId),
    CausingEventWrongRun(EventId),
    CausingEventAgentMismatch {
        event_id: EventId,
        expected: AgentId,
        actual: Option<AgentId>,
    },
    CausingEventTurnMismatch {
        event_id: EventId,
        expected: TurnId,
        actual: Option<TurnId>,
    },
    WriteCapabilityInReadOnlyWorkspace,
    SharedWorkspaceWriterHeld {
        workspace_id: WorkspaceId,
        holder: AgentId,
    },
    UnknownAgent(AgentId),
    HandleMismatch(AgentId),
    InvalidTransition {
        agent_id: AgentId,
        from: DispatchState,
        to: DispatchState,
    },
    FollowupIneligible {
        agent_id: AgentId,
        state: DispatchState,
    },
    FollowupParentMismatch {
        agent_id: AgentId,
        parent_agent_id: AgentId,
    },
    FollowupParentCauseMismatch(EventId),
    FollowupCapabilityWidening(AgentId),
    FollowupRouteChanged(AgentId),
    InvalidFollowupObjective,
    InvalidFollowupBudget,
    FollowupGenerationOverflow,
    FollowupNotAuthorized(AgentId),
    CompletionRequiresValidatedHandoff(AgentId),
    HandoffStatusMismatch {
        expected: HandoffStatus,
        actual: HandoffStatus,
    },
    PendingHandoff(AgentId),
    MissingPendingHandoff(AgentId),
    OutstandingRuntimeOperations(AgentId),
    InvalidRuntimeEvent(AgentId),
    InvalidRuntimeOperation(OperationId),
    PendingHandoffTransitionMismatch {
        status: HandoffStatus,
        lifecycle: DispatchState,
    },
    TerminalAfterHandoffFailed {
        handoff_event_id: EventId,
        source: Box<DispatchError>,
    },
    RunLog(RunLogError),
    QueueAfterCreationFailed {
        agent_id: AgentId,
        created_event_id: EventId,
        source: RunLogError,
    },
}

impl fmt::Display for DispatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHistory(detail) => write!(formatter, "invalid dispatch history: {detail}"),
            Self::ModelRoute(error) => write!(formatter, "could not resolve agent model: {error}"),
            Self::InvalidTaskName(name) => write!(
                formatter,
                "invalid agent task name {name:?}; expected 1-64 lowercase letters, digits, or '_' starting with a letter"
            ),
            Self::DuplicateTaskName(name) => {
                write!(formatter, "agent task name {name:?} is already allocated")
            }
            Self::EmptyObjective => formatter.write_str("agent objective is empty"),
            Self::UnknownParent(id) => write!(formatter, "parent agent {id} is unknown"),
            Self::ChildMissingCausingTurn => {
                formatter.write_str("child dispatch has no causing turn")
            }
            Self::ChildMissingCausingEvent => {
                formatter.write_str("child dispatch has no causing event")
            }
            Self::TurnWithoutParent => {
                formatter.write_str("dispatch has a causing turn but no parent agent")
            }
            Self::CausingEventNotFound(id) => {
                write!(formatter, "causing event {id} is not present in this run")
            }
            Self::CausingEventWrongRun(id) => {
                write!(formatter, "causing event {id} belongs to another run")
            }
            Self::CausingEventAgentMismatch {
                event_id,
                expected,
                actual,
            } => write!(
                formatter,
                "causing event {event_id} belongs to agent {actual:?}, expected {expected}"
            ),
            Self::CausingEventTurnMismatch {
                event_id,
                expected,
                actual,
            } => write!(
                formatter,
                "causing event {event_id} belongs to turn {actual:?}, expected {expected}"
            ),
            Self::WriteCapabilityInReadOnlyWorkspace => formatter
                .write_str("write-capable agent cannot use a read-only workspace projection"),
            Self::SharedWorkspaceWriterHeld {
                workspace_id,
                holder,
            } => write!(
                formatter,
                "shared workspace {workspace_id} writer lease is held by agent {holder}"
            ),
            Self::UnknownAgent(id) => write!(formatter, "agent {id} is unknown"),
            Self::HandleMismatch(id) => write!(
                formatter,
                "dispatch handle for agent {id} does not match scheduler state"
            ),
            Self::InvalidTransition { agent_id, from, to } => write!(
                formatter,
                "agent {agent_id} cannot transition from {from:?} to {to:?}"
            ),
            Self::FollowupIneligible { agent_id, state } => write!(
                formatter,
                "agent {agent_id} cannot start a follow-up from state {state:?}"
            ),
            Self::FollowupParentMismatch {
                agent_id,
                parent_agent_id,
            } => write!(
                formatter,
                "agent {parent_agent_id} is not authorized to follow up child {agent_id}"
            ),
            Self::FollowupParentCauseMismatch(event_id) => write!(
                formatter,
                "follow-up parent event {event_id} has the wrong agent or turn"
            ),
            Self::FollowupCapabilityWidening(agent_id) => write!(
                formatter,
                "follow-up for agent {agent_id} widens or empties its capability ceiling"
            ),
            Self::FollowupRouteChanged(agent_id) => write!(
                formatter,
                "follow-up for agent {agent_id} cannot preserve its effective model route"
            ),
            Self::InvalidFollowupObjective => {
                formatter.write_str("follow-up objective is empty or oversized")
            }
            Self::InvalidFollowupBudget => {
                formatter.write_str("follow-up budget must contain positive bounded limits")
            }
            Self::FollowupGenerationOverflow => {
                formatter.write_str("follow-up turn generation overflowed")
            }
            Self::FollowupNotAuthorized(agent_id) => write!(
                formatter,
                "agent {agent_id} has no durable follow-up authorization for terminal-to-queued"
            ),
            Self::CompletionRequiresValidatedHandoff(agent_id) => write!(
                formatter,
                "agent {agent_id} cannot complete without a validated structured handoff"
            ),
            Self::HandoffStatusMismatch { expected, actual } => write!(
                formatter,
                "handoff status {actual:?} does not match expected status {expected:?}"
            ),
            Self::PendingHandoff(agent_id) => write!(
                formatter,
                "agent {agent_id} already has a durable pending handoff"
            ),
            Self::MissingPendingHandoff(agent_id) => write!(
                formatter,
                "agent {agent_id} has no durable validated handoff for its terminal transition"
            ),
            Self::OutstandingRuntimeOperations(agent_id) => write!(
                formatter,
                "agent {agent_id} cannot finish with runtime tool operations still open"
            ),
            Self::InvalidRuntimeEvent(agent_id) => {
                write!(formatter, "agent {agent_id} emitted an invalid runtime event")
            }
            Self::InvalidRuntimeOperation(operation_id) => write!(
                formatter,
                "runtime tool operation {operation_id} has an invalid event transition"
            ),
            Self::PendingHandoffTransitionMismatch { status, lifecycle } => write!(
                formatter,
                "handoff status {status:?} does not permit lifecycle state {lifecycle:?}"
            ),
            Self::TerminalAfterHandoffFailed {
                handoff_event_id,
                source,
            } => write!(
                formatter,
                "handoff {handoff_event_id} was durable but its terminal lifecycle failed: {source}"
            ),
            Self::RunLog(error) => write!(formatter, "could not record agent lifecycle: {error}"),
            Self::QueueAfterCreationFailed {
                agent_id,
                created_event_id,
                source,
            } => write!(
                formatter,
                "agent {agent_id} was durably created by {created_event_id} but could not be queued: {source}"
            ),
        }
    }
}

impl std::error::Error for DispatchError {}
