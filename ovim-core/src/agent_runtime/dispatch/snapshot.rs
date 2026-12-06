//! Snapshot serialization, restoration, and lifecycle validation helpers for dispatch.

use super::{
    AgentCapability, AgentDispatchRecord, AgentKindName, AgentRoleTemplate, CompletionContract,
    DispatchError, DispatchState, RuntimeOperationState, ScheduledAgent, WorkspacePolicy,
    WorkspaceStrategy,
};
use crate::agent_runtime::{
    HandoffConfidence, HandoffStatus, HandoffValidator, ModelFallbackPolicy, ModelRouteResolution,
    ReasoningEffort, RequestedModelRoute, ResolvedModelRoute, StructuredHandoffV1,
    ValidatedHandoff,
};
use crate::run_log::{
    AgentCapabilitySnapshot, AgentCompletionContractSnapshot, AgentDispatchSpecSnapshot, AgentId,
    AgentLifecycleEvent, AgentLifecycleState, AgentModelEffortSnapshot,
    AgentModelFallbackPolicySnapshot, AgentModelRouteResolutionSnapshot,
    AgentRequestedModelRouteSnapshot, AgentResolvedModelRouteSnapshot,
    AgentWorkspacePolicySnapshot, AgentWorkspaceStrategySnapshot, EventKind, OperationId,
    ToolOutcome,
};
use std::collections::BTreeSet;

pub(super) fn dispatch_record(agent: &ScheduledAgent) -> AgentDispatchRecord {
    AgentDispatchRecord {
        handle: agent.handle.clone(),
        role: agent.role.clone(),
        requested_route: agent.requested_route.clone(),
        resolved_route: agent.resolved_route.clone(),
        task_name: agent.task_name.clone(),
        objective: agent.objective.clone(),
        parent_agent_id: agent.parent_agent_id.clone(),
        causing_turn_id: agent.causing_turn_id.clone(),
        turn_generation: agent.turn_generation,
        followup: agent.followup.clone(),
        state: agent.state.clone(),
        queue_sequence: agent.queue_sequence,
    }
}

pub(super) fn is_runtime_trace_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::AgentProvider(_)
            | EventKind::AgentUsage(_)
            | EventKind::AgentProgress(_)
            | EventKind::AgentHandoffValidationFailed(_)
            | EventKind::ToolIntent(_)
            | EventKind::ToolStarted(_)
            | EventKind::ToolResult(_)
    )
}

pub(super) fn validate_runtime_operation(
    agent: &ScheduledAgent,
    kind: &EventKind,
    operation_id: Option<&OperationId>,
) -> Result<(), DispatchError> {
    match kind {
        EventKind::AgentProvider(_)
        | EventKind::AgentUsage(_)
        | EventKind::AgentProgress(_)
        | EventKind::AgentHandoffValidationFailed(_)
            if operation_id.is_none() =>
        {
            Ok(())
        }
        EventKind::ToolIntent(_) => {
            let operation_id = operation_id
                .ok_or_else(|| DispatchError::InvalidRuntimeEvent(agent.handle.agent_id.clone()))?;
            if agent.runtime_operations.contains_key(operation_id) {
                return Err(DispatchError::InvalidRuntimeOperation(operation_id.clone()));
            }
            Ok(())
        }
        EventKind::ToolStarted(_) => {
            let operation_id = operation_id
                .ok_or_else(|| DispatchError::InvalidRuntimeEvent(agent.handle.agent_id.clone()))?;
            if agent.runtime_operations.get(operation_id) != Some(&RuntimeOperationState::Intended)
            {
                return Err(DispatchError::InvalidRuntimeOperation(operation_id.clone()));
            }
            Ok(())
        }
        EventKind::ToolResult(result) => {
            let operation_id = operation_id
                .ok_or_else(|| DispatchError::InvalidRuntimeEvent(agent.handle.agent_id.clone()))?;
            let current = agent.runtime_operations.get(operation_id);
            let valid = match result.outcome {
                ToolOutcome::Completed => current == Some(&RuntimeOperationState::Started),
                ToolOutcome::Failed | ToolOutcome::Interrupted => matches!(
                    current,
                    Some(RuntimeOperationState::Intended | RuntimeOperationState::Started)
                ),
                ToolOutcome::UnknownAfterCrash => current == Some(&RuntimeOperationState::Started),
            };
            if !valid {
                return Err(DispatchError::InvalidRuntimeOperation(operation_id.clone()));
            }
            Ok(())
        }
        _ => Err(DispatchError::InvalidRuntimeEvent(
            agent.handle.agent_id.clone(),
        )),
    }
}

