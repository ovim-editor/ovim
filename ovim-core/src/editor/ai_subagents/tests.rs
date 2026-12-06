use super::nested_tools::validate_attachment_budget;
use super::registries::ManifestRegistryError;
use super::*;
use crate::agent_runtime::fake_provider::FakeProviderAdapter;
use crate::agent_runtime::{
    AgentDispatchScheduler, AgentLoopInputFactory, AgentToolCall, MAX_HANDOFF_ATTACHMENTS,
    MAX_HANDOFF_ATTACHMENT_BYTES, MAX_HANDOFF_ATTACHMENT_TOTAL_BYTES,
};
use crate::agent_runtime::{
    AgentKindName, AgentRoleTemplate, CompletionContract, DelegatedAgentKind,
    DelegationContextMode, DelegationExpectedOutput, DelegationIdentity, DispatchRequest,
    ReasoningEffort, RequestedModelRoute, WorkspaceAssignment, WorkspacePolicy,
};
use crate::ai::chat_types::{ChatOpts, ToolCallInfo};
use crate::ai::tools::subagents::{
    CREATE_HANDOFF_ATTACHMENT_TOOL, FOLLOWUP_AGENT_TOOL, INTERRUPT_AGENT_TOOL, LIST_AGENTS_TOOL,
    READ_HANDOFF_ATTACHMENT_TOOL, SEND_MESSAGE_TOOL, SPAWN_AGENT_TOOL, WAIT_AGENT_TOOL,
};
use crate::ai::tools::ToolResult;
use crate::ai::{AiProviderKind, PROFILE_LOCAL};
use crate::editor::ai_state::AiState;
use crate::editor::Editor;
use crate::run_log::{BaseManifestId, ManifestConfidence, RepositoryBase};
use crate::run_log::{EventActor, WorkspaceId};
use std::fs;

fn manifest(repository_id: RepositoryId) -> BaseManifest {
    BaseManifest {
        base_manifest_id: BaseManifestId::new(),
        captured_at: "2026-07-18T10:00:00Z".into(),
        repository: RepositoryBase {
            repository_id,
            head_commit: None,
            index_tree: None,
        },
        files: Vec::new(),
        unsaved_buffers: Vec::new(),
        artifacts: Vec::new(),
        captured_bytes: 0,
        confidence: ManifestConfidence::Complete,
        issues: Vec::new(),
    }
}

fn enabled_editor() -> (tempfile::TempDir, tempfile::TempDir, Editor) {
    let repository = tempfile::tempdir().unwrap();
    git2::Repository::init(repository.path()).unwrap();
    let file = repository.path().join("lib.rs");
    fs::write(&file, "pub fn answer() -> u32 { 42 }\n").unwrap();
    let storage = tempfile::tempdir().unwrap();
    let layout = crate::run_log::RunStorageLayout::new(storage.path().join("runs"));
    let mut editor = Editor::default();
    editor.open_file(&file).unwrap();
    editor.ai_state = Box::new(AiState::with_run_storage_layout(layout).unwrap());
    let profile = editor
        .ai_state
        .config
        .profiles
        .get_mut(PROFILE_LOCAL)
        .unwrap();
    profile.provider = AiProviderKind::OpenAi;
    profile.model = "test-model".into();
    profile.reasoning_effort = Some("high".into());
    let policy = DelegatedAgentPolicy {
        max_depth: 1,
        ..DelegatedAgentPolicy::default()
    };
    let mut service = AiSubagentService::with_policy(&editor.ai_state.config, policy);
    service.provider = Arc::new(FakeProviderAdapter::new("delayed_completion"));
    *editor.ai_state.subagents = service;
    editor.open_ai_chat(ChatOpts::default()).unwrap();
    (repository, storage, editor)
}

fn attach_root_turn(editor: &mut Editor) {
    let turn = editor.begin_ai_runtime_turn("inspect in parallel").unwrap();
    editor.ai_state.chat.as_mut().unwrap().runtime_turn = Some(Box::new(turn));
}

fn spawn_call(task_name: &str) -> ToolCallInfo {
    ToolCallInfo {
        id: format!("tool-{task_name}"),
        name: SPAWN_AGENT_TOOL.into(),
        arguments: json!({
            "task_name": task_name,
            "objective": "Inspect the captured snapshot and cite evidence",
            "agent_kind": "explorer",
            "model": crate::agent_runtime::catalog_model_id(PROFILE_LOCAL, "test-model"),
            "reasoning_effort": "high",
            "context_mode": "brief",
            "expected_output": "analysis",
            "relevant_paths": ["lib.rs"],
            "done_when": ["Evidence is cited"],
            "non_goals": ["Do not edit"],
            "timeout_seconds": 60
        }),
    }
}

