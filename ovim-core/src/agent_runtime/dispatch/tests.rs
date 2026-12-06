use super::*;
use crate::agent_runtime::{
    AgentLoopBudget, HandoffConfidence, HandoffEvidence, HandoffStatus, HandoffValidator,
    ModelFallbackPolicy, ModelRouteError, ModelRouteResolution, ReasoningEffort,
    RequestedModelRoute, StructuredHandoffV1, SubagentModelCatalog, ValidatedHandoff,
};
use crate::ai::AiConfig;
use crate::run_log::{
    AgentAttachmentEvent, AgentCompletionContractSnapshot, AgentHandoffEvent,
    AgentHandoffValidationFailedEvent, AgentLifecycleEvent, AgentLifecycleState,
    AgentModelEffortSnapshot, AgentModelProfileSnapshot, AgentWorkspaceStrategySnapshot,
    ArtifactExportPolicy, ArtifactId, ArtifactRecord, ArtifactRetention, ArtifactSource,
    ArtifactState, BlobId, ContentRepresentation, EventActor, EventEnvelope, EventKind,
    InMemoryRunEventSink, ManifestId, MessageEvent, MessageRole, NewRunEvent, RunEventSink, RunId,
    TurnId, WorkspaceId, AGENT_ATTACHMENT_EVENT_VERSION,
    AGENT_HANDOFF_VALIDATION_FAILED_EVENT_VERSION,
};
use std::collections::BTreeSet;
use std::sync::Arc;

fn catalog() -> Arc<SubagentModelCatalog> {
    Arc::new(SubagentModelCatalog::from_config(&AiConfig::default()).unwrap())
}

fn scheduler() -> (AgentDispatchScheduler, Arc<InMemoryRunEventSink>) {
    let sink = Arc::new(InMemoryRunEventSink::new());
    let scheduler = AgentDispatchScheduler::new(
        RunId::parse("run_dispatch_test").unwrap(),
        sink.clone(),
        catalog(),
    );
    (scheduler, sink)
}