pub(super) fn apply_runtime_operation(
    agent: &mut ScheduledAgent,
    kind: &EventKind,
    operation_id: Option<&OperationId>,
) -> Result<(), DispatchError> {
    match kind {
        EventKind::AgentProvider(_)
        | EventKind::AgentUsage(_)
        | EventKind::AgentProgress(_)
        | EventKind::AgentHandoffValidationFailed(_) => {}
        EventKind::ToolIntent(_) => {
            agent.runtime_operations.insert(
                operation_id.expect("validated operation ID").clone(),
                RuntimeOperationState::Intended,
            );
        }
        EventKind::ToolStarted(_) => {
            *agent
                .runtime_operations
                .get_mut(operation_id.expect("validated operation ID"))
                .expect("validated operation") = RuntimeOperationState::Started;
        }
        EventKind::ToolResult(_) => {
            *agent
                .runtime_operations
                .get_mut(operation_id.expect("validated operation ID"))
                .expect("validated operation") = RuntimeOperationState::Terminal;
        }
        _ => {
            return Err(DispatchError::InvalidRuntimeEvent(
                agent.handle.agent_id.clone(),
            ))
        }
    }
    Ok(())
}

pub(super) fn valid_transition(from: &DispatchState, to: &DispatchState) -> bool {
    use DispatchState::*;
    matches!(
        (from, to),
        (Created, Queued | Interrupted | Failed)
            | (Queued, Starting | Interrupted | Failed)
            | (Starting, Running | Interrupted | Failed)
            | (
                Running,
                WaitingForAgent
                    | WaitingForTool
                    | WaitingForUser
                    | Completed
                    | Interrupted
                    | Failed
            )
            | (
                WaitingForAgent | WaitingForTool | WaitingForUser,
                Running | Completed | Interrupted | Failed
            )
    )
}

pub(super) fn terminal_state_for_handoff(status: HandoffStatus) -> DispatchState {
    match status {
        HandoffStatus::Completed => DispatchState::Completed,
        HandoffStatus::Failed => DispatchState::Failed,
        HandoffStatus::Interrupted | HandoffStatus::TimedOut => DispatchState::Interrupted,
    }
}

pub(crate) fn validated_terminal_handoff(
    status: HandoffStatus,
    detail: impl Into<String>,
) -> Result<ValidatedHandoff, DispatchError> {
    let detail = detail.into();
    HandoffValidator::default()
        .validate(
            StructuredHandoffV1 {
                version: 1,
                status,
                summary: detail.clone(),
                evidence: Vec::new(),
                changed_files: Vec::new(),
                verification: Vec::new(),
                blockers: vec![detail],
                followups: Vec::new(),
                attachments: Vec::new(),
                confidence: HandoffConfidence::Low,
            },
            Some(status),
        )
        .map_err(|error| DispatchError::InvalidHistory(format!("terminal handoff: {error}")))
}

pub(super) fn lifecycle_event(
    agent_id: &AgentId,
    parent_agent_id: Option<AgentId>,
    role: &AgentRoleTemplate,
    objective: Option<String>,
    dispatch_spec: Option<AgentDispatchSpecSnapshot>,
    state: DispatchState,
    detail: Option<String>,
) -> EventKind {
    EventKind::AgentLifecycle(AgentLifecycleEvent {
        agent_id: agent_id.clone(),
        parent_agent_id,
        state: lifecycle_state(state),
        kind: role.name.to_string(),
        objective,
        detail,
        dispatch_spec: dispatch_spec.map(Box::new),
    })
}

