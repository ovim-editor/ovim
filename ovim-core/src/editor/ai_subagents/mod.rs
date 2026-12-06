//! Editor integration for Ovim's delegated-agent harness.
//!
//! Root chat remains in its existing orchestration path. This service owns a
//! separate per-run supervisor and immutable snapshot stack, while sharing the
//! exact durable run sink and configured provider profiles.

mod nested_tools;
mod parent_tools;
mod registries;
mod ui_controls;

#[cfg(test)]
mod tests;

pub use ui_controls::PreparedHeadlessAgentControl;

use nested_tools::EditorAgentToolExtension;
use parent_tools::ensure_run_agent;
use registries::{BaseManifestRegistry, PreparedDelegationRegistry};

use crate::agent_runtime::{
    builtin_subagent_model_metadata, AgentApprovalBroker, AgentCapability,
    AgentControlPlaneSnapshot, AgentLoopBudget, AgentProviderAdapter, AgentSupervisor,
    AgentSupervisorConfig, AgentWorkspaceManager, CapturedSnapshotDiagnostics,
    CapturedSnapshotSymbolIndex, DelegatedAgentPolicy, DelegationEnvelope, ProfileAgentProvider,
    SnapshotAgentLoopInputFactory, SnapshotDiagnostic, SnapshotSymbol, SubagentModelCatalog,
    WorkspaceStrategy,
};
use crate::ai::tools::subagents::{attachment_tools, READ_HANDOFF_ATTACHMENT_TOOL};
use crate::ai::tools::ToolDefinition;
use crate::ai::AiConfig;
use crate::run_log::{
    AgentId, ArtifactStore, BaseManifest, EventId, EventKind, LocalRunStore, ManifestId,
    RepositoryId, RunEventSink, RunId, TurnId,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(super) struct ActiveSubagentRoot {
    pub(super) store: Arc<LocalRunStore>,
    pub(super) run_id: RunId,
    pub(super) root_agent_id: AgentId,
    pub(super) repository_id: RepositoryId,
    pub(super) turn_id: TurnId,
    pub(super) caused_by_event: EventId,
    pub(super) repository_root: PathBuf,
}

pub(super) fn preserved_invalid_result(
    events: &[crate::run_log::EventEnvelope],
    notification: &crate::run_log::MailboxNotificationKind,
) -> Option<serde_json::Value> {
    let crate::run_log::MailboxNotificationKind::Handoff {
        source_agent_id,
        handoff,
        ..
    } = notification
    else {
        return None;
    };
    events.iter().rev().find_map(|event| {
        if event.agent_id.as_ref() != Some(source_agent_id)
            || !handoff
                .blockers
                .iter()
                .any(|blocker| blocker.contains(event.event_id.as_str()))
        {
            return None;
        }

        let crate::run_log::EventKind::AgentHandoffValidationFailed(failed) = &event.kind else {
            return None;
        };
        Some(json!({
            "state": "validation_failed",
            "event_id": event.event_id,
            "error": failed.error,
            "repair_attempted": failed.repair_attempted,
            "raw_output": String::from_utf8_lossy(&failed.raw_payload),
        }))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SpawnAgentArguments {
    pub(super) task_name: String,
    pub(super) objective: String,
    pub(super) agent_kind: String,
    pub(super) model: String,
    pub(super) reasoning_effort: String,
    pub(super) context_mode: String,
    pub(super) expected_output: String,
    pub(super) relevant_paths: Vec<String>,
    pub(super) done_when: Vec<String>,
    pub(super) non_goals: Vec<String>,
    pub(super) timeout_seconds: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InterruptAgentArguments {
    pub(super) agent_id: String,
    pub(super) reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SendMessageArguments {
    pub(super) agent_id: String,
    pub(super) message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FollowupAgentArguments {
    pub(super) agent_id: String,
    pub(super) objective: String,
}

pub(crate) struct AiSubagentService {
    startup_policy: DelegatedAgentPolicy,
    config_fingerprint: String,
    catalog: Result<Arc<SubagentModelCatalog>, String>,
    provider: Arc<dyn AgentProviderAdapter>,
    runs: Mutex<HashMap<RunId, Arc<AiSubagentRun>>>,
    /// Memoized control-plane projection keyed by the run's durable event
    /// watermark. Rebuilding clones and re-projects the entire event log, which
    /// the renderer would otherwise pay on every frame; the watermark is a
    /// complete version for the projection because every state transition
    /// appends a durable event.
    snapshot_cache: Mutex<Option<CachedControlPlaneSnapshot>>,
    /// Async UI control errors (interrupt/follow-up) reported back to the main
    /// editor loop on the next tick so failures overwrite the optimistic status
    /// line instead of failing silently in the log. (OV-00322)
    pub(super) pending_ui_control_errors: Arc<Mutex<Vec<String>>>,
}

struct CachedControlPlaneSnapshot {
    pub(super) run_id: RunId,
    last_sequence: Option<u64>,
    snapshot: AgentControlPlaneSnapshot,
}

pub(crate) struct AiSubagentRun {
    pub run_id: RunId,
    pub store: Arc<LocalRunStore>,
    pub root_agent_id: AgentId,
    pub repository_id: RepositoryId,
    pub supervisor: AgentSupervisor,
    pub approval_broker: Arc<AgentApprovalBroker>,
    pub artifact_store: ArtifactStore,
    pub workspace_manager: AgentWorkspaceManager,
    pub input_factory: Arc<SnapshotAgentLoopInputFactory>,
    manifest_registry: BaseManifestRegistry,
    delegation_registry: PreparedDelegationRegistry,
    pub(super) repository_root: PathBuf,
}

pub(super) const PREPARED_DELEGATION_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DurablePreparedDelegation {
    pub(super) version: u32,
    pub(super) manifest_id: ManifestId,
    pub(super) envelope: DelegationEnvelope,
    pub(super) timeout_millis: u64,
    pub(super) max_provider_events: usize,
    pub(super) max_tool_calls: usize,
    pub(super) symbols: Vec<SnapshotSymbol>,
    pub(super) diagnostics: Vec<SnapshotDiagnostic>,
}

impl DurablePreparedDelegation {
    fn budget(&self) -> Result<AgentLoopBudget, String> {
        if self.version != PREPARED_DELEGATION_VERSION
            || self.timeout_millis == 0
            || self.max_provider_events == 0
            || self.max_tool_calls == 0
        {
            return Err("prepared delegation has an unsupported version or empty budget".into());
        }
        Ok(AgentLoopBudget {
            timeout: std::time::Duration::from_millis(self.timeout_millis),
            max_provider_events: self.max_provider_events,
            max_tool_calls: self.max_tool_calls,
        })
    }
}

impl AiSubagentService {
    pub fn new(config: &AiConfig) -> Self {
        Self::with_policy(config, DelegatedAgentPolicy::default())
    }

    fn with_policy(config: &AiConfig, startup_policy: DelegatedAgentPolicy) -> Self {
        Self {
            startup_policy,
            config_fingerprint: subagent_config_fingerprint(config),
            catalog: SubagentModelCatalog::from_config_with_metadata(
                config,
                builtin_subagent_model_metadata(config),
            )
            .map(Arc::new)
            .map_err(|error| error.to_string()),
            provider: Arc::new(ProfileAgentProvider::new(config)),
            runs: Mutex::new(HashMap::new()),
            snapshot_cache: Mutex::new(None),
            pending_ui_control_errors: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Rebuild startup-owned routing and policy after Lua configuration has
    /// finished merging, but only before a durable delegated run exists.
    /// Built-in Lua profiles load after legacy `ai.toml`; without this refresh
    /// the service fingerprint and child catalog describe the pre-Lua config,
    /// which makes parent controls fail closed in every real editor startup.
    #[cfg(any(feature = "lua", test))]
    pub(crate) fn reconfigure_if_idle(&mut self, config: &AiConfig) -> Result<(), String> {
        if self.ensure_compatible(config).is_ok() {
            return Ok(());
        }
        if !self
            .runs
            .lock()
            .map_err(|_| "delegated-agent run registry is poisoned".to_string())?
            .is_empty()
        {
            return Err(
                "delegated-agent policy or provider profiles changed after a run started; restart Ovim"
                    .into(),
            );
        }
        *self = Self::new(config);
        Ok(())
    }

    /// Serve a memoized control-plane snapshot when the run's durable watermark
    /// is unchanged since the last projection.
    pub(super) fn cached_snapshot(
        &self,
        run_id: &RunId,
        last_sequence: Option<u64>,
    ) -> Option<AgentControlPlaneSnapshot> {
        let guard = self.snapshot_cache.lock().ok()?;
        guard
            .as_ref()
            .filter(|cached| cached.run_id == *run_id && cached.last_sequence == last_sequence)
            .map(|cached| cached.snapshot.clone())
    }

    /// Record the freshly-projected snapshot against the watermark it was built
    /// from. Only the most recent run/watermark is retained.
    pub(super) fn cache_snapshot(
        &self,
        run_id: RunId,
        last_sequence: Option<u64>,
        snapshot: &AgentControlPlaneSnapshot,
    ) {
        if let Ok(mut guard) = self.snapshot_cache.lock() {
            *guard = Some(CachedControlPlaneSnapshot {
                run_id,
                last_sequence,
                snapshot: snapshot.clone(),
            });
        }
    }

    pub fn policy(&self) -> &DelegatedAgentPolicy {
        &self.startup_policy
    }

    pub fn catalog(&self) -> Result<Arc<SubagentModelCatalog>, String> {
        self.catalog.clone()
    }

    pub fn parent_tools(&self) -> Result<Vec<ToolDefinition>, String> {
        let mut tools = crate::ai::tools::subagents::parent_control_tools(
            self.catalog()?.as_ref(),
            &self.startup_policy,
        )
        .map_err(|error| error.to_string())?;
        tools.extend(
            attachment_tools()
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|tool| tool.name == READ_HANDOFF_ATTACHMENT_TOOL),
        );
        Ok(tools)
    }

    pub fn parent_capabilities(&self) -> BTreeSet<AgentCapability> {
        BTreeSet::from([AgentCapability::DispatchAgents])
    }

    pub fn attention_generation(&self) -> u64 {
        self.runs
            .lock()
            .map(|runs| {
                runs.values().fold(0_u64, |generation, run| {
                    generation.saturating_add(run.approval_broker.attention_generation())
                })
            })
            .unwrap_or_default()
    }

    pub(super) fn registered_run(&self, run_id: &RunId) -> Result<Arc<AiSubagentRun>, String> {
        self.runs
            .lock()
            .map_err(|_| "subagent run registry is poisoned".to_string())?
            .get(run_id)
            .cloned()
            .ok_or_else(|| format!("unknown or inactive delegated-agent run {run_id}"))
    }

    /// Running supervisors keep the exact startup profile snapshot. A mutable
    /// Lua reload must not change routing beneath queued children.
    pub fn ensure_compatible(&self, current: &AiConfig) -> Result<(), String> {
        if subagent_config_fingerprint(current) != self.config_fingerprint {
            return Err(
                "AI provider profiles changed after editor startup; restart Ovim before dispatching"
                    .into(),
            );
        }
        let catalog = self.catalog()?;
        if catalog.entries().next().is_none() {
            return Err("no configured provider profile supports delegated agents".into());
        }
        Ok(())
    }

    pub fn run(
        &self,
        store: Arc<LocalRunStore>,
        run_id: RunId,
        root_agent_id: AgentId,
        repository_id: RepositoryId,
        repository_root: PathBuf,
    ) -> Result<Arc<AiSubagentRun>, String> {
        let mut runs = self
            .runs
            .lock()
            .map_err(|_| "subagent run registry is poisoned".to_string())?;
        if let Some(run) = runs.get(&run_id) {
            if run.root_agent_id != root_agent_id
                || run.repository_id != repository_id
                || run.repository_root != repository_root
            {
                return Err("subagent run identity changed after initialization".into());
            }
            return Ok(run.clone());
        }

        let has_prior_child_history = store
            .events(&run_id)
            .map_err(|error| error.to_string())?
            .iter()
            .any(|event| {
                matches!(
                    &event.kind,
                    EventKind::AgentLifecycle(lifecycle) if lifecycle.dispatch_spec.is_some()
                )
            });
        store
            .layout()
            .ensure_run_directory(&run_id)
            .map_err(|error| error.to_string())?;
        let artifact_store = ArtifactStore::open(store.layout().artifact_directory(&run_id))
            .map_err(|error| error.to_string())?;
        let workspace_manager = AgentWorkspaceManager::new(artifact_store.clone());
        let sink: Arc<dyn RunEventSink> = store.clone();
        let approval_broker = Arc::new(
            AgentApprovalBroker::new(run_id.clone(), sink.clone())
                .map_err(|error| error.to_string())?,
        );
        let input_factory = Arc::new(SnapshotAgentLoopInputFactory::with_approval_broker(
            workspace_manager.clone(),
            self.provider.clone(),
            approval_broker.clone(),
        ));
        let tool_extension = Arc::new(EditorAgentToolExtension::new(
            self.startup_policy.clone(),
            self.catalog()?,
        ));
        input_factory.set_tool_extension(tool_extension.clone())?;
        let supervisor = if has_prior_child_history {
            AgentSupervisor::rehydrate(
                run_id.clone(),
                root_agent_id.clone(),
                sink,
                self.catalog()?,
                input_factory.clone(),
                supervisor_config(&self.startup_policy),
            )
        } else {
            AgentSupervisor::new(
                run_id.clone(),
                root_agent_id.clone(),
                sink,
                self.catalog()?,
                input_factory.clone(),
                supervisor_config(&self.startup_policy),
            )
        }
        .map_err(|error| error.to_string())?;
        let run_directory = store.layout().run_directory(&run_id);
        let run = Arc::new(AiSubagentRun {
            run_id: run_id.clone(),
            store,
            root_agent_id,
            repository_id,
            supervisor,
            approval_broker,
            artifact_store,
            workspace_manager,
            input_factory,
            manifest_registry: BaseManifestRegistry::new(run_directory.join("manifests")),
            delegation_registry: PreparedDelegationRegistry::new(run_directory.join("delegations")),
            repository_root,
        });
        tool_extension.attach(&run)?;
        if has_prior_child_history {
            run.restore_prepared_dispatches();
        }
        // Every fallible step must precede this insert: `reconfigure_if_idle`
        // refuses while `runs` is non-empty and nothing evicts entries, so
        // registering a run whose construction then fails would poison the
        // post-Lua config refresh for the rest of the session (OV-00319).
        let has_recovered_queued_children = has_prior_child_history
            && run
                .supervisor
                .dispatches()
                .map_err(|error| error.to_string())?
                .iter()
                .any(|record| record.state == crate::agent_runtime::DispatchState::Queued);
        runs.insert(run_id, run.clone());
        if has_recovered_queued_children {
            let supervisor = run.supervisor.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    if let Err(error) = supervisor.start_recovered().await {
                        crate::log_warn!(
                            "agent_runtime",
                            "could not restart durable queued children: {error}"
                        );
                    }
                });
            } else {
                crate::log_warn!(
                    "agent_runtime",
                    "durable queued children require an async runtime before restart"
                );
            }
        }
        Ok(run)
    }
}

impl AiSubagentRun {
    /// Publish manifest metadata before making the projection available to a
    /// queue runner. The content blobs were already fsynced by ArtifactStore.
    pub fn register_manifest(
        &self,
        manifest_id: ManifestId,
        manifest: BaseManifest,
        repository_start: &Path,
    ) -> Result<(), String> {
        if manifest.repository.repository_id != self.repository_id {
            return Err("captured manifest belongs to another repository".into());
        }
        self.manifest_registry
            .register(&manifest_id, &manifest)
            .map_err(|error| error.to_string())?;
        self.workspace_manager
            .register_read_only(manifest_id, manifest, repository_start)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub(super) fn register_prepared_delegation(
        &self,
        manifest_id: ManifestId,
        envelope: DelegationEnvelope,
        budget: AgentLoopBudget,
        symbols: Vec<SnapshotSymbol>,
        diagnostics: Vec<SnapshotDiagnostic>,
    ) -> Result<(), String> {
        let timeout_millis = u64::try_from(budget.timeout.as_millis())
            .map_err(|_| "delegated-agent timeout does not fit durable storage".to_string())?;
        let prepared = DurablePreparedDelegation {
            version: PREPARED_DELEGATION_VERSION,
            manifest_id: manifest_id.clone(),
            envelope: envelope.clone(),
            timeout_millis,
            max_provider_events: budget.max_provider_events,
            max_tool_calls: budget.max_tool_calls,
            symbols: symbols.clone(),
            diagnostics: diagnostics.clone(),
        };
        // Publish the complete restart contract before a scheduler identity can
        // be allocated. A crash may leave an unreferenced prepared record, but
        // can never leave a queued child whose context existed only in memory.
        self.delegation_registry
            .register(&manifest_id, &prepared)
            .map_err(|error| error.to_string())?;
        self.workspace_manager
            .register_snapshot_adapters(
                &manifest_id,
                Arc::new(CapturedSnapshotSymbolIndex::active_document(
                    manifest_id.clone(),
                    symbols,
                )),
                Arc::new(CapturedSnapshotDiagnostics::new(
                    manifest_id.clone(),
                    diagnostics,
                )),
            )
            .map_err(|error| error.to_string())?;
        self.input_factory
            .register_prepared(manifest_id, envelope, Some(budget))
    }

    fn restore_prepared_dispatches(&self) {
        let records = match self.supervisor.dispatches() {
            Ok(records) => records,
            Err(error) => {
                crate::log_warn!(
                    "agent_runtime",
                    "could not inspect recovered child dispatches: {error}"
                );
                return;
            }
        };
        for record in records {
            let WorkspaceStrategy::ReadOnlySnapshot {
                manifest_id: Some(manifest_id),
            } = &record.handle.workspace.strategy
            else {
                continue;
            };
            if let Err(error) = self.restore_prepared_dispatch(&record, manifest_id) {
                // A queued child with missing/corrupt context will be started
                // only far enough for the input factory to fail closed and
                // record a validated terminal handoff. Terminal history still
                // remains inspectable even when an old preview predates this
                // registry.
                crate::log_warn!(
                    "agent_runtime",
                    "could not restore delegation context for {}: {error}",
                    record.handle.agent_id
                );
            }
        }
    }

    fn restore_prepared_dispatch(
        &self,
        record: &crate::agent_runtime::AgentDispatchRecord,
        manifest_id: &ManifestId,
    ) -> Result<(), String> {
        let manifest = self
            .manifest_registry
            .load(manifest_id)
            .map_err(|error| error.to_string())?;
        if manifest.repository.repository_id != self.repository_id {
            return Err("captured manifest belongs to another repository".into());
        }
        let prepared = self
            .delegation_registry
            .load(manifest_id)
            .map_err(|error| error.to_string())?;
        if prepared.manifest_id != *manifest_id
            || prepared.envelope.task_name != record.task_name
            || (record.turn_generation == 0 && prepared.envelope.objective != record.objective)
        {
            return Err("prepared delegation disagrees with durable dispatch identity".into());
        }
        let identity = prepared
            .envelope
            .identity
            .as_deref()
            .ok_or_else(|| "prepared delegation has no durable identity".to_string())?;
        if identity.run_id != record.handle.run_id
            || identity.workspace_id != record.handle.workspace.workspace_id
            || identity.manifest_id != *manifest_id
            || record.parent_agent_id.as_ref() != Some(&identity.parent_agent_id)
        {
            return Err("prepared delegation changed run, parent, workspace, or manifest".into());
        }
        let budget = prepared.budget()?;
        self.workspace_manager
            .register_read_only(
                manifest_id.clone(),
                manifest,
                self.repository_root.as_path(),
            )
            .map_err(|error| error.to_string())?;
        self.workspace_manager
            .register_snapshot_adapters(
                manifest_id,
                Arc::new(CapturedSnapshotSymbolIndex::active_document(
                    manifest_id.clone(),
                    prepared.symbols,
                )),
                Arc::new(CapturedSnapshotDiagnostics::new(
                    manifest_id.clone(),
                    prepared.diagnostics,
                )),
            )
            .map_err(|error| error.to_string())?;
        self.input_factory
            .register_prepared(manifest_id.clone(), prepared.envelope, Some(budget))
    }

    #[cfg(test)]
    pub(super) fn manifest(&self, manifest_id: &ManifestId) -> Result<BaseManifest, String> {
        self.manifest_registry
            .load(manifest_id)
            .map_err(|error| error.to_string())
    }
}

pub(super) fn supervisor_config(policy: &DelegatedAgentPolicy) -> AgentSupervisorConfig {
    AgentSupervisorConfig {
        max_concurrent: policy.max_concurrent,
        max_queued: policy.max_queued,
        max_children_per_parent: policy.max_children_per_parent,
        max_total_per_run: policy.max_total_per_run,
        max_depth: policy.max_depth,
        child_budget: crate::agent_runtime::AgentLoopBudget {
            timeout: std::time::Duration::from_secs(policy.default_timeout_seconds),
            max_provider_events: policy.budgets.max_provider_events_per_agent,
            max_tool_calls: policy.budgets.max_tool_calls_per_agent,
        },
        root_max_provider_events: policy.budgets.max_total_provider_events,
        root_max_tool_calls: policy.budgets.max_total_tool_calls,
    }
}

fn subagent_config_fingerprint(config: &AiConfig) -> String {
    let mut digest = Sha256::new();
    digest.update(b"ovim-editor-subagents-v1\0");
    let mut profiles = config.profiles.values().collect::<Vec<_>>();
    profiles.sort_by(|left, right| left.name.cmp(&right.name));
    for profile in profiles {
        for value in [
            profile.name.as_str(),
            &profile.provider.to_string(),
            profile.model.as_str(),
            profile.base_url.as_deref().unwrap_or_default(),
            profile.reasoning_effort.as_deref().unwrap_or_default(),
        ] {
            digest.update(value.as_bytes());
            digest.update(b"\0");
        }
        for tool in &profile.tools {
            digest.update(tool.as_bytes());
            digest.update(b"\0");
        }
        digest.update([
            profile.scope.files as u8,
            u8::from(profile.scope.shell),
            u8::from(profile.scope.network),
        ]);
        // Detect credential-source changes without retaining them in service
        // diagnostics or exposing them to child context.
        for secret_source in [profile.api_key.as_deref(), profile.api_key_env.as_deref()] {
            if let Some(secret_source) = secret_source {
                digest.update(Sha256::digest(secret_source.as_bytes()));
            }
            digest.update(b"\0");
        }
    }
    format!("sha256:{:x}", digest.finalize())
}