#[test]
fn handoff_attachment_references_must_be_durable_and_owned() {
    let (mut scheduler, sink) = scheduler();
    let first = scheduler
        .dispatch(request(
            AgentRoleTemplate::built_in(AgentKindName::Explorer),
            WorkspaceId::new(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let second = scheduler
        .dispatch(request(
            AgentRoleTemplate::built_in(AgentKindName::Explorer),
            WorkspaceId::new(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let artifact_id = ArtifactId::new();
    let cause = sink
        .events(&first.run_id)
        .unwrap()
        .last()
        .unwrap()
        .event_id
        .clone();
    sink.append(NewRunEvent {
        run_id: first.run_id.clone(),
        caused_by: Some(cause),
        operation_id: None,
        provider_call_id: None,
        actor: EventActor::Agent(first.agent_id.clone()),
        agent_id: Some(first.agent_id.clone()),
        turn_id: None,
        workspace_id: Some(first.workspace.workspace_id.clone()),
        branch_id: None,
        kind: EventKind::AgentAttachment(AgentAttachmentEvent {
            version: AGENT_ATTACHMENT_EVENT_VERSION,
            name: "report.md".into(),
            artifact: ArtifactRecord {
                artifact_id: artifact_id.clone(),
                state: ArtifactState::Available {
                    blob_id: BlobId::digest(b"report"),
                    byte_len: 6,
                },
                source: ArtifactSource::Imported {
                    label: Some("report.md".into()),
                },
                representation: ContentRepresentation::EditorText {
                    encoding: Some("utf-8".into()),
                    line_endings: None,
                },
                media_type: Some("text/markdown".into()),
                retention: ArtifactRetention::Run,
                export_policy: ArtifactExportPolicy::Include,
            },
        }),
    })
    .unwrap();

    assert!(scheduler
        .validate_handoff_attachments(&first, std::slice::from_ref(&artifact_id))
        .is_ok());
    assert!(scheduler
        .validate_handoff_attachments(&second, std::slice::from_ref(&artifact_id))
        .is_err());
    assert!(scheduler
        .validate_handoff_attachments(&first, &[ArtifactId::new()])
        .is_err());
}

fn request(
    kind: AgentKind,
    workspace_id: WorkspaceId,
    strategy: WorkspaceStrategy,
) -> DispatchRequest {
    static NEXT_TASK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    DispatchRequest {
        task_name: format!(
            "task_{}",
            NEXT_TASK.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ),
        objective: "bounded delegated objective".into(),
        role: kind,
        requested_route: RequestedModelRoute::exact(
            super::super::catalog_model_id("local", "qwen2.5-coder:7b"),
            ReasoningEffort::none(),
        ),
        parent_agent_id: None,
        causing_turn_id: None,
        caused_by_event: None,
        workspace: WorkspaceAssignment {
            workspace_id,
            strategy,
        },
    }
}

fn handoff(status: HandoffStatus) -> ValidatedHandoff {
    let completed = status == HandoffStatus::Completed;
    HandoffValidator::default()
        .validate(
            StructuredHandoffV1 {
                version: 1,
                status,
                summary: if completed {
                    "Completed the bounded delegated objective."
                } else {
                    "Stopped with partial evidence."
                }
                .into(),
                evidence: completed
                    .then(|| HandoffEvidence {
                        path: "ovim-core/src/agent_runtime/dispatch.rs".into(),
                        line: Some(1),
                        claim: "The scheduler owns the completion gate.".into(),
                    })
                    .into_iter()
                    .collect(),
                changed_files: vec![],
                verification: vec![],
                blockers: (!completed)
                    .then(|| "Provider did not complete the objective.".into())
                    .into_iter()
                    .collect(),
                followups: vec![],
                attachments: vec![],
                confidence: HandoffConfidence::High,
            },
            Some(status),
        )
        .unwrap()
}

fn record_parent_turn(
    sink: &InMemoryRunEventSink,
    parent: &DispatchHandle,
    turn_id: TurnId,
) -> EventEnvelope {
    let prior = sink
        .events(&parent.run_id)
        .unwrap()
        .into_iter()
        .rev()
        .find(|event| event.agent_id.as_ref() == Some(&parent.agent_id))
        .unwrap();
    sink.append(NewRunEvent {
        run_id: parent.run_id.clone(),
        caused_by: Some(prior.event_id),
        operation_id: None,
        provider_call_id: None,
        actor: EventActor::Agent(parent.agent_id.clone()),
        agent_id: Some(parent.agent_id.clone()),
        turn_id: Some(turn_id),
        workspace_id: Some(parent.workspace.workspace_id.clone()),
        branch_id: None,
        kind: EventKind::Message(MessageEvent {
            role: MessageRole::Agent,
            content: "dispatch child".into(),
        }),
    })
    .unwrap()
}

fn start_running(scheduler: &mut AgentDispatchScheduler, handle: &DispatchHandle) {
    scheduler
        .transition(handle, DispatchState::Starting, None)
        .unwrap();
    scheduler
        .transition(handle, DispatchState::Running, None)
        .unwrap();
}

/// OV-00318: an append failure between the durable handoff and its
/// terminal lifecycle event must be recoverable in-process. A retry must
/// resume the recorded handoff (here: Completed) rather than append a
/// second one or stay wedged behind `DispatchError::PendingHandoff`.
#[test]
fn interrupted_terminal_append_resumes_from_durable_handoff() {
    use crate::agent_runtime::test_support::FlakySink;

    let inner = Arc::new(crate::run_log::InMemoryRunEventSink::new());
    let flaky = Arc::new(FlakySink::new(inner.clone()));
    let run_id = RunId::parse("run_pending_handoff_test").unwrap();
    let mut scheduler = AgentDispatchScheduler::new(run_id.clone(), flaky.clone(), catalog());
    let child = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::new(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    start_running(&mut scheduler, &child);

    // Let the handoff append land, then fail the terminal lifecycle append.
    flaky.fail_after(1);
    let error = scheduler
        .finish_with_handoff(&child, handoff(HandoffStatus::Completed))
        .unwrap_err();
    assert!(
        matches!(error, DispatchError::TerminalAfterHandoffFailed { .. }),
        "expected the terminal append to fail after the handoff landed; got {error:?}"
    );
    assert_eq!(
        scheduler.state(&child.agent_id),
        Some(&DispatchState::Running),
        "dispatch must stay non-terminal until the lifecycle event lands"
    );

    // Appending a second handoff is still refused: the durable one is the gate.
    let refused = scheduler
        .finish_with_handoff(&child, handoff(HandoffStatus::Completed))
        .unwrap_err();
    assert!(matches!(refused, DispatchError::PendingHandoff(_)));

    // Once appends work again, the conservative retry resumes the durable
    // handoff: terminal state comes from the recorded Completed handoff,
    // not from the retry's Failed status, and no second handoff appears.
    flaky.heal();
    let terminal = scheduler
        .terminate_conservatively(&child, HandoffStatus::Failed, "retry after disk full")
        .unwrap();
    assert_eq!(
        scheduler.state(&child.agent_id),
        Some(&DispatchState::Completed)
    );
    assert!(matches!(
        terminal.handoff_event.kind,
        EventKind::AgentHandoff(_)
    ));
    let handoff_count = inner
        .events(&run_id)
        .unwrap()
        .iter()
        .filter(|event| matches!(event.kind, EventKind::AgentHandoff(_)))
        .count();
    assert_eq!(
        handoff_count, 1,
        "the durable handoff must not be duplicated"
    );
}

fn followup_budget() -> AgentLoopBudget {
    AgentLoopBudget {
        timeout: std::time::Duration::from_secs(45),
        max_provider_events: 32,
        max_tool_calls: 8,
    }
}

#[test]
fn followup_reopens_same_agent_with_fresh_turn_and_narrowed_ceiling() {
    let (mut scheduler, sink) = scheduler();
    let workspace_id = WorkspaceId::new();
    let parent = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Planner),
            workspace_id.clone(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let first_parent_turn = TurnId::new();
    let first_cause = record_parent_turn(&sink, &parent, first_parent_turn.clone());
    let mut child_request = request(
        AgentKind::built_in(AgentKindName::Planner),
        workspace_id,
        WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
    );
    child_request.parent_agent_id = Some(parent.agent_id.clone());
    child_request.causing_turn_id = Some(first_parent_turn);
    child_request.caused_by_event = Some(first_cause.event_id);
    let child = scheduler.dispatch(child_request).unwrap();
    start_running(&mut scheduler, &child);
    scheduler
        .finish_with_handoff(&child, handoff(HandoffStatus::Completed))
        .unwrap();

    let followup_parent_turn = TurnId::new();
    let followup_cause = record_parent_turn(&sink, &parent, followup_parent_turn.clone());
    let before = scheduler.dispatch_record(&child.agent_id).unwrap();
    let followup = scheduler
        .begin_followup(FollowupAgentRequest {
            agent_id: child.agent_id.clone(),
            parent_agent_id: parent.agent_id.clone(),
            causing_turn_id: followup_parent_turn,
            caused_by_event: followup_cause.event_id,
            objective: "Check the restart boundary too.".into(),
            capabilities: Some(BTreeSet::from([AgentCapability::Read])),
            budget: followup_budget(),
            retained_session_requested: true,
        })
        .unwrap();
    let after = scheduler.dispatch_record(&child.agent_id).unwrap();

    assert_eq!(followup.handle.agent_id, child.agent_id);
    assert_ne!(followup.followup_turn_id, before.causing_turn_id.unwrap());
    assert_eq!(followup.turn_generation, 1);
    assert_eq!(after.state, DispatchState::Queued);
    assert_eq!(after.turn_generation, 1);
    assert_eq!(after.handle.workspace, before.handle.workspace);
    assert_eq!(after.resolved_route, before.resolved_route);
    assert_eq!(
        after.role.capabilities,
        BTreeSet::from([AgentCapability::Read])
    );
    assert_eq!(after.followup.unwrap().budget, followup_budget());

    let events = sink.events(&child.run_id).unwrap();
    let projection = AgentFollowProjection::rehydrate(&events).unwrap();
    let projected = projection.agents().get(&child.agent_id).unwrap();
    assert_eq!(projected.turn_generation, 1);
    assert_eq!(projected.state, DispatchState::Queued);
    let restored = AgentDispatchScheduler::rehydrate(child.run_id, sink, catalog()).unwrap();
    let restored = restored.dispatch_record(&child.agent_id).unwrap();
    assert_eq!(restored.turn_generation, 1);
    assert_eq!(restored.state, DispatchState::Queued);
    assert_eq!(restored.handle.agent_id, child.agent_id);
}

#[test]
fn followup_rejects_live_failed_and_capability_widening_targets() {
    let (mut scheduler, sink) = scheduler();
    let workspace_id = WorkspaceId::new();
    let parent = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Planner),
            workspace_id.clone(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let parent_turn = TurnId::new();
    let cause = record_parent_turn(&sink, &parent, parent_turn.clone());
    let mut child_request = request(
        AgentKind::built_in(AgentKindName::Explorer),
        workspace_id,
        WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
    );
    child_request.parent_agent_id = Some(parent.agent_id.clone());
    child_request.causing_turn_id = Some(parent_turn.clone());
    child_request.caused_by_event = Some(cause.event_id.clone());
    let child = scheduler.dispatch(child_request).unwrap();
    assert!(matches!(
        scheduler.begin_followup(FollowupAgentRequest {
            agent_id: child.agent_id.clone(),
            parent_agent_id: parent.agent_id.clone(),
            causing_turn_id: parent_turn.clone(),
            caused_by_event: cause.event_id.clone(),
            objective: "too soon".into(),
            capabilities: None,
            budget: followup_budget(),
            retained_session_requested: false,
        }),
        Err(DispatchError::FollowupIneligible {
            state: DispatchState::Queued,
            ..
        })
    ));
    start_running(&mut scheduler, &child);
    scheduler
        .finish_with_handoff(&child, handoff(HandoffStatus::Failed))
        .unwrap();
    let second_turn = TurnId::new();
    let second_cause = record_parent_turn(&sink, &parent, second_turn.clone());
    assert!(matches!(
        scheduler.begin_followup(FollowupAgentRequest {
            agent_id: child.agent_id,
            parent_agent_id: parent.agent_id,
            causing_turn_id: second_turn,
            caused_by_event: second_cause.event_id,
            objective: "not after failure".into(),
            capabilities: Some(BTreeSet::from([
                AgentCapability::Read,
                AgentCapability::Navigate,
            ])),
            budget: followup_budget(),
            retained_session_requested: false,
        }),
        Err(DispatchError::FollowupIneligible {
            state: DispatchState::Failed,
            ..
        })
    ));
}

#[test]
fn child_has_ovim_identity_and_durable_parent_turn_causality() {
    let (mut scheduler, sink) = scheduler();
    let workspace = WorkspaceId::parse("wsp_parent_child").unwrap();
    let parent = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Planner),
            workspace.clone(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let turn = TurnId::parse("trn_causing_dispatch").unwrap();
    let cause = record_parent_turn(&sink, &parent, turn.clone());
    let child = scheduler
        .dispatch(DispatchRequest {
            task_name: "inspect_storage".into(),
            objective: "inspect the storage layer".into(),
            role: AgentKind::built_in(AgentKindName::Explorer),
            requested_route: RequestedModelRoute::exact(
                super::super::catalog_model_id("local", "qwen2.5-coder:7b"),
                ReasoningEffort::none(),
            ),
            parent_agent_id: Some(parent.agent_id.clone()),
            causing_turn_id: Some(turn.clone()),
            caused_by_event: Some(cause.event_id.clone()),
            workspace: WorkspaceAssignment {
                workspace_id: workspace,
                strategy: WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
            },
        })
        .unwrap();

    assert_ne!(parent.agent_id, child.agent_id);
    let events = sink.events(&parent.run_id).unwrap();
    let child_event = events
        .iter()
        .find(|event| event.agent_id.as_ref() == Some(&child.agent_id))
        .unwrap();
    let EventKind::AgentLifecycle(lifecycle) = &child_event.kind else {
        panic!("child dispatch was not a lifecycle event")
    };
    assert_eq!(lifecycle.parent_agent_id.as_ref(), Some(&parent.agent_id));
    assert_eq!(child_event.turn_id.as_ref(), Some(&turn));
    assert_eq!(child_event.actor, EventActor::Agent(parent.agent_id));
    assert_eq!(child_event.caused_by.as_ref(), Some(&cause.event_id));
    assert!(child_event.provider_call_id.is_none());
}

#[test]
fn concurrent_read_agents_share_a_snapshot() {
    let (mut scheduler, _) = scheduler();
    let workspace = WorkspaceId::parse("wsp_shared_readers").unwrap();
    let first = scheduler.dispatch(request(
        AgentKind::built_in(AgentKindName::Explorer),
        workspace.clone(),
        WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
    ));
    let second = scheduler.dispatch(request(
        AgentKind::built_in(AgentKindName::Reviewer),
        workspace,
        WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
    ));
    assert!(first.is_ok());
    assert!(second.is_ok());
}

#[test]
fn task_names_are_strict_and_unique_before_durable_allocation() {
    let (mut scheduler, sink) = scheduler();
    let workspace = WorkspaceId::parse("wsp_task_names").unwrap();
    let mut first = request(
        AgentKind::built_in(AgentKindName::Explorer),
        workspace.clone(),
        WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
    );
    first.task_name = "inspect_store".into();
    scheduler.dispatch(first.clone()).unwrap();
    let durable_count = sink
        .events(&RunId::parse("run_dispatch_test").unwrap())
        .unwrap()
        .len();

    assert_eq!(
        scheduler.dispatch(first).unwrap_err(),
        DispatchError::DuplicateTaskName("inspect_store".into())
    );
    let mut invalid = request(
        AgentKind::built_in(AgentKindName::Reviewer),
        workspace,
        WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
    );
    invalid.task_name = "Not Valid".into();
    assert!(matches!(
        scheduler.dispatch(invalid),
        Err(DispatchError::InvalidTaskName(_))
    ));
    assert_eq!(
        sink.events(&RunId::parse("run_dispatch_test").unwrap())
            .unwrap()
            .len(),
        durable_count
    );
}

#[test]
fn child_dispatch_requires_a_matching_parent_turn_event() {
    let (mut scheduler, sink) = scheduler();
    let workspace = WorkspaceId::parse("wsp_causal_rejections").unwrap();
    let parent = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Planner),
            workspace.clone(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let turn = TurnId::parse("trn_expected_cause").unwrap();
    let child_request = |causing_turn_id, caused_by_event| DispatchRequest {
        task_name: "causal_child".into(),
        objective: "causally delegated work".into(),
        role: AgentKind::built_in(AgentKindName::Explorer),
        requested_route: RequestedModelRoute::exact(
            super::super::catalog_model_id("local", "qwen2.5-coder:7b"),
            ReasoningEffort::none(),
        ),
        parent_agent_id: Some(parent.agent_id.clone()),
        causing_turn_id: Some(causing_turn_id),
        caused_by_event,
        workspace: WorkspaceAssignment {
            workspace_id: workspace.clone(),
            strategy: WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        },
    };
    assert_eq!(
        scheduler
            .dispatch(child_request(turn.clone(), None))
            .unwrap_err(),
        DispatchError::ChildMissingCausingEvent
    );

    let cause = record_parent_turn(&sink, &parent, turn.clone());
    assert!(matches!(
        scheduler
            .dispatch(child_request(
                TurnId::parse("trn_wrong_cause").unwrap(),
                Some(cause.event_id.clone()),
            ))
            .unwrap_err(),
        DispatchError::CausingEventTurnMismatch { event_id, .. }
            if event_id == cause.event_id
    ));

    let other_parent = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Planner),
            workspace.clone(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let other_cause = record_parent_turn(&sink, &other_parent, turn.clone());
    assert!(matches!(
        scheduler
            .dispatch(child_request(turn, Some(other_cause.event_id.clone())))
            .unwrap_err(),
        DispatchError::CausingEventAgentMismatch { event_id, .. }
            if event_id == other_cause.event_id
    ));
}

#[test]
fn dispatch_records_created_then_queued_and_rejects_invalid_lifecycle_edges() {
    let (mut scheduler, sink) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_lifecycle").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let events = sink.events(&handle.run_id).unwrap();
    assert_eq!(events.len(), 2);
    assert!(matches!(
        events[0].kind,
        EventKind::AgentLifecycle(AgentLifecycleEvent {
            state: AgentLifecycleState::Created,
            ..
        })
    ));
    assert!(matches!(
        events[1].kind,
        EventKind::AgentLifecycle(AgentLifecycleEvent {
            state: AgentLifecycleState::Queued,
            ..
        })
    ));
    assert_eq!(events[1].caused_by.as_ref(), Some(&events[0].event_id));

    assert!(matches!(
        scheduler.transition(&handle, DispatchState::Completed, None),
        Err(DispatchError::InvalidTransition {
            from: DispatchState::Queued,
            to: DispatchState::Completed,
            ..
        })
    ));
    assert_eq!(
        scheduler.state(&handle.agent_id),
        Some(&DispatchState::Queued)
    );
}

#[test]
fn invalid_handoff_payload_is_a_valid_runtime_trace_event() {
    let (mut scheduler, sink) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_invalid_handoff_trace").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    start_running(&mut scheduler, &handle);

    let event = scheduler
        .record_runtime_event(
            &handle,
            EventKind::AgentHandoffValidationFailed(AgentHandoffValidationFailedEvent {
                version: AGENT_HANDOFF_VALIDATION_FAILED_EVENT_VERSION,
                error: "attachment reference was not durable".into(),
                raw_payload: br#"{"version":1}"#.to_vec(),
                repair_attempted: true,
            }),
            None,
            None,
        )
        .unwrap();

    assert!(matches!(
        event.kind,
        EventKind::AgentHandoffValidationFailed(_)
    ));
    assert!(sink
        .events(&handle.run_id)
        .unwrap()
        .iter()
        .any(|stored| stored.event_id == event.event_id));
}

#[test]
fn completed_lifecycle_requires_a_durable_validated_handoff() {
    let (mut scheduler, sink) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_completion_gate").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    start_running(&mut scheduler, &handle);
    let events_before = sink.events(&handle.run_id).unwrap().len();

    assert_eq!(
        scheduler
            .transition(&handle, DispatchState::Completed, None)
            .unwrap_err(),
        DispatchError::CompletionRequiresValidatedHandoff(handle.agent_id.clone())
    );
    assert_eq!(sink.events(&handle.run_id).unwrap().len(), events_before);

    let record = scheduler
        .complete_with_handoff(&handle, handoff(HandoffStatus::Completed))
        .unwrap();
    assert!(matches!(
        record.handoff_event.kind,
        EventKind::AgentHandoff(_)
    ));
    assert!(matches!(
        record.terminal_event.kind,
        EventKind::AgentLifecycle(AgentLifecycleEvent {
            state: AgentLifecycleState::Completed,
            ..
        })
    ));
    assert_eq!(
        record.terminal_event.caused_by.as_ref(),
        Some(&record.handoff_event.event_id)
    );
    assert_eq!(
        scheduler.state(&handle.agent_id),
        Some(&DispatchState::Completed)
    );

    drop(scheduler);
    let restored = AgentDispatchScheduler::rehydrate(handle.run_id, sink, catalog()).unwrap();
    assert_eq!(
        restored.state(&handle.agent_id),
        Some(&DispatchState::Completed)
    );
}

#[test]
fn rehydrate_retries_queued_work_only_when_exact_route_is_still_available() {
    let (mut scheduler, sink) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_catalog_recovery").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    drop(scheduler);

    let mut changed = AiConfig::default();
    changed.profiles.get_mut("local").unwrap().model = "different-model".into();
    let changed_catalog = Arc::new(SubagentModelCatalog::from_config(&changed).unwrap());
    let recovered =
        AgentDispatchScheduler::rehydrate(handle.run_id.clone(), sink.clone(), changed_catalog)
            .unwrap();

    assert_eq!(
        recovered.state(&handle.agent_id),
        Some(&DispatchState::Interrupted)
    );
    assert!(sink.events(&handle.run_id).unwrap().iter().any(|event| {
        matches!(
            &event.kind,
            EventKind::AgentHandoff(recorded)
                if recorded.handoff.as_handoff().summary.contains("current model catalog")
        )
    }));
}

#[test]
fn partial_handoffs_preserve_explicit_non_completion_status() {
    let (mut scheduler, sink) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_partial_handoff").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    start_running(&mut scheduler, &handle);

    scheduler
        .finish_with_handoff(&handle, handoff(HandoffStatus::TimedOut))
        .unwrap();
    assert_eq!(
        scheduler.state(&handle.agent_id),
        Some(&DispatchState::Interrupted)
    );
    assert!(sink.events(&handle.run_id).unwrap().iter().any(|event| {
        matches!(
            &event.kind,
            EventKind::AgentHandoff(recorded)
                if recorded.handoff.status() == HandoffStatus::TimedOut
        )
    }));
}

#[test]
fn rehydrate_rejects_completed_history_without_a_handoff() {
    let (mut scheduler, sink) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_invalid_completion_history").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    start_running(&mut scheduler, &handle);
    let agent = scheduler.agents[&handle.agent_id].clone();
    sink.append(NewRunEvent {
        run_id: handle.run_id.clone(),
        caused_by: Some(agent.last_event_id),
        operation_id: None,
        provider_call_id: None,
        actor: EventActor::System("malformed_history_test".into()),
        agent_id: Some(handle.agent_id.clone()),
        turn_id: agent.causing_turn_id,
        workspace_id: Some(handle.workspace.workspace_id.clone()),
        branch_id: None,
        kind: lifecycle_event(
            &handle.agent_id,
            agent.parent_agent_id,
            &agent.role,
            Some(agent.objective),
            None,
            DispatchState::Completed,
            None,
        ),
    })
    .unwrap();
    drop(scheduler);

    assert!(matches!(
        AgentDispatchScheduler::rehydrate(handle.run_id, sink, catalog()),
        Err(DispatchError::InvalidHistory(detail))
            if detail.contains("completed without a validated handoff")
    ));
}

#[test]
fn rehydrate_finishes_a_handoff_that_was_durable_at_process_stop() {
    let (mut scheduler, sink) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_pending_handoff_recovery").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    start_running(&mut scheduler, &handle);
    let agent = scheduler.agents[&handle.agent_id].clone();
    let recorded = sink
        .append(NewRunEvent {
            run_id: handle.run_id.clone(),
            caused_by: Some(agent.last_event_id),
            operation_id: None,
            provider_call_id: None,
            actor: EventActor::System("process_stop_test".into()),
            agent_id: Some(handle.agent_id.clone()),
            turn_id: agent.causing_turn_id,
            workspace_id: Some(handle.workspace.workspace_id.clone()),
            branch_id: None,
            kind: EventKind::AgentHandoff(AgentHandoffEvent {
                handoff: handoff(HandoffStatus::Completed),
                workspace_warnings: Vec::new(),
            }),
        })
        .unwrap();
    drop(scheduler);

    let restored =
        AgentDispatchScheduler::rehydrate(handle.run_id.clone(), sink.clone(), catalog()).unwrap();
    assert_eq!(
        restored.state(&handle.agent_id),
        Some(&DispatchState::Completed)
    );
    let events = sink.events(&handle.run_id).unwrap();
    let terminal = events.last().unwrap();
    assert_eq!(terminal.caused_by.as_ref(), Some(&recorded.event_id));
    assert!(matches!(
        terminal.kind,
        EventKind::AgentLifecycle(AgentLifecycleEvent {
            state: AgentLifecycleState::Completed,
            ..
        })
    ));
}

#[test]
fn resolved_custom_dispatch_spec_round_trips_and_rehydrates() {
    let (mut scheduler, sink) = scheduler();
    let role = AgentKind {
        name: AgentKindName::Custom("migration-auditor".into()),
        instructions: "Audit migrations using the pinned policy revision.".into(),
        capabilities: BTreeSet::from([
            AgentCapability::Read,
            AgentCapability::Navigate,
            AgentCapability::SafeShell,
        ]),
        workspace_policy: WorkspacePolicy::ReadOnlyProjection,
        completion_contract: CompletionContract::Custom("migration-audit-v3".into()),
    };
    let requested_route = RequestedModelRoute::exact(
        super::super::catalog_model_id("local", "qwen2.5-coder:7b"),
        ReasoningEffort::none(),
    );
    let handle = scheduler
        .dispatch(DispatchRequest {
            task_name: "custom_snapshot".into(),
            objective: "bounded delegated objective".into(),
            role,
            requested_route: requested_route.clone(),
            parent_agent_id: None,
            causing_turn_id: None,
            caused_by_event: None,
            workspace: WorkspaceAssignment {
                workspace_id: WorkspaceId::parse("wsp_custom_snapshot").unwrap(),
                strategy: WorkspaceStrategy::ReadOnlySnapshot {
                    manifest_id: Some(ManifestId::parse("mft_custom_snapshot").unwrap()),
                },
            },
        })
        .unwrap();
    let resolved_route = scheduler.resolved_route(&handle.agent_id).unwrap().clone();
    let events = sink.events(&handle.run_id).unwrap();
    let EventKind::AgentLifecycle(created) = &events[0].kind else {
        panic!("expected created lifecycle")
    };
    let snapshot = created.dispatch_spec.as_ref().unwrap();
    assert_eq!(snapshot.version, 2);
    assert!(snapshot.legacy_model.is_none());
    assert_eq!(
        snapshot.requested_route.as_ref().unwrap().catalog_model_id,
        requested_route.catalog_model_id
    );
    assert_eq!(
        snapshot.resolved_route.as_ref().unwrap().profile_name,
        "local"
    );
    assert_eq!(
        snapshot.completion_contract,
        AgentCompletionContractSnapshot::Custom("migration-audit-v3".into())
    );
    assert!(matches!(
        snapshot.assigned_workspace,
        AgentWorkspaceStrategySnapshot::ReadOnlySnapshot { .. }
    ));
    assert!(matches!(
        events[1].kind,
        EventKind::AgentLifecycle(AgentLifecycleEvent {
            dispatch_spec: None,
            ..
        })
    ));

    let wire = serde_json::to_string(&events[0].kind).unwrap();
    let restored: EventKind = serde_json::from_str(&wire).unwrap();
    assert_eq!(restored, events[0].kind);
    let projection = AgentFollowProjection::rehydrate(&events).unwrap();
    assert_eq!(
        projection.agents()[&handle.agent_id].dispatch_spec.as_ref(),
        Some(snapshot)
    );
    drop(scheduler);
    let rehydrated = AgentDispatchScheduler::rehydrate(handle.run_id, sink, catalog()).unwrap();
    assert_eq!(
        rehydrated.requested_route(&handle.agent_id),
        Some(&requested_route)
    );
    assert_eq!(
        rehydrated.resolved_route(&handle.agent_id),
        Some(&resolved_route)
    );
}

#[test]
fn invalid_explicit_effort_creates_no_durable_agent() {
    let (mut scheduler, sink) = scheduler();
    let mut invalid = request(
        AgentKind::built_in(AgentKindName::Explorer),
        WorkspaceId::parse("wsp_invalid_route").unwrap(),
        WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
    );
    invalid.requested_route.reasoning_effort = ReasoningEffort::high();

    assert!(matches!(
        scheduler.dispatch(invalid),
        Err(DispatchError::ModelRoute(ModelRouteError::InvalidEffort {
            requested,
            ..
        })) if requested == ReasoningEffort::high()
    ));
    assert!(sink
        .events(&RunId::parse("run_dispatch_test").unwrap())
        .unwrap()
        .is_empty());
}

#[test]
fn version_one_snapshot_rehydrates_with_explicit_historic_route_marker() {
    let (mut scheduler, source) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_v1_history").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let created = source.events(&handle.run_id).unwrap().remove(0);
    let EventKind::AgentLifecycle(mut lifecycle) = created.kind else {
        panic!("expected lifecycle")
    };
    let snapshot = lifecycle.dispatch_spec.as_mut().unwrap();
    snapshot.version = 1;
    snapshot.legacy_model = Some(AgentModelProfileSnapshot {
        model: "legacy-model".into(),
        effort: AgentModelEffortSnapshot::Medium,
        fallback_model: Some("legacy-fallback".into()),
    });
    snapshot.requested_route = None;
    snapshot.resolved_route = None;
    let wire = serde_json::to_value(EventKind::AgentLifecycle(lifecycle)).unwrap();
    assert_eq!(
        wire.pointer("/data/dispatch_spec/model/model"),
        Some(&serde_json::json!("legacy-model"))
    );
    assert!(wire
        .pointer("/data/dispatch_spec/requested_route")
        .is_none());
    let EventKind::AgentLifecycle(lifecycle) = serde_json::from_value(wire).unwrap() else {
        panic!("version-one wire event did not decode as a lifecycle")
    };

    let history = Arc::new(InMemoryRunEventSink::new());
    history
        .append(NewRunEvent {
            run_id: handle.run_id.clone(),
            caused_by: None,
            operation_id: None,
            provider_call_id: None,
            actor: created.actor,
            agent_id: created.agent_id,
            turn_id: created.turn_id,
            workspace_id: created.workspace_id,
            branch_id: None,
            kind: EventKind::AgentLifecycle(lifecycle),
        })
        .unwrap();

    let rehydrated = AgentDispatchScheduler::rehydrate(handle.run_id, history, catalog()).unwrap();
    let requested = rehydrated.requested_route(&handle.agent_id).unwrap();
    let resolved = rehydrated.resolved_route(&handle.agent_id).unwrap();
    assert_eq!(requested.catalog_model_id, "legacy-model");
    assert_eq!(requested.reasoning_effort, ReasoningEffort::medium());
    assert_eq!(
        requested.fallback_policy,
        ModelFallbackPolicy::Explicit {
            catalog_model_id: "legacy-fallback".into(),
            reasoning_effort: ReasoningEffort::medium(),
        }
    );
    assert_eq!(resolved.catalog_generation, "historic-v1");
    assert_eq!(resolved.profile_name, "historic-v1");
    assert_eq!(resolved.resolution, ModelRouteResolution::HistoricV1);
}

#[test]
fn shared_workspace_allows_only_one_writer_until_terminal() {
    let (mut scheduler, _) = scheduler();
    let workspace = WorkspaceId::parse("wsp_shared_writer").unwrap();
    let first = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace.clone(),
            WorkspaceStrategy::SharedWorkspace,
        ))
        .unwrap();
    let rejected = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace.clone(),
            WorkspaceStrategy::SharedWorkspace,
        ))
        .unwrap_err();
    assert!(matches!(
        rejected,
        DispatchError::SharedWorkspaceWriterHeld {
            workspace_id,
            holder
        } if workspace_id == workspace && holder == first.agent_id
    ));

    scheduler
        .transition(&first, DispatchState::Starting, None)
        .unwrap();
    scheduler
        .transition(&first, DispatchState::Running, None)
        .unwrap();
    scheduler
        .complete_with_handoff(&first, handoff(HandoffStatus::Completed))
        .unwrap();
    assert!(scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace,
            WorkspaceStrategy::SharedWorkspace,
        ))
        .is_ok());
}

#[test]
fn isolated_worktree_writers_may_coexist() {
    let (mut scheduler, _) = scheduler();
    let base = WorkspaceId::parse("wsp_isolated_base").unwrap();
    let first = scheduler.dispatch(request(
        AgentKind::built_in(AgentKindName::Implementer),
        base.clone(),
        WorkspaceStrategy::IsolatedWorktree {
            base_manifest_id: None,
        },
    ));
    let second = scheduler.dispatch(request(
        AgentKind::built_in(AgentKindName::Implementer),
        base,
        WorkspaceStrategy::IsolatedWorktree {
            base_manifest_id: None,
        },
    ));
    assert!(first.is_ok());
    assert!(second.is_ok());
}

#[test]
fn restart_rehydrates_shared_writer_lease_and_excludes_second_writer() {
    let (mut scheduler, sink) = scheduler();
    let run_id = scheduler.run_id.clone();
    let workspace = WorkspaceId::parse("wsp_restart_shared_writer").unwrap();
    let first = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace.clone(),
            WorkspaceStrategy::SharedWorkspace,
        ))
        .unwrap();
    drop(scheduler);

    let mut restored = AgentDispatchScheduler::rehydrate(run_id, sink, catalog()).unwrap();
    assert_eq!(
        restored.state(&first.agent_id),
        Some(&DispatchState::Queued)
    );
    let rejected = restored
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace.clone(),
            WorkspaceStrategy::SharedWorkspace,
        ))
        .unwrap_err();
    assert!(matches!(
        rejected,
        DispatchError::SharedWorkspaceWriterHeld {
            workspace_id,
            holder,
        } if workspace_id == workspace && holder == first.agent_id
    ));
}