#[test]
fn manifest_registry_is_durable_idempotent_and_conflict_safe() {
    let directory = tempfile::tempdir().unwrap();
    let registry = BaseManifestRegistry::new(directory.path().join("manifests"));
    let id = ManifestId::new();
    let repository = RepositoryId::new();
    let first = manifest(repository.clone());
    registry.register(&id, &first).unwrap();
    registry.register(&id, &first).unwrap();
    assert_eq!(registry.load(&id).unwrap(), first);

    let mut changed = manifest(repository);
    changed.captured_at = "later".into();
    assert!(matches!(
        registry.register(&id, &changed),
        Err(ManifestRegistryError::Conflict(conflict)) if conflict == id
    ));
}

#[test]
fn attachment_budget_enforces_count_and_cumulative_bytes() {
    assert!(validate_attachment_budget(0, 0, MAX_HANDOFF_ATTACHMENT_BYTES).is_ok());
    assert!(validate_attachment_budget(MAX_HANDOFF_ATTACHMENTS, 0, 1)
        .unwrap_err()
        .contains("maximum"));
    assert!(validate_attachment_budget(
        8,
        u64::try_from(MAX_HANDOFF_ATTACHMENT_TOTAL_BYTES).unwrap(),
        1,
    )
    .unwrap_err()
    .contains("total limit"));
}

#[test]
fn idle_service_rebuilds_after_profile_merge() {
    let mut config = AiConfig::default();
    let mut service = AiSubagentService::new(&config);
    assert!(service.ensure_compatible(&config).is_ok());

    config.profiles.get_mut(PROFILE_LOCAL).unwrap().model = "changed-model".into();
    assert!(service.ensure_compatible(&config).is_err());
    service.reconfigure_if_idle(&config).unwrap();
    assert!(service.ensure_compatible(&config).is_ok());
}

