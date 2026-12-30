//! LSP (Language Server Protocol) client implementation
//!
//! This module provides LSP support for ovim, enabling IDE-like features such as:
//! - Diagnostics (errors and warnings)
//! - Go to definition
//! - Hover information
//! - Code completion
//! - Code actions
//! - Formatting
//!
//! # Architecture
//!
//! - `LspManager`: Central coordinator managing multiple language servers
//! - `LanguageServer`: Individual language server process management
//! - `protocol`: JSON-RPC message handling
//! - `types`: Type conversions and helpers

#[macro_use]
pub mod logger;
mod file_operations;
mod messages;
mod notifications;
pub mod position;
mod protocol;
mod recovery;
mod requests;
mod server;
mod supervisor;
mod trigger_chars;
mod types;
pub mod user_settings;
mod utils;
mod watchers;

pub use logger::{get_log_path, init_lsp_logging};
pub use position::{char_col_to_utf16, utf16_to_char_col};

pub use messages::{MessageRequest, MessageSeverity, ServerMessage};
pub use protocol::{JsonRpcMessage, RequestId};
pub use recovery::{ServerStatusReport, MAX_AUTO_RESTARTS};
pub use requests::{
    apply_completion_item_defaults, completion_outcome, CompletionOutcome, CompletionTrigger,
};
pub use server::{LanguageServer, LanguageServerHealth, LspServerError};
pub use supervisor::{RestartPolicy, TaskSupervisor};
pub use trigger_chars::fallback_completion_trigger_characters;
pub(crate) use types::diagnostic_range_is_valid;
pub use types::{
    diagnostic_char_range, diagnostic_covers_line, diagnostic_underline_range, uri_from_file_path,
    uri_to_file_path, LspPosition, LspRange,
};
pub use utils::compute_simple_diff;
pub use watchers::{WatchedChange, WatchedFileEvent};

use anyhow::Result;
use dashmap::DashMap;
use lsp_types::{Diagnostic, Uri};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;

#[derive(Clone, Debug, Default)]
struct StoredDiagnostics {
    version: Option<i32>,
    // Local document version when an unversioned publication was accepted.
    observed_version: i32,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Default)]
struct DocumentDiagnostics {
    by_server: HashMap<String, StoredDiagnostics>,
    // Merged diagnostics share the same lock as the publications they describe.
    merged: Option<Vec<Diagnostic>>,
}

#[derive(Clone, Debug, Default)]
struct ServerDocument {
    version: Option<i32>,
    text: Option<Arc<str>>,
}

#[derive(Clone, Debug)]
struct DeferredDiagnostics {
    diagnostics: Vec<Diagnostic>,
    document_version: i32,
    last_edit: Instant,
    apply_after: Instant,
}

/// Maximum document size in bytes (10MB)
/// Protects against OOM when opening/syncing large files
const MAX_DOCUMENT_SIZE: usize = 10 * 1024 * 1024;

/// Unversioned diagnostics can arrive out-of-date during rapid edits/saves.
/// Keep them suppressed briefly after local edits until LSP has a chance to
/// compute diagnostics for the latest content.
const UNVERSIONED_DIAGNOSTICS_SETTLE_MS: u64 = 150;

/// A server-initiated `workspace/applyEdit` waiting for the editor. The
/// server's request is answered only once the editor has decided the outcome.
pub struct PendingWorkspaceEdit {
    edit: lsp_types::WorkspaceEdit,
    reply: tokio::sync::oneshot::Sender<lsp_types::ApplyWorkspaceEditResponse>,
}

impl PendingWorkspaceEdit {
    /// Applies the edit with `apply` and sends its outcome back to the server.
    pub fn resolve(
        self,
        apply: impl FnOnce(lsp_types::WorkspaceEdit) -> lsp_types::ApplyWorkspaceEditResponse,
    ) {
        let response = apply(self.edit);
        let _ = self.reply.send(response);
    }
}

/// Debounce duration for textDocument/didChange notifications (milliseconds)
/// Coalesces rapid changes to reduce LSP traffic by ~1000x
/// Reduced to 150ms for faster diagnostics feedback (was 300ms)
const CHANGE_DEBOUNCE_MS: u64 = 150;

/// Diagnostics of one document as the editor should show them.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayDiagnostics {
    pub doc_version: i32,
    pub last_sent: i32,
    pub diagnostics: Vec<Diagnostic>,
    /// Safe to apply to this version. An explicit clear has no positions
    /// and remains valid across edits until a server publishes again.
    pub current: bool,
}

/// (server_id, method, subject): which notifications supersede one another.
type OverflowKey = (String, String, String);

/// Notification message from a language server
#[derive(Clone)]
pub struct LspNotification {
    /// The server_id that sent this notification.
    /// For primary servers this equals the language_id (e.g., "rust").
    /// For companion servers this is "language_id:companion_id" (e.g., "typescript:tailwindcss").
    pub server_id: String,
    pub message: JsonRpcMessage,
}

/// Information about an active LSP server for introspection
#[derive(Clone, Debug, serde::Serialize)]
pub struct LspServerInfo {
    pub language: String,
    pub command: String,
    pub state: String,
    pub pending_requests: usize,
    pub has_capabilities: bool,
}

/// A coalesced didChange payload waiting for the debounce timer.
pub(crate) struct PendingChange {
    /// Full text of the pending change
    pub(crate) text: Arc<str>,

    /// LSP document version assigned when the change was received.
    /// Bumped immediately in `did_change()` so stale diagnostics can be
    /// rejected before the debounce timer fires.  Used by flush instead of
    /// re-incrementing.
    pub(crate) version: i32,
}

/// Debouncer for textDocument/didChange notifications.
/// Coalesces rapid changes to reduce LSP traffic.
///
/// One entry lives in `change_debouncers` per open document for the whole
/// didOpen..didClose lifetime. Flushing takes the pending payload under the
/// mutex but NEVER removes the map entry — the old remove-on-flush scheme
/// raced `did_change()` (which had already cloned the Arc out of the map)
/// and orphaned freshly queued edits in a debouncer whose timer flushed
/// nothing (OV-00326).
pub(crate) struct ChangeDebouncer {
    /// Language ID (e.g., "rust", "python")
    language_id: String,

    /// The coalesced change waiting to be flushed, if any.
    pending: Option<PendingChange>,

    /// Timer handle for the debounce delay
    timer_handle: Option<JoinHandle<()>>,

    /// Consecutive delivery retries for the current pending payload.
    /// Fresh editor input resets this so normal edits keep the short debounce.
    retry_attempts: u8,
}

impl ChangeDebouncer {
    fn new(language_id: String) -> Self {
        Self {
            language_id,
            pending: None,
            timer_handle: None,
            retry_attempts: 0,
        }
    }

    /// Cancels the pending timer if any
    fn cancel_timer(&mut self) {
        if let Some(handle) = self.timer_handle.take() {
            handle.abort();
        }
    }
}

impl Drop for ChangeDebouncer {
    fn drop(&mut self) {
        self.cancel_timer();
    }
}