pub(super) fn dispatch_spec_snapshot(
    role: &AgentRoleTemplate,
    task_name: &str,
    requested_route: &RequestedModelRoute,
    resolved_route: &ResolvedModelRoute,
    assigned_workspace: &WorkspaceStrategy,
) -> AgentDispatchSpecSnapshot {
    AgentDispatchSpecSnapshot {
        version: 2,
        task_name: Some(task_name.into()),
        legacy_model: None,
        requested_route: Some(requested_route_snapshot(requested_route)),
        resolved_route: Some(resolved_route_snapshot(resolved_route)),
        instructions: role.instructions.clone(),
        capabilities: role.capabilities.iter().map(capability_snapshot).collect(),
        kind_workspace_policy: match role.workspace_policy {
            WorkspacePolicy::SharedWorkspace => AgentWorkspacePolicySnapshot::SharedWorkspace,
            WorkspacePolicy::IsolatedWorktree => AgentWorkspacePolicySnapshot::IsolatedWorktree,
            WorkspacePolicy::ReadOnlyProjection => AgentWorkspacePolicySnapshot::ReadOnlyProjection,
        },
        assigned_workspace: match assigned_workspace {
            WorkspaceStrategy::SharedWorkspace => AgentWorkspaceStrategySnapshot::SharedWorkspace,
            WorkspaceStrategy::IsolatedWorktree { base_manifest_id } => {
                AgentWorkspaceStrategySnapshot::IsolatedWorktree {
                    base_manifest_id: base_manifest_id.clone(),
                }
            }
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id } => {
                AgentWorkspaceStrategySnapshot::ReadOnlySnapshot {
                    manifest_id: manifest_id.clone(),
                }
            }
        },
        completion_contract: match &role.completion_contract {
            CompletionContract::StructuredHandoff => {
                AgentCompletionContractSnapshot::StructuredHandoff
            }
            CompletionContract::ReviewReport => AgentCompletionContractSnapshot::ReviewReport,
            CompletionContract::SafetyVerdict => AgentCompletionContractSnapshot::SafetyVerdict,
            CompletionContract::Plan => AgentCompletionContractSnapshot::Plan,
            CompletionContract::Custom(value) => {
                AgentCompletionContractSnapshot::Custom(value.clone())
            }
        },
    }
}

pub(super) fn capability_snapshot(capability: &AgentCapability) -> AgentCapabilitySnapshot {
    match capability {
        AgentCapability::Read => AgentCapabilitySnapshot::Read,
        AgentCapability::Navigate => AgentCapabilitySnapshot::Navigate,
        AgentCapability::SafeShell => AgentCapabilitySnapshot::SafeShell,
        AgentCapability::Shell => AgentCapabilitySnapshot::Shell,
        AgentCapability::WorkspaceWrite => AgentCapabilitySnapshot::WorkspaceWrite,
        AgentCapability::ExternalEffects => AgentCapabilitySnapshot::ExternalEffects,
        AgentCapability::DispatchAgents => AgentCapabilitySnapshot::DispatchAgents,
    }
}

pub(super) fn restore_capability(capability: &AgentCapabilitySnapshot) -> AgentCapability {
    match capability {
        AgentCapabilitySnapshot::Read => AgentCapability::Read,
        AgentCapabilitySnapshot::Navigate => AgentCapability::Navigate,
        AgentCapabilitySnapshot::SafeShell => AgentCapability::SafeShell,
        AgentCapabilitySnapshot::Shell => AgentCapability::Shell,
        AgentCapabilitySnapshot::WorkspaceWrite => AgentCapability::WorkspaceWrite,
        AgentCapabilitySnapshot::ExternalEffects => AgentCapability::ExternalEffects,
        AgentCapabilitySnapshot::DispatchAgents => AgentCapability::DispatchAgents,
    }
}

pub(super) fn same_effective_route(left: &ResolvedModelRoute, right: &ResolvedModelRoute) -> bool {
    left.catalog_model_id == right.catalog_model_id
        && left.profile_name == right.profile_name
        && left.provider == right.provider
        && left.model == right.model
        && left.reasoning_effort == right.reasoning_effort
}

pub(super) fn valid_task_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