#[test]
fn restart_allows_isolated_writers_to_coexist() {
    let (mut scheduler, sink) = scheduler();
    let run_id = scheduler.run_id.clone();
    let workspace = WorkspaceId::parse("wsp_restart_isolated_writers").unwrap();
    let first = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace.clone(),
            WorkspaceStrategy::IsolatedWorktree {
                base_manifest_id: None,
            },
        ))
        .unwrap();
    let second = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace.clone(),
            WorkspaceStrategy::IsolatedWorktree {
                base_manifest_id: None,
            },
        ))
        .unwrap();
    drop(scheduler);

    let mut restored = AgentDispatchScheduler::rehydrate(run_id, sink, catalog()).unwrap();
    assert_eq!(
        restored.state(&first.agent_id),
        Some(&DispatchState::Queued)
    );
    assert_eq!(
        restored.state(&second.agent_id),
        Some(&DispatchState::Queued)
    );
    assert!(restored
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace,
            WorkspaceStrategy::IsolatedWorktree {
                base_manifest_id: None,
            },
        ))
        .is_ok());
}

#[test]
fn restart_interrupts_in_flight_agent_and_releases_shared_writer() {
    let (mut scheduler, sink) = scheduler();
    let run_id = scheduler.run_id.clone();
    let workspace = WorkspaceId::parse("wsp_restart_running_writer").unwrap();
    let first = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace.clone(),
            WorkspaceStrategy::SharedWorkspace,
        ))
        .unwrap();
    scheduler
        .transition(&first, DispatchState::Starting, None)
        .unwrap();
    scheduler
        .transition(&first, DispatchState::Running, None)
        .unwrap();
    drop(scheduler);

    let mut restored =
        AgentDispatchScheduler::rehydrate(run_id.clone(), sink.clone(), catalog()).unwrap();
    assert_eq!(
        restored.state(&first.agent_id),
        Some(&DispatchState::Interrupted)
    );
    let events = sink.events(&run_id).unwrap();
    assert!(matches!(
        events.last().map(|event| &event.kind),
        Some(EventKind::AgentLifecycle(AgentLifecycleEvent {
            state: AgentLifecycleState::Interrupted,
            ..
        }))
    ));
    assert!(restored
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Implementer),
            workspace,
            WorkspaceStrategy::SharedWorkspace,
        ))
        .is_ok());
}