/// Central LSP manager coordinating all language servers
pub struct LspManager {
    /// Active language servers (one per language)
    /// Using DashMap for lock-free concurrent access
    servers: DashMap<String, LanguageServer>,

    /// Diagnostic publications and their merged cache for each file URI.
    diagnostics: Mutex<HashMap<Uri, DocumentDiagnostics>>,

    /// Document versions for change tracking (bumped immediately in did_change)
    document_versions: Mutex<HashMap<Uri, i32>>,

    /// Last version that was actually *sent* to the server via didChange.
    /// Used to detect when unversioned diagnostics are stale: if
    /// `last_sent < document_versions[uri]`, there are unsent edits and any
    /// unversioned diagnostics must have been computed against old content.
    last_sent_versions: Mutex<HashMap<Uri, i32>>,

    /// Last local edit time per document (for unversioned diagnostics staleness).
    /// If an unversioned publishDiagnostics arrives right after this timestamp,
    /// it may refer to pre-change content and should be ignored.
    last_local_edit: Mutex<HashMap<Uri, Instant>>,

    /// Latest unversioned diagnostics received during the post-edit settle window.
    /// These are deferred rather than discarded so an empty publication can still
    /// clear diagnostics from the previous document version.
    deferred_diagnostics: Mutex<HashMap<(Uri, String), DeferredDiagnostics>>,

    /// Swapped out as one batch so overflow cannot overtake newer messages.
    notifications: Mutex<notifications::NotificationBatch>,
    dropped_notifications: AtomicU64,

    /// Pending changes being debounced per document
    /// Coalesces rapid changes to reduce LSP traffic by ~1000x
    change_debouncers: DashMap<Uri, Arc<Mutex<ChangeDebouncer>>>,

    /// Per-document flush serialization. Held across the actual didChange
    /// sends so two flushes for the same URI can never interleave and
    /// deliver versions out of order. Never held while queueing changes,
    /// so `did_change()` (called from the editor tick) never blocks on a
    /// slow server.
    flush_gates: DashMap<Uri, Arc<Mutex<()>>>,

    /// Open documents keyed by (server_id, uri). The recorded text is the
    /// last snapshot queued to that server and the baseline for incremental
    /// diffs. Unknown text requires a full update. The version is absent
    /// while a didOpen is being queued.
    server_documents: DashMap<(String, Uri), ServerDocument>,

    /// Channel for debounce flush requests (URI to flush)
    flush_tx: mpsc::Sender<Uri>,
    flush_rx: Mutex<Option<mpsc::Receiver<Uri>>>,

    /// Flag indicating diagnostics have changed and cache needs update
    diagnostics_changed: AtomicBool,

    /// Set when a server sent `workspace/codeLens/refresh`.
    code_lens_refresh: AtomicBool,

    /// Current progress messages keyed by server and LSP progress token.
    /// A server may run multiple operations concurrently, so server identity
    /// alone is not sufficient to track their independent lifetimes.
    current_progress: Mutex<HashMap<(String, lsp_types::ProgressToken), String>>,

    /// Channel for workspace edits that need to be applied by the Editor
    /// These come from server-initiated workspace/applyEdit requests
    workspace_edit_tx: mpsc::Sender<PendingWorkspaceEdit>,
    workspace_edit_rx: Mutex<mpsc::Receiver<PendingWorkspaceEdit>>,

    /// Serializes startup and registry publication; cancellation releases the gate.
    startup_gates: DashMap<String, Arc<Mutex<()>>>,

    /// Handles to notification listener tasks (for cleanup on server stop)
    listener_handles: DashMap<String, tokio::task::JoinHandle<()>>,

    /// Reverse index: language_id → server_ids serving that language.
    /// Maintained by start_server/start_companion_server/stop_server.
    /// Avoids O(n) DashMap scan in servers_for_language().
    language_server_index: DashMap<String, Vec<String>>,

    /// Maps server_id → root_path for root-based dedup
    server_roots: DashMap<String, std::path::PathBuf>,

    /// Servers whose root is only the directory of the file that started
    /// them, because no project marker was found. Such a root says nothing
    /// about where the project is, so it is never watched for file changes.
    fallback_root_servers: dashmap::DashSet<String>,

    /// How each live server was launched, for crash recovery.
    server_specs: DashMap<String, recovery::ServerSpec>,

    /// Dynamically registered `workspace/didChangeWatchedFiles` watchers.
    file_watch_registrations: DashMap<String, Vec<watchers::WatcherRegistration>>,

    /// Restart bookkeeping per server id (see `recovery`).
    restart_states: DashMap<String, recovery::RestartState>,

    /// `window/showMessage` / `showMessageRequest` waiting for the editor.
    server_messages: std::sync::Mutex<Vec<messages::ServerMessage>>,

    /// Crash/restart announcements waiting for the editor's status line.
    lifecycle_events: std::sync::Mutex<Vec<String>>,

    /// First crash-restart delay in milliseconds.
    restart_base_backoff_ms: AtomicU64,
}

/// Builds a composite server ID for companion LSP servers.
/// Primary servers use just `language_id`, companion servers use `language_id:companion_id`.
pub fn companion_server_id(language_id: &str, companion_id: &str) -> String {
    format!("{}:{}", language_id, companion_id)
}

/// Builds a composite server ID for root-scoped LSP servers.
/// First server for a language uses bare `language_id`; subsequent ones with different
/// roots use `language_id@<8-char hash of root>`.
fn root_server_id(language: &str, root_path: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root_path.hash(&mut hasher);
    format!("{}@{:08x}", language, hasher.finish() as u32)
}

impl LspManager {
    /// Creates a new LSP manager
    pub fn new() -> Self {
        let (flush_tx, flush_rx) = mpsc::channel(100);
        let (workspace_edit_tx, workspace_edit_rx) = mpsc::channel(100);
        Self {
            servers: DashMap::new(),
            diagnostics: Mutex::new(HashMap::new()),
            document_versions: Mutex::new(HashMap::new()),
            last_sent_versions: Mutex::new(HashMap::new()),
            last_local_edit: Mutex::new(HashMap::new()),
            deferred_diagnostics: Mutex::new(HashMap::new()),
            notifications: Mutex::default(),
            dropped_notifications: AtomicU64::new(0),
            change_debouncers: DashMap::new(),
            flush_gates: DashMap::new(),
            server_documents: DashMap::new(),
            flush_tx,
            flush_rx: Mutex::new(Some(flush_rx)),
            diagnostics_changed: AtomicBool::new(false),
            code_lens_refresh: AtomicBool::new(false),
            current_progress: Mutex::new(HashMap::new()),
            workspace_edit_tx,
            workspace_edit_rx: Mutex::new(workspace_edit_rx),
            startup_gates: DashMap::new(),
            listener_handles: DashMap::new(),
            language_server_index: DashMap::new(),
            server_roots: DashMap::new(),
            fallback_root_servers: dashmap::DashSet::new(),
            server_specs: DashMap::new(),
            restart_states: DashMap::new(),
            file_watch_registrations: DashMap::new(),
            server_messages: std::sync::Mutex::new(Vec::new()),
            lifecycle_events: std::sync::Mutex::new(Vec::new()),
            restart_base_backoff_ms: AtomicU64::new(500),
        }
    }