pub(super) fn requested_route_snapshot(
    route: &RequestedModelRoute,
) -> AgentRequestedModelRouteSnapshot {
    AgentRequestedModelRouteSnapshot {
        catalog_model_id: route.catalog_model_id.clone(),
        reasoning_effort: route.reasoning_effort.as_str().into(),
        fallback_policy: match &route.fallback_policy {
            ModelFallbackPolicy::FailClosed => AgentModelFallbackPolicySnapshot::FailClosed,
            ModelFallbackPolicy::Explicit {
                catalog_model_id,
                reasoning_effort,
            } => AgentModelFallbackPolicySnapshot::Explicit {
                catalog_model_id: catalog_model_id.clone(),
                reasoning_effort: reasoning_effort.as_str().into(),
            },
        },
    }
}

pub(super) fn resolved_route_snapshot(
    route: &ResolvedModelRoute,
) -> AgentResolvedModelRouteSnapshot {
    AgentResolvedModelRouteSnapshot {
        catalog_generation: route.catalog_generation.clone(),
        catalog_model_id: route.catalog_model_id.clone(),
        profile_name: route.profile_name.clone(),
        provider: route.provider.clone(),
        model: route.model.clone(),
        reasoning_effort: route.reasoning_effort.as_str().into(),
        resolution: match route.resolution {
            ModelRouteResolution::Exact => AgentModelRouteResolutionSnapshot::Exact,
            ModelRouteResolution::ConfiguredFallback => {
                AgentModelRouteResolutionSnapshot::ConfiguredFallback
            }
            ModelRouteResolution::HistoricV1 => AgentModelRouteResolutionSnapshot::HistoricV1,
        },
        fallback_reason: route.fallback_reason.clone(),
    }
}

pub(super) fn restore_dispatch_spec(
    kind_name: &str,
    snapshot: &AgentDispatchSpecSnapshot,
) -> Result<
    (
        AgentRoleTemplate,
        WorkspaceStrategy,
        RequestedModelRoute,
        ResolvedModelRoute,
    ),
    DispatchError,
> {
    let capabilities = snapshot
        .capabilities
        .iter()
        .map(restore_capability)
        .collect::<BTreeSet<_>>();
    if capabilities.len() != snapshot.capabilities.len() {
        return Err(DispatchError::InvalidHistory(
            "dispatch spec repeats a capability".into(),
        ));
    }
    let name = match kind_name {
        "implementer" => AgentKindName::Implementer,
        "explorer" => AgentKindName::Explorer,
        "verifier" => AgentKindName::Verifier,
        "reviewer" => AgentKindName::Reviewer,
        "safety" => AgentKindName::Safety,
        "planner" => AgentKindName::Planner,
        custom if custom.starts_with("custom:") && custom.len() > "custom:".len() => {
            AgentKindName::Custom(custom["custom:".len()..].into())
        }
        other => {
            return Err(DispatchError::InvalidHistory(format!(
                "unknown persisted agent kind {other:?}"
            )))
        }
    };
    let workspace_policy = match snapshot.kind_workspace_policy {
        AgentWorkspacePolicySnapshot::SharedWorkspace => WorkspacePolicy::SharedWorkspace,
        AgentWorkspacePolicySnapshot::IsolatedWorktree => WorkspacePolicy::IsolatedWorktree,
        AgentWorkspacePolicySnapshot::ReadOnlyProjection => WorkspacePolicy::ReadOnlyProjection,
    };
    let strategy = match &snapshot.assigned_workspace {
        AgentWorkspaceStrategySnapshot::SharedWorkspace => WorkspaceStrategy::SharedWorkspace,
        AgentWorkspaceStrategySnapshot::IsolatedWorktree { base_manifest_id } => {
            WorkspaceStrategy::IsolatedWorktree {
                base_manifest_id: base_manifest_id.clone(),
            }
        }
        AgentWorkspaceStrategySnapshot::ReadOnlySnapshot { manifest_id } => {
            WorkspaceStrategy::ReadOnlySnapshot {
                manifest_id: manifest_id.clone(),
            }
        }
    };
    let role = AgentRoleTemplate {
        name,
        instructions: snapshot.instructions.clone(),
        capabilities,
        workspace_policy,
        completion_contract: match &snapshot.completion_contract {
            AgentCompletionContractSnapshot::StructuredHandoff => {
                CompletionContract::StructuredHandoff
            }
            AgentCompletionContractSnapshot::ReviewReport => CompletionContract::ReviewReport,
            AgentCompletionContractSnapshot::SafetyVerdict => CompletionContract::SafetyVerdict,
            AgentCompletionContractSnapshot::Plan => CompletionContract::Plan,
            AgentCompletionContractSnapshot::Custom(value) => {
                CompletionContract::Custom(value.clone())
            }
        },
    };
    let (requested_route, resolved_route) = match snapshot.version {
        1 => restore_v1_model_route(snapshot)?,
        2 => restore_v2_model_route(snapshot)?,
        version => {
            return Err(DispatchError::InvalidHistory(format!(
                "unsupported dispatch spec version {version}"
            )))
        }
    };
    Ok((role, strategy, requested_route, resolved_route))
}