#[test]
fn rehydrate_rejects_changed_workspace_identity() {
    let (mut scheduler, sink) = scheduler();
    let run_id = scheduler.run_id.clone();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_original_identity").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let mut events = sink.events(&run_id).unwrap();
    let queued = events.pop().unwrap();
    sink.append(NewRunEvent {
        run_id: run_id.clone(),
        caused_by: queued.caused_by,
        operation_id: None,
        provider_call_id: None,
        actor: queued.actor,
        agent_id: queued.agent_id,
        turn_id: queued.turn_id,
        workspace_id: Some(WorkspaceId::parse("wsp_changed_identity").unwrap()),
        branch_id: None,
        kind: queued.kind,
    })
    .unwrap();
    drop(scheduler);

    assert!(matches!(
        AgentDispatchScheduler::rehydrate(run_id, sink, catalog()),
        Err(DispatchError::InvalidHistory(detail))
            if detail.contains("workspace identity")
    ));
    let _ = handle;
}

#[test]
fn rehydrate_rejects_unsupported_dispatch_spec_version() {
    let (mut scheduler, source) = scheduler();
    let handle = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            WorkspaceId::parse("wsp_invalid_spec_version").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let created = source.events(&handle.run_id).unwrap().remove(0);
    let EventKind::AgentLifecycle(mut lifecycle) = created.kind else {
        panic!("expected lifecycle")
    };
    lifecycle.dispatch_spec.as_mut().unwrap().version = 99;
    let corrupted = Arc::new(InMemoryRunEventSink::new());
    corrupted
        .append(NewRunEvent {
            run_id: handle.run_id.clone(),
            caused_by: None,
            operation_id: None,
            provider_call_id: None,
            actor: created.actor,
            agent_id: created.agent_id,
            turn_id: created.turn_id,
            workspace_id: created.workspace_id,
            branch_id: None,
            kind: EventKind::AgentLifecycle(lifecycle),
        })
        .unwrap();

    assert!(matches!(
        AgentDispatchScheduler::rehydrate(handle.run_id, corrupted, catalog()),
        Err(DispatchError::InvalidHistory(detail))
            if detail.contains("unsupported dispatch spec version 99")
    ));
}