    /// True once after a server asked for code lenses to be re-requested
    /// (`workspace/codeLens/refresh`).
    pub fn take_code_lens_refresh(&self) -> bool {
        self.code_lens_refresh.swap(false, Ordering::SeqCst)
    }

    /// Checks if diagnostics have changed and resets the flag
    pub fn diagnostics_changed(&self) -> bool {
        self.diagnostics_changed.swap(false, Ordering::SeqCst)
    }

    /// Notifications discarded during bursts that exceeded the queue limit.
    pub fn get_dropped_notification_count(&self) -> u64 {
        self.dropped_notifications.load(Ordering::Relaxed)
    }

    /// Gets current progress message (non-blocking)
    pub fn get_progress_message(&self) -> Option<String> {
        if let Ok(progress) = self.current_progress.try_lock() {
            if !progress.is_empty() {
                // Return the first progress message (usually only one active)
                progress.values().next().cloned()
            } else {
                None
            }
        } else {
            None
        }
    }

    /// Starts a language server for the given language and root path.
    /// Returns the server_id used (may be `language` or `language@<hash>` if
    /// a server already exists for the same language with a different root).
    pub async fn start_server(
        &self,
        language: &str,
        command: &str,
        args: Vec<String>,
        root_path: &Path,
    ) -> Result<String> {
        lsp_debug!(
            "LspManager",
            "start_server called for language={} root={}",
            language,
            root_path.display()
        );

        // Serialize registry decisions for this language. A concurrent caller
        // must wait for readiness, not receive the id of a pending startup.
        // Dropping a cancelled startup releases the permit automatically.
        let gate = self
            .startup_gates
            .entry(language.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _startup_permit = gate.lock().await;

        // Check existing servers for this language — if any shares the same root, reuse it
        let existing_ids = self.servers_for_language(language);
        for sid in &existing_ids {
            if let Some(existing_root) = self.server_roots.get(sid.as_str()) {
                if existing_root.value() == root_path {
                    lsp_debug!(
                        "LspManager",
                        "Server {} already running for root {}",
                        sid,
                        root_path.display()
                    );
                    return Ok(sid.clone());
                }
            }
        }

        // Determine server_id: bare language for the first server, composite for subsequent roots
        let server_id = if existing_ids.is_empty() {
            language.to_string()
        } else {
            root_server_id(language, root_path)
        };

        // Already running with this exact id (e.g., race between two buffers with same root)
        if self.servers.contains_key(&server_id) {
            lsp_debug!("LspManager", "Server already running: {}", server_id);
            return Ok(server_id);
        }

        let root_uri =
            uri_from_file_path(root_path).ok_or_else(|| anyhow::anyhow!("Invalid root path"))?;
        let spawn_args = args.clone();
        let server = LanguageServer::spawn_initialized(language, command, args, root_uri).await?;

        // Insert into servers map
        if let Some(mut existing) = self.servers.insert(server_id.clone(), server) {
            // The fresh process has no documents open — drop baselines
            // recorded for the replaced instance (OV-00326).
            self.server_documents
                .retain(|(sid, _), _| sid != &server_id);
            if let Err(e) = existing.shutdown().await {
                lsp_warn!(
                    "LspManager",
                    "Failed to shut down redundant server for {}: {}",
                    server_id,
                    e
                );
            }
        }

        // Track root path for this server
        self.server_roots
            .insert(server_id.clone(), root_path.to_path_buf());
        self.record_server_spec(
            &server_id,
            recovery::ServerSpec {
                language: language.to_string(),
                command: command.to_string(),
                args: spawn_args,
                root: root_path.to_path_buf(),
                companion: false,
            },
        );

        // Update reverse index (deduplicate for restart safety)
        let mut ids = self
            .language_server_index
            .entry(language.to_string())
            .or_default();
        if !ids.contains(&server_id) {
            ids.push(server_id.clone());
        }

        Ok(server_id)
    }

    /// Starts a companion language server with an explicit server_id
    /// The server_id should be built with `companion_server_id(language_id, companion_id)`
    pub async fn start_companion_server(
        &self,
        server_id: &str,
        command: &str,
        args: Vec<String>,
        root_path: &Path,
    ) -> Result<()> {
        lsp_debug!(
            "LspManager",
            "start_companion_server called for server_id={}",
            server_id
        );
        let gate = self
            .startup_gates
            .entry(server_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _startup_permit = gate.lock().await;

        // Check if already running
        if self.servers.contains_key(server_id) {
            lsp_debug!(
                "LspManager",
                "Companion server already running for {}",
                server_id
            );
            return Ok(());
        }

        let language = server_id.split(':').next().unwrap_or(server_id);
        let root_uri =
            uri_from_file_path(root_path).ok_or_else(|| anyhow::anyhow!("Invalid root path"))?;
        let spawn_args = args.clone();
        let server = LanguageServer::spawn_initialized(language, command, args, root_uri).await?;

        if let Some(mut existing) = self.servers.insert(server_id.to_string(), server) {
            // Fresh process, no documents open — drop stale baselines
            // recorded for the replaced instance (OV-00326).
            self.server_documents.retain(|(sid, _), _| sid != server_id);
            if let Err(e) = existing.shutdown().await {
                lsp_warn!(
                    "LspManager",
                    "Failed to shut down redundant companion server for {}: {}",
                    server_id,
                    e
                );
            }
        }

        // Track root path for this companion server
        self.server_roots
            .insert(server_id.to_string(), root_path.to_path_buf());
        self.record_server_spec(
            server_id,
            recovery::ServerSpec {
                language: language.to_string(),
                command: command.to_string(),
                args: spawn_args,
                root: root_path.to_path_buf(),
                companion: true,
            },
        );

        // Update reverse index (deduplicate for restart safety)
        let mut ids = self
            .language_server_index
            .entry(language.to_string())
            .or_default();
        if !ids.contains(&server_id.to_string()) {
            ids.push(server_id.to_string());
        }

        Ok(())
    }

    /// Returns all server_ids that serve the given language_id.
    /// This includes the primary server (key == language_id) and any
    /// companion servers (key starts with "language_id:").
    /// O(1) lookup via reverse index maintained by start/stop.
    pub fn servers_for_language(&self, language_id: &str) -> Vec<String> {
        self.language_server_index
            .get(language_id)
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    /// Returns the server_ids that should handle a specific document.
    ///
    /// When multiple roots exist for the same language, choose the deepest
    /// matching root and include all servers (primary + companions) registered
    /// for that exact root.
    pub fn servers_for_document(&self, language_id: &str, file_path: &Path) -> Vec<String> {
        let server_ids = self.servers_for_language(language_id);
        if server_ids.is_empty() {
            return Vec::new();
        }

        let mut best_root: Option<(usize, PathBuf)> = None;
        let mut rootless_ids = Vec::new();

        for sid in &server_ids {
            match self.server_roots.get(sid.as_str()) {
                Some(root) if file_path.starts_with(root.value()) => {
                    let depth = root.value().components().count();
                    let root_path = root.value().clone();
                    if best_root
                        .as_ref()
                        .is_none_or(|(best_depth, _)| depth > *best_depth)
                    {
                        best_root = Some((depth, root_path));
                    }
                }
                Some(_) => {}
                None => rootless_ids.push(sid.clone()),
            }
        }

        if let Some((_, selected_root)) = best_root {
            return server_ids
                .into_iter()
                .filter(|sid| {
                    self.server_roots
                        .get(sid.as_str())
                        .is_some_and(|root| root.value() == &selected_root)
                })
                .collect();
        }

        if !rootless_ids.is_empty() {
            return rootless_ids;
        }

        Vec::new()
    }

    /// Forgets the document versions the stored diagnostics of `uri` were
    /// published for. They belong to a document session that is over: the
    /// next session counts versions from 1 again, and a publication for its
    /// version 1 would otherwise be discarded as older than the stored one.
    /// The diagnostics themselves stay (the Problems view lists closed files).
    pub(super) async fn forget_diagnostic_versions(&self, uri: &Uri) {
        let mut diagnostics = self.diagnostics.lock().await;
        for stored in diagnostics
            .get_mut(uri)
            .into_iter()
            .flat_map(|document| document.by_server.values_mut())
        {
            stored.version = None;
            stored.observed_version = 0;
        }
    }

    /// Whether some server of the document's group has not been sent
    /// `didOpen` for it: a companion that started after the primary opened
    /// the document, or a server that restarted.
    pub fn document_needs_open(&self, language_id: &str, uri: &Uri) -> bool {
        self.servers_for_document_uri(language_id, uri)
            .into_iter()
            .any(|server_id| {
                !self
                    .server_documents
                    .contains_key(&(server_id, uri.clone()))
            })
    }

    /// Convenience wrapper for URI-based document routing.
    pub fn servers_for_document_uri(&self, language_id: &str, uri: &Uri) -> Vec<String> {
        uri_to_file_path(uri)
            .map(|path| self.servers_for_document(language_id, &path))
            .unwrap_or_default()
    }

    /// A handle to the server registered as `server_id`. The handle is a
    /// clone, so no `DashMap` guard is held while a request is awaited.
    fn server_handle(&self, server_id: &str) -> Option<LanguageServer> {
        self.servers
            .get(server_id)
            .map(|entry| entry.value().clone())
    }

    /// The primary server (never a companion) that owns `uri`: the one
    /// started for the deepest project root containing the document. A
    /// document outside every root goes to the language's server only when
    /// there is exactly one; with several roots it has no owner, and guessing
    /// would put the request on a server that never opened the document.
    pub(crate) fn server_for_document(
        &self,
        uri: &Uri,
        language_id: &str,
    ) -> Result<LanguageServer> {
        let server_id = self.server_id_for_document(uri, language_id)?;
        self.server_handle(&server_id)
            .ok_or_else(|| anyhow::anyhow!("No server for language: {}", language_id))
    }

    /// The id of the server [`Self::server_for_document`] picks.
    pub(crate) fn server_id_for_document(&self, uri: &Uri, language_id: &str) -> Result<String> {
        let is_primary = |server_id: &String| !server_id.contains(':');
        let owner = self
            .servers_for_document_uri(language_id, uri)
            .into_iter()
            .find(is_primary);
        let server_id = match owner {
            Some(server_id) => Some(server_id),
            None => {
                let primaries: Vec<String> = self
                    .servers_for_language(language_id)
                    .into_iter()
                    .filter(is_primary)
                    .collect();
                match primaries.as_slice() {
                    [] => Some(language_id.to_string()),
                    [only] => Some(only.clone()),
                    _ => None,
                }
            }
        };
        server_id
            .filter(|server_id| self.servers.contains_key(server_id.as_str()))
            .ok_or_else(|| anyhow::anyhow!("No server for language: {}", language_id))
    }

    /// Whether any of `server_ids` can answer `completionItem/resolve`.
    pub async fn any_supports_completion_resolve(&self, server_ids: &[String]) -> bool {
        for sid in server_ids {
            if let Some(server) = self.servers.get(sid.as_str()).map(|e| e.value().clone()) {
                if server.supports_completion_resolve().await {
                    return true;
                }
            }
        }
        false
    }

    pub async fn completion_trigger_characters_for_servers(
        &self,
        server_ids: &[String],
    ) -> Vec<char> {
        use std::collections::HashSet;
        let mut set: HashSet<char> = HashSet::new();
        for sid in server_ids {
            if let Some(server) = self.servers.get(sid.as_str()).map(|e| e.value().clone()) {
                for ch in server.completion_trigger_characters().await {
                    set.insert(ch);
                }
            }
        }
        set.into_iter().collect()
    }

    /// Stops a language server
    pub async fn stop_server(&self, language: &str) -> Result<()> {
        // Abort notification listener for this server
        if let Some((_, handle)) = self.listener_handles.remove(language) {
            handle.abort();
        }

        // A deliberate stop must not be "recovered" by the supervisor.
        self.server_specs.remove(language);
        self.restart_states.remove(language);

        let shutdown_result = match self.servers.remove(language) {
            Some((_, mut server)) => server.shutdown().await,
            None => Ok(()),
        };

        // The server process is gone: forget its document baselines,
        // diagnostics and version claims so a replacement server gets fresh
        // didOpen notifications (OV-00326). Documents still held by another
        // server (companions) keep their claim.
        self.forget_server_documents(language).await;

        // Clean up root tracking
        self.server_roots.remove(language);
        self.fallback_root_servers.remove(language);

        // Update reverse index: remove this server_id from its language entry
        // For root-scoped servers like "typescript@abcd1234", extract base language
        let language_id = language.split([':', '@']).next().unwrap_or(language);
        if let Some(mut entry) = self.language_server_index.get_mut(language_id) {
            entry.retain(|s| s != language);
            if entry.is_empty() {
                drop(entry);
                self.language_server_index.remove(language_id);
            }
        }

        shutdown_result
    }

    /// Merges diagnostics from all servers for a URI, deduplicating by range+message
    fn merge_diagnostics(server_map: &HashMap<String, StoredDiagnostics>) -> Vec<Diagnostic> {
        Self::merge_diagnostic_sets(server_map.values())
    }

    fn merge_diagnostic_sets<'a>(
        sets: impl Iterator<Item = &'a StoredDiagnostics>,
    ) -> Vec<Diagnostic> {
        use std::collections::HashSet;
        let mut seen = HashSet::new();
        let mut merged = Vec::new();
        for stored in sets {
            for diag in &stored.diagnostics {
                // Deduplicate by (range, message) — different servers may report the same issue
                let key = (
                    diag.range.start.line,
                    diag.range.start.character,
                    diag.range.end.line,
                    diag.range.end.character,
                    diag.message.clone(),
                );
                if seen.insert(key) {
                    merged.push(diag.clone());
                }
            }
        }
        merged
    }

    /// Gets diagnostics for a file (merged from all servers, cached)
    pub async fn get_diagnostics(&self, uri: &Uri) -> Vec<Diagnostic> {
        let mut diagnostics = self.diagnostics.lock().await;
        let Some(document) = diagnostics.get_mut(uri) else {
            return Vec::new();
        };
        document
            .merged
            .get_or_insert_with(|| Self::merge_diagnostics(&document.by_server))
            .clone()
    }

    /// Snapshot diagnostics whose positions belong to the current document.
    /// Previously accepted publications may remain cached after didChange;
    /// they must never be anchored against the newer buffer's text.
    pub async fn current_diagnostic_snapshot(&self, uri: &Uri) -> (i32, i32, Vec<Diagnostic>) {
        let snapshot = self.display_diagnostic_snapshot(uri).await;
        let diagnostics = if snapshot.current {
            snapshot.diagnostics
        } else {
            Vec::new()
        };
        (snapshot.doc_version, snapshot.last_sent, diagnostics)
    }

    /// The diagnostics to show for `uri`. After an edit no server has
    /// republished yet (a server that publishes on save does so only then),
    /// the newest publications are all there is: they are returned as they
    /// are, flagged `current: false`, so the editor can keep what it already
    /// shows (projected through the edits) instead of blanking the file.
    pub async fn display_diagnostic_snapshot(&self, uri: &Uri) -> DisplayDiagnostics {
        let versions = self.document_versions.lock().await;
        let current = versions.get(uri).copied().unwrap_or(0);
        let sent = self.last_sent_versions.lock().await;
        let last_sent = sent.get(uri).copied().unwrap_or(0);
        let diagnostics = self.diagnostics.lock().await;
        let stored = diagnostics.get(uri).map(|document| &document.by_server);
        let is_current = |stored: &&StoredDiagnostics| {
            stored.version.unwrap_or(stored.observed_version) == current
        };
        // A one-shot clear can reach the cache just before another edit.
        // If every server retracted its diagnostics there is nothing left
        // for the editor to project through subsequent edits.
        let has_current = stored.is_none_or(|sets| {
            sets.values().all(|set| set.diagnostics.is_empty())
                || sets.values().any(|set| is_current(&set))
        });
        let merged = match stored {
            None => Vec::new(),
            Some(_) if last_sent < current => Vec::new(),
            Some(sets) if has_current => {
                Self::merge_diagnostic_sets(sets.values().filter(is_current))
            }
            Some(sets) => Self::merge_diagnostic_sets(sets.values()),
        };
        DisplayDiagnostics {
            doc_version: current,
            last_sent,
            diagnostics: merged,
            current: has_current && last_sent >= current,
        }
    }

    /// Gets diagnostics for a specific line in a file (merged from all servers, cached)
    pub async fn get_diagnostics_for_line(&self, uri: &Uri, line: u32) -> Vec<Diagnostic> {
        self.get_diagnostics(uri)
            .await
            .into_iter()
            .filter(|d| diagnostic_covers_line(d, line as usize))
            .collect()
    }

    /// Counts diagnostics by severity (merged from all servers, cached)
    pub async fn count_diagnostics(&self, uri: &Uri) -> (usize, usize, usize, usize) {
        let merged = self.get_diagnostics(uri).await;
        let mut errors = 0;
        let mut warnings = 0;
        let mut info = 0;
        let mut hints = 0;

        for diag in &merged {
            match diag.severity {
                Some(lsp_types::DiagnosticSeverity::ERROR) => errors += 1,
                Some(lsp_types::DiagnosticSeverity::WARNING) => warnings += 1,
                Some(lsp_types::DiagnosticSeverity::INFORMATION) => info += 1,
                Some(lsp_types::DiagnosticSeverity::HINT) => hints += 1,
                None => warnings += 1, // Default to warning if no severity
                _ => {}
            }
        }

        (errors, warnings, info, hints)
    }

    /// Gets merged diagnostics and the LSP document versions they were
    /// published for across all tracked URIs. An empty version list means all
    /// contributing servers published unversioned diagnostics.
    pub async fn list_all_diagnostics(&self) -> Vec<(Uri, Vec<Diagnostic>, Vec<i32>)> {
        let diagnostics = self.diagnostics.lock().await;
        let mut out = Vec::new();
        for (uri, document) in diagnostics.iter() {
            let server_map = &document.by_server;
            let merged = Self::merge_diagnostics(server_map);
            if !merged.is_empty() {
                let mut versions = server_map
                    .values()
                    .filter_map(|stored| stored.version)
                    .collect::<Vec<_>>();
                versions.sort_unstable();
                versions.dedup();
                out.push((uri.clone(), merged, versions));
            }
        }
        out.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        out
    }

    /// Sets diagnostics for a file from a specific server
    /// (called when receiving publishDiagnostics)
    pub async fn set_diagnostics(
        &self,
        uri: Uri,
        server_id: &str,
        diagnostics: Vec<Diagnostic>,
        version: Option<i32>,
    ) {
        crate::lsp_debug!(
            "DIAGNOSTICS",
            "set_diagnostics: uri={} server={} count={} version={:?}",
            uri.as_str(),
            server_id,
            diagnostics.len(),
            version
        );
        crate::metrics::LSP_DIAGNOSTICS_TOTAL.inc();

        // Keep malformed ranges out of caches, counts and code-action context.
        let diagnostics: Vec<_> = diagnostics
            .into_iter()
            .filter(|d| diagnostic_range_is_valid(&d.range))
            .collect();

        // Serialize publication and deferred replay for the same revision.
        let versions = self.document_versions.lock().await;
        let current = versions.get(&uri).copied().unwrap_or(0);
        if let Some(version) = version {
            if version < current {
                // A late clear can still retract an earlier error, but must
                // leave newer publications (including pending ones) alone.
                if diagnostics.is_empty() {
                    self.store_diagnostics(&uri, server_id, diagnostics, Some(version), current)
                        .await;
                }
                return;
            }
        } else if current > 0 {
            let sent = self.get_last_sent_version(&uri).await;
            if sent < current && !diagnostics.is_empty() {
                // The server cannot know the positions in the unsent text.
                return;
            }

            // Some servers publish an empty list only once. Keep that
            // retraction even when the user has already typed another edit.
            let now = Instant::now();
            let last_edit = self.last_local_edit.lock().await.get(&uri).copied();
            let settle = Duration::from_millis(UNVERSIONED_DIAGNOSTICS_SETTLE_MS);
            let apply_after = if sent < current {
                Some(now + settle)
            } else {
                last_edit.map(|edit| edit + settle).filter(|at| *at > now)
            };
            if let Some(apply_after) = apply_after {
                self.deferred_diagnostics.lock().await.insert(
                    (uri, server_id.to_string()),
                    DeferredDiagnostics {
                        diagnostics,
                        document_version: current,
                        last_edit: last_edit.unwrap_or(now),
                        apply_after,
                    },
                );
                return;
            }
        }

        if self
            .store_diagnostics(&uri, server_id, diagnostics, version, current)
            .await
        {
            self.deferred_diagnostics
                .lock()
                .await
                .remove(&(uri, server_id.to_string()));
        }
    }

    async fn store_diagnostics(
        &self,
        uri: &Uri,
        server_id: &str,
        diagnostics: Vec<Diagnostic>,
        version: Option<i32>,
        observed_version: i32,
    ) -> bool {
        let mut diags = self.diagnostics.lock().await;
        let document = diags.entry(uri.clone()).or_default();

        if let Some(diag_version) = version {
            if let Some(stored) = document.by_server.get(server_id) {
                let existing = stored.version.unwrap_or(stored.observed_version);
                if diag_version < existing {
                    crate::lsp_debug!(
                        "DIAGNOSTICS",
                        "Ignoring out-of-order diagnostics: server={} diag_version={} existing_version={}",
                        server_id,
                        diag_version,
                        existing
                    );
                    return false;
                }
            }
        }

        document.by_server.insert(
            server_id.to_string(),
            StoredDiagnostics {
                version,
                observed_version,
                diagnostics,
            },
        );
        document.merged = None;
        self.diagnostics_changed.store(true, Ordering::SeqCst);
        true
    }

    /// Apply unversioned diagnostics held during the post-edit settle window.
    ///
    /// Non-empty publications carry positions tied to one revision. A clear
    /// retracts the server's previous publication even across further edits,
    /// since some servers publish an empty set only on a non-empty to empty
    /// transition.
    pub async fn apply_deferred_diagnostics(&self) {
        if self.deferred_diagnostics.lock().await.is_empty() {
            return;
        }
        let now = Instant::now();
        let versions = self.document_versions.lock().await;
        let sent = self.last_sent_versions.lock().await;
        let local_edits = self.last_local_edit.lock().await;
        let mut pending = self.deferred_diagnostics.lock().await;
        let ready_keys: Vec<_> = pending
            .iter()
            .filter(|((uri, _), value)| {
                value.apply_after <= now && sent.get(uri) >= versions.get(uri)
            })
            .map(|(key, _)| key.clone())
            .collect();

        for key in ready_keys {
            let Some(deferred) = pending.remove(&key) else {
                continue;
            };
            let (uri, server_id) = key;
            let Some(&current_version) = versions.get(&uri) else {
                continue;
            };
            if !deferred.diagnostics.is_empty()
                && (current_version != deferred.document_version
                    || local_edits.get(&uri) != Some(&deferred.last_edit))
            {
                continue;
            }

            self.store_diagnostics(
                &uri,
                &server_id,
                deferred.diagnostics,
                None,
                current_version,
            )
            .await;
        }
    }

    /// Gets health information for all language servers
    pub async fn health_check(&self) -> Vec<LanguageServerHealth> {
        // Collect servers while holding lock (minimal duration)
        // to avoid holding DashMap lock during async health_check() calls
        let servers: Vec<_> = self.servers.iter().map(|r| r.value().clone()).collect();

        // Lock is released after collection; now iterate without contention
        let mut health_infos = Vec::new();
        for server in servers {
            health_infos.push(server.health_check().await);
        }

        health_infos
    }

    /// Get list of active server language IDs (sync, for command execution)
    pub fn active_server_languages(&self) -> Vec<String> {
        self.servers.iter().map(|r| r.key().clone()).collect()
    }

    /// Get command for a language server (sync)
    pub fn server_command(&self, language: &str) -> Option<String> {
        self.servers.get(language).map(|s| s.command().to_string())
    }

    /// Gets the current version of a document
    pub async fn get_document_version(&self, uri: &Uri) -> i32 {
        let versions = self.document_versions.lock().await;
        versions.get(uri).copied().unwrap_or(0)
    }

    /// Gets the last version that was actually sent to the LSP server via didChange.
    /// Returns 0 if no version has been sent yet.
    pub async fn get_last_sent_version(&self, uri: &Uri) -> i32 {
        let sent = self.last_sent_versions.lock().await;
        sent.get(uri).copied().unwrap_or(0)
    }

    /// Increments the version of a document
    pub async fn increment_document_version(&self, uri: &Uri) -> i32 {
        let mut versions = self.document_versions.lock().await;
        let version = versions.entry(uri.clone()).or_insert(0);
        *version += 1;
        *version
    }

    /// Gets a reference to a language server
    pub async fn get_server(&self, language: &str) -> Option<LanguageServer> {
        self.servers
            .get(language)
            .map(|entry| entry.value().clone())
    }

    /// Records that `server_id` runs in a root that is only a fallback (no
    /// project marker was found around the file that started it).
    pub fn mark_fallback_root(&self, server_id: &str) {
        self.fallback_root_servers.insert(server_id.to_string());
    }

    /// Gets the root path for a server (for debugging/introspection)
    pub fn server_root(&self, server_id: &str) -> Option<std::path::PathBuf> {
        self.server_roots.get(server_id).map(|r| r.clone())
    }
}

impl Default for LspManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_diagnostics_storage() {
        let manager = LspManager::new();
        let uri: Uri = "file:///test.rs".parse().unwrap();

        // Initially no diagnostics
        assert!(manager.get_diagnostics(&uri).await.is_empty());

        // Set diagnostics
        let diags = vec![]; // Empty for now
        manager
            .set_diagnostics(uri.clone(), "rust", diags, Some(1))
            .await;

        // Verify stored
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 0);
    }