pub(super) fn restore_v1_model_route(
    snapshot: &AgentDispatchSpecSnapshot,
) -> Result<(RequestedModelRoute, ResolvedModelRoute), DispatchError> {
    if snapshot.requested_route.is_some() || snapshot.resolved_route.is_some() {
        return Err(DispatchError::InvalidHistory(
            "version-one dispatch spec contains version-two routes".into(),
        ));
    }
    let model = snapshot.legacy_model.as_ref().ok_or_else(|| {
        DispatchError::InvalidHistory("version-one dispatch spec has no model".into())
    })?;
    if model.model.trim().is_empty() {
        return Err(DispatchError::InvalidHistory(
            "version-one dispatch spec has an empty model".into(),
        ));
    }
    let effort = match model.effort {
        AgentModelEffortSnapshot::Low => ReasoningEffort::low(),
        AgentModelEffortSnapshot::Medium => ReasoningEffort::medium(),
        AgentModelEffortSnapshot::High => ReasoningEffort::high(),
    };
    let fallback_policy = model
        .fallback_model
        .as_ref()
        .map(|fallback| ModelFallbackPolicy::Explicit {
            catalog_model_id: fallback.clone(),
            reasoning_effort: effort.clone(),
        })
        .unwrap_or(ModelFallbackPolicy::FailClosed);
    Ok((
        RequestedModelRoute {
            // V1 did not persist a catalog/profile identity. Preserve its raw
            // value exactly and mark the resolved route as historic.
            catalog_model_id: model.model.clone(),
            reasoning_effort: effort.clone(),
            fallback_policy,
        },
        ResolvedModelRoute {
            catalog_generation: "historic-v1".into(),
            catalog_model_id: model.model.clone(),
            profile_name: "historic-v1".into(),
            provider: "historic-v1".into(),
            model: model.model.clone(),
            reasoning_effort: effort,
            resolution: ModelRouteResolution::HistoricV1,
            fallback_reason: None,
        },
    ))
}