#[test]
fn service_owns_one_snapshot_stack_per_durable_root_run() {
    let directory = tempfile::tempdir().unwrap();
    git2::Repository::init(directory.path()).unwrap();
    let layout = crate::run_log::RunStorageLayout::new(directory.path().join("runs"));
    let store = Arc::new(LocalRunStore::new(layout));
    let config = AiConfig::default();
    let service = AiSubagentService::new(&config);
    let run_id = RunId::new();
    let root = AgentId::new();
    let repository = RepositoryId::new();
    let first = service
        .run(
            store.clone(),
            run_id.clone(),
            root.clone(),
            repository.clone(),
            directory.path().to_path_buf(),
        )
        .unwrap();
    let reopened = service
        .run(
            store.clone(),
            run_id.clone(),
            root,
            repository.clone(),
            directory.path().to_path_buf(),
        )
        .unwrap();
    assert!(Arc::ptr_eq(&first, &reopened));

    let manifest_id = ManifestId::new();
    first
        .register_manifest(manifest_id.clone(), manifest(repository), directory.path())
        .unwrap();
    assert_eq!(
        first.manifest(&manifest_id).unwrap().captured_at,
        "2026-07-18T10:00:00Z"
    );
    assert!(first
        .workspace_manager
        .read_only(&manifest_id)
        .unwrap()
        .is_some());

    assert!(service
        .run(
            store,
            run_id,
            AgentId::new(),
            RepositoryId::new(),
            directory.path().to_path_buf(),
        )
        .is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn parent_tools_require_an_active_durable_root() {
    let (_repository, _storage, mut editor) = enabled_editor();
    assert!(!editor.ai_subagent_parent_tools_visible());
    assert!(editor.ai_subagent_parent_tools().is_empty());

    attach_root_turn(&mut editor);
    assert!(editor.ai_subagent_parent_tools_visible());
    assert!(editor
        .ai_state
        .subagents
        .parent_capabilities()
        .contains(&AgentCapability::DispatchAgents));
    let tools = editor.ai_subagent_parent_tools();
    let names = tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        names,
        BTreeSet::from([
            SPAWN_AGENT_TOOL.into(),
            LIST_AGENTS_TOOL.into(),
            WAIT_AGENT_TOOL.into(),
            INTERRUPT_AGENT_TOOL.into(),
            SEND_MESSAGE_TOOL.into(),
            FOLLOWUP_AGENT_TOOL.into(),
            READ_HANDOFF_ATTACHMENT_TOOL.into(),
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_model_effort_pair_allocates_no_child_or_manifest() {
    let (_repository, _storage, mut editor) = enabled_editor();
    attach_root_turn(&mut editor);
    let call = ToolCallInfo {
        id: "tool-invalid-route".into(),
        name: SPAWN_AGENT_TOOL.into(),
        arguments: json!({
            "task_name": "inspect_store",
            "objective": "Inspect the store",
            "agent_kind": "explorer",
            "model": crate::agent_runtime::catalog_model_id(PROFILE_LOCAL, "test-model"),
            "reasoning_effort": "low",
            "context_mode": "brief",
            "expected_output": "analysis",
            "relevant_paths": ["ovim-core/src"],
            "done_when": ["Evidence is cited"],
            "non_goals": ["Do not edit"],
            "timeout_seconds": 60
        }),
    };
    assert!(matches!(
        editor.execute_ai_subagent_control_tool(&call),
        ToolResult::Error(_)
    ));
    assert!(editor.ai_state.subagents.runs.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_control_times_out_without_blocking_the_editor_task() {
    let (_repository, _storage, mut editor) = enabled_editor();
    attach_root_turn(&mut editor);
    let call = ToolCallInfo {
        id: "tool-wait".into(),
        name: WAIT_AGENT_TOOL.into(),
        arguments: json!({ "timeout_seconds": 1 }),
    };
    let prepared = editor.prepare_ai_subagent_async_control(&call).unwrap();
    let result = prepared.execute().await;
    let ToolResult::Success(payload) = result else {
        panic!("wait should complete successfully")
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&payload).unwrap()["outcome"],
        "timed_out"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn spawn_returns_immediately_list_projects_route_and_wait_delivers_handoff() {
    let (_repository, _storage, mut editor) = enabled_editor();
    attach_root_turn(&mut editor);
    let ToolResult::Success(spawned) =
        editor.execute_ai_subagent_control_tool(&spawn_call("inspect_snapshot"))
    else {
        panic!("spawn should return a durable handle")
    };
    let spawned: serde_json::Value = serde_json::from_str(&spawned).unwrap();
    assert_eq!(spawned["task_name"], "inspect_snapshot");
    assert_eq!(spawned["reasoning_effort"], "high");
    assert!(spawned["agent_id"].as_str().unwrap().starts_with("agt_"));

    let ToolResult::Success(listed) = editor.execute_ai_subagent_control_tool(&ToolCallInfo {
        id: "tool-list".into(),
        name: LIST_AGENTS_TOOL.into(),
        arguments: json!({}),
    }) else {
        panic!("list should project the child")
    };
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["agents"][0]["task_name"], "inspect_snapshot");
    assert_eq!(listed["agents"][0]["reasoning_effort"], "high");
    assert_eq!(listed["pending_approvals"], json!([]));
    let run = editor
        .ai_state
        .subagents
        .runs
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let dispatch = run.supervisor.dispatches().unwrap().remove(0);
    let child_tools = run
        .input_factory
        .build(&dispatch)
        .unwrap()
        .tool_view
        .names();
    for required in [
        crate::agent_runtime::SNAPSHOT_SEARCH_SYMBOLS_TOOL,
        crate::agent_runtime::SNAPSHOT_READ_DIAGNOSTICS_TOOL,
        CREATE_HANDOFF_ATTACHMENT_TOOL,
        READ_HANDOFF_ATTACHMENT_TOOL,
    ] {
        assert!(child_tools.iter().any(|name| name == required));
    }
    for forbidden in ["bash", "web_search", "spawn_agent", "write_file_at_path"] {
        assert!(!child_tools.iter().any(|name| name == forbidden));
    }

    let wait = ToolCallInfo {
        id: "tool-wait-handoff".into(),
        name: WAIT_AGENT_TOOL.into(),
        arguments: json!({ "timeout_seconds": 2 }),
    };
    let result = editor
        .prepare_ai_subagent_async_control(&wait)
        .unwrap()
        .execute()
        .await;
    let ToolResult::Success(payload) = result else {
        panic!("wait should receive the child handoff")
    };
    let payload_json: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload_json["outcome"], "updates");
    assert_eq!(
        payload_json["updates"][0]["notification"]["type"],
        "handoff"
    );
    assert!(run.approval_broker.pending().unwrap().is_empty());
    assert!(run.approval_broker.resolved().unwrap().is_empty());
    let snapshot = editor.ai_agent_snapshot(&run.run_id).unwrap();
    assert_eq!(
        snapshot.schema_version,
        crate::agent_runtime::AGENT_CONTROL_SNAPSHOT_VERSION
    );
    assert_eq!(snapshot.agents.len(), 1);
    assert_eq!(snapshot.agents[0].task_name, "inspect_snapshot");
    assert_eq!(
        snapshot.agents[0].ancestry,
        std::slice::from_ref(&run.root_agent_id)
    );
    let crate::run_log::AgentReported::Reported(usage) = &snapshot.agents[0].usage else {
        panic!("completed child should have durable usage")
    };
    assert_eq!(usage.provider_calls, 1);
    assert_eq!(
        usage.input_tokens,
        crate::run_log::AgentReported::NotReported
    );
    assert!(snapshot.agents[0].handoff.is_some());
    assert!(editor.ai_agent_snapshot(&RunId::new()).is_err());
    assert!(editor
        .ai_agent_events(&run.run_id, &AgentId::new(), 0, 100)
        .is_err());
    assert!(editor
        .prepare_ai_agent_wait(
            &run.run_id,
            &snapshot.agents[0].agent_id,
            snapshot.agents[0].turn_generation + 1,
            std::time::Duration::from_millis(1),
        )
        .is_err());
    editor.consume_ai_subagent_updates(&payload).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn child_attachment_is_durable_and_readable_by_root() {
    let (_repository, _storage, mut editor) = enabled_editor();
    attach_root_turn(&mut editor);
    let ToolResult::Success(_) =
        editor.execute_ai_subagent_control_tool(&spawn_call("attach_report"))
    else {
        panic!("spawn should succeed")
    };
    let run = editor
        .ai_state
        .subagents
        .runs
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let dispatch = run.supervisor.dispatches().unwrap().remove(0);
    let cause = run
        .store
        .events(&run.run_id)
        .unwrap()
        .into_iter()
        .rev()
        .find(|event| event.agent_id.as_ref() == Some(&dispatch.handle.agent_id))
        .unwrap();
    let input = run.input_factory.build(&dispatch).unwrap();
    let result = input.tool_executor.execute(AgentToolCall {
        handle: dispatch.handle.clone(), causing_turn_id: dispatch.causing_turn_id.clone(),
        caused_by_event: cause.event_id.clone(), tool_call_id: "attachment-call".into(),
        tool_name: CREATE_HANDOFF_ATTACHMENT_TOOL.into(),
        arguments: json!({"name":"review.md","media_type":"text/markdown","content":"# Durable review\nDetails"}),
        workspace: input.workspace,
    }).await.unwrap();
    let artifact_id = result.result.unwrap()["artifact_id"].clone();
    let root_id = run.root_agent_id.clone();
    let read = run
        .read_handoff_attachment(&root_id, &json!({"artifact_id": artifact_id}))
        .unwrap();
    assert_eq!(read["name"], "review.md");
    assert_eq!(read["content"], "# Durable review\nDetails");
    let events = run.store.events(&run.run_id).unwrap();
    assert!(events
        .iter()
        .any(|event| matches!(event.kind, EventKind::AgentAttachment(_))));
    drop(events);

    for index in 1..MAX_HANDOFF_ATTACHMENTS {
        run.create_handoff_attachment(&AgentToolCall {
            handle: dispatch.handle.clone(),
            causing_turn_id: dispatch.causing_turn_id.clone(),
            caused_by_event: cause.event_id.clone(),
            tool_call_id: format!("attachment-{index}"),
            tool_name: CREATE_HANDOFF_ATTACHMENT_TOOL.into(),
            arguments: json!({
                "name": format!("report-{index}.md"),
                "media_type": "text/markdown",
                "content": "bounded",
            }),
            workspace: run.input_factory.build(&dispatch).unwrap().workspace,
        })
        .unwrap();
    }
    let overflow = run.create_handoff_attachment(&AgentToolCall {
        handle: dispatch.handle.clone(),
        causing_turn_id: dispatch.causing_turn_id.clone(),
        caused_by_event: cause.event_id,
        tool_call_id: "attachment-overflow".into(),
        tool_name: CREATE_HANDOFF_ATTACHMENT_TOOL.into(),
        arguments: json!({
            "name": "overflow.md",
            "media_type": "text/markdown",
            "content": "too many",
        }),
        workspace: run.input_factory.build(&dispatch).unwrap().workspace,
    });
    assert!(overflow.unwrap_err().contains("maximum"));
}

#[tokio::test(flavor = "multi_thread")]
async fn delegated_parent_can_spawn_one_bounded_descendant_on_the_same_snapshot() {
    let (_repository, _storage, mut editor) = enabled_editor();
    let policy = DelegatedAgentPolicy {
        max_depth: 2,
        ..DelegatedAgentPolicy::default()
    };
    let mut service = AiSubagentService::with_policy(&editor.ai_state.config, policy);
    service.provider = Arc::new(
        FakeProviderAdapter::new("delayed_completion")
            .with_tick_duration(std::time::Duration::from_millis(100)),
    );
    *editor.ai_state.subagents = service;
    attach_root_turn(&mut editor);
    let ToolResult::Success(spawned) =
        editor.execute_ai_subagent_control_tool(&spawn_call("parent_explorer"))
    else {
        panic!("root spawn should return a durable handle")
    };
    let spawned: serde_json::Value = serde_json::from_str(&spawned).unwrap();
    let parent_id = AgentId::parse(spawned["agent_id"].as_str().unwrap()).unwrap();
    let run = editor
        .ai_state
        .subagents
        .runs
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let parent = run
        .supervisor
        .dispatches()
        .unwrap()
        .into_iter()
        .find(|record| record.handle.agent_id == parent_id)
        .unwrap();
    assert!(parent
        .role
        .capabilities
        .contains(&AgentCapability::DispatchAgents));
    let dependencies = run.input_factory.build(&parent).unwrap();
    assert!(dependencies
        .tool_view
        .names()
        .iter()
        .any(|name| name == SPAWN_AGENT_TOOL));
    let cause = run
        .store
        .events(&run.run_id)
        .unwrap()
        .into_iter()
        .rev()
        .find(|event| {
            event.agent_id.as_ref() == Some(&parent_id) && event.turn_id == parent.causing_turn_id
        })
        .unwrap();
    let mut child_arguments = spawn_call("nested_reviewer").arguments;
    child_arguments["agent_kind"] = json!("reviewer");
    child_arguments["expected_output"] = json!("review_report");
    let nested = dependencies
        .tool_executor
        .execute(AgentToolCall {
            handle: parent.handle.clone(),
            causing_turn_id: parent.causing_turn_id.clone(),
            caused_by_event: cause.event_id,
            tool_call_id: "nested-spawn".into(),
            tool_name: SPAWN_AGENT_TOOL.into(),
            arguments: child_arguments,
            workspace: dependencies.workspace,
        })
        .await
        .unwrap();
    let nested = nested.result.unwrap();
    assert_eq!(nested["outcome"], "queued");
    assert_eq!(nested["parent_agent_id"], parent_id.as_str());
    assert_eq!(nested["depth"], 2);
    assert_eq!(nested["remaining_depth"], 0);

    let records = run.supervisor.dispatches().unwrap();
    let child = records
        .iter()
        .find(|record| {
            record
                .parent_agent_id
                .as_ref()
                .is_some_and(|id| id == &parent_id)
        })
        .unwrap();
    let child_id = child.handle.agent_id.clone();
    assert_ne!(child.handle.workspace, parent.handle.workspace);
    assert!(!child
        .role
        .capabilities
        .contains(&AgentCapability::DispatchAgents));
    assert!(!run
        .input_factory
        .build(child)
        .unwrap()
        .tool_view
        .names()
        .iter()
        .any(|name| name == SPAWN_AGENT_TOOL));
    loop {
        if matches!(
            run.supervisor.state(&child_id).unwrap(),
            Some(
                crate::agent_runtime::DispatchState::Starting
                    | crate::agent_runtime::DispatchState::Running
                    | crate::agent_runtime::DispatchState::WaitingForAgent
                    | crate::agent_runtime::DispatchState::WaitingForTool
            )
        ) {
            break;
        }
        tokio::task::yield_now().await;
    }
    let ToolResult::Success(steered) = editor.execute_ai_subagent_control_tool(&ToolCallInfo {
        id: "root-steer-nested".into(),
        name: SEND_MESSAGE_TOOL.into(),
        arguments: json!({
            "agent_id": child_id,
            "message": "Also report any parser boundary risks."
        }),
    }) else {
        panic!("human/root authority should steer a live descendant")
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&steered).unwrap()["outcome"],
        "queued"
    );
    run.supervisor
        .interrupt(&parent_id, "test cleanup")
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn operator_can_steer_a_live_child_after_the_root_model_turn_finishes() {
    let (_repository, _storage, mut editor) = enabled_editor();
    let mut service = AiSubagentService::new(&editor.ai_state.config);
    service.provider = Arc::new(
        FakeProviderAdapter::new("delayed_completion")
            .with_tick_duration(std::time::Duration::from_millis(100)),
    );
    *editor.ai_state.subagents = service;
    attach_root_turn(&mut editor);
    let ToolResult::Success(spawned) =
        editor.execute_ai_subagent_control_tool(&spawn_call("operator_target"))
    else {
        panic!("spawn should return a durable handle")
    };
    let spawned: serde_json::Value = serde_json::from_str(&spawned).unwrap();
    let agent_id = AgentId::parse(spawned["agent_id"].as_str().unwrap()).unwrap();
    let run = editor
        .ai_state
        .subagents
        .runs
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    while !matches!(
        run.supervisor.state(&agent_id).unwrap(),
        Some(
            crate::agent_runtime::DispatchState::Starting
                | crate::agent_runtime::DispatchState::Running
                | crate::agent_runtime::DispatchState::WaitingForTool
        )
    ) {
        tokio::task::yield_now().await;
    }
    editor.ai_runtime_complete_turn();
    assert!(editor.active_ai_runtime_turn().is_none());

    editor.ai_state.chat.as_mut().unwrap().input = "preserved root draft".into();
    editor.ai_state.chat.as_mut().unwrap().selected_agent_id = Some(agent_id.to_string());
    editor
        .begin_ai_agent_composer_action(
            agent_id.to_string(),
            crate::editor::ai_chat_state::AgentComposerActionKind::Message,
        )
        .unwrap();
    editor.ai_state.chat.as_mut().unwrap().input = "Prioritize the ownership boundary.".into();
    assert!(editor.submit_ai_agent_composer_action().unwrap());
    assert_eq!(editor.ai_chat_input(), "");
    assert_eq!(
        editor.ai_agent_composer_action(),
        Some(crate::editor::ai_chat_state::AgentComposerActionKind::Message)
    );
    assert_eq!(editor.ai_agent_selected_id(), Some(agent_id.as_str()));
    assert!(run.supervisor.messages().unwrap().iter().any(|message| {
        message.recipient_agent_id == agent_id
            && message.content == "Prioritize the ownership boundary."
    }));
    assert!(run.store.events(&run.run_id).unwrap().iter().any(|event| {
        event.actor == EventActor::User
            && matches!(
                &event.kind,
                EventKind::Unknown { name, .. } if name == "agent_operator_control"
            )
    }));
    assert!(editor.ai_agent_snapshot(&run.run_id).is_ok());
    run.supervisor
        .interrupt(&agent_id, "test cleanup")
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupt_targets_only_a_known_child_hierarchy() {
    let (_repository, _storage, mut editor) = enabled_editor();
    let mut service = AiSubagentService::new(&editor.ai_state.config);
    service.provider = Arc::new(
        FakeProviderAdapter::new("delayed_completion")
            .with_tick_duration(std::time::Duration::from_millis(100)),
    );
    *editor.ai_state.subagents = service;
    attach_root_turn(&mut editor);
    let ToolResult::Success(spawned) =
        editor.execute_ai_subagent_control_tool(&spawn_call("interrupt_me"))
    else {
        panic!("spawn should return a durable handle")
    };
    let spawned: serde_json::Value = serde_json::from_str(&spawned).unwrap();
    let agent_id = spawned["agent_id"].as_str().unwrap();
    let call = ToolCallInfo {
        id: "tool-interrupt".into(),
        name: INTERRUPT_AGENT_TOOL.into(),
        arguments: json!({ "agent_id": agent_id, "reason": "parent changed direction" }),
    };
    let result = editor
        .prepare_ai_subagent_async_control(&call)
        .unwrap()
        .execute()
        .await;
    let ToolResult::Success(payload) = result else {
        panic!("interrupt should succeed")
    };
    let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["outcome"], "interrupted");
    assert_eq!(payload["agent_ids"][0], agent_id);
}

/// Fake provider whose session waits inside its second `next_event` call
/// until the test releases it. While it waits, the child is live and has
/// one more provider call ahead, so a message queued then must be delivered
/// at that call.
struct PausingFakeProvider {
    inner: FakeProviderAdapter,
    paused: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl crate::agent_runtime::AgentProviderAdapter for PausingFakeProvider {
    fn start(
        &self,
        request: crate::agent_runtime::AgentProviderStart,
    ) -> crate::agent_runtime::AgentFuture<
        '_,
        Result<
            Box<dyn crate::agent_runtime::AgentProviderSession>,
            crate::agent_runtime::AgentProviderError,
        >,
    > {
        Box::pin(async move {
            let inner = self.inner.start(request).await?;
            Ok(Box::new(PausingFakeSession {
                inner,
                calls: 0,
                paused: self.paused.clone(),
                release: self.release.clone(),
            })
                as Box<dyn crate::agent_runtime::AgentProviderSession>)
        })
    }
}

struct PausingFakeSession {
    inner: Box<dyn crate::agent_runtime::AgentProviderSession>,
    calls: usize,
    paused: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl crate::agent_runtime::AgentProviderSession for PausingFakeSession {
    fn binding(&self) -> &crate::agent_runtime::ProviderBinding {
        self.inner.binding()
    }

    fn next_event(
        &mut self,
    ) -> crate::agent_runtime::AgentFuture<
        '_,
        Result<crate::agent_runtime::AgentProviderEvent, crate::agent_runtime::AgentProviderError>,
    > {
        Box::pin(async move {
            self.calls += 1;
            if self.calls == 2 {
                self.paused.notify_one();
                self.release.notified().await;
            }
            self.inner.next_event().await
        })
    }

    fn deliver_message(
        &mut self,
        message_event_id: &EventId,
        content: &str,
    ) -> crate::agent_runtime::AgentFuture<'_, Result<(), crate::agent_runtime::AgentProviderError>>
    {
        self.inner.deliver_message(message_event_id, content)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn send_message_queues_to_live_child_and_projects_delivery() {
    let (_repository, _storage, mut editor) = enabled_editor();
    let mut service = AiSubagentService::new(&editor.ai_state.config);
    // In the "restart" script the child's provider calls return started,
    // checkpoint, then handoff. A message is delivered only at the start of
    // a call, so the child pauses inside the checkpoint call until the
    // message is queued. Without the pause, a busy machine can let the
    // child reach the handoff call first, and the message is then
    // rightly rejected at the terminal boundary.
    let paused = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    service.provider = Arc::new(PausingFakeProvider {
        inner: FakeProviderAdapter::new("restart"),
        paused: paused.clone(),
        release: release.clone(),
    });
    *editor.ai_state.subagents = service;
    attach_root_turn(&mut editor);
    let ToolResult::Success(spawned) =
        editor.execute_ai_subagent_control_tool(&spawn_call("message_me"))
    else {
        panic!("spawn should return a durable handle")
    };
    let spawned: serde_json::Value = serde_json::from_str(&spawned).unwrap();
    let agent_id = spawned["agent_id"].as_str().unwrap().to_string();
    let run = editor
        .ai_state
        .subagents
        .runs
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let agent = AgentId::parse(agent_id.clone()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), paused.notified())
        .await
        .expect("child should reach its checkpoint call");
    assert_eq!(
        run.supervisor.state(&agent).unwrap(),
        Some(crate::agent_runtime::DispatchState::Running)
    );
    let ToolResult::Success(queued) = editor.execute_ai_subagent_control_tool(&ToolCallInfo {
        id: "tool-message".into(),
        name: SEND_MESSAGE_TOOL.into(),
        arguments: json!({
            "agent_id": agent_id,
            "message": "Also inspect replay idempotence."
        }),
    }) else {
        panic!("message should be queued")
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&queued).unwrap()["outcome"],
        "queued"
    );
    release.notify_one();
    assert!(run
        .supervisor
        .wait_for_idle(std::time::Duration::from_secs(2))
        .await
        .unwrap());
    let ToolResult::Success(listed) = editor.execute_ai_subagent_control_tool(&ToolCallInfo {
        id: "tool-list-messages".into(),
        name: LIST_AGENTS_TOOL.into(),
        arguments: json!({}),
    }) else {
        panic!("list should include message delivery")
    };
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(
        listed["messages"][0]["state"], "delivered",
        "{}",
        listed["messages"][0]
    );
    assert_eq!(listed["messages"][0]["consumed"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn followup_reopens_same_child_with_fresh_turn_and_projects_generation() {
    let (_repository, _storage, mut editor) = enabled_editor();
    attach_root_turn(&mut editor);
    let ToolResult::Success(spawned) =
        editor.execute_ai_subagent_control_tool(&spawn_call("follow_me"))
    else {
        panic!("spawn should return a durable handle")
    };
    let spawned: serde_json::Value = serde_json::from_str(&spawned).unwrap();
    let agent_id = spawned["agent_id"].as_str().unwrap().to_string();
    let run = editor
        .ai_state
        .subagents
        .runs
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    assert!(run
        .supervisor
        .wait_for_idle(std::time::Duration::from_secs(2))
        .await
        .unwrap());

    let followup = ToolCallInfo {
        id: "tool-followup".into(),
        name: FOLLOWUP_AGENT_TOOL.into(),
        arguments: json!({
            "agent_id": agent_id,
            "objective": "Now verify the replay boundary."
        }),
    };
    let result = editor
        .prepare_ai_subagent_async_control(&followup)
        .unwrap()
        .execute()
        .await;
    let ToolResult::Success(payload) = result else {
        panic!("follow-up should reopen the idle child")
    };
    let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["agent_id"], spawned["agent_id"]);
    assert_eq!(payload["turn_generation"], 1);
    assert!(payload["followup_turn_id"]
        .as_str()
        .unwrap()
        .starts_with("trn_"));
    assert!(run
        .supervisor
        .wait_for_idle(std::time::Duration::from_secs(2))
        .await
        .unwrap());

    let ToolResult::Success(listed) = editor.execute_ai_subagent_control_tool(&ToolCallInfo {
        id: "tool-list-followup".into(),
        name: LIST_AGENTS_TOOL.into(),
        arguments: json!({}),
    }) else {
        panic!("list should project the follow-up generation")
    };
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["agents"][0]["agent_id"], spawned["agent_id"]);
    assert_eq!(listed["agents"][0]["turn_generation"], 1);
    assert_eq!(
        listed["agents"][0]["followup_turn_id"],
        payload["followup_turn_id"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn followup_rejects_a_child_that_is_still_live() {
    let (_repository, _storage, mut editor) = enabled_editor();
    let mut service = AiSubagentService::new(&editor.ai_state.config);
    service.provider = Arc::new(
        FakeProviderAdapter::new("delayed_completion")
            .with_tick_duration(std::time::Duration::from_millis(100)),
    );
    *editor.ai_state.subagents = service;
    attach_root_turn(&mut editor);
    let ToolResult::Success(spawned) =
        editor.execute_ai_subagent_control_tool(&spawn_call("still_live"))
    else {
        panic!("spawn should return a durable handle")
    };
    let spawned: serde_json::Value = serde_json::from_str(&spawned).unwrap();
    let agent_id = AgentId::parse(spawned["agent_id"].as_str().unwrap()).unwrap();
    let run = editor
        .ai_state
        .subagents
        .runs
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    loop {
        if matches!(
            run.supervisor.state(&agent_id).unwrap(),
            Some(
                crate::agent_runtime::DispatchState::Starting
                    | crate::agent_runtime::DispatchState::Running
            )
        ) {
            break;
        }
        tokio::task::yield_now().await;
    }
    let followup = ToolCallInfo {
        id: "tool-followup-live".into(),
        name: FOLLOWUP_AGENT_TOOL.into(),
        arguments: json!({
            "agent_id": agent_id,
            "objective": "This must not overlap the current turn."
        }),
    };
    let result = editor
        .prepare_ai_subagent_async_control(&followup)
        .unwrap()
        .execute()
        .await;
    assert!(matches!(result, ToolResult::Error(_)));
    run.supervisor
        .interrupt(&agent_id, "test cleanup")
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn resumed_editor_run_reconstructs_and_retries_a_durable_queued_child() {
    let (repository, _storage, mut editor) = enabled_editor();
    attach_root_turn(&mut editor);
    let root = editor.active_subagent_root().unwrap();
    let config = editor.ai_state.config.clone();
    let original = editor
        .ai_state
        .subagents
        .run(
            root.store.clone(),
            root.run_id.clone(),
            root.root_agent_id.clone(),
            root.repository_id.clone(),
            root.repository_root.clone(),
        )
        .unwrap();
    let manifest_id = ManifestId::new();
    let workspace_id = WorkspaceId::new();
    original
        .register_manifest(
            manifest_id.clone(),
            manifest(root.repository_id.clone()),
            repository.path(),
        )
        .unwrap();
    let budget = AgentLoopBudget {
        timeout: std::time::Duration::from_secs(2),
        max_provider_events: 32,
        max_tool_calls: 8,
    };
    original
        .register_prepared_delegation(
            manifest_id.clone(),
            DelegationEnvelope {
                version: 1,
                task_name: "queued_restart".into(),
                objective: "Inspect the durable queued snapshot".into(),
                agent_kind: DelegatedAgentKind::Explorer,
                context_mode: DelegationContextMode::Brief,
                expected_output: DelegationExpectedOutput::Analysis,
                done_when: vec!["A validated handoff is recorded".into()],
                non_goals: vec!["Do not mutate".into()],
                relevant_paths: vec!["lib.rs".into()],
                parent_brief: None,
                identity: Some(Box::new(DelegationIdentity {
                    run_id: root.run_id.clone(),
                    parent_agent_id: root.root_agent_id.clone(),
                    causing_turn_id: root.turn_id.clone(),
                    causing_event_id: root.caused_by_event.clone(),
                    workspace_id: workspace_id.clone(),
                    manifest_id: manifest_id.clone(),
                })),
                effective_capabilities: vec!["read".into()],
                timeout_seconds: 2,
                workspace_warnings: Vec::new(),
            },
            budget,
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
    let sink: Arc<dyn RunEventSink> = root.store.clone();
    let mut scheduler = AgentDispatchScheduler::new(
        root.run_id.clone(),
        sink,
        editor.ai_state.subagents.catalog().unwrap(),
    );
    scheduler.set_external_parent(root.root_agent_id.clone());
    let handle = scheduler
        .dispatch(DispatchRequest {
            task_name: "queued_restart".into(),
            objective: "Inspect the durable queued snapshot".into(),
            role: AgentRoleTemplate {
                name: AgentKindName::Explorer,
                instructions: "Read only".into(),
                capabilities: BTreeSet::from([AgentCapability::Read]),
                workspace_policy: WorkspacePolicy::ReadOnlyProjection,
                completion_contract: CompletionContract::ReviewReport,
            },
            requested_route: RequestedModelRoute::exact(
                crate::agent_runtime::catalog_model_id(PROFILE_LOCAL, "test-model"),
                ReasoningEffort::high(),
            ),
            parent_agent_id: Some(root.root_agent_id.clone()),
            causing_turn_id: Some(root.turn_id.clone()),
            caused_by_event: Some(root.caused_by_event.clone()),
            workspace: WorkspaceAssignment {
                workspace_id,
                strategy: WorkspaceStrategy::ReadOnlySnapshot {
                    manifest_id: Some(manifest_id.clone()),
                },
            },
        })
        .unwrap();
    drop(scheduler);
    drop(original);
    drop(editor);

    let mut recovered_service = AiSubagentService::new(&config);
    recovered_service.provider = Arc::new(FakeProviderAdapter::new("delayed_completion"));
    let recovered = recovered_service
        .run(
            root.store,
            root.run_id,
            root.root_agent_id.clone(),
            root.repository_id,
            root.repository_root,
        )
        .unwrap();
    assert!(recovered
        .supervisor
        .wait_for_idle(std::time::Duration::from_secs(2))
        .await
        .unwrap());
    assert_eq!(
        recovered.supervisor.state(&handle.agent_id).unwrap(),
        Some(crate::agent_runtime::DispatchState::Completed)
    );
    let record = recovered.supervisor.dispatches().unwrap().remove(0);
    assert_eq!(record.handle.agent_id, handle.agent_id);
    assert_eq!(record.handle.workspace, handle.workspace);
    assert!(recovered.input_factory.build(&record).is_ok());
    assert_eq!(
        recovered
            .supervisor
            .mailbox(root.root_agent_id)
            .unwrap()
            .pending()
            .unwrap()
            .len(),
        1
    );
    let events = recovered.store.events(&recovered.run_id).unwrap();
    let restarted_snapshot = crate::agent_runtime::build_agent_snapshot(
        recovered.run_id.clone(),
        recovered.root_agent_id.clone(),
        recovered.supervisor.dispatches().unwrap(),
        &events,
        recovered.supervisor.messages().unwrap(),
        recovered.approval_broker.pending().unwrap(),
        recovered.approval_broker.resolved().unwrap(),
        1,
    )
    .unwrap();
    assert_eq!(restarted_snapshot.agents[0].lifecycle, "completed");
    assert!(matches!(
        restarted_snapshot.agents[0].usage,
        crate::run_log::AgentReported::Reported(_)
    ));
    assert!(restarted_snapshot.agents[0].handoff.is_some());
}