    #[tokio::test]
    async fn list_all_diagnostics_preserves_analysis_versions() {
        let manager = LspManager::new();
        let uri: Uri = "file:///versioned.rs".parse().unwrap();
        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], Some(3))
            .await;

        let all = manager.list_all_diagnostics().await;
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, uri);
        assert_eq!(all[0].1.len(), 1);
        assert_eq!(all[0].2, vec![3]);
    }

    #[tokio::test]
    async fn test_document_versioning() {
        let manager = LspManager::new();
        let uri: Uri = "file:///test.rs".parse().unwrap();

        // Initial version is 0
        assert_eq!(manager.get_document_version(&uri).await, 0);

        // Increment version
        let v1 = manager.increment_document_version(&uri).await;
        assert_eq!(v1, 1);

        let v2 = manager.increment_document_version(&uri).await;
        assert_eq!(v2, 2);

        assert_eq!(manager.get_document_version(&uri).await, 2);
    }

    #[tokio::test]
    async fn current_diagnostics_do_not_reanchor_old_publications_after_edits() {
        for publication_version in [Some(1), None] {
            let manager = LspManager::new();
            let uri: Uri = "file:///Example.java".parse().unwrap();
            manager
                .document_versions
                .lock()
                .await
                .insert(uri.clone(), 1);
            manager
                .last_sent_versions
                .lock()
                .await
                .insert(uri.clone(), 1);
            let warning = Diagnostic {
                range: lsp_types::Range::new(
                    lsp_types::Position::new(2, 0),
                    lsp_types::Position::new(2, 5),
                ),
                message: "Possible null value".into(),
                ..Diagnostic::default()
            };
            manager
                .set_diagnostics(
                    uri.clone(),
                    "java",
                    vec![warning.clone()],
                    publication_version,
                )
                .await;
            assert_eq!(
                manager.current_diagnostic_snapshot(&uri).await.2,
                vec![warning.clone()]
            );
            // Populate the legacy merged cache too. It must not confer freshness.
            assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);
            manager.increment_document_version(&uri).await;
            assert_eq!(
                manager.current_diagnostic_snapshot(&uri).await,
                (2, 1, vec![])
            );
            manager
                .last_sent_versions
                .lock()
                .await
                .insert(uri.clone(), 2);
            assert_eq!(
                manager.current_diagnostic_snapshot(&uri).await,
                (2, 2, vec![])
            );
            let mut moved = warning;
            moved.range.start.line += 3;
            moved.range.end.line += 3;
            manager
                .set_diagnostics(
                    uri.clone(),
                    "java",
                    vec![moved.clone()],
                    publication_version.map(|_| 2),
                )
                .await;
            assert_eq!(
                manager.current_diagnostic_snapshot(&uri).await.2,
                vec![moved]
            );
            manager
                .set_diagnostics(uri.clone(), "java", vec![], publication_version.map(|_| 2))
                .await;
            assert!(manager.current_diagnostic_snapshot(&uri).await.2.is_empty());
        }
    }

    /// A server that publishes on save has nothing newer to say after an edit:
    /// its last publication is still what the editor should show, flagged as
    /// belonging to an older version.
    #[tokio::test]
    async fn display_snapshot_keeps_the_last_publication_after_an_edit() {
        let manager = LspManager::new();
        let uri: Uri = "file:///Example.java".parse().unwrap();
        manager
            .document_versions
            .lock()
            .await
            .insert(uri.clone(), 1);
        manager
            .last_sent_versions
            .lock()
            .await
            .insert(uri.clone(), 1);
        let warning = Diagnostic {
            message: "published on save".into(),
            ..Diagnostic::default()
        };
        manager
            .set_diagnostics(uri.clone(), "java", vec![warning.clone()], Some(1))
            .await;
        let snapshot = manager.display_diagnostic_snapshot(&uri).await;
        assert!(snapshot.current);
        assert_eq!(snapshot.diagnostics, vec![warning.clone()]);

        manager.increment_document_version(&uri).await;
        manager
            .last_sent_versions
            .lock()
            .await
            .insert(uri.clone(), 2);
        let snapshot = manager.display_diagnostic_snapshot(&uri).await;
        assert!(!snapshot.current);
        assert_eq!(snapshot.diagnostics, vec![warning.clone()]);
        // ... while the strict view still refuses to hand it out as current.
        assert!(manager.current_diagnostic_snapshot(&uri).await.2.is_empty());

        // A server that did republish for the new version wins, and the
        // stale server's set is not mixed in.
        manager
            .set_diagnostics(uri.clone(), "other", vec![], Some(2))
            .await;
        let snapshot = manager.display_diagnostic_snapshot(&uri).await;
        assert!(snapshot.current);
        assert!(snapshot.diagnostics.is_empty());
    }

    #[tokio::test]
    async fn test_diagnostics_version_filtering() {
        let manager = LspManager::new();
        let uri: Uri = "file:///test.rs".parse().unwrap();

        // First publish is accepted (even if it may be behind the editor's current buffer).
        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], Some(2))
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);

        // Newer publish is accepted.
        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], Some(3))
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);

        // Out-of-order older publish should not override newer stored one.
        manager
            .set_diagnostics(uri.clone(), "rust", vec![], Some(2))
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);
    }

    #[tokio::test]
    async fn test_unversioned_diagnostics_dropped_just_after_local_edit() {
        let manager = LspManager::new();
        let uri: Uri = "file:///test.rs".parse().unwrap();

        {
            let mut versions = manager.document_versions.lock().await;
            versions.insert(uri.clone(), 2);
        }
        {
            let mut sent = manager.last_sent_versions.lock().await;
            sent.insert(uri.clone(), 2);
        }
        {
            let mut local_edit = manager.last_local_edit.lock().await;
            local_edit.insert(uri.clone(), std::time::Instant::now());
        }

        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], None)
            .await;

        assert_eq!(manager.get_diagnostics(&uri).await.len(), 0);
    }

    #[tokio::test]
    async fn test_unversioned_diagnostics_accepted_after_settle() {
        let manager = LspManager::new();
        let uri: Uri = "file:///test.rs".parse().unwrap();

        {
            let mut versions = manager.document_versions.lock().await;
            versions.insert(uri.clone(), 2);
        }
        {
            let mut sent = manager.last_sent_versions.lock().await;
            sent.insert(uri.clone(), 2);
        }
        {
            let mut local_edit = manager.last_local_edit.lock().await;
            let settle = std::time::Duration::from_millis(UNVERSIONED_DIAGNOSTICS_SETTLE_MS + 1);
            let stable_time = std::time::Instant::now()
                .checked_sub(settle)
                .expect("monotonic clock supports checked_sub");
            local_edit.insert(uri.clone(), stable_time);
        }

        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], None)
            .await;

        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);
    }

    #[tokio::test]
    async fn deferred_empty_diagnostics_clear_previous_errors() {
        let manager = LspManager::new();
        let uri: Uri = "file:///stale.rs".parse().unwrap();

        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], None)
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);

        manager
            .document_versions
            .lock()
            .await
            .insert(uri.clone(), 2);
        manager
            .last_sent_versions
            .lock()
            .await
            .insert(uri.clone(), 2);
        manager
            .last_local_edit
            .lock()
            .await
            .insert(uri.clone(), Instant::now());

        manager
            .set_diagnostics(uri.clone(), "rust", Vec::new(), None)
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);

        tokio::time::sleep(Duration::from_millis(
            UNVERSIONED_DIAGNOSTICS_SETTLE_MS + 10,
        ))
        .await;
        manager.apply_deferred_diagnostics().await;

        assert!(manager.get_diagnostics(&uri).await.is_empty());
    }

    #[tokio::test]
    async fn deferred_clear_survives_another_edit_and_flush() {
        let manager = LspManager::new();
        let uri: Uri = "file:///stale.js".parse().unwrap();
        let server_id = "javascript";

        manager
            .set_diagnostics(uri.clone(), server_id, vec![Diagnostic::default()], None)
            .await;
        manager
            .document_versions
            .lock()
            .await
            .insert(uri.clone(), 2);
        manager
            .last_sent_versions
            .lock()
            .await
            .insert(uri.clone(), 1);
        manager
            .last_local_edit
            .lock()
            .await
            .insert(uri.clone(), Instant::now());

        manager
            .set_diagnostics(uri.clone(), server_id, Vec::new(), None)
            .await;
        manager.increment_document_version(&uri).await;
        manager
            .last_local_edit
            .lock()
            .await
            .insert(uri.clone(), Instant::now());

        manager
            .deferred_diagnostics
            .lock()
            .await
            .get_mut(&(uri.clone(), server_id.to_string()))
            .unwrap()
            .apply_after = Instant::now();

        manager.apply_deferred_diagnostics().await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);

        manager
            .last_sent_versions
            .lock()
            .await
            .insert(uri.clone(), 3);
        manager
            .last_local_edit
            .lock()
            .await
            .insert(uri.clone(), Instant::now());
        manager.apply_deferred_diagnostics().await;

        let snapshot = manager.display_diagnostic_snapshot(&uri).await;
        assert!(snapshot.current);
        assert!(snapshot.diagnostics.is_empty());
        assert!(manager.get_diagnostics(&uri).await.is_empty());
    }

    #[tokio::test]
    async fn merged_diagnostics_follow_publications_and_server_removal() {
        let manager = LspManager::new();
        let uri: Uri = "file:///stale.js".parse().unwrap();
        let syntax = Diagnostic {
            message: "syntax error".into(),
            ..Default::default()
        };
        let lint = Diagnostic {
            message: "lint warning".into(),
            ..Default::default()
        };

        manager
            .set_diagnostics(uri.clone(), "javascript", vec![syntax.clone()], None)
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await, vec![syntax]);

        manager
            .set_diagnostics(uri.clone(), "javascript:lint", vec![lint.clone()], None)
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 2);

        manager.forget_server_documents("javascript").await;
        assert_eq!(manager.get_diagnostics(&uri).await, vec![lint]);

        manager
            .set_diagnostics(uri.clone(), "javascript:lint", Vec::new(), None)
            .await;
        assert!(manager.get_diagnostics(&uri).await.is_empty());
    }

    #[tokio::test]
    async fn late_versioned_clear_only_retracts_older_errors() {
        let manager = LspManager::new();
        let uri: Uri = "file:///stale.rs".parse().unwrap();
        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], Some(1))
            .await;
        manager
            .document_versions
            .lock()
            .await
            .insert(uri.clone(), 3);
        manager
            .last_sent_versions
            .lock()
            .await
            .insert(uri.clone(), 3);

        manager
            .set_diagnostics(uri.clone(), "rust", vec![], Some(2))
            .await;
        assert!(manager.get_diagnostics(&uri).await.is_empty());

        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], None)
            .await;
        manager
            .set_diagnostics(uri.clone(), "rust", vec![], Some(2))
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);
    }

    #[tokio::test]
    async fn newer_publication_supersedes_deferred_clear() {
        let manager = LspManager::new();
        let uri: Uri = "file:///stale.js".parse().unwrap();
        let server_id = "javascript";

        manager
            .document_versions
            .lock()
            .await
            .insert(uri.clone(), 2);
        manager
            .last_sent_versions
            .lock()
            .await
            .insert(uri.clone(), 1);
        manager
            .set_diagnostics(uri.clone(), server_id, Vec::new(), None)
            .await;

        manager
            .last_sent_versions
            .lock()
            .await
            .insert(uri.clone(), 2);
        manager
            .set_diagnostics(uri.clone(), server_id, vec![Diagnostic::default()], Some(2))
            .await;
        manager.apply_deferred_diagnostics().await;

        assert!(manager.deferred_diagnostics.lock().await.is_empty());
        let snapshot = manager.display_diagnostic_snapshot(&uri).await;
        assert!(snapshot.current);
        assert_eq!(snapshot.diagnostics.len(), 1);
    }

    #[tokio::test]
    async fn test_unversioned_diagnostics_accepted_after_local_changes_flushed() {
        let manager = LspManager::new();
        let uri: Uri = "file:///test.rs".parse().unwrap();

        {
            let mut versions = manager.document_versions.lock().await;
            versions.insert(uri.clone(), 2);
        }
        {
            let mut sent = manager.last_sent_versions.lock().await;
            sent.insert(uri.clone(), 1);
        }
        {
            let mut local_edit = manager.last_local_edit.lock().await;
            let stable_time = std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(2))
                .expect("monotonic clock supports checked_sub");
            local_edit.insert(uri.clone(), stable_time);
        }

        // Still drops before the latest version is marked as sent.
        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], None)
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 0);

        {
            let mut sent = manager.last_sent_versions.lock().await;
            sent.insert(uri.clone(), 2);
        }

        // Now that the document state is up to date, unversioned diagnostics should apply.
        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], None)
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);
    }

    #[tokio::test]
    async fn test_versioned_diagnostics_stale_when_before_current_document_version() {
        let manager = LspManager::new();
        let uri: Uri = "file:///test.rs".parse().unwrap();

        {
            let mut versions = manager.document_versions.lock().await;
            versions.insert(uri.clone(), 4);
        }
        {
            let mut sent = manager.last_sent_versions.lock().await;
            sent.insert(uri.clone(), 4);
        }

        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], Some(2))
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 0);

        manager
            .set_diagnostics(uri.clone(), "rust", vec![Diagnostic::default()], Some(4))
            .await;
        assert_eq!(manager.get_diagnostics(&uri).await.len(), 1);
    }

    #[tokio::test]
    async fn test_last_local_edit_cleanup_on_did_close_broadcast() {
        let manager = LspManager::new();
        let uri: Uri = "file:///test.rs".parse().unwrap();

        manager
            .last_local_edit
            .lock()
            .await
            .insert(uri.clone(), std::time::Instant::now());

        let _ = manager.did_close_broadcast(uri.clone(), "rust").await;

        assert!(manager.last_local_edit.lock().await.get(&uri).is_none());
        assert!(manager.get_diagnostics(&uri).await.is_empty());
    }

    #[test]
    fn test_servers_for_document_prefers_deepest_matching_root_and_keeps_companions() {
        let manager = LspManager::new();
        let repo_root = PathBuf::from("/workspace");
        let nested_root = repo_root.join("nested");
        let repo_id = root_server_id("java", &repo_root);
        let nested_id = root_server_id("java", &nested_root);
        let nested_companion = companion_server_id("java", "formatter");

        manager.language_server_index.insert(
            "java".to_string(),
            vec![repo_id.clone(), nested_id.clone(), nested_companion.clone()],
        );
        manager.server_roots.insert(repo_id, repo_root);
        manager
            .server_roots
            .insert(nested_id.clone(), nested_root.clone());
        manager
            .server_roots
            .insert(nested_companion.clone(), nested_root);

        let routed =
            manager.servers_for_document("java", Path::new("/workspace/nested/src/Test.java"));

        assert_eq!(routed, vec![nested_id, nested_companion]);
    }

    #[test]
    fn test_servers_for_document_returns_empty_when_no_root_matches() {
        let manager = LspManager::new();
        let root = PathBuf::from("/workspace/project");
        let server_id = root_server_id("java", &root);

        manager
            .language_server_index
            .insert("java".to_string(), vec![server_id.clone()]);
        manager.server_roots.insert(server_id, root);

        assert!(manager
            .servers_for_document("java", Path::new("/other/project/Test.java"))
            .is_empty());
    }
}