pub(super) fn restore_v2_model_route(
    snapshot: &AgentDispatchSpecSnapshot,
) -> Result<(RequestedModelRoute, ResolvedModelRoute), DispatchError> {
    if snapshot.legacy_model.is_some() {
        return Err(DispatchError::InvalidHistory(
            "version-two dispatch spec contains a version-one model".into(),
        ));
    }
    let requested = snapshot.requested_route.as_ref().ok_or_else(|| {
        DispatchError::InvalidHistory("version-two dispatch spec has no requested route".into())
    })?;
    let resolved = snapshot.resolved_route.as_ref().ok_or_else(|| {
        DispatchError::InvalidHistory("version-two dispatch spec has no resolved route".into())
    })?;
    require_nonempty_route_field("requested catalog model ID", &requested.catalog_model_id)?;
    let requested_effort = parse_historic_effort(&requested.reasoning_effort)?;
    let fallback_policy = match &requested.fallback_policy {
        AgentModelFallbackPolicySnapshot::FailClosed => ModelFallbackPolicy::FailClosed,
        AgentModelFallbackPolicySnapshot::Explicit {
            catalog_model_id,
            reasoning_effort,
        } => {
            require_nonempty_route_field("fallback catalog model ID", catalog_model_id)?;
            ModelFallbackPolicy::Explicit {
                catalog_model_id: catalog_model_id.clone(),
                reasoning_effort: parse_historic_effort(reasoning_effort)?,
            }
        }
    };
    for (label, value) in [
        ("catalog generation", resolved.catalog_generation.as_str()),
        (
            "resolved catalog model ID",
            resolved.catalog_model_id.as_str(),
        ),
        ("profile name", resolved.profile_name.as_str()),
        ("provider", resolved.provider.as_str()),
        ("model", resolved.model.as_str()),
    ] {
        require_nonempty_route_field(label, value)?;
    }
    let resolved_effort = parse_historic_effort(&resolved.reasoning_effort)?;
    let resolution = match resolved.resolution {
        AgentModelRouteResolutionSnapshot::Exact => {
            if requested.catalog_model_id != resolved.catalog_model_id
                || requested_effort != resolved_effort
                || resolved.fallback_reason.is_some()
            {
                return Err(DispatchError::InvalidHistory(
                    "exact version-two route differs from its request".into(),
                ));
            }
            ModelRouteResolution::Exact
        }
        AgentModelRouteResolutionSnapshot::ConfiguredFallback => {
            let ModelFallbackPolicy::Explicit {
                catalog_model_id,
                reasoning_effort,
            } = &fallback_policy
            else {
                return Err(DispatchError::InvalidHistory(
                    "resolved fallback has fail-closed request policy".into(),
                ));
            };
            if catalog_model_id != &resolved.catalog_model_id
                || reasoning_effort != &resolved_effort
                || resolved
                    .fallback_reason
                    .as_deref()
                    .is_none_or(|reason| reason.trim().is_empty())
            {
                return Err(DispatchError::InvalidHistory(
                    "resolved fallback does not match its explicit request policy".into(),
                ));
            }
            ModelRouteResolution::ConfiguredFallback
        }
        AgentModelRouteResolutionSnapshot::HistoricV1 => {
            return Err(DispatchError::InvalidHistory(
                "version-two dispatch spec uses a historic-v1 resolution".into(),
            ))
        }
    };
    Ok((
        RequestedModelRoute {
            catalog_model_id: requested.catalog_model_id.clone(),
            reasoning_effort: requested_effort,
            fallback_policy,
        },
        ResolvedModelRoute {
            catalog_generation: resolved.catalog_generation.clone(),
            catalog_model_id: resolved.catalog_model_id.clone(),
            profile_name: resolved.profile_name.clone(),
            provider: resolved.provider.clone(),
            model: resolved.model.clone(),
            reasoning_effort: resolved_effort,
            resolution,
            fallback_reason: resolved.fallback_reason.clone(),
        },
    ))
}

pub(super) fn parse_historic_effort(value: &str) -> Result<ReasoningEffort, DispatchError> {
    ReasoningEffort::new(value).map_err(|error| {
        DispatchError::InvalidHistory(format!("dispatch spec has invalid effort: {error}"))
    })
}

pub(super) fn require_nonempty_route_field(label: &str, value: &str) -> Result<(), DispatchError> {
    if value.trim().is_empty() {
        return Err(DispatchError::InvalidHistory(format!(
            "dispatch spec has an empty {label}"
        )));
    }
    Ok(())
}

pub(super) fn lifecycle_state(state: DispatchState) -> AgentLifecycleState {
    match state {
        DispatchState::Created => AgentLifecycleState::Created,
        DispatchState::Queued => AgentLifecycleState::Queued,
        DispatchState::Starting => AgentLifecycleState::Starting,
        DispatchState::Running => AgentLifecycleState::Running,
        DispatchState::WaitingForAgent => AgentLifecycleState::WaitingForAgent,
        DispatchState::WaitingForTool => AgentLifecycleState::WaitingForTool,
        DispatchState::WaitingForUser => AgentLifecycleState::WaitingForUser,
        DispatchState::Completed => AgentLifecycleState::Completed,
        DispatchState::Interrupted => AgentLifecycleState::Interrupted,
        DispatchState::Failed => AgentLifecycleState::Failed,
    }
}