#[test]
fn arbitrary_shell_is_scheduled_as_write_capable() {
    let (mut scheduler, _) = scheduler();
    let rejection = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Verifier),
            WorkspaceId::parse("wsp_read_only_verifier").unwrap(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap_err();
    assert_eq!(rejection, DispatchError::WriteCapabilityInReadOnlyWorkspace);
}

#[test]
fn follow_and_selection_switch_without_changing_scheduler_state() {
    let (mut scheduler, sink) = scheduler();
    let workspace = WorkspaceId::parse("wsp_projection_switch").unwrap();
    let first = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Explorer),
            workspace.clone(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let second = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Reviewer),
            workspace,
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let events = sink.events(&first.run_id).unwrap();
    let mut projection = AgentFollowProjection::rehydrate(&events).unwrap();
    projection.select(second.agent_id.clone()).unwrap();
    projection.follow(first.agent_id.clone()).unwrap();

    assert_eq!(projection.selected(), Some(&second.agent_id));
    assert_eq!(projection.followed(), Some(&first.agent_id));
    assert_eq!(
        scheduler.state(&first.agent_id),
        Some(&DispatchState::Queued)
    );
    assert_eq!(
        scheduler.state(&second.agent_id),
        Some(&DispatchState::Queued)
    );
}

#[test]
fn projection_rehydrates_tree_and_lifecycle_from_events() {
    let (mut scheduler, sink) = scheduler();
    let workspace = WorkspaceId::parse("wsp_projection_rehydrate").unwrap();
    let parent = scheduler
        .dispatch(request(
            AgentKind::built_in(AgentKindName::Planner),
            workspace.clone(),
            WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
        ))
        .unwrap();
    let child_turn = TurnId::parse("trn_projection_child").unwrap();
    let child_cause = record_parent_turn(&sink, &parent, child_turn.clone());
    let child = scheduler
        .dispatch(DispatchRequest {
            task_name: "review_plan".into(),
            objective: "review the plan".into(),
            role: AgentKind::built_in(AgentKindName::Reviewer),
            requested_route: RequestedModelRoute::exact(
                super::super::catalog_model_id("local", "qwen2.5-coder:7b"),
                ReasoningEffort::none(),
            ),
            parent_agent_id: Some(parent.agent_id.clone()),
            causing_turn_id: Some(child_turn),
            caused_by_event: Some(child_cause.event_id),
            workspace: WorkspaceAssignment {
                workspace_id: workspace,
                strategy: WorkspaceStrategy::ReadOnlySnapshot { manifest_id: None },
            },
        })
        .unwrap();
    scheduler
        .transition(&child, DispatchState::Starting, None)
        .unwrap();
    scheduler
        .transition(&child, DispatchState::Running, None)
        .unwrap();
    scheduler
        .transition(&child, DispatchState::WaitingForAgent, None)
        .unwrap();

    let events = sink.events(&parent.run_id).unwrap();
    let projection = AgentFollowProjection::rehydrate(&events).unwrap();
    assert_eq!(
        projection.children(&parent.agent_id),
        std::slice::from_ref(&child.agent_id)
    );
    assert_eq!(
        projection.agents()[&child.agent_id].state,
        DispatchState::WaitingForAgent
    );
    assert_eq!(
        projection.agents()[&child.agent_id]
            .causing_turn_id
            .as_ref()
            .map(TurnId::as_str),
        Some("trn_projection_child")
    );
}
